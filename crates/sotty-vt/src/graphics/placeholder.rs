//! kitty 的 Unicode placeholder：U+10EEEE 加变音符，换算成 `ImagePlacement`。
//!
//! 一个 placeholder 格子的含义（按 kitty 协议规范）：
//! - 前景色是图片 id 的低 24 位：256 色时就是色号，真彩色时是 (r<<16)|(g<<8)|b；
//! - 下划线颜色是摆放 id，编码方式同上；
//! - 第 1 个变音符是行号，第 2 个是列号，第 3 个是图片 id 的最高 8 位；
//! - 变音符可以省略：沿用同一行前一个 placeholder（同一张图、同一个摆放），列号加一。
//!
//! 图片按宽高比缩放、居中放进虚拟摆放（U=1）的 cols × rows 格里，每个格子显示其中对应的一块。

use std::sync::Arc;

use sotty_core::{Color, ColorKind, ImageData, ImagePlacement, PixelRect};

use super::diacritics;

pub(crate) const PLACEHOLDER: char = '\u{10EEEE}';

/// 一个 placeholder 格子解出来的信息。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cell {
    pub(crate) image_id: u32,
    pub(crate) placement_id: u32,
    pub(crate) row: u32,
    pub(crate) col: u32,
}

fn color_value(c: Color) -> Option<u32> {
    match c.kind() {
        ColorKind::Default => None,
        ColorKind::Indexed(i) => Some(i as u32),
        ColorKind::Rgb(rgb) => Some((rgb.r as u32) << 16 | (rgb.g as u32) << 8 | rgb.b as u32),
    }
}

/// 解一个 placeholder 格子。`extra` 是首码点之后的码点（变音符），`prev` 是同一行前一个 placeholder 格子。
pub(crate) fn decode(fg: Color, underline: Color, extra: &str, prev: Option<Cell>) -> Option<Cell> {
    let low = color_value(fg)?;
    let placement_id = color_value(underline).unwrap_or(0);
    let mut marks = extra.chars().map(diacritics::value);
    let row = marks.next().flatten();
    let col = marks.next().flatten();
    let msb = marks.next().flatten();
    // 和前一格是同一张图（低 24 位和摆放 id 相同）时，省略的变音符都沿用前一格，包括 id 的最高 8 位。
    let continues =
        prev.filter(|p| p.image_id & 0xff_ffff == low && p.placement_id == placement_id);
    let image_id = match (msb, continues) {
        (Some(m), _) => low | m << 24,
        (None, Some(p)) => p.image_id,
        (None, None) => low,
    };
    let (row, col) = match (row, col, continues) {
        (Some(r), Some(c), _) => (r, c),
        // 只有行号：同一行、同一张图的前一格存在且行号相同，就接着列号。
        (Some(r), None, Some(p)) if p.row == r => (r, p.col + 1),
        (Some(r), None, _) => (r, 0),
        (None, _, Some(p)) => (p.row, p.col + 1),
        (None, _, None) => (0, 0),
    };
    Some(Cell {
        image_id,
        placement_id,
        row,
        col,
    })
}

/// 一段连续的 placeholder（同一行、同一张图，列号连续）：在视口 (`view_row`, `view_col`) 起，
/// 对应虚拟摆放网格第 `grid_row` 行、第 `grid_col`.. 列，共 `n` 格。
pub(crate) struct Run {
    pub(crate) view_row: i32,
    pub(crate) view_col: i32,
    pub(crate) grid_row: u32,
    pub(crate) grid_col: u32,
    pub(crate) n: u32,
}

/// 把一段 placeholder 换算成摆放。图片缩放、居中放进 `grid` 格（列, 行）里；
/// 这一段落在图片外面（比如左右留白）时返回 None。
pub(crate) fn placement(
    image: &Arc<ImageData>,
    grid: (u16, u16),
    z: i32,
    run: &Run,
    cell_px: (u16, u16),
) -> Option<ImagePlacement> {
    let (cw, ch) = (cell_px.0.max(1) as f64, cell_px.1.max(1) as f64);
    let (box_w, box_h) = (grid.0 as f64 * cw, grid.1 as f64 * ch);
    let (iw, ih) = (image.width.max(1) as f64, image.height.max(1) as f64);
    let scale = (box_w / iw).min(box_h / ih);
    let (dw, dh) = (iw * scale, ih * scale);
    let (ox, oy) = ((box_w - dw) / 2.0, (box_h - dh) / 2.0);
    // 这一段在虚拟摆放里的范围，和图片实际显示的范围求交。
    let (rx0, ry0) = (run.grid_col as f64 * cw, run.grid_row as f64 * ch);
    let (rx1, ry1) = (rx0 + run.n as f64 * cw, ry0 + ch);
    let (x0, y0, x1, y1) = (rx0.max(ox), ry0.max(oy), rx1.min(ox + dw), ry1.min(oy + dh));
    if x1 - x0 < 0.5 || y1 - y0 < 0.5 {
        return None;
    }
    let src = PixelRect {
        x: ((x0 - ox) / scale).round() as u32,
        y: ((y0 - oy) / scale).round() as u32,
        width: (((x1 - x0) / scale).round() as u32).max(1),
        height: (((y1 - y0) / scale).round() as u32).max(1),
    };
    let src = PixelRect {
        x: src.x.min(image.width.saturating_sub(1)),
        y: src.y.min(image.height.saturating_sub(1)),
        width: src
            .width
            .min(image.width - src.x.min(image.width.saturating_sub(1))),
        height: src
            .height
            .min(image.height - src.y.min(image.height.saturating_sub(1))),
    };
    Some(ImagePlacement {
        image: image.clone(),
        row: run.view_row,
        col: run.view_col,
        offset_px: ((x0 - rx0).round() as u16, (y0 - ry0).round() as u16),
        size_px: ((x1 - x0).round() as u32, (y1 - y0).round() as u32),
        cols: run.n.min(u16::MAX as u32) as u16,
        rows: 1,
        src,
        layer: super::layer(z),
        z,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sotty_core::{ImageFormat, ImageId, Rgb};

    fn mark(n: usize) -> char {
        char::from_u32(diacritics::DIACRITICS[n]).unwrap()
    }

    #[test]
    fn decode_ids_and_inference() {
        let fg = Color::rgb(Rgb::new(0, 1, 2));
        let extra: String = [mark(3), mark(5), mark(1)].iter().collect();
        let c = decode(fg, Color::indexed(9), &extra, None).unwrap();
        assert_eq!(
            c,
            Cell {
                image_id: 1 << 24 | 0x0102,
                placement_id: 9,
                row: 3,
                col: 5
            }
        );
        // 省略变音符：接着前一格。
        let next = decode(fg, Color::indexed(9), "", Some(c)).unwrap();
        assert_eq!((next.row, next.col), (3, 6));
        // 256 色的图片 id。
        assert_eq!(
            decode(Color::indexed(42), Color::DEFAULT, "", None)
                .unwrap()
                .image_id,
            42
        );
        assert_eq!(
            decode(Color::DEFAULT, Color::DEFAULT, "", None),
            None,
            "默认前景色不是合法的图片 id"
        );
    }

    fn image(w: u32, h: u32) -> Arc<ImageData> {
        Arc::new(ImageData {
            id: ImageId(1),
            format: ImageFormat::Rgba,
            width: w,
            height: h,
            data: vec![0; (w * h * 4) as usize].into(),
        })
    }

    #[test]
    fn runs_map_to_image_slices() {
        // 20×10 的图放进 4 列 × 1 行、每格 10×10：横向正好铺满，上下各留 0。
        let img = image(40, 10);
        let run = Run {
            view_row: 2,
            view_col: 3,
            grid_row: 0,
            grid_col: 1,
            n: 2,
        };
        let p = placement(&img, (4, 1), 0, &run, (10, 10)).unwrap();
        assert_eq!(
            (p.src.x, p.src.width, p.size_px, p.offset_px, p.cols),
            (10, 20, (20, 10), (0, 0), 2)
        );
        // 方图放进 4×1：缩放后居中，只占中间 1 格，两边是空的。
        let sq = image(100, 100);
        let left = Run {
            view_row: 0,
            view_col: 0,
            grid_row: 0,
            grid_col: 0,
            n: 1,
        };
        assert!(placement(&sq, (4, 1), 0, &left, (10, 10)).is_none());
        let mid = Run {
            view_row: 0,
            view_col: 1,
            grid_row: 0,
            grid_col: 1,
            n: 2,
        };
        let p = placement(&sq, (4, 1), 0, &mid, (10, 10)).unwrap();
        assert_eq!(
            (p.offset_px, p.size_px, p.src.width),
            ((5, 0), (10, 10), 100)
        );
    }
}
