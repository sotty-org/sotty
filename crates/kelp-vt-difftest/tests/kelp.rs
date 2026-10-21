//! kelp-vt 对 libghostty（主参照）。不一致又不在差异清单里的，算失败。

#![cfg(feature = "ghostty")]

mod common;

use common::*;
use kelp_vt_difftest::ghostty::{Ghostty, Scrollback};
use kelp_vt_difftest::kelp::Kelp;
use kelp_vt_difftest::{Compare, Reference, diff, diff_lines_of, feed_chunked};

fn pair() -> (Kelp, Ghostty) {
    (
        Kelp::new(COLS, ROWS, 1 << 20),
        Ghostty::new(COLS, ROWS, Scrollback::Lines(1000)),
    )
}

/// 每个用例在 DEC 2027 开（默认）、关下各跑一遍；kelp 整块喂一遍（PTY 读到的通常是整块，走批量
/// 写入），按 3 字节切块再喂一遍（码点、控制序列被切开）。
#[test]
fn cases_match_ghostty() {
    let mut failures = String::new();
    for (mode, prefix) in [("2027 开", ""), ("2027 关", "\x1b[?2027l")] {
        for (name, bytes) in CASES {
            let bytes = [prefix.as_bytes(), bytes].concat();
            for (feed, chunk) in [("整块", bytes.len().max(1)), ("3 字节", 3)] {
                let (mut k, mut g) = pair();
                feed_chunked(&mut k, &bytes, chunk);
                g.feed(&bytes);
                let d = diff(&mut k, &mut g, Compare::default());
                if d.is_empty() {
                    continue;
                }
                failures.push_str(&format!("== {name}（{mode}，{feed}）\n"));
                for x in d.iter().take(6) {
                    failures.push_str(&format!("  {x}\n"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "kelp ≠ ghostty：\n{failures}");
}

#[test]
fn resize_cases_match_ghostty() {
    let mut failures = String::new();
    for (name, before, sizes, after) in RESIZE_CASES {
        let (mut k, mut g) = pair();
        k.feed(before);
        g.feed(before);
        for &(c, r) in *sizes {
            k.resize(c, r);
            g.resize(c, r);
        }
        let d1 = diff(&mut k, &mut g, Compare::default());
        k.feed(after);
        g.feed(after);
        let d2 = diff(&mut k, &mut g, Compare::default());
        if !d1.is_empty() || !d2.is_empty() {
            failures.push_str(&format!("== {name}\n"));
            for x in d1.iter().chain(&d2).take(6) {
                failures.push_str(&format!("  {x}\n"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "resize 用例和 libghostty 不一致：\n{failures}"
    );
}

/// 主屏没有 scrollback 时变窄又变矮：改行数推出顶部的行要和活动区一起 reflow，接回折下来的续行；
/// 以前滚动推出去的行不参加（libghostty 滚动时已经删了）。
#[test]
fn resize_without_scrollback_matches_ghostty() {
    let mut failures = String::new();
    for (before, sizes) in [
        ("abcdefghijklmn\r\nx", &[(6, 2)][..]),
        ("abcdefghijklmn\r\nx", &[(6, 2), (10, 3)]),
        ("abcdefghijklmn\r\nx\r\ny\r\nz", &[(6, 2)]),
        // 第一行 abcdefghij 已经滚出去了，klmnopqrst 是活动区第一行的续行。
        ("abcdefghijklmnopqrstuvwxyz\r\nx", &[(6, 2)]),
        ("abcdefghijklmnopqrstuvwxyz\r\nx", &[(6, 3)]),
        ("abcdefghijklmnopqrstuvwxyz\r\nx", &[(20, 3)]),
    ] {
        let mut k = Kelp::new(10, 3, 0);
        let mut g = Ghostty::new(10, 3, Scrollback::Bytes(0));
        k.feed(before.as_bytes());
        g.feed(before.as_bytes());
        for &(c, r) in sizes {
            k.resize(c, r);
            g.resize(c, r);
        }
        let d = diff(&mut k, &mut g, Compare::default());
        if !d.is_empty() {
            failures.push_str(&format!("== {before:?} {sizes:?}\n"));
            for x in d.iter().take(4) {
                failures.push_str(&format!("  {x}\n"));
            }
        }
    }
    assert!(failures.is_empty(), "kelp ≠ ghostty：\n{failures}");
}

/// R-27：scrollback 跨好几页时软换行的行改列数，再改回来。每次都逐格比较屏幕和 scrollback。
#[test]
fn resize_long_scrollback_matches_ghostty() {
    let mut input = String::new();
    for i in 0..3000 {
        // 长短交替，有的行正好填满、有的跨两三行，夹着宽字符。
        input.push_str(&format!("{i:04} {}\r\n", "中文 abc ".repeat(i % 7)));
    }
    resize_and_compare(&input, &[(13, 6), (47, 9), (20, 6)]);
}

/// 一条逻辑行里每格一种样式（1500 种）：reflow 时目标页的样式表会写满、在一段拷贝的中途压缩，
/// 已经写进这一段的格子也要算在用。
#[test]
fn resize_many_styles_matches_ghostty() {
    let mut input = String::new();
    for i in 0..1500 {
        input.push_str(&format!(
            "\x1b[38;5;{};48;5;{}m{}",
            i % 256,
            i / 256,
            (b'a' + (i % 26) as u8) as char
        ));
    }
    input.push_str("\x1b[m\r\n");
    resize_and_compare(&input, &[(30, 6), (47, 6), (20, 6)]);
}

/// 写入 `input`，依次改成 `sizes` 里的尺寸，每次都逐格比较屏幕和 scrollback。
fn resize_and_compare(input: &str, sizes: &[(u16, u16)]) {
    let mut k = Kelp::new(COLS, ROWS, 16 << 20);
    let mut g = Ghostty::new(COLS, ROWS, Scrollback::Lines(100_000));
    k.feed(input.as_bytes());
    g.feed(input.as_bytes());
    for &(c, r) in sizes {
        k.resize(c, r);
        g.resize(c, r);
        let d = diff(&mut k, &mut g, Compare::default());
        assert!(
            d.is_empty(),
            "{c}x{r} 之后屏幕不一致：{:?}",
            &d[..d.len().min(4)]
        );
        let (kh, gh) = (k.history_lines(), g.history_lines());
        assert_eq!(kh.len(), gh.len(), "{c}x{r} 之后 scrollback 行数");
        let d = diff_lines_of(&k, &kh, &g, &gh, Compare::default());
        assert!(
            d.is_empty(),
            "{c}x{r} 之后 scrollback 不一致：{:?}",
            &d[..d.len().min(4)]
        );
    }
}

/// DCH 在第 0 行、上一行是 scrollback 的最后一行时，那一行可能在上一页里（换页时活动区整个
/// 搬进新页）。前面垫的行数扫过一次换页，每次都和 libghostty 比。
#[test]
fn dch_row0_after_history_head_across_pages() {
    let mut bad = Vec::new();
    for k in 2960..3020 {
        let mut s: String = (0..k).map(|i| format!("{i}\r\n")).collect();
        s.push_str("\t\tabc叠\r\n\r\n\r\n\r\n\r\n\x1b[1;2H\x1b[P\x1b[6;1H");
        let mut kelp = Kelp::new(COLS, ROWS, 16 << 20);
        let mut g = Ghostty::new(COLS, ROWS, Scrollback::Lines(100_000));
        kelp.feed(s.as_bytes());
        g.feed(s.as_bytes());
        kelp.resize(COLS, ROWS + 1);
        g.resize(COLS, ROWS + 1);
        if !diff(&mut kelp, &mut g, Compare::default()).is_empty() {
            bad.push(k);
        }
    }
    assert!(bad.is_empty(), "垫这么多行时 kelp ≠ ghostty：{bad:?}");
}
