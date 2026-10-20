//! winit 事件循环（设计草案 §1）。
//!
//! 每个 tab 一个 [`Pane`]：PTY 线程解析输出，通过 [`EventLoopProxy`] 把唤醒和内核事件送回来。
//! 渲染器还没接入，`RedrawRequested` 里只刷新快照。

use std::collections::{HashMap, HashSet};
use std::process::ExitStatus;
use std::time::Duration;

use kelp_core::{
    ClipboardKind, ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TermEvent,
    TerminalCore, ViewportScroll,
};
use kelp_term::io::PtyListener;
use log::{debug, info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Ime, Modifiers, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::PhysicalKey;
use winit::window::{Window, WindowAttributes, WindowId};

use crate::commands::{self, Action, Platform};
use crate::keymap;
use crate::pane::{Pane, SpawnOptions, WakeupGate};
use crate::tabs::{TabId, TabList};

/// 按配置创建一个内核。联调期是 kelp-term 的 alacritty 后端，之后是 kelp-vt。
pub type CoreFactory = Box<dyn Fn(&TermConfig) -> Box<dyn TerminalCore>>;

/// 渲染器给出字体度量之前先用的网格尺寸。
const INITIAL_GRID: GridSize = GridSize {
    cols: 80,
    rows: 24,
    cell_width_px: 0,
    cell_height_px: 0,
};

#[derive(Debug)]
pub enum UserEvent {
    /// 某个 tab 的内核有新内容，PTY 线程已经用 [`WakeupGate`] 合并过（§1.3）。
    Wakeup(TabId),
    /// 一批内核事件（不含 Damage），PTY 线程放锁后发出。
    CoreEvents(TabId, Vec<TermEvent>),
    ChildExit(TabId, Option<ExitStatus>),
    /// 原生菜单项被选中，编号是命令表下标。
    Command(kelp_platform::CommandId),
}

/// PTY 线程 → 主线程。
struct ProxyListener {
    tab: TabId,
    proxy: EventLoopProxy<UserEvent>,
    gate: WakeupGate,
}

impl PtyListener for ProxyListener {
    fn wakeup(&self) {
        if self.gate.arm() {
            let _ = self.proxy.send_event(UserEvent::Wakeup(self.tab));
        }
    }

    fn events(&self, events: Vec<TermEvent>) {
        let _ = self
            .proxy
            .send_event(UserEvent::CoreEvents(self.tab, events));
    }

    fn child_exit(&self, status: Option<ExitStatus>) {
        let _ = self
            .proxy
            .send_event(UserEvent::ChildExit(self.tab, status));
    }
}

struct WindowState {
    window: Window,
    focused: bool,
    occluded: bool,
}

pub struct App {
    proxy: EventLoopProxy<UserEvent>,
    core_factory: Option<CoreFactory>,
    window: Option<WindowState>,
    tabs: TabList,
    panes: HashMap<TabId, Pane>,
    modifiers: Modifiers,
    /// 被快捷键吃掉的按键。它们的松开事件也不交给内核，否则 kitty 协议会收到没有按下的松开。
    consumed_keys: HashSet<PhysicalKey>,
    clipboard: Option<arboard::Clipboard>,
    clipboard_policy: ClipboardPolicy,
    #[cfg(target_os = "macos")]
    menu_bar: Option<kelp_platform::MenuBar>,
}

impl App {
    /// `core_factory` 为 `None` 时只开窗口和 tab，不启动 shell（还没有可用的内核后端）。
    pub fn new(proxy: EventLoopProxy<UserEvent>, core_factory: Option<CoreFactory>) -> Self {
        Self {
            proxy,
            core_factory,
            window: None,
            tabs: TabList::default(),
            panes: HashMap::new(),
            modifiers: Modifiers::default(),
            consumed_keys: HashSet::new(),
            clipboard: None,
            clipboard_policy: ClipboardPolicy::default(),
            #[cfg(target_os = "macos")]
            menu_bar: None,
        }
    }

    fn create_window(&mut self, event_loop: &ActiveEventLoop) {
        // 先隐藏创建，等尺寸定下来再显示，避免第一帧闪一下默认尺寸（render-proto 的经验）。
        let attrs = WindowAttributes::default()
            .with_title("Kelp")
            .with_inner_size(LogicalSize::new(1000.0, 640.0))
            .with_visible(false);
        let window = event_loop
            .create_window(attrs)
            .expect("failed to create window");

        // 一直开着 IME：macOS 上 dead key 组合也要靠它（§3.2）。
        window.set_ime_allowed(true);
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::{OptionAsAlt, WindowExtMacOS};
            window.set_option_as_alt(OptionAsAlt::OnlyLeft);
        }
        window.set_visible(true);

        info!("window created, scale factor {}", window.scale_factor());
        self.window = Some(WindowState {
            window,
            focused: true,
            occluded: false,
        });
    }

    fn open_tab(&mut self, event_loop: &ActiveEventLoop) {
        let previous = self.tabs.active();
        let id = self.tabs.open();
        if let Some(factory) = &self.core_factory {
            let core = factory(&term_config(INITIAL_GRID, self.clipboard_policy));
            let gate = WakeupGate::default();
            let listener = ProxyListener {
                tab: id,
                proxy: self.proxy.clone(),
                gate: gate.clone(),
            };
            match Pane::spawn(core, INITIAL_GRID, SpawnOptions::default(), gate, listener) {
                Ok(pane) => {
                    info!("pane {} started, pid {}", pane.pane_id, pane.child_pid());
                    self.panes.insert(id, pane);
                }
                Err(err) => {
                    warn!("failed to start shell: {err}");
                    self.tabs.close(id);
                    if self.tabs.is_empty() {
                        event_loop.exit();
                    }
                    return;
                }
            }
        }
        info!("opened {id:?}, {} tabs", self.tabs.len());
        self.tab_switched(previous);
    }

    fn close_tab(&mut self, event_loop: &ActiveEventLoop, id: TabId) {
        let previous = self.tabs.active();
        self.tabs.close(id);
        // drop 会让 PTY 线程挂断子进程并退出，主线程不等它。
        self.panes.remove(&id);
        info!("closed {id:?}, {} tabs", self.tabs.len());
        // 关掉最后一个 tab 就关窗口；v1 只有一个窗口，所以直接退出。
        if self.tabs.is_empty() {
            event_loop.exit();
        } else if previous != Some(id) {
            self.redraw();
        } else {
            self.tab_switched(None);
        }
    }

    /// 切换 tab 之后：给新旧 pane 发焦点上报，更新标题，重画。
    fn tab_switched(&mut self, previous: Option<TabId>) {
        let current = self.tabs.active();
        if previous != current {
            let focused = self.window.as_ref().is_some_and(|w| w.focused);
            if let Some(pane) = previous.and_then(|id| self.panes.get(&id)) {
                pane.focus(false);
            }
            if let Some(pane) = self.active_pane() {
                pane.focus(focused);
            }
        }
        self.update_title();
        self.redraw();
    }

    fn active_pane(&self) -> Option<&Pane> {
        self.tabs.active().and_then(|id| self.panes.get(&id))
    }

    fn update_title(&self) {
        let Some(w) = &self.window else { return };
        let title = self
            .active_pane()
            .map(|pane| pane.core().lock().title().to_owned())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Kelp".to_owned());
        w.window.set_title(&title);
    }

    fn perform(&mut self, event_loop: &ActiveEventLoop, action: Action) {
        debug!("shortcut {action:?}");
        let previous = self.tabs.active();
        match action {
            Action::NewTab => self.open_tab(event_loop),
            Action::CloseTab => {
                if let Some(id) = previous {
                    self.close_tab(event_loop, id);
                }
            }
            Action::SelectTab(idx) => {
                self.tabs.select_index(idx);
                self.tab_switched(previous);
            }
            Action::SelectLastTab => {
                self.tabs.select_last();
                self.tab_switched(previous);
            }
            Action::NextTab => {
                self.tabs.cycle(1);
                self.tab_switched(previous);
            }
            Action::PrevTab => {
                self.tabs.cycle(-1);
                self.tab_switched(previous);
            }
            Action::Quit => event_loop.exit(),
            Action::Copy => self.copy_selection(),
            Action::Paste => self.paste(),
            Action::ScrollPageUp => self.scroll(ViewportScroll::Pages(1)),
            Action::ScrollPageDown => self.scroll(ViewportScroll::Pages(-1)),
            Action::ScrollToTop => self.scroll(ViewportScroll::Top),
            Action::ScrollToBottom => self.scroll(ViewportScroll::Bottom),
        }
    }

    fn scroll(&self, scroll: ViewportScroll) {
        if let Some(pane) = self.active_pane() {
            pane.core().lock().scroll_viewport(scroll);
            self.redraw();
        }
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            match arboard::Clipboard::new() {
                Ok(clipboard) => self.clipboard = Some(clipboard),
                Err(err) => warn!("clipboard unavailable: {err}"),
            }
        }
        self.clipboard.as_mut()
    }

    /// 没有选区时什么都不做：macOS 上 Cmd+C 不发 ^C（§3.5）。
    fn copy_selection(&mut self) {
        let Some(text) = self
            .active_pane()
            .and_then(|p| p.core().lock().selection_text())
        else {
            return;
        };
        if let Some(clipboard) = self.clipboard()
            && let Err(err) = clipboard.set_text(text)
        {
            warn!("copy failed: {err}");
        }
    }

    fn paste(&mut self) {
        let text = match self.clipboard().map(|c| c.get_text()) {
            Some(Ok(text)) => text,
            Some(Err(err)) => {
                debug!("nothing to paste: {err}");
                return;
            }
            None => return,
        };
        if let Some(pane) = self.active_pane() {
            pane.core().lock().scroll_viewport(ViewportScroll::Bottom);
            pane.paste(&text);
            self.redraw();
        }
    }

    fn handle_core_events(&mut self, tab: TabId, events: Vec<TermEvent>) {
        let active = self.tabs.active() == Some(tab);
        for event in events {
            match event {
                TermEvent::Title(_) if active => self.update_title(),
                TermEvent::ClipboardStore { kind, data } => self.store_clipboard(kind, data),
                // 读取默认拒绝，不应答（§3.5）。
                TermEvent::ClipboardLoad { kind } => {
                    debug!("denied OSC 52 read of {kind:?} from {tab:?}");
                }
                other => debug!("{tab:?}: {other:?}"),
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
        if let Some(clipboard) = self.clipboard()
            && let Err(err) = clipboard.set_text(text)
        {
            warn!("OSC 52 copy failed: {err}");
        }
    }

    fn handle_key(&mut self, event_loop: &ActiveEventLoop, event: winit::event::KeyEvent) {
        // 快捷键的松开事件也不交给内核。按下可能是被原生菜单吃掉的，app 没见过，所以
        // 除了 consumed_keys 还要再查一次命令表。
        if event.state == ElementState::Released {
            let consumed = self.consumed_keys.remove(&event.physical_key);
            let shortcut = commands::lookup(
                Platform::current(),
                &event.logical_key,
                self.modifiers.state(),
            );
            if consumed || shortcut.is_some() {
                return;
            }
        }
        if event.state == ElementState::Pressed
            && let Some(action) = commands::lookup(
                Platform::current(),
                &event.logical_key,
                self.modifiers.state(),
            )
        {
            self.consumed_keys.insert(event.physical_key);
            if !event.repeat || repeatable(action) {
                self.perform(event_loop, action);
            }
            return;
        }

        let Some(id) = self.tabs.active() else { return };
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        // 子进程退出后，按任意键关闭这个 tab。
        if pane.exited.is_some() {
            if event.state == ElementState::Pressed {
                self.close_tab(event_loop, id);
            }
            return;
        }
        let key = keymap::from_winit(&event, &self.modifiers);
        if pane.key(&key) && event.state == ElementState::Pressed {
            // 内核不为主线程的调用发 Damage，滚回底部后要自己请求重画。
            pane.core().lock().scroll_viewport(ViewportScroll::Bottom);
            self.redraw();
        }
    }

    fn handle_ime(&mut self, ime: Ime) {
        match ime {
            Ime::Commit(text) => {
                if let Some(pane) = self.active_pane() {
                    pane.core().lock().scroll_viewport(ViewportScroll::Bottom);
                    pane.commit_text(&text);
                    self.redraw();
                }
            }
            // 预编辑交给渲染端画（renderer.set_preedit），渲染器接入后再接。
            other => debug!("ime {other:?}"),
        }
    }

    /// 按需渲染：只有窗口可见时才请求重画（§1.3）。
    fn redraw(&self) {
        if let Some(w) = &self.window
            && !w.occluded
        {
            w.window.request_redraw();
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        event_loop.set_control_flow(ControlFlow::Wait);
        #[cfg(target_os = "macos")]
        kelp_platform::disable_automatic_window_tabbing();
        self.create_window(event_loop);
        #[cfg(target_os = "macos")]
        {
            let proxy = self.proxy.clone();
            self.menu_bar = kelp_platform::MenuBar::install(&commands::menu_bar(), move |id| {
                let _ = proxy.send_event(UserEvent::Command(id));
            });
        }
        if self.core_factory.is_none() {
            warn!("no terminal backend available, tabs will not run a shell");
        }
        self.open_tab(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Wakeup(tab) => {
                if let Some(pane) = self.panes.get(&tab) {
                    pane.wakeup.reset();
                }
                // 后台 tab 照常解析，但不画。
                if self.tabs.active() == Some(tab) {
                    self.redraw();
                }
            }
            UserEvent::CoreEvents(tab, events) => self.handle_core_events(tab, events),
            UserEvent::ChildExit(tab, status) => {
                if let Some(pane) = self.panes.get_mut(&tab) {
                    info!("pane {} exited: {status:?}", pane.pane_id);
                    pane.exited = Some(status);
                }
                self.redraw();
            }
            UserEvent::Command(id) => {
                if let Some(action) = commands::action(id) {
                    self.perform(event_loop, action);
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Focused(focused) => {
                if let Some(w) = &mut self.window {
                    w.focused = focused;
                }
                if let Some(pane) = self.active_pane() {
                    pane.focus(focused);
                }
            }
            WindowEvent::Occluded(occluded) => {
                if let Some(w) = &mut self.window {
                    w.occluded = occluded;
                }
                // 重新可见时补画一帧。
                if !occluded {
                    self.redraw();
                }
            }
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods,
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => self.handle_key(event_loop, event),
            WindowEvent::Ime(ime) => self.handle_ime(ime),
            WindowEvent::Resized(size) => debug!("resized to {}x{}", size.width, size.height),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                info!("scale factor changed to {scale_factor}");
            }
            WindowEvent::RedrawRequested => {
                // 锁内只取快照，放锁后交给渲染器（渲染器还没接入）。
                if let Some(id) = self.tabs.active()
                    && let Some(pane) = self.panes.get_mut(&id)
                {
                    pane.refresh_snapshot();
                }
            }
            _ => {}
        }
    }
}

/// 按住不放时，只有切 tab 和翻页会重复触发；新建、关闭、退出都不重复。
fn repeatable(action: Action) -> bool {
    matches!(
        action,
        Action::NextTab | Action::PrevTab | Action::ScrollPageUp | Action::ScrollPageDown
    )
}

pub(crate) fn term_config(size: GridSize, clipboard: ClipboardPolicy) -> TermConfig {
    TermConfig {
        size,
        // libghostty 的经验：按字节限制才快（handoff §4）。默认 10 MiB，和 kelp-vt 再对。
        scrollback_bytes: 10 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Kelp".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        },
        clipboard,
        // 和 alacritty 一样用 150 ms。
        sync_timeout: Duration::from_millis(150),
    }
}
