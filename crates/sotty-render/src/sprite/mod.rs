//! 程序化字形（sprite）：框线、块元素、盲文、powerline、下划线、占位块。
//! 这些码点在查字体之前截走，CPU 画进 mask 位图，和普通字形走同一个图集、同一个 draw call。
//! 位图正好按格子尺寸画，上下左右相邻的格子能接上。设计见 §5.4、§5.7。

mod block;
mod box_drawing;
mod braille;
mod canvas;
mod powerline;
mod underline;

use sotty_core::UnderlineStyle;

use crate::font::{CellMetrics, RasterOutput};
use canvas::Canvas;

/// 画 sprite 用的度量，单位是物理像素。cell_w 已经乘上了占的格数。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Metrics {
    pub cell_w: u32,
    pub cell_h: u32,
    pub box_thickness: u32,
    pub underline_pos: u32,
    pub underline_thickness: u32,
    pub baseline: u32,
}

impl Metrics {
    fn new(m: &CellMetrics, span: u8) -> Metrics {
        Metrics {
            cell_w: m.cell_w as u32 * span.max(1) as u32,
            cell_h: m.cell_h as u32,
            box_thickness: (m.box_thickness as u32).max(1),
            underline_pos: m.underline_pos as u32,
            underline_thickness: (m.underline_thickness as u32).max(1),
            baseline: m.baseline as u32,
        }
    }
}

/// 不对应码点的特殊字形
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Special {
    Underline(UnderlineStyle),
    /// 字形还在 worker 里光栅化时画的占位块（§4.2）
    Placeholder,
}

impl Special {
    pub fn id(self) -> u32 {
        match self {
            Special::Underline(s) => s as u32,
            Special::Placeholder => 16,
        }
    }

    pub fn from_id(id: u32) -> Option<Special> {
        Some(match id {
            0 => Special::Underline(UnderlineStyle::None),
            1 => Special::Underline(UnderlineStyle::Single),
            2 => Special::Underline(UnderlineStyle::Double),
            3 => Special::Underline(UnderlineStyle::Curly),
            4 => Special::Underline(UnderlineStyle::Dotted),
            5 => Special::Underline(UnderlineStyle::Dashed),
            16 => Special::Placeholder,
            _ => return None,
        })
    }
}

/// 这个码点由程序绘制，不查字体
pub(crate) fn covers(c: char) -> bool {
    matches!(c as u32, 0x2500..=0x259f | 0x2800..=0x28ff | 0xe0b0..=0xe0bf)
}

pub(crate) fn draw_char(c: char, span: u8, m: &CellMetrics) -> RasterOutput {
    let m = Metrics::new(m, span);
    let mut canvas = Canvas::new(m.cell_w, m.cell_h);
    let cp = c as u32;
    match cp {
        0x2500..=0x257f => box_drawing::draw(cp, &mut canvas, &m),
        0x2580..=0x259f => block::draw(cp, &mut canvas, &m),
        0x2800..=0x28ff => braille::draw(cp, &mut canvas, m.cell_w, m.cell_h),
        0xe0b0..=0xe0bf => powerline::draw(cp, &mut canvas, m.cell_w, m.cell_h, &m),
        _ => {}
    }
    canvas.finish()
}

pub(crate) fn draw_special(s: Special, span: u8, m: &CellMetrics) -> RasterOutput {
    let m = Metrics::new(m, span);
    let mut canvas = Canvas::new(m.cell_w, m.cell_h);
    match s {
        Special::Underline(style) => underline::draw(style, &mut canvas, m.cell_w, m.cell_h, &m),
        Special::Placeholder => {
            // 前景色 20% 的块，大致是小写字母的高度，左右各留 1 px，相邻的占位块不会连成一片
            let top = m.baseline.saturating_sub(m.cell_h * 9 / 20);
            canvas.fill_box(1, top as i32, m.cell_w as i32 - 1, m.baseline as i32, 0x33);
        }
    }
    canvas.finish()
}

#[cfg(test)]
mod tests;
