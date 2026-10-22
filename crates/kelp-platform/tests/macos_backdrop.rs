//! 背景容器（kelp-render.md §7.7）：压在 Metal 层下面（layer 的 zPosition 是 −1），不吃点击，
//! 模糊和玻璃按要求显示、隐藏，drop 时移走。窗口不显示（不 orderFront），activationPolicy 是
//! Prohibited：AppKit 只在 view 进了窗口以后才把子 view 的 layer 挂到父 layer 上，所以要有窗口，
//! 但只查结构。实际叠出来的样子要在真实窗口里手动看。

#[cfg(target_os = "macos")]
fn main() {
    use std::ptr::NonNull;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::{ClassType, MainThreadMarker, MainThreadOnly, Message, msg_send};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSView,
        NSVisualEffectView, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize};

    use kelp_platform::{Backdrop, Rect, glass_available};

    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0));
    // SAFETY: 标准的初始化参数；窗口不显示，活到函数结束
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    // 代替 WinitView：layer-backed，背后的 layer 上挂一个 zPosition 为 0 的子 layer，和 wgpu 挂
    // CAMetalLayer 的方式一样（raw-window-metal 不改 zPosition）
    let view = NSView::initWithFrame(NSView::alloc(mtm), frame);
    view.setWantsLayer(true);
    window.setContentView(Some(&view));
    let z = |layer: *mut AnyObject| -> f64 { unsafe { msg_send![layer, zPosition] } };
    let layer_of = |v: &NSView| -> *mut AnyObject { unsafe { msg_send![v, layer] } };
    let root = layer_of(&view);
    let metal: *mut AnyObject = unsafe { msg_send![AnyClass::get(c"CALayer").unwrap(), new] };
    let _: () = unsafe { msg_send![root, addSublayer: metal] };

    let ptr = NonNull::from(&*view).cast();
    // SAFETY: view 活到函数结束
    let mut backdrop = unsafe { Backdrop::new(ptr) }.unwrap();
    let container: Retained<NSView> = backdrop.container().retain();
    assert_eq!(view.subviews().len(), 1);
    assert!(container.isHidden(), "什么都不要时藏起来");
    assert_eq!(container.frame(), view.bounds());
    let c_layer = layer_of(&container);
    assert!(!c_layer.is_null());
    // AppKit 在下一次 CA 事务提交时才把子 view 的 layer 挂上去，这里手动提交
    let _: () = unsafe { msg_send![AnyClass::get(c"CATransaction").unwrap(), flush] };
    let superlayer: *mut AnyObject = unsafe { msg_send![c_layer, superlayer] };
    assert_eq!(superlayer, root, "容器的 layer 和 Metal 层是兄弟");
    assert_eq!(z(c_layer), -1.0);
    assert!(z(c_layer) < z(metal), "压在 Metal 层下面");

    // 按住不拖窗口（按住 tab 拖动是重排）。普通的 layer-backed view 默认是 YES
    assert!(view.mouseDownCanMoveWindow());
    assert!(!container.mouseDownCanMoveWindow());

    // 点击穿过容器，落到 WinitView 自己
    let inside = NSPoint::new(100.0, 100.0);
    let hit = |v: &NSView, p| -> *mut NSView { unsafe { msg_send![v, hitTest: p] } };
    assert!(hit(&container, inside).is_null());

    let side = Rect {
        x: 0.0,
        y: 0.0,
        w: 220.0,
        h: 600.0,
    };
    let shown = backdrop.set(true, Some(side));
    assert_eq!(shown, glass_available());
    assert!(!container.isHidden());
    let subs = container.subviews();
    let blur = subs
        .iter()
        .find(|v| v.isKindOfClass(NSVisualEffectView::class()))
        .expect("模糊视图");
    assert!(!blur.isHidden());
    assert_eq!(blur.frame(), container.bounds());
    assert_eq!(&*subs.objectAtIndex(0), &*blur, "模糊在玻璃下面");
    assert!(!blur.mouseDownCanMoveWindow());
    if glass_available() {
        let glass = subs.objectAtIndex(1);
        assert_eq!(
            glass.frame(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(220.0, 600.0))
        );
        assert!(container.isFlipped(), "矩形按左上角为原点");
        assert!(!glass.mouseDownCanMoveWindow());
        // 玻璃上也不吃点击
        assert_eq!(
            hit(&view, NSPoint::new(10.0, 10.0)),
            Retained::as_ptr(&view) as *mut NSView
        );
        // 侧栏挪到右边、拖宽
        backdrop.set(
            false,
            Some(Rect {
                x: 500.0,
                y: 0.0,
                w: 300.0,
                h: 600.0,
            }),
        );
        assert_eq!(glass.frame().origin.x, 500.0);
        assert_eq!(glass.frame().size.width, 300.0);
        assert!(!glass.isHidden());
        assert!(blur.isHidden());
        assert!(!container.isHidden());
        assert_eq!(container.subviews().len(), 2, "不重复建");
    }
    assert_eq!(hit(&view, inside), Retained::as_ptr(&view) as *mut NSView);

    assert!(!backdrop.set(false, None));
    assert!(container.isHidden());

    drop(backdrop);
    assert_eq!(view.subviews().len(), 0, "drop 时移走");
    // 不弹窗、不抢焦点：窗口从头到尾没显示、没成为 key，app 没被激活
    assert!(!window.isVisible());
    assert!(!window.isKeyWindow());
    assert!(!app.isActive());
    println!(
        "macos_backdrop: ok (glass available: {})",
        glass_available()
    );
}

#[cfg(not(target_os = "macos"))]
fn main() {}
