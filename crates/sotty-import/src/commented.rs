//! 把导入的值填进 `config.toml` 里注释掉的位置。Sotty 自己写的模板就是这个样子：每节的表头
//! （`# [font]`）和每一项（`# size = 13`）都注释掉，写的是默认值。toml_edit 只把注释当成空白，
//! 看不到这些结构，新键会排到文件最前面或者别的节下面，用户以后照模板解开注释时还会重复定义。
//!
//! 这里按行处理文本，在 toml_edit 合并之前做：
//!
//! - 同一节里有 `# key = …` 的注释行，换成 `key = 值`；
//! - 节只有注释掉的表头时，把表头解开；
//! - 没有注释行可换时，加在这一节的末尾（根级的键加在第一个表头之前）。
//!   节末是一段隔着空行的注释时，加在空行后面；紧挨着下一个表头的注释算下一节的，加在它前面。
//!
//! 只处理文档里还没有的键。按行判断表头会被多行字符串、多行数组骗到，所以调用方要核对
//! 结果（`session` 里重新解析，和原文档加上这些值逐项比较），不对就不用。

/// 要放的一个值。
pub(crate) struct Leaf<'a> {
    /// 点分的表名，根级为空。
    pub section: &'a str,
    pub key: &'a str,
    /// 值的 TOML 写法，单行。
    pub value: &'a str,
}

/// 按顺序把 `leaves` 填进 `text`，返回新的文本和填进去的下标。`has(section, Some(key))`：文档里
/// 已经有这个键；`has(section, None)`：文档里已经有这个表（不论以什么形式）。
pub(crate) fn fill(
    text: &str,
    leaves: &[Leaf],
    has: impl Fn(&str, Option<&str>) -> bool,
) -> (String, Vec<usize>) {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    let crlf = text.contains('\n') && text.matches('\n').count() == text.matches("\r\n").count();
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut placed = Vec::new();
    for (i, leaf) in leaves.iter().enumerate() {
        if has(leaf.section, Some(leaf.key)) || !is_bare(leaf.key) {
            continue;
        }
        let headers = headers(&lines);
        let next = |line: usize| {
            headers
                .iter()
                .map(|h| h.line)
                .find(|&l| l > line)
                .unwrap_or(lines.len())
        };
        let (start, end, uncomment) = if leaf.section.is_empty() {
            (0, headers.first().map_or(lines.len(), |h| h.line), None)
        } else {
            let named = |commented: bool| {
                headers
                    .iter()
                    .find(|h| h.commented == commented && h.name == leaf.section)
            };
            match (named(false), named(true)) {
                (Some(h), _) => (h.line + 1, next(h.line), None),
                // 文档里已经有这个表（比如用点分键定义的），再解开表头会重复定义。
                (None, Some(h)) if !has(leaf.section, None) => {
                    (h.line + 1, next(h.line), Some(h.line))
                }
                _ => continue,
            }
        };
        let line = format!("{} = {}", leaf.key, leaf.value);
        match (start..end).find(|&j| is_commented_key(&lines[j], leaf.key)) {
            Some(j) => lines[j] = line + line_end(&lines[j]),
            None => {
                // 紧挨着下一个表头、中间没有空行的注释是在说下一节，值放在它前面。
                let mut boundary = end;
                if end < lines.len() {
                    while boundary > start && is_comment(&lines[boundary - 1]) {
                        boundary -= 1;
                    }
                }
                let mut at = boundary;
                while at > start && lines[at - 1].trim().is_empty() {
                    at -= 1;
                }
                // 前面是一段隔着空行的注释（比如文件开头的说明）：值放在空行后面，不贴到注释下面。
                let apart = at < boundary && at > start && is_comment(&lines[at - 1]);
                if apart {
                    at = boundary;
                }
                if at > 0 && line_end(&lines[at - 1]).is_empty() {
                    lines[at - 1].push_str(eol);
                }
                // 文件里只有注释（没有表头，也没有值）：那是文件开头的说明，值和它隔开一个空行。
                if leaf.section.is_empty()
                    && headers.is_empty()
                    && at == lines.len()
                    && at > 0
                    && is_comment(&lines[at - 1])
                    && lines.iter().all(|l| is_comment(l) || l.trim().is_empty())
                {
                    lines.insert(at, eol.to_owned());
                    at += 1;
                }
                lines.insert(at, line + eol);
                // 后面紧跟着下一节（或者它的注释）时隔开一个空行。
                if (apart || boundary < end) && at == boundary && at + 1 < lines.len() {
                    lines.insert(at + 1, eol.to_owned());
                }
            }
        }
        if let Some(h) = uncomment {
            lines[h] = format!("[{}]{}", leaf.section, line_end(&lines[h]));
        }
        placed.push(i);
    }
    (lines.concat(), placed)
}

struct Header {
    line: usize,
    name: String,
    commented: bool,
}

/// 表头：真的（`[font]`、`[[x]]`，名字可能对不上任何节，但都是节的边界）和注释掉的（`# [font]`，
/// 整行只有表头，名字只用裸键和点）。
fn headers(lines: &[String]) -> Vec<Header> {
    let mut out = Vec::new();
    for (line, text) in lines.iter().enumerate() {
        let t = text.trim();
        let (name, commented) = match t.strip_prefix('#') {
            Some(rest) => match bracketed(rest.trim_start()) {
                Some((name, "")) if is_dotted(name) => (name, true),
                _ => continue,
            },
            None if t.starts_with("[[") => ("", false),
            None => match bracketed(t) {
                Some((name, rest)) if rest.is_empty() || rest.starts_with('#') => (name, false),
                _ => continue,
            },
        };
        out.push(Header {
            line,
            name: name.to_owned(),
            commented,
        });
    }
    out
}

/// `[name] rest` → (name, rest)，都去掉前后空白。
fn bracketed(s: &str) -> Option<(&str, &str)> {
    let inner = s.strip_prefix('[')?;
    let end = inner.find(']')?;
    Some((inner[..end].trim(), inner[end + 1..].trim()))
}

/// `# key = …`（`#` 和键之间可以有空格）。
fn is_commented_key(line: &str, key: &str) -> bool {
    line.trim_start()
        .strip_prefix('#')
        .and_then(|rest| rest.trim_start().strip_prefix(key))
        .is_some_and(|rest| rest.trim_start().starts_with('='))
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

fn line_end(line: &str) -> &'static str {
    if line.ends_with("\r\n") {
        "\r\n"
    } else if line.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

fn is_bare(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_dotted(name: &str) -> bool {
    name.split('.').all(is_bare)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf<'a>(section: &'a str, key: &'a str, value: &'a str) -> Leaf<'a> {
        Leaf {
            section,
            key,
            value,
        }
    }

    fn none(_: &str, _: Option<&str>) -> bool {
        false
    }

    #[test]
    fn a_commented_key_is_replaced_and_its_header_uncommented() {
        let text = "# [font]\n\n# Font size.\n#size = 13\n\n# [text]\n# size = 1\n";
        let (out, placed) = fill(text, &[leaf("font", "size", "15")], none);
        assert_eq!(
            out,
            "[font]\n\n# Font size.\nsize = 15\n\n# [text]\n# size = 1\n"
        );
        assert_eq!(placed, [0]);
    }

    #[test]
    fn without_a_commented_key_the_value_goes_to_the_end_of_its_section() {
        let text = "a = 1\n\n\n[font]\nfamily = \"x\"\n\n[text]\n";
        let has = |s: &str, k: Option<&str>| s == "font" && k.is_none_or(|k| k == "family");
        let (out, _) = fill(
            text,
            &[leaf("", "theme", "\"Nord\""), leaf("font", "size", "15")],
            has,
        );
        assert_eq!(
            out,
            "a = 1\ntheme = \"Nord\"\n\n\n[font]\nfamily = \"x\"\nsize = 15\n\n[text]\n"
        );
    }

    #[test]
    fn keys_the_document_has_and_sections_it_lacks_are_left_alone() {
        let text = "font.size = 12\n# [font]\n# size = 13\n";
        let has = |s: &str, k: Option<&str>| s == "font" && k.is_none_or(|k| k == "size");
        // 已有的键交给 toml_edit；表已经用点分键定义过，不能解开表头；没有表头的节也交给 toml_edit。
        let leaves = [
            leaf("font", "size", "15"),
            leaf("font", "family", "\"x\""),
            leaf("cursor", "blink", "false"),
        ];
        assert_eq!(fill(text, &leaves, has), (text.to_owned(), vec![]));
    }

    #[test]
    fn a_comment_set_apart_by_a_blank_line_keeps_it() {
        let leaves = [leaf("", "theme", "\"Nord\"")];
        let (out, _) = fill("# my notes\n\n# [font]\n", &leaves, none);
        assert_eq!(out, "# my notes\n\ntheme = \"Nord\"\n\n# [font]\n");
        let (out, _) = fill("# my notes\n\n", &leaves, none);
        assert_eq!(out, "# my notes\n\ntheme = \"Nord\"\n");
    }

    #[test]
    fn a_comment_right_above_the_next_header_belongs_to_it() {
        let has = |s: &str, k: Option<&str>| s == "font" && k.is_none_or(|k| k == "family");
        let text = "[font]\nfamily = \"x\"\n\n# Text settings\n[text]\n";
        let (out, _) = fill(text, &[leaf("font", "size", "15")], has);
        assert_eq!(
            out,
            "[font]\nfamily = \"x\"\nsize = 15\n\n# Text settings\n[text]\n"
        );
        // 注释掉的表头也一样；中间没有空行时补一个。
        let text = "[font]\nfamily = \"x\"\n# Text settings\n# [text]\n";
        let (out, _) = fill(text, &[leaf("font", "size", "15")], has);
        assert_eq!(
            out,
            "[font]\nfamily = \"x\"\nsize = 15\n\n# Text settings\n# [text]\n"
        );
        let leaves = [leaf("", "theme", "\"Nord\"")];
        let (out, _) = fill("# my notes\n[font]\n", &leaves, none);
        assert_eq!(out, "theme = \"Nord\"\n\n# my notes\n[font]\n");
        // 节末尾的注释后面没有表头：还是这一节的。
        let (out, _) = fill(
            "[font]\nfamily = \"x\"\n# end\n",
            &[leaf("font", "size", "15")],
            has,
        );
        assert_eq!(out, "[font]\nfamily = \"x\"\n# end\nsize = 15\n");
    }

    #[test]
    fn the_real_header_wins_over_a_commented_one() {
        let text = "# [font]\n# size = 13\n\n[font]\nfamily = \"x\"\n";
        let has = |s: &str, k: Option<&str>| s == "font" && k.is_none_or(|k| k == "family");
        let (out, _) = fill(text, &[leaf("font", "size", "15")], has);
        assert_eq!(
            out,
            "# [font]\n# size = 13\n\n[font]\nfamily = \"x\"\nsize = 15\n"
        );
    }

    #[test]
    fn crlf_and_a_missing_final_newline_are_kept() {
        let (out, _) = fill(
            "# [font]\r\n# size = 13",
            &[leaf("font", "size", "15")],
            none,
        );
        assert_eq!(out, "[font]\r\nsize = 15");
        let (out, _) = fill("# [font]\r\n# x", &[leaf("font", "size", "15")], none);
        assert_eq!(out, "[font]\r\n# x\r\nsize = 15\r\n");
    }

    #[test]
    fn prose_that_looks_like_a_header_is_not_one() {
        let text = "# [colors.terminal] and [colors.ui] override colors.\n# size = 13\n";
        let (out, _) = fill(text, &[leaf("", "size", "15")], none);
        assert_eq!(
            out,
            "# [colors.terminal] and [colors.ui] override colors.\nsize = 15\n"
        );
        // 数组表也是节的边界。
        let (out, _) = fill("[[x]]\n", &[leaf("", "theme", "\"a\"")], none);
        assert_eq!(out, "theme = \"a\"\n[[x]]\n");
    }
}
