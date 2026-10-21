//! 用 Unicode 官方的 GraphemeBreakTest.txt 校验 `kelp_vt::unicode::is_break`。

use kelp_vt::unicode::{BreakState, Gcb, is_break, props};

#[test]
fn unicode_grapheme_break_test() {
    let data = include_str!("data/GraphemeBreakTest.txt");
    let mut cases = 0;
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
        // 去掉首尾（序列开头和结尾总是断开）。
        //
        // 肤色修饰符（Emoji_Modifier）不跟在 Emoji_Modifier_Base 后面时，官方用例按 GB9 合并（它的
        // GCB 是 Extend），kelp-vt 断开，这里改成按断开算。原因：libghostty 用的 uucode 0.2.0 照
        // UTS #51 ED-13（emoji_modifier_sequence := emoji_modifier_base emoji_modifier）做了裁剪，
        // 只在 Emoji_Modifier_Base 之后合并（src/grapheme.zig 第 446 行起的注释）；单独的修饰符
        // 自成一簇、占 2 格。kelp-vt 的屏幕要和 libghostty 一致，所以跟它。Prepend 之后照 GB9b 合并，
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
    assert!(cases > 800, "只读到 {cases} 条用例"); // 18.0.0 版共 853 条
    assert!(
        failures.is_empty(),
        "{} / {cases} 条失败：\n{}",
        failures.len(),
        failures.join("\n")
    );
}
