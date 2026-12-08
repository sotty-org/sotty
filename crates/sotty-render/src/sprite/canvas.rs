//! 程序化字形的画布：一张 8 bit coverage 位图，四周各留 1/4 格的余量，坐标原点是 cell 左上角
//! （可以画到负坐标或超出 cell，比如斜线要跨格衔接）。整数矩形直接写像素，曲线和斜线用 tiny-skia
//! 抗锯齿。接口和移植来的 sprite 绘制代码（block、box_drawing 等）所用的上游画布一致，方便对照移植；实现是 Sotty 自己写的。

use tiny_skia::{FillRule, LineCap, Mask, Path, PathBuilder, Stroke, Transform};

use crate::font::{GlyphKind, RasterOutput};

pub(crate) struct Canvas {
    pub height: u32,
    pub pad_x: u32,
    pub pad_y: u32,
    stride: u32,
    pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Canvas {
        let (pad_x, pad_y) = (width / 4, height / 4);
        let stride = width + 2 * pad_x;
        let rows = height + 2 * pad_y;
        Canvas {
            height,
            pad_x,
            pad_y,
            stride,
            pixels: vec![0; (stride * rows) as usize],
        }
    }

    fn rows(&self) -> u32 {
        self.height + 2 * self.pad_y
    }

    /// 填充 [x0, x1) × [y0, y1)，坐标相对 cell 左上角，超出画布的部分裁掉。覆盖原值（不混合）。
    pub fn fill_box(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, value: u8) {
        let clamp = |v: i32, pad: u32, max: u32| (v + pad as i32).clamp(0, max as i32) as u32;
        let (x0, x1) = (
            clamp(x0, self.pad_x, self.stride),
            clamp(x1, self.pad_x, self.stride),
        );
        let (y0, y1) = (
            clamp(y0, self.pad_y, self.rows()),
            clamp(y1, self.pad_y, self.rows()),
        );
        // 空区间（比如 1 像素宽的格子算出来 x1 < x0）直接返回，否则切片越界
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        for y in y0..y1 {
            let row = (y * self.stride) as usize;
            self.pixels[row + x0 as usize..row + x1 as usize].fill(value);
        }
    }

    /// 用 tiny-skia 抗锯齿填充路径，和已有内容取最大值
    pub fn fill_path(&mut self, path: &Path) {
        let Some(mut mask) = Mask::new(self.stride, self.rows()) else {
            return;
        };
        let t = Transform::from_translate(self.pad_x as f32, self.pad_y as f32);
        mask.fill_path(path, FillRule::Winding, true, t);
        for (dst, &src) in self.pixels.iter_mut().zip(mask.data()) {
            *dst = (*dst).max(src);
        }
    }

    pub fn stroke_path(&mut self, path: &Path, width: f32, cap: LineCap) {
        let stroke = Stroke {
            width,
            line_cap: cap,
            ..Stroke::default()
        };
        if let Some(outline) = path.stroke(&stroke, 1.0) {
            self.fill_path(&outline);
        }
    }

    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32) {
        let mut pb = PathBuilder::new();
        pb.move_to(x0, y0);
        pb.line_to(x1, y1);
        if let Some(p) = pb.finish() {
            self.stroke_path(&p, width, LineCap::Butt);
        }
    }

    pub fn triangle(&mut self, p: [(f32, f32); 3]) {
        let mut pb = PathBuilder::new();
        pb.move_to(p[0].0, p[0].1);
        pb.line_to(p[1].0, p[1].1);
        pb.line_to(p[2].0, p[2].1);
        pb.close();
        if let Some(path) = pb.finish() {
            self.fill_path(&path);
        }
    }

    /// 清掉格子外面（余量里）的像素。圆角这类贴着边缘结束的笔画，抗锯齿会伸出格子 1 px，
    /// 旁边是空格时能看到一个淡点
    pub fn clip_to_cell(&mut self, width: u32) {
        let (x0, x1) = (self.pad_x as usize, (self.pad_x + width) as usize);
        let (y0, y1) = (self.pad_y as usize, (self.pad_y + self.height) as usize);
        let stride = self.stride as usize;
        for (y, row) in self.pixels.chunks_exact_mut(stride).enumerate() {
            if y < y0 || y >= y1 {
                row.fill(0);
            } else {
                row[..x0.min(stride)].fill(0);
                row[x1.min(stride)..].fill(0);
            }
        }
    }

    /// 左右翻转整张画布（以 cell 中线为轴）
    pub fn flip_horizontal(&mut self) {
        if self.stride == 0 {
            return;
        }
        for row in self.pixels.chunks_exact_mut(self.stride as usize) {
            row.reverse();
        }
    }

    /// 裁掉四周的空白，输出位图。offset 相对 cell 左上角。
    pub fn finish(self) -> RasterOutput {
        let (w, h) = (self.stride as usize, self.rows() as usize);
        let at = |x: usize, y: usize| self.pixels[y * w + x];
        let rows: Vec<usize> = (0..h).filter(|&y| (0..w).any(|x| at(x, y) != 0)).collect();
        let (Some(&top), Some(&bottom)) = (rows.first(), rows.last()) else {
            return RasterOutput::default();
        };
        let cols: Vec<usize> = (0..w)
            .filter(|&x| (top..=bottom).any(|y| at(x, y) != 0))
            .collect();
        let (left, right) = (cols[0], *cols.last().unwrap());
        let (ow, oh) = (right - left + 1, bottom - top + 1);
        let mut pixels = Vec::with_capacity(ow * oh);
        for y in top..=bottom {
            pixels.extend_from_slice(&self.pixels[y * w + left..y * w + right + 1]);
        }
        RasterOutput {
            kind: Some(GlyphKind::Mask),
            width: ow as u16,
            height: oh as u16,
            offset: [
                left as i16 - self.pad_x as i16,
                top as i16 - self.pad_y as i16,
            ],
            pixels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_is_trimmed_and_offset_from_cell_origin() {
        let mut c = Canvas::new(10, 20);
        c.fill_box(2, 3, 5, 7, 255);
        let out = c.finish();
        assert_eq!((out.width, out.height, out.offset), (3, 4, [2, 3]));
        assert!(out.pixels.iter().all(|&p| p == 255));
    }

    #[test]
    fn can_draw_outside_cell_into_padding() {
        let mut c = Canvas::new(8, 16);
        c.fill_box(-1, -1, 9, 0, 255);
        let out = c.finish();
        assert_eq!(out.offset, [-1, -1]);
        assert_eq!(out.width, 10);
    }

    #[test]
    fn inverted_box_is_ignored() {
        // 复查 #2：1 像素宽的格子会算出 x1 < x0，之前切片越界 panic
        let mut c = Canvas::new(1, 2);
        c.fill_box(1, 0, 0, 2, 255);
        c.fill_box(0, 2, 1, 1, 255);
        assert!(c.finish().is_empty());
    }

    #[test]
    fn empty_canvas_is_empty() {
        assert!(Canvas::new(8, 16).finish().is_empty());
    }
}
