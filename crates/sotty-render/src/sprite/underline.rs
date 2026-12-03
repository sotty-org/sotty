//! 下划线的五种样式。
//!
//! 移植自 Ghostty `src/font/sprite/draw/special.zig` 的 underline 系列函数
//! （https://github.com/ghostty-org/ghostty ，commit 765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb）。
//! Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. MIT 许可，全文见 crate 根目录的 `LICENSE-ghostty`。
//! Zig 翻译成 Rust；和上游不同的地方标了 `Sotty:`。

use sotty_core::UnderlineStyle;
use tiny_skia::{LineCap, PathBuilder};

use super::Metrics;
use super::canvas::Canvas;

pub(super) fn draw(style: UnderlineStyle, c: &mut Canvas, width: u32, height: u32, m: &Metrics) {
    let (pos, thick) = (m.underline_pos, m.underline_thickness.max(1));
    // 可以画到 cell 下面一点，但不能超出画布（cell 下方还有 1/4 格的余量）
    let limit = |extra: u32| pos.min((height + c.pad_y).saturating_sub(extra));
    match style {
        UnderlineStyle::None => {}
        UnderlineStyle::Single => {
            let y = limit(thick) as i32;
            c.fill_box(0, y, width as i32, y + thick as i32, 255);
        }
        UnderlineStyle::Double => {
            // 一条在原位置上方、一条在下方，中间空出一条线的位置
            let y = limit(2 * thick) as i32;
            let t = thick as i32;
            c.fill_box(0, y - t, width as i32, y, 255);
            c.fill_box(0, y + t, width as i32, y + 2 * t, 255);
        }
        UnderlineStyle::Dotted => {
            let (w, h) = (width as f32, height as f32);
            let t = thick as f32;
            // 点的直径取 √2 倍线宽，不然点线显得太细
            let r = std::f32::consts::FRAC_1_SQRT_2 * t;
            let y = (pos as f32 + 0.5 * t).min(h + c.pad_y as f32 - r.ceil());
            let count = (w / (4.0 * r))
                .ceil()
                .min((w / (3.0 * r)).floor())
                .min((w / (2.0 * r + 1.0)).floor())
                .max(1.0);
            let mut pb = PathBuilder::new();
            let mut x = w / count / 2.0;
            for _ in 0..count as u32 {
                pb.push_circle(x, y, r);
                x += w / count;
            }
            if let Some(p) = pb.finish() {
                c.fill_path(&p);
            }
        }
        UnderlineStyle::Dashed => {
            let y = limit(thick) as i32;
            let dash = width / 3 + 1;
            let count = width / dash + 1;
            for i in (0..count).step_by(2) {
                let x = (i * dash) as i32;
                c.fill_box(x, y, x + dash as i32, y + thick as i32, 255);
            }
        }
        UnderlineStyle::Curly => {
            let (w, h) = (width as f32, height as f32);
            let t = thick as f32;
            let amplitude = w / std::f32::consts::PI;
            let top = (pos as f32).min(h + c.pad_y as f32 - amplitude - t);
            let bottom = top + amplitude;
            // 曲率系数，0.4 的波形比较平滑
            let k = 0.4;
            let center = 0.5 * w;
            // 一个周期正好一格，波峰在格子中央，相邻格子首尾相接
            let mut pb = PathBuilder::new();
            pb.move_to(0.0, bottom);
            pb.cubic_to(center * k, bottom, center - center * k, top, center, top);
            pb.cubic_to(center + center * k, top, w - center * k, bottom, w, bottom);
            if let Some(p) = pb.finish() {
                c.stroke_path(&p, t, LineCap::Round);
            }
        }
    }
}
