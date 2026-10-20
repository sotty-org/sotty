//! 行槽滚动（§5.2）：内核报整屏滚动时只重建新露出的行。增量画出来的画面必须和全新整屏重建的一致。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use kelp_core::{Cell, CursorShape, CursorSnapshot, RenderSnapshot, SelectionSpan, ViewPoint};
use kelp_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneStats, PaneView, Preedit, RenderConfig,
    Renderer,
};

const COLS: u16 = 30;
const ROWS: u16 = 10;

fn renderer() -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            fallback: Vec::new(),
            cell_height: 1.0,
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        padding: 0.0,
        // 全部当场光栅化，画面不受 worker 时序影响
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

fn set_row(snap: &mut RenderSnapshot, r: usize, text: &str) {
    let row = &mut snap.rows[r];
    row.reset(COLS as usize);
    for (c, ch) in text.chars().enumerate().take(COLS as usize) {
        row.cells[c] = Cell { ch, ..Cell::BLANK };
    }
}

fn base() -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    s.reset(COLS, ROWS);
    for r in 0..ROWS as usize {
        set_row(&mut s, r, &format!("line {r} 中文 ─┼─ abc"));
    }
    s.cursor = CursorSnapshot {
        point: ViewPoint { row: 9, col: 3 },
        shape: CursorShape::Block,
        blinking: false,
        visible: true,
        wide: false,
    };
    s.selection = Some(SelectionSpan {
        start: ViewPoint { row: 2, col: 0 },
        end: ViewPoint { row: 3, col: 5 },
        rectangular: false,
    });
    s
}

fn draw(r: &mut Renderer, pane: &mut PaneView, snap: &mut RenderSnapshot) -> (PaneStats, Vec<u8>) {
    match r.render(pane, snap) {
        FrameOutcome::Presented(st) => (st, r.read_offscreen().unwrap().2),
        other => panic!("{other:?}"),
    }
}

/// 同一个快照用全新的 PaneView 整屏画一遍，作为对照
fn reference(r: &mut Renderer, snap: &RenderSnapshot, preedit: Option<Preedit>) -> Vec<u8> {
    let mut fresh = snap.clone();
    let mut view = PaneView::default();
    view.set_preedit(preedit);
    draw(r, &mut view, &mut fresh).1
}

fn diff(a: &[u8], b: &[u8]) -> usize {
    a.chunks(4).zip(b.chunks(4)).filter(|(x, y)| x != y).count()
}

#[test]
fn scroll_up_rebuilds_only_exposed_rows() {
    let mut r = renderer();
    let mut snap = base();
    let mut pane = PaneView::default();
    let (first, _) = draw(&mut r, &mut pane, &mut snap);
    assert!(first.full);
    // 内核：整屏上移 3 行，底部露出 3 行新内容；光标仍在最后一行，选区跟着内容上移
    snap.scroll_rows(3);
    for (i, r_) in (7..10).enumerate() {
        set_row(&mut snap, r_, &format!("new {i} 新的一行 ╭─╮"));
    }
    snap.selection = Some(SelectionSpan {
        start: ViewPoint { row: 0, col: 0 },
        end: ViewPoint { row: 0, col: 5 },
        rectangular: false,
    });
    let (st, img) = draw(&mut r, &mut pane, &mut snap);
    assert!(!st.full, "滚动不该整屏重建: {st:?}");
    // 3 行新内容 + 光标移走后要擦掉的旧位置 + 选区原来所在的行
    assert!(st.rows_rebuilt <= 6, "{st:?}");
    let full_bytes = first.upload_bytes;
    assert!(
        st.upload_bytes * 2 < full_bytes,
        "上传 {} 字节，整屏是 {full_bytes}",
        st.upload_bytes
    );
    let expect = reference(&mut r, &snap, None);
    assert_eq!(diff(&img, &expect), 0, "增量画面和整屏重建不一致");
}

#[test]
fn repeated_scrolls_wrap_the_ring() {
    let mut r = renderer();
    let mut snap = base();
    snap.selection = None;
    let mut pane = PaneView::default();
    draw(&mut r, &mut pane, &mut snap);
    // 多次滚动，环的起点绕过末尾好几圈
    for k in 0..25 {
        snap.scroll_rows(1);
        set_row(&mut snap, 9, &format!("tail {k} ─│─ 末尾"));
        let (st, _) = draw(&mut r, &mut pane, &mut snap);
        assert!(!st.full && st.rows_rebuilt <= 3, "第 {k} 次: {st:?}");
    }
    let (_, img) = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(diff(&img, &reference(&mut r, &snap, None)), 0);
}

#[test]
fn scroll_down_and_preedit_follow_content() {
    let mut r = renderer();
    let mut snap = base();
    snap.cursor.point = ViewPoint { row: 4, col: 8 };
    let mut pane = PaneView::default();
    let preedit = Preedit {
        text: "zhong".into(),
        cursor: Some((5, 5)),
    };
    pane.set_preedit(Some(preedit.clone()));
    draw(&mut r, &mut pane, &mut snap);
    // 反向滚动（内容下移 2 行，顶部露出 2 行），光标留在原处
    snap.scroll_rows(-2);
    set_row(&mut snap, 0, "top 0 ┌──┐");
    set_row(&mut snap, 1, "top 1 └──┘");
    snap.selection = Some(SelectionSpan {
        start: ViewPoint { row: 4, col: 0 },
        end: ViewPoint { row: 5, col: 5 },
        rectangular: false,
    });
    let (st, img) = draw(&mut r, &mut pane, &mut snap);
    assert!(!st.full, "{st:?}");
    assert_eq!(
        diff(&img, &reference(&mut r, &snap, Some(preedit))),
        0,
        "预编辑或光标留下了残影"
    );
}

/// 端到端：kelp-vt 逐行输出、整屏滚动，渲染端走滚动路径，画面和整屏重建一致
#[test]
fn kelp_vt_output_scrolls_incrementally() {
    use kelp_core::{ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TerminalCore};
    use std::time::Instant;
    let mut r = renderer();
    let m = r.cell_metrics();
    let mut term = kelp_vt::Terminal::new(TermConfig {
        size: GridSize {
            cols: COLS,
            rows: ROWS,
            cell_width_px: m.cell_w,
            cell_height_px: m.cell_h,
        },
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Kelp".into(),
            version: "0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    });
    let mut snap = RenderSnapshot::default();
    let mut pane = PaneView::default();
    let mut incremental = 0;
    for i in 0..30 {
        term.advance(format!("\r\nline {i} 中文 ─┼─").as_bytes(), Instant::now());
        term.snapshot(&mut snap);
        let scrolled = snap.damage.scroll_up != 0;
        let (st, img) = draw(&mut r, &mut pane, &mut snap);
        if scrolled && !st.full {
            incremental += 1;
            assert!(st.rows_rebuilt <= 4, "第 {i} 行: {st:?}");
        }
        assert_eq!(
            diff(&img, &reference(&mut r, &snap, None)),
            0,
            "第 {i} 行画面不一致"
        );
    }
    assert!(
        incremental >= 15,
        "kelp-vt 滚动时应当走增量路径，实际只有 {incremental} 次"
    );
}

/// 同步输出期间 pane 需要重建（这里是字号变了）时，会把快照里残留的滚动一起吸收掉；
/// 这次滚动不能在同步结束后再用一次，否则行会错位（审查随机测试发现）
#[test]
fn pending_scroll_is_not_replayed_after_sync() {
    let mut r = renderer();
    let mut snap = base();
    snap.selection = None;
    let mut pane = PaneView::default();
    draw(&mut r, &mut pane, &mut snap);
    // 一次还没吸收的滚动，然后同步输出开始
    snap.scroll_rows(1);
    set_row(&mut snap, 9, "tail ─┼─ 末尾");
    snap.sync_held = true;
    r.set_font_size(13.0).unwrap();
    draw(&mut r, &mut pane, &mut snap);
    // 同步结束，内核没有新变化
    snap.sync_held = false;
    let (_, img) = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(
        diff(&img, &reference(&mut r, &snap, None)),
        0,
        "同步结束后滚动被重复应用"
    );
}
