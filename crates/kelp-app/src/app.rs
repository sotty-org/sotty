//! winit 事件循环（设计草案 §1）。
//!
//! 每个 tab 一个 [`Pane`]：PTY 线程解析输出，通过 [`EventLoopProxy`] 把唤醒和内核事件送回来。
//! 渲染器还没接入，`RedrawRequested` 里只刷新快照。

use std::collections::HashMap;
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;

use kelp_core::{
    ClipboardKind, ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TermEvent,
    TerminalCore, ViewportScroll,
};
use kelp_term::io::PtyListener;
use log::{debug, info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, Modifiers, MouseButton, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Window, WindowAttributes, WindowId};

use kelp_core::ViewPoint;
use kelp_render::ui::{Rect, UiList};
use kelp_render::{FontConfig, FrameOutcome, GpuContext, RenderConfig, Renderer, SkipReason};

use crate::commands::{self, Action, Platform};
use crate::keymap;
use crate::pane::{Pane, SpawnOptions, WakeupGate};
use crate::status;
use crate::tabbar::{self, Hit, TabBarModel, TabItem};
use crate::tabs::{TabId, TabList};

/// 按配置创建一个内核。联调期是 kelp-term 的 alacritty 后端，之后是 kelp-vt。
pub type CoreFactory = Box<dyn Fn(&TermConfig) -> Box<dyn TerminalCore>>;

/// 终端字体和留白。v1 写死，之后从配置文件读。
pub(crate) fn render_config() -> RenderConfig {
    RenderConfig {
        font: FontConfig {
            family: "Menlo".to_owned(),
            size_pt: 13.0,
            language: None,
            thicken: false,
        },
        ..Default::default()
    }
}

#[derive(Debug)]
pub enum UserEvent {
    /// 某个 tab 的内核有新内容，PTY 线程已经用 [`WakeupGate`] 合并过（§1.3）。
    Wakeup(TabId),
    /// 一批内核事件（不含 Damage），PTY 线程放锁后发出。
    CoreEvents(TabId, Vec<TermEvent>),
    ChildExit(TabId, Option<ExitStatus>),
    /// 原生菜单项被选中，编号是命令表下标。
    /// 第二个字段表示是不是按住快捷键产生的自动重复。
    Command(kelp_platform::CommandId, bool),
    /// 渲染器的字形 worker 光栅化完了，再画一帧。
    RenderWake,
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
    window: Arc<Window>,
    renderer: Renderer,
    /// 渲染器按窗口尺寸和字体度量算出的网格，所有 pane 共用。
    grid: GridState,
    focused: bool,
    occluded: bool,
    /// 上次交给 `set_ime_cursor_area` 的矩形，只在变化时再调（§3.2）。
    ime_area: Option<(PhysicalPosition<u32>, PhysicalSize<u32>)>,
    /// tab 栏的绘制命令，和上次据以构建它的模型、宽度。模型没变就不重建。
    tab_ui: UiList,
    tab_bar: Option<(TabBarModel, f32)>,
    /// 指针在 tab 栏上的位置（悬停的 tab、关闭按钮或加号）。
    tab_hover: Option<Hit>,
    /// 左下角显示悬停链接真实 URI 的状态条，和上次据以构建它的文字、窗口尺寸。
    status_ui: UiList,
    status: Option<(Option<String>, Rect)>,
}

pub struct App {
    proxy: EventLoopProxy<UserEvent>,
    core_factory: Option<CoreFactory>,
    window: Option<WindowState>,
    tabs: TabList,
    panes: HashMap<TabId, Pane>,
    modifiers: Modifiers,
    /// 按下已经交给内核、还没松开的键，以及收到按下的 tab。
    held_keys: HeldKeys,
    /// 鼠标指针在窗口里的物理像素位置，离开窗口时为 None。
    pointer: Option<(f64, f64)>,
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
            held_keys: HeldKeys::default(),
            pointer: None,
            clipboard: None,
            clipboard_policy: ClipboardPolicy::default(),
            #[cfg(target_os = "macos")]
            menu_bar: None,
        }
    }

    fn create_window(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<()> {
        // 先隐藏创建，等尺寸定下来再显示，避免第一帧闪一下默认尺寸（render-proto 的经验）。
        let attrs = WindowAttributes::default()
            .with_title("Kelp")
            .with_inner_size(LogicalSize::new(1000.0, 640.0))
            .with_visible(false);
        let window = Arc::new(event_loop.create_window(attrs)?);

        // 一直开着 IME：macOS 上 dead key 组合也要靠它（§3.2）。
        window.set_ime_allowed(true);
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::{OptionAsAlt, WindowExtMacOS};
            window.set_option_as_alt(OptionAsAlt::OnlyLeft);
        }

        let size = window.inner_size();
        let proxy = self.proxy.clone();
        let renderer = Renderer::new(
            GpuContext::new()?,
            window.clone(),
            (size.width, size.height),
            window.scale_factor(),
            render_config(),
            Arc::new(move || {
                let _ = proxy.send_event(UserEvent::RenderWake);
            }),
        )?;
        let grid = renderer.grid_size_for(grid_rect(renderer.window_rect()));
        let tab_ui = UiList::new(renderer.text_measurer());
        let status_ui = UiList::new(renderer.text_measurer());
        window.set_visible(true);

        info!(
            "window created, scale factor {}, grid {}x{}",
            window.scale_factor(),
            grid.cols,
            grid.rows
        );
        self.window = Some(WindowState {
            window,
            renderer,
            grid: GridState::new(grid),
            focused: true,
            occluded: false,
            ime_area: None,
            tab_ui,
            tab_bar: None,
            tab_hover: None,
            status_ui,
            status: None,
        });
        Ok(())
    }

    /// 渲染器报告了新网格（窗口尺寸或 scale factor 变了）。
    fn grid_changed(&mut self, grid: GridSize) {
        if let Some(w) = &mut self.window {
            w.grid.update(grid);
        }
        self.redraw();
    }

    /// 把待处理的网格应用到所有 pane：先在锁内 reflow 内核，再通知子进程（§4.2）。
    /// 后台 tab 也立即 resize，否则切过去时会先看到按旧尺寸画的一帧。返回是否 resize 了。
    fn apply_pending_grid(&mut self) -> bool {
        let Some(grid) = self.window.as_mut().and_then(|w| w.grid.take_pending()) else {
            return false;
        };
        debug!("grid resized to {}x{}", grid.cols, grid.rows);
        for pane in self.panes.values_mut() {
            pane.resize(grid);
        }
        true
    }

    fn open_tab(&mut self, event_loop: &ActiveEventLoop) {
        let previous = self.tabs.active();
        let id = self.tabs.open();
        let grid = self
            .window
            .as_ref()
            .map(|w| w.grid.current())
            .expect("window before tabs");
        if let Some(factory) = &self.core_factory {
            let core = factory(&term_config(grid, self.clipboard_policy));
            let gate = WakeupGate::default();
            let listener = ProxyListener {
                tab: id,
                proxy: self.proxy.clone(),
                gate: gate.clone(),
            };
            match Pane::spawn(core, grid, SpawnOptions::default(), gate, listener) {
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
                TermEvent::Title(_) => {
                    // tab 栏显示每个 tab 的标题，后台 tab 改标题也要重画。
                    if active {
                        self.update_title();
                    }
                    self.redraw();
                }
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
        // 松开：只有按下交给过内核的键才把松开交给它，并且交给当时收到按下的 pane。
        // 被快捷键或原生菜单吃掉的按下从没交给内核，它们的松开也就不会发出去（review #7）。
        if event.state == ElementState::Released {
            let Some(tab) = self.held_keys.release(event.physical_key) else {
                return;
            };
            if let Some(pane) = self.panes.get(&tab)
                && pane.exited.is_none()
            {
                pane.key(&keymap::from_winit(&event, &self.modifiers));
            }
            return;
        }
        if let Some(action) = commands::lookup(
            Platform::current(),
            &event.logical_key,
            self.modifiers.state(),
        ) {
            if commands::runs_on(action, event.repeat) {
                self.perform(event_loop, action);
            }
            return;
        }

        let Some(id) = self.tabs.active() else { return };
        let Some(pane) = self.panes.get(&id) else {
            return;
        };
        // 子进程退出后，按一个普通键关闭这个 tab。
        if pane.exited.is_some() {
            if closes_exited_tab(&event.logical_key, self.modifiers.state()) {
                self.close_tab(event_loop, id);
            }
            return;
        }
        self.held_keys.press(event.physical_key, id);
        let key = keymap::from_winit(&event, &self.modifiers);
        if pane.key(&key) {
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

    fn render(&mut self) {
        // RedrawRequested 比 about_to_wait 先到。先应用新网格再取快照，这一帧就是新尺寸，
        // 不用等子进程下一次输出（前台跑着 sleep、tail -f 时它可能一直不输出）。
        self.apply_pending_grid();
        let model = self.tab_bar_model();
        let Some(w) = &mut self.window else { return };
        let window_rect = w.renderer.window_rect();
        let built = (model, window_rect.w);
        if w.tab_bar.as_ref() != Some(&built) {
            let layout = tabbar::layout(built.0.tabs.len(), window_rect.w);
            tabbar::build(&mut w.tab_ui, &built.0, &layout);
            w.tab_bar = Some(built);
        }

        let mut pane = self.tabs.active().and_then(|id| self.panes.get_mut(&id));
        // 悬停在链接上时，左下角显示它真实指向哪里（显示的文字可能是假的）。
        let status_text = pane
            .as_deref()
            .and_then(|p| p.hovered_link.as_ref())
            .map(|link| display_uri(&link.uri, 300));
        let status = (status_text, window_rect);
        if w.status.as_ref() != Some(&status) {
            status::build(&mut w.status_ui, status.0.as_deref(), window_rect);
            w.status = Some(status);
        }

        let mut frame = w.renderer.begin_frame();
        frame.ui(&mut w.tab_ui);
        if let Some(pane) = pane.as_deref_mut() {
            pane.draw(&mut frame, grid_rect(window_rect));
        }
        // 画在网格之上。
        frame.ui(&mut w.status_ui);
        let outcome = frame.present();
        if let FrameOutcome::Skipped(reason) = outcome {
            debug!("frame skipped: {reason:?}");
        }
        if needs_another_frame(outcome) {
            w.window.request_redraw();
        }
        let Some(pane) = pane else { return };
        let cursor = pane.snapshot.cursor;
        if cursor.visible {
            let area = ime_cursor_area(&w.renderer, w.window.scale_factor(), cursor.point);
            if w.ime_area != Some(area) {
                w.ime_area = Some(area);
                w.window.set_ime_cursor_area(area.0, area.1);
            }
        }
    }

    /// tab 栏要显示的内容。标题取内核的 OSC 0/2 标题，去掉 agent 的状态字形。
    fn tab_bar_model(&self) -> TabBarModel {
        let tabs = self
            .tabs
            .iter()
            .map(|id| {
                let pane = self.panes.get(&id);
                let title = pane
                    .map(|p| tabbar::display_title(p.core().lock().title()))
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "Shell".to_owned());
                TabItem {
                    title,
                    // agent 状态等 kelp-agents 接进来以后再填。
                    status: None,
                    exited: pane.is_some_and(|p| p.exited.is_some()),
                }
            })
            .collect();
        TabBarModel {
            tabs,
            active: self.tabs.active_index(),
            hovered: self.window.as_ref().and_then(|w| w.tab_hover),
        }
    }

    /// 鼠标移动：在 tab 栏上就更新 tab 的悬停状态；在网格上就查格子下面的超链接。
    fn hover(&mut self, pos: (f64, f64)) {
        self.pointer = Some(pos);
        let tab_hit = self.tab_bar_hit(pos);
        if let Some(w) = &mut self.window
            && w.tab_hover != tab_hit
        {
            w.tab_hover = tab_hit;
            self.redraw();
        }
        let link = if self.in_tab_bar(pos) {
            None
        } else {
            self.link_under(pos)
        };
        self.set_hover(link);
    }

    fn in_tab_bar(&self, pos: (f64, f64)) -> bool {
        self.window
            .as_ref()
            .is_some_and(|w| pos.1 / w.window.scale_factor() < f64::from(tabbar::BAR_HEIGHT))
    }

    /// 物理像素坐标落在 tab 栏的哪里。
    fn tab_bar_hit(&self, pos: (f64, f64)) -> Option<Hit> {
        let w = self.window.as_ref()?;
        let scale = w.window.scale_factor();
        let layout = tabbar::layout(self.tabs.len(), w.renderer.window_rect().w);
        tabbar::hit(&layout, (pos.0 / scale) as f32, (pos.1 / scale) as f32)
    }

    /// 指针所在格子上现在的超链接。每次都重新问内核，不用缓存：内容可能已经滚动了。
    fn link_under(&self, pos: (f64, f64)) -> Option<kelp_core::Hyperlink> {
        let w = self.window.as_ref()?;
        let m = w.renderer.cell_metrics();
        let origin = grid_origin_px(w.window.scale_factor());
        let point = cell_at(pos, origin, (m.cell_w, m.cell_h), w.grid.current())?;
        self.active_pane()?.link_at(point)
    }

    fn set_hover(&mut self, link: Option<kelp_core::Hyperlink>) {
        let Some(id) = self.tabs.active() else { return };
        let Some(pane) = self.panes.get_mut(&id) else {
            return;
        };
        if pane.hovered_link.as_ref().map(|l| l.id) == link.as_ref().map(|l| l.id) {
            return;
        }
        pane.view.set_hovered_link(link.as_ref().map(|l| l.id));
        let icon = if link.is_some() {
            CursorIcon::Pointer
        } else {
            CursorIcon::Default
        };
        pane.hovered_link = link;
        if let Some(w) = &self.window {
            w.window.set_cursor(icon);
        }
        self.redraw();
    }

    /// tab 栏上：选中、关闭或新建 tab。网格上：Cmd+点击（其他平台 Ctrl+点击）打开悬停的链接，
    /// 不带修饰键的点击留给以后的选区和鼠标上报。
    fn click(&mut self, event_loop: &ActiveEventLoop) {
        let Some(pos) = self.pointer else { return };
        if self.in_tab_bar(pos) {
            let previous = self.tabs.active();
            match self.tab_bar_hit(pos) {
                Some(Hit::Tab(i)) => {
                    self.tabs.select_index(i);
                    self.tab_switched(previous);
                }
                Some(Hit::Close(i)) => {
                    if let Some(id) = self.tabs.get(i) {
                        self.close_tab(event_loop, id);
                    }
                }
                Some(Hit::Plus) => self.open_tab(event_loop),
                None => {}
            }
            return;
        }
        let mods = self.modifiers.state();
        let wanted = if cfg!(target_os = "macos") {
            mods.super_key()
        } else {
            mods.control_key()
        };
        if !wanted {
            return;
        }
        // 按点击这一刻指针下的内容来，不用悬停时缓存的链接：之后内容可能滚动过了。
        let link = self.pointer.and_then(|pos| self.link_under(pos));
        self.set_hover(link.clone());
        if let Some(link) = link {
            open_link(&link.uri);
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
        if let Err(err) = self.create_window(event_loop) {
            log::error!("failed to create window: {err:#}");
            event_loop.exit();
            return;
        }
        #[cfg(target_os = "macos")]
        {
            let proxy = self.proxy.clone();
            self.menu_bar =
                kelp_platform::MenuBar::install(&commands::menu_bar(), move |id, repeat| {
                    let _ = proxy.send_event(UserEvent::Command(id, repeat));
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
            UserEvent::Command(id, repeat) => {
                // 菜单的快捷键在自动重复时也会触发，和键盘路径用同一条规则过滤。
                if let Some(action) = commands::action(id)
                    && commands::runs_on(action, repeat)
                {
                    self.perform(event_loop, action);
                }
            }
            UserEvent::RenderWake => self.redraw(),
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // 一轮事件里的多次 Resized 合并成一次 reflow；resize 完要重画，新露出的区域才会出现。
        if self.apply_pending_grid() {
            self.redraw();
        }
        // tab 上有 spinner 时，渲染器给出下一帧的时间；没有动画（或窗口被遮挡）时一直等事件。
        let wakeup = self.window.as_ref().and_then(|w| w.renderer.next_wakeup());
        event_loop.set_control_flow(wakeup.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            self.redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Focused(focused) => {
                // 失焦期间松开的键收不到事件，记录作废，免得之后把一个早已松开的键当成还按着。
                if !focused {
                    self.held_keys.clear();
                }
                if let Some(w) = &mut self.window {
                    w.focused = focused;
                    // 失焦时渲染器画空心光标。
                    w.renderer.set_focused(focused);
                }
                self.redraw();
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
            WindowEvent::CursorMoved { position, .. } => self.hover((position.x, position.y)),
            WindowEvent::CursorLeft { .. } => {
                self.pointer = None;
                self.set_hover(None);
                if let Some(w) = &mut self.window
                    && w.tab_hover.take().is_some()
                {
                    self.redraw();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => self.click(event_loop),
            WindowEvent::Resized(size) => {
                if let Some(w) = &mut self.window {
                    w.renderer.resize((size.width, size.height));
                    let grid = w
                        .renderer
                        .grid_size_for(grid_rect(w.renderer.window_rect()));
                    self.grid_changed(grid);
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                info!("scale factor changed to {scale_factor}");
                // winit 保持逻辑尺寸，随后还会来一次 Resized（§4.3）。
                if let Some(w) = &mut self.window {
                    match w.renderer.set_scale_factor(scale_factor) {
                        Ok(_) => {
                            let grid = w
                                .renderer
                                .grid_size_for(grid_rect(w.renderer.window_rect()));
                            self.grid_changed(grid);
                        }
                        Err(err) => warn!("failed to apply scale factor {scale_factor}: {err:#}"),
                    }
                }
            }
            WindowEvent::RedrawRequested => self.render(),
            _ => {}
        }
    }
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

/// 这一帧之后要不要马上再画一帧。
/// - NeedsRedraw：还有字形在 worker 里（worker 完成时也会经 RenderWake 唤醒）；
/// - Reconfigured、Timeout：这一帧没 present，不重试的话画面会停在旧内容上（review #5）；
/// - Occluded：等 `Occluded(false)` 再画；SyncHeld：内核同步输出结束时会发 Damage。
fn needs_another_frame(outcome: FrameOutcome) -> bool {
    matches!(
        outcome,
        FrameOutcome::NeedsRedraw(_)
            | FrameOutcome::Skipped(SkipReason::Reconfigured | SkipReason::Timeout)
    )
}

/// 按下已经交给内核的键。kitty 键盘协议要求按下和松开成对：只有按下发过的键才发松开，
/// 而且发给当时收到按下的 tab。修饰键在松开时是什么状态无关紧要。
#[derive(Debug, Default)]
struct HeldKeys(HashMap<PhysicalKey, TabId>);

impl HeldKeys {
    fn press(&mut self, key: PhysicalKey, tab: TabId) {
        self.0.insert(key, tab);
    }

    /// 这个键的按下发给过哪个 tab；没发过（被快捷键、菜单吃掉，或者失焦时清掉了）就是 `None`。
    fn release(&mut self, key: PhysicalKey) -> Option<TabId> {
        self.0.remove(&key)
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

/// 当前网格和是否有还没应用到 pane 的变化。拖动窗口时一轮事件里会来很多次 Resized，
/// 只记下最后一个，统一应用一次。
#[derive(Debug)]
struct GridState {
    current: GridSize,
    pending: bool,
}

impl GridState {
    fn new(grid: GridSize) -> Self {
        Self {
            current: grid,
            pending: false,
        }
    }

    fn current(&self) -> GridSize {
        self.current
    }

    fn update(&mut self, grid: GridSize) {
        if grid != self.current {
            self.current = grid;
            self.pending = true;
        }
    }

    /// 有待应用的网格就取走它，同一个变化只返回一次。
    fn take_pending(&mut self) -> Option<GridSize> {
        std::mem::take(&mut self.pending).then_some(self.current)
    }
}

/// 子进程退出后，哪些按键会关掉 tab。单按修饰键不算（winit 会为修饰键发 KeyboardInput），
/// 带 Cmd、Ctrl、Option 的组合也不算：否则按 Cmd+T 时 Cmd 一按下 tab 就没了，Cmd+Tab
/// 切到别的应用也会把它关掉。
fn closes_exited_tab(key: &Key, mods: ModifiersState) -> bool {
    if mods.intersects(ModifiersState::SUPER | ModifiersState::CONTROL | ModifiersState::ALT) {
        return false;
    }
    !matches!(
        key,
        Key::Named(
            NamedKey::Shift
                | NamedKey::Control
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Super
                | NamedKey::Meta
                | NamedKey::Hyper
                | NamedKey::Fn
                | NamedKey::FnLock
                | NamedKey::CapsLock
                | NamedKey::NumLock
                | NamedKey::ScrollLock
                | NamedKey::Symbol
                | NamedKey::SymbolLock
        )
    )
}

/// 网格占的区域：tab 栏以下的整个窗口，逻辑像素。
fn grid_rect(window: Rect) -> Rect {
    Rect::new(
        0.0,
        tabbar::BAR_HEIGHT,
        window.w,
        (window.h - tabbar::BAR_HEIGHT).max(0.0),
    )
}

/// 第一个格子左上角在窗口里的物理像素坐标：网格区域的原点加上留白，算法和渲染器的
/// `Frame::pane` 一致。渲染端的 `ime_cursor_area` 进 main 以后，候选窗改用它给的坐标。
fn grid_origin_px(scale_factor: f64) -> (u32, u32) {
    let pad = (render_config().padding as f64 * scale_factor).round() as u32;
    let top = (f64::from(tabbar::BAR_HEIGHT) * scale_factor).round() as u32;
    (pad, top + pad)
}

/// 光标格子的物理像素矩形，给输入法定位候选窗（§3.2）。
fn ime_cursor_area(
    renderer: &Renderer,
    scale_factor: f64,
    point: ViewPoint,
) -> (PhysicalPosition<u32>, PhysicalSize<u32>) {
    let m = renderer.cell_metrics();
    let (x0, y0) = grid_origin_px(scale_factor);
    let x = x0 + u32::from(point.col) * u32::from(m.cell_w);
    let y = y0 + u32::from(point.row) * u32::from(m.cell_h);
    (
        PhysicalPosition::new(x, y),
        PhysicalSize::new(u32::from(m.cell_w), u32::from(m.cell_h)),
    )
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
        "http" | "https" if authority(rest).is_some_and(|a| a.userinfo.is_none()) => {
            LinkAction::Open
        }
        "http" | "https" if authority(rest).is_none() => LinkAction::Refuse,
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
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let auth = &after[..end];
    // userinfo 和 host 用最后一个 @ 分开（RFC 3986 里 host 不能含 @）。
    let (userinfo, host) = match auth.rsplit_once('@') {
        Some((user, host)) => (Some(user), host),
        None => (None, auth),
    };
    (!host.is_empty()).then_some(Authority { userinfo, host })
}

/// 给人看的 URI：去掉控制字符、bidi 控制符（能把文字倒过来显示）和行、段分隔符，过长截断。
fn display_uri(uri: &str, max_chars: usize) -> String {
    let hidden = |c: char| {
        c.is_control()
            || ('\u{202A}'..='\u{202E}').contains(&c)
            || ('\u{2066}'..='\u{2069}').contains(&c)
            || matches!(
                c,
                '\u{2028}' | '\u{2029}' | '\u{200E}' | '\u{200F}' | '\u{061C}'
            )
    };
    let clean: String = uri.chars().filter(|&c| !hidden(c)).collect();
    if clean.chars().count() > max_chars {
        let mut cut: String = clean.chars().take(max_chars).collect();
        cut.push('…');
        cut
    } else {
        clean
    }
}

/// 确认框的说明文字：scheme、host 各占一行，然后是完整（清理过的）URI。
fn confirm_detail(uri: &str, scheme: &str) -> String {
    let rest = uri.split_once(':').map_or("", |(_, rest)| rest);
    let mut lines = vec![format!("Scheme: {scheme}")];
    let auth = authority(rest);
    if let Some(auth) = &auth {
        lines.push(format!("Host: {}", display_uri(auth.host, 120)));
    }
    lines.push(String::new());
    lines.push(display_uri(uri, 300));
    lines.push(String::new());
    match auth {
        Some(Authority {
            userinfo: Some(user),
            host,
        }) => lines.push(format!(
            "The text before \"@\" ({}) is a user name, not the site. This link goes to {}.",
            display_uri(user, 80),
            display_uri(host, 120)
        )),
        _ => lines.push(format!(
            "It will be handed to the app registered for \"{scheme}:\" links."
        )),
    }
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

fn open_link(uri: &str) {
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
            warn!("revealing file links is only supported on macOS: {uri}");
            return;
        }
        LinkAction::Confirm { scheme } => {
            #[cfg(target_os = "macos")]
            let confirmed = kelp_platform::confirm(
                "Open this link?",
                &confirm_detail(uri, &scheme),
                "Open",
                "Cancel",
            );
            #[cfg(not(target_os = "macos"))]
            let confirmed = {
                let _ = scheme;
                false
            };
            if !confirmed {
                return;
            }
            std::process::Command::new(opener).arg(uri).spawn()
        }
        LinkAction::Refuse => {
            warn!("refused to open link: {uri}");
            return;
        }
    };
    if let Err(err) = result {
        warn!("failed to open {uri}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: GridSize = GridSize {
        cols: 80,
        rows: 24,
        cell_width_px: 16,
        cell_height_px: 32,
    };

    #[test]
    fn grid_sits_below_the_tab_bar() {
        // 2x 屏：tab 栏 34 逻辑像素 = 68 物理像素，再加 6 逻辑像素的留白。
        assert_eq!(grid_origin_px(2.0), (12, 68 + 12));
        let rect = grid_rect(Rect::new(0.0, 0.0, 800.0, 600.0));
        assert_eq!(
            (rect.y, rect.h),
            (tabbar::BAR_HEIGHT, 600.0 - tabbar::BAR_HEIGHT)
        );
        // tab 栏里的点不落在任何格子上。
        assert_eq!(
            cell_at((100.0, 40.0), grid_origin_px(2.0), (16, 32), GRID),
            None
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
    fn key_releases_pair_with_forwarded_presses() {
        use winit::keyboard::KeyCode;
        let mut tabs = TabList::default();
        let (a, b) = (tabs.open(), tabs.open());
        let t = PhysicalKey::Code(KeyCode::KeyT);
        let w = PhysicalKey::Code(KeyCode::KeyW);
        let mut held = HeldKeys::default();

        // 先按 t（交给内核），再按 Cmd，然后松开 t：松开照样要发，发给收到按下的 tab。
        held.press(t, a);
        assert_eq!(held.release(t), Some(a));
        assert_eq!(held.release(t), None, "only once");

        // Cmd+W 的按下被快捷键或菜单吃掉，从没 press 过，松开也不发。
        assert_eq!(held.release(w), None);

        // 按下发给 a，切到 b 之后才松开：松开仍然属于 a。
        held.press(t, a);
        let _ = b;
        assert_eq!(held.release(t), Some(a));

        // 失焦清空。
        held.press(t, b);
        held.clear();
        assert_eq!(held.release(t), None);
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
        let mut grid = GridState::new(GRID);
        grid.update(GRID);
        assert_eq!(grid.take_pending(), None, "same size is not a change");
        grid.update(GridSize { cols: 100, ..GRID });
        grid.update(GridSize { cols: 120, ..GRID });
        assert_eq!(grid.take_pending(), Some(GridSize { cols: 120, ..GRID }));
        assert_eq!(grid.take_pending(), None, "applied once");
        assert_eq!(grid.current().cols, 120);
    }

    #[test]
    fn exited_tab_closes_only_on_plain_keys() {
        let none = ModifiersState::empty();
        assert!(closes_exited_tab(&Key::Character("a".into()), none));
        assert!(closes_exited_tab(&Key::Named(NamedKey::Enter), none));
        assert!(closes_exited_tab(
            &Key::Character("A".into()),
            ModifiersState::SHIFT
        ));
        // 单按修饰键。
        for named in [
            NamedKey::Super,
            NamedKey::Shift,
            NamedKey::Control,
            NamedKey::Alt,
            NamedKey::CapsLock,
        ] {
            assert!(!closes_exited_tab(&Key::Named(named), none), "{named:?}");
        }
        // Cmd+T（新 tab 由命令表处理）、Cmd+Tab（切应用）。
        assert!(!closes_exited_tab(
            &Key::Character("t".into()),
            ModifiersState::SUPER
        ));
        assert!(!closes_exited_tab(
            &Key::Named(NamedKey::Tab),
            ModifiersState::SUPER
        ));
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
}
