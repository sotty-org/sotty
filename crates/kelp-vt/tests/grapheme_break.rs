//! 用 Unicode 官方的 GraphemeBreakTest.txt 校验 `kelp_vt::unicode::is_break`。

use kelp_vt::unicode::{BreakState, is_break, props};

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
        let expected = &breaks[1..breaks.len() - 1];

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
