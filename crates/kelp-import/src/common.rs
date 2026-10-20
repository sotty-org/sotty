//! Otty 和 Ghostty 共用的转换：字体、行高、终端颜色、调色板，以及主题文件的输出格式。

use crate::color::Color;
use crate::report::{self, Kind, Report, source};
use crate::{FONT_SIZE, Settings, builtin_theme, normalize, toml_out};

/// `cell_height` 允许的范围（kelp-shell.md §9.1）。
const CELL_HEIGHT: std::ops::RangeInclusive<f64> = 0.8..=2.0;

pub const BOTH_THEMES: &str = "applies to both the light and the dark theme";

/// `font-size = N`。
pub fn font_size(settings: &mut Settings, report: &mut Report, src: String, value: &str) {
    match value.parse::<f64>() {
        Ok(v) if FONT_SIZE.contains(&v) => {
            settings.font.push(("size", toml_out::number(v)));
            report.mapped(src, "font.size");
        }
        Ok(v) if v.is_finite() => report.skipped(
            src,
            &format!(
                "outside Kelp's {}–{} range",
                FONT_SIZE.start(),
                FONT_SIZE.end()
            ),
        ),
        _ => report.skipped(src, "not a number"),
    }
}

/// `adjust-cell-height = 15%` → `cell_height = 1.15`。像素写法不导入。
pub fn cell_height(settings: &mut Settings, report: &mut Report, src: String, value: &str) {
    match value.strip_suffix('%').map(str::parse::<f64>) {
        Some(Ok(p)) if p.is_finite() && CELL_HEIGHT.contains(&(1.0 + p / 100.0)) => {
            settings
                .font
                .push(("cell_height", toml_out::number(1.0 + p / 100.0)));
            report.approximate(src, "font.cell_height", "converted to a multiple");
        }
        Some(Ok(_)) => report.skipped(src, "outside Kelp's 0.8–2.0 range"),
        Some(Err(_)) => report.skipped(src, "not a percentage"),
        None => report.skipped(src, "Kelp only takes a multiple, not pixels"),
    }
}

/// `font-family` 的列表：第一个是族名，后面的是回退字体。`split` 把全名拆成族名和字重。
pub fn fonts(
    settings: &mut Settings,
    report: &mut Report,
    families: &[&str],
    split: fn(&str) -> (&str, Option<&str>),
) {
    let Some((first, rest)) = families.split_first() else {
        return;
    };
    let (family, weight) = split(first);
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

/// 主配置里的终端颜色 → `[colors.terminal]`。`color` 是解析结果，Err 里是不导入的原因。
pub fn terminal_color(
    settings: &mut Settings,
    report: &mut Report,
    src: String,
    target: &'static str,
    color: Result<Color, &str>,
) {
    match color {
        Ok(c) => {
            settings.terminal.retain(|(k, _)| *k != target);
            settings.terminal.push((target, toml_out::string(&c.hex())));
            report.push(
                Kind::Mapped,
                src,
                Some(&format!("colors.terminal.{target}")),
                Some(BOTH_THEMES),
            );
        }
        Err(why) => report.skipped(src, why),
    }
}

/// 主配置里的调色板一项 → `[colors.terminal] palette`。
pub fn palette(
    settings: &mut Settings,
    report: &mut Report,
    src: String,
    i: u8,
    color: Result<Color, &str>,
) {
    match color {
        Ok(c) => {
            settings.palette.retain(|(j, _)| *j != i);
            settings.palette.push((i, toml_out::string(&c.hex())));
            settings.palette.sort_by_key(|(j, _)| *j);
            report.push(
                Kind::Mapped,
                src,
                Some(&format!("colors.terminal.palette.{i}")),
                Some(BOTH_THEMES),
            );
        }
        Err(why) => report.skipped(src, why),
    }
}

/// 按背景亮度猜明暗。
pub fn guess_appearance(bg: Color) -> &'static str {
    let luma = u32::from(bg.r) * 299 + u32::from(bg.g) * 587 + u32::from(bg.b) * 114;
    if luma > 128_000 { "light" } else { "dark" }
}

/// 主题的显示名和文件名。和自带主题重名时加上 `suffix`（比如 " Otty"），免得盖住自带主题
/// （themes::find 先找用户目录）。文件名只用来在 themes/ 里找，不能带路径。
pub fn theme_names(name: &str, suffix: &str, fallback_stem: &str) -> (String, String) {
    let mut display = name.to_owned();
    if builtin_theme(&display).is_some() {
        display += suffix;
    }
    let mut stem = normalize(&display);
    if stem.is_empty() || stem.contains(['/', '\\']) || stem.contains("..") || stem.starts_with('.')
    {
        stem = fallback_stem.to_owned();
    }
    (display, stem)
}

/// Kelp 主题文件里的颜色。
pub struct ThemeColors<'a> {
    pub foreground: Color,
    pub background: Color,
    /// `[terminal]` 里其余的（键，颜色），按输出顺序。
    pub extra: &'a [(&'static str, Color)],
    pub palette: &'a [Color; 16],
    /// `[ui]` 里的行，已经是 `key = "#…"`。
    pub ui: &'a [String],
}

/// Kelp 主题文件的全文。`origin` 写进文件头，比如 `Otty (nord.ottytheme)`（已经清理过）。
pub fn theme_text(origin: &str, display: &str, appearance: &str, c: &ThemeColors) -> String {
    let mut text = format!(
        "# Imported from {origin} by `kelp import`.\n\n[meta]\nname = {}\nappearance = \"{appearance}\"\n\n[terminal]\n",
        toml_out::string(display)
    );
    text += &format!("foreground = \"{}\"\n", c.foreground.hex());
    text += &format!("background = \"{}\"\n", c.background.hex());
    for (key, color) in c.extra {
        text += &format!("{key} = \"{}\"\n", color.hex());
    }
    let hex: Vec<String> = c
        .palette
        .iter()
        .map(|c| format!("\"{}\"", c.hex()))
        .collect();
    text += &format!(
        "palette = [{},\n           {}]\n",
        hex[..8].join(", "),
        hex[8..].join(", ")
    );
    if !c.ui.is_empty() {
        text += &format!("\n[ui]\n{}\n", c.ui.join("\n"));
    }
    text
}
