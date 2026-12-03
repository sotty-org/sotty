//! mode 2027 的断字上下文缓存：`print_unicode` 在一次调用里连续接上码点时带着上一次的断字状态，
//! 不从格子里重放。整块喂入会用到缓存，逐个字符喂入时每个字符单独一次调用、用不到。随机序列两种
//! 喂法的屏幕要完全一样。不需要 libghostty。
//!
//! 缓存只在两次 `extend_cluster` 之间没有别的操作时有效。下面几类情况各有片段覆盖：
//! - 接上以后 cluster 变宽、变窄、折到下一行（VS16、VS15、非零宽码点，行尾放不下）；
//! - 码点被丢掉、格子没变（没有 emoji 变体的字符后面的 VS，DECAWM 关时行尾放不下的变宽）；
//! - 码点数到上限后不再存（`MAX_GRAPHEME_CODEPOINTS`，长组合符串）；
//! - DECAWM 关时，ASCII 段写完或 cluster 变宽后光标停在最后一列、而最后一列原来有 Prepend 或
//!   Linker：前一格换成了另一格（`print_unicode` 的 `after_ascii` 提示和缓存记的格子都对不上），
//!   最后一列也可能被 Latin-1 盖掉；
//! - cluster 中间夹着 Latin-1 字符、光标移动、换行、模式切换、插入模式和 2027 开关。

use sotty_vt_difftest::sotty::Sotty;
use sotty_vt_difftest::{Compare, Reference, diff_with_history};

const PIECES: &[&str] = &[
    "a",
    " ",
    "\u{e9}", // é：Latin-1 在批量写入里不查 cluster，夹在 cluster 中间时缓存要作废
    "中",
    "\u{1f44d}", // 👍 Emoji_Modifier_Base
    "\u{1f468}", // 👨
    "\u{2764}",  // ❤ 有 emoji 变体
    "\u{2733}",  // ✳
    "\u{231a}",  // ⌚
    "\u{200d}",  // ZWJ
    "\u{fe0f}",  // VS16
    "\u{fe0e}",  // VS15
    "\u{1f3fd}", // 肤色修饰符
    "\u{1f1fa}", // 区域指示符
    "\u{1f1f8}",
    "\u{20e3}", // keycap
    "\u{301}",  // 组合重音
    "\u{301}\u{301}\u{301}\u{301}\u{301}\u{301}\u{301}\u{301}\u{301}\u{301}",
    "\u{1100}", // 韩文初声
    "\u{1161}", // 中声
    "\u{11a8}", // 终声
    "\u{ac00}", // 가
    "\u{915}",  // क
    "\u{94d}",  // virama
    "\u{93f}",  // ि SpacingMark
    "\u{600}",  // Prepend
    "\u{1cf5}", // GCB 为 Other 的 InCB Linker
    "\u{e0067}",
    "\r\n",
    "\r",
    "\x1b[D",
    "\x1b[3G",
    "\x1b[?7l",
    "\x1b[?7h",
    "\x1b[4h",
    "\x1b[4l",
    "\x1b[?2027l",
    "\x1b[?2027h",
];

/// 接在最后一列附近的片段后面：容易接上前一格、让 cluster 变宽或被丢掉的码点，以及 Latin-1。
const JOINERS: &[&str] = &[
    "\u{93f}",   // ि SpacingMark
    "\u{2764}",  // ❤
    "\u{2733}",  // ✳
    "\u{fe0f}",  // VS16
    "\u{915}",   // क
    "\u{e9}",    // é
    "\u{1f44d}", // 👍
    "\u{301}",
    "中",
];

/// xorshift64*，种子固定。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn whole_feed_matches_per_char_feed() {
    const SEED: u64 = 0xc1a5_7e11;
    let mut rng = Rng(SEED);
    let mut failures = Vec::new();
    for case in 0..6000 {
        sotty_vt_difftest::watchdog::case(SEED, case);
        let cols = [2, 3, 7][case % 3];
        let mut s = String::from("\x1b[?2027h");
        for _ in 0..1 + rng.below(40) {
            if rng.below(20) == 0 {
                // 最后一列写 Prepend 或 Linker，回到倒数第二、三列写一个 ASCII 字符，再接几个容易接上
                // 或变宽的码点。DECAWM 关时光标会停到最后一列，下一个码点的前一格是最后一列原来的字，
                // 不是刚写或刚接上的那一格，缓存记的格子对不上；最后一列也可能被 Latin-1 盖掉。
                let mark = ["\u{600}", "\u{1cf5}"][rng.below(2)];
                let ascii = ["a", " ", "~"][rng.below(3)];
                let back = 1 + rng.below(2) as u16;
                s.push_str(&format!("\x1b[{cols}G{mark}\x1b[{}G{ascii}", cols - back));
                for _ in 0..1 + rng.below(4) {
                    s.push_str(JOINERS[rng.below(JOINERS.len())]);
                }
            } else {
                s.push_str(PIECES[rng.below(PIECES.len())]);
            }
        }
        let mut whole = Sotty::new(cols, 4, 1 << 16);
        whole.feed(s.as_bytes());
        let mut each = Sotty::new(cols, 4, 1 << 16);
        let mut buf = [0; 4];
        for c in s.chars() {
            each.feed(c.encode_utf8(&mut buf).as_bytes());
        }
        let d = diff_with_history(&mut whole, &mut each, Compare::default());
        if !d.is_empty() {
            failures.push(format!("cols {cols} {s:?}\n  {}", d[0]));
            if failures.len() >= 8 {
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "整块喂和逐字符喂不一致：\n{}",
        failures.join("\n")
    );
}

/// cluster 存满码点以后，丢掉的码点不能进断字上下文：👍 加 31 个组合符存满，后面的 ZWJ 被丢掉，
/// 👨 照格子里的内容（没有 ZWJ）断开，另起一格。
#[test]
fn dropped_code_point_does_not_join_the_next() {
    let s = format!(
        "\x1b[?2027h\u{1f44d}{}\u{200d}\u{1f468}",
        "\u{301}".repeat(31)
    );
    let mut whole = Sotty::new(7, 4, 1 << 16);
    whole.feed(s.as_bytes());
    let d = whole.dump();
    assert_eq!(d.lines[0].cells[2].text, "\u{1f468}");
    let mut each = Sotty::new(7, 4, 1 << 16);
    let mut buf = [0; 4];
    for c in s.chars() {
        each.feed(c.encode_utf8(&mut buf).as_bytes());
    }
    assert!(diff_with_history(&mut whole, &mut each, Compare::default()).is_empty());
}
