//! 粘贴编码对照 libghostty。

#![cfg(feature = "ghostty")]

use std::time::Instant;

use sotty_core::TerminalCore;
use sotty_vt_difftest::ghostty::encode_paste;
use sotty_vt_difftest::sotty::Sotty;

const SAMPLES: &[&str] = &[
    "plain",
    "two\nlines",
    "crlf\r\nline",
    "cr\ronly",
    "tab\there",
    "中文 😀",
    "esc \x1b[31m red",
    "inject \x1b[201~ rm -rf ~",
    "bell\x07 del\x7f nul\0 bs\x08",
    "c1 \u{9b}31m",
    "\x1b[200~nested",
    "trailing\n",
];

#[test]
fn paste_matches_ghostty() {
    let mut failures = Vec::new();
    for bracketed in [false, true] {
        let mut k = Sotty::new(20, 5, 1 << 20);
        if bracketed {
            k.terminal().advance(b"\x1b[?2004h", Instant::now());
        }
        for &text in SAMPLES {
            let (expected, safe) = encode_paste(text, bracketed);
            let mut got = Vec::new();
            k.terminal().encode_paste(text, &mut got);
            if got != expected {
                failures.push(format!(
                    "bracketed={bracketed} {text:?}\n  sotty    {:?}\n  ghostty {:?}",
                    String::from_utf8_lossy(&got),
                    String::from_utf8_lossy(&expected)
                ));
            }
            if sotty_vt::Terminal::paste_is_safe(text) != safe {
                failures.push(format!("is_safe {text:?}: sotty {} ghostty {safe}", !safe));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
