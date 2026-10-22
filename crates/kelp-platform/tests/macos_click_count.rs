//! winit 前端的连击次数（`current_click_count`）：winit 0.30.13 的 `MouseInput` 不带
//! `clickCount`，Kelp 在处理它时读 `NSApp.currentEvent`。这要求 winit 在 `mouseDown:` 里同步分发
//! `MouseInput`，这时的当前事件就是这次按下。这里确认这一点，也确认事件不是从 NSApp 的队列取出
//! 来的时候返回 None。
//!
//! 合成的鼠标事件放进本进程 NSApp 的队列，取出来（成为 currentEvent）再直接交给视图的
//! `mouseDown:` 等（为什么跳过窗口的路由，见 `check` 里的注释），不经过系统事件队列，不会发到别的
//! 应用。窗口不显示，activationPolicy 是 Prohibited，不激活。AppKit 要在主线程上用，所以自己写 main。

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::{Cell, RefCell};
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use objc2::rc::Retained;
    use objc2::runtime::NSObject;
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView,
    };
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSObjectNSDelayedPerforming, NSPoint};
    use winit::application::ApplicationHandler;
    use winit::event::{ElementState, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::{Window, WindowId};

    thread_local! {
        static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
        static VIEW: Cell<Option<NonNull<c_void>>> = const { Cell::new(None) };
        /// 另一个不显示的窗口：它的按下不算这个窗口的。
        static OTHER: RefCell<Option<Window>> = const { RefCell::new(None) };
        /// 每次 `MouseInput` 按下时读到的连击次数，按顺序。
        static GOT: RefCell<Vec<Option<u8>>> = const { RefCell::new(Vec::new()) };
    }

    pub fn run() {
        let mut builder = EventLoop::builder();
        builder
            .with_activation_policy(ActivationPolicy::Prohibited)
            .with_activate_ignoring_other_apps(false)
            .with_default_menu(false);
        let event_loop = builder.build().expect("event loop");
        event_loop.run_app(&mut App).expect("run_app");
    }

    struct App;

    impl ApplicationHandler for App {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if WINDOW.with(|w| w.borrow().is_some()) {
                return;
            }
            let window = event_loop
                .create_window(Window::default_attributes().with_visible(false))
                .expect("window");
            let RawWindowHandle::AppKit(handle) = window.window_handle().expect("handle").as_raw()
            else {
                panic!("not an AppKit window");
            };
            let ns_view: NonNull<c_void> = handle.ns_view;
            VIEW.with(|v| v.set(Some(ns_view)));
            WINDOW.with(|w| *w.borrow_mut() = Some(window));
            let other = event_loop
                .create_window(Window::default_attributes().with_visible(false))
                .expect("other window");
            let RawWindowHandle::AppKit(handle) = other.window_handle().expect("handle").as_raw()
            else {
                panic!("not an AppKit window");
            };
            let other_view: NonNull<c_void> = handle.ns_view;
            OTHER.with(|w| *w.borrow_mut() = Some(other));
            let mtm = MainThreadMarker::new().expect("main thread");
            later(mtm, move || {
                let ok = std::panic::catch_unwind(|| check(ns_view, other_view)).is_ok();
                std::process::exit(if ok { 0 } else { 1 });
            });
        }

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
            // 只记次数：合成的右键事件 buttonNumber 是 0，winit 按它报成 Left。
            if let WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } = event
            {
                let view = VIEW.with(Cell::get).expect("view");
                // SAFETY: 视图属于 WINDOW 里的窗口，进程结束前不销毁。
                let count = unsafe { kelp_platform::current_click_count(view) };
                GOT.with(|g| g.borrow_mut().push(count));
            }
        }
    }

    fn check(ns_view: NonNull<c_void>, other_view: NonNull<c_void>) {
        let mtm = MainThreadMarker::new().expect("main thread");
        // SAFETY: 视图还活着（窗口在 WINDOW 里）。
        let view: Retained<NSView> =
            unsafe { Retained::retain(ns_view.cast::<NSView>().as_ptr()) }.expect("view");
        let window = view.window().expect("window");
        assert!(!window.isVisible(), "the window must stay hidden");
        let app = NSApplication::sharedApplication(mtm);

        // 不在鼠标事件里：没有可读的次数。
        // SAFETY: 同上。
        assert_eq!(unsafe { kelp_platform::current_click_count(ns_view) }, None);

        let bounds = view.bounds();
        let center = NSPoint::new(bounds.size.width / 2.0, bounds.size.height / 2.0);
        let location = view.convertPoint_toView(center, None);
        let mouse_in = |number: isize, kind: NSEventType, clicks: isize| {
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind,
                location,
                NSEventModifierFlags::empty(),
                0.0,
                number,
                None,
                0,
                clicks,
                1.0,
            )
            .expect("mouse event")
        };
        let mouse =
            |kind: NSEventType, clicks: isize| mouse_in(window.windowNumber(), kind, clicks);
        // 放进 NSApp 的队列再取出来，取出来的就是 currentEvent。
        let dequeue = |event: &NSEvent| {
            app.postEvent_atStart(event, true);
            app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&NSDate::distantPast()),
                // SAFETY: AppKit 导出的常量。
                unsafe { NSDefaultRunLoopMode },
                true,
            )
            .expect("posted event comes back")
        };
        // 和真实派发一样从 NSApp 的队列取出来，这时它就是 currentEvent；再交给视图的
        // mouseDown: / mouseUp: 等，也就是窗口最后做的那一步。【实测】不显示的窗口经 NSApp 或
        // 窗口的 sendEvent: 都收不到鼠标事件（事件的 window 就是这个窗口），所以跳过路由，直接
        // 交给视图。路由本身不换 currentEvent（【推断】，currentEvent 是从队列取出的那个事件）。
        let deliver = |kind: NSEventType, clicks: isize| {
            let event = dequeue(&mouse(kind, clicks));
            assert_eq!(event.r#type(), kind, "the posted event is the one dequeued");
            assert!(event.window(mtm).as_deref() == Some(&*window));
            // SAFETY: 这几个方法都接一个 NSEvent。
            let _: () = unsafe {
                match kind {
                    NSEventType::LeftMouseDown => msg_send![&*view, mouseDown: &*event],
                    NSEventType::LeftMouseUp => msg_send![&*view, mouseUp: &*event],
                    NSEventType::RightMouseDown => msg_send![&*view, rightMouseDown: &*event],
                    NSEventType::RightMouseUp => msg_send![&*view, rightMouseUp: &*event],
                    _ => unreachable!("{kind:?}"),
                }
            };
        };
        deliver(NSEventType::LeftMouseDown, 1);
        deliver(NSEventType::LeftMouseUp, 1);
        deliver(NSEventType::LeftMouseDown, 2);
        deliver(NSEventType::LeftMouseUp, 2);
        deliver(NSEventType::RightMouseDown, 2);
        deliver(NSEventType::RightMouseUp, 2);
        deliver(NSEventType::LeftMouseDown, 3);
        deliver(NSEventType::LeftMouseUp, 3);
        // 不从 NSApp 的队列取，直接交给视图（比如别的代码合成的调用）：当前事件还是上一个松开，
        // 读不到次数。
        let direct = mouse(NSEventType::LeftMouseDown, 2);
        // SAFETY: mouseDown: 接一个 NSEvent。
        unsafe {
            let _: () = msg_send![&*view, mouseDown: &*direct];
            let _: () = msg_send![&*view, mouseUp: &*mouse(NSEventType::LeftMouseUp, 2)];
        }

        // 当前事件是另一个窗口的按下：这个窗口读不到，那个窗口读得到（确认事件真的属于它）。
        // SAFETY: 视图还活着（窗口在 OTHER 里）。
        let other: Retained<NSView> =
            unsafe { Retained::retain(other_view.cast::<NSView>().as_ptr()) }.expect("view");
        let other_window = other.window().expect("other window");
        assert!(
            !other_window.isVisible(),
            "the other window must stay hidden"
        );
        let event = dequeue(&mouse_in(
            other_window.windowNumber(),
            NSEventType::LeftMouseDown,
            2,
        ));
        assert!(event.window(mtm).as_deref() == Some(&*other_window));
        // SAFETY: 两个视图都还活着。
        unsafe {
            assert_eq!(kelp_platform::current_click_count(ns_view), None);
            assert_eq!(kelp_platform::current_click_count(other_view), Some(2));
        }

        let got = GOT.with(|g| g.take());
        assert_eq!(got, [Some(1), Some(2), Some(2), Some(3), None]);
        println!("macos_click_count: ok");
    }

    struct LaterIvars {
        run: RefCell<Option<Box<dyn FnOnce()>>>,
    }

    define_class!(
        // SAFETY: NSObject 没有子类化要求；Later 不实现 Drop。
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "KelpTestClickCountLater"]
        #[ivars = LaterIvars]
        struct Later;

        impl Later {
            #[unsafe(method(run))]
            fn run(&self) {
                if let Some(f) = self.ivars().run.borrow_mut().take() {
                    f();
                }
            }
        }
    );

    /// 事件循环转起来以后、在 winit 的事件处理之外调 `f`。
    fn later(mtm: MainThreadMarker, f: impl FnOnce() + 'static) {
        let this = Later::alloc(mtm).set_ivars(LaterIvars {
            run: RefCell::new(Some(Box::new(f))),
        });
        // SAFETY: NSObject 的 init。
        let this: Retained<Later> = unsafe { msg_send![super(this), init] };
        // SAFETY: run 不带参数，`withObject:` 传 nil。
        unsafe { this.performSelector_withObject_afterDelay(sel!(run), None, 0.0) };
    }
}
