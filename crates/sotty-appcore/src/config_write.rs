//! 把一段 TOML 写进用户的配置文件，只改片段里的键。右键菜单的 "Move Tabs to …"
//! （[`crate::tab_position`]）和设置窗口共用。
//!
//! 改值交给 sotty-import 的 `edit::merge`：键已经有了就只换值，保留注释和格式；模板里注释掉的
//! `# key = …` 就填那一行；都没有就加进那一节，没有这一节就新建。写用 `write::replace`：
//! 临时文件、barrier、rename，配置文件是符号链接时写到它指向的真实文件，链接不动。

use std::path::Path;

use sotty_import::edit::{self, EditError};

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
    set_checked(path, snippet, |_| Ok(()), |_| Ok(()))
}

/// [`set`]，多两步，各自返回 `Err` 时都不写，那句话成为 [`SaveError::Other`]：
/// - 合并完先把全文交给 `check`；
/// - 确认文件这期间没变之后、写之前，把原文交给 `before_write`（备份用）。原文是 `None`：文件
///   原来不存在，刚写出了模板（拒绝时模板留着）。
pub fn set_checked(
    path: &Path,
    snippet: &str,
    check: impl FnOnce(&str) -> Result<(), String>,
    before_write: impl FnOnce(Option<&[u8]>) -> Result<(), String>,
) -> Result<(), SaveError> {
    set_with(path, snippet, check, before_write, || {})
}

/// [`set_checked`]；`before_reread` 在 `check` 之后、再读一次文件之前调用，测试用它模拟用户
/// 这时存了文件。
pub(crate) fn set_with(
    path: &Path,
    snippet: &str,
    check: impl FnOnce(&str) -> Result<(), String>,
    before_write: impl FnOnce(Option<&[u8]>) -> Result<(), String>,
    before_reread: impl FnOnce(),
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
    check(&text).map_err(SaveError::Other)?;
    // 不是原子的，只是把空档缩到一次读文件（加上备份）那么短。
    before_reread();
    let now = edit::read(path).map_err(read_error)?;
    if now.is_none_or(|now| now.bytes != config.bytes) {
        return Err(SaveError::Changed);
    }
    before_write((!created).then_some(&config.bytes[..])).map_err(SaveError::Other)?;
    sotty_import::write::replace(&config.path, text.as_bytes())
        .map_err(|e| SaveError::Other(e.to_string()))
}

/// 按预览时的文件版本精确替换一个节。校验和备份成功、再读仍相同时才写入。
/// 缺失文件先在内存中填模板，最后排他创建；失败不留下半成品配置。
pub fn replace_section_checked(
    path: &Path,
    expected: Option<&edit::Config>,
    section: &str,
    snippet: &str,
    check: impl FnOnce(&str) -> Result<(), String>,
    before_write: impl FnOnce(Option<&[u8]>) -> Result<(), String>,
) -> Result<(), SaveError> {
    if edit::read(path).map_err(read_error)?.as_ref() != expected {
        return Err(SaveError::Changed);
    }
    let template;
    let base = match expected {
        Some(config) => config.bytes.as_slice(),
        None => {
            template = config::template();
            template.as_bytes()
        }
    };
    let text = edit::replace_section(base, section, snippet).map_err(read_error)?;
    check(&text).map_err(SaveError::Other)?;
    if expected.is_some_and(|config| config.bytes == text.as_bytes()) {
        return if edit::read(path).map_err(read_error)?.as_ref() == expected {
            Ok(())
        } else {
            Err(SaveError::Changed)
        };
    }
    // 备份之前和之后都比较真实路径与内容，拒绝备份期间换掉的链接或文件。
    if edit::read(path).map_err(read_error)?.as_ref() != expected {
        return Err(SaveError::Changed);
    }
    before_write(expected.map(|config| config.bytes.as_slice())).map_err(SaveError::Other)?;
    if edit::read(path).map_err(read_error)?.as_ref() != expected {
        return Err(SaveError::Changed);
    }
    // 乐观检查与 rename 之间仍有极短空档，不是跨进程的文件锁。
    match expected {
        Some(config) => sotty_import::write::replace(&config.path, text.as_bytes())
            .map_err(|err| SaveError::Other(err.to_string())),
        None => {
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                std::fs::create_dir_all(parent).map_err(|err| SaveError::Other(err.to_string()))?;
            }
            sotty_import::write::install_new(path, text.as_bytes()).map_err(|err| {
                if err.kind() == std::io::ErrorKind::AlreadyExists {
                    SaveError::Changed
                } else {
                    SaveError::Other(err.to_string())
                }
            })
        }
    }
}

/// 语法错误单独分出来（交给重载报）；别的用 sotty-import 写好的那句话。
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
        let path = tmp.path().join("sotty/config.toml");
        let checked = std::cell::Cell::new(false);
        set_checked(
            &path,
            "[font]\nsize = 15\n",
            |_| Ok(()),
            |old| {
                // 原来没有文件：没有原文可备份。
                assert_eq!(old, None);
                checked.set(true);
                Ok(())
            },
        )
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
        let result = set_checked(
            &path,
            "[font]\nsize = 900\n",
            |text| {
                *seen.borrow_mut() = text.to_owned();
                Err("font.size 900 is outside 4–200".to_owned())
            },
            |_| panic!("asked to back up a rejected change"),
        );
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
        set_checked(
            &path,
            "[font]\nsize = 14\n",
            |_| panic!("checked"),
            |_| panic!("asked to back up"),
        )
        .unwrap();
    }

    /// 文件在检查之后变了：不写，也不让备份（备份的就不是写之前的那份了）。`before_write` 拿到的
    /// 是原文，它拒绝时同样不写。
    #[test]
    fn a_file_changed_after_the_check_is_neither_backed_up_nor_written() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[font]\nsize = 14\n").unwrap();
        let result = set_with(
            &path,
            "[font]\nsize = 15\n",
            |_| Ok(()),
            |_| panic!("asked to back up"),
            || std::fs::write(&path, "[font]\nsize = 16\n").unwrap(),
        );
        assert_eq!(result, Err(SaveError::Changed));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[font]\nsize = 16\n"
        );

        let result = set_checked(
            &path,
            "[font]\nsize = 15\n",
            |_| Ok(()),
            |old| {
                assert_eq!(old, Some(&b"[font]\nsize = 16\n"[..]));
                Err("no room for the backup".to_owned())
            },
        );
        assert_eq!(
            result,
            Err(SaveError::Other("no room for the backup".to_owned()))
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[font]\nsize = 16\n"
        );
    }
}

#[cfg(test)]
mod section_tests {
    use super::*;
    use std::fs;

    const OLD: &str = "[shortcuts]\na = ['Super+A'] # old\nb = ['Super+B']\n[font]\nsize = 14\n";
    const NEW: &str = "[shortcuts]\na = []\nb = ['Super+A']\n";

    #[test]
    fn multiple_overrides_are_checked_backed_up_and_written_together() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, OLD).unwrap();
        let expected = edit::read(&path).unwrap().unwrap();
        replace_section_checked(
            &path,
            Some(&expected),
            "shortcuts",
            NEW,
            |text| {
                assert_eq!(fs::read_to_string(&path).unwrap(), OLD);
                let doc: toml::Table = text.parse().unwrap();
                assert!(doc["shortcuts"]["a"].as_array().unwrap().is_empty());
                assert_eq!(doc["shortcuts"]["b"][0].as_str(), Some("Super+A"));
                Ok(())
            },
            |bytes| {
                assert_eq!(bytes, Some(OLD.as_bytes()));
                assert_eq!(fs::read_to_string(&path).unwrap(), OLD);
                Ok(())
            },
        )
        .unwrap();
        let out = fs::read_to_string(&path).unwrap();
        assert!(out.contains("# old"));
        assert!(out.ends_with("[font]\nsize = 14\n"));
        let expected = edit::read(&path).unwrap().unwrap();
        replace_section_checked(
            &path,
            Some(&expected),
            "shortcuts",
            "[shortcuts]\n",
            |_| Ok(()),
            |_| Ok(()),
        )
        .unwrap();
        let doc: toml::Table = fs::read_to_string(path).unwrap().parse().unwrap();
        assert!(doc["shortcuts"].as_table().unwrap().is_empty());
    }

    #[test]
    fn validation_and_backup_failures_never_write() {
        for exists in [false, true] {
            for reject_check in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("config.toml");
                if exists {
                    fs::write(&path, OLD).unwrap();
                }
                let expected = edit::read(&path).unwrap();
                let result = replace_section_checked(
                    &path,
                    expected.as_ref(),
                    "shortcuts",
                    NEW,
                    |_| {
                        if reject_check {
                            Err("rejected".into())
                        } else {
                            Ok(())
                        }
                    },
                    |_| Err("rejected".into()),
                );
                assert_eq!(result, Err(SaveError::Other("rejected".into())));
                assert_eq!(edit::read(&path).unwrap(), expected);
            }
        }
    }

    #[test]
    fn detects_edits_during_validation_and_backup_and_stale_preview() {
        for phase in 0..3 {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.toml");
            fs::write(&path, OLD).unwrap();
            let expected = edit::read(&path).unwrap();
            if phase == 0 {
                fs::write(&path, "# edited").unwrap();
            }
            let result = replace_section_checked(
                &path,
                expected.as_ref(),
                "shortcuts",
                NEW,
                |_| {
                    if phase == 1 {
                        fs::write(&path, "# edited").unwrap();
                    }
                    Ok(())
                },
                |_| {
                    if phase == 2 {
                        fs::write(&path, "# edited").unwrap();
                    }
                    Ok(())
                },
            );
            assert_eq!(result, Err(SaveError::Changed));
            assert_eq!(fs::read_to_string(path).unwrap(), "# edited");
        }
    }

    #[test]
    fn creates_missing_file_but_never_overwrites_concurrent_creation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.toml");
        replace_section_checked(
            &path,
            None,
            "shortcuts",
            NEW,
            |_| Ok(()),
            |old| {
                assert!(old.is_none());
                assert!(!path.exists());
                Ok(())
            },
        )
        .unwrap();
        let parsed: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(parsed["shortcuts"].as_table().unwrap().len(), 2);
        fs::remove_file(&path).unwrap();
        let result = replace_section_checked(
            &path,
            None,
            "shortcuts",
            NEW,
            |_| Ok(()),
            |_| {
                fs::write(&path, "# concurrent").unwrap();
                Ok(())
            },
        );
        assert_eq!(result, Err(SaveError::Changed));
        assert_eq!(fs::read_to_string(path).unwrap(), "# concurrent");
    }

    #[test]
    fn failed_new_file_write_does_not_create_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/config.toml");
        let result = replace_section_checked(
            &path,
            None,
            "shortcuts",
            NEW,
            |_| Ok(()),
            |_| {
                fs::write(dir.path().join("nested"), "blocks directory").unwrap();
                Ok(())
            },
        );
        assert!(matches!(result, Err(SaveError::Other(_))));
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn preserves_symlink_and_rejects_same_bytes_at_a_new_target() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let a = dir.path().join("a.toml");
        let b = dir.path().join("b.toml");
        fs::write(&a, OLD).unwrap();
        fs::write(&b, OLD).unwrap();
        symlink(&a, &path).unwrap();
        let expected = edit::read(&path).unwrap();
        let result = replace_section_checked(
            &path,
            expected.as_ref(),
            "shortcuts",
            NEW,
            |_| Ok(()),
            |_| {
                fs::remove_file(&path).unwrap();
                symlink(&b, &path).unwrap();
                Ok(())
            },
        );
        assert_eq!(result, Err(SaveError::Changed));
        assert_eq!(fs::read_to_string(&a).unwrap(), OLD);
        assert_eq!(fs::read_to_string(&b).unwrap(), OLD);
        let expected = edit::read(&path).unwrap();
        replace_section_checked(
            &path,
            expected.as_ref(),
            "shortcuts",
            NEW,
            |_| Ok(()),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(fs::read_link(&path).unwrap(), b);
        assert_eq!(fs::read_to_string(&a).unwrap(), OLD);
        assert_ne!(fs::read_to_string(&path).unwrap(), OLD);
    }
}
