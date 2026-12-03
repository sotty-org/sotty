//! 主题文件（TOML）→ [`Theme`]。schema 见 docs/research/theming.md §10.2：
//!
//! - `[meta]`：`name`、`appearance`（省略时按背景亮度判断）；
//! - `[terminal]`：`foreground`、`background`、16 色 `palette` 必填，其余可省；16–255 号色写在
//!   `indexed = { 16 = "#…" }`；
//! - `[ui]` 全部可省，缺的从 `[terminal]` 推导。推导出的颜色要过对比度测试，不够就往白（深色主题）
//!   或黑（浅色主题）方向调亮度；主题里明确写的颜色不动，对比度不够只记一条问题。
//!
//! 宽松解析（和 config.toml 的约定一致）：只有 TOML 语法错、`[terminal]` 的必填项缺失或写错才整份失败；
//! 可选项写错（退回推导值）、不认识的键、明确写的颜色对比度不够，都记成 [`ThemeProblem`]，主题照常生效。
//! 问题的 `path` 是相对路径（`terminal.palette[3]`、`ui.accent`），前缀由 app 加。
//!
//! 覆盖项（`config.toml` 的 `[colors]`）见 [`ThemeOverrides`]，先合并再推导，覆盖了背景，推导色也跟着变。

use std::collections::BTreeMap;
use std::fmt;

use sotty_core::Rgb;
use toml::{Table, Value};

use super::{Appearance, TerminalColors, Theme, UiColors, contrast};
use crate::ui::Rgba;

/// 主题的一个问题：`path` 是出错的键，例如 `terminal.palette[3]`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeProblem {
    pub path: String,
    pub message: String,
}

/// 整份主题不能用：TOML 语法错，或者 `[terminal]` 的必填项缺失、写错
pub type ThemeError = ThemeProblem;

impl fmt::Display for ThemeProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            write!(f, "{}", self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

impl std::error::Error for ThemeProblem {}

fn problem(path: impl Into<String>, message: impl Into<String>) -> ThemeProblem {
    ThemeProblem {
        path: path.into(),
        message: message.into(),
    }
}

/// "#rrggbb"、"#rgb"，`alpha` 时还认 "#rrggbbaa"；# 可省
fn parse_color(path: &str, v: &Value, alpha: bool) -> Result<Rgba, ThemeProblem> {
    let s = v
        .as_str()
        .ok_or_else(|| problem(path, "should be a color like \"#rrggbb\""))?;
    let hex = s.strip_prefix('#').unwrap_or(s);
    let bad = || {
        problem(
            path,
            format!(
                "{s:?} is not a color, use #rrggbb{}",
                if alpha { " or #rrggbbaa" } else { "" }
            ),
        )
    };
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
    let nib = |i: usize| u8::from_str_radix(&hex[i..i + 1], 16).unwrap() * 17;
    match hex.len() {
        6 => Ok(Rgba::rgb(byte(0), byte(2), byte(4))),
        3 => Ok(Rgba::rgb(nib(0), nib(1), nib(2))),
        8 if alpha => Ok(Rgba::new(byte(0), byte(2), byte(4), byte(6))),
        _ => Err(bad()),
    }
}

fn rgb(c: Rgba) -> Rgb {
    Rgb::new(c.r, c.g, c.b)
}

fn rgba(c: Rgb) -> Rgba {
    Rgba::rgb(c.r, c.g, c.b)
}

/// `[ui]` 的键。`close_hover_background` 只给自带主题保持原来的颜色用，不写进给用户的 schema
const UI_KEYS: [&str; 17] = [
    "chrome_background",
    "chrome_background_inactive",
    "tab_active_background",
    "tab_hover_background",
    "close_hover_background",
    "text",
    "text_dim",
    "border",
    "accent",
    "status_blocked",
    "status_done",
    "status_error",
    "overlay_background",
    "overlay_border",
    "overlay_text",
    "find_match_background",
    "find_current_background",
];

/// `config.toml` 的 `[colors]`：键和主题文件的 `[terminal]`、`[ui]` 相同，全部可省。
/// `palette` 写成"下标 → 颜色"的表（`palette = { 4 = "#5c8aff" }`），下标 0–255
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThemeOverrides {
    pub terminal: TerminalOverrides,
    /// `[ui]` 的键 → 颜色
    pub ui: BTreeMap<String, Rgba>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalOverrides {
    pub foreground: Option<Rgb>,
    pub background: Option<Rgb>,
    pub cursor: Option<Rgb>,
    pub cursor_text: Option<Rgb>,
    pub selection_background: Option<Rgb>,
    pub selection_foreground: Option<Rgb>,
    pub link_foreground: Option<Rgb>,
    /// 下标 0–255
    pub palette: BTreeMap<u8, Rgb>,
}

impl ThemeOverrides {
    /// 宽松解析 `[colors]` 表：写错的项跳过、记成问题，其余照用
    pub fn from_table(t: &Table) -> (ThemeOverrides, Vec<ThemeProblem>) {
        let mut out = ThemeOverrides::default();
        let mut problems = Vec::new();
        for (k, v) in t {
            match (k.as_str(), v.as_table()) {
                ("terminal", Some(t)) => out.terminal.read(t, true, &mut problems),
                ("ui", Some(t)) => read_ui(t, &mut out.ui, &mut problems),
                ("terminal" | "ui", None) => {
                    problems.push(problem(k.as_str(), "should be a table"))
                }
                _ => problems.push(problem(k.as_str(), "unknown key is ignored")),
            }
        }
        (out, problems)
    }
}

impl TerminalOverrides {
    /// `palette_table`：palette 写成下标表（覆盖项）；否则是 16 个颜色的数组（主题文件）。
    /// 主题文件的 16–255 号色写在 `indexed` 表里
    fn read(&mut self, t: &Table, palette_table: bool, problems: &mut Vec<ThemeProblem>) {
        for (k, v) in t {
            let path = format!("terminal.{k}");
            let mut set = |slot: &mut Option<Rgb>| match parse_color(&path, v, false) {
                Ok(c) => *slot = Some(rgb(c)),
                Err(p) => problems.push(p),
            };
            match k.as_str() {
                "foreground" => set(&mut self.foreground),
                "background" => set(&mut self.background),
                "cursor" => set(&mut self.cursor),
                "cursor_text" => set(&mut self.cursor_text),
                "selection_background" => set(&mut self.selection_background),
                "selection_foreground" => set(&mut self.selection_foreground),
                "link_foreground" => set(&mut self.link_foreground),
                "palette" if !palette_table => {
                    let Some(a) = v.as_array() else {
                        problems.push(problem(&path, "should be a list of 16 colors"));
                        continue;
                    };
                    if a.len() != 16 {
                        problems.push(problem(
                            &path,
                            format!("should have 16 colors, not {}", a.len()),
                        ));
                        continue;
                    }
                    for (i, c) in a.iter().enumerate() {
                        match parse_color(&format!("{path}[{i}]"), c, false) {
                            Ok(c) => {
                                self.palette.insert(i as u8, rgb(c));
                            }
                            Err(p) => problems.push(p),
                        }
                    }
                }
                "palette" | "indexed" => {
                    let lo = if k == "palette" { 0 } else { 16 };
                    let Some(t) = v.as_table() else {
                        problems.push(problem(&path, "should be a table of index to color"));
                        continue;
                    };
                    for (i, c) in t {
                        let path = format!("{path}.{i}");
                        let Some(n) = i.parse::<u16>().ok().filter(|n| (lo..256).contains(n))
                        else {
                            problems.push(problem(&path, format!("index should be {lo} to 255")));
                            continue;
                        };
                        match parse_color(&path, c, false) {
                            Ok(c) => {
                                self.palette.insert(n as u8, rgb(c));
                            }
                            Err(p) => problems.push(p),
                        }
                    }
                }
                _ => problems.push(problem(&path, "unknown key is ignored")),
            }
        }
    }

    fn merge(&mut self, o: &TerminalOverrides) {
        let pick = |a: &mut Option<Rgb>, b: Option<Rgb>| {
            if b.is_some() {
                *a = b;
            }
        };
        pick(&mut self.foreground, o.foreground);
        pick(&mut self.background, o.background);
        pick(&mut self.cursor, o.cursor);
        pick(&mut self.cursor_text, o.cursor_text);
        pick(&mut self.selection_background, o.selection_background);
        pick(&mut self.selection_foreground, o.selection_foreground);
        pick(&mut self.link_foreground, o.link_foreground);
        self.palette.extend(&o.palette);
    }
}

fn read_ui(t: &Table, ui: &mut BTreeMap<String, Rgba>, problems: &mut Vec<ThemeProblem>) {
    for (k, v) in t {
        let path = format!("ui.{k}");
        if !UI_KEYS.contains(&k.as_str()) {
            problems.push(problem(&path, "unknown key is ignored"));
            continue;
        }
        match parse_color(&path, v, true) {
            Ok(c) => {
                ui.insert(k.clone(), c);
            }
            Err(p) => problems.push(p),
        }
    }
}

/// 解析主题文件，合并覆盖项，再推导 `[ui]` 缺的颜色
pub(super) fn parse(
    src: &str,
    overrides: &ThemeOverrides,
) -> Result<(Theme, Vec<ThemeProblem>), ThemeError> {
    let doc: Table = src
        .parse()
        .map_err(|e: toml::de::Error| problem("", format!("TOML syntax error: {e}")))?;
    let mut problems = Vec::new();
    let mut name = None;
    let mut appearance = None;
    let mut term = TerminalOverrides::default();
    let mut ui = BTreeMap::new();
    for (k, v) in &doc {
        let Some(t) = v.as_table() else {
            problems.push(problem(k.as_str(), "should be a table, so it is ignored"));
            continue;
        };
        match k.as_str() {
            "meta" => {
                for (mk, mv) in t {
                    let path = format!("meta.{mk}");
                    match (mk.as_str(), mv.as_str()) {
                        ("name", Some(s)) => name = Some(s.to_owned()),
                        ("appearance", Some("dark")) => appearance = Some(Appearance::Dark),
                        ("appearance", Some("light")) => appearance = Some(Appearance::Light),
                        ("name", None) => problems.push(problem(&path, "should be a string")),
                        ("appearance", _) => problems.push(problem(
                            &path,
                            "should be light or dark, guessing from the background",
                        )),
                        _ => problems.push(problem(&path, "unknown key is ignored")),
                    }
                }
            }
            "terminal" => term.read(t, false, &mut problems),
            "ui" => read_ui(t, &mut ui, &mut problems),
            _ => problems.push(problem(k.as_str(), "unknown key is ignored")),
        }
    }
    if name.is_none() {
        problems.push(problem("meta.name", "theme name is missing"));
    }
    // 必填项：缺了或写错都没有可以退回的值，整份主题不能用
    let required = |path: &str, ok: bool| -> Result<(), ThemeError> {
        if ok {
            return Ok(());
        }
        Err(problems
            .iter()
            .find(|p| p.path == path || p.path.starts_with(&format!("{path}[")))
            .cloned()
            .unwrap_or_else(|| problem(path, "is missing")))
    };
    required("terminal.foreground", term.foreground.is_some())?;
    required("terminal.background", term.background.is_some())?;
    required(
        "terminal.palette",
        (0..16).all(|i| term.palette.contains_key(&i)),
    )?;
    term.merge(&overrides.terminal);
    for (k, &c) in &overrides.ui {
        ui.insert(k.clone(), c);
    }
    let mut ansi = [Rgb::default(); 16];
    for (i, c) in ansi.iter_mut().enumerate() {
        *c = term.palette[&(i as u8)];
    }
    let terminal = TerminalColors {
        fg: term.foreground.unwrap(),
        bg: term.background.unwrap(),
        cursor: term.cursor,
        cursor_text: term.cursor_text,
        selection_bg: term.selection_background,
        selection_fg: term.selection_foreground,
        ansi,
        indexed: term.palette.range(16..).map(|(&i, &c)| (i, c)).collect(),
        link: term.link_foreground.unwrap_or(ansi[4]),
    };
    let appearance = appearance.unwrap_or_else(|| Appearance::from_background(terminal.bg));
    let ui = derive_ui(&terminal, appearance, &ui, &mut problems);
    Ok((
        Theme {
            name: name.unwrap_or_default(),
            appearance,
            terminal,
            ui,
        },
        problems,
    ))
}

/// 失焦时活动 tab 和 tab 栏底色至少要有的对比度
const TAB_SEPARATION: f64 = 1.1;

/// 查找高亮推导的不透明度：从 palette[3]（黄）推导。不用 accent：选区色常常也偏蓝，分不开。
/// 匹配淡一些，字照常看得清；当前项浓一些，另有边框
const FIND_MATCH_ALPHA: u8 = 90;
const FIND_CURRENT_ALPHA: u8 = 166;

/// sRGB 空间里从 a 往 b 混 t（0..1）
fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgba::new(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), m(a.a, b.a))
}

/// 和 `bg` 的对比度至少 `min`：不够时往 `toward`（白或黑）方向混，取刚好达标的最小混合比例
pub(crate) fn ensure_contrast(c: Rgba, bg: Rgba, min: f64, toward: Rgba) -> Rgba {
    let ok = |c: Rgba| contrast(rgb(c), rgb(bg)) >= min;
    if ok(c) {
        return c;
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        if ok(mix(c, toward, mid)) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    mix(c, toward, hi)
}

/// `[ui]` 缺的颜色从终端颜色推导（§10.2），推导出的颜色再过对比度测试
fn derive_ui(
    t: &TerminalColors,
    appearance: Appearance,
    given: &BTreeMap<String, Rgba>,
    problems: &mut Vec<ThemeProblem>,
) -> UiColors {
    let (fg, bg) = (rgba(t.fg), rgba(t.bg));
    let (black, white) = (Rgba::rgb(0, 0, 0), Rgba::rgb(255, 255, 255));
    // 先往主题的方向调（深色往白、浅色往黑）；中灰背景往这边到头也不够（#808080 上白字只有 3.9:1），
    // 再试另一边
    let directions = match appearance {
        Appearance::Dark => [white, black],
        Appearance::Light => [black, white],
    };
    let get = |k: &str| given.get(k).copied();
    // text 的原值（明确写的或前景），推导 chrome 和 tab_active 时往它混（§10.2）
    let text0 = get("text").unwrap_or(fg);
    let chrome = get("chrome_background").unwrap_or(match appearance {
        Appearance::Dark => mix(bg, text0, 0.04),
        Appearance::Light => mix(bg, black, 0.04),
    });
    // 活动 tab 的标题画在 tab_active 上，text 对它也要够。tab_active 推导时往 text 混，
    // 所以先用 text 的原值推导 tab_active，再让 text 对它也达标
    let mut tab_active = get("tab_active_background").unwrap_or(mix(chrome, text0, 0.08));
    // 失焦时介于 chrome 和终端背景之间：直接用背景的话，浅色主题失焦时 tab 栏和活动 tab 一样白
    let mut inactive = get("chrome_background_inactive").unwrap_or(mix(chrome, bg, 0.5));
    // 失焦时活动 tab 要认得出来：和失焦底色的对比度至少 1.1。优先调失焦底色（往远离活动 tab 的方向），
    // 活动 tab 的颜色是主题的重点，而且常常已经是纯白或纯黑、没法再拉开；失焦底色是主题写明的才调活动 tab
    if contrast(rgb(tab_active), rgb(inactive)) < TAB_SEPARATION {
        // 先往远离对方的方向调，到头不够（对方已经接近纯白或纯黑）再往另一边
        let separate = |c: Rgba, other: Rgba| -> Option<Rgba> {
            let lighter =
                contrast(rgb(c), Rgb::new(0, 0, 0)) > contrast(rgb(other), Rgb::new(0, 0, 0));
            let dirs = if lighter {
                [white, black]
            } else {
                [black, white]
            };
            dirs.into_iter()
                .map(|d| ensure_contrast(c, other, TAB_SEPARATION, d))
                .find(|&c| contrast(rgb(c), rgb(other)) >= TAB_SEPARATION)
        };
        let derived_inactive = get("chrome_background_inactive").is_none();
        let derived_active = get("tab_active_background").is_none();
        let mut done = false;
        if derived_inactive && let Some(c) = separate(inactive, tab_active) {
            inactive = c;
            done = true;
        }
        if !done
            && derived_active
            && let Some(c) = separate(tab_active, inactive)
        {
            tab_active = c;
            done = true;
        }
        if !done {
            let r = contrast(rgb(tab_active), rgb(inactive));
            let message = if derived_inactive || derived_active {
                format!(
                    "contrast with chrome_background_inactive is only {r:.2} even after adjusting, set ui.tab_active_background or ui.chrome_background_inactive explicitly"
                )
            } else {
                format!(
                    "contrast with chrome_background_inactive is only {r:.2}, the active tab is hard to tell apart when the window is not focused"
                )
            };
            problems.push(problem("ui.tab_active_background", message));
        }
    }
    // 推导的颜色不够就调亮度，两个方向都调不到（要同时压在一深一浅两种背景上）也记一条问题；
    // 明确写的颜色不动，只记问题
    let mut pick = |k: &str, derived: Rgba, on: &[(&str, Rgba)], min: f64| {
        let explicit = get(k);
        let c = explicit.unwrap_or_else(|| {
            let fits = |c: Rgba| on.iter().all(|(_, b)| contrast(rgb(c), rgb(*b)) >= min);
            let tries = directions.map(|dir| {
                on.iter()
                    .fold(derived, |c, (_, b)| ensure_contrast(c, *b, min, dir))
            });
            tries.into_iter().find(|&c| fits(c)).unwrap_or(tries[0])
        });
        for (bg_name, bg) in on {
            let r = contrast(rgb(c), rgb(*bg));
            if r < min {
                let message = if explicit.is_some() {
                    format!("contrast with {bg_name} is only {r:.2}, at least {min} is recommended")
                } else {
                    format!(
                        "contrast with {bg_name} is only {r:.2} even after adjusting, set ui.{k} explicitly"
                    )
                };
                problems.push(problem(format!("ui.{k}"), message));
            }
        }
        c
    };
    // 文字、状态色在失焦时画在 inactive 上，对它也要够
    let on_chrome = [
        ("chrome_background", chrome),
        ("chrome_background_inactive", inactive),
    ];
    let text = pick(
        "text",
        fg,
        &[
            ("chrome_background", chrome),
            ("tab_active_background", tab_active),
            ("chrome_background_inactive", inactive),
        ],
        4.5,
    );
    let text_dim = pick("text_dim", mix(fg, bg, 0.4), &on_chrome, 3.0);
    let accent = pick("accent", rgba(t.ansi[4]), &on_chrome, 3.0);
    let status_blocked = pick("status_blocked", rgba(t.ansi[3]), &on_chrome, 3.0);
    let status_done = pick("status_done", rgba(t.ansi[4]), &on_chrome, 3.0);
    let status_error = pick("status_error", rgba(t.ansi[1]), &on_chrome, 3.0);
    let border = get("border").unwrap_or(mix(chrome, text, 0.18));
    UiColors {
        tab_bar_bg: chrome,
        chrome_inactive_bg: inactive,
        tab_active_bg: tab_active,
        tab_hover_bg: get("tab_hover_background").unwrap_or(mix(chrome, text, 0.06)),
        close_hover_bg: get("close_hover_background").unwrap_or(mix(tab_active, text, 0.10)),
        separator: border,
        text,
        text_dim,
        accent,
        status_blocked,
        status_done,
        status_error,
        overlay_bg: get("overlay_background").unwrap_or(Rgba { a: 240, ..chrome }),
        overlay_border: get("overlay_border").unwrap_or(border),
        overlay_text: get("overlay_text").unwrap_or(text),
        find_match: get("find_match_background").unwrap_or(Rgba {
            a: FIND_MATCH_ALPHA,
            ..rgba(t.ansi[3])
        }),
        find_current: get("find_current_background").unwrap_or(Rgba {
            a: FIND_CURRENT_ALPHA,
            ..rgba(t.ansi[3])
        }),
    }
}
