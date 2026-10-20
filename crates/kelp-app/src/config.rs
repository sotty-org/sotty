//! 用户配置：`$XDG_CONFIG_HOME/kelp/config.toml`（没设时 `~/.config/kelp/config.toml`）。
//! 没有这个文件时全用默认值。键和取值见 `docs/design/kelp-shell.md` §9.1。
//!
//! 读不出来、不是合法的 TOML 时**不崩溃**：启动时用默认值，重载时保留旧配置（[`reload`]），
//! 把问题交给调用方显示（日志和窗口上的原生提示）。单项的值类型不对或者超出范围时，只把
//! 那一项换成默认值，其他项照常生效。
//!
//! 热重载时 app 再读一次，比较新旧 [`Config`]，只重建变了的部分（字体变了重建字形缓存，
//! 主题变了换调色板）。所以这里只做"文件 → 值"，不碰窗口和渲染器，值本身可比较。

use std::path::{Path, PathBuf};

use crate::chrome::{self, TabPlacement};

/// 配置文件大于这个就不读：正常的配置只有几百字节。
const MAX_BYTES: u64 = 1 << 20;

pub const MIN_FONT_SIZE: f32 = 4.0;
pub const MAX_FONT_SIZE: f32 = 200.0;
/// 行高倍数的范围：再小字形会叠在一起，再大就不像终端了。
const MIN_CELL_HEIGHT: f32 = 0.8;
const MAX_CELL_HEIGHT: f32 = 2.0;
/// WCAG 对比度的取值范围：1 是关闭，21 是黑白。
const MIN_CONTRAST: f32 = 1.0;
const MAX_CONTRAST: f32 = 21.0;
/// 回退字体最多这么多个，字体名最多这么多个字符：再多不是正常配置，只会拖慢字体查找。
const MAX_FALLBACK: usize = 16;
const MAX_NAME_CHARS: usize = 256;
/// 最多报告这么多条问题（一份乱写的文件能有上万个不认识的键），多的合成一条。
pub const MAX_PROBLEMS: usize = 16;
/// 问题里引用的键名最多保留这么多个字符。
const MAX_KEY_CHARS: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub font: Font,
    pub theme: ThemeSpec,
    /// `[colors]` 原样留着，由 kelp-render 的 `ThemeOverrides::from_table` 解析和检查。
    pub colors: toml::Table,
    pub text: Text,
    pub window: WindowConfig,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub family: String,
    /// pt。
    pub size: f32,
    /// 主字体没有某个字时，按顺序先试这些字体，再交给系统的回退。
    pub fallback: Vec<String>,
    /// 行高，乘在字体自然行高上的倍数。
    pub cell_height: f32,
}

/// 用哪个主题。名字或者绝对路径，怎么找见 kelp-shell.md §8.2。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThemeSpec {
    /// 固定一个主题，不跟系统外观。
    Fixed(String),
    /// 跟随系统的浅色、深色。
    System { light: String, dark: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    /// 命名色和背景之间最低的 WCAG 对比度，1 为关闭。
    pub minimum_contrast: f32,
    /// 粗体的 0–7 号色换成 8–15 号。
    pub bold_is_bright: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowConfig {
    pub tab_position: TabPlacement,
    /// 竖排时侧栏的宽度，pt。
    pub sidebar_width: f32,
}

pub const DEFAULT_LIGHT_THEME: &str = "Kelp Light";
pub const DEFAULT_DARK_THEME: &str = "Kelp Dark";

impl Default for Config {
    fn default() -> Self {
        Config {
            font: Font {
                family: "Menlo".to_owned(),
                size: 13.0,
                fallback: Vec::new(),
                cell_height: 1.0,
            },
            theme: ThemeSpec::System {
                light: DEFAULT_LIGHT_THEME.to_owned(),
                dark: DEFAULT_DARK_THEME.to_owned(),
            },
            colors: toml::Table::new(),
            text: Text {
                minimum_contrast: 1.1,
                bold_is_bright: false,
            },
            window: WindowConfig {
                tab_position: TabPlacement::Top,
                sidebar_width: chrome::DEFAULT_SIDEBAR,
            },
        }
    }
}

/// 认识的键，用来提示拼错的键（不认识的键不算错，只提示）。第二项是这一节下面的键；
/// `theme` 是顶层的值，写成表时下面只能有 light、dark。`[colors]` 只查到第二层，再往下
/// 由 kelp-render 检查。
const KNOWN: &[(&str, &[&str])] = &[
    ("font", &["family", "size", "fallback", "cell_height"]),
    ("theme", &["light", "dark"]),
    ("colors", &["terminal", "ui"]),
    ("text", &["minimum_contrast", "bold_is_bright"]),
    ("window", &["tab_position", "sidebar_width"]),
];

/// 读配置的结果：用来启动的配置，加上要告诉用户的问题（空表示一切正常）。
#[derive(Debug, PartialEq)]
pub struct Loaded {
    pub config: Config,
    pub problems: Vec<String>,
}

/// `$XDG_CONFIG_HOME/kelp/config.toml`，没设（或者不是绝对路径）时 `~/.config/kelp/config.toml`。
pub fn default_path() -> Option<PathBuf> {
    path_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

/// XDG 规范：XDG_CONFIG_HOME 是相对路径时要忽略。
fn path_from(
    xdg_config_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let base = xdg_config_home
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| home.map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("kelp/config.toml"))
}

/// 读 `path`。文件不存在不算问题。整份不可用时用默认值。
pub fn load(path: &Path) -> Loaded {
    read(path).unwrap_or_else(|problems| Loaded {
        config: Config::default(),
        problems,
    })
}

/// 热重载用：整份不可用（读不出来、语法错）时返回 `Err`，调用方保留旧配置，只显示问题。
/// 文件被删了不算错，回到默认值：用户删配置就是想要默认值。
#[cfg_attr(not(test), expect(dead_code, reason = "热重载接入后调用"))]
pub fn reload(path: &Path) -> Result<Loaded, Vec<String>> {
    read(path)
}

fn read(path: &Path) -> Result<Loaded, Vec<String>> {
    let prefix = |problem: String| format!("{}: {problem}", path.display());
    let text = match read_capped(path) {
        Ok(Some(text)) => text,
        Ok(None) => {
            return Ok(Loaded {
                config: Config::default(),
                problems: Vec::new(),
            });
        }
        Err(err) => return Err(vec![prefix(err.to_string())]),
    };
    let mut loaded = parse_text(&text)
        .map_err(|problems| problems.into_iter().map(prefix).collect::<Vec<_>>())?;
    loaded.problems = loaded.problems.into_iter().map(prefix).collect();
    Ok(loaded)
}

/// 文件不存在时是 `Ok(None)`。符号链接照常跟随（dotfiles 管理工具常这样放配置），但打开时
/// 带 `O_NONBLOCK`、再对 fd 做 fstat：路径是 FIFO 时 open 不会卡住启动，不是普通文件就不读。
fn read_capped(path: &Path) -> std::io::Result<Option<String>> {
    use std::io::Read;
    let Some(file) = open_regular(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(std::io::Error::other("file is larger than 1 MiB"));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| std::io::Error::other("file is not valid UTF-8"))
}

/// 打开一个普通文件来读。`O_NONBLOCK` 只是为了 open 本身不被 FIFO 卡住；确认是普通文件
/// 以后清掉它，之后按普通的阻塞读来。`O_NOCTTY`：路径万一是终端设备，open 也不会让它成为
/// Kelp 的控制终端（随后会因为不是普通文件被拒）。
fn open_regular(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let fd = file.as_raw_fd();
    // SAFETY: fd 属于活着的 file。
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Some(file))
}

/// 解析配置文本。语法错误时整份用默认值；单项的值不合理时只换掉那一项。
#[cfg(test)]
pub fn parse(text: &str) -> Loaded {
    parse_text(text).unwrap_or_else(|problems| Loaded {
        config: Config::default(),
        problems,
    })
}

fn parse_text(text: &str) -> Result<Loaded, Vec<String>> {
    let table: toml::Table =
        toml::from_str(text).map_err(|err| vec![format!("{}; using defaults", err.message())])?;
    let mut problems = unknown_keys(&table);
    let mut config = Config::default();
    let p = &mut problems;

    let font = Section::new(&table, "font", p);
    if let Some(family) = font.string("family", p) {
        if family.trim().is_empty() {
            p.push("font.family is empty; using the default".to_owned());
        } else {
            config.font.family = family;
        }
    }
    if let Some(size) = font.number("size", p) {
        if (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&size) {
            config.font.size = size;
        } else {
            p.push(format!(
                "font.size {size} is outside {MIN_FONT_SIZE}–{MAX_FONT_SIZE}; using the default"
            ));
        }
    }
    if let Some(fallback) = font.strings("fallback", p) {
        config.font.fallback = fallback_names(fallback, p);
    }
    if let Some(height) = font.number("cell_height", p) {
        if (MIN_CELL_HEIGHT..=MAX_CELL_HEIGHT).contains(&height) {
            config.font.cell_height = height;
        } else {
            p.push(format!(
                "font.cell_height {height} is outside {MIN_CELL_HEIGHT}–{MAX_CELL_HEIGHT}; using the default"
            ));
        }
    }

    if let Some(theme) = theme_spec(table.get("theme"), p) {
        config.theme = theme;
    }

    match table.get("colors") {
        None => {}
        Some(toml::Value::Table(colors)) => config.colors = colors.clone(),
        Some(_) => p.push("colors should be a table; ignoring it".to_owned()),
    }

    let text = Section::new(&table, "text", p);
    if let Some(contrast) = text.number("minimum_contrast", p) {
        if (MIN_CONTRAST..=MAX_CONTRAST).contains(&contrast) {
            config.text.minimum_contrast = contrast;
        } else {
            p.push(format!(
                "text.minimum_contrast {contrast} is outside {MIN_CONTRAST}–{MAX_CONTRAST}; using the default"
            ));
        }
    }
    if let Some(bright) = text.boolean("bold_is_bright", p) {
        config.text.bold_is_bright = bright;
    }

    let window = Section::new(&table, "window", p);
    if let Some(position) = window.string("tab_position", p) {
        match position.as_str() {
            "top" => config.window.tab_position = TabPlacement::Top,
            "left" => config.window.tab_position = TabPlacement::Left,
            "right" => config.window.tab_position = TabPlacement::Right,
            _ => p.push(format!(
                "window.tab_position should be top, left or right, not `{}`; using the default",
                key_name(&position)
            )),
        }
    }
    if let Some(width) = window.number("sidebar_width", p) {
        if !width.is_finite() {
            p.push("window.sidebar_width is not a number; using the default".to_owned());
        } else if !(chrome::MIN_SIDEBAR..=chrome::MAX_SIDEBAR).contains(&width) {
            let clamped = width.clamp(chrome::MIN_SIDEBAR, chrome::MAX_SIDEBAR);
            p.push(format!(
                "window.sidebar_width {width} is outside {}–{}; using {clamped}",
                chrome::MIN_SIDEBAR,
                chrome::MAX_SIDEBAR
            ));
            config.window.sidebar_width = clamped;
        } else {
            config.window.sidebar_width = width;
        }
    }

    cap(&mut problems);
    Ok(Loaded { config, problems })
}

/// 去掉空名字、过长的名字，最多留 [`MAX_FALLBACK`] 个。
fn fallback_names(fallback: Vec<String>, problems: &mut Vec<String>) -> Vec<String> {
    let mut names: Vec<String> = fallback
        .into_iter()
        .filter(|name| !name.trim().is_empty())
        .collect();
    let before = names.len();
    names.retain(|name| name.chars().count() <= MAX_NAME_CHARS);
    if names.len() < before {
        problems.push(format!(
            "{} font.fallback names are longer than {MAX_NAME_CHARS} characters and are ignored",
            before - names.len()
        ));
    }
    if names.len() > MAX_FALLBACK {
        problems.push(format!(
            "font.fallback lists {} fonts; only the first {MAX_FALLBACK} are used",
            names.len()
        ));
        names.truncate(MAX_FALLBACK);
    }
    names
}

/// `theme = "名字"` 或 `theme = { light = "…", dark = "…" }`。表里只写一边时，另一边用默认值。
fn theme_spec(value: Option<&toml::Value>, problems: &mut Vec<String>) -> Option<ThemeSpec> {
    let name = |value: &toml::Value, key: &str, problems: &mut Vec<String>| match value {
        toml::Value::String(s) if !s.trim().is_empty() && s.chars().count() <= MAX_NAME_CHARS => {
            Some(s.clone())
        }
        toml::Value::String(s) if s.trim().is_empty() => {
            problems.push(format!("{key} is empty; using the default"));
            None
        }
        toml::Value::String(_) => {
            problems.push(format!(
                "{key} is longer than {MAX_NAME_CHARS} characters; using the default"
            ));
            None
        }
        _ => {
            problems.push(format!("{key} should be a string; using the default"));
            None
        }
    };
    match value? {
        toml::Value::Table(sides) => {
            let side = |key: &str, default: &str, problems: &mut Vec<String>| {
                sides
                    .get(key)
                    .and_then(|v| name(v, &format!("theme.{key}"), problems))
                    .unwrap_or_else(|| default.to_owned())
            };
            Some(ThemeSpec::System {
                light: side("light", DEFAULT_LIGHT_THEME, problems),
                dark: side("dark", DEFAULT_DARK_THEME, problems),
            })
        }
        value => name(value, "theme", problems).map(ThemeSpec::Fixed),
    }
}

/// 配置里的一节。不存在或者不是表时当作空的，所有项用默认值。取值时类型不对的项记一条问题，
/// 返回 None，调用方保留默认值。
struct Section<'a> {
    name: &'static str,
    table: Option<&'a toml::Table>,
}

impl<'a> Section<'a> {
    fn new(root: &'a toml::Table, name: &'static str, problems: &mut Vec<String>) -> Self {
        let table = match root.get(name) {
            None => None,
            Some(toml::Value::Table(table)) => Some(table),
            Some(_) => {
                problems.push(format!("{name} should be a table; using defaults for it"));
                None
            }
        };
        Section { name, table }
    }

    fn get(&self, key: &str) -> Option<&'a toml::Value> {
        self.table?.get(key)
    }

    fn wrong_type(&self, key: &str, what: &str, problems: &mut Vec<String>) {
        problems.push(format!(
            "{}.{key} should be {what}; using the default",
            self.name
        ));
    }

    fn string(&self, key: &str, problems: &mut Vec<String>) -> Option<String> {
        match self.get(key)? {
            toml::Value::String(s) if s.chars().count() > MAX_NAME_CHARS => {
                problems.push(format!(
                    "{}.{key} is longer than {MAX_NAME_CHARS} characters; using the default",
                    self.name
                ));
                None
            }
            toml::Value::String(s) => Some(s.clone()),
            _ => {
                self.wrong_type(key, "a string", problems);
                None
            }
        }
    }

    /// 整数和浮点数都收。
    fn number(&self, key: &str, problems: &mut Vec<String>) -> Option<f32> {
        match self.get(key)? {
            toml::Value::Integer(n) => Some(*n as f32),
            toml::Value::Float(n) => Some(*n as f32),
            _ => {
                self.wrong_type(key, "a number", problems);
                None
            }
        }
    }

    fn boolean(&self, key: &str, problems: &mut Vec<String>) -> Option<bool> {
        match self.get(key)? {
            toml::Value::Boolean(b) => Some(*b),
            _ => {
                self.wrong_type(key, "true or false", problems);
                None
            }
        }
    }

    fn strings(&self, key: &str, problems: &mut Vec<String>) -> Option<Vec<String>> {
        let list = match self.get(key)? {
            toml::Value::Array(list) => list
                .iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>(),
            _ => None,
        };
        if list.is_none() {
            self.wrong_type(key, "a list of strings", problems);
        }
        list
    }
}

/// 最多留 [`MAX_PROBLEMS`] 条，多的合成最后一条。
fn cap(problems: &mut Vec<String>) {
    if problems.len() > MAX_PROBLEMS {
        let more = problems.len() - (MAX_PROBLEMS - 1);
        problems.truncate(MAX_PROBLEMS - 1);
        problems.push(format!("and {more} more problems"));
    }
}

/// 问题里引用的键名：截短，免得一个巨长的键撑大每一条消息。
fn key_name(key: &str) -> String {
    if key.chars().count() > MAX_KEY_CHARS {
        format!("{}…", key.chars().take(MAX_KEY_CHARS).collect::<String>())
    } else {
        key.to_owned()
    }
}

fn unknown_keys(table: &toml::Table) -> Vec<String> {
    let mut problems = Vec::new();
    for (key, value) in table {
        let Some((_, fields)) = KNOWN.iter().find(|(name, _)| name == key) else {
            problems.push(format!("unknown key `{}` is ignored", key_name(key)));
            continue;
        };
        if let toml::Value::Table(section) = value {
            for field in section.keys() {
                if !fields.contains(&field.as_str()) {
                    problems.push(format!(
                        "unknown key `{key}.{}` is ignored",
                        key_name(field)
                    ));
                }
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_means_defaults_and_no_problems() {
        let tmp = tempfile::tempdir().unwrap();
        let loaded = load(&tmp.path().join("config.toml"));
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.problems.is_empty());
    }

    #[test]
    fn font_settings_are_read() {
        let loaded = parse(
            r#"
            [font]
            family = "JetBrainsMono Nerd Font"
            size = 14.5
            fallback = ["Symbols Nerd Font Mono", "", "PingFang SC"]
            "#,
        );
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        let font = loaded.config.font;
        assert_eq!(font.family, "JetBrainsMono Nerd Font");
        assert_eq!(font.size, 14.5);
        assert_eq!(font.fallback, ["Symbols Nerd Font Mono", "PingFang SC"]);
        // 只写一部分，其余用默认值。
        let partial = parse("[font]\nsize = 15\n");
        assert_eq!(partial.config.font.size, 15.0);
        assert_eq!(partial.config.font.family, "Menlo");
        assert!(partial.problems.is_empty());
        assert_eq!(parse("").config, Config::default());
    }

    #[test]
    fn syntax_errors_fall_back_to_defaults_with_a_message() {
        let loaded = parse("[font\nfamily = 1");
        assert_eq!(loaded.config, Config::default());
        assert_eq!(loaded.problems.len(), 1, "{:?}", loaded.problems);
        assert!(loaded.problems[0].ends_with("using defaults"));
        // 重载时整份不可用要报 Err，调用方保留旧配置。
        assert!(parse_text("[font\nfamily = 1").is_err());
    }

    /// 类型错只影响那一项：键多了以后，写错一个不能把字体之类的设置全冲掉（kelp-shell §9.1）。
    #[test]
    fn wrong_types_only_reset_their_own_key() {
        for (text, problem) in [
            ("[font]\nsize = \"big\"\n", "font.size should be a number"),
            ("font = 3\n", "font should be a table"),
            (
                "[font]\nfallback = \"Menlo\"\n",
                "font.fallback should be a list of strings",
            ),
            (
                "[font]\nfallback = [\"Menlo\", 1]\n",
                "font.fallback should be a list of strings",
            ),
            (
                "[text]\nbold_is_bright = \"yes\"\n",
                "text.bold_is_bright should be true or false",
            ),
            ("theme = 3\n", "theme should be a string"),
            ("colors = \"red\"\n", "colors should be a table"),
        ] {
            let loaded = parse(&format!("{text}[window]\ntab_position = \"left\"\n"));
            assert_eq!(loaded.problems.len(), 1, "{text}: {:?}", loaded.problems);
            assert!(
                loaded.problems[0].starts_with(problem),
                "{:?}",
                loaded.problems
            );
            // 别的节照常生效
            assert_eq!(
                loaded.config.window.tab_position,
                TabPlacement::Left,
                "{text}"
            );
            assert_eq!(loaded.config.font.size, 13.0);
        }
    }

    #[test]
    fn new_settings_are_read() {
        let loaded = parse(
            r##"
            theme = "Catppuccin Mocha"
            [font]
            cell_height = 1.15
            [colors.terminal]
            palette = { 4 = "#5c8aff" }
            [text]
            minimum_contrast = 3
            bold_is_bright = true
            [window]
            tab_position = "right"
            sidebar_width = 260
            "##,
        );
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        let c = loaded.config;
        assert_eq!(c.theme, ThemeSpec::Fixed("Catppuccin Mocha".into()));
        assert_eq!(c.font.cell_height, 1.15);
        assert!(c.colors.contains_key("terminal"));
        assert_eq!(c.text.minimum_contrast, 3.0);
        assert!(c.text.bold_is_bright);
        assert_eq!(c.window.tab_position, TabPlacement::Right);
        assert_eq!(c.window.sidebar_width, 260.0);
    }

    #[test]
    fn theme_can_follow_the_system() {
        let both = parse("theme = { light = \"Nord\", dark = \"Dracula\" }\n");
        assert_eq!(
            both.config.theme,
            ThemeSpec::System {
                light: "Nord".into(),
                dark: "Dracula".into()
            }
        );
        // 只写一边：另一边用默认值，不算问题
        let dark = parse("theme = { dark = \"Dracula\" }\n");
        assert!(dark.problems.is_empty(), "{:?}", dark.problems);
        assert_eq!(
            dark.config.theme,
            ThemeSpec::System {
                light: DEFAULT_LIGHT_THEME.into(),
                dark: "Dracula".into()
            }
        );
        // 空名字、类型错：那一边用默认值
        let bad = parse("theme = { light = \"\", dark = 1 }\n");
        assert_eq!(bad.config.theme, Config::default().theme);
        assert_eq!(bad.problems.len(), 2, "{:?}", bad.problems);
        assert_eq!(
            parse("theme = \" \"\n").config.theme,
            Config::default().theme
        );
    }

    #[test]
    fn out_of_range_settings() {
        let loaded = parse(
            "[font]\ncell_height = 3\n[text]\nminimum_contrast = 0.5\n\
             [window]\ntab_position = \"bottom\"\nsidebar_width = 1000\n",
        );
        let c = &loaded.config;
        assert_eq!(c.font.cell_height, 1.0);
        assert_eq!(c.text.minimum_contrast, 1.1);
        assert_eq!(c.window.tab_position, TabPlacement::Top);
        // 侧栏宽度夹到范围内，不是回到默认值
        assert_eq!(c.window.sidebar_width, chrome::MAX_SIDEBAR);
        assert_eq!(loaded.problems.len(), 4, "{:?}", loaded.problems);
        // TOML 允许 nan 和 inf
        let loaded =
            parse("[font]\nsize = nan\ncell_height = inf\n[window]\nsidebar_width = nan\n");
        assert_eq!(loaded.config, Config::default());
        assert_eq!(loaded.problems.len(), 3, "{:?}", loaded.problems);
    }

    #[test]
    fn reload_keeps_the_old_config_only_when_the_file_is_unusable() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[font\n").unwrap();
        let err = reload(&path).unwrap_err();
        assert!(err[0].starts_with(&path.display().to_string()), "{err:?}");
        std::fs::write(&path, "[font]\nsize = \"x\"\n").unwrap();
        assert_eq!(reload(&path).unwrap().problems.len(), 1);
        // 删掉配置文件就是要默认值
        std::fs::remove_file(&path).unwrap();
        assert_eq!(reload(&path).unwrap().config, Config::default());
    }

    #[test]
    fn bad_values_only_reset_their_own_key() {
        let loaded =
            parse("[font]\nfamily = \" \"\nsize = 1000\nfallback = [\"Apple Color Emoji\"]\n");
        assert_eq!(loaded.config.font.family, "Menlo");
        assert_eq!(loaded.config.font.size, 13.0);
        assert_eq!(loaded.config.font.fallback, ["Apple Color Emoji"]);
        assert_eq!(loaded.problems.len(), 2, "{:?}", loaded.problems);
    }

    #[test]
    fn unknown_keys_are_reported_but_not_fatal() {
        let loaded = parse(
            "[font]\nfamliy = \"Fira Code\"\nsize = 12\n[theme]\nname = \"x\"\n[them]\n\
             [colors.termnal]\n",
        );
        assert_eq!(loaded.config.font.size, 12.0);
        assert_eq!(
            loaded.problems,
            [
                "unknown key `colors.termnal` is ignored",
                "unknown key `font.famliy` is ignored",
                "unknown key `them` is ignored",
                "unknown key `theme.name` is ignored",
            ]
        );
    }

    /// 复查发现：配置文件的路径是 FIFO 时，之前的 File::open 会一直阻塞，Kelp 启动卡死。
    #[test]
    fn a_fifo_does_not_hang_startup() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("config.toml");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(load(&fifo));
        });
        let loaded = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("load returned instead of blocking on the FIFO");
        assert_eq!(loaded.config, Config::default());
        assert_eq!(loaded.problems.len(), 1, "{:?}", loaded.problems);
    }

    /// 复查要求：确认是普通文件以后清掉 O_NONBLOCK，按普通的阻塞读来。
    #[test]
    fn regular_files_are_read_in_blocking_mode() {
        use std::os::fd::AsRawFd;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[font]\n").unwrap();
        let file = open_regular(&path).unwrap().unwrap();
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(flags & libc::O_NONBLOCK, 0);
        assert!(
            open_regular(&tmp.path().join("none.toml"))
                .unwrap()
                .is_none()
        );
    }

    /// dotfiles 管理工具常把配置放成符号链接，要照常读。
    #[test]
    fn a_symlinked_config_is_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("dotfiles.toml");
        std::fs::write(&real, "[font]\nsize = 16\n").unwrap();
        let link = tmp.path().join("config.toml");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let loaded = load(&link);
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        assert_eq!(loaded.config.font.size, 16.0);
    }

    #[test]
    fn xdg_config_home_wins_when_absolute() {
        let os = |s: &str| Some(std::ffi::OsString::from(s));
        assert_eq!(
            path_from(os("/x/cfg"), os("/home/u")),
            Some(PathBuf::from("/x/cfg/kelp/config.toml"))
        );
        // 相对路径和空串按 XDG 规范忽略。
        for xdg in ["cfg", ""] {
            assert_eq!(
                path_from(os(xdg), os("/home/u")),
                Some(PathBuf::from("/home/u/.config/kelp/config.toml")),
                "{xdg:?}"
            );
        }
        assert_eq!(
            path_from(None, os("/home/u")),
            Some(PathBuf::from("/home/u/.config/kelp/config.toml"))
        );
        assert_eq!(path_from(None, None), None);
    }

    #[test]
    fn oversized_lists_names_and_problem_counts_are_capped() {
        let many: Vec<String> = (0..40).map(|i| format!("\"Font {i}\"")).collect();
        let long = "x".repeat(MAX_NAME_CHARS + 1);
        let loaded = parse(&format!(
            "[font]\nfamily = \"{long}\"\nfallback = [\"{long}\", {}]\n",
            many.join(", ")
        ));
        assert_eq!(loaded.config.font.family, "Menlo");
        assert_eq!(loaded.config.font.fallback.len(), MAX_FALLBACK);
        assert_eq!(loaded.config.font.fallback[0], "Font 0");
        assert_eq!(loaded.problems.len(), 3, "{:?}", loaded.problems);

        // 上万个不认识的键：问题最多 MAX_PROBLEMS 条，键名截短。
        let keys: String = (0..10_000)
            .map(|i| format!("{}{i} = 1\n", "k".repeat(500)))
            .collect();
        let loaded = parse(&keys);
        assert_eq!(loaded.problems.len(), MAX_PROBLEMS);
        assert!(loaded.problems.last().unwrap().contains("more problems"));
        assert!(
            loaded.problems.iter().all(|p| p.chars().count() < 120),
            "{:?}",
            loaded.problems[0]
        );
    }

    #[test]
    fn unreadable_files_are_problems_with_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let big = tmp.path().join("big.toml");
        std::fs::write(&big, vec![b'#'; (MAX_BYTES + 1) as usize]).unwrap();
        let loaded = load(&big);
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.problems[0].starts_with(&big.display().to_string()));
        let binary = tmp.path().join("bin.toml");
        std::fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(load(&binary).problems.len(), 1);
        // 一个目录也不是配置文件。
        assert_eq!(load(tmp.path()).problems.len(), 1);
    }
}
