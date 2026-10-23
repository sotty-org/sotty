//! winit 前端（设计草案 §1）：建窗口，把 winit 的事件翻译成 [`Session`] 的调用，再派发它排出来
//! 的效果（[`Effect`]）。逻辑都在 kelp-appcore 的 `session` 模块；这里只留和 winit、AppKit 打交道的部分。

#[cfg(target_os = "macos")]
use std::cell::{Cell, RefCell};
use std::mem::ManuallyDrop;
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[cfg(target_os = "macos")]
use kelp_appcore::chrome::ChromeMode;
use kelp_appcore::dialog::{Answer, SheetSpec};
use kelp_appcore::host::{
    AppEffect, CursorShape, Effect, EffectQueue, Host, PngReader, WindowEffect,
};
use kelp_appcore::main_queue::{MainSender, Waker};
use kelp_appcore::paste::ClipboardSnapshot;
use kelp_appcore::window::{TitlebarMetrics, WindowId, surface_target};
use kelp_core::Appearance;
use log::{debug, info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{ElementState, Ime, Modifiers, MouseButton, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
#[cfg(target_os = "macos")]
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{CursorIcon, Fullscreen, Window, WindowAttributes};

use kelp_render::Preedit;

use crate::keymap;
#[cfg(target_os = "macos")]
use kelp_appcore::commands::{self, CommandState};
use kelp_appcore::config;
use kelp_appcore::context_menu;
#[cfg(target_os = "macos")]
use kelp_appcore::pane::SharedCore;
use kelp_appcore::session::{MainMsg, Session};
use kelp_appcore::settings;

/// [`kelp_appcore::main_queue::MainQueue`] 的 winit 实现：叫醒事件循环，`user_event` 里取走消息。EventLoopProxy 不是
/// Sync，放在锁里。
pub struct ProxyWaker(pub Mutex<EventLoopProxy<()>>);

impl Waker for ProxyWaker {
    fn wake(&self) {
        let _ = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .send_event(());
    }
}

/// 前端这边的窗口：winit 的窗口，正在显示的确认 sheet 和就地改名的输入框（用来从程序这边
/// 收起）。
struct FrontWindow {
    id: WindowId,
    window: Arc<Window>,
    /// sheet 的完成回调也要清掉它，所以放在共享的槽里（回调只拿弱引用）。
    #[cfg(target_os = "macos")]
    sheet: Rc<RefCell<Option<(u64, kelp_platform::Sheet)>>>,
    /// Metal 层下面的模糊和玻璃侧栏（[`WindowEffect::SetBackdrop`]），第一次要用时才建。
    #[cfg(target_os = "macos")]
    backdrop: Option<kelp_platform::Backdrop>,
    /// 就地改名的输入框（[`WindowEffect::BeginInlineEdit`]），带编号。结束时的回调也清它。
    #[cfg(target_os = "macos")]
    inline_edit: Rc<RefCell<Option<(u64, kelp_platform::InlineField)>>>,
}

#[cfg(target_os = "macos")]
impl FrontWindow {
    /// 收起这个确认框（[`WindowEffect::DismissSheet`]）。sheet 收起时的回调只经 `main_tx`
    /// 投递，不同步调回来。
    fn dismiss_sheet(&mut self, main_tx: &MainSender<MainMsg>, id: u64) {
        // 先取出来、放掉借用再收起：收起时完成回调可能当场来，它也要借这个槽。
        let shown = self.sheet.borrow_mut().take_if(|(shown, _)| *shown == id);
        if let Some((_, sheet)) = shown {
            sheet.dismiss();
        }
        // 不等完成回调：自己回报收起（[`kelp_appcore::dialog::Effect::Dismiss`] 的约定），回调万一不来
        // 队列也不会卡住。回调来了就是重复的那条，id 已经过期，什么也不做。
        main_tx.send(MainMsg::DialogResult {
            id,
            answer: Answer::Cancel,
        });
    }

    /// 挂上一个 sheet。挂不上（view 不在窗口里）时 kelp_platform 当场调回调，结果照样经
    /// 队列回来，[`kelp_appcore::dialog::Sheets`] 接着显示下一个。
    fn show_sheet(&mut self, main_tx: &MainSender<MainMsg>, id: u64, sheet: SheetSpec) {
        let ns_view = match self.window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::AppKit(handle)) => Some(handle.ns_view),
            _ => None,
        };
        let main_tx = main_tx.clone();
        let slot = Rc::downgrade(&self.sheet);
        // keylat 量按键时窗口是隐藏的：挂 sheet 会把它带出来（缺字体之类的提示），只记日志，
        // 当作已经收起。
        let ns_view = if cfg!(feature = "keylat") {
            let title = match &sheet {
                SheetSpec::Dialog(d) => &d.title,
                SheetSpec::Notice(n) => &n.title,
            };
            info!("keylat: not showing sheet {title:?}");
            None
        } else {
            ns_view
        };
        let Some(ns_view) = ns_view else {
            main_tx.send(match sheet {
                SheetSpec::Dialog(_) => MainMsg::DialogResult {
                    id,
                    answer: Answer::Cancel,
                },
                SheetSpec::Notice(_) => MainMsg::SheetEnded(id),
            });
            return;
        };
        match sheet {
            SheetSpec::Dialog(d) => {
                // SAFETY: ns_view 来自活着的窗口，在主线程上调用。
                let shown = unsafe {
                    kelp_platform::confirm_sheet(
                        ns_view,
                        &d.title,
                        &d.body,
                        &d.confirm_label,
                        &d.cancel_label,
                        move |yes| {
                            forget_sheet(&slot, id);
                            let answer = if yes { Answer::Confirm } else { Answer::Cancel };
                            main_tx.send(MainMsg::DialogResult { id, answer });
                        },
                    )
                };
                *self.sheet.borrow_mut() = shown.map(|sheet| (id, sheet));
            }
            SheetSpec::Notice(n) => {
                // SAFETY: 同上。
                unsafe {
                    kelp_platform::notice(ns_view, &n.title, &n.body, move || {
                        main_tx.send(MainMsg::SheetEnded(id));
                    })
                };
            }
        }
    }
}

#[cfg(target_os = "macos")]
impl FrontWindow {
    /// 在 tab 标题上叠输入框就地改名。结束时（Return、Tab、Esc、点了别处）经 `main_tx` 回报一次；
    /// 叠不上（view 不在窗口里）时 kelp_platform 当场回调取消，结果照样经队列回来。
    fn begin_inline_edit(
        &mut self,
        main_tx: &MainSender<MainMsg>,
        id: u64,
        rect: kelp_render::ui::Rect,
        font: kelp_platform::InlineFieldFont,
        text: &str,
    ) {
        // 上一个应该已经结束了（Session 先提交再开始）；万一还在，丢掉输入框，按取消回报一次，
        // 免得 Session 一直等它的结果、那个 tab 的标题一直不画。
        let stale = self.inline_edit.borrow_mut().take();
        if let Some((old, field)) = stale {
            drop(field);
            main_tx.send(MainMsg::InlineEditEnded {
                id: old,
                text: None,
            });
        }
        let main_tx = main_tx.clone();
        let Ok(RawWindowHandle::AppKit(handle)) = self.window.window_handle().map(|h| h.as_raw())
        else {
            main_tx.send(MainMsg::InlineEditEnded { id, text: None });
            return;
        };
        let slot = Rc::downgrade(&self.inline_edit);
        let rect = kelp_platform::Rect {
            x: f64::from(rect.x),
            y: f64::from(rect.y),
            w: f64::from(rect.w),
            h: f64::from(rect.h),
        };
        // SAFETY: ns_view 来自活着的窗口，在主线程上调用；winit 的视图接受第一响应者。
        let field = unsafe {
            kelp_platform::inline_text_field(handle.ns_view, rect, font, text, move |how| {
                // 回调可能在下面 `end_inline_edit` 借着槽的时候来（程序提交），那时槽已经取空。
                if let Some(slot) = slot.upgrade()
                    && let Ok(mut edit) = slot.try_borrow_mut()
                {
                    edit.take_if(|(shown, _)| *shown == id);
                }
                let text = match how {
                    kelp_platform::InlineEdit::Commit(text) => Some(text),
                    kelp_platform::InlineEdit::Cancel => None,
                };
                main_tx.send(MainMsg::InlineEditEnded { id, text });
            })
        };
        *self.inline_edit.borrow_mut() = field.map(|field| (id, field));
    }

    /// 结束就地改名：`keep` 时提交（回调照常回报），否则丢掉、不回报。已经结束了什么也不做。
    fn end_inline_edit(&mut self, id: u64, keep: bool) {
        // 先取出来、放掉借用：提交时回调当场就来，它也要借这个槽。
        let edit = self
            .inline_edit
            .borrow_mut()
            .take_if(|(shown, _)| *shown == id);
        if let Some((_, field)) = edit
            && keep
        {
            field.commit();
        }
    }
}

/// sheet 收起了：槽里还是它的话清掉（窗口没了就什么也不做）。
#[cfg(target_os = "macos")]
fn forget_sheet(slot: &Weak<RefCell<Option<(u64, kelp_platform::Sheet)>>>, id: u64) {
    if let Some(slot) = slot.upgrade()
        && let Ok(mut sheet) = slot.try_borrow_mut()
    {
        sheet.take_if(|(shown, _)| *shown == id);
    }
}

pub struct App {
    /// 渲染器的 surface 指着 `window` 的视图（[`Session::attach_window`] 的约定），所以
    /// Session 要先放掉：手动 drop，见 `impl Drop for App`。
    session: ManuallyDrop<Session>,
    window: Option<FrontWindow>,
    /// winit 的修饰键状态，翻译按键（[`keymap::input`]）要用；同时推给 Session。
    modifiers: Modifiers,
    /// 刚取消了一次组字，正在丢弃它残留的 IME 事件（见 [`ime_step`]）。
    ime_suppressed: bool,
    /// 最近一次 `CursorMoved` 的位置（物理像素）。按在视图上时，winit 在 `MouseInput` 按下之前
    /// 都会先发一次，位置就是这次按下的；读连击次数时用它核对当前事件就是这次按下（见
    /// [`App::click_count`]）。
    #[cfg(target_os = "macos")]
    cursor: Option<(f64, f64)>,
    /// 要画帧的窗口（[`Session::take_frames_wanted`]），每轮复用。
    frames: Vec<WindowId>,
    #[cfg(target_os = "macos")]
    menu_bar: Option<kelp_platform::MenuBar>,
    /// 给菜单的 validateMenuItem 用的状态快照，每轮事件之后同步。
    #[cfg(target_os = "macos")]
    menu_state: Rc<MenuState>,
    /// 缓存"减少透明度"和"减弱动态效果"，变了时叫醒事件循环（`about_to_wait` 再读缓存）。
    #[cfg(target_os = "macos")]
    display_options: Option<kelp_platform::DisplayOptionsObserver>,
}

/// AppKit 问菜单项能不能用时，App 正被事件循环借着，拿不到。所以 App 每轮事件之后把要用的
/// 状态抄一份到这里，菜单的回调只读它。选区随时会变（子进程输出也会清掉它），不抄，用时锁
/// 活动 tab 的内核现查。
#[cfg(target_os = "macos")]
#[derive(Default)]
struct MenuState {
    tab_count: Cell<usize>,
    pane_count: Cell<usize>,
    tabs_on_side: Cell<bool>,
    sidebar_shown: Cell<bool>,
    full_screen: Cell<bool>,
    active_core: RefCell<Option<SharedCore>>,
}

#[cfg(target_os = "macos")]
impl CommandState for MenuState {
    fn tab_count(&self) -> usize {
        self.tab_count.get()
    }

    fn tabs_on_side(&self) -> bool {
        self.tabs_on_side.get()
    }

    fn sidebar_shown(&self) -> bool {
        self.sidebar_shown.get()
    }

    fn is_full_screen(&self) -> bool {
        self.full_screen.get()
    }

    /// winit 前端只有一个窗口（macos-shell.md 第 4b 阶段第 6 节）。
    fn can_open_windows(&self) -> bool {
        false
    }

    fn has_window(&self) -> bool {
        true
    }

    fn can_open_tab(&self) -> bool {
        true
    }

    fn pane_count(&self) -> usize {
        self.pane_count.get()
    }

    fn has_selection(&self) -> bool {
        // 同步时正借着（理论上不会和菜单回调重叠）就当作有，宁可多一次空操作，也不让 Cmd+C 变灰。
        self.active_core.try_borrow().map_or(true, |core| {
            core.as_ref()
                .is_some_and(|core| core.lock().has_selection())
        })
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // SAFETY: 这之后不再用 session；窗口等字段在这个函数返回后才 drop。
        unsafe { ManuallyDrop::drop(&mut self.session) };
    }
}

impl App {
    pub fn new(session: Session) -> Self {
        Self {
            session: ManuallyDrop::new(session),
            window: None,
            modifiers: Modifiers::default(),
            ime_suppressed: false,
            #[cfg(target_os = "macos")]
            cursor: None,
            frames: Vec::new(),
            #[cfg(target_os = "macos")]
            menu_bar: None,
            #[cfg(target_os = "macos")]
            menu_state: Rc::default(),
            #[cfg(target_os = "macos")]
            display_options: None,
        }
    }

    fn create_window(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<()> {
        // 先隐藏创建，等尺寸定下来再显示，避免第一帧闪一下默认尺寸（render-proto 的经验）。
        let attrs = WindowAttributes::default()
            .with_title("Kelp")
            .with_inner_size(LogicalSize::new(1000.0, 640.0))
            .with_visible(false);
        // 透明标题栏、内容铺满：标题栏这一条显示的是我们画的 tab 栏，颜色跟着主题走；
        // 标题文字隐藏，但标题照样设，Window 菜单和 Mission Control 要用（kelp-shell.md §2）。
        #[cfg(target_os = "macos")]
        let attrs = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attrs
                .with_titlebar_transparent(true)
                .with_fullsize_content_view(true)
                .with_title_hidden(true)
        };
        let window = Arc::new(event_loop.create_window(attrs)?);

        // 一直开着 IME：macOS 上 dead key 组合也要靠它（§3.2）。
        window.set_ime_allowed(true);
        #[cfg(target_os = "macos")]
        {
            use winit::platform::macos::{OptionAsAlt, WindowExtMacOS};
            window.set_option_as_alt(OptionAsAlt::OnlyLeft);
            // 按住 tab 拖动时不能让系统把整个窗口拖走；标题栏空白处的拖动由
            // `titlebar_press` 自己发起（kelp-shell.md §2.4）。
            if let Ok(handle) = window.window_handle()
                && let RawWindowHandle::AppKit(handle) = handle.as_raw()
                // SAFETY: ns_view 来自活着的窗口，在主线程上调用。
                && let Err(err) = unsafe { kelp_platform::keep_window_still_on_drag(handle.ns_view) }
            {
                let problem = format!("tabs may move the window when dragged: {err}");
                warn!("{problem}");
                // 多半是升级 winit 后它的视图自己实现了这个方法（kelp-shell.md §2.4）。开发时
                // 要看得见，不能只留一条日志；发布版不打扰用户。
                if cfg!(debug_assertions) {
                    self.session.note_problem(problem);
                }
            }
            // Dock 的 Quit、关机、注销也要先问（kelp-shell.md §7）。放在这里是为了和上面一样，
            // 失败时赶得上下面的启动提示。
            let main_tx = self.session.main_tx();
            if let Err(err) = kelp_platform::handle_terminate_requests(move || {
                main_tx.send(MainMsg::TerminateRequested);
            }) {
                let problem =
                    format!("quitting from the Dock or at logout will not ask first: {err}");
                warn!("{problem}");
                if cfg!(debug_assertions) {
                    self.session.note_problem(problem);
                }
            }
        }

        let id = WindowId(1);
        let size = window.inner_size();
        // SAFETY: window 放在 FrontWindow 里；App 的 Drop 先放掉 session（渲染器的 surface），
        // 再放 window（见 `impl Drop for App`）。
        // 要带上 display handle：GpuContext 的 instance 建时没有，wgpu 30 两边都没有就拒绝建 surface。
        unsafe {
            let target = surface_target(&*window)?;
            self.session.attach_window(
                id,
                target,
                (size.width, size.height),
                window.scale_factor(),
                ChromeMode::Drawn,
                0,
            )?;
        }
        // 视图换成 kelp-platform 的子类：Services、无障碍（§3.6）和输入法的修补（§3.7）都靠它。
        // 要在开始收键盘事件之前；文字来源是窗口的，attach_window 之后才有。
        #[cfg(target_os = "macos")]
        if let Some(text) = self.session.view_text(id)
            && let Ok(handle) = window.window_handle()
            && let RawWindowHandle::AppKit(handle) = handle.as_raw()
            // SAFETY: ns_view 来自活着的窗口，在主线程上调用；退出前在 exiting 里 forget_view。
            && let Err(err) = unsafe {
                let content = crate::view_content::Content(text);
                kelp_platform::extend_view(handle.ns_view, Rc::new(content))
            }
        {
            let problem = format!("Services, accessibility and input method fixes are off: {err}");
            warn!("{problem}");
            if cfg!(debug_assertions) {
                self.session.note_problem(problem);
            }
        }
        self.window = Some(FrontWindow {
            id,
            window,
            #[cfg(target_os = "macos")]
            sheet: Rc::default(),
            #[cfg(target_os = "macos")]
            backdrop: None,
            #[cfg(target_os = "macos")]
            inline_edit: Rc::default(),
        });
        #[cfg(target_os = "macos")]
        {
            // 用户在系统设置里改"减少透明度"、"减弱动态效果"时 Kelp 多半不在前台，事件循环不一定醒，靠它叫醒。
            // 发 RenderWake 只是为了叫醒（顺带重画一帧），about_to_wait 里再读它缓存的值。
            let main_tx = self.session.main_tx();
            self.display_options = Some(kelp_platform::observe_display_options(move || {
                main_tx.send(MainMsg::RenderWake);
            }));
            // 窗口显示之前就定下来，第一帧就对
            self.sync_force_opaque();
        }
        // 主题定下的窗口外观和背景色要在显示之前设好（窗口还隐藏着，第一帧就是对的颜色）。
        self.flush(event_loop);
        // 先显示再推标题栏几何：显示前读到的可能还是旧的（之后有变化由每轮的
        // `relayout_if_changed` 兜底）。Session 收到第一次推送才定下网格。
        // keylat 量按键延迟时窗口不显示，免得抢焦点（src/keylat.rs）。
        #[cfg(not(all(feature = "keylat", target_os = "macos")))]
        if let Some(w) = &self.window {
            #[cfg(all(feature = "frame-stats", target_os = "macos"))]
            if crate::frame_bench::on() {
                if let Some(view) = self.ns_view() {
                    crate::frame_bench::show(view);
                }
            } else {
                w.window.set_visible(true);
            }
            #[cfg(not(all(feature = "frame-stats", target_os = "macos")))]
            w.window.set_visible(true);
        }
        self.push_titlebar();
        Ok(())
    }

    /// 终端窗口的 NSView，给 kelp_platform 里要视图的函数用（比较指针、读当前事件的连击次数、
    /// 菜单、退出时的清理）。
    #[cfg(target_os = "macos")]
    fn ns_view(&self) -> Option<std::ptr::NonNull<std::ffi::c_void>> {
        let handle = self.window.as_ref()?.window.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::AppKit(handle) => Some(handle.ns_view),
            _ => None,
        }
    }

    /// 这次鼠标按下的连击次数。winit 的 `MouseInput` 不带它，macOS 上读当前事件的
    /// `NSEvent.clickCount`，和 Swift 外壳一样交给 Session。读不到（别的平台、当前事件不是这次
    /// 按下：键或位置对不上）时是 None，Session 按格子自己数。
    fn click_count(&self, button: MouseButton) -> Option<u8> {
        #[cfg(target_os = "macos")]
        {
            let view = self.ns_view()?;
            // winit 按 `NSEvent.buttonNumber` 分键（0 左、1 右、2 中、3 后退、4 前进，其余 Other）。
            let number = match button {
                MouseButton::Left => 0,
                MouseButton::Right => 1,
                MouseButton::Middle => 2,
                MouseButton::Back => 3,
                MouseButton::Forward => 4,
                MouseButton::Other(n) => n as isize,
            };
            // SAFETY: ns_view 来自活着的窗口，winit 在主线程上分发事件。
            unsafe { kelp_platform::current_click_count(view, number, self.cursor?) }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = button;
            None
        }
    }

    /// 把"减少透明度"和系统有没有玻璃推给 Session，透明不透明由它定（全屏走 `set_titlebar` 的
    /// `fullscreen`，和 Swift 外壳同一套规则）。每轮推一次，只读缓存："减少透明度"变了有
    /// `display_options` 叫醒。
    #[cfg(target_os = "macos")]
    fn sync_force_opaque(&mut self) {
        let reduce = self
            .display_options
            .as_ref()
            .is_some_and(|o| o.reduce_transparency());
        self.session.set_reduce_transparency(reduce);
        self.session
            .set_glass_supported(kelp_platform::glass_available());
    }

    /// 用户是不是正在拖窗口边缘改尺寸，推给 Session（拖动期间网格不居中，kelp-render.md §5）。
    /// winit 没有拖动开始和结束的事件：Resized 里推一次，每轮再推一次；拖动期间 Session 定时
    /// 叫醒事件循环，松手以后没有别的事件也会推到 false。
    #[cfg(target_os = "macos")]
    fn push_live_resize(&mut self) {
        if let (Some(id), Some(view)) = (self.window.as_ref().map(|w| w.id), self.ns_view()) {
            // SAFETY: ns_view 来自活着的窗口，在主线程上调用。
            let live = unsafe { kelp_platform::in_live_resize(view) };
            self.session.set_live_resize(id, live);
        }
    }

    /// 把菜单回调要用的状态抄过去（见 [`MenuState`]）。
    #[cfg(target_os = "macos")]
    fn sync_menu_state(&self) {
        let state = self
            .session
            .command_state(self.window.as_ref().map(|w| w.id));
        self.menu_state.tab_count.set(state.tab_count());
        self.menu_state.pane_count.set(state.pane_count());
        self.menu_state.tabs_on_side.set(state.tabs_on_side());
        self.menu_state.sidebar_shown.set(state.sidebar_shown());
        self.menu_state.full_screen.set(state.is_full_screen());
        if let Ok(mut core) = self.menu_state.active_core.try_borrow_mut() {
            *core = self.session.active_core();
        }
    }

    /// Settings…（⌘,）：打开设置窗口（kelp-settings-ui，SwiftUI）。窗口的状态和逻辑在
    /// [`settings::SettingsWindow`]，由窗口的回调持有，每次打开都重新读配置、重新探测导入来源。
    /// 只有 "Open Settings File" 经 [`MainMsg::SettingsEvent`] 回到 Session 的 `settings_event`。
    /// 改了设置写进配置文件，由热重载应用。不是 macOS 时直接打开配置文件。
    /// 属于前端：派发 [`AppEffect::OpenSettingsWindow`] 时调。
    fn open_settings_window(&mut self) {
        let main_tx = self.session.main_tx();
        let mut window =
            settings::SettingsWindow::new(kelp_import::Env::current(), config::default_path());
        let opened = kelp_settings_ui::open(&window.view().to_string(), move |event| match window
            .handle(event, std::time::SystemTime::now())
        {
            settings::Effect::Update => kelp_settings_ui::update(&window.view().to_string()),
            settings::Effect::OpenSettingsFile => {
                main_tx.send(MainMsg::SettingsEvent(event.to_owned()));
            }
            settings::Effect::Ignore => warn!(
                "unknown settings window event: {}",
                kelp_appcore::sanitize::clean(event, 200)
            ),
        });
        if !opened {
            self.session.open_settings_file();
        }
    }

    /// winit 的 IME 事件先过 [`ime_step`]（winit 专用的规则），再交给中立的
    /// [`Session::preedit`]、[`Session::commit_text`]（Swift 外壳直接调这两个）。
    fn handle_ime(&mut self, win: WindowId, ime: Ime) {
        match ime_step(&mut self.ime_suppressed, ime) {
            ImeStep::Ignore => {}
            ImeStep::Preedit(preedit) => self.session.preedit(win, preedit),
            ImeStep::Commit(text) => self.session.commit_text(win, &text),
        }
    }

    /// 每个 winit 回调结束时调：取到队列为空（[`EffectQueue::drain`]），最后合成一次重画请求。
    /// 派发时调回 Session（比如设置窗口开不了、改开配置文件）产生的效果排在队尾，这一次接着取完。
    fn flush(&mut self, event_loop: &ActiveEventLoop) {
        EffectQueue::drain(
            self,
            |app| app.session.effects(),
            |app, effect| match effect {
                Effect::App(effect) => app.apply_app(event_loop, effect),
                Effect::Window(win, effect) => app.apply_window(win, effect),
            },
        );
        self.session.take_frames_wanted(&mut self.frames);
        for win in self.frames.drain(..) {
            match &self.window {
                Some(w) if w.id == win => w.window.request_redraw(),
                _ => debug!("no window {win:?} to redraw"),
            }
        }
    }

    /// 把窗口现在的标题栏几何推给逻辑（[`Session::set_titlebar`]）。
    fn push_titlebar(&mut self) {
        if let Some(w) = &self.window {
            self.session.set_titlebar(w.id, titlebar_of(&w.window));
        }
    }

    fn apply_app(&mut self, event_loop: &ActiveEventLoop, effect: AppEffect) {
        match effect {
            AppEffect::Activate => {
                #[cfg(target_os = "macos")]
                kelp_platform::bring_to_front();
            }
            AppEffect::DockBadge(label) => {
                #[cfg(target_os = "macos")]
                kelp_platform::set_dock_badge(label.as_deref());
                #[cfg(not(target_os = "macos"))]
                let _ = label;
            }
            AppEffect::RequestAttention => {
                #[cfg(target_os = "macos")]
                kelp_platform::request_attention();
            }
            AppEffect::OpenTextEditor(path) => {
                let main_tx = self.session.main_tx();
                let opened = open_in_text_editor(&path, move |reason| {
                    main_tx.send(MainMsg::SettingsFailed(reason));
                });
                if let Err(err) = opened {
                    warn!("could not open {}: {err}", path.display());
                    self.session
                        .settings_failed(&format!("{}: {err}", path.display()));
                }
            }
            AppEffect::OpenSettingsWindow => self.open_settings_window(),
            AppEffect::ReplyTerminate(ok) => {
                // 答复退出之后 AppKit 发 applicationWillTerminate（winit 调 `exiting`），
                // 然后直接结束进程，run_app 不会返回。
                #[cfg(target_os = "macos")]
                kelp_platform::reply_to_terminate(ok);
                #[cfg(not(target_os = "macos"))]
                let _ = ok;
            }
            AppEffect::Quit => event_loop.exit(),
            // winit 前端只有一个窗口（`set_can_open_windows` 没调），Session 不发。
            AppEffect::NewWindow(seed) => debug!("new window {seed} ignored"),
        }
    }

    fn apply_window(&mut self, win: WindowId, effect: WindowEffect) {
        let Some(w) = self.window.as_mut().filter(|w| w.id == win) else {
            debug!("no window {win:?} for {effect:?}");
            return;
        };
        #[cfg(target_os = "macos")]
        let ns_view = match w.window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::AppKit(handle)) => Some(handle.ns_view),
            _ => None,
        };
        match effect {
            WindowEffect::SetTitle(title) => w.window.set_title(&title),
            WindowEffect::ToggleFullscreen => {
                let next = match w.window.fullscreen() {
                    Some(_) => None,
                    None => Some(Fullscreen::Borderless(None)),
                };
                w.window.set_fullscreen(next);
            }
            WindowEffect::SetMinSize(width, height) => w
                .window
                .set_min_inner_size(Some(LogicalSize::new(width, height))),
            WindowEffect::SetAppearance(appearance) => w.window.set_theme(appearance.map(to_winit)),
            WindowEffect::SetBackground { rgb, opacity } => {
                #[cfg(target_os = "macos")]
                if let Some(view) = ns_view {
                    // SAFETY: ns_view 来自活着的窗口，在主线程上调用。
                    unsafe { kelp_platform::set_window_background(view, rgb, opacity) };
                }
                #[cfg(not(target_os = "macos"))]
                let _ = (rgb, opacity);
            }
            WindowEffect::SetBackdrop { blur, glass } => {
                // session 只在变化时发、不重发，所以这里放弃一次就要留下记录。
                #[cfg(target_os = "macos")]
                if let Some(view) = ns_view {
                    if w.backdrop.is_none() {
                        // SAFETY: ns_view 来自活着的窗口，在主线程上调用。
                        w.backdrop = unsafe { kelp_platform::Backdrop::new(view) };
                    }
                    match &mut w.backdrop {
                        Some(b) => {
                            let rect = glass.map(|r| kelp_platform::Rect {
                                x: r.x as f64,
                                y: r.y as f64,
                                w: r.w as f64,
                                h: r.h as f64,
                            });
                            // session 只在 glass_available() 时要玻璃，两边应该一致
                            if b.set(blur, rect) != glass.is_some() {
                                warn!(
                                    "glass sidebar: wanted {glass:?} but the glass view is not shown"
                                );
                            }
                        }
                        None => warn!(
                            "backdrop: no view off the main thread; dropped blur {blur}, glass {glass:?}"
                        ),
                    }
                } else {
                    warn!(
                        "backdrop: the window has no AppKit view; dropped blur {blur}, glass {glass:?}"
                    );
                }
                #[cfg(not(target_os = "macos"))]
                let _ = (blur, glass);
            }
            WindowEffect::SetCursor(shape) => w.window.set_cursor(match shape {
                CursorShape::Default => CursorIcon::Default,
                CursorShape::Pointer => CursorIcon::Pointer,
                CursorShape::ColResize => CursorIcon::ColResize,
                CursorShape::RowResize => CursorIcon::RowResize,
                CursorShape::OpenHand => CursorIcon::Grab,
            }),
            WindowEffect::SetImeRect(area) => w.window.set_ime_cursor_area(
                LogicalPosition::new(area.x, area.y),
                LogicalSize::new(area.w, area.h),
            ),
            // 系统输入法丢掉 marked text，再把 winit 的 IME 关一下再开，重置它自己的组字状态。
            // 关掉时排在后面的 `Ime::Disabled` 到来之前，残留的 Preedit/Commit 都丢掉
            // （`ime_suppressed`，见 `ime_step`）。
            WindowEffect::ImeCancel => {
                self.ime_suppressed = true;
                #[cfg(target_os = "macos")]
                if let Some(view) = ns_view {
                    // SAFETY: ns_view 来自活着的窗口，在主线程上调用。
                    unsafe { kelp_platform::discard_marked_text(view) };
                }
                w.window.set_ime_allowed(false);
                w.window.set_ime_allowed(true);
            }
            WindowEffect::SetTooltip(text) => {
                #[cfg(target_os = "macos")]
                if let Some(view) = ns_view {
                    // SAFETY: ns_view 来自活着的窗口，在主线程上调用。
                    unsafe { kelp_platform::set_tooltip(view, text) };
                }
                #[cfg(not(target_os = "macos"))]
                let _ = text;
            }
            // 在 mouseDown 里同步做：winit 同步分发鼠标事件，派发也在同一个回调里。
            WindowEffect::TitlebarPress => {
                #[cfg(target_os = "macos")]
                if let Some(view) = ns_view {
                    // SAFETY: ns_view 来自活着的窗口，在主线程上调用。
                    unsafe { kelp_platform::titlebar_mouse_down(view) };
                }
                #[cfg(not(target_os = "macos"))]
                let _ = w.window.drag_window();
            }
            WindowEffect::PopupMenu { items, at, facts } => {
                // 不带位置的只有原生 tab 栏（ChromeMode::Native）发，这里是 Drawn。
                let Some(at) = at else {
                    debug!("popup menu without a position dropped");
                    return;
                };
                #[cfg(target_os = "macos")]
                if let Some(view) = ns_view {
                    let main_tx = self.session.main_tx();
                    // SAFETY: ns_view 来自活着的窗口，在主线程上调用；窗口活过这一轮事件处理。
                    // 菜单推到这一轮事件处理之后再弹，不在这里转嵌套的 run loop。
                    unsafe {
                        kelp_platform::pop_up_menu(
                            view,
                            &items,
                            at,
                            move |id| {
                                main_tx.send(MainMsg::ContextCommand(id));
                            },
                            move |id| {
                                context_menu::item(id)
                                    .is_some_and(|i| context_menu::enabled(i, facts))
                            },
                        )
                    };
                }
                #[cfg(not(target_os = "macos"))]
                let _ = (items, at, facts);
            }
            WindowEffect::ShowSheet { id, sheet } => {
                #[cfg(target_os = "macos")]
                w.show_sheet(&self.session.main_tx(), id, sheet);
                #[cfg(not(target_os = "macos"))]
                let _ = (id, sheet);
            }
            WindowEffect::DismissSheet(id) => {
                #[cfg(target_os = "macos")]
                w.dismiss_sheet(&self.session.main_tx(), id);
                #[cfg(not(target_os = "macos"))]
                let _ = id;
            }
            WindowEffect::BeginInlineEdit {
                id,
                rect,
                font_size,
                font_weight,
                text,
            } => {
                #[cfg(target_os = "macos")]
                w.begin_inline_edit(
                    &self.session.main_tx(),
                    id,
                    rect,
                    kelp_platform::InlineFieldFont {
                        size: f64::from(font_size),
                        weight: f64::from(font_weight),
                    },
                    &text,
                );
                // 别的平台还没有原生输入框：当场取消，Session 不会一直等着。
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = (rect, font_size, font_weight, text);
                    self.session
                        .main_tx()
                        .send(MainMsg::InlineEditEnded { id, text: None });
                }
            }
            WindowEffect::EndInlineEdit { id, keep } => {
                #[cfg(target_os = "macos")]
                w.end_inline_edit(id, keep);
                #[cfg(not(target_os = "macos"))]
                let _ = (id, keep);
            }
            // 原生 tab 栏的效果，Drawn 时 Session 不发。
            WindowEffect::TabsChanged { .. }
            | WindowEffect::TabLayoutChanged(_)
            | WindowEffect::BeginTabRename(_)
            | WindowEffect::BeginPaneDrag { .. } => {}
            // winit 前端不发系统通知（只跳 Dock 图标）。
            WindowEffect::AgentNotify { .. } => {}
            // 只有一个窗口时 Session 发 Quit，不发这个。
            WindowEffect::Close => debug!("close window ignored"),
        }
    }

    fn resume(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        event_loop.set_control_flow(ControlFlow::Wait);
        #[cfg(target_os = "macos")]
        kelp_platform::disable_automatic_window_tabbing();
        if let Some(theme) = event_loop.system_theme() {
            self.session
                .set_system_appearance(to_appearance(Some(theme)));
        }
        self.session
            .set_double_click_interval(crate::mouse_input::multi_click());
        if let Err(err) = self.create_window(event_loop) {
            log::error!("failed to create window: {err:#}");
            event_loop.exit();
            return;
        }
        #[cfg(target_os = "macos")]
        {
            let main_tx = self.session.main_tx();
            let state = self.menu_state.clone();
            let view = self.ns_view();
            let win = self.window.as_ref().map(|w| w.id);
            self.menu_bar = kelp_platform::MenuBar::install(
                &commands::menu_bar(),
                move |id, repeat| {
                    // 设置窗口这类别的窗口在前面时，作用在终端上的命令不执行，⌘W 关的是它。
                    // 在菜单的回调里当场判断（前端的事），交给逻辑的只有要执行的命令。
                    if let Some(action) = commands::action(id)
                        && view.is_some_and(kelp_platform::key_window_is_elsewhere)
                    {
                        match elsewhere(action) {
                            commands::Elsewhere::Run => {}
                            commands::Elsewhere::CloseKeyWindow => {
                                if commands::runs_on(action, repeat) {
                                    kelp_platform::close_key_window();
                                }
                                return;
                            }
                            commands::Elsewhere::Ignore => return,
                        }
                    }
                    main_tx.send(MainMsg::Command(win, id, repeat));
                },
                {
                    let state = state.clone();
                    move |id| {
                        let elsewhere = view.is_some_and(kelp_platform::key_window_is_elsewhere);
                        menu_item_enabled(id, &*state, elsewhere)
                    }
                },
                move |id| commands::menu_item_title(id, &*state),
            );
            self.sync_menu_state();
        }
        #[cfg(feature = "frame-stats")]
        self.session.record_frame_stats("winit");
        // keylat 用 process::exit 结束，走不到 `exiting` 的清理，所以不建命令行目录和 socket。
        self.session
            .start(cfg!(all(feature = "keylat", target_os = "macos")));
        #[cfg(all(feature = "keylat", target_os = "macos"))]
        if let Some(view) = self.ns_view() {
            crate::keylat::start(view);
        }
    }

    fn on_window_event(&mut self, event: WindowEvent) {
        let Some(id) = self.window.as_ref().map(|w| w.id) else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => self.session.close_requested(id),
            WindowEvent::Focused(focused) => self.session.focus_changed(id, focused),
            // 只在跟随系统时收到（设了显式外观的窗口 winit 不发），这时窗口的明暗就是系统的。
            WindowEvent::ThemeChanged(theme) => {
                self.session
                    .set_system_appearance(to_appearance(Some(theme)));
            }
            WindowEvent::Occluded(occluded) => self.session.occlusion_changed(id, occluded),
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods;
                self.session.set_modifiers(keymap::modifiers(mods.state()));
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                // 被取消的组字残留的事件都在取消时同步排进了队列，排在这次按键前面；到这里
                // 还没等到 Disabled 的话也不再等，免得输入法从此失灵。
                if event.state == ElementState::Pressed {
                    self.ime_suppressed = false;
                }
                self.session.key(id, keymap::input(&event, &self.modifiers));
                #[cfg(all(feature = "keylat", target_os = "macos"))]
                crate::keylat::record();
            }
            WindowEvent::Ime(ime) => self.handle_ime(id, ime),
            WindowEvent::CursorMoved { position, .. } => {
                #[cfg(target_os = "macos")]
                {
                    self.cursor = Some((position.x, position.y));
                }
                self.session.pointer_moved(id, (position.x, position.y));
            }
            WindowEvent::CursorLeft { .. } => self.session.pointer_left(id),
            WindowEvent::MouseWheel { delta, .. } => self
                .session
                .scroll_wheel(id, crate::mouse_input::scroll_delta(delta)),
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                let clicks = if pressed {
                    self.click_count(button)
                } else {
                    None
                };
                self.session
                    .mouse_button(id, core_button(button), pressed, clicks);
            }
            WindowEvent::Resized(size) => {
                // 进出全屏也会来一次 Resized，红绿灯的让位跟着重读。
                self.push_titlebar();
                // 拖动的第一次 Resized 就要贴左上角：这一帧在 resized 里当场画。
                #[cfg(target_os = "macos")]
                self.push_live_resize();
                self.session.resized(id, (size.width, size.height));
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // winit 保持逻辑尺寸，随后还会来一次 Resized（§4.3）。
                self.push_titlebar();
                self.session.scale_changed(id, scale_factor);
            }
            WindowEvent::RedrawRequested => self.session.frame(id),
            // 一个文件一个事件；Session 攒到这一轮的 tick 再一起粘贴。
            WindowEvent::DroppedFile(path) => self.session.file_dropped(id, path),
            _ => {}
        }
    }
}

/// [`Host`] 的 winit 实现：读剪贴板用 kelp-platform（macOS 是 NSPasteboard，能读文件和图片），
/// 写用 arboard，第一次用到时才打开。
#[derive(Default)]
pub struct WinitHost {
    clipboard: Option<arboard::Clipboard>,
}

impl WinitHost {
    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            match arboard::Clipboard::new() {
                Ok(clipboard) => self.clipboard = Some(clipboard),
                Err(err) => warn!("clipboard unavailable: {err}"),
            }
        }
        self.clipboard.as_mut()
    }
}

impl Host for WinitHost {
    fn clipboard_snapshot(&mut self) -> ClipboardSnapshot {
        kelp_platform::clipboard_snapshot()
    }

    fn clipboard_read_text(&mut self) -> Option<String> {
        kelp_platform::clipboard_read_text()
    }

    fn clipboard_read_file_urls(&mut self) -> Vec<PathBuf> {
        kelp_platform::clipboard_read_file_urls()
    }

    fn clipboard_png_reader(&mut self) -> PngReader {
        // kelp-platform 读剪贴板不要求主线程（macos/clipboard.rs 开头）。
        Box::new(kelp_platform::clipboard_read_png)
    }

    fn clipboard_write(&mut self, text: String) {
        if let Some(clipboard) = self.clipboard()
            && let Err(err) = clipboard.set_text(text)
        {
            warn!("copy failed: {err}");
        }
    }
}

impl ApplicationHandler<()> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.resume(event_loop);
        self.flush(event_loop);
    }

    /// [`kelp_appcore::main_queue::MainQueue`] 叫醒了主线程。
    fn user_event(&mut self, event_loop: &ActiveEventLoop, (): ()) {
        self.session.process_main_queue();
        self.flush(event_loop);
    }

    /// 系统退出时 AppKit 直接结束进程，App 不会被 drop，所以要清理的东西在这里放掉。正常退出时
    /// 也会先经过这里。
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        #[cfg(target_os = "macos")]
        if let Some(view) = self.ns_view() {
            kelp_platform::forget_view(view);
        }
        self.session.shutdown();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // 前端每轮推一次：标题栏几何可能在没有 Resized 的时候变（进出全屏的动画结束、窗口
        // 刚显示出来）；系统明暗在窗口设了显式外观时没有 ThemeChanged，换回跟随系统时要用。
        self.push_titlebar();
        if let Some(theme) = event_loop.system_theme() {
            self.session
                .set_system_appearance(to_appearance(Some(theme)));
        }
        #[cfg(target_os = "macos")]
        self.session.set_app_active(kelp_platform::app_is_active());
        #[cfg(target_os = "macos")]
        self.sync_force_opaque();
        #[cfg(target_os = "macos")]
        self.push_live_resize();
        self.session
            .set_double_click_interval(crate::mouse_input::multi_click());
        #[cfg(target_os = "macos")]
        if let Some(options) = &self.display_options {
            self.session.set_reduce_motion(options.reduce_motion());
        }
        let wake = self.session.tick(Instant::now());
        #[cfg(target_os = "macos")]
        self.sync_menu_state();
        event_loop.set_control_flow(match wake {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
        self.flush(event_loop);
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            self.session.timer_fired();
        }
        // 到点的失败帧重试当场发出这一帧，不等这一轮的 about_to_wait。别的定时（动画、闪烁、
        // 滚动条、agent）由 about_to_wait 里的 tick 决定要不要画。
        self.flush(event_loop);
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        self.on_window_event(event);
        self.flush(event_loop);
    }
}

fn open_in_text_editor(
    path: &std::path::Path,
    on_failure: impl FnOnce(String) + Send + 'static,
) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        kelp_platform::open_in_text_editor(path, on_failure)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, on_failure);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "opening files is not implemented on this platform yet",
        ))
    }
}

/// 一个 IME 事件要做的事（[`ime_step`]）。
#[derive(Clone, Debug, PartialEq)]
enum ImeStep {
    Ignore,
    /// 换掉预编辑；None 是清掉。
    Preedit(Option<Preedit>),
    /// 清掉预编辑，提交这段文字。
    Commit(String),
}

/// `handle_ime` 的规则。`suppressed` 见 cancel_composition：取消组字之后、Disabled 到来之前的
/// IME 事件属于被取消的组字，丢掉；Enabled 表示新一次组字开始了（万一 Disabled 没来，也不能
/// 一直丢下去），照常处理。
///
/// 预编辑只在渲染端合成，盖在光标所在行上，不写进内核（kelp-render §5.8）。kelp-platform 修补
/// winit 之后（kelp-app.md §3.7），不经组字的提交也会先来一个 Preedit，只提交一次：
/// - keyDown 外面（字符检视器、听写）：`Preedit("。")`、`Preedit("")`、`Commit("。")`、
///   `Preedit("")`，最后那个来自复位；
/// - keyDown 里（拼音的中文标点）：只有前 3 个，没有最后的 `Preedit("")`。`Commit` 本身就清掉
///   预编辑，两种都不留残影。
fn ime_step(suppressed: &mut bool, ime: Ime) -> ImeStep {
    if *suppressed {
        match ime {
            Ime::Disabled => {
                *suppressed = false;
                return ImeStep::Ignore;
            }
            Ime::Enabled => *suppressed = false,
            _ => return ImeStep::Ignore,
        }
    }
    match ime {
        Ime::Preedit(text, cursor) => ImeStep::Preedit((!text.is_empty()).then_some(Preedit {
            text,
            cursor,
            clusters: Vec::new(),
        })),
        Ime::Commit(text) => ImeStep::Commit(text),
        Ime::Disabled => ImeStep::Preedit(None),
        Ime::Enabled => ImeStep::Ignore,
    }
}

/// winit 的鼠标键 → 内核的。别的键（多出来的侧键）不处理。
fn core_button(button: MouseButton) -> Option<kelp_core::MouseButton> {
    Some(match button {
        MouseButton::Left => kelp_core::MouseButton::Left,
        MouseButton::Right => kelp_core::MouseButton::Right,
        MouseButton::Middle => kelp_core::MouseButton::Middle,
        MouseButton::Back => kelp_core::MouseButton::Back,
        MouseButton::Forward => kelp_core::MouseButton::Forward,
        MouseButton::Other(_) => return None,
    })
}

/// winit 读到的窗口明暗。读不到时按深色处理（kelp-shell.md §8.4）。
fn to_appearance(theme: Option<winit::window::Theme>) -> Appearance {
    match theme {
        Some(winit::window::Theme::Light) => Appearance::Light,
        _ => Appearance::Dark,
    }
}

fn to_winit(appearance: Appearance) -> winit::window::Theme {
    match appearance {
        Appearance::Light => winit::window::Theme::Light,
        Appearance::Dark => winit::window::Theme::Dark,
    }
}

/// 读标题栏几何（[`App::push_titlebar`] 推给 [`Session::set_titlebar`]）。
#[cfg(target_os = "macos")]
fn titlebar_of(window: &Window) -> TitlebarMetrics {
    window
        .window_handle()
        .ok()
        .and_then(|handle| {
            let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
                return None;
            };
            // SAFETY: ns_view 来自活着的窗口，在主线程上调用。
            unsafe { kelp_platform::titlebar_metrics(handle.ns_view) }
        })
        .unwrap_or_default()
}

#[cfg(not(target_os = "macos"))]
fn titlebar_of(_window: &Window) -> TitlebarMetrics {
    TitlebarMetrics::default()
}

/// 别的窗口（设置窗口）在前面时，菜单命令怎么处理。按 [`commands::elsewhere`]，只有 New Tab
/// 不同：Swift 前端在没有终端窗口时用它开新窗口、有窗口时由 `CanOpenTab` 变灰；winit 前端只有
/// 一个窗口，也开不了新窗口，照常执行就会在后面的终端窗口里开 tab，所以不执行、变灰。
#[cfg(target_os = "macos")]
fn elsewhere(action: commands::Action) -> commands::Elsewhere {
    match action {
        commands::Action::NewTab => commands::Elsewhere::Ignore,
        action => commands::elsewhere(action),
    }
}

/// [`commands::menu_item_enabled`]，按 [`elsewhere`] 的规则。
#[cfg(target_os = "macos")]
fn menu_item_enabled(
    id: kelp_appcore::spec::CommandId,
    state: &dyn CommandState,
    key_window_elsewhere: bool,
) -> bool {
    match commands::action(id) {
        Some(action)
            if key_window_elsewhere && elsewhere(action) == commands::Elsewhere::Ignore =>
        {
            false
        }
        _ => commands::menu_item_enabled(id, state, key_window_elsewhere),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 输入法修补之后不经组字的提交（kelp-e2 实测的序列）：预编辑出现又清掉，文字只提交一次，
    /// 最后没有残留的预编辑。keyDown 里的版本少最后一个 `Preedit("")`（kelp-app.md §3.7，
    /// 按源码推的），同样只提交一次、以 Commit 结束。前面多一个 Enabled（之前是 Disabled）也
    /// 一样，并且结束取消状态。
    #[test]
    fn a_commit_without_composing_is_committed_once() {
        let sequence = |events: Vec<Ime>, suppressed: bool| {
            let mut suppressed = suppressed;
            let steps: Vec<_> = events
                .into_iter()
                .map(|e| ime_step(&mut suppressed, e))
                .collect();
            (steps, suppressed)
        };
        let fix = || {
            vec![
                Ime::Preedit("。".into(), Some((3, 3))),
                Ime::Preedit(String::new(), None),
                Ime::Commit("。".into()),
                Ime::Preedit(String::new(), None),
            ]
        };
        let expected = vec![
            ImeStep::Preedit(Some(Preedit {
                text: "。".into(),
                cursor: Some((3, 3)),
                clusters: Vec::new(),
            })),
            ImeStep::Preedit(None),
            ImeStep::Commit("。".into()),
            ImeStep::Preedit(None),
        ];
        assert_eq!(sequence(fix(), false), (expected.clone(), false));
        // keyDown 里：没有复位带来的最后一个 Preedit("")。
        let mut in_key_down = fix();
        in_key_down.pop();
        assert_eq!(
            sequence(in_key_down, false),
            (expected[..3].to_vec(), false)
        );
        let mut enabled = vec![Ime::Enabled];
        enabled.extend(fix());
        let mut with_enabled = vec![ImeStep::Ignore];
        with_enabled.extend(expected);
        assert_eq!(
            sequence(enabled.clone(), false),
            (with_enabled.clone(), false)
        );
        // 取消组字之后：Enabled 结束取消状态，后面照常。
        assert_eq!(sequence(enabled, true), (with_enabled, false));
        // 没有 Enabled 时，取消状态下这一串都丢掉，直到 Disabled。
        let mut cancelled = fix();
        cancelled.push(Ime::Disabled);
        cancelled.push(Ime::Commit("x".into()));
        let (steps, suppressed) = sequence(cancelled, true);
        assert_eq!(steps[..5], [const { ImeStep::Ignore }; 5]);
        assert_eq!(steps[5], ImeStep::Commit("x".into()));
        assert!(!suppressed);
    }

    /// 设置窗口在前面时 ⌘T 不在后面的终端窗口里开 tab，菜单项变灰；终端窗口在前面时照常。
    /// 别的命令和 Swift 前端一样。
    #[test]
    #[cfg(target_os = "macos")]
    fn new_tab_waits_for_the_terminal_window() {
        let id = |action| {
            commands::COMMANDS
                .iter()
                .position(|c| c.action == action)
                .unwrap() as kelp_appcore::spec::CommandId
        };
        let state = MenuState::default();
        let new_tab = id(commands::Action::NewTab);
        assert_eq!(
            elsewhere(commands::Action::NewTab),
            commands::Elsewhere::Ignore
        );
        assert!(!menu_item_enabled(new_tab, &state, true));
        assert!(menu_item_enabled(new_tab, &state, false));
        for command in commands::COMMANDS {
            if command.action != commands::Action::NewTab {
                let i = id(command.action);
                assert_eq!(
                    elsewhere(command.action),
                    commands::elsewhere(command.action)
                );
                assert_eq!(
                    menu_item_enabled(i, &state, true),
                    commands::menu_item_enabled(i, &state, true),
                    "{:?}",
                    command.action
                );
            }
        }
    }
}
