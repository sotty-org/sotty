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
    (67, true, "decrqm-unimplemented-modes"),
    (1035, true, "decrqm-unimplemented-modes"),
    (1039, true, "decrqm-unimplemented-modes"),
    (2033, true, "decrqm-unimplemented-modes"),
    (1036, true, "decrqm-unimplemented-modes"),
    (2048, true, "decrqm-unimplemented-modes"),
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

/// 要比的模式号：ANSI 0–30，DEC 0–120、1000–1070、2000–2100 和几个零散的。
fn modes() -> impl Iterator<Item = (u16, bool)> {
    let ansi = (0..=30).map(|n| (n, false));
    let dec = (0..=120)
        .chain(1000..=1070)
        .chain(2000..=2100)
        .chain([5522, 7727, 8452])
        .map(|n| (n, true));
    ansi.chain(dec)
}

fn known(n: u16, dec: bool) -> bool {
    KNOWN.iter().any(|&(m, d, _)| (m, d) == (n, dec))
}

#[test]
fn decrqm_matches_libghostty() {
    let mut failures = Vec::new();
    let mut known_seen = Vec::new();
    for (n, is_dec) in modes() {
        let q = if is_dec { "?" } else { "" };
        let (k, g) = replies(&format!("\x1b[{q}{n}$p"));
        if known(n, is_dec) {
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

/// 47、1047、1049 进了 alt screen 以后，三个号都查一遍。查的就是进入用的那个号时和 libghostty 一样；
/// 查另外两个号，kelp 照 xterm 报 1（在 alt screen 上），libghostty 报 2（divergences.toml 的
/// decrqm-alt-screen-numbers）。
#[test]
fn decrqm_alt_screen_numbers() {
    const ALT: [u16; 3] = [47, 1047, 1049];
    for enter in ALT {
        for query in ALT {
            let (k, g) = replies(&format!("\x1b[?{enter}h\x1b[?{query}$p"));
            if query == enter {
                assert_eq!(k, g, "?{enter}h 之后查 ?{query}");
            } else {
                assert_eq!(
                    k,
                    format!("\x1b[?{query};1$y"),
                    "kelp：?{enter}h 之后查 ?{query}"
                );
                assert_eq!(
                    g,
                    format!("\x1b[?{query};2$y"),
                    "ghostty：?{enter}h 之后查 ?{query}"
                );
            }
        }
    }
}

/// 设置、重置、设置后 DECSTR、设置后 RIS，再查，应答也要一样：DECSTR 复位哪些模式和 libghostty 的
/// softReset 一致。DECKPAM、DECKPNM（ESC =、ESC >）和 ?66 是同一个状态。
#[test]
fn decrqm_after_changes_matches_libghostty() {
    let mut failures = Vec::new();
    for (n, is_dec) in modes().filter(|&(n, d)| !known(n, d)) {
        let q = if is_dec { "?" } else { "" };
        let (set, reset) = (format!("\x1b[{q}{n}h"), format!("\x1b[{q}{n}l"));
        for change in [
            set.clone(),
            reset.clone(),
            format!("{set}{reset}"),
            format!("{set}\x1b[!p"),
            format!("{set}\x1bc"),
        ] {
            let (k, g) = replies(&format!("{change}\x1b[{q}{n}$p"));
            if k != g {
                failures.push(format!("{change:?}: kelp {k:?}, ghostty {g:?}"));
            }
        }
    }
    for change in [
        "\x1b=",
        "\x1b=\x1b>",
        "\x1b[?66h\x1b>",
        "\x1b=\x1b[?66l",
        "\x1b=\x1b[!p",
        "\x1b=\x1bc",
    ] {
        let (k, g) = replies(&format!("{change}\x1b[?66$p"));
        if k != g {
            failures.push(format!("{change:?}: kelp {k:?}, ghostty {g:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} 处和 libghostty 不同：\n{}",
        failures.len(),
        failures.join("\n")
    );
}
