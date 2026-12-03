//! 宿主给 NSView 时（macos-shell.md §3.5、§6 第 1 项）走 `Renderer::new_unsafe` 的 AppKit 句柄：
//! wgpu 让 view 带上 layer，再插一个 CAMetalLayer 子 layer，用 KVO 跟着 view 的 bounds 和
//! contentsScale。这里验证子 layer 按我们的配置设好、跟着 view 改尺寸和 scale，并且真的能 present。
//! 不开窗口：view 不在任何窗口里，wgpu 也就不做遮挡检查。测试进程会建出 NSApplication，并在
//! LaunchServices 注册成 BackgroundOnly（`lsappinfo` 实测；推断是 `setWantsLayer:` 引起的），
//! 但不开窗口、不进 Dock、不成为前台。
//!
//! raw-window-metal 只能在主线程碰 NSView，所以这个测试不用默认 harness（Cargo.toml 里 `harness = false`）。
//! `main` 开头自己处理 libtest 的参数，nextest、IDE 这类先 `--list` 再挑着跑的工具才不会出错。

#[cfg(target_os = "macos")]
const NAME: &str = "surface_view";

/// 按 libtest 的参数决定要不要跑：`--list` 时按 libtest 的格式列出测试名后返回 false；
/// `--ignored`（这里没有被忽略的测试）、过滤词不匹配、`--skip` 匹配时返回 false
#[cfg(target_os = "macos")]
fn should_run() -> bool {
    let (mut list, mut ignored, mut exact) = (false, false, false);
    let (mut filters, mut skips) = (Vec::new(), Vec::new());
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--list" => list = true,
            "--ignored" => ignored = true,
            "--exact" => exact = true,
            "--skip" => skips.extend(it.next()),
            "--format" | "--test-threads" | "--color" | "--logfile" | "--shuffle-seed" | "-Z" => {
                it.next();
            }
            _ if a.starts_with('-') => {}
            _ => filters.push(a),
        }
    }
    let hit = |f: &String| {
        if exact {
            f == NAME
        } else {
            NAME.contains(f.as_str())
        }
    };
    let selected =
        !ignored && (filters.is_empty() || filters.iter().any(hit)) && !skips.iter().any(hit);
    if list {
        if selected {
            println!("{NAME}: test");
        }
        return false;
    }
    selected
}

#[cfg(target_os = "macos")]
fn main() {
    if !should_run() {
        return;
    }
    use std::ptr::NonNull;
    use std::sync::Arc;

    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::NSView;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_quartz_core::{CAMetalLayer, kCAGravityTopLeft};
    use sotty_core::RenderSnapshot;
    use sotty_render::{FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};
    use wgpu::rwh::{AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle};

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

    fn metal_sublayer(view: &NSView) -> Retained<CAMetalLayer> {
        let root = view.layer().expect("view 没有变成 layer-backed");
        // SAFETY: 只读，主线程上没有别人在改这个 layer 树
        let subs = unsafe { root.sublayers() }.expect("没有子 layer");
        assert_eq!(subs.len(), 1, "子 layer 个数");
        subs.objectAtIndex(0)
            .downcast::<CAMetalLayer>()
            .expect("子 layer 不是 CAMetalLayer")
    }

    fn assert_layer(view: &NSView, size_pt: (f64, f64), scale: f64, latency: u32) {
        let layer = metal_sublayer(view);
        let b = layer.bounds();
        assert_eq!(
            (b.size.width, b.size.height),
            size_pt,
            "子 layer 没跟上 view 的 bounds"
        );
        assert_eq!(
            layer.contentsScale(),
            scale,
            "子 layer 没跟上 contentsScale"
        );
        let d = layer.drawableSize();
        let px = (size_pt.0 * scale, size_pt.1 * scale);
        assert_eq!((d.width, d.height), px, "drawableSize");
        assert!(layer.device().is_some(), "layer 没有设 device");
        assert_eq!(&*layer.contentsGravity(), unsafe { kCAGravityTopLeft });
        assert_eq!(layer.maximumDrawableCount(), latency as usize + 1);
    }

    let mtm = MainThreadMarker::new().expect("要在主线程跑");
    let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(320.0, 200.0));
    let view = NSView::initWithFrame(mtm.alloc(), rect);
    let cfg = RenderConfig::default();
    let latency = cfg.frame_latency;
    let ptr = NonNull::from(&*view).cast();
    // SAFETY: view 是 NSView，活到函数结束，renderer 在它之前 drop；在主线程
    let mut r = unsafe {
        Renderer::new_unsafe(
            GpuContext::new().unwrap(),
            wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(RawDisplayHandle::AppKit(AppKitDisplayHandle::new())),
                raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(ptr)),
            },
            (640, 400),
            2.0,
            cfg,
            Arc::new(|| {}),
        )
    }
    .unwrap();
    // 宿主负责把 view 的 layer 的 scale 设成屏幕的 scale，子 layer 经 KVO 跟上
    view.layer().unwrap().setContentsScale(2.0);
    assert_layer(&view, (320.0, 200.0), 2.0, latency);
    present_one(&mut r);

    // 改尺寸：宿主先改 view，再告诉 renderer 新的像素尺寸
    view.setFrameSize(CGSize::new(400.0, 250.0));
    r.resize((800, 500));
    assert_layer(&view, (400.0, 250.0), 2.0, latency);
    present_one(&mut r);

    // 换到 1x 屏
    view.layer().unwrap().setContentsScale(1.0);
    r.set_scale_factor(1.0).unwrap();
    r.resize((400, 250));
    assert_layer(&view, (400.0, 250.0), 1.0, latency);
    present_one(&mut r);
    drop(r);
    println!("surface_view: ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {}
