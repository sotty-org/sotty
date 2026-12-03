//! Box Drawing | U+2500...U+257F
//!
//! 移植自 Ghostty `src/font/sprite/draw/box.zig` 和 `common.zig`
//! （https://github.com/ghostty-org/ghostty ，commit 765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb）。
//! Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. MIT 许可，全文见 crate 根目录的 `LICENSE-ghostty`。
//! Zig 翻译成 Rust；和上游不同的地方标了 `Sotty:`。

use tiny_skia::{LineCap, PathBuilder};

use super::Metrics;
use super::canvas::Canvas;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Thickness {
    Light,
    Heavy,
}

impl Thickness {
    pub fn height(self, base: u32) -> u32 {
        match self {
            Thickness::Light => base,
            Thickness::Heavy => base * 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Style {
    #[default]
    None,
    Light,
    Heavy,
    Double,
}

/// 传统的交叉型框线：从中心到四条边各有一种线型
#[derive(Clone, Copy, Debug, Default)]
struct Lines {
    up: Style,
    right: Style,
    down: Style,
    left: Style,
}

#[derive(Clone, Copy)]
enum Corner {
    Tl,
    Tr,
    Bl,
    Br,
}

pub(super) fn draw(cp: u32, c: &mut Canvas, m: &Metrics) {
    use Style::{Double as D, Heavy as H, Light as L};
    let lines = |up, right, down, left| Lines {
        up,
        right,
        down,
        left,
    };
    const N: Style = Style::None;
    let light = Thickness::Light.height(m.box_thickness);
    let heavy = Thickness::Heavy.height(m.box_thickness);
    // Sotty: 上游逐个码点写 switch 分支；这里把交叉型字符整理成 (上, 右, 下, 左) 表，内容与上游一致
    let l = match cp {
        0x2500 => lines(N, L, N, L),
        0x2501 => lines(N, H, N, H),
        0x2502 => lines(L, N, L, N),
        0x2503 => lines(H, N, H, N),
        0x2504 => return dash_horizontal(c, m, 3, light, 4.max(light)),
        0x2505 => return dash_horizontal(c, m, 3, heavy, 4.max(light)),
        0x2506 => return dash_vertical(c, m, 3, light, 4.max(light)),
        0x2507 => return dash_vertical(c, m, 3, heavy, 4.max(light)),
        0x2508 => return dash_horizontal(c, m, 4, light, 4.max(light)),
        0x2509 => return dash_horizontal(c, m, 4, heavy, 4.max(light)),
        0x250a => return dash_vertical(c, m, 4, light, 4.max(light)),
        0x250b => return dash_vertical(c, m, 4, heavy, 4.max(light)),
        0x250c => lines(N, L, L, N),
        0x250d => lines(N, H, L, N),
        0x250e => lines(N, L, H, N),
        0x250f => lines(N, H, H, N),
        0x2510 => lines(N, N, L, L),
        0x2511 => lines(N, N, L, H),
        0x2512 => lines(N, N, H, L),
        0x2513 => lines(N, N, H, H),
        0x2514 => lines(L, L, N, N),
        0x2515 => lines(L, H, N, N),
        0x2516 => lines(H, L, N, N),
        0x2517 => lines(H, H, N, N),
        0x2518 => lines(L, N, N, L),
        0x2519 => lines(L, N, N, H),
        0x251a => lines(H, N, N, L),
        0x251b => lines(H, N, N, H),
        0x251c => lines(L, L, L, N),
        0x251d => lines(L, H, L, N),
        0x251e => lines(H, L, L, N),
        0x251f => lines(L, L, H, N),
        0x2520 => lines(H, L, H, N),
        0x2521 => lines(H, H, L, N),
        0x2522 => lines(L, H, H, N),
        0x2523 => lines(H, H, H, N),
        0x2524 => lines(L, N, L, L),
        0x2525 => lines(L, N, L, H),
        0x2526 => lines(H, N, L, L),
        0x2527 => lines(L, N, H, L),
        0x2528 => lines(H, N, H, L),
        0x2529 => lines(H, N, L, H),
        0x252a => lines(L, N, H, H),
        0x252b => lines(H, N, H, H),
        0x252c => lines(N, L, L, L),
        0x252d => lines(N, L, L, H),
        0x252e => lines(N, H, L, L),
        0x252f => lines(N, H, L, H),
        0x2530 => lines(N, L, H, L),
        0x2531 => lines(N, L, H, H),
        0x2532 => lines(N, H, H, L),
        0x2533 => lines(N, H, H, H),
        0x2534 => lines(L, L, N, L),
        0x2535 => lines(L, L, N, H),
        0x2536 => lines(L, H, N, L),
        0x2537 => lines(L, H, N, H),
        0x2538 => lines(H, L, N, L),
        0x2539 => lines(H, L, N, H),
        0x253a => lines(H, H, N, L),
        0x253b => lines(H, H, N, H),
        0x253c => lines(L, L, L, L),
        0x253d => lines(L, L, L, H),
        0x253e => lines(L, H, L, L),
        0x253f => lines(L, H, L, H),
        0x2540 => lines(H, L, L, L),
        0x2541 => lines(L, L, H, L),
        0x2542 => lines(H, L, H, L),
        0x2543 => lines(H, L, L, H),
        0x2544 => lines(H, H, L, L),
        0x2545 => lines(L, L, H, H),
        0x2546 => lines(L, H, H, L),
        0x2547 => lines(H, H, L, H),
        0x2548 => lines(L, H, H, H),
        0x2549 => lines(H, L, H, H),
        0x254a => lines(H, H, H, L),
        0x254b => lines(H, H, H, H),
        0x254c => return dash_horizontal(c, m, 2, light, light),
        0x254d => return dash_horizontal(c, m, 2, heavy, heavy),
        0x254e => return dash_vertical(c, m, 2, light, heavy),
        0x254f => return dash_vertical(c, m, 2, heavy, heavy),
        0x2550 => lines(N, D, N, D),
        0x2551 => lines(D, N, D, N),
        0x2552 => lines(N, D, L, N),
        0x2553 => lines(N, L, D, N),
        0x2554 => lines(N, D, D, N),
        0x2555 => lines(N, N, L, D),
        0x2556 => lines(N, N, D, L),
        0x2557 => lines(N, N, D, D),
        0x2558 => lines(L, D, N, N),
        0x2559 => lines(D, L, N, N),
        0x255a => lines(D, D, N, N),
        0x255b => lines(L, N, N, D),
        0x255c => lines(D, N, N, L),
        0x255d => lines(D, N, N, D),
        0x255e => lines(L, D, L, N),
        0x255f => lines(D, L, D, N),
        0x2560 => lines(D, D, D, N),
        0x2561 => lines(L, N, L, D),
        0x2562 => lines(D, N, D, L),
        0x2563 => lines(D, N, D, D),
        0x2564 => lines(N, D, L, D),
        0x2565 => lines(N, L, D, L),
        0x2566 => lines(N, D, D, D),
        0x2567 => lines(L, D, N, D),
        0x2568 => lines(D, L, N, L),
        0x2569 => lines(D, D, N, D),
        0x256a => lines(L, D, L, D),
        0x256b => lines(D, L, D, L),
        0x256c => lines(D, D, D, D),
        0x256d => return arc(c, m, Corner::Br),
        0x256e => return arc(c, m, Corner::Bl),
        0x256f => return arc(c, m, Corner::Tl),
        0x2570 => return arc(c, m, Corner::Tr),
        0x2571 => return diagonal_upper_right_to_lower_left(c, m),
        0x2572 => return diagonal_upper_left_to_lower_right(c, m),
        0x2573 => {
            diagonal_upper_right_to_lower_left(c, m);
            return diagonal_upper_left_to_lower_right(c, m);
        }
        0x2574 => lines(N, N, N, L),
        0x2575 => lines(L, N, N, N),
        0x2576 => lines(N, L, N, N),
        0x2577 => lines(N, N, L, N),
        0x2578 => lines(N, N, N, H),
        0x2579 => lines(H, N, N, N),
        0x257a => lines(N, H, N, N),
        0x257b => lines(N, N, H, N),
        0x257c => lines(N, H, N, L),
        0x257d => lines(L, N, H, N),
        0x257e => lines(N, L, N, H),
        0x257f => lines(H, N, L, N),
        _ => return,
    };
    lines_char(c, m, l);
}

fn lines_char(c: &mut Canvas, m: &Metrics, lines: Lines) {
    use Style::*;
    let (cw, ch) = (m.cell_w, m.cell_h);
    let light_px = Thickness::Light.height(m.box_thickness);
    let heavy_px = Thickness::Heavy.height(m.box_thickness);

    let h_light_top = ch.saturating_sub(light_px) / 2;
    let h_light_bottom = h_light_top + light_px;
    let h_heavy_top = ch.saturating_sub(heavy_px) / 2;
    let h_heavy_bottom = h_heavy_top + heavy_px;
    let h_double_top = h_light_top.saturating_sub(light_px);
    let h_double_bottom = h_light_bottom + light_px;

    let v_light_left = cw.saturating_sub(light_px) / 2;
    let v_light_right = v_light_left + light_px;
    let v_heavy_left = cw.saturating_sub(heavy_px) / 2;
    let v_heavy_right = v_heavy_left + heavy_px;
    let v_double_left = v_light_left.saturating_sub(light_px);
    let v_double_right = v_light_right + light_px;

    let up_bottom = if lines.left == Heavy || lines.right == Heavy {
        h_heavy_bottom
    } else if lines.left != lines.right || lines.down == lines.up {
        if lines.left == Double || lines.right == Double {
            h_double_bottom
        } else {
            h_light_bottom
        }
    } else if lines.left == None && lines.right == None {
        h_light_bottom
    } else {
        h_light_top
    };
    let down_top = if lines.left == Heavy || lines.right == Heavy {
        h_heavy_top
    } else if lines.left != lines.right || lines.up == lines.down {
        if lines.left == Double || lines.right == Double {
            h_double_top
        } else {
            h_light_top
        }
    } else if lines.left == None && lines.right == None {
        h_light_top
    } else {
        h_light_bottom
    };
    let left_right = if lines.up == Heavy || lines.down == Heavy {
        v_heavy_right
    } else if lines.up != lines.down || lines.left == lines.right {
        if lines.up == Double || lines.down == Double {
            v_double_right
        } else {
            v_light_right
        }
    } else if lines.up == None && lines.down == None {
        v_light_right
    } else {
        v_light_left
    };
    let right_left = if lines.up == Heavy || lines.down == Heavy {
        v_heavy_left
    } else if lines.up != lines.down || lines.right == lines.left {
        if lines.up == Double || lines.down == Double {
            v_double_left
        } else {
            v_light_left
        }
    } else if lines.up == None && lines.down == None {
        v_light_left
    } else {
        v_light_right
    };

    let mut b = |x0: u32, y0: u32, x1: u32, y1: u32| {
        c.fill_box(x0 as i32, y0 as i32, x1 as i32, y1 as i32, 255)
    };
    match lines.up {
        None => {}
        Light => b(v_light_left, 0, v_light_right, up_bottom),
        Heavy => b(v_heavy_left, 0, v_heavy_right, up_bottom),
        Double => {
            let left_bottom = if lines.left == Double {
                h_light_top
            } else {
                up_bottom
            };
            let right_bottom = if lines.right == Double {
                h_light_top
            } else {
                up_bottom
            };
            b(v_double_left, 0, v_light_left, left_bottom);
            b(v_light_right, 0, v_double_right, right_bottom);
        }
    }
    match lines.right {
        None => {}
        Light => b(right_left, h_light_top, cw, h_light_bottom),
        Heavy => b(right_left, h_heavy_top, cw, h_heavy_bottom),
        Double => {
            let top_left = if lines.up == Double {
                v_light_right
            } else {
                right_left
            };
            let bottom_left = if lines.down == Double {
                v_light_right
            } else {
                right_left
            };
            b(top_left, h_double_top, cw, h_light_top);
            b(bottom_left, h_light_bottom, cw, h_double_bottom);
        }
    }
    match lines.down {
        None => {}
        Light => b(v_light_left, down_top, v_light_right, ch),
        Heavy => b(v_heavy_left, down_top, v_heavy_right, ch),
        Double => {
            let left_top = if lines.left == Double {
                h_light_bottom
            } else {
                down_top
            };
            let right_top = if lines.right == Double {
                h_light_bottom
            } else {
                down_top
            };
            b(v_double_left, left_top, v_light_left, ch);
            b(v_light_right, right_top, v_double_right, ch);
        }
    }
    match lines.left {
        None => {}
        Light => b(0, h_light_top, left_right, h_light_bottom),
        Heavy => b(0, h_heavy_top, left_right, h_heavy_bottom),
        Double => {
            let top_right = if lines.up == Double {
                v_light_left
            } else {
                left_right
            };
            let bottom_right = if lines.down == Double {
                v_light_left
            } else {
                left_right
            };
            b(0, h_double_top, top_right, h_light_top);
            b(0, h_light_bottom, bottom_right, h_double_bottom);
        }
    }
}

pub(super) fn diagonal_upper_right_to_lower_left(c: &mut Canvas, m: &Metrics) {
    let (w, h) = (m.cell_w as f32, m.cell_h as f32);
    // 稍微越过角落一点，保持斜率不变，这样相邻格子的斜线能接上
    let sx = (w / h).min(1.0);
    let sy = (h / w).min(1.0);
    c.line(
        w + 0.5 * sx,
        -0.5 * sy,
        -0.5 * sx,
        h + 0.5 * sy,
        Thickness::Light.height(m.box_thickness) as f32,
    );
}

pub(super) fn diagonal_upper_left_to_lower_right(c: &mut Canvas, m: &Metrics) {
    let (w, h) = (m.cell_w as f32, m.cell_h as f32);
    let sx = (w / h).min(1.0);
    let sy = (h / w).min(1.0);
    c.line(
        -0.5 * sx,
        -0.5 * sy,
        w + 0.5 * sx,
        h + 0.5 * sy,
        Thickness::Light.height(m.box_thickness) as f32,
    );
}

fn arc(c: &mut Canvas, m: &Metrics, corner: Corner) {
    let thick = Thickness::Light.height(m.box_thickness);
    let (w, h, t) = (m.cell_w as f32, m.cell_h as f32, thick as f32);
    let cx = (m.cell_w.saturating_sub(thick) / 2) as f32 + t / 2.0;
    let cy = (m.cell_h.saturating_sub(thick) / 2) as f32 + t / 2.0;
    let r = w.min(h) / 2.0;
    // 中间控制点离中心的比例
    let s = 0.25;
    let mut pb = PathBuilder::new();
    match corner {
        Corner::Tl => {
            pb.move_to(cx, 0.0);
            pb.line_to(cx, cy - r);
            pb.cubic_to(cx, cy - s * r, cx - s * r, cy, cx - r, cy);
            pb.line_to(0.0, cy);
        }
        Corner::Tr => {
            pb.move_to(cx, 0.0);
            pb.line_to(cx, cy - r);
            pb.cubic_to(cx, cy - s * r, cx + s * r, cy, cx + r, cy);
            pb.line_to(w, cy);
        }
        Corner::Bl => {
            pb.move_to(cx, h);
            pb.line_to(cx, cy + r);
            pb.cubic_to(cx, cy + s * r, cx - s * r, cy, cx - r, cy);
            pb.line_to(0.0, cy);
        }
        Corner::Br => {
            pb.move_to(cx, h);
            pb.line_to(cx, cy + r);
            pb.cubic_to(cx, cy + s * r, cx + s * r, cy, cx + r, cy);
            pb.line_to(w, cy);
        }
    }
    if let Some(p) = pb.finish() {
        c.stroke_path(&p, t, LineCap::Butt);
    }
    // Sotty: 末端的抗锯齿会伸出格子 1 px（6×9 的 ╮ 外面最高 128），裁掉
    c.clip_to_cell(m.cell_w);
    // Sotty: 抗锯齿描边在格子边缘只有约 223，外面还有一圈约 32 的虚边，和 ─ │ 的实心 255 接不严。
    // 把圆角接触的两条边缘线改成和直线完全一样：线宽范围内 255，范围外清零。
    let (cw, ch) = (m.cell_w as i32, m.cell_h as i32);
    let (vl, ht) = (
        (m.cell_w.saturating_sub(thick) / 2) as i32,
        (m.cell_h.saturating_sub(thick) / 2) as i32,
    );
    let ti = thick as i32;
    let (up, left) = match corner {
        Corner::Tl => (true, true),
        Corner::Tr => (true, false),
        Corner::Bl => (false, true),
        Corner::Br => (false, false),
    };
    let y = if up { 0 } else { ch - 1 };
    c.fill_box(0, y, cw, y + 1, 0);
    c.fill_box(vl, y, vl + ti, y + 1, 255);
    let x = if left { 0 } else { cw - 1 };
    c.fill_box(x, 0, x + 1, ch, 0);
    c.fill_box(x, ht, x + 1, ht + ti, 255);
}

/// 水平虚线：平铺时虚线和间隔都均匀，左右各留半个间隔
fn dash_horizontal(c: &mut Canvas, m: &Metrics, count: u32, thick: u32, desired_gap: u32) {
    let w = m.cell_w;
    let gap_count = count;
    if w < count + gap_count {
        // 像素不够画虚线，退回实线
        let y = m.cell_h.saturating_sub(thick) / 2;
        return c.fill_box(0, y as i32, w as i32, (y + thick) as i32, 255);
    }
    let gap = desired_gap.min(w / (2 * count)) as i32;
    let total_dash = w as i32 - gap_count as i32 * gap;
    let dash = total_dash.div_euclid(count as i32);
    let mut extra = total_dash.rem_euclid(count as i32);
    let y = (m.cell_h.saturating_sub(thick) / 2) as i32;
    let mut x = gap.div_euclid(2);
    for _ in 0..count {
        let mut x1 = x + dash;
        if extra > 0 {
            extra -= 1;
            x1 += 1;
        }
        c.fill_box(x, y, x1, y + thick as i32, 255);
        x = x1 + gap;
    }
}

/// 竖直虚线：底部留一个完整的间隔，方便和上下的实线字符衔接
fn dash_vertical(c: &mut Canvas, m: &Metrics, count: u32, thick: u32, desired_gap: u32) {
    let h = m.cell_h;
    let gap_count = count;
    if h < count + gap_count {
        let x = m.cell_w.saturating_sub(thick) / 2;
        return c.fill_box(x as i32, 0, (x + thick) as i32, h as i32, 255);
    }
    let gap = desired_gap.min(h / (2 * count)) as i32;
    let total_dash = h as i32 - gap_count as i32 * gap;
    let dash = total_dash.div_euclid(count as i32);
    let mut extra = total_dash.rem_euclid(count as i32);
    let x = (m.cell_w.saturating_sub(thick) / 2) as i32;
    let mut y = 0;
    for _ in 0..count {
        let mut y1 = y + dash;
        if extra > 0 {
            extra -= 1;
            y1 += 1;
        }
        c.fill_box(x, y, x + thick as i32, y1, 255);
        y = y1 + gap;
    }
}
