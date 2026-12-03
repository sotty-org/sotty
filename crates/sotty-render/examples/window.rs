//! 冒烟测试：真实窗口 + surface，alacritty 后端喂一段 ANSI，按需渲染。
//! `cargo run -p sotty-render --example window`；设置 `SOTTY_EXIT_AFTER_MS` 时到点自动退出。

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::{ClipboardPolicy, Identity, Palette, RenderSnapshot, TermConfig, TerminalCore};
use sotty_render::{FontConfig, FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};
use sotty_term::alacritty::AlacrittyTerminal;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

const TEXT: &str = "\x1b[1;36mSotty\x1b[0m render smoke test · 中文 · 😀 · \x1b[4munderline\x1b[0m\r\n\x1b[41m red \x1b[42m green \x1b[44m blue \x1b[0m\r\n$ ";

struct State {
    window: Arc<Window>,
    renderer: Renderer,
    term: AlacrittyTerminal,
    snap: RenderSnapshot,
    pane: PaneView,
    frames: u32,
}

struct App {
    proxy: EventLoopProxy<()>,
    state: Option<State>,
    exit_at: Option<Instant>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let window = Arc::new(
            el.create_window(
                Window::default_attributes()
                    .with_title("sotty-render")
                    .with_inner_size(winit::dpi::LogicalSize::new(720.0, 360.0)),
            )
            .unwrap(),
        );
        let size = window.inner_size();
        let proxy = self.proxy.clone();
        let renderer = Renderer::new(
            GpuContext::new().unwrap(),
            window.clone(),
            (size.width, size.height),
            window.scale_factor(),
            RenderConfig {
                font: FontConfig {
                    size_pt: 14.0,
                    fallback: Vec::new(),
                    cell_height: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            Arc::new(move || {
                let _ = proxy.send_event(());
            }),
        )
        .unwrap();
        let grid = renderer.grid_size();
        let mut term = AlacrittyTerminal::new(&TermConfig {
            size: grid,
            scrollback_bytes: 1 << 20,
            palette: Palette::xterm(),
            identity: Identity {
                name: "Sotty".into(),
                version: "0.1.0".into(),
            },
            clipboard: ClipboardPolicy::default(),
            sync_timeout: Duration::from_millis(150),
        });
        term.advance(TEXT.as_bytes(), Instant::now());
        println!(
            "grid {}x{}, cell {}x{}",
            grid.cols, grid.rows, grid.cell_width_px, grid.cell_height_px
        );
        window.request_redraw();
        self.state = Some(State {
            window,
            renderer,
            term,
            snap: RenderSnapshot::default(),
            pane: PaneView::default(),
            frames: 0,
        });
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, _: ()) {
        if let Some(s) = &self.state {
            s.window.request_redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(s) = self.state.as_mut() else { return };
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                let grid = s.renderer.resize((size.width, size.height));
                s.term.resize(grid);
                s.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let grid = s.renderer.set_scale_factor(scale_factor).unwrap();
                s.term.resize(grid);
            }
            WindowEvent::Focused(f) => {
                s.renderer.set_focused(f);
                s.window.request_redraw();
            }
            WindowEvent::Occluded(false) => s.window.request_redraw(),
            WindowEvent::RedrawRequested => {
                s.term.snapshot(&mut s.snap);
                let outcome = s.renderer.render(&mut s.pane, &mut s.snap);
                s.frames += 1;
                println!("frame {}: {outcome:?}", s.frames);
                if matches!(outcome, FrameOutcome::NeedsRedraw(_)) {
                    s.window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        match self.exit_at {
            Some(t) if Instant::now() >= t => el.exit(),
            Some(t) => el.set_control_flow(ControlFlow::WaitUntil(t)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
    }
}

fn main() {
    let el = EventLoop::<()>::with_user_event().build().unwrap();
    let exit_at = std::env::var("SOTTY_EXIT_AFTER_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(|ms| Instant::now() + Duration::from_millis(ms));
    let mut app = App {
        proxy: el.create_proxy(),
        state: None,
        exit_at,
    };
    el.run_app(&mut app).unwrap();
}
