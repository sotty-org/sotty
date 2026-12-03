//! Ghostty → Sotty（`docs/design/sotty-shell.md` §9.3）。读法照 Ghostty 源码（MIT，
//! `src/config/Config.zig`、`theme.zig`、`path.zig`）的行为：
//!
//! - 默认文件按这个顺序读：`$XDG_CONFIG_HOME/ghostty/config`、`…/config.ghostty`，macOS 上再读
//!   `~/Library/Application Support/com.mitchellh.ghostty/` 下的这两个。后读的覆盖先读的；
//! - `config-file` 引用的文件在默认文件全部读完以后才读，按出现的顺序，嵌套的引用排在队尾，
//!   每个文件只读一次（[`follow_includes`]）；
//! - 主题先生效，主配置再覆盖上去，所以主配置里的颜色写进 `[colors.terminal]`；
//! - 主题按名字先找 `$XDG_CONFIG_HOME/ghostty/themes/`，再找 Ghostty.app 自带的主题库
//!   （iTerm2-Color-Schemes），也可以是绝对路径；找到的转成 Sotty 主题文件，从用户本机的 Ghostty
//!   读，Sotty 不打包这些主题（`docs/research/theming.md` §10.4）。都没有时引用 Sotty 同名的自带
//!   主题，算近似。
//!
//! 读文件由调用方做：[`follow_includes`] 通过回调读引用的文件，[`convert`] 通过回调找主题。

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::color::{self, Color};
use crate::common::{self, ThemeColors};
use crate::report::{self, Kind, Report, source};
use crate::{Import, Settings, ThemeChoice, ThemeFile, ThemeRef, builtin_theme, lenient, toml_out};

/// 一个读好的文件。`label` 打印在报告里（调用方给，比如 `~/.config/ghostty/config`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GhosttyFile {
    pub path: PathBuf,
    pub label: String,
    pub text: String,
}

/// 回调读文件的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    Found(GhosttyFile),
    NotFound,
    /// 文件在但读不了，里面是原因。
    Failed(String),
}

/// 一次最多读这么多个配置文件，免得引用链失控。
const MAX_FILES: usize = 32;

/// 主配置里颜色键 → `[colors.terminal]` 的键。
const TERMINAL_KEYS: &[(&str, &str)] = &[
    ("foreground", "foreground"),
    ("background", "background"),
    ("cursor-color", "cursor"),
    ("cursor-text", "cursor_text"),
    ("selection-background", "selection_background"),
    ("selection-foreground", "selection_foreground"),
];

/// 认识但不导入的键，各给一句原因。
const KNOWN_SKIPPED: &[(&str, &str)] = &[
    ("keybind", "key bindings are not imported"),
    ("background-opacity", "Sotty's window is opaque"),
    ("background-blur", "Sotty's window is opaque"),
    (
        "font-family-bold",
        "Sotty picks bold and italic faces from the font family",
    ),
    (
        "font-family-italic",
        "Sotty picks bold and italic faces from the font family",
    ),
    (
        "font-family-bold-italic",
        "Sotty picks bold and italic faces from the font family",
    ),
    ("window-padding-x", "Sotty has no window padding setting"),
    ("window-padding-y", "Sotty has no window padding setting"),
];

/// 读 `config-file` 引用的文件。`roots` 是已经读好的默认文件（或者用户指定的那一个），按读的
/// 顺序；`home` 用来展开 `~/`；`realpath` 给相对路径取真实路径（命令行里是
/// `fs::canonicalize`）。返回全部文件（`roots` 在前）和读不了的引用。
///
/// 照 Ghostty（`Config.zig` 的 `loadRecursiveFiles`、`path.zig` 的 `expand`）：
/// - 同一个路径只按 config-file 读一次，再遇到就跳过。默认文件不算在内：config-file 指回默认
///   文件时会再读一遍（后面的值照常覆盖前面的）；
/// - 相对路径按所在文件的目录取 realpath，文件不存在时按字面拼接，`.` 和 `..` 照常处理；
///   `~/` 开头的和绝对路径原样用，不取 realpath。
pub fn follow_includes(
    roots: Vec<GhosttyFile>,
    home: Option<&Path>,
    read: &mut dyn FnMut(&Path) -> Lookup,
    realpath: &dyn Fn(&Path) -> io::Result<PathBuf>,
) -> (Vec<GhosttyFile>, Report) {
    let mut report = Report::default();
    // 待读的（路径，可以没有，报告里的写法）。
    let mut queue: Vec<(PathBuf, bool, String)> = Vec::new();
    let mut done = 0;
    let mut files: Vec<GhosttyFile> = Vec::new();
    // 已经按 config-file 读过的路径。
    let mut loaded: Vec<PathBuf> = Vec::new();
    for f in roots {
        enqueue(&f, home, realpath, &mut queue, done, &mut report);
        files.push(f);
    }
    while done < queue.len() {
        let (path, optional, src) = queue[done].clone();
        done += 1;
        if loaded.contains(&path) {
            report.skipped(
                src,
                "already loaded; Ghostty loads each config-file path only once",
            );
            continue;
        }
        loaded.push(path.clone());
        if files.len() >= MAX_FILES {
            report.skipped(src, "too many config files");
            continue;
        }
        match read(&path) {
            Lookup::Found(f) => {
                enqueue(&f, home, realpath, &mut queue, done, &mut report);
                files.push(f);
            }
            Lookup::NotFound if optional => {}
            Lookup::NotFound => report.skipped(src, "file not found"),
            Lookup::Failed(why) => report.skipped(src, &why),
        }
    }
    (files, report)
}

/// 把 `file` 里的 `config-file` 排进队列。空值清空还没读的（Ghostty 的写法是清空列表）。
fn enqueue(
    file: &GhosttyFile,
    home: Option<&Path>,
    realpath: &dyn Fn(&Path) -> io::Result<PathBuf>,
    queue: &mut Vec<(PathBuf, bool, String)>,
    done: usize,
    report: &mut Report,
) {
    for l in lenient::parse(&file.text).lines {
        if l.key != "config-file" {
            continue;
        }
        // Ghostty 先去掉行的引号（lenient 已经做了），再去 `?`，再去一次引号。
        let Some(value) = (!l.value.is_empty()).then_some(l.value.as_str()) else {
            queue.truncate(done);
            continue;
        };
        let (optional, rest) = match value.strip_prefix('?') {
            Some(rest) => (true, rest),
            None => (false, value),
        };
        let rest = rest
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(rest);
        if rest.is_empty() {
            continue;
        }
        let src = source(&l.key, &l.value);
        let path = match (rest.strip_prefix("~/"), home) {
            (Some(tail), Some(home)) => home.join(tail),
            _ if Path::new(rest).is_absolute() => PathBuf::from(rest),
            _ => {
                let joined = file.path.parent().unwrap_or(Path::new("/")).join(rest);
                match realpath(&joined) {
                    Ok(real) => real,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => lexical(&joined),
                    Err(e) => {
                        report.skipped(src, &format!("cannot resolve the path: {e}"));
                        continue;
                    }
                }
            }
        };
        queue.push((path, optional, src));
    }
}

/// 按字面处理 `.` 和 `..`，不看文件系统（Zig 的 `std.fs.path.resolve`）。
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// 转换 Ghostty 的配置。`files` 按读的顺序（[`follow_includes`] 的结果）；`find_theme` 按名字或
/// 绝对路径找用户的主题文件（`~/` 由它展开）。
pub fn convert(files: &[GhosttyFile], find_theme: &mut dyn FnMut(&str) -> Lookup) -> Import {
    let mut report = Report::default();
    let label = match files {
        [] => String::new(),
        [one] => report::clean(&one.label, 80),
        [first, rest @ ..] => format!(
            "{} and {} more file{}",
            report::clean(&first.label, 80),
            rest.len(),
            if rest.len() == 1 { "" } else { "s" }
        ),
    };
    let mut settings = Settings {
        source: format!("Ghostty ({label})"),
        ..Default::default()
    };
    let mut lines: Vec<lenient::Line> = Vec::new();
    for f in files {
        let parsed = lenient::parse(&f.text);
        for (line, text) in &parsed.bad {
            report.skipped(
                format!(
                    "{}: line {line}: {}",
                    report::clean(&f.label, 80),
                    report::clean(text, 60)
                ),
                "not a key = value setting",
            );
        }
        lines.extend(parsed.lines);
    }
    let last = |key: &str| lines.iter().rev().find(|l| l.key == key);

    // 主题。
    let mut files_out: Vec<ThemeFile> = Vec::new();
    // 已经转过的主题：名字 → files_out 的下标。
    let mut converted: Vec<(String, usize)> = Vec::new();
    if let Some(l) = last("theme") {
        let mut resolve = |slot: &str, name: &str, report: &mut Report| {
            resolve_theme(
                slot,
                name,
                find_theme,
                &mut files_out,
                &mut converted,
                report,
            )
        };
        settings.theme = match theme_value(&l.value) {
            _ if l.value.is_empty() => {
                report.skipped(source(&l.key, &l.value), "empty, so Ghostty's default");
                None
            }
            Some((light, dark)) if light == dark => {
                resolve("theme", light, &mut report).map(ThemeChoice::Fixed)
            }
            Some((light, dark)) => {
                let light = resolve("theme (light)", light, &mut report);
                let dark = resolve("theme (dark)", dark, &mut report);
                match (light, dark) {
                    (Some(light), Some(dark)) => Some(ThemeChoice::System { light, dark }),
                    (Some(one), None) | (None, Some(one)) => Some(ThemeChoice::Fixed(one)),
                    (None, None) => None,
                }
            }
            None => {
                report.skipped(
                    source(&l.key, &l.value),
                    "should be a name, or light:NAME,dark:NAME",
                );
                None
            }
        };
    }

    // font-family 是列表：后面的是回退字体，空值清空。
    let mut families: Vec<&str> = Vec::new();
    for l in lines.iter().filter(|l| l.key == "font-family") {
        if l.value.is_empty() {
            families.clear();
        } else {
            families.push(&l.value);
        }
    }

    // 其余的键，按第一次出现的顺序，每个键报一行。
    let mut seen: Vec<&str> = Vec::new();
    for l in &lines {
        let key = l.key.as_str();
        if matches!(key, "theme" | "font-family" | "config-file") {
            continue;
        }
        // 能重复的键每一行都报；其他的只看最后一次。
        let repeatable = matches!(key, "palette" | "keybind");
        if !repeatable {
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
        }
        let l = if repeatable {
            l
        } else {
            last(key).unwrap_or(l)
        };
        let src = source(key, &l.value);
        if l.value.is_empty() {
            if key == "palette" {
                settings.palette.clear();
                report.skipped(src, "resets the palette; entries before it are dropped");
            } else {
                report.skipped(src, "empty, so Ghostty's default");
            }
            continue;
        }
        match key {
            "font-size" => common::font_size(&mut settings, &mut report, src, &l.value),
            "adjust-cell-height" => {
                common::cell_height(&mut settings, &mut report, src, &l.value);
            }
            "font-thicken" => common::thicken(&mut settings, &mut report, src, &l.value),
            "palette" => match palette_entry(&l.value) {
                Some((i, c)) => {
                    common::palette(&mut settings, &mut report, src, i, ghostty_color(c));
                }
                None => report.skipped(src, "should be N=COLOR with N from 0 to 255"),
            },
            "minimum-contrast" => match l.value.parse::<f64>() {
                Ok(v) if (1.0..=21.0).contains(&v) => {
                    set_other(
                        &mut settings,
                        "text",
                        "minimum_contrast",
                        toml_out::number(v),
                    );
                    report.approximate(
                        src,
                        "text.minimum_contrast",
                        "Sotty only adjusts palette colors, not 24-bit colors",
                    );
                }
                _ => report.skipped(src, "should be a number from 1 to 21"),
            },
            "bold-is-bright" | "cursor-style-blink" => {
                let (sec, target) = if key == "bold-is-bright" {
                    ("text", "bold_is_bright")
                } else {
                    ("cursor", "blink")
                };
                match l.value.as_str() {
                    v @ ("true" | "false") => {
                        set_other(&mut settings, sec, target, v.to_owned());
                        report.mapped(src, &format!("{sec}.{target}"));
                    }
                    _ => report.skipped(src, "should be true or false"),
                }
            }
            "bold-color" if l.value == "bright" => {
                set_other(&mut settings, "text", "bold_is_bright", "true".to_owned());
                report.mapped(src, "text.bold_is_bright");
            }
            "bold-color" => report.skipped(src, "Sotty has no bold color setting"),
            // 取值见 Ghostty 1.3.1 的 man 页：block、bar、underline、block_hollow。
            "cursor-style" => match l.value.as_str() {
                v @ ("block" | "bar" | "underline") => {
                    set_other(&mut settings, "cursor", "style", format!("\"{v}\""));
                    report.mapped(src, "cursor.style");
                }
                "block_hollow" => report.skipped(src, "Sotty has no hollow cursor style"),
                _ => report.skipped(src, "should be block, bar, underline or block_hollow"),
            },
            // 【事实】1.3.1 的 man 页：取值 false/true/clipboard，true "prefer to copy to the
            // selection clipboard, otherwise … the system clipboard"，clipboard 两边都写。765ea37a
            // （1.3.2-dev，Config.zig 的 `copy-on-select`、`compatCopyOnSelect`）改成
            // none/primary/clipboard/both，true、false 兼容成 clipboard、none；macOS 上 primary
            // 不起作用，both 只写系统剪贴板。【推断】macOS 上有 selection clipboard（765ea37a 里是
            // 私有的 pasteboard），所以 1.3.1 的 true 不写系统剪贴板，和新版相反，不导入；其余取值
            // 在两个版本里对系统剪贴板的效果一致。见 sotty-shell.md §9.3。
            "copy-on-select" => match l.value.as_str() {
                v @ ("none" | "false" | "primary" | "clipboard" | "both") => {
                    let on = matches!(v, "clipboard" | "both");
                    set_other(&mut settings, "selection", "copy_on_select", on.to_string());
                    report.mapped(src, "selection.copy_on_select");
                }
                "true" => {
                    report.skipped(src, "means different things in different Ghostty versions")
                }
                _ => report.skipped(
                    src,
                    "should be none, primary, clipboard, both, true or false",
                ),
            },
            _ => {
                if let Some(&(_, target)) = TERMINAL_KEYS.iter().find(|(k, _)| *k == key) {
                    let c = ghostty_color(&l.value);
                    common::terminal_color(&mut settings, &mut report, src, target, c);
                } else if let Some((_, why)) = KNOWN_SKIPPED.iter().find(|(k, _)| *k == key) {
                    report.skipped(src, why);
                } else if key.starts_with("font-style") {
                    report.skipped(src, "Sotty has no font style setting");
                } else {
                    report.skipped(src, "no Sotty equivalent");
                }
            }
        }
    }

    common::fonts(&mut settings, &mut report, &families);

    Import {
        settings: Some(settings),
        themes: files_out,
        report,
    }
}

fn set_other(settings: &mut Settings, sec: &'static str, key: &'static str, value: String) {
    settings.other.retain(|(s, k, _)| !(*s == sec && *k == key));
    settings.other.push((sec, key, value));
}

/// `theme` 的值 → （浅色，深色）。带 `,`、`=` 或 `:` 时是 `light:A,dark:B`，两个都要写；
/// 否则浅色深色同一个。写错时 None。
fn theme_value(value: &str) -> Option<(&str, &str)> {
    if !value.contains([',', '=', ':']) {
        let name = value.trim();
        return Some((name, name));
    }
    let (mut light, mut dark) = (None, None);
    for part in value.split(',') {
        let (k, v) = part.split_once(':')?;
        let v = v.trim();
        match k.trim() {
            "light" => light = Some(v),
            "dark" => dark = Some(v),
            _ => return None,
        }
    }
    Some((light?, dark?))
}

/// `palette = N=COLOR`。
fn palette_entry(value: &str) -> Option<(u8, &str)> {
    let (i, c) = value.split_once('=')?;
    Some((i.trim().parse().ok()?, c.trim()))
}

/// Ghostty 的颜色：`#rrggbb`、`rrggbb`、`#rgb`、`rgb`。X11 颜色名和 `rgb:` 写法不导入。
fn ghostty_color(value: &str) -> Result<Color, &'static str> {
    let v = value.trim();
    if v == "cell-foreground" || v == "cell-background" {
        return Err("Sotty cannot take this color from the cell");
    }
    let hex = v.strip_prefix('#').unwrap_or(v);
    if matches!(hex.len(), 3 | 6)
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(Some(c)) = color::parse(&format!("#{hex}"))
    {
        return Ok(c);
    }
    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphabetic() || b == b' ') {
        return Err("color names are not imported; write it as a hex code");
    }
    Err("not a color Sotty can import")
}

/// 按名字找主题：先找用户的主题文件（转成 Sotty 主题），再找同名的 Sotty 自带主题。
fn resolve_theme(
    slot: &str,
    name: &str,
    find_theme: &mut dyn FnMut(&str) -> Lookup,
    files: &mut Vec<ThemeFile>,
    converted: &mut Vec<(String, usize)>,
    report: &mut Report,
) -> Option<ThemeRef> {
    let src = source(slot, name);
    if let Some(&(_, f)) = converted.iter().find(|(n, _)| n == name) {
        report.mapped(src, &format!("theme ({})", files[f].stem));
        return Some(ThemeRef::File(f));
    }
    // Ghostty：名字里不能有路径分隔符，除非是绝对路径。
    if name.contains('/') && !name.starts_with('/') && !name.starts_with("~/") {
        report.skipped(src, "Ghostty only takes a theme name or an absolute path");
        return None;
    }
    match find_theme(name) {
        Lookup::Found(file) => {
            let mut theme_report = Report::default();
            if let Some(theme) = theme_file(&file, &mut theme_report) {
                report.mapped(src, &format!("theme ({})", theme.stem));
                report.extend(theme_report);
                files.push(theme);
                converted.push((name.to_owned(), files.len() - 1));
                return Some(ThemeRef::File(files.len() - 1));
            }
            report.extend(theme_report);
        }
        Lookup::Failed(why) => {
            report.skipped(src, &why);
            return None;
        }
        Lookup::NotFound => {}
    }
    if let Some(builtin) = builtin_theme(name) {
        report.approximate(
            src,
            &format!("theme ({builtin})"),
            "uses Sotty's bundled theme of the same name; its colors may differ a little from Ghostty's",
        );
        return Some(ThemeRef::Builtin(builtin));
    }
    report.skipped(
        src,
        "no theme with this name in Ghostty's themes folder or in Ghostty.app, and no Sotty theme with this name",
    );
    None
}

/// 只有颜色、而且前景、背景、调色板都有的文件是主题文件：单独给出时导入成主题，不当配置。
pub fn is_theme(text: &str) -> bool {
    let lines = lenient::parse(text).lines;
    let has = |key: &str| lines.iter().any(|l| l.key == key);
    has("palette")
        && has("background")
        && has("foreground")
        && lines
            .iter()
            .all(|l| l.key == "palette" || TERMINAL_KEYS.iter().any(|(k, _)| *k == l.key))
}

/// Ghostty 主题文件 → Sotty 主题，不写配置。一个文件时报告每一项；整个主题库（`--themes`）有
/// 几百个，只报转不成的和一行总数。
pub fn convert_themes(files: &[GhosttyFile]) -> Import {
    let mut report = Report::default();
    let mut themes = Vec::new();
    for f in files {
        let mut r = Report::default();
        themes.extend(theme_file(f, &mut r));
        if files.len() == 1 {
            report.extend(r);
        } else {
            report
                .entries
                .extend(r.entries.into_iter().filter(|e| e.kind == Kind::Skipped));
        }
    }
    if files.len() > 1 {
        report.mapped(
            format!("{} of {} themes", themes.len(), files.len()),
            "themes/",
        );
        report.approximate(
            "light or dark".to_owned(),
            "theme meta.appearance",
            "Ghostty themes do not say; guessed from each background",
        );
    }
    Import {
        settings: None,
        themes,
        report,
    }
}

/// Ghostty 主题文件（就是一份 Ghostty 配置）→ Sotty 主题。只读颜色；缺前景、背景或 0–15 号色时
/// 转不成（Sotty 主题的必填项），返回 None 并报告原因。
fn theme_file(file: &GhosttyFile, report: &mut Report) -> Option<ThemeFile> {
    let label = report::clean(&file.label, 60);
    let parsed = lenient::parse(&file.text);
    let last = |key: &str| parsed.lines.iter().rev().find(|l| l.key == key);
    let mut palette: [Option<Color>; 16] = [None; 16];
    let mut beyond = 0;
    let mut bad_palette = 0;
    let mut others: Vec<&str> = Vec::new();
    for l in &parsed.lines {
        match l.key.as_str() {
            "palette" => match palette_entry(&l.value) {
                Some((i, c)) if i < 16 => palette[usize::from(i)] = ghostty_color(c).ok(),
                Some(_) => beyond += 1,
                None => bad_palette += 1,
            },
            "background" | "foreground" => {}
            k if TERMINAL_KEYS.iter().any(|(key, _)| *key == k) => {}
            k if !others.contains(&k) => others.push(k),
            _ => {}
        }
    }
    let color = |key: &str| last(key).map(|l| ghostty_color(&l.value));
    let fg = color("foreground").and_then(Result::ok);
    let bg = color("background").and_then(Result::ok);
    let palette: Option<[Color; 16]> = palette
        .iter()
        .copied()
        .collect::<Option<Vec<_>>>()
        .and_then(|p| p.try_into().ok());
    let (Some(fg), Some(bg), Some(palette)) = (fg, bg, palette) else {
        report.skipped(
            label,
            "needs background, foreground and palette 0–15 as hex colors",
        );
        return None;
    };

    let mut extra: Vec<(&'static str, Color)> = Vec::new();
    let mut mapped = vec!["background", "foreground", "palette 0–15"];
    for &(key, target) in &TERMINAL_KEYS[2..] {
        match color(key) {
            None => {}
            Some(Ok(c)) => {
                extra.push((target, c));
                mapped.push(key);
            }
            Some(Err(why)) => {
                let l = last(key).expect("color() found it");
                report.skipped(format!("{label}: {}", source(key, &l.value)), why);
            }
        }
    }
    report.mapped(
        format!("{label}: {}", mapped.join(", ")),
        "theme [terminal]",
    );
    if beyond > 0 {
        report.skipped(
            format!("{label}: palette 16–255 ({})", entries(beyond)),
            "Sotty themes only have colors 0–15",
        );
    }
    if bad_palette > 0 {
        report.skipped(
            format!("{label}: palette ({})", entries(bad_palette)),
            "should be N=COLOR",
        );
    }
    for (line, text) in &parsed.bad {
        report.skipped(
            format!("{label}: line {line}: {}", report::clean(text, 60)),
            "not a key = value setting",
        );
    }
    if !others.is_empty() {
        report.skipped(
            format!("{label}: {}", report::clean(&others.join(", "), 80)),
            "only colors are read from theme files",
        );
    }
    let appearance = common::guess_appearance(bg);
    report.approximate(
        format!("{label}: light or dark"),
        "theme meta.appearance",
        &format!("Ghostty themes do not say; guessed {appearance} from the background"),
    );

    let name = file
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.label.clone());
    let (display, stem) = common::theme_names(&name, " Ghostty", "imported-ghostty-theme");
    let body = common::theme_body(
        &display,
        appearance,
        &ThemeColors {
            foreground: fg,
            background: bg,
            extra: &extra,
            palette: &palette,
            ui: &[],
        },
    );
    Some(ThemeFile {
        stem,
        source: format!("Ghostty ({label})"),
        body,
    })
}

fn entries(n: usize) -> String {
    if n == 1 {
        "1 entry".to_owned()
    } else {
        format!("{n} entries")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, text: &str) -> GhosttyFile {
        GhosttyFile {
            path: PathBuf::from(path),
            label: path.to_owned(),
            text: text.to_owned(),
        }
    }

    /// 测试里的路径都不存在：相对路径按字面拼。
    fn no_realpath(_: &Path) -> io::Result<PathBuf> {
        Err(io::ErrorKind::NotFound.into())
    }

    /// 从 `fs` 里找文件，可以读多次。
    fn reader(fs: Vec<GhosttyFile>) -> impl FnMut(&Path) -> Lookup {
        move |p: &Path| match fs.iter().find(|f| f.path == p) {
            Some(f) => Lookup::Found(f.clone()),
            None => Lookup::NotFound,
        }
    }

    fn paths(files: &[GhosttyFile]) -> Vec<&str> {
        files.iter().map(|f| f.path.to_str().unwrap()).collect()
    }

    #[test]
    fn relative_paths_are_resolved_before_comparing() {
        // 引用自己的几种写法都是同一个文件：读一次，其余跳过（原来会一直读到 32 个）。
        let x = file("/c/x", "config-file = ./x\nconfig-file = ../c/x\n");
        let root = file("/c/root", "config-file = ./x\n");
        let (files, report) = follow_includes(vec![root], None, &mut reader(vec![x]), &no_realpath);
        assert_eq!(paths(&files), ["/c/root", "/c/x"]);
        assert_eq!(report.entries.len(), 2, "{report}");
        assert!(report.to_string().contains("only once"), "{report}");
    }

    #[test]
    fn a_default_file_can_be_included_once_more() {
        // Ghostty 的 loaded 集合不含默认文件：config-file 指回它时再读一遍，第三次才跳过。
        let root = file("/c/config", "font-size = 12\nconfig-file = config\n");
        let (files, report) = follow_includes(
            vec![root.clone()],
            None,
            &mut reader(vec![root]),
            &no_realpath,
        );
        assert_eq!(paths(&files), ["/c/config", "/c/config"]);
        assert_eq!(report.entries.len(), 1, "{report}");
    }

    #[test]
    fn relative_paths_go_through_realpath() {
        let real = file("/real/x", "");
        let root = file(
            "/c/root",
            "config-file = link\nconfig-file = /real/x\nconfig-file = bad\n",
        );
        let realpath = |p: &Path| match p.to_str() {
            Some("/c/link") => Ok(PathBuf::from("/real/x")),
            Some("/c/bad") => Err(io::Error::other("loop")),
            _ => Err(io::ErrorKind::NotFound.into()),
        };
        let (files, report) = follow_includes(vec![root], None, &mut reader(vec![real]), &realpath);
        assert_eq!(paths(&files), ["/c/root", "/real/x"]);
        let text = report.to_string();
        assert!(
            text.contains("config-file = /real/x (already loaded"),
            "{text}"
        );
        assert!(
            text.contains("config-file = bad (cannot resolve the path: loop)"),
            "{text}"
        );
    }

    #[test]
    fn includes_are_read_after_the_roots_and_only_once() {
        let mut fs = vec![
            file("/c/a", "config-file = b\nconfig-file = ?missing\n"),
            file("/c/b", "config-file = /c/a\nconfig-file = \"?/c/q\"\n"),
            file("/c/q", ""),
            file("/h/inc", ""),
        ];
        let mut read = |p: &Path| match fs.iter().position(|f| f.path == p) {
            Some(i) => Lookup::Found(fs.remove(i)),
            None => Lookup::NotFound,
        };
        let roots = vec![
            file("/c/root1", "config-file = a\nconfig-file = ~/inc\n"),
            file("/c/root2", "config-file = nope\n"),
        ];
        let (files, report) =
            follow_includes(roots, Some(Path::new("/h")), &mut read, &no_realpath);
        let order: Vec<&str> = files.iter().map(|f| f.path.to_str().unwrap()).collect();
        // 两个 root 先读；引用按出现的顺序，嵌套的排在队尾。
        assert_eq!(
            order,
            ["/c/root1", "/c/root2", "/c/a", "/h/inc", "/c/b", "/c/q"]
        );
        let skipped: Vec<&str> = report.entries.iter().map(|e| e.source.as_str()).collect();
        // nope 不存在要报；?missing 不报；b 又引用 a，只读一次。
        assert_eq!(skipped, ["config-file = nope", "config-file = /c/a"]);
    }

    #[test]
    fn empty_config_file_clears_the_pending_list() {
        let mut read = |_: &Path| Lookup::NotFound;
        let roots = vec![file("/c/root", "config-file = a\nconfig-file =\n")];
        let (files, report) = follow_includes(roots, None, &mut read, &no_realpath);
        assert_eq!(files.len(), 1);
        assert!(report.entries.is_empty(), "{report}");
    }

    #[test]
    fn font_sizes_outside_sottys_range_are_left_out() {
        for (value, size) in [
            ("14", Some("14")),
            ("200", Some("200")),
            ("4", Some("4")),
            ("3.5", None),
            ("1e20", None),
            ("0", None),
            ("-12", None),
            ("big", None),
        ] {
            let text = format!("font-size = {value}\n");
            let import = convert(&[file("/c/config", &text)], &mut |_| Lookup::NotFound);
            let config = import.config_text(&[], crate::Origin::Command).unwrap();
            match size {
                Some(size) => assert!(
                    config.lines().any(|l| l == format!("size = {size}")),
                    "{value}: {config}"
                ),
                None => assert!(!config.contains("size ="), "{value}: {config}"),
            }
            let report = import.report.to_string();
            if size.is_none() {
                assert!(report.contains("Not Imported"), "{value}: {report}");
            }
        }
    }

    /// 只有 macOS 上会写系统剪贴板的取值打开 copy_on_select；`true` 在 Ghostty 1.3 和 1.4 含义
    /// 相反，不导入。
    #[test]
    fn copy_on_select_values() {
        for (value, want) in [
            ("clipboard", Some("true")),
            ("both", Some("true")),
            ("none", Some("false")),
            ("false", Some("false")),
            ("primary", Some("false")),
            ("true", None),
            ("yes", None),
        ] {
            let text = format!("copy-on-select = {value}\n");
            let import = convert(&[file("/c/config", &text)], &mut |_| Lookup::NotFound);
            let config = import.config_text(&[], crate::Origin::Command);
            let report = import.report.to_string();
            match want {
                Some(want) => {
                    let config = config.unwrap();
                    assert!(
                        config.contains(&format!("[selection]\ncopy_on_select = {want}\n")),
                        "{value}: {config}"
                    );
                }
                None => {
                    assert!(
                        config.is_none_or(|c| !c.contains("copy_on_select")),
                        "{value}"
                    );
                    assert!(report.contains("Not Imported"), "{value}: {report}");
                    if value == "true" {
                        assert!(report.contains("different Ghostty versions"), "{report}");
                    }
                }
            }
        }
    }

    #[test]
    fn cursor_style_values() {
        for (value, want) in [
            ("block", Some("\"block\"")),
            ("bar", Some("\"bar\"")),
            ("underline", Some("\"underline\"")),
            ("block_hollow", None),
            ("beam", None),
        ] {
            let text = format!("cursor-style = {value}\n");
            let import = convert(&[file("/c/config", &text)], &mut |_| Lookup::NotFound);
            let config = import.config_text(&[], crate::Origin::Command);
            let report = import.report.to_string();
            match want {
                Some(want) => {
                    let config = config.unwrap();
                    assert!(
                        config.contains(&format!("[cursor]\nstyle = {want}\n")),
                        "{value}: {config}"
                    );
                }
                None => {
                    assert!(config.is_none_or(|c| !c.contains("style")), "{value}");
                    assert!(report.contains("Not Imported"), "{value}: {report}");
                }
            }
        }
        let import = convert(
            &[file("/c/config", "cursor-style = block_hollow\n")],
            &mut |_| Lookup::NotFound,
        );
        assert!(import.report.to_string().contains("no hollow cursor style"));
    }

    #[test]
    fn theme_values() {
        assert_eq!(theme_value("Nord"), Some(("Nord", "Nord")));
        assert_eq!(
            theme_value("light:Sotty Light, dark:Harbor Night"),
            Some(("Sotty Light", "Harbor Night"))
        );
        assert_eq!(theme_value("dark:A,light:B"), Some(("B", "A")));
        assert_eq!(theme_value("dark:A"), None);
        assert_eq!(theme_value("light=A,dark=B"), None);
    }

    #[test]
    fn colors() {
        let hex = |s: &str| ghostty_color(s).map(|c| c.hex());
        assert_eq!(hex("#1E1E2E"), Ok("#1e1e2e".to_owned()));
        assert_eq!(hex("1e1e2e"), Ok("#1e1e2e".to_owned()));
        assert_eq!(hex(" #abc "), Ok("#aabbcc".to_owned()));
        assert!(hex("black").unwrap_err().contains("names"));
        assert!(hex("cell-foreground").unwrap_err().contains("cell"));
        for bad in ["#11223344", "rgb:ff/00/00", "#12", ""] {
            assert!(hex(bad).is_err(), "{bad}");
        }
    }
}
