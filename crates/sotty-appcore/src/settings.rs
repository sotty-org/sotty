//! 设置窗口（`docs/design/settings-window.md`、`docs/research/settings-pages.md`）的状态和逻辑。
//!
//! 界面在 Swift 外壳（`macos/SottyShell` 的 Settings*.swift，SwiftUI），只负责画。整个窗口一份状态 JSON（[`SettingsWindow::view`]），
//! 每页一节，给用户看的文案都在这里写好；界面上的操作编成 JSON 事件发回来
//! （[`SettingsWindow::handle`]）。普通设置使用 `{"action":"set","key":…,"value":…}`；
//! Import 页交给 [`ImportPage`]，快捷键事务交给 [`SettingsWindow::handle_shortcut_event`]。
//!
//! 设置项的值每次都从配置文件读：文件就是唯一的状态，在编辑器里改了文件，重新推一次状态窗口里
//! 就跟着变。写文件走 [`config_write`]，只改这一个键。

mod import;
mod shortcuts;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};
use sotty_core::{Appearance, Rgb};
use sotty_import::Env;
use sotty_import::session::display_path;
use sotty_render::theme::{Theme, ThemeOverrides};

use crate::config::{self, Config, Limits, ThemeSpec};
use crate::config_write::{self, SaveError};
use crate::themes;

pub use import::ImportPage;

/// 打不开配置文件时提示框的标题。终端窗口上的 notice（`Session::settings_failed`）和 Settings
/// 窗口上的 sheet（view 的 `labels.open_failed`）用同一句。
pub const OPEN_FAILED_TITLE: &str = "Sotty couldn't open the settings file.";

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
    shortcut_editor: shortcuts::Editor,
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
            shortcut_editor: shortcuts::Editor::default(),
            env,
            path,
            themes,
            backed_up: false,
            notice: None,
        }
    }

    /// 导入来源按这个进程的环境（HOME、XDG_CONFIG_HOME）找，给不想依赖 sotty-import 的前端用
    /// （sotty-ffi）。`path` 同 [`SettingsWindow::new`]。
    pub fn current(path: Option<PathBuf>) -> SettingsWindow {
        SettingsWindow::new(Env::current(), path)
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
            .ok_or_else(|| format!("Sotty can't set {key} to {value}."))?;
        let backed_up = &mut self.backed_up;
        let result = config_write::set_checked(
            &path,
            &snippet,
            |text| check_merged(text, key),
            |old| {
                if let (Some(old), false) = (old, *backed_up) {
                    backup(&path, old)?;
                    *backed_up = true;
                }
                Ok(())
            },
        );
        result.map_err(|err| match err {
            SaveError::Syntax => "Fix the syntax error in config.toml first.".to_owned(),
            SaveError::Changed => "config.toml changed while saving. Try again.".to_owned(),
            SaveError::Other(reason) => reason,
        })
    }

    /// 给界面的 JSON。
    pub fn view(&self) -> Value {
        self.view_with_effective_shortcuts(None)
    }

    /// 运行中的 Settings 必须显示 Session 已采用的绑定，不能展示无效配置的默认回退值。
    pub fn view_with_effective_shortcuts(
        &self,
        effective: Option<(&crate::shortcuts::Snapshot, u64)>,
    ) -> Value {
        let file = self.read();
        let (config, problems, problem) = match file {
            Ok(checked) => (checked.config, checked.problems, None),
            Err(problem) => (Config::default(), Vec::new(), Some(problem)),
        };
        let page = Page {
            config: &config,
            problems: &problems,
        };
        let shortcut_problems = problems
            .iter()
            .filter(|p| p.key == "shortcuts")
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let shortcut_notice = (!shortcut_problems.is_empty()).then_some(shortcut_problems);
        let fallback = crate::shortcuts::Snapshot::compile(
            config.shortcuts.clone(),
            config.keyboard.macos_text_editing,
        )
        .unwrap_or_else(|_| {
            crate::shortcuts::Snapshot::compile(Default::default(), true).expect("valid defaults")
        });
        let (snapshot, revision) = effective.unwrap_or((&fallback, 0));
        json!({
            "problem": problem,
            "notice": self.notice.as_ref().or(shortcut_notice.as_ref()),
            "pages": [
                self.general(&page),
                self.appearance(&page),
                controls(&page),
                { "id": "shortcuts", "title": "Shortcuts", "sections": [] },
                // Import 页的内容在 `import` 里，这里只给侧栏的名字。
                { "id": "import", "title": "Import", "sections": [] },
            ],
            "import": self.import.view(),
            "shortcuts": self.shortcuts_view(snapshot, revision),
            // 自绘窗口沿用终端窗口的语义配色。跟随系统时按宿主的明暗选一边；固定主题时两边
            // 都给同一套，`appearance` 决定窗口自己的明暗，不受系统影响。
            "chrome": self.chrome(&config),
            // Settings 窗口自己弹的提示框（Swift 外壳在 Settings 窗口上弹打不开编辑器的提示）；
            // back、forward 是工具栏上前进后退按钮的无障碍名字，search 是侧栏搜索框的占位符。
            "labels": {
                "open_failed": OPEN_FAILED_TITLE, "ok": "OK", "back": "Back", "forward": "Forward",
                "search": "Search",
            },
        })
    }

    /// 现在文件里的配置。读不了、有语法错误时是给用户看的一句话。
    fn read(&self) -> Result<config::Checked, String> {
        let Some(path) = &self.path else {
            return Err("Neither XDG_CONFIG_HOME nor HOME is set.".to_owned());
        };
        let shown = display_path(path, &self.env);
        match config::read_file(path) {
            Ok(None) => Ok(config::Checked {
                config: Config::default(),
                problems: Vec::new(),
            }),
            // sotty-import 的说法带行号和列号（"config.toml has a syntax error (TOML parse error at
            // line 1, column 6)"），config.rs 的只有原因。
            Ok(Some(text)) => config::parse_checked(&text).map_err(|problems| {
                // 合并一段空的片段只是解析一遍原文。
                match sotty_import::edit::merge(text.as_bytes(), "") {
                    Err(err @ sotty_import::edit::EditError::Syntax(_)) => {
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

    /// 自绘窗口的配色。`mode` 是 `system` 时窗口按宿主明暗在 `light`、`dark` 里选一整套；
    /// 是 `fixed` 时按 `appearance` 选，宿主明暗不参与。和终端一样经过 `[colors]` 覆盖项。
    fn chrome(&self, config: &Config) -> Value {
        let dir = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(|d| d.join("themes"));
        let builtins = sotty_render::theme::builtin_themes();
        let resolve = |appearance| {
            themes::resolve(
                &config.theme,
                appearance,
                &config.colors,
                dir.as_deref(),
                builtins,
            )
            .theme
        };
        match &config.theme {
            ThemeSpec::System { .. } => {
                let light = resolve(Appearance::Light);
                let dark = resolve(Appearance::Dark);
                json!({
                    "mode": "system",
                    "light": palette(&light),
                    "dark": palette(&dark),
                })
            }
            ThemeSpec::Fixed(_) => {
                let theme = resolve(Appearance::Dark);
                json!({
                    "mode": "fixed",
                    "appearance": match theme.appearance {
                        Appearance::Light => "light",
                        Appearance::Dark => "dark",
                    },
                    "light": palette(&theme),
                    "dark": palette(&theme),
                })
            }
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
                "Drag the edge of the sidebar to resize it.",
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
                section("Cursor", vec![
                    page.choice(
                        "cursor.style",
                        "Cursor Style",
                        config::cursor_style_name(c.cursor.style),
                        Some("Programs such as editors can still change it."),
                    ),
                    page.toggle("cursor.blink", "Blink Cursor", c.cursor.blink, None),
                ]),
                section("Font", vec![
                    page.item("font", "font.family", "Font", json!(c.font.family), None),
                    page.number(
                        "font.size",
                        "Size",
                        c.font.size,
                        POINTS,
                        Some("Use the View menu for temporary font size changes."),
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
                section("Window", vec![
                    page.number("window.background_opacity", "Background Opacity", c.window.background_opacity, OPACITY, None),
                    {
                        let mut blur = page.toggle("window.background_blur", "Blur Background", c.window.background_blur, Some("Takes effect when the background is translucent."));
                        // 不透明时模糊不起作用。照渲染器量化以后判断，0.999 画出来就是不透明（全屏、
                        // 减少透明度这些运行时的情况不管）。
                        if sotty_render::quantize_opacity(c.window.background_opacity) >= 1.0 {
                            blur["disabled"] = json!(true);
                        }
                        blur
                    },
                ]),
            ],
        })
    }

    /// 主题：跟随系统时 `value` 是 `{light, dark}`，否则是名字。`system` 是打开 "Match System
    /// Appearance" 时要写的值；关掉时界面按当前的明暗取 `value` 的一边。
    ///
    /// 名字换成列表里的写法（文件里可能写的是 `dracula`），下拉里才选得中、不多出一项。
    fn theme_item(&self, page: &Page) -> Value {
        let shown = |name: &str| {
            listed_theme(&self.themes, name).map_or_else(|| name.to_owned(), |t| t.name.clone())
        };
        let (value, system) = match &page.config.theme {
            ThemeSpec::System { light, dark } => {
                let both = json!({ "light": shown(light), "dark": shown(dark) });
                (both.clone(), both)
            }
            ThemeSpec::Fixed(name) => {
                let name = shown(name);
                // 固定的那个留在它自己那一边，另一边用默认的。
                let dark = listed_theme(&self.themes, &name)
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
    problems: &'a [config::Problem],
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
const OPACITY: Shown = Shown {
    control: "slider",
    unit: "",
    decimals: 2,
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

/// `key`（`节.键`，或者顶层的 `theme`）这一项的问题：记在它上面的、记在它下面一层的
/// （`theme.light`），和它所在的整节不能用的（`font should be a table`）。
fn problems_about<'a>(
    problems: &'a [config::Problem],
    key: &'a str,
) -> impl Iterator<Item = String> + 'a {
    let under = |inner: &str, outer: &str| {
        inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.starts_with('.'))
    };
    problems
        .iter()
        .filter(move |p| p.key == key || under(&p.key, key) || under(key, &p.key))
        .map(|p| p.text.clone())
}

/// 合并后的全文照启动时的规则再读一遍，`key` 这一项有问题就不写。显示的问题有条数上限，这里
/// 用的是不截断的那份：文件里一堆不认识的键挤不掉这一项的问题。
fn check_merged(text: &str, key: &str) -> Result<(), String> {
    let checked = config::parse_checked(text).map_err(|p| p.join("; "))?;
    // 打开文本编辑映射可能与自定义命令争用组合，冲突归在 shortcuts 下。
    if key == "keyboard.macos_text_editing"
        && let Some(problem) = checked
            .problems
            .iter()
            .find(|problem| problem.key == "shortcuts")
    {
        return Err(problem.text.clone());
    }
    match problems_about(&checked.problems, key).next() {
        Some(problem) => Err(problem),
        None => Ok(()),
    }
}

/// 列出的主题里和 `name` 是同一个的。配置按 [`themes::normalize`] 之后的名字找主题，
/// `dracula` 和 `Dracula` 是同一个。
fn listed_theme<'a>(themes: &'a [ThemeEntry], name: &str) -> Option<&'a ThemeEntry> {
    let key = themes::normalize(name);
    themes.iter().find(|t| themes::normalize(&t.name) == key)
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
    /// 主题名，或者 `{ light, dark }`：必须是列出的主题，写成列表里的写法。
    Theme,
}

/// 设置窗口能改的键。没列的（`font.thicken`、`window.sidebar_width`、`[colors]`）界面上没有控件。
const KEYS: &[(&str, Kind)] = &[
    ("theme", Kind::Theme),
    ("font.family", Kind::Name),
    ("font.size", Kind::Number),
    ("font.fallback", Kind::Names),
    ("font.cell_height", Kind::Number),
    ("text.minimum_contrast", Kind::Number),
    ("text.bold_is_bright", Kind::Bool),
    ("cursor.blink", Kind::Bool),
    ("cursor.style", Kind::Choice),
    ("window.tab_position", Kind::Choice),
    ("window.background_opacity", Kind::Number),
    ("window.background_blur", Kind::Bool),
    ("shell.integration", Kind::Bool),
    ("selection.copy_on_select", Kind::Bool),
    ("keyboard.macos_text_editing", Kind::Bool),
];

/// `key = value` 转成要合并的 TOML 片段，比如 `[font]\nsize = 14\n`。不能写时是 None。
fn snippet(key: &str, value: &Value, themes: &[ThemeEntry]) -> Option<String> {
    let &(_, kind) = KEYS.iter().find(|(k, _)| *k == key)?;
    // 和解析配置的规则一样：不能是空的，不能太长。
    let name = |v: &Value| {
        v.as_str()
            .filter(|s| !s.trim().is_empty() && s.chars().count() <= config::MAX_NAME_CHARS)
            .map(config::toml_string)
    };
    let theme = |v: &Value| {
        Some(config::toml_string(
            &listed_theme(themes, v.as_str()?)?.name,
        ))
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
                .as_array()
                .filter(|list| list.len() <= config::MAX_FALLBACK)?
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

/// 写进 [`BACKUP_NAME`]，覆盖上一份，权限和 config.toml 一样。备份名是符号链接时换掉的是链接
/// 本身，不顺着它写到别的文件上。
fn backup(config: &Path, bytes: &[u8]) -> Result<(), String> {
    let permissions = std::fs::metadata(config).ok().map(|m| m.permissions());
    sotty_import::write::overwrite(
        &config.with_file_name(BACKUP_NAME),
        bytes,
        permissions.as_ref(),
    )
    .map_err(|err| format!("Could not back up config.toml: {err}."))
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
    for (name, src) in sotty_render::theme::builtin_themes() {
        let key = themes::normalize(name);
        if !list.iter().any(|t| themes::normalize(&t.name) == key) {
            list.extend(parse((*name).to_owned(), src));
        }
    }
    list.sort_by_key(|t| t.name.to_lowercase());
    list
}

fn palette(theme: &Theme) -> Value {
    let hex = |c: sotty_render::ui::Rgba| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
    let ui = &theme.ui;
    json!({
        "background": hex(ui.tab_bar_bg),
        "panel": hex(ui.tab_active_bg),
        "hover": hex(ui.tab_hover_bg),
        "separator": hex(ui.separator),
        "text": hex(ui.text),
        "text_dim": hex(ui.text_dim),
        "accent": hex(ui.accent),
        "error": hex(ui.status_error),
        "overlay": hex(ui.overlay_bg),
        "overlay_border": hex(ui.overlay_border),
        "overlay_text": hex(ui.overlay_text),
        "terminal_bg": format!("#{:02x}{:02x}{:02x}", theme.terminal.bg.r, theme.terminal.bg.g, theme.terminal.bg.b),
        "terminal_fg": format!("#{:02x}{:02x}{:02x}", theme.terminal.fg.r, theme.terminal.fg.g, theme.terminal.fg.b),
    })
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

/// 鼠标选区与系统文本编辑习惯；命令绑定在独立的 Shortcuts 页。
fn controls(page: &Page) -> Value {
    json!({ "id": "controls", "title": "Controls", "sections": [
        section("Selection", vec![page.toggle(
            "selection.copy_on_select", "Copy on Select", page.config.selection.copy_on_select,
            Some("Selecting text with the mouse copies it to the clipboard."),
        )]),
        section("Keyboard", vec![page.toggle(
            "keyboard.macos_text_editing", "macOS Text Editing", page.config.keyboard.macos_text_editing,
            Some("Use standard macOS text editing shortcuts in the terminal."),
        )]),
    ] })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn shortcuts_view_keeps_effective_bindings_when_file_conflicts() {
        let home = Home::new(Some("[shortcuts]\nnew_tab=['cmd+d']"));
        let loaded = config::parse("[shortcuts]\nnew_tab=['ctrl+t','cmd+ctrl+t']");
        let effective = crate::shortcuts::Snapshot::compile(loaded.config.shortcuts, true).unwrap();
        let view = home
            .window()
            .view_with_effective_shortcuts(Some((&effective, 4)));
        assert!(
            view["notice"]
                .as_str()
                .unwrap()
                .contains("already assigned")
        );
        let rows = view["shortcuts"]["commands"].as_array().unwrap();
        let row = rows.iter().find(|row| row["id"] == "new_tab").unwrap();
        assert_eq!(row["bindings"][0]["display"], "⌃T");
        assert_eq!(row["bindings"][1]["display"], "⌃⌘T");
        assert_eq!(view["shortcuts"]["editable"], false);
    }

    /// 临时的家目录，`~/.config/sotty/` 已经建好，config.toml 可选。
    struct Home {
        dir: tempfile::TempDir,
    }

    impl Home {
        fn new(config: Option<&str>) -> Home {
            let dir = tempfile::tempdir().unwrap();
            fs::create_dir_all(dir.path().join(".config/sotty")).unwrap();
            let home = Home { dir };
            if let Some(text) = config {
                fs::write(home.config(), text).unwrap();
            }
            home
        }

        fn config(&self) -> PathBuf {
            self.dir.path().join(".config/sotty/config.toml")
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
                ghostty_resources: None,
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
        assert_eq!(
            ids,
            ["general", "appearance", "controls", "shortcuts", "import"]
        );
        assert_eq!(
            titles(&view, 0),
            ["Tab Position", "Shell Integration", "Settings File"]
        );
        assert_eq!(
            titles(&view, 1),
            [
                "Theme",
                "Cursor Style",
                "Blink Cursor",
                "Font",
                "Size",
                "Line Height",
                "Fallback Fonts",
                "Minimum Contrast",
                "Show Bold Text in Bright Colors",
                "Background Opacity",
                "Blur Background",
            ]
        );
        let tabs = item(&view, "window.tab_position");
        assert_eq!(tabs["value"], "top");
        assert_eq!(
            tabs["options"][1],
            json!({ "value": "left", "title": "Left" })
        );
        let cursor = item(&view, "cursor.style");
        assert_eq!(cursor["value"], "block");
        assert_eq!(
            cursor["options"],
            json!([
                { "value": "block", "title": "Block" },
                { "value": "bar", "title": "Bar" },
                { "value": "underline", "title": "Underline" },
            ])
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
            json!({ "light": "Sotty Light", "dark": "Sotty Dark" })
        );
        assert_eq!(theme["system"], theme["value"]);
        let settings_file = &view["pages"][0]["sections"][2]["items"][0];
        assert_eq!(settings_file["value"], "~/.config/sotty/config.toml");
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
            ("cursor.style", json!("bar")),
            ("window.background_opacity", json!(0.8)),
            ("window.background_blur", json!(true)),
            ("shell.integration", json!(false)),
            ("selection.copy_on_select", json!(true)),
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
    fn values_sotty_would_not_accept_are_refused() {
        let before = "[font]\nsize = 13\n";
        let home = Home::new(Some(before));
        let mut window = home.window();
        for (key, value) in [
            ("font.size", json!(900)),
            ("font.size", json!("14")),
            ("font.size", json!(null)),
            ("font.family", json!("  ")),
            ("font.fallback", json!(["Menlo", 3])),
            // 照解析配置的规则：名字最长 256 个字符，回退字体最多 16 个。
            ("font.family", json!("x".repeat(300))),
            ("font.fallback", json!(["x".repeat(300)])),
            ("font.fallback", json!(vec!["Menlo"; 17])),
            ("window.tab_position", json!("bottom")),
            ("cursor.style", json!("beam")),
            ("window.background_opacity", json!(1.5)),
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
                notice.starts_with(&format!("Sotty can't set {key} to ")),
                "{notice}"
            );
        }
        assert_eq!(home.backup(), None);
        set(&mut window, "font.size", json!(14));
        assert_eq!(window.view()["notice"], Value::Null);
    }

    /// 合并后的全文照启动时的规则再读一遍，这一项有问题就拦下，提示是 config.rs 的那句话。文件里
    /// 不认识的键再多也挤不掉它：显示的问题最多 16 条，这里用的是不截断的那份。（片段这一层已经
    /// 挡住了这些值，所以直接查 `check_merged`。）
    #[test]
    fn the_merged_file_is_checked_before_writing() {
        let unknown: String = (0..40).map(|i| format!("unknown{i} = 1\n")).collect();
        for (key, text, problem) in [
            (
                "font.family",
                format!("{unknown}[font]\nfamily = \"{}\"\n", "x".repeat(300)),
                "font.family is longer than 256 characters",
            ),
            (
                "font.fallback",
                format!(
                    "{unknown}[font]\nfallback = [{}]\n",
                    ["\"Menlo\""; 20].join(", ")
                ),
                "font.fallback lists 20 fonts; only the first 16 are used",
            ),
            (
                "font.size",
                format!("{unknown}[font]\nsize = 900\n"),
                "font.size 900 is outside 4–200",
            ),
            (
                "theme",
                format!("theme = {{ light = \"\", dark = \"Nord\" }}\n{unknown}"),
                "theme.light is empty",
            ),
        ] {
            assert_eq!(check_merged(&text, key), Err(problem.to_owned()), "{key}");
            let shown = config::parse(&text).problems;
            assert!(
                !shown.iter().any(|p| p.starts_with(problem)),
                "{key}: the shown problems should have been cut: {shown:?}"
            );
        }
        let fine = format!("{unknown}[font]\nsize = 14\n");
        assert_eq!(check_merged(&fine, "font.size"), Ok(()));
    }

    /// 能改的每一项写错了，问题都对得到它身上，不沾别的项；整节写错时这一节的每一项都带着。
    #[test]
    fn every_setting_gets_its_own_problems() {
        for &(key, _) in KEYS {
            let (wrong, broken) = match key.split_once('.') {
                Some((section, field)) => (
                    format!("[{section}]\n{field} = {{}}\n"),
                    format!("{section} = 1\n"),
                ),
                None => (format!("{key} = 1\n"), format!("{key} = {{ light = 1 }}\n")),
            };
            let checked = config::parse_checked(&wrong).unwrap();
            assert_eq!(problems_about(&checked.problems, key).count(), 1, "{wrong}");
            for &(other, _) in KEYS.iter().filter(|(k, _)| *k != key) {
                assert_eq!(
                    problems_about(&checked.problems, other).count(),
                    0,
                    "{other} in {wrong}"
                );
            }
            let checked = config::parse_checked(&broken).unwrap();
            assert_eq!(
                problems_about(&checked.problems, key).count(),
                1,
                "{broken}"
            );
        }
    }

    /// 不认识的键再多，设置项下面的问题也照样显示。
    #[test]
    fn many_unknown_keys_do_not_hide_a_problem() {
        let unknown: String = (0..40).map(|i| format!("unknown{i} = 1\n")).collect();
        let home = Home::new(Some(&format!("{unknown}[font]\nsize = 900\n")));
        assert_eq!(
            item(&home.window().view(), "font.size")["problem"],
            "font.size 900 is outside 4–200"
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
            ghostty_resources: None,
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

    /// 不透明时 Blur Background 灰掉。
    #[test]
    fn controls_that_would_do_nothing_are_disabled() {
        let home = Home::new(None);
        let view = home.window().view();
        assert_eq!(item(&view, "window.background_blur")["disabled"], true);
        let opacity = item(&view, "window.background_opacity");
        assert_eq!(
            (
                &opacity["min"],
                &opacity["max"],
                &opacity["step"],
                &opacity["control"]
            ),
            (&json!(0.0), &json!(1.0), &json!(0.05), &json!("slider"))
        );
        // 和渲染器一样量化到 1/255：0.998 是 254/255，透明；0.999 画出来是 255，不透明。
        for (opacity, disabled) in [
            (0.8, Value::Null),
            (0.998, Value::Null),
            (0.999, json!(true)),
        ] {
            let home = Home::new(Some(&format!("[window]\nbackground_opacity = {opacity}\n")));
            let view = home.window().view();
            assert_eq!(
                item(&view, "window.background_blur")["disabled"],
                disabled,
                "{opacity}"
            );
        }
    }

    /// Window 一节的控件写进同一个 `[window]` 节，不另起 `[sidebar]`。
    #[test]
    fn window_controls_share_the_window_table() {
        let home = Home::new(Some("[font]\nsize = 13\n"));
        let mut window = home.window();
        for (key, value) in [
            ("window.background_opacity", json!(0.8)),
            ("window.background_blur", json!(true)),
        ] {
            set(&mut window, key, value);
            assert_eq!(window.view()["notice"], Value::Null, "{key}");
        }
        let text = home.text();
        let parsed: toml::Table = text.parse().unwrap();
        assert_eq!(
            parsed["window"],
            toml::Value::Table(
                "background_opacity = 0.8\nbackground_blur = true\n"
                    .parse()
                    .unwrap()
            ),
            "{text}"
        );
        assert_eq!(text.matches("[window]").count(), 1, "{text}");
        assert!(!text.contains("[sidebar]"), "{text}");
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
        let themes = home.dir.path().join(".config/sotty/themes");
        fs::create_dir_all(&themes).unwrap();
        let src = sotty_render::theme::builtin_themes()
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
            json!({ "light": "Sotty Light", "dark": "Dracula" })
        );
        let names: Vec<&str> = theme["themes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"My Nord") && names.contains(&"Sotty Dark"),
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

    /// 文件里的主题名和列表里的写法不同（手写的 `dracula`，Import 写的文件名 `harbor-night`），
    /// 配置照样找得到：界面上选得中，写回去用列表里的写法。
    #[test]
    fn theme_names_match_the_way_the_config_finds_them() {
        let home = Home::new(Some("theme = \"dracula\"\n"));
        let mut window = home.window();
        let theme = item(&window.view(), "theme");
        assert_eq!(theme["value"], "Dracula");
        assert_eq!(
            theme["system"],
            json!({ "light": "Sotty Light", "dark": "Dracula" })
        );
        set(&mut window, "theme", theme["system"].clone());
        assert_eq!(window.view()["notice"], Value::Null);
        assert_eq!(
            home.text(),
            "theme = { light = \"Sotty Light\", dark = \"Dracula\" }\n"
        );
        set(
            &mut window,
            "theme",
            json!({ "light": "solarized light", "dark": "NORD" }),
        );
        assert_eq!(
            home.text(),
            "theme = { light = \"Solarized Light\", dark = \"Nord\" }\n"
        );

        let themes = home.dir.path().join(".config/sotty/themes");
        fs::create_dir_all(&themes).unwrap();
        let src = sotty_render::theme::builtin_themes()
            .iter()
            .find(|(n, _)| *n == "Nord")
            .unwrap()
            .1;
        fs::write(
            themes.join("harbor-night.toml"),
            src.replacen("name = \"Nord\"", "name = \"Harbor Night\"", 1),
        )
        .unwrap();
        fs::write(
            home.config(),
            "theme = { light = \"Sotty Light\", dark = \"harbor-night\" }\n",
        )
        .unwrap();
        let mut window = home.window();
        let theme = item(&window.view(), "theme");
        assert_eq!(
            theme["value"],
            json!({ "light": "Sotty Light", "dark": "Harbor Night" })
        );
        set(&mut window, "theme", json!("harbor-night"));
        assert_eq!(home.text(), "theme = \"Harbor Night\"\n");
    }

    /// 备份名是符号链接时换掉链接本身：断掉的链接挡不住写设置，好的链接指向的文件不被覆盖。
    /// 备份的权限和 config.toml 一样。
    #[test]
    fn a_link_at_the_backup_name_is_replaced_not_followed() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        for target in ["missing.toml", "mine.toml"] {
            let home = Home::new(Some("[font]\nsize = 13\n"));
            fs::set_permissions(home.config(), fs::Permissions::from_mode(0o600)).unwrap();
            let dir = home.config().parent().unwrap().to_owned();
            if target == "mine.toml" {
                fs::write(dir.join(target), "keep me\n").unwrap();
            }
            symlink(dir.join(target), dir.join(BACKUP_NAME)).unwrap();
            let mut window = home.window();
            set(&mut window, "font.size", json!(14));
            assert_eq!(window.view()["notice"], Value::Null, "{target}");
            assert_eq!(home.text(), "[font]\nsize = 14\n");
            let backup = fs::symlink_metadata(dir.join(BACKUP_NAME)).unwrap();
            assert!(backup.is_file(), "{target}");
            assert_eq!(backup.permissions().mode() & 0o7777, 0o600);
            assert_eq!(home.backup().as_deref(), Some("[font]\nsize = 13\n"));
            if target == "mine.toml" {
                assert_eq!(fs::read_to_string(dir.join(target)).unwrap(), "keep me\n");
            }
        }
    }

    /// 页名、节名、设置项的名字、按钮和下拉的选项都是 title-style（AGENTS.md）。整句的说明不在
    /// 其中（`note`、Import 页的 `intro`、`no_source`）。
    #[test]
    fn labels_are_title_style() {
        fn walk(value: &Value, out: &mut Vec<String>) {
            match value {
                Value::Object(map) => {
                    for (key, v) in map {
                        match (key.as_str(), v) {
                            // 主题的名字是数据，不是文案。
                            ("themes", _) => {}
                            ("title" | "button" | "name", Value::String(s)) => out.push(s.clone()),
                            ("labels", Value::Object(labels)) => {
                                for (label, text) in labels {
                                    // open_failed 是提示框的标题，整句（下面单独查）。
                                    // conflict_title 也是提示框的标题，整句；record_hint 是
                                    // VoiceOver 的提示，整句。
                                    if ![
                                        "intro",
                                        "no_source",
                                        "open_failed",
                                        "no_results",
                                        "record_prompt",
                                        "record_hint",
                                        "conflict_title",
                                        "restore_all_message",
                                        "scope_note",
                                        "terminal_note",
                                    ]
                                    .contains(&label.as_str())
                                    {
                                        // remove_one 是模板，代入一个组合再查。
                                        out.extend(
                                            text.as_str().map(|t| t.replace("{shortcut}", "⌘T")),
                                        );
                                    }
                                }
                            }
                            (_, v) => walk(v, out),
                        }
                    }
                }
                Value::Array(list) => list.iter().for_each(|v| walk(v, out)),
                _ => {}
            }
        }
        let home = Home::new(Some("[window]\ntab_position = \"left\"\n"));
        let view = home.window().view();
        // 提示框的标题是完整的句子，和 Sheets::notice 的约定一样。
        assert_eq!(view["labels"]["open_failed"], OPEN_FAILED_TITLE);
        assert!(OPEN_FAILED_TITLE.ends_with('.'));
        assert!(crate::test_util::title_style(OPEN_FAILED_TITLE).is_err());
        for key in ["conflict_title", "record_hint"] {
            let text = view["shortcuts"]["labels"][key].as_str().unwrap();
            assert!(text.ends_with('.'), "{key}: {text:?}");
            assert!(
                crate::test_util::title_style(text).is_err(),
                "{key}: {text:?}"
            );
        }
        assert!(
            view["shortcuts"]["labels"]["remove_one"]
                .as_str()
                .unwrap()
                .contains("{shortcut}")
        );
        let mut labels = Vec::new();
        walk(&view, &mut labels);
        assert!(labels.len() > 40, "{labels:?}");
        for label in &labels {
            assert_eq!(crate::test_util::title_style(label), Ok(()));
        }
    }

    #[test]
    fn enabling_text_editing_rejects_conflicting_shortcuts_without_writing() {
        let before =
            "[keyboard]\nmacos_text_editing = false\n[shortcuts]\nnew_tab = ['cmd+left']\n";
        let home = Home::new(Some(before));
        let mut window = home.window();
        set(&mut window, "keyboard.macos_text_editing", json!(true));
        assert_eq!(home.text(), before);
        assert!(
            window.view()["notice"]
                .as_str()
                .unwrap()
                .contains("already assigned")
        );
        assert_eq!(
            item(&window.view(), "keyboard.macos_text_editing")["value"],
            false
        );
        assert_eq!(home.backup(), None);
    }

    #[test]
    fn controls_only_contain_behavior_toggles() {
        let home = Home::new(None);
        let mut window = home.window();
        let view = window.view();
        let sections = view["pages"][2]["sections"].as_array().unwrap();
        assert_eq!(sections.len(), 2);
        assert_eq!(item(&view, "selection.copy_on_select")["value"], false);
        assert_eq!(item(&view, "keyboard.macos_text_editing")["value"], true);
        assert_eq!(
            set(&mut window, "keyboard.macos_text_editing", json!(false)),
            Effect::Update
        );
        assert_eq!(
            item(&window.view(), "keyboard.macos_text_editing")["value"],
            false
        );
    }

    #[test]
    fn shortcuts_have_their_own_page_and_stable_command_ids() {
        let view = Home::new(None).window().view();
        assert_eq!(view["pages"][3]["id"], "shortcuts");
        let commands = view["shortcuts"]["commands"].as_array().unwrap();
        assert!(commands.len() > 30);
        for id in ["copy", "quit", "find", "find_next", "find_previous"] {
            assert!(commands.iter().any(|row| row["id"] == id), "{id}");
        }
        for row in commands {
            for binding in row["bindings"].as_array().unwrap() {
                let text = binding["display"].as_str().unwrap();
                assert!(
                    !text
                        .chars()
                        .any(|c| c.is_control() || ('\u{E000}'..='\u{F8FF}').contains(&c)),
                    "{text}"
                );
                assert!(
                    crate::shortcuts::Stroke::parse(binding["value"].as_str().unwrap()).is_ok()
                );
            }
        }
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

/// 界面拿到的整窗 JSON 的样子，存成 Swift 外壳测试（`SettingsUITests.swift`）用的 fixture，做法和 Import 页的一样
/// （`import.rs` 末尾）。改了 [`SettingsWindow::view`] 的字段时，用
/// `SOTTY_UPDATE_FIXTURES=1 cargo test -p sotty-appcore settings` 重新生成。
///
/// 除了 `import`（由 Import 页自己的 fixture 覆盖），每个可选字段都至少在一份里有值。主题只留
/// 几个，免得加一个自带主题就要改 fixture。
#[cfg(test)]
mod fixture {
    use std::fs;

    use super::*;

    const FIXTURE: &str = "tests/fixtures/settings-views.json";

    fn env(home: &Path) -> Env {
        Env {
            home: Some(home.into()),
            xdg_config_home: None,
            ghostty_resources: None,
        }
    }

    fn window(home: &Path, config: Option<&str>) -> SettingsWindow {
        let path = home.join(".config/sotty/config.toml");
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
                            ["Sotty Dark", "Sotty Light", "My Nord"]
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
        let themes = home("b").join(".config/sotty/themes");
        fs::create_dir_all(&themes).unwrap();
        let nord = sotty_render::theme::builtin_themes()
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
        // 录制结果也覆盖 Swift 的可选字段解码，不写入配置。
        problems.record_shortcut(
            "fixture-record",
            crate::shortcuts::Stroke::parse("cmd+shift+t").map_err(str::to_owned),
        );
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
        if std::env::var_os("SOTTY_UPDATE_FIXTURES").is_some() {
            fs::write(&path, &text).unwrap();
        }
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            text,
            "run with SOTTY_UPDATE_FIXTURES=1"
        );
    }
}
