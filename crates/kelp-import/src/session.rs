//! 设置窗口 Import 页用的接口（`docs/design/settings-window.md` §3）：探测来源、预览、确认后
//! 写入。和 `kelp import` 命令读同样的文件、做同样的转换（[`crate::load`]），区别在写入：
//! 命令不碰已有的 `config.toml`，这里在用户确认之后把设置合并进去。
//!
//! - [`preview`] 只读，不写任何文件；
//! - [`apply`] 先确认 `config.toml` 和预览时一样，再写主题、备份 `config.toml`、合并写回。合并用
//!   `toml_edit`，只改导入的键，注释、空行、顺序和用户自己的键都原样保留；
//! - 写回先写同目录的临时文件再 rename，热重载不会读到写了一半的文件。`config.toml` 是符号链接
//!   时写到它指向的文件，链接本身不动。

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use toml_edit::{DocumentMut, Item, TableLike, Value};

use crate::input::{self, ReadError};
use crate::load::{self, Env};
use crate::write::{self, Placed};
use crate::{Import, Origin, Report, commented};

/// 备份文件名的序号最多试到这么多（同一秒里导入好几次）。
const MAX_BACKUPS_PER_SECOND: u32 = 99;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Otty,
    Ghostty,
    ItermColors,
}

/// 一个可以导入的来源。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub kind: SourceKind,
    /// 从哪个文件读。None：按来源自己的规则找默认的文件（Ghostty 会读好几个，还会跟随
    /// config-file）。
    path: Option<PathBuf>,
    /// 找到的文件，给用户看；空的表示没找到。
    pub files: Vec<PathBuf>,
}

impl Source {
    pub fn found(&self) -> bool {
        !self.files.is_empty()
    }
}

/// 探测 Otty 和 Ghostty 的默认配置，各返回一项（没找到的 `files` 为空）。只看文件在不在，
/// 不读内容。iTerm2 的配色文件没有固定位置，用 [`itermcolors_source`]。
pub fn detect(env: &Env) -> Vec<Source> {
    let exists = |p: &Path| fs::metadata(p).is_ok_and(|m| m.is_file());
    let otty = load::otty_default(env).filter(|p| exists(p));
    vec![
        Source {
            kind: SourceKind::Otty,
            path: otty.clone(),
            files: otty.into_iter().collect(),
        },
        Source {
            kind: SourceKind::Ghostty,
            path: None,
            files: load::ghostty_defaults(env)
                .into_iter()
                .filter(|p| exists(p))
                .collect(),
        },
    ]
}

/// 用户选的 `.itermcolors` 文件。
pub fn itermcolors_source(path: &Path) -> Source {
    Source {
        kind: SourceKind::ItermColors,
        path: Some(path.to_owned()),
        files: vec![path.to_owned()],
    }
}

/// 给用户看的路径：家目录换成 `~`。
pub fn display_path(path: &Path, env: &Env) -> String {
    let home = env.home.as_ref().map(PathBuf::from);
    load::label(path, home.as_deref())
}

/// 一个主题文件会写到哪里。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemePlan {
    pub path: PathBuf,
    /// 已经有内容相同的文件，直接用它。
    pub reused: bool,
    /// 想用的名字被内容不同的文件占了，换了名字（`-2`、`-3`……）。
    pub renamed: bool,
}

/// 对 `config.toml` 会做什么。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigPlan {
    /// 只导入主题，配置不动。
    Nothing,
    /// 还没有 `config.toml`：新建。
    Create { path: PathBuf },
    /// 合并进已有的 `config.toml`。`changes` 为空表示值都已经一样。
    Merge {
        path: PathBuf,
        changes: Vec<KeyChange>,
    },
    /// 已有的 `config.toml` 读不了或者有语法错误：不能合并，[`apply`] 什么也不写。
    Blocked { path: PathBuf, reason: String },
}

/// 一个键的改动。`key` 是点分的全名（`font.family`），值是 TOML 的写法（字符串带引号）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyChange {
    pub key: String,
    /// None：新加的键。
    pub old: Option<String>,
    pub new: String,
}

/// 预览的结果，[`apply`] 照它写。
#[derive(Clone, Debug)]
pub struct Preview {
    pub report: Report,
    /// 读过的文件（给用户看的写法）。
    pub read_from: Vec<String>,
    pub themes: Vec<ThemePlan>,
    pub config: ConfigPlan,
    import: Import,
    /// 预览时 `config.toml` 的内容（`Merge` 时）。
    base: Option<Snapshot>,
}

/// 读到的 `config.toml`：真正的文件（跟随符号链接之后）和它的内容。比较时两样都比：换成另一个
/// 内容相同的链接也算变了。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    target: PathBuf,
    bytes: Vec<u8>,
}

impl Preview {
    /// 有没有要写的东西。没有时 UI 的 Import 按钮灰着。
    pub fn has_changes(&self) -> bool {
        let config = match &self.config {
            ConfigPlan::Nothing | ConfigPlan::Blocked { .. } => false,
            ConfigPlan::Create { .. } => true,
            ConfigPlan::Merge { changes, .. } => !changes.is_empty(),
        };
        config || self.themes.iter().any(|t| !t.reused)
    }
}

/// 读来源、转换，再和配置目录里现有的文件比较。只读，不写任何文件。出错时是给用户看的说明。
pub fn preview(source: &Source, env: &Env, config_dir: &Path) -> Result<Preview, String> {
    let mut read_from = Vec::new();
    let import = match source.kind {
        SourceKind::Otty => load::otty(source.path.clone(), env)?,
        SourceKind::Ghostty => load::ghostty(source.path.clone(), env, &mut read_from)?,
        SourceKind::ItermColors => {
            let path = source
                .path
                .as_deref()
                .ok_or("no .itermcolors file chosen")?;
            load::itermcolors(path)?
        }
    };
    let (stems, _) = write::plan(&import, config_dir);
    let themes_dir = config_dir.join("themes");
    let themes = import
        .themes
        .iter()
        .zip(&stems)
        .map(|(t, stem)| {
            let reused =
                write::free_name(&themes_dir, stem, &write::bytes(&t.texts(Origin::Settings)))
                    .is_ok_and(|(name, same)| same && &name == stem);
            ThemePlan {
                path: themes_dir.join(format!("{stem}.toml")),
                reused,
                renamed: stem != &t.stem,
            }
        })
        .collect();
    let main = config_dir.join("config.toml");
    let (config, base) = match import.config_text(&stems, Origin::Settings) {
        None => (ConfigPlan::Nothing, None),
        Some(text) => match read_config(&main) {
            Ok(None) => (ConfigPlan::Create { path: main }, None),
            Ok(Some(snapshot)) => match merged(&snapshot.bytes, &text) {
                Ok((_, changes)) => (
                    ConfigPlan::Merge {
                        path: main,
                        changes,
                    },
                    Some(snapshot),
                ),
                Err(reason) => (ConfigPlan::Blocked { path: main, reason }, None),
            },
            Err(reason) => (ConfigPlan::Blocked { path: main, reason }, None),
        },
    };
    Ok(Preview {
        report: import.report.clone(),
        read_from,
        themes,
        config,
        import,
        base,
    })
}

/// [`apply`] 写了什么。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    pub themes: Vec<Placed>,
    /// 新建或改写的配置文件（符号链接时是它指向的文件）。值都已经一样、没有改写时为 None。
    pub config: Option<PathBuf>,
    /// 改写前的备份。
    pub backup: Option<PathBuf>,
}

#[derive(Debug)]
pub enum ApplyError {
    /// 预览之后 `config.toml` 被改过（或者被建出来了）：配置没有写，要重新预览。
    ChangedSincePreview {
        /// 已经新写的主题文件。只在最后一次确认（rename 之前）时发现才会有。
        wrote: Vec<PathBuf>,
    },
    /// `config.toml` 不能合并（[`ConfigPlan::Blocked`]）：什么也没写。
    Blocked(String),
    /// 写的时候失败，`config.toml` 没有被改。
    Failed {
        reason: String,
        /// 已经新写的主题文件（失败在写主题之后时）。
        wrote: Vec<PathBuf>,
    },
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApplyError::ChangedSincePreview { .. } => {
                f.write_str("config.toml changed since the preview; preview again")
            }
            ApplyError::Blocked(reason) | ApplyError::Failed { reason, .. } => f.write_str(reason),
        }
    }
}

/// 按预览写入。顺序：
///
/// 1. 确认 `config.toml` 和预览时一样；
/// 2. 合并，写好同目录的临时文件和备份（都还没替换任何东西），失败就删掉它们、什么也不留；
/// 3. 写主题；
/// 4. rename 之前再确认一次 `config.toml` 没变，再 rename。
///
/// 第 4 步的确认和 rename 之间还有一个很短的窗口（几次系统调用），这期间别的程序写的内容
/// 会被覆盖，备份里也没有。`now` 用来给备份起名。
pub fn apply(preview: &Preview, config_dir: &Path, now: SystemTime) -> Result<Applied, ApplyError> {
    apply_with(preview, config_dir, now, || {})
}

/// [`apply`]，`before_rename` 在最后一次确认之前调用（测试在这里改 `config.toml`）。
fn apply_with(
    preview: &Preview,
    config_dir: &Path,
    now: SystemTime,
    before_rename: impl FnOnce(),
) -> Result<Applied, ApplyError> {
    let main = config_dir.join("config.toml");
    match &preview.config {
        ConfigPlan::Blocked { reason, .. } => return Err(ApplyError::Blocked(reason.clone())),
        ConfigPlan::Create { .. } if fs::symlink_metadata(&main).is_ok() => {
            return Err(ApplyError::ChangedSincePreview { wrote: Vec::new() });
        }
        ConfigPlan::Merge { .. } => unchanged(preview, &main, &[])?,
        _ => {}
    }

    let import = &preview.import;
    let themes_dir = config_dir.join("themes");
    let texts: Vec<[String; 2]> = import
        .themes
        .iter()
        .map(|t| t.texts(Origin::Settings))
        .collect();
    // 主题会用的名字（只读）。写的时候名字被别的文件占了，会和这里不同。
    let planned: Vec<String> = import
        .themes
        .iter()
        .zip(&texts)
        .map(|(t, texts)| {
            write::free_name(&themes_dir, &t.stem, &write::bytes(texts))
                .map_or_else(|_| t.stem.clone(), |(stem, _)| stem)
        })
        .collect();
    let mut pending = match (&preview.config, &preview.base) {
        (ConfigPlan::Merge { .. }, Some(base)) => {
            match import.config_text(&planned, Origin::Settings) {
                Some(text) => prepare(base, &text, config_dir, now, &[])?,
                None => None,
            }
        }
        _ => None,
    };

    let mut applied = Applied {
        themes: Vec::new(),
        config: None,
        backup: None,
    };
    let mut stems = Vec::new();
    if !import.themes.is_empty()
        && let Err(e) = fs::create_dir_all(&themes_dir)
    {
        discard(pending);
        return Err(failed(&themes_dir, e, &applied));
    }
    for (t, texts) in import.themes.iter().zip(&texts) {
        match write::place(&themes_dir, &t.stem, &write::bytes(texts)) {
            Ok((stem, placed)) => {
                stems.push(stem);
                applied.themes.push(placed);
            }
            Err(e) => {
                discard(pending);
                let path = themes_dir.join(format!("{}.toml", t.stem));
                return Err(failed(&path, e, &applied));
            }
        }
    }
    let Some(text) = import.config_text(&stems, Origin::Settings) else {
        return Ok(applied);
    };
    match (&preview.config, &preview.base) {
        (ConfigPlan::Create { .. }, _) => {
            fs::create_dir_all(config_dir).map_err(|e| failed(config_dir, e, &applied))?;
            match write::install_new(&main, text.as_bytes()) {
                Ok(()) => applied.config = Some(main),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(ApplyError::ChangedSincePreview {
                        wrote: wrote(&applied),
                    });
                }
                Err(e) => return Err(failed(&main, e, &applied)),
            }
        }
        (ConfigPlan::Merge { .. }, Some(base)) => {
            // 主题的名字和预览时不同（这期间有别的文件占了名字）：按实际的名字重新合并。
            if stems != planned {
                discard(pending);
                pending = prepare(base, &text, config_dir, now, &wrote(&applied))?;
            }
            // 值都已经一样：不备份，不改写。
            let Some(p) = pending else {
                return Ok(applied);
            };
            before_rename();
            if let Err(e) = unchanged(preview, &main, &wrote(&applied)) {
                discard(Some(p));
                return Err(e);
            }
            if let Err(e) = fs::rename(&p.tmp, &base.target) {
                let target = base.target.clone();
                discard(Some(p));
                return Err(failed(&target, e, &applied));
            }
            applied.config = Some(base.target.clone());
            applied.backup = Some(p.backup);
        }
        _ => {}
    }
    Ok(applied)
}

/// 准备好、还没 rename 的改写。
struct Pending {
    /// 写好新内容的临时文件，和目标在同一个目录。
    tmp: PathBuf,
    backup: PathBuf,
}

/// 合并，写临时文件（权限和原文件相同）和备份。值都已经一样时返回 None。失败时什么也不留。
fn prepare(
    base: &Snapshot,
    text: &str,
    config_dir: &Path,
    now: SystemTime,
    wrote_so_far: &[PathBuf],
) -> Result<Option<Pending>, ApplyError> {
    let fail = |reason: String| ApplyError::Failed {
        reason,
        wrote: wrote_so_far.to_vec(),
    };
    let (doc, _) = merged(&base.bytes, text).map_err(fail)?;
    let doc = line_endings_like(&base.bytes, doc.to_string());
    if doc.as_bytes() == base.bytes {
        return Ok(None);
    }
    let permissions = fs::metadata(&base.target)
        .map_err(|e| fail(format!("cannot read {}: {e}", load::shown(&base.target))))?
        .permissions();
    let tmp = write::temp_beside(&base.target, doc.as_bytes(), Some(&permissions))
        .map_err(|(path, e)| fail(format!("could not write {}: {e}", load::shown(&path))))?;
    match backup(config_dir, &base.bytes, &permissions, now) {
        Ok(backup) => Ok(Some(Pending { tmp, backup })),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(fail(format!(
                "could not back up config.toml in {}: {e}",
                load::shown(config_dir)
            )))
        }
    }
}

/// 放弃准备好的改写：删掉临时文件和备份（备份是这次新建的，配置没改就用不着）。
fn discard(pending: Option<Pending>) {
    if let Some(p) = pending {
        let _ = fs::remove_file(&p.tmp);
        let _ = fs::remove_file(&p.backup);
    }
}

/// `config.toml` 还和预览时一样：同一个文件（跟随链接之后），同样的内容。
fn unchanged(preview: &Preview, main: &Path, wrote_so_far: &[PathBuf]) -> Result<(), ApplyError> {
    let now = read_config(main).map_err(|reason| ApplyError::Failed {
        reason,
        wrote: wrote_so_far.to_vec(),
    })?;
    if now.as_ref() == preview.base.as_ref() {
        Ok(())
    } else {
        Err(ApplyError::ChangedSincePreview {
            wrote: wrote_so_far.to_vec(),
        })
    }
}

fn wrote(applied: &Applied) -> Vec<PathBuf> {
    applied
        .themes
        .iter()
        .filter_map(|p| match p {
            Placed::Wrote(path) => Some(path.clone()),
            Placed::Reused(_) => None,
        })
        .collect()
}

fn failed(path: &Path, err: io::Error, applied: &Applied) -> ApplyError {
    ApplyError::Failed {
        reason: format!("could not write {}: {err}", load::shown(path)),
        wrote: wrote(applied),
    }
}

/// 原文件的换行全是 CRLF 时，新内容也用 CRLF（toml_edit 新加的行是 LF）。
fn line_endings_like(base: &[u8], text: String) -> String {
    let lf = base.iter().filter(|&&b| b == b'\n').count();
    let crlf = base.windows(2).filter(|w| w == b"\r\n").count();
    if lf > 0 && lf == crlf {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text
    }
}

/// 读 `config.toml`：先跟随符号链接找到真正的文件，再读它。不存在时 Ok(None)；断掉的链接、
/// 目录、读不了都是 Err。
fn read_config(path: &Path) -> Result<Option<Snapshot>, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read config.toml: {e}")),
        Ok(_) => {}
    }
    let target = fs::canonicalize(path).map_err(|e| format!("cannot read config.toml: {e}"))?;
    let bytes = input::read_limited(&target).map_err(|e| match e {
        ReadError::NotRegular => "config.toml is not a regular file".to_owned(),
        ReadError::TooLarge => "config.toml is too large".to_owned(),
        ReadError::Io(e) => format!("cannot read config.toml: {e}"),
    })?;
    Ok(Some(Snapshot { target, bytes }))
}

/// 把导入的配置片段合并进用户的 `config.toml`，返回合并后的文档和改动（按片段里的顺序）。
///
/// 先把值填进注释掉的位置（[`commented`]，Kelp 的模板就是全注释的），核对无误才用；剩下的
/// 由 toml_edit 合并：已有的键改值，新键加在节末，新节加在文件末尾。
fn merged(base: &[u8], imported: &str) -> Result<(DocumentMut, Vec<KeyChange>), String> {
    let text = std::str::from_utf8(base).map_err(|_| "config.toml is not UTF-8 text".to_owned())?;
    let original: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| {
        let first = e.to_string();
        let first = first.lines().next().unwrap_or("").trim().to_owned();
        format!("config.toml has a syntax error ({first}); fix it before importing")
    })?;
    let imported: DocumentMut = imported
        .parse()
        .map_err(|e| format!("internal error: the imported settings do not parse: {e}"))?;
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
    merge(doc.as_table_mut(), imported.as_table(), "", &mut changes);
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
fn merge(dst: &mut dyn TableLike, src: &dyn TableLike, prefix: &str, changes: &mut Vec<KeyChange>) {
    for (key, item) in src.iter() {
        let full = if prefix.is_empty() {
            key.to_owned()
        } else {
            format!("{prefix}.{key}")
        };
        match dst.get_mut(key) {
            Some(existing) if existing.is_table_like() && item.is_table_like() => {
                let existing = existing.as_table_like_mut().expect("checked");
                merge(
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

/// 把 `content`（原来的 `config.toml`）存成 `config.backup-<本地时间>.toml`，不覆盖已有的文件。
/// 权限和原文件相同（里面可能有用户不想让别人读的东西）。
fn backup(
    dir: &Path,
    content: &[u8],
    permissions: &fs::Permissions,
    now: SystemTime,
) -> io::Result<PathBuf> {
    let stamp = local_stamp(now);
    for n in 1..=MAX_BACKUPS_PER_SECOND {
        let name = if n == 1 {
            format!("config.backup-{stamp}.toml")
        } else {
            format!("config.backup-{stamp}-{n}.toml")
        };
        let path = dir.join(name);
        // 新建的文件是空的，先设好原文件的权限再写内容。
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => {
                if let Err(err) = file
                    .set_permissions(permissions.clone())
                    .and_then(|()| write::fill(file, content))
                {
                    let _ = fs::remove_file(&path);
                    return Err(err);
                }
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other(format!(
        "config.backup-{stamp}.toml through -{MAX_BACKUPS_PER_SECOND} all exist"
    )))
}

/// `YYYYMMDD-HHMMSS`，本地时间。
fn local_stamp(now: SystemTime) -> String {
    let secs = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let t = secs as libc::time_t;
    // SAFETY: tm 是全零初始化的普通结构体，localtime_r 只写它，两个指针在调用期间都有效。
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return secs.to_string();
    }
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;

    /// 一个临时的家目录，里面放 Ghostty 的配置 `ghostty`；Kelp 的配置目录在它的 `.config/kelp`。
    fn home(ghostty: &str) -> (TempDir, Env, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".config/ghostty");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config"), ghostty).unwrap();
        let env = Env {
            home: Some(tmp.path().into()),
            xdg_config_home: None,
        };
        let kelp = tmp.path().join(".config/kelp");
        (tmp, env, kelp)
    }

    fn ghostty(env: &Env) -> Source {
        detect(env)
            .into_iter()
            .find(|s| s.kind == SourceKind::Ghostty)
            .unwrap()
    }

    /// 配置目录：写好 `config.toml`。
    fn with_config(kelp: &Path, text: &str) {
        fs::create_dir_all(kelp).unwrap();
        fs::write(kelp.join("config.toml"), text).unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn change(key: &str, old: Option<&str>, new: &str) -> KeyChange {
        KeyChange {
            key: key.into(),
            old: old.map(Into::into),
            new: new.into(),
        }
    }

    /// 某个时刻（本地时间的备份名由它算出）。
    fn noon() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_000_000)
    }

    #[test]
    fn detect_lists_otty_and_ghostty_and_what_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let env = Env {
            home: Some(tmp.path().into()),
            xdg_config_home: None,
        };
        let found: Vec<_> = detect(&env).iter().map(|s| (s.kind, s.found())).collect();
        assert_eq!(
            found,
            [(SourceKind::Otty, false), (SourceKind::Ghostty, false)]
        );

        let otty = tmp.path().join(".config/otty/config.toml");
        let ghostty = tmp.path().join(".config/ghostty/config.ghostty");
        let app = tmp.path().join(load::GHOSTTY_APP_SUPPORT).join("config");
        for p in [&otty, &ghostty, &app] {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "").unwrap();
        }
        // 目录不算。
        fs::create_dir(tmp.path().join(".config/ghostty/config")).unwrap();
        let sources = detect(&env);
        assert_eq!(sources[0].files, [otty]);
        let mut ghostty_files = vec![ghostty];
        if cfg!(target_os = "macos") {
            ghostty_files.push(app);
        }
        assert_eq!(sources[1].files, ghostty_files);
        assert_eq!(
            display_path(&sources[0].files[0], &env),
            "~/.config/otty/config.toml"
        );
    }

    #[test]
    fn preview_writes_nothing() {
        let (tmp, env, kelp) = home("font-family = Menlo\n");
        let before = names(&tmp.path().join(".config"));
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        assert_eq!(
            p.config,
            ConfigPlan::Create {
                path: kelp.join("config.toml")
            }
        );
        assert!(p.has_changes());
        assert_eq!(p.read_from, ["~/.config/ghostty/config"]);
        assert_eq!(names(&tmp.path().join(".config")), before);

        with_config(&kelp, "[font]\nfamily = \"Monaco\"\n");
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        assert!(matches!(p.config, ConfigPlan::Merge { .. }));
        assert_eq!(names(&kelp), ["config.toml"]);
    }

    #[test]
    fn create_writes_a_new_config() {
        let (_tmp, env, kelp) = home("font-family = Menlo\n");
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let applied = apply(&p, &kelp, noon()).unwrap();
        assert_eq!(applied.config, Some(kelp.join("config.toml")));
        assert_eq!(applied.backup, None);
        let text = fs::read_to_string(kelp.join("config.toml")).unwrap();
        assert!(text.contains("family = \"Menlo\""), "{text}");
        // 开头的注释说的是设置窗口，不是 `kelp import`。
        assert!(
            text.starts_with(
                "# Imported from Ghostty (~/.config/ghostty/config) in Kelp settings.\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn merge_changes_only_the_imported_keys() {
        let (_tmp, env, kelp) = home("font-family = Menlo\nfont-size = 14\n");
        let original = "\
# My settings
theme = \"Nord\" # dark

[font]
# the font I like
family = \"Monaco\"  # was Menlo once
size = 14

[window]
padding = 4 # tight
";
        with_config(&kelp, original);
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let ConfigPlan::Merge { changes, .. } = &p.config else {
            panic!("{:?}", p.config);
        };
        // size 一样，不算改动。
        assert_eq!(
            changes,
            &[change("font.family", Some("\"Monaco\""), "\"Menlo\"")]
        );
        apply(&p, &kelp, noon()).unwrap();
        assert_eq!(
            fs::read_to_string(kelp.join("config.toml")).unwrap(),
            original.replace("\"Monaco\"", "\"Menlo\"")
        );
    }

    #[test]
    fn new_keys_go_to_the_end_of_their_section_and_new_sections_to_the_end() {
        let (_tmp, env, kelp) =
            home("font-family = Menlo\nfont-size = 15\nbold-is-bright = true\n");
        with_config(
            &kelp,
            "theme = \"Nord\"\n\n[font]\nfamily = \"Monaco\"\n\n[window]\npadding = 4\n",
        );
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let ConfigPlan::Merge { changes, .. } = &p.config else {
            panic!("{:?}", p.config);
        };
        assert_eq!(
            changes,
            &[
                change("font.family", Some("\"Monaco\""), "\"Menlo\""),
                change("font.size", None, "15"),
                change("text.bold_is_bright", None, "true"),
            ]
        );
        apply(&p, &kelp, noon()).unwrap();
        assert_eq!(
            fs::read_to_string(kelp.join("config.toml")).unwrap(),
            "theme = \"Nord\"\n\n[font]\nfamily = \"Menlo\"\nsize = 15\n\n[window]\npadding = 4\n\n[text]\nbold_is_bright = true\n"
        );
    }

    /// 导入片段开头的注释（"Imported from …"）挂在它的第一个表上，新建这个表时不能带进用户的文件。
    #[test]
    fn a_new_first_section_brings_no_comment_along() {
        let (_tmp, env, kelp) = home("font-family = Menlo\n");
        with_config(&kelp, "theme = \"Nord\"\n");
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        apply(&p, &kelp, noon()).unwrap();
        assert_eq!(
            fs::read_to_string(kelp.join("config.toml")).unwrap(),
            "theme = \"Nord\"\n\n[font]\nfamily = \"Menlo\"\n"
        );
    }

    /// Kelp 自己写的模板（kelp-app 的 `config::template()`，那边有测试保证这份拷贝是新的）。
    const TEMPLATE: &str = include_str!("../tests/fixtures/settings/kelp-template.toml");

    /// 模板形状的测试导入的 Ghostty 配置：根级、[font]、[text] 各有值，还有模板里没有的
    /// [colors.terminal]。
    const GHOSTTY_FOR_TEMPLATE: &str = "theme = Nord\nfont-family = Menlo\nfont-size = 15\n\
        bold-is-bright = true\ncursor-color = #ff0000\n";

    /// `from` 在 `text` 里正好出现一次，换成 `to`。
    fn swap(text: &str, from: &str, to: &str) -> String {
        assert_eq!(text.matches(from).count(), 1, "{from:?} in\n{text}");
        text.replacen(from, to, 1)
    }

    /// 导入到模板形状的 `original`，返回改动和结果；结果再照模板的说明把剩下的注释全部解开，
    /// 要能解析（不能重复定义）。
    fn import_into(original: &str) -> (Vec<KeyChange>, String) {
        let (_tmp, env, kelp) = home(GHOSTTY_FOR_TEMPLATE);
        with_config(&kelp, original);
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let ConfigPlan::Merge { changes, .. } = p.config.clone() else {
            panic!("{:?}", p.config);
        };
        apply(&p, &kelp, noon()).unwrap();
        let text = fs::read_to_string(kelp.join("config.toml")).unwrap();
        let uncommented: String = text
            .lines()
            .map(|l| match l.strip_prefix("# ") {
                Some(rest)
                    if (rest.starts_with('[') && rest.ends_with(']') && !rest.contains(' '))
                        || rest
                            .split_once(" = ")
                            .is_some_and(|(k, _)| !k.contains(' ')) =>
                {
                    format!("{rest}\n")
                }
                _ => format!("{l}\n"),
            })
            .collect();
        if let Err(e) = uncommented.parse::<toml::Table>() {
            panic!("{e}\n{uncommented}");
        }
        (changes, text)
    }

    /// 模板最后关于 `[colors.*]` 的说明，以及导入后加在它后面的新节。
    const COLORS_NOTE: &str = "# [colors.terminal] and [colors.ui] override single colors of the theme,\n# with the same keys as a theme file.\n";
    const NEW_COLORS: &str = "\n[colors.terminal]\ncursor = \"#ff0000\"\n";

    #[test]
    fn importing_into_the_commented_template_fills_in_its_lines() {
        let (changes, text) = import_into(TEMPLATE);
        assert_eq!(
            changes,
            [
                change("theme", None, "\"Nord\""),
                change("font.family", None, "\"Menlo\""),
                change("font.size", None, "15"),
                change("text.bold_is_bright", None, "true"),
                change("colors.terminal.cursor", None, "\"#ff0000\""),
            ]
        );
        let mut want = swap(
            TEMPLATE,
            "# theme = { light = \"Kelp Light\", dark = \"Kelp Dark\" }",
            "theme = \"Nord\"",
        );
        want = swap(&want, "# [font]", "[font]");
        want = swap(&want, "# family = \"Menlo\"", "family = \"Menlo\"");
        want = swap(&want, "# size = 13", "size = 15");
        want = swap(&want, "# [text]", "[text]");
        want = swap(&want, "# bold_is_bright = false", "bold_is_bright = true");
        assert!(want.ends_with(COLORS_NOTE));
        assert_eq!(text, want + NEW_COLORS);
    }

    #[test]
    fn importing_into_the_template_with_font_uncommented() {
        let original = swap(TEMPLATE, "# [font]", "[font]");
        let original = swap(&original, "# family = \"Menlo\"", "family = \"Monaco\"");
        let (changes, text) = import_into(&original);
        assert_eq!(
            changes,
            [
                change("theme", None, "\"Nord\""),
                change("font.family", Some("\"Monaco\""), "\"Menlo\""),
                change("font.size", None, "15"),
                change("text.bold_is_bright", None, "true"),
                change("colors.terminal.cursor", None, "\"#ff0000\""),
            ]
        );
        let mut want = swap(
            &original,
            "# theme = { light = \"Kelp Light\", dark = \"Kelp Dark\" }",
            "theme = \"Nord\"",
        );
        want = swap(&want, "family = \"Monaco\"", "family = \"Menlo\"");
        want = swap(&want, "# size = 13", "size = 15");
        want = swap(&want, "# [text]", "[text]");
        want = swap(&want, "# bold_is_bright = false", "bold_is_bright = true");
        assert_eq!(text, want + NEW_COLORS);
    }

    #[test]
    fn importing_into_the_template_with_text_uncommented() {
        let original = swap(TEMPLATE, "# [text]", "[text]");
        let original = swap(
            &original,
            "# minimum_contrast = 1.1",
            "minimum_contrast = 3",
        );
        let (changes, text) = import_into(&original);
        assert_eq!(changes.len(), 5, "{changes:?}");
        let mut want = swap(
            &original,
            "# theme = { light = \"Kelp Light\", dark = \"Kelp Dark\" }",
            "theme = \"Nord\"",
        );
        want = swap(&want, "# [font]", "[font]");
        want = swap(&want, "# family = \"Menlo\"", "family = \"Menlo\"");
        want = swap(&want, "# size = 13", "size = 15");
        want = swap(&want, "# bold_is_bright = false", "bold_is_bright = true");
        assert_eq!(text, want + NEW_COLORS);
    }

    /// 按行看像表头、其实在多行字符串里：填进去的结果和原文档对不上，不用，交给 toml_edit。
    #[test]
    fn a_header_inside_a_string_is_not_trusted() {
        let (_tmp, env, kelp) = home("font-size = 15\n");
        let original = "note = \"\"\"\n[font]\n\"\"\"\n";
        with_config(&kelp, original);
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        apply(&p, &kelp, noon()).unwrap();
        assert_eq!(
            fs::read_to_string(kelp.join("config.toml")).unwrap(),
            format!("{original}\n[font]\nsize = 15\n")
        );
    }

    #[test]
    fn the_same_values_written_differently_are_no_change() {
        let (_tmp, env, kelp) = home("font-family = Menlo\nfont-size = 14\n");
        with_config(&kelp, "[font]\nfamily = 'Menlo'\nsize   =   14\n");
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        assert_eq!(
            p.config,
            ConfigPlan::Merge {
                path: kelp.join("config.toml"),
                changes: vec![]
            }
        );
        assert!(!p.has_changes());
        let applied = apply(&p, &kelp, noon()).unwrap();
        assert_eq!((applied.config, applied.backup), (None, None));
        assert_eq!(names(&kelp), ["config.toml"]);
    }

    #[test]
    fn the_backup_is_the_old_file_byte_for_byte() {
        let (_tmp, env, kelp) = home("font-family = Menlo\n");
        let original = "# odd spacing kept\r\n[font]\r\nfamily = \"Monaco\"\r\n";
        with_config(&kelp, original);
        let stamp = local_stamp(noon());
        assert_eq!(stamp.len(), "YYYYMMDD-HHMMSS".len(), "{stamp}");
        // 同一秒里已经有一份备份：换名，不覆盖。
        let taken = kelp.join(format!("config.backup-{stamp}.toml"));
        fs::write(&taken, "older").unwrap();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let applied = apply(&p, &kelp, noon()).unwrap();
        let backup = kelp.join(format!("config.backup-{stamp}-2.toml"));
        assert_eq!(applied.backup.as_deref(), Some(backup.as_path()));
        assert_eq!(fs::read(&backup).unwrap(), original.as_bytes());
        assert_eq!(fs::read_to_string(&taken).unwrap(), "older");
        // 原文件全是 CRLF：改写后也是。
        assert_eq!(
            fs::read_to_string(kelp.join("config.toml")).unwrap(),
            original.replace("Monaco", "Menlo")
        );
    }

    #[test]
    fn a_config_changed_after_the_preview_is_left_alone() {
        let (_tmp, env, kelp) = home("font-family = Menlo\n");
        with_config(&kelp, "[font]\nfamily = \"Monaco\"\n");
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        fs::write(kelp.join("config.toml"), "[font]\nfamily = \"Courier\"\n").unwrap();
        assert!(matches!(
            apply(&p, &kelp, noon()),
            Err(ApplyError::ChangedSincePreview { wrote }) if wrote.is_empty()
        ));
        assert_eq!(
            fs::read_to_string(kelp.join("config.toml")).unwrap(),
            "[font]\nfamily = \"Courier\"\n"
        );
        assert_eq!(names(&kelp), ["config.toml"]);

        // 预览时没有，之后建出来了。
        let (_tmp, env, kelp) = home("font-family = Menlo\n");
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        with_config(&kelp, "# mine\n");
        assert!(matches!(
            apply(&p, &kelp, noon()),
            Err(ApplyError::ChangedSincePreview { wrote }) if wrote.is_empty()
        ));
        assert_eq!(
            fs::read_to_string(kelp.join("config.toml")).unwrap(),
            "# mine\n"
        );
    }

    #[test]
    fn a_linked_config_is_written_through_the_link() {
        let (tmp, env, kelp) = home("font-family = Menlo\n");
        let dotfiles = tmp.path().join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        fs::create_dir_all(&kelp).unwrap();
        let target = dotfiles.join("kelp.toml");
        fs::write(&target, "[font]\nfamily = \"Monaco\"\n").unwrap();
        symlink(&target, kelp.join("config.toml")).unwrap();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let applied = apply(&p, &kelp, noon()).unwrap();
        assert_eq!(applied.config, Some(fs::canonicalize(&target).unwrap()));
        assert!(
            fs::symlink_metadata(kelp.join("config.toml"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "[font]\nfamily = \"Menlo\"\n"
        );
        // 临时文件写在链接指向的目录，用完不留。
        assert_eq!(names(&dotfiles), ["kelp.toml"]);
    }

    #[test]
    fn permissions_are_kept_and_no_temporary_file_is_left() {
        let (_tmp, env, kelp) = home("font-family = Menlo\n");
        with_config(&kelp, "[font]\nfamily = \"Monaco\"\n");
        let main = kelp.join("config.toml");
        fs::set_permissions(&main, fs::Permissions::from_mode(0o600)).unwrap();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        apply(&p, &kelp, noon()).unwrap();
        assert_eq!(
            fs::metadata(&main).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let stamp = local_stamp(noon());
        assert_eq!(
            names(&kelp),
            [format!("config.backup-{stamp}.toml"), "config.toml".into()]
        );
        // 备份的权限也和原文件相同。
        let backup = kelp.join(format!("config.backup-{stamp}.toml"));
        assert_eq!(
            fs::metadata(backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// 一个链接到 dotfiles 目录的 config.toml，Ghostty 那边有一个主题和字体。返回（家目录，
    /// 环境，配置目录，dotfiles 目录，链接指向的文件）。
    fn linked_with_theme() -> (TempDir, Env, PathBuf, PathBuf, PathBuf) {
        let (tmp, env, kelp) = home("theme = Harbor Night\nfont-family = Menlo\n");
        let themes = tmp.path().join(".config/ghostty/themes");
        fs::create_dir_all(&themes).unwrap();
        fs::write(
            themes.join("Harbor Night"),
            include_str!("../tests/fixtures/ghostty/home/.config/ghostty/themes/Harbor Night"),
        )
        .unwrap();
        let dotfiles = tmp.path().join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        fs::create_dir_all(&kelp).unwrap();
        let target = dotfiles.join("kelp.toml");
        fs::write(&target, "[font]\nfamily = \"Monaco\"\n").unwrap();
        symlink(&target, kelp.join("config.toml")).unwrap();
        (tmp, env, kelp, dotfiles, target)
    }

    /// 目录只读，测完恢复（TempDir 才删得掉）。
    struct ReadOnly(PathBuf);

    impl ReadOnly {
        fn new(dir: &Path) -> ReadOnly {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
            ReadOnly(dir.to_owned())
        }
    }

    impl Drop for ReadOnly {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }

    /// 备份写不了：配置不改写，主题不写，临时文件不留。
    #[test]
    fn a_failed_backup_leaves_everything_alone() {
        let (_tmp, env, kelp, dotfiles, target) = linked_with_theme();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let _ro = ReadOnly::new(&kelp);
        let Err(ApplyError::Failed { reason, wrote }) = apply(&p, &kelp, noon()) else {
            panic!("the backup cannot be written");
        };
        assert!(
            reason.starts_with("could not back up config.toml"),
            "{reason}"
        );
        assert!(wrote.is_empty());
        assert_eq!(names(&dotfiles), ["kelp.toml"]);
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "[font]\nfamily = \"Monaco\"\n"
        );
        assert_eq!(names(&kelp), ["config.toml"]);
    }

    /// 备份的名字用完了：同样什么也不写。
    #[test]
    fn no_backup_name_left_writes_nothing() {
        let (_tmp, env, kelp, dotfiles, _) = linked_with_theme();
        let stamp = local_stamp(noon());
        for n in 1..=MAX_BACKUPS_PER_SECOND {
            let name = if n == 1 {
                format!("config.backup-{stamp}.toml")
            } else {
                format!("config.backup-{stamp}-{n}.toml")
            };
            fs::write(kelp.join(name), "").unwrap();
        }
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        assert!(matches!(
            apply(&p, &kelp, noon()),
            Err(ApplyError::Failed { wrote, .. }) if wrote.is_empty()
        ));
        assert!(!kelp.join("themes").exists());
        assert_eq!(names(&dotfiles), ["kelp.toml"]);
    }

    /// 临时文件写不了：报错说的是临时文件本身。
    #[test]
    fn a_failed_temporary_file_is_named_in_the_error() {
        let (_tmp, env, kelp, dotfiles, _) = linked_with_theme();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let _ro = ReadOnly::new(&dotfiles);
        let Err(ApplyError::Failed { reason, wrote }) = apply(&p, &kelp, noon()) else {
            panic!("the temporary file cannot be written");
        };
        assert!(
            reason.contains(&format!(".kelp.toml.kelp-import-{}-1", std::process::id())),
            "{reason}"
        );
        assert!(wrote.is_empty());
        assert_eq!(names(&kelp), ["config.toml"]);
    }

    /// 上次崩溃留下的同一个进程号的临时文件不挡路，也不被动。
    #[test]
    fn a_leftover_temporary_file_does_not_block() {
        let (_tmp, env, kelp, dotfiles, target) = linked_with_theme();
        let pid = std::process::id();
        let leftovers = [
            format!(".kelp.toml.kelp-import-{pid}"),
            format!(".kelp.toml.kelp-import-{pid}-1"),
        ];
        for name in &leftovers {
            fs::write(dotfiles.join(name), "leftover").unwrap();
        }
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        apply(&p, &kelp, noon()).unwrap();
        assert!(fs::read_to_string(&target).unwrap().contains("Menlo"));
        let mut want: Vec<String> = leftovers.to_vec();
        want.push("kelp.toml".into());
        assert_eq!(names(&dotfiles), want);
    }

    /// 写完主题、rename 之前 config.toml 被改了：不覆盖，报告已经写了的主题，不留备份和临时文件。
    #[test]
    fn a_change_just_before_the_rename_is_not_overwritten() {
        let (_tmp, env, kelp, dotfiles, target) = linked_with_theme();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let result = apply_with(&p, &kelp, noon(), || {
            fs::write(&target, "# saved in the editor\n").unwrap();
        });
        let Err(ApplyError::ChangedSincePreview { wrote }) = result else {
            panic!("{result:?}");
        };
        assert_eq!(wrote, [p.themes[0].path.clone()]);
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "# saved in the editor\n"
        );
        assert_eq!(names(&dotfiles), ["kelp.toml"]);
        assert_eq!(names(&kelp), ["config.toml", "themes"]);
    }

    /// 预览之后链接换成指向另一个内容相同的文件：也算变了。
    #[test]
    fn a_relinked_config_with_the_same_content_counts_as_changed() {
        let (_tmp, env, kelp, dotfiles, target) = linked_with_theme();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let other = dotfiles.join("other.toml");
        fs::copy(&target, &other).unwrap();
        fs::remove_file(kelp.join("config.toml")).unwrap();
        symlink(&other, kelp.join("config.toml")).unwrap();
        assert!(matches!(
            apply(&p, &kelp, noon()),
            Err(ApplyError::ChangedSincePreview { wrote }) if wrote.is_empty()
        ));
        assert!(!kelp.join("themes").exists());
    }

    /// 新建 config.toml 时，预览之后它被建出来了：主题也不写。
    #[test]
    fn a_config_created_after_the_preview_stops_before_the_themes() {
        let (_tmp, env, kelp, _, _) = linked_with_theme();
        fs::remove_file(kelp.join("config.toml")).unwrap();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        assert!(matches!(p.config, ConfigPlan::Create { .. }));
        fs::write(kelp.join("config.toml"), "# mine\n").unwrap();
        assert!(matches!(
            apply(&p, &kelp, noon()),
            Err(ApplyError::ChangedSincePreview { wrote }) if wrote.is_empty()
        ));
        assert_eq!(names(&kelp), ["config.toml"]);
    }

    /// 设置窗口写的主题文件头说的是设置窗口。
    #[test]
    fn themes_say_they_came_from_the_settings_window() {
        let (_tmp, env, kelp, _, _) = linked_with_theme();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let applied = apply(&p, &kelp, noon()).unwrap();
        let text = fs::read_to_string(applied.themes[0].path()).unwrap();
        assert!(
            text.starts_with("# Imported from Ghostty (") && text.contains(") in Kelp settings.\n"),
            "{text}"
        );
    }

    /// 新表排在已有的表后面（不沿用它在导入片段里的位置），子表也一样。
    #[test]
    fn new_tables_and_their_subtables_go_last() {
        let (doc, _) = merged(
            b"[a]\nx = 1\n\n[b]\ny = 2\n",
            "# imported\n[c]\nz = 1\n\n# about d\n[c.d]\nw = 2\n",
        )
        .unwrap();
        assert_eq!(
            doc.to_string(),
            "[a]\nx = 1\n\n[b]\ny = 2\n\n[c]\nz = 1\n\n[c.d]\nw = 2\n"
        );
    }

    #[test]
    fn a_broken_config_blocks_the_import() {
        let (_tmp, env, kelp) = home("font-family = Menlo\n");
        with_config(&kelp, "[font\nfamily = 1\n");
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let ConfigPlan::Blocked { reason, .. } = &p.config else {
            panic!("{:?}", p.config);
        };
        assert!(
            reason.starts_with("config.toml has a syntax error"),
            "{reason}"
        );
        assert!(!p.has_changes());
        assert!(matches!(
            apply(&p, &kelp, noon()),
            Err(ApplyError::Blocked(_))
        ));
        assert_eq!(names(&kelp), ["config.toml"]);

        let (_tmp, env, kelp) = home("font-family = Menlo\n");
        fs::create_dir_all(kelp.join("config.toml")).unwrap();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        assert_eq!(
            p.config,
            ConfigPlan::Blocked {
                path: kelp.join("config.toml"),
                reason: "config.toml is not a regular file".into()
            }
        );
    }

    #[test]
    fn a_renamed_theme_is_what_the_config_refers_to() {
        let (tmp, env, kelp) = home("theme = Harbor Night\n");
        let themes = tmp.path().join(".config/ghostty/themes");
        fs::create_dir_all(&themes).unwrap();
        fs::write(
            themes.join("Harbor Night"),
            include_str!("../tests/fixtures/ghostty/home/.config/ghostty/themes/Harbor Night"),
        )
        .unwrap();
        with_config(&kelp, "# mine\ntheme = \"Nord\"\n");

        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let wanted = p.themes[0].path.clone();
        // 想用的名字被一个内容不同的文件占了。
        fs::create_dir_all(wanted.parent().unwrap()).unwrap();
        fs::write(&wanted, "someone else's\n").unwrap();
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        let plan = &p.themes[0];
        assert!(plan.renamed && !plan.reused, "{plan:?}");
        let stem = plan.path.file_stem().unwrap().to_str().unwrap().to_owned();
        assert!(stem.ends_with("-2"), "{stem}");

        let applied = apply(&p, &kelp, noon()).unwrap();
        assert_eq!(applied.themes, [Placed::Wrote(plan.path.clone())]);
        assert_eq!(
            fs::read_to_string(kelp.join("config.toml")).unwrap(),
            format!("# mine\ntheme = \"{stem}\"\n")
        );

        // 再导入一次：主题直接复用，配置已经一样。
        let p = preview(&ghostty(&env), &env, &kelp).unwrap();
        assert!(p.themes[0].reused);
        assert!(!p.has_changes(), "{:?}", p.config);
    }

    #[test]
    fn an_itermcolors_file_imports_only_a_theme() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/itermcolors/Tidepool.itermcolors");
        let tmp = tempfile::tempdir().unwrap();
        let kelp = tmp.path().join("kelp");
        let p = preview(&itermcolors_source(&fixture), &Env::default(), &kelp).unwrap();
        assert_eq!(p.config, ConfigPlan::Nothing);
        assert_eq!(p.themes.len(), 1);
        let applied = apply(&p, &kelp, noon()).unwrap();
        assert_eq!(applied.config, None);
        assert_eq!(names(&kelp), ["themes"]);
    }
}
