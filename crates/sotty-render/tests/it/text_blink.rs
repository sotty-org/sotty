//! 文字闪烁（SGR 5，`PaneView::set_text_blink_on`）：灭相位不画带闪烁属性的字和它的下划线、
//! 删除线，背景照画；相位变了只重建有闪烁文字的行；`has_blinking_text` 只在有画得出东西的闪烁
//! 格子时为 true（两个相位都是），app 据此决定要不要为文字闪烁安排定时唤醒。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use std::num::NonZeroU32;

use sotty_core::{
    Cell, CellExtra, CellFlags, Color, HyperlinkId, RenderSnapshot, Rgb, UnderlineStyle, ViewPoint,
};
use sotty_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneStats, PaneView, RenderConfig, Renderer,
};

const COLS: u16 = 6;
const ROWS: u16 = 3;
const RED: Rgb = Rgb { r: 200, g: 0, b: 0 };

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

/// 第 0 行 "ab"，b 闪烁、带下划线、红底；第 1 行 "cd" 不闪；第 2 行是带闪烁属性的空格
fn snapshot() -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    s.reset(COLS, ROWS);
    s.cursor.visible = false;
    let cell = |ch| Cell { ch, ..Cell::BLANK };
    s.rows[0].cells[0] = cell('a');
    s.rows[0].cells[1] = Cell {
        ch: 'b',
        bg: Color::rgb(RED),
        flags: (CellFlags::BLINK).with_underline(UnderlineStyle::Single),
        ..Cell::BLANK
    };
    s.rows[1].cells[0] = cell('c');
    s.rows[1].cells[1] = cell('d');
    for c in 0..3 {
        s.rows[2].cells[c].flags = CellFlags::BLINK;
    }
    s
}

fn frame(r: &mut Renderer, pane: &mut PaneView, snap: &mut RenderSnapshot) -> (PaneStats, Vec<u8>) {
    let st = match r.render(pane, snap) {
        FrameOutcome::Presented(st) => st,
        other => panic!("{other:?}"),
    };
    (st, r.read_offscreen().unwrap().2)
}

#[test]
fn blinking_text_hides_in_the_off_phase_and_rebuilds_only_its_row() {
    let mut r = renderer();
    let m = r.cell_metrics();
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    let w = COLS as usize * cw;
    // 第 row 行第 col 格的像素
    let cell = |px: &[u8], row: usize, col: usize| -> Vec<u8> {
        (row * ch..(row + 1) * ch)
            .flat_map(|y| px[(y * w + col * cw) * 4..(y * w + (col + 1) * cw) * 4].to_vec())
            .collect()
    };
    let mut pane = PaneView::default();
    let mut snap = snapshot();
    assert!(!pane.has_blinking_text());
    snap.damage.full = true;
    let (_, on) = frame(&mut r, &mut pane, &mut snap);
    assert!(pane.has_blinking_text());
    // 同样红底、什么字都没有的一格，用来对照
    let mut blank = snapshot();
    blank.rows[0].cells[1].ch = ' ';
    blank.rows[0].cells[1].flags = CellFlags::empty();
    let mut ref_pane = PaneView::default();
    blank.damage.full = true;
    let (_, empty) = frame(&mut renderer(), &mut ref_pane, &mut blank);
    assert_ne!(cell(&on, 0, 1), cell(&empty, 0, 1), "亮相位应当画着 b");

    pane.set_text_blink_on(false);
    let (st, off) = frame(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 1, "只该重建有闪烁文字的那一行: {st:?}");
    // 灭相位里字藏起来了，但仍算有闪烁文字，否则 app 停掉唤醒，字就一直藏着
    assert!(pane.has_blinking_text());
    assert_eq!(
        cell(&off, 0, 1),
        cell(&empty, 0, 1),
        "灭相位还画着字或下划线，或者背景没画"
    );
    assert_eq!(cell(&off, 0, 0), cell(&on, 0, 0), "不闪的 a 跟着变了");
    assert_eq!(cell(&off, 1, 0), cell(&on, 1, 0));
    // 相位没变：不重建
    let (st, _) = frame(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 0, "{st:?}");
    pane.set_text_blink_on(true);
    let (st, back) = frame(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 1, "{st:?}");
    assert!(back == on, "亮相位的画面和一开始不一样");
}

/// 只有带闪烁属性的空格：没有看得见的闪烁文字，app 不该为它安排定时器；闪烁的字被改掉以后也一样
#[test]
fn blinking_spaces_do_not_count_as_blinking_text() {
    let mut r = renderer();
    let mut pane = PaneView::default();
    let mut snap = snapshot();
    snap.rows[0].cells[1].flags = CellFlags::empty();
    snap.damage.full = true;
    frame(&mut r, &mut pane, &mut snap);
    assert!(!pane.has_blinking_text());
    snap.rows[0].cells[1].flags = CellFlags::BLINK;
    snap.damage.full = true;
    frame(&mut r, &mut pane, &mut snap);
    assert!(pane.has_blinking_text());
    snap.rows[0].cells[1].flags = CellFlags::empty();
    snap.damage.full = true;
    frame(&mut r, &mut pane, &mut snap);
    assert!(!pane.has_blinking_text());
}

/// 内容整体上移以后，闪烁文字所在的行跟着走：切相位时重建的是它现在所在的行
#[test]
fn blinking_rows_follow_scrolling() {
    let mut r = renderer();
    let m = r.cell_metrics();
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    let w = COLS as usize * cw;
    let mut pane = PaneView::default();
    let mut snap = RenderSnapshot::default();
    snap.reset(COLS, ROWS);
    snap.cursor.visible = false;
    // 光标放在最后一行：光标所在的行在上移以后会重建，不能让它碰巧把第 0 行也重建了
    snap.cursor.point = ViewPoint { row: 2, col: 5 };
    snap.rows[1].cells[1] = Cell {
        ch: 'b',
        bg: Color::rgb(RED),
        flags: CellFlags::BLINK,
        ..Cell::BLANK
    };
    snap.damage.full = true;
    frame(&mut r, &mut pane, &mut snap);
    // 上移一行：闪烁的字到了第 0 行，那一行没有 damage，不重建
    snap.scroll_rows(1);
    let (st, _) = frame(&mut r, &mut pane, &mut snap);
    // 重建的是新露出的第 2 行和光标挪过的行，第 0 行不在里面
    assert!(!st.full && st.rows_rebuilt < ROWS as usize, "{st:?}");
    pane.set_text_blink_on(false);
    let (st, off) = frame(&mut r, &mut pane, &mut snap);
    assert_eq!(st.rows_rebuilt, 1, "{st:?}");
    // 这一格没有下划线：灭相位仍算有闪烁文字只能靠字本身
    assert!(pane.has_blinking_text());
    // 第 0 行第 1 格只剩红底
    let red = (0..ch)
        .flat_map(|y| (cw..2 * cw).map(move |x| (x, y)))
        .all(|(x, y)| off[(y * w + x) * 4..(y * w + x) * 4 + 3] == [RED.r, RED.g, RED.b]);
    assert!(red, "上移以后闪烁的字在灭相位还画着");
}

/// 第 0 行第 1 格放 `target`（换成红底）：亮相位画着东西；两个相位都算有闪烁文字；灭相位只剩红底
fn hides_in_the_off_phase(target: Cell) {
    let mut r = renderer();
    let m = r.cell_metrics();
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    let w = COLS as usize * cw;
    let cell = |px: &[u8]| -> Vec<u8> {
        (0..ch)
            .flat_map(|y| px[(y * w + cw) * 4..(y * w + 2 * cw) * 4].to_vec())
            .collect()
    };
    let one = |c: Cell| {
        let mut s = RenderSnapshot::default();
        s.reset(COLS, ROWS);
        s.cursor.visible = false;
        s.rows[0].cells[1] = Cell {
            bg: Color::rgb(RED),
            ..c
        };
        s.damage.full = true;
        s
    };
    let (_, empty) = frame(
        &mut renderer(),
        &mut PaneView::default(),
        &mut one(Cell::BLANK),
    );
    let mut pane = PaneView::default();
    let mut snap = one(target);
    let (_, on) = frame(&mut r, &mut pane, &mut snap);
    assert!(pane.has_blinking_text(), "亮相位: {target:?}");
    assert_ne!(cell(&on), cell(&empty), "亮相位什么都没画: {target:?}");
    pane.set_text_blink_on(false);
    let (_, off) = frame(&mut r, &mut pane, &mut snap);
    assert!(pane.has_blinking_text(), "灭相位: {target:?}");
    assert_eq!(cell(&off), cell(&empty), "灭相位还画着东西: {target:?}");
}

/// 字和空格各一次：空格上只有删除线，它也得算闪烁文字
#[test]
fn blinking_strikethrough_hides_in_the_off_phase() {
    for ch in ['x', ' '] {
        hides_in_the_off_phase(Cell {
            ch,
            flags: CellFlags::BLINK | CellFlags::STRIKE,
            ..Cell::BLANK
        });
    }
}

/// 带下划线的闪烁空格画得出东西，算闪烁文字；灭相位里它的下划线藏起来，也还算
#[test]
fn blinking_underlined_space_counts_and_hides() {
    hides_in_the_off_phase(Cell {
        flags: CellFlags::BLINK.with_underline(UnderlineStyle::Single),
        ..Cell::BLANK
    });
}

/// 只带超链接或下划线颜色的闪烁空格画不出东西，不算；带组合字符的空格算
#[test]
fn blinking_spaces_count_only_when_they_draw_something() {
    let mut r = renderer();
    let check = |r: &mut Renderer, extra: CellExtra, want: bool| {
        let mut snap = RenderSnapshot::default();
        snap.reset(COLS, ROWS);
        snap.cursor.visible = false;
        snap.rows[0].cells[1].flags = CellFlags::BLINK;
        snap.rows[0].push_extra(1, extra);
        snap.damage.full = true;
        let mut pane = PaneView::default();
        frame(r, &mut pane, &mut snap);
        assert_eq!(pane.has_blinking_text(), want, "{extra:?}");
    };
    let link = HyperlinkId(NonZeroU32::new(1).unwrap());
    check(
        &mut r,
        CellExtra {
            hyperlink: Some(link),
            ..Default::default()
        },
        false,
    );
    check(
        &mut r,
        CellExtra {
            underline_color: Color::rgb(RED),
            ..Default::default()
        },
        false,
    );
    let mut row = RenderSnapshot::default();
    row.reset(COLS, ROWS);
    let grapheme = Some(row.rows[0].push_text(" \u{301}"));
    check(
        &mut r,
        CellExtra {
            grapheme,
            ..Default::default()
        },
        true,
    );
}
