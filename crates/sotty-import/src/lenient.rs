//! Ghostty 风格的 `key = value` 配置，按行宽松解析（theming §9.4 第 1、2 条）。Otty 的主配置
//! 也是这种写法（同一个键可以写多次，所以不是合法的 TOML），两边共用。
//!
//! - 去掉首尾空白和 CR，空行跳过；只有行首是 `#` 才算注释，没有行尾注释；
//! - 在第一个 `=` 处切开，键和值各自去空白；值两端都是 `"` 时去掉引号；
//! - 重复的键原样保留，由调用方决定是追加还是后写的覆盖先写的。

/// 一行设置。`line` 从 1 开始。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub line: usize,
    pub key: String,
    pub value: String,
}

/// 解析结果：设置，和没有 `=` 的行（行号、原文）。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub lines: Vec<Line>,
    pub bad: Vec<(usize, String)>,
}

pub fn parse(text: &str) -> Parsed {
    let mut out = Parsed::default();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            out.bad.push((i + 1, line.to_owned()));
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        out.lines.push(Line {
            line: i + 1,
            key: key.trim().to_owned(),
            value: value.to_owned(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ghostty_rules() {
        let p = parse(
            "# comment\r\n\
             font-family = \"Foo Mono\"\r\n\
             \n\
             font-size=13 # not a comment\n\
             open-with-app = a\n\
             open-with-app = b\n\
             what\n\
             title = \"a = b\"\n\
             quote = \"half\n",
        );
        let kv: Vec<(&str, &str)> = p
            .lines
            .iter()
            .map(|l| (l.key.as_str(), l.value.as_str()))
            .collect();
        assert_eq!(
            kv,
            [
                ("font-family", "Foo Mono"),
                ("font-size", "13 # not a comment"),
                ("open-with-app", "a"),
                ("open-with-app", "b"),
                ("title", "a = b"),
                ("quote", "\"half"),
            ]
        );
        assert_eq!(p.lines[0].line, 2);
        assert_eq!(p.bad, [(7, "what".to_owned())]);
    }
}
