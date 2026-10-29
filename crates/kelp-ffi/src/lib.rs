//! Swift 外壳调 kelp-appcore 的 C ABI（`docs/design/macos-shell.md` §3）。头文件是手写的
//! `include/kelp.h`，结构体布局和常量由 [`abi`] 的测试和它核对。
//!
//! 每个 `extern "C"` 函数都经 [`entry`]：检查主线程（§3.2），release 构建里接住 panic 返回失败值
//! （§3.7）。debug 构建不接：panic 穿出 `extern "C"` 时进程 abort，问题当场暴露。

pub mod abi;
mod app;
mod drop;
mod host;
mod ime;
pub mod keys;
mod menu;
#[cfg(target_os = "macos")]
mod settings_page;
#[cfg(target_os = "macos")]
pub use settings_page::*;
pub mod strings;

use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;

use kelp_appcore::config::RestoreMode;
use kelp_appcore::mouse::ScrollDelta;
use kelp_appcore::session::{A11yAction, DropAt, DropKind, Session};
use kelp_appcore::tabs::TabId;
use kelp_appcore::window::{Rect, SurfaceTargetUnsafe, TitlebarMetrics, WindowId};
use kelp_core::Appearance;
use log::{debug, error, warn};

use crate::abi::{
    KelpA11yView, KelpHost, KelpKey, KelpRect, KelpString, KelpTitlebar, KelpWindowConfig,
};
pub use crate::app::{App, Window};
use crate::host::HostFns;
use kelp_appcore::view_text::ViewText;

/// 大块直接向系统要页，释放了马上还（见 kelp-alloc）。Swift 外壳链接的静态库里也是它。
#[global_allocator]
static ALLOC: kelp_alloc::BigAlloc = kelp_alloc::BigAlloc;

/// 每个 `extern "C"` 函数的外壳。
fn entry<R>(name: &'static str, fallback: R, f: impl FnOnce() -> R) -> R {
    if !is_main_thread() {
        if cfg!(debug_assertions) {
            panic!("{name} must be called on the main thread");
        }
        error!("{name} called off the main thread; ignored");
        return fallback;
    }
    // Swift 调进来时（包括在效果回调里调 kelp_dialog_result）Rust 不该拿着内核的锁：那说明
    // 有一处拿着锁调了 Swift。
    host::assert_no_kernel_lock(name);
    if cfg!(debug_assertions) {
        return f();
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| {
        error!("{name} panicked");
        fallback
    })
}

pub fn is_main_thread() -> bool {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: 没有参数，只读线程的属性。
        unsafe { libc::pthread_main_np() == 1 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// 违反调用约定、继续下去会留下悬空指针时：debug 构建 panic，release 构建记日志后 abort
/// （和"窗口没关就 kelp_app_free"一样）。
fn misuse(what: &str) -> ! {
    if cfg!(debug_assertions) {
        panic!("{what}");
    }
    error!("{what}; aborting");
    std::process::abort();
}

/// 句柄 → App。NULL 时记日志。
///
/// # Safety
///
/// `app` 是 `kelp_app_new` 返回的、还没释放的句柄，或者 NULL。
unsafe fn app_ref<'a>(app: *mut App, name: &str) -> Option<&'a App> {
    // SAFETY: 调用方保证。
    let app = unsafe { app.as_ref() };
    if app.is_none() {
        warn!("{name}: the app is NULL");
    }
    app
}

/// 句柄 → (App, 窗口编号)。不留着 `&Window`：Swift 可能在效果回调里释放这个窗口。
///
/// # Safety
///
/// `win` 是 `kelp_window_new` 返回的、还没释放的句柄，或者 NULL。
unsafe fn window_ref<'a>(win: *mut Window, name: &str) -> Option<(&'a App, WindowId)> {
    // SAFETY: 调用方保证。
    let Some(w) = (unsafe { win.as_ref() }) else {
        warn!("{name}: the window is NULL");
        return None;
    };
    // SAFETY: 窗口都在 App 释放之前释放（kelp_app_free 检查）。
    Some((unsafe { &*w.app }, w.id))
}

/// Swift 给的以 \0 结尾的 UTF-8。NULL 是 None；不是 UTF-8 时 warn（不带内容），也是 None。
///
/// # Safety
///
/// `text` 是 NULL 或者以 \0 结尾、调用期间有效的字符串。
unsafe fn c_text<'a>(text: *const c_char, name: &str) -> Option<&'a str> {
    if text.is_null() {
        return None;
    }
    // SAFETY: 调用方保证。
    match unsafe { CStr::from_ptr(text) }.to_str() {
        Ok(t) => Some(t),
        Err(_) => {
            warn!("{name}: the text is not UTF-8; ignored");
            None
        }
    }
}

fn finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

/// 日志：和 winit 前端一样默认 info，`RUST_LOG` 可以改。宿主已经装了 logger 时什么也不做。
fn init_logger() {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .try_init();
}

#[unsafe(no_mangle)]
pub extern "C" fn kelp_abi_version() -> u32 {
    abi::ABI_VERSION
}

/// # Safety
///
/// `host` 指着一个 `kelp_host_s`（调用期间有效）；`argv_json` 是 NULL 或者以 \0 结尾的字符串。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_new(
    host: *const KelpHost,
    app_ud: *mut c_void,
    argv_json: *const c_char,
) -> *mut App {
    entry("kelp_app_new", std::ptr::null_mut(), || {
        init_logger();
        if let Err(e) = kelp_alloc::start_reclaimer() {
            warn!("alloc: no background unmapping, big frees unmap in place: {e}");
        }
        // SAFETY: 调用方保证。
        let Some(host) = (unsafe { host.as_ref() }) else {
            error!("kelp_app_new: the host is NULL");
            return std::ptr::null_mut();
        };
        let fns = match HostFns::new(host, app_ud) {
            Ok(fns) => fns,
            Err(missing) => {
                error!("kelp_app_new: host.{missing} is NULL");
                return std::ptr::null_mut();
            }
        };
        let json = if argv_json.is_null() {
            None
        } else {
            // SAFETY: 调用方保证以 \0 结尾。
            match unsafe { CStr::from_ptr(argv_json) }.to_str() {
                Ok(s) => Some(s),
                Err(_) => {
                    warn!("argv_json is not UTF-8; ignored");
                    None
                }
            }
        };
        Box::into_raw(Box::new(App::new(fns, &app::Args::parse(json))))
    })
}

/// # Safety
///
/// `app` 是 `kelp_app_new` 返回的、还没释放的句柄，或者 NULL。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_free(app: *mut App) {
    entry("kelp_app_free", (), || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_app_free") }) else {
            return;
        };
        // 派发循环或同步回调还在用这个 App：释放了它，回调返回后就是悬空的（§3.3）。
        if a.is_dispatching() {
            misuse("kelp_app_free called during effect dispatch");
        }
        if a.session_in_use() {
            misuse("kelp_app_free called back from a synchronous host callback");
        }
        if a.window_count() > 0 {
            error!("kelp_app_free with windows still open; free them first");
            std::process::abort();
        }
        a.shutdown();
        // SAFETY: 句柄来自 Box::into_raw，这里是唯一一次释放。
        drop(unsafe { Box::from_raw(app) });
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_start(app: *mut App) {
    entry("kelp_app_start", (), || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_app_start") }) else {
            return;
        };
        if !a.note_started() {
            if cfg!(debug_assertions) {
                panic!("kelp_app_start called twice");
            }
            warn!("kelp_app_start called twice; ignored");
            return;
        }
        if !a.ready_to_start() {
            if cfg!(debug_assertions) {
                panic!("kelp_app_start before kelp_window_new and kelp_window_set_titlebar");
            }
            warn!("kelp_app_start before kelp_window_new and kelp_window_set_titlebar");
        }
        a.call((), |s| {
            #[cfg(feature = "frame-stats")]
            s.record_frame_stats("swift");
            s.start();
        });
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]；`delay_s` 是 NULL 或者可写的 double。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_tick(app: *mut App, delay_s: *mut f64) -> bool {
    entry("kelp_app_tick", false, || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_app_tick") }) else {
            return false;
        };
        let Some(delay) = a.tick() else {
            return false;
        };
        // SAFETY: 调用方保证。
        if let Some(out) = unsafe { delay_s.as_mut() } {
            *out = delay.as_secs_f64();
        }
        true
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_should_terminate(app: *mut App) -> u8 {
    // 出错时放行：拦着不让退比多问一次更糟（注销、关机会被卡住）。
    entry("kelp_app_should_terminate", abi::TERMINATE_NOW, || {
        // SAFETY: 调用方保证。
        unsafe { app_ref(app, "kelp_app_should_terminate") }
            .map_or(abi::TERMINATE_NOW, App::should_terminate)
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_set_system_appearance(app: *mut App, dark: bool) {
    entry("kelp_app_set_system_appearance", (), || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_app_set_system_appearance") }) else {
            return;
        };
        a.note_appearance();
        let appearance = if dark {
            Appearance::Dark
        } else {
            Appearance::Light
        };
        a.call((), |s| s.set_system_appearance(appearance));
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_set_active(app: *mut App, active: bool) {
    entry("kelp_app_set_active", (), || {
        // SAFETY: 调用方保证。
        if let Some(a) = unsafe { app_ref(app, "kelp_app_set_active") } {
            a.call((), |s| s.set_app_active(active));
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_set_double_click_interval(app: *mut App, seconds: f64) {
    entry("kelp_app_set_double_click_interval", (), || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_app_set_double_click_interval") }) else {
            return;
        };
        match std::time::Duration::try_from_secs_f64(seconds) {
            Ok(interval) => a.call((), |s| s.set_double_click_interval(interval)),
            Err(_) => warn!("kelp_app_set_double_click_interval: {seconds} is not a duration"),
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_set_reduce_motion(app: *mut App, reduce: bool) {
    entry("kelp_app_set_reduce_motion", (), || {
        // SAFETY: 调用方保证。
        if let Some(a) = unsafe { app_ref(app, "kelp_app_set_reduce_motion") } {
            a.call((), |s| s.set_reduce_motion(reduce));
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_set_reduce_transparency(app: *mut App, reduce: bool) {
    entry("kelp_app_set_reduce_transparency", (), || {
        // SAFETY: 调用方保证。
        if let Some(a) = unsafe { app_ref(app, "kelp_app_set_reduce_transparency") } {
            a.call((), |s| s.set_reduce_transparency(reduce));
        }
    })
}

/// # Safety
///
/// `app` 同 [`kelp_app_free`]；`cfg` 指着一个 `kelp_window_config_s`，里面的视图或 layer 活到
/// [`kelp_window_free`] 返回。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_new(
    app: *mut App,
    cfg: *const KelpWindowConfig,
    win_ud: *mut c_void,
) -> *mut Window {
    entry("kelp_window_new", std::ptr::null_mut(), || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_window_new") }) else {
            return std::ptr::null_mut();
        };
        // SAFETY: 调用方保证。
        let Some(cfg) = (unsafe { cfg.as_ref() }) else {
            error!("kelp_window_new: the config is NULL");
            return std::ptr::null_mut();
        };
        // SAFETY: 调用方保证。
        let win = unsafe { window_new(a, app, cfg, win_ud) };
        // 返回 NULL 时丢掉 seed（kelp.h）：Swift 不会再用这个 id 建窗口。panic 被接住时走不到这里，
        // 在同步回调里调用时 drop_seed 拿不到 Session，这两种 seed 都等 SEED_TTL 过期。
        if win.is_null() {
            a.drop_seed(cfg.seed);
        }
        win
    })
}

/// [`kelp_window_new`] 拿到 app 和 config 以后的部分。
///
/// # Safety
///
/// 同 [`kelp_window_new`]。
unsafe fn window_new(
    a: &App,
    app: *mut App,
    cfg: &KelpWindowConfig,
    win_ud: *mut c_void,
) -> *mut Window {
    if !finite(&[cfg.width, cfg.height, cfg.scale]) || cfg.scale <= 0.0 {
        error!("kelp_window_new: bad size or scale {cfg:?}");
        return std::ptr::null_mut();
    }
    let Some(target) = surface_target(cfg) else {
        return std::ptr::null_mut();
    };
    // SAFETY: 调用方保证视图或 layer 活到 kelp_window_free（那里 detach）。
    let size = (cfg.width, cfg.height);
    match unsafe { a.attach_window(target, size, cfg.scale, cfg.seed, win_ud) } {
        Some(id) => Box::into_raw(Box::new(Window {
            app,
            id,
            ud: win_ud,
        })),
        None => std::ptr::null_mut(),
    }
}

/// Swift 给的视图或 layer → wgpu 的绘制目标。NSView 要带上 display handle（§3.5）。
fn surface_target(cfg: &KelpWindowConfig) -> Option<SurfaceTargetUnsafe> {
    use raw_window_handle::{
        AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle,
    };

    let Some(surface) = NonNull::new(cfg.surface) else {
        error!("kelp_window_new: the surface is NULL");
        return None;
    };
    match cfg.surface_kind {
        abi::SURFACE_NSVIEW => Some(SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::AppKit(AppKitDisplayHandle::new())),
            raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(surface)),
        }),
        #[cfg(target_os = "macos")]
        abi::SURFACE_CA_METAL_LAYER => {
            Some(SurfaceTargetUnsafe::CoreAnimationLayer(surface.as_ptr()))
        }
        kind => {
            error!("kelp_window_new: unknown surface kind {kind}");
            None
        }
    }
}

/// # Safety
///
/// `win` 是 `kelp_window_new` 返回的、还没释放的句柄，或者 NULL。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_free(win: *mut Window) {
    entry("kelp_window_free", (), || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_free") }) else {
            return;
        };
        // 借不到 Session 就放不掉渲染器，它还指着 Swift 接下来要释放的 view。
        if a.session_in_use() {
            misuse("kelp_window_free called back from a synchronous host callback");
        }
        a.detach_window(id);
        // SAFETY: 句柄来自 Box::into_raw，这里是唯一一次释放。
        drop(unsafe { Box::from_raw(win) });
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_userdata(win: *mut Window) -> *mut c_void {
    entry("kelp_window_userdata", std::ptr::null_mut(), || {
        // SAFETY: 调用方保证。
        unsafe { win.as_ref() }.map_or(std::ptr::null_mut(), |w| w.ud)
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_frame(win: *mut Window, _target_ts: f64) -> bool {
    entry("kelp_window_frame", false, || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_frame") }) else {
            return false;
        };
        // 标志要在闭包里、settle 之前取走：settle 的 flush 最后会把还留着的标志合成 REQUEST_FRAME
        // （§3.5）。之后派发效果时嵌套的调用又要帧的话，照样会发，Swift 当成"确保在跑"。
        a.call_window(id, false, |s, _| {
            #[cfg(feature = "frame-stats")]
            s.frame_stats_vsync(_target_ts);
            s.frame(id);
            s.take_frame_wanted(id)
        })
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_resize(win: *mut Window, w_pt: f64, h_pt: f64, scale: f64) {
    entry("kelp_window_resize", (), || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_resize") }) else {
            return;
        };
        if !finite(&[w_pt, h_pt, scale]) || scale <= 0.0 {
            warn!("kelp_window_resize: bad size or scale ({w_pt}, {h_pt}, {scale})");
            return;
        }
        a.call_window(id, (), |s, w| {
            w.scale = scale;
            s.resize_view(id, (w_pt, h_pt), scale);
        });
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_live_resize(win: *mut Window, active: bool) {
    entry("kelp_window_live_resize", (), || {
        // SAFETY: 调用方保证。
        if let Some((a, id)) = unsafe { window_ref(win, "kelp_window_live_resize") } {
            a.call_window(id, (), |s, _| s.set_live_resize(id, active));
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`titlebar` 指着一个 `kelp_titlebar_s`（调用期间有效）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_set_titlebar(win: *mut Window, titlebar: *const KelpTitlebar) {
    entry("kelp_window_set_titlebar", (), || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_set_titlebar") }) else {
            return;
        };
        // SAFETY: 调用方保证。
        let Some(t) = (unsafe { titlebar.as_ref() }) else {
            warn!("kelp_window_set_titlebar: the titlebar is NULL");
            return;
        };
        let metrics = TitlebarMetrics {
            height: t.height,
            buttons: t.has_buttons.then_some(Rect {
                x: t.buttons.x,
                y: t.buttons.y,
                w: t.buttons.w,
                h: t.buttons.h,
            }),
            fullscreen: t.fullscreen,
        };
        a.note_titlebar();
        a.call_window(id, (), |s, _| s.set_titlebar(id, metrics));
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_close_requested(win: *mut Window) {
    entry("kelp_window_close_requested", (), || {
        // SAFETY: 调用方保证。
        if let Some((a, id)) = unsafe { window_ref(win, "kelp_window_close_requested") } {
            a.call_window(id, (), |s, _| s.close_requested(id));
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。可以在任何回调里调，窗口释放以后也可以。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_dialog_result(app: *mut App, id: u64, answer: u8) {
    entry("kelp_dialog_result", (), || {
        // SAFETY: 调用方保证。
        if let Some(a) = unsafe { app_ref(app, "kelp_dialog_result") } {
            a.dialog_result(id, answer);
        }
    })
}

/// # Safety
///
/// 同 [`kelp_dialog_result`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_sheet_ended(app: *mut App, id: u64) {
    entry("kelp_sheet_ended", (), || {
        // SAFETY: 调用方保证。
        if let Some(a) = unsafe { app_ref(app, "kelp_sheet_ended") } {
            a.sheet_ended(id);
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_set_focus(win: *mut Window, focused: bool) {
    entry("kelp_window_set_focus", (), || {
        // SAFETY: 调用方保证。
        if let Some((a, id)) = unsafe { window_ref(win, "kelp_window_set_focus") } {
            if focused {
                a.reopen_ime(id);
            }
            a.call_window(id, (), |s, _| s.focus_changed(id, focused));
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_set_occluded(win: *mut Window, occluded: bool) {
    entry("kelp_window_set_occluded", (), || {
        // SAFETY: 调用方保证。
        if let Some((a, id)) = unsafe { window_ref(win, "kelp_window_set_occluded") } {
            a.call_window(id, (), |s, _| s.occlusion_changed(id, occluded));
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`key` 指着一个 `kelp_key_s`，`text` 是 NULL 或者以 \0 结尾的字符串
/// （调用期间有效）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_key(win: *mut Window, key: *const KelpKey) -> bool {
    entry("kelp_window_key", false, || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_key") }) else {
            return false;
        };
        // SAFETY: 调用方保证。
        let Some(key) = (unsafe { key.as_ref() }) else {
            warn!("kelp_window_key: the key is NULL");
            return false;
        };
        // SAFETY: 调用方保证。
        let text = unsafe { c_text(key.text, "kelp_window_key") };
        let parts = keys::Parts {
            action: key.action,
            mods: key.mods,
            consumed_mods: key.consumed_mods,
            keycode: key.keycode,
            text,
            unshifted_codepoint: key.unshifted_codepoint,
        };
        let Some(input) = keys::key_input(&parts) else {
            warn!("kelp_window_key: unknown action {}", key.action);
            return false;
        };
        let to_core = keys::reaches_session(key.action, key.composing);
        a.call_window(id, false, |s, _| {
            s.set_modifiers(input.mods);
            if to_core {
                s.key(id, input);
            }
            true
        })
    })
}

/// # Safety
/// 同 kelp_window_key；仅由焦点终端视图的 performKeyEquivalent 调用。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_perform_key_equivalent(
    win: *mut Window,
    key: *const KelpKey,
) -> bool {
    entry("kelp_window_perform_key_equivalent", false, || {
        // SAFETY: 调用方保证句柄和按键字符串在本次调用内有效。
        let Some((app, id)) = (unsafe { window_ref(win, "kelp_window_perform_key_equivalent") })
        else {
            return false;
        };
        // SAFETY: 同上。
        let Some(key) = (unsafe { key.as_ref() }) else {
            return false;
        };
        // SAFETY: 同上。
        let text = unsafe { c_text(key.text, "kelp_window_perform_key_equivalent") };
        let parts = keys::Parts {
            action: key.action,
            mods: key.mods,
            consumed_mods: key.consumed_mods,
            keycode: key.keycode,
            text,
            unshifted_codepoint: key.unshifted_codepoint,
        };
        let Some(input) = keys::key_input(&parts) else {
            return false;
        };
        app.call_window(id, false, |session, _| {
            session.perform_key_equivalent(id, input, key.composing)
        })
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`text` 是 NULL 或者以 \0 结尾的字符串（调用期间有效）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_ime_preedit(
    win: *mut Window,
    text: *const c_char,
    sel_location: u64,
    sel_length: u64,
) {
    entry("kelp_window_ime_preedit", (), || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_ime_preedit") }) else {
            return;
        };
        if !a.ime_open(id) {
            return;
        }
        // SAFETY: 调用方保证。
        let text = unsafe { c_text(text, "kelp_window_ime_preedit") };
        let preedit = ime::preedit(text, sel_location, sel_length);
        a.call_window(id, (), |s, _| s.preedit(id, preedit));
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_key_began(win: *mut Window) {
    entry("kelp_window_key_began", (), || {
        // SAFETY: 调用方保证。
        if let Some((a, id)) = unsafe { window_ref(win, "kelp_window_key_began") } {
            a.reopen_ime(id);
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_ime_preedit`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_ime_commit(win: *mut Window, text: *const c_char) {
    entry("kelp_window_ime_commit", (), || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_ime_commit") }) else {
            return;
        };
        if !a.ime_open(id) {
            return;
        }
        // SAFETY: 调用方保证。
        let Some(text) = (unsafe { c_text(text, "kelp_window_ime_commit") }) else {
            return;
        };
        if !text.is_empty() {
            a.call_window(id, (), |s, _| s.commit_text(id, text));
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_mouse_button(
    win: *mut Window,
    state: u8,
    button: u8,
    mods: u32,
    x: f64,
    y: f64,
    click_count: u8,
) {
    entry("kelp_window_mouse_button", (), || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_mouse_button") }) else {
            return;
        };
        if !finite(&[x, y]) {
            return;
        }
        let pressed = state == abi::MOUSE_PRESS;
        // NSEvent.buttonNumber；winit 在 macOS 上也是这样对应的。
        let button = match button {
            0 => Some(kelp_core::MouseButton::Left),
            1 => Some(kelp_core::MouseButton::Right),
            2 => Some(kelp_core::MouseButton::Middle),
            3 => Some(kelp_core::MouseButton::Back),
            4 => Some(kelp_core::MouseButton::Forward),
            _ => None,
        };
        let clicks = (pressed && click_count > 0).then_some(click_count);
        if pressed {
            a.reopen_ime(id);
        }
        a.call_window(id, (), |s, w| {
            s.set_modifiers(keys::modifiers(mods));
            // 按下的位置要是最新的（winit 先发 CursorMoved 再发 MouseInput）。
            w.move_pointer(s, (x, y), false);
            s.mouse_button(id, button, pressed, clicks);
        });
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_mouse_move(win: *mut Window, x: f64, y: f64, mods: u32) {
    entry("kelp_window_mouse_move", (), || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_mouse_move") }) else {
            return;
        };
        if !finite(&[x, y]) {
            return;
        }
        a.call_window(id, (), |s, w| {
            s.set_modifiers(keys::modifiers(mods));
            w.move_pointer(s, (x, y), true);
        });
    })
}

/// tab 和 pane 的拖放调用（`kelp_tab_*`、`kelp_window_drop_exit` 等）共用：
/// 找到窗口，交给 Session。
///
/// # Safety
///
/// 同 [`kelp_window_free`]。
unsafe fn with_tabs(win: *mut Window, name: &'static str, f: impl FnOnce(&mut Session, WindowId)) {
    entry(name, (), || {
        // SAFETY: 调用方保证。
        if let Some((a, id)) = unsafe { window_ref(win, name) } {
            a.call_window(id, (), |s, _| f(s, id));
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_tab_select(win: *mut Window, id: u64) {
    // SAFETY: 调用方保证。
    unsafe {
        with_tabs(win, "kelp_tab_select", |s, w| {
            s.tab_select(w, TabId::from_raw(id))
        })
    }
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_tab_move_to_new_window(win: *mut Window, tab: u64) {
    // SAFETY: 调用方保证。
    unsafe {
        with_tabs(win, "kelp_tab_move_to_new_window", |s, w| {
            s.tab_move_to_new_window(w, TabId::from_raw(tab))
        })
    }
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_drop_hover(win: *mut Window, x: f64, y: f64, kind: u8) -> u32 {
    entry("kelp_window_drop_hover", 0, || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_drop_hover") }) else {
            return 0;
        };
        let kind = drop_kind("kelp_window_drop_hover", kind);
        a.call_window(id, 0, |s, w| match kind {
            Some(kind) if finite(&[x, y]) => {
                drop_flags(s.drop_hover(id, (x * w.scale, y * w.scale), kind))
            }
            // 不收也要清掉提示。
            _ => {
                s.drop_exit(id);
                0
            }
        })
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_drop_perform(
    win: *mut Window,
    x: f64,
    y: f64,
    kind: u8,
) -> bool {
    entry("kelp_window_drop_perform", false, || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_drop_perform") }) else {
            return false;
        };
        let kind = drop_kind("kelp_window_drop_perform", kind);
        a.call_window(id, false, |s, w| match kind {
            Some(kind) if finite(&[x, y]) => s.drop_perform(id, (x * w.scale, y * w.scale), kind),
            _ => {
                s.drop_exit(id);
                false
            }
        })
    })
}

fn drop_kind(name: &str, kind: u8) -> Option<DropKind> {
    match kind {
        abi::DROP_TAB => Some(DropKind::Tab),
        abi::DROP_PANE => Some(DropKind::Pane),
        other => {
            debug!("{name}: unknown kind {other}");
            None
        }
    }
}

/// Session 的落点换成 kelp.h 的 KELP_DROP_* 标志位：tab 条上的空位（分组的侧栏上是组里的落点）
/// 由 Rust 画被拖的 tab，前端藏起拖动图像。
fn drop_flags(drop: Option<DropAt>) -> u32 {
    match drop {
        Some(DropAt::Slot(_) | DropAt::Group(_)) => abi::DROP_ACCEPT | abi::DROP_HIDE_IMAGE,
        Some(DropAt::Pane(..)) => abi::DROP_ACCEPT,
        None => 0,
    }
}

#[cfg(test)]
mod drop_flag_tests {
    use super::*;
    use kelp_appcore::group_drag::Drop;

    /// 分组的侧栏上的落点和 tab 条上的空位一样：收，藏起拖动图像（Rust 画跟着指针的 tab）。
    #[test]
    fn a_grouped_drop_hides_the_image_like_a_slot() {
        let strip = abi::DROP_ACCEPT | abi::DROP_HIDE_IMAGE;
        assert_eq!(drop_flags(Some(DropAt::Slot(0))), strip);
        let row = Drop::Row { group: 0, at: 1 };
        assert_eq!(drop_flags(Some(DropAt::Group(row))), strip);
        assert_eq!(drop_flags(Some(DropAt::Group(Drop::Header(1)))), strip);
        assert_eq!(drop_flags(None), 0);
    }
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_drop_exit(win: *mut Window) {
    // SAFETY: 调用方保证。
    unsafe { with_tabs(win, "kelp_window_drop_exit", |s, w| s.drop_exit(w)) }
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_drag_end(win: *mut Window) {
    // SAFETY: 调用方保证。
    unsafe { with_tabs(win, "kelp_window_drag_end", |s, w| s.drag_end(w)) }
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`paths` 是 NULL 或者 `count` 个 NULL 或以 \0 结尾的字符串（调用期间
/// 有效）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_drop_files(
    win: *mut Window,
    x: f64,
    y: f64,
    paths: *const *const c_char,
    count: usize,
) -> bool {
    entry("kelp_window_drop_files", false, || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_drop_files") }) else {
            return false;
        };
        if !finite(&[x, y]) {
            return false;
        }
        // SAFETY: 调用方保证。
        let Some(paths) = (unsafe { drop::paths(paths, count) }) else {
            return false;
        };
        a.call_window(id, false, |s, w| {
            s.files_dropped_at(id, (x * w.scale, y * w.scale), paths)
        })
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`text` 是 NULL 或者以 \0 结尾的字符串（调用期间有效）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_drop_text(
    win: *mut Window,
    x: f64,
    y: f64,
    text: *const c_char,
) -> bool {
    entry("kelp_window_drop_text", false, || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_drop_text") }) else {
            return false;
        };
        if !finite(&[x, y]) {
            return false;
        }
        // 不是 UTF-8 时 c_text 记 warn（不带原文）给 None。
        // SAFETY: 调用方保证。
        let Some(text) = (unsafe { c_text(text, "kelp_window_drop_text") }) else {
            return false;
        };
        a.call_window(id, false, |s, w| {
            s.text_dropped_at(id, (x * w.scale, y * w.scale), text.to_owned())
        })
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_mouse_exit(win: *mut Window) {
    entry("kelp_window_mouse_exit", (), || {
        // SAFETY: 调用方保证。
        if let Some((a, id)) = unsafe { window_ref(win, "kelp_window_mouse_exit") } {
            a.call_window(id, (), |s, w| {
                w.pointer = None;
                s.pointer_left(id);
            });
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)] // 照头文件，一个 NSEvent 的字段
pub unsafe extern "C" fn kelp_window_scroll(
    win: *mut Window,
    x: f64,
    y: f64,
    dx: f64,
    dy: f64,
    flags: u8,
    _phase: u8,
    _momentum_phase: u8,
    mods: u32,
) {
    entry("kelp_window_scroll", (), || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_scroll") }) else {
            return;
        };
        if !finite(&[x, y, dx, dy]) {
            return;
        }
        a.call_window(id, (), |s, w| {
            s.set_modifiers(keys::modifiers(mods));
            // winit 的 scrollWheel 也先更新指针位置（滚的是指针下面的 pane）。
            w.move_pointer(s, (x, y), true);
            // 和 winit 一样：精确滚动是点，换成像素；否则是格数。
            let delta = if flags & abi::SCROLL_PRECISE != 0 {
                ScrollDelta::Pixels {
                    x: dx * w.scale,
                    y: dy * w.scale,
                }
            } else {
                ScrollDelta::Lines {
                    x: dx as f32,
                    y: dy as f32,
                }
            };
            s.scroll_wheel(id, delta);
        });
    })
}

/// 释放 Rust 分配的字符串。任意线程，所以不经 [`entry`]。
///
/// # Safety
///
/// `s` 是 kelp_* 返回的、还没释放的字符串，或者 `{NULL, 0}`。debug 构建会检查。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_string_free(s: KelpString) {
    // SAFETY: 调用方保证；debug 构建里不是 Rust 交出去的返回 false，不碰内存。
    if !unsafe { strings::take_back(s) } {
        misuse("kelp_string_free got a string that Rust did not allocate or already freed");
    }
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_menu_spec(app: *mut App) -> KelpString {
    entry("kelp_app_menu_spec", KelpString::NULL, || {
        // SAFETY: 调用方保证。
        let Some(app) = (unsafe { app_ref(app, "kelp_app_menu_spec") }) else {
            return KelpString::NULL;
        };
        app.with_session(KelpString::NULL, |s| {
            strings::give(menu::bar_json(&s.menu_bar()).into_bytes())
        })
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_config_open(app: *mut App) -> KelpString {
    entry("kelp_config_open", KelpString::NULL, || {
        // SAFETY: 调用方保证。
        match unsafe { app_ref(app, "kelp_config_open") } {
            Some(a) => strings::give(a.config_open().into_bytes()),
            None => KelpString::NULL,
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]；`json` 是 NULL，或者以 \0 结尾、调用期间有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_config_event(app: *mut App, json: *const c_char) -> KelpString {
    entry("kelp_config_event", KelpString::NULL, || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_config_event") }) else {
            return KelpString::NULL;
        };
        // SAFETY: 调用方保证。
        let Some(json) = (unsafe { c_text(json, "kelp_config_event") }) else {
            debug!("kelp_config_event: NULL or non-UTF-8 event; ignored");
            return KelpString::NULL;
        };
        a.config_event(json)
            .map_or(KelpString::NULL, |view| strings::give(view.into_bytes()))
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_config_close(app: *mut App) {
    entry("kelp_config_close", (), || {
        // SAFETY: 调用方保证。
        if let Some(a) = unsafe { app_ref(app, "kelp_config_close") } {
            a.config_close();
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_remote_open(app: *mut App) -> KelpString {
    entry("kelp_remote_open", KelpString::NULL, || {
        // SAFETY: 调用方保证。
        match unsafe { app_ref(app, "kelp_remote_open") } {
            Some(a) => a
                .remote_open()
                .map_or(KelpString::NULL, |view| strings::give(view.into_bytes())),
            None => KelpString::NULL,
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]；`json` 是 NULL，或者以 \0 结尾、调用期间有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_remote_event(app: *mut App, json: *const c_char) -> KelpString {
    entry("kelp_remote_event", KelpString::NULL, || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_remote_event") }) else {
            return KelpString::NULL;
        };
        // SAFETY: 调用方保证。
        let Some(json) = (unsafe { c_text(json, "kelp_remote_event") }) else {
            debug!("kelp_remote_event: NULL or non-UTF-8 event; ignored");
            return KelpString::NULL;
        };
        a.remote_event(json)
            .map_or(KelpString::NULL, |view| strings::give(view.into_bytes()))
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_remote_close(app: *mut App) {
    entry("kelp_remote_close", (), || {
        // SAFETY: 调用方保证。
        if let Some(a) = unsafe { app_ref(app, "kelp_remote_close") } {
            a.remote_close();
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]；`json` 是 NULL，或者以 \0 结尾、调用期间有效。只发消息，可以在任何回调里调。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_set_network(app: *mut App, json: *const c_char) {
    entry("kelp_app_set_network", (), || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_app_set_network") }) else {
            return;
        };
        // SAFETY: 调用方保证。
        let json = unsafe { c_text(json, "kelp_app_set_network") };
        a.set_network(json);
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。可以在任何回调里调。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_command(
    app: *mut App,
    id: u32,
    repeat: bool,
    _key_window_elsewhere: bool,
) -> u8 {
    entry("kelp_app_command", abi::COMMAND_DONE, || {
        // SAFETY: 调用方保证。
        match unsafe { app_ref(app, "kelp_app_command") } {
            Some(a) => a.command(None, id, repeat),
            None => abi::COMMAND_DONE,
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]；`title` 指着一个可写的 `kelp_string_s`，`checked` 指着一个可写的
/// `bool`，都可以是 NULL。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_validate_command(
    app: *mut App,
    id: u32,
    _key_window_elsewhere: bool,
    title: *mut KelpString,
    checked: *mut bool,
) -> bool {
    entry("kelp_app_validate_command", false, || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_app_validate_command") }) else {
            return false;
        };
        // SAFETY: 调用方保证。
        unsafe { validated(a.validate_command(None, id), title, checked) }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。可以在任何回调里调。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_command(win: *mut Window, id: u32, repeat: bool) -> u8 {
    entry("kelp_window_command", abi::COMMAND_DONE, || {
        // SAFETY: 调用方保证。
        match unsafe { window_ref(win, "kelp_window_command") } {
            Some((a, win)) => a.command(Some(win), id, repeat),
            None => abi::COMMAND_DONE,
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`title`、`checked` 同 [`kelp_app_validate_command`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_validate_command(
    win: *mut Window,
    id: u32,
    title: *mut KelpString,
    checked: *mut bool,
) -> bool {
    entry("kelp_window_validate_command", false, || {
        // SAFETY: 调用方保证。
        let Some((a, win)) = (unsafe { window_ref(win, "kelp_window_validate_command") }) else {
            return false;
        };
        // SAFETY: 调用方保证。
        unsafe { validated(a.validate_command(Some(win), id), title, checked) }
    })
}

/// 菜单校验的结果交给 Swift：随状态变的标题写进 `*title`（`{NULL, 0}` 是用 JSON 里的），
/// 要不要打勾写进 `*checked`。
///
/// # Safety
///
/// `title` 指着一个可写的 `kelp_string_s`，`checked` 指着一个可写的 `bool`，都可以是 NULL。
unsafe fn validated(
    (enabled, changed, is_checked): (bool, Option<&'static str>, bool),
    title: *mut KelpString,
    checked: *mut bool,
) -> bool {
    // SAFETY: 调用方保证；标题是静态的，比约定的"下一次调用 kelp_* 之前"活得久。
    if let Some(title) = unsafe { title.as_mut() } {
        *title = changed.map_or(KelpString::NULL, |t| KelpString::borrow(t.as_bytes()));
    }
    // SAFETY: 调用方保证。
    if let Some(checked) = unsafe { checked.as_mut() } {
        *checked = is_checked;
    }
    enabled
}

/// # Safety
///
/// 同 [`kelp_app_free`]。可以在任何回调里调。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_context_command(app: *mut App, id: u32) {
    entry("kelp_app_context_command", (), || {
        // SAFETY: 调用方保证。
        if let Some(a) = unsafe { app_ref(app, "kelp_app_context_command") } {
            a.context_command(id);
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]；`reason` 是 NULL 或者以 \0 结尾的字符串（调用期间有效）。可以在任何
/// 回调里调。reason 显示给用户，可能带路径：不写进日志。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_settings_failed(app: *mut App, reason: *const c_char) {
    entry("kelp_app_settings_failed", (), || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_app_settings_failed") }) else {
            return;
        };
        let reason = if reason.is_null() {
            "The text editor couldn't open it.".to_owned()
        } else {
            // SAFETY: 调用方保证。
            unsafe { CStr::from_ptr(reason) }
                .to_string_lossy()
                .into_owned()
        };
        a.settings_failed(reason);
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]；`text` 是 NULL 或者以 \0 结尾的字符串（调用期间有效）。可以在任何
/// 回调里调。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_inline_edit_ended(app: *mut App, id: u64, text: *const c_char) {
    entry("kelp_inline_edit_ended", (), || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_inline_edit_ended") }) else {
            return;
        };
        // 不是 UTF-8 时 c_text 给 None，按取消。
        // SAFETY: 调用方保证。
        let text = unsafe { c_text(text, "kelp_inline_edit_ended") };
        a.inline_edit_ended(id, text.map(str::to_owned));
    })
}

/// 窗口的文字来源。
///
/// # Safety
///
/// 同 [`kelp_window_free`]。
unsafe fn view_text(win: *mut Window, name: &str) -> Option<std::rc::Rc<ViewText>> {
    // SAFETY: 调用方保证。
    let (a, id) = unsafe { window_ref(win, name) }?;
    a.view_text(id)
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_has_selection(win: *mut Window) -> bool {
    entry("kelp_window_has_selection", false, || {
        // SAFETY: 调用方保证。
        unsafe { view_text(win, "kelp_window_has_selection") }.is_some_and(|v| v.has_selection())
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_selection_text(win: *mut Window) -> KelpString {
    entry("kelp_window_selection_text", KelpString::NULL, || {
        // SAFETY: 调用方保证。
        unsafe { view_text(win, "kelp_window_selection_text") }
            .and_then(|v| v.selection())
            .map_or(KelpString::NULL, |t| strings::give(t.into_bytes()))
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_visible_text(win: *mut Window) -> KelpString {
    entry("kelp_window_visible_text", KelpString::NULL, || {
        // SAFETY: 调用方保证。
        unsafe { view_text(win, "kelp_window_visible_text") }.map_or(KelpString::NULL, |v| {
            strings::give(v.visible().into_bytes())
        })
    })
}

// 查找栏（S1），约定见 kelp.h 的 KELP_EFFECT_FIND_*。

/// # Safety
///
/// 同 [`kelp_window_ime_commit`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_find_query(
    win: *mut Window,
    text: *const c_char,
    case_sensitive: bool,
) {
    entry("kelp_window_find_query", (), || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_find_query") }) else {
            return;
        };
        // SAFETY: 调用方保证。
        let Some(text) = (unsafe { c_text(text, "kelp_window_find_query") }) else {
            return;
        };
        a.call_window(id, (), |s, _| s.find_query(id, text, case_sensitive));
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_find_step(win: *mut Window, backward: bool) {
    entry("kelp_window_find_step", (), || {
        // SAFETY: 调用方保证。
        if let Some((a, id)) = unsafe { window_ref(win, "kelp_window_find_step") } {
            a.call_window(id, (), |s, _| s.find_step(id, backward));
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_find_close(win: *mut Window) {
    entry("kelp_window_find_close", (), || {
        // SAFETY: 调用方保证。
        if let Some((a, id)) = unsafe { window_ref(win, "kelp_window_find_close") } {
            a.call_window(id, (), |s, _| s.find_close(id));
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`rect` 指着一个 `kelp_rect_s`，或者是 NULL。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_find_bar_rect(win: *mut Window, rect: *const KelpRect) {
    entry("kelp_window_find_bar_rect", (), || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_find_bar_rect") }) else {
            return;
        };
        // SAFETY: 调用方保证 rect 是 NULL 或者有效。
        let rect = unsafe { rect.as_ref() }.copied().and_then(|r| {
            let finite = [r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite());
            if !finite {
                warn!("kelp_window_find_bar_rect: the rect is not finite; treated as NULL");
            }
            finite
                .then(|| kelp_render::ui::Rect::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32))
        });
        a.call_window(id, (), |s, _| s.find_bar_rect(id, rect));
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`out` 指着一个可写的 `kelp_a11y_view_s`，或者是 NULL（返回 false）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_a11y_view(
    win: *mut Window,
    pane: u64,
    out: *mut KelpA11yView,
) -> bool {
    entry("kelp_window_a11y_view", false, || {
        if pane != abi::PANE_ACTIVE || out.is_null() {
            return false;
        }
        // SAFETY: 调用方保证。
        let Some(view) =
            unsafe { view_text(win, "kelp_window_a11y_view") }.and_then(|v| v.a11y_view())
        else {
            return false;
        };
        let none = u64::MAX;
        let selection = view.selection.clone();
        let out_view = KelpA11yView {
            text: strings::give(view.text.into_bytes()),
            stamp: view.stamp,
            cursor: view.cursor.map_or(none, |c| c as u64),
            sel_location: selection.as_ref().map_or(none, |r| r.start as u64),
            sel_length: selection.map_or(0, |r| (r.end - r.start) as u64),
        };
        // SAFETY: 调用方保证 out 可写；上面查过不是 NULL。
        unsafe { out.write(out_view) };
        true
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`out` 指着一个可写的 `kelp_rect_s`，或者是 NULL（返回 false）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_a11y_range_rect(
    win: *mut Window,
    pane: u64,
    stamp: u64,
    loc: u64,
    len: u64,
    out: *mut KelpRect,
) -> bool {
    entry("kelp_window_a11y_range_rect", false, || {
        if pane != abi::PANE_ACTIVE || out.is_null() {
            return false;
        }
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_a11y_range_rect") }) else {
            return false;
        };
        let (Ok(loc), Ok(len)) = (usize::try_from(loc), usize::try_from(len)) else {
            return false;
        };
        let Some((x, y, w, h)) = a.a11y_range_rect(id, stamp, loc, len) else {
            return false;
        };
        // SAFETY: 调用方保证 out 可写；上面查过不是 NULL。
        unsafe { out.write(KelpRect { x, y, w, h }) };
        true
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`index` 指着一个可写的 `uint64_t`，或者是 NULL（返回 false）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_a11y_index_at(
    win: *mut Window,
    pane: u64,
    stamp: u64,
    x: f64,
    y: f64,
    index: *mut u64,
) -> bool {
    entry("kelp_window_a11y_index_at", false, || {
        if pane != abi::PANE_ACTIVE || index.is_null() || !finite(&[x, y]) {
            return false;
        }
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_a11y_index_at") }) else {
            return false;
        };
        let Some(i) = a.a11y_index_at(id, stamp, (x, y)) else {
            return false;
        };
        // SAFETY: 调用方保证 index 可写；上面查过不是 NULL。
        unsafe { index.write(i as u64) };
        true
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`out` 指着一个可写的 `kelp_string_s`，或者是 NULL（返回 false）。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_a11y_chrome(win: *mut Window, out: *mut KelpString) -> bool {
    entry("kelp_window_a11y_chrome", false, || {
        if out.is_null() {
            return false;
        }
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_a11y_chrome") }) else {
            return false;
        };
        let Some(json) = a.a11y_chrome(id) else {
            return false;
        };
        // SAFETY: 调用方保证 out 可写；上面查过不是 NULL。
        unsafe { out.write(strings::give(json.into_bytes())) };
        true
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_a11y_perform(
    win: *mut Window,
    kind: u8,
    id: u64,
    action: u8,
) -> bool {
    entry("kelp_window_a11y_perform", false, || {
        let Some(action) = A11yAction::from_raw(action) else {
            debug!("kelp_window_a11y_perform: action {action}");
            return false;
        };
        // SAFETY: 调用方保证。
        let Some((a, win)) = (unsafe { window_ref(win, "kelp_window_a11y_perform") }) else {
            return false;
        };
        a.call_window(win, false, |s, _| s.a11y_perform(win, kind, id, action))
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_restore_mode(app: *mut App) -> u8 {
    entry("kelp_app_restore_mode", abi::RESTORE_SYSTEM, || {
        // SAFETY: 调用方保证。
        let Some(a) = (unsafe { app_ref(app, "kelp_app_restore_mode") }) else {
            return abi::RESTORE_SYSTEM;
        };
        match a.call(RestoreMode::System, |s| s.restore_mode()) {
            RestoreMode::System => abi::RESTORE_SYSTEM,
            RestoreMode::Never => abi::RESTORE_NEVER,
            RestoreMode::Always => abi::RESTORE_ALWAYS,
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_restorable_state(win: *mut Window) -> KelpString {
    entry("kelp_window_restorable_state", KelpString::NULL, || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_restorable_state") }) else {
            return KelpString::NULL;
        };
        a.call_window(id, None, |s, _| s.restorable_state(id))
            .map_or(KelpString::NULL, |state| strings::give(state.into_bytes()))
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]；`bytes` 是 NULL（当作空），或者指着调用期间有效的 `len` 个字节。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_restore(
    win: *mut Window,
    bytes: *const u8,
    len: usize,
) -> bool {
    entry("kelp_window_restore", false, || {
        // SAFETY: 调用方保证。
        let Some((a, id)) = (unsafe { window_ref(win, "kelp_window_restore") }) else {
            return false;
        };
        let bytes: &[u8] = if bytes.is_null() || len == 0 {
            &[]
        } else {
            // SAFETY: 调用方保证 bytes 指着调用期间有效的 len 个字节。
            unsafe { std::slice::from_raw_parts(bytes, len) }
        };
        a.call_window(id, false, |s, _| s.restore_window(id, bytes))
    })
}

// ---- 升级交接（ABI 28）。交接还没做：除 kelp_app_set_installed_version 外都是存根，行为写在
// kelp.h 里，调了的记 warn（kelp_app_handoff_exit 记 error）。

/// 交接还没做时的存根：记一条 warn，名字以外什么都不记（参数里可能有 pid、窗口描述）。
fn handoff_stub(name: &str) {
    warn!("{name}: the upgrade handoff is not implemented yet; ignored");
}

/// # Safety
///
/// 同 [`kelp_dialog_result`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_handoff_launched(app: *mut App, _pid: i32) {
    entry("kelp_app_handoff_launched", (), || {
        // SAFETY: 调用方保证。
        if unsafe { app_ref(app, "kelp_app_handoff_launched") }.is_some() {
            handoff_stub("kelp_app_handoff_launched");
        }
    })
}

/// # Safety
///
/// 同 [`kelp_dialog_result`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_handoff_launch_failed(app: *mut App, _reason: u8) {
    entry("kelp_app_handoff_launch_failed", (), || {
        // SAFETY: 调用方保证。
        if unsafe { app_ref(app, "kelp_app_handoff_launch_failed") }.is_some() {
            handoff_stub("kelp_app_handoff_launch_failed");
        }
    })
}

/// # Safety
///
/// `app` 同 [`kelp_app_free`]。存根不读 `windows`。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_handoff_send(
    app: *mut App,
    _windows: *const abi::KelpHandoffWindow,
    _count: usize,
) {
    entry("kelp_app_handoff_send", (), || {
        // SAFETY: 调用方保证。
        if unsafe { app_ref(app, "kelp_app_handoff_send") }.is_some() {
            handoff_stub("kelp_app_handoff_send");
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_handoff_exit(app: *mut App) {
    entry("kelp_app_handoff_exit", (), || {
        // SAFETY: 调用方保证。
        if unsafe { app_ref(app, "kelp_app_handoff_exit") }.is_some() {
            // 没发过 HANDOFF_DONE：照 kelp.h，"别的时候调"记 error、返回，不退出。
            error!("kelp_app_handoff_exit: no handoff has finished; ignored");
        }
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_handoff_accept(app: *mut App) {
    entry("kelp_app_handoff_accept", (), || {
        // SAFETY: 调用方保证。
        if let Some(a) = unsafe { app_ref(app, "kelp_app_handoff_accept") } {
            a.handoff_accept();
        }
    })
}

/// # Safety
///
/// 同 [`kelp_window_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_window_adopt(win: *mut Window, _index: u64) -> bool {
    entry("kelp_window_adopt", false, || {
        // SAFETY: 调用方保证。
        if unsafe { window_ref(win, "kelp_window_adopt") }.is_some() {
            handoff_stub("kelp_window_adopt");
        }
        false
    })
}

/// # Safety
///
/// 同 [`kelp_app_free`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_handoff_windows_ready(app: *mut App) {
    entry("kelp_app_handoff_windows_ready", (), || {
        // SAFETY: 调用方保证。
        if unsafe { app_ref(app, "kelp_app_handoff_windows_ready") }.is_some() {
            handoff_stub("kelp_app_handoff_windows_ready");
        }
    })
}

/// # Safety
///
/// `app` 同 [`kelp_dialog_result`]；`version` 是 NULL 或者以 \0 结尾、调用期间有效的字符串。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kelp_app_set_installed_version(
    app: *mut App,
    version: *const c_char,
    change: u8,
) {
    entry("kelp_app_set_installed_version", (), || {
        // SAFETY: 调用方保证。
        if let Some(a) = unsafe { app_ref(app, "kelp_app_set_installed_version") } {
            // SAFETY: 调用方保证。
            let version = unsafe { c_text(version, "kelp_app_set_installed_version") };
            a.set_installed_version(version, change);
        }
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::{c_char, c_void};

    use crate::abi::tests::{CType, fn_type};
    use crate::abi::*;
    use crate::{App, Window};

    /// 导出的函数：名字、C 的函数指针类型。Rust 的签名写在这里，和函数本身对不上时编译不过；
    /// C 的类型由这些 Rust 类型拼出来，再让 C 编译器和头文件的声明比
    /// （[`the_c_compiler_agrees_with_the_signatures`]）。
    macro_rules! signatures {
        ($($name:ident: fn($($a:ty),*) -> $r:ty;)*) => {{
            $(let _: unsafe extern "C" fn($($a),*) -> $r = super::$name;)*
            vec![$((stringify!($name), fn_type(<$r as CType>::c(), &[$(<$a as CType>::c()),*]))),*]
        }};
    }

    fn exported() -> Vec<(&'static str, String)> {
        signatures! {
            kelp_abi_version: fn() -> u32;
            kelp_app_new: fn(*const KelpHost, *mut c_void, *const c_char) -> *mut App;
            kelp_app_free: fn(*mut App) -> ();
            kelp_app_start: fn(*mut App) -> ();
            kelp_app_tick: fn(*mut App, *mut f64) -> bool;
            kelp_app_should_terminate: fn(*mut App) -> u8;
            kelp_app_set_system_appearance: fn(*mut App, bool) -> ();
            kelp_app_set_active: fn(*mut App, bool) -> ();
            kelp_app_set_double_click_interval: fn(*mut App, f64) -> ();
            kelp_app_set_reduce_motion: fn(*mut App, bool) -> ();
            kelp_app_set_reduce_transparency: fn(*mut App, bool) -> ();
            kelp_window_new: fn(*mut App, *const KelpWindowConfig, *mut c_void) -> *mut Window;
            kelp_window_free: fn(*mut Window) -> ();
            kelp_window_userdata: fn(*mut Window) -> *mut c_void;
            kelp_window_frame: fn(*mut Window, f64) -> bool;
            kelp_window_resize: fn(*mut Window, f64, f64, f64) -> ();
            kelp_window_live_resize: fn(*mut Window, bool) -> ();
            kelp_window_set_titlebar: fn(*mut Window, *const KelpTitlebar) -> ();
            kelp_window_close_requested: fn(*mut Window) -> ();
            kelp_dialog_result: fn(*mut App, u64, u8) -> ();
            kelp_sheet_ended: fn(*mut App, u64) -> ();
            kelp_window_set_focus: fn(*mut Window, bool) -> ();
            kelp_window_set_occluded: fn(*mut Window, bool) -> ();
            kelp_window_key: fn(*mut Window, *const KelpKey) -> bool;
            kelp_window_perform_key_equivalent: fn(*mut Window, *const KelpKey) -> bool;
            kelp_window_ime_preedit: fn(*mut Window, *const c_char, u64, u64) -> ();
            kelp_window_ime_commit: fn(*mut Window, *const c_char) -> ();
            kelp_window_key_began: fn(*mut Window) -> ();
            kelp_window_mouse_button: fn(*mut Window, u8, u8, u32, f64, f64, u8) -> ();
            kelp_window_mouse_move: fn(*mut Window, f64, f64, u32) -> ();
            kelp_window_mouse_exit: fn(*mut Window) -> ();
            kelp_window_drop_files: fn(*mut Window, f64, f64, *const *const c_char, usize) -> bool;
            kelp_window_drop_text: fn(*mut Window, f64, f64, *const c_char) -> bool;
            kelp_tab_select: fn(*mut Window, u64) -> ();
            kelp_window_drop_hover: fn(*mut Window, f64, f64, u8) -> u32;
            kelp_window_drop_perform: fn(*mut Window, f64, f64, u8) -> bool;
            kelp_window_drop_exit: fn(*mut Window) -> ();
            kelp_window_drag_end: fn(*mut Window) -> ();
            kelp_tab_move_to_new_window: fn(*mut Window, u64) -> ();
            kelp_window_scroll: fn(*mut Window, f64, f64, f64, f64, u8, u8, u8, u32) -> ();
            kelp_string_free: fn(KelpString) -> ();
            kelp_app_menu_spec: fn(*mut App) -> KelpString;
            kelp_app_command: fn(*mut App, u32, bool, bool) -> u8;
            kelp_app_validate_command: fn(*mut App, u32, bool, *mut KelpString, *mut bool) -> bool;
            kelp_app_context_command: fn(*mut App, u32) -> ();
            kelp_app_settings_failed: fn(*mut App, *const c_char) -> ();
            kelp_window_command: fn(*mut Window, u32, bool) -> u8;
            kelp_window_validate_command: fn(*mut Window, u32, *mut KelpString, *mut bool) -> bool;
            kelp_inline_edit_ended: fn(*mut App, u64, *const c_char) -> ();
            kelp_window_has_selection: fn(*mut Window) -> bool;
            kelp_window_selection_text: fn(*mut Window) -> KelpString;
            kelp_window_visible_text: fn(*mut Window) -> KelpString;
            kelp_window_find_query: fn(*mut Window, *const c_char, bool) -> ();
            kelp_window_find_step: fn(*mut Window, bool) -> ();
            kelp_window_find_close: fn(*mut Window) -> ();
            kelp_window_find_bar_rect: fn(*mut Window, *const KelpRect) -> ();
            kelp_window_a11y_view: fn(*mut Window, u64, *mut KelpA11yView) -> bool;
            kelp_window_a11y_range_rect: fn(*mut Window, u64, u64, u64, u64, *mut KelpRect) -> bool;
            kelp_window_a11y_index_at: fn(*mut Window, u64, u64, f64, f64, *mut u64) -> bool;
            kelp_window_a11y_chrome: fn(*mut Window, *mut KelpString) -> bool;
            kelp_window_a11y_perform: fn(*mut Window, u8, u64, u8) -> bool;
            kelp_app_restore_mode: fn(*mut App) -> u8;
            kelp_window_restorable_state: fn(*mut Window) -> KelpString;
            kelp_window_restore: fn(*mut Window, *const u8, usize) -> bool;
            kelp_config_open: fn(*mut App) -> KelpString;
            kelp_config_event: fn(*mut App, *const c_char) -> KelpString;
            kelp_config_close: fn(*mut App) -> ();
            kelp_settings_page_new: fn(*mut c_void) -> *mut crate::DrawnSettingsPage;
            kelp_settings_page_free: fn(*mut crate::DrawnSettingsPage) -> ();
            kelp_settings_page_update: fn(*mut crate::DrawnSettingsPage, *const c_char) -> ();
            kelp_settings_page_frame: fn(*mut crate::DrawnSettingsPage, f64, f64, f64, bool, bool) -> u8;
            kelp_settings_page_input: fn(*mut crate::DrawnSettingsPage, *const c_char) -> KelpString;
            kelp_settings_page_accessibility: fn(*mut crate::DrawnSettingsPage) -> KelpString;
            kelp_remote_open: fn(*mut App) -> KelpString;
            kelp_remote_event: fn(*mut App, *const c_char) -> KelpString;
            kelp_remote_close: fn(*mut App) -> ();
            kelp_app_set_network: fn(*mut App, *const c_char) -> ();
            kelp_app_handoff_launched: fn(*mut App, i32) -> ();
            kelp_app_handoff_launch_failed: fn(*mut App, u8) -> ();
            kelp_app_handoff_send: fn(*mut App, *const KelpHandoffWindow, usize) -> ();
            kelp_app_handoff_exit: fn(*mut App) -> ();
            kelp_app_handoff_accept: fn(*mut App) -> ();
            kelp_window_adopt: fn(*mut Window, u64) -> bool;
            kelp_app_handoff_windows_ready: fn(*mut App) -> ();
            kelp_app_set_installed_version: fn(*mut App, *const c_char, u8) -> ();
        }
    }

    /// 头文件声明的每个函数 Rust 都有（少了的话 Swift 链接时才报），反过来也一样。
    #[test]
    fn every_declared_function_is_exported() {
        let mut rust: Vec<&str> = exported().iter().map(|(n, _)| *n).collect();
        let mut header = declared();
        rust.sort_unstable();
        header.sort_unstable();
        assert_eq!(header, rust);
    }

    /// 参数和返回值的类型：C 编译器按头文件的声明核对。
    #[test]
    #[cfg(target_os = "macos")]
    fn the_c_compiler_agrees_with_the_signatures() {
        use crate::abi::tests::{check_with_cc, same_type, static_assert};

        let mut src = String::new();
        for (name, ty) in exported() {
            let declared = format!("__typeof__(&{name})");
            src += &static_assert(&same_type(&declared, &ty), &format!("{name}: {ty}"));
        }
        check_with_cc(&src);
    }

    /// 头文件里声明的函数名：不在注释里、紧跟着 `(` 的 `kelp_` 开头的名字。
    fn declared() -> Vec<&'static str> {
        let header = include_str!("../include/kelp.h");
        let mut out = Vec::new();
        let mut in_comment = false;
        for line in header.lines() {
            let mut code = line;
            if in_comment {
                match code.split_once("*/") {
                    Some((_, rest)) => {
                        in_comment = false;
                        code = rest;
                    }
                    None => continue,
                }
            }
            let code = match code.split_once("/*") {
                Some((before, rest)) => {
                    in_comment = !rest.contains("*/");
                    before
                }
                None => code,
            };
            for (i, _) in code.match_indices("kelp_") {
                let name: &str = code[i..]
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .next()
                    .unwrap_or("");
                let after = &code[i + name.len()..];
                let before = &code[..i];
                if after.starts_with('(') && !before.ends_with("(*") {
                    out.push(name);
                }
            }
        }
        out
    }
}
