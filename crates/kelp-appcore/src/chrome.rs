//! 窗口里各区域的位置：tab 栏或侧栏、标题条、网格、拖动区、给红绿灯的让位
//! （`docs/design/kelp-shell.md` §4）。全是纯函数，坐标是逻辑 pt，原点在窗口左上角。
//!
//! 窗口用透明标题栏加铺满内容，顶部留一条和系统标题栏一样高的横条，红绿灯在它的左端：
//! - 上方布局：横条就是 tab 栏，网格在它下面；
//! - 左侧布局：横条只有侧栏的头部（红绿灯和 "+"），网格从窗口顶边开始；
//! - 右侧布局：网格上方留一条（`title_strip`，兼做拖动区），不然左上角的红绿灯会压在网格
//!   上。这一条不显示标题，`tabbar` 也不给它画底色，露出来的是终端背景（A2，见
//!   `docs/research/right-sidebar-titlebar.md`）。

use std::time::Duration;

use kelp_render::ui::Rect;

/// 没有系统标题栏（全屏、以后的其他平台）时顶部横条的高度，和 macOS 的标题栏一样高。
pub const FALLBACK_STRIP: f32 = 32.0;
/// 红绿灯右边到第一个 tab（或侧栏头部的内容）之间的间距。
pub const BUTTONS_GAP: f32 = 8.0;
pub const DEFAULT_SIDEBAR: f32 = 220.0;
pub const MIN_SIDEBAR: f32 = 160.0;
pub const MAX_SIDEBAR: f32 = 400.0;
/// 窗口太窄、网格不到 `min_grid_width` 时，侧栏最多缩到这么宽（还放得下状态图标、几个字和
/// 关闭按钮），再窄就挤网格。
pub const SQUEEZED_SIDEBAR: f32 = 96.0;
/// 网格至少留这么多列，侧栏先让（见 [`ChromeInput::min_grid_width`]）。
pub const MIN_GRID_COLUMNS: f32 = 20.0;
/// 窗口的最小高度里网格留这么多行（见 [`min_size`]）。
pub const MIN_GRID_ROWS: f32 = 4.0;
/// 全屏时，标题栏高度只在 `Resized` 之后这么久里的变化才算数（见 [`settled_input`]）。
pub const FULLSCREEN_SETTLE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
    /// `kelp_platform::titlebar_metrics` 的高度；没有系统标题栏时为 0。全屏时是系统的标题栏
    /// 窗口一直盖住的高度（"全屏时始终显示菜单栏"），整个布局往下让开这么多。
    pub titlebar_height: f32,
    pub fullscreen: bool,
    /// 红绿灯区域；全屏或没有时为 None。
    pub buttons: Option<Rect>,
    pub sidebar_width: f32,
    /// 网格至少要多宽（逻辑 pt，[`MIN_GRID_COLUMNS`] 列加留白）。窗口窄到侧栏加网格放不下时，
    /// 侧栏先从配置的宽度缩到 [`SQUEEZED_SIDEBAR`]，再不够才挤网格。0 表示不限。
    pub min_grid_width: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chrome {
    pub placement: TabPlacement,
    /// tab 栏（上方）或整条侧栏（左右，包括顶部的头部）。
    pub tab_strip: Rect,
    /// 顶部横条的高度：上方布局的 tab 栏高，左右布局的侧栏头部高（右侧布局的标题条也是这么高）。
    pub strip_height: f32,
    /// 顶部横条里内容可以开始的 x：红绿灯右缘加间距，没有红绿灯时为 0。
    /// 上方布局时第一个 tab 从这里开始；左侧布局时侧栏头部的内容在它右边。
    pub reserve_x: f32,
    /// 右侧布局时网格上方让给红绿灯的那一条（不显示标题，只是拖动区）。
    pub title_strip: Option<Rect>,
    pub grid: Rect,
    /// 按下左键会拖动窗口的区域。落在 tab、关闭按钮、加号上的点击再由 `tabbar::hit` 排除。
    pub drag: Vec<Rect>,
}

pub fn layout(input: &ChromeInput) -> Chrome {
    // 输入来自平台和配置，NaN 或无穷大都换成默认值，免得一路传成 NaN 的矩形。
    // （`f32::max` 遇到 NaN 返回另一个数，所以宽高的 NaN 会变成 0。）
    let w = input.width.max(0.0);
    let h = input.height.max(0.0);
    let titlebar = if input.titlebar_height.is_finite() && input.titlebar_height > 0.0 {
        input.titlebar_height
    } else {
        0.0
    };
    // 全屏时系统的标题栏是另一个窗口，盖在我们上面，点不到下面的 tab：整个布局往下让开它，
    // 横条用固定高度。
    if input.fullscreen && titlebar > 0.0 {
        let top = titlebar.min(h);
        let mut chrome = layout(&ChromeInput {
            height: h - top,
            titlebar_height: 0.0,
            ..*input
        });
        chrome.shift_down(top);
        return chrome;
    }
    let strip = if titlebar > 0.0 && !input.fullscreen {
        titlebar
    } else {
        FALLBACK_STRIP
    }
    .min(h);
    let reserve_x = input
        .buttons
        .filter(|b| [b.x, b.y, b.w, b.h].iter().all(|v| v.is_finite()))
        .map_or(0.0, |b| (b.x + b.w + BUTTONS_GAP).clamp(0.0, w));
    let sidebar = if input.sidebar_width.is_finite() {
        input.sidebar_width
    } else {
        DEFAULT_SIDEBAR
    }
    .clamp(MIN_SIDEBAR, MAX_SIDEBAR);
    let min_grid = if input.min_grid_width.is_finite() {
        input.min_grid_width.max(0.0)
    } else {
        0.0
    };
    let sidebar = sidebar.min((w - min_grid).max(SQUEEZED_SIDEBAR)).min(w);

    match input.placement {
        TabPlacement::Top => {
            let tab_strip = Rect::new(0.0, 0.0, w, strip);
            Chrome {
                placement: input.placement,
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
            // 红绿灯在侧栏头部里，网格从窗口顶边开始，只有侧栏头部能拖窗口。
            let header = Rect::new(0.0, 0.0, sidebar, strip);
            Chrome {
                placement: input.placement,
                tab_strip,
                strip_height: strip,
                reserve_x,
                title_strip: None,
                grid: Rect::new(sidebar, 0.0, w - sidebar, h),
                drag: vec![header],
            }
        }
        TabPlacement::Right => {
            // 红绿灯在窗口左上角，网格上方要留标题条让开它。
            let rest = w - sidebar;
            let tab_strip = Rect::new(rest, 0.0, sidebar, h);
            let header = Rect::new(rest, 0.0, sidebar, strip);
            let title = Rect::new(0.0, 0.0, rest, strip);
            Chrome {
                placement: input.placement,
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

/// 窗口的最小尺寸（逻辑 pt）：网格留得下 `input.min_grid_width` 和 `min_grid_height`，竖排时
/// 侧栏缩到 [`SQUEEZED_SIDEBAR`]。再窄的话网格只剩一两列，右侧布局时红绿灯还会压到侧栏上。
/// 左侧布局的网格从窗口顶边开始，高度不用再加顶部横条，只要放得下侧栏头部。
pub fn min_size(input: &ChromeInput, min_grid_height: f32) -> (f32, f32) {
    let finite = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let grid_w = finite(input.min_grid_width);
    let width = match input.placement {
        TabPlacement::Top => grid_w,
        TabPlacement::Left | TabPlacement::Right => SQUEEZED_SIDEBAR + grid_w,
    };
    let strip = if finite(input.titlebar_height) > 0.0 {
        input.titlebar_height
    } else {
        FALLBACK_STRIP
    };
    let height = match input.placement {
        TabPlacement::Left => finite(min_grid_height).max(strip),
        TabPlacement::Top | TabPlacement::Right => strip + finite(min_grid_height),
    };
    (width, height)
}

impl Chrome {
    fn shift_down(&mut self, dy: f32) {
        let down = |r: &mut Rect| r.y += dy;
        down(&mut self.tab_strip);
        if let Some(t) = &mut self.title_strip {
            down(t);
        }
        down(&mut self.grid);
        self.drag.iter_mut().for_each(down);
    }
}

/// 每轮事件之后重读标题栏时（不是 `Resized`），决定新读到的输入算不算数。
///
/// 全屏时鼠标移到屏幕顶部，系统滑出菜单栏和标题栏，`contentLayoutRect` 跟着变（【推断】）。
/// 照单全收的话，每次滑出、收回都会重排网格、给子进程发 SIGWINCH。所以全屏时只有标题栏
/// 高度变了、又离上次 `Resized` 超过 [`FULLSCREEN_SETTLE`] 的，沿用旧的高度；刚进全屏
/// 那一阵的变化（标题栏几何在最后一次 `Resized` 之后才定下来）照常生效。
pub fn settled_input(old: &ChromeInput, new: ChromeInput, since_resize: Duration) -> ChromeInput {
    let only_titlebar = ChromeInput {
        titlebar_height: old.titlebar_height,
        ..new
    } == *old;
    if new.fullscreen && only_titlebar && since_resize > FULLSCREEN_SETTLE {
        *old
    } else {
        new
    }
}

pub fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

impl Chrome {
    /// 逻辑 pt 坐标是否落在网格以外、归外壳处理的区域（tab 栏、侧栏、标题条）。这里的
    /// 按下不交给内核，不开始选区。
    pub fn in_chrome(&self, x: f32, y: f32) -> bool {
        contains(self.tab_strip, x, y) || self.title_strip.is_some_and(|t| contains(t, x, y))
    }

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
            fullscreen: false,
            buttons: mac_buttons(),
            sidebar_width: DEFAULT_SIDEBAR,
            min_grid_width: 0.0,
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
        // 拖动区不能伸进网格：按在网格上的左键是选区和鼠标上报，不能拖走窗口。
        for &d in &c.drag {
            assert_eq!(overlap(d, c.grid), 0.0, "drag {d:?} overlaps the grid");
        }
        // 红绿灯不压在 tab 上。
        if let Some(b) = i.buttons {
            let tabs = tab_rows(c, i.placement);
            assert_eq!(overlap(b, tabs), 0.0, "{b:?} overlaps tabs {tabs:?}");
        }
    }

    /// 放 tab 的区域：上方布局是 tab 栏里 `reserve_x` 往右的部分，左右布局是侧栏头部以下。
    fn tab_rows(c: &Chrome, placement: TabPlacement) -> Rect {
        let s = c.tab_strip;
        match placement {
            TabPlacement::Top => Rect::new(c.reserve_x, s.y, (s.w - c.reserve_x).max(0.0), s.h),
            TabPlacement::Left | TabPlacement::Right => Rect::new(
                s.x,
                s.y + c.strip_height,
                s.w,
                (s.h - c.strip_height).max(0.0),
            ),
        }
    }

    #[test]
    fn every_placement_tiles_the_window() {
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            let i = input(placement);
            assert_tiles(&layout(&i), &i);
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
    fn only_the_left_layout_starts_the_grid_at_the_top() {
        // 左侧布局的红绿灯在侧栏头部，网格顶到窗口顶边；上方是 tab 栏，右侧要让开红绿灯
        let tops: Vec<f32> = [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right]
            .iter()
            .map(|&p| layout(&input(p)).grid.y)
            .collect();
        assert_eq!(tops, [32.0, 0.0, 32.0]);
    }

    #[test]
    fn side_layouts() {
        let left = layout(&input(TabPlacement::Left));
        assert_eq!(left.tab_strip, Rect::new(0.0, 0.0, 220.0, 640.0));
        assert_eq!(left.title_strip, None);
        assert_eq!(left.grid, Rect::new(220.0, 0.0, 780.0, 640.0));
        // 只剩侧栏头部能拖窗口
        assert_eq!(left.drag, vec![Rect::new(0.0, 0.0, 220.0, 32.0)]);

        let right = layout(&input(TabPlacement::Right));
        assert_eq!(right.tab_strip, Rect::new(780.0, 0.0, 220.0, 640.0));
        assert_eq!(right.title_strip, Some(Rect::new(0.0, 0.0, 780.0, 32.0)));
        assert_eq!(right.grid, Rect::new(0.0, 32.0, 780.0, 608.0));
        // 标题条和侧栏头部都能拖窗口
        let header = Rect::new(780.0, 0.0, 220.0, 32.0);
        assert_eq!(right.drag, vec![Rect::new(0.0, 0.0, 780.0, 32.0), header]);
    }

    #[test]
    fn traffic_lights_never_cover_the_grid() {
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            // 包括窗口窄到侧栏缩到最窄的时候：左侧布局的红绿灯还在侧栏头部里
            for width in [1000.0, 350.0] {
                let c = layout(&ChromeInput {
                    width,
                    min_grid_width: 300.0,
                    ..input(placement)
                });
                assert_eq!(
                    overlap(mac_buttons().unwrap(), c.grid),
                    0.0,
                    "{placement:?} {width}"
                );
            }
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

    /// "全屏时始终显示菜单栏"：系统的标题栏窗口一直盖住顶部 28 pt。整个布局往下让开，
    /// 横条还是固定高度，不把那 28 pt 当成 tab 栏。
    #[test]
    fn fullscreen_moves_below_a_covering_titlebar() {
        let full = |placement| ChromeInput {
            titlebar_height: 28.0,
            fullscreen: true,
            buttons: None,
            ..input(placement)
        };
        let top = layout(&full(TabPlacement::Top));
        assert_eq!(top.tab_strip, Rect::new(0.0, 28.0, 1000.0, FALLBACK_STRIP));
        assert_eq!(top.grid, Rect::new(0.0, 60.0, 1000.0, 580.0));
        assert_eq!(top.drag, vec![top.tab_strip]);
        let left = layout(&full(TabPlacement::Left));
        assert_eq!(left.tab_strip, Rect::new(0.0, 28.0, 220.0, 612.0));
        assert_eq!(left.title_strip, None);
        assert_eq!(left.grid, Rect::new(220.0, 28.0, 780.0, 612.0));
        assert_eq!(left.drag, vec![Rect::new(0.0, 28.0, 220.0, FALLBACK_STRIP)]);
        // 标题栏没盖住内容（默认设置）：和窗口模式下的全屏一样，从顶边开始。
        let bare = layout(&ChromeInput {
            titlebar_height: 0.0,
            ..full(TabPlacement::Top)
        });
        assert_eq!(bare.tab_strip.y, 0.0);
        assert_eq!(bare.grid.y, FALLBACK_STRIP);
        let bare_left = layout(&ChromeInput {
            titlebar_height: 0.0,
            ..full(TabPlacement::Left)
        });
        assert_eq!(bare_left.grid, Rect::new(220.0, 0.0, 780.0, 640.0));
        assert_eq!(
            bare_left.drag,
            vec![Rect::new(0.0, 0.0, 220.0, FALLBACK_STRIP)]
        );
    }

    /// 全屏时菜单栏滑出、收回不重排网格；刚进全屏那一阵的变化照常生效；窗口模式不受影响。
    #[test]
    fn fullscreen_ignores_a_sliding_menu_bar() {
        let old = ChromeInput {
            titlebar_height: 0.0,
            fullscreen: true,
            buttons: None,
            ..input(TabPlacement::Top)
        };
        let slid = ChromeInput {
            titlebar_height: 24.0,
            ..old
        };
        let late = FULLSCREEN_SETTLE + Duration::from_millis(1);
        assert_eq!(settled_input(&old, slid, late), old);
        assert_eq!(
            settled_input(&old, slid, Duration::from_millis(200)),
            slid,
            "still settling after entering fullscreen"
        );
        // 别的输入也变了（比如窗口尺寸）：照常重排。
        let resized = ChromeInput {
            width: 900.0,
            ..slid
        };
        assert_eq!(settled_input(&old, resized, late), resized);
        // 窗口模式：标题栏高度变了就跟着变。
        let windowed = input(TabPlacement::Top);
        let taller = ChromeInput {
            titlebar_height: 40.0,
            ..windowed
        };
        assert_eq!(settled_input(&windowed, taller, late), taller);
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

    /// 窗口变窄：侧栏先从 220 缩到 96，给网格留够最小宽度；再窄才挤网格。
    #[test]
    fn narrow_windows_shrink_the_sidebar_first() {
        let narrow = |width: f32, placement| {
            layout(&ChromeInput {
                width,
                min_grid_width: 300.0,
                ..input(placement)
            })
        };
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            // 放得下：配置的宽度
            assert_eq!(narrow(1000.0, placement).tab_strip.w, DEFAULT_SIDEBAR);
            // 网格只剩 300：侧栏让出来
            let c = narrow(450.0, placement);
            assert_eq!(c.tab_strip.w, 150.0, "{placement:?}");
            assert_eq!(c.grid.w, 300.0, "{placement:?}");
            // 侧栏到下限了，再窄就挤网格
            let c = narrow(350.0, placement);
            assert_eq!(c.tab_strip.w, SQUEEZED_SIDEBAR, "{placement:?}");
            assert_eq!(c.grid.w, 350.0 - SQUEEZED_SIDEBAR, "{placement:?}");
            // 比下限还窄：侧栏占满，网格为 0，不出现负宽度
            let c = narrow(60.0, placement);
            assert_eq!(c.tab_strip.w, 60.0);
            assert_eq!(c.grid.w, 0.0);
        }
        // NaN 当作不限
        let c = layout(&ChromeInput {
            width: 300.0,
            min_grid_width: f32::NAN,
            ..input(TabPlacement::Left)
        });
        assert_eq!(c.tab_strip.w, DEFAULT_SIDEBAR);
    }

    /// 最小尺寸下网格正好是最小宽度，右侧布局时红绿灯落在标题条里、不压到侧栏上。
    #[test]
    fn the_minimum_size_keeps_the_grid_usable() {
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            let base = ChromeInput {
                min_grid_width: 160.0,
                ..input(placement)
            };
            let (w, h) = min_size(&base, 70.0);
            // 左侧布局的网格顶到窗口顶边，不用再加顶部横条
            let strip = if placement == TabPlacement::Left {
                0.0
            } else {
                32.0
            };
            assert_eq!(h, strip + 70.0, "{placement:?}");
            let c = layout(&ChromeInput {
                width: w,
                height: h,
                ..base
            });
            assert_eq!(c.grid.w, 160.0, "{placement:?}");
            assert_eq!(c.grid.h, 70.0, "{placement:?}");
            if placement == TabPlacement::Right {
                let buttons = mac_buttons().unwrap();
                assert!(buttons.x + buttons.w <= c.tab_strip.x, "{c:?}");
            }
        }
        // 没有标题栏时按 FALLBACK_STRIP；NaN 当作 0
        let (w, h) = min_size(
            &ChromeInput {
                titlebar_height: 0.0,
                min_grid_width: f32::NAN,
                ..input(TabPlacement::Left)
            },
            f32::NAN,
        );
        assert_eq!((w, h), (SQUEEZED_SIDEBAR, FALLBACK_STRIP));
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
    fn non_finite_inputs_fall_back_to_defaults() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let i = ChromeInput {
                sidebar_width: bad,
                titlebar_height: bad,
                buttons: Some(Rect::new(bad, 9.0, 60.0, 14.0)),
                ..input(TabPlacement::Left)
            };
            let c = layout(&i);
            assert_eq!(c.tab_strip.w, DEFAULT_SIDEBAR, "{bad}");
            assert_eq!(c.strip_height, FALLBACK_STRIP, "{bad}");
            assert_eq!(c.reserve_x, 0.0, "{bad}");
            let i = ChromeInput { buttons: None, ..i };
            assert_tiles(&c, &i);
        }
    }

    #[test]
    fn reserve_is_never_negative() {
        // 按钮矩形在内容视图左边外面（理论上不会，但平台给什么都要接得住）
        let c = layout(&ChromeInput {
            buttons: Some(Rect::new(-100.0, 9.0, 20.0, 14.0)),
            ..input(TabPlacement::Top)
        });
        assert_eq!(c.reserve_x, 0.0);
    }

    /// 右侧布局的标题条也归外壳：在它上面按下是拖窗口，不能变成在网格上开始选区（复查意见）。
    /// 左侧布局没有标题条，网格顶上那一条就是网格：按下是选区，不拖窗口。
    #[test]
    fn title_strip_belongs_to_the_chrome() {
        let c = layout(&input(TabPlacement::Right));
        let t = c.title_strip.expect("the right layout keeps a title strip");
        let (x, y) = (t.x + t.w / 2.0, t.y + t.h / 2.0);
        assert!(c.in_chrome(x, y));
        assert!(c.in_drag(x, y));
        let g = c.grid;
        assert!(!c.in_chrome(g.x + 10.0, g.y + 10.0));

        let c = layout(&input(TabPlacement::Left));
        assert!(!c.in_chrome(600.0, 10.0));
        assert!(!c.in_drag(600.0, 10.0));
        // 上方布局：tab 栏是外壳，下面是网格
        let c = layout(&input(TabPlacement::Top));
        assert!(c.in_chrome(500.0, 10.0));
        assert!(!c.in_chrome(500.0, 100.0));
    }

    #[test]
    fn drag_regions() {
        let c = layout(&input(TabPlacement::Top));
        assert!(c.in_drag(500.0, 10.0));
        assert!(!c.in_drag(500.0, 100.0));
        let c = layout(&input(TabPlacement::Left));
        assert!(c.in_drag(100.0, 10.0), "sidebar header");
        assert!(!c.in_drag(600.0, 10.0), "top of the grid");
        assert!(!c.in_drag(100.0, 100.0), "tab rows");
        let c = layout(&input(TabPlacement::Right));
        assert!(c.in_drag(400.0, 10.0), "title strip");
        assert!(c.in_drag(900.0, 10.0), "sidebar header");
        assert!(!c.in_drag(900.0, 100.0), "tab rows");
    }
}
