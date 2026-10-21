//! 改用户的 `config.toml`，保留注释、空行和格式：[`read`] 读（跟随符号链接），[`merge`] 把一段
//! 配置合并进去，写回用 [`crate::write::replace`]。设置窗口的 Import 页（[`crate::session`]）和
//! kelp-app 改单个键（比如右键切换 tab 位置）共用。
//!
//! 合并的规则：先把值填进注释掉的模板行（[`crate::commented`]，Kelp 的模板就是全注释的），核对
//! 无误才用；剩下的由 toml_edit 合并：已有的键只改值（保留行尾注释），新键加在节末，新节加在文件
//! 末尾。原文件全是 CRLF 时结果也用 CRLF。

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, TableLike, Value};

use crate::commented;
use crate::input::{self, ReadError};

/// 读到的 `config.toml`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// 跟随符号链接之后的真实路径，写回时写它。
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

/// 读或合并失败的原因。[`fmt::Display`] 是给用户看的一句话。
#[derive(Debug)]
#[non_exhaustive]
pub enum EditError {
    /// `config.toml` 不是合法的 TOML。里面是 toml_edit 的完整说明：第一行是位置
    /// （`TOML parse error at line 1, column 6`），后面是出错的那一行和原因。
    Syntax(String),
    /// `config.toml` 不是 UTF-8。
    NotUtf8,
    /// 要合并的片段不是合法的 TOML。这是调用方的 bug：debug 构建里 `debug_assert` 失败。
    Snippet(String),
    /// 超过 [`input::MAX_BYTES`]（1 MiB）。
    TooLarge,
    /// 目录、FIFO 之类，不是普通文件。
    NotAFile,
    /// 读不了，包括断掉的符号链接。
    Io(io::Error),
}

impl EditError {
    /// [`EditError::Syntax`] 的位置（说明的第一行）。
    fn position(text: &str) -> &str {
        text.lines().next().unwrap_or("").trim()
    }
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::Syntax(text) => {
                write!(
                    f,
                    "config.toml has a syntax error ({})",
                    Self::position(text)
                )
            }
            EditError::NotUtf8 => f.write_str("config.toml is not UTF-8 text"),
            EditError::Snippet(e) => write!(f, "the settings to merge do not parse: {e}"),
            EditError::TooLarge => f.write_str("config.toml is too large"),
            EditError::NotAFile => f.write_str("config.toml is not a regular file"),
            EditError::Io(e) => write!(f, "cannot read config.toml: {e}"),
        }
    }
}

impl std::error::Error for EditError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            EditError::Io(e) => Some(e),
            _ => None,
        }
    }
}

/// 读 `config.toml`：先跟随符号链接找到真实的文件，再读它。不存在时 `Ok(None)`；断掉的链接、
/// 目录、太大、读不了都是错误。
pub fn read(path: &Path) -> Result<Option<Config>, EditError> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(EditError::Io(e)),
        Ok(_) => {}
    }
    let path = fs::canonicalize(path).map_err(EditError::Io)?;
    let bytes = input::read_limited(&path).map_err(|e| match e {
        ReadError::NotRegular => EditError::NotAFile,
        ReadError::TooLarge => EditError::TooLarge,
        ReadError::Io(e) => EditError::Io(e),
    })?;
    Ok(Some(Config { path, bytes }))
}

/// 把 `snippet`（一段 TOML）合并进 `base`（`config.toml` 的内容），返回新的全文。值都已经一样时
/// 返回的和 `base` 相同。规则见模块说明。
pub fn merge(base: &[u8], snippet: &str) -> Result<String, EditError> {
    let (doc, _) = merged(base, snippet)?;
    Ok(line_endings_like(base, doc.to_string()))
}

/// 一个键的改动。`key` 是点分的全名（`font.family`），值是 TOML 的写法（字符串带引号）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyChange {
    pub key: String,
    /// None：新加的键。
    pub old: Option<String>,
    pub new: String,
}

/// 原文件的换行全是 CRLF 时，新内容也用 CRLF（toml_edit 新加的行是 LF）。
pub(crate) fn line_endings_like(base: &[u8], text: String) -> String {
    let lf = base.iter().filter(|&&b| b == b'\n').count();
    let crlf = base.windows(2).filter(|w| w == b"\r\n").count();
    if lf > 0 && lf == crlf {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text
    }
}

/// [`merge`] 的本体：返回合并后的文档和改动（按片段里的顺序），session 的预览要列出改动。
///
/// 先把值填进注释掉的位置（[`commented`]，Kelp 的模板就是全注释的），核对无误才用；剩下的
/// 由 toml_edit 合并：已有的键改值，新键加在节末，新节加在文件末尾。
pub(crate) fn merged(
    base: &[u8],
    imported: &str,
) -> Result<(DocumentMut, Vec<KeyChange>), EditError> {
    let text = std::str::from_utf8(base).map_err(|_| EditError::NotUtf8)?;
    let original: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| EditError::Syntax(e.to_string()))?;
    let imported: DocumentMut = match imported.parse() {
        Ok(doc) => doc,
        Err(e) => {
            debug_assert!(false, "the settings to merge do not parse: {e}");
            return Err(EditError::Snippet(e.to_string()));
        }
    };
    let mut leaves = Vec::new();
    collect_leaves(imported.as_table(), "", &mut leaves);

    let shown_values: Vec<String> = leaves.iter().map(|(_, _, item)| shown(item)).collect();
    let wanted: Vec<commented::Leaf> = leaves
        .iter()
        .zip(&shown_values)
        .map(|((section, key, _), value)| commented::Leaf {
            section,
            key,
            value,
        })
        .collect();
    let (filled, placed) =
        commented::fill(text, &wanted, |section, key| has(&original, section, key));
    let mut changes = Vec::new();
    let mut doc = original;
    if !placed.is_empty()
        && let Some(checked) = checked_fill(text, &filled, placed.iter().map(|&i| &wanted[i]))
    {
        doc = checked;
        for &i in &placed {
            let (section, key, _) = &leaves[i];
            changes.push(KeyChange {
                key: dotted(section, key),
                old: None,
                new: shown_values[i].clone(),
            });
        }
    }
    merge_tables(doc.as_table_mut(), imported.as_table(), "", &mut changes);
    after_trailing(&mut doc);
    let order: Vec<String> = leaves.iter().map(|(s, k, _)| dotted(s, k)).collect();
    changes.sort_by_key(|c| order.iter().position(|k| *k == c.key));
    Ok((doc, changes))
}

/// 片段里的每个值：（表名，键，值），按片段里的顺序。行内表算一个值。
fn collect_leaves(table: &dyn TableLike, section: &str, out: &mut Vec<(String, String, Item)>) {
    for (key, item) in table.iter() {
        if item.is_table() {
            let inner = item.as_table_like().expect("a table");
            collect_leaves(inner, &dotted(section, key), out);
        } else {
            out.push((section.to_owned(), key.to_owned(), item.clone()));
        }
    }
}

fn dotted(section: &str, key: &str) -> String {
    if section.is_empty() {
        key.to_owned()
    } else {
        format!("{section}.{key}")
    }
}

/// 文档里有没有这个键（`key` 为 None 时：这个表）。
fn has(doc: &DocumentMut, section: &str, key: Option<&str>) -> bool {
    let mut table: &dyn TableLike = doc.as_table();
    for part in section.split('.').filter(|p| !p.is_empty()) {
        match table.get(part).and_then(Item::as_table_like) {
            Some(inner) => table = inner,
            None => return table.contains_key(part) && key.is_none(),
        }
    }
    key.is_none_or(|key| table.contains_key(key))
}

/// 填好的文本要能解析，并且正好等于原文档加上这些值。按行判断表头可能被多行字符串、多行数组
/// 骗到，这一步把那种情况挡掉。
fn checked_fill<'a>(
    original: &str,
    filled: &str,
    placed: impl Iterator<Item = &'a commented::Leaf<'a>>,
) -> Option<DocumentMut> {
    let doc: DocumentMut = filled.parse().ok()?;
    let mut want: toml::Table = original.parse().ok()?;
    for leaf in placed {
        let mut table = &mut want;
        for part in leaf.section.split('.').filter(|p| !p.is_empty()) {
            table = table
                .entry(part)
                .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                .as_table_mut()?;
        }
        let mut value: toml::Table = format!("v = {}", leaf.value).parse().ok()?;
        table.insert(leaf.key.to_owned(), value.remove("v")?);
    }
    let got: toml::Table = filled.parse().ok()?;
    (got == want).then_some(doc)
}

/// 文档末尾的注释（toml_edit 记在 trailing 里，总是印在最后）挪到第一个新表的前面，新表就排在
/// 文件的最末尾。Kelp 的模板最后是一段关于 `[colors.*]` 的说明，新加的 `[colors.terminal]` 应该
/// 在它后面；全注释的模板里，没解开的节也都在 trailing 里。
fn after_trailing(doc: &mut DocumentMut) {
    let trailing = doc.trailing().as_str().unwrap_or("").to_owned();
    if trailing.trim().is_empty() {
        return;
    }
    let mut path = Vec::new();
    if !first_new_table(doc.as_table(), &mut path) {
        return;
    }
    let mut table = doc.as_table_mut();
    for key in &path {
        table = table[key.as_str()].as_table_mut().expect("found above");
    }
    let mut prefix = trailing;
    if !prefix.ends_with('\n') {
        prefix.push('\n');
    }
    prefix.push('\n');
    table.decor_mut().set_prefix(prefix);
    doc.set_trailing("");
}

/// 按输出的顺序找第一个新加的、会印出表头的表（新加的表没有位置），路径记在 `path`。
fn first_new_table(table: &toml_edit::Table, path: &mut Vec<String>) -> bool {
    for (key, item) in table.iter() {
        let Some(inner) = item.as_table() else {
            continue;
        };
        path.push(key.to_owned());
        if (inner.position().is_none() && !inner.is_implicit()) || first_new_table(inner, path) {
            return true;
        }
        path.pop();
    }
    false
}

/// 把 `src` 的键并进 `dst`：两边都是表的递归进去，其余的按值替换。替换已有的值时保留它的
/// 前后空白和行尾注释。值相同的不算改动。
fn merge_tables(
    dst: &mut dyn TableLike,
    src: &dyn TableLike,
    prefix: &str,
    changes: &mut Vec<KeyChange>,
) {
    for (key, item) in src.iter() {
        let full = if prefix.is_empty() {
            key.to_owned()
        } else {
            format!("{prefix}.{key}")
        };
        match dst.get_mut(key) {
            Some(existing) if existing.is_table_like() && item.is_table_like() => {
                let existing = existing.as_table_like_mut().expect("checked");
                merge_tables(
                    existing,
                    item.as_table_like().expect("checked"),
                    &full,
                    changes,
                );
            }
            Some(existing) => {
                let old = shown(existing);
                if same(existing, item) {
                    continue;
                }
                let mut new = item.clone();
                if let (Some(old_value), Some(new_value)) =
                    (existing.as_value(), new.as_value_mut())
                {
                    *new_value.decor_mut() = old_value.decor().clone();
                }
                *existing = new;
                changes.push(KeyChange {
                    key: full,
                    old: Some(old),
                    new: shown(item),
                });
            }
            None => {
                added(item, &full, changes);
                let mut new = item.clone();
                fresh(&mut new);
                dst.insert(key, new);
            }
        }
    }
}

/// 新加的键：表里的每个值各记一条。
fn added(item: &Item, key: &str, changes: &mut Vec<KeyChange>) {
    match item.as_table_like() {
        Some(table) if !item.is_inline_table() => {
            for (k, v) in table.iter() {
                added(v, &format!("{key}.{k}"), changes);
            }
        }
        _ => changes.push(KeyChange {
            key: key.to_owned(),
            old: None,
            new: shown(item),
        }),
    }
}

/// 从另一个文档拿来的表带着它在那个文档里的位置和表头前的内容（片段开头的注释挂在第一个表上）。
/// 位置清掉，让它排在用户文档里前一个表的后面；表头前只留一个空行。
fn fresh(item: &mut Item) {
    if let Some(table) = item.as_table_mut() {
        table.set_position(None);
        table.decor_mut().set_prefix("\n");
        for (_, child) in table.iter_mut() {
            fresh(child);
        }
    }
}

/// 值的 TOML 写法，不带前后空白和注释。
fn shown(item: &Item) -> String {
    match item.as_value() {
        Some(v) => bare(v),
        None => item.to_string().trim().to_owned(),
    }
}

fn bare(v: &Value) -> String {
    let mut v = v.clone();
    v.decor_mut().clear();
    v.to_string()
}

/// 两个值是不是一样：按 TOML 的值比，写法不同（空格、引号）不算。
fn same(a: &Item, b: &Item) -> bool {
    let parse = |item: &Item| {
        format!("v = {}", shown(item))
            .parse::<toml::Table>()
            .ok()
            .and_then(|mut t| t.remove("v"))
    };
    match (parse(a), parse(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged_text(base: &str, snippet: &str) -> String {
        merge(base.as_bytes(), snippet).unwrap()
    }

    #[test]
    fn changing_a_key_keeps_its_trailing_comment() {
        let base = "[window]\ntab_position = \"top\"   # or left, right\nsidebar_width = 220\n";
        assert_eq!(
            merged_text(base, "[window]\ntab_position = \"left\"\n"),
            "[window]\ntab_position = \"left\"   # or left, right\nsidebar_width = 220\n"
        );
    }

    #[test]
    fn same_values_leave_the_text_alone() {
        let base = "# mine\n[window]\ntab_position = 'left' # yes\n";
        assert_eq!(
            merged_text(base, "[window]\ntab_position = \"left\"\n"),
            base
        );
    }

    #[test]
    fn a_commented_template_line_is_filled_in() {
        let base = "# [window]\n# Where tabs go: top, left or right.\n# tab_position = \"top\"\n";
        assert_eq!(
            merged_text(base, "[window]\ntab_position = \"left\"\n"),
            "[window]\n# Where tabs go: top, left or right.\ntab_position = \"left\"\n"
        );
    }

    #[test]
    fn new_keys_go_to_the_end_of_their_section_and_new_sections_to_the_end() {
        let base = "[window]\nsidebar_width = 220\n\n[font]\nsize = 13\n";
        assert_eq!(
            merged_text(
                base,
                "[window]\ntab_position = \"left\"\n\n[cursor]\nblink = false\n"
            ),
            "[window]\nsidebar_width = 220\ntab_position = \"left\"\n\n[font]\nsize = 13\n\n[cursor]\nblink = false\n"
        );
    }

    #[test]
    fn crlf_files_stay_crlf() {
        let base = "[window]\r\nsidebar_width = 220\r\n";
        assert_eq!(
            merged_text(base, "[window]\ntab_position = \"left\"\n"),
            "[window]\r\nsidebar_width = 220\r\ntab_position = \"left\"\r\n"
        );
    }

    #[test]
    fn a_syntax_error_says_where() {
        let Err(EditError::Syntax(text)) = merge(b"[window\n", "[window]\nx = 1\n") else {
            panic!("expected a syntax error");
        };
        // 第一行是位置，后面有原因。
        assert_eq!(
            text.lines().next(),
            Some("TOML parse error at line 1, column 8")
        );
        assert!(text.lines().count() > 1, "{text}");
        assert_eq!(
            EditError::Syntax(text).to_string(),
            "config.toml has a syntax error (TOML parse error at line 1, column 8)"
        );
        assert!(matches!(
            merge(b"\xff\xfe", "x = 1\n"),
            Err(EditError::NotUtf8)
        ));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "the settings to merge do not parse")]
    fn a_broken_snippet_fails_loudly_in_debug_builds() {
        let _ = merge(b"x = 1\n", "[window");
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn a_broken_snippet_is_an_error_in_release_builds() {
        assert!(matches!(
            merge(b"x = 1\n", "[window"),
            Err(EditError::Snippet(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn read_follows_a_link_to_the_real_file() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("dotfiles/kelp.toml");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, "[font]\n").unwrap();
        let link = tmp.path().join("config.toml");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let config = read(&link).unwrap().unwrap();
        assert_eq!(config.path, fs::canonicalize(&real).unwrap());
        assert_eq!(config.bytes, b"[font]\n");
        assert_eq!(read(&tmp.path().join("missing.toml")).unwrap(), None);
        // 断掉的链接不算不存在。
        std::os::unix::fs::symlink(tmp.path().join("nowhere"), tmp.path().join("dangling.toml"))
            .unwrap();
        assert!(matches!(
            read(&tmp.path().join("dangling.toml")),
            Err(EditError::Io(e)) if e.kind() == io::ErrorKind::NotFound
        ));
    }

    #[test]
    fn read_refuses_directories_and_large_files() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(read(tmp.path()), Err(EditError::NotAFile)));
        let big = tmp.path().join("config.toml");
        fs::write(&big, vec![b'#'; input::MAX_BYTES as usize + 1]).unwrap();
        assert!(matches!(read(&big), Err(EditError::TooLarge)));
        fs::write(&big, vec![b'#'; input::MAX_BYTES as usize]).unwrap();
        assert!(read(&big).unwrap().is_some());
    }
}
