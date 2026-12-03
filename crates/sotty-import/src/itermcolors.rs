//! `.itermcolors` → Sotty 主题（`docs/design/sotty-shell.md` §9.3）。只导入主题。
//!
//! 每个颜色是一个 dict：`Red Component`、`Green Component`、`Blue Component`（0–1）、
//! `Alpha Component`，以及 `Color Space`（`sRGB`、`P3`、`Calibrated`）。P3 和 Calibrated 换算成
//! sRGB；超出 sRGB 的颜色按通道截断，算"近似"。没写 `Color Space` 或者写法不认识时，和 iTerm2
//! 一样当作 Calibrated（`docs/design/sotty-shell.md` §9.3）。
//!
//! 文件里有 `… (Light)`、`… (Dark)` 两套颜色（iTerm2 的"浅色、深色模式分开设置"）且两套不同时，
//! 导入成两个主题。

use std::collections::HashMap;

use crate::color::Color;
use crate::common::{self, ThemeColors};
use crate::plist::{self, Value};
use crate::report::{self, Report};
use crate::{Import, ThemeFile};

/// Display P3 → sRGB，作用在线性值上。由 macOS 27.0.1 的
/// `/System/Library/ColorSync/Profiles/Display P3.icc` 和 `sRGB Profile.icc` 的 rXYZ、gXYZ、bXYZ
/// 标签算出（`inv(sRGB) × P3`，两者都已适配到 D50）。和 `NSColor.usingColorSpace(.sRGB)` 的实测
/// 结果相差不到 2e-4；和 iTerm2-Color-Schemes `tools/gen.py`（MIT）里的矩阵相差不到 3e-4。
const P3_TO_SRGB: [[f64; 3]; 3] = [
    [1.224_853, -0.225_093, 0.000_014],
    [-0.042_029, 1.042_153, 0.000_033],
    [-0.019_631, -0.078_632, 1.097_989],
];

/// Generic RGB（`NSCalibratedRGBColorSpace`）→ sRGB，作用在线性值上。由同一目录下
/// `Generic RGB Profile.icc` 和 `sRGB Profile.icc` 的 rXYZ、gXYZ、bXYZ 算出，实测误差同上。
const GENERIC_TO_SRGB: [[f64; 3]; 3] = [
    [1.025_250, -0.026_561, 0.001_303],
    [0.019_409, 0.948_043, 0.032_592],
    [-0.001_762, -0.001_436, 1.003_215],
];

/// `Generic RGB Profile.icc` 的 rTRC：`curv`，γ = 1.80078125（u8Fixed8 的 0x01CD）。
const GENERIC_GAMMA: f64 = 1.800_781_25;

/// 换算后的线性值超出 [0, 1] 这么多才算超出 sRGB（矩阵来自 16 位定点数，白色会差一点点）。
const GAMUT_SLACK: f64 = 1e-3;

/// iTerm2 的键 → Sotty 主题 `[terminal]` 的键（前景、背景、16 色另外处理）。
const EXTRA_KEYS: &[(&str, &str)] = &[
    ("Cursor Color", "cursor"),
    ("Cursor Text Color", "cursor_text"),
    ("Selection Color", "selection_background"),
    ("Selected Text Color", "selection_foreground"),
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Space {
    Srgb,
    P3,
    Calibrated,
    /// 没写 `Color Space`，按 Calibrated 读。
    Missing,
    /// 不认识的写法，按 Calibrated 读。
    Unknown,
}

/// 一个颜色读出来的结果。
struct Read {
    color: Color,
    space: Space,
    /// 超出 sRGB，截断过。
    clipped: bool,
    /// 半透明，透明度丢了。
    translucent: bool,
}

/// 转换一个 `.itermcolors` 文件。`file_name` 用来起主题名和写报告。
pub fn convert(file_name: &str, text: &str) -> Import {
    let mut report = Report::default();
    let label = report::clean(file_name, 60);
    let mut import = Import {
        settings: None,
        themes: Vec::new(),
        report: Report::default(),
    };
    let root = match plist::parse(text) {
        Ok(v @ Value::Dict(_)) => v,
        Ok(_) => {
            report.skipped(label, "the plist is not a dictionary");
            import.report = report;
            return import;
        }
        Err(e) => {
            report.skipped(label, &format!("not a valid XML plist: {e}"));
            import.report = report;
            return import;
        }
    };
    let name = file_name.strip_suffix(".itermcolors").unwrap_or(file_name);

    // 两套颜色都在而且不同：导入成两个主题。
    let variants = ["Light", "Dark"];
    let has_both = variants
        .iter()
        .all(|v| root.get(&format!("Background Color ({v})")).is_some());
    let differ = has_both && {
        let Value::Dict(entries) = &root else {
            unreachable!()
        };
        // 先建表再查：Value::get 是顺序找，逐项去找对应的 (Dark) 是 O(n²)。重复的键和 get 一样
        // 取第一个。
        let mut by_key: HashMap<&str, &Value> = HashMap::with_capacity(entries.len());
        for (k, v) in entries {
            by_key.entry(k.as_str()).or_insert(v);
        }
        by_key.iter().any(|(k, v)| {
            k.strip_suffix(" (Light)").is_some_and(|base| {
                by_key
                    .get(format!("{base} (Dark)").as_str())
                    .is_some_and(|d| d != v)
            })
        })
    };
    if differ {
        for v in variants {
            let suffix = format!(" ({v})");
            if let Some(t) = theme(&root, &format!("{name} {v}"), &label, &suffix, &mut report) {
                import.themes.push(t);
            }
        }
    } else if let Some(t) = theme(&root, name, &label, "", &mut report) {
        import.themes.push(t);
    }

    // 没用上的键，合成一行。
    let Value::Dict(entries) = &root else {
        unreachable!()
    };
    let used = |k: &str| {
        let base = k
            .strip_suffix(" (Light)")
            .or_else(|| k.strip_suffix(" (Dark)"))
            .unwrap_or(k);
        base == "Background Color"
            || base == "Foreground Color"
            || ansi_index(base).is_some()
            || EXTRA_KEYS.iter().any(|(key, _)| *key == base)
    };
    let mut unused: Vec<&str> = Vec::new();
    for (k, _) in entries {
        let base = k
            .strip_suffix(" (Light)")
            .or_else(|| k.strip_suffix(" (Dark)"))
            .unwrap_or(k);
        if !used(k) && !unused.contains(&base) {
            unused.push(base);
        }
    }
    if !unused.is_empty() {
        report.skipped(
            format!("{label}: {}", report::clean(&unused.join(", "), 160)),
            "no Sotty equivalent",
        );
    }
    if has_both && !differ {
        report.mapped(
            format!("{label}: (Light) and (Dark) colors"),
            "one theme (the two sets are the same)",
        );
    }
    import.report = report;
    import
}

/// `Ansi N Color` 的 N。
fn ansi_index(key: &str) -> Option<usize> {
    let n: usize = key
        .strip_prefix("Ansi ")?
        .strip_suffix(" Color")?
        .parse()
        .ok()?;
    (n < 16).then_some(n)
}

/// 用 `suffix`（`""`、`" (Light)"`、`" (Dark)"`）那一套颜色生成主题，缺的退到不带后缀的键。
fn theme(
    root: &Value,
    name: &str,
    label: &str,
    suffix: &str,
    report: &mut Report,
) -> Option<ThemeFile> {
    let shown = if suffix.is_empty() {
        label.to_owned()
    } else {
        format!("{label}{suffix}")
    };
    let mut bad: Vec<String> = Vec::new();
    let mut clipped: Vec<String> = Vec::new();
    let mut translucent: Vec<String> = Vec::new();
    let mut spaces: Vec<Space> = Vec::new();
    let mut get = |key: &str| -> Option<Color> {
        let value = root
            .get(&format!("{key}{suffix}"))
            .or_else(|| root.get(key))?;
        match read_color(value) {
            Some(r) => {
                if !spaces.contains(&r.space) {
                    spaces.push(r.space);
                }
                if r.clipped {
                    clipped.push(key.to_owned());
                }
                if r.translucent {
                    translucent.push(key.to_owned());
                }
                Some(r.color)
            }
            None => {
                bad.push(key.to_owned());
                None
            }
        }
    };
    let bg = get("Background Color");
    let fg = get("Foreground Color");
    let palette: Vec<Option<Color>> = (0..16).map(|i| get(&format!("Ansi {i} Color"))).collect();
    let mut extra: Vec<(&'static str, Color)> = Vec::new();
    for &(key, target) in EXTRA_KEYS {
        if let Some(c) = get(key) {
            extra.push((target, c));
        }
    }
    let palette: Option<[Color; 16]> = palette
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .and_then(|p| p.try_into().ok());
    if !bad.is_empty() {
        report.skipped(
            format!("{shown}: {}", report::clean(&bad.join(", "), 100)),
            "not a color: needs Red, Green and Blue Component from 0 to 1",
        );
    }
    let (Some(fg), Some(bg), Some(palette)) = (fg, bg, palette) else {
        report.skipped(
            shown,
            "needs Background Color, Foreground Color and Ansi 0–15 Color",
        );
        return None;
    };

    let mut mapped = vec!["Background Color", "Foreground Color", "Ansi 0–15 Color"];
    mapped.extend(
        EXTRA_KEYS
            .iter()
            .filter(|(_, t)| extra.iter().any(|(e, _)| e == t))
            .map(|(k, _)| *k),
    );
    report.mapped(
        format!("{shown}: {}", mapped.join(", ")),
        "theme [terminal]",
    );
    for space in spaces {
        let note = match space {
            Space::Srgb => continue,
            Space::P3 => {
                report.mapped(format!("{shown}: Display P3 colors"), "converted to sRGB");
                continue;
            }
            Space::Calibrated => {
                report.mapped(
                    format!("{shown}: Calibrated (Generic RGB) colors"),
                    "converted to sRGB",
                );
                continue;
            }
            Space::Missing => {
                report.mapped(
                    format!("{shown}: colors without a Color Space"),
                    "read as Calibrated like iTerm2, converted to sRGB",
                );
                continue;
            }
            Space::Unknown => "unknown Color Space; read as Calibrated like iTerm2",
        };
        report.approximate(format!("{shown}: colors"), "theme [terminal]", note);
    }
    if !clipped.is_empty() {
        report.approximate(
            format!("{shown}: {}", report::clean(&clipped.join(", "), 100)),
            "theme [terminal]",
            "outside sRGB; clipped to the nearest color Sotty can show",
        );
    }
    if !translucent.is_empty() {
        report.approximate(
            format!("{shown}: {}", report::clean(&translucent.join(", "), 100)),
            "theme [terminal]",
            "translucent; Sotty's colors are opaque, so the transparency is dropped",
        );
    }
    let appearance = common::guess_appearance(bg);
    report.approximate(
        format!("{shown}: light or dark"),
        "theme meta.appearance",
        &format!(".itermcolors files do not say; guessed {appearance} from the background"),
    );

    let (display, stem) = common::theme_names(name, " iTerm2", "imported-itermcolors-theme");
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
        source: format!("{label}{suffix}"),
        body,
    })
}

/// 一个颜色 dict → sRGB 的颜色。分量缺了或者不在 0–1 里时 None。
fn read_color(v: &Value) -> Option<Read> {
    let comp = |k: &str| {
        v.get(&format!("{k} Component"))?
            .as_f64()
            .filter(|c| (0.0..=1.0).contains(c))
    };
    let rgb = [comp("Red")?, comp("Green")?, comp("Blue")?];
    let alpha = v
        .get("Alpha Component")
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    let space = match v.get("Color Space").map(|s| s.as_str()) {
        None => Space::Missing,
        Some(Some("sRGB")) => Space::Srgb,
        Some(Some("P3")) => Space::P3,
        Some(Some("Calibrated")) => Space::Calibrated,
        Some(_) => Space::Unknown,
    };
    let (srgb, clipped) = to_srgb(rgb, space);
    let byte = |c: f64| (c * 255.0).round() as u8;
    Some(Read {
        color: Color {
            r: byte(srgb[0]),
            g: byte(srgb[1]),
            b: byte(srgb[2]),
            a: 255,
        },
        space,
        clipped,
        translucent: alpha < 1.0,
    })
}

/// 换算到 sRGB（编码后的值，0–1）。返回值和是否截断过。
fn to_srgb(rgb: [f64; 3], space: Space) -> ([f64; 3], bool) {
    let generic = matches!(space, Space::Calibrated | Space::Missing | Space::Unknown);
    let matrix = match space {
        Space::Srgb => return (rgb, false),
        Space::P3 => &P3_TO_SRGB,
        Space::Calibrated | Space::Missing | Space::Unknown => &GENERIC_TO_SRGB,
    };
    let lin = rgb.map(|c| {
        if generic {
            c.powf(GENERIC_GAMMA)
        } else {
            srgb_decode(c)
        }
    });
    let mut clipped = false;
    let out = matrix.map(|row| {
        let v = row[0] * lin[0] + row[1] * lin[1] + row[2] * lin[2];
        if !(-GAMUT_SLACK..=1.0 + GAMUT_SLACK).contains(&v) {
            clipped = true;
        }
        srgb_encode(v.clamp(0.0, 1.0))
    });
    (out, clipped)
}

/// sRGB 的传递函数（IEC 61966-2-1）。Display P3 用的是同一条曲线。
fn srgb_decode(c: f64) -> f64 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb_encode(c: f64) -> f64 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(rgb: [f64; 3], space: Space) -> (String, bool) {
        let (c, clipped) = to_srgb(rgb, space);
        let b = c.map(|v| (v * 255.0).round() as u8);
        (format!("#{:02x}{:02x}{:02x}", b[0], b[1], b[2]), clipped)
    }

    /// 期望值是 macOS 27.0.1 上 `NSColor(displayP3Red:…)`、`NSColor(calibratedRed:…)` 再
    /// `.usingColorSpace(.sRGB)` 的实测结果，换成 8 位。
    #[test]
    fn conversions_match_appkit() {
        for (rgb, space, want, want_clipped) in [
            // 0.103986 0.405943 0.616995
            ([0.2, 0.4, 0.6], Space::P3, "#1b689d", false),
            // 0.128505 0.133463 0.175919
            ([0.1294, 0.1333, 0.1725], Space::P3, "#21222d", false),
            // 0.976833 0.229843 0.000000（蓝色超出 sRGB）
            ([0.9, 0.3, 0.1], Space::P3, "#f93b00", true),
            // 0.572307
            ([0.5, 0.5, 0.5], Space::Calibrated, "#929292", false),
            // 0.252791 0.480295 0.664904
            ([0.2, 0.4, 0.6], Space::Calibrated, "#407aaa", false),
            // 0.928558 0.388744 0.124622
            ([0.9, 0.3, 0.1], Space::Calibrated, "#ed6320", false),
            // 1.000000 0.149100 0.000000（Generic RGB 的纯红超出 sRGB）
            ([1.0, 0.0, 0.0], Space::Calibrated, "#ff2600", true),
            ([1.0, 1.0, 1.0], Space::P3, "#ffffff", false),
            ([1.0, 1.0, 1.0], Space::Calibrated, "#ffffff", false),
            ([0.0, 0.0, 0.0], Space::Calibrated, "#000000", false),
            // 没写、写法不认识：和 Calibrated 一样。
            ([0.5, 0.5, 0.5], Space::Missing, "#929292", false),
            ([0.9, 0.3, 0.1], Space::Unknown, "#ed6320", false),
            ([0.5, 0.5, 0.5], Space::Srgb, "#808080", false),
        ] {
            assert_eq!(
                hex(rgb, space),
                (want.to_owned(), want_clipped),
                "{rgb:?} {space:?}"
            );
        }
    }
}
