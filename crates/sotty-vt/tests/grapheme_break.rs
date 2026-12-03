//! 用 Unicode 官方的 GraphemeBreakTest.txt 校验 `sotty_vt::unicode::is_break`。
//!
//! `streaming_context_matches_uucode` 的用例移植自 uucode（https://github.com/jacobsandlund/uucode）
//! 0.2.0，commit 9d55524，src/grapheme.zig 的测试 "Unicode 18 Indic linker boundaries and
//! overlapping emoji sequences"（从 Zig 翻译成 Rust）。
//! Copyright (c) 2026 Jacob Sandlund。MIT 许可，全文见 crate 根目录的 LICENSE-uucode。
//! 改动标了 Sotty:。

use sotty_vt::unicode::{BreakState, Gcb, is_break, props};

#[test]
fn unicode_grapheme_break_test() {
    let data = include_str!("data/GraphemeBreakTest.txt");
    let mut cases = 0;
    let mut skipped = 0;
    let mut failures = Vec::new();
    for line in data.lines() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        // 形如 "÷ 0020 × 0308 ÷"：码点之间的 ÷ 表示断开，× 表示不断开。
        let mut chars = Vec::new();
        let mut breaks = Vec::new();
        for tok in line.split_whitespace() {
            match tok {
                "÷" => breaks.push(true),
                "×" => breaks.push(false),
                hex => chars.push(char::from_u32(u32::from_str_radix(hex, 16).unwrap()).unwrap()),
            }
        }
        // 含 Control、CR、LF 的用例跳过（18.0.0 版 853 条里有 223 条）：sotty-vt 和 libghostty 一样
        // 把它们当 Other（uucode 的 grapheme_break_no_control），不用 GB3–GB5。C0、C1 不进打印路径，
        // 剩下的是 U+00AD 这类格式字符，组合字符要接在上面（见 grapheme.rs 的 decide）。libghostty
        // 自己的测试同样跳过（src/unicode/grapheme.zig 第 216 行）。
        if chars
            .iter()
            .any(|&c| matches!(props(c).gcb(), Gcb::Control | Gcb::CR | Gcb::LF))
        {
            skipped += 1;
            continue;
        }
        // 去掉首尾（序列开头和结尾总是断开）。
        //
        // 肤色修饰符（Emoji_Modifier）不跟在 Emoji_Modifier_Base 后面时，官方用例按 GB9 合并（它的
        // GCB 是 Extend），sotty-vt 断开，这里改成按断开算。原因：libghostty 用的 uucode 0.2.0 照
        // UTS #51 ED-13（emoji_modifier_sequence := emoji_modifier_base emoji_modifier）做了裁剪，
        // 只在 Emoji_Modifier_Base 之后合并（src/grapheme.zig 第 446 行起的注释）；单独的修饰符
        // 自成一簇、占 2 格。sotty-vt 的屏幕要和 libghostty 一致，所以跟它。Prepend 之后照 GB9b 合并，
        // 不改。
        let mut expected = breaks[1..breaks.len() - 1].to_vec();
        for (i, w) in chars.windows(2).enumerate() {
            let (a, b) = (props(w[0]), props(w[1]));
            if b.emoji_modifier() && !a.emoji_modifier_base() && a.gcb() != Gcb::Prepend {
                expected[i] = true;
            }
        }
        let expected = &expected[..];

        let mut state = BreakState::start(props(chars[0]));
        let got: Vec<bool> = chars
            .windows(2)
            .map(|w| is_break(&mut state, props(w[0]), props(w[1])))
            .collect();
        cases += 1;
        if got != expected {
            failures.push(format!(
                "{line}\n    got      {got:?}\n    expected {expected:?}"
            ));
        }
    }
    // 18.0.0 版共 853 条：比 630 条，跳过 223 条。
    assert_eq!((cases, skipped), (630, 223), "用例数");
    assert!(
        failures.is_empty(),
        "{} / {cases} 条失败：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// 流式调用 `is_break` 时，跨过断点的上下文要和 uucode 一致：断开以后，前一个 cluster 的 emoji、
/// GB9c 状态不能带进下一个。用例移植自 uucode，出处和许可见文件头。Sotty: 最后两条是复查员 ac7 的
/// review24 补的（😀🏻 之后的 ZWJ 序列、单独的肤色修饰符之后的 Consonant）。
#[test]
fn streaming_context_matches_uucode() {
    let cases: &[(&[u32], &[bool])] = &[
        (&[0x094D, 0x0915], &[false]),
        (&[0x0061, 0x094D, 0x0915], &[false, false]),
        (&[0x094D, 0x0300, 0x200D, 0x0915], &[false, false, false]),
        (&[0x094D, 0x094D, 0x0915], &[false, false]),
        (&[0x0915, 0x0300, 0x0915], &[false, true]),
        (&[0x094D, 0x0915, 0x0300, 0x0915], &[false, false, true]),
        (&[0x094D, 0x200C, 0x0300, 0x0915], &[false, false, true]),
        (&[0x094D, 0x0903, 0x0915], &[false, true]),
        (&[0x094D, 0x1F3FB, 0x0915], &[true, true]),
        (&[0x0061, 0x1CF5, 0x0300, 0x0915], &[true, false, false]),
        (&[0x0061, 0x1CF6, 0x0915], &[true, false]),
        (&[0x0061, 0x11A3A, 0x11A0B], &[true, false]),
        (&[0x11A3A, 0x0061], &[true]),
        (
            &[0x1F600, 0x094D, 0x0300, 0x200D, 0x1F600],
            &[false, false, false, false],
        ),
        (&[0x1F600, 0x094D, 0x0300, 0x0915], &[false, false, false]),
        (
            &[0x1F600, 0x094D, 0x200C, 0x200D, 0x1F600],
            &[false, false, false, false],
        ),
        (&[0x1F600, 0x094D, 0x200C, 0x0915], &[false, false, true]),
        (&[0x1F44D, 0x1F3FB, 0x094D, 0x0915], &[false, false, false]),
        (&[0x1F600, 0x1CF5, 0x0915], &[true, false]),
        // Sotty: review24。
        (&[0x1F600, 0x1F3FB, 0x200D, 0x1F600], &[true, false, true]),
        (&[0x0061, 0x094D, 0x1F3FB, 0x0915], &[false, true, true]),
    ];
    let mut bad = Vec::new();
    for (cps, want) in cases {
        let chars: Vec<char> = cps.iter().map(|&c| char::from_u32(c).unwrap()).collect();
        let mut state = BreakState::start(props(chars[0]));
        let got: Vec<bool> = chars
            .windows(2)
            .map(|w| is_break(&mut state, props(w[0]), props(w[1])))
            .collect();
        if got != *want {
            bad.push(format!("{cps:04X?}: 期望 {want:?}，实际 {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
