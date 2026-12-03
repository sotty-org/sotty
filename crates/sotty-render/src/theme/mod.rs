//! 主题：渲染端用到的所有颜色收在这里，切主题（包括浅色模式）不用改代码。
//!
//! - 终端部分（默认前景、背景、光标、选区、16 个 ANSI 色，以及可选的 16–255 号色）通过
//!   [`Theme::palette`] 交给内核（`TerminalCore::set_palette`）：OSC 4/10/11/12 的查询要由内核应答，
//!   所以调色板数据归内核，怎么解析成颜色归渲染端（§5.3）。
//! - UI 部分（tab 栏、状态条、agent 状态色）由 app 画 UiList 时取用。
//! - 主题文件是 TOML，见 [`Theme::from_toml`] 和 `file.rs`。自带主题也是同样的 TOML，放在
//!   crate 根目录的 `themes/`，用同一个解析器加载，列表见 [`builtin_themes`]。

mod file;

use std::collections::BTreeMap;
use std::sync::OnceLock;

pub use sotty_core::Appearance;
use sotty_core::{Palette, Rgb};

use crate::ui::Rgba;

pub use file::{TerminalOverrides, ThemeError, ThemeOverrides, ThemeProblem};

/// 网格的颜色
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalColors {
    pub fg: Rgb,
    pub bg: Rgb,
    /// None：光标用前景色
    pub cursor: Option<Rgb>,
    /// None：block 光标下的文字用背景色
    pub cursor_text: Option<Rgb>,
    /// None：选区反显
    pub selection_bg: Option<Rgb>,
    pub selection_fg: Option<Rgb>,
    /// ANSI 0–15
    pub ansi: [Rgb; 16],
    /// 主题改过的 16–255 号色；其余用 xterm 的色立方和灰阶
    pub indexed: BTreeMap<u8, Rgb>,
    /// 从普通文字里认出来的网址和路径的颜色（`link_foreground`），没写时用 4 号色。只用在默认前景色的
    /// 格子上。不交给内核：OSC 4、10、11 改不到它
    pub link: Rgb,
}

/// UI 图层的颜色。括号里是主题文件 `[ui]` 的键（docs/research/theming.md §10.2），
/// 没写的和字段同名（`text`、`text_dim`、`accent`、`status_*`、`overlay_border`、`overlay_text`）。
/// 查找高亮的两个颜色由渲染器画网格时取，app 不用转交
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiColors {
    /// tab 栏、侧栏、标题栏区域（`chrome_background`）
    pub tab_bar_bg: Rgba,
    /// 窗口失焦时的 chrome（`chrome_background_inactive`）
    pub chrome_inactive_bg: Rgba,
    /// `tab_active_background`
    pub tab_active_bg: Rgba,
    /// `tab_hover_background`
    pub tab_hover_bg: Rgba,
    /// 关闭按钮悬停。v1 只推导（tab_active 往 text 混 10%），不写进给用户的 schema；
    /// 自带主题用 `close_hover_background` 保持原来的颜色
    pub close_hover_bg: Rgba,
    /// 分隔线、侧栏边线（`border`）
    pub separator: Rgba,
    pub text: Rgba,
    pub text_dim: Rgba,
    /// 焦点、未读圆点
    pub accent: Rgba,
    /// agent 状态：等待中（权限、输入、登录）
    pub status_blocked: Rgba,
    /// agent 状态：完成未读
    pub status_done: Rgba,
    /// agent 状态：出错
    pub status_error: Rgba,
    /// 浮在内容上的状态条（`overlay_background`）
    pub overlay_bg: Rgba,
    pub overlay_border: Rgba,
    pub overlay_text: Rgba,
    /// 查找的匹配：叠在格子背景上、字形下面的半透明底色（`find_match_background`）
    pub find_match: Rgba,
    /// 查找的当前项：底色，外面再加一圈同色不透明的边框（`find_current_background`）
    pub find_current: Rgba,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub name: String,
    pub appearance: Appearance,
    pub terminal: TerminalColors,
    pub ui: UiColors,
}

impl Default for Theme {
    fn default() -> Theme {
        Theme::dark()
    }
}

/// WCAG 2.0 相对亮度
pub(crate) fn luminance(c: Rgb) -> f64 {
    let f = |v: u8| {
        let v = v as f64 / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
}

/// WCAG 2.0 对比度（1–21）
pub(crate) fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

const SOTTY_DARK: &str = include_str!("../../themes/sotty-dark.toml");
const SOTTY_LIGHT: &str = include_str!("../../themes/sotty-light.toml");

/// 自带主题：(名字, TOML 源文件)。按名字找主题（用户的 themes/ 目录优先）归 app。
/// 除了 Sotty 自己的两套，都取自上游项目，来源、版本和许可写在各自的文件头里，许可全文在
/// `themes/LICENSE-*`，并在 `scripts/third-party-licenses.sh` 里登记。
pub fn builtin_themes() -> &'static [(&'static str, &'static str)] {
    &[
        ("Sotty Dark", SOTTY_DARK),
        ("Sotty Light", SOTTY_LIGHT),
        (
            "Catppuccin Latte",
            include_str!("../../themes/catppuccin-latte.toml"),
        ),
        (
            "Catppuccin Frappé",
            include_str!("../../themes/catppuccin-frappe.toml"),
        ),
        (
            "Catppuccin Macchiato",
            include_str!("../../themes/catppuccin-macchiato.toml"),
        ),
        (
            "Catppuccin Mocha",
            include_str!("../../themes/catppuccin-mocha.toml"),
        ),
        ("Dracula", include_str!("../../themes/dracula.toml")),
        (
            "Everforest Dark",
            include_str!("../../themes/everforest-dark.toml"),
        ),
        (
            "Everforest Light",
            include_str!("../../themes/everforest-light.toml"),
        ),
        (
            "Gruvbox Dark",
            include_str!("../../themes/gruvbox-dark.toml"),
        ),
        (
            "Gruvbox Light",
            include_str!("../../themes/gruvbox-light.toml"),
        ),
        (
            "Kanagawa Wave",
            include_str!("../../themes/kanagawa-wave.toml"),
        ),
        ("Nord", include_str!("../../themes/nord.toml")),
        ("One Dark", include_str!("../../themes/one-dark.toml")),
        ("Rosé Pine", include_str!("../../themes/rose-pine.toml")),
        (
            "Rosé Pine Moon",
            include_str!("../../themes/rose-pine-moon.toml"),
        ),
        (
            "Rosé Pine Dawn",
            include_str!("../../themes/rose-pine-dawn.toml"),
        ),
        (
            "Solarized Dark",
            include_str!("../../themes/solarized-dark.toml"),
        ),
        (
            "Solarized Light",
            include_str!("../../themes/solarized-light.toml"),
        ),
    ]
}

/// sRGB 分量 → 线性亮度的查表。网格每格都可能要算对比度，不能每次 powf
pub(crate) fn linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let v = i as f32 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        })
    })
}

pub(crate) fn luminance_lut(lut: &[f32; 256], c: Rgb) -> f32 {
    0.2126 * lut[c.r as usize] + 0.7152 * lut[c.g as usize] + 0.0722 * lut[c.b as usize]
}

fn luminance_f32(c: Rgb) -> f32 {
    luminance_lut(linear_lut(), c)
}

/// minimum_contrast：`fg` 对 `bg` 的对比度不够 `min` 时调亮度。先往离背景更远的方向（前景比背景亮就往白，
/// 否则往黑），取刚好达标的最小调整；那个方向到头都不够，再试另一边；都不够就取对比度更高的那一端
pub(crate) fn readable(fg: Rgb, bg: Rgb, min: f32) -> Rgb {
    let lb = luminance_f32(bg);
    let ratio = |c: Rgb| {
        let l = luminance_f32(c);
        (l.max(lb) + 0.05) / (l.min(lb) + 0.05)
    };
    if ratio(fg) >= min {
        return fg;
    }
    let mix = |t: Rgb, k: f32| {
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * k).round() as u8;
        Rgb::new(m(fg.r, t.r), m(fg.g, t.g), m(fg.b, t.b))
    };
    let toward = |t: Rgb| {
        if ratio(t) < min {
            return None;
        }
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..12 {
            let mid = (lo + hi) / 2.0;
            if ratio(mix(t, mid)) >= min {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Some(mix(t, hi))
    };
    let (white, black) = (Rgb::new(255, 255, 255), Rgb::new(0, 0, 0));
    let (first, second) = if luminance_f32(fg) >= lb {
        (white, black)
    } else {
        (black, white)
    };
    toward(first)
        .or_else(|| toward(second))
        .unwrap_or(if ratio(white) >= ratio(black) {
            white
        } else {
            black
        })
}

/// `ContrastRamp` 每个方向的采样步数
const RAMP_STEPS: usize = 128;

/// minimum_contrast 的查表版本：一个前景色往白、往黑混合时的颜色和亮度，各采样 `RAMP_STEPS` 步。
/// 对固定的前景色，调整结果只取决于背景的亮度；混合时亮度单调变化，所以"达标"的采样点在表里是
/// 一段后缀，可以二分。比 [`readable`] 每次十几轮"混合 + 算亮度"便宜得多（每格背景都不同、
/// 全部不达标时，48000 格从约 4.2 ms 降下来，见设计文档 §5.3）。结果按步长向上取整，比最小调整
/// 略多一点（每个通道最多差 2 级），但一定达标。规则和 `readable` 一样
pub(crate) struct ContrastRamp {
    pub fg: Rgb,
    lf: f32,
    /// [往白, 往黑]：第 k 项是混合 k / RAMP_STEPS 后的 (亮度, 颜色)
    toward: [Box<[(f32, Rgb)]>; 2],
}

impl ContrastRamp {
    pub fn new(fg: Rgb) -> ContrastRamp {
        let ramp = |t: Rgb| -> Box<[(f32, Rgb)]> {
            (0..=RAMP_STEPS)
                .map(|k| {
                    let w = k as f32 / RAMP_STEPS as f32;
                    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * w).round() as u8;
                    let c = Rgb::new(m(fg.r, t.r), m(fg.g, t.g), m(fg.b, t.b));
                    (luminance_f32(c), c)
                })
                .collect()
        };
        ContrastRamp {
            fg,
            lf: luminance_f32(fg),
            toward: [ramp(Rgb::new(255, 255, 255)), ramp(Rgb::new(0, 0, 0))],
        }
    }

    /// 背景亮度是 `lb` 时，对比度至少 `min` 的前景色
    pub fn readable(&self, lb: f32, min: f32) -> Rgb {
        let ok = |l: f32| l.max(lb) + 0.05 >= min * (l.min(lb) + 0.05);
        if ok(self.lf) {
            return self.fg;
        }
        // 先往离背景更远的方向（前景比背景亮就往白），到头不够再试另一边
        let order = if self.lf >= lb { [0, 1] } else { [1, 0] };
        for d in order {
            let t = &self.toward[d];
            if ok(t[RAMP_STEPS].0) {
                // 达标的是一段后缀：往远离背景的方向对比度单调变大；往另一边先变小、
                // 越过背景亮度以后再变大
                let k = t.partition_point(|&(l, _)| !ok(l));
                return t[k].1;
            }
        }
        let ratio = |l: f32| (l.max(lb) + 0.05) / (l.min(lb) + 0.05);
        let (white, black) = (self.toward[0][RAMP_STEPS], self.toward[1][RAMP_STEPS]);
        if ratio(white.0) >= ratio(black.0) {
            white.1
        } else {
            black.1
        }
    }
}

impl Theme {
    /// 解析主题文件，合并 `config.toml` 的 `[colors]` 覆盖项，再推导 `[ui]` 缺的颜色。
    ///
    /// 只有 TOML 语法错、`[terminal]` 的必填项缺失或写错才返回 Err（app 回退到默认主题）。
    /// 其余问题（可选项写错、不认识的键、明确写的颜色对比度不够）放在返回的列表里，主题照常生效。
    /// `[meta] name` 缺了时 `name` 是空字符串，由 app 用文件名补上
    pub fn from_toml(
        src: &str,
        overrides: &ThemeOverrides,
    ) -> Result<(Theme, Vec<ThemeProblem>), ThemeError> {
        file::parse(src, overrides)
    }

    /// 默认的深色主题：终端是 xterm 默认调色板，4 号蓝、12 号亮蓝调亮过
    /// （xterm 的 #0000EE 在黑底上对比度只有 2.2:1，换成 #4466FF；#5C5CFF 比它暗，换成 #7F95FF）
    pub fn dark() -> Theme {
        static DARK: OnceLock<Theme> = OnceLock::new();
        DARK.get_or_init(|| Self::builtin(SOTTY_DARK)).clone()
    }

    /// 默认的浅色主题。ANSI 色在白底上调暗了亮色，保证可读
    pub fn light() -> Theme {
        static LIGHT: OnceLock<Theme> = OnceLock::new();
        LIGHT.get_or_init(|| Self::builtin(SOTTY_LIGHT)).clone()
    }

    /// 只在第一次用到时解析，之后 `dark()`、`light()` 都 clone 缓存的那份。【实测】debug 下解析一次
    /// 约 110 µs、160 次分配，clone 约 0.1 µs、1 次分配；`RenderConfig::default()` 和不少测试都会调
    fn builtin(src: &str) -> Theme {
        let (theme, problems) =
            file::parse(src, &ThemeOverrides::default()).expect("自带主题解析失败");
        debug_assert!(problems.is_empty(), "{problems:?}");
        theme
    }

    /// 浅色还是深色：`[meta] appearance`，没写时按背景亮度判断（解析时已经算好）。
    /// 原生控件的外观、DSR 996 和 997 推送都用它
    pub fn appearance(&self) -> Appearance {
        self.appearance
    }

    /// 交给内核的调色板：0–15 和主题改过的 16–255 用主题的颜色，其余用 xterm 的色立方和灰阶。
    /// 带上主题的明暗，内核用它应答 DSR 996、推送 mode 2031 的通知
    pub fn palette(&self) -> Palette {
        let t = &self.terminal;
        let mut p = Palette::xterm();
        p.indexed[..16].copy_from_slice(&t.ansi);
        for (&i, &c) in &t.indexed {
            p.indexed[i as usize] = c;
        }
        p.fg = t.fg;
        p.bg = t.bg;
        p.cursor = t.cursor;
        p.cursor_text = t.cursor_text;
        p.selection_bg = t.selection_bg;
        p.selection_fg = t.selection_fg;
        p.appearance = self.appearance;
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_theme_matches_previous_defaults() {
        // 第一版的画面不能因为引入主题而变化，只有 4 号蓝和 12 号亮蓝调亮了
        let mut p = Theme::dark().palette();
        let x = Palette::xterm();
        assert_ne!(p.indexed[4], x.indexed[4]);
        assert_ne!(p.indexed[12], x.indexed[12]);
        p.indexed[4] = x.indexed[4];
        p.indexed[12] = x.indexed[12];
        assert_eq!(p, x);
        assert_eq!(Theme::default(), Theme::dark());
    }

    #[test]
    fn dark_theme_blue_is_readable() {
        let t = Theme::dark().terminal;
        let (blue, bright) = (t.ansi[4], t.ansi[12]);
        assert!(contrast(blue, t.bg) >= 4.5, "4 号蓝在背景上不够 4.5:1");
        assert!(
            luminance(bright) > luminance(blue),
            "12 号亮蓝要比 4 号蓝亮"
        );
        // 白字压在蓝底上（mc、状态栏）
        assert!(contrast(t.ansi[15], blue) >= 4.5);
        // 仍然是蓝色：蓝分量最大，红绿都明显更低
        assert!(blue.b == 255 && blue.r < 0x80 && blue.g < 0x80);
    }

    #[test]
    fn light_theme_keeps_the_256_color_cube() {
        let p = Theme::light().palette();
        let x = Palette::xterm();
        assert_eq!(&p.indexed[16..], &x.indexed[16..]);
        assert_eq!(p.bg, Rgb::new(255, 255, 255));
        // 内核应答 DSR 996 用主题的明暗
        assert_eq!(p.appearance, Appearance::Light);
        assert_eq!(Theme::dark().palette().appearance, Appearance::Dark);
    }

    /// 浅色主题里前景、ANSI 色和背景的对比度都要够（WCAG 相对亮度对比度，7 号白色和 15 号亮白除外）
    #[test]
    fn light_theme_text_is_readable() {
        let t = Theme::light().terminal;
        assert!(contrast(t.fg, t.bg) >= 7.0);
        for (i, &c) in t.ansi.iter().enumerate() {
            if i == 7 || i == 15 {
                continue;
            }
            assert!(
                contrast(c, t.bg) >= 3.0,
                "ANSI {i} 在白底上对比度只有 {:.1}",
                contrast(c, t.bg)
            );
        }
    }

    const MOCHA: &str = r##"
[meta]
name = "Catppuccin Mocha"
appearance = "dark"

[terminal]
foreground = "#cdd6f4"
background = "#1e1e2e"
palette = ["#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de",
           "#585b70", "#f37799", "#89d88b", "#ebd391", "#74a8fc", "#f2aede", "#6bd7ca", "#a6adc8"]
cursor = "#f5e0dc"
cursor_text = "#1e1e2e"
selection_background = "#585b70"
selection_foreground = "#cdd6f4"

[ui]
chrome_background = "#181825"
chrome_background_inactive = "#1e1e2e"
tab_active_background = "#313244"
tab_hover_background = "#252536"
text = "#cdd6f4"
text_dim = "#9399b2"
border = "#313244"
accent = "#89b4fa"
status_blocked = "#f9e2af"
status_done = "#89b4fa"
status_error = "#f38ba8"
overlay_background = "#181825"
overlay_border = "#45475a"
overlay_text = "#cdd6f4"
"##;

    /// 只有必填项的主题
    fn minimal(fg: &str, bg: &str, palette: [&str; 16]) -> String {
        let p: Vec<String> = palette.iter().map(|c| format!("\"{c}\"")).collect();
        format!(
            "[meta]\nname = \"T\"\n[terminal]\nforeground = \"{fg}\"\nbackground = \"{bg}\"\npalette = [{}]\n",
            p.join(", ")
        )
    }

    const XTERM16: [&str; 16] = [
        "#000000", "#cd0000", "#00cd00", "#cdcd00", "#4466ff", "#cd00cd", "#00cdcd", "#e5e5e5",
        "#7f7f7f", "#ff0000", "#00ff00", "#ffff00", "#7f95ff", "#ff00ff", "#00ffff", "#ffffff",
    ];

    fn none() -> ThemeOverrides {
        ThemeOverrides::default()
    }

    fn rgb_of(c: Rgba) -> Rgb {
        Rgb::new(c.r, c.g, c.b)
    }

    #[test]
    fn documented_example_parses() {
        let (t, problems) = Theme::from_toml(MOCHA, &none()).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(t.name, "Catppuccin Mocha");
        assert_eq!(t.appearance, Appearance::Dark);
        assert_eq!(t.terminal.bg, Rgb::new(0x1e, 0x1e, 0x2e));
        assert_eq!(t.terminal.ansi[4], Rgb::new(0x89, 0xb4, 0xfa));
        assert_eq!(t.terminal.cursor, Some(Rgb::new(0xf5, 0xe0, 0xdc)));
        assert_eq!(t.ui.tab_bar_bg, Rgba::rgb(0x18, 0x18, 0x25));
        assert_eq!(t.ui.separator, Rgba::rgb(0x31, 0x32, 0x44));
        assert_eq!(t.ui.accent, Rgba::rgb(0x89, 0xb4, 0xfa));
        assert_eq!(t.ui.overlay_border, Rgba::rgb(0x45, 0x47, 0x5a));
    }

    #[test]
    fn missing_ui_colors_are_derived_and_readable() {
        for (fg, bg, appearance) in [
            ("#e5e5e5", "#000000", Appearance::Dark),
            ("#1f2328", "#ffffff", Appearance::Light),
        ] {
            let t = Theme::from_toml(&minimal(fg, bg, XTERM16), &none())
                .unwrap()
                .0;
            // appearance 省略时按背景亮度判断
            assert_eq!(t.appearance, appearance);
            let ui = &t.ui;
            let bg = Rgba::rgb(t.terminal.bg.r, t.terminal.bg.g, t.terminal.bg.b);
            assert_ne!(ui.tab_bar_bg, bg);
            // 失焦的 chrome 介于 chrome 和背景之间，和两者都不同
            let mid = |a: u8, b: u8| (a as u16 + b as u16).div_ceil(2) as u8;
            assert_eq!(ui.chrome_inactive_bg.r, mid(ui.tab_bar_bg.r, bg.r));
            assert_ne!(ui.chrome_inactive_bg, bg);
            assert_ne!(ui.chrome_inactive_bg, ui.tab_bar_bg);
            // chrome：深色往前景混、浅色往黑混，都只混 4%
            let gap = (ui.tab_bar_bg.r as i32 - bg.r as i32).abs();
            assert!((1..=12).contains(&gap), "chrome 和背景差 {gap}");
            let chrome = rgb_of(ui.tab_bar_bg);
            assert!(contrast(rgb_of(ui.text), chrome) >= 4.5);
            for (name, c) in [
                ("text_dim", ui.text_dim),
                ("accent", ui.accent),
                ("status_blocked", ui.status_blocked),
                ("status_done", ui.status_done),
                ("status_error", ui.status_error),
            ] {
                let r = contrast(rgb_of(c), chrome);
                assert!(r >= 3.0, "{appearance:?} {name} 对比度 {r:.2}");
            }
            assert_eq!(ui.overlay_bg.a, 240);
        }
    }

    /// 推导出来不够亮的颜色往白调（深色主题），色相大致保留
    #[test]
    fn derived_colors_are_adjusted_to_the_contrast_floor() {
        let mut pal = XTERM16;
        pal[1] = "#400000";
        pal[4] = "#000050";
        let t = Theme::from_toml(&minimal("#d0d0d0", "#101010", pal), &none())
            .unwrap()
            .0;
        let chrome = rgb_of(t.ui.tab_bar_bg);
        for c in [t.ui.status_error, t.ui.accent] {
            let r = contrast(rgb_of(c), chrome);
            assert!(
                (3.0..3.3).contains(&r),
                "{c:?} 对比度 {r:.2}：应当刚好调到 3"
            );
        }
        assert!(
            t.ui.status_error.r > t.ui.status_error.g + 40,
            "{:?}",
            t.ui.status_error
        );
        assert!(t.ui.accent.b > t.ui.accent.r + 40, "{:?}", t.ui.accent);
    }

    /// 明确写的颜色不动，对比度不够只警告
    #[test]
    fn explicit_low_contrast_colors_are_kept_with_a_warning() {
        let src = minimal("#e5e5e5", "#000000", XTERM16) + "[ui]\ntext_dim = \"#111111\"\n";
        let (t, problems) = Theme::from_toml(&src, &none()).unwrap();
        assert_eq!(t.ui.text_dim, Rgba::rgb(0x11, 0x11, 0x11));
        assert!(
            problems.iter().any(|p| p.path == "ui.text_dim"),
            "{problems:?}"
        );
    }

    /// 整份失败只有两种：TOML 语法错、[terminal] 必填项缺失或写错
    #[test]
    fn only_syntax_and_required_terminal_colors_fail() {
        let ok = minimal("#e5e5e5", "#000000", XTERM16);
        let cases = [
            (
                ok.replace("\"#cdcd00\"", "\"#cdcd0g\""),
                "terminal.palette[3]",
            ),
            (ok.replace("\"#cdcd00\", ", ""), "terminal.palette"),
            (
                ok.replace("background = \"#000000\"\n", ""),
                "terminal.background",
            ),
            // 终端颜色不能带 alpha
            (
                ok.replace("\"#000000\"\npalette", "\"#00000080\"\npalette"),
                "terminal.background",
            ),
            (
                ok.replace("[terminal]\n", "[term]\n"),
                "terminal.foreground",
            ),
            (ok.clone() + "[[oops", ""),
        ];
        for (src, path) in cases {
            let e = Theme::from_toml(&src, &none()).unwrap_err();
            assert_eq!(e.path, path, "{e}");
        }
    }

    /// 可选项写错只记问题：退回推导值（或 None），主题照常生效
    #[test]
    fn bad_optional_values_become_problems() {
        let src = minimal("#e5e5e5", "#000000", XTERM16)
            .replace("[meta]\nname = \"T\"\n", "[meta]\nappearance = \"dim\"\n")
            .replace("palette = [", "cursor = \"red\"\npalette = [")
            + "[ui]\naccent = \"#12345\"\n";
        let (t, problems) = Theme::from_toml(&src, &none()).unwrap();
        let paths: Vec<&str> = problems.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "meta.appearance",
                "terminal.cursor",
                "ui.accent",
                "meta.name"
            ],
            "{problems:?}"
        );
        // 这些文字原样显示给用户，必须是英文（前缀由 app 加）
        assert!(
            problems.iter().all(|p| p.message.is_ascii()),
            "{problems:?}"
        );
        assert_eq!(t.name, "");
        assert_eq!(t.appearance(), Appearance::Dark);
        assert_eq!(t.terminal.cursor, None);
        assert_eq!(t.ui.accent, Rgba::rgb(0x44, 0x66, 0xff), "退回 palette[4]");
    }

    /// 查找高亮：没写时从 palette[3] 推导，匹配淡、当前项浓；写了就照用，带 alpha
    #[test]
    fn find_colors_derive_from_yellow_and_accept_alpha() {
        let src = minimal("#e5e5e5", "#000000", XTERM16);
        let (t, _) = Theme::from_toml(&src, &none()).unwrap();
        let y = t.terminal.ansi[3];
        let yellow = Rgba::rgb(y.r, y.g, y.b);
        assert_eq!(t.ui.find_match, Rgba { a: 90, ..yellow });
        assert_eq!(t.ui.find_current, Rgba { a: 166, ..yellow });
        let src = src
            + "[ui]\nfind_match_background = \"#11223344\"\nfind_current_background = \"#aabbcc\"\n";
        let (t, problems) = Theme::from_toml(&src, &none()).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(t.ui.find_match, Rgba::new(0x11, 0x22, 0x33, 0x44));
        assert_eq!(t.ui.find_current, Rgba::rgb(0xaa, 0xbb, 0xcc));
    }

    #[test]
    fn unknown_keys_are_problems_not_errors() {
        let src = minimal("#e5e5e5", "#000000", XTERM16)
            + "[ui]\nglow = \"#ffffff\"\noverlay_background = \"#11223380\"\n[extra]\nx = 1\n";
        let (t, problems) = Theme::from_toml(&src, &none()).unwrap();
        let paths: Vec<&str> = problems.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(paths, ["extra", "ui.glow"]);
        assert_eq!(t.ui.overlay_bg, Rgba::new(0x11, 0x22, 0x33, 0x80));
    }

    /// config.toml 的 [colors]：palette 写成下标表，只改其中几个；先合并再推导
    #[test]
    fn overrides_merge_before_derivation() {
        let src = minimal("#e5e5e5", "#000000", XTERM16);
        let base = Theme::from_toml(&src, &none()).unwrap().0;
        let table: toml::Table = r##"
            [terminal]
            background = "#202020"
            palette = { 4 = "#5c8aff", 16 = "#123456", 300 = "#000000", x = "#000000" }
            [ui]
            status_done = "#00ff00"
            accent = "nope"
            [window]
            x = 1
        "##
        .parse()
        .unwrap();
        let (o, problems) = ThemeOverrides::from_table(&table);
        let paths: Vec<&str> = problems.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "terminal.palette.300",
                "terminal.palette.x",
                "ui.accent",
                "window"
            ]
        );
        let (t, problems) = Theme::from_toml(&src, &o).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(t.terminal.ansi[4], Rgb::new(0x5c, 0x8a, 0xff));
        assert_eq!(t.terminal.ansi[1], base.terminal.ansi[1]);
        assert_eq!(
            t.ui.accent,
            Rgba::rgb(0x5c, 0x8a, 0xff),
            "accent 从覆盖后的 palette[4] 推导"
        );
        assert_eq!(t.ui.status_done, Rgba::rgb(0, 255, 0));
        assert_ne!(
            t.ui.tab_bar_bg, base.ui.tab_bar_bg,
            "换了背景，chrome 跟着变"
        );
        assert_eq!(t.palette().indexed[16], Rgb::new(0x12, 0x34, 0x56));
        assert_eq!(t.palette().indexed[17], Palette::xterm().indexed[17]);
    }

    #[test]
    fn link_color_defaults_to_blue_and_follows_overrides() {
        let src = minimal("#e5e5e5", "#000000", XTERM16);
        let t = Theme::from_toml(&src, &none()).unwrap().0;
        assert_eq!(t.terminal.link, t.terminal.ansi[4], "没写时用 4 号色");
        let own = format!("{src}link_foreground = \"#123456\"\n");
        let t = Theme::from_toml(&own, &none()).unwrap().0;
        assert_eq!(t.terminal.link, Rgb::new(0x12, 0x34, 0x56));
        // config 的 [colors] 能改链接色；只改了 4 号色时，没写链接色的主题跟着变
        let table: toml::Table = "[terminal]\nlink_foreground = \"#abcdef\"\n"
            .parse()
            .unwrap();
        let (o, problems) = ThemeOverrides::from_table(&table);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            Theme::from_toml(&own, &o).unwrap().0.terminal.link,
            Rgb::new(0xab, 0xcd, 0xef)
        );
        let table: toml::Table = "[terminal]\npalette = { 4 = \"#5c8aff\" }\n"
            .parse()
            .unwrap();
        let o = ThemeOverrides::from_table(&table).0;
        assert_eq!(
            Theme::from_toml(&src, &o).unwrap().0.terminal.link,
            Rgb::new(0x5c, 0x8a, 0xff)
        );
    }

    /// 自带的 Sotty 主题写了链接色（和 sotty-b1 定的）：对背景至少 4.5:1，和正文分得开
    #[test]
    fn sotty_link_colors_are_readable() {
        for (t, link) in [
            (Theme::dark(), Rgb::new(0x7f, 0x95, 0xff)),
            (Theme::light(), Rgb::new(0x09, 0x69, 0xda)),
        ] {
            let t = t.terminal;
            assert_eq!(t.link, link);
            assert!(contrast(t.link, t.bg) >= 4.5);
            assert!(contrast(t.link, t.fg) >= 2.0);
        }
    }

    /// 失焦时文字和状态色画在 chrome_inactive 上，对它也要达标
    #[test]
    fn colors_are_readable_on_the_inactive_chrome() {
        // 背景比 chrome 更接近文字：失焦底色比 chrome 难读
        let src =
            minimal("#e5e5e5", "#b0b0b0", XTERM16) + "[ui]\nchrome_background = \"#202020\"\n";
        let (t, problems) = Theme::from_toml(&src, &none()).unwrap();
        let on = rgb_of(t.ui.chrome_inactive_bg);
        for (name, c, min) in [
            ("text_dim", t.ui.text_dim, 3.0),
            ("accent", t.ui.accent, 3.0),
            ("status_error", t.ui.status_error, 3.0),
        ] {
            let r = contrast(rgb_of(c), on);
            let reported = problems.iter().any(|p| p.path == format!("ui.{name}"));
            assert!(
                r >= min || reported,
                "{name} 在失焦底色上只有 {r:.2}，也没报问题"
            );
        }
    }

    /// 失焦时活动 tab 要认得出来：和失焦底色的对比度至少 1.1
    #[test]
    fn active_tab_stays_distinguishable_when_unfocused() {
        let light = minimal("#1f2328", "#ffffff", XTERM16);
        let sep = |t: &Theme| contrast(rgb_of(t.ui.tab_active_bg), rgb_of(t.ui.chrome_inactive_bg));
        // 活动 tab 写明是纯白、失焦底色推导：中点 #f6f6f8 只有约 1.08，失焦底色往暗处拉开
        let src = light.clone()
            + "[ui]\nchrome_background = \"#ececf0\"\ntab_active_background = \"#ffffff\"\n";
        let (t, problems) = Theme::from_toml(&src, &none()).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(t.ui.tab_active_bg, Rgba::rgb(255, 255, 255));
        assert!((1.1..1.15).contains(&sep(&t)), "{:.3}", sep(&t));
        // 失焦底色写明、活动 tab 推导：调活动 tab
        let src = light.clone()
            + "[ui]\nchrome_background = \"#ececf0\"\nchrome_background_inactive = \"#ededf1\"\n";
        let (t, _) = Theme::from_toml(&src, &none()).unwrap();
        assert_eq!(t.ui.chrome_inactive_bg, Rgba::rgb(0xed, 0xed, 0xf1));
        assert!(sep(&t) >= 1.1, "{:.3}", sep(&t));
        // 两个都写明：不改，记一条问题
        let src = light
            + "[ui]\ntab_active_background = \"#ffffff\"\nchrome_background_inactive = \"#fafafa\"\n";
        let (_, problems) = Theme::from_toml(&src, &none()).unwrap();
        assert!(
            problems
                .iter()
                .any(|p| p.path == "ui.tab_active_background"),
            "{problems:?}"
        );
        // 自带主题
        for t in [Theme::dark(), Theme::light()] {
            assert!(sep(&t) >= 1.1, "{}: {:.3}", t.name, sep(&t));
        }
    }

    /// 复查：远离活动 tab 的方向到头也不够时往另一边调；失焦底色写明时再调活动 tab
    #[test]
    fn tab_separation_tries_both_directions() {
        let sep = |t: &Theme| contrast(rgb_of(t.ui.tab_active_bg), rgb_of(t.ui.chrome_inactive_bg));
        // 失焦底色推导成 #fefefe，比活动 tab #f8f8f8 亮；往白到头只有约 1.06，要往暗处调
        let src = minimal("#1f2328", "#ffffff", XTERM16)
            + "[ui]\nchrome_background = \"#fdfdfd\"\ntab_active_background = \"#f8f8f8\"\n";
        let (t, problems) = Theme::from_toml(&src, &none()).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert!(sep(&t) >= 1.1, "{:.3}", sep(&t));
        // 失焦底色写明是纯白、活动 tab 推导：活动 tab 往暗处调
        let src = minimal("#1f2328", "#ffffff", XTERM16)
            + "[ui]\nchrome_background = \"#ffffff\"\nchrome_background_inactive = \"#ffffff\"\ntext = \"#ffffff\"\n";
        let (t, _) = Theme::from_toml(&src, &none()).unwrap();
        assert!(sep(&t) >= 1.1, "{:.3}", sep(&t));
    }

    /// 复查员随机生成的主题里有本来能调到 1.1 却报了问题的（20 万个里 5967 个）：失焦底色是推导色时一定能拉开
    /// （推到纯黑或纯白，和任何颜色的对比度都超过 4.5）
    #[test]
    fn derived_inactive_chrome_always_separates() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        // 难的情况在两头：三分之一取接近白的灰、三分之一取接近黑的灰，其余随机
        let mut hex = || {
            let r = next();
            match r % 3 {
                0 => {
                    let v = 0xf0 + (r >> 8) % 16;
                    format!("#{v:02x}{v:02x}{v:02x}")
                }
                1 => {
                    let v = (r >> 8) % 16;
                    format!("#{v:02x}{v:02x}{v:02x}")
                }
                _ => format!("#{:06x}", (r >> 8) & 0xff_ffff),
            }
        };
        for i in 0..5_000 {
            let (fg, bg, chrome, active) = (hex(), hex(), hex(), hex());
            // 一半写明活动 tab，一半让它也推导
            let active = if i % 2 == 0 {
                format!("tab_active_background = \"{active}\"\n")
            } else {
                String::new()
            };
            let src = minimal(&fg, &bg, XTERM16)
                + &format!("[ui]\nchrome_background = \"{chrome}\"\n{active}");
            let (t, problems) = Theme::from_toml(&src, &none()).unwrap();
            let r = contrast(rgb_of(t.ui.tab_active_bg), rgb_of(t.ui.chrome_inactive_bg));
            assert!(r >= 1.1, "{src}\n{r:.3}");
            assert!(
                !problems
                    .iter()
                    .any(|p| p.path == "ui.tab_active_background"),
                "{src}\n{problems:?}"
            );
        }
    }

    /// text 对 chrome 和活动 tab 背景都要 ≥ 4.5（活动 tab 的标题画在 tab_active 上）
    #[test]
    fn derived_text_is_readable_on_the_active_tab() {
        let src =
            minimal("#707070", "#000000", XTERM16) + "[ui]\ntab_active_background = \"#505050\"\n";
        let (t, _) = Theme::from_toml(&src, &none()).unwrap();
        let r = contrast(rgb_of(t.ui.text), rgb_of(t.ui.tab_active_bg));
        assert!(r >= 4.5, "text 在活动 tab 上对比度 {r:.2}");
    }

    /// 查表版本（ContrastRamp）和逐次计算的 readable 一致：一样达标，最多多调一点点；
    /// 两边都调不到时取同一端
    #[test]
    fn contrast_ramp_matches_readable() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for i in 0..20_000 {
            let (a, b) = (next(), next());
            let fg = Rgb::new(a as u8, (a >> 8) as u8, (a >> 16) as u8);
            // 一半背景取接近前景的颜色，才会经常不达标
            let bg = if i % 2 == 0 {
                Rgb::new(b as u8, (b >> 8) as u8, (b >> 16) as u8)
            } else {
                let j = |c: u8, k: u64| c.saturating_add((k % 9) as u8).saturating_sub(4);
                Rgb::new(j(fg.r, b), j(fg.g, b >> 8), j(fg.b, b >> 16))
            };
            let min = [1.1f32, 1.5, 3.0, 4.5, 21.0][(b >> 32) as usize % 5];
            let exact = readable(fg, bg, min);
            let fast = ContrastRamp::new(fg).readable(luminance_f32(bg), min);
            let ctx = format!("fg {fg:?} bg {bg:?} min {min}: exact {exact:?} fast {fast:?}");
            if contrast(exact, bg) >= min as f64 - 1e-6 {
                assert!(contrast(fast, bg) >= min as f64 - 1e-4, "{ctx}");
                let d = |x: u8, y: u8| x.abs_diff(y);
                assert!(
                    d(exact.r, fast.r) <= 3 && d(exact.g, fast.g) <= 3 && d(exact.b, fast.b) <= 3,
                    "{ctx}"
                );
            } else {
                assert_eq!(fast, exact, "{ctx}");
            }
        }
    }

    /// minimum_contrast 的调整：只调到刚好达标，方向是离背景更远的那一边，不直接换成黑白
    #[test]
    fn readable_moves_luminance_just_enough() {
        let black = Rgb::new(0, 0, 0);
        let c = readable(black, black, 1.1);
        let r = contrast(c, black);
        assert!((1.1..1.2).contains(&r), "{c:?} {r:.3}");
        assert!(c.r < 40, "不能换成白: {c:?}");
        // 浅灰字在白底上往黑调
        let white = Rgb::new(255, 255, 255);
        let c = readable(Rgb::new(240, 240, 240), white, 3.0);
        assert!(
            c.r < 240 && (3.0..3.2).contains(&contrast(c, white)),
            "{c:?}"
        );
        // 已经达标的不动
        assert_eq!(
            readable(Rgb::new(200, 0, 0), black, 1.1),
            Rgb::new(200, 0, 0)
        );
    }

    /// 中灰背景往主题的方向调到头也不够（#808080 上白字只有 3.9:1）：改往另一边调
    #[test]
    fn mid_gray_backgrounds_still_reach_the_floor() {
        for (bg, light) in [("#808080", false), ("#8a8a8a", false), ("#5a5a5a", true)] {
            let mut src = minimal("#e5e5e5", bg, XTERM16);
            if light {
                src = src.replace("name = \"T\"", "name = \"T\"\nappearance = \"light\"");
            }
            let (t, problems) = Theme::from_toml(&src, &none()).unwrap();
            assert!(problems.is_empty(), "{bg}: {problems:?}");
            for on in [t.ui.tab_bar_bg, t.ui.tab_active_bg] {
                let r = contrast(rgb_of(t.ui.text), rgb_of(on));
                assert!(r >= 4.5, "{bg}: text 对比度 {r:.2}");
            }
        }
    }

    /// 两个方向都调不到（chrome 很暗、活动 tab 很亮）时记一条问题，不能悄悄放过
    #[test]
    fn unreachable_contrast_floor_is_reported() {
        let src = minimal("#e5e5e5", "#000000", XTERM16)
            + "[ui]\nchrome_background = \"#202020\"\ntab_active_background = \"#b0b0b0\"\n";
        let (_, problems) = Theme::from_toml(&src, &none()).unwrap();
        assert!(
            problems
                .iter()
                .any(|p| p.path == "ui.text" && p.message.contains("even after adjusting")),
            "{problems:?}"
        );
    }

    #[test]
    fn builtin_themes_parse_cleanly() {
        for (name, src) in builtin_themes() {
            let (t, problems) = Theme::from_toml(src, &none()).unwrap();
            assert!(problems.is_empty(), "{name}: {problems:?}");
            assert_eq!(&t.name, name);
        }
    }

    /// 认出来的链接对背景至少 4.5:1（`docs/design/url-detect.md` §3，10-27 用户定）
    #[test]
    fn builtin_link_colors_are_readable() {
        for (name, src) in builtin_themes() {
            let t = Theme::from_toml(src, &none()).unwrap().0.terminal;
            let ratio = contrast(t.link, t.bg);
            assert!(ratio >= 4.5, "{name}: {ratio:.2}");
        }
    }

    #[test]
    fn cached_builtin_themes_match_a_fresh_parse() {
        for (theme, src) in [
            (Theme::dark as fn() -> Theme, SOTTY_DARK),
            (Theme::light, SOTTY_LIGHT),
        ] {
            let (parsed, _) = Theme::from_toml(src, &none()).unwrap();
            // 第一次是解析出来的，第二次是缓存的 clone
            assert_eq!(theme(), parsed);
            assert_eq!(theme(), parsed);
        }
    }
}
