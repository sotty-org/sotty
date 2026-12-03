//! Powerline | U+E0B0...U+E0BF
//!
//! 移植自 Ghostty `src/font/sprite/draw/powerline.zig`
//! （https://github.com/ghostty-org/ghostty ，commit 765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb）。
//! Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. MIT 许可，全文见 crate 根目录的 `LICENSE-ghostty`。
//! Zig 翻译成 Rust；和上游不同的地方标了 `Sotty:`。上游还实现了 E0D2、E0D4，第一版没有移植。

use tiny_skia::{LineCap, PathBuilder};

use super::Metrics;
use super::box_drawing::{self, Thickness};
use super::canvas::Canvas;

/// 用三次贝塞尔近似四分之一圆弧的系数
const ARC: f32 = (std::f32::consts::SQRT_2 - 1.0) * 4.0 / 3.0;

pub(super) fn draw(cp: u32, c: &mut Canvas, width: u32, height: u32, m: &Metrics) {
    let (w, h) = (width as f32, height as f32);
    match cp {
        0xe0b0 => c.triangle([(0.0, 0.0), (w, h / 2.0), (0.0, h)]),
        0xe0b1 => chevron(c, w, h, m),
        0xe0b2 => c.triangle([(w, 0.0), (0.0, h / 2.0), (w, h)]),
        0xe0b3 => {
            chevron(c, w, h, m);
            c.flip_horizontal();
        }
        0xe0b4 => half_circle(c, w, h),
        0xe0b5 => half_circle_outline(c, w, h, m),
        0xe0b6 => {
            half_circle(c, w, h);
            c.flip_horizontal();
        }
        0xe0b7 => {
            half_circle_outline(c, w, h, m);
            c.flip_horizontal();
        }
        0xe0b8 => c.triangle([(0.0, 0.0), (w, h), (0.0, h)]),
        0xe0b9 | 0xe0bf => box_drawing::diagonal_upper_left_to_lower_right(c, m),
        0xe0ba => c.triangle([(w, 0.0), (w, h), (0.0, h)]),
        0xe0bb | 0xe0bd => box_drawing::diagonal_upper_right_to_lower_left(c, m),
        0xe0bc => c.triangle([(0.0, 0.0), (w, 0.0), (0.0, h)]),
        0xe0be => c.triangle([(0.0, 0.0), (w, 0.0), (w, h)]),
        _ => {}
    }
}

fn chevron(c: &mut Canvas, w: f32, h: f32, m: &Metrics) {
    let mut pb = PathBuilder::new();
    pb.move_to(0.0, 0.0);
    pb.line_to(w, h / 2.0);
    pb.line_to(0.0, h);
    if let Some(p) = pb.finish() {
        c.stroke_path(
            &p,
            Thickness::Light.height(m.box_thickness) as f32,
            LineCap::Butt,
        );
    }
}

fn half_circle_path(w: f32, h: f32, inset: f32, close: bool) -> Option<tiny_skia::Path> {
    let r = w.min(h / 2.0) - inset;
    let mut pb = PathBuilder::new();
    pb.move_to(0.0, inset);
    pb.cubic_to(r * ARC, inset, r, inset + r - r * ARC, r, inset + r);
    pb.line_to(r, h - inset - r);
    pb.cubic_to(
        r,
        h - inset - r + r * ARC,
        r * ARC,
        h - inset,
        0.0,
        h - inset,
    );
    if close {
        pb.close();
    }
    pb.finish()
}

fn half_circle(c: &mut Canvas, w: f32, h: f32) {
    if let Some(p) = half_circle_path(w, h, 0.0, true) {
        c.fill_path(&p);
    }
}

/// Sotty: 上游用 z2d 的 innerStrokePath（只描在路径内侧）。tiny-skia 没有这个操作，
/// 这里把路径向内缩半个线宽再居中描边，效果相同。
fn half_circle_outline(c: &mut Canvas, w: f32, h: f32, m: &Metrics) {
    let t = m.box_thickness as f32;
    if let Some(p) = half_circle_path(w, h, t / 2.0, false) {
        c.stroke_path(&p, t, LineCap::Butt);
    }
}
