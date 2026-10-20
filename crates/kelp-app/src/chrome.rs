//! 窗口里各区域的位置：tab 栏或侧栏、标题条、网格、拖动区、给红绿灯的让位
//! （`docs/design/kelp-shell.md` §4）。全是纯函数，坐标是逻辑 pt，原点在窗口左上角。
//!
//! 窗口用透明标题栏加铺满内容，三种 tab 位置的顶部都留一条和系统标题栏一样高的横条：
//! 上方布局时它就是 tab 栏，左右布局时是标题条（显示当前 pane 的标题，兼做拖动区）。
//! 所以切换 tab 位置时网格顶边不变，行数不会跳。

use kelp_render::ui::Rect;

/// 没有系统标题栏（全屏、以后的其他平台）时顶部横条的高度，和 macOS 的标题栏一样高。
pub const FALLBACK_STRIP: f32 = 32.0;
/// 红绿灯右边到第一个 tab（或标题文字）之间的间距。
pub const BUTTONS_GAP: f32 = 8.0;
pub const DEFAULT_SIDEBAR: f32 = 220.0;
pub const MIN_SIDEBAR: f32 = 160.0;
pub const MAX_SIDEBAR: f32 = 400.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "左右布局等配置项 [window] tab_position 接入后才会用到"
    )
)]
pub enum TabPlacement {
    #[default]
    Top,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChromeInput {
    pub width: f32,
    pub height: f32,
    pub placement: TabPlacement,
    /// `kelp_platform::titlebar_metrics` 的高度；全屏或没有系统标题栏时为 0。
    pub titlebar_height: f32,
    /// 红绿灯区域；全屏或没有时为 None。
    pub buttons: Option<Rect>,
    pub sidebar_width: f32,
    /// 左侧布局时是否在网格上方留标题条。false 是"红绿灯放侧栏顶部、网格顶到窗口顶边"的
    /// 备选（设计文档 §4）。右侧布局忽略它：红绿灯会压在网格上，必须留标题条。
    pub title_strip: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chrome {
    /// tab 栏（上方）或整条侧栏（左右，包括顶部的头部）。
    pub tab_strip: Rect,
    /// 顶部横条的高度：上方布局的 tab 栏高，左右布局的侧栏头部和标题条高。
    pub strip_height: f32,
    /// 顶部横条里内容可以开始的 x：红绿灯右缘加间距，没有红绿灯时为 0。
    /// 上方布局时第一个 tab 从这里开始；右侧布局时标题文字从这里开始。
    pub reserve_x: f32,
    /// 左右布局时网格上方的标题条。
    pub title_strip: Option<Rect>,
    pub grid: Rect,
    /// 按下左键会拖动窗口的区域。落在 tab、关闭按钮、加号上的点击再由 `tabbar::hit` 排除。
    pub drag: Vec<Rect>,
}

pub fn layout(input: &ChromeInput) -> Chrome {
    let w = input.width.max(0.0);
    let h = input.height.max(0.0);
    let strip = if input.titlebar_height > 0.0 {
        input.titlebar_height
    } else {
        FALLBACK_STRIP
    }
    .min(h);
    let reserve_x = input
        .buttons
        .map_or(0.0, |b| (b.x + b.w + BUTTONS_GAP).min(w));
    let sidebar = input.sidebar_width.clamp(MIN_SIDEBAR, MAX_SIDEBAR).min(w);

    match input.placement {
        TabPlacement::Top => {
            let tab_strip = Rect::new(0.0, 0.0, w, strip);
            Chrome {
                tab_strip,
                strip_height: strip,
                reserve_x,
                title_strip: None,
                grid: Rect::new(0.0, strip, w, h - strip),
                drag: vec![tab_strip],
            }
        }
        TabPlacement::Left => {
            let tab_strip = Rect::new(0.0, 0.0, sidebar, h);
            let header = Rect::new(0.0, 0.0, sidebar, strip);
            let rest = w - sidebar;
            if input.title_strip {
                let title = Rect::new(sidebar, 0.0, rest, strip);
                Chrome {
                    tab_strip,
                    strip_height: strip,
                    reserve_x,
                    title_strip: Some(title),
                    grid: Rect::new(sidebar, strip, rest, h - strip),
                    drag: vec![header, title],
                }
            } else {
                Chrome {
                    tab_strip,
                    strip_height: strip,
                    reserve_x,
                    title_strip: None,
                    grid: Rect::new(sidebar, 0.0, rest, h),
                    drag: vec![header],
                }
            }
        }
        TabPlacement::Right => {
            let rest = w - sidebar;
            let tab_strip = Rect::new(rest, 0.0, sidebar, h);
            let header = Rect::new(rest, 0.0, sidebar, strip);
            let title = Rect::new(0.0, 0.0, rest, strip);
            Chrome {
                tab_strip,
                strip_height: strip,
                reserve_x,
                title_strip: Some(title),
                grid: Rect::new(0.0, strip, rest, h - strip),
                drag: vec![title, header],
            }
        }
    }
}

pub fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

impl Chrome {
    /// 逻辑 pt 坐标是否落在拖动区。
    pub fn in_drag(&self, x: f32, y: f32) -> bool {
        self.drag.iter().any(|&r| contains(r, x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// macOS 27 实测的透明标题栏：高 32，红绿灯 x 9..69，中心 y 16（设计文档 §2.2）。
    fn mac_buttons() -> Option<Rect> {
        Some(Rect::new(9.0, 9.0, 60.0, 14.0))
    }

    fn input(placement: TabPlacement) -> ChromeInput {
        ChromeInput {
            width: 1000.0,
            height: 640.0,
            placement,
            titlebar_height: 32.0,
            buttons: mac_buttons(),
            sidebar_width: DEFAULT_SIDEBAR,
            title_strip: true,
        }
    }

    fn area(r: Rect) -> f32 {
        r.w.max(0.0) * r.h.max(0.0)
    }

    fn overlap(a: Rect, b: Rect) -> f32 {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        w.max(0.0) * h.max(0.0)
    }

    /// 区域都不是负尺寸、不越出窗口；tab 区、标题条、网格互不重叠并且正好铺满窗口。
    fn assert_tiles(c: &Chrome, i: &ChromeInput) {
        let window = Rect::new(0.0, 0.0, i.width, i.height);
        let mut parts = vec![c.tab_strip, c.grid];
        parts.extend(c.title_strip);
        for &r in parts.iter().chain(&c.drag) {
            assert!(r.w >= 0.0 && r.h >= 0.0, "negative size {r:?}");
            assert!(
                (overlap(r, window) - area(r)).abs() < 0.01,
                "{r:?} outside the window"
            );
        }
        for (n, &a) in parts.iter().enumerate() {
            for &b in &parts[n + 1..] {
                assert_eq!(overlap(a, b), 0.0, "{a:?} overlaps {b:?}");
            }
        }
        let total: f32 = parts.iter().map(|&r| area(r)).sum();
        assert!((total - area(window)).abs() < 0.01, "{parts:?} do not tile");
    }

    #[test]
    fn every_placement_tiles_the_window() {
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            for title_strip in [true, false] {
                let i = ChromeInput {
                    title_strip,
                    ..input(placement)
                };
                assert_tiles(&layout(&i), &i);
            }
        }
    }

    #[test]
    fn top_tabs_start_right_of_the_traffic_lights() {
        let c = layout(&input(TabPlacement::Top));
        assert_eq!(c.tab_strip, Rect::new(0.0, 0.0, 1000.0, 32.0));
        assert_eq!(c.reserve_x, 69.0 + BUTTONS_GAP);
        assert_eq!(c.grid, Rect::new(0.0, 32.0, 1000.0, 608.0));
        // 红绿灯垂直居中在 tab 栏里
        let b = mac_buttons().unwrap();
        assert_eq!(b.y + b.h / 2.0, c.strip_height / 2.0);
    }

    #[test]
    fn grid_top_is_the_same_in_every_placement() {
        // 切换 tab 位置时网格行数不跳（设计文档 §4）
        let tops: Vec<f32> = [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right]
            .iter()
            .map(|&p| layout(&input(p)).grid.y)
            .collect();
        assert_eq!(tops, [32.0, 32.0, 32.0]);
    }

    #[test]
    fn side_layouts() {
        let left = layout(&input(TabPlacement::Left));
        assert_eq!(left.tab_strip, Rect::new(0.0, 0.0, 220.0, 640.0));
        assert_eq!(left.title_strip, Some(Rect::new(220.0, 0.0, 780.0, 32.0)));
        assert_eq!(left.grid, Rect::new(220.0, 32.0, 780.0, 608.0));

        let right = layout(&input(TabPlacement::Right));
        assert_eq!(right.tab_strip, Rect::new(780.0, 0.0, 220.0, 640.0));
        assert_eq!(right.title_strip, Some(Rect::new(0.0, 0.0, 780.0, 32.0)));
        assert_eq!(right.grid, Rect::new(0.0, 32.0, 780.0, 608.0));
    }

    #[test]
    fn left_without_title_strip_starts_the_grid_at_the_top() {
        let c = layout(&ChromeInput {
            title_strip: false,
            ..input(TabPlacement::Left)
        });
        assert_eq!(c.title_strip, None);
        assert_eq!(c.grid, Rect::new(220.0, 0.0, 780.0, 640.0));
        // 只剩侧栏头部能拖窗口
        assert_eq!(c.drag, vec![Rect::new(0.0, 0.0, 220.0, 32.0)]);
    }

    #[test]
    fn right_always_keeps_the_title_strip() {
        // 红绿灯在窗口左上角，不留标题条就压在网格上了
        let c = layout(&ChromeInput {
            title_strip: false,
            ..input(TabPlacement::Right)
        });
        assert!(c.title_strip.is_some());
        assert_eq!(c.grid.y, 32.0);
        let b = mac_buttons().unwrap();
        assert_eq!(overlap(b, c.grid), 0.0);
    }

    #[test]
    fn traffic_lights_never_cover_the_grid() {
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            let c = layout(&input(placement));
            assert_eq!(
                overlap(mac_buttons().unwrap(), c.grid),
                0.0,
                "{placement:?}"
            );
        }
    }

    #[test]
    fn fullscreen_drops_the_reserve() {
        let c = layout(&ChromeInput {
            titlebar_height: 0.0,
            buttons: None,
            ..input(TabPlacement::Top)
        });
        assert_eq!(c.reserve_x, 0.0);
        assert_eq!(c.strip_height, FALLBACK_STRIP);
        assert_eq!(c.grid.y, FALLBACK_STRIP);
    }

    #[test]
    fn taller_titlebar_is_followed() {
        // 比如以后挂 unifiedCompact toolbar（40 pt），横条跟着变高
        let c = layout(&ChromeInput {
            titlebar_height: 40.0,
            ..input(TabPlacement::Top)
        });
        assert_eq!(c.strip_height, 40.0);
        assert_eq!(c.grid.y, 40.0);
    }

    #[test]
    fn sidebar_width_is_clamped() {
        let narrow = layout(&ChromeInput {
            sidebar_width: 50.0,
            ..input(TabPlacement::Left)
        });
        assert_eq!(narrow.tab_strip.w, MIN_SIDEBAR);
        let wide = layout(&ChromeInput {
            sidebar_width: 900.0,
            ..input(TabPlacement::Left)
        });
        assert_eq!(wide.tab_strip.w, MAX_SIDEBAR);
    }

    #[test]
    fn tiny_windows_have_no_negative_sizes() {
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            for (width, height) in [(100.0, 20.0), (0.0, 0.0), (150.0, 640.0)] {
                let i = ChromeInput {
                    width,
                    height,
                    ..input(placement)
                };
                assert_tiles(&layout(&i), &i);
            }
        }
    }

    #[test]
    fn drag_regions() {
        let c = layout(&input(TabPlacement::Top));
        assert!(c.in_drag(500.0, 10.0));
        assert!(!c.in_drag(500.0, 100.0));
        let c = layout(&input(TabPlacement::Left));
        assert!(c.in_drag(100.0, 10.0), "sidebar header");
        assert!(c.in_drag(600.0, 10.0), "title strip");
        assert!(!c.in_drag(100.0, 100.0), "tab rows");
    }
}
