//! 应用逻辑：tab 和 pane、命令、配置、渲染调度（`docs/design/macos-shell.md` §3）。和窗口系统
//! 无关：前端（winit 的在 kelp-app 的 `app.rs`，以后 Swift 外壳经 kelp-ffi）把输入和窗口的情况
//! 推进来，Session 把要窗口做的事排成效果（[`crate::host::Effect`]），由前端在调用返回后派发。
//!
//! 每个 tab 一个 [`Pane`]：PTY 线程解析输出，经 [`MainQueue`] 把唤醒和内核事件送回来。

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::rc::Rc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use crate::dialog::Sheets;
use crate::dialog::{Answer, DialogSpec, NoticeKind, NoticeSpec, Pending};
use crate::host::{AppEffect, CursorShape, EffectQueue, Host, Unlocked, WindowEffect};
use crate::input::{HeldKeys, KeyInput, closes_exited_pane};
use crate::main_queue::{MainQueue, MainSender, Waker};
use crate::window::{SurfaceTargetUnsafe, TitlebarMetrics, WindowId};
use kelp_core::{ClipboardKind, ClipboardPolicy, GridSize, KeyState, TermEvent, ViewportScroll};
use kelp_term::io::PtyListener;
use log::{debug, error, info, warn};

use kelp_core::{Appearance, ViewPoint};
use kelp_render::theme::{Theme, UiColors};
use kelp_render::ui::{Rect, UiList};
use kelp_render::{FontConfig, FrameOutcome, GpuContext, Preedit, Renderer, SkipReason};

#[cfg(unix)]
use crate::bin_dir;
use crate::chrome::{
    self, Chrome, ChromeInput, ChromeMode, SidebarDrag, SidebarState, TabPlacement,
};
use crate::commands::{self, Action, CommandState, Dispatch, Platform};
use crate::config::{self, Config, SplitFill, ThemeSpec, WindowConfig};
use crate::context_menu::{self, Facts, Item};
use crate::frame::{Wake, window_wake};
use crate::host::{NativeTab, TabLayout};
use crate::ipc::{self, IpcSink, Tokens};
use crate::pane::{Pane, SharedCore, SpawnOptions, WakeupGate};
use crate::pane_tree::{
    Axis, Direction, Divider, DividerId, Layout, LayoutParams, PaneId, PaneTree, SplitDir,
};
use crate::panes::Panes;
use crate::paste::{self, PasteSource};
use crate::paths::Paths;
use crate::probe;
use crate::reload;
use crate::setup::{CoreFactory, render_config, term_config};
use crate::shell_integration;
use crate::sidebar_anim::SidebarAnim;
use crate::split_chrome;
use crate::state_file;
use crate::status;
use crate::tabbar::{self, Hit, TabBarModel, TabItem, TabStatus};
use crate::tabdrag::{Release, TabDrag};
use crate::tabs::{TabId, TabIds, TabList};
use crate::themes;
use crate::view_text::ViewText;

#[derive(Debug)]
pub enum MainMsg {
    /// 某个 pane 的内核有新内容，PTY 线程已经用 [`WakeupGate`] 合并过（§1.3）。
    Wakeup(PaneId),
    /// 一批内核事件（不含 Damage），PTY 线程放锁后发出。
    CoreEvents(PaneId, Vec<TermEvent>),
    ChildExit(PaneId, Option<ExitStatus>),
    /// 原生菜单项被选中：哪个窗口接住的（None 是 app 接住的，只做和窗口无关的命令），
    /// 编号是命令表下标，最后是不是按住快捷键产生的自动重复。
    Command(Option<WindowId>, crate::spec::CommandId, bool),
    /// 渲染器的字形 worker 光栅化完了，再画一帧。
    RenderWake,
    /// 校验过 token 的 hook 原始事件（IPC 线程发来）。
    AgentEvent(kelp_ipc::AgentEvent),
    /// 校验过 token 的状态上报。
    AgentReport(kelp_ipc::AgentReport),
    /// 进程探测线程的结果。
    AgentProbe(probe::ProbeResult),
    /// `session.list`：主线程把会话列表发回给 IPC 线程。`bool` 是要不要给标题和工作目录
    /// （[`IpcSink::session_list`] 的 `reveal`）。
    SessionList(mpsc::Sender<Vec<kelp_ipc::SessionInfo>>, bool),
    /// 配置文件或者主题文件变了（notify 的线程发来，还没去抖）。
    ConfigChanged,
    /// Settings… 交给文本编辑器之后，`open` 在后台失败了，内容是给用户看的原因。
    SettingsFailed(String),
    /// 确认 sheet 收起了（[`Sheets::resolve`]）。被程序收起的回答是取消。
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    DialogResult {
        id: u64,
        answer: Answer,
    },
    /// 提示 sheet 收起了（[`Sheets::ended`]）。
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    SheetEnded(u64),
    /// 就地改名结束了（[`WindowEffect::BeginInlineEdit`] 的 `id`）：提交时带输入框里的文字，
    /// 取消时为 None。已经丢掉的编辑回来的结果不算。
    InlineEditEnded {
        id: u64,
        text: Option<String>,
    },
    /// 右键菜单的项被选中（编号见 `context_menu`），作用在弹菜单时记下的
    /// [`ContextTarget`] 上。
    ContextCommand(crate::spec::CommandId),
    /// 系统要退出（Dock 的 Quit、关机、注销），等 app 答复（kelp-shell.md §7）。
    TerminateRequested,
    /// 缺字体的说明在后台算好了（[`Session::report_problems`]）。代号不是最新的就丢掉。
    ConfigProblems(u64, ProblemReport),
    /// 设置窗口（SwiftUI）发回的事件，JSON。
    SettingsEvent(String),
    /// ⌘V 的图片在后台读完、存好了（[`Session::read_image_later`]）。
    #[cfg(unix)]
    ImageRead(ImageRead),
}

/// 后台读剪贴板图片、存文件的结果。`id` 对应 [`Session::image_pastes`] 里的那一次读。
#[cfg(unix)]
#[derive(Debug)]
pub struct ImageRead {
    id: u64,
    outcome: ImageOutcome,
}

#[cfg(unix)]
#[derive(Debug)]
enum ImageOutcome {
    /// 剪贴板里已经没有图片了（看类型和读之间换了内容），或者转不了。
    Nothing,
    /// 有图片，但不能粘贴（太大）。
    Unusable(paste::PngError),
    Saved(SavedImage),
    /// 存不了（目录不对、磁盘满了）。
    Failed(std::io::Error),
}

/// 后台存好的图片文件，交给 [`paste::PasteStore::saved`] 登记以前归它管：消息没送到（Session
/// 已经没了，进程还在），或者送到了但没处理就丢掉了，析构时删掉文件，不留下没人登记的截图。
#[cfg(unix)]
#[derive(Debug)]
struct SavedImage(Option<PathBuf>);

#[cfg(unix)]
impl SavedImage {
    /// 交出路径，之后由调用方负责（登记进 [`paste::PasteStore`]）。
    fn take(mut self) -> PathBuf {
        self.0.take().expect("taken once")
    }
}

#[cfg(unix)]
impl Drop for SavedImage {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// 交给读图线程的一次读图（[`Session::send_image_job`]）。
#[cfg(unix)]
struct ImageJob {
    id: u64,
    read: crate::host::PngReader,
    saver: paste::Saver,
}

#[cfg(unix)]
impl ImageJob {
    /// 读出来（只有 TIFF 时转成 PNG）、存成文件。`alive` 是假的（Session 已经释放或者
    /// `shutdown` 了）时返回 None：还没开始的不读，读完的不存（`PasteStore` 可能已经清理过，
    /// 存的话会把目录建回来）。
    ///
    /// 中途 panic 了也给一个结果：读图线程后面还排着别的 ⌘V，这一次也不该一直挂在
    /// [`Session::image_pastes`] 里。`catch_unwind` 只接得住 Rust 的 panic：`saver.save` 写到
    /// 一半 panic 时留下没登记的半截文件，等下次启动的 `sweep_dead` 删；读图回调里的 ObjC 异常、
    /// Swift 那边的崩溃接不住。
    fn run(self, alive: &AtomicBool) -> Option<ImageRead> {
        let wanted = || alive.load(Ordering::Acquire);
        if !wanted() {
            return None;
        }
        let ImageJob { id, read, saver } = self;
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || match read() {
                Ok(None) => Some(ImageOutcome::Nothing),
                Err(err) => Some(ImageOutcome::Unusable(err)),
                Ok(Some(_)) if !wanted() => None,
                Ok(Some(png)) => Some(match saver.save(&png) {
                    Ok(path) => ImageOutcome::Saved(SavedImage(Some(path))),
                    Err(err) if err.kind() == std::io::ErrorKind::FileTooLarge => {
                        ImageOutcome::Unusable(paste::PngError::TooLarge {
                            bytes: png.len() as u64,
                        })
                    }
                    Err(err) => ImageOutcome::Failed(err),
                }),
            }))
            .unwrap_or_else(|_| {
                Some(ImageOutcome::Failed(std::io::Error::other(
                    "Kelp couldn't read the image from the clipboard.",
                )))
            })?;
        Some(ImageRead { id, outcome })
    }
}

/// 读图线程（[`Session::send_image_job`]）。析构时（Session 释放、[`Session::shutdown`]）
/// 告诉线程不要再读：排着的任务丢掉，正在读的读完不存。
#[cfg(unix)]
struct ImageWorker {
    tx: mpsc::Sender<ImageJob>,
    alive: Arc<AtomicBool>,
}

#[cfg(unix)]
impl ImageWorker {
    fn start(main_tx: MainSender<MainMsg>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<ImageJob>();
        let alive = Arc::new(AtomicBool::new(true));
        let wanted = alive.clone();
        std::thread::Builder::new()
            .name("kelp-paste-image".into())
            .spawn(move || {
                // 发送端没了、排着的也取完了才退出；不要了的任务 run 直接丢掉，不白读剪贴板、
                // 不白转 TIFF。
                for job in rx {
                    if let Some(read) = job.run(&wanted) {
                        // 送不到（Session 已经没了）时消息丢掉，存好的文件由 SavedImage 删掉。
                        main_tx.send(MainMsg::ImageRead(read));
                    }
                }
            })?;
        Ok(ImageWorker { tx, alive })
    }
}

#[cfg(unix)]
impl Drop for ImageWorker {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

/// 正在后台读的一次图片（[`Session::read_image_later`]）。
#[cfg(unix)]
struct ImagePaste {
    id: u64,
    /// 发起时剪贴板的版本号。
    change_count: Option<i64>,
    /// 等着粘贴的 pane，按按下 ⌘V 的顺序，每个只记一次。
    panes: Vec<PaneId>,
}

/// 粘贴确认回来时要不要发出去：用户选了粘贴，而且它的 tab 还是活动 tab（确认之前切走或者
/// 关掉了 tab 就作废，不会粘到别的 tab 里）。
fn paste_applies(tab: TabId, answer: &Answer, active: Option<TabId>) -> bool {
    *answer == Answer::Confirm && active == Some(tab)
}

fn confirm_spec(title: &str, body: String, confirm_label: &str) -> DialogSpec {
    DialogSpec {
        title: title.to_owned(),
        body,
        confirm_label: confirm_label.to_owned(),
        cancel_label: "Cancel".to_owned(),
    }
}

/// 有风险的粘贴要问的话（标题、正文）。
fn paste_prompt(risk: kelp_core::PasteRisk) -> (&'static str, &'static str) {
    match risk {
        kelp_core::PasteRisk::MultipleLines => (
            "Paste multiple lines?",
            "The shell may run each line as a command.",
        ),
        kelp_core::PasteRisk::ControlCharacters => (
            "Paste text with control characters?",
            "The text contains characters a program could treat as commands or that change how it looks.",
        ),
    }
}

/// IPC 线程 → 主线程。
struct ProxySink(MainSender<MainMsg>);

impl ProxySink {
    fn send(&self, event: MainMsg) -> bool {
        self.0.send(event)
    }
}

impl IpcSink for ProxySink {
    fn agent_event(&self, event: kelp_ipc::AgentEvent) {
        self.send(MainMsg::AgentEvent(event));
    }

    fn agent_report(&self, report: kelp_ipc::AgentReport) {
        self.send(MainMsg::AgentReport(report));
    }

    fn session_list(&self, reveal: bool) -> Option<Vec<kelp_ipc::SessionInfo>> {
        let (tx, rx) = mpsc::channel();
        if !self.send(MainMsg::SessionList(tx, reveal)) {
            return None;
        }
        rx.recv_timeout(Duration::from_secs(1)).ok()
    }
}

/// PTY 线程 → 主线程。
struct ProxyListener {
    pane: PaneId,
    main_tx: MainSender<MainMsg>,
    gate: WakeupGate,
}

impl PtyListener for ProxyListener {
    fn wakeup(&self) {
        if self.gate.arm() {
            self.main_tx.send(MainMsg::Wakeup(self.pane));
        }
    }

    fn events(&self, events: Vec<TermEvent>) {
        self.main_tx.send(MainMsg::CoreEvents(self.pane, events));
    }

    fn child_exit(&self, status: Option<ExitStatus>) {
        self.main_tx.send(MainMsg::ChildExit(self.pane, status));
    }
}

/// 窗口接上的视图：渲染器、布局、sheet 和画帧要的缓存（[`Session::attach_window`] 建）。
struct View {
    /// 和外层 [`WindowState::id`] 相同，推窗口效果时用。
    id: WindowId,
    renderer: Renderer,
    /// 渲染器按窗口尺寸和字体度量算出的网格，所有 pane 共用。
    grid: GridState,
    /// tab 栏、侧栏、标题栏是 Session 画还是前端用原生控件画。
    chrome_mode: ChromeMode,
    /// 上次发给原生 tab 栏的内容和布局（Native，[`Session::sync_native_chrome`]）。
    sent_tabs: Option<NativeTabsKey>,
    sent_tab_layout: Option<TabLayout>,
    /// 窗口里各区域的位置（tab 栏、网格、拖动区），窗口尺寸、全屏、scale 变化时重算。
    chrome: Chrome,
    /// 算出 `chrome` 的输入，和上次 `Resized`（或 scale 变化）的时间：全屏时据此忽略菜单栏
    /// 滑出造成的标题栏变化（`chrome::settled_input`）。
    chrome_input: ChromeInput,
    resized_at: Instant,
    /// 用户正在拖窗口边缘改尺寸（[`Session::set_live_resize`]）：这期间网格不居中。
    live_resize: bool,
    /// 拖动期间下一次回来看拖动结束了没有（winit 没有结束的事件，见 `set_live_resize`）。
    live_resize_check: Option<Instant>,
    /// 渲染器现在居不居中网格（[`Session::sync_centering`]）。
    center_grid: bool,
    /// 渲染器正在用的 scale factor。物理像素和逻辑 pt 的换算都用它，不用
    /// `window.scale_factor()`：`set_scale_factor` 失败时渲染器还停在旧值，两边要一致。
    scale: f64,
    focused: bool,
    occluded: bool,
    /// 失败帧的重试节奏。
    retry: FrameRetry,
    /// 上次交给 `set_ime_cursor_area` 的矩形，只在变化时再调（§3.2）。
    ime_area: Option<Rect>,
    /// tab 栏的绘制命令，和上次据以构建它的模型、布局。模型没变就不重建。
    tab_ui: UiList,
    tab_bar: Option<TabBarKey>,
    /// 指针在 tab 栏上的位置（悬停的 tab、关闭按钮或加号）。
    tab_hover: Option<Hit>,
    /// tab 太多放不下时整排平移出去的长度（逻辑 pt），滚轮改它。活动 tab 或 tab 数变了
    /// 之后（`tab_revealed` 对不上）先平移到露出活动 tab，见 [`tab_scroll`]。
    tab_scroll: f32,
    tab_revealed: Option<(usize, usize, Chrome)>,
    /// 就地改名（[`Session::begin_rename`]）：开始了、还没收到结果的编辑。通常最多一个；提交了
    /// 一个、结果还在路上时又开始下一个，会有两个。最后一个是正在编辑的。
    renames: Vec<Renaming>,
    /// 设给窗口的最小尺寸（逻辑 pt），只在变了时才调 winit。
    min_size: (f32, f32),
    /// 当前设在 view 上的原生 tooltip（见 `update_tooltip`），只在变化时才调 AppKit。
    tooltip: Option<&'static str>,
    /// 左下角显示悬停链接真实 URI 的状态条，和上次据以构建它的文字、窗口尺寸。
    status_ui: UiList,
    status: Option<(Option<String>, Rect, UiColors)>,
    /// 浮层滚动条的绘制命令（每帧按状态重建，命令只有一两条）。
    scroll_ui: UiList,
    /// pane 的抓手（`pane_handle`），每帧按 `WindowState::handle` 重建。
    handle_ui: UiList,
    /// 上一帧活动 tab 的布局（每帧重算，复用分配），和按它生成的分隔线、失焦变暗
    /// （`split_chrome`，每帧重建）。
    split_layout: Layout,
    split_ui: UiList,
    /// GPU 设备丢了：提示过一次，之后不再画帧。
    gpu: crate::gpu_loss::GpuLoss,
    /// 前端推送的标题栏几何（[`Session::set_titlebar`]）。
    titlebar: TitlebarMetrics,
    /// 收到过标题栏几何、按它排过版。窗口显示之后前端才推第一次（显示前读到的可能是旧的），
    /// 那时才定下第一个网格。
    laid_out: bool,
    /// 窗口上的 sheet 排队（appcore `dialog`）。
    #[cfg(target_os = "macos")]
    sheets: Sheets,
    /// 要画一帧（[`Session::redraw`]）。不排进效果队列：一轮里可能请求很多次，前端派发完
    /// 取一次（[`Session::take_frames_wanted`]）。
    frame_wanted: Cell<bool>,
    /// 拿着唤醒闸的 pane（[`Session::hold_wakeup`]）：它们的输出这个窗口下一帧一起画，画之前
    /// 不再唤醒。
    held: Vec<PaneId>,
    /// 第一个闸是什么时候拿住的。拿太久（[`WAKEUP_HOLD_MAX`]）就放掉。
    held_since: Option<Instant>,
    /// 到了 [`WAKEUP_HOLD_MAX`] 还没画、靠兜底放掉的次数（测试看）。
    held_expired: u32,
    /// 这一轮拖进来的文件（[`Session::file_dropped`]），tick 时一起粘贴。
    dropped: Vec<PathBuf>,
    /// 透明背景暂时退回不透明：原生全屏，或者系统开了"减少透明度"（[`Session::sync_opacity`]）。
    force_opaque: bool,
    /// 能用玻璃侧栏：系统有 `NSGlassEffectView`，没开"减少透明度"（[`Session::sync_opacity`]）。
    glass_available: bool,
    /// 上次发出去的 [`WindowEffect::SetBackdrop`]，没发过时是默认的 (false, None)。
    backdrop: (bool, Option<Rect>),
    /// 这一帧挖空的侧栏矩形，露出下面的玻璃（[`Session::sync_backdrop`]）。
    glass: Option<Rect>,
    /// 玻璃侧栏要渲染器打开 `see_through`。
    see_through: bool,
    /// 背景刚从透明回到不透明，layer 和窗口还没切（[`Session::sync_background_opacity`]）。
    opaque_hold: OpaqueHold,
    /// 上次发给窗口的背景（[`WindowEffect::SetBackground`]），一样的不重发。
    sent_background: ([u8; 3], f32),
}

/// 一个窗口。外层是窗口自己的模型：tab 列表、侧栏、指针和手势、光标闪烁；`view` 是接上的
/// 视图（[`View`]）。
///
/// 生产代码里 `view` 总是 Some（[`Session::attach_window`] 建的窗口）；只有测试里是 None：
/// 没有视图的窗口只能用 cfg(test) 的 [`Session::headless_window`] 建，不开窗口也能测 tab 和
/// pane。生产代码取视图一律经 [`Windows::view`]、[`Windows::view_mut`]，None 时照"没有这个
/// 窗口"处理，不 unwrap。
struct WindowState {
    id: WindowId,
    tabs: TabList,
    /// 侧栏的宽度和是否折叠（kelp-shell.md §4.2）。窗口建好时从状态文件读（`attach_window`）。
    sidebar: SidebarState,
    /// 正在拖侧栏的分隔条。
    sidebar_drag: Option<SidebarDrag>,
    /// 拖分隔条拖过了收起的界线：待收起，松手就收起（[`SidebarDrag::overshoot`]）。值是画出来
    /// 的边缘比真实宽度再往里退多少（逻辑 pt），只用来画，`sidebar` 停在最小宽度。
    sidebar_collapsing: Option<f32>,
    /// 侧栏正在滑进滑出（⌃⌘S、开关、菜单切换时）；没在动时为 None。`sidebar` 已经是终点的
    /// 状态，只有画帧时用到它（[`Session::sliding_chrome`]）。
    sidebar_anim: Option<SidebarAnim>,
    /// 上次点侧栏开关的时间。开关点了就换位置（侧栏头部和网格上方那一条之间），双击的第二下会
    /// 落在拖动区上，不能当成双击标题栏去缩放窗口。
    sidebar_toggled_at: Option<Instant>,
    /// 鼠标指针在窗口里的物理像素位置，离开窗口时为 None。
    pointer: Option<(f64, f64)>,
    /// 在哪个 tab 的 × 上按下了鼠标，松开时用来确认。
    pressed_close: Option<TabId>,
    /// tab 上的双击（重命名）。
    tab_presses: DoublePress<TabId>,
    /// 在 tab 上按下了鼠标：可能是单击，也可能开始拖动排序（`tabdrag`）。记下 TabId，松开时
    /// 确认那个位置上还是同一个 tab（期间可能有 tab 退出关掉了）。
    tab_drag: Option<(TabDrag, TabId)>,
    /// 指针现在是拖动用的箭头（在侧栏分隔条或分屏的分隔线上，或者正在拖它们），是哪一种。
    grip_cursor: Option<CursorShape>,
    /// 正在拖分屏的分隔线。
    split_drag: Option<SplitDrag>,
    /// 分隔线上的双击（等分），前端不给连击次数时自己数。
    divider_presses: DoublePress<DividerId>,
    /// 这次左键按下只是把焦点切到别的 pane（splits.md §1），对应的松开也不交给程序和选区。
    focus_click: bool,
    /// 触控板像素级滚动攒下的不满一行的余数。
    pixel_scroll: crate::mouse::PixelScroll,
    /// 网格上的鼠标手势：连击计数、正在拖的选区或正在上报给程序的按键。
    mouse: crate::mouse::Pointer,
    /// 网格上左键的连击计数，交给 `mouse`。
    clicks: crate::mouse::Clicks,
    /// 拖选区到网格外时，下一次自动滚动的时间。
    autoscroll_at: Option<Instant>,
    /// 浮层滚动条的显示状态（悬停、拖动、滚动后显示到什么时候）。
    scrollbar: crate::scrollbar::Scrollbar,
    /// 显示着抓手的 pane，和指针在不在它的命中区里（[`Session::handle_under`]）。
    handle: Option<(PaneId, bool)>,
    /// 上一帧的焦点 pane 是哪个、视口偏移多少：偏移变了说明滚动过，滚动条要显示一会儿。
    scroll_seen: Option<(PaneId, usize)>,
    /// 光标闪烁（跟着程序的 blinking；失焦、10 s 没有输入输出时常亮）。
    blink: crate::blink::Blink,
    /// 为光标和文字闪烁定的下一次醒来（两者较早的那个），到点重画。
    blink_wake_at: Option<Instant>,
    /// 上一帧画出来的 pane 里有没有闪烁的字（SGR 5）：有才为文字闪烁定时醒来。
    text_blinking: bool,
    /// 窗口视图的 Services 和无障碍读的文字（活动 pane），见 view_text。
    view_text: Rc<ViewText>,
    /// 按下已经交给内核、还没松开的键，以及收到按下的 pane。窗口失焦时补发松开。
    held_keys: HeldKeys,
    /// 新窗口一开始放什么（[`Seed`]），第一次定下网格时用掉。
    seed: Option<Seed>,
    /// 正在关这个窗口（[`Session::close_window`]）：关掉最后一个 tab 时不再关一次窗口。
    closing: bool,
    view: Option<View>,
}

impl WindowState {
    /// 新窗口：侧栏按配置的宽度展开，前端视图接上之前 `view` 是 None。
    fn new(id: WindowId, config: &Config, view: Option<View>) -> Self {
        WindowState {
            id,
            tabs: TabList::default(),
            sidebar: SidebarState::new(config.window.sidebar_width, false),
            sidebar_drag: None,
            sidebar_collapsing: None,
            sidebar_anim: None,
            sidebar_toggled_at: None,
            pointer: None,
            pressed_close: None,
            tab_presses: DoublePress::default(),
            tab_drag: None,
            grip_cursor: None,
            split_drag: None,
            divider_presses: DoublePress::default(),
            focus_click: false,
            pixel_scroll: Default::default(),
            mouse: Default::default(),
            clicks: Default::default(),
            autoscroll_at: None,
            scrollbar: Default::default(),
            handle: None,
            scroll_seen: None,
            blink: crate::blink::Blink::new(config.cursor.blink, Instant::now()),
            blink_wake_at: None,
            text_blinking: false,
            view_text: Rc::default(),
            held_keys: HeldKeys::default(),
            seed: None,
            closing: false,
            view,
        }
    }

    /// 普通的 tab 栏布局（不算拖动）。
    fn tab_layout(&self, v: &View) -> tabbar::Layout {
        tab_layout(v, self.tabs.len(), self.tabs.active_index())
    }

    /// 正在进行的 tab 按下或拖动，`from` 按 TabId 重新找过：拖动期间前面的 tab 可能关掉了，
    /// 下标会变。被拖的 tab 自己没了时为 None。
    fn current_tab_drag(&self) -> Option<TabDrag> {
        let (drag, id) = self.tab_drag.as_ref()?;
        let from = self.tabs.iter().position(|t| t == *id)?;
        Some(drag.clone().with_from(from))
    }

    /// 正在拖动（已经过了阈值）的 tab 的位置。
    fn dragged_tab(&self) -> Option<usize> {
        self.current_tab_drag()
            .filter(TabDrag::dragging)
            .map(|drag| drag.from())
    }

    /// 要画的 tab 栏布局：拖动中其他 tab 让位、被拖的跟着指针；没在拖时就是普通布局。
    fn arranged_tab_layout(&self, v: &View) -> tabbar::Layout {
        let layout = self.tab_layout(v);
        match self.current_tab_drag() {
            Some(drag) if drag.dragging() => drag.arrange(&layout),
            _ => layout,
        }
    }

    /// 就地改名的输入框放在 `tab` 的标题区的哪里。tab 不在了时为 None。一直给状态图标留着
    /// 位置：agent 的状态随时会变，图标出现、消失时输入框不挪，也就不会因为"标题挪了位置"
    /// 被提交。
    fn title_rect(&self, layout: &tabbar::Layout, tab: TabId) -> Option<Rect> {
        let i = self.tabs.iter().position(|t| t == tab)?;
        layout.tabs.get(i).map(|t| t.title_for(true))
    }

    /// 正在就地改名的 tab：输入框盖在它的标题上，标题不画。提交了、结果还没回来时也算，免得
    /// 旧标题闪一下。
    fn renaming_tab(&self) -> Option<TabId> {
        self.view.as_ref()?.renames.last().map(|r| r.tab)
    }

    /// 拖动中松手会落到的那一格（没让位时的位置）。
    fn tab_drop_slot(&self) -> Option<Rect> {
        let w = self.view.as_ref()?;
        let drag = self.current_tab_drag()?;
        let layout = self.tab_layout(w);
        let slot = drag.drop_slot(&layout)?;
        layout.tabs.get(slot).map(|t| t.tab)
    }
}

/// 所有窗口，按打开的顺序。按 id 线性找：【推断】窗口一般是个位数。只借用这一个字段，
/// 拿着窗口时还能用 Session 的别的字段（效果、pane）。
#[derive(Default)]
struct Windows(Vec<WindowState>);

impl Windows {
    fn get(&self, id: WindowId) -> Option<&WindowState> {
        self.0.iter().find(|w| w.id == id)
    }

    fn get_mut(&mut self, id: WindowId) -> Option<&mut WindowState> {
        self.0.iter_mut().find(|w| w.id == id)
    }

    /// 窗口的视图。生产代码里有窗口就有视图（[`WindowState`]）。
    fn view(&self, id: WindowId) -> Option<&View> {
        self.get(id)?.view.as_ref()
    }

    fn view_mut(&mut self, id: WindowId) -> Option<&mut View> {
        self.get_mut(id)?.view.as_mut()
    }

    fn iter(&self) -> impl Iterator<Item = &WindowState> {
        self.0.iter()
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = &mut WindowState> {
        self.0.iter_mut()
    }

    fn views(&self) -> impl Iterator<Item = &View> {
        self.0.iter().filter_map(|w| w.view.as_ref())
    }

    fn views_mut(&mut self) -> impl Iterator<Item = &mut View> {
        self.0.iter_mut().filter_map(|w| w.view.as_mut())
    }

    /// 所有窗口的 id：要对每个窗口调 Session 的方法时先取出来。
    fn ids(&self) -> Vec<WindowId> {
        self.0.iter().map(|w| w.id).collect()
    }

    /// `tab` 在哪个窗口里。扫一遍各窗口的 tab 列表，不另存索引（macos-shell.md 第 4b 阶段）。
    fn of_tab(&self, tab: TabId) -> Option<WindowId> {
        self.0
            .iter()
            .find(|w| w.tabs.iter().any(|t| t == tab))
            .map(|w| w.id)
    }

    /// 第一个窗口。只给确实没有窗口可依的地方用：start 开第一个 tab、winit 前端的菜单快照、
    /// 帧测量。
    fn first_id(&self) -> Option<WindowId> {
        self.0.first().map(|w| w.id)
    }

    fn remove(&mut self, id: WindowId) -> Option<WindowState> {
        let i = self.0.iter().position(|w| w.id == id)?;
        Some(self.0.remove(i))
    }

    fn push(&mut self, window: WindowState) {
        self.0.push(window);
    }

    /// 除了 `win` 还有没有不在关的窗口（关掉 `win` 以后 app 还要不要留着）。
    fn others_open(&self, win: WindowId) -> bool {
        self.0.iter().any(|w| w.id != win && !w.closing)
    }
}

/// 新窗口一开始放什么（macos-shell.md 第 4b 阶段第 9 节）。New Window 时登记，前端建窗口时
/// 按 seed id 交回来。
#[derive(Debug, PartialEq)]
enum Seed {
    /// 开一个 tab，工作目录是这个；None 时用主目录。
    Cwd(Option<PathBuf>),
    /// 把这个 tab 挪过来，不另开 tab。用掉之前 tab 一直在原来的窗口 `from` 里；新窗口出来时
    /// 它已经不在 `from` 里（关了，或者被拖进了别的窗口）就不去抢，当作没有 seed。
    Tab { tab: TabId, from: WindowId },
}

/// 同时等着建窗口的 seed 最多几个；超过 [`SEED_TTL`] 没用掉的丢掉。前端建窗口一直失败时，
/// 表不会一直涨。
const MAX_SEEDS: usize = 8;
const SEED_TTL: Duration = Duration::from_secs(10);

/// 退出时最多等多久让 PTY 线程挂断子进程、收完尸（[`Session::shutdown`]）。实测（经 C ABI 量
/// `kelp_app_free` 的耗时，各 10 次）：停在提示符的 p50 13.1 ms，刚 start 就 free 的 p50 14.2 ms，
/// 不等时都是 0.3–0.4 ms。这是 PTY 线程的 drop 还按 10 ms 轮询时量的；改用 kqueue 等子进程退出
/// 以后，drop 本身的 p50 从 14.3–14.9 ms 降到 1.0–1.5 ms（kelp-term `pty_hangup` 的
/// `drop_timing`），`kelp_app_free` 没有重新量。直接子进程不理挂断时等满（300–310 ms）。
///
/// 【推断】补发 SIGHUP 在关 master 之后 100、200、300 ms，300 ms 那次多半已经过了期限，所以
/// 只能盖住关 master 之后约 200 ms 内出生的 shell（kelp-term `pty::unix` 的 Drop）。
const PTY_EXIT_WAIT: Duration = Duration::from_millis(300);

/// 唤醒闸最多拿多久（[`Session::hold_wakeup`]）。正常时下一个 vsync（120 Hz 8.3 ms、60 Hz
/// 16.7 ms）就放；到这个时间还没画，就是前端不画了，放掉免得输出一直不唤醒。
const WAKEUP_HOLD_MAX: Duration = Duration::from_millis(100);

/// 背景从透明回到不透明时，layer 和窗口晚一帧切成 opaque（[`Session::sync_background_opacity`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpaqueHold {
    Off,
    /// 改了，还没按不透明画过。
    Pending,
    /// 已经按不透明画了一帧，下一帧切。
    Drawn,
}

pub struct Session {
    /// 后台线程和原生回调回到主线程的队列，`main_tx` 是它的投递端。
    main_queue: MainQueue<MainMsg>,
    main_tx: MainSender<MainMsg>,
    /// `user_event` 取消息用的缓冲区，和队列交换着用，稳态下不分配。
    main_batch: Vec<MainMsg>,
    /// 发给前端的效果，前端在每次调用返回后派发（[`Session::effects`]）。
    effects: EffectQueue,
    /// 同步调用（剪贴板读写）。winit 前端是 kelp-app 的 `WinitHost`，测试换成假的。
    host: Unlocked,
    /// 启动时读到的用户配置。以后热重载时换成新的，再按差异重建字体、主题。
    config: Config,
    /// 读配置时发现的问题，窗口出来后告诉用户一次。
    config_problems: Vec<String>,
    /// 配置问题的提示：报过什么、哪一次报告是最新的（[`ProblemNotices`]）。
    notices: ProblemNotices,
    /// 上次选主题时的问题。报告在结束时才接上它（[`ProblemNotices::finish`]），系统换明暗时
    /// 只换掉这一部分。
    theme_problems: Vec<String>,
    /// 已经提示过缺 Nerd Font。只在用户换了字体族或回退列表之后才会再提示（改字号不算）。
    nerd_font_noted: bool,
    /// 监视配置和主题文件；起不来时为 None，只能用菜单的 Reload Configuration。
    config_watch: Option<(reload::Targets, reload::Watcher)>,
    /// 文件变化的去抖，到点后在 about_to_wait 里重读。
    reload_debounce: reload::Debounce,
    core_factory: Option<CoreFactory>,
    windows: Windows,
    /// 分配 TabId，所有窗口共用一份，不撞号。
    tab_ids: TabIds,
    /// 每个 tab 的 pane 树和所有 pane（[`Panes`]）。作用在 tab 上的操作落在它的焦点 pane 上。
    panes: Panes<Pane>,
    /// 按着的修饰键（前端推送，[`Session::set_modifiers`]），鼠标和滚轮用。
    mods: kelp_core::Modifiers,
    /// 系统的明暗（前端推送，[`Session::set_system_appearance`]），主题跟随系统时用。
    system_appearance: Appearance,
    /// app 在前台（前端推送，[`Session::set_app_active`]），Dock 图标跳不跳看它。
    app_active: bool,
    /// 前端能不能开新窗口（Swift 外壳能，winit 前端不能），New Window 的菜单项看它。
    can_open_windows: bool,
    /// 等着前端建窗口的 seed，按 [`AppEffect::NewWindow`] 带出去的 id 取。
    window_seeds: HashMap<u64, (Seed, Instant)>,
    next_seed: u64,
    /// [`Session::start`] 跑过了：之后建的窗口在第一次定下网格时自己开 tab。
    started: bool,
    /// 启动时的配置问题提示过了（第一个窗口定下网格时）。
    startup_reported: bool,
    /// key window（[`Session::focus_changed`]）：退出确认挂在它上面。
    key_window: Option<WindowId>,
    /// 没有窗口时要给的提示，下一个窗口显示出来时挂上（[`Session::notice`]）。
    #[cfg(target_os = "macos")]
    held_notices: Vec<NoticeSpec>,
    /// 上一次就地改名的编号（[`WindowEffect::BeginInlineEdit`] 的 `id`）。
    inline_edit_id: u64,
    /// 最近一次弹出的右键菜单是在哪个窗口、哪里点的。菜单关掉之后才发出选中的项，那时用它。
    context_target: Option<(WindowId, ContextTarget)>,
    /// 系统设置的"减弱动态效果"（前端推送，[`Session::set_reduce_motion`]）：开着时侧栏直接到位。
    reduce_motion: bool,
    /// 系统设置的"减少透明度"（前端推送，[`Session::set_reduce_transparency`]）。
    reduce_transparency: bool,
    /// 系统有没有玻璃（`NSGlassEffectView`，前端推送，[`Session::set_glass_supported`]）。
    glass_supported: bool,
    /// 侧栏状态写到哪里（`state_file`），窗口建好时读一次（`attach_window`）。单元测试里是
    /// None，要用的测试自己给一个临时目录，不碰真实的 HOME。
    state_path: Option<PathBuf>,
    /// 配置文件。用户主题在它旁边的 `themes` 目录。默认是 [`config::default_path`]（单元测试里是
    /// None），Swift 外壳的进程内测试换成临时目录（[`Session::set_config_path`]）。
    config_path: Option<PathBuf>,
    clipboard_policy: ClipboardPolicy,
    /// 后台的 agent 进程探测；起不来时为 None，只靠 hook 和 OSC 7501。
    prober: Option<probe::Prober>,
    /// 系统设置的双击间隔（前端推送，[`Session::set_double_click_interval`]）：网格上的连击和
    /// tab 上的双击都按它算。
    double_click: Duration,
    /// app 的版本号，经终端的 XTVERSION 应答报给程序（[`term_config`]）。
    version: &'static str,
    /// 为 agent 定的下一次醒来（融合窗口结束、补探测）。到点后在 about_to_wait 里处理。
    agent_wake_at: Option<Instant>,
    /// 本实例的 socket；起不来时为 None，pane 照常工作，只是收不到 hook 上报。
    ipc: Option<kelp_ipc::ServerHandle>,
    /// 放命令行工具软链接的目录（`KELP_BIN_DIR`）；找不到工具或建不了时为 None。
    #[cfg(unix)]
    bin_dir: Option<bin_dir::BinDir>,
    /// shell integration 脚本和命令行工具在哪（`paths`）。
    paths: Paths,
    tokens: Tokens,
    /// 运行时的字号（pt），Cmd+=/- 调的是它；Reset Font Size 回到 `config.font.size`。
    font_size: f32,
    /// Dock 图标：哪些 tab 跳过了，以及现在显示的角标（变了才设）。
    #[cfg(target_os = "macos")]
    attention: crate::attention::Attention<PaneId>,
    #[cfg(target_os = "macos")]
    dock_badge: Option<String>,
    /// 帧的统计（[`crate::frame_stats`]），和按时间表合成按键的一次性测量。
    #[cfg(feature = "frame-stats")]
    stats: crate::frame_stats::FrameStats,
    #[cfg(feature = "frame-stats")]
    bench: Option<crate::frame_bench::Bench>,
    /// 读图线程，第一次只有图片的 ⌘V 时才起（[`Session::send_image_job`]）。声明在
    /// `paste_store` 前面：字段按声明顺序析构，不经过 `shutdown` 直接释放 Session 时也和
    /// `shutdown` 一样，先让线程停下，再清理临时目录。
    #[cfg(unix)]
    image_worker: Option<ImageWorker>,
    /// ⌘V 只有图片时存的临时 PNG（[`paste::PasteStore`]），退出时删掉。
    #[cfg(unix)]
    paste_store: paste::PasteStore,
    /// 正在后台读的图片。同一份剪贴板内容（change_count 相同）只读一次。
    #[cfg(unix)]
    image_pastes: Vec<ImagePaste>,
    #[cfg(unix)]
    next_image_paste: u64,
    /// 所有 pane 的 PTY 线程，退出时等它们收完尸（[`Session::shutdown`]）。
    ptys: kelp_term::io::PtyTracker,
}

/// 对一个窗口求值的命令状态（按键分发、菜单校验）：tab 数、选区、侧栏、全屏都读这个窗口的。
struct WindowCommands<'a> {
    session: &'a Session,
    win: Option<WindowId>,
}

impl CommandState for WindowCommands<'_> {
    fn tab_count(&self) -> usize {
        self.win
            .and_then(|win| self.session.windows.get(win))
            .map_or(0, |w| w.tabs.len())
    }

    /// Copy 的菜单校验用，读内核，不像 `ViewText::has_selection` 那样读快照：⌘C 先过菜单校验，
    /// 快照里的选区截在视口里，选完再滚走的话 ⌘C 会被判成不能点、复制没反应。这比大量输出时
    /// 偶尔等几 ms 的锁更糟。
    fn has_selection(&self) -> bool {
        self.win
            .and_then(|win| self.session.active_pane(win))
            .is_some_and(|p| p.core().lock().has_selection())
    }

    fn tabs_on_side(&self) -> bool {
        self.session.config.window.tab_position != TabPlacement::Top
    }

    /// 没有窗口时按展开算（和以前 Session 上的侧栏默认展开一样）。
    fn sidebar_shown(&self) -> bool {
        self.win
            .and_then(|win| self.session.windows.get(win))
            .is_none_or(|w| !w.sidebar.collapsed)
    }

    /// 按前端最近推来的标题栏几何（[`Session::set_titlebar`]）。
    fn is_full_screen(&self) -> bool {
        self.win
            .and_then(|win| self.session.windows.view(win))
            .is_some_and(|v| v.titlebar.fullscreen)
    }

    fn can_open_windows(&self) -> bool {
        self.session.can_open_windows
    }

    fn has_window(&self) -> bool {
        self.win.is_some()
    }

    fn can_open_tab(&self) -> bool {
        self.win.is_some() || self.session.opens_window_for_new_tab()
    }

    fn pane_count(&self) -> usize {
        self.win
            .and_then(|win| self.session.active_tab(win))
            .and_then(|tab| self.session.panes.tree(tab))
            .map_or(0, PaneTree::len)
    }
}

impl Session {
    /// `core_factory` 为 `None` 时只开窗口和 tab，不启动 shell（还没有可用的内核后端）。
    /// `paths` 是 shell integration 脚本和命令行工具的位置：Swift 外壳用 [`Paths::from_host`]，
    /// winit 前端用 [`Paths::infer`]。`version` 是 app 的版本号（前端给，appcore 自己的版本号不一定
    /// 是 app 的）。
    pub fn new(
        waker: Arc<dyn Waker>,
        host: Box<dyn Host>,
        core_factory: Option<CoreFactory>,
        loaded: config::Loaded,
        paths: Paths,
        version: &'static str,
    ) -> Self {
        let main_queue = MainQueue::new(waker);
        Self {
            main_tx: main_queue.sender(),
            main_queue,
            main_batch: Vec::new(),
            effects: EffectQueue::default(),
            host: Unlocked(host),
            core_factory,
            font_size: loaded.config.font.size,
            reduce_motion: false,
            reduce_transparency: false,
            glass_supported: false,
            state_path: if cfg!(test) {
                None
            } else {
                state_file::default_path()
            },
            // 单元测试里没有：测试出错（或者变异核对）时也碰不到用户真实的配置目录。
            config_path: if cfg!(test) {
                None
            } else {
                config::default_path()
            },
            config: loaded.config,
            notices: ProblemNotices::new(config::problem_keys(&loaded.problems)),
            config_problems: loaded.problems,
            theme_problems: Vec::new(),
            nerd_font_noted: false,
            config_watch: None,
            reload_debounce: reload::Debounce::default(),
            windows: Windows::default(),
            tab_ids: TabIds::default(),
            panes: Panes::default(),
            mods: kelp_core::Modifiers::empty(),
            system_appearance: Appearance::Dark,
            app_active: true,
            can_open_windows: false,
            window_seeds: HashMap::new(),
            next_seed: 1,
            started: false,
            startup_reported: false,
            key_window: None,
            #[cfg(target_os = "macos")]
            held_notices: Vec::new(),
            inline_edit_id: 0,
            context_target: None,
            clipboard_policy: ClipboardPolicy::default(),
            ipc: None,
            #[cfg(unix)]
            bin_dir: None,
            paths,
            prober: None,
            agent_wake_at: None,
            double_click: Duration::from_millis(500),
            version,
            tokens: Tokens::default(),
            #[cfg(target_os = "macos")]
            attention: Default::default(),
            #[cfg(target_os = "macos")]
            dock_badge: None,
            #[cfg(feature = "frame-stats")]
            stats: crate::frame_stats::FrameStats::new(),
            #[cfg(feature = "frame-stats")]
            bench: None,
            #[cfg(unix)]
            paste_store: paste::PasteStore::new(),
            #[cfg(unix)]
            image_pastes: Vec::new(),
            #[cfg(unix)]
            next_image_paste: 0,
            ptys: Default::default(),
            #[cfg(unix)]
            image_worker: None,
        }
    }

    /// 菜单项能不能用、随状态变的标题（`kelp_window_validate_command` 带窗口，
    /// `kelp_app_validate_command` 不带）。按 `win` 的状态求值；`elsewhere` 见
    /// [`commands::Elsewhere`]。
    pub fn menu_item(
        &self,
        win: Option<WindowId>,
        id: crate::spec::CommandId,
        elsewhere: bool,
    ) -> (bool, Option<&'static str>) {
        let state = self.command_state(win);
        (
            commands::menu_item_enabled(id, &state, elsewhere),
            commands::menu_item_title(id, &state),
        )
    }

    /// 对 `win` 求值的菜单状态（`None`、窗口已经不在或者正在关：没有窗口）。
    pub fn command_state(&self, win: Option<WindowId>) -> impl CommandState + '_ {
        let win = win.filter(|&win| self.windows.get(win).is_some_and(|w| !w.closing));
        WindowCommands { session: self, win }
    }

    /// `win` 正在关（[`Session::close_window`] 之后、前端释放之前）。
    fn closing(&self, win: WindowId) -> bool {
        self.windows.get(win).is_some_and(|w| w.closing)
    }

    /// 不带窗口的 New Tab 开新窗口：一个终端窗口都没有（都在关也算），前端又能开。
    fn opens_window_for_new_tab(&self) -> bool {
        self.can_open_windows && self.windows.iter().all(|w| w.closing)
    }

    /// `win` 的活动 tab。
    fn active_tab(&self, win: WindowId) -> Option<TabId> {
        self.windows.get(win)?.tabs.active()
    }

    /// 网格区域或格子大小可能变了（窗口尺寸、scale factor、字体），按现在的区域重算网格。
    fn grid_changed(&mut self, win: WindowId) {
        if let Some(w) = self.windows.view_mut(win) {
            w.sync_grid();
        }
        self.redraw(win);
    }

    /// 某个 tab 的 pane 树改了布局：下一帧按新布局 resize 那些 pane，并重画。还原放大、关掉
    /// 放大时的别的 pane 这类焦点没变的改动，也可能露出原来藏着的 pane，它的 done 算看过了。
    fn panes_relaid(&mut self, win: WindowId) {
        if let Some(w) = self.windows.view_mut(win) {
            w.grid.invalidate();
        }
        self.mark_active_seen(win);
        self.redraw(win);
    }

    /// 把 `win` 待处理的网格应用到它的所有 pane：每个 tab 按自己的布局给每个 pane 算网格，先在
    /// 锁内 reflow 内核，再通知子进程（§4.2）。后台 tab 也立即 resize，否则切过去时会先看到按
    /// 旧尺寸画的一帧。放大的 tab 只 resize 放大的 pane，别的等还原后再改。返回是否
    /// resize 了。
    fn apply_pending_grid(&mut self, win: WindowId) -> bool {
        let Some(ws) = self.windows.get_mut(win) else {
            return false;
        };
        let Some(w) = ws.view.as_mut() else {
            return false;
        };
        let Some(grid) = w.grid.take_pending() else {
            return false;
        };
        debug!("grid resized to {}x{}", grid.cols, grid.rows);
        let params = layout_params(w);
        let mut layout = Layout::default();
        let mut sizes = Vec::new();
        for tab in ws.tabs.iter() {
            let Some(tree) = self.panes.tree(tab) else {
                continue;
            };
            tree.layout(&params, &mut layout);
            sizes.extend(
                layout
                    .panes
                    .iter()
                    .map(|&(id, rect)| (id, w.renderer.grid_size_for(rect))),
            );
        }
        for (id, size) in sizes {
            if let Some(pane) = self.panes.get_mut(id) {
                pane.resize(size);
            }
        }
        true
    }

    fn open_tab(&mut self, win: WindowId) {
        self.open_tab_in(win, None, None);
    }

    /// 打开新 tab：`after` 给了就插在它右边（Duplicate Tab、tab 右键的 New Tab），否则插在
    /// 活动 tab 右边。`cwd` 是新 shell 的工作目录；没给就按 [`new_tab_cwd`] 从 `after`（没有
    /// 就是活动 tab）取，第一个 tab 用主目录。总是显式给 shell 一个目录：从 Finder 启动时
    /// Kelp 自己的工作目录是 /，不能继承。窗口没有视图（还没接上）时什么也不做。
    fn open_tab_in(
        &mut self,
        win: WindowId,
        after: Option<TabId>,
        cwd: Option<std::path::PathBuf>,
    ) {
        if self.closing(win) {
            debug!("no tab opened: {win:?} is closing");
            return;
        }
        // 生产代码里窗口都有视图（[`WindowState`]），走到这里是调用方给错了窗口。
        let Some(grid) = self.windows.view(win).map(|w| w.grid.current()) else {
            warn!("no tab opened: {win:?} has no view");
            return;
        };
        let id = self.tab_ids.alloc();
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let previous = ws.tabs.active();
        let source = place_new_tab(&mut ws.tabs, after, id);
        let count = ws.tabs.len();
        let cwd = cwd.or_else(|| {
            let source = source.and_then(|id| self.panes.focused(id));
            new_tab_cwd(
                source.and_then(Pane::working_dir),
                std::env::var_os("HOME").map(std::path::PathBuf::from),
            )
        });
        if self.core_factory.is_some() {
            let pane_id = self.panes.alloc();
            match self.spawn_pane(win, pane_id, grid, cwd) {
                Some(pane) => self.panes.add_tab(id, pane_id, pane),
                None => {
                    let emptied = self.windows.get_mut(win).is_some_and(|ws| {
                        ws.tabs.close(id);
                        ws.tabs.is_empty()
                    });
                    if emptied {
                        self.window_emptied(win);
                    }
                    return;
                }
            }
        }
        info!("opened {id:?}, {count} tabs");
        self.tab_switched(win, previous);
    }

    /// 新 pane 的内核：颜色和 `win` 的渲染器当前的主题一致，光标形状用配置的。没有内核后端时 None。
    fn new_core(&self, win: WindowId, grid: GridSize) -> Option<Box<dyn kelp_core::TerminalCore>> {
        let factory = self.core_factory.as_ref()?;
        let palette = self
            .windows
            .view(win)
            .map(|w| w.renderer.theme().palette())
            .unwrap_or_else(|| Theme::dark().palette());
        let mut core = factory(&term_config(
            grid,
            self.clipboard_policy,
            palette,
            self.version,
        ));
        // 在子进程起来之前设好，第一帧就是配置的形状。
        core.set_default_cursor_shape(self.config.cursor.style);
        Some(core)
    }

    /// 在 `win` 里起一个 pane 的 shell（新 tab、分屏），`id` 是给它分好的号。没有内核后端、或者
    /// shell 起不来时是 None。
    fn spawn_pane(
        &mut self,
        win: WindowId,
        id: PaneId,
        grid: GridSize,
        cwd: Option<std::path::PathBuf>,
    ) -> Option<Pane> {
        let core = self.new_core(win, grid)?;
        let gate = WakeupGate::default();
        let listener = ProxyListener {
            pane: id,
            main_tx: self.main_tx.clone(),
            gate: gate.clone(),
        };
        // hook 继承 KELP_SOCKET，就知道该连哪个实例（设计草案 §2.2、§6.1）。
        let mut env: Vec<_> = self
            .ipc
            .as_ref()
            .map(|h| ("KELP_SOCKET".to_owned(), h.path().display().to_string()))
            .into_iter()
            .collect();
        // 命令行工具所在的目录，zsh 集成把它加进 PATH（app 不改 PATH，见 bin_dir）。
        #[cfg(unix)]
        env.extend(bin_dir::env_for(self.bin_dir.as_ref()));
        // zsh 的 shell integration（docs/design/shell-integration.md）。
        #[cfg(unix)]
        env.extend(shell_integration::env(
            self.config.shell.integration,
            &kelp_term::pty::default_shell(),
            self.paths.zsh_dir.as_deref(),
            std::env::var_os("ZDOTDIR").as_deref(),
        ));
        let options = SpawnOptions {
            env,
            cwd,
            ptys: self.ptys.clone(),
            ..Default::default()
        };
        match Pane::spawn(core, grid, options, gate, listener) {
            Ok(pane) => {
                info!("pane {} started, pid {}", pane.pane_id, pane.child_pid());
                self.tokens.insert(&pane.pane_id, pane.token());
                Some(pane)
            }
            Err(err) => {
                warn!("failed to start shell: {err}");
                None
            }
        }
    }

    /// 把活动 tab 的焦点 pane 一分为二，新 pane 在 `dir` 那一边并拿到焦点。放不下（或者嵌套
    /// 太深）时什么都不做，不响铃（splits.md §1）。新 pane 的工作目录和新 tab 一样按
    /// [`new_tab_cwd`] 从原来的焦点 pane 取；改名作用于 tab，tab 改过名的话新 pane 也叫这个名字。
    fn split(&mut self, win: WindowId, dir: SplitDir) {
        let Some(tab) = self.active_tab(win) else {
            return;
        };
        let Some(source) = self.panes.focused_id(tab) else {
            return;
        };
        let Some(w) = self.windows.view(win) else {
            return;
        };
        let params = layout_params(w);
        let id = self.panes.alloc();
        if !self.panes.split(tab, dir, id, &params) {
            debug!("no room to split {source:?} {dir:?}");
            return;
        }
        let mut layout = Layout::default();
        if let Some(tree) = self.panes.tree(tab) {
            tree.layout(&params, &mut layout);
        }
        let grid = layout
            .rect_of(id)
            .map_or(w.grid.current(), |rect| w.renderer.grid_size_for(rect));
        let source_pane = self.panes.get(source);
        let custom = source_pane.and_then(Pane::custom_title).map(str::to_owned);
        let cwd = new_tab_cwd(
            source_pane.and_then(Pane::working_dir),
            std::env::var_os("HOME").map(std::path::PathBuf::from),
        );
        match self.spawn_pane(win, id, grid, cwd) {
            Some(mut pane) => {
                if custom.is_some() {
                    pane.set_custom_title(custom.as_deref());
                }
                self.panes.insert(id, pane);
            }
            None => {
                // 树回到分之前的样子，焦点也回到原来的 pane。
                self.panes.close(id);
                return;
            }
        }
        info!("split {source:?} {dir:?} into {id:?}");
        self.pane_focus_changed(tab, Some(source));
        self.panes_relaid(win);
    }

    /// 对活动 tab 的 pane 树做一件事（切焦点、挪分隔线、等分、放大）。之后焦点换了就走
    /// [`Session::pane_focus_changed`]，再按新布局 resize、重画（布局没变时 resize 什么也不发）。
    fn with_active_tree(&mut self, win: WindowId, f: impl FnOnce(&mut PaneTree, &LayoutParams)) {
        let Some(tab) = self.active_tab(win) else {
            return;
        };
        let Some(w) = self.windows.view(win) else {
            return;
        };
        let params = layout_params(w);
        let Some(tree) = self.panes.tree_mut(tab) else {
            return;
        };
        let previous = tree.focused();
        f(tree, &params);
        self.pane_focus_changed(tab, Some(previous));
        self.panes_relaid(win);
    }

    /// tab 里的焦点 pane 换了（切换、分屏、关 pane）之后。`previous` 是原来的焦点 pane，已经
    /// 关掉了也照样给。组字属于原来的 pane，取消掉（splits.md §5）；鼠标手势同理。活动 tab 的
    /// 话给新旧 pane 发焦点上报、光标从亮开始、更新窗口标题。
    fn pane_focus_changed(&mut self, tab: TabId, previous: Option<PaneId>) {
        let current = self.panes.focused_id(tab);
        if previous == current {
            return;
        }
        if let Some(id) = previous {
            self.cancel_composition_of(id);
        }
        let Some(win) = self.windows.of_tab(tab) else {
            return;
        };
        if self.active_tab(win) != Some(tab) {
            return;
        }
        self.end_mouse_gesture(win, previous);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 连击按格子数，换了 pane 同一个格子也不算连着点。
        ws.clicks = Default::default();
        ws.blink.activity(Instant::now());
        let focused = ws.view.as_ref().is_some_and(|w| w.focused);
        if let Some(pane) = previous.and_then(|id| self.panes.get(id)) {
            pane.focus(false);
        }
        if let Some(pane) = current.and_then(|id| self.panes.get(id)) {
            pane.focus(focused);
        }
        self.mark_active_seen(win);
        self.update_title(win);
    }

    /// ⌘W：关焦点 pane。tab 里只剩它时等于关 tab（[`Session::close_tab_asking`]），否则 pane 里
    /// 有任务在跑时先问。
    fn close_pane_asking(&mut self, id: PaneId) {
        let Some(tab) = self.panes.tab_of(id) else {
            return;
        };
        if self.panes.tree(tab).is_none_or(|tree| tree.len() <= 1) {
            self.close_tab_asking(tab);
            return;
        }
        match self.panes.get(id).and_then(Pane::running_process) {
            Some(name) => {
                let (title, body) = crate::closing::close_pane_prompt(&name);
                self.ask(
                    self.windows.of_tab(tab),
                    Pending::ClosePane { tab, pane: id },
                    confirm_spec(title, body, "Close"),
                );
            }
            None => self.close_pane(id),
        }
    }

    /// 关一个 pane：tab 里还有别的 pane 时只关它，焦点给兄弟子树里离它最近的 pane，空出来的
    /// 地方归兄弟；是最后一个时关 tab。已经不在了（确认期间自己关掉了）时什么都不做。
    fn close_pane(&mut self, id: PaneId) {
        let Some(tab) = self.panes.tab_of(id) else {
            return;
        };
        if self.panes.tree(tab).is_none_or(|tree| tree.len() <= 1) {
            self.close_tab(tab);
            return;
        }
        // 窗口已经放掉了（pane 留到 shutdown）：没有要关的界面。
        let Some(win) = self.windows.of_tab(tab) else {
            return;
        };
        let previous = self.panes.focused_id(tab);
        // 组字、鼠标手势属于它的话先结束（pane 还在，ImeCancel 之类照常发）。
        self.cancel_composition_of(id);
        if previous == Some(id) && self.active_tab(win) == Some(tab) {
            self.end_mouse_gesture(win, Some(id));
        }
        // 针对这个 pane 的确认（关它、往里粘贴）没有意义了。
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view_mut(win) {
            let (dropped, effects) = w.sheets.pane_closed(id);
            self.effects.push_sheets(w.id, effects);
            if let Some(pending) = dropped {
                debug!("dropped {pending:?} with its pane");
            }
        }
        // 树变了，拖着的分隔线的编号不再可靠。
        if self
            .windows
            .get(win)
            .is_some_and(|w| w.split_drag.is_some_and(|d| d.tab == tab))
        {
            self.end_split_drag(win);
        }
        // drop 会让 PTY 线程挂断子进程并退出，主线程不等它。
        let (outcome, pane) = self.panes.close(id);
        if let Some(pane) = pane {
            self.tokens.remove(&pane.pane_id);
        }
        info!("closed {id:?} in {tab:?}: {outcome:?}");
        self.pane_focus_changed(tab, previous);
        self.panes_relaid(win);
    }

    /// ⌘K：活动 pane 清到开头（[`Pane::clear_to_start`]）。没有活动 pane 时是 None。
    fn clear_to_start(&mut self, win: WindowId) -> Option<kelp_core::ClearOutcome> {
        let pane = self.active_pane(win)?;
        let outcome = pane.clear_to_start();
        if outcome != kelp_core::ClearOutcome::Ignored {
            // 清屏发生在主线程，PTY 线程不会因此唤醒，自己请求重画。
            self.redraw(win);
            // 视口变了也有意不调 `follow_scroll`：内核清到开头时连选区一起清掉，拖选途中再发
            // Update 也不起作用。
        }
        Some(outcome)
    }

    /// Rename Tab：`name` 为 None 或空就恢复程序设的标题。不切换 tab。名字作用于 tab：分屏时
    /// tab 里每个 pane 都设上，焦点换到哪个 pane 都显示这个名字（分屏时新 pane 也跟着设）。
    fn rename_tab(&mut self, id: TabId, name: Option<&str>) {
        let ids = self.panes.tree(id).map(PaneTree::panes).unwrap_or_default();
        for pane in ids {
            if let Some(pane) = self.panes.get_mut(pane) {
                pane.set_custom_title(name);
            }
        }
        if let Some(win) = self.windows.of_tab(id) {
            self.update_title(win);
            self.redraw(win);
        }
    }

    /// Close Other Tabs / Close Tabs to the Right（below）：要关的 tab 里有任务在跑时合成
    /// 一次确认（不逐个问），确认了再逐个关。`ids` 来自 TabList::others / after，都在 `win` 里。
    fn close_tabs(&mut self, win: WindowId, ids: Vec<TabId>, kind: crate::closing::CloseMany) {
        let busy = ids
            .iter()
            .filter(|&&id| self.panes.of_tab(id).any(Pane::is_running))
            .count();
        match crate::closing::close_many_prompt(kind, busy) {
            Some((title, body)) => self.ask(
                Some(win),
                Pending::CloseTabs { ids, kind },
                confirm_spec(title, body, "Close"),
            ),
            None => self.close_existing(ids),
        }
    }

    /// 逐个关，已经不在的跳过（确认期间可能自己退出关掉了）。
    fn close_existing(&mut self, ids: Vec<TabId>) {
        for id in ids {
            if self.windows.of_tab(id).is_some() {
                self.close_tab(id);
            }
        }
    }

    fn close_tab(&mut self, id: TabId) {
        let Some(win) = self.windows.of_tab(id) else {
            return;
        };
        // Cmd+W 关掉正在组字的 tab：之后走的是 tab_switched(None)，那里不会再取消它。
        self.cancel_composition(id);
        let previous = self.active_tab(win);
        // 拖动中关掉活动 tab：手势属于它，结束掉，后续的移动和松开不能落到下一个 pane 上。
        if previous == Some(id) {
            self.end_mouse_gesture(win, None);
        }
        // 它的就地改名，和针对它的确认（关它、往里粘贴），都没有意义了。
        self.discard_renames(win, id);
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view_mut(win) {
            let (dropped, effects) = w.sheets.tab_closed(id);
            self.effects.push_sheets(w.id, effects);
            if let Some(pending) = dropped {
                debug!("dropped {pending:?} with its tab");
            }
        }
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        ws.tabs.close(id);
        let left = ws.tabs.len();
        // drop 会让 PTY 线程挂断子进程并退出，主线程不等它。
        for pane in self.panes.remove_tab(id) {
            self.tokens.remove(&pane.pane_id);
        }
        info!("closed {id:?}, {left} tabs");
        if left == 0 {
            self.window_emptied(win);
        } else if previous != Some(id) {
            self.redraw(win);
        } else {
            self.tab_switched(win, None);
        }
    }

    /// 把 `tab` 挪到 `dst` 的第 `index` 格：插在第 index 个 tab 前面，超出时放到最后，成为
    /// 活动 tab（macos-shell.md 第 4b 阶段第 9 节）。pane 和树按全局的 TabId、PaneId 存，只换
    /// TabList，PTY 不重启。原来的窗口里跟它有关的状态（组字、手势、改名、确认、拖动）清掉；
    /// 原来的窗口空了就关掉，这时什么也没关，不用问。
    fn move_tab(&mut self, tab: TabId, dst: WindowId, index: usize) {
        let Some(src) = self.windows.of_tab(tab) else {
            debug!("{tab:?} is not in any window; not moved");
            return;
        };
        if self.windows.view(dst).is_none() {
            debug!("{dst:?} has no view; {tab:?} not moved");
            return;
        }
        if src == dst {
            // 插在哪一格换成"挪完在哪"：往后挪时自己空出来的那一格不算。不走 tab_move：
            // 那是原生 tab 栏的入口，Drawn 时不算数。
            let Some(ws) = self.windows.get_mut(src) else {
                return;
            };
            let Some(from) = ws.tabs.iter().position(|t| t == tab) else {
                return;
            };
            let to = if index > from { index - 1 } else { index };
            if ws.tabs.move_tab(from, to.min(ws.tabs.len() - 1)) {
                self.redraw(src);
            }
            return;
        }
        self.cancel_composition(tab);
        let was_active = self.active_tab(src) == Some(tab);
        if was_active {
            self.end_mouse_gesture(src, None);
        }
        self.discard_renames(src, tab);
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view_mut(src) {
            let (dropped, effects) = w.sheets.tab_closed(tab);
            self.effects.push_sheets(w.id, effects);
            if let Some(pending) = dropped {
                debug!("dropped {pending:?}: its tab moved to {dst:?}");
            }
        }
        if self.context_target.as_ref().is_some_and(|(w, target)| {
            *w == src
                && matches!(target, ContextTarget::Tab(t) | ContextTarget::Grid { tab: t, .. } if *t == tab)
        }) {
            self.context_target = None;
        }
        let Some(ws) = self.windows.get_mut(src) else {
            return;
        };
        if ws.pressed_close == Some(tab) {
            ws.pressed_close = None;
        }
        if ws.tab_drag.as_ref().is_some_and(|(_, t)| *t == tab) {
            ws.tab_drag = None;
        }
        ws.tab_presses.interrupt();
        if was_active {
            ws.split_drag = None;
            ws.scroll_seen = None;
        }
        ws.tabs.close(tab);
        let left = ws.tabs.len();
        // pane 的 view 是原来窗口的 GPU 建的，见 [`Pane::moved_to_window`]。
        let moved = self.panes.tree(tab).map(PaneTree::panes);
        for id in moved.unwrap_or_default() {
            if let Some(pane) = self.panes.get_mut(id) {
                pane.moved_to_window();
            }
        }
        let Some(ws) = self.windows.get_mut(dst) else {
            return;
        };
        let previous = ws.tabs.active();
        ws.tabs.insert(index, tab);
        info!("moved {tab:?} from {src:?} to {dst:?}");
        // 下一帧按 dst 的网格 resize 它的 pane。
        self.panes_relaid(dst);
        self.tab_switched(dst, previous);
        if left == 0 {
            self.window_emptied(src);
        } else if was_active {
            // 不把 tab 当作 previous 传：它的焦点上面按 dst 报过了，再报一次失去焦点是重复的
            // （它的组字、手势在开头已经清掉）。
            self.tab_switched(src, None);
        } else {
            self.redraw(src);
        }
    }

    /// Move Pane to New Tab：把焦点 pane 拆出来，插在当前 tab 后面。tab 只有一个 pane 时什么也
    /// 不做（菜单项灰着，快捷键也走这里）。
    fn move_pane_out(&mut self, win: WindowId) {
        let Some(tab) = self.active_tab(win) else {
            return;
        };
        if self.panes.tree(tab).is_none_or(|tree| tree.len() <= 1) {
            return;
        }
        let Some(pane) = self.panes.focused_id(tab) else {
            return;
        };
        let after = self
            .windows
            .get(win)
            .map_or(0, |w| w.tabs.active_index() + 1);
        self.move_pane_to_tab(win, pane, after);
    }

    /// 把 `pane` 从它的 tab 里拆出来，成为 `dst` 里的新 tab：插在第 `index` 个 tab 前面，超出时
    /// 放到最后；新 tab 成为活动 tab，焦点在这个 pane 上（kelp.h 的 kelp_pane_move_to_tab）。
    /// 它是它的 tab 里唯一的 pane 时，整个 tab 挪过去（[`Session::move_tab`]，index 的算法一样）。
    /// 拆出来的 pane 不带走 tab 起的名字（两个 tab 同名容易认错），新 tab 用自动标题；整个 tab
    /// 挪过去时还是同一个 tab，名字留着。
    ///
    /// PTY 不重启：[`Panes::close`] 把 pane 交回来，再放进新 tab。原来的 tab 照关 pane 的规矩
    /// 处理：焦点交给相邻的 pane，组字、手势、针对它的确认、拖着的分隔线结束掉。
    fn move_pane_to_tab(&mut self, dst: WindowId, pane: PaneId, index: usize) {
        let Some(tab) = self.panes.tab_of(pane) else {
            debug!("{pane:?} is not in any tab; not moved");
            return;
        };
        if self.panes.tree(tab).is_none_or(|tree| tree.len() <= 1) {
            self.move_tab(tab, dst, index);
            return;
        }
        let Some(src) = self.windows.of_tab(tab) else {
            debug!("{tab:?} is not in any window; {pane:?} not moved");
            return;
        };
        if self.windows.view(dst).is_none() {
            debug!("{dst:?} has no view; {pane:?} not moved");
            return;
        }
        let previous = self.panes.focused_id(tab);
        let was_active = self.active_tab(src) == Some(tab);
        self.cancel_composition_of(pane);
        if previous == Some(pane) && was_active {
            self.end_mouse_gesture(src, Some(pane));
        }
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view_mut(src) {
            let (dropped, effects) = w.sheets.pane_closed(pane);
            self.effects.push_sheets(w.id, effects);
            if let Some(pending) = dropped {
                debug!("dropped {pending:?}: its pane moved to a new tab");
            }
        }
        if self
            .windows
            .get(src)
            .is_some_and(|w| w.split_drag.is_some_and(|d| d.tab == tab))
        {
            self.end_split_drag(src);
        }
        let (_, Some(mut moved)) = self.panes.close(pane) else {
            return;
        };
        moved.set_custom_title(None);
        if src != dst {
            moved.moved_to_window();
        }
        // 同一个窗口里从活动 tab 拆出来时，原来的 tab 接着就退到后面：不给接过焦点的 pane 报
        // 获得焦点（Pane::focus 每次都报给程序，不看状态），切 tab 时也不报它失去焦点。
        let stays_in_front = src != dst || !was_active;
        if stays_in_front {
            self.pane_focus_changed(tab, previous);
        }
        self.panes_relaid(src);
        let new_tab = self.tab_ids.alloc();
        let Some(ws) = self.windows.get_mut(dst) else {
            return;
        };
        let before = if !stays_in_front && previous == Some(pane) {
            None
        } else {
            ws.tabs.active()
        };
        ws.tabs.insert(index, new_tab);
        self.panes.add_tab(new_tab, pane, moved);
        info!("moved {pane:?} from {tab:?} in {src:?} to a new {new_tab:?} in {dst:?}");
        self.panes_relaid(dst);
        self.tab_switched(dst, before);
    }

    /// 改 `win` 的 tab 列表（选中、轮换），然后照切换 tab 处理。
    fn switch_tab(&mut self, win: WindowId, f: impl FnOnce(&mut TabList)) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let previous = ws.tabs.active();
        f(&mut ws.tabs);
        self.tab_switched(win, previous);
    }

    /// `win` 切换 tab 之后：给新旧 pane 发焦点上报，更新标题，重画。
    fn tab_switched(&mut self, win: WindowId, previous: Option<TabId>) {
        let current = self.active_tab(win);
        if previous != current {
            self.commit_renames(win);
            // 换到别的 tab：光标从亮开始。
            if let Some(ws) = self.windows.get_mut(win) {
                ws.blink.activity(Instant::now());
            }
            // 正在组字时切走：组字属于原来那个 tab，取消它。
            if let Some(id) = previous {
                self.cancel_composition(id);
            }
            // 拖动中切走：手势也属于原来那个 tab。等确认的粘贴同理，作废。
            self.end_mouse_gesture(win, previous.and_then(|id| self.panes.focused_id(id)));
            #[cfg(target_os = "macos")]
            if let Some(w) = self.windows.view_mut(win) {
                let (_, effects) = w.sheets.withdraw(|p| matches!(p, Pending::Paste { .. }));
                self.effects.push_sheets(w.id, effects);
            }
            let focused = self.windows.view(win).is_some_and(|w| w.focused);
            if let Some(pane) = previous.and_then(|id| self.panes.focused(id)) {
                pane.focus(false);
            }
            if let Some(pane) = self.active_pane(win) {
                pane.focus(focused);
            }
        }
        self.mark_active_seen(win);
        self.update_title(win);
        self.redraw(win);
    }

    /// 用户看到了 `win` 的活动 tab（切过去、窗口重新拿到焦点，或者布局变了露出了原来藏着的
    /// pane）：它的 done 不再算未读。分屏时 tab 里画出来的 pane 都看得到（[`shown`]）。
    fn mark_active_seen(&mut self, win: WindowId) {
        let focused = self.windows.view(win).is_some_and(|w| w.focused);
        let Some(tree) = self.active_tab(win).and_then(|id| self.panes.tree(id)) else {
            return;
        };
        if !focused {
            return;
        }
        let seen: Vec<PaneId> = tree
            .panes()
            .into_iter()
            .filter(|&id| shown(tree, id))
            .collect();
        let now = Instant::now();
        for id in seen {
            if let Some(pane) = self.panes.get_mut(id) {
                pane.mark_seen(now);
            }
        }
    }

    /// agent 上报带的 `KELP_PANE_ID` 是哪个 pane。
    fn pane_by_uuid(&self, pane_id: &str) -> Option<PaneId> {
        self.panes.find(|p| p.pane_id == pane_id)
    }

    /// agent 状态变了之后：用户正看着这个 tab 时，done 直接算已读；然后重画 tab 栏。
    fn agent_changed(&mut self, tab: TabId) {
        let Some(win) = self.windows.of_tab(tab) else {
            return;
        };
        if self.active_tab(win) == Some(tab) {
            self.mark_active_seen(win);
        }
        self.redraw(win);
    }

    /// pane 的 agent 状态变了：按它所在的 tab 走 [`Session::agent_changed`]。
    fn pane_agent_changed(&mut self, id: PaneId) {
        if let Some(tab) = self.panes.tab_of(id) {
            self.agent_changed(tab);
        }
    }

    fn handle_agent_event(&mut self, event: kelp_ipc::AgentEvent) {
        let Some(id) = self.pane_by_uuid(&event.auth.pane_id) else {
            return;
        };
        let kind = kelp_agents::AgentKind::from_app(&event.agent);
        let outcome = kelp_agents::hooks::interpret(&kind, &event.event, &event.payload);
        let Some(pane) = self.panes.get_mut(id) else {
            return;
        };
        let accepted = pane
            .agent
            .on_hook(kind, outcome, event.agent_pid, Instant::now());
        debug!(
            "agent.event {} {} from pane {}{}",
            event.agent,
            event.event,
            pane.pane_id,
            if accepted {
                ""
            } else {
                " (ignored: nested agent)"
            }
        );
        self.pane_agent_changed(id);
    }

    /// 有输出、或者前台可能换了：没有标题的 pane 按需重算后备标题（`Pane::title_activity`，
    /// 限频），变了就更新窗口标题和 tab 栏。
    fn title_activity(&mut self, id: PaneId) {
        let changed = self
            .panes
            .get_mut(id)
            .is_some_and(|pane| pane.title_activity(Instant::now()));
        if changed {
            self.pane_title_changed(id);
        }
    }

    /// pane 显示的标题变了：按它所在的 tab 走 [`Session::title_changed`]。
    fn pane_title_changed(&mut self, id: PaneId) {
        if let Some(tab) = self.panes.tab_of(id) {
            self.title_changed(tab);
        }
    }

    /// 显示的标题变了：活动 tab 的话窗口标题跟着变；tab 栏显示每个 tab 的标题，后台 tab 也要重画。
    fn title_changed(&mut self, tab: TabId) {
        let Some(win) = self.windows.of_tab(tab) else {
            return;
        };
        if self.active_tab(win) == Some(tab) {
            self.update_title(win);
        }
        self.redraw(win);
    }

    /// 有输出、或者 shell 开始一条命令时，请求一次进程探测（每个 pane 每秒最多一次）。
    fn maybe_probe(&mut self, id: PaneId) {
        let Some(prober) = &self.prober else { return };
        let Some(pane) = self.panes.get_mut(id) else {
            return;
        };
        // 限频时 Pane 记下推迟的这一次，间隔一到由 about_to_wait 补上（见 `agent_timers`）。
        if pane.want_probe(Instant::now())
            && let Some(pgid) = pane.foreground_pgid()
        {
            prober.request(id, pgid);
        }
    }

    /// agent 的定时事情到点了：补上被推迟的探测；融合窗口结束让 tab 图标变了，重画
    /// （tab 栏按状态缓存，状态变了才重建），用户正看着的那次 done 记为已读。
    /// 除了渲染以外要按时醒来的事：agent 的定时（融合窗口、补探测）、拖选区的自动滚动和
    /// 配置重载的去抖。
    fn timers(&self) -> Option<Instant> {
        let windows = self.windows.iter().flat_map(|w| {
            [
                w.autoscroll_at,
                w.scrollbar.hide_at(),
                w.blink_wake_at,
                w.view.as_ref().and_then(|v| v.live_resize_check),
                w.view
                    .as_ref()
                    .and_then(|v| v.held_since)
                    .map(|t| t + WAKEUP_HOLD_MAX),
            ]
        });
        [
            self.agent_wake_at,
            self.reload_debounce.due(),
            #[cfg(feature = "frame-stats")]
            self.bench
                .as_ref()
                .and_then(crate::frame_bench::Bench::wake),
        ]
        .into_iter()
        .chain(windows)
        .flatten()
        .min()
    }

    /// `due` 是这次醒来定的时刻（[`Session::tick`] 的 `agent_wake_at`），不晚于 `now`。
    fn agent_timers(&mut self, due: Instant, now: Instant) {
        // 融合窗口在 `due` 结束时 tab 图标会变；只是补探测（结果之后经消息回来）、补算标题
        // （变了自己重画）时画面不变。比较 `due` 之前一刻和现在画出来的样子，变了才重画。
        let just_before = due.checked_sub(Duration::from_nanos(1)).unwrap_or(due);
        let before: Vec<_> = self
            .panes
            .iter()
            .map(|(id, p)| (id, p.agent_view(just_before)))
            .collect();
        let probes: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(_, p)| p.probe_pending && probe::due(p.last_probe, now))
            .map(|(id, _)| id)
            .collect();
        for id in probes {
            self.maybe_probe(id);
        }
        let retitled: Vec<PaneId> = self
            .panes
            .iter_mut()
            .filter_map(|(id, pane)| pane.title_timer(now).then_some(id))
            .collect();
        for id in retitled {
            self.pane_title_changed(id);
        }
        for win in self.windows.ids() {
            self.mark_active_seen(win);
        }
        // 画出来的样子变了的 pane，重画它所在的窗口。
        let changed: Vec<WindowId> = before
            .into_iter()
            .filter(|(id, view)| {
                self.panes
                    .get(*id)
                    .is_some_and(|p| p.agent_view(now) != *view)
            })
            .filter_map(|(id, _)| self.windows.of_tab(self.panes.tab_of(id)?))
            .collect();
        for win in changed {
            self.redraw(win);
        }
    }

    fn handle_agent_report(&mut self, report: kelp_ipc::AgentReport) {
        let Some(id) = self.pane_by_uuid(&report.auth.pane_id) else {
            return;
        };
        let Some(state) =
            ipc::report_state(&report.state, report.kind.as_deref(), report.msg.as_deref())
        else {
            debug!("ignored agent.report with unknown state {:?}", report.state);
            return;
        };
        if let Some(pane) = self.panes.get_mut(id) {
            debug!("agent.report {} from pane {}", report.state, pane.pane_id);
            pane.agent
                .on_report(state, report.agent_pid, Instant::now());
        }
        self.pane_agent_changed(id);
    }

    /// `tab_index` 是 tab 在它的窗口里排第几。
    fn session_list(&self, reveal: bool) -> Vec<kelp_ipc::SessionInfo> {
        self.windows
            .iter()
            .flat_map(|w| {
                let active = w.tabs.active();
                w.tabs.iter().enumerate().flat_map(move |(tab_index, tab)| {
                    // 分屏时列出每个 pane；active 是活动 tab 的焦点 pane。
                    let focused = self.panes.focused_id(tab);
                    self.panes
                        .tree(tab)
                        .map(PaneTree::panes)
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(move |id| {
                            let pane = self.panes.get(id)?;
                            let active = active == Some(tab) && focused == Some(id);
                            Some(pane.session_info(tab_index, active, reveal))
                        })
                })
            })
            .collect()
    }

    /// 按配置选主题（kelp-shell.md §8.4）。跟随系统时用前端推送的系统明暗
    /// （[`Session::set_system_appearance`]），窗口外观交还给系统；固定一个主题时让窗口（红绿灯、
    /// 原生控件）跟着主题的明暗走。窗口外观排给 `wins` 里的每个窗口。
    fn select_theme(&mut self, wins: &[WindowId]) -> themes::Resolved {
        let user_dir = self
            .config_path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.join("themes")));
        let follow = matches!(self.config.theme, ThemeSpec::System { .. });
        let resolved = themes::resolve(
            &self.config.theme,
            self.system_appearance,
            &self.config.colors,
            user_dir.as_deref(),
            kelp_render::theme::builtin_themes(),
        );
        let appearance = (!follow).then(|| resolved.theme.appearance());
        for &win in wins {
            self.effects
                .push_window(win, WindowEffect::SetAppearance(appearance));
        }
        resolved
    }

    /// 换主题：每个窗口的渲染器先换，作废 tab 栏和状态条的缓存，再让每个终端（包括后台 tab）
    /// 换调色板并把应答送出去。新旧主题相同时什么也不做，内核不会收到 `set_palette`，也就
    /// 不会推送 997。
    fn apply_theme(&mut self, theme: Theme) {
        let mut changed = false;
        for w in self.windows.views_mut() {
            if *w.renderer.theme() == theme {
                continue;
            }
            w.renderer.set_theme(theme.clone());
            send_background(&mut self.effects, w);
            w.tab_bar = None;
            w.status = None;
            changed = true;
        }
        if !changed {
            return;
        }
        let palette = theme.palette();
        for pane in self.panes.values() {
            pane.set_palette(&palette);
        }
        self.redraw_all();
    }

    /// 系统在浅色和深色之间切换了。只有 `theme` 写成表（跟随系统）时才换主题。
    fn follow_system_appearance(&mut self) {
        if !matches!(self.config.theme, ThemeSpec::System { .. }) {
            return;
        }
        let wins = self.windows.ids();
        if wins.is_empty() {
            return;
        }
        let resolved = self.select_theme(&wins);
        for problem in &resolved.problems {
            warn!("theme: {}", crate::sanitize::clean(problem, 300));
        }
        // 比如只有深色那一边的主题文件找不到：切到深色时才会发现，这时提示一次。
        if reload::should_report(&resolved.problems, &self.theme_problems, false) {
            self.notice(
                NoticeKind::Config,
                SETTINGS_NOT_APPLIED,
                &config_problem_detail(&resolved.problems, None),
            );
        }
        // 配置本身的问题照旧，只换掉主题那部分，下次重载才能和它比。
        let previous = std::mem::replace(&mut self.theme_problems, resolved.problems);
        self.notices.replace_theme(&previous, &self.theme_problems);
        self.apply_theme(resolved.theme);
    }

    /// 取消某个 tab 上正在进行的组字：清掉渲染端的预编辑，让系统输入法丢掉 marked text
    /// （候选窗消失、不提交），再把 winit 的 IME 关一下再开，重置它自己的组字状态。
    ///
    /// 输入法丢弃组字时可能回调视图，产生的 Preedit/Commit 事件要排队，送到时活动 tab 已经
    /// 换了。所以在 `set_ime_allowed(false)` 排在后面的那个 `Ime::Disabled` 到来之前，
    /// 丢掉所有 Preedit/Commit，免得提交的字落进新 tab。
    fn cancel_composition(&mut self, tab: TabId) {
        if let Some(id) = self.panes.focused_id(tab) {
            self.cancel_composition_of(id);
        }
    }

    /// 输入法正在 `id` 上组字的话取消它（切走焦点、关掉 pane）。
    fn cancel_composition_of(&mut self, id: PaneId) {
        let Some(pane) = self.panes.get_mut(id) else {
            return;
        };
        if !pane.composing {
            return;
        }
        pane.view.set_preedit(None);
        pane.composing = false;
        if let Some(w) = self
            .panes
            .tab_of(id)
            .and_then(|tab| self.windows.of_tab(tab))
            .and_then(|win| self.windows.view(win))
        {
            self.effects.push_window(w.id, WindowEffect::ImeCancel);
        }
    }

    fn active_pane_id(&self, win: WindowId) -> Option<PaneId> {
        self.active_tab(win)
            .and_then(|id| self.panes.focused_id(id))
    }

    fn active_pane(&self, win: WindowId) -> Option<&Pane> {
        self.active_tab(win).and_then(|id| self.panes.focused(id))
    }

    fn update_title(&mut self, win: WindowId) {
        let Some(w) = self.windows.view(win) else {
            return;
        };
        let title = self
            .active_pane(win)
            .map_or("Kelp", |pane| pane.title.as_str())
            .to_owned();
        self.effects
            .push_window(w.id, WindowEffect::SetTitle(title));
    }

    /// 在 `win` 上执行一条命令（菜单、快捷键、右键菜单）。正在关的窗口（发了 CLOSE_WINDOW、
    /// 前端还没释放）不再接窗口的命令，不能在它里面开出 tab；和窗口无关的命令（退出、字号、
    /// Settings、New Window）照常执行，当作没有窗口发的（New Window 不从它取工作目录）。
    fn perform(&mut self, win: WindowId, action: Action) {
        if self.closing(win) {
            if commands::is_app(action) {
                self.perform_app(None, action);
            } else {
                debug!(
                    "command {} for a closing window; dropped",
                    commands::id(action)
                );
            }
            return;
        }
        debug!("command {}", commands::id(action));
        // 命令（菜单、快捷键）来了，就地改名先提交：编辑时的复制粘贴不经过这里（菜单直接发给
        // 输入框）。
        self.commit_renames(win);
        // 和窗口无关的命令，名单只有 `commands::is_app` 一份。
        if commands::is_app(action) {
            self.perform_app(Some(win), action);
            return;
        }
        let previous = self.active_tab(win);
        match action {
            Action::NewWindow
            | Action::Quit
            | Action::IncreaseFontSize
            | Action::DecreaseFontSize
            | Action::ResetFontSize
            | Action::ReloadConfiguration
            | Action::OpenSettings => {
                // 走到这里是 is_app 和这份名单对不上。只是分派错了，照样执行；panic 会把正在
                // 用的终端一起崩掉（winit 版）。
                debug_assert!(
                    false,
                    "{action:?} is an app command; is_app should send it to perform_app"
                );
                warn!("{action:?} reached perform; running it as an app command");
                self.perform_app(Some(win), action);
            }
            Action::NewTab => self.open_tab(win),
            Action::Close => {
                if let Some(id) = self.active_pane_id(win) {
                    self.close_pane_asking(id);
                }
            }
            Action::Split(dir) => self.split(win, dir),
            Action::PrevPane => self.with_active_tree(win, |tree, _| tree.focus_cycle(-1)),
            Action::NextPane => self.with_active_tree(win, |tree, _| tree.focus_cycle(1)),
            Action::FocusPane(dir) => self.with_active_tree(win, |tree, p| {
                tree.focus_dir(dir, p);
            }),
            Action::MoveDivider(dir) => {
                if let Some(step) = self.windows.view(win).map(|w| divider_step(w, dir)) {
                    self.with_active_tree(win, |tree, p| {
                        tree.nudge(dir, step, p);
                    });
                }
            }
            Action::EqualizePanes => self.with_active_tree(win, |tree, p| tree.equalize(p)),
            Action::ZoomPane => self.with_active_tree(win, |tree, _| tree.toggle_zoom()),
            Action::MovePaneToNewTab => self.move_pane_out(win),
            Action::CloseTab => {
                if let Some(id) = previous {
                    self.close_tab_asking(id);
                }
            }
            Action::SelectTab(idx) => self.switch_tab(win, |tabs| {
                tabs.select_index(idx);
            }),
            Action::SelectLastTab => self.switch_tab(win, TabList::select_last),
            Action::NextTab => self.switch_tab(win, |tabs| tabs.cycle(1)),
            Action::PrevTab => self.switch_tab(win, |tabs| tabs.cycle(-1)),
            Action::Copy => self.copy_selection(win),
            Action::Paste => {
                // 菜单先于输入法拿到 Cmd+V。不先丢掉组字的话，粘贴的内容会插在组字前面
                // （kelp-shell.md §10.3）。
                if let Some(id) = previous {
                    self.cancel_composition(id);
                }
                self.paste(win);
            }
            Action::SelectAll => {
                if let Some(pane) = previous.and_then(|id| self.panes.focused_mut(id)) {
                    pane.select_all();
                    self.redraw(win);
                }
            }
            // 菜单点击和 macOS 的 ⌘K 都走这里。alt screen 上内核返回 Ignored，什么也不做：
            // Ghostty 这时把按键交还给程序，Kelp 在 macOS 上不交还，因为 Cmd 快捷键是菜单的
            // key equivalent，按键已经被菜单吃掉，不经过 handle_key。其他平台的 Ctrl+Shift+K
            // 走 handle_key，在那里交还。
            Action::ClearToStart => {
                self.clear_to_start(win);
            }
            Action::ScrollPageUp => self.scroll(win, ViewportScroll::Pages(1)),
            Action::ScrollPageDown => self.scroll(win, ViewportScroll::Pages(-1)),
            Action::ScrollToTop => self.scroll(win, ViewportScroll::Top),
            Action::ScrollToBottom => self.scroll(win, ViewportScroll::Bottom),
            Action::ToggleFullScreen => {
                if let Some(w) = self.windows.view(win) {
                    self.effects
                        .push_window(w.id, WindowEffect::ToggleFullscreen);
                }
            }
            Action::ToggleSidebar => self.toggle_sidebar(win),
        }
    }

    /// 和窗口无关的命令：新窗口、退出、字号（整个 app 一个）、重载配置、打开 Settings。不带
    /// 窗口的菜单命令也走这里（[`MainMsg::Command`]），要窗口的命令那时记一条 debug 丢掉。
    /// `from` 是发命令的窗口，New Window 从它取工作目录。
    fn perform_app(&mut self, from: Option<WindowId>, action: Action) {
        match action {
            Action::NewWindow => {
                let source = from.and_then(|win| self.active_pane(win));
                let cwd = new_tab_cwd(
                    source.and_then(Pane::working_dir),
                    std::env::var_os("HOME").map(std::path::PathBuf::from),
                );
                self.request_window(Seed::Cwd(cwd));
            }
            Action::Quit => self.quit_asking(false),
            Action::IncreaseFontSize => self.set_font_size(self.font_size + FONT_SIZE_STEP),
            Action::DecreaseFontSize => self.set_font_size(self.font_size - FONT_SIZE_STEP),
            Action::ResetFontSize => self.set_font_size(self.config.font.size),
            Action::ReloadConfiguration => self.reload_config(true),
            Action::OpenSettings => self.effects.push_app(AppEffect::OpenSettingsWindow),
            Action::NewTab if from.is_none() && self.opens_window_for_new_tab() => {
                self.request_window(Seed::Cwd(None));
            }
            other => debug!("{} needs a window; dropped", commands::id(other)),
        }
    }

    /// ⌃⌘S、侧栏开关：折叠或展开，宽度不动，记进状态文件。tab 在上方时什么也不做（菜单项
    /// 这时是灰的，`When::TabsOnSide`）。
    ///
    /// 侧栏滑进滑出（`sidebar_anim`），网格马上 resize 到最终尺寸，PTY 只收到一次；还在滑时
    /// 再按一次，从当前位置往回滑。系统开了减弱动态效果时直接到位。
    fn toggle_sidebar(&mut self, win: WindowId) {
        if self.config.window.tab_position == TabPlacement::Top {
            return;
        }
        let reduce_motion = self.reduce_motion;
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if ws.sidebar_collapsing.is_some() {
            // 待收起时按：等于松手，从画出来的位置收起，宽度回到按下时的值。
            self.end_sidebar_drag(win, true);
        } else {
            ws.sidebar_drag = None;
            let next = ws.sidebar.toggled();
            // 原生侧栏（Native）由前端自己做动画。
            let drawn = ws
                .view
                .as_ref()
                .is_some_and(|w| w.chrome_mode == ChromeMode::Drawn);
            ws.sidebar_anim = (!reduce_motion && drawn).then(|| {
                SidebarAnim::toward(ws.sidebar_anim.as_ref(), !next.collapsed, Instant::now())
            });
            self.set_sidebar(win, next);
            self.save_sidebar(next);
        }
        // 开关换了位置（侧栏头部和网格上方那一条之间），指针下面换了东西。
        if let Some(pos) = self.windows.get(win).and_then(|w| w.pointer) {
            self.hover(win, pos);
        }
    }

    /// 换 `win` 的侧栏状态，重新划分窗口。网格变了照常等到下一帧前统一 resize
    /// （`apply_pending_grid`），拖分隔条时一轮事件里的多次移动只 resize 一次。
    fn set_sidebar(&mut self, win: WindowId, sidebar: SidebarState) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if sidebar == ws.sidebar {
            return;
        }
        ws.sidebar = sidebar;
        self.relayout_if_changed(win);
        self.redraw(win);
    }

    /// 把侧栏状态写进状态文件（一份，记最后一次改动）。写不了只记日志：下次启动回到配置的
    /// 宽度。目录别人能改时 state_file 自己记过一次，这里不再记。
    fn save_sidebar(&self, sidebar: SidebarState) {
        let Some(path) = &self.state_path else { return };
        let state = state_file::State::new(sidebar, self.config.window.sidebar_width);
        if let Err(err) = state_file::save(path, &state)
            && !state_file::is_untrusted(&err)
        {
            warn!("could not write {}: {err}", path.display());
        }
    }

    /// 松开分隔条（`release` 为 true），或者拖到一半失焦、手势被取消：保留现在的宽度，变了就
    /// 记进状态文件。待收起时松开才收起：从松手时画的位置滑过去（减弱动态效果时直接到位），
    /// 宽度回到按下时的值；取消的话不收起，停在最小宽度。
    fn end_sidebar_drag(&mut self, win: WindowId, release: bool) {
        let reduce_motion = self.reduce_motion;
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let Some(drag) = ws.sidebar_drag.take() else {
            return;
        };
        if let Some(over) = ws.sidebar_collapsing.take()
            && release
        {
            let now = Instant::now();
            ws.sidebar_anim = ws.view.as_ref().filter(|_| !reduce_motion).map(|w| {
                let width = w.chrome.tab_strip.w;
                let shown = if width > 0.0 {
                    (width - over) / width
                } else {
                    0.0
                };
                SidebarAnim::starting_at(shown, false, now)
            });
            self.set_sidebar(win, drag.collapsed());
        }
        // 只按了一下没拖动：值没变，不写。
        if let Some(sidebar) = self.windows.get(win).map(|w| w.sidebar)
            && drag.start() != sidebar
        {
            self.save_sidebar(sidebar);
        }
        self.update_grip_cursor(win);
        self.redraw(win);
    }

    /// 指针在侧栏分隔条、分屏的分隔线上，或者正在拖它们时是拖动的箭头；离开后回到链接的手形
    /// 或默认箭头。
    fn update_grip_cursor(&mut self, win: WindowId) {
        let want = self.grip_shape(win);
        let Some(ws) = self.windows.get_mut(win).filter(|w| w.view.is_some()) else {
            return;
        };
        if want == ws.grip_cursor {
            return;
        }
        ws.grip_cursor = want;
        let shape = want.unwrap_or(if self.panes.values().any(|p| p.hovered_link.is_some()) {
            CursorShape::Pointer
        } else {
            CursorShape::Default
        });
        self.effects
            .push_window(win, WindowEffect::SetCursor(shape));
    }

    /// 现在该是哪种拖动的箭头。拖选区、给程序上报拖动时经过分隔线不算。
    fn grip_shape(&self, win: WindowId) -> Option<CursorShape> {
        let ws = self.windows.get(win)?;
        if ws.sidebar_drag.is_some() {
            return Some(CursorShape::ColResize);
        }
        if let Some(drag) = ws.split_drag {
            return Some(resize_cursor(drag.axis));
        }
        let (w, pos) = ws.view.as_ref().zip(ws.pointer)?;
        let (x, y) = Self::logical(w, pos);
        if w.chrome.in_grip(x, y) {
            return Some(CursorShape::ColResize);
        }
        // 抓手的命中区伸进分隔线里，那一小段归抓手。
        if ws.handle.is_some_and(|(_, hot)| hot) {
            return Some(CursorShape::OpenHand);
        }
        if !ws.mouse.idle() {
            return None;
        }
        self.divider_under(win, pos).map(|d| resize_cursor(d.axis))
    }

    /// 设置窗口发回的事件。
    fn settings_event(&mut self, json: &str) {
        let event: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        match event["action"].as_str() {
            Some("open_settings_file") => self.open_settings_file(),
            _ => warn!(
                "unknown settings window event: {}",
                crate::sanitize::clean(json, 200)
            ),
        }
    }

    /// "Open settings file"：用文本编辑器打开配置文件。文件不存在时先写一份全部注释掉的模板，之后的修改
    /// 由热重载接手。打不开时弹提示，不只写日志：`open` 在后台失败时经
    /// [`MainMsg::SettingsFailed`] 回到主线程再弹。
    pub fn open_settings_file(&mut self) {
        let Some(path) = self.config_path.clone() else {
            warn!("no config path: neither XDG_CONFIG_HOME nor HOME is set");
            self.settings_failed("Neither XDG_CONFIG_HOME nor HOME is set.");
            return;
        };
        match config::create_template(&path) {
            Ok(created) => {
                if created {
                    info!("wrote a settings template to {}", path.display());
                }
                self.effects.push_app(AppEffect::OpenTextEditor(path));
            }
            Err(err) => {
                warn!("could not open {}: {err}", path.display());
                self.settings_failed(&format!("{}: {err}", path.display()));
            }
        }
    }

    /// 右键菜单的 "Move Tabs to …"：写进配置文件，然后马上重载，不等文件监视。新位置由重载
    /// 用上（`apply_config` 重新划分窗口，侧栏的宽度和折叠照各窗口的 `sidebar`）。
    fn move_tabs(&mut self, placement: TabPlacement) {
        use crate::tab_position::SaveError;
        let Some(path) = self.config_path.clone() else {
            warn!("no config path: neither XDG_CONFIG_HOME nor HOME is set");
            self.move_tabs_failed("Neither XDG_CONFIG_HOME nor HOME is set.");
            return;
        };
        match crate::tab_position::save(&path, placement) {
            Ok(()) => {
                info!(
                    "tab_position is now {}",
                    config::tab_position_name(placement)
                );
                self.reload_config(false);
            }
            // 有语法错误时没写：照手动重载报一次配置的问题，用户知道要先修哪里。
            Err(SaveError::Syntax) => self.reload_config(true),
            Err(SaveError::Changed) => {
                info!("{} changed while saving tab_position", path.display());
                self.move_tabs_failed("config.toml changed while saving; try again.");
            }
            Err(SaveError::Other(reason)) => {
                warn!("could not write {}: {reason}", path.display());
                self.move_tabs_failed(&format!("{}: {reason}", path.display()));
            }
        }
    }

    fn move_tabs_failed(&mut self, detail: &str) {
        self.notice(
            NoticeKind::TabPositionFailed,
            "Kelp couldn't move the tabs.",
            detail,
        );
    }

    pub fn settings_failed(&mut self, detail: &str) {
        self.notice(
            NoticeKind::SettingsFailed,
            "Kelp couldn't open the settings file.",
            detail,
        );
    }

    /// 按当前配置（重新）开始监视配置文件和主题文件。要盯的路径没变时什么也不做。
    fn watch_config(&mut self) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let theme_files: Vec<PathBuf> = match &self.config.theme {
            ThemeSpec::Fixed(name) => vec![name.clone()],
            ThemeSpec::System { light, dark } => vec![light.clone(), dark.clone()],
        }
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect();
        let themes_dir = path.parent().map(|dir| dir.join("themes"));
        let targets = reload::Targets::new(&path, &theme_files, themes_dir.as_deref());
        if self
            .config_watch
            .as_ref()
            .is_some_and(|(t, _)| *t == targets)
        {
            return;
        }
        let main_tx = self.main_tx.clone();
        let watcher = reload::watch(targets.clone(), move || {
            main_tx.send(MainMsg::ConfigChanged);
        });
        self.config_watch = watcher.map(|w| (targets, w));
    }

    /// 重读配置，只重建变了的部分（kelp-shell.md §9.2）。文件整份不可用时保留旧配置。
    /// `manual` 是菜单的 Reload Configuration：有问题时总要提示一次，让用户知道重载做了。
    fn reload_config(&mut self, manual: bool) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        // 每条问题自己说了那一项怎么处理的（默认值还是旧值），只有整份没用上时才另加一句。
        let (mut problems, font, closing) = match config::reload(&path, &self.config) {
            // 多半是编辑器先截断再写，读在了中间：等写完的那个事件。
            config::Reloaded::Empty if !manual => {
                debug!("config file is empty; keeping the previous settings");
                return;
            }
            config::Reloaded::Empty => (
                vec![format!("{}: the file is empty", path.display())],
                FontOutcome::default(),
                Some(KEPT_PREVIOUS),
            ),
            config::Reloaded::Unusable(problems) => {
                (problems, FontOutcome::default(), Some(KEPT_PREVIOUS))
            }
            config::Reloaded::Loaded(loaded) => {
                let changes = reload::Changes::between(&self.config, &loaded.config);
                let widths = (
                    self.config.window.sidebar_width,
                    loaded.config.window.sidebar_width,
                );
                self.config = loaded.config;
                // 配置里的 sidebar_width 确实改了才以它为准，拖出来的宽度不被无关的保存冲掉。
                let mut saved = None;
                for w in self.windows.iter_mut() {
                    if let Some(sidebar) =
                        state_file::reloaded_sidebar(w.sidebar, widths.0, widths.1)
                    {
                        w.sidebar = sidebar;
                        saved = Some(sidebar);
                    }
                }
                // 换上新配置以后再写：文件里记的配置宽度要是新的。
                if let Some(sidebar) = saved {
                    self.save_sidebar(sidebar);
                }
                let font = self.apply_config(&changes);
                (loaded.problems, font, None)
            }
        };
        // 字体问题也算进来：字体换不上时配置会改回旧字体，之后每次保存都会再试一次、再报一次，
        // 和上次一样就不弹。
        problems.extend(font.problems);
        let report = ProblemReport {
            problems,
            closing,
            kind: ReportKind::Reload { manual },
        };
        self.report_problems(report, font.missing);
        self.watch_config();
    }

    /// 告诉用户配置的问题，加上装不上的字体。有字体装不上时，猜写错的提示要列已安装的字体
    /// （没加载过字体的进程里第一次要 0.8–2.7 s，见 [`installed_font_families`]），放到后台
    /// 线程算，算完经 [`MainMsg::ConfigProblems`] 回到 [`Self::finish_problems`]。代号和取代的
    /// 规则见 [`ProblemNotices`]。
    fn report_problems(&mut self, report: ProblemReport, missing_fonts: Vec<String>) {
        let begun = self.notices.begin(report.kind);
        let generation = begun.generation;
        // 取第一个窗口的：各窗口用同一份字体配置，装不上的字体也一样，不用按窗口分。
        let missing_fonts = begun.missing_fonts(missing_fonts, || {
            self.windows
                .views()
                .next()
                .map(|w| w.renderer.missing_fonts().to_vec())
                .unwrap_or_default()
        });
        if missing_fonts.is_empty() {
            self.finish_problems(generation, report);
            return;
        }
        let main_tx = self.main_tx.clone();
        let spawn = |job: FontJob| {
            std::thread::Builder::new()
                .name("kelp-font-hints".into())
                .spawn(move || {
                    let report = job();
                    main_tx.send(MainMsg::ConfigProblems(generation, report));
                })
                .map(drop)
        };
        let family = self.config.font.family.clone();
        if let Some(report) = with_font_problems(
            report,
            missing_fonts,
            family,
            installed_font_families,
            spawn,
        ) {
            self.finish_problems(generation, report);
        }
    }

    /// 报告齐了：接上现在的主题问题，该提示就提示（[`ProblemNotices::finish`]）。
    fn finish_problems(&mut self, generation: u64, report: ProblemReport) {
        let detail = self
            .notices
            .finish(generation, report, &self.theme_problems);
        if let Some(detail) = detail {
            self.notice(NoticeKind::Config, SETTINGS_NOT_APPLIED, &detail);
        }
    }

    /// 把新配置里变了的部分用上。返回字体的问题；主题的问题记在 `theme_problems` 里。
    fn apply_config(&mut self, changes: &reload::Changes) -> FontOutcome {
        let mut font = FontOutcome::default();
        // 配置里的字号没变时保留 Cmd+=/- 调过的字号。
        if changes.font_size {
            self.set_font_size(self.config.font.size);
        }
        if changes.font_face || changes.cell_height {
            font = self.apply_font_face(changes.font_face);
        }
        if changes.text {
            for w in self.windows.views_mut() {
                w.renderer
                    .set_minimum_contrast(self.config.text.minimum_contrast);
                w.renderer
                    .set_bold_is_bright(self.config.text.bold_is_bright);
            }
            self.redraw_all();
        }
        if changes.cursor {
            debug!(
                "cursor.blink is now {}, cursor.style {:?}",
                self.config.cursor.blink, self.config.cursor.style
            );
            // 关掉时马上常亮、不再定时；打开时从亮开始。
            for w in self.windows.iter_mut() {
                w.blink
                    .set_enabled(self.config.cursor.blink, Instant::now());
            }
            // 已经开着的 pane 也换；程序用 DECSCUSR 设过形状的由内核保留程序的。
            for pane in self.panes.values() {
                pane.set_default_cursor_shape(self.config.cursor.style);
            }
            self.redraw_all();
        }
        // 主题每次都重新选：配置里的名字没变，主题文件的内容也可能变了。没变时 apply_theme
        // 什么也不做。
        let wins = self.windows.ids();
        if !wins.is_empty() {
            let resolved = self.select_theme(&wins);
            self.theme_problems = resolved.problems;
            self.apply_theme(resolved.theme);
        }
        // 失焦变暗的设置每帧读，重画一帧就用上了。背景不透明度要交给渲染器，窗口跟着切换 opaque。
        if changes.window {
            for &win in &wins {
                self.sync_background_opacity(win);
            }
            self.redraw_all();
        }
        // tab_position 变了、sidebar_width 改了侧栏宽度（`reload_config` 里）都要重新划分窗口。
        for win in wins {
            self.relayout_if_changed(win);
        }
        font
    }

    /// 换字体族、回退列表和行高（kelp-shell.md §9.2）。渲染器换不上时保持原样，这里报问题，
    /// 并把配置里的这几项改回渲染器实际在用的，下次重载才会再试。`face_changed`：字体族或
    /// 回退列表变了（不只是行高）。每个窗口的渲染器都换；【推断】它们装的是同样的字体，换不上
    /// 时在第一个窗口就换不上，后面的不再试。
    fn apply_font_face(&mut self, face_changed: bool) -> FontOutcome {
        let mut outcome = FontOutcome::default();
        for win in self.windows.ids() {
            let Some(w) = self.windows.view_mut(win) else {
                continue;
            };
            let font = FontConfig {
                family: self.config.font.family.clone(),
                fallback: self.config.font.fallback.clone(),
                cell_height: self.config.font.cell_height,
                size_pt: self.font_size,
                ..w.renderer.font_config().clone()
            };
            if let Err(err) = w.renderer.set_font(font) {
                let current = w.renderer.font_config();
                self.config.font.family = current.family.clone();
                self.config.font.fallback = current.fallback.clone();
                self.config.font.cell_height = current.cell_height;
                return FontOutcome {
                    problems: vec![format!("font: {err:#}; keeping the previous font")],
                    missing: Vec::new(),
                };
            }
            outcome.missing = w.renderer.missing_fonts().to_vec();
            // 用户换了字体，可能就是为了装上 Nerd Font：新字体还缺的话再说一次。只改行高不算。
            if face_changed {
                self.nerd_font_noted = false;
            }
            self.fonts_changed(win);
        }
        outcome
    }

    /// 渲染器换了字体之后：重建 UI 列表（它们按建的时候的字体度量排版，不重建的话下一帧
    /// 还会按旧字体的尺寸画一次），作废缓存，按新的格子尺寸重算网格。
    fn fonts_changed(&mut self, win: WindowId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        w.tab_ui = UiList::new(w.renderer.text_measurer());
        w.status_ui = UiList::new(w.renderer.text_measurer());
        w.tab_bar = None;
        w.status = None;
        self.grid_changed(win);
    }

    /// 换字号，限制在配置允许的范围里。只记下要的字号，在 `about_to_wait` 里由
    /// [`Self::apply_font_size`] 统一生效：按住 Cmd+= 自动重复时，一轮事件里的几次合成一次
    /// 重建字体、reflow 和 SIGWINCH。
    fn set_font_size(&mut self, size: f32) {
        self.font_size = size.clamp(config::MIN_FONT_SIZE, config::MAX_FONT_SIZE);
    }

    /// 把 `font_size` 交给渲染器（和它正在用的不同时）。渲染器返回的是整窗的网格，不能直接
    /// 用：网格只占 `chrome.grid` 那一块，要按它重算。失败时 `font_size` 退回渲染器的字号。
    fn apply_font_size(&mut self) {
        for win in self.windows.ids() {
            let Some(w) = self.windows.view_mut(win) else {
                continue;
            };
            let current = w.renderer.font_config().size_pt;
            if self.font_size == current {
                continue;
            }
            if let Err(err) = w.renderer.set_font_size(self.font_size) {
                warn!("failed to set font size {}: {err:#}", self.font_size);
                self.font_size = current;
                return;
            }
            self.fonts_changed(win);
        }
    }

    /// Dock 图标的角标、"跳一下"和 agent 的系统通知（规则见 `attention.rs`）。
    #[cfg(target_os = "macos")]
    fn sync_attention(&mut self, now: Instant) {
        use crate::attention::{Notice, TabView, badge_count, badge_label};
        // 分屏时角标按 tab 数、按 pane 判断，跳不跳按 pane 记（attention.rs）。用户看得到的
        // pane 和 `mark_active_seen` 算已读的是同一批：有焦点的窗口的活动 tab 里画出来的
        // （[`shown`]），放大时藏起来的 pane 算没在看。所有窗口的 tab 都算。
        let mut tabs = Vec::new();
        let mut panes: Vec<TabView<PaneId>> = Vec::new();
        // 和 `panes` 一一对应：pane 在哪个窗口的哪个 tab。
        let mut owners = Vec::new();
        for w in self.windows.iter() {
            let focused = w.view.as_ref().is_some_and(|v| v.focused);
            let active = w.tabs.active();
            for tab in w.tabs.iter() {
                let Some(tree) = self.panes.tree(tab) else {
                    continue;
                };
                let start = panes.len();
                for id in tree.panes() {
                    let Some(pane) = self.panes.get(id) else {
                        continue;
                    };
                    panes.push(TabView {
                        tab: id,
                        status: pane.tab_status(now),
                        visible: focused && active == Some(tab) && shown(tree, id),
                        agent_done: pane
                            .agent
                            .status(now)
                            .is_some_and(|s| s.state == kelp_agents::AgentState::Done),
                    });
                    owners.push((w.id, tab));
                }
                tabs.push(start..panes.len());
            }
        }
        let label = badge_label(badge_count(tabs.into_iter().map(|r| &panes[r])));
        if label != self.dock_badge {
            self.effects.push_app(AppEffect::DockBadge(label.clone()));
            self.dock_badge = label;
        }
        let notices = self.attention.update(&panes, self.app_active);
        if notices.is_empty() {
            return;
        }
        // 一个 tab 最多发一条通知：几个 pane 同时有时 Blocked 优先。
        let mut notified: Vec<TabId> = Vec::new();
        for kind in [Notice::Blocked, Notice::Done] {
            for &(pane, n) in &notices {
                let Some(i) = panes.iter().position(|p| p.tab == pane) else {
                    continue;
                };
                let (win, tab) = owners[i];
                if n != kind || notified.contains(&tab) {
                    continue;
                }
                notified.push(tab);
                let title = self.tab_title(tab);
                self.effects
                    .push_window(win, WindowEffect::AgentNotify { tab, kind, title });
            }
        }
        if notices.iter().any(|&(_, n)| n == Notice::Blocked) {
            self.effects.push_app(AppEffect::RequestAttention);
        }
    }

    fn scroll(&mut self, win: WindowId, scroll: ViewportScroll) {
        if let Some(pane) = self.active_pane(win) {
            pane.core().lock().scroll_viewport(scroll);
            self.redraw(win);
            self.follow_scroll(win);
        }
    }

    /// 没有选区时什么都不做：macOS 上 Cmd+C 不发 ^C（§3.5）。写剪贴板是同步的
    /// （[`Host::clipboard_write`]）：同一批里紧跟着的 ⌘V 要读到这次复制的内容。
    fn copy_selection(&mut self, win: WindowId) {
        let Some(text) = self
            .active_pane(win)
            .and_then(|p| p.core().lock().selection_text())
        else {
            return;
        };
        self.host.clipboard_write(text);
    }

    /// 粘贴（⌘V）。先看剪贴板有哪些类型，按 文件 > 文本 > 图片 选来源、只读那一种
    /// （[`paste::choose_and_read`]）：文件粘贴转义后的路径；只有图片时存成临时 PNG，粘贴它的
    /// 路径（`docs/research/paste-image.md`）。最后都当作文本经 [`Session::paste_text`] 发出去。
    fn paste(&mut self, win: WindowId) {
        if !self.can_paste(win) {
            return;
        }
        let snapshot = self.host.clipboard_snapshot();
        let host = &mut self.host;
        #[cfg(unix)]
        let store = &self.paste_store;
        let read = paste::choose_and_read(snapshot.kinds, |source| match source {
            PasteSource::Text => host.clipboard_read_text().map(Clip::Text),
            PasteSource::FileUrls => {
                let mut paths = host.clipboard_read_file_urls();
                paths.retain(|p| p.is_absolute());
                (!paths.is_empty()).then_some(Clip::Paths(paths))
            }
            PasteSource::Image => {
                // 同一份剪贴板内容存过就直接用那个文件，不再读图（只有 TIFF 时要转 PNG，慢）。
                #[cfg(unix)]
                if let Some(path) = store.saved_for(snapshot.change_count) {
                    return Some(Clip::Saved(path));
                }
                // 不在这里读：只有 TIFF 时要转 PNG，大图要好几秒，交给后台线程。图片是最后一个
                // 来源，读不到也没有别的可换。
                Some(Clip::Image)
            }
        });
        let text = match read {
            Some((_, Clip::Text(text))) => text,
            Some((_, Clip::Paths(paths))) => {
                debug!("pasting {} files", paths.len());
                paste::escape_paths(&paths)
            }
            Some((_, Clip::Image)) => {
                self.read_image_later(win, snapshot.change_count);
                return;
            }
            #[cfg(unix)]
            Some((_, Clip::Saved(path))) => paste::escape_paths(&[path]),
            None => {
                debug!("nothing to paste in {:?}", snapshot.kinds);
                return;
            }
        };
        self.paste_text(win, text);
    }

    /// 现在能不能粘贴（⌘V、拖进文件）。没有活动的 pane、或者它的子进程已经退出（粘贴了也没
    /// 人读）时，不读剪贴板、不存图。
    ///
    /// 确认 sheet 挂着时菜单的 Paste 照样会来（sheet 是 key window，菜单不拦）：不接受，
    /// 免得有风险的粘贴换掉正在问的确认（换掉系统的退出就等于答复不退），或者没风险的
    /// 直接写进 sheet 后面的程序。改名输入框里的 ⌘V 走 text_editing_action，不经过这里。
    fn can_paste(&self, win: WindowId) -> bool {
        self.active_pane_id(win)
            .is_some_and(|pane| self.can_paste_into(pane))
    }

    /// 能不能往 `pane` 里粘贴：它的窗口上没有开着的确认，pane 还没退出。
    fn can_paste_into(&self, pane: PaneId) -> bool {
        #[cfg(target_os = "macos")]
        if self
            .panes
            .tab_of(pane)
            .and_then(|tab| self.windows.of_tab(tab))
            .and_then(|win| self.windows.view(win))
            .is_some_and(|w| w.sheets.asking())
        {
            debug!("a confirm is open, ignoring paste");
            return false;
        }
        self.panes
            .get(pane)
            .is_some_and(|pane| pane.exited.is_none())
    }

    /// 剪贴板里只有图片：在读图线程上读出来（只有 TIFF 时转成 PNG）、存成临时文件，存好了
    /// 回到主线程把路径粘贴进现在这个 pane（[`Session::image_read`]）。主线程不等：大图转换要
    /// 好几秒（`docs/research/paste-image.md` §12）。
    ///
    /// 同一份剪贴板内容（`change_count` 相同）已经在读，就不再读一次，把这个 pane 也挂上，
    /// 读完一起粘贴；同一个 pane 连按两次只粘贴一次。
    #[cfg(unix)]
    fn read_image_later(&mut self, win: WindowId, change_count: Option<i64>) {
        let Some(pane) = self.active_pane_id(win) else {
            return;
        };
        if change_count.is_some()
            && let Some(reading) = self
                .image_pastes
                .iter_mut()
                .find(|p| p.change_count == change_count)
        {
            debug!("already reading this clipboard image");
            if !reading.panes.contains(&pane) {
                reading.panes.push(pane);
            }
            return;
        }
        let id = self.next_image_paste;
        self.next_image_paste += 1;
        let job = ImageJob {
            id,
            read: self.host.clipboard_png_reader(),
            saver: self.paste_store.saver(),
        };
        match self.send_image_job(job) {
            Ok(()) => self.image_pastes.push(ImagePaste {
                id,
                change_count,
                panes: vec![pane],
            }),
            Err(err) => warn!("could not start reading the clipboard image: {err}"),
        }
    }

    /// 交给读图线程，还没有就起一个。只有一个线程：连按 ⌘V 粘贴几张不同的图，不会一次起好几个
    /// 线程、同时转好几张大图（一张 8000² 的 TIFF 峰值约 1.75 GB），结果也按按下的顺序回来。
    ///
    /// 线程意外退出了（发不进去）：排在它那里的读图跟着丢了，它们的记录永远等不到结果，之后
    /// 同一份剪贴板的 ⌘V 都会合并进去、再也粘不出来。所以清掉这些记录、提示一次，起新线程重发
    /// 这一次。
    #[cfg(unix)]
    fn send_image_job(&mut self, job: ImageJob) -> std::io::Result<()> {
        let job = match &self.image_worker {
            Some(worker) => match worker.tx.send(job) {
                Ok(()) => return Ok(()),
                Err(mpsc::SendError(job)) => {
                    self.image_worker = None;
                    self.image_reader_lost();
                    job
                }
            },
            None => job,
        };
        let worker = ImageWorker::start(self.main_tx.clone())?;
        worker
            .tx
            .send(job)
            .map_err(|_| std::io::Error::other("the image reader has stopped"))?;
        self.image_worker = Some(worker);
        Ok(())
    }

    /// 读图线程意外没了（[`Session::send_image_job`]）：排在它那里的读图作废。它已经读完、
    /// 结果还在主线程队列里没处理的也一起作废（结果到了找不到记录，存好的文件由 `SavedImage`
    /// 删掉）。
    ///
    /// 作废的都是更早的剪贴板内容（同一份内容的 ⌘V 会合并进已有的记录，不会发新的读图），
    /// 这一次 ⌘V 会重发、照常贴出来。所以提示说的是之前那张图，用户要贴得重新复制它；等着的
    /// pane 都不在了就不提示，和 [`Session::image_read`] 一样。
    #[cfg(unix)]
    fn image_reader_lost(&mut self) {
        let lost = std::mem::take(&mut self.image_pastes);
        if lost.is_empty() {
            return;
        }
        warn!(
            "the image reader stopped, {} image pastes are lost",
            lost.len()
        );
        let waiting = lost
            .iter()
            .flat_map(|p| &p.panes)
            .any(|&id| self.panes.get(id).is_some_and(|p| p.exited.is_none()));
        if waiting {
            self.notice(
                NoticeKind::PasteFailed,
                "Kelp couldn't paste an earlier image.",
                "Kelp stopped reading it before it finished. Copy the image again to paste it.",
            );
        }
    }

    /// 后台读完图片（[`Session::read_image_later`]）。粘贴进按过 ⌘V 的每个 pane，切到别的 tab
    /// 了也一样；已经关了、子进程退出了的 pane 跳过。太大或者存不了时提示一次，等着的 pane
    /// 全都不在了就不提示。
    ///
    /// 存好的文件总要登记，退出时才删得到。按发起时的版本号记：读的时候剪贴板已经换了内容
    /// 的话，读到的可能是新的图，记在旧版本号下面也不会被错用，版本号只增不减，旧的不会再来。
    #[cfg(unix)]
    fn image_read(&mut self, read: ImageRead) {
        let ImageRead { id, outcome } = read;
        let Some(i) = self.image_pastes.iter().position(|p| p.id == id) else {
            return;
        };
        let ImagePaste {
            change_count,
            panes,
            ..
        } = self.image_pastes.remove(i);
        let saved = match outcome {
            ImageOutcome::Saved(file) => {
                let path = file.take();
                self.paste_store.saved(change_count, path.clone());
                Ok(path)
            }
            other => Err(other),
        };
        let live: Vec<PaneId> = panes
            .into_iter()
            .filter(|&id| self.panes.get(id).is_some_and(|p| p.exited.is_none()))
            .collect();
        if live.is_empty() {
            debug!("the panes that pasted the image are gone");
            return;
        }
        match saved {
            Ok(path) => {
                debug!("pasting an image as a file into {} panes", live.len());
                let text = paste::escape_paths(&[path]);
                for pane in live {
                    self.paste_text_into(pane, text.clone());
                }
            }
            Err(ImageOutcome::Unusable(err)) => self.image_unusable(err),
            Err(ImageOutcome::Failed(err)) => {
                warn!("could not save the pasted image: {err}");
                self.notice(
                    NoticeKind::PasteFailed,
                    "Kelp couldn't paste the image.",
                    &err.to_string(),
                );
            }
            Err(ImageOutcome::Nothing) => debug!("no image in the clipboard after all"),
            Err(ImageOutcome::Saved(_)) => unreachable!("a saved image is taken above"),
        }
    }

    /// 剪贴板里的图片太大（[`paste::PngError`]）：提示，不粘贴。贴了没反应又没提示最让人摸不着
    /// 头脑。
    ///
    /// 大小按 Finder 的口径用十进制 MB（1 MB = 1 000 000 字节），和用户在 Finder 里看到的对得上。
    /// 图片的大小向上取整、上限向下取整：刚过上限的图片显示的数字也比上限大。只有 TIFF、转换前
    /// 就放弃时没有 PNG 的大小，不报数字，建议存成文件拖进来（拖放只粘贴路径，不读图片）。
    fn image_unusable(&mut self, err: paste::PngError) {
        debug!("clipboard image is unusable: {err:?}");
        const MB: u64 = 1_000_000;
        let body = match err {
            paste::PngError::TooLarge { bytes } => format!(
                "The image is about {} MB. Images up to {} MB can be pasted.",
                bytes.div_ceil(MB),
                paste::MAX_IMAGE_BYTES as u64 / MB
            ),
            paste::PngError::TooLargeToConvert => "The image is too large to convert for \
                 pasting. Save it as a file and drag the file into the window instead."
                .to_owned(),
        };
        self.notice(
            NoticeKind::PasteFailed,
            "The image is too large to paste.",
            &body,
        );
    }

    /// 别的平台还没有存图的地方（[`paste::PasteStore`] 只在 unix 上）：只有图片时不粘贴。
    #[cfg(not(unix))]
    fn read_image_later(&mut self, _win: WindowId, _change_count: Option<i64>) {
        debug!("pasting images is not supported here");
    }

    /// 文件拖进了窗口，一个文件调一次。同一轮事件里拖进来的攒起来，
    /// 到 [`Session::tick`] 合成一次粘贴（[`Session::paste_dropped`]）。
    pub fn file_dropped(&mut self, win: WindowId, path: PathBuf) {
        if !self.is_window(win) {
            return;
        }
        if let Some(w) = self.windows.view_mut(win) {
            w.dropped.push(path);
        }
    }

    /// 把每个窗口攒下的拖放文件当作转义后的路径粘贴进它的活动 tab，用空格分隔（和 Finder
    /// 复制的文件一样）。
    fn paste_dropped(&mut self) {
        for win in self.windows.ids() {
            let Some(w) = self.windows.view_mut(win) else {
                continue;
            };
            if w.dropped.is_empty() {
                continue;
            }
            let mut paths = std::mem::take(&mut w.dropped);
            paths.retain(|p| p.is_absolute());
            if paths.is_empty() || !self.can_paste(win) {
                continue;
            }
            debug!("pasting {} dropped files", paths.len());
            self.paste_text(win, paste::escape_paths(&paths));
        }
    }

    /// 文件拖到窗口上松开（Swift 外壳的 `kelp_window_drop_files`）：转义后的路径用空格分隔，
    /// 当场粘贴进落点下面的 pane（[`Session::drop_target`]），不改焦点。返回粘了没有（挂上
    /// 确认也算）。有一个不是绝对路径就整批不粘：少粘一个参数，后面接 rm、mv 时看不出来。
    pub fn files_dropped_at(
        &mut self,
        win: WindowId,
        pos: (f64, f64),
        paths: Vec<PathBuf>,
    ) -> bool {
        if !self.is_window(win) || paths.is_empty() {
            return false;
        }
        let relative = paths.iter().filter(|p| !p.is_absolute()).count();
        if relative > 0 {
            debug!(
                "{relative} of {} dropped paths are relative; none pasted",
                paths.len()
            );
            return false;
        }
        let Some(pane) = self.drop_target(win, pos) else {
            return false;
        };
        debug!("pasting {} dropped files", paths.len());
        self.paste_text_into(pane, paste::escape_paths(&paths));
        true
    }

    /// 文字拖到窗口上松开（`kelp_window_drop_text`）：和粘贴一样，开着 bracketed paste 时包起来，
    /// 有风险时先确认；落点和返回值同 [`Session::files_dropped_at`]。
    pub fn text_dropped_at(&mut self, win: WindowId, pos: (f64, f64), text: String) -> bool {
        if !self.is_window(win) || text.is_empty() {
            return false;
        }
        let Some(pane) = self.drop_target(win, pos) else {
            return false;
        };
        debug!("pasting {} dropped bytes", text.len());
        self.paste_text_into(pane, text);
        true
    }

    /// 拖放粘进哪个 pane：落点（物理像素）下面的；落在分隔线、tab 栏、网格外时是活动 pane。
    /// 不能粘贴时是 None。
    fn drop_target(&self, win: WindowId, pos: (f64, f64)) -> Option<PaneId> {
        let pane = self
            .pane_under(win, pos)
            .or_else(|| self.active_pane_id(win))?;
        self.can_paste_into(pane).then_some(pane)
    }

    /// 把文字粘贴进 `win` 的活动 tab。程序没开 bracketed paste、内容又可能被当成命令执行时（见
    /// `kelp_core::paste_risk`），先挂一个确认 sheet，用户选了 Paste 才发出去。
    fn paste_text(&mut self, win: WindowId, text: String) {
        if let Some(pane) = self.active_pane_id(win) {
            self.paste_text_into(pane, text);
        }
    }

    /// 粘贴进 `pane_id`（不一定是活动的 pane：后台读完的图片回到发起时的 pane）。
    fn paste_text_into(&mut self, pane_id: PaneId, text: String) {
        let Some(tab) = self.panes.tab_of(pane_id) else {
            return;
        };
        let Some(pane) = self.panes.get(pane_id) else {
            return;
        };
        let bracketed = pane.core().lock().modes().bracketed_paste;
        match kelp_core::paste_risk(&text, bracketed) {
            None => self.send_paste(pane_id, &text),
            Some(risk) => {
                let (title, body) = paste_prompt(risk);
                // 同一个 tab 已经在问了：sheet 挡着窗口，不再叠一个（dialog 忽略相同的请求）。
                self.ask(
                    self.windows.of_tab(tab),
                    Pending::Paste {
                        tab,
                        pane: pane_id,
                        text,
                    },
                    confirm_spec(title, body.to_owned(), "Paste"),
                );
            }
        }
    }

    /// 粘到 `id` 这个 pane：确认过的粘贴回到发起时的 pane，确认期间焦点换到别的 pane 也一样。
    fn send_paste(&mut self, id: PaneId, text: &str) {
        if let Some(pane) = self.panes.get(id)
            && pane.exited.is_none()
        {
            pane.core().lock().scroll_viewport(ViewportScroll::Bottom);
            pane.paste(text);
            let Some(win) = self
                .panes
                .tab_of(id)
                .and_then(|tab| self.windows.of_tab(tab))
            else {
                return;
            };
            if let Some(w) = self.windows.get_mut(win) {
                w.blink.activity(Instant::now());
            }
            self.redraw(win);
            if self.active_pane_id(win) == Some(id) {
                self.follow_scroll(win);
            }
        }
    }

    fn handle_core_events(&mut self, id: PaneId, events: Vec<TermEvent>) {
        for event in events {
            match event {
                TermEvent::Title(title) => {
                    // 显示的没变（同样的标题又发了一遍）就不重设窗口标题、不重画。
                    if self
                        .panes
                        .get_mut(id)
                        .is_some_and(|pane| pane.set_title(&title))
                    {
                        self.pane_title_changed(id);
                    }
                }
                TermEvent::ClipboardStore { kind, data } => self.store_clipboard(kind, data),
                // 读取默认拒绝，不应答（§3.5）。
                TermEvent::ClipboardLoad { kind } => {
                    debug!("denied OSC 52 read of {kind:?} from {id:?}");
                }
                TermEvent::ProgramStatus(change) => {
                    if let Some(outcome) = kelp_agents::osc::interpret(&change)
                        && let Some(pane) = self.panes.get_mut(id)
                    {
                        pane.agent.on_osc(outcome, Instant::now());
                        self.pane_agent_changed(id);
                    }
                }
                // shell 重新显示提示符：前台的 agent 结束了。
                TermEvent::PromptStart => {
                    if let Some(pane) = self.panes.get_mut(id) {
                        pane.agent_prompt_start(Instant::now());
                        pane.last_probe = None;
                    }
                    self.pane_agent_changed(id);
                    self.title_activity(id);
                }
                // 开始跑一条命令：可能就是 claude / codex，马上探测一次。
                TermEvent::CommandStart => {
                    if let Some(pane) = self.panes.get_mut(id) {
                        pane.last_probe = None;
                    }
                    self.maybe_probe(id);
                    self.title_activity(id);
                }
                other => debug!("{id:?}: {other:?}"),
            }
        }
    }

    /// OSC 52 写入：默认允许，超过上限丢弃（§3.5）。Linux 的 primary selection 以后再做。
    fn store_clipboard(&mut self, kind: ClipboardKind, data: Vec<u8>) {
        let policy = self.clipboard_policy;
        if !policy.allow_write || data.len() > policy.max_bytes || kind != ClipboardKind::Clipboard
        {
            debug!("dropped OSC 52 write of {} bytes to {kind:?}", data.len());
            return;
        }
        let text = String::from_utf8_lossy(&data).into_owned();
        self.host.clipboard_write(text);
    }

    fn handle_key(&mut self, win: WindowId, input: KeyInput) {
        // 松开：只有按下交给过内核的键才把松开交给它，并且交给当时收到按下的 pane。
        // 被快捷键或原生菜单吃掉的按下从没交给内核，它们的松开也就不会发出去（review #7）。
        if input.event.state == KeyState::Release {
            let Some((held, mods)) = self
                .windows
                .get_mut(win)
                .and_then(|w| w.held_keys.release(input.physical))
            else {
                return;
            };
            if let Some(pane) = self.panes.get(held)
                && pane.exited.is_none()
            {
                let mut release = input.event;
                // 修饰键沿用按下时算好的：右 Option+a 按下时去掉了 ALT，松开时也不能再带上。
                release.mods = mods;
                pane.key(&release);
            }
            return;
        }
        // 拖着 tab 时按 Esc：取消拖动，tab 回到原位。这次按键不交给终端。
        if input.event.logical == kelp_core::Key::Named(kelp_core::NamedKey::Escape)
            && let Some((drag, _)) = self.windows.get_mut(win).and_then(|w| w.tab_drag.as_mut())
            && drag.cancel()
        {
            self.redraw(win);
            return;
        }
        // 修饰键用原样的，不用去掉右 Option 之后的。
        let dispatch = commands::dispatch(
            Platform::current(),
            &input.event.logical,
            input.mods,
            input.event.state == KeyState::Repeat,
            &WindowCommands {
                session: self,
                win: Some(win),
            },
        );
        match key_command(Platform::current(), dispatch, || self.clear_to_start(win)) {
            KeyCommand::Perform(action) => return self.perform(win, action),
            KeyCommand::Done => return,
            KeyCommand::Encode => {}
        }

        let Some(id) = self.active_tab(win) else {
            return;
        };
        let Some(pane_id) = self.panes.focused_id(id) else {
            return;
        };
        let Some(pane) = self.panes.get(pane_id) else {
            return;
        };
        // 子进程退出后，按一个普通键关掉这个 pane。分屏时只关它，兄弟 pane 里的程序照常跑；
        // 最后一个 pane 时 `close_pane` 连 tab 一起关，和分屏之前一样。
        if pane.exited.is_some() {
            if closes_exited_pane(&input) {
                self.close_pane(pane_id);
            }
            return;
        }
        if let Some(ws) = self.windows.get_mut(win) {
            ws.held_keys.press(input.physical, pane_id, &input.event);
        }
        let wrote = pane.key(&input.event);
        if wrote {
            // 内核不为主线程的调用发 Damage，滚回底部后要自己请求重画。
            pane.core().lock().scroll_viewport(ViewportScroll::Bottom);
            if let Some(w) = self.windows.get_mut(win) {
                w.blink.activity(Instant::now());
            }
            self.redraw(win);
            self.follow_scroll(win);
        }
    }

    /// 输入法提交：清掉预编辑，把文字交给活动 pane。
    fn ime_commit(&mut self, win: WindowId, text: &str) {
        self.ime_preedit(win, None);
        if let Some(pane) = self.active_pane(win) {
            pane.core().lock().scroll_viewport(ViewportScroll::Bottom);
            pane.commit_text(text);
            if let Some(w) = self.windows.get_mut(win) {
                w.blink.activity(Instant::now());
            }
            self.redraw(win);
            self.follow_scroll(win);
        }
    }

    /// 换掉活动 pane 的预编辑；None 是清掉。预编辑每变一次在内核锁里量一次簇（`measure_text`），
    /// 渲染端照着排，和上屏以后的网格一致。组字途中模式（2027）或宽度表变了不重算，等下一次变化。
    fn ime_preedit(&mut self, win: WindowId, mut preedit: Option<Preedit>) {
        if let Some(pane) = self
            .active_tab(win)
            .and_then(|id| self.panes.focused_mut(id))
        {
            if let Some(p) = &mut preedit {
                pane.core().lock().measure_text(&p.text, &mut p.clusters);
            }
            pane.composing = preedit.is_some();
            pane.view.set_preedit(preedit);
            self.redraw(win);
        }
    }

    fn render(&mut self, win: WindowId) {
        // 先放唤醒闸、再取快照（paint 里），顺序不能反：放开以后来的输出会再唤醒、画进下一帧；
        // 反过来的话，取完快照到放开之间来的输出既没画进这一帧，也不会再唤醒。
        // 这一帧最后画不画（GPU 丢了、尺寸是 0）都放：拿着的理由是"马上要画"，不管画没画成。
        self.release_wakeups(win);
        // 拖动的第一帧就贴左上角，松手后的第一帧就居中（这一帧本来就要画，不用另要）。
        self.sync_centering(win);
        // RedrawRequested 比 about_to_wait 先到。先应用新网格再取快照，这一帧就是新尺寸，
        // 不用等子进程下一次输出（前台跑着 sleep、tail -f 时它可能一直不输出）。
        self.apply_pending_grid(win);
        self.refresh_handle(win);
        // 每一帧先过 GPU 这一关：设备丢了就不再画（网格照样应用，子进程照样拿到新尺寸）。
        // kelp-render 在设备丢失后上传字形会 panic，所以碰 GPU 的事都在 paint 里。
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        match w.gpu.gate(w.renderer.gpu_device_lost()) {
            crate::gpu_loss::Gate::Draw => self.paint(win),
            crate::gpu_loss::Gate::Skip { newly_lost } => {
                if let Some(reason) = newly_lost {
                    Self::announce_gpu_loss(w, &mut self.effects, &reason);
                }
            }
        }
    }

    /// 画一帧。只能经 `render` 调（过了 GPU 那一关之后）。侧栏正在滑时，这一帧按滑到一半的
    /// 布局画（换进 `w.chrome`，画完换回来，点击照旧按终点的布局算），再要下一帧：Fifo 的
    /// present 按显示器的刷新放行，所以动画跟着刷新率走，不用自己定时。
    fn paint(&mut self, win: WindowId) {
        debug_assert!(
            self.windows.view(win).is_none_or(|w| w.held.is_empty()),
            "wakeup gates are released before the snapshot (see render)"
        );
        let Some(sliding) = self.sliding_chrome(win, Instant::now()) else {
            self.paint_frame(win);
            return;
        };
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        let target = std::mem::replace(&mut w.chrome, sliding);
        self.paint_frame(win);
        if let Some(w) = self.windows.view_mut(win) {
            w.chrome = target;
        }
        // 待收起时画面跟着指针，指针动了才要下一帧。
        if self
            .windows
            .get(win)
            .is_some_and(|w| w.sidebar_anim.is_some())
        {
            self.redraw(win);
        }
    }

    /// 侧栏这一帧要画的布局（[`chrome::sliding`]）：动画中途，或者拖分隔条到了待收起（边缘按
    /// 阻尼往里退，宽度不变）。都不是、动画已经放完（顺手清掉）、或者换成了没有侧栏的上方布局时
    /// 为 None，按 `w.chrome` 画。
    fn sliding_chrome(&mut self, win: WindowId, now: Instant) -> Option<Chrome> {
        let ws = self.windows.get_mut(win)?;
        let w = ws.view.as_ref()?;
        let shown = match (ws.sidebar_collapsing, ws.sidebar_anim) {
            (Some(over), _) => {
                let width = w.chrome.tab_strip.w;
                if w.chrome.sidebar.is_none_or(|s| s.collapsed) || width <= 0.0 {
                    return None;
                }
                ((width - over) / width).max(0.0)
            }
            (None, Some(anim)) => {
                if anim.finished(now) || w.chrome.sidebar.is_none() {
                    ws.sidebar_anim = None;
                    return None;
                }
                anim.shown(now)
            }
            (None, None) => return None,
        };
        let side = |collapsed| {
            chrome::layout(&ChromeInput {
                sidebar_collapsed: collapsed,
                ..w.chrome_input
            })
        };
        Some(chrome::sliding(
            &w.chrome,
            &side(false),
            &side(true),
            shown,
            w.scale as f32,
        ))
    }

    /// 按 `w.chrome` 画一帧。
    fn paint_frame(&mut self, win: WindowId) {
        #[cfg(feature = "frame-stats")]
        let started = Instant::now();
        debug_assert!(
            !self.windows.view(win).is_some_and(|w| w.gpu.lost()),
            "paint after the GPU device was lost"
        );
        // 玻璃跟着这一帧画的侧栏走，tab 栏的底色也看它（`tab_bar_key`）。
        self.sync_backdrop(win);
        // 先比一个便宜的 key（tab、标题版本、退出状态、活动 tab、悬停、宽度），没变就不构建
        // 模型、不克隆标题，也不碰任何 pane 的锁。
        // 原生 tab 栏（Native）时 tab_ui 一直是空的：不画 tab 栏，spinner 也就不定时要帧。
        let key = self.windows.get(win).and_then(|ws| {
            let w = ws.view.as_ref()?;
            (w.chrome_mode == ChromeMode::Drawn)
                .then(|| self.tab_bar_key(ws, w))
                .filter(|key| w.tab_bar.as_ref() != Some(key))
        });
        if let Some(key) = key
            && let Some(ws) = self.windows.get(win)
            && let Some(w) = ws.view.as_ref()
        {
            let model = self.tab_bar_model(ws);
            let layout = ws.arranged_tab_layout(w);
            // 正在改名的标题挪了位置（窗口 resize、侧栏、tab 增减、滚动）：输入框不跟着挪，按
            // Finder 的习惯提交。标题文字变了（程序发了 OSC 2）位置不变，不打断。
            let moved = w
                .renames
                .iter()
                .any(|r| !r.ending && ws.title_rect(&layout, r.tab) != Some(r.rect));
            if let Some(w) = self.windows.view_mut(win) {
                tabbar::build(&mut w.tab_ui, &model, &layout, &key.colors);
                w.tab_bar = Some(key);
            }
            if moved {
                self.commit_renames(win);
            }
        }
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        // 活动 tab 的布局（splits.md §4）：每个 pane 画在自己的矩形里，滚动条、状态条按焦点
        // pane 的矩形摆。没有 pane 时（没有内核后端）布局是空的，按整个网格区域摆。
        let active = ws.tabs.active();
        match active.and_then(|tab| self.panes.tree(tab)) {
            Some(tree) => tree.layout(&layout_params(w), &mut w.split_layout),
            None => {
                w.split_layout.panes.clear();
                w.split_layout.dividers.clear();
            }
        }
        let focused = active.and_then(|tab| self.panes.focused_id(tab));
        let grid_rect = focused
            .and_then(|id| w.split_layout.rect_of(id))
            .unwrap_or(w.chrome.grid);

        // 悬停在链接上时，左下角显示它真实指向哪里（显示的文字可能是假的）。分屏时摆在链接
        // 所在的 pane 里，不一定是焦点 pane。
        let hovered = w.split_layout.panes.iter().find_map(|&(id, rect)| {
            let link = self.panes.get(id)?.hovered_link.as_ref()?;
            Some((display_uri(&link.uri, 300), rect))
        });
        let status_rect = hovered.as_ref().map_or(grid_rect, |&(_, rect)| rect);
        let status = (
            hovered.map(|(text, _)| text),
            status_rect,
            w.renderer.theme().ui.clone(),
        );
        if w.status.as_ref() != Some(&status) {
            status::build(
                &mut w.status_ui,
                status.0.as_deref(),
                status_rect,
                &status.2,
            );
            w.status = Some(status);
        }

        let colors = w.renderer.theme().ui.clone();
        // 分隔线和失焦变暗（一个 pane 或放大时是空的）。"background" 每帧取主题背景，
        // 换主题、跟随系统换明暗后自然跟上。
        match focused {
            Some(focused) => {
                let window = &self.config.window;
                let fill = match window.unfocused_split_fill {
                    SplitFill::Color(color) => color,
                    SplitFill::Background => w.renderer.theme().terminal.bg,
                };
                split_chrome::build(
                    &mut w.split_ui,
                    &w.split_layout,
                    focused,
                    fill,
                    window.unfocused_split_opacity,
                    &colors,
                );
            }
            None => w.split_ui.clear(),
        }
        let now = Instant::now();
        let mut frame = w.renderer.begin_frame();
        let blink = &ws.blink;
        let text_on = blink.text_on(now);
        for &(id, rect) in &w.split_layout.panes {
            let Some(pane) = self.panes.get_mut(id) else {
                continue;
            };
            pane.view.set_focused(Some(id) == focused);
            pane.draw(&mut frame, rect, |b| blink.on(b, now), text_on);
        }
        frame.ui(&mut w.split_ui);
        // 文字闪烁的相位所有 pane 共用：任何一个画出来的 pane 有闪烁的字就要定时醒来。
        ws.text_blinking = crate::pane::text_blinking(
            w.split_layout
                .panes
                .iter()
                .filter_map(|&(id, _)| self.panes.get(id)),
        );
        let pane = focused.and_then(|id| self.panes.get(id));
        ws.view_text.show(pane);
        // 浮层滚动条：视口偏移和上一帧不同（同一个 pane）就是滚动过，显示一会儿。
        let scrollbar = pane.and_then(|pane| {
            let viewport = pane.snapshot().viewport;
            let seen = focused.map(|id| (id, viewport.display_offset));
            if let (Some((id, before)), Some((now_id, offset))) = (ws.scroll_seen, seen)
                && id == now_id
                && before != offset
            {
                ws.scrollbar.scrolled(now);
            }
            ws.scroll_seen = seen;
            ws.scrollbar
                .visible(now)
                .then(|| {
                    crate::scrollbar::geometry(
                        grid_rect,
                        viewport,
                        pane.snapshot().rows_count,
                        ws.scrollbar.thick(),
                    )
                })
                .flatten()
        });
        crate::scrollbar::build(&mut w.scroll_ui, scrollbar, ws.scrollbar.thick(), &colors);
        // 画在网格之上。
        frame.ui(&mut w.scroll_ui);
        let handle = ws
            .handle
            .and_then(|(id, hot)| Some((w.split_layout.rect_of(id)?, hot)));
        crate::pane_handle::build(
            &mut w.handle_ui,
            handle.map(|(rect, _)| rect),
            handle.is_some_and(|(_, hot)| hot),
            &colors,
        );
        frame.ui(&mut w.handle_ui);
        frame.ui(&mut w.status_ui);
        // tab 栏和侧栏最后画：侧栏滑进滑出时盖在网格上（右侧布局时网格不动），平时它们和
        // 网格不重叠。玻璃侧栏先把那块挖空，侧栏的内容再画在上面。
        if let Some(strip) = w.glass {
            frame.clear_rect(strip);
        }
        frame.ui(&mut w.tab_ui);
        let outcome = frame.present();
        #[cfg(feature = "frame-stats")]
        self.stats
            .frame(started, matches!(outcome, FrameOutcome::Presented(_)));
        if let FrameOutcome::Skipped(reason) = outcome {
            debug!("frame skipped: {reason:?}");
        }
        // 画帧失败时兜底查一次设备丢失（万一哪个后端的 lost 回调没来）。
        if !matches!(outcome, FrameOutcome::Presented(_)) {
            Self::check_gpu_of(w, &mut self.effects);
        }
        match outcome {
            FrameOutcome::Presented(_) => w.retry.succeeded(),
            // NeedsRedraw 有两种来源：字形还在 worker 里，或者 present 超时、surface 失效后重试
            // 仍然失败，渲染器对外不区分。前几次马上重试，之后退避（等 about_to_wait 按
            // retry.at 唤醒），免得一直失败时按刷新率空转；字形画好时 worker 会另外经
            // RenderWake 唤醒，所以退避不会拖慢字形出现。
            _ if needs_another_frame(outcome)
                && !w.gpu.lost()
                && w.retry.failed(Instant::now()) =>
            {
                w.frame_wanted.set(true);
            }
            _ => {}
        }
        // 候选窗位置由渲染端算：有预编辑时对准插入点，没有时对准终端光标所在的格子，
        // 已经算上了网格区域的偏移（逻辑像素）。
        let Some(pane) = pane else { return };
        let area = w.renderer.ime_cursor_area(&pane.view);
        if w.ime_area != Some(area) {
            w.ime_area = Some(area);
            self.effects
                .push_window(w.id, WindowEffect::SetImeRect(area));
        }
    }

    fn tab_bar_key(&self, ws: &WindowState, w: &View) -> TabBarKey {
        let now = Instant::now();
        let c = &w.chrome;
        TabBarKey {
            tabs: ws.tabs.iter().map(|id| self.tab_key(id, now)).collect(),
            active: ws.tabs.active_index(),
            hovered: w.tab_hover,
            bar: (c.placement, c.tab_strip, c.reserve_x, c.title_strip),
            scroll: tab_scroll(w, ws.tabs.len(), ws.tabs.active_index()),
            resizing_sidebar: ws.sidebar_drag.is_some(),
            renaming: ws.renaming_tab(),
            collapsing_sidebar: ws.sidebar_collapsing.is_some(),
            // 只有拖动时才算一次布局。
            drag: ws.dragged_tab().map(|from| {
                let layout = ws.arranged_tab_layout(w);
                (from, layout.tabs.get(from).map(|t| t.tab))
            }),
            colors: chrome_colors(&w.renderer.theme().ui, w.focused, w.glass.is_some()),
        }
    }

    /// tab 的标题：焦点 pane 的（已经去掉了 agent 的状态字形）。
    fn tab_title(&self, id: TabId) -> String {
        self.panes.focused(id).map_or_else(
            || crate::pane::DEFAULT_TITLE.to_owned(),
            |p| p.title.clone(),
        )
    }

    /// 一个 tab 显示的东西的版本：标题看焦点 pane 的 `title_generation`，不克隆标题。
    fn tab_key(&self, id: TabId, now: Instant) -> TabKey {
        (
            id,
            // 焦点换了 pane 时标题换了，title_generation 却可能碰巧相同。
            self.panes.focused_id(id),
            self.panes.focused(id).map_or(0, |p| p.title_generation),
            self.tab_shown(id, now),
        )
    }

    /// 原生 tab 栏（Native）：布局或 tab 列表和上次发出的不同就发出去。kelp-ffi 每次派发效果前调，
    /// 所以每次调用最多发一次，Swift 调完 `kelp_tab_select` 当场就收到新的活动 tab。比的时候只比
    /// 编号和版本（[`Session::tab_key`]），不克隆标题；`tab_shown` 每个 tab 收集一次 pane 的状态。
    /// 每个窗口各比各的；Drawn 的窗口什么也不做。
    pub fn sync_native_chrome(&mut self) {
        for win in self.windows.ids() {
            self.sync_native_chrome_of(win);
        }
    }

    fn sync_native_chrome_of(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let Some(w) = ws
            .view
            .as_ref()
            .filter(|w| w.chrome_mode == ChromeMode::Native)
        else {
            return;
        };
        let layout = self.native_tab_layout(ws.sidebar);
        let layout_changed = w.sent_tab_layout != Some(layout);
        let now = Instant::now();
        let tabs_unchanged = w.sent_tabs.as_ref().is_some_and(|sent| {
            sent.active == ws.tabs.active()
                && sent.tabs.len() == ws.tabs.len()
                && ws
                    .tabs
                    .iter()
                    .zip(&sent.tabs)
                    .all(|(id, key)| *key == self.tab_key(id, now))
        });
        let sent = (!tabs_unchanged).then(|| {
            let key = NativeTabsKey {
                tabs: ws.tabs.iter().map(|id| self.tab_key(id, now)).collect(),
                active: ws.tabs.active(),
            };
            let tabs: Vec<NativeTab> = ws
                .tabs
                .iter()
                .map(|id| {
                    let shown = self.tab_shown(id, now);
                    NativeTab {
                        id,
                        title: self.tab_title(id),
                        status: shown.status,
                        tooltip: shown.status.map(|s| s.tooltip(shown.bypass)),
                        exited: shown.exited,
                    }
                })
                .collect();
            (key, tabs)
        });
        if layout_changed {
            self.effects
                .push_window(win, WindowEffect::TabLayoutChanged(layout));
        }
        let sent = sent.map(|(key, tabs)| {
            self.effects.push_window(
                win,
                WindowEffect::TabsChanged {
                    tabs,
                    active: key.active,
                },
            );
            key
        });
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        w.sent_tab_layout = Some(layout);
        if let Some(key) = sent {
            w.sent_tabs = Some(key);
        }
    }

    /// 原生 tab 栏现在该有的位置和侧栏（侧栏是那个窗口的 `sidebar`）。
    fn native_tab_layout(&self, sidebar: SidebarState) -> TabLayout {
        TabLayout {
            placement: self.config.window.tab_position,
            collapsed: sidebar.collapsed,
            sidebar_glass: self.config.window.sidebar_glass,
            width: sidebar.width,
        }
    }

    /// 原生 tab 栏和侧栏的调用（`kelp_tab_*`、`kelp_window_sidebar_changed`）只在 Native 下算数。
    /// Drawn 下 tab 栏和侧栏归 Rust 自己画，误调了什么也不做（不改侧栏、不写状态文件），记 debug。
    fn native_call(&self, win: WindowId, what: &str) -> bool {
        if !self.is_window(win) {
            return false;
        }
        let native = self
            .windows
            .view(win)
            .is_some_and(|w| w.chrome_mode == ChromeMode::Native);
        if !native {
            debug!("{what}: ignored with drawn chrome");
        }
        native
    }

    /// 原生 tab 栏传回来的 tab 现在在第几个。窗口不对、不是 Native、tab 已经关了（快照之后）时是
    /// None，记 debug。
    fn native_tab_index(&self, win: WindowId, tab: TabId, what: &str) -> Option<usize> {
        if !self.native_call(win, what) {
            return None;
        }
        let i = self.windows.get(win)?.tabs.iter().position(|t| t == tab);
        if i.is_none() {
            debug!("{what}: tab {} is gone", tab.get());
        }
        i
    }

    /// 原生 tab 栏上点了一个 tab（`kelp_tab_select`）。
    pub fn tab_select(&mut self, win: WindowId, tab: TabId) {
        let Some(i) = self.native_tab_index(win, tab, "select") else {
            return;
        };
        self.switch_tab(win, |tabs| {
            tabs.select_index(i);
        });
    }

    /// 原生 tab 栏上点了 ×（`kelp_tab_close`）：和 ⌘W 一样，有任务在跑时先问。
    pub fn tab_close(&mut self, win: WindowId, tab: TabId) {
        if self.native_tab_index(win, tab, "close").is_some() {
            self.close_tab_asking(tab);
        }
    }

    /// 原生 tab 栏上的 +（`kelp_tab_new`），同菜单的 New Tab。
    pub fn tab_new(&mut self, win: WindowId) {
        if self.native_call(win, "new tab") {
            self.open_tab(win);
        }
    }

    /// 原生 tab 栏上拖动排序松手（`kelp_tab_move`）：挪完 `tab` 在第 `to` 个，超出范围时夹到最后。
    pub fn tab_move(&mut self, win: WindowId, tab: TabId, to: usize) {
        let Some(from) = self.native_tab_index(win, tab, "move") else {
            return;
        };
        let Some(w) = self.windows.get_mut(win) else {
            return;
        };
        let to = to.min(w.tabs.len() - 1);
        if w.tabs.move_tab(from, to) {
            self.redraw(win);
        }
    }

    /// tab 拖到原生 tab 栏或侧栏上松手（`kelp_tab_move_to_window`）：挪到 `win` 的第 `index`
    /// 格，见 [`Session::move_tab`]。tab 可以在别的窗口里；同一个窗口里就是排序，活动 tab 不变。
    /// `win` 正在关、不是 Native 或者 tab 不认识时什么也不做，记 debug。
    pub fn tab_move_to_window(&mut self, win: WindowId, tab: TabId, index: usize) {
        if self.closing(win) {
            debug!("{tab:?} dropped on {win:?}, which is closing; not moved");
            return;
        }
        if self.native_call(win, "move a tab") {
            self.move_tab(tab, win, index);
        }
    }

    /// pane 拖到原生 tab 栏或侧栏上松手（`kelp_pane_move_to_tab`）：拆成 `win` 里的新 tab，
    /// 见 [`Session::move_pane_to_tab`]。pane 可以在别的窗口里。
    pub fn pane_move_to_tab(&mut self, win: WindowId, pane: PaneId, index: usize) {
        if self.closing(win) {
            debug!("{pane:?} dropped on {win:?}, which is closing; not moved");
            return;
        }
        if self.native_call(win, "move a pane") {
            self.move_pane_to_tab(win, pane, index);
        }
    }

    /// 原生 tab 栏上就地改名提交（`kelp_tab_rename`）。`prefill` 是开始编辑时预填的标题：原样提交、
    /// 原来又没起过名字时不算起名字；`title` 是空的或只有空白时清掉起的名字。
    pub fn tab_renamed(&mut self, win: WindowId, tab: TabId, title: &str, prefill: &str) {
        if self.native_tab_index(win, tab, "rename").is_some() {
            self.renamed(tab, title, prefill);
        }
    }

    /// 原生 tab 栏上右键一个 tab（`kelp_tab_context_menu`）：在前端记下的位置弹 tab 菜单。
    pub fn tab_context_menu_native(&mut self, win: WindowId, tab: TabId) {
        if self.native_tab_index(win, tab, "context menu").is_some() {
            self.open_tab_menu(win, tab, None);
        }
    }

    /// 原生 tab 栏的空白处右键（`kelp_tab_bar_context_menu`）。
    pub fn tab_bar_context_menu_native(&mut self, win: WindowId) {
        if self.native_call(win, "tab bar context menu") {
            self.open_bar_menu(win, None);
        }
    }

    /// 用户在原生侧栏上改了宽度或折叠状态（`kelp_window_sidebar_changed`）：夹到范围里，存进状态
    /// 文件。前端已经是这个样子，不用再发 `TabLayoutChanged`；夹过范围的话下次同步时发回去。
    pub fn sidebar_changed(&mut self, win: WindowId, width: f32, collapsed: bool) {
        if !self.native_call(win, "sidebar changed") {
            return;
        }
        let next = SidebarState::new(width, collapsed);
        let Some(current) = self.windows.get(win).map(|w| w.sidebar) else {
            return;
        };
        let reported = TabLayout {
            width,
            collapsed,
            ..self.native_tab_layout(current)
        };
        if let Some(w) = self.windows.view_mut(win) {
            w.sent_tab_layout = Some(reported);
        }
        if next != current {
            self.set_sidebar(win, next);
            self.save_sidebar(next);
        }
    }

    /// tab 上除了标题以外显示的东西，分屏时汇总 tab 里所有的 pane：状态取最要紧的
    /// （[`TabStatus::summary`]），所有 pane 都退出了才算退出。bypass 只看显示出来的那个状态
    /// 所属的 pane：别的 pane 在绕过权限确认，不能让 "Waiting for permission" 后面跟一行
    /// "Permissions bypassed"。
    fn tab_shown(&self, tab: TabId, now: Instant) -> TabShown {
        let panes: Vec<_> = self
            .panes
            .of_tab(tab)
            .map(|p| {
                (
                    p.tab_status(now),
                    p.bypass() && p.exited.is_none(),
                    p.exited.is_some(),
                )
            })
            .collect();
        let status = TabStatus::summary(panes.iter().map(|p| p.0));
        TabShown {
            status,
            exited: !panes.is_empty() && panes.iter().all(|p| p.2),
            bypass: status.is_some() && panes.iter().any(|p| p.0 == status && p.1),
        }
    }

    /// tab 栏要显示的内容。标题用焦点 pane 里缓存的 OSC 0/2 标题（已经去掉了 agent 的状态字形）。
    fn tab_bar_model(&self, ws: &WindowState) -> TabBarModel {
        let now = Instant::now();
        let tabs = ws
            .tabs
            .iter()
            .map(|id| {
                let title = self.panes.focused(id).map_or_else(
                    || crate::pane::DEFAULT_TITLE.to_owned(),
                    |p| p.title.clone(),
                );
                let shown = self.tab_shown(id, now);
                TabItem {
                    title,
                    status: shown.status,
                    exited: shown.exited,
                    bypass: shown.bypass,
                }
            })
            .collect();
        TabBarModel {
            tabs,
            active: ws.tabs.active_index(),
            hovered: ws.view.as_ref().and_then(|w| w.tab_hover),
            dragging: ws.dragged_tab(),
            drop_slot: ws.tab_drop_slot(),
            resizing_sidebar: ws.sidebar_drag.is_some(),
            renaming: ws
                .renaming_tab()
                .and_then(|tab| ws.tabs.iter().position(|t| t == tab)),
            collapsing_sidebar: ws.sidebar_collapsing.is_some(),
        }
    }

    /// 鼠标移动：在 tab 栏上就更新 tab 的悬停状态；在网格上就查格子下面的超链接。
    fn hover(&mut self, win: WindowId, pos: (f64, f64)) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        ws.pointer = Some(pos);
        // 拖分屏的分隔线时只管拖，和侧栏分隔条一样。
        if let Some(drag) = ws.split_drag {
            self.drag_divider(win, drag, pos);
            return;
        }
        // 拖分隔条时只管拖：侧栏边缘跟着指针走，指针在哪里都不算悬停。
        if let (Some(drag), Some(w)) = (ws.sidebar_drag, &ws.view) {
            let (x, _) = Self::logical(w, pos);
            let input = &w.chrome_input;
            let next = drag.moved(input.width, x, chrome::sidebar_limit(input));
            let collapsing = drag.overshoot(input.width, x);
            self.set_sidebar(win, next);
            if let Some(ws) = self.windows.get_mut(win)
                && collapsing != ws.sidebar_collapsing
            {
                ws.sidebar_collapsing = collapsing;
                self.redraw(win);
            }
            return;
        }
        // 拖 tab 时只管拖：不更新悬停、不查链接。
        if let (Some((drag, _)), Some(w)) = (&mut ws.tab_drag, &mut ws.view) {
            let (x, y) = Self::logical(w, pos);
            if drag.moved(x, y) {
                w.tab_hover = None;
                self.redraw(win);
                return;
            }
        }
        let tab_hit = self.tab_bar_hit(win, pos);
        if let Some(w) = self.windows.view_mut(win)
            && w.tab_hover != tab_hit
        {
            w.tab_hover = tab_hit;
            self.redraw(win);
        }
        let in_bar = self.in_chrome(win, pos);
        let link = if in_bar {
            None
        } else {
            self.link_under(win, pos)
        };
        self.set_hover(win, link);
        self.update_handle(win, Some(pos));
        self.update_grip_cursor(win);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 从滚动条热区直接移到 tab 栏、标题条、侧栏：悬停状态只在 grid_move 里更新，这里要
        // 清掉，否则滚动条一直是粗的。
        if in_bar && ws.scrollbar.drag.is_none() && std::mem::take(&mut ws.scrollbar.hover) {
            self.redraw(win);
        }
        // 正在拖选区时，指针跑到 tab 栏上也要跟着（往上自动滚动）。
        if !in_bar
            || self
                .windows
                .get(win)
                .is_some_and(|w| w.mouse.selecting() || w.scrollbar.drag.is_some())
        {
            self.grid_move(win, pos);
        }
    }

    /// 画过 Nerd Font 图标、却没有一个字体能显示它时，提示一次。渲染器在画的时候才知道，
    /// 没有回调，所以每轮事件之后查一下（只读一个标记）。
    fn note_missing_nerd_font(&mut self) {
        if self.nerd_font_noted || !self.windows.views().any(|w| w.renderer.nerd_font_missing()) {
            return;
        }
        self.nerd_font_noted = true;
        warn!("config: {NERD_FONT_MISSING}");
        self.notice(
            NoticeKind::NerdFontMissing,
            SETTINGS_NOT_APPLIED,
            NERD_FONT_MISSING,
        );
    }

    /// 按现在的指针位置、tab 布局和各 tab 的状态设置原生 tooltip。每轮事件之后都调
    /// （见 `about_to_wait`），所以 tab 关闭、切换、布局变化、agent 退出之后不会残留。
    fn update_tooltip(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let Some(w) = ws.view.as_ref() else {
            return;
        };
        let scale = w.scale;
        let pointer = ws
            .pointer
            .map(|(x, y)| ((x / scale) as f32, (y / scale) as f32));
        // 指针不在 tab 栏上（大多数时候）：不用算布局。动画期间这里每帧都会跑。侧栏折叠后
        // 开关在网格上方那一条里，也要算。
        let in_bar = pointer.is_some_and(|(x, y)| w.chrome.in_chrome(x, y));
        if !in_bar && w.tooltip.is_none() {
            return;
        }
        let layout = ws.tab_layout(w);
        // 和 tab 栏画的同一份汇总（`tab_shown`），图标画出来是什么，tooltip 就说什么。
        let now = Instant::now();
        let tips: Vec<Option<&'static str>> = ws
            .tabs
            .iter()
            .map(|id| {
                let shown = self.tab_shown(id, now);
                TabItem {
                    title: String::new(),
                    status: shown.status,
                    exited: shown.exited,
                    bypass: shown.bypass,
                }
                .tooltip()
            })
            .collect();
        let want = tabbar::tooltip_at(&layout, &tips, pointer);
        if want == w.tooltip {
            return;
        }
        self.effects
            .push_window(w.id, WindowEffect::SetTooltip(want));
        if let Some(w) = self.windows.view_mut(win) {
            w.tooltip = want;
        }
    }

    /// 物理像素坐标换成逻辑 pt。
    fn logical(w: &View, pos: (f64, f64)) -> (f32, f32) {
        ((pos.0 / w.scale) as f32, (pos.1 / w.scale) as f32)
    }

    /// 物理像素坐标是否落在网格以外、归外壳的区域（tab 栏、侧栏、竖排时的标题条）。
    fn in_chrome(&self, win: WindowId, pos: (f64, f64)) -> bool {
        self.windows.view(win).is_some_and(|w| {
            let (x, y) = Self::logical(w, pos);
            w.chrome.in_chrome(x, y)
        })
    }

    /// 物理像素坐标落在 tab 栏的哪里。
    fn tab_bar_hit(&self, win: WindowId, pos: (f64, f64)) -> Option<Hit> {
        let ws = self.windows.get(win)?;
        let w = ws
            .view
            .as_ref()
            .filter(|w| w.chrome_mode == ChromeMode::Drawn)?;
        let layout = ws.tab_layout(w);
        let (x, y) = Self::logical(w, pos);
        tabbar::hit(&layout, x, y)
    }

    /// 窗口尺寸、全屏状态或 scale 变了：重读标题栏几何，重算各区域，tab 栏要重建。
    fn relayout(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if let Some(w) = ws.view.as_mut() {
            w.chrome_input = chrome_input(
                &w.titlebar,
                w.scale,
                &w.renderer,
                &self.config.window,
                ws.sidebar,
            );
            w.chrome = layout_chrome(w.chrome_mode, &w.chrome_input);
            w.resized_at = Instant::now();
            w.tab_bar = None;
            if w.chrome.sidebar.is_none() {
                self.sidebar_went_away(win);
            }
        }
    }

    /// 布局里没有侧栏了（tab 换到了上方）：侧栏的动画不要了，拖到一半的分隔条按取消处理
    /// （不收起，留下拖到的宽度）。不等下一帧画的时候、或者松手时才发现。
    fn sidebar_went_away(&mut self, win: WindowId) {
        if let Some(w) = self.windows.get_mut(win) {
            w.sidebar_anim = None;
        }
        self.end_sidebar_drag(win, false);
    }

    /// 标题栏几何可能在没有 `Resized` 的时候变：进出全屏的动画结束、窗口刚显示出来。
    /// 每轮事件之后重读一次（几次 objc 调用），变了才重排、重算网格。
    fn relayout_if_changed(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        let input = chrome::settled_input(
            &w.chrome_input,
            chrome_input(
                &w.titlebar,
                w.scale,
                &w.renderer,
                &self.config.window,
                ws.sidebar,
            ),
            w.resized_at.elapsed(),
        );
        w.chrome_input = input;
        // 字号和 tab 位置都会改最小尺寸，所以每次都算，变了才设。
        let min_size = min_window_size(w);
        if min_size != w.min_size {
            w.min_size = min_size;
            self.effects
                .push_window(w.id, WindowEffect::SetMinSize(min_size.0, min_size.1));
        }
        let chrome = layout_chrome(w.chrome_mode, &input);
        if chrome == w.chrome {
            return;
        }
        let gone = chrome.sidebar.is_none();
        w.chrome = chrome;
        w.tab_bar = None;
        self.grid_changed(win);
        if gone {
            self.sidebar_went_away(win);
        }
    }

    /// 指针在 `pos`（物理像素）时要显示的抓手：哪个 pane 的，指针在不在命中区里。只在原生 tab
    /// 栏、看得到两个以上 pane（放大时只看得到一个）、没有在拖东西时有（`pane_handle`）。
    fn handle_under(&self, win: WindowId, pos: (f64, f64)) -> Option<(PaneId, bool)> {
        let ws = self.windows.get(win)?;
        let w = ws.view.as_ref()?;
        if w.chrome_mode != ChromeMode::Native
            || !ws.mouse.idle()
            || ws.split_drag.is_some()
            || ws.scrollbar.drag.is_some()
        {
            return None;
        }
        let (x, y) = Self::logical(w, pos);
        if w.chrome.in_chrome(x, y) {
            return None;
        }
        let layout = self.active_layout(win);
        if layout.panes.len() < 2 {
            return None;
        }
        layout
            .panes
            .iter()
            .find(|&&(_, rect)| crate::pane_handle::shows(rect, x, y))
            .map(|&(id, rect)| (id, crate::pane_handle::hit(rect, x, y)))
    }

    /// 指针移动、离开后更新抓手，变了就重画。`pos` 为 None：指针离开了 view。
    fn update_handle(&mut self, win: WindowId, pos: Option<(f64, f64)>) {
        let want = pos.and_then(|pos| self.handle_under(win, pos));
        if let Some(ws) = self.windows.get_mut(win)
            && ws.handle != want
        {
            ws.handle = want;
            self.redraw(win);
        }
    }

    /// 每帧画之前按指针现在的位置重算抓手和指针形状：布局变了（放大、关 pane、分屏、调分隔线、
    /// 切 tab、窗口变大小）而指针没动时，不画过期的抓手，分隔线的箭头也跟着出现或消失。前端会
    /// 丢掉位置没变的移动（kelp-ffi `move_pointer`），等不到指针再动。这一帧本来就要画，不另要
    /// 帧；形状没变时 `update_grip_cursor` 不发效果。
    fn refresh_handle(&mut self, win: WindowId) {
        let pos = self.windows.get(win).and_then(|w| w.pointer);
        let want = pos.and_then(|pos| self.handle_under(win, pos));
        if let Some(ws) = self.windows.get_mut(win) {
            ws.handle = want;
        }
        // 只在抓手变了时才重算会漏掉分隔线：抓手一直是 None，分隔线却移到了指针下面。
        self.update_grip_cursor(win);
    }

    /// 在抓手上按下左键：发 BEGIN_PANE_DRAG，前端当场开始拖动，松手时调 kelp_pane_move_to_tab。
    /// 和 `titlebar_press` 一样不记要等松开才清的状态（拖动开始后这次按下的 mouseUp 会被拖动
    /// 会话吃掉）；不开始选区、不报给程序、不切焦点，打断连击计数。Ctrl+点击是右键，不算。
    /// 按指针现在的位置重新算，不信缓存的 `handle`：指针没动时布局也可能变了（放大、关掉旁边的
    /// pane、用键盘调分隔线）。
    fn handle_press(&mut self, win: WindowId) -> bool {
        if self.mods.contains(kelp_core::Modifiers::CTRL) {
            return false;
        }
        let pos = self.windows.get(win).and_then(|w| w.pointer);
        let Some((pane, true)) = pos.and_then(|pos| self.handle_under(win, pos)) else {
            return false;
        };
        let Some(rect) = self.active_layout(win).rect_of(pane) else {
            return false;
        };
        let title = self
            .panes
            .get(pane)
            .map(|p| crate::tabbar::display_title(&p.title))
            .unwrap_or_default();
        let Some(ws) = self.windows.get_mut(win) else {
            return false;
        };
        ws.tab_presses.interrupt();
        ws.divider_presses.interrupt();
        ws.clicks = Default::default();
        self.effects
            .push_window(win, WindowEffect::BeginPaneDrag { pane, rect, title });
        true
    }

    /// 在 tab 栏的拖动区（不在 tab、×、+ 上）按下左键：单击拖动窗口，双击按系统设置缩放或
    /// 最小化（kelp-shell.md §2.4）。winit 在 mouseDown 里同步分发事件，这时 AppKit 的
    /// 当前事件就是这次按下。Ctrl+点击在 macOS 上等于右键，由平台层判断后不拖。
    ///
    /// 开始拖动后，这次按下的 mouseUp 可能被系统吃掉，所以这里不记任何要等松开才清的状态
    /// （`pressed_close` 之类），以后加按下时的状态也要遵守这一条。
    fn titlebar_press(&mut self, win: WindowId, pos: (f64, f64)) {
        let Some(w) = self.windows.view(win) else {
            return;
        };
        let (x, y) = Self::logical(w, pos);
        if w.chrome.in_drag(x, y) {
            self.effects.push_window(w.id, WindowEffect::TitlebarPress);
        }
    }

    /// 滚轮和触控板：换成行数交给活动 pane（发给程序、方向键或滚视口，见 `Pane::wheel`）。
    /// 惯性滚动（Momentum）照常处理；视口到顶或到底以后 `Pane::wheel` 不再要求重画。
    ///
    /// 分屏时给指针下的 pane，不一定是焦点 pane（和 macOS 的滚动视图一样）。指针还没动过
    /// （刚启动、刚切回窗口）或者在分隔线上时给焦点 pane，当作在它中间，不丢掉这一下。
    fn wheel(&mut self, win: WindowId, delta: crate::mouse::ScrollDelta) {
        let pointer = self.windows.get(win).and_then(|w| w.pointer);
        if let Some(pos) = pointer
            && self.in_chrome(win, pos)
        {
            self.tab_wheel(win, pos, delta);
            return;
        }
        let (g, pos) = match pointer.and_then(|pos| Some((self.pane_geom_at(win, pos)?, pos))) {
            Some(under) => under,
            None => {
                let Some(g) = self
                    .active_pane_id(win)
                    .and_then(|id| self.pane_geom(win, id))
                else {
                    return;
                };
                (g, grid_center_px(g.origin, g.cell, g.grid))
            }
        };
        let shift = self.mods.contains(kelp_core::Modifiers::SHIFT);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let lines = crate::mouse::wheel_lines(
            crate::mouse::vertical(delta, shift),
            f64::from(g.cell.1),
            &mut ws.pixel_scroll,
        );
        let (point, pixel) = cell_clamped(pos, g.origin, g.cell, g.grid);
        let mods = self.mods;
        if self
            .panes
            .get(g.id)
            .is_some_and(|pane| pane.wheel(lines, point, pixel, mods))
        {
            self.redraw(win);
            // 拖选时指针在别的 pane 上，滚的是那个 pane，选区所在的活动 pane 没动。
            if self.active_pane_id(win) == Some(g.id) {
                self.follow_scroll(win);
            }
        }
    }

    /// 活动 tab、tab 数或窗口布局变了：平移到露出活动 tab，记下来，之后滚轮从这里接着滚。
    /// 窗口变大时平移量也跟着夹到新的上限。
    fn sync_tab_scroll(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let (count, active) = (ws.tabs.len(), ws.tabs.active_index());
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        if w.chrome_mode == ChromeMode::Native {
            return;
        }
        if !revealed(w, count, active) {
            w.tab_scroll = tab_scroll(w, count, active);
            w.tab_revealed = Some((active, count, w.chrome.clone()));
        }
    }

    /// 滚轮在 tab 栏（或侧栏）上：滚 tab 列表。竖直和水平的滚动都算，取大的那个（触控板
    /// 横着划也能翻竖排的列表）。
    /// 标题条上的滚动不处理。
    fn tab_wheel(&mut self, win: WindowId, pos: (f64, f64), delta: crate::mouse::ScrollDelta) {
        self.sync_tab_scroll(win);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let (count, active) = (ws.tabs.len(), ws.tabs.active_index());
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        let (x, y) = Self::logical(w, pos);
        if !chrome::contains(w.chrome.tab_strip, x, y) {
            return;
        }
        let (dx, dy) = match delta {
            crate::mouse::ScrollDelta::Lines { x, y } => {
                (x * tabbar::ROW_HEIGHT, y * tabbar::ROW_HEIGHT)
            }
            crate::mouse::ScrollDelta::Pixels { x, y } => {
                ((x / w.scale) as f32, (y / w.scale) as f32)
            }
        };
        // winit 的正数是内容往下（往右）走，也就是往前翻。
        let amount = if dx.abs() > dy.abs() { dx } else { dy };
        let scroll = tabbar::scrolled(&w.chrome, count, tab_scroll(w, count, active), -amount);
        if scroll == w.tab_scroll {
            return;
        }
        w.tab_scroll = scroll;
        // 指针下面换了一个 tab。
        w.tab_hover = None;
        self.hover(win, pos);
        self.redraw(win);
    }

    /// 指针所在格子上现在的超链接，和它在哪个 pane 里（分屏时不一定是焦点 pane）。每次都重新
    /// 问内核，不用缓存：内容可能已经滚动了。
    fn link_under(&self, win: WindowId, pos: (f64, f64)) -> Option<(PaneId, kelp_core::Hyperlink)> {
        let g = self.pane_geom_at(win, pos)?;
        let point = cell_at(pos, g.origin, g.cell, g.grid)?;
        Some((g.id, self.panes.get(g.id)?.link_at(point)?))
    }

    /// 悬停的链接记在它所在的 pane 上，别的 pane 的清掉（指针从一个 pane 挪到另一个，或者到了
    /// 别的窗口）。
    fn set_hover(&mut self, win: WindowId, link: Option<(PaneId, kelp_core::Hyperlink)>) {
        let mut changed = false;
        for (id, pane) in self.panes.iter_mut() {
            let want = link.as_ref().filter(|(at, _)| *at == id).map(|(_, l)| l);
            if pane.hovered_link.as_ref().map(|l| l.id) == want.map(|l| l.id) {
                continue;
            }
            pane.view.set_hovered_link(want.map(|l| l.id));
            pane.hovered_link = want.cloned();
            changed = true;
        }
        if !changed {
            return;
        }
        let shape = if link.is_some() {
            CursorShape::Pointer
        } else {
            CursorShape::Default
        };
        // 在分隔条、分隔线上时拖动的箭头优先（`update_grip_cursor`）。
        if let Some(ws) = self.windows.get(win)
            && ws.view.is_some()
            && ws.grip_cursor.is_none()
        {
            self.effects
                .push_window(win, WindowEffect::SetCursor(shape));
        }
        self.redraw(win);
    }

    /// tab 栏上：选中、关闭或新建 tab。网格上：Cmd+点击（其他平台 Ctrl+点击）打开悬停的链接，
    /// 不带修饰键的点击留给以后的选区和鼠标上报。
    fn click(&mut self, win: WindowId, click_count: Option<u8>) {
        let double_click = self.double_click;
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 上一次只切焦点的按下要是没等到松开（mouseUp 被系统吃掉），标记不能留到这一下。
        ws.focus_click = false;
        let Some(pos) = ws.pointer else { return };
        let in_chrome = self.in_chrome(win, pos);
        let hit = if in_chrome {
            self.tab_bar_hit(win, pos)
        } else {
            None
        };
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 点在 tab 以外（终端、tab 栏空白、×、+）就不算连击：A、终端、A 不是双击 A。
        if !matches!(hit, Some(Hit::Tab(_))) {
            ws.tab_presses.interrupt();
        }
        if in_chrome {
            ws.divider_presses.interrupt();
            // macOS 的惯例：Ctrl+点击等于右键。
            if self.mods.contains(kelp_core::Modifiers::CTRL) && self.chrome_context_menu(win, pos)
            {
                if let Some(ws) = self.windows.get_mut(win) {
                    ws.tab_presses.interrupt();
                }
                return;
            }
            match hit {
                Some(Hit::Tab(i)) => {
                    let Some(ws) = self.windows.get_mut(win) else {
                        return;
                    };
                    let id = ws.tabs.get(i);
                    let double =
                        id.is_some_and(|id| ws.tab_presses.press(id, Instant::now(), double_click));
                    self.switch_tab(win, |tabs| {
                        tabs.select_index(i);
                    });
                    if double {
                        if let Some(id) = id {
                            self.begin_rename(id);
                        }
                        return;
                    }
                    // 按下就切换；同时记下来，移动过了阈值就是拖动排序。
                    if let Some(ws) = self.windows.get_mut(win)
                        && let Some(w) = ws.view.as_ref()
                        && let Some(id) = ws.tabs.get(i)
                    {
                        let layout = ws.tab_layout(w);
                        let (x, y) = Self::logical(w, pos);
                        ws.tab_drag = Some((TabDrag::press(&layout, i, x, y), id));
                    }
                }
                // 关闭在松开时才执行（见 `release_click`），按下只记下是哪个 ×。
                Some(Hit::Close(i)) => {
                    if let Some(ws) = self.windows.get_mut(win) {
                        ws.pressed_close = ws.tabs.get(i);
                    }
                }
                Some(Hit::Plus) => self.open_tab(win),
                Some(Hit::SidebarToggle) => {
                    self.toggle_sidebar(win);
                    if let Some(ws) = self.windows.get_mut(win) {
                        ws.sidebar_toggled_at = Some(Instant::now());
                    }
                }
                Some(Hit::Grip) => {
                    let Some(ws) = self.windows.get_mut(win) else {
                        return;
                    };
                    // 侧栏还在滑（展开快结束时就按住了分隔条）：停在终点，拖动从那里开始。
                    ws.sidebar_anim = None;
                    if let Some(w) = ws.view.as_ref() {
                        let (x, _) = Self::logical(w, pos);
                        ws.sidebar_drag =
                            SidebarDrag::press(ws.sidebar, &w.chrome, w.chrome_input.width, x);
                        self.redraw(win);
                    }
                }
                // 刚点过侧栏开关、还在双击间隔里：是双击的第二下，开关已经挪走了，什么也不做。
                // 前端给了连击次数而且是单击（比如点完开关马上拖窗口），照常交给标题栏。没给
                // （None，别的平台）只能按间隔判断。
                None if self
                    .windows
                    .get_mut(win)
                    .and_then(|w| w.sidebar_toggled_at.take())
                    .is_some_and(|at| at.elapsed() < double_click)
                    && click_count.is_none_or(|n| n >= 2) => {}
                None => self.titlebar_press(win, pos),
            }
            return;
        }
        // 抓手的命中区伸进分隔线里，先看抓手。
        if self.handle_press(win) {
            return;
        }
        if self.split_press(win, kelp_core::MouseButton::Left, click_count) {
            return;
        }
        let wanted = self.mods.contains(if cfg!(target_os = "macos") {
            kelp_core::Modifiers::SUPER
        } else {
            kelp_core::Modifiers::CTRL
        });
        if !wanted {
            self.grid_press(win, kelp_core::MouseButton::Left, click_count);
            return;
        }
        // 按点击这一刻指针下的内容来，不用悬停时缓存的链接：之后内容可能滚动过了。
        let link = self.link_under(win, pos);
        self.set_hover(win, link.clone());
        if let Some((_, link)) = link {
            self.open_link(win, &link.uri);
        }
    }

    /// 网格上按下，先看分屏：按在分隔线上，左键开始拖（双击等分这一处），别的键什么也不做；
    /// 按在别的 pane 上先把焦点切过去，左键这一下到此为止（和 Ghostty 一样，不交给程序、不
    /// 开始选区，松开也吞掉），右键、中键照常交给它。返回 true 表示这次按下到此为止。
    fn split_press(
        &mut self,
        win: WindowId,
        button: kelp_core::MouseButton,
        click_count: Option<u8>,
    ) -> bool {
        let Some(pos) = self.windows.get(win).and_then(|w| w.pointer) else {
            return false;
        };
        let left = button == kelp_core::MouseButton::Left;
        if let Some(divider) = self.divider_under(win, pos) {
            let Some(tab) = self.active_tab(win).filter(|_| left) else {
                return true;
            };
            let double_click = self.double_click;
            let Some(ws) = self.windows.get_mut(win) else {
                return true;
            };
            // 前端给的连击次数跨目标累加（点了 pane 再点线也是 2），所以总要自己确认是同一条线。
            let same_divider = ws
                .divider_presses
                .press(divider.id, Instant::now(), double_click);
            let double =
                same_divider && click_count.is_none_or(|n| crate::mouse::wrap_click_count(n) == 2);
            if double {
                self.with_active_tree(win, |tree, p| tree.equalize_at(divider.id, p));
            } else {
                ws.split_drag = Some(SplitDrag {
                    tab,
                    divider: divider.id,
                    axis: divider.axis,
                });
                self.update_grip_cursor(win);
            }
            return true;
        }
        if let Some(ws) = self.windows.get_mut(win) {
            ws.divider_presses.interrupt();
        }
        let Some(id) = self.pane_under(win, pos) else {
            return false;
        };
        if Some(id) == self.active_pane_id(win) {
            return false;
        }
        self.with_active_tree(win, |tree, _| {
            tree.focus(id);
        });
        if let Some(ws) = self.windows.get_mut(win) {
            ws.focus_click = left;
        }
        left
    }

    /// 拖着分隔线移动：分隔线跟着指针走（受最小尺寸限制）。pane 的 resize 合并到这一轮事件
    /// 结束时（`tick` 里的 `apply_pending_grid`），和侧栏拖宽度一样。
    fn drag_divider(&mut self, win: WindowId, drag: SplitDrag, pos: (f64, f64)) {
        let Some(w) = self.windows.view(win) else {
            return;
        };
        let (x, y) = Self::logical(w, pos);
        let at = match drag.axis {
            Axis::LeftRight => x,
            Axis::TopBottom => y,
        };
        let params = layout_params(w);
        let Some(tree) = self.panes.tree_mut(drag.tab) else {
            return;
        };
        if tree.drag(drag.divider, at, &params) {
            // 拖动过的这一下不算双击的第一下：拖完马上再点一下不该等分。
            if let Some(ws) = self.windows.get_mut(win) {
                ws.divider_presses.interrupt();
            }
            self.panes_relaid(win);
        }
    }

    /// 松开分隔线（或者手势被打断）。
    fn end_split_drag(&mut self, win: WindowId) {
        if self
            .windows
            .get_mut(win)
            .is_some_and(|w| w.split_drag.take().is_some())
        {
            self.update_grip_cursor(win);
        }
    }

    /// `win` 的活动 tab 现在的布局（逻辑 pt）。鼠标事件按树当场算，不用上一帧画的那份：树改了、
    /// 还没画帧时也对。
    fn active_layout(&self, win: WindowId) -> Layout {
        let mut layout = Layout::default();
        if let Some(w) = self.windows.view(win)
            && let Some(tree) = self.active_tab(win).and_then(|tab| self.panes.tree(tab))
        {
            tree.layout(&layout_params(w), &mut layout);
        }
        layout
    }

    /// 物理像素坐标下活动 tab 的哪个 pane。落在分隔线上、网格外时是 None。
    fn pane_under(&self, win: WindowId, pos: (f64, f64)) -> Option<PaneId> {
        self.pane_geom_at(win, pos).map(|g| g.id)
    }

    fn pane_geom_at(&self, win: WindowId, pos: (f64, f64)) -> Option<PaneGeom> {
        let w = self.windows.view(win)?;
        let (x, y) = Self::logical(w, pos);
        let layout = self.active_layout(win);
        let id = layout.pane_at(x, y)?;
        Some(PaneGeom::new(w, id, layout.rect_of(id)?))
    }

    /// 活动 tab 里 `id` 的几何；不在活动 tab 里（或者放大时被藏起来）时是 None。
    fn pane_geom(&self, win: WindowId, id: PaneId) -> Option<PaneGeom> {
        let w = self.windows.view(win)?;
        Some(PaneGeom::new(w, id, self.active_layout(win).rect_of(id)?))
    }

    /// 物理像素坐标下可以拖的分隔线（比画出来的线宽，见 `pane_tree::DIVIDER_HIT`）。
    fn divider_under(&self, win: WindowId, pos: (f64, f64)) -> Option<Divider> {
        let w = self.windows.view(win)?;
        let (x, y) = Self::logical(w, pos);
        if w.chrome.in_chrome(x, y) {
            return None;
        }
        self.active_layout(win).divider_at(x, y).copied()
    }

    /// 指针所在的格子（贴到网格里）、相对网格原点的物理像素、指针相对网格顶边的像素和网格高度。
    ///
    /// 按焦点 pane 算：网格上的手势都在焦点 pane 里（按在别的 pane 上先切焦点，见
    /// `split_press`），拖到它外面时贴到它的边上，所以选区不会跨 pane，自动滚动也按它的上下边。
    fn grid_point(
        &self,
        win: WindowId,
        pos: (f64, f64),
    ) -> Option<(ViewPoint, (u32, u32), f64, f64)> {
        let g = self.pane_geom(win, self.active_pane_id(win)?)?;
        let (point, pixel) = cell_clamped(pos, g.origin, g.cell, g.grid);
        let y = pos.1 - f64::from(g.origin.1);
        let height = f64::from(g.grid.rows) * f64::from(g.cell.1);
        Some((point, pixel, y, height))
    }

    /// 网格上按下鼠标键：交给 `mouse::Pointer` 决定是上报给程序还是选区。
    fn grid_press(
        &mut self,
        win: WindowId,
        button: kelp_core::MouseButton,
        click_count: Option<u8>,
    ) {
        let Some(pos) = self.windows.get(win).and_then(|w| w.pointer) else {
            return;
        };
        if self.in_chrome(win, pos) {
            if button == kelp_core::MouseButton::Right {
                self.chrome_context_menu(win, pos);
            }
            return;
        }
        // 左键在 `click` 里已经看过分隔线和别的 pane。
        if button != kelp_core::MouseButton::Left && self.split_press(win, button, click_count) {
            return;
        }
        if button == kelp_core::MouseButton::Left && self.scrollbar_press(win, pos) {
            return;
        }
        let Some((point, pixel, _, _)) = self.grid_point(win, pos) else {
            return;
        };
        let Some(pane) = self.active_pane(win) else {
            return;
        };
        // 有没有选区现问内核，不看上一帧的快照：单击的 Arm 清掉了旧选区、下一帧还没画出来时，
        // 快照里还留着它，这时 Shift+点击会发 Update，让还没生效的起点生效。
        let (modes, has_selection) = {
            let core = pane.core().lock();
            (core.modes(), core.has_selection())
        };
        let mods = self.mods;
        // 右键（Ctrl+左键）不进 Pointer：不清选区，菜单里的 Copy 才有东西可复制。
        if crate::mouse::context_click(button, &modes, mods) == Some(crate::mouse::RightClick::Menu)
            && self.grid_context_menu(win, pos, has_selection)
        {
            return;
        }
        let double_click = self.double_click;
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 左键都算进连击，和 NSEvent.clickCount 一样，不管这一下是发给程序还是选区。前端给了
        // 次数（macOS 上的 NSEvent.clickCount）就用它，折成 1、2、3 循环；没给就按格子自己数。
        let clicks = match (button, click_count) {
            (kelp_core::MouseButton::Left, Some(n)) => crate::mouse::wrap_click_count(n),
            (kelp_core::MouseButton::Left, None) => {
                ws.clicks.press(point, Instant::now(), double_click)
            }
            _ => 1,
        };
        let outs = ws
            .mouse
            .press(button, point, mods, &modes, has_selection, clicks);
        self.apply_mouse(win, &outs, point, pixel);
    }

    /// 网格上松开鼠标键。打开了 `[selection] copy_on_select` 时，松开的是拖选区（包括双击、三击、
    /// Shift 点击扩展，程序开着鼠标上报时按住 Shift 拖的）就复制，走 ⌘C 那条路；没有选区时什么
    /// 也不做。拖的途中不复制。
    fn grid_release(&mut self, win: WindowId, button: kelp_core::MouseButton) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if button == kelp_core::MouseButton::Left && std::mem::take(&mut ws.focus_click) {
            return;
        }
        if ws.scrollbar.drag.take().is_some() {
            self.redraw(win);
            return;
        }
        let selected = button == kelp_core::MouseButton::Left && ws.mouse.selecting();
        let outs = ws.mouse.release(button);
        ws.autoscroll_at = None;
        let pointer = ws.pointer;
        // 先 CursorLeft 再松开时没有指针位置：报在最后按下或移动到的格子上。
        let at = match pointer.and_then(|pos| self.grid_point(win, pos)) {
            Some((point, pixel, _, _)) => Some((point, pixel)),
            None => self
                .active_pane_id(win)
                .and_then(|id| self.last_mouse_cell(win, id)),
        };
        if let Some((point, pixel)) = at {
            self.apply_mouse(win, &outs, point, pixel);
        }
        if selected && self.config.selection.copy_on_select {
            self.copy_selection(win);
        }
    }

    /// 焦点 pane 的矩形（逻辑 pt）、指针的逻辑坐标、视口和行数：滚动条要的输入。滚动条只画在
    /// 焦点 pane 上。
    ///
    /// 右边缘这时不归滚动条时（见 `scrollbar::claims`：程序开着鼠标上报，滚动条又不是因为
    /// 刚滚动过而显示着）返回 None。
    fn scrollbar_input(
        &self,
        win: WindowId,
        pos: (f64, f64),
    ) -> Option<(Rect, (f32, f32), kelp_core::Viewport, u16)> {
        let ws = self.windows.get(win)?;
        let w = ws.view.as_ref()?;
        let pane = self.active_pane(win)?;
        // 用上一帧的模式，不为每次鼠标移动锁一次内核。
        let reporting = pane.modes.mouse != kelp_core::MouseTracking::Off;
        if !crate::scrollbar::claims(reporting, ws.scrollbar.scrolling(Instant::now())) {
            return None;
        }
        let rect = self.pane_geom(win, self.active_pane_id(win)?)?.rect;
        Some((
            rect,
            Self::logical(w, pos),
            pane.snapshot().viewport,
            pane.snapshot().rows_count,
        ))
    }

    /// 在滚动条上按下：按在滑块上开始拖，按在轨道上翻一页。按在滚动条上的不开始选区、
    /// 也不上报给程序（返回 true 表示这次按下归滚动条）。
    fn scrollbar_press(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        let Some((area, (x, y), viewport, rows)) = self.scrollbar_input(win, pos) else {
            return false;
        };
        let Some(hit) = crate::scrollbar::hit(area, viewport, rows, x, y) else {
            return false;
        };
        match crate::scrollbar::page(hit) {
            Some(scroll) => {
                if let Some(pane) = self.active_pane(win) {
                    pane.core().lock().scroll_viewport(scroll);
                }
                if let Some(ws) = self.windows.get_mut(win) {
                    ws.scrollbar.scrolled(Instant::now());
                }
            }
            None => {
                if let crate::scrollbar::Hit::Thumb { grab } = hit
                    && let Some(ws) = self.windows.get_mut(win)
                {
                    ws.scrollbar.drag = Some(grab);
                }
            }
        }
        self.redraw(win);
        true
    }

    /// 指针移动：拖着滑块时滚视口；否则更新"指针在滚动条热区里"（显示、变粗）。返回 true
    /// 表示这次移动归滚动条，不交给选区和上报。
    fn scrollbar_move(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        let Some(ws) = self.windows.get(win) else {
            return false;
        };
        if let Some(grab) = ws.scrollbar.drag {
            let Some(tab) = ws.tabs.active() else {
                return true;
            };
            let Some(w) = ws.view.as_ref() else {
                return true;
            };
            let Some(area) = self
                .panes
                .focused_id(tab)
                .and_then(|id| self.pane_geom(win, id))
            else {
                return true;
            };
            let area = area.rect;
            let (_, y) = Self::logical(w, pos);
            let Some(pane) = self.panes.focused_mut(tab) else {
                return true;
            };
            // 快照只在画的时候刷新；两帧之间可能来好几次移动，按最新的视口算差值。
            let (viewport, rows) = {
                let snap = pane.refresh_snapshot();
                (snap.viewport, snap.rows_count)
            };
            let lines = crate::scrollbar::drag_lines(area, viewport, rows, grab, y);
            if lines != 0 {
                pane.core()
                    .lock()
                    .scroll_viewport(ViewportScroll::Lines(lines));
                self.redraw(win);
            }
            return true;
        }
        // 有手势在进行（拖选区、给程序上报的拖动）时，移动归手势，热区不算悬停。
        let hover = ws.mouse.idle()
            && self
                .scrollbar_input(win, pos)
                .is_some_and(|(area, (x, y), viewport, rows)| {
                    viewport.history > 0 && rows > 0 && crate::scrollbar::in_hot_zone(area, x, y)
                });
        let Some(ws) = self.windows.get_mut(win) else {
            return hover;
        };
        if hover != ws.scrollbar.hover {
            ws.scrollbar.hover = hover;
            self.redraw(win);
        }
        hover
    }

    /// `mouse::Pointer` 记下的最后一个格子，和它左上角相对网格的物理像素。格子夹到 `pane`
    /// 现在的网格里：记下以后网格可能变小了（改字号、拖分隔线），不能报出网格以外的格子。
    fn last_mouse_cell(&self, win: WindowId, pane: PaneId) -> Option<(ViewPoint, (u32, u32))> {
        let ws = self.windows.get(win)?;
        let last = ws.mouse.last_point()?;
        let size = self.panes.get(pane)?.size();
        let point = ViewPoint {
            row: last.row.min(size.rows.saturating_sub(1)),
            col: last.col.min(size.cols.saturating_sub(1)),
        };
        let m = ws.view.as_ref()?.renderer.cell_metrics();
        let pixel = (
            u32::from(point.col) * u32::from(m.cell_w),
            u32::from(point.row) * u32::from(m.cell_h),
        );
        Some((point, pixel))
    }

    /// 手势被打断（切 tab、切 pane、关 tab、失焦）：结束它，停掉自动滚动。正在上报时给 `pane`
    /// 的程序补发还按着的键的 Release（`pane` 是 None 时那个 pane 已经不在了，不用发）。
    fn end_mouse_gesture(&mut self, win: WindowId, pane: Option<PaneId>) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        ws.autoscroll_at = None;
        ws.scrollbar.drag = None;
        ws.focus_click = false;
        self.end_split_drag(win);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let outs = ws.mouse.cancel();
        if outs.is_empty() {
            return;
        }
        let Some((id, (point, pixel))) =
            pane.and_then(|id| Some((id, self.last_mouse_cell(win, id)?)))
        else {
            return;
        };
        let mods = self.mods;
        if let Some(pane) = self.panes.get(id) {
            pane.apply_mouse(&outs, point, pixel, mods);
        }
    }

    /// 指针移动（在网格上，或者正拖着选区出了网格）。
    fn grid_move(&mut self, win: WindowId, pos: (f64, f64)) {
        if self.scrollbar_move(win, pos) {
            return;
        }
        // 没有手势时只给指针下的焦点 pane 报移动：指针在别的 pane、分隔线上时不报，贴到边上
        // 的格子会让焦点 pane 的程序以为指针停在它的边上。
        if self.windows.get(win).is_some_and(|w| w.mouse.idle())
            && self.pane_under(win, pos) != self.active_pane_id(win)
        {
            return;
        }
        let Some((point, pixel, y, height)) = self.grid_point(win, pos) else {
            return;
        };
        let Some(pane) = self.active_pane(win) else {
            return;
        };
        let modes = pane.core().lock().modes();
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let outs = ws.mouse.moved(point, &modes);
        self.apply_mouse(win, &outs, point, pixel);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 拖出网格上下边缘：开始自动滚动（之后由 about_to_wait 按时推进）。
        if ws.mouse.selecting() && ws.autoscroll_at.is_none() {
            let cell_h = ws
                .view
                .as_ref()
                .map_or(0.0, |w| f64::from(w.renderer.cell_metrics().cell_h));
            if crate::mouse::autoscroll_lines(y, height, cell_h) != 0 {
                ws.autoscroll_at = Some(Instant::now());
            }
        }
    }

    /// 拖选区停在网格外：滚一次视口，选区端点跟到边缘那一行，再定下一次。
    fn autoscroll(&mut self, win: WindowId, now: Instant) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        ws.autoscroll_at = None;
        if !ws.mouse.selecting() {
            return;
        }
        let Some(pos) = ws.pointer else { return };
        let Some((_, pixel, y, height)) = self.grid_point(win, pos) else {
            return;
        };
        let Some(g) = self
            .active_pane_id(win)
            .and_then(|id| self.pane_geom(win, id))
        else {
            return;
        };
        let (cell_h, rows) = (f64::from(g.cell.1), g.grid.rows);
        let lines = crate::mouse::autoscroll_lines(y, height, cell_h);
        if lines == 0 {
            return;
        }
        // 视口已经到顶或到底：不滚、不改选区、不重画，也不再定时（指针再动时 grid_move
        // 会重新开始）。
        let Some(pane) = self.active_pane(win) else {
            return;
        };
        if !crate::mouse::viewport_can_move(pane.snapshot().viewport, lines) {
            return;
        }
        pane.core()
            .lock()
            .scroll_viewport(ViewportScroll::Lines(lines));
        if let Some(out) = self
            .windows
            .get_mut(win)
            .and_then(|w| w.mouse.edge_update(rows, lines))
        {
            let point = match out {
                crate::mouse::Out::Select(kelp_core::SelectOp::Update { point }) => point,
                _ => ViewPoint { row: 0, col: 0 },
            };
            self.apply_mouse(win, &[out], point, pixel);
        }
        if let Some(ws) = self.windows.get_mut(win) {
            ws.autoscroll_at = Some(now + crate::mouse::AUTOSCROLL_EVERY);
        }
    }

    /// 活动 pane 的视口滚了（滚轮、翻页，打字、输入法提交、粘贴滚回底部）：正在拖的选区端点
    /// 跟到指针现在所在的格子（见 `Pointer::scrolled`），指针在网格外时贴到边上，和
    /// `grid_move` 一样。只按下还没拖时不动。视口其实没动（已经在底部）时也照发，等于指针在
    /// 原地又动了一下：一般端点本来就在这个格子上，选区不变；PTY 输出把内容往上推过时，端点
    /// 跳到指针底下现在的内容上，和再移动一次指针一样。
    fn follow_scroll(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        if !ws.mouse.selecting() {
            return;
        }
        let Some((point, pixel, _, _)) = ws.pointer.and_then(|pos| self.grid_point(win, pos))
        else {
            return;
        };
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let outs = ws.mouse.scrolled(point);
        self.apply_mouse(win, &outs, point, pixel);
    }

    /// 把鼠标手势的结果交给活动 pane：选区操作给内核，上报事件按当前修饰键编码给程序。
    fn apply_mouse(
        &mut self,
        win: WindowId,
        outs: &[crate::mouse::Out],
        point: ViewPoint,
        pixel: (u32, u32),
    ) {
        if outs.is_empty() {
            return;
        }
        let mods = self.mods;
        if self
            .active_pane(win)
            .is_some_and(|pane| pane.apply_mouse(outs, point, pixel, mods))
        {
            self.redraw(win);
        }
    }

    /// 鼠标松开：按下和松开落在同一个 × 上才关 tab。双击 × 时第二次按下落在的是下一个 tab
    /// 的 ×，松开时对不上，不会连关两个；按下后拖出去再松开也算取消。
    fn release_click(&mut self, win: WindowId) {
        self.end_sidebar_drag(win, true);
        self.end_split_drag(win);
        self.end_tab_drag(win);
        // 记的是 TabId 不是下标：按下和松开之间 tab 列表可能变了（比如别的 tab 退出关掉了），
        // 下标会指到另一个 tab 上。
        let pointer = self.windows.get(win).and_then(|w| w.pointer);
        let released = match pointer.and_then(|pos| self.tab_bar_hit(win, pos)) {
            Some(Hit::Close(i)) => self.windows.get(win).and_then(|w| w.tabs.get(i)),
            _ => None,
        };
        let pressed = self
            .windows
            .get_mut(win)
            .and_then(|w| w.pressed_close.take());
        if let Some(id) = close_on_release(pressed, released) {
            self.close_tab_asking(id);
        }
    }

    /// 松开鼠标，结束 tab 上的按下：拖过阈值、落在 tab 栏里别的位置就挪过去；拖到外面或者
    /// 放回原位什么也不做。
    fn end_tab_drag(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let drag = ws.current_tab_drag();
        if ws.tab_drag.take().is_none() {
            return;
        }
        // 没拖起来就是单击，切换在按下时已经做了。
        let Some(drag) = drag.filter(|d| d.dragging() || d.cancelled()) else {
            return;
        };
        if let Some(w) = ws.view.as_ref() {
            let layout = ws.tab_layout(w);
            if let Release::Move { from, to } = drag.release(&layout) {
                ws.tabs.move_tab(from, to);
            }
        }
        // 松开的地方可能悬停在另一个 tab 上。
        let pointer = ws.pointer;
        if let Some(pos) = pointer {
            self.hover(win, pos);
        }
        self.redraw(win);
    }

    /// tab 竖排在侧栏里（"to the right" 要说成 "below"）。
    fn tabs_vertical(&self, win: WindowId) -> bool {
        self.tab_placement(win) != TabPlacement::Top
    }

    /// `win` 的 tab 栏现在画在哪里（没有视图时按配置）。
    fn tab_placement(&self, win: WindowId) -> TabPlacement {
        self.windows
            .view(win)
            .map_or(self.config.window.tab_position, |w| w.chrome.placement)
    }

    /// 在 tab（或它的 ×）上右键：弹 tab 菜单，不切换过去。返回 false 表示没点在 tab 上。
    fn tab_context_menu(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        let Some(Hit::Tab(i) | Hit::Close(i)) = self.tab_bar_hit(win, pos) else {
            return false;
        };
        let Some(tab) = self.windows.get(win).and_then(|w| w.tabs.get(i)) else {
            return false;
        };
        self.open_tab_menu(win, tab, Some(pos))
    }

    /// 弹 `tab` 的菜单，`pos` 见 [`Session::pop_up_context_menu`]。
    fn open_tab_menu(&mut self, win: WindowId, tab: TabId, pos: Option<(f64, f64)>) -> bool {
        let Some(ws) = self.windows.get(win) else {
            return false;
        };
        let facts = Facts {
            has_selection: false,
            others: ws.tabs.len() > 1,
            after: !ws.tabs.after(tab).is_empty(),
            splits: false,
        };
        let items = context_menu::tab_menu(self.tab_placement(win));
        self.pop_up_context_menu(win, ContextTarget::Tab(tab), &items, facts, pos)
    }

    /// 在 tab 栏的空白处（包括 +）右键：弹挪 tab 栏的两项。返回 false 表示不在 tab 栏里。
    fn bar_context_menu(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        let in_strip = self.windows.view(win).is_some_and(|w| {
            let (x, y) = Self::logical(w, pos);
            chrome::contains(w.chrome.tab_strip, x, y)
        });
        if !in_strip {
            return false;
        }
        self.open_bar_menu(win, Some(pos))
    }

    /// 弹 tab 栏空白处的菜单，`pos` 见 [`Session::pop_up_context_menu`]。
    fn open_bar_menu(&mut self, win: WindowId, pos: Option<(f64, f64)>) -> bool {
        let items = context_menu::bar_menu(self.tab_placement(win));
        self.pop_up_context_menu(win, ContextTarget::TabBar, &items, Facts::default(), pos)
    }

    /// tab 栏里右键：在 tab 上是 tab 菜单，空白处是 tab 栏菜单。
    fn chrome_context_menu(&mut self, win: WindowId, pos: (f64, f64)) -> bool {
        self.tab_context_menu(win, pos) || self.bar_context_menu(win, pos)
    }

    /// 在终端区域右键：弹 Copy / Paste / Select All 和 Move Pane to New Tab，指针下有链接时加上
    /// 链接的两项。右键先把焦点切到按下的 pane（`split_press`），菜单里的项都作用在它上面。
    fn grid_context_menu(&mut self, win: WindowId, pos: (f64, f64), has_selection: bool) -> bool {
        let Some(tab) = self.active_tab(win) else {
            return false;
        };
        let link = self.link_under(win, pos).map(|(_, l)| l.uri);
        let items = context_menu::grid_menu(link.is_some());
        let facts = Facts {
            has_selection,
            splits: self.panes.tree(tab).is_some_and(|tree| tree.len() > 1),
            ..Facts::default()
        };
        self.pop_up_context_menu(
            win,
            ContextTarget::Grid { tab, link },
            &items,
            facts,
            Some(pos),
        )
    }

    /// 在指针处弹右键菜单（前端派发 [`WindowEffect::PopupMenu`] 时推到这一轮事件处理之后再弹，
    /// 不在这里转嵌套的 run loop、也不持有内核锁）。`pos` 是物理像素；None 时在前端自己记下的
    /// 位置弹（原生 tab 栏）。返回 false 表示这个平台还没有右键菜单，这次按下照常处理。
    fn pop_up_context_menu(
        &mut self,
        win: WindowId,
        target: ContextTarget,
        items: &[crate::spec::MenuItemSpec],
        facts: Facts,
        pos: Option<(f64, f64)>,
    ) -> bool {
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view(win) {
            let at = pos.map(|pos| (pos.0 / w.scale, pos.1 / w.scale));
            self.effects.push_window(
                w.id,
                WindowEffect::PopupMenu {
                    items: items.to_vec(),
                    at,
                    facts,
                },
            );
            self.context_target = Some((win, target));
            // 菜单接管鼠标，正在进行的手势收不到松开了：现在就结束。
            self.end_mouse_gesture(win, self.active_pane_id(win));
            if let Some(ws) = self.windows.get_mut(win) {
                ws.tab_drag = None;
                ws.pressed_close = None;
            }
            self.redraw(win);
            return true;
        }
        let _ = (win, target, items, facts, pos);
        false
    }

    /// 右键菜单的项被选中。被点的 tab 已经关掉了（菜单开着时程序退出）就什么也不做。
    fn context_command(&mut self, id: crate::spec::CommandId) {
        // 窗口放掉时目标一起清掉（菜单开着时窗口被关），迟到的选择落到这里丢掉。
        let Some((win, target)) = self.context_target.take() else {
            debug!("context menu item {id} chosen with no menu open; dropped");
            return;
        };
        let Some(item) = context_menu::item(id) else {
            return;
        };
        debug!("context menu {item:?}");
        // 挪 tab 栏不看点在哪个 tab 上，那个 tab 关掉了也照做。
        if let Some(placement) = context_menu::placement(item) {
            self.move_tabs(placement);
            return;
        }
        match target {
            ContextTarget::TabBar => {}
            ContextTarget::Tab(tab) => {
                let Some(ws) = self
                    .windows
                    .get(win)
                    .filter(|w| w.tabs.iter().any(|t| t == tab))
                else {
                    return;
                };
                match tab_menu_action(item, tab) {
                    Some(TabMenuAction::OpenAfter(tab)) => self.open_tab_in(win, Some(tab), None),
                    Some(TabMenuAction::Rename(tab)) => self.begin_rename(tab),
                    Some(TabMenuAction::Close(tab)) => self.close_tab_asking(tab),
                    Some(TabMenuAction::CloseOthers(tab)) => {
                        let ids = ws.tabs.others(tab);
                        self.close_tabs(win, ids, crate::closing::CloseMany::Others);
                    }
                    Some(TabMenuAction::CloseAfter(tab)) => {
                        let ids = ws.tabs.after(tab);
                        let kind = if self.tabs_vertical(win) {
                            crate::closing::CloseMany::Below
                        } else {
                            crate::closing::CloseMany::ToTheRight
                        };
                        self.close_tabs(win, ids, kind);
                    }
                    None => {}
                }
            }
            ContextTarget::Grid { tab, link } => {
                if self.active_tab(win) != Some(tab) {
                    return;
                }
                match (item, link) {
                    (Item::Copy, _) => self.perform(win, Action::Copy),
                    (Item::Paste, _) => self.perform(win, Action::Paste),
                    (Item::SelectAll, _) => self.perform(win, Action::SelectAll),
                    (Item::MovePaneToNewTab, _) => self.perform(win, Action::MovePaneToNewTab),
                    (Item::OpenLink, Some(uri)) => self.open_link(win, &uri),
                    (Item::CopyLink, Some(uri)) => {
                        self.host.clipboard_write(uri.to_string());
                    }
                    _ => {}
                }
            }
        }
    }

    /// 双击 tab、右键菜单的 Rename Tab：在 tab 标题上叠一个输入框就地改名，预填现在显示的
    /// 标题并全选。清空后提交是恢复程序设的标题（[`Session::renamed`]）。
    ///
    /// 结束方式和 Finder 一样：Return 提交，Esc 取消；点了别处（[`Session::mouse_button`]）、
    /// 执行命令（[`Session::perform`]）、切 tab、窗口失焦、标题挪了位置（窗口 resize、侧栏、
    /// tab 增减），都由这边提交（[`Session::commit_renames`]）；tab 被关掉时直接丢掉。正在改
    /// 别的 tab 时先提交那一个。标题只露出一部分（滚出了视野）时先把 tab 滚到完整露出来，
    /// 和切换 tab 时一样；还是看不全（侧栏收起了、矮得放不下一行）就不开始。侧栏还在滑、或者
    /// 拖到了待收起时 tab 不画在最终的位置上（[`Session::sliding_chrome`]），输入框对不上，下一帧
    /// 也会因为标题挪了位置被提交，也不开始。
    fn begin_rename(&mut self, tab: TabId) {
        let Some(win) = self.windows.of_tab(tab) else {
            return;
        };
        // 原生 tab 栏（Native）：前端在自己的 tab 上编辑，结果经 `tab_renamed` 回来。
        if let Some(w) = self
            .windows
            .view(win)
            .filter(|w| w.chrome_mode == ChromeMode::Native)
        {
            self.effects
                .push_window(w.id, WindowEffect::BeginTabRename(tab));
            return;
        }
        self.commit_renames(win);
        if self.sliding_chrome(win, Instant::now()).is_some() {
            return;
        }
        let Some(prefill) = self.panes.focused(tab).map(|p| p.title.clone()) else {
            return;
        };
        let Some(i) = self
            .windows
            .get(win)
            .and_then(|w| w.tabs.iter().position(|t| t == tab))
        else {
            return;
        };
        self.sync_tab_scroll(win);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let count = ws.tabs.len();
        let pointer = ws.pointer;
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        let scroll = tabbar::reveal(&w.chrome, count, i, w.tab_scroll);
        if scroll != w.tab_scroll {
            w.tab_scroll = scroll;
            // 指针下面换了一个 tab。
            w.tab_hover = None;
            if let Some(pos) = pointer {
                self.hover(win, pos);
            }
        }
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let Some(w) = ws.view.as_ref() else {
            return;
        };
        let layout = ws.arranged_tab_layout(w);
        let Some(rect) = ws
            .title_rect(&layout, tab)
            .filter(|r| r.w > 0.0 && visible_in(layout.area, *r))
        else {
            return;
        };
        let active = ws.tabs.active() == Some(tab);
        self.inline_edit_id += 1;
        let id = self.inline_edit_id;
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        w.renames.push(Renaming {
            id,
            tab,
            prefill: prefill.clone(),
            rect,
            ending: false,
        });
        self.effects.push_window(
            w.id,
            WindowEffect::BeginInlineEdit {
                id,
                rect,
                font_size: tabbar::TITLE_PT,
                font_weight: tabbar::title_font_weight(active),
                text: prefill,
            },
        );
        self.redraw(win);
    }

    /// 从这边提交 `win` 上正在进行的就地改名。结果照常经主线程队列回来
    /// （[`MainMsg::InlineEditEnded`]），那时才改名；已经在提交的不再发。
    fn commit_renames(&mut self, win: WindowId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        for r in w.renames.iter_mut().filter(|r| !r.ending) {
            r.ending = true;
            self.effects.push_window(
                w.id,
                WindowEffect::EndInlineEdit {
                    id: r.id,
                    keep: true,
                },
            );
        }
    }

    /// `win` 里的 `tab` 要关了：它的就地改名丢掉，前端移走输入框、不回报。
    fn discard_renames(&mut self, win: WindowId, tab: TabId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        let effects = &mut self.effects;
        w.renames.retain(|r| {
            let keep = r.tab != tab;
            if !keep {
                effects.push_window(
                    w.id,
                    WindowEffect::EndInlineEdit {
                        id: r.id,
                        keep: false,
                    },
                );
            }
            keep
        });
    }

    /// 就地改名结束了：提交就改名，取消什么也不做。编号对不上的（tab 关掉时丢掉的那次）不算。
    fn inline_edit_ended(&mut self, id: u64, text: Option<String>) {
        // 按编号找是哪个窗口的。窗口已经放掉了、或者编辑已经丢掉了：迟到的结果丢掉（不打原文）。
        let Some((win, i)) = self.windows.iter().find_map(|ws| {
            let i = ws.view.as_ref()?.renames.iter().position(|r| r.id == id)?;
            Some((ws.id, i))
        }) else {
            debug!("inline edit {id} ended after it or its window went away; dropped");
            return;
        };
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        let r = w.renames.remove(i);
        if let Some(name) = text {
            self.renamed(r.tab, &name, &r.prefill);
        }
        self.redraw(win);
    }

    fn renamed(&mut self, tab: TabId, name: &str, prefill: &str) {
        let Some(pane) = self.panes.focused(tab) else {
            return;
        };
        if keeps_program_title(pane.custom_title(), prefill, name) {
            return;
        }
        self.rename_tab(tab, Some(name));
    }

    /// 打开链接：要先问的（[`LinkAction::Confirm`]）在 `win` 上问过再开。
    fn open_link(&mut self, win: WindowId, uri: &str) {
        if let LinkAction::Confirm { scheme } = link_action(uri) {
            let spec = confirm_spec("Open this link?", confirm_detail(uri, &scheme), "Open");
            self.ask(Some(win), Pending::OpenLink(uri.to_owned()), spec);
        } else {
            launch_link(uri);
        }
    }

    /// 关 tab：里面还有任务在跑（前台不是 shell）就先问，用户选了 Close 才关。
    /// shell 空闲、子进程已经退出时直接关。
    fn close_tab_asking(&mut self, id: TabId) {
        // 分屏后 tab 里任何一个 pane 有任务在跑都要问，不只是焦点 pane。
        let Some(name) = self.panes.of_tab(id).find_map(Pane::running_process) else {
            self.close_tab(id);
            return;
        };
        let (title, body) = crate::closing::close_tab_prompt(&name);
        self.ask(
            self.windows.of_tab(id),
            Pending::CloseTab(id),
            confirm_spec(title, body, "Close"),
        );
    }

    /// 退出（⌘Q、关窗口；`reply_terminate` 时是 Dock 的 Quit、注销、关机）：有 tab 里还有
    /// 任务在跑就先问。系统发起的要答复系统；那时 app 可能在后台，[`Sheets`] 会先把它带到前面。
    fn quit_asking(&mut self, reply_terminate: bool) {
        // 挂在 key window 上；没有时（系统发起的退出、app 在后台）挂在第一个窗口上。正在关的
        // 窗口不挂（close_window 把它上面的退出确认挪过来时就是这样）。
        let open = |win: WindowId| self.windows.get(win).is_some_and(|w| !w.closing);
        let on = self
            .key_window
            .filter(|&win| open(win))
            .or_else(|| self.windows.iter().find(|w| !w.closing).map(|w| w.id));
        match crate::closing::quit_prompt(self.busy_tab_count()) {
            Some((title, body)) => self.ask(
                on,
                Pending::Quit { reply_terminate },
                confirm_spec(title, body, "Quit"),
            ),
            None => self.answered(Pending::Quit { reply_terminate }, Answer::Confirm),
        }
    }

    /// 在 `win` 上请求一个确认（appcore `dialog`）。窗口上一次只挂一个 sheet，排队和替换由
    /// [`Sheets`] 管；结果经 [`MainMsg::DialogResult`] 回到 [`Session::answered`]。没有窗口、或者
    /// 没有原生 sheet（别的平台）时当场按 [`Pending::answer_without_ui`] 回答。
    fn ask(&mut self, win: Option<WindowId>, pending: Pending, spec: DialogSpec) {
        #[cfg(target_os = "macos")]
        if let Some(w) = win.and_then(|win| self.windows.view_mut(win)) {
            let requested = w.sheets.confirm(pending, spec);
            self.effects.push_sheets(w.id, requested.effects);
            // 被换下的旧确认按取消处理（系统发起的退出要答复不退）。
            if let Some(old) = requested.replaced {
                self.answered(old, Answer::Cancel);
            }
            return;
        }
        let _ = (win, spec);
        let answer = pending.answer_without_ui();
        // 不静默：比如启动早期还没有窗口时的粘贴会被当作取消。Debug 不含粘贴原文。
        debug!("no sheet to ask with, answering {pending:?} with {answer:?}");
        self.answered(pending, answer);
    }

    /// 确认有了回答。确认期间情况可能变了，执行之前重新校验前提：tab 还在不在、还是不是
    /// 活动 tab。
    fn answered(&mut self, pending: Pending, answer: Answer) {
        let yes = answer == Answer::Confirm;
        match pending {
            Pending::CloseTab(id) => {
                if yes {
                    self.close_existing(vec![id]);
                }
            }
            Pending::ClosePane { pane, .. } => {
                if yes {
                    self.close_pane(pane);
                }
            }
            Pending::CloseTabs { ids, .. } => {
                if yes {
                    self.close_existing(ids);
                }
            }
            Pending::CloseWindow(win) => {
                if yes {
                    self.close_window(win);
                }
            }
            Pending::Quit { reply_terminate } => {
                if reply_terminate {
                    // 答复退出之后 AppKit 发 applicationWillTerminate（winit 调 `exiting`），
                    // 然后直接结束进程，run_app 不会返回。
                    self.effects.push_app(AppEffect::ReplyTerminate(yes));
                } else if yes {
                    self.effects.push_app(AppEffect::Quit);
                }
            }
            Pending::OpenLink(uri) => {
                if yes {
                    launch_link(&uri);
                }
            }
            Pending::Paste { tab, pane, text } => {
                let active = self
                    .windows
                    .of_tab(tab)
                    .and_then(|win| self.active_tab(win));
                if paste_applies(tab, &answer, active) {
                    self.send_paste(pane, &text);
                }
            }
        }
    }

    /// 告诉用户一件事（不用回答）。同一种还在排队时换成新的内容。挂在 key window 上，没有时
    /// 挂在第一个不在关的窗口上；一个都没有（Settings 在前面时重载出错）时先存着，等下一个
    /// 窗口出来再挂（[`Session::show_held_notices`]）。别的平台还没有原生 sheet，只记日志。
    fn notice(&mut self, kind: NoticeKind, title: &str, body: &str) {
        let spec = NoticeSpec {
            kind,
            title: title.to_owned(),
            body: body.to_owned(),
        };
        #[cfg(target_os = "macos")]
        {
            let on = self
                .key_window
                .filter(|&win| self.windows.get(win).is_some_and(|w| !w.closing))
                .or_else(|| self.windows.iter().find(|w| !w.closing).map(|w| w.id));
            match on.and_then(|win| self.windows.view_mut(win)) {
                Some(w) => self.effects.push_sheets(w.id, w.sheets.notice(spec)),
                None => {
                    warn!("no window to show {kind:?}; held until one opens");
                    self.held_notices.retain(|held| held.kind != kind);
                    self.held_notices.push(spec);
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        info!("{}: {}", spec.title, spec.body);
    }

    /// 没有窗口时存下的提示，挂到刚显示出来的 `win` 上。
    #[cfg(target_os = "macos")]
    fn show_held_notices(&mut self, win: WindowId) {
        for spec in std::mem::take(&mut self.held_notices) {
            if let Some(w) = self.windows.view_mut(win) {
                self.effects.push_sheets(w.id, w.sheets.notice(spec));
            }
        }
    }

    /// 失败帧的定时重试到点了就清掉它并请求一帧。
    fn redraw_if_due(&mut self) {
        let now = Instant::now();
        for w in self.windows.views_mut() {
            if w.retry.take_due(now) {
                w.frame_wanted.set(true);
            }
        }
    }

    /// 按需渲染：只有窗口可见时才请求重画（§1.3）。前端派发完效果取一次
    /// （[`Session::take_frames_wanted`]）。返回真的要了一帧没有。
    fn redraw(&self, win: WindowId) -> bool {
        self.windows.view(win).is_some_and(View::request_frame)
    }

    /// 这个窗口要画 `pane` 的新输出：拿住它的唤醒闸，等这一帧开画时再放（[`Session::render`]）。
    /// 闸放开之前 PTY 线程不再发 `Wakeup`。display link 那条路上，两次 vsync 之间主线程是空的，
    /// 在处理 `Wakeup` 时就放的话，PTY 线程每次持锁都能再唤醒一次，持续输出时每秒上万次
    /// （macos-shell.md §1.2.1）。
    fn hold_wakeup(&mut self, win: WindowId, pane: PaneId, now: Instant) {
        if let Some(w) = self.windows.view_mut(win) {
            w.held_since.get_or_insert(now);
            w.held.push(pane);
        }
    }

    /// 放掉这个窗口拿着的唤醒闸，之后的新输出会再唤醒。
    ///
    /// pane 拿着闸被挪到别的窗口（`move_pane_to_tab`、`tab_move_to_window`）时还记在原窗口这里，
    /// 要等原窗口下一帧开画或者兜底（[`WAKEUP_HOLD_MAX`]）才放。这期间来的输出不再唤醒，新窗口
    /// 的帧也许已经画过了：放的时候给现在显示它的窗口再要一帧（ac7 复查）。
    fn release_wakeups(&mut self, win: WindowId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        w.held_since = None;
        let mut moved = Vec::new();
        for id in std::mem::take(&mut w.held) {
            let Some(pane) = self.panes.get(id) else {
                continue;
            };
            if !pane.wakeup.reset() {
                continue;
            }
            // 拿着期间又有输出：没有再唤醒，frame-stats 在这里补记，按键才对得上这次输出
            // 之后画的帧。
            #[cfg(feature = "frame-stats")]
            self.stats.output(Instant::now());
            moved.push(id);
        }
        // 还在这个窗口里的，这一帧（或者兜底要的那一帧）就画；挪走了的，给它现在的窗口要帧。
        for id in moved {
            if let Some(shown) = self.shown_window(id)
                && shown != win
            {
                self.redraw(shown);
            }
        }
    }

    /// 活动 tab 里有这个 pane 的窗口（后台 tab 里的 pane 不算显示）。
    fn shown_window(&self, pane: PaneId) -> Option<WindowId> {
        self.windows
            .iter()
            .find(|w| {
                w.tabs
                    .active()
                    .and_then(|tab| self.panes.tree(tab))
                    .is_some_and(|tree| tree.contains(pane))
            })
            .map(|w| w.id)
    }

    /// 所有窗口都重画（换主题、改配置这类全局的变化）。
    fn redraw_all(&self) {
        for w in self.windows.views() {
            w.request_frame();
        }
    }

    /// GPU 设备丢了没有。第一次发现时记日志（原因只写日志），在窗口上挂一个不阻塞的提示，
    /// 之后不再画帧。终端照常运行。
    fn check_gpu(&mut self) {
        for w in self.windows.views_mut() {
            Self::check_gpu_of(w, &mut self.effects);
        }
    }

    fn check_gpu_of(w: &mut View, effects: &mut EffectQueue) {
        if let Some(reason) = w.gpu.observe(w.renderer.gpu_device_lost()) {
            Self::announce_gpu_loss(w, effects, &reason);
        }
    }

    /// 第一次发现设备丢失：记日志（原因只写日志），在窗口上挂一个不阻塞的提示。
    fn announce_gpu_loss(w: &mut View, effects: &mut EffectQueue, reason: &str) {
        error!("GPU device lost, rendering stopped: {reason}");
        #[cfg(target_os = "macos")]
        effects.push_sheets(
            w.id,
            w.sheets.notice(NoticeSpec {
                kind: NoticeKind::GpuLost,
                title: crate::gpu_loss::TITLE.to_owned(),
                body: crate::gpu_loss::BODY.to_owned(),
            }),
        );
        #[cfg(not(target_os = "macos"))]
        let _ = (w, effects);
    }

    /// 后台线程和原生回调经 [`MainSender`] 发来的一条消息。
    fn main_message(&mut self, event: MainMsg) {
        match event {
            MainMsg::Wakeup(id) => {
                // agent 在输出：顺便确认一下前台跑的是谁（限频）。
                self.maybe_probe(id);
                self.title_activity(id);
                // 后台 tab 照常解析，但不画。所在窗口的活动 tab 有输出：光标重新开始闪。
                let panes = &self.panes;
                let shown = self.windows.iter_mut().find(|w| {
                    w.tabs
                        .active()
                        .and_then(|tab| panes.tree(tab))
                        .is_some_and(|tree| tree.contains(id))
                });
                let mut held = false;
                if let Some(w) = shown {
                    let now = Instant::now();
                    w.blink.activity(now);
                    let win = w.id;
                    #[cfg(feature = "frame-stats")]
                    self.stats.output(now);
                    if self.redraw(win) {
                        self.hold_wakeup(win, id, now);
                        held = true;
                    }
                }
                // 不画（后台 tab、窗口被遮挡）：马上放开，之后的输出照常唤醒（标题的活动标记、
                // agent 探测要它）。
                if !held && let Some(pane) = self.panes.get(id) {
                    pane.wakeup.reset();
                }
            }
            MainMsg::CoreEvents(id, events) => self.handle_core_events(id, events),
            MainMsg::ChildExit(id, status) => {
                if let Some(pane) = self.panes.get_mut(id) {
                    info!("pane {} exited: {status:?}", pane.pane_id);
                    pane.exited = Some(status);
                    pane.agent_child_exit(Instant::now());
                }
                if let Some(win) = self
                    .panes
                    .tab_of(id)
                    .and_then(|tab| self.windows.of_tab(tab))
                {
                    self.redraw(win);
                }
            }
            MainMsg::Command(win, id, repeat) => {
                // 带窗口的是那个窗口接住的菜单命令（kelp_window_command）。不带窗口的
                // （kelp_app_command：Settings、About 在前面，或者没有窗口）只做和窗口无关的命令。
                // 窗口在消息排队期间关掉了就丢掉：不能落到别的窗口上。
                if let Some(win) = win
                    && self.windows.get(win).is_none()
                {
                    debug!("menu command {id} for a closed window; dropped");
                    return;
                }
                // 菜单的快捷键在自动重复时也会触发，和键盘路径用同一条规则过滤。菜单项变灰
                // 时 AppKit 不会回调，这里再按 Session 自己的状态查一次：菜单的快照可能晚一轮。
                let state = WindowCommands { session: self, win };
                if let Dispatch::Run(action) = commands::dispatch_menu(id, repeat, &state) {
                    match win {
                        Some(win) => self.perform(win, action),
                        None => self.perform_app(None, action),
                    }
                }
            }
            // 字形、图片就绪会唤醒，GPU 设备丢失也会：先查一下是不是后者。
            MainMsg::RenderWake => {
                self.check_gpu();
                self.redraw_all();
            }
            MainMsg::AgentReport(report) => self.handle_agent_report(report),
            // 原始 hook 事件的解析和状态融合是 kelp-agents 的事，接进来之前只记日志。
            MainMsg::AgentEvent(event) => self.handle_agent_event(event),
            MainMsg::AgentProbe((id, detected, session)) => {
                if let Some(pane) = self.panes.get_mut(id) {
                    // 有输出就探测（每秒最多一次），结果多半和上次一样：画出来的没变就不重画。
                    let now = Instant::now();
                    let before = pane.agent_view(now);
                    pane.agent.on_detected(detected, session, now);
                    if pane.agent_view(now) != before {
                        self.pane_agent_changed(id);
                    }
                }
            }
            #[cfg(target_os = "macos")]
            MainMsg::DialogResult { id, answer } => {
                // sheet 的编号整个进程里唯一，不是自己的确认，窗口什么也不做。窗口已经放掉了
                // （detach 时挂着的确认已经按取消回答过）：迟到的回报没人认，丢掉。
                let mut answered = None;
                for w in self.windows.views_mut() {
                    let (mine, effects) = w.sheets.resolve(id, answer.clone());
                    self.effects.push_sheets(w.id, effects);
                    answered = answered.or(mine);
                }
                match answered {
                    Some((pending, answer)) => self.answered(pending, answer),
                    None => debug!("dialog {id} answered with no confirm waiting; dropped"),
                }
            }
            #[cfg(target_os = "macos")]
            MainMsg::SheetEnded(id) => {
                for w in self.windows.views_mut() {
                    let effects = w.sheets.ended(id);
                    self.effects.push_sheets(w.id, effects);
                }
            }
            #[cfg(not(target_os = "macos"))]
            MainMsg::DialogResult { .. } | MainMsg::SheetEnded(_) => {}
            MainMsg::InlineEditEnded { id, text } => self.inline_edit_ended(id, text),
            MainMsg::ContextCommand(id) => self.context_command(id),
            MainMsg::SessionList(reply, reveal) => {
                let _ = reply.send(self.session_list(reveal));
            }
            MainMsg::ConfigChanged => self.reload_debounce.poke(Instant::now()),
            MainMsg::SettingsFailed(reason) => self.settings_failed(&reason),
            MainMsg::ConfigProblems(generation, report) => {
                self.finish_problems(generation, report);
            }
            MainMsg::SettingsEvent(json) => self.settings_event(&json),
            MainMsg::TerminateRequested => self.quit_asking(true),
            #[cfg(unix)]
            MainMsg::ImageRead(read) => self.image_read(read),
        }
    }
}

/// 前端调进来的入口（`docs/design/macos-shell.md` §3.4）。窗口相关的都带 [`WindowId`]：不是
/// 这个窗口的调用记一条 debug 后忽略。调用返回后前端派发效果（[`Session::effects`]），
/// 对要画一帧的窗口（[`Session::take_frames_wanted`]）请求重画。
impl Session {
    /// 回主线程的队列的投递端：前端的原生回调（sheet 收起、菜单、终止请求）经它回来。
    pub fn main_tx(&self) -> MainSender<MainMsg> {
        self.main_tx.clone()
    }

    /// 待派发的效果，前端用 [`EffectQueue::drain`] 取到空。
    pub fn effects(&mut self) -> &mut EffectQueue {
        &mut self.effects
    }

    /// 要画一帧的窗口（取走），追加到 `out`：一轮里请求多少次都合成一次。一次调用可能弄脏
    /// 别的窗口（重载配置、换主题），所以前端每次派发完都取一次，对列出的每个窗口请求重画；
    /// Swift 外壳由 kelp-ffi 给每个合成一个 `REQUEST_FRAME`（§3.6）。
    pub fn take_frames_wanted(&self, out: &mut Vec<WindowId>) {
        out.extend(
            self.windows
                .views()
                .filter(|w| w.frame_wanted.take())
                .map(|w| w.id),
        );
    }

    /// 取走一个窗口"要画一帧"的标志，和 [`Session::take_frames_wanted`] 是同一个。Swift 外壳的
    /// display link 画完一帧时用（`kelp_window_frame` 的返回值，macos-shell.md §3.5）：画这一帧
    /// 时又要了下一帧（侧栏逐帧滑动、失败帧马上重试），就在下一个 vsync 接着画，不再发
    /// `REQUEST_FRAME`。自己有节拍的（spinner、闪烁、退避后的重试）走 [`Session::tick`] 的定时。
    pub fn take_frame_wanted(&self, win: WindowId) -> bool {
        self.windows
            .view(win)
            .is_some_and(|w| w.frame_wanted.take())
    }

    /// `win` 的视图的 Services 和无障碍读的文字。前端在 [`Session::attach_window`] 之后把它交给
    /// 自己的视图（view-ext）。窗口不在时是 None。
    pub fn view_text(&self, win: WindowId) -> Option<Rc<ViewText>> {
        self.windows.get(win).map(|w| w.view_text.clone())
    }

    /// 前端准备窗口时发现的问题（开发时才要看到），窗口出来后和配置问题一起提示。
    pub fn note_problem(&mut self, problem: String) {
        self.config_problems.push(problem);
    }

    /// winit 前端的菜单快照用：活动 tab 的内核（查有没有选区）。winit 只有一个窗口，取第一个；
    /// Swift 外壳按窗口问（[`Session::menu_item`]），不用它。
    pub fn active_core(&self) -> Option<SharedCore> {
        let win = self.windows.first_id()?;
        self.active_pane(win).map(|p| p.core().clone())
    }

    /// 前端建好了窗口（还没显示）：先按配置和系统明暗选主题，再在 `target` 上建渲染器，这样第一帧
    /// 就是对的颜色（kelp-shell.md §8.4）。窗口外观和背景色排成效果，前端要在显示窗口之前派发。
    ///
    /// 调用顺序：`attach_window` → 派发效果 → 显示窗口 → [`Session::set_titlebar`]（至少一次）
    /// → [`Session::start`]。第一次 `set_titlebar` 定下按标题栏排的网格，并提示启动时的配置
    /// 问题（sheet 要挂在已经显示的窗口上），所以一定要推。先 `start` 也行：已经开出来的 pane
    /// 在下一次 [`Session::tick`] 改到新网格，只是第一个 shell 先按没算标题栏的网格启动。
    ///
    /// # Safety
    ///
    /// `target` 里的窗口和视图要一直有效，直到 Session 被 drop 或者 [`Session::detach_window`]
    /// 返回（渲染器的 surface 指着它们）。
    pub unsafe fn attach_window(
        &mut self,
        id: WindowId,
        target: SurfaceTargetUnsafe,
        size: (u32, u32),
        scale: f64,
        mode: ChromeMode,
        seed: u64,
    ) -> anyhow::Result<()> {
        // 先取走：下面失败了 seed 也跟着丢掉，不留在表里。
        let seed = self.take_seed(seed);
        // wgpu 也会拒绝，但报的是 "No `DisplayHandle` is available"，看不出该改哪里。
        anyhow::ensure!(
            !crate::window::lacks_display_handle(&target),
            "the surface target has no display handle; build it with window::surface_target"
        );
        anyhow::ensure!(self.windows.get(id).is_none(), "{id:?} is already attached");
        let resolved = self.select_theme(&[id]);
        self.theme_problems = resolved.problems;
        let mut render = render_config(&self.config);
        render.theme = resolved.theme;

        let main_tx = self.main_tx.clone();
        // SAFETY: 调用方保证 target 活得比 Session 久。
        let renderer = unsafe {
            Renderer::new_unsafe(
                GpuContext::new()?,
                target,
                size,
                scale,
                render,
                Arc::new(move || {
                    main_tx.send(MainMsg::RenderWake);
                }),
            )
        }?;
        let sent_background = background_of(&renderer);
        self.effects.push_window(id, window_background(&renderer));
        let mut ws = WindowState::new(id, &self.config, None);
        ws.seed = seed;
        // 侧栏的宽度和折叠状态：状态文件里有就用它，没有用配置的宽度。
        if let Some(path) = &self.state_path {
            ws.sidebar = state_file::initial_sidebar(
                &state_file::load(path),
                self.config.window.sidebar_width,
            );
        }
        let titlebar = TitlebarMetrics::default();
        let chrome_input =
            chrome_input(&titlebar, scale, &renderer, &self.config.window, ws.sidebar);
        let chrome = layout_chrome(mode, &chrome_input);
        let grid = renderer.grid_size_for(chrome.grid);
        let tab_ui = UiList::new(renderer.text_measurer());
        let status_ui = UiList::new(renderer.text_measurer());
        let scroll_ui = UiList::new(renderer.text_measurer());
        let handle_ui = UiList::new(renderer.text_measurer());
        let split_ui = UiList::new(renderer.text_measurer());
        ws.view = Some(View {
            id,
            renderer,
            grid: GridState::new(grid, chrome.grid),
            chrome_mode: mode,
            sent_tabs: None,
            sent_tab_layout: None,
            chrome,
            chrome_input,
            titlebar,
            laid_out: false,
            resized_at: Instant::now(),
            live_resize: false,
            live_resize_check: None,
            center_grid: true,
            scale,
            focused: true,
            occluded: false,
            ime_area: None,
            retry: FrameRetry::default(),
            tab_ui,
            tab_bar: None,
            tab_hover: None,
            tab_scroll: 0.0,
            tab_revealed: None,
            renames: Vec::new(),
            min_size: (0.0, 0.0),
            tooltip: None,
            status_ui,
            status: None,
            scroll_ui,
            handle_ui,
            split_layout: Layout::default(),
            split_ui,
            gpu: Default::default(),
            #[cfg(target_os = "macos")]
            sheets: Sheets::default(),
            frame_wanted: Cell::new(false),
            held: Vec::new(),
            held_since: None,
            held_expired: 0,
            dropped: Vec::new(),
            force_opaque: false,
            glass_available: false,
            backdrop: (false, None),
            glass: None,
            see_through: false,
            opaque_hold: OpaqueHold::Off,
            sent_background,
        });
        self.windows.push(ws);
        // 透明不透明、原生 tab 栏和外观、背景色一起在显示窗口之前设好。
        self.sync_opacity();
        self.sync_native_chrome();
        Ok(())
    }

    /// 窗口出来以后的启动：监视配置、进程探测、命令行工具目录、socket，然后开第一个 tab。
    /// `measuring`（keylat 量按键延迟）时不建命令行目录和 socket：那时进程用 `exit` 结束，
    /// 走不到 [`Session::shutdown`] 的清理。哪几步跟着 `measuring` 走见 [`StartSteps`]。
    pub fn start(&mut self, measuring: bool) {
        let steps = StartSteps::new(measuring);
        self.watch_config();
        let main_tx = self.main_tx.clone();
        self.prober = probe::Prober::spawn(move |result| {
            main_tx.send(MainMsg::AgentProbe(result));
        });
        #[cfg(unix)]
        if steps.bin_dir {
            self.bin_dir = bin_dir::setup(self.paths.cli.as_deref());
        }
        #[cfg(unix)]
        if steps.sweep_pastes {
            self.sweep_pastes();
        }
        if steps.ipc {
            match ipc::start(self.tokens.clone(), ProxySink(self.main_tx.clone())) {
                Ok(handle) => {
                    info!("listening on {}", handle.path().display());
                    self.ipc = Some(handle);
                }
                Err(err) => warn!("agent integration is off, could not start the socket: {err}"),
            }
        }
        if self.core_factory.is_none() {
            warn!("no terminal backend available, tabs will not run a shell");
        }
        // 第一个 tab 开在第一个窗口里；之后建的窗口自己开（`fill_new_window`）。
        match self.windows.first_id() {
            Some(win) => self.open_tab(win),
            None => warn!("started with no window, no tab opened"),
        }
        self.started = true;
    }

    /// 删掉崩溃的实例留下的粘贴图片（可能是敏感的截图）。
    #[cfg(unix)]
    fn sweep_pastes(&self) {
        let swept = self.paste_store.sweep_dead();
        if swept > 0 {
            info!("removed pasted images left by {swept} exited instances");
        }
    }

    /// 进程要退出了（系统退出时进程直接结束，Session 不会被 drop）：删掉 IPC 的 socket 文件、
    /// 命令行工具的目录和粘贴存的图片，放掉 pane（挂断子进程），最多等 [`PTY_EXIT_WAIT`] 让
    /// PTY 线程收完尸。
    ///
    /// 等是在调用方的线程上：winit 前端的 `exiting` 和 Swift 的 `kelp_app_free` 都在主线程。
    /// Swift 调之前已经关掉了全部窗口，用户看不到这段等待，只是进程多活这么久。不等的话，进程
    /// 一退出，还在补发 SIGHUP 的 PTY 线程跟着没了，之后才出生的 shell 收不到挂断，留成孤儿
    /// （kelp-term `pty::unix` 的 Drop）。到期不杀，剩下的随进程结束。
    pub fn shutdown(&mut self) {
        for w in self.windows.iter_mut() {
            w.sidebar_anim = None;
            w.view_text.show(None);
        }
        self.ipc = None;
        #[cfg(unix)]
        {
            self.bin_dir = None;
        }
        // 先让读图线程停下：清理之后它不会再存图，把目录建回来。
        #[cfg(unix)]
        {
            self.image_worker = None;
        }
        #[cfg(unix)]
        if let Err(err) = self.paste_store.cleanup() {
            warn!("could not remove pasted images: {err}");
        }
        self.panes.clear();
        self.wait_for_ptys(PTY_EXIT_WAIT);
        #[cfg(feature = "frame-stats")]
        self.stats.flush();
    }

    /// 等放掉的 pane 的 PTY 线程收完尸，最多等 `limit`，返回还剩几个。
    pub fn wait_for_ptys(&self, limit: Duration) -> usize {
        let started = Instant::now();
        let left = self.ptys.wait(started + limit);
        if left > 0 {
            warn!("{left} PTYs still hanging up after {limit:?}, not waiting for them");
        } else {
            debug!("PTYs released in {:?}", started.elapsed());
        }
        left
    }

    /// 开始记帧的统计（[`crate::frame_stats`]），写到 state 目录下。`frontend` 是 `winit` 或
    /// `swift`。设了 `KELP_FRAME_BENCH` 时还按 [`crate::frame_bench`] 的时间表跑一遍测量，然后退出。
    /// 在 [`Session::set_state_path`] 之后、[`Session::start`] 之前调。
    #[cfg(feature = "frame-stats")]
    pub fn record_frame_stats(&mut self, frontend: &'static str) {
        self.stats.open(self.state_path.as_deref(), frontend);
        self.bench = crate::frame_bench::Bench::from_env(Instant::now());
    }

    /// display link 给的这一帧的目标显示时间（秒，`CACurrentMediaTime` 的时基），在
    /// [`Session::frame`] 之前调。
    #[cfg(feature = "frame-stats")]
    pub fn frame_stats_vsync(&mut self, target_ts: f64) {
        self.stats.vsync(target_ts);
    }

    /// 测量的时间表到点了：记 mark、合成按键，最后退出。
    #[cfg(feature = "frame-stats")]
    fn run_bench(&mut self, now: Instant) {
        use crate::frame_bench::{Look, Step};
        // 测量在第一个窗口上做；没有窗口时时间表不往前走。
        let Some(win) = self.windows.first_id() else {
            return;
        };
        let Some(mut bench) = self.bench.take() else {
            return;
        };
        let step = bench.step(now, || Look {
            busy: self.active_pane(win).is_some_and(Pane::is_running),
            last_line: self
                .windows
                .get(win)
                .map(|w| w.view_text.visible())
                .unwrap_or_default()
                .lines()
                .rev()
                .find(|l| !l.is_empty())
                .unwrap_or_default()
                .to_owned(),
        });
        self.bench = Some(bench);
        let Some(step) = step else {
            return;
        };
        match step {
            Step::Run(mark, keys) => {
                if let Some(mark) = mark {
                    self.stats.mark(mark);
                }
                // 按下的时刻取当下（在 mark 之后），这一步的按键算进 mark 开始的那一段。
                for key in keys {
                    self.stats.key(Instant::now());
                    self.handle_key(win, key);
                }
            }
            Step::Quit => {
                self.stats.mark("quit");
                self.perform(win, Action::Quit);
            }
        }
    }

    /// 前端要关掉这个窗口（Swift 外壳的 `kelp_window_free`）：当场放掉渲染器（surface 指着前端的
    /// 视图）和窗口上的状态（连同 tab 列表），返回后前端可以释放视图。之后对这个窗口的调用都
    /// 忽略。pane 不动，留到 [`Session::shutdown`]：现在只有一个窗口，接着就是退出。
    pub fn detach_window(&mut self, win: WindowId) {
        if !self.is_window(win) {
            return;
        }
        // 挂着的确认没有窗口可显示了，按取消回答（和被换下、被撤掉的确认一样）。系统发起的
        // 退出因此答复不退：不答复的话 AppKit 一直等 applicationShouldTerminate 的 LATER。
        #[cfg(target_os = "macos")]
        let pending = self
            .windows
            .view_mut(win)
            .and_then(|w| w.sheets.withdraw(|_| true).0);
        // 兜底：正常流程里 close_window 已经关好了 tab。前端自己释放了窗口时（退出时
        // applicationWillTerminate 逐个释放），剩下的 tab 和 pane 在这里关掉，不留到 shutdown，
        // 退出确认也就不会漏数它们。
        self.release_wakeups(win);
        if let Some(ws) = self.windows.get_mut(win) {
            ws.closing = true;
            let tabs: Vec<TabId> = ws.tabs.iter().collect();
            for tab in tabs {
                self.close_tab(tab);
            }
        }
        self.windows.remove(win);
        if self.key_window == Some(win) {
            self.key_window = None;
        }
        // 开着的右键菜单是这个窗口的，之后选中的项不再执行。
        if self.context_target.as_ref().is_some_and(|(w, _)| *w == win) {
            self.context_target = None;
        }
        #[cfg(target_os = "macos")]
        if let Some(pending) = pending {
            self.answered(pending, Answer::Cancel);
        }
    }

    /// 配置文件换到 `path`（读、重载、监视、Settings 打开的都是它，用户主题在旁边的 `themes`）。
    /// 建窗口之前调；`loaded` 由前端从同一个文件读好交给 [`Session::new`]。
    pub fn set_config_path(&mut self, path: PathBuf) {
        self.config_path = Some(path);
    }

    /// 侧栏状态文件换到 `path`，None 是不读不写。建窗口之前调（窗口建好时读一次）。
    pub fn set_state_path(&mut self, path: Option<PathBuf>) {
        self.state_path = path;
    }

    /// 测试用：没有视图的窗口，不开窗口也能测 tab 和 pane（见 [`WindowState`]）。
    #[cfg(test)]
    fn headless_window(&mut self, id: WindowId) {
        let window = WindowState::new(id, &self.config, None);
        self.windows.push(window);
    }

    fn is_window(&self, win: WindowId) -> bool {
        let ours = self.windows.get(win).is_some();
        if !ours {
            debug!("ignoring a call for {win:?}, not an open window");
        }
        ours
    }

    /// 系统设置的双击间隔。
    pub fn set_double_click_interval(&mut self, interval: Duration) {
        self.double_click = interval;
    }

    /// 系统设置的"减弱动态效果"（辅助功能 → 显示）。开着时侧栏展开、收起不放动画。
    pub fn set_reduce_motion(&mut self, reduce: bool) {
        self.reduce_motion = reduce;
    }

    /// 系统设置的"减少透明度"（辅助功能 → 显示）。开着时透明背景退回不透明，也不用玻璃侧栏
    /// （[`Session::sync_opacity`]）。前端可以每轮推，没变时什么也不做。
    pub fn set_reduce_transparency(&mut self, reduce: bool) {
        self.reduce_transparency = reduce;
        self.sync_opacity();
    }

    /// 系统有没有玻璃（`NSGlassEffectView`，macOS 26+），自绘侧栏的玻璃要用。Swift 外壳不推：
    /// Native 下玻璃侧栏是它自己的。
    pub fn set_glass_supported(&mut self, supported: bool) {
        self.glass_supported = supported;
        self.sync_opacity();
    }

    /// 窗口要不要退回不透明、能不能用玻璃侧栏，由前端报的事实算，winit 和 Swift 用同一套规则：
    /// 系统开了"减少透明度"或者窗口在原生全屏里（`set_titlebar` 的 `fullscreen`）时不透明；
    /// 系统有玻璃、没开"减少透明度"时能用玻璃。
    fn sync_opacity(&mut self) {
        for win in self.windows.ids() {
            let Some(w) = self.windows.view(win) else {
                continue;
            };
            let opaque = self.reduce_transparency || w.titlebar.fullscreen;
            let glass = self.glass_supported && !self.reduce_transparency;
            self.set_force_opaque(win, opaque);
            self.set_glass_available(win, glass);
        }
    }

    /// 修饰键变了。
    pub fn set_modifiers(&mut self, mods: kelp_core::Modifiers) {
        self.mods = mods;
    }

    /// 系统的明暗。变了而且主题跟随系统时换主题。
    pub fn set_system_appearance(&mut self, appearance: Appearance) {
        if appearance != self.system_appearance {
            self.system_appearance = appearance;
            self.follow_system_appearance();
        }
    }

    pub fn set_app_active(&mut self, active: bool) {
        self.app_active = active;
    }

    /// 透明背景要不要暂时退回不透明（kelp-render.md §7.6），由 [`Session::sync_opacity`] 算。没变时
    /// 什么也不做；变了就切换渲染器和窗口背景并重画。
    fn set_force_opaque(&mut self, win: WindowId, on: bool) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        if w.force_opaque != on {
            w.force_opaque = on;
            self.sync_background_opacity(win);
        }
    }

    /// 用户在不在拖窗口边缘改尺寸（kelp-render.md §5）。拖动期间网格贴着 pane 的左上角，不然居中
    /// 会让内容跟着拖动锯齿状地挪；结束时重新居中（[`Session::sync_centering`]），要一帧。没变时
    /// 什么也不做。
    ///
    /// Swift 外壳在 viewWillStartLiveResize 和 viewDidEndLiveResize 里调（`kelp_window_live_resize`）。
    /// winit 没有这两个事件：前端在 Resized 里和每轮推一次 `NSView.inLiveResize`，拖动期间
    /// [`Session::tick`] 每隔 [`kelp_render::RESIZE_SYNC`] 醒一次，松手以后没有别的事件也能读到
    /// 拖动结束。进出全屏、缩放按钮这些不是拖动的改尺寸照旧居中。
    pub fn set_live_resize(&mut self, win: WindowId, active: bool) {
        if !self.is_window(win) {
            return;
        }
        let Some(w) = self
            .windows
            .view_mut(win)
            .filter(|w| w.live_resize != active)
        else {
            return;
        };
        w.live_resize = active;
        // 按住边缘还没动时也定一个：之后一次改尺寸都没有，松手也能读到（winit 没有结束事件）。
        w.live_resize_check = active.then(|| Instant::now() + kelp_render::RESIZE_SYNC);
        if self.sync_centering(win) {
            self.redraw(win);
        }
    }

    /// 网格居不居中（kelp-render.md §5）：拖窗口边缘、分屏的分隔线、侧栏的分隔条期间，pane 的
    /// 尺寸在连续变，居中会让内容锯齿状地挪，这时贴左上角；都松手了再居中。拖动的开始和结束散在
    /// 好几处（按下、松手、关 tab、失焦……），所以不在每处切换，而是在 tick、画帧之前和
    /// `set_live_resize` 里看一次。返回 true 表示刚回到居中，调用方要一帧（画帧时不用）。
    fn sync_centering(&mut self, win: WindowId) -> bool {
        let Some(ws) = self.windows.get_mut(win) else {
            return false;
        };
        let dragging = ws.split_drag.is_some() || ws.sidebar_drag.is_some();
        let Some(w) = ws.view.as_mut() else {
            return false;
        };
        let center = !(w.live_resize || dragging);
        if w.center_grid == center {
            return false;
        }
        w.center_grid = center;
        w.renderer.set_center_grid(center);
        center
    }

    /// 能不能用玻璃侧栏（kelp-render.md §7.7），由 [`Session::sync_opacity`] 算。没变时什么也不做。
    fn set_glass_available(&mut self, win: WindowId, on: bool) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        if w.glass_available != on {
            w.glass_available = on;
            // 画帧时按那一帧的布局同步（[`Session::sync_backdrop`]）
            self.redraw(win);
        }
    }

    /// 把生效的背景不透明度（配置的值，暂时退回不透明时是 1）交给渲染器；变了就让窗口跟着切换
    /// opaque，并重画一帧。模糊跟着不透明度走，画帧时同步（[`Session::sync_backdrop`]）。
    ///
    /// 从透明回到不透明时晚一帧切（kelp-render.md §7.6）：屏上那一帧的默认背景是预乘过的半透明色，
    /// layer 的 opaque 随 CA 事务生效，可能比新的一帧先到，这时那一帧被当成不透明合成，暗一帧
    /// （【推断】，a5b 复查提出）。所以先让渲染器保持非 opaque（`see_through`）按不透明画一帧，下一帧
    /// 再切 layer、发窗口背景、撤模糊。变透明时没有这个问题，当场切。
    fn sync_background_opacity(&mut self, win: WindowId) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        let want = if w.force_opaque {
            1.0
        } else {
            self.config.window.background_opacity
        };
        let was_transparent = w.renderer.background_alpha() < 1.0;
        if was_transparent {
            // 先撑住非 opaque，回到 1 时 set_background_opacity 就不会当场切成 Opaque
            w.renderer.set_see_through(true);
        }
        // 渲染器把值量化到 1/255（0.999 算 1），按量化后的值比，才不会每次都重发
        let before = w.renderer.background_opacity();
        w.renderer.set_background_opacity(want);
        let changed = w.renderer.background_opacity() != before;
        if changed {
            if was_transparent && w.renderer.background_opacity() >= 1.0 {
                w.opaque_hold = OpaqueHold::Pending;
            } else {
                w.opaque_hold = OpaqueHold::Off;
                send_background(&mut self.effects, w);
            }
        }
        w.renderer
            .set_see_through(w.see_through || w.opaque_hold != OpaqueHold::Off);
        if changed {
            self.redraw(win);
        }
    }

    /// Metal 层下面的背景（[`WindowEffect::SetBackdrop`]），和上次发的不同时才发。只在画帧开头调：
    /// 这时 `w.chrome` 是这一帧画的布局，侧栏可能滑到一半。别处改了相关状态只要求重画。
    ///
    /// 模糊只在默认背景实际透明时开（渲染器不支持透明、全屏、"减少透明度"时都不开）。
    ///
    /// 玻璃侧栏：设置开着、前端说能用、侧栏展开着时要玻璃。渲染器打开 `see_through`、真的透得出去时
    /// 记下 `w.glass`，这一帧挖空侧栏。layer 的 opaque 随 CA 事务生效，可能比 Metal 帧晚一步，洞被
    /// 当成不透明合成就是一帧黑（【推断】，a5b 复查提出）。所以 opaque 和非 opaque 之间切换时隔一帧
    /// 实底：打开时这一帧先切非 opaque、不挖洞，下一帧再挖；关掉时这一帧先画实底、玻璃留着，下一帧
    /// 再切回 opaque、撤掉玻璃。
    ///
    /// 侧栏滑动、拖动时玻璃的 frame 每帧在变，这时 present 走 CA 事务（渲染器的
    /// `set_present_with_transaction`），和同一轮里发出的 frame 一起上屏。
    fn sync_backdrop(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let moving = ws.sidebar_anim.is_some()
            || ws.sidebar_drag.is_some()
            || ws.sidebar_collapsing.is_some();
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        // 背景回到不透明（[`Session::sync_background_opacity`]）：这一帧按不透明画，下一帧再切
        let mut again = false;
        match w.opaque_hold {
            OpaqueHold::Off => {}
            OpaqueHold::Pending => {
                w.opaque_hold = OpaqueHold::Drawn;
                again = true;
            }
            OpaqueHold::Drawn => {
                w.opaque_hold = OpaqueHold::Off;
                send_background(&mut self.effects, w);
            }
        }
        let strip = w.chrome.tab_strip;
        let wanted = (self.config.window.sidebar_glass
            && w.glass_available
            && w.chrome.sidebar.is_some()
            // 折叠时侧栏宽 0
            && strip.w > 0.0)
            .then_some(strip);
        let hole = match wanted {
            Some(strip) if w.see_through => w.renderer.see_through().then_some(strip),
            Some(_) => {
                w.see_through = true;
                again = true;
                None
            }
            None if w.glass.is_some() => {
                again = true;
                None
            }
            None => {
                w.see_through = false;
                None
            }
        };
        let holding = w.opaque_hold != OpaqueHold::Off;
        w.renderer.set_see_through(w.see_through || holding);
        w.glass = hole;
        let opaque = w.renderer.background_alpha() >= 1.0;
        // 回到不透明还没切的那一帧，模糊留着
        let blur = self.config.window.background_blur && (!opaque || holding);
        let glass = match wanted {
            // 洞还没挖的那一帧，玻璃在实底下面，看不见
            Some(strip) => w
                .renderer
                .see_through()
                .then(|| glass_frame(strip, w.chrome.placement, opaque)),
            None if again => w.backdrop.1,
            None => None,
        };
        w.renderer
            .set_present_with_transaction(moving && glass.is_some());
        if again {
            w.frame_wanted.set(true);
        }
        let want = (blur, glass);
        if w.backdrop != want {
            w.backdrop = want;
            self.effects.push_window(
                w.id,
                WindowEffect::SetBackdrop {
                    blur: want.0,
                    glass: want.1,
                },
            );
        }
    }

    /// 标题栏几何。平时只记下来：窗口尺寸、scale 变化时的重排和每轮 [`Session::tick`] 里的
    /// `relayout_if_changed` 用它。第一次推来时（窗口刚显示）定下第一个网格，并提示启动时的
    /// 配置问题（sheet 要挂在已经显示的窗口上）。
    pub fn set_titlebar(&mut self, win: WindowId, metrics: TitlebarMetrics) {
        if !self.is_window(win) {
            return;
        }
        self.apply_titlebar(win, metrics);
        // 进出全屏：透明背景跟着切换。
        self.sync_opacity();
    }

    fn apply_titlebar(&mut self, win: WindowId, metrics: TitlebarMetrics) {
        let config = &self.config.window;
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let sidebar = ws.sidebar;
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        // 原生标题栏不盖在 view 上，几何按 0 算；全屏状态照记，菜单的 Enter/Exit Full Screen 用它。
        if w.chrome_mode == ChromeMode::Native {
            if metrics.height != 0.0 || metrics.buttons.is_some() {
                debug!("titlebar geometry ignored with native chrome");
            }
            w.titlebar = TitlebarMetrics {
                fullscreen: metrics.fullscreen,
                ..TitlebarMetrics::default()
            };
        } else {
            w.titlebar = metrics;
        }
        if w.laid_out {
            return;
        }
        w.laid_out = true;
        w.chrome_input = chrome_input(&w.titlebar, w.scale, &w.renderer, config, sidebar);
        w.chrome = layout_chrome(w.chrome_mode, &w.chrome_input);
        // 走 update：前端先调了 start 的话，已经开出来的 pane 也会在下一次 tick 改到这个网格。
        let grid = w.sync_grid();
        info!(
            "window created, scale factor {}, grid {}x{}",
            w.scale, grid.cols, grid.rows
        );
        // 启动时的配置问题只在第一个窗口上提示一次。
        if !std::mem::replace(&mut self.startup_reported, true) {
            let missing_fonts = w.renderer.missing_fonts().to_vec();
            let report = ProblemReport {
                problems: std::mem::take(&mut self.config_problems),
                closing: Some(STARTUP_CLOSING),
                kind: ReportKind::Startup,
            };
            self.report_problems(report, missing_fonts);
        }
        #[cfg(target_os = "macos")]
        self.show_held_notices(win);
        // 第一个窗口的 tab 由 start 开；之后建的窗口在这里按 seed 开。
        if self.started {
            self.fill_new_window(win);
        }
    }

    /// 新窗口第一次定下网格、还没有 tab：按 seed 开一个 tab，或者把 seed 里的 tab 挪过来。
    /// 没有 seed（前端自己开的窗口、seed 已经过期）、那个 tab 已经关了或者已经不在登记时的窗口
    /// 里时，开一个工作目录在主目录的 tab。
    fn fill_new_window(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 第一次定下网格之前窗口就关了：不开 tab，也不挪，seed 跟着窗口丢掉。按 ABI 12 Swift 在
        // CLOSE_WINDOW 的回调里就 free 窗口，现在走不到这里，是兜底。
        if ws.closing {
            debug!("{win:?} closed before its first layout; no tab opened");
            return;
        }
        if !ws.tabs.is_empty() {
            return;
        }
        match ws.seed.take() {
            Some(Seed::Tab { tab, from }) if self.windows.of_tab(tab) == Some(from) => {
                self.move_tab(tab, win, 0);
            }
            Some(Seed::Cwd(cwd)) => self.open_tab_in(win, None, cwd),
            Some(Seed::Tab { tab, .. }) => {
                debug!("{tab:?} left its window before the new one opened; opening a new tab");
                self.open_tab_in(win, None, None);
            }
            None => self.open_tab_in(win, None, None),
        }
    }

    /// 登记一个 seed，发 [`AppEffect::NewWindow`] 让前端建窗口。前端开不了新窗口（winit）、
    /// 或者已经有 [`MAX_SEEDS`] 个在等时不开，记一条日志。
    fn request_window(&mut self, seed: Seed) {
        if !self.can_open_windows {
            debug!("New Window ignored: this frontend has one window");
            return;
        }
        let now = Instant::now();
        let before = self.window_seeds.len();
        self.window_seeds
            .retain(|_, (_, at)| now.duration_since(*at) < SEED_TTL);
        if self.window_seeds.len() < before {
            warn!(
                "{} new windows were never opened; dropped",
                before - self.window_seeds.len()
            );
        }
        if self.window_seeds.len() >= MAX_SEEDS {
            warn!("{MAX_SEEDS} new windows are still opening; New Window ignored");
            return;
        }
        let id = self.next_seed;
        self.next_seed += 1;
        self.window_seeds.insert(id, (seed, now));
        self.effects.push_app(AppEffect::NewWindow(id));
    }

    /// 前端建窗口时交回的 seed（0 是没有）。取走，过期的不算。
    fn take_seed(&mut self, id: u64) -> Option<Seed> {
        if id == 0 {
            return None;
        }
        match self.window_seeds.remove(&id) {
            Some((seed, at)) if at.elapsed() < SEED_TTL => Some(seed),
            Some(_) => {
                warn!("window seed {id} expired before its window opened");
                None
            }
            None => {
                debug!("unknown window seed {id}");
                None
            }
        }
    }

    /// 前端没能建出窗口（`kelp_window_new` 在交给 [`Session::attach_window`] 之前就失败了）：
    /// 丢掉它的 seed。
    pub fn drop_seed(&mut self, id: u64) {
        self.window_seeds.remove(&id);
    }

    /// `win` 的 tab 拖出窗口、松在所有窗口外面（`kelp_tab_move_to_new_window`）：登记 seed，
    /// 发 NEW_WINDOW，新窗口第一次定下网格时把 tab 挪过去，不另开 tab。用掉之前 tab 留在 `win`
    /// 里。什么也不做（记 debug）：`win` 不是 Native；tab 不在 `win` 里（正在关的窗口在
    /// [`Session::close_window`] 里已经关掉了全部 tab，也算这一条）；它是 `win` 唯一的 tab（等于
    /// 换个窗口，Swift 这时拖的是窗口）；同一个 tab 已经有一个还没建出来的新窗口在等（再登记的
    /// 话第二个新窗口会把它从第一个里抢走）。
    pub fn tab_move_to_new_window(&mut self, win: WindowId, tab: TabId) {
        if self
            .native_tab_index(win, tab, "move a tab to a new window")
            .is_none()
        {
            return;
        }
        if self.windows.get(win).is_some_and(|w| w.tabs.len() <= 1) {
            debug!("{tab:?} is the only tab in {win:?}; no window opened");
            return;
        }
        let now = Instant::now();
        if self.window_seeds.values().any(|(seed, at)| {
            matches!(seed, Seed::Tab { tab: t, .. } if *t == tab)
                && now.duration_since(*at) < SEED_TTL
        }) {
            debug!("{tab:?} already has a new window opening; no window opened");
            return;
        }
        self.request_window(Seed::Tab { tab, from: win });
    }

    /// 前端能不能开新窗口（Swift 外壳能）。默认不能：New Window 的菜单项是灰的。
    pub fn set_can_open_windows(&mut self, yes: bool) {
        self.can_open_windows = yes;
    }

    /// 有任务在跑的 tab 有几个（退出前要不要问）。文案说的是 tab：数 tab，不数 pane。每个 pane
    /// 读一次前台进程组和组长的父进程，不拿终端内核的锁：Swift 外壳在
    /// applicationShouldTerminate: 里当场调。
    pub fn busy_tab_count(&self) -> usize {
        self.windows
            .iter()
            .flat_map(|w| w.tabs.iter())
            .filter(|&id| self.panes.of_tab(id).any(Pane::is_running))
            .count()
    }

    /// `win` 里有任务在跑的 tab 有几个（关这个窗口前要不要问），同 [`Session::busy_tab_count`]。
    pub fn busy_tab_count_in(&self, win: WindowId) -> usize {
        self.windows.get(win).map_or(0, |w| {
            w.tabs
                .iter()
                .filter(|&id| self.panes.of_tab(id).any(Pane::is_running))
                .count()
        })
    }

    /// 用户要关窗口（红灯）。窗口里有任务在跑的 tab 时先在这个窗口上问，见
    /// [`Session::close_window`]。
    pub fn close_requested(&mut self, win: WindowId) {
        if !self.is_window(win) {
            return;
        }
        match crate::closing::close_window_prompt(self.busy_tab_count_in(win)) {
            Some((title, body)) => self.ask(
                Some(win),
                Pending::CloseWindow(win),
                confirm_spec(title, body, "Close"),
            ),
            None => self.close_window(win),
        }
    }

    /// 关掉 `win`：它的 tab 和 pane 全部关掉（drop 时 PTY 线程挂断子进程，主线程不等），窗口上
    /// 还挂着的确认按取消回答。还有别的窗口时发 [`WindowEffect::Close`]，前端关窗再
    /// [`Session::detach_window`]；这是最后一个窗口时退出，不再问（关窗口时问过了）。
    ///
    /// 例外是退出确认：它是整个 app 的，不属于这个窗口。按取消回答的话，系统发起的退出会被
    /// 答复不退（注销、关机被 Kelp 拦下）。所以还有别的窗口时在那里重新问（这个窗口的 tab
    /// 已经关了，不再算进去）；没有别的窗口时这次关窗本来就是退出，按确认回答。
    fn close_window(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if ws.closing {
            return;
        }
        ws.closing = true;
        let tabs: Vec<TabId> = ws.tabs.iter().collect();
        for tab in tabs {
            self.close_tab(tab);
        }
        let mut quit = None;
        #[cfg(target_os = "macos")]
        if let Some(w) = self.windows.view_mut(win) {
            let (pending, effects) = w.sheets.withdraw(|_| true);
            self.effects.push_sheets(w.id, effects);
            match pending {
                Some(Pending::Quit { reply_terminate }) => quit = Some(reply_terminate),
                Some(pending) => self.answered(pending, Answer::Cancel),
                None => {}
            }
        }
        if self.context_target.as_ref().is_some_and(|(w, _)| *w == win) {
            self.context_target = None;
        }
        if self.windows.others_open(win) {
            info!("closing {win:?}");
            self.effects.push_window(win, WindowEffect::Close);
            if let Some(reply_terminate) = quit {
                self.quit_asking(reply_terminate);
            }
        } else {
            let reply_terminate = quit.unwrap_or(false);
            self.answered(Pending::Quit { reply_terminate }, Answer::Confirm);
        }
    }

    /// `win` 的 tab 都没了（关掉最后一个 tab、第一个 tab 没开出来）：关这个窗口，最后一个窗口
    /// 时退出。正在关窗口时什么也不做。
    fn window_emptied(&mut self, win: WindowId) {
        if self.windows.get(win).is_some_and(|w| !w.closing) {
            self.close_window(win);
        }
    }

    pub fn focus_changed(&mut self, win: WindowId, focused: bool) {
        if !self.is_window(win) {
            return;
        }
        if focused {
            self.key_window = Some(win);
        } else if self.key_window == Some(win) {
            self.key_window = None;
        }
        // 失焦时常亮；回到焦点重新开始闪，先亮。
        if let Some(ws) = self.windows.get_mut(win) {
            ws.blink.set_focused(focused, Instant::now());
        }
        // 失焦期间松开的键收不到事件。给每个还按着的键补发一次松开，否则开了 kitty
        // 事件上报的程序（按 Cmd+Tab 切走时）会一直以为 Super 还按着。
        if !focused {
            self.commit_renames(win);
            // 按着鼠标切走应用时可能收不到松开：结束手势，免得之后不按键移动也在
            // 扩展选区、或者自动滚动一直重画。拖到一半的 tab 回到原位。
            self.end_mouse_gesture(win, self.active_pane_id(win));
            if let Some(ws) = self.windows.get_mut(win) {
                ws.tab_drag = None;
            }
            self.end_sidebar_drag(win, false);
            let held = self
                .windows
                .get_mut(win)
                .map(|w| w.held_keys.release_all())
                .unwrap_or_default();
            for (held, release) in held {
                if let Some(pane) = self.panes.get(held)
                    && pane.exited.is_none()
                {
                    pane.key(&release);
                }
            }
        }
        #[cfg(feature = "frame-stats")]
        self.stats
            .mark(if focused { "focused" } else { "unfocused" });
        if let Some(w) = self.windows.view_mut(win) {
            w.focused = focused;
            // 失焦时渲染器画空心光标。
            w.renderer.set_focused(focused);
        }
        self.redraw(win);
        if let Some(pane) = self.active_pane(win) {
            pane.focus(focused);
        }
        if focused {
            self.mark_active_seen(win);
        }
    }

    pub fn occlusion_changed(&mut self, win: WindowId, occluded: bool) {
        if !self.is_window(win) {
            return;
        }
        #[cfg(feature = "frame-stats")]
        self.stats
            .mark(if occluded { "occluded" } else { "visible" });
        if let Some(w) = self.windows.view_mut(win) {
            w.occluded = occluded;
            // 遮挡期间渲染器的 next_wakeup 返回 None，动画不会让事件循环空转。
            w.renderer.set_occluded(occluded);
        }
        // 被遮挡就不画了：拿着的闸放掉，遮挡期间的输出照常唤醒、只是不画。
        if occluded {
            self.release_wakeups(win);
        }
        // 重新可见时补画一帧。
        if !occluded {
            self.redraw(win);
        }
    }

    /// 一次按键（中立类型，前端翻译好）。
    pub fn key(&mut self, win: WindowId, input: KeyInput) {
        if self.is_window(win) {
            #[cfg(feature = "frame-stats")]
            if input.event.state == KeyState::Press && !input.modifier_only {
                self.stats.key(Instant::now());
            }
            self.handle_key(win, input);
        }
    }

    /// 换掉活动 pane 的预编辑；None 是清掉。
    pub fn preedit(&mut self, win: WindowId, preedit: Option<Preedit>) {
        if self.is_window(win) {
            self.ime_preedit(win, preedit);
        }
    }

    /// 输入法提交。
    pub fn commit_text(&mut self, win: WindowId, text: &str) {
        if self.is_window(win) {
            self.ime_commit(win, text);
        }
    }

    /// 指针移动到 `pos`（物理像素，view 左上角原点）。
    pub fn pointer_moved(&mut self, win: WindowId, pos: (f64, f64)) {
        if self.is_window(win) {
            self.hover(win, pos);
        }
    }

    pub fn pointer_left(&mut self, win: WindowId) {
        if !self.is_window(win) {
            return;
        }
        if let Some(ws) = self.windows.get_mut(win) {
            ws.pointer = None;
        }
        self.set_hover(win, None);
        self.update_handle(win, None);
        self.update_grip_cursor(win);
        if self
            .windows
            .get_mut(win)
            .is_some_and(|w| std::mem::take(&mut w.scrollbar.hover))
        {
            self.redraw(win);
        }
        if let Some(w) = self.windows.view_mut(win)
            && w.tab_hover.take().is_some()
        {
            self.redraw(win);
        }
    }

    pub fn scroll_wheel(&mut self, win: WindowId, delta: crate::mouse::ScrollDelta) {
        if self.is_window(win) {
            self.wheel(win, delta);
        }
    }

    /// 鼠标按键。`button` 为 None 是内核不认识的键（只用来打断 tab 上的双击）。`click_count` 是
    /// 按下的连击次数（macOS 上两个前端都给 `NSEvent.clickCount`）；None 时（别的平台，或者
    /// 读不到）Session 按格子和 [`Session::set_double_click_interval`] 自己数。tab 上的双击总是
    /// 自己数。
    pub fn mouse_button(
        &mut self,
        win: WindowId,
        button: Option<kelp_core::MouseButton>,
        pressed: bool,
        click_count: Option<u8>,
    ) {
        if !self.is_window(win) {
            return;
        }
        // 点了别处：就地改名提交。点在输入框上的按下由输入框自己收，到不了这里。
        if pressed {
            self.commit_renames(win);
        }
        match (button, pressed) {
            (Some(kelp_core::MouseButton::Left), true) => self.click(win, click_count),
            (Some(kelp_core::MouseButton::Left), false) => {
                self.release_click(win);
                self.grid_release(win, kelp_core::MouseButton::Left);
            }
            (button, pressed) => {
                if pressed && let Some(ws) = self.windows.get_mut(win) {
                    // 右键、中键也打断 tab 上、分隔线上的双击。
                    ws.tab_presses.interrupt();
                    ws.divider_presses.interrupt();
                }
                if let Some(button) = button {
                    if pressed {
                        self.grid_press(win, button, click_count);
                    } else {
                        self.grid_release(win, button);
                    }
                }
            }
        }
    }

    /// 窗口尺寸变了（物理像素）。进出全屏也会来一次，前端在这之前推好标题栏几何。
    pub fn resized(&mut self, win: WindowId, size: (u32, u32)) {
        if !self.is_window(win) {
            return;
        }
        if let Some(w) = self.windows.view_mut(win) {
            w.renderer.resize(size);
            if w.live_resize {
                w.live_resize_check = Some(Instant::now() + kelp_render::RESIZE_SYNC);
            }
        }
        self.relayout(win);
        if let Some(w) = self.windows.view_mut(win) {
            w.sync_grid();
        }
        // 当场画一帧，不等下一轮 tick：渲染端在改尺寸后的一小段时间里同步 present
        // （kelp-render gpu/layer.rs），只有在这个事件里画，新的一帧才和窗口的尺寸变化
        // 落在同一个 Core Animation 事务里，拖动边缘时内容不会落后、抖动。render 开头
        // 的 apply_pending_grid 让内核先 reflow、子进程收到新尺寸（行列数没变时
        // Pane::resize 什么也不发），同时取走待处理的网格，tick 不会再为它
        // 重画一次。这里也不调 grid_changed，免得再请求一帧。
        // 窗口被遮挡时不画（redraw() 也这样判断）：这时 acquire 可能一直等到超时
        // （每次约 1 s），只让内核 reflow、子进程拿到新尺寸。
        // TODO: tab 很多、scrollback 很大时拖动可能卡：可以只同步 resize 活动 pane，
        // 后台 pane 留到 tick。
        if self.windows.view(win).is_some_and(|w| w.occluded) {
            self.apply_pending_grid(win);
        } else {
            self.render(win);
        }
    }

    /// scale factor 变了。前端在这之前推好标题栏几何；随后还会来一次 [`Session::resized`]。
    /// Swift 外壳改尺寸和 scale 的入口（`kelp_window_resize`，macos-shell.md §3.5）：尺寸是点，按
    /// scale 换成像素，取整和 winit 一样四舍五入（dpi 的 `LogicalSize::to_physical`）。scale 变了先换
    /// scale，再走 [`Session::resized`]，当场画好这一帧，前端之后不用再调 [`Session::frame`]。
    pub fn resize_view(&mut self, win: WindowId, size_pt: (f64, f64), scale: f64) {
        if !self.is_window(win) {
            return;
        }
        if self.windows.view(win).is_some_and(|w| w.scale != scale) {
            self.scale_changed(win, scale);
            // 换 scale 请求的那一帧由 resized 当场画掉。被遮挡时 resized 不画，换 scale 也不会请求
            if let Some(w) = self.windows.view(win) {
                w.frame_wanted.set(false);
            }
        }
        let px = |pt: f64| (pt * scale).round() as u32;
        self.resized(win, (px(size_pt.0), px(size_pt.1)));
    }

    pub fn scale_changed(&mut self, win: WindowId, scale_factor: f64) {
        if !self.is_window(win) {
            return;
        }
        info!("scale factor changed to {scale_factor}");
        let applied = self
            .windows
            .view_mut(win)
            .map(|w| w.renderer.set_scale_factor(scale_factor));
        match applied {
            Some(Ok(_)) => {
                if let Some(w) = self.windows.view_mut(win) {
                    w.scale = scale_factor;
                }
                self.relayout(win);
                self.grid_changed(win);
            }
            Some(Err(err)) => warn!("failed to apply scale factor {scale_factor}: {err:#}"),
            None => {}
        }
    }

    /// 画一帧。
    pub fn frame(&mut self, win: WindowId) {
        if self.is_window(win) {
            self.render(win);
        }
    }

    /// 前端被 [`MainQueue`] 的 waker 叫醒了：取走这一批，按发送顺序处理。处理时新发来的消息
    /// 留到下一批。
    pub fn process_main_queue(&mut self) {
        let mut batch = std::mem::take(&mut self.main_batch);
        self.main_queue.take_into(&mut batch);
        for msg in batch.drain(..) {
            self.main_message(msg);
        }
        self.main_batch = batch;
    }

    /// 定时的醒来到点了（前端按 [`Session::tick`] 给的时间定时）：失败帧的重试到点就重画。
    /// 别的定时（动画、闪烁、滚动条、agent……）由紧接着的 `tick` 各自决定要不要画，这里不
    /// 一律重画：不然空闲时补一次探测也多画一帧。
    pub fn timer_fired(&mut self) {
        self.redraw_if_due();
    }

    /// 每轮事件处理完调一次：处理到点的定时事情，同步 tab 栏、tooltip、Dock 等，返回下次要
    /// 醒来的时间（None 是只等事件）。
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        #[cfg(feature = "frame-stats")]
        {
            self.stats.tick();
            self.run_bench(now);
        }
        self.paste_dropped();
        // agent 的定时事情（融合窗口结束、补探测）不受窗口遮挡影响，单独排。
        if let Some(due) = self.agent_wake_at.filter(|&t| t <= now) {
            self.agent_timers(due, now);
        }
        let wins = self.windows.ids();
        for &win in &wins {
            self.window_timers(win, now);
        }
        self.agent_wake_at = self.panes.values().filter_map(|p| p.agent_wake(now)).min();
        if self.reload_debounce.take_due(now) {
            self.reload_config(false);
        }
        self.apply_font_size();
        for &win in &wins {
            self.relayout_if_changed(win);
            self.sync_tab_scroll(win);
            self.update_tooltip(win);
        }
        self.note_missing_nerd_font();
        #[cfg(target_os = "macos")]
        self.sync_attention(now);
        // 一轮事件里的多次 Resized 合并成一次 reflow；resize 完要重画，新露出的区域才会出现。
        for &win in &wins {
            if self.apply_pending_grid(win) {
                self.redraw(win);
            }
        }
        // 各窗口的渲染各自定时，取最早的那个。
        let mut render = None;
        for win in wins {
            match self.window_render_wake(win) {
                Wake::At(t) => render = Some(render.map_or(t, |r: Instant| r.min(t))),
                Wake::Now => {
                    if let Some(w) = self.windows.view_mut(win)
                        && w.retry.take_due(Instant::now())
                    {
                        w.frame_wanted.set(true);
                    }
                    self.redraw(win);
                }
                Wake::Wait => {}
            }
        }
        next_wake(render, self.timers())
    }

    /// `tick` 里一个窗口到点的定时：拿太久的唤醒闸、拖选区的自动滚动、滚动条隐藏、光标闪烁，
    /// 再排下一次闪烁。
    fn window_timers(&mut self, win: WindowId, now: Instant) {
        // 要了帧、前端却一直没画：display link 停了没告诉我们（显示器睡眠、锁屏，窗口没有收到
        // 遮挡通知）、前端漏了帧。放掉，新输出照常唤醒、照常要帧，PTY 输出不会因此卡住。
        // 再要一帧（不再拿闸）：原来要的那一帧前端已经取走了，拿着期间的输出（之后不再唤醒的
        // 话）就一直不画（kelp-d9 复查）。被遮挡、GPU 丢了时 redraw 不要。
        if let Some(w) = self.windows.view_mut(win)
            && w.held_since.is_some_and(|t| now >= t + WAKEUP_HOLD_MAX)
        {
            w.held_expired += 1;
            debug!(
                "wakeup gates held {:?} without a frame, releasing (#{})",
                WAKEUP_HOLD_MAX, w.held_expired
            );
            self.release_wakeups(win);
            self.redraw(win);
        }
        if self
            .windows
            .get(win)
            .and_then(|w| w.autoscroll_at)
            .is_some_and(|t| t <= now)
        {
            self.autoscroll(win, now);
        }
        // 分隔线、分隔条松手（或者被关 tab、失焦打断）以后回到居中。
        if self.sync_centering(win) {
            self.redraw(win);
        }
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        // 拖窗口边缘期间定时回来：前端在 tick 之前已经推过这一轮的拖动状态，松手了的话
        // `set_live_resize` 已经清掉定时；还在拖（停在那里不动）就接着定时。
        if let Some(w) = ws.view.as_mut()
            && w.live_resize_check.is_some_and(|t| t <= now)
        {
            w.live_resize_check = w.live_resize.then(|| now + kelp_render::RESIZE_SYNC);
        }
        // 滚动停下一秒：藏起滚动条（重画一次，之后不再定时）。光标或闪烁的字亮灭到了切换的
        // 时刻：重画（只改光标那一格、有闪烁字的那几行）。
        let expired = ws.scrollbar.expire(now);
        if expired || ws.blink_wake_at.is_some_and(|t| t <= now) {
            self.redraw(win);
        }
        let blinking = self.active_pane(win).is_some_and(Pane::cursor_blinks);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let paused = ws.view.as_ref().is_some_and(|w| w.occluded || w.gpu.lost());
        ws.blink_wake_at = blink_wake(&ws.blink, blinking, ws.text_blinking, paused, now);
    }

    /// 一个窗口的渲染什么时候要醒来。tab 上有 spinner 时，渲染器给出下一帧的时间；没有动画
    /// （或窗口被遮挡）时一直等事件。窗口被遮挡时不画，渲染器给的动画时间也就不会往前走，照着
    /// 它定时会空转、CPU 跑满。这时只等事件，Occluded(false) 会触发重画。
    fn window_render_wake(&self, win: WindowId) -> Wake {
        self.windows.view(win).map_or(Wake::Wait, |w| {
            // GPU 设备丢了以后和被遮挡一样：不画，动画、重试都不定时，而且根本不去问渲染器
            // 的动画时间（设备丢失时转着的 spinner 会一直报一个已经过去的时间）。
            window_wake(
                w.occluded || w.gpu.lost(),
                || w.renderer.next_wakeup(),
                w.retry.at(),
                Instant::now(),
            )
        })
    }
}

/// 这一帧之后要不要再画一帧（经 [`FrameRetry`] 决定马上画还是退避）。
/// - NeedsRedraw：字形还在 worker 里，或者 present 超时、surface 失效后重试仍失败；
/// - Skipped(Reconfigured | Timeout)：渲染器现在对外报成 NeedsRedraw，这里留着以防万一；
/// - Occluded：等 `Occluded(false)` 再画；SyncHeld：内核同步输出结束时会发 Damage。
fn needs_another_frame(outcome: FrameOutcome) -> bool {
    matches!(
        outcome,
        FrameOutcome::NeedsRedraw(_)
            | FrameOutcome::Skipped(SkipReason::Reconfigured | SkipReason::Timeout)
    )
}

/// [`Session::start`] 里会在进程外留下东西的几步，`measuring` 时都不做：那时进程用 `exit`
/// 结束，留下的东西没人清理；也不该动别的实例留下的文件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StartSteps {
    /// 建命令行工具目录（顺带清掉死掉的实例留下的）。只有 unix 上有。
    #[cfg_attr(not(unix), allow(dead_code))]
    bin_dir: bool,
    /// 开 agent 用的 socket。
    ipc: bool,
    /// 清掉死掉的实例留下的粘贴图片。只有 unix 上有。
    #[cfg_attr(not(unix), allow(dead_code))]
    sweep_pastes: bool,
}

impl StartSteps {
    fn new(measuring: bool) -> StartSteps {
        let on = !measuring;
        StartSteps {
            bin_dir: on,
            ipc: on,
            sweep_pastes: on,
        }
    }
}

/// 一次要告诉用户的配置问题（[`Session::report_problems`]）。装不上的字体的说明在后台补在后面，
/// 主题的问题在结束时接上（[`ProblemNotices::finish`]）。
#[derive(Clone, Debug)]
pub struct ProblemReport {
    problems: Vec<String>,
    /// 提示末尾的说明（[`STARTUP_CLOSING`]、[`KEPT_PREVIOUS`]）。
    closing: Option<&'static str>,
    kind: ReportKind,
}

/// 报告从哪里来，决定什么时候提示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReportKind {
    /// 启动：有问题就提示。
    Startup,
    /// 重载：有新问题，或者是手动重载（`manual`）时才提示。
    Reload { manual: bool },
}

impl ReportKind {
    /// 还没提示的 `self` 被 `newer` 取代：新报告接着 `self` 该有的提示。被取代的是启动报告时
    /// 按启动的规则；手动重载被自动重载取代时仍按手动。否则"启动后几秒内配置文件变了"、
    /// "手动 Reload 后紧跟着一次自动重载"时，该有的提示会丢。
    fn absorb(self, newer: ReportKind) -> ReportKind {
        match (self, newer) {
            (ReportKind::Startup, _) | (_, ReportKind::Startup) => ReportKind::Startup,
            (ReportKind::Reload { manual: a }, ReportKind::Reload { manual: b }) => {
                ReportKind::Reload { manual: a || b }
            }
        }
    }
}

/// 配置问题的提示，Session 之外可测：
/// - 每次报告 [`begin`](Self::begin) 拿一个代号，结束时只认最新的代号，旧的结果（后台算完
///   得晚的）直接丢掉；
/// - 被取代的报告还没提示时，它的种类并进新报告（[`ReportKind::absorb`]）；
/// - 记下报过的问题（[`config::problem_keys`] 的口径，去掉结尾说明），重载时问题没变就不弹。
#[derive(Debug)]
struct ProblemNotices {
    latest: u64,
    /// 最新那次报告还没结束时，它（并过被取代的）的种类。
    pending: Option<ReportKind>,
    reported: Vec<String>,
}

impl ProblemNotices {
    /// `reported`：启动前已经算报过的问题（读配置时发现的）。
    fn new(reported: Vec<String>) -> Self {
        ProblemNotices {
            latest: 0,
            pending: None,
            reported,
        }
    }

    /// 开始一次报告。之前还没结束的报告就此作废。
    fn begin(&mut self, kind: ReportKind) -> Begun {
        self.latest += 1;
        let merged = match self.pending {
            Some(earlier) => earlier.absorb(kind),
            None => kind,
        };
        self.pending = Some(merged);
        Begun {
            generation: self.latest,
            takes_over_startup: merged == ReportKind::Startup && kind != ReportKind::Startup,
        }
    }

    /// 结束一次报告：接上现在的主题问题 `theme`，记下报过的问题。要提示时返回提示的正文；
    /// 代号不是最新的（已经被取代）时什么也不做，返回 None。
    fn finish(
        &mut self,
        generation: u64,
        report: ProblemReport,
        theme: &[String],
    ) -> Option<String> {
        if generation != self.latest {
            return None;
        }
        let kind = self.pending.take()?;
        let mut problems = report.problems;
        problems.extend(theme.iter().cloned());
        let keys = config::problem_keys(&problems);
        let show = match kind {
            ReportKind::Startup => !problems.is_empty(),
            ReportKind::Reload { manual } => reload::should_report(&keys, &self.reported, manual),
        };
        // 要不要提示看并过的种类；记日志、截断看这次报告自己从哪里来：启动时读配置已经记过、
        // 截断过，重载的问题要在这里做（取代了启动报告的重载也一样）。
        if let ReportKind::Reload { .. } = report.kind {
            config::cap(&mut problems);
            for problem in &problems {
                warn!("config: {}", crate::sanitize::clean(problem, 300));
            }
        }
        self.reported = keys;
        show.then(|| config_problem_detail(&problems, report.closing))
    }

    /// 系统换了明暗、主题重新选过：报过的问题里换掉主题那部分，下次重载才能和它比。
    fn replace_theme(&mut self, old: &[String], new: &[String]) {
        self.reported = reload::replace_theme_problems(
            &self.reported,
            &config::problem_keys(old),
            &config::problem_keys(new),
        );
    }
}

/// [`ProblemNotices::begin`] 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Begun {
    generation: u64,
    /// 取代了还没结束的启动报告。启动报告里装不上的字体会随它作废，这次要带上。
    takes_over_startup: bool,
}

impl Begun {
    /// 这次报告要说明的装不上的字体。重载没换字体时自己没有这一项（`own` 为空）；取代了
    /// 启动报告时，改用渲染器现在装不上的（`current`），否则启动时的字体问题就丢了。
    fn missing_fonts(self, own: Vec<String>, current: impl FnOnce() -> Vec<String>) -> Vec<String> {
        if self.takes_over_startup && own.is_empty() {
            current()
        } else {
            own
        }
    }
}

/// 在后台线程上把装不上的字体的说明补进报告（[`Session::report_problems`]）。
type FontJob = Box<dyn FnOnce() -> ProblemReport + Send>;

/// 把装不上的字体的说明补进报告。猜写错的名字要列已安装的字体（`installed`，正式代码里是
/// [`installed_font_families`]），交给 `spawn` 在后台跑；起不了线程时（`spawn` 返回 Err）在这里
/// 补上不带猜名的说明，返回 Some 让调用方马上结束报告。列字体时 panic 也退回不带猜名的说明。
fn with_font_problems(
    report: ProblemReport,
    missing: Vec<String>,
    family: String,
    installed: fn() -> Vec<String>,
    spawn: impl FnOnce(FontJob) -> std::io::Result<()>,
) -> Option<ProblemReport> {
    let fallback = (report.clone(), missing.clone(), family.clone());
    let job: FontJob = Box::new(move || {
        let mut report = report;
        let hinted = std::panic::catch_unwind(|| font_problems(&missing, &family, installed));
        report.problems.extend(match hinted {
            Ok(problems) => problems,
            Err(_) => {
                warn!(
                    "listing the installed fonts panicked; reporting missing fonts without hints"
                );
                font_problems(&missing, &family, Vec::new)
            }
        });
        report
    });
    if let Err(err) = spawn(job) {
        warn!("could not start the font hint thread: {err}");
        let (mut report, missing, family) = fallback;
        report
            .problems
            .extend(font_problems(&missing, &family, Vec::new));
        return Some(report);
    }
    None
}

/// 换字体的结果：换不上的问题，以及渲染器装不上的字体（说明在 [`Session::report_problems`] 里算）。
#[derive(Debug, Default)]
struct FontOutcome {
    problems: Vec<String>,
    missing: Vec<String>,
}

/// 渲染器装不上的字体（主字体和回退列表里的）→ 给用户看的说明。主字体装不上时渲染器已经
/// 改用 Menlo；回退列表里的直接跳过。`installed` 给出已安装的族名，只在有字体装不上时才调，
/// 用来猜用户想写的是哪个字体（[`font_hint`]）。
///
/// 同一个字体既是 family 又在回退列表里时，渲染器会报两次：第一次按主字体说，之后的按
/// 回退字体说（复查发现两条都说 "using Menlo"）。
fn font_problems(
    missing: &[String],
    family: &str,
    installed: impl FnOnce() -> Vec<String>,
) -> Vec<String> {
    if missing.is_empty() {
        return Vec::new();
    }
    let installed = installed();
    let mut family_reported = false;
    missing
        .iter()
        .map(|name| {
            let mut problem = if !family_reported && name.eq_ignore_ascii_case(family) {
                family_reported = true;
                format!("Font not found: {name}, using Menlo")
            } else {
                format!("Fallback font not found: {name}, skipped")
            };
            if let Some(hint) = font_hint(name, &installed) {
                problem.push_str(". ");
                problem.push_str(&hint);
            }
            problem
        })
        .collect()
}

/// 前缀匹配时最多列几个族名。
const MAX_HINTED_FAMILIES: usize = 3;

/// 找不到的字体名像是哪种写错了，None 时不知道。CoreText 认族名、全名和 PostScript 名，
/// 下面两种写法它都找不到（docs/design/kelp-render.md）：
/// - 结尾带字号，iTerm2 的写法："Maple Mono NF CN Medium 13"。去掉数字后是装了的字体才建议
///   去掉字号：正好是族名，或者是族名后面跟着字重之类的词、又不是更长族名的开头；
/// - 只写了族名的前面一段："Maple Mono"，装的是 "Maple Mono NF CN"。带字号时拿去掉数字的
///   名字找。
///
/// 本地化的族名（"苹方-简"）对不上 `installed` 里的英文族名，不提示。
fn font_hint(name: &str, installed: &[String]) -> Option<String> {
    let mut name = name.trim();
    let mut sized = false;
    if let Some((rest, last)) = name.rsplit_once(' ')
        && last.parse::<f64>().is_ok_and(f64::is_finite)
    {
        name = rest.trim_end();
        sized = true;
    }
    if name.is_empty() {
        return None;
    }
    let mut longer: Vec<&str> = installed
        .iter()
        .map(String::as_str)
        .filter(|f| f.len() > name.len() && starts_with_words(f, name))
        .collect();
    let exact = installed.iter().any(|f| f.eq_ignore_ascii_case(name));
    let styled = installed.iter().any(|f| starts_with_words(name, f));
    if sized && (exact || (longer.is_empty() && styled)) {
        return Some(format!("Font names don't include a size; try \"{name}\""));
    }
    if longer.is_empty() {
        return None;
    }
    longer.sort_unstable_by_key(|f| (f.len(), *f));
    longer.dedup();
    let shown: Vec<String> = longer
        .iter()
        .take(MAX_HINTED_FAMILIES)
        .map(|f| format!("\"{f}\""))
        .collect();
    let more = longer.len().saturating_sub(MAX_HINTED_FAMILIES);
    let list = match more {
        0 => shown.join(", "),
        n => format!("{} and {n} more", shown.join(", ")),
    };
    Some(format!(
        "Installed families starting with \"{name}\": {list}"
    ))
}

/// `text` 是不是 `words` 本身，或者以 `words` 加空格开头，不分大小写（只比 ASCII）。
fn starts_with_words(text: &str, words: &str) -> bool {
    text.get(..words.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(words))
        && (text.len() == words.len() || text[words.len()..].starts_with(' '))
}

/// 已安装字体的族名，给 [`font_problems`] 猜写错的字体名用。只在有字体装不上时调，在后台
/// 线程上（[`Session::report_problems`]）。【实测】debug 构建，207 个族：先像渲染器那样建
/// `CoreTextFonts` 再第一次调，6.5–11.7 ms；没加载过字体的进程里第一次 0.8–2.7 s（机器很忙时
/// 量的）。kelp-b1 另外量到 42–54 ms。都可能超过一帧，所以不放在主线程。
fn installed_font_families() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        kelp_render::installed_font_families()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// 提示框里的说明：最多列 [`MAX_SHOWN_PROBLEMS`] 条，每条清理过（里面可能引用了文件内容）。
/// `closing` 另起一段，说明这些问题整体怎么处理的。
fn config_problem_detail(problems: &[String], closing: Option<&str>) -> String {
    let mut lines: Vec<String> = problems
        .iter()
        .take(MAX_SHOWN_PROBLEMS)
        .map(|p| crate::sanitize::clean(p, 300))
        .collect();
    if problems.len() > MAX_SHOWN_PROBLEMS {
        lines.push(format!("and {} more", problems.len() - MAX_SHOWN_PROBLEMS));
    }
    if let Some(closing) = closing.filter(|_| !problems.is_empty()) {
        lines.push(String::new());
        lines.push(closing.to_owned());
    }
    lines.join("\n")
}

const STARTUP_CLOSING: &str = "Kelp started with defaults where a setting could not be used.";
const KEPT_PREVIOUS: &str = "Kelp kept the previous settings.";

const SETTINGS_NOT_APPLIED: &str = "Kelp couldn't apply some settings.";

const MAX_SHOWN_PROBLEMS: usize = 8;
const NERD_FONT_MISSING: &str =
    "Some icons need a Nerd Font. Install one, or add one to font.fallback.";
/// Cmd+= / Cmd+- 每次改多少 pt。
const FONT_SIZE_STEP: f32 = 1.0;

/// 把新 tab `id` 放进 `tabs`，返回取工作目录的来源 tab。`after` 是 tab 右键菜单里被点的 tab
/// （New Tab、Duplicate Tab）：插在它右边，目录也从它取，不是活动 tab。⌘T 没有 `after`：插在
/// 活动 tab 右边，从开之前的活动 tab 取。第一个 tab 没有来源。
fn place_new_tab(tabs: &mut TabList, after: Option<TabId>, id: TabId) -> Option<TabId> {
    let source = after.or(tabs.active());
    match after {
        Some(after) => tabs.open_after(after, id),
        None => tabs.open(id),
    }
    source
}

/// tab 右键菜单的一项要做的事。都作用在被点的 tab 上，不是活动 tab。New Tab 和 Duplicate
/// tab 现在做的事一样（kelp-shell.md §10.6）：在被点的 tab 右边开新 tab，目录从它取。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabMenuAction {
    OpenAfter(TabId),
    Rename(TabId),
    Close(TabId),
    CloseOthers(TabId),
    /// Close Tabs to the Right（竖排时 below）。
    CloseAfter(TabId),
}

fn tab_menu_action(item: Item, clicked: TabId) -> Option<TabMenuAction> {
    Some(match item {
        Item::NewTab | Item::DuplicateTab => TabMenuAction::OpenAfter(clicked),
        Item::RenameTab => TabMenuAction::Rename(clicked),
        Item::CloseTab => TabMenuAction::Close(clicked),
        Item::CloseOtherTabs => TabMenuAction::CloseOthers(clicked),
        Item::CloseTabsAfter => TabMenuAction::CloseAfter(clicked),
        Item::Copy
        | Item::Paste
        | Item::SelectAll
        | Item::OpenLink
        | Item::CopyLink
        | Item::MoveTabsTop
        | Item::MoveTabsLeft
        | Item::MoveTabsRight
        | Item::MovePaneToNewTab => {
            return None;
        }
    })
}

/// 按键查过命令表以后怎么走（[`key_command`]）。
#[derive(Debug, PartialEq, Eq)]
enum KeyCommand {
    /// 交给 `Session::perform`。
    Perform(Action),
    /// 处理完了（或者吃掉），不交给程序。
    Done,
    /// 照普通按键交给内核编码。
    Encode,
}

/// 按键路径上的命令分发。Clear to Start 在这里直接做（`clear` 对活动 pane 清屏），不走
/// perform：其他平台的 Ctrl+Shift+K 在 alt screen 上内核不清屏（Ignored），按键照普通按键
/// 交给程序。macOS 上永远不交还（方案 A，见 perform 里 ClearToStart 的注释），⌘K 平时也
/// 走不到这里，菜单的 key equivalent 先吃掉了。
fn key_command(
    platform: Platform,
    dispatch: Dispatch,
    clear: impl FnOnce() -> Option<kelp_core::ClearOutcome>,
) -> KeyCommand {
    match dispatch {
        Dispatch::Run(Action::ClearToStart) => {
            let outcome = clear();
            if platform == Platform::Other && outcome == Some(kelp_core::ClearOutcome::Ignored) {
                KeyCommand::Encode
            } else {
                KeyCommand::Done
            }
        }
        Dispatch::Run(action) => KeyCommand::Perform(action),
        Dispatch::Swallow => KeyCommand::Done,
        Dispatch::Unbound => KeyCommand::Encode,
    }
}

/// 闪烁下一次要醒来的时刻：光标（`blinking`）和闪烁的字（`has_text`，上一帧画出来的）
/// 两个翻转时刻里较早的那个，只占一个定时器。`paused`：窗口被遮挡（看不见，也不画）或者
/// GPU 设备丢了（不再画）时不定时醒来；重新可见时那一帧会按当时的相位画，之后接着排。
fn blink_wake(
    blink: &crate::blink::Blink,
    blinking: bool,
    has_text: bool,
    paused: bool,
    now: Instant,
) -> Option<Instant> {
    if paused {
        return None;
    }
    let cursor = blink.next_change(blinking, now);
    let text = blink.next_text_change(has_text, now);
    cursor.into_iter().chain(text).min()
}

/// 新 tab（⌘T、New Tab、Duplicate Tab）的工作目录：来源 tab 的工作目录
/// （[`Pane::working_dir`]），没有来源（第一个 tab）或者都读不到时用主目录。主目录也不在时
/// 是 None（继承 Kelp 进程的）。
fn new_tab_cwd(
    source: Option<std::path::PathBuf>,
    home: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    source.or_else(|| home.filter(|p| p.is_dir()))
}

/// ⌘V 从剪贴板读到的内容（[`Session::paste`]）。Debug 里不带内容：可能是密码。
enum Clip {
    Text(String),
    Paths(Vec<PathBuf>),
    /// 有图片，到后台去读（[`Session::read_image_later`]）。
    Image,
    /// 这份剪贴板里的图片已经存过，是这个文件（[`paste::PasteStore::saved_for`]）。
    #[cfg(unix)]
    Saved(PathBuf),
}

/// 右键菜单是在哪里弹的（菜单项要作用在它上面，不一定是活动 tab）。
#[derive(Clone, Debug)]
enum ContextTarget {
    Tab(TabId),
    /// tab 栏的空白处。
    TabBar,
    /// 终端区域；`link` 是右键时指针下的链接。
    Grid {
        tab: TabId,
        link: Option<Arc<str>>,
    },
}

/// 就地改名原样提交了程序设的标题：不算起名字，否则之后程序再改标题就不跟着变了。
/// `prefill` 是预填的 `pane.title`，已经是 [`crate::tabbar::display_title`] 处理过的样子；
/// `name` 按存名字时的同一个函数处理后再比（`Pane::set_custom_title`），两边才一致。
fn keeps_program_title(custom: Option<&str>, prefill: &str, name: &str) -> bool {
    custom.is_none() && crate::tabbar::display_title(name) == prefill
}

/// 一次就地改名（[`Session::begin_rename`]）。
#[derive(Debug)]
struct Renaming {
    /// [`WindowEffect::BeginInlineEdit`] 的编号，结果按它认领。
    id: u64,
    tab: TabId,
    /// 预填的标题。编辑期间程序可能改了标题，原样提交算不算起名字要和它比（[`keeps_program_title`]）。
    prefill: String,
    /// 输入框叠在哪（标题的矩形）。标题挪了位置就提交。
    rect: Rect,
    /// 已经让前端提交了，结果还在路上：标题照样不画，不再提交一次。
    ending: bool,
}

/// `r` 整个在 `area`（tab 栏露出来的区域）里面。
fn visible_in(area: Rect, r: Rect) -> bool {
    r.x >= area.x && r.y >= area.y && r.x + r.w <= area.x + area.w && r.y + r.h <= area.y + area.h
}

/// tab 上的双击（重命名）、分隔线上的双击（等分）：同一个东西上两次按下，间隔不超过系统的
/// 双击间隔，中间没有点过别处。
#[derive(Debug)]
struct DoublePress<K> {
    last: Option<(K, Instant)>,
}

impl<K> Default for DoublePress<K> {
    fn default() -> Self {
        Self { last: None }
    }
}

impl<K: PartialEq> DoublePress<K> {
    /// 在 `key`（tab、分隔线）上按下，返回这次是不是双击。三击不算第二次双击。
    fn press(&mut self, key: K, now: Instant, interval: Duration) -> bool {
        let double = self
            .last
            .as_ref()
            .is_some_and(|(k, at)| *k == key && now.duration_since(*at) <= interval);
        self.last = if double { None } else { Some((key, now)) };
        double
    }

    /// 点了别处（终端、tab 栏空白、右键）。
    fn interrupt(&mut self) {
        self.last = None;
    }
}

/// 渲染要的醒来时间和其他定时取早的那个；都没有就只等事件。
fn next_wake(render: Option<Instant>, timers: Option<Instant>) -> Option<Instant> {
    render.into_iter().chain(timers).min()
}

/// 按下和松开都落在同一个 tab 的 × 上才关它。`released` 是松开时指针下那个 × 所属的 tab。
fn close_on_release(pressed: Option<TabId>, released: Option<TabId>) -> Option<TabId> {
    match (pressed, released) {
        (Some(p), Some(r)) if p == r => Some(p),
        _ => None,
    }
}

/// 渲染失败（surface 失效、超时）之后多久再画：前 3 次立即重试，之后 50 ms 起翻倍，最多 1 s。
/// 成功画出一帧就清零。
#[derive(Debug, Default)]
struct FrameRetry {
    failures: u32,
    at: Option<Instant>,
}

impl FrameRetry {
    const IMMEDIATE: u32 = 3;

    /// 记一次失败。返回 true 表示马上重画；false 表示等 `at()` 到了再画。
    fn failed(&mut self, now: Instant) -> bool {
        self.failures += 1;
        if self.failures <= Self::IMMEDIATE {
            self.at = None;
            return true;
        }
        let exp = (self.failures - Self::IMMEDIATE - 1).min(5);
        let delay = Duration::from_millis(50 << exp).min(Duration::from_secs(1));
        self.at = Some(now + delay);
        false
    }

    fn succeeded(&mut self) {
        self.failures = 0;
        self.at = None;
    }

    fn at(&self) -> Option<Instant> {
        self.at
    }

    /// 定时的重试到点了：清掉时间点，返回 true 表示该画了。
    fn take_due(&mut self, now: Instant) -> bool {
        if self.at.is_some_and(|t| t <= now) {
            self.at = None;
            true
        } else {
            false
        }
    }
}

/// 一个 tab 显示的东西的版本（[`Session::tab_key`]）：编号、焦点 pane、标题版本、状态。
type TabKey = (TabId, Option<PaneId>, u64, TabShown);

/// 上次发给原生 tab 栏的内容（[`Session::sync_native_chrome`]）。
#[derive(Debug, PartialEq)]
struct NativeTabsKey {
    tabs: Vec<TabKey>,
    active: Option<TabId>,
}

/// tab 栏上次构建时的输入，变了才重建。
#[derive(Debug, PartialEq)]
struct TabBarKey {
    tabs: Vec<TabKey>,
    active: usize,
    hovered: Option<Hit>,
    /// tab 栏的矩形和给红绿灯让出的起点。
    bar: (TabPlacement, Rect, f32, Option<Rect>),
    scroll: f32,
    /// 正在拖侧栏的分隔条（分隔线高亮）。
    resizing_sidebar: bool,
    /// 正在就地改名的 tab（不画它的标题）。
    renaming: Option<TabId>,
    /// 待收起（侧栏压暗、中间显示提示）。
    collapsing_sidebar: bool,
    /// 拖动中的 tab 和它现在画在哪里（其他 tab 的位置由它推出来）。
    drag: Option<(usize, Option<Rect>)>,
    /// 换主题时 UI 缓存不会自己失效，所以颜色也算在 key 里。
    colors: UiColors,
}

/// tab 上除了标题以外显示的东西（[`Session::tab_shown`]）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct TabShown {
    status: Option<TabStatus>,
    exited: bool,
    bypass: bool,
}

/// 整个网格区域的网格和矩形，以及是否有还没应用到 pane 的变化。拖动窗口时一轮事件里会来
/// 很多次 Resized，只记下最后一个，统一应用一次。分屏时每个 pane 的网格按它在布局里的矩形
/// 算，所以区域的矩形变了（网格没变）也算变化，pane 树改了布局也要 [`invalidate`](Self::invalidate)。
#[derive(Debug)]
struct GridState {
    current: GridSize,
    area: Rect,
    pending: bool,
}

impl GridState {
    fn new(grid: GridSize, area: Rect) -> Self {
        Self {
            current: grid,
            area,
            pending: false,
        }
    }

    fn current(&self) -> GridSize {
        self.current
    }

    fn update(&mut self, grid: GridSize, area: Rect) {
        if grid != self.current || area != self.area {
            self.current = grid;
            self.area = area;
            self.pending = true;
        }
    }

    /// 网格区域没变，但某个 tab 的布局变了（分屏、关 pane、拖分隔线、放大）。
    fn invalidate(&mut self) {
        self.pending = true;
    }

    /// 有待应用的网格就取走它，同一个变化只返回一次。
    fn take_pending(&mut self) -> Option<GridSize> {
        std::mem::take(&mut self.pending).then_some(self.current)
    }
}

impl View {
    /// 按现在的网格区域和格子大小重算整个区域的网格，返回它。变了的话下一帧 resize pane。
    fn sync_grid(&mut self) -> GridSize {
        let grid = self.renderer.grid_size_for(self.chrome.grid);
        self.grid.update(grid, self.chrome.grid);
        grid
    }

    /// 要画一帧（[`Session::redraw`]）：被遮挡、GPU 设备丢了时不画。返回要没要。
    fn request_frame(&self) -> bool {
        let wanted = !self.occluded && !self.gpu.lost();
        if wanted {
            self.frame_wanted.set(true);
        }
        wanted
    }
}

/// 活动 tab 里一个 pane 的几何：布局里的矩形（逻辑 pt）、第一个格子左上角在窗口里的物理
/// 像素、格子大小和网格（和 `apply_pending_grid` 按同一个矩形算）。鼠标按它换算格子。
#[derive(Debug, Clone, Copy)]
struct PaneGeom {
    id: PaneId,
    rect: Rect,
    origin: (u32, u32),
    cell: (u16, u16),
    grid: GridSize,
}

impl PaneGeom {
    fn new(w: &View, id: PaneId, rect: Rect) -> Self {
        let m = w.renderer.cell_metrics();
        PaneGeom {
            id,
            rect,
            origin: w.renderer.grid_origin_for(rect),
            cell: (m.cell_w, m.cell_h),
            grid: w.renderer.grid_size_for(rect),
        }
    }
}

/// 正在拖的分隔线。拖动期间 tab 的树不变（关 pane 时结束拖动，见 `close_pane`），编号一直有效。
#[derive(Debug, Clone, Copy)]
struct SplitDrag {
    tab: TabId,
    divider: DividerId,
    axis: Axis,
}

/// 分隔线上的箭头：左右排的 pane 之间是竖线，左右拖。
fn resize_cursor(axis: Axis) -> CursorShape {
    match axis {
        Axis::LeftRight => CursorShape::ColResize,
        Axis::TopBottom => CursorShape::RowResize,
    }
}

/// 用户看得到 tab 里的这个 pane：画出来了（放大时只有放大的那个）。
fn shown(tree: &PaneTree, id: PaneId) -> bool {
    !tree.zoomed() || tree.focused() == id
}

/// 分屏后一个 pane 至少要放下这么多列、行（splits.md §1）。
const MIN_PANE_COLUMNS: u16 = 10;
const MIN_PANE_ROWS: u16 = 3;
/// 分隔线的粗细（逻辑 pt，splits.md §3）。
const SPLIT_DIVIDER: f32 = 1.0;

/// ⌘⌃方向键挪分隔线一次挪一格（逻辑 pt）：左右挪一列宽，上下挪一行高。
fn divider_step(w: &View, dir: Direction) -> f32 {
    let m = w.renderer.cell_metrics();
    let cell = match dir {
        Direction::Left | Direction::Right => m.cell_w,
        Direction::Up | Direction::Down => m.cell_h,
    };
    (f64::from(cell) / w.scale) as f32
}

/// 窗口现在的 pane 布局参数：整个网格区域、分隔线和 pane 的最小尺寸。
fn layout_params(w: &View) -> LayoutParams {
    let m = w.renderer.cell_metrics();
    LayoutParams {
        area: w.chrome.grid,
        scale: w.scale as f32,
        divider: SPLIT_DIVIDER,
        min: pane_min((m.cell_w, m.cell_h), w.scale),
    }
}

/// pane 的最小尺寸（逻辑 pt）：[`MIN_PANE_COLUMNS`] 列 × [`MIN_PANE_ROWS`] 行加上两边的留白。
/// 按物理像素算，和 `Renderer::grid_size_for` 的取整一致：留白先四舍五入成整像素，所以
/// 布局给到这么大时一定放得下这么多格。
fn pane_min(cell: (u16, u16), scale: f64) -> (f32, f32) {
    let pad = (f64::from(kelp_render::DEFAULT_PADDING) * scale).round();
    let side =
        |count: u16, cell: u16| ((f64::from(count) * f64::from(cell) + 2.0 * pad) / scale) as f32;
    (side(MIN_PANE_COLUMNS, cell.0), side(MIN_PANE_ROWS, cell.1))
}

/// 读标题栏几何，拼出 [`chrome::layout`] 的输入。网格的最小宽度按现在的格子宽度算，
/// 换字体、字号之后 `relayout_if_changed` 会跟着重排。侧栏的宽度和折叠用 `sidebar`
/// （拖出来的、状态文件里的），不直接用配置的 `sidebar_width`。
fn chrome_input(
    titlebar: &TitlebarMetrics,
    scale: f64,
    renderer: &Renderer,
    config: &WindowConfig,
    sidebar: SidebarState,
) -> ChromeInput {
    let buttons = titlebar
        .buttons
        .map(|b| Rect::new(b.x as f32, b.y as f32, b.w as f32, b.h as f32));
    let window_rect = renderer.window_rect();
    let cell_w = f32::from(renderer.cell_metrics().cell_w) / scale as f32;
    let padding = kelp_render::DEFAULT_PADDING;
    ChromeInput {
        width: window_rect.w,
        height: window_rect.h,
        placement: config.tab_position,
        titlebar_height: titlebar.height as f32,
        fullscreen: titlebar.fullscreen,
        buttons,
        sidebar_width: sidebar.width,
        sidebar_collapsed: sidebar.collapsed,
        min_grid_width: chrome::MIN_GRID_COLUMNS * cell_w + 2.0 * padding,
    }
}

/// tab 栏和侧栏用的颜色（网格上方那一条不画底色，见 `tabbar::build`）：窗口失焦时底色换成
/// `chrome_inactive_bg`，像原生
/// 标题栏那样降低和内容区的反差：浅色主题变淡，深色主题变暗（kelp-shell.md §8.5）。tab 的
/// 文字颜色不变。玻璃侧栏（`glass`）不画底色，失焦时的样子由玻璃自己处理。
fn chrome_colors(ui: &UiColors, focused: bool, glass: bool) -> UiColors {
    let mut colors = ui.clone();
    if glass {
        colors.tab_bar_bg.a = 0;
    } else if !focused {
        colors.tab_bar_bg = ui.chrome_inactive_bg;
    }
    colors
}

/// 侧栏一帧最多移多远（逻辑 pt）：滑动是三次 ease-out，起点的速度是平均速度的 3 倍；侧栏最宽
/// [`chrome::MAX_SIDEBAR`]（400），一次滑完 [`crate::sidebar_anim::DURATION`]（200 ms），60 Hz 时一帧
/// 最多 3 × 400 ÷ 12 = 100。拖分隔条跟着指针，一般比这慢。
const GLASS_MARGIN: f32 = 100.0;

/// 玻璃侧栏的 frame（kelp-render.md §7.7）。背景不透明时往网格那一侧多伸出 [`GLASS_MARGIN`]：玻璃的
/// frame 随 CA 事务生效，Metal 帧自己 present，两者差一帧时侧栏的洞下面也还有玻璃；多出来的那段
/// 被不透明的网格盖住，看不见。背景透明时网格透得出下面，不伸。
fn glass_frame(strip: Rect, placement: TabPlacement, opaque: bool) -> Rect {
    if !opaque {
        return strip;
    }
    match placement {
        TabPlacement::Left => Rect {
            w: strip.w + GLASS_MARGIN,
            ..strip
        },
        TabPlacement::Right => Rect {
            x: strip.x - GLASS_MARGIN,
            w: strip.w + GLASS_MARGIN,
            ..strip
        },
        TabPlacement::Top => strip,
    }
}

/// 窗口背景色用终端背景色：live resize 时露出来的边缘不闪白（kelp-shell.md §2.6）。不透明度用渲染器
/// 实际画出来的（kelp-render.md §7.6）。
/// 窗口背景和上次发的不同时才发。一帧之内 0.5 → 1 → 0.5 时 1 还没发出去（等着晚一帧切），
/// 回到 0.5 不用再发一次。
fn send_background(effects: &mut EffectQueue, w: &mut View) {
    let now = background_of(&w.renderer);
    if now != w.sent_background {
        w.sent_background = now;
        effects.push_window(w.id, window_background(&w.renderer));
    }
}

fn window_background(renderer: &Renderer) -> WindowEffect {
    let (rgb, opacity) = background_of(renderer);
    WindowEffect::SetBackground { rgb, opacity }
}

/// 窗口背景的颜色和不透明度。
fn background_of(renderer: &Renderer) -> ([u8; 3], f32) {
    let bg = renderer.theme().terminal.bg;
    ([bg.r, bg.g, bg.b], renderer.background_alpha())
}

/// 上次露出活动 tab 之后，活动 tab、tab 数和布局都没变。
fn revealed(w: &View, count: usize, active: usize) -> bool {
    matches!(&w.tab_revealed, Some((a, c, chrome)) if (*a, *c) == (active, count) && *chrome == w.chrome)
}

/// 窗口的最小尺寸：网格至少 [`chrome::MIN_GRID_COLUMNS`] 列、[`chrome::MIN_GRID_ROWS`] 行，
/// 跟着现在的字号走。
fn min_window_size(w: &View) -> (f32, f32) {
    let scale = w.scale as f32;
    let cell_h = f32::from(w.renderer.cell_metrics().cell_h) / scale;
    let padding = kelp_render::DEFAULT_PADDING;
    let grid_h = chrome::MIN_GRID_ROWS * cell_h + 2.0 * padding;
    match w.chrome_mode {
        ChromeMode::Drawn => chrome::min_size(&w.chrome_input, grid_h),
        ChromeMode::Native => chrome::native_min_size(&w.chrome_input, grid_h),
    }
}

/// 按 `mode` 排窗口里的各区域：Native 时网格铺满 view。
fn layout_chrome(mode: ChromeMode, input: &ChromeInput) -> Chrome {
    match mode {
        ChromeMode::Drawn => chrome::layout(input),
        ChromeMode::Native => chrome::native_layout(input),
    }
}

fn tab_layout(w: &View, count: usize, active: usize) -> tabbar::Layout {
    tabbar::layout_for(&w.chrome, count, tab_scroll(w, count, active))
}

/// tab 栏现在的平移量。活动 tab、tab 数或布局变了还没同步（[`Session::sync_tab_scroll`]）时，
/// 按露出活动 tab 算，所以画出来的和点击时算的总是同一个布局。
fn tab_scroll(w: &View, count: usize, active: usize) -> f32 {
    if revealed(w, count, active) {
        w.tab_scroll
    } else {
        tabbar::reveal(&w.chrome, count, active, w.tab_scroll)
    }
}

/// 窗口内的物理像素坐标 → 视口里的格子。`origin` 是第一个格子的左上角。落在留白、
/// tab 栏或网格外面时返回 `None`。
fn cell_at(
    pos: (f64, f64),
    origin: (u32, u32),
    cell: (u16, u16),
    grid: GridSize,
) -> Option<ViewPoint> {
    let x = pos.0 - f64::from(origin.0);
    let y = pos.1 - f64::from(origin.1);
    if x < 0.0 || y < 0.0 || cell.0 == 0 || cell.1 == 0 {
        return None;
    }
    let col = (x / f64::from(cell.0)) as u32;
    let row = (y / f64::from(cell.1)) as u32;
    (col < u32::from(grid.cols) && row < u32::from(grid.rows)).then_some(ViewPoint {
        row: row as u16,
        col: col as u16,
    })
}

/// 网格中心的物理像素坐标（窗口坐标）：没有指针位置时的滚轮事件当作发生在这里。
fn grid_center_px(origin: (u32, u32), cell: (u16, u16), grid: GridSize) -> (f64, f64) {
    (
        f64::from(origin.0) + f64::from(cell.0) * f64::from(grid.cols) / 2.0,
        f64::from(origin.1) + f64::from(cell.1) * f64::from(grid.rows) / 2.0,
    )
}

/// 和 [`cell_at`] 一样，但指针在网格外（留白、窗口边上）时贴到最近的格子上；同时给出相对
/// 网格原点的物理像素（SGR-Pixels 用）。滚轮上报和拖动选区要一个落在网格里的点。
fn cell_clamped(
    pos: (f64, f64),
    origin: (u32, u32),
    cell: (u16, u16),
    grid: GridSize,
) -> (ViewPoint, (u32, u32)) {
    let x = (pos.0 - f64::from(origin.0)).max(0.0);
    let y = (pos.1 - f64::from(origin.1)).max(0.0);
    let index = |v: f64, size: u16, count: u16| {
        let i = if size == 0 { 0.0 } else { v / f64::from(size) };
        (i as u32).min(u32::from(count.saturating_sub(1))) as u16
    };
    (
        ViewPoint {
            row: index(y, cell.1, grid.rows),
            col: index(x, cell.0, grid.cols),
        },
        (x as u32, y as u32),
    )
}

/// Cmd+点击一个 OSC 8 链接时怎么处理。链接显示的文字和真实 URI 可以完全不同（显示成
/// https，实际指向 `file:///…/X.app`），所以只按真实 URI 判断。
#[derive(Debug, PartialEq, Eq)]
enum LinkAction {
    /// 不带 userinfo 的 http、https：直接交给浏览器。
    Open,
    /// 本机的 `file:` URI：只在 Finder 里显示，不打开，免得点一下就运行了 `.app` 或 `.command`。
    Reveal(std::path::PathBuf),
    /// 先弹确认框：其他合法的 scheme，或者 `https://github.com@evil.example/` 这种在 host 前面
    /// 塞了 userinfo、看起来像别的网站的地址。
    Confirm { scheme: String },
    /// 解析不了的 URI，或者别的机器上的 `file:`。
    Refuse,
}

fn link_action(uri: &str) -> LinkAction {
    let Some((scheme, rest)) = uri.split_once(':') else {
        return LinkAction::Refuse;
    };
    // RFC 3986：scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )
    let valid = scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    if !valid {
        return LinkAction::Refuse;
    }
    let scheme = scheme.to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" if authority(rest).is_none() => LinkAction::Refuse,
        // 没有 userinfo、`\`、非 ASCII 或百分号编码的 host，才直接打开。
        "http" | "https" if web_link_concern(rest).is_none() => LinkAction::Open,
        "file" => file_path(rest).map_or(LinkAction::Refuse, LinkAction::Reveal),
        _ => LinkAction::Confirm { scheme },
    }
}

/// `//` 之后、路径之前的部分。
#[derive(Debug, PartialEq, Eq)]
struct Authority<'a> {
    userinfo: Option<&'a str>,
    host: &'a str,
}

fn authority(rest: &str) -> Option<Authority<'_>> {
    let after = rest.strip_prefix("//")?;
    // 浏览器（WHATWG URL）把 http(s) 里的 `\` 当成 `/`，所以它也是 authority 的结束。
    let end = after.find(['/', '?', '#', '\\']).unwrap_or(after.len());
    let auth = &after[..end];
    // userinfo 和 host 用最后一个 @ 分开（RFC 3986 里 host 不能含 @）。
    let (userinfo, host) = match auth.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, auth),
    };
    (!host.is_empty()).then_some(Authority { userinfo, host })
}

/// RFC 3986 意义上的 authority 里出现了 `\`。`https://evil.example\@github.com/` 看起来是
/// github.com，浏览器却会去 evil.example。
fn authority_has_backslash(rest: &str) -> bool {
    rest.strip_prefix("//").is_some_and(|after| {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        after[..end].contains('\\')
    })
}

/// 不能直接打开的 http(s) 地址的原因。
fn web_link_concern(rest: &str) -> Option<&'static str> {
    let auth = authority(rest)?;
    if authority_has_backslash(rest) {
        Some("backslash")
    } else if auth.userinfo.is_some() {
        Some("userinfo")
    } else if !auth.host.is_ascii() || auth.host.contains('%') {
        Some("host")
    } else {
        None
    }
}

/// 给人看的 URI：去掉看不见的字符（bidi 控制符能把文字倒过来显示，零宽字符能藏东西），
/// 限制组合字符叠加，过长截断。
fn display_uri(uri: &str, max_chars: usize) -> String {
    crate::sanitize::clean(uri, max_chars)
}

/// 确认框的说明文字：scheme、host 各占一行（host 用 punycode 显示），然后是完整（清理过的）
/// URI，最后说明为什么要确认。
fn confirm_detail(uri: &str, scheme: &str) -> String {
    use crate::sanitize::display_host;

    let rest = uri.split_once(':').map_or("", |(_, rest)| rest);
    let auth = authority(rest);
    let host = auth.as_ref().map(|a| display_host(a.host));
    let mut lines = vec![format!("Scheme: {scheme}")];
    if let Some(host) = &host {
        lines.push(format!("Host: {}", display_uri(host, 120)));
    }
    lines.push(String::new());
    lines.push(display_uri(uri, 300));
    lines.push(String::new());
    let goes_to = host
        .as_deref()
        .map(|h| display_uri(h, 120))
        .unwrap_or_default();
    lines.push(match (web_link_concern(rest), &auth) {
        (Some("backslash"), _) => format!(
            "The address contains a backslash, which browsers read as a slash. This link goes to {goes_to}."
        ),
        (Some("userinfo"), Some(Authority { userinfo: Some(user), .. })) => format!(
            "The text before \"@\" ({}) is a user name, not the site. This link goes to {goes_to}.",
            display_uri(user, 80)
        ),
        (Some("host"), _) => format!(
            "The host name uses non-ASCII or encoded characters, which can imitate another site. It is shown above as {goes_to}."
        ),
        _ => format!("It will be handed to the app registered for \"{scheme}:\" links."),
    });
    lines.join("\n")
}

/// `file://[localhost]/path` 里的本机路径，百分号编码已解开。别的主机、相对路径、解码失败都返回 None。
fn file_path(rest: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;

    let after_slashes = rest.strip_prefix("//")?;
    let (host, path) = after_slashes.split_at(after_slashes.find('/')?);
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
        return None;
    }
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let bytes = percent_decode(path)?;
    if bytes.contains(&0) {
        return None;
    }
    Some(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(
        &bytes,
    )))
}

fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hi = (bytes.next()? as char).to_digit(16)?;
            let lo = (bytes.next()? as char).to_digit(16)?;
            out.push((hi * 16 + lo) as u8);
        } else {
            out.push(b);
        }
    }
    Some(out)
}

/// 要先问的（[`LinkAction::Confirm`]）问过以后再打开，其余的当场处理。
fn launch_link(uri: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    // 下面每种情况传给 open 的参数都以 scheme 或 `/` 开头，不会被当成命令行选项。
    let result = match link_action(uri) {
        LinkAction::Open => std::process::Command::new(opener).arg(uri).spawn(),
        LinkAction::Reveal(path) if cfg!(target_os = "macos") => std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn(),
        LinkAction::Reveal(_) => {
            warn!(
                "revealing file links is only supported on macOS: {}",
                crate::sanitize::uri_for_log(uri)
            );
            return;
        }
        // 调用方已经问过了（[`Session::open_link`]）。
        LinkAction::Confirm { .. } => std::process::Command::new(opener).arg(uri).spawn(),
        LinkAction::Refuse => {
            warn!(
                "refused to open link: {}",
                crate::sanitize::uri_for_log(uri)
            );
            return;
        }
    };
    if let Err(err) = result {
        warn!(
            "failed to open {}: {err}",
            crate::sanitize::uri_for_log(uri)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod frame_wake;

    const GRID: GridSize = GridSize {
        cols: 80,
        rows: 24,
        cell_width_px: 16,
        cell_height_px: 32,
    };

    #[test]
    fn grid_sits_below_the_tab_bar() {
        // macOS 27 的透明标题栏：tab 栏 32 pt，红绿灯在 x 9..69（kelp-shell.md §2.2）。
        let chrome = chrome::layout(&ChromeInput {
            width: 800.0,
            height: 600.0,
            placement: TabPlacement::Top,
            titlebar_height: 32.0,
            fullscreen: false,
            buttons: Some(Rect::new(9.0, 9.0, 60.0, 14.0)),
            sidebar_width: chrome::DEFAULT_SIDEBAR,
            sidebar_collapsed: false,
            min_grid_width: 0.0,
        });
        assert_eq!((chrome.grid.y, chrome.grid.h), (32.0, 568.0));
        // 2x 屏：tab 栏 32 逻辑像素 = 64 物理像素，再加 6 逻辑像素的留白（没有余量时）。
        let origin = (12, 64 + 12);
        // tab 栏里的点不落在任何格子上。
        assert_eq!(cell_at((100.0, 40.0), origin, (16, 32), GRID), None);
    }

    /// 复查发现：指针没动过时第一下滚动被丢掉；现在按网格中心算。
    #[test]
    fn wheel_without_a_pointer_lands_mid_grid() {
        let grid = GridSize {
            cols: 80,
            rows: 24,
            cell_width_px: 10,
            cell_height_px: 20,
        };
        let center = grid_center_px((12, 80), (10, 20), grid);
        assert_eq!(center, (412.0, 320.0));
        assert_eq!(
            cell_clamped(center, (12, 80), (10, 20), grid).0,
            ViewPoint { row: 12, col: 40 }
        );
    }

    #[test]
    fn cell_clamped_snaps_to_the_grid_edges() {
        let grid = GridSize {
            cols: 80,
            rows: 24,
            cell_width_px: 10,
            cell_height_px: 20,
        };
        let origin = (12, 80);
        let at = |x, y| cell_clamped((x, y), origin, (10, 20), grid).0;
        assert_eq!(at(12.0 + 25.0, 80.0 + 45.0), ViewPoint { row: 2, col: 2 });
        // 左上的留白和 tab 栏：第一个格子。
        assert_eq!(at(0.0, 0.0), ViewPoint { row: 0, col: 0 });
        // 窗口右下角以外：最后一个格子。
        assert_eq!(at(5000.0, 5000.0), ViewPoint { row: 23, col: 79 });
        assert_eq!(
            cell_clamped((22.0, 100.0), origin, (10, 20), grid).1,
            (10, 20)
        );
    }

    #[test]
    fn cell_at_maps_pixels_to_cells() {
        assert_eq!(
            cell_at((12.0, 12.0), (12, 12), (16, 32), GRID),
            Some(ViewPoint { row: 0, col: 0 })
        );
        assert_eq!(
            cell_at(
                (12.0 + 16.0 * 3.5, 12.0 + 32.0 * 2.0),
                (12, 12),
                (16, 32),
                GRID
            ),
            Some(ViewPoint { row: 2, col: 3 })
        );
        // 留白里、网格右边和下边之外都不算。
        assert_eq!(cell_at((5.0, 50.0), (12, 12), (16, 32), GRID), None);
        assert_eq!(
            cell_at((12.0 + 16.0 * 80.0, 50.0), (12, 12), (16, 32), GRID),
            None
        );
        assert_eq!(
            cell_at((50.0, 12.0 + 32.0 * 24.0), (12, 12), (16, 32), GRID),
            None
        );
    }

    #[test]
    fn inactive_windows_use_the_inactive_chrome_background() {
        let ui = Theme::light().ui;
        assert_eq!(chrome_colors(&ui, true, false), ui);
        let inactive = chrome_colors(&ui, false, false);
        assert_eq!(inactive.tab_bar_bg, ui.chrome_inactive_bg);
        assert_eq!(inactive.text, ui.text);
        assert_eq!(inactive.tab_active_bg, ui.tab_active_bg);
        // 玻璃侧栏不画底色，失焦时也不画；别的颜色不变
        for focused in [true, false] {
            let glass = chrome_colors(&ui, focused, true);
            assert_eq!(glass.tab_bar_bg.a, 0, "{focused}");
            assert_eq!(glass.text, ui.text);
            assert_eq!(glass.tab_active_bg, ui.tab_active_bg);
        }
    }

    /// 玻璃的 frame 只在背景不透明时往网格那一侧伸出余量；上方布局没有侧栏，原样返回。
    #[test]
    fn the_glass_reaches_toward_the_grid_only_when_opaque() {
        let strip = Rect::new(-20.0, 0.0, 240.0, 600.0);
        assert_eq!(
            glass_frame(strip, TabPlacement::Left, true),
            Rect::new(-20.0, 0.0, 240.0 + GLASS_MARGIN, 600.0)
        );
        assert_eq!(
            glass_frame(strip, TabPlacement::Right, true),
            Rect::new(-20.0 - GLASS_MARGIN, 0.0, 240.0 + GLASS_MARGIN, 600.0)
        );
        for placement in [TabPlacement::Left, TabPlacement::Right, TabPlacement::Top] {
            assert_eq!(glass_frame(strip, placement, false), strip, "{placement:?}");
        }
        assert_eq!(glass_frame(strip, TabPlacement::Top, true), strip);
    }

    #[test]
    fn config_problems_are_listed_cleaned_and_capped() {
        let problems: Vec<String> = (0..10).map(|i| format!("problem {i}\u{202E}")).collect();
        let detail = config_problem_detail(&problems, Some(STARTUP_CLOSING));
        assert!(detail.starts_with("problem 0\nproblem 1\n"), "{detail}");
        assert!(!detail.contains('\u{202E}'));
        assert!(!detail.contains("problem 8"));
        assert!(detail.contains("and 2 more"));
        assert!(detail.ends_with(STARTUP_CLOSING));
    }

    /// 结语另起一段；没有问题时不出现结语。
    #[test]
    fn the_closing_is_a_separate_paragraph() {
        let detail = config_problem_detail(&["bad".into()], Some(KEPT_PREVIOUS));
        assert_eq!(detail, format!("bad\n\n{KEPT_PREVIOUS}"));
        assert_eq!(config_problem_detail(&[], Some(KEPT_PREVIOUS)), "");
        assert_eq!(config_problem_detail(&["bad".into()], None), "bad");
    }

    fn problem_report(problems: &[&str], kind: ReportKind) -> ProblemReport {
        ProblemReport {
            problems: problems.iter().map(|p| p.to_string()).collect(),
            closing: None,
            kind,
        }
    }

    const AUTO: ReportKind = ReportKind::Reload { manual: false };
    const MANUAL: ReportKind = ReportKind::Reload { manual: true };

    /// 后台算完得晚的旧报告直接丢掉，最新的那次照常提示；同一次不会结束两次。
    #[test]
    fn a_superseded_report_is_dropped() {
        let mut notices = ProblemNotices::new(Vec::new());
        let old = notices.begin(AUTO).generation;
        let new = notices.begin(AUTO).generation;
        assert_eq!(
            notices.finish(old, problem_report(&["old"], AUTO), &[]),
            None
        );
        assert_eq!(
            notices.finish(new, problem_report(&["new"], AUTO), &[]),
            Some("new".to_owned())
        );
        assert_eq!(
            notices.finish(new, problem_report(&["new"], AUTO), &[]),
            None
        );
        // 被丢掉的那次没有记成报过。
        assert_eq!(notices.reported, ["new"]);
    }

    /// 启动报告还在后台时配置文件变了：启动时就有的问题照样提示，不因为"已经报过"被吞掉。
    #[test]
    fn a_startup_report_taken_over_by_a_reload_still_shows() {
        let mut notices = ProblemNotices::new(vec!["bad".to_owned()]);
        let _startup = notices.begin(ReportKind::Startup).generation;
        let reload = notices.begin(AUTO).generation;
        assert_eq!(
            notices.finish(reload, problem_report(&["bad"], AUTO), &[]),
            Some("bad".to_owned())
        );
        // 之后的自动重载按重载的规则：问题没变就不弹。
        let next = notices.begin(AUTO).generation;
        assert_eq!(
            notices.finish(next, problem_report(&["bad"], AUTO), &[]),
            None
        );
    }

    /// 手动 Reload 还在后台时又来了一次自动重载：仍按手动提示（问题没变也提示）。
    #[test]
    fn a_manual_reload_taken_over_by_an_automatic_one_still_shows() {
        let mut notices = ProblemNotices::new(vec!["bad".to_owned()]);
        let _manual = notices.begin(MANUAL).generation;
        let auto = notices.begin(AUTO).generation;
        assert_eq!(
            notices.finish(auto, problem_report(&["bad"], AUTO), &[]),
            Some("bad".to_owned())
        );
    }

    /// 报告在后台时系统换了明暗：结束时接上的是换过之后的主题问题，换明暗记下的不会被晚到的
    /// 结果盖掉。
    #[test]
    fn a_late_report_uses_the_theme_problems_of_its_finish() {
        let mut notices = ProblemNotices::new(Vec::new());
        let old_theme = vec!["theme light missing".to_owned()];
        let new_theme = vec!["theme dark missing".to_owned()];
        let generation = notices.begin(AUTO).generation;
        notices.replace_theme(&old_theme, &new_theme);
        notices.finish(generation, problem_report(&["font"], AUTO), &new_theme);
        assert_eq!(notices.reported, ["font", "theme dark missing"]);
        // 下次重载问题没变：不弹。
        let next = notices.begin(AUTO).generation;
        assert_eq!(
            notices.finish(next, problem_report(&["font"], AUTO), &new_theme),
            None
        );
    }

    /// 启动报告还没结束时来了一次没换字体的重载：启动时装不上的字体改用渲染器现在的，不丢。
    /// 自己带了字体问题的重载、不是取代启动报告的，都用自己的。
    #[test]
    fn a_reload_taking_over_startup_brings_the_current_missing_fonts() {
        let current = || vec!["No Such Font".to_owned()];
        let mut notices = ProblemNotices::new(Vec::new());
        let startup = notices.begin(ReportKind::Startup);
        assert!(!startup.takes_over_startup);
        assert_eq!(startup.missing_fonts(vec![], current), Vec::<String>::new());

        let reload = notices.begin(AUTO);
        assert!(reload.takes_over_startup);
        assert_eq!(reload.missing_fonts(vec![], current), ["No Such Font"]);
        let own = vec!["Other Font".to_owned()];
        assert_eq!(reload.missing_fonts(own.clone(), current), own);
        // 又被一次重载取代：仍然带上。
        let again = notices.begin(AUTO);
        assert!(again.takes_over_startup);
        notices.finish(again.generation, problem_report(&[], AUTO), &[]);
        // 启动报告结束以后的重载按自己的。
        let later = notices.begin(AUTO);
        assert!(!later.takes_over_startup);
        assert_eq!(later.missing_fonts(vec![], current), Vec::<String>::new());
    }

    /// 取代了启动报告的重载：按启动的规则提示，但截断按重载（启动时读配置已经截过，重载的
    /// 问题只在这里截）。
    #[test]
    fn a_reload_taking_over_startup_is_capped_like_a_reload() {
        let many: Vec<String> = (0..30).map(|i| format!("problem {i}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let mut notices = ProblemNotices::new(Vec::new());
        notices.begin(ReportKind::Startup);
        let reload = notices.begin(AUTO).generation;
        let detail = notices
            .finish(reload, problem_report(&many, AUTO), &[])
            .unwrap();
        // 截到 16 条（15 条加 "and 15 more problems"），提示里显示 8 条，再说还有 8 条。
        assert!(detail.ends_with("\nand 8 more"), "{detail}");
    }

    /// 没有待结束的报告时系统换了明暗：报过的问题里换掉主题那部分，之后问题没变的自动
    /// 重载不弹。
    #[test]
    fn an_appearance_change_between_reports_keeps_quiet_reloads_quiet() {
        let light = vec!["theme light missing".to_owned()];
        let dark = vec!["theme dark missing".to_owned()];
        let mut notices = ProblemNotices::new(Vec::new());
        let first = notices.begin(AUTO).generation;
        assert_eq!(
            notices.finish(first, problem_report(&["font"], AUTO), &light),
            Some("font\ntheme light missing".to_owned())
        );
        notices.replace_theme(&light, &dark);
        assert_eq!(notices.reported, ["font", "theme dark missing"]);
        let next = notices.begin(AUTO).generation;
        assert_eq!(
            notices.finish(next, problem_report(&["font"], AUTO), &dark),
            None
        );
    }

    /// 起不了后台线程：不猜名，照样把装不上的字体报上去；起得来时交给线程，这里不结束报告。
    #[test]
    fn font_problems_are_reported_without_the_thread_too() {
        let missing = vec!["No Such Font 13".to_owned()];
        let report = problem_report(&["bad"], ReportKind::Startup);
        let failed = with_font_problems(
            report.clone(),
            missing.clone(),
            missing[0].clone(),
            Vec::new,
            |_job| Err(std::io::Error::other("no threads")),
        )
        .unwrap();
        assert_eq!(
            failed.problems,
            ["bad", "Font not found: No Such Font 13, using Menlo"]
        );
        let mut handed = None;
        let started = with_font_problems(report, missing, "x".into(), Vec::new, |job| {
            handed = Some(job);
            Ok(())
        });
        assert!(started.is_none());
        assert!(handed.is_some());
    }

    /// 后台线程上的那份活：列已安装的字体用来猜名；列字体时 panic 不能把报告丢掉，退回不带
    /// 猜名的说明（`with_font_problems` 里的 catch_unwind）。
    #[test]
    fn the_font_job_hints_and_survives_a_panicking_font_list() {
        let missing = vec!["Menlo 13".to_owned()];
        let report = problem_report(&["bad"], ReportKind::Startup);
        let job = |installed: fn() -> Vec<String>| {
            let mut handed = None;
            let started = with_font_problems(
                report.clone(),
                missing.clone(),
                "Menlo 13".into(),
                installed,
                |job| {
                    handed = Some(job);
                    Ok(())
                },
            );
            assert!(started.is_none());
            handed.expect("handed to the thread")()
        };
        let menlo = || vec!["Menlo".to_owned()];
        assert_eq!(
            job(menlo).problems,
            [
                "bad",
                "Font not found: Menlo 13, using Menlo. Font names don't include a size; try \"Menlo\""
            ]
        );
        let panics = || -> Vec<String> { panic!("listing fonts failed") };
        assert_eq!(
            job(panics).problems,
            ["bad", "Font not found: Menlo 13, using Menlo"]
        );
    }

    /// 配置里写了没装的字体：主字体说明改用了 Menlo，回退列表里的说明跳过了。
    #[test]
    fn missing_fonts_become_problems() {
        let none = Vec::new;
        let missing = ["maple mono nf cn".to_owned(), "No Such Symbols".to_owned()];
        assert_eq!(
            font_problems(&missing, "Maple Mono NF CN", none),
            [
                "Font not found: maple mono nf cn, using Menlo",
                "Fallback font not found: No Such Symbols, skipped"
            ]
        );
        // 没有字体装不上时不去列已安装的字体。
        let unused = || -> Vec<String> { panic!("listed installed fonts") };
        assert!(font_problems(&[], "Menlo", unused).is_empty());
        // 复查发现：同一个字体既是 family 又在回退列表里，只有第一条说改用 Menlo。
        let twice = ["Maple".to_owned(), "maple".to_owned()];
        assert_eq!(
            font_problems(&twice, "Maple", none),
            [
                "Font not found: Maple, using Menlo",
                "Fallback font not found: maple, skipped"
            ]
        );
        // 只缺字体时也有内容可显示。
        let detail = config_problem_detail(
            &font_problems(&missing[1..], "Menlo", none),
            Some(STARTUP_CLOSING),
        );
        assert!(
            detail.starts_with("Fallback font not found: No Such Symbols"),
            "{detail}"
        );
    }

    /// 找不到的字体名带字号、只写了族名前面一段时，提示接在说明后面；主字体和回退字体都有。
    #[test]
    fn missing_fonts_get_hints() {
        let installed = || {
            [
                "Menlo",
                "Maple Mono NF CN",
                "Maple Mono NF",
                "PingFang SC",
                "Maple Mono NF",
            ]
            .map(String::from)
            .to_vec()
        };
        let missing = [
            "Maple Mono NF CN Medium 13".to_owned(),
            "maple mono".to_owned(),
            "苹方-简".to_owned(),
        ];
        assert_eq!(
            font_problems(&missing, "Maple Mono NF CN Medium 13", installed),
            [
                "Font not found: Maple Mono NF CN Medium 13, using Menlo. \
                 Font names don't include a size; try \"Maple Mono NF CN Medium\"",
                "Fallback font not found: maple mono, skipped. \
                 Installed families starting with \"maple mono\": \"Maple Mono NF\", \"Maple Mono NF CN\"",
                "Fallback font not found: 苹方-简, skipped",
            ]
        );
    }

    #[test]
    fn font_hints() {
        let installed: Vec<String> = [
            "Menlo",
            "Maple Mono",
            "Maple Mono NF CN",
            "Maple Mono NF",
            "Maple Mono CN",
            "Maple Mono Normal NF",
            "MapleMonoX",
            "PingFang SC",
        ]
        .map(String::from)
        .to_vec();
        let hint = |name| font_hint(name, &installed);
        let size = |rest| Some(format!("Font names don't include a size; try \"{rest}\""));
        let starting = |name, list| {
            Some(format!(
                "Installed families starting with \"{name}\": {list}"
            ))
        };
        // 带字号：去掉后是族名，或者族名加字重，才建议去掉字号。
        assert_eq!(hint("Menlo 13"), size("Menlo"));
        assert_eq!(hint("menlo 13"), size("menlo"));
        assert_eq!(
            hint("Maple Mono NF CN Medium 12.5"),
            size("Maple Mono NF CN Medium")
        );
        assert_eq!(hint(" Menlo  13 "), size("Menlo"));
        // 族名本身装了，哪怕还有更长的族名以它开头。
        assert_eq!(hint("Maple Mono NF 13"), size("Maple Mono NF"));
        // 去掉字号后没装：按前缀找；什么也找不到就不提示。
        assert_eq!(
            hint("Maple Mono Normal 13"),
            starting("Maple Mono Normal", "\"Maple Mono Normal NF\"")
        );
        assert_eq!(hint("PingFang 13"), starting("PingFang", "\"PingFang SC\""));
        assert_eq!(hint("Monaco 13"), None);
        assert_eq!(hint("Maple Mo 13"), None);
        // 只有数字，或者结尾不是数字，都不算带字号。
        assert_eq!(hint("13"), None);
        assert_eq!(hint("Foo inf"), None);
        assert_eq!(hint("Foo 13pt"), None);
        // 前缀：按词对齐，不分大小写，短的在前，最多列 3 个。
        assert_eq!(
            hint("maple mono nf"),
            starting("maple mono nf", "\"Maple Mono NF CN\"")
        );
        assert_eq!(
            hint("Maple"),
            starting(
                "Maple",
                "\"Maple Mono\", \"Maple Mono CN\", \"Maple Mono NF\" and 2 more"
            )
        );
        assert_eq!(hint("Maple Mo"), None);
        assert_eq!(hint("Ping"), None);
        assert_eq!(hint("苹方-简"), None);
        assert_eq!(hint("SF Mono"), None);
        assert_eq!(hint(""), None);
        assert_eq!(hint("Maple Mono NF CN Medium"), None);
    }

    /// 接线：提示用的是系统里真实的已安装列表（kelp-render 用 CoreText 列）。列表是空的话，
    /// 下面两条都不会有提示。
    #[cfg(target_os = "macos")]
    #[test]
    fn hints_use_the_installed_fonts() {
        let problems = font_problems(
            &["Menlo 13".to_owned(), "PingFang".to_owned()],
            "Menlo 13",
            installed_font_families,
        );
        assert_eq!(
            problems[0],
            "Font not found: Menlo 13, using Menlo. Font names don't include a size; try \"Menlo\""
        );
        assert!(
            problems[1].contains("Installed families starting with \"PingFang\": \"PingFang "),
            "{problems:?}"
        );
    }

    #[test]
    fn confirming_the_program_title_unchanged_is_not_a_rename() {
        assert!(keeps_program_title(None, "vim", "vim"));
        assert!(!keeps_program_title(None, "vim", "editor"));
        assert!(!keeps_program_title(None, "vim", ""));
        // 两头多敲了空格、带着 agent 的状态字形或看不见的字符，存下来也是 "vim"，算原样确认。
        assert!(keeps_program_title(None, "vim", "  vim "));
        assert!(keeps_program_title(None, "vim", "✳ vim"));
        assert!(keeps_program_title(None, "vim", "v\u{200B}im"));
        // 已经起过名字：原样确认就是保留这个名字，清空才恢复。
        assert!(!keeps_program_title(Some("editor"), "editor", "editor"));
    }

    /// 编辑期间程序把标题从 vim 改成了 bash：原样提交预填的 vim 不是起名字。接线见
    /// `renaming_keeps_the_program_title_when_unchanged`。
    #[test]
    fn keeps_program_title_compares_with_the_prefill() {
        assert!(keeps_program_title(None, "vim", "vim"));
        assert!(!keeps_program_title(None, "vim", "bash"));
    }

    #[test]
    fn a_double_click_is_two_presses_on_one_tab_with_nothing_between() {
        let mut ids = TabIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let gap = ms(500);
        let mut p = DoublePress::default();
        assert!(!p.press(a, t0, gap));
        assert!(p.press(a, t0 + ms(200), gap));
        // 三击不算第二次双击
        assert!(!p.press(a, t0 + ms(300), gap));
        // 换了 tab
        let mut p = DoublePress::default();
        p.press(a, t0, gap);
        assert!(!p.press(b, t0 + ms(100), gap));
        // 太慢
        let mut p = DoublePress::default();
        p.press(a, t0, gap);
        assert!(!p.press(a, t0 + ms(600), gap));
        // A、终端、A
        let mut p = DoublePress::default();
        p.press(a, t0, gap);
        p.interrupt();
        assert!(!p.press(a, t0 + ms(200), gap));
    }

    #[test]
    fn paste_prompts_use_the_agreed_copy() {
        use kelp_core::PasteRisk;
        assert_eq!(
            paste_prompt(PasteRisk::MultipleLines),
            (
                "Paste multiple lines?",
                "The shell may run each line as a command."
            )
        );
        assert_eq!(
            paste_prompt(PasteRisk::ControlCharacters),
            (
                "Paste text with control characters?",
                "The text contains characters a program could treat as commands or that change how it looks."
            )
        );
    }

    /// 确认期间切走或关掉了 tab：都不粘。上一次 sheet 迟到的结果由 dialog 按 id 丢掉。
    #[test]
    fn a_confirmed_paste_only_goes_to_the_tab_it_was_for() {
        let mut ids = TabIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        assert!(paste_applies(a, &Answer::Confirm, Some(a)));
        assert!(!paste_applies(a, &Answer::Cancel, Some(a)), "cancelled");
        assert!(
            !paste_applies(a, &Answer::Confirm, Some(b)),
            "switched away"
        );
        assert!(!paste_applies(a, &Answer::Confirm, None), "closed");
    }

    /// 复查要求：窗口被遮挡、GPU 丢了时光标闪烁不定时唤醒。
    #[test]
    fn blinking_does_not_wake_a_paused_window() {
        let now = Instant::now();
        let blink = crate::blink::Blink::new(true, now);
        assert!(blink_wake(&blink, true, false, false, now).is_some());
        assert_eq!(blink_wake(&blink, true, true, true, now), None, "occluded");
        assert_eq!(blink_wake(&blink, false, false, false, now), None, "steady");
    }

    #[test]
    fn the_tab_menu_takes_the_directory_from_the_clicked_tab() {
        // 第一个 tab：没有来源。
        let mut ids = TabIds::default();
        let mut first = TabList::default();
        assert_eq!(place_new_tab(&mut first, None, ids.alloc()), None);
        // A、B、C 三个 tab，活动的是 A。
        let [a, b, c] = [ids.alloc(), ids.alloc(), ids.alloc()];
        let three = || {
            let mut tabs = TabList::default();
            for id in [a, b, c] {
                tabs.open(id);
            }
            tabs.select_index(0);
            (tabs, [a, b, c])
        };
        let (mut tabs, [a, b, c]) = three();
        assert_eq!(tabs.active(), Some(a));
        // 在非活动的 B 上右键选 New Tab 或 Duplicate Tab：插在 B 右边，从 B 取，不是活动的 A。
        for item in [Item::NewTab, Item::DuplicateTab] {
            let Some(TabMenuAction::OpenAfter(after)) = tab_menu_action(item, b) else {
                panic!("{item:?} does not open a tab");
            };
            let (mut tabs, _) = three();
            let new = ids.alloc();
            let source = place_new_tab(&mut tabs, Some(after), new);
            assert_eq!(source, Some(b), "{item:?}");
            let order: Vec<TabId> = tabs.iter().collect();
            assert_eq!(order, [a, b, new, c], "{item:?}");
        }
        // ⌘T：插在活动 tab 右边，从活动 tab 取。
        let new = ids.alloc();
        let source = place_new_tab(&mut tabs, None, new);
        assert_eq!(source, Some(a));
        assert_eq!(tabs.iter().collect::<Vec<_>>(), [a, new, b, c]);
    }

    #[test]
    fn the_tab_menu_acts_on_the_clicked_tab() {
        let b = TabIds::default().alloc();
        assert_eq!(
            tab_menu_action(Item::RenameTab, b),
            Some(TabMenuAction::Rename(b))
        );
        assert_eq!(
            tab_menu_action(Item::CloseTab, b),
            Some(TabMenuAction::Close(b))
        );
        assert_eq!(
            tab_menu_action(Item::CloseOtherTabs, b),
            Some(TabMenuAction::CloseOthers(b))
        );
        assert_eq!(
            tab_menu_action(Item::CloseTabsAfter, b),
            Some(TabMenuAction::CloseAfter(b))
        );
        // 终端区域的几项，和不看被点的 tab 的挪 tab 栏
        for grid_only in [
            Item::Copy,
            Item::Paste,
            Item::SelectAll,
            Item::OpenLink,
            Item::CopyLink,
            Item::MoveTabsTop,
            Item::MoveTabsLeft,
            Item::MoveTabsRight,
        ] {
            assert_eq!(tab_menu_action(grid_only, b), None, "{grid_only:?}");
        }
    }

    /// 按键路径：Clear to Start 当场清屏；只有其他平台、alt screen 上没清（Ignored）时把键
    /// 交还给程序。macOS 上不交还，清了或者没有 pane 也不交还。别的命令不碰清屏。
    #[test]
    fn clear_to_start_hands_the_key_back_only_off_mac_when_ignored() {
        use kelp_core::ClearOutcome::{self, Cleared, ClearedAtPrompt, Ignored};
        let run = |platform, outcome: Option<ClearOutcome>| {
            let mut cleared = 0;
            let route = key_command(platform, Dispatch::Run(Action::ClearToStart), || {
                cleared += 1;
                outcome
            });
            assert_eq!(cleared, 1, "{platform:?} {outcome:?} must clear once");
            route
        };
        assert_eq!(run(Platform::Other, Some(Ignored)), KeyCommand::Encode);
        for outcome in [Some(Cleared), Some(ClearedAtPrompt), None] {
            assert_eq!(
                run(Platform::Other, outcome),
                KeyCommand::Done,
                "{outcome:?}"
            );
        }
        for outcome in [Some(Ignored), Some(Cleared), Some(ClearedAtPrompt), None] {
            assert_eq!(run(Platform::Mac, outcome), KeyCommand::Done, "{outcome:?}");
        }
        let untouched = || -> Option<ClearOutcome> { panic!("only Clear to Start clears") };
        for platform in [Platform::Mac, Platform::Other] {
            assert_eq!(
                key_command(platform, Dispatch::Run(Action::Copy), untouched),
                KeyCommand::Perform(Action::Copy)
            );
            assert_eq!(
                key_command(platform, Dispatch::Swallow, untouched),
                KeyCommand::Done
            );
            assert_eq!(
                key_command(platform, Dispatch::Unbound, untouched),
                KeyCommand::Encode
            );
        }
    }

    /// SGR 5：光标和文字共用一个醒来时间，取两个翻转时刻里较早的那个。光标的相位随输入
    /// 归零，文字的按固定时钟走，所以两者错开时一个周期醒两次。
    #[test]
    fn blinking_text_and_cursor_share_the_earlier_wake() {
        let t = Instant::now();
        let mut blink = crate::blink::Blink::new(true, t);
        let ms = Duration::from_millis;
        // 300 ms 时有输入：光标下次在 800 ms 翻转，文字在 500 ms。
        blink.activity(t + ms(300));
        let now = t + ms(300);
        assert_eq!(
            blink_wake(&blink, true, true, false, now),
            Some(t + ms(500))
        );
        assert_eq!(
            blink_wake(&blink, true, false, false, now),
            Some(t + ms(800)),
            "cursor only"
        );
        assert_eq!(
            blink_wake(&blink, false, true, false, now),
            Some(t + ms(500)),
            "text only"
        );
        let now = t + ms(600);
        assert_eq!(
            blink_wake(&blink, true, true, false, now),
            Some(t + ms(800))
        );
        // 只有闪烁的字：光标不闪也照样醒；被遮挡、GPU 丢了时不醒。
        assert_eq!(blink_wake(&blink, false, true, true, now), None, "paused");
        // 失焦：文字停在亮，不为它醒来。
        blink.set_focused(false, now);
        assert_eq!(
            blink_wake(&blink, false, true, false, now),
            None,
            "unfocused"
        );
    }

    #[test]
    fn new_tabs_open_in_the_source_tab_directory_or_home() {
        let source = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let (s, h) = (Some(source.path().to_owned()), Some(home.path().to_owned()));
        assert_eq!(new_tab_cwd(s.clone(), h.clone()), s);
        // 来源 tab 各级都读不到，或者第一个 tab（没有来源）：主目录。
        assert_eq!(new_tab_cwd(None, h.clone()), h);
        assert_eq!(
            new_tab_cwd(None, Some(home.path().join("gone"))),
            None,
            "no home either"
        );
    }

    #[test]
    fn agent_wakes_are_kept_even_without_animation() {
        let now = Instant::now();
        let soon = now + Duration::from_millis(300);
        let later = now + Duration::from_secs(1);
        assert_eq!(next_wake(None, None), None);
        assert_eq!(next_wake(None, Some(soon)), Some(soon));
        assert_eq!(next_wake(Some(later), Some(soon)), Some(soon));
        assert_eq!(next_wake(Some(soon), Some(later)), Some(soon));
    }

    #[test]
    fn close_needs_press_and_release_on_the_same_close_button() {
        let mut ids = TabIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        assert_eq!(close_on_release(Some(a), Some(a)), Some(a));
        // 双击：第二次按下前 tab 已经少了一个，松开落在别的 tab 的 × 上。
        assert_eq!(close_on_release(Some(a), Some(b)), None);
        // 拖出去再松开、或者根本没在 × 上按下。
        assert_eq!(close_on_release(Some(a), None), None);
        assert_eq!(close_on_release(None, Some(b)), None);

        // 按下和松开之间 a 前面的 tab 被关掉了：下标变了，但 TabId 还认得出是同一个 tab。
        let mut tabs = TabList::default();
        let (first, second) = (ids.alloc(), ids.alloc());
        tabs.open(first);
        tabs.open(second);
        let pressed = tabs.get(1);
        assert_eq!(pressed, Some(second));
        tabs.close(first);
        assert_eq!(close_on_release(pressed, tabs.get(0)), Some(second));
    }

    #[test]
    fn failed_frames_retry_immediately_then_back_off() {
        let mut retry = FrameRetry::default();
        let now = Instant::now();
        assert!(retry.failed(now));
        assert!(retry.failed(now));
        assert!(retry.failed(now));
        assert!(!retry.failed(now));
        assert_eq!(retry.at(), Some(now + Duration::from_millis(50)));
        assert!(!retry.failed(now));
        assert_eq!(retry.at(), Some(now + Duration::from_millis(100)));
        for _ in 0..20 {
            retry.failed(now);
        }
        assert_eq!(retry.at(), Some(now + Duration::from_secs(1)), "capped");
        assert!(!retry.take_due(now));
        assert!(retry.take_due(now + Duration::from_secs(1)));
        assert_eq!(retry.at(), None);
        retry.succeeded();
        assert!(retry.failed(now), "reset after a presented frame");
    }

    #[test]
    fn skipped_frames_that_lost_their_present_are_retried() {
        let stats = kelp_render::PaneStats::default();
        assert!(needs_another_frame(FrameOutcome::NeedsRedraw(stats)));
        assert!(needs_another_frame(FrameOutcome::Skipped(
            SkipReason::Reconfigured
        )));
        assert!(needs_another_frame(FrameOutcome::Skipped(
            SkipReason::Timeout
        )));
        assert!(!needs_another_frame(FrameOutcome::Skipped(
            SkipReason::Occluded
        )));
        assert!(!needs_another_frame(FrameOutcome::Skipped(
            SkipReason::SyncHeld
        )));
        assert!(!needs_another_frame(FrameOutcome::Presented(stats)));
    }

    #[test]
    fn grid_changes_coalesce_and_apply_once() {
        let area = Rect::new(0.0, 0.0, 800.0, 600.0);
        let mut grid = GridState::new(GRID, area);
        grid.update(GRID, area);
        assert_eq!(grid.take_pending(), None, "same size is not a change");
        grid.update(GridSize { cols: 100, ..GRID }, area);
        grid.update(GridSize { cols: 120, ..GRID }, area);
        assert_eq!(grid.take_pending(), Some(GridSize { cols: 120, ..GRID }));
        assert_eq!(grid.take_pending(), None, "applied once");
        assert_eq!(grid.current().cols, 120);
        // 分屏的 pane 按区域的矩形分：网格没变、矩形变了也要重排
        grid.update(GridSize { cols: 120, ..GRID }, Rect { w: 803.0, ..area });
        assert!(grid.take_pending().is_some());
        grid.invalidate();
        assert!(grid.take_pending().is_some(), "a changed pane tree");
        assert_eq!(grid.take_pending(), None);
    }

    #[test]
    fn web_links_with_userinfo_need_confirmation() {
        assert_eq!(
            link_action("https://github.com@evil.example/login"),
            LinkAction::Confirm {
                scheme: "https".into()
            }
        );
        assert_eq!(
            authority("//github.com@evil.example/x"),
            Some(Authority {
                userinfo: Some("github.com"),
                host: "evil.example"
            })
        );
        assert_eq!(link_action("https:///nohost"), LinkAction::Refuse);
        let detail = confirm_detail("https://github.com@evil.example/login", "https");
        assert!(
            detail.starts_with("Scheme: https\nHost: evil.example\n"),
            "{detail}"
        );
        assert!(detail.contains("goes to evil.example"), "{detail}");
    }

    #[test]
    fn backslash_and_non_ascii_hosts_need_confirmation() {
        // 看起来是 github.com，浏览器却去 evil.example。
        let tricky = "https://evil.example\\@github.com/";
        assert_eq!(
            link_action(tricky),
            LinkAction::Confirm {
                scheme: "https".into()
            }
        );
        let detail = confirm_detail(tricky, "https");
        assert!(detail.contains("Host: evil.example\n"), "{detail}");
        assert!(detail.contains("backslash"), "{detail}");
        // 西里尔字母 а 冒充 apple.com：显示 punycode，并且要确认。
        let homograph = "https://\u{0430}pple.com/";
        assert_eq!(
            link_action(homograph),
            LinkAction::Confirm {
                scheme: "https".into()
            }
        );
        assert!(confirm_detail(homograph, "https").contains("Host: xn--pple-43d.com"));
        assert_eq!(
            link_action("https://ex%61mple.com/"),
            LinkAction::Confirm {
                scheme: "https".into()
            }
        );
        // 路径里的反斜杠和非 ASCII 不影响 host。
        assert_eq!(
            link_action("https://example.com/a\\b/中文"),
            LinkAction::Open
        );
    }

    #[test]
    fn displayed_uri_drops_bidi_and_control_characters() {
        // U+202E 能把后面的文字倒过来显示，让 "exe.txt" 看起来像 "txt.exe"。
        let tricky = "https://example.com/\u{202E}gpj.exe\u{2066}\u{2028}\n\u{7}x";
        assert_eq!(display_uri(tricky, 300), "https://example.com/gpj.exex");
        let long = format!("https://example.com/{}", "a".repeat(500));
        let shown = display_uri(&long, 300);
        assert_eq!(shown.chars().count(), 301);
        assert!(shown.ends_with('…'));
        let detail = confirm_detail("mailto:a@b.c\u{202E}", "mailto");
        assert!(!detail.contains('\u{202E}'));
        assert!(detail.starts_with("Scheme: mailto\n"), "{detail}");
    }

    #[test]
    fn links_open_only_web_urls_directly() {
        assert_eq!(link_action("https://example.com"), LinkAction::Open);
        assert_eq!(link_action("HTTP://example.com"), LinkAction::Open);
        // file: 只在 Finder 里显示，百分号编码要解开。
        assert_eq!(
            link_action("file:///Applications/X.app"),
            LinkAction::Reveal("/Applications/X.app".into())
        );
        assert_eq!(
            link_action("file://localhost/tmp/a%20b.command?x#y"),
            LinkAction::Reveal("/tmp/a b.command".into())
        );
        // 别的主机、相对路径、坏编码、NUL 都拒绝。
        assert_eq!(link_action("file://evil.example/tmp/x"), LinkAction::Refuse);
        assert_eq!(link_action("file:relative"), LinkAction::Refuse);
        assert_eq!(link_action("file:///tmp/%zz"), LinkAction::Refuse);
        assert_eq!(link_action("file:///tmp/a%00b"), LinkAction::Refuse);
        // 其他 scheme 要确认。
        assert_eq!(
            link_action("mailto:a@b.c"),
            LinkAction::Confirm {
                scheme: "mailto".into()
            }
        );
        assert_eq!(
            link_action("x-apple-systempreferences:com.apple.preference"),
            LinkAction::Confirm {
                scheme: "x-apple-systempreferences".into()
            }
        );
        // 不是合法 URI 的直接拒绝。
        assert_eq!(link_action("no-scheme"), LinkAction::Refuse);
        assert_eq!(link_action("-a:b"), LinkAction::Refuse);
        assert_eq!(link_action(":nothing"), LinkAction::Refuse);
    }

    /// 剪贴板：文字、文件、图片各一份，记下每次读了文字读到什么、读了几次图片。写只写文字。
    #[derive(Default)]
    struct FakeClipboard {
        change_count: i64,
        text: Option<String>,
        files: Vec<PathBuf>,
        png: Option<Vec<u8>>,
        /// 读剪贴板里的图片时报这个错。
        png_error: Option<paste::PngError>,
        /// 设了的话，后台读图要等它打开才返回（模拟转换很慢）。
        png_gate: Option<Gate>,
        /// 设了的话，后台读图时 panic。
        png_panic: bool,
        /// 后台真的开始读了几次（任务交出去以后，读图线程调到它才算）。
        png_started: Arc<std::sync::atomic::AtomicUsize>,
        reads: Vec<Option<String>>,
        png_reads: usize,
    }

    /// 后台线程等在这里，测试打开它才放行。
    #[derive(Clone, Default)]
    struct Gate(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);

    impl Gate {
        fn open(&self) {
            *self.0.0.lock().unwrap() = true;
            self.0.1.notify_all();
        }

        fn wait(&self) {
            let mut open = self.0.0.lock().unwrap();
            while !*open {
                open = self.0.1.wait(open).unwrap();
            }
        }
    }

    struct FakeHost(Rc<std::cell::RefCell<FakeClipboard>>);

    impl Host for FakeHost {
        fn clipboard_snapshot(&mut self) -> paste::ClipboardSnapshot {
            use paste::ClipboardKinds;
            let clip = self.0.borrow();
            let mut kinds = ClipboardKinds::empty();
            if clip.text.is_some() {
                kinds = kinds | ClipboardKinds::TEXT;
            }
            if !clip.files.is_empty() {
                kinds = kinds | ClipboardKinds::FILE_URLS;
            }
            if clip.png.is_some() || clip.png_error.is_some() {
                kinds = kinds | ClipboardKinds::PNG;
            }
            paste::ClipboardSnapshot {
                change_count: Some(clip.change_count),
                kinds,
            }
        }

        fn clipboard_read_text(&mut self) -> Option<String> {
            let mut clip = self.0.borrow_mut();
            let text = clip.text.clone();
            clip.reads.push(text.clone());
            text
        }

        fn clipboard_read_file_urls(&mut self) -> Vec<PathBuf> {
            self.0.borrow().files.clone()
        }

        /// 读的是拿任务这一刻剪贴板里的图片。
        fn clipboard_png_reader(&mut self) -> crate::host::PngReader {
            let mut clip = self.0.borrow_mut();
            clip.png_reads += 1;
            let result = match clip.png_error {
                Some(err) => Err(err),
                None => Ok(clip.png.clone()),
            };
            let gate = clip.png_gate.clone();
            let panic = clip.png_panic;
            let started = clip.png_started.clone();
            Box::new(move || {
                started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Some(gate) = gate {
                    gate.wait();
                }
                assert!(!panic, "the fake reader panics");
                result
            })
        }

        fn clipboard_write(&mut self, text: String) {
            let mut clip = self.0.borrow_mut();
            clip.change_count += 1;
            clip.text = Some(text);
            clip.files.clear();
            clip.png = None;
        }
    }

    use crate::host::Effect;

    struct NoWake;

    impl Waker for NoWake {
        fn wake(&self) {}
    }

    /// 主线程队列来了消息就通知测试（代替事件循环）。
    struct ChanWake(mpsc::Sender<()>);

    impl Waker for ChanWake {
        fn wake(&self) {
            let _ = self.0.send(());
        }
    }

    /// 不用前端会分配的 1：Session 里有人写死窗口号的话，测试能抓到。
    const WIN: WindowId = WindowId(7);

    /// 测试的窗口 [`WIN`]。
    fn ws(app: &Session) -> &WindowState {
        app.windows.get(WIN).expect("no test window")
    }

    fn ws_mut(app: &mut Session) -> &mut WindowState {
        app.windows.get_mut(WIN).expect("no test window")
    }

    /// 剪贴板里原来是 "old"。
    fn clipboard() -> Rc<std::cell::RefCell<FakeClipboard>> {
        Rc::new(std::cell::RefCell::new(FakeClipboard {
            text: Some("old".into()),
            ..Default::default()
        }))
    }

    /// 默认配置的 Session，没有窗口、没有内核工厂（tab 由 [`open_fake_tab`] 开）。
    fn session(clip: &Rc<std::cell::RefCell<FakeClipboard>>, waker: Arc<dyn Waker>) -> Session {
        Session::new(
            waker,
            Box::new(FakeHost(clip.clone())),
            None,
            config::Loaded {
                config: Config::default(),
                problems: Vec::new(),
            },
            Paths::infer(),
            "0.0.0",
        )
    }

    /// [`open_fake_tab`] 开的 tab：选区（测试设了，复制时读它）和内核收到的调用。
    #[cfg(unix)]
    struct FakeTab {
        tab: TabId,
        pane: PaneId,
        selection: Arc<std::sync::Mutex<Option<String>>>,
        calls: Arc<std::sync::Mutex<Vec<crate::fake_core::Call>>>,
        /// 内核报的模式（鼠标上报之类），测试里设。
        modes: Arc<std::sync::Mutex<kelp_core::Modes>>,
        /// 快照里的选区，画下一帧时进快照。
        span: Arc<std::sync::Mutex<Option<kelp_core::SelectionSpan>>>,
        /// OSC 11 改过的默认背景色，画下一帧时进快照。
        bg: Arc<std::sync::Mutex<Option<kelp_core::Rgb>>>,
        /// 视口，画下一帧时进快照。
        viewport: Arc<std::sync::Mutex<kelp_core::Viewport>>,
    }

    #[cfg(unix)]
    impl FakeTab {
        /// 粘贴进来的文字，按顺序。
        fn pasted(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter_map(|call| match call {
                    crate::fake_core::Call::Paste(text) => Some(text.clone()),
                    _ => None,
                })
                .collect()
        }
    }

    /// 开一个 tab 并切过去：子进程是 `/bin/sh -c script`（不读用户的 rc、不写 shell 历史），
    /// 内核是 [`FakeCore`](crate::fake_core::FakeCore)。
    #[cfg(unix)]
    fn open_fake_tab(app: &mut Session, script: &str, cwd: Option<PathBuf>) -> FakeTab {
        open_fake_tab_in(app, WIN, script, cwd)
    }

    /// 同 [`open_fake_tab`]，开在 `win` 里。
    #[cfg(unix)]
    fn open_fake_tab_in(
        app: &mut Session,
        win: WindowId,
        script: &str,
        cwd: Option<PathBuf>,
    ) -> FakeTab {
        if app.windows.get(win).is_none() {
            app.headless_window(win);
        }
        let tab = app.tab_ids.alloc();
        app.windows.get_mut(win).unwrap().tabs.open(tab);
        let (pane, fake) = spawn_fake(app, tab, script, cwd);
        app.panes.add_tab(tab, fake.pane, pane);
        fake
    }

    /// 把 `tab` 的焦点 pane 往右分出一个 fake pane（同 [`open_fake_tab`]），焦点给它。有窗口时
    /// 按窗口的布局分，没有时按 800×600 的区域。
    #[cfg(unix)]
    fn split_fake(app: &mut Session, tab: TabId, script: &str) -> FakeTab {
        split_fake_to(app, tab, script, SplitDir::Right)
    }

    /// 同 [`split_fake`]，往 `dir` 那边分。
    #[cfg(unix)]
    fn split_fake_to(app: &mut Session, tab: TabId, script: &str, dir: SplitDir) -> FakeTab {
        let (pane, fake) = spawn_fake(app, tab, script, None);
        let params = app.windows.view(WIN).map_or(
            LayoutParams {
                area: Rect::new(0.0, 0.0, 800.0, 600.0),
                scale: 2.0,
                divider: SPLIT_DIVIDER,
                min: (90.0, 60.0),
            },
            layout_params,
        );
        let previous = app.panes.focused_id(tab);
        assert!(app.panes.split(tab, dir, fake.pane, &params));
        app.panes.insert(fake.pane, pane);
        app.pane_focus_changed(tab, previous);
        app.panes_relaid(WIN);
        fake
    }

    #[cfg(unix)]
    fn spawn_fake(
        app: &mut Session,
        tab: TabId,
        script: &str,
        cwd: Option<PathBuf>,
    ) -> (Pane, FakeTab) {
        let core = crate::fake_core::FakeCore::default();
        let selection = core.selection.clone();
        let calls = core.calls.clone();
        let modes = core.modes.clone();
        let span = core.span.clone();
        let bg = core.bg.clone();
        let viewport = core.viewport.clone();
        let gate = WakeupGate::default();
        let pane_id = app.panes.alloc();
        let listener = ProxyListener {
            pane: pane_id,
            main_tx: app.main_tx.clone(),
            gate: gate.clone(),
        };
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            cwd,
            ptys: app.ptys.clone(),
            ..Default::default()
        };
        let grid = GridSize {
            cols: 80,
            rows: 24,
            cell_width_px: 8,
            cell_height_px: 16,
        };
        let pane = Pane::spawn(Box::new(core), grid, options, gate, listener).unwrap();
        let fake = FakeTab {
            tab,
            pane: pane_id,
            selection,
            calls,
            modes,
            span,
            bg,
            viewport,
        };
        (pane, fake)
    }

    /// 等到 `done` 成立，最多 5 s（子进程起来、前台换人要一点时间）。
    #[cfg(unix)]
    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 派发到现在为止的效果，收下这个窗口弹出的确认（id、标题、正文）。
    #[cfg(target_os = "macos")]
    fn confirms(app: &mut Session) -> Vec<(u64, String, String)> {
        confirms_in(app, WIN)
    }

    /// 同 [`confirms`]，收下 `win` 上的；别的窗口上弹出的确认让测试失败。
    #[cfg(target_os = "macos")]
    fn confirms_in(app: &mut Session, win: WindowId) -> Vec<(u64, String, String)> {
        let mut confirms = Vec::new();
        drain(app, |effect| {
            if let Effect::Window(on, WindowEffect::ShowSheet { id, sheet }) = effect
                && let crate::dialog::SheetSpec::Dialog(dialog) = sheet
            {
                assert_eq!(on, win, "{} asked on another window", dialog.title);
                confirms.push((id, dialog.title, dialog.body));
            }
        });
        confirms
    }

    /// 分屏后关 tab：tab 里任何一个 pane 在跑任务都要问，不只是焦点 pane。
    #[test]
    #[cfg(target_os = "macos")]
    fn closing_a_split_tab_asks_about_every_pane() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
        let idle = split_fake(&mut h.app, busy.tab, "exec sleep 30");
        assert_eq!(h.app.panes.focused_id(busy.tab), Some(idle.pane));
        wait_until("sleep holds the foreground", || {
            h.app.panes.get(busy.pane).is_some_and(Pane::is_running)
        });
        drain(&mut h.app, |_| {});
        h.app.close_tab_asking(busy.tab);
        let asked = confirms(&mut h.app);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0].1, "Close tab?");
        assert!(
            ws(&h.app).tabs.iter().any(|t| t == busy.tab),
            "kept until answered"
        );
    }

    /// Native：原生 tab 栏上点 × 关一个在跑任务的 tab，和 ⌘W 一样先问，答之前 tab 还在。
    #[test]
    #[cfg(target_os = "macos")]
    fn native_close_asks_about_a_busy_tab() {
        let mut h = native_window(TabPlacement::Top);
        let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
        wait_until("sleep holds the foreground", || {
            h.app.panes.get(busy.pane).is_some_and(Pane::is_running)
        });
        drain(&mut h.app, |_| {});
        h.app.tab_close(WIN, busy.tab);
        let asked = confirms(&mut h.app);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0].1, "Close tab?");
        assert!(
            ws(&h.app).tabs.iter().any(|t| t == busy.tab),
            "kept until answered"
        );
    }

    /// Drawn：原生 tab 栏和侧栏的调用一律不算数：tab 不选、不关、不开、不挪、不改名，不弹菜单，
    /// 侧栏不变，也不写状态文件。
    #[test]
    #[cfg(target_os = "macos")]
    fn drawn_chrome_ignores_native_tab_calls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kelp/state.toml");
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.app.state_path = Some(path.clone());
        let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let second = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let tabs = |app: &Session| {
            (
                ws(app).tabs.iter().collect::<Vec<_>>(),
                ws(app).tabs.active(),
            )
        };
        let before = tabs(&h.app);
        let sidebar = ws(&h.app).sidebar;
        drain(&mut h.app, |_| {});

        h.app.tab_select(WIN, first.tab);
        h.app.tab_close(WIN, second.tab);
        h.app.tab_new(WIN);
        h.app.tab_move(WIN, first.tab, 1);
        h.app.tab_renamed(WIN, first.tab, "renamed", "");
        h.app.tab_context_menu_native(WIN, first.tab);
        h.app.tab_bar_context_menu_native(WIN);
        h.app.sidebar_changed(WIN, 250.0, !sidebar.collapsed);

        assert_eq!(tabs(&h.app), before);
        assert_eq!(
            h.app.panes.focused(first.tab).and_then(Pane::custom_title),
            None,
            "not renamed"
        );
        assert_eq!(ws(&h.app).sidebar, sidebar);
        assert!(!path.exists(), "state file untouched");
        let mut shown = Vec::new();
        drain(&mut h.app, |effect| {
            if let Effect::Window(
                _,
                e @ (WindowEffect::PopupMenu { .. }
                | WindowEffect::ShowSheet { .. }
                | WindowEffect::BeginTabRename(_)),
            ) = effect
            {
                shown.push(format!("{e:?}"));
            }
        });
        assert_eq!(shown, Vec::<String>::new());
    }

    /// 退出的确认说的是 tab：一个 tab 里两个 pane 在跑任务，算一个 tab。
    #[test]
    #[cfg(target_os = "macos")]
    fn quitting_counts_busy_tabs_not_panes() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let first = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
        let second = split_fake(&mut h.app, first.tab, "set -m; sleep 30; true");
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        wait_until("both panes run sleep", || {
            [first.pane, second.pane]
                .iter()
                .all(|&id| h.app.panes.get(id).is_some_and(Pane::is_running))
        });
        drain(&mut h.app, |_| {});
        h.app.quit_asking(false);
        let asked = confirms(&mut h.app);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(
            (asked[0].1.as_str(), asked[0].2.as_str()),
            ("Quit Kelp?", "1 tab has a running process.")
        );
    }

    /// ⌘W 先关焦点 pane，焦点给兄弟；剩最后一个 pane 时关 tab。
    #[test]
    #[cfg(unix)]
    fn close_takes_the_pane_then_the_tab() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let first = open_fake_tab(&mut app, "exec sleep 30", None);
        let second = split_fake(&mut app, first.tab, "exec sleep 30");
        app.perform(WIN, Action::Close);
        assert!(app.panes.get(second.pane).is_none());
        assert_eq!(app.panes.focused_id(first.tab), Some(first.pane));
        assert!(ws(&app).tabs.iter().any(|t| t == first.tab));
        app.perform(WIN, Action::Close);
        assert!(ws(&app).tabs.is_empty());
        assert!(app.panes.get(first.pane).is_none());
    }

    /// 不带修饰键的普通按键。
    fn plain_key(c: char) -> KeyInput {
        let key = kelp_core::Key::Char(c);
        KeyInput {
            event: kelp_core::KeyEvent {
                logical: key,
                unmodified: key,
                base_layout: None,
                location: kelp_core::KeyLocation::Standard,
                state: KeyState::Press,
                mods: kelp_core::Modifiers::empty(),
                text: None,
            },
            mods: kelp_core::Modifiers::empty(),
            physical: crate::input::PhysicalKeyId(0),
            modifier_only: false,
        }
    }

    /// 分屏时在已退出的 pane 里按普通键：只关这个 pane，兄弟 pane 还在、子进程没被挂断。最后
    /// 一个 pane 照旧连 tab 一起关。
    #[test]
    fn a_key_in_an_exited_pane_closes_only_that_pane() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let left = open_fake_tab(&mut app, "exec sleep 30", None);
        let right = split_fake(&mut app, left.tab, "exec sleep 30");
        app.main_message(MainMsg::ChildExit(right.pane, None));
        assert_eq!(app.panes.focused_id(left.tab), Some(right.pane));
        app.handle_key(WIN, plain_key('a'));
        assert!(app.panes.get(right.pane).is_none());
        assert!(ws(&app).tabs.iter().any(|t| t == left.tab));
        assert!(
            app.panes.get(left.pane).is_some_and(|p| p.exited.is_none()),
            "the sibling still runs"
        );
        app.main_message(MainMsg::ChildExit(left.pane, None));
        app.handle_key(WIN, plain_key('a'));
        assert!(ws(&app).tabs.is_empty());
    }

    /// 输入法的预编辑：前端给的 clusters 是空的，Session 用内核（真的 kelp-vt）量过再交给渲染端，
    /// 画一帧时照着排（kelp-render 在 debug 下断言 clusters 覆盖整段文字）；清掉后渲染端也没有了。
    #[test]
    #[cfg(target_os = "macos")]
    fn preedit_clusters_come_from_the_core() {
        use kelp_core::TextCluster;
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let tab = open_vt_tab(&mut h.app, "exec sleep 30");
        let shown = |app: &Session| {
            app.panes
                .focused(tab)
                .and_then(|p| p.view.preedit().cloned())
        };
        h.app.preedit(
            WIN,
            Some(Preedit {
                text: "你a".into(),
                cursor: Some((3, 3)),
                clusters: Vec::new(),
            }),
        );
        let cluster = |end, width| TextCluster { end, width };
        assert_eq!(
            shown(&h.app).map(|p| p.clusters),
            Some(vec![cluster(3, 2), cluster(4, 1)])
        );
        h.app.render(WIN);
        h.app.preedit(WIN, None);
        assert_eq!(shown(&h.app), None);
        h.app.render(WIN);
    }

    /// 给 pane 报一个 agent 状态（像 hook 那样），走状态变了以后的处理。
    fn report(app: &mut Session, pane: PaneId, state: kelp_agents::AgentState) {
        let now = Instant::now();
        assert!(
            app.panes
                .get_mut(pane)
                .unwrap()
                .agent
                .on_report(Some(state), None, now)
        );
        app.pane_agent_changed(pane);
    }

    /// 现在的 Dock 角标。
    #[cfg(target_os = "macos")]
    fn badge(app: &mut Session) -> Option<String> {
        app.sync_attention(Instant::now());
        app.dock_badge.clone()
    }

    /// Dock 角标按 pane 判断：tab 里一个 pane 是 Error、另一个有没看过的 Done，这个 tab 算进
    /// 角标（没有窗口，谁都不算正看着）。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_dock_badge_counts_a_tab_by_its_panes() {
        use kelp_agents::AgentState;
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let done = open_fake_tab(&mut app, "exec sleep 30", None);
        let error = split_fake(&mut app, done.tab, "exec sleep 30");
        report(&mut app, done.pane, AgentState::Done);
        report(&mut app, error.pane, AgentState::Error(None));
        assert_eq!(badge(&mut app).as_deref(), Some("1"));
        report(&mut app, done.pane, AgentState::Blocked(None));
        assert_eq!(badge(&mut app).as_deref(), Some("1"), "one tab, not two");
    }

    /// 这一批要发的 agent 通知（像 tick 那样先 sync_attention）：AGENT_NOTIFY 是
    /// `Some((tab, kind, title))`，REQUEST_ATTENTION 是 None。
    #[cfg(target_os = "macos")]
    fn agent_notices(app: &mut Session) -> Vec<Option<(TabId, crate::attention::Notice, String)>> {
        app.sync_attention(Instant::now());
        let mut out = Vec::new();
        drain(app, |effect| match effect {
            Effect::Window(WIN, WindowEffect::AgentNotify { tab, kind, title }) => {
                out.push(Some((tab, kind, title)))
            }
            Effect::App(AppEffect::RequestAttention) => out.push(None),
            _ => {}
        });
        out
    }

    /// Kelp 在后台时 agent 做完了、要权限：发 AGENT_NOTIFY，带着 tab 和它的标题；Blocked 同时跳一下，
    /// Done 不跳。分屏的 tab 里两个 pane 同时要权限，只发一条。
    #[test]
    #[cfg(target_os = "macos")]
    fn agent_notices_name_the_tab_and_come_once_per_tab() {
        use crate::attention::Notice;
        use kelp_agents::AgentState;
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.set_app_active(false);
        let one = open_fake_tab(&mut app, "exec sleep 30", None);
        let two = open_fake_tab(&mut app, "exec sleep 30", None);
        let other = split_fake(&mut app, two.tab, "exec sleep 30");
        agent_notices(&mut app);
        report(&mut app, one.pane, AgentState::Done);
        let title = app.tab_title(one.tab);
        assert_eq!(
            agent_notices(&mut app),
            [Some((one.tab, Notice::Done, title))]
        );
        report(&mut app, two.pane, AgentState::Blocked(None));
        report(&mut app, other.pane, AgentState::Blocked(None));
        let title = app.tab_title(two.tab);
        assert_eq!(
            agent_notices(&mut app),
            [Some((two.tab, Notice::Blocked, title)), None]
        );
        assert_eq!(agent_notices(&mut app), []);
    }

    /// 通知带的是 tab 的标题（焦点 pane 的，和 tab 栏上一样），不是发通知的那个 pane 的。
    #[test]
    #[cfg(target_os = "macos")]
    fn an_agent_notice_carries_the_tab_title() {
        use crate::attention::Notice;
        use kelp_agents::AgentState;
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.set_app_active(false);
        let tab = open_fake_tab(&mut app, "exec sleep 30", None);
        let other = split_fake(&mut app, tab.tab, "exec sleep 30");
        let focused = app.panes.focused_id(tab.tab).unwrap();
        let unfocused = if focused == tab.pane {
            other.pane
        } else {
            tab.pane
        };
        app.panes.get_mut(focused).unwrap().title = "focused title".into();
        app.panes.get_mut(unfocused).unwrap().title = "agent title".into();
        agent_notices(&mut app);
        report(&mut app, unfocused, AgentState::Done);
        assert_eq!(
            agent_notices(&mut app),
            [Some((tab.tab, Notice::Done, "focused title".into()))]
        );
    }

    /// Kelp 在前台时不发通知也不跳（角标、tab 上的状态看得到），转到后台也不补发。
    #[test]
    #[cfg(target_os = "macos")]
    fn agent_notices_wait_for_kelp_to_be_in_the_background() {
        use kelp_agents::AgentState;
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.set_app_active(true);
        let one = open_fake_tab(&mut app, "exec sleep 30", None);
        let two = open_fake_tab(&mut app, "exec sleep 30", None);
        agent_notices(&mut app);
        report(&mut app, one.pane, AgentState::Done);
        report(&mut app, two.pane, AgentState::Blocked(None));
        assert_eq!(agent_notices(&mut app), []);
        app.set_app_active(false);
        assert_eq!(agent_notices(&mut app), []);
    }

    /// 同一批里同一个 tab 一个 pane 做完、另一个要权限：只发 Blocked 那一条（要用户动手的优先）。
    #[test]
    #[cfg(target_os = "macos")]
    fn blocked_wins_over_done_within_a_tab() {
        use crate::attention::Notice;
        use kelp_agents::AgentState;
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.set_app_active(false);
        let tab = open_fake_tab(&mut app, "exec sleep 30", None);
        let other = split_fake(&mut app, tab.tab, "exec sleep 30");
        open_fake_tab(&mut app, "exec sleep 30", None);
        agent_notices(&mut app);
        report(&mut app, tab.pane, AgentState::Done);
        report(&mut app, other.pane, AgentState::Blocked(None));
        let title = app.tab_title(tab.tab);
        assert_eq!(
            agent_notices(&mut app),
            [Some((tab.tab, Notice::Blocked, title)), None]
        );
    }

    /// 状态图标的 tooltip 按 tab 栏画的那份汇总：有状态时说状态，agent 绕过权限确认时加一行；
    /// Idle 时没有图标，也就没有 tooltip，bypass 看不出来。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_status_icon_tooltip_mentions_bypass() {
        use kelp_agents::AgentState;
        use kelp_agents::process::DetectedAgent;
        let clip = clipboard();
        let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.render(WIN);
        // 不再 render、tick：那会跑进程探测，发现不是 agent，把状态清掉。
        let detected = DetectedAgent {
            kind: kelp_agents::AgentKind::Claude,
            pid: 10,
            version: None,
            bypass: true,
        };
        h.app.panes.get_mut(tab.pane).unwrap().agent.on_detected(
            Some(detected),
            None,
            Instant::now(),
        );
        report(&mut h.app, tab.pane, AgentState::Working);
        let icon = {
            let w = h.app.windows.view(WIN).unwrap();
            ws(&h.app).tab_layout(w).tabs[0].icon
        };
        ws_mut(&mut h.app).pointer = Some((
            f64::from(icon.x + icon.w / 2.0),
            f64::from(icon.y + icon.h / 2.0),
        ));
        let tip = |app: &mut Session| {
            app.update_tooltip(WIN);
            app.windows.view(WIN).unwrap().tooltip
        };
        assert_eq!(tip(&mut h.app), Some("Working\nPermissions bypassed"));
        report(&mut h.app, tab.pane, AgentState::Idle);
        assert_eq!(tip(&mut h.app), None);
    }

    /// 分屏：bypass 跟着显示出来的那个状态走。一个 pane 等权限、另一个 pane 带着 bypass 在
    /// 干活，tab 上是"等权限"，不能再加一行 bypass。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_split_tab_takes_bypass_from_the_pane_it_shows() {
        use kelp_agents::process::DetectedAgent;
        use kelp_agents::{AgentState, BlockedReason};
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let asking = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let bold = split_fake(&mut h.app, asking.tab, "exec sleep 30");
        let detected = DetectedAgent {
            kind: kelp_agents::AgentKind::Claude,
            pid: 10,
            version: None,
            bypass: true,
        };
        h.app.panes.get_mut(bold.pane).unwrap().agent.on_detected(
            Some(detected),
            None,
            Instant::now(),
        );
        report(&mut h.app, bold.pane, AgentState::Working);
        let permission = Some(BlockedReason::Permission);
        report(&mut h.app, asking.pane, AgentState::Blocked(permission));
        let shown = h.app.tab_shown(asking.tab, Instant::now());
        assert_eq!(shown.status, Some(TabStatus::Blocked(permission)));
        assert!(!shown.bypass, "bypass belongs to the other pane");
        // 等权限的那个 pane 回到 idle：显示的是带 bypass 的那个 pane 在干活。
        report(&mut h.app, asking.pane, AgentState::Idle);
        let shown = h.app.tab_shown(asking.tab, Instant::now());
        assert_eq!(shown.status, Some(TabStatus::Working));
        assert!(shown.bypass);
    }

    /// agent 相关的醒来和探测结果只在 tab 上画出来的东西变了时才要帧：空闲的 shell 有输出就会
    /// 补一次探测，以前每次都多画一帧。融合窗口到点、探测发现了 agent 时照样要帧。前端的定时
    /// 到点本身也不再一律要帧。
    #[test]
    #[cfg(target_os = "macos")]
    fn agent_wakeups_draw_only_when_the_tab_changes() {
        use kelp_agents::AgentState;
        use kelp_agents::osc::OscOutcome;
        use kelp_agents::process::DetectedAgent;
        use kelp_agents::sessions_file::ClaudeSession;
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.render(WIN);
        let wanted = |app: &Session| {
            let mut v = Vec::new();
            app.take_frames_wanted(&mut v);
            !v.is_empty()
        };
        wanted(&h.app);

        // 前端的定时到点，没有要重试的帧：不要帧。
        h.app.timer_fired();
        assert!(!wanted(&h.app), "a timer alone");

        // 探测：不是 agent，和之前一样。
        h.app
            .main_message(MainMsg::AgentProbe((tab.pane, None, None)));
        assert!(!wanted(&h.app), "nothing detected, nothing changed");
        let probe = |state| {
            let detected = DetectedAgent {
                kind: kelp_agents::AgentKind::Claude,
                pid: 10,
                version: None,
                bypass: false,
            };
            let session = ClaudeSession {
                session_id: None,
                name: None,
                cwd: None,
                state: Some(state),
            };
            MainMsg::AgentProbe((tab.pane, Some(detected), Some(session)))
        };
        h.app.main_message(probe(AgentState::Working));
        assert!(wanted(&h.app), "found a working agent");
        h.app.main_message(probe(AgentState::Working));
        assert!(!wanted(&h.app), "the same again");

        // 补被推迟的探测时醒来：结果之后经消息回来，现在画面不变。（`maybe_probe` 按真实时间
        // 判断，这里的时间是拨快的，它会再推迟一次；画面照样不变。）
        let t0 = Instant::now();
        {
            let pane = h.app.panes.get_mut(tab.pane).unwrap();
            pane.probe_pending = true;
            pane.last_probe = Some(t0);
        }
        h.app.tick(t0);
        wanted(&h.app);
        let at = t0 + probe::MIN_INTERVAL;
        assert_eq!(h.app.agent_wake_at, Some(at));
        h.app.tick(at);
        assert!(!wanted(&h.app), "a deferred probe");
        h.app.panes.get_mut(tab.pane).unwrap().probe_pending = false;

        // 融合窗口：hook 说 working，紧跟着 OSC 说 idle。窗口结束时 tab 图标变，要一帧。
        let t1 = at + Duration::from_millis(10);
        {
            let agent = &mut h.app.panes.get_mut(tab.pane).unwrap().agent;
            agent.on_report(Some(AgentState::Working), None, t1);
            let idle = OscOutcome {
                state: Some(AgentState::Idle),
                agent: None,
                detail: None,
            };
            agent.on_osc(idle, t1 + Duration::from_millis(100));
        }
        let t2 = t1 + Duration::from_millis(200);
        h.app.tick(t2);
        wanted(&h.app);
        let pane = h.app.panes.get(tab.pane).unwrap();
        let flip = pane
            .agent
            .next_change(t2)
            .expect("the OSC takes over later");
        assert_eq!(h.app.agent_wake_at, Some(flip));
        h.app.tick(flip);
        assert!(
            wanted(&h.app),
            "the conflict window ended, the icon changes"
        );
    }

    /// 放大时藏起来的 pane 算没在看：它的 Done 不算已读，进角标。还原放大（焦点没变）露出它
    /// 以后就算看过了。
    #[test]
    #[cfg(target_os = "macos")]
    fn panes_hidden_by_zoom_are_unseen_until_shown() {
        use kelp_agents::AgentState;
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let hidden = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let zoomed = split_fake(&mut h.app, hidden.tab, "exec sleep 30");
        h.app.perform(WIN, Action::ZoomPane);
        report(&mut h.app, hidden.pane, AgentState::Done);
        let status = |app: &Session| {
            app.panes
                .get(hidden.pane)
                .unwrap()
                .tab_status(Instant::now())
        };
        assert_eq!(status(&h.app), Some(TabStatus::Done));
        assert_eq!(badge(&mut h.app).as_deref(), Some("1"));
        h.app.perform(WIN, Action::ZoomPane);
        assert_eq!(h.app.panes.focused_id(hidden.tab), Some(zoomed.pane));
        assert_eq!(status(&h.app), Some(TabStatus::DoneSeen));
        assert_eq!(badge(&mut h.app), None);
    }

    /// 放大时 ⌘W：关掉放大的 pane，退出放大，焦点给剩下的那个。
    #[test]
    #[cfg(target_os = "macos")]
    fn closing_the_zoomed_pane_unzooms() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let second = split_fake(&mut h.app, first.tab, "exec sleep 30");
        h.app.perform(WIN, Action::ZoomPane);
        assert!(h.app.panes.tree(first.tab).unwrap().zoomed());
        h.app.perform(WIN, Action::Close);
        assert!(h.app.panes.get(second.pane).is_none());
        let tree = h.app.panes.tree(first.tab).unwrap();
        assert_eq!(
            (tree.len(), tree.zoomed(), tree.focused()),
            (1, false, first.pane)
        );
    }

    /// pane 上挂着粘贴确认时整个 tab 关掉：确认撤掉，之后迟到的回答不往任何 pane 里粘。
    #[test]
    #[cfg(target_os = "macos")]
    fn closing_the_tab_drops_a_paste_waiting_on_its_pane() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let other = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
        drain(&mut h.app, |_| {});
        h.app.paste_text(WIN, "ls\nrm x\n".to_owned());
        let asked = confirms(&mut h.app);
        assert_eq!(asked.len(), 1, "{asked:?}");
        h.app.close_tab(left.tab);
        let mut dismissed = false;
        drain(&mut h.app, |effect| {
            dismissed |= matches!(effect, Effect::Window(WIN, WindowEffect::DismissSheet(id)) if id == asked[0].0);
        });
        assert!(dismissed);
        h.app.main_message(MainMsg::DialogResult {
            id: asked[0].0,
            answer: Answer::Confirm,
        });
        assert_eq!(other.pasted(), Vec::<String>::new());
        assert!(h.app.panes.get(right.pane).is_none());
    }

    /// 关一个在跑任务的 pane（tab 里还有别的 pane）：问的是 pane，确认了只关它。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_busy_pane_asks_before_closing() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let idle = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let busy = split_fake(&mut h.app, idle.tab, "set -m; sleep 30; true");
        // 等名字，不只等 is_running：fork 之后、exec 之前，前台组已经换了，组长还是 shell（实测报过 "bash"）。
        wait_until("sleep holds the foreground", || {
            h.app
                .panes
                .get(busy.pane)
                .and_then(Pane::running_process)
                .as_deref()
                == Some("sleep")
        });
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::Close);
        let asked = confirms(&mut h.app);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(
            (asked[0].1.as_str(), asked[0].2.as_str()),
            (
                "Close pane?",
                "A process is still running in this pane: sleep."
            )
        );
        assert!(h.app.panes.get(busy.pane).is_some(), "kept until answered");
        h.app.main_message(MainMsg::DialogResult {
            id: asked[0].0,
            answer: Answer::Confirm,
        });
        assert!(h.app.panes.get(busy.pane).is_none());
        assert_eq!(h.app.panes.focused_id(idle.tab), Some(idle.pane));
    }

    /// 要确认的粘贴记住发起时的 pane：确认期间焦点换到别的 pane，也粘到原来那个。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_confirmed_paste_goes_to_the_pane_it_was_for() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
        drain(&mut h.app, |_| {});
        h.app.paste_text(WIN, "ls\nrm x\n".to_owned());
        let asked = confirms(&mut h.app);
        assert_eq!(asked.len(), 1, "{asked:?}");
        h.app.perform(WIN, Action::PrevPane);
        assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
        h.app.main_message(MainMsg::DialogResult {
            id: asked[0].0,
            answer: Answer::Confirm,
        });
        assert_eq!(right.pasted(), ["ls\nrm x\n"]);
        assert_eq!(left.pasted(), Vec::<String>::new());
    }

    /// 系统发起的退出在等确认时窗口被释放：当场答复不退，不让 AppKit 一直等着；之后迟到的
    /// 回答什么也不做。
    #[test]
    #[cfg(target_os = "macos")]
    fn detaching_answers_a_waiting_system_quit() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
        wait_until("sleep holds the foreground", || {
            h.app
                .panes
                .get(busy.pane)
                .and_then(Pane::running_process)
                .as_deref()
                == Some("sleep")
        });
        drain(&mut h.app, |_| {});
        h.app.main_message(MainMsg::TerminateRequested);
        let asked = confirms(&mut h.app);
        assert_eq!(asked.len(), 1, "{asked:?}");

        let replies = |app: &mut Session| {
            let mut out = Vec::new();
            drain(app, |effect| {
                if let Effect::App(AppEffect::ReplyTerminate(ok)) = effect {
                    out.push(ok);
                }
            });
            out
        };
        h.app.detach_window(WIN);
        assert_eq!(replies(&mut h.app), [false]);
        h.app.main_message(MainMsg::DialogResult {
            id: asked[0].0,
            answer: Answer::Confirm,
        });
        assert_eq!(replies(&mut h.app), Vec::<bool>::new());
    }

    /// `kelp_window_free` 要同步放掉渲染器：之后前端就释放视图了。layer 的引用计数回到 attach
    /// 之前，说明 surface 已经放掉；之后对这个窗口的调用都不做事。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_detached_window_lets_go_of_its_surface() {
        let retains = |layer: &objc2_quartz_core::CAMetalLayer| -> usize {
            // SAFETY: retainCount 是 NSObject 的方法，只读。
            unsafe { objc2::msg_send![layer, retainCount] }
        };
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let layer = objc2_quartz_core::CAMetalLayer::new();
        let before = retains(&layer);
        let ptr = &*layer as *const objc2_quartz_core::CAMetalLayer as *mut std::ffi::c_void;
        // SAFETY: layer 活到测试结束，比渲染器久。
        unsafe {
            app.attach_window(
                WIN,
                SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
                (800, 500),
                2.0,
                ChromeMode::Drawn,
                0,
            )
        }
        .unwrap();
        assert!(
            retains(&layer) > before,
            "the renderer should hold the layer"
        );
        drain(&mut app, |_| {});

        app.detach_window(WIN);
        assert_eq!(retains(&layer), before);
        assert!(app.windows.get(WIN).is_none());
        app.resize_view(WIN, (400.0, 250.0), 1.0);
        app.focus_changed(WIN, false);
        app.pointer_moved(WIN, (10.0, 10.0));
        app.frame(WIN);
        app.detach_window(WIN);
        let mut frames = Vec::new();
        app.take_frames_wanted(&mut frames);
        assert!(frames.is_empty(), "{frames:?}");
        let mut effects = Vec::new();
        drain(&mut app, |effect| effects.push(format!("{effect:?}")));
        assert!(effects.is_empty(), "{effects:?}");
    }

    /// 宿主给的配置文件（Swift 外壳的 `config_dir`）：Settings 打开的、写模板的都是它。
    #[test]
    fn the_settings_file_is_the_one_the_host_gave() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kelp/config.toml");
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.set_config_path(path.clone());
        app.open_settings_file();
        assert!(path.is_file(), "no template at {}", path.display());
        let mut opened = Vec::new();
        drain(&mut app, |effect| {
            if let Effect::App(AppEffect::OpenTextEditor(p)) = effect {
                opened.push(p);
            }
        });
        assert_eq!(opened, [path]);
    }

    /// 还没有窗口时的菜单命令：app 的命令（Settings、字号、Reload、Quit）照样执行；要窗口的
    /// 命令丢掉，New Tab 不开 tab（前端能开窗口时开一个新窗口）。
    #[test]
    fn app_commands_run_without_a_window() {
        let menu_id = |action| {
            (0..)
                .find(|&id| commands::action(id) == Some(action))
                .unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, "[font]\nsize = 20.0\n").unwrap();
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.set_config_path(config);
        let size = app.font_size;
        let send = |app: &mut Session, action| {
            app.main_message(MainMsg::Command(None, menu_id(action), false));
        };
        send(&mut app, Action::NewTab);
        send(&mut app, Action::Split(SplitDir::Right));
        send(&mut app, Action::OpenSettings);
        let mut effects = Vec::new();
        drain(&mut app, |effect| effects.push(format!("{effect:?}")));
        assert_eq!(effects, ["App(OpenSettingsWindow)"]);
        assert_eq!(app.panes.values().count(), 0);

        send(&mut app, Action::IncreaseFontSize);
        assert!(app.font_size > size);
        send(&mut app, Action::ResetFontSize);
        assert_eq!(app.font_size, size);
        send(&mut app, Action::ReloadConfiguration);
        assert_eq!(app.config.font.size, 20.0);

        app.set_can_open_windows(true);
        send(&mut app, Action::NewTab);
        send(&mut app, Action::Quit);
        let mut effects = Vec::new();
        drain(&mut app, |effect| {
            if let Effect::App(e) = effect {
                effects.push(format!("{e:?}"));
            }
        });
        assert_eq!(effects, ["NewWindow(1)", "Quit"]);
    }

    /// 不带 display handle 的绘制目标：当场拒绝，说明该怎么改（不建渲染器，也不碰 view）。
    #[test]
    fn a_surface_target_without_a_display_handle_is_refused() {
        use wgpu::rwh::{AppKitWindowHandle, RawWindowHandle};
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let target = SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: None,
            raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(
                std::ptr::NonNull::dangling(),
            )),
        };
        // SAFETY: 检查在建 surface 之前，view 指针不会被用到。
        let err = unsafe { app.attach_window(WIN, target, (800, 500), 2.0, ChromeMode::Drawn, 0) }
            .unwrap_err();
        assert!(err.to_string().contains("display handle"), "{err}");
        assert!(app.windows.get(WIN).is_none());
    }

    /// 只改了失焦变暗的设置（`[window]`）：要重画一帧，设置是画帧时读的。
    #[test]
    #[cfg(target_os = "macos")]
    fn changing_split_dimming_redraws() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let mut wanted = Vec::new();
        h.app.take_frames_wanted(&mut wanted);
        wanted.clear();
        h.app.config.window.unfocused_split_opacity = 0.5;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
        h.app.take_frames_wanted(&mut wanted);
        assert_eq!(wanted, [WIN]);
    }

    /// `[cursor] style`：新 pane 的内核一建好就拿到配置的形状；热重载时每个 tab 的每个 pane
    /// 都换。程序用 DECSCUSR 设过形状的由内核保留（kelp-vt 的
    /// `default_cursor_shape_applies_until_program_sets_one`），这里不重复测。
    ///
    /// 测不到的一处：`spawn_pane` 是否经过 `new_core`。`spawn_pane` 会起用户的默认 shell，测试里
    /// 不调；假 pane 走的是 `spawn_fake`。这一处靠 `spawn_pane` 里只有 `new_core` 一条建内核的路，
    /// 以及手动清单（settings-window.md 第 9 条：新开的 tab 也是设置的形状）。
    #[test]
    #[cfg(unix)]
    fn cursor_style_reaches_new_and_open_panes() {
        use crate::fake_core::{Call, FakeCore};
        use kelp_core::CursorShape;

        let calls: Arc<std::sync::Mutex<Vec<Call>>> = Arc::default();
        let shared = calls.clone();
        let mut config = Config::default();
        config.cursor.style = CursorShape::Bar;
        let factory: crate::setup::CoreFactory = Box::new(move |_| {
            let mut core = FakeCore::default();
            core.calls = shared.clone();
            Box::new(core)
        });
        let app = Session::new(
            Arc::new(NoWake),
            Box::new(FakeHost(Rc::default())),
            Some(factory),
            config::Loaded {
                config,
                problems: Vec::new(),
            },
            Paths::infer(),
            "0.0.0",
        );
        let grid = GridSize {
            cols: 80,
            rows: 24,
            cell_width_px: 8,
            cell_height_px: 16,
        };
        assert!(app.new_core(WIN, grid).is_some());
        assert_eq!(
            *calls.lock().unwrap(),
            [Call::DefaultCursorShape(CursorShape::Bar)]
        );

        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let first = open_fake_tab(&mut app, "exec sleep 30", None);
        let second = split_fake(&mut app, first.tab, "exec sleep 30");
        let other = open_fake_tab(&mut app, "exec sleep 30", None);
        let shapes = |t: &FakeTab| -> Vec<CursorShape> {
            t.calls
                .lock()
                .unwrap()
                .iter()
                .filter_map(|c| match c {
                    Call::DefaultCursorShape(s) => Some(*s),
                    _ => None,
                })
                .collect()
        };
        app.config.cursor.style = CursorShape::Underline;
        app.apply_config(&reload::Changes {
            cursor: true,
            ..Default::default()
        });
        for t in [&first, &second, &other] {
            assert_eq!(shapes(t), [CursorShape::Underline]);
        }
        // 别的设置变了不碰光标。
        app.apply_config(&reload::Changes {
            text: true,
            ..Default::default()
        });
        for t in [&first, &second, &other] {
            assert_eq!(shapes(t).len(), 1);
        }
    }

    /// 背景不透明度热重载：渲染器、layer 和窗口背景一起在 1 和小于 1 之间来回切，并重画一帧。
    /// layer 是真的 CAMetalLayer（不挂在窗口上），opaque 由 wgpu 按 alpha mode 设。回到 1 时晚一帧
    /// 切（`going_opaque_draws_one_opaque_frame_before_the_layer_turns_opaque`），这里每次都画两帧再看。
    #[test]
    #[cfg(target_os = "macos")]
    fn background_opacity_reloads_without_restart() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let bg = h
            .app
            .windows
            .view(WIN)
            .unwrap()
            .renderer
            .theme()
            .terminal
            .bg;
        // 渲染器把 alpha 量化到 1/255
        let q = |a: f32| (a * 255.0).round() / 255.0;
        let mut backgrounds = Vec::new();
        drain(&mut h.app, |_| {});
        assert!(h._layer.isOpaque(), "默认 1 时 layer 是 opaque");
        for (opacity, opaque) in [(0.8, false), (1.0, true), (0.5, false)] {
            h.app.config.window.background_opacity = opacity;
            h.app.apply_config(&reload::Changes {
                window: true,
                ..Default::default()
            });
            let mut wanted = Vec::new();
            h.app.take_frames_wanted(&mut wanted);
            assert_eq!(wanted, [WIN], "{opacity}");
            h.app.render(WIN);
            h.app.render(WIN);
            assert_eq!(h._layer.isOpaque(), opaque, "{opacity}");
            let renderer = &h.app.windows.view(WIN).unwrap().renderer;
            assert_eq!(renderer.background_alpha(), q(opacity));
            drain(&mut h.app, |effect| {
                if let Effect::Window(WIN, WindowEffect::SetBackground { rgb, opacity }) = effect {
                    backgrounds.push((rgb, opacity));
                }
            });
        }
        let rgb = [bg.r, bg.g, bg.b];
        assert_eq!(backgrounds, [(rgb, q(0.8)), (rgb, 1.0), (rgb, q(0.5))]);

        // 原生全屏或"减少透明度"：退回不透明；期间改配置不切换；恢复后用最新的配置
        let mut sent = Vec::new();
        let mut step = |h: &mut Offscreen, force: Option<bool>, opacity: f32| {
            if let Some(on) = force {
                h.app.set_force_opaque(WIN, on);
            } else {
                h.app.config.window.background_opacity = opacity;
                h.app.apply_config(&reload::Changes {
                    window: true,
                    ..Default::default()
                });
            }
            h.app.render(WIN);
            h.app.render(WIN);
            drain(&mut h.app, |effect| {
                if let Effect::Window(WIN, WindowEffect::SetBackground { opacity, .. }) = effect {
                    sent.push(opacity);
                }
            });
            (
                h._layer.isOpaque(),
                h.app.windows.view(WIN).unwrap().renderer.background_alpha(),
            )
        };
        assert_eq!(step(&mut h, Some(true), 0.0), (true, 1.0));
        assert_eq!(
            step(&mut h, Some(true), 0.0),
            (true, 1.0),
            "没变时不重复切换"
        );
        assert_eq!(step(&mut h, None, 0.7), (true, 1.0), "退回期间改配置");
        assert_eq!(step(&mut h, Some(false), 0.0), (false, q(0.7)));
        assert_eq!(sent, [1.0, q(0.7)]);
        // 别的窗口 id 不管
        h.app.set_force_opaque(WindowId(99), true);
        assert!(!h._layer.isOpaque());

        // 0.999 量化以后是 1：layer、窗口和渲染器都按不透明，和 1 一样，不发窗口背景
        h.app.config.window.background_opacity = 1.0;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
        h.app.render(WIN);
        h.app.render(WIN);
        drain(&mut h.app, |_| {});
        h.app.config.window.background_opacity = 0.999;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
        assert!(h._layer.isOpaque());
        assert_eq!(
            h.app.windows.view(WIN).unwrap().renderer.background_alpha(),
            1.0
        );
        drain(&mut h.app, |effect| {
            assert!(
                !matches!(
                    effect,
                    Effect::Window(_, WindowEffect::SetBackground { .. })
                ),
                "{effect:?}"
            );
        });

        // 只改了别的 [window] 设置：不再发窗口背景
        h.app.config.window.unfocused_split_opacity = 0.4;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
        drain(&mut h.app, |effect| {
            assert!(
                !matches!(
                    effect,
                    Effect::Window(_, WindowEffect::SetBackground { .. })
                ),
                "{effect:?}"
            );
        });
    }

    /// 退回不透明和玻璃侧栏由前端报的事实算（[`Session::sync_opacity`]）："减少透明度"或原生全屏
    /// 时不透明，两个都撤掉才恢复；系统有玻璃、没开"减少透明度"时能用玻璃。窗口建好之前推的
    /// 值在建窗口时生效。
    #[test]
    #[cfg(target_os = "macos")]
    fn opacity_follows_reduce_transparency_and_fullscreen() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.set_reduce_transparency(true);
        app.set_glass_supported(true);
        let mut h = offscreen(app);
        let state = |h: &Offscreen| {
            let w = h.app.windows.view(WIN).unwrap();
            (w.force_opaque, w.glass_available)
        };
        let fullscreen = |h: &mut Offscreen, win: WindowId, on: bool| {
            h.app.set_titlebar(
                win,
                TitlebarMetrics {
                    fullscreen: on,
                    ..TitlebarMetrics::default()
                },
            );
        };
        assert_eq!(state(&h), (true, false), "pushed before the window");
        h.app.set_reduce_transparency(false);
        assert_eq!(state(&h), (false, true));
        fullscreen(&mut h, WIN, true);
        assert_eq!(state(&h), (true, true));
        h.app.set_reduce_transparency(true);
        assert_eq!(state(&h), (true, false));
        fullscreen(&mut h, WIN, false);
        assert_eq!(state(&h), (true, false), "still reduced");
        h.app.set_reduce_transparency(false);
        assert_eq!(state(&h), (false, true));
        h.app.set_glass_supported(false);
        assert_eq!(state(&h), (false, false));
        // 别的窗口的标题栏不算
        fullscreen(&mut h, WindowId(99), true);
        assert_eq!(state(&h), (false, false));
    }

    /// 背景从透明回到不透明（kelp-render.md §7.6）：layer 和窗口先保持非 opaque，按不透明画一帧，
    /// 下一帧再切成 opaque、发窗口背景、撤掉模糊。layer 的 opaque 随 CA 事务生效，屏上那一帧还是
    /// 预乘过的半透明背景时就被当成不透明合成，会暗一帧（【推断】，a5b 复查提出）。配置改回 1、进
    /// 全屏或"减少透明度"都走这条路；反过来变透明时没有这个问题，当场切。
    #[test]
    #[cfg(target_os = "macos")]
    fn going_opaque_draws_one_opaque_frame_before_the_layer_turns_opaque() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let q = |a: f32| (a * 255.0).round() / 255.0;
        let set_opacity = |h: &mut Offscreen, opacity: f32| {
            h.app.config.window.background_opacity = opacity;
            h.app.apply_config(&reload::Changes {
                window: true,
                ..Default::default()
            });
        };
        // 发出去的窗口背景不透明度和模糊开关；layer 是否 opaque；渲染器按多少 alpha 画；要不要下一帧
        let look = |h: &mut Offscreen| {
            let mut backgrounds = Vec::new();
            let mut blur = Vec::new();
            drain(&mut h.app, |effect| match effect {
                Effect::Window(WIN, WindowEffect::SetBackground { opacity, .. }) => {
                    backgrounds.push(opacity)
                }
                Effect::Window(WIN, WindowEffect::SetBackdrop { blur: on, .. }) => blur.push(on),
                _ => {}
            });
            let alpha = h.app.windows.view(WIN).unwrap().renderer.background_alpha();
            let mut wanted = Vec::new();
            h.app.take_frames_wanted(&mut wanted);
            (
                backgrounds,
                blur,
                h._layer.isOpaque(),
                alpha,
                wanted == [WIN],
            )
        };
        let frame = |h: &mut Offscreen| {
            h.app.take_frames_wanted(&mut Vec::new());
            h.app.render(WIN);
            look(h)
        };
        // surface 的 configure 次数：每次都要等 GPU，改的当下不该来回切 alpha mode
        let configures = |h: &Offscreen| {
            h.app
                .windows
                .view(WIN)
                .unwrap()
                .renderer
                .surface_configure_count()
        };
        h.app.config.window.background_blur = true;
        set_opacity(&mut h, 0.5);
        frame(&mut h);
        assert!(!h._layer.isOpaque());

        for how in ["config", "force opaque"] {
            let before = configures(&h);
            match how {
                "config" => set_opacity(&mut h, 1.0),
                _ => h.app.set_force_opaque(WIN, true),
            }
            // 改的当下什么都不切，只要一帧
            assert_eq!(look(&mut h), (vec![], vec![], false, 1.0, true), "{how}");
            assert_eq!(configures(&h), before, "{how}");
            // 第一帧按不透明画，layer 和窗口还是非 opaque，模糊留着，再要一帧
            assert_eq!(frame(&mut h), (vec![], vec![], false, 1.0, true), "{how}");
            // 第二帧才切
            assert_eq!(
                frame(&mut h),
                (vec![1.0], vec![false], true, 1.0, false),
                "{how}"
            );
            assert_eq!(configures(&h), before + 1, "{how}");
            // 变透明：当场切
            match how {
                "config" => set_opacity(&mut h, 0.5),
                _ => h.app.set_force_opaque(WIN, false),
            }
            assert_eq!(
                look(&mut h),
                (vec![q(0.5)], vec![], false, q(0.5), true),
                "{how}"
            );
            assert_eq!(
                frame(&mut h),
                (vec![], vec![true], false, q(0.5), false),
                "{how}"
            );
        }

        // 切到一半又改回透明：直接回去，不切 opaque。窗口一直是 0.5，不重发背景
        for frames_between in [0, 1] {
            set_opacity(&mut h, 1.0);
            for _ in 0..frames_between {
                frame(&mut h);
            }
            set_opacity(&mut h, 0.5);
            let (backgrounds, _, opaque, ..) = look(&mut h);
            assert!(!opaque, "{frames_between}");
            assert_eq!(backgrounds, Vec::<f32>::new(), "{frames_between}");
            for _ in 0..2 {
                let (backgrounds, _, opaque, ..) = frame(&mut h);
                assert!(!opaque, "{frames_between}");
                assert_eq!(backgrounds, Vec::<f32>::new(), "{frames_between}");
            }
        }
    }

    /// 背景模糊（kelp-render.md §7.7）只在默认背景实际透明时开：配置打开、不透明度小于 1、没有暂时
    /// 退回不透明。默认设置一次 SetBackdrop 也不发（前端也就不建这一层），之后只在变化时发。画帧时
    /// 才同步。
    #[test]
    fn background_blur_follows_the_effective_opacity() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let backdrops = |h: &mut Offscreen| {
            // 回到不透明时第二帧才撤模糊
            h.app.render(WIN);
            h.app.render(WIN);
            let mut sent = Vec::new();
            drain(&mut h.app, |effect| {
                if let Effect::Window(WIN, WindowEffect::SetBackdrop { blur, glass }) = effect {
                    sent.push((blur, glass));
                }
            });
            sent
        };
        assert_eq!(backdrops(&mut h), []);
        let reload = |h: &mut Offscreen, blur: bool, opacity: f32| {
            h.app.config.window.background_blur = blur;
            h.app.config.window.background_opacity = opacity;
            h.app.apply_config(&reload::Changes {
                window: true,
                ..Default::default()
            });
            backdrops(h)
        };
        assert_eq!(reload(&mut h, true, 1.0), [], "不透明时不模糊");
        assert_eq!(reload(&mut h, true, 0.8), [(true, None)]);
        assert_eq!(reload(&mut h, true, 0.6), [], "没变时不重发");
        h.app.set_force_opaque(WIN, true);
        assert_eq!(backdrops(&mut h), [(false, None)], "全屏、减少透明度");
        h.app.set_force_opaque(WIN, false);
        assert_eq!(backdrops(&mut h), [(true, None)]);
        assert_eq!(reload(&mut h, false, 0.6), [(false, None)]);
    }

    /// 玻璃侧栏（kelp-render.md §7.7）：设置开着、前端说能用、侧栏展开时，layer 改成非 opaque，玻璃
    /// 的 frame 跟着这一帧画的侧栏走（拖到待收起时侧栏往外退），侧栏不画底色。任何一个条件不满足，
    /// 都回到纯色侧栏和 opaque 的 layer。opaque 和非 opaque 之间切换时隔一帧实底，并要下一帧。
    /// 只在变化时发 SetBackdrop；侧栏在动时 present 走 CA 事务。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_glass_sidebar_follows_the_drawn_strip() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        let strip = h.app.windows.view(WIN).unwrap().chrome.tab_strip;
        assert!(strip.w > 0.0);
        let margin = |r: Rect| Rect {
            w: r.w + GLASS_MARGIN,
            ..r
        };
        let solid = {
            let w = h.app.windows.view(WIN).unwrap();
            chrome_colors(&w.renderer.theme().ui, w.focused, false)
                .tab_bar_bg
                .a
        };
        assert_ne!(solid, 0);
        // 画一帧，返回这一帧发的 SetBackdrop、layer 是否 opaque、侧栏底色的 alpha，以及画完后要不要
        // 下一帧（别的原因也可能要，所以只在切换时检查）
        let step = |h: &mut Offscreen| {
            h.app.take_frames_wanted(&mut Vec::new());
            h.app.render(WIN);
            let mut sent = Vec::new();
            drain(&mut h.app, |effect| {
                if let Effect::Window(WIN, WindowEffect::SetBackdrop { blur, glass }) = effect {
                    sent.push((blur, glass));
                }
            });
            let w = h.app.windows.view(WIN).unwrap();
            let bg = w.tab_bar.as_ref().unwrap().colors.tab_bar_bg.a;
            let mut wanted = Vec::new();
            h.app.take_frames_wanted(&mut wanted);
            ((sent, h._layer.isOpaque(), bg), wanted == [WIN])
        };
        // 打开：先切非 opaque、发玻璃，侧栏还是实底；下一帧挖洞
        let turn_on = |h: &mut Offscreen, frame: Rect, case: &str| {
            let (first, again) = step(h);
            assert_eq!(first, (vec![(false, Some(frame))], false, solid), "{case}");
            assert!(again, "{case}");
            assert_eq!(step(h).0, (vec![], false, 0), "{case}");
        };
        // 关掉：先画实底、玻璃留着；下一帧切回 opaque、撤掉玻璃
        let turn_off = |h: &mut Offscreen, case: &str| {
            let (first, again) = step(h);
            assert_eq!(first, (vec![], false, solid), "{case}");
            assert!(again, "{case}");
            assert_eq!(step(h).0, (vec![(false, None)], true, solid), "{case}");
        };
        assert_eq!(step(&mut h).0, (vec![], true, solid), "前端还没说能用");

        h.app.set_glass_available(WIN, true);
        turn_on(&mut h, margin(strip), "能用了");
        assert_eq!(step(&mut h).0, (vec![], false, 0), "没变时不重发");
        assert!(!h._layer.presentsWithTransaction());

        // 拖到待收起：侧栏往外退 50，宽度不变；在动，present 走事务
        ws_mut(&mut h.app).sidebar_collapsing = Some(50.0);
        let out = Rect {
            x: strip.x - 50.0,
            ..strip
        };
        assert_eq!(step(&mut h).0, (vec![(false, Some(margin(out)))], false, 0));
        assert!(h._layer.presentsWithTransaction());
        ws_mut(&mut h.app).sidebar_collapsing = None;
        assert_eq!(
            step(&mut h).0,
            (vec![(false, Some(margin(strip)))], false, 0)
        );
        assert!(!h._layer.presentsWithTransaction());

        // 背景透明：不伸余量，模糊照常
        h.app.config.window.background_blur = true;
        h.app.config.window.background_opacity = 0.8;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
        assert_eq!(step(&mut h).0, (vec![(true, Some(strip))], false, 0));
        h.app.config.window.background_blur = false;
        h.app.config.window.background_opacity = 1.0;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
        assert_eq!(
            step(&mut h).0,
            (vec![(false, Some(margin(strip)))], false, 0)
        );

        // 设置热重载，并要一帧
        let reload = |h: &mut Offscreen, glass: bool| {
            h.app.take_frames_wanted(&mut Vec::new());
            h.app.config.window.sidebar_glass = glass;
            h.app.apply_config(&reload::Changes {
                window: true,
                ..Default::default()
            });
            let mut wanted = Vec::new();
            h.app.take_frames_wanted(&mut wanted);
            assert_eq!(wanted, [WIN], "{glass}");
        };
        reload(&mut h, false);
        turn_off(&mut h, "设置关掉");
        reload(&mut h, true);
        turn_on(&mut h, margin(strip), "设置打开");

        // 收起（直接到位）、展开
        h.app.set_reduce_motion(true);
        h.app.perform(WIN, Action::ToggleSidebar);
        turn_off(&mut h, "收起");
        h.app.perform(WIN, Action::ToggleSidebar);
        turn_on(&mut h, margin(strip), "展开");

        // "减少透明度"：前端说不能用了。画帧之外只要求重画，等画帧时按那一帧的布局同步
        h.app.set_glass_available(WIN, false);
        assert!(h.app.windows.view(WIN).unwrap().glass.is_some());
        turn_off(&mut h, "减少透明度");
        h.app.set_glass_available(WIN, true);
        turn_on(&mut h, margin(strip), "恢复");

        // 关到一半又打开：layer 还是非 opaque，直接挖洞
        h.app.set_glass_available(WIN, false);
        assert_eq!(step(&mut h).0, (vec![], false, solid));
        h.app.set_glass_available(WIN, true);
        assert_eq!(step(&mut h).0, (vec![], false, 0));

        // 上方布局没有侧栏
        h.app.config.window.tab_position = TabPlacement::Top;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
        turn_off(&mut h, "上方布局");
    }

    /// 玻璃侧栏开着时，画帧把侧栏挖空：侧栏里没画东西的地方全透明，网格照样不透明。关掉后侧栏
    /// 回到实底。换成离屏渲染器才读得回像素。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_glass_sidebar_is_cut_out_of_the_frame() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        let cfg = crate::setup::render_config(&h.app.config);
        let w = h.app.windows.view_mut(WIN).unwrap();
        w.renderer = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            (1000, 600),
            1.0,
            cfg,
            Arc::new(|| {}),
        )
        .unwrap();
        h.app.fonts_changed(WIN);
        let (strip, grid) = {
            let c = &h.app.windows.view(WIN).unwrap().chrome;
            (c.tab_strip, c.grid)
        };
        // 侧栏底部的正中（只有一个 tab，那里没有内容），和网格的正中
        let points = [
            (strip.x + strip.w / 2.0, strip.y + strip.h - 10.0),
            (grid.x + grid.w / 2.0, grid.y + grid.h / 2.0),
        ];
        let alphas = |h: &mut Offscreen| {
            h.app.render(WIN);
            let (width, _, px) = h
                .app
                .windows
                .view(WIN)
                .unwrap()
                .renderer
                .read_offscreen()
                .unwrap();
            points.map(|(x, y)| px[(y as usize * width as usize + x as usize) * 4 + 3])
        };
        assert_eq!(alphas(&mut h), [255, 255]);
        h.app.set_glass_available(WIN, true);
        // 第一帧先切非 opaque，侧栏还是实底
        assert_eq!(alphas(&mut h), [255, 255]);
        assert_eq!(alphas(&mut h), [0, 255]);
        h.app.set_glass_available(WIN, false);
        assert_eq!(alphas(&mut h), [255, 255]);
        assert_eq!(alphas(&mut h), [255, 255]);
    }

    /// 玻璃关掉或者用不了时，画出来的和没有玻璃时逐字节一样（a5b 复查：一次性的 A/B 换成留在仓库里
    /// 的测试）。左、右、上三种布局，不透明度 1 和 0.5，各画四帧：平时、窗口失焦、拖到待收起 50 pt、
    /// 收起。两个 tab，活动的那个分屏，失焦的 pane 有选区，另一个 pane 用 OSC 11 换了背景。
    /// 不透明度 1 时整帧没有透明的像素。对照：玻璃打开时左右布局的第一帧不一样，说明比得出差别。
    #[test]
    #[cfg(target_os = "macos")]
    fn glass_off_draws_exactly_like_no_glass() {
        let frames = |placement: TabPlacement, opacity: f32, glass: bool, available: bool| {
            let clip = clipboard();
            let mut app = session(&clip, Arc::new(NoWake));
            app.config.window.tab_position = placement;
            app.config.window.background_opacity = opacity;
            app.config.window.sidebar_glass = glass;
            app.config.cursor.blink = false;
            let mut h = offscreen_at(app, (1000, 600), 1.0);
            open_fake_tab(&mut h.app, "exec sleep 30", None);
            let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
            let second = split_fake(&mut h.app, first.tab, "exec sleep 30");
            *first.span.lock().unwrap() = Some(kelp_core::SelectionSpan {
                start: kelp_core::ViewPoint { col: 0, row: 0 },
                end: kelp_core::ViewPoint { col: 6, row: 1 },
                rectangular: false,
            });
            *second.bg.lock().unwrap() = Some(kelp_core::Rgb::new(40, 60, 90));
            let mut cfg = crate::setup::render_config(&h.app.config);
            // 字形同步画完，几次画帧之间不差字
            cfg.glyphs.sync_budget = Duration::from_secs(5);
            let w = h.app.windows.view_mut(WIN).unwrap();
            w.renderer = Renderer::new_offscreen(
                GpuContext::new().unwrap(),
                (1000, 600),
                1.0,
                cfg,
                Arc::new(|| {}),
            )
            .unwrap();
            h.app.fonts_changed(WIN);
            h.app.set_glass_available(WIN, available);
            let mut out = Vec::new();
            let mut shot = |h: &mut Offscreen| {
                // 两帧：玻璃打开时第二帧才挖洞
                for _ in 0..2 {
                    h.app.render(WIN);
                }
                let w = h.app.windows.view(WIN).unwrap();
                out.push(w.renderer.read_offscreen().unwrap().2);
            };
            shot(&mut h);
            h.app.focus_changed(WIN, false);
            shot(&mut h);
            h.app.focus_changed(WIN, true);
            ws_mut(&mut h.app).sidebar_collapsing = Some(50.0);
            shot(&mut h);
            ws_mut(&mut h.app).sidebar_collapsing = None;
            h.app.set_reduce_motion(true);
            h.app.perform(WIN, Action::ToggleSidebar);
            shot(&mut h);
            out
        };
        for placement in [TabPlacement::Left, TabPlacement::Right, TabPlacement::Top] {
            for opacity in [1.0, 0.5] {
                let case = format!("{placement:?} opacity {opacity}");
                let plain = frames(placement, opacity, false, false);
                if opacity == 1.0 {
                    for (i, px) in plain.iter().enumerate() {
                        assert!(
                            px.chunks(4).all(|p| p[3] == 255),
                            "{case} frame {i} has transparent pixels"
                        );
                    }
                }
                for (glass, available) in [(false, true), (true, false)] {
                    let got = frames(placement, opacity, glass, available);
                    for (i, (a, b)) in plain.iter().zip(&got).enumerate() {
                        assert!(
                            a == b,
                            "{case} glass {glass} available {available}: frame {i} differs"
                        );
                    }
                }
                if opacity == 1.0 && placement != TabPlacement::Top {
                    let on = frames(placement, opacity, true, true);
                    assert!(on[0] != plain[0], "{case}: glass on should differ");
                }
            }
        }
    }

    /// 改名作用于 tab：tab 里每个 pane 都显示这个名字，焦点换到哪个 pane 都一样。
    #[test]
    #[cfg(unix)]
    fn renaming_names_every_pane_of_the_tab() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let first = open_fake_tab(&mut app, "exec sleep 30", None);
        let second = split_fake(&mut app, first.tab, "exec sleep 30");
        let other = open_fake_tab(&mut app, "exec sleep 30", None);
        app.rename_tab(first.tab, Some("work"));
        let title = |p: PaneId| app.panes.get(p).map(|p| p.title.clone());
        assert_eq!(title(first.pane).as_deref(), Some("work"));
        assert_eq!(title(second.pane).as_deref(), Some("work"));
        assert_ne!(title(other.pane).as_deref(), Some("work"));
    }

    /// session list 列出每个 pane；active 只给活动 tab 的焦点 pane。tab 上的"退出"要所有 pane
    /// 都退出了才算。
    #[test]
    #[cfg(unix)]
    fn split_tabs_list_every_pane() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let first = open_fake_tab(&mut app, "exec sleep 30", None);
        let second = split_fake(&mut app, first.tab, "exec sleep 30");
        let list = app.session_list(false);
        let ids = |p: PaneId| app.panes.get(p).unwrap().pane_id.clone();
        let shown: Vec<_> = list
            .iter()
            .map(|s| (s.pane_id.clone(), s.tab_index, s.active))
            .collect();
        assert_eq!(
            shown,
            [(ids(first.pane), 0, false), (ids(second.pane), 0, true)]
        );
        let now = Instant::now();
        // 先退出树里靠后的那个：只看最后一个 pane 的话会错当成整个 tab 退出了
        app.main_message(MainMsg::ChildExit(second.pane, None));
        assert!(!app.tab_shown(first.tab, now).exited, "one pane still runs");
        app.main_message(MainMsg::ChildExit(first.pane, None));
        assert!(app.tab_shown(first.tab, now).exited);
    }

    /// 分屏以后每个 pane 按自己在布局里的矩形 resize，画帧时画出两个 pane 和一条分隔线。
    #[test]
    #[cfg(target_os = "macos")]
    fn split_panes_are_sized_by_their_rects() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
        h.app.render(WIN);
        let whole = h.app.windows.view(WIN).unwrap().grid.current();
        let last_size = |fake: &FakeTab| {
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find_map(|c| match c {
                    crate::fake_core::Call::Resize(size) => Some(*size),
                    _ => None,
                })
        };
        let (l, r) = (last_size(&left).unwrap(), last_size(&right).unwrap());
        assert_eq!((l.rows, r.rows), (whole.rows, whole.rows));
        assert!(
            l.cols >= MIN_PANE_COLUMNS && r.cols >= MIN_PANE_COLUMNS,
            "{l:?} {r:?}"
        );
        assert!(l.cols + r.cols <= whole.cols, "{l:?} {r:?} in {whole:?}");
        assert!(l.cols.abs_diff(r.cols) <= 1, "halves: {l:?} {r:?}");
        let w = h.app.windows.view(WIN).unwrap();
        assert_eq!(w.split_layout.panes.len(), 2);
        assert_eq!(w.split_layout.dividers.len(), 1);
        // 放大：只画焦点 pane，占满整个区域
        h.app.perform(WIN, Action::ZoomPane);
        h.app.render(WIN);
        assert_eq!(last_size(&right).unwrap().cols, whole.cols);
        let w = h.app.windows.view(WIN).unwrap();
        assert_eq!(w.split_layout.panes.len(), 1);
    }

    /// 窗口是一个不挂在任何窗口上的 CAMetalLayer：不开窗口、不抢焦点（kelp-render
    /// `tests/it/surface_layer.rs` 的做法）。wgpu-hal 建 surface 时自己 retain
    /// 了 layer（wgpu-hal 30.0.1 `metal/surface.rs:46-48`），字段按声明顺序 drop（Session
    /// 先放掉渲染器、layer 后放）只是多一层保险。
    #[cfg(target_os = "macos")]
    struct Offscreen {
        app: Session,
        _layer: objc2::rc::Retained<objc2_quartz_core::CAMetalLayer>,
        /// [`Offscreen::attach`] 接上的别的窗口的 layer。
        more: Vec<objc2::rc::Retained<objc2_quartz_core::CAMetalLayer>>,
    }

    #[cfg(target_os = "macos")]
    impl Offscreen {
        /// 再接一个 800×500 的离屏窗口 `win`，带上 `seed`，然后定下网格（前端显示窗口后第一次
        /// set_titlebar）。
        fn attach(&mut self, win: WindowId, seed: u64, mode: ChromeMode) {
            self.attach_unlaid(win, seed, mode);
            self.app.set_titlebar(win, TitlebarMetrics::default());
        }

        /// 只 attach，前端还没报标题栏，窗口还没第一次定下网格。
        fn attach_unlaid(&mut self, win: WindowId, seed: u64, mode: ChromeMode) {
            let layer = objc2_quartz_core::CAMetalLayer::new();
            let ptr = &*layer as *const objc2_quartz_core::CAMetalLayer as *mut std::ffi::c_void;
            // SAFETY: layer 放进 more，比 Session 晚 drop。
            unsafe {
                self.app.attach_window(
                    win,
                    SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
                    (800, 500),
                    2.0,
                    mode,
                    seed,
                )
            }
            .unwrap();
            self.more.push(layer);
        }

        /// `win` 的 tab，按顺序。
        fn tabs(&self, win: WindowId) -> Vec<TabId> {
            self.app.windows.get(win).unwrap().tabs.iter().collect()
        }
    }

    #[cfg(target_os = "macos")]
    fn offscreen(app: Session) -> Offscreen {
        offscreen_at(app, (800, 500), 2.0)
    }

    /// 同 [`offscreen`]，指定窗口的物理像素尺寸和 scale。
    #[cfg(target_os = "macos")]
    fn offscreen_at(app: Session, size: (u32, u32), scale: f64) -> Offscreen {
        offscreen_with(app, size, scale, ChromeMode::Drawn)
    }

    /// 同 [`offscreen_at`]，指定 tab 栏由谁画。
    #[cfg(target_os = "macos")]
    fn offscreen_with(app: Session, size: (u32, u32), scale: f64, mode: ChromeMode) -> Offscreen {
        let mut app = app;
        let layer = objc2_quartz_core::CAMetalLayer::new();
        let ptr = &*layer as *const objc2_quartz_core::CAMetalLayer as *mut std::ffi::c_void;
        // SAFETY: layer 放在 Offscreen 里，比 Session 晚 drop。
        unsafe {
            app.attach_window(
                WIN,
                SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
                size,
                scale,
                mode,
                0,
            )
        }
        .unwrap();
        Offscreen {
            app,
            _layer: layer,
            more: Vec::new(),
        }
    }

    /// 派发到现在为止的效果，交给 `apply`。
    fn drain(app: &mut Session, mut apply: impl FnMut(Effect)) {
        EffectQueue::drain(app, |app| &mut app.effects, |_, effect| apply(effect));
    }

    #[test]
    #[cfg(unix)]
    fn paste_right_after_a_clipboard_write_reads_the_new_text() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let pane = open_fake_tab(&mut app, "exec sleep 30", None).pane;
        // 同一批消息里：程序用 OSC 52 写剪贴板，紧跟着用户按 ⌘V。写要在这一批里就生效。
        app.main_message(MainMsg::CoreEvents(
            pane,
            vec![TermEvent::ClipboardStore {
                kind: ClipboardKind::Clipboard,
                data: b"new".to_vec(),
            }],
        ));
        app.perform(WIN, Action::Paste);
        assert_eq!(clip.borrow().reads, [Some("new".to_owned())]);
    }

    #[test]
    #[cfg(unix)]
    fn paste_right_after_a_copy_reads_the_selection() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let fake = open_fake_tab(&mut app, "exec sleep 30", None);
        *fake.selection.lock().unwrap() = Some("copied".into());
        // ⌘C 紧跟 ⌘V（键盘和菜单都落到 perform）。
        app.perform(WIN, Action::Copy);
        app.perform(WIN, Action::Paste);
        assert_eq!(clip.borrow().reads, [Some("copied".to_owned())]);
    }

    #[test]
    #[cfg(unix)]
    fn paste_right_after_copy_link_reads_the_link() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let tab = open_fake_tab(&mut app, "exec sleep 30", None).tab;
        // 在链接上右键弹了菜单，选了 Copy Link，紧跟着 ⌘V。
        app.context_target = Some((
            WIN,
            ContextTarget::Grid {
                tab,
                link: Some("https://example.com/a".into()),
            },
        ));
        app.main_message(MainMsg::ContextCommand(context_menu::id(Item::CopyLink)));
        app.perform(WIN, Action::Paste);
        assert_eq!(
            clip.borrow().reads,
            [Some("https://example.com/a".to_owned())]
        );
    }

    /// 右键菜单和就地改名开着时窗口被关（kelp_window_free）：之后才到的选择和改名结果都丢掉。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_late_menu_choice_or_rename_after_detach_is_dropped() {
        let clip = clipboard();
        let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (800, 500), 1.0);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.render(WIN);
        edits(&mut h.app);
        h.app.begin_rename(fake.tab);
        let id = match edits(&mut h.app).as_slice() {
            [Edit::Begin(id, ..)] => *id,
            other => panic!("{other:?}"),
        };
        h.app.context_target = Some((
            WIN,
            ContextTarget::Grid {
                tab: fake.tab,
                link: Some("https://example.com/a".into()),
            },
        ));

        // 挪 tab 栏的几项不看目标是哪个窗口，只靠 detach 清掉菜单的目标挡住。配置写到临时目录。
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        h.app.set_config_path(config.clone());

        h.app.detach_window(WIN);
        h.app.main_message(MainMsg::ContextCommand(context_menu::id(
            Item::MoveTabsLeft,
        )));
        assert!(
            !config.exists(),
            "moved the tabs after the window went away"
        );
        h.app
            .main_message(MainMsg::ContextCommand(context_menu::id(Item::CopyLink)));
        h.app.main_message(MainMsg::InlineEditEnded {
            id,
            text: Some("work".into()),
        });
        assert_eq!(clip.borrow().text.as_deref(), Some("old"));
        // detach 兜底关掉了窗口的 tab，迟到的改名找不到 pane，也不会建出来。
        assert!(h.app.panes.get(fake.pane).is_none());
        assert!(!h.app.panes.values().any(|p| p.title == "work"));
    }

    fn clipboard_with(
        fill: impl FnOnce(&mut FakeClipboard),
    ) -> Rc<std::cell::RefCell<FakeClipboard>> {
        let mut clip = FakeClipboard {
            change_count: 1,
            ..Default::default()
        };
        fill(&mut clip);
        Rc::new(std::cell::RefCell::new(clip))
    }

    /// 只有图片：存成临时 PNG，粘贴它转义后的路径；同一份剪贴板内容再粘贴用同一个文件；
    /// 退出时删掉。
    #[test]
    #[cfg(unix)]
    fn pasting_an_image_pastes_the_path_of_a_saved_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let png = b"\x89PNG fake".to_vec();
        let clip = clipboard_with(|c| c.png = Some(png.clone()));
        let mut app = session(&clip, Arc::new(NoWake));
        app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let fake = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        finish_image_pastes(&mut app);
        app.perform(WIN, Action::Paste);
        let dir = tmp
            .path()
            .join(format!("Kelp/paste/{}", std::process::id()));
        let saved: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(saved.len(), 1, "{saved:?}");
        assert_eq!(std::fs::read(&saved[0]).unwrap(), png);
        let path = paste::escape_paths(&saved);
        assert_eq!(fake.pasted(), [path.clone(), path]);
        assert_eq!(
            clip.borrow().png_reads,
            1,
            "the second paste reuses the file"
        );
        app.shutdown();
        assert!(!saved[0].exists(), "removed on quit");
    }

    /// 图片太大：不粘贴，在窗口上提示（贴了没反应又没提示是最糟的）。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_too_large_image_is_reported() {
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png_error = Some(paste::PngError::TooLarge { bytes: 100 << 20 });
            c.png_gate = Some(gate.clone());
        });
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::Paste);
        assert_eq!(notices(&mut h.app), [], "told once the read is done");
        gate.open();
        finish_image_pastes(&mut h.app);
        assert_eq!(
            notices(&mut h.app),
            [(
                "The image is too large to paste.".to_owned(),
                "The image is about 105 MB. Images up to 67 MB can be pasted.".to_owned()
            )]
        );
        assert_eq!(fake.pasted(), Vec::<String>::new());
    }

    /// 派发到现在为止的效果，收下这个窗口弹出的提示（标题、正文）。
    #[cfg(target_os = "macos")]
    fn notices(app: &mut Session) -> Vec<(String, String)> {
        let mut notices = Vec::new();
        drain(app, |effect| {
            if let Effect::Window(WIN, WindowEffect::ShowSheet { sheet, .. }) = effect
                && let crate::dialog::SheetSpec::Notice(notice) = sheet
            {
                notices.push((notice.title, notice.body));
            }
        });
        notices
    }

    /// 每种提示的标题都是完整的句子（`Sheets::notice` 里的 debug_assert 查）：这里把每个标题都
    /// 弹一次。贴图失败的两种由上下的贴图测试弹。
    #[test]
    #[cfg(target_os = "macos")]
    fn notice_titles_are_sentences() {
        let clip = clipboard_with(|_| {});
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.app.move_tabs_failed("detail");
        h.app.settings_failed("detail");
        h.app
            .notice(NoticeKind::Config, SETTINGS_NOT_APPLIED, "detail");
        h.app.image_unusable(paste::PngError::TooLargeToConvert);
        let app = &mut h.app;
        Session::announce_gpu_loss(app.windows.view_mut(WIN).unwrap(), &mut app.effects, "test");
        let titles: Vec<String> = notices(&mut h.app).into_iter().map(|(t, _)| t).collect();
        assert_eq!(
            titles,
            ["Kelp couldn't move the tabs."],
            "the rest wait in line"
        );
    }

    /// 读出来的 PNG 超过上限（读的时候没报，比如平台估算偏小）：存图前拦下，一样提示。
    #[test]
    #[cfg(target_os = "macos")]
    fn an_image_over_the_limit_is_not_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let clip = clipboard_with(|c| c.png = Some(vec![0; paste::MAX_IMAGE_BYTES + 1]));
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::Paste);
        finish_image_pastes(&mut h.app);
        assert_eq!(
            notices(&mut h.app),
            [(
                "The image is too large to paste.".to_owned(),
                "The image is about 68 MB. Images up to 67 MB can be pasted.".to_owned()
            )]
        );
        assert_eq!(fake.pasted(), Vec::<String>::new());
        assert!(!tmp.path().join("Kelp").exists(), "nothing written");
    }

    /// 存不了图（临时目录的位置是个普通文件）：不粘贴，提示。
    #[test]
    #[cfg(target_os = "macos")]
    fn an_image_that_cannot_be_saved_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("file");
        std::fs::write(&base, b"").unwrap();
        let clip = clipboard_with(|c| c.png = Some(b"\x89PNG fake".to_vec()));
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.app.paste_store = paste::PasteStore::in_dir(&base, std::process::id());
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::Paste);
        finish_image_pastes(&mut h.app);
        let shown = notices(&mut h.app);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0].0, "Kelp couldn't paste the image.");
        assert!(!shown[0].1.is_empty());
        assert_eq!(fake.pasted(), Vec::<String>::new());
    }

    /// 读图时 panic 了：提示，这次不粘贴。读图线程还在，下一次 ⌘V 照常粘贴。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_read_that_panics_is_reported_and_the_next_paste_still_works() {
        let tmp = tempfile::tempdir().unwrap();
        let clip = clipboard_with(|c| {
            c.png = Some(b"\x89PNG one".to_vec());
            c.png_panic = true;
        });
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::Paste);
        finish_image_pastes(&mut h.app);
        assert_eq!(
            notices(&mut h.app),
            [(
                "Kelp couldn't paste the image.".to_owned(),
                "Kelp couldn't read the image from the clipboard.".to_owned()
            )]
        );
        assert_eq!(fake.pasted(), Vec::<String>::new());
        {
            let mut c = clip.borrow_mut();
            c.change_count += 1;
            c.png = Some(b"\x89PNG two".to_vec());
            c.png_panic = false;
        }
        h.app.perform(WIN, Action::Paste);
        finish_image_pastes(&mut h.app);
        let pasted = fake.pasted();
        assert_eq!(pasted.len(), 1, "{pasted:?}");
    }

    /// 读图线程意外没了（发不进去）：排在它那里的读图作废，提示一次，记录清掉（不然之后都在
    /// 等它），起新线程读这一次。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_lost_image_reader_is_replaced_and_its_pastes_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png = Some(b"\x89PNG one".to_vec());
            c.png_gate = Some(gate.clone());
        });
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::Paste);
        // 线程没了：换成一个收不到的发送端（原来的线程收到"不要了"，读完第一张也不存）。
        let (tx, rx) = mpsc::channel();
        drop(rx);
        h.app.image_worker = Some(ImageWorker {
            tx,
            alive: Arc::new(AtomicBool::new(true)),
        });
        {
            let mut c = clip.borrow_mut();
            c.change_count += 1;
            c.png = Some(b"\x89PNG two".to_vec());
            c.png_gate = None;
        }
        h.app.perform(WIN, Action::Paste);
        assert_eq!(
            notices(&mut h.app),
            [(
                "Kelp couldn't paste an earlier image.".to_owned(),
                "Kelp stopped reading it before it finished. Copy the image again to paste it."
                    .to_owned()
            )]
        );
        gate.open();
        finish_image_pastes(&mut h.app);
        let dir = tmp
            .path()
            .join(format!("Kelp/paste/{}", std::process::id()));
        let saved: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(saved.len(), 1, "{saved:?}");
        assert_eq!(std::fs::read(&saved[0]).unwrap(), b"\x89PNG two");
        assert_eq!(fake.pasted(), [paste::escape_paths(&saved)]);
    }

    /// 读图线程没了，但作废的那张图等着的 pane 都退出了：不提示，这一次照常贴进现在的 pane。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_lost_image_reader_says_nothing_when_no_pane_is_waiting() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png = Some(b"\x89PNG one".to_vec());
            c.png_gate = Some(gate.clone());
        });
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::Paste);
        let second = split_fake(&mut h.app, first.tab, "exec sleep 30");
        h.app.panes.get_mut(first.pane).unwrap().exited = Some(None);
        let (tx, rx) = mpsc::channel();
        drop(rx);
        h.app.image_worker = Some(ImageWorker {
            tx,
            alive: Arc::new(AtomicBool::new(true)),
        });
        {
            let mut c = clip.borrow_mut();
            c.change_count += 1;
            c.png = Some(b"\x89PNG two".to_vec());
            c.png_gate = None;
        }
        h.app.perform(WIN, Action::Paste);
        assert_eq!(notices(&mut h.app), []);
        gate.open();
        finish_image_pastes(&mut h.app);
        assert_eq!(first.pasted(), Vec::<String>::new());
        assert_eq!(second.pasted().len(), 1);
    }

    /// 退出（`shutdown`）以后读图线程不再干活：排着的不读，正在读的读完不存，不会把清理掉的
    /// 目录建回来。
    #[test]
    #[cfg(unix)]
    fn image_reads_stop_after_shutdown() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png = Some(b"\x89PNG one".to_vec());
            c.png_gate = Some(gate.clone());
        });
        let started = clip.borrow().png_started.clone();
        let mut app = session(&clip, Arc::new(NoWake));
        app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        {
            let mut c = clip.borrow_mut();
            c.change_count += 1;
            c.png = Some(b"\x89PNG two".to_vec());
            c.png_gate = None;
        }
        app.perform(WIN, Action::Paste);
        let deadline = Instant::now() + Duration::from_secs(5);
        while started.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "the first read never started");
            std::thread::sleep(Duration::from_millis(5));
        }
        app.shutdown();
        gate.open();
        // 给读图线程一点时间：没停下的话第二张会读，第一张会存。
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(
            !tmp.path().join("Kelp").exists(),
            "nothing written after shutdown"
        );
    }

    /// 剪贴板换了图再按 ⌘V：只有一个读图线程，后一张等前一张读完才读，按按下的顺序粘贴。
    #[test]
    #[cfg(unix)]
    fn different_images_are_read_one_at_a_time_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png = Some(b"\x89PNG one".to_vec());
            c.png_gate = Some(gate.clone());
        });
        let mut app = session(&clip, Arc::new(NoWake));
        app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let fake = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        {
            let mut c = clip.borrow_mut();
            c.change_count += 1;
            c.png = Some(b"\x89PNG two".to_vec());
            c.png_gate = None;
        }
        app.perform(WIN, Action::Paste);
        // 第二张不用等 gate，但读图线程卡在第一张上。
        let until = Instant::now() + Duration::from_millis(100);
        while Instant::now() < until {
            app.process_main_queue();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.image_pastes.len(), 2, "the second waits for the first");
        assert_eq!(fake.pasted(), Vec::<String>::new());
        gate.open();
        finish_image_pastes(&mut app);
        let dir = tmp
            .path()
            .join(format!("Kelp/paste/{}", std::process::id()));
        let path_of = |png: &[u8]| {
            std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| std::fs::read(p).unwrap() == png)
                .unwrap()
        };
        let one = paste::escape_paths(&[path_of(b"\x89PNG one")]);
        let two = paste::escape_paths(&[path_of(b"\x89PNG two")]);
        assert_eq!(fake.pasted(), [one, two]);
    }

    /// 有风险的粘贴在等确认时，⌘V（菜单照样会来）和拖放都不读剪贴板、不粘贴：
    /// 不能换掉正在问的确认，也不能绕过它写进程序。
    #[test]
    #[cfg(target_os = "macos")]
    fn nothing_is_pasted_while_a_confirm_is_open() {
        let clip = clipboard_with(|c| c.text = Some("echo hi\n".into()));
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::Paste);
        assert!(
            h.app.windows.view(WIN).unwrap().sheets.asking(),
            "asks first"
        );
        assert_eq!(clip.borrow().reads.len(), 1);

        {
            let mut c = clip.borrow_mut();
            c.change_count += 1;
            c.text = Some("ls".into());
        }
        h.app.perform(WIN, Action::Paste);
        assert_eq!(
            clip.borrow().reads.len(),
            1,
            "the clipboard is not read again"
        );

        h.app.file_dropped(WIN, "/tmp/a.png".into());
        h.app.tick(Instant::now());
        assert_eq!(fake.pasted(), Vec::<String>::new());
        assert!(
            h.app.windows.view(WIN).unwrap().sheets.asking(),
            "still asking"
        );
    }

    /// pane 的子进程已经退出：粘贴了也没人读，剪贴板不读、图不存。
    #[test]
    #[cfg(unix)]
    fn nothing_is_read_for_an_exited_pane() {
        let clip = clipboard_with(|c| {
            c.text = Some("x".into());
            c.png = Some(b"png".to_vec());
        });
        let mut app = session(&clip, Arc::new(NoWake));
        let fake = open_fake_tab(&mut app, "exec sleep 30", None);
        app.main_message(MainMsg::ChildExit(fake.pane, None));
        app.perform(WIN, Action::Paste);
        assert_eq!(clip.borrow().reads, []);
        assert_eq!(clip.borrow().png_reads, 0);
    }

    /// 启动时清掉已经不在的实例留下的粘贴图片，自己的留着。`measuring` 时这几步都不做。
    #[test]
    #[cfg(unix)]
    fn start_sweeps_pastes_left_by_dead_instances() {
        assert_eq!(
            StartSteps::new(false),
            StartSteps {
                bin_dir: true,
                ipc: true,
                sweep_pastes: true
            }
        );
        assert_eq!(
            StartSteps::new(true),
            StartSteps {
                bin_dir: false,
                ipc: false,
                sweep_pastes: false
            }
        );

        let tmp = tempfile::tempdir().unwrap();
        // 一个已经结束、被收掉的进程的 pid（理论上可能被复用，概率可以忽略）。
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        let own = std::process::id();
        for pid in [dead, own] {
            let mut left = paste::PasteStore::in_dir(tmp.path(), pid);
            left.save_png(Some(1), b"png").unwrap();
            std::mem::forget(left);
        }
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.paste_store = paste::PasteStore::in_dir(tmp.path(), own);
        app.sweep_pastes();
        let root = tmp.path().join("Kelp/paste");
        assert!(!root.join(dead.to_string()).exists());
        assert!(root.join(own.to_string()).exists());
    }

    /// 只有 TIFF、太大不转：没有 PNG 的大小可报，提示里不写数字，建议拖文件进来。
    #[test]
    #[cfg(target_os = "macos")]
    fn an_image_too_large_to_convert_is_reported_without_a_size() {
        let clip = clipboard_with(|c| c.png_error = Some(paste::PngError::TooLargeToConvert));
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::Paste);
        finish_image_pastes(&mut h.app);
        assert_eq!(
            notices(&mut h.app),
            [(
                "The image is too large to paste.".to_owned(),
                "The image is too large to convert for pasting. Save it as a file and drag the \
                 file into the window instead."
                    .to_owned()
            )]
        );
        assert_eq!(fake.pasted(), Vec::<String>::new());
    }

    /// 等后台的图片粘贴都回来，处理掉（代替事件循环）。
    #[cfg(unix)]
    fn finish_image_pastes(app: &mut Session) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.process_main_queue();
            if app.image_pastes.is_empty() {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for the image");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// 只有图片的 ⌘V 在后台读，主线程不等。读完粘贴进发起时的 pane，中间切到别的 tab 也一样。
    #[test]
    #[cfg(unix)]
    fn an_image_is_read_in_the_background_and_goes_to_its_pane() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png = Some(b"\x89PNG fake".to_vec());
            c.png_gate = Some(gate.clone());
        });
        let mut app = session(&clip, Arc::new(NoWake));
        app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let first = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        assert_eq!(first.pasted(), Vec::<String>::new(), "not waited for");
        let second = open_fake_tab(&mut app, "exec sleep 30", None);
        assert_eq!(app.active_pane_id(WIN), Some(second.pane));
        gate.open();
        finish_image_pastes(&mut app);
        let pasted = first.pasted();
        assert_eq!(pasted.len(), 1, "{pasted:?}");
        assert!(pasted[0].contains("kelp-paste-"), "{pasted:?}");
        assert_eq!(second.pasted(), Vec::<String>::new());
    }

    /// 同一份剪贴板内容在读的时候再按 ⌘V：不再读一次，只粘贴一次。剪贴板换了内容就另读一次，
    /// 两次各自粘贴。
    #[test]
    #[cfg(unix)]
    fn a_paste_while_the_same_image_is_read_is_not_repeated() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png = Some(b"\x89PNG one".to_vec());
            c.png_gate = Some(gate.clone());
        });
        let mut app = session(&clip, Arc::new(NoWake));
        app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let fake = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        app.perform(WIN, Action::Paste);
        assert_eq!(clip.borrow().png_reads, 1);
        {
            let mut c = clip.borrow_mut();
            c.change_count += 1;
            c.png = Some(b"\x89PNG two".to_vec());
        }
        app.perform(WIN, Action::Paste);
        assert_eq!(clip.borrow().png_reads, 2, "new content is read again");
        gate.open();
        finish_image_pastes(&mut app);
        let pasted = fake.pasted();
        assert_eq!(pasted.len(), 2, "{pasted:?}");
        assert_ne!(pasted[0], pasted[1]);
    }

    /// 同一份图片在读的时候，别的 pane 也按了 ⌘V：只读一次，每个 pane 都收到。先按的 pane 在
    /// 读完之前退出了，后按的照样收到。
    #[test]
    #[cfg(unix)]
    fn every_pane_that_pastes_the_same_image_gets_it() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png = Some(b"\x89PNG fake".to_vec());
            c.png_gate = Some(gate.clone());
        });
        let mut app = session(&clip, Arc::new(NoWake));
        app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let first = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        let second = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        let third = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        assert_eq!(clip.borrow().png_reads, 1);
        app.main_message(MainMsg::ChildExit(first.pane, None));
        gate.open();
        finish_image_pastes(&mut app);
        assert_eq!(first.pasted(), Vec::<String>::new());
        let pasted = second.pasted();
        assert_eq!(pasted.len(), 1, "{pasted:?}");
        assert_eq!(third.pasted(), pasted);
    }

    /// 存好的图片没交给 PasteStore 登记（结果送不回主线程，或者消息没处理就丢了）：删掉文件。
    /// 登记过的不删。
    #[test]
    #[cfg(unix)]
    fn an_unclaimed_saved_image_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let lost = tmp.path().join("lost.png");
        let kept = tmp.path().join("kept.png");
        std::fs::write(&lost, b"png").unwrap();
        std::fs::write(&kept, b"png").unwrap();
        drop(MainMsg::ImageRead(ImageRead {
            id: 0,
            outcome: ImageOutcome::Saved(SavedImage(Some(lost.clone()))),
        }));
        assert!(!lost.exists());
        let claimed = SavedImage(Some(kept.clone())).take();
        assert_eq!(claimed, kept);
        assert!(kept.exists());
    }

    /// 读完的时候发起粘贴的 pane 已经退出：不粘贴。存好的文件照样登记，退出时删掉。
    #[test]
    #[cfg(unix)]
    fn an_image_read_for_an_exited_pane_is_dropped_and_cleaned_up() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png = Some(b"\x89PNG fake".to_vec());
            c.png_gate = Some(gate.clone());
        });
        let mut app = session(&clip, Arc::new(NoWake));
        app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let fake = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        app.main_message(MainMsg::ChildExit(fake.pane, None));
        gate.open();
        finish_image_pastes(&mut app);
        assert_eq!(fake.pasted(), Vec::<String>::new());
        let dir = tmp
            .path()
            .join(format!("Kelp/paste/{}", std::process::id()));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "saved");
        app.shutdown();
        assert!(!dir.exists(), "removed on quit");
    }

    /// 读完发现图片太大，但发起粘贴的 pane 已经退出：不提示（用户已经不在那里了）。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_too_large_image_for_an_exited_pane_is_not_reported() {
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png_error = Some(paste::PngError::TooLargeToConvert);
            c.png_gate = Some(gate.clone());
        });
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::Paste);
        h.app.main_message(MainMsg::ChildExit(fake.pane, None));
        gate.open();
        finish_image_pastes(&mut h.app);
        assert_eq!(notices(&mut h.app), []);
    }

    /// 读的时候剪贴板换了内容（读到的可能是新的图）：照样粘贴。再按 ⌘V 是新的版本号，重新读，
    /// 不会拿到按旧版本号记下的文件。
    #[test]
    #[cfg(unix)]
    fn an_image_read_while_the_clipboard_changed_is_pasted() {
        let tmp = tempfile::tempdir().unwrap();
        let gate = Gate::default();
        let clip = clipboard_with(|c| {
            c.png = Some(b"\x89PNG fake".to_vec());
            c.png_gate = Some(gate.clone());
        });
        let mut app = session(&clip, Arc::new(NoWake));
        app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
        let fake = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        clip.borrow_mut().change_count += 1;
        gate.open();
        finish_image_pastes(&mut app);
        assert_eq!(fake.pasted().len(), 1);
        app.perform(WIN, Action::Paste);
        assert_eq!(clip.borrow().png_reads, 2, "read again");
        finish_image_pastes(&mut app);
        assert_eq!(fake.pasted().len(), 2);
    }

    /// 有文字也有图（Numbers 复制单元格）：贴文字，图片根本不读。
    #[test]
    #[cfg(unix)]
    fn text_wins_over_an_image_and_the_image_is_not_read() {
        let clip = clipboard_with(|c| {
            c.text = Some("a1".into());
            c.png = Some(b"png".to_vec());
        });
        let mut app = session(&clip, Arc::new(NoWake));
        let fake = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        assert_eq!(fake.pasted(), ["a1"]);
        assert_eq!(clip.borrow().png_reads, 0);
    }

    /// Finder 复制的文件：贴转义后的路径，空格分隔；不是绝对路径的丢掉。
    #[test]
    #[cfg(unix)]
    fn pasting_files_pastes_their_escaped_paths() {
        let clip = clipboard_with(|c| {
            c.text = Some("a b.png".into());
            c.files = vec![
                "/tmp/a b.png".into(),
                "relative.png".into(),
                "/tmp/c.png".into(),
            ];
        });
        let mut app = session(&clip, Arc::new(NoWake));
        let fake = open_fake_tab(&mut app, "exec sleep 30", None);
        app.perform(WIN, Action::Paste);
        assert_eq!(fake.pasted(), ["/tmp/a\\ b.png /tmp/c.png"]);
        assert_eq!(clip.borrow().reads, [], "the file name text is not read");
    }

    /// PTY 线程的消息带的是 pane 的号：落在那个 pane 上，不是活动 tab 的 pane。
    #[test]
    #[cfg(unix)]
    fn messages_reach_the_pane_they_name() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let back = open_fake_tab(&mut app, "exec sleep 30", None);
        let front = open_fake_tab(&mut app, "exec sleep 30", None);
        assert_eq!(ws(&app).tabs.active(), Some(front.tab));
        app.main_message(MainMsg::CoreEvents(
            back.pane,
            vec![TermEvent::Title("from the back".into())],
        ));
        app.main_message(MainMsg::ChildExit(back.pane, None));
        let title = |p: PaneId| app.panes.get(p).map(|p| p.title.clone());
        assert_eq!(title(back.pane).as_deref(), Some("from the back"));
        assert_ne!(title(front.pane).as_deref(), Some("from the back"));
        assert!(app.panes.get(back.pane).unwrap().exited.is_some());
        assert!(app.panes.get(front.pane).unwrap().exited.is_none());
        // 关掉 tab 时它的 pane 一起放掉，之后迟到的消息找不到 pane，什么也不做。
        app.close_tab(back.tab);
        assert!(app.panes.get(back.pane).is_none());
        app.main_message(MainMsg::ChildExit(back.pane, None));
        assert!(app.panes.get(front.pane).unwrap().exited.is_none());
    }

    /// 没有 pane 可贴：剪贴板一样都不读（不会为它存图）。
    #[test]
    fn nothing_is_read_without_a_pane() {
        let clip = clipboard_with(|c| {
            c.text = Some("x".into());
            c.png = Some(b"png".to_vec());
        });
        let mut app = session(&clip, Arc::new(NoWake));
        app.perform(WIN, Action::Paste);
        assert_eq!(clip.borrow().reads, []);
        assert_eq!(clip.borrow().png_reads, 0);
    }

    /// 一次拖进来几个文件（winit 一个文件一个事件）：攒到 tick 一次粘贴，空格分隔。别的窗口的
    /// 不算。
    #[test]
    #[cfg(target_os = "macos")]
    fn dropped_files_are_pasted_together_on_tick() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.file_dropped(WIN, "/tmp/a b.png".into());
        h.app.file_dropped(WindowId(99), "/tmp/other.png".into());
        h.app.file_dropped(WIN, "/tmp/c.png".into());
        assert_eq!(fake.pasted(), Vec::<String>::new(), "not before tick");
        h.app.tick(Instant::now());
        assert_eq!(fake.pasted(), ["/tmp/a\\ b.png /tmp/c.png"]);
        h.app.tick(Instant::now());
        assert_eq!(fake.pasted().len(), 1, "pasted once");
    }

    /// Swift 的拖放（`kelp_window_drop_files`、`drop_text`）：落在哪个 pane 就当场粘进哪个，
    /// 不改焦点；落在分隔线上时粘进焦点 pane。相对路径、空的、别的窗口的都不算。
    #[test]
    #[cfg(target_os = "macos")]
    fn drops_go_to_the_pane_under_the_pointer() {
        let (mut h, left, right) = split_window();
        let l = h.app.active_layout(WIN).rect_of(left.pane).unwrap();
        let r = h.app.active_layout(WIN).rect_of(right.pane).unwrap();
        let (x, y) = center(l);
        let at = (f64::from(x), f64::from(y));
        assert!(!h.app.files_dropped_at(
            WIN,
            at,
            vec!["/tmp/a b.png".into(), "rel.png".into(), "/tmp/c".into()],
        ));
        assert_eq!(
            left.pasted(),
            Vec::<String>::new(),
            "a relative path drops the batch"
        );
        assert!(
            h.app
                .files_dropped_at(WIN, at, vec!["/tmp/a b.png".into(), "/tmp/c".into()])
        );
        assert_eq!(left.pasted(), ["/tmp/a\\ b.png /tmp/c"]);
        assert_eq!(right.pasted(), Vec::<String>::new());
        assert_eq!(
            h.app.panes.focused_id(left.tab),
            Some(right.pane),
            "the focus stays"
        );

        let divider = (f64::from((l.x + l.w + r.x) / 2.0), at.1);
        assert!(h.app.text_dropped_at(WIN, divider, "echo hi".into()));
        assert_eq!(right.pasted(), ["echo hi"]);

        assert!(
            !h.app
                .files_dropped_at(WindowId(99), at, vec!["/tmp/x".into()])
        );
        assert!(!h.app.files_dropped_at(WIN, at, vec!["x".into()]));
        assert!(!h.app.files_dropped_at(WIN, at, Vec::new()));
        assert!(!h.app.text_dropped_at(WIN, at, String::new()));
        assert_eq!(left.pasted().len(), 1);
    }

    /// 拖进来的文字和粘贴一样：有风险时先确认；确认开着时再拖什么都不粘。
    #[test]
    #[cfg(target_os = "macos")]
    fn dropped_text_is_guarded_like_a_paste() {
        let (mut h, left, _right) = split_window();
        let (x, y) = center(h.app.active_layout(WIN).rect_of(left.pane).unwrap());
        let at = (f64::from(x), f64::from(y));
        drain(&mut h.app, |_| {});
        assert!(
            h.app.text_dropped_at(WIN, at, "rm -rf ~/x\n".into()),
            "asking counts"
        );
        assert!(
            h.app.windows.view(WIN).unwrap().sheets.asking(),
            "asks first"
        );
        assert_eq!(left.pasted(), Vec::<String>::new());
        assert!(!h.app.files_dropped_at(WIN, at, vec!["/tmp/a".into()]));
        assert!(!h.app.text_dropped_at(WIN, at, "ls".into()));
        assert_eq!(left.pasted(), Vec::<String>::new());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn frame_requests_name_their_window() {
        let clip = clipboard();
        let h = offscreen(session(&clip, Arc::new(NoWake)));
        h.app.redraw(WIN);
        h.app.redraw(WIN);
        let mut wanted = Vec::new();
        h.app.take_frames_wanted(&mut wanted);
        assert_eq!(wanted, [WIN], "requested twice, drawn once");
        wanted.clear();
        h.app.take_frames_wanted(&mut wanted);
        assert_eq!(wanted, [], "taken once");
    }

    /// 没有标题的 tab 有了输出：按 shell 的工作目录算出后备标题，经效果设成窗口标题。
    #[test]
    #[cfg(target_os = "macos")]
    fn output_brings_the_fallback_title_to_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let want = dir.path().file_name().unwrap().to_str().unwrap().to_owned();
        let clip = clipboard();
        let (tx, wakes) = mpsc::channel();
        let mut h = offscreen(session(&clip, Arc::new(ChanWake(tx))));
        // attach_window 排的外观、背景色都是这个窗口的。
        drain(&mut h.app, |effect| {
            assert!(matches!(effect, Effect::Window(WIN, _)), "{effect:?}")
        });
        // 前台一直是 shell（exec 之后 sleep 就是它）：后备标题是工作目录的最后一段。
        open_fake_tab(
            &mut h.app,
            "printf x; exec sleep 30",
            Some(dir.path().into()),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut titles = Vec::new();
        while !titles.contains(&want) {
            let left = deadline.saturating_duration_since(Instant::now());
            if wakes.recv_timeout(left).is_err() {
                panic!("no title {want:?} from the output, got {titles:?}");
            }
            h.app.process_main_queue();
            drain(&mut h.app, |effect| {
                if let Effect::Window(win, WindowEffect::SetTitle(title)) = effect {
                    assert_eq!(win, WIN);
                    titles.push(title);
                }
            });
        }
    }

    /// ⌃⌘S（和侧栏开关）只翻转折叠、宽度不动，并记进状态文件；tab 在上方时什么也不做、
    /// 不写文件。
    #[test]
    fn toggle_sidebar_flips_the_fold_and_saves_it() {
        let session = |placement| {
            let mut config = Config::default();
            config.window.tab_position = placement;
            config.window.sidebar_width = 300.0;
            Session::new(
                Arc::new(NoWake),
                Box::new(FakeHost(Rc::default())),
                None,
                config::Loaded {
                    config,
                    problems: Vec::new(),
                },
                Paths::infer(),
                "0.0.0",
            )
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kelp/state.toml");

        let mut app = session(TabPlacement::Left);
        app.headless_window(WIN);
        app.state_path = Some(path.clone());
        assert!(app.command_state(Some(WIN)).sidebar_shown());
        app.perform(WIN, Action::ToggleSidebar);
        assert_eq!(ws(&app).sidebar, SidebarState::new(300.0, true));
        assert!(!app.command_state(Some(WIN)).sidebar_shown());
        assert_eq!(
            state_file::load(&path),
            state_file::State::new(SidebarState::new(300.0, true), 300.0)
        );
        app.perform(WIN, Action::ToggleSidebar);
        assert_eq!(ws(&app).sidebar, SidebarState::new(300.0, false));
        assert!(!state_file::load(&path).sidebar_collapsed);

        let top_path = dir.path().join("top/state.toml");
        let mut top = session(TabPlacement::Top);
        top.headless_window(WIN);
        top.state_path = Some(top_path.clone());
        top.perform(WIN, Action::ToggleSidebar);
        assert_eq!(ws(&top).sidebar, SidebarState::new(300.0, false));
        assert!(!top_path.exists());
    }

    /// 侧栏滑进滑出：切换时网格马上 resize 到最终尺寸，PTY 只收到一次，动画中途只平移，每帧
    /// 再要一帧；放完后按最终的布局画、不再要帧。还在滑时再按一次，从当前位置往回滑；系统开了
    /// 减弱动态效果时直接到位。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_sidebar_slides_with_one_resize() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen(app);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.render(WIN);
        let resizes = || {
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| matches!(c, crate::fake_core::Call::Resize(_)))
                .count()
        };
        let frame_wanted = |app: &Session| {
            let mut wins = Vec::new();
            app.take_frames_wanted(&mut wins);
            !wins.is_empty()
        };
        let pane_x = |app: &Session| {
            let w = app.windows.view(WIN).unwrap();
            w.split_layout.rect_of(fake.pane).unwrap().x
        };
        // 先把字形画好：字形还在 worker 里时渲染器也会要下一帧，和动画要的分不开。
        let settle = |app: &mut Session| {
            for _ in 0..100 {
                app.render(WIN);
                if !frame_wanted(app) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("frames never settled");
        };
        settle(&mut h.app);
        let before = resizes();
        let open_x = pane_x(&h.app);
        assert!(open_x > 100.0, "{open_x}");

        // 收起：网格马上是最终尺寸（左侧布局收起后从 x 0 开始），画出来的还在侧栏右边。
        h.app.perform(WIN, Action::ToggleSidebar);
        // 切换本身要的那一帧先收掉，下面看的是画完这一帧以后动画自己要的。
        assert!(frame_wanted(&h.app));
        h.app.render(WIN);
        assert_eq!(resizes(), before + 1);
        assert!(ws(&h.app).sidebar_anim.is_some());
        let w = h.app.windows.view(WIN).unwrap();
        assert_eq!(w.chrome.grid.x, 0.0, "hit tests use the final layout");
        let x = pane_x(&h.app);
        assert!(x > 0.0 && x <= open_x, "{x}");
        assert!(
            frame_wanted(&h.app),
            "asks for the next frame while sliding"
        );
        // display link 那条路：画完一帧时取走的是同一个标志，取走以后不再列进 take_frames_wanted。
        let id = h.app.windows.view(WIN).unwrap().id;
        h.app.render(WIN);
        assert!(
            !h.app.take_frame_wanted(WindowId(id.0 + 1)),
            "another window"
        );
        assert!(h.app.take_frame_wanted(id), "the next vsync draws again");
        assert!(!frame_wanted(&h.app), "taken, no REQUEST_FRAME");
        assert!(!h.app.take_frame_wanted(id));

        // 中途再按：从当前位置往回走，不跳到收起的那一端再出发。
        let now = Instant::now();
        let shown = ws(&h.app).sidebar_anim.unwrap().shown(now);
        h.app.perform(WIN, Action::ToggleSidebar);
        let back = ws(&h.app).sidebar_anim.unwrap();
        assert!((back.shown(now) - shown).abs() < 0.05, "{shown}");
        assert!(!back.finished(now));

        // 放完：清掉动画，按最终的布局画，不再要帧；PTY 一共 resize 两次（两次切换各一次）。
        let done = now + crate::sidebar_anim::DURATION;
        assert!(h.app.sliding_chrome(WIN, done).is_none());
        assert!(ws(&h.app).sidebar_anim.is_none());
        // tick 里应用新网格时会要一帧，先收掉。
        h.app.tick(Instant::now());
        frame_wanted(&h.app);
        h.app.render(WIN);
        assert_eq!(pane_x(&h.app), open_x);
        assert!(!frame_wanted(&h.app));
        assert_eq!(resizes(), before + 2);

        // 减弱动态效果：直接到位。
        h.app.set_reduce_motion(true);
        h.app.perform(WIN, Action::ToggleSidebar);
        assert!(ws(&h.app).sidebar_anim.is_none());
        frame_wanted(&h.app);
        h.app.render(WIN);
        assert_eq!(pane_x(&h.app), 0.0);
        assert!(!frame_wanted(&h.app));
        assert_eq!(resizes(), before + 3);
    }

    /// 有没有要画的帧（取走）。
    #[cfg(target_os = "macos")]
    fn take_frames(app: &Session) -> Vec<WindowId> {
        let mut wins = Vec::new();
        app.take_frames_wanted(&mut wins);
        wins
    }

    /// 同一个 WindowId 不能接两次：第二次报错，第一次接上的窗口不动。
    #[test]
    #[cfg(target_os = "macos")]
    fn attaching_the_same_window_twice_fails() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let layer = objc2_quartz_core::CAMetalLayer::new();
        let ptr = &*layer as *const objc2_quartz_core::CAMetalLayer as *mut std::ffi::c_void;
        // SAFETY: 第二次接不上，渲染器不会建，layer 不会被用到。
        let err = unsafe {
            h.app.attach_window(
                WIN,
                SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
                (800, 500),
                2.0,
                ChromeMode::Drawn,
                0,
            )
        }
        .unwrap_err();
        assert!(err.to_string().contains("already attached"), "{err}");
        assert_eq!(h.app.windows.ids(), [WIN]);
    }

    /// 窗口接上时侧栏取状态文件里存的宽度和折叠状态。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_new_window_takes_the_saved_sidebar() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kelp/state.toml");
        let saved = SidebarState::new(260.0, true);
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let config_width = app.config.window.sidebar_width;
        state_file::save(&path, &state_file::State::new(saved, config_width)).unwrap();
        app.set_state_path(Some(path));
        let h = offscreen(app);
        assert_eq!(ws(&h.app).sidebar, saved);
    }

    /// 切 tab 时窗口标题换成新的活动 tab 的。
    #[test]
    #[cfg(target_os = "macos")]
    fn switching_tabs_retitles_the_window() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let second = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.panes.get_mut(first.pane).unwrap().title = "first".into();
        h.app.panes.get_mut(second.pane).unwrap().title = "second".into();
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::SelectTab(0));
        let mut titles = Vec::new();
        drain(&mut h.app, |effect| {
            if let Effect::Window(WIN, WindowEffect::SetTitle(title)) = effect {
                titles.push(title);
            }
        });
        assert_eq!(titles, ["first"]);
    }

    /// 后台 tab 的输出照常解析，但不画；窗口的活动 tab 有输出才要一帧。
    #[test]
    #[cfg(target_os = "macos")]
    fn output_redraws_only_when_the_window_shows_it() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let background = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let shown = open_fake_tab(&mut h.app, "exec sleep 30", None);
        // 第一次有输出时标题会标上活动、tab 栏要重画（后台 tab 也一样），先过掉这一下。
        h.app.main_message(MainMsg::Wakeup(background.pane));
        h.app.main_message(MainMsg::Wakeup(shown.pane));
        take_frames(&h.app);
        h.app.main_message(MainMsg::Wakeup(background.pane));
        assert!(take_frames(&h.app).is_empty());
        h.app.main_message(MainMsg::Wakeup(shown.pane));
        assert_eq!(take_frames(&h.app), [WIN]);
    }

    /// 窗口要画的 pane：唤醒闸拿到这一帧开画才放，中间的输出不再唤醒（不然 display link 那条
    /// 路上持续输出时每秒上万次，macos-shell.md §1.2.1）。不画的 pane 处理 Wakeup 时就放。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_shown_pane_wakes_once_per_frame() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let background = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let shown = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let bg = h.app.panes.get(background.pane).unwrap().wakeup.clone();
        let fg = h.app.panes.get(shown.pane).unwrap().wakeup.clone();
        drain(&mut h.app, |_| {});
        // 每一轮从"闸开着"开始：上一轮最后的 arm 把它设成已发，reset 再放开
        for _ in 0..3 {
            // PTY 线程有输出：arm 成功才发 Wakeup
            assert!(fg.arm());
            h.app.main_message(MainMsg::Wakeup(shown.pane));
            assert_eq!(take_frames(&h.app), [WIN]);
            assert!(!fg.arm(), "held until the frame");
            assert!(!fg.arm());
            h.app.frame(WIN);
            assert!(fg.arm(), "released when the frame starts");
            assert!(!fg.reset());
        }
        assert!(bg.arm());
        h.app.main_message(MainMsg::Wakeup(background.pane));
        assert!(bg.arm(), "a background tab is not drawn, so not held");
        assert_eq!(h.app.windows.view(WIN).unwrap().held_expired, 0);
    }

    /// 拿着闸、帧却不会来：被遮挡时放；前端一直不画，到 WAKEUP_HOLD_MAX 由 tick 放（也排进下次
    /// 醒来的时间）；关窗口时放。
    #[test]
    #[cfg(target_os = "macos")]
    fn held_wakeups_are_released_when_no_frame_comes() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let shown = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let fg = h.app.panes.get(shown.pane).unwrap().wakeup.clone();
        drain(&mut h.app, |_| {});
        let wake = |app: &mut Session| {
            assert!(fg.arm());
            app.main_message(MainMsg::Wakeup(shown.pane));
            assert!(!fg.arm(), "held");
        };

        wake(&mut h.app);
        h.app.occlusion_changed(WIN, true);
        assert!(fg.arm(), "released on occlusion");
        h.app.main_message(MainMsg::Wakeup(shown.pane));
        assert!(fg.arm(), "not held while occluded");
        assert!(!fg.reset());
        h.app.occlusion_changed(WIN, false);

        wake(&mut h.app);
        let since = h.app.windows.view(WIN).unwrap().held_since.unwrap();
        let next = h.app.tick(since + WAKEUP_HOLD_MAX / 2);
        assert!(
            next.is_some_and(|t| t <= since + WAKEUP_HOLD_MAX),
            "{next:?}"
        );
        assert!(!fg.arm(), "still held before the limit");
        h.app.tick(since + WAKEUP_HOLD_MAX);
        assert!(fg.arm(), "released at the limit");
        assert!(!fg.reset());
        assert_eq!(h.app.windows.view(WIN).unwrap().held_expired, 1);

        // 兜底放闸时再要一帧：前端原来要的那一帧已经取走了，拿着期间的输出要有人画
        wake(&mut h.app);
        assert!(!fg.arm(), "more output while held");
        take_frames(&h.app);
        let since = h.app.windows.view(WIN).unwrap().held_since.unwrap();
        h.app.tick(since + WAKEUP_HOLD_MAX);
        assert_eq!(take_frames(&h.app), [WIN], "the held output gets drawn");
        assert!(fg.arm(), "released, not held again");
        assert!(!fg.reset());

        wake(&mut h.app);
        h.app.detach_window(WIN);
        assert!(fg.arm(), "released when the window goes away");
    }

    /// pane 拿着闸被挪到别的窗口：新窗口的帧画过以后又来了输出（不再唤醒），原窗口开画放闸时
    /// 给新窗口要一帧，不然这段输出一直画不出来（ac7 复查）。兜底放闸也一样。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_held_pane_moved_to_another_window_is_redrawn_there() {
        let (from, to) = (WIN, WIN2);
        let mut h = native_window(TabPlacement::Top);
        h.app.set_can_open_windows(true);
        h.app.started = true;
        h.attach(WIN2, 0, ChromeMode::Native);
        let _stays = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let moved = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let gate = h.app.panes.get(moved.pane).unwrap().wakeup.clone();
        drain(&mut h.app, |_| {});
        h.app.frame(WIN);
        h.app.frame(WIN2);

        for fallback in [false, true] {
            if fallback {
                // 挪回 WIN 再来一遍，这次靠兜底放
                h.app.tab_move_to_window(from, moved.tab, 0);
                drain(&mut h.app, |_| {});
                take_frames(&h.app);
            }
            assert!(gate.arm());
            h.app.main_message(MainMsg::Wakeup(moved.pane));
            assert!(
                !h.app.windows.view(from).unwrap().held.is_empty(),
                "held in {from:?}"
            );
            h.app.tab_move_to_window(to, moved.tab, 0);
            drain(&mut h.app, |_| {});
            // 新窗口要的帧前端已经取走了。不真的画：挪过窗口的 pane 现在画会碰上 PaneView 还拿着
            // 原窗口 GPU 设备的缓冲（main 上另一个问题，kelp-d9 在修），这里只看要不要帧。
            take_frames(&h.app);
            assert!(!gate.arm(), "more output, no wakeup");
            if fallback {
                let since = h.app.windows.view(from).unwrap().held_since.unwrap();
                h.app.tick(since + WAKEUP_HOLD_MAX);
            } else {
                h.app.frame(from);
            }
            assert!(
                take_frames(&h.app).contains(&to),
                "the window now showing the pane draws the held output (fallback {fallback})"
            );
            assert!(gate.arm(), "released");
            assert!(!gate.reset());
        }
    }

    /// tick 里各窗口自己的定时：滚动条到时间藏起来要重画；被遮挡时不为闪烁定时；失败帧退避后
    /// 的重试时间算进下一次醒来。
    #[test]
    #[cfg(target_os = "macos")]
    fn tick_runs_the_window_timers() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        let t0 = Instant::now();

        // 滚动条：显示到期，tick 时重画一次。闪烁的定时先清掉，免得它也要帧。
        ws_mut(&mut h.app).scrollbar.scrolled(t0);
        ws_mut(&mut h.app).blink_wake_at = None;
        take_frames(&h.app);
        h.app.tick(t0 + Duration::from_secs(5));
        assert_eq!(take_frames(&h.app), [WIN], "the scrollbar hides");

        // 闪烁的字：看得见时定时，被遮挡时不定时。
        ws_mut(&mut h.app).text_blinking = true;
        h.app.tick(Instant::now());
        assert!(ws(&h.app).blink_wake_at.is_some());
        h.app.occlusion_changed(WIN, true);
        h.app.tick(Instant::now());
        assert_eq!(ws(&h.app).blink_wake_at, None, "occluded");
        h.app.occlusion_changed(WIN, false);
        ws_mut(&mut h.app).text_blinking = false;

        // 连续失败过了马上重试的次数，下一次按退避的时间定时。
        let now = Instant::now();
        let at = {
            let w = h.app.windows.view_mut(WIN).unwrap();
            while w.retry.failed(now) {}
            w.retry.at().unwrap()
        };
        let next = h.app.tick(now);
        assert!(next.is_some_and(|t| t <= at), "{next:?} {at:?}");
    }

    /// 退出时等 PTY 线程收完尸再返回：子进程 150 ms 内不理挂断，shutdown 等到它被挂断为止。
    ///
    /// 时间从 ready 文件的 mtime 算，不从测试线程看到它的时刻算：机器忙的时候测试线程可能晚
    /// 很久才看到，从那时算，正确的实现也会显得"没等"。子进程最早在 mtime 之后 150 ms 才能被
    /// 挂断，所以 shutdown 返回时离 mtime 至少这么久。代价是测试线程晚到 150 ms 以后，不等的
    /// 实现也能过，这种情况只在机器很忙时出现。
    #[test]
    #[cfg(unix)]
    fn shutdown_waits_for_the_ptys() {
        let dir = tempfile::tempdir().unwrap();
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        open_fake_tab(
            &mut app,
            "trap '' HUP; : > ready; sleep 0.15; trap - HUP; exec sleep 30",
            Some(dir.path().to_owned()),
        );
        let ready = dir.path().join("ready");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.exists() {
            assert!(Instant::now() < deadline, "the shell never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        let ready_at = std::fs::metadata(&ready).unwrap().modified().unwrap();
        app.shutdown();
        let took = std::time::SystemTime::now()
            .duration_since(ready_at)
            .unwrap_or_default();
        assert_eq!(app.ptys.live(), 0, "returned {took:?} after ready");
        // 留 10 ms 给文件时间戳和时钟的误差。
        assert!(
            took >= Duration::from_millis(140),
            "returned {took:?} after ready"
        );
    }

    /// 退出时视图的文字来源放掉 pane：之后 Services 问不到已经关掉的内核。
    #[test]
    #[cfg(target_os = "macos")]
    fn shutdown_lets_go_of_the_view_text() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        *fake.selection.lock().unwrap() = Some("picked".into());
        h.app.render(WIN);
        let text = h.app.view_text(WIN).unwrap();
        assert_eq!(text.selection().as_deref(), Some("picked"));
        h.app.shutdown();
        assert_eq!(text.selection(), None);
    }

    /// frame-stats 的钩子：画的帧、按键到它之后有输出再上屏的那一帧都记下，shutdown 时落盘。
    #[test]
    #[cfg(all(feature = "frame-stats", target_os = "macos"))]
    fn frame_stats_record_frames_and_keys() {
        let dir = tempfile::tempdir().unwrap();
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.state_path = Some(dir.path().join("state.toml"));
        app.record_frame_stats("winit");
        let mut h = offscreen(app);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let id = h.app.windows.view(WIN).unwrap().id;
        h.app.render(WIN);
        h.app.key(id, plain_key('a'));
        h.app.main_message(MainMsg::Wakeup(fake.pane));
        h.app.render(WIN);
        h.app.shutdown();
        let file = std::fs::read_dir(dir.path().join("frame-stats"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let text = std::fs::read_to_string(file).unwrap();
        let count = |ev: &str| text.matches(&format!(r#""ev":"{ev}""#)).count();
        assert_eq!(count("start"), 1, "{text}");
        assert!(count("frame") >= 2, "{text}");
        assert_eq!(count("key"), 1, "{text}");
        assert!(text.contains(r#""frontend":"winit""#), "{text}");
    }

    /// 拿着闸时按键、它的回显又不会再唤醒：放闸时补记输出，按键记在这一帧上，不会一直挂着。
    #[test]
    #[cfg(all(feature = "frame-stats", target_os = "macos"))]
    fn a_key_during_a_held_wakeup_settles_on_the_next_frame() {
        let dir = tempfile::tempdir().unwrap();
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.state_path = Some(dir.path().join("state.toml"));
        app.record_frame_stats("swift");
        let mut h = offscreen(app);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let gate = h.app.panes.get(fake.pane).unwrap().wakeup.clone();
        let id = h.app.windows.view(WIN).unwrap().id;
        h.app.render(WIN);
        assert!(gate.arm());
        h.app.main_message(MainMsg::Wakeup(fake.pane));
        h.app.key(id, plain_key('a'));
        // 回显到了，闸还拿着：PTY 线程不发 Wakeup
        assert!(!gate.arm());
        h.app.render(WIN);
        h.app.shutdown();
        let file = std::fs::read_dir(dir.path().join("frame-stats"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let text = std::fs::read_to_string(file).unwrap();
        assert_eq!(text.matches(r#""ev":"key""#).count(), 1, "{text}");
    }

    /// bench 一步里先记 mark 再按键：命令那一串键算进 cat 段，不算进前面的打字段。时间表在过去
    /// 跑（tick 给的 now 早于记 mark 的时刻），按键的时刻要取当下，不能用 tick 的 now。
    #[test]
    #[cfg(feature = "frame-stats")]
    fn bench_keys_belong_to_the_phase_their_step_starts() {
        let dir = tempfile::tempdir().unwrap();
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.state_path = Some(dir.path().join("state.toml"));
        app.record_frame_stats("winit");
        let mut h = offscreen(app);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let t0 = Instant::now() - Duration::from_secs(100);
        h.app.bench = Some(crate::frame_bench::Bench::new(
            "/tmp/f".into(),
            crate::frame_bench::FULL,
            t0,
        ));
        // idle、typing、60 个字母，然后是 cat 那一步。这个 pane 不出提示符、不回显，等提示符和
        // 等回显都等到上限（时间是拨过去的，不用真等）。
        while !h.app.bench.as_ref().unwrap().started_cat() {
            let at = h.app.bench.as_ref().unwrap().wake().unwrap();
            h.app.run_bench(at);
        }
        h.app.main_message(MainMsg::Wakeup(fake.pane));
        h.app.render(WIN);
        h.app.shutdown();
        let file = std::fs::read_dir(dir.path().join("frame-stats"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(file)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let cat = lines.iter().find(|l| l["name"] == "cat").expect("cat mark")["t"]
            .as_u64()
            .unwrap();
        let keys = |after: bool| {
            lines
                .iter()
                .filter(|l| l["ev"] == "key" && (l["t"].as_u64().unwrap() >= cat) == after)
                .count()
        };
        // Ctrl-U、命令、回车在 cat 段；60 个字母在打字段。
        let command = "while :; do cat '/tmp/f' || break; done".len();
        assert_eq!((keys(false), keys(true)), (60, command + 2), "{lines:?}");
    }

    /// 滑动中途网格的位置：左侧布局的 x、y 都在两端之间走（y 不在第一帧就跳到终点）；右侧
    /// 布局网格的 x、y 都不动，侧栏盖在网格上滑。大小一直是终点的。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_grid_moves_smoothly_while_the_sidebar_slides() {
        let between = |v: f32, a: f32, b: f32| a.min(b) < v && v < a.max(b);
        for placement in [TabPlacement::Left, TabPlacement::Right] {
            let clip = clipboard();
            let mut app = session(&clip, Arc::new(NoWake));
            app.config.window.tab_position = placement;
            let mut h = offscreen_at(app, (1000, 600), 1.0);
            open_fake_tab(&mut h.app, "exec sleep 30", None);
            let grid = |app: &Session| app.windows.view(WIN).unwrap().chrome.grid;
            for collapse in [true, false] {
                let case = format!("{placement:?} collapse {collapse}");
                let from = grid(&h.app);
                let t0 = Instant::now();
                h.app.perform(WIN, Action::ToggleSidebar);
                assert_eq!(ws(&h.app).sidebar.collapsed, collapse, "{case}");
                let to = grid(&h.app);
                let half = crate::sidebar_anim::DURATION / 2;
                let mid = h.app.sliding_chrome(WIN, t0 + half).expect(&case).grid;
                assert_eq!((mid.w, mid.h), (to.w, to.h), "{case}");
                if placement == TabPlacement::Left {
                    assert_ne!(from.y, to.y, "{case}");
                    assert!(between(mid.y, from.y, to.y), "{case}: {mid:?}");
                    assert!(between(mid.x, from.x, to.x), "{case}: {mid:?}");
                } else {
                    assert_eq!((from.x, from.y), (to.x, to.y), "{case}");
                    assert_eq!((mid.x, mid.y), (to.x, to.y), "{case}");
                }
                // 放完：清掉动画，下一次切换从头开始。
                assert!(h.app.sliding_chrome(WIN, t0 + 4 * half).is_none(), "{case}");
            }
        }
    }

    /// 侧栏还在滑时按住终点布局的分隔条：动画停在终点，拖动从那里开始。
    #[test]
    #[cfg(target_os = "macos")]
    fn pressing_the_grip_while_sliding_starts_a_drag() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        // 先直接收起（减弱动态效果），再展开：展开的动画还在放。
        h.app.set_reduce_motion(true);
        h.app.perform(WIN, Action::ToggleSidebar);
        assert!(ws(&h.app).sidebar.collapsed);
        h.app.set_reduce_motion(false);
        h.app.perform(WIN, Action::ToggleSidebar);
        assert!(ws(&h.app).sidebar_anim.is_some());
        let g = {
            let w = h.app.windows.view(WIN).unwrap();
            ws(&h.app).tab_layout(w).grip
        };
        assert!(g.w > 0.0);
        let at = (f64::from(g.x + g.w / 2.0), f64::from(g.y + g.h / 2.0));
        h.app.pointer_moved(WIN, at);
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
        assert!(ws(&h.app).sidebar_anim.is_none());
        assert!(ws(&h.app).sidebar_drag.is_some());
    }

    /// 拖分隔条过了收起的界线：先是待收起（宽度停在最小值、网格不 resize、侧栏压暗），松手才
    /// 收起，从松手时画的位置滑过去；拖回界线以内就取消。失焦按没收起处理，停在最小宽度；减弱
    /// 动态效果时松手直接到位。
    #[test]
    #[cfg(target_os = "macos")]
    fn dragging_past_the_threshold_collapses_on_release() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");
        app.state_path = Some(path.clone());
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.render(WIN);
        let resizes = || {
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| matches!(c, crate::fake_core::Call::Resize(_)))
                .count()
        };
        let move_to = |app: &mut Session, x: f32| {
            app.pointer_moved(WIN, (f64::from(x), 300.0));
        };
        let press = |app: &mut Session, pressed| {
            app.mouse_button(WIN, Some(kelp_core::MouseButton::Left), pressed, None);
        };
        // 在分隔条上按下，拖到最窄（还没过界）。
        let grab = |app: &mut Session| {
            let g = {
                let w = app.windows.view(WIN).unwrap();
                ws(app).tab_layout(w).grip
            };
            assert!(g.w > 0.0);
            app.pointer_moved(
                WIN,
                (f64::from(g.x + g.w / 2.0), f64::from(g.y + g.h / 2.0)),
            );
            press(app, true);
            move_to(app, 150.0);
            assert_eq!(
                ws(app).sidebar,
                SidebarState::new(chrome::MIN_SIDEBAR, false)
            );
            assert_eq!(ws(app).sidebar_collapsing, None);
            app.render(WIN);
        };
        let start = ws(&h.app).sidebar;
        grab(&mut h.app);
        let before = resizes();

        // 过界：不收起、不 resize，处在待收起；画出来的边缘比最小宽度再往里退一点。宽度没变，
        // 也要重画出提示。
        let frame_wanted = |app: &Session| {
            let mut wins = Vec::new();
            app.take_frames_wanted(&mut wins);
            !wins.is_empty()
        };
        frame_wanted(&h.app);
        move_to(&mut h.app, 60.0);
        assert!(frame_wanted(&h.app));
        assert_eq!(
            ws(&h.app).sidebar,
            SidebarState::new(chrome::MIN_SIDEBAR, false)
        );
        let over = ws(&h.app).sidebar_collapsing.expect("collapsing");
        assert!(over > 0.0, "{over}");
        assert!(h.app.tab_bar_model(ws(&h.app)).collapsing_sidebar);
        h.app.render(WIN);
        assert_eq!(resizes(), before);
        let drawn = h
            .app
            .sliding_chrome(WIN, Instant::now())
            .expect("drawn sliding");
        let edge = drawn.tab_strip.x + drawn.tab_strip.w;
        assert!((edge - (chrome::MIN_SIDEBAR - over)).abs() <= 1.0, "{edge}");

        // 拖回界线以内：取消，按真实的布局画。
        move_to(&mut h.app, 150.0);
        assert_eq!(ws(&h.app).sidebar_collapsing, None);
        assert!(!h.app.tab_bar_model(ws(&h.app)).collapsing_sidebar);
        assert!(h.app.sliding_chrome(WIN, Instant::now()).is_none());

        // 再过界后松手：收起（宽度回到按下时的），从松手时画的位置滑过去，PTY 只 resize 一次。
        move_to(&mut h.app, 60.0);
        let shown = (chrome::MIN_SIDEBAR - over) / chrome::MIN_SIDEBAR;
        let now = Instant::now();
        press(&mut h.app, false);
        assert_eq!(ws(&h.app).sidebar, SidebarState::new(start.width, true));
        assert_eq!(ws(&h.app).sidebar_collapsing, None);
        let anim = ws(&h.app).sidebar_anim.expect("collapse animation");
        assert!((anim.shown(now) - shown).abs() < 0.05, "{shown}");
        assert!(state_file::load(&path).sidebar_collapsed);
        assert_eq!(state_file::load(&path).sidebar_width, Some(start.width));
        h.app.render(WIN);
        assert_eq!(resizes(), before + 1);

        // 拖到待收起时失焦：不收起，停在最小宽度。
        h.app.set_reduce_motion(true);
        h.app.perform(WIN, Action::ToggleSidebar);
        assert!(!ws(&h.app).sidebar.collapsed);
        grab(&mut h.app);
        move_to(&mut h.app, 60.0);
        assert!(ws(&h.app).sidebar_collapsing.is_some());
        h.app.focus_changed(WIN, false);
        assert_eq!(
            ws(&h.app).sidebar,
            SidebarState::new(chrome::MIN_SIDEBAR, false)
        );
        assert_eq!(ws(&h.app).sidebar_collapsing, None);
        assert!(ws(&h.app).sidebar_anim.is_none());
        assert_eq!(
            state_file::load(&path).sidebar_width,
            Some(chrome::MIN_SIDEBAR)
        );

        // 减弱动态效果：松手直接收起，没有动画。
        h.app.focus_changed(WIN, true);
        grab(&mut h.app);
        move_to(&mut h.app, 60.0);
        press(&mut h.app, false);
        assert!(ws(&h.app).sidebar.collapsed);
        assert!(ws(&h.app).sidebar_anim.is_none());

        // 待收起时按 ⌃⌘S：等于松手，收起，宽度回到按下时的值（不是拖到的最小宽度）；再展开
        // 时不带着提示。
        h.app.set_sidebar(WIN, SidebarState::new(300.0, false));
        grab(&mut h.app);
        move_to(&mut h.app, 60.0);
        h.app.perform(WIN, Action::ToggleSidebar);
        assert_eq!(ws(&h.app).sidebar, SidebarState::new(300.0, true));
        assert_eq!(ws(&h.app).sidebar_collapsing, None);
        assert_eq!(state_file::load(&path).sidebar_width, Some(300.0));
        h.app.perform(WIN, Action::ToggleSidebar);
        assert_eq!(ws(&h.app).sidebar, SidebarState::new(300.0, false));
        assert!(!h.app.tab_bar_model(ws(&h.app)).collapsing_sidebar);
        assert!(h.app.sliding_chrome(WIN, Instant::now()).is_none());

        // 拖到待收起时配置热重载把 tab 换到上方：按取消处理，松手也不收起。
        grab(&mut h.app);
        move_to(&mut h.app, 60.0);
        h.app.config.window.tab_position = TabPlacement::Top;
        h.app.relayout_if_changed(WIN);
        assert_eq!(ws(&h.app).sidebar_collapsing, None);
        assert!(ws(&h.app).sidebar_drag.is_none());
        press(&mut h.app, false);
        assert_eq!(
            ws(&h.app).sidebar,
            SidebarState::new(chrome::MIN_SIDEBAR, false)
        );
        assert!(!state_file::load(&path).sidebar_collapsed);
    }

    /// 换成上方布局：侧栏没了，动画马上清掉，不等下一帧。
    #[test]
    #[cfg(target_os = "macos")]
    fn moving_the_tabs_to_the_top_drops_the_animation() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.perform(WIN, Action::ToggleSidebar);
        assert!(ws(&h.app).sidebar_anim.is_some());
        h.app.config.window.tab_position = TabPlacement::Top;
        h.app.relayout_if_changed(WIN);
        assert!(ws(&h.app).sidebar_anim.is_none());
    }

    /// 菜单的 Enter/Exit Full Screen 照前端推来的标题栏几何回答；没有窗口时不算全屏。
    #[test]
    #[cfg(target_os = "macos")]
    fn full_screen_follows_the_pushed_titlebar() {
        let clip = clipboard();
        let app = session(&clip, Arc::new(NoWake));
        assert!(!app.command_state(Some(WIN)).is_full_screen());
        let mut h = offscreen(app);
        for fullscreen in [true, false] {
            h.app.set_titlebar(
                WIN,
                TitlebarMetrics {
                    fullscreen,
                    ..TitlebarMetrics::default()
                },
            );
            assert_eq!(h.app.command_state(Some(WIN)).is_full_screen(), fullscreen);
        }
    }

    /// Shift+点击扩不扩选区，现问内核，不看上一帧的快照：单击用 Arm 清掉了旧选区、下一帧还没
    /// 画出来时又 Shift+点击，要重新 Arm，不能发 Update 让还没生效的起点生效。
    #[test]
    #[cfg(target_os = "macos")]
    fn shift_click_asks_the_core_whether_there_is_a_selection() {
        use crate::fake_core::Call;
        use kelp_core::SelectOp;

        let clip = clipboard();
        let app = session(&clip, Arc::new(NoWake));
        let mut h = offscreen_at(app, (800, 500), 1.0);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
        let (x, y) = (grid.x + 20.0, grid.y + grid.h / 2.0);
        // 上一帧画的时候有选区。
        *fake.selection.lock().unwrap() = Some("picked".into());
        *fake.span.lock().unwrap() = Some(kelp_core::SelectionSpan {
            start: kelp_core::ViewPoint { col: 0, row: 0 },
            end: kelp_core::ViewPoint { col: 4, row: 0 },
            rectangular: false,
        });
        h.app.render(WIN);
        // 单击把它清掉了（假内核不管 Arm，这里手动清），快照还是上一帧的。
        clicks_at(&mut h.app, (x, y), Some(1));
        *fake.selection.lock().unwrap() = None;
        fake.calls.lock().unwrap().clear();
        h.app.set_modifiers(kelp_core::Modifiers::SHIFT);
        clicks_at(&mut h.app, (x + 40.0, y), Some(1));
        let calls = pointer_calls(&fake);
        assert!(
            matches!(calls.as_slice(), [Call::Select(SelectOp::Arm { .. })]),
            "{calls:?}"
        );

        // 内核里有选区：照常扩展。
        *fake.selection.lock().unwrap() = Some("picked".into());
        fake.calls.lock().unwrap().clear();
        clicks_at(&mut h.app, (x + 80.0, y), Some(1));
        let calls = pointer_calls(&fake);
        assert!(
            matches!(calls.as_slice(), [Call::Select(SelectOp::Update { .. })]),
            "{calls:?}"
        );
    }

    /// 拖选途中滚视口：滚轮、翻页，打字、输入法提交、粘贴滚回底部以后，内核先收到滚动，再收到
    /// 一条 Update，端点落在指针所在的格子（指针没动，底下换成了别的行）。
    #[test]
    #[cfg(target_os = "macos")]
    fn scrolling_mid_drag_moves_the_selection_head_to_the_pointer() {
        use crate::fake_core::Call;
        use kelp_core::{SelectOp, ViewportScroll};

        let clip = clipboard();
        let app = session(&clip, Arc::new(NoWake));
        let mut h = offscreen_at(app, (800, 500), 1.0);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        // 视口在 scrollback 中间，滚轮往哪边都能滚。
        *fake.viewport.lock().unwrap() = kelp_core::Viewport {
            display_offset: 50,
            history: 100,
            top: 0,
        };
        h.app.render(WIN);
        let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
        let (x, y) = (f64::from(grid.x) + 20.0, f64::from(grid.y + grid.h / 2.0));
        h.app.pointer_moved(WIN, (x, y));
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
        h.app.pointer_moved(WIN, (x + 40.0, y));
        let head = match pointer_calls(&fake).last() {
            Some(Call::Select(SelectOp::Update { point })) => *point,
            other => panic!("{other:?}"),
        };
        let scroll_calls = |fake: &FakeTab| -> Vec<Call> {
            std::mem::take(&mut *fake.calls.lock().unwrap())
                .into_iter()
                .filter(|c| matches!(c, Call::Scroll(_) | Call::Select(_)))
                .collect()
        };
        scroll_calls(&fake);
        let update = Call::Select(SelectOp::Update { point: head });

        h.app
            .scroll_wheel(WIN, crate::mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 });
        let calls = scroll_calls(&fake);
        assert!(
            matches!(&calls[..], [Call::Scroll(ViewportScroll::Lines(_)), u] if *u == update),
            "{calls:?}"
        );

        h.app.perform(WIN, Action::ScrollPageUp);
        assert_eq!(
            scroll_calls(&fake),
            [Call::Scroll(ViewportScroll::Pages(1)), update.clone()]
        );

        let mut a = plain_key('a');
        a.event.text = Some("a".into());
        h.app.key(WIN, a);
        assert_eq!(
            scroll_calls(&fake),
            [Call::Scroll(ViewportScroll::Bottom), update.clone()]
        );

        // 输入法提交、粘贴（剪贴板里是 "old"）也滚回底部。
        h.app.commit_text(WIN, "x");
        assert_eq!(
            scroll_calls(&fake),
            [Call::Scroll(ViewportScroll::Bottom), update.clone()]
        );
        h.app.perform(WIN, Action::Paste);
        assert_eq!(
            scroll_calls(&fake),
            [Call::Scroll(ViewportScroll::Bottom), update]
        );

        // 松开以后再滚，选区不动。
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
        h.app.perform(WIN, Action::ScrollPageUp);
        assert_eq!(
            scroll_calls(&fake),
            [Call::Scroll(ViewportScroll::Pages(1))]
        );
    }

    /// 只按下还没拖时滚视口，不发 Update：触控板的惯性滚动常在点击时还没停，不能把一次单击
    /// 变成选区。
    #[test]
    #[cfg(target_os = "macos")]
    fn scrolling_before_the_drag_starts_leaves_the_click_alone() {
        use crate::fake_core::Call;
        use kelp_core::SelectOp;

        let clip = clipboard();
        let app = session(&clip, Arc::new(NoWake));
        let mut h = offscreen_at(app, (800, 500), 1.0);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        *fake.viewport.lock().unwrap() = kelp_core::Viewport {
            display_offset: 50,
            history: 100,
            top: 0,
        };
        h.app.render(WIN);
        let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
        let at = (f64::from(grid.x) + 20.0, f64::from(grid.y + grid.h / 2.0));
        h.app.pointer_moved(WIN, at);
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
        h.app
            .scroll_wheel(WIN, crate::mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 });
        h.app.perform(WIN, Action::ScrollPageUp);
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
        let calls = pointer_calls(&fake);
        assert!(
            matches!(calls[..], [Call::Select(SelectOp::Arm { .. })]),
            "{calls:?}"
        );
        assert!(
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .any(|c| matches!(c, Call::Scroll(kelp_core::ViewportScroll::Lines(_)))),
            "the wheel still scrolls"
        );
    }

    /// 左键在 `at`（逻辑 pt，测试窗口的 scale 是 1）按下再松开。前端不给连击次数（别的平台，
    /// 或者 macOS 上读不到时）。
    #[cfg(target_os = "macos")]
    fn click_at(app: &mut Session, at: (f32, f32)) {
        clicks_at(app, at, None);
    }

    /// 选中即复制：拖选、双击、Shift 点击扩展、程序开着鼠标上报时按住 Shift 拖，松开时复制，内容
    /// 和 ⌘C 一样；单击（不拖）、上报给程序的拖动、设置关着时都不碰剪贴板。拖的途中不复制。
    #[test]
    #[cfg(target_os = "macos")]
    fn copy_on_select_copies_when_a_selection_is_released() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.selection.copy_on_select = true;
        let mut h = offscreen_at(app, (800, 500), 1.0);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        *fake.selection.lock().unwrap() = Some("picked".into());
        let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
        let (x, y) = (grid.x + 20.0, grid.y + grid.h / 2.0);
        let left = Some(kelp_core::MouseButton::Left);
        let writes = |clip: &Rc<std::cell::RefCell<FakeClipboard>>| clip.borrow().change_count;
        let drag = |app: &mut Session, mods: kelp_core::Modifiers| {
            app.set_modifiers(mods);
            app.pointer_moved(WIN, (f64::from(x), f64::from(y)));
            app.mouse_button(WIN, left, true, Some(1));
            app.pointer_moved(WIN, (f64::from(x + 80.0), f64::from(y)));
        };

        // 拖选：拖的途中不复制，松开时复制一次。
        drag(&mut h.app, kelp_core::Modifiers::empty());
        assert_eq!(writes(&clip), 0, "nothing is copied while dragging");
        // 拖的途中按一下中键：选区还没松开，不复制。
        let middle = Some(kelp_core::MouseButton::Middle);
        h.app.mouse_button(WIN, middle, true, None);
        h.app.mouse_button(WIN, middle, false, None);
        assert_eq!(writes(&clip), 0, "middle click mid-drag");
        h.app.mouse_button(WIN, left, false, Some(1));
        assert_eq!(writes(&clip), 1);
        assert_eq!(clip.borrow().text.as_deref(), Some("picked"));

        // 单击不拖：没开始选区，不复制（假内核的选区文字还在，复制了就会数到）。
        clicks_at(&mut h.app, (x, y), Some(1));
        assert_eq!(writes(&clip), 1);

        // 双击、三击选词、选行：按下就开始了，松开时复制。
        h.app.set_modifiers(kelp_core::Modifiers::empty());
        for count in [2, 3] {
            clicks_at(&mut h.app, (x, y), Some(count));
            assert_eq!(writes(&clip), i64::from(count), "clicks={count}");
        }

        // Shift 点击扩展已有的选区（假内核有选区文字，就算有选区）。
        h.app.set_modifiers(kelp_core::Modifiers::SHIFT);
        clicks_at(&mut h.app, (x + 40.0, y), Some(1));
        assert_eq!(writes(&clip), 4);

        // 松开时没有选区（文字为空）：不碰剪贴板。
        *fake.selection.lock().unwrap() = None;
        drag(&mut h.app, kelp_core::Modifiers::empty());
        h.app.mouse_button(WIN, left, false, Some(1));
        assert_eq!(writes(&clip), 4);
        *fake.selection.lock().unwrap() = Some("picked".into());

        // 程序开着鼠标上报：拖动归程序，不复制；按住 Shift 拖出来的选区照样复制。
        fake.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Drag;
        drag(&mut h.app, kelp_core::Modifiers::empty());
        h.app.mouse_button(WIN, left, false, Some(1));
        assert_eq!(writes(&clip), 4);
        drag(&mut h.app, kelp_core::Modifiers::SHIFT);
        h.app.mouse_button(WIN, left, false, Some(1));
        assert_eq!(writes(&clip), 5);
        fake.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Off;

        // 设置关着：⌘C 照常，松开不复制。
        h.app.config.selection.copy_on_select = false;
        drag(&mut h.app, kelp_core::Modifiers::empty());
        h.app.mouse_button(WIN, left, false, Some(1));
        assert_eq!(writes(&clip), 5);
        h.app.perform(WIN, Action::Copy);
        assert_eq!(writes(&clip), 6);
    }

    /// 同 [`click_at`]，前端给了连击次数。
    #[cfg(target_os = "macos")]
    fn clicks_at(app: &mut Session, at: (f32, f32), count: Option<u8>) {
        app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
        app.mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, count);
        app.mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, count);
    }

    /// 选区和鼠标上报：fake 内核收到的 `Select`、`Mouse` 调用。
    #[cfg(target_os = "macos")]
    fn pointer_calls(fake: &FakeTab) -> Vec<crate::fake_core::Call> {
        use crate::fake_core::Call;
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| matches!(c, Call::Select(_) | Call::Mouse(_)))
            .cloned()
            .collect()
    }

    #[cfg(target_os = "macos")]
    fn center(r: Rect) -> (f32, f32) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    /// 左右分屏（scale 1），焦点在右边新分出来的 pane。
    #[cfg(target_os = "macos")]
    fn split_window() -> (Offscreen, FakeTab, FakeTab) {
        let clip = clipboard();
        let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
        let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
        (h, left, right)
    }

    /// 拖选途中滚轮滚在别的 pane 上：滚那个 pane，选区所在的焦点 pane 没动，选区也不跟。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_wheel_over_another_pane_mid_drag_leaves_the_selection() {
        use crate::fake_core::Call;
        let (mut h, left, right) = split_window();
        *left.viewport.lock().unwrap() = kelp_core::Viewport {
            display_offset: 50,
            history: 100,
            top: 0,
        };
        h.app.render(WIN);
        let layout = h.app.active_layout(WIN);
        let (l, r) = (
            layout.rect_of(left.pane).unwrap(),
            layout.rect_of(right.pane).unwrap(),
        );
        let to = |app: &mut Session, (x, y): (f32, f32)| {
            app.pointer_moved(WIN, (f64::from(x), f64::from(y)));
        };
        to(&mut h.app, center(r));
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
        to(&mut h.app, (r.x + r.w / 2.0 + 40.0, r.y + r.h / 2.0));
        to(&mut h.app, center(l));
        for fake in [&left, &right] {
            fake.calls.lock().unwrap().clear();
        }
        h.app
            .scroll_wheel(WIN, crate::mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 });
        let calls = left.calls.lock().unwrap().clone();
        assert!(
            matches!(
                calls[..],
                [Call::Scroll(kelp_core::ViewportScroll::Lines(_))]
            ),
            "{calls:?}"
        );
        assert_eq!(pointer_calls(&right), []);
    }

    /// 拖选途中粘贴进别的 pane（确认过的粘贴回到发起的 pane、后台读完的图片）：滚回底部的是
    /// 那个 pane，焦点 pane 的选区不跟。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_paste_into_another_pane_mid_drag_leaves_the_selection() {
        use crate::fake_core::Call;
        let (mut h, left, right) = split_window();
        let r = h.app.active_layout(WIN).rect_of(right.pane).unwrap();
        h.app.pointer_moved(
            WIN,
            (f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0)),
        );
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
        h.app.pointer_moved(
            WIN,
            (
                f64::from(r.x + r.w / 2.0 + 40.0),
                f64::from(r.y + r.h / 2.0),
            ),
        );
        assert!(ws(&h.app).mouse.selecting());
        right.calls.lock().unwrap().clear();
        h.app.send_paste(left.pane, "x");
        assert_eq!(left.pasted(), ["x"]);
        assert!(
            left.calls
                .lock()
                .unwrap()
                .contains(&Call::Scroll(kelp_core::ViewportScroll::Bottom))
        );
        assert_eq!(pointer_calls(&right), []);
    }

    /// 点没有焦点的 pane：只把焦点切过去，这一下不交给程序、不开始选区（和 Ghostty 一样），
    /// 松开也吞掉。再点一下才照常处理。
    #[test]
    #[cfg(target_os = "macos")]
    fn clicking_an_unfocused_pane_only_moves_focus() {
        use crate::fake_core::Call;
        let (mut h, left, right) = split_window();
        let at = center(h.app.active_layout(WIN).rect_of(left.pane).unwrap());
        click_at(&mut h.app, at);
        assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
        assert_eq!(pointer_calls(&left), [], "the focus click goes nowhere");
        assert_eq!(pointer_calls(&right), []);
        click_at(&mut h.app, at);
        let calls = pointer_calls(&left);
        assert!(
            matches!(
                calls[..],
                [Call::Select(kelp_core::SelectOp::Arm {
                    kind: kelp_core::SelectionKind::Char,
                    ..
                })]
            ),
            "{calls:?}"
        );
    }

    /// 拖选区从哪个 pane 开始就留在哪个 pane：拖到别的 pane 上，端点贴在它的边上。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_drag_selection_stays_in_its_pane() {
        use crate::fake_core::Call;
        use kelp_core::SelectOp;
        let (mut h, left, right) = split_window();
        let layout = h.app.active_layout(WIN);
        let (l, r) = (
            layout.rect_of(left.pane).unwrap(),
            layout.rect_of(right.pane).unwrap(),
        );
        let to = |app: &mut Session, (x, y): (f32, f32)| {
            app.pointer_moved(WIN, (f64::from(x), f64::from(y)));
        };
        to(&mut h.app, (r.x + r.w / 2.0, r.y + r.h / 2.0));
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
        to(&mut h.app, center(l));
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
        let updates: Vec<_> = pointer_calls(&right)
            .into_iter()
            .filter_map(|c| match c {
                Call::Select(SelectOp::Update { point }) => Some(point),
                _ => None,
            })
            .collect();
        assert!(!updates.is_empty(), "{:?}", pointer_calls(&right));
        assert!(updates.iter().all(|p| p.col == 0), "{updates:?}");
        assert_eq!(pointer_calls(&left), []);
        assert_eq!(h.app.panes.focused_id(left.tab), Some(right.pane));
    }

    /// 分屏时的选中即复制：在没焦点的 pane 上拖，那一下只切焦点（不开始选区），不复制；焦点过去
    /// 以后再拖，复制的是这个 pane 的选区。从焦点 pane 拖到别的 pane 上，复制的仍是起点那个。
    #[test]
    #[cfg(target_os = "macos")]
    fn copy_on_select_in_splits_copies_the_pane_the_drag_started_in() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.selection.copy_on_select = true;
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
        *left.selection.lock().unwrap() = Some("left text".into());
        *right.selection.lock().unwrap() = Some("right text".into());
        let layout = h.app.active_layout(WIN);
        let (l, r) = (
            layout.rect_of(left.pane).unwrap(),
            layout.rect_of(right.pane).unwrap(),
        );
        let button = Some(kelp_core::MouseButton::Left);
        let drag = |app: &mut Session, from: (f32, f32), to: (f32, f32)| {
            app.pointer_moved(WIN, (f64::from(from.0), f64::from(from.1)));
            app.mouse_button(WIN, button, true, None);
            app.pointer_moved(WIN, (f64::from(to.0), f64::from(to.1)));
            app.mouse_button(WIN, button, false, None);
        };
        let (lx, ly) = (l.x + 10.0, l.y + l.h / 2.0);

        drag(&mut h.app, (lx, ly), (lx + 60.0, ly));
        assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
        assert_eq!(clip.borrow().change_count, 0, "focus click");

        drag(&mut h.app, (lx, ly), (lx + 60.0, ly));
        assert_eq!(clip.borrow().change_count, 1);
        assert_eq!(clip.borrow().text.as_deref(), Some("left text"));

        // 从左边（现在的焦点）拖到右边 pane 上：选区留在左边，复制左边的。
        drag(&mut h.app, (lx, ly), (r.x + r.w / 2.0, ly));
        assert_eq!(clip.borrow().change_count, 2);
        assert_eq!(clip.borrow().text.as_deref(), Some("left text"));
        assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
    }

    /// 指针停着不动、布局变了（关掉分隔线另一边的 pane、再分屏）：下一帧画之前按指针现在的
    /// 位置重算光标，不用等指针再动。kelp-ffi 会丢掉位置没变的移动（`move_pointer`），Swift
    /// 在同一点反复报移动也到不了这里。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_divider_cursor_follows_the_layout_under_a_resting_pointer() {
        let (mut h, left, right) = split_window();
        let cursors = |app: &mut Session| {
            let mut shapes = Vec::new();
            drain(app, |effect| {
                if let Effect::Window(WIN, WindowEffect::SetCursor(shape)) = effect {
                    shapes.push(shape);
                }
            });
            shapes
        };
        let at = center(h.app.active_layout(WIN).dividers[0].rect);
        cursors(&mut h.app);
        h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
        assert_eq!(cursors(&mut h.app), [CursorShape::ColResize]);

        h.app.close_pane(right.pane);
        h.app.render(WIN);
        assert!(h.app.active_layout(WIN).dividers.is_empty());
        assert_eq!(cursors(&mut h.app), [CursorShape::Default]);

        split_fake(&mut h.app, left.tab, "exec sleep 30");
        h.app.render(WIN);
        let divider = h.app.active_layout(WIN).dividers[0].rect;
        assert!(chrome::contains(divider, at.0, at.1), "{divider:?} {at:?}");
        assert_eq!(cursors(&mut h.app), [CursorShape::ColResize]);
    }

    /// 拖分隔线：指针在线上时是左右箭头，拖过去两边的 pane 跟着改尺寸，焦点不变。双击等分。
    #[test]
    #[cfg(target_os = "macos")]
    fn dragging_and_double_clicking_the_divider() {
        let (mut h, left, right) = split_window();
        let layout = h.app.active_layout(WIN);
        let divider = layout.dividers[0];
        let before = layout.rect_of(left.pane).unwrap().w;
        let at = center(divider.rect);
        drain(&mut h.app, |_| {});
        h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
        let mut cursors = Vec::new();
        drain(&mut h.app, |effect| {
            if let Effect::Window(WIN, WindowEffect::SetCursor(shape)) = effect {
                cursors.push(shape);
            }
        });
        assert_eq!(cursors, [CursorShape::ColResize]);
        // 拖的这一下和后面的双击分开算
        h.app.set_double_click_interval(Duration::ZERO);
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
        h.app
            .pointer_moved(WIN, (f64::from(at.0 + 100.0), f64::from(at.1)));
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
        let layout = h.app.active_layout(WIN);
        let after = layout.rect_of(left.pane).unwrap().w;
        assert!((after - before - 100.0).abs() <= 1.0, "{before} -> {after}");
        assert_eq!(h.app.panes.focused_id(left.tab), Some(right.pane));
        h.app.render(WIN);
        let cols = |fake: &FakeTab| {
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find_map(|c| match c {
                    crate::fake_core::Call::Resize(size) => Some(size.cols),
                    _ => None,
                })
                .unwrap()
        };
        assert!(
            cols(&left) > cols(&right),
            "{} {}",
            cols(&left),
            cols(&right)
        );
        assert_eq!(pointer_calls(&left), []);
        assert_eq!(pointer_calls(&right), []);

        h.app.set_double_click_interval(Duration::from_secs(60));
        let at = center(layout.dividers[0].rect);
        click_at(&mut h.app, at);
        click_at(&mut h.app, at);
        let layout = h.app.active_layout(WIN);
        let (l, r) = (
            layout.rect_of(left.pane).unwrap().w,
            layout.rect_of(right.pane).unwrap().w,
        );
        assert!((l - r).abs() <= 1.0, "{l} {r}");
    }

    /// 滚轮给指针下的 pane，不一定是焦点 pane。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_wheel_goes_to_the_pane_under_the_pointer() {
        use crate::fake_core::Call;
        let (mut h, left, right) = split_window();
        for fake in [&left, &right] {
            fake.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Click;
        }
        let at = center(h.app.active_layout(WIN).rect_of(left.pane).unwrap());
        h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
        h.app
            .scroll_wheel(WIN, crate::mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 });
        assert!(
            matches!(pointer_calls(&left)[..], [Call::Mouse(_)]),
            "{:?}",
            pointer_calls(&left)
        );
        assert_eq!(pointer_calls(&right), []);
        assert_eq!(h.app.panes.focused_id(left.tab), Some(right.pane));
    }

    /// 没按键时的移动只报给指针下的焦点 pane：指针移到别的 pane 上，焦点 pane 不会收到贴在
    /// 边上的格子。
    #[test]
    #[cfg(target_os = "macos")]
    fn motion_reports_stay_with_the_pane_under_the_pointer() {
        let (mut h, left, right) = split_window();
        right.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Motion;
        let layout = h.app.active_layout(WIN);
        let (l, r) = (
            layout.rect_of(left.pane).unwrap(),
            layout.rect_of(right.pane).unwrap(),
        );
        let at = center(r);
        h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
        let reported = pointer_calls(&right).len();
        assert_eq!(reported, 1, "{:?}", pointer_calls(&right));
        let at = center(l);
        h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
        assert_eq!(pointer_calls(&right).len(), reported);
        assert_eq!(pointer_calls(&left), []);
    }

    /// 分隔线的双击要两下都按在这条线上：拖完马上再点一下不算；前端给的连击次数跨目标累加，
    /// 先点 pane 再点线（clickCount 2）也不算；中间点了 tab 栏也不算。
    #[test]
    #[cfg(target_os = "macos")]
    fn only_two_presses_on_the_divider_make_a_double_click() {
        use kelp_core::MouseButton::Left;
        let (mut h, left, right) = split_window();
        h.app.set_double_click_interval(Duration::from_secs(60));
        let at = |(x, y): (f32, f32)| (f64::from(x), f64::from(y));
        let click = |app: &mut Session, pos: (f32, f32), count: Option<u8>| {
            app.pointer_moved(WIN, at(pos));
            app.mouse_button(WIN, Some(Left), true, count);
            app.mouse_button(WIN, Some(Left), false, count);
        };
        let divider = |app: &Session| center(app.active_layout(WIN).dividers[0].rect);
        let even = |app: &Session| {
            let layout = app.active_layout(WIN);
            let (l, r) = (
                layout.rect_of(left.pane).unwrap().w,
                layout.rect_of(right.pane).unwrap().w,
            );
            (l - r).abs() <= 1.0
        };
        let drag = |app: &mut Session| {
            let from = divider(app);
            app.pointer_moved(WIN, at(from));
            app.mouse_button(WIN, Some(Left), true, None);
            app.pointer_moved(WIN, at((from.0 + 100.0, from.1)));
            app.mouse_button(WIN, Some(Left), false, None);
            assert!(!even(app));
        };

        drag(&mut h.app);
        let d = divider(&h.app);
        click(&mut h.app, d, None);
        assert!(!even(&h.app), "the drag is not the first click");
        let d = divider(&h.app);
        click(&mut h.app, d, None);
        assert!(even(&h.app));

        drag(&mut h.app);
        let l = h.app.active_layout(WIN).rect_of(left.pane).unwrap();
        click(&mut h.app, center(l), Some(1));
        let d = divider(&h.app);
        click(&mut h.app, d, Some(2));
        assert!(!even(&h.app), "clickCount 2 counted a click on a pane");

        let tab = {
            let w = h.app.windows.view(WIN).unwrap();
            center(ws(&h.app).tab_layout(w).tabs[0].title)
        };
        click(&mut h.app, tab, None);
        let d = divider(&h.app);
        click(&mut h.app, d, None);
        assert!(!even(&h.app), "a click on the tab bar in between");

        // 右键按在线上（按在 pane 上的话 split_press 本来就会打断）
        let d = divider(&h.app);
        h.app.pointer_moved(WIN, at(d));
        for pressed in [true, false] {
            h.app
                .mouse_button(WIN, Some(kelp_core::MouseButton::Right), pressed, None);
        }
        let d = divider(&h.app);
        click(&mut h.app, d, None);
        assert!(!even(&h.app), "a right click on the divider in between");
    }

    /// Swift 外壳的改尺寸（[`Session::resize_view`]）：点按 scale 四舍五入成像素，当场画好这一帧，
    /// present 走 CA 事务，不再请求下一帧（前端也不再调 frame，一次改尺寸只画一帧）。scale 变了
    /// 一样只画一帧。尺寸、scale 都没变时不重新 configure surface。
    #[test]
    #[cfg(target_os = "macos")]
    fn resize_view_draws_one_frame_at_the_rounded_size() {
        let clip = clipboard();
        let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 2.0);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.render(WIN);
        // 返回 drawableSize、这次有没有画（tab 栏在画帧时才建）、画完要不要下一帧
        let resize = |h: &mut Offscreen, pt: (f64, f64), scale: f64| {
            h.app.take_frames_wanted(&mut Vec::new());
            h.app.windows.view_mut(WIN).unwrap().tab_bar = None;
            h.app.resize_view(WIN, pt, scale);
            let d = h._layer.drawableSize();
            let drawn = h.app.windows.view(WIN).unwrap().tab_bar.is_some();
            let mut wanted = Vec::new();
            h.app.take_frames_wanted(&mut wanted);
            ((d.width, d.height), drawn, wanted)
        };
        let configures = |h: &Offscreen| {
            h.app
                .windows
                .view(WIN)
                .unwrap()
                .renderer
                .surface_configure_count()
        };

        let before = h.app.panes.get(fake.pane).unwrap().size();
        assert_eq!(
            resize(&mut h, (400.25, 300.75), 2.0),
            ((801.0, 602.0), true, vec![]),
            "800.5、601.5 四舍五入"
        );
        assert!(h._layer.presentsWithTransaction(), "和改尺寸同一个事务");
        let after = h.app.panes.get(fake.pane).unwrap().size();
        assert!(after.cols < before.cols && after.rows < before.rows);

        let n = configures(&h);
        assert_eq!(resize(&mut h, (400.25, 300.75), 2.0).0, (801.0, 602.0));
        assert_eq!(configures(&h), n, "没变时不重新 configure");

        assert_eq!(
            resize(&mut h, (500.0, 300.0), 1.5),
            ((750.0, 450.0), true, vec![]),
            "换 scale 也只画一帧"
        );
        assert_eq!(h.app.windows.view(WIN).unwrap().scale, 1.5);
    }

    /// 按着键时网格变小了，然后手势被打断（失焦）：补发的 Release 报在现在的网格里，不报出
    /// 网格以外的格子。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_release_after_the_grid_shrank_stays_on_the_grid() {
        use crate::fake_core::Call;
        use kelp_core::MouseButton::Left;
        let clip = clipboard_with(|_| {});
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        fake.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Click;
        let g = h.app.pane_geom(WIN, fake.pane).unwrap();
        let corner = (
            f64::from(g.origin.0) + f64::from(g.grid.cols) * f64::from(g.cell.0) - 1.0,
            f64::from(g.origin.1) + f64::from(g.grid.rows) * f64::from(g.cell.1) - 1.0,
        );
        h.app.pointer_moved(WIN, corner);
        h.app.mouse_button(WIN, Some(Left), true, None);
        h.app.resized(WIN, (400, 250));
        let size = h.app.panes.get(fake.pane).unwrap().size();
        assert!(
            size.rows < g.grid.rows && size.cols < g.grid.cols,
            "{size:?}"
        );
        h.app.focus_changed(WIN, false);
        let released: Vec<_> = pointer_calls(&fake)
            .into_iter()
            .filter_map(|c| match c {
                Call::Mouse(e) if e.kind == kelp_core::MouseEventKind::Release(Left) => {
                    Some(e.point)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            released,
            [ViewPoint {
                row: size.rows - 1,
                col: size.cols - 1
            }]
        );
    }

    /// 只切焦点的那一下要是没等到松开（mouseUp 被系统吃掉），下一次点击照常：按下和松开都交给
    /// 程序。中间窗口失焦一次也一样。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_lost_release_after_a_focus_click_does_not_eat_the_next_one() {
        use crate::fake_core::Call;
        use kelp_core::{MouseButton::Left, MouseEventKind};
        let (mut h, left, _right) = split_window();
        left.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Click;
        let kinds = |fake: &FakeTab| {
            pointer_calls(fake)
                .into_iter()
                .filter_map(|c| match c {
                    Call::Mouse(event) => Some(event.kind),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let at = center(h.app.active_layout(WIN).rect_of(left.pane).unwrap());
        h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
        h.app.mouse_button(WIN, Some(Left), true, None);
        assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
        h.app.mouse_button(WIN, Some(Left), true, None);
        h.app.mouse_button(WIN, Some(Left), false, None);
        assert_eq!(
            kinds(&left),
            [MouseEventKind::Press(Left), MouseEventKind::Release(Left)]
        );

        h.app.perform(WIN, Action::NextPane);
        assert_ne!(h.app.panes.focused_id(left.tab), Some(left.pane));
        h.app.mouse_button(WIN, Some(Left), true, None);
        h.app.focus_changed(WIN, false);
        h.app.focus_changed(WIN, true);
        h.app.mouse_button(WIN, Some(Left), true, None);
        h.app.mouse_button(WIN, Some(Left), false, None);
        assert_eq!(kinds(&left).len(), 4, "{:?}", kinds(&left));
    }

    /// 拖窗口边缘期间网格贴左上角（指针换算格子用同一个原点），松手重新居中并要一帧。拖动期间
    /// 拖动开始和每次改尺寸都定一个 RESIZE_SYNC 之后的唤醒；到点还在拖就接着定，松手以后不再定。
    /// 不是拖动的改尺寸照旧居中，也不定时。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_grid_hugs_the_top_left_while_the_window_edge_is_dragged() {
        let clip = clipboard();
        let app = session(&clip, Arc::new(NoWake));
        let mut h = offscreen_at(app, (2000, 1200), 2.0);
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let pad = (kelp_render::DEFAULT_PADDING * 2.0).round() as u32;
        let origin = |app: &Session| {
            let rect = app.active_layout(WIN).rect_of(tab.pane).unwrap();
            let corner = (
                (rect.x * 2.0).round() as u32 + pad,
                (rect.y * 2.0).round() as u32 + pad,
            );
            let at = app.pane_geom(WIN, tab.pane).unwrap().origin;
            assert_eq!(
                at,
                app.windows
                    .view(WIN)
                    .unwrap()
                    .renderer
                    .grid_origin_for(rect)
            );
            at == corner
        };
        let check = |app: &Session| app.windows.view(WIN).unwrap().live_resize_check;
        let wanted = |app: &Session| {
            let mut v = Vec::new();
            app.take_frames_wanted(&mut v);
            !v.is_empty()
        };
        assert!(!origin(&h.app), "this size leaves spare room, centered");

        h.app.set_live_resize(WIN, true);
        // 按住了还没动：也要回来看，不然一直不动就松手时 winit 读不到结束。
        let held = check(&h.app).expect("comes back before any resize");
        assert!(h.app.timers().is_some_and(|t| t <= held));
        h.app.resized(WIN, (2010, 1214));
        assert!(origin(&h.app), "top left while dragging");
        let at = check(&h.app).expect("comes back to see if the drag ended");
        assert!(h.app.timers().is_some_and(|t| t <= at));
        // 停在那里不动：到点还在拖，接着定时。
        h.app.tick(at);
        assert!(check(&h.app).is_some_and(|t| t > at));
        wanted(&h.app);

        h.app.set_live_resize(WIN, false);
        assert!(!origin(&h.app), "centered again");
        assert!(wanted(&h.app), "redraws at the new place");
        assert_eq!(check(&h.app), None);
        h.app.set_live_resize(WIN, false);
        assert!(!wanted(&h.app), "nothing changed");

        // 不是拖动的改尺寸（全屏、缩放按钮）：居中，不定时。
        h.app.resized(WIN, (2030, 1222));
        assert!(!origin(&h.app));
        assert_eq!(check(&h.app), None);
    }

    /// 拖分屏的分隔线、侧栏的分隔条期间 pane 的尺寸也在连续变：同样贴左上角，松手（或者被失焦
    /// 打断）以后下一轮 tick 重新居中，要一帧。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_grid_hugs_the_top_left_while_a_divider_is_dragged() {
        use kelp_core::MouseButton::Left;
        // 第一个格子是不是贴着 pane 的左上角（加留白）。指针换算用的原点和渲染器的一致。
        let hugs = |app: &Session, pane: PaneId| {
            let rect = app.active_layout(WIN).rect_of(pane).unwrap();
            let pad = kelp_render::DEFAULT_PADDING.round() as u32;
            let corner = (rect.x.round() as u32 + pad, rect.y.round() as u32 + pad);
            let at = app.pane_geom(WIN, pane).unwrap().origin;
            assert_eq!(
                at,
                app.windows
                    .view(WIN)
                    .unwrap()
                    .renderer
                    .grid_origin_for(rect)
            );
            at == corner
        };
        let wanted = |app: &Session| {
            let mut v = Vec::new();
            app.take_frames_wanted(&mut v);
            !v.is_empty()
        };

        let (mut h, left, _right) = split_window();
        let divider = h.app.active_layout(WIN).dividers[0];
        let at = center(divider.rect);
        assert!(
            !hugs(&h.app, left.pane),
            "this size leaves spare room, centered"
        );
        h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
        h.app.mouse_button(WIN, Some(Left), true, None);
        h.app
            .pointer_moved(WIN, (f64::from(at.0 + 37.0), f64::from(at.1)));
        h.app.render(WIN);
        assert!(ws(&h.app).split_drag.is_some());
        assert!(hugs(&h.app, left.pane), "top left while the divider moves");
        h.app.mouse_button(WIN, Some(Left), false, None);
        wanted(&h.app);
        h.app.tick(Instant::now());
        assert!(h.app.windows.view(WIN).unwrap().center_grid);
        assert!(wanted(&h.app), "redraws centered");

        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let g = {
            let w = h.app.windows.view(WIN).unwrap();
            ws(&h.app).tab_layout(w).grip
        };
        let at = (f64::from(g.x + g.w / 2.0), f64::from(g.y + g.h / 2.0));
        h.app.pointer_moved(WIN, at);
        h.app.mouse_button(WIN, Some(Left), true, None);
        h.app.pointer_moved(WIN, (at.0 + 23.0, at.1));
        h.app.render(WIN);
        assert!(ws(&h.app).sidebar_drag.is_some());
        assert!(
            hugs(&h.app, tab.pane),
            "top left while the sidebar grip moves"
        );
        // 拖到一半失焦：拖动结束，同样回到居中。
        h.app.focus_changed(WIN, false);
        assert!(ws(&h.app).sidebar_drag.is_none());
        wanted(&h.app);
        h.app.tick(Instant::now());
        assert!(h.app.windows.view(WIN).unwrap().center_grid);
        assert!(wanted(&h.app), "redraws centered");
    }

    /// scale 2、tab 在左边的侧栏里：网格不从窗口左上角开始，物理像素和逻辑 pt 要换算对。
    #[test]
    #[cfg(target_os = "macos")]
    fn split_hit_tests_at_scale_two_beside_a_sidebar() {
        use crate::fake_core::Call;
        use kelp_core::{MouseButton::Left, SelectOp};
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen_at(app, (2000, 1200), 2.0);
        let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let _right = split_fake(&mut h.app, left.tab, "exec sleep 30");
        let px = |(x, y): (f32, f32)| (f64::from(x) * 2.0, f64::from(y) * 2.0);
        let layout = h.app.active_layout(WIN);
        let l = layout.rect_of(left.pane).unwrap();
        assert!(l.x > 0.0, "the sidebar pushes the grid right: {l:?}");
        // 指针换算格子用的原点就是渲染器画网格的原点：余量在 pane 里居中，不是左上角加留白
        let renderer = &h.app.windows.view(WIN).unwrap().renderer;
        let origin = h.app.pane_geom(WIN, left.pane).unwrap().origin;
        assert_eq!(origin, renderer.grid_origin_for(l));
        let pad = (kelp_render::DEFAULT_PADDING * 2.0).round();
        let corner = ((l.x * 2.0).round() + pad, (l.y * 2.0).round() + pad);
        assert_ne!(
            origin,
            (corner.0 as u32, corner.1 as u32),
            "this size leaves spare room"
        );

        drain(&mut h.app, |_| {});
        h.app
            .pointer_moved(WIN, px(center(layout.dividers[0].rect)));
        let mut cursors = Vec::new();
        drain(&mut h.app, |effect| {
            if let Effect::Window(WIN, WindowEffect::SetCursor(shape)) = effect {
                cursors.push(shape);
            }
        });
        assert_eq!(cursors, [CursorShape::ColResize]);

        h.app.pointer_moved(WIN, px(center(l)));
        h.app.mouse_button(WIN, Some(Left), true, None);
        h.app.mouse_button(WIN, Some(Left), false, None);
        assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));

        // 第 1 行第 2 列按下，拖到第 5 列
        let renderer = &h.app.windows.view(WIN).unwrap().renderer;
        let m = renderer.cell_metrics();
        let (x0, y0) = renderer.grid_origin_for(l);
        let x0 = f64::from(x0);
        let y = f64::from(y0) + f64::from(m.cell_h) * 1.5;
        let col = |c: f64| x0 + f64::from(m.cell_w) * (c + 0.5);
        h.app.pointer_moved(WIN, (col(2.0), y));
        h.app.mouse_button(WIN, Some(Left), true, None);
        h.app.pointer_moved(WIN, (col(5.0), y));
        h.app.mouse_button(WIN, Some(Left), false, None);
        let points: Vec<_> = pointer_calls(&left)
            .into_iter()
            .filter_map(|c| match c {
                Call::Select(SelectOp::Arm { point, .. } | SelectOp::Update { point }) => {
                    Some((point.row, point.col))
                }
                _ => None,
            })
            .collect();
        assert_eq!(points, [(1, 2), (1, 5)]);
    }

    /// 侧栏开关点了就换位置：双击时第二下落在拖动区上，不能当成双击标题栏（发 TitlebarPress，
    /// 平台层按 clickCount 2 缩放窗口）。展开、折叠两个方向都试；过了双击间隔再点那里，照常拖窗口。
    /// 前端给了连击次数时只挡第二下：点完开关马上在那里单击（拖窗口）照常交给标题栏。
    #[test]
    #[cfg(target_os = "macos")]
    fn double_clicking_the_sidebar_toggle_does_not_zoom_the_window() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        let toggle = |app: &Session| {
            let w = app.windows.view(WIN).unwrap();
            let t = ws(app).tab_layout(w).toggle;
            assert!(t.w > 0.0, "the toggle is shown");
            (t.x + t.w / 2.0, t.y + t.h / 2.0)
        };
        let presses = |app: &mut Session| {
            let mut n = 0;
            drain(app, |effect| {
                if matches!(effect, Effect::Window(_, WindowEffect::TitlebarPress)) {
                    n += 1;
                }
            });
            n
        };
        for collapsed in [true, false] {
            presses(&mut h.app);
            let at = toggle(&h.app);
            click_at(&mut h.app, at);
            assert_eq!(ws(&h.app).sidebar.collapsed, collapsed);
            // 开关挪走了，原地是拖动区：没有这条保护的话第二下会发 TitlebarPress
            let w = h.app.windows.view(WIN).unwrap();
            assert!(w.chrome.in_drag(at.0, at.1), "{at:?}");
            assert_eq!(
                h.app.tab_bar_hit(WIN, (f64::from(at.0), f64::from(at.1))),
                None
            );
            click_at(&mut h.app, at);
            assert_eq!(presses(&mut h.app), 0, "collapsed={collapsed}");
            assert_eq!(ws(&h.app).sidebar.collapsed, collapsed);
        }
        // 前端给连击次数：第二下（2）挡掉，单击（1）照常拖窗口。
        for (count, want) in [(2, 0), (1, 1)] {
            let at = toggle(&h.app);
            clicks_at(&mut h.app, at, Some(1));
            presses(&mut h.app);
            clicks_at(&mut h.app, at, Some(count));
            assert_eq!(presses(&mut h.app), want, "count={count}");
        }
        h.app.set_double_click_interval(Duration::ZERO);
        let at = toggle(&h.app);
        click_at(&mut h.app, at);
        presses(&mut h.app);
        click_at(&mut h.app, at);
        assert_eq!(presses(&mut h.app), 1);
    }

    /// 就地改名的效果：开始（编号、矩形、字号、字重、预填）和结束（编号、是否提交）。
    #[cfg(target_os = "macos")]
    #[derive(Debug, PartialEq)]
    enum Edit {
        Begin(u64, Rect, f32, f32, String),
        End(u64, bool),
    }

    /// 派发到现在为止的效果，收下就地改名的那些。
    #[cfg(target_os = "macos")]
    fn edits(app: &mut Session) -> Vec<Edit> {
        let mut out = Vec::new();
        drain(app, |effect| match effect {
            Effect::Window(
                WIN,
                WindowEffect::BeginInlineEdit {
                    id,
                    rect,
                    font_size,
                    font_weight,
                    text,
                },
            ) => out.push(Edit::Begin(id, rect, font_size, font_weight, text)),
            Effect::Window(WIN, WindowEffect::EndInlineEdit { id, keep }) => {
                out.push(Edit::End(id, keep))
            }
            _ => {}
        });
        out
    }

    /// 开始一次就地改名，返回编号。
    #[cfg(target_os = "macos")]
    fn begin(app: &mut Session, tab: TabId) -> u64 {
        app.begin_rename(tab);
        match edits(app).as_slice() {
            [Edit::Begin(id, ..)] => *id,
            other => panic!("expected one Begin, got {other:?}"),
        }
    }

    #[test]
    fn visible_in_needs_every_edge_inside() {
        let area = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert!(visible_in(area, Rect::new(10.0, 20.0, 100.0, 50.0)));
        assert!(visible_in(area, Rect::new(30.0, 30.0, 20.0, 10.0)));
        for r in [
            Rect::new(9.0, 30.0, 20.0, 10.0),
            Rect::new(91.0, 30.0, 20.0, 10.0),
            Rect::new(30.0, 19.0, 20.0, 10.0),
            Rect::new(30.0, 61.0, 20.0, 10.0),
        ] {
            assert!(!visible_in(area, r), "{r:?}");
        }
    }

    /// 后台 tab 的输入框用常规字重，和它画出来的标题一样；侧栏滚走、标题没有完整露出来的
    /// tab 先滚到完整露出来再开始编辑；侧栏矮得放不下一行时不开始。
    #[test]
    #[cfg(target_os = "macos")]
    fn renaming_a_background_or_scrolled_tab() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen_at(app, (1000, 300), 1.0);
        let tabs = (0..14)
            .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
            .collect::<Vec<_>>();
        h.app.render(WIN);
        edits(&mut h.app);

        let back = tabs[tabs.len() - 2].tab;
        h.app.begin_rename(back);
        let id = match edits(&mut h.app).as_slice() {
            [Edit::Begin(id, _, _, weight, _)] => {
                assert_eq!(*weight, tabbar::title_font_weight(false));
                *id
            }
            other => panic!("{other:?}"),
        };
        h.app
            .main_message(MainMsg::InlineEditEnded { id, text: None });
        assert_eq!(ws(&h.app).renaming_tab(), None);

        let first = |app: &Session| {
            let w = app.windows.view(WIN).unwrap();
            let l = ws(app).tab_layout(w);
            (l.area, l.tabs[0].title_for(true))
        };
        let (area, title) = first(&h.app);
        assert!(!visible_in(area, title), "the first tab is scrolled away");
        h.app.begin_rename(tabs[0].tab);
        let (area, title) = first(&h.app);
        assert!(visible_in(area, title), "scrolled into view");
        match edits(&mut h.app).as_slice() {
            [Edit::Begin(_, rect, ..)] => assert_eq!(*rect, title),
            other => panic!("{other:?}"),
        }
        assert_eq!(ws(&h.app).renaming_tab(), Some(tabs[0].tab));

        // 侧栏矮得放不下一行：滚也露不全，不开始。
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen_at(app, (1000, 50), 1.0);
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
        h.app.render(WIN);
        edits(&mut h.app);
        let (area, title) = first(&h.app);
        assert!(!visible_in(area, title), "{area:?} {title:?}");
        h.app.begin_rename(tab);
        assert_eq!(edits(&mut h.app), []);
        assert_eq!(ws(&h.app).renaming_tab(), None);
    }

    /// 侧栏还在滑时（[`SidebarAnim`]）tab 画在半路，输入框只能按最终位置摆，下一帧就因为
    /// 标题挪了位置被提交：不开始。滑完就能改，之后照常画帧也不提交。拖分隔条到了待收起时
    /// 也一样。
    #[test]
    #[cfg(target_os = "macos")]
    fn renaming_waits_for_the_sidebar_to_stop_sliding() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
        h.app.set_reduce_motion(true);
        h.app.perform(WIN, Action::ToggleSidebar);
        h.app.render(WIN);
        edits(&mut h.app);

        // 展开（收起时 tab 不露出来，本来就不开始）。
        h.app.set_reduce_motion(false);
        h.app.perform(WIN, Action::ToggleSidebar);
        assert!(ws(&h.app).sidebar_anim.is_some());
        h.app.begin_rename(tab);
        assert_eq!(edits(&mut h.app), []);
        assert_eq!(ws(&h.app).renaming_tab(), None);

        let done = Instant::now() + crate::sidebar_anim::DURATION;
        assert!(h.app.sliding_chrome(WIN, done).is_none());
        let id = begin(&mut h.app, tab);
        h.app.render(WIN);
        assert_eq!(edits(&mut h.app), []);
        assert_eq!(ws(&h.app).renaming_tab(), Some(tab));
        h.app
            .main_message(MainMsg::InlineEditEnded { id, text: None });

        // 拖分隔条到了待收起：侧栏的边缘往里退了一截，tab 也不在最终的位置上。
        ws_mut(&mut h.app).sidebar_collapsing = Some(10.0);
        h.app.begin_rename(tab);
        assert_eq!(edits(&mut h.app), []);
        assert_eq!(ws(&h.app).renaming_tab(), None);
        ws_mut(&mut h.app).sidebar_collapsing = None;
        begin(&mut h.app, tab);
    }

    /// 双击 tab 标题：在标题上叠输入框，预填标题、字号和字重和画出来的一样（活动 tab 是
    /// Medium）；编辑时这个 tab 的标题不画。提交的名字设到 tab 上，标题恢复画。
    #[test]
    #[cfg(target_os = "macos")]
    fn double_clicking_a_tab_renames_it_in_place() {
        let clip = clipboard();
        let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
        let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.main_message(MainMsg::CoreEvents(
            first.pane,
            vec![TermEvent::Title("vim".into())],
        ));
        h.app.render(WIN);
        let title = {
            let w = h.app.windows.view(WIN).unwrap();
            ws(&h.app).tab_layout(w).tabs[0].title_for(true)
        };
        let at = (title.x + 4.0, title.y + title.h / 2.0);
        edits(&mut h.app);
        click_at(&mut h.app, at);
        assert_eq!(ws(&h.app).tabs.active(), Some(first.tab));
        assert_eq!(edits(&mut h.app), []);
        click_at(&mut h.app, at);
        let id = match edits(&mut h.app).as_slice() {
            [Edit::Begin(id, rect, size, weight, text)] => {
                assert_eq!(*rect, title);
                assert_eq!((*size, *weight), (tabbar::TITLE_PT, 0.23));
                assert_eq!(text, "vim");
                *id
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(ws(&h.app).renaming_tab(), Some(first.tab));
        assert_eq!(h.app.tab_bar_model(ws(&h.app)).renaming, Some(0));

        h.app.main_message(MainMsg::InlineEditEnded {
            id,
            text: Some("work".into()),
        });
        let pane = h.app.panes.get(first.pane).unwrap();
        assert_eq!(pane.title, "work");
        assert_eq!(ws(&h.app).renaming_tab(), None);
        assert_eq!(h.app.tab_bar_model(ws(&h.app)).renaming, None);
    }

    /// 改名时 agent 的状态变了，状态图标出现又消失：输入框不挪，不提交。
    #[test]
    #[cfg(target_os = "macos")]
    fn renaming_survives_a_status_change() {
        use kelp_agents::AgentState;
        let clip = clipboard();
        let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.render(WIN);
        let id = begin(&mut h.app, tab.tab);
        for state in [AgentState::Working, AgentState::Idle] {
            report(&mut h.app, tab.pane, state);
            h.app.tick(Instant::now());
            h.app.render(WIN);
            assert!(
                !edits(&mut h.app).iter().any(|e| matches!(e, Edit::End(..))),
                "rename ended"
            );
        }
        assert_eq!(ws(&h.app).renaming_tab(), Some(tab.tab));
        h.app
            .main_message(MainMsg::InlineEditEnded { id, text: None });
    }

    /// 和 Finder 一样，点了别处、执行命令、切 tab、窗口失焦、标题挪了位置都提交；每次编辑只发
    /// 一次提交。Esc（取消）不改名；清空后提交恢复程序设的标题。
    #[test]
    #[cfg(target_os = "macos")]
    fn renaming_ends_like_finder() {
        let clip = clipboard();
        let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
        let back = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let front = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.render(WIN);
        let ends = |app: &mut Session| {
            edits(app)
                .into_iter()
                .filter(|e| matches!(e, Edit::End(..)))
                .collect::<Vec<_>>()
        };
        let title = |app: &Session, p: PaneId| app.panes.get(p).unwrap().title.clone();

        // 点了网格
        let id = begin(&mut h.app, front.tab);
        let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
        click_at(&mut h.app, (grid.x + 100.0, grid.y + 100.0));
        assert_eq!(ends(&mut h.app), [Edit::End(id, true)]);
        // 结果回来之前再点一下：已经在提交了，不再发。
        click_at(&mut h.app, (grid.x + 100.0, grid.y + 100.0));
        assert_eq!(ends(&mut h.app), []);
        h.app.main_message(MainMsg::InlineEditEnded {
            id,
            text: Some("one".into()),
        });
        assert_eq!(title(&h.app, front.pane), "one");

        // 执行命令（菜单、快捷键）
        let id = begin(&mut h.app, front.tab);
        h.app.perform(WIN, Action::ResetFontSize);
        assert_eq!(ends(&mut h.app), [Edit::End(id, true)]);
        // Esc：取消，不改名
        h.app
            .main_message(MainMsg::InlineEditEnded { id, text: None });
        assert_eq!(title(&h.app, front.pane), "one");

        // 窗口失焦
        let id = begin(&mut h.app, front.tab);
        h.app.focus_changed(WIN, false);
        assert_eq!(ends(&mut h.app), [Edit::End(id, true)]);
        h.app.focus_changed(WIN, true);
        // 清空后提交：恢复程序设的标题
        h.app.main_message(MainMsg::InlineEditEnded {
            id,
            text: Some(String::new()),
        });
        assert_ne!(title(&h.app, front.pane), "one");

        // 切 tab（这里改的是后面那个 tab，切走的是活动 tab：只要切换就提交）
        let id = begin(&mut h.app, back.tab);
        let previous = ws(&h.app).tabs.active();
        ws_mut(&mut h.app).tabs.select_index(0);
        h.app.tab_switched(WIN, previous);
        assert_eq!(ends(&mut h.app), [Edit::End(id, true)]);
        h.app
            .main_message(MainMsg::InlineEditEnded { id, text: None });

        // 标题挪了位置（窗口变窄，tab 跟着变窄）：画下一帧时提交
        let id = begin(&mut h.app, front.tab);
        h.app.render(WIN);
        assert_eq!(ends(&mut h.app), [], "nothing moved yet");
        h.app.resized(WIN, (400, 600));
        h.app.tick(Instant::now());
        h.app.render(WIN);
        assert_eq!(ends(&mut h.app), [Edit::End(id, true)]);
        h.app
            .main_message(MainMsg::InlineEditEnded { id, text: None });
    }

    /// 端到端（真 kelp-vt、真 PTY）：Claude Code 风格的标题，先 `Claude Code`，过一会儿换成
    /// 会话主题，主题那一条是单独的一块输出，之后不再有输出。tab 上显示的要是主题。标题字符串
    /// 是照 Claude Code 的格式造的（✳ 前缀、主题、" | 用户名"），不是录制里的原样；"OSC 0 以
    /// BEL 结尾、前后不在同步更新块里、之后没有输出"是看录制 claude-2.kelprec（2.1.304）时的
    /// 观察，【待验证】没有逐字节核对。
    #[test]
    #[cfg(target_os = "macos")]
    fn an_agent_title_set_after_the_last_output_reaches_the_tab() {
        let clip = clipboard();
        let (tx, wakes) = mpsc::channel();
        let mut h = offscreen(session(&clip, Arc::new(ChanWake(tx))));
        let script = r"printf '\033]0;Claude Code\007'; sleep 0.2; printf 'hi\r\n'; sleep 0.2; printf '\033]0;\342\234\263 Respond to greeting | henrylo\007'; exec sleep 30";
        let tab = open_vt_tab(&mut h.app, script);
        let want = "Respond to greeting | henrylo";
        let label = |app: &Session| {
            let model = app.tab_bar_model(ws(app));
            let i = ws(app).tabs.iter().position(|id| id == tab).unwrap();
            model.tabs[i].title.clone()
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        while label(&h.app) != want {
            let left = deadline.saturating_duration_since(Instant::now());
            if wakes.recv_timeout(left).is_err() {
                panic!("the tab stayed at {:?}, saw {seen:?}", label(&h.app));
            }
            h.app.process_main_queue();
            let now = label(&h.app);
            if seen.last() != Some(&now) {
                seen.push(now);
            }
        }
    }

    /// Claude Code 工作时的标题：字形 ◐/◑ 交替，空闲时换回 ✳，OSC 0 有时夹在 DEC 2026 同步输出
    /// 里，前后穿插着普通输出（字节序列来自静态阅读 2.1.308 的打包 JS）。tab 和窗口标题都只显示
    /// 去掉字形以后的标题，字形一换不再重设窗口标题。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_busy_agent_title_inside_synchronized_output_reaches_the_tab() {
        let clip = clipboard();
        let (tx, wakes) = mpsc::channel();
        let mut h = offscreen(session(&clip, Arc::new(ChanWake(tx))));
        let script = concat!(
            r"printf '\033]0;\342\234\263 Claude Code\007'; sleep 0.2; ",
            r"printf '\033[?2026h\033[2K\r> fix the tab title\033[?2026l'; sleep 0.2; ",
            r"printf '\033[?2026h\033]0;\342\227\220 Kelp tab title\007\r\nworking\033[?2026l'; sleep 0.2; ",
            r"printf '\033]0;\342\227\221 Kelp tab title\007'; sleep 0.2; ",
            r"printf 'done\r\n\033]0;\342\234\263 Kelp tab title\007'; exec sleep 30",
        );
        let tab = open_vt_tab(&mut h.app, script);
        let want = "Kelp tab title";
        let label = |app: &Session| {
            let model = app.tab_bar_model(ws(app));
            let i = ws(app).tabs.iter().position(|id| id == tab).unwrap();
            model.tabs[i].title.clone()
        };
        let raw = |app: &Session| {
            app.panes
                .focused(tab)
                .map(|p| p.core().lock().title().to_owned())
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut windows = Vec::new();
        // 内核收到最后的 ✳ 以后再处理一轮，它带来的事件才都处理过。
        loop {
            let last = raw(&h.app).as_deref() == Some("\u{2733} Kelp tab title");
            h.app.process_main_queue();
            drain(&mut h.app, |effect| {
                if let Effect::Window(WIN, WindowEffect::SetTitle(t)) = effect {
                    windows.push(t);
                }
            });
            if last {
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if wakes.recv_timeout(left).is_err() {
                panic!("the core title stayed at {:?}", raw(&h.app));
            }
        }
        assert_eq!(label(&h.app), want);
        assert_eq!(windows, ["Claude Code", want]);
    }

    /// 开一个 tab 并切过去，内核是真的 kelp-vt，子进程是 `/bin/sh -c script`（不读用户的 rc、
    /// 不写 shell 历史）。
    #[cfg(unix)]
    fn open_vt_tab(app: &mut Session, script: &str) -> TabId {
        if app.windows.get(WIN).is_none() {
            app.headless_window(WIN);
        }
        let tab = app.tab_ids.alloc();
        ws_mut(app).tabs.open(tab);
        let grid = GridSize {
            cols: 80,
            rows: 24,
            cell_width_px: 8,
            cell_height_px: 16,
        };
        let config = crate::setup::term_config(
            grid,
            Default::default(),
            kelp_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let pane_id = app.panes.alloc();
        let listener = ProxyListener {
            pane: pane_id,
            main_tx: app.main_tx.clone(),
            gate: gate.clone(),
        };
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ptys: app.ptys.clone(),
            ..Default::default()
        };
        let core = Box::new(kelp_vt::Terminal::new(config));
        let pane = Pane::spawn(core, grid, options, gate, listener).unwrap();
        app.panes.add_tab(tab, pane_id, pane);
        tab
    }

    /// 程序把同样的标题又发了一遍（shell 每次出提示符都发）：窗口标题不重设。变了照常设。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_repeated_program_title_does_not_reset_the_window_title() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let set_title = |app: &mut Session, t: &str| {
            app.main_message(MainMsg::CoreEvents(
                tab.pane,
                vec![TermEvent::Title(t.into())],
            ));
            let mut titles = Vec::new();
            drain(app, |effect| {
                if let Effect::Window(WIN, WindowEffect::SetTitle(t)) = effect {
                    titles.push(t);
                }
            });
            titles
        };
        assert_eq!(set_title(&mut h.app, "vim"), ["vim"]);
        assert_eq!(set_title(&mut h.app, "vim"), Vec::<String>::new());
        assert_eq!(set_title(&mut h.app, "top"), ["top"]);
    }

    /// 标题出栈回到"程序没设过"（kelp-vt 推一个空标题，见 `title_pop_returns_to_never_set`）：
    /// tab 退回后备的名字，不是空标题，也不留着出栈前的标题。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_title_popped_back_to_unset_falls_back() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let fallback = h.app.panes.get(tab.pane).unwrap().title.clone();
        assert!(!fallback.is_empty());
        for t in ["nvim", ""] {
            h.app.main_message(MainMsg::CoreEvents(
                tab.pane,
                vec![TermEvent::Title(t.into())],
            ));
        }
        let title = &h.app.panes.get(tab.pane).unwrap().title;
        assert!(!title.is_empty());
        assert_ne!(title, "nvim");
    }

    /// 编辑期间程序改了标题（OSC 2）：标题位置不变，不打断编辑；原样提交预填的标题不算起名字，
    /// 之后显示程序的新标题。
    #[test]
    #[cfg(target_os = "macos")]
    fn renaming_keeps_the_program_title_when_unchanged() {
        let clip = clipboard();
        let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let set_title = |app: &mut Session, t: &str| {
            app.main_message(MainMsg::CoreEvents(
                tab.pane,
                vec![TermEvent::Title(t.into())],
            ));
        };
        set_title(&mut h.app, "vim");
        h.app.render(WIN);
        let id = begin(&mut h.app, tab.tab);
        set_title(&mut h.app, "bash");
        h.app.render(WIN);
        assert_eq!(edits(&mut h.app), [], "a new title does not end the edit");
        h.app.main_message(MainMsg::InlineEditEnded {
            id,
            text: Some("vim".into()),
        });
        let pane = h.app.panes.get(tab.pane).unwrap();
        assert_eq!(pane.custom_title(), None);
        assert_eq!(pane.title, "bash");
        // 程序之后再改，照样跟着变。
        set_title(&mut h.app, "top");
        assert_eq!(h.app.panes.get(tab.pane).unwrap().title, "top");
    }

    /// 被改名的 tab 关掉了：输入框丢掉、不回报；万一结果已经在路上，编号对不上，不算。改另一个
    /// tab 时先提交这一个，它的结果晚到也照样生效。
    #[test]
    #[cfg(target_os = "macos")]
    fn renaming_results_are_claimed_by_id() {
        let clip = clipboard();
        let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.render(WIN);

        // 先改 a，再改 b：a 先提交，结果晚到
        let first = begin(&mut h.app, a.tab);
        h.app.begin_rename(b.tab);
        let second = match edits(&mut h.app).as_slice() {
            [Edit::End(id, true), Edit::Begin(next, ..)] if *id == first => *next,
            other => panic!("{other:?}"),
        };
        assert_ne!(first, second);
        assert_eq!(ws(&h.app).renaming_tab(), Some(b.tab));
        h.app.main_message(MainMsg::InlineEditEnded {
            id: first,
            text: Some("alpha".into()),
        });
        assert_eq!(h.app.panes.get(a.pane).unwrap().title, "alpha");
        assert_eq!(ws(&h.app).renaming_tab(), Some(b.tab));

        // b 关掉：丢掉，不提交
        h.app.close_tab(b.tab);
        assert_eq!(edits(&mut h.app), [Edit::End(second, false)]);
        assert_eq!(ws(&h.app).renaming_tab(), None);
        // 过期的结果（前端在丢掉之前已经发出）：不算，也不会落到别的 tab 上
        h.app.main_message(MainMsg::InlineEditEnded {
            id: second,
            text: Some("beta".into()),
        });
        assert_ne!(h.app.panes.get(c.pane).unwrap().title, "beta");
        assert_ne!(h.app.panes.get(a.pane).unwrap().title, "beta");
        // 没在编辑时，关 tab 不发结束
        h.app.close_tab(c.tab);
        assert_eq!(edits(&mut h.app), []);
    }

    /// 分隔条：指针移上去变左右箭头、移开变回来；只按不拖不写状态文件；拖动时指针在哪里都不算
    /// 悬停；拖到一半失焦就结束，之后移动指针侧栏不再跟着走。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_sidebar_grip_drag_lifecycle() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = TabPlacement::Left;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");
        app.state_path = Some(path.clone());
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        let layout = |app: &Session| {
            let w = app.windows.view(WIN).unwrap();
            ws(app).tab_layout(w)
        };
        let cursors = |app: &mut Session| {
            let mut shapes = Vec::new();
            drain(app, |effect| {
                if let Effect::Window(_, WindowEffect::SetCursor(shape)) = effect {
                    shapes.push(shape);
                }
            });
            shapes
        };
        let move_to = |app: &mut Session, (x, y): (f32, f32)| {
            app.pointer_moved(WIN, (f64::from(x), f64::from(y)));
        };
        let press = |app: &mut Session, pressed| {
            app.mouse_button(WIN, Some(kelp_core::MouseButton::Left), pressed, None);
        };
        let g = layout(&h.app).grip;
        assert!(g.w > 0.0);
        let grip = (g.x + g.w / 2.0, g.y + g.h / 2.0);
        let grid = (700.0, 300.0);

        cursors(&mut h.app);
        move_to(&mut h.app, grip);
        assert_eq!(cursors(&mut h.app), [CursorShape::ColResize]);
        move_to(&mut h.app, grid);
        assert_eq!(cursors(&mut h.app), [CursorShape::Default]);

        // 只按不拖：宽度没变，不写文件。
        let before = ws(&h.app).sidebar;
        move_to(&mut h.app, grip);
        press(&mut h.app, true);
        press(&mut h.app, false);
        assert_eq!(ws(&h.app).sidebar, before);
        assert!(!path.exists());

        // 拖到最窄（夹到 MIN_SIDEBAR）以后指针在侧栏里的 tab 上：不算悬停。
        let t = layout(&h.app).tabs[0].tab;
        let over_tab = (140.0, t.y + t.h / 2.0);
        cursors(&mut h.app);
        press(&mut h.app, true);
        move_to(&mut h.app, over_tab);
        // 用户看到的：拖动中光标一直是左右箭头，不会切回普通箭头或手形。
        assert!(
            cursors(&mut h.app)
                .iter()
                .all(|shape| *shape == CursorShape::ColResize)
        );
        assert_eq!(ws(&h.app).sidebar.width, chrome::MIN_SIDEBAR);
        assert!(!ws(&h.app).sidebar.collapsed);
        assert!(chrome::contains(
            layout(&h.app).tabs[0].tab,
            over_tab.0,
            over_tab.1
        ));
        // 还是按下时的分隔条，没换成指针下的 tab。
        assert_eq!(h.app.windows.view(WIN).unwrap().tab_hover, Some(Hit::Grip));
        press(&mut h.app, false);
        assert_eq!(
            state_file::load(&path).sidebar_width,
            Some(chrome::MIN_SIDEBAR)
        );

        // 拖到一半失焦：拖动结束，之后移动指针侧栏不动。
        let g = layout(&h.app).grip;
        move_to(&mut h.app, (g.x + g.w / 2.0, g.y + g.h / 2.0));
        press(&mut h.app, true);
        move_to(&mut h.app, (250.0, 300.0));
        let dragged = ws(&h.app).sidebar;
        h.app.focus_changed(WIN, false);
        move_to(&mut h.app, (350.0, 300.0));
        assert_eq!(ws(&h.app).sidebar, dragged);
        // 文件里的宽度取整到 pt。
        assert_eq!(
            state_file::load(&path).sidebar_width,
            Some(dragged.width.round())
        );
    }

    /// 原生 tab 栏（Native）的窗口：scale 1，1000×600，配置的 tab 位置是 `placement`。
    #[cfg(target_os = "macos")]
    fn native_window(placement: TabPlacement) -> Offscreen {
        let mut config = Config::default();
        config.window.tab_position = placement;
        config.window.sidebar_width = 300.0;
        let app = Session::new(
            Arc::new(NoWake),
            Box::new(FakeHost(Rc::default())),
            None,
            config::Loaded {
                config,
                problems: Vec::new(),
            },
            Paths::infer(),
            "0.0.0",
        );
        offscreen_with(app, (1000, 600), 1.0, ChromeMode::Native)
    }

    /// 发给原生 tab 栏的效果。
    #[cfg(target_os = "macos")]
    #[derive(Debug, PartialEq)]
    enum NativeFx {
        Tabs(Vec<(TabId, String)>, Option<TabId>),
        Layout(TabLayout),
        Rename(TabId),
        Menu(Option<(f64, f64)>),
    }

    /// 像 kelp-ffi 那样先同步再派发，收下原生 tab 栏的效果。
    #[cfg(target_os = "macos")]
    fn native_fx(app: &mut Session) -> Vec<NativeFx> {
        app.sync_native_chrome();
        let mut out = Vec::new();
        drain(app, |effect| match effect {
            Effect::Window(WIN, WindowEffect::TabsChanged { tabs, active }) => out.push(
                NativeFx::Tabs(tabs.into_iter().map(|t| (t.id, t.title)).collect(), active),
            ),
            Effect::Window(WIN, WindowEffect::TabLayoutChanged(layout)) => {
                out.push(NativeFx::Layout(layout))
            }
            Effect::Window(WIN, WindowEffect::BeginTabRename(tab)) => {
                out.push(NativeFx::Rename(tab))
            }
            Effect::Window(WIN, WindowEffect::PopupMenu { at, .. }) => out.push(NativeFx::Menu(at)),
            _ => {}
        });
        out
    }

    /// Native：网格铺满 view，不画 tab 栏（没有 spinner 要的帧），标题栏几何不算数，
    /// 最小尺寸只算网格。
    #[test]
    #[cfg(target_os = "macos")]
    fn native_chrome_gives_the_whole_view_to_the_grid() {
        let mut h = native_window(TabPlacement::Left);
        h.app.set_titlebar(
            WIN,
            TitlebarMetrics {
                height: 40.0,
                ..TitlebarMetrics::default()
            },
        );
        assert!(!h.app.command_state(Some(WIN)).is_full_screen());
        // 几何不用，全屏状态照记（菜单标题按它显示）。
        h.app.set_titlebar(
            WIN,
            TitlebarMetrics {
                height: 28.0,
                fullscreen: true,
                ..TitlebarMetrics::default()
            },
        );
        assert!(h.app.command_state(Some(WIN)).is_full_screen());
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.render(WIN);
        let w = h.app.windows.view(WIN).unwrap();
        assert_eq!(w.chrome.grid, Rect::new(0.0, 0.0, 1000.0, 600.0));
        assert!(w.chrome.sidebar.is_none() && w.chrome.drag.is_empty());
        assert!(w.tab_ui.is_empty(), "no tab bar drawn");
        assert_eq!(w.tab_bar, None);
        assert!(h.app.tab_bar_hit(WIN, (10.0, 10.0)).is_none());
        let (min_w, min_h) = min_window_size(w);
        assert!(min_w > 0.0 && min_h > 0.0);
        assert_eq!(
            min_w, w.chrome_input.min_grid_width,
            "no sidebar in the minimum"
        );
        assert_eq!(
            chrome::min_size(&w.chrome_input, min_h).0,
            min_w + chrome::SQUEEZED_SIDEBAR,
            "drawn chrome would add the squeezed sidebar"
        );
    }

    /// Native：建窗口时发一次布局和空的 tab 列表；之后变了才发，每次同步最多一次；Drawn 不发。
    #[test]
    #[cfg(target_os = "macos")]
    fn native_tabs_are_sent_once_per_change() {
        let mut h = native_window(TabPlacement::Left);
        let layout = TabLayout {
            placement: TabPlacement::Left,
            collapsed: false,
            sidebar_glass: Config::default().window.sidebar_glass,
            width: 300.0,
        };
        assert_eq!(
            native_fx(&mut h.app),
            [NativeFx::Layout(layout), NativeFx::Tabs(Vec::new(), None)]
        );
        assert_eq!(native_fx(&mut h.app), [], "nothing changed");

        let a = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
        let title = |app: &Session, tab| app.panes.focused(tab).unwrap().title.clone();
        let ta = title(&h.app, a);
        assert_eq!(
            native_fx(&mut h.app),
            [NativeFx::Tabs(vec![(a, ta.clone())], Some(a))]
        );
        assert_eq!(native_fx(&mut h.app), []);

        h.app.tab_renamed(WIN, a, "build", &ta);
        assert_eq!(
            native_fx(&mut h.app),
            [NativeFx::Tabs(vec![(a, "build".into())], Some(a))]
        );

        let b = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
        ws_mut(&mut h.app).tabs.select_index(1);
        let tb = title(&h.app, b);
        native_fx(&mut h.app);
        h.app.tab_select(WIN, a);
        assert_eq!(
            native_fx(&mut h.app),
            [NativeFx::Tabs(
                vec![(a, "build".into()), (b, tb.clone())],
                Some(a)
            )],
            "a select shows up in the same call"
        );
        h.app.tab_move(WIN, b, 99);
        assert_eq!(native_fx(&mut h.app), [], "already last");
        h.app.tab_move(WIN, b, 0);
        assert_eq!(
            native_fx(&mut h.app),
            [NativeFx::Tabs(vec![(b, tb), (a, "build".into())], Some(a))]
        );

        // 快照之后关掉的 tab、别的窗口：什么都不做。
        let gone = TabId::from_raw(999);
        h.app.tab_select(WIN, gone);
        h.app.tab_move(WIN, gone, 0);
        h.app.tab_renamed(WIN, gone, "x", "");
        h.app.tab_close(WIN, gone);
        h.app.tab_context_menu_native(WIN, gone);
        h.app.tab_select(WindowId(99), b);
        assert_eq!(native_fx(&mut h.app), []);

        let mut drawn = offscreen(session(&clipboard(), Arc::new(NoWake)));
        open_fake_tab(&mut drawn.app, "exec sleep 30", None);
        assert_eq!(native_fx(&mut drawn.app), [], "drawn chrome sends nothing");
    }

    /// Native：agent 的状态变了也发，带上状态和 tooltip；没变不再发。
    #[test]
    #[cfg(target_os = "macos")]
    fn native_tabs_follow_the_agent_status() {
        let mut h = native_window(TabPlacement::Top);
        let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
        native_fx(&mut h.app);
        let statuses = |app: &mut Session| {
            app.sync_native_chrome();
            let mut got = Vec::new();
            drain(app, |effect| {
                if let Effect::Window(WIN, WindowEffect::TabsChanged { tabs, .. }) = effect {
                    got.push(
                        tabs.into_iter()
                            .map(|t| (t.status, t.tooltip))
                            .collect::<Vec<_>>(),
                    );
                }
            });
            got
        };
        report(&mut h.app, fake.pane, kelp_agents::AgentState::Working);
        assert_eq!(
            statuses(&mut h.app),
            [vec![(Some(TabStatus::Working), Some("Working"))]]
        );
        assert_eq!(statuses(&mut h.app), Vec::<Vec<_>>::new());
        report(&mut h.app, fake.pane, kelp_agents::AgentState::Error(None));
        assert_eq!(
            statuses(&mut h.app),
            [vec![(Some(TabStatus::Error), Some("Error"))]]
        );
    }

    /// Native：原样提交、原来没起过名字时不算起名字；空的清掉起的名字。
    #[test]
    #[cfg(target_os = "macos")]
    fn native_rename_follows_the_prefill_rule() {
        let mut h = native_window(TabPlacement::Top);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
        let custom = |app: &Session| {
            app.panes
                .focused(a)
                .unwrap()
                .custom_title()
                .map(str::to_owned)
        };
        let prefill = h.app.panes.focused(a).unwrap().title.clone();
        h.app.tab_renamed(WIN, a, &prefill, &prefill);
        assert_eq!(
            custom(&h.app),
            None,
            "unchanged text keeps the program title"
        );
        h.app.tab_renamed(WIN, a, "logs", &prefill);
        assert_eq!(custom(&h.app).as_deref(), Some("logs"));
        h.app.tab_renamed(WIN, a, "  ", "logs");
        assert_eq!(custom(&h.app), None, "blank clears the name");
    }

    /// Native：菜单的 Rename Tab 让前端在 tab 上编辑，不叠输入框；tab 的右键菜单在前端记下的
    /// 位置弹，选了照常执行。
    #[test]
    #[cfg(target_os = "macos")]
    fn native_rename_and_tab_menu_go_through_the_front_end() {
        let mut h = native_window(TabPlacement::Top);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
        native_fx(&mut h.app);
        h.app.begin_rename(a);
        assert_eq!(native_fx(&mut h.app), [NativeFx::Rename(a)]);
        assert!(h.app.windows.view(WIN).unwrap().renames.is_empty());

        h.app.tab_context_menu_native(WIN, b);
        assert_eq!(native_fx(&mut h.app), [NativeFx::Menu(None)]);
        assert!(matches!(h.app.context_target, Some((WIN, ContextTarget::Tab(t))) if t == b));
        h.app.tab_bar_context_menu_native(WIN);
        assert_eq!(native_fx(&mut h.app), [NativeFx::Menu(None)]);
        assert!(matches!(
            h.app.context_target,
            Some((WIN, ContextTarget::TabBar))
        ));
    }

    /// Native：侧栏的回报夹到范围里存进状态文件，不回声；夹过的下次同步时发回去。菜单的
    /// Hide Sidebar 不做 Rust 这边的动画，发新布局。
    #[test]
    #[cfg(target_os = "macos")]
    fn native_sidebar_reports_are_saved_without_an_echo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kelp/state.toml");
        let mut h = native_window(TabPlacement::Left);
        h.app.state_path = Some(path.clone());
        let layout = |width, collapsed| TabLayout {
            placement: TabPlacement::Left,
            collapsed,
            sidebar_glass: Config::default().window.sidebar_glass,
            width,
        };
        native_fx(&mut h.app);

        h.app.sidebar_changed(WIN, 250.0, false);
        assert_eq!(ws(&h.app).sidebar, SidebarState::new(250.0, false));
        assert_eq!(state_file::load(&path).sidebar_width, Some(250.0));
        assert_eq!(native_fx(&mut h.app), [], "no echo");

        h.app.sidebar_changed(WIN, 1000.0, false);
        assert_eq!(ws(&h.app).sidebar.width, chrome::MAX_SIDEBAR);
        assert_eq!(
            native_fx(&mut h.app),
            [NativeFx::Layout(layout(chrome::MAX_SIDEBAR, false))]
        );

        h.app.perform(WIN, Action::ToggleSidebar);
        assert!(ws(&h.app).sidebar_anim.is_none(), "the front end animates");
        assert!(state_file::load(&path).sidebar_collapsed);
        assert_eq!(
            native_fx(&mut h.app),
            [NativeFx::Layout(layout(chrome::MAX_SIDEBAR, true))]
        );

        h.app.sidebar_changed(WindowId(99), 200.0, false);
        assert_eq!(ws(&h.app).sidebar.width, chrome::MAX_SIDEBAR);
    }

    // ---- 多窗口（macos-shell.md 第 4b 阶段第 9 节） ----

    const WIN2: WindowId = WindowId(8);
    const WIN3: WindowId = WindowId(9);

    /// 菜单命令的 id。
    fn command_id(action: Action) -> crate::spec::CommandId {
        (0..)
            .find(|&id| commands::action(id) == Some(action))
            .unwrap()
    }

    /// 派发到现在为止的效果，按 Debug 记下来。
    fn effects(app: &mut Session) -> Vec<String> {
        let mut seen = Vec::new();
        drain(app, |effect| seen.push(format!("{effect:?}")));
        seen
    }

    /// New Window：seed 记下发命令的窗口焦点 pane 的工作目录，没有窗口时是 None（主目录）；
    /// 前端开不了新窗口时什么也不发。
    #[test]
    #[cfg(unix)]
    fn new_window_seeds_the_cwd_of_the_window_it_came_from() {
        let dir = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(dir.path()).unwrap();
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let fake = open_fake_tab(&mut app, "exec sleep 30", Some(dir.clone()));
        wait_until("the shell is in the directory", || {
            app.panes.get(fake.pane).and_then(Pane::working_dir) == Some(dir.clone())
        });
        drain(&mut app, |_| {});

        app.perform(WIN, Action::NewWindow);
        assert_eq!(
            effects(&mut app),
            Vec::<String>::new(),
            "winit has one window"
        );
        assert!(app.window_seeds.is_empty());

        app.set_can_open_windows(true);
        app.perform(WIN, Action::NewWindow);
        app.main_message(MainMsg::Command(None, command_id(Action::NewWindow), false));
        assert_eq!(
            effects(&mut app),
            ["App(NewWindow(1))", "App(NewWindow(2))"]
        );
        assert_eq!(app.window_seeds[&1].0, Seed::Cwd(Some(dir)));
        let home = std::env::var_os("HOME").map(PathBuf::from);
        assert_eq!(app.window_seeds[&2].0, Seed::Cwd(home));
    }

    /// 前端建好窗口、第一次定下网格时按 seed 开 tab，seed 用掉；seed 是 0 或者不认识时也开一个。
    /// start 之前建的窗口（第一个）不在这里开。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_new_window_opens_a_tab_from_its_seed() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.app.set_titlebar(WIN, TitlebarMetrics::default());
        assert_eq!(h.tabs(WIN), [], "the first tab is start's");
        h.app.set_can_open_windows(true);
        h.app.started = true;
        h.app.request_window(Seed::Cwd(None));
        h.attach(WIN2, 1, ChromeMode::Drawn);
        assert!(h.app.window_seeds.is_empty(), "taken");
        assert_eq!(h.tabs(WIN2).len(), 1);
        h.attach(WIN3, 0, ChromeMode::Drawn);
        assert_eq!(h.tabs(WIN3).len(), 1);
        h.attach(WindowId(10), 99, ChromeMode::Drawn);
        assert_eq!(h.tabs(WindowId(10)).len(), 1);
        // 之后的 set_titlebar（尺寸、全屏）不再开。
        h.app.set_titlebar(WIN2, TitlebarMetrics::default());
        assert_eq!(h.tabs(WIN2).len(), 1);
    }

    /// 建窗口失败：attach 失败或者前端在 attach 之前就失败了（drop_seed），seed 都丢掉。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_window_that_fails_to_open_drops_its_seed() {
        use wgpu::rwh::{AppKitWindowHandle, RawWindowHandle};
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.set_can_open_windows(true);
        app.request_window(Seed::Cwd(None));
        app.request_window(Seed::Cwd(None));
        let target = SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: None,
            raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(
                std::ptr::NonNull::dangling(),
            )),
        };
        // SAFETY: 检查在建 surface 之前，view 指针不会被用到。
        let attached =
            unsafe { app.attach_window(WIN2, target, (800, 500), 2.0, ChromeMode::Drawn, 1) };
        assert!(attached.is_err());
        assert!(!app.window_seeds.contains_key(&1));
        app.drop_seed(2);
        app.drop_seed(77);
        assert!(app.window_seeds.is_empty());
    }

    /// 同时等着的 seed 最多 [`MAX_SEEDS`] 个；过了 [`SEED_TTL`] 的在下次登记时丢掉，取的时候也不算。
    #[test]
    fn window_seeds_are_capped_and_expire() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.set_can_open_windows(true);
        for _ in 0..MAX_SEEDS + 1 {
            app.request_window(Seed::Cwd(None));
        }
        assert_eq!(app.window_seeds.len(), MAX_SEEDS);
        assert_eq!(effects(&mut app).len(), MAX_SEEDS);

        let old = Instant::now()
            .checked_sub(SEED_TTL + Duration::from_secs(1))
            .unwrap();
        for id in [1, 2] {
            app.window_seeds.get_mut(&id).unwrap().1 = old;
        }
        app.request_window(Seed::Cwd(None));
        assert_eq!(app.window_seeds.len(), MAX_SEEDS - 1);
        assert!(!app.window_seeds.contains_key(&1));
        assert_eq!(
            effects(&mut app),
            [format!("App(NewWindow({}))", MAX_SEEDS + 1)]
        );

        app.window_seeds.get_mut(&3).unwrap().1 = old;
        assert_eq!(app.take_seed(3), None, "expired");
        assert_eq!(app.take_seed(4), Some(Seed::Cwd(None)));
    }

    /// `Seed::Tab`：新窗口把那个 tab 挪过来（pane 和进程不变），不另开；那个 tab 在新窗口出来
    /// 之前一直在原来的窗口里，已经关了时开一个新 tab。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_tab_seed_moves_the_tab_into_the_new_window() {
        let mut h = native_window(TabPlacement::Top);
        h.app.set_can_open_windows(true);
        h.app.started = true;
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let pid = h.app.panes.get(b.pane).unwrap().child_pid();
        drain(&mut h.app, |_| {});

        h.app.tab_move_to_new_window(WIN, b.tab);
        assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
        assert_eq!(h.tabs(WIN), [a.tab, b.tab], "stays until the window opens");
        h.attach(WIN2, 1, ChromeMode::Native);
        assert_eq!(h.tabs(WIN2), [b.tab]);
        assert_eq!(h.tabs(WIN), [a.tab]);
        assert_eq!(h.app.panes.focused_id(b.tab), Some(b.pane));
        assert_eq!(h.app.panes.get(b.pane).unwrap().child_pid(), pid);

        // 挪之前 tab 关了：开一个新的。
        let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.tab_move_to_new_window(WIN, a.tab);
        h.app.close_tab(a.tab);
        h.attach(WIN3, 2, ChromeMode::Native);
        let opened = h.tabs(WIN3);
        assert_eq!(opened.len(), 1);
        assert!(opened[0] != a.tab && opened[0] != c.tab, "{opened:?}");
        assert_eq!(h.tabs(WIN), [c.tab]);
    }

    /// 拖出开新窗口，新窗口出来之前源窗口的另一个 tab 关了：新窗口拿走最后一个 tab，源窗口
    /// 空了只关窗（`Window(.., Close)`），不问，也不当作退出（还有新窗口）。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_seed_that_takes_the_last_tab_closes_the_source_window() {
        let mut h = native_window(TabPlacement::Top);
        h.app.set_can_open_windows(true);
        h.app.started = true;
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});

        h.app.tab_move_to_new_window(WIN, b.tab);
        assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
        h.app.close_tab(a.tab);
        assert_eq!(h.tabs(WIN), [b.tab]);
        drain(&mut h.app, |_| {});
        h.attach(WIN2, 1, ChromeMode::Native);
        assert_eq!(h.tabs(WIN2), [b.tab]);
        let seen = effects(&mut h.app);
        assert!(
            seen.contains(&format!("Window({WIN:?}, Close)")),
            "{seen:?}"
        );
        assert!(
            !seen
                .iter()
                .any(|e| e.contains("ShowSheet") || e.contains("Quit")),
            "{seen:?}"
        );
    }

    /// 新窗口出来之前 tab 被拖进了第三个窗口：新窗口不去抢，开一个新 tab；第三个窗口不动。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_tab_seed_does_not_take_a_tab_that_moved_on() {
        let mut h = native_window(TabPlacement::Top);
        h.app.set_can_open_windows(true);
        h.app.started = true;
        h.attach(WIN2, 0, ChromeMode::Native);
        let other = h.tabs(WIN2);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});

        h.app.tab_move_to_new_window(WIN, b.tab);
        assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
        h.app.tab_move_to_window(WIN2, b.tab, 0);
        assert_eq!(h.tabs(WIN2)[0], b.tab);
        h.attach(WIN3, 1, ChromeMode::Native);
        let opened = h.tabs(WIN3);
        assert_eq!(opened.len(), 1);
        assert!(opened[0] != b.tab, "{opened:?}");
        assert_eq!(h.tabs(WIN2), [&[b.tab][..], &other].concat());
        assert_eq!(h.tabs(WIN), [a.tab]);
        // 登记之后离开过、新窗口出来时又回到了登记时的窗口：照样挪过去。只看新窗口出来那一刻
        // tab 在不在登记时的窗口里。
        h.app.tab_move_to_window(WIN, b.tab, 9);
        h.app.tab_move_to_new_window(WIN, b.tab);
        h.app.tab_move_to_window(WIN2, b.tab, 0);
        h.app.tab_move_to_window(WIN, b.tab, 9);
        assert_eq!(h.tabs(WIN), [a.tab, b.tab]);
        h.attach(WindowId(10), 2, ChromeMode::Native);
        assert_eq!(
            h.tabs(WindowId(10)),
            [b.tab],
            "it is back in the window it came from"
        );
    }

    /// 新窗口在第一次定下网格之前就关了（兜底，Swift 现在走不到）：不按 seed 挪 tab，tab 留在
    /// 原来的窗口里。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_window_closed_before_its_first_layout_takes_no_tab() {
        let mut h = native_window(TabPlacement::Top);
        h.app.set_can_open_windows(true);
        h.app.started = true;
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});

        h.app.tab_move_to_new_window(WIN, b.tab);
        assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
        h.attach_unlaid(WIN2, 1, ChromeMode::Native);
        h.app.close_requested(WIN2);
        h.app.set_titlebar(WIN2, TitlebarMetrics::default());
        assert!(h.tabs(WIN2).is_empty());
        assert_eq!(h.tabs(WIN), [a.tab, b.tab]);
    }

    /// kelp_tab_move_to_new_window 什么也不做的情况：Drawn、正在关的窗口、tab 不在这个窗口里、
    /// 唯一的 tab、同一个 tab 已经有新窗口在等。等着的 seed 用掉、丢掉或者过期以后可以再拖。
    #[test]
    #[cfg(target_os = "macos")]
    fn dragging_a_tab_out_is_refused_when_it_should_be() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.app.set_can_open_windows(true);
        h.app.started = true;
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let _b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.tab_move_to_new_window(WIN, a.tab);
        assert_eq!(effects(&mut h.app), Vec::<String>::new(), "drawn chrome");

        let mut h = native_window(TabPlacement::Top);
        h.app.set_can_open_windows(true);
        h.app.started = true;
        h.attach(WIN2, 0, ChromeMode::Native);
        let lone = h.tabs(WIN2)[0];
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.tab_move_to_new_window(WIN2, a.tab);
        h.app.tab_move_to_new_window(WIN, lone);
        h.app.tab_move_to_new_window(WIN, TabId::from_raw(999));
        h.app.tab_move_to_new_window(WIN2, lone);
        assert_eq!(effects(&mut h.app), Vec::<String>::new());
        assert!(h.app.window_seeds.is_empty());

        h.app.tab_move_to_new_window(WIN, a.tab);
        h.app.tab_move_to_new_window(WIN, a.tab);
        assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"], "one per tab");
        h.app.tab_move_to_new_window(WIN, b.tab);
        assert_eq!(effects(&mut h.app), ["App(NewWindow(2))"], "another tab");
        h.app.drop_seed(1);
        h.app.tab_move_to_new_window(WIN, a.tab);
        assert_eq!(
            effects(&mut h.app),
            ["App(NewWindow(3))"],
            "after drop_seed"
        );
        let old = Instant::now()
            .checked_sub(SEED_TTL + Duration::from_secs(1))
            .unwrap();
        h.app.window_seeds.get_mut(&3).unwrap().1 = old;
        h.app.tab_move_to_new_window(WIN, a.tab);
        assert_eq!(
            effects(&mut h.app),
            ["App(NewWindow(4))"],
            "after it expired"
        );

        // 正在关的窗口：tab 在 close_window 里已经全关了。
        h.app.close_window(WIN2);
        assert!(h.tabs(WIN2).is_empty());
        drain(&mut h.app, |_| {});
        h.app.tab_move_to_new_window(WIN2, lone);
        assert_eq!(effects(&mut h.app), Vec::<String>::new(), "closing");
    }

    /// kelp_tab_move_to_window：index 按挪之前的快照算（同一个窗口里落在自己前后那一格就是不动），
    /// 超出时放到最后；同一个窗口里排序时活动 tab 不变，挪进别的窗口时成为那里的活动 tab；源窗口
    /// 挪空了收到 Close，不问。
    #[test]
    #[cfg(target_os = "macos")]
    fn dropping_a_tab_on_a_tab_strip() {
        let mut h = native_window(TabPlacement::Top);
        h.attach(WIN2, 0, ChromeMode::Native);
        let x = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None).tab;
        let [a, b, c] =
            std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
        assert_eq!(ws(&h.app).tabs.active(), Some(c));
        for (index, expected) in [(0, [a, b, c]), (1, [a, b, c]), (2, [b, a, c])] {
            h.app.tab_move_to_window(WIN, a, 0);
            h.app.tab_move_to_window(WIN, a, index);
            assert_eq!(h.tabs(WIN), expected, "index {index}");
        }
        h.app.tab_move_to_window(WIN, a, 99);
        assert_eq!(h.tabs(WIN), [b, c, a]);
        assert_eq!(
            ws(&h.app).tabs.active(),
            Some(c),
            "reordering keeps the active tab"
        );

        h.app.tab_move_to_window(WIN2, c, 1);
        assert_eq!(h.tabs(WIN2), [x, c]);
        assert_eq!(h.app.windows.get(WIN2).unwrap().tabs.active(), Some(c));
        assert_eq!(h.tabs(WIN), [b, a]);
        h.app.tab_move_to_window(WIN2, b, 99);
        assert_eq!(h.tabs(WIN2), [x, c, b]);
        drain(&mut h.app, |_| {});
        h.app.tab_move_to_window(WIN2, a, 0);
        assert_eq!(h.tabs(WIN2), [a, x, c, b]);
        let seen = effects(&mut h.app);
        assert!(
            seen.contains(&format!("Window({WIN:?}, Close)")),
            "{seen:?}"
        );
        assert!(
            !seen
                .iter()
                .any(|e| e.contains("ShowSheet") || e.contains("Quit")),
            "{seen:?}"
        );
    }

    /// kelp_tab_move_to_window 什么也不做的情况：Drawn、目标窗口正在关、tab 不认识。
    #[test]
    #[cfg(target_os = "macos")]
    fn dropping_a_tab_is_refused_when_it_should_be() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let [a, b] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
        h.app.tab_move_to_window(WIN, a, 2);
        assert_eq!(h.tabs(WIN), [a, b], "drawn chrome");

        let mut h = native_window(TabPlacement::Top);
        h.attach(WIN2, 0, ChromeMode::Native);
        let [a, b] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
        h.app.tab_move_to_window(WIN, TabId::from_raw(999), 0);
        assert_eq!(h.tabs(WIN), [a, b]);
        h.app.close_window(WIN2);
        h.app.tab_move_to_window(WIN2, a, 0);
        assert_eq!(h.tabs(WIN), [a, b], "closing");
        assert!(h.tabs(WIN2).is_empty());
    }

    /// tab 挪进没有焦点的窗口：它的 pane 报失去焦点，源窗口切到的 tab 报得到焦点；前端随后把
    /// 目标窗口设成 key，两边各报一次。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_tab_moved_to_another_window_hands_focus_over() {
        use crate::fake_core::Call;
        let focus = |t: &FakeTab| -> Vec<bool> {
            let calls = std::mem::take(&mut *t.calls.lock().unwrap());
            calls
                .into_iter()
                .filter_map(|c| match c {
                    Call::Focus(f) => Some(f),
                    _ => None,
                })
                .collect()
        };
        let mut h = native_window(TabPlacement::Top);
        h.attach(WIN2, 0, ChromeMode::Native);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.focus_changed(WIN2, false);
        h.app.focus_changed(WIN, true);
        h.app.render(WIN);
        drain(&mut h.app, |_| {});
        let _ = (focus(&a), focus(&b));

        h.app.tab_move_to_window(WIN2, b.tab, 0);
        assert_eq!(focus(&a), [true]);
        assert_eq!(focus(&b), [false]);

        h.app.focus_changed(WIN, false);
        h.app.focus_changed(WIN2, true);
        assert_eq!(focus(&a), [false]);
        assert_eq!(focus(&b), [true]);
    }

    /// 关窗口（红灯）只数这个窗口里在跑任务的 tab，确认挂在这个窗口上；取消了什么都不关，
    /// 确认了关掉它的 tab、发 Close，别的窗口不动。
    #[test]
    #[cfg(target_os = "macos")]
    fn closing_a_window_asks_about_its_own_tabs_only() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.attach(WIN2, 0, ChromeMode::Drawn);
        let mine = open_fake_tab_in(&mut h.app, WIN2, "set -m; sleep 30; true", None);
        let idle = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
        let others: Vec<_> = (0..2)
            .map(|_| open_fake_tab(&mut h.app, "set -m; sleep 30; true", None))
            .collect();
        wait_until("every sleep holds the foreground", || {
            [mine.pane, others[0].pane, others[1].pane]
                .iter()
                .all(|&p| h.app.panes.get(p).is_some_and(Pane::is_running))
        });
        assert_eq!(h.app.busy_tab_count_in(WIN2), 1);
        drain(&mut h.app, |_| {});

        h.app.close_requested(WIN2);
        let asked = confirms_in(&mut h.app, WIN2);
        let expected = crate::closing::close_window_prompt(1).unwrap();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(
            (asked[0].1.as_str(), &asked[0].2),
            (expected.0, &expected.1)
        );
        h.app.main_message(MainMsg::DialogResult {
            id: asked[0].0,
            answer: Answer::Cancel,
        });
        assert_eq!(h.tabs(WIN2), [mine.tab, idle.tab]);
        assert!(!effects(&mut h.app).iter().any(|e| e.contains("Close")));

        h.app.close_requested(WIN2);
        let asked = confirms_in(&mut h.app, WIN2);
        h.app.main_message(MainMsg::DialogResult {
            id: asked[0].0,
            answer: Answer::Confirm,
        });
        assert_eq!(h.tabs(WIN2), []);
        assert!(h.app.panes.get(mine.pane).is_none() && h.app.panes.get(idle.pane).is_none());
        let seen = effects(&mut h.app);
        assert!(
            seen.contains(&format!("Window({WIN2:?}, Close)")),
            "{seen:?}"
        );
        assert!(!seen.iter().any(|e| e.contains("Quit")), "{seen:?}");
        assert_eq!(h.tabs(WIN).len(), 2);
        // 前端关窗口时 detach。
        h.app.detach_window(WIN2);
        assert_eq!(h.app.busy_tab_count(), 2);
    }

    /// 关最后一个窗口（没有任务在跑）：直接退出，不发 Close。
    #[test]
    #[cfg(target_os = "macos")]
    fn closing_the_last_window_quits() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        h.app.close_requested(WIN);
        let seen = effects(&mut h.app);
        assert!(seen.contains(&"App(Quit)".to_owned()), "{seen:?}");
        assert!(!seen.iter().any(|e| e.contains("Close")), "{seen:?}");
        assert!(h.app.panes.get(tab.pane).is_none());
    }

    /// 关掉一个窗口的最后一个 tab：还有别的窗口时只关这个窗口，不问；只剩它时退出。
    #[test]
    #[cfg(target_os = "macos")]
    fn closing_the_last_tab_closes_only_its_window() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.attach(WIN2, 0, ChromeMode::Drawn);
        let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let second = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
        drain(&mut h.app, |_| {});

        h.app.close_tab(second.tab);
        let seen = effects(&mut h.app);
        assert!(
            seen.contains(&format!("Window({WIN2:?}, Close)")),
            "{seen:?}"
        );
        assert!(
            !seen
                .iter()
                .any(|e| e.contains("Quit") || e.contains("ShowSheet"))
        );
        h.app.detach_window(WIN2);

        h.app.close_tab(first.tab);
        let seen = effects(&mut h.app);
        assert!(seen.contains(&"App(Quit)".to_owned()), "{seen:?}");
        assert!(!seen.iter().any(|e| e.contains("Close")), "{seen:?}");
    }

    /// 前端没经过 close_window 就释放了窗口（退出时逐个释放）：detach 关掉它剩下的 tab 和
    /// pane，不发 Close 也不退出。
    #[test]
    #[cfg(target_os = "macos")]
    fn detaching_a_window_closes_its_tabs() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.attach(WIN2, 0, ChromeMode::Drawn);
        let kept = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let gone = open_fake_tab_in(&mut h.app, WIN2, "set -m; sleep 30; true", None);
        wait_until("sleep holds the foreground", || {
            h.app.panes.get(gone.pane).is_some_and(Pane::is_running)
        });
        drain(&mut h.app, |_| {});
        h.app.detach_window(WIN2);
        assert!(h.app.panes.get(gone.pane).is_none());
        assert!(h.app.panes.get(kept.pane).is_some());
        assert_eq!(h.app.busy_tab_count(), 0);
        let seen = effects(&mut h.app);
        assert!(
            !seen
                .iter()
                .any(|e| e.contains("Close") || e.contains("Quit")),
            "{seen:?}"
        );
    }

    /// ⌘Q：数所有窗口的 tab，确认挂在 key window 上（不是发命令的窗口）；没有 key window 时
    /// 挂在第一个窗口上。
    #[test]
    #[cfg(target_os = "macos")]
    fn quitting_asks_on_the_key_window() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.attach(WIN2, 0, ChromeMode::Drawn);
        let a = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
        let b = open_fake_tab_in(&mut h.app, WIN2, "set -m; sleep 30; true", None);
        wait_until("both sleeps hold the foreground", || {
            [a.pane, b.pane]
                .iter()
                .all(|&p| h.app.panes.get(p).is_some_and(Pane::is_running))
        });
        h.app.focus_changed(WIN, true);
        h.app.focus_changed(WIN, false);
        h.app.focus_changed(WIN2, true);
        drain(&mut h.app, |_| {});

        h.app.perform(WIN, Action::Quit);
        let asked = confirms_in(&mut h.app, WIN2);
        let expected = crate::closing::quit_prompt(2).unwrap();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(
            (asked[0].1.as_str(), &asked[0].2),
            (expected.0, &expected.1)
        );
        h.app.main_message(MainMsg::DialogResult {
            id: asked[0].0,
            answer: Answer::Cancel,
        });

        h.app.focus_changed(WIN2, false);
        h.app
            .main_message(MainMsg::Command(None, command_id(Action::Quit), false));
        assert_eq!(confirms_in(&mut h.app, WIN).len(), 1);
    }

    /// 同一个窗口里 move_tab 的 index 是"插在哪一格"：往后挪时自己空出来的那格不算。
    #[test]
    #[cfg(target_os = "macos")]
    fn moving_a_tab_within_its_window_inserts_before_the_slot() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let [a, b, c] =
            std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
        h.app.move_tab(a, WIN, 2);
        assert_eq!(h.tabs(WIN), [b, a, c]);
        h.app.move_tab(c, WIN, 0);
        assert_eq!(h.tabs(WIN), [c, b, a]);
        h.app.move_tab(c, WIN, 3);
        assert_eq!(h.tabs(WIN), [b, a, c]);
    }

    /// 跨窗口 move_tab：pane 和进程不变，在目标窗口成为活动 tab；源窗口里跟它有关的状态清掉，
    /// 两个窗口都发 TABS_CHANGED；源窗口空了就关掉，不问。
    #[test]
    #[cfg(target_os = "macos")]
    fn moving_a_tab_to_another_window() {
        let mut h = native_window(TabPlacement::Top);
        h.attach(WIN2, 0, ChromeMode::Native);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let c = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
        let pid = h.app.panes.get(b.pane).unwrap().child_pid();
        h.app.sync_native_chrome();
        drain(&mut h.app, |_| {});
        ws_mut(&mut h.app).pressed_close = Some(b.tab);
        h.app.context_target = Some((WIN, ContextTarget::Tab(b.tab)));

        h.app.move_tab(b.tab, WIN2, 0);
        assert_eq!(h.tabs(WIN2), [b.tab, c.tab]);
        assert_eq!(h.app.windows.get(WIN2).unwrap().tabs.active(), Some(b.tab));
        assert_eq!(h.tabs(WIN), [a.tab]);
        assert_eq!(ws(&h.app).tabs.active(), Some(a.tab));
        assert_eq!(h.app.panes.focused_id(b.tab), Some(b.pane));
        assert_eq!(h.app.panes.get(b.pane).unwrap().child_pid(), pid);
        assert_eq!(ws(&h.app).pressed_close, None);
        assert!(h.app.context_target.is_none());
        h.app.sync_native_chrome();
        let mut changed = Vec::new();
        drain(&mut h.app, |effect| {
            if let Effect::Window(win, WindowEffect::TabsChanged { .. }) = effect {
                changed.push(win);
            }
        });
        changed.sort_by_key(|w| w.0);
        assert_eq!(changed, [WIN, WIN2]);

        h.app.move_tab(a.tab, WIN2, 9);
        assert_eq!(h.tabs(WIN2), [b.tab, c.tab, a.tab]);
        let seen = effects(&mut h.app);
        assert!(
            seen.contains(&format!("Window({WIN:?}, Close)")),
            "{seen:?}"
        );
        assert!(
            !seen
                .iter()
                .any(|e| e.contains("ShowSheet") || e.contains("Quit"))
        );
        assert!(h.app.panes.get(a.pane).is_some(), "nothing closed");
    }

    // ---- 第 1 步变异核对漏掉的四处（macos-shell.md 第 4b 阶段第 1 节） ----

    /// PTY 输出落在窗口的活动 tab：光标重新开始闪；后台 tab 的输出不算。
    #[test]
    #[cfg(unix)]
    fn output_in_the_active_tab_restarts_the_blink() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        let background = open_fake_tab(&mut app, "exec sleep 30", None);
        let active = open_fake_tab(&mut app, "exec sleep 30", None);
        assert_eq!(ws(&app).tabs.active(), Some(active.tab));
        // 很久没有输入：已经停在常亮，不再定时。
        let idle = |app: &mut Session| {
            let old = Instant::now()
                .checked_sub(crate::blink::IDLE_STOP + Duration::from_secs(1))
                .unwrap();
            ws_mut(app).blink = crate::blink::Blink::new(true, old);
        };
        let blinking = |app: &Session| ws(app).blink.next_change(true, Instant::now()).is_some();
        idle(&mut app);
        app.main_message(MainMsg::Wakeup(background.pane));
        assert!(!blinking(&app), "a background tab's output");
        app.main_message(MainMsg::Wakeup(active.pane));
        assert!(blinking(&app));
    }

    /// 拖选区的自动滚动到点才推进：没到点时定时不动，到点了才跑（这里没在拖，跑完就清掉）。
    #[test]
    fn autoscroll_runs_only_when_due() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.headless_window(WIN);
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        ws_mut(&mut app).autoscroll_at = Some(later);
        app.window_timers(WIN, now);
        assert_eq!(ws(&app).autoscroll_at, Some(later), "not due yet");
        ws_mut(&mut app).autoscroll_at = Some(now);
        app.window_timers(WIN, now);
        assert_eq!(ws(&app).autoscroll_at, None, "ran");
    }

    /// 窗口失焦时拖到一半的 tab 回到原位：松开收不到，不能一直挂着。
    #[test]
    #[cfg(target_os = "macos")]
    fn losing_focus_drops_a_tab_drag() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        let layout = {
            let w = ws(&h.app);
            w.tab_layout(w.view.as_ref().unwrap())
        };
        ws_mut(&mut h.app).tab_drag = Some((TabDrag::press(&layout, 0, 10.0, 10.0), first.tab));
        h.app.focus_changed(WIN, false);
        assert!(ws(&h.app).tab_drag.is_none());
    }

    /// 光标闪烁的下一次切换算进 Session 要醒来的时间。
    #[test]
    fn the_blink_wakes_the_session() {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.headless_window(WIN);
        assert_eq!(app.timers(), None);
        let at = Instant::now() + Duration::from_millis(250);
        ws_mut(&mut app).blink_wake_at = Some(at);
        assert_eq!(app.timers(), Some(at));
    }

    // ---- 第 2 步复查（afb）的后续 ----

    /// 从窗口来的 app 命令（`commands::is_app`）每一个都真的执行了，不会在 perform 里被吞掉。
    /// 名单里加了新命令，这里要跟着加一条检查。
    #[test]
    fn every_app_command_runs_from_a_window() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, "[font]\nsize = 20.0\n").unwrap();
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.headless_window(WIN);
        app.set_config_path(config);
        app.set_can_open_windows(true);
        let apps = commands::COMMANDS
            .iter()
            .map(|c| c.action)
            .filter(|&a| commands::is_app(a));
        for action in apps {
            app.config.font.size = 13.0;
            app.font_size = 13.0;
            app.perform(WIN, action);
            let seen = effects(&mut app);
            match action {
                Action::NewWindow => assert_eq!(seen, ["App(NewWindow(1))"]),
                Action::Quit => assert_eq!(seen, ["App(Quit)"]),
                Action::OpenSettings => assert_eq!(seen, ["App(OpenSettingsWindow)"]),
                Action::IncreaseFontSize => assert!(app.font_size > 13.0),
                Action::DecreaseFontSize => assert!(app.font_size < 13.0),
                Action::ResetFontSize => {
                    app.font_size = 15.0;
                    app.perform(WIN, action);
                    assert_eq!(app.font_size, 13.0);
                }
                Action::ReloadConfiguration => assert_eq!(app.config.font.size, 20.0),
                other => panic!("add a check for {other:?}"),
            }
        }
    }

    /// 派发到现在为止的效果，收下各窗口弹出的提示（窗口、id、标题）。
    #[cfg(target_os = "macos")]
    fn notices_anywhere(app: &mut Session) -> Vec<(WindowId, u64, String)> {
        let mut notices = Vec::new();
        drain(app, |effect| {
            if let Effect::Window(win, WindowEffect::ShowSheet { id, sheet }) = effect
                && let crate::dialog::SheetSpec::Notice(notice) = sheet
            {
                notices.push((win, id, notice.title));
            }
        });
        notices
    }

    /// 没有窗口时出的提示（这里是 Reload 读到坏的配置）先存着，下一个窗口第一次定下网格时
    /// 挂上去。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_notice_without_a_window_waits_for_the_next_one() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, "[font\n").unwrap();
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.set_config_path(config);
        app.main_message(MainMsg::Command(
            None,
            command_id(Action::ReloadConfiguration),
            false,
        ));
        assert_eq!(app.held_notices.len(), 1);
        let mut h = offscreen(app);
        assert_eq!(
            notices_anywhere(&mut h.app),
            [],
            "not shown before the window is"
        );
        h.app.set_titlebar(WIN, TitlebarMetrics::default());
        let shown = notices_anywhere(&mut h.app);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0].0, WIN);
        assert!(h.app.held_notices.is_empty());
    }

    /// 处理主线程队列、收下提示，直到收到一条或者过了 `max`。
    #[cfg(target_os = "macos")]
    fn notices_within(app: &mut Session, max: Duration) -> Vec<(WindowId, u64, String)> {
        let deadline = Instant::now() + max;
        loop {
            app.process_main_queue();
            let shown = notices_anywhere(app);
            if !shown.is_empty() || Instant::now() >= deadline {
                return shown;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 启动时的配置问题只在第一个窗口上提示一次，之后开的窗口不再提示。装不上的字体每个窗口
    /// 都装不上，最容易重复提示，所以配置里写一个不存在的字体（字体提示在线程里算，要等）。
    #[test]
    #[cfg(target_os = "macos")]
    fn startup_problems_are_shown_once() {
        let mut config = Config::default();
        config.font.family = "Kelp No Such Font".into();
        let app = Session::new(
            Arc::new(NoWake),
            Box::new(FakeHost(Rc::default())),
            None,
            config::Loaded {
                config,
                problems: vec!["line 3: unknown key `colour`".into()],
            },
            Paths::infer(),
            "0.0.0",
        );
        let mut h = offscreen(app);
        let started = Instant::now();
        h.app.set_titlebar(WIN, TitlebarMetrics::default());
        let first = notices_within(&mut h.app, Duration::from_secs(5));
        let took = started.elapsed();
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!(first[0].0, WIN);
        // 关掉它：不然重复的提示会排在它后面，不弹出来。
        h.app.main_message(MainMsg::DialogResult {
            id: first[0].1,
            answer: Answer::Confirm,
        });
        h.attach(WIN2, 0, ChromeMode::Drawn);
        let again = notices_within(&mut h.app, (took * 3).max(Duration::from_secs(1)));
        assert_eq!(again, []);
    }

    /// 系统发起的退出正问着（挂在窗口 A 上，在跑的任务在窗口 B），A 被关掉：退出确认不按
    /// 取消回答（那样会拒绝注销、关机），改到 B 上重新问。
    #[test]
    #[cfg(target_os = "macos")]
    fn closing_a_window_moves_the_quit_prompt_elsewhere() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.attach(WIN2, 0, ChromeMode::Drawn);
        let idle = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let busy = open_fake_tab_in(&mut h.app, WIN2, "set -m; sleep 30; true", None);
        wait_until("sleep holds the foreground", || {
            h.app.panes.get(busy.pane).is_some_and(Pane::is_running)
        });
        h.app.focus_changed(WIN, true);
        drain(&mut h.app, |_| {});
        h.app.main_message(MainMsg::TerminateRequested);
        assert_eq!(confirms_in(&mut h.app, WIN).len(), 1);

        h.app.close_tab(idle.tab);
        let mut asked = Vec::new();
        let mut seen = Vec::new();
        drain(&mut h.app, |effect| {
            if let Effect::Window(win, WindowEffect::ShowSheet { id, sheet }) = &effect
                && let crate::dialog::SheetSpec::Dialog(dialog) = sheet
            {
                asked.push((*win, *id, dialog.title.clone()));
            }
            seen.push(format!("{effect:?}"));
        });
        assert!(
            !seen.iter().any(|e| e.contains("ReplyTerminate")),
            "{seen:?}"
        );
        assert!(
            seen.contains(&format!("Window({WIN:?}, Close)")),
            "{seen:?}"
        );
        assert_eq!(asked.len(), 1, "{seen:?}");
        assert_eq!((asked[0].0, asked[0].2.as_str()), (WIN2, "Quit Kelp?"));
        h.app.main_message(MainMsg::DialogResult {
            id: asked[0].1,
            answer: Answer::Confirm,
        });
        assert_eq!(effects(&mut h.app), ["App(ReplyTerminate(true))"]);
    }

    /// 系统发起的退出正问着，最后一个窗口被关掉：这次关窗本来就是退出，答复退出。
    #[test]
    #[cfg(target_os = "macos")]
    fn closing_the_last_window_under_a_quit_prompt_lets_the_system_quit() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
        wait_until("sleep holds the foreground", || {
            h.app.panes.get(busy.pane).is_some_and(Pane::is_running)
        });
        drain(&mut h.app, |_| {});
        h.app.main_message(MainMsg::TerminateRequested);
        assert_eq!(confirms(&mut h.app).len(), 1);
        h.app.close_window(WIN);
        let seen: Vec<_> = effects(&mut h.app)
            .into_iter()
            .filter(|e| e.starts_with("App("))
            .collect();
        assert_eq!(seen, ["App(ReplyTerminate(true))"]);
    }

    // ---- 4a-6：把 pane 拆成 tab ----

    /// WIN 里两个 tab：A 有 a、b 两个 pane（焦点在 b），后面是 C（一个 pane）。A 是活动 tab。
    #[cfg(target_os = "macos")]
    fn split_tab_then_another(h: &mut Offscreen) -> (FakeTab, FakeTab, FakeTab) {
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = split_fake(&mut h.app, a.tab, "exec sleep 30");
        let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
        h.app.switch_tab(WIN, |tabs| {
            tabs.select_index(0);
        });
        (a, b, c)
    }

    #[cfg(target_os = "macos")]
    fn move_pane_enabled(app: &Session, win: WindowId) -> bool {
        let id = command_id(Action::MovePaneToNewTab);
        commands::menu_item_enabled(id, &app.command_state(Some(win)), false)
    }

    /// Move Pane to New Tab：焦点 pane 拆出来，插在当前 tab 后面，成为活动 tab；PTY 不重启。
    /// 原来的 tab 焦点交给剩下的 pane。只剩一个 pane 的 tab 上菜单项变灰，执行了也不动。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_focused_pane_moves_into_a_tab_after_the_current_one() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let (a, b, c) = split_tab_then_another(&mut h);
        let pid = h.app.panes.get(b.pane).unwrap().child_pid();
        assert!(move_pane_enabled(&h.app, WIN));
        h.app.perform(WIN, Action::MovePaneToNewTab);
        let tabs = h.tabs(WIN);
        assert_eq!(tabs.len(), 3);
        assert_eq!((tabs[0], tabs[2]), (a.tab, c.tab));
        let new = tabs[1];
        assert_eq!(h.app.active_tab(WIN), Some(new));
        assert_eq!(h.app.panes.tab_of(b.pane), Some(new));
        assert_eq!(h.app.panes.focused_id(new), Some(b.pane));
        assert_eq!(h.app.panes.tree(a.tab).unwrap().panes(), [a.pane]);
        assert_eq!(h.app.panes.focused_id(a.tab), Some(a.pane));
        assert_eq!(h.app.panes.get(b.pane).unwrap().child_pid(), pid);

        assert!(!move_pane_enabled(&h.app, WIN));
        h.app.perform(WIN, Action::MovePaneToNewTab);
        assert_eq!(h.tabs(WIN), tabs);
    }

    /// index 是插到哪一格：插在第 index 个 tab 前面，超出时放到最后。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_split_pane_lands_in_the_given_slot() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let (a, b, c) = split_tab_then_another(&mut h);
        h.app.move_pane_to_tab(WIN, b.pane, 0);
        let first = h.app.panes.tab_of(b.pane).unwrap();
        assert_eq!(h.tabs(WIN), [first, a.tab, c.tab]);
        assert_eq!(h.app.active_tab(WIN), Some(first));

        let d = split_fake(&mut h.app, a.tab, "exec sleep 30");
        h.app.move_pane_to_tab(WIN, d.pane, 99);
        let last = h.app.panes.tab_of(d.pane).unwrap();
        assert_eq!(h.tabs(WIN), [first, a.tab, c.tab, last]);
        assert_eq!(h.app.active_tab(WIN), Some(last));
    }

    /// 唯一的 pane 挪的是整个 tab，index 也按挪之前的列表算：落在它自己前面或后面那一格就是
    /// 不动（kelp.h 的 kelp_pane_move_to_tab，Swift 照落点直接传）。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_lone_pane_moves_its_whole_tab() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
        for index in [0, 1] {
            h.app.move_pane_to_tab(WIN, a.pane, index);
            assert_eq!(h.tabs(WIN), [a.tab, b.tab, c.tab], "slot {index}");
        }
        h.app.move_pane_to_tab(WIN, a.pane, 2);
        assert_eq!(h.tabs(WIN), [b.tab, a.tab, c.tab]);
        h.app.move_pane_to_tab(WIN, a.pane, 99);
        assert_eq!(h.tabs(WIN), [b.tab, c.tab, a.tab]);
        assert_eq!(
            h.app.panes.tab_of(a.pane),
            Some(a.tab),
            "the tab itself moved"
        );
    }

    /// 同一个窗口里拆出焦点 pane：原来的 tab 马上退到后面，接过焦点的 pane 不报获得焦点再
    /// 报失去焦点；拆出来的 pane 报获得焦点。拆的不是焦点 pane 时，原来的焦点 pane 照切 tab
    /// 报失去焦点。
    #[test]
    #[cfg(target_os = "macos")]
    fn moving_a_pane_out_reports_focus_once() {
        use crate::fake_core::Call;
        let focus = |t: &FakeTab| -> Vec<bool> {
            let calls = std::mem::take(&mut *t.calls.lock().unwrap());
            calls
                .into_iter()
                .filter_map(|c| match c {
                    Call::Focus(f) => Some(f),
                    _ => None,
                })
                .collect()
        };
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let (a, b, _) = split_tab_then_another(&mut h);
        h.app.focus_changed(WIN, true);
        drain(&mut h.app, |_| {});
        let _ = (focus(&a), focus(&b));
        h.app.move_pane_to_tab(WIN, b.pane, 1);
        assert_eq!(focus(&a), Vec::<bool>::new());
        assert_eq!(focus(&b), [true]);

        // 回到 A 再分一个 pane d（焦点在 d），拆 a：a 不是焦点 pane，d 照切 tab 报失去焦点。
        h.app.switch_tab(WIN, |tabs| {
            tabs.select_index(0);
        });
        let d = split_fake(&mut h.app, a.tab, "exec sleep 30");
        let _ = (focus(&a), focus(&d));
        h.app.move_pane_to_tab(WIN, a.pane, 1);
        assert_eq!(focus(&d), [false]);
        assert_eq!(focus(&a), [true]);
    }

    /// pane 可以在别的窗口里：拆出来放进目标窗口，原来的窗口留下剩下的 pane。原来的窗口被
    /// 挪空时关掉它（CLOSE_WINDOW），目标窗口还在，不会是退出。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_pane_moves_to_another_window() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.attach(WIN2, 0, ChromeMode::Native);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = split_fake(&mut h.app, a.tab, "exec sleep 30");
        drain(&mut h.app, |_| {});
        h.app.move_pane_to_tab(WIN2, b.pane, 0);
        let moved = h.app.panes.tab_of(b.pane).unwrap();
        assert_eq!(h.tabs(WIN2), [moved]);
        assert_eq!(h.app.active_tab(WIN2), Some(moved));
        assert_eq!(h.tabs(WIN), [a.tab]);
        assert_eq!(h.app.panes.tree(a.tab).unwrap().panes(), [a.pane]);
        let seen = effects(&mut h.app);
        assert!(
            !seen
                .iter()
                .any(|e| e.contains("Close") || e.contains("Quit")),
            "{seen:?}"
        );

        h.app.move_pane_to_tab(WIN2, a.pane, 99);
        assert_eq!(h.tabs(WIN2), [moved, a.tab]);
        let seen = effects(&mut h.app);
        assert!(
            seen.contains(&format!("Window({WIN:?}, Close)")),
            "{seen:?}"
        );
        assert!(!seen.iter().any(|e| e.contains("Quit")), "{seen:?}");
    }

    /// 每个窗口有自己的 GPU device：tab、pane 挪到别的窗口以后，它们的 view 要在新窗口里重建，
    /// 不然画新窗口时 wgpu 报 "Cannot get BufferId…" panic（复查员 ac7 发现）。两个窗口一样大，
    /// 行列数不变，不会因为 resize 碰巧重建。
    #[test]
    #[cfg(target_os = "macos")]
    fn panes_moved_to_another_window_draw_there() {
        let clip = clipboard();
        let app = session(&clip, Arc::new(NoWake));
        // 和 attach 接的 WIN2 一样大
        let mut h = offscreen_with(app, (800, 500), 2.0, ChromeMode::Native);
        h.app.set_can_open_windows(true);
        h.app.started = true;
        h.attach(WIN2, 0, ChromeMode::Native);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let c = split_fake(&mut h.app, b.tab, "exec sleep 30");
        let draw_both = |h: &mut Offscreen| {
            drain(&mut h.app, |_| {});
            h.app.frame(WIN);
            h.app.frame(WIN2);
        };
        draw_both(&mut h);

        // 整个 tab（两个 pane）挪过去
        h.app.tab_move_to_window(WIN2, b.tab, 0);
        assert_eq!(h.app.windows.of_tab(b.tab), Some(WIN2));
        draw_both(&mut h);

        // 一个 pane 挪回来，成为新 tab
        h.app.pane_move_to_tab(WIN, c.pane, 99);
        let back = h.app.panes.tab_of(c.pane).unwrap();
        assert_eq!(h.app.windows.of_tab(back), Some(WIN));
        assert_eq!(h.app.windows.of_tab(a.tab), Some(WIN));
        draw_both(&mut h);
    }

    /// 终端区的右键菜单：tab 有两个以上 pane 时 Move Pane to New Tab 可用，选了拆焦点 pane。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_grid_menu_moves_the_pane() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let (a, b, c) = split_tab_then_another(&mut h);
        drain(&mut h.app, |_| {});
        assert!(h.app.grid_context_menu(WIN, (200.0, 200.0), false));
        let mut facts = None;
        drain(&mut h.app, |effect| {
            if let Effect::Window(_, WindowEffect::PopupMenu { facts: f, .. }) = effect {
                facts = Some(f);
            }
        });
        assert!(facts.unwrap().splits);
        h.app
            .context_command(context_menu::id(Item::MovePaneToNewTab));
        let new = h.app.panes.tab_of(b.pane).unwrap();
        assert_eq!(h.tabs(WIN), [a.tab, new, c.tab]);

        assert!(h.app.grid_context_menu(WIN, (200.0, 200.0), false));
        let mut facts = None;
        drain(&mut h.app, |effect| {
            if let Effect::Window(_, WindowEffect::PopupMenu { facts: f, .. }) = effect {
                facts = Some(f);
            }
        });
        assert!(!facts.unwrap().splits);
    }

    // ---- 4a-6：pane 的抓手 ----

    /// 原生 tab 栏的窗口，一个 tab 上下分成 a（上）、b（下），焦点在 b。返回两个 pane 的矩形
    /// （逻辑 pt）。
    #[cfg(target_os = "macos")]
    fn stacked_panes(mode: ChromeMode) -> (Offscreen, FakeTab, FakeTab, Rect, Rect) {
        let clip = clipboard();
        let mut h = offscreen_with(session(&clip, Arc::new(NoWake)), (800, 500), 2.0, mode);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = split_fake_to(&mut h.app, a.tab, "exec sleep 30", SplitDir::Down);
        let layout = h.app.active_layout(WIN);
        let (ra, rb) = (
            layout.rect_of(a.pane).unwrap(),
            layout.rect_of(b.pane).unwrap(),
        );
        drain(&mut h.app, |_| {});
        (h, a, b, ra, rb)
    }

    /// 逻辑 pt 换成这个窗口（scale 2）的物理像素。
    fn px(x: f32, y: f32) -> (f64, f64) {
        (f64::from(x) * 2.0, f64::from(y) * 2.0)
    }

    #[cfg(target_os = "macos")]
    fn shapes(app: &mut Session) -> Vec<CursorShape> {
        let mut out = Vec::new();
        drain(app, |effect| {
            if let Effect::Window(_, WindowEffect::SetCursor(shape)) = effect {
                out.push(shape);
            }
        });
        out
    }

    /// 指针靠近 pane 顶边时显示抓手，到命中区里换成张开的手；离开 view 时收起。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_handle_shows_near_the_top_edge() {
        let (mut h, a, b, _, rb) = stacked_panes(ChromeMode::Native);
        let mid = rb.x + rb.w / 2.0;
        h.app.pointer_moved(WIN, px(mid, rb.y + 20.0));
        assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, false)));
        assert_eq!(shapes(&mut h.app), Vec::<CursorShape>::new());
        h.app.pointer_moved(WIN, px(mid, rb.y + 2.0));
        assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, true)));
        assert_eq!(shapes(&mut h.app), [CursorShape::OpenHand]);
        h.app.pointer_moved(WIN, px(mid, rb.y + 40.0));
        assert_eq!(ws_mut(&mut h.app).handle, None);
        h.app.pointer_moved(WIN, px(mid, 5.0));
        assert_eq!(ws_mut(&mut h.app).handle, Some((a.pane, true)));
        h.app.pointer_left(WIN);
        assert_eq!(ws_mut(&mut h.app).handle, None);
    }

    /// 只有一个 pane、放大时（只看得到一个）、Drawn 时都没有抓手。
    #[test]
    #[cfg(target_os = "macos")]
    fn no_handle_without_a_second_visible_pane() {
        // 放大后那个 pane 铺满 view：指针在它的顶边上（没放大时那里是上面 pane 的抓手）。
        let (mut h, a, b, ra, _) = stacked_panes(ChromeMode::Native);
        let at = px(ra.x + ra.w / 2.0, ra.y + 2.0);
        h.app.pointer_moved(WIN, at);
        assert_eq!(ws_mut(&mut h.app).handle, Some((a.pane, true)));
        h.app.perform(WIN, Action::ZoomPane);
        let zoomed = h.app.active_layout(WIN).rect_of(b.pane).unwrap();
        assert_eq!((zoomed.x, zoomed.y, zoomed.w), (ra.x, ra.y, ra.w));
        h.app.pointer_moved(WIN, at);
        assert_eq!(ws_mut(&mut h.app).handle, None);

        let (mut h, _, _, _, rb) = stacked_panes(ChromeMode::Drawn);
        h.app.pointer_moved(WIN, px(rb.x + rb.w / 2.0, rb.y + 2.0));
        assert_eq!(ws_mut(&mut h.app).handle, None);
    }

    /// 在抓手上按下：发 BEGIN_PANE_DRAG（pane、整个 pane 的矩形、标题），不开始选区、不切焦点、
    /// 不拖分隔线。命中区往上伸进分隔线的那一段也归抓手；40 pt 以外照常拖分隔线。
    #[test]
    #[cfg(target_os = "macos")]
    fn pressing_the_handle_starts_a_pane_drag() {
        let (mut h, a, b, ra, rb) = stacked_panes(ChromeMode::Native);
        let mid = rb.x + rb.w / 2.0;
        // 焦点在 b；按 a 的抓手，焦点不动。
        h.app.pointer_moved(WIN, px(mid, ra.y + 1.0));
        drain(&mut h.app, |_| {});
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, Some(1));
        let mut drags = Vec::new();
        drain(&mut h.app, |effect| {
            if let Effect::Window(WIN, WindowEffect::BeginPaneDrag { pane, rect, title }) = effect {
                drags.push((pane, rect, title));
            }
        });
        assert_eq!(drags.len(), 1);
        assert_eq!((drags[0].0, drags[0].1), (a.pane, ra));
        assert_eq!(
            drags[0].2,
            crate::tabbar::display_title(&h.app.panes.get(a.pane).unwrap().title)
        );
        assert_eq!(h.app.panes.focused_id(a.tab), Some(b.pane));
        assert!(ws_mut(&mut h.app).mouse.idle(), "no selection started");

        // b 的顶边往上 2 pt 在分隔线上，中间 40 pt 归抓手。
        h.app.pointer_moved(WIN, px(mid, rb.y - 2.0));
        assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, true)));
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, Some(1));
        assert!(ws_mut(&mut h.app).split_drag.is_none());
        let seen = effects(&mut h.app);
        assert!(seen.iter().any(|e| e.contains("BeginPaneDrag")), "{seen:?}");

        // 40 pt 以外：抓手还显示着，但按下去拖的是分隔线。
        h.app.pointer_moved(WIN, px(rb.x + 10.0, rb.y - 2.0));
        assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, false)));
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, Some(1));
        assert!(ws_mut(&mut h.app).split_drag.is_some());
    }

    /// kelp_pane_move_to_tab 只在原生 tab 栏的窗口上算数（拖放只在那里有），Drawn 时什么也不
    /// 做；菜单命令两种都能用。
    #[test]
    #[cfg(target_os = "macos")]
    fn dropping_a_pane_needs_native_tabs() {
        let (mut h, a, b, _, _) = stacked_panes(ChromeMode::Drawn);
        h.app.pane_move_to_tab(WIN, b.pane, 0);
        assert_eq!(h.tabs(WIN), [a.tab]);
        h.app.perform(WIN, Action::MovePaneToNewTab);
        assert_eq!(h.tabs(WIN).len(), 2);

        let (mut h, a, b, _, _) = stacked_panes(ChromeMode::Native);
        h.app.pane_move_to_tab(WIN, b.pane, 0);
        let moved = h.app.panes.tab_of(b.pane).unwrap();
        assert_eq!(h.tabs(WIN), [moved, a.tab]);
    }

    /// Ctrl+点击抓手是右键，不开始拖；按抓手会打断网格上的连击计数（下一下不算双击）。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_handle_takes_plain_left_presses_only() {
        let (mut h, _, b, _, rb) = stacked_panes(ChromeMode::Native);
        let mid = rb.x + rb.w / 2.0;
        h.app.pointer_moved(WIN, px(mid, rb.y + 40.0));
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
        assert!(format!("{:?}", ws_mut(&mut h.app).clicks).contains("Some"));
        h.app.pointer_moved(WIN, px(mid, rb.y + 2.0));
        assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, true)));
        drain(&mut h.app, |_| {});
        h.app.set_modifiers(kelp_core::Modifiers::CTRL);
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
        let seen = effects(&mut h.app);
        assert!(
            !seen.iter().any(|e| e.contains("BeginPaneDrag")),
            "{seen:?}"
        );
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
        h.app.set_modifiers(kelp_core::Modifiers::empty());
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
        let seen = effects(&mut h.app);
        assert!(seen.iter().any(|e| e.contains("BeginPaneDrag")), "{seen:?}");
        assert!(format!("{:?}", ws_mut(&mut h.app).clicks).contains("None"));
    }

    /// 拆出来的 pane 不带走 tab 起的名字，留下的 pane 还叫原来的名字；整个 tab 挪过去时名字
    /// 留着。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_pane_moved_out_drops_the_tab_name() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let (a, b, c) = split_tab_then_another(&mut h);
        h.app.rename_tab(a.tab, Some("work"));
        h.app.rename_tab(c.tab, Some("logs"));
        h.app.perform(WIN, Action::MovePaneToNewTab);
        let title = |h: &Offscreen, pane| {
            h.app
                .panes
                .get(pane)
                .unwrap()
                .custom_title()
                .map(str::to_owned)
        };
        assert_eq!(title(&h, b.pane), None);
        assert_eq!(title(&h, a.pane).as_deref(), Some("work"));

        h.app.move_pane_to_tab(WIN, c.pane, 0);
        assert_eq!(h.app.panes.tab_of(c.pane), Some(c.tab));
        assert_eq!(title(&h, c.pane).as_deref(), Some("logs"));
    }

    /// 指针停在 b 的抓手上不动，放大 b：抓手不再画也按不到（afb 实测的情况），指针形状也换回来。
    #[test]
    #[cfg(target_os = "macos")]
    fn zooming_under_a_still_pointer_drops_the_handle() {
        let (mut h, _, b, _, rb) = stacked_panes(ChromeMode::Native);
        h.app.pointer_moved(WIN, px(rb.x + rb.w / 2.0, rb.y + 2.0));
        assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, true)));
        drain(&mut h.app, |_| {});
        h.app.perform(WIN, Action::ZoomPane);
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, Some(1));
        let seen = effects(&mut h.app);
        assert!(
            !seen.iter().any(|e| e.contains("BeginPaneDrag")),
            "{seen:?}"
        );
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, Some(1));
        drain(&mut h.app, |_| {});
        h.app.render(WIN);
        assert_eq!(ws_mut(&mut h.app).handle, None);
        assert_eq!(shapes(&mut h.app), [CursorShape::Default]);
    }

    /// 窗口发了 CLOSE_WINDOW、前端还没释放时不再接窗口的命令：快捷键、菜单、tab 栏的 +、拖进来
    /// 的 pane 都丢掉，菜单按没有窗口算。和窗口无关的命令照常执行。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_closing_window_takes_only_app_commands() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.attach(WIN2, 0, ChromeMode::Native);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = split_fake(&mut h.app, a.tab, "exec sleep 30");
        let new_tab = command_id(Action::NewTab);
        let enabled = |app: &Session, win| {
            commands::menu_item_enabled(new_tab, &app.command_state(Some(win)), false)
        };
        assert!(enabled(&h.app, WIN2));
        h.app.close_window(WIN2);
        assert!(!enabled(&h.app, WIN2));
        h.app.perform(WIN2, Action::NewTab);
        h.app
            .main_message(MainMsg::Command(Some(WIN2), new_tab, false));
        h.app.tab_new(WIN2);
        h.app.pane_move_to_tab(WIN2, b.pane, 0);
        assert!(h.tabs(WIN2).is_empty());
        assert_eq!(h.app.panes.tab_of(b.pane), Some(a.tab));
        h.app.set_can_open_windows(true);
        drain(&mut h.app, |_| {});
        h.app.perform(WIN2, Action::NewWindow);
        assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
        let size = h.app.font_size;
        h.app.perform(WIN2, Action::IncreaseFontSize);
        assert!(h.app.font_size > size);
        // 窗口的命令不用 tab 也能起作用的：侧栏开关（tab 在侧边时；状态文件写到临时目录）。
        let dir = tempfile::tempdir().unwrap();
        h.app.state_path = Some(dir.path().join("state.toml"));
        h.app.config.window.tab_position = TabPlacement::Left;
        let collapsed = |app: &Session, win| app.windows.get(win).unwrap().sidebar.collapsed;
        let (win, win2) = (collapsed(&h.app, WIN), collapsed(&h.app, WIN2));
        h.app.perform(WIN2, Action::ToggleSidebar);
        assert_eq!(collapsed(&h.app, WIN2), win2);
        h.app.perform(WIN, Action::ToggleSidebar);
        assert_eq!(collapsed(&h.app, WIN), !win);
    }

    /// 拆出正在组字的 pane：组字取消，不带到新 tab 里。
    #[test]
    #[cfg(target_os = "macos")]
    fn moving_a_pane_out_cancels_its_composition() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        let (_, b, _) = split_tab_then_another(&mut h);
        h.app.preedit(
            WIN,
            Some(Preedit {
                text: "你".into(),
                cursor: Some((3, 3)),
                clusters: Vec::new(),
            }),
        );
        let composing = |app: &Session| {
            let pane = app.panes.get(b.pane).unwrap();
            (pane.composing, pane.view.preedit().is_some())
        };
        assert_eq!(composing(&h.app), (true, true));
        h.app.perform(WIN, Action::MovePaneToNewTab);
        assert_eq!(composing(&h.app), (false, false));
    }

    /// pane 上挂着粘贴确认时把它拆到别的窗口：确认撤掉，迟到的回答不往里粘。同一个窗口里
    /// 切 tab 本来就撤掉粘贴确认；挪到别的窗口时原来的 tab 还在前面，只有这一处管。
    #[test]
    #[cfg(target_os = "macos")]
    fn moving_a_pane_out_drops_a_paste_waiting_on_it() {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.attach(WIN2, 0, ChromeMode::Native);
        let (_, b, _) = split_tab_then_another(&mut h);
        drain(&mut h.app, |_| {});
        h.app.paste_text(WIN, "ls\nrm x\n".to_owned());
        let asked = confirms(&mut h.app);
        assert_eq!(asked.len(), 1, "{asked:?}");
        h.app.move_pane_to_tab(WIN2, b.pane, 0);
        let mut dismissed = false;
        drain(&mut h.app, |effect| {
            dismissed |= matches!(effect, Effect::Window(WIN, WindowEffect::DismissSheet(id)) if id == asked[0].0);
        });
        assert!(dismissed);
        h.app.main_message(MainMsg::DialogResult {
            id: asked[0].0,
            answer: Answer::Confirm,
        });
        assert_eq!(b.pasted(), Vec::<String>::new());
    }

    /// 拖着分隔线时把它旁边的 pane 拆出去：拖动结束。拆的是焦点 pane、或者在同一个窗口里时，
    /// 结束手势、切 tab 也会结束它；这里拆的是另一个 pane，挪到别的窗口，只有这一处管。
    #[test]
    #[cfg(target_os = "macos")]
    fn moving_a_pane_out_ends_a_divider_drag() {
        use kelp_core::MouseButton::Left;
        let (mut h, left, right) = split_window();
        h.attach(WIN2, 0, ChromeMode::Native);
        assert_eq!(h.app.panes.focused_id(left.tab), Some(right.pane));
        let divider = h.app.active_layout(WIN).dividers[0].rect;
        let at = (
            f64::from(divider.x + divider.w / 2.0),
            f64::from(divider.y + divider.h / 2.0),
        );
        h.app.pointer_moved(WIN, at);
        h.app.mouse_button(WIN, Some(Left), true, None);
        h.app.pointer_moved(WIN, (at.0 + 30.0, at.1));
        assert!(ws(&h.app).split_drag.is_some());
        h.app.move_pane_to_tab(WIN2, left.pane, 0);
        assert!(ws(&h.app).split_drag.is_none());
    }

    /// pane 挪到别的窗口：原来的窗口按剩下的 pane 重排（下一帧 resize）。焦点：拆出来的 pane
    /// 在没有焦点的目标窗口里报失去焦点，留下的 pane 接过焦点；前端随后把目标窗口设成 key，
    /// 两边各报一次。
    #[test]
    #[cfg(target_os = "macos")]
    fn a_pane_moved_to_another_window_relays_both_and_hands_focus_over() {
        use crate::fake_core::Call;
        let focus = |t: &FakeTab| -> Vec<bool> {
            let calls = std::mem::take(&mut *t.calls.lock().unwrap());
            calls
                .into_iter()
                .filter_map(|c| match c {
                    Call::Focus(f) => Some(f),
                    _ => None,
                })
                .collect()
        };
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        h.attach(WIN2, 0, ChromeMode::Native);
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let b = split_fake(&mut h.app, a.tab, "exec sleep 30");
        // WIN 是 key 窗口；WIN2 建出来时当作有焦点，这里让它交出去。
        h.app.focus_changed(WIN2, false);
        h.app.focus_changed(WIN, true);
        h.app.render(WIN);
        drain(&mut h.app, |_| {});
        let half = h.app.panes.get(a.pane).unwrap().size().cols;
        let _ = (focus(&a), focus(&b));

        h.app.move_pane_to_tab(WIN2, b.pane, 0);
        h.app.render(WIN);
        assert!(h.app.panes.get(a.pane).unwrap().size().cols > half);
        assert_eq!(focus(&a), [true]);
        assert_eq!(focus(&b), [false]);

        h.app.focus_changed(WIN, false);
        h.app.focus_changed(WIN2, true);
        assert_eq!(focus(&a), [false]);
        assert_eq!(focus(&b), [true]);
    }
}
