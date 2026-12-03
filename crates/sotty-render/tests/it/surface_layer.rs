//! 宿主直接交 CAMetalLayer 时（Swift 外壳，macos-shell.md §3.5）走 `Renderer::new_unsafe`：
//! layer 按我们的配置设好、改尺寸后仍然保持，并且真的能取 drawable、present。
//! 不开窗口：layer 不挂在任何窗口上，wgpu 也就不做遮挡检查，照样能取到 drawable。
#![cfg(target_os = "macos")]

use std::sync::Arc;

use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_quartz_core::{CAMetalLayer, kCAGravityTopLeft};
use sotty_core::RenderSnapshot;
use sotty_render::{FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};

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

/// 宿主要求同步 present（`set_present_with_transaction`）：和改尺寸的同步 present 共用一个开关，两边都不要了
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

    // see_through（§7.6 回到不透明的那一帧）：不透明度是 1 时 layer 也要非 opaque，默认背景照样按 1 画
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

/// 网格层上唯一的 sublayer（chrome 层）
fn chrome_sublayer(parent: &CAMetalLayer) -> Option<objc2::rc::Retained<CAMetalLayer>> {
    // SAFETY: 只读 sublayers
    let subs = unsafe { parent.sublayers() }?;
    assert!(subs.count() <= 1, "网格层上应当只有 chrome 层");
    (subs.count() == 1).then(|| subs.objectAtIndex(0).downcast::<CAMetalLayer>().unwrap())
}

/// chrome 层（sotty.h 的 SOTTY_SURFACE_CA_METAL_LAYER 一节的约定）：挂在宿主的 layer 上，按父层的
/// geometryFlipped 摆，contentsScale 跟着 scale，改位置不带隐式动画，sRGB、非 opaque；两层都能
/// present，摆放变了以后两层都同步 present；渲染器 drop 时摘掉
#[test]
fn chrome_sublayer_follows_the_contract() {
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use sotty_render::Layer;
    use sotty_render::ui::{Rect, UiList};

    let layer = CAMetalLayer::new();
    // 宿主的 view 是 320×200 pt，2x
    layer.setBounds(CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(320.0, 200.0),
    ));
    layer.setContentsScale(2.0);
    let ptr = &*layer as *const CAMetalLayer as *mut std::ffi::c_void;
    // SAFETY: layer 是 CAMetalLayer，活到函数结束，renderer 在它之前 drop
    let mut r = unsafe {
        Renderer::new_unsafe(
            GpuContext::new().unwrap(),
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
            (640, 400),
            2.0,
            RenderConfig::default(),
            Arc::new(|| {}),
        )
    }
    .unwrap();
    present_one(&mut r);
    r.add_chrome_layer().unwrap();
    let sub = chrome_sublayer(&layer).expect("chrome 层没挂上");
    assert!(sub.isHidden(), "摆好之前藏着");

    // frame 跟 drawable 一样大（按 64 px 的台阶取整，比矩形大），左上角对齐矩形的左上角；
    // drawable 正好是 bounds 乘 contentsScale，Core Animation 不缩放
    let frame = |l: &CAMetalLayer| {
        let f = l.frame();
        [f.origin.x, f.origin.y, f.size.width, f.size.height]
    };
    let unscaled = |l: &CAMetalLayer| {
        let (b, d, s) = (l.bounds().size, l.drawableSize(), l.contentsScale());
        assert_eq!(
            (b.width * s, b.height * s),
            (d.width, d.height),
            "drawable 和 bounds 不是 1:1"
        );
    };
    // 左侧栏 120×200 pt：240×400 px 取整到 256×448，128×224 pt。父层没翻转（y 向上）：顶边对齐
    // 父层顶边，y 是 200 - 224
    assert!(!layer.isGeometryFlipped());
    assert!(r.set_chrome_rect(Rect::new(0.0, 0.0, 120.0, 200.0)));
    assert_eq!(frame(&sub), [0.0, -24.0, 128.0, 224.0]);
    unscaled(&sub);
    assert!(!sub.isHidden());
    // 上方 tab 条 320×32 pt：640×64 px，高度从 448 要窄过一整个台阶才缩，缩到 64 再加一个台阶
    // 是 128 px（64 pt）。没翻转时 y 是 200 - 64
    r.set_chrome_rect(Rect::new(0.0, 0.0, 320.0, 32.0));
    assert_eq!(frame(&sub), [0.0, 136.0, 320.0, 64.0]);
    unscaled(&sub);
    // 翻转（y 向下）：y 就是矩形的 y。高 30 pt（60 px）还在 128 px 的余量里，drawable 不变
    layer.setGeometryFlipped(true);
    r.set_chrome_rect(Rect::new(10.0, 4.0, 300.0, 30.0));
    assert_eq!(frame(&sub), [10.0, 4.0, 320.0, 64.0]);
    unscaled(&sub);
    r.set_chrome_rect(Rect::new(0.0, 0.0, 320.0, 30.0));
    assert_eq!(sub.contentsScale(), 2.0);
    // 改位置、大小、scale、显隐都不带隐式动画：每个键都是 NSNull。不挂在窗口上的 layer 本来就
    // 不做隐式动画（实测），所以只能查设置，真窗口里有没有慢半拍要人看（sotty-render.md §7.8）
    let actions = sub.actions().expect("chrome 层要设 actions");
    let null = objc2_foundation::NSNull::null();
    for key in [
        "position",
        "bounds",
        "contentsScale",
        "hidden",
        "contents",
        "anchorPoint",
    ] {
        let action = actions.objectForKey(&objc2_foundation::NSString::from_str(key));
        assert!(
            action.is_some_and(|a| std::ptr::addr_eq(&*a, &*null)),
            "{key} 的隐式动画没关"
        );
    }
    assert_configured(&sub, (640, 128), RenderConfig::default().frame_latency);
    assert!(
        !sub.isOpaque(),
        "chrome 层要非 opaque，透明的地方露出网格层"
    );

    // 摆放变了：两层的下一帧都在事务里 present，同步期过了一起切回异步
    present_one(&mut r);
    let mut ui = UiList::new(r.text_measurer());
    let mut f = r.begin_frame_on(Layer::Chrome);
    f.ui(&mut ui);
    assert!(matches!(f.present(), FrameOutcome::Presented(_)));
    assert!(layer.presentsWithTransaction());
    assert!(sub.presentsWithTransaction());
    std::thread::sleep(std::time::Duration::from_millis(350));
    present_one(&mut r);
    assert!(!layer.presentsWithTransaction());
    assert!(!sub.presentsWithTransaction());

    // 换到 1x 的屏：contentsScale 跟着变，drawable 从头取整（320×30 px 到 320×64），不留 2x 时的余量
    r.set_scale_factor(1.0).unwrap();
    assert_eq!(sub.contentsScale(), 1.0);
    assert_eq!(frame(&sub), [0.0, 0.0, 320.0, 64.0]);
    let d = sub.drawableSize();
    assert_eq!((d.width, d.height), (320.0, 64.0));
    unscaled(&sub);
    // 侧栏滑出窗口（还是 1x）：x 是负的，frame 跟着到窗口外（120 px 取整、缩完留一个台阶是 192）；
    // 整个在窗口外面时藏起来，左右都是
    r.set_chrome_rect(Rect::new(-60.0, 0.0, 120.0, 30.0));
    assert_eq!(frame(&sub), [-60.0, 0.0, 192.0, 64.0]);
    assert!(!sub.isHidden());
    r.set_chrome_rect(Rect::new(-120.0, 0.0, 120.0, 30.0));
    assert!(sub.isHidden(), "整个在窗口左边");
    // 换 scale 以后宿主还没 resize，渲染器的窗口仍是 640 px 宽
    r.set_chrome_rect(Rect::new(640.0, 0.0, 120.0, 30.0));
    assert!(sub.isHidden(), "整个在窗口右边");
    r.set_chrome_rect(Rect::new(600.0, 0.0, 120.0, 30.0));
    assert!(!sub.isHidden());
    // 宽或高是 0：藏起来（离开窗口左边，不是因为在窗口外面才藏）
    r.set_chrome_rect(Rect::new(0.0, 0.0, 0.0, 30.0));
    assert!(sub.isHidden());
    r.set_chrome_rect(Rect::new(10.0, 0.0, 0.0, 30.0));
    assert!(sub.isHidden(), "宽为 0");
    r.set_chrome_rect(Rect::new(10.0, 0.0, 30.0, 0.0));
    assert!(sub.isHidden(), "高为 0");

    drop(r);
    assert!(
        chrome_sublayer(&layer).is_none(),
        "渲染器 drop 后 chrome 层还挂着"
    );
}

/// 别的线程在同一个 GpuContext 上画（拖动缩略图，appcore thumbnail.rs）时改 chrome 层和网格层的
/// 大小。wgpu 的 configure 等 GPU 做完以后要求队列是空的，另一个线程正好提交就报 "Failed to wait
/// for GPU to come idle"（wgpu-core 30 `configure_surface`）。侧栏滑动、拖宽时 chrome 层每帧都改
/// 大小，这时拖 tab 的缩略图正在后台画就会碰上
#[test]
fn resizing_while_another_thread_draws_on_the_same_gpu() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use sotty_render::ui::Rect;

    /// 测试中途 panic 也让后台线程停下
    struct Stop(Arc<AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    let ctx = GpuContext::new().unwrap();
    let layer = CAMetalLayer::new();
    let ptr = &*layer as *const CAMetalLayer as *mut std::ffi::c_void;
    // SAFETY: layer 是 CAMetalLayer，活到函数结束，renderer 在它之前 drop
    let mut r = unsafe {
        Renderer::new_unsafe(
            ctx.clone(),
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
            (640, 400),
            2.0,
            RenderConfig::default(),
            Arc::new(|| {}),
        )
    }
    .unwrap();
    r.add_chrome_layer().unwrap();
    let stop = Stop(Arc::new(AtomicBool::new(false)));
    let worker = {
        let (ctx, stop) = (ctx.clone(), stop.0.clone());
        std::thread::spawn(move || {
            let mut off = Renderer::new_offscreen(
                ctx,
                (256, 256),
                2.0,
                RenderConfig::default(),
                Arc::new(|| {}),
            )
            .unwrap();
            let mut frames = 0;
            while !stop.load(Ordering::Relaxed) {
                present_one(&mut off);
                // 读回也要提交（拖动缩略图就是这样），一样不能和 configure 撞上
                assert!(
                    off.read_offscreen_within(std::time::Duration::from_secs(5))
                        .is_some()
                );
                frames += 1;
            }
            frames
        })
    };
    for i in 0..300u32 {
        r.set_chrome_rect(Rect::new(0.0, 0.0, 100.0 + (i % 50) as f32, 200.0));
        r.resize((640 + (i % 2) * 2, 400));
        present_one(&mut r);
    }
    drop(stop);
    assert!(worker.join().unwrap() > 0, "后台线程一帧都没画");
}
