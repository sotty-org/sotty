//! 用户配置：`$XDG_CONFIG_HOME/sotty/config.toml`（没设时 `~/.config/sotty/config.toml`）。
//! 没有这个文件时全用默认值。键和取值见 `docs/design/sotty-shell.md` §9.1。
//!
//! 读不出来、不是合法的 TOML 时**不崩溃**：启动时用默认值，重载时保留旧配置（[`reload`]），
//! 把问题交给调用方显示（日志和窗口上的原生提示）。单项的值类型不对或者超出范围时，只换掉
//! 那一项（启动时换成默认值，重载时保留旧值），其他项照常生效。
//!
//! 热重载时 app 再读一次，比较新旧 [`Config`]，只重建变了的部分（字体变了重建字形缓存，
//! 主题变了换调色板）。所以这里只做"文件 → 值"，不碰窗口和渲染器，值本身可比较。

use std::path::{Path, PathBuf};

use sotty_core::CursorShape;

use crate::chrome::{self, TabPlacement};
use crate::split_chrome;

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
pub const MAX_FALLBACK: usize = 16;
pub const MAX_NAME_CHARS: usize = 256;
/// 最多报告这么多条问题（一份乱写的文件能有上万个不认识的键），多的合成一条。
pub const MAX_PROBLEMS: usize = 16;
/// 问题里引用的键名最多保留这么多个字符。
const MAX_KEY_CHARS: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub font: Font,
    pub theme: ThemeSpec,
    /// `[colors]` 原样留着，由 sotty-render 的 `ThemeOverrides::from_table` 解析和检查。
    pub colors: toml::Table,
    pub text: Text,
    pub cursor: Cursor,
    pub window: WindowConfig,
    pub shell: ShellConfig,
    pub selection: SelectionConfig,
    pub keyboard: KeyboardConfig,
    pub shortcuts: crate::shortcuts::Overrides,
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
    /// 笔画加粗（macOS 的 font smoothing，同 Ghostty 的 `font-thicken`）。
    pub thicken: bool,
}

/// 用哪个主题。名字或者绝对路径，怎么找见 sotty-shell.md §8.2。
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// 光标闪烁。程序用 DECSCUSR 或 mode 12 要求的样式怎么和它配合，由 app 的光标逻辑决定。
    pub blink: bool,
    /// 光标的形状。程序用 DECSCUSR 设过的优先，DECSCUSR 0 回到这里的值。
    pub style: CursorShape,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellConfig {
    /// 给新开的 zsh、bash 注入 shell integration（OSC 7、OSC 133、标题），zsh、bash、fish 都把
    /// `sotty` 命令所在的目录加进 PATH（fish 4 自己发那些序列），见 docs/design/shell-integration.md。
    /// 只影响之后新开的 tab。
    pub integration: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionConfig {
    /// 用鼠标选完（松开）时，把选区复制进系统剪贴板，和 ⌘C 一样。默认关：Terminal.app 不这么
    /// 做，悄悄换掉剪贴板会让人意外。
    pub copy_on_select: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyboardConfig {
    /// ⌘← ⌘→ ⌘⌫ ⌥← ⌥→ 发 shell 认得的 ^A ^E ^U ESC-b ESC-f（`commands::TextEdit`），只在 macOS
    /// 上有。默认开：不开的话 zsh 会把 ⌘← 的 `CSI 1;9D` 打成 ";9D"。关掉以后按 xterm 编码，
    /// 开着 kitty 键盘协议时按协议编码。
    pub macos_text_editing: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowConfig {
    pub tab_position: TabPlacement,
    /// 竖排时侧栏的宽度，pt。
    pub sidebar_width: f32,
    /// 分屏时没有焦点的 pane 留下多少（`docs/design/splits.md` §1），0.15–1，1 是不变暗。
    pub unfocused_split_opacity: f32,
    /// 变暗往哪个颜色压。
    pub unfocused_split_fill: SplitFill,
    /// 终端默认背景的不透明度，0–1，1 是不透明（sotty-render.md §7.6）。程序设了背景色的格子、
    /// 文字、tab 栏和侧栏不受影响。
    pub background_opacity: f32,
    /// 背景透明时把后面的桌面模糊掉（`NSVisualEffectView`，sotty-render.md §7.7）。不透明度是 1、
    /// 全屏或开了"减少透明度"时不起作用。
    pub background_blur: bool,
    /// 启动时恢复上次的窗口、tab 和分屏（session-restore.md）。只认启动时读到的值。
    pub restore: RestoreMode,
}

/// `window.restore`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RestoreMode {
    /// 照系统设置里的"退出应用时关闭窗口"；崩溃、强制退出以后都恢复。
    #[default]
    System,
    Never,
    /// 正常退出以后也恢复。
    Always,
}

/// `window.unfocused_split_fill`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitFill {
    /// `"#rrggbb"`。
    Color(sotty_core::Rgb),
    /// `"background"`：当前主题的背景色，主题换了（包括跟随系统明暗）跟着变。
    Background,
}

pub const DEFAULT_LIGHT_THEME: &str = "Sotty Light";
pub const DEFAULT_DARK_THEME: &str = "Sotty Dark";

impl Default for Config {
    fn default() -> Self {
        Config {
            font: Font {
                family: "Menlo".to_owned(),
                size: 13.0,
                fallback: Vec::new(),
                cell_height: 1.0,
                thicken: false,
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
            cursor: Cursor {
                blink: true,
                style: CursorShape::Block,
            },
            window: WindowConfig {
                tab_position: TabPlacement::Top,
                sidebar_width: chrome::DEFAULT_SIDEBAR,
                unfocused_split_opacity: split_chrome::DEFAULT_UNFOCUSED_OPACITY,
                unfocused_split_fill: SplitFill::Color(split_chrome::DEFAULT_UNFOCUSED_FILL),
                background_opacity: 1.0,
                background_blur: false,
                restore: RestoreMode::System,
            },
            shell: ShellConfig { integration: true },
            selection: SelectionConfig {
                copy_on_select: false,
            },
            shortcuts: crate::shortcuts::Overrides::default(),
            keyboard: KeyboardConfig {
                macos_text_editing: true,
            },
        }
    }
}

/// 认识的键，用来提示拼错的键（不认识的键不算错，只提示）。第二项是这一节下面的键；
/// `theme` 是顶层的值，写成表时下面只能有 light、dark。`[colors]` 只查到第二层，再往下
/// 由 sotty-render 检查。
const KNOWN: &[(&str, &[&str])] = &[
    (
        "font",
        &["family", "size", "fallback", "cell_height", "thicken"],
    ),
    ("theme", &["light", "dark"]),
    ("colors", &["terminal", "ui"]),
    ("text", &["minimum_contrast", "bold_is_bright"]),
    ("cursor", &["blink", "style"]),
    (
        "window",
        &[
            "tab_position",
            "sidebar_width",
            "unfocused_split_opacity",
            "unfocused_split_fill",
            "background_opacity",
            "background_blur",
            "restore",
        ],
    ),
    ("shell", &["integration"]),
    ("selection", &["copy_on_select"]),
    ("keyboard", &["macos_text_editing"]),
    ("shortcuts", &[]),
];

/// 一项设置能取的值。解析配置用这里的常量，设置窗口的控件用 [`limits`]，两边是同一份。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Limits {
    /// 数，闭区间。`step` 只是设置窗口里控件的步长，文件里写的值不用对齐它。
    Number { min: f32, max: f32, step: f32 },
    /// 只能是这几个字符串之一。
    OneOf(&'static [&'static str]),
}

/// 有范围或取值限制的键（`节.键`）。没列的键只查类型。
const LIMITS: &[(&str, Limits)] = &[
    (
        "font.size",
        Limits::Number {
            min: MIN_FONT_SIZE,
            max: MAX_FONT_SIZE,
            step: 1.0,
        },
    ),
    (
        "font.cell_height",
        Limits::Number {
            min: MIN_CELL_HEIGHT,
            max: MAX_CELL_HEIGHT,
            step: 0.05,
        },
    ),
    (
        "text.minimum_contrast",
        Limits::Number {
            min: MIN_CONTRAST,
            max: MAX_CONTRAST,
            step: 0.1,
        },
    ),
    (
        "cursor.style",
        Limits::OneOf(&["block", "bar", "underline"]),
    ),
    (
        "window.tab_position",
        Limits::OneOf(&["top", "left", "right"]),
    ),
    // 超出范围时夹到边上，不换回默认值。
    (
        "window.sidebar_width",
        Limits::Number {
            min: chrome::MIN_SIDEBAR,
            max: chrome::MAX_SIDEBAR,
            step: 1.0,
        },
    ),
    (
        "window.restore",
        Limits::OneOf(&["system", "never", "always"]),
    ),
    (
        "window.background_opacity",
        Limits::Number {
            min: 0.0,
            max: 1.0,
            step: 0.05,
        },
    ),
    (
        "window.unfocused_split_opacity",
        Limits::Number {
            min: split_chrome::MIN_UNFOCUSED_OPACITY,
            max: split_chrome::MAX_UNFOCUSED_OPACITY,
            step: 0.05,
        },
    ),
];

/// `key` 写成 `节.键`，比如 `font.size`。没有限制的键（包括不认识的键）是 `None`。
pub fn limits(key: &str) -> Option<Limits> {
    LIMITS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|&(_, limits)| limits)
}

/// 读配置的结果：用来启动的配置，加上要告诉用户的问题（空表示一切正常）。
#[derive(Debug, PartialEq)]
pub struct Loaded {
    pub config: Config,
    pub problems: Vec<String>,
}

/// [`parse_checked`] 的结果：配置，和每一项各自的问题。
#[derive(Debug, PartialEq)]
pub struct Checked {
    pub config: Config,
    /// 不截断（[`Loaded::problems`] 最多 [`MAX_PROBLEMS`] 条）。不认识的键不属于哪一项，不在
    /// 这里。
    pub problems: Vec<Problem>,
}

/// 关于某一项的问题。
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// `节.键`；整节不能用时是节名。顶层的主题是 `theme`，表写法的一边是 `theme.light`、
    /// `theme.dark`。
    pub key: String,
    /// 不带结尾"用什么值代替"的说明。
    pub text: String,
}

/// `$XDG_CONFIG_HOME/sotty/config.toml`，没设（或者不是绝对路径）时 `~/.config/sotty/config.toml`。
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
    Some(base.join("sotty/config.toml"))
}

/// 读 `path`。文件不存在不算问题。整份不可用时用默认值。
pub fn load(path: &Path) -> Loaded {
    read(path, &Config::default(), USE_DEFAULT).unwrap_or_else(|problems| Loaded {
        config: Config::default(),
        problems,
    })
}

/// 重读的结果。
#[derive(Debug, PartialEq)]
pub enum Reloaded {
    Loaded(Loaded),
    /// 文件是空的（0 字节）。有些编辑器保存时先截断再写，正好读在中间就是空的，所以当作
    /// 不可用：保留旧配置，等写完的那个事件再重读。
    Empty,
    /// 整份不可用（读不出来、语法错）：保留旧配置，只显示问题。
    Unusable(Vec<String>),
}

/// 热重载用。`previous` 是正在用的配置：单项写错时保留它的值，而不是换成默认值。
/// 文件被删了不算错，回到默认值：用户删配置就是想要默认值。
pub fn reload(path: &Path, previous: &Config) -> Reloaded {
    // 只读一次：先判断空文件再重读一遍的话，两次之间文件可能又变了。
    match read_capped(path) {
        Ok(Some(text)) if text.is_empty() => Reloaded::Empty,
        read => match parse_read(path, read, previous, KEEP_PREVIOUS) {
            Ok(loaded) => Reloaded::Loaded(loaded),
            Err(problems) => Reloaded::Unusable(problems),
        },
    }
}

fn read(path: &Path, previous: &Config, keep: Keep) -> Result<Loaded, Vec<String>> {
    parse_read(path, read_capped(path), previous, keep)
}

/// 解析读到的内容。文件不存在时是默认值；问题前面加上文件路径。
fn parse_read(
    path: &Path,
    read: std::io::Result<Option<String>>,
    previous: &Config,
    keep: Keep,
) -> Result<Loaded, Vec<String>> {
    let prefix = |problem: String| format!("{}: {problem}", path.display());
    let text = match read {
        Ok(Some(text)) => text,
        Ok(None) => {
            return Ok(Loaded {
                config: Config::default(),
                problems: Vec::new(),
            });
        }
        Err(err) => return Err(vec![prefix(err.to_string())]),
    };
    let mut loaded = parse_text(&text, previous, keep)
        .map_err(|problems| problems.into_iter().map(prefix).collect::<Vec<_>>())?;
    loaded.problems = loaded.problems.into_iter().map(prefix).collect();
    Ok(loaded)
}

/// 读一个用户写的文本文件（配置、主题），规则和读配置一样：不超过 1 MiB、UTF-8、只读普通
/// 文件。文件不存在时是 `Ok(None)`。
pub fn read_file(path: &Path) -> std::io::Result<Option<String>> {
    read_capped(path)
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
/// Sotty 的控制终端（随后会因为不是普通文件被拒）。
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

/// 单项不能用时怎么办，问题后面接的说明也跟着变。
#[derive(Clone, Copy, Debug)]
struct Keep {
    /// 一项：启动时换成默认值，重载时保留旧值。
    one: &'static str,
    /// 整节。
    all: &'static str,
}

const USE_DEFAULT: Keep = Keep {
    one: "using the default",
    all: "using defaults for it",
};
const KEEP_PREVIOUS: Keep = Keep {
    one: "keeping the previous value",
    all: "keeping the previous values for it",
};

/// 解析时攒下的问题，和哪些项不能用（节名，键名；整节不能用时键名为空）。不能用的项
/// 最后从 `previous` 抄回来。
struct Report {
    problems: Vec<String>,
    bad: Vec<(&'static str, &'static str)>,
    /// 每条关于某一项的问题记在哪一项上（节名，键名，不带结尾说明的问题）。
    about: Vec<(&'static str, &'static str, String)>,
    keep: Keep,
}

impl Report {
    /// 记一条问题，这一项用 `previous` 的值。`problem` 不带结尾的说明，这里按 `keep` 补上。
    fn bad(&mut self, section: &'static str, key: &'static str, problem: String) {
        let tail = if key.is_empty() {
            self.keep.all
        } else {
            self.keep.one
        };
        self.problems.push(format!("{problem}; {tail}"));
        self.about.push((section, key, problem));
        self.bad.push((section, key));
    }

    /// 记一条问题，这一项照样用（夹到范围里、去掉几个名字之后）。
    fn note(&mut self, section: &'static str, key: &'static str, problem: String) {
        self.problems.push(problem.clone());
        self.about.push((section, key, problem));
    }
}

/// 解析配置文本（启动时的规则）。语法错误时整份用默认值；单项的值不合理时只换掉那一项。
#[cfg(test)]
pub fn parse(text: &str) -> Loaded {
    parse_text(text, &Config::default(), USE_DEFAULT).unwrap_or_else(|problems| Loaded {
        config: Config::default(),
        problems,
    })
}

/// 启动时的规则解析配置文本，每一项的问题分开给。整份不可用（语法错误）时是 `Err`，里面是
/// 问题。设置窗口用它显示文件里的值，并检查合并后的全文。
pub fn parse_checked(text: &str) -> Result<Checked, Vec<String>> {
    parse_full(text, &Config::default(), USE_DEFAULT).map(|(loaded, problems)| Checked {
        config: loaded.config,
        problems,
    })
}

/// 没写的项用默认值；写了但不能用的项用 `previous` 的值（启动时它就是默认值）。
fn parse_text(text: &str, previous: &Config, keep: Keep) -> Result<Loaded, Vec<String>> {
    parse_full(text, previous, keep).map(|(loaded, _)| loaded)
}

/// [`parse_text`]，另外给出每一项的问题。
fn parse_full(
    text: &str,
    previous: &Config,
    keep: Keep,
) -> Result<(Loaded, Vec<Problem>), Vec<String>> {
    let table: toml::Table = toml::from_str(text).map_err(|err| vec![err.message().to_owned()])?;
    let mut report = Report {
        problems: unknown_keys(&table),
        bad: Vec::new(),
        about: Vec::new(),
        keep,
    };
    let mut config = Config::default();
    let p = &mut report;

    let font = Section::new(&table, "font", p);
    if let Some(family) = font.string("family", p) {
        if family.trim().is_empty() {
            p.bad("font", "family", "font.family is empty".to_owned());
        } else {
            config.font.family = family;
        }
    }
    if let Some(size) = font.number("size", p) {
        if (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&size) {
            config.font.size = size;
        } else {
            p.bad(
                "font",
                "size",
                format!("font.size {size} is outside {MIN_FONT_SIZE}–{MAX_FONT_SIZE}"),
            );
        }
    }
    if let Some(fallback) = font.strings("fallback", p) {
        config.font.fallback = fallback_names(fallback, p);
    }
    if let Some(height) = font.number("cell_height", p) {
        if (MIN_CELL_HEIGHT..=MAX_CELL_HEIGHT).contains(&height) {
            config.font.cell_height = height;
        } else {
            p.bad(
                "font",
                "cell_height",
                format!("font.cell_height {height} is outside {MIN_CELL_HEIGHT}–{MAX_CELL_HEIGHT}"),
            );
        }
    }
    if let Some(thicken) = font.boolean("thicken", p) {
        config.font.thicken = thicken;
    }

    if let Some(theme) = theme_spec(table.get("theme"), p) {
        config.theme = theme;
    }

    match table.get("colors") {
        None => {}
        Some(toml::Value::Table(colors)) => config.colors = colors.clone(),
        Some(_) => p.bad("colors", "", "colors should be a table".to_owned()),
    }

    let text = Section::new(&table, "text", p);
    if let Some(contrast) = text.number("minimum_contrast", p) {
        if (MIN_CONTRAST..=MAX_CONTRAST).contains(&contrast) {
            config.text.minimum_contrast = contrast;
        } else {
            p.bad(
                "text",
                "minimum_contrast",
                format!(
                    "text.minimum_contrast {contrast} is outside {MIN_CONTRAST}–{MAX_CONTRAST}"
                ),
            );
        }
    }
    if let Some(bright) = text.boolean("bold_is_bright", p) {
        config.text.bold_is_bright = bright;
    }

    let cursor = Section::new(&table, "cursor", p);
    if let Some(blink) = cursor.boolean("blink", p) {
        config.cursor.blink = blink;
    }
    if let Some(style) = cursor.string("style", p) {
        match style.as_str() {
            "block" => config.cursor.style = CursorShape::Block,
            "bar" => config.cursor.style = CursorShape::Bar,
            "underline" => config.cursor.style = CursorShape::Underline,
            _ => p.bad(
                "cursor",
                "style",
                format!(
                    "cursor.style should be block, bar or underline, not `{}`",
                    key_name(&style)
                ),
            ),
        }
    }

    let window = Section::new(&table, "window", p);
    if let Some(position) = window.string("tab_position", p) {
        match position.as_str() {
            "top" => config.window.tab_position = TabPlacement::Top,
            "left" => config.window.tab_position = TabPlacement::Left,
            "right" => config.window.tab_position = TabPlacement::Right,
            _ => p.bad(
                "window",
                "tab_position",
                format!(
                    "window.tab_position should be top, left or right, not `{}`",
                    key_name(&position)
                ),
            ),
        }
    }
    if let Some(width) = window.number("sidebar_width", p) {
        if !width.is_finite() {
            p.bad(
                "window",
                "sidebar_width",
                "window.sidebar_width is not a number".to_owned(),
            );
        } else if !(chrome::MIN_SIDEBAR..=chrome::MAX_SIDEBAR).contains(&width) {
            let clamped = width.clamp(chrome::MIN_SIDEBAR, chrome::MAX_SIDEBAR);
            p.note(
                "window",
                "sidebar_width",
                format!(
                    "window.sidebar_width {width} is outside {}–{}; using {clamped}",
                    chrome::MIN_SIDEBAR,
                    chrome::MAX_SIDEBAR
                ),
            );
            config.window.sidebar_width = clamped;
        } else {
            config.window.sidebar_width = width;
        }
    }
    if let Some(opacity) = window.number("unfocused_split_opacity", p) {
        let (min, max) = (
            split_chrome::MIN_UNFOCUSED_OPACITY,
            split_chrome::MAX_UNFOCUSED_OPACITY,
        );
        if !opacity.is_finite() {
            p.bad(
                "window",
                "unfocused_split_opacity",
                "window.unfocused_split_opacity is not a number".to_owned(),
            );
        } else if !(min..=max).contains(&opacity) {
            let clamped = opacity.clamp(min, max);
            p.note(
                "window",
                "unfocused_split_opacity",
                format!(
                    "window.unfocused_split_opacity {opacity} is outside {min}–{max}; using {clamped}"
                ),
            );
            config.window.unfocused_split_opacity = clamped;
        } else {
            config.window.unfocused_split_opacity = opacity;
        }
    }
    if let Some(opacity) = window.number("background_opacity", p) {
        if !opacity.is_finite() {
            p.bad(
                "window",
                "background_opacity",
                "window.background_opacity is not a number".to_owned(),
            );
        } else if !(0.0..=1.0).contains(&opacity) {
            let clamped = opacity.clamp(0.0, 1.0);
            p.note(
                "window",
                "background_opacity",
                format!("window.background_opacity {opacity} is outside 0–1; using {clamped}"),
            );
            config.window.background_opacity = clamped;
        } else {
            config.window.background_opacity = opacity;
        }
    }
    if let Some(blur) = window.boolean("background_blur", p) {
        config.window.background_blur = blur;
    }
    if let Some(restore) = window.string("restore", p) {
        match restore.as_str() {
            "system" => config.window.restore = RestoreMode::System,
            "never" => config.window.restore = RestoreMode::Never,
            "always" => config.window.restore = RestoreMode::Always,
            _ => p.bad(
                "window",
                "restore",
                format!(
                    "window.restore should be system, never or always, not `{}`",
                    key_name(&restore)
                ),
            ),
        }
    }
    if let Some(fill) = window.string("unfocused_split_fill", p) {
        match parse_split_fill(&fill) {
            Some(fill) => config.window.unfocused_split_fill = fill,
            None => p.bad(
                "window",
                "unfocused_split_fill",
                format!(
                    "window.unfocused_split_fill should be \"#rrggbb\" or \"background\", not `{}`",
                    key_name(&fill)
                ),
            ),
        }
    }

    let shell = Section::new(&table, "shell", p);
    if let Some(integration) = shell.boolean("integration", p) {
        config.shell.integration = integration;
    }

    let selection = Section::new(&table, "selection", p);
    if let Some(copy) = selection.boolean("copy_on_select", p) {
        config.selection.copy_on_select = copy;
    }

    let keyboard = Section::new(&table, "keyboard", p);
    if let Some(editing) = keyboard.boolean("macos_text_editing", p) {
        config.keyboard.macos_text_editing = editing;
    }

    for &(section, key) in &report.bad {
        restore(&mut config, previous, section, key);
    }
    // 快捷键与兼容编辑开关形成一份映射，不能只恢复其中一半。
    let shortcuts =
        crate::shortcuts::Overrides::parse(table.get("shortcuts")).and_then(|overrides| {
            crate::shortcuts::Snapshot::compile(overrides, config.keyboard.macos_text_editing)
        });
    match shortcuts {
        Ok(snapshot) => config.shortcuts = snapshot.overrides().clone(),
        Err(problems) => {
            for problem in problems {
                report.bad("shortcuts", "", format!("shortcuts: {problem}"));
            }
            config.shortcuts = previous.shortcuts.clone();
            config.keyboard = previous.keyboard.clone();
        }
    }
    let about = report
        .about
        .into_iter()
        .map(|(section, key, text)| Problem {
            key: if key.is_empty() {
                section.to_owned()
            } else {
                format!("{section}.{key}")
            },
            text,
        })
        .collect();
    let mut problems = report.problems;
    cap(&mut problems);
    Ok((Loaded { config, problems }, about))
}

/// 把不能用的一项（或一节）换回 `previous` 的值。
fn restore(config: &mut Config, previous: &Config, section: &str, key: &str) {
    let (c, p) = (config, previous);
    match (section, key) {
        ("font", "") => c.font = p.font.clone(),
        ("font", "family") => c.font.family = p.font.family.clone(),
        ("font", "size") => c.font.size = p.font.size,
        ("font", "fallback") => c.font.fallback = p.font.fallback.clone(),
        ("font", "cell_height") => c.font.cell_height = p.font.cell_height,
        ("font", "thicken") => c.font.thicken = p.font.thicken,
        ("theme", "") => c.theme = p.theme.clone(),
        // 表写法的一边：之前也是表写法时保留那一边，否则用默认值（已经是了）。
        ("theme", side) => {
            if let (
                ThemeSpec::System { light, dark },
                ThemeSpec::System {
                    light: old_light,
                    dark: old_dark,
                },
            ) = (&mut c.theme, &p.theme)
            {
                match side {
                    "light" => light.clone_from(old_light),
                    _ => dark.clone_from(old_dark),
                }
            }
        }
        ("colors", _) => c.colors = p.colors.clone(),
        ("text", "") => c.text = p.text.clone(),
        ("text", "minimum_contrast") => c.text.minimum_contrast = p.text.minimum_contrast,
        ("text", "bold_is_bright") => c.text.bold_is_bright = p.text.bold_is_bright,
        ("cursor", "") => c.cursor = p.cursor.clone(),
        ("cursor", "blink") => c.cursor.blink = p.cursor.blink,
        ("cursor", "style") => c.cursor.style = p.cursor.style,
        ("window", "") => c.window = p.window.clone(),
        ("window", "tab_position") => c.window.tab_position = p.window.tab_position,
        ("window", "sidebar_width") => c.window.sidebar_width = p.window.sidebar_width,
        ("window", "unfocused_split_opacity") => {
            c.window.unfocused_split_opacity = p.window.unfocused_split_opacity
        }
        ("window", "unfocused_split_fill") => {
            c.window.unfocused_split_fill = p.window.unfocused_split_fill
        }
        ("window", "background_opacity") => {
            c.window.background_opacity = p.window.background_opacity
        }
        ("window", "background_blur") => c.window.background_blur = p.window.background_blur,
        ("window", "restore") => c.window.restore = p.window.restore,
        ("shell", "") => c.shell = p.shell.clone(),
        ("shell", "integration") => c.shell.integration = p.shell.integration,
        ("selection", "") => c.selection = p.selection.clone(),
        ("selection", "copy_on_select") => c.selection.copy_on_select = p.selection.copy_on_select,
        ("keyboard", "") => c.keyboard = p.keyboard.clone(),
        ("keyboard", "macos_text_editing") => {
            c.keyboard.macos_text_editing = p.keyboard.macos_text_editing
        }
        _ => debug_assert!(false, "no previous value for {section}.{key}"),
    }
}

/// 去掉空名字、过长的名字，最多留 [`MAX_FALLBACK`] 个。
fn fallback_names(fallback: Vec<String>, report: &mut Report) -> Vec<String> {
    let mut names: Vec<String> = fallback
        .into_iter()
        .filter(|name| !name.trim().is_empty())
        .collect();
    let before = names.len();
    names.retain(|name| name.chars().count() <= MAX_NAME_CHARS);
    if names.len() < before {
        report.note(
            "font",
            "fallback",
            format!(
                "{} font.fallback names are longer than {MAX_NAME_CHARS} characters and are ignored",
                before - names.len()
            ),
        );
    }
    if names.len() > MAX_FALLBACK {
        report.note(
            "font",
            "fallback",
            format!(
                "font.fallback lists {} fonts; only the first {MAX_FALLBACK} are used",
                names.len()
            ),
        );
        names.truncate(MAX_FALLBACK);
    }
    names
}

/// `theme = "名字"` 或 `theme = { light = "…", dark = "…" }`。表里只写一边时，另一边用默认值。
fn theme_spec(value: Option<&toml::Value>, report: &mut Report) -> Option<ThemeSpec> {
    let name = |value: &toml::Value, key: &'static str, report: &mut Report| {
        let path = if key.is_empty() {
            "theme".to_owned()
        } else {
            format!("theme.{key}")
        };
        let problem = match value {
            toml::Value::String(s)
                if !s.trim().is_empty() && s.chars().count() <= MAX_NAME_CHARS =>
            {
                return Some(s.clone());
            }
            toml::Value::String(s) if s.trim().is_empty() => format!("{path} is empty"),
            toml::Value::String(_) => {
                format!("{path} is longer than {MAX_NAME_CHARS} characters")
            }
            _ => format!("{path} should be a string"),
        };
        report.bad("theme", key, problem);
        None
    };
    match value? {
        toml::Value::Table(sides) => {
            let mut side = |key: &'static str, default: &str| {
                sides
                    .get(key)
                    .and_then(|v| name(v, key, report))
                    .unwrap_or_else(|| default.to_owned())
            };
            Some(ThemeSpec::System {
                light: side("light", DEFAULT_LIGHT_THEME),
                dark: side("dark", DEFAULT_DARK_THEME),
            })
        }
        // 固定写法写错了：整个 theme 用 previous 的。
        value => name(value, "", report).map(ThemeSpec::Fixed),
    }
}

/// 配置里的一节。不存在或者不是表时当作空的，所有项用默认值。取值时类型不对的项记一条问题，
/// 返回 None，调用方保留默认值。
struct Section<'a> {
    name: &'static str,
    table: Option<&'a toml::Table>,
}

impl<'a> Section<'a> {
    fn new(root: &'a toml::Table, name: &'static str, report: &mut Report) -> Self {
        let table = match root.get(name) {
            None => None,
            Some(toml::Value::Table(table)) => Some(table),
            Some(_) => {
                report.bad(name, "", format!("{name} should be a table"));
                None
            }
        };
        Section { name, table }
    }

    fn get(&self, key: &str) -> Option<&'a toml::Value> {
        self.table?.get(key)
    }

    fn wrong_type(&self, key: &'static str, what: &str, report: &mut Report) {
        report.bad(
            self.name,
            key,
            format!("{}.{key} should be {what}", self.name),
        );
    }

    fn string(&self, key: &'static str, report: &mut Report) -> Option<String> {
        match self.get(key)? {
            toml::Value::String(s) if s.chars().count() > MAX_NAME_CHARS => {
                report.bad(
                    self.name,
                    key,
                    format!(
                        "{}.{key} is longer than {MAX_NAME_CHARS} characters",
                        self.name
                    ),
                );
                None
            }
            toml::Value::String(s) => Some(s.clone()),
            _ => {
                self.wrong_type(key, "a string", report);
                None
            }
        }
    }

    /// 整数和浮点数都收。
    fn number(&self, key: &'static str, report: &mut Report) -> Option<f32> {
        match self.get(key)? {
            toml::Value::Integer(n) => Some(*n as f32),
            toml::Value::Float(n) => Some(*n as f32),
            _ => {
                self.wrong_type(key, "a number", report);
                None
            }
        }
    }

    fn boolean(&self, key: &'static str, report: &mut Report) -> Option<bool> {
        match self.get(key)? {
            toml::Value::Boolean(b) => Some(*b),
            _ => {
                self.wrong_type(key, "true or false", report);
                None
            }
        }
    }

    fn strings(&self, key: &'static str, report: &mut Report) -> Option<Vec<String>> {
        let list = match self.get(key)? {
            toml::Value::Array(list) => list
                .iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>(),
            _ => None,
        };
        if list.is_none() {
            self.wrong_type(key, "a list of strings", report);
        }
        list
    }
}

/// 判断问题是不是已经提示过时用的口径：去掉结尾"这一项怎么处理"的说明。同一个问题启动时
/// 说 "using the default"，重载时说 "keeping the previous value"，要算同一个。
pub fn problem_keys(problems: &[String]) -> Vec<String> {
    let tails = [USE_DEFAULT, KEEP_PREVIOUS].map(|k| [k.one, k.all]);
    problems
        .iter()
        .map(|p| {
            tails
                .iter()
                .flatten()
                .find_map(|tail| p.strip_suffix(tail)?.strip_suffix("; "))
                .unwrap_or(p)
                .to_owned()
        })
        .collect()
}

/// 最多留 [`MAX_PROBLEMS`] 条，多的合成最后一条。
pub fn cap(problems: &mut Vec<String>) {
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
        // 动态命令 ID 由 shortcuts 解析器检查，未知 ID 会使整份映射被拒绝。
        if key == "shortcuts" {
            continue;
        }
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

/// Settings…（⌘,）在配置文件不存在时写出的模板里，每一项的说明。顺序就是模板里的顺序；
/// 顶层的键（`theme`）节名为空，要排在所有表前面（TOML 的规定）。和 [`KNOWN`] 对不上时
/// 测试会失败。
const TEMPLATE: &[(&str, &str, &str)] = &[
    (
        "",
        "theme",
        "A theme name or path, or { light, dark } to follow the system appearance.",
    ),
    ("font", "family", "Font family name."),
    ("font", "size", "Font size in points."),
    (
        "font",
        "fallback",
        "Fonts to try, in order, for characters the main font lacks.",
    ),
    (
        "font",
        "cell_height",
        "Line height, as a multiple of the font's own line height.",
    ),
    (
        "font",
        "thicken",
        "Draw text with slightly thicker strokes, like Ghostty's font-thicken.",
    ),
    (
        "text",
        "minimum_contrast",
        "Minimum contrast between text and background, from 1 (off) to 21.",
    ),
    (
        "text",
        "bold_is_bright",
        "Show bold text in colors 0–7 with the bright colors 8–15.",
    ),
    ("cursor", "blink", "Blink the cursor."),
    (
        "cursor",
        "style",
        "Cursor shape: block, bar or underline. Programs can still change it until they send \\e[0 q.",
    ),
    (
        "window",
        "tab_position",
        "Where tabs go: top, left or right.",
    ),
    (
        "window",
        "sidebar_width",
        "Width of the tab sidebar in points, when tabs are on the left or right.",
    ),
    (
        "window",
        "unfocused_split_opacity",
        "How much of an unfocused split pane shows through its dimming, from 0.15 to 1 (no dimming).",
    ),
    (
        "window",
        "unfocused_split_fill",
        "Color that unfocused split panes are dimmed toward: \"#rrggbb\", or \"background\" for the theme's background.",
    ),
    (
        "window",
        "background_opacity",
        "Opacity of the terminal background, from 0 to 1 (opaque). Text and colored cells stay opaque.",
    ),
    (
        "window",
        "background_blur",
        "Blur the desktop behind the terminal when background_opacity is below 1.",
    ),
    (
        "window",
        "restore",
        "Reopen your windows, tabs and splits when Sotty starts: \"system\" follows the macOS setting \"Close windows when quitting an application\", \"never\", or \"always\". Takes effect the next time Sotty starts.",
    ),
    (
        "shell",
        "integration",
        "Let your shell report its directory, prompts and commands to Sotty. Applies to new tabs.",
    ),
    (
        "selection",
        "copy_on_select",
        "Selecting text with the mouse copies it to the clipboard.",
    ),
    (
        "keyboard",
        "macos_text_editing",
        "On macOS, Command-Left Arrow, Command-Right Arrow, Command-Delete, Option-Left Arrow, and Option-Right Arrow move the cursor and delete text in the shell's command line, as in other Mac apps. Set to false to send them to programs as key codes.",
    ),
];

/// 配置文件的模板：每一项都注释掉，写的是默认值。由 [`TEMPLATE`] 和 `Config::default()`
/// 生成，默认值改了模板跟着变。
pub fn template() -> String {
    render_template(true)
}

fn render_template(commented: bool) -> String {
    let defaults = Config::default();
    let prefix = if commented { "# " } else { "" };
    let mut out = String::from(
        "# Sotty settings. Each setting below is commented out and shows its default value.\n\
         # To change one, remove the leading \"# \" from it and from its [section] line.\n\
         # Sotty applies changes when you save.\n",
    );
    let mut section = "";
    for &(sec, key, doc) in TEMPLATE {
        if sec != section {
            out.push_str(&format!("\n{prefix}[{sec}]\n"));
            section = sec;
        }
        out.push_str(&format!(
            "\n# {doc}\n{prefix}{key} = {}\n",
            default_text(&defaults, sec, key)
        ));
    }
    out.push_str(&format!("\n# Override command shortcuts; [] unbinds a command. Remove an entry to restore its default.\n{prefix}[shortcuts]\n# new_tab = [\"cmd+t\", \"ctrl+shift+t\"]\n"));
    out.push_str(
        "\n# [colors.terminal] and [colors.ui] override single colors of the theme,\n\
         # with the same keys as a theme file.\n",
    );
    out
}

/// 一项默认值的 TOML 写法。
fn default_text(c: &Config, section: &str, key: &str) -> String {
    let string = |s: &str| toml_string(s);
    match (section, key) {
        ("", "theme") => match &c.theme {
            ThemeSpec::Fixed(name) => string(name),
            ThemeSpec::System { light, dark } => {
                format!("{{ light = {}, dark = {} }}", string(light), string(dark))
            }
        },
        ("font", "family") => string(&c.font.family),
        ("font", "size") => c.font.size.to_string(),
        ("font", "fallback") => {
            let names: Vec<String> = c.font.fallback.iter().map(|n| string(n)).collect();
            format!("[{}]", names.join(", "))
        }
        ("font", "cell_height") => c.font.cell_height.to_string(),
        ("font", "thicken") => c.font.thicken.to_string(),
        ("text", "minimum_contrast") => c.text.minimum_contrast.to_string(),
        ("text", "bold_is_bright") => c.text.bold_is_bright.to_string(),
        ("cursor", "blink") => c.cursor.blink.to_string(),
        ("cursor", "style") => string(cursor_style_name(c.cursor.style)),
        ("window", "tab_position") => string(tab_position_name(c.window.tab_position)),
        ("window", "sidebar_width") => c.window.sidebar_width.to_string(),
        ("window", "unfocused_split_opacity") => c.window.unfocused_split_opacity.to_string(),
        ("window", "unfocused_split_fill") => {
            string(&split_fill_name(c.window.unfocused_split_fill))
        }
        ("window", "background_opacity") => c.window.background_opacity.to_string(),
        ("window", "background_blur") => c.window.background_blur.to_string(),
        ("window", "restore") => string(restore_name(c.window.restore)),
        ("shell", "integration") => c.shell.integration.to_string(),
        ("selection", "copy_on_select") => c.selection.copy_on_select.to_string(),
        ("keyboard", "macos_text_editing") => c.keyboard.macos_text_editing.to_string(),
        _ => unreachable!("no template value for {section}.{key}"),
    }
}

/// `window.unfocused_split_fill` 的值：`"#rrggbb"`（大小写都行）或 `"background"`。
fn parse_split_fill(text: &str) -> Option<SplitFill> {
    if text == "background" {
        return Some(SplitFill::Background);
    }
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some(SplitFill::Color(sotty_core::Rgb {
        r: byte(0)?,
        g: byte(2)?,
        b: byte(4)?,
    }))
}

/// `window.unfocused_split_fill` 在配置文件里的写法（不带引号）。
fn split_fill_name(fill: SplitFill) -> String {
    match fill {
        SplitFill::Background => "background".to_owned(),
        SplitFill::Color(c) => format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b),
    }
}

/// `[cursor] style` 在配置文件里的写法。
pub fn cursor_style_name(style: CursorShape) -> &'static str {
    match style {
        CursorShape::Block => "block",
        CursorShape::Bar => "bar",
        CursorShape::Underline => "underline",
    }
}

/// `[window] tab_position` 在配置文件里的写法。
pub fn restore_name(mode: RestoreMode) -> &'static str {
    match mode {
        RestoreMode::System => "system",
        RestoreMode::Never => "never",
        RestoreMode::Always => "always",
    }
}

pub fn tab_position_name(placement: TabPlacement) -> &'static str {
    match placement {
        TabPlacement::Top => "top",
        TabPlacement::Left => "left",
        TabPlacement::Right => "right",
    }
}

/// TOML 的基本字符串（双引号）。
pub(crate) fn toml_string(s: &str) -> String {
    let mut out = String::from('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 配置文件不存在时写出模板（已经有了就不动它）。返回是否新写了文件。模板先写进同目录的
/// 临时文件，再放到 `path`（sotty-import 的 `write::install_new`）：编辑器和热重载不会读到写了
/// 一半的模板。临时文件以点开头、不以 `.toml` 结尾，热重载不理它。
/// 那里已经有东西、但不是能打开的普通文件（坏掉的符号链接、目录）时返回错误，原因写成给
/// 用户看的话：交给文本编辑器之前就要知道，`open` 失败只能在后台发现。
pub fn create_template(path: &Path) -> std::io::Result<bool> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match sotty_import::write::install_new(path, template().as_bytes()) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_file() => Ok(false),
                Ok(_) => Err(std::io::Error::other("it is not a regular file")),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(
                    std::io::Error::other("it is a symbolic link to a file that does not exist"),
                ),
                Err(err) => Err(err),
            }
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {

    /// 设置窗口按 [`limits`] 限制控件，解析按常量和 match 检查：两边要一致。范围两端能用，
    /// 往外一步有问题；列出的字符串都能用，别的不行。
    #[test]
    fn limits_match_what_parsing_accepts() {
        let problems = |section: &str, field: &str, value: &str| {
            parse(&format!("[{section}]\n{field} = {value}\n")).problems
        };
        for &(key, limits) in LIMITS {
            let (section, field) = key.split_once('.').unwrap();
            assert!(
                KNOWN
                    .iter()
                    .any(|(name, keys)| *name == section && keys.contains(&field)),
                "`{key}` is not a known key"
            );
            match limits {
                Limits::Number { min, max, step } => {
                    assert!(min < max && step > 0.0 && step <= max - min, "{key}");
                    for ok in [min, max] {
                        assert_eq!(problems(section, field, &ok.to_string()), [] as [String; 0]);
                    }
                    for bad in [min - step, max + step] {
                        assert!(
                            !problems(section, field, &bad.to_string()).is_empty(),
                            "{key} = {bad}"
                        );
                    }
                }
                Limits::OneOf(values) => {
                    for value in values {
                        assert_eq!(
                            problems(section, field, &format!("\"{value}\"")),
                            [] as [String; 0]
                        );
                    }
                    assert!(!problems(section, field, "\"nowhere\"").is_empty(), "{key}");
                }
            }
        }
        let names =
            [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right].map(tab_position_name);
        let Some(Limits::OneOf(values)) = limits("window.tab_position") else {
            panic!("window.tab_position has no values");
        };
        assert_eq!(values, names);
        let names =
            [CursorShape::Block, CursorShape::Bar, CursorShape::Underline].map(cursor_style_name);
        let Some(Limits::OneOf(values)) = limits("cursor.style") else {
            panic!("cursor.style has no values");
        };
        assert_eq!(values, names);
        assert_eq!(limits("font.family"), None);
        assert_eq!(limits("size"), None);
    }

    /// 不写死哪些键是顶层的值：去掉注释的模板里，[`KNOWN`] 的每个名字都要出现。是表（`[font]`
    /// 这样的节，或者 `theme = { light, dark }` 这样的内联表）时，下面的每个键也要有。
    /// `[colors]` 例外：它下面是整张主题表，模板只用一段注释说明。
    #[test]
    fn the_template_covers_every_setting() {
        let table: toml::Table = toml::from_str(&render_template(false)).unwrap();
        for &(name, keys) in KNOWN {
            if name == "colors" {
                assert!(!table.contains_key(name));
                assert!(template().contains("[colors.terminal]"));
                continue;
            }
            let value = table
                .get(name)
                .unwrap_or_else(|| panic!("`{name}` is missing"));
            if let toml::Value::Table(section) = value {
                for key in keys {
                    assert!(section.contains_key(*key), "`{name}.{key}` is missing");
                }
                assert_eq!(section.len(), keys.len(), "`{name}`: {section:?}");
            }
        }
        assert_eq!(table.len(), KNOWN.len() - 1, "{table:?}");
    }

    #[test]
    fn the_template_spells_out_the_defaults() {
        // 原样：全部注释掉，等于没写。
        let loaded = parse(&template());
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        // 去掉注释：每一项都是默认值，没有问题。
        let uncommented = render_template(false);
        let loaded = parse(&uncommented);
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        assert_eq!(loaded.config, Config::default(), "{uncommented}");
        assert!(uncommented.contains("theme = { light = \"Sotty Light\", dark = \"Sotty Dark\" }"));
        assert!(uncommented.contains("\n[window]\n"));
    }

    /// sotty-import 的设置窗口导入要往这个模板里填值，它的测试用的是一份拷贝。模板改了，
    /// 把新的内容拷过去，再跑 sotty-import 的测试。
    #[test]
    fn sotty_import_has_the_current_template() {
        let copy = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../sotty-import/tests/fixtures/settings/sotty-template.toml");
        assert_eq!(std::fs::read_to_string(copy).unwrap(), template());
    }

    #[test]
    fn template_strings_round_trip() {
        for s in ["Menlo", "a \"b\" \\ c", "tab\there", "Sotty Light"] {
            let table: toml::Table = toml::from_str(&format!("k = {}", toml_string(s))).unwrap();
            assert_eq!(table["k"].as_str(), Some(s));
        }
    }

    #[test]
    fn create_template_refuses_what_an_editor_cannot_open() {
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("config.toml");
        std::os::unix::fs::symlink(tmp.path().join("gone.toml"), &link).unwrap();
        let err = create_template(&link).unwrap_err();
        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert!(
            !tmp.path().join("gone.toml").exists(),
            "does not follow the link"
        );
        let dir = tmp.path().join("dir.toml");
        std::fs::create_dir(&dir).unwrap();
        let err = create_template(&dir).unwrap_err();
        assert!(err.to_string().contains("not a regular file"), "{err}");
        // 指向普通文件的链接照常用
        let real = tmp.path().join("real.toml");
        std::fs::write(&real, "").unwrap();
        let ok = tmp.path().join("ok.toml");
        std::os::unix::fs::symlink(&real, &ok).unwrap();
        assert!(!create_template(&ok).unwrap());
    }

    /// 模板经同目录的临时文件写出：写完只剩配置文件；上次崩溃留下的同名临时文件不挡路，也不去动它。
    #[test]
    fn create_template_leaves_no_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let leftover = tmp.path().join(format!(
            ".config.toml.sotty-import-{}-1",
            std::process::id()
        ));
        std::fs::write(&leftover, "half").unwrap();
        let names = || {
            let mut v: Vec<_> = std::fs::read_dir(tmp.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            v.sort();
            v
        };
        let expected = [
            leftover.file_name().unwrap().to_str().unwrap().to_owned(),
            "config.toml".to_owned(),
        ];
        assert!(create_template(&path).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), template());
        assert_eq!(names(), expected);
        assert_eq!(std::fs::read_to_string(&leftover).unwrap(), "half");
        // 已经有配置：临时文件写了也要删掉
        assert!(!create_template(&path).unwrap());
        assert_eq!(names(), expected);
    }

    #[test]
    fn create_template_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("sotty/config.toml");
        assert!(create_template(&path).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), template());
        std::fs::write(&path, "theme = \"Mine\"\n").unwrap();
        assert!(!create_template(&path).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "theme = \"Mine\"\n"
        );
    }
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
        // 重载时整份不可用要报 Err，调用方保留旧配置。
        assert!(parse_text("[font\nfamily = 1", &Config::default(), KEEP_PREVIOUS).is_err());
    }

    /// 类型错只影响那一项：键多了以后，写错一个不能把字体之类的设置全冲掉（sotty-shell §9.1）。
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

    /// 分屏的失焦变暗（splits.md §1）：默认 0.7、黑色；透明度夹到 0.15–1；颜色只认
    /// "#rrggbb" 和 "background"，写错时启动用默认值、重载保留旧值。
    #[test]
    fn split_dimming_settings() {
        let defaults = Config::default().window;
        assert_eq!(defaults.unfocused_split_opacity, 0.7);
        assert_eq!(
            defaults.unfocused_split_fill,
            SplitFill::Color(sotty_core::Rgb { r: 0, g: 0, b: 0 })
        );

        let read = |text: &str| {
            let loaded = parse(&format!("[window]\n{text}\n"));
            (loaded.config.window, loaded.problems)
        };
        let (w, problems) =
            read("unfocused_split_opacity = 0.5\nunfocused_split_fill = \"#1E2a3b\"");
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(w.unfocused_split_opacity, 0.5);
        assert_eq!(
            w.unfocused_split_fill,
            SplitFill::Color(sotty_core::Rgb {
                r: 0x1e,
                g: 0x2a,
                b: 0x3b
            })
        );
        let (w, _) = read("unfocused_split_fill = \"background\"\nunfocused_split_opacity = 1");
        assert_eq!(w.unfocused_split_fill, SplitFill::Background);
        assert_eq!(w.unfocused_split_opacity, 1.0);

        // 超出范围夹进来，不是回到默认值
        for (text, want) in [("0.05", 0.15), ("2", 1.0)] {
            let (w, problems) = read(&format!("unfocused_split_opacity = {text}"));
            assert_eq!(w.unfocused_split_opacity, want, "{text}");
            assert_eq!(problems.len(), 1, "{problems:?}");
        }
        let (w, problems) = read("unfocused_split_opacity = nan");
        assert_eq!(w.unfocused_split_opacity, 0.7);
        assert_eq!(problems.len(), 1, "{problems:?}");

        for bad in [
            "red",
            "#12345",
            "#1234567",
            "#gg0000",
            "Background",
            "000000",
        ] {
            let (w, problems) = read(&format!("unfocused_split_fill = \"{bad}\""));
            assert_eq!(
                w.unfocused_split_fill, defaults.unfocused_split_fill,
                "{bad}"
            );
            assert_eq!(problems.len(), 1, "{bad}: {problems:?}");
            assert!(problems[0].contains("unfocused_split_fill"), "{problems:?}");
        }

        // 重载时写错：保留之前生效的值
        let mut previous = Config::default();
        previous.window.unfocused_split_fill = SplitFill::Background;
        previous.window.unfocused_split_opacity = 0.4;
        let reloaded = parse_text(
            "[window]\nunfocused_split_fill = \"blue\"\nunfocused_split_opacity = \"dim\"\n",
            &previous,
            KEEP_PREVIOUS,
        )
        .unwrap();
        assert_eq!(
            reloaded.config.window.unfocused_split_fill,
            SplitFill::Background
        );
        assert_eq!(reloaded.config.window.unfocused_split_opacity, 0.4);
    }

    /// 透明背景：默认 1（不透明）；超出 0–1 夹到边上并提示；不是数时用默认值，重载时保留旧值。
    #[test]
    fn background_opacity_setting() {
        assert_eq!(Config::default().window.background_opacity, 1.0);
        let read = |text: &str| {
            let loaded = parse(&format!("[window]\nbackground_opacity = {text}\n"));
            (loaded.config.window.background_opacity, loaded.problems)
        };
        for (text, want) in [("0.85", 0.85), ("0", 0.0), ("1", 1.0)] {
            let (got, problems) = read(text);
            assert_eq!(got, want, "{text}");
            assert!(problems.is_empty(), "{text}: {problems:?}");
        }
        for (text, want) in [("-0.5", 0.0), ("1.5", 1.0)] {
            let (got, problems) = read(text);
            assert_eq!(got, want, "{text}");
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(problems[0].contains("background_opacity"), "{problems:?}");
        }
        for bad in ["nan", "inf", "\"half\""] {
            let (got, problems) = read(bad);
            assert_eq!(got, 1.0, "{bad}");
            assert_eq!(problems.len(), 1, "{bad}: {problems:?}");
        }

        let mut previous = Config::default();
        previous.window.background_opacity = 0.8;
        let reloaded = parse_text(
            "[window]\nbackground_opacity = \"clear\"\n",
            &previous,
            KEEP_PREVIOUS,
        )
        .unwrap();
        assert_eq!(reloaded.config.window.background_opacity, 0.8);
    }

    /// 背景模糊默认关；写错类型时重载保留旧值，整节写错也一样。
    #[test]
    fn blur_setting() {
        assert!(!Config::default().window.background_blur);
        let loaded = parse("[window]\nbackground_blur = true\n");
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        assert!(loaded.config.window.background_blur);

        let mut previous = Config::default();
        previous.window.background_blur = true;
        for text in ["[window]\nbackground_blur = \"yes\"\n", "window = 1\n"] {
            let reloaded = parse_text(text, &previous, KEEP_PREVIOUS).unwrap();
            assert!(reloaded.config.window.background_blur, "{text}");
            assert_eq!(
                reloaded.problems.len(),
                1,
                "{text}: {:?}",
                reloaded.problems
            );
        }

        let template = template();
        assert!(
            template.contains("# background_blur = false\n"),
            "{template}"
        );
    }

    /// 会话恢复默认跟系统；不认识的值报出来并用默认值，重载时保留旧值。
    #[test]
    fn restore_setting() {
        assert_eq!(Config::default().window.restore, RestoreMode::System);
        for (text, want) in [
            ("system", RestoreMode::System),
            ("never", RestoreMode::Never),
            ("always", RestoreMode::Always),
        ] {
            let loaded = parse(&format!("[window]\nrestore = \"{text}\"\n"));
            assert!(loaded.problems.is_empty(), "{text}: {:?}", loaded.problems);
            assert_eq!(loaded.config.window.restore, want, "{text}");
        }
        for bad in ["\"sometimes\"", "true"] {
            let loaded = parse(&format!("[window]\nrestore = {bad}\n"));
            assert_eq!(loaded.config.window.restore, RestoreMode::System, "{bad}");
            assert_eq!(loaded.problems.len(), 1, "{bad}: {:?}", loaded.problems);
            assert!(
                loaded.problems[0].contains("restore"),
                "{:?}",
                loaded.problems
            );
        }

        let mut previous = Config::default();
        previous.window.restore = RestoreMode::Never;
        let reloaded =
            parse_text("[window]\nrestore = \"often\"\n", &previous, KEEP_PREVIOUS).unwrap();
        assert_eq!(reloaded.config.window.restore, RestoreMode::Never);

        assert!(template().contains("# restore = \"system\"\n"));
    }

    /// 玻璃侧栏 2026-10-25 删了：旧配置里的 `window.sidebar_glass` 照别的不认识的键报出来，
    /// 用户知道这一项没了；其余的设置照常生效。模板里也没有它。
    #[test]
    fn the_removed_sidebar_glass_is_an_unknown_key() {
        let loaded = parse("[window]\nsidebar_glass = false\nbackground_blur = true\n");
        assert_eq!(
            loaded.problems,
            ["unknown key `window.sidebar_glass` is ignored"]
        );
        assert!(loaded.config.window.background_blur);
        assert!(!template().contains("sidebar_glass"));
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

    /// 超出范围的值，问题挂在这一项上（设置窗口显示在这一行下面），不沾别的项。
    #[test]
    fn an_out_of_range_value_is_a_problem_of_its_own_key() {
        for (key, value) in [
            ("font.size", "900"),
            ("font.cell_height", "3"),
            ("text.minimum_contrast", "0.5"),
            ("window.sidebar_width", "1000"),
            ("window.unfocused_split_opacity", "0"),
            ("window.background_opacity", "1.5"),
            ("window.background_opacity", "-1"),
        ] {
            let (section, field) = key.split_once('.').unwrap();
            let text = format!("[{section}]\n{field} = {value}\n");
            let checked = parse_checked(&text).unwrap();
            let keys: Vec<&str> = checked.problems.iter().map(|p| p.key.as_str()).collect();
            assert_eq!(keys, [key], "{text}");
            assert!(checked.problems[0].text.starts_with(key), "{text}");
            assert_eq!(parse(&text).problems.len(), 1, "{text}");
        }
    }

    #[test]
    fn reload_keeps_the_old_config_only_when_the_file_is_unusable() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[font\n").unwrap();
        let old = Config::default();
        let Reloaded::Unusable(err) = reload(&path, &old) else {
            panic!("syntax error must keep the old config")
        };
        assert!(err[0].starts_with(&path.display().to_string()), "{err:?}");
        std::fs::write(&path, "[font]\nsize = \"x\"\n").unwrap();
        let Reloaded::Loaded(loaded) = reload(&path, &old) else {
            panic!()
        };
        assert_eq!(loaded.problems.len(), 1);
        // 编辑器先截断再写，读在中间：当作不可用，不退回默认值
        std::fs::write(&path, "").unwrap();
        assert_eq!(reload(&path, &old), Reloaded::Empty);
        // 删掉配置文件就是要默认值
        std::fs::remove_file(&path).unwrap();
        let Reloaded::Loaded(loaded) = reload(&path, &old) else {
            panic!()
        };
        assert_eq!(loaded.config, Config::default());
    }

    /// 重载时写错的项保留正在用的值；没写的项回到默认值；说明也跟着变。
    #[test]
    fn reload_keeps_the_previous_value_of_a_bad_key() {
        let mut old = Config::default();
        old.font.size = 16.0;
        old.font.family = "Iosevka".into();
        old.window.tab_position = TabPlacement::Left;
        old.theme = ThemeSpec::System {
            light: "Nord Light".into(),
            dark: "Nord".into(),
        };
        old.text.bold_is_bright = true;
        let loaded = parse_text(
            "theme = { light = 1, dark = \"Dracula\" }\ntext = 3\n\
             [font]\nsize = \"big\"\n[window]\ntab_position = \"bottom\"\n",
            &old,
            KEEP_PREVIOUS,
        )
        .unwrap();
        let c = &loaded.config;
        assert_eq!(c.font.size, 16.0, "bad: keeps the old value");
        assert_eq!(c.font.family, "Menlo", "absent: back to the default");
        assert_eq!(c.window.tab_position, TabPlacement::Left);
        assert_eq!(
            c.theme,
            ThemeSpec::System {
                light: "Nord Light".into(),
                dark: "Dracula".into()
            }
        );
        assert!(
            c.text.bold_is_bright,
            "a bad section keeps all its old values"
        );
        assert_eq!(loaded.problems.len(), 4, "{:?}", loaded.problems);
        assert!(
            loaded
                .problems
                .iter()
                .all(|p| p.ends_with("keeping the previous value")
                    || p.ends_with("keeping the previous values for it")),
            "{:?}",
            loaded.problems
        );
        // 启动时同样的错换成默认值
        let fresh = parse("[font]\nsize = \"big\"\n");
        assert_eq!(fresh.config.font.size, 13.0);
        assert!(fresh.problems[0].ends_with("using the default"));
    }

    /// 还没接上的设置写了非默认值才提示；写成默认值或者不写都不提示。
    #[test]
    fn startup_and_reload_word_the_same_problem_the_same_key() {
        let text = "[font]\nsize = \"big\"\n[window]\nsidebar_width = \"wide\"\n";
        let startup = parse(text).problems;
        let reload = parse_text(text, &Config::default(), KEEP_PREVIOUS)
            .unwrap()
            .problems;
        assert_eq!(startup.len(), 2, "{startup:?}");
        assert_ne!(startup, reload, "the tails differ");
        assert_eq!(problem_keys(&startup), problem_keys(&reload));
        assert!(!problem_keys(&startup)[0].contains("using"), "{startup:?}");
        // 别的问题原样保留
        let other = vec!["theme `x` was not found; using Sotty Dark".to_owned()];
        assert_eq!(problem_keys(&other), other);
    }

    #[test]
    fn cursor_blink_defaults_on_and_falls_back_when_mistyped() {
        assert!(Config::default().cursor.blink);
        assert!(!parse("[cursor]\nblink = false\n").config.cursor.blink);
        // 写错类型：启动时用默认值，重载时保留旧值
        let bad = parse("[cursor]\nblink = \"no\"\n");
        assert!(bad.config.cursor.blink);
        assert_eq!(bad.problems.len(), 1, "{:?}", bad.problems);
        assert!(
            bad.problems[0].contains("cursor.blink"),
            "{:?}",
            bad.problems
        );
        let mut old = Config::default();
        old.cursor.blink = false;
        let reloaded = parse_text("[cursor]\nblink = 1\n", &old, KEEP_PREVIOUS).unwrap();
        assert!(!reloaded.config.cursor.blink, "keeps the previous value");
        let reloaded = parse_text("cursor = 1\n", &old, KEEP_PREVIOUS).unwrap();
        assert!(!reloaded.config.cursor.blink, "a bad section keeps it too");
        // 不认识的键照常提示
        assert_eq!(parse("[cursor]\nblinking = true\n").problems.len(), 1);
    }

    #[test]
    fn cursor_style_defaults_to_block_and_falls_back_when_wrong() {
        assert_eq!(Config::default().cursor.style, CursorShape::Block);
        for (text, want) in [
            ("block", CursorShape::Block),
            ("bar", CursorShape::Bar),
            ("underline", CursorShape::Underline),
        ] {
            let loaded = parse(&format!("[cursor]\nstyle = \"{text}\"\n"));
            assert_eq!(loaded.config.cursor.style, want, "{text}");
            assert_eq!(loaded.problems, [] as [String; 0]);
        }
        // 不认识的值、写错类型：启动时用默认值，重载时保留旧值
        for text in ["style = \"beam\"\n", "style = 1\n"] {
            let bad = parse(&format!("[cursor]\n{text}"));
            assert_eq!(bad.config.cursor.style, CursorShape::Block, "{text}");
            assert_eq!(bad.problems.len(), 1, "{:?}", bad.problems);
            assert!(
                bad.problems[0].contains("cursor.style"),
                "{:?}",
                bad.problems
            );
            let mut old = Config::default();
            old.cursor.style = CursorShape::Bar;
            let reloaded = parse_text(&format!("[cursor]\n{text}"), &old, KEEP_PREVIOUS).unwrap();
            assert_eq!(reloaded.config.cursor.style, CursorShape::Bar, "{text}");
            // 只有这一项坏，同一节的 blink 照常读
            let mixed = parse(&format!("[cursor]\nblink = false\n{text}"));
            assert!(!mixed.config.cursor.blink, "{text}");
        }
    }

    #[test]
    fn shell_integration_defaults_on_and_falls_back_when_mistyped() {
        assert!(Config::default().shell.integration);
        assert!(
            !parse("[shell]\nintegration = false\n")
                .config
                .shell
                .integration
        );
        let bad = parse("[shell]\nintegration = \"off\"\n");
        assert!(bad.config.shell.integration);
        assert_eq!(bad.problems.len(), 1, "{:?}", bad.problems);
        assert!(bad.problems[0].contains("shell.integration"), "{bad:?}");
        let mut old = Config::default();
        old.shell.integration = false;
        let reloaded = parse_text("[shell]\nintegration = 0\n", &old, KEEP_PREVIOUS).unwrap();
        assert!(
            !reloaded.config.shell.integration,
            "keeps the previous value"
        );
        let reloaded = parse_text("shell = 1\n", &old, KEEP_PREVIOUS).unwrap();
        assert!(
            !reloaded.config.shell.integration,
            "a bad section keeps it too"
        );
        assert_eq!(parse("[shell]\nintegrate = true\n").problems.len(), 1);
    }

    /// `[keyboard] macos_text_editing` 默认开；写错类型时报问题、用默认值，重载时保留旧值，
    /// 整节写错也一样。
    #[test]
    fn macos_text_editing_defaults_on_and_falls_back_when_mistyped() {
        assert!(Config::default().keyboard.macos_text_editing);
        let off = parse("[keyboard]\nmacos_text_editing = false\n");
        assert!(!off.config.keyboard.macos_text_editing);
        assert!(off.problems.is_empty(), "{:?}", off.problems);
        let bad = parse("[keyboard]\nmacos_text_editing = \"no\"\n");
        assert!(bad.config.keyboard.macos_text_editing);
        assert_eq!(bad.problems.len(), 1, "{:?}", bad.problems);
        assert!(
            bad.problems[0].contains("keyboard.macos_text_editing"),
            "{bad:?}"
        );
        let mut old = Config::default();
        old.keyboard.macos_text_editing = false;
        for text in ["[keyboard]\nmacos_text_editing = 0\n", "keyboard = 1\n"] {
            let reloaded = parse_text(text, &old, KEEP_PREVIOUS).unwrap();
            assert!(!reloaded.config.keyboard.macos_text_editing, "{text}");
        }
        assert_eq!(parse("[keyboard]\ntext_editing = true\n").problems.len(), 1);
    }

    #[test]
    fn copy_on_select_defaults_off_and_falls_back_when_mistyped() {
        assert!(!Config::default().selection.copy_on_select);
        let on = parse("[selection]\ncopy_on_select = true\n");
        assert!(on.config.selection.copy_on_select);
        assert!(on.problems.is_empty(), "{:?}", on.problems);
        let bad = parse("[selection]\ncopy_on_select = \"yes\"\n");
        assert!(!bad.config.selection.copy_on_select);
        assert_eq!(bad.problems.len(), 1, "{:?}", bad.problems);
        assert!(
            bad.problems[0].contains("selection.copy_on_select"),
            "{bad:?}"
        );
        let mut old = Config::default();
        old.selection.copy_on_select = true;
        let reloaded =
            parse_text("[selection]\ncopy_on_select = 1\n", &old, KEEP_PREVIOUS).unwrap();
        assert!(
            reloaded.config.selection.copy_on_select,
            "keeps the previous value"
        );
        let reloaded = parse_text("selection = 1\n", &old, KEEP_PREVIOUS).unwrap();
        assert!(
            reloaded.config.selection.copy_on_select,
            "a bad section keeps it too"
        );
        assert_eq!(parse("[selection]\ncopy = true\n").problems.len(), 1);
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

    /// 复查发现：配置文件的路径是 FIFO 时，之前的 File::open 会一直阻塞，Sotty 启动卡死。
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
    #[cfg(unix)]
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
            Some(PathBuf::from("/x/cfg/sotty/config.toml"))
        );
        // 相对路径和空串按 XDG 规范忽略。
        for xdg in ["cfg", ""] {
            assert_eq!(
                path_from(os(xdg), os("/home/u")),
                Some(PathBuf::from("/home/u/.config/sotty/config.toml")),
                "{xdg:?}"
            );
        }
        assert_eq!(
            path_from(None, os("/home/u")),
            Some(PathBuf::from("/home/u/.config/sotty/config.toml"))
        );
        assert_eq!(path_from(None, None), None);
    }

    /// `sotty import` 写文件的目录和这里读配置的目录要是同一个。
    #[test]
    fn import_takes_the_same_font_sizes() {
        assert_eq!(
            sotty_import::FONT_SIZE,
            f64::from(MIN_FONT_SIZE)..=f64::from(MAX_FONT_SIZE)
        );
    }

    #[test]
    fn import_writes_where_sotty_reads() {
        let os = |s: &str| Some(std::ffi::OsString::from(s));
        for (xdg, home) in [
            (os("/x/cfg"), os("/home/u")),
            (os("cfg"), os("/home/u")),
            (os(""), os("/home/u")),
            (None, os("/home/u")),
            (None, None),
        ] {
            assert_eq!(
                sotty_import::config_dir(xdg.as_deref(), home.as_deref())
                    .map(|d| d.join("config.toml")),
                path_from(xdg.clone(), home.clone()),
                "{xdg:?} {home:?}"
            );
        }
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

#[cfg(test)]
mod shortcut_tests {
    use super::*;
    use crate::commands::Action;
    use crate::shortcuts::Snapshot;
    use sotty_core::{Key, Modifiers};

    #[test]
    fn shortcuts_load_with_explicit_unbind_and_alternatives() {
        let loaded = parse(
            "[shortcuts]\nnew_tab=['cmd+d','ctrl+t']\nsplit_right=[]\nrestart=['ctrl+cmd+r']",
        );
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        let snapshot = Snapshot::compile(loaded.config.shortcuts, true).unwrap();
        assert_eq!(
            snapshot.lookup(Key::Char('d'), Modifiers::SUPER),
            Some(Action::NewTab)
        );
        assert_eq!(snapshot.lookup(Key::Char('t'), Modifiers::SUPER), None);
        assert_eq!(snapshot.bindings("split_right"), Some([].as_slice()));
    }

    #[test]
    fn shortcuts_invalid_reload_keeps_mapping_and_keyboard_but_applies_other_settings() {
        let old =
            parse("[keyboard]\nmacos_text_editing=false\n[shortcuts]\nnew_tab=['cmd+left']").config;
        let loaded = parse_text("[font]\nsize=17\n[keyboard]\nmacos_text_editing=true\n[shortcuts]\nnew_tab=['cmd+left']", &old, KEEP_PREVIOUS).unwrap();
        assert!(!loaded.problems.is_empty());
        assert_eq!(loaded.config.shortcuts, old.shortcuts);
        assert_eq!(loaded.config.keyboard, old.keyboard);
        assert_eq!(loaded.config.font.size, 17.0);
    }

    #[test]
    fn shortcuts_invalid_startup_is_wholly_default() {
        for text in [
            "shortcuts=1",
            "[shortcuts]\nnew_tab=['cmd+d']",
            "[shortcuts]\nunknown=[]",
            "[shortcuts]\nnew_tab=[1]",
        ] {
            let loaded = parse(text);
            assert!(!loaded.problems.is_empty(), "{text}");
            assert_eq!(loaded.config.shortcuts, Config::default().shortcuts);
            assert_eq!(loaded.config.keyboard, Config::default().keyboard);
        }
    }

    #[test]
    fn shortcuts_removing_section_restores_defaults_on_reload() {
        let old = parse("[shortcuts]\nnew_tab=[]").config;
        let loaded = parse_text("# defaults again\n", &old, KEEP_PREVIOUS).unwrap();
        assert_eq!(loaded.config.shortcuts, Config::default().shortcuts);
        assert!(loaded.problems.is_empty());
    }
}
