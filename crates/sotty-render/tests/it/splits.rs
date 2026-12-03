//! 分屏：一帧画两个 pane（`docs/design/splits.md` §3）。只有活动 pane 画实心光标；每个 pane 的
//! 底色跟着自己的调色板走，pane 之外露出主题背景；`FrameOutcome` 的统计是所有 pane 的合计。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use sotty_core::{Cell, CursorShape, Palette, RenderSnapshot, Rgb, ViewPoint};
use sotty_render::ui::Rect;
use sotty_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneStats, PaneView, RenderConfig, Renderer,
};

const SCALE: f32 = 2.0;
/// 逻辑像素
const PADDING: f32 = 4.0;

struct Split {
    r: Renderer,
    rects: [Rect; 2],
    /// 第一个格子的左上角，物理像素
    origins: [(usize, usize); 2],
    cell: (usize, usize),
}

/// 左右两个 pane，每个 8x3 格，右边多出几个物理像素（除不尽格宽的边缘）。两个 pane 之间空出
/// `gap` 个物理像素（相当于分隔线的位置）
fn config() -> RenderConfig {
    RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            cell_height: 1.0,
            fallback: Vec::new(),
            language: None,
            thicken: false,
        },
        padding: PADDING,
        glyphs: GlyphConfig {
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn split(gap: u32) -> Split {
    let mut r = Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        (1, 1),
        SCALE as f64,
        config(),
        Arc::new(|| {}),
    )
    .unwrap();
    let m = r.cell_metrics();
    let pad = (PADDING * SCALE) as u32;
    let pane_w = 8 * m.cell_w as u32 + 2 * pad + 6;
    let pane_h = 3 * m.cell_h as u32 + 2 * pad;
    r.resize((2 * pane_w + gap, pane_h));
    let (w, h) = (pane_w as f32 / SCALE, pane_h as f32 / SCALE);
    let x1 = (pane_w + gap) as f32 / SCALE;
    let rects = [Rect::new(0.0, 0.0, w, h), Rect::new(x1, 0.0, w, h)];
    for rect in rects {
        let g = r.grid_size_for(rect);
        assert_eq!((g.cols, g.rows), (8, 3));
    }
    // 右边多出的 6 px 两边各分 3 px（`grid_origin_for`）
    let origins = rects.map(|rect| r.grid_origin_for(rect, &PaneView::default()));
    let pad = pad as usize;
    assert_eq!(
        origins.map(|(x, y)| (x as usize, y as usize)),
        [(pad + 3, pad), ((pane_w + gap) as usize + pad + 3, pad)]
    );
    Split {
        r,
        rects,
        origins: origins.map(|(x, y)| (x as usize, y as usize)),
        cell: (m.cell_w as usize, m.cell_h as usize),
    }
}

fn snapshot(bg: Rgb) -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    s.reset(8, 3);
    s.palette = Palette {
        bg,
        fg: Rgb {
            r: 230,
            g: 230,
            b: 230,
        },
        cursor: None,
        ..Palette::xterm()
    };
    s.rows[0].cells[0] = Cell {
        ch: 'a',
        ..Cell::BLANK
    };
    s.cursor.visible = true;
    s.cursor.shape = CursorShape::Block;
    s.cursor.point = ViewPoint { row: 1, col: 2 };
    s
}

const DARK: Rgb = Rgb { r: 0, g: 0, b: 0 };

/// 画一帧，返回每个 pane 的统计和整帧的统计
fn frame(
    s: &mut Split,
    panes: &mut [PaneView; 2],
    snaps: &mut [RenderSnapshot; 2],
) -> ([PaneStats; 2], PaneStats) {
    let mut f = s.r.begin_frame();
    let a = f.pane(&mut panes[0], &mut snaps[0], s.rects[0]);
    let b = f.pane(&mut panes[1], &mut snaps[1], s.rects[1]);
    match f.present() {
        FrameOutcome::Presented(st) | FrameOutcome::NeedsRedraw(st) => ([a, b], st),
        other => panic!("{other:?}"),
    }
}

fn pixel(s: &Split, (x, y): (usize, usize)) -> Rgb {
    let (w, _, px) = s.r.read_offscreen().unwrap();
    let i = (y * w as usize + x) * 4;
    Rgb {
        r: px[i],
        g: px[i + 1],
        b: px[i + 2],
    }
}

/// 第 `pane` 个 pane 里光标格子的中心
fn cursor_center(s: &Split, pane: usize) -> (usize, usize) {
    let (x0, y0) = s.origins[pane];
    let (cw, ch) = s.cell;
    (x0 + 2 * cw + cw / 2, y0 + ch + ch / 2)
}

#[test]
fn only_the_focused_pane_draws_a_solid_cursor() {
    let mut s = split(0);
    let mut panes = [PaneView::default(), PaneView::default()];
    let mut snaps = [snapshot(DARK), snapshot(DARK)];
    panes[1].set_focused(false);
    frame(&mut s, &mut panes, &mut snaps);
    // 实心块把格子填成光标色（前景色）；空心框只有边，格子中心还是背景
    assert!(
        pixel(&s, cursor_center(&s, 0)).g > 200,
        "活动 pane 是实心块"
    );
    assert_eq!(
        pixel(&s, cursor_center(&s, 1)),
        DARK,
        "另一个 pane 是空心框"
    );
    let (x0, y0) = s.origins[1];
    let (cw, ch) = s.cell;
    assert!(
        pixel(&s, (x0 + 2 * cw + cw / 2, y0 + ch)).g > 200,
        "空心框的上边要画出来"
    );

    // 焦点换过去：只重建光标那一行
    panes[0].set_focused(false);
    panes[1].set_focused(true);
    let ([a, b], _) = frame(&mut s, &mut panes, &mut snaps);
    assert_eq!(pixel(&s, cursor_center(&s, 0)), DARK);
    assert!(pixel(&s, cursor_center(&s, 1)).g > 200);
    assert_eq!((a.rows_rebuilt, b.rows_rebuilt), (1, 1), "{a:?} {b:?}");
}

#[test]
fn each_pane_fills_its_rect_with_its_own_background() {
    let mut s = split(0);
    let blue = Rgb {
        r: 10,
        g: 20,
        b: 120,
    };
    let red = Rgb {
        r: 150,
        g: 30,
        b: 30,
    };
    let mut panes = [PaneView::default(), PaneView::default()];
    let mut snaps = [snapshot(blue), snapshot(red)];
    for snap in &mut snaps {
        snap.cursor.visible = false;
    }
    frame(&mut s, &mut panes, &mut snaps);
    let (cw, ch) = s.cell;
    for (k, bg) in [(0, blue), (1, red)] {
        let (x0, y0) = s.origins[k];
        // padding 的左上角、空白格子、右边除不尽格宽的边缘
        let right = (s.rects[k].x + s.rects[k].w) * SCALE;
        for p in [
            (x0 - 1, y0 - 1),
            (x0 + 5 * cw + cw / 2, y0 + 2 * ch + ch / 2),
            (right as usize - 2, y0 + ch),
        ] {
            assert_eq!(pixel(&s, p), bg, "pane {k} 的 {p:?}");
        }
    }
}

#[test]
fn frame_stats_add_up_all_panes() {
    let mut s = split(0);
    let mut panes = [PaneView::default(), PaneView::default()];
    let mut snaps = [snapshot(DARK), snapshot(DARK)];
    let ([a, b], total) = frame(&mut s, &mut panes, &mut snaps);
    assert_eq!((a.rows_rebuilt, b.rows_rebuilt), (3, 3), "第一帧整屏重建");
    assert_eq!(total.rows_rebuilt, 6, "{total:?}");
    assert_eq!(total.upload_bytes, a.upload_bytes + b.upload_bytes);
    assert!(total.full);

    // 只有第一个 pane 整屏重建：合计仍然算整屏
    snaps[0].damage.full = true;
    let ([a, b], total) = frame(&mut s, &mut panes, &mut snaps);
    assert!(a.full && !b.full, "{a:?} {b:?}");
    assert!(total.full, "{total:?}");
}

/// 多个 pane 时清屏色是主题背景，不是第一个 pane 的：第一个 pane 被 OSC 11 改过背景，第二个
/// 是主题色，第二个 pane 和两个 pane 之间的缝都露出主题色
#[test]
fn several_panes_clear_to_the_theme_background() {
    let mut s = split(6);
    let theme = s.r.theme().terminal.bg;
    let blue = Rgb {
        r: 10,
        g: 20,
        b: 120,
    };
    assert_ne!(theme, blue);
    let mut panes = [PaneView::default(), PaneView::default()];
    let mut snaps = [snapshot(blue), snapshot(theme)];
    for snap in &mut snaps {
        snap.cursor.visible = false;
    }
    frame(&mut s, &mut panes, &mut snaps);
    let (cw, ch) = s.cell;
    let (x0, y0) = s.origins[0];
    assert_eq!(pixel(&s, (x0 + 5 * cw, y0 + ch)), blue, "第一个 pane");
    let (x1, y1) = s.origins[1];
    assert_eq!(pixel(&s, (x1 + 5 * cw, y1 + ch)), theme, "第二个 pane");
    let gap = (s.rects[1].x * SCALE) as usize - 3;
    assert_eq!(pixel(&s, (gap, y0 + ch)), theme, "pane 之间的缝");

    // 只有一个 pane 时清屏色还是它自己的背景
    let mut one = PaneView::default();
    let rect = s.rects[0];
    let mut f = s.r.begin_frame();
    f.pane(&mut one, &mut snaps[0], rect);
    f.present();
    assert_eq!(
        pixel(&s, (gap, y0 + ch)),
        blue,
        "一个 pane 时 rect 外面也是它的背景"
    );
}

/// 网格在 pane 的矩形里居中：余量左右、上下平分，奇数的 1 px 给右边和底边。第一个格子正好画在
/// `grid_origin_for` 报的位置（app 按它把指针换算成格子）
#[test]
fn the_grid_is_centered_where_grid_origin_for_says() {
    let mut s = split(0);
    let (cw, ch) = s.cell;
    let pad = (PADDING * SCALE) as usize;
    let (w, h) = (8 * cw + 2 * pad + 7, 3 * ch + 2 * pad + 5);
    s.r.resize((w as u32, h as u32));
    let rect = Rect::new(0.0, 0.0, w as f32 / SCALE, h as f32 / SCALE);
    let g = s.r.grid_size_for(rect);
    assert_eq!((g.cols, g.rows), (8, 3));
    let (x0, y0) = (pad + 3, pad + 2);
    assert_eq!(
        s.r.grid_origin_for(rect, &PaneView::default()),
        (x0 as u32, y0 as u32)
    );
    let mut snap = snapshot(DARK);
    snap.rows[0].cells[0] = Cell::BLANK;
    snap.cursor.point = ViewPoint { row: 0, col: 0 };
    let mut pane = PaneView::default();
    let mut f = s.r.begin_frame();
    f.pane(&mut pane, &mut snap, rect);
    assert!(matches!(f.present(), FrameOutcome::Presented(_)));
    // 实心块光标填满第一个格子
    let lit = |p| pixel(&s, p).g > 200;
    assert!(lit((x0, y0)) && lit((x0 + cw - 1, y0 + ch - 1)));
    for p in [(x0 - 1, y0), (x0, y0 - 1), (x0 + cw, y0), (x0, y0 + ch)] {
        assert!(!lit(p), "{p:?}");
    }
}

/// 停住水平方向（拖侧栏、左右分屏的竖线期间）：x 留在开始停时的位置，变宽多出的空白落在右边；
/// 窄到放不下时夹到剩下的空白以内，宽回来再回到原处；y 照常居中。`grid_origin_for` 报的和画的
/// 一样。放开以后回到居中，同一个 PaneView 不用别的触发就按新位置整屏重画
#[test]
fn a_held_axis_keeps_its_place_and_is_clamped() {
    let mut s = split(0);
    let (cw, ch) = s.cell;
    let pad = (PADDING * SCALE) as usize;
    let mut snap = snapshot(DARK);
    snap.rows[0].cells[0] = Cell::BLANK;
    snap.cursor.point = ViewPoint { row: 0, col: 0 };
    let mut pane = PaneView::default();
    // (停住的方向, 宽出的空白, 高出的空白, 第一个格子的位置)
    let cases = [
        ([false, false], 7, 5, (pad + 3, pad + 2)),
        ([true, false], 7, 5, (pad + 3, pad + 2)),
        ([true, false], 12, 9, (pad + 3, pad + 4)),
        ([true, false], 1, 9, (pad + 1, pad + 4)),
        ([true, false], 9, 9, (pad + 3, pad + 4)),
        ([false, false], 9, 9, (pad + 4, pad + 4)),
    ];
    for (hold, dw, dh, (x0, y0)) in cases {
        let (w, h) = (8 * cw + 2 * pad + dw, 3 * ch + 2 * pad + dh);
        s.r.resize((w as u32, h as u32));
        let rect = Rect::new(0.0, 0.0, w as f32 / SCALE, h as f32 / SCALE);
        s.r.set_grid_hold(hold);
        let case = format!("{hold:?} +{dw} +{dh}");
        assert_eq!(
            s.r.grid_origin_for(rect, &pane),
            (x0 as u32, y0 as u32),
            "{case}"
        );
        let mut f = s.r.begin_frame();
        f.pane(&mut pane, &mut snap, rect);
        assert!(matches!(f.present(), FrameOutcome::Presented(_)));
        // 实心块光标填满第一个格子
        let lit = |p| pixel(&s, p).g > 200;
        assert!(lit((x0, y0)) && lit((x0 + cw - 1, y0 + ch - 1)), "{case}");
        for p in [(x0 - 1, y0), (x0, y0 - 1), (x0 + cw, y0), (x0, y0 + ch)] {
            assert!(!lit(p), "{case} {p:?}");
        }
    }
}

/// pane 挪到别的窗口（换了一个渲染器）：网格离留白的距离跟着走，那边停住的方向照样沿用，
/// `grid_origin_for` 报的和换过去以后画的一样
#[test]
fn a_moved_pane_keeps_its_held_place() {
    let mut snap = snapshot(DARK);
    snap.rows[0].cells[0] = Cell::BLANK;
    snap.cursor.point = ViewPoint { row: 0, col: 0 };
    let mut pane = PaneView::default();
    let mut draw = |s: &mut Split, dw: usize, dh: usize| {
        let (cw, ch) = s.cell;
        let pad = (PADDING * SCALE) as usize;
        let (w, h) = (8 * cw + 2 * pad + dw, 3 * ch + 2 * pad + dh);
        s.r.resize((w as u32, h as u32));
        let rect = Rect::new(0.0, 0.0, w as f32 / SCALE, h as f32 / SCALE);
        let said = s.r.grid_origin_for(rect, &pane);
        let mut f = s.r.begin_frame();
        f.pane(&mut pane, &mut snap, rect);
        assert!(matches!(f.present(), FrameOutcome::Presented(_)));
        let (x0, y0) = (said.0 as usize, said.1 as usize);
        let lit = |p| pixel(s, p).g > 200;
        assert!(lit((x0, y0)) && !lit((x0 - 1, y0)) && !lit((x0, y0 - 1)));
        (x0 - pad, y0 - pad)
    };
    let mut a = split(0);
    assert_eq!(draw(&mut a, 7, 5), (3, 2));
    let mut b = split(0);
    b.r.set_grid_hold([true, true]);
    assert_eq!(draw(&mut b, 12, 9), (3, 2), "held in the new window");
}

/// 1.5 倍、矩形的边落在半个像素上时（窗口宽度除不尽、侧栏拖到小数位置），第一个格子也正好画在
/// `grid_origin_for` 报的位置。左右的余量差 1 到 2 px 是取整造成的，不检查（a5b 复查）
#[test]
fn the_grid_origin_matches_the_drawing_at_one_and_a_half() {
    let scale = 1.5_f32;
    let mut r = Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        (900, 300),
        f64::from(scale),
        config(),
        Arc::new(|| {}),
    )
    .unwrap();
    let m = r.cell_metrics();
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    for (x, y, w, h) in [
        (0.0, 0.0, 300.0, 120.0),
        (10.9, 3.5, 287.4, 101.7),
        (201.25, 0.7, 197.9, 133.3),
        (55.75, 20.25, 333.3, 77.7),
    ] {
        let rect = Rect::new(x, y, w, h);
        let (x0, y0) = r.grid_origin_for(rect, &PaneView::default());
        let (x0, y0) = (x0 as usize, y0 as usize);
        let mut snap = snapshot(DARK);
        snap.rows[0].cells[0] = Cell::BLANK;
        snap.cursor.point = ViewPoint { row: 0, col: 0 };
        let mut pane = PaneView::default();
        let mut f = r.begin_frame();
        f.pane(&mut pane, &mut snap, rect);
        assert!(matches!(f.present(), FrameOutcome::Presented(_)));
        let (pw, _, px) = r.read_offscreen().unwrap();
        // 实心块光标填满第一个格子
        let lit = |(px_x, px_y): (usize, usize)| px[(px_y * pw as usize + px_x) * 4 + 1] > 200;
        let case = format!("{rect:?} origin {:?}", (x0, y0));
        assert!(lit((x0, y0)) && lit((x0 + cw - 1, y0 + ch - 1)), "{case}");
        for p in [(x0 - 1, y0), (x0, y0 - 1), (x0 + cw, y0), (x0, y0 + ch)] {
            assert!(!lit(p), "{case} {p:?}");
        }
    }
}
