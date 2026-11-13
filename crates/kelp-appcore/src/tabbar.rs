//! 自绘 tab 栏（设计草案 §5、§6.4；UI 决定见 `docs/design/kelp-core.md` 末尾）。
//!
//! 横排在窗口顶部，和透明标题栏同一行（`docs/design/kelp-shell.md` §2–§4）：栏的矩形和
//! 给红绿灯让出的起点由 [`crate::chrome`] 给出，栏高等于系统标题栏的高度。竖排时是左边或
//! 右边的侧栏：顶部一条和标题栏一样高的头部放侧栏开关和加号（左侧时还有红绿灯），下面一行
//! 一个 tab。右侧布局时网格上方让给红绿灯的那一条（`Chrome::title_strip`）这里不画，见
//! [`build`]。侧栏折叠后开关和加号挪到网格上方那一条里（`docs/research/sidebar-collapse.html`）。
//! 布局和命中测试是纯函数，画图只往 `UiList` 里写命令；只有模型或布局变化时才重建。
//!
//! tab 宽度按可用宽度均分再夹在上下限之间，不看标题有多长；标题超长时交给渲染器用省略号截断。
//! 分组时（`docs/design/sidebar-groups.md`）侧栏每组前面一行组标题；tab 在上方时每组前面一个组
//! 标签，宽度按内容量（[`label_width`]，用 `UiList::measure`，和画的时候同一套排版）。
//!
//! 角落（`Chrome::corner`）里的控件也在这里排、命中和画：tab 在上方时 tab 和加号在它左边结束，
//! 侧栏展开时 tab 列表在 footer 上面结束。

use std::borrow::Cow;

use kelp_render::theme::UiColors;

use crate::chrome::{Chrome, TabPlacement};
use kelp_agents::BlockedReason;
use kelp_render::ui::{
    Border, Icon, Overflow, Rect, RectStyle, Rgba, Shadow, TextLayout, TextStyle, UiFont, UiImage,
    UiList, Weight,
};

const PLUS_WIDTH: f32 = 34.0;
/// 侧栏头部（和折叠后网格上方那一条）里的按钮：开关和加号，并排，开关在前。角落里的按钮也一样大。
pub(crate) const BUTTON_W: f32 = 28.0;
const BUTTON_H: f32 = 24.0;
pub(crate) const BUTTON_GAP: f32 = 2.0;
/// 按钮离侧栏边缘的距离。
const BUTTON_INSET: f32 = 6.0;
/// 右侧布局折叠后、和 tab 在上方时角落里，按钮离窗口右边的距离。
pub(crate) const BUTTON_INSET_STRIP: f32 = 8.0;
/// 侧栏开关图标的方框和描边。
const SIDEBAR_ICON_W: f32 = 14.0;
const SIDEBAR_ICON_H: f32 = 12.0;
const SIDEBAR_ICON_STROKE: f32 = 1.25;
/// 竖条离方框边的距离。
const SIDEBAR_ICON_BAR: f32 = 4.5;
/// 分组按钮图标（[`group_icon`]）每根线的粗细。
const GROUP_ICON_STROKE: f32 = 1.5;
/// 待收起时侧栏内容的不透明度乘多少（[`faded`]）。
const COLLAPSE_DIM: f32 = 0.4;
/// 待收起时侧栏中间的提示图标是开关图标的几倍大。
const COLLAPSE_HINT_SCALE: f32 = 2.0;
const MAX_TAB_WIDTH: f32 = 240.0;
/// 再窄就放不下标题和右边那一格了；tab 太多时超出的部分被裁掉。
const MIN_TAB_WIDTH: f32 = 72.0;
const TAB_INSET_Y: f32 = 4.0;
const PAD_X: f32 = 10.0;
/// 状态图标的大小，画在右边那一格的中间。
const ICON: f32 = 12.0;
/// 状态圆点的直径，画在图标格子中间。填满整格的实心一块比线条画的转圈重得多。
const DOT: f32 = 8.0;
/// 转圈比别的状态图标大一点：只有一圈细线，同样大时显得轻。
const SPINNER: f32 = 13.0;
/// tab 右边那一格（状态图标和 × 共用，[`TabRects::slot`]），也是 × 悬停时方框的大小。
const SLOT: f32 = 16.0;
const GAP: f32 = 6.0;
/// tab 标题的字号（系统 UI 字体）。就地改名的输入框用同样的字号。
pub const TITLE_PT: f32 = 12.0;
/// 竖排时一行的高度：底色高 36 pt，行与行之间空 2 pt（[`ROW_INSET_Y`]）。
pub const ROW_HEIGHT: f32 = 38.0;
/// 竖排时 tab 底色离行的上下边的距离。
const ROW_INSET_Y: f32 = 1.0;
/// 侧栏分组时组标题那一行的高度（`docs/design/sidebar-groups.md`）。
pub const HEADER_HEIGHT: f32 = 26.0;
/// 组标题的内容（箭头、图标、组名）垂直居中在离行顶这么远的地方，比行的正中低 1 pt：上一组的
/// 最后一行和组标题之间比组标题和它下面的 tab 之间宽一点，组和组才分得开。
const HEADER_MID: f32 = 14.0;
/// 侧栏头部下面那一行节标题（[`Layout::section`]）的高度：放得下一个按钮。
pub const SECTION_HEIGHT: f32 = BUTTON_H + 3.0;
/// 节标题的文字和字号。
pub const SECTION_TITLE: &str = "Tabs";
const SECTION_PT: f32 = 12.0;
/// 节标题那一行的内容（标题、分组按钮）垂直居中在离行顶这么远的地方：比行的正中低，靠近下面的
/// tab 列表。
const SECTION_MID: f32 = 16.5;
/// 组标题的字号，比 tab 标题小一号。
const HEADER_PT: f32 = 11.0;
/// tab 在上方时组标签里文件夹、手、标题之间的距离。
const HEADER_GAP: f32 = 4.0;
/// 侧栏组标题里各样东西的中心或起点离行左边的距离：折叠箭头、文件夹（或手）、组名。
const HEADER_CHEVRON_X: f32 = 14.75;
const HEADER_ICON_X: f32 = 32.5;
const HEADER_TEXT_X: f32 = 46.0;
/// 侧栏组标题的折叠箭头画多大（格子边长）：比别的图标小，只是个提示。
const CHEVRON: f32 = 10.75;
/// 侧栏里 tab 的标题比 tab 栏多往里缩的长度：标题离底色左边 10 pt，和底色左右各缩的
/// [`SIDE_INSET`] 加起来。分组不分组一样，组标题的箭头和文件夹比 tab 标题更靠左。
const SIDEBAR_TITLE: f32 = SIDE_INSET;
/// 侧栏里右边那一格比 tab 栏多往里缩的长度：状态图标的中心离底色右边约 15 pt。
const SIDEBAR_END: f32 = 5.25;
/// 侧栏里标题的右边比右边那一格多让出的长度：标题最远到底色右边往里 54 pt，长标题早一点截断，
/// 和状态图标之间留出一段空白。
const SIDEBAR_TRAIL: f32 = 24.5;
/// 组标签（tab 在上方）的个数离右边那一格的距离。量出来的是排版宽度，数字的墨迹可能比它宽一点，多留一些。
const COUNT_INSET: f32 = 2.0;
/// tab 在上方时的组标签（[`label_width`]）：宽度按内容算，夹在这两个值之间，组名放不下时截断。
const LABEL_MAX: f32 = 160.0;
const LABEL_MIN: f32 = 40.0;
/// tab 在上方时组标签前面空出的距离，第一组前面不空。
const GROUP_GAP: f32 = 8.0;
/// 竖排时 tab 背景离侧栏两边的距离。
const SIDE_INSET: f32 = 8.0;
/// tab 底色和落脚点虚线框的圆角：tab 在上方时（[`TAB_RADIUS`]），侧栏里（[`ROW_RADIUS`]）。
const TAB_RADIUS: f32 = 6.0;
const ROW_RADIUS: f32 = 8.0;

/// 变形到底时的圆角，和拖动图像（缩略图）的圆角一样。
const MORPH_IMAGE_RADIUS: f32 = 8.0;

/// 变形到底时的阴影，按进度变深。【待验证】数值要在真窗口里看：拖出那一刻系统的拖动图像有没有
/// 阴影，接手时会不会闪。
const MORPH_SHADOW: Shadow = Shadow {
    radius: 12.0,
    offset_y: 4.0,
    color: Rgba::new(0, 0, 0, 80),
};
/// 落脚点虚线框：线宽（逻辑 pt，渲染器取整到物理像素）、每段虚线的长度和间隔。
const SLOT_LINE: f32 = 1.0;
const SLOT_DASH: f32 = 4.0;
const SLOT_GAP: f32 = 3.0;

pub const HIDE_SIDEBAR_TOOLTIP: &str = "Hide Sidebar (⌃⌘S)";
pub const SHOW_SIDEBAR_TOOLTIP: &str = "Show Sidebar (⌃⌘S)";
/// tab 右边那一格换成 × 时的 tooltip。Close Tab 命令没有绑键，⌘W 先关 pane，× 关的也可能不是
/// 活动 tab，所以不写快捷键。
pub const CLOSE_TAB_TOOLTIP: &str = "Close Tab";
/// 侧栏顶上分组按钮的 tooltip，和它弹的菜单同名。
pub const GROUP_TABS_TOOLTIP: &str = "Group Tabs";

/// tab 上显示的 agent 状态（`docs/design/kelp-app.md` §6.4）。idle 不显示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStatus {
    Working,
    /// 等权限、等输入、等登录；Codex 的 blocked 不带原因，是 `None`。
    Blocked(Option<BlockedReason>),
    /// 完成了但用户还没看：醒目的圆点。
    Done,
    /// 完成了，用户看过了：tab 上不画（没有要用户做的事，和空闲的 shell 一样），tooltip 和
    /// VoiceOver 照样说 Done。到下一轮开始、状态被清掉（Idle、OSC 的 Cleared）或者 agent 结束为止
    /// （`Pane::tab_status`）。
    DoneSeen,
    Error,
    /// 后台的 pane 响过铃，用户还没看到：喇叭（term-notify.md §11）。不是 pane 的状态，只在画
    /// tab、发 TABS_CHANGED 时合进去（`Pane::tab_status` 不会给它）。
    Bell,
}

impl TabStatus {
    /// 分屏后 tab 上只显示一个状态，取 tab 里所有 pane 里最要紧的：等用户处理的 Blocked，
    /// 然后是没看过的 Done、Error、响铃、Working，最后是看过的 Done。Done 排在 Error 前面：Error
    /// 看过了也不会消失，没看过的 Done 才是新消息，否则一个旧的 Error 会一直盖住它（kelp-f6 定）。
    /// 响铃排在 Working 前面：转圈是常态，响铃是新发生的事；前三个本身就在说"来看看"
    /// （kelp-10 定）。
    pub fn summary(statuses: impl IntoIterator<Item = Option<TabStatus>>) -> Option<TabStatus> {
        statuses.into_iter().flatten().max_by_key(|s| match s {
            TabStatus::DoneSeen => 0,
            TabStatus::Working => 1,
            TabStatus::Bell => 2,
            TabStatus::Error => 3,
            TabStatus::Done => 4,
            TabStatus::Blocked(_) => 5,
        })
    }

    /// 状态的说明，是 TABS_CHANGED 的 `tooltip` 字段（VoiceOver 读它），画出来的 tooltip 在它
    /// 的基础上加 agent 的说明（[`tooltip_with_detail`](Self::tooltip_with_detail)）：
    /// sentence-style 的短语，不加句号。agent 带着绕过权限确认的参数时另起一行说明（`bypass`）。
    pub fn tooltip(self, bypass: bool) -> &'static str {
        macro_rules! text {
            ($s:literal) => {
                if bypass {
                    concat!($s, "\nPermissions bypassed")
                } else {
                    $s
                }
            };
        }
        match self {
            TabStatus::Working => text!("Working"),
            TabStatus::Blocked(Some(BlockedReason::Permission)) => text!("Waiting for permission"),
            TabStatus::Blocked(Some(BlockedReason::Question)) => text!("Waiting for input"),
            TabStatus::Blocked(Some(BlockedReason::Auth)) => text!("Waiting for sign-in"),
            TabStatus::Blocked(None) => text!("Waiting for you"),
            TabStatus::Done | TabStatus::DoneSeen => text!("Done"),
            TabStatus::Error => text!("Error"),
            TabStatus::Bell => text!("Bell rang"),
        }
    }

    /// 要不要显示 agent 给的说明（7501 的 msg 等）。Working 时 agent 一直在换说明，没有要用户
    /// 看的东西，不显示（kelp-10 定）。
    pub fn shows_detail(self) -> bool {
        self != TabStatus::Working
    }

    /// 悬停在 tab 上（右边那一格除外）时的原生 tooltip：[`tooltip`](Self::tooltip) 的状态那一行
    /// 后面另起一行写 agent 给的说明 `detail`（已经清理过，[`crate::sanitize::detail_for_display`]），
    /// 原文照写，不翻译、不改大小写。没有说明时就是 [`tooltip`](Self::tooltip)。
    pub fn tooltip_with_detail(self, bypass: bool, detail: Option<&str>) -> Cow<'static, str> {
        let Some(detail) = detail.filter(|_| self.shows_detail()) else {
            return Cow::Borrowed(self.tooltip(bypass));
        };
        let mut text = format!("{}\n{detail}", self.tooltip(false));
        if bypass {
            text.push_str("\nPermissions bypassed");
        }
        Cow::Owned(text)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabItem {
    pub title: String,
    pub status: Option<TabStatus>,
    pub exited: bool,
    /// 前台的 agent 带着绕过权限确认的参数启动。不单独画，写在状态的 tooltip 里。
    pub bypass: bool,
}

impl TabItem {
    /// 画出来的状态 tooltip（[`TabStatus::tooltip_with_detail`]），`detail` 是 agent 给的说明。
    /// 没有状态就没有 tooltip（bypass 也看不出来，用户定）。进程退出后 agent 不在了，不说 bypass。
    pub fn tooltip(&self, detail: Option<&str>) -> Option<Cow<'static, str>> {
        self.status
            .map(|s| s.tooltip_with_detail(self.bypass && !self.exited, detail))
    }
}

/// 分组时组标题（侧栏）或组标签（tab 在上方）上显示的东西（`docs/design/sidebar-groups.md` §3、§7）。
#[derive(Clone, Debug, PartialEq)]
pub struct GroupHeader {
    pub title: String,
    /// 组里有几个 tab，收起时藏起来的也算。
    pub count: usize,
    pub collapsed: bool,
    /// Needs Attention：标题前面画一只举起的手。
    pub attention: bool,
    /// 按文件夹分组时的一个文件夹（不是 Other）：标题前面画一个文件夹。
    pub folder: bool,
    /// 收起时显示组里最急的状态（[`TabStatus::summary`]）；展开时为 None。
    pub status: Option<TabStatus>,
    /// 拖着的 tab 现在松手会放进这个收起的组（§6）：和悬停一样画底色。
    pub drop_target: bool,
    /// 不透明度，平常是 1；组出现、消失时淡入淡出（[`crate::tab_slide`]）。
    pub fade: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Tab(usize),
    Close(usize),
    Plus,
    /// 侧栏开关。
    SidebarToggle,
    /// 侧栏顶上的分组按钮，按下弹 Group Tabs 菜单。
    GroupMenu,
    /// 侧栏的分隔条，按住拖改宽度。
    Grip,
    /// 分组时第几个组的标题或标签，点了收起或展开。
    Header(usize),
    /// 角落里的控件（`Chrome::corner`）。
    Corner(CornerItem),
}

/// 角落里的控件（`docs/design/upgrade-handoff.md` §2.5、`docs/design/remote-qr-pairing.md` §6）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CornerItem {
    /// 磁盘上装了新的构建，点了重启用它。
    Restart,
    /// 在共享给 iPhone，点了打开 Share to iPhone 面板。
    Share,
}

/// 角落里共享图标的样子（`docs/design/remote-qr-pairing.md` §6）。颜色都是主题里已有的。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareLook {
    /// 在监听（或者正在开始），没有手机连着：和别的按钮一样暗，悬停时是文字色。
    Idle,
    /// 有手机连着：强调色。
    Connected,
    /// 要共享，但选的网络现在没有地址：tab 上"在等"的颜色。
    Waiting,
    /// 出错了，没在共享：tab 上出错的颜色。
    Error,
}

/// 角落里各控件的 tooltip（[`tooltip_at`]），没有的是 None。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CornerTips<'a> {
    pub restart: Option<&'a str>,
    pub share: Option<&'a str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabBarModel {
    pub tabs: Vec<TabItem>,
    pub active: usize,
    pub hovered: Option<Hit>,
    /// 正在拖动的 tab（`tabdrag`）：最后画，盖在让位的 tab 上面。
    pub dragging: Option<usize>,
    /// 变着形的 tab（[`crate::tab_slide::TabSlide::morph`]）：拖动中跟着指针的那个，或者松手、
    /// 取消后正退回去的那个。画在露出区外面，盖在所有 tab 上面（[`draw_morph`]）。
    pub morph: Option<Morph>,
    /// 松手会落到的那一格（栏里排序时是没让位时的 tab 矩形，系统拖动经过时是让出的空位），画一个
    /// 虚线框。
    pub drop_slot: Option<Rect>,
    /// 被拖出 tab 栏、正在系统拖动会话里的 tab（kelp.h 的 BEGIN_TAB_DRAG），窗口里只有它一个时：
    /// 留在原位，画淡。
    pub faded: Option<usize>,
    /// 同上，窗口里还有别的 tab 时：原位收起，不画（[`crate::tabdrag::open_up`]）。
    pub hidden: Option<usize>,
    /// 系统拖动经过 tab 栏时被拖的东西（kelp.h 的 `KELP_DROP_HIDE_IMAGE`：前端藏起拖动图像，由
    /// 这里画）：画成活动 tab 的样子，摆在这个矩形里，最后画。
    pub floating: Option<(TabItem, Rect)>,
    /// 正在拖分隔条：分隔线一直高亮，指针离开分隔条也一样。
    pub resizing_sidebar: bool,
    /// 拖分隔条到了待收起（`chrome::COLLAPSE_BELOW`）：侧栏压暗，中间显示开关的图标，松手就收起。
    pub collapsing_sidebar: bool,
    /// 正在就地改名的 tab：标题由叠在上面的输入框显示，这里不画；右边那一格照画。
    pub renaming: Option<usize>,
    /// tab 正在滑（[`crate::tab_slide`]）：画在哪里和指针下面是哪个 tab 对不上，右边那一格照旧
    /// 显示状态，不换成 ×。
    pub sliding: bool,
    /// 分组时各组的标题或标签，和 `Layout::headers` 一一对应；不分组时是空的。
    pub groups: Vec<GroupHeader>,
    /// 角落里的共享图标画成什么样；没在共享时是 None（角落里也没有它）。
    pub share: Option<ShareLook>,
}

/// 变着形的 tab（[`TabBarModel::morph`]）。
#[derive(Clone, Debug, PartialEq)]
pub struct Morph {
    pub index: usize,
    /// 0 是 tab，1 是拖动图像（[`crate::tabdrag::TabDrag::progress`]）。
    pub t: f32,
    /// tab 的缩略图（传到了 GPU），画好了才有：有它时变成缩略图，没有时变成标题图。
    pub image: Option<UiImage>,
    /// 缩略图下面的底色：终端的背景色。
    pub backdrop: Rgba,
}

/// tab 标题的字重，换成 NSFontWeight 的值给就地改名的输入框：活动 tab 是 Medium（0.23），
/// 其他是 Regular（0）。和 [`build`] 里画标题用的 `Weight` 对应。
pub fn title_font_weight(active: bool) -> f32 {
    if active { 0.23 } else { 0.0 }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabRects {
    pub tab: Rect,
    /// 标题区，一直到右边那一格左边，不管有没有状态（就地改名的输入框也是这么宽）。
    pub title: Rect,
    /// 右边那一格：平时画状态图标（没有状态就空着），指针在这个 tab 上时画 ×，点它关 tab
    /// （用户 10-26 定，`docs/design/kelp-app.md` §6.4）。
    pub slot: Rect,
}

impl TabRects {
    /// 状态图标画在哪里：右边那一格的中间。
    pub fn status_icon(&self) -> Rect {
        centered(self.slot, ICON, ICON)
    }

    /// 同一个 tab 换到 `tab` 这个矩形（滑动的中途），标题的缩进不变。
    pub(crate) fn resized(&self, tab: Rect) -> TabRects {
        indented(
            tab,
            Inset {
                title: self.title.x - self.tab.x - PAD_X,
                end: self.tab.x + self.tab.w - PAD_X - SLOT - self.slot.x,
                trail: self.slot.x - GAP - self.title.x - self.title.w,
            },
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// 整条 tab 栏，或者整条侧栏（含头部）。
    pub bar: Rect,
    /// tab 露出来、点得到的区域：横排时从红绿灯右边到加号，竖排时是头部和节标题那一行以下。
    /// 平移出去的部分被裁掉。
    pub area: Rect,
    pub vertical: bool,
    pub tabs: Vec<TabRects>,
    /// 加号。放不下时宽度为 0，不画、点不到。
    pub plus: Rect,
    /// 侧栏开关，只在左右布局、并且 `Chrome::sidebar` 有值时出现；没有或放不下时宽度为 0。
    pub toggle: Rect,
    /// 分组按钮：侧栏展开、没在滑时在节标题那一行（`section`）的右端；侧栏折叠或正在滑、
    /// tab 在上方时宽度为 0。
    pub group: Rect,
    /// 侧栏头部下面那一行节标题：左边写 [`SECTION_TITLE`]，右边是分组按钮。不跟着 tab 滚，
    /// 不是拖动的落点。tab 在上方时为空。
    pub section: Rect,
    /// 侧栏已折叠：不画侧栏，开关和加号在网格上方那一条里。
    pub collapsed: bool,
    /// 侧栏在窗口右边（开关的图标镜像）。
    pub right: bool,
    /// 分隔条能按住拖的区域（`SidebarChrome::grip`）；没有时宽度为 0。
    pub grip: Rect,
    /// 栏和网格之间的那条线：横排在栏底，竖排在侧栏靠网格的一边。
    pub border: Rect,
    /// 分组时各组的标题（侧栏）或标签（tab 在上方），按组的顺序；不分组时是空的。
    pub headers: Vec<Rect>,
    /// tab 的内容比 tab 栏多往里缩的长度（[`Inset`]）：tab 在上方时是 0。
    pub inset: Inset,
    /// 角落（`Chrome::corner`）：tab 在上方时 tab 栏右端那一段，侧栏展开时底部的 footer；没有时
    /// 宽度为 0。
    pub corner: Rect,
    /// 角落里的重启按钮；没有或放不下时宽度为 0。
    pub restart: Rect,
    /// 角落里的共享图标，在最右；没有或放不下时宽度为 0。
    pub share: Rect,
}

/// 分组时的一行（[`layout_rows`]）或一项（tab 在上方，[`layout_groups`]）：组标题，或者 tab 列表里的
/// 第几个 tab。侧栏不分组时每个 tab 一行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Header(usize),
    Tab(usize),
}

impl Row {
    fn height(self) -> f32 {
        match self {
            Row::Header(_) => HEADER_HEIGHT,
            Row::Tab(_) => ROW_HEIGHT,
        }
    }
}

/// 不分组时侧栏的行：每个 tab 一行。
fn plain_rows(count: usize) -> Vec<Row> {
    (0..count).map(Row::Tab).collect()
}

/// 按 [`Chrome`] 给出的区域排 tab。`scroll` 是整排沿排列方向平移出去的长度（逻辑 pt），
/// 超出范围的按范围算；要露出活动 tab 时先用 [`reveal`] 算。
pub fn layout_for(chrome: &Chrome, count: usize, scroll: f32) -> Layout {
    layout_for_rows(chrome, None, &[], count, scroll)
}

/// 同 [`layout_for`]，分组时按 `rows` 排：侧栏见 [`layout_rows`]，tab 在上方时见
/// [`layout_groups`]，`labels` 是各组标签的宽度（[`label_width`]），只有 tab 在上方时用。`rows`
/// 是 None 时和 [`layout_for`] 一样。
pub fn layout_for_rows(
    chrome: &Chrome,
    rows: Option<&[Row]>,
    labels: &[f32],
    count: usize,
    scroll: f32,
) -> Layout {
    let bar = chrome.tab_strip;
    // tab 排在角落以外：先按去掉角落的那一段排，再换回整条（底色、命中、分隔线都按整条）。
    let tabs = tabs_bar(chrome);
    let plain;
    let rows = match (rows, chrome.placement) {
        (_, TabPlacement::Top) => {
            let mut l = match rows {
                Some(rows) => layout_groups(tabs, chrome.reserve_x, rows, labels, count, scroll),
                None => layout(tabs, chrome.reserve_x, count, scroll),
            };
            l.bar = bar;
            l.border = Rect::new(bar.x, bar.y + bar.h - 1.0, bar.w, 1.0);
            l.corner = chrome.corner;
            (l.restart, l.share) = corner_buttons(chrome, false);
            return l;
        }
        (Some(rows), _) => rows,
        (None, _) => {
            plain = plain_rows(count);
            &plain[..]
        }
    };
    // tab 在上方的在前面已经返回了。
    let mut l = match chrome.placement {
        TabPlacement::Top | TabPlacement::Left => {
            let mut l = layout_rows(
                tabs,
                chrome.strip_height,
                chrome.reserve_x,
                rows,
                count,
                scroll,
            );
            l.border = Rect::new(bar.x + bar.w - 1.0, bar.y, 1.0, bar.h);
            l
        }
        TabPlacement::Right => {
            // 红绿灯在窗口左上角，网格上方那一条里，不在侧栏里。
            let mut l = layout_rows(tabs, chrome.strip_height, 0.0, rows, count, scroll);
            l.border = Rect::new(bar.x, bar.y, 1.0, bar.h);
            l.right = true;
            l
        }
    };
    l.bar = bar;
    l.corner = chrome.corner;
    (l.restart, l.share) = corner_buttons(chrome, true);
    let Some(side) = chrome.sidebar else {
        return l;
    };
    l.collapsed = side.collapsed;
    l.grip = side.grip.unwrap_or_default();
    let left = chrome.placement == TabPlacement::Left;
    // 开关和加号靠终端那一端；折叠后在网格上方那一条里：左侧布局紧跟红绿灯，右侧布局在最右端。
    let parked = |t: Rect| {
        let start = t.x + chrome.reserve_x.max(BUTTON_INSET);
        let span = (start.min(t.x + t.w), t.x + t.w);
        let b = if left {
            header_buttons(span, t.y, chrome.strip_height, Anchor::Start(0.0), true)
        } else {
            let anchor = Anchor::End(BUTTON_INSET_STRIP);
            header_buttons(span, t.y, chrome.strip_height, anchor, true)
        };
        (b.toggle, b.plus)
    };
    let (toggle, plus) = match (side.collapsed, chrome.title_strip) {
        (true, Some(t)) => parked(t),
        _ => {
            let (start, anchor) = if left {
                (chrome.reserve_x, Anchor::End(BUTTON_INSET))
            } else {
                (0.0, Anchor::Start(BUTTON_INSET))
            };
            let span = (bar.x + start.clamp(0.0, bar.w), bar.x + bar.w);
            let b = header_buttons(span, bar.y, chrome.strip_height, anchor, true);
            let (mut toggle, mut plus) = (b.toggle, b.plus);
            // 侧栏滑进滑出的中途：按钮跟着侧栏走，走到折叠时的位置就停住，不当场出现或消失。
            if let Some(t) = side.parked {
                let (at_toggle, at_plus) = parked(t);
                let stop = |r: &mut Rect, at: Rect| {
                    r.x = if left { r.x.max(at.x) } else { r.x.min(at.x) };
                };
                stop(&mut toggle, at_toggle);
                stop(&mut plus, at_plus);
            }
            (toggle, plus)
        }
    };
    l.toggle = toggle;
    l.plus = plus;
    // 分组按钮只在侧栏展开、停稳时有：滑动时开关和加号要停在折叠时的位置，它没有地方停。折叠
    // 时侧栏宽 0（`chrome::layout`），节标题那一行放不下它，本来就没有。
    if side.parked.is_some() {
        l.group.w = 0.0;
    }
    l
}

/// 去掉角落以后排 tab 的那一段：tab 在上方时到角落的左边为止，侧栏到 footer 的上面为止。
fn tabs_bar(chrome: &Chrome) -> Rect {
    let (bar, c) = (chrome.tab_strip, chrome.corner);
    match chrome.placement {
        TabPlacement::Top if c.w > 0.0 => Rect {
            w: (c.x - bar.x).clamp(0.0, bar.w),
            ..bar
        },
        TabPlacement::Left | TabPlacement::Right if c.w > 0.0 && c.h > 0.0 => Rect {
            h: (c.y - bar.y).clamp(0.0, bar.h),
            ..bar
        },
        _ => bar,
    }
}

/// 角落里的按钮（重启、共享），排成一行靠右，中间隔 [`BUTTON_GAP`]：共享图标在最右，重启按钮在
/// 它左边（`chrome::CornerItems`）。tab 在上方时离窗口右边 [`BUTTON_INSET_STRIP`]（和
/// `chrome::layout` 算角落宽度时一样），footer 里离侧栏边 [`BUTTON_INSET`]。角落有宽度时总放得下：
/// 上方布局放不下时角落宽度为 0，footer 比 `chrome::SQUEEZED_SIDEBAR` 窄时也是 0
/// （`chrome::layout`）。没有的按钮、没有角落时就是角落本身（宽度为 0）。
fn corner_buttons(chrome: &Chrome, footer: bool) -> (Rect, Rect) {
    let (corner, items) = (chrome.corner, chrome.corner_items);
    let none = Rect { w: 0.0, ..corner };
    if corner.w <= 0.0 {
        return (none, none);
    }
    let bh = BUTTON_H.min(corner.h.max(0.0));
    let y = corner.y + (corner.h - bh) / 2.0;
    let inset = if footer {
        BUTTON_INSET
    } else {
        BUTTON_INSET_STRIP
    };
    let slot = |i: usize| {
        let x = corner.x + corner.w - inset - BUTTON_W - i as f32 * (BUTTON_W + BUTTON_GAP);
        Rect::new(x, y, BUTTON_W, bh)
    };
    let share = if items.share { slot(0) } else { none };
    let restart = if items.restart {
        slot(usize::from(items.share))
    } else {
        none
    };
    (restart, share)
}

/// tab 栏画到的范围，chrome 层摆在这里（`Renderer::set_chrome_rect`）：没折叠时是整条 tab 栏或
/// 侧栏，再加上开关和加号（侧栏折叠或者正在滑时，它们停在网格上方那一条里）。分组按钮只在侧栏
/// 展开、停稳时有，在侧栏里面，不用另算。[`build`] 不往
/// 这外面画，画了也会被 chrome 层裁掉。右侧布局网格上方那一条什么都不画（A2），不算进来，
/// 不然 chrome 层就盖住了整个窗口。
pub fn canvas(layout: &Layout) -> Rect {
    let bar = (!layout.collapsed).then_some(layout.bar);
    [bar, Some(layout.toggle), Some(layout.plus)]
        .into_iter()
        .flatten()
        .filter(|r| r.w > 0.0 && r.h > 0.0)
        .reduce(|a, b| {
            let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
            let (x1, y1) = ((a.x + a.w).max(b.x + b.w), (a.y + a.h).max(b.y + b.h));
            Rect::new(x0, y0, x1 - x0, y1 - y0)
        })
        .unwrap_or_default()
}

/// 按钮从哪一端排，离那一端多远。
#[derive(Clone, Copy)]
enum Anchor {
    Start(f32),
    End(f32),
}

/// 侧栏头部的按钮（[`header_buttons`]），放不下的宽度为 0。
struct HeaderButtons {
    toggle: Rect,
    plus: Rect,
}

/// 在 x 范围 `span` 里排开关和加号（`toggle` 为 false 时没有开关），垂直居中在 `y`、`h` 那一
/// 条里，开关在前。放不下时先藏加号（还有 ⌘T），再连开关一起藏（还有 ⌃⌘S 和菜单）。
fn header_buttons(span: (f32, f32), y: f32, h: f32, anchor: Anchor, toggle: bool) -> HeaderButtons {
    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        Toggle,
        Plus,
    }
    let inset = match anchor {
        Anchor::Start(d) | Anchor::End(d) => d,
    };
    let room = span.1 - span.0 - inset;
    let width = |n: usize| n as f32 * BUTTON_W + n.saturating_sub(1) as f32 * BUTTON_GAP;
    // 按要不要藏的先后排：越靠后越先藏。
    let wanted: Vec<Kind> = [(Kind::Toggle, toggle), (Kind::Plus, true)]
        .into_iter()
        .filter_map(|(k, on)| on.then_some(k))
        .collect();
    let n = (0..=wanted.len())
        .rev()
        .find(|&n| n == 0 || width(n) <= room)
        .unwrap_or(0);
    let shown = &wanted[..n];
    let x = match anchor {
        Anchor::Start(d) => span.0 + d,
        Anchor::End(d) => span.1 - d - width(n),
    };
    let bh = BUTTON_H.min(h.max(0.0));
    let by = y + (h - bh) / 2.0;
    let mut out = HeaderButtons {
        toggle: Rect::new(x, by, 0.0, bh),
        plus: Rect::new(x, by, 0.0, bh),
    };
    let mut k = 0.0;
    for &kind in shown {
        let r = Rect::new(x + k * (BUTTON_W + BUTTON_GAP), by, BUTTON_W, bh);
        match kind {
            Kind::Toggle => out.toggle = r,
            Kind::Plus => out.plus = r,
        }
        k += 1.0;
    }
    out
}

/// 一排 tab 沿排列方向的尺寸：全部内容有多长，露出来的长度，以及第 `active` 个 tab 的开头和
/// 长度。分组时按 `rows` 算（横排还要 `labels`，见 [`layout_for_rows`]），竖排 None 时每个 tab
/// 一行；`active` 不在 `rows` 里时按第一行算。
fn track(
    chrome: &Chrome,
    rows: Option<&[Row]>,
    labels: &[f32],
    count: usize,
    active: usize,
) -> Track {
    let bar = tabs_bar(chrome);
    let active = active.min(count.saturating_sub(1));
    match chrome.placement {
        TabPlacement::Top => {
            let Some(rows) = rows else {
                let (_, avail, tab_w) = row(bar, chrome.reserve_x, count);
                return Track {
                    total: count as f32 * tab_w,
                    avail,
                    start: active as f32 * tab_w,
                    item: tab_w,
                };
            };
            let (_, avail, _) = row(bar, chrome.reserve_x, 0);
            let tab_w = group_tab_width(avail, rows, labels);
            let spans = row_spans(rows, labels, tab_w);
            let start = rows
                .iter()
                .zip(&spans)
                .find(|(r, _)| **r == Row::Tab(active))
                .map_or(0.0, |(_, &(x, _))| x);
            Track {
                total: spans.last().map_or(0.0, |&(x, w)| x + w),
                avail,
                start,
                item: tab_w,
            }
        }
        TabPlacement::Left | TabPlacement::Right => {
            let avail = bar.h - rows_top(bar.h, chrome.strip_height);
            let plain;
            let rows = match rows {
                Some(rows) => rows,
                None => {
                    plain = plain_rows(count);
                    &plain[..]
                }
            };
            let mut start = None;
            let mut total = 0.0;
            for &r in rows {
                if r == Row::Tab(active) {
                    start = Some(total);
                }
                total += r.height();
            }
            Track {
                total,
                avail,
                start: start.unwrap_or(0.0),
                item: ROW_HEIGHT,
            }
        }
    }
}

/// [`track`] 的结果。
struct Track {
    total: f32,
    avail: f32,
    start: f32,
    item: f32,
}

impl Track {
    /// 平移量的有效范围是 0 到这个值（全放得下时为 0）。
    fn max_scroll(&self) -> f32 {
        (self.total - self.avail).max(0.0)
    }
}

/// 平移量的有效范围是 0 到这个值（tab 全放得下时为 0）。
fn max_scroll(item: f32, avail: f32, count: usize) -> f32 {
    (count as f32 * item - avail).max(0.0)
}

/// 让 `active` 完整露出来的平移量：已经露出来时不动，否则挪最少的距离。切换、新开 tab 时用。
pub fn reveal(chrome: &Chrome, count: usize, active: usize, scroll: f32) -> f32 {
    reveal_rows(chrome, None, &[], count, active, scroll)
}

/// 同 [`reveal`]，分组时按 `rows` 排（[`layout_for_rows`]）。
pub fn reveal_rows(
    chrome: &Chrome,
    rows: Option<&[Row]>,
    labels: &[f32],
    count: usize,
    active: usize,
    scroll: f32,
) -> f32 {
    let t = track(chrome, rows, labels, count, active);
    // 露出来的那段放不下一个 tab 时，对齐它的开头。
    let lo = (t.start + t.item - t.avail).min(t.start);
    scroll.clamp(lo, t.start).clamp(0.0, t.max_scroll())
}

/// 滚轮在 tab 栏上滚了 `delta`（逻辑 pt，正数往后翻）之后的平移量。
pub fn scrolled(chrome: &Chrome, count: usize, scroll: f32, delta: f32) -> f32 {
    scrolled_rows(chrome, None, &[], count, scroll, delta)
}

/// 同 [`scrolled`]，分组时按 `rows` 排（[`layout_for_rows`]）。
pub fn scrolled_rows(
    chrome: &Chrome,
    rows: Option<&[Row]>,
    labels: &[f32],
    count: usize,
    scroll: f32,
    delta: f32,
) -> f32 {
    let t = track(chrome, rows, labels, count, 0);
    // 收起组以后能滚的长度变短，存着的平移量可能超过上限（画的时候夹住了）。先夹再加，
    // 往回滚的第一下就动。
    let max = t.max_scroll();
    (scroll.min(max) + delta).clamp(0.0, max)
}

/// 横排：tab 开始的 x、露出来的宽度、每个 tab 的宽度。
fn row(bar: Rect, start: f32, count: usize) -> (f32, f32, f32) {
    let start = bar.x + start.clamp(0.0, bar.w);
    let avail = (bar.x + bar.w - PLUS_WIDTH - start).max(0.0);
    let tab_w = if count == 0 {
        0.0
    } else {
        (avail / count as f32).clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH)
    };
    (start, avail, tab_w)
}

/// `bar` 是整条 tab 栏（逻辑 pt），`start` 是 tab 可以开始的 x（`Chrome::reserve_x`），
/// `scroll` 是整排向左平移的长度。平移出 `start` 左边的部分被裁掉，不会画到红绿灯下面。
pub fn layout(bar: Rect, start: f32, count: usize, scroll: f32) -> Layout {
    let height = bar.h;
    let (start, avail, tab_w) = row(bar, start, count);
    let total = count as f32 * tab_w;
    let offset = scroll.clamp(0.0, max_scroll(tab_w, avail, count));
    let tabs = (0..count)
        .map(|i| {
            tab_rects(Rect::new(
                start + i as f32 * tab_w - offset,
                bar.y,
                tab_w,
                height,
            ))
        })
        .collect();
    row_layout(bar, start, avail, total, tabs, Vec::new())
}

/// 横排分组时（tab 在上方，[`layout_for_rows`]）按 `rows` 从左往右排：每组前面是组标签，宽度是
/// `labels[g]`（[`label_width`]，没有时按最窄算），除了第一组，组标签前面空 [`GROUP_GAP`]。tab
/// 宽度是减掉组标签和组间距以后剩下的平分给 `rows` 里的 tab，夹在上下限之间（[`group_tab_width`]）。
/// 放不下时整排一起平移，组标签也跟着滚。`count` 个 tab 里不在 `rows` 里的（收起的组里藏起来的）
/// 给一个零大小的矩形：不画，也点不到。
pub fn layout_groups(
    bar: Rect,
    start: f32,
    rows: &[Row],
    labels: &[f32],
    count: usize,
    scroll: f32,
) -> Layout {
    let (start, avail, _) = row(bar, start, 0);
    let tab_w = group_tab_width(avail, rows, labels);
    let spans = row_spans(rows, labels, tab_w);
    let total = spans.last().map_or(0.0, |&(x, w)| x + w);
    let offset = scroll.clamp(0.0, (total - avail).max(0.0));
    let mut tabs = vec![tab_rects(Rect::new(start, bar.y, 0.0, 0.0)); count];
    let mut headers = Vec::new();
    for (&r, &(x, w)) in rows.iter().zip(&spans) {
        let rect = Rect::new(start + x - offset, bar.y, w, bar.h);
        match r {
            Row::Tab(i) if i < count => tabs[i] = tab_rects(rect),
            Row::Tab(_) => {}
            Row::Header(g) => {
                if headers.len() <= g {
                    headers.resize(g + 1, Rect::default());
                }
                headers[g] = rect;
            }
        }
    }
    row_layout(bar, start, avail, total, tabs, headers)
}

/// 横排分组时第 `g` 个组标签的宽度：`labels` 里没有时按最窄算。
fn label_at(labels: &[f32], g: usize) -> f32 {
    labels.get(g).copied().unwrap_or(LABEL_MIN)
}

/// 横排分组时每个 tab 的宽度：露出来的宽度 `avail` 减掉组标签和组间距，剩下的平分给 `rows` 里的
/// tab，夹在 [`MIN_TAB_WIDTH`] 和 [`MAX_TAB_WIDTH`] 之间。没有 tab 时为 0。
fn group_tab_width(avail: f32, rows: &[Row], labels: &[f32]) -> f32 {
    let spans = row_spans(rows, labels, 0.0);
    let fixed = spans.last().map_or(0.0, |&(x, w)| x + w);
    let tabs = rows.iter().filter(|r| matches!(r, Row::Tab(_))).count();
    if tabs == 0 {
        0.0
    } else {
        ((avail - fixed) / tabs as f32).clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH)
    }
}

/// 横排分组时 `rows` 每一项的开头（从第一项的左边算）和宽度，tab 宽 `tab_w`。
fn row_spans(rows: &[Row], labels: &[f32], tab_w: f32) -> Vec<(f32, f32)> {
    let mut x = 0.0;
    rows.iter()
        .enumerate()
        .map(|(k, &r)| {
            let w = match r {
                Row::Header(g) => {
                    if k > 0 {
                        x += GROUP_GAP;
                    }
                    label_at(labels, g)
                }
                Row::Tab(_) => tab_w,
            };
            let span = (x, w);
            x += w;
            span
        })
        .collect()
}

/// 横排的布局（[`layout`]、[`layout_groups`]）：tab 从 `start` 开始，露出来 `avail` 宽，内容一共
/// `total` 宽。
fn row_layout(
    bar: Rect,
    start: f32,
    avail: f32,
    total: f32,
    tabs: Vec<TabRects>,
    headers: Vec<Rect>,
) -> Layout {
    let height = bar.h;
    // 加号跟在最后一个 tab 后面，tab 太多时贴着右边。窗口窄到 `start` 右边放不下加号时
    // 宽度为 0：不画、点不到，也不伸出 tab 栏右边或者退到红绿灯下面。
    let plus_x = start + total.min(avail);
    let plus_w = if bar.x + bar.w - start >= PLUS_WIDTH {
        PLUS_WIDTH
    } else {
        0.0
    };
    let plus = Rect::new(plus_x, bar.y, plus_w, height);
    Layout {
        bar,
        area: Rect::new(start, bar.y, (plus.x - start).max(0.0), bar.h),
        vertical: false,
        tabs,
        plus,
        toggle: Rect::new(start, bar.y, 0.0, height),
        group: Rect::new(start, bar.y, 0.0, height),
        section: Rect::default(),
        collapsed: false,
        right: false,
        grip: Rect::default(),
        border: Rect::new(bar.x, bar.y + bar.h - 1.0, bar.w, 1.0),
        headers,
        inset: Inset::default(),
        corner: Rect::new(bar.x + bar.w, bar.y, 0.0, height),
        restart: Rect::new(bar.x + bar.w, bar.y, 0.0, height),
        share: Rect::new(bar.x + bar.w, bar.y, 0.0, height),
    }
}

/// 竖排：`bar` 是整条侧栏，顶部 `header` 高的一条右端放加号，`reserve` 是头部里给红绿灯让出的
/// 宽度（从侧栏左边算），`scroll` 是整列向上平移的长度。侧栏开关由 [`layout_for`] 按
/// `Chrome::sidebar` 加上。
pub fn layout_vertical(bar: Rect, header: f32, reserve: f32, count: usize, scroll: f32) -> Layout {
    layout_rows(bar, header, reserve, &plain_rows(count), count, scroll)
}

/// 同 [`layout_vertical`]，按 `rows` 从上往下排（分组时有组标题）。`count` 个 tab 里不在 `rows`
/// 里的（收起的组里藏起来的）给一个零大小的矩形：不画，也点不到。
pub fn layout_rows(
    bar: Rect,
    header: f32,
    reserve: f32,
    rows: &[Row],
    count: usize,
    scroll: f32,
) -> Layout {
    let header = header.clamp(0.0, bar.h);
    let top = rows_top(bar.h, header);
    let section = Rect::new(bar.x, bar.y + header, bar.w, top - header);
    let area = Rect::new(bar.x, bar.y + top, bar.w, bar.h - top);
    let total: f32 = rows.iter().map(|r| r.height()).sum();
    let offset = scroll.clamp(0.0, (total - area.h).max(0.0));
    let inset = Inset {
        title: SIDEBAR_TITLE,
        end: SIDEBAR_END,
        trail: SIDEBAR_TRAIL,
    };
    let mut tabs = vec![tab_rects(Rect::new(bar.x, area.y, 0.0, 0.0)); count];
    let mut headers = Vec::new();
    let mut y = area.y - offset;
    for &r in rows {
        let rect = Rect::new(bar.x, y, bar.w, r.height());
        match r {
            Row::Tab(i) if i < count => tabs[i] = indented(rect, inset),
            Row::Tab(_) => {}
            Row::Header(g) => {
                if headers.len() <= g {
                    headers.resize(g + 1, Rect::default());
                }
                headers[g] = rect;
            }
        }
        y += r.height();
    }
    // 加号在头部右端；放不下（侧栏窄到红绿灯右边没地方）时宽度为 0，不画、点不到。
    let span = (bar.x + reserve.clamp(0.0, bar.w), bar.x + bar.w);
    let b = header_buttons(span, bar.y, header, Anchor::End(BUTTON_INSET), false);
    // 分组按钮在节标题那一行的右端，和头部的加号对齐，贴着行底（这一行的内容比正中低，
    // SECTION_MID）。侧栏最窄时也放得下。
    let bh = BUTTON_H.min(section.h);
    let group = Rect::new(
        section.x + section.w - BUTTON_INSET - BUTTON_W,
        section.y + section.h - bh,
        if section.w >= BUTTON_W + 2.0 * BUTTON_INSET {
            BUTTON_W
        } else {
            0.0
        },
        bh,
    );
    Layout {
        bar,
        area,
        vertical: true,
        tabs,
        plus: b.plus,
        toggle: b.toggle,
        group,
        section,
        collapsed: false,
        right: false,
        grip: Rect::default(),
        border: Rect::new(bar.x + bar.w - 1.0, bar.y, 1.0, bar.h),
        headers,
        inset,
        corner: Rect::new(bar.x, bar.y + bar.h, 0.0, 0.0),
        restart: Rect::new(bar.x, bar.y + bar.h, 0.0, 0.0),
        share: Rect::new(bar.x, bar.y + bar.h, 0.0, 0.0),
    }
}

/// 侧栏里 tab 那一列从多高开始（相对侧栏顶边）：头部 `header` 再加节标题那一行，都夹在
/// 侧栏高度 `h` 以内。
fn rows_top(h: f32, header: f32) -> f32 {
    (header.max(0.0) + SECTION_HEIGHT).min(h.max(0.0))
}

/// 一个 tab 里各部分的位置：标题从左边内边距开始，一直到右边那一格左边。横排和竖排一样。
pub(crate) fn tab_rects(tab: Rect) -> TabRects {
    indented(tab, Inset::default())
}

/// 侧栏的一行比 tab 栏的 tab 多往里缩的长度。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Inset {
    /// 标题（[`SIDEBAR_TITLE`]）。
    pub title: f32,
    /// 右边那一格（[`SIDEBAR_END`]）。
    pub end: f32,
    /// 标题的右边比右边那一格多让出的长度（[`SIDEBAR_TRAIL`]）。
    pub trail: f32,
}

impl Inset {
    /// 拖动、滑动时在侧栏的样子和拖出去的图之间按比例过渡。
    pub(crate) fn scaled(self, k: f32) -> Self {
        Self {
            title: self.title * k,
            end: self.end * k,
            trail: self.trail * k,
        }
    }
}

/// 同 [`tab_rects`]，标题和右边那一格再往里缩 `inset`，标题变窄。
pub(crate) fn indented(tab: Rect, inset: Inset) -> TabRects {
    let mid = tab.y + tab.h / 2.0;
    let slot_x = tab.x + tab.w - PAD_X - inset.end - SLOT;
    let slot = Rect::new(slot_x, mid - SLOT / 2.0, SLOT, SLOT);
    let title_x = tab.x + PAD_X + inset.title;
    let title = Rect::new(
        title_x,
        tab.y,
        (slot.x - GAP - inset.trail - title_x).max(0.0),
        tab.h,
    );
    TabRects { tab, title, slot }
}

fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

/// 逻辑像素坐标落在 tab 栏的哪里。加号优先：tab 太多时它盖在最后几个 tab 上面；侧栏折叠后
/// 它和侧栏开关在网格上方那一条里，不在栏里。分隔条伸进网格留白的那一段也算（和开关、tab
/// 都不重叠）。栏里返回 None 的地方（空白、红绿灯让出的那一段、角落里按钮以外的地方）是拖动
/// 窗口的区域。
pub fn hit(layout: &Layout, x: f32, y: f32) -> Option<Hit> {
    if contains(layout.restart, x, y) {
        return Some(Hit::Corner(CornerItem::Restart));
    }
    if contains(layout.share, x, y) {
        return Some(Hit::Corner(CornerItem::Share));
    }
    if contains(layout.plus, x, y) {
        return Some(Hit::Plus);
    }
    if contains(layout.toggle, x, y) {
        return Some(Hit::SidebarToggle);
    }
    if contains(layout.group, x, y) {
        return Some(Hit::GroupMenu);
    }
    if contains(layout.grip, x, y) {
        return Some(Hit::Grip);
    }
    if !contains(layout.bar, x, y) {
        return None;
    }
    if !contains(layout.area, x, y) {
        return None;
    }
    if let Some(g) = layout.headers.iter().position(|&r| contains(r, x, y)) {
        return Some(Hit::Header(g));
    }
    let (i, rects) = layout
        .tabs
        .iter()
        .enumerate()
        .find(|(_, r)| contains(r.tab, x, y))?;
    Some(if contains(rects.slot, x, y) {
        Hit::Close(i)
    } else {
        Hit::Tab(i)
    })
}

/// 指针（逻辑像素）下面要显示的 tooltip：侧栏开关上是它会做什么（展开时 Hide，折叠时
/// Show）；tab 右边那一格上是 × 的 [`CLOSE_TAB_TOOLTIP`]（指针在 tab 上时那一格画的是 ×）；
/// tab 的其余部分是状态的说明，没有状态就没有。`tips[i]` 是第 i 个 tab 的说明
/// （[`TabStatus::tooltip_with_detail`]）。被加号盖住的部分不算。角落的按钮上是 `corner` 里的那
/// 一句：重启按钮按新版本说（`crate::update::UpdateInfo::tooltip`），共享图标按共享的状态说
/// （`crate::remote_share::share_tooltip`）。拖 tab、tab 在滑的时候调用方传 None。
pub fn tooltip_at<'a>(
    layout: &Layout,
    tips: &[Option<&'a str>],
    corner: CornerTips<'a>,
    pointer: Option<(f32, f32)>,
) -> Option<&'a str> {
    let (x, y) = pointer?;
    if contains(layout.restart, x, y) {
        return corner.restart;
    }
    if contains(layout.share, x, y) {
        return corner.share;
    }
    if contains(layout.toggle, x, y) {
        return Some(if layout.collapsed {
            SHOW_SIDEBAR_TOOLTIP
        } else {
            HIDE_SIDEBAR_TOOLTIP
        });
    }
    if contains(layout.group, x, y) {
        return Some(GROUP_TABS_TOOLTIP);
    }
    if !contains(layout.area, x, y) {
        return None;
    }
    let (rects, &tip) = layout
        .tabs
        .iter()
        .zip(tips)
        .find(|(rects, _)| contains(rects.tab, x, y))?;
    if contains(rects.slot, x, y) {
        Some(CLOSE_TAB_TOOLTIP)
    } else {
        tip
    }
}

/// 标题最多保留这么多个字符，再长 tab 和窗口标题都放不下。
pub const MAX_TITLE_CHARS: usize = 256;

/// 用 [`crate::sanitize::clean`] 去掉看不见的字符（它们能让标题倒着显示、伪装成别的内容），
/// 再去掉 agent 放在开头的状态字形，最多保留 [`MAX_TITLE_CHARS`] 个字符。
///
/// agent 把状态放进标题开头，tab 上已经有状态图标了，去掉它们：盲文 spinner（U+2800–U+28FF）、
/// 空闲时的 ✳；Claude Code 2.1.304 起工作时是 ◐/◑（每 960 ms 换一次，调查员静态读 2.1.308
/// 打包的 JS 得到，没有运行验证）。
pub fn display_title(raw: &str) -> String {
    let clean = crate::sanitize::clean(raw, usize::MAX);
    clean
        .trim_start_matches(|c: char| {
            ('\u{2800}'..='\u{28FF}').contains(&c)
                || matches!(c, '✳' | '◐' | '◑')
                || c.is_whitespace()
        })
        .trim_end()
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect()
}

/// 按模型重建 tab 栏的绘制命令。
/// 颜色来自当前主题的 `UiColors`（`renderer.theme().ui`）。
///
/// 右侧布局时网格上方那一条（`Chrome::title_strip`）什么都不画：不显示标题，不画底色和
/// 分隔线（`docs/research/right-sidebar-titlebar.md` 的 A2）。那里露出来的是这一帧的清屏色，
/// 也就是终端的默认背景色，和网格四周的留白是同一种颜色，所以换主题、OSC 11 改背景、
/// 反显时都跟着网格走，不会多出一条颜色略有差别的带子。它仍是拖动区（`chrome.rs`）。
///
/// 侧栏折叠时只画网格上方那一条里的开关和加号，那一条本身照样不画（A2）。
pub fn build(ui: &mut UiList, model: &TabBarModel, layout: &Layout, colors: &UiColors) {
    ui.clear();
    build_chrome(ui, model, layout, colors);
}

/// tab 栏、侧栏和它们的按钮。
fn build_chrome(ui: &mut UiList, model: &TabBarModel, layout: &Layout, colors: &UiColors) {
    let hint = model.collapsing_sidebar && layout.vertical && !layout.collapsed;
    let faded = hint.then(|| faded(colors, COLLAPSE_DIM));
    let base = colors;
    let colors = faded.as_ref().unwrap_or(base);
    if !layout.collapsed {
        build_bar(ui, model, layout, colors);
    }
    if layout.restart.w > 0.0 {
        let hovered = model.hovered == Some(Hit::Corner(CornerItem::Restart));
        header_button(ui, layout.restart, hovered, colors);
        let color = if hovered {
            colors.text
        } else {
            colors.text_dim
        };
        ui.icon(centered(layout.restart, ICON, ICON), Icon::Restart, color);
    }
    if layout.share.w > 0.0 {
        let hovered = model.hovered == Some(Hit::Corner(CornerItem::Share));
        header_button(ui, layout.share, hovered, colors);
        let color = match model.share.unwrap_or(ShareLook::Idle) {
            ShareLook::Idle if hovered => colors.text,
            ShareLook::Idle => colors.text_dim,
            ShareLook::Connected => colors.accent,
            ShareLook::Waiting => colors.status_blocked,
            ShareLook::Error => colors.status_error,
        };
        ui.icon(centered(layout.share, ICON, ICON), Icon::Phone, color);
    }
    if layout.vertical {
        let toggle_hovered = model.hovered == Some(Hit::SidebarToggle);
        if layout.toggle.w > 0.0 {
            header_button(ui, layout.toggle, toggle_hovered, colors);
            let color = if toggle_hovered {
                colors.text
            } else {
                colors.text_dim
            };
            sidebar_icon(ui, layout.toggle, layout.right, color, 1.0);
        }
        if layout.group.w > 0.0 {
            // 按下就弹菜单，菜单开着时指针还在按钮上，悬停的底色一直亮着。
            let hovered = model.hovered == Some(Hit::GroupMenu);
            header_button(ui, layout.group, hovered, colors);
            let color = if hovered { colors.text } else { faint(colors) };
            // 按钮贴着行底，图标和节标题的文字对齐，不在按钮正中。
            let cy = layout.section.y + SECTION_MID;
            group_icon(ui, layout.group.x + layout.group.w / 2.0, cy, color);
        }
        if layout.plus.w > 0.0 {
            let hovered = model.hovered == Some(Hit::Plus);
            header_button(ui, layout.plus, hovered, colors);
            let color = if hovered {
                colors.text
            } else {
                colors.text_dim
            };
            ui.icon(centered(layout.plus, ICON, ICON), Icon::Plus, color);
        }
        if hint {
            collapse_hint(ui, layout, base);
        }
        return;
    }
    if layout.plus.w == 0.0 {
        return;
    }
    let p = layout.plus;
    if model.hovered == Some(Hit::Plus) {
        let bg = Rect::new(
            p.x + 4.0,
            p.y + TAB_INSET_Y,
            PLUS_WIDTH - 8.0,
            p.h - 2.0 * TAB_INSET_Y,
        );
        ui.rect(
            bg,
            RectStyle {
                fill: Some(colors.tab_hover_bg),
                border: None,
                radius: 6.0,
            },
        );
    }
    let plus = Rect::new(
        p.x + (PLUS_WIDTH - ICON) / 2.0,
        p.y + (p.h - ICON) / 2.0,
        ICON,
        ICON,
    );
    ui.icon(plus, Icon::Plus, colors.text_dim);
}

fn centered(r: Rect, w: f32, h: f32) -> Rect {
    Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h)
}

/// 侧栏头部的按钮：悬停时有圆角底色。
fn header_button(ui: &mut UiList, r: Rect, hovered: bool, colors: &UiColors) {
    if hovered {
        ui.rect(
            r,
            RectStyle {
                fill: Some(colors.tab_hover_bg),
                border: None,
                radius: TAB_RADIUS,
            },
        );
    }
}

/// 分组按钮的图标，中心在 (`cx`, `cy`)：三根居中、一根比一根短的圆头细条（筛选的样子），和开关的图标一样不用
/// kelp-render 的图标。
fn group_icon(ui: &mut UiList, cx: f32, cy: f32, color: Rgba) {
    for (w, dy) in [(8.5, -3.5), (6.5, 0.0), (5.0, 3.5)] {
        let line = Rect::new(
            cx - w / 2.0,
            cy + dy - GROUP_ICON_STROKE / 2.0,
            w,
            GROUP_ICON_STROKE,
        );
        ui.rect(
            line,
            RectStyle {
                fill: Some(color),
                border: None,
                radius: GROUP_ICON_STROKE / 2.0,
            },
        );
    }
}

/// 侧栏开关的图标：圆角方框，靠侧栏那一边一道竖条，右侧布局镜像（和 SF Symbols 的
/// sidebar.left、sidebar.right 一样）。kelp-render 没有这个图标，用描边矩形和细矩形拼。
fn sidebar_icon(ui: &mut UiList, button: Rect, right: bool, color: Rgba, scale: f32) {
    let b = centered(button, SIDEBAR_ICON_W * scale, SIDEBAR_ICON_H * scale);
    let stroke = SIDEBAR_ICON_STROKE * scale;
    ui.rect(
        b,
        RectStyle {
            fill: None,
            border: Some(Border {
                width: stroke,
                color,
            }),
            radius: 2.5 * scale,
        },
    );
    let x = if right {
        b.x + b.w - SIDEBAR_ICON_BAR * scale - stroke
    } else {
        b.x + SIDEBAR_ICON_BAR * scale
    };
    ui.rect(
        Rect::new(x, b.y, stroke, b.h),
        RectStyle {
            fill: Some(color),
            ..Default::default()
        },
    );
}

/// 侧栏里的内容（tab、开关、加号、分隔线）画淡用的颜色：不透明度乘 `k`，底色不变。拖分隔条到了
/// 待收起时、被拖出 tab 栏的 tab（[`TabBarModel::faded`]）乘 [`COLLAPSE_DIM`]；组标题淡入淡出时
/// 乘 [`GroupHeader::fade`]。
fn faded(colors: &UiColors, k: f32) -> UiColors {
    let fade = |c: Rgba| Rgba {
        a: (f32::from(c.a) * k).round() as u8,
        ..c
    };
    // 逐个列出、不用 `..`：UiColors 加了字段这里就编译不过，提醒决定新颜色要不要变淡。
    let UiColors {
        tab_bar_bg,
        chrome_inactive_bg,
        tab_active_bg,
        tab_hover_bg,
        close_hover_bg,
        separator,
        text,
        text_dim,
        accent,
        status_blocked,
        status_done,
        status_error,
        overlay_bg,
        overlay_border,
        overlay_text,
        find_match,
        find_current,
    } = colors.clone();
    UiColors {
        // 底色不变。
        tab_bar_bg,
        chrome_inactive_bg,
        tab_active_bg: fade(tab_active_bg),
        tab_hover_bg: fade(tab_hover_bg),
        close_hover_bg: fade(close_hover_bg),
        separator: fade(separator),
        text: fade(text),
        text_dim: fade(text_dim),
        accent: fade(accent),
        status_blocked: fade(status_blocked),
        status_done: fade(status_done),
        status_error: fade(status_error),
        // 浮层不画在侧栏里。
        overlay_bg,
        overlay_border,
        overlay_text,
        // 查找高亮画在网格里。
        find_match,
        find_current,
    }
}

/// 待收起：侧栏的内容已经按 [`faded`] 变淡，中间再画一个放大的开关图标，告诉用户松手就
/// 收起。不加文字。
fn collapse_hint(ui: &mut UiList, layout: &Layout, colors: &UiColors) {
    sidebar_icon(
        ui,
        collapse_hint_rect(layout),
        layout.right,
        colors.text,
        COLLAPSE_HINT_SCALE,
    );
}

/// 待收起时提示图标画在哪：tab 列表那一块的正中。
fn collapse_hint_rect(layout: &Layout) -> Rect {
    centered(
        layout.area,
        SIDEBAR_ICON_W * COLLAPSE_HINT_SCALE,
        SIDEBAR_ICON_H * COLLAPSE_HINT_SCALE,
    )
}

/// 栏的底色、分隔线和 tab。
fn build_bar(ui: &mut UiList, model: &TabBarModel, layout: &Layout, colors: &UiColors) {
    ui.rect(
        layout.bar,
        RectStyle {
            fill: Some(colors.tab_bar_bg),
            ..Default::default()
        },
    );
    // 悬停在分隔条上、或者正在拖时，分隔线加深，告诉用户这里能拖。
    let border = if model.resizing_sidebar || model.hovered == Some(Hit::Grip) {
        colors.text_dim
    } else {
        colors.separator
    };
    // 侧栏的分隔线 1 pt 宽，和分屏的分隔线一样；tab 在上方时栏底是一条细线。
    if layout.vertical {
        ui.rect(
            layout.border,
            RectStyle {
                fill: Some(border),
                ..Default::default()
            },
        );
    } else {
        ui.hairline(layout.border, border);
    }
    draw_section(ui, layout, colors);

    ui.push_clip(layout.area);
    // 画在 tab 下面：被拖的 tab 盖住一部分，露出来的那部分告诉用户松手后落在哪。
    if let Some(slot) = model.drop_slot {
        dashed_outline(
            ui,
            tab_background(layout, slot),
            tab_radius(layout),
            colors.text_dim,
        );
    }
    let count = model.tabs.len().min(layout.tabs.len());
    // 收起的组里藏起来的 tab 是零大小的矩形（[`layout_rows`]），不画。
    let shown = |i: usize| layout.tabs[i].tab.w > 0.0 && layout.tabs[i].tab.h > 0.0;
    let order = (0..count)
        .filter(|&i| Some(i) != model.dragging && Some(i) != model.hidden && shown(i))
        .chain(model.dragging.filter(|&i| i < count))
        .filter(|&i| model.morph.as_ref().is_none_or(|m| m.index != i));
    let draw = if layout.vertical {
        draw_header
    } else {
        draw_label
    };
    for (g, (header, &rect)) in model.groups.iter().zip(&layout.headers).enumerate() {
        let lit = header.drop_target || model.hovered == Some(Hit::Header(g));
        if header.fade < 1.0 {
            draw(ui, layout, header, rect, lit, &faded(colors, header.fade));
        } else {
            draw(ui, layout, header, rect, lit, colors);
        }
    }
    let separated = separated(model, layout);
    let dim = faded(colors, COLLAPSE_DIM);
    let base = colors;
    for i in order {
        let colors = if model.faded == Some(i) { &dim } else { base };
        let active = i == model.active;
        let look = Look {
            active,
            hovered: matches!(model.hovered, Some(Hit::Tab(h) | Hit::Close(h)) if h == i),
            // 拖动、滑动时那一格照旧显示状态（kelp-10 定）。拖起来以后悬停已经清掉了，这里
            // 管的是滑动。
            close: !model.sliding
                && model.dragging.is_none()
                && matches!(model.hovered, Some(Hit::Tab(h) | Hit::Close(h)) if h == i),
            close_hovered: model.hovered == Some(Hit::Close(i)),
            title: model.renaming != Some(i),
            separator: separated(i),
            bare: false,
        };
        draw_tab(ui, layout, &model.tabs[i], &layout.tabs[i], look, colors);
    }
    // 跟着指针的那个最后画，盖在让位的 tab 上面。
    if let Some((item, rect)) = &model.floating {
        let look = Look {
            active: true,
            title: true,
            ..Look::default()
        };
        draw_tab(
            ui,
            layout,
            item,
            &indented(*rect, layout.inset),
            look,
            colors,
        );
    }
    ui.pop_clip();
    // 变着形的 tab 会长出 tab 栏，不裁在露出区里。
    if let Some(m) = model.morph.as_ref().filter(|m| m.index < count) {
        let i = m.index;
        let (item, rects) = (&model.tabs[i], &layout.tabs[i]);
        draw_morph(ui, layout, item, rects, m, i == model.active, colors);
    }
}

/// 变着形的 tab：在 tab 栏里（`t` 为 0）和平时画的 tab 一样；`t` 越大，底色越接近铺满整个矩形，
/// 阴影越深，到 1 时就是拖动图像那一块。被拖的 tab 按下时就切成了活动 tab，松手退回去时也还是，
/// 底色用活动 tab 的颜色。怎么画由 [`morph_style`] 算。
fn draw_morph(
    ui: &mut UiList,
    layout: &Layout,
    item: &TabItem,
    rects: &TabRects,
    m: &Morph,
    active: bool,
    colors: &UiColors,
) {
    let style = morph_style(layout, rects, m.t, m.image.is_some(), m.backdrop, colors);
    if let Some(shadow) = style.shadow {
        ui.shadow(style.bg, style.radius, shadow);
    }
    ui.rect(
        style.bg,
        RectStyle {
            fill: Some(style.fill),
            border: None,
            radius: style.radius,
        },
    );
    if let Some(image) = &m.image
        && style.image > 0.0
    {
        ui.image(style.bg, image, style.radius, style.image);
    }
    if style.title > 0.0 {
        let look = Look {
            active,
            title: true,
            bare: true,
            ..Look::default()
        };
        draw_tab(ui, layout, item, rects, look, &faded(colors, style.title));
    }
}

/// 变着形的 tab 这一帧怎么画（[`draw_morph`]）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct MorphStyle {
    /// 底色（也是缩略图）的矩形：从 tab 的底色边距长到铺满。
    bg: Rect,
    fill: Rgba,
    radius: f32,
    /// `t` 为 0 时没有。
    shadow: Option<Shadow>,
    /// 缩略图、标题的不透明度，0 时不画。
    image: f32,
    title: f32,
}

/// - 有缩略图：底色混到终端的背景色，圆角变到 [`MORPH_IMAGE_RADIUS`]，缩略图按 `t` 淡入，标题在
///   前一半里淡出；
/// - 没有：变成标题图，圆角和底色不变，标题一直在。
fn morph_style(
    layout: &Layout,
    rects: &TabRects,
    t: f32,
    image: bool,
    backdrop: Rgba,
    colors: &UiColors,
) -> MorphStyle {
    let t = t.clamp(0.0, 1.0);
    let r = rects.tab;
    let inset = tab_background(layout, r);
    let lerp = |a: f32, b: f32| a + (b - a) * t;
    let radius = tab_radius(layout);
    let bg = Rect::new(
        lerp(inset.x, r.x),
        lerp(inset.y, r.y),
        lerp(inset.w, r.w),
        lerp(inset.h, r.h),
    );
    let shadow = (t > 0.0).then(|| Shadow {
        color: Rgba {
            a: (f32::from(MORPH_SHADOW.color.a) * t).round() as u8,
            ..MORPH_SHADOW.color
        },
        ..MORPH_SHADOW
    });
    if image {
        MorphStyle {
            bg,
            fill: mix(colors.tab_active_bg, backdrop, t),
            radius: lerp(radius, MORPH_IMAGE_RADIUS),
            shadow,
            image: t,
            title: (1.0 - 2.0 * t).clamp(0.0, 1.0),
        }
    } else {
        MorphStyle {
            bg,
            fill: colors.tab_active_bg,
            radius,
            shadow,
            image: 0.0,
            title: 1.0,
        }
    }
}

/// `a` 按 `t` 混到 `b`（每个通道直接插值）。
fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let c = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Rgba {
        r: c(a.r, b.r),
        g: c(a.g, b.g),
        b: c(a.b, b.b),
        a: c(a.a, b.a),
    }
}

/// 第 `i` 个 tab 右边画不画分隔线：横排时相邻两个都不是活动 tab，中间画一条竖线隔开。竖排靠
/// 行距就分得开；拖动时 tab 不在原来的位置上，不画。边界在整排 tab 的左边上或者更左（左边那个
/// tab 整个滚出去了）时也不画：线取整后会落在露出区的第一列，左边什么也没有。
fn separated<'a>(model: &'a TabBarModel, layout: &'a Layout) -> impl Fn(usize) -> bool + 'a {
    let next = next_on_screen(layout, model.tabs.len(), model.hidden);
    move |i| {
        let Some(t) = layout.tabs.get(i).map(|r| r.tab) else {
            return false;
        };
        !layout.vertical
            && model.dragging.is_none()
            && i != model.active
            && t.x + t.w > layout.area.x
            && next(i).is_some_and(|n| n != model.active)
    }
}

/// 横排时画在第 `i` 个 tab 右边、紧挨着它的 tab。不分组时就是后面第一个画出来的 tab；分组时 tab
/// 按组排，和列表的顺序不同，按画出来的位置找，中间隔着组标签的不算。拖出窗口、原位收起的 tab
/// （`hidden`，收起的动画里宽度还没到 0）和零大小的 tab 不画，不算。
fn next_on_screen(
    layout: &Layout,
    count: usize,
    hidden: Option<usize>,
) -> impl Fn(usize) -> Option<usize> + '_ {
    let count = count.min(layout.tabs.len());
    let shown = move |j: usize| {
        let r = layout.tabs[j].tab;
        Some(j) != hidden && r.w > 0.0 && r.h > 0.0
    };
    move |i| {
        if layout.headers.is_empty() {
            return (i + 1..count).find(|&j| shown(j));
        }
        let t = layout.tabs.get(i)?.tab;
        let right = t.x + t.w;
        let label_between = |x: f32| layout.headers.iter().any(|h| h.x >= right - 0.5 && h.x < x);
        layout.tabs[..count]
            .iter()
            .enumerate()
            .filter(|&(j, r)| j != i && shown(j) && r.tab.x >= right - 0.5)
            .min_by(|a, b| a.1.tab.x.total_cmp(&b.1.tab.x))
            .filter(|(_, r)| !label_between(r.tab.x))
            .map(|(j, _)| j)
    }
}

/// 一个 tab 怎么画（[`draw_tab`]）。
#[derive(Clone, Copy, Debug, Default)]
struct Look {
    active: bool,
    hovered: bool,
    /// 右边那一格画 ×，不画状态图标。
    close: bool,
    close_hovered: bool,
    /// 画标题：就地改名时标题由输入框显示，不画。
    title: bool,
    /// 右边画一条竖线和下一个 tab 隔开。
    separator: bool,
    /// 不画底色（底色另外画过了，[`draw_morph`]）。
    bare: bool,
}

/// 画一个 tab：底色、标题，右边那一格画状态图标或者 ×。
fn draw_tab(
    ui: &mut UiList,
    layout: &Layout,
    item: &TabItem,
    rects: &TabRects,
    look: Look,
    colors: &UiColors,
) {
    let t = rects.tab;
    let bg = tab_background(layout, t);
    // 滑动中（[`crate::tab_slide`]）tab 可能比平时窄，里面的东西不画出格子。
    ui.push_clip(t);
    if (look.active || look.hovered) && !look.bare {
        let fill = if look.active {
            colors.tab_active_bg
        } else {
            colors.tab_hover_bg
        };
        ui.rect(
            bg,
            RectStyle {
                fill: Some(fill),
                border: None,
                radius: tab_radius(layout),
            },
        );
    }

    let title_rect = rects.title;

    let style = TextStyle {
        font: UiFont::System,
        size_pt: TITLE_PT,
        weight: if look.active {
            Weight::Medium
        } else {
            Weight::Regular
        },
        color: if look.active && !item.exited {
            colors.text
        } else {
            colors.text_dim
        },
    };
    let baseline = baseline(t);
    let title = if item.exited {
        "Process Exited"
    } else {
        &item.title
    };
    let text = TextLayout {
        max_width: Some(title_rect.w),
        overflow: Overflow::Ellipsis,
    };
    // 截断量得不准时也不会画到右边那一格和相邻的 tab 上。
    if look.title {
        ui.push_clip(title_rect);
        ui.text([title_rect.x, baseline], title, &style, text);
        ui.pop_clip();
    }

    if look.close {
        if look.close_hovered {
            ui.rect(
                rects.slot,
                RectStyle {
                    fill: Some(colors.close_hover_bg),
                    border: None,
                    radius: 4.0,
                },
            );
        }
        let inner = Rect::new(
            rects.slot.x + 4.0,
            rects.slot.y + 4.0,
            SLOT - 8.0,
            SLOT - 8.0,
        );
        ui.icon(inner, Icon::Close, colors.text_dim);
    } else if let Some(status) = item.status {
        draw_status(ui, rects.status_icon(), status, colors);
    }
    ui.pop_clip();
    // 分隔线压在 t 的右边界上，在 t 自己的 clip 外面画：两边的底色各缩进 2 pt，边界是两块底色
    // 之间空隙的正中。外层整排 tab 的 clip（layout.area）还在，红绿灯和加号那里不出线。
    if look.separator {
        ui.hairline(
            Rect::new(t.x + t.w, t.y + 10.0, 1.0, t.h - 20.0),
            colors.separator,
        );
    }
}

/// 状态图标：tab 右边那一格，收起的组标题也用。
fn draw_status(ui: &mut UiList, icon: Rect, status: TabStatus, colors: &UiColors) {
    let dot = centered(icon, DOT, DOT);
    let spinner = centered(icon, SPINNER, SPINNER);
    match status {
        TabStatus::Working => ui.animated().icon(spinner, Icon::Spinner, colors.text_dim),
        TabStatus::Blocked(_) => ui.icon(icon, Icon::Hand, colors.status_blocked),
        TabStatus::Done => ui.icon(dot, Icon::Dot, colors.status_done),
        TabStatus::DoneSeen => {}
        TabStatus::Error => ui.icon(icon, Icon::Warning, colors.status_error),
        // 比转圈、淡勾醒目，又没有 Blocked 急：不带颜色、但不淡（term-notify.md §11.6）。
        TabStatus::Bell => ui.icon(icon, Icon::Speaker, colors.text),
    }
}

/// 侧栏节标题那一行的文字（分组按钮由 [`build_chrome`] 画）：和组标题同一种字，左边对齐组
/// 标题的折叠箭头，放不下时用省略号截断，不压到分组按钮。
fn draw_section(ui: &mut UiList, layout: &Layout, colors: &UiColors) {
    let r = layout.section;
    if r.w <= 0.0 || r.h <= 0.0 {
        return;
    }
    let x = tab_rects(r).title.x;
    let end = if layout.group.w > 0.0 {
        layout.group.x - GAP
    } else {
        r.x + r.w - PAD_X
    };
    let title = Rect::new(x, r.y, (end - x).max(0.0), r.h);
    ui.push_clip(title);
    let style = TextStyle {
        size_pt: SECTION_PT,
        ..header_style(Weight::Semibold, colors.text_dim)
    };
    ui.text(
        [title.x, r.y + SECTION_MID + SECTION_PT * 0.36],
        SECTION_TITLE,
        &style,
        TextLayout {
            max_width: Some(title.w),
            overflow: Overflow::Ellipsis,
        },
    );
    ui.pop_clip();
}

/// 画一个组标题（`docs/design/sidebar-groups.md` §7）：左边是折叠箭头（展开朝下、收起朝右），
/// 文件夹组接着画一个文件夹，Needs Attention 画一只举起的手，然后是标题。箭头和图标比标题淡一档
/// （[`faint`]），标题和没选中的 tab 一样，都是常规字重：组标题只是分隔，不和 tab 抢。收起时右边
/// 那一格画组里最急的状态，和 tab 的状态图标在同一列。悬停时有底色，告诉用户能点；拖着 tab 落在
/// 收起的组上时也有。
fn draw_header(
    ui: &mut UiList,
    layout: &Layout,
    header: &GroupHeader,
    r: Rect,
    lit: bool,
    colors: &UiColors,
) {
    ui.push_clip(r);
    if lit {
        ui.rect(
            tab_background(layout, r),
            RectStyle {
                fill: Some(colors.tab_hover_bg),
                border: None,
                radius: ROW_RADIUS,
            },
        );
    }
    let mid = r.y + HEADER_MID;
    let icon_at =
        |cx: f32, size: f32| Rect::new(r.x + cx - size / 2.0, mid - size / 2.0, size, size);
    let chevron = if header.collapsed {
        Icon::ChevronRight
    } else {
        Icon::Chevron
    };
    let faint = faint(colors);
    ui.icon(icon_at(HEADER_CHEVRON_X, CHEVRON), chevron, faint);
    let icon = if header.attention {
        Some(Icon::Hand)
    } else {
        header.folder.then_some(Icon::Folder)
    };
    let x = match icon {
        Some(icon) => {
            ui.icon(icon_at(HEADER_ICON_X, ICON), icon, faint);
            r.x + HEADER_TEXT_X
        }
        None => r.x + HEADER_ICON_X - ICON / 2.0,
    };
    // 状态和 tab 的状态图标同一列（[`indented`]）。
    let rects = indented(r, layout.inset);
    if let Some(status) = header.status {
        let slot = rects.slot;
        draw_status(
            ui,
            Rect::new(slot.x + (SLOT - ICON) / 2.0, mid - ICON / 2.0, ICON, ICON),
            status,
            colors,
        );
    }

    let title = Rect::new(x, r.y, (rects.slot.x - GAP - x).max(0.0), r.h);
    ui.push_clip(title);
    // 小写字母的中线比图标中心低一点。
    ui.text(
        [title.x, mid + HEADER_PT * 0.41],
        &header.title,
        &header_style(Weight::Regular, colors.text_dim),
        TextLayout {
            max_width: Some(title.w),
            overflow: Overflow::Ellipsis,
        },
    );
    ui.pop_clip();
    ui.pop_clip();
}

/// 比 `text_dim` 再淡一档的颜色：文字色占四成。组标题的箭头和图标用它。
fn faint(colors: &UiColors) -> Rgba {
    mix(colors.text, colors.tab_bar_bg, 0.6)
}

/// 组标题和组标签的字。
fn header_style(weight: Weight, color: Rgba) -> TextStyle {
    TextStyle {
        font: UiFont::System,
        size_pt: HEADER_PT,
        weight,
        color,
    }
}

/// tab 在上方时组标签（[`draw_label`]）的宽度：按内容算，夹在 [`LABEL_MIN`] 和 [`LABEL_MAX`]
/// 之间。用 `ui` 的测量器量字，和画的时候同一套排版。
pub fn label_width(ui: &UiList, header: &GroupHeader) -> f32 {
    let whole = TextLayout {
        max_width: None,
        overflow: Overflow::Clip,
    };
    label_width_with(header, |text, weight| {
        ui.measure(text, &header_style(weight, Rgba::default()), whole)
            .width
    })
}

/// 同 [`label_width`]，`measure(text, weight)` 给出文字一行排开的宽度。
fn label_width_with(header: &GroupHeader, measure: impl Fn(&str, Weight) -> f32) -> f32 {
    let icons = [header.folder, header.attention]
        .iter()
        .filter(|&&shown| shown)
        .count() as f32;
    let mut w =
        2.0 * PAD_X + icons * (ICON + HEADER_GAP) + measure(&header.title, Weight::Semibold);
    if header.collapsed {
        w += GAP + measure(&header.count.to_string(), Weight::Regular) + COUNT_INSET;
        if header.status.is_some() {
            w += GAP + ICON;
        }
    }
    w.clamp(LABEL_MIN, LABEL_MAX)
}

/// 组标签上决定宽度的东西（[`label_width_with`] 读的每一项）。字重、字号、最大宽度都是常量，
/// 量的时候不截断，所以不在里面；字体和 scale 变了由 [`LabelWidths::clear`] 作废。
#[derive(Clone, Debug, PartialEq)]
struct LabelKey {
    title: String,
    count: usize,
    collapsed: bool,
    attention: bool,
    folder: bool,
    status: bool,
}

impl LabelKey {
    fn of(header: &GroupHeader) -> Self {
        Self {
            title: header.title.clone(),
            count: header.count,
            collapsed: header.collapsed,
            attention: header.attention,
            folder: header.folder,
            status: header.status.is_some(),
        }
    }
}

/// 上一次量过的组标签宽度。量字是 tab 在上方分组时每帧最大的一笔开销（§15），内容没变的标签
/// 不再量。
#[derive(Debug, Default)]
pub struct LabelWidths(Vec<(LabelKey, f32)>);

impl LabelWidths {
    /// 各组标签的宽度，按 `headers` 的顺序。内容和上一次某个标签一样的直接用上次的宽度，别的用
    /// `measure` 量（[`label_width`]）。这次的结果留到下一次。
    pub fn widths(
        &mut self,
        headers: &[GroupHeader],
        mut measure: impl FnMut(&GroupHeader) -> f32,
    ) -> Vec<f32> {
        let mut next = Vec::with_capacity(headers.len());
        let widths = headers
            .iter()
            .map(|h| {
                let key = LabelKey::of(h);
                let w = match self.0.iter().find(|(k, _)| *k == key) {
                    Some(&(_, w)) => w,
                    None => measure(h),
                };
                next.push((key, w));
                w
            })
            .collect();
        self.0 = next;
        widths
    }

    /// 字体、字号或 scale 变了：之前量的都不算数。
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// tab 在上方时的组标签：左右各留 [`PAD_X`]，依次是文件夹或举起的手、组名；收起时靠右再画个数和
/// 组里最急的状态。组名放不下时用省略号截断，图标和个数照画。悬停时、拖着 tab 落在收起的组上时
/// 有底色。
fn draw_label(
    ui: &mut UiList,
    layout: &Layout,
    header: &GroupHeader,
    r: Rect,
    lit: bool,
    colors: &UiColors,
) {
    ui.push_clip(r);
    if lit {
        ui.rect(
            tab_background(layout, r),
            RectStyle {
                fill: Some(colors.tab_hover_bg),
                border: None,
                radius: TAB_RADIUS,
            },
        );
    }
    let icon_at = |x: f32| Rect::new(x, r.y + (r.h - ICON) / 2.0, ICON, ICON);
    let mut x = r.x + PAD_X;
    if header.folder {
        ui.icon(icon_at(x), Icon::Folder, colors.text_dim);
        x += ICON + HEADER_GAP;
    }
    if header.attention {
        ui.icon(icon_at(x), Icon::Hand, colors.text_dim);
        x += ICON + HEADER_GAP;
    }
    let baseline = text_baseline(r, HEADER_PT);
    let whole = TextLayout {
        max_width: None,
        overflow: Overflow::Clip,
    };
    let mut end = r.x + r.w - PAD_X;
    if header.collapsed {
        if let Some(status) = header.status {
            draw_status(ui, icon_at(end - ICON), status, colors);
            end -= ICON + GAP;
        }
        let count = header.count.to_string();
        let style = header_style(Weight::Regular, colors.text_dim);
        end -= COUNT_INSET + ui.measure(&count, &style, whole).width;
        ui.text([end, baseline], &count, &style, whole);
        end -= GAP;
    }
    let title = Rect::new(x, r.y, (end - x).max(0.0), r.h);
    ui.push_clip(title);
    ui.text(
        [title.x, baseline],
        &header.title,
        &header_style(Weight::Semibold, colors.text_dim),
        TextLayout {
            max_width: Some(title.w),
            overflow: Overflow::Ellipsis,
        },
    );
    ui.pop_clip();
    ui.pop_clip();
}

/// tab 的底色（活动、悬停）占的矩形，比 tab 的格子小一圈。
fn tab_background(layout: &Layout, t: Rect) -> Rect {
    if layout.vertical {
        Rect::new(
            t.x + SIDE_INSET,
            t.y + ROW_INSET_Y,
            t.w - 2.0 * SIDE_INSET,
            t.h - 2.0 * ROW_INSET_Y,
        )
    } else {
        Rect::new(
            t.x + 2.0,
            t.y + TAB_INSET_Y,
            t.w - 4.0,
            t.h - 2.0 * TAB_INSET_Y,
        )
    }
}

/// tab 底色（[`tab_background`]）的圆角。
fn tab_radius(layout: &Layout) -> f32 {
    if layout.vertical {
        ROW_RADIUS
    } else {
        TAB_RADIUS
    }
}

/// 圆角虚线框。kelp-render 没有虚线图元，用现有的拼：直边是一段段短矩形，四个角各画一次
/// 圆角描边，裁到靠角的一小块，只留中间一段弧当作一段虚线。
fn dashed_outline(ui: &mut UiList, r: Rect, radius: f32, color: Rgba) {
    let radius = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
    // 角上留的弧，两端离直边起点各 (1 - CORNER) × radius。
    const CORNER: f32 = 0.7;
    let k = CORNER * radius;
    let ring = RectStyle {
        fill: None,
        border: Some(Border {
            width: SLOT_LINE,
            color,
        }),
        radius,
    };
    for (cx, cy) in [
        (r.x, r.y),
        (r.x + r.w - k, r.y),
        (r.x, r.y + r.h - k),
        (r.x + r.w - k, r.y + r.h - k),
    ] {
        ui.push_clip(Rect::new(cx, cy, k, k));
        ui.rect(r, ring);
        ui.pop_clip();
    }
    // 直边两端的空隙要算上弧和直边之间已经空出来的那一段，这样每个间隔看起来一样长。
    let end_gap = (SLOT_GAP - (radius - k)).max(0.0);
    let fill = RectStyle {
        fill: Some(color),
        ..Default::default()
    };
    for (start, len) in dashes(r.w - 2.0 * radius - 2.0 * end_gap) {
        let x = r.x + radius + end_gap + start;
        ui.rect(Rect::new(x, r.y, len, SLOT_LINE), fill);
        ui.rect(Rect::new(x, r.y + r.h - SLOT_LINE, len, SLOT_LINE), fill);
    }
    for (start, len) in dashes(r.h - 2.0 * radius - 2.0 * end_gap) {
        let y = r.y + radius + end_gap + start;
        ui.rect(Rect::new(r.x, y, SLOT_LINE, len), fill);
        ui.rect(Rect::new(r.x + r.w - SLOT_LINE, y, SLOT_LINE, len), fill);
    }
}

/// 在长度 `len` 里排虚线：两端都是线段，间隔固定为 [`SLOT_GAP`]，线段长度在
/// [`SLOT_DASH`] 附近微调，正好铺满。返回每段的（起点，长度）。
fn dashes(len: f32) -> Vec<(f32, f32)> {
    if len.is_nan() || len <= 0.0 {
        return Vec::new();
    }
    let n = ((len + SLOT_GAP) / (SLOT_DASH + SLOT_GAP)).round().max(1.0);
    let dash = (len - (n - 1.0) * SLOT_GAP) / n;
    (0..n as usize)
        .map(|i| (i as f32 * (dash + SLOT_GAP), dash))
        .collect()
}

/// 文字基线大致在垂直居中偏下，不依赖 measure_text 的 ascent。
fn baseline(r: Rect) -> f32 {
    text_baseline(r, TITLE_PT)
}

/// 同 [`baseline`]，字号是 `pt`。
fn text_baseline(r: Rect, pt: f32) -> f32 {
    r.y + r.h / 2.0 + pt * 0.36
}

#[cfg(test)]
mod tests {
    use kelp_render::ui::Rgba;

    use crate::chrome::CornerItems;

    use super::*;

    /// macOS 27 的透明标题栏高 32 pt（设计文档 §2.2）。
    const H: f32 = 32.0;
    /// 侧栏里第一行 tab 的顶边：头部再加节标题那一行。
    const TOP: f32 = H + SECTION_HEIGHT;

    /// 没有红绿灯让位的横排 tab 栏，平移到露出 `active`。
    /// `tab` 右边界上那条分隔线所在的一列物理像素，从线的上端到下端（`px` 是 read_offscreen 给的
    /// RGBA8，一行 `pw` 个像素）。列和行都和 hairline 一样按 round 取整。
    fn separator_pixels(px: &[u8], pw: u32, scale: f32, tab: Rect) -> Vec<Rgba> {
        let x = ((tab.x + tab.w) * scale).round() as u32;
        let y0 = ((tab.y + 10.0) * scale).round() as u32;
        let y1 = ((tab.y + tab.h - 10.0) * scale).round() as u32;
        (y0..y1)
            .map(|y| {
                let i = ((y * pw + x) * 4) as usize;
                Rgba::rgb(px[i], px[i + 1], px[i + 2])
            })
            .collect()
    }

    fn layout(count: usize, width: f32, active: usize) -> Layout {
        let bar = Rect::new(0.0, 0.0, width, H);
        super::layout(
            bar,
            0.0,
            count,
            reveal(&top_chrome(bar, 0.0), count, active, 0.0),
        )
    }

    fn top_chrome(bar: Rect, reserve_x: f32) -> Chrome {
        Chrome {
            placement: TabPlacement::Top,
            tab_strip: bar,
            strip_height: bar.h,
            reserve_x,
            title_strip: None,
            grid: Rect::new(0.0, bar.h, bar.w, 400.0),
            drag: vec![bar],
            sidebar: None,
            corner: Rect::new(bar.x + bar.w, bar.y, 0.0, bar.h),
            corner_items: CornerItems::NONE,
        }
    }

    /// 侧栏（头部高 `H`），平移到露出 `active`。
    fn vertical(bar: Rect, reserve: f32, count: usize, active: usize) -> Layout {
        let chrome = Chrome {
            placement: TabPlacement::Left,
            tab_strip: bar,
            strip_height: H,
            reserve_x: reserve,
            title_strip: None,
            grid: Rect::new(bar.x + bar.w, 0.0, 400.0, bar.h),
            drag: vec![],
            sidebar: None,
            corner: Rect::new(bar.x, bar.y + bar.h, 0.0, 0.0),
            corner_items: CornerItems::NONE,
        };
        layout_vertical(bar, H, reserve, count, reveal(&chrome, count, active, 0.0))
    }

    #[test]
    fn a_split_tab_shows_its_most_urgent_status() {
        use TabStatus::*;
        let blocked = Blocked(None);
        assert_eq!(TabStatus::summary([None, None]), None);
        assert_eq!(TabStatus::summary([Some(Working), None]), Some(Working));
        assert_eq!(TabStatus::summary([Some(Working), Some(Done)]), Some(Done));
        assert_eq!(TabStatus::summary([Some(Error), Some(Done)]), Some(Done));
        assert_eq!(
            TabStatus::summary([Some(Working), Some(Error)]),
            Some(Error)
        );
        assert_eq!(
            TabStatus::summary([Some(Done), Some(blocked), Some(Error)]),
            Some(blocked)
        );
        // 看过的 Done 最不要紧：别的 pane 开始干活了，显示 Working。
        assert_eq!(
            TabStatus::summary([Some(DoneSeen), Some(Working)]),
            Some(Working)
        );
        assert_eq!(TabStatus::summary([Some(DoneSeen), None]), Some(DoneSeen));
    }

    /// tooltip 是说明，用 sentence-style（AGENTS.md）：只有第一个词首字母大写，短语不加句号，
    /// 不用感叹号。bypass 时另起一行。
    #[test]
    fn status_tooltips_are_sentence_style() {
        use BlockedReason::*;
        use TabStatus::*;
        let all = [
            (Working, "Working"),
            (Blocked(Some(Permission)), "Waiting for permission"),
            (Blocked(Some(Question)), "Waiting for input"),
            (Blocked(Some(Auth)), "Waiting for sign-in"),
            (Blocked(None), "Waiting for you"),
            (Done, "Done"),
            (DoneSeen, "Done"),
            (Error, "Error"),
        ];
        for (status, text) in all {
            assert_eq!(status.tooltip(false), text);
            assert_eq!(
                status.tooltip(true),
                format!("{text}\nPermissions bypassed")
            );
            for line in status.tooltip(true).lines() {
                let mut words = line.split(' ');
                let first = words.next().unwrap();
                assert!(first.starts_with(char::is_uppercase), "{line:?}");
                assert!(
                    words.all(|w| !w.starts_with(char::is_uppercase)),
                    "{line:?}"
                );
                assert!(!line.ends_with(['.', '!']), "{line:?}");
            }
        }
    }

    /// 没有状态就没有 tooltip，bypass 也不说；进程退出后不说 bypass。
    #[test]
    fn a_tab_tooltip_needs_a_status() {
        let item = |status, exited| TabItem {
            title: "claude".into(),
            status,
            exited,
            bypass: true,
        };
        assert_eq!(item(None, false).tooltip(Some("why")), None);
        assert_eq!(
            item(Some(TabStatus::Working), false)
                .tooltip(None)
                .as_deref(),
            Some("Working\nPermissions bypassed")
        );
        assert_eq!(
            item(Some(TabStatus::Done), true).tooltip(None).as_deref(),
            Some("Done")
        );
        assert_eq!(
            item(Some(TabStatus::Done), true)
                .tooltip(Some("All tests pass"))
                .as_deref(),
            Some("Done\nAll tests pass")
        );
    }

    /// agent 的说明另起一行，接在状态那一行后面、bypass 那一行前面，原文照写。Working 时不写。
    #[test]
    fn the_detail_follows_the_status_line() {
        use TabStatus::*;
        let why = Some("API request failed: connection refused");
        for status in [Blocked(None), Done, DoneSeen, Error] {
            let line = status.tooltip(false);
            assert_eq!(
                status.tooltip_with_detail(false, why),
                format!("{line}\nAPI request failed: connection refused")
            );
            assert_eq!(
                status.tooltip_with_detail(true, why),
                format!("{line}\nAPI request failed: connection refused\nPermissions bypassed")
            );
            assert_eq!(status.tooltip_with_detail(true, None), status.tooltip(true));
        }
        assert_eq!(Working.tooltip_with_detail(false, why), "Working");
        assert_eq!(
            Working.tooltip_with_detail(true, why),
            "Working\nPermissions bypassed"
        );
    }

    #[test]
    fn tabs_share_width_within_bounds() {
        let l = layout(3, 900.0, 0);
        let widths: Vec<f32> = l.tabs.iter().map(|t| t.tab.w).collect();
        assert!(widths.iter().all(|w| *w == MAX_TAB_WIDTH), "{widths:?}");
        assert_eq!(l.plus.x, 3.0 * MAX_TAB_WIDTH);

        let l = layout(5, 600.0, 0);
        let w = l.tabs[0].tab.w;
        assert!((w - (600.0 - PLUS_WIDTH) / 5.0).abs() < 0.01);
        assert_eq!(l.tabs[4].tab.x + w, l.plus.x);
    }

    #[test]
    fn plus_stays_inside_a_narrow_bar() {
        let reserve = 77.0;
        for width in [
            0.0,
            50.0,
            reserve,
            reserve + PLUS_WIDTH - 1.0,
            reserve + PLUS_WIDTH,
        ] {
            for count in [0, 1, 3] {
                let bar = Rect::new(0.0, 0.0, width, H);
                let l = super::layout(bar, reserve, count, 0.0);
                let p = l.plus;
                assert!(p.x + p.w <= width + 0.01, "{width} {count}: {p:?}");
                assert!(p.w == 0.0 || p.x >= reserve, "{width} {count}: {p:?}");
                if p.w == 0.0 {
                    assert_ne!(hit(&l, p.x, H / 2.0), Some(Hit::Plus));
                }
            }
        }
        // 刚好放得下时照常显示
        let l = super::layout(
            Rect::new(0.0, 0.0, reserve + PLUS_WIDTH, H),
            reserve,
            0,
            0.0,
        );
        assert_eq!(l.plus.w, PLUS_WIDTH);
    }

    #[test]
    fn many_tabs_keep_a_minimum_width_and_the_plus_stays_visible() {
        let l = layout(20, 600.0, 0);
        assert!(l.tabs.iter().all(|t| t.tab.w == MIN_TAB_WIDTH));
        assert!(
            l.plus.x + l.plus.w <= 600.0 + 0.01,
            "plus must stay inside the bar"
        );
    }

    #[test]
    fn active_tab_scrolls_into_view_when_tabs_overflow() {
        let (n, w) = (20, 600.0);
        for active in [0, 7, 19] {
            let l = layout(n, w, active);
            let t = l.tabs[active].tab;
            assert!(
                t.x >= 0.0 && t.x + t.w <= l.plus.x + 0.01,
                "active {active} at {t:?}"
            );
            assert_eq!(hit(&l, t.x + 1.0, H / 2.0), Some(Hit::Tab(active)));
        }
        // 放得下时不平移。
        assert_eq!(layout(3, 900.0, 2).tabs[0].tab.x, 0.0);
        // 最后一个 tab 活动时，它的右边正好贴着加号。
        let l = layout(n, w, n - 1);
        let last = l.tabs[n - 1].tab;
        assert!((last.x + last.w - l.plus.x).abs() < 0.01);
    }

    #[test]
    fn rects_inside_a_tab_do_not_overlap() {
        let narrow = layout(30, 900.0, 0).tabs;
        // 侧栏挤到最窄（窗口窄时先缩侧栏，chrome.rs）。
        let squeezed = vertical(
            Rect::new(0.0, 0.0, crate::chrome::SQUEEZED_SIDEBAR, 600.0),
            0.0,
            3,
            0,
        )
        .tabs;
        for t in layout(3, 700.0, 0)
            .tabs
            .into_iter()
            .chain(narrow)
            .chain(squeezed)
        {
            assert!(t.title.x >= t.tab.x);
            assert!(t.title.w > 0.0, "{t:?}");
            assert!(t.title.x + t.title.w <= t.slot.x);
            assert!(t.slot.x + t.slot.w <= t.tab.x + t.tab.w);
            // 状态图标在那一格里面。
            let icon = t.status_icon();
            assert!(icon.x >= t.slot.x && icon.x + icon.w <= t.slot.x + t.slot.w);
            assert!(icon.y >= t.slot.y && icon.y + icon.h <= t.slot.y + t.slot.h);
        }
    }

    /// 标题一直排到右边那一格左边 GAP 处，横排、竖排都一样。原来状态图标和 × 分开放时，标题
    /// 只到图标左边（× 左边 BADGE_GAP 8 再减图标 12），省出来的 20 pt 给了标题。
    #[test]
    fn the_title_runs_up_to_the_slot() {
        for l in [
            layout(3, 700.0, 0),
            vertical(Rect::new(0.0, 0.0, 220.0, 600.0), 0.0, 3, 0),
        ] {
            for t in l.tabs {
                assert_eq!(t.title.x + t.title.w, t.slot.x - GAP, "{t:?}");
                assert_eq!(t.title.w, t.tab.w - 2.0 * PAD_X - SLOT - GAP, "{t:?}");
            }
        }
    }

    /// 右边那一格上只有 × 的 tooltip；tab 的其余部分（标题、左右的空白）有状态时说状态，没有
    /// 状态就没有。tab 关掉、切换（布局变了）之后按新的布局算，不残留。
    #[test]
    fn the_slot_says_close_tab_and_the_rest_of_the_tab_says_the_status() {
        let l = layout(3, 900.0, 0);
        let tips = [None, Some("Working"), None];
        let center = |r: Rect| Some((r.x + r.w / 2.0, r.y + r.h / 2.0));
        let t = l.tabs[1];
        assert_eq!(
            tooltip_at(&l, &tips, CornerTips::default(), center(t.title)),
            Some("Working")
        );
        // 标题和那一格之间的缝、tab 左边的内边距也是 tab 的其余部分。
        let mid = t.tab.y + t.tab.h / 2.0;
        assert_eq!(
            tooltip_at(
                &l,
                &tips,
                CornerTips::default(),
                Some((t.slot.x - 1.0, mid))
            ),
            Some("Working")
        );
        assert_eq!(
            tooltip_at(&l, &tips, CornerTips::default(), Some((t.tab.x + 1.0, mid))),
            Some("Working")
        );
        assert_eq!(
            tooltip_at(&l, &tips, CornerTips::default(), center(t.slot)),
            Some(CLOSE_TAB_TOOLTIP)
        );
        assert_eq!(
            tooltip_at(&l, &tips, CornerTips::default(), center(t.status_icon())),
            Some(CLOSE_TAB_TOOLTIP)
        );
        // 没状态的 tab：标题上没有，那一格上照样是 ×。指针不在窗口里：没有。
        assert_eq!(
            tooltip_at(&l, &tips, CornerTips::default(), center(l.tabs[0].title)),
            None
        );
        assert_eq!(
            tooltip_at(&l, &tips, CornerTips::default(), center(l.tabs[0].slot)),
            Some(CLOSE_TAB_TOOLTIP)
        );
        assert_eq!(tooltip_at(&l, &tips, CornerTips::default(), None), None);
        // 那个 tab 关掉了：剩下的两个都没有状态，同一个指针位置不再有状态的 tooltip。
        let after_close = layout(2, 900.0, 0);
        assert_eq!(
            tooltip_at(
                &after_close,
                &[None, None],
                CornerTips::default(),
                center(t.title)
            ),
            None
        );
        // tab 很多、切到最后一个，整排左移：按新位置算。
        let many = layout(30, 900.0, 0);
        let mut tips = vec![None; 30];
        tips[29] = Some("Done");
        let scrolled = layout(30, 900.0, 29);
        let title = center(scrolled.tabs[29].title);
        assert_eq!(
            tooltip_at(&scrolled, &tips, CornerTips::default(), title),
            Some("Done")
        );
        assert_eq!(tooltip_at(&many, &tips, CornerTips::default(), title), None);
    }

    /// 右边那一格整格都是 ×（指针一到 tab 上那一格就画 ×），四个角上也是；格子外面一点、标题
    /// 上是选中 tab。竖排的侧栏也一样。
    #[test]
    fn the_whole_slot_is_the_close_button() {
        let center = |r: Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
        for l in [
            layout(3, 900.0, 0),
            vertical(Rect::new(0.0, 0.0, 220.0, 600.0), 0.0, 3, 0),
        ] {
            for (i, t) in l.tabs.iter().enumerate() {
                let s = t.slot;
                for (x, y) in [
                    center(s),
                    (s.x, s.y),
                    (s.x + s.w - 0.5, s.y),
                    (s.x, s.y + s.h - 0.5),
                    (s.x + s.w - 0.5, s.y + s.h - 0.5),
                ] {
                    assert_eq!(hit(&l, x, y), Some(Hit::Close(i)), "{t:?} at {x},{y}");
                }
                let (_, y) = center(s);
                assert_eq!(hit(&l, s.x - 0.5, y), Some(Hit::Tab(i)));
                assert_eq!(hit(&l, s.x + s.w + 0.5, y), Some(Hit::Tab(i)));
                let (x, y) = center(t.title);
                assert_eq!(hit(&l, x, y), Some(Hit::Tab(i)));
            }
        }
    }

    /// 左边让给红绿灯（设计文档 §2.3）：tab 从 `start` 开始，那一段点下去是拖动区（None）；
    /// tab 多到要平移时，移出 `start` 左边的部分点不到，也不显示 tooltip。
    #[test]
    fn tabs_start_after_the_traffic_lights() {
        let bar = Rect::new(0.0, 0.0, 900.0, H);
        let start = 77.0;
        let l = super::layout(bar, start, 3, 0.0);
        assert_eq!(l.area.x, start);
        assert_eq!(l.tabs[0].tab.x, start);
        assert_eq!(
            hit(&l, 30.0, H / 2.0),
            None,
            "traffic light area is for dragging"
        );
        assert_eq!(hit(&l, start + 5.0, H / 2.0), Some(Hit::Tab(0)));
        assert_eq!(l.plus.x, start + 3.0 * MAX_TAB_WIDTH);

        let n = 30;
        let scrolled = super::layout(
            bar,
            start,
            n,
            reveal(&top_chrome(bar, start), n, n - 1, 0.0),
        );
        let last = scrolled.tabs[n - 1].tab;
        assert!(last.x >= start && (last.x + last.w - scrolled.plus.x).abs() < 0.01);
        assert!(
            scrolled.tabs[0].tab.x < start,
            "first tabs are scrolled out"
        );
        assert_eq!(hit(&scrolled, start - 1.0, H / 2.0), None);
        let mut tips = vec![None; n];
        tips[0] = Some("Working");
        let slot = scrolled.tabs[0].slot;
        assert!(slot.x + slot.w < start);
        assert_eq!(
            tooltip_at(
                &scrolled,
                &tips,
                CornerTips::default(),
                Some((slot.x + 1.0, slot.y + 1.0))
            ),
            None
        );
    }

    #[test]
    fn hit_testing() {
        let l = layout(2, 800.0, 0);
        let mid = H / 2.0;
        assert_eq!(hit(&l, 30.0, mid), Some(Hit::Tab(0)));
        assert_eq!(hit(&l, MAX_TAB_WIDTH + 30.0, mid), Some(Hit::Tab(1)));
        let c = l.tabs[1].slot;
        assert_eq!(
            hit(&l, c.x + c.w / 2.0, c.y + c.h / 2.0),
            Some(Hit::Close(1))
        );
        assert_eq!(hit(&l, l.plus.x + 5.0, mid), Some(Hit::Plus));
        // 空白处、tab 栏下方都不算。
        assert_eq!(hit(&l, 700.0, mid), None);
        assert_eq!(hit(&l, 30.0, H + 1.0), None);
    }

    /// 窗口 1000×640、macOS 的标题栏和红绿灯，按 `placement` 排出来的 chrome。
    fn chrome(placement: TabPlacement, width: f32, height: f32) -> Chrome {
        crate::chrome::layout(&crate::chrome::ChromeInput {
            width,
            height,
            placement,
            titlebar_height: H,
            fullscreen: false,
            buttons: Some(Rect::new(9.0, 9.0, 60.0, 14.0)),
            sidebar_width: crate::chrome::DEFAULT_SIDEBAR,
            sidebar_collapsed: false,
            min_grid_width: 0.0,
            corner_items: CornerItems::NONE,
        })
    }

    /// 分组时按行排：组标题 26 pt、tab 一行照旧，组内按给的顺序；不在行里的 tab（收起的组里
    /// 藏起来的）是零大小的矩形，点不到。点组标题是 Header。
    #[test]
    fn grouped_rows_stack_headers_and_tabs() {
        use Row::{Header, Tab};
        let bar = Rect::new(0.0, 0.0, 220.0, 640.0);
        let rows = [Header(0), Tab(2), Tab(0), Header(1), Tab(1)];
        let l = layout_rows(bar, H, 0.0, &rows, 4, 0.0);
        let row = |y: f32, h: f32| Rect::new(0.0, TOP + y, 220.0, h);
        assert_eq!(
            l.headers,
            [row(0.0, HEADER_HEIGHT), row(102.0, HEADER_HEIGHT)]
        );
        assert_eq!(l.tabs[2].tab, row(26.0, ROW_HEIGHT));
        assert_eq!(l.tabs[0].tab, row(64.0, ROW_HEIGHT));
        assert_eq!(l.tabs[1].tab, row(128.0, ROW_HEIGHT));
        assert_eq!((l.tabs[3].tab.w, l.tabs[3].tab.h), (0.0, 0.0), "hidden");
        assert_eq!(hit(&l, 100.0, TOP + 12.0), Some(Hit::Header(0)));
        assert_eq!(hit(&l, 100.0, TOP + 110.0), Some(Hit::Header(1)));
        assert_eq!(hit(&l, 100.0, TOP + 40.0), Some(Hit::Tab(2)));
        assert_eq!(hit(&l, 100.0, TOP + 140.0), Some(Hit::Tab(1)));
        assert_eq!(hit(&l, 100.0, TOP + 170.0), None, "below the last row");
        // 节标题那一行在头部和第一行之间，高 27 pt（放得下 24 pt 的按钮），分组按钮以外的地方
        // 什么也不是。
        assert_eq!(l.section, Rect::new(0.0, H, 220.0, 27.0));
        assert_eq!(hit(&l, 100.0, H + 5.0), None, "the section row");
        let g = l.group;
        assert_eq!(hit(&l, g.x + 1.0, g.y + 1.0), Some(Hit::GroupMenu));
        // 分组不分组，tab 标题都离侧栏左边 18 pt（底色左边往里 10 pt），比组标题的箭头靠右。
        assert_eq!(l.inset.title, SIDE_INSET);
        assert_eq!(l.tabs[2].title.x, 18.0);
        let plain = layout_rows(bar, H, 0.0, &[Tab(0), Tab(1)], 2, 0.0);
        assert_eq!(plain, layout_vertical(bar, H, 0.0, 2, 0.0));
        assert!(plain.headers.is_empty());
        assert_eq!(
            plain.tabs[0].title,
            Rect {
                y: plain.tabs[0].title.y,
                ..l.tabs[2].title
            }
        );
        assert_eq!(plain.tabs[0].slot.x, l.tabs[2].slot.x);
    }

    /// 分组时露出活动 tab、滚轮的范围都按行算：组标题也占高度，排在后面的组里的 tab 要多滚。
    #[test]
    fn grouped_rows_scroll_by_their_height() {
        use Row::{Header, Tab};
        let c = chrome(TabPlacement::Left, 1000.0, 300.0);
        let avail = 300.0 - TOP;
        let n = 12;
        // 每组 3 个：Header, Tab, Tab, Tab, Header, ...，tab 列表的顺序倒过来排。
        let rows: Vec<Row> = (0..n)
            .rev()
            .collect::<Vec<_>>()
            .chunks(3)
            .enumerate()
            .flat_map(|(g, tabs)| std::iter::once(Header(g)).chain(tabs.iter().map(|&i| Tab(i))))
            .collect();
        let total = 4.0 * HEADER_HEIGHT + n as f32 * ROW_HEIGHT;
        assert_eq!(
            scrolled_rows(&c, Some(&rows), &[], n, 0.0, 1.0e6),
            total - avail
        );
        for active in [0, 5, n - 1] {
            let scroll = reveal_rows(&c, Some(&rows), &[], n, active, 0.0);
            let l = layout_for_rows(&c, Some(&rows), &[], n, scroll);
            let t = l.tabs[active].tab;
            assert!(
                t.y >= l.area.y && t.y + t.h <= l.area.y + l.area.h + 0.01,
                "active {active} at {t:?}"
            );
        }
        // tab 0 排在最后一组的最后：要滚到底才露出来。
        assert_eq!(reveal_rows(&c, Some(&rows), &[], n, 0, 0.0), total - avail);
        assert_eq!(
            reveal_rows(&c, Some(&rows), &[], n, n - 1, 50.0),
            HEADER_HEIGHT
        );
    }

    /// tab 在上方分组：从左往右，每组前面是组标签，宽度照给的；第二组起标签前面空 8 pt。tab 平分
    /// 剩下的宽度，夹在上限。不在行里的 tab 是零大小的矩形；组间距点了是 None。
    #[test]
    fn top_groups_lay_labels_and_tabs_left_to_right() {
        use Row::{Header, Tab};
        let bar = Rect::new(0.0, 0.0, 1000.0, H);
        let c = top_chrome(bar, 80.0);
        let rows = [Header(0), Tab(2), Tab(0), Header(1), Tab(1)];
        let l = layout_for_rows(&c, Some(&rows), &[60.0, 90.0], 4, 0.0);
        // 露出来 1000 - 34 - 80 = 886，减掉 60 + 8 + 90 剩 728，三个 tab 各 242.7，夹到 240。
        let at = |x: f32, w: f32| Rect::new(x, 0.0, w, H);
        assert_eq!(l.headers, [at(80.0, 60.0), at(628.0, 90.0)]);
        assert_eq!(l.tabs[2].tab, at(140.0, 240.0));
        assert_eq!(l.tabs[0].tab, at(380.0, 240.0));
        assert_eq!(l.tabs[1].tab, at(718.0, 240.0));
        assert_eq!((l.tabs[3].tab.w, l.tabs[3].tab.h), (0.0, 0.0), "hidden");
        assert_eq!(l.plus.x, 958.0, "the plus follows the last tab");
        assert!(!l.vertical);
        assert_eq!(l.inset.title, 0.0, "titles are not indented");
        assert_eq!(l.tabs[2].title.x, 150.0);
        assert_eq!(hit(&l, 100.0, 10.0), Some(Hit::Header(0)));
        assert_eq!(hit(&l, 700.0, 10.0), Some(Hit::Header(1)));
        assert_eq!(hit(&l, 624.0, 10.0), None, "the gap between groups");
        assert_eq!(hit(&l, 200.0, 10.0), Some(Hit::Tab(2)));
        assert_eq!(hit(&l, 900.0, 10.0), Some(Hit::Tab(1)));
        // 宽度没给的组标签按最窄算。
        let l = layout_for_rows(&c, Some(&rows), &[60.0], 4, 0.0);
        assert_eq!(l.headers[1].w, LABEL_MIN);
        // 不分组时和原来的横排一样。
        assert_eq!(
            layout_for_rows(&c, None, &[60.0], 3, 0.0),
            super::layout(bar, 80.0, 3, 0.0)
        );
    }

    /// tab 在上方分组：tab 宽度是减掉组标签和组间距以后平分的；放不下时夹在下限，整排平移，
    /// 组标签跟着滚，露出活动 tab、滚轮的范围都把组标签和组间距算进去。
    #[test]
    fn top_groups_share_and_scroll_what_labels_leave() {
        use Row::{Header, Tab};
        let rows = [Header(0), Tab(0), Tab(1), Header(1), Tab(2), Tab(3)];
        let labels = [100.0, 100.0];
        // 露出来 600 - 34 = 566，减掉 208 剩 358，每个 89.5。
        let c = top_chrome(Rect::new(0.0, 0.0, 600.0, H), 0.0);
        let l = layout_for_rows(&c, Some(&rows), &labels, 4, 0.0);
        assert!(l.tabs.iter().all(|t| t.tab.w == 89.5));
        assert_eq!(
            l.tabs[1].tab.x + l.tabs[1].tab.w + GROUP_GAP,
            l.headers[1].x
        );
        assert_eq!(scrolled_rows(&c, Some(&rows), &labels, 4, 0.0, 1.0e6), 0.0);
        // 露出来 400 - 34 = 366，tab 夹到 72：一共 208 + 288 = 496，能滚 130。
        let c = top_chrome(Rect::new(0.0, 0.0, 400.0, H), 0.0);
        let l = layout_for_rows(&c, Some(&rows), &labels, 4, 0.0);
        assert!(l.tabs.iter().all(|t| t.tab.w == MIN_TAB_WIDTH));
        assert_eq!(
            scrolled_rows(&c, Some(&rows), &labels, 4, 0.0, 1.0e6),
            130.0
        );
        // 没给宽度的组标签按最窄的 40 算：一共 40 + 8 + 40 + 288 = 376，能滚 10。
        assert_eq!(scrolled_rows(&c, Some(&rows), &[], 4, 0.0, 1.0e6), 10.0);
        for active in 0..4 {
            let scroll = reveal_rows(&c, Some(&rows), &labels, 4, active, 0.0);
            let l = layout_for_rows(&c, Some(&rows), &labels, 4, scroll);
            let t = l.tabs[active].tab;
            assert!(
                t.x >= l.area.x && t.x + t.w <= l.area.x + l.area.w + 0.01,
                "active {active} at {t:?}"
            );
        }
        // 滚到底：组标签跟着滚，第一个已经滚出去了，左边露出来的是第一个 tab 的后半截。
        let l = layout_for_rows(&c, Some(&rows), &labels, 4, 130.0);
        assert_eq!(l.headers[0].x, -130.0);
        assert_eq!(l.headers[1].x, 100.0 + 2.0 * 72.0 + GROUP_GAP - 130.0);
        assert_eq!(hit(&l, 0.0, 10.0), Some(Hit::Tab(0)));
        assert_eq!(l.plus.x, 366.0, "the plus stays at the right");
        assert_eq!(
            layout_for_rows(&c, Some(&rows), &labels, 4, 1.0e6),
            l,
            "scrolled past the end"
        );
    }

    /// 量过的组标签宽度：内容没变的不再量；决定宽度的任何一项变了，只重新量那一个；淡入淡出和拖放
    /// 高亮不影响宽度，不重新量。clear 以后全部重新量，换了测量器（字体）宽度跟着变。
    #[test]
    fn label_widths_measure_only_what_changed() {
        use std::cell::Cell;
        let header = |title: &str, count| GroupHeader {
            title: title.into(),
            count,
            collapsed: false,
            attention: false,
            folder: false,
            status: None,
            drop_target: false,
            fade: 1.0,
        };
        let calls = Cell::new(0);
        let measure = |per_char: f32| {
            let calls = &calls;
            move |h: &GroupHeader| {
                calls.set(calls.get() + 1);
                h.title.len() as f32 * per_char + h.count as f32
            }
        };
        let mut cache = LabelWidths::default();
        let mut headers = vec![header("kelp", 3), header("Other", 2)];
        let run = |cache: &mut LabelWidths, headers: &[GroupHeader], per_char| {
            calls.set(0);
            let w = cache.widths(headers, measure(per_char));
            (w, calls.get())
        };
        assert_eq!(run(&mut cache, &headers, 6.0), (vec![27.0, 32.0], 2));
        assert_eq!(
            run(&mut cache, &headers, 6.0),
            (vec![27.0, 32.0], 0),
            "unchanged"
        );

        headers[0].count = 4;
        assert_eq!(
            run(&mut cache, &headers, 6.0),
            (vec![28.0, 32.0], 1),
            "count"
        );
        headers[1].title = "docs".into();
        assert_eq!(
            run(&mut cache, &headers, 6.0),
            (vec![28.0, 26.0], 1),
            "title"
        );
        for (what, change) in [
            (
                "collapsed",
                (|h: &mut GroupHeader| h.collapsed = true) as fn(&mut GroupHeader),
            ),
            ("attention", |h| h.attention = true),
            ("folder", |h| h.folder = true),
            ("status", |h| h.status = Some(TabStatus::Working)),
        ] {
            change(&mut headers[0]);
            assert_eq!(run(&mut cache, &headers, 6.0).1, 1, "{what}");
        }
        headers[0].fade = 0.5;
        headers[1].drop_target = true;
        assert_eq!(run(&mut cache, &headers, 6.0).1, 0, "fade and drop target");

        // 换了字体：不 clear 的话还是旧宽度；clear 以后按新的测量器量。
        assert_eq!(run(&mut cache, &headers, 7.0), (vec![28.0, 26.0], 0));
        cache.clear();
        assert_eq!(run(&mut cache, &headers, 7.0), (vec![32.0, 30.0], 2));
    }

    /// 组标签的宽度：左右各 10，图标各 12 + 4，组名量出来多宽算多宽；收起时加上个数，有状态再加
    /// 一个图标。夹在 40 和 160 之间。
    #[test]
    fn top_group_labels_fit_their_content() {
        let header = |title: &str| GroupHeader {
            title: title.into(),
            count: 12,
            collapsed: false,
            attention: false,
            folder: false,
            status: None,
            drop_target: false,
            fade: 1.0,
        };
        // 每个字 6 pt 宽。
        let width =
            |h: &GroupHeader| label_width_with(h, |text, _| 6.0 * text.chars().count() as f32);
        assert_eq!(width(&header("kelpie")), 56.0);
        let folder = GroupHeader {
            folder: true,
            ..header("kelpie")
        };
        assert_eq!(width(&folder), 72.0);
        let hand = GroupHeader {
            attention: true,
            ..header("kelpie")
        };
        assert_eq!(width(&hand), 72.0);
        let collapsed = GroupHeader {
            collapsed: true,
            ..folder.clone()
        };
        assert_eq!(width(&collapsed), 72.0 + GAP + 12.0 + COUNT_INSET);
        let urgent = GroupHeader {
            status: Some(TabStatus::Blocked(None)),
            ..collapsed.clone()
        };
        assert_eq!(width(&urgent), 72.0 + GAP + 12.0 + COUNT_INSET + GAP + ICON);
        assert_eq!(width(&header(&"w".repeat(40))), LABEL_MAX);
        assert_eq!(width(&header("a")), LABEL_MIN);
    }

    /// 一个 tab 上只画一个状态，按 Blocked、没看过的 Done、Error、响铃、Working、看过的 Done 取第一个
    /// （term-notify.md §11.3）。响铃的说明是 "Bell rang"。
    #[test]
    fn the_bell_ranks_below_the_urgent_states_and_above_working() {
        use TabStatus::*;
        let order = [Blocked(None), Done, Error, Bell, Working, DoneSeen];
        for (i, &high) in order.iter().enumerate() {
            for &low in &order[i + 1..] {
                assert_eq!(TabStatus::summary([Some(low), Some(high)]), Some(high));
                assert_eq!(TabStatus::summary([Some(high), Some(low)]), Some(high));
            }
        }
        assert_eq!(Bell.tooltip(false), "Bell rang");
    }

    /// 横排时 tab 之间的竖线画在画面上挨着的两个 tab 之间：分组时按位置找，中间隔着组标签的不算。
    #[test]
    fn top_group_separators_follow_the_screen_order() {
        use Row::{Header, Tab};
        let c = top_chrome(Rect::new(0.0, 0.0, 1000.0, H), 0.0);
        let rows = [Header(0), Tab(1), Tab(0), Header(1), Tab(2), Tab(3)];
        let l = layout_for_rows(&c, Some(&rows), &[60.0, 60.0], 5, 0.0);
        let next = next_on_screen(&l, 5, None);
        assert_eq!(next(1), Some(0));
        assert_eq!(next(0), None, "a label comes next");
        assert_eq!(next(2), Some(3));
        assert_eq!(next(3), None, "the last one");
        let plain = layout_for_rows(&c, None, &[], 3, 0.0);
        let next = next_on_screen(&plain, 3, None);
        assert_eq!((next(0), next(1), next(2)), (Some(1), Some(2), None));
        let next = next_on_screen(&plain, 3, Some(1));
        assert_eq!(
            (next(0), next(2)),
            (Some(2), None),
            "a torn-out tab is skipped"
        );
    }

    /// 哪些 tab 右边画分隔线（不走 GPU）：挨着活动 tab 的不画；拖出窗口、原位收起的 tab 不算
    /// 邻居，收起的动画里宽度还不是 0 时也一样；收完是零宽，没标 hidden 也不算；竖排、拖动时
    /// 一条也不画。
    #[test]
    fn which_tabs_get_a_separator() {
        let model = TabBarModel {
            share: None,
            tabs: (0..4)
                .map(|i| TabItem {
                    title: format!("tab {i}"),
                    status: None,
                    exited: false,
                    bypass: false,
                })
                .collect(),
            active: 2,
            hovered: None,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        let lines = |m: &TabBarModel, l: &Layout| {
            let separated = separated(m, l);
            (0..m.tabs.len())
                .filter(|&i| separated(i))
                .collect::<Vec<_>>()
        };
        let bar = Rect::new(0.0, 0.0, 640.0, H);
        let l = super::layout(bar, 0.0, 4, 0.0);
        assert_eq!(lines(&model, &l), [0]);
        let first = TabBarModel {
            active: 0,
            ..model.clone()
        };
        assert_eq!(lines(&first, &l), [1, 2]);
        // 第 0 个的右边正好落在整排 tab 的左边上：线会落在露出区的第一列，不画。
        let mut scrolled = l.clone();
        let t0 = scrolled.tabs[0].tab;
        scrolled.area.x = t0.x + t0.w;
        assert_eq!(
            lines(&model, &scrolled),
            [] as [usize; 0],
            "edge on the area"
        );

        let torn = TabBarModel {
            hidden: Some(1),
            ..model.clone()
        };
        let mut shrinking = l.clone();
        shrinking.tabs[1].tab.w /= 2.0;
        assert_eq!(lines(&torn, &shrinking), [] as [usize; 0], "collapsing");
        let slotted = super::layout(bar, 0.0, 3, 0.0);
        let collapsed = crate::tabdrag::open_up(
            &slotted,
            crate::tabdrag::Opening {
                count: 4,
                out: Some(1),
                gap: None,
            },
        );
        assert_eq!(lines(&torn, &collapsed), [] as [usize; 0], "collapsed");
        assert_eq!(lines(&model, &collapsed), [] as [usize; 0], "zero width");

        let side = vertical(Rect::new(0.0, 0.0, 220.0, 640.0), 0.0, 4, 3);
        assert_eq!(lines(&first, &side), [] as [usize; 0], "vertical");
        let dragging = TabBarModel {
            share: None,
            dragging: Some(3),
            ..first.clone()
        };
        assert_eq!(lines(&dragging, &l), [] as [usize; 0], "dragging");
    }

    #[test]
    fn vertical_rows_and_hits() {
        let bar = Rect::new(0.0, 0.0, 220.0, 640.0);
        let l = vertical(bar, 77.0, 3, 1);
        assert!(l.vertical);
        assert_eq!(l.area, Rect::new(0.0, TOP, 220.0, 640.0 - TOP));
        for (i, t) in l.tabs.iter().enumerate() {
            assert_eq!(
                t.tab,
                Rect::new(0.0, TOP + i as f32 * ROW_HEIGHT, 220.0, ROW_HEIGHT)
            );
            let mid = t.tab.y + ROW_HEIGHT / 2.0;
            assert_eq!(hit(&l, 100.0, mid), Some(Hit::Tab(i)));
            assert_eq!(hit(&l, t.slot.x + 2.0, t.slot.y + 2.0), Some(Hit::Close(i)));
        }
        // 加号在头部右端，红绿灯右边；头部其余地方和最后一行下面的空白都是拖动区或空白
        let plus_x = 220.0 - BUTTON_INSET - BUTTON_W;
        assert_eq!(l.plus, Rect::new(plus_x, 4.0, BUTTON_W, BUTTON_H));
        assert_eq!(l.toggle.w, 0.0, "no toggle without Chrome::sidebar");
        assert_eq!(hit(&l, 210.0, H / 2.0), Some(Hit::Plus));
        assert_eq!(hit(&l, 100.0, H / 2.0), None);
        assert_eq!(hit(&l, 100.0, TOP + 3.0 * ROW_HEIGHT + 5.0), None);
        // 侧栏外面不算
        assert_eq!(hit(&l, 230.0, H + 5.0), None);
    }

    #[test]
    fn vertical_overflow_keeps_the_active_row_visible() {
        let bar = Rect::new(0.0, 0.0, 220.0, 300.0);
        let n = 30;
        for active in [0, 12, n - 1] {
            let l = vertical(bar, 0.0, n, active);
            let t = l.tabs[active].tab;
            assert!(
                t.y >= l.area.y && t.y + t.h <= l.area.y + l.area.h + 0.01,
                "active {active} at {t:?}"
            );
            assert_eq!(hit(&l, 100.0, t.y + 1.0), Some(Hit::Tab(active)));
        }
        // 放得下时不平移；平移出头部的行点不到（落在头部，是拖动区）
        assert_eq!(vertical(bar, 0.0, 3, 2).tabs[0].tab.y, TOP);
        let l = vertical(bar, 0.0, n, n - 1);
        assert!(l.tabs[0].tab.y < TOP);
        assert_eq!(hit(&l, 100.0, H / 2.0), None);
        // 节标题那一行不跟着滚：滚到它下面的行也点不到。
        assert!(
            l.tabs
                .iter()
                .any(|t| t.tab.y < TOP - 5.0 && t.tab.y + t.tab.h > TOP - 5.0)
        );
        assert_eq!(hit(&l, 100.0, TOP - 5.0), None);
    }

    /// 滚轮能把列表滚到任何位置（包括把活动 tab 滚出去），范围卡在两头；切换 tab 时
    /// `reveal` 只挪到刚好露出它，已经露出来就不动。
    #[test]
    fn wheel_scrolls_the_sidebar_and_reveal_brings_the_active_tab_back() {
        let c = chrome(TabPlacement::Left, 1000.0, 300.0);
        let n = 30;
        let max = n as f32 * ROW_HEIGHT - (300.0 - TOP);
        assert_eq!(scrolled(&c, n, 0.0, -50.0), 0.0, "already at the top");
        assert_eq!(scrolled(&c, n, 0.0, 10_000.0), max);
        let down = scrolled(&c, n, 0.0, 3.0 * ROW_HEIGHT);
        let l = layout_for(&c, n, down);
        assert_eq!(l.tabs[3].tab.y, TOP, "row 3 is now first");
        assert_eq!(hit(&l, 100.0, TOP + 1.0), Some(Hit::Tab(3)));
        // 活动 tab 0 被滚出去了；切到 tab 0 时平移回来，切到已经露出来的 tab 5 时不动。
        assert_eq!(reveal(&c, n, 0, down), 0.0);
        assert_eq!(reveal(&c, n, 5, down), down);
        // 切到很靠后的 tab：它的底边贴着侧栏底边。
        let last = reveal(&c, n, n - 1, down);
        let l = layout_for(&c, n, last);
        let t = l.tabs[n - 1].tab;
        assert!((t.y + t.h - 300.0).abs() < 0.01, "{t:?}");
        // 全放得下时滚不动。
        assert_eq!(scrolled(&c, 3, 0.0, 100.0), 0.0);
    }

    #[test]
    fn wheel_scrolls_the_top_bar_too() {
        let c = chrome(TabPlacement::Top, 600.0, 400.0);
        let n = 20;
        let start = c.reserve_x;
        let right = scrolled(&c, n, 0.0, 2.0 * MIN_TAB_WIDTH);
        let l = layout_for(&c, n, right);
        assert!(
            (l.tabs[2].tab.x - start).abs() < 0.01,
            "{:?}",
            l.tabs[2].tab
        );
        assert_eq!(hit(&l, start + 1.0, H / 2.0), Some(Hit::Tab(2)));
        // 往回滚过头停在 0。
        assert_eq!(scrolled(&c, n, right, -10_000.0), 0.0);
    }

    #[test]
    fn narrow_sidebar_hides_the_plus_instead_of_covering_the_traffic_lights() {
        let l = vertical(Rect::new(0.0, 0.0, 90.0, 640.0), 77.0, 2, 0);
        assert_eq!(l.plus.w, 0.0);
        assert_ne!(hit(&l, 80.0, H / 2.0), Some(Hit::Plus));
    }

    #[test]
    fn side_layouts_from_chrome() {
        let left = layout_for(&chrome(TabPlacement::Left, 1000.0, 640.0), 2, 0.0);
        assert!(left.vertical);
        assert_eq!(left.bar, Rect::new(0.0, 0.0, 220.0, 640.0));
        // 分隔线在侧栏右边，挨着网格
        assert_eq!(left.border, Rect::new(219.0, 0.0, 1.0, 640.0));
        // 加号在红绿灯右边
        assert!(left.plus.x >= 69.0 + crate::chrome::BUTTONS_GAP);

        let right = layout_for(&chrome(TabPlacement::Right, 1000.0, 640.0), 2, 0.0);
        assert_eq!(right.bar, Rect::new(780.0, 0.0, 220.0, 640.0));
        assert_eq!(right.border, Rect::new(780.0, 0.0, 1.0, 640.0));
        assert_eq!(right.plus.w, BUTTON_W);

        let top = layout_for(&chrome(TabPlacement::Top, 1000.0, 640.0), 2, 0.0);
        assert!(!top.vertical);
        assert_eq!(top.area.x, 69.0 + crate::chrome::BUTTONS_GAP);
    }

    /// chrome 层只有 [`canvas`] 那么大：tab_ui 画到它外面的东西都会被裁掉。各种布局（上方、左、右，
    /// 展开、折叠、滑到一半，悬停在加号和开关上，待收起的提示）单独画 tab_ui，canvas 外面的像素都
    /// 应当还是清屏色。右侧布局的 canvas 不能把网格上方那一条算进去（不然盖住整个窗口）。
    #[test]
    fn the_canvas_covers_everything_the_tab_bar_draws() {
        crate::test_util::with_deadline(
            "the_canvas_covers_everything_the_tab_bar_draws",
            crate::test_util::GPU_DEADLINE,
            canvas_covers_body,
        );
    }

    fn canvas_covers_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0_f32;
        let (w, h) = (640.0_f32, 240.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let colors = renderer.theme().ui.clone();
        let bg = renderer.theme().terminal.bg;
        let item = |title: &str| TabItem {
            title: title.into(),
            status: None,
            exited: false,
            bypass: false,
        };
        let model = |hovered, collapsing_sidebar| TabBarModel {
            share: None,
            tabs: vec![item("~/src/kelp"), item("claude"), item("build")],
            active: 1,
            hovered,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar,
            sliding: false,
            groups: Vec::new(),
        };
        let side = |placement, collapsed| {
            crate::chrome::layout(&crate::chrome::ChromeInput {
                width: w,
                height: h,
                placement,
                titlebar_height: H,
                fullscreen: false,
                buttons: Some(Rect::new(9.0, 9.0, 60.0, 14.0)),
                sidebar_width: crate::chrome::DEFAULT_SIDEBAR,
                sidebar_collapsed: collapsed,
                min_grid_width: 0.0,
                corner_items: CornerItems::NONE,
            })
        };
        let mut cases = vec![(
            side(TabPlacement::Top, false),
            model(Some(Hit::Plus), false),
        )];
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let (open, shut) = (side(placement, false), side(placement, true));
            for hovered in [
                None,
                Some(Hit::Plus),
                Some(Hit::SidebarToggle),
                Some(Hit::GroupMenu),
            ] {
                cases.push((open.clone(), model(hovered, false)));
                cases.push((shut.clone(), model(hovered, false)));
            }
            cases.push((open.clone(), model(None, true)));
            for shown in [0.15, 0.6] {
                let sliding = crate::chrome::sliding(&shut, &open, &shut, shown, scale);
                cases.push((sliding, model(Some(Hit::SidebarToggle), false)));
            }
        }
        for (chrome, model) in cases {
            let l = layout_for(&chrome, model.tabs.len(), 0.0);
            let canvas = canvas(&l);
            // 滑到一半时侧栏有一部分在窗口外面，只看窗口里的那部分
            let shown = (canvas.x + canvas.w).min(w) - canvas.x.max(0.0);
            if chrome.placement != TabPlacement::Top {
                assert!(shown < w / 2.0, "{chrome:?}: canvas {canvas:?} is too wide");
            }
            let mut ui = UiList::new(renderer.text_measurer());
            build(&mut ui, &model, &l, &colors);
            let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(&mut ui);
                outcome = frame.present();
                if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            let (pw, ph, px) = renderer.read_offscreen().unwrap();
            // canvas 按物理像素取整的范围（和 Renderer::set_chrome_rect 一样）
            let edge = |v: f32| (v * scale).round() as u32;
            let (x0, y0) = (edge(canvas.x), edge(canvas.y));
            let (x1, y1) = (edge(canvas.x + canvas.w), edge(canvas.y + canvas.h));
            let mut inside = 0;
            for y in 0..ph {
                for x in 0..pw {
                    let i = ((y * pw + x) * 4) as usize;
                    let p = Rgba::rgb(px[i], px[i + 1], px[i + 2]);
                    if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                        inside += u32::from(p != Rgba::rgb(bg.r, bg.g, bg.b));
                        continue;
                    }
                    assert_eq!(
                        p,
                        Rgba::rgb(bg.r, bg.g, bg.b),
                        "{:?} collapsed={} hovered={:?}: drawn outside the canvas {canvas:?} at ({x}, {y})",
                        chrome.placement,
                        l.collapsed,
                        model.hovered,
                    );
                }
            }
            assert!(inside > 0, "nothing drawn in the canvas {canvas:?}");
        }
    }

    #[test]
    fn sidebar_renders_offscreen() {
        crate::test_util::with_deadline(
            "sidebar_renders_offscreen_body",
            crate::test_util::GPU_DEADLINE,
            sidebar_renders_offscreen_body,
        );
    }

    fn sidebar_renders_offscreen_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let (w, h) = (640.0_f32, 240.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let item = |title: &str| TabItem {
            title: title.into(),
            status: None,
            exited: false,
            bypass: false,
        };
        let model = TabBarModel {
            share: None,
            tabs: vec![item("~/src/kelp"), item("claude"), item("build")],
            active: 1,
            hovered: None,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        // 右侧布局：侧栏，加上网格上方让给红绿灯的那一条（左侧布局没有这一条，侧栏的画法一样）
        let c = chrome(TabPlacement::Right, w, h);
        let l = layout_for(&c, model.tabs.len(), 0.0);
        renderer.set_theme(kelp_render::theme::Theme::dark());
        let colors = renderer.theme().ui.clone();
        let term_bg = renderer.theme().terminal.bg;
        let term_bg = Rgba::rgb(term_bg.r, term_bg.g, term_bg.b);
        // 两种颜色一样的话，下面"那一条是终端背景色"的检查就什么也没测
        assert_ne!(term_bg, colors.tab_bar_bg);
        let mut ui = UiList::new(renderer.text_measurer());
        build(&mut ui, &model, &l, &colors);

        let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
        for _ in 0..200 {
            let mut frame = renderer.begin_frame();
            frame.ui(&mut ui);
            outcome = frame.present();
            if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
        let (pw, _, px) = renderer.read_offscreen().unwrap();
        let at = |x: f32, y: f32| {
            let i = (((y * scale) as u32 * pw + (x * scale) as u32) * 4) as usize;
            Rgba::rgb(px[i], px[i + 1], px[i + 2])
        };
        // 活动行的底色（在行的左上角附近、文字之外）
        let active = l.tabs[1].tab;
        assert_eq!(
            at(active.x + SIDE_INSET + 4.0, active.y + 4.0),
            colors.tab_active_bg
        );
        // 非活动行是栏的底色（标题条不画，见下面）
        let other = l.tabs[0].tab;
        assert_eq!(
            at(other.x + SIDE_INSET + 4.0, other.y + 4.0),
            colors.tab_bar_bg
        );
        // 网格上方那一条：没有标题、底色和分隔线，每个像素都是清屏色，也就是终端的背景色
        // （没有 pane 时清屏色取主题的终端背景，有 pane 时取 pane 的默认背景，见 renderer）
        let strip = c.title_strip.expect("the right layout keeps the strip");
        let (x0, y0) = ((strip.x * scale) as u32, (strip.y * scale) as u32);
        let (x1, y1) = (
            ((strip.x + strip.w) * scale) as u32,
            ((strip.y + strip.h) * scale) as u32,
        );
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * pw + x) * 4) as usize;
                let got = Rgba::rgb(px[i], px[i + 1], px[i + 2]);
                assert_eq!(got, term_bg, "pixel ({x}, {y}) in the strip");
            }
        }
        // 侧栏和网格之间的分隔线
        assert_eq!(at(l.border.x + 0.25, 150.0), colors.separator);
    }

    /// 离屏画一次 tab 栏（不开窗口），检查活动 tab 的底色、栏的底色，以及状态图标真的画出来了。
    #[test]
    fn tab_bar_renders_offscreen() {
        crate::test_util::with_deadline(
            "tab_bar_renders_offscreen_body",
            crate::test_util::GPU_DEADLINE,
            tab_bar_renders_offscreen_body,
        );
    }

    fn tab_bar_renders_offscreen_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let (w, h) = (640.0_f32, 120.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let item = |title: &str, status| TabItem {
            title: title.into(),
            status,
            exited: false,
            bypass: false,
        };
        let model = TabBarModel {
            share: None,
            tabs: vec![
                // 标题短。活动 tab 没有状态、指针也不在上面：右边那一格空着，不画 ×。
                TabItem {
                    bypass: true,
                    ..item("~", None)
                },
                TabItem {
                    bypass: true,
                    ..item("claude", Some(TabStatus::Blocked(None)))
                },
                item("build", Some(TabStatus::Error)),
                item("codex", Some(TabStatus::Working)),
                item("done", Some(TabStatus::Done)),
                item("seen", Some(TabStatus::DoneSeen)),
                // 长标题加状态：标题要截在右边那一格左边，不能画到图标那里去。
                item(&"W".repeat(40), Some(TabStatus::Error)),
            ],
            active: 0,
            hovered: None,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        let l = layout(model.tabs.len(), w, model.active);
        let colors = kelp_render::theme::Theme::dark().ui;
        let mut ui = UiList::new(renderer.text_measurer());
        build(&mut ui, &model, &l, &colors);

        let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
        for _ in 0..200 {
            let mut frame = renderer.begin_frame();
            frame.ui(&mut ui);
            outcome = frame.present();
            if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");

        let (pw, _, px) = renderer.read_offscreen().unwrap();
        // read_offscreen 返回 RGBA8；坐标是逻辑像素，乘 scale 换成物理像素。
        let at = |x: f32, y: f32| {
            let i = (((y * scale) as u32 * pw + (x * scale) as u32) * 4) as usize;
            Rgba::rgb(px[i], px[i + 1], px[i + 2])
        };
        // 活动 tab 圆角底色里、文字上方的一点。
        assert_eq!(
            at(l.tabs[0].tab.x + 20.0, TAB_INSET_Y + 2.0),
            colors.tab_active_bg
        );
        // 加号右边的空白是栏的底色。
        assert_eq!(at(w - 4.0, 2.0), colors.tab_bar_bg);
        let center = |r: Rect| at(r.x + r.w / 2.0, r.y + r.h / 2.0);
        // 三角是空心的，中心可能正好是底色，所以数图标格子里有多少像素不是底色。
        let inked_on = |r: Rect, bg: Rgba| {
            let (x0, y0) = (r.x as u32, r.y as u32);
            (0..(r.h as u32 * 2))
                .flat_map(|dy| (0..(r.w as u32 * 2)).map(move |dx| (dx, dy)))
                .filter(|&(dx, dy)| {
                    at(x0 as f32 + dx as f32 / scale, y0 as f32 + dy as f32 / scale) != bg
                })
                .count()
        };
        let inked = |r: Rect| inked_on(r, colors.tab_bar_bg);
        assert!(
            inked(l.tabs[2].status_icon()) > 10,
            "warning icon not drawn"
        );
        // 没有状态就不画图标，bypass 也不另画标记；活动 tab 平时也不画 ×（第 0 个是活动 tab，
        // 底色是活动色）。
        assert_eq!(
            inked_on(l.tabs[0].slot, colors.tab_active_bg),
            0,
            "the idle active tab's slot is empty"
        );
        // 没看过的 Done 是圆点，看过的什么都不画。
        assert_eq!(center(l.tabs[4].status_icon()), colors.status_done);
        assert_eq!(inked(l.tabs[5].status_icon()), 0, "a seen Done is drawn");
        let tinted = |r: Rect, c: Rgba| {
            (0..(r.h as u32 * 2))
                .flat_map(|dy| (0..(r.w as u32 * 2)).map(move |dx| (dx, dy)))
                .any(|(dx, dy)| at(r.x + dx as f32 / scale, r.y + dy as f32 / scale) == c)
        };
        // blocked 是一只手（线条，中心可能是底色），画在图标格子里。
        assert!(
            tinted(l.tabs[1].status_icon(), colors.status_blocked),
            "the blocked hand is not drawn"
        );
        // 标题截到那一格左边 GAP 处：那一格和标题之间那一条里没有字，标题一直画到那条缝。
        let t = l.tabs[6];
        let between = Rect::new(t.slot.x - GAP, t.slot.y, GAP, t.slot.h);
        assert_eq!(inked(between), 0, "the title runs into the status icon");
        assert!(inked(t.title) > 10, "long title not drawn");
        let end = Rect::new(t.slot.x - GAP - 12.0, t.slot.y, 12.0, t.slot.h);
        assert!(inked(end) > 10, "the title stops short of the slot");
        // 分隔线压在两个 tab 的边界上。两个都不活动的 tab 之间整段是线；活动 tab 右边整段是
        // 空隙的底色（线画淡了也算画了）。
        let line = |i: usize| separator_pixels(&px, pw, scale, l.tabs[i].tab);
        let only = |pixels: Vec<Rgba>, c: Rgba| pixels.iter().all(|&p| p == c);
        for i in 1..6 {
            assert!(
                only(line(i), colors.separator),
                "no separator between tabs {i} and {}",
                i + 1
            );
        }
        // 至少一条边界不在整像素上，而且小数部分过半：按 floor 取列会差一列。
        assert!(
            (1..6).any(|i| {
                let t = l.tabs[i].tab;
                ((t.x + t.w) * scale).fract() >= 0.5
            }),
            "every boundary is on a whole pixel"
        );
        assert!(
            only(line(0), colors.tab_bar_bg),
            "a separator after the active tab"
        );
        assert!(
            !tinted(l.tabs[5].status_icon(), colors.status_done),
            "seen check uses the done color"
        );
    }

    /// 响过铃的 tab 上画喇叭（term-notify.md §11.6），上方的 tab 条和侧栏都画在右边那一格：用不淡的
    /// 文字色（实心的部分正好是这个颜色），不用转圈、淡勾的淡色。
    #[test]
    fn a_rung_tab_draws_a_speaker_on_top_and_in_the_sidebar() {
        crate::test_util::with_deadline(
            "a_rung_tab_draws_a_speaker_on_top_and_in_the_sidebar_body",
            crate::test_util::GPU_DEADLINE,
            a_rung_tab_draws_a_speaker_on_top_and_in_the_sidebar_body,
        );
    }

    fn a_rung_tab_draws_a_speaker_on_top_and_in_the_sidebar_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let (w, h) = (640.0_f32, 400.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let colors = kelp_render::theme::Theme::dark().ui;
        let item = |title: &str, status| TabItem {
            title: title.into(),
            status,
            exited: false,
            bypass: false,
        };
        let model = TabBarModel {
            share: None,
            tabs: vec![item("~", None), item("make", Some(TabStatus::Bell))],
            active: 0,
            hovered: None,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        let top = layout(2, w, 0);
        let side = vertical(Rect::new(0.0, 0.0, 220.0, h), 0.0, 2, 0);
        for (what, l) in [("top", top), ("sidebar", side)] {
            let mut ui = UiList::new(renderer.text_measurer());
            build(&mut ui, &model, &l, &colors);
            let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(&mut ui);
                outcome = frame.present();
                if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            let (pw, _, px) = renderer.read_offscreen().unwrap();
            let r = l.tabs[1].status_icon();
            let (w, h) = ((r.w * scale) as u32, (r.h * scale) as u32);
            let count = |c: Rgba, columns: std::ops::Range<u32>| {
                let (x0, y0) = ((r.x * scale) as u32, (r.y * scale) as u32);
                (0..h)
                    .flat_map(|dy| columns.clone().map(move |dx| (dx, dy)))
                    .filter(|&(dx, dy)| {
                        let i = (((y0 + dy) * pw + x0 + dx) * 4) as usize;
                        Rgba::rgb(px[i], px[i + 1], px[i + 2]) == c
                    })
                    .count()
            };
            let (left, right) = (count(colors.text, 0..w / 2), count(colors.text, w / 2..w));
            assert!(left + right > 40, "{what}: no speaker in the text color");
            // 左半边是实心的喇叭，右半边只有一道声波：左右对称的图标（圆点）过不了。
            assert!(
                left > 2 * right,
                "{what}: {left} vs {right} is not a speaker"
            );
            assert_eq!(count(colors.text_dim, 0..w), 0, "{what}: drawn dim");
        }
    }

    /// tab 多到要平移、平移到最右：滚到红绿灯那一块下面的 tab 的分隔线被整排 tab 的 clip
    /// （`layout.area`）裁掉，那一块整段是栏的底色。左边那个 tab 整个滚出去、边界差一点到
    /// 整排 tab 的左边时，线取整后会落在露出区的第一列上，也不画。拖出窗口、原位收起的 tab
    /// 不算邻居：它左边那个挨着活动 tab 时不画线。
    #[test]
    fn top_separators_stay_in_the_tab_area() {
        crate::test_util::with_deadline(
            "top_separators_stay_in_the_tab_area_body",
            crate::test_util::GPU_DEADLINE,
            top_separators_stay_in_the_tab_area_body,
        );
    }

    fn top_separators_stay_in_the_tab_area_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let w = 640.0_f32;
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (H * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let colors = kelp_render::theme::Theme::dark().ui;
        let mut render = |l: &Layout, active: usize, hidden: Option<usize>| {
            let model = TabBarModel {
                share: None,
                tabs: (0..l.tabs.len())
                    .map(|i| TabItem {
                        title: format!("tab {i}"),
                        status: None,
                        exited: false,
                        bypass: false,
                    })
                    .collect(),
                active,
                hovered: None,
                dragging: None,
                morph: None,
                drop_slot: None,
                faded: None,
                hidden,
                floating: None,
                resizing_sidebar: false,
                renaming: None,
                collapsing_sidebar: false,
                sliding: false,
                groups: Vec::new(),
            };
            let mut ui = UiList::new(renderer.text_measurer());
            build(&mut ui, &model, l, &colors);
            let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(&mut ui);
                outcome = frame.present();
                if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            let (pw, _, px) = renderer.read_offscreen().unwrap();
            (pw, px)
        };
        let bar = Rect::new(0.0, 0.0, w, H);
        let blank = |pw: u32, px: &[u8], t: Rect| {
            separator_pixels(px, pw, scale, t)
                .iter()
                .all(|&p| p == colors.tab_bar_bg)
        };

        // 30 个 tab 平移到最右，左边让出 80 pt 给红绿灯。
        let (reserve, count) = (80.0, 30);
        let l = super::layout(bar, reserve, count, f32::MAX);
        assert_eq!(l.area.x, reserve);
        let (pw, px) = render(&l, count - 1, None);
        // 右边界落在红绿灯那一块里的 tab（都不活动，后面那个也不活动）。
        let hidden: Vec<Rect> = l.tabs[..count - 2]
            .iter()
            .map(|r| r.tab)
            .filter(|t| t.x + t.w > 0.0 && t.x + t.w < reserve)
            .collect();
        assert!(!hidden.is_empty(), "nothing scrolled under the buttons");
        for t in hidden {
            assert!(
                blank(pw, &px, t),
                "a separator outside the tab area at {}",
                t.x + t.w
            );
        }

        // 平移到第 5 个 tab 的右边界在露出区左边 0.2 pt：取整后是露出区的第一列。
        let edge = |l: &Layout| l.tabs[5].tab.x + l.tabs[5].tab.w;
        let start = super::layout(bar, reserve, count, 0.0);
        let l = super::layout(bar, reserve, count, edge(&start) - (reserve - 0.2));
        assert!((edge(&l) - (reserve - 0.2)).abs() < 1e-3, "{}", edge(&l));
        assert_eq!(((edge(&l) * scale).round()), reserve * scale);
        let (pw, px) = render(&l, count - 1, None);
        assert!(
            blank(pw, &px, l.tabs[5].tab),
            "a separator on the area's first column"
        );
        assert!(
            !blank(pw, &px, l.tabs[6].tab),
            "the next separator is drawn"
        );

        // 4 个 tab，第 1 个拖出了窗口、原位收起，第 2 个成了活动 tab：第 0 个和它挨着。
        let slotted = super::layout(bar, 0.0, 3, 0.0);
        let opening = crate::tabdrag::Opening {
            count: 4,
            out: Some(1),
            gap: None,
        };
        let l = crate::tabdrag::open_up(&slotted, opening);
        assert_eq!(l.tabs[1].tab.w, 0.0);
        assert_eq!(l.tabs[1].tab.x, l.tabs[2].tab.x);
        let (pw, px) = render(&l, 2, Some(1));
        assert!(
            blank(pw, &px, l.tabs[0].tab),
            "a separator against the active tab"
        );
        let l = super::layout(bar, 0.0, 4, 0.0);
        let (pw, px) = render(&l, 2, None);
        assert!(
            !blank(pw, &px, l.tabs[0].tab),
            "drawn when tab 1 is still there"
        );
    }

    /// 侧栏最窄（160 pt）时离屏画分组的侧栏：组里 tab 的标题缩进以后用省略号截断在右边那一格
    /// 前面，缩进那一段空着；组名截断在个数前面；跟着指针的那个 tab 也缩进。
    #[test]
    fn grouped_rows_render_at_the_narrowest_sidebar() {
        crate::test_util::with_deadline(
            "grouped_rows_render_at_the_narrowest_sidebar_body",
            crate::test_util::GPU_DEADLINE,
            grouped_rows_render_at_the_narrowest_sidebar_body,
        );
    }

    fn grouped_rows_render_at_the_narrowest_sidebar_body() {
        use Row::{Header, Tab};
        use kelp_render::{FrameOutcome, GpuContext, Renderer};
        use std::sync::Arc;

        let scale = 2.0;
        let (w, h) = (640.0_f32, 300.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let long = "W".repeat(40);
        let item = TabItem {
            title: long.clone(),
            status: None,
            exited: false,
            bypass: false,
        };
        let c = crate::chrome::layout(&crate::chrome::ChromeInput {
            width: w,
            height: h,
            placement: TabPlacement::Left,
            titlebar_height: H,
            fullscreen: false,
            buttons: Some(Rect::new(9.0, 9.0, 60.0, 14.0)),
            sidebar_width: crate::chrome::MIN_SIDEBAR,
            sidebar_collapsed: false,
            min_grid_width: 0.0,
            corner_items: CornerItems::NONE,
        });
        let rows = [Header(0), Tab(0), Tab(1)];
        let l = layout_for_rows(&c, Some(&rows), &[], 2, 0.0);
        assert_eq!(l.bar.w, crate::chrome::MIN_SIDEBAR);
        // 跟着指针的那个摆在最后一行下面的空地上。
        let last = l.tabs[1].tab;
        let floating = Rect::new(last.x, last.y + 2.0 * ROW_HEIGHT, last.w, ROW_HEIGHT);
        let model = TabBarModel {
            share: None,
            tabs: vec![item.clone(), item.clone()],
            active: 1,
            hovered: None,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: Some((item, floating)),
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: vec![GroupHeader {
                title: long,
                count: 12,
                collapsed: false,
                attention: false,
                folder: false,
                status: None,
                drop_target: false,
                fade: 1.0,
            }],
        };
        let colors = kelp_render::theme::Theme::dark().ui;
        let mut ui = UiList::new(renderer.text_measurer());
        build(&mut ui, &model, &l, &colors);
        let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
        for _ in 0..200 {
            let mut frame = renderer.begin_frame();
            frame.ui(&mut ui);
            outcome = frame.present();
            if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");

        let (pw, _, px) = renderer.read_offscreen().unwrap();
        let at = |x: u32, y: u32| {
            let i = ((y * pw + x) * 4) as usize;
            Rgba::rgb(px[i], px[i + 1], px[i + 2])
        };
        let pixels = |r: Rect| {
            let (x0, y0) = ((r.x * scale) as u32, (r.y * scale) as u32);
            let (cw, ch) = ((r.w * scale) as u32, (r.h * scale) as u32);
            (x0..x0 + cw)
                .flat_map(move |x| (y0..y0 + ch).map(move |y| (x, y)))
                .map(|(x, y)| (x, at(x, y)))
                .collect::<Vec<_>>()
        };
        let bg = colors.tab_bar_bg;
        let inked = |r: Rect| pixels(r).iter().filter(|(_, c)| *c != bg).count();
        // 最右边一列有墨迹的 x（逻辑 pt）。
        let right_ink = |r: Rect| {
            let x = pixels(r)
                .iter()
                .filter(|(_, c)| *c != bg)
                .map(|(x, _)| *x)
                .max();
            x.map(|x| (x + 1) as f32 / scale)
        };

        // tab 标题：标题前面那一段空着；截断的省略号画到标题区的末尾附近，不进右边那一格。
        let t = l.tabs[0];
        assert_eq!(t.title.x, 18.0);
        assert_eq!(
            inked(Rect::new(t.tab.x, t.tab.y, 18.0, t.tab.h)),
            0,
            "the indent is drawn on"
        );
        let end = t.title.x + t.title.w;
        let ink = right_ink(Rect::new(
            t.title.x,
            t.tab.y,
            t.slot.x + t.slot.w - t.title.x,
            t.tab.h,
        ))
        .unwrap();
        assert!(ink <= end && ink > end - 12.0, "{ink} vs {end}");

        // 组名（没有文件夹）：从图标那一格开始，截断在右边那一格前面，中间隔着 GAP。
        let r = l.headers[0];
        let rects = indented(r, l.inset);
        let name_x = r.x + HEADER_ICON_X - ICON / 2.0;
        let name_end = rects.slot.x - GAP;
        let ink = right_ink(Rect::new(name_x, r.y, name_end - name_x, r.h)).unwrap();
        assert!(
            ink > name_end - 12.0,
            "the name is cut short: {ink} vs {name_end}"
        );
        assert_eq!(
            inked(Rect::new(name_end, r.y, GAP - 0.5, r.h)),
            0,
            "the name runs into the slot"
        );

        // 跟着指针的 tab：活动 tab 的底色上，缩进那一段（标题平时开始的地方）没有字。
        let band = Rect::new(floating.x + 10.0, floating.y + 8.0, 6.0, floating.h - 16.0);
        let band = pixels(band);
        assert!(
            band.iter().all(|(_, c)| *c == band[0].1),
            "the floating tab's title is not indented"
        );
        assert_ne!(band[0].1, bg, "the floating tab is not drawn");
    }

    /// tab 在上方的组标签：宽度按 [`label_width`] 量（长组名到上限），文件夹画在最左边，收起的组
    /// 靠右画个数和最急的状态，长组名截在个数前面，悬停有底色。
    #[test]
    fn top_group_labels_render_offscreen() {
        crate::test_util::with_deadline(
            "top_group_labels_render_offscreen_body",
            crate::test_util::GPU_DEADLINE,
            top_group_labels_render_offscreen_body,
        );
    }

    fn top_group_labels_render_offscreen_body() {
        use std::sync::Arc;

        use Row::{Header, Tab};
        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let (w, h) = (900.0_f32, 120.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let header = |title: &str, count, collapsed, folder, status| GroupHeader {
            title: title.into(),
            count,
            collapsed,
            attention: false,
            folder,
            status,
            drop_target: false,
            fade: 1.0,
        };
        let groups = vec![
            header("kelp", 2, false, true, None),
            header("Working", 12, true, false, Some(TabStatus::Blocked(None))),
            header(&"W".repeat(40), 3, true, false, None),
            header("a", 5, false, false, None),
        ];
        let model = TabBarModel {
            share: None,
            tabs: (0..4)
                .map(|i| TabItem {
                    title: format!("tab {i}"),
                    status: None,
                    exited: false,
                    bypass: false,
                })
                .collect(),
            active: 1,
            hovered: Some(Hit::Header(2)),
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups,
        };
        let mut ui = UiList::new(renderer.text_measurer());
        let labels: Vec<f32> = model.groups.iter().map(|g| label_width(&ui, g)).collect();
        assert!(labels[0] > LABEL_MIN && labels[0] < LABEL_MAX, "{labels:?}");
        assert!(labels[1] > labels[0], "{labels:?}");
        assert_eq!(labels[2], LABEL_MAX);
        let c = top_chrome(Rect::new(0.0, 0.0, w, H), 80.0);
        // 收起的组里露出第 2 个 tab（行直接给，和活动 tab 无关），第 3 个藏起来。
        let rows = [
            Header(0),
            Tab(0),
            Tab(1),
            Header(1),
            Tab(2),
            Header(2),
            Header(3),
        ];
        let l = layout_for_rows(&c, Some(&rows), &labels, model.tabs.len(), 0.0);
        assert_eq!(l.headers.iter().map(|r| r.w).collect::<Vec<_>>(), labels);
        let colors = kelp_render::theme::Theme::dark().ui;
        build(&mut ui, &model, &l, &colors);

        let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
        for _ in 0..200 {
            let mut frame = renderer.begin_frame();
            frame.ui(&mut ui);
            outcome = frame.present();
            if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");

        let (pw, _, px) = renderer.read_offscreen().unwrap();
        let at = |x: f32, y: f32| {
            let (x, y) = ((x * scale) as u32, (y * scale) as u32);
            let i = ((y * pw + x) * 4) as usize;
            Rgba::rgb(px[i], px[i + 1], px[i + 2])
        };
        // `r`（逻辑 pt）里和 `under` 不同的物理像素有几个。
        let inked = |r: Rect, under: Rgba| {
            let (x0, y0) = ((r.x * scale) as u32, (r.y * scale) as u32);
            let (cw, ch) = ((r.w * scale) as u32, (r.h * scale) as u32);
            (x0..x0 + cw)
                .flat_map(|x| (y0..y0 + ch).map(move |y| (x, y)))
                .filter(|&(x, y)| {
                    let i = ((y * pw + x) * 4) as usize;
                    Rgba::rgb(px[i], px[i + 1], px[i + 2]) != under
                })
                .count()
        };
        let bg = colors.tab_bar_bg;
        let icon_at = |r: Rect, x: f32| Rect::new(x, r.y + (r.h - ICON) / 2.0, ICON, ICON);
        let mid = H / 2.0;

        // 文件夹在最左边，紧接着是组名；展开的组没有个数。
        let r = l.headers[0];
        assert!(inked(icon_at(r, r.x + PAD_X), bg) > 10, "no folder");
        let name = Rect::new(r.x + PAD_X + ICON + HEADER_GAP, r.y + 6.0, 8.0, r.h - 12.0);
        assert!(inked(name, bg) > 0, "no name after the folder");
        assert_eq!(at(r.x + 4.0, mid), bg, "not hovered");

        // 收起的组：最右边是最急的状态，它左边是个数，中间空着。
        let r = l.headers[1];
        let status = icon_at(r, r.x + r.w - PAD_X - ICON);
        assert!(inked(status, bg) > 10, "no status");
        // 上下各让 4 pt：栏底那条分隔线不算。
        let gap = Rect::new(status.x - GAP + 1.0, r.y + 4.0, GAP - 2.0, r.h - 8.0);
        assert_eq!(
            inked(gap, bg),
            0,
            "something between the count and the status"
        );
        let count = Rect::new(status.x - GAP - 12.0, r.y + 6.0, 12.0, r.h - 12.0);
        assert!(inked(count, bg) > 0, "no count");

        // 长组名截在个数前面：个数前面空出 GAP，组名不压上去。悬停时有底色。
        let r = l.headers[2];
        let hover = at(r.x + 4.0, mid);
        assert_ne!(hover, bg, "no hover background");
        let end = r.x + r.w - PAD_X;
        let count = Rect::new(end - 8.0, r.y + 6.0, 8.0, r.h - 12.0);
        assert!(inked(count, hover) > 0, "no count");
        // 个数最左边一列墨迹的 x（逻辑 pt）。
        let (x0, x1) = (((end - 8.0) * scale) as u32, (end * scale) as u32);
        let (y0, y1) = (
            ((r.y + 6.0) * scale) as u32,
            ((r.y + r.h - 6.0) * scale) as u32,
        );
        let digit = (x0..x1)
            .find(|&x| {
                (y0..y1).any(|y| {
                    let i = ((y * pw + x) * 4) as usize;
                    Rgba::rgb(px[i], px[i + 1], px[i + 2]) != hover
                })
            })
            .unwrap() as f32
            / scale;
        let gap = Rect::new(digit - GAP + 1.0, r.y + 4.0, GAP - 2.0, r.h - 8.0);
        assert_eq!(inked(gap, hover), 0, "the name runs into the count");
        let title = Rect::new(r.x + PAD_X, r.y + 6.0, 20.0, r.h - 12.0);
        assert!(inked(title, hover) > 0, "no name");

        // 展开的组不画个数：最窄的标签里组名后面空着。
        let r = l.headers[3];
        assert_eq!(r.w, LABEL_MIN);
        let after = Rect::new(
            r.x + PAD_X + 10.0,
            r.y + 6.0,
            r.w - 2.0 * PAD_X - 10.0,
            r.h - 12.0,
        );
        assert_eq!(inked(after, bg), 0, "a count on an expanded group");

        // 挨着活动 tab 的、后面隔着组标签的都不画分隔线，边界上整段是栏的底色：tab 0 的右边
        // 就是活动的 tab 1，tab 2 后面是第 2 组的标签。
        let blank = |t: Rect| separator_pixels(&px, pw, scale, t).iter().all(|&p| p == bg);
        assert!(blank(l.tabs[0].tab), "a separator next to the active tab");
        assert!(blank(l.tabs[2].tab), "a separator before a group label");
    }

    /// 离屏画分组的侧栏，看组标题：折叠箭头分展开和收起，Needs Attention 多一只手、标题往后挪，
    /// 不画个数，收起的组画最急的状态，悬停有底色，长标题截在右边那一格前面。
    #[test]
    fn group_headers_render_offscreen() {
        crate::test_util::with_deadline(
            "group_headers_render_offscreen_body",
            crate::test_util::GPU_DEADLINE,
            group_headers_render_offscreen_body,
        );
    }

    fn group_headers_render_offscreen_body() {
        use std::sync::Arc;

        use Row::{Header, Tab};
        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let (w, h) = (640.0_f32, 300.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let header = |title: &str, count, collapsed, attention, status| GroupHeader {
            title: title.into(),
            count,
            collapsed,
            attention,
            folder: false,
            status,
            drop_target: false,
            fade: 1.0,
        };
        let long = "W".repeat(40);
        let groups = vec![
            header("Working", 1, false, true, None),
            header("Working", 12, true, false, Some(TabStatus::Blocked(None))),
            header(&long, 3, true, false, None),
            header("Working", 1, false, false, None),
            // 淡入淡出（tab_slide）：透明的不画，半透明的画淡。
            GroupHeader {
                fade: 0.0,
                ..header("Working", 1, false, false, None)
            },
            GroupHeader {
                fade: 0.5,
                ..header("Working", 1, false, false, None)
            },
            GroupHeader {
                folder: true,
                ..header("Working", 1, false, false, None)
            },
        ];
        let model = TabBarModel {
            share: None,
            tabs: (0..4)
                .map(|i| TabItem {
                    title: format!("tab {i}"),
                    status: None,
                    exited: false,
                    bypass: false,
                })
                .collect(),
            active: 0,
            hovered: Some(Hit::Header(2)),
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups,
        };
        let c = chrome(TabPlacement::Left, w, h);
        let rows = [
            Header(0),
            Tab(0),
            Header(1),
            Header(2),
            Header(3),
            Header(4),
            Header(5),
            Header(6),
        ];
        let l = layout_for_rows(&c, Some(&rows), &[], model.tabs.len(), 0.0);
        let colors = kelp_render::theme::Theme::dark().ui;
        let mut ui = UiList::new(renderer.text_measurer());
        build(&mut ui, &model, &l, &colors);

        let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
        for _ in 0..200 {
            let mut frame = renderer.begin_frame();
            frame.ui(&mut ui);
            outcome = frame.present();
            if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");

        let (pw, _, px) = renderer.read_offscreen().unwrap();
        let at = |x: u32, y: u32| {
            let i = ((y * pw + x) * 4) as usize;
            Rgba::rgb(px[i], px[i + 1], px[i + 2])
        };
        // `r`（逻辑 pt）里的物理像素，按列从左到右。
        let pixels = |r: Rect| {
            let (x0, y0) = ((r.x * scale) as u32, (r.y * scale) as u32);
            let (cw, ch) = ((r.w * scale) as u32, (r.h * scale) as u32);
            (x0..x0 + cw)
                .flat_map(move |x| (y0..y0 + ch).map(move |y| (x, y)))
                .map(|(x, y)| (x, at(x, y)))
                .collect::<Vec<_>>()
        };
        let bg = colors.tab_bar_bg;
        let inked = |r: Rect| pixels(r).iter().filter(|(_, c)| *c != bg).count();
        // 最右边一列有墨迹（不是 `under` 这个底色）的 x（逻辑 pt）。
        let right_ink = |r: Rect, under: Rgba| {
            let x = pixels(r)
                .iter()
                .filter(|(_, c)| *c != under)
                .map(|(x, _)| *x)
                .max();
            x.map(|x| (x + 1) as f32 / scale)
        };
        let row = |g: usize| indented(l.headers[g], l.inset);
        let icon_at = |g: usize, cx: f32, size: f32| {
            let r = l.headers[g];
            Rect::new(
                r.x + cx - size / 2.0,
                r.y + HEADER_MID - size / 2.0,
                size,
                size,
            )
        };
        let chevron = |g: usize| icon_at(g, HEADER_CHEVRON_X, CHEVRON);
        let hand = |g: usize| icon_at(g, HEADER_ICON_X, ICON);
        // 有图标时组名从 HEADER_TEXT_X 开始，没有时从图标那一格开始。
        let icon_shift = HEADER_TEXT_X - (HEADER_ICON_X - ICON / 2.0);

        // 箭头：都画了，展开和收起的不一样。
        for g in 0..4 {
            assert!(inked(chevron(g)) > 10, "group {g}: no chevron");
        }
        assert_eq!(pixels(chevron(0)), pixels(chevron(3)));
        assert_ne!(
            pixels(chevron(0)),
            pixels(chevron(1)),
            "collapsed looks expanded"
        );

        // 淡入淡出：透明的一点墨迹都没有；半透明的画了，但比不透明的淡。
        // 最右边是侧栏的分隔线，不算。
        let r = l.headers[4];
        let inside = Rect::new(r.x, r.y, r.w - 2.0, r.h);
        assert_eq!(inked(inside), 0, "a transparent header is drawn");
        assert!(inked(chevron(5)) > 10, "a half-faded header is not drawn");
        assert_ne!(pixels(chevron(5)), pixels(chevron(3)), "not faded");

        // 手：画在箭头后面，同一个标题往后挪（icon_shift）。
        assert!(inked(hand(0)) > 10, "no hand");
        assert_ne!(
            pixels(hand(0)),
            pixels(hand(3)),
            "the hand looks like the title"
        );
        let title_end = |g: usize| {
            let r = row(g).title;
            right_ink(Rect::new(r.x, r.y, r.w - 30.0, r.h), bg).unwrap()
        };
        let shift = title_end(0) - title_end(3);
        assert!(
            (shift - icon_shift).abs() <= 1.0,
            "the title moved {shift} pt"
        );
        // 文件夹：画在手的位置，样子不同；组名一样往后挪。
        assert!(inked(hand(6)) > 10, "no folder");
        assert_ne!(
            pixels(hand(6)),
            pixels(hand(0)),
            "the folder looks like the hand"
        );
        let shift = title_end(6) - title_end(3);
        assert!(
            (shift - icon_shift).abs() <= 1.0,
            "the folder's title moved {shift} pt"
        );

        // 节标题：头部下面那一行左边写着字，从组标题箭头的位置开始，墨迹停在分组按钮左边；
        // 分组按钮的图标画在这一行的右端。
        let s = l.section;
        let label = Rect::new(s.x, s.y, l.group.x - s.x, s.h);
        assert!(inked(label) > 20, "no section title");
        let start = Rect::new(s.x, s.y, tab_rects(s).title.x - s.x, s.h);
        assert_eq!(
            inked(start),
            0,
            "the section title starts left of the chevrons"
        );
        let end = right_ink(label, bg).unwrap();
        assert!(
            end <= l.group.x - GAP,
            "the section title runs into the button: {end}"
        );
        assert!(inked(l.group) > 10, "no group button");

        // 不画个数：短组名后面到右边那一格之间空着，一位数、两位数都一样。
        for g in [0, 1, 3] {
            let s = row(g).slot;
            assert_eq!(
                inked(Rect::new(s.x - 30.0, s.y, 30.0, s.h)),
                0,
                "group {g}: a count is drawn"
            );
        }

        // 收起的组在右边那一格画最急的状态；展开的不画。
        assert!(
            pixels(row(1).slot)
                .iter()
                .any(|(_, c)| *c == colors.status_blocked),
            "a collapsed group shows no status"
        );
        assert_eq!(inked(row(0).slot), 0, "expanded groups show no status");
        assert_eq!(inked(row(3).slot), 0);

        // 悬停的组有底色，别的没有。看底色里、文字下面的一点。
        let below_text = |g: usize| {
            let b = tab_background(&l, l.headers[g]);
            (
                ((b.x + 3.0) * scale) as u32,
                ((b.y + b.h - 2.0) * scale) as u32,
            )
        };
        let (x, y) = below_text(2);
        assert_eq!(at(x, y), colors.tab_hover_bg);
        let (x, y) = below_text(3);
        assert_eq!(at(x, y), bg);

        // 长标题截在右边那一格前面，中间留着 GAP 那条缝。
        let s = row(2).slot;
        let hover_bg = colors.tab_hover_bg;
        let gap = Rect::new(s.x - GAP, s.y, GAP, s.h);
        let ink_on_hover = pixels(gap).iter().filter(|(_, c)| *c != hover_bg).count();
        assert_eq!(ink_on_hover, 0, "the title runs into the slot");
        let end = Rect::new(s.x - GAP - 12.0, s.y, 12.0, s.h);
        let title_ink = pixels(end).iter().filter(|(_, c)| *c != hover_bg).count();
        assert!(title_ink > 10, "the title stops short of the slot");
    }

    /// 落脚点的虚线框用 text_dim：每个自带主题在聚焦和失焦的 chrome 底色上都要看得清。
    /// WCAG 对非文字的界面元素要求 3:1。
    #[test]
    fn drop_slot_outline_is_visible_in_every_builtin_theme() {
        let lum = |c: Rgba| {
            let f = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
        };
        let contrast = |a: Rgba, b: Rgba| {
            let (x, y) = (lum(a), lum(b));
            (x.max(y) + 0.05) / (x.min(y) + 0.05)
        };
        for (name, src) in kelp_render::theme::builtin_themes() {
            let (theme, _) =
                kelp_render::theme::Theme::from_toml(src, &Default::default()).unwrap();
            let ui = &theme.ui;
            for (state, bg) in [
                ("focused", ui.tab_bar_bg),
                ("inactive", ui.chrome_inactive_bg),
            ] {
                let c = contrast(ui.text_dim, bg);
                assert!(c >= 3.0, "{name}, {state}: {c:.2}");
            }
        }
    }

    #[test]
    fn dashes_fill_the_edge_with_even_gaps() {
        assert!(dashes(0.0).is_empty());
        assert!(dashes(f32::NAN).is_empty());
        assert_eq!(dashes(2.0), [(0.0, 2.0)]);
        for len in [12.0_f32, 50.0, 187.5] {
            let d = dashes(len);
            let (start, dash) = *d.last().unwrap();
            assert!((start + dash - len).abs() < 1e-3, "{len}: ends at the edge");
            for w in d.windows(2) {
                assert!((w[1].0 - w[0].0 - w[0].1 - SLOT_GAP).abs() < 1e-3);
            }
            assert!(
                dash > SLOT_DASH * 0.5 && dash < SLOT_DASH * 1.6,
                "{len}: {dash}"
            );
        }
    }

    /// 离屏画拖放的提示：被拖出去的 tab 画淡，标题的墨少三成以上（文字按 sRGB 混合，不和不透明度
    /// 成正比），别的 tab 不变；收起的 tab 不画。滑动中变窄的 tab 里的东西（活动 tab 的关闭按钮）
    /// 不画出它的格子。跟着指针的 tab 画成活动 tab 的样子。
    #[test]
    fn drop_marks_render_offscreen() {
        crate::test_util::with_deadline(
            "drop_marks_render_offscreen_body",
            crate::test_util::GPU_DEADLINE,
            drop_marks_render_offscreen_body,
        );
    }

    fn drop_marks_render_offscreen_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let (w, h) = (640.0_f32, 60.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let item = |title: &str| TabItem {
            title: title.into(),
            status: None,
            exited: false,
            bypass: false,
        };
        let l = layout(4, w, 0);
        let mut model = TabBarModel {
            share: None,
            tabs: vec![item("one"), item("two"), item("three"), item("four")],
            active: 0,
            hovered: None,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        let colors = kelp_render::theme::Theme::dark().ui;
        let mut render = |model: &TabBarModel, l: &Layout| {
            let mut ui = UiList::new(renderer.text_measurer());
            build(&mut ui, model, l, &colors);
            let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(&mut ui);
                outcome = frame.present();
                if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            renderer.read_offscreen().unwrap()
        };
        let (pw, _, plain) = render(&model, &l);
        let px = |buf: &[u8], x: f32, y: f32| {
            let i = (((y * scale) as u32 * pw + (x * scale) as u32) * 4) as usize;
            Rgba::rgb(buf[i], buf[i + 1], buf[i + 2])
        };
        let ink = |buf: &[u8], r: Rect| {
            let bg = colors.tab_bar_bg;
            let (x0, y0) = ((r.x * scale) as u32, (r.y * scale) as u32);
            let (x1, y1) = (((r.x + r.w) * scale) as u32, ((r.y + r.h) * scale) as u32);
            (y0..y1)
                .flat_map(|y| (x0..x1).map(move |x| ((y * pw + x) * 4) as usize))
                .map(|i| {
                    let d = |c: u8, b: u8| u64::from(c.abs_diff(b));
                    d(buf[i], bg.r) + d(buf[i + 1], bg.g) + d(buf[i + 2], bg.b)
                })
                .sum::<u64>()
        };

        let (_, _, blank) = render(
            &TabBarModel {
                tabs: Vec::new(),
                ..model.clone()
            },
            &l,
        );
        model.hidden = Some(1);
        let (_, _, hidden) = render(&model, &l);
        let two = l.tabs[1].title;
        assert!(ink(&plain, two) > ink(&blank, two));
        assert_eq!(
            ink(&hidden, two),
            ink(&blank, two),
            "a collapsed tab is not drawn"
        );
        let three = l.tabs[2].title;
        assert_eq!(ink(&hidden, three), ink(&plain, three));

        model.hidden = None;
        model.active = 1;
        model.hovered = Some(Hit::Tab(1));
        let (_, _, active) = render(&model, &l);
        let mut narrow = l.clone();
        narrow.tabs[1] = tab_rects(Rect::new(l.tabs[1].tab.x, 0.0, 20.0, l.tabs[1].tab.h));
        let (_, _, narrowed) = render(&model, &narrow);
        let one = l.tabs[0].tab;
        assert_eq!(
            ink(&narrowed, one),
            ink(&active, one),
            "the close button stays inside the narrow tab"
        );
        model.active = 0;
        model.hovered = None;
        model.faded = Some(1);
        let (_, _, dim) = render(&model, &l);
        let (before, after) = (ink(&plain, two), ink(&dim, two));
        assert!(before > 0 && after * 10 < before * 7, "{before} -> {after}");
        assert_eq!(ink(&dim, three), ink(&plain, three), "only the dragged tab");

        // 系统拖动经过时跟着指针的 tab：画成活动 tab 的样子（底色和活动 tab 一样，有标题），盖在
        // 别的 tab 上面。
        model.faded = None;
        let t = l.tabs[2].tab;
        let at = Rect::new(t.x + 30.0, t.y, t.w, t.h);
        model.floating = Some((item("dragged"), at));
        let (_, _, floating) = render(&model, &l);
        let corner = |t: Rect| {
            let bg = tab_background(&l, t);
            (bg.x + TAB_RADIUS + 1.0, bg.y + 1.5)
        };
        let (fx, fy) = corner(at);
        let (ax, ay) = corner(l.tabs[0].tab);
        assert_eq!(
            px(&floating, fx, fy),
            px(&plain, ax, ay),
            "the active tab's fill"
        );
        assert_ne!(px(&floating, fx, fy), px(&plain, fx, fy));
        let title = tab_rects(at).title;
        assert_ne!(ink(&floating, title), ink(&plain, title), "it has a title");
        let one = l.tabs[0].tab;
        assert_eq!(
            ink(&floating, one),
            ink(&plain, one),
            "the rest is untouched"
        );
    }

    /// 离屏画拖动中的 tab 栏：落脚那一格画出虚线框（有线段也有间隔），别的地方和不画框时
    /// 一个像素都不差。
    #[test]
    fn drop_slot_renders_offscreen() {
        crate::test_util::with_deadline(
            "drop_slot_renders_offscreen_body",
            crate::test_util::GPU_DEADLINE,
            drop_slot_renders_offscreen_body,
        );
    }

    fn drop_slot_renders_offscreen_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        use crate::tabdrag::TabDrag;

        let scale = 2.0;
        let (w, h) = (640.0_f32, 60.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let item = |title: &str| TabItem {
            title: title.into(),
            status: None,
            exited: false,
            bypass: false,
        };
        let l = layout(4, w, 1);
        // 抓住第 1 个 tab 的中间往右拖，中点越过第 3 格的起点。
        let t1 = l.tabs[1].tab;
        let mut drag = TabDrag::press(&l, 1, t1.x + t1.w / 2.0, H / 2.0);
        drag.moved(l.tabs[3].tab.x + 10.0, H / 2.0);
        assert_eq!(drag.drop_slot(&l), Some(3));
        let arranged = drag.arrange(&l, Rect::new(0.0, 0.0, w, 400.0), std::time::Instant::now());
        let slot = l.tabs[3].tab;
        let mut model = TabBarModel {
            share: None,
            tabs: vec![item("one"), item("two"), item("three"), item("four")],
            active: 1,
            hovered: None,
            dragging: Some(1),
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        for colors in [
            kelp_render::theme::Theme::dark().ui,
            kelp_render::theme::Theme::light().ui,
        ] {
            let mut render = |model: &TabBarModel| {
                let mut ui = UiList::new(renderer.text_measurer());
                build(&mut ui, model, &arranged, &colors);
                let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
                for _ in 0..200 {
                    let mut frame = renderer.begin_frame();
                    frame.ui(&mut ui);
                    outcome = frame.present();
                    if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
                renderer.read_offscreen().unwrap()
            };
            model.drop_slot = None;
            let (pw, _, plain) = render(&model);
            model.drop_slot = Some(slot);
            let (_, _, marked) = render(&model);

            let px = |buf: &[u8], x: u32, y: u32| {
                let i = ((y * pw + x) * 4) as usize;
                Rgba::rgb(buf[i], buf[i + 1], buf[i + 2])
            };
            // 拖动时不画分隔线：第 2、3 个都不活动，第 2 个的右边界没有被拖的 tab 盖住，整段是
            // 空隙的底色。
            let t2 = arranged.tabs[2].tab;
            let dragged = arranged.tabs[1].tab;
            let edge = t2.x + t2.w;
            assert!(
                edge < dragged.x || edge > dragged.x + dragged.w,
                "{t2:?} {dragged:?}"
            );
            assert!(
                separator_pixels(&plain, pw, scale, t2)
                    .iter()
                    .all(|&p| p == colors.tab_bar_bg),
                "a separator while dragging"
            );
            // 框画在 tab 底色的矩形上（逻辑 pt → 物理像素）。
            let bg = tab_background(&l, slot);
            let (x0, y0) = ((bg.x * scale) as u32, (bg.y * scale) as u32);
            let (x1, y1) = (
                ((bg.x + bg.w) * scale) as u32,
                ((bg.y + bg.h) * scale) as u32,
            );
            let mut changed = 0;
            for y in 0..(h * scale) as u32 {
                for x in 0..pw {
                    if px(&plain, x, y) != px(&marked, x, y) {
                        assert!(
                            (x0..x1).contains(&x) && (y0..y1).contains(&y),
                            "pixel ({x}, {y}) outside the slot changed"
                        );
                        changed += 1;
                    }
                }
            }
            assert!(changed > 0, "no outline drawn");
            // 被拖的 tab 从左边盖住这一格的一大半，上边靠右的一段露在外面：那里既有线段又有
            // 间隔，就是虚线。
            let row = y0;
            let from_x = ((bg.x + bg.w / 2.0) * scale) as u32;
            let to_x = ((bg.x + bg.w - TAB_RADIUS) * scale) as u32;
            let (mut ink, mut gap) = (0, 0);
            for x in from_x..to_x {
                if px(&marked, x, row) == colors.text_dim {
                    ink += 1;
                } else if px(&marked, x, row) == colors.tab_bar_bg {
                    gap += 1;
                }
            }
            assert!(ink > 0 && gap > 0, "dashed: {ink} inked, {gap} gaps");
        }
    }

    /// 离屏画变着形的 tab：长出 tab 栏的部分照样画出来（不裁在露出区里）；进度到 1 时底色铺满整个
    /// 矩形，0 时和平时一样留着 tab 底色的边距。
    #[test]
    fn a_morphing_tab_draws_past_the_bar_offscreen() {
        crate::test_util::with_deadline(
            "a_morphing_tab_draws_past_the_bar_offscreen_body",
            crate::test_util::GPU_DEADLINE,
            a_morphing_tab_draws_past_the_bar_offscreen_body,
        );
    }

    fn a_morphing_tab_draws_past_the_bar_offscreen_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0_f32;
        let (w, h) = (640.0_f32, 120.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let item = |title: &str| TabItem {
            title: title.into(),
            status: None,
            exited: false,
            bypass: false,
        };
        let l = layout(3, w, 1);
        // 第 1 个 tab 变到一半大，下半截在 tab 栏下面。
        let shape = Rect::new(100.0, 20.0, 200.0, 80.0);
        let red = renderer.create_ui_image(2, 2, [255, 0, 0, 255].repeat(4));
        let mut arranged = l.clone();
        arranged.tabs[1] = tab_rects(shape);
        let mut model = TabBarModel {
            share: None,
            tabs: vec![item("one"), item("two"), item("three")],
            active: 1,
            hovered: None,
            dragging: Some(1),
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        let colors = kelp_render::theme::Theme::dark().ui;
        let mut render = |model: &TabBarModel, arranged: &Layout| {
            let mut ui = UiList::new(renderer.text_measurer());
            // 白底：黑色的阴影落在默认的黑色清屏色上看不出来。build 会先清空，这里直接画 chrome。
            ui.rect(
                Rect::new(0.0, 0.0, w, h),
                RectStyle {
                    fill: Some(Rgba::rgb(255, 255, 255)),
                    border: None,
                    radius: 0.0,
                },
            );
            build_chrome(&mut ui, model, arranged, &colors);
            let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(&mut ui);
                outcome = frame.present();
                if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            renderer.read_offscreen().unwrap()
        };
        let (pw, _, clipped) = render(&model, &arranged);
        let morph = |t: f32| Morph {
            index: 1,
            t,
            image: None,
            backdrop: Rgba::rgb(0, 0, 0),
        };
        model.morph = Some(morph(0.0));
        let (_, _, start) = render(&model, &arranged);
        model.morph = Some(morph(1.0));
        let (_, _, end) = render(&model, &arranged);
        // 在栏里（进度 0）：变形和平时画这个 tab 一模一样，被拖的 tab 只画一次（画两遍时字的
        // 抗锯齿边会叠深）。
        model.morph = None;
        let (_, _, plain) = render(&model, &l);
        model.morph = Some(morph(0.0));
        let (_, _, once) = render(&model, &l);
        assert!(plain == once, "the dragged tab is drawn twice");
        model.morph = Some(morph(1.0));
        let px = |buf: &[u8], x: f32, y: f32| {
            let i = (((y * scale) as u32 * pw + (x * scale) as u32) * 4) as usize;
            Rgba::rgb(buf[i], buf[i + 1], buf[i + 2])
        };
        let below = (200.0, H + 30.0);
        assert_ne!(
            px(&end, below.0, below.1),
            px(&clipped, below.0, below.1),
            "drawn below the bar"
        );
        let fill = Rgba::rgb(
            colors.tab_active_bg.r,
            colors.tab_active_bg.g,
            colors.tab_active_bg.b,
        );
        assert_eq!(px(&end, below.0, below.1), fill);
        // 左边缘里面 1 pt：平时是 tab 底色的边距，变完是底色。
        let edge = (shape.x + 1.0, shape.y + shape.h / 2.0);
        assert_eq!(px(&end, edge.0, edge.1), fill, "full bleed at 1");
        assert_ne!(px(&start, edge.0, edge.1), fill, "inset at 0");
        let outside = (shape.x + shape.w + 20.0, H + 30.0);
        assert_eq!(
            px(&end, outside.0, outside.1),
            px(&clipped, outside.0, outside.1),
            "nothing else changes"
        );
        // 阴影落在下边外面，按进度变深：0 时没有。
        let under = (shape.x + shape.w / 2.0, shape.y + shape.h + 4.0);
        assert_ne!(
            px(&end, under.0, under.1),
            px(&clipped, under.0, under.1),
            "a shadow below"
        );
        assert_eq!(
            px(&start, under.0, under.1),
            px(&clipped, under.0, under.1),
            "no shadow at 0"
        );
        // 有缩略图：到 1 时图铺满（这里是纯红的 2×2），标题淡没了。
        model.morph = Some(Morph {
            image: Some(red.clone()),
            ..morph(1.0)
        });
        let (_, _, image) = render(&model, &arranged);
        // 到一半：图半透明，底下的底色透出来。
        model.morph = Some(Morph {
            image: Some(red.clone()),
            ..morph(0.5)
        });
        let (_, _, half) = render(&model, &arranged);
        let mid = (shape.x + shape.w / 2.0, shape.y + shape.h / 2.0);
        assert_ne!(px(&half, mid.0, mid.1), Rgba::rgb(255, 0, 0), "fading in");
        // 到 1：圆角以内整块都是图，标题没画。
        let inner = (MORPH_IMAGE_RADIUS * scale) as u32;
        let (x0, y0) = ((shape.x * scale) as u32, (shape.y * scale) as u32);
        let (x1, y1) = (
            ((shape.x + shape.w) * scale) as u32,
            ((shape.y + shape.h) * scale) as u32,
        );
        for y in y0 + inner..y1 - inner {
            for x in x0 + inner..x1 - inner {
                let i = ((y * pw + x) * 4) as usize;
                assert_eq!(&image[i..i + 3], &[255, 0, 0], "no title at ({x}, {y})");
            }
        }
    }

    /// 变形到一半：有缩略图时底色混到终端背景、圆角变大、图淡入、标题在前一半淡出，阴影按进度
    /// 变深；没有缩略图时只有矩形和阴影在变。
    #[test]
    fn a_half_morphed_tab_blends_toward_the_thumbnail() {
        let l = layout(3, 640.0, 1);
        let rects = tab_rects(Rect::new(100.0, 20.0, 200.0, 80.0));
        let colors = kelp_render::theme::Theme::dark().ui;
        let blue = Rgba::rgb(0, 0, 255);
        let style = |t: f32, image: bool| morph_style(&l, &rects, t, image, blue, &colors);
        let half = style(0.5, true);
        assert_eq!(half.fill, mix(colors.tab_active_bg, blue, 0.5));
        assert_ne!(half.fill, blue);
        assert_eq!(half.radius, (TAB_RADIUS + MORPH_IMAGE_RADIUS) / 2.0);
        assert_eq!(half.image, 0.5);
        assert_eq!(half.title, 0.0, "gone by halfway");
        assert_eq!(half.shadow.map(|s| s.color.a), Some(40));
        let quarter = style(0.25, true);
        assert_eq!(quarter.title, 0.5);
        assert_eq!(quarter.shadow.map(|s| s.color.a), Some(20));
        let start = style(0.0, true);
        assert_eq!(start.shadow, None);
        assert_eq!(start.fill, colors.tab_active_bg);
        assert_eq!(start.title, 1.0);

        let plain = style(0.5, false);
        assert_eq!(plain.fill, colors.tab_active_bg);
        assert_eq!(plain.radius, TAB_RADIUS);
        assert_eq!(plain.image, 0.0);
        assert_eq!(plain.title, 1.0);
        assert_eq!(plain.bg, half.bg);
        assert_eq!(plain.shadow, half.shadow);
    }

    /// 右边那一格：平时画状态，指针在这个 tab 上（`Hit::Tab` 或 `Hit::Close`）时换成 ×，活动
    /// tab 也一样；指针在 × 上时 × 有方框。拖 tab、tab 在滑的时候照旧画状态（kelp-10 定）。
    #[test]
    fn hovering_a_tab_swaps_its_status_for_the_close_button() {
        crate::test_util::with_deadline(
            "hovering_a_tab_swaps_its_status_for_the_close_button_body",
            crate::test_util::GPU_DEADLINE,
            hovering_a_tab_swaps_its_status_for_the_close_button_body,
        );
    }

    fn hovering_a_tab_swaps_its_status_for_the_close_button_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let w = 400.0_f32;
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (H * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let item = |title: &str| TabItem {
            title: title.into(),
            status: Some(TabStatus::Blocked(None)),
            exited: false,
            bypass: false,
        };
        let l = layout(2, w, 0);
        let colors = kelp_render::theme::Theme::dark().ui;
        // 第 i 个 tab 的那一格画的是什么："status"（蓝点）、"close"（×）、"close+box"（× 和悬停
        // 方框），都不是时是 "empty"。
        let mut shown = |hovered: Option<Hit>, dragging: Option<usize>, sliding: bool| {
            let model = TabBarModel {
                share: None,
                tabs: vec![item("claude"), item("codex")],
                active: 0,
                hovered,
                dragging,
                morph: None,
                drop_slot: None,
                faded: None,
                hidden: None,
                floating: None,
                resizing_sidebar: false,
                renaming: None,
                collapsing_sidebar: false,
                sliding,
                groups: Vec::new(),
            };
            let mut ui = UiList::new(renderer.text_measurer());
            build(&mut ui, &model, &l, &colors);
            let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(&mut ui);
                outcome = frame.present();
                if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            let (pw, _, px) = renderer.read_offscreen().unwrap();
            let at = |x: f32, y: f32| {
                let i = (((y * scale) as u32 * pw + (x * scale) as u32) * 4) as usize;
                Rgba::rgb(px[i], px[i + 1], px[i + 2])
            };
            let backgrounds = [
                colors.tab_bar_bg,
                colors.tab_active_bg,
                colors.tab_hover_bg,
                colors.close_hover_bg,
            ];
            [0, 1].map(|i| {
                let s = l.tabs[i].slot;
                let center = at(s.x + s.w / 2.0, s.y + s.h / 2.0);
                // blocked 的手是线条，看格子里有没有它的颜色。
                let hand = (0..(s.h * scale) as u32).any(|dy| {
                    (0..(s.w * scale) as u32).any(|dx| {
                        at(s.x + dx as f32 / scale, s.y + dy as f32 / scale)
                            == colors.status_blocked
                    })
                });
                if hand {
                    "status"
                } else if backgrounds.contains(&center) {
                    "empty"
                } else if at(s.x + s.w / 2.0, s.y + 1.0) == colors.close_hover_bg {
                    // 方框有圆角，看的是上边缘的中点（× 画不到那里）。
                    "close+box"
                } else {
                    "close"
                }
            })
        };
        assert_eq!(shown(None, None, false), ["status", "status"]);
        assert_eq!(shown(Some(Hit::Tab(0)), None, false), ["close", "status"]);
        assert_eq!(shown(Some(Hit::Tab(1)), None, false), ["status", "close"]);
        assert_eq!(
            shown(Some(Hit::Close(1)), None, false),
            ["status", "close+box"]
        );
        assert_eq!(shown(Some(Hit::Tab(1)), None, true), ["status", "status"]);
        assert_eq!(
            shown(Some(Hit::Tab(1)), Some(0), false),
            ["status", "status"]
        );
    }

    /// 就地改名时那个 tab 的标题不画（输入框盖在上面），关闭按钮和别的 tab 照画。
    #[test]
    fn the_tab_being_renamed_has_no_title() {
        crate::test_util::with_deadline(
            "the_tab_being_renamed_has_no_title_body",
            crate::test_util::GPU_DEADLINE,
            the_tab_being_renamed_has_no_title_body,
        );
    }

    fn the_tab_being_renamed_has_no_title_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let w = 400.0_f32;
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (H * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let item = |title: &str| TabItem {
            title: title.into(),
            status: None,
            exited: false,
            bypass: false,
        };
        let l = layout(2, w, 0);
        let colors = kelp_render::theme::Theme::dark().ui;
        // 一块矩形里有几种颜色（底色、活动 tab 的底色和它的圆角边）。`first` 是第一个 tab 的标题。
        let mut colors_in = |first: &str, renaming: Option<usize>, r: Rect| {
            let model = TabBarModel {
                share: None,
                tabs: vec![item(first), item("claude")],
                active: 0,
                // 指针在改名的 tab 上：× 照画。
                hovered: Some(Hit::Tab(0)),
                dragging: None,
                morph: None,
                drop_slot: None,
                faded: None,
                hidden: None,
                floating: None,
                resizing_sidebar: false,
                renaming,
                collapsing_sidebar: false,
                sliding: false,
                groups: Vec::new(),
            };
            let mut ui = UiList::new(renderer.text_measurer());
            build(&mut ui, &model, &l, &colors);
            let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(&mut ui);
                outcome = frame.present();
                if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            let (pw, _, px) = renderer.read_offscreen().unwrap();
            let mut seen = std::collections::HashSet::new();
            for y in (r.y * scale) as u32..((r.y + r.h) * scale) as u32 {
                for x in (r.x * scale) as u32..((r.x + r.w) * scale) as u32 {
                    let i = ((y * pw + x) * 4) as usize;
                    seen.insert([px[i], px[i + 1], px[i + 2]]);
                }
            }
            seen.len()
        };
        let (title, close, other) = (l.tabs[0].title, l.tabs[0].slot, l.tabs[1].title);
        // 改名时标题那一块和标题为空时一样：只剩底色。
        let blank = colors_in("", None, title);
        assert!(colors_in("kelp", None, title) > blank, "the title is drawn");
        assert_eq!(
            colors_in("kelp", Some(0), title),
            blank,
            "no title while renaming"
        );
        assert!(
            colors_in("kelp", Some(0), close) > 1,
            "the close button stays"
        );
        assert!(
            colors_in("kelp", Some(0), other) > 1,
            "other tabs keep their titles"
        );
    }

    /// 后台 tab 处于 working 时，按 app 的等待策略跑几秒，spinner 要一直往前转。模拟真实
    /// 循环里 present 之后过一会儿才在 about_to_wait 读 `next_wakeup`：那时动画的时间点
    /// 可能已经过去了。
    #[test]
    fn working_spinner_keeps_advancing_for_seconds() {
        crate::test_util::with_deadline(
            "working_spinner_keeps_advancing_for_seconds_body",
            crate::test_util::GPU_DEADLINE,
            working_spinner_keeps_advancing_for_seconds_body,
        );
    }

    fn working_spinner_keeps_advancing_for_seconds_body() {
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use kelp_render::{GpuContext, Renderer};

        let scale = 2.0;
        let w = 400.0_f32;
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (H * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let model = TabBarModel {
            share: None,
            tabs: vec![
                TabItem {
                    title: "shell".into(),
                    status: None,
                    exited: false,
                    bypass: false,
                },
                TabItem {
                    title: "claude".into(),
                    status: Some(TabStatus::Working),
                    exited: false,
                    bypass: false,
                },
            ],
            active: 0,
            hovered: None,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        let l = layout(model.tabs.len(), w, model.active);
        let colors = kelp_render::theme::Theme::dark().ui;
        let mut ui = UiList::new(renderer.text_measurer());
        build(&mut ui, &model, &l, &colors);

        let icon = l.tabs[1].status_icon();
        let spinner_pixels = |renderer: &Renderer| -> Vec<u8> {
            let (pw, _, px) = renderer.read_offscreen().unwrap();
            let mut out = Vec::new();
            for y in (icon.y * scale) as u32..((icon.y + icon.h) * scale) as u32 {
                for x in (icon.x * scale) as u32..((icon.x + icon.w) * scale) as u32 {
                    let i = ((y * pw + x) * 4) as usize;
                    out.extend_from_slice(&px[i..i + 3]);
                }
            }
            out
        };

        // 按帧数跑，不按墙钟：机器忙时一帧可能远超 130 ms，按时间算会凑不够帧数。每帧之间
        // 至少隔 130 ms，16 帧就至少是 2 秒。总时长由 with_deadline 兜底。
        const FRAMES: usize = 16;
        let mut distinct = std::collections::HashSet::new();
        for frames in 0..FRAMES {
            let mut frame = renderer.begin_frame();
            frame.ui(&mut ui);
            frame.present();
            distinct.insert(spinner_pixels(&renderer));
            // 真实循环里 present 和 about_to_wait 之间还要处理别的事件。故意等过一格（1/8 s），
            // 让读到的动画时间点一定已经过去：这正是 spinner 停住的情况。
            std::thread::sleep(Duration::from_millis(130));
            match crate::frame::wake_plan(false, renderer.next_wakeup(), None, Instant::now()) {
                crate::frame::Wake::At(t) => {
                    std::thread::sleep(t.saturating_duration_since(Instant::now()))
                }
                crate::frame::Wake::Now => {}
                crate::frame::Wake::Wait => panic!("spinner stopped after {} frames", frames + 1),
            }
        }
        // 每一帧之后都还要求下一次唤醒（上面没有 panic），画面也确实在变。
        assert!(
            distinct.len() >= 4,
            "spinner did not move: {} distinct images",
            distinct.len()
        );
    }

    #[test]
    fn agent_status_glyphs_are_stripped_from_titles() {
        assert_eq!(display_title("⠋ fix the parser"), "fix the parser");
        assert_eq!(display_title("✳ Claude Code"), "Claude Code");
        // Claude Code 2.1.304 起工作时的两帧。
        assert_eq!(display_title("◐ Fix the parser"), "Fix the parser");
        assert_eq!(display_title("◑ Fix the parser"), "Fix the parser");
        // 只去掉开头的，标题中间的照留。
        assert_eq!(display_title("a ◐ b"), "a ◐ b");
        assert_eq!(display_title("~/src/kelp"), "~/src/kelp");
        assert_eq!(display_title("  "), "");
        // 控制字符、bidi 控制符去掉，长度有上限。
        assert_eq!(display_title("a\u{202E}b\u{7}c\u{2066}"), "abc");
        assert_eq!(
            display_title(&"x".repeat(1000)).chars().count(),
            MAX_TITLE_CHARS
        );
    }

    #[test]
    fn the_slot_mirrors_the_title() {
        for tab in [
            Rect::new(100.0, 0.0, 200.0, 32.0),
            Rect::new(SIDE_INSET, 40.0, 220.0, ROW_HEIGHT),
        ] {
            let r = tab_rects(tab);
            // 右边那一格离 tab 右缘和标题离左缘一样远。
            assert_eq!(r.tab.x + r.tab.w - (r.slot.x + r.slot.w), PAD_X);
            assert_eq!(r.title.x - r.tab.x, PAD_X);
            // 那一格竖直居中，状态图标在它正中间。
            let mid = |r: Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
            assert_eq!(mid(r.slot).1, mid(r.tab).1);
            assert_eq!(mid(r.status_icon()), mid(r.slot));
        }
    }

    /// 侧栏展开或折叠的 chrome，窗口 `width`×640，网格至少 300 宽。
    fn side_chrome(placement: TabPlacement, width: f32, collapsed: bool) -> Chrome {
        crate::chrome::layout(&crate::chrome::ChromeInput {
            width,
            height: 640.0,
            placement,
            titlebar_height: H,
            fullscreen: false,
            buttons: Some(Rect::new(9.0, 9.0, 60.0, 14.0)),
            sidebar_width: crate::chrome::DEFAULT_SIDEBAR,
            sidebar_collapsed: collapsed,
            min_grid_width: 300.0,
            corner_items: CornerItems::NONE,
        })
    }

    /// 侧栏滑进滑出的中途，开关和 "+" 跟着侧栏走，走到折叠时的位置就停住：两端和展开、折叠
    /// 时的位置一样，中间一路单调，不会当场出现或消失。
    #[test]
    fn header_buttons_ride_the_sidebar_and_park() {
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let (open, shut) = (
                side_chrome(placement, 1000.0, false),
                side_chrome(placement, 1000.0, true),
            );
            let (open_l, shut_l) = (layout_for(&open, 3, 0.0), layout_for(&shut, 3, 0.0));
            let at = |shown: f32| {
                let c = crate::chrome::sliding(&shut, &open, &shut, shown, 2.0);
                let l = layout_for(&c, 3, 0.0);
                (l.toggle, l.plus)
            };
            assert_eq!(at(1.0), (open_l.toggle, open_l.plus), "{placement:?}");
            assert_eq!(at(0.0), (shut_l.toggle, shut_l.plus), "{placement:?}");
            // 分组按钮只在展开、停稳时有，滑动中一直不出现，点不到。
            assert!(open_l.group.w > 0.0, "{placement:?}");
            assert_eq!(shut_l.group.w, 0.0, "{placement:?}");
            for k in 1..20 {
                let c = crate::chrome::sliding(&shut, &open, &shut, k as f32 / 20.0, 2.0);
                let l = layout_for(&c, 3, 0.0);
                assert_eq!(l.group.w, 0.0, "{placement:?} {k}");
                let (gx, gy) = center(open_l.group);
                assert_ne!(hit(&l, gx, gy), Some(Hit::GroupMenu), "{placement:?} {k}");
            }
            let mut last = at(1.0).0.x;
            for k in (0..=20).rev() {
                let (toggle, plus) = at(k as f32 / 20.0);
                assert!(toggle.w > 0.0 && plus.w > 0.0, "{placement:?} {k}");
                assert_eq!(plus.x - toggle.x, BUTTON_W + BUTTON_GAP);
                let moved = toggle.x - last;
                match placement {
                    TabPlacement::Left => assert!(moved <= 0.0, "{k}: {moved}"),
                    _ => assert!(moved >= 0.0, "{k}: {moved}"),
                }
                last = toggle.x;
            }
            // 中途已经停住：侧栏还露着一点，按钮已经在折叠时的位置。
            assert_eq!(at(0.1), at(0.0), "{placement:?}");
        }
    }

    const LIGHTS: Rect = Rect {
        x: 9.0,
        y: 9.0,
        w: 60.0,
        h: 14.0,
    };

    fn button(x: f32) -> Rect {
        Rect::new(x, (H - BUTTON_H) / 2.0, BUTTON_W, BUTTON_H)
    }

    fn center(r: Rect) -> (f32, f32) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    /// 原型的四种状态（`docs/research/sidebar-collapse.html`）：展开时开关和加号在侧栏头部靠
    /// 终端那一端；折叠后在网格上方那一条里，左侧布局紧跟红绿灯，右侧布局在最右端。
    #[test]
    fn header_buttons_in_the_four_states() {
        let step = BUTTON_W + BUTTON_GAP;
        let reserve = 69.0 + crate::chrome::BUTTONS_GAP;
        let cases = [
            (
                TabPlacement::Left,
                false,
                220.0 - BUTTON_INSET - BUTTON_W - step,
            ),
            (TabPlacement::Left, true, reserve),
            (TabPlacement::Right, false, 780.0 + BUTTON_INSET),
            (
                TabPlacement::Right,
                true,
                1000.0 - BUTTON_INSET_STRIP - BUTTON_W - step,
            ),
        ];
        for (placement, collapsed, x) in cases {
            let what = format!("{placement:?} collapsed={collapsed}");
            let c = side_chrome(placement, 1000.0, collapsed);
            let l = layout_for(&c, 3, 0.0);
            assert_eq!(l.toggle, button(x), "{what}");
            assert_eq!(l.plus, button(x + step), "{what}");
            assert_eq!(l.collapsed, collapsed, "{what}");
            assert_eq!(l.right, placement == TabPlacement::Right, "{what}");
            // 分组按钮在头部下面节标题那一行的右端，和头部右端的按钮对齐。折叠时没有。
            match collapsed {
                false => {
                    let b = l.bar;
                    let gx = b.x + b.w - BUTTON_INSET - BUTTON_W;
                    let gy = H + SECTION_HEIGHT - BUTTON_H;
                    assert_eq!(l.section, Rect::new(b.x, H, b.w, SECTION_HEIGHT), "{what}");
                    assert_eq!(l.group, Rect::new(gx, gy, BUTTON_W, BUTTON_H), "{what}");
                    let (cx, cy) = center(l.group);
                    assert_eq!(hit(&l, cx, cy), Some(Hit::GroupMenu), "{what}");
                    assert!(!c.in_drag(cx, cy), "{what}: not in the drag region");
                    assert_eq!(overlap(l.group, LIGHTS), 0.0, "{what}");
                    assert_eq!(
                        tooltip_at(&l, &[], CornerTips::default(), Some((cx, cy))),
                        Some(GROUP_TABS_TOOLTIP),
                        "{what}"
                    );
                }
                true => assert_eq!(l.group.w, 0.0, "{what}"),
            }
            // 开关和加号都点得到；加号在折叠后不在栏里，也照样命中
            let (tx, ty) = center(l.toggle);
            assert_eq!(hit(&l, tx, ty), Some(Hit::SidebarToggle), "{what}");
            let (px, py) = center(l.plus);
            assert_eq!(hit(&l, px, py), Some(Hit::Plus), "{what}");
            // 按钮都在拖动区那一条里（头部或网格上方那一条），不压红绿灯
            assert!(c.in_drag(tx, ty) && c.in_drag(px, py), "{what}");
            assert_eq!(overlap(l.toggle, LIGHTS) + overlap(l.plus, LIGHTS), 0.0);
            // 分隔条：展开时有，折叠时没有
            let grip = c.sidebar.unwrap().grip;
            assert_eq!(l.grip, grip.unwrap_or_default(), "{what}");
            if let Some(g) = grip {
                let (gx, gy) = center(g);
                assert_eq!(hit(&l, gx, gy), Some(Hit::Grip), "{what}");
                // 分隔条往侧栏里伸 8 pt，和靠它那个按钮的边上 3 pt 重叠：那里点的是按钮
                let button = if placement == TabPlacement::Left {
                    (l.plus, Hit::Plus)
                } else {
                    (l.toggle, Hit::SidebarToggle)
                };
                let shared = overlap(g, button.0);
                assert_eq!(shared, 3.0 * BUTTON_H, "{what}");
                let x = if placement == TabPlacement::Left {
                    g.x + 0.5
                } else {
                    g.x + g.w - 0.5
                };
                assert_eq!(hit(&l, x, py), Some(button.1), "{what}");
                assert_eq!(hit(&l, x, H + 50.0), Some(Hit::Grip), "{what}");
            }
        }
        // 折叠后 tab 一个也点不到
        let l = layout_for(&side_chrome(TabPlacement::Left, 1000.0, true), 3, 0.0);
        assert_eq!(hit(&l, 2.0, H + 5.0), None);
        // 上方布局没有开关
        let top = layout_for(&chrome(TabPlacement::Top, 1000.0, 640.0), 3, 0.0);
        assert_eq!(top.toggle.w, 0.0);
        assert_eq!(top.group.w, 0.0);
        assert_eq!(top.plus.w, PLUS_WIDTH);
        for x in (0..1000).map(|x| x as f32 + 0.5) {
            assert_ne!(hit(&top, x, H / 2.0), Some(Hit::GroupMenu), "{x}");
        }
    }

    /// 侧栏再窄，分组按钮也在：它在节标题那一行的右端，不和头部的开关、加号抢地方。头部的
    /// 开关和加号照旧靠右，红绿灯右边放得下。
    #[test]
    fn narrow_sidebars_keep_the_group_button() {
        // 左侧布局：侧栏宽 = 窗口 - 300。
        for window in [472.0, 460.0, 441.0] {
            let c = side_chrome(TabPlacement::Left, window, false);
            let l = layout_for(&c, 2, 0.0);
            let what = format!("left, sidebar {}", c.tab_strip.w);
            assert!(l.toggle.w > 0.0 && l.plus.w > 0.0, "{what}");
            assert_eq!(l.plus.x + l.plus.w, c.tab_strip.w - BUTTON_INSET, "{what}");
            assert_eq!(l.plus.x - l.toggle.x, BUTTON_W + BUTTON_GAP, "{what}");
            assert_eq!(l.group.w, BUTTON_W, "{what}");
            assert_eq!(
                l.group.x + l.group.w,
                c.tab_strip.w - BUTTON_INSET,
                "{what}"
            );
            let (cx, cy) = (l.group.x + l.group.w / 2.0, l.group.y + l.group.h / 2.0);
            assert_eq!(hit(&l, cx, cy), Some(Hit::GroupMenu), "{what}");
            assert_eq!(
                tooltip_at(&l, &[], CornerTips::default(), Some((cx, cy))),
                Some(GROUP_TABS_TOOLTIP),
                "{what}"
            );
        }
        // 右侧布局最窄时也一样。
        let c = side_chrome(TabPlacement::Right, 396.0, false);
        assert_eq!(c.tab_strip.w, 96.0);
        let l = layout_for(&c, 2, 0.0);
        assert!(l.toggle.w > 0.0 && l.plus.w > 0.0 && l.group.w > 0.0);
        assert_eq!(
            l.group.x + l.group.w,
            c.tab_strip.x + c.tab_strip.w - BUTTON_INSET
        );
        // 窄到连一个按钮都放不下时不画、点不到，也不伸出侧栏。
        let bar = Rect::new(0.0, 0.0, BUTTON_W + 2.0 * BUTTON_INSET - 1.0, 300.0);
        let l = layout_rows(bar, H, 0.0, &[Row::Tab(0)], 1, 0.0);
        assert_eq!(l.group.w, 0.0);
    }

    fn overlap(a: Rect, b: Rect) -> f32 {
        let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
        let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
        w.max(0.0) * h.max(0.0)
    }

    /// 窗口窄、放不下两个按钮时先藏加号，再窄连开关一起藏；藏起来的点不到，也不压红绿灯。
    #[test]
    fn narrow_headers_hide_the_plus_before_the_toggle() {
        let shown = |l: &Layout| (l.toggle.w > 0.0, l.plus.w > 0.0);
        // 展开的左侧栏，宽度 = 窗口 - 300（不窄于 96）：红绿灯右边 77 起，右边留 6
        for (window, want) in [
            (441.0, (true, true)),
            (440.0, (true, false)),
            (411.0, (true, false)),
            (410.0, (false, false)),
            (396.0, (false, false)),
        ] {
            let c = side_chrome(TabPlacement::Left, window, false);
            let l = layout_for(&c, 2, 0.0);
            assert_eq!(shown(&l), want, "left, sidebar {}", c.tab_strip.w);
            let last = if l.plus.w > 0.0 { l.plus } else { l.toggle };
            if last.w > 0.0 {
                assert_eq!(last.x + last.w, c.tab_strip.w - BUTTON_INSET);
            }
        }
        // 折叠：左侧布局在红绿灯右边排，右侧布局排在最右端、不越过红绿灯
        for (placement, window, want) in [
            (TabPlacement::Left, 135.0, (true, true)),
            (TabPlacement::Left, 134.0, (true, false)),
            (TabPlacement::Left, 104.0, (false, false)),
            (TabPlacement::Right, 143.0, (true, true)),
            (TabPlacement::Right, 142.0, (true, false)),
            (TabPlacement::Right, 112.0, (false, false)),
        ] {
            let c = side_chrome(placement, window, true);
            let l = layout_for(&c, 2, 0.0);
            assert_eq!(shown(&l), want, "{placement:?} {window}");
            for r in [l.toggle, l.plus] {
                assert!(
                    r.x >= 69.0 && r.x + r.w <= window,
                    "{placement:?} {window}: {r:?}"
                );
            }
            // 藏起来的按钮点不到：整条里扫一遍
            for x in (0..window as usize).map(|x| x as f32 + 0.5) {
                if l.toggle.w == 0.0 {
                    assert_ne!(hit(&l, x, H / 2.0), Some(Hit::SidebarToggle));
                }
                if l.plus.w == 0.0 {
                    assert_ne!(hit(&l, x, H / 2.0), Some(Hit::Plus));
                }
            }
        }
    }

    #[test]
    fn sidebar_tooltip_says_what_the_toggle_will_do() {
        let open = layout_for(&side_chrome(TabPlacement::Left, 1000.0, false), 2, 0.0);
        let shut = layout_for(&side_chrome(TabPlacement::Left, 1000.0, true), 2, 0.0);
        assert_eq!(
            tooltip_at(&open, &[], CornerTips::default(), Some(center(open.toggle))),
            Some(HIDE_SIDEBAR_TOOLTIP)
        );
        assert_eq!(
            tooltip_at(&shut, &[], CornerTips::default(), Some(center(shut.toggle))),
            Some(SHOW_SIDEBAR_TOOLTIP)
        );
        assert_eq!(
            tooltip_at(&open, &[], CornerTips::default(), Some(center(open.plus))),
            None
        );
        assert_eq!(tooltip_at(&open, &[], CornerTips::default(), None), None);
    }

    /// 离屏画侧栏的四种状态，逐项看像素：展开时侧栏有底色、分隔线、开关和加号；折叠后侧栏
    /// 不画，网格上方那一条除了两个按钮都是终端背景；开关图标的竖条在侧栏那一边；悬停开关有
    /// 底色，悬停或拖分隔条时分隔线加深。
    #[test]
    fn sidebar_states_render_offscreen() {
        crate::test_util::with_deadline(
            "sidebar_states_render_offscreen_body",
            crate::test_util::GPU_DEADLINE,
            sidebar_states_render_offscreen_body,
        );
    }

    fn sidebar_states_render_offscreen_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let (w, h) = (640.0_f32, 240.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        renderer.set_theme(kelp_render::theme::Theme::light());
        let colors = renderer.theme().ui.clone();
        let term_bg = renderer.theme().terminal.bg;
        let term_bg = Rgba::rgb(term_bg.r, term_bg.g, term_bg.b);
        assert_ne!(term_bg, colors.tab_bar_bg);
        assert_ne!(colors.text_dim, colors.separator);
        let item = |title: &str| TabItem {
            title: title.into(),
            status: None,
            exited: false,
            bypass: false,
        };
        let model = TabBarModel {
            share: None,
            tabs: vec![item("~/src/kelp"), item("claude")],
            active: 0,
            hovered: None,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        let mut render = |l: &Layout,
                          hovered: Option<Hit>,
                          resizing_sidebar: bool,
                          collapsing,
                          colors: &UiColors| {
            let model = TabBarModel {
                hovered,
                resizing_sidebar,
                collapsing_sidebar: collapsing,
                sliding: false,
                ..model.clone()
            };
            let mut ui = UiList::new(renderer.text_measurer());
            build(&mut ui, &model, l, colors);
            let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(&mut ui);
                outcome = frame.present();
                if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            renderer.read_offscreen().unwrap()
        };
        let side_chrome = |placement, collapsed| {
            crate::chrome::layout(&crate::chrome::ChromeInput {
                width: w,
                height: h,
                placement,
                titlebar_height: H,
                fullscreen: false,
                buttons: Some(LIGHTS),
                sidebar_width: crate::chrome::DEFAULT_SIDEBAR,
                sidebar_collapsed: collapsed,
                min_grid_width: 0.0,
                corner_items: CornerItems::NONE,
            })
        };
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            for collapsed in [false, true] {
                let what = format!("{placement:?} collapsed={collapsed}");
                let c = side_chrome(placement, collapsed);
                let l = layout_for(&c, model.tabs.len(), 0.0);
                let (pw, _, px) = render(&l, None, false, false, &colors);
                let at = |x: f32, y: f32| {
                    let i = (((y * scale) as u32 * pw + (x * scale) as u32) * 4) as usize;
                    Rgba::rgb(px[i], px[i + 1], px[i + 2])
                };
                // 按钮格子里有多少像素不是 `bg`
                let inked = |r: Rect, bg: Rgba| {
                    let (x0, y0) = ((r.x * scale) as u32, (r.y * scale) as u32);
                    let (x1, y1) = (((r.x + r.w) * scale) as u32, ((r.y + r.h) * scale) as u32);
                    (y0..y1)
                        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                        .filter(|&(x, y)| {
                            let i = ((y * pw + x) * 4) as usize;
                            Rgba::rgb(px[i], px[i + 1], px[i + 2]) != bg
                        })
                        .count()
                };
                let bg = if collapsed {
                    term_bg
                } else {
                    colors.tab_bar_bg
                };
                assert!(inked(l.toggle, bg) > 20, "{what}: toggle not drawn");
                assert!(inked(l.plus, bg) > 20, "{what}: plus not drawn");
                // 开关图标的竖条在侧栏那一边：图标方框左右两半，侧栏那一半的墨多
                let icon = centered(l.toggle, SIDEBAR_ICON_W, SIDEBAR_ICON_H);
                let half = SIDEBAR_ICON_W / 2.0;
                let left_half = inked(Rect::new(icon.x, icon.y, half, icon.h), bg);
                let right_half = inked(Rect::new(icon.x + half, icon.y, half, icon.h), bg);
                assert_eq!(
                    right_half > left_half,
                    placement == TabPlacement::Right,
                    "{what}: {left_half} vs {right_half}"
                );
                if collapsed {
                    // 侧栏不画：原来侧栏的地方、网格上方那一条（按钮以外）都是终端背景
                    let strip = c.title_strip.unwrap();
                    let side_x = if placement == TabPlacement::Left {
                        4.0
                    } else {
                        w - 4.0
                    };
                    assert_eq!(at(side_x, 150.0), term_bg, "{what}");
                    for x in [
                        strip.x + 2.0,
                        strip.x + strip.w / 2.0,
                        strip.x + strip.w - 2.0,
                    ] {
                        assert_eq!(at(x, 3.0), term_bg, "{what} at {x}");
                    }
                    assert_eq!(inked(Rect::new(0.0, H, w, h - H), term_bg), 0, "{what}");
                } else {
                    let bar = l.bar;
                    assert_eq!(
                        at(bar.x + bar.w / 2.0, h - 4.0),
                        colors.tab_bar_bg,
                        "{what}"
                    );
                    assert_eq!(at(l.border.x + 0.25, 150.0), colors.separator, "{what}");
                    // 待收起：开关、加号、tab 都压暗（离底色的差距少一大半），tab 列表正中出现
                    // 放大的开关图标。
                    let (_, _, dim) = render(&l, None, true, true, &colors);
                    let ink = |img: &[u8], r: Rect| {
                        let bg = colors.tab_bar_bg;
                        let (x0, y0) = ((r.x * scale) as u32, (r.y * scale) as u32);
                        let (x1, y1) = (((r.x + r.w) * scale) as u32, ((r.y + r.h) * scale) as u32);
                        (y0..y1)
                            .flat_map(|y| (x0..x1).map(move |x| ((y * pw + x) * 4) as usize))
                            .map(|i| {
                                let d = |c: u8, b: u8| u64::from(c.abs_diff(b));
                                d(img[i], bg.r) + d(img[i + 1], bg.g) + d(img[i + 2], bg.b)
                            })
                            .sum::<u64>()
                    };
                    assert!(l.group.w > 0.0, "{what}");
                    for r in [l.toggle, l.plus, l.group, l.tabs[1].title] {
                        let (before, after) = (ink(&px, r), ink(&dim, r));
                        assert!(
                            before > 0 && after * 2 < before,
                            "{what}: {before} -> {after}"
                        );
                    }
                    let hint = collapse_hint_rect(&l);
                    assert_eq!(ink(&px, hint), 0, "{what}: hint area is empty");
                    assert!(ink(&dim, hint) > 0, "{what}: hint not drawn");
                    // 提示图标在 tab 列表那一块的正中，比开关图标大：有墨的列跨过的宽度超过开关
                    // 图标的 1.5 倍。
                    let (area, center) = (l.area, |r: Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0));
                    let (dx, dy) = (
                        center(hint).0 - center(area).0,
                        center(hint).1 - center(area).1,
                    );
                    assert!(dx.abs() < 0.5 && dy.abs() < 0.5, "{what}: {dx}, {dy}");
                    let inked_cols = (0..(hint.w * scale) as u32)
                        .filter(|&c| {
                            let col =
                                Rect::new(hint.x + c as f32 / scale, hint.y, 1.0 / scale, hint.h);
                            ink(&dim, col) > 0
                        })
                        .collect::<Vec<_>>();
                    let span = (inked_cols.last().unwrap() - inked_cols[0] + 1) as f32 / scale;
                    assert!(
                        span > SIDEBAR_ICON_W * 1.5,
                        "{what}: hint is {span} pt wide"
                    );
                    // 提示图标本身不变淡：最深的像素和悬停时的开关图标（同样是 text 色）差不多深。
                    let peak = |img: &[u8], r: Rect| {
                        let bg = colors.tab_bar_bg;
                        let (x0, y0) = ((r.x * scale) as u32, (r.y * scale) as u32);
                        let (x1, y1) = (((r.x + r.w) * scale) as u32, ((r.y + r.h) * scale) as u32);
                        (y0..y1)
                            .flat_map(|y| (x0..x1).map(move |x| ((y * pw + x) * 4) as usize))
                            .map(|i| {
                                let d = |c: u8, b: u8| u32::from(c.abs_diff(b));
                                d(img[i], bg.r) + d(img[i + 1], bg.g) + d(img[i + 2], bg.b)
                            })
                            .max()
                            .unwrap_or(0)
                    };
                    let (_, _, lit) = render(&l, Some(Hit::SidebarToggle), false, false, &colors);
                    let (strong, plain) = (peak(&dim, hint), peak(&lit, l.toggle));
                    assert!(
                        strong * 10 >= plain * 9,
                        "{what}: hint {strong} vs toggle {plain}"
                    );
                    // 悬停分组按钮：角上是悬停底色，图标比不悬停时深（text_dim 换成 text）
                    let (_, _, hot) = render(&l, Some(Hit::GroupMenu), false, false, &colors);
                    let g = l.group;
                    let i = ((((g.y + g.h / 2.0) * scale) as u32 * pw
                        + ((g.x + 2.0) * scale) as u32)
                        * 4) as usize;
                    assert_eq!(
                        Rgba::rgb(hot[i], hot[i + 1], hot[i + 2]),
                        colors.tab_hover_bg,
                        "{what}"
                    );
                    let icon = centered(g, ICON, ICON);
                    assert!(peak(&hot, icon) > peak(&px, icon), "{what}");
                    // 悬停在分隔条上、拖动时：分隔线加深；别的地方不变
                    for (hovered, resizing) in [(Some(Hit::Grip), false), (None, true)] {
                        let (_, _, hot) = render(&l, hovered, resizing, false, &colors);
                        let i =
                            ((150 * scale as u32 * pw + (l.border.x * scale) as u32) * 4) as usize;
                        assert_eq!(Rgba::rgb(hot[i], hot[i + 1], hot[i + 2]), colors.text_dim);
                    }
                }
                // 悬停开关：按钮的角上是悬停底色
                let (_, _, hot) = render(&l, Some(Hit::SidebarToggle), false, false, &colors);
                let t = l.toggle;
                let i = ((((t.y + t.h / 2.0) * scale) as u32 * pw + ((t.x + 2.0) * scale) as u32)
                    * 4) as usize;
                assert_eq!(
                    Rgba::rgb(hot[i], hot[i + 1], hot[i + 2]),
                    colors.tab_hover_bg,
                    "{what}"
                );
            }
        }
    }

    /// 角落里有重启按钮的布局（`chrome::layout`，1000×640，红绿灯在 9..69，侧栏 220）。
    fn corner_chrome(placement: TabPlacement, collapsed: bool) -> Chrome {
        corner_chrome_with(placement, collapsed, CornerItems::RESTART)
    }

    /// 同 [`corner_chrome`]，角落里是 `items`。
    fn corner_chrome_with(placement: TabPlacement, collapsed: bool, items: CornerItems) -> Chrome {
        crate::chrome::layout(&crate::chrome::ChromeInput {
            width: 1000.0,
            height: 640.0,
            placement,
            titlebar_height: H,
            fullscreen: false,
            buttons: Some(Rect::new(9.0, 9.0, 60.0, 14.0)),
            sidebar_width: 220.0,
            sidebar_collapsed: collapsed,
            min_grid_width: 0.0,
            corner_items: items,
        })
    }

    /// 共享图标在角落最右，和只有重启按钮时重启按钮的位置一样；两个都在时重启按钮在它左边，隔一个
    /// [`BUTTON_GAP`]，共享图标不挪。点它是 Corner(Share)，两个按钮之间的空隙什么也不是。侧栏折叠
    /// 时没有。tab 在上方时 tab 和加号在两个按钮左边结束。
    #[test]
    fn the_share_button_sits_rightmost_in_the_corner() {
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            let lone = layout_for(&corner_chrome(placement, false), 3, 0.0).restart;
            let only = layout_for(
                &corner_chrome_with(placement, false, CornerItems::SHARE),
                3,
                0.0,
            );
            assert_eq!(only.share, lone, "{placement:?}");
            assert_eq!(only.restart.w, 0.0, "{placement:?}");
            let c = corner_chrome_with(placement, false, CornerItems::BOTH);
            let both = layout_for(&c, 40, f32::MAX);
            assert_eq!(both.share, lone, "{placement:?}");
            assert_eq!(
                both.restart,
                Rect {
                    x: lone.x - BUTTON_GAP - BUTTON_W,
                    ..lone
                },
                "{placement:?}"
            );
            let (x, y) = center(both.share);
            assert_eq!(hit(&both, x, y), Some(Hit::Corner(CornerItem::Share)));
            let (rx, ry) = center(both.restart);
            assert_eq!(hit(&both, rx, ry), Some(Hit::Corner(CornerItem::Restart)));
            let between = both.restart.x + both.restart.w + BUTTON_GAP / 2.0;
            assert_eq!(hit(&both, between, y), None, "{placement:?}");
            if placement == TabPlacement::Top {
                assert!(c.corner.x <= both.restart.x, "{c:?}");
                for r in [both.area, both.plus, both.tabs[39].tab] {
                    assert!(r.x + r.w <= c.corner.x, "{r:?}");
                }
            } else {
                let shut = corner_chrome_with(placement, true, CornerItems::BOTH);
                let l = layout_for(&shut, 3, 0.0);
                assert_eq!((l.share.w, l.restart.w), (0.0, 0.0), "{placement:?}");
            }
        }
    }

    /// 共享图标上是调用方给的那句（按共享的状态算的），重启按钮上还是重启的那句，按钮以外没有。
    #[test]
    fn the_share_button_has_its_tooltip() {
        for placement in [TabPlacement::Top, TabPlacement::Left] {
            let l = layout_for(
                &corner_chrome_with(placement, false, CornerItems::BOTH),
                2,
                0.0,
            );
            let tips = [None, None];
            let corner = CornerTips {
                restart: Some("restart"),
                share: Some("share"),
            };
            let at = |r: Rect| Some(center(r));
            assert_eq!(tooltip_at(&l, &tips, corner, at(l.share)), Some("share"));
            assert_eq!(
                tooltip_at(&l, &tips, corner, at(l.restart)),
                Some("restart")
            );
            let none = CornerTips::default();
            assert_eq!(tooltip_at(&l, &tips, none, at(l.share)), None);
            let beside = Some((l.share.x - 1.0, center(l.share).1));
            assert_eq!(tooltip_at(&l, &tips, corner, beside), None);
        }
    }

    /// 两个按钮都在时，侧栏再窄也都在侧栏里，不叠在一起。
    #[test]
    fn both_corner_buttons_stay_inside_a_tiny_sidebar() {
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            for width in [20.0, 60.0, 95.5, 96.0, 120.0, 400.0] {
                let c = crate::chrome::layout(&crate::chrome::ChromeInput {
                    width,
                    min_grid_width: 300.0,
                    corner_items: CornerItems::BOTH,
                    ..corner_input(placement)
                });
                let l = layout_for(&c, 2, 0.0);
                let s = c.tab_strip;
                let what = format!(
                    "{placement:?} {width}: {:?} {:?} in {s:?}",
                    l.restart, l.share
                );
                assert_eq!(l.restart.w > 0.0, l.share.w > 0.0, "{what}");
                if l.share.w > 0.0 {
                    assert!(l.restart.x >= s.x, "{what}");
                    assert!(l.share.x + l.share.w <= s.x + s.w, "{what}");
                    assert!(l.restart.x + l.restart.w < l.share.x, "{what}");
                }
            }
        }
    }

    /// tab 在上方：tab、加号和露出区在角落左边结束，tab 多到要平移、平移到底也一样；底色和底边的
    /// 线还是整条。重启按钮在角落里靠右，点它是 Corner(Restart)；角落里按钮以外的地方是拖动区。
    /// 没有角落时 tab 一直排到加号贴着窗口右边。
    #[test]
    fn top_tabs_end_before_the_corner() {
        let c = corner_chrome(TabPlacement::Top, false);
        assert_eq!(c.corner, Rect::new(962.0, 0.0, 38.0, H));
        for count in [1, 3, 40] {
            let l = layout_for(&c, count, f32::MAX);
            assert_eq!((l.bar, l.corner), (c.tab_strip, c.corner), "{count}");
            assert_eq!(l.border, Rect::new(0.0, H - 1.0, 1000.0, 1.0), "{count}");
            assert!(l.plus.w > 0.0, "{count}");
            for r in [l.area, l.plus, l.tabs[count - 1].tab] {
                assert!(r.x + r.w <= c.corner.x, "{count}: {r:?}");
            }
            assert_eq!(
                l.restart,
                Rect::new(964.0, 4.0, BUTTON_W, BUTTON_H),
                "{count}"
            );
            let (x, y) = center(l.restart);
            assert_eq!(hit(&l, x, y), Some(Hit::Corner(CornerItem::Restart)));
            assert_eq!(hit(&l, l.restart.x + l.restart.w + 2.0, y), None);
            assert_eq!(hit(&l, l.corner.x + 0.5, y), None);
            assert_eq!(hit(&l, x, 1.0), None);
        }
        let full = layout_for(
            &top_chrome(Rect::new(0.0, 0.0, 1000.0, H), 77.0),
            40,
            f32::MAX,
        );
        assert_eq!(full.plus.x + full.plus.w, 1000.0);
        assert_eq!(full.restart.w, 0.0);
        assert_eq!(hit(&full, 980.0, 16.0), Some(Hit::Plus));
    }

    /// 窗口窄到角落左边放不下加号时加号先藏（还有 ⌘T），重启按钮还在。
    #[test]
    fn the_plus_hides_before_the_corner() {
        let c = crate::chrome::layout(&crate::chrome::ChromeInput {
            width: 77.0 + 38.0 + 20.0,
            ..crate::chrome::ChromeInput {
                corner_items: CornerItems::RESTART,
                ..corner_input(TabPlacement::Top)
            }
        });
        let l = layout_for(&c, 2, 0.0);
        assert_eq!(l.plus.w, 0.0);
        assert_eq!(l.restart.w, BUTTON_W);
        assert!(l.area.x + l.area.w <= c.corner.x);
    }

    fn corner_input(placement: TabPlacement) -> crate::chrome::ChromeInput {
        crate::chrome::ChromeInput {
            width: 1000.0,
            height: 640.0,
            placement,
            titlebar_height: H,
            fullscreen: false,
            buttons: Some(Rect::new(9.0, 9.0, 60.0, 14.0)),
            sidebar_width: 220.0,
            sidebar_collapsed: false,
            min_grid_width: 0.0,
            corner_items: CornerItems::RESTART,
        }
    }

    /// 侧栏：tab 列表在 footer 上面结束，平移到底时最后一个 tab 贴着 footer 的上沿；底色、分隔线
    /// 还是整条侧栏。重启按钮在 footer 里靠右，footer 的其余地方点了什么也不是（不拖窗口：footer
    /// 不在拖动区里）。侧栏折叠时没有按钮。
    #[test]
    fn sidebar_rows_end_above_the_footer() {
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let c = corner_chrome(placement, false);
            let f = c.corner;
            assert_eq!((f.y, f.h), (612.0, 28.0), "{placement:?}");
            let l = layout_for(&c, 40, f32::MAX);
            assert_eq!((l.bar, l.corner), (c.tab_strip, f), "{placement:?}");
            assert_eq!(l.border.h, 640.0, "{placement:?}");
            assert_eq!(l.area.y + l.area.h, f.y, "{placement:?}");
            let last = l.tabs[39].tab;
            assert_eq!(last.y + last.h, f.y, "{placement:?}");
            let shown = layout_for(&c, 40, reveal(&c, 40, 39, 0.0)).tabs[39].tab;
            assert_eq!(shown.y + shown.h, f.y, "{placement:?}");
            assert_eq!(
                l.restart,
                Rect::new(
                    f.x + f.w - BUTTON_INSET - BUTTON_W,
                    f.y + 2.0,
                    BUTTON_W,
                    BUTTON_H
                ),
                "{placement:?}"
            );
            let (x, y) = center(l.restart);
            assert_eq!(hit(&l, x, y), Some(Hit::Corner(CornerItem::Restart)));
            assert_eq!(hit(&l, f.x + 20.0, y), None, "{placement:?}");
            let shut = layout_for(&corner_chrome(placement, true), 3, 0.0);
            assert_eq!(shut.restart.w, 0.0, "{placement:?}");
        }
    }

    /// 侧栏滑进滑出的中途，重启按钮跟着 footer 一起平移。
    #[test]
    fn the_restart_button_slides_with_the_footer() {
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let (open, shut) = (
                corner_chrome(placement, false),
                corner_chrome(placement, true),
            );
            let at = layout_for(&open, 3, 0.0).restart;
            for shown in [0.25, 0.5, 0.75] {
                let c = crate::chrome::sliding(&shut, &open, &shut, shown, 2.0);
                let r = layout_for(&c, 3, 0.0).restart;
                assert_eq!(
                    r.x - c.corner.x,
                    at.x - open.corner.x,
                    "{placement:?} {shown}"
                );
                assert_eq!((r.y, r.w), (at.y, at.w), "{placement:?} {shown}");
            }
        }
    }

    /// 重启按钮上的 tooltip 是调用方给的那句（按新版本算的），按钮以外的角落没有。
    #[test]
    fn the_restart_button_has_its_tooltip() {
        for placement in [TabPlacement::Top, TabPlacement::Left] {
            let l = layout_for(&corner_chrome(placement, false), 2, 0.0);
            let tips = [None, None];
            let restart = CornerTips {
                restart: Some("restart"),
                share: None,
            };
            let at = Some(center(l.restart));
            assert_eq!(tooltip_at(&l, &tips, restart, at), Some("restart"));
            assert_eq!(tooltip_at(&l, &tips, CornerTips::default(), at), None);
            let beside = Some((l.restart.x - 3.0, center(l.restart).1));
            assert_eq!(tooltip_at(&l, &tips, restart, beside), None);
        }
    }

    /// 拖着 tab 在角落上松手：落到最近的一格（最后一格），和拖到头部里一样夹住；被拖的 tab 画在
    /// 露出区里，不压到 footer 上。
    #[test]
    fn dropping_a_tab_on_the_corner_lands_on_the_nearest_slot() {
        use crate::tabdrag::{Release, TabDrag};
        let view = Rect::new(0.0, 0.0, 1000.0, 640.0);
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            let c = corner_chrome(placement, false);
            let l = layout_for(&c, 5, 0.0);
            let (x, y) = center(l.tabs[0].title);
            let mut d = TabDrag::press(&l, 0, x, y);
            let (cx, cy) = center(c.corner);
            d.moved(cx, cy);
            assert!(d.dragging(), "{placement:?}");
            assert_eq!(d.drop_slot(&l), Some(4), "{placement:?}");
            assert_eq!(
                d.release(&l),
                Release::Move { from: 0, to: 4 },
                "{placement:?}"
            );
            let drawn = d.drawn(&l, view, std::time::Instant::now()).tab;
            if placement == TabPlacement::Top {
                assert!(drawn.x + drawn.w <= l.area.x + l.area.w + 0.01, "{drawn:?}");
            } else {
                assert!(
                    (drawn.y + drawn.h - c.corner.y).abs() < 0.01,
                    "{placement:?} {drawn:?}"
                );
            }
        }
    }

    /// 画出来的重启按钮：平时是暗一点的文字色，悬停时是文字色加悬停底色；侧栏折叠时不画。
    #[test]
    fn the_restart_button_is_drawn_in_the_corner() {
        crate::test_util::with_deadline(
            "the_restart_button_is_drawn_in_the_corner_body",
            crate::test_util::GPU_DEADLINE,
            the_restart_button_is_drawn_in_the_corner_body,
        );
    }

    fn the_restart_button_is_drawn_in_the_corner_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let (w, h) = (1000.0_f32, 640.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let colors = kelp_render::theme::Theme::dark().ui;
        let item = |title: &str| TabItem {
            title: title.into(),
            status: None,
            exited: false,
            bypass: false,
        };
        let model = |hovered| TabBarModel {
            share: None,
            tabs: vec![item("~"), item("make")],
            active: 0,
            hovered,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        let mut draw = |l: &Layout, hovered| {
            let mut ui = UiList::new(renderer.text_measurer());
            build(&mut ui, &model(hovered), l, &colors);
            let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(&mut ui);
                outcome = frame.present();
                if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            renderer.read_offscreen().unwrap()
        };
        // `r` 里各种颜色的像素数。
        let count = |(pw, _, px): &(u32, u32, Vec<u8>), r: Rect, c: Rgba| {
            let (x0, y0) = ((r.x * scale) as u32, (r.y * scale) as u32);
            let (rw, rh) = ((r.w * scale) as u32, (r.h * scale) as u32);
            (0..rh)
                .flat_map(|dy| (0..rw).map(move |dx| (dx, dy)))
                .filter(|&(dx, dy)| {
                    let i = (((y0 + dy) * pw + x0 + dx) * 4) as usize;
                    Rgba::rgb(px[i], px[i + 1], px[i + 2]) == c
                })
                .count()
        };
        let hover = Some(Hit::Corner(CornerItem::Restart));
        for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
            let l = layout_for(&corner_chrome(placement, false), 2, 0.0);
            let icon = centered(l.restart, ICON, ICON);
            let plain = draw(&l, None);
            assert!(
                count(&plain, icon, colors.text_dim) > 20,
                "{placement:?}: no icon"
            );
            assert_eq!(count(&plain, icon, colors.text), 0, "{placement:?}");
            assert_eq!(
                count(&plain, l.restart, colors.tab_hover_bg),
                0,
                "{placement:?}"
            );
            let lit = draw(&l, hover);
            assert!(
                count(&lit, icon, colors.text) > 20,
                "{placement:?}: hovered"
            );
            assert!(
                count(&lit, l.restart, colors.tab_hover_bg) > 100,
                "{placement:?}"
            );
            // 角落里按钮以外是栏的底色，tab 不画进来。
            // 横排是按钮左边的间距；侧栏避开靠网格那一边的分隔线。
            let x = l.corner.x
                + if placement == TabPlacement::Top {
                    0.0
                } else {
                    4.0
                };
            let gap = Rect::new(x, l.corner.y + 1.0, 2.0, l.corner.h - 2.0);
            let bg = count(&plain, gap, colors.tab_bar_bg);
            assert_eq!(
                bg,
                (gap.w * gap.h * scale * scale) as usize,
                "{placement:?}"
            );
        }
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let l = layout_for(&corner_chrome(placement, true), 2, 0.0);
            assert_eq!(l.restart.w, 0.0);
        }
    }

    /// 画出来的共享图标：没有手机连着时和重启按钮一样暗（悬停时是文字色加悬停底色），有手机连着时
    /// 是强调色，等网络时是"在等"的颜色，出错时是出错的颜色；每种样子里只有它自己的颜色。
    /// `KELP_SHARE_PREVIEW=<目录>` 时把每种样子的侧栏底部存成 PNG。
    #[test]
    fn the_share_button_is_drawn_in_each_look() {
        crate::test_util::with_deadline(
            "the_share_button_is_drawn_in_each_look_body",
            crate::test_util::GPU_DEADLINE,
            the_share_button_is_drawn_in_each_look_body,
        );
    }

    fn the_share_button_is_drawn_in_each_look_body() {
        use std::sync::Arc;

        use kelp_render::{FrameOutcome, GpuContext, Renderer};

        let scale = 2.0;
        let (w, h) = (1000.0_f32, 640.0_f32);
        let mut renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            ((w * scale) as u32, (h * scale) as u32),
            f64::from(scale),
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let colors = kelp_render::theme::Theme::dark().ui;
        let item = |title: &str| TabItem {
            title: title.into(),
            status: None,
            exited: false,
            bypass: false,
        };
        let model = |hovered, share| TabBarModel {
            share: Some(share),
            tabs: vec![item("~"), item("make")],
            active: 0,
            hovered,
            dragging: None,
            morph: None,
            drop_slot: None,
            faded: None,
            hidden: None,
            floating: None,
            resizing_sidebar: false,
            renaming: None,
            collapsing_sidebar: false,
            sliding: false,
            groups: Vec::new(),
        };
        let mut draw = |l: &Layout, hovered, share| {
            let mut ui = UiList::new(renderer.text_measurer());
            build(&mut ui, &model(hovered, share), l, &colors);
            let mut outcome = FrameOutcome::Skipped(kelp_render::SkipReason::Timeout);
            for _ in 0..200 {
                let mut frame = renderer.begin_frame();
                frame.ui(&mut ui);
                outcome = frame.present();
                if !matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(matches!(outcome, FrameOutcome::Presented(_)), "{outcome:?}");
            renderer.read_offscreen().unwrap()
        };
        let count = |(pw, _, px): &(u32, u32, Vec<u8>), r: Rect, c: Rgba| {
            let (x0, y0) = ((r.x * scale) as u32, (r.y * scale) as u32);
            let (rw, rh) = ((r.w * scale) as u32, (r.h * scale) as u32);
            (0..rh)
                .flat_map(|dy| (0..rw).map(move |dx| (dx, dy)))
                .filter(|&(dx, dy)| {
                    let i = (((y0 + dy) * pw + x0 + dx) * 4) as usize;
                    Rgba::rgb(px[i], px[i + 1], px[i + 2]) == c
                })
                .count()
        };
        let preview = std::env::var_os("KELP_SHARE_PREVIEW").map(std::path::PathBuf::from);
        let save = |name: &str, (pw, _, px): &(u32, u32, Vec<u8>), r: Rect| {
            let Some(dir) = &preview else {
                return;
            };
            let (x0, y0) = ((r.x * scale) as usize, (r.y * scale) as usize);
            let (rw, rh) = ((r.w * scale) as usize, (r.h * scale) as usize);
            let mut crop = Vec::with_capacity(rw * rh * 4);
            for y in y0..y0 + rh {
                let i = (y * *pw as usize + x0) * 4;
                crop.extend_from_slice(&px[i..i + rw * 4]);
            }
            std::fs::create_dir_all(dir).unwrap();
            let path = dir.join(name);
            let file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
            let mut enc = png::Encoder::new(file, rw as u32, rh as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&crop).unwrap();
            eprintln!("preview: {}", path.display());
        };
        let looks = [
            (ShareLook::Idle, colors.text_dim, "idle"),
            (ShareLook::Connected, colors.accent, "connected"),
            (ShareLook::Waiting, colors.status_blocked, "waiting"),
            (ShareLook::Error, colors.status_error, "error"),
        ];
        let hover = Some(Hit::Corner(CornerItem::Share));
        for placement in [TabPlacement::Top, TabPlacement::Left] {
            let l = layout_for(
                &corner_chrome_with(placement, false, CornerItems::BOTH),
                2,
                0.0,
            );
            let icon = centered(l.share, ICON, ICON);
            for (look, color, name) in looks {
                let what = format!("{placement:?} {look:?}");
                let plain = draw(&l, None, look);
                assert!(count(&plain, icon, color) > 20, "{what}: no icon");
                for (_, other, _) in looks.iter().filter(|(o, _, _)| *o != look) {
                    assert_eq!(count(&plain, icon, *other), 0, "{what}");
                }
                assert_eq!(count(&plain, icon, colors.text), 0, "{what}");
                assert_eq!(count(&plain, l.share, colors.tab_hover_bg), 0, "{what}");
                // 重启按钮照旧是暗的文字色。
                let restart = centered(l.restart, ICON, ICON);
                assert!(count(&plain, restart, colors.text_dim) > 20, "{what}");
                if placement == TabPlacement::Left {
                    save(&format!("share-{name}.png"), &plain, l.corner);
                }
            }
            let lit = draw(&l, hover, ShareLook::Idle);
            assert!(
                count(&lit, icon, colors.text) > 20,
                "{placement:?}: hovered"
            );
            assert!(
                count(&lit, l.share, colors.tab_hover_bg) > 100,
                "{placement:?}"
            );
            assert_eq!(
                count(&lit, l.restart, colors.tab_hover_bg),
                0,
                "{placement:?}"
            );
            if placement == TabPlacement::Left {
                save("share-idle-hovered.png", &lit, l.corner);
            }
            let lit = draw(&l, hover, ShareLook::Connected);
            assert!(count(&lit, icon, colors.accent) > 20, "{placement:?}");
            assert!(
                count(&lit, l.share, colors.tab_hover_bg) > 100,
                "{placement:?}"
            );
        }
    }

    /// 不管窗口多窄，重启按钮都在侧栏里（复查实测过：没有保护时窗口宽 20 pt 的按钮 x 是 −14）。
    #[test]
    fn the_restart_button_stays_inside_a_tiny_sidebar() {
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            for width in [20.0, 30.0, 60.0, 95.5, 96.0, 120.0, 400.0] {
                let c = crate::chrome::layout(&crate::chrome::ChromeInput {
                    width,
                    min_grid_width: 300.0,
                    ..corner_input(placement)
                });
                let r = layout_for(&c, 2, 0.0).restart;
                if r.w > 0.0 {
                    let s = c.tab_strip;
                    let what = format!("{placement:?} {width}: {r:?} in {s:?}");
                    assert!(r.x >= s.x && r.x + r.w <= s.x + s.w, "{what}");
                }
            }
        }
    }
}
