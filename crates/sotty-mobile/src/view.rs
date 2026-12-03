//! 渲染器和它的 C 接口：Mac 用的同一个 `sotty-render`，画在外壳给的 CAMetalLayer 上。

use std::ffi::{CStr, c_char, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sotty_core::RenderSnapshot;
use sotty_render::{FontConfig, FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};

use crate::Replica;

pub struct View {
    renderer: Renderer,
    snap: RenderSnapshot,
    pane: PaneView,
    /// 渲染器自己要求重画（字形加载完、光标闪烁）。
    wake: Arc<AtomicBool>,
}

/// 在 `layer`（CAMetalLayer）上建渲染器，`width`、`height` 是物理像素。字体找不到时用 Menlo。
/// 失败（没有 GPU）返回空指针。
///
/// # Safety
/// `layer` 是活着的 CAMetalLayer，`family` 是 UTF-8 的 C 字符串；在主线程调用。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_new(
    layer: *mut c_void,
    width: u32,
    height: u32,
    scale: f64,
    family: *const c_char,
    size_pt: f32,
) -> *mut View {
    let family = unsafe { CStr::from_ptr(family) }
        .to_string_lossy()
        .into_owned();
    let wake = Arc::new(AtomicBool::new(true));
    let woken = wake.clone();
    let cfg = RenderConfig {
        font: FontConfig {
            family,
            size_pt,
            ..Default::default()
        },
        ..Default::default()
    };
    let Ok(gpu) = GpuContext::new() else {
        return std::ptr::null_mut();
    };
    // SAFETY: 调用方保证 layer 有效。
    let renderer = unsafe {
        Renderer::new_unsafe(
            gpu,
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer),
            (width.max(1), height.max(1)),
            scale,
            cfg,
            Arc::new(move || woken.store(true, Ordering::Relaxed)),
        )
    };
    match renderer {
        Ok(renderer) => Box::into_raw(Box::new(View {
            renderer,
            snap: RenderSnapshot::default(),
            pane: PaneView::default(),
            wake,
        })),
        Err(_) => std::ptr::null_mut(),
    }
}

/// # Safety
/// `v` 来自 [`sotty_view_new`]，之后不再使用。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_free(v: *mut View) {
    if !v.is_null() {
        drop(unsafe { Box::from_raw(v) });
    }
}

/// layer 的物理像素尺寸或者屏幕倍数变了。
///
/// # Safety
/// `v` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_resize(v: *mut View, width: u32, height: u32, scale: f64) {
    let v = unsafe { &mut *v };
    let _ = v.renderer.set_scale_factor(scale);
    v.renderer.resize((width.max(1), height.max(1)));
    v.wake.store(true, Ordering::Relaxed);
}

/// 这块画布放得下的格子数：手机打字时按它改 Mac 上终端的尺寸。
///
/// # Safety
/// `v`、`cols`、`rows` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_grid(v: *const View, cols: *mut u16, rows: *mut u16) {
    let g = unsafe { &*v }.renderer.grid_size();
    unsafe {
        *cols = g.cols;
        *rows = g.rows;
    }
}

/// 画面上 (`x`, `y`)（物理像素）落在第几行第几列，按网格夹住。
///
/// # Safety
/// `v`、`col`、`row` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_cell_at(
    v: *const View,
    x: f64,
    y: f64,
    col: *mut u16,
    row: *mut u16,
) {
    let v = unsafe { &*v };
    let m = v.renderer.cell_metrics();
    let g = v.renderer.grid_size();
    let c = (x.max(0.0) / f64::from(m.cell_w.max(1))) as u32;
    let r = (y.max(0.0) / f64::from(m.cell_h.max(1))) as u32;
    unsafe {
        *col = c.min(u32::from(g.cols.saturating_sub(1))) as u16;
        *row = r.min(u32::from(g.rows.saturating_sub(1))) as u16;
    }
}

/// 一行有多少物理像素高：手势按它把拖动的距离换成行数。
///
/// # Safety
/// `v` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_line_height(v: *const View) -> f64 {
    f64::from(unsafe { &*v }.renderer.cell_metrics().cell_h)
}

/// 副本或画布变了就画一帧，每个 display link 调一次。返回 true 表示画了。
///
/// # Safety
/// `v`、`r` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_draw(v: *mut View, r: *mut Replica) -> bool {
    let (v, r) = unsafe { (&mut *v, &mut *r) };
    let woken = v.wake.swap(false, Ordering::Relaxed);
    if !(woken || r.dirty) || !r.render_snapshot(&mut v.snap) {
        return false;
    }
    r.dirty = false;
    if let FrameOutcome::NeedsRedraw(_) = v.renderer.render(&mut v.pane, &mut v.snap) {
        v.wake.store(true, Ordering::Relaxed);
    }
    true
}

/// 上一帧的视口：离底部多少行（0 是跟着输出）、历史一共多少行，和背景色（0xRRGGBB）。
///
/// # Safety
/// 指针都有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_view_status(
    v: *const View,
    offset: *mut u32,
    history: *mut u32,
    background: *mut u32,
) {
    let s = &unsafe { &*v }.snap;
    let bg = if s.reverse_video {
        s.palette.fg
    } else {
        s.palette.bg
    };
    unsafe {
        *offset = s.viewport.display_offset.min(u32::MAX as usize) as u32;
        *history = s.viewport.history.min(u32::MAX as usize) as u32;
        *background = (u32::from(bg.r) << 16) | (u32::from(bg.g) << 8) | u32::from(bg.b);
    }
}
