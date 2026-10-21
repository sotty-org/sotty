//! 设置窗口（`docs/design/settings-window.md`、`docs/research/settings-pages.md`）的状态和逻辑。
//!
//! 界面在 kelp-settings-ui（SwiftUI），只负责画。整个窗口一份状态 JSON（[`SettingsWindow::view`]），
//! 每页一节，给用户看的文案都在这里写好；界面上的操作编成 JSON 事件发回来
//! （[`SettingsWindow::handle`]）。改设置只有一种事件 `{"action":"set","key":…,"value":…}`，
//! Import 页的事件交给 [`ImportPage`]。
//!
//! 设置项的值每次都从配置文件读：文件就是唯一的状态，在编辑器里改了文件，重新推一次状态窗口里
//! 就跟着变。写文件走 [`config_write`]，只改这一个键。

mod import;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use kelp_core::{Appearance, Rgb};
use kelp_import::Env;
use kelp_import::session::display_path;
use kelp_render::theme::{Theme, ThemeOverrides};
use serde_json::{Value, json};

use crate::commands;
use crate::config::{self, Config, Limits, ThemeSpec};
use crate::config_write::{self, SaveError};
use crate::spec::{KeyEquivalent, MenuItemSpec};
use crate::themes;

pub use import::ImportPage;

/// 界面上的操作之后要做什么。
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    /// 状态变了，把 [`SettingsWindow::view`] 交给界面。
    Update,
    /// "Open Settings File"：交给 App，和以前的 ⌘, 一样。
    OpenSettingsFile,
    /// 认不出的事件，什么也不做。
    Ignore,
}

/// 每次打开设置窗口后第一次写配置之前，原文件复制成这个名字（和 config.toml 同一个目录），
/// 覆盖上一份。单键修改不每次备份，名字固定，不会越积越多。
pub const BACKUP_NAME: &str = "config.backup-settings.toml";

pub struct SettingsWindow {
    env: Env,
    /// config.toml。None：HOME 和 XDG_CONFIG_HOME 都没设。
    path: Option<PathBuf>,
    import: ImportPage,
    /// 打开时列出的主题（自带的加用户目录里的）。
    themes: Vec<ThemeEntry>,
    /// 这次打开以后备份过没有。
    backed_up: bool,
    /// 上一次改设置没成功的原因，下一次成功时清掉。
    notice: Option<String>,
}

/// 主题下拉里的一项。
struct ThemeEntry {
    /// 写进配置的名字。
    name: String,
    theme: Theme,
}

impl SettingsWindow {
    /// `path` 是 config.toml（[`config::default_path`]）。Import 页在这里探测来源、做好预览。
    pub fn new(env: Env, path: Option<PathBuf>) -> SettingsWindow {
        let dir = path.as_deref().and_then(Path::parent).map(Path::to_owned);
        let themes = list_themes(dir.as_deref().map(|d| d.join("themes")).as_deref());
        SettingsWindow {
            import: ImportPage::new(env.clone(), dir),
            env,
            path,
            themes,
            backed_up: false,
            notice: None,
        }
    }

    /// 处理界面发来的事件（JSON）。`now` 给 Import 的备份起名。
    pub fn handle(&mut self, json: &str, now: SystemTime) -> Effect {
        let event: Value = serde_json::from_str(json).unwrap_or_default();
        match event["action"].as_str() {
            Some("set") => {
                let Some(key) = event["key"].as_str() else {
                    return Effect::Ignore;
                };
                self.notice = self.set(key, &event["value"]).err();
                Effect::Update
            }
            // 窗口回到前面时：文件可能在编辑器里改过。
            Some("refresh") => Effect::Update,
            _ => self.import.handle(json, now),
        }
    }

    /// 改一项：转成 TOML 片段，合并进配置文件。不认识的键、类型不对、超出范围的值都不写。
    fn set(&mut self, key: &str, value: &Value) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            return Err("Neither XDG_CONFIG_HOME nor HOME is set.".to_owned());
        };
        let snippet = snippet(key, value, &self.themes)
            .ok_or_else(|| format!("Kelp can't set {key} to {value}."))?;
        let backed_up = &mut self.backed_up;
        let result = config_write::set_checked(&path, &snippet, |old, text| {
            // 合并后的全文照启动时的规则再读一遍，这一项有问题就不写。
            let loaded = config::parse_checked(text).map_err(|p| p.join("; "))?;
            if let Some(problem) = problems_about(&loaded.problems, key).next() {
                return Err(problem);
            }
            if let (Some(old), false) = (old, *backed_up) {
                backup(&path, old)?;
                *backed_up = true;
            }
            Ok(())
        });
        result.map_err(|err| match err {
            SaveError::Syntax => "Fix the syntax error in config.toml first.".to_owned(),
            SaveError::Changed => "config.toml changed while saving. Try again.".to_owned(),
            SaveError::Other(reason) => reason,
        })
    }

    /// 给界面的 JSON。
    pub fn view(&self) -> Value {
        let file = self.read();
        let (config, problems, problem) = match file {
            Ok(loaded) => (loaded.config, loaded.problems, None),
            Err(problem) => (Config::default(), Vec::new(), Some(problem)),
        };
        let page = Page {
            config: &config,
            problems: &problems,
        };
        json!({
            "problem": problem,
            "notice": self.notice,
            "pages": [
                self.general(&page),
                self.appearance(&page),
                controls(),
                // Import 页的内容在 `import` 里，这里只给侧栏的名字。
                { "id": "import", "title": "Import", "sections": [] },
            ],
            "import": self.import.view(),
        })
    }

    /// 现在文件里的配置。读不了、有语法错误时是给用户看的一句话。
    fn read(&self) -> Result<config::Loaded, String> {
        let Some(path) = &self.path else {
            return Err("Neither XDG_CONFIG_HOME nor HOME is set.".to_owned());
        };
        let shown = display_path(path, &self.env);
        match config::read_file(path) {
            Ok(None) => Ok(config::Loaded {
                config: Config::default(),
                problems: Vec::new(),
            }),
            // kelp-import 的说法带行号和列号（"config.toml has a syntax error (TOML parse error at
            // line 1, column 6)"），config.rs 的只有原因。
            Ok(Some(text)) => config::parse_checked(&text).map_err(|problems| {
                // 合并一段空的片段只是解析一遍原文。
                match kelp_import::edit::merge(text.as_bytes(), "") {
                    Err(err @ kelp_import::edit::EditError::Syntax(_)) => {
                        format!("{err}. Fix it to change settings here.")
                    }
                    _ => format!(
                        "{shown} has a syntax error: {}. Fix it to change settings here.",
                        problems.join("; ")
                    ),
                }
            }),
            Err(err) => Err(format!("{shown} can't be read: {err}.")),
        }
    }

    fn general(&self, page: &Page) -> Value {
        let c = page.config;
        let mut tabs = vec![page.choice(
            "window.tab_position",
            "Tab Position",
            config::tab_position_name(c.window.tab_position),
            Some("Also: right-click the tab bar."),
        )];
        if c.window.tab_position != crate::chrome::TabPlacement::Top {
            tabs.push(text_item(
                "Sidebar",
                "Drag the edge of the sidebar to resize it. Press ⌃⌘S to hide or show it.",
            ));
        }
        let file = self.path.as_deref().map(|p| display_path(p, &self.env));
        json!({
            "id": "general",
            "title": "General",
            "sections": [
                section("Tabs", tabs),
                section("Shell", vec![page.toggle(
                    "shell.integration",
                    "Shell Integration",
                    c.shell.integration,
                    Some("Applies to tabs opened after the change."),
                )]),
                section("Settings File", vec![json!({
                    "kind": "file",
                    "title": "Settings File",
                    "value": file,
                    "button": "Open Settings File",
                })]),
            ],
        })
    }

    fn appearance(&self, page: &Page) -> Value {
        let c = page.config;
        json!({
            "id": "appearance",
            "title": "Appearance",
            "sections": [
                section("Theme", vec![self.theme_item(page)]),
                section("Cursor", vec![page.toggle("cursor.blink", "Blink Cursor", c.cursor.blink, None)]),
                section("Font", vec![
                    page.item("font", "font.family", "Font", json!(c.font.family), None),
                    page.number(
                        "font.size",
                        "Size",
                        c.font.size,
                        POINTS,
                        Some("Also: ⌘+ and ⌘− change the size for now. ⌘0 goes back to this size."),
                    ),
                    page.number("font.cell_height", "Line Height", c.font.cell_height, TIMES, None),
                    {
                        let mut fonts = page.item("font_list", "font.fallback", "Fallback Fonts", json!(c.font.fallback), Some("Fonts to try, in order, for characters the main font lacks."));
                        fonts["button"] = json!("Add Font");
                        // 每个名字后面的删除按钮给 VoiceOver 的名字。
                        fonts["labels"] = json!({ "remove": "Remove" });
                        fonts
                    },
                ]),
                section("Text", vec![
                    page.number("text.minimum_contrast", "Minimum Contrast", c.text.minimum_contrast, RATIO, Some("1 turns it off.")),
                    page.toggle("text.bold_is_bright", "Show Bold Text in Bright Colors", c.text.bold_is_bright, None),
                ]),
            ],
        })
    }

    /// 主题：跟随系统时 `value` 是 `{light, dark}`，否则是名字。`system` 是打开 "Match System
    /// Appearance" 时要写的值；关掉时界面按当前的明暗取 `value` 的一边。
    fn theme_item(&self, page: &Page) -> Value {
        let (value, system) = match &page.config.theme {
            ThemeSpec::System { light, dark } => {
                let both = json!({ "light": light, "dark": dark });
                (both.clone(), both)
            }
            ThemeSpec::Fixed(name) => {
                // 固定的那个留在它自己那一边，另一边用默认的。
                let dark = self
                    .themes
                    .iter()
                    .find(|t| themes::normalize(&t.name) == themes::normalize(name))
                    .is_some_and(|t| t.theme.appearance == Appearance::Dark);
                let system = if dark {
                    json!({ "light": config::DEFAULT_LIGHT_THEME, "dark": name })
                } else {
                    json!({ "light": name, "dark": config::DEFAULT_DARK_THEME })
                };
                (json!(name), system)
            }
        };
        let themes: Vec<Value> = self.themes.iter().map(theme_view).collect();
        json!({
            "kind": "theme",
            "key": "theme",
            "title": "Theme",
            "labels": {
                "follow": "Match System Appearance",
                "light": "Light Theme",
                "dark": "Dark Theme",
            },
            "value": value,
            "system": system,
            "themes": themes,
            "note": null,
            "problem": page.problem("theme"),
        })
    }
}

/// 一页的设置项都从同一份配置和问题里取。
struct Page<'a> {
    config: &'a Config,
    problems: &'a [String],
}

impl Page<'_> {
    fn problem(&self, key: &str) -> Option<String> {
        problems_about(self.problems, key).next()
    }

    fn item(&self, kind: &str, key: &str, title: &str, value: Value, note: Option<&str>) -> Value {
        json!({
            "kind": kind,
            "key": key,
            "title": title,
            "value": value,
            "note": note,
            "problem": self.problem(key),
        })
    }

    fn toggle(&self, key: &str, title: &str, value: bool, note: Option<&str>) -> Value {
        self.item("toggle", key, title, json!(value), note)
    }

    fn choice(&self, key: &str, title: &str, value: &str, note: Option<&str>) -> Value {
        let Some(Limits::OneOf(values)) = config::limits(key) else {
            unreachable!("{key} has no values");
        };
        let mut item = self.item("choice", key, title, json!(value), note);
        item["options"] = values
            .iter()
            .map(|v| json!({ "value": v, "title": capitalized(v) }))
            .collect();
        item
    }

    fn number(
        &self,
        key: &str,
        title: &str,
        value: f32,
        shown: Shown,
        note: Option<&str>,
    ) -> Value {
        let Some(Limits::Number { min, max, step }) = config::limits(key) else {
            unreachable!("{key} has no range");
        };
        let mut item = self.item("number", key, title, number(value), note);
        item["min"] = number(min);
        item["max"] = number(max);
        item["step"] = number(step);
        item["control"] = json!(shown.control);
        item["unit"] = json!(shown.unit);
        item["decimals"] = json!(shown.decimals);
        item
    }
}

/// 数值项怎么画：`control` 是 `stepper`（数字框加步进器）或 `slider`（松手时才发）；数字后面跟
/// `unit`，显示 `decimals` 位小数。
#[derive(Clone, Copy)]
struct Shown {
    control: &'static str,
    unit: &'static str,
    decimals: u32,
}

const POINTS: Shown = Shown {
    control: "stepper",
    unit: "pt",
    decimals: 1,
};
const TIMES: Shown = Shown {
    control: "slider",
    unit: "×",
    decimals: 2,
};
const RATIO: Shown = Shown {
    control: "slider",
    unit: "",
    decimals: 1,
};

fn section(title: &str, items: Vec<Value>) -> Value {
    json!({ "title": title, "items": items })
}

/// 只有一行说明、没有控件的项。
fn text_item(title: &str, text: &str) -> Value {
    json!({ "kind": "text", "title": title, "value": text })
}

fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// 问题是不是关于 `key`（`节.键`，或者顶层的 `theme`）的：`font.size 900 is outside …`、
/// `2 font.fallback names are …`、`theme.light is empty`，以及整节不能用的 `font should be a table`。
/// 返回的问题去掉了结尾"用什么值代替"的说明。
fn problems_about<'a>(problems: &'a [String], key: &'a str) -> impl Iterator<Item = String> + 'a {
    let section = key.split_once('.').map_or(key, |(s, _)| s);
    config::problem_keys(problems).into_iter().filter(move |p| {
        p.starts_with(&format!("{key} "))
            || p.starts_with(&format!("{key}."))
            || p.contains(&format!(" {key} "))
            || (section != key && p.starts_with(&format!("{section} ")))
    })
}

/// 设置项的值怎么写进配置。
#[derive(Clone, Copy)]
enum Kind {
    Bool,
    Number,
    /// 一个名字（字体）：不能是空的。
    Name,
    /// 名字的列表（回退字体）。
    Names,
    /// [`Limits::OneOf`] 里的一个。
    Choice,
    /// 主题名，或者 `{ light, dark }`：必须是列出的主题。
    Theme,
}

/// 设置窗口能改的键。没列的（`window.sidebar_width`、`[colors]`）界面上没有控件。
const KEYS: &[(&str, Kind)] = &[
    ("theme", Kind::Theme),
    ("font.family", Kind::Name),
    ("font.size", Kind::Number),
    ("font.fallback", Kind::Names),
    ("font.cell_height", Kind::Number),
    ("text.minimum_contrast", Kind::Number),
    ("text.bold_is_bright", Kind::Bool),
    ("cursor.blink", Kind::Bool),
    ("window.tab_position", Kind::Choice),
    ("shell.integration", Kind::Bool),
];

/// `key = value` 转成要合并的 TOML 片段，比如 `[font]\nsize = 14\n`。不能写时是 None。
fn snippet(key: &str, value: &Value, themes: &[ThemeEntry]) -> Option<String> {
    let &(_, kind) = KEYS.iter().find(|(k, _)| *k == key)?;
    let name = |v: &Value| {
        v.as_str()
            .filter(|s| !s.trim().is_empty())
            .map(config::toml_string)
    };
    let theme = |v: &Value| {
        let s = v.as_str()?;
        themes
            .iter()
            .any(|t| t.name == s)
            .then(|| config::toml_string(s))
    };
    let text = match kind {
        Kind::Bool => value.as_bool()?.to_string(),
        Kind::Number => {
            let Some(Limits::Number { min, max, .. }) = config::limits(key) else {
                return None;
            };
            // 比较用 f32：配置读出来是 f32，0.8 换成 f64 比 0.8f32 大一点点。
            let n = value.as_f64().filter(|n| n.is_finite())? as f32;
            if !(min..=max).contains(&n) {
                return None;
            }
            number_text(n)
        }
        Kind::Name => name(value)?,
        Kind::Names => {
            let names = value
                .as_array()?
                .iter()
                .map(name)
                .collect::<Option<Vec<_>>>()?;
            format!("[{}]", names.join(", "))
        }
        Kind::Choice => {
            let Some(Limits::OneOf(values)) = config::limits(key) else {
                return None;
            };
            let s = value.as_str().filter(|s| values.contains(s))?;
            config::toml_string(s)
        }
        Kind::Theme => match value {
            Value::Object(sides) if sides.len() == 2 => format!(
                "{{ light = {}, dark = {} }}",
                theme(sides.get("light")?)?,
                theme(sides.get("dark")?)?
            ),
            value => theme(value)?,
        },
    };
    Some(match key.split_once('.') {
        Some((section, field)) => format!("[{section}]\n{field} = {text}\n"),
        None => format!("{key} = {text}\n"),
    })
}

/// f32 照它最短的写法交给界面：直接换成 f64，0.8 会变成 0.800000011920929。
fn number(n: f32) -> Value {
    json!(n.to_string().parse::<f64>().unwrap_or_default())
}

/// 最多两位小数，去掉多余的 0：滑块按 0.05 走，界面发来的可能是 1.1500000000000001。
fn number_text(n: f32) -> String {
    let text = format!("{n:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// 写进 [`BACKUP_NAME`]，覆盖上一份。
fn backup(config: &Path, bytes: &[u8]) -> Result<(), String> {
    let path = config.with_file_name(BACKUP_NAME);
    let result = match kelp_import::write::replace(&path, bytes) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            kelp_import::write::install_new(&path, bytes)
        }
        result => result,
    };
    result.map_err(|err| format!("Could not back up config.toml: {err}"))
}

/// 自带主题加 `user_dir` 里的 `*.toml`，按名字排序。用户的主题和自带的重名时用户的那个。
/// 解析不了的文件不列（选了也用不上，重载时会报出原因）。
fn list_themes(user_dir: Option<&Path>) -> Vec<ThemeEntry> {
    let overrides = ThemeOverrides::default();
    let parse = |name: String, src: &str| {
        Theme::from_toml(src, &overrides)
            .ok()
            .map(|(theme, _)| ThemeEntry { name, theme })
    };
    let mut list: Vec<ThemeEntry> = Vec::new();
    if let Some(entries) = user_dir.and_then(|dir| std::fs::read_dir(dir).ok()) {
        for path in entries.flatten().map(|e| e.path()) {
            let Some(stem) = path
                .extension()
                .is_some_and(|e| e == "toml")
                .then(|| path.file_stem())
                .flatten()
                .and_then(|s| s.to_str())
            else {
                continue;
            };
            let Ok(Some(src)) = config::read_file(&path) else {
                continue;
            };
            if let Some(mut entry) = parse(stem.to_owned(), &src) {
                // 文件里的名字查得回这个文件时用它（"Dracula" 比 "dracula" 好看）。
                if !entry.theme.name.is_empty() && themes::normalize(&entry.theme.name) == stem {
                    entry.name = entry.theme.name.clone();
                }
                list.push(entry);
            }
        }
    }
    for (name, src) in kelp_render::theme::builtin_themes() {
        let key = themes::normalize(name);
        if !list.iter().any(|t| themes::normalize(&t.name) == key) {
            list.extend(parse((*name).to_owned(), src));
        }
    }
    list.sort_by_key(|t| t.name.to_lowercase());
    list
}

fn theme_view(entry: &ThemeEntry) -> Value {
    let t = &entry.theme.terminal;
    let hex = |c: Rgb| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
    json!({
        "name": entry.name,
        "appearance": match entry.theme.appearance {
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        },
        "background": hex(t.bg),
        "foreground": hex(t.fg),
        // 红、绿、黄、蓝、品红、青。
        "palette": t.ansi[1..7].iter().map(|&c| hex(c)).collect::<Vec<_>>(),
    })
}

/// Controls 页：菜单栏上的命令和快捷键，按菜单分节，只列有快捷键的。v1 的快捷键写死，这一页
/// 只读。
fn controls() -> Value {
    let bar = commands::menu_bar();
    let rows = |items: &[MenuItemSpec]| -> Vec<Value> {
        items
            .iter()
            .filter_map(|item| match item {
                MenuItemSpec::Command {
                    title,
                    shortcut: Some(shortcut),
                    ..
                } => Some(shortcut_item(title, shortcut)),
                _ => None,
            })
            .collect()
    };
    let mut app = rows(&bar.app_items);
    if let (_, Some(quit)) = &bar.quit {
        app.push(shortcut_item(&format!("Quit {}", bar.app_name), quit));
    }
    let mut sections = vec![section(&bar.app_name, app)];
    sections.extend(bar.menus.iter().map(|m| section(&m.title, rows(&m.items))));
    json!({ "id": "controls", "title": "Controls", "sections": sections })
}

fn shortcut_item(title: &str, key: &KeyEquivalent) -> Value {
    json!({ "kind": "shortcut", "title": title, "value": shortcut_text(key) })
}

/// 照 macOS 菜单的写法：⌃⌥⇧⌘ 的顺序，字母大写，功能键用符号。
fn shortcut_text(key: &KeyEquivalent) -> String {
    let mut text = String::new();
    for (on, symbol) in [
        (key.control, '⌃'),
        (key.option, '⌥'),
        (key.shift, '⇧'),
        (key.command, '⌘'),
    ] {
        if on {
            text.push(symbol);
        }
    }
    match key.key.as_str() {
        "\u{F72C}" => text.push('⇞'),
        "\u{F72D}" => text.push('⇟'),
        "\u{F700}" => text.push('↑'),
        "\u{F701}" => text.push('↓'),
        "\t" => text.push('⇥'),
        k => text.extend(k.chars().flat_map(char::to_uppercase)),
    }
    text
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// 临时的家目录，`~/.config/kelp/` 已经建好，config.toml 可选。
    struct Home {
        dir: tempfile::TempDir,
    }

    impl Home {
        fn new(config: Option<&str>) -> Home {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join(".config/kelp")).unwrap();
            let home = Home { dir };
            if let Some(text) = config {
                fs::write(home.config(), text).unwrap();
            }
            home
        }

        fn config(&self) -> PathBuf {
            self.dir.path().join(".config/kelp/config.toml")
        }

        fn text(&self) -> String {
            fs::read_to_string(self.config()).unwrap()
        }

        fn backup(&self) -> Option<String> {
            fs::read_to_string(self.config().with_file_name(BACKUP_NAME)).ok()
        }

        fn window(&self) -> SettingsWindow {
            let env = Env {
                home: Some(self.dir.path().into()),
                xdg_config_home: None,
            };
            SettingsWindow::new(env, Some(self.config()))
        }
    }

    fn noon() -> SystemTime {
        SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000)
    }

    fn set(window: &mut SettingsWindow, key: &str, value: Value) -> Effect {
        let event = json!({ "action": "set", "key": key, "value": value });
        window.handle(&event.to_string(), noon())
    }

    /// 按键名找设置项。
    fn item(view: &Value, key: &str) -> Value {
        view["pages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|p| p["sections"].as_array().unwrap())
            .flat_map(|s| s["items"].as_array().unwrap())
            .find(|i| i["key"] == key)
            .unwrap_or_else(|| panic!("no item for {key}"))
            .clone()
    }

    fn titles(view: &Value, page: usize) -> Vec<String> {
        view["pages"][page]["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["items"].as_array().unwrap())
            .map(|i| i["title"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn without_a_config_every_setting_shows_its_default() {
        let view = Home::new(None).window().view();
        assert_eq!(view["problem"], Value::Null);
        assert_eq!(view["notice"], Value::Null);
        let ids: Vec<&str> = view["pages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["general", "appearance", "controls", "import"]);
        assert_eq!(
            titles(&view, 0),
            ["Tab Position", "Shell Integration", "Settings File"]
        );
        assert_eq!(
            titles(&view, 1),
            [
                "Theme",
                "Blink Cursor",
                "Font",
                "Size",
                "Line Height",
                "Fallback Fonts",
                "Minimum Contrast",
                "Show Bold Text in Bright Colors",
            ]
        );
        let tabs = item(&view, "window.tab_position");
        assert_eq!(tabs["value"], "top");
        assert_eq!(
            tabs["options"][1],
            json!({ "value": "left", "title": "Left" })
        );
        let size = item(&view, "font.size");
        assert_eq!(
            (&size["value"], &size["min"], &size["max"], &size["step"]),
            (&json!(13.0), &json!(4.0), &json!(200.0), &json!(1.0))
        );
        assert_eq!(item(&view, "font.fallback")["value"], json!([]));
        let theme = item(&view, "theme");
        assert_eq!(
            theme["value"],
            json!({ "light": "Kelp Light", "dark": "Kelp Dark" })
        );
        assert_eq!(theme["system"], theme["value"]);
        let settings_file = &view["pages"][0]["sections"][2]["items"][0];
        assert_eq!(settings_file["value"], "~/.config/kelp/config.toml");
    }

    /// 没有配置文件时写出模板，填上那一行；原来没有文件，不备份。
    #[test]
    fn a_change_without_a_config_fills_the_template() {
        let home = Home::new(None);
        let mut window = home.window();
        assert_eq!(set(&mut window, "font.size", json!(14)), Effect::Update);
        assert!(home.text().contains("\nsize = 14\n"), "{}", home.text());
        assert_eq!(home.backup(), None);
        let view = window.view();
        assert_eq!(view["notice"], Value::Null);
        assert_eq!(item(&view, "font.size")["value"], json!(14.0));
    }

    /// 只在这次打开后的第一次写之前备份；再打开窗口时重新备份，覆盖上一份。
    #[test]
    fn the_first_change_backs_up_the_file() {
        let home = Home::new(Some("# mine\n[font]\nsize = 13\n"));
        let mut window = home.window();
        set(&mut window, "font.size", json!(14));
        assert_eq!(home.text(), "# mine\n[font]\nsize = 14\n");
        assert_eq!(
            home.backup().as_deref(),
            Some("# mine\n[font]\nsize = 13\n")
        );
        set(&mut window, "cursor.blink", json!(false));
        assert_eq!(
            home.backup().as_deref(),
            Some("# mine\n[font]\nsize = 13\n")
        );
        let mut again = home.window();
        set(&mut again, "font.size", json!(15));
        assert_eq!(
            home.backup().unwrap(),
            "# mine\n[font]\nsize = 14\n\n[cursor]\nblink = false\n"
        );
    }

    /// 值没变时不写，也就不备份。
    #[test]
    fn the_same_value_neither_writes_nor_backs_up() {
        let home = Home::new(Some("[font]\nsize = 13\n"));
        let mut window = home.window();
        set(&mut window, "font.size", json!(13));
        assert_eq!(home.backup(), None);
        assert_eq!(window.view()["notice"], Value::Null);
    }

    #[test]
    fn each_kind_of_value_is_written() {
        let home = Home::new(Some("[font]\nsize = 13\n"));
        let mut window = home.window();
        for (key, value) in [
            ("font.family", json!("JetBrains Mono")),
            (
                "font.fallback",
                json!(["Symbols Nerd Font", "Apple Color Emoji"]),
            ),
            ("font.cell_height", json!(1.15)),
            ("text.minimum_contrast", json!(4.5)),
            ("text.bold_is_bright", json!(true)),
            ("window.tab_position", json!("left")),
            ("shell.integration", json!(false)),
            ("theme", json!("Nord")),
        ] {
            set(&mut window, key, value.clone());
            assert_eq!(window.view()["notice"], Value::Null, "{key}");
            assert_eq!(item(&window.view(), key)["value"], value.clone(), "{key}");
        }
        let text = home.text();
        for line in [
            "family = \"JetBrains Mono\"",
            "fallback = [\"Symbols Nerd Font\", \"Apple Color Emoji\"]",
            "cell_height = 1.15",
            "minimum_contrast = 4.5",
            "theme = \"Nord\"",
        ] {
            assert!(text.contains(line), "{line}\n{text}");
        }
        set(
            &mut window,
            "theme",
            json!({ "light": "Solarized Light", "dark": "Dracula" }),
        );
        assert!(
            home.text()
                .starts_with("theme = { light = \"Solarized Light\", dark = \"Dracula\" }\n"),
            "{}",
            home.text()
        );
    }

    /// 界面的 bug 发来的值一律不写，提示里写着哪个键；下一次成功时提示清掉。
    #[test]
    fn values_kelp_would_not_accept_are_refused() {
        let before = "[font]\nsize = 13\n";
        let home = Home::new(Some(before));
        let mut window = home.window();
        for (key, value) in [
            ("font.size", json!(900)),
            ("font.size", json!("14")),
            ("font.size", json!(null)),
            ("font.family", json!("  ")),
            ("font.fallback", json!(["Menlo", 3])),
            ("window.tab_position", json!("bottom")),
            ("theme", json!("No Such Theme")),
            ("theme", json!({ "light": "Nord" })),
            ("window.sidebar_width", json!(200)),
            ("colors.terminal", json!({})),
            ("nope", json!(1)),
        ] {
            assert_eq!(set(&mut window, key, value.clone()), Effect::Update);
            assert_eq!(home.text(), before, "{key} = {value}");
            let notice = window.view()["notice"].as_str().unwrap().to_owned();
            assert!(
                notice.starts_with(&format!("Kelp can't set {key} to ")),
                "{notice}"
            );
        }
        assert_eq!(home.backup(), None);
        set(&mut window, "font.size", json!(14));
        assert_eq!(window.view()["notice"], Value::Null);
    }

    /// 片段本身看不出来、照启动时的规则读才有问题的值（太长的字体名）：合并后的全文再读一遍时
    /// 拦下，提示是 config.rs 的那句话。
    #[test]
    fn the_merged_file_is_checked_before_writing() {
        let before = "[font]\nsize = 13\n";
        let home = Home::new(Some(before));
        let mut window = home.window();
        set(&mut window, "font.family", json!("x".repeat(300)));
        assert_eq!(home.text(), before);
        assert_eq!(home.backup(), None);
        assert_eq!(
            window.view()["notice"],
            "font.family is longer than 256 characters"
        );
    }

    /// 文件里已经写了不能用的值：控件显示默认值，下面带 config.rs 的那句话；改成能用的值以后
    /// 问题消失。
    #[test]
    fn a_bad_value_in_the_file_is_shown_with_its_problem() {
        let home = Home::new(Some("[font]\nsize = 900\nfallback = \"Menlo\"\n"));
        let mut window = home.window();
        let view = window.view();
        let size = item(&view, "font.size");
        assert_eq!(size["value"], json!(13.0));
        assert_eq!(size["problem"], "font.size 900 is outside 4–200");
        assert_eq!(
            item(&view, "font.fallback")["problem"],
            "font.fallback should be a list of strings"
        );
        assert_eq!(item(&view, "font.family")["problem"], Value::Null);
        set(&mut window, "font.size", json!(16));
        assert_eq!(item(&window.view(), "font.size")["problem"], Value::Null);
    }

    /// 整节不能用时，这一节的每一项都带着问题。
    #[test]
    fn a_broken_section_marks_each_of_its_settings() {
        let view = Home::new(Some("font = 3\n")).window().view();
        for key in ["font.family", "font.size"] {
            assert_eq!(
                item(&view, key)["problem"],
                "font should be a table",
                "{key}"
            );
        }
        assert_eq!(item(&view, "cursor.blink")["problem"], Value::Null);
    }

    #[test]
    fn a_syntax_error_disables_the_pages_and_writes_nothing() {
        let home = Home::new(Some("[font\n"));
        let mut window = home.window();
        let problem = window.view()["problem"].as_str().unwrap().to_owned();
        assert_eq!(
            problem,
            "config.toml has a syntax error (TOML parse error at line 1, column 6). \
             Fix it to change settings here."
        );
        set(&mut window, "font.size", json!(14));
        assert_eq!(home.text(), "[font\n");
        assert_eq!(
            window.view()["notice"],
            "Fix the syntax error in config.toml first."
        );
    }

    #[test]
    fn no_config_path_explains_why() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env {
            home: Some(dir.path().into()),
            xdg_config_home: None,
        };
        let mut window = SettingsWindow::new(env, None);
        assert_eq!(
            window.view()["problem"],
            "Neither XDG_CONFIG_HOME nor HOME is set."
        );
        set(&mut window, "font.size", json!(14));
        assert_eq!(
            window.view()["notice"],
            "Neither XDG_CONFIG_HOME nor HOME is set."
        );
    }

    /// 侧栏的说明只在 tab 放在侧边时出现。
    #[test]
    fn the_sidebar_note_follows_the_tab_position() {
        let home = Home::new(Some("[window]\ntab_position = \"right\"\n"));
        let view = home.window().view();
        assert_eq!(
            titles(&view, 0),
            [
                "Tab Position",
                "Sidebar",
                "Shell Integration",
                "Settings File"
            ]
        );
    }

    /// 固定的主题：打开 "Match System Appearance" 时它留在自己那一边。用户目录里的主题也列出来，
    /// 用文件里的名字。
    #[test]
    fn themes_include_the_user_directory() {
        let home = Home::new(Some("theme = \"Dracula\"\n"));
        let themes = home.dir.path().join(".config/kelp/themes");
        fs::create_dir_all(&themes).unwrap();
        let src = kelp_render::theme::builtin_themes()
            .iter()
            .find(|(n, _)| *n == "Nord")
            .unwrap()
            .1;
        fs::write(
            themes.join("my-nord.toml"),
            src.replacen("name = \"Nord\"", "name = \"My Nord\"", 1),
        )
        .unwrap();
        fs::write(themes.join("broken.toml"), "[terminal\n").unwrap();
        let mut window = home.window();
        let theme = item(&window.view(), "theme");
        assert_eq!(theme["value"], "Dracula");
        assert_eq!(
            theme["system"],
            json!({ "light": "Kelp Light", "dark": "Dracula" })
        );
        let names: Vec<&str> = theme["themes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"My Nord") && names.contains(&"Kelp Dark"),
            "{names:?}"
        );
        assert!(!names.iter().any(|n| n.contains("broken")), "{names:?}");
        let mut sorted = names.clone();
        sorted.sort_by_key(|n| n.to_lowercase());
        assert_eq!(names, sorted);
        let dracula = theme["themes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "Dracula")
            .unwrap();
        assert_eq!(dracula["appearance"], "dark");
        assert_eq!(dracula["palette"].as_array().unwrap().len(), 6);
        set(&mut window, "theme", json!("My Nord"));
        assert_eq!(home.text(), "theme = \"My Nord\"\n");
    }

    #[test]
    fn controls_list_the_menu_shortcuts() {
        let view = Home::new(None).window().view();
        let controls = &view["pages"][2];
        let find = |title: &str| {
            controls["sections"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|s| s["items"].as_array().unwrap())
                .find(|i| i["title"] == title)
                .unwrap_or_else(|| panic!("no {title}"))["value"]
                .clone()
        };
        assert_eq!(find("Copy"), "⌘C");
        assert_eq!(find("Quit Kelp"), "⌘Q");
        let sections: Vec<&str> = controls["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["title"].as_str().unwrap())
            .collect();
        assert_eq!(sections, ["Kelp", "Shell", "Edit", "View", "Window"]);
    }

    #[test]
    fn shortcuts_are_spelled_like_the_menu() {
        let key = |key: &str, control, option, shift| KeyEquivalent {
            key: key.to_owned(),
            command: true,
            shift,
            option,
            control,
        };
        assert_eq!(shortcut_text(&key("t", false, false, false)), "⌘T");
        assert_eq!(shortcut_text(&key("f", true, false, false)), "⌃⌘F");
        assert_eq!(shortcut_text(&key("\u{F72C}", false, true, true)), "⌥⇧⌘⇞");
        assert_eq!(shortcut_text(&key("\t", false, false, true)), "⇧⌘⇥");
    }

    /// 滑块发来的浮点误差不写进文件；交给界面的范围也没有 f32 换成 f64 的尾巴。
    #[test]
    fn slider_values_stay_short() {
        let home = Home::new(Some("[font]\ncell_height = 1\n"));
        let mut window = home.window();
        set(&mut window, "font.cell_height", json!(1.1500000000000001));
        assert_eq!(home.text(), "[font]\ncell_height = 1.15\n");
        let item = item(&window.view(), "font.cell_height");
        assert_eq!(
            (&item["value"], &item["min"], &item["step"]),
            (&json!(1.15), &json!(0.8), &json!(0.05))
        );
    }

    #[test]
    fn numbers_are_written_short() {
        assert_eq!(number_text(14.0), "14");
        assert_eq!(number_text(1.15), "1.15");
        assert_eq!(number_text(1.1), "1.1");
        assert_eq!(number_text(0.8), "0.8");
        assert_eq!(number_text(4.5), "4.5");
    }

    /// Import 页的事件照旧交给它。
    #[test]
    fn import_events_reach_the_import_page() {
        let mut window = Home::new(None).window();
        assert_eq!(
            window.handle(r#"{"action":"open_settings_file"}"#, noon()),
            Effect::OpenSettingsFile
        );
        assert_eq!(
            window.handle(r#"{"action":"nope"}"#, noon()),
            Effect::Ignore
        );
        assert_eq!(window.handle(r#"{"action":"set"}"#, noon()), Effect::Ignore);
        assert_eq!(
            window.handle(r#"{"action":"refresh"}"#, noon()),
            Effect::Update
        );
        assert_eq!(window.view()["import"]["sources"][0]["name"], "Otty");
    }
}

/// 界面拿到的整窗 JSON 的样子，存成 kelp-settings-ui 测试用的 fixture，做法和 Import 页的一样
/// （`import.rs` 末尾）。改了 [`SettingsWindow::view`] 的字段时，用
/// `KELP_UPDATE_FIXTURES=1 cargo test -p kelp-appcore settings` 重新生成。
///
/// 除了 `import`（由 Import 页自己的 fixture 覆盖），每个可选字段都至少在一份里有值。主题只留
/// 几个，免得加一个自带主题就要改 fixture。
#[cfg(test)]
mod fixture {
    use std::fs;

    use super::*;

    const FIXTURE: &str = "../kelp-settings-ui/tests/fixtures/settings-views.json";

    fn env(home: &Path) -> Env {
        Env {
            home: Some(home.into()),
            xdg_config_home: None,
        }
    }

    fn window(home: &Path, config: Option<&str>) -> SettingsWindow {
        let path = home.join(".config/kelp/config.toml");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if let Some(text) = config {
            fs::write(&path, text).unwrap();
        }
        SettingsWindow::new(env(home), Some(path))
    }

    /// 只留这几个主题。
    fn fewer_themes(mut view: Value) -> Value {
        for page in view["pages"].as_array_mut().unwrap() {
            for section in page["sections"].as_array_mut().unwrap() {
                for item in section["items"].as_array_mut().unwrap() {
                    if let Some(themes) = item.get_mut("themes").and_then(Value::as_array_mut) {
                        themes.retain(|t| {
                            ["Kelp Dark", "Kelp Light", "My Nord"]
                                .contains(&t["name"].as_str().unwrap())
                        });
                    }
                }
            }
        }
        view
    }

    #[test]
    fn views_match_the_settings_ui_fixture() {
        let tmp = tempfile::tempdir().unwrap();
        let home = |name: &str| tmp.path().join(name);
        // 没有配置文件，全是默认值。
        let defaults = window(&home("a"), None).view();
        // 侧栏、文件里不能用的值、用户目录里的主题、上一次改设置被拒绝。
        let themes = home("b").join(".config/kelp/themes");
        fs::create_dir_all(&themes).unwrap();
        let nord = kelp_render::theme::builtin_themes()
            .iter()
            .find(|(n, _)| *n == "Nord")
            .unwrap()
            .1;
        fs::write(
            themes.join("my-nord.toml"),
            nord.replacen("name = \"Nord\"", "name = \"My Nord\"", 1),
        )
        .unwrap();
        let mut problems = window(
            &home("b"),
            Some(
                "theme = \"My Nord\"\n\n[window]\ntab_position = \"left\"\n\n[font]\nsize = 900\n",
            ),
        );
        let event = json!({ "action": "set", "key": "font.size", "value": 900 });
        problems.handle(&event.to_string(), SystemTime::UNIX_EPOCH);
        let problems = problems.view();
        // 语法错误。
        let broken = window(&home("c"), Some("[font\n")).view();
        // 没有配置路径。
        let no_path = SettingsWindow::new(env(&home("d")), None).view();

        let views: Vec<Value> = [defaults, problems, broken, no_path]
            .into_iter()
            .map(fewer_themes)
            .collect();
        let mut text = serde_json::to_string_pretty(&views).unwrap() + "\n";
        let real = fs::canonicalize(tmp.path()).unwrap();
        for name in ["a", "b", "c", "d"] {
            for base in [real.as_path(), tmp.path()] {
                text = text.replace(&*base.join(name).to_string_lossy(), "/HOME");
            }
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
        if std::env::var_os("KELP_UPDATE_FIXTURES").is_some() {
            fs::write(&path, &text).unwrap();
        }
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            text,
            "run with KELP_UPDATE_FIXTURES=1"
        );
    }
}
