//! Block Elements | U+2580...U+259F
//!
//! 移植自 Ghostty `src/font/sprite/draw/block.zig` 和 `common.zig` 里的 `Fraction`
//! （https://github.com/ghostty-org/ghostty ，commit 765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb）。
//! Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. MIT 许可，全文见 crate 根目录的 `LICENSE-ghostty`。
//! Zig 翻译成 Rust；和上游不同的地方标了 `Sotty:`。

use super::Metrics;
use super::canvas::Canvas;

#[derive(Clone, Copy)]
enum Align {
    Upper,
    Lower,
    Left,
    Right,
}

const LIGHT: u8 = 0x40;
const MEDIUM: u8 = 0x80;
const DARK: u8 = 0xc0;
const ON: u8 = 0xff;

pub(super) fn draw(cp: u32, c: &mut Canvas, m: &Metrics) {
    use Align::*;
    // Sotty: 上游逐个码点写分支；这里把 1/8 递增的几段写成区间，数值与上游一致
    match cp {
        0x2580 => block(c, m, Upper, 1.0, 0.5),
        0x2581..=0x2587 => block(c, m, Lower, 1.0, (cp - 0x2580) as f64 / 8.0),
        0x2588 => full(c, m, ON),
        0x2589..=0x258f => block(c, m, Left, (0x2590 - cp) as f64 / 8.0, 1.0),
        0x2590 => block(c, m, Right, 0.5, 1.0),
        0x2591 => full(c, m, LIGHT),
        0x2592 => full(c, m, MEDIUM),
        0x2593 => full(c, m, DARK),
        0x2594 => block(c, m, Upper, 1.0, 0.125),
        0x2595 => block(c, m, Right, 0.125, 1.0),
        // 象限：tl, tr, bl, br
        0x2596 => quadrant(c, m, [false, false, true, false]),
        0x2597 => quadrant(c, m, [false, false, false, true]),
        0x2598 => quadrant(c, m, [true, false, false, false]),
        0x2599 => quadrant(c, m, [true, false, true, true]),
        0x259a => quadrant(c, m, [true, false, false, true]),
        0x259b => quadrant(c, m, [true, true, true, false]),
        0x259c => quadrant(c, m, [true, true, false, true]),
        0x259d => quadrant(c, m, [false, true, false, false]),
        0x259e => quadrant(c, m, [false, true, true, false]),
        0x259f => quadrant(c, m, [false, true, true, true]),
        _ => {}
    }
}

fn block(c: &mut Canvas, m: &Metrics, align: Align, width: f64, height: f64) {
    let w = (m.cell_w as f64 * width).round() as u32;
    let h = (m.cell_h as f64 * height).round() as u32;
    let x = match align {
        Align::Right => m.cell_w - w,
        Align::Upper | Align::Lower | Align::Left => 0,
    };
    let y = match align {
        Align::Lower => m.cell_h - h,
        Align::Upper | Align::Left | Align::Right => 0,
    };
    c.fill_box(x as i32, y as i32, (x + w) as i32, (y + h) as i32, ON);
}

fn full(c: &mut Canvas, m: &Metrics, shade: u8) {
    c.fill_box(0, 0, m.cell_w as i32, m.cell_h as i32, shade);
}

/// 起点坐标：从末端反算再取整，保证 [0, ½) 和 [½, 1) 两段加起来正好铺满（奇数尺寸时不留缝）
fn frac_min(f: f64, size: u32) -> i32 {
    let s = size as f64;
    (s - ((1.0 - f) * s).round()) as i32
}

fn frac_max(f: f64, size: u32) -> i32 {
    (f * size as f64).round() as i32
}

fn quadrant(c: &mut Canvas, m: &Metrics, q: [bool; 4]) {
    let (w, h) = (m.cell_w, m.cell_h);
    let mut fill = |x0: f64, x1: f64, y0: f64, y1: f64| {
        c.fill_box(
            frac_min(x0, w),
            frac_min(y0, h),
            frac_max(x1, w),
            frac_max(y1, h),
            ON,
        )
    };
    if q[0] {
        fill(0.0, 0.5, 0.0, 0.5);
    }
    if q[1] {
        fill(0.5, 1.0, 0.0, 0.5);
    }
    if q[2] {
        fill(0.0, 0.5, 0.5, 1.0);
    }
    if q[3] {
        fill(0.5, 1.0, 0.5, 1.0);
    }
}
