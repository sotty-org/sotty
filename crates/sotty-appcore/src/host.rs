//! 发给前端的效果，和前端回答的同步查询（`docs/design/macos-shell.md` §3.3、§3.6）。
//!
//! 通知一律排进 [`EffectQueue`]，在 Session 的调用返回、借用释放之后由前端派发
//! （[`EffectQueue::drain`]）；按键写 PTY 这类热路径不是效果，留在 Session 里。带返回值的查询，
//! 以及 Session 之后还会读回来的外部状态的写入（剪贴板），走 [`Host`] 的同步方法。

use std::path::PathBuf;

use sotty_core::Appearance;
use sotty_render::ui::Rect;

use crate::attention::Notice;
use crate::context_menu::Facts;
use crate::dialog::{self, SheetSpec};
use crate::pane_tree::PaneId;
use crate::paste::{ClipboardSnapshot, PngError};
use crate::spec::MenuItemSpec;
use crate::tabbar::TabStatus;
use crate::tabs::TabId;
use crate::thumbnail::Thumbnail;
use crate::window::WindowId;

/// 指针形状。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Default,
    /// 指着链接。
    Pointer,
    /// 左右拖：侧栏的分隔条。
    ColResize,
    /// 上下拖：以后分屏的横向分隔线。
    RowResize,
    /// pane 的抓手：可以拖（只在原生 tab 栏时有）。
    OpenHand,
}

/// 交给前端的一件事。前端按顺序做，做完不回报（要回报的经各自的入口回来，比如 sheet）。
/// 分两种：整个 app 的事，和某个窗口上的事（带 [`WindowId`]，前端找不到这个窗口时丢掉、记
/// debug）。要画帧不是效果：Session 记在窗口上，前端每次派发完用
/// [`crate::session::Session::take_frames_wanted`] 取，一轮里请求多少次都只画一次。
#[derive(Debug)]
pub enum Effect {
    App(AppEffect),
    Window(WindowId, WindowEffect),
}

/// 整个 app 的事：Dock、退出、设置窗口、外部程序。Debug 手写：SettingsFailed 只给字节数。
pub enum AppEffect {
    /// Dock 角标，None 是去掉。只在变化时发。
    DockBadge(Option<String>),
    /// 让 Dock 图标跳一下（app 不在前台时有 tab 要用户处理）。
    RequestAttention,
    /// 把 app 带到前面：系统发起的退出（Dock 的 Quit、注销）请求确认时，app 可能在后台
    /// （[`dialog::Effect::Activate`]）。
    Activate,
    /// 用文本编辑器打开（Settings 里的 Open settings file）。打不开时前端经主线程队列报
    /// [`crate::session::MainMsg::SettingsFailed`]。
    OpenTextEditor(PathBuf),
    /// Open settings file 在交给编辑器之前就失败了（没有配置路径、写不了模板），内容是给用户看的
    /// 原因（可能带路径）。前端必须处理：能弹在设置窗口上就弹在那里，弹不了调
    /// [`crate::session::Session::settings_failed`]（Swift 外壳经 `sotty_app_settings_failed`），
    /// 弹在终端窗口上。丢掉它，用户就看不到这次失败。
    SettingsFailed(String),
    /// 打开设置窗口。前端开不了（不是 macOS）时改调 Session 的 open_settings_file。
    OpenSettingsWindow,
    /// 有效绑定已更新，前端同步刷新菜单和已打开的设置窗口。
    ShortcutsChanged,
    /// 答复系统发起的退出（`applicationShouldTerminate` 返回过 later）。
    ReplyTerminate(bool),
    /// 开一个新窗口（New Window）。数字是 seed：前端建窗口时原样交回
    /// [`crate::session::Session::attach_window`]，Session 按它决定新窗口里放什么。
    NewWindow(u64),
    /// 退出 app。
    Quit,
    /// 退出 app，然后再打开一次（sotty.h 的 QUIT_RELAUNCH）。和 [`AppEffect::Quit`] 一样已经问过了。
    QuitRelaunch,
    /// 新进程放弃了这次升级交接（sotty.h 的 HANDOFF_ABANDONED）：外壳不建窗口，直接退出。
    HandoffAbandoned,
    /// 打开 Share to iPhone 面板（sotty.h 的 OPEN_REMOTE_PANEL）。
    OpenRemotePanel,
    /// 面板的整窗状态变了（sotty.h 的 REMOTE_STATE）。可能带配对 token，Debug 只给字节数。
    RemoteState(String),
}

impl std::fmt::Debug for AppEffect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DockBadge(label) => f.debug_tuple("DockBadge").field(label).finish(),
            Self::RequestAttention => f.write_str("RequestAttention"),
            Self::Activate => f.write_str("Activate"),
            Self::OpenTextEditor(path) => f.debug_tuple("OpenTextEditor").field(path).finish(),
            // 原因里可能有路径：只给字节数。
            Self::SettingsFailed(reason) => f
                .debug_tuple("SettingsFailed")
                .field(&format_args!("<{} bytes>", reason.len()))
                .finish(),
            Self::OpenSettingsWindow => f.write_str("OpenSettingsWindow"),
            Self::ShortcutsChanged => f.write_str("ShortcutsChanged"),
            Self::ReplyTerminate(ok) => f.debug_tuple("ReplyTerminate").field(ok).finish(),
            Self::NewWindow(seed) => f.debug_tuple("NewWindow").field(seed).finish(),
            Self::Quit => f.write_str("Quit"),
            Self::QuitRelaunch => f.write_str("QuitRelaunch"),
            Self::HandoffAbandoned => f.write_str("HandoffAbandoned"),
            Self::OpenRemotePanel => f.write_str("OpenRemotePanel"),
            Self::RemoteState(view) => f
                .debug_tuple("RemoteState")
                .field(&format_args!("<{} bytes>", view.len()))
                .finish(),
        }
    }
}

/// 一个窗口上的事。Debug 手写：标题只给字节数（可能含命令行参数、路径）。
pub enum WindowEffect {
    SetTitle(String),
    ToggleFullscreen,
    /// 窗口的最小尺寸（逻辑 pt：宽、高）。只在变化时发。
    SetMinSize(f32, f32),
    /// 窗口外观（红绿灯、原生控件的明暗）：None 交还给系统，跟随系统明暗。
    SetAppearance(Option<Appearance>),
    /// 窗口背景：终端背景色，live resize 时露出来的边缘不闪白；`opacity` 是终端背景实际的不透明度
    /// （`window.background_opacity`，渲染器不支持透明时是 1）。1 时窗口 opaque、背景色就是 `rgb`；
    /// 小于 1 时窗口要设成非 opaque，背景几乎全透明，透明由渲染器画的内容决定。
    SetBackground {
        rgb: [u8; 3],
        opacity: f32,
    },
    /// Metal 层下面的背景（sotty-render.md §7.7）。`blur`：整个窗口下面垫一层模糊（只在背景透明时
    /// 为 true）。只在变化时发，关着时（默认）一次也不发，前端也就不建这一层。
    SetBackdrop {
        blur: bool,
    },
    SetCursor(CursorShape),
    /// 输入法候选窗对准的位置，逻辑 pt，相对 view 左上角。只在变化时发。
    SetImeRect(Rect),
    /// 取消正在进行的组字：让系统输入法丢掉 marked text（候选窗消失、不提交）。
    ImeCancel,
    /// view 上的原生 tooltip，None 是去掉。只在变化时发。
    /// 可能带 agent 给的说明（路径、命令行），Debug 只给字节数。
    SetTooltip(Option<String>),
    /// 在标题栏的拖动区按下：单击拖动窗口，双击按系统设置缩放。前端要在这次按下的事件处理
    /// 里同步做（AppKit 的当前事件就是这次按下）。
    TitlebarPress,
    /// 在 pane 的抓手上按下了：前端在这次按下的事件处理里同步开始拖动（sotty.h 的
    /// BEGIN_PANE_DRAG）。`rect` 是整个 pane（逻辑 pt，view 左上角原点），`title` 是它的标题，
    /// 画拖动图像用。`thumb` 是 pane 的缩略图（[`crate::thumbnail`]），画不出来时为 None。
    BeginPaneDrag {
        pane: PaneId,
        rect: Rect,
        title: String,
        thumb: Option<Thumbnail>,
    },
    /// tab 被拖出了 tab 栏：前端在这次移动的事件处理里同步开始系统的拖动会话（sotty.h 的
    /// BEGIN_TAB_DRAG）。`rect` 是这一刻 Rust 画着的被拖的 tab，已经变成了拖动图像的大小
    /// （[`crate::tabdrag::TabDrag::drawn`]，逻辑 pt，view 左上角原点），
    /// `title` 同 TABS_CHANGED 的标题，画拖动图像用。`thumb` 是 tab 里所有 pane 按布局摆的缩略图。
    BeginTabDrag {
        tab: TabId,
        rect: Rect,
        title: String,
        thumb: Option<Thumbnail>,
    },
    /// 在 `at`（逻辑 pt，view 左上角原点）弹右键菜单，选中的项经主线程队列回来。
    PopupMenu {
        items: Vec<MenuItemSpec>,
        at: (f64, f64),
        facts: Facts,
    },
    /// 挂上这个 sheet，收起时一定要回报一次（[`dialog::Effect::Show`] 的约定）。
    ShowSheet {
        id: u64,
        sheet: SheetSpec,
    },
    /// 收起正在显示的这个确认框（[`dialog::Effect::Dismiss`] 的约定）。
    DismissSheet(u64),
    /// 就地改 tab 的名字：在 `rect`（逻辑 pt，view 左上角原点，tab 标题文字所在的矩形）上叠一个
    /// 输入框，预填 `text` 并全选，字体是系统 UI 字体的 `font_size` pt、NSFontWeight
    /// `font_weight`。结束时（Return、Tab 提交，Esc 取消，点了别处提交）经主线程队列回报一次
    /// [`crate::session::MainMsg::InlineEditEnded`]，带上 `id`。
    BeginInlineEdit {
        id: u64,
        rect: Rect,
        font_size: f32,
        font_weight: f32,
        text: String,
    },
    /// 系统拖动的缩略图画好了（sotty.h 的 DRAG_IMAGE），只发给源窗口：BEGIN_*_DRAG 发出时还没画好的，
    /// 画好以后补发，同一次拖动最多一次。`id` 是 tab 或 pane 的编号（按 `kind`）。
    DragImage {
        kind: crate::session::DropKind,
        id: u64,
        thumb: Thumbnail,
    },
    /// 结束这次就地编辑：`keep` 时提交（结果照常经队列回报），否则丢掉输入框、不回报（tab 被关
    /// 了）。已经结束了就什么也不做。
    EndInlineEdit {
        id: u64,
        keep: bool,
    },
    /// tab 列表（前端建无障碍元素、点通知时切 tab 用）：整份 tab 列表和活动 tab，没有 tab 时
    /// `active` 是 None。和上次发出的不同才发。
    TabsChanged {
        tabs: Vec<NativeTab>,
        active: Option<TabId>,
    },
    /// agent 要用户处理或者做完了：发一条系统通知（什么时候发见 `attention.rs`）。`tab` 在这个
    /// 窗口里，点通知时前端用它切过去；`title` 是 tab 的标题，不带 agent 的提示文字。
    AgentNotify {
        tab: TabId,
        kind: Notice,
        title: String,
    },
    /// 终端里的程序要发系统通知（OSC 9、777、99），已经过了 [`crate::term_notice`] 的判断。
    /// 文字都清理过；`title` 不是空的，`subtitle`、`body` 可能是空的（sotty.h 的 TERM_NOTIFY）。
    TermNotify {
        tab: TabId,
        title: String,
        subtitle: String,
        body: String,
        silent: bool,
    },
    /// 显示查找栏，或者换掉显示着的查找栏的文字（sotty.h 的 FIND_SHOW）。`focus`：输入框设成
    /// first responder 并全选；否则只换文字。查询串可能是密码，Debug 只给字节数。
    FindShow {
        query: String,
        case_sensitive: bool,
        focus: bool,
    },
    /// 收起查找栏，焦点还给终端 view（FIND_HIDE）。
    FindHide,
    /// 查找的进度（FIND_STATUS）。
    FindStatus(crate::find::Status),
    /// 查找栏可以放的区域（FIND_FRAME），逻辑 pt，view 左上角原点。
    FindFrame(Rect),
    /// 这个窗口要恢复的内容变了（RESTORABLE_CHANGED），前端让系统找时间重新存
    /// （[`crate::session::Session::restorable_state`]）。
    RestorableChanged,
    /// 关掉这个窗口：tab 已经关好，该问的也问过了。前端关窗，再
    /// [`crate::session::Session::detach_window`]。关最后一个窗口时发的是 [`AppEffect::Quit`]。
    Close,
}

/// tab 列表里的一个 tab（[`WindowEffect::TabsChanged`]）。
#[derive(Clone, PartialEq)]
pub struct NativeTab {
    pub id: TabId,
    /// 显示的标题，已经去掉了 agent 的状态字形。
    pub title: String,
    /// None 时不显示状态图标。
    pub status: Option<TabStatus>,
    /// 状态图标上的 tooltip，`status` 为 None 时也是 None。
    pub tooltip: Option<&'static str>,
    /// 所有 pane 的子进程都退出了。
    pub exited: bool,
    /// agent 给的说明（[`TabStatus::tooltip_with_detail`] 那一行），已经清理过。
    pub detail: Option<String>,
}

// 标题、说明可能带路径、主机名：只给字节数。
impl std::fmt::Debug for NativeTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // tooltip 是跟着 status 的固定文字，不用打。
        let Self {
            id,
            title,
            status,
            tooltip: _,
            exited,
            detail,
        } = self;
        f.debug_struct("NativeTab")
            .field("id", id)
            .field("title", &format_args!("<{} bytes>", title.len()))
            .field("status", status)
            .field("exited", exited)
            .field("detail_bytes", &detail.as_ref().map(String::len))
            .finish()
    }
}

/// [`Host::clipboard_png_reader`] 给的任务，在后台线程上跑。
pub type PngReader = Box<dyn FnOnce() -> Result<Option<Vec<u8>>, PngError> + Send>;

/// 前端当场回答的调用。在 Session 被借用期间调用，所以实现里**不能回调 Session**
/// （Swift 外壳是不能调回 `sotty_*`；sotty-ffi 在 debug 构建里检测到就 panic），也不能转 run loop。
/// 只放两类：带返回值、必须当场回答的查询；Session 之后还会读回来的外部状态的写入（排进队列
/// 的话，同一批里先写后读会读到旧内容）。其余通知一律走 [`Effect`]。
///
/// 剪贴板先看类型（[`Host::clipboard_snapshot`]），再只读选中的那一种
/// （[`crate::paste::choose_and_read`]，§3.6）。读都是"没有内容就是空"：剪贴板在两次调用
/// 之间变了、文件 URL 不是本地文件、图片转换失败，实现都当作没有，读失败由实现记日志。
/// 图片例外，不当场读，给一个后台跑的任务（[`Host::clipboard_png_reader`]）。
pub trait Host {
    /// 剪贴板里有哪些类型，不读数据。
    fn clipboard_snapshot(&mut self) -> ClipboardSnapshot;
    /// 剪贴板里的文字。没有或者是空字符串时是 None。
    fn clipboard_read_text(&mut self) -> Option<String>;
    /// 剪贴板里的本地文件（Finder 复制的），绝对路径。没有时是空的。
    fn clipboard_read_file_urls(&mut self) -> Vec<PathBuf>;
    /// 读剪贴板里图片的任务。Session 在后台线程上跑它：只有 TIFF 时要转 PNG，大图要好几秒
    /// （`docs/research/paste-image.md` §12）。所以任务可能和主线程上的剪贴板调用同时进行，
    /// 只能碰剪贴板本身，不能碰界面和 app 的状态。
    ///
    /// 任务返回 PNG 字节（只有 TIFF 时先转好）。没有、转不了时是 `Ok(None)`；PNG 超过
    /// [`crate::paste::MAX_IMAGE_BYTES`] 时不拷贝，返回 [`PngError::TooLarge`]；只有 TIFF、太大
    /// 不转时返回 [`PngError::TooLargeToConvert`]。两种 Session 都提示用户。
    fn clipboard_png_reader(&mut self) -> PngReader;
    /// 把文字写进剪贴板（复制选区、OSC 52）。写失败由实现记日志。
    fn clipboard_write(&mut self, text: String);
}

/// Session 手里的 [`Host`]：每次调用前断言这个线程没拿着终端内核的锁（debug 构建）。Swift 外壳在
/// 同步回调里拿着锁的话会卡住 PTY 线程，所以放在 Session 调 Host 的地方，appcore 自己的测试
/// （用的是假 Host）也能查到。
pub(crate) struct Unlocked(pub(crate) Box<dyn Host>);

impl Unlocked {
    fn host(&mut self, what: &str) -> &mut dyn Host {
        debug_assert_eq!(
            sotty_term::sync::held_here(),
            0,
            "Host::{what} called while holding a terminal lock"
        );
        &mut *self.0
    }
}

impl Host for Unlocked {
    fn clipboard_snapshot(&mut self) -> ClipboardSnapshot {
        self.host("clipboard_snapshot").clipboard_snapshot()
    }

    fn clipboard_read_text(&mut self) -> Option<String> {
        self.host("clipboard_read_text").clipboard_read_text()
    }

    fn clipboard_read_file_urls(&mut self) -> Vec<PathBuf> {
        self.host("clipboard_read_file_urls")
            .clipboard_read_file_urls()
    }

    fn clipboard_png_reader(&mut self) -> PngReader {
        self.host("clipboard_png_reader").clipboard_png_reader()
    }

    fn clipboard_write(&mut self, text: String) {
        self.host("clipboard_write").clipboard_write(text);
    }
}

impl std::fmt::Debug for WindowEffect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SetTitle(title) => write!(f, "SetTitle({} bytes)", title.len()),
            Self::ToggleFullscreen => f.write_str("ToggleFullscreen"),
            Self::SetMinSize(w, h) => f.debug_tuple("SetMinSize").field(w).field(h).finish(),
            Self::SetAppearance(a) => f.debug_tuple("SetAppearance").field(a).finish(),
            Self::SetBackground { rgb, opacity } => f
                .debug_struct("SetBackground")
                .field("rgb", rgb)
                .field("opacity", opacity)
                .finish(),
            Self::SetBackdrop { blur } => {
                f.debug_struct("SetBackdrop").field("blur", blur).finish()
            }
            Self::SetCursor(shape) => f.debug_tuple("SetCursor").field(shape).finish(),
            Self::SetImeRect(rect) => f.debug_tuple("SetImeRect").field(rect).finish(),
            Self::ImeCancel => f.write_str("ImeCancel"),
            Self::SetTooltip(Some(text)) => write!(f, "SetTooltip({} bytes)", text.len()),
            Self::SetTooltip(None) => f.write_str("SetTooltip(None)"),
            Self::TitlebarPress => f.write_str("TitlebarPress"),
            Self::FindShow {
                query,
                case_sensitive,
                focus,
            } => f
                .debug_struct("FindShow")
                .field("query", &format_args!("<{} bytes>", query.len()))
                .field("case_sensitive", case_sensitive)
                .field("focus", focus)
                .finish(),
            Self::FindHide => f.write_str("FindHide"),
            Self::FindStatus(status) => f.debug_tuple("FindStatus").field(status).finish(),
            Self::FindFrame(rect) => f.debug_tuple("FindFrame").field(rect).finish(),
            Self::RestorableChanged => f.write_str("RestorableChanged"),
            Self::Close => f.write_str("Close"),
            Self::PopupMenu { items, at, facts } => f
                .debug_struct("PopupMenu")
                .field("items", items)
                .field("at", at)
                .field("facts", facts)
                .finish(),
            Self::ShowSheet { id, sheet } => f
                .debug_struct("ShowSheet")
                .field("id", id)
                .field("sheet", sheet)
                .finish(),
            Self::DismissSheet(id) => f.debug_tuple("DismissSheet").field(id).finish(),
            Self::DragImage { kind, id, thumb } => f
                .debug_struct("DragImage")
                .field("kind", kind)
                .field("id", id)
                .field("thumb", thumb)
                .finish(),
            // 标题可能带路径、主机名：只给字节数。
            Self::BeginPaneDrag {
                pane,
                rect,
                title,
                thumb,
            } => f
                .debug_struct("BeginPaneDrag")
                .field("pane", pane)
                .field("rect", rect)
                .field("title", &format_args!("<{} bytes>", title.len()))
                .field("thumb", thumb)
                .finish(),
            Self::BeginTabDrag {
                tab,
                rect,
                title,
                thumb,
            } => f
                .debug_struct("BeginTabDrag")
                .field("tab", tab)
                .field("rect", rect)
                .field("title", &format_args!("<{} bytes>", title.len()))
                .field("thumb", thumb)
                .finish(),
            // 预填的是程序设的标题，可能带路径、主机名：只给字节数。
            Self::BeginInlineEdit {
                id,
                rect,
                font_size,
                font_weight,
                text,
            } => f
                .debug_struct("BeginInlineEdit")
                .field("id", id)
                .field("rect", rect)
                .field("font_size", font_size)
                .field("font_weight", font_weight)
                .field("text", &format_args!("<{} bytes>", text.len()))
                .finish(),
            Self::EndInlineEdit { id, keep } => f
                .debug_struct("EndInlineEdit")
                .field("id", id)
                .field("keep", keep)
                .finish(),
            Self::TabsChanged { tabs, active } => f
                .debug_struct("TabsChanged")
                .field("tabs", tabs)
                .field("active", active)
                .finish(),
            // 标题可能带路径、主机名：只给字节数。
            Self::AgentNotify { tab, kind, title } => f
                .debug_struct("AgentNotify")
                .field("tab", tab)
                .field("kind", kind)
                .field("title", &format_args!("<{} bytes>", title.len()))
                .finish(),
            // 程序给的文字和 tab 标题，可能带路径、命令行：只给字节数。
            Self::TermNotify {
                tab,
                title,
                subtitle,
                body,
                silent,
            } => f
                .debug_struct("TermNotify")
                .field("tab", tab)
                .field("title", &format_args!("<{} bytes>", title.len()))
                .field("subtitle", &format_args!("<{} bytes>", subtitle.len()))
                .field("body", &format_args!("<{} bytes>", body.len()))
                .field("silent", silent)
                .finish(),
        }
    }
}

/// 效果队列。Session 往里推，前端用 [`EffectQueue::drain`] 取到空。两块缓冲区交换着用，稳态下
/// 不分配内存（和 `MainQueue` 一样）。
#[derive(Debug, Default)]
pub struct EffectQueue {
    queue: Vec<Effect>,
    /// 派发时换出来的那块。
    batch: Vec<Effect>,
    /// 正在派发（防嵌套）。
    dispatching: bool,
}

impl EffectQueue {
    pub fn push(&mut self, effect: Effect) {
        self.queue.push(effect);
    }

    pub fn push_app(&mut self, effect: AppEffect) {
        self.push(Effect::App(effect));
    }

    pub fn push_window(&mut self, win: WindowId, effect: WindowEffect) {
        self.push(Effect::Window(win, effect));
    }

    /// [`dialog::Sheets`] 交出来的事：挂上、收起是这个窗口的，把 app 带到前面是整个 app 的。
    pub fn push_sheets(&mut self, win: WindowId, effects: Vec<dialog::Effect>) {
        for effect in effects {
            self.push(match effect {
                dialog::Effect::Show { id, sheet } => {
                    Effect::Window(win, WindowEffect::ShowSheet { id, sheet })
                }
                dialog::Effect::Dismiss(id) => Effect::Window(win, WindowEffect::DismissSheet(id)),
                dialog::Effect::Activate => Effect::App(AppEffect::Activate),
            });
        }
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// 派发：按顺序交给 `apply`，一直取到队列为空。`apply` 里前端要是调回 Session（Swift 外壳
    /// 重入 `sotty_*`），新产生的效果追加到队尾，由这一次接着取完，不嵌套派发。
    ///
    /// `queue` 从 `state` 里取出队列（前端把队列放在自己的状态里，`apply` 也要用那份状态）。
    /// 嵌套调用 `drain` 是前端的错：debug 构建 panic，release 构建直接返回，效果留给外层取。
    pub fn drain<S>(
        state: &mut S,
        queue: impl Fn(&mut S) -> &mut EffectQueue,
        mut apply: impl FnMut(&mut S, Effect),
    ) {
        let q = queue(state);
        if q.dispatching {
            debug_assert!(false, "nested effect dispatch");
            return;
        }
        q.dispatching = true;
        let mut batch = std::mem::take(&mut q.batch);
        loop {
            // batch 这时是空的：和队列交换，队列拿回空缓冲区（留着容量）。
            std::mem::swap(&mut queue(state).queue, &mut batch);
            if batch.is_empty() {
                break;
            }
            for effect in batch.drain(..) {
                apply(state, effect);
            }
        }
        let q = queue(state);
        q.batch = batch;
        q.dispatching = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Front {
        effects: EffectQueue,
        applied: Vec<String>,
    }

    const WIN: WindowId = WindowId(7);

    fn set_title(title: &str) -> Effect {
        Effect::Window(WIN, WindowEffect::SetTitle(title.into()))
    }

    fn title(effect: &Effect) -> String {
        match effect {
            Effect::Window(_, WindowEffect::SetTitle(t)) => t.clone(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn effects_are_applied_in_order_until_the_queue_is_empty() {
        let mut front = Front::default();
        front.effects.push(set_title("a"));
        front.effects.push(set_title("b"));
        EffectQueue::drain(
            &mut front,
            |f| &mut f.effects,
            |f, effect| {
                let t = title(&effect);
                // 前端处理 a 时调回 Session，又产生了一个效果：排在 b 后面，这一次就取到。
                if t == "a" {
                    f.effects.push(set_title("c"));
                }
                f.applied.push(t);
            },
        );
        assert_eq!(front.applied, ["a", "b", "c"]);
        assert!(front.effects.is_empty());
    }

    #[test]
    fn buffers_are_reused_between_drains() {
        let mut front = Front::default();
        let mut first = None;
        for round in 0..3 {
            for _ in 0..8 {
                front.effects.push_app(AppEffect::RequestAttention);
            }
            let ptr = front.effects.queue.as_ptr();
            assert_eq!(*first.get_or_insert(ptr), ptr, "round {round} reallocated");
            EffectQueue::drain(&mut front, |f| &mut f.effects, |_, _| {});
            // 派发完，装过效果的那块缓冲区又回到队列里，下一轮直接用。
            assert!(front.effects.queue.capacity() >= 8, "round {round}");
        }
    }

    #[test]
    fn both_buffers_are_kept_when_dispatch_reenters() {
        let mut front = Front::default();
        for round in 0..3 {
            front.effects.push_app(AppEffect::RequestAttention);
            // 派发时调回 Session，推了一批新效果：它们进的是另一块缓冲区，那块也要留下来。
            EffectQueue::drain(
                &mut front,
                |f| &mut f.effects,
                |f, effect| {
                    if matches!(effect, Effect::App(AppEffect::RequestAttention)) {
                        for _ in 0..8 {
                            f.effects.push_window(WIN, WindowEffect::ImeCancel);
                        }
                    }
                },
            );
            let q = &front.effects;
            assert!(
                q.queue.capacity() > 0 && q.batch.capacity() > 0,
                "round {round}: {} {}",
                q.queue.capacity(),
                q.batch.capacity()
            );
        }
    }

    #[test]
    fn debug_output_hides_titles() {
        let shown = format!("{:?}", set_title("ssh secret-host"));
        assert_eq!(shown, "Window(WindowId(7), SetTitle(15 bytes))");
    }

    /// tooltip 和 tab 的说明可能带 agent 给的路径、命令行，Debug 只给字节数。
    #[test]
    fn debug_output_hides_tooltips_and_details() {
        let tip = WindowEffect::SetTooltip(Some("Error\n~/secret failed".into()));
        assert_eq!(format!("{tip:?}"), "SetTooltip(21 bytes)");
        assert_eq!(
            format!("{:?}", WindowEffect::SetTooltip(None)),
            "SetTooltip(None)"
        );
        let tab = NativeTab {
            id: TabId::from_raw(1),
            title: "zsh".into(),
            status: Some(TabStatus::Error),
            tooltip: Some("Error"),
            exited: false,
            detail: Some("~/secret failed".into()),
        };
        let shown = format!("{tab:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert!(shown.contains("detail_bytes: Some(15)"), "{shown}");
        // 整串比对：多打一个字段也会挂。
        assert_eq!(
            shown,
            "NativeTab { id: TabId(1), title: <3 bytes>, status: Some(Error), exited: false, detail_bytes: Some(15) }"
        );
    }

    #[test]
    fn sheet_effects_go_to_their_window_and_activation_to_the_app() {
        let mut queue = EffectQueue::default();
        let win = WindowId(7);
        queue.push_sheets(
            win,
            vec![dialog::Effect::Activate, dialog::Effect::Dismiss(3)],
        );
        let mut seen = Vec::new();
        EffectQueue::drain(&mut queue, |q| q, |_, effect| seen.push(effect));
        assert!(matches!(
            seen.as_slice(),
            [
                Effect::App(AppEffect::Activate),
                Effect::Window(WindowId(7), WindowEffect::DismissSheet(3)),
            ]
        ));
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "nested effect dispatch")]
    fn nested_dispatch_is_a_front_end_bug() {
        let mut front = Front::default();
        front.effects.push_app(AppEffect::RequestAttention);
        EffectQueue::drain(
            &mut front,
            |f| &mut f.effects,
            |f, _| EffectQueue::drain(f, |f| &mut f.effects, |_, _| {}),
        );
    }

    struct Quiet;

    impl Host for Quiet {
        fn clipboard_snapshot(&mut self) -> ClipboardSnapshot {
            ClipboardSnapshot {
                change_count: None,
                kinds: crate::paste::ClipboardKinds::empty(),
            }
        }
        fn clipboard_read_text(&mut self) -> Option<String> {
            None
        }
        fn clipboard_read_file_urls(&mut self) -> Vec<PathBuf> {
            Vec::new()
        }
        fn clipboard_png_reader(&mut self) -> PngReader {
            Box::new(|| Ok(None))
        }
        fn clipboard_write(&mut self, _: String) {}
    }

    /// 放了锁就能调。
    #[test]
    fn the_host_can_be_called_without_a_terminal_lock() {
        let mut host = Unlocked(Box::new(Quiet));
        let core = sotty_term::sync::FairMutex::new(());
        drop(core.lock());
        host.clipboard_write("x".into());
        assert_eq!(host.clipboard_read_text(), None);
    }

    /// 拿着终端内核的锁调 Host：debug 构建当场 panic。
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "Host::clipboard_write called while holding a terminal lock")]
    fn calling_the_host_under_a_terminal_lock_panics() {
        let mut host = Unlocked(Box::new(Quiet));
        let core = sotty_term::sync::FairMutex::new(());
        let _held = core.lock();
        host.clipboard_write("x".into());
    }
}
