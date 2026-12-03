//! 改尺寸（§7.2、§8.2 C 能自动化的部分）：surface 变大变小以后，已有的格子逐像素不变（不拉伸、
//! 锚定在左上角），新露出的区域是背景色。拖动时合成器层面的抖动要真实窗口，仍由用户手动看。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use sotty_core::{Cell, Color, RenderSnapshot};
use sotty_render::{
    CellMetrics, FontConfig, GlyphConfig, GpuContext, PaneView, RenderConfig, Renderer,
};

fn renderer() -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            cell_height: 1.0,
            fallback: Vec::new(),
            language: None,
            thicken: false,
        },
        padding: 0.0,
        glyphs: GlyphConfig {
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
        ..Default::default()
    };
    Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        (1, 1),
        2.0,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap()
}

/// 默认背景色不用黑色：新建的纹理是零初始化的黑色，清屏漏掉了也看不出来
const BG: [u8; 3] = [0x1e, 0x28, 0x32];

/// cols × rows 的快照，第 0 行写 "Mg█"，第 1 列的格子带红色背景
fn snapshot(cols: u16, rows: u16) -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    s.reset(cols, rows);
    s.palette.bg = sotty_core::Rgb::new(BG[0], BG[1], BG[2]);
    s.cursor.visible = false;
    for (i, ch) in "Mg\u{2588}".chars().enumerate() {
        s.rows[0].cells[i] = Cell { ch, ..Cell::BLANK };
    }
    s.rows[1].cells[1].bg = Color::rgb(sotty_core::Rgb::new(200, 0, 0));
    s.damage.full = true;
    s
}

fn draw(r: &mut Renderer, cols: u16, rows: u16) -> (Vec<u8>, usize, CellMetrics) {
    draw_snapshot(r, (cols, rows), (cols, rows))
}

/// surface 是 `surface` 格大，快照是 `grid` 格大（拖动时内核还没 resize 的状态）
fn draw_snapshot(
    r: &mut Renderer,
    surface: (u16, u16),
    grid: (u16, u16),
) -> (Vec<u8>, usize, CellMetrics) {
    let m = r.cell_metrics();
    r.resize((
        surface.0 as u32 * m.cell_w as u32,
        surface.1 as u32 * m.cell_h as u32,
    ));
    let mut snap = snapshot(grid.0, grid.1);
    r.render(&mut PaneView::default(), &mut snap);
    let (w, _, px) = r.read_offscreen().unwrap();
    (px, w as usize, m)
}

/// 左上角 cols × rows 格的像素，按行拼起来
fn region(px: &[u8], w: usize, m: CellMetrics, cols: usize, rows: usize) -> Vec<u8> {
    let (pw, ph) = (cols * m.cell_w as usize, rows * m.cell_h as usize);
    (0..ph)
        .flat_map(|y| px[y * w * 4..(y * w + pw) * 4].to_vec())
        .collect()
}

/// 第 1 行第 1 列的红色背景格子正好占满这一格：格子里是红的，紧挨着的四边外面不是
fn assert_red_cell_exact(px: &[u8], w: usize, m: CellMetrics) {
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    let at = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        [px[i], px[i + 1], px[i + 2]]
    };
    let red = [200, 0, 0];
    let (x0, y0) = (cw, ch);
    assert_eq!(at(x0, y0), red, "红格左上角");
    assert_eq!(at(x0 + cw - 1, y0 + ch - 1), red, "红格右下角");
    assert_ne!(at(x0 - 1, y0 + ch / 2), red, "红格左边外");
    assert_ne!(at(x0 + cw, y0 + ch / 2), red, "红格右边外");
    assert_ne!(at(x0 + cw / 2, y0 - 1), red, "红格上边外");
    assert_ne!(at(x0 + cw / 2, y0 + ch), red, "红格下边外");
}

#[test]
fn resizing_keeps_cells_in_place_and_unstretched() {
    let mut r = renderer();
    let (px0, w0, m) = draw(&mut r, 10, 4);
    assert_red_cell_exact(&px0, w0, m);
    let before = region(&px0, w0, m, 10, 4);
    // 变大：原来的 10×4 格逐像素不变，新露出的列是背景色
    let (px1, w1, _) = draw(&mut r, 16, 7);
    assert_red_cell_exact(&px1, w1, m);
    assert_eq!(
        region(&px1, w1, m, 10, 4),
        before,
        "变大以后已有的格子变了（拉伸或挪位）"
    );
    let x = 13 * m.cell_w as usize + 2;
    let y = m.cell_h as usize / 2;
    let i = (y * w1 + x) * 4;
    assert_eq!(&px1[i..i + 3], &BG, "新露出的区域不是背景色");
    // 和直接按新尺寸建的渲染器画出来的完全一样
    let (fresh, _, _) = draw(&mut renderer(), 16, 7);
    assert_eq!(px1, fresh, "改尺寸以后的画面和按新尺寸新建的不一样");
    // 变小再变回来：仍然一样
    draw(&mut r, 6, 2);
    let (px2, w2, _) = draw(&mut r, 10, 4);
    assert_eq!(region(&px2, w2, m, 10, 4), before);
}

/// 真实拖动时：surface 已经变大，内核还没 resize，快照仍是旧尺寸。已有的格子不动，
/// 快照以外的区域是背景色（不是零初始化的黑、也不是上一帧的残留）
#[test]
fn larger_surface_with_an_old_snapshot_keeps_cells_and_clears_the_rest() {
    let mut r = renderer();
    let (px0, w0, m) = draw(&mut r, 10, 4);
    let before = region(&px0, w0, m, 10, 4);
    let (px1, w1, _) = draw_snapshot(&mut r, (16, 7), (10, 4));
    assert_eq!(
        region(&px1, w1, m, 10, 4),
        before,
        "快照还没变时已有的格子变了"
    );
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    let h1 = px1.len() / 4 / w1;
    for (x, y) in [(12 * cw, ch), (2 * cw, 5 * ch), (w1 - 1, h1 - 1)] {
        let i = (y * w1 + x) * 4;
        assert_eq!(&px1[i..i + 3], &BG, "快照以外的 ({x}, {y}) 不是背景色");
    }
}
