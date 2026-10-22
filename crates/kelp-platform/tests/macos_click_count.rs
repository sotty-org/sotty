//! winit 前端的连击次数（`current_click_count`）：winit 0.30.13 的 `MouseInput` 不带
//! `clickCount`，Kelp 在处理它时读 `NSApp.currentEvent`。这要求 winit 在 `mouseDown:` 里同步分发
//! `MouseInput`，这时的当前事件就是这次按下。这里确认这一点，也确认事件不是从 NSApp 的队列取出
//! 来的、键或位置和 winit 报的对不上时返回 None。
//!
//! 还确认 winit 处理器里进了嵌套的事件循环时的情况：嵌套期间的按下被 winit 推迟到处理器返回以后
//! 再分发，那时当前事件已经换了，靠键和位置的核对认出来。
//!
//! 合成的鼠标事件放进本进程 NSApp 的队列，取出来（成为 currentEvent）再直接交给视图的
//! `mouseDown:` 等（为什么跳过窗口的路由，见 `Ctx::deliver` 的注释），不经过系统事件队列，不会发到
//! 别的应用。右键的 buttonNumber 借 CGEvent 对象改（只建对象再换回 NSEvent，不 post）。窗口不显示，
//! activationPolicy 是 Prohibited，不激活。AppKit 要在主线程上用，所以自己写 main。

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
    use std::panic::AssertUnwindSafe;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use objc2::rc::Retained;
    use objc2::runtime::NSObject;
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView, NSWindow,
    };
    use objc2_core_graphics::{CGEvent, CGEventField};
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSObjectNSDelayedPerforming, NSPoint};
    use winit::application::ApplicationHandler;
    use winit::event::{ElementState, MouseButton, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::{Window, WindowId};

    thread_local! {
        static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
        static VIEW: Cell<Option<NonNull<c_void>>> = const { Cell::new(None) };
        /// 另一个不显示的窗口：它的按下不算这个窗口的。
        static OTHER: RefCell<Option<Window>> = const { RefCell::new(None) };
        /// 最近一次 `CursorMoved` 的位置，和 kelp-app 一样交给 `current_click_count` 核对。
        static CURSOR: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
        /// 每次 `MouseInput` 按下时读到的连击次数，按顺序。
        static GOT: RefCell<Vec<Option<u8>>> = const { RefCell::new(Vec::new()) };
        /// 下一次 `MouseInput` 按下时在处理器里面跑的事（模拟处理器里的嵌套事件循环）。
        static NESTED: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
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
            let ns_view = view_of(&window);
            VIEW.with(|v| v.set(Some(ns_view)));
            WINDOW.with(|w| *w.borrow_mut() = Some(window));
            let other = event_loop
                .create_window(Window::default_attributes().with_visible(false))
                .expect("other window");
            let other_view = view_of(&other);
            OTHER.with(|w| *w.borrow_mut() = Some(other));
            let mtm = MainThreadMarker::new().expect("main thread");
            stage(mtm, move || check(Rc::new(Ctx::new(ns_view, other_view))));
        }

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
            match event {
                WindowEvent::CursorMoved { position, .. } => {
                    CURSOR.with(|c| c.set(Some((position.x, position.y))));
                }
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button,
                    ..
                } => {
                    let view = VIEW.with(Cell::get).expect("view");
                    let number = match button {
                        MouseButton::Left => 0,
                        MouseButton::Right => 1,
                        other => panic!("{other:?}"),
                    };
                    let at = CURSOR.with(Cell::get).expect("CursorMoved comes first");
                    // SAFETY: 视图属于 WINDOW 里的窗口，进程结束前不销毁。
                    let count = unsafe { kelp_platform::current_click_count(view, number, at) };
                    GOT.with(|g| g.borrow_mut().push(count));
                    if let Some(nested) = NESTED.with(|n| n.borrow_mut().take()) {
                        nested();
                    }
                }
                _ => {}
            }
        }
    }

    fn view_of(window: &Window) -> NonNull<c_void> {
        let RawWindowHandle::AppKit(handle) = window.window_handle().expect("handle").as_raw()
        else {
            panic!("not an AppKit window");
        };
        handle.ns_view
    }

    /// 测试用到的视图、窗口和合成事件的办法。
    struct Ctx {
        mtm: MainThreadMarker,
        ns_view: NonNull<c_void>,
        view: Retained<NSView>,
        window: Retained<NSWindow>,
        other_view: NonNull<c_void>,
        other: Retained<NSView>,
    }

    /// 视图里的两个点：P 在中间，Q 在它右边 30 pt。
    #[derive(Clone, Copy)]
    enum At {
        P,
        Q,
    }

    impl Ctx {
        fn new(ns_view: NonNull<c_void>, other_view: NonNull<c_void>) -> Ctx {
            let mtm = MainThreadMarker::new().expect("main thread");
            // SAFETY: 两个视图都还活着（窗口在 WINDOW、OTHER 里）。
            let view: Retained<NSView> =
                unsafe { Retained::retain(ns_view.cast::<NSView>().as_ptr()) }.expect("view");
            // SAFETY: 同上。
            let other: Retained<NSView> =
                unsafe { Retained::retain(other_view.cast::<NSView>().as_ptr()) }.expect("view");
            let window = view.window().expect("window");
            assert!(!window.isVisible(), "the window must stay hidden");
            assert!(
                !other.window().expect("other window").isVisible(),
                "the other window must stay hidden"
            );
            Ctx {
                mtm,
                ns_view,
                view,
                window,
                other_view,
                other,
            }
        }

        /// 点在窗口坐标里的位置。
        fn location(&self, at: At) -> NSPoint {
            let b = self.view.bounds();
            let dx = match at {
                At::P => 0.0,
                At::Q => 30.0,
            };
            let center = NSPoint::new(b.size.width / 2.0 + dx, b.size.height / 2.0);
            self.view.convertPoint_toView(center, None)
        }

        /// 点在 `view` 里的物理像素，和 winit 的 `CursorMoved` 算法一样。
        fn px(&self, view: &NSView, at: At) -> (f64, f64) {
            let p = view.convertPoint_fromView(self.location(at), None);
            let scale = view.window().expect("window").backingScaleFactor();
            (p.x * scale, p.y * scale)
        }

        /// `window_number` 那个窗口里的鼠标事件。右键的 buttonNumber 设成 1，和真的右键一样
        /// （`mouseEventWithType` 合成的都是 0，winit 会按它报成左键）。
        fn event(
            &self,
            window_number: isize,
            kind: NSEventType,
            at: At,
            clicks: isize,
        ) -> Retained<NSEvent> {
            let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind,
                self.location(at),
                NSEventModifierFlags::empty(),
                0.0,
                window_number,
                None,
                0,
                clicks,
                1.0,
            )
            .expect("mouse event");
            if !matches!(
                kind,
                NSEventType::RightMouseDown | NSEventType::RightMouseUp
            ) {
                return event;
            }
            // 只建 CGEvent 对象改一个字段，再换回 NSEvent；不 post，不经过系统。
            let cg: Retained<CGEvent> = event.CGEvent().expect("CGEvent");
            CGEvent::set_integer_value_field(Some(&cg), CGEventField::MouseEventButtonNumber, 1);
            let right = NSEvent::eventWithCGEvent(&cg).expect("NSEvent from CGEvent");
            assert_eq!(right.buttonNumber(), 1);
            assert_eq!(right.clickCount(), clicks);
            assert_eq!(right.r#type(), kind);
            right
        }

        /// 放进 NSApp 的队列再取出来，取出来的就是 currentEvent。
        fn dequeue(&self, event: &NSEvent) -> Retained<NSEvent> {
            let app = NSApplication::sharedApplication(self.mtm);
            app.postEvent_atStart(event, true);
            let got = app
                .nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&NSDate::distantPast()),
                    // SAFETY: AppKit 导出的常量。
                    unsafe { NSDefaultRunLoopMode },
                    true,
                )
                .expect("posted event comes back");
            assert_eq!(
                got.r#type(),
                event.r#type(),
                "the posted event is the one dequeued"
            );
            got
        }

        /// 和真实派发一样从 NSApp 的队列取出来，这时它就是 currentEvent；再交给视图的
        /// mouseDown: / mouseUp: 等，也就是窗口最后做的那一步。【实测】不显示的窗口经 NSApp 或
        /// 窗口的 sendEvent: 都收不到鼠标事件（事件的 window 就是这个窗口），所以跳过路由，直接
        /// 交给视图。路由本身不换 currentEvent（【推断】，currentEvent 是从队列取出的那个事件）。
        fn deliver(&self, kind: NSEventType, at: At, clicks: isize) {
            let event = self.dequeue(&self.event(self.window.windowNumber(), kind, at, clicks));
            assert!(event.window(self.mtm).as_deref() == Some(&*self.window));
            let view = &*self.view;
            // SAFETY: 这几个方法都接一个 NSEvent。
            let _: () = unsafe {
                match kind {
                    NSEventType::LeftMouseDown => msg_send![view, mouseDown: &*event],
                    NSEventType::LeftMouseUp => msg_send![view, mouseUp: &*event],
                    NSEventType::RightMouseDown => msg_send![view, rightMouseDown: &*event],
                    NSEventType::RightMouseUp => msg_send![view, rightMouseUp: &*event],
                    _ => unreachable!("{kind:?}"),
                }
            };
        }
    }

    fn check(ctx: Rc<Ctx>) {
        // 不在鼠标事件里：没有可读的次数。
        let p = ctx.px(&ctx.view, At::P);
        // SAFETY: 视图还活着。
        assert_eq!(
            unsafe { kelp_platform::current_click_count(ctx.ns_view, 0, p) },
            None
        );

        ctx.deliver(NSEventType::LeftMouseDown, At::P, 1);
        ctx.deliver(NSEventType::LeftMouseUp, At::P, 1);
        ctx.deliver(NSEventType::LeftMouseDown, At::P, 2);
        ctx.deliver(NSEventType::LeftMouseUp, At::P, 2);
        ctx.deliver(NSEventType::RightMouseDown, At::P, 2);
        ctx.deliver(NSEventType::RightMouseUp, At::P, 2);
        ctx.deliver(NSEventType::LeftMouseDown, At::P, 3);
        ctx.deliver(NSEventType::LeftMouseUp, At::P, 3);
        // 不从 NSApp 的队列取，直接交给视图（比如别的代码合成的调用）：当前事件还是上一个松开，
        // 读不到次数。
        let number = ctx.window.windowNumber();
        let direct = ctx.event(number, NSEventType::LeftMouseDown, At::P, 2);
        // SAFETY: mouseDown: 接一个 NSEvent。
        unsafe {
            let _: () = msg_send![&*ctx.view, mouseDown: &*direct];
            let _: () = msg_send![&*ctx.view, mouseUp: &*ctx.event(number, NSEventType::LeftMouseUp, At::P, 2)];
        }
        let got = GOT.with(|g| g.take());
        assert_eq!(got, [Some(1), Some(2), Some(2), Some(3), None]);

        // 当前事件是这个窗口在 P 的左键按下：键和位置都要对上。
        ctx.dequeue(&ctx.event(number, NSEventType::LeftMouseDown, At::P, 2));
        let q = ctx.px(&ctx.view, At::Q);
        // SAFETY: 视图还活着。
        unsafe {
            assert_eq!(
                kelp_platform::current_click_count(ctx.ns_view, 0, p),
                Some(2)
            );
            assert_eq!(kelp_platform::current_click_count(ctx.ns_view, 1, p), None);
            assert_eq!(kelp_platform::current_click_count(ctx.ns_view, 0, q), None);
        }

        // 当前事件是另一个窗口的按下：这个窗口读不到，那个窗口读得到（确认事件真的属于它）。
        let other_window = ctx.other.window().expect("other window");
        let event = ctx.dequeue(&ctx.event(
            other_window.windowNumber(),
            NSEventType::LeftMouseDown,
            At::P,
            2,
        ));
        assert!(event.window(ctx.mtm).as_deref() == Some(&*other_window));
        let other_p = ctx.px(&ctx.other, At::P);
        // SAFETY: 两个视图都还活着。
        unsafe {
            assert_eq!(kelp_platform::current_click_count(ctx.ns_view, 0, p), None);
            assert_eq!(
                kelp_platform::current_click_count(ctx.other_view, 0, other_p),
                Some(2)
            );
        }

        nested(ctx, NESTED_CASES.to_vec());
    }

    type Step = (NSEventType, At, isize);
    /// 用例名、嵌套投递的事件、推迟的按下读到的次数。
    type Case = (&'static str, &'static [Step], &'static [Option<u8>]);

    /// 处理器里嵌套投递的事件（第一个是触发这次嵌套的那下按下的松开），和这几下按下推迟分发时
    /// 读到的次数。推迟的按下执行时，当前事件是嵌套期间最后取出的那个。
    const NESTED_CASES: [Case; 4] = {
        const DOWN: NSEventType = NSEventType::LeftMouseDown;
        const UP: NSEventType = NSEventType::LeftMouseUp;
        const RIGHT: NSEventType = NSEventType::RightMouseDown;
        [
            // 嵌套以松开结尾：当前事件不是按下，都读不到。
            (
                "ends with a release",
                &[
                    (UP, At::P, 1),
                    (DOWN, At::P, 1),
                    (UP, At::P, 1),
                    (DOWN, At::P, 2),
                    (UP, At::P, 2),
                ],
                &[None, None],
            ),
            // 别处的一下新单击：第一下的位置对不上。
            (
                "a later press elsewhere",
                &[
                    (UP, At::P, 1),
                    (DOWN, At::P, 1),
                    (UP, At::P, 1),
                    (DOWN, At::Q, 1),
                ],
                &[None, Some(1)],
            ),
            // 同一处的右键：第一下的键对不上。
            (
                "a later right press",
                &[
                    (UP, At::P, 1),
                    (DOWN, At::P, 1),
                    (UP, At::P, 1),
                    (RIGHT, At::P, 1),
                ],
                &[None, Some(1)],
            ),
            // 已知局限：同一处同一个键的连击，第一下读到第二下的次数。两下本来就在连击，Session
            // 选词的结果和真双击一样。
            (
                "a double click in place",
                &[
                    (UP, At::P, 1),
                    (DOWN, At::P, 1),
                    (UP, At::P, 1),
                    (DOWN, At::P, 2),
                ],
                &[Some(2), Some(2)],
            ),
        ]
    };

    /// 一个一个跑嵌套用例：在 P 按下左键，处理器里嵌套投递事件；等 winit 推迟的事件分发完
    /// （下一轮 run loop）再核对。
    fn nested(ctx: Rc<Ctx>, mut cases: Vec<Case>) {
        if cases.is_empty() {
            println!("macos_click_count: ok");
            std::process::exit(0);
        }
        let (name, steps, want) = cases.remove(0);
        let inner = ctx.clone();
        NESTED.with(|n| {
            *n.borrow_mut() = Some(Box::new(move || {
                for &(kind, at, clicks) in steps {
                    inner.deliver(kind, at, clicks);
                }
            }));
        });
        ctx.deliver(NSEventType::LeftMouseDown, At::P, 1);
        assert_eq!(GOT.with(|g| g.take()), [Some(1)], "{name}: the trigger");
        let mtm = ctx.mtm;
        stage(mtm, move || {
            assert_eq!(GOT.with(|g| g.take()), want, "{name}");
            nested(ctx, cases);
        });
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

    /// 事件循环转起来以后、在 winit 的事件处理之外调 `f`；`f` panic 时以失败退出。
    fn stage(mtm: MainThreadMarker, f: impl FnOnce() + 'static) {
        let f = move || {
            if std::panic::catch_unwind(AssertUnwindSafe(f)).is_err() {
                std::process::exit(1);
            }
        };
        let this = Later::alloc(mtm).set_ivars(LaterIvars {
            run: RefCell::new(Some(Box::new(f))),
        });
        // SAFETY: NSObject 的 init。
        let this: Retained<Later> = unsafe { msg_send![super(this), init] };
        // SAFETY: run 不带参数，`withObject:` 传 nil。
        unsafe { this.performSelector_withObject_afterDelay(sel!(run), None, 0.0) };
    }
}
