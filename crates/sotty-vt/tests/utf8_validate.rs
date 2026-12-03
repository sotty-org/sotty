//! 解析器补丁 P-6：ground 状态用 `simdutf8::compat::from_utf8` 代替 `str::from_utf8`。解析器只看
//! 结果里的 Ok/Err、`valid_up_to` 和 `error_len`，这里拿 std 当参照逐项比较。
//!
//! simdutf8 对短于 64 字节的输入退回标量实现，所以除了短输入穷举，还要把非法序列放在长输入里
//! 64 字节分块边界的前后，走到 SIMD 路径。

/// 解析器用到的全部信息：Ok 时是 `(长度, None)`，Err 时是 `(valid_up_to, error_len)`。
type Outcome = (bool, usize, Option<usize>);

fn std_outcome(b: &[u8]) -> Outcome {
    match std::str::from_utf8(b) {
        Ok(s) => (true, s.len(), None),
        Err(e) => (false, e.valid_up_to(), e.error_len()),
    }
}

fn simd_outcome(b: &[u8]) -> Outcome {
    match simdutf8::compat::from_utf8(b) {
        Ok(s) => (true, s.len(), None),
        Err(e) => (false, e.valid_up_to(), e.error_len()),
    }
}

#[track_caller]
fn check(b: &[u8]) {
    assert_eq!(simd_outcome(b), std_outcome(b), "输入 {b:02x?}");
}

/// xorshift，种子固定，失败可以复现。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn n(&mut self, k: u64) -> u64 {
        self.next() % k
    }
}

/// UTF-8 各种判定的分界字节：ASCII 上界、续字节的子区间（E0/ED/F0/F4 后面的合法范围不同）、
/// 不能出现的 C0/C1/F5..FF。
const EDGES: &[u8] = &[
    0x00, 0x41, 0x7f, 0x80, 0x8f, 0x90, 0x9f, 0xa0, 0xbf, 0xc0, 0xc1, 0xc2, 0xdf, 0xe0, 0xe1, 0xec,
    0xed, 0xee, 0xef, 0xf0, 0xf1, 0xf3, 0xf4, 0xf5, 0xf7, 0xf8, 0xfe, 0xff,
];

/// 非法序列和不完整序列，放进长输入里用。
const BAD: &[&[u8]] = &[
    // 落单的续字节
    b"\x80",
    b"\xbf",
    b"\x80\x80",
    // 截断：2、3、4 字节字符缺尾
    b"\xc2",
    b"\xe4",
    b"\xe4\xb8",
    b"\xf0",
    b"\xf0\x9f",
    b"\xf0\x9f\x98",
    // 截断后接 ASCII、接新的首字节
    b"\xe4\xb8a",
    b"\xf0\x9f\x98a",
    b"\xe4\xe4\xb8\xad",
    // 超长编码
    b"\xc0\x80",
    b"\xc1\xbf",
    b"\xe0\x80\x80",
    b"\xe0\x9f\xbf",
    b"\xf0\x80\x80\x80",
    b"\xf0\x8f\xbf\xbf",
    // 代理区 U+D800..U+DFFF
    b"\xed\xa0\x80",
    b"\xed\xbf\xbf",
    b"\xed\xa0\x80\xed\xb0\x80",
    // 超过 U+10FFFF
    b"\xf4\x90\x80\x80",
    b"\xf5\x80\x80\x80",
    b"\xf7\xbf\xbf\xbf",
    // 从来不合法的字节
    b"\xf8\x88\x80\x80\x80",
    b"\xfe",
    b"\xff",
    // 8 位 C1（P-4）
    b"\x9b",
];

/// 恰好 `n` 字节的合法 UTF-8，混着 1–4 字节的字符，让 SIMD 路径在前面的块里也带着多字节状态。
fn valid_prefix(n: usize, phase: usize) -> Vec<u8> {
    const PIECES: &[&str] = &["a", "é", "中", "😀", "bc", "ж", "\u{fe0f}", "\u{10ffff}"];
    let mut out = Vec::with_capacity(n);
    let mut k = phase;
    loop {
        let p = PIECES[k % PIECES.len()].as_bytes();
        k += 1;
        if out.len() + p.len() > n {
            break;
        }
        out.extend_from_slice(p);
    }
    out.resize(n, b'x');
    out
}

#[test]
fn exhaustive_up_to_two_bytes() {
    check(b"");
    for a in 0..=255u8 {
        check(&[a]);
        for b in 0..=255u8 {
            check(&[a, b]);
        }
    }
}

#[test]
fn three_and_four_bytes_around_the_edges() {
    // 首字节全部 256 个，后面每个字节取分界值。
    for a in 0..=255u8 {
        for &b in EDGES {
            for &c in EDGES {
                check(&[a, b, c]);
                for &d in EDGES {
                    check(&[a, b, c, d]);
                }
            }
        }
    }
}

#[test]
fn edges_at_block_boundaries() {
    // 同样的 3 字节组合放在长输入里，起点落在 64 字节块边界前后，后面再接合法文本。
    let tail = valid_prefix(70, 3);
    for at in [0, 1, 31, 32, 61, 62, 63, 64, 65, 127, 128, 190] {
        let mut buf = valid_prefix(at, at);
        for &a in EDGES {
            for &b in EDGES {
                for &c in EDGES {
                    buf.truncate(at);
                    buf.extend_from_slice(&[a, b, c]);
                    check(&buf);
                    buf.extend_from_slice(&tail);
                    check(&buf);
                }
            }
        }
    }
}

#[test]
fn bad_sequences_after_valid_prefixes() {
    // 1–300 字节的合法前缀 + 一个非法或截断序列（+ 可选的合法后缀），覆盖 64、128、192、256
    // 字节的分块边界。
    let suffixes: [&[u8]; 3] = [b"", b"tail", "后面还有中文和😀".as_bytes()];
    for n in 1..=300 {
        for phase in 0..3 {
            let prefix = valid_prefix(n, phase);
            check(&prefix);
            for bad in BAD {
                for suffix in suffixes {
                    let mut buf = prefix.clone();
                    buf.extend_from_slice(bad);
                    buf.extend_from_slice(suffix);
                    check(&buf);
                    // 后面再来一个长的合法段，错误之后还有好几个 SIMD 块。
                    buf.extend_from_slice(&valid_prefix(200, phase));
                    check(&buf);
                }
            }
        }
    }
}

#[test]
fn bad_sequences_after_long_prefixes() {
    // 前缀长度在 2048、4096、65536 附近（x86 的实现按输入长度换路径），后面接非法或截断序列。
    let mut ns = Vec::new();
    for base in [2048, 4096] {
        ns.extend((base - 66..=base + 2).step_by(4));
        ns.extend([base - 64, base - 1, base, base + 1]);
    }
    ns.extend([
        65536 - 65,
        65536 - 64,
        65536 - 63,
        65536 - 2,
        65536 - 1,
        65536,
        65537,
    ]);
    let suffix = valid_prefix(100, 5);
    for n in ns {
        let prefix = valid_prefix(n, n);
        let mut buf = prefix.clone();
        for bad in BAD {
            buf.truncate(n);
            buf.extend_from_slice(bad);
            check(&buf);
            buf.extend_from_slice(&suffix);
            check(&buf);
        }
    }
}

#[test]
fn chunk_end_cuts_a_character() {
    // 64 KiB 的读块在多字节字符中间结束：每种字符长度、每个切点都有。校验必须报不完整
    // （`error_len() == None`），解析器才会把尾巴留到下一块。
    let mut cut = [0usize; 4];
    for c in ['é', '中', '😀'] {
        for lead in 0..4 {
            let mut buf = vec![b'a'; 65536 - 4 + lead];
            while buf.len() < 65536 + 4 {
                let mut tmp = [0; 4];
                buf.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
            }
            let chunk = &buf[..65536];
            check(chunk);
            if let (false, _, None) = std_outcome(chunk) {
                cut[c.len_utf8() - 1] += 1;
            }
        }
    }
    // 2 字节字符有 1 个切点，3 字节 2 个，4 字节 3 个；4 种前导长度里各至少碰到一次。
    assert!(cut[1] > 0 && cut[2] > 0 && cut[3] > 0, "{cut:?}");
}

#[test]
fn random_bytes() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..20_000 {
        let len = rng.n(400) as usize;
        let buf: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        check(&buf);
    }
}

#[test]
fn mutated_valid_text() {
    // 合法文本上改一个字节、删一个字节或插一个分界字节：错误大多出现在长输入的中间。
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for _ in 0..20_000 {
        let len = 1 + rng.n(500) as usize;
        let mut buf = valid_prefix(len, rng.n(8) as usize);
        let at = rng.n(len as u64) as usize;
        match rng.n(3) {
            0 => buf[at] = EDGES[rng.n(EDGES.len() as u64) as usize],
            1 => {
                buf.remove(at);
            }
            _ => buf.insert(at, EDGES[rng.n(EDGES.len() as u64) as usize]),
        }
        check(&buf);
    }
}

/// 一份真实输出按 PTY 读块的大小切开，每块再按 ESC 切成解析器实际校验的段（`advance_ground`
/// 的切法），逐段比较。块尾切断多字节字符的段会校验失败，正好覆盖 `error_len() == None`。
///
/// `SOTTY_UTF8_FILE=… cargo test -p sotty-vt --test utf8_validate -- --ignored --nocapture`
#[test]
#[ignore = "需要 SOTTY_UTF8_FILE 指定一份终端输出"]
fn segments_of_a_file() {
    let path = std::env::var("SOTTY_UTF8_FILE").expect("SOTTY_UTF8_FILE");
    let data = std::fs::read(&path).expect("读文件");
    for chunk in [1, 7, 4096, 65536] {
        let (mut segs, mut errs) = (0usize, 0usize);
        for c in data.chunks(chunk) {
            for seg in c.split(|&b| b == 0x1b).filter(|s| !s.is_empty()) {
                let r = std_outcome(seg);
                assert_eq!(simd_outcome(seg), r, "块大小 {chunk}，第 {segs} 段");
                segs += 1;
                errs += usize::from(!r.0);
            }
        }
        println!("块大小 {chunk}：{segs} 段一致，其中校验失败 {errs} 段");
    }
}
