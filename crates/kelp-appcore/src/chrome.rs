//! 窗口里各区域的位置：tab 栏或侧栏、标题条、网格、拖动区、给红绿灯的让位
//! （`docs/design/kelp-shell.md` §4）。全是纯函数，坐标是逻辑 pt，原点在窗口左上角。
//!
//! 窗口用透明标题栏加铺满内容，顶部留一条和系统标题栏一样高的横条，红绿灯在它的左端：
//! - 上方布局：横条就是 tab 栏，网格在它下面；
//! - 左侧布局：横条只有侧栏的头部（红绿灯和 "+"），网格从窗口顶边开始；
//! - 右侧布局：网格上方留一条（`title_strip`，兼做拖动区），不然左上角的红绿灯会压在网格
//!   上。这一条不显示标题，`tabbar` 也不给它画底色，露出来的是终端背景（A2，见
//!   `docs/research/right-sidebar-titlebar.md`）。
//!
//! 左右布局的侧栏可以折叠（[`ChromeInput::sidebar_collapsed`]，原型见 `docs/research/sidebar-collapse.html`）：
//! 折叠后侧栏宽度为 0，网格上方也留出 A2 那一条，侧栏开关和 "+" 挪到这一条里。所以左侧布局
//! 折叠、展开时网格的高度会差一条（行数跟着变）。
//!
//! 角落（[`Chrome::corner`]）放 app 级的控件（[`CornerItems`]）："重启用新版本"
//! （`docs/design/upgrade-handoff.md` §2.5）和共享给 iPhone 的图标（`docs/design/remote-qr-pairing.md`
//! §6）：tab 在上方时在 tab 栏右端，侧栏展开时是侧栏底部的 footer，侧栏折叠时没有。角落里没有控件时
//! 宽度为 0。

use std::time::Duration;

use kelp_render::ui::Rect;

use crate::tabbar::{BUTTON_GAP, BUTTON_INSET_STRIP, BUTTON_W, SECTION_HEIGHT};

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
/// 拖分隔条时指针拖到侧栏宽度小于这个值的位置，就进入"待收起"：宽度停在最小值，提示松手
/// 会收起，松手才收起；没松手拖回来就取消（[`SidebarDrag::overshoot`]）。
pub const COLLAPSE_BELOW: f32 = 120.0;
/// 待收起时画出来的侧栏边缘跟着指针走，但只走指针过界那段距离的这么多（阻尼）。
pub const COLLAPSE_DAMPING: f32 = 0.3;
/// 分隔条能按住拖的宽度：那条 1 pt 的线，加上侧栏那一边的 8 pt。不伸进网格：网格靠侧栏的
/// 那一边在右侧布局时是滚动条的热区（kelp-f6 2026-10-21 定）。
pub const GRIP_WIDTH: f32 = 9.0;
/// 网格至少留这么多列，侧栏先让（见 [`ChromeInput::min_grid_width`]）。
pub const MIN_GRID_COLUMNS: f32 = 20.0;
/// 窗口的最小高度里网格留这么多行（见 [`min_size`]）。
pub const MIN_GRID_ROWS: f32 = 4.0;
/// 全屏时，标题栏高度只在 `Resized` 之后这么久里的变化才算数（见 [`settled_input`]）。
pub const FULLSCREEN_SETTLE: Duration = Duration::from_secs(1);
/// 侧栏底部 footer 的高度。不跟着标题栏变，和节标题那一行一样高。
pub const FOOTER_HEIGHT: f32 = SECTION_HEIGHT;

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
    /// 标题栏压在内容上的高度（Swift 经 `kelp_window_set_titlebar` 推过来）；没有系统标题栏时为 0。
    /// 全屏时是系统的标题栏窗口一直盖住的高度（"全屏时始终显示菜单栏"），整个布局往下让开这么多。
    pub titlebar_height: f32,
    pub fullscreen: bool,
    /// 红绿灯区域；全屏或没有时为 None。
    pub buttons: Option<Rect>,
    pub sidebar_width: f32,
    /// 侧栏折叠了。上方布局时不起作用。
    pub sidebar_collapsed: bool,
    /// 网格至少要多宽（逻辑 pt，[`MIN_GRID_COLUMNS`] 列加留白）。窗口窄到侧栏加网格放不下时，
    /// 侧栏先从配置的宽度缩到 [`SQUEEZED_SIDEBAR`]，再不够才挤网格。0 表示不限。
    pub min_grid_width: f32,
    /// 角落里有哪些控件（[`Chrome::corner`]）。
    pub corner_items: CornerItems,
}

/// 角落里有哪些控件。排成一行靠右：共享图标在最右，重启按钮在它左边（`tabbar::layout_for`）。
/// 共享图标一直开着时位置不变，重启按钮出现、消失不挪动它。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CornerItems {
    /// 装了新的构建：重启按钮。
    pub restart: bool,
    /// 在共享给 iPhone（不是 off）：共享图标。
    pub share: bool,
}

impl CornerItems {
    pub const NONE: CornerItems = CornerItems {
        restart: false,
        share: false,
    };
    pub const RESTART: CornerItems = CornerItems {
        restart: true,
        share: false,
    };
    pub const SHARE: CornerItems = CornerItems {
        restart: false,
        share: true,
    };
    pub const BOTH: CornerItems = CornerItems {
        restart: true,
        share: true,
    };

    pub fn count(self) -> usize {
        usize::from(self.restart) + usize::from(self.share)
    }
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
    /// 按下左键会拖动窗口的区域。落在 tab、关闭按钮、加号，以及侧栏开关上的点击再由
    /// `tabbar::hit` 排除（侧栏折叠后开关和加号在网格上方那一条里，整条都是拖动区）。
    pub drag: Vec<Rect>,
    /// 侧栏的开关和分隔条；上方布局时是 None。
    pub sidebar: Option<SidebarChrome>,
    /// 角落：tab 在上方时是 tab 栏右端的一段，侧栏展开时是侧栏底部 [`FOOTER_HEIGHT`] 高的一行
    /// （footer）。角落里没有控件、侧栏折叠、或者放不下时宽度为 0（tab 栏放不下时加号先藏，
    /// `tabbar::layout_for`，角落最后藏）。上方布局时它在 `tab_strip` 和拖动区里，按钮由
    /// `tabbar::hit` 排除；footer 不在拖动区里。
    pub corner: Rect,
    /// 角落里有哪些控件（照 [`ChromeInput::corner_items`]）。角落宽度为 0 时一个也不画。
    pub corner_items: CornerItems,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidebarChrome {
    pub collapsed: bool,
    /// 分隔条能按住拖的区域（[`GRIP_WIDTH`] 宽、和侧栏一样高，全在侧栏里）；折叠时没有。
    pub grip: Option<Rect>,
    /// 只在侧栏滑进滑出的中途有（[`sliding`]）：折叠后网格上方那一条。开关和 "+" 跟着侧栏
    /// 平移，到了折叠时在这一条里的位置就停住（`tabbar::layout_for`）。
    pub parked: Option<Rect>,
}

/// 侧栏现在多宽、是否折叠。宽度是用户要的宽度：窗口窄时实际画出来的会更窄（见
/// [`sidebar_limit`]），折叠时保留，展开时回到这个宽度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidebarState {
    pub width: f32,
    pub collapsed: bool,
}

impl SidebarState {
    /// 宽度夹到 [`MIN_SIDEBAR`]–[`MAX_SIDEBAR`]，NaN 和无穷大换成 [`DEFAULT_SIDEBAR`]。
    pub fn new(width: f32, collapsed: bool) -> Self {
        SidebarState {
            width: clamp_sidebar(width),
            collapsed,
        }
    }

    /// ⌃⌘S、开关按钮：只翻转折叠，宽度不动。
    pub fn toggled(self) -> Self {
        SidebarState {
            collapsed: !self.collapsed,
            ..self
        }
    }
}

fn clamp_sidebar(width: f32) -> f32 {
    if width.is_finite() {
        width
    } else {
        DEFAULT_SIDEBAR
    }
    .clamp(MIN_SIDEBAR, MAX_SIDEBAR)
}

/// 拖分隔条。按下时记住指针离分隔线多远，拖动时侧栏边缘跟着指针走，不跳。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SidebarDrag {
    start: SidebarState,
    placement: TabPlacement,
    /// 按下时：指针到侧栏外缘（窗口左边或右边）的距离减去侧栏画出来的宽度。
    grab: f32,
}

impl SidebarDrag {
    /// `chrome` 是按下时的布局，`x` 是指针的 x（逻辑 pt）。上方布局或侧栏折叠时没有分隔条，
    /// 返回 None。
    pub fn press(state: SidebarState, chrome: &Chrome, window_width: f32, x: f32) -> Option<Self> {
        let s = chrome.sidebar.filter(|s| !s.collapsed)?;
        s.grip?;
        let placement = chrome.placement;
        let edge = edge_distance(placement, window_width, x)?;
        Some(SidebarDrag {
            start: state,
            placement,
            grab: edge - chrome.tab_strip.w,
        })
    }

    /// 按下时的侧栏状态。
    pub fn start(&self) -> SidebarState {
        self.start
    }

    /// 指针移到 `x` 之后的侧栏状态。`limit` 是这个窗口里侧栏最宽能画多宽（[`sidebar_limit`]），
    /// 窗口窄时不把宽度存得比画得出来的还宽，免得窗口拉宽后侧栏突然变宽。
    /// 拖动中从不折叠：拖到 [`COLLAPSE_BELOW`] 以下时宽度停在 [`MIN_SIDEBAR`]，是不是待收起
    /// 看 [`SidebarDrag::overshoot`]。
    pub fn moved(&self, window_width: f32, x: f32, limit: f32) -> SidebarState {
        let Some(edge) = edge_distance(self.placement, window_width, x) else {
            return self.start;
        };
        let raw = edge - self.grab;
        let max = if limit.is_finite() {
            limit.clamp(MIN_SIDEBAR, MAX_SIDEBAR)
        } else {
            MAX_SIDEBAR
        };
        SidebarState {
            width: raw.clamp(MIN_SIDEBAR, max),
            collapsed: false,
        }
    }

    /// 指针拖过了收起的界线（[`COLLAPSE_BELOW`]）：待收起，松手就收起（[`SidebarDrag::collapsed`]）。
    /// 值是画出来的侧栏边缘比真实的宽度再往里退多少（逻辑 pt），按 [`COLLAPSE_DAMPING`] 打了折，
    /// 只用来画。没过界时为 None。
    pub fn overshoot(&self, window_width: f32, x: f32) -> Option<f32> {
        let raw = edge_distance(self.placement, window_width, x)? - self.grab;
        (raw < COLLAPSE_BELOW).then_some((COLLAPSE_BELOW - raw) * COLLAPSE_DAMPING)
    }

    /// 待收起时松手：折叠，宽度保留按下时的值，展开时回到它。
    pub fn collapsed(&self) -> SidebarState {
        SidebarState {
            width: self.start.width,
            collapsed: true,
        }
    }
}

/// 指针离侧栏外缘多远：左侧布局是离窗口左边，右侧布局是离窗口右边。
fn edge_distance(placement: TabPlacement, window_width: f32, x: f32) -> Option<f32> {
    let d = match placement {
        TabPlacement::Top => return None,
        TabPlacement::Left => x,
        TabPlacement::Right => window_width - x,
    };
    d.is_finite().then_some(d)
}

/// 侧栏最宽能画多宽：配置的上限，窗口窄时给网格留出 `min_grid_width`，但不窄于
/// [`SQUEEZED_SIDEBAR`]（也不超过窗口）。
pub fn sidebar_limit(input: &ChromeInput) -> f32 {
    let w = input.width.max(0.0);
    let min_grid = if input.min_grid_width.is_finite() {
        input.min_grid_width.max(0.0)
    } else {
        0.0
    };
    MAX_SIDEBAR.min((w - min_grid).max(SQUEEZED_SIDEBAR)).min(w)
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
    let sidebar = clamp_sidebar(input.sidebar_width).min(sidebar_limit(input));
    let collapsed = input.sidebar_collapsed && input.placement != TabPlacement::Top;
    // 分隔条从 `x` 开始、宽 `gw`，都在侧栏里（侧栏比 GRIP_WIDTH 还窄时就是整个侧栏）。
    let side = |x: f32, gw: f32| {
        Some(SidebarChrome {
            collapsed,
            grip: (!collapsed).then(|| Rect::new(x, 0.0, gw, h)),
            parked: None,
        })
    };
    let gw = GRIP_WIDTH.min(sidebar);
    // 折叠：侧栏宽度为 0，贴在窗口的那一边；网格上方是 A2 那一条，铺满整个宽度。
    if collapsed {
        let x = if input.placement == TabPlacement::Right {
            w
        } else {
            0.0
        };
        let title = Rect::new(0.0, 0.0, w, strip);
        return Chrome {
            placement: input.placement,
            tab_strip: Rect::new(x, 0.0, 0.0, h),
            strip_height: strip,
            reserve_x,
            title_strip: Some(title),
            grid: Rect::new(0.0, strip, w, h - strip),
            drag: vec![title],
            sidebar: side(0.0, 0.0),
            corner: Rect::new(x, h, 0.0, 0.0),
            corner_items: input.corner_items,
        };
    }
    let items = input.corner_items.count();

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
                sidebar: None,
                corner: top_corner(tab_strip, reserve_x, items),
                corner_items: input.corner_items,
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
                // 分隔线是侧栏最右边那 1 pt（`tabbar::Layout::border`），分隔条从它往左。
                sidebar: side(sidebar - gw, gw),
                corner: footer(tab_strip, strip, items),
                corner_items: input.corner_items,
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
                // 分隔线是侧栏最左边那 1 pt，分隔条从它往右。
                sidebar: side(rest, gw),
                corner: footer(tab_strip, strip, items),
                corner_items: input.corner_items,
            }
        }
    }
}

/// tab 在上方时角落里 `items` 个控件排成一行要多宽：按钮之间、按钮和左边的加号之间各一个间距，
/// 右边再留离窗口边的距离。没有控件时为 0。
fn corner_width(items: usize) -> f32 {
    if items == 0 {
        return 0.0;
    }
    items as f32 * (BUTTON_GAP + BUTTON_W) + BUTTON_INSET_STRIP
}

/// tab 在上方时的角落：tab 栏右端。红绿灯右边放不下时宽度为 0。
fn top_corner(bar: Rect, reserve_x: f32, items: usize) -> Rect {
    let end = bar.x + bar.w;
    let w = corner_width(items);
    if w > 0.0 && end - (bar.x + reserve_x) >= w {
        Rect::new(end - w, bar.y, w, bar.h)
    } else {
        Rect::new(end, bar.y, 0.0, bar.h)
    }
}

/// 侧栏展开时的角落：侧栏底部的 footer。侧栏矮到头部、节标题那一行和它放不下时宽度为 0；
/// 比 [`SQUEEZED_SIDEBAR`] 还窄（窗口本身比它窄，[`sidebar_limit`] 夹到了窗口宽）时也是 0，
/// 免得按钮伸出侧栏。
fn footer(sidebar: Rect, header: f32, items: usize) -> Rect {
    let bottom = sidebar.y + sidebar.h;
    let tall = sidebar.h >= header + SECTION_HEIGHT + FOOTER_HEIGHT;
    if items > 0 && tall && sidebar.w >= SQUEEZED_SIDEBAR {
        Rect::new(sidebar.x, bottom - FOOTER_HEIGHT, sidebar.w, FOOTER_HEIGHT)
    } else {
        Rect::new(sidebar.x, bottom, 0.0, 0.0)
    }
}

/// 窗口的最小尺寸（逻辑 pt）：网格留得下 `input.min_grid_width` 和 `min_grid_height`，竖排时
/// 侧栏缩到 [`SQUEEZED_SIDEBAR`]。再窄的话网格只剩一两列，右侧布局时红绿灯还会压到侧栏上。
/// 左侧布局的网格从窗口顶边开始，高度不用再加顶部横条，只要放得下侧栏头部。角落里有控件时，
/// 左右布局还要放得下头部、节标题那一行和 footer。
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
    let sidebar = match input.placement {
        TabPlacement::Top => 0.0,
        TabPlacement::Left | TabPlacement::Right if input.corner_items.count() > 0 => {
            strip + SECTION_HEIGHT + FOOTER_HEIGHT
        }
        TabPlacement::Left | TabPlacement::Right => strip,
    };
    (width, height.max(sidebar))
}

/// 侧栏展开、收起动画中途画出来的布局（[`crate::sidebar_anim`]），只用来画，点击照旧按
/// `target` 算。`open`、`shut` 是同一个窗口展开和折叠时的布局，`target` 是其中之一。
///
/// 网格在动画开始时就是最终尺寸（`target.grid` 的宽高，PTY 只 resize 一次），动画只平移：
/// - 侧栏用展开时的布局，露出 `shown`（0–1）那么多；
/// - 网格的 x：左侧布局时贴着侧栏的右边一起移，超出窗口的部分被裁掉；右侧布局时不动，侧栏
///   盖在它上面滑；
/// - 网格的 y 按 `shown` 在两端之间走：左侧布局折叠后网格上方多一条，展开时网格从顶边开始；
///   右侧布局两端一样，不动；
/// - 开关和 "+" 跟着侧栏走，到了折叠时的位置停住（[`SidebarChrome::parked`]）；
/// - 角落（footer）是侧栏的一部分，跟着一起平移。
///
/// 平移量取整到物理像素（`scale`），pane 的矩形只是整体挪动，大小不会因为取整变。上方布局
/// 没有侧栏，原样返回 `target`。
pub fn sliding(target: &Chrome, open: &Chrome, shut: &Chrome, shown: f32, scale: f32) -> Chrome {
    let shown = shown.clamp(0.0, 1.0);
    let snap = |v: f32| {
        if scale.is_finite() && scale > 0.0 {
            (v * scale).round() / scale
        } else {
            v
        }
    };
    let hidden = snap(open.tab_strip.w * (1.0 - shown));
    let dx = match open.placement {
        TabPlacement::Top => return target.clone(),
        TabPlacement::Left => -hidden,
        TabPlacement::Right => hidden,
    };
    let mut chrome = open.clone();
    chrome.tab_strip.x += dx;
    chrome.corner.x += dx;
    if let Some(side) = chrome.sidebar.as_mut() {
        if let Some(grip) = side.grip.as_mut() {
            grip.x += dx;
        }
        side.parked = shut.title_strip;
    }
    let x = match open.placement {
        TabPlacement::Left => chrome.tab_strip.x + chrome.tab_strip.w,
        _ => target.grid.x,
    };
    let y = shut.grid.y + snap((open.grid.y - shut.grid.y) * shown);
    chrome.grid = Rect {
        x,
        y,
        ..target.grid
    };
    chrome
}

impl Chrome {
    fn shift_down(&mut self, dy: f32) {
        let down = |r: &mut Rect| r.y += dy;
        down(&mut self.tab_strip);
        if let Some(t) = &mut self.title_strip {
            down(t);
        }
        down(&mut self.grid);
        down(&mut self.corner);
        self.drag.iter_mut().for_each(down);
        if let Some(g) = self.sidebar.as_mut().and_then(|s| s.grip.as_mut()) {
            down(g);
        }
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
    /// 逻辑 pt 坐标是否落在网格以外、归外壳处理的区域（tab 栏、侧栏和它的分隔条、标题条）。
    /// 这里的按下不交给内核，不开始选区。
    pub fn in_chrome(&self, x: f32, y: f32) -> bool {
        contains(self.tab_strip, x, y)
            || self.title_strip.is_some_and(|t| contains(t, x, y))
            || self.in_grip(x, y)
    }

    /// 逻辑 pt 坐标是否落在分隔条上（按下开始拖侧栏宽度，悬停时光标是左右箭头）。
    pub fn in_grip(&self, x: f32, y: f32) -> bool {
        self.sidebar
            .and_then(|s| s.grip)
            .is_some_and(|g| contains(g, x, y))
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
            sidebar_collapsed: false,
            min_grid_width: 0.0,
            corner_items: CornerItems::NONE,
        }
    }

    fn layout_sidebar(i: &ChromeInput, collapsed: bool) -> Chrome {
        layout(&ChromeInput {
            sidebar_collapsed: collapsed,
            ..*i
        })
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

    const SIDES: [TabPlacement; 2] = [TabPlacement::Left, TabPlacement::Right];

    /// 折叠：侧栏宽度为 0，网格上方是铺满整个宽度的 A2 那一条，只有它能拖窗口，没有分隔条。
    #[test]
    fn collapsed_sidebars_leave_a_strip_above_the_grid() {
        for placement in SIDES {
            let i = input(placement);
            let c = layout_sidebar(&i, true);
            assert_tiles(&c, &i);
            let x = if placement == TabPlacement::Left {
                0.0
            } else {
                1000.0
            };
            assert_eq!(c.tab_strip, Rect::new(x, 0.0, 0.0, 640.0), "{placement:?}");
            let strip = Rect::new(0.0, 0.0, 1000.0, 32.0);
            assert_eq!(c.title_strip, Some(strip), "{placement:?}");
            assert_eq!(c.grid, Rect::new(0.0, 32.0, 1000.0, 608.0), "{placement:?}");
            assert_eq!(c.drag, vec![strip], "{placement:?}");
            assert_eq!(
                c.sidebar,
                Some(SidebarChrome {
                    collapsed: true,
                    grip: None,
                    parked: None,
                })
            );
            assert!(c.in_chrome(500.0, 10.0) && c.in_drag(500.0, 10.0));
            assert!(
                !c.in_chrome(2.0, 100.0),
                "{placement:?}: the grid reaches the edge"
            );
            // 红绿灯在那一条里，不压网格
            assert_eq!(overlap(mac_buttons().unwrap(), c.grid), 0.0);
        }
        // 上方布局没有侧栏可折叠
        let top = input(TabPlacement::Top);
        assert_eq!(layout_sidebar(&top, true), layout_sidebar(&top, false));
        assert_eq!(layout_sidebar(&top, true).sidebar, None);
    }

    /// 左侧布局展开时网格从顶边开始，折叠后上方多了 A2 那一条，网格矮了一条的高度；右侧布局
    /// 展开时本来就有这一条，高度不变，只是变宽。
    #[test]
    fn collapsing_changes_the_grid_height_only_on_the_left() {
        let left = input(TabPlacement::Left);
        let (open, shut) = (layout_sidebar(&left, false), layout_sidebar(&left, true));
        assert_eq!((open.grid.y, open.grid.h), (0.0, 640.0));
        assert_eq!((shut.grid.y, shut.grid.h), (32.0, 608.0));
        let right = input(TabPlacement::Right);
        let (open, shut) = (layout_sidebar(&right, false), layout_sidebar(&right, true));
        assert_eq!(open.grid.h, shut.grid.h);
        assert_eq!((open.grid.w, shut.grid.w), (780.0, 1000.0));
    }

    /// 动画中途：侧栏按露出的比例滑，宽度不变；网格是最终的尺寸，左侧布局贴着侧栏的右边，
    /// 右侧布局不动。网格的 y 左侧布局在两端之间走，右侧布局不动。两端和展开、收起后的布局
    /// 对得上。
    #[test]
    fn sliding_moves_the_sidebar_and_keeps_the_final_grid() {
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let i = input(placement);
            let (open, shut) = (layout_sidebar(&i, false), layout_sidebar(&i, true));
            for (target, name) in [(&open, "opening"), (&shut, "closing")] {
                let case = format!("{placement:?} {name}");
                let full = sliding(target, &open, &shut, 1.0, 2.0);
                assert_eq!(full.tab_strip, open.tab_strip, "{case}");
                assert_eq!((full.grid.x, full.grid.y), (open.grid.x, open.grid.y));
                let half = sliding(target, &open, &shut, 0.5, 2.0);
                assert_eq!(half.tab_strip.w, open.tab_strip.w, "{case}");
                assert_eq!((half.grid.w, half.grid.h), (target.grid.w, target.grid.h));
                let hidden = sliding(target, &open, &shut, 0.0, 2.0);
                assert_eq!(hidden.grid.y, shut.grid.y, "{case}");
                match placement {
                    TabPlacement::Left => {
                        assert_eq!(half.tab_strip.x, -110.0, "{case}");
                        assert_eq!(half.grid.x, 110.0, "{case}");
                        assert_eq!((open.grid.y, shut.grid.y), (0.0, 32.0));
                        assert_eq!(half.grid.y, 16.0, "{case}");
                        assert_eq!(full.grid.x, 220.0, "{case}");
                        assert_eq!(hidden.tab_strip.x + hidden.tab_strip.w, 0.0, "{case}");
                        assert_eq!(hidden.grid.x, 0.0, "{case}");
                    }
                    _ => {
                        assert_eq!(half.tab_strip.x, 890.0, "{case}");
                        assert_eq!(half.grid, target.grid, "{case}");
                        assert_eq!(hidden.tab_strip.x, 1000.0, "{case}");
                        assert_eq!(hidden.grid, target.grid, "{case}");
                    }
                }
                let grip = |c: &Chrome| c.sidebar.unwrap().grip.unwrap().x - c.tab_strip.x;
                assert_eq!(grip(&half), grip(&open), "{case}");
                // 开关和 "+" 停靠的那一条就是折叠后网格上方那一条。
                assert_eq!(half.sidebar.unwrap().parked, shut.title_strip, "{case}");
            }
        }
        let top = layout_sidebar(&input(TabPlacement::Top), false);
        assert_eq!(sliding(&top, &top, &top, 0.3, 2.0), top);
    }

    /// 平移量取整到物理像素：1x 时整点，2x 时半点。网格的 y 也一样。
    #[test]
    fn sliding_snaps_to_physical_pixels() {
        let i = input(TabPlacement::Left);
        let (open, shut) = (layout_sidebar(&i, false), layout_sidebar(&i, true));
        // 藏起来 220 × (1 - 0.3018) ≈ 153.6 pt：1x 取整到 154，2x 取整到 153.5。
        assert_eq!(
            sliding(&shut, &open, &shut, 0.3018, 1.0).tab_strip.x,
            -154.0
        );
        let at_2x = sliding(&shut, &open, &shut, 0.3018, 2.0);
        assert_eq!(at_2x.tab_strip.x, -153.5);
        assert_eq!(at_2x.grid.x, 220.0 - 153.5);
        // 网格的 y：32 - 32 × 0.3018 ≈ 22.34，2x 取整到 22.5。
        assert_eq!(at_2x.grid.y, 22.5);
    }

    /// 分隔条是那条 1 pt 的线加上侧栏那一边的 8 pt，和侧栏一样高；它归外壳，网格上一点也不占。
    #[test]
    fn the_grip_stays_on_the_sidebar_side_of_the_line() {
        let left = layout_sidebar(&input(TabPlacement::Left), false);
        // 分隔线是侧栏最右边那 1 pt：x 219..220，分隔条 211..220
        assert_eq!(
            left.sidebar.unwrap().grip,
            Some(Rect::new(211.0, 0.0, GRIP_WIDTH, 640.0))
        );
        let right = layout_sidebar(&input(TabPlacement::Right), false);
        // 分隔线是侧栏最左边那 1 pt：x 780..781，分隔条 780..789
        assert_eq!(
            right.sidebar.unwrap().grip,
            Some(Rect::new(780.0, 0.0, GRIP_WIDTH, 640.0))
        );
        assert!(left.in_grip(211.0, 300.0) && left.in_grip(219.5, 300.0));
        assert!(!left.in_grip(210.5, 300.0) && !left.in_grip(220.0, 300.0));
        assert!(right.in_grip(780.0, 300.0) && right.in_grip(788.5, 300.0));
        assert!(!right.in_grip(779.5, 300.0) && !right.in_grip(789.0, 300.0));
        assert!(left.in_chrome(215.0, 300.0) && !left.in_chrome(220.0, 300.0));
        // 全屏时整个布局往下让，分隔条也跟着
        let full = layout_sidebar(
            &ChromeInput {
                titlebar_height: 28.0,
                fullscreen: true,
                buttons: None,
                ..input(TabPlacement::Left)
            },
            false,
        );
        assert_eq!(
            full.sidebar.unwrap().grip,
            Some(Rect::new(211.0, 28.0, GRIP_WIDTH, 612.0))
        );
    }

    /// 分隔条和网格的滚动条热区（网格靠右的 14 pt）不相交：右侧布局时网格的右边就挨着侧栏
    /// （复查 2026-10-21）。各种窗口宽度、侧栏被挤窄、全屏都扫一遍。
    #[test]
    fn the_grip_never_meets_the_scrollbar_hot_zone() {
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            for (width, min_grid, fullscreen) in [
                (1000.0, 0.0, false),
                (1000.0, 0.0, true),
                (450.0, 300.0, false),
                (120.0, 300.0, false),
            ] {
                let i = ChromeInput {
                    width,
                    min_grid_width: min_grid,
                    fullscreen,
                    ..input(placement)
                };
                let c = layout(&i);
                let g = c.sidebar.unwrap().grip.unwrap();
                assert!(g.w >= 0.0 && g.x >= 0.0, "{placement:?} {width}: {g:?}");
                assert_eq!(overlap(g, c.grid), 0.0, "{placement:?} {width}");
                assert!(overlap(g, c.tab_strip) == area(g), "{placement:?} {width}");
                let mut x = g.x;
                while x < g.x + g.w {
                    for y in [g.y + 1.0, g.y + g.h / 2.0, g.y + g.h - 1.0] {
                        assert!(
                            !crate::scrollbar::in_hot_zone(c.grid, x, y),
                            "{placement:?} {width}: ({x}, {y})"
                        );
                    }
                    x += 0.25;
                }
            }
        }
    }

    #[test]
    fn sidebar_limit_follows_the_window() {
        let at = |width: f32| {
            sidebar_limit(&ChromeInput {
                width,
                min_grid_width: 300.0,
                ..input(TabPlacement::Left)
            })
        };
        assert_eq!(at(1000.0), MAX_SIDEBAR);
        assert_eq!(at(550.0), 250.0);
        assert_eq!(at(350.0), SQUEEZED_SIDEBAR);
        assert_eq!(at(60.0), 60.0);
        // 和 layout 实际画出来的宽度一致
        for width in [1000.0, 550.0, 350.0, 60.0] {
            let i = ChromeInput {
                width,
                min_grid_width: 300.0,
                sidebar_width: MAX_SIDEBAR,
                ..input(TabPlacement::Left)
            };
            assert_eq!(layout(&i).tab_strip.w, sidebar_limit(&i), "{width}");
        }
    }

    #[test]
    fn sidebar_state_clamps_and_toggles() {
        assert_eq!(SidebarState::new(50.0, false).width, MIN_SIDEBAR);
        assert_eq!(SidebarState::new(900.0, false).width, MAX_SIDEBAR);
        assert_eq!(SidebarState::new(f32::NAN, true).width, DEFAULT_SIDEBAR);
        let s = SidebarState::new(260.0, false);
        let t = s.toggled();
        assert_eq!(t, SidebarState::new(260.0, true), "width is kept");
        assert_eq!(t.toggled(), s);
    }

    /// 拖分隔条：边缘跟着指针走（按下的位置不跳），夹在范围里；拖到 120 以下是待收起，宽度停在
    /// 最小值，拖回来就不是了；松手收起后宽度是按下时的值，展开时回到它。右侧布局镜像。
    #[test]
    fn dragging_the_grip() {
        let state = SidebarState::new(DEFAULT_SIDEBAR, false);
        let i = input(TabPlacement::Left);
        let c = layout_sidebar(&i, false);
        let limit = sidebar_limit(&i);
        // 按在分隔线左边 3 pt 处（x 216，侧栏 220）
        let d = SidebarDrag::press(state, &c, 1000.0, 216.0).unwrap();
        assert_eq!(d.moved(1000.0, 216.0, limit), state, "no jump on press");
        assert_eq!(
            d.moved(1000.0, 276.0, limit),
            SidebarState::new(280.0, false)
        );
        assert_eq!(d.moved(1000.0, 900.0, limit).width, MAX_SIDEBAR);
        assert_eq!(
            d.moved(1000.0, 150.0, limit),
            SidebarState::new(MIN_SIDEBAR, false)
        );
        // 120 是界：raw = x + 4
        assert_eq!(
            d.moved(1000.0, 116.0, limit),
            SidebarState::new(MIN_SIDEBAR, false)
        );
        assert_eq!(d.overshoot(1000.0, 116.0), None);
        // 过界：不折叠，宽度停在最小值；画出来的边缘按阻尼往里退。
        assert_eq!(
            d.moved(1000.0, 115.0, limit),
            SidebarState::new(MIN_SIDEBAR, false)
        );
        assert_eq!(d.overshoot(1000.0, 115.0), Some(COLLAPSE_DAMPING));
        assert_eq!(d.overshoot(1000.0, 16.0), Some(100.0 * COLLAPSE_DAMPING));
        assert_eq!(d.overshoot(1000.0, 150.0), None, "dragged back");
        assert_eq!(d.overshoot(1000.0, f32::NAN), None);
        let shut = d.collapsed();
        assert_eq!(shut, SidebarState::new(DEFAULT_SIDEBAR, true));
        assert_eq!(
            shut.toggled(),
            state,
            "expanding restores the width before the drag"
        );
        assert_eq!(
            d.moved(1000.0, 196.0, limit),
            SidebarState::new(200.0, false)
        );
        // 窗口窄、侧栏最宽只能画 250：不存得更宽
        assert_eq!(d.moved(1000.0, 900.0, 250.0).width, 250.0);
        // limit 比下限还小（窗口很窄）：仍然夹在 160–400 里
        assert_eq!(d.moved(1000.0, 900.0, 96.0).width, MIN_SIDEBAR);
        assert_eq!(d.moved(1000.0, f32::NAN, limit), state);

        // 右侧：侧栏在 780..1000，按在分隔线右边 2 pt（x 782）
        let i = input(TabPlacement::Right);
        let c = layout_sidebar(&i, false);
        let d = SidebarDrag::press(state, &c, 1000.0, 782.0).unwrap();
        assert_eq!(d.moved(1000.0, 782.0, limit), state);
        assert_eq!(
            d.moved(1000.0, 742.0, limit),
            SidebarState::new(260.0, false)
        );
        assert_eq!(d.overshoot(1000.0, 1000.0 - 117.0), Some(COLLAPSE_DAMPING));
        assert_eq!(d.overshoot(1000.0, 1000.0 - 118.0), None);

        // 上方布局、折叠时：都没有分隔条可拖
        let top = layout_sidebar(&input(TabPlacement::Top), false);
        assert_eq!(SidebarDrag::press(state, &top, 1000.0, 10.0), None);
        let shut = layout_sidebar(&input(TabPlacement::Left), true);
        assert_eq!(SidebarDrag::press(state, &shut, 1000.0, 0.0), None);
    }

    /// 窗口窄到侧栏被挤的时候按下：按的是画出来的那条线，拖动从那里开始，不跳到存着的宽度。
    #[test]
    fn dragging_a_squeezed_sidebar_starts_where_it_is_drawn() {
        let i = ChromeInput {
            width: 450.0,
            min_grid_width: 300.0,
            ..input(TabPlacement::Left)
        };
        let c = layout_sidebar(&i, false);
        assert_eq!(c.tab_strip.w, 150.0);
        let state = SidebarState::new(DEFAULT_SIDEBAR, false);
        let d = SidebarDrag::press(state, &c, 450.0, 149.0).unwrap();
        // 往里拖 20：raw 130，夹到 160（画出来仍是 150）
        assert_eq!(d.moved(450.0, 129.0, sidebar_limit(&i)).width, MIN_SIDEBAR);
        assert_eq!(d.overshoot(450.0, 129.0), None);
        assert!(d.overshoot(450.0, 118.0).is_some());
    }

    fn with_corner(placement: TabPlacement) -> ChromeInput {
        ChromeInput {
            corner_items: CornerItems::RESTART,
            ..input(placement)
        }
    }

    /// 角落的位置：tab 在上方时是 tab 栏右端 38 pt（间距、按钮、离窗口边的距离），在 tab 栏和拖动区
    /// 里；侧栏展开时是侧栏底部 28 pt 的一行，不在拖动区里、不碰网格。角落里没有控件时宽度为 0，
    /// 区域还是正好铺满窗口。
    #[test]
    fn the_corner_ends_the_tab_strip_or_the_sidebar() {
        let top = layout(&with_corner(TabPlacement::Top));
        assert_eq!(top.corner, Rect::new(962.0, 0.0, 38.0, 32.0));
        let left = layout(&with_corner(TabPlacement::Left));
        assert_eq!(left.corner, Rect::new(0.0, 612.0, 220.0, FOOTER_HEIGHT));
        let right = layout(&with_corner(TabPlacement::Right));
        assert_eq!(right.corner, Rect::new(780.0, 612.0, 220.0, FOOTER_HEIGHT));
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            let i = with_corner(placement);
            let c = layout(&i);
            assert_tiles(&c, &i);
            assert_eq!(
                overlap(c.corner, c.tab_strip),
                area(c.corner),
                "{placement:?}"
            );
            assert_eq!(overlap(c.corner, c.grid), 0.0, "{placement:?}");
            if placement != TabPlacement::Top {
                for &d in &c.drag {
                    assert_eq!(overlap(d, c.corner), 0.0, "{placement:?} drag {d:?}");
                }
            }
            let none = layout(&input(placement));
            assert_eq!(none.corner.w, 0.0, "{placement:?} without items");
            assert_eq!(
                Chrome {
                    corner: none.corner,
                    corner_items: none.corner_items,
                    ..c
                },
                none,
                "{placement:?}: the corner moves nothing else"
            );
        }
    }

    /// 两个控件时上方的角落宽两个按钮加一个间距（68 pt），footer 还是一行、一样高；只有共享图标时
    /// 和只有重启按钮时一样大。
    #[test]
    fn two_corner_items_widen_only_the_top_corner() {
        let with = |placement, items| {
            layout(&ChromeInput {
                corner_items: items,
                ..input(placement)
            })
        };
        let top = with(TabPlacement::Top, CornerItems::BOTH);
        assert_eq!(top.corner, Rect::new(932.0, 0.0, 68.0, 32.0));
        assert_eq!(top.corner_items, CornerItems::BOTH);
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            let share = with(placement, CornerItems::SHARE);
            let restart = with(placement, CornerItems::RESTART);
            assert_eq!(share.corner, restart.corner, "{placement:?}");
            if placement != TabPlacement::Top {
                assert_eq!(with(placement, CornerItems::BOTH).corner, restart.corner);
            }
        }
        assert_eq!(CornerItems::NONE.count(), 0);
        assert_eq!(CornerItems::SHARE.count(), 1);
        assert_eq!(CornerItems::BOTH.count(), 2);
    }

    /// 侧栏折叠时没有角落（D10），网格上方那一条里也不放。
    #[test]
    fn a_collapsed_sidebar_has_no_corner() {
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let c = layout_sidebar(&with_corner(placement), true);
            assert_eq!(c.corner.w, 0.0, "{placement:?}");
            assert_eq!(c.corner.h, 0.0, "{placement:?}");
        }
    }

    /// 全屏、菜单栏一直显示时整个布局往下挪，角落也跟着挪：tab 栏右端往下 28，footer 的底边
    /// 还是窗口的底边。
    #[test]
    fn fullscreen_moves_the_corner_down() {
        let full = |placement| ChromeInput {
            titlebar_height: 28.0,
            fullscreen: true,
            buttons: None,
            ..with_corner(placement)
        };
        let top = layout(&full(TabPlacement::Top));
        assert_eq!(top.corner, Rect::new(962.0, 28.0, 38.0, FALLBACK_STRIP));
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let c = layout(&full(placement));
            assert_eq!(c.corner.y, 640.0 - FOOTER_HEIGHT, "{placement:?}");
            assert_eq!(c.corner.h, FOOTER_HEIGHT, "{placement:?}");
            assert_eq!(c.corner.x, c.tab_strip.x, "{placement:?}");
        }
    }

    /// 侧栏滑进滑出时 footer 是侧栏的一部分，跟着一起平移，高度和位置不变。
    #[test]
    fn the_footer_slides_with_the_sidebar() {
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let i = with_corner(placement);
            let (open, shut) = (layout_sidebar(&i, false), layout_sidebar(&i, true));
            for shown in [0.0, 0.3, 0.5, 1.0] {
                let c = sliding(&shut, &open, &shut, shown, 2.0);
                assert_eq!(c.corner.x, c.tab_strip.x, "{placement:?} {shown}");
                assert_eq!(
                    (c.corner.y, c.corner.w, c.corner.h),
                    (open.corner.y, open.corner.w, open.corner.h),
                    "{placement:?} {shown}"
                );
            }
        }
    }

    /// 窄窗口：侧栏挤到最窄时 footer 跟着变窄；tab 在上方时窗口窄到红绿灯右边放不下角落，角落才
    /// 藏（加号先藏，见 `tabbar`）。侧栏矮到放不下头部、节标题那一行和 footer 时 footer 藏起来。
    #[test]
    fn narrow_and_short_windows_squeeze_the_corner() {
        let squeezed = layout(&ChromeInput {
            width: 380.0,
            min_grid_width: 300.0,
            ..with_corner(TabPlacement::Left)
        });
        assert_eq!(squeezed.tab_strip.w, SQUEEZED_SIDEBAR);
        assert_eq!(
            squeezed.corner,
            Rect::new(0.0, 612.0, SQUEEZED_SIDEBAR, 28.0)
        );
        let top = |width| {
            layout(&ChromeInput {
                width,
                ..with_corner(TabPlacement::Top)
            })
        };
        // 红绿灯右缘加间距是 77。
        assert_eq!(top(77.0 + 38.0).corner, Rect::new(77.0, 0.0, 38.0, 32.0));
        assert_eq!(top(77.0 + 37.0).corner.w, 0.0);
        let tall = 32.0 + SECTION_HEIGHT + FOOTER_HEIGHT;
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let at = |height| {
                layout(&ChromeInput {
                    height,
                    ..with_corner(placement)
                })
                .corner
            };
            assert_eq!(
                at(tall),
                Rect::new(at(tall).x, 32.0 + SECTION_HEIGHT, 220.0, 28.0)
            );
            assert_eq!(at(tall - 1.0).w, 0.0, "{placement:?}");
        }
    }

    /// 角落里有控件时，左右布局的最小高度放得下头部、节标题那一行和 footer；最小尺寸的窗口里
    /// footer 是出来的。网格本来就更高时不变，tab 在上方时不变。
    #[test]
    fn the_minimum_size_leaves_room_for_the_footer() {
        let footer = 32.0 + SECTION_HEIGHT + FOOTER_HEIGHT;
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let i = with_corner(placement);
            let (w, h) = min_size(&i, 20.0);
            assert_eq!(h, footer, "{placement:?}");
            let c = layout(&ChromeInput {
                width: w,
                height: h,
                ..i
            });
            assert_eq!(c.corner.h, FOOTER_HEIGHT, "{placement:?}");
            assert_eq!(
                min_size(&input(placement), 20.0).1,
                match placement {
                    TabPlacement::Left => 32.0,
                    _ => 52.0,
                }
            );
            assert_eq!(min_size(&i, 200.0), min_size(&input(placement), 200.0));
        }
        let top = TabPlacement::Top;
        assert_eq!(
            min_size(&with_corner(top), 20.0),
            min_size(&input(top), 20.0)
        );
    }

    /// 窗口比 [`SQUEEZED_SIDEBAR`] 还窄时侧栏被夹到窗口宽（[`sidebar_limit`]）：这时没有 footer，
    /// 按钮不会伸出侧栏。正好挤到最窄时还有。
    #[test]
    fn a_sidebar_narrower_than_squeezed_has_no_footer() {
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let at = |width| {
                layout(&ChromeInput {
                    width,
                    min_grid_width: 300.0,
                    ..with_corner(placement)
                })
            };
            for width in [20.0, 30.0, SQUEEZED_SIDEBAR - 0.5] {
                let c = at(width);
                assert_eq!(c.tab_strip.w, width, "{placement:?} {width}");
                assert_eq!(c.corner.w, 0.0, "{placement:?} {width}");
            }
            let c = at(SQUEEZED_SIDEBAR);
            assert_eq!(c.corner.w, SQUEEZED_SIDEBAR, "{placement:?}");
        }
    }
}
