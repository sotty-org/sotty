//! 导入报告：每个源键一行，分 Mapped、Approximate、Not Imported 三栏。

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 原样对上。
    Mapped,
    /// 换算过、丢了一部分，或者只是相近。
    Approximate,
    /// 没导入。
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    /// 源里的写法，比如 `font-size = 14`。打印前会清理。
    pub source: String,
    /// 对应的 Sotty 设置，比如 `font.size`。
    pub target: Option<String>,
    /// 一句说明。
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub entries: Vec<Entry>,
}

impl Report {
    pub fn push(&mut self, kind: Kind, source: String, target: Option<&str>, note: Option<&str>) {
        self.entries.push(Entry {
            kind,
            source,
            target: target.map(str::to_owned),
            note: note.map(str::to_owned),
        });
    }

    pub fn mapped(&mut self, source: String, target: &str) {
        self.push(Kind::Mapped, source, Some(target), None);
    }

    pub fn approximate(&mut self, source: String, target: &str, note: &str) {
        self.push(Kind::Approximate, source, Some(target), Some(note));
    }

    pub fn skipped(&mut self, source: String, note: &str) {
        self.push(Kind::Skipped, source, None, Some(note));
    }

    pub fn extend(&mut self, other: Report) {
        self.entries.extend(other.entries);
    }
}

/// `key = value` 的写法，值清理过、截短。
pub fn source(key: &str, value: &str) -> String {
    format!("{} = {}", clean(key, 60), clean(value, 60))
}

/// 来自输入文件的文字打印到终端之前：控制字符转义（不能让文件里的转义序列在终端里生效），
/// bidi 控制字符也转义（不能让一段文字在报告里显示成别的样子），超过 `max` 个字符截短。
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i == max {
            out.push('…');
            break;
        }
        if c.is_control() || is_bidi_control(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// 改变文字显示方向或者断行、自己却看不见的字符：方向标记 ALM、LRM、RLM（U+061C、U+200E、
/// U+200F），行和段分隔符（U+2028、U+2029），嵌入和覆盖 LRE、RLE、PDF、LRO、RLO
/// （U+202A–202E），隔离 LRI、RLI、FSI、PDI（U+2066–2069）。
///
/// 这是唯一的一份：sotty-app 显示终端程序给的文字（`sanitize.rs`）也用它。
pub fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// 和 [`clean`] 一样，但超长时截掉中间、留下开头和结尾：路径要留住文件名。
pub fn clean_middle(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return clean(s, max);
    }
    if max == 0 {
        return String::new();
    }
    let head = max / 3;
    let tail = max - head - 1;
    let part = |cs: &[char]| clean(&cs.iter().collect::<String>(), usize::MAX);
    format!(
        "{}…{}",
        part(&chars[..head]),
        part(&chars[chars.len() - tail..])
    )
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sections = [
            (Kind::Mapped, "Mapped"),
            (Kind::Approximate, "Approximate"),
            (Kind::Skipped, "Not Imported"),
        ];
        let mut first = true;
        for (kind, title) in sections {
            let entries: Vec<&Entry> = self.entries.iter().filter(|e| e.kind == kind).collect();
            if entries.is_empty() {
                continue;
            }
            if !first {
                writeln!(f)?;
            }
            first = false;
            writeln!(f, "{title}")?;
            for e in entries {
                write!(f, "  {}", e.source)?;
                if let Some(t) = &e.target {
                    write!(f, " → {t}")?;
                }
                if let Some(n) = &e.note {
                    write!(f, " ({n})")?;
                }
                writeln!(f)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bidi_controls_are_escaped() {
        assert_eq!(
            clean("a\u{202e}b\u{2066}c\u{2069}d", 50),
            "a\\u{202e}b\\u{2066}c\\u{2069}d"
        );
        assert_eq!(clean("\u{202a}\u{202d}", 50), "\\u{202a}\\u{202d}");
        // 方向标记、行和段分隔符也转义。
        assert_eq!(
            clean("\u{200e}\u{200f}\u{61c}\u{2028}\u{2029}", 50),
            "\\u{200e}\\u{200f}\\u{61c}\\u{2028}\\u{2029}"
        );
        // 普通的从右往左的文字照常显示。
        assert_eq!(clean("שלום", 50), "שלום");
    }

    #[test]
    fn clean_middle_handles_tiny_limits() {
        assert_eq!(clean_middle("abcdef", 0), "");
        assert_eq!(clean_middle("abcdef", 1), "…");
        assert_eq!(clean_middle("abcdef", 2), "…f");
        assert_eq!(clean_middle("abcdef", 3), "a…f");
        assert_eq!(clean_middle("", 0), "");
    }

    #[test]
    fn long_paths_keep_their_file_name() {
        let dir = "/very/long/export/directory/".repeat(10);
        let path = format!("{dir}sotty/themes/nord-ghostty.toml");
        let shown = clean_middle(&path, 200);
        assert_eq!(shown.chars().count(), 200, "{shown}");
        assert!(shown.starts_with("/very/long/"), "{shown}");
        assert!(shown.ends_with("sotty/themes/nord-ghostty.toml"), "{shown}");
        assert!(shown.contains('…'), "{shown}");
        assert_eq!(clean_middle("/short\u{1b}", 200), "/short\\u{1b}");
        assert_eq!(
            clean_middle("a\u{7}".repeat(150).as_str(), 200)
                .matches('…')
                .count(),
            1
        );
    }

    #[test]
    fn sections_in_order_and_input_is_cleaned() {
        let mut r = Report::default();
        r.skipped(source("font-thicken", "true"), "no Sotty equivalent");
        r.mapped(source("font-size", "14"), "font.size");
        r.approximate(source("x", "a\u{1b}[31mb"), "y", "close enough");
        let text = r.to_string();
        assert_eq!(
            text,
            "Mapped\n  font-size = 14 → font.size\n\nApproximate\n  x = a\\u{1b}[31mb → y (close enough)\n\nNot Imported\n  font-thicken = true (no Sotty equivalent)\n"
        );
        assert_eq!(clean("abcdef", 3), "abc…");
    }
}
