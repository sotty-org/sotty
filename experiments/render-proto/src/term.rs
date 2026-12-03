//! 用 alacritty_terminal 解析一段 ANSI 文本作为"真实终端内容"，再转成渲染网格。

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb, StdSyncHandler};

use crate::grid::{self, Cell, Grid};

const ANSI16: [[u8; 3]; 16] = [
    [0x3b, 0x42, 0x52], [0xbf, 0x61, 0x6a], [0xa3, 0xbe, 0x8c], [0xeb, 0xcb, 0x8b],
    [0x81, 0xa1, 0xc1], [0xb4, 0x8e, 0xad], [0x88, 0xc0, 0xd0], [0xe5, 0xe9, 0xf0],
    [0x4c, 0x56, 0x6a], [0xd0, 0x87, 0x70], [0xb5, 0xd6, 0x9a], [0xf0, 0xd8, 0x9b],
    [0x98, 0xb8, 0xd8], [0xc8, 0xa2, 0xc4], [0x8f, 0xbc, 0xbb], [0xec, 0xef, 0xf4],
];

fn indexed(i: u8) -> [u8; 3] {
    match i {
        0..=15 => ANSI16[i as usize],
        16..=231 => {
            let i = i - 16;
            let lv = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            [lv(i / 36), lv((i / 6) % 6), lv(i % 6)]
        }
        _ => {
            let g = 8 + (i - 232) * 10;
            [g, g, g]
        }
    }
}

fn resolve(c: Color, colors: &alacritty_terminal::term::color::Colors, is_fg: bool) -> [u8; 4] {
    let rgb: [u8; 3] = match c {
        Color::Spec(Rgb { r, g, b }) => [r, g, b],
        Color::Indexed(i) => colors[i as usize].map(|c| [c.r, c.g, c.b]).unwrap_or_else(|| indexed(i)),
        Color::Named(n) => match n {
            NamedColor::Foreground | NamedColor::BrightForeground => {
                let d = grid::DEFAULT_FG;
                [d[0], d[1], d[2]]
            }
            NamedColor::Background => {
                let d = grid::DEFAULT_BG;
                [d[0], d[1], d[2]]
            }
            NamedColor::DimForeground => [0x9a, 0xa0, 0xaa],
            n if (n as usize) < 16 => indexed(n as u8),
            n if (n as usize) >= NamedColor::DimBlack as usize && (n as usize) <= NamedColor::DimWhite as usize => {
                let base = indexed((n as usize - NamedColor::DimBlack as usize) as u8);
                [base[0] * 2 / 3, base[1] * 2 / 3, base[2] * 2 / 3]
            }
            _ => {
                let d = if is_fg { grid::DEFAULT_FG } else { grid::DEFAULT_BG };
                [d[0], d[1], d[2]]
            }
        },
    };
    [rgb[0], rgb[1], rgb[2], 0xff]
}

pub fn showcase_ansi(cols: usize) -> String {
    let mut s = String::new();
    let nl = "\r\n";
    s += "\x1b[1;38;2;136;192;208m Sotty render-proto\x1b[0m · Rust + wgpu 30 + cosmic-text 0.19 · 单 draw call 实例化渲染";
    s += nl;
    s += nl;
    s += " ASCII : The quick brown fox jumps over the lazy dog 0123456789";
    s += nl;
    s += " 符号  : {}[]()<>  => -> != === <= >= :: |> ~~ @#$%^&*_+-=/\\|;:'\",.?`";
    s += nl;
    // 16 色
    s += " 16色  : ";
    for i in 0..8 {
        s += &format!("\x1b[3{i}m█\x1b[0m\x1b[9{i}m█\x1b[0m ");
    }
    for i in 0..8 {
        s += &format!("\x1b[4{i}m \x1b[0m\x1b[10{i}m \x1b[0m");
    }
    s += nl;
    // 256 色
    s += " 256色 : ";
    for i in 16..88u32 {
        s += &format!("\x1b[48;5;{i}m \x1b[0m");
    }
    s += nl;
    s += "         ";
    for i in 88..160u32 {
        s += &format!("\x1b[48;5;{i}m \x1b[0m");
    }
    s += nl;
    s += "         ";
    for i in 160..232u32 {
        s += &format!("\x1b[48;5;{i}m \x1b[0m");
    }
    s += nl;
    s += "  灰阶 : ";
    for i in 232..256u32 {
        s += &format!("\x1b[48;5;{i}m   \x1b[0m");
    }
    s += nl;
    // truecolor 渐变
    s += " 真彩色: ";
    let n = (cols - 10).min(90);
    for i in 0..n {
        let t = i as f32 / n as f32;
        let r = (255.0 * (1.0 - t)) as u8;
        let g = (255.0 * (1.0 - (2.0 * t - 1.0).abs())) as u8;
        let b = (255.0 * t) as u8;
        s += &format!("\x1b[48;2;{r};{g};{b}m\x1b[38;2;{};{};{}m▀\x1b[0m", 255 - r, 255 - g, 255 - b);
    }
    s += nl;
    s += " 文字色: ";
    for (i, w) in "truecolor foreground gradient 前景色渐变".chars().enumerate() {
        let t = i as f32 / 40.0;
        s += &format!("\x1b[38;2;{};{};{}m{w}", (255.0 * t) as u8, 180, (255.0 * (1.0 - t)) as u8);
    }
    s += "\x1b[0m";
    s += nl;
    s += nl;
    s += " 样式  : 常规 Regular \x1b[1m粗体 Bold\x1b[0m  \x1b[3m斜体 Italic\x1b[0m  \x1b[1;3m粗斜 BoldItalic\x1b[0m \x1b[2m暗 Dim\x1b[0m  \x1b[7m 反显 Inverse \x1b[0m  \x1b[4m下划线\x1b[0m(未实现)";
    s += nl;
    s += nl;
    s += " 中文  : 终端里的宽字符应该正好占两格，标点符号也是：，。！？「」";
    s += nl;
    s += " 对齐  : |中|文|宽|字|符|对|齐|测|试|";
    s += nl;
    s += "         |ab|cd|ef|gh|ij|kl|mn|op|qr|";
    s += nl;
    s += " 日韩  : 日本語のテキスト・カタカナ  한국어 텍스트 렌더링";
    s += nl;
    s += " Emoji : 😀 🚀 🦀 🔥 ✨ 👍 🎉 🐙 🌊 🍣 🐱 🌈 💡 📦 🧪";
    s += nl;
    s += "         |😀|🚀|🦀|🔥|✨|👍|🎉|🐙|";
    s += nl;
    s += "         |ab|cd|ef|gh|ij|kl|mn|op|";
    s += nl;
    s += " 制表符: ┌──────┬──────┐ ╭──────╮ ━━━ ═══  █▓▒░ ▀▄▌▐ ⣿⡇ ←↑→↓ ✓✗ λ∑∞≠≤";
    s += nl;
    s += "         │ cell │ grid │ │ 圆角 │";
    s += nl;
    s += "         └──────┴──────┘ ╰──────╯";
    s += nl;
    s += nl;
    s += "\x1b[38;5;244m $ \x1b[0m\x1b[32mgit\x1b[0m diff --stat";
    s += nl;
    s += "   crates/sotty-render/src/lib.rs | 42 \x1b[32m++++++++++\x1b[31m-----\x1b[0m";
    s += nl;
    s += "\x1b[38;5;244m $ \x1b[0m\x1b[32mls\x1b[0m -la";
    s += nl;
    s += "   \x1b[1;34msrc\x1b[0m/  \x1b[1;34mtarget\x1b[0m/  Cargo.toml  \x1b[1;32mrun.sh\x1b[0m*  screenshot.png  \x1b[4;36mREADME\x1b[0m";
    s += nl;
    s += "\x1b[38;5;244m $ \x1b[0m\x1b[48;2;76;86;106m \x1b[0m";
    s
}

/// 把 alacritty Term 当前屏幕转成 Grid
pub fn term_to_grid<T>(term: &Term<T>, grid: &mut Grid) {
    let colors = term.colors();
    let g = term.grid();
    for r in 0..grid.rows {
        let row = grid.row_mut(r);
        for (c, out) in row.iter_mut().enumerate() {
            let cell = &g[Point::new(Line(r as i32), Column(c))];
            let mut fg = resolve(cell.fg, colors, true);
            let mut bg = resolve(cell.bg, colors, false);
            if cell.flags.contains(Flags::DIM) {
                for v in &mut fg[..3] {
                    *v = (*v as u16 * 2 / 3) as u8;
                }
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let mut flags = 0u8;
            if cell.flags.contains(Flags::BOLD) {
                flags |= grid::BOLD;
            }
            if cell.flags.contains(Flags::ITALIC) {
                flags |= grid::ITALIC;
            }
            if cell.flags.contains(Flags::WIDE_CHAR) {
                flags |= grid::WIDE;
            }
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                flags |= grid::SPACER;
            }
            let ch = if cell.flags.contains(Flags::HIDDEN) { ' ' } else { cell.c };
            *out = Cell { ch, fg, bg, flags };
        }
    }
}

pub fn build_showcase(cols: usize, rows: usize) -> (Grid, std::time::Duration, std::time::Duration) {
    let t0 = std::time::Instant::now();
    let mut term = Term::new(Config::default(), &TermSize::new(cols, rows), VoidListener);
    let mut parser: Processor<StdSyncHandler> = Processor::new();
    parser.advance(&mut term, showcase_ansi(cols).as_bytes());
    let parse = t0.elapsed();
    let mut grid = Grid::new(cols, rows);
    let t1 = std::time::Instant::now();
    term_to_grid(&term, &mut grid);
    (grid, parse, t1.elapsed())
}
