//! kelp-vt 对 libghostty（主参照）。不一致又不在差异清单里的，算失败。

#![cfg(feature = "ghostty")]

mod common;

use common::*;
use kelp_vt_difftest::ghostty::{Ghostty, Scrollback};
use kelp_vt_difftest::kelp::Kelp;
use kelp_vt_difftest::{Compare, Reference, diff, feed_chunked};

fn pair() -> (Kelp, Ghostty) {
    (
        Kelp::new(COLS, ROWS, 1 << 20),
        Ghostty::new(COLS, ROWS, Scrollback::Lines(1000)),
    )
}

#[test]
fn cases_match_ghostty() {
    let mut failures = String::new();
    for (name, bytes) in CASES {
        let (mut k, mut g) = pair();
        feed_chunked(&mut k, bytes, 3);
        g.feed(bytes);
        let d = diff(&mut k, &mut g, Compare::default());
        if !d.is_empty() {
            failures.push_str(&format!("== {name}\n"));
            for x in d.iter().take(6) {
                failures.push_str(&format!("  {x}\n"));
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
    // M1 只截断不 reflow（M3 做），列数变化的用例先只打印；列数不变的必须一致。
    println!("{failures}");
    let strict: Vec<&str> = RESIZE_CASES
        .iter()
        .filter(|(_, _, sizes, _)| sizes.iter().all(|&(c, _)| c == COLS))
        .map(|(name, ..)| *name)
        .filter(|name| failures.contains(&format!("== {name}\n")))
        .collect();
    assert!(
        strict.is_empty(),
        "列数不变的 resize 用例不一致：{strict:?}"
    );
}
