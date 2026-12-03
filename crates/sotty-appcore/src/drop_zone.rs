//! 拖放落在 pane 上时分到哪一边（拖放阶段 B1，用户 10-25 定）：同一个 tab 里拖 pane 有边缘区和
//! 中间区（换位置），别的情况（tab 拖进 pane）只按最近的边分。只有纯计算和预览的绘制命令，app
//! 负责接线（`session/dragdrop.rs`）。

use sotty_render::theme::UiColors;
use sotty_render::ui::{Border, Rect, RectStyle, Rgba, UiList};

use crate::pane_tree::{Layout, PaneId, SplitDir};

/// 有中间区时，离边不到这个方向尺寸的几分之一算边缘区（用户定 1/3，真窗口里再调）。
pub const EDGE: f32 = 1.0 / 3.0;

/// 预览：铺在要占的那一半上的强调色的不透明度，圆角边框的粗细、圆角和往里缩的距离（逻辑 pt）。
/// 照用户给的截图估的，真窗口里再调。
const FILL_ALPHA: f32 = 0.2;
const BORDER: f32 = 2.0;
const RADIUS: f32 = 8.0;
const INSET: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// 分到这一边：新内容占 pane 的这一半。
    Edge(SplitDir),
    /// 中间区：两个 pane 换位置。
    Center,
}

/// 指针 `at` 落在 pane（`rect`，逻辑 pt）的哪个区。`center`：有没有中间区。`fits(dir)`：分到那一边
/// 以后放不放得下（最小尺寸、层数）。
/// - 有中间区：离某条边不到 [`EDGE`] 就分到那一边，离几条边都近时取最近的；放不下的边不算，都不算
///   时是中间区。
/// - 没有中间区：取最近的边，放不下的跳过；四条都放不下时是 None（不收）。
///
/// 远近按离边的距离和那个方向尺寸的比值比，免得窄长的 pane 总是落到长边上。指针在 `rect` 外面时
/// （分隔线、留白上，取了最近的 pane）先夹进 `rect`。一样近时按左、右、上、下的顺序。
pub fn zone(
    rect: Rect,
    at: (f32, f32),
    center: bool,
    fits: impl Fn(SplitDir) -> bool,
) -> Option<Zone> {
    let frac = |p: f32, start: f32, len: f32| {
        if len > 0.0 {
            ((p - start) / len).clamp(0.0, 1.0)
        } else {
            0.5
        }
    };
    let (fx, fy) = (frac(at.0, rect.x, rect.w), frac(at.1, rect.y, rect.h));
    let mut edges = [
        (fx, SplitDir::Left),
        (1.0 - fx, SplitDir::Right),
        (fy, SplitDir::Up),
        (1.0 - fy, SplitDir::Down),
    ];
    edges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let edge = edges
        .iter()
        .filter(|(d, _)| !center || *d < EDGE)
        .find(|(_, dir)| fits(*dir));
    match edge {
        Some(&(_, dir)) => Some(Zone::Edge(dir)),
        None if center => Some(Zone::Center),
        None => None,
    }
}

/// 离 `at` 最近的 pane（指针在 pane 里时就是它）。指针在分隔线、留白上时也落到一个 pane 上
/// （用户定的 N2）。没有 pane 时是 None。
pub fn nearest(layout: &Layout, at: (f32, f32)) -> Option<(PaneId, Rect)> {
    let gap = |r: &Rect| {
        let dx = (r.x - at.0).max(at.0 - (r.x + r.w)).max(0.0);
        let dy = (r.y - at.1).max(at.1 - (r.y + r.h)).max(0.0);
        dx * dx + dy * dy
    };
    layout
        .panes
        .iter()
        .min_by(|a, b| gap(&a.1).total_cmp(&gap(&b.1)))
        .copied()
}

/// 松手以后新内容占 pane 的哪一块：分到一边时是那一半，换位置时是整个 pane。
pub fn area(rect: Rect, zone: Zone) -> Rect {
    let (hw, hh) = (rect.w / 2.0, rect.h / 2.0);
    match zone {
        Zone::Center => rect,
        Zone::Edge(SplitDir::Left) => Rect::new(rect.x, rect.y, hw, rect.h),
        Zone::Edge(SplitDir::Right) => Rect::new(rect.x + hw, rect.y, rect.w - hw, rect.h),
        Zone::Edge(SplitDir::Up) => Rect::new(rect.x, rect.y, rect.w, hh),
        Zone::Edge(SplitDir::Down) => Rect::new(rect.x, rect.y + hh, rect.w, rect.h - hh),
    }
}

/// 画落点的预览（先清掉 `ui`）：`area` 里铺一层半透明的强调色，四周画往里缩的圆角实线边框。
/// 换位置时 `swap_with`（被拖的 pane）也铺一层，不画边框（用户的截图里没有这种情况，先这样，
/// 真窗口里看）。
pub fn build(ui: &mut UiList, area: Rect, swap_with: Option<Rect>, colors: &UiColors) {
    let a = colors.accent;
    let fill = Rgba::new(a.r, a.g, a.b, (FILL_ALPHA * 255.0).round() as u8);
    let inset = |r: Rect| {
        Rect::new(
            r.x + INSET,
            r.y + INSET,
            (r.w - 2.0 * INSET).max(0.0),
            (r.h - 2.0 * INSET).max(0.0),
        )
    };
    ui.clear();
    if let Some(r) = swap_with {
        ui.rect(
            inset(r),
            RectStyle {
                fill: Some(fill),
                border: None,
                radius: RADIUS,
            },
        );
    }
    ui.rect(
        inset(area),
        RectStyle {
            fill: Some(fill),
            border: Some(Border {
                width: BORDER,
                color: Rgba::new(a.r, a.g, a.b, 0xff),
            }),
            radius: RADIUS,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANE: Rect = Rect {
        x: 100.0,
        y: 50.0,
        w: 600.0,
        h: 300.0,
    };

    fn all(_: SplitDir) -> bool {
        true
    }

    /// 有中间区：离边不到 1/3 是边缘区，其余是中间区；离两条边都近时取更近的（按比例）。
    #[test]
    fn with_a_center_the_outer_thirds_split() {
        let z = |x, y| zone(PANE, (x, y), true, all);
        assert_eq!(z(400.0, 200.0), Some(Zone::Center));
        assert_eq!(z(100.0 + 199.0, 200.0), Some(Zone::Edge(SplitDir::Left)));
        assert_eq!(z(100.0 + 201.0, 200.0), Some(Zone::Center));
        assert_eq!(z(700.0 - 199.0, 200.0), Some(Zone::Edge(SplitDir::Right)));
        assert_eq!(z(400.0, 50.0 + 99.0), Some(Zone::Edge(SplitDir::Up)));
        assert_eq!(z(400.0, 350.0 - 99.0), Some(Zone::Edge(SplitDir::Down)));
        // 左上角：离左边 0.1、离上边 0.2，取左。
        assert_eq!(z(160.0, 110.0), Some(Zone::Edge(SplitDir::Left)));
        assert_eq!(z(220.0, 80.0), Some(Zone::Edge(SplitDir::Up)));
    }

    /// 没有中间区：哪里都按最近的边分，正中间也一样。
    #[test]
    fn without_a_center_the_nearest_edge_wins() {
        let z = |x, y| zone(PANE, (x, y), false, all);
        assert_eq!(
            z(400.0, 200.0),
            Some(Zone::Edge(SplitDir::Left)),
            "a tie: left first"
        );
        assert_eq!(z(390.0, 200.0), Some(Zone::Edge(SplitDir::Left)));
        assert_eq!(z(410.0, 200.0), Some(Zone::Edge(SplitDir::Right)));
        // 按比例：离上边 60 pt（0.2）比离左边 150 pt（0.25）近。
        assert_eq!(z(250.0, 110.0), Some(Zone::Edge(SplitDir::Up)));
        assert_eq!(z(400.0, 349.0), Some(Zone::Edge(SplitDir::Down)));
        // 指针在 pane 外面：夹进来算。
        assert_eq!(z(80.0, 200.0), Some(Zone::Edge(SplitDir::Left)));
        assert_eq!(z(400.0, 400.0), Some(Zone::Edge(SplitDir::Down)));
    }

    /// 放不下的边不算：有中间区时退回中间区，没有时取下一条近的，都放不下时不收。
    #[test]
    fn edges_that_do_not_fit_are_skipped() {
        let across = |d: SplitDir| matches!(d, SplitDir::Up | SplitDir::Down);
        assert_eq!(zone(PANE, (120.0, 200.0), true, across), Some(Zone::Center));
        assert_eq!(
            zone(PANE, (120.0, 120.0), true, across),
            Some(Zone::Edge(SplitDir::Up)),
            "near the top too"
        );
        assert_eq!(
            zone(PANE, (120.0, 210.0), false, across),
            Some(Zone::Edge(SplitDir::Down))
        );
        assert_eq!(zone(PANE, (120.0, 200.0), false, |_| false), None);
        assert_eq!(
            zone(PANE, (120.0, 200.0), true, |_| false),
            Some(Zone::Center)
        );
    }

    /// 最近的 pane：在 pane 里就是它，在分隔线、留白上取离得最近的。
    #[test]
    fn the_nearest_pane_covers_dividers_and_margins() {
        let mut ids = crate::pane_tree::PaneIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        let layout = Layout {
            panes: vec![
                (a, Rect::new(0.0, 0.0, 400.0, 300.0)),
                (b, Rect::new(401.0, 0.0, 399.0, 300.0)),
            ],
            dividers: Vec::new(),
        };
        let id = |x, y| nearest(&layout, (x, y)).map(|(id, _)| id);
        assert_eq!(id(10.0, 10.0), Some(a));
        assert_eq!(id(400.2, 10.0), Some(a));
        assert_eq!(id(400.8, 10.0), Some(b));
        assert_eq!(id(900.0, -50.0), Some(b));
        assert_eq!(nearest(&Layout::default(), (0.0, 0.0)), None);
    }

    #[test]
    fn the_area_is_the_half_taken() {
        assert_eq!(
            area(PANE, Zone::Edge(SplitDir::Left)),
            Rect::new(100.0, 50.0, 300.0, 300.0)
        );
        assert_eq!(
            area(PANE, Zone::Edge(SplitDir::Right)),
            Rect::new(400.0, 50.0, 300.0, 300.0)
        );
        assert_eq!(
            area(PANE, Zone::Edge(SplitDir::Up)),
            Rect::new(100.0, 50.0, 600.0, 150.0)
        );
        assert_eq!(
            area(PANE, Zone::Edge(SplitDir::Down)),
            Rect::new(100.0, 200.0, 600.0, 150.0)
        );
        assert_eq!(area(PANE, Zone::Center), PANE);
    }

    /// 离屏画预览：要占的地方铺一层介于底色和强调色之间的颜色，边框是强调色，往里缩的那一圈不画；
    /// 换位置时被拖的 pane 也铺一层、没有边框。
    #[test]
    fn the_preview_renders_offscreen() {
        crate::test_util::with_deadline(
            "the_preview_renders_offscreen_body",
            crate::test_util::GPU_DEADLINE,
            the_preview_renders_offscreen_body,
        );
    }

    fn the_preview_renders_offscreen_body() {
        use std::sync::Arc;

        use sotty_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0_f32;
        let (w, h) = (400.0_f32, 200.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let colors = sotty_render::theme::Theme::dark().ui;
        let mut render = |swap_with: Option<Rect>| {
            let mut ui = UiList::new(renderer.text_measurer());
            build(
                &mut ui,
                Rect::new(200.0, 0.0, 200.0, 200.0),
                swap_with,
                &colors,
            );
            let mut frame = renderer.begin_frame();
            frame.ui(&mut ui);
            let outcome = frame.present();
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            renderer.read_offscreen().unwrap().2
        };
        let one = render(None);
        let px = |buf: &[u8], x: f32, y: f32| {
            let i = (((y * scale) as u32 * (w * scale) as u32 + (x * scale) as u32) * 4) as usize;
            [buf[i], buf[i + 1], buf[i + 2]]
        };
        let a = colors.accent;
        let accent = [a.r, a.g, a.b];
        let bg = px(&one, 100.0, 100.0);
        let fill = px(&one, 300.0, 100.0);
        assert_ne!(fill, bg);
        for c in 0..3 {
            let (lo, hi) = (bg[c].min(accent[c]), bg[c].max(accent[c]));
            assert!(
                (lo..=hi).contains(&fill[c]),
                "{fill:?} between {bg:?} and {accent:?}"
            );
        }
        assert_eq!(px(&one, 200.0 + INSET + BORDER / 2.0, 100.0), accent);
        assert_eq!(px(&one, 200.0 + INSET / 2.0, 100.0), bg, "inset");
        let two = render(Some(Rect::new(0.0, 0.0, 200.0, 200.0)));
        assert_eq!(px(&two, 100.0, 100.0), fill);
        assert_eq!(px(&two, INSET + BORDER / 2.0, 100.0), fill, "no border");
        assert_eq!(px(&two, 300.0, 100.0), fill);
    }
}
