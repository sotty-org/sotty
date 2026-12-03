//! `[font] cell_height`：格子按倍数加高，字形和下划线在格子里垂直居中，框线接得上。离屏画出来检查像素。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use sotty_core::{Cell, CellFlags, RenderSnapshot, UnderlineStyle};
use sotty_render::{
    CellMetrics, FontConfig, GlyphConfig, GpuContext, PaneView, RenderConfig, Renderer,
};

const COLS: u16 = 4;
const ROWS: u16 = 2;

fn renderer(cell_height: f32) -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            cell_height,
            fallback: Vec::new(),
            language: None,
            thicken: false,
        },
        padding: 0.0,
        glyphs: GlyphConfig {
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
        minimum_contrast: 1.0,
        ..Default::default()
    };
    let mut r = Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        (1, 1),
        2.0,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap();
    let m = r.cell_metrics();
    r.resize((COLS as u32 * m.cell_w as u32, ROWS as u32 * m.cell_h as u32));
    r
}

/// 第 0 列两行放 │，第 1 列第 0 行放 M，第 2 列第 0 行放带下划线的空格
fn shot(r: &mut Renderer) -> (Vec<u8>, usize, CellMetrics) {
    let mut s = RenderSnapshot::default();
    s.reset(COLS, ROWS);
    s.cursor.visible = false;
    let ch = |c: char, flags: CellFlags| Cell {
        ch: c,
        flags,
        ..Cell::BLANK
    };
    s.rows[0].cells[0] = ch('\u{2502}', CellFlags::empty());
    s.rows[1].cells[0] = ch('\u{2502}', CellFlags::empty());
    s.rows[0].cells[1] = ch('M', CellFlags::empty());
    s.rows[0].cells[2] = ch(
        ' ',
        CellFlags::empty().with_underline(UnderlineStyle::Single),
    );
    s.damage.full = true;
    r.render(&mut PaneView::default(), &mut s);
    let (w, _, px) = r.read_offscreen().unwrap();
    (px, w as usize, r.cell_metrics())
}

/// 第 col 列、第 0 行里有墨迹的像素行（相对格子顶部）
fn ink_rows(px: &[u8], w: usize, m: CellMetrics, col: usize, rows: usize) -> Vec<usize> {
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    (0..ch * rows)
        .filter(|&y| (col * cw..(col + 1) * cw).any(|x| px[(y * w + x) * 4] > 64))
        .collect()
}

#[test]
fn taller_cells_center_glyphs_and_keep_box_lines_joined() {
    let mut normal = renderer(1.0);
    let mut tall = renderer(1.5);
    let (px0, w0, m0) = shot(&mut normal);
    let (px1, w1, m1) = shot(&mut tall);
    let extra = m1.cell_h as i32 - m0.cell_h as i32;
    assert!(
        (m1.cell_h as f32 / m0.cell_h as f32 - 1.5).abs() < 0.05,
        "{} → {}",
        m0.cell_h,
        m1.cell_h
    );
    assert_eq!(m1.cell_w, m0.cell_w);
    // M 的墨迹整体往下挪半个差值：在加高的格子里垂直居中
    let (a, b) = (ink_rows(&px0, w0, m0, 1, 1), ink_rows(&px1, w1, m1, 1, 1));
    let shift = b[0] as i32 - a[0] as i32;
    assert!(
        (shift - extra / 2).abs() <= 1,
        "M 下移 {shift}，差值 {extra}"
    );
    assert_eq!(a.len(), b.len(), "M 的高度变了");
    // 下划线也跟着挪
    let (u0, u1) = (ink_rows(&px0, w0, m0, 2, 1), ink_rows(&px1, w1, m1, 2, 1));
    let (l0, l1) = (*u0.last().unwrap() as i32, *u1.last().unwrap() as i32);
    assert!(((l1 - l0) - extra / 2).abs() <= 1, "下划线 {l0} → {l1}");
    // │ 占满两行的整个高度，上下接得上
    let line = ink_rows(&px1, w1, m1, 0, 2);
    assert_eq!(line.len(), 2 * m1.cell_h as usize, "框线断开了");
}
