//! 输入法提交（`docs/research/app-shell-architecture.md` §1.4）：winit 0.30.13 的视图只在有
//! marked text 时才把 `insertText:` 当成提交，`extend_view` 换上的子类补上另外两种情况。
//!
//! - 不经组字的提交：字符检视器、听写在 keyDown 外面调，拼音的中文标点在 keyDown 里面调，
//!   文字和按键的字符不同；
//! - 组字后在 keyDown 外面提交（鼠标点候选词）之后，下一个键不能被吞。
//!
//! 合成调用直接交给自己进程里的视图，不经过系统事件队列，不会发到别的应用。窗口不显示，
//! activationPolicy 是 Prohibited，不激活。合成调用走不到真的输入法，真实输入法的验证见
//! 文档里的手动步骤。AppKit 要在主线程上用，所以自己写 main。

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObject};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSEvent, NSEventModifierFlags, NSEventType, NSPasteboardTypeString, NSView,
    };
    use objc2_foundation::{
        NSAttributedString, NSNotFound, NSObjectNSDelayedPerforming, NSPoint, NSRange, NSString,
        NSUInteger,
    };
    use winit::application::ApplicationHandler;
    use winit::event::{ElementState, Ime, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, EventLoop};
    use winit::keyboard::Key;
    use winit::platform::macos::{
        ActivationPolicy, EventLoopBuilderExtMacOS, OptionAsAlt, WindowExtMacOS,
    };
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::{Window, WindowId};

    /// 左 Option 的设备位（`NX_DEVICELALTKEYMASK`），winit 用它区分左右 Option。
    const LEFT_OPTION: NSUInteger = 0x20;
    /// 右 Option 的设备位（`NX_DEVICERALTKEYMASK`）。
    const RIGHT_OPTION: NSUInteger = 0x40;

    thread_local! {
        static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
        /// 收到的按键、非空的预编辑和提交，按顺序。空的预编辑不记：winit 每次提交前后都会发。
        static GOT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    struct Content;

    impl kelp_platform::ViewContent for Content {
        fn visible_text(&self) -> String {
            String::new()
        }
        fn selection_text(&self) -> Option<String> {
            None
        }
        // 和 selection_text 故意不一致：用来确认 Services 只问 has_selection。
        fn has_selection(&self) -> bool {
            true
        }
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
            // 和 kelp-app 一样：开输入法，左 Option 当 Alt。
            window.set_ime_allowed(true);
            window.set_option_as_alt(OptionAsAlt::OnlyLeft);
            let RawWindowHandle::AppKit(handle) = window.window_handle().expect("handle").as_raw()
            else {
                panic!("not an AppKit window");
            };
            let ns_view: NonNull<c_void> = handle.ns_view;
            // SAFETY: 视图属于上面的窗口，窗口一直留在 WINDOW 里，进程结束前不销毁。
            unsafe { kelp_platform::extend_view(ns_view, Rc::new(Content)) }.expect("extend");
            WINDOW.with(|w| *w.borrow_mut() = Some(window));
            let mtm = MainThreadMarker::new().expect("main thread");
            later(mtm, move || {
                let ok = std::panic::catch_unwind(|| check(ns_view)).is_ok();
                std::process::exit(if ok { 0 } else { 1 });
            });
        }

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
            let line = match event {
                WindowEvent::KeyboardInput { event, .. }
                    if event.state == ElementState::Pressed =>
                {
                    let key = match &event.logical_key {
                        Key::Character(c) => c.to_string(),
                        other => format!("{other:?}"),
                    };
                    format!("key {key}")
                }
                WindowEvent::Ime(Ime::Preedit(text, _)) if !text.is_empty() => {
                    format!("preedit {text:?}")
                }
                WindowEvent::Ime(Ime::Commit(text)) => format!("commit {text}"),
                _ => return,
            };
            GOT.with(|g| g.borrow_mut().push(line));
        }
    }

    fn check(ns_view: NonNull<c_void>) {
        // SAFETY: 视图还活着（窗口在 WINDOW 里）。
        let view: Retained<NSView> =
            unsafe { Retained::retain(ns_view.cast::<NSView>().as_ptr()) }.expect("view");
        let window = view.window().expect("window");
        assert!(!window.isVisible(), "the window must stay hidden");
        window.makeFirstResponder(Some(&view));

        let step = |what: &str, f: &dyn Fn(), want: &[&str]| {
            GOT.with(|g| g.borrow_mut().clear());
            f();
            let got = GOT.with(|g| g.take());
            assert_eq!(got, want, "{what}");
            // SAFETY: NSTextInputClient 的方法，winit 的视图实现了它。
            let marked: Bool = unsafe { msg_send![&*view, hasMarkedText] };
            assert!(!marked.as_bool(), "{what}: marked text left behind");
        };
        let key = |chars: &str, ignoring: &str, flags: NSUInteger, code: u16| {
            let event = key_event(&view, chars, ignoring, flags, code);
            // SAFETY: keyDown: 接一个 NSEvent。
            unsafe {
                let _: () = msg_send![&*view, keyDown: &*event];
            }
        };
        let a = || key("a", "a", 0, 0);
        let insert = |text: &AnyObject| {
            // SAFETY: NSTextInputClient 的 insertText:replacementRange:，参数是 NSString 或
            // NSAttributedString。
            unsafe {
                let _: () = msg_send![&*view, insertText: text, replacementRange: not_found()];
            }
        };

        step("plain key", &a, &["key a"]);

        // 字符检视器、听写：没有组字，在 keyDown 外面提交。修补先把文字设成预编辑再提交。
        let stop = NSString::from_str("。");
        step(
            "insert without marked text",
            &|| insert(&stop),
            &["preedit \"。\"", "commit 。"],
        );
        step("key after insert", &a, &["key a"]);

        // 字符检视器插入 emoji 时给的是 NSAttributedString。
        let emoji = NSAttributedString::from_nsstring(&NSString::from_str("😀"));
        step(
            "insert attributed",
            &|| insert(&emoji),
            &["preedit \"😀\"", "commit 😀"],
        );
        step("key after attributed", &a, &["key a"]);

        // 鼠标点候选词：组字后在 keyDown 外面提交，下一个键不能被吞。
        let marked = NSString::from_str("zhong");
        let commit = NSString::from_str("中");
        step(
            "commit after marked text",
            &|| {
                // SAFETY: NSTextInputClient 的 setMarkedText:selectedRange:replacementRange:。
                unsafe {
                    let _: () = msg_send![&*view, setMarkedText: &*marked, selectedRange: NSRange::new(5, 0), replacementRange: not_found()];
                }
                insert(&commit);
            },
            &["preedit \"zhong\"", "commit 中"],
        );
        step("key after candidate click", &a, &["key a"]);

        // 控制字符不是文字，winit 不提交；修补也不能把它设成预编辑。
        let tab = NSString::from_str("\t");
        step("insert control", &|| insert(&tab), &[]);
        step("key after control", &a, &["key a"]);

        // 左 Option 当 Alt：winit 把事件换成不带 Option 的字符再交给输入法，插入的文字和
        // 原事件的字符不同，但仍是按键本身，不能变成提交。
        let option = NSEventModifierFlags::Option.0;
        step(
            "left option as alt",
            &|| key("å", "a", option | LEFT_OPTION, 0),
            &["key a"],
        );
        // 右 Option 留给系统输入特殊字符。
        step(
            "right option",
            &|| key("å", "a", option | RIGHT_OPTION, 0),
            &["key å"],
        );
        step("key after option", &a, &["key a"]);

        // Services 判断视图能不能当发送方时只问 has_selection（AppKit 可能频繁调它），不去拼
        // 选区文本。Content 的 has_selection 是 true、selection_text 是 None：按
        // selection_text 判断的话会交给父类，返回的就不是这个视图。
        // SAFETY: NSResponder 的 validRequestorForSendType:returnType:。
        let requestor: *mut AnyObject = unsafe {
            msg_send![&*view, validRequestorForSendType: NSPasteboardTypeString, returnType: None::<&NSString>]
        };
        assert_eq!(
            requestor.cast_const(),
            Retained::as_ptr(&view).cast::<AnyObject>(),
            "services should ask has_selection"
        );

        println!("macos_ime: ok");
    }

    fn not_found() -> NSRange {
        NSRange::new(NSNotFound as NSUInteger, 0)
    }

    fn key_event(
        view: &NSView,
        chars: &str,
        ignoring: &str,
        flags: NSUInteger,
        code: u16,
    ) -> Retained<NSEvent> {
        let window = view.window().expect("window");
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags(flags),
            0.0,
            window.windowNumber(),
            None,
            &NSString::from_str(chars),
            &NSString::from_str(ignoring),
            false,
            code,
        )
        .expect("key event")
    }

    struct LaterIvars {
        run: RefCell<Option<Box<dyn FnOnce()>>>,
    }

    define_class!(
        // SAFETY: NSObject 没有子类化要求；Later 不实现 Drop。
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "KelpTestImeLater"]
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

    /// 下一轮 run loop 调 `f`。这时不在 winit 的事件处理里，winit 会同步分发事件，
    /// 每一步调完就能检查收到了什么。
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
