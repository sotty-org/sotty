//! `sotty import`：把别的终端的配置一次性转成 Sotty 的（`docs/design/sotty-shell.md` §9.3）。
//!
//! - [`otty`]、[`ghostty`]、[`itermcolors`]：纯函数，输入文件内容，输出 [`Import`]（配置片段、主题文件、报告）；
//! - [`write`]：按 [`Import`] 写文件，不覆盖任何已有的文件；
//! - `load`：读来源的文件、跟随 Ghostty 的 config-file，转成 [`Import`]，下面两个共用；
//! - [`cli`]：`sotty import …` 的参数和流程，`sotty` 命令只把参数交过来；
//! - `session`（feature `session`）：设置窗口的 Import 页用，确认后把设置合并进已有的 `config.toml`；
//! - `edit`（feature `session`）：读 `config.toml`、把一段配置合并进去，保留注释和格式。session 和
//!   sotty-appcore 改单个键（`config_write`）时共用。
//!
//! 这个 crate 链接进 `sotty` 命令（hook 每个事件都会启动一次），只依赖 toml 和 libc（`session`
//! 另加 toml_edit，`sotty` 命令不打开），不依赖 sotty-render。自带主题的名单和配置目录的取法因此
//! 在这里各留一份，sotty-appcore 的 `config.rs`、`themes.rs` 有测试保证一致。

pub mod cli;
mod color;
#[cfg(feature = "session")]
mod commented;
mod common;
#[cfg(feature = "session")]
pub mod edit;
pub mod ghostty;
mod input;
pub mod itermcolors;
mod lenient;
mod load;
pub mod otty;
mod plist;
mod report;
#[cfg(feature = "session")]
pub mod session;
mod toml_out;
pub mod write;

use std::ffi::OsStr;
use std::path::PathBuf;

pub use load::Env;
pub use report::{Entry, Kind, Report, is_bidi_control};

/// Sotty 认的字号（pt），和 sotty-appcore 的 `config::MIN_FONT_SIZE..=MAX_FONT_SIZE` 相同。超出的值
/// 不导入：写进 config.toml 会被 Sotty 当成错误，太大的数还会写成超出 i64 的整数，整份读不了。
pub const FONT_SIZE: std::ops::RangeInclusive<f64> = 4.0..=200.0;

/// Sotty 自带的主题（`sotty_render::theme::builtin_themes()` 的名字，顺序相同）。
pub const BUILTIN_THEMES: &[&str] = &[
    "Sotty Dark",
    "Sotty Light",
    "Catppuccin Latte",
    "Catppuccin Frappé",
    "Catppuccin Macchiato",
    "Catppuccin Mocha",
    "Dracula",
    "Everforest Dark",
    "Everforest Light",
    "Gruvbox Dark",
    "Gruvbox Light",
    "Kanagawa Wave",
    "Nord",
    "One Dark",
    "Rosé Pine",
    "Rosé Pine Moon",
    "Rosé Pine Dawn",
    "Solarized Dark",
    "Solarized Light",
];

/// 名字规范化：转小写，空格换成 `-`，常见的带重音的拉丁字母换成不带的。`"Catppuccin Mocha"`
/// 对应 `catppuccin-mocha.toml`，`"Rosé Pine"` 对应 `rose-pine.toml`，写 `"Rose Pine"` 也一样；
/// 自带主题的名字也按这条规则比较。
pub fn normalize(name: &str) -> String {
    name.trim()
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            ' ' => '-',
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            _ => c,
        })
        .collect()
}

/// 名字对得上的自带主题。
pub fn builtin_theme(name: &str) -> Option<&'static str> {
    let key = normalize(name);
    BUILTIN_THEMES.iter().copied().find(|b| normalize(b) == key)
}

/// Sotty 的配置目录：`$XDG_CONFIG_HOME/sotty`，没设（或者不是绝对路径）时 `~/.config/sotty`。
/// 和 sotty-appcore 的 `config::default_path` 取法一样（那边有测试核对）。
pub fn config_dir(xdg_config_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let base = xdg_config_home
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| home.map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("sotty"))
}

/// 一次导入的结果。配置片段要等主题文件的名字定下来（可能因为重名换过）才能生成，所以这里
/// 存的是结构，由 [`Import::config_text`] 按最终的文件名渲染。
#[derive(Clone, Debug, PartialEq)]
pub struct Import {
    /// 要写进 `config.toml` 的设置。只导入一个主题时为 None。
    pub settings: Option<Settings>,
    pub themes: Vec<ThemeFile>,
    pub report: Report,
}

/// 主题引用：自带主题按名字，导入的主题按 [`Import::themes`] 的下标。
#[derive(Clone, Debug, PartialEq)]
pub enum ThemeRef {
    Builtin(&'static str),
    File(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ThemeChoice {
    Fixed(ThemeRef),
    System { light: ThemeRef, dark: ThemeRef },
}

/// 要写进配置的设置。值都已经是 TOML 的写法（字符串带引号）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// 来源，写在生成的文件头里（已经清理过，可以放进注释）。
    pub source: String,
    pub theme: Option<ThemeChoice>,
    /// `[font]` 下的（键，值）。
    pub font: Vec<(&'static str, String)>,
    /// 其他节下的（节，键，值），比如 `("text", "bold_is_bright", "true")`。同一节的按出现的
    /// 顺序写在一起。
    pub other: Vec<(&'static str, &'static str, String)>,
    /// `[colors.terminal]` 下除调色板以外的（键，值）。
    pub terminal: Vec<(&'static str, String)>,
    /// `[colors.terminal] palette` 的（下标，值）。
    pub palette: Vec<(u8, String)>,
}

/// 转好的主题文件。`stem` 是想用的文件名（不带 `.toml`），写的时候可能因为重名换成别的。
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeFile {
    pub stem: String,
    /// 来源，写在文件头里，比如 `Otty (nord.ottytheme)`（已经清理过，可以放进注释）。
    pub source: String,
    /// 文件头之后的内容。
    pub body: String,
}

impl ThemeFile {
    /// 文件的全部内容。文件头说明从哪里导入、在哪里导入的。
    pub fn text(&self, origin: Origin) -> String {
        let by = match origin {
            Origin::Command => "by `sotty import`",
            Origin::Settings => "in Sotty settings",
        };
        format!("# Imported from {} {by}.\n\n{}", self.source, self.body)
    }

    /// 写的时候用的内容：先是 `origin` 的，再是另一种。已有的文件和哪一种相同都算同一个主题
    /// （先用 `sotty import`、再在设置窗口里导入同一个主题时，不另写一份）。
    pub(crate) fn texts(&self, origin: Origin) -> [String; 2] {
        let other = match origin {
            Origin::Command => Origin::Settings,
            Origin::Settings => Origin::Command,
        };
        [self.text(origin), self.text(other)]
    }
}

/// 谁在导入，决定配置片段开头的注释怎么写。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// `sotty import`：报告打印在终端里。
    Command,
    /// 设置窗口：报告在窗口里。
    Settings,
}

impl Import {
    /// 按主题文件最终的名字（和 `themes` 一一对应）生成配置片段。只导入主题时为 None。
    pub fn config_text(&self, stems: &[String], origin: Origin) -> Option<String> {
        let s = self.settings.as_ref()?;
        let name = |r: &ThemeRef| match r {
            ThemeRef::Builtin(name) => (*name).to_owned(),
            ThemeRef::File(i) => stems.get(*i).cloned().unwrap_or_default(),
        };
        let mut out = match origin {
            Origin::Command => format!(
                "# Imported from {} by `sotty import`. Check the report printed with it for settings\n# that were changed or left out.\n",
                s.source
            ),
            Origin::Settings => format!("# Imported from {} in Sotty settings.\n", s.source),
        };
        match &s.theme {
            Some(ThemeChoice::Fixed(r)) => {
                out += &format!("theme = {}\n", toml_out::string(&name(r)));
            }
            Some(ThemeChoice::System { light, dark }) => {
                out += &format!(
                    "theme = {{ light = {}, dark = {} }}\n",
                    toml_out::string(&name(light)),
                    toml_out::string(&name(dark))
                );
            }
            None => {}
        }
        if !s.font.is_empty() {
            out += "\n[font]\n";
            for (k, v) in &s.font {
                out += &format!("{k} = {v}\n");
            }
        }
        let mut sections: Vec<&str> = Vec::new();
        for (sec, _, _) in &s.other {
            if !sections.contains(sec) {
                sections.push(sec);
            }
        }
        for sec in sections {
            out += &format!("\n[{sec}]\n");
            for (_, k, v) in s.other.iter().filter(|(s, _, _)| *s == sec) {
                out += &format!("{k} = {v}\n");
            }
        }
        if !s.terminal.is_empty() || !s.palette.is_empty() {
            out += "\n[colors.terminal]\n";
            for (k, v) in &s.terminal {
                out += &format!("{k} = {v}\n");
            }
            if !s.palette.is_empty() {
                let items: Vec<String> = s
                    .palette
                    .iter()
                    .map(|(i, v)| format!("{i} = {v}"))
                    .collect();
                out += &format!("palette = {{ {} }}\n", items.join(", "));
            }
        }
        Some(out)
    }

    /// 想用的文件名（没有重名时）。
    pub fn wanted_stems(&self) -> Vec<String> {
        self.themes.iter().map(|t| t.stem.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_normalized() {
        assert_eq!(normalize("Catppuccin Mocha"), "catppuccin-mocha");
        assert_eq!(normalize(" Nord "), "nord");
        assert_eq!(normalize("Rosé Pine Dawn"), "rose-pine-dawn");
        assert_eq!(normalize("Catppuccin Frappé"), "catppuccin-frappe");
        assert_eq!(builtin_theme("rose pine"), Some("Rosé Pine"));
        assert_eq!(builtin_theme("Solarized"), None);
    }

    #[test]
    fn config_dir_follows_xdg_only_when_absolute() {
        let os = |s: &str| Some(OsStr::new(s).to_owned());
        let dir = |x: Option<std::ffi::OsString>, h: Option<std::ffi::OsString>| {
            config_dir(x.as_deref(), h.as_deref())
        };
        assert_eq!(dir(os("/x"), os("/h")), Some(PathBuf::from("/x/sotty")));
        assert_eq!(
            dir(os("rel"), os("/h")),
            Some(PathBuf::from("/h/.config/sotty"))
        );
        assert_eq!(dir(None, None), None);
    }
}
