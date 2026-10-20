//! 光标闪烁（`PaneView::set_cursor_blink_on`）：灭相位不画终端光标；实心块只重建光标那一行，
//! 竖线、下划线只改浮层；失焦的空心框和预编辑的插入点不受影响。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use kelp_core::{Cell, CursorShape, RenderSnapshot, ViewPoint};
use kelp_render::{
    CellMetrics, FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneStats, PaneView, Preedit,
    RenderConfig, Renderer,
};

const COLS: u16 = 8;
const ROWS: u16 = 3;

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

fn snapshot(shape: CursorShape) -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    s.reset(COLS, ROWS);
    s.rows[0].cells[0] = Cell {
        ch: 'a',
        ..Cell::BLANK
    };
    s.cursor.visible = true;
    s.cursor.shape = shape;
    s.cursor.point = ViewPoint { row: 1, col: 2 };
    s
}

/// 画一帧，返回统计和光标那一格里亮像素的个数
fn frame(r: &mut Renderer, pane: &mut PaneView, snap: &mut RenderSnapshot) -> (PaneStats, usize) {
    let st = match r.render(pane, snap) {
        FrameOutcome::Presented(st) => st,
        other => panic!("{other:?}"),
    };
    let (w, _, px) = r.read_offscreen().unwrap();
    let m: CellMetrics = r.cell_metrics();
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    let lit = (ch..2 * ch)
        .flat_map(|y| (2 * cw..3 * cw).map(move |x| (x, y)))
        .filter(|&(x, y)| px[(y * w as usize + x) * 4 + 1] > 100)
        .count();
    (st, lit)
}

#[test]
fn block_cursor_blinks_by_rebuilding_only_its_row() {
    let mut r = renderer();
    let mut pane = PaneView::default();
    let mut snap = snapshot(CursorShape::Block);
    snap.damage.full = true;
    let (_, on) = frame(&mut r, &mut pane, &mut snap);
    let cell = (r.cell_metrics().cell_w as usize) * (r.cell_metrics().cell_h as usize);
    assert_eq!(on, cell, "实心块应当填满那一格");
    pane.set_cursor_blink_on(false);
    let (st, off) = frame(&mut r, &mut pane, &mut snap);
    assert_eq!(off, 0, "灭相位还画着光标");
    assert_eq!(st.rows_rebuilt, 1, "{st:?}");
    // 值没变：不重建
    let (st, _) = frame(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 0, "{st:?}");
    pane.set_cursor_blink_on(true);
    let (st, on) = frame(&mut r, &mut pane, &mut snap);
    assert_eq!((st.rows_rebuilt, on), (1, cell));
}

#[test]
fn bar_cursor_blinks_without_rebuilding_rows() {
    let mut r = renderer();
    let mut pane = PaneView::default();
    let mut snap = snapshot(CursorShape::Bar);
    snap.damage.full = true;
    let (_, on) = frame(&mut r, &mut pane, &mut snap);
    assert!(on > 0);
    pane.set_cursor_blink_on(false);
    let (st, off) = frame(&mut r, &mut pane, &mut snap);
    assert_eq!(off, 0, "灭相位还画着竖线");
    assert_eq!(st.rows_rebuilt, 0, "竖线光标闪烁不该重建行: {st:?}");
}

/// 整个画面
fn shot(r: &mut Renderer, pane: &mut PaneView, snap: &mut RenderSnapshot) -> Vec<u8> {
    r.render(pane, snap);
    r.read_offscreen().unwrap().2
}

#[test]
fn hollow_cursor_and_preedit_caret_ignore_the_blink_phase() {
    let mut r = renderer();
    let mut pane = PaneView::default();
    let mut snap = snapshot(CursorShape::Block);
    snap.damage.full = true;
    // 失焦：空心框照画，亮灭两个相位的画面完全一样
    r.set_focused(false);
    let on = shot(&mut r, &mut pane, &mut snap);
    let (_, hollow) = frame(&mut r, &mut pane, &mut snap);
    assert!(hollow > 0, "失焦时应当有空心框");
    pane.set_cursor_blink_on(false);
    assert_eq!(
        shot(&mut r, &mut pane, &mut snap),
        on,
        "失焦的空心框跟着闪了"
    );
    // 有预编辑：插入点照画，亮灭两个相位的画面完全一样
    r.set_focused(true);
    pane.set_cursor_blink_on(true);
    pane.set_preedit(Some(Preedit {
        text: "中".into(),
        cursor: None,
    }));
    let on = shot(&mut r, &mut pane, &mut snap);
    pane.set_cursor_blink_on(false);
    assert_eq!(
        shot(&mut r, &mut pane, &mut snap),
        on,
        "预编辑的插入点跟着闪了"
    );
}
