//! DECRQM（`CSI Ps $ p`、`CSI ? Ps $ p`）：sotty-vt 对照 libghostty，比较默认状态下每个模式号的应答。
//! 只允许 [`KNOWN`] 里的模式不同，它们都在 divergences.toml 里。

#![cfg(feature = "ghostty")]

use sotty_core::TerminalCore;
use sotty_vt_difftest::Reference;
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;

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
            failures.push(format!("{q}{n}: sotty {k:?}, ghostty {g:?}"));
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
/// 查另外两个号，sotty 照 xterm 报 1（在 alt screen 上），libghostty 报 2（divergences.toml 的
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
                    "sotty：?{enter}h 之后查 ?{query}"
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
                failures.push(format!("{change:?}: sotty {k:?}, ghostty {g:?}"));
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
            failures.push(format!("{change:?}: sotty {k:?}, ghostty {g:?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} 处和 libghostty 不同：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// XTSAVE、XTRESTORE（`CSI ? Pm s`、`CSI ? Pm r`）之后再查，应答要和 libghostty 一样：恢复成存的值；
/// 没存过的恢复成默认值；RIS 清掉存的值，DECSTR 不清。
#[test]
fn xtsave_xtrestore_matches_libghostty() {
    let mut failures = Vec::new();
    for n in modes().filter(|&(n, d)| d && !known(n, d)).map(|(n, _)| n) {
        let (set, reset) = (format!("\x1b[?{n}h"), format!("\x1b[?{n}l"));
        let (save, restore) = (format!("\x1b[?{n}s"), format!("\x1b[?{n}r"));
        for change in [
            format!("{set}{save}{reset}{restore}"),
            format!("{reset}{save}{set}{restore}"),
            format!("{set}{restore}"),
            format!("{reset}{restore}"),
            format!("{set}{save}{reset}{save}{set}{restore}"),
            format!("{set}{save}\x1b[!p{reset}{restore}"),
            format!("{set}{save}\x1bc{reset}{restore}"),
            format!("{set}{save}{reset}{restore}{reset}{restore}"),
        ] {
            let (k, g) = replies(&format!("{change}\x1b[?{n}$p"));
            // 没存过（包括 RIS 之后）的 ?2027：sotty 恢复成默认的开，libghostty 恢复成编译时的默认值
            // 关（ModeState.saved 初值是 ModePacked{}，宿主用 setDefault 设的默认值不进 saved；
            // divergences.toml 的 xtrestore-unsaved-default）。
            let unsaved = !change.contains(&save) || change.contains("\x1bc");
            if n == 2027 && unsaved {
                assert_eq!(k, "\x1b[?2027;1$y", "sotty {change:?}");
                assert_eq!(g, "\x1b[?2027;2$y", "ghostty {change:?}");
            } else if k != g {
                failures.push(format!("{change:?}: sotty {k:?}, ghostty {g:?}"));
            }
        }
    }
    // 一条里存、恢复几个模式；不认识的模式（?4、?8）夹在中间也不影响别的。
    for change in [
        "\x1b[?7;25;66s\x1b[?7l\x1b[?25l\x1b[?66h\x1b[?7;25;66r",
        "\x1b[?7;4;25s\x1b[?7l\x1b[?25l\x1b[?8;7;25r",
        "\x1b[?7s\x1b[?7l\x1b[s\x1b[r\x1b[?7r",
    ] {
        for q in [7, 25, 66] {
            let (k, g) = replies(&format!("{change}\x1b[?{q}$p"));
            if k != g {
                failures.push(format!("{change:?} ?{q}: sotty {k:?}, ghostty {g:?}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} 处和 libghostty 不同：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// XTSAVE 存 47、1047、1049 时存的是在不在 alt screen（和 DECRQM 一样，xterm 三个号共用
/// DP_X_ALTBUF 一个槽，存 whichBuf）。用同一个号存、恢复时和 libghostty 一样（上面的
/// xtsave_xtrestore_matches_libghostty）；用 1047 进、存 1049、出来再恢复 1049，sotty 回到 alt
/// screen，libghostty 存的是 1049 自己那一位（关），留在主屏（divergences.toml 的
/// decrqm-alt-screen-numbers）。
#[test]
fn xtsave_alt_screen_numbers() {
    let (k, g) = replies("\x1b[?1047h\x1b[?1049s\x1b[?1047l\x1b[?1049r\x1b[?1049$p");
    assert_eq!(k, "\x1b[?1049;1$y");
    assert_eq!(g, "\x1b[?1049;2$y");
}
