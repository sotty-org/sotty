//! 主题：渲染端用到的所有颜色收在这里，切主题（包括以后的浅色模式）不用改代码。
//!
//! - 终端部分（默认前景、背景、光标、选区、16 个 ANSI 色）通过 [`Theme::palette`] 交给内核
//!   （`TerminalCore::set_palette`）：OSC 4/10/11/12 的查询要由内核应答，所以调色板数据归内核，
//!   怎么解析成颜色归渲染端（§5.3）。
//! - UI 部分（tab 栏、状态条、agent 状态色）由 app 画 UiList 时取用。
//!
//! 第一版默认是 [`Theme::dark`]，和之前写死的颜色逐个相同。[`Theme::light`] 是草案，等用户定。

use kelp_core::{Palette, Rgb};

use crate::ui::Rgba;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    Dark,
    Light,
}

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
    /// ANSI 0–15；16–255 用 xterm 的色立方和灰阶
    pub ansi: [Rgb; 16],
}

/// UI 图层的颜色
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiColors {
    pub tab_bar_bg: Rgba,
    pub tab_active_bg: Rgba,
    pub tab_hover_bg: Rgba,
    pub close_hover_bg: Rgba,
    pub separator: Rgba,
    pub text: Rgba,
    pub text_dim: Rgba,
    /// agent 状态：等待中（权限、输入、登录）
    pub status_blocked: Rgba,
    /// agent 状态：完成未读
    pub status_done: Rgba,
    /// agent 状态：出错
    pub status_error: Rgba,
    /// 浮在内容上的状态条
    pub overlay_bg: Rgba,
    pub overlay_border: Rgba,
    pub overlay_text: Rgba,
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

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb::new(r, g, b)
}

impl Theme {
    /// 第一版的默认主题：终端是 xterm 默认调色板，UI 是 kelp-app 之前写死的颜色。
    /// 例外是蓝色：xterm 的 4 号蓝 #0000EE 在黑底上对比度只有 2.2:1，换成 #4466FF（4.6:1，
    /// 白字压在它上面也有 4.6:1）；12 号亮蓝原来是 #5C5CFF，比新的 4 号还暗，跟着换成同色相更亮的 #7F95FF。
    /// 以后做主题系统时整体重新设计。
    pub fn dark() -> Theme {
        let xterm = Palette::xterm();
        let mut ansi = [Rgb::default(); 16];
        ansi.copy_from_slice(&xterm.indexed[..16]);
        ansi[4] = rgb(0x44, 0x66, 0xff);
        ansi[12] = rgb(0x7f, 0x95, 0xff);
        Theme {
            name: "Kelp Dark".into(),
            appearance: Appearance::Dark,
            terminal: TerminalColors {
                fg: xterm.fg,
                bg: xterm.bg,
                cursor: None,
                cursor_text: None,
                selection_bg: None,
                selection_fg: None,
                ansi,
            },
            ui: UiColors {
                tab_bar_bg: Rgba::rgb(28, 28, 32),
                tab_active_bg: Rgba::rgb(52, 52, 60),
                tab_hover_bg: Rgba::rgb(40, 40, 46),
                close_hover_bg: Rgba::rgb(70, 70, 80),
                separator: Rgba::rgb(58, 58, 66),
                text: Rgba::rgb(236, 236, 242),
                text_dim: Rgba::rgb(150, 150, 160),
                status_blocked: Rgba::rgb(240, 170, 60),
                status_done: Rgba::rgb(130, 170, 230),
                status_error: Rgba::rgb(235, 100, 90),
                overlay_bg: Rgba::new(28, 28, 32, 240),
                overlay_border: Rgba::rgb(70, 70, 80),
                overlay_text: Rgba::rgb(220, 220, 228),
            },
        }
    }

    /// 浅色草案，等用户决定第一版要不要跟随系统外观。ANSI 色在白底上调暗了亮色，保证可读
    pub fn light() -> Theme {
        Theme {
            name: "Kelp Light".into(),
            appearance: Appearance::Light,
            terminal: TerminalColors {
                fg: rgb(0x1f, 0x23, 0x28),
                bg: rgb(0xff, 0xff, 0xff),
                cursor: Some(rgb(0x1f, 0x23, 0x28)),
                cursor_text: Some(rgb(0xff, 0xff, 0xff)),
                selection_bg: Some(rgb(0xb4, 0xd5, 0xfe)),
                selection_fg: None,
                ansi: [
                    rgb(0x00, 0x00, 0x00),
                    rgb(0xb3, 0x1d, 0x28),
                    rgb(0x1a, 0x7f, 0x37),
                    rgb(0x8a, 0x6a, 0x00),
                    rgb(0x09, 0x69, 0xda),
                    rgb(0x82, 0x50, 0xdf),
                    rgb(0x1b, 0x7c, 0x83),
                    rgb(0x6e, 0x77, 0x81),
                    rgb(0x57, 0x60, 0x6a),
                    rgb(0xcf, 0x22, 0x2e),
                    rgb(0x11, 0x63, 0x29),
                    rgb(0x9a, 0x67, 0x00),
                    rgb(0x21, 0x8b, 0xff),
                    rgb(0xa4, 0x75, 0xf9),
                    rgb(0x31, 0x92, 0xaa),
                    rgb(0x8c, 0x95, 0x9f),
                ],
            },
            ui: UiColors {
                tab_bar_bg: Rgba::rgb(236, 236, 240),
                tab_active_bg: Rgba::rgb(255, 255, 255),
                tab_hover_bg: Rgba::rgb(226, 226, 232),
                close_hover_bg: Rgba::rgb(210, 210, 218),
                separator: Rgba::rgb(208, 208, 216),
                text: Rgba::rgb(31, 31, 36),
                text_dim: Rgba::rgb(110, 110, 120),
                status_blocked: Rgba::rgb(191, 120, 0),
                status_done: Rgba::rgb(37, 99, 200),
                status_error: Rgba::rgb(196, 54, 43),
                overlay_bg: Rgba::new(246, 246, 248, 240),
                overlay_border: Rgba::rgb(208, 208, 216),
                overlay_text: Rgba::rgb(31, 31, 36),
            },
        }
    }

    /// 交给内核的调色板：0–15 用主题的 ANSI 色，16–255 用 xterm 的色立方和灰阶
    pub fn palette(&self) -> Palette {
        let t = &self.terminal;
        let mut p = Palette::xterm();
        p.indexed[..16].copy_from_slice(&t.ansi);
        p.fg = t.fg;
        p.bg = t.bg;
        p.cursor = t.cursor;
        p.cursor_text = t.cursor_text;
        p.selection_bg = t.selection_bg;
        p.selection_fg = t.selection_fg;
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lum(c: Rgb) -> f64 {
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

    /// WCAG 相对亮度对比度
    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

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
        assert!(lum(bright) > lum(blue), "12 号亮蓝要比 4 号蓝亮");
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
}
