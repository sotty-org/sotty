//! 应用逻辑：tab 和 pane、命令、配置、渲染调度（`docs/design/macos-shell.md` §3）。和窗口系统
//! 无关：前端（Swift 外壳经 sotty-ffi）把输入和窗口的情况推进来，Session 把要窗口做的事排成效果
//! （[`crate::host::Effect`]），由前端在调用返回后派发。
//!
//! 每个 tab 一个 [`Pane`]：PTY 线程解析输出，经 [`MainQueue`] 把唤醒和内核事件送回来。

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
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
use log::{debug, error, info, warn};
use sotty_core::{ClipboardKind, ClipboardPolicy, GridSize, KeyState, TermEvent, ViewportScroll};
use sotty_term::io::PtyListener;

use sotty_core::{Appearance, ViewPoint};
use sotty_render::theme::{Theme, UiColors};
use sotty_render::ui::{Rect, UiList};
use sotty_render::{FontConfig, FrameOutcome, GpuContext, Layer, Preedit, Renderer, SkipReason};

#[cfg(unix)]
use crate::bin_dir;
use crate::chrome::{
    self, Chrome, ChromeInput, CornerItems, SidebarDrag, SidebarState, TabPlacement,
};
use crate::commands::{self, Action, CommandState, Dispatch, Platform};
use crate::config::{self, Config, SplitFill, ThemeSpec, WindowConfig};
use crate::context_menu::{self, Facts, Item};
use crate::frame::{Wake, window_wake};
use crate::groups::{GroupBy, GroupKey, Overrides};
use crate::host::NativeTab;
use crate::ipc::{self, IpcSink, Tokens};
use crate::pane::{HoveredLink, Pane, SpawnOptions, WakeupGate};
use crate::pane_handle::Part;
use crate::pane_tree::{
    Axis, Direction, Divider, DividerId, Layout, LayoutParams, PaneId, PaneTree, SplitDir,
};
use crate::panes::Panes;
use crate::paste::{self, PasteSource};
use crate::paths::Paths;
use crate::probe;
use crate::project_root;
use crate::reload;
use crate::setup::{CoreFactory, render_config, term_config};
use crate::shell_integration;
use crate::sidebar_anim::SidebarAnim;
use crate::split_chrome;
use crate::state_file;
use crate::status;
use crate::tabbar::{
    self, CornerItem, GroupHeader, Hit, ShareLook, TabBarModel, TabItem, TabStatus,
};
use crate::tabdrag::{Release, TabDrag};
use crate::tabs::{TabId, TabIds, TabList};
use crate::themes;
use crate::update::UpdateInfo;
use crate::view_text::ViewText;

#[derive(Debug)]
pub enum MainMsg {
    RemoteDirect(crate::remote_direct::Message),
    RemoteShare(crate::remote_direct::ShareRequest),
    /// 网络环境变了（`sotty_app_set_network`），还没去抖。
    RemoteNetwork(crate::remote_net::NetworkEnv),
    /// 后台读完了配对身份：读的编号和结果。
    RemoteIdentity(u64, crate::remote_share::IdentityResult),
    /// 后台写完了配对身份：写的序号，写没写成。
    RemoteSaved(u64, bool),
    /// 拖动缩略图的后台任务画完了（[`crate::thumbnail::Thumbnailer::start`]），画不出来时为 None。
    Thumbnail {
        job: u64,
        thumb: Option<crate::thumbnail::Thumbnail>,
    },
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
    AgentEvent(sotty_ipc::AgentEvent),
    /// 校验过 token 的状态上报。
    AgentReport(sotty_ipc::AgentReport),
    /// 进程探测线程的结果。
    AgentProbe(probe::ProbeResult),
    /// `session.list`：主线程把会话列表发回给 IPC 线程。`bool` 是要不要给标题和工作目录
    /// （[`IpcSink::session_list`] 的 `reveal`）。
    SessionList(mpsc::Sender<Vec<sotty_ipc::SessionInfo>>, bool),
    /// `pane`：一个 pane 里的程序操作别的 pane（`sotty send` 等），调用方的 token 已经校验过。
    Pane(pane_ops::PaneRequest),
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
    /// 系统要退出（Dock 的 Quit、关机、注销），等 app 答复（sotty-shell.md §7）。
    TerminateRequested,
    /// 缺字体的说明在后台算好了（[`Session::report_problems`]）。代号不是最新的就丢掉。
    ConfigProblems(u64, ProblemReport),
    /// 设置窗口（SwiftUI）发回的事件，JSON。
    SettingsEvent(String),
    /// 项目根找到了（[`Session::find_roots`]）。
    ProjectRoot {
        cwd: Arc<std::path::Path>,
        root: Arc<std::path::Path>,
    },
    /// ⌘V 的图片在后台读完、存好了（[`Session::read_image_later`]）。
    #[cfg(unix)]
    ImageRead(ImageRead),
    /// 查找的后台任务交回来的一条（[`crate::find::Worker`]），`job` 是任务编号。
    Find {
        win: WindowId,
        job: u64,
        reply: crate::find::Reply,
    },
    /// 外壳报的磁盘上装的 Sotty（`sotty_app_set_installed_version`）：None 是和自己同一个构建。
    UpdateAvailable(Option<crate::update::UpdateInfo>),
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
                    "Sotty couldn't read the image from the clipboard.",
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
            .name("sotty-paste-image".into())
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

fn confirm_spec(title: &str, body: String, confirm_label: &str) -> DialogSpec {
    DialogSpec {
        title: title.to_owned(),
        body,
        confirm_label: confirm_label.to_owned(),
        cancel_label: "Cancel".to_owned(),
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
    fn agent_event(&self, event: sotty_ipc::AgentEvent) {
        self.send(MainMsg::AgentEvent(event));
    }

    fn agent_report(&self, report: sotty_ipc::AgentReport) {
        self.send(MainMsg::AgentReport(report));
    }

    fn remote_share(&self, command: sotty_ipc::RemoteShare) -> Option<serde_json::Value> {
        let (reply, rx) = mpsc::channel();
        if !self.send(MainMsg::RemoteShare(crate::remote_direct::ShareRequest {
            action: command,
            reply,
        })) {
            return None;
        }
        rx.recv_timeout(Duration::from_secs(2)).ok()
    }

    fn session_list(&self, reveal: bool) -> Option<Vec<sotty_ipc::SessionInfo>> {
        let (tx, rx) = mpsc::channel();
        if !self.send(MainMsg::SessionList(tx, reveal)) {
            return None;
        }
        rx.recv_timeout(Duration::from_secs(1)).ok()
    }

    fn pane(
        &self,
        caller: String,
        command: sotty_ipc::PaneCommand,
    ) -> Result<serde_json::Value, String> {
        let (reply, rx) = mpsc::channel();
        if !self.send(MainMsg::Pane(pane_ops::PaneRequest {
            caller,
            command,
            reply,
        })) {
            return Err("Sotty is shutting down.".into());
        }
        // 连接最多活 2 秒（`sotty_ipc::CONNECTION_DEADLINE`），留出写回复的时间。
        rx.recv_timeout(Duration::from_millis(1800))
            .unwrap_or_else(|err| {
                Err(match err {
                    mpsc::RecvTimeoutError::Timeout => {
                        "Sotty did not answer in time; the command may still take effect."
                    }
                    mpsc::RecvTimeoutError::Disconnected => "Sotty could not carry out the command.",
                }
                .into())
            })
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
    /// 渲染器用的 GPU 设备，拖动缩略图的离屏渲染器共用它（[`crate::thumbnail`]）。
    gpu_ctx: Arc<GpuContext>,
    /// 渲染器按窗口尺寸和字体度量算出的网格，所有 pane 共用。
    grid: GridState,
    /// 上次发给前端的 tab 列表（[`Session::sync_native_chrome`]）。
    sent_tabs: Option<NativeTabsKey>,
    /// 窗口里各区域的位置（tab 栏、网格、拖动区），窗口尺寸、全屏、scale 变化时重算。
    chrome: Chrome,
    /// 算出 `chrome` 的输入，和上次 `Resized`（或 scale 变化）的时间：全屏时据此忽略菜单栏
    /// 滑出造成的标题栏变化（`chrome::settled_input`）。
    chrome_input: ChromeInput,
    resized_at: Instant,
    /// 用户正在拖窗口边缘改尺寸（[`Session::set_live_resize`]）：这期间网格两个方向都停住。
    live_resize: bool,
    /// 拖动期间下一次回来看拖动结束了没有（winit 没有结束的事件，见 `set_live_resize`）。
    live_resize_check: Option<Instant>,
    /// 渲染器现在按方向（x、y）停住网格没有（[`Session::sync_grid_hold`]）。
    grid_hold: [bool; 2],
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
    /// 上次露出活动 tab 时的活动 tab、tab 数和布局（[`revealed`]）。
    tab_revealed: Option<(usize, usize, Chrome)>,
    /// 分组时上一帧排好的组（[`Session::sidebar_groups`]），按 TabId 存；tab 在侧栏和上方时一样，
    /// 不分组时为 None。画帧前刷新，点击、悬停、滚动都按它排，和画出来的一致（[`sidebar_rows`]）。
    groups: Option<(GroupBy, Vec<crate::groups::Group>)>,
    /// tab 在上方分组时各组标签的宽度（[`tabbar::label_width`]），和 `groups` 一起在画帧前刷新；
    /// 侧栏和不分组时是空的。
    group_labels: Vec<f32>,
    /// 冻结着的组成员（[`Session::sidebar_groups`]，`docs/design/sidebar-groups.md` §15）：按状态
    /// 分组、tab 在上方、指针停在 tab 条上或正在拖 tab 时，每个 tab 留在冻结时所在的组。不冻结时
    /// 为 None。
    held_groups: Option<HashMap<TabId, crate::groups::GroupKey>>,
    /// 量过的组标签宽度（[`tabbar::LabelWidths`]），tab 栏要重建（`tab_bar` 为 None：换了主题、
    /// 字体、窗口布局或 scale）时作废。
    label_widths: tabbar::LabelWidths,
    /// 收起的组，按窗口存，只放内存（`docs/design/sidebar-groups.md` §7）。
    collapsed: HashSet<(GroupBy, crate::groups::GroupKey)>,
    /// 无障碍给组的编号（[`Session::a11y_chrome`]），和 `groups` 一起刷新：只留现在有的组，组消失
    /// 以后再出现拿新号。
    a11y_group_ids: HashMap<(GroupBy, crate::groups::GroupKey), u64>,
    /// 就地改名（[`Session::begin_rename`]）：开始了、还没收到结果的编辑。通常最多一个；提交了
    /// 一个、结果还在路上时又开始下一个，会有两个。最后一个是正在编辑的。
    renames: Vec<Renaming>,
    /// 设给窗口的最小尺寸（逻辑 pt），只在变了时才调 winit。
    min_size: (f32, f32),
    /// 当前设在 view 上的原生 tooltip（见 `update_tooltip`），只在变化时才调 AppKit。
    tooltip: Option<String>,
    /// 左下角显示悬停链接真实 URI 的状态条，和上次据以构建它的文字、窗口尺寸。
    status_ui: UiList,
    status: Option<(Option<String>, Rect, UiColors)>,
    /// 状态条上的一句提示（找不到要打开的文件，`docs/design/url-detect.md` §9.5）和它消失的时刻：
    /// 显示期间盖过悬停链接的文字。
    status_notice: Option<(String, Instant)>,
    /// 浮层滚动条的绘制命令（每帧按状态重建，命令只有一两条）。
    scroll_ui: UiList,
    /// pane 的抓手（`pane_handle`），每帧按 `WindowState::handle` 重建。
    handle_ui: UiList,
    /// 不在本地控制时盖住终端的遮罩（`remote_chrome`），和上次据以构建它的场景。场景没变就
    /// 不重建。
    remote_ui: UiList,
    remote_drawn: Option<remote_chrome::RemoteScene>,
    /// 最近一帧画的顶边控件（测试看它；画成什么样由 `pane_handle` 的测试管）。
    #[cfg(test)]
    handle_drawn: Option<crate::pane_handle::Shown>,
    /// 拖放经过 pane 时的落点预览（`drop_zone`），和上次据以构建它的矩形（要占的地方、换位置时
    /// 被拖的 pane）和颜色。变了才重建。
    drop_ui: UiList,
    drop_drawn: Option<(Rect, Option<Rect>, UiColors)>,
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
    /// 这一帧要画哪几层（有 chrome 层时，sotty-render.md §7.8）。一轮里的请求合起来；直接设
    /// `frame_wanted` 的（失败帧重试）没记，按两层都要画。
    layers_wanted: Cell<Layers>,
    /// tab 栏画到的范围（[`tabbar::canvas`]），和 tab_ui 一起算，chrome 层摆在这里。
    chrome_rect: Rect,
    /// 窗口里拖着的 tab 的缩略图，已经传到 GPU（[`Session::tab_thumb_ready`]）：变形时淡入
    /// （[`tabbar::Morph::image`]）。按下新的 tab、变形退完时丢掉。
    morph_image: Option<sotty_render::ui::UiImage>,
    /// chrome 层上次画出来的 tab_ui（[`UiList::revision`]），变了就要重画 chrome 层。
    chrome_drawn: Option<(u64, u64)>,
    /// 网格层、chrome 层各画了几帧（测试看）。
    painted: [u32; 2],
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
    /// 上次发出去的 [`WindowEffect::SetBackdrop`] 的模糊，没发过时是 false。
    backdrop: bool,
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
    /// 侧栏的宽度和是否折叠（sotty-shell.md §4.2）。窗口建好时从状态文件读（`attach_window`）。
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
    /// 收回控制按钮的按下目标；松开时必须仍在同一按钮。
    remote_press: Option<PaneId>,
    /// 指针停在哪个收回按钮上（按钮的高亮）。变了才重画。
    remote_hot: Option<PaneId>,
    /// 被控制时按了键：遮罩上的按钮从这一刻开始闪一下（[`crate::remote_chrome::FLASH`]），闪完清掉。
    control_flash: Option<Instant>,
    /// tab 上的双击（重命名）。
    tab_presses: DoublePress<TabId>,
    /// 在 tab 上按下了鼠标：可能是单击，也可能开始拖动排序（`tabdrag`）。记下 TabId，松开时
    /// 确认那个位置上还是同一个 tab（期间可能有 tab 退出关掉了）。
    tab_drag: Option<(TabDrag, TabId)>,
    /// 在 pane 顶边的控件（抓手、按钮）上按下了鼠标，还没松开（[`HandlePress`]）。
    handle_press: Option<HandlePress>,
    /// 拖放经过这个窗口时让出的空位、pane 上的预览（[`Session::drop_hover`]）。
    drop_hint: Option<DropHint>,
    /// tab 栏的让位、收起动画，记着上一帧每个 tab 画在哪。
    tab_slide: crate::tab_slide::TabSlide,
    /// tab 栏正在自动滚动（拖 tab 排序或者拖放经过时指针在两端）：上一步的时间
    /// （[`Session::edge_scroll`]）。没在滚时为 None，不要帧。
    edge_scroll: Option<Instant>,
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
    /// 显示着顶边控件的 pane，和指针在它的哪一样上（[`Session::handle_under`]）。
    handle: Option<(PaneId, Option<Part>)>,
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
    /// 查找栏（S1）：查询串、匹配、当前项。
    find: crate::find::FindState,
    /// Swift 报的查找栏实际占的矩形（逻辑 pt），跳到匹配时避开；收起时清掉。
    find_bar: Option<Rect>,
    /// 上次报的查找栏区域（FIND_FRAME），变了再报。
    find_frame: Option<Rect>,
    /// 开始查时被查 pane 的网格大小：变了就整个重扫。
    find_grid: Option<GridSize>,
    /// 前端交回来的恢复数据（[`Session::restore_window`]），开 tab 时用掉（`fill_new_window`）。
    restore: Option<crate::restore::SavedWindow>,
    /// 上次发 RESTORABLE_CHANGED 时要恢复的内容的摘要（[`Session::sync_restorable`]）。
    restorable_sent: Option<u64>,
    /// 网格或布局变了以后还没按新布局 resize 的后台 tab，先落后的在前
    /// （[`Session::apply_pending_grid`]）。
    stale_tabs: Vec<TabId>,
    /// 什么时候在 tick 里补下一个落后的 pane（[`Session::catch_up_tabs`]）。
    catch_up_at: Option<Instant>,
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
            remote_press: None,
            remote_hot: None,
            control_flash: None,
            tab_presses: DoublePress::default(),
            tab_drag: None,
            handle_press: None,
            drop_hint: None,
            tab_slide: Default::default(),
            edge_scroll: None,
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
            find: Default::default(),
            find_bar: None,
            find_frame: None,
            find_grid: None,
            restore: None,
            restorable_sent: None,
            stale_tabs: Vec::new(),
            catch_up_at: None,
            view,
        }
    }

    /// 普通的 tab 栏布局（不算拖动）。
    fn tab_layout(&self, v: &View) -> tabbar::Layout {
        tab_layout(v, &self.tabs)
    }

    /// 正在进行的 tab 按下或拖动，`from` 按 TabId 重新找过：拖动期间前面的 tab 可能关掉了，
    /// 下标会变。被拖的 tab 自己没了时为 None。
    fn current_tab_drag(&self) -> Option<TabDrag> {
        let (drag, id) = self.tab_drag.as_ref()?;
        let from = self.tabs.iter().position(|t| t == *id)?;
        Some(drag.clone().with_from(from))
    }

    /// 侧栏分组了（上一帧排好的组，[`View::groups`]）。拖动排序和系统拖动都按组算落点
    /// （[`WindowState::grouped_drag`]、[`WindowState::grouped_opening`]）。
    fn grouped(&self) -> bool {
        self.view.as_ref().is_some_and(|v| v.groups.is_some())
    }

    /// 栏里正在拖动排序（已经过了阈值）。
    fn reordering(&self) -> Option<TabDrag> {
        self.current_tab_drag().filter(TabDrag::dragging)
    }

    /// 正在拖动排序的 tab 的位置（[`WindowState::reordering`]）。
    fn dragged_tab(&self) -> Option<usize> {
        self.reordering().map(|drag| drag.from())
    }

    /// 要画的 tab 栏布局（滑动之前的终点）：栏里拖动排序时其他 tab 让位、被拖的跟着指针；系统
    /// 拖动时拖出去的 tab 收起、经过时让出空位（[`WindowState::opening`]）；都没有时就是普通布局。
    /// `torn` 见 [`Session::torn_tab`]。
    fn arranged_tab_layout(&self, v: &View, torn: Option<usize>) -> tabbar::Layout {
        if let Some(drag) = self.reordering() {
            if let Some(grouped) = self.grouped_drag(v, &drag) {
                return grouped.layout;
            }
            let view = v.renderer.window_rect();
            return drag.arrange(&self.tab_layout(v), view, Instant::now());
        }
        if let Some(grouped) = self.grouped_opening(v, torn) {
            return grouped.layout;
        }
        let opening = self.opening(torn, self.drop_gap());
        if opening.out.is_none() && opening.gap.is_none() {
            return self.tab_layout(v);
        }
        crate::tabdrag::open_up(&self.slotted_layout(v, opening), opening)
    }

    /// 系统拖动时 tab 栏怎么排。`torn` 是从这个窗口拖出去的 tab（[`Session::torn_tab`]），原位
    /// 收起；`gap` 是让出的空位。窗口里只有它一个时不收起（画淡留在原位），也不另让空位：落在
    /// 它自己那一格。
    fn opening(&self, torn: Option<usize>, gap: Option<usize>) -> crate::tabdrag::Opening {
        let count = self.tabs.len();
        let lone = torn.is_some() && count == 1;
        crate::tabdrag::Opening {
            count,
            out: torn.filter(|_| !lone),
            gap: gap.filter(|_| !lone),
        }
    }

    /// 按 `opening` 的格子数排的 tab 栏（[`crate::tabdrag::open_up`] 往里放 tab），平移量和普通
    /// 布局一样。
    fn slotted_layout(&self, v: &View, opening: crate::tabdrag::Opening) -> tabbar::Layout {
        tabbar::layout_for(&v.chrome, opening.slots(), tab_scroll(v, &self.tabs))
    }

    /// 拖放经过时让出的空位（[`DropMark::Gap`]）。
    fn drop_gap(&self) -> Option<usize> {
        match self.drop_hint.map(|h| h.mark) {
            Some(DropMark::Gap(g)) => Some(g),
            _ => None,
        }
    }

    /// 排法有没有变（[`crate::tab_slide`]）：变了就滑。
    fn arrangement(&self, torn: Option<usize>) -> crate::tab_slide::Arrangement {
        let opening = self.opening(torn, self.drop_gap());
        crate::tab_slide::Arrangement {
            reorder: self.reordering().and_then(|drag| {
                let w = self.view.as_ref()?;
                let place = match self.grouped_drag(w, &drag) {
                    Some(grouped) => grouped.place,
                    None => drag.target(&self.tab_layout(w)),
                };
                Some((self.tabs.get(drag.from())?, place))
            }),
            out: opening.out.and_then(|i| self.tabs.get(i)),
            gap: match self
                .view
                .as_ref()
                .and_then(|v| self.grouped_opening(v, torn))
            {
                Some(grouped) => grouped.place,
                None => opening.gap,
            },
            torn: torn.and_then(|i| self.tabs.get(i)),
        }
    }

    /// 就地改名的输入框放在 `tab` 的标题区的哪里。tab 不在了时为 None。标题区不随状态变宽变窄
    /// （状态图标和 × 共用右边那一格），agent 的状态变了输入框也不挪，不会因为"标题挪了位置"
    /// 被提交。
    fn title_rect(&self, layout: &tabbar::Layout, tab: TabId) -> Option<Rect> {
        let i = self.tabs.iter().position(|t| t == tab)?;
        layout.tabs.get(i).map(|t| t.title)
    }

    /// 正在就地改名的 tab：输入框盖在它的标题上，标题不画。提交了、结果还没回来时也算，免得
    /// 旧标题闪一下。
    fn renaming_tab(&self) -> Option<TabId> {
        self.view.as_ref()?.renames.last().map(|r| r.tab)
    }

    /// 松手会落到的那一格（没让位时的位置），画虚线框：栏里拖动排序时是要落到的位置，系统拖动
    /// 经过时是让出的空位。`torn` 见 [`Session::torn_tab`]。
    fn tab_drop_slot(&self, torn: Option<usize>) -> Option<Rect> {
        let w = self.view.as_ref()?;
        if let Some(drag) = self.current_tab_drag() {
            if self.grouped() {
                return self.grouped_drag(w, &drag).and_then(|g| g.slot);
            }
            let layout = self.tab_layout(w);
            let slot = drag.drop_slot(&layout)?;
            return layout.tabs.get(slot).map(|t| t.tab);
        }
        if let Some(grouped) = self.grouped_opening(w, torn) {
            return grouped.slot;
        }
        let gap = self.drop_gap()?;
        // 只有一个 tab 的源窗口不另让空位（[`WindowState::opening`]），框就画在它自己那一格。
        let slotted = self.slotted_layout(w, self.opening(torn, Some(gap)));
        crate::tabdrag::gap_rect(&slotted, gap)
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

    /// 第一个窗口。只给确实没有窗口可依的地方用：帧测量。
    #[cfg(feature = "frame-stats")]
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
    /// 手机的 `new_tab`，当时没有终端窗口：开一个 tab，开好（或者窗口没开成）以后回复手机。
    Remote(RemoteSeed),
}

/// 等新窗口回复的 `new_tab`（[`Seed::Remote`]）。Debug 不带目录。
struct RemoteSeed {
    /// 新 tab 的工作目录（catalog 里那个文件夹）。
    cwd: PathBuf,
    /// 发请求的连接（[`crate::remote_direct::Peer::id`]）和共享的那一轮（`Direct::instance`）：
    /// 回复时连接已经断了、共享已经停了就不回。
    peer: u64,
    instance: u64,
    /// 请求带的租约：窗口开好时再核一次，那时已经不控制实例的话不开这个 tab。
    lease: u64,
    /// 请求的 id。
    request: u64,
    /// 回复写出去以后才让出的在途名额。
    slot: Option<sotty_remote::TabSlot>,
}

impl std::fmt::Debug for RemoteSeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteSeed")
            .field("peer", &self.peer)
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

impl PartialEq for RemoteSeed {
    fn eq(&self, other: &Self) -> bool {
        (self.peer, self.instance, self.request, &self.cwd)
            == (other.peer, other.instance, other.request, &other.cwd)
    }
}

/// 同时等着建窗口的 seed 最多几个；超过 [`SEED_TTL`] 没用掉的丢掉。前端建窗口一直失败时，
/// 表不会一直涨。
const MAX_SEEDS: usize = 8;
const SEED_TTL: Duration = Duration::from_secs(10);

/// 退出时最多等多久让 PTY 线程挂断子进程、收完尸（[`Session::shutdown`]）。实测（经 C ABI 量
/// `sotty_app_free` 的耗时，各 10 次）：停在提示符的 p50 13.1 ms，刚 start 就 free 的 p50 14.2 ms，
/// 不等时都是 0.3–0.4 ms。这是 PTY 线程的 drop 还按 10 ms 轮询时量的；改用 kqueue 等子进程退出
/// 以后，drop 本身的 p50 从 14.3–14.9 ms 降到 1.0–1.5 ms（sotty-term `pty_hangup` 的
/// `drop_timing`），`sotty_app_free` 没有重新量。直接子进程不理挂断时等满（300–310 ms）。
///
/// 【推断】补发 SIGHUP 在关 master 之后 100、200、300 ms，300 ms 那次多半已经过了期限，所以
/// 只能盖住关 master 之后约 200 ms 内出生的 shell（sotty-term `pty::unix` 的 Drop）。
const PTY_EXIT_WAIT: Duration = Duration::from_millis(300);

/// 状态条上的提示显示多久（[`Session::show_status_notice`]）。
const STATUS_NOTICE_SHOWN: Duration = Duration::from_secs(2);

/// 唤醒闸最多拿多久（[`Session::hold_wakeup`]）。正常时下一个 vsync（120 Hz 8.3 ms、60 Hz
/// 16.7 ms）就放；到这个时间还没画，就是前端不画了，放掉免得输出一直不唤醒。
const WAKEUP_HOLD_MAX: Duration = Duration::from_millis(100);

/// 改完尺寸停下这么久以后，才在 tick 里补落后的后台 tab（[`Session::catch_up_tabs`]）：拖着窗口
/// 边缘时不补。
const CATCH_UP_DELAY: Duration = Duration::from_millis(300);
/// 补后台 tab 时两次之间隔这么久，每次只 resize 一个 pane：一个写满的 pane reflow 一次要几毫秒，
/// 隔开了不挤掉画帧。
const CATCH_UP_STEP: Duration = Duration::from_millis(16);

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
    direct: crate::remote_direct::Direct,
    /// 共享给 iPhone：要哪个网络、阶段、配对身份、面板（`remote_share`）。
    share: crate::remote_share::Share,
    remote: crate::remote::Host,
    /// 后台线程和原生回调回到主线程的队列，`main_tx` 是它的投递端。
    main_queue: MainQueue<MainMsg>,
    main_tx: MainSender<MainMsg>,
    /// `user_event` 取消息用的缓冲区，和队列交换着用，稳态下不分配。
    main_batch: Vec<MainMsg>,
    /// 发给前端的效果，前端在每次调用返回后派发（[`Session::effects`]）。
    effects: EffectQueue,
    /// 同步调用（剪贴板读写）。Swift 外壳经 sotty-ffi 的 host 回调，测试换成假的。
    host: Unlocked,
    /// 启动时读到的用户配置。以后热重载时换成新的，再按差异重建字体、主题。
    config: Config,
    shortcuts: crate::shortcuts::Snapshot,
    shortcuts_revision: u64,
    /// 读配置时发现的问题，窗口出来后告诉用户一次。
    config_problems: Vec<String>,
    /// 配置问题的提示：报过什么、哪一次报告是最新的（[`ProblemNotices`]）。
    notices: ProblemNotices,
    /// 上次选主题时的问题。报告在结束时才接上它（[`ProblemNotices::finish`]），系统换明暗时
    /// 只换掉这一部分。
    theme_problems: Vec<String>,
    /// 已经提示过缺 Nerd Font。只在用户换了字体族或回退列表之后才会再提示（改字号不算）。
    nerd_font_noted: bool,
    /// 监视配置和主题文件的线程，第一次 [`Session::watch_config`] 时起；起不来时为 None，只能用
    /// 菜单的 Reload Configuration。
    config_watch: Option<reload::WatchThread>,
    /// 文件变化的去抖，到点后在 about_to_wait 里重读。
    reload_debounce: reload::Debounce,
    core_factory: Option<CoreFactory>,
    windows: Windows,
    /// 分配 TabId，所有窗口共用一份，不撞号。
    tab_ids: TabIds,
    /// tab 的对外编号（UUID，会话恢复时沿用）。第一次要用时才生成（[`Session::tab_uid`]）。
    tab_uids: HashMap<TabId, String>,
    /// 启动时读到的 `window.restore`，以后改配置不变（session-restore.md）。
    restore_mode: config::RestoreMode,
    /// 还能恢复几个 pane（[`crate::restore::MAX_RESTORED_PANES`]），所有窗口共用。
    restore_budget: usize,
    /// 测试里 [`Session::spawn_pane`] 起的程序，不起用户的登录 shell（不读 rc、不写历史）。
    #[cfg(test)]
    test_shell: Option<(String, Vec<String>)>,
    /// 测试里代替 `$HOME` 的主目录，`Some(None)` 是没有 `HOME`（[`Session::home_dir`]）。测试
    /// 是多线程的，不改进程的环境变量。
    #[cfg(test)]
    test_home: Option<Option<PathBuf>>,
    /// 每个 tab 的 pane 树和所有 pane（[`Panes`]）。作用在 tab 上的操作落在它的焦点 pane 上。
    panes: Panes<Pane>,
    /// 按着的修饰键（前端推送，[`Session::set_modifiers`]），鼠标和滚轮用。
    mods: sotty_core::Modifiers,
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
    /// 窗口最近一次成为 key window 的先后，最近的在前；远程目录用它近似窗口的前后顺序。
    /// 关掉的窗口删掉。
    key_order: Vec<WindowId>,
    /// 没有窗口时要给的提示，下一个窗口显示出来时挂上（[`Session::notice`]）。
    #[cfg(target_os = "macos")]
    held_notices: Vec<NoticeSpec>,
    /// 上一次就地改名的编号（[`WindowEffect::BeginInlineEdit`] 的 `id`）。
    inline_edit_id: u64,
    /// 最近一次弹出的右键菜单是在哪个窗口、哪里点的。菜单关掉之后才发出选中的项，那时用它。
    context_target: Option<(WindowId, ContextTarget)>,
    /// 系统拖动会话里正在拖的 tab 或 pane（BEGIN_TAB_DRAG、BEGIN_PANE_DRAG 起，到
    /// [`Session::drag_end`] 为止）。
    system_drag: Option<SystemDrag>,
    /// 被拖的 tab 或 pane 的缩略图（拖动图像），过了阈值就在后台画，拖出窗口时取。
    thumbs: crate::thumbnail::Thumbnailer<Dragged>,
    /// 查找的后台扫描线程，第一次查找时才起。
    find_worker: crate::find::Worker,
    /// 测试用：下一张缩略图的线程收到这个才开始画（[`crate::thumbnail::Job::hold`]）。
    #[cfg(test)]
    thumb_hold: Option<mpsc::Receiver<()>>,
    /// 磁盘上装了别的构建（[`Session::set_update_available`]）：角落里显示重启按钮。
    update: Option<UpdateInfo>,
    /// 测试用：[`Session::restart_requested`] 被调了几次。
    #[cfg(test)]
    restart_requests: usize,
    /// 测试用：有值时 [`Session::now`] 返回它，侧栏和 tab 滑动按它算，不受机器忙不忙影响。
    #[cfg(test)]
    clock: Option<Instant>,
    /// 系统设置的"减弱动态效果"（前端推送，[`Session::set_reduce_motion`]）：开着时侧栏直接到位。
    reduce_motion: bool,
    /// 系统设置的"减少透明度"（前端推送，[`Session::set_reduce_transparency`]）。
    reduce_transparency: bool,
    /// 侧栏状态写到哪里（`state_file`），窗口建好时读一次（`attach_window`）。单元测试里是
    /// None，要用的测试自己给一个临时目录，不碰真实的 HOME。
    state_path: Option<PathBuf>,
    /// 侧栏的分组方式，全 app 一个（`groups`）。启动时从状态文件读（[`Session::set_state_path`]），
    /// 改了写回去。
    group_by: GroupBy,
    /// 用户把 tab 拖到别的组时记下的覆盖（`groups::Overrides`），全 app 一份，按 tab 存，只放内存。
    overrides: Overrides,
    /// 按文件夹分组时各 tab 的项目根（`project_root`）。
    roots: project_root::Roots,
    /// 找项目根的后台线程，第一次要找时才起；线程没了时为 None，下次要找时再起。
    root_finder: Option<project_root::Finder>,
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
    ipc: Option<sotty_ipc::ServerHandle>,
    /// 放命令行工具软链接的目录（`SOTTY_BIN_DIR`）；找不到工具或建不了时为 None。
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
    /// 程序要发的系统通知，清理过、还没判断发不发（`sync_attention` 取走），和限频的记录。
    #[cfg(target_os = "macos")]
    pending_term_notices: Vec<crate::term_notice::Notice<PaneId>>,
    #[cfg(target_os = "macos")]
    term_notices: crate::term_notice::TermNotices<PaneId>,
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
    ptys: sotty_term::io::PtyTracker,
    /// 单元测试里 socket、粘贴图片、命令行工具目录都放在这里，不碰用户的目录。放在最后：字段按
    /// 声明的顺序 drop，socket（`ipc`）要先关，目录后删。
    #[cfg(test)]
    test_root: TestRoot,
}

/// 单元测试的 Session 自己的临时目录。drop 时 socket 应该已经关了：还在说明它比 `ipc` 先
/// drop，目录删掉以后服务线程还在跑。
#[cfg(test)]
struct TestRoot(tempfile::TempDir);

#[cfg(test)]
impl TestRoot {
    fn new() -> Self {
        Self(tempfile::tempdir().expect("a temporary directory for the session"))
    }

    fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}

#[cfg(test)]
impl Drop for TestRoot {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let sockets: Vec<_> = std::fs::read_dir(self.path().join("run"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name())
            .filter(|name| name.to_string_lossy().ends_with(".sock"))
            .collect();
        assert!(
            sockets.is_empty(),
            "the test root went before the socket closed: {sockets:?}"
        );
    }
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

    fn shown_tab_count(&self) -> usize {
        self.win
            .and_then(|win| self.session.windows.get(win))
            .map_or(0, |w| w.seen_tabs().map_or(w.tabs.len(), |seen| seen.len()))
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

    fn text_editing_keys(&self) -> bool {
        self.session.config.keyboard.macos_text_editing
    }

    fn group_by(&self) -> GroupBy {
        self.session.group_by
    }

    fn controlled(&self) -> bool {
        self.win
            .is_some_and(|win| self.session.window_controlled(win))
    }

    fn can_search(&self) -> bool {
        self.win
            .and_then(|win| self.session.active_pane(win))
            .is_some_and(Pane::searchable)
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
        let state_path = if cfg!(test) {
            None
        } else {
            state_file::default_path()
        };
        let restore_mode = loaded.config.window.restore;
        let shortcuts = crate::shortcuts::Snapshot::compile(
            loaded.config.shortcuts.clone(),
            loaded.config.keyboard.macos_text_editing,
        )
        .expect("loaded shortcut configuration is valid");
        #[cfg(test)]
        let test_root = TestRoot::new();
        #[cfg(all(unix, not(test)))]
        let paste_store = paste::PasteStore::new();
        #[cfg(all(unix, test))]
        let paste_store = paste::PasteStore::in_dir(test_root.path(), std::process::id());
        Self {
            direct: Default::default(),
            share: Default::default(),
            remote: Default::default(),
            main_tx: main_queue.sender(),
            main_queue,
            main_batch: Vec::new(),
            effects: EffectQueue::default(),
            host: Unlocked(host),
            core_factory,
            font_size: loaded.config.font.size,
            reduce_motion: false,
            reduce_transparency: false,
            // 外壳不另给目录时就用这个默认位置，分组方式也要在这里读，不能只靠 set_state_path。
            group_by: state_file::saved_group_by(state_path.as_deref()),
            state_path,
            overrides: Overrides::default(),
            roots: project_root::Roots::default(),
            root_finder: None,
            // 单元测试里没有：测试出错（或者变异核对）时也碰不到用户真实的配置目录。
            config_path: if cfg!(test) {
                None
            } else {
                config::default_path()
            },
            config: loaded.config,
            shortcuts,
            shortcuts_revision: 0,
            notices: ProblemNotices::new(config::problem_keys(&loaded.problems)),
            config_problems: loaded.problems,
            theme_problems: Vec::new(),
            nerd_font_noted: false,
            config_watch: None,
            reload_debounce: reload::Debounce::default(),
            windows: Windows::default(),
            tab_ids: TabIds::default(),
            tab_uids: HashMap::new(),
            restore_mode,
            restore_budget: crate::restore::MAX_RESTORED_PANES,
            #[cfg(test)]
            test_shell: None,
            #[cfg(test)]
            test_home: None,
            panes: Panes::default(),
            mods: sotty_core::Modifiers::empty(),
            system_appearance: Appearance::Dark,
            app_active: true,
            can_open_windows: false,
            window_seeds: HashMap::new(),
            next_seed: 1,
            started: false,
            startup_reported: false,
            key_window: None,
            key_order: Vec::new(),
            #[cfg(target_os = "macos")]
            held_notices: Vec::new(),
            inline_edit_id: 0,
            context_target: None,
            system_drag: None,
            thumbs: Default::default(),
            find_worker: Default::default(),
            #[cfg(test)]
            thumb_hold: None,
            update: None,
            #[cfg(test)]
            restart_requests: 0,
            #[cfg(test)]
            clock: None,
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
            #[cfg(target_os = "macos")]
            pending_term_notices: Vec::new(),
            #[cfg(target_os = "macos")]
            term_notices: Default::default(),
            #[cfg(feature = "frame-stats")]
            stats: crate::frame_stats::FrameStats::new(),
            #[cfg(feature = "frame-stats")]
            bench: None,
            #[cfg(unix)]
            paste_store,
            #[cfg(unix)]
            image_pastes: Vec::new(),
            #[cfg(unix)]
            next_image_paste: 0,
            ptys: Default::default(),
            #[cfg(unix)]
            image_worker: None,
            #[cfg(test)]
            test_root,
        }
    }

    /// 菜单项能不能用、随状态变的标题、要不要打勾（`sotty_window_validate_command` 带窗口，
    /// `sotty_app_validate_command` 不带）。按 `win` 的状态求值；`elsewhere` 见
    /// [`commands::Elsewhere`]。
    pub fn menu_item(
        &self,
        win: Option<WindowId>,
        id: crate::spec::CommandId,
        elsewhere: bool,
    ) -> (bool, Option<&'static str>, bool) {
        let state = self.command_state(win);
        (
            commands::menu_item_enabled(id, &state, elsewhere),
            commands::menu_item_title(id, &state),
            commands::menu_item_checked(id, &state),
        )
    }

    pub fn shortcuts(&self) -> &crate::shortcuts::Snapshot {
        &self.shortcuts
    }

    pub fn shortcuts_revision(&self) -> u64 {
        self.shortcuts_revision
    }

    pub fn menu_bar(&self) -> crate::spec::MenuBarSpec {
        self.shortcuts.menu_bar()
    }

    /// Settings 与外部配置热重载使用同一条提交路径。
    pub fn refresh_configuration(&mut self) {
        self.reload_config(false);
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

    /// tab 的标题：焦点 pane 的（已经去掉了 agent 的状态字形）。
    fn tab_title(&self, id: TabId) -> String {
        self.panes.focused(id).map_or_else(
            || crate::pane::DEFAULT_TITLE.to_owned(),
            |p| p.title.clone(),
        )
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
    /// Swift 外壳由 sotty-ffi 给每个合成一个 `REQUEST_FRAME`（§3.6）。
    pub fn take_frames_wanted(&self, out: &mut Vec<WindowId>) {
        out.extend(
            self.windows
                .views()
                .filter(|w| w.frame_wanted.take())
                .map(|w| w.id),
        );
    }

    /// 取走一个窗口"要画一帧"的标志，和 [`Session::take_frames_wanted`] 是同一个。Swift 外壳的
    /// display link 画完一帧时用（`sotty_window_frame` 的返回值，macos-shell.md §3.5）：画这一帧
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

/// 换字体的结果：换不上的问题，以及渲染器装不上的字体（说明在 [`Session::report_problems`] 里算）。
#[derive(Debug, Default)]
struct FontOutcome {
    problems: Vec<String>,
    missing: Vec<String>,
}

/// 前缀匹配时最多列几个族名。
const MAX_HINTED_FAMILIES: usize = 3;

const STARTUP_CLOSING: &str = "Sotty started with defaults where a setting could not be used.";
const KEPT_PREVIOUS: &str = "Sotty kept the previous settings.";

const SETTINGS_NOT_APPLIED: &str = "Sotty couldn't apply some settings.";

const MAX_SHOWN_PROBLEMS: usize = 8;
const NERD_FONT_MISSING: &str =
    "Some icons need a Nerd Font. Install one, or add one to font.fallback.";
/// Cmd+= / Cmd+- 每次改多少 pt。
const FONT_SIZE_STEP: f32 = 1.0;

/// tab 右键菜单的一项要做的事。都作用在被点的 tab 上，不是活动 tab。New Tab 和 Duplicate
/// tab 现在做的事一样（sotty-shell.md §10.6）：在被点的 tab 右边开新 tab，目录从它取。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabMenuAction {
    OpenAfter(TabId),
    Rename(TabId),
    Close(TabId),
    CloseOthers(TabId),
    /// Close Tabs to the Right（竖排时 below）。
    CloseAfter(TabId),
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

/// 新 tab（⌘T、New Tab、Duplicate Tab）的工作目录：来源 tab 的工作目录
/// （[`Pane::working_dir`]），没有来源（第一个 tab）或者都读不到时用主目录。主目录也不在时
/// 是 None（继承 Sotty 进程的）。主目录去掉 `$HOME` 结尾的斜杠和中间的 `.`（同一个目录）：它会
/// 当启动目录存下来，在 OSC 7 之前做分组的项目根，catalog 的 key 和路径都不带结尾斜杠。
fn new_tab_cwd(
    source: Option<std::path::PathBuf>,
    home: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    source.or_else(|| {
        home.filter(|p| p.is_dir())
            .map(|p| p.components().collect())
    })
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
        link: Option<HoveredLink>,
    },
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

/// 上次发给前端的 tab 列表（[`Session::sync_native_chrome`]）。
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
    /// 变形的 tab 有没有缩略图可画（[`View::morph_image`]）。
    morph_image: bool,
    /// 拖出去的 tab（收起或画淡），拖放经过时的空位和指针（被拖的东西跟着指针画）。
    torn: Option<usize>,
    drop: Option<(usize, (f32, f32))>,
    /// tab 正在滑（[`crate::tab_slide`]）：每一帧都不同，滑完再画一次终点。
    sliding: Option<Instant>,
    /// 换主题时 UI 缓存不会自己失效，所以颜色也算在 key 里。
    colors: UiColors,
    /// 侧栏分组时的行和组标题：换组、收起、个数变了都要重画。
    rows: Option<Vec<tabbar::Row>>,
    groups: Vec<GroupHeader>,
    /// 角落里共享图标的样子。
    share: Option<ShareLook>,
}

/// tab 上除了标题以外显示的东西（[`Session::tab_shown`]）。
#[derive(Clone, PartialEq)]
struct TabShown {
    /// tab 上画的状态：各 pane 里最急的（[`TabStatus::summary`]）。
    status: Option<TabStatus>,
    exited: bool,
    bypass: bool,
    /// agent 给的说明（7501 的 msg 等），已经清理过；状态不显示说明时是 None
    /// （[`TabStatus::shows_detail`]）。可能带路径、命令行，不写日志。
    detail: Option<String>,
}

// 说明只给字节数：TabBarKey、NativeTabsKey 打印出来时不带原文。
impl std::fmt::Debug for TabShown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            status,
            exited,
            bypass,
            detail,
        } = self;
        f.debug_struct("TabShown")
            .field("status", status)
            .field("exited", exited)
            .field("bypass", bypass)
            .field("detail_bytes", &detail.as_ref().map(String::len))
            .finish()
    }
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
        self.request_layers(Layers::BOTH)
    }

    /// 同 [`View::request_frame`]，只要 `layers` 这几层（[`Session::redraw_layer`]）。
    fn request_layers(&self, layers: Layers) -> bool {
        let wanted = !self.occluded && !self.gpu.lost();
        if wanted {
            self.frame_wanted.set(true);
            self.layers_wanted.set(self.layers_wanted.get().or(layers));
        }
        wanted
    }
}

/// 一帧要重画哪几层。没有 chrome 层时只看要不要画。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Layers {
    grid: bool,
    chrome: bool,
}

impl Layers {
    const BOTH: Layers = Layers {
        grid: true,
        chrome: true,
    };

    fn of(layer: Layer) -> Layers {
        Layers {
            grid: layer == Layer::Grid,
            chrome: layer == Layer::Chrome,
        }
    }

    fn or(self, other: Layers) -> Layers {
        Layers {
            grid: self.grid || other.grid,
            chrome: self.chrome || other.chrome,
        }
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
    fn new(w: &View, pane: &sotty_render::PaneView, id: PaneId, rect: Rect) -> Self {
        let m = w.renderer.cell_metrics();
        PaneGeom {
            id,
            rect,
            origin: w.renderer.grid_origin_for(rect, pane),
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

/// 用户看得到 tab 里的这个 pane：画出来了（放大时只有放大的那个）。
fn shown(tree: &PaneTree, id: PaneId) -> bool {
    !tree.zoomed() || tree.focused() == id
}

/// 分屏后一个 pane 至少要放下这么多列、行（splits.md §1）。
const MIN_PANE_COLUMNS: u16 = 10;
const MIN_PANE_ROWS: u16 = 3;
/// 分隔线的粗细（逻辑 pt，splits.md §3）。
const SPLIT_DIVIDER: f32 = 1.0;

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
    let pad = (f64::from(sotty_render::DEFAULT_PADDING) * scale).round();
    let side =
        |count: u16, cell: u16| ((f64::from(count) * f64::from(cell) + 2.0 * pad) / scale) as f32;
    (side(MIN_PANE_COLUMNS, cell.0), side(MIN_PANE_ROWS, cell.1))
}

/// 读标题栏几何，拼出 [`chrome::layout`] 的输入。网格的最小宽度按现在的格子宽度算，
/// 换字体、字号之后 `relayout_if_changed` 会跟着重排。侧栏的宽度和折叠用 `sidebar`
/// （拖出来的、状态文件里的），不直接用配置的 `sidebar_width`。`corner_items` 是角落里有哪些控件
/// （[`Session::corner_items`]）。
fn chrome_input(
    titlebar: &TitlebarMetrics,
    scale: f64,
    renderer: &Renderer,
    config: &WindowConfig,
    sidebar: SidebarState,
    corner_items: CornerItems,
) -> ChromeInput {
    let buttons = titlebar
        .buttons
        .map(|b| Rect::new(b.x as f32, b.y as f32, b.w as f32, b.h as f32));
    let window_rect = renderer.window_rect();
    let cell_w = f32::from(renderer.cell_metrics().cell_w) / scale as f32;
    let padding = sotty_render::DEFAULT_PADDING;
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
        corner_items,
    }
}

/// 窗口背景色用终端背景色：live resize 时露出来的边缘不闪白（sotty-shell.md §2.6）。不透明度用渲染器
/// 实际画出来的（sotty-render.md §7.6）。
/// 窗口背景和上次发的不同时才发。一帧之内 0.5 → 1 → 0.5 时 1 还没发出去（等着晚一帧切），
/// 回到 0.5 不用再发一次。
fn send_background(effects: &mut EffectQueue, w: &mut View) {
    let now = background_of(&w.renderer);
    if now != w.sent_background {
        w.sent_background = now;
        effects.push_window(w.id, window_background(&w.renderer));
    }
}

fn tab_layout(w: &View, tabs: &TabList) -> tabbar::Layout {
    let rows = sidebar_rows(w, tabs);
    tabbar::layout_for_rows(
        &w.chrome,
        rows.as_deref(),
        &w.group_labels,
        tabs.len(),
        tab_scroll(w, tabs),
    )
}

/// 分组时的行（[`tabbar::layout_for_rows`]）：每组一个标题（tab 在上方时是组标签），组里的 tab
/// 按 tab 列表的顺序，收起的组只留当前 tab（§7）。上一帧以后新开的 tab 排在最后，关掉的跳过。
/// 不分组时为 None。
fn sidebar_rows(w: &View, tabs: &TabList) -> Option<Vec<tabbar::Row>> {
    let (by, groups) = w.groups.as_ref()?;
    let index: HashMap<TabId, usize> = tabs.iter().enumerate().map(|(i, id)| (id, i)).collect();
    let active = tabs.active();
    let mut placed = vec![false; tabs.len()];
    let mut rows = Vec::with_capacity(tabs.len() + groups.len());
    for (g, group) in groups.iter().enumerate() {
        rows.push(tabbar::Row::Header(g));
        let hide = w.collapsed.contains(&(*by, group.key.clone()));
        for &id in &group.tabs {
            let Some(&i) = index.get(&id) else {
                continue;
            };
            placed[i] = true;
            if !hide || Some(id) == active {
                rows.push(tabbar::Row::Tab(i));
            }
        }
    }
    rows.extend(
        (0..tabs.len())
            .filter(|&i| !placed[i])
            .map(tabbar::Row::Tab),
    );
    Some(rows)
}

/// tab 栏现在的平移量。活动 tab、tab 数或布局变了还没同步（[`Session::sync_tab_scroll`]）时，
/// 按露出活动 tab 算，所以画出来的和点击时算的总是同一个布局。
fn tab_scroll(w: &View, tabs: &TabList) -> f32 {
    if revealed(w, tabs) {
        w.tab_scroll
    } else {
        let rows = sidebar_rows(w, tabs);
        let (count, active) = (tabs.len(), tabs.active_index());
        tabbar::reveal_rows(
            &w.chrome,
            rows.as_deref(),
            &w.group_labels,
            count,
            active,
            w.tab_scroll,
        )
    }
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

/// `//` 之后、路径之前的部分。
#[derive(Debug, PartialEq, Eq)]
struct Authority<'a> {
    userinfo: Option<&'a str>,
    host: &'a str,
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

/// 用默认 app 打开本机文件（认出来的路径），是符号链接的已经问过（[`Session::open_path`]）。
/// 日志不写路径原文，可能带用户名、项目名。
fn launch_path(path: &std::path::Path) {
    // 只给绝对路径：以 `/` 开头，不会被 open 当成命令行选项。
    if !path.is_absolute() {
        warn!("refused to open a relative path");
        return;
    }
    // 交给 open 之前再查一次扩展名：`.app`、`.command` 这类会被直接运行的不能从这里打开。
    if !path
        .to_str()
        .is_some_and(crate::url_detect::has_open_extension)
    {
        warn!("refused to open a path without a listed extension");
        return;
    }
    #[cfg(test)]
    {
        // 测试不真的打开（会弹出 Preview 之类的窗口），记下来给断言用。
        LAUNCHED_PATHS.with(|l| l.borrow_mut().push(path.to_owned()));
    }
    #[cfg(not(test))]
    {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        if let Err(err) = std::process::Command::new(opener).arg(path).spawn() {
            warn!("failed to open a detected path: {err}");
        }
    }
}

#[cfg(test)]
thread_local! {
    static LAUNCHED_PATHS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
mod tests;

mod a11y;
mod agents;
mod clipboard;
mod config_apply;
mod dialogs;
mod dragdrop;
mod events;
mod find;
mod grid_mouse;
mod grouping;
mod input;
mod lifecycle;
mod menus;
mod native_tabs;
mod pane_ops;
mod pointer;
mod remote;
mod remote_chrome;
mod remote_direct;
mod remote_instance;
mod remote_share;
mod remote_tabs;
mod render;
mod restore;
mod sidebar;
mod tabs;
mod update;
pub use self::a11y::{A11yAction, A11yChrome, A11yItem};
#[cfg(test)]
use self::clipboard::*;
use self::config_apply::*;
#[cfg(test)]
use self::dialogs::*;
use self::dragdrop::*;
pub use self::dragdrop::{DropAt, DropKind};
#[cfg(test)]
use self::events::*;
#[cfg(test)]
use self::grid_mouse::*;
#[cfg(test)]
use self::input::*;
use self::lifecycle::*;
use self::menus::*;
#[cfg(test)]
use self::native_tabs::*;
use self::pointer::*;
use self::render::*;
use self::tabs::TabPlace;
#[cfg(test)]
use self::tabs::*;
