//! 宿主直接交 CAMetalLayer 时（Swift 外壳，macos-shell.md §3.5）走 `Renderer::new_unsafe`：
//! layer 按我们的配置设好、改尺寸后仍然保持，并且真的能取 drawable、present。
//! 不开窗口：layer 不挂在任何窗口上，wgpu 也就不做遮挡检查，照样能取到 drawable。
#![cfg(target_os = "macos")]

use std::sync::Arc;

use kelp_core::RenderSnapshot;
use kelp_render::{FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_quartz_core::{CAMetalLayer, kCAGravityTopLeft};

/// 画一帧；字形还在 worker 里时（NeedsRedraw）再画，直到真正 present
fn present_one(r: &mut Renderer) {
    let mut snap = RenderSnapshot::default();
    let grid = r.grid_size();
    snap.reset(grid.cols, grid.rows);
    let mut pane = PaneView::default();
    for _ in 0..20 {
        let rect = r.window_rect();
        let mut f = r.begin_frame();
        f.pane(&mut pane, &mut snap, rect);
        match f.present() {
            FrameOutcome::Presented(_) => return,
            FrameOutcome::NeedsRedraw(_) => continue,
            FrameOutcome::Skipped(why) => panic!("frame skipped: {why:?}"),
        }
    }
    panic!("20 帧内没有 present");
}

fn assert_configured(layer: &CAMetalLayer, size: (u32, u32), latency: u32) {
    let d = layer.drawableSize();
    assert_eq!((d.width as u32, d.height as u32), size, "drawableSize");
    assert!(layer.device().is_some(), "layer 没有设 device");
    assert_eq!(&*layer.contentsGravity(), unsafe { kCAGravityTopLeft });
    let cs = layer
        .colorspace()
        .and_then(|cs| CGColorSpace::name(Some(&cs)));
    assert!(
        cs.is_some_and(|n| &*n == unsafe { kCGColorSpaceSRGB }),
        "colorspace 不是 sRGB"
    );
    // wgpu-hal 按 desired_maximum_frame_latency + 1 设 drawable 个数（macos-shell.md §1.1）
    assert_eq!(layer.maximumDrawableCount(), latency as usize + 1);
}

#[test]
fn renderer_drives_a_host_owned_metal_layer() {
    let layer = CAMetalLayer::new();
    let cfg = RenderConfig::default();
    let latency = cfg.frame_latency;
    let ptr = &*layer as *const CAMetalLayer as *mut std::ffi::c_void;
    // SAFETY: layer 是 CAMetalLayer，活到函数结束，renderer 在它之前 drop
    let mut r = unsafe {
        Renderer::new_unsafe(
            GpuContext::new().unwrap(),
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
            (640, 400),
            2.0,
            cfg,
            Arc::new(|| {}),
        )
    }
    .unwrap();
    assert_configured(&layer, (640, 400), latency);
    assert!(!layer.presentsWithTransaction());
    present_one(&mut r);

    // 改尺寸：重新 configure 以后 gravity、colorspace 仍是我们的设置，并且进入同步 present
    r.resize((800, 500));
    assert_configured(&layer, (800, 500), latency);
    assert!(layer.presentsWithTransaction());
    present_one(&mut r);
    drop(r);
}

/// 宿主要求同步 present（玻璃侧栏滑动、拖宽时）：和改尺寸的同步 present 共用一个开关，两边都不要了
/// 才切回异步，都在下一帧生效
#[test]
fn the_host_can_ask_for_presents_in_the_transaction() {
    let layer = CAMetalLayer::new();
    let ptr = &*layer as *const CAMetalLayer as *mut std::ffi::c_void;
    // SAFETY: layer 是 CAMetalLayer，活到函数结束，renderer 在它之前 drop
    let mut r = unsafe {
        Renderer::new_unsafe(
            GpuContext::new().unwrap(),
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
            (320, 200),
            2.0,
            RenderConfig::default(),
            Arc::new(|| {}),
        )
    }
    .unwrap();
    let after_resize_sync = || std::thread::sleep(std::time::Duration::from_millis(350));
    present_one(&mut r);
    assert!(!layer.presentsWithTransaction());

    // 改尺寸后同步期里一帧都没画（窗口被遮挡时就是这样）：过期后第一帧切回异步
    r.resize((400, 250));
    assert!(layer.presentsWithTransaction());
    after_resize_sync();
    for _ in 0..3 {
        present_one(&mut r);
        assert!(!layer.presentsWithTransaction());
    }
    r.resize((320, 200));
    after_resize_sync();
    present_one(&mut r);

    // 只有改尺寸：同步期过了切回异步
    r.resize((400, 250));
    present_one(&mut r);
    assert!(layer.presentsWithTransaction());
    after_resize_sync();
    present_one(&mut r);
    assert!(!layer.presentsWithTransaction());
    r.set_present_with_transaction(true);
    assert!(!layer.presentsWithTransaction(), "下一帧才生效");
    present_one(&mut r);
    assert!(layer.presentsWithTransaction());

    // 改尺寸的同步期过了，宿主还要：保持
    r.resize((320, 200));
    after_resize_sync();
    present_one(&mut r);
    assert!(layer.presentsWithTransaction());
    r.set_present_with_transaction(false);
    present_one(&mut r);
    assert!(!layer.presentsWithTransaction());

    // 宿主不要了，改尺寸的同步期还没过：保持到过期
    r.set_present_with_transaction(true);
    present_one(&mut r);
    r.resize((400, 250));
    r.set_present_with_transaction(false);
    present_one(&mut r);
    assert!(layer.presentsWithTransaction());
    after_resize_sync();
    present_one(&mut r);
    assert!(!layer.presentsWithTransaction());
    drop(r);
}

/// 透明背景：wgpu 实际报告的非 Opaque 模式让 layer 变成非 opaque，照样能 present；
/// 不透明度回到 1 时 layer 回到 opaque（和默认的路径一样）
#[test]
fn transparent_background_makes_the_layer_non_opaque() {
    let layer = CAMetalLayer::new();
    let cfg = RenderConfig {
        background_opacity: 0.9,
        ..Default::default()
    };
    let ptr = &*layer as *const CAMetalLayer as *mut std::ffi::c_void;
    // SAFETY: layer 是 CAMetalLayer，活到函数结束，renderer 在它之前 drop
    let mut r = unsafe {
        Renderer::new_unsafe(
            GpuContext::new().unwrap(),
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
            (320, 200),
            2.0,
            cfg,
            Arc::new(|| {}),
        )
    }
    .unwrap();
    let mode = r.surface_alpha_mode().unwrap();
    assert_ne!(
        mode,
        wgpu::CompositeAlphaMode::Opaque,
        "wgpu 没有报告非 Opaque 模式"
    );
    assert!(!layer.isOpaque());
    // 量化到 1/255
    assert_eq!(r.background_alpha(), 230.0 / 255.0);
    present_one(&mut r);

    r.set_background_opacity(1.0);
    assert_eq!(
        r.surface_alpha_mode(),
        Some(wgpu::CompositeAlphaMode::Opaque)
    );
    assert!(layer.isOpaque());
    assert_configured(&layer, (320, 200), RenderConfig::default().frame_latency);
    present_one(&mut r);

    r.set_background_opacity(0.3);
    assert_eq!(r.surface_alpha_mode(), Some(mode));
    assert!(!layer.isOpaque());
    assert!(!r.see_through(), "透明但没打开 see_through");
    present_one(&mut r);

    // 玻璃侧栏：不透明度是 1 时 layer 也要非 opaque，默认背景照样按 1 画
    r.set_background_opacity(1.0);
    assert!(!r.see_through());
    r.set_see_through(true);
    assert_eq!(r.surface_alpha_mode(), Some(mode));
    assert!(!layer.isOpaque());
    assert_eq!(r.background_alpha(), 1.0);
    assert!(r.see_through());
    present_one(&mut r);
    r.set_see_through(false);
    assert!(layer.isOpaque());
    assert!(!r.see_through());
    present_one(&mut r);
    drop(r);
}
