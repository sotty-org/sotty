//! 生成 TOML 文本用的小工具。toml crate 只开了读，写的部分自己拼，只用到字符串和数字。

/// TOML 的基本字符串（带引号），控制字符、bidi 控制字符、引号和反斜杠都转义。预览时这些文字
/// 会打印到终端上；`\uXXXX` 读回来是同一个字符，写进文件也不影响。
pub fn string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || crate::report::is_bidi_control(c) => {
                out.push_str(&format!("\\u{:04X}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 数字：整数不带小数点，其他最多三位小数（去掉结尾的 0）。
pub fn number(v: f64) -> String {
    let rounded = (v * 1000.0).round() / 1000.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0}")
    } else {
        let s = format!("{rounded:.3}");
        s.trim_end_matches('0').to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_escaped() {
        assert_eq!(string("Nord"), "\"Nord\"");
        assert_eq!(string("a\"b\\c\nd\u{1b}"), "\"a\\\"b\\\\c\\nd\\u001B\"");
        // 生成的字符串 toml crate 能读回来。
        let t: toml::Table = format!("k = {}", string("x\"\\\u{7}y")).parse().unwrap();
        assert_eq!(t["k"].as_str(), Some("x\"\\\u{7}y"));
        // bidi 控制字符转义后读回来不变。
        let name = "Evil\u{202e}txt.exe";
        assert_eq!(string(name), "\"Evil\\u202Etxt.exe\"");
        let t: toml::Table = format!("k = {}", string(name)).parse().unwrap();
        assert_eq!(t["k"].as_str(), Some(name));
    }

    #[test]
    fn numbers() {
        assert_eq!(number(14.0), "14");
        assert_eq!(number(1.15), "1.15");
        assert_eq!(number(13.5), "13.5");
        assert_eq!(number(1.0 + 1.0 / 3.0), "1.333");
    }
}
