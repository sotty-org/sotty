//! 浮层滚动条：和 macOS 默认的一样，平时隐藏，滚动时在 pane 右边缘出现一条细滑块，停下约
//! 1 秒后消失；指针移到右边缘附近时出现并变粗，可以拖动，点滑块以外的轨道翻一页（macOS
//! "点按滚动条时：跳到下一页"，系统默认的那个选项）。画在网格上面，不占列宽。
//!
//! 数据来自快照的 `viewport`（display_offset、history）和行数；history 为 0（alt screen、
//! 还没有 scrollback）时不显示。消失是直接消失、不做淡出动画，所以空闲时只多一次定时唤醒。
//! 这里只有纯计算和绘制命令，app 负责接线。

use std::time::{Duration, Instant};

use sotty_core::{Viewport, ViewportScroll};
use sotty_render::theme::UiColors;
use sotty_render::ui::{Rect, RectStyle, Rgba, UiList};

/// 滚动停下后滚动条还显示多久。
pub const SHOW_FOR: Duration = Duration::from_secs(1);
/// 平时的滑块宽度和悬停、拖动时的宽度（逻辑 pt）。
const THIN: f32 = 6.0;
const THICK: f32 = 10.0;
/// 离右边缘多近算"移到滚动条上"。比粗滑块宽一点，好对准。
const HOT_ZONE: f32 = 14.0;
/// 滑块离边缘的空隙、最短长度。
const INSET: f32 = 2.0;
const MIN_THUMB: f32 = 24.0;

/// 轨道和滑块在窗口里的位置（逻辑 pt）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub track: Rect,
    pub thumb: Rect,
}

/// `area` 是 pane 的网格区域。没有 scrollback 时是 `None`。
pub fn geometry(area: Rect, viewport: Viewport, rows: u16, thick: bool) -> Option<Geometry> {
    if viewport.history == 0 || rows == 0 || area.h <= 2.0 * INSET {
        return None;
    }
    let width = if thick { THICK } else { THIN };
    let track = Rect::new(
        area.x + area.w - width - INSET,
        area.y + INSET,
        width,
        area.h - 2.0 * INSET,
    );
    let total = (viewport.history + usize::from(rows)) as f32;
    let thumb_h = (track.h * f32::from(rows) / total).clamp(MIN_THUMB.min(track.h), track.h);
    // display_offset 为 0 是底部（最新输出），history 是顶部。
    let from_top = viewport.history.saturating_sub(viewport.display_offset) as f32;
    let y = track.y + (track.h - thumb_h) * from_top / viewport.history as f32;
    Some(Geometry {
        track,
        thumb: Rect::new(track.x, y, width, thumb_h),
    })
}

/// 指针（逻辑 pt）在不在右边缘的热区里。
pub fn in_hot_zone(area: Rect, x: f32, y: f32) -> bool {
    let right = area.x + area.w;
    x >= right - HOT_ZONE && x < right && y >= area.y && y < area.y + area.h
}

/// 在滚动条上按下的位置。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    /// 按在滑块上：开始拖动，`grab` 是按下点离滑块顶边的距离。
    Thumb { grab: f32 },
    /// 滑块上方的轨道：往回翻一页。
    Above,
    /// 滑块下方的轨道：往新内容翻一页。
    Below,
}

/// 按在热区里时，按在滚动条的哪里。没有 scrollback、或者不在热区里时是 `None`，这时按下
/// 照常交给选区或程序。
pub fn hit(area: Rect, viewport: Viewport, rows: u16, x: f32, y: f32) -> Option<Hit> {
    if !in_hot_zone(area, x, y) {
        return None;
    }
    let g = geometry(area, viewport, rows, true)?;
    Some(if y < g.thumb.y {
        Hit::Above
    } else if y >= g.thumb.y + g.thumb.h {
        Hit::Below
    } else {
        Hit::Thumb {
            grab: y - g.thumb.y,
        }
    })
}

/// 点轨道：翻一页。
pub fn page(hit: Hit) -> Option<ViewportScroll> {
    match hit {
        Hit::Above => Some(ViewportScroll::Pages(1)),
        Hit::Below => Some(ViewportScroll::Pages(-1)),
        Hit::Thumb { .. } => None,
    }
}

/// 拖着滑块到 `y`（指针位置，`grab` 是按下时离滑块顶边的距离）：视口要滚几行
/// （`ViewportScroll::Lines` 的参数，正数往回看历史）。滑块顶边跟着指针，夹在轨道里。
pub fn drag_lines(area: Rect, viewport: Viewport, rows: u16, grab: f32, y: f32) -> i32 {
    let Some(g) = geometry(area, viewport, rows, true) else {
        return 0;
    };
    let span = g.track.h - g.thumb.h;
    if span <= 0.0 {
        return 0;
    }
    let top = (y - grab - g.track.y).clamp(0.0, span);
    let history = viewport.history as f32;
    let from_top = (top / span * history).round();
    let target_offset = (history - from_top) as i64;
    (target_offset - viewport.display_offset as i64) as i32
}

/// 程序开着鼠标上报时（主屏幕上的 fzf --height 这类），右边缘归程序：悬停不显示滚动条、
/// 不占热区，只有因为滚动而显示着时才能点、能拖。没开上报时，热区随时可用。
pub fn claims(reporting: bool, scrolling: bool) -> bool {
    !reporting || scrolling
}

/// 显示状态：最近一次滚动后的消失时间、指针在不在热区、正在拖的滑块。
#[derive(Debug, Default)]
pub struct Scrollbar {
    visible_until: Option<Instant>,
    pub hover: bool,
    /// 拖动中：按下时离滑块顶边的距离。
    pub drag: Option<f32>,
}

impl Scrollbar {
    /// 视口滚动了：显示到 `now + SHOW_FOR`。
    pub fn scrolled(&mut self, now: Instant) {
        self.visible_until = Some(now + SHOW_FOR);
    }

    /// 因为刚滚动过而显示着（不算悬停、拖动）。
    pub fn scrolling(&self, now: Instant) -> bool {
        self.visible_until.is_some_and(|t| t > now)
    }

    pub fn visible(&self, now: Instant) -> bool {
        self.hover || self.drag.is_some() || self.visible_until.is_some_and(|t| t > now)
    }

    /// 悬停或拖动时变粗。
    pub fn thick(&self) -> bool {
        self.hover || self.drag.is_some()
    }

    /// 要在什么时候醒来把它藏起来（之后不再需要唤醒）。
    pub fn hide_at(&self) -> Option<Instant> {
        self.visible_until
    }

    /// 到了消失时间：清掉，返回要不要重画。
    pub fn expire(&mut self, now: Instant) -> bool {
        if self.visible_until.is_some_and(|t| t <= now) {
            self.visible_until = None;
            return !self.thick();
        }
        false
    }
}

/// 画滚动条。颜色从主题的 `text_dim` 推导：滑块半透明，变粗时加深并显示淡淡的轨道。
pub fn build(ui: &mut UiList, geometry: Option<Geometry>, thick: bool, colors: &UiColors) {
    ui.clear();
    let Some(g) = geometry else { return };
    let tint = |alpha: u8| {
        Rgba::new(
            colors.text_dim.r,
            colors.text_dim.g,
            colors.text_dim.b,
            alpha,
        )
    };
    if thick {
        ui.rect(
            g.track,
            RectStyle {
                fill: Some(tint(0x1c)),
                border: None,
                radius: g.track.w / 2.0,
            },
        );
    }
    ui.rect(
        g.thumb,
        RectStyle {
            fill: Some(tint(if thick { 0xb0 } else { 0x80 })),
            border: None,
            radius: g.thumb.w / 2.0,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect {
        x: 0.0,
        y: 32.0,
        w: 800.0,
        h: 484.0,
    };

    fn vp(display_offset: usize, history: usize) -> Viewport {
        Viewport {
            display_offset,
            history,
            top: 0,
        }
    }

    #[test]
    fn no_scrollback_no_scrollbar() {
        assert_eq!(geometry(AREA, vp(0, 0), 24, false), None);
        assert_eq!(hit(AREA, vp(0, 0), 24, 795.0, 100.0), None);
    }

    #[test]
    fn thumb_size_and_position_follow_the_viewport() {
        // 24 行可见、history 72：滑块占轨道的 1/4。
        let bottom = geometry(AREA, vp(0, 72), 24, false).unwrap();
        assert_eq!(bottom.track.x, AREA.x + AREA.w - THIN - INSET);
        assert!((bottom.thumb.h - bottom.track.h / 4.0).abs() < 0.01);
        // 在底部：滑块贴着轨道底部。
        assert!((bottom.thumb.y + bottom.thumb.h - (bottom.track.y + bottom.track.h)).abs() < 0.01);
        // 滚到顶：贴着轨道顶部。
        let top = geometry(AREA, vp(72, 72), 24, false).unwrap();
        assert_eq!(top.thumb.y, top.track.y);
        // 很长的 scrollback：滑块不会短于最小长度。
        let long = geometry(AREA, vp(0, 1_000_000), 24, true).unwrap();
        assert_eq!(long.thumb.h, MIN_THUMB);
        assert_eq!(long.thumb.w, THICK);
    }

    #[test]
    fn hits_only_in_the_hot_zone_and_split_around_the_thumb() {
        let v = vp(36, 72);
        let g = geometry(AREA, v, 24, true).unwrap();
        let x = AREA.x + AREA.w - 4.0;
        assert_eq!(
            hit(
                AREA,
                v,
                24,
                AREA.x + AREA.w - HOT_ZONE - 1.0,
                g.thumb.y + 5.0
            ),
            None
        );
        assert_eq!(
            hit(AREA, v, 24, x, g.thumb.y + 5.0),
            Some(Hit::Thumb { grab: 5.0 })
        );
        assert_eq!(hit(AREA, v, 24, x, g.thumb.y - 1.0), Some(Hit::Above));
        assert_eq!(
            hit(AREA, v, 24, x, g.thumb.y + g.thumb.h + 1.0),
            Some(Hit::Below)
        );
        // 网格区域以外（tab 栏）不算。
        assert_eq!(hit(AREA, v, 24, x, AREA.y - 1.0), None);
        assert_eq!(page(Hit::Above), Some(ViewportScroll::Pages(1)));
        assert_eq!(page(Hit::Below), Some(ViewportScroll::Pages(-1)));
        assert_eq!(page(Hit::Thumb { grab: 0.0 }), None);
    }

    #[test]
    fn dragging_the_thumb_maps_to_lines() {
        let v = vp(0, 72);
        let g = geometry(AREA, v, 24, true).unwrap();
        let grab = 10.0;
        // 原地不动：不滚。
        assert_eq!(drag_lines(AREA, v, 24, grab, g.thumb.y + grab), 0);
        // 拖到顶：滚到 history。
        assert_eq!(drag_lines(AREA, v, 24, grab, g.track.y + grab), 72);
        // 拖出轨道以外：夹住。
        assert_eq!(drag_lines(AREA, v, 24, grab, -500.0), 72);
        assert_eq!(drag_lines(AREA, vp(72, 72), 24, grab, 5000.0), -72);
        // 拖到一半：大约一半。
        let span = g.track.h - g.thumb.h;
        let mid = drag_lines(AREA, v, 24, grab, g.track.y + span / 2.0 + grab);
        assert_eq!(mid, 36);
    }

    /// 复查发现：程序开着鼠标上报时，悬停占住了右边缘，点击和拖动到不了程序。
    #[test]
    fn with_mouse_reporting_the_edge_belongs_to_the_program_unless_just_scrolled() {
        assert!(claims(false, false), "no reporting: always");
        assert!(
            !claims(true, false),
            "reporting, not scrolled: the program's"
        );
        assert!(
            claims(true, true),
            "reporting, shown by scrolling: clickable"
        );
        let t = Instant::now();
        let mut s = Scrollbar::default();
        assert!(!s.scrolling(t));
        s.scrolled(t);
        assert!(s.scrolling(t));
        s.hover = true;
        assert!(!s.scrolling(t + SHOW_FOR), "hover alone is not scrolling");
    }

    #[test]
    fn shows_after_scrolling_and_hides_a_second_later() {
        let t = Instant::now();
        let mut s = Scrollbar::default();
        assert!(!s.visible(t));
        s.scrolled(t);
        assert!(s.visible(t + Duration::from_millis(500)));
        assert_eq!(s.hide_at(), Some(t + SHOW_FOR));
        assert!(!s.expire(t + Duration::from_millis(500)));
        assert!(s.expire(t + SHOW_FOR));
        assert!(!s.visible(t + SHOW_FOR));
        assert_eq!(s.hide_at(), None, "no more wake-ups once hidden");
        // 悬停、拖动时一直显示并变粗。
        s.hover = true;
        assert!(s.visible(t + Duration::from_secs(60)) && s.thick());
        s.hover = false;
        s.drag = Some(3.0);
        assert!(s.visible(t + Duration::from_secs(60)) && s.thick());
    }
}
