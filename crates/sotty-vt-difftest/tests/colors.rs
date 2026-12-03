//! 颜色查询和设置（OSC 4/10/11/12/104/110/111/112）、配色方案（DSR 996、DECRQM 2031）：
//! sotty-vt 对照 libghostty，比较写回 PTY 的应答。每个用例后面都接一段探针，查询全部 256 色和
//! 10/11/12，所以只设置不查询的用例也能比出状态差异。

#![cfg(feature = "ghostty")]

use sotty_core::{Appearance, Palette, Rgb, TerminalCore};
use sotty_vt_difftest::Reference;
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;

/// 查询全部颜色。分成几条 OSC 4，每条 32 个，免得碰到 OSC 长度上限。
fn probe() -> String {
    let mut s = String::new();
    for start in (0..256).step_by(32) {
        s.push_str("\x1b]4");
        for i in start..start + 32 {
            s.push_str(&format!(";{i};?"));
        }
        s.push('\x07');
    }
    s.push_str("\x1b]10;?;?;?\x1b\\");
    s
}

fn cases() -> Vec<(&'static str, String)> {
    let c = |name, s: &str| (name, s.to_string());
    vec![
        // 查询：终止符跟着请求走，10 起一条可以连着查 11、12。
        c("fg-bel", "\x1b]10;?\x07"),
        c("bg-st", "\x1b]11;?\x1b\\"),
        c("cursor-unset", "\x1b]12;?\x07"),
        c("dynamic-chain", "\x1b]10;?;?;?\x07"),
        c("dynamic-chain-from-11", "\x1b]11;?;?;?\x07"),
        c("dynamic-chain-from-12", "\x1b]12;?;?\x07"),
        c("palette-several", "\x1b]4;1;?;2;?;255;?\x07"),
        c("palette-many-params", &probe()),
        // 设置后查询，各种写法。
        c("set-fg-hex", "\x1b]10;#ff8000\x07\x1b]10;?\x07"),
        c("set-bg-rgb", "\x1b]11;rgb:12/34/56\x07\x1b]11;?\x07"),
        c("set-cursor", "\x1b]12;#00ff00;?\x07"),
        c("set-then-query-same-osc", "\x1b]4;1;#102030;1;?\x07"),
        c("spec-short-hex", "\x1b]4;1;#fff;2;#800;3;#FfF\x07"),
        c("spec-long-hex", "\x1b]4;1;#800800800;2;#800080008000\x07"),
        c(
            "spec-rgb-widths",
            "\x1b]4;1;rgb:8/8/8;2;rgb:800/800/800;3;rgb:8000/0/ffff\x07",
        ),
        c("spec-rgb-too-wide", "\x1b]4;1;rgb:fffff/0/0;2;#123456\x07"),
        c(
            "spec-rgb-uppercase-prefix",
            "\x1b]4;1;RGB:ff/00/00;2;#123456\x07",
        ),
        c("spec-whitespace", "\x1b]4;1; #ff0000 ;2;#123456\x07"),
        c("spec-bare-hex", "\x1b]4;1;ff0000;2;0f0\x07"),
        c("spec-rgb-missing-part", "\x1b]4;1;rgb:ff/00;2;#123456\x07"),
        c(
            "spec-rgb-extra-part",
            "\x1b]4;1;rgb:ff/00/00/00;2;#123456\x07",
        ),
        c("spec-hash-bad-length", "\x1b]4;1;#12345;2;#123456\x07"),
        // 解析失败、空字段、越界序号。
        c("palette-bad-spec-stops", "\x1b]4;1;bad;2;?\x07"),
        c("palette-bad-index-stops", "\x1b]4;a;?;1;?\x07"),
        c("palette-plus-index", "\x1b]4;+1;?;2;?\x07"),
        c("palette-leading-zero", "\x1b]4;001;?\x07"),
        c(
            "palette-special-index",
            "\x1b]4;256;?;1;?;260;#ffffff;2;?\x07",
        ),
        c("palette-special-out-of-range", "\x1b]4;261;?;1;?\x07"),
        c("palette-index-too-big", "\x1b]4;300;?;1;?\x07"),
        c("palette-index-overflow", "\x1b]4;99999;?;1;?\x07"),
        c("palette-dangling-index", "\x1b]4;1;?;2\x07"),
        c("palette-empty-fields", "\x1b]4;;1;;?\x07"),
        c("dynamic-bad-spec-stops", "\x1b]10;bad;?\x07"),
        c("dynamic-empty-field", "\x1b]10;;?\x07"),
        c("dynamic-past-cursor", "\x1b]12;?;?;?;?\x07"),
        // 恢复默认。
        c("reset-one", "\x1b]4;1;#123456;2;#123456\x07\x1b]104;1\x07"),
        c("reset-all", "\x1b]4;1;#123456;2;#123456\x07\x1b]104\x07"),
        c("reset-all-empty-param", "\x1b]4;1;#123456\x07\x1b]104;\x07"),
        c(
            "reset-two-empty-params",
            "\x1b]4;1;#123456\x07\x1b]104;;\x07",
        ),
        c(
            "reset-invalid-index",
            "\x1b]4;1;#123456\x07\x1b]104;abc\x07",
        ),
        c(
            "reset-mixed",
            "\x1b]4;1;#123456;2;#123456;3;#123456\x07\x1b]104;1;abc;3\x07",
        ),
        c("reset-special-only", "\x1b]4;1;#123456\x07\x1b]104;256\x07"),
        c(
            "reset-empty-then-index",
            "\x1b]4;1;#123456;2;#123456\x07\x1b]104;;2\x07",
        ),
        c("reset-fg", "\x1b]10;#123456\x07\x1b]110\x07"),
        c("reset-bg", "\x1b]11;#123456\x07\x1b]111\x07"),
        c("reset-cursor", "\x1b]12;#123456\x07\x1b]112\x07"),
        c("reset-fg-with-param", "\x1b]10;#123456\x07\x1b]110;x\x07"),
        c("reset-fg-empty-param", "\x1b]10;#123456\x07\x1b]110;\x07"),
        // RIS 恢复调色板。OSC 10/11/12 的颜色 sotty 也恢复，libghostty 不恢复（divergences.toml 的
        // ris-dynamic-colors），所以这里只设调色板。
        c("ris-resets-palette", "\x1b]4;1;#123456\x07\x1bc"),
        c("decstr-resets-palette", "\x1b]4;1;#123456\x07\x1b[!p"),
        c("decstr-keeps-dynamic", "\x1b]11;#123456\x07\x1b[!p"),
        // 应答顺序：颜色应答和 DA1 按请求的顺序排。
        c(
            "order-with-da1",
            "\x1b]11;?\x07\x1b[c\x1b]4;1;?;2;?\x1b\\\x1b[c\x1b]10;?\x07",
        ),
        // 配色方案。996 的语义不同（divergences.toml 的 dsr-996-appearance）：sotty 报主题的明暗，
        // libghostty 问嵌入方；这里让 libghostty 的回调报同一个明暗，比较格式和顺序。
        c("dsr-996", "\x1b[?996n"),
        c("dsr-996-then-da1", "\x1b[?996n\x1b[c\x1b]11;?\x07"),
        // DECID（ESC Z）按 DA1 答。
        c("decid-like-da1", "\x1b]11;?\x07\x1bZ\x1b[c"),
        c("dsr-996-ignores-osc-11", "\x1b]11;#ffffff\x07\x1b[?996n"),
        c("decrqm-2031-default", "\x1b[?2031$p"),
        c(
            "decrqm-2031-set",
            "\x1b[?2031h\x1b[?2031$p\x1b[?2031l\x1b[?2031$p",
        ),
        c("decrqm-2031-after-ris", "\x1b[?2031h\x1bc\x1b[?2031$p"),
    ]
}

fn run(input: &str, palette: &Palette) -> (String, String) {
    let full = format!("{input}{}", probe());
    let mut k = Sotty::new(40, 10, 1 << 20);
    k.terminal().set_palette(palette);
    k.feed(full.as_bytes());
    let mut out = Vec::new();
    k.terminal().take_replies(&mut out);

    let mut g = Ghostty::new(40, 10, Scrollback::Bytes(1 << 20));
    g.set_palette(palette);
    g.set_color_scheme(Some(palette.appearance == Appearance::Light));
    g.feed(full.as_bytes());
    (
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&g.take_replies()).into_owned(),
    )
}

fn check(cases: &[(&str, String)], palette: &Palette) {
    let mut failures = Vec::new();
    for (name, input) in cases {
        let (k, g) = run(input, palette);
        if k != g {
            // 只列出第一处不同附近的内容，免得探针的几千字节淹没差异。
            let at = k
                .bytes()
                .zip(g.bytes())
                .position(|(a, b)| a != b)
                .unwrap_or(k.len().min(g.len()));
            let from = k[..at].rfind('\x1b').unwrap_or(0);
            let end = |s: &str| (at + 60).min(s.len());
            failures.push(format!(
                "{name}: 第 {at} 字节起不同\n  sotty    {:?}\n  ghostty {:?}",
                &k[from..end(&k)],
                &g[from..end(&g)]
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} 个用例和 libghostty 不同：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn colors_match_libghostty() {
    check(&cases(), &Palette::xterm());
}

/// 浅色主题：DSR 996 报浅色，查询和恢复默认都用这份调色板。
#[test]
fn light_palette_matches_libghostty() {
    let mut light = Palette::xterm();
    light.fg = Rgb::new(0x20, 0x20, 0x20);
    light.bg = Rgb::new(0xfa, 0xfa, 0xfa);
    light.cursor = Some(Rgb::new(0x00, 0x60, 0xc0));
    light.indexed[1] = Rgb::new(0xa0, 0x10, 0x10);
    light.appearance = Appearance::Light;
    let cases: Vec<_> = cases()
        .into_iter()
        .filter(|(n, _)| {
            n.starts_with("dsr")
                || n.starts_with("reset")
                || n.starts_with("cursor")
                || n.starts_with("dynamic")
        })
        .collect();
    check(&cases, &light);
}
