//! 系统发起的退出（`docs/design/kelp-shell.md` §7）：`terminate:` 先问 app，app 在自己的
//! 事件循环里答复，答复"取消"时进程照常运行，答复"退出"时 winit 先收到 `exiting` 再结束进程。
//!
//! 答复"退出"时 AppKit 会直接结束进程，所以每个场景在子进程里跑：子进程建一个 winit 事件循环，
//! activationPolicy 设成 Prohibited、不激活、不建窗口、不建菜单，用 `performSelector:afterDelay:`
//! 在事件处理之外调 `terminate:`，和 Dock 的 Quit 走同一个入口。不注入任何系统事件。

#[cfg(target_os = "macos")]
fn main() {
    match std::env::var("KELP_TERMINATE_CHILD") {
        Ok(answer) if answer == "foreign" => macos::foreign(),
        Ok(answer) => macos::child(&answer),
        Err(_) => macos::parent(),
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
        NSApplicationTerminateReply,
    };
    use objc2_foundation::{NSObject, NSObjectProtocol};
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
    use winit::window::WindowId;

    pub fn parent() {
        let exe = std::env::current_exe().expect("test executable");

        let out = run_child(&exe, "cancel");
        assert_eq!(
            out.lines,
            [
                "asked",
                "pending",
                "replied",
                "asked",
                "pending",
                "replied",
                "run_app returned"
            ],
            "cancel: {out:?}"
        );
        assert_eq!(out.code, Some(3), "cancel: {out:?}");

        let out = run_child(&exe, "quit");
        assert_eq!(
            out.lines,
            ["asked", "pending", "replied", "exiting"],
            "quit: {out:?}"
        );
        assert_eq!(out.code, Some(0), "quit: {out:?}");

        let out = run_child(&exe, "foreign");
        assert_eq!(out.lines, ["refused"], "foreign: {out:?}");
        assert_eq!(out.code, Some(0), "foreign: {out:?}");

        println!("macos_terminate: ok");
    }

    #[derive(Debug)]
    struct Outcome {
        lines: Vec<String>,
        code: Option<i32>,
    }

    fn run_child(exe: &std::path::Path, answer: &str) -> Outcome {
        let mut child = Command::new(exe)
            .env("KELP_TERMINATE_CHILD", answer)
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn child");
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait child") {
                break status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("{answer}: child did not finish");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let mut stdout = String::new();
        child
            .stdout
            .take()
            .expect("stdout")
            .read_to_string(&mut stdout)
            .expect("read stdout");
        Outcome {
            lines: stdout.lines().map(str::to_owned).collect(),
            code: status.code(),
        }
    }

    define_class!(
        // SAFETY: NSObject 没有子类化要求；OwnDelegate 不实现 Drop。
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "KelpTestOwnTerminateDelegate"]
        /// 自己实现了 applicationShouldTerminate:，模拟以后的 winit 这样做。
        struct OwnDelegate;

        unsafe impl NSObjectProtocol for OwnDelegate {}

        unsafe impl NSApplicationDelegate for OwnDelegate {
            #[unsafe(method(applicationShouldTerminate:))]
            fn should_terminate(&self, _sender: &NSApplication) -> NSApplicationTerminateReply {
                NSApplicationTerminateReply::TerminateNow
            }
        }
    );

    /// delegate 的类已经实现了这个方法：不覆盖，返回 Err。
    pub fn foreign() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        // SAFETY: NSObject 的 init。
        let delegate: Retained<OwnDelegate> = unsafe { msg_send![OwnDelegate::alloc(mtm), init] };
        app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let err = kelp_platform::handle_terminate_requests(|| {}).expect_err("must refuse");
        assert!(err.contains("already implements"), "{err}");
        say("refused");
    }

    enum Event {
        Asked,
    }

    struct Child {
        proxy: EventLoopProxy<Event>,
        quit: bool,
        /// 答复"取消"的次数；取消两次之后退出事件循环，第二次检查取消之后还能再问。
        cancelled: u32,
    }

    pub fn child(answer: &str) {
        let mut builder = EventLoop::<Event>::with_user_event();
        builder
            .with_activation_policy(ActivationPolicy::Prohibited)
            .with_activate_ignoring_other_apps(false)
            .with_default_menu(false);
        let event_loop = builder.build().expect("event loop");
        let mut app = Child {
            proxy: event_loop.create_proxy(),
            quit: answer == "quit",
            cancelled: 0,
        };
        event_loop.run_app(&mut app).expect("run_app");
        say("run_app returned");
        std::process::exit(3);
    }

    fn say(line: &str) {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    /// 在事件处理之外（下一轮 run loop 的定时器里）调 `terminate:`。
    fn terminate_later() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        // SAFETY: `performSelector:withObject:afterDelay:` 是 NSObject 的方法，
        // terminate: 接一个对象参数（可以是 nil）。
        unsafe {
            let _: () = msg_send![
                &*app,
                performSelector: sel!(terminate:),
                withObject: std::ptr::null::<AnyObject>(),
                afterDelay: 0.0f64
            ];
        }
    }

    impl ApplicationHandler<Event> for Child {
        fn resumed(&mut self, _event_loop: &ActiveEventLoop) {
            let proxy = self.proxy.clone();
            kelp_platform::handle_terminate_requests(move || {
                let _ = proxy.send_event(Event::Asked);
            })
            .expect("hook terminate");
            // 再调一次只换掉回调，不报错。
            let proxy = self.proxy.clone();
            kelp_platform::handle_terminate_requests(move || {
                let _ = proxy.send_event(Event::Asked);
            })
            .expect("hook terminate again");
            assert!(
                !kelp_platform::reply_to_terminate(true),
                "nothing to reply to yet"
            );
            terminate_later();
        }

        fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Event) {
            match event {
                Event::Asked => {
                    say("asked");
                    if kelp_platform::terminate_pending() {
                        say("pending");
                    }
                    if kelp_platform::reply_to_terminate(self.quit) {
                        say("replied");
                    }
                    if !self.quit {
                        self.cancelled += 1;
                        if self.cancelled == 2 {
                            event_loop.exit();
                        } else {
                            terminate_later();
                        }
                    }
                }
            }
        }

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
            if self.quit {
                say("exiting");
            }
        }
    }
}
