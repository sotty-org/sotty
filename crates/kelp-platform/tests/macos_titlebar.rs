//! 用不显示的 NSWindow 检查 `titlebar_metrics`，以及透明标题栏区域的点击会进内容视图
//! （`docs/design/kelp-shell.md` §2.2、§7）。
//!
//! 约束（设计文档 §7，改这个测试时都要遵守）：拿到 NSApplication 后立刻把 activationPolicy
//! 设成 Prohibited；绝不 orderFront、makeKey、activate，并断言窗口始终不可见；
//! AppKit 要在主线程上用，所以自己写 main（harness = false），只在 macOS 下编译。

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use kelp_platform::TitlebarMetrics;
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSResponder, NSView,
        NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
    };
    use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize};

    define_class!(
        // SAFETY: NSView 没有子类化要求；FlippedView 不实现 Drop。
        #[unsafe(super(NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "KelpTestFlippedView"]
        /// 和 winit 的视图一样 isFlipped 为 true，生产环境走的是这个分支。
        struct FlippedView;

        impl FlippedView {
            #[unsafe(method(isFlipped))]
            fn is_flipped(&self) -> bool {
                true
            }
        }
    );

    define_class!(
        // SAFETY: NSView 没有子类化要求；PlainView 不实现 Drop。
        #[unsafe(super(NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "KelpTestPlainView"]
        /// 和 winit 的视图一样不覆盖 isOpaque 和 mouseDownCanMoveWindow。
        struct PlainView;
    );

    define_class!(
        // SAFETY: NSView 没有子类化要求；MovableView 不实现 Drop。
        #[unsafe(super(NSView, NSResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "KelpTestMovableView"]
        /// 自己实现了 mouseDownCanMoveWindow 并返回 YES，模拟以后的 winit 这样做。
        struct MovableView;

        impl MovableView {
            #[unsafe(method(mouseDownCanMoveWindow))]
            fn can_move(&self) -> bool {
                true
            }
        }
    );

    /// 和 kelp-app 一样的窗口：winit 的透明标题栏加铺满内容。`fullsize` 为 false 时是标准标题栏。
    fn hidden_window(mtm: MainThreadMarker, fullsize: bool) -> Retained<NSWindow> {
        let mut mask = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        if fullsize {
            mask |= NSWindowStyleMask::FullSizeContentView;
        }
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1000.0, 640.0));
        // SAFETY: 标准的指定初始化方法，参数都合法。
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                mask,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: 窗口由 Retained 持有，关闭时不能让 AppKit 再释放一次。
        unsafe { window.setReleasedWhenClosed(false) };
        if fullsize {
            window.setTitlebarAppearsTransparent(true);
            window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        }
        window
    }

    fn content(window: &NSWindow) -> Retained<NSView> {
        window.contentView().expect("content view")
    }

    fn view_ptr(view: &NSView) -> NonNull<c_void> {
        NonNull::from(view).cast()
    }

    fn check_fullsize(mtm: MainThreadMarker) {
        let window = hidden_window(mtm, true);
        let view = content(&window);
        // SAFETY: view 活着，由 window 持有。
        let m = unsafe { kelp_platform::titlebar_metrics(view_ptr(&view)) }.expect("metrics");

        let frame = window.frame();
        let layout = window.contentLayoutRect();
        let expected = frame.size.height - (layout.origin.y + layout.size.height);
        assert!(m.height > 0.0, "titlebar height {m:?}");
        assert!((m.height - expected).abs() < 0.5, "{m:?} vs {expected}");

        let b = m.buttons.expect("traffic lights overlap the content");
        assert!(b.x > 0.0 && b.y > 0.0, "{b:?}");
        assert!(b.y + b.h <= m.height, "buttons inside the titlebar: {b:?}");
        let center = b.y + b.h / 2.0;
        assert!(
            (center - m.height / 2.0).abs() <= 1.0,
            "buttons vertically centered: {b:?} in {}",
            m.height
        );
        println!(
            "fullsize: titlebar {:.1}, buttons x {:.1}..{:.1}",
            m.height,
            b.x,
            b.x + b.w
        );

        // 标题栏空白处的点击要进内容视图，拖动和双击才归 Kelp 处理（设计文档 §2.4）。
        // SAFETY: 只在主线程上读视图层级。
        let theme_frame = unsafe { view.superview() }.expect("theme frame");
        let p = NSPoint::new(400.0, frame.size.height - m.height / 2.0);
        let hit = theme_frame.hitTest(p).expect("hit something");
        assert!(
            std::ptr::eq(&*hit, &*view),
            "titlebar click went to {}",
            hit.class().name().to_string_lossy()
        );

        assert!(!window.isVisible());
        window.close();
    }

    fn metrics(window: &NSWindow) -> TitlebarMetrics {
        let view = content(window);
        // SAFETY: view 活着，由 window 持有。
        unsafe { kelp_platform::titlebar_metrics(view_ptr(&view)) }.expect("metrics")
    }

    /// 内容视图换成翻转的视图（原点在左上角），读到的几何要和不翻转时一样。
    fn check_flipped(mtm: MainThreadMarker) {
        let plain = hidden_window(mtm, true);
        let expected = metrics(&plain);

        let window = hidden_window(mtm, true);
        let frame = content(&window).frame();
        // SAFETY: initWithFrame: 是 NSView 的指定初始化方法。
        let flipped: Retained<FlippedView> =
            unsafe { msg_send![FlippedView::alloc(mtm), initWithFrame: frame] };
        window.setContentView(Some(&flipped));
        let view = content(&window);
        assert!(view.isFlipped());
        assert!(std::ptr::eq(&*view, &**flipped));

        let m = metrics(&window);
        assert_eq!(m, expected, "flipped view must match the unflipped one");
        assert!(m.height > 0.0 && m.buttons.is_some(), "{m:?}");
        assert!(!m.fullscreen, "{m:?}");

        assert!(!window.isVisible() && !plain.isVisible());
        window.close();
        plain.close();
    }

    fn check_standard(mtm: MainThreadMarker) {
        let window = hidden_window(mtm, false);
        let view = content(&window);
        // SAFETY: view 活着，由 window 持有。
        let m = unsafe { kelp_platform::titlebar_metrics(view_ptr(&view)) }.expect("metrics");
        // 标准标题栏不压在内容上，不用让位。
        assert_eq!(m.height, 0.0, "{m:?}");
        assert_eq!(m.buttons, None, "{m:?}");
        assert!(!window.isVisible());
        window.close();
    }

    /// 按住内容视图拖动不能移动窗口（拖 tab 时窗口跟着走的缺陷）。窗口真的动不动只能手动
    /// 验证（设计文档 §7），这里检查决定它的属性。
    fn check_drag_by_content(mtm: MainThreadMarker) {
        let window = hidden_window(mtm, true);
        let frame = content(&window).frame();
        // SAFETY: initWithFrame: 是 NSView 的指定初始化方法。
        let plain: Retained<PlainView> =
            unsafe { msg_send![PlainView::alloc(mtm), initWithFrame: frame] };
        window.setContentView(Some(&plain));
        let view = content(&window);
        // 【事实】不透明为 NO 的视图默认可以拖动窗口，winit 的视图就是这样。
        assert!(!view.isOpaque());
        assert!(
            view.mouseDownCanMoveWindow(),
            "the default this fix relies on"
        );
        // SAFETY: view 活着，由 window 持有。
        unsafe { kelp_platform::keep_window_still_on_drag(view_ptr(&view)) }.expect("patched");
        assert!(!view.mouseDownCanMoveWindow());
        // 再调一次什么也不做；同一个类的新实例也生效；NSView 本身不受影响。
        unsafe { kelp_platform::keep_window_still_on_drag(view_ptr(&view)) }.expect("idempotent");
        let other: Retained<PlainView> =
            unsafe { msg_send![PlainView::alloc(mtm), initWithFrame: frame] };
        assert!(!other.mouseDownCanMoveWindow());
        let bare = NSView::new(mtm);
        assert!(bare.mouseDownCanMoveWindow(), "NSView itself is untouched");
        assert!(unsafe { kelp_platform::keep_window_still_on_drag(view_ptr(&bare)) }.is_err());
        // 窗口本身照样可以移动：空白处要靠 performWindowDragWithEvent: 拖。
        assert!(window.isMovable());
        // 类自己实现了这个方法并返回 YES：不覆盖，报错，app 会把它放进提示里。
        let movable: Retained<MovableView> =
            unsafe { msg_send![MovableView::alloc(mtm), initWithFrame: frame] };
        let err = unsafe { kelp_platform::keep_window_still_on_drag(view_ptr(&movable)) }
            .expect_err("a class that decides it itself is left alone");
        assert!(err.contains("KelpTestMovableView"), "{err}");
        assert!(movable.mouseDownCanMoveWindow());

        assert!(!window.isVisible());
        window.close();
    }

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("test must run on the main thread");
        let app = NSApplication::sharedApplication(mtm);
        // 不出 Dock 图标，也不会被激活。
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);

        check_fullsize(mtm);
        check_flipped(mtm);
        check_standard(mtm);
        check_drag_by_content(mtm);
        // 双击间隔读的是本机设置，只查范围。
        let interval = kelp_platform::double_click_interval();
        assert!(
            (0.1..=5.0).contains(&interval.as_secs_f64()),
            "{interval:?}"
        );
        println!("macos_titlebar: ok (double-click interval {interval:?})");
    }
}
