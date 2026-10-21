//! 就地编辑的输入框（`inline_text_field`）：Return、Tab 提交，Esc 取消，失去焦点提交，程序这边
//! 提交、取消和 drop，以及文字和给定矩形对齐。
//!
//! 约束和 `macos_titlebar` 一样：拿到 NSApplication 后立刻把 activationPolicy 设成 Prohibited；
//! 绝不 orderFront、makeKey、activate，并断言窗口始终不可见。合成的 NSEvent 直接交给自己
//! 窗口的 `sendEvent:`，不经过系统事件队列，不会发到别的应用。输入法要真实键盘，写在手动
//! 验证里。点击 view 结束编辑也写在手动验证里：不显示的窗口成不了 key 窗口，合成的点击
//! 不会把焦点交给被点的 view（实测），测不到真实的路径。AppKit 要在主线程上用，所以自己写 main（harness = false）。

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use kelp_platform::{InlineEdit, InlineField, InlineFieldFont, Rect, inline_text_field};
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSResponder, NSTextField, NSView, NSWindow,
        NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRange, NSRect, NSSize, NSString};

    define_class!(
        /// 和 winit 的视图一样接受第一响应者。
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "KelpInlineFieldTestView"]
        struct TerminalView;

        impl TerminalView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> bool {
                true
            }

            #[unsafe(method(isFlipped))]
            fn is_flipped(&self) -> bool {
                FLIPPED.with(|f| *f.borrow())
            }
        }
    );

    thread_local! {
        static FLIPPED: RefCell<bool> = const { RefCell::new(false) };
    }

    const FONT: InlineFieldFont = InlineFieldFont {
        size: 13.0,
        weight: 0.0,
    };
    const TITLE: Rect = Rect {
        x: 100.0,
        y: 10.0,
        w: 120.0,
        h: 20.0,
    };

    struct Fixture {
        window: Retained<NSWindow>,
        view: Retained<NSView>,
        ended: Rc<RefCell<Vec<InlineEdit>>>,
    }

    impl Fixture {
        fn new(mtm: MainThreadMarker, flipped: bool) -> Self {
            FLIPPED.with(|f| *f.borrow_mut() = flipped);
            let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(600.0, 400.0));
            // SAFETY: 标准的指定初始化方法，参数都合法。
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    NSWindow::alloc(mtm),
                    rect,
                    NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            // SAFETY: 窗口由 Retained 持有，关闭时不能让 AppKit 再释放一次。
            unsafe { window.setReleasedWhenClosed(false) };
            let view: Retained<TerminalView> =
                unsafe { objc2::msg_send![TerminalView::alloc(mtm), initWithFrame: rect] };
            let view: Retained<NSView> = Retained::into_super(view);
            window.setContentView(Some(&view));
            window.makeFirstResponder(Some(&view));
            Fixture {
                window,
                view,
                ended: Rc::default(),
            }
        }

        fn start(&self, initial: &str) -> InlineField {
            let ended = self.ended.clone();
            // SAFETY: view 活着，比 InlineField 活得长（Fixture 持有它）。
            unsafe {
                inline_text_field(
                    NonNull::from(&*self.view).cast(),
                    TITLE,
                    FONT,
                    initial,
                    move |how| ended.borrow_mut().push(how),
                )
            }
            .expect("view is in a window")
        }

        fn field(&self) -> Option<Retained<NSTextField>> {
            self.view
                .subviews()
                .iter()
                .find_map(|v| v.downcast::<NSTextField>().ok())
        }

        fn first_responder_is_view(&self) -> bool {
            let view: &NSResponder = &self.view;
            self.window.firstResponder().as_deref() == Some(view)
        }

        fn key(&self, chars: &str, key_code: u16) {
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                NSEventType::KeyDown,
                NSPoint::new(0.0, 0.0),
                NSEventModifierFlags::empty(),
                0.0,
                self.window.windowNumber(),
                None,
                &NSString::from_str(chars),
                &NSString::from_str(chars),
                false,
                key_code,
            )
            .expect("key event");
            self.window.sendEvent(&event);
        }

        fn take(&self) -> Vec<InlineEdit> {
            std::mem::take(&mut *self.ended.borrow_mut())
        }

        /// 结束后：输入框移走了，焦点回到 view（`focus_back` 为 false 时不检查）。
        fn assert_gone(&self, case: &str, focus_back: bool) {
            assert!(self.field().is_none(), "{case}: field still there");
            if focus_back {
                assert!(self.first_responder_is_view(), "{case}: focus not back");
            }
            assert!(!self.window.isVisible(), "{case}: window became visible");
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            assert!(!self.window.isVisible());
            self.window.close();
        }
    }

    const RETURN: u16 = 36;
    const TAB: u16 = 48;
    const ESCAPE: u16 = 53;
    const DELETE: u16 = 51;
    const X: u16 = 7;

    fn starts_with_everything_selected(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let _edit = f.start("zsh");
        let field = f.field().expect("field added");
        let editor = field.currentEditor().expect("field is editing");
        assert_eq!(editor.string().to_string(), "zsh");
        assert_eq!(editor.selectedRange(), NSRange::new(0, 3));
        assert!(!f.window.isVisible());
    }

    fn typing_then_return_commits(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let _edit = f.start("zsh");
        // 全选状态下打字，替换掉原来的文字。
        f.key("x", X);
        f.key("\r", RETURN);
        assert_eq!(f.take(), [InlineEdit::Commit("x".into())]);
        f.assert_gone("return", true);
        // 结束以后再按键不会再回调，按键回到 view。
        f.key("\r", RETURN);
        assert_eq!(f.take(), []);
    }

    fn tab_commits(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let _edit = f.start("zsh");
        f.key("\t", TAB);
        assert_eq!(f.take(), [InlineEdit::Commit("zsh".into())]);
        f.assert_gone("tab", true);
    }

    fn escape_cancels(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let _edit = f.start("zsh");
        f.key("x", X);
        f.key("\u{1b}", ESCAPE);
        assert_eq!(f.take(), [InlineEdit::Cancel]);
        f.assert_gone("escape", true);
    }

    fn clearing_commits_an_empty_title(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let _edit = f.start("zsh");
        f.key("\u{7f}", DELETE);
        f.key("\r", RETURN);
        assert_eq!(f.take(), [InlineEdit::Commit(String::new())]);
    }

    fn losing_focus_commits(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let _edit = f.start("zsh");
        f.key("x", X);
        f.window.makeFirstResponder(Some(&f.view));
        assert_eq!(f.take(), [InlineEdit::Commit("x".into())]);
        f.assert_gone("focus", true);
    }

    fn program_commit_and_cancel(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let edit = f.start("zsh");
        f.key("x", X);
        edit.commit();
        edit.commit();
        edit.cancel();
        assert_eq!(f.take(), [InlineEdit::Commit("x".into())]);
        f.assert_gone("commit()", true);
        drop(edit);
        assert_eq!(f.take(), []);

        let edit = f.start("zsh");
        edit.cancel();
        assert_eq!(f.take(), [InlineEdit::Cancel]);
        f.assert_gone("cancel()", true);
    }

    fn dropping_discards_without_a_callback(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let edit = f.start("zsh");
        f.key("x", X);
        drop(edit);
        assert_eq!(f.take(), []);
        f.assert_gone("drop", true);
    }

    fn a_view_without_a_window_cancels_at_once(mtm: MainThreadMarker) {
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 100.0));
        let view = NSView::initWithFrame(NSView::alloc(mtm), rect);
        let ended = Rc::new(RefCell::new(Vec::new()));
        let sink = ended.clone();
        // SAFETY: view 活着。
        let edit = unsafe {
            inline_text_field(
                NonNull::from(&*view).cast(),
                TITLE,
                FONT,
                "zsh",
                move |how| sink.borrow_mut().push(how),
            )
        };
        assert!(edit.is_none());
        assert_eq!(*ended.borrow(), [InlineEdit::Cancel]);
    }

    /// 文字区域的左边是 `TITLE.x`，垂直中线和 `TITLE` 的中线重合，翻转不翻转都一样。
    fn text_lines_up_with_the_title(mtm: MainThreadMarker) {
        for flipped in [false, true] {
            let f = Fixture::new(mtm, flipped);
            let _edit = f.start("zsh");
            let field = f.field().expect("field");
            let frame = field.frame();
            let text = field
                .cell()
                .expect("cell")
                .titleRectForBounds(field.bounds());
            let left = frame.origin.x + text.origin.x;
            let top = if flipped {
                frame.origin.y
            } else {
                f.view.bounds().size.height - frame.origin.y - frame.size.height
            };
            let middle = top + frame.size.height / 2.0;
            println!("flipped={flipped}: frame={frame:?} text={text:?}");
            assert!(
                (left - TITLE.x).abs() < 0.5,
                "flipped={flipped}: left {left}"
            );
            assert!(
                (middle - (TITLE.y + TITLE.h / 2.0)).abs() < 0.5,
                "flipped={flipped}: middle {middle}"
            );
            assert!(
                (frame.size.width - 2.0 * text.origin.x - TITLE.w).abs() < 0.5,
                "flipped={flipped}: width {}",
                frame.size.width
            );
        }
    }

    type Case = (&'static str, fn(MainThreadMarker));

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("test must run on the main thread");
        let app = NSApplication::sharedApplication(mtm);
        // 不出 Dock 图标，也不会被激活。
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);

        let cases: &[Case] = &[
            (
                "starts_with_everything_selected",
                starts_with_everything_selected,
            ),
            ("typing_then_return_commits", typing_then_return_commits),
            ("tab_commits", tab_commits),
            ("escape_cancels", escape_cancels),
            (
                "clearing_commits_an_empty_title",
                clearing_commits_an_empty_title,
            ),
            ("losing_focus_commits", losing_focus_commits),
            ("program_commit_and_cancel", program_commit_and_cancel),
            (
                "dropping_discards_without_a_callback",
                dropping_discards_without_a_callback,
            ),
            (
                "a_view_without_a_window_cancels_at_once",
                a_view_without_a_window_cancels_at_once,
            ),
            ("text_lines_up_with_the_title", text_lines_up_with_the_title),
        ];
        for (name, case) in cases {
            case(mtm);
            println!("ok   {name}");
        }
        println!("macos_inline_field: {} cases passed", cases.len());
    }
}
