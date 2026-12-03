//! minimum_contrast 和 bold_is_bright：离屏画出来检查格子里的像素。快照手工构造（不经过内核）。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use sotty_core::{Cell, CellFlags, Color, RenderSnapshot, Rgb};
use sotty_render::{FontConfig, GlyphConfig, GpuContext, PaneView, RenderConfig, Renderer};

const COLS: u16 = 8;
const ROWS: u16 = 2;

fn renderer() -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            fallback: Vec::new(),
            cell_height: 1.0,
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

/// 第 0 行：按 `cells` 依次放；默认背景是黑色（xterm 调色板）
fn snapshot(cells: &[Cell]) -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    s.reset(COLS, ROWS);
    s.cursor.visible = false;
    for (i, c) in cells.iter().enumerate() {
        s.rows[0].cells[i] = *c;
    }
    s
}

/// 每个格子里最亮的像素（RGB 三个通道里取最大）和最亮像素的颜色
fn brightest(r: &mut Renderer, snap: &mut RenderSnapshot) -> Vec<(u8, [u8; 3])> {
    let mut pane = PaneView::default();
    snap.damage.full = true;
    r.render(&mut pane, snap);
    let (w, _, px) = r.read_offscreen().unwrap();
    let m = r.cell_metrics();
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    (0..COLS as usize)
        .map(|c| {
            (0..ch)
                .flat_map(|y| (c * cw..(c + 1) * cw).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let i = (y * w as usize + x) * 4;
                    let p = [px[i], px[i + 1], px[i + 2]];
                    (*p.iter().max().unwrap(), p)
                })
                .max_by_key(|(v, _)| *v)
                .unwrap()
        })
        .collect()
}

fn cell(ch: char, fg: Color, flags: CellFlags) -> Cell {
    Cell {
        ch,
        fg,
        flags,
        ..Cell::BLANK
    }
}

#[test]
fn named_colors_get_the_minimum_contrast_and_others_do_not() {
    let mut r = renderer();
    let mut snap = snapshot(&[
        // 0 号黑字压在默认黑底上：主题色，要调到能看见
        cell('M', Color::indexed(0), CellFlags::empty()),
        // 程序指定的真彩色黑：不动
        cell('M', Color::rgb(Rgb::new(0, 0, 0)), CellFlags::empty()),
        // 程序化字形（块元素）：不动，相邻格子要接得上
        cell('\u{2588}', Color::indexed(0), CellFlags::empty()),
        // 本来就看得见的：不动
        cell('\u{2588}', Color::indexed(1), CellFlags::empty()),
    ]);
    let shot = brightest(&mut r, &mut snap);
    let (v, p) = shot[0];
    assert!(v >= 10, "0 号黑字仍然看不见: {p:?}");
    assert!(v < 60, "只该调到刚好看得见，不能换成白: {p:?}");
    assert_eq!(shot[1].0, 0, "真彩色被改了");
    assert_eq!(shot[2].0, 0, "程序化字形被改了");
    assert_eq!(shot[3].1, [0xcd, 0, 0]);
    // 设成 1 就关掉
    r.set_minimum_contrast(1.0);
    assert_eq!(brightest(&mut r, &mut snap)[0].0, 0);
}

#[test]
fn bold_is_bright_maps_the_first_eight_colors() {
    let mut r = renderer();
    let block = |fg, flags| cell('\u{2588}', fg, flags);
    let mut snap = snapshot(&[
        block(Color::indexed(1), CellFlags::BOLD),
        block(Color::indexed(9), CellFlags::BOLD),
        block(Color::indexed(1), CellFlags::empty()),
        block(Color::indexed(100), CellFlags::BOLD),
    ]);
    let colors = |r: &mut Renderer, snap: &mut RenderSnapshot| -> Vec<[u8; 3]> {
        brightest(r, snap)
            .into_iter()
            .map(|(_, p)| p)
            .take(4)
            .collect()
    };
    let x = sotty_core::Palette::xterm();
    let c = |i: usize| [x.indexed[i].r, x.indexed[i].g, x.indexed[i].b];
    // 默认关：粗体不改颜色
    assert_eq!(colors(&mut r, &mut snap), [c(1), c(9), c(1), c(100)]);
    r.set_bold_is_bright(true);
    // 只有粗体的 0–7 号色换成 8–15 号
    assert_eq!(colors(&mut r, &mut snap), [c(9), c(9), c(1), c(100)]);
}
