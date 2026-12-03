//! 逐码点比较字宽：sotty-vt 对照 libghostty，DEC 2027 关、开各一遍。每个码点写成一行 `a<cp>b`，
//! 比较前几格的文本和宽窄标记，零宽、单宽、双宽和"并进前一格"都能看出来。2027 开时还顺带比了
//! `a` 和这个码点之间断不断开、接上以后 cluster 变不变宽。

#![cfg(feature = "ghostty")]

use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;
use sotty_vt_difftest::{Compare, Line, Reference, Wide, diff_dumps_of};

const COLS: u16 = 8;
const ROWS: u16 = 128;

/// 一行前四格的 (文本, 宽窄)。
fn shape(l: &Line) -> Vec<(String, Wide)> {
    l.cells
        .iter()
        .take(4)
        .map(|c| (c.text.clone(), c.wide))
        .collect()
}

/// 从 U+00A0 起的全部码点：再往前是 ASCII 和 C1 控制字符；代理区不是字符。
fn all() -> Vec<char> {
    (0xa0..=0x10ffff).filter_map(char::from_u32).collect()
}

#[test]
fn every_codepoint_has_the_same_width_as_libghostty() {
    assert_none(check("\x1b[?2027l", &all(), ""));
}

#[test]
fn every_codepoint_clusters_like_libghostty() {
    assert_none(check("\x1b[?2027h", &all(), ""));
}

/// GCB 为 Control 又能进打印路径的码点（U+00AD、U+200B、U+2028、U+FEFF……），后面跟组合字符、ZWJ、
/// SpacingMark、肤色修饰符、VS16，前面放 Prepend。libghostty 断字不看 Control（uucode 的
/// grapheme_break_no_control 把它当 Other），组合字符接在它上面。
#[test]
fn control_codepoints_cluster_like_libghostty() {
    let controls: Vec<char> = all()
        .into_iter()
        .filter(|&c| sotty_vt::unicode::props(c).gcb() == sotty_vt::unicode::Gcb::Control)
        .collect();
    assert!(controls.len() > 3000, "{} 个", controls.len());
    let mut bad = Vec::new();
    for mode in ["\x1b[?2027h", "\x1b[?2027l"] {
        for after in [
            "\u{301}",
            "\u{200d}",
            "\u{903}",
            "\u{1f3fb}",
            "\u{fe0f}",
            "\u{ad}",
        ] {
            bad.extend(check(mode, &controls, after));
        }
        // Prepend 后面接 Control。
        let prepend: Vec<String> = controls.iter().map(|c| format!("\u{600}{c}")).collect();
        bad.extend(check_strs(mode, &prepend));
    }
    assert_none(bad);
}

fn assert_none(bad: Vec<String>) {
    assert!(bad.is_empty(), "{} 个不同：\n{}", bad.len(), bad.join(""));
}

fn check(mode: &str, cps: &[char], after: &str) -> Vec<String> {
    let lines: Vec<String> = cps.iter().map(|c| format!("{c}{after}")).collect();
    check_strs(mode, &lines)
}

/// 每个 `items` 写成一行 `a<item>b`，比较前几格，返回不同的。
fn check_strs(mode: &str, items: &[String]) -> Vec<String> {
    let mut sotty = Sotty::new(COLS, ROWS, 0);
    let mut ghostty = Ghostty::new(COLS, ROWS, Scrollback::Lines(0));
    sotty.feed(mode.as_bytes());
    ghostty.feed(mode.as_bytes());
    let mut bad = Vec::new();
    for batch in items.chunks(ROWS as usize) {
        let mut s = String::from("\x1b[H\x1b[2J");
        for (i, item) in batch.iter().enumerate() {
            if i > 0 {
                s.push_str("\r\n");
            }
            s.push('a');
            s.push_str(item);
            s.push('b');
        }
        sotty.feed(s.as_bytes());
        ghostty.feed(s.as_bytes());
        let (dk, dg) = (sotty.dump(), ghostty.dump());
        for (i, item) in batch.iter().enumerate() {
            let (k, g) = (shape(&dk.lines[i]), shape(&dg.lines[i]));
            if k != g {
                bad.push((item, k, g));
            }
        }
        // 字宽一致时，整屏的格子、光标也要一致。两边都没有 scrollback（上限 0），不用比。
        if bad.is_empty()
            && let Some(d) = diff_dumps_of(&sotty, &dk, &ghostty, &dg, Compare::default()).first()
        {
            panic!("{mode:?}：{d}");
        }
    }
    bad.iter()
        .map(|(item, k, g)| {
            let cps: Vec<String> = item
                .chars()
                .map(|c| format!("U+{:04X}", c as u32))
                .collect();
            format!(
                "{mode:?} {}\n    sotty    {k:?}\n    ghostty {g:?}\n",
                cps.join(" ")
            )
        })
        .collect()
}
