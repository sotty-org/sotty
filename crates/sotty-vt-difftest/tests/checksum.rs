//! DECRQCRA（矩形区域的校验和）和 XTCHECKSUM 对照 libghostty：两边都打开应答，逐字比较写回 PTY 的
//! 应答。屏幕用 common 的手写用例和随机生成的内容，每屏试全部 32 种 XTCHECKSUM 和随机的矩形。
//! DECSCA 两边不同（sotty 没有实现，libghostty 给受保护的格子加 0x04），不生成。

#![cfg(feature = "ghostty")]

mod common;

use sotty_core::TerminalCore;
use sotty_vt_difftest::Reference;
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;

const COLS: u16 = 12;
const ROWS: u16 = 6;

fn run(cols: u16, rows: u16, input: &[u8], reports: bool) -> (String, String) {
    let mut k = Sotty::new(cols, rows, 1 << 20);
    k.terminal().set_checksum_reports(reports);
    k.feed(input);
    let mut out = Vec::new();
    k.terminal().take_replies(&mut out);

    let mut g = Ghostty::new(cols, rows, Scrollback::Bytes(1 << 20));
    g.set_checksum_reports(reports);
    g.feed(input);
    (
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&g.take_replies()).into_owned(),
    )
}

/// 对照两边，返回不同的用例。
fn compare(cols: u16, rows: u16, cases: &[(String, Vec<u8>)]) -> Vec<String> {
    cases
        .iter()
        .filter_map(|(name, input)| {
            let (k, g) = run(cols, rows, input, true);
            (k != g).then(|| {
                format!(
                    "{name} {:?}\n  sotty    {k:?}\n  ghostty {g:?}",
                    String::from_utf8_lossy(input)
                )
            })
        })
        .collect()
}

fn assert_none(failures: Vec<String>) {
    assert!(
        failures.is_empty(),
        "{} 个用例和 libghostty 不同：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// 整屏用全部 32 种 XTCHECKSUM 各查一次。
fn all_variants() -> String {
    (0..32)
        .map(|bits| format!("\x1b[{bits}#y\x1b[{bits}*y"))
        .collect()
}

#[test]
fn hand_written_cases_match_libghostty() {
    let c = |name: &str, s: &str| (name.to_string(), s.as_bytes().to_vec());
    let cases = vec![
        c("empty-screen", "\x1b[*y\x1b[1#y\x1b[*y"),
        c("id", "a\x1b[65535*y\x1b[0*y\x1b[42;9*y"),
        c("id-over-u16", "a\x1b[70000*y"),
        c("page-ignored", "a\x1b[1;99;1;1;1;1*y"),
        c("too-many-params", "a\x1b[1;1;1;1;1;1;1*y\x1b[c"),
        c("empty-params", "a\x1b[;;;;;*y"),
        c("rect", "abc\r\ndef\r\nghi\x1b[1;1;2;2;3;3*y"),
        c(
            "rect-clamped",
            "abc\x1b[1;1;0;0;99;99*y\x1b[1;1;99;99;99;99*y",
        ),
        c("rect-empty", "abc\x1b[1;1;3;1;2;5*y\x1b[1;1;1;3;5;2*y"),
        c("rect-one-cell", "abc\x1b[1;1;1;2;1;2*y"),
        c(
            "origin",
            "\x1b[2;1Hb\x1b[2;4r\x1b[?6h\x1b[1;1;1;1;1;1*y\x1b[1;1*y\x1b[1;1;9;9;9;9*y",
        ),
        c("origin-off", "\x1b[2;1Hb\x1b[2;4r\x1b[1;1;1;1;1;1*y"),
        c(
            "origin-left-margin",
            "\x1b[2;3Hbc\x1b[2;4r\x1b[?69h\x1b[3;5s\x1b[?6h\x1b[1;1;1;1;1;1*y\x1b[1;1*y\x1b[1;1;9;9;9;9*y",
        ),
        c("leading-space", " a\r\n b\x1b[1#y\x1b[1*y"),
        c("blank-rows", "\r\n\r\n  x\x1b[*y\x1b[1#y\x1b[*y"),
        c(
            "attributes",
            "\x1b[1;4ma\x1b[0;7;5m \x1b[0;8mb\x1b[0;2m \x1b[0;3m \x1b[0;9m \x1b[0;21m \x1b[0;4:3m \x1b[0;53m ",
        ),
        c("colors", "\x1b[31;42ma\x1b[38;5;99m \x1b[48;2;1;2;3m b"),
        c("erase-bg", "abc\x1b[44m\x1b[2K\x1b[H\x1b[2X\x1b[2;1H\x1b[J"),
        c("latin1", "é£ÿ\u{a0}\u{ad}\u{80}\u{9f}"),
        c("controls", "a\x7fb"),
        c("dec-graphics", "\x1b(0qx\x1b(Bq"),
        c("wide", "橋a\u{1f600}"),
        c("wide-at-edge", "0123456789a中b"),
        c("combining", "e\u{301}a\u{308}\u{30a}"),
        c("emoji-vs16", "\u{2764}\u{fe0f}x"),
        c("zwj", "\u{1f468}\u{200d}\u{1f469}"),
        c("bmp-edge", "\u{ffff}\u{10000}\u{10ffff}"),
        c("scrolled", "a\r\nb\r\nc\r\nd\r\ne\r\nf\r\ng\r\nh"),
        c("alt-screen", "main\x1b[?1049halt\x1b[1#y\x1b[1*y"),
        c(
            "xtchecksum-high-bits",
            "a \x1b[37#y\x1b[1*y\x1b[65535#y\x1b[1*y",
        ),
        c("xtchecksum-default", "a \x1b[5#y\x1b[#y\x1b[1*y"),
        c("xtchecksum-two-params", "a \x1b[1;4#y\x1b[1*y"),
        c("ris", "a\x1b[1#y\x1bca\x1b[1*y"),
        c("decstr", "a\x1b[1#y\x1b[!p\x1b[1*y"),
        c("order-with-da1", "a\x1b[c\x1b[1*y\x1b[c"),
    ];
    let mut cases: Vec<_> = cases
        .into_iter()
        .map(|(name, mut input)| {
            input.extend_from_slice(all_variants().as_bytes());
            (name, input)
        })
        .collect();
    // 中间字符不对的不认。
    cases.push((
        "other-intermediates".into(),
        b"a\x1b[1$y\x1b[1!y\x1b[1 y\x1b[c".to_vec(),
    ));
    assert_none(compare(COLS, ROWS, &cases));
}

/// 关着时两边都不应答，XTCHECKSUM 也不生效。
#[test]
fn disabled_reports_match_libghostty() {
    let input = "a\x1b[1#y\x1b[*y\x1b[1;1;1;1;1;1*y\x1b[c";
    let (k, g) = run(COLS, ROWS, input.as_bytes(), false);
    assert_eq!(k, g);
    assert_eq!(k, "\x1b[?62;22;52c");
}

/// common 的手写屏幕（宽字符拆分、插入删除、背景色……），每屏试全部 32 种算法。
#[test]
fn common_screens_match_libghostty() {
    let cases: Vec<_> = common::CASES
        .iter()
        .map(|(name, bytes)| {
            let mut input = bytes.to_vec();
            input.extend_from_slice(all_variants().as_bytes());
            (name.to_string(), input)
        })
        .collect();
    assert_none(compare(common::COLS, common::ROWS, &cases));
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

    fn pick<'a>(&mut self, v: &[&'a str]) -> &'a str {
        v[self.below(v.len() as u64) as usize]
    }
}

/// 一段随机的屏幕内容：各种宽度和 DEC 值的字符、组合字符、SGR、光标移动、擦除、滚动区、DECOM。
fn random_screen(rng: &mut Rng) -> String {
    let mut s = String::new();
    if rng.below(2) == 0 {
        s.push_str("\x1b[?2027h");
    }
    for _ in 0..rng.below(60) {
        let piece = match rng.below(17) {
            0..=4 => rng
                .pick(&[
                    "a",
                    "Z",
                    " ",
                    "  ",
                    "~",
                    "é",
                    "ÿ",
                    "\u{a0}",
                    "€",
                    "中",
                    "ｶ",
                    "\u{1f600}",
                    "\u{ffff}",
                    "\u{10000}",
                    // GCB 为 Control 的码点（有的占 1 格，有的宽 0）：后面的组合字符照样接上，
                    // 和 libghostty 一样当 Other。
                    "\u{ad}",
                    "\u{fff9}",
                    "\u{13430}",
                    "\u{200b}",
                    "\u{2060}",
                    "\u{feff}",
                    "\u{e0001}",
                    "abc def",
                    "\t",
                ])
                .to_string(),
            5 => rng
                .pick(&["\u{301}", "\u{308}", "\u{fe0f}", "\u{200d}", "\u{1f3fb}"])
                .to_string(),
            6 | 7 => {
                let p = rng.pick(&[
                    "0",
                    "1",
                    "2",
                    "3",
                    "4",
                    "4:2",
                    "4:3",
                    "5",
                    "7",
                    "8",
                    "9",
                    "21",
                    "22",
                    "24",
                    "27",
                    "53",
                    "31",
                    "42",
                    "38;5;200",
                    "48;2;1;2;3",
                ]);
                format!("\x1b[{p}m")
            }
            8 => format!(
                "\x1b[{};{}H",
                1 + rng.below(ROWS as u64 + 1),
                1 + rng.below(COLS as u64 + 1)
            ),
            9 => rng
                .pick(&["\r\n", "\r", "\x08", "\x1b[A", "\x1b[3C"])
                .to_string(),
            10 => rng
                .pick(&[
                    "\x1b[K", "\x1b[1K", "\x1b[2K", "\x1b[J", "\x1b[2X", "\x1b[P", "\x1b[@",
                    "\x1b[L", "\x1b[M", "\x1b[S", "\x1b[T",
                ])
                .to_string(),
            11 => format!(
                "\x1b[{};{}r",
                1 + rng.below(ROWS as u64),
                1 + rng.below(ROWS as u64)
            ),
            12 => rng
                .pick(&[
                    "\x1b[?6h",
                    "\x1b[?6l",
                    "\x1b[?7l",
                    "\x1b[?7h",
                    "\x1b[?69h",
                    "\x1b[?69l",
                ])
                .to_string(),
            // DECSLRM。边距至少 3 列宽：2 列宽的边距里写宽字符两边不同（差异清单
            // wide-wrap-past-right-margin）。
            15 => {
                let left = 1 + rng.below(COLS as u64 - 2);
                let right = left + 2 + rng.below(COLS as u64 - left - 1);
                format!("\x1b[{left};{right}s")
            }
            13 => rng.pick(&["\x1b(0", "\x1b(B", "lqk"]).to_string(),
            14 => rng.pick(&["\x1b[2b", "\x1b#8"]).to_string(),
            _ => rng
                .pick(&["\x1b[?1049h", "\x1b[?1049l", "\x1b[!p"])
                .to_string(),
        };
        s.push_str(&piece);
    }
    s
}

/// 随机的矩形参数：缺省、0、范围内、越界。
fn random_param(rng: &mut Rng, max: u16) -> String {
    match rng.below(5) {
        0 => String::new(),
        1 => "0".into(),
        2 => format!("{}", max as u64 + rng.below(3)),
        _ => format!("{}", 1 + rng.below(max as u64)),
    }
}

#[test]
fn random_screens_match_libghostty() {
    let mut rng = Rng(0xdec_c0c5);
    let cases: Vec<_> = (0..2000)
        .map(|i| {
            let mut s = random_screen(&mut rng);
            for _ in 0..4 {
                let bits = rng.below(32);
                let id = rng.below(70000);
                let p: Vec<String> = [ROWS, COLS, ROWS, COLS]
                    .into_iter()
                    .map(|max| random_param(&mut rng, max))
                    .collect();
                s.push_str(&format!("\x1b[{bits}#y\x1b[{id};1;{}*y", p.join(";")));
            }
            (format!("random-{i}"), s.into_bytes())
        })
        .collect();
    assert_none(compare(COLS, ROWS, &cases));
}
