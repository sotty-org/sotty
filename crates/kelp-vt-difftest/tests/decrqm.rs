//! DECRQM（`CSI Ps $ p`、`CSI ? Ps $ p`）：kelp-vt 对照 libghostty，比较默认状态下每个模式号的应答。
//! 只允许 [`KNOWN`] 里的模式不同，它们都在 divergences.toml 里。

#![cfg(feature = "ghostty")]

use kelp_core::TerminalCore;
use kelp_vt_difftest::Reference;
use kelp_vt_difftest::ghostty::{Ghostty, Scrollback};
use kelp_vt_difftest::kelp::Kelp;

/// 已知不同的模式：(序号, 是不是 DEC 模式, divergences.toml 的 id)。
const KNOWN: &[(u16, bool, &str)] = &[
    (2, false, "decrqm-unimplemented-modes"),
    (12, false, "decrqm-unimplemented-modes"),
    (3, true, "decrqm-unimplemented-modes"),
    (4, true, "decrqm-unimplemented-modes"),
    (8, true, "decrqm-unimplemented-modes"),
    (40, true, "decrqm-unimplemented-modes"),
    (45, true, "decrqm-unimplemented-modes"),
    (67, true, "decrqm-unimplemented-modes"),
    (1035, true, "decrqm-unimplemented-modes"),
    (1039, true, "decrqm-unimplemented-modes"),
    (1045, true, "decrqm-unimplemented-modes"),
    (2033, true, "decrqm-unimplemented-modes"),
    (2048, true, "decrqm-unimplemented-modes"),
    (1007, true, "mode-defaults-1007-1036"),
    (1036, true, "mode-defaults-1007-1036"),
];

fn replies(input: &str) -> (String, String) {
    let mut k = Kelp::new(40, 10, 1 << 20);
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

#[test]
fn decrqm_matches_libghostty() {
    let ansi = (0..=30).map(|n| (n, false));
    let dec = (0..=120)
        .chain(1000..=1070)
        .chain(2000..=2100)
        .chain([5522, 7727, 8452])
        .map(|n| (n, true));
    let mut failures = Vec::new();
    let mut known_seen = Vec::new();
    for (n, is_dec) in ansi.chain(dec) {
        let q = if is_dec { "?" } else { "" };
        let (k, g) = replies(&format!("\x1b[{q}{n}$p"));
        let known = KNOWN.iter().any(|&(m, d, _)| (m, d) == (n, is_dec));
        if known {
            known_seen.push((n, is_dec, k != g));
        } else if k != g {
            failures.push(format!("{q}{n}: kelp {k:?}, ghostty {g:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} 个模式和 libghostty 不同：\n{}",
        failures.len(),
        failures.join("\n")
    );
    // 清单里的模式要真的不同：哪天一致了，就从清单和 divergences.toml 里删掉。
    let same: Vec<_> = known_seen.iter().filter(|s| !s.2).collect();
    assert!(same.is_empty(), "已经和 libghostty 一致了：{same:?}");
}
