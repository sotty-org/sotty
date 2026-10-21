//! 右键菜单的 "Move tabs to …"：把 `[window] tab_position` 写进用户的配置文件，只改这一个键。
//!
//! 改值交给 kelp-import 的 `edit::merge`：键已经有了就只换值，保留注释和格式；模板里注释掉的
//! `# tab_position = …` 就填那一行；都没有就加进 `[window]`，没有这一节就新建。写用
//! `write::replace`：临时文件、barrier、rename，配置文件是符号链接时写到它指向的真实文件，
//! 链接不动。

use std::path::Path;

use kelp_import::edit::{self, EditError};

use crate::chrome::TabPlacement;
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

/// 把 tab 栏的位置写进 `path`。文件不存在时先写出模板再填。
pub fn save(path: &Path, placement: TabPlacement) -> Result<(), SaveError> {
    save_with(path, placement, || {})
}

/// [`save`]；`before_check` 在合并完、再读一次文件之前调用，测试用它模拟用户这时存了文件。
fn save_with(
    path: &Path,
    placement: TabPlacement,
    before_check: impl FnOnce(),
) -> Result<(), SaveError> {
    let config = match edit::read(path).map_err(read_error)? {
        Some(config) => config,
        None => {
            config::create_template(path).map_err(|e| SaveError::Other(e.to_string()))?;
            edit::read(path)
                .map_err(read_error)?
                .ok_or_else(|| SaveError::Other("the settings file disappeared".to_owned()))?
        }
    };
    let snippet = format!(
        "[window]\ntab_position = \"{}\"\n",
        config::tab_position_name(placement)
    );
    let text = edit::merge(&config.bytes, &snippet).map_err(read_error)?;
    if text.as_bytes() == config.bytes {
        return Ok(());
    }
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

    fn placement_in(path: &Path) -> TabPlacement {
        let loaded = config::load(path);
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        loaded.config.window.tab_position
    }

    /// 没有配置文件：写出模板，填模板里注释掉的那一行，表头一起解开，别的注释都不动。
    #[test]
    fn a_missing_file_gets_the_template_with_the_line_filled() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("kelp/config.toml");
        save(&path, TabPlacement::Left).unwrap();
        let want = config::template()
            .replacen("# [window]\n", "[window]\n", 1)
            .replacen("# tab_position = \"top\"\n", "tab_position = \"left\"\n", 1);
        assert_ne!(want, config::template(), "the template lines moved");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
        assert_eq!(placement_in(&path), TabPlacement::Left);
        // 已经填过的行再改：换值，不再加一行。
        save(&path, TabPlacement::Right).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            want.replace("tab_position = \"left\"", "tab_position = \"right\"")
        );
    }

    /// 已有的键只换值：注释、行尾注释、别的键和空行都保留。
    #[test]
    fn an_existing_key_keeps_its_comments() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let before = "# my settings\ntheme = \"Nord\"\n\n[window]\n# tabs\ntab_position = \"top\"   # where tabs go\nsidebar_width = 180\n";
        std::fs::write(&path, before).unwrap();
        save(&path, TabPlacement::Right).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before.replace("\"top\"", "\"right\"")
        );
        assert_eq!(placement_in(&path), TabPlacement::Right);
    }

    /// 换值时只动那个值：BOM 留着，CRLF 和 LF 混用时每行的换行不变，最后一行没有换行的还是
    /// 没有。
    #[test]
    fn changing_the_value_keeps_every_other_byte() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        for text in [
            "\u{feff}# mine\n[window]\ntab_position = \"top\"\n",
            "# mine\r\n[window]\ntab_position = \"top\"\r\nsidebar_width = 200\n",
            "[window]\ntab_position = \"top\"",
            "[window]\nsidebar_width = 200\ntab_position = \"top\" # here",
        ] {
            std::fs::write(&path, text).unwrap();
            save(&path, TabPlacement::Right).unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                text.replace("\"top\"", "\"right\""),
                "{text:?}"
            );
        }
    }

    /// 没有 `[window]`：新建这一节，原来的内容不动。
    #[test]
    fn a_missing_section_is_added() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let before = "# mine\ntheme = \"Nord\"\n\n[font]\nsize = 14\n";
        std::fs::write(&path, before).unwrap();
        save(&path, TabPlacement::Left).unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.starts_with(before), "{after}");
        assert_eq!(placement_in(&path), TabPlacement::Left);
    }

    /// 配置文件是符号链接（dotfiles 仓库）：写到链接指向的文件，链接还是链接。
    #[test]
    fn a_symlinked_config_is_written_through() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("dotfiles/kelp.toml");
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        std::fs::write(&real, "[window]\ntab_position = \"top\"\n").unwrap();
        let path = tmp.path().join("config/config.toml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&real, &path).unwrap();
        save(&path, TabPlacement::Left).unwrap();
        assert!(path.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(
            std::fs::read_to_string(&real).unwrap(),
            "[window]\ntab_position = \"left\"\n"
        );
    }

    /// 有语法错误：不写，文件原样。
    #[test]
    fn a_syntax_error_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let before = "[window\ntab_position = \"top\"\n";
        std::fs::write(&path, before).unwrap();
        assert_eq!(save(&path, TabPlacement::Left), Err(SaveError::Syntax));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    /// 合并完、写之前用户在编辑器里存了文件：不写，用户的内容留着。
    #[test]
    fn a_file_saved_meanwhile_is_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[window]\ntab_position = \"top\"\n").unwrap();
        let theirs = "[window]\ntab_position = \"top\"\nsidebar_width = 300\n";
        let result = save_with(&path, TabPlacement::Left, || {
            std::fs::write(&path, theirs).unwrap();
        });
        assert_eq!(result, Err(SaveError::Changed));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), theirs);
    }

    /// 值已经是这个：不写（不碰文件，也就不触发文件监视）。toml_edit 印出来和原文不一样的文件
    /// （带 BOM、CRLF 和 LF 混用、最后一行没有换行）也一样。
    #[test]
    fn the_same_value_is_not_rewritten() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        for text in [
            "[window]\ntab_position = \"left\"\n",
            "\u{feff}[window]\ntab_position = \"left\"\n",
            "# mine\r\n[window]\ntab_position = \"left\"\r\n",
            "[window]\ntab_position = \"left\"",
        ] {
            std::fs::write(&path, text).unwrap();
            let called = std::cell::Cell::new(false);
            save_with(&path, TabPlacement::Left, || called.set(true)).unwrap();
            assert!(!called.get(), "went on to write {text:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }
}
