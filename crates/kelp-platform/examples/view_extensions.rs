//! 实验：给 winit 的 NSView 补 Services 和无障碍之后，winit 自带的 NSTextInputClient
//! （输入法）是否还正常，以及输入法提交的修补。结论见 `docs/design/kelp-app.md` §3.6、§3.7。
//!
//! ```sh
//! cargo run -p kelp-platform --example view_extensions            # 打补丁
//! cargo run -p kelp-platform --example view_extensions -- --no-patch  # 对照组
//! ```
//!
//! 启动后先做自检（打印 `CHECK` 行），然后在窗口打开期间把收到的 IME 和按键事件打印成
//! `EVENT` 行，`--seconds` 秒后退出。
//!
//! 这个示例会弹出真实窗口，只能由人手动运行，不能放进自动测试；也不要用 System Events
//! 之类的工具往它注入按键或读取菜单（AGENTS.md「协作」一节）。手动验证步骤：
//!
//! 1. 切到简体拼音，运行 `cargo run -p kelp-platform --example view_extensions -- --seconds 30`。
//! 2. 在窗口里输入 `ni` 加空格，终端里应该打印 `EVENT Preedit("ni", …)` 和 `EVENT Commit("你")`。
//! 3. 打开应用菜单里的 Services 子菜单：应该列出文本类服务（比如"在词典中查询"），并且可点。
//! 4. 用 Xcode 的 Accessibility Inspector 指向窗口：角色应该是 `AXTextArea`，值是两行示例文本。
//! 5. 加 `--no-patch` 再做一遍作对照：输入法行为相同，Services 菜单里没有文本服务，
//!    Accessibility Inspector 里看不到 text area。
//!
//! 输入法提交的修补（§3.7），仍在简体拼音下：
//!
//! 6. 用中文标点按 `.`：应该打印 `EVENT Commit("。")`，而不是 "." 的按键事件。
//! 7. 输入 `zhong`，用鼠标点候选窗里的一个词：应该打印对应的 `Commit`。接着按回车，应该
//!    打印回车的按键事件，不能被吞。再输入 `guo`，应该正常组字（打印 `Preedit`，候选窗出现）。
//!    提交后的复位用空的 marked text、不用 `unmarkText`，就是为了不让输入法丢掉组字；这一点
//!    只能手动验证。
//! 8. 打开字符检视器（Ctrl+Cmd+空格，或 fn+E），双击一个 emoji：应该打印 `Commit`。接着按回车，
//!    同样要有按键事件。
//! 9. 如果开了听写，说一句话：应该打印 `Commit`。
//!
//! 第 6–9 步在 `--no-patch` 下：第 6、8、9 步没有 `Commit`；第 7 步的回车被吞掉。

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use kelp_platform::ViewContent;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, AnyProtocol, Bool};
    use objc2::{msg_send, sel};
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSView};
    use objc2_foundation::{NSArray, NSNotFound, NSRange, NSRect, NSString};
    use winit::application::ApplicationHandler;
    use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
    use winit::event::{ElementState, Ime, WindowEvent};
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::{Window, WindowId};

    struct Content;

    impl ViewContent for Content {
        fn visible_text(&self) -> String {
            "hello kelp\nsecond line".into()
        }

        fn selection_text(&self) -> Option<String> {
            Some("kelp".into())
        }
    }

    struct App {
        patch: bool,
        until: Instant,
        window: Option<Window>,
        ime: Vec<Ime>,
        keys: Vec<String>,
        failures: usize,
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().collect();
        let patch = !args.iter().any(|a| a == "--no-patch");
        let seconds = args
            .iter()
            .position(|a| a == "--seconds")
            .and_then(|i| args.get(i + 1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(12);
        let event_loop = EventLoop::new().unwrap();
        let mut app = App {
            patch,
            until: Instant::now() + Duration::from_secs(seconds),
            window: None,
            ime: Vec::new(),
            keys: Vec::new(),
            failures: 0,
        };
        event_loop.run_app(&mut app).unwrap();
        let commits: Vec<_> = app
            .ime
            .iter()
            .filter(|e| matches!(e, Ime::Commit(_)))
            .collect();
        let preedits = app
            .ime
            .iter()
            .filter(|e| matches!(e, Ime::Preedit(s, _) if !s.is_empty()))
            .count();
        println!(
            "SUMMARY patch={patch} failures={} preedits={preedits} commits={commits:?} keys={:?}",
            app.failures, app.keys
        );
    }

    impl App {
        fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Debug) {
            println!(
                "CHECK {name}: {} {detail:?}",
                if ok { "ok" } else { "FAIL" }
            );
            if !ok {
                self.failures += 1;
            }
        }

        fn self_test(&mut self, ns_view: NonNull<c_void>) {
            let view: &AnyObject = unsafe { ns_view.cast().as_ref() };
            let class = view.class().name().to_string_lossy().into_owned();
            let want_class = if self.patch {
                "KelpWinitView"
            } else {
                "WinitView"
            };
            self.check("class", class == want_class, &class);

            let proto = AnyProtocol::get(c"NSTextInputClient").expect("protocol");
            let conforms: Bool = unsafe { msg_send![view, conformsToProtocol: proto] };
            self.check("conforms NSTextInputClient", conforms.as_bool(), ());

            let selectors = [
                sel!(hasMarkedText),
                sel!(markedRange),
                sel!(selectedRange),
                sel!(setMarkedText:selectedRange:replacementRange:),
                sel!(unmarkText),
                sel!(validAttributesForMarkedText),
                sel!(attributedSubstringForProposedRange:actualRange:),
                sel!(insertText:replacementRange:),
                sel!(characterIndexForPoint:),
                sel!(firstRectForCharacterRange:actualRange:),
                sel!(doCommandBySelector:),
                sel!(keyDown:),
            ];
            let missing: Vec<_> = selectors
                .iter()
                .filter(|s| !view.class().responds_to(**s))
                .collect();
            self.check("text input selectors", missing.is_empty(), missing);

            let ns_view: &NSView = unsafe { ns_view.cast().as_ref() };
            self.check("inputContext", ns_view.inputContext().is_some(), ());

            let window = ns_view.window().expect("view in window");
            let first: Option<Retained<objc2_app_kit::NSResponder>> = window.firstResponder();
            let is_first = first.as_deref().is_some_and(|r| {
                std::ptr::eq(r as *const _ as *const AnyObject, view as *const AnyObject)
            });
            self.check("view is first responder", is_first, ());

            // Services：视图有选区时，应该自己当纯文本的发送方。
            let string_type = unsafe { NSPasteboardTypeString };
            let requestor: *mut AnyObject = unsafe {
                msg_send![view, validRequestorForSendType: Some(string_type), returnType: None::<&NSString>]
            };
            let is_self = std::ptr::eq(requestor, view as *const AnyObject as *mut AnyObject);
            self.check(
                "validRequestor returns view",
                is_self == self.patch,
                is_self,
            );
            if self.patch {
                let pasteboard = NSPasteboard::pasteboardWithUniqueName();
                let types = NSArray::from_slice(&[string_type]);
                let wrote: Bool = unsafe {
                    msg_send![view, writeSelectionToPasteboard: &*pasteboard, types: &*types]
                };
                let text = pasteboard.stringForType(string_type).map(|s| s.to_string());
                self.check(
                    "writeSelectionToPasteboard",
                    wrote.as_bool() && text.as_deref() == Some("kelp"),
                    text,
                );
                let _: () = unsafe { msg_send![&*pasteboard, releaseGlobally] };
            }

            // 无障碍：直接问视图（系统 AX 客户端走的也是这几个方法）。
            let role: Option<Retained<NSString>> = unsafe { msg_send![view, accessibilityRole] };
            let role = role.map(|r| r.to_string());
            let want_role = if self.patch { Some("AXTextArea") } else { None };
            self.check(
                "accessibilityRole",
                self.patch == (role.as_deref() == want_role),
                &role,
            );

            // 模拟输入法：输入法经 NSTextInputContext 调的就是这两个方法。
            unsafe {
                let marked = NSString::from_str("zhong");
                let none = NSRange::new(NSNotFound as usize, 0);
                let _: () = msg_send![view, setMarkedText: &*marked, selectedRange: NSRange::new(5, 0), replacementRange: none];
                let has: Bool = msg_send![view, hasMarkedText];
                self.check("hasMarkedText after setMarkedText", has.as_bool(), ());
                let committed = NSString::from_str("中");
                let _: () = msg_send![view, insertText: &*committed, replacementRange: none];
                // 真实输入法提交后，NSTextInputContext 会让视图退出组字；不调的话残留的
                // marked text 会让下一次真实按键也被当成提交。
                let _: () = msg_send![view, unmarkText];
            }

            // 候选窗位置：set_ime_cursor_area 之后 firstRectForCharacterRange 要换算到屏幕坐标。
            let w = self.window.as_ref().unwrap();
            w.set_ime_cursor_area(PhysicalPosition::new(200, 100), PhysicalSize::new(16, 32));
            let rect: NSRect = unsafe {
                msg_send![view, firstRectForCharacterRange: NSRange::new(0, 0), actualRange: std::ptr::null_mut::<NSRange>()]
            };
            let frame = window.frame();
            let scale = w.scale_factor();
            let inside = rect.origin.x >= frame.origin.x
                && rect.origin.x <= frame.origin.x + frame.size.width
                && (rect.size.width - 16.0 / scale).abs() < 0.5
                && (rect.size.height - 32.0 / scale).abs() < 0.5;
            self.check("firstRectForCharacterRange", inside, (rect, frame));
        }
    }

    impl ApplicationHandler for App {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            if self.window.is_some() {
                return;
            }
            let attrs = Window::default_attributes()
                .with_title("Kelp view extensions")
                .with_inner_size(LogicalSize::new(480.0, 240.0));
            let window = event_loop.create_window(attrs).unwrap();
            window.set_ime_allowed(true);
            window.focus_window();
            let RawWindowHandle::AppKit(handle) = window.window_handle().unwrap().as_raw() else {
                panic!("not AppKit");
            };
            if self.patch {
                unsafe { kelp_platform::extend_view(handle.ns_view, Rc::new(Content)) }.unwrap();
            }
            self.window = Some(window);
            self.self_test(handle.ns_view);
            event_loop.set_control_flow(ControlFlow::WaitUntil(self.until));
        }

        fn window_event(
            &mut self,
            event_loop: &ActiveEventLoop,
            _id: WindowId,
            event: WindowEvent,
        ) {
            match event {
                WindowEvent::Ime(ime) => {
                    println!("EVENT {ime:?}");
                    self.ime.push(ime);
                }
                WindowEvent::KeyboardInput { event, .. }
                    if event.state == ElementState::Pressed =>
                {
                    println!("EVENT key {:?} text {:?}", event.logical_key, event.text);
                    self.keys.push(format!("{:?}", event.logical_key));
                }
                WindowEvent::CloseRequested => event_loop.exit(),
                _ => {}
            }
        }

        fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
            if Instant::now() >= self.until {
                event_loop.exit();
            }
        }
    }
}
