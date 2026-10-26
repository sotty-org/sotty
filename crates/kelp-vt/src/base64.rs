//! 标准 base64（RFC 4648）编解码，OSC 52 和 OSC 7501 用。不引入依赖。

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 解码。允许省略末尾的 `=`；遇到非法字符返回 None。
pub(crate) fn decode(input: &[u8]) -> Option<Vec<u8>> {
    let input = match input.iter().rposition(|&b| b != b'=') {
        Some(end) => &input[..=end],
        None => &[][..],
    };
    let mut out = Vec::with_capacity(input.len() / 4 * 3 + 3);
    let mut acc = 0u32;
    let mut bits = 0;
    for &b in input {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    // 剩下的位必须是 0，且不能只剩 6 位（那说明少了一个字符）。
    if bits >= 6 || acc & ((1 << bits) - 1) != 0 {
        return None;
    }
    Some(out)
}

/// 字母表外的字符在 `TABLE` 里的值。
const PAD: u8 = 0x80;
const SPACE: u8 = 0x81;
const INVALID: u8 = 0xff;

/// 每个字节对应的 6 位值；`=`、空白、非法字符是上面三个标记。
const TABLE: [u8; 256] = {
    let mut t = [INVALID; 256];
    let mut i = 0;
    while i < 64 {
        t[ALPHABET[i] as usize] = i as u8;
        i += 1;
    }
    t[b'=' as usize] = PAD;
    t[b' ' as usize] = SPACE;
    t[b'\n' as usize] = SPACE;
    t[b'\r' as usize] = SPACE;
    t[b'\t' as usize] = SPACE;
    t
};

/// 宽松的流式解码（kitty graphics 用）：`=` 只当作一组的结束（分块传输时每块各自带填充），空白忽略。
/// 没凑满一组的位留到下一次 `feed`，所以输入怎么切开喂，结果都和整段一次解码相同。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Decoder {
    acc: u32,
    bits: u32,
}

impl Decoder {
    /// 解码 `input` 追加到 `out`。遇到非法字符返回 None，之后这个解码器不该再用。
    ///
    /// 不预先 `reserve`：按宽高预留好、正好放得下的 `out`（`Payload`）多要几个字节就会翻倍，256 MiB 的图
    /// 收尾时 realloc 到 512 MiB，搬不了家时要拷一遍（几十 ms）。容量不够时 `extend_from_slice` 照样按倍数长。
    pub(crate) fn feed(&mut self, out: &mut Vec<u8>, input: &[u8]) -> Option<()> {
        let mut i = 0;
        loop {
            // 快路径：没有剩下的位时，连着 4 个字母表里的字符直接拼成 3 字节。
            if self.bits == 0 {
                while let Some(&[a, b, c, d]) = input.get(i..i + 4) {
                    let v = [
                        TABLE[a as usize],
                        TABLE[b as usize],
                        TABLE[c as usize],
                        TABLE[d as usize],
                    ];
                    if (v[0] | v[1] | v[2] | v[3]) & 0xc0 != 0 {
                        break;
                    }
                    let n = (v[0] as u32) << 18
                        | (v[1] as u32) << 12
                        | (v[2] as u32) << 6
                        | v[3] as u32;
                    out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8]);
                    i += 4;
                }
            }
            let Some(&b) = input.get(i) else {
                return Some(());
            };
            i += 1;
            match TABLE[b as usize] {
                // `acc` 里比 `bits` 高的旧位输出时会被截掉，不用清。
                PAD => self.bits = 0,
                SPACE => {}
                INVALID => return None,
                v => {
                    self.acc = (self.acc << 6 | v as u32) & 0xffffff;
                    self.bits += 6;
                    if self.bits >= 8 {
                        self.bits -= 8;
                        out.push((self.acc >> self.bits) as u8);
                    }
                }
            }
        }
    }

    /// 输入结束。最后一组只剩一个字符（6 位，凑不出一个字节）说明少了字符，返回 None；
    /// 剩下的其他位当作省略了末尾的 `=`。
    pub(crate) fn finish(self) -> Option<()> {
        (self.bits < 6).then_some(())
    }
}

pub(crate) fn encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, &b)| acc | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// 改成流式解码之前的实现，当参照。
#[cfg(test)]
pub(crate) fn lenient_reference(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for &b in input {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                acc = 0;
                bits = 0;
                continue;
            }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6 | v as u32) & 0xffffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for s in [
            "",
            "f",
            "fo",
            "foo",
            "foob",
            "fooba",
            "foobar",
            "中文 approve Bash",
        ] {
            assert_eq!(
                decode(encode(s.as_bytes()).as_bytes()).unwrap(),
                s.as_bytes()
            );
        }
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(decode(b"Zm9vYg").unwrap(), b"foob");
        assert_eq!(decode(b"Zm9vYg==").unwrap(), b"foob");
        assert!(decode(b"Zm9v!").is_none());
        assert!(decode(b"Z").is_none());
    }

    fn feed_all(parts: &[&[u8]]) -> Option<Vec<u8>> {
        let (mut d, mut out) = (Decoder::default(), Vec::new());
        for p in parts {
            d.feed(&mut out, p)?;
        }
        Some(out)
    }

    #[test]
    fn exact_capacity_is_not_outgrown() {
        // 12 个字节正好 16 个字符；加上填充和空白也一样。
        for text in [
            &b"AAAAAAAAAAAAAAAA"[..],
            b"AAAAAAAA AAAAAAAA",
            b"AAAAAAAAAAAAAA==AA==",
        ] {
            let mut out = Vec::with_capacity(12);
            let n = if text.contains(&b'=') { 11 } else { 12 };
            let mut d = Decoder::default();
            for part in text.chunks(5) {
                d.feed(&mut out, part).unwrap();
            }
            assert_eq!(out.len(), n, "{}", String::from_utf8_lossy(text));
            assert_eq!(out.capacity(), 12, "{}", String::from_utf8_lossy(text));
        }
    }

    #[test]
    fn finish_rejects_a_lone_trailing_character() {
        let decode = |text: &[u8]| {
            let (mut d, mut out) = (Decoder::default(), Vec::new());
            d.feed(&mut out, text)?;
            d.finish().map(|()| out)
        };
        assert_eq!(decode(b"Zm9vYg").unwrap(), b"foob", "no padding");
        assert_eq!(decode(b"Zm9vYmE").unwrap(), b"fooba");
        assert_eq!(decode(b"Zm9vYg==").unwrap(), b"foob");
        assert_eq!(decode(b"Zm9vY"), None, "one character short");
    }

    #[test]
    fn lenient_handles_padded_chunks() {
        // 两块各自编码、各自带填充："fo" + "ob"。
        assert_eq!(feed_all(&[b"Zm8=", b"b2I="]).unwrap(), b"foob");
        assert_eq!(feed_all(&[b"Zm9v\nYmFy"]).unwrap(), b"foobar");
        // 没凑满一组的位留到下一块。
        assert_eq!(feed_all(&[b"Zm9vY", b"mFy"]).unwrap(), b"foobar");
        assert!(feed_all(&[b"Zm9v!"]).is_none());
    }

    /// 随机的字符（字母表、填充、空白，偶尔有非法字符）随机切块喂进去，结果和参照一次解码相同。
    #[test]
    fn streaming_matches_one_shot_reference() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rng = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..3000 {
            let len = rng(200) as usize;
            let input: Vec<u8> = (0..len)
                .map(|_| match rng(100) {
                    0..=84 => ALPHABET[rng(64) as usize],
                    85..=91 => b'=',
                    92..=98 => b" \n\r\t"[rng(4) as usize],
                    _ => b"!-_."[rng(4) as usize],
                })
                .collect();
            let mut parts = Vec::new();
            let mut rest = &input[..];
            while !rest.is_empty() {
                let n = (1 + rng(9) as usize).min(rest.len());
                parts.push(&rest[..n]);
                rest = &rest[n..];
            }
            let want = lenient_reference(&input);
            assert_eq!(
                feed_all(&parts),
                want,
                "{:?}",
                String::from_utf8_lossy(&input)
            );
            assert_eq!(feed_all(&[&input]), want);
        }
    }
}
