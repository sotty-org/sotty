//! `kelp_app_t` 和 `kelp_window_t` 背后的对象：持有 Session，派发它排出来的效果。
//!
//! Session 放在 `RefCell` 里。每个 `kelp_*` 借一次、调完放掉，再派发效果（[`App::flush`]），
//! 这时 Swift 可以同步调回 `kelp_*`：调回产生的效果追加到队尾，由外层这一次派发接着取完，
//! 不嵌套派发（§3.3 (a)）。同步回调（剪贴板）在借用期间调用，Swift 在里面调回时借不到
//! （[`App::with_session`]）。

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kelp_appcore::attention::Notice;
use kelp_appcore::commands::{self, Elsewhere};
use kelp_appcore::dialog::{Answer, SheetSpec};
use kelp_appcore::host::{AppEffect, CursorShape, Effect, EffectQueue, NativeTab, WindowEffect};
use kelp_appcore::main_queue::{MainSender, Waker};
use kelp_appcore::paths::Paths;
use kelp_appcore::remote_net::NetworkEnv;
use kelp_appcore::remote_store::StoreKind;
use kelp_appcore::session::{DropKind, MainMsg, Session};
use kelp_appcore::settings::{self, SettingsWindow};
use kelp_appcore::spec::CommandId;
use kelp_appcore::tabbar::TabStatus;
use kelp_appcore::tabs::TabId;
use kelp_appcore::thumbnail::Thumbnail;
use kelp_appcore::update::{UpdateInfo, UpdateKind};
use kelp_appcore::view_text::ViewText;
use kelp_appcore::window::WindowId;
use kelp_appcore::{config, sanitize, setup};
use kelp_core::Appearance;
use log::{debug, error, warn};

use crate::abi::{
    self, EffectData, KelpDragImage, KelpEffect, KelpInlineEdit, KelpPaneDrag, KelpRect,
    KelpString, KelpTabDrag, KelpTermNotify,
};
use crate::host::{FfiHost, FfiWaker, HostFns, assert_no_kernel_lock};
use crate::menu;

/// `argv_json` 里认的键（`include/kelp.h` 的 `kelp_app_new`）。
#[derive(Debug, Default, PartialEq)]
pub struct Args {
    /// 配置文件和用户主题所在的目录（`<config_dir>/config.toml`）。没有时走 XDG 默认路径
    /// （单元测试里没有配置文件）。
    pub config_dir: Option<PathBuf>,
    /// 侧栏状态文件所在的目录（`<state_dir>/state.toml`）。没有时走 XDG 默认路径（单元测试里
    /// 不读写状态文件）。
    pub state_dir: Option<PathBuf>,
    /// `"paths": {"resources_dir", "cli_path"}`（§3.9）：bundle 的 Resources 目录和命令行工具。
    pub resources_dir: Option<PathBuf>,
    pub cli_path: Option<PathBuf>,
    /// `"remote_store"`（ABI 30）：配对身份存在哪里。省略、null、不认识的值是内存。
    pub remote_store: StoreKind,
}

impl Args {
    /// 解析不了、不是对象、值不是字符串或者不是绝对路径时 warn，当作没给。不认识的键忽略（以后的
    /// 版本可能多给）。
    pub fn parse(json: Option<&str>) -> Args {
        let Some(json) = json else {
            return Args::default();
        };
        let value: serde_json::Value = match serde_json::from_str(json) {
            Ok(v) => v,
            Err(err) => {
                warn!("argv_json is not JSON ({err}); ignored");
                return Args::default();
            }
        };
        let Some(obj) = value.as_object() else {
            warn!("argv_json is not a JSON object; ignored");
            return Args::default();
        };
        let path = |obj: &serde_json::Map<String, serde_json::Value>, key: &str| match obj.get(key)
        {
            None | Some(serde_json::Value::Null) => None,
            // 相对路径会按进程的 cwd 解析（从 Finder 打开时是 /），不是 Swift 想要的地方。
            Some(serde_json::Value::String(s)) if PathBuf::from(s).is_relative() => {
                warn!("argv_json: `{key}` is not an absolute path; ignored");
                None
            }
            Some(serde_json::Value::String(s)) => Some(PathBuf::from(s)),
            Some(_) => {
                warn!("argv_json: `{key}` is not a string; ignored");
                None
            }
        };
        let paths = match obj.get("paths") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::Object(paths)) => Some(paths),
            Some(_) => {
                warn!("argv_json: `paths` is not an object; ignored");
                None
            }
        };
        Args {
            config_dir: path(obj, "config_dir"),
            state_dir: path(obj, "state_dir"),
            resources_dir: paths.and_then(|p| path(p, "resources_dir")),
            cli_path: paths.and_then(|p| path(p, "cli_path")),
            remote_store: StoreKind::from_name(
                obj.get("remote_store").and_then(serde_json::Value::as_str),
            ),
        }
    }
}

/// 一个窗口在 App 这边的记录。可变的状态放这里，不放在 [`Window`] 上：Swift 可能在效果回调里
/// 释放窗口，派发循环不能再碰 [`Window`]。
struct WindowEntry {
    id: WindowId,
    ud: *mut c_void,
    scale: f64,
    /// 上次交给 Session 的指针位置（像素），丢掉不到 1 像素的移动用。
    pointer: Option<(f64, f64)>,
    /// IME_CANCEL 之后关上，到恢复点（[`App::reopen_ime`]）再开：这期间输入法的预编辑和提交
    /// 是被取消的那次组字的，交给 Session 会落进切换后的 tab（`include/kelp.h` 的 IME_CANCEL）。
    ime_closed: bool,
    /// 关着期间丢掉的预编辑和提交的次数，恢复时记一条 debug（只记次数）。
    ime_dropped: u32,
}

pub struct App {
    session: RefCell<Session>,
    /// Session 的消息队列。sheet 的回报经它发，不借 Session：效果回调和同步回调里都能调。
    main_tx: MainSender<MainMsg>,
    host: HostFns,
    waker: Arc<FfiWaker>,
    windows: RefCell<Vec<WindowEntry>>,
    next_window: Cell<u64>,
    dispatching: Cell<bool>,
    /// 派发时从 Session 的队列取出来的一批，和 `frames` 一样复用，稳态不分配。
    batch: RefCell<Vec<Effect>>,
    frames: RefCell<Vec<WindowId>>,
    /// Session::tick 上次给的醒来时间：到了要先调 timer_fired。
    deadline: Cell<Option<Instant>>,
    /// 发过 QUIT：已经问过了，之后的 applicationShouldTerminate: 直接放行。
    quitting: Cell<bool>,
    /// 调用顺序的检查（debug 构建断言，`include/kelp.h` 开头的顺序）。
    appearance_given: Cell<bool>,
    started: Cell<bool>,
    titlebar_given: Cell<bool>,
    /// 配置文件，和 Session 的是同一个（kelp_app_new 给的目录，或者默认位置）。
    config_path: Option<PathBuf>,
    /// 开着的设置窗口（kelp_config_open 到 kelp_config_close 之间）。
    settings: RefCell<Option<SettingsWindow>>,
}

/// `kelp_window_t`。只记着它属于哪个 App、编号和 `win_ud`。
pub struct Window {
    pub app: *const App,
    pub id: WindowId,
    pub ud: *mut c_void,
}

impl App {
    pub fn new(fns: HostFns, args: &Args) -> App {
        let config_path = args
            .config_dir
            .as_ref()
            .map(|dir| dir.join("config.toml"))
            // 单元测试不退回用户的真实配置（appcore 的 cfg!(test) 管不到这个 crate）。
            .or_else(|| {
                if cfg!(test) {
                    None
                } else {
                    config::default_path()
                }
            });
        // 配置有问题时不失败：用默认值启动，问题记日志（键名来自文件，清理后再记）。
        let loaded = config_path.as_deref().map_or_else(
            || config::Loaded {
                config: config::Config::default(),
                problems: Vec::new(),
            },
            config::load,
        );
        for problem in &loaded.problems {
            warn!("config: {}", sanitize::clean(problem, 300));
        }
        let waker = Arc::new(FfiWaker::new(&fns));
        let mut session = Session::new(
            waker.clone(),
            Box::new(FfiHost(fns)),
            core_factory(),
            loaded,
            Paths::from_host(args.resources_dir.as_deref(), args.cli_path.as_deref()),
            env!("CARGO_PKG_VERSION"),
        );
        session.set_can_open_windows(true);
        if let Some(path) = &config_path {
            session.set_config_path(path.clone());
        }
        match &args.state_dir {
            Some(dir) => session.set_state_path(Some(dir.join("state.toml"))),
            None if cfg!(test) => session.set_state_path(None),
            None => {}
        }
        session.set_remote_store(args.remote_store);
        App {
            main_tx: session.main_tx(),
            session: RefCell::new(session),
            host: fns,
            waker,
            windows: RefCell::default(),
            next_window: Cell::new(1),
            dispatching: Cell::new(false),
            batch: RefCell::default(),
            frames: RefCell::default(),
            deadline: Cell::new(None),
            quitting: Cell::new(false),
            appearance_given: Cell::new(false),
            started: Cell::new(false),
            titlebar_given: Cell::new(false),
            config_path,
            settings: RefCell::default(),
        }
    }

    /// `kelp_config_open`：重新读配置、探测导入来源，旧的状态丢掉。返回整窗状态的 JSON。
    pub fn config_open(&self) -> String {
        self.call((), Session::refresh_configuration);
        let window = SettingsWindow::current(self.config_path.clone());
        *self.settings.borrow_mut() = Some(window);
        self.settings_view().unwrap_or_else(|| "{}".into())
    }

    fn settings_view(&self) -> Option<String> {
        self.with_session(None, |session| {
            self.settings.borrow().as_ref().map(|window| {
                window
                    .view_with_effective_shortcuts(Some((
                        session.shortcuts(),
                        session.shortcuts_revision(),
                    )))
                    .to_string()
            })
        })
    }

    /// 先释放 Settings 的借用再同步配置；刷新效果可安全地重入读取最新状态。
    pub fn config_event(&self, json: &str) -> Option<String> {
        if let Ok(event) = serde_json::from_str::<serde_json::Value>(json) {
            match event["action"].as_str() {
                Some("shortcuts_record") => {
                    let request_id = event["request_id"].as_str().unwrap_or("");
                    let result = recorded_shortcut(&event["key"]);
                    self.settings
                        .borrow_mut()
                        .as_mut()?
                        .record_shortcut(request_id, result);
                    return self.settings_view();
                }
                Some("shortcuts_set" | "shortcuts_restore" | "shortcuts_restore_all") => {
                    // 不跨保存或效果派发持有 Session / Settings 的借用。
                    let (snapshot, revision) = self.with_session(None, |session| {
                        Some((session.shortcuts().clone(), session.shortcuts_revision()))
                    })?;
                    {
                        let mut settings = self.settings.borrow_mut();
                        settings
                            .as_mut()?
                            .handle_shortcut_event(&event, &snapshot, revision);
                    }
                    self.call((), Session::refresh_configuration);
                    return self.settings_view();
                }
                _ => {}
            }
        }
        let effect = {
            let mut settings = self.settings.borrow_mut();
            let window = settings.as_mut()?;
            window.handle(json, std::time::SystemTime::now())
        };
        match effect {
            settings::Effect::Update => {
                self.call((), Session::refresh_configuration);
                self.settings_view()
            }
            settings::Effect::OpenSettingsFile => {
                self.call((), Session::open_settings_file);
                None
            }
            settings::Effect::Ignore => None,
        }
    }

    /// `kelp_config_close`：窗口关了。
    pub fn config_close(&self) {
        self.settings.borrow_mut().take();
    }

    /// `kelp_remote_open`：面板显示了，返回整窗状态。
    pub fn remote_open(&self) -> Option<String> {
        self.call(None, |s| Some(s.remote_panel_open()))
    }

    /// `kelp_remote_event`：返回新的整窗状态；没开面板、认不出的事件是 None。事件的原文不进
    /// 日志。
    pub fn remote_event(&self, json: &str) -> Option<String> {
        self.call(None, |s| s.remote_panel_event(json))
    }

    /// `kelp_remote_close`：面板关了。
    pub fn remote_close(&self) {
        self.call((), Session::remote_panel_close);
    }

    /// `kelp_app_set_network`。只发消息，任何回调里都可以调。
    pub fn set_network(&self, json: Option<&str>) {
        self.main_tx
            .send(MainMsg::RemoteNetwork(NetworkEnv::parse(json)));
    }

    /// 借 Session 调 `f`。借不到说明是在同步回调（剪贴板）里调回了 `kelp_*`：debug 构建 panic，
    /// release 构建记日志，返回 `fallback`。
    pub fn with_session<R>(&self, fallback: R, f: impl FnOnce(&mut Session) -> R) -> R {
        match self.session.try_borrow_mut() {
            Ok(mut s) => f(&mut s),
            Err(_) => {
                if cfg!(debug_assertions) {
                    panic!("kelp_* called back from a synchronous host callback");
                }
                error!("kelp_* called back from a synchronous host callback; ignored");
                fallback
            }
        }
    }

    /// 调 Session，派发效果，再请求一次 tick（这一轮事件处理完再跑，相当于 winit 的
    /// about_to_wait）。
    pub fn call<R>(&self, fallback: R, f: impl FnOnce(&mut Session) -> R) -> R {
        let out = self.with_session(fallback, f);
        self.settle();
        out
    }

    /// 调完 Session 之后：派发效果，再请求一次 tick。
    fn settle(&self) {
        self.flush();
        self.waker.wake();
    }

    /// 在窗口上调 Session，窗口的记录（scale、指针）一起给。窗口不在了时什么也不做。
    pub fn call_window<R>(
        &self,
        id: WindowId,
        fallback: R,
        f: impl FnOnce(&mut Session, &mut WindowEntryView) -> R,
    ) -> R {
        let mut view = {
            let windows = self.windows.borrow();
            let Some(w) = windows.iter().find(|w| w.id == id) else {
                debug!("no window {id:?}");
                return fallback;
            };
            WindowEntryView {
                id,
                scale: w.scale,
                pointer: w.pointer,
            }
        };
        let out = self.with_session(fallback, |s| f(s, &mut view));
        // 先写回再派发：效果回调里嵌套的 call_window 读到的是新值，它写的值也不会被这里盖掉。
        if let Some(w) = self.windows.borrow_mut().iter_mut().find(|w| w.id == id) {
            w.scale = view.scale;
            w.pointer = view.pointer;
        }
        self.settle();
        out
    }

    fn close_ime(&self, id: WindowId) {
        if let Some(w) = self.windows.borrow_mut().iter_mut().find(|w| w.id == id) {
            w.ime_closed = true;
        }
    }

    /// 输入法的预编辑、提交能不能交给 Session。IME_CANCEL 之后、恢复点之前不能，记一次丢弃。
    pub fn ime_open(&self, id: WindowId) -> bool {
        let mut windows = self.windows.borrow_mut();
        let Some(w) = windows.iter_mut().find(|w| w.id == id) else {
            return true;
        };
        if w.ime_closed {
            w.ime_dropped += 1;
        }
        !w.ime_closed
    }

    /// 恢复点：key_began（keyDown、flagsChanged 开头）、窗口拿到焦点、鼠标按下。
    pub fn reopen_ime(&self, id: WindowId) {
        if let Some(w) = self.windows.borrow_mut().iter_mut().find(|w| w.id == id) {
            if w.ime_dropped > 0 {
                debug!(
                    "dropped {} input method updates after a cancel",
                    w.ime_dropped
                );
            }
            w.ime_closed = false;
            w.ime_dropped = 0;
        }
    }

    pub fn is_dispatching(&self) -> bool {
        self.dispatching.get()
    }

    pub fn window_count(&self) -> usize {
        self.windows.borrow().len()
    }

    pub fn note_appearance(&self) {
        self.appearance_given.set(true);
    }

    pub fn note_titlebar(&self) {
        self.titlebar_given.set(true);
    }

    /// `kelp_app_start` 只调一次：第二次会再起一套配置监视、进程探测和 socket，再开一个 tab。
    /// 返回这次是不是第一次。
    pub fn note_started(&self) -> bool {
        !self.started.replace(true)
    }

    /// Session 正被借着：Swift 在同步回调（剪贴板）里调回了 `kelp_*`。
    pub fn session_in_use(&self) -> bool {
        self.session.try_borrow_mut().is_err()
    }

    /// `kelp_app_start` 之前要有窗口，并且推过标题栏几何（`attach_window` 的调用顺序）。
    pub fn ready_to_start(&self) -> bool {
        self.window_count() > 0 && self.titlebar_given.get()
    }

    /// 建窗口的渲染器（`kelp_window_new`）。
    ///
    /// # Safety
    ///
    /// `target` 里的视图或 layer 要活到 [`App::detach_window`] 返回。
    pub unsafe fn attach_window(
        &self,
        target: kelp_appcore::window::SurfaceTargetUnsafe,
        size_pt: (f64, f64),
        scale: f64,
        seed: u64,
        ud: *mut c_void,
    ) -> Option<WindowId> {
        if !self.appearance_given.get() {
            if cfg!(debug_assertions) {
                panic!("kelp_window_new before kelp_app_set_system_appearance");
            }
            warn!("kelp_window_new before kelp_app_set_system_appearance");
        }
        let id = WindowId(self.next_window.get());
        // 和 winit 一样四舍五入（dpi 的 LogicalSize::to_physical）。
        let px = (
            (size_pt.0 * scale).round() as u32,
            (size_pt.1 * scale).round() as u32,
        );
        // SAFETY: 调用方保证 target 活到 detach_window。
        let attached = self.with_session(None, |s| {
            Some(unsafe { s.attach_window(id, target, px, scale, seed) })
        })?;
        if let Err(err) = attached {
            error!("kelp_window_new: {err:#}");
            return None;
        }
        self.next_window.set(id.0 + 1);
        // 先登记再派发：外观和背景色的效果要带上这个窗口的 win_ud。
        self.windows.borrow_mut().push(WindowEntry {
            id,
            ud,
            scale,
            pointer: None,
            ime_closed: false,
            ime_dropped: 0,
        });
        self.flush();
        Some(id)
    }

    /// 同步放掉窗口的渲染器（`kelp_window_free`）。之后给它的效果丢掉。窗口上挂着的确认
    /// Session 按取消回答，系统发起的退出因此有一个 REPLY_TERMINATE，当场派发。
    pub fn detach_window(&self, id: WindowId) {
        // 先处理已经到的消息：用户刚点了确认、kelp_dialog_result 还在队列里时，按用户的回答，
        // 不被 detach 当成取消。
        self.with_session((), |s| {
            s.process_main_queue();
            s.detach_window(id);
        });
        self.windows.borrow_mut().retain(|w| w.id != id);
        self.settle();
    }

    /// 后台线程的消息、到点的定时事情、每轮的同步（`kelp_app_tick`）。返回距下次醒来的时间。
    pub fn tick(&self) -> Option<Duration> {
        self.waker.consume();
        let now = Instant::now();
        let due = self.deadline.get().is_some_and(|t| t <= now);
        let next = self.with_session(None, |s| {
            s.process_main_queue();
            if due {
                s.timer_fired();
            }
            s.tick(now)
        });
        self.deadline.set(next);
        self.flush();
        next.map(|t| t.saturating_duration_since(now))
    }

    /// applicationShouldTerminate:（`kelp_app_should_terminate`）。问过了、或者没有任务在跑时
    /// 当场放行；否则交给下一次 tick 去问，确认框和答复都在这次调用返回之后才发。
    pub fn should_terminate(&self) -> u8 {
        if self.quitting.get() || self.with_session(1, |s| s.busy_tab_count()) == 0 {
            return abi::TERMINATE_NOW;
        }
        self.main_tx.send(MainMsg::TerminateRequested);
        abi::TERMINATE_LATER
    }

    /// 确认框收起了（`kelp_dialog_result`）。只发消息，任何回调里都可以调。
    pub fn dialog_result(&self, id: u64, answer: u8) {
        let answer = match answer {
            abi::ANSWER_CONFIRM => Answer::Confirm,
            abi::ANSWER_CANCEL => Answer::Cancel,
            other => {
                warn!("kelp_dialog_result: unknown answer {other}; taken as cancel");
                Answer::Cancel
            }
        };
        self.main_tx.send(MainMsg::DialogResult { id, answer });
    }

    /// 提示收起了（`kelp_sheet_ended`）。同上，只发消息。
    pub fn sheet_ended(&self, id: u64) {
        self.main_tx.send(MainMsg::SheetEnded(id));
    }

    /// 菜单栏的命令（`kelp_app_command`）。key window 不是终端窗口时按命令决定（和 winit 前端
    /// 一样，`commands::elsewhere`），其余只发消息，任何回调里都可以调。
    /// 菜单命令（`kelp_window_command` 带窗口，`kelp_app_command` 不带）。不带窗口时，窗口的
    /// 命令一律按"在别处"处理（[`commands::Elsewhere`]）：不执行，Close 让 Swift 关 key window。
    pub fn command(&self, win: Option<WindowId>, id: CommandId, repeat: bool) -> u8 {
        if win.is_none()
            && let Some(action) = commands::action(id)
        {
            match commands::elsewhere(action) {
                Elsewhere::Run => {}
                Elsewhere::CloseKeyWindow if commands::runs_on(action, repeat) => {
                    return abi::COMMAND_CLOSE_KEY_WINDOW;
                }
                Elsewhere::CloseKeyWindow | Elsewhere::Ignore => return abi::COMMAND_DONE,
            }
        }
        self.main_tx.send(MainMsg::Command(win, id, repeat));
        abi::COMMAND_DONE
    }

    /// validateMenuItem（`kelp_app_validate_command`）：能不能用、随状态变的标题、要不要打勾。
    /// 要借 Session，同步回调里不能调。
    /// 不带窗口时按"在别处"求值，同 [`App::command`]。
    pub fn validate_command(
        &self,
        win: Option<WindowId>,
        id: CommandId,
    ) -> (bool, Option<&'static str>, bool) {
        self.with_session((false, None, false), |s| {
            s.menu_item(win, id, win.is_none())
        })
    }

    /// `kelp_window_new` 在交给 Session 之前就失败了：丢掉这个窗口的 seed。
    pub fn drop_seed(&self, seed: u64) {
        self.with_session((), |s| s.drop_seed(seed));
    }

    /// 右键菜单的项被选中（`kelp_app_context_command`）。只发消息。
    pub fn context_command(&self, id: CommandId) {
        self.main_tx.send(MainMsg::ContextCommand(id));
    }

    /// 文本编辑器没打开配置文件（`kelp_app_settings_failed`）。只发消息。
    pub fn settings_failed(&self, reason: String) {
        self.main_tx.send(MainMsg::SettingsFailed(reason));
    }

    /// 就地改名结束了（`kelp_inline_edit_ended`）。只发消息。
    pub fn inline_edit_ended(&self, id: u64, text: Option<String>) {
        self.main_tx.send(MainMsg::InlineEditEnded { id, text });
    }

    /// 磁盘上装的 Kelp（`kelp_app_set_installed_version`）。只发消息，任何回调里都可以调。
    pub fn set_installed_version(&self, version: Option<&str>, change: u8) {
        let update = installed_update(version, change);
        self.main_tx.send(MainMsg::UpdateAvailable(update));
    }

    /// `kelp_app_handoff_accept`。交接还没做（ABI 28 的存根）：当场发 HANDOFF_ABANDONED，外壳照
    /// 放弃处理（退出），不会一直等。
    pub fn handoff_accept(&self) {
        warn!("kelp_app_handoff_accept: the upgrade handoff is not implemented yet; abandoned");
        self.call((), |s| s.effects().push_app(AppEffect::HandoffAbandoned));
    }

    /// 无障碍：`[loc, loc + len)` 在视图里的外框，点（Session 给的是物理像素，按窗口的 scale 换）。
    /// 只读 Session，不派发效果。
    pub fn a11y_range_rect(
        &self,
        win: WindowId,
        stamp: u64,
        loc: usize,
        len: usize,
    ) -> Option<(f64, f64, f64, f64)> {
        let scale = self.window_scale(win)?;
        self.with_session(None, |s| s.a11y_range_rect(win, stamp, loc, len))
            .map(|(x, y, w, h)| (x / scale, y / scale, w / scale, h / scale))
    }

    /// 无障碍：视图里一点（点）落在文本的哪个下标上。只读 Session，不派发效果。
    pub fn a11y_index_at(&self, win: WindowId, stamp: u64, pt: (f64, f64)) -> Option<usize> {
        let scale = self.window_scale(win)?;
        self.with_session(None, |s| {
            s.a11y_index_at(win, stamp, (pt.0 * scale, pt.1 * scale))
        })
    }

    /// 无障碍：tab 条和侧栏上的元素，kelp.h 的 JSON。只读 Session，不派发效果。
    pub fn a11y_chrome(&self, win: WindowId) -> Option<String> {
        self.with_session(None, |s| s.a11y_chrome(win).map(|c| c.to_json()))
    }

    fn window_scale(&self, win: WindowId) -> Option<f64> {
        let windows = self.windows.borrow();
        windows.iter().find(|w| w.id == win).map(|w| w.scale)
    }

    /// `win` 的活动 pane 的文字（Services、无障碍）。借一下 Session 拿到来源就放掉，读快照、锁内核
    /// 都在借用之外。
    pub fn view_text(&self, win: WindowId) -> Option<std::rc::Rc<ViewText>> {
        self.with_session(None, |s| s.view_text(win))
    }

    /// `kelp_app_free` 之前：停掉后台的东西，之后不再叫醒 Swift。
    pub fn shutdown(&self) {
        self.waker.close();
        self.with_session((), Session::shutdown);
    }

    /// 派发到队列为空，最后给要画帧的窗口各发一个 REQUEST_FRAME（§3.6）。派发中被调回时
    /// 什么也不做：效果留在队列里，外层接着取。
    fn flush(&self) {
        if self.dispatching.replace(true) {
            return;
        }
        // 派发中途 panic（release 构建由 entry 接住）也要复位，否则之后再也不派发，
        // kelp_app_free 也一直拒绝释放。
        let _reset = Reset(&self.dispatching);
        let mut batch = self.batch.take();
        let mut frames = self.frames.take();
        let mut first = true;
        loop {
            let taken = self.with_session(false, |s| {
                // 原生 tab 栏：每次派发前比一次，变了才发（macos-shell.md §3.6 第 4a 阶段）。
                s.sync_native_chrome();
                // 要恢复的内容：每次派发只比一次，同一次派发里每个窗口最多发一次。
                if std::mem::replace(&mut first, false) {
                    s.sync_restorable();
                }
                EffectQueue::drain(s, |s| s.effects(), |_, effect| batch.push(effect));
                if batch.is_empty() {
                    s.take_frames_wanted(&mut frames);
                }
                true
            });
            if !taken {
                break;
            }
            if !batch.is_empty() {
                for effect in batch.drain(..) {
                    self.emit(&effect);
                }
            } else if !frames.is_empty() {
                for win in frames.drain(..) {
                    self.emit_frame(win);
                }
            } else {
                break;
            }
        }
        batch.clear();
        frames.clear();
        self.batch.replace(batch);
        self.frames.replace(frames);
    }

    fn window_ud(&self, id: WindowId) -> Option<*mut c_void> {
        self.windows
            .borrow()
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.ud)
    }

    fn emit_frame(&self, id: WindowId) {
        match self.window_ud(id) {
            Some(ud) => self.send(ud, abi::EFFECT_REQUEST_FRAME, EffectData::zeroed(), "frame"),
            None => debug!("no window {id:?} to redraw"),
        }
    }

    fn emit(&self, effect: &Effect) {
        match effect {
            Effect::App(AppEffect::Quit | AppEffect::QuitRelaunch) => self.quitting.set(true),
            // 先关上再交给 Swift：discardMarkedText 期间输入法同步回调进来的也挡住。
            Effect::Window(id, WindowEffect::ImeCancel) => self.close_ime(*id),
            _ => {}
        }
        self.deliver(effect);
        // dialog::Effect::Dismiss 的约定：收起以后自己回报一次取消，不等 Swift 的完成回调，回调
        // 万一不来队列也不会卡住。回调来了就是重复的那条，id 已经过期，什么也不做。
        if let Effect::Window(_, WindowEffect::DismissSheet(id)) = effect {
            self.dialog_result(*id, abi::ANSWER_CANCEL);
        }
    }

    fn deliver(&self, effect: &Effect) {
        // SHOW_DIALOG、POPUP_MENU 的 JSON 和 BEGIN_INLINE_EDIT 指着的结构借自这里，活到回调结束。
        let mut scratch = Scratch::default();
        let (ud, (tag, data)) = match effect {
            Effect::App(e) => (std::ptr::null_mut(), app_effect(e)),
            Effect::Window(id, e) => {
                let converted = window_effect(e, &mut scratch);
                let Some(ud) = self.window_ud(*id) else {
                    debug!("no window {id:?} for {effect:?}");
                    return;
                };
                (ud, converted)
            }
        };
        self.send(ud, tag, data, effect);
    }

    /// 交给 Swift。`data` 里的指针借自 `what`（或者是空的），回调期间有效。
    fn send(&self, win_ud: *mut c_void, tag: u32, data: EffectData, what: impl std::fmt::Debug) {
        let effect = KelpEffect { tag, data };
        assert_no_kernel_lock("calling the host's effect");
        // SAFETY: 主线程；不借着 Session（Swift 可以调回 kelp_*）；effect 活到回调结束。
        let handled = unsafe { (self.host.effect)(self.host.ud, win_ud, &effect) };
        if !handled {
            debug!("the host did not handle {what:?}");
        }
    }
}

/// drop 时把标志放回 false。
struct Reset<'a>(&'a Cell<bool>);

impl Drop for Reset<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// [`App::call_window`] 交给闭包的窗口记录。
pub struct WindowEntryView {
    pub id: WindowId,
    pub scale: f64,
    pub pointer: Option<(f64, f64)>,
}

impl WindowEntryView {
    /// 把点换成像素交给 Session。`drop_small`：比上次动不到 1 像素时不交（§3.4，照 Ghostty）。
    pub fn move_pointer(&mut self, s: &mut Session, pt: (f64, f64), drop_small: bool) {
        let px = (pt.0 * self.scale, pt.1 * self.scale);
        if let Some(last) = self.pointer
            && ((px.0 - last.0).abs() < 1.0 && (px.1 - last.1).abs() < 1.0)
            && (drop_small || px == last)
        {
            return;
        }
        self.pointer = Some(px);
        s.pointer_moved(self.id, px);
    }
}

fn core_factory() -> Option<setup::CoreFactory> {
    Some(Box::new(|config| {
        Box::new(kelp_vt::Terminal::new(config.clone()))
    }))
}

fn string(bytes: Option<&[u8]>) -> EffectData {
    let mut d = EffectData::zeroed();
    d.string = bytes.map_or(KelpString::NULL, KelpString::borrow);
    d
}

fn rect(r: &kelp_render::ui::Rect) -> KelpRect {
    KelpRect {
        x: r.x.into(),
        y: r.y.into(),
        w: r.w.into(),
        h: r.h.into(),
    }
}

/// 查找的进度 → kelp.h 的 `kelp_find_status_s`：没有当前项是 UINT32_MAX。
fn find_status(s: &kelp_appcore::find::Status) -> abi::KelpFindStatus {
    let flags = [
        (s.searching, abi::FIND_SEARCHING),
        (s.capped, abi::FIND_CAPPED),
        (s.too_long, abi::FIND_TOO_LONG),
        (s.stepped, abi::FIND_STEPPED),
    ]
    .into_iter()
    .filter(|&(on, _)| on)
    .fold(0, |acc, (_, bit)| acc | bit);
    abi::KelpFindStatus {
        total: s.total,
        current: s.current.unwrap_or(u32::MAX),
        flags,
    }
}

/// 缩略图 → kelp.h 的 thumb、thumb_w、thumb_h、thumb_stride。像素借自效果，回调期间有效。没有时
/// 是 NULL 和三个 0。
fn thumb_parts(thumb: Option<&Thumbnail>) -> (*const u8, u32, u32, u32) {
    match thumb {
        Some(t) => (t.rgba.as_ptr(), t.width, t.height, t.width * 4),
        None => (std::ptr::null(), 0, 0, 0),
    }
}

/// 版本号显示在 tooltip 和无障碍的 help 里，最多这么多字符。
const MAX_VERSION_CHARS: usize = 32;

/// `kelp_app_set_installed_version` 的参数 → "有新版本"的状态（规则见 kelp.h）。
fn installed_update(version: Option<&str>, change: u8) -> Option<UpdateInfo> {
    let kind = match change {
        abi::INSTALLED_SAME => return None,
        abi::INSTALLED_NEW_BUILD => UpdateKind::NewBuild,
        abi::INSTALLED_NEW_VERSION => UpdateKind::NewVersion,
        other => {
            warn!("kelp_app_set_installed_version: unknown change {other}; taken as same");
            return None;
        }
    };
    // 版本号来自新包的 Info.plist，照样清理：去掉看不见的字符，限长。
    let version = version
        .map(|v| sanitize::clean(v, MAX_VERSION_CHARS))
        .unwrap_or_default();
    let kind = if version.is_empty() {
        UpdateKind::NewBuild
    } else {
        kind
    };
    Some(UpdateInfo { version, kind })
}

fn app_effect(e: &AppEffect) -> (u32, EffectData) {
    let none = EffectData::zeroed;
    match e {
        AppEffect::DockBadge(label) => (
            abi::EFFECT_DOCK_BADGE,
            string(label.as_deref().map(str::as_bytes)),
        ),
        AppEffect::RequestAttention => (abi::EFFECT_REQUEST_ATTENTION, none()),
        AppEffect::Activate => (abi::EFFECT_ACTIVATE, none()),
        AppEffect::OpenTextEditor(path) => (
            abi::EFFECT_OPEN_TEXT_EDITOR,
            string(Some(path.as_os_str().as_encoded_bytes())),
        ),
        AppEffect::SettingsFailed(reason) => {
            (abi::EFFECT_SETTINGS_FAILED, string(Some(reason.as_bytes())))
        }
        AppEffect::OpenSettingsWindow => (abi::EFFECT_OPEN_SETTINGS_WINDOW, none()),
        AppEffect::ShortcutsChanged => (abi::EFFECT_SHORTCUTS_CHANGED, none()),
        AppEffect::ReplyTerminate(ok) => {
            let mut d = none();
            d.ok = *ok;
            (abi::EFFECT_REPLY_TERMINATE, d)
        }
        AppEffect::Quit => (abi::EFFECT_QUIT, none()),
        AppEffect::QuitRelaunch => (abi::EFFECT_QUIT_RELAUNCH, none()),
        AppEffect::HandoffAbandoned => (abi::EFFECT_HANDOFF_ABANDONED, none()),
        AppEffect::OpenRemotePanel => (abi::EFFECT_OPEN_REMOTE_PANEL, none()),
        AppEffect::RemoteState(view) => (abi::EFFECT_REMOTE_STATE, string(Some(view.as_bytes()))),
        AppEffect::NewWindow(seed) => {
            let mut d = none();
            d.id = *seed;
            (abi::EFFECT_NEW_WINDOW, d)
        }
    }
}

/// sheet 交给 Swift 的 JSON（`include/kelp.h` 的 `kelp_dialog_s`）。
fn sheet_json(sheet: &SheetSpec) -> String {
    match sheet {
        SheetSpec::Dialog(d) => serde_json::json!({
            "kind": "confirm",
            "title": d.title,
            "body": d.body,
            "confirm": d.confirm_label,
            "cancel": d.cancel_label,
        }),
        SheetSpec::Notice(n) => serde_json::json!({
            "kind": "notice",
            "title": n.title,
            "body": n.body,
        }),
    }
    .to_string()
}

/// TABS_CHANGED 的 JSON（`include/kelp.h`）。标题原样给，可能带路径、主机名，只在这次回调里用。
fn tabs_json(tabs: &[NativeTab], active: Option<TabId>) -> String {
    let status = |s: TabStatus| match s {
        TabStatus::Working => "working",
        TabStatus::Blocked(_) => "blocked",
        TabStatus::Done => "done",
        TabStatus::DoneSeen => "done_seen",
        TabStatus::Error => "error",
        TabStatus::Bell => "bell",
    };
    let tabs: Vec<_> = tabs
        .iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id.get(),
                "title": t.title,
                "status": t.status.map(status),
                "tooltip": t.tooltip,
                "detail": t.detail,
                "exited": t.exited,
            })
        })
        .collect();
    serde_json::json!({ "active": active.map(TabId::get), "tabs": tabs }).to_string()
}

/// 效果的数据借用的东西：JSON，和 BEGIN_INLINE_EDIT 的指针指着的结构。派发时放在栈上，活到
/// 回调结束。
struct Scratch {
    json: String,
    inline_edit: KelpInlineEdit,
    pane_drag: KelpPaneDrag,
    tab_drag: KelpTabDrag,
    drag_image: KelpDragImage,
    term_notify: KelpTermNotify,
}

impl Default for Scratch {
    fn default() -> Self {
        Scratch {
            json: String::new(),
            inline_edit: KelpInlineEdit {
                id: 0,
                rect: KelpRect::default(),
                font_size: 0.0,
                font_weight: 0.0,
                text: KelpString::NULL,
            },
            pane_drag: KelpPaneDrag {
                pane: 0,
                rect: KelpRect::default(),
                title: KelpString::NULL,
                thumb: std::ptr::null(),
                thumb_w: 0,
                thumb_h: 0,
                thumb_stride: 0,
            },
            tab_drag: KelpTabDrag {
                tab: 0,
                rect: KelpRect::default(),
                title: KelpString::NULL,
                thumb: std::ptr::null(),
                thumb_w: 0,
                thumb_h: 0,
                thumb_stride: 0,
            },
            drag_image: KelpDragImage {
                id: 0,
                thumb: std::ptr::null(),
                thumb_w: 0,
                thumb_h: 0,
                thumb_stride: 0,
                kind: 0,
            },
            term_notify: KelpTermNotify {
                tab: 0,
                title: KelpString::NULL,
                subtitle: KelpString::NULL,
                body: KelpString::NULL,
                silent: false,
            },
        }
    }
}

/// 窗口效果的 C 形式。JSON 写进 `scratch.json`，就地改名、拖 pane、拖 tab、拖动图像、终端通知的结构
/// 写进 `scratch` 里对应的那一项，数据借用它们
/// （和效果自己的字符串、像素）。
fn window_effect(e: &WindowEffect, scratch: &mut Scratch) -> (u32, EffectData) {
    let mut d = EffectData::zeroed();
    let tag = match e {
        WindowEffect::SetTitle(title) => {
            d = string(Some(title.as_bytes()));
            abi::EFFECT_SET_TITLE
        }
        WindowEffect::ToggleFullscreen => abi::EFFECT_TOGGLE_FULLSCREEN,
        WindowEffect::SetMinSize(w, h) => {
            d.size = abi::KelpSize {
                w: (*w).into(),
                h: (*h).into(),
            };
            abi::EFFECT_SET_MIN_SIZE
        }
        WindowEffect::SetAppearance(a) => {
            d.appearance = match a {
                None => abi::APPEARANCE_SYSTEM,
                Some(Appearance::Light) => abi::APPEARANCE_LIGHT,
                Some(Appearance::Dark) => abi::APPEARANCE_DARK,
            };
            abi::EFFECT_SET_APPEARANCE
        }
        WindowEffect::SetBackground { rgb, opacity } => {
            d.background = abi::KelpBackground {
                r: rgb[0],
                g: rgb[1],
                b: rgb[2],
                opacity: *opacity,
            };
            abi::EFFECT_SET_BACKGROUND
        }
        WindowEffect::SetBackdrop { blur } => {
            d.backdrop = abi::KelpBackdrop { blur: *blur };
            abi::EFFECT_SET_BACKDROP
        }
        WindowEffect::SetCursor(shape) => {
            d.cursor = match shape {
                CursorShape::Default => abi::CURSOR_DEFAULT,
                CursorShape::Pointer => abi::CURSOR_POINTER,
                CursorShape::ColResize => abi::CURSOR_COL_RESIZE,
                CursorShape::RowResize => abi::CURSOR_ROW_RESIZE,
                CursorShape::OpenHand => abi::CURSOR_OPEN_HAND,
            };
            abi::EFFECT_SET_CURSOR
        }
        WindowEffect::SetImeRect(r) => {
            d.rect = rect(r);
            abi::EFFECT_SET_IME_RECT
        }
        WindowEffect::ImeCancel => abi::EFFECT_IME_CANCEL,
        WindowEffect::SetTooltip(text) => {
            d = string(text.as_deref().map(str::as_bytes));
            abi::EFFECT_SET_TOOLTIP
        }
        WindowEffect::TitlebarPress => abi::EFFECT_TITLEBAR_PRESS,
        WindowEffect::Close => abi::EFFECT_CLOSE_WINDOW,
        WindowEffect::ShowSheet { id, sheet } => {
            scratch.json = sheet_json(sheet);
            d.dialog = abi::KelpDialog {
                id: *id,
                json: KelpString::borrow(scratch.json.as_bytes()),
            };
            abi::EFFECT_SHOW_DIALOG
        }
        WindowEffect::DismissSheet(id) => {
            d.id = *id;
            abi::EFFECT_DISMISS_DIALOG
        }
        WindowEffect::PopupMenu { items, at, facts } => {
            scratch.json = menu::popup_json(items, *facts);
            let (x, y) = *at;
            d.popup_menu = abi::KelpPopupMenu {
                x,
                y,
                json: KelpString::borrow(scratch.json.as_bytes()),
            };
            abi::EFFECT_POPUP_MENU
        }
        WindowEffect::BeginInlineEdit {
            id,
            rect: r,
            font_size,
            font_weight,
            text,
        } => {
            scratch.inline_edit = KelpInlineEdit {
                id: *id,
                rect: rect(r),
                font_size: *font_size,
                font_weight: *font_weight,
                text: KelpString::borrow(text.as_bytes()),
            };
            d.inline_edit = &scratch.inline_edit;
            abi::EFFECT_BEGIN_INLINE_EDIT
        }
        WindowEffect::BeginPaneDrag {
            pane,
            rect: r,
            title,
            thumb,
        } => {
            let (thumb, thumb_w, thumb_h, thumb_stride) = thumb_parts(thumb.as_ref());
            scratch.pane_drag = KelpPaneDrag {
                pane: pane.get(),
                rect: rect(r),
                title: KelpString::borrow(title.as_bytes()),
                thumb,
                thumb_w,
                thumb_h,
                thumb_stride,
            };
            d.pane_drag = &scratch.pane_drag;
            abi::EFFECT_BEGIN_PANE_DRAG
        }
        WindowEffect::BeginTabDrag {
            tab,
            rect: r,
            title,
            thumb,
        } => {
            let (thumb, thumb_w, thumb_h, thumb_stride) = thumb_parts(thumb.as_ref());
            scratch.tab_drag = KelpTabDrag {
                tab: tab.get(),
                rect: rect(r),
                title: KelpString::borrow(title.as_bytes()),
                thumb,
                thumb_w,
                thumb_h,
                thumb_stride,
            };
            d.tab_drag = &scratch.tab_drag;
            abi::EFFECT_BEGIN_TAB_DRAG
        }
        WindowEffect::DragImage { kind, id, thumb } => {
            let (thumb, thumb_w, thumb_h, thumb_stride) = thumb_parts(Some(thumb));
            scratch.drag_image = KelpDragImage {
                id: *id,
                thumb,
                thumb_w,
                thumb_h,
                thumb_stride,
                kind: match kind {
                    DropKind::Tab => abi::DROP_TAB,
                    DropKind::Pane => abi::DROP_PANE,
                },
            };
            d.drag_image = &scratch.drag_image;
            abi::EFFECT_DRAG_IMAGE
        }
        WindowEffect::EndInlineEdit { id, keep } => {
            d.inline_edit_end = abi::KelpInlineEditEnd {
                id: *id,
                keep: *keep,
            };
            abi::EFFECT_END_INLINE_EDIT
        }
        WindowEffect::TabsChanged { tabs, active } => {
            scratch.json = tabs_json(tabs, *active);
            d.string = KelpString::borrow(scratch.json.as_bytes());
            abi::EFFECT_TABS_CHANGED
        }
        WindowEffect::FindShow {
            query,
            case_sensitive,
            focus,
        } => {
            d.find_bar = abi::KelpFindBar {
                query: KelpString::borrow(query.as_bytes()),
                case_sensitive: *case_sensitive,
                focus: *focus,
            };
            abi::EFFECT_FIND_SHOW
        }
        WindowEffect::FindHide => abi::EFFECT_FIND_HIDE,
        WindowEffect::FindStatus(status) => {
            d.find_status = find_status(status);
            abi::EFFECT_FIND_STATUS
        }
        WindowEffect::FindFrame(r) => {
            d.rect = rect(r);
            abi::EFFECT_FIND_FRAME
        }
        WindowEffect::RestorableChanged => abi::EFFECT_RESTORABLE_CHANGED,
        WindowEffect::AgentNotify { tab, kind, title } => {
            d.agent_notify = abi::KelpAgentNotify {
                tab: tab.get(),
                kind: match kind {
                    Notice::Blocked => abi::AGENT_NOTIFY_BLOCKED,
                    Notice::Done => abi::AGENT_NOTIFY_DONE,
                },
                title: KelpString::borrow(title.as_bytes()),
            };
            abi::EFFECT_AGENT_NOTIFY
        }
        WindowEffect::TermNotify {
            tab,
            title,
            subtitle,
            body,
            silent,
        } => {
            // 空的给 {NULL, 0}（kelp.h），不给空 String 的悬空指针。
            let text = |s: &String| {
                if s.is_empty() {
                    KelpString::NULL
                } else {
                    KelpString::borrow(s.as_bytes())
                }
            };
            scratch.term_notify = KelpTermNotify {
                tab: tab.get(),
                title: text(title),
                subtitle: text(subtitle),
                body: text(body),
                silent: *silent,
            };
            d.term_notify = &scratch.term_notify;
            abi::EFFECT_TERM_NOTIFY
        }
    };
    (tag, d)
}

/// JSON 录制与原生终端输入使用同一逻辑键转换；窄整数和 modifier 位不允许截断。
fn recorded_shortcut(key: &serde_json::Value) -> Result<kelp_appcore::shortcuts::Stroke, String> {
    let number = |name: &str, optional: bool| -> Result<u64, String> {
        match key.get(name) {
            None if optional => Ok(0),
            Some(value) => value
                .as_u64()
                .ok_or_else(|| format!("Invalid shortcut key field: {name}.")),
            None => Err(format!("Missing shortcut key field: {name}.")),
        }
    };
    let action =
        u8::try_from(number("action", false)?).map_err(|_| "Invalid shortcut key action.")?;
    if action != abi::ACTION_PRESS {
        return Err("Press a key to record a shortcut.".into());
    }
    let mods = u32::try_from(number("mods", false)?).map_err(|_| "Invalid shortcut modifiers.")?;
    let consumed_mods =
        u32::try_from(number("consumed_mods", true)?).map_err(|_| "Invalid consumed modifiers.")?;
    let allowed = abi::MOD_SHIFT | abi::MOD_CTRL | abi::MOD_ALT | abi::MOD_SUPER;
    if (mods | consumed_mods) & !allowed != 0 {
        return Err("Unsupported shortcut modifier.".into());
    }
    let keycode =
        u16::try_from(number("keycode", false)?).map_err(|_| "Invalid shortcut key code.")?;
    let unshifted_codepoint = u32::try_from(number("unshifted_codepoint", true)?)
        .map_err(|_| "Invalid shortcut code point.")?;
    let text = match key.get("text") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) => Some(text.as_str()),
        _ => return Err("Invalid shortcut key text.".into()),
    };
    match key.get("composing") {
        None | Some(serde_json::Value::Bool(false)) => {}
        _ => return Err("Finish text composition before recording a shortcut.".into()),
    }
    let input = crate::keys::key_input(&crate::keys::Parts {
        action,
        mods,
        consumed_mods,
        keycode,
        text,
        unshifted_codepoint,
    })
    .ok_or("Invalid shortcut key.")?;
    if input.modifier_only {
        return Err("Press a non-modifier key to record a shortcut.".into());
    }
    kelp_appcore::shortcuts::Stroke::record(input.event.logical, input.mods).map_err(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abi::{KelpClipboardSnapshot, KelpHost, KelpPngRefused};

    unsafe extern "C" fn wakeup(_: *mut c_void) {}
    thread_local! {
        /// 收到效果时在这个窗口上嵌套调一次 call_window，把 scale 改成 3。
        static NESTED: Cell<Option<(*const App, WindowId)>> = const { Cell::new(None) };
        /// 收到的 AGENT_NOTIFY。
        static NOTICES: std::cell::RefCell<Vec<SeenNotice>> =
            const { std::cell::RefCell::new(Vec::new()) };
        /// 收到的 TERM_NOTIFY。
        static TERM_NOTICES: std::cell::RefCell<Vec<SeenTermNotice>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    /// win_ud、tab、kind、标题。
    type SeenNotice = (usize, u64, u8, Vec<u8>);
    /// win_ud、tab、标题、副标题、正文（NULL 是 None）、不出声。
    type SeenTermNotice = (
        usize,
        u64,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        Option<Vec<u8>>,
        bool,
    );

    /// 效果里借来的字符串：NULL 是 None，长度一定是 0。
    fn bytes(s: KelpString) -> Option<Vec<u8>> {
        if s.ptr.is_null() {
            assert_eq!(s.len, 0);
            return None;
        }
        // SAFETY: 回调期间有效，长 len 字节。
        Some(unsafe { std::slice::from_raw_parts(s.ptr, s.len) }.to_vec())
    }

    unsafe extern "C" fn effect(_: *mut c_void, win_ud: *mut c_void, e: *const KelpEffect) -> bool {
        if let Some((app, id)) = NESTED.take() {
            // SAFETY: 测试里 app 活过整个派发。
            unsafe { &*app }.call_window(id, (), |_, w| w.scale = 3.0);
        }
        // SAFETY: e 在这次回调期间有效；AGENT_NOTIFY 填的是 agent_notify，title 借自效果。
        let e = unsafe { &*e };
        if e.tag == abi::EFFECT_AGENT_NOTIFY {
            let n = unsafe { e.data.agent_notify };
            let title = if n.title.len == 0 {
                Vec::new()
            } else {
                unsafe { std::slice::from_raw_parts(n.title.ptr, n.title.len) }.to_vec()
            };
            NOTICES.with_borrow_mut(|v| v.push((win_ud as usize, n.tab, n.kind, title)));
        }
        if e.tag == abi::EFFECT_TERM_NOTIFY {
            // SAFETY: TERM_NOTIFY 填的是 term_notify，指着 scratch，回调期间有效。
            let n = unsafe { *e.data.term_notify };
            let seen = (
                win_ud as usize,
                n.tab,
                bytes(n.title),
                bytes(n.subtitle),
                bytes(n.body),
                n.silent,
            );
            TERM_NOTICES.with_borrow_mut(|v| v.push(seen));
        }
        true
    }
    unsafe extern "C" fn snapshot(_: *mut c_void) -> KelpClipboardSnapshot {
        KelpClipboardSnapshot::default()
    }
    unsafe extern "C" fn read(_: *mut c_void) -> KelpString {
        KelpString::NULL
    }
    unsafe extern "C" fn read_png(_: *mut c_void, _: *mut KelpPngRefused) -> KelpString {
        KelpString::NULL
    }
    unsafe extern "C" fn free(_: *mut c_void, _: KelpString) {}
    unsafe extern "C" fn write(_: *mut c_void, _: KelpString) {}

    fn test_fns() -> HostFns {
        let host = KelpHost {
            wakeup: Some(wakeup),
            effect: Some(effect),
            clipboard_snapshot: Some(snapshot),
            clipboard_read_text: Some(read),
            clipboard_read_file_urls: Some(read),
            clipboard_read_png: Some(read_png),
            free_string: Some(free),
            clipboard_write: Some(write),
        };
        HostFns::new(&host, std::ptr::null_mut()).unwrap()
    }

    /// 不碰用户配置的 App：配置和状态都在 `dir` 里。
    fn test_app(dir: &std::path::Path) -> App {
        let args = Args {
            config_dir: Some(dir.to_owned()),
            state_dir: Some(dir.to_owned()),
            ..Args::default()
        };
        App::new(test_fns(), &args)
    }

    #[test]
    fn shortcuts_settings_refresh_uses_the_same_live_snapshot_as_menus() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[shortcuts]\nnew_tab=['ctrl+t']").unwrap();
        let app = test_app(dir.path());
        let view: serde_json::Value = serde_json::from_str(&app.config_open()).unwrap();
        let new_tab = |view: &serde_json::Value| {
            view["shortcuts"]["commands"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == "new_tab")
                .unwrap()["bindings"][0]["display"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(new_tab(&view), "⌃T");
        std::fs::write(&path, "[shortcuts]\nnew_tab=['ctrl+cmd+t']").unwrap();
        let view: serde_json::Value =
            serde_json::from_str(&app.config_event(r#"{"action":"refresh"}"#).unwrap()).unwrap();
        assert_eq!(new_tab(&view), "⌃⌘T");
        assert!(app.with_session(false, |s| {
            s.shortcuts()
                .mac_shortcut(kelp_appcore::commands::Action::NewTab)
                .unwrap()
                .control
        }));
        std::fs::write(&path, "[shortcuts]\nnew_tab=['cmd+d']").unwrap();
        let view: serde_json::Value =
            serde_json::from_str(&app.config_event(r#"{"action":"refresh"}"#).unwrap()).unwrap();
        assert_eq!(new_tab(&view), "⌃⌘T");
        assert!(
            view["notice"]
                .as_str()
                .unwrap()
                .contains("already assigned")
        );
        app.shutdown();
    }

    fn shortcut_event(app: &App, event: serde_json::Value) -> serde_json::Value {
        serde_json::from_str(&app.config_event(&event.to_string()).unwrap()).unwrap()
    }

    #[test]
    fn shortcut_record_normalizes_without_writing_or_refreshing_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "# original\n").unwrap();
        let app = test_app(dir.path());
        app.config_open();
        let revision = app.with_session(0, |s| s.shortcuts_revision());
        let external = "[shortcuts]\nnew_tab=['ctrl+t']\n";
        std::fs::write(&path, external).unwrap();
        let view = shortcut_event(
            &app,
            serde_json::json!({
                "action": "shortcuts_record", "request_id": "record-1",
                "key": {"action": 1, "mods": abi::MOD_SUPER, "keycode": 17, "text": "t", "unshifted_codepoint": 116}
            }),
        );
        assert_eq!(view["shortcuts"]["result"]["status"], "recorded");
        assert_eq!(view["shortcuts"]["result"]["request_id"], "record-1");
        assert_eq!(view["shortcuts"]["result"]["binding"]["value"], "cmd+t");
        assert_eq!(app.with_session(0, |s| s.shortcuts_revision()), revision);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
        app.shutdown();
    }

    #[test]
    fn shortcut_record_rejects_repeat_modifiers_and_lossy_numeric_fields() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        app.config_open();
        for (index, (field, value)) in [
            ("action", json!(abi::ACTION_REPEAT)),
            ("action", json!(257)),
            ("action", json!(1.5)),
            ("mods", json!(1_u64 << 32)),
            ("mods", json!(128)),
            ("mods", json!(-1)),
            ("mods", json!(true)),
            ("consumed_mods", json!(128)),
            ("keycode", json!(65536)),
            ("keycode", json!(56)),
            ("unshifted_codepoint", json!(1_u64 << 32)),
            ("text", json!(1)),
            ("composing", json!(true)),
        ]
        .into_iter()
        .enumerate()
        {
            let mut key = json!({"action": 1, "mods": abi::MOD_SUPER, "keycode": 17, "text": "t", "unshifted_codepoint": 116});
            key[field] = value;
            let id = format!("invalid-{index}");
            let view = shortcut_event(
                &app,
                json!({"action": "shortcuts_record", "request_id": id, "key": key}),
            );
            assert_eq!(view["shortcuts"]["result"]["status"], "invalid", "{field}");
            assert_eq!(view["shortcuts"]["result"]["request_id"], id);
        }
        assert!(!dir.path().join("config.toml").exists());
        app.shutdown();
    }

    #[test]
    fn shortcut_save_conflict_replace_and_stale_use_one_live_snapshot() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "# keep this comment\n").unwrap();
        let app = test_app(dir.path());
        let opened: serde_json::Value = serde_json::from_str(&app.config_open()).unwrap();
        let saved = shortcut_event(
            &app,
            json!({"action": "shortcuts_set", "request_id": "save",
            "revision": opened["shortcuts"]["revision"], "command": "new_tab", "shortcuts": ["ctrl+cmd+t"], "replace_conflicts": false}),
        );
        assert_eq!(saved["shortcuts"]["result"]["status"], "saved");
        assert!(app.with_session(false, |s| {
            s.shortcuts()
                .mac_shortcut(commands::Action::NewTab)
                .unwrap()
                .control
        }));
        let before_conflict = std::fs::read_to_string(&path).unwrap();
        let mut proposal = json!({"action": "shortcuts_set", "request_id": "conflict",
            "revision": saved["shortcuts"]["revision"], "command": "new_tab", "shortcuts": ["cmd+d"], "replace_conflicts": false});
        let conflict = shortcut_event(&app, proposal.clone());
        assert_eq!(conflict["shortcuts"]["result"]["status"], "conflict");
        assert_eq!(conflict["shortcuts"]["result"]["can_replace"], true);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before_conflict);
        proposal["request_id"] = json!("replace");
        proposal["replace_conflicts"] = json!(true);
        let replaced = shortcut_event(&app, proposal);
        assert_eq!(replaced["shortcuts"]["result"]["status"], "saved");
        let after_replace = std::fs::read_to_string(&path).unwrap();
        assert!(after_replace.contains("# keep this comment"));
        let external = format!("{after_replace}\n# external edit\n");
        std::fs::write(&path, &external).unwrap();
        let stale = shortcut_event(
            &app,
            json!({"action": "shortcuts_restore", "request_id": "stale",
            "revision": replaced["shortcuts"]["revision"], "command": "new_tab", "replace_conflicts": false}),
        );
        assert_eq!(stale["shortcuts"]["result"]["status"], "stale");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), external);
        let restored = shortcut_event(
            &app,
            json!({"action": "shortcuts_restore_all", "request_id": "restore-all",
            "revision": stale["shortcuts"]["revision"]}),
        );
        assert_eq!(restored["shortcuts"]["result"]["status"], "saved");
        assert!(!app.with_session(false, |s| s.shortcuts().customized("new_tab")));
        app.shutdown();
    }

    /// 同步回调（剪贴板）在借着 Session 时调用，Swift 在里面调回 kelp_* 就借不到：debug 构建
    /// 当场 panic（§3.3 (c)）。
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "called back from a synchronous host callback")]
    fn calling_back_from_a_synchronous_callback_panics() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        app.with_session((), |_| app.with_session((), |_| ()));
    }

    /// 效果回调里嵌套的 call_window 改了 scale：外层先写回、再派发，不会把新值盖掉。
    #[test]
    fn a_nested_call_window_keeps_its_writes() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        let id = WindowId(1);
        app.windows.borrow_mut().push(WindowEntry {
            id,
            ud: std::ptr::null_mut(),
            scale: 2.0,
            pointer: None,
            ime_closed: false,
            ime_dropped: 0,
        });
        NESTED.set(Some((&raw const app, id)));
        app.call_window(id, (), |s, _| {
            s.effects().push_app(AppEffect::RequestAttention);
        });
        assert!(NESTED.take().is_none(), "no effect was dispatched");
        assert_eq!(app.windows.borrow()[0].scale, 3.0);
    }

    /// AGENT_NOTIFY 经宿主的效果回调交出去：带着窗口的 win_ud、tab、kind 和标题。
    #[test]
    fn agent_notices_reach_the_host_with_their_fields() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        let id = WindowId(1);
        app.windows.borrow_mut().push(WindowEntry {
            id,
            ud: 0x77 as *mut c_void,
            scale: 2.0,
            pointer: None,
            ime_closed: false,
            ime_dropped: 0,
        });
        NOTICES.take();
        app.call_window(id, (), |s, _| {
            let notice = |tab, kind, title: &str| WindowEffect::AgentNotify {
                tab: TabId::from_raw(tab),
                kind,
                title: title.into(),
            };
            s.effects().push_window(id, notice(5, Notice::Done, "zsh"));
            s.effects().push_window(id, notice(6, Notice::Blocked, ""));
        });
        assert_eq!(
            NOTICES.take(),
            [
                (0x77, 5, abi::AGENT_NOTIFY_DONE, b"zsh".to_vec()),
                (0x77, 6, abi::AGENT_NOTIFY_BLOCKED, Vec::new()),
            ]
        );
    }

    /// TERM_NOTIFY 经宿主的效果回调交出去：带着窗口的 win_ud、tab、三段文字和 silent；空的文字
    /// 是 {NULL, 0}。
    #[test]
    fn term_notices_reach_the_host_with_their_fields() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        let id = WindowId(1);
        app.windows.borrow_mut().push(WindowEntry {
            id,
            ud: 0x77 as *mut c_void,
            scale: 2.0,
            pointer: None,
            ime_closed: false,
            ime_dropped: 0,
        });
        TERM_NOTICES.take();
        app.call_window(id, (), |s, _| {
            let notice =
                |tab, title: &str, subtitle: &str, body: &str, silent| WindowEffect::TermNotify {
                    tab: TabId::from_raw(tab),
                    title: title.into(),
                    subtitle: subtitle.into(),
                    body: body.into(),
                    silent,
                };
            s.effects()
                .push_window(id, notice(5, "Tests", "zsh", "All passed", true));
            s.effects().push_window(id, notice(6, "zsh", "", "", false));
        });
        let text = |s: &str| Some(s.as_bytes().to_vec());
        assert_eq!(
            TERM_NOTICES.take(),
            [
                (
                    0x77,
                    5,
                    text("Tests"),
                    text("zsh"),
                    text("All passed"),
                    true
                ),
                (0x77, 6, text("zsh"), None, None, false),
            ]
        );
    }

    /// 派发中途 panic 之后标志复位：之后还能派发，kelp_app_free 也不会一直拒绝。
    #[test]
    #[cfg(debug_assertions)]
    fn a_panic_during_dispatch_resets_the_flag() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        // 借着 Session 时 flush 里的 with_session 会 panic（debug 构建）。
        let held = app.session.borrow_mut();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| app.flush()));
        drop(held);
        assert!(caught.is_err());
        assert!(!app.is_dispatching());
    }

    #[test]
    fn start_counts_once() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        assert!(app.note_started());
        assert!(!app.note_started());
    }

    /// 拿着终端内核的锁调 Swift：debug 构建当场 panic。
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "calling the host's effect while holding a terminal lock")]
    fn effects_are_not_sent_under_a_terminal_lock() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        app.with_session((), |s| s.effects().push_app(AppEffect::RequestAttention));
        let core = kelp_term::sync::FairMutex::new(());
        let _locked = core.lock();
        app.flush();
    }

    /// 同步回调（剪贴板）也一样。
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "clipboard_write while holding a terminal lock")]
    fn synchronous_callbacks_are_not_made_under_a_terminal_lock() {
        use kelp_appcore::host::Host;

        let core = kelp_term::sync::FairMutex::new(());
        let _locked = core.lock();
        FfiHost(test_fns()).clipboard_write("x".into());
    }

    /// 派发中被调回时不嵌套派发，效果留给外层（这里没有外层，留在队列里）。
    #[test]
    fn a_flush_inside_a_dispatch_leaves_the_effects_queued() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        app.dispatching.set(true);
        app.call((), |s| s.effects().push_app(AppEffect::RequestAttention));
        assert!(!app.with_session(true, |s| s.effects().is_empty()));
        app.dispatching.set(false);
        app.flush();
        assert!(app.with_session(false, |s| s.effects().is_empty()));
    }

    #[test]
    fn args_take_the_directories_and_ignore_the_rest() {
        assert_eq!(Args::parse(None), Args::default());
        assert_eq!(
            Args::parse(Some(
                r#"{"config_dir": "/tmp/c", "state_dir": null, "future": 1}"#
            )),
            Args {
                config_dir: Some(PathBuf::from("/tmp/c")),
                ..Args::default()
            }
        );
        assert_eq!(
            Args::parse(Some(
                r#"{"paths": {"resources_dir": "/r", "cli_path": null}, "state_dir": "/s"}"#
            )),
            Args {
                state_dir: Some(PathBuf::from("/s")),
                resources_dir: Some(PathBuf::from("/r")),
                ..Args::default()
            }
        );
        assert_eq!(Args::parse(Some(r#"{"paths": "/r"}"#)), Args::default());
        assert_eq!(Args::parse(Some("not json")), Args::default());
        assert_eq!(Args::parse(Some("[1]")), Args::default());
        assert_eq!(Args::parse(Some(r#"{"config_dir": 3}"#)), Args::default());
        // 相对路径不认。
        assert_eq!(
            Args::parse(Some(
                r#"{"config_dir": "c", "state_dir": "./s", "paths": {"resources_dir": "r"}}"#
            )),
            Args::default()
        );
    }

    #[test]
    fn args_pick_the_pairing_store() {
        let store = |json: &str| Args::parse(Some(json)).remote_store;
        assert_eq!(
            store(r#"{"remote_store": "keychain"}"#),
            StoreKind::Keychain
        );
        assert_eq!(store(r#"{"remote_store": "file"}"#), StoreKind::File);
        for other in [
            r#"{}"#,
            r#"{"remote_store": null}"#,
            r#"{"remote_store": "Keychain"}"#,
            r#"{"remote_store": 1}"#,
        ] {
            assert_eq!(store(other), StoreKind::Memory, "{other}");
        }
        assert_eq!(Args::default().remote_store, StoreKind::Memory);
    }

    /// 面板：open 给整窗状态；open 之前、认不出的事件没有状态；关了以后事件也不认。用的是内存
    /// 存储（test_app 不给 remote_store），不碰钥匙串，也不选网络（不监听）。
    #[test]
    fn the_remote_panel_reports_its_state_through_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        assert_eq!(app.remote_event(r#"{"action":"refresh"}"#), None);
        let view: serde_json::Value =
            serde_json::from_str(&app.remote_open().expect("state")).unwrap();
        assert_eq!(view["phase"], "off");
        assert_eq!(view["network"], serde_json::Value::Null);
        assert_eq!(view["can_stop"], false);
        assert_eq!(view["can_reset"], false);
        assert_eq!(view["pairing"], serde_json::Value::Null);
        assert_eq!(view["message"], "Choose how your iPhone reaches this Mac.");
        assert!(view["available"]["lan"].is_boolean());
        assert!(view["devices"].as_array().unwrap().is_empty());
        let again = app.remote_event(r#"{"action":"refresh"}"#).expect("state");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&again).unwrap()["phase"],
            "off"
        );
        assert_eq!(app.remote_event("not json"), None);
        assert_eq!(
            app.remote_event(r#"{"action":"select","network":"wifi"}"#),
            None
        );
        app.remote_close();
        assert_eq!(app.remote_event(r#"{"action":"refresh"}"#), None);
        // 只发消息，不借 Session。
        app.with_session((), |_| {
            app.set_network(Some(r#"{"primary_interface":"en0"}"#))
        });
        dir.close().unwrap();
    }

    #[test]
    fn remote_effects_carry_their_tags_and_state() {
        let (tag, _) = app_effect(&AppEffect::OpenRemotePanel);
        assert_eq!(tag, abi::EFFECT_OPEN_REMOTE_PANEL);
        let state = AppEffect::RemoteState(r#"{"phase":"off"}"#.into());
        let (tag, d) = app_effect(&state);
        assert_eq!(tag, abi::EFFECT_REMOTE_STATE);
        // SAFETY: REMOTE_STATE 填的是 string，借自 state。
        let s = unsafe { d.string };
        // SAFETY: 同上，还活着。
        assert_eq!(
            unsafe { std::slice::from_raw_parts(s.ptr, s.len) },
            br#"{"phase":"off"}"#
        );
    }

    #[test]
    fn titles_are_borrowed_bytes() {
        let effect = WindowEffect::SetTitle("vim ~/a".into());
        let (tag, d) = window_effect(&effect, &mut Scratch::default());
        assert_eq!(tag, abi::EFFECT_SET_TITLE);
        // SAFETY: SET_TITLE 填的是 string。
        let s = unsafe { d.string };
        // SAFETY: 借自 effect，还活着。
        assert_eq!(
            unsafe { std::slice::from_raw_parts(s.ptr, s.len) },
            b"vim ~/a"
        );
    }

    #[test]
    fn a_missing_tooltip_or_badge_is_a_null_string() {
        let (_, d) = window_effect(&WindowEffect::SetTooltip(None), &mut Scratch::default());
        // SAFETY: SET_TOOLTIP 填的是 string。
        assert!(unsafe { d.string }.ptr.is_null());
        let (tag, d) = app_effect(&AppEffect::DockBadge(None));
        assert_eq!(tag, abi::EFFECT_DOCK_BADGE);
        // SAFETY: DOCK_BADGE 填的是 string。
        assert!(unsafe { d.string }.ptr.is_null());
    }

    /// tab 的两个效果：TABS_CHANGED 的 tab 列表是 JSON；BEGIN_TAB_DRAG 指着 scratch 里的
    /// kelp_tab_drag_s，带 tab 的编号、矩形和标题。
    #[test]
    fn tab_effects_have_c_forms() {
        let mut scratch = Scratch::default();
        let tabs = WindowEffect::TabsChanged {
            tabs: vec![
                NativeTab {
                    id: TabId::from_raw(3),
                    title: "zsh".into(),
                    status: None,
                    tooltip: None,
                    exited: true,
                    detail: None,
                },
                NativeTab {
                    id: TabId::from_raw(u64::MAX),
                    title: "claude".into(),
                    status: Some(TabStatus::Blocked(None)),
                    tooltip: Some("Waiting for you"),
                    exited: false,
                    detail: Some("Run /login to authenticate".into()),
                },
                NativeTab {
                    id: TabId::from_raw(7),
                    title: String::new(),
                    status: Some(TabStatus::DoneSeen),
                    tooltip: Some("Done"),
                    exited: false,
                    detail: None,
                },
                NativeTab {
                    id: TabId::from_raw(8),
                    title: "make".into(),
                    status: Some(TabStatus::Bell),
                    tooltip: Some("Bell rang"),
                    exited: false,
                    detail: None,
                },
            ],
            active: Some(TabId::from_raw(u64::MAX)),
        };
        let (tag, d) = window_effect(&tabs, &mut scratch);
        assert_eq!(tag, abi::EFFECT_TABS_CHANGED);
        // SAFETY: TABS_CHANGED 填的是 string，借自 scratch。
        let json = unsafe { std::slice::from_raw_parts(d.string.ptr, d.string.len) };
        let json: serde_json::Value = serde_json::from_slice(json).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "active": u64::MAX,
                "tabs": [
                    {"id": 3, "title": "zsh", "status": null, "tooltip": null, "detail": null,
                     "exited": true},
                    {"id": u64::MAX, "title": "claude", "status": "blocked",
                     "tooltip": "Waiting for you", "detail": "Run /login to authenticate",
                     "exited": false},
                    {"id": 7, "title": "", "status": "done_seen", "tooltip": "Done",
                     "detail": null, "exited": false},
                    {"id": 8, "title": "make", "status": "bell", "tooltip": "Bell rang",
                     "detail": null, "exited": false},
                ],
            })
        );
        let empty = WindowEffect::TabsChanged {
            tabs: Vec::new(),
            active: None,
        };
        let (_, d) = window_effect(&empty, &mut scratch);
        let json = unsafe { std::slice::from_raw_parts(d.string.ptr, d.string.len) };
        assert_eq!(json, br#"{"active":null,"tabs":[]}"#);

        let drag = WindowEffect::BeginTabDrag {
            tab: TabId::from_raw(9),
            rect: kelp_render::ui::Rect::new(1.0, 2.0, 3.0, 4.0),
            title: "zsh".into(),
            thumb: None,
        };
        let (tag, d) = window_effect(&drag, &mut scratch);
        assert_eq!(tag, abi::EFFECT_BEGIN_TAB_DRAG);
        // SAFETY: BEGIN_TAB_DRAG 填的是 tab_drag，指着 scratch。
        let t = unsafe { *d.tab_drag };
        assert_eq!(
            (t.tab, t.rect),
            (
                9,
                KelpRect {
                    x: 1.0,
                    y: 2.0,
                    w: 3.0,
                    h: 4.0
                }
            )
        );
        // SAFETY: title 借自效果的字符串，效果还活着。
        assert_eq!(
            unsafe { std::slice::from_raw_parts(t.title.ptr, t.title.len) },
            b"zsh"
        );
    }

    /// 右键菜单：位置原样（逻辑 pt），项是 JSON；就地改名：指针指着 scratch 里的结构，文字借自
    /// 效果；结束只带 id 和 keep。
    #[test]
    fn menus_and_inline_edits_have_c_forms() {
        use kelp_appcore::context_menu::{self, Facts};

        let mut scratch = Scratch::default();
        let popup = WindowEffect::PopupMenu {
            items: context_menu::grid_menu(None),
            at: (12.5, 40.0),
            facts: Facts::default(),
        };
        let (tag, d) = window_effect(&popup, &mut scratch);
        assert_eq!(tag, abi::EFFECT_POPUP_MENU);
        // SAFETY: POPUP_MENU 填的是 popup_menu，json 借自 scratch。
        let p = unsafe { d.popup_menu };
        assert_eq!((p.x, p.y), (12.5, 40.0));
        let bytes = unsafe { std::slice::from_raw_parts(p.json.ptr, p.json.len) };
        let items: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        assert_eq!(items[0]["title"], "Copy", "{items}");
        assert_eq!(items[0]["enabled"], false, "{items}");

        let begin = WindowEffect::BeginInlineEdit {
            id: 5,
            rect: kelp_render::ui::Rect {
                x: 10.0,
                y: 4.0,
                w: 120.0,
                h: 18.0,
            },
            font_size: 13.0,
            font_weight: 0.23,
            text: "zsh".into(),
        };
        let mut scratch = Scratch::default();
        let (tag, d) = window_effect(&begin, &mut scratch);
        assert_eq!(tag, abi::EFFECT_BEGIN_INLINE_EDIT);
        // SAFETY: BEGIN_INLINE_EDIT 填的是 inline_edit，指着 scratch。
        let e = unsafe { &*d.inline_edit };
        assert_eq!((e.id, e.font_size, e.font_weight), (5, 13.0, 0.23));
        assert_eq!(
            e.rect,
            KelpRect {
                x: 10.0,
                y: 4.0,
                w: 120.0,
                h: 18.0
            }
        );
        assert_eq!(
            unsafe { std::slice::from_raw_parts(e.text.ptr, e.text.len) },
            b"zsh"
        );

        let (tag, d) = window_effect(
            &WindowEffect::EndInlineEdit { id: 5, keep: true },
            &mut Scratch::default(),
        );
        assert_eq!(tag, abi::EFFECT_END_INLINE_EDIT);
        // SAFETY: END_INLINE_EDIT 填的是 inline_edit_end。
        assert_eq!(
            unsafe { d.inline_edit_end },
            abi::KelpInlineEditEnd { id: 5, keep: true }
        );
    }

    /// 查找栏的效果：FIND_SHOW 借出查询串，FIND_STATUS 没有当前项时是 UINT32_MAX、标志位按位或，
    /// FIND_FRAME 用 data.rect。
    #[test]
    fn find_effects_fill_their_union_members() {
        let show = WindowEffect::FindShow {
            query: "needle".into(),
            case_sensitive: true,
            focus: false,
        };
        let (tag, d) = window_effect(&show, &mut Scratch::default());
        assert_eq!(tag, abi::EFFECT_FIND_SHOW);
        // SAFETY: FIND_SHOW 填的是 find_bar，查询串借自效果，效果还在。
        let bar = unsafe { d.find_bar };
        assert_eq!((bar.case_sensitive, bar.focus), (true, false));
        // SAFETY: 同上。
        let query = unsafe { std::slice::from_raw_parts(bar.query.ptr, bar.query.len) };
        assert_eq!(query, b"needle");

        let status = |s| {
            let (tag, d) = window_effect(&WindowEffect::FindStatus(s), &mut Scratch::default());
            assert_eq!(tag, abi::EFFECT_FIND_STATUS);
            // SAFETY: FIND_STATUS 填的是 find_status。
            unsafe { d.find_status }
        };
        use kelp_appcore::find::Status;
        assert_eq!(
            status(Status::default()),
            abi::KelpFindStatus {
                total: 0,
                current: u32::MAX,
                flags: 0
            }
        );
        let all = Status {
            total: 1000,
            current: Some(2),
            searching: true,
            capped: true,
            too_long: true,
            stepped: true,
        };
        assert_eq!(
            status(all),
            abi::KelpFindStatus {
                total: 1000,
                current: 2,
                flags: abi::FIND_SEARCHING
                    | abi::FIND_CAPPED
                    | abi::FIND_TOO_LONG
                    | abi::FIND_STEPPED
            }
        );
        let only = |s: Status| status(s).flags;
        assert_eq!(
            only(Status {
                searching: true,
                ..Default::default()
            }),
            abi::FIND_SEARCHING
        );
        assert_eq!(
            only(Status {
                capped: true,
                ..Default::default()
            }),
            abi::FIND_CAPPED
        );
        assert_eq!(
            only(Status {
                too_long: true,
                ..Default::default()
            }),
            abi::FIND_TOO_LONG
        );
        assert_eq!(
            only(Status {
                stepped: true,
                ..Default::default()
            }),
            abi::FIND_STEPPED
        );

        let r = kelp_render::ui::Rect::new(10.0, 24.0, 300.0, 200.0);
        let (tag, d) = window_effect(&WindowEffect::FindFrame(r), &mut Scratch::default());
        assert_eq!(tag, abi::EFFECT_FIND_FRAME);
        // SAFETY: FIND_FRAME 填的是 rect。
        assert_eq!(unsafe { d.rect }, rect(&r));
        let (tag, _) = window_effect(&WindowEffect::FindHide, &mut Scratch::default());
        assert_eq!(tag, abi::EFFECT_FIND_HIDE);
    }

    /// 确认框和提示按头文件的 JSON 交出去，id 跟着；收起只带 id。
    #[test]
    fn sheets_are_json_with_their_id() {
        use kelp_appcore::dialog::{DialogSpec, NoticeKind, NoticeSpec};

        let json_of = |effect: &WindowEffect| {
            let mut buf = Scratch::default();
            let (tag, d) = window_effect(effect, &mut buf);
            assert_eq!(tag, abi::EFFECT_SHOW_DIALOG);
            // SAFETY: SHOW_DIALOG 填的是 dialog，json 借自 buf。
            let dialog = unsafe { d.dialog };
            let bytes = unsafe { std::slice::from_raw_parts(dialog.json.ptr, dialog.json.len) };
            let value: serde_json::Value = serde_json::from_slice(bytes).unwrap();
            (dialog.id, value)
        };
        let confirm = WindowEffect::ShowSheet {
            id: 7,
            sheet: SheetSpec::Dialog(DialogSpec {
                title: "Quit Kelp?".into(),
                body: "1 tab has a running process.".into(),
                confirm_label: "Quit".into(),
                cancel_label: "Cancel".into(),
            }),
        };
        assert_eq!(
            json_of(&confirm),
            (
                7,
                serde_json::json!({
                    "kind": "confirm",
                    "title": "Quit Kelp?",
                    "body": "1 tab has a running process.",
                    "confirm": "Quit",
                    "cancel": "Cancel",
                })
            )
        );
        let notice = WindowEffect::ShowSheet {
            id: 8,
            sheet: SheetSpec::Notice(NoticeSpec {
                kind: NoticeKind::Config,
                title: "Kelp couldn't apply some settings.".into(),
                body: "unknown key".into(),
            }),
        };
        assert_eq!(
            json_of(&notice),
            (
                8,
                serde_json::json!({
                    "kind": "notice",
                    "title": "Kelp couldn't apply some settings.",
                    "body": "unknown key",
                })
            )
        );
        let (tag, d) = window_effect(&WindowEffect::DismissSheet(9), &mut Scratch::default());
        assert_eq!(tag, abi::EFFECT_DISMISS_DIALOG);
        // SAFETY: DISMISS_DIALOG 填的是 id。
        assert_eq!(unsafe { d.id }, 9);
    }

    /// 没有 tab 时没有任务在跑，当场放行。
    #[test]
    fn nothing_running_terminates_now() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path());
        assert_eq!(app.should_terminate(), abi::TERMINATE_NOW);
    }

    #[test]
    fn appearance_and_backdrop_values() {
        let (_, d) = window_effect(
            &WindowEffect::SetAppearance(Some(Appearance::Dark)),
            &mut Scratch::default(),
        );
        // SAFETY: SET_APPEARANCE 填的是 appearance。
        assert_eq!(unsafe { d.appearance }, abi::APPEARANCE_DARK);
        let (_, d) = window_effect(
            &WindowEffect::SetBackdrop { blur: true },
            &mut Scratch::default(),
        );
        // SAFETY: SET_BACKDROP 填的是 backdrop。
        let b = unsafe { d.backdrop };
        assert!(b.blur);
    }

    /// kelp_app_set_installed_version 的换算：SAME 和不认识的值是没有新版本；NEW_VERSION 没有版本号
    /// （NULL、空的、清理完是空的）时当 NEW_BUILD；版本号去掉看不见的字符、限长。
    #[test]
    fn installed_versions_map_to_updates() {
        let update = |version: &str, kind| {
            Some(UpdateInfo {
                version: version.into(),
                kind,
            })
        };
        assert_eq!(installed_update(Some("1.2"), abi::INSTALLED_SAME), None);
        assert_eq!(installed_update(Some("1.2"), 9), None);
        assert_eq!(
            installed_update(Some("1.2"), abi::INSTALLED_NEW_VERSION),
            update("1.2", UpdateKind::NewVersion)
        );
        assert_eq!(
            installed_update(Some("1.2"), abi::INSTALLED_NEW_BUILD),
            update("1.2", UpdateKind::NewBuild)
        );
        for empty in [None, Some(""), Some("\u{200B}")] {
            assert_eq!(
                installed_update(empty, abi::INSTALLED_NEW_VERSION),
                update("", UpdateKind::NewBuild)
            );
        }
        assert_eq!(
            installed_update(Some("1.\u{202E}2"), abi::INSTALLED_NEW_VERSION),
            update("1.2", UpdateKind::NewVersion)
        );
        let long = "9".repeat(40);
        let got = installed_update(Some(&long), abi::INSTALLED_NEW_VERSION).unwrap();
        assert_eq!(
            got.version.chars().count(),
            MAX_VERSION_CHARS + 1,
            "ends with …"
        );
    }
}
