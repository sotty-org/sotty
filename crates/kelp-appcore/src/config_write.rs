//! 把一段 TOML 写进用户的配置文件，只改片段里的键。右键菜单的 "Move Tabs to …"
//! （[`crate::tab_position`]）和设置窗口共用。
//!
//! 改值交给 kelp-import 的 `edit::merge`：键已经有了就只换值，保留注释和格式；模板里注释掉的
//! `# key = …` 就填那一行；都没有就加进那一节，没有这一节就新建。写用 `write::replace`：
//! 临时文件、barrier、rename，配置文件是符号链接时写到它指向的真实文件，链接不动。

use std::path::Path;

use kelp_import::edit::{self, EditError};

use crate::config;

#[derive(Debug, PartialEq, Eq)]
pub enum SaveError {
    /// 配置文件有语法错误：不写，由重载报出具体的问题。
    Syntax,
    /// 读完到写之前文件变了（多半是用户在编辑器里存了）：不写，免得盖掉用户的改动。
    Changed,
    /// 别的原因，写成给用户看的话。
    Other(String),
}

/// 把 `snippet`（比如 `"[font]\nsize = 14\n"`）合并进 `path`。文件不存在时先写出模板再填。
/// 值已经是这样时不碰文件。
pub fn set(path: &Path, snippet: &str) -> Result<(), SaveError> {
    set_checked(path, snippet, |_, _| Ok(()))
}

/// [`set`]，写之前先把原文和合并后的全文交给 `check`；它返回 `Err` 时不写，那句话成为
/// [`SaveError::Other`]。原文是 `None`：文件原来不存在，刚写出了模板（拒绝时模板留着）。
pub fn set_checked(
    path: &Path,
    snippet: &str,
    check: impl FnOnce(Option<&[u8]>, &str) -> Result<(), String>,
) -> Result<(), SaveError> {
    set_with(path, snippet, check, || {})
}

/// [`set_checked`]；`before_check` 在合并完、再读一次文件之前调用，测试用它模拟用户这时存了
/// 文件。
pub(crate) fn set_with(
    path: &Path,
    snippet: &str,
    check: impl FnOnce(Option<&[u8]>, &str) -> Result<(), String>,
    before_check: impl FnOnce(),
) -> Result<(), SaveError> {
    let mut created = false;
    let config = match edit::read(path).map_err(read_error)? {
        Some(config) => config,
        None => {
            created = true;
            config::create_template(path).map_err(|e| SaveError::Other(e.to_string()))?;
            edit::read(path)
                .map_err(read_error)?
                .ok_or_else(|| SaveError::Other("the settings file disappeared".to_owned()))?
        }
    };
    let text = edit::merge(&config.bytes, snippet).map_err(read_error)?;
    if text.as_bytes() == config.bytes {
        return Ok(());
    }
    check((!created).then_some(&config.bytes[..]), &text).map_err(SaveError::Other)?;
    // 不是原子的，只是把空档缩到一次读文件那么短。
    before_check();
    let now = edit::read(path).map_err(read_error)?;
    if now.is_none_or(|now| now.bytes != config.bytes) {
        return Err(SaveError::Changed);
    }
    kelp_import::write::replace(&config.path, text.as_bytes())
        .map_err(|e| SaveError::Other(e.to_string()))
}

/// 语法错误单独分出来（交给重载报）；别的用 kelp-import 写好的那句话。
fn read_error(err: EditError) -> SaveError {
    match err {
        EditError::Syntax(_) => SaveError::Syntax,
        err => SaveError::Other(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 没有配置文件：别的节的键也照样填进模板里注释掉的那一行。
    #[test]
    fn a_missing_file_gets_the_template_with_the_line_filled() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("kelp/config.toml");
        let checked = std::cell::Cell::new(false);
        set_checked(&path, "[font]\nsize = 15\n", |old, _| {
            // 原来没有文件：没有原文可备份。
            assert_eq!(old, None);
            checked.set(true);
            Ok(())
        })
        .unwrap();
        assert!(checked.get());
        let want = config::template()
            .replacen("# [font]\n", "[font]\n", 1)
            .replacen("# size = 13\n", "size = 15\n", 1);
        assert_ne!(want, config::template(), "the template lines moved");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
        let loaded = config::load(&path);
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        assert_eq!(loaded.config.font.size, 15.0);
    }

    /// `check` 拿到的是合并后的全文；它拒绝时不写，那句话原样给出来。
    #[test]
    fn a_rejected_change_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let before = "# mine\n[font]\nsize = 14\n";
        std::fs::write(&path, before).unwrap();
        let seen = std::cell::RefCell::new(String::new());
        let result = set_checked(&path, "[font]\nsize = 900\n", |old, text| {
            assert_eq!(old, Some(before.as_bytes()));
            *seen.borrow_mut() = text.to_owned();
            Err("font.size 900 is outside 4–200".to_owned())
        });
        assert_eq!(
            result,
            Err(SaveError::Other(
                "font.size 900 is outside 4–200".to_owned()
            ))
        );
        assert_eq!(*seen.borrow(), "# mine\n[font]\nsize = 900\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    /// 值没变时不问 `check`，也不碰文件。
    #[test]
    fn an_unchanged_value_is_not_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[font]\nsize = 14\n").unwrap();
        set_checked(&path, "[font]\nsize = 14\n", |_, _| panic!("checked")).unwrap();
    }
}
