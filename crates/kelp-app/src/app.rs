//! winit 事件循环骨架（设计草案 §1）。
//!
//! 现在只有窗口、tab 列表和快捷键。PTY、内核和渲染接入后，`Wakeup` 由 PTY 线程发出，
//! `RedrawRequested` 里取快照交给渲染器。

use log::{debug, info};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowAttributes, WindowId};

use crate::shortcuts::{self, Action, Platform};
use crate::tabs::{TabId, TabList};

#[derive(Debug)]
pub enum UserEvent {
    /// 某个 tab 的内核有新内容。PTY 线程用每个 tab 一个 AtomicBool 合并后才发（§1.3）。
    #[allow(dead_code)] // PTY 线程接入后由它发送
    Wakeup(TabId),
}

struct WindowState {
    window: Window,
    focused: bool,
    occluded: bool,
}

#[derive(Default)]
pub struct App {
    window: Option<WindowState>,
    tabs: TabList,
    modifiers: ModifiersState,
}

impl App {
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

    fn open_tab(&mut self) {
        let id = self.tabs.open();
        info!("opened {id:?}, {} tabs", self.tabs.len());
        self.redraw();
    }

    fn close_active_tab(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(id) = self.tabs.active() {
            self.tabs.close(id);
            info!("closed {id:?}, {} tabs", self.tabs.len());
        }
        // 关掉最后一个 tab 就关窗口；v1 只有一个窗口，所以直接退出。
        if self.tabs.is_empty() {
            event_loop.exit();
        } else {
            self.redraw();
        }
    }

    fn perform(&mut self, event_loop: &ActiveEventLoop, action: Action) {
        debug!("shortcut {action:?}");
        match action {
            Action::NewTab => self.open_tab(),
            Action::CloseTab => self.close_active_tab(event_loop),
            Action::SelectTab(idx) => {
                if self.tabs.select_index(idx) {
                    self.redraw();
                }
            }
            Action::SelectLastTab => {
                self.tabs.select_last();
                self.redraw();
            }
            Action::NextTab => {
                self.tabs.cycle(1);
                self.redraw();
            }
            Action::PrevTab => {
                self.tabs.cycle(-1);
                self.redraw();
            }
            Action::Quit => event_loop.exit(),
            // 下面这些要等内核接口：选区文本、粘贴编码、scrollback 视口。
            Action::Copy
            | Action::Paste
            | Action::ScrollPageUp
            | Action::ScrollPageDown
            | Action::ScrollToTop
            | Action::ScrollToBottom => {}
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
        self.create_window(event_loop);
        self.open_tab();
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Wakeup(tab) => {
                // 后台 tab 照常解析，但不画。
                if self.tabs.active() == Some(tab) {
                    self.redraw();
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
                // 之后在这里给活动 tab 发焦点上报（DECSET 1004）。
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
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                let action =
                    shortcuts::lookup(Platform::current(), &event.logical_key, self.modifiers);
                match action {
                    Some(action) if !event.repeat || repeatable(action) => {
                        self.perform(event_loop, action);
                    }
                    Some(_) => {}
                    None => debug!("key {:?} text {:?}", event.logical_key, event.text),
                }
            }
            WindowEvent::Ime(ime) => debug!("ime {ime:?}"),
            WindowEvent::Resized(size) => debug!("resized to {}x{}", size.width, size.height),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                info!("scale factor changed to {scale_factor}");
            }
            WindowEvent::RedrawRequested => {
                // 渲染器接入后：锁内核取快照 → 叠加预编辑和 tab 栏 → 渲染。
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
