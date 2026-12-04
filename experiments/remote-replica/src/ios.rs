//! iOS 演示：Mac 用的同一个内核（sotty-vt）和渲染器（sotty-render）画在一个 UIView 的 CAMetalLayer
//! 上。Swift 那边只负责 view、display link 和手势（`ios/main.swift`）。

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use sotty_core::{RenderSnapshot, TerminalCore, ViewportScroll};
use sotty_render::{FontConfig, FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};

pub struct Demo {
    renderer: Renderer,
    term: sotty_vt::Terminal,
    snap: RenderSnapshot,
    pane: PaneView,
    dirty: Arc<AtomicBool>,
}

/// # Safety
/// `layer` 是活着的 CAMetalLayer，`bytes` 指向 `len` 个字节；在主线程调用。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn demo_new(
    layer: *mut c_void,
    width: u32,
    height: u32,
    scale: f64,
    bytes: *const u8,
    len: usize,
) -> *mut Demo {
    let dirty = Arc::new(AtomicBool::new(true));
    let wake = dirty.clone();
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 13.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: 调用方保证 layer 有效。
    let renderer = unsafe {
        Renderer::new_unsafe(
            GpuContext::new().unwrap(),
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer),
            (width, height),
            scale,
            cfg,
            Arc::new(move || wake.store(true, Ordering::Relaxed)),
        )
    }
    .unwrap();
    let grid = renderer.grid_size();
    eprintln!("[demo] grid {}x{}", grid.cols, grid.rows);
    let mut term = sotty_vt::Terminal::new(crate::config(grid.cols, grid.rows));
    // SAFETY: 调用方保证 bytes 有效。
    term.advance(
        unsafe { std::slice::from_raw_parts(bytes, len) },
        Instant::now(),
    );
    Box::into_raw(Box::new(Demo {
        renderer,
        term,
        snap: RenderSnapshot::default(),
        pane: PaneView::default(),
        dirty,
    }))
}

/// 需要时画一帧。
///
/// # Safety
/// `d` 来自 [`demo_new`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn demo_frame(d: *mut Demo) {
    let d = unsafe { &mut *d };
    if !d.dirty.swap(false, Ordering::Relaxed) {
        return;
    }
    d.term.snapshot(&mut d.snap);
    if let FrameOutcome::NeedsRedraw(_) = d.renderer.render(&mut d.pane, &mut d.snap) {
        d.dirty.store(true, Ordering::Relaxed);
    }
}

/// 手指拖动：正数往回看历史。
///
/// # Safety
/// `d` 来自 [`demo_new`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn demo_scroll(d: *mut Demo, lines: i32) {
    let d = unsafe { &mut *d };
    d.term.scroll_viewport(ViewportScroll::Lines(lines));
    d.dirty.store(true, Ordering::Relaxed);
}
