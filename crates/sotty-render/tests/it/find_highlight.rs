//! 查找高亮（`PaneView::set_find_highlights`）：画在格子背景之后、字形之前；选区和实心块光标在上面；
//! 高亮变了不重建行；没有高亮时不分配、不画；颜色跟着主题。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use sotty_core::{Cell, CursorShape, RenderSnapshot, Rgb, SelectionSpan, ViewPoint};
use sotty_render::ui::Rgba;
use sotty_render::{
    FindSpan, FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneStats, PaneView, RenderConfig,
    Renderer,
};

const COLS: u16 = 10;
const ROWS: u16 = 3;
const MATCH: Rgb = Rgb::new(200, 30, 30);
const CURRENT: Rgb = Rgb::new(30, 200, 30);
const SELECTION: Rgb = Rgb::new(30, 30, 200);
const CURSOR: Rgb = Rgb::new(200, 30, 200);

/// 查找的两个颜色换成不透明的，像素能逐个比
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
    set_colors(
        &mut r,
        Rgba::rgb(MATCH.r, MATCH.g, MATCH.b),
        Rgba::rgb(CURRENT.r, CURRENT.g, CURRENT.b),
    );
    r
}

fn set_colors(r: &mut Renderer, matched: Rgba, current: Rgba) {
    let mut t = r.theme().clone();
    t.ui.find_match = matched;
    t.ui.find_current = current;
    r.set_theme(t);
}

/// 第 0 行写 "abc"，其余是空格；选区色和光标色是固定的
fn snapshot() -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    s.reset(COLS, ROWS);
    for (c, ch) in "abc".chars().enumerate() {
        s.rows[0].cells[c] = Cell { ch, ..Cell::BLANK };
    }
    s.palette.selection_bg = Some(SELECTION);
    s.palette.cursor = Some(CURSOR);
    s
}

fn span(row: u16, cols: std::ops::RangeInclusive<u16>, current: bool) -> FindSpan {
    FindSpan {
        row,
        start_col: *cols.start(),
        end_col: *cols.end(),
        current,
    }
}

fn frame(r: &mut Renderer, pane: &mut PaneView, snap: &mut RenderSnapshot) -> PaneStats {
    match r.render(pane, snap) {
        FrameOutcome::Presented(st) => st,
        other => panic!("{other:?}"),
    }
}

/// 读回的画面，按格子取像素
struct Image {
    w: usize,
    px: Vec<u8>,
    cw: usize,
    ch: usize,
}

impl Image {
    fn read(r: &mut Renderer) -> Image {
        let (w, _, px) = r.read_offscreen().unwrap();
        let m = r.cell_metrics();
        Image {
            w: w as usize,
            px,
            cw: m.cell_w as usize,
            ch: m.cell_h as usize,
        }
    }

    fn at(&self, x: usize, y: usize) -> Rgb {
        let i = (y * self.w + x) * 4;
        Rgb::new(self.px[i], self.px[i + 1], self.px[i + 2])
    }

    /// 格子里离边 2 px 的左上角（空格子没有字形，整格都是底色）
    fn cell(&self, row: usize, col: usize) -> Rgb {
        self.at(col * self.cw + 2, row * self.ch + 2)
    }

    /// 格子里所有像素的颜色
    fn colors(&self, row: usize, col: usize) -> Vec<Rgb> {
        (row * self.ch..(row + 1) * self.ch)
            .flat_map(|y| (col * self.cw..(col + 1) * self.cw).map(move |x| (x, y)))
            .map(|(x, y)| self.at(x, y))
            .collect()
    }
}

fn near(a: Rgb, b: Rgb) -> bool {
    a.r.abs_diff(b.r) <= 2 && a.g.abs_diff(b.g) <= 2 && a.b.abs_diff(b.b) <= 2
}

#[test]
fn highlights_sit_between_the_background_and_the_text() {
    let mut r = renderer();
    let (mut pane, mut snap) = (PaneView::default(), snapshot());
    frame(&mut r, &mut pane, &mut snap);
    let bg = Image::read(&mut r).cell(0, 5);
    assert!(pane.set_find_highlights(&[span(0, 0..=1, false), span(1, 4..=6, false)]));
    let st = frame(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 0, "高亮变了不重建行");
    let img = Image::read(&mut r);
    // 有字的格子：底色是高亮，字形画在上面（还有不是高亮色的像素）
    for col in 0..2 {
        let px = img.colors(0, col);
        assert!(px.iter().any(|&c| near(c, MATCH)), "第 {col} 列没有高亮");
        assert!(
            px.iter().any(|&c| !near(c, MATCH)),
            "第 {col} 列的字被盖住了"
        );
    }
    assert!(near(img.cell(0, 2), bg), "c 不在匹配里");
    for col in 4..=6 {
        assert!(
            img.colors(1, col).iter().all(|&c| near(c, MATCH)),
            "第 1 行第 {col} 列"
        );
    }
    assert!(near(img.cell(1, 3), bg) && near(img.cell(1, 7), bg));
}

#[test]
fn the_current_match_is_stronger_and_has_a_border() {
    let mut r = renderer();
    // 当前项半透明：边框不透明，里面是混出来的颜色
    set_colors(
        &mut r,
        Rgba::rgb(MATCH.r, MATCH.g, MATCH.b),
        Rgba::new(CURRENT.r, CURRENT.g, CURRENT.b, 128),
    );
    let (mut pane, mut snap) = (PaneView::default(), snapshot());
    pane.set_find_highlights(&[span(1, 2..=4, true)]);
    frame(&mut r, &mut pane, &mut snap);
    let img = Image::read(&mut r);
    let (cw, ch) = (img.cw, img.ch);
    // 四条边
    for (x, y) in [
        (3 * cw, ch),
        (5 * cw - 1, 2 * ch - 1),
        (2 * cw, ch + ch / 2),
        (5 * cw - 1, ch + ch / 2),
        (3 * cw, 2 * ch - 1),
    ] {
        assert!(near(img.at(x, y), CURRENT), "({x}, {y}) {:?}", img.at(x, y));
    }
    let inside = img.cell(1, 3);
    assert!(
        !near(inside, CURRENT) && inside.g > inside.r + 40,
        "{inside:?}"
    );
    // 一段只有一个框：中间的格子之间没有竖边
    assert!(near(img.at(3 * cw, ch + ch / 2), inside));
}

#[test]
fn selection_and_the_block_cursor_stay_on_top() {
    let mut r = renderer();
    let (mut pane, mut snap) = (PaneView::default(), snapshot());
    snap.selection = Some(SelectionSpan {
        start: ViewPoint { row: 1, col: 1 },
        end: ViewPoint { row: 1, col: 1 },
        rectangular: false,
    });
    snap.cursor.visible = true;
    snap.cursor.shape = CursorShape::Block;
    snap.cursor.point = ViewPoint { row: 1, col: 3 };
    pane.set_find_highlights(&[span(1, 0..=4, true)]);
    frame(&mut r, &mut pane, &mut snap);
    let img = Image::read(&mut r);
    assert!(
        img.colors(1, 1).iter().all(|&c| near(c, SELECTION)),
        "选区格"
    );
    assert!(img.colors(1, 3).iter().all(|&c| near(c, CURSOR)), "光标格");
    for col in [0, 2, 4] {
        assert!(near(img.cell(1, col), CURRENT), "第 {col} 列");
    }
    // 光标挪走、选区清掉：那两格重新画上高亮，不用重设
    snap.selection = None;
    snap.cursor.point = ViewPoint { row: 2, col: 0 };
    snap.damage.mark_full();
    frame(&mut r, &mut pane, &mut snap);
    let img = Image::read(&mut r);
    for col in 0..=4 {
        assert!(near(img.cell(1, col), CURRENT), "第 {col} 列");
    }
}

#[test]
fn unchanged_highlights_cost_nothing_and_clearing_frees_them() {
    let mut r = renderer();
    let (mut pane, mut snap) = (PaneView::default(), snapshot());
    frame(&mut r, &mut pane, &mut snap);
    // 什么都没变的一帧也要传的（光标浮层的几个槽）
    let idle = frame(&mut r, &mut pane, &mut snap).upload_bytes;
    assert_eq!(pane.find_instance_count(), 0);
    let spans = [span(0, 0..=2, false), span(2, 1..=1, true)];
    assert!(pane.set_find_highlights(&spans));
    assert!(!pane.set_find_highlights(&spans), "一样的不算变");
    let st = frame(&mut r, &mut pane, &mut snap);
    // 匹配 1 个底色，当前项底色加 4 条边，每个 20 B
    assert_eq!(pane.find_instance_count(), 6);
    assert_eq!(
        (st.rows_rebuilt, st.upload_bytes),
        (0, idle + 6 * 20),
        "只多传高亮"
    );
    let st = frame(&mut r, &mut pane, &mut snap);
    assert_eq!((st.rows_rebuilt, st.upload_bytes), (0, idle), "没变就不传");
    assert!(pane.set_find_highlights(&[]));
    let st = frame(&mut r, &mut pane, &mut snap);
    assert_eq!((pane.find_instance_count(), st.upload_bytes), (0, idle));
    let img = Image::read(&mut r);
    assert!(!near(img.cell(0, 1), MATCH) && !near(img.cell(2, 1), CURRENT));
}

#[test]
fn highlights_follow_the_theme() {
    let mut r = renderer();
    let (mut pane, mut snap) = (PaneView::default(), snapshot());
    pane.set_find_highlights(&[span(1, 0..=0, false), span(1, 2..=2, true)]);
    frame(&mut r, &mut pane, &mut snap);
    let other = Rgb::new(40, 160, 220);
    set_colors(
        &mut r,
        Rgba::rgb(other.r, other.g, other.b),
        Rgba::rgb(10, 10, 10),
    );
    frame(&mut r, &mut pane, &mut snap);
    let img = Image::read(&mut r);
    assert!(near(img.cell(1, 0), other), "{:?}", img.cell(1, 0));
    assert!(near(img.cell(1, 2), Rgb::new(10, 10, 10)));
}

#[test]
fn spans_outside_the_grid_are_clipped() {
    let mut r = renderer();
    // 画面比网格宽两格（像窗口右边的留白）：越过最后一列的部分不能画进去
    let m = r.cell_metrics();
    r.resize((
        (COLS + 2) as u32 * m.cell_w as u32,
        ROWS as u32 * m.cell_h as u32,
    ));
    let (mut pane, mut snap) = (PaneView::default(), snapshot());
    let reversed = FindSpan {
        row: 1,
        start_col: 5,
        end_col: 2,
        current: false,
    };
    pane.set_find_highlights(&[
        span(ROWS, 0..=3, false),
        span(0, COLS..=COLS + 5, false),
        reversed,
        span(2, 8..=400, false),
    ]);
    frame(&mut r, &mut pane, &mut snap);
    assert_eq!(pane.find_instance_count(), 1);
    let img = Image::read(&mut r);
    assert!(near(img.cell(2, 8), MATCH) && near(img.cell(2, 9), MATCH));
    assert!(!near(img.cell(2, 7), MATCH) && !near(img.cell(1, 3), MATCH));
    assert!(!near(img.cell(2, 10), MATCH), "画进了网格右边");
}

/// 输入法预编辑期间不画实心块光标，光标那一格照常画高亮（预编辑的字画在上面）
#[test]
fn the_cursor_cell_is_highlighted_during_preedit() {
    let mut r = renderer();
    let (mut pane, mut snap) = (PaneView::default(), snapshot());
    snap.cursor.visible = true;
    snap.cursor.shape = CursorShape::Block;
    snap.cursor.point = ViewPoint { row: 1, col: 3 };
    pane.set_preedit(Some(crate::preedit("x", None)));
    pane.set_find_highlights(&[span(1, 2..=4, false)]);
    frame(&mut r, &mut pane, &mut snap);
    let img = Image::read(&mut r);
    assert!(
        img.colors(1, 3).iter().any(|&c| near(c, MATCH)),
        "光标那一格被扣掉了"
    );
    assert!(!img.colors(1, 3).iter().any(|&c| near(c, CURSOR)));
}

#[test]
fn highlights_change_during_synchronized_output() {
    let mut r = renderer();
    let (mut pane, mut snap) = (PaneView::default(), snapshot());
    frame(&mut r, &mut pane, &mut snap);
    snap.sync_held = true;
    pane.set_find_highlights(&[span(2, 3..=4, false)]);
    frame(&mut r, &mut pane, &mut snap);
    let img = Image::read(&mut r);
    assert!(near(img.cell(2, 3), MATCH) && near(img.cell(2, 4), MATCH));
}

#[test]
fn a_pane_moved_to_another_renderer_keeps_its_highlights() {
    let (mut a, mut b) = (renderer(), renderer());
    let (mut pane, mut snap) = (PaneView::default(), snapshot());
    pane.set_find_highlights(&[span(1, 1..=2, false)]);
    frame(&mut a, &mut pane, &mut snap);
    snap.damage.mark_full();
    frame(&mut b, &mut pane, &mut snap);
    assert_eq!(pane.find_instance_count(), 1);
    let img = Image::read(&mut b);
    assert!(near(img.cell(1, 1), MATCH) && near(img.cell(1, 2), MATCH));
}
