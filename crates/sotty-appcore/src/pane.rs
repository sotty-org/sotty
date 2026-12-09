//! Pane：一个 PTY 子进程加一个内核（设计草案 §4.5）。v1 一个 tab 只有一个 pane。
//!
//! 内核放在 `FairMutex` 里，PTY 线程解析时加锁，主线程编码输入、取快照时短暂加锁。

use std::cell::{Cell, Ref, RefCell};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use log::warn;
use sotty_core::{ClearOutcome, GridSize, KeyEvent, RenderSnapshot, TerminalCore};
use sotty_term::io::{self as pty_io, PtyListener, PtyMsg, PtySender};
use sotty_term::pty::{self, Argv0, ForegroundProbe, Options, PtySize, Shell};
use sotty_term::sync::FairMutex;

pub type SharedCore = Arc<FairMutex<Box<dyn TerminalCore>>>;

/// 快照的编号：所有 pane 共用一个计数器，所以不同的 pane、同一个 pane 的不同快照编号都不一样，
/// 不用另外拼 pane 的身份。从 1 起。
fn next_snapshot_stamp() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// 合并 PTY 线程的重复唤醒：主线程 [`reset`](Self::reset) 之前，同一个 pane 只发一次（设计草案
/// §1.3）。主线程要画这个 pane 时一直拿到那一帧开画（`Session` 的 `hold_wakeup`），期间的输出
/// 那一帧会一起取到，不用再唤醒；这期间有没有新输出也记下来，`reset` 时返回。
#[derive(Clone, Default)]
pub struct WakeupGate(Arc<Wakeups>);
#[derive(Default)]
struct Wakeups {
    desktop: AtomicU8,
    remote: crate::remote_publish::Signals,
}
impl std::fmt::Debug for WakeupGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WakeupGate")
    }
}

/// [`WakeupGate`] 的状态：没发唤醒；发了；发了以后又有新内容。
const GATE_CLEAR: u8 = 0;
const GATE_SENT: u8 = 1;
const GATE_MORE: u8 = 2;

impl WakeupGate {
    /// PTY 线程调用：返回 true 表示这次需要真的发出唤醒。
    pub fn arm(&self) -> bool {
        // 闭包总是返回 Some，结果总是 Ok(之前的状态)
        self.0.remote.notify();
        let prev = self
            .0
            .desktop
            .try_update(Ordering::AcqRel, Ordering::Acquire, |s| {
                Some(if s == GATE_CLEAR {
                    GATE_SENT
                } else {
                    GATE_MORE
                })
            });
        prev == Ok(GATE_CLEAR)
    }

    pub(crate) fn remote_signal(&self) -> Arc<crate::remote_publish::Signal> {
        self.0.remote.subscribe()
    }
    pub(crate) fn notify_remote(&self) {
        self.0.remote.notify();
    }
    /// 主线程调用，之后的新内容会再次唤醒。返回发出唤醒以后、放开之前有没有过新内容。
    pub fn reset(&self) -> bool {
        self.0.desktop.swap(GATE_CLEAR, Ordering::AcqRel) == GATE_MORE
    }
}

/// Debug 手写，见下面。
#[derive(Clone, Default)]
pub struct SpawnOptions {
    /// `None` 用用户的登录 shell（macOS 上经 `/usr/bin/login`）。
    pub shell: Option<(String, Vec<String>)>,
    pub cwd: Option<PathBuf>,
    /// 额外的环境变量，会覆盖 [`child_env`] 的默认值。
    pub env: Vec<(String, String)>,
    /// PTY 线程算进这里，退出前等它们收完尸（[`crate::session::Session::shutdown`]）。
    pub ptys: pty_io::PtyTracker,
    /// 沿用的对外编号（会话恢复，调用方已经查过格式和有没有被占用）；None 时新生成一个。
    pub pane_id: Option<String>,
    /// `shell` 是 None 时加在默认 shell 后面的参数（shell integration）。
    pub default_shell_args: Vec<String>,
    /// `shell` 是 None 时默认 shell 的 argv[0]。
    pub default_shell_argv0: Argv0,
}

// 目录、命令行、环境变量的值可能带用户的路径、密码：环境变量只给名字，其余只给字节数。
impl std::fmt::Debug for SpawnOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            shell,
            cwd,
            env,
            ptys,
            pane_id,
            default_shell_args,
            default_shell_argv0,
        } = self;
        let shell = shell.as_ref().map(|(program, args)| {
            (
                program.len(),
                args.iter().map(String::len).collect::<Vec<_>>(),
            )
        });
        let env: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("SpawnOptions")
            .field("shell_bytes", &shell)
            .field("cwd_bytes", &cwd.as_ref().map(|d| d.as_os_str().len()))
            .field("env_names", &env)
            .field("ptys", ptys)
            .field("pane_id", pane_id)
            .field("default_shell_args_len", &default_shell_args.len())
            .field("default_shell_argv0", default_shell_argv0)
            .finish()
    }
}

/// 指针下的链接：程序用 OSC 8 标的，或者从普通文字里认出来的（`docs/design/url-detect.md`）。
/// 两种不会重叠：OSC 8 的格子不参与识别。
#[derive(Clone, PartialEq, Eq)]
pub enum HoveredLink {
    Osc8(sotty_core::Hyperlink),
    Detected(crate::url_detect::DetectedLink),
}

/// 悬停换没换链接按它比：OSC 8 的 id 和认出来的 id 各编各的。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKey {
    Osc8(sotty_core::HyperlinkId),
    Detected(u32),
}

impl HoveredLink {
    /// 打开、复制、状态栏显示的目标：OSC 8 的 URI，认出来的网址或路径原文。
    pub fn target(&self) -> &str {
        match self {
            HoveredLink::Osc8(link) => &link.uri,
            HoveredLink::Detected(link) => &link.target,
        }
    }

    pub fn key(&self) -> LinkKey {
        match self {
            HoveredLink::Osc8(link) => LinkKey::Osc8(link.id),
            HoveredLink::Detected(link) => LinkKey::Detected(link.id),
        }
    }

    /// 认出来的路径（不是网址）：打开走 `open_path`，菜单是 Open File、Copy Path。
    pub fn is_path(&self) -> bool {
        matches!(self, HoveredLink::Detected(link) if link.kind == crate::url_detect::LinkKind::Path)
    }

    /// 悬停时左下角显示的：相对路径显示接到 base 上以后要打开的绝对路径（§9.2，点之前看得到是
    /// 哪个文件），别的显示 [`HoveredLink::target`]。
    pub fn status_text(&self) -> std::borrow::Cow<'_, str> {
        match self {
            HoveredLink::Detected(link) if link.is_relative() => {
                match crate::url_detect::path_for_open(&link.target, None, link.base.as_deref()) {
                    Some(path) => path.to_string_lossy().into_owned().into(),
                    None => link.target.as_ref().into(),
                }
            }
            _ => self.target().into(),
        }
    }
}

/// 链接可能带 token、用户名：Debug 不打原文，只打长度。
impl std::fmt::Debug for HoveredLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HoveredLink::Osc8(sotty_core::Hyperlink { id, uri }) => f
                .debug_struct("Osc8")
                .field("id", id)
                .field("uri_bytes", &uri.len())
                .finish(),
            HoveredLink::Detected(link) => f.debug_tuple("Detected").field(link).finish(),
        }
    }
}

/// [`Pane::restored_agent`] 走到了哪一步。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResumeStage {
    /// 还没敲进去。
    Waiting,
    /// 敲进去了，shell 还没开始跑。
    Typed,
    /// 在跑：下一次提示符就是它结束了。
    Running,
}

pub struct Pane {
    pub pane_id: String,
    token: String,
    core: SharedCore,
    sender: PtySender,
    probe: ForegroundProbe,
    child_pid: u32,
    /// 子进程是 macOS 默认 shell 外面那层 `/usr/bin/login`（没指定 shell 时），shell 是它的
    /// 子进程。判断"有没有任务在跑"要知道这一点。
    login_wrapped: bool,
    size: GridSize,
    pub(crate) control: crate::remote::Control,
    pub wakeup: WakeupGate,
    /// 每个 pane 一份可复用的快照，渲染端吸收完自己清 damage。和视图扩展共用
    /// （[`Pane::shared_snapshot`]）：Services 和无障碍读最近一次画出来的内容，不另外取快照，
    /// 不打乱内核按 `source` 做的增量。
    snapshot: Rc<RefCell<RenderSnapshot>>,
    /// 快照每刷新一次就换一个新的编号（[`next_snapshot_stamp`]），和快照一样与视图扩展共用：
    /// 无障碍的查询带着它，快照换过就知道下标过期了。
    snapshot_stamp: Rc<Cell<u64>>,
    /// 上次取快照时内核的模式，和快照一起更新。鼠标移动这类高频、允许稍旧的判断用它，不用
    /// 每次都锁内核。
    pub modes: sotty_core::Modes,
    /// 渲染端为这个 pane 保存的实例缓存。切 tab 时把它和快照一起交给渲染器。
    pub view: sotty_render::PaneView,
    /// 子进程退出后 tab 保留，显示 "Process Exited"（设计草案 §4.5）。
    pub exited: Option<Option<ExitStatus>>,
    /// 鼠标当前悬停的链接（OSC 8 的或认出来的），Cmd+点击时打开它。
    pub hovered_link: Option<HoveredLink>,
    /// 视口下面接着的几行，和快照在同一次持锁里拷（[`Pane::refresh_snapshot`]），只配这一份快照
    /// 用：没拷的那次就清空。视图扩展不用，不随 `shared_snapshot` 共用。
    below: crate::url_detect::BelowViewport,
    /// 从普通文字里认出来的网址和路径（`docs/design/url-detect.md`），画之前按快照的 damage
    /// 更新（[`Pane::draw_with_find`]），行号是最近一次画出来的快照的。
    links: crate::url_detect::LinkCache,
    /// `links` 是按哪一份快照（`snapshot_stamp`）更新的。从 0 起，快照的编号从 1 起，所以还没更新过
    /// 时对不上。
    links_stamp: u64,
    /// 认出来的链接每变一次加一，交给 `PaneView::set_url_spans`。
    link_generation: u64,
    link_spans: Vec<sotty_render::UrlSpan>,
    /// 上次取快照时 OSC 7 报的主机是本机（或者没报过）。不是的话是 ssh 里的会话，路径不认。
    local_paths: bool,
    /// 显示出来的标题，按 [`Pane::shown_title`] 的六级取（已清理，不会是空的）。tab 栏、
    /// 窗口标题、session list 读它，渲染时不用为了读标题去锁内核。
    pub title: String,
    /// 程序设的标题。有自定义标题时它照样更新，自定义标题清掉后就显示它。
    auto_title: String,
    /// OSC 7501 根记录的 title（已清理，可能是空的），排在程序用 OSC 0/2 设的标题前面。记录
    /// 每次整条替换，没带 title 就清掉；记录被删、回到提示符、子进程退出时也清掉
    /// （term-notify.md §2）。
    status_title: String,
    /// 用户给 tab 起的名字（已清理），程序再用 OSC 0/2 改标题也不覆盖。
    custom_title: Option<String>,
    /// 上面两个都没有时的后备：前台程序的名字，或者 shell 所在目录的最后一段（已清理，可能
    /// 是空的）。要查进程，所以限频算（[`TITLE_INTERVAL`]），不是每次显示都算。
    fallback_title: String,
    /// 上次算后备标题的时间。
    last_fallback: Option<std::time::Instant>,
    /// 还欠一次后备标题：限频挡掉了，或者一阵活动之后要再确认一次。到点补上
    /// （[`Pane::agent_wake`]）。
    fallback_pending: bool,
    /// `title` 每改一次加 1，tab 栏据此判断要不要重建。
    pub title_generation: u64,
    /// 这个 pane 里的 agent：hook、OSC 7501、进程探测三路信号的融合结果。
    pub agent: sotty_agents::PaneAgent,
    /// 恢复时要接回的 agent 会话，等 shell 第一次显示提示符时敲进去（[`Pane::type_resume_line`]）：
    /// 敲早了会和启动文件的输出搅在一起。一直存进恢复数据（[`Pane::saved_agent`]），直到敲进去的
    /// 那条命令结束（[`ResumeStage`]）：十几个 agent 一起起来时，探测要十几秒才认全，这期间
    /// 退出也要接得回。敲进去以前 pane 里跑了别的命令（手机控制着时用户自己接回了）就扔掉。
    pub restored_agent: Option<sotty_agents::resume::Resume>,
    resume_stage: ResumeStage,
    /// 往 pty 发过输入，本机的或者手机的（[`Pane::type_resume_line`] 据此判断用户是不是先敲了字）。
    input_sent: Cell<bool>,
    /// 用户看过的那次 done（按它开始的时间认）。同一次 done 看过之后不再算未读。
    done_seen: Option<std::time::Instant>,
    /// agent 最近一次结束（shell 重新显示提示符，或者子进程退出）的时间。在这之前开始、
    /// 已经看过的 done 不再显示勾：agent 走了，不会有下一轮把它换掉。
    agent_ended: Option<std::time::Instant>,
    /// 程序用 OSC 9;4 报的进度。没有 agent 状态时 tab 上按它显示（[`Pane::tab_status`]）；
    /// 收到 Clear、回到提示符、子进程退出时清掉（term-notify.md §3）。
    progress: Option<sotty_core::ProgressState>,
    /// 上次请求进程探测的时间，用来限频。
    pub last_probe: Option<std::time::Instant>,
    /// 有一次探测因为限频被推迟了：间隔一到就补上，免得最后一段输出之后的状态变化收不到。
    pub probe_pending: bool,
    /// 输入法正在这个 pane 上组字（有预编辑）。切走时要取消。
    pub composing: bool,
    /// 用户最近一次在这个 pane 里打字（按键、输入法上屏）。`sotty send` 不往刚有人在打字的
    /// pane 里写，免得两边的字拼进同一行。
    pub typed_at: Option<std::time::Instant>,
    /// 最近一次 `sotty send` 或手机发消息按下回车的时间（`session.list` 的 `after_send`）。
    pub said_at: Option<std::time::Instant>,
    /// `sotty run` 要跑的命令和最晚什么时候敲：shell 第一次显示提示符时敲进去，不报提示符的
    /// shell 到点照敲（[`Pane::type_startup_line`]）。
    pub startup_line: Option<(String, std::time::Instant)>,
    /// 上次收到 OSC 7 时的 [`Pane::cwd`]，按文件夹分组用：侧栏排组时不用每个 pane 都锁内核。
    pub reported_cwd: Option<Arc<Path>>,
    /// shell 启动时给的目录（绝对路径）。还没收到 OSC 7 时按文件夹分组用它，新 tab 不会先落进
    /// Other；第一次收到 OSC 7（不管哪台主机）就清掉（[`Pane::group_cwd`]）。
    pub launch_cwd: Option<Arc<Path>>,
    /// 内核支持搜索（[`sotty_core::TerminalCore::search_space`]），创建时问一次。
    searchable: bool,
    /// 上次取快照时内核的压缩活动计数（[`TerminalCore::compression_activity`]）。变了就告诉
    /// PTY 线程重新计时（[`Pane::note_activity`]）。
    seen_activity: u64,
    /// 发过几次 `PtyMsg::Activity`。
    #[cfg(test)]
    activity_sent: Cell<u32>,
}

impl Pane {
    /// 启动子进程和 PTY 线程。`listener` 由调用方构造，通常持有 [`WakeupGate`] 的克隆。
    pub fn spawn<L: PtyListener>(
        core: Box<dyn TerminalCore>,
        size: GridSize,
        options: SpawnOptions,
        wakeup: WakeupGate,
        listener: L,
    ) -> io::Result<Self> {
        // 和内核用同一个夹过的尺寸（`term_config` 也夹了），PTY 的行列数才和屏幕一致。
        let size = size.clamped();
        let pane_id = options.pane_id.unwrap_or_else(random_uuid);
        let token = random_hex();

        let ptys = options.ptys;
        let mut env = child_env(&pane_id, &token);
        env.extend(options.env);
        // sotty-term 的 pty 在没指定 shell 时，macOS 上用 login 启动默认 shell。
        let login_wrapped = cfg!(target_os = "macos") && options.shell.is_none();
        let pty_options = Options {
            shell: options
                .shell
                .map(|(program, args)| Shell::new(program, args)),
            working_directory: options.cwd,
            drain_on_exit: true,
            env,
            default_shell_args: options.default_shell_args,
            default_shell_argv0: options.default_shell_argv0,
        };
        let pty = pty::new(&pty_options, pty_size(size))?;
        let child_pid = pty.child_pid();
        let probe = match pty.foreground_probe() {
            Ok(probe) => probe,
            Err(err) => {
                // drop 会阻塞 wait 子进程，不能在主线程上做（review #4）。
                pty_io::drop_in_background_tracked(pty, &ptys);
                return Err(err);
            }
        };

        let searchable = core
            .search_space(&sotty_core::SearchQuery::new(" ", false))
            .is_some();
        let core: SharedCore = Arc::new(FairMutex::new(core));
        let (sender, _thread) = pty_io::spawn_tracked(pty, core.clone(), listener, true, &ptys)?;
        // 不 join：PTY 线程退出前要 drop Pty（会阻塞 wait 子进程），让它自己结束。

        Ok(Self {
            pane_id,
            token,
            core,
            sender,
            probe,
            child_pid,
            login_wrapped,
            size,
            control: crate::remote::Control::new(size),
            wakeup,
            snapshot: Default::default(),
            snapshot_stamp: Rc::new(Cell::new(next_snapshot_stamp())),
            modes: sotty_core::Modes::default(),
            view: sotty_render::PaneView::default(),
            exited: None,
            hovered_link: None,
            below: Default::default(),
            links: Default::default(),
            links_stamp: 0,
            link_generation: 0,
            link_spans: Vec::new(),
            local_paths: true,
            title: DEFAULT_TITLE.to_owned(),
            auto_title: String::new(),
            status_title: String::new(),
            custom_title: None,
            fallback_title: String::new(),
            last_fallback: None,
            fallback_pending: false,
            title_generation: 0,
            agent: sotty_agents::PaneAgent::default(),
            restored_agent: None,
            resume_stage: ResumeStage::Waiting,
            input_sent: Cell::new(false),
            done_seen: None,
            agent_ended: None,
            progress: None,
            last_probe: None,
            probe_pending: false,
            composing: false,
            typed_at: None,
            said_at: None,
            startup_line: None,
            reported_cwd: None,
            launch_cwd: None,
            searchable,
            seen_activity: 0,
            #[cfg(test)]
            activity_sent: Cell::new(0),
        })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn child_pid(&self) -> u32 {
        self.child_pid
    }

    /// 前台进程组，用于识别 agent（设计草案 §6.3）。
    pub fn foreground_pgid(&self) -> Option<i32> {
        self.probe.pgid()
    }

    /// 前台有没有 shell 以外的任务在跑（只计数时用它，不读整组进程）。
    pub fn is_running(&self) -> bool {
        self.busy(self.foreground_pgid())
    }

    /// `pgid` 这个前台进程组是不是 shell 以外的任务。调用方读一次前台进程组，判断和后续
    /// 读进程信息都用这一个值：分开读两次的话，中间前台可能已经换了。
    fn busy(&self, pgid: Option<i32>) -> bool {
        let leader_parent = pgid
            .and_then(|g| u32::try_from(g).ok())
            .and_then(sotty_agents::process::parent_pid);
        crate::closing::is_busy(
            pgid,
            leader_parent,
            self.child_pid,
            self.login_wrapped,
            self.exited.is_some(),
        )
    }

    /// 前台有 shell 以外的任务在跑时，返回它的名字（关 tab、退出前要确认）。shell 空闲、
    /// 子进程已经退出时是 `None`。读进程表，只在关闭的时候调。
    pub fn running_process(&self) -> Option<String> {
        let pgid = self.foreground_pgid();
        if !self.busy(pgid) {
            return None;
        }
        let pgid = pgid?;
        let procs = sotty_agents::process::process_group(pgid);
        // 进程表读不到（比如别的用户的进程）也照样算在跑，只是说不出名字。
        Some(crate::closing::process_name(&procs, pgid).unwrap_or_else(|| "a program".to_owned()))
    }

    /// 前台是谁，以及不是 shell 时那个程序（前台进程组的组长）此刻的工作目录：新 tab 从
    /// vim、claude 里开时，用的是它们所在的目录。组长已经退出、是别的用户的进程（sudo）时
    /// 读不到，`cwd` 是 None。
    // 以后 sotty-core 暴露 OSC 133 的语义区，可以改用"是否在 C 和 D 之间"判断前台是不是 shell。
    pub fn foreground_cwd(&self) -> Foreground {
        let pgid = self.foreground_pgid();
        if !self.busy(pgid) {
            return Foreground::Shell;
        }
        let cwd = pgid
            .and_then(|g| u32::try_from(g).ok())
            .and_then(sotty_agents::process::cwd)
            .filter(|p| p.is_absolute());
        Foreground::Program { cwd }
    }

    pub fn core(&self) -> &SharedCore {
        &self.core
    }

    /// 能不能在这个 pane 里查找（内核支持搜索）。
    pub fn searchable(&self) -> bool {
        self.searchable
    }

    /// 换调色板（主题或明暗变了）。内核可能因此产生应答（开了 mode 2031 时的 997 通知），
    /// 应答是在主线程上产生的，放锁之后让 PTY 线程马上写出去，不等子进程下一次输出
    /// （`TerminalCore::set_palette` 的文档，sotty-shell.md §8.4）。
    pub fn set_palette(&self, palette: &sotty_core::Palette) {
        self.core.lock().set_palette(palette);
        self.wakeup.notify_remote();
        self.send(PtyMsg::FlushReplies);
    }

    /// 换默认的光标形状（`[cursor] style` 热重载）。程序用 DECSCUSR 设过的不变。
    pub fn set_default_cursor_shape(&self, shape: sotty_core::CursorShape) {
        self.core.lock().set_default_cursor_shape(shape);
    }

    /// 按键交给内核编码，有输出就写进 PTY。返回内核是否产生了输出。
    pub fn key(&self, event: &KeyEvent) -> bool {
        self.encode(|core, out| core.encode_key(event, out))
    }

    /// 输入法提交的文本。
    pub fn commit_text(&self, text: &str) -> bool {
        self.encode(|core, out| core.encode_text(text, out))
    }

    /// 滚轮或触控板滚了 `lines` 行（正数往回看历史）：按模式发给程序、转成方向键，或者滚视口
    /// （见 [`crate::mouse::wheel_target`]）。`point`、`pixel` 是指针所在的格子和相对网格的物理像素，
    /// 发给程序时用。返回要不要重画：视口动了，或者交给程序时清掉了选区；视口已经到顶或到底时
    /// 不动（惯性滚动的尾巴）。
    pub fn wheel(
        &self,
        lines: i32,
        point: sotty_core::ViewPoint,
        pixel: (u32, u32),
        mods: sotty_core::Modifiers,
    ) -> bool {
        use crate::mouse::{self, WheelTarget};
        if lines == 0 {
            return false;
        }
        // 发给程序的报告和方向键每行一条：一次最多一屏，免得一次猛甩（或者饱和到 i32::MAX
        // 的滚动量）变成成千上万条输入。视口滚动交给内核：sotty-vt 用 i64 算再夹到
        // [0, history]，alacritty 后端在 scroll_viewport 里先把行数夹到 ±history。
        let rows = i32::from(self.size.rows.max(1));
        let capped = lines.clamp(-rows, rows);
        let modes = self.core.lock().modes();
        match mouse::wheel_target(&modes, mods.contains(sotty_core::Modifiers::SHIFT)) {
            WheelTarget::Program => {
                let event = sotty_core::MouseEvent {
                    kind: sotty_core::MouseEventKind::Wheel { x: 0, y: capped },
                    point,
                    pixel,
                    mods,
                };
                self.encode(|core, out| core.encode_mouse(&event, out));
                self.clear_selection()
            }
            WheelTarget::Arrows => {
                let key = mouse::arrow_key(capped);
                self.encode(|core, out| {
                    let mut wrote = false;
                    for _ in 0..capped.unsigned_abs() {
                        wrote |= core.encode_key(&key, out);
                    }
                    wrote
                });
                self.clear_selection()
            }
            WheelTarget::Viewport => {
                if !mouse::viewport_can_move(self.snapshot.borrow().viewport, lines) {
                    return false;
                }
                self.core
                    .lock()
                    .scroll_viewport(sotty_core::ViewportScroll::Lines(lines));
                true
            }
        }
    }

    /// 鼠标手势的结果（见 `mouse::Pointer`）交给内核：选区操作直接给，上报事件补上坐标、
    /// 像素和修饰键后编码给程序（没开上报时内核什么也不发）。返回要不要重画（选区变了）。
    pub fn apply_mouse(
        &self,
        outs: &[crate::mouse::Out],
        point: sotty_core::ViewPoint,
        pixel: (u32, u32),
        mods: sotty_core::Modifiers,
    ) -> bool {
        let mut redraw = false;
        for out in outs {
            match *out {
                crate::mouse::Out::Select(op) => {
                    self.core.lock().select(op);
                    redraw = true;
                }
                crate::mouse::Out::Report(kind) => {
                    let event = sotty_core::MouseEvent {
                        kind,
                        point,
                        pixel,
                        mods,
                    };
                    self.encode(|core, out| core.encode_mouse(&event, out));
                    // 移动不算：开着 1003 时指针划过就会上报。
                    if !matches!(kind, sotty_core::MouseEventKind::Move { .. }) {
                        redraw |= self.clear_selection();
                    }
                }
            }
        }
        redraw
    }

    /// 全选：当前屏幕加上它的全部 scrollback（alt screen 只有屏幕本身），按整行选。
    ///
    /// 不需要内核新接口：在同一次加锁里把视口滚到顶、从第一行开始整行选区，滚到底、把选区
    /// 扩到最后一行，再把视口滚回原来的位置。内核按内容记选区的位置，视口怎么滚都不影响它；
    /// 一次锁里做完，界面上看不到视口跳动。
    pub fn select_all(&mut self) {
        use sotty_core::{SelectOp, SelectionKind, ViewPoint, ViewportScroll};
        let rows = self.size.rows.max(1);
        let local = local_hostname();
        let core = self.core.clone();
        let mut core = core.lock();
        // 视口原来的位置从快照里读，快照照常经 `fill_snapshot` 写，编号跟着换。
        let activity = self.fill_snapshot(&mut **core, local);
        let offset = self.snapshot.borrow().viewport.display_offset;
        core.scroll_viewport(ViewportScroll::Top);
        core.select(SelectOp::Start {
            point: ViewPoint { row: 0, col: 0 },
            kind: SelectionKind::Line,
        });
        core.scroll_viewport(ViewportScroll::Bottom);
        core.select(SelectOp::Update {
            point: ViewPoint {
                row: rows - 1,
                col: 0,
            },
        });
        if offset > 0 {
            core.scroll_viewport(ViewportScroll::Lines(
                i32::try_from(offset).unwrap_or(i32::MAX),
            ));
        }
        drop(core);
        self.note_activity(activity);
    }

    /// 用户的输入交给了程序（打字、组字、开着鼠标上报时的点击和滚轮）：清掉选区。程序可能接着改写
    /// 选中的内容，而开着鼠标上报时单击归程序，选区就再也清不掉了。返回清没清（清了要重画）。
    pub fn clear_selection(&self) -> bool {
        let mut core = self.core.lock();
        let had = core.has_selection();
        if had {
            core.select(sotty_core::SelectOp::Clear);
        }
        had
    }

    /// shell 显示了提示符：把 [`Pane::restored_agent`] 当作用户敲的一行发出去，只发一次；手机正
    /// 控制着时发不出去，留到下一次提示符。用户已经在这个 pane 里敲过字的不接：分不清是还在
    /// 输入行里的半行（会拼进这一行），还是已经回车、正要跑的命令（`vim f⏎`，接着敲的会落进 vim）。
    /// 敲进去的命令跑过以后再回到提示符：它结束了（退出、起不来、被取消），不再替它记。
    pub fn type_resume_line(&mut self) {
        let Some(agent) = &self.restored_agent else {
            return;
        };
        match self.resume_stage {
            ResumeStage::Waiting => {}
            // 提示符标记在 PS1 里，改窗口大小、reset-prompt 重画时也会来：命令还没开始跑。
            ResumeStage::Typed => return,
            ResumeStage::Running => {
                self.restored_agent = None;
                return;
            }
        }
        if self.input_sent.get() {
            self.restored_agent = None;
            return;
        }
        let line = agent.command(&self.working_dir().unwrap_or_default());
        let typed = self.encode(|_, out| {
            out.extend_from_slice(line.as_bytes());
            out.push(b'\r');
            true
        });
        if typed {
            self.resume_stage = ResumeStage::Typed;
        }
    }

    /// shell 第一次显示提示符（或者等到了期限）：把 `sotty run` 的命令当作用户敲的一行发出去。
    pub fn type_startup_line(&mut self) {
        if let Some((line, _)) = self.startup_line.take() {
            self.encode(|_, out| {
                out.extend_from_slice(line.as_bytes());
                out.push(b'\r');
                true
            });
        }
    }

    /// shell 开始跑一条命令：敲进去的那条开始跑了；还没敲进去就跑了别的（手机控制着时用户自己
    /// 接回了），不再替它接。
    pub fn resume_command_started(&mut self) {
        if self.resume_stage == ResumeStage::Typed {
            self.resume_stage = ResumeStage::Running;
        } else {
            self.restored_agent = None;
        }
    }

    /// 存进恢复数据的 agent 会话：探测到的；还没探测到时是恢复了、等着接回或者正在接回的那个。
    pub fn saved_agent(&self) -> Option<&sotty_agents::resume::Resume> {
        self.agent.resume().or(self.restored_agent.as_ref())
    }

    pub fn paste(&self, text: &str) {
        self.encode(|core, out| {
            core.encode_paste(text, out);
            true
        });
    }

    /// ⌘K：交给内核清屏（`TerminalCore::clear_to_start`）。光标在提示符上时内核清掉了整个
    /// 屏幕，往 PTY 写一个 FF（0x0C），让 shell 重画提示符；别的情况不写。
    pub fn clear_to_start(&self) -> ClearOutcome {
        if !self.control.local {
            return ClearOutcome::Ignored;
        }
        let outcome = self.core.lock().clear_to_start();
        if outcome == ClearOutcome::ClearedAtPrompt {
            let _ = self
                .sender
                .guarded_input(vec![0x0c], &self.control.authority.local_permit());
        }
        outcome
    }

    pub fn focus(&self, focused: bool) -> bool {
        self.encode(|core, out| core.encode_focus(focused, out))
    }

    /// 先在锁内让内核 reflow，再通知子进程，这样子进程收到 SIGWINCH 重画时内核已经是新尺寸。
    /// 尺寸先夹到内核支持的范围（`GridSize::clamped`），同一个值交给内核和 PTY。
    ///
    /// 不在本地控制时只记下桌面的尺寸：终端保持现在的尺寸（手机改过的是手机的，没改过的是被控制
    /// 前的），被遮罩盖着，桌面看不到；本地收回时换成最新的桌面尺寸（`restore_local_control`）。
    pub fn resize(&mut self, size: GridSize) {
        let size = size.clamped();
        self.control.local_size = size;
        if !self.control.local {
            return;
        }
        if size == self.size {
            return;
        }
        self.size = size;
        self.core.lock().resize(size);
        self.wakeup.notify_remote();
        self.send(PtyMsg::Resize(pty_size(size)));
    }

    /// 非本地控制时盖住这个 pane 的遮罩上的说明。设备名在连接入口已清理。
    pub fn control_notice(&self) -> Option<crate::remote_chrome::Notice> {
        crate::remote_chrome::Notice::for_terminal(&self.control.owner())
    }

    pub(crate) fn remote_resize(
        &mut self,
        size: GridSize,
    ) -> Result<sotty_term::input::InputReceipt, crate::remote::Error> {
        let receipt = self
            .sender
            .guarded_resize(size, &self.control.authority.permit())
            .map_err(remote_input_error)?;
        Ok(receipt)
    }

    pub(crate) fn remote_input(
        &self,
        op: crate::remote::Operation<'_>,
    ) -> Result<sotty_term::input::InputReceipt, crate::remote::Error> {
        use crate::remote::{Error, MAX_INPUT_BYTES, Operation};
        let mut bytes = Vec::new();
        {
            let core = self.core.lock();
            match op {
                Operation::Tap(key) => {
                    core.encode_key(key, &mut bytes);
                    let mut release = key.clone();
                    release.state = sotty_core::KeyState::Release;
                    core.encode_key(&release, &mut bytes);
                }
                Operation::Key(key) => {
                    core.encode_key(key, &mut bytes);
                }
                Operation::Text(text) => {
                    core.encode_text(text, &mut bytes);
                }
                Operation::Paste(text) => core.encode_paste(text, &mut bytes),
                Operation::Focus(focused) => {
                    core.encode_focus(focused, &mut bytes);
                }
                // 和 [`Pane::wheel`] 同一套规则，只是该滚视口时不滚 Mac 的：手机滚它自己的副本。
                Operation::Wheel(lines, point) => {
                    use crate::mouse::{self, WheelTarget};
                    let size = core.grid_size().unwrap_or(self.size);
                    let capped =
                        lines.clamp(-i32::from(size.rows.max(1)), i32::from(size.rows.max(1)));
                    // 坐标是手机说的：夹进格子里再报给程序。
                    let point = sotty_core::ViewPoint {
                        col: point.col.min(size.cols.saturating_sub(1)),
                        row: point.row.min(size.rows.saturating_sub(1)),
                    };
                    match mouse::wheel_target(&core.modes(), false) {
                        WheelTarget::Program => {
                            let event = sotty_core::MouseEvent {
                                kind: sotty_core::MouseEventKind::Wheel { x: 0, y: capped },
                                point,
                                pixel: (
                                    u32::from(point.col) * u32::from(size.cell_width_px),
                                    u32::from(point.row) * u32::from(size.cell_height_px),
                                ),
                                mods: sotty_core::Modifiers::empty(),
                            };
                            core.encode_mouse(&event, &mut bytes);
                        }
                        WheelTarget::Arrows => {
                            let key = mouse::arrow_key(capped);
                            for _ in 0..capped.unsigned_abs() {
                                core.encode_key(&key, &mut bytes);
                            }
                        }
                        WheelTarget::Viewport => {}
                    }
                }
                Operation::Resize(_) => return Err(Error::InvalidInput),
            }
        }
        if bytes.len() > MAX_INPUT_BYTES {
            return Err(Error::Limit);
        }
        let sent = !bytes.is_empty();
        let receipt = self
            .sender
            .guarded_input(bytes, &self.control.authority.permit())
            .map_err(remote_input_error)?;
        self.input_sent.set(self.input_sent.get() || sent);
        Ok(receipt)
    }

    pub(crate) fn remote_cancel_handle(&self) -> Box<dyn Fn() + Send + Sync> {
        let permit = self.control.authority.permit();
        let sender = self.sender.clone();
        Box::new(move || {
            permit.revoke_generation();
            let _ = sender.send(PtyMsg::Activity);
        })
    }

    pub(crate) fn cancel_control_input(&self) {
        // 子进程不读输入时也要清掉撤销队列，释放旧代占用的额度。
        self.control.authority.revoke();
        self.send(PtyMsg::Activity);
    }

    pub(crate) fn unown(&mut self) {
        self.cancel_control_input();
        self.control.local = false;
        self.control.remote = None;
    }

    pub(crate) fn restore_local_control(&mut self) {
        self.cancel_control_input();
        self.control.remote = None;
        self.control.authority.set_limit(usize::MAX);
        self.control.local = true;
        self.size = self.control.local_size;
        // 手机的 resize 在 PTY 线程里一起改内核和 PTY，不经过 `self.size`，所以按内核已经生效的
        // 尺寸比；上面撤销以后（拿着权限锁）不会再有手机的 resize 生效。尺寸一样就不 resize：
        // 同尺寸的 resize 也会结束程序的同步输出（DEC 2026）。不报尺寸的内核照常 resize。
        let mut core = self.core.lock();
        if core.grid_size() == Some(self.size) {
            return;
        }
        core.resize(self.size);
        drop(core);
        self.wakeup.notify_remote();
        self.send(PtyMsg::Resize(pty_size(self.size)));
    }

    /// 锁内把变化写进快照，放锁后由调用方交给渲染端。不管内核写没写，编号都换新的：只滚动
    /// 视口、改尺寸时内核的写入次数（`source`）不一定变，内容却变了。
    pub fn refresh_snapshot(&mut self) -> Ref<'_, RenderSnapshot> {
        // 主机名第一次要调 gethostname，放在锁外。
        let local = local_hostname();
        let activity = {
            let core = self.core.clone();
            let mut core = core.lock();
            self.fill_snapshot(&mut **core, local)
        };
        self.note_activity(activity);
        self.snapshot.borrow()
    }

    /// 持锁时把内核写进快照，连同跟着这一份快照的东西：模式、视口下面接着的行、是不是本机会话、
    /// 快照的编号。写快照只走这里：编号不换的话，认出来的链接会按旧的位置去新快照里取字
    /// （[`Pane::link_at`]）。返回压缩活动计数，放锁以后交给 [`Pane::note_activity`]。
    fn fill_snapshot(&mut self, core: &mut dyn TerminalCore, local: Option<&str>) -> u64 {
        let mut snap = self.snapshot.borrow_mut();
        core.snapshot(&mut snap);
        self.modes = core.modes();
        self.below.refresh(core, &snap);
        self.local_paths = osc7_is_local(core.cwd_host(), local);
        self.snapshot_stamp.set(next_snapshot_stamp());
        // 最后再读：写快照时可能解开了页，计数会变。
        core.compression_activity()
    }

    /// 压缩活动计数变了就发 `PtyMsg::Activity`，PTY 线程把压缩的空闲计时重新开始。放锁以后再发：
    /// PTY 线程收到以后要拿同一把锁。主线程的滚动、选区、写快照时解页都会让计数变，计数只增不减，
    /// 下一次取快照时一定看得到，所以只在这里查。PTY 线程自己解析输出时也会看到变化，那时这一条
    /// 是多余的，只是多重新计一次时。
    fn note_activity(&mut self, activity: u64) {
        if activity != self.seen_activity {
            self.seen_activity = activity;
            self.send(PtyMsg::Activity);
        }
    }

    /// 现在的网格尺寸（最近一次交给内核和 PTY 的）。
    pub fn size(&self) -> GridSize {
        if !self.control.local {
            return self.core.lock().grid_size().unwrap_or(self.size);
        }
        self.size
    }

    /// 上次取的快照，不碰内核。
    pub fn snapshot(&self) -> Ref<'_, RenderSnapshot> {
        self.snapshot.borrow()
    }

    /// 和视图扩展共用的快照（见字段的说明）。
    pub fn shared_snapshot(&self) -> Rc<RefCell<RenderSnapshot>> {
        self.snapshot.clone()
    }

    /// 和视图扩展共用的快照编号（见字段的说明）。
    pub fn shared_snapshot_stamp(&self) -> Rc<Cell<u64>> {
        self.snapshot_stamp.clone()
    }

    /// `now` 时的 agent 状态，文字字段已经清理过。detail、name、session_id、出错原因、
    /// 别的 CLI 报的 app 名都来自终端里的程序（OSC 7501、会话文件、hook），要显示文字的地方
    /// 一律从这里取，不直接读 `agent`。
    pub fn agent_status(&self, now: std::time::Instant) -> Option<sotty_agents::Status> {
        use crate::sanitize::detail_for_display;
        use sotty_agents::{AgentKind, AgentState};
        let mut status = self.agent.status(now)?;
        let reason = match &mut status.state {
            AgentState::Error(reason) => Some(reason),
            _ => None,
        };
        for text in [&mut status.detail, &mut status.name, &mut status.session_id]
            .into_iter()
            .chain(reason)
        {
            *text = text.as_deref().and_then(detail_for_display);
        }
        if let Some(AgentKind::Other(app)) = &status.agent {
            status.agent = Some(AgentKind::Other(
                detail_for_display(app).unwrap_or_default(),
            ));
        }
        Some(status)
    }

    /// 要不要现在探测：已退出的不探测；离上次不到 [`MIN_INTERVAL`](crate::probe::MIN_INTERVAL)
    /// 时不探测，但记下推迟了一次，到点由 [`agent_wake`](Self::agent_wake) 叫醒补上。
    pub fn want_probe(&mut self, now: std::time::Instant) -> bool {
        if self.exited.is_some() {
            return false;
        }
        if !crate::probe::due(self.last_probe, now) {
            self.probe_pending = true;
            return false;
        }
        self.probe_pending = false;
        self.last_probe = Some(now);
        true
    }

    /// 前台的 agent 带着绕过权限确认的参数（tab 上的标记）。
    pub fn bypass(&self) -> bool {
        self.agent.bypass()
    }

    /// 不来新事件、只是时间往前走，这个 pane 也需要处理的最早时刻：融合窗口结束
    /// （tab 图标会变），被推迟的探测可以补上了，或者欠着的后备标题可以补算了
    /// （[`Pane::title_timer`]）。
    pub fn agent_wake(&self, now: std::time::Instant) -> Option<std::time::Instant> {
        let probe = (self.probe_pending && self.exited.is_none())
            .then(|| self.last_probe.map(|t| t + crate::probe::MIN_INTERVAL))
            .flatten();
        let title = (self.fallback_pending && self.needs_fallback())
            .then(|| self.last_fallback.map_or(now, |t| t + TITLE_INTERVAL));
        let startup = self.startup_line.as_ref().map(|&(_, at)| at);
        [self.agent.next_change(now), probe, title, startup]
            .into_iter()
            .flatten()
            .min()
    }

    /// `now` 时画出来的 agent 部分：状态（tooltip 的文字也从它来）、tab 上的图标、绕过权限的
    /// 标记。session 比较前后两次，没变就不重画。不比状态的 `since`：进程探测每次都刷新它，
    /// 画出来的只有 done 看没看过跟它有关，那一点已经在 tab 图标里。
    pub fn agent_view(&self, now: std::time::Instant) -> AgentView {
        // 逐个字段解构：Status 加了字段时编译器会提醒，要想一想它画不画出来。
        let status = self.agent.status(now).map(|s| {
            let sotty_agents::Status {
                agent,
                state,
                since: _,
                detail,
                bypass: _,
                session_id,
                name,
            } = s;
            (agent, state, detail, session_id, name)
        });
        AgentView {
            status,
            icon: self.tab_status(now),
            bypass: self.bypass(),
        }
    }

    /// tab 上的状态图标。idle 不显示；done 被看过以后换成淡色的勾（DoneSeen），到下一轮开始、
    /// 状态被清掉（Idle、OSC 的 Cleared）或者 agent 结束为止。没看过的 done 在 agent 结束后
    /// 照规则 4 留着，看过以后什么都不显示。只用状态本身、不显示文字，所以直接读 `agent`，
    /// 不必每帧每个 tab 都清理一遍文字。
    ///
    /// 没有 agent 状态时按 OSC 9;4 的进度：只转圈，不显示百分比，暂停也算 Working
    /// （term-notify.md §3）。有 agent 状态（Idle 也算）时不看进度。
    pub fn tab_status(&self, now: std::time::Instant) -> Option<crate::tabbar::TabStatus> {
        use crate::tabbar::TabStatus;
        use sotty_agents::AgentState;
        use sotty_core::ProgressState;
        let Some(status) = self.agent.status(now) else {
            return match self.progress? {
                ProgressState::Error(_) => Some(TabStatus::Error),
                ProgressState::Set(_) | ProgressState::Indeterminate | ProgressState::Paused(_) => {
                    Some(TabStatus::Working)
                }
                ProgressState::Clear => None,
            };
        };
        match status.state {
            AgentState::Working => Some(TabStatus::Working),
            AgentState::Blocked(reason) => Some(TabStatus::Blocked(reason)),
            AgentState::Done if self.done_seen == Some(status.since) => {
                let ended = self.agent_ended.is_some_and(|t| t >= status.since);
                (!ended).then_some(TabStatus::DoneSeen)
            }
            AgentState::Done => Some(TabStatus::Done),
            AgentState::Error(_) => Some(TabStatus::Error),
            AgentState::Idle => None,
        }
    }

    /// shell 重新显示提示符：前台的 agent 结束了（sotty-agents 规则 4）。
    pub fn agent_prompt_start(&mut self, now: std::time::Instant) {
        self.agent.on_prompt_start();
        self.agent_ended = Some(now);
    }

    /// pane 的子进程退出了，agent 也跟着没了。
    pub fn agent_child_exit(&mut self, now: std::time::Instant) {
        self.agent.on_child_exit();
        self.agent_ended = Some(now);
    }

    /// 用户看到了这个 pane：当前这次 done 算已读。
    pub fn mark_seen(&mut self, now: std::time::Instant) {
        if let Some(status) = self.agent.status(now)
            && status.state == sotty_agents::AgentState::Done
        {
            self.done_seen = Some(status.since);
        }
    }

    /// 程序用 OSC 0/2 设的标题。有自定义标题时只记下来，不改显示。程序把标题清空时换成
    /// 后备标题（限频，可能要等下一次补算）。返回显示的标题变了没有：shell 每次出提示符都
    /// 可能发一遍同样的标题。
    pub fn set_title(&mut self, raw: &str) -> bool {
        let title = crate::tabbar::display_title(raw);
        self.auto_title = local_shell_title(&title, local_user(), local_hostname()).to_owned();
        let fallback = self.title_activity(std::time::Instant::now());
        self.refresh_title() || fallback
    }

    /// OSC 7501 根记录变了：记录里的 title（`None`：没带，或者记录删掉了）。返回显示的标题变了
    /// 没有。
    pub fn set_status_title(&mut self, raw: Option<&str>) -> bool {
        self.status_title = raw.map(crate::tabbar::display_title).unwrap_or_default();
        let fallback = self.title_activity(std::time::Instant::now());
        self.refresh_title() || fallback
    }

    /// OSC 9;4 的进度。返回 tab 上显示的状态变了没有：tab 上只有转圈和叹号，百分比从 30 到 31、
    /// 有 agent 状态时进度怎么变都看不出来，不用为它要一帧。
    pub fn set_progress(
        &mut self,
        state: sotty_core::ProgressState,
        now: std::time::Instant,
    ) -> bool {
        let before = self.tab_status(now);
        self.progress = (state != sotty_core::ProgressState::Clear).then_some(state);
        self.tab_status(now) != before
    }

    /// 前台程序结束了（回到提示符、子进程退出）：它报的 7501 标题和 9;4 进度都过时了。
    /// 返回显示的标题变了没有。
    pub fn program_ended(&mut self) -> bool {
        self.progress = None;
        if self.status_title.is_empty() {
            return false;
        }
        self.set_status_title(None)
    }

    /// 用户给 tab 起名字（Rename Tab）；`None` 或者清理后为空，就恢复程序设的标题，程序也没
    /// 设过就用后备标题。
    pub fn set_custom_title(&mut self, name: Option<&str>) {
        self.custom_title = name
            .map(crate::tabbar::display_title)
            .filter(|t| !t.trim().is_empty());
        self.title_activity(std::time::Instant::now());
        self.refresh_title();
    }

    /// 有输出，或者前台可能换了（命令开始、结束）：需要的话重算后备标题。返回显示的标题有没有
    /// 变（变了 `title_generation` 已经加 1，调用方更新窗口标题）。
    ///
    /// 只有自定义标题和程序标题都没有时才算。每 [`TITLE_INTERVAL`] 最多算一次，挡掉的记下来到点
    /// 补；算过以后也再欠一次，一个间隔后确认：输出常常比前台切换早（shell 先回显换行，再
    /// fork、exec），只算前沿会停在旧的结果上。一阵活动最多带来两次查询，空闲时不查。
    pub fn title_activity(&mut self, now: std::time::Instant) -> bool {
        if !self.needs_fallback() {
            self.fallback_pending = false;
            return false;
        }
        self.fallback_pending = true;
        if !title_due(self.last_fallback, now) {
            return false;
        }
        self.recompute_fallback(now)
    }

    /// 补算欠着的后备标题（[`Pane::agent_wake`] 报的时刻到了）。返回值同 [`Pane::title_activity`]。
    pub fn title_timer(&mut self, now: std::time::Instant) -> bool {
        if !self.fallback_pending || !title_due(self.last_fallback, now) {
            return false;
        }
        self.fallback_pending = false;
        self.needs_fallback() && self.recompute_fallback(now)
    }

    /// 要不要后备标题：自定义标题、7501 标题和程序标题都没有。子进程退出以后前台不会再变，不再算。
    fn needs_fallback(&self) -> bool {
        self.custom_title.is_none()
            && self.status_title.is_empty()
            && self.auto_title.is_empty()
            && self.exited.is_none()
    }

    fn recompute_fallback(&mut self, now: std::time::Instant) -> bool {
        self.last_fallback = Some(now);
        self.fallback_title = self.fallback_label();
        self.refresh_title()
    }

    /// 后备标题：前台不是 shell 时用前台程序的名字（第 4 级），是 shell 时用工作目录的最后
    /// 一段（第 5 级，家目录是 `~`）。目录按 [`Pane::working_dir`] 的顺序取，前台已经知道是
    /// shell，从本机的 OSC 7 开始，ssh 里远端报的 OSC 7 不用。都没有时是空的。
    fn fallback_label(&self) -> String {
        let pgid = self.foreground_pgid();
        let label = if self.busy(pgid) {
            pgid.and_then(|g| u32::try_from(g).ok())
                .and_then(program_name)
        } else {
            let home = home();
            working_dir_of(|| Foreground::Shell, || self.cwd(), || self.shell_cwd())
                .map(|dir| dir_label(&dir, home.as_deref()))
        };
        // 进程名、目录名都可能带控制字符或者 bidi 字符，和程序设的标题一样清理。
        label
            .map(|l| crate::tabbar::display_title(&l))
            .unwrap_or_default()
    }

    /// 用户起的名字（Rename 对话框里预填它）。
    pub fn custom_title(&self) -> Option<&str> {
        self.custom_title.as_deref()
    }

    /// 显示哪个标题，按优先级：
    /// 1. 用户起的名字（Rename Tab）；
    /// 2. OSC 7501 根记录的 title（会话名）；
    /// 3. 程序用 OSC 0/2 设的标题；
    /// 4. 前台不是 shell 时，前台程序的名字（vim、cargo、ssh）；
    /// 5. 前台是 shell 时，工作目录的最后一段，家目录显示 `~`；
    /// 6. [`DEFAULT_TITLE`]。
    ///
    /// 4、5 都是 `fallback_title`，按前台是谁二选一（[`Pane::fallback_label`]）。
    fn shown_title(&self) -> &str {
        [
            self.custom_title.as_deref().unwrap_or_default(),
            &self.status_title,
            &self.auto_title,
            &self.fallback_title,
        ]
        .into_iter()
        .find(|t| !t.is_empty())
        .unwrap_or(DEFAULT_TITLE)
    }

    /// 显示的标题变了才加 `title_generation`。返回变了没有。
    fn refresh_title(&mut self) -> bool {
        if self.shown_title() == self.title {
            return false;
        }
        self.title = self.shown_title().to_owned();
        self.title_generation += 1;
        true
    }

    /// 子进程用 OSC 7 报告的工作目录。host 不是本机（ssh 里的会话）时是 None：那是远端的
    /// 路径，本机就算有同名目录也不是它。
    pub fn cwd(&self) -> Option<PathBuf> {
        // 主机名第一次要调 gethostname，放在锁外。
        let local = local_hostname();
        let core = self.core.lock();
        if !osc7_is_local(core.cwd_host(), local) {
            return None;
        }
        core.cwd().map(PathBuf::from).filter(|p| p.is_absolute())
    }

    /// 按文件夹分组用的目录：OSC 7 报的，还没报过时用启动时的。
    pub fn group_cwd(&self) -> Option<&Arc<Path>> {
        self.reported_cwd.as_ref().or(self.launch_cwd.as_ref())
    }

    /// 这个 pane 此刻的工作目录（新 tab 从这里开，session.list 也报它），按顺序取第一个还
    /// 存在的目录：
    /// 1. 前台在跑别的程序（vim、claude）时，那个程序此刻的目录；
    /// 2. 用 OSC 7 报告的目录，只认本机的（[`Pane::cwd`]）。前台是 shell 时从这一步开始；
    /// 3. shell 进程此刻的工作目录（没装 shell integration 的 shell 不发 OSC 7）。
    pub fn working_dir(&self) -> Option<PathBuf> {
        working_dir_of(|| self.foreground_cwd(), || self.cwd(), || self.shell_cwd())
    }

    /// `session.list` 里这个 pane 的一项。`reveal` 为 false（调用方没带有效 token）时不给
    /// 标题，也不去查工作目录。
    pub fn session_info(
        &self,
        tab_index: usize,
        active: bool,
        reveal: bool,
    ) -> sotty_ipc::SessionInfo {
        sotty_ipc::SessionInfo {
            pane_id: self.pane_id.clone(),
            tab_index,
            active,
            title: if reveal {
                self.title.clone()
            } else {
                String::new()
            },
            cwd: reveal
                .then(|| self.working_dir())
                .flatten()
                .map(|p| p.to_string_lossy().into_owned()),
            pid: self.child_pid(),
            exited: self.exited.is_some(),
            agent: self.session_agent(std::time::Instant::now()),
        }
    }

    /// `session.list` 里的 agent：认出的是谁、tab 图标依据的状态和它的来源。不看 `reveal`：
    /// 这些就是 tab 上画出来的东西，只有别的 CLI 报的 app 名来自程序，清理过。
    fn session_agent(&self, now: std::time::Instant) -> Option<sotty_ipc::SessionAgent> {
        let kind = self
            .agent
            .agent()
            .and_then(|k| crate::sanitize::detail_for_display(k.name()));
        let state = self.agent.status(now).map(|s| s.state.name().to_owned());
        (kind.is_some() || state.is_some()).then(|| sotty_ipc::SessionAgent {
            kind,
            state,
            source: self.agent.source(now).map(|s| s.name().to_owned()),
            since_ms: None,
            after_send: false,
            said_ms: None,
            prompt: None,
        })
    }

    /// 光标该不该闪：程序要求闪烁并且光标可见。输入法组字（preedit）期间常亮，不跟着
    /// 相位灭掉，免得组字时光标时有时无。
    pub fn cursor_blinks(&self) -> bool {
        let cursor = self.snapshot.borrow().cursor;
        cursor.blinking && cursor.visible && !self.composing
    }

    /// shell 进程此刻的工作目录（新 tab 的第二选择：默认的 zsh 不发 OSC 7）。看的是 shell，
    /// 不是前台进程：前台跑的程序自己 chdir 过不算。子进程已经退出时是 None。
    pub fn shell_cwd(&self) -> Option<PathBuf> {
        if self.exited.is_some() {
            return None;
        }
        let pid = shell_pid(self.child_pid, self.login_wrapped, |p| {
            sotty_agents::process::children(p)
        })?;
        sotty_agents::process::cwd(pid).filter(|p| p.is_absolute())
    }

    /// 视口里某个格子上现在的超链接。
    pub fn link_at(&self, point: sotty_core::ViewPoint) -> Option<HoveredLink> {
        if let Some(link) = self.core.lock().hit_test(point).hyperlink {
            return Some(HoveredLink::Osc8(link));
        }
        // 认出来的按最近一次画出来的快照找，和屏上看到的一致。查找、拖滚动条、拖 tab 会只刷新快照
        // 不画，这时缓存的位置和快照里的字对不上，按位置取字会拼出别的文字，所以不认，等下一次画。
        if self.links_stamp != self.snapshot_stamp.get() {
            return None;
        }
        self.links
            .link_at(&self.snapshot.borrow(), point)
            .map(HoveredLink::Detected)
    }

    /// 相对路径接在哪个目录上（§9.2，没有每条命令的目录时退一档）：前台在跑别的程序时用它此刻
    /// 的目录，否则用 OSC 7 报的（只认本机的）、shell 进程此刻的、启动时的。和
    /// [`Pane::working_dir`] 不同，不查目录在不在：悬停时就要算，不碰文件系统（§1.4 权限框）。
    pub fn path_base(&self) -> Option<Arc<Path>> {
        let program = match self.foreground_cwd() {
            Foreground::Program { cwd } => cwd,
            Foreground::Shell => None,
        };
        program
            .or_else(|| self.cwd())
            .or_else(|| self.shell_cwd())
            .map(Arc::from)
            .or_else(|| self.launch_cwd.clone())
    }

    /// 给认出来的相对路径填上 [`DetectedLink::base`](crate::url_detect::DetectedLink::base)：和
    /// 正悬停着的是同一个链接时沿用它的，状态栏显示的和打开的是同一个文件；否则现算
    /// （[`Pane::path_base`]）。别的链接原样返回。
    pub fn with_base(&self, link: HoveredLink) -> HoveredLink {
        let HoveredLink::Detected(mut d) = link else {
            return link;
        };
        if d.is_relative() && d.base.is_none() {
            d.base = match &self.hovered_link {
                Some(HoveredLink::Detected(h)) if h.id == d.id && h.target == d.target => {
                    h.base.clone()
                }
                _ => None,
            }
            .or_else(|| self.path_base());
        }
        HoveredLink::Detected(d)
    }

    /// 取快照（持锁只做这一件事），放锁后把这个 pane 画进 `frame` 里的 `rect`（逻辑像素）。
    /// `blink_on` 收到 [`cursor_blinks`](Self::cursor_blinks)，返回这一帧光标亮不亮。
    /// `text_on` 是闪烁文字（SGR 5）这一帧亮不亮（`Blink::text_on`），每一帧都要给：屏上
    /// 暂时没有闪烁的字时也设，之后新写进来的才不会按过期的相位画。画完以后
    /// `view.has_blinking_text()` 说明这一帧有没有闪烁的字。
    pub fn draw(
        &mut self,
        frame: &mut sotty_render::Frame<'_>,
        rect: sotty_render::ui::Rect,
        blink_on: impl FnOnce(bool) -> bool,
        text_on: bool,
    ) {
        self.draw_with_find(frame, rect, blink_on, text_on, None);
    }

    /// 同 [`Pane::draw`]，`find` 是查着这个 pane 的查找状态：按这一帧的快照（视口的位置）把视口里的
    /// 匹配交给渲染端画高亮。没在查这个 pane 时为 None，清掉上次的高亮。
    pub fn draw_with_find(
        &mut self,
        frame: &mut sotty_render::Frame<'_>,
        rect: sotty_render::ui::Rect,
        blink_on: impl FnOnce(bool) -> bool,
        text_on: bool,
        find: Option<&crate::find::FindState>,
    ) {
        self.prepare_draw(blink_on);
        self.view.set_text_blink_on(text_on);
        let spans = find.map_or_else(Vec::new, |f| {
            let snap = self.snapshot.borrow();
            f.spans(snap.viewport.top, snap.rows_count, snap.cols)
        });
        self.view.set_find_highlights(&spans);
        self.update_links();
        frame.pane(&mut self.view, &mut self.snapshot.borrow_mut(), rect);
    }

    /// 按这一帧的快照更新认出来的链接，变了就把新的一份交给渲染端。快照的 damage 在 `frame.pane`
    /// 里被渲染端吸收、清掉，所以每画一次调一次，不放进 `refresh_snapshot`（取了快照不一定画）。
    fn update_links(&mut self) {
        let snap = self.snapshot.borrow();
        self.links_stamp = self.snapshot_stamp.get();
        if self
            .links
            .update(&snap, self.below.rows(), self.local_paths)
        {
            self.link_generation += 1;
            self.link_spans.clear();
            self.link_spans
                .extend(self.links.spans().map(|s| sotty_render::UrlSpan {
                    row: s.row,
                    start_col: s.start_col,
                    end_col: s.end_col,
                    id: s.id,
                }));
        }
        self.view
            .set_url_spans(self.link_generation, &self.link_spans);
    }

    /// 先刷新快照，再按这一帧的快照决定光标亮灭：反过来的话程序刚打开或关掉闪烁的那一帧
    /// 会按上一帧的状态画。
    fn prepare_draw(&mut self, blink_on: impl FnOnce(bool) -> bool) {
        self.refresh_snapshot();
        let on = blink_on(self.cursor_blinks());
        self.view.set_cursor_blink_on(on);
    }

    fn encode(&self, f: impl FnOnce(&dyn TerminalCore, &mut Vec<u8>) -> bool) -> bool {
        if !self.control.local {
            return false;
        }
        let mut out = Vec::new();
        let wrote = f(&**self.core.lock(), &mut out);
        if wrote && !out.is_empty() {
            let sent = self
                .sender
                .guarded_input(out, &self.control.authority.local_permit())
                .is_ok();
            if sent {
                self.input_sent.set(true);
            }
            return sent;
        }
        wrote
    }

    fn send(&self, msg: PtyMsg) {
        #[cfg(test)]
        if matches!(msg, PtyMsg::Activity) {
            self.activity_sent.set(self.activity_sent.get() + 1);
        }
        // 子进程退出后 PTY 线程已经结束，发送失败是正常的。
        if let Err(err) = self.sender.send(msg)
            && self.exited.is_none()
        {
            warn!("PTY of pane {} is gone: {err}", self.pane_id);
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.wakeup.0.remote.close();
        self.control.authority.revoke();
        // PTY 线程收到后会 drop Pty（发 SIGHUP、wait 子进程）然后退出，主线程不等它。
        let _ = self.sender.send(PtyMsg::Shutdown);
    }
}

/// 注入子进程的环境变量（设计草案 §2.2）。`SOTTY_SOCKET` 等 IPC 做好后再加。
pub fn child_env(pane_id: &str, token: &str) -> HashMap<String, String> {
    let mut env = HashMap::from([
        ("TERM".to_owned(), "xterm-256color".to_owned()),
        ("COLORTERM".to_owned(), "truecolor".to_owned()),
        ("TERM_PROGRAM".to_owned(), "Sotty".to_owned()),
        (
            "TERM_PROGRAM_VERSION".to_owned(),
            env!("CARGO_PKG_VERSION").to_owned(),
        ),
        ("SOTTY_PANE_ID".to_owned(), pane_id.to_owned()),
        ("SOTTY_TOKEN".to_owned(), token.to_owned()),
    ]);
    // 从 Finder 启动时通常没有 LANG，shell 里的中文显示依赖 UTF-8 locale。
    if std::env::var_os("LANG").is_none() {
        env.insert("LANG".to_owned(), "en_US.UTF-8".to_owned());
    }
    env
}

fn pty_size(size: GridSize) -> PtySize {
    PtySize {
        num_lines: size.rows,
        num_cols: size.cols,
        cell_width: size.cell_width_px,
        cell_height: size.cell_height_px,
    }
}

fn random_bytes() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("system RNG unavailable");
    bytes
}

/// RFC 4122 v4 UUID，小写带连字符。
pub(crate) fn random_uuid() -> String {
    let mut b = random_bytes();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// 128 bit 随机 token。
fn random_hex() -> String {
    hex(&random_bytes())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// OSC 7 报告的 host 是不是本机：没有 host、空、`localhost` 都算；否则和本机主机名比，
/// 不分大小写，有没有 `.local` 后缀算同一台（mac 和 mac.local）。不是本机（ssh 里的会话）
/// 时那个路径不能用，新 tab 跳过 OSC 7。
fn osc7_is_local(host: Option<&str>, local: Option<&str>) -> bool {
    let bare = |h: &str| {
        let h = h.to_ascii_lowercase();
        match h.strip_suffix(".local") {
            Some(stem) => stem.to_owned(),
            None => h,
        }
    };
    match host {
        None => true,
        Some(h) if h.is_empty() || h.eq_ignore_ascii_case("localhost") => true,
        Some(h) => local.is_some_and(|l| bare(h) == bare(l)),
    }
}

/// oh-my-zsh 默认的标题是 `用户@主机:目录`（`%n@%m:%~`）。本机、当前用户时这是 shell 报的
/// 工作目录，和后备标题一样只留最后一段（家目录 `~`）：前缀每个 tab 都一样，完整路径在分组
/// 标题里已经有了。ssh 里别的主机、`sudo -s` 的 root 照旧显示。
fn local_shell_title<'a>(title: &'a str, user: Option<&str>, host: Option<&str>) -> &'a str {
    let Some((login, dir)) = title.split_once(':') else {
        return title;
    };
    match login.split_once('@') {
        Some((u, h)) if !dir.is_empty() && user == Some(u) && osc7_is_local(Some(h), host) => {
            dir.rsplit('/').find(|s| !s.is_empty()).unwrap_or(dir)
        }
        _ => title,
    }
}

/// 当前用户名（`$USER`），只查一次。
fn local_user() -> Option<&'static str> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(|| std::env::var("USER").ok().filter(|u| !u.is_empty()))
        .as_deref()
}

/// 本机主机名（`gethostname`），只查一次。
fn local_hostname() -> Option<&'static str> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let mut buf = [0u8; 256];
        // SAFETY: buf 可写 buf.len() 字节；截断时不保证有 NUL，下面按找不到 NUL 当失败。
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
            return None;
        }
        let len = buf.iter().position(|&b| b == 0)?;
        std::str::from_utf8(&buf[..len])
            .ok()
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
    })
    .as_deref()
}

/// 新 tab 取目录时，来源 tab 的前台是谁（[`Pane::foreground_cwd`]）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Foreground {
    /// shell 自己在前台（空闲，或者子进程已经退出）。
    Shell,
    /// 在跑别的程序；`cwd` 是它此刻的工作目录，读不到时是 None。
    Program { cwd: Option<PathBuf> },
}

/// 什么标题来源都没有时 tab 上显示的名字（[`Pane::shown_title`] 的第 6 级）。
pub const DEFAULT_TITLE: &str = "Shell";

/// 后备标题两次查询之间至少隔这么久。查一次要读前台进程组和进程表（提交说明里有实测）。
pub const TITLE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

fn title_due(last: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    last.is_none_or(|t| now.duration_since(t) >= TITLE_INTERVAL)
}

/// 前台程序给人看的名字，按路径和 argv 取（认得出的 agent 用它的名字，见
/// [`crate::closing::process_name`]）。别的用户的进程（`sudo vim` 里的 sudo）读得到路径、读不到
/// argv，用可执行文件名。`pgid` 是前台进程组：平常只查组长；组长先退出、组还在时（`true |
/// sleep 30` 里的 true）查整个组，用里面的第一个。
fn program_name(pgid: u32) -> Option<String> {
    let procs = match sotty_agents::process::process(pgid) {
        Some(leader) => vec![leader],
        None => sotty_agents::process::process_group(pgid as i32),
    };
    crate::closing::process_name(&procs, pgid as i32)
}

/// 目录在 tab 上的名字：家目录是 `~`，根目录是 `/`，其余是最后一段。不碰文件系统（标题在主线程
/// 上算，目录可能在卡住的网络盘上）。
fn dir_label(dir: &Path, home: Option<&Home>) -> String {
    if home.is_some_and(|h| h.is(dir)) {
        return "~".to_owned();
    }
    dir.file_name().map_or_else(
        || dir.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// 家目录的两种写法：`$HOME` 原样，和它解析过符号链接的真实路径。
#[derive(Debug)]
struct Home {
    raw: PathBuf,
    real: Option<PathBuf>,
}

impl Home {
    fn resolve(raw: PathBuf) -> Self {
        Home {
            real: std::fs::canonicalize(&raw).ok(),
            raw,
        }
    }

    /// 只比路径，不碰文件系统。`Path` 按组成部分比，结尾的斜杠和中间的 `.` 不影响。shell 进程的
    /// 目录（`proc_pidinfo` 的 vnode 路径）已经是真实路径，对上 `real`；OSC 7 报的是 shell 的
    /// `$PWD`，在家目录时通常和 `$HOME` 写法一样，对上 `raw`。经过别的符号链接报上来的家目录
    /// 认不出，显示目录名。
    fn is(&self, dir: &Path) -> bool {
        dir == self.raw || self.real.as_deref() == Some(dir)
    }
}

/// 现在的 [`Home`]。解析符号链接要碰文件系统，所以缓存起来，`$HOME` 变了才重算。
fn home() -> Option<Arc<Home>> {
    static CACHE: std::sync::Mutex<Option<Arc<Home>>> = std::sync::Mutex::new(None);
    let raw = PathBuf::from(std::env::var_os("HOME")?);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(home) = cache
        .as_ref()
        .filter(|h| h.raw.as_os_str() == raw.as_os_str())
    {
        return Some(Arc::clone(home));
    }
    let home = Arc::new(Home::resolve(raw));
    *cache = Some(Arc::clone(&home));
    Some(home)
}

/// [`Pane::working_dir`] 的取舍：`foreground` 是前台是谁（[`Pane::foreground_cwd`]），
/// `reported` 是本机的 OSC 7（[`Pane::cwd`]），`shell` 是 shell 进程的目录。按顺序求值，
/// 前一级找到了就不再算后面的（每一级都要查进程或者拿锁）。
fn working_dir_of(
    foreground: impl FnOnce() -> Foreground,
    reported: impl FnOnce() -> Option<PathBuf>,
    shell: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    let usable = |dir: Option<PathBuf>| dir.filter(|p| p.is_dir());
    let program = || match foreground() {
        Foreground::Shell => None,
        Foreground::Program { cwd } => cwd,
    };
    usable(program())
        .or_else(|| usable(reported()))
        .or_else(|| usable(shell()))
}

/// pane 里的 shell 进程。自定义 shell 时就是 PTY 的子进程；macOS 默认 shell 外面套着
/// login（`login_wrapped`），login 的工作目录不跟着 shell 的 cd 走，要看它生出来的 shell。
fn shell_pid(
    child_pid: u32,
    login_wrapped: bool,
    children: impl FnOnce(u32) -> Vec<u32>,
) -> Option<u32> {
    if login_wrapped {
        children(child_pid).first().copied()
    } else {
        Some(child_pid)
    }
}

/// 这一帧画完以后屏上有没有闪烁的字（SGR 5），决定要不要为文字闪烁定时醒来。分屏时任何
/// 一个画出来的 pane 有就算（相位共用，splits.md §5）；一个 pane 都没画时没有。
pub fn text_blinking<'a>(drawn: impl IntoIterator<Item = &'a Pane>) -> bool {
    drawn.into_iter().any(|pane| pane.view.has_blinking_text())
}

/// [`Pane::agent_view`]：画出来的 agent 部分，只用来比较前后。
#[derive(Debug, PartialEq)]
pub struct AgentView {
    status: Option<ShownStatus>,
    icon: Option<crate::tabbar::TabStatus>,
    bypass: bool,
}

/// [`sotty_agents::Status`] 去掉 `since` 和 `bypass`（bypass 在 [`AgentView`] 里另算）：agent、
/// 状态、detail、session id、name。
type ShownStatus = (
    Option<sotty_agents::AgentKind>,
    sotty_agents::AgentState,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn remote_input_error(error: sotty_term::input::InputError) -> crate::remote::Error {
    use sotty_term::input::InputError;
    match error {
        InputError::Revoked => crate::remote::Error::StaleLease,
        InputError::Full => crate::remote::Error::Limit,
        InputError::Closed => crate::remote::Error::Closed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_has_v4_shape() {
        let id = random_uuid();
        assert_eq!(id.len(), 36);
        let parts: Vec<_> = id.split('-').map(str::len).collect();
        assert_eq!(parts, [8, 4, 4, 4, 12]);
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"), "{id}");
        assert_ne!(random_uuid(), id);
    }

    #[test]
    fn child_env_identifies_sotty() {
        let env = child_env("pane", "token");
        assert_eq!(env["TERM_PROGRAM"], "Sotty");
        assert_eq!(env["TERM"], "xterm-256color");
        assert_eq!(env["SOTTY_PANE_ID"], "pane");
        assert_eq!(env["SOTTY_TOKEN"], "token");
    }

    #[test]
    fn spawn_options_debug_leaves_out_values() {
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), "echo hunter2".into()])),
            cwd: Some(PathBuf::from("/Users/me/secret")),
            env: vec![("API_KEY".into(), "sk-abcdef".into())],
            pane_id: Some("pane-1".into()),
            ..Default::default()
        };
        let shown = format!("{options:?}");
        for raw in ["hunter2", "secret", "sk-abcdef", "/bin/sh"] {
            assert!(!shown.contains(raw), "{raw} leaked: {shown}");
        }
        for want in [
            "shell_bytes: Some((7, [2, 12]))",
            "cwd_bytes: Some(16)",
            "env_names: [\"API_KEY\"]",
            "pane-1",
        ] {
            assert!(shown.contains(want), "{want} missing: {shown}");
        }
    }

    use std::sync::mpsc::{self, Receiver, Sender};
    use std::time::Duration;

    use sotty_core::{Key, KeyLocation, KeyState, Modifiers, TermEvent};

    use crate::fake_core::FakeCore;

    enum Note {
        Exit(Option<ExitStatus>),
    }

    struct Listener {
        gate: WakeupGate,
        wakeups: Sender<()>,
        notes: Sender<Note>,
    }

    impl PtyListener for Listener {
        fn wakeup(&self) {
            if self.gate.arm() {
                let _ = self.wakeups.send(());
            }
        }

        fn events(&self, _events: Vec<TermEvent>) {}

        fn child_exit(&self, status: Option<ExitStatus>) {
            let _ = self.notes.send(Note::Exit(status));
        }
    }

    const SIZE: GridSize = GridSize {
        cols: 80,
        rows: 24,
        cell_width_px: 8,
        cell_height_px: 16,
    };

    struct Running {
        pane: Pane,
        output: Arc<std::sync::Mutex<Vec<u8>>>,
        calls: Arc<std::sync::Mutex<Vec<crate::fake_core::Call>>>,
        modes: Arc<std::sync::Mutex<sotty_core::Modes>>,
        clear: Arc<std::sync::Mutex<Option<ClearOutcome>>>,
        wakeups: Receiver<()>,
        notes: Receiver<Note>,
    }

    impl Running {
        fn output(&self) -> String {
            String::from_utf8_lossy(&self.output.lock().unwrap()).into_owned()
        }
    }

    fn spawn(script: &str) -> Running {
        spawn_in(script, None)
    }

    /// 同 [`spawn`]，子进程从 `cwd` 开始。
    fn spawn_in(script: &str, cwd: Option<PathBuf>) -> Running {
        let gate = WakeupGate::default();
        let (wtx, wakeups) = mpsc::channel();
        let (ntx, notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            cwd,
            ..Default::default()
        };
        let core = FakeCore::default();
        let output = core.output.clone();
        let calls = core.calls.clone();
        let modes = core.modes.clone();
        let clear = core.clear.clone();
        let pane = Pane::spawn(Box::new(core), SIZE, options, gate, listener).unwrap();
        Running {
            pane,
            output,
            calls,
            modes,
            clear,
            wakeups,
            notes,
        }
    }

    fn wait_exit(notes: &Receiver<Note>) -> Option<ExitStatus> {
        match notes
            .recv_timeout(Duration::from_secs(5))
            .expect("child did not exit")
        {
            Note::Exit(status) => status,
        }
    }

    /// #5：tab 里的子进程忽略 SIGHUP、又不碰 tty 时，关 tab 之后它的 PTY 线程会一直 wait。
    /// 退出 app（`App::exiting` 清空 panes，`main` 返回）不能等这些线程。在子进程里跑：重新
    /// 执行本测试程序，只跑 [`quit_helper_with_a_stuck_tab`]，它返回后进程要马上结束。
    #[test]
    fn quitting_does_not_wait_for_a_child_that_ignores_the_hangup() {
        use std::io::Read;
        use std::process::{Command, Stdio};

        let mut helper = Command::new(std::env::current_exe().unwrap())
            .args([
                "pane::tests::quit_helper_with_a_stuck_tab",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env("SOTTY_TEST_STUCK_TAB", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        let status = loop {
            if let Some(status) = helper.try_wait().unwrap() {
                break Some(status);
            }
            if started.elapsed() > Duration::from_secs(10) {
                let _ = helper.kill();
                let _ = helper.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut out = String::new();
        helper
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        // helper 里的 shell 不会自己退出（sleep 60），收尾时杀掉它的进程组。
        let pid = out
            .split("PID=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|pid| pid.parse::<i32>().ok());
        if let Some(pid) = pid {
            unsafe { libc::killpg(pid, libc::SIGKILL) };
        }
        assert!(pid.is_some(), "helper output: {out:?}");
        assert!(
            status.is_some_and(|s| s.success()),
            "helper took {:?} and ended with {status:?}: {out:?}",
            started.elapsed()
        );
    }

    #[test]
    #[ignore = "只由 quitting_does_not_wait_for_a_child_that_ignores_the_hangup 在子进程里跑"]
    fn quit_helper_with_a_stuck_tab() {
        if std::env::var_os("SOTTY_TEST_STUCK_TAB").is_none() {
            return;
        }
        let run = spawn("trap '' HUP; echo PID=$$ READY; exec sleep 60");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !run.output().contains("READY") {
            assert!(std::time::Instant::now() < deadline, "{:?}", run.output());
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("{}", run.output());
        // 和 `App::exiting` 里的 `self.panes.clear()` 一样。
        drop(run);
    }

    /// 滚轮按模式分流：普通屏幕滚视口（到底就不滚），开了鼠标上报发给程序（Shift 例外），
    /// alt screen 开了 1007 发方向键。
    #[test]
    fn wheel_goes_to_the_viewport_the_program_or_arrow_keys() {
        use crate::fake_core::Call;
        use sotty_core::{
            Modifiers, MouseEventKind, MouseTracking, ViewPoint, Viewport, ViewportScroll,
        };

        let run = spawn("sleep 2");
        let at = ViewPoint { row: 3, col: 5 };
        let take = |run: &Running| std::mem::take(&mut *run.calls.lock().unwrap());

        // 有 scrollback、视口在底部：往上滚 3 行，要重画。
        run.pane.snapshot.borrow_mut().viewport = Viewport {
            display_offset: 0,
            history: 50,
            top: 0,
        };
        assert!(run.pane.wheel(3, at, (40, 50), Modifiers::empty()));
        assert_eq!(take(&run), [Call::Scroll(ViewportScroll::Lines(3))]);
        // 已经在底部还往下滚（惯性滚动的尾巴）：不调内核，不重画。
        assert!(!run.pane.wheel(-3, at, (40, 50), Modifiers::empty()));
        assert!(take(&run).is_empty());

        // 程序开了鼠标上报：滚轮事件发给程序，视口不动。
        run.modes.lock().unwrap().mouse = MouseTracking::Click;
        assert!(!run.pane.wheel(2, at, (40, 50), Modifiers::empty()));
        match take(&run).as_slice() {
            [Call::Mouse(ev)] => {
                assert_eq!(ev.kind, MouseEventKind::Wheel { x: 0, y: 2 });
                assert_eq!((ev.point, ev.pixel), (at, (40, 50)));
            }
            other => panic!("{other:?}"),
        }
        // 按住 Shift：绕过上报，滚视口。
        assert!(run.pane.wheel(2, at, (40, 50), Modifiers::SHIFT));
        assert_eq!(take(&run), [Call::Scroll(ViewportScroll::Lines(2))]);

        // vim：alt screen + 1007，没有鼠标上报：转成方向键，每行一个。
        *run.modes.lock().unwrap() = sotty_core::Modes {
            alt_screen: true,
            alternate_scroll: true,
            ..Default::default()
        };
        assert!(!run.pane.wheel(-2, at, (40, 50), Modifiers::empty()));
        let calls = take(&run);
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|c| matches!(
            c,
            Call::Key(k) if k.logical == sotty_core::Key::Named(sotty_core::NamedKey::ArrowDown)
        )));

        // 复查发现：一次滚动量极大（甚至饱和到 i32::MAX）时，方向键和报告都最多一屏。
        assert!(!run.pane.wheel(10_000, at, (40, 50), Modifiers::empty()));
        assert_eq!(take(&run).len(), usize::from(SIZE.rows));
        run.modes.lock().unwrap().mouse = MouseTracking::Click;
        run.pane.wheel(i32::MIN, at, (40, 50), Modifiers::empty());
        match take(&run).as_slice() {
            [Call::Mouse(ev)] => assert_eq!(
                ev.kind,
                MouseEventKind::Wheel {
                    x: 0,
                    y: -i32::from(SIZE.rows)
                }
            ),
            other => panic!("{other:?}"),
        }
    }

    /// 端到端（真 PTY、sotty-vt）：1007 默认开着，alt screen 里没开鼠标上报的程序（less、man 这类）
    /// 往上滚一格收到上箭头。程序关掉回显、按字节读，收到的字节以十六进制写进文件，写完改标题。
    #[test]
    fn wheel_sends_arrows_to_alt_screen_programs_by_default() {
        use sotty_core::{Modifiers, ViewPoint};

        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, _notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let out = tempfile::tempdir().unwrap();
        let script = r#"
            stty -icanon -echo min 1
            printf '\033[?1049hfull screen\033]2;alt\007'
            dd bs=1 count=3 2>/dev/null | od -An -tx1 > "$1/wheel"
            printf '\033]2;done\007'
            sleep 30
        "#;
        let options = SpawnOptions {
            shell: Some((
                "/bin/sh".into(),
                vec![
                    "-c".into(),
                    script.into(),
                    "sh".into(),
                    out.path().display().to_string(),
                ],
            )),
            ..Default::default()
        };
        let core = Box::new(sotty_vt::Terminal::new(config));
        let pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        let wait_title = |title: &str| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while pane.core().lock().title() != title {
                assert!(
                    std::time::Instant::now() < deadline,
                    "never reached {title:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait_title("alt");
        let at = ViewPoint { row: 3, col: 5 };
        assert!(!pane.wheel(1, at, (40, 50), Modifiers::empty()));
        wait_title("done");
        let text = std::fs::read_to_string(out.path().join("wheel")).unwrap();
        assert_eq!(
            text.split_whitespace().collect::<Vec<_>>(),
            ["1b", "5b", "41"]
        );
    }

    /// 手势经 Pane 交给内核：拖动是 Arm → Update，双击直接 Start(Word)；开了鼠标
    /// 上报时按下、拖动、松开都按坐标、像素、修饰键发给程序，不碰选区。
    #[test]
    fn mouse_gestures_reach_the_core_as_selections_or_reports() {
        use crate::fake_core::Call;
        use crate::mouse::Pointer;
        use sotty_core::{
            Modifiers, MouseButton, MouseEventKind, MouseTracking, SelectOp, SelectionKind,
            ViewPoint,
        };

        let run = spawn("sleep 2");
        let take = |run: &Running| std::mem::take(&mut *run.calls.lock().unwrap());
        let p = |row, col| ViewPoint { row, col };
        let none = Modifiers::empty();
        let mut ptr = Pointer::default();
        let modes = || *run.modes.lock().unwrap();

        let outs = ptr.press(MouseButton::Left, p(0, 2), none, &modes(), false, 1);
        assert!(run.pane.apply_mouse(&outs, p(0, 2), (20, 5), none));
        let outs = ptr.moved(p(0, 7), &modes());
        assert!(run.pane.apply_mouse(&outs, p(0, 7), (70, 5), none));
        ptr.release(MouseButton::Left);
        assert_eq!(
            take(&run),
            [
                Call::Select(SelectOp::Arm {
                    point: p(0, 2),
                    kind: SelectionKind::Char
                }),
                Call::Select(SelectOp::Update { point: p(0, 7) }),
            ]
        );

        let outs = ptr.press(MouseButton::Left, p(0, 2), none, &modes(), true, 2);
        run.pane.apply_mouse(&outs, p(0, 2), (20, 5), none);
        ptr.release(MouseButton::Left);
        assert_eq!(
            take(&run),
            [Call::Select(SelectOp::Start {
                point: p(0, 2),
                kind: SelectionKind::Word
            })]
        );

        // htop 之类：开了 1002，按下、拖动、松开都发给程序。
        run.modes.lock().unwrap().mouse = MouseTracking::Drag;
        let ctrl = Modifiers::CTRL;
        let outs = ptr.press(MouseButton::Left, p(3, 4), ctrl, &modes(), false, 1);
        assert!(!run.pane.apply_mouse(&outs, p(3, 4), (40, 60), ctrl));
        let outs = ptr.moved(p(3, 5), &modes());
        run.pane.apply_mouse(&outs, p(3, 5), (50, 60), ctrl);
        let outs = ptr.release(MouseButton::Left);
        run.pane.apply_mouse(&outs, p(3, 5), (50, 60), ctrl);
        let calls = take(&run);
        let kinds: Vec<_> = calls
            .iter()
            .map(|c| match c {
                Call::Mouse(ev) => {
                    assert_eq!(ev.mods, ctrl);
                    (ev.kind, ev.point, ev.pixel)
                }
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                (MouseEventKind::Press(MouseButton::Left), p(3, 4), (40, 60)),
                (
                    MouseEventKind::Move {
                        button: Some(MouseButton::Left)
                    },
                    p(3, 5),
                    (50, 60)
                ),
                (
                    MouseEventKind::Release(MouseButton::Left),
                    p(3, 5),
                    (50, 60)
                ),
            ]
        );
    }

    #[test]
    fn key_and_ime_text_reach_child_with_sotty_env() {
        let script = r#"read -r a; read -r b; printf "got:%s|%s|%s" "$a" "$b" "$TERM_PROGRAM""#;
        let run = spawn(script);
        let key = KeyEvent {
            logical: Key::Char('h'),
            unmodified: Key::Char('h'),
            base_layout: Some('h'),
            location: KeyLocation::Standard,
            state: KeyState::Press,
            mods: Modifiers::empty(),
            text: Some("hi\n".into()),
        };
        assert!(run.pane.key(&key));
        assert!(run.pane.commit_text("中文\n"));
        wait_exit(&run.notes);
        let out = run.output();
        assert!(out.contains("got:hi|中文|Sotty"), "output: {out:?}");
    }

    #[test]
    fn resize_updates_core_then_child() {
        let mut run = spawn("sleep 0.3; stty size");
        run.pane.resize(GridSize {
            cols: 100,
            rows: 40,
            ..SIZE
        });
        wait_exit(&run.notes);
        assert!(
            run.output().contains("40 100"),
            "output: {:?}",
            run.output()
        );
    }

    /// ⌘K：内核清在提示符上时，FF 在之后敲的键之前到子进程；清在别处、或者没清（alt
    /// screen），什么也不写。子进程关掉回显、按字节读，把收到的前两个字节以十六进制打回来。
    #[test]
    fn clearing_at_the_prompt_sends_form_feed_before_later_keys() {
        for (outcome, expected) in [
            (ClearOutcome::ClearedAtPrompt, "0c 78"),
            (ClearOutcome::Cleared, "78 79"),
            (ClearOutcome::Ignored, "78 79"),
        ] {
            let run = spawn(
                "stty -icanon -echo min 1; echo ready; \
                 dd bs=1 count=2 2>/dev/null | od -An -tx1",
            );
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !run.output().contains("ready") {
                assert!(
                    std::time::Instant::now() < deadline,
                    "child never got ready"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            *run.clear.lock().unwrap() = Some(outcome);
            assert_eq!(run.pane.clear_to_start(), outcome);
            run.pane.paste("xy");
            wait_exit(&run.notes);
            // od 按列对齐，空白多少不一定。
            let output = run.output();
            let words: Vec<&str> = output.split_whitespace().collect();
            assert_eq!(words.join(" "), format!("ready {expected}"), "{outcome:?}");
        }
    }

    /// 超出内核上限的尺寸：内核收到的、子进程从 TIOCGWINSZ 读到的，都是夹过的同一个值。
    #[test]
    fn oversized_resize_is_clamped_for_core_and_child_alike() {
        use crate::fake_core::Call;
        use sotty_core::{MAX_COLS, MAX_ROWS};

        let mut run = spawn("sleep 0.3; stty size");
        run.pane.resize(GridSize {
            cols: u16::MAX,
            rows: 5000,
            ..SIZE
        });
        let clamped = GridSize {
            cols: MAX_COLS,
            rows: MAX_ROWS,
            ..SIZE
        };
        assert!(run.calls.lock().unwrap().contains(&Call::Resize(clamped)));
        wait_exit(&run.notes);
        let expected = format!("{MAX_ROWS} {MAX_COLS}");
        assert!(
            run.output().contains(&expected),
            "output: {:?}",
            run.output()
        );
    }

    /// 换调色板产生的应答马上送到子进程：子进程在等输入、自己不输出，不发 FlushReplies 的话
    /// 应答要等到它下一次输出才写，这里就永远等不到。
    #[test]
    fn palette_replies_reach_the_child_right_away() {
        let run = spawn("read line; printf 'got:%s' \"$line\"");
        run.pane.set_palette(&sotty_core::Palette::xterm());
        wait_exit(&run.notes);
        assert!(
            run.output().contains("got:palette-set"),
            "output: {:?}",
            run.output()
        );
    }

    /// 真 PTY：shell 等输入时不算在跑；开着作业控制的 shell 把前台交给 sleep 之后，算在跑，
    /// 名字是 sleep。
    #[test]
    fn running_process_is_whatever_holds_the_foreground_besides_the_shell() {
        let idle = spawn("set -m; read x");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(idle.pane.running_process(), None);

        let busy = spawn("set -m; sleep 5; true");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        // 子 shell fork 之后、exec sleep 之前，前台进程的名字还是 sh：等到名字变成 sleep，
        // 不能拿到第一个名字就停（全量并行跑时失败过，拿到的是 "sh"）。
        let mut last = None;
        while last.as_deref() != Some("sleep") {
            assert!(
                std::time::Instant::now() < deadline,
                "sleep never took the foreground (last seen: {last:?})"
            );
            std::thread::sleep(Duration::from_millis(20));
            last = busy.pane.running_process();
        }
    }

    /// 复查发现的阻塞：macOS 默认 shell 由 login 启动，pane 的子进程是 login。空闲的 zsh 之前
    /// 被判成在跑。这里走默认 shell（SpawnOptions 不填 shell），不开窗口。
    #[test]
    #[cfg(target_os = "macos")]
    fn default_login_shell_is_idle_until_a_command_runs() {
        // 只在用户的登录 shell 是 zsh 时跑：别的 shell 不认 ZDOTDIR，会读用户自己的 rc
        // （复查发现，bash 时还写了 ~/.bash_history）。
        let shell = std::env::var("SHELL").unwrap_or_default();
        if !shell.ends_with("/zsh") {
            eprintln!(
                "skipped: the login shell is {shell:?}, not zsh (ZDOTDIR would not keep its rc out)"
            );
            return;
        }
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, _notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let core = FakeCore::default();
        let output = core.output.clone();
        // 不读用户的 rc：rc 在第一次输出之后可能还在跑命令（p10k instant prompt、自动启动
        // tmux），会让判断出错。login 会把 HOME 改回用户的真实目录，所以隔离只靠 ZDOTDIR：login
        // 带 -p，环境变量会保留，仍然走 login 包装那条路径。
        // 历史：环境里给的 HISTFILE 会被 /etc/zshrc 改成 `${ZDOTDIR:-$HOME}/.zsh_history`（也在
        // 这个临时目录下）；这里的 rc 在它之后读，unset 掉，测试敲的命令不进任何历史文件。
        let zdotdir = tempfile::tempdir().unwrap();
        // 读的是这里的 rc（只打印一个标记），说明没读用户的。
        std::fs::write(
            zdotdir.path().join(".zshrc"),
            "unset HISTFILE\nprint sotty-zdotdir-rc\n",
        )
        .unwrap();
        let ptys = pty_io::PtyTracker::default();
        let options = SpawnOptions {
            env: vec![("ZDOTDIR".to_owned(), zdotdir.path().display().to_string())],
            ptys: ptys.clone(),
            ..SpawnOptions::default()
        };
        let pane = Pane::spawn(Box::new(core), SIZE, options, gate, listener).unwrap();
        let wait_for = |what: &str, limit: Duration, ok: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + limit;
            while !ok() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for {what}"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        // 等 shell 起来、读完这里的 rc、拿到前台。
        wait_for("the shell's prompt", Duration::from_secs(15), &|| {
            String::from_utf8_lossy(&output.lock().unwrap()).contains("sotty-zdotdir-rc")
                && pane.foreground_pgid().is_some()
        });
        // 标记打出来以后 shell 还要一会儿才回到等输入的状态，负载高时更久：轮询到连续几次
        // 都是空闲为止，最多 5 s（之前固定等 500 ms，负载 100 多时偶尔不够）。
        let idle_streak = std::cell::Cell::new(0);
        wait_for("the shell to settle idle", Duration::from_secs(5), &|| {
            if pane.is_running() {
                idle_streak.set(0);
            } else {
                idle_streak.set(idle_streak.get() + 1);
            }
            idle_streak.get() >= 5
        });
        assert_eq!(pane.running_process(), None);
        // 敲一条前台命令：算在跑。
        assert!(pane.commit_text("sleep 5\r"));
        wait_for(
            "sleep to take the foreground",
            Duration::from_secs(15),
            // 同上：fork 之后、exec 之前名字还是 zsh，等到是 sleep 为止。
            &|| pane.running_process().as_deref() == Some("sleep"),
        );
        assert!(pane.is_running());
        // 等 login 和 zsh 挂断、收完尸：测试进程可能紧接着退出，PTY 线程一没，晚出生的 shell
        // 就留成孤儿（[`crate::session::Session::shutdown`]）。
        drop(pane);
        let left = ptys.wait(std::time::Instant::now() + Duration::from_secs(5));
        assert_eq!(left, 0, "the login shell was not reaped");
    }

    struct NullSink;

    impl crate::ipc::IpcSink for NullSink {
        fn agent_event(&self, _event: sotty_ipc::AgentEvent) {}
        fn agent_report(&self, _report: sotty_ipc::AgentReport) {}
        fn session_list(&self, _reveal: bool) -> Option<Vec<sotty_ipc::SessionInfo>> {
            None
        }
    }

    /// 真实 app 路径上开着的 fd 不漏给 shell：IPC 的 socket 和锁文件、GPU 和字体（Metal 的
    /// shader 缓存文件不带 CLOEXEC，修之前以读写方式漏进每个 shell）、配置监视。子进程用 lsof
    /// 列自己的 fd，只能有 0、1、2。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_shell_gets_no_fds_from_the_app() {
        use notify::Watcher;

        let run_dir = tempfile::tempdir().unwrap();
        let _ipc = crate::ipc::start_in(
            run_dir.path(),
            std::process::id(),
            crate::ipc::Tokens::default(),
            NullSink,
        )
        .unwrap();
        let ctx = sotty_render::GpuContext::new().unwrap();
        let mut renderer = sotty_render::Renderer::new_offscreen(
            ctx,
            (400, 200),
            2.0,
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let _ = renderer.begin_frame().present();
        let watched = tempfile::tempdir().unwrap();
        let mut watcher = notify::recommended_watcher(|_| {}).unwrap();
        watcher
            .watch(watched.path(), notify::RecursiveMode::NonRecursive)
            .unwrap();

        // 后面跟一条命令，sh 就不会直接 exec lsof，列的是 shell 自己的 fd。
        let run = spawn("/usr/sbin/lsof -n -P -p $$ 2>&1; true");
        wait_exit(&run.notes);
        let output = run.output();
        let fds: Vec<u32> = output
            .lines()
            .skip(1)
            .filter_map(|line| line.split_whitespace().nth(3))
            .filter_map(|fd| {
                fd.trim_end_matches(|c: char| !c.is_ascii_digit())
                    .parse()
                    .ok()
            })
            .collect();
        assert_eq!(fds, [0, 1, 2], "{output}");
    }

    #[test]
    fn wakeups_are_coalesced_until_main_thread_resets() {
        let run = spawn("printf a; sleep 0.1; printf b; sleep 0.1; printf c");
        run.wakeups
            .recv_timeout(Duration::from_secs(5))
            .expect("first wakeup");
        wait_exit(&run.notes);
        assert_eq!(run.output(), "abc");
        // 主线程没 reset 之前，后面两次输出不应该再触发唤醒。
        assert!(run.wakeups.try_recv().is_err());
    }

    type MakeCore = fn(&sotty_core::TermConfig) -> Box<dyn TerminalCore>;

    /// 要跑端到端测试的内核：默认的 sotty-vt，开了 `alacritty` feature 时再加上 alacritty 作对照。
    fn backends() -> Vec<(&'static str, MakeCore)> {
        #[cfg_attr(not(feature = "alacritty"), allow(unused_mut))]
        let mut out: Vec<(&'static str, MakeCore)> =
            vec![("sotty-vt", |c| Box::new(sotty_vt::Terminal::new(c.clone())))];
        #[cfg(feature = "alacritty")]
        out.push(("alacritty", |c| {
            Box::new(sotty_term::alacritty::AlacrittyTerminal::new(c))
        }));
        out
    }

    /// 在每个后端上跑一遍 `body`：每个后端各自放在期限里（离屏画图等 GPU、等子进程都可能
    /// 一直不返回），超时消息带后端名；一个后端失败了，别的照样跑完，最后一起报。
    fn on_each_backend(body: fn(&'static str, MakeCore)) {
        let mut failures = Vec::new();
        for (name, make) in backends() {
            let run = std::panic::catch_unwind(|| {
                crate::test_util::with_deadline(name, crate::test_util::GPU_DEADLINE, move || {
                    body(name, make)
                })
            });
            if let Err(panic) = run {
                // 超时消息本身已经以后端名开头（with_deadline 的 label），不再重复。
                let message = crate::test_util::panic_message(&*panic);
                let prefix = format!("{name}: ");
                failures.push(if message.starts_with(&prefix) {
                    message
                } else {
                    format!("{prefix}{message}")
                });
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn a_failing_backend_does_not_stop_the_others() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static RAN: AtomicUsize = AtomicUsize::new(0);
        let result = std::panic::catch_unwind(|| {
            on_each_backend(|name, _| {
                RAN.fetch_add(1, Ordering::SeqCst);
                assert_ne!(name, "sotty-vt", "fails on purpose");
            })
        });
        let message = crate::test_util::panic_message(&*result.expect_err("sotty-vt failed"));
        assert!(message.contains("sotty-vt: "), "{message}");
        assert_eq!(
            RAN.load(Ordering::SeqCst),
            backends().len(),
            "every backend ran"
        );
    }

    #[test]
    fn typed_keys_round_trip_through_each_backend() {
        on_each_backend(typed_keys_round_trip);
    }

    #[test]
    fn snapshot_has_new_size_right_after_resize_without_output() {
        on_each_backend(resized_snapshot);
    }

    #[test]
    fn link_lookup_follows_scrolled_content() {
        on_each_backend(link_lookup_after_scroll);
    }

    /// 端到端：按键经内核编码进 shell，shell 的输出再经内核进入快照，最后离屏画出来。
    fn typed_keys_round_trip(name: &str, make: MakeCore) {
        use sotty_core::{NamedKey, TermConfig};

        let config = TermConfig {
            size: SIZE,
            ..crate::setup::term_config(
                SIZE,
                Default::default(),
                sotty_render::theme::Theme::dark().palette(),
                env!("CARGO_PKG_VERSION"),
            )
        };
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let options = SpawnOptions {
            shell: Some((
                "/bin/sh".into(),
                vec!["-c".into(), r#"read -r x; printf "[%s]" "$x""#.into()],
            )),
            ..Default::default()
        };
        let mut pane = Pane::spawn(make(&config), SIZE, options, gate, listener).unwrap();

        let key = |logical: Key, text: &str| KeyEvent {
            logical,
            unmodified: logical,
            base_layout: None,
            location: KeyLocation::Standard,
            state: KeyState::Press,
            mods: Modifiers::empty(),
            text: Some(text.into()),
        };
        assert!(pane.key(&key(Key::Char('h'), "h")));
        assert!(pane.commit_text("中"));
        assert!(pane.key(&key(Key::Named(NamedKey::Enter), "\r")));
        wait_exit(&notes);

        let screen: Vec<String> = pane
            .refresh_snapshot()
            .rows
            .iter()
            .map(|row| row.cells.iter().map(|c| c.ch).collect::<String>())
            .collect();
        // 宽字符后面跟一个占位格，所以只检查两段。
        assert!(
            screen
                .iter()
                .any(|line| line.contains("[h") && line.contains("中")),
            "{name}: screen: {screen:#?}"
        );

        // app 侧的渲染接法：离屏画一帧（不开窗口），确认能出帧、damage 被渲染端清掉、
        // 画面不是纯色。像素细节由 sotty-render 自己的离屏测试覆盖。
        let ctx = sotty_render::GpuContext::new().unwrap();
        let mut renderer = sotty_render::Renderer::new_offscreen(
            ctx,
            (800, 400),
            2.0,
            crate::setup::render_config(&crate::config::Config::default()),
            Arc::new(|| {}),
        )
        .unwrap();
        let mut presented = false;
        for _ in 0..200 {
            let rect = renderer.window_rect();
            let mut frame = renderer.begin_frame();
            pane.draw(&mut frame, rect, |_| true, true);
            match frame.present() {
                sotty_render::FrameOutcome::Presented(_) => {
                    presented = true;
                    break;
                }
                // 字形还在 worker 里，等一下再画。
                sotty_render::FrameOutcome::NeedsRedraw(_) => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                sotty_render::FrameOutcome::Skipped(reason) => panic!("frame skipped: {reason:?}"),
            }
        }
        assert!(presented, "{name}: renderer never presented");
        assert!(pane.snapshot().damage.is_empty());
        let (_, _, pixels) = renderer.read_offscreen().unwrap();
        let colors: std::collections::HashSet<_> =
            pixels.chunks(4).map(|p| [p[0], p[1], p[2]]).collect();
        assert!(
            colors.len() > 2,
            "frame looks blank: {} colors",
            colors.len()
        );
    }

    /// SGR 5 的接法：`draw` 把文字闪烁的相位交给 view（灭的时候闪烁的字不画，画面要变），
    /// 画完以后 `has_blinking_text` 报告屏上有闪烁的字，app 据此定时醒来。离屏画，不开窗口。
    #[test]
    fn blinking_text_follows_the_phase_given_to_draw() {
        crate::test_util::with_deadline("sgr 5", crate::test_util::GPU_DEADLINE, || {
            let config = crate::setup::term_config(
                SIZE,
                Default::default(),
                sotty_render::theme::Theme::dark().palette(),
                env!("CARGO_PKG_VERSION"),
            );
            let spawn_printing = |script: &str| {
                let gate = WakeupGate::default();
                let (wtx, _wakeups) = mpsc::channel();
                let (ntx, notes) = mpsc::channel();
                let listener = Listener {
                    gate: gate.clone(),
                    wakeups: wtx,
                    notes: ntx,
                };
                let options = SpawnOptions {
                    shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
                    ..Default::default()
                };
                let core = Box::new(sotty_vt::Terminal::new(config.clone()));
                let pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
                wait_exit(&notes);
                pane
            };
            let mut pane = spawn_printing("printf '\\033[5mBLINK\\033[0m plain'");
            let mut plain = spawn_printing("printf 'plain'");

            let ctx = sotty_render::GpuContext::new().unwrap();
            let mut renderer = sotty_render::Renderer::new_offscreen(
                ctx,
                (800, 400),
                2.0,
                crate::setup::render_config(&crate::config::Config::default()),
                Arc::new(|| {}),
            )
            .unwrap();
            let mut draw = |pane: &mut Pane, text_on: bool| {
                for _ in 0..200 {
                    let rect = renderer.window_rect();
                    let mut frame = renderer.begin_frame();
                    pane.draw(&mut frame, rect, |_| true, text_on);
                    match frame.present() {
                        sotty_render::FrameOutcome::Presented(_) => {
                            return renderer.read_offscreen().unwrap().2;
                        }
                        sotty_render::FrameOutcome::NeedsRedraw(_) => {
                            std::thread::sleep(Duration::from_millis(10))
                        }
                        sotty_render::FrameOutcome::Skipped(reason) => {
                            panic!("frame skipped: {reason:?}")
                        }
                    }
                }
                panic!("renderer never presented");
            };
            let lit = draw(&mut pane, true);
            assert!(pane.view.has_blinking_text());
            // 复查：app 画完以后据此决定要不要为文字闪烁醒来。有闪烁字的 pane 要醒，没有的
            // pane、没有活动 pane 都不醒（否则一直空转）。
            assert!(text_blinking(Some(&pane)));
            draw(&mut plain, true);
            assert!(!text_blinking(Some(&plain)));
            assert!(!text_blinking(None));
            let hidden = draw(&mut pane, false);
            assert_ne!(lit, hidden, "the blinking text was not hidden");
            // 灭的时候字藏起来了，但还算有闪烁的字，app 才会醒来把它画亮。
            assert!(pane.view.has_blinking_text());
            assert_eq!(draw(&mut pane, true), lit);
        });
    }

    /// 基准（sotty-f6 排的第 4 项）：拖动窗口边缘时 app 同步 resize 所有 pane（app.rs 的
    /// Resized 分支）。10 个 tab，每个 scrollback 写到默认上限，量一次 resize 全部 10 个
    /// 内核要多久。只量内核的 resize（Pane::resize 另外只往 PTY 线程发一条消息）。sotty-vt 现在
    /// 改列数只截断、不 reflow（pagelist.rs 的 resize），开 `alacritty` feature 时同样量一遍
    /// alacritty（会 reflow）作对照。
    /// 跑法：`cargo test --release -p sotty-appcore --features sotty-appcore/alacritty bench_resize -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn bench_resize_ten_full_tabs() {
        let size = |cols, rows| GridSize { cols, rows, ..SIZE };
        // 带颜色的 100 列行，接近日常输出（ls、编译日志）。
        let mut chunk = Vec::new();
        for i in 0..1000 {
            chunk.extend_from_slice(
                format!(
                    "\x1b[32m{i:06}\x1b[0m {}\x1b[1;34m{}\x1b[0m\r\n",
                    "x".repeat(70),
                    "y".repeat(23)
                )
                .as_bytes(),
            );
        }
        for (name, make) in backends() {
            let config = crate::setup::term_config(
                size(120, 40),
                Default::default(),
                sotty_render::theme::Theme::dark().palette(),
                env!("CARGO_PKG_VERSION"),
            );
            let now = std::time::Instant::now();
            let mut cores: Vec<Box<dyn TerminalCore>> = (0..10)
                .map(|_| {
                    let mut t = make(&config);
                    let mut snap = RenderSnapshot::default();
                    let mut last = 0;
                    // 写到 scrollback 不再增长（到了上限，开始淘汰）。按字节淘汰时行数会上下
                    // 波动，所以看"不再比上一轮多"，不能等它完全不变。
                    for _ in 0..1000 {
                        for _ in 0..20 {
                            t.advance(&chunk, now);
                        }
                        t.snapshot(&mut snap);
                        let history = snap.viewport.history;
                        if history <= last {
                            break;
                        }
                        last = history;
                    }
                    t
                })
                .collect();
            let history = |cores: &mut Vec<Box<dyn TerminalCore>>| {
                let mut snap = RenderSnapshot::default();
                cores[0].snapshot(&mut snap);
                snap.viewport.history
            };
            eprintln!(
                "[{name}] scrollback per tab: {} rows (filled in {:.1} s)",
                history(&mut cores),
                now.elapsed().as_secs_f64()
            );

            let mut current = size(120, 40);
            let mut step = |cores: &mut Vec<Box<dyn TerminalCore>>, to: GridSize, label: &str| {
                let t0 = std::time::Instant::now();
                let mut each = Vec::new();
                for core in cores.iter_mut() {
                    let t = std::time::Instant::now();
                    core.resize(to);
                    each.push(t.elapsed());
                }
                let total = t0.elapsed();
                each.sort();
                // 顺便报 scrollback 行数：reflow 的话，变窄时长行折行、行数变多。
                eprintln!(
                    "[{name}] {label:<22} {}x{} -> {}x{}: all 10 {:>8.2} ms, per tab median {:>7.2} ms, max {:>7.2} ms, history {} rows",
                    current.cols,
                    current.rows,
                    to.cols,
                    to.rows,
                    total.as_secs_f64() * 1e3,
                    each[5].as_secs_f64() * 1e3,
                    each[9].as_secs_f64() * 1e3,
                    history(cores),
                );
                current = to;
                total
            };
            step(&mut cores, size(120, 39), "rows only");
            step(&mut cores, size(120, 40), "rows only");
            step(&mut cores, size(119, 40), "one column narrower");
            step(&mut cores, size(80, 40), "narrower, lines wrap");
            step(&mut cores, size(120, 40), "wider, lines unwrap");
            // 拖动：连续 20 次每次窄一列，看每一步。
            let mut drag = Vec::new();
            for cols in (100..120).rev() {
                drag.push(step(&mut cores, size(cols, 40), "drag step"));
            }
            drag.sort();
            eprintln!(
                "[{name}] drag 20 steps: median {:.2} ms, max {:.2} ms (all 10 tabs per step)",
                drag[10].as_secs_f64() * 1e3,
                drag[19].as_secs_f64() * 1e3,
            );
        }
    }

    /// review #3：resize 之后，不等子进程输出，下一份快照就是新尺寸。
    fn resized_snapshot(name: &str, make: MakeCore) {
        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, _notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), "sleep 5".into()])),
            ..Default::default()
        };
        let mut pane = Pane::spawn(make(&config), SIZE, options, gate, listener).unwrap();
        let snap = pane.refresh_snapshot();
        assert_eq!((snap.cols, snap.rows_count), (80, 24), "{name}");
        drop(snap);

        pane.resize(GridSize {
            cols: 100,
            rows: 40,
            ..SIZE
        });
        let snap = pane.refresh_snapshot();
        assert_eq!((snap.cols, snap.rows_count), (100, 40), "{name}");
    }

    /// 安全修复：点击时要按当前内容找链接。链接滚出视口之后，同一个格子上就不该再有它。
    fn link_lookup_after_scroll(name: &str, make: MakeCore) {
        use sotty_core::ViewPoint;

        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        // 第一行是一个显示成 https、实际指向 file: 的链接；读到一行输入后再滚 30 行。
        let script = r"printf '\033]8;;file:///tmp/x.command\033\\https://example.com\033]8;;\033\\\n'; read -r x; i=0; while [ $i -lt 30 ]; do echo; i=$((i+1)); done";
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        };
        let pane = Pane::spawn(make(&config), SIZE, options, gate, listener).unwrap();
        let origin = ViewPoint { row: 0, col: 0 };

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let link = loop {
            if let Some(link) = pane.link_at(origin) {
                break link;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{name}: link never appeared"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(link.target(), "file:///tmp/x.command", "{name}");

        assert!(pane.commit_text("\n"));
        wait_exit(&notes);
        assert_eq!(pane.link_at(origin), None, "{name}: link scrolled away");
    }

    /// 视口滚进压着的历史，取快照时解开了页：只发一次 `PtyMsg::Activity`。计数要在写完快照
    /// 以后读，不然解页的那次变化留到下一次取快照才看到，多发一次。计数没变就不发。
    #[test]
    fn scrolling_into_packed_history_sends_activity_once() {
        use sotty_core::{CompressStep, ViewportScroll};

        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, _notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        // 子进程不输出，计数只随这里的操作变。
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), "sleep 30".into()])),
            ..Default::default()
        };
        let core = Box::new(sotty_vt::Terminal::new(config));
        let mut pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        {
            let mut core = pane.core.lock();
            let mut text = Vec::new();
            for i in 0..5000 {
                text.extend_from_slice(format!("line {i}\r\n").as_bytes());
            }
            core.advance(&text, std::time::Instant::now());
            while core.compress_step() == CompressStep::Pending {}
        }
        pane.refresh_snapshot();
        let sent = pane.activity_sent.get();

        pane.core.lock().scroll_viewport(ViewportScroll::Top);
        let scrolled = pane.core.lock().compression_activity();
        pane.refresh_snapshot();
        assert!(
            pane.core.lock().compression_activity() > scrolled,
            "取快照时没有解开页，测不到读计数的时机"
        );
        assert_eq!(pane.activity_sent.get(), sent + 1);
        pane.refresh_snapshot();
        assert_eq!(pane.activity_sent.get(), sent + 1, "计数没变也发了");
    }

    /// 端到端：真内核里输出 100 行，滚轮往上滚视口真的离开底部，滚回去又回到底部；到顶以后
    /// 再往上滚不再要求重画。
    #[test]
    fn wheel_scrolls_back_through_real_scrollback() {
        on_each_backend(|_, make| wheel_scrolls_back_through_real_scrollback_on(make));
    }

    fn wheel_scrolls_back_through_real_scrollback_on(make: MakeCore) {
        use sotty_core::{Modifiers, ViewPoint};

        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let script = "i=0; while [ $i -lt 100 ]; do echo line $i; i=$((i+1)); done";
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        };
        let core = make(&config);
        let mut pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        wait_exit(&notes);
        let at = ViewPoint { row: 0, col: 0 };
        let none = Modifiers::empty();

        let history = pane.refresh_snapshot().viewport.history;
        assert!(history >= 70, "{history}");
        assert!(pane.wheel(3, at, (0, 0), none));
        assert_eq!(pane.refresh_snapshot().viewport.display_offset, 3);
        assert!(pane.wheel(-3, at, (0, 0), none));
        assert_eq!(pane.refresh_snapshot().viewport.display_offset, 0);
        // 一直滚到顶：之后的惯性滚动不动、不重画。
        assert!(pane.wheel(10_000, at, (0, 0), none));
        assert_eq!(pane.refresh_snapshot().viewport.display_offset, history);
        assert!(!pane.wheel(3, at, (0, 0), none));

        // 滚动条用的就是这份快照：有 scrollback 时有滑块，滚到顶时贴着轨道顶部。
        let area = sotty_render::ui::Rect::new(0.0, 0.0, 640.0, 384.0);
        let snap = pane.refresh_snapshot();
        let g = crate::scrollbar::geometry(area, snap.viewport, snap.rows_count, false)
            .expect("scrollbar with history");
        assert_eq!(g.thumb.y, g.track.y);
    }

    /// 端到端：拖选途中滚轮往前（往新的内容）滚 3 行，指针没动，选区延伸到滚进来的行
    /// （`Pointer::scrolled` 的 Update 按滚动以后的视口算）；起点还在按下的那行。
    #[test]
    fn a_drag_selection_follows_the_wheel_forward() {
        on_each_backend(|name, make| {
            // 先往回滚 10 行，往前才有得滚。视口顶行原来是 line k，往前滚 3 行以后是 line k+3：
            // 选区从 line k 的第 0 列到 line k+3 的第 5 列。
            let text = drag_and_wheel(name, make, 10, -3);
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(lines.len(), 4, "{name}: {text:?}");
            let first: u32 = lines[0]
                .strip_prefix("line ")
                .and_then(|n| n.parse().ok())
                .unwrap_or_else(|| panic!("{name}: {text:?}"));
            let last = format!("line {}", first + 3);
            assert_eq!(
                lines[1..],
                [
                    format!("line {}", first + 1).as_str(),
                    &format!("line {}", first + 2),
                    &last[..6]
                ],
                "{name}"
            );
        });
    }

    /// 同上，往回滚进 scrollback：端点在起点前面，两头的格子都算进选区。
    #[test]
    fn a_drag_selection_follows_the_wheel_into_scrollback() {
        on_each_backend(|name, make| {
            // 视口顶行原来是 line k，往回滚 3 行以后是 line k-3：选区从 line k-3 的第 5 列（数字）
            // 到 line k 的第 0 列。
            let text = drag_and_wheel(name, make, 0, 3);
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(lines.len(), 4, "{name}: {text:?}");
            let first: u32 = lines[0]
                .parse()
                .unwrap_or_else(|_| panic!("{name}: {text:?}"));
            assert_eq!(
                lines[1..],
                [
                    format!("line {}", first + 1).as_str(),
                    &format!("line {}", first + 2),
                    "l"
                ],
                "{name}"
            );
        });
    }

    /// 输出 100 行，先把视口往回滚 `back` 行；在顶行从第 0 列拖到第 5 列，指针不动，滚轮滚
    /// `lines` 行（正数往回看历史），再松开。返回选区的文字。
    fn drag_and_wheel(name: &str, make: MakeCore, back: i32, lines: i32) -> String {
        use sotty_core::{Modifiers, MouseButton, ViewPoint};

        use crate::mouse::Pointer;

        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let script = "i=0; while [ $i -lt 100 ]; do echo line $i; i=$((i+1)); done";
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        };
        let mut pane = Pane::spawn(make(&config), SIZE, options, gate, listener).unwrap();
        wait_exit(&notes);
        pane.refresh_snapshot();

        let p = |row, col| ViewPoint { row, col };
        let none = Modifiers::empty();
        if back != 0 {
            assert!(pane.wheel(back, p(0, 0), (0, 0), none), "{name}");
            pane.refresh_snapshot();
        }
        let modes = Default::default();
        let mut ptr = Pointer::default();
        let outs = ptr.press(MouseButton::Left, p(0, 0), none, &modes, false, 1);
        pane.apply_mouse(&outs, p(0, 0), (0, 0), none);
        let outs = ptr.moved(p(0, 5), &modes);
        pane.apply_mouse(&outs, p(0, 5), (0, 0), none);
        assert!(pane.wheel(lines, p(0, 5), (0, 0), none), "{name}");
        let outs = ptr.scrolled(p(0, 5));
        assert!(pane.apply_mouse(&outs, p(0, 5), (0, 0), none), "{name}");
        ptr.release(MouseButton::Left);
        let text = pane.core().lock().selection_text();
        text.unwrap_or_else(|| panic!("{name}: no selection"))
    }

    /// 全选拿到屏幕加全部 scrollback，视口回到原来的位置。
    #[test]
    fn select_all_covers_the_scrollback_and_keeps_the_viewport() {
        on_each_backend(|_, make| select_all_on(make));
    }

    fn select_all_on(make: MakeCore) {
        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let script = "i=0; while [ $i -lt 100 ]; do echo line$i; i=$((i+1)); done";
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        };
        let mut pane = Pane::spawn(make(&config), SIZE, options, gate, listener).unwrap();
        wait_exit(&notes);
        // 先往上翻一点，全选之后视口要回到这里。
        pane.core()
            .lock()
            .scroll_viewport(sotty_core::ViewportScroll::Lines(10));
        pane.select_all();
        let text = pane.core().lock().selection_text().expect("a selection");
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.is_empty())
            .collect();
        assert_eq!(lines.first(), Some(&"line0"), "{text:?}");
        assert_eq!(lines.last(), Some(&"line99"), "{text:?}");
        assert_eq!(lines.len(), 100, "{text:?}");
        assert_eq!(pane.refresh_snapshot().viewport.display_offset, 10);
    }

    /// 端到端：alt screen 没有 scrollback，滚动条不显示（vim、htop 里）。
    #[test]
    fn scrollbar_hides_on_the_alternate_screen() {
        on_each_backend(|_, make| scrollbar_hides_on_the_alternate_screen_on(make));
    }

    fn scrollbar_hides_on_the_alternate_screen_on(make: MakeCore) {
        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let script =
            "i=0; while [ $i -lt 50 ]; do echo $i; i=$((i+1)); done; printf '\\033[?1049h'";
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        };
        let mut pane = Pane::spawn(make(&config), SIZE, options, gate, listener).unwrap();
        wait_exit(&notes);
        let area = sotty_render::ui::Rect::new(0.0, 0.0, 640.0, 384.0);
        let snap = pane.refresh_snapshot();
        assert_eq!(snap.viewport.history, 0, "{:?}", snap.viewport);
        assert_eq!(
            crate::scrollbar::geometry(area, snap.viewport, snap.rows_count, false),
            None
        );
    }

    /// 端到端：真内核里拖选、双击、三击、Option 块选，选出来的文字就是 selection_text
    /// （Cmd+C 复制的内容）。
    #[test]
    fn mouse_selection_text_matches_on_a_real_core() {
        on_each_backend(|_, make| mouse_selection_text_matches_on_a_real_core_on(make));
    }

    fn mouse_selection_text_matches_on_a_real_core_on(make: MakeCore) {
        use sotty_core::{Modifiers, MouseButton, ViewPoint};

        use crate::mouse::Pointer;

        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let options = SpawnOptions {
            shell: Some((
                "/bin/sh".into(),
                vec!["-c".into(), "printf 'hello world\\nabcdef ghij\\n'".into()],
            )),
            ..Default::default()
        };
        let core = make(&config);
        let mut pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        wait_exit(&notes);
        pane.refresh_snapshot();

        let p = |row, col| ViewPoint { row, col };
        let none = Modifiers::empty();
        let mut ptr = Pointer::default();
        let mut gesture = |pane: &mut Pane, clicks: &[ViewPoint], drag: Option<ViewPoint>, mods| {
            for (i, &at) in clicks.iter().enumerate() {
                let has = pane.refresh_snapshot().selection.is_some();
                let count = i as u8 + 1;
                let outs = ptr.press(MouseButton::Left, at, mods, &Default::default(), has, count);
                pane.apply_mouse(&outs, at, (0, 0), mods);
                if let Some(to) = drag {
                    let outs = ptr.moved(to, &Default::default());
                    pane.apply_mouse(&outs, to, (0, 0), mods);
                }
                ptr.release(MouseButton::Left);
            }
            let core = pane.core().lock();
            let text = core.selection_text();
            // Copy 菜单用 has_selection 判断，要和真的复制出来的东西一致（sotty-vt 自己实现了它，不拼文字）。
            assert_eq!(core.has_selection(), text.is_some());
            text
        };

        // 拖选 "world"。
        assert_eq!(
            gesture(&mut pane, &[p(0, 6)], Some(p(0, 10)), none).as_deref(),
            Some("world")
        );
        // 单击不拖：选区清掉。
        assert_eq!(gesture(&mut pane, &[p(0, 6)], None, none), None);
        // 双击选词，三击选行。
        assert_eq!(
            gesture(&mut pane, &[p(0, 1), p(0, 1)], None, none).as_deref(),
            Some("hello")
        );
        // 整行选区带不带行尾换行是各后端自己的约定（alacritty 带），只比内容。
        assert_eq!(
            gesture(&mut pane, &[p(1, 2), p(1, 2), p(1, 2)], None, none)
                .as_deref()
                .map(|t| t.trim_end_matches('\n')),
            Some("abcdef ghij")
        );
        // 块选：两行的第 1–3 列。
        assert_eq!(
            gesture(&mut pane, &[p(0, 1)], Some(p(1, 3)), Modifiers::ALT).as_deref(),
            Some("ell\nbcd")
        );
        // Shift+点击扩展：先选 "hello"，再 Shift+点击第二行第 3 列。
        gesture(&mut pane, &[p(0, 0)], Some(p(0, 4)), none);
        assert_eq!(
            gesture(&mut pane, &[p(1, 3)], None, Modifiers::SHIFT).as_deref(),
            Some("hello world\nabcd")
        );
    }

    /// paste_risk 在 bracketed paste 开着时放行，前提是内核会过滤文本里的结束标记：否则
    /// 粘贴的内容可以提前结束粘贴、后面的部分被当成按键执行。
    #[test]
    fn bracketed_paste_filters_the_end_marker() {
        on_each_backend(|_, make| bracketed_paste_filters_the_end_marker_on(make));
    }

    fn bracketed_paste_filters_the_end_marker_on(make: MakeCore) {
        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let mut core = make(&config);
        core.advance(b"\x1b[?2004h", std::time::Instant::now());
        assert!(core.modes().bracketed_paste);
        let text = "echo hi\x1b[201~rm -rf x\n";
        assert_eq!(sotty_core::paste_risk(text, true), None);
        let mut out = Vec::new();
        core.encode_paste(text, &mut out);
        let out = String::from_utf8_lossy(&out);
        assert!(out.starts_with("\x1b[200~"), "{out:?}");
        assert!(out.ends_with("\x1b[201~"), "{out:?}");
        assert_eq!(out.matches("\x1b[201~").count(), 1, "{out:?}");
    }

    /// 真内核：超大尺寸 resize 之后，快照的行列数等于夹过的值（PTY 那一侧见
    /// `oversized_resize_is_clamped_for_core_and_child_alike`）。
    #[test]
    fn oversized_resize_reaches_a_real_core_clamped() {
        on_each_backend(|_, make| oversized_resize_reaches_a_real_core_clamped_on(make));
    }

    fn oversized_resize_reaches_a_real_core_clamped_on(make: MakeCore) {
        use sotty_core::{MAX_COLS, MAX_ROWS};

        let config = crate::setup::term_config(
            GridSize {
                cols: 60_000,
                rows: 30_000,
                ..SIZE
            },
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            "1.2.3",
        );
        assert_eq!((config.size.cols, config.size.rows), (MAX_COLS, MAX_ROWS));
        // 版本号是调用方给的 app 的版本，不是 appcore 自己的。
        assert_eq!(config.identity.version, "1.2.3");
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, _notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), "sleep 5".into()])),
            ..Default::default()
        };
        let core = make(&crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        ));
        let mut pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        pane.resize(GridSize {
            cols: u16::MAX,
            rows: u16::MAX,
            ..SIZE
        });
        let snap = pane.refresh_snapshot();
        assert_eq!((snap.cols, snap.rows_count), (MAX_COLS, MAX_ROWS));
    }

    #[test]
    fn tab_badge_follows_the_fused_agent_state_and_done_is_read_once() {
        use sotty_agents::AgentState;

        use crate::tabbar::TabStatus;

        let mut run = spawn("sleep 1");
        let t0 = std::time::Instant::now();
        let now = t0 + Duration::from_secs(60);
        assert_eq!(run.pane.tab_status(now), None);
        run.pane
            .agent
            .on_report(Some(AgentState::Working), None, t0);
        assert_eq!(run.pane.tab_status(now), Some(TabStatus::Working));
        run.pane
            .agent
            .on_report(Some(AgentState::Blocked(None)), None, t0);
        assert_eq!(run.pane.tab_status(now), Some(TabStatus::Blocked(None)));
        // 原因带到 tab 上（tooltip 分三种）。
        let permission = Some(sotty_agents::BlockedReason::Permission);
        run.pane
            .agent
            .on_report(Some(AgentState::Blocked(permission)), None, t0);
        assert_eq!(
            run.pane.tab_status(now),
            Some(TabStatus::Blocked(permission))
        );
        run.pane.agent.on_report(Some(AgentState::Idle), None, t0);
        assert_eq!(run.pane.tab_status(now), None, "idle shows nothing");

        run.pane.agent.on_report(Some(AgentState::Done), None, t0);
        assert_eq!(run.pane.tab_status(now), Some(TabStatus::Done));
        run.pane.mark_seen(now);
        assert_eq!(run.pane.tab_status(now), Some(TabStatus::DoneSeen), "seen");
        // 下一轮又做完了：新的一次 done 要重新提醒。
        let t1 = t0 + Duration::from_secs(5);
        run.pane.agent.on_report(Some(AgentState::Done), None, t1);
        assert_eq!(run.pane.tab_status(now), Some(TabStatus::Done));
        // 看过的勾留到下一轮开始，或者状态被清掉。
        run.pane.mark_seen(now);
        let t2 = t1 + Duration::from_secs(5);
        run.pane
            .agent
            .on_report(Some(AgentState::Working), None, t2);
        assert_eq!(run.pane.tab_status(now), Some(TabStatus::Working));
        run.pane.agent.on_report(Some(AgentState::Done), None, t2);
        run.pane.mark_seen(now);
        run.pane.agent.on_report(Some(AgentState::Idle), None, t2);
        assert_eq!(run.pane.tab_status(now), None, "cleared");

        // agent 结束（shell 重新显示提示符）：看过的勾不留；没看过的 done 照规则 4 留着，
        // 之后看过了也不显示勾；agent 结束以后又来的 done 照常提醒。
        let t3 = t2 + Duration::from_secs(5);
        run.pane.agent.on_report(Some(AgentState::Done), None, t3);
        run.pane.mark_seen(now);
        run.pane.agent_prompt_start(t3 + Duration::from_secs(1));
        assert_eq!(run.pane.tab_status(now), None, "seen done after exit");
        let t4 = t3 + Duration::from_secs(5);
        run.pane.agent.on_report(Some(AgentState::Done), None, t4);
        run.pane.agent_child_exit(t4 + Duration::from_secs(1));
        assert_eq!(run.pane.tab_status(now), Some(TabStatus::Done), "rule 4");
        run.pane.mark_seen(now);
        assert_eq!(run.pane.tab_status(now), None, "seen after exit");
        let t5 = t4 + Duration::from_secs(5);
        run.pane.agent.on_report(Some(AgentState::Done), None, t5);
        assert_eq!(run.pane.tab_status(now), Some(TabStatus::Done), "new done");
    }

    /// 审查要求：detail、name、session_id 在第一个显示它们的地方之前先清理。
    #[test]
    fn agent_status_text_is_sanitized() {
        use sotty_agents::osc::OscOutcome;
        use sotty_agents::{AgentKind, AgentState};

        let mut run = spawn("sleep 1");
        let t0 = std::time::Instant::now();
        run.pane.agent.on_osc(
            OscOutcome {
                state: Some(AgentState::Blocked(None)),
                agent: Some(AgentKind::Claude),
                detail: Some("approve Bash:\n rm \u{202E}fdp.exe\u{1b}]0;x\u{7}".into()),
                title: None,
            },
            t0,
        );
        let status = run.pane.agent_status(t0).unwrap();
        assert_eq!(
            status.detail.as_deref(),
            Some("approve Bash: rm fdp.exe]0;x")
        );
        run.pane.agent.on_osc(
            OscOutcome {
                state: Some(AgentState::Working),
                agent: None,
                detail: Some("\u{200B}\n".into()),
                title: None,
            },
            t0,
        );
        assert_eq!(run.pane.agent_status(t0).unwrap().detail, None);
        // 复查发现：出错原因和别的 CLI 的 app 名也来自程序，同样要清理。
        run.pane.agent.on_osc(
            OscOutcome {
                state: Some(AgentState::Error(Some("rate\u{202E}_limit\n".into()))),
                agent: Some(AgentKind::Other("my\u{1b}[2Jcli".into())),
                detail: None,
                title: None,
            },
            t0,
        );
        let status = run.pane.agent_status(t0).unwrap();
        assert_eq!(status.state, AgentState::Error(Some("rate_limit".into())));
        assert_eq!(status.agent, Some(AgentKind::Other("my[2Jcli".into())));
    }

    /// 被推迟的探测和融合窗口结束都要让事件循环按时醒来。
    #[test]
    fn agent_wake_covers_the_trailing_probe_and_the_fusion_window() {
        use sotty_agents::osc::OscOutcome;
        use sotty_agents::{AgentKind, AgentState};

        let mut run = spawn("sleep 1");
        let t0 = std::time::Instant::now();
        assert_eq!(run.pane.agent_wake(t0), None);
        // 审查发现的 bug：限频时请求被直接丢掉，最后一段输出落在 1 s 窗口里时，会话文件的
        // 状态变化就再也收不到。现在推迟的这一次在间隔到时补上。
        assert!(run.pane.want_probe(t0));
        let busy = t0 + Duration::from_millis(500);
        assert!(!run.pane.want_probe(busy), "throttled");
        let end = t0 + crate::probe::MIN_INTERVAL;
        assert_eq!(run.pane.agent_wake(busy), Some(end));
        assert!(run.pane.want_probe(end), "the trailing probe runs");
        assert_eq!(run.pane.agent_wake(end), None, "nothing more pending");
        // hook 在 t0，OSC 在窗口里：窗口结束那一刻要重画。
        run.pane
            .agent
            .on_report(Some(AgentState::Working), None, t0);
        run.pane.agent.on_osc(
            OscOutcome {
                state: Some(AgentState::Idle),
                agent: Some(AgentKind::Claude),
                detail: None,
                title: None,
            },
            t0 + Duration::from_millis(400),
        );
        let wake = run
            .pane
            .agent_wake(t0 + Duration::from_millis(400))
            .unwrap();
        assert!(wake > t0 && wake <= t0 + Duration::from_secs(1), "{wake:?}");
        assert_eq!(run.pane.tab_status(wake), None, "idle after the window");
    }

    /// Rename Tab：自定义标题优先显示；程序再改标题只记下来；清掉自定义标题就恢复程序的。
    #[test]
    fn a_custom_title_wins_over_program_titles_until_cleared() {
        let mut run = spawn("sleep 1");
        run.pane.set_title("vim main.rs");
        assert_eq!(run.pane.title, "vim main.rs");
        let g = run.pane.title_generation;
        run.pane.set_custom_title(Some("server"));
        assert_eq!(run.pane.title, "server");
        assert_eq!(run.pane.custom_title(), Some("server"));
        assert_eq!(run.pane.title_generation, g + 1);
        // 程序改标题：显示不变，也不让 tab 栏白白重建。
        run.pane.set_title("htop");
        assert_eq!(run.pane.title, "server");
        assert_eq!(run.pane.title_generation, g + 1);
        // 清掉自定义标题：显示程序最近一次设的。
        run.pane.set_custom_title(None);
        assert_eq!(run.pane.title, "htop");
        assert_eq!(run.pane.custom_title(), None);
        assert_eq!(run.pane.title_generation, g + 2);
        // 空白名字等于清掉；名字也照样清理（bidi、控制字符）。
        run.pane.set_custom_title(Some("   "));
        assert_eq!(run.pane.custom_title(), None);
        run.pane.set_custom_title(Some("my\u{202E}tab\u{1b}"));
        assert_eq!(run.pane.title, "mytab");
    }

    /// 反复报"有活动"，每次把时间往前拨一个间隔（不用真等限频），直到标题变成 `want`。
    fn settle_title(pane: &mut Pane, want: &str) {
        let mut now = std::time::Instant::now();
        let deadline = now + Duration::from_secs(10);
        while pane.title != want {
            assert!(
                std::time::Instant::now() < deadline,
                "title stayed {:?}, wanted {want:?}",
                pane.title
            );
            now += TITLE_INTERVAL;
            pane.title_activity(now);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// 第 2 级：7501 的标题，和程序标题一样，有了它就不去查进程；清掉后照常查。
    #[test]
    fn title_level_2_is_the_status_title() {
        let mut run = spawn("sleep 2");
        assert!(run.pane.set_status_title(Some("Fix the build")));
        assert_eq!(run.pane.title, "Fix the build");
        let later = std::time::Instant::now() + TITLE_INTERVAL;
        assert!(!run.pane.title_activity(later));
        assert_eq!(run.pane.last_fallback, None, "queried processes needlessly");
        run.pane.set_status_title(None);
        assert_ne!(run.pane.title, "Fix the build");
        assert_ne!(run.pane.title, DEFAULT_TITLE);
    }

    /// 第 3 级：程序设的标题，有了它就不去查进程。
    #[test]
    fn title_level_3_is_the_program_title() {
        let mut run = spawn("sleep 2");
        run.pane.set_title("vim main.rs");
        assert_eq!(run.pane.title, "vim main.rs");
        let later = std::time::Instant::now() + TITLE_INTERVAL;
        assert!(!run.pane.title_activity(later));
        assert_eq!(run.pane.last_fallback, None, "queried processes needlessly");
        // 程序把标题清空：换成后备标题（这里是 shell 的目录）。
        run.pane.set_title("");
        assert_ne!(run.pane.title, "vim main.rs");
        assert_ne!(run.pane.title, DEFAULT_TITLE);
    }

    /// 第 4 级：前台是别的程序时用它的名字。结果不变时 `title_generation` 不动。
    #[test]
    fn title_level_4_is_the_foreground_program() {
        let mut run = spawn("set -m; sleep 30; true");
        settle_title(&mut run.pane, "sleep");
        let generation = run.pane.title_generation;
        let later = std::time::Instant::now() + 10 * TITLE_INTERVAL;
        assert!(!run.pane.title_activity(later));
        assert_eq!(run.pane.title_generation, generation);
    }

    /// 前台组的组长先退出、组还在：用组里剩下的进程，不退回 Shell。管道的进程组以第一个进程
    /// 为组长，`true` 马上退出，`sleep` 还在跑。
    #[test]
    fn title_level_4_survives_the_group_leader_exiting() {
        let mut run = spawn("set -m; true | sleep 30; true");
        settle_title(&mut run.pane, "sleep");
        let pgid = run.pane.foreground_pgid().unwrap();
        assert_eq!(
            sotty_agents::process::process(pgid as u32),
            None,
            "the leader is still there"
        );
    }

    /// 第 5 级：前台是 shell 时用目录的最后一段（清理过），家目录是 `~`，根目录是 `/`。
    #[test]
    fn title_level_5_is_the_shell_directory() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent
            .path()
            .canonicalize()
            .unwrap()
            .join("src\u{202E}lle\u{1b}");
        std::fs::create_dir(&dir).unwrap();
        let mut run = spawn_in("read x", Some(dir));
        settle_title(&mut run.pane, "srclle");

        let raw = Path::new("/Users/u");
        let home = Home::resolve(raw.to_owned());
        assert_eq!(dir_label(raw, Some(&home)), "~");
        assert_eq!(dir_label(&raw.join("src"), Some(&home)), "src");
        assert_eq!(dir_label(Path::new("/"), Some(&home)), "/");
        assert_eq!(dir_label(raw, None), "u");
        // $HOME 带结尾斜杠
        let slash = Home::resolve("/Users/u/".into());
        assert_eq!(dir_label(raw, Some(&slash)), "~");
    }

    /// 家目录经过符号链接（`$HOME` 是链接，或者 OSC 7 报的是链接）：解析以后再比。
    #[test]
    fn a_symlinked_home_is_still_home() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().canonicalize().unwrap().join("real-home");
        let link = tmp.path().join("home-link");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        // $HOME 是链接：shell 进程的目录（真实路径）和 OSC 7 的 $PWD（链接）都认得出。
        let home = Home::resolve(link.clone());
        assert_eq!(dir_label(&real, Some(&home)), "~");
        assert_eq!(dir_label(&link, Some(&home)), "~");
        assert_eq!(dir_label(&real.join("."), Some(&home)), "~");
        let other = tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        assert_eq!(dir_label(&other, Some(&home)), "other");
        // $HOME 是真实路径、OSC 7 经过别的链接报上来：只比字符串，认不出（不碰文件系统）。
        let home = Home::resolve(real.clone());
        assert_eq!(dir_label(&link, Some(&home)), "home-link");
    }

    /// 解析过的家目录缓存起来，`$HOME` 没变时不再碰文件系统。
    #[test]
    fn the_resolved_home_is_cached() {
        let (Some(a), Some(b)) = (home(), home()) else {
            return;
        };
        assert!(Arc::ptr_eq(&a, &b));
    }

    /// 第 6 级：什么都没有时是 Shell。子进程退出后前台不会再变，也不再查。
    #[test]
    fn title_level_6_is_shell() {
        let mut run = spawn("exit 0");
        assert_eq!(run.pane.title, DEFAULT_TITLE);
        let status = wait_exit(&run.notes);
        run.pane.exited = Some(status);
        assert!(!run.pane.title_activity(std::time::Instant::now()));
        assert_eq!(run.pane.title, DEFAULT_TITLE);
        assert_eq!(run.pane.title_generation, 0);
        assert_eq!(
            run.pane.last_fallback, None,
            "queried after the child exited"
        );
    }

    /// 自定义名字压过后备标题；清掉后回到后备标题。
    #[test]
    fn a_custom_title_wins_over_the_fallback() {
        let mut run = spawn("set -m; sleep 30; true");
        settle_title(&mut run.pane, "sleep");
        run.pane.set_custom_title(Some("server"));
        assert_eq!(run.pane.title, "server");
        let later = std::time::Instant::now() + 10 * TITLE_INTERVAL;
        assert!(!run.pane.title_activity(later));
        assert_eq!(run.pane.title, "server");
        run.pane.set_custom_title(None);
        assert_eq!(run.pane.title, "sleep");
    }

    /// 限频：一个间隔里只查一次，挡掉的那次记下来，到点由 `title_timer` 补上；补完以后不再
    /// 要求醒来（空闲时不轮询）。
    #[test]
    fn fallback_queries_are_rate_limited_and_caught_up() {
        let mut run = spawn("sleep 2");
        let t0 = std::time::Instant::now();
        run.pane.title_activity(t0);
        assert_eq!(run.pane.last_fallback, Some(t0));
        // 算过以后还欠一次确认（前台常常在输出之后才换）。
        assert_eq!(run.pane.agent_wake(t0), Some(t0 + TITLE_INTERVAL));
        // 刚算过：再来活动不查，到点补。
        let t1 = t0 + TITLE_INTERVAL / 2;
        assert!(!run.pane.title_activity(t1));
        assert_eq!(run.pane.last_fallback, Some(t0));
        assert_eq!(run.pane.agent_wake(t1), Some(t0 + TITLE_INTERVAL));
        assert!(!run.pane.title_timer(t1));
        let t2 = t0 + TITLE_INTERVAL;
        run.pane.title_timer(t2);
        assert_eq!(run.pane.last_fallback, Some(t2));
        assert_eq!(run.pane.agent_wake(t2), None);
        assert!(!run.pane.title_timer(t2 + TITLE_INTERVAL));
        assert_eq!(run.pane.last_fallback, Some(t2));
    }

    /// 子进程最后报告的 OSC 7（`printf` 的格式串）经过 sotty-vt 之后，`Pane::cwd` 看到什么。
    fn osc7_cwd(reports: &str) -> Option<PathBuf> {
        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let script = format!("printf '{reports}'");
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script])),
            ..Default::default()
        };
        let core = Box::new(sotty_vt::Terminal::new(config));
        let pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        wait_exit(&notes);
        pane.cwd()
    }

    /// 新 tab 用的目录：子进程用 OSC 7 报告的目录（sotty-vt 解码成路径），只认本机的。
    #[test]
    fn cwd_comes_from_a_local_osc_7() {
        let me = local_hostname().expect("hostname");
        let dir = Some(PathBuf::from("/tmp/my dir"));
        for host in ["", "localhost", me] {
            let report = format!("\\033]7;file://{host}/tmp/my%%20dir\\007");
            assert_eq!(osc7_cwd(&report), dir, "{host:?}");
        }
        // 复查要求：ssh 里的会话报告远端路径，本机碰巧也有 /tmp 也不能用。
        assert_eq!(
            osc7_cwd("\\033]7;file://build-server/tmp\\007"),
            None,
            "remote"
        );
        // 先本机、后远端：以最后一次为准，不留着之前本机的路径。
        assert_eq!(
            osc7_cwd("\\033]7;file:///tmp\\007\\033]7;file://build-server/var\\007"),
            None,
            "went remote"
        );
    }

    /// 新 tab 的第二选择：shell 进程自己的工作目录。前台的子 shell cd 到 / 不影响，看的是
    /// shell。cd 发生在 spawn 之后，最多等 10 s。
    #[test]
    fn shell_cwd_follows_the_shell_not_the_foreground() {
        let dir = tempfile::tempdir().unwrap();
        let want = dir.path().canonicalize().unwrap();
        let script = format!("cd '{}' && (cd / && sleep 30)", want.display());
        let run = spawn(&script);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut got = run.pane.shell_cwd();
        while got.as_deref() != Some(want.as_path()) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            got = run.pane.shell_cwd();
        }
        assert_eq!(got.as_deref(), Some(want.as_path()));
    }

    /// 复查要求：输入法组字期间光标常亮。
    #[test]
    fn the_cursor_stays_lit_while_composing() {
        let mut run = spawn("sleep 1");
        run.pane.snapshot.borrow_mut().cursor.blinking = true;
        run.pane.snapshot.borrow_mut().cursor.visible = true;
        assert!(run.pane.cursor_blinks());
        run.pane.composing = true;
        assert!(!run.pane.cursor_blinks(), "composing");
        run.pane.composing = false;
        run.pane.snapshot.borrow_mut().cursor.visible = false;
        assert!(!run.pane.cursor_blinks(), "hidden");
    }

    /// 复查要求：光标亮灭按这一帧的快照判断。程序用 DECSCUSR 打开闪烁之后，第一次画就要
    /// 看到 blinking，不能按上一帧（还没闪）的快照。
    #[test]
    fn blinking_is_decided_on_the_fresh_snapshot() {
        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, _notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        // 握手：先关掉闪烁并改标题，测试看到标题就知道 DECSCUSR 2 已经进了内核；等测试
        // 发来一行，再打开闪烁。
        let script = "printf '\\033[2 q\\033]2;steady\\007'; read x; printf '\\033[1 q'; sleep 30";
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        };
        let core = Box::new(sotty_vt::Terminal::new(config));
        let mut pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        let core_blinks = |pane: &Pane| {
            let mut snap = RenderSnapshot::default();
            pane.core().lock().snapshot(&mut snap);
            snap.cursor.blinking
        };
        // 等内核收到 DECSCUSR 2（标题变了），画一帧不闪的；再让程序打开闪烁，等内核收到
        // DECSCUSR 1。各最多 10 s。
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while pane.core().lock().title() != "steady" {
            assert!(
                std::time::Instant::now() < deadline,
                "DECSCUSR 2 never arrived"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        pane.prepare_draw(|_| true);
        assert!(!pane.cursor_blinks(), "steady at first");
        pane.paste("go\r");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !core_blinks(&pane) {
            assert!(
                std::time::Instant::now() < deadline,
                "DECSCUSR 1 never arrived"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut seen = None;
        pane.prepare_draw(|b| {
            seen = Some(b);
            true
        });
        assert_eq!(seen, Some(true));
    }

    /// ⌘K 端到端：真 PTY、sotty-vt、程序发真的 OSC 133。
    /// - 提示符上（133;A/B 之后）：整屏清空，FF 在之后敲的键之前到程序；
    /// - 命令在跑（133;C 之后）：只删光标行以上的，光标行成为第 0 行，不写 FF；
    /// - alt screen：什么也不做，屏幕不动，不写 FF。
    ///
    /// 程序关掉回显、按字节读，把收到的字节以十六进制写进文件；每一段写完以后改标题，测试
    /// 看到标题就知道前面的输出都进了内核、文件也写好了。各段最多等 10 s。
    #[test]
    fn clear_to_start_follows_real_osc_133_marks() {
        use sotty_core::ClearOutcome::{Cleared, ClearedAtPrompt, Ignored};

        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, _notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let out = tempfile::tempdir().unwrap();
        let script = r#"
            stty -icanon -echo min 1
            printf 'old1\r\nold2\r\n\033]133;A\007$ \033]133;B\007\033]2;prompt\007'
            dd bs=1 count=2 2>/dev/null | od -An -tx1 > "$1/prompt"
            printf '\r\n\033]133;C\007out1\r\nout2\r\nrunning\033]2;running\007'
            dd bs=1 count=1 2>/dev/null | od -An -tx1 > "$1/running"
            printf '\r\n\033]133;D;0\007\033[?1049hfull screen\033]2;alt\007'
            dd bs=1 count=1 2>/dev/null | od -An -tx1 > "$1/alt"
            printf '\033]2;done\007'
            sleep 30
        "#;
        let options = SpawnOptions {
            shell: Some((
                "/bin/sh".into(),
                vec![
                    "-c".into(),
                    script.into(),
                    "sh".into(),
                    out.path().display().to_string(),
                ],
            )),
            ..Default::default()
        };
        let core = Box::new(sotty_vt::Terminal::new(config));
        let mut pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        let wait_title = |pane: &Pane, title: &str| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while pane.core().lock().title() != title {
                assert!(
                    std::time::Instant::now() < deadline,
                    "never reached {title:?}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let screen = |pane: &mut Pane| {
            let snap = pane.refresh_snapshot();
            let rows: Vec<String> = snap
                .rows
                .iter()
                .map(|row| row.cells.iter().map(|c| c.ch).collect::<String>())
                .map(|line| line.trim_end_matches([' ', '\0']).to_owned())
                .collect();
            (rows, snap.cursor.point.row)
        };
        // od 按列对齐，空白多少不一定。
        let received = |name: &str| {
            let text = std::fs::read_to_string(out.path().join(name)).unwrap();
            text.split_whitespace().collect::<Vec<_>>().join(" ")
        };

        // 提示符上：整屏清空，写 FF。
        wait_title(&pane, "prompt");
        assert_eq!(pane.clear_to_start(), ClearedAtPrompt);
        let (rows, _) = screen(&mut pane);
        assert!(rows.iter().all(String::is_empty), "{rows:#?}");
        pane.paste("x");

        // 命令在跑：光标所在的 running 那一行成为第 0 行，上面的都没了，不写 FF。
        wait_title(&pane, "running");
        assert_eq!(received("prompt"), "0c 78");
        let (rows, row) = screen(&mut pane);
        assert!(row > 0 && rows[usize::from(row)] == "running", "{rows:#?}");
        assert_eq!(pane.clear_to_start(), Cleared);
        let (rows, row) = screen(&mut pane);
        assert_eq!(row, 0);
        assert_eq!(rows[0], "running");
        assert!(rows[1..].iter().all(String::is_empty), "{rows:#?}");
        pane.paste("y");

        // alt screen：什么也不做。
        wait_title(&pane, "alt");
        assert_eq!(received("running"), "79");
        let before = screen(&mut pane);
        // 1049h 不挪光标，这一行不一定在第 0 行。
        assert!(before.0.iter().any(|l| l == "full screen"), "{before:#?}");
        assert_eq!(pane.clear_to_start(), Ignored);
        assert_eq!(screen(&mut pane), before);
        pane.paste("z");
        wait_title(&pane, "done");
        assert_eq!(received("alt"), "7a");
    }

    /// 视图扩展读到的文字：可见文本和有没有选区是 pane 最近一次取的快照（不另外向内核取），
    /// 选区文字来自内核。
    #[test]
    fn view_text_reads_the_drawn_snapshot_and_the_core_selection() {
        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, _notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let script = "printf 'hello\\r\\n\\344\\270\\255 world\\033]2;ready\\007'; read x; printf '\\r\\nlater\\033]2;later\\007'; sleep 30";
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        };
        let core = Box::new(sotty_vt::Terminal::new(config));
        let mut pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        let wait_title = |pane: &Pane, title: &str| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while pane.core().lock().title() != title {
                assert!(std::time::Instant::now() < deadline, "never saw {title:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let text = crate::view_text::ViewText::default();
        text.show(Some((crate::pane_tree::PaneId::from_raw(0), &pane)));
        wait_title(&pane, "ready");
        // 还没取过快照：读到的是空的视口，不去问内核。
        assert!(text.visible().trim().is_empty(), "{:?}", text.visible());
        pane.refresh_snapshot();
        assert!(
            text.visible().starts_with("hello\n中 world\n"),
            "{:?}",
            text.visible()
        );
        assert_eq!(text.selection(), None);
        // 只选中了空白：内核给空串，不报选区（Services 菜单不该亮）。
        {
            use sotty_core::{SelectOp, SelectionKind, ViewPoint};
            let mut core = pane.core().lock();
            core.select(SelectOp::Start {
                point: ViewPoint { row: 5, col: 0 },
                kind: SelectionKind::Char,
            });
            core.select(SelectOp::Update {
                point: ViewPoint { row: 5, col: 3 },
            });
            assert_eq!(core.selection_text().as_deref(), Some(""));
        }
        assert_eq!(text.selection(), None);
        // has_selection 看快照：取快照以前还没有；取了以后有，不拼文本（view_text.rs 里说明了这点
        // 不一致）。
        assert!(!text.has_selection(), "one frame behind");
        pane.refresh_snapshot();
        assert!(text.has_selection());
        // 拿着内核锁（像 PTY 线程在处理大量输出）时照样答，不等锁。
        {
            let core = pane.core().clone();
            let (locked_tx, locked) = mpsc::channel();
            let holder = std::thread::spawn(move || {
                let _guard = core.lock();
                locked_tx.send(()).unwrap();
                std::thread::sleep(Duration::from_secs(2));
            });
            locked.recv().unwrap();
            let t = std::time::Instant::now();
            assert!(text.has_selection());
            assert!(
                t.elapsed() < Duration::from_millis(500),
                "waited {:?} for the core lock",
                t.elapsed()
            );
            holder.join().unwrap();
        }
        pane.core().lock().select(sotty_core::SelectOp::Clear);
        assert!(text.has_selection(), "one frame behind");
        pane.refresh_snapshot();
        assert!(!text.has_selection(), "cleared");
        pane.select_all();
        assert!(!text.has_selection(), "one frame behind");
        pane.refresh_snapshot();
        assert!(text.has_selection());
        let selected = text.selection().unwrap();
        assert!(
            selected.contains("hello") && selected.contains("中 world"),
            "{selected:?}"
        );
        // 后来的输出：取了快照才看得到。
        pane.paste("go\r");
        wait_title(&pane, "later");
        assert!(!text.visible().contains("later"));
        pane.refresh_snapshot();
        assert!(text.visible().contains("later"), "{:?}", text.visible());
        text.show(None);
        assert_eq!(text.visible(), "");
        assert_eq!(text.selection(), None);
        assert!(!text.has_selection());
    }

    /// 无障碍的快照编号：快照每刷新一次就换，只滚动视口、没有新输出时也换；旧编号的查询拿不到排布。
    #[test]
    fn the_a11y_stamp_changes_with_every_refresh() {
        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, _notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let script = "i=0; while [ $i -lt 100 ]; do i=$((i+1)); echo line$i; done; printf '\\033]2;ready\\007'; sleep 30";
        let options = SpawnOptions {
            shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
            ..Default::default()
        };
        let core = Box::new(sotty_vt::Terminal::new(config));
        let mut pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while pane.core().lock().title() != "ready" {
            assert!(std::time::Instant::now() < deadline, "never saw the output");
            std::thread::sleep(Duration::from_millis(20));
        }
        let text = crate::view_text::ViewText::default();
        let id = crate::pane_tree::PaneId::from_raw(7);
        text.show(Some((id, &pane)));
        pane.refresh_snapshot();
        let bottom = text.a11y_view().unwrap();
        assert!(bottom.text.contains("line100"), "{:?}", bottom.text);
        let writes = pane.snapshot().source;
        // 没有新输出，只往回滚：内容变了，编号也要变。
        pane.core()
            .lock()
            .scroll_viewport(sotty_core::ViewportScroll::Lines(5));
        pane.refresh_snapshot();
        let scrolled = text.a11y_view().unwrap();
        assert!(!scrolled.text.contains("line100"), "{:?}", scrolled.text);
        assert_ne!(
            scrolled.stamp,
            bottom.stamp,
            "source {writes:?} -> {:?}",
            pane.snapshot().source
        );
        assert!(text.a11y_layout(bottom.stamp).is_none(), "stale");
        assert_eq!(text.a11y_layout(scrolled.stamp).map(|(p, _)| p), Some(id));
        // 什么都没变也换。
        pane.refresh_snapshot();
        assert_ne!(text.a11y_view().unwrap().stamp, scrolled.stamp);
        text.show(None);
        assert_eq!(text.a11y_view(), None);
    }

    /// 量 `ViewText::has_selection` 在大量输出时的耗时：子进程是 `yes`，主线程每 8 ms 取一次快照
    /// （像画帧那样），中间问 has_selection。release 下手动跑：
    /// `cargo test --release -p sotty-appcore --lib has_selection_latency -- --ignored --nocapture`。
    #[test]
    #[ignore = "timing, run by hand"]
    fn has_selection_latency_under_output() {
        let config = crate::setup::term_config(
            SIZE,
            Default::default(),
            sotty_render::theme::Theme::dark().palette(),
            env!("CARGO_PKG_VERSION"),
        );
        let gate = WakeupGate::default();
        let (wtx, _wakeups) = mpsc::channel();
        let (ntx, _notes) = mpsc::channel();
        let listener = Listener {
            gate: gate.clone(),
            wakeups: wtx,
            notes: ntx,
        };
        let options = SpawnOptions {
            shell: Some((
                "/bin/sh".into(),
                vec!["-c".into(), "exec yes 'sotty has_selection latency'".into()],
            )),
            ..Default::default()
        };
        let core = Box::new(sotty_vt::Terminal::new(config));
        let mut pane = Pane::spawn(core, SIZE, options, gate, listener).unwrap();
        let text = crate::view_text::ViewText::default();
        text.show(Some((crate::pane_tree::PaneId::from_raw(0), &pane)));
        std::thread::sleep(Duration::from_millis(300));
        pane.select_all();
        let mut samples = Vec::new();
        let start = std::time::Instant::now();
        let mut next_frame = start;
        while samples.len() < 20_000 {
            let now = std::time::Instant::now();
            if now >= next_frame {
                pane.refresh_snapshot();
                next_frame = now + Duration::from_millis(8);
            }
            let t = std::time::Instant::now();
            std::hint::black_box(text.has_selection());
            samples.push(t.elapsed());
            std::thread::sleep(Duration::from_micros(200));
        }
        samples.sort();
        let at = |q: f64| samples[((samples.len() - 1) as f64 * q) as usize];
        eprintln!(
            "has_selection n={} p50={:?} p99={:?} p999={:?} max={:?} over {:?}",
            samples.len(),
            at(0.5),
            at(0.99),
            at(0.999),
            samples[samples.len() - 1],
            start.elapsed()
        );
    }

    /// 新 tab 取目录：前台是 shell 时报告 Shell；前台在跑别的程序时读它的目录（这里是子
    /// shell cd 进去之后 exec 的 sleep，和 shell 自己的目录不同）。最多等 10 s。
    #[test]
    fn foreground_cwd_reads_the_program_in_the_foreground() {
        let shell_dir = tempfile::tempdir().unwrap();
        let program_dir = tempfile::tempdir().unwrap();
        let (shell_dir, program_dir) = (
            shell_dir.path().canonicalize().unwrap(),
            program_dir.path().canonicalize().unwrap(),
        );
        let idle = spawn(&format!("set -m; cd '{}'; read x", shell_dir.display()));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(idle.pane.foreground_cwd(), Foreground::Shell);

        let busy = spawn(&format!(
            "set -m; cd '{}'; (cd '{}' && exec sleep 30); true",
            shell_dir.display(),
            program_dir.display()
        ));
        let want = Foreground::Program {
            cwd: Some(program_dir.clone()),
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut last = busy.pane.foreground_cwd();
        while last != want {
            assert!(
                std::time::Instant::now() < deadline,
                "the program's directory never showed up (last seen: {last:?})"
            );
            std::thread::sleep(Duration::from_millis(20));
            last = busy.pane.foreground_cwd();
        }
    }

    #[test]
    fn the_working_dir_is_the_program_then_the_reported_then_the_shell_directory() {
        let program = tempfile::tempdir().unwrap();
        let reported = tempfile::tempdir().unwrap();
        let shell = tempfile::tempdir().unwrap();
        let (p, r, s) = (
            Some(program.path().to_owned()),
            Some(reported.path().to_owned()),
            Some(shell.path().to_owned()),
        );
        let gone = Some(reported.path().join("gone"));
        let busy = |cwd: &Option<PathBuf>| Foreground::Program { cwd: cwd.clone() };
        let idle = || Foreground::Shell;
        let working_dir_of = |f: Foreground, r: Option<PathBuf>, s: Option<PathBuf>| {
            working_dir_of(|| f, || r, || s)
        };

        // 前台是 shell：本机的 OSC 7 优先。
        assert_eq!(working_dir_of(idle(), r.clone(), s.clone()), r);
        // 前台是别的程序（vim、claude）：用它的目录。
        assert_eq!(working_dir_of(busy(&p), r.clone(), s.clone()), p);
        // 程序的目录读不到（sudo、组长已退出）或者已经删掉：退回本机的 OSC 7。
        assert_eq!(working_dir_of(busy(&None), r.clone(), s.clone()), r);
        assert_eq!(working_dir_of(busy(&gone), r.clone(), s.clone()), r);
        // OSC 7 来自远端主机（Pane::cwd 已经滤成 None，见 cwd_comes_from_a_local_osc_7）
        // 或者没发过：shell 的目录。
        assert_eq!(
            working_dir_of(idle(), None, s.clone()),
            s,
            "no OSC 7, or a remote one"
        );
        assert_eq!(
            working_dir_of(busy(&None), None, s.clone()),
            s,
            "nothing above is readable"
        );
        assert_eq!(
            working_dir_of(idle(), gone.clone(), s.clone()),
            s,
            "the reported directory is gone"
        );
        // 各级都读不到：None（新 tab 再退回主目录，session.list 不报）。
        assert_eq!(working_dir_of(busy(&None), None, None), None);
        assert_eq!(
            working_dir_of(busy(&gone), gone.clone(), gone.clone()),
            None,
            "no directory exists"
        );
    }

    /// `session.list` 的一项：带了有效 token（reveal）才有标题和工作目录，没带时不去查。
    #[test]
    fn session_info_reveals_title_and_directory_only_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        // 进程报的是解析过软链接的路径（/var → /private/var）。
        let real = dir.path().canonicalize().unwrap();
        let mut run = spawn_in("sleep 5", Some(dir.path().to_owned()));
        run.pane.title = "build".into();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while run.pane.working_dir().is_none() {
            assert!(std::time::Instant::now() < deadline, "no working directory");
            std::thread::sleep(Duration::from_millis(20));
        }
        let shown = run.pane.session_info(3, true, true);
        assert_eq!(shown.pane_id, run.pane.pane_id);
        assert_eq!((shown.tab_index, shown.active), (3, true));
        assert_eq!(shown.title, "build");
        assert_eq!(shown.cwd.as_deref(), real.to_str());
        assert_eq!(shown.pid, run.pane.child_pid());
        assert!(!shown.exited);
        let hidden = run.pane.session_info(0, false, false);
        assert_eq!((hidden.tab_index, hidden.active), (0, false));
        assert_eq!(hidden.title, "");
        assert_eq!(hidden.cwd, None);
        assert_eq!(hidden.pid, shown.pid);
    }

    /// 前一级找到了，后面的不算；前一级的目录不能用，才往下算。
    #[test]
    fn the_working_dir_stops_at_the_first_usable_directory() {
        let dir = tempfile::tempdir().unwrap();
        let here = || Some(dir.path().to_owned());
        let program = || Foreground::Program { cwd: here() };
        assert_eq!(
            working_dir_of(program, || unreachable!(), || unreachable!()),
            here()
        );
        assert_eq!(
            working_dir_of(|| Foreground::Shell, here, || unreachable!()),
            here()
        );
        let gone = || Some(dir.path().join("gone"));
        assert_eq!(working_dir_of(|| Foreground::Shell, gone, here), here());
    }

    #[test]
    fn the_shell_is_the_child_or_the_child_of_login() {
        assert_eq!(shell_pid(100, false, |_| unreachable!()), Some(100));
        assert_eq!(
            shell_pid(100, true, |p| {
                assert_eq!(p, 100);
                vec![150]
            }),
            Some(150)
        );
        // login 还没生出 shell，或者已经退出。
        assert_eq!(shell_pid(100, true, |_| Vec::new()), None);
    }

    #[test]
    fn local_shell_titles_keep_the_last_directory() {
        let (me, mac) = (Some("max"), Some("MacBook-Pro.local"));
        for (title, shown) in [
            ("max@MacBook-Pro:~/AI", "AI"),
            (
                "max@MacBook-Pro:~/Projects/About-Intelligence/nex-studio",
                "nex-studio",
            ),
            ("max@macbook-pro.local:~", "~"),
            ("max@MacBook-Pro:/", "/"),
            ("max@MacBook-Pro:/usr/local/", "local"),
            ("root@MacBook-Pro:~", "root@MacBook-Pro:~"),
            ("max@build-server:~/src", "max@build-server:~/src"),
            ("max@MacBook-Pro:", "max@MacBook-Pro:"),
            ("vim notes.md", "vim notes.md"),
            ("AI | Fix the build | main", "AI | Fix the build | main"),
        ] {
            assert_eq!(local_shell_title(title, me, mac), shown, "{title}");
        }
        assert_eq!(
            local_shell_title("max@MacBook-Pro:~", None, mac),
            "max@MacBook-Pro:~",
            "unknown user"
        );
    }

    #[test]
    fn osc_7_hosts_are_local_only_when_they_name_this_machine() {
        let mac = Some("Henrys-Mac.local");
        for host in [None, Some(""), Some("localhost"), Some("LocalHost")] {
            assert!(osc7_is_local(host, mac), "{host:?}");
            assert!(osc7_is_local(host, None), "{host:?} without a hostname");
        }
        assert!(osc7_is_local(Some("Henrys-Mac.local"), mac));
        assert!(osc7_is_local(Some("henrys-mac"), mac), "case and .local");
        assert!(osc7_is_local(Some("HENRYS-MAC.LOCAL"), Some("henrys-mac")));
        assert!(!osc7_is_local(Some("build-server"), mac), "ssh");
        assert!(!osc7_is_local(Some("henrys-mac.example.com"), mac));
        assert!(!osc7_is_local(Some("henrys-mac"), None), "unknown hostname");
        // 本机主机名查得到，并且和自己比算本机。
        let me = local_hostname();
        assert!(me.is_some());
        assert!(osc7_is_local(me, me));
    }

    #[test]
    fn title_is_cached_cleaned_and_versioned() {
        let mut run = spawn("sleep 1");
        assert_eq!(
            (run.pane.title.as_str(), run.pane.title_generation),
            (DEFAULT_TITLE, 0)
        );
        run.pane.set_title("⠋ fix \u{202E}parser");
        assert_eq!(run.pane.title, "fix parser");
        assert_eq!(run.pane.title_generation, 1);
        // 清理后一样的标题不算变化，tab 栏不用重建。
        run.pane.set_title("✳ fix parser");
        assert_eq!(run.pane.title_generation, 1);
        run.pane.set_title("build");
        assert_eq!(run.pane.title_generation, 2);
    }

    #[test]
    fn wakeup_gate_coalesces_until_reset() {
        let gate = WakeupGate::default();
        assert!(gate.arm());
        assert!(!gate.reset(), "nothing came after the wakeup");
        assert!(gate.arm());
        assert!(!gate.clone().arm());
        assert!(!gate.arm());
        assert!(gate.reset(), "more output while held");
        assert!(gate.arm());
    }
}
