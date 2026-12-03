//! 改用户的 `config.toml`，保留注释、空行和格式：[`read`] 读（跟随符号链接），[`merge`] 把一段
//! 配置合并进去，写回用 [`crate::write::replace`]。设置窗口的 Import 页（[`crate::session`]）和
//! sotty-app 改单个键（比如右键切换 tab 位置）共用。
//!
//! 合并的规则：先把值填进注释掉的模板行（`commented`，Sotty 的模板就是全注释的），核对
//! 无误才用；剩下的由 toml_edit 合并：已有的键只改值（保留行尾注释），新键加在节末，新节加在文件
//! 末尾。值都已经一样时原样返回；改了时只动改的那几行，BOM、每一行的行尾（包括 CRLF 和 LF
//! 混用）、最后一行没有换行都照旧（`keep_layout`）。

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use toml_edit::{Decor, DocumentMut, Item, TableLike, Value};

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
    /// 超过 1 MiB。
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
/// 原样返回 `base`，调用方比较一下就知道要不要写。规则见模块说明。
pub fn merge(base: &[u8], snippet: &str) -> Result<String, EditError> {
    let (doc, changes) = merged(base, snippet)?;
    if changes.is_empty() {
        // toml_edit 重新输出时会去掉开头的 BOM、给最后一行补上换行、把混用的换行都写成 LF，
        // 值没变也和原文不同。`merged` 已经确认过是 UTF-8。
        return std::str::from_utf8(base)
            .map(str::to_owned)
            .map_err(|_| EditError::NotUtf8);
    }
    let base = std::str::from_utf8(base).map_err(|_| EditError::NotUtf8)?;
    Ok(keep_layout(base, &doc.to_string()))
}

/// 精确替换一个顶层普通表。省略的键删除，删键上的注释留在原位置附近。
/// 点号、内联、嵌套表暂不编辑；明确拒绝，避免重排这些写法时丢失注释。
pub fn replace_section(base: &[u8], section: &str, snippet: &str) -> Result<String, EditError> {
    let text = std::str::from_utf8(base).map_err(|_| EditError::NotUtf8)?;
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| EditError::Syntax(e.to_string()))?;
    let imported: DocumentMut = snippet
        .parse()
        .map_err(|e: toml_edit::TomlError| EditError::Snippet(e.to_string()))?;
    if imported.as_table().len() != 1 || !imported.contains_key(section) {
        return Err(EditError::Snippet(
            "expected only the requested top-level table".into(),
        ));
    }
    let unsupported = || {
        EditError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "this settings section uses dotted, inline, or nested tables; edit it in the settings file",
        ))
    };
    let wanted = ordinary_section(&imported[section]).ok_or_else(unsupported)?;
    if let Some(existing) = doc.get(section) {
        ordinary_section(existing).ok_or_else(unsupported)?;
    } else {
        let mut item = imported[section].clone();
        fresh(&mut item);
        doc.as_table_mut().insert(section, item);
        after_trailing(&mut doc);
        return Ok(keep_layout(text, &doc.to_string()));
    }
    let table = doc[section].as_table_mut().expect("checked");
    let keys: Vec<String> = table.iter().map(|(key, _)| key.to_owned()).collect();
    let mut carried = String::new();
    let mut removed = false;
    for key in keys {
        if !wanted.contains_key(&key) {
            if let Some(key) = table.key(&key) {
                section_decor_comments(key.leaf_decor(), &mut carried);
            }
            let item = table.remove(&key).expect("collected key");
            section_value_comments(item.as_value().expect("checked"), &mut carried);
            removed = true;
        } else {
            // 数组内部的注释不能随着整个值的替换消失。
            if !same(&table[&key], &wanted[&key]) {
                section_inner_comments(table[&key].as_value().expect("checked"), &mut carried);
            }
            if !carried.is_empty() {
                let mut key = table.key_mut(&key).expect("collected key");
                let prefix = prefix_text(key.leaf_decor());
                key.leaf_decor_mut()
                    .set_prefix(format!("{carried}{prefix}"));
                carried.clear();
            }
        }
    }
    let position = table.position();
    let mut changes = Vec::new();
    merge_tables(table, wanted, section, &mut changes, &mut Vec::new());
    if !carried.is_empty() {
        leave_in_place(&mut doc, position, &carried, None);
    }
    if !removed && changes.is_empty() {
        return Ok(text.to_owned());
    }
    Ok(keep_layout(text, &doc.to_string()))
}

fn ordinary_section(item: &Item) -> Option<&toml_edit::Table> {
    item.as_table().filter(|table| {
        !table.is_dotted()
            && !table.is_implicit()
            && table
                .iter()
                .all(|(_, item)| item.as_value().is_some_and(section_value))
    })
}

fn section_value(value: &Value) -> bool {
    match value {
        Value::InlineTable(_) => false,
        Value::Array(array) => array.iter().all(section_value),
        _ => true,
    }
}

fn section_comment(raw: &str, out: &mut String) {
    // 这里只读解析器分离出来的 decor，不会把字符串里的 # 当成注释。
    for line in raw.lines() {
        if let Some(at) = line.find('#') {
            out.push_str(&line[at..]);
            out.push('\n');
        }
    }
}

fn section_decor_comments(decor: &Decor, out: &mut String) {
    for raw in [decor.prefix(), decor.suffix()].into_iter().flatten() {
        section_comment(raw.as_str().unwrap_or(""), out);
    }
}

fn section_value_comments(value: &Value, out: &mut String) {
    if let Some(raw) = value.decor().prefix() {
        section_comment(raw.as_str().unwrap_or(""), out);
    }
    section_inner_comments(value, out);
    if let Some(raw) = value.decor().suffix() {
        section_comment(raw.as_str().unwrap_or(""), out);
    }
}

fn section_inner_comments(value: &Value, out: &mut String) {
    if let Value::Array(array) = value {
        for value in array.iter() {
            section_value_comments(value, out);
        }
        section_comment(array.trailing().as_str().unwrap_or(""), out);
    }
}

/// 一个键的改动。`key` 是点分的全名（`font.family`），值是 TOML 的写法（字符串带引号）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyChange {
    pub key: String,
    /// None：新加的键。
    pub old: Option<String>,
    pub new: String,
}

/// 编辑步数超过这么多时不逐行对齐，退回 [`line_endings_like`]。一行改动算删一行加一行两步，
/// 所以约是 1000 行改动；改一个配置文件远到不了这么多。Myers 的记录是 (D+1)² 个 isize，D 是
/// 2000 时约 32 MB（ac9 实测 maxrss 多 36 MB）。
///
/// D 是 [`align`] 分段以后各段步数之和，可能比整体的最短编辑多。比如两个表头互换位置、中间隔
/// 1000 行：最短编辑只要 4 步，取锚点后只留得下一个表头，要 2002 步，会提前退回整份的规则。
/// toml_edit 合并时不挪已有的表头，所以碰不到这种输入。
const MAX_DIFF: usize = 2000;

/// 让 toml_edit 输出的 `merged` 尽量保持 `base` 的样子。toml_edit 输出时去掉开头的 BOM、所有换行
/// 都写成 LF、给最后一行补上换行，这里改回来：
///
/// - 逐行对齐两边（[`align`]，按行的内容比，不看行尾）；没变的行原样用 `base` 里的，包括行尾；
/// - 改过的行用被它换掉的那一行的行尾；新加的行用上一行的行尾（在最前面时用下一行的，都没有时用
///   LF）；
/// - 原来最后一行没有换行、而且末尾没有追加新行时，仍然没有换行；
/// - 原来开头有 BOM 时保留。
pub(crate) fn keep_layout(base: &str, merged: &str) -> String {
    let (bom, body) = match base.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", base),
    };
    let merged = merged.strip_prefix('\u{feff}').unwrap_or(merged);
    let old = lines(body);
    let new = lines(merged);
    let old_text: Vec<&str> = old.iter().map(|l| l.0).collect();
    let new_text: Vec<&str> = new.iter().map(|l| l.0).collect();
    let Some(ops) = align(&old_text, &new_text, MAX_DIFF) else {
        return format!(
            "{bom}{}",
            line_endings_like(body.as_bytes(), merged.to_owned())
        );
    };

    // 每个输出行的内容和行尾。None：新加的行，下面再定。
    let mut out: Vec<(&str, Option<&str>)> = Vec::with_capacity(new.len());
    let mut i = 0;
    while i < ops.len() {
        if let Op::Equal(a, _) = ops[i] {
            out.push(old[a]);
            out.last_mut().unwrap().1.get_or_insert("");
            i += 1;
            continue;
        }
        // 一段连续的删除和插入：第 n 个插入的行换掉第 n 个删除的行，用它的行尾。
        let start = i;
        while i < ops.len() && !matches!(ops[i], Op::Equal(..)) {
            i += 1;
        }
        let deleted: Vec<usize> = ops[start..i]
            .iter()
            .filter_map(|op| match *op {
                Op::Delete(a) => Some(a),
                _ => None,
            })
            .collect();
        let inserted = ops[start..i].iter().filter_map(|op| match *op {
            Op::Insert(b) => Some(b),
            _ => None,
        });
        for (n, b) in inserted.enumerate() {
            out.push((new[b].0, deleted.get(n).map(|&a| old[a].1.unwrap_or(""))));
        }
    }

    let fallback = old
        .iter()
        .find_map(|l| l.1.filter(|e| !e.is_empty()))
        .unwrap_or("\n");
    let last = out.len().saturating_sub(1);
    let mut text = String::with_capacity(merged.len() + bom.len() + old.len());
    text.push_str(bom);
    let mut above: Option<&str> = None;
    for (n, &(line, ending)) in out.iter().enumerate() {
        // 没定的，和不是最后一行却没有换行的（原来的最后一行后面加了东西）：用上一行的行尾，
        // 在最前面时用下一个有行尾的行。
        let ending = match ending {
            Some(e) if !e.is_empty() || n == last => e,
            _ => above.unwrap_or_else(|| {
                out[n + 1..]
                    .iter()
                    .find_map(|l| l.1.filter(|e| !e.is_empty()))
                    .unwrap_or(fallback)
            }),
        };
        text.push_str(line);
        text.push_str(ending);
        if !ending.is_empty() {
            above = Some(ending);
        }
    }
    text
}

/// 按行切开，每行是（内容，行尾）。行尾是 `\r\n`、`\n`，最后一行没有换行时是 None。
fn lines(text: &str) -> Vec<(&str, Option<&str>)> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        match rest.find('\n') {
            Some(i) => {
                let (line, ending) = if rest[..i].ends_with('\r') {
                    (&rest[..i - 1], &rest[i - 1..=i])
                } else {
                    (&rest[..i], &rest[i..=i])
                };
                out.push((line, Some(ending)));
                rest = &rest[i + 1..];
            }
            None => {
                out.push((rest, None));
                rest = "";
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    /// `a` 的第几行和 `b` 的第几行相同。
    Equal(usize, usize),
    /// `a` 的这一行没有了。
    Delete(usize),
    /// `b` 的这一行是新的。
    Insert(usize),
}

/// 对齐 `a` 和 `b`：先把两边都只出现一次、去掉行首空白后以 `[` 开头的行当锚点，取其中前后顺序
/// 一致的最多的一组（patience diff 的做法，只是锚点只取以 `[` 开头的行）；锚点之间各用 Myers。
/// 编辑步数合计超过 `max_d` 时返回 None。以 `[` 开头的行多数是表头，也可能是多行数组里的元素行
/// （`  [1, 2],`）。这种行要两边各正好出现一次、内容相同才当锚点，对上它不会错。
///
/// 只用 Myers 时，最短编辑不唯一就可能对错：前一节末尾新加的 `enabled = false` 和后一节第一行原有
/// 的 `enabled = false` 一样，Myers 选了对上它，后一节的表头就成了"删掉再插入"，混用换行时行尾会
/// 变（ac9 的随机测试找到的）。按表头分段以后，键只和同一个表里的行对，表里的键名不会重复。键行不
/// 当锚点：上面那行 `enabled = false` 两边也各只有一次，当锚点会和表头抢位置。
fn align(a: &[&str], b: &[&str], max_d: usize) -> Option<Vec<Op>> {
    // 每行内容：在 a、b 里各出现几次，最后一次在哪。
    let mut seen: HashMap<&str, (u32, u32, usize, usize)> = HashMap::new();
    for (i, line) in a.iter().enumerate() {
        let e = seen.entry(line).or_default();
        e.0 += 1;
        e.2 = i;
    }
    for (j, line) in b.iter().enumerate() {
        let e = seen.entry(line).or_default();
        e.1 += 1;
        e.3 = j;
    }
    let mut unique: Vec<(usize, usize)> = seen
        .iter()
        .filter(|(line, e)| e.0 == 1 && e.1 == 1 && line.trim_start().starts_with('['))
        .map(|(_, e)| (e.2, e.3))
        .collect();
    unique.sort_unstable();
    let anchors = increasing(&unique);

    let mut ops = Vec::with_capacity(a.len().max(b.len()));
    let (mut i0, mut j0) = (0, 0);
    let mut budget = max_d;
    for (i, j) in anchors.into_iter().chain([(a.len(), b.len())]) {
        for op in diff(&a[i0..i], &b[j0..j], budget)? {
            ops.push(match op {
                Op::Equal(x, y) => Op::Equal(x + i0, y + j0),
                Op::Delete(x) => {
                    budget -= 1;
                    Op::Delete(x + i0)
                }
                Op::Insert(y) => {
                    budget -= 1;
                    Op::Insert(y + j0)
                }
            });
        }
        if i < a.len() {
            ops.push(Op::Equal(i, j));
        }
        (i0, j0) = (i + 1, j + 1);
    }
    Some(ops)
}

/// 按 a 的位置排好的 (a, b) 对里，b 也递增的最长的一组（耐心排序，O(n log n)）。
fn increasing(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    // tails[k]：长度为 k + 1 的递增组里，结尾的 b 最小的那组的最后一对（在 pairs 里的下标）。
    let mut tails: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; pairs.len()];
    for (n, &(_, b)) in pairs.iter().enumerate() {
        let k = tails.partition_point(|&t| pairs[t].1 < b);
        if k > 0 {
            prev[n] = Some(tails[k - 1]);
        }
        if k == tails.len() {
            tails.push(n);
        } else {
            tails[k] = n;
        }
    }
    let mut out = Vec::with_capacity(tails.len());
    let mut at = tails.last().copied();
    while let Some(n) = at {
        out.push(pairs[n]);
        at = prev[n];
    }
    out.reverse();
    out
}

/// `a` 变成 `b` 的最短编辑（Myers，"An O(ND) Difference Algorithm and Its Variations"，1986）。
/// 编辑超过 `max_d` 步时返回 None。
fn diff(a: &[&str], b: &[&str], max_d: usize) -> Option<Vec<Op>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    // trace[d][k + d]：走了 d 步、在对角线 k 上最远到达的 x。
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let reach = |v: &Vec<isize>, d: isize, k: isize| v[(k + d) as usize];
    for d in 0..=(n + m).min(max_d as isize) {
        let mut v = vec![0; (2 * d + 1) as usize];
        for k in (-d..=d).step_by(2) {
            let mut x = if d == 0 {
                0
            } else {
                let prev = &trace[(d - 1) as usize];
                if k == -d || (k != d && reach(prev, d - 1, k - 1) < reach(prev, d - 1, k + 1)) {
                    reach(prev, d - 1, k + 1)
                } else {
                    reach(prev, d - 1, k - 1) + 1
                }
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[(k + d) as usize] = x;
            if x >= n && y >= m {
                trace.push(v);
                return Some(backtrack(&trace, n, m));
            }
        }
        trace.push(v);
    }
    None
}

fn backtrack(trace: &[Vec<isize>], n: isize, m: isize) -> Vec<Op> {
    let reach = |v: &Vec<isize>, d: isize, k: isize| v[(k + d) as usize];
    let mut ops = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..trace.len() as isize).rev() {
        let prev = &trace[(d - 1) as usize];
        let k = x - y;
        let down = k == -d || (k != d && reach(prev, d - 1, k - 1) < reach(prev, d - 1, k + 1));
        let prev_k = if down { k + 1 } else { k - 1 };
        let prev_x = reach(prev, d - 1, prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            ops.push(Op::Equal(x as usize, y as usize));
        }
        if down {
            y -= 1;
            ops.push(Op::Insert(y as usize));
        } else {
            x -= 1;
            ops.push(Op::Delete(x as usize));
        }
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        ops.push(Op::Equal(x as usize, y as usize));
    }
    ops.reverse();
    ops
}

/// 原文件的换行全是 CRLF 时，新内容也用 CRLF（toml_edit 新加的行是 LF）。差异太大、不逐行对齐时
/// 用。
fn line_endings_like(base: &[u8], text: String) -> String {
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
/// 先把值填进注释掉的位置（[`commented`]，Sotty 的模板就是全注释的），核对无误才用；剩下的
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
    let had_root_values = has_root_values(doc.as_table());
    let mut left = Vec::new();
    merge_tables(
        doc.as_table_mut(),
        imported.as_table(),
        "",
        &mut changes,
        &mut left,
    );
    // 先放回留下的注释：被换掉的是第一节时，文件开头的注释要先落到下一个表头前，下面才会照
    // 根级值的规则挪到最前面。
    for (position, text, root_key) in left {
        leave_in_place(&mut doc, position, &text, root_key.as_deref());
    }
    match (had_root_values, has_root_values(doc.as_table())) {
        (false, true) => header_comment_first(&mut doc),
        (true, false) => header_at_top(&mut doc),
        _ => {}
    }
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

/// 根级有没有印在第一个表头之前的值（普通的值，或者 `a.b = 1` 这种点号写法）。
fn has_root_values(root: &toml_edit::Table) -> bool {
    root.iter()
        .any(|(_, item)| item.is_value() || item.as_table().is_some_and(|t| t.is_dotted()))
}

/// 根级原来没有值时，文件开头的注释记在第一个表头前面；toml_edit 把新加的根级值印在它上面，
/// 文件就变成以 `theme = …` 开头、`# my notes` 跑到下面。这里照 `commented.rs` 的规则挪回来：
/// 紧挨着表头、中间没有空行的那段注释算这一节的说明，留在表头前；再往前的（文件开头的注释）
/// 挪到第一个根级值前面。值和表头之间留一个空行。
fn header_comment_first(doc: &mut DocumentMut) {
    let Some(first_key) = doc
        .as_table()
        .iter()
        .find(|(_, item)| item.is_value())
        .map(|(key, _)| key.to_owned())
    else {
        return;
    };
    let Some(path) = first_header(doc.as_table()) else {
        return;
    };
    let table = table_at(doc.as_table_mut(), &path);
    let prefix = prefix_text(table.decor());
    let (head, own) = split_section_comment(&prefix);
    table.decor_mut().set_prefix(format!("\n{own}"));
    if !head.contains('#') {
        return;
    }
    let mut key = doc.as_table_mut().key_mut(&first_key).expect("found above");
    let decor = key.leaf_decor_mut();
    let rest = prefix_text(decor);
    decor.set_prefix(format!("{head}{rest}"));
}

/// 根级的值都没了（唯一的根级值换成了节）：第一个表头前原来隔开值的空行现在在文件最前面，
/// 去掉。
fn header_at_top(doc: &mut DocumentMut) {
    let Some(path) = first_header(doc.as_table()) else {
        return;
    };
    let table = table_at(doc.as_table_mut(), &path);
    let prefix = prefix_text(table.decor());
    let trimmed = prefix.trim_start_matches(['\n', '\r']);
    if trimmed.len() != prefix.len() {
        let trimmed = trimmed.to_owned();
        table.decor_mut().set_prefix(trimmed);
    }
}

/// 表在文档里的路径：每一步是键，是表数组时再加上第几项。
type TablePath = Vec<(String, Option<usize>)>;

/// 按 [`TablePath`] 找到那个表。
fn table_at<'a>(
    root: &'a mut toml_edit::Table,
    path: &[(String, Option<usize>)],
) -> &'a mut toml_edit::Table {
    let mut table = root;
    for (key, index) in path {
        let item = &mut table[key.as_str()];
        table = match index {
            Some(i) => item.as_array_of_tables_mut().and_then(|a| a.get_mut(*i)),
            None => item.as_table_mut(),
        }
        .expect("found above");
    }
    table
}

/// 按输出的顺序第一个印出表头的表，包括 `[[…]]` 表数组的一项（和 toml_edit 的 `Display` 一样按
/// 位置排，没有位置的接在前一个后面）。
fn first_header(root: &toml_edit::Table) -> Option<TablePath> {
    fn visit(
        table: &toml_edit::Table,
        path: &mut TablePath,
        last: &mut isize,
        out: &mut Vec<(isize, TablePath)>,
    ) {
        for (key, item) in table.iter() {
            let tables: Vec<(Option<usize>, &toml_edit::Table)> = match item {
                Item::Table(t) if !t.is_dotted() => vec![(None, t)],
                Item::ArrayOfTables(a) => a.iter().enumerate().map(|(i, t)| (Some(i), t)).collect(),
                _ => continue,
            };
            for (index, inner) in tables {
                path.push((key.to_owned(), index));
                if let Some(pos) = inner.position() {
                    *last = pos;
                }
                if !inner.is_implicit() {
                    out.push((*last, path.clone()));
                }
                visit(inner, path, last, out);
                path.pop();
            }
        }
    }
    let mut out = Vec::new();
    visit(root, &mut Vec::new(), &mut 0, &mut out);
    // 稳定排序：位置相同时保持遍历的顺序，和 toml_edit 一样。
    out.sort_by_key(|(pos, _)| *pos);
    out.into_iter().next().map(|(_, path)| path)
}

/// 把表头前的内容分成两段：前面的（文件开头的注释和空行），和紧挨着表头、中间没有空行的那段注释。
/// 表头前的缩进算在后一段里。
fn split_section_comment(prefix: &str) -> (&str, &str) {
    let body = prefix.trim_end_matches([' ', '\t']);
    let mut start = body.len();
    for line in body.split_inclusive('\n').rev() {
        if !line.trim_start().starts_with('#') {
            break;
        }
        start -= line.len();
    }
    prefix.split_at(start)
}

/// 文档末尾的注释（toml_edit 记在 trailing 里，总是印在最后）挪到第一个新表的前面，新表就排在
/// 文件的最末尾。Sotty 的模板最后是一段关于 `[colors.*]` 的说明，新加的 `[colors.terminal]` 应该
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

/// 按输出的顺序找第一个新加的、会印出表头的表（新加的表没有位置），路径记在 `path`。只按键记
/// 路径、不看表数组：Sotty 的片段不会新建 `[[…]]`，[`after_trailing`] 也就只用到普通的表。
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
/// 前后空白和行尾注释。值相同的不算改动。节换成值时表头前不属于这一节的注释记进 `left`（旧节
/// 的位置，注释，换成的值在根级时它的键），由调用方放回原处。
fn merge_tables(
    dst: &mut dyn TableLike,
    src: &dyn TableLike,
    prefix: &str,
    changes: &mut Vec<KeyChange>,
    left: &mut Vec<(Option<isize>, String, Option<String>)>,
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
                    left,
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
                // 节和值互换（`[theme]` 节换成 `theme = "…"`）时，键的写法要重做，见 [`reshape`]。
                let reshaped = existing.is_table() != new.is_table();
                let old_table = existing
                    .as_table()
                    .map(|t| (t.position(), prefix_text(t.decor())));
                *existing = new;
                if reshaped {
                    let table_prefix = match old_table {
                        Some((position, header)) => {
                            // 紧挨着表头的那段注释是这一节的说明，跟着键走；再往前的（上一节末尾的
                            // 注释，或者文件开头的注释）不是，留在原处。
                            let (head, own) = split_section_comment(&header);
                            if head.contains('#') {
                                let root_key = prefix.is_empty().then(|| key.to_owned());
                                left.push((position, head.to_owned(), root_key));
                            }
                            Some(own.to_owned())
                        }
                        None => None,
                    };
                    reshape(dst, key, table_prefix);
                }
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

/// `key` 刚从节换成值或者反过来。键的空白是按旧写法记的：表头里的键两边没有空格，照用会印成
/// `theme= "…"`，所以清掉用默认的。旧写法前面的注释跟着挪过去；`table_prefix` 是旧的节表头前
/// 紧挨着表头的那段注释，旧写法是值时为 None（注释在键上）。新的节和别的新表一样排到最后
/// （[`fresh`]），值换成节时键上的注释跟着节走，包括文件开头的注释（这时它记在第一个键上）。
/// 换成的值前面还有别的值时，带过来的注释前空一行，和上一个值隔开。
fn reshape(dst: &mut dyn TableLike, key: &str, table_prefix: Option<String>) {
    let Some(mut k) = dst.key_mut(key) else {
        return;
    };
    let decor = k.leaf_decor_mut();
    let carried = comment_lines(&table_prefix.unwrap_or_else(|| prefix_text(decor)));
    decor.clear();
    match dst.get(key) {
        Some(item) if item.is_table() => {
            // 拿出来再放回去，排到表的最后：没有位置的表接在前一个表后面印，留在原处的话会印在
            // 文件最前面。
            let mut item = dst.remove(key).expect("checked");
            fresh(&mut item);
            if !carried.is_empty() {
                let table = item.as_table_mut().expect("checked");
                table.decor_mut().set_prefix(format!("\n{carried}"));
            }
            dst.insert(key, item);
        }
        _ if !carried.is_empty() => {
            let first = dst.iter().find(|(_, item)| item.is_value()).map(|(k, _)| k);
            let carried = if first == Some(key) {
                carried
            } else {
                format!("\n{carried}")
            };
            if let Some(mut k) = dst.key_mut(key) {
                k.leaf_decor_mut().set_prefix(carried);
            }
        }
        _ => {}
    }
}

/// 被换成值的节表头前不属于它的注释（`text`）放回原处。`position` 是旧节的位置，没有位置时放到
/// 文件末尾。
/// - 旧节前面没有表头（它是第一节）：这段注释在根级的值后面，或者是文件开头的注释，放到换成的
///   值 `root_key` 前面（它印在根级值的最后）；
/// - 否则放到旧节后面第一个印出表头的表（包括 `[[…]]` 表数组的一项）前面，没有的话放到文件末尾。
fn leave_in_place(
    doc: &mut DocumentMut,
    position: Option<isize>,
    text: &str,
    root_key: Option<&str>,
) {
    let mut headers = Vec::new();
    header_positions(doc.as_table(), &mut headers);
    let first = position.is_some_and(|at| headers.iter().all(|&pos| pos > at));
    if first
        && let Some(key) = root_key
        && let Some(mut k) = doc.as_table_mut().key_mut(key)
    {
        let decor = k.leaf_decor_mut();
        let rest = prefix_text(decor);
        decor.set_prefix(format!("{text}{}", rest.trim_start_matches(['\n', '\r'])));
        return;
    }
    let next = position.and_then(|at| headers.into_iter().filter(|&pos| pos > at).min());
    match next.and_then(|pos| header_at_mut(doc.as_table_mut(), pos)) {
        Some(table) => {
            // 原来隔开旧节和这个表头的空行，留下的注释末尾已经有了。
            let rest = prefix_text(table.decor());
            let rest = rest.trim_start_matches(['\n', '\r']);
            table.decor_mut().set_prefix(format!("{text}{rest}"));
        }
        None => {
            let mut tail = text.trim_end_matches(['\n', '\r', ' ', '\t']).to_owned();
            tail.push('\n');
            tail.push_str(doc.trailing().as_str().unwrap_or(""));
            doc.set_trailing(tail);
        }
    }
}

/// 印出表头的表（不是隐式的、不是点号写法，包括表数组的每一项）在文件里的位置。
fn header_positions(table: &toml_edit::Table, out: &mut Vec<isize>) {
    for (_, item) in table.iter() {
        for inner in header_tables(item) {
            if let Some(pos) = inner.position()
                && !inner.is_implicit()
            {
                out.push(pos);
            }
            header_positions(inner, out);
        }
    }
}

/// `item` 下面一层可能印出表头的表：普通的表（点号写法的不算），或者表数组的每一项。
fn header_tables(item: &Item) -> Vec<&toml_edit::Table> {
    match item {
        Item::Table(t) if !t.is_dotted() => vec![t],
        Item::ArrayOfTables(a) => a.iter().collect(),
        _ => Vec::new(),
    }
}

/// 位置是 `pos` 的那个印出表头的表（见 [`header_positions`]）。
fn header_at_mut(table: &mut toml_edit::Table, pos: isize) -> Option<&mut toml_edit::Table> {
    let has = |t: &toml_edit::Table| {
        let mut all = Vec::new();
        header_positions(t, &mut all);
        all.contains(&pos)
    };
    for (_, item) in table.iter_mut() {
        let inner: Vec<&mut toml_edit::Table> = match item {
            Item::Table(t) if !t.is_dotted() => vec![t],
            Item::ArrayOfTables(a) => a.iter_mut().collect(),
            _ => continue,
        };
        for t in inner {
            if t.position() == Some(pos) && !t.is_implicit() {
                return Some(t);
            }
            if has(t) {
                return header_at_mut(t, pos);
            }
        }
    }
    None
}

fn prefix_text(decor: &Decor) -> String {
    decor
        .prefix()
        .and_then(|p| p.as_str())
        .unwrap_or("")
        .to_owned()
}

/// 一段前缀里从第一行注释开始的部分（前面的空行去掉）；没有注释时为空。
fn comment_lines(prefix: &str) -> String {
    match prefix.find('#') {
        Some(at) => {
            let start = prefix[..at].rfind('\n').map_or(0, |i| i + 1);
            prefix[start..].to_owned()
        }
        None => String::new(),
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

    // 值都一样时原样返回。toml_edit 重新输出会改动下面三种文件，所以各测一次。
    const LEFT: &str = "[window]\ntab_position = \"left\"\n";

    #[test]
    fn same_values_keep_mixed_line_endings() {
        let base = "[window]\r\ntab_position = \"left\"\nsidebar_width = 220\r\n";
        assert_eq!(merged_text(base, LEFT), base);
    }

    #[test]
    fn same_values_keep_a_bom() {
        let base = "\u{feff}[window]\ntab_position = \"left\"\n";
        assert_eq!(merged_text(base, LEFT), base);
    }

    #[test]
    fn same_values_keep_a_missing_final_newline() {
        let base = "[window]\ntab_position = \"left\"";
        assert_eq!(merged_text(base, LEFT), base);
    }

    // 值改了：只有那个值变，别的字节都不动（sotty-99 的验收用例：把 top 换成 right）。
    const RIGHT: &str = "[window]\ntab_position = \"right\"\n";

    fn only_top_becomes_right(base: &str) {
        assert_eq!(
            merged_text(base, RIGHT),
            base.replace("top", "right"),
            "{base:?}"
        );
    }

    #[test]
    fn a_changed_value_keeps_a_bom() {
        only_top_becomes_right("\u{feff}# mine\n[window]\ntab_position = \"top\"\n");
    }

    #[test]
    fn a_changed_value_keeps_mixed_line_endings() {
        only_top_becomes_right(
            "# mine\r\n[window]\ntab_position = \"top\"\r\nsidebar_width = 220\n",
        );
        only_top_becomes_right(
            "# mine\r\n[window]\r\ntab_position = \"top\"\nsidebar_width = 220\r\n",
        );
    }

    #[test]
    fn a_changed_value_keeps_a_missing_final_newline() {
        only_top_becomes_right("# mine\n[window]\ntab_position = \"top\"");
        only_top_becomes_right("# mine\n[window]\ntab_position = \"top\" # where tabs go");
        only_top_becomes_right("[window]\r\ntab_position = \"top\"\r\nsidebar_width = 220");
    }

    #[test]
    fn a_new_line_takes_the_ending_of_the_line_above() {
        // 混用：新键在 `sidebar_width = 220\r\n` 下面，用 CRLF；其余行不动。
        assert_eq!(
            merged_text(
                "[window]\nsidebar_width = 220\r\n\n[font]\nsize = 13\n",
                LEFT
            ),
            "[window]\nsidebar_width = 220\r\ntab_position = \"left\"\r\n\n[font]\nsize = 13\n"
        );
        // 最后一行没有换行，后面又加了东西：那一行补上换行（用上一行的），新的最后一行也有换行。
        assert_eq!(
            merged_text("# mine\r\n[window]\r\nsidebar_width = 220", LEFT),
            "# mine\r\n[window]\r\nsidebar_width = 220\r\ntab_position = \"left\"\r\n"
        );
        assert_eq!(
            merged_text("\u{feff}[font]\nsize = 13", "[cursor]\nblink = false\n"),
            "\u{feff}[font]\nsize = 13\n\n[cursor]\nblink = false\n"
        );
    }

    /// ac9 的随机测试找到的（生成器种子 0x2545f4914f6cdd1d，第 16903 组）：`[tabs]` 末尾新加的
    /// `enabled = false` 和 `[colors.terminal]` 第一行原有的一样。只用 Myers 时对上了它，表头成了
    /// "删掉再插入"，`\r\n` 变成 `\n`。
    #[test]
    fn a_header_is_not_realigned_onto_a_repeated_line() {
        let base = "enabled = true\r\n[font]\nsize = false # note\r\nfamily = \"Menlo\" # note\r\n\r\n\
            # position = 1\n\r\n# about cursor\n[cursor]\r\nenabled = true\r\nsize = false\nfamily = 13\n\
            \r\nposition = \"Menlo\"\n\n[tabs]\nsize = true\nfamily = true\r\nposition = \"Menlo\"\n\
            [colors.terminal]\r\nenabled = false\n\nblink = false\n\n# trailing comment\n";
        let snippet = "[font]\nfamily = 14\nsize = 14\n[tabs]\nsize = false\nenabled = false\n\
            [colors.terminal]\nenabled = 14\n[newtable]\nfamily = false\nsize = false\n";
        // 改过的行用原来那一行的行尾；新加的行用上一行的；其余逐字节不变。
        let want = "enabled = true\r\n[font]\nsize = 14 # note\r\nfamily = 14 # note\r\n\r\n\
            # position = 1\n\r\n# about cursor\n[cursor]\r\nenabled = true\r\nsize = false\nfamily = 13\n\
            \r\nposition = \"Menlo\"\n\n[tabs]\nsize = false\nfamily = true\r\nposition = \"Menlo\"\n\
            enabled = false\n[colors.terminal]\r\nenabled = 14\n\nblink = false\n\n# trailing comment\n\
            \n[newtable]\nfamily = false\nsize = false\n";
        assert_eq!(merged_text(base, snippet), want);
    }

    #[test]
    fn unique_lines_anchor_the_alignment() {
        // `[b]` 两边各一次，是锚点；`x` 也各一次，但不是表头，不当锚点。
        let a = ["[a]", "p", "[b]", "x", "q"];
        let b = ["[a]", "p", "x", "[b]", "y", "q"];
        let ops = align(&a, &b, MAX_DIFF).unwrap();
        assert!(ops.contains(&Op::Equal(2, 3)), "{ops:?}");
        assert!(
            ops.contains(&Op::Insert(2)) && ops.contains(&Op::Delete(3)),
            "{ops:?}"
        );
        // 只用 Myers 时最短的对法对上了 `x`，`[b]` 是删掉再插入。
        let myers = diff(&a, &b, MAX_DIFF).unwrap();
        assert!(!myers.contains(&Op::Equal(2, 3)), "{myers:?}");
        // 锚点的顺序和另一边相反时，只取前后一致的。
        assert_eq!(
            increasing(&[(0, 2), (1, 0), (2, 1), (3, 3)]),
            [(1, 0), (2, 1), (3, 3)]
        );
        assert_eq!(increasing(&[]), []);
        // 编辑步数是各段加起来算的。
        assert_eq!(
            align(&["[a]", "x", "[b]", "y"], &["[a]", "z", "[b]", "w"], 3),
            None
        );
        assert!(align(&["[a]", "x", "[b]", "y"], &["[a]", "z", "[b]", "w"], 4).is_some());
        // 两边都有、但出现了两次的表头（比如 `[[array]]`）不当锚点。
        let ops = align(
            &["[[t]]", "x", "[[t]]"],
            &["[[t]]", "x", "y", "[[t]]"],
            MAX_DIFF,
        )
        .unwrap();
        assert_eq!(
            ops.iter().filter(|op| matches!(op, Op::Equal(..))).count(),
            3,
            "{ops:?}"
        );
    }

    #[test]
    fn diff_finds_the_shortest_edit() {
        let ops = diff(&["a", "b", "c", "d"], &["a", "x", "c", "d", "e"], MAX_DIFF).unwrap();
        let kept = ops.iter().filter(|op| matches!(op, Op::Equal(..))).count();
        assert_eq!(kept, 3, "{ops:?}");
        assert_eq!(ops.len(), 6, "{ops:?}");
        assert_eq!(diff(&[], &[], MAX_DIFF), Some(vec![]));
        assert_eq!(diff(&["a"], &["b", "c"], 2), None);
        // 差异太大时退回整份换行的规则，BOM 照样保留。
        let base = "\u{feff}".to_owned() + &"k = 1\n".repeat(MAX_DIFF + 1);
        let merged = "j = 2\n".repeat(MAX_DIFF + 1);
        assert_eq!(
            keep_layout(&base, &merged),
            format!("{}{merged}", '\u{feff}')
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
        let real = tmp.path().join("dotfiles/sotty.toml");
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

    // 节换成值（设置窗口把 `[theme]` 节换成一个固定主题）：等号两边有空格，文件开头的注释还在
    // 最前面，节前的注释跟着键走。
    #[test]
    fn a_section_replaced_by_a_value_reads_like_a_key() {
        let base = "# my notes\n\n[font]\nsize = 14 # big\n\n# Follow the system\n[theme]\nlight = \"Sotty Light\"\ndark = \"Nord\"\n\n[cursor]\nblink = false\n";
        assert_eq!(
            merged_text(base, "theme = \"Dracula\"\n"),
            "# my notes\n\n# Follow the system\ntheme = \"Dracula\"\n\n[font]\nsize = 14 # big\n\n[cursor]\nblink = false\n"
        );
    }

    // `[theme]` 本身是第一节：文件开头的注释在它的表头前面，跟着键走，仍在最前面。
    #[test]
    fn a_first_section_replaced_by_a_value_keeps_the_file_header_on_top() {
        let base = "# my notes\n\n[theme]\nlight = \"A\"\ndark = \"B\"\n\n[font]\nsize = 1\n";
        assert_eq!(
            merged_text(base, "theme = \"X\"\n"),
            "# my notes\n\ntheme = \"X\"\n\n[font]\nsize = 1\n"
        );
    }

    #[test]
    fn a_new_root_value_goes_below_the_file_header_comment() {
        let base = "# my notes\n\n[font]\nsize = 1\n";
        assert_eq!(
            merged_text(base, "theme = \"X\"\n"),
            "# my notes\n\ntheme = \"X\"\n\n[font]\nsize = 1\n"
        );
        // 紧挨着表头的注释是这一节的说明，留在表头前。
        let base = "# my notes\n\n# Fonts\n[font]\nsize = 1\n";
        assert_eq!(
            merged_text(base, "theme = \"X\"\n"),
            "# my notes\n\ntheme = \"X\"\n\n# Fonts\n[font]\nsize = 1\n"
        );
        let base = "# Fonts\n[font]\nsize = 1\n";
        assert_eq!(
            merged_text(base, "theme = \"X\"\n"),
            "theme = \"X\"\n\n# Fonts\n[font]\nsize = 1\n"
        );
        // 已经有根级的值时不挪：注释记在那个值上，新值排在它后面。
        let base = "# my notes\n\na = 1\n\n[font]\nsize = 1\n";
        assert_eq!(
            merged_text(base, "theme = \"X\"\n"),
            "# my notes\n\na = 1\ntheme = \"X\"\n\n[font]\nsize = 1\n"
        );
    }

    #[test]
    fn a_value_replaced_by_a_section_gets_a_plain_header() {
        let base = "# mine\ntheme = \"X\"\n\n[font]\nsize = 1\n";
        let out = merged_text(base, "[theme]\nlight = \"A\"\ndark = \"B\"\n");
        assert_eq!(
            out,
            "[font]\nsize = 1\n\n# mine\n[theme]\nlight = \"A\"\ndark = \"B\"\n"
        );
    }

    #[test]
    fn switching_the_theme_back_and_forth_keeps_the_file_readable() {
        let base = "# my notes\n\n[font]\nsize = 14\n\n[theme]\nlight = \"A\"\ndark = \"B\"\n";
        let fixed = merged_text(base, "theme = \"X\"\n");
        let back = merged_text(&fixed, "theme = { light = \"A\", dark = \"C\" }\n");
        assert_eq!(
            back,
            "# my notes\n\ntheme = { light = \"A\", dark = \"C\" }\n\n[font]\nsize = 14\n"
        );
    }

    // 上一节末尾的注释不属于被换掉的节：留在原处（下一个表头前，或者文件末尾），只有紧挨着表头的
    // 那段跟着键走。
    #[test]
    fn a_section_replaced_by_a_value_leaves_other_comments_in_place() {
        let base = "[font]\nsize = 13\n# family = \"Menlo\"\n\n[theme]\nlight = \"A\"\ndark = \"B\"\n\n[cursor]\nblink = false\n";
        assert_eq!(
            merged_text(base, "theme = \"X\"\n"),
            "theme = \"X\"\n\n[font]\nsize = 13\n# family = \"Menlo\"\n\n[cursor]\nblink = false\n"
        );
        let base = "[font]\nsize = 13\n# family = \"Menlo\"\n\n# Follow the system\n[theme]\nlight = \"A\"\ndark = \"B\"\n";
        assert_eq!(
            merged_text(base, "theme = \"X\"\n"),
            "# Follow the system\ntheme = \"X\"\n\n[font]\nsize = 13\n# family = \"Menlo\"\n"
        );
    }

    // 后面是 `[[…]]` 表数组：留下的注释放在它前面，不跑到文件末尾。
    #[test]
    fn a_comment_left_behind_goes_before_an_array_of_tables() {
        let base = "[font]\nsize = 13\n# family = \"Menlo\"\n\n[theme]\nlight = \"A\"\ndark = \"B\"\n\n[[profile]]\nname = \"a\"\n";
        assert_eq!(
            merged_text(base, "theme = \"X\"\n"),
            "theme = \"X\"\n\n[font]\nsize = 13\n# family = \"Menlo\"\n\n[[profile]]\nname = \"a\"\n"
        );
    }

    // 文件里只有被换掉的这一节：文件开头的注释还在最前面，不跑到值后面。
    #[test]
    fn the_header_comment_stays_on_top_when_the_only_section_becomes_a_value() {
        for (base, want) in [
            (
                "# my config\n\n[theme]\nlight = \"A\"\ndark = \"B\"\n",
                "# my config\n\ntheme = \"X\"\n",
            ),
            (
                "# my config\n\n# Follow the system\n[theme]\nlight = \"A\"\ndark = \"B\"\n",
                "# my config\n\n# Follow the system\ntheme = \"X\"\n",
            ),
        ] {
            assert_eq!(merged_text(base, "theme = \"X\"\n"), want, "{base:?}");
        }
    }

    // 根级已经有值、被换掉的是第一节：根级值后面的注释留在 theme 前面，后面有没有表都一样。
    #[test]
    fn a_comment_after_the_root_values_stays_above_the_new_value() {
        for (base, want) in [
            (
                "a = 1\n# about a\n\n[theme]\nlight = \"A\"\ndark = \"B\"\n",
                "a = 1\n# about a\n\ntheme = \"X\"\n",
            ),
            (
                "a = 1\n# about a\n\n[theme]\nlight = \"A\"\ndark = \"B\"\n\n[font]\nsize = 13\n",
                "a = 1\n# about a\n\ntheme = \"X\"\n\n[font]\nsize = 13\n",
            ),
        ] {
            assert_eq!(merged_text(base, "theme = \"X\"\n"), want, "{base:?}");
        }
    }

    // 第一个表头是 `[[…]]` 表数组：根级加了值时文件开头的注释照样挪到值前面；唯一的根级值换成节时，
    // 表数组前多出来的空行照样去掉。
    #[test]
    fn an_array_of_tables_counts_as_the_first_header() {
        assert_eq!(
            merged_text(
                "# my notes\n\n[[profile]]\nname = \"a\"\n",
                "theme = \"X\"\n"
            ),
            "# my notes\n\ntheme = \"X\"\n\n[[profile]]\nname = \"a\"\n"
        );
        assert_eq!(
            merged_text(
                "theme = \"X\"\n\n[[profile]]\nname = \"a\"\n",
                "[theme]\nlight = \"A\"\n"
            ),
            "[[profile]]\nname = \"a\"\n\n[theme]\nlight = \"A\"\n"
        );
    }

    // 根级已经有值：带过来的注释和上一个值之间空一行。
    #[test]
    fn a_carried_comment_is_set_apart_from_the_value_above() {
        let base = "a = 1\n\n# Follow the system\n[theme]\nlight = \"A\"\ndark = \"B\"\n";
        assert_eq!(
            merged_text(base, "theme = \"X\"\n"),
            "a = 1\n\n# Follow the system\ntheme = \"X\"\n"
        );
    }

    // 文件只有一段注释：新值不贴着它。
    #[test]
    fn a_value_below_a_comment_only_file_gets_a_blank_line() {
        for base in ["# my notes\n", "# my notes\n\n", "# my notes"] {
            assert_eq!(
                merged_text(base, "theme = \"X\"\n"),
                "# my notes\n\ntheme = \"X\"\n",
                "{base:?}"
            );
        }
    }
}

#[cfg(test)]
mod section_tests {
    use super::*;

    #[test]
    fn removes_overrides_and_keeps_every_comment_and_other_sections() {
        let base = "\u{feff}# config\r\n[shortcuts] # title\r\n# explain\r\na = [\r\n  \"Super+A\", # inside\r\n] # after\r\nb = [\"Super+B\"] # keep\r\n\r\n[font]\r\nsize = 14";
        let out = replace_section(
            base.as_bytes(),
            "shortcuts",
            "[shortcuts]\nb = [\"Super+K\"]\n",
        )
        .unwrap();
        let parsed: toml::Table = out.parse().unwrap();
        assert_eq!(parsed["shortcuts"].as_table().unwrap().len(), 1);
        assert_eq!(parsed["shortcuts"]["b"][0].as_str(), Some("Super+K"));
        for comment in [
            "# config",
            "# title",
            "# explain",
            "# inside",
            "# after",
            "# keep",
        ] {
            assert_eq!(out.matches(comment).count(), 1, "{out}");
        }
        assert!(out.starts_with('\u{feff}'));
        assert!(out.ends_with("[font]\r\nsize = 14"));
        assert!(!out.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn restore_all_keeps_an_explicit_empty_table_and_comments() {
        let out =
            replace_section(b"[shortcuts]\na = [] # old\n", "shortcuts", "[shortcuts]\n").unwrap();
        let parsed: toml::Table = out.parse().unwrap();
        assert!(parsed["shortcuts"].as_table().unwrap().is_empty());
        assert!(out.contains("# old"));
        assert_eq!(
            replace_section(out.as_bytes(), "shortcuts", "[shortcuts]\n").unwrap(),
            out
        );
    }

    #[test]
    fn unsupported_shapes_and_unrelated_snippets_are_rejected() {
        for base in [
            "shortcuts.a = []\n",
            "shortcuts = { a = [] }\n",
            "[shortcuts.a]\nx = 1\n",
            "[[shortcuts]]\na = []\n",
        ] {
            assert!(replace_section(base.as_bytes(), "shortcuts", "[shortcuts]\n").is_err());
        }
        for snippet in [
            "",
            "[font]\n",
            "[shortcuts]\n[font]\n",
            "shortcuts.a = []\n",
        ] {
            assert!(replace_section(b"", "shortcuts", snippet).is_err());
        }
    }

    #[test]
    fn replaces_multiple_keys_and_preserves_inner_comments_on_changed_arrays() {
        let out = replace_section(
            b"[shortcuts]\na = [\n# note\n'A',\n]\nb = ['B']\n",
            "shortcuts",
            "[shortcuts]\na = []\nb = ['A']\n",
        )
        .unwrap();
        let parsed: toml::Table = out.parse().unwrap();
        assert!(parsed["shortcuts"]["a"].as_array().unwrap().is_empty());
        assert_eq!(parsed["shortcuts"]["b"][0].as_str(), Some("A"));
        assert_eq!(out.matches("# note").count(), 1);
    }
}
