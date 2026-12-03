//! pane 顶边的控件（macos-shell.md 4a-6，阶段 B1c）：指针靠近 pane 的顶边时出现，盖在第一行字
//! 上面。顶边中间是抓手（三个点），按住拖过 4 pt 就开系统的拖动会话（sotty.h 的 BEGIN_PANE_DRAG）；
//! 右上角是放大（放大着时是还原）和关闭两个按钮。在终端区按下拖动本来是选文字，所以拖 pane 要另一个
//! 起点；修饰键拖看不出来，⌥ 拖又已经是矩形选择。
//!
//! 看得到两个以上 pane、或者 tab 放大着时显示；只有一个 pane 时都不显示（关闭有 tab 上的 ×）。放大
//! 着时只有两个按钮，没有抓手（放大时不能拖）。pane 窄得抓手和按钮挤在一起时只留按钮。拖着的时候
//! 不显示。
//!
//! 放大着时还原那一格一直显示，指针不靠近顶边也在：一看就知道这个 pane 是放大的、tab 里不止一个
//! pane。它就在两格胶囊左边那格的位置，指针靠近时胶囊往右展开出关闭，离开后缩回这一格。这一格是
//! 静止的，跟着别的原因画的帧一起画，不另要帧。这里只有纯计算和绘制命令，app 负责接线。

use sotty_render::theme::UiColors;
use sotty_render::ui::{Icon, Rect, RectStyle, Rgba, UiList};

/// 抓手的胶囊（逻辑 pt）：离 pane 顶边往下 [`TOP`]，水平居中。按钮的胶囊同高、同底色。
const WIDTH: f32 = 30.0;
const HEIGHT: f32 = 12.0;
const TOP: f32 = 6.0;
/// 三个点：直径和圆心间距。
const DOT: f32 = 3.0;
const DOT_GAP: f32 = 6.0;
/// 抓手的命中区：以胶囊为中心 44×24 pt。
const HIT_WIDTH: f32 = 44.0;
const HIT_HEIGHT: f32 = 24.0;
/// 右上角的按钮：一个胶囊里两格，每格这么宽，胶囊离 pane 右边 [`TOP`]。图标和 tab 上的 × 一样大。
const BUTTON: f32 = 20.0;
const ICON: f32 = 8.0;
/// 指针离顶边多近时显示：只在靠近时出现，平时不挡第一行字。往上多算 [`ABOVE`]：指针在分隔线上
/// 靠近这个 pane 时也显示。
const SHOW_WITHIN: f32 = 24.0;
const ABOVE: f32 = 3.0;

/// 顶边控件里的一样东西。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// 三个点，拖它挪 pane。
    Grip,
    /// 放大；放大着时是还原。
    Zoom,
    Close,
}

/// 一个 pane 的顶边控件怎么画：`pane` 是整个 pane 的矩形（含边距），`zoomed` 时 tab 放大着，
/// `hot` 是指针下的那一样（颜色深一点）。`near`：指针靠近顶边，整套控件都画；否则只画放大着时
/// 常驻的还原那一格（没放大时不画）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub pane: Rect,
    pub zoomed: bool,
    pub hot: Option<Part>,
    pub near: bool,
}

/// `pane` 的抓手画在哪里。
pub fn capsule(pane: Rect) -> Rect {
    Rect::new(pane.x + (pane.w - WIDTH) / 2.0, pane.y + TOP, WIDTH, HEIGHT)
}

/// 右上角两个按钮的胶囊。
pub fn buttons(pane: Rect) -> Rect {
    let w = 2.0 * BUTTON;
    Rect::new(pane.x + pane.w - TOP - w, pane.y + TOP, w, HEIGHT)
}

/// 按钮 `part`（Zoom 或 Close）在胶囊里的那一格。
fn slot(pane: Rect, part: Part) -> Rect {
    let b = buttons(pane);
    let i = if part == Part::Close { 1.0 } else { 0.0 };
    Rect::new(b.x + i * BUTTON, b.y, BUTTON, HEIGHT)
}

/// 抓手的命中区。
fn grip_hit(pane: Rect) -> Rect {
    let c = capsule(pane);
    Rect::new(
        c.x + (c.w - HIT_WIDTH) / 2.0,
        c.y + (c.h - HIT_HEIGHT) / 2.0,
        HIT_WIDTH,
        HIT_HEIGHT,
    )
}

/// 按钮的命中区：竖直方向和抓手的一样高，水平方向就是那一格（两格挨着，不重叠）。
fn button_hit(pane: Rect, part: Part) -> Rect {
    let s = slot(pane, part);
    let g = grip_hit(pane);
    Rect::new(s.x, g.y, s.w, g.h)
}

/// 抓手和按钮挤在一起（pane 太窄）时不要抓手。
fn has_grip(pane: Rect, zoomed: bool) -> bool {
    !zoomed && grip_hit(pane).x + HIT_WIDTH <= button_hit(pane, Part::Zoom).x
}

fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

/// 指针（逻辑 pt）靠近 `pane` 的顶边，要显示它的控件。
pub fn shows(pane: Rect, x: f32, y: f32) -> bool {
    x >= pane.x && x < pane.x + pane.w && y >= pane.y - ABOVE && y < pane.y + SHOW_WITHIN
}

/// 指针下是哪一样（控件显示着时才算）。按钮先于抓手。
pub fn hit(pane: Rect, zoomed: bool, x: f32, y: f32) -> Option<Part> {
    [Part::Zoom, Part::Close]
        .into_iter()
        .find(|&p| contains(button_hit(pane, p), x, y))
        .or_else(|| {
            (has_grip(pane, zoomed) && contains(grip_hit(pane), x, y)).then_some(Part::Grip)
        })
}

/// 画出来的一样东西。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    Rect(Rect, RectStyle),
    Icon(Rect, Icon, Rgba),
}

/// 画顶边的控件；`shown` 为 None 时不画。
pub fn build(ui: &mut UiList, shown: Option<Shown>, colors: &UiColors) {
    ui.clear();
    for mark in shown.map(|s| marks(s, colors)).unwrap_or_default() {
        match mark {
            Mark::Rect(rect, style) => ui.rect(rect, style),
            Mark::Icon(rect, icon, color) => ui.icon(rect, icon, color),
        }
    }
}

/// 抓手的胶囊和三个点（有抓手时），按钮的胶囊和两个图标。指针下的那一样用 text 色。指针不在顶边
/// 附近时只有放大着常驻的那一格：一格宽的胶囊和还原图标。
fn marks(shown: Shown, colors: &UiColors) -> Vec<Mark> {
    let Shown {
        pane,
        zoomed,
        hot,
        near,
    } = shown;
    if !near && !zoomed {
        return Vec::new();
    }
    let bg = colors.tab_bar_bg;
    let capsule_style = RectStyle {
        fill: Some(Rgba::new(bg.r, bg.g, bg.b, 0xe6)),
        border: None,
        radius: HEIGHT / 2.0,
    };
    let ink = |part| {
        if hot == Some(part) {
            colors.text
        } else {
            colors.text_dim
        }
    };
    let mut out = Vec::new();
    if has_grip(pane, zoomed) {
        let c = capsule(pane);
        out.push(Mark::Rect(c, capsule_style));
        for i in -1..=1 {
            let cx = c.x + c.w / 2.0 + i as f32 * DOT_GAP;
            let dot = Rect::new(cx - DOT / 2.0, c.y + (c.h - DOT) / 2.0, DOT, DOT);
            out.push(Mark::Rect(
                dot,
                RectStyle {
                    fill: Some(ink(Part::Grip)),
                    border: None,
                    radius: DOT / 2.0,
                },
            ));
        }
    }
    let parts: &[Part] = if near {
        &[Part::Zoom, Part::Close]
    } else {
        &[Part::Zoom]
    };
    let pill = if near {
        buttons(pane)
    } else {
        slot(pane, Part::Zoom)
    };
    out.push(Mark::Rect(pill, capsule_style));
    for &part in parts {
        let icon = match part {
            Part::Close => Icon::Close,
            _ => zoom_icon(zoomed),
        };
        let s = slot(pane, part);
        let inner = Rect::new(
            s.x + (s.w - ICON) / 2.0,
            s.y + (s.h - ICON) / 2.0,
            ICON,
            ICON,
        );
        out.push(Mark::Icon(inner, icon, ink(part)));
    }
    out
}

/// 放大按钮的图标：放大着时是还原。
fn zoom_icon(zoomed: bool) -> Icon {
    if zoomed { Icon::Collapse } else { Icon::Expand }
}

/// 指针停在按钮上时的 tooltip（Title-style 的短标签）。抓手没有。
pub fn tooltip(part: Part, zoomed: bool) -> Option<&'static str> {
    match part {
        Part::Grip => None,
        Part::Zoom if zoomed => Some("Exit Zoom"),
        Part::Zoom => Some("Zoom Pane"),
        Part::Close => Some("Close Pane"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANE: Rect = Rect {
        x: 100.0,
        y: 50.0,
        w: 400.0,
        h: 300.0,
    };

    /// 抓手在顶边中间，离顶边 6 pt，盖住第一行字的中间一段（6 pt 的边距放不下 12 pt 高的胶囊）。
    #[test]
    fn the_grip_covers_the_middle_of_the_first_row() {
        let c = capsule(PANE);
        assert_eq!((c.x, c.y, c.w, c.h), (285.0, 56.0, 30.0, 12.0));
        assert!(c.y + c.h > PANE.y + sotty_render::DEFAULT_PADDING);
    }

    /// 两个按钮在右上角：放大在左、关闭在右，离右边 6 pt，和抓手同一行、同高。
    #[test]
    fn the_buttons_sit_in_the_top_right_corner() {
        let b = buttons(PANE);
        assert_eq!((b.x, b.y, b.w, b.h), (454.0, 56.0, 40.0, 12.0));
        assert_eq!(slot(PANE, Part::Zoom).x, 454.0);
        assert_eq!(slot(PANE, Part::Close).x, 474.0);
    }

    #[test]
    fn it_shows_near_the_top_edge() {
        assert!(shows(PANE, 101.0, 50.0));
        assert!(shows(PANE, 499.0, 73.9));
        assert!(shows(PANE, 300.0, 47.0), "on the divider above");
        assert!(!shows(PANE, 300.0, 46.9));
        assert!(!shows(PANE, 300.0, 74.0));
        assert!(!shows(PANE, 99.9, 60.0));
        assert!(!shows(PANE, 500.0, 60.0));
    }

    /// 抓手的命中区 44×24 pt，以胶囊为中心。
    #[test]
    fn the_grip_hit_area_is_44_by_24() {
        let grip = |x, y| hit(PANE, false, x, y) == Some(Part::Grip);
        assert!(grip(278.0, 50.0));
        assert!(grip(321.9, 73.9));
        assert!(!grip(277.9, 60.0));
        assert!(!grip(322.0, 60.0));
        assert!(!grip(300.0, 49.9));
        assert!(!grip(300.0, 74.0));
    }

    /// 按钮各占自己那一格的宽度，高度同抓手；两格挨着，边界上归右边那格。
    #[test]
    fn each_button_hits_its_own_slot() {
        assert_eq!(hit(PANE, false, 454.0, 50.0), Some(Part::Zoom));
        assert_eq!(hit(PANE, false, 473.9, 73.9), Some(Part::Zoom));
        assert_eq!(hit(PANE, false, 474.0, 60.0), Some(Part::Close));
        assert_eq!(hit(PANE, false, 493.9, 60.0), Some(Part::Close));
        assert_eq!(hit(PANE, false, 494.0, 60.0), None);
        assert_eq!(hit(PANE, false, 453.9, 60.0), None);
        assert_eq!(hit(PANE, false, 460.0, 74.0), None);
    }

    /// 放大着：只有按钮，抓手的位置什么也不是。pane 窄得挤在一起时也只留按钮。
    #[test]
    fn zoomed_or_narrow_panes_have_no_grip() {
        assert_eq!(hit(PANE, true, 300.0, 60.0), None);
        assert_eq!(hit(PANE, true, 480.0, 60.0), Some(Part::Close));
        let narrow = Rect::new(0.0, 0.0, 100.0, 300.0);
        assert!(!has_grip(narrow, false));
        assert_eq!(hit(narrow, false, 50.0, 10.0), None);
        assert!(!has_grip(Rect::new(0.0, 0.0, 135.9, 300.0), false));
        assert!(has_grip(Rect::new(0.0, 0.0, 136.0, 300.0), false));
    }

    /// 画出来的：抓手的胶囊和三个点，按钮的胶囊和两个图标；放大着时没有抓手，图标换成还原。
    /// 指针下的那一样用 text 色。
    #[test]
    fn it_draws_three_dots_and_two_buttons() {
        let colors = sotty_render::theme::Theme::default().ui;
        let shown = |zoomed, hot| Shown {
            pane: PANE,
            zoomed,
            hot,
            near: true,
        };
        let split = |marks: Vec<Mark>| {
            let mut rects = Vec::new();
            let mut icons = Vec::new();
            for m in marks {
                match m {
                    Mark::Rect(r, style) => rects.push((r, style.fill)),
                    Mark::Icon(_, icon, color) => icons.push((icon, color)),
                }
            }
            (rects, icons)
        };
        let (rects, icons) = split(marks(shown(false, Some(Part::Close)), &colors));
        assert_eq!(rects.len(), 1 + 3 + 1);
        assert_eq!(rects[0].0, capsule(PANE));
        let dots: Vec<_> = rects[1..4]
            .iter()
            .map(|(r, _)| (r.x + r.w / 2.0, r.w))
            .collect();
        assert_eq!(dots, [(294.0, 3.0), (300.0, 3.0), (306.0, 3.0)]);
        assert!(
            rects[1..4]
                .iter()
                .all(|(_, fill)| *fill == Some(colors.text_dim))
        );
        assert_eq!(rects[4].0, buttons(PANE));
        assert_eq!(
            icons,
            [(Icon::Expand, colors.text_dim), (Icon::Close, colors.text)]
        );
        let (_, icons) = split(marks(shown(false, Some(Part::Grip)), &colors));
        assert!(icons.iter().all(|(_, c)| *c == colors.text_dim));
        let (rects, _) = split(marks(shown(false, Some(Part::Grip)), &colors));
        assert!(
            rects[1..4]
                .iter()
                .all(|(_, fill)| *fill == Some(colors.text))
        );
        let (rects, icons) = split(marks(shown(true, None), &colors));
        assert_eq!(rects.len(), 1, "no grip while zoomed");
        assert_eq!(icons[0].0, Icon::Collapse);
    }

    /// 指针不在顶边附近：放大着时只画还原那一格，在两格胶囊左边那格的位置，展开时不挪；没放大时
    /// 什么也不画。
    #[test]
    fn a_zoomed_pane_keeps_one_cell_away_from_the_edge() {
        let colors = sotty_render::theme::Theme::default().ui;
        let away = |zoomed| {
            marks(
                Shown {
                    pane: PANE,
                    zoomed,
                    hot: None,
                    near: false,
                },
                &colors,
            )
        };
        let cell = slot(PANE, Part::Zoom);
        assert_eq!(cell, Rect::new(454.0, 56.0, 20.0, 12.0));
        let marks = away(true);
        assert_eq!(marks.len(), 2, "{marks:?}");
        assert!(matches!(marks[0], Mark::Rect(r, _) if r == cell));
        assert!(matches!(
            marks[1],
            Mark::Icon(r, Icon::Collapse, c)
                if c == colors.text_dim && r == Rect::new(460.0, 58.0, 8.0, 8.0)
        ));
        assert!(away(false).is_empty());
    }

    #[test]
    fn the_buttons_have_title_style_tooltips() {
        assert_eq!(tooltip(Part::Zoom, false), Some("Zoom Pane"));
        assert_eq!(tooltip(Part::Zoom, true), Some("Exit Zoom"));
        assert_eq!(tooltip(Part::Close, false), Some("Close Pane"));
        assert_eq!(tooltip(Part::Grip, false), None);
    }
}
