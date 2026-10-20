//! Otty → Kelp（`docs/design/kelp-shell.md` §9.3）。纯函数：文件内容由调用方读好交进来。
//!
//! - 主配置是 Ghostty 风格的 `key = value`（不是合法的 TOML），用 [`crate::lenient`] 解析；
//! - `.ottytheme` 是合法的 TOML，只转用得上的颜色，其余列进报告。

use crate::color::{self, Color};
use crate::report::{self, Kind, Report, source};
use crate::{
    Import, Settings, ThemeChoice, ThemeFile, ThemeRef, builtin_theme, lenient, normalize, toml_out,
};

/// 一个 `.ottytheme` 文件：文件名（不含目录）和内容。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OttyTheme {
    pub file_name: String,
    pub text: String,
}

/// `cell_height` 允许的范围（kelp-shell.md §9.1）。
const CELL_HEIGHT: std::ops::RangeInclusive<f64> = 0.8..=2.0;

/// 字体全名结尾的字重和样式词：`Maple Mono NF CN Medium` → 族名 `Maple Mono NF CN`。
const WEIGHT_WORDS: &[&str] = &[
    "thin",
    "hairline",
    "extralight",
    "ultralight",
    "light",
    "regular",
    "book",
    "medium",
    "semibold",
    "demibold",
    "bold",
    "extrabold",
    "ultrabold",
    "black",
    "heavy",
    "italic",
    "oblique",
];

/// 主配置里颜色键 → `[colors.terminal]` 的键。
const TERMINAL_KEYS: &[(&str, &str)] = &[
    ("foreground", "foreground"),
    ("background", "background"),
    ("cursor", "cursor"),
    ("cursor-color", "cursor"),
    ("cursor-text", "cursor_text"),
    ("selection-background", "selection_background"),
    ("selection-foreground", "selection_foreground"),
];

/// 认识但不导入的键，各给一句原因。
const KNOWN_SKIPPED: &[(&str, &str)] = &[
    ("font-thicken", "Kelp has no font thickening setting"),
    (
        "sidebar-width",
        "Otty's sidebar lists sessions; Kelp's sidebar width only applies to tabs on the side",
    ),
    ("details-panel-width", "Kelp has no details panel"),
    ("open-with-app", "Kelp has no open-with setting"),
    ("keybind", "key bindings are not imported"),
];

/// 转换 Otty 的主配置。`source_label` 写进生成的文件头（调用方给文件名之类，不带控制字符）；
/// `themes` 是 Otty 配置目录下 `themes/` 里的 `.ottytheme` 文件。
pub fn convert(config: &str, source_label: &str, themes: &[OttyTheme]) -> Import {
    let parsed = lenient::parse(config);
    let mut report = Report::default();
    let mut settings = Settings {
        source: format!("Otty ({})", report::clean(source_label, 80)),
        ..Default::default()
    };
    let mut files: Vec<ThemeFile> = Vec::new();
    // 已经转过的主题文件：themes 的下标 → files 的下标。
    let mut converted: Vec<(usize, usize)> = Vec::new();

    for (line, text) in &parsed.bad {
        report.skipped(
            format!("line {line}: {}", report::clean(text, 60)),
            "not a key = value setting",
        );
    }

    // 标量是后写的覆盖先写的；font-family 是列表（后面的是回退字体，空值清空）。
    let last = |key: &str| parsed.lines.iter().rev().find(|l| l.key == key);
    let mut families: Vec<&str> = Vec::new();
    for l in parsed.lines.iter().filter(|l| l.key == "font-family") {
        if l.value.is_empty() {
            families.clear();
        } else {
            families.push(&l.value);
        }
    }

    // 主题：三个键一起看。
    let theme = last("theme");
    let theme_dark = last("theme-dark");
    let auto = last("auto-theme-dark-mode");
    let mut resolve = |name: &str, key: &str, value: &str, report: &mut Report| {
        resolve_theme(name, key, value, themes, &mut files, &mut converted, report)
    };
    let auto_on = auto.map(|l| l.value == "true");
    if let Some(a) = auto {
        match a.value.as_str() {
            "true" | "false" => report.mapped(source(&a.key, &a.value), "theme"),
            _ => report.skipped(source(&a.key, &a.value), "should be true or false"),
        }
    }
    let light = theme.and_then(|l| resolve(&l.value, &l.key, &l.value, &mut report));
    if auto_on == Some(true) {
        let dark = theme_dark.and_then(|l| resolve(&l.value, &l.key, &l.value, &mut report));
        settings.theme = match (light, dark) {
            (Some(light), Some(dark)) => Some(ThemeChoice::System { light, dark }),
            (Some(one), None) | (None, Some(one)) => Some(ThemeChoice::Fixed(one)),
            (None, None) => None,
        };
    } else {
        if let Some(l) = theme_dark {
            report.skipped(
                source(&l.key, &l.value),
                "auto-theme-dark-mode is off, so Otty uses theme in both modes",
            );
        }
        settings.theme = light.map(ThemeChoice::Fixed);
    }

    // 其余的键，按第一次出现的顺序，每个键报一行。
    let mut seen: Vec<&str> = Vec::new();
    for l in &parsed.lines {
        let key = l.key.as_str();
        if matches!(key, "theme" | "theme-dark" | "auto-theme-dark-mode") {
            continue;
        }
        // 能重复的键每一行都报；其他的只看最后一次。
        let repeatable = matches!(key, "font-family" | "open-with-app" | "keybind" | "palette");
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
        match key {
            "font-family" => {}
            "font-size" => match l.value.parse::<f64>() {
                Ok(v) if v.is_finite() && v > 0.0 => {
                    settings.font.push(("size", toml_out::number(v)));
                    report.mapped(src, "font.size");
                }
                _ => report.skipped(src, "not a number"),
            },
            "adjust-cell-height" => match l.value.strip_suffix('%').map(str::parse::<f64>) {
                Some(Ok(p)) if p.is_finite() && CELL_HEIGHT.contains(&(1.0 + p / 100.0)) => {
                    settings
                        .font
                        .push(("cell_height", toml_out::number(1.0 + p / 100.0)));
                    report.approximate(src, "font.cell_height", "converted to a multiple");
                }
                Some(Ok(_)) => report.skipped(src, "outside Kelp's 0.8–2.0 range"),
                Some(Err(_)) => report.skipped(src, "not a percentage"),
                None => report.skipped(src, "Kelp only takes a multiple, not pixels"),
            },
            "palette" => {
                // Ghostty 的写法：palette = N=#rrggbb
                let parsed = l
                    .value
                    .split_once('=')
                    .and_then(|(i, c)| Some((i.trim().parse::<u8>().ok()?, c.trim())));
                match parsed {
                    Some((i, c)) => palette(&mut settings, &mut report, src, i, c),
                    None => report.skipped(src, "should be N=#rrggbb"),
                }
            }
            _ if key.starts_with("palette-") => match key["palette-".len()..].parse::<u8>() {
                Ok(i) => palette(&mut settings, &mut report, src, i, &l.value),
                Err(_) => report.skipped(src, "Kelp's palette has entries 0–255"),
            },
            _ => {
                if let Some((_, target)) = TERMINAL_KEYS.iter().find(|(k, _)| *k == key) {
                    match color::parse(&l.value) {
                        Ok(Some(c)) if c.opaque() => {
                            settings.terminal.retain(|(k, _)| k != target);
                            settings.terminal.push((target, toml_out::string(&c.hex())));
                            report.push(
                                Kind::Mapped,
                                src,
                                Some(&format!("colors.terminal.{target}")),
                                Some("applies to both the light and the dark theme"),
                            );
                        }
                        _ => report.skipped(src, "not an opaque color"),
                    }
                } else if let Some((_, why)) = KNOWN_SKIPPED.iter().find(|(k, _)| *k == key) {
                    report.skipped(src, why);
                } else {
                    report.skipped(src, "no Kelp equivalent");
                }
            }
        }
    }

    // 字体：第一个是族名（去掉字重），后面的是回退字体。
    if let Some((first, rest)) = families.split_first() {
        let (family, weight) = split_weight(first);
        settings
            .font
            .insert(0, ("family", toml_out::string(family)));
        let src = source("font-family", first);
        match weight {
            Some(w) => report.approximate(
                src,
                "font.family",
                &format!(
                    "weight {} is not imported; Kelp has no font weight setting",
                    report::clean(w, 30)
                ),
            ),
            None => report.mapped(src, "font.family"),
        }
        if !rest.is_empty() {
            let list: Vec<String> = rest.iter().map(|f| toml_out::string(f)).collect();
            settings
                .font
                .insert(1, ("fallback", format!("[{}]", list.join(", "))));
            for f in rest {
                report.mapped(source("font-family", f), "font.fallback");
            }
        }
    }

    Import {
        settings: Some(settings),
        themes: files,
        report,
    }
}

/// 只导入一个 `.ottytheme`。
pub fn convert_theme(theme: &OttyTheme) -> Import {
    let mut report = Report::default();
    let themes = match theme_file(theme, &mut report) {
        Some(file) => vec![file],
        None => Vec::new(),
    };
    Import {
        settings: None,
        themes,
        report,
    }
}

fn palette(settings: &mut Settings, report: &mut Report, src: String, i: u8, value: &str) {
    match color::parse(value) {
        Ok(Some(c)) if c.opaque() => {
            settings.palette.retain(|(j, _)| *j != i);
            settings.palette.push((i, toml_out::string(&c.hex())));
            settings.palette.sort_by_key(|(j, _)| *j);
            report.push(
                Kind::Mapped,
                src,
                Some(&format!("colors.terminal.palette.{i}")),
                Some("applies to both the light and the dark theme"),
            );
        }
        _ => report.skipped(src, "not an opaque color"),
    }
}

/// 按名字找主题：先找 Otty 的主题文件（转成 Kelp 主题），再找同名的 Kelp 自带主题。
fn resolve_theme(
    name: &str,
    key: &str,
    value: &str,
    themes: &[OttyTheme],
    files: &mut Vec<ThemeFile>,
    converted: &mut Vec<(usize, usize)>,
    report: &mut Report,
) -> Option<ThemeRef> {
    let src = source(key, value);
    let wanted = normalize(name);
    let found = themes.iter().position(|t| {
        let stem = t
            .file_name
            .strip_suffix(".ottytheme")
            .unwrap_or(&t.file_name);
        normalize(stem) == wanted || meta_name(&t.text).is_some_and(|n| normalize(&n) == wanted)
    });
    if let Some(i) = found {
        if let Some(&(_, f)) = converted.iter().find(|(t, _)| *t == i) {
            report.mapped(src, &format!("theme ({})", files[f].stem));
            return Some(ThemeRef::File(f));
        }
        let mut theme_report = Report::default();
        if let Some(file) = theme_file(&themes[i], &mut theme_report) {
            report.mapped(src, &format!("theme ({})", file.stem));
            report.extend(theme_report);
            files.push(file);
            converted.push((i, files.len() - 1));
            return Some(ThemeRef::File(files.len() - 1));
        }
        report.extend(theme_report);
    }
    if let Some(builtin) = builtin_theme(name) {
        report.approximate(
            src,
            &format!("theme ({builtin})"),
            "uses Kelp's bundled theme of the same name; its colors may differ a little from Otty's",
        );
        return Some(ThemeRef::Builtin(builtin));
    }
    report.skipped(src, "no Otty theme file or Kelp theme with this name");
    None
}

/// `.ottytheme` 的 `[meta] name`，读不出来时 None。
fn meta_name(text: &str) -> Option<String> {
    let t: toml::Table = text.parse().ok()?;
    Some(t.get("meta")?.get("name")?.as_str()?.to_owned())
}

/// 去掉全名结尾的字重和样式词。全部都是这类词时原样返回。
fn split_weight(full: &str) -> (&str, Option<&str>) {
    let mut end = full.trim_end().len();
    let base = &full[..end];
    loop {
        let head = full[..end].trim_end();
        let Some((rest, word)) = head.rsplit_once(' ') else {
            break;
        };
        let w = word.to_ascii_lowercase().replace('-', "");
        if !WEIGHT_WORDS.contains(&w.as_str()) || rest.trim().is_empty() {
            break;
        }
        end = rest.trim_end().len();
    }
    if end == base.len() {
        (base, None)
    } else {
        (&full[..end], Some(base[end..].trim()))
    }
}

/// 主题 `[ui]` 的一项从 `.ottytheme` 的哪里取。
struct UiItem {
    target: &'static str,
    /// （节，键），按顺序取第一个能用的。
    sources: &'static [(&'static str, &'static str)],
    /// 不能半透明：叠在终端背景上算出不透明色。
    blend: bool,
}

const UI_ITEMS: [UiItem; 6] = [
    UiItem {
        target: "chrome_background",
        sources: &[
            ("tab-bar", "background"),
            ("titlebar", "background"),
            ("sidebar", "background"),
        ],
        blend: true,
    },
    UiItem {
        target: "tab_active_background",
        sources: &[
            ("tab.active", "background"),
            ("tab-bar.tab.active", "background"),
        ],
        blend: false,
    },
    UiItem {
        target: "tab_hover_background",
        sources: &[
            ("tab.hover", "background"),
            ("tab-bar.tab.hover", "background"),
        ],
        blend: false,
    },
    UiItem {
        target: "text",
        sources: &[("tab.active", "foreground"), ("titlebar", "foreground")],
        blend: true,
    },
    UiItem {
        target: "text_dim",
        sources: &[("tab", "foreground")],
        blend: true,
    },
    UiItem {
        target: "border",
        sources: &[("divider", "color")],
        blend: true,
    },
];

/// 读 `.ottytheme` 的表，记下用过的键（剩下的进报告）。节名是点分路径：`[tab.active]` 在
/// TOML 里是 `tab` 表里的 `active` 表。
struct Reader<'a> {
    table: &'a toml::Table,
    used: Vec<(String, String)>,
}

impl<'a> Reader<'a> {
    fn section(&self, path: &str) -> Option<&'a toml::Table> {
        let mut t = self.table;
        for part in path.split('.') {
            t = t.get(part)?.as_table()?;
        }
        Some(t)
    }

    fn has(&self, sec: &str, key: &str) -> bool {
        self.section(sec).is_some_and(|t| t.contains_key(key))
    }

    /// 键不在时 None；在的话记为用过，返回解析结果（`Ok(None)` 是 none 或 transparent）。
    fn color(&mut self, sec: &str, key: &str) -> Option<Result<Option<Color>, ()>> {
        let v = self.section(sec)?.get(key)?;
        self.used.push((sec.to_owned(), key.to_owned()));
        Some(v.as_str().ok_or(()).and_then(color::parse))
    }

    fn string(&mut self, sec: &str, key: &str) -> Option<&'a str> {
        let v = self.section(sec)?.get(key)?.as_str()?;
        self.used.push((sec.to_owned(), key.to_owned()));
        Some(v)
    }
}

/// `.ottytheme` → Kelp 主题文件。缺 `[terminal]` 的前景、背景或 16 色时转不成（Kelp 主题的
/// 必填项），返回 None 并报告原因。
fn theme_file(theme: &OttyTheme, report: &mut Report) -> Option<ThemeFile> {
    let label = report::clean(&theme.file_name, 60);
    let table: toml::Table = match theme.text.parse() {
        Ok(t) => t,
        Err(_) => {
            report.skipped(label, "not valid TOML");
            return None;
        }
    };
    let mut r = Reader {
        table: &table,
        used: Vec::new(),
    };
    let opaque = |c: Option<Result<Option<Color>, ()>>| c?.ok()?.filter(Color::opaque);
    let fg = opaque(r.color("terminal", "foreground"));
    let bg = opaque(r.color("terminal", "background"));
    let palette: Option<Vec<Color>> = r
        .section("terminal")
        .and_then(|t| t.get("palette"))
        .and_then(toml::Value::as_array)
        .and_then(|a| {
            a.iter()
                .map(|v| {
                    color::parse(v.as_str()?)
                        .ok()
                        .flatten()
                        .filter(Color::opaque)
                })
                .collect::<Option<Vec<_>>>()
        })
        .filter(|p| p.len() == 16);
    let (Some(fg), Some(bg), Some(palette)) = (fg, bg, palette) else {
        report.skipped(
            label,
            "needs [terminal] foreground, background and a 16-color palette",
        );
        return None;
    };
    r.used.push(("terminal".to_owned(), "palette".to_owned()));

    let stem_name = theme
        .file_name
        .strip_suffix(".ottytheme")
        .unwrap_or(&theme.file_name);
    let mut display = r.string("meta", "name").unwrap_or(stem_name).to_owned();
    let appearance = match r.string("meta", "mode") {
        Some(mode @ ("dark" | "light")) => mode,
        _ => {
            // 没写明暗：按背景亮度猜。
            let luma = u32::from(bg.r) * 299 + u32::from(bg.g) * 587 + u32::from(bg.b) * 114;
            let guess = if luma > 128_000 { "light" } else { "dark" };
            report.approximate(
                format!("{label}: [meta] mode"),
                "theme meta.appearance",
                &format!("missing or unknown; guessed {guess} from the background"),
            );
            guess
        }
    };
    // 和自带主题重名时换个名字，免得盖住自带主题（themes::find 先找用户目录）。
    if builtin_theme(&display).is_some() {
        display += " Otty";
    }
    let mut stem = normalize(&display);
    // 名字只用来在 themes/ 里找，不能带路径。
    if stem.is_empty() || stem.contains(['/', '\\']) || stem.contains("..") || stem.starts_with('.')
    {
        stem = "imported-otty-theme".to_owned();
    }

    let mut text = format!(
        "# Imported from Otty ({label}) by `kelp import`.\n\n[meta]\nname = {}\nappearance = \"{appearance}\"\n\n[terminal]\n",
        toml_out::string(&display)
    );
    text += &format!("foreground = \"{}\"\n", fg.hex());
    text += &format!("background = \"{}\"\n", bg.hex());
    let mut term_mapped = vec!["foreground", "background", "palette"];
    for (key, target) in [
        ("cursor", "cursor"),
        ("cursor-text", "cursor_text"),
        ("selection-background", "selection_background"),
        ("selection-foreground", "selection_foreground"),
    ] {
        match r.color("terminal", key) {
            None => {}
            Some(Ok(Some(c))) if c.opaque() => {
                text += &format!("{target} = \"{}\"\n", c.hex());
                term_mapped.push(key);
            }
            Some(_) => report.skipped(format!("{label}: [terminal] {key}"), "not an opaque color"),
        }
    }
    let hex: Vec<String> = palette.iter().map(|c| format!("\"{}\"", c.hex())).collect();
    text += &format!(
        "palette = [{},\n           {}]\n",
        hex[..8].join(", "),
        hex[8..].join(", ")
    );
    report.mapped(
        format!("{label}: [terminal] {}", term_mapped.join(", ")),
        "theme [terminal]",
    );

    // [ui]：每项按顺序取第一个能用的来源。
    let mut ui: Vec<String> = Vec::new();
    for UiItem {
        target,
        sources,
        blend,
    } in UI_ITEMS
    {
        for &(sec, key) in sources {
            if !r.has(sec, key) {
                continue;
            }
            let src = format!("{label}: [{sec}] {key}");
            let to = format!("theme ui.{target}");
            match r.color(sec, key) {
                Some(Ok(Some(c))) if c.opaque() || !blend => {
                    ui.push(format!("{target} = \"{}\"", c.hex()));
                    report.mapped(src, &to);
                }
                Some(Ok(Some(c))) => {
                    ui.push(format!("{target} = \"{}\"", c.over(bg).hex()));
                    report.approximate(
                        src,
                        &to,
                        "translucent; blended over the terminal background because Kelp's window is opaque",
                    );
                }
                Some(Ok(None)) => {
                    report.skipped(src, "none or transparent; Kelp derives this color");
                    continue;
                }
                _ => {
                    report.skipped(src, "not a color Kelp can use");
                    continue;
                }
            }
            break;
        }
    }
    if !ui.is_empty() {
        text += &format!("\n[ui]\n{}\n", ui.join("\n"));
    }

    // 没用上的，每节合成一行。
    let mut leftovers: Vec<(String, Vec<String>)> = Vec::new();
    collect_leftovers(&table, "", &r.used, &mut leftovers);
    for (sec, keys) in leftovers {
        report.skipped(
            format!(
                "{label}: [{}] {}",
                report::clean(&sec, 40),
                report::clean(&keys.join(", "), 80)
            ),
            "no Kelp equivalent",
        );
    }

    Some(ThemeFile { stem, text })
}

/// 表里没用上的键，按节（点分路径）分组。
fn collect_leftovers(
    table: &toml::Table,
    prefix: &str,
    used: &[(String, String)],
    out: &mut Vec<(String, Vec<String>)>,
) {
    let mut here: Vec<String> = Vec::new();
    for (k, v) in table {
        let path = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        match v.as_table() {
            Some(t) => collect_leftovers(t, &path, used, out),
            None if used.iter().any(|(s, key)| s == prefix && key == k) => {}
            None => here.push(k.clone()),
        }
    }
    if !here.is_empty() {
        let name = if prefix.is_empty() {
            "top level"
        } else {
            prefix
        };
        out.push((name.to_owned(), here));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_are_split_off() {
        assert_eq!(
            split_weight("Maple Mono NF CN Medium"),
            ("Maple Mono NF CN", Some("Medium"))
        );
        assert_eq!(
            split_weight("Foo Mono Semi-Bold Italic"),
            ("Foo Mono", Some("Semi-Bold Italic"))
        );
        assert_eq!(split_weight("JetBrains Mono"), ("JetBrains Mono", None));
        assert_eq!(split_weight("Bold"), ("Bold", None));
        assert_eq!(split_weight("Black Medium"), ("Black", Some("Medium")));
    }
}
