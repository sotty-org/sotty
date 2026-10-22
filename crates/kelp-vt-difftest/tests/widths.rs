//! 逐码点比较字宽：kelp-vt 对照 libghostty，DEC 2027 关、开各一遍。每个码点写成一行 `a<cp>b`，
//! 比较前几格的文本和宽窄标记，零宽、单宽、双宽和"并进前一格"都能看出来。2027 开时还顺带比了
//! `a` 和这个码点之间断不断开、接上以后 cluster 变不变宽。

#![cfg(feature = "ghostty")]

use kelp_vt_difftest::ghostty::{Ghostty, Scrollback};
use kelp_vt_difftest::kelp::Kelp;
use kelp_vt_difftest::{Compare, Line, Reference, Wide, diff_dumps_of};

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

#[test]
fn every_codepoint_has_the_same_width_as_libghostty() {
    check("\x1b[?2027l");
}

#[test]
fn every_codepoint_clusters_like_libghostty() {
    check("\x1b[?2027h");
}

fn check(mode: &str) {
    let mut kelp = Kelp::new(COLS, ROWS, 0);
    let mut ghostty = Ghostty::new(COLS, ROWS, Scrollback::Lines(0));
    kelp.feed(mode.as_bytes());
    ghostty.feed(mode.as_bytes());
    // 从 U+00A0 起：再往前是 ASCII 和 C1 控制字符；代理区不是字符。
    let cps: Vec<char> = (0xa0..=0x10ffff).filter_map(char::from_u32).collect();
    let mut bad = Vec::new();
    for batch in cps.chunks(ROWS as usize) {
        let mut s = String::from("\x1b[H\x1b[2J");
        for (i, c) in batch.iter().enumerate() {
            if i > 0 {
                s.push_str("\r\n");
            }
            s.push('a');
            s.push(*c);
            s.push('b');
        }
        kelp.feed(s.as_bytes());
        ghostty.feed(s.as_bytes());
        let (dk, dg) = (kelp.dump(), ghostty.dump());
        for (i, c) in batch.iter().enumerate() {
            let (k, g) = (shape(&dk.lines[i]), shape(&dg.lines[i]));
            if k != g {
                bad.push((*c, k, g));
            }
        }
        // 字宽一致时，整屏的格子、光标也要一致。两边都没有 scrollback（上限 0），不用比。
        if bad.is_empty()
            && let Some(d) = diff_dumps_of(&kelp, &dk, &ghostty, &dg, Compare::default()).first()
        {
            panic!("{mode:?}：{d}");
        }
    }
    let report: String = bad
        .iter()
        .map(|(c, k, g)| {
            format!(
                "U+{:04X}\n    kelp    {k:?}\n    ghostty {g:?}\n",
                *c as u32
            )
        })
        .collect();
    assert!(
        bad.is_empty(),
        "{mode:?}：{} 个码点不同：\n{report}",
        bad.len()
    );
}
