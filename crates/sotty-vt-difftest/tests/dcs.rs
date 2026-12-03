//! DCS 查询：DECRQSS（`DCS $ q`）对照 libghostty，比较写回 PTY 的应答；随机的 SGR 组合之后查 `m`。
//! XTGETTCAP 的能力表和 libghostty 不同（它报 xterm-ghostty），只比不认识的 DCS 和格式（sotty 的
//! 单元测试另外核对内容）。

#![cfg(feature = "ghostty")]

use sotty_core::TerminalCore;
use sotty_vt_difftest::Reference;
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;

fn cases() -> Vec<(&'static str, String)> {
    let c = |name, s: &str| (name, s.to_string());
    let mut v = vec![
        c("sgr-default", "\x1bP$qm\x1b\\"),
        c("sgr-reset-explicit", "\x1b[1;3m\x1b[0m\x1bP$qm\x1b\\"),
        c("sgr-flags", "\x1b[1;2;3;5;7;8;9;53m\x1bP$qm\x1b\\"),
        c(
            "sgr-colors-16",
            "\x1b[31;42m\x1bP$qm\x1b\\\x1b[97;100m\x1bP$qm\x1b\\",
        ),
        c(
            "sgr-colors-256",
            "\x1b[38;5;7;48;5;8m\x1bP$qm\x1b\\\x1b[38;5;16;48;5;255m\x1bP$qm\x1b\\",
        ),
        c(
            "sgr-rgb-semicolon",
            "\x1b[38;2;1;2;3;48;2;250;251;252m\x1bP$qm\x1b\\",
        ),
        c("sgr-rgb-colon", "\x1b[38:2::10:20:30m\x1bP$qm\x1b\\"),
        // 下划线颜色两边都不报。
        c(
            "sgr-underline-color",
            "\x1b[4;58;5;3m\x1bP$qm\x1b\\\x1b[58:2::1:2:3m\x1bP$qm\x1b\\",
        ),
        c("sgr-reset-colors", "\x1b[31;42m\x1b[39;49m\x1bP$qm\x1b\\"),
        c("decstbm-default", "\x1bP$qr\x1b\\"),
        c("decstbm-set", "\x1b[3;7r\x1bP$qr\x1b\\"),
        c("decstbm-reset", "\x1b[3;7r\x1b[r\x1bP$qr\x1b\\"),
        // 左右边距：DECLRMM 关着时不认，开着时报当前的边距（设过边距的在 tests/margins.rs）。
        c("decslrm-off", "\x1bP$qs\x1b\\"),
        c(
            "decslrm-on",
            "\x1b[?69h\x1bP$qs\x1b\\\x1b[?69l\x1bP$qs\x1b\\",
        ),
        c("decscusr-default", "\x1bP$q q\x1b\\"),
        c("decscusr-0", "\x1b[2 q\x1b[0 q\x1bP$q q\x1b\\"),
        c("decscusr-0-after-blink", "\x1b[5 q\x1b[0 q\x1bP$q q\x1b\\"),
        // 不认识的、空的、超过两个字节的。
        c("unknown-1", "\x1bP$qx\x1b\\"),
        c("unknown-2", "\x1bP$q m\x1b\\\x1bP$qmm\x1b\\"),
        c("empty", "\x1bP$q\x1b\\"),
        c("too-long-ignored", "\x1bP$qfoo\x1b\\\x1bP$qm\x1b\\"),
        // ST 的两种写法，以及被 CAN、SUB、ESC 打断。
        c("st-c1", "\x1bP$qm\u{9c}\x1b[c"),
        c("can", "\x1bP$qm\x18\x1b[c"),
        c("sub", "\x1bP$qr\x1a\x1b[c"),
        c("esc-other", "\x1bP$qr\x1b[c"),
        // 中间夹着 C0 控制字符：照样交给 DCS。
        c("c0-inside", "\x1bP$q\x07m\x1b\\"),
        // 带参数的 DECRQSS，参数不管；参数超过上限时整条丢掉。
        c("with-params", "\x1bP1$qm\x1b\\"),
        // 别的 DCS 丢掉，后面照常。
        c(
            "other-dcs",
            "\x1bP1000p\x1bP+q\x1b\\\x1bPqsixel#0\x1b\\\x1b[c",
        ),
        c("order-with-da1", "\x1b[c\x1bP$qm\x1b\\\x1b[c\x1bP$qr\x1b\\"),
        c(
            "alt-screen",
            "\x1b[?1049h\x1b[1m\x1bP$qm\x1b\\\x1b[?1049l\x1bP$qm\x1b\\",
        ),
        c(
            "ris",
            "\x1b[1;31m\x1b[2;5r\x1bc\x1bP$qm\x1b\\\x1bP$qr\x1b\\",
        ),
        c(
            "decstr",
            "\x1b[1;31m\x1b[2;5r\x1b[!p\x1bP$qm\x1b\\\x1bP$qr\x1b\\",
        ),
    ];
    let many = "1;".repeat(40);
    v.push(("too-many-params", format!("\x1bP{many}$qm\x1b\\\x1b[c")));
    v.push((
        "too-many-params-gettcap",
        format!("\x1bP{many}+q544E\x1b\\\x1b[c"),
    ));
    for n in 1..=6 {
        v.push(("decscusr-n", format!("\x1b[{n} q\x1bP$q q\x1b\\")));
    }
    for n in 0..=5 {
        v.push(("sgr-underline-style", format!("\x1b[4:{n}m\x1bP$qm\x1b\\")));
    }
    v.extend([
        c("sgr-underline-double-21", "\x1b[21m\x1bP$qm\x1b\\"),
        c("sgr-underline-off-24", "\x1b[4:3m\x1b[24m\x1bP$qm\x1b\\"),
    ]);
    v
}

fn run(input: &str) -> (String, String) {
    let mut k = Sotty::new(40, 10, 1 << 20);
    k.feed(input.as_bytes());
    let mut out = Vec::new();
    k.terminal().take_replies(&mut out);

    let mut g = Ghostty::new(40, 10, Scrollback::Bytes(1 << 20));
    g.feed(input.as_bytes());
    (
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&g.take_replies()).into_owned(),
    )
}

fn check(cases: &[(&str, String)]) {
    let failures: Vec<_> = cases
        .iter()
        .filter_map(|(name, input)| {
            let (k, g) = run(input);
            (k != g).then(|| format!("{name} {input:?}\n  sotty    {k:?}\n  ghostty {g:?}"))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} 个用例和 libghostty 不同：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn decrqss_matches_libghostty() {
    check(&cases());
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// 一条随机的 SGR：常见的属性和颜色（分号、冒号两种写法），偶尔整条复位。
fn random_sgr(rng: &mut Rng) -> String {
    let mut parts = Vec::new();
    for _ in 0..=rng.below(4) {
        let p = match rng.below(14) {
            0 => "0".to_string(),
            1 => ["1", "2", "3", "5", "7", "8", "9", "53"][rng.below(8) as usize].to_string(),
            2 => {
                ["22", "23", "25", "27", "28", "29", "55", "24"][rng.below(8) as usize].to_string()
            }
            3 => format!("4:{}", rng.below(6)),
            4 => "4".to_string(),
            5 => format!("{}", 30 + rng.below(8)),
            6 => format!("{}", 90 + rng.below(8)),
            7 => format!("{}", 40 + rng.below(8)),
            8 => format!("{}", 100 + rng.below(8)),
            9 => format!(
                "{};5;{}",
                [38, 48, 58][rng.below(3) as usize],
                rng.below(256)
            ),
            10 => format!(
                "{}:2::{}:{}:{}",
                [38, 48, 58][rng.below(3) as usize],
                rng.below(256),
                rng.below(256),
                rng.below(256)
            ),
            11 => format!(
                "{};2;{};{};{}",
                [38, 48][rng.below(2) as usize],
                rng.below(256),
                rng.below(256),
                rng.below(256)
            ),
            12 => ["39", "49", "59"][rng.below(3) as usize].to_string(),
            _ => "21".to_string(),
        };
        parts.push(p);
    }
    format!("\x1b[{}m", parts.join(";"))
}

/// 随机的 SGR 序列，每条之后查一次。
#[test]
fn random_sgr_reports_match_libghostty() {
    let mut rng = Rng(0x05ee_ddc5);
    let cases: Vec<_> = (0..500)
        .map(|_| {
            let mut s = String::new();
            for _ in 0..=rng.below(6) {
                s += &random_sgr(&mut rng);
                s += "\x1bP$qm\x1b\\";
            }
            ("random", s)
        })
        .collect();
    check(&cases);
}

/// XTGETTCAP：不认识的名字两边都不答；格式错的（奇数位、非十六进制）也一样。能力表本身不比。
#[test]
fn xtgettcap_unknown_names_are_skipped() {
    check(&[
        ("unknown", "\x1bP+q57484f\x1b\\\x1b[c".to_string()),
        ("malformed", "\x1bP+qWHO;5;GG\x1b\\\x1b[c".to_string()),
        ("empty", "\x1bP+q\x1b\\\x1b[c".to_string()),
    ]);
}
