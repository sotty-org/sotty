//! Braille Patterns | U+2800...U+28FF
//!
//! 移植自 Ghostty `src/font/sprite/draw/braille.zig`
//! （https://github.com/ghostty-org/ghostty ，commit 765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb）。
//! Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. MIT 许可，全文见 crate 根目录的 `LICENSE-ghostty`。
//! Zig 翻译成 Rust；和上游不同的地方标了 `Sotty:`。

use super::canvas::Canvas;

/// 码点低 8 位的含义（与 Unicode 的位序一致）：
/// 左列从上到下是位 0、1、2、6，右列从上到下是位 3、4、5、7
const LEFT: [u32; 4] = [0, 1, 2, 6];
const RIGHT: [u32; 4] = [3, 4, 5, 7];

pub(super) fn draw(cp: u32, c: &mut Canvas, width: u32, height: u32) {
    let (wi, hi) = (width as i32, height as i32);
    let mut w = (width / 4).min(height / 8) as i32;
    let mut x_spacing = (width / 4) as i32;
    let mut y_spacing = (height / 8) as i32;
    let mut x_margin = x_spacing.div_euclid(2);
    let mut y_margin = y_spacing.div_euclid(2);
    let mut x_left = wi - 2 * x_margin - x_spacing - 2 * w;
    let mut y_left = hi - 2 * y_margin - 3 * y_spacing - 4 * w;

    // 先尽量保证点的大小不为 0
    if x_left >= 2 && y_left >= 4 && w == 0 {
        w += 1;
        x_left -= 2;
        y_left -= 4;
    }
    // 其次让边距不为 0
    if x_left >= 2 && x_margin == 0 {
        x_margin = 1;
        x_left -= 2;
    }
    if y_left >= 2 && y_margin == 0 {
        y_margin = 1;
        y_left -= 2;
    }
    // 再加大点间距
    if x_left >= 1 {
        x_spacing += 1;
        x_left -= 1;
    }
    if y_left >= 3 {
        y_spacing += 1;
        y_left -= 3;
    }
    // 再加大边距
    if x_left >= 2 {
        x_margin += 1;
        x_left -= 2;
    }
    if y_left >= 2 {
        y_margin += 1;
        y_left -= 2;
    }
    // 最后加大点
    if x_left >= 2 && y_left >= 4 {
        w += 1;
    }

    let x = [x_margin, x_margin + w + x_spacing];
    let y = [
        y_margin,
        y_margin + w + y_spacing,
        y_margin + 2 * (w + y_spacing),
        y_margin + 3 * (w + y_spacing),
    ];
    let bits = cp & 0xff;
    for (col, positions) in [LEFT, RIGHT].iter().enumerate() {
        for (row, bit) in positions.iter().enumerate() {
            if bits & (1 << bit) != 0 {
                c.fill_box(x[col], y[row], x[col] + w, y[row] + w, 255);
            }
        }
    }
}
