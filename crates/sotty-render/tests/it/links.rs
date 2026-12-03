//! 认出来的链接（`PaneView::set_url_spans`）：默认前景色的格子换成链接色，悬停的画下划线，只重建变了
//! 的行。增量画出来的画面必须和全新整屏重建的一致。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use sotty_core::{
    Cell, CellFlags, Color, CursorShape, CursorSnapshot, RenderSnapshot, Rgb, ViewPoint,
};
use sotty_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneStats, PaneView, RenderConfig, Renderer,
    UrlSpan,
};

const COLS: u16 = 30;
const ROWS: u16 = 10;
/// 整格的方块：程序化字形，不做对比度调整，格子中心的像素就是前景色
const BLOCK: char = '█';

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
        set_row(&mut s, r, &format!("line {r} https://a.b/{r}"));
    }
    s.cursor = CursorSnapshot {
        point: ViewPoint { row: 9, col: 0 },
        shape: CursorShape::Block,
        blinking: false,
        visible: true,
        wide: false,
    };
    s
}

fn span(row: u16, start_col: u16, end_col: u16, id: u32) -> UrlSpan {
    UrlSpan {
        row,
        start_col,
        end_col,
        id,
    }
}

fn draw(r: &mut Renderer, pane: &mut PaneView, snap: &mut RenderSnapshot) -> (PaneStats, Vec<u8>) {
    match r.render(pane, snap) {
        FrameOutcome::Presented(st) => (st, r.read_offscreen().unwrap().2),
        other => panic!("{other:?}"),
    }
}

/// 同一个快照、同一份链接用全新的 PaneView 整屏画一遍，作为对照
fn reference(
    r: &mut Renderer,
    snap: &RenderSnapshot,
    spans: &[UrlSpan],
    hovered: Option<u32>,
) -> Vec<u8> {
    let mut fresh = snap.clone();
    let mut view = PaneView::default();
    view.set_url_spans(1, spans);
    view.set_hovered_url(hovered);
    draw(r, &mut view, &mut fresh).1
}

fn diff(a: &[u8], b: &[u8]) -> usize {
    a.chunks(4).zip(b.chunks(4)).filter(|(x, y)| x != y).count()
}

/// 格子中心的像素
fn center(r: &Renderer, img: &[u8], row: u16, col: u16) -> Rgb {
    let m = r.cell_metrics();
    let w = COLS as u32 * m.cell_w as u32;
    let x = col as u32 * m.cell_w as u32 + m.cell_w as u32 / 2;
    let y = row as u32 * m.cell_h as u32 + m.cell_h as u32 / 2;
    let i = ((y * w + x) * 4) as usize;
    Rgb::new(img[i], img[i + 1], img[i + 2])
}

#[test]
fn only_default_foreground_cells_take_the_link_color() {
    let mut r = renderer();
    let link = r.theme().terminal.link;
    let mut snap = base();
    let p = snap.palette.clone();
    // 0–1 默认前景，2–3 程序设的红色，4–5 反显，6 不在链接里
    set_row(&mut snap, 0, &BLOCK.to_string().repeat(7));
    for c in 2..4 {
        snap.rows[0].cells[c].fg = Color::indexed(1);
    }
    for c in 4..6 {
        snap.rows[0].cells[c].flags |= CellFlags::INVERSE;
    }
    // 只有一格的链接：首列就是末列
    set_row(&mut snap, 1, &BLOCK.to_string().repeat(2));
    let mut pane = PaneView::default();
    pane.set_url_spans(1, &[span(0, 0, 5, 1), span(1, 0, 0, 2)]);
    let (_, img) = draw(&mut r, &mut pane, &mut snap);
    assert_ne!(link, p.fg);
    assert_eq!(center(&r, &img, 0, 1), link);
    assert_eq!(center(&r, &img, 0, 2), p.indexed[1]);
    // 反显的方块：前景是默认背景色
    assert_eq!(center(&r, &img, 0, 4), p.bg);
    assert_eq!(center(&r, &img, 0, 6), p.fg);
    assert_eq!(center(&r, &img, 1, 0), link);
    assert_eq!(center(&r, &img, 1, 1), p.fg);
}

#[test]
fn hovering_rebuilds_only_the_rows_of_the_old_and_new_link() {
    let mut r = renderer();
    let mut snap = base();
    let spans = [span(2, 7, 20, 3), span(3, 0, 4, 3), span(5, 7, 18, 5)];
    let mut pane = PaneView::default();
    pane.set_url_spans(1, &spans);
    let (_, plain) = draw(&mut r, &mut pane, &mut snap);

    pane.set_hovered_url(Some(3));
    let (st, img) = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 2, "跨两行的链接两行都要重建: {st:?}");
    assert!(diff(&img, &plain) > 0, "悬停时要画下划线");
    assert_eq!(diff(&img, &reference(&mut r, &snap, &spans, Some(3))), 0);

    pane.set_hovered_url(Some(5));
    let (st, img) = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 3, "新旧两个链接所在的行: {st:?}");
    assert_eq!(diff(&img, &reference(&mut r, &snap, &spans, Some(5))), 0);

    pane.set_hovered_url(None);
    let (_, img) = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(diff(&img, &plain), 0);
}

#[test]
fn new_spans_rebuild_only_changed_rows_and_an_old_generation_is_ignored() {
    let mut r = renderer();
    let mut snap = base();
    let mut pane = PaneView::default();
    pane.set_url_spans(1, &[span(2, 7, 20, 1), span(4, 7, 20, 2)]);
    draw(&mut r, &mut pane, &mut snap);

    // 第 4 行的 id 换了、列没变：不用重建
    let spans = [span(4, 7, 20, 9), span(6, 7, 20, 3)];
    pane.set_url_spans(2, &spans);
    let (st, img) = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 2, "第 2 行没了、第 6 行新加: {st:?}");
    assert_eq!(diff(&img, &reference(&mut r, &snap, &spans, None)), 0);

    // 列没变、id 换了，旧 id 还悬停着：下划线要去掉
    pane.set_hovered_url(Some(9));
    draw(&mut r, &mut pane, &mut snap);
    let spans = [span(4, 7, 20, 10), span(6, 7, 20, 3)];
    pane.set_url_spans(3, &spans);
    let (st, img) = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 1, "{st:?}");
    assert_eq!(diff(&img, &reference(&mut r, &snap, &spans, Some(9))), 0);

    // 代际没变：app 说没变，就不比
    pane.set_url_spans(3, &[span(8, 0, 3, 4)]);
    let (st, again) = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 0, "{st:?}");
    assert_eq!(diff(&again, &img), 0);
}

#[test]
fn spans_follow_a_scroll_without_extra_rebuilds() {
    let mut r = renderer();
    // 对照：同样的滚动，没有链接时重建几行
    let scroll = |snap: &mut RenderSnapshot| {
        snap.scroll_rows(3);
        for r_ in 7..10 {
            set_row(snap, r_, &format!("new {r_}"));
        }
    };
    let mut snap = base();
    let mut pane = PaneView::default();
    draw(&mut r, &mut pane, &mut snap);
    scroll(&mut snap);
    let (control, _) = draw(&mut r, &mut pane, &mut snap);

    let mut snap = base();
    let mut pane = PaneView::default();
    pane.set_url_spans(1, &[span(4, 7, 20, 1), span(5, 7, 20, 2)]);
    draw(&mut r, &mut pane, &mut snap);
    scroll(&mut snap);
    // app 那边的缓存跟着转了，行号减 3
    let spans = [span(1, 7, 20, 1), span(2, 7, 20, 2)];
    pane.set_url_spans(2, &spans);
    let (st, img) = draw(&mut r, &mut pane, &mut snap);
    assert!(!st.full, "{st:?}");
    assert_eq!(
        st.rows_rebuilt, control.rows_rebuilt,
        "{st:?} vs {control:?}"
    );
    assert_eq!(diff(&img, &reference(&mut r, &snap, &spans, None)), 0);
}

#[test]
fn changing_the_link_color_rebuilds_everything() {
    let mut r = renderer();
    let mut snap = base();
    set_row(&mut snap, 0, &BLOCK.to_string().repeat(3));
    let mut pane = PaneView::default();
    pane.set_url_spans(1, &[span(0, 0, 2, 1)]);
    draw(&mut r, &mut pane, &mut snap);

    // 只改了链接色：调色板没变，内核不会报 full
    let mut theme = r.theme().clone();
    theme.terminal.link = Rgb::new(0x12, 0x34, 0x56);
    r.set_theme(theme);
    let (st, img) = draw(&mut r, &mut pane, &mut snap);
    assert!(st.full, "{st:?}");
    assert_eq!(center(&r, &img, 0, 1), Rgb::new(0x12, 0x34, 0x56));
}

/// pane 挪进别的窗口由那个渲染器画：app 只在变了时设链接，挪过去以后照样要画出来
#[test]
fn spans_survive_a_move_to_another_renderer() {
    let mut r = renderer();
    let link = r.theme().terminal.link;
    let mut snap = base();
    set_row(&mut snap, 0, &BLOCK.to_string().repeat(3));
    let mut pane = PaneView::default();
    pane.set_url_spans(1, &[span(0, 0, 2, 1)]);
    pane.set_hovered_url(Some(1));
    draw(&mut r, &mut pane, &mut snap);

    let mut other = renderer();
    let (_, img) = draw(&mut other, &mut pane, &mut snap);
    assert_eq!(center(&other, &img, 0, 1), link);
    assert_eq!(center(&other, &img, 0, 2), link, "末列也是链接");
    assert_eq!(
        diff(
            &img,
            &reference(&mut other, &snap, &[span(0, 0, 2, 1)], Some(1))
        ),
        0
    );
}

/// 网格的行列数变了、app 还没给新的一份：上次给的照样画（app 的缓存整份重算以后会给新的）
#[test]
fn spans_are_kept_across_a_resize() {
    let mut r = renderer();
    let link = r.theme().terminal.link;
    let mut snap = base();
    let mut pane = PaneView::default();
    pane.set_url_spans(1, &[span(0, 0, 2, 1)]);
    draw(&mut r, &mut pane, &mut snap);
    let mut small = RenderSnapshot::default();
    small.reset(COLS, ROWS - 2);
    set_row(&mut small, 0, &BLOCK.to_string().repeat(3));
    small.cursor = snap.cursor;
    small.cursor.point.row = 7;
    let (st, img) = draw(&mut r, &mut pane, &mut small);
    assert!(st.full, "{st:?}");
    assert_eq!(center(&r, &img, 0, 1), link);
}

/// 有预编辑的那一行，格子被预编辑盖住了，不画认出来的链接
#[test]
fn the_preedit_row_draws_no_links() {
    let mut r = renderer();
    let p = RenderSnapshot::default().palette;
    let mut snap = base();
    set_row(&mut snap, 9, &BLOCK.to_string().repeat(4));
    snap.cursor.point.col = 6;
    let mut pane = PaneView::default();
    pane.set_url_spans(1, &[span(9, 0, 3, 1)]);
    pane.set_preedit(Some(crate::preedit("x", None)));
    let (_, img) = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(center(&r, &img, 9, 1), p.fg);
}

/// 有链接的行滚出视口、app 还没给新的一份：新露出的行不能带上滚出去那几行的链接
#[test]
fn rows_exposed_by_a_scroll_carry_no_old_links() {
    let mut r = renderer();
    let mut snap = base();
    for r_ in 0..3 {
        set_row(&mut snap, r_, &BLOCK.to_string().repeat(4));
    }
    let mut pane = PaneView::default();
    pane.set_url_spans(1, &[span(0, 0, 3, 1), span(1, 0, 3, 2), span(2, 0, 3, 3)]);
    draw(&mut r, &mut pane, &mut snap);
    snap.scroll_rows(3);
    for r_ in 7..10 {
        set_row(&mut snap, r_, &BLOCK.to_string().repeat(4));
    }
    let (_, img) = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(center(&r, &img, 7, 1), snap.palette.fg);
    assert_eq!(diff(&img, &reference(&mut r, &snap, &[], None)), 0);
}
