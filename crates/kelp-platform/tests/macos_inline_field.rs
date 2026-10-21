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

    use kelp_platform::{
        InlineEdit, InlineField, InlineFieldFont, KeyEquivalent, MenuBar, MenuBarSpec,
        MenuItemSpec, MenuRole, MenuSpec, Rect, TextAction, inline_text_field,
    };
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly, define_class};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent, NSEventMask,
        NSEventModifierFlags, NSEventType, NSResponder, NSTextField, NSView, NSWindow,
        NSWindowStyleMask,
    };
    use objc2_foundation::{
        NSDate, NSDefaultRunLoopMode, NSPoint, NSRange, NSRect, NSSize, NSString,
    };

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

    define_class!(
        /// `ACCEPTS` 为 false 时不肯成为第一响应者（`becomeFirstResponder` 返回 NO）。
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "KelpInlineFieldTestPickyView"]
        struct PickyView;

        impl PickyView {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts_first_responder(&self) -> bool {
                true
            }

            #[unsafe(method(becomeFirstResponder))]
            fn become_first_responder(&self) -> bool {
                ACCEPTS.with(|a| *a.borrow())
            }
        }
    );

    thread_local! {
        static FLIPPED: RefCell<bool> = const { RefCell::new(false) };
        static ACCEPTS: RefCell<bool> = const { RefCell::new(true) };
    }

    fn terminal_view(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
        // SAFETY: NSView 的指定初始化方法。
        let view: Retained<TerminalView> =
            unsafe { objc2::msg_send![TerminalView::alloc(mtm), initWithFrame: frame] };
        Retained::into_super(view)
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
            let view = terminal_view(mtm, rect);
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

        fn key_event(
            &self,
            chars: &str,
            flags: NSEventModifierFlags,
            key_code: u16,
        ) -> Retained<NSEvent> {
            NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                NSEventType::KeyDown,
                NSPoint::new(0.0, 0.0),
                flags,
                0.0,
                self.window.windowNumber(),
                None,
                &NSString::from_str(chars),
                &NSString::from_str(chars),
                false,
                key_code,
            )
            .expect("key event")
        }

        fn key(&self, chars: &str, key_code: u16) {
            self.window
                .sendEvent(&self.key_event(chars, NSEventModifierFlags::empty(), key_code));
        }

        /// 带 Command 的按键交给主菜单，返回菜单吃没吃掉。事件先经 NSApp 的队列取出来，这样它
        /// 就是 currentEvent，和真实派发时一样。
        fn menu_key(&self, chars: &str, flags: NSEventModifierFlags, key_code: u16) -> bool {
            let app = NSApplication::sharedApplication(MainThreadMarker::from(&*self.window));
            app.postEvent_atStart(&self.key_event(chars, flags, key_code), true);
            let event = app
                .nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&NSDate::distantPast()),
                    unsafe { NSDefaultRunLoopMode },
                    true,
                )
                .expect("posted event comes back");
            app.mainMenu()
                .expect("menu installed")
                .performKeyEquivalent(&event)
        }

        fn editor_text(&self) -> Option<String> {
            let editor = self.field()?.currentEditor()?;
            Some(editor.string().to_string())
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
    const Z: u16 = 6;
    const Y: u16 = 16;
    const UP: u16 = 126;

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
        // bounds 的原点不是 0 时也一样：rect 相对 view 看得见的左上角。
        for (flipped, origin) in [
            (false, NSPoint::new(0.0, 0.0)),
            (true, NSPoint::new(0.0, 0.0)),
            (false, NSPoint::new(30.0, -40.0)),
            (true, NSPoint::new(30.0, -40.0)),
        ] {
            let f = Fixture::new(mtm, flipped);
            f.view.setBoundsOrigin(origin);
            let _edit = f.start("zsh");
            let field = f.field().expect("field");
            let frame = field.frame();
            let bounds = f.view.bounds();
            let text = field
                .cell()
                .expect("cell")
                .titleRectForBounds(field.bounds());
            let left = frame.origin.x - bounds.origin.x + text.origin.x;
            let top = if flipped {
                frame.origin.y - bounds.origin.y
            } else {
                bounds.origin.y + bounds.size.height - frame.origin.y - frame.size.height
            };
            let middle = top + frame.size.height / 2.0;
            let case = format!("flipped={flipped} origin={origin:?}");
            println!("{case}: frame={frame:?} text={text:?}");
            assert!((left - TITLE.x).abs() < 0.5, "{case}: left {left}");
            assert!(
                (middle - (TITLE.y + TITLE.h / 2.0)).abs() < 0.5,
                "{case}: middle {middle}"
            );
            assert!(
                (frame.size.width - 2.0 * text.origin.x - TITLE.w).abs() < 0.5,
                "{case}: width {}",
                frame.size.width
            );
        }
    }

    /// 焦点原来在另一个 view 上：结束后回到那个 view；那个 view 中途离开了窗口，就回到叠输入框
    /// 的 view。
    fn focus_goes_back_to_where_it_was(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let other = terminal_view(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 100.0)),
        );
        f.view.addSubview(&other);
        let other_responder: &NSResponder = &other;

        f.window.makeFirstResponder(Some(&other));
        let _edit = f.start("zsh");
        f.key("\r", RETURN);
        assert_eq!(f.take(), [InlineEdit::Commit("zsh".into())]);
        assert!(f.field().is_none());
        assert!(f.window.firstResponder().as_deref() == Some(other_responder));

        f.window.makeFirstResponder(Some(&other));
        let _edit = f.start("zsh");
        other.removeFromSuperview();
        f.key("\r", RETURN);
        assert_eq!(f.take(), [InlineEdit::Commit("zsh".into())]);
        f.assert_gone("old focus removed", true);
    }

    /// 焦点原来在窗口里另一个正在编辑的输入框上（第一响应者是窗口共用的 field editor）：结束后
    /// 那个输入框接着编辑，焦点不落到窗口上。
    fn focus_goes_back_to_another_field(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let other = NSTextField::initWithFrame(
            NSTextField::alloc(mtm),
            NSRect::new(NSPoint::new(0.0, 300.0), NSSize::new(200.0, 22.0)),
        );
        // 套一层容器：`Fixture::field` 只在 view 的直接子视图里找输入框。
        let container = NSView::initWithFrame(NSView::alloc(mtm), f.view.frame());
        container.addSubview(&other);
        f.view.addSubview(&container);
        f.window.makeFirstResponder(Some(&other));
        assert!(other.currentEditor().is_some(), "other field not editing");

        let _edit = f.start("zsh");
        assert!(other.currentEditor().is_none());
        f.key("\r", RETURN);
        assert_eq!(f.take(), [InlineEdit::Commit("zsh".into())]);
        assert!(f.field().is_none());
        assert!(other.currentEditor().is_some(), "focus did not go back");
        assert!(!f.window.isVisible());
    }

    /// 原来的第一响应者结束时不肯再接焦点：焦点给叠输入框的 view，不落到窗口上。
    fn focus_goes_to_the_view_when_refused(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        // SAFETY: NSView 的指定初始化方法。
        let picky: Retained<PickyView> = unsafe {
            objc2::msg_send![
                PickyView::alloc(mtm),
                initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 100.0))
            ]
        };
        f.view.addSubview(&picky);
        ACCEPTS.with(|a| *a.borrow_mut() = true);
        f.window.makeFirstResponder(Some(&picky));

        let _edit = f.start("zsh");
        ACCEPTS.with(|a| *a.borrow_mut() = false);
        f.key("\r", RETURN);
        ACCEPTS.with(|a| *a.borrow_mut() = true);
        assert_eq!(f.take(), [InlineEdit::Commit("zsh".into())]);
        f.assert_gone("refused", true);
    }

    /// Edit 菜单的 Undo、Redo 只对输入框起作用：编辑时 Cmd+Z 撤销、Shift+Cmd+Z 重做；没在编辑
    /// 时变灰，Cmd+Z 也不被菜单吃掉，落到终端。
    fn undo_and_redo_through_the_menu(mtm: MainThreadMarker) {
        let f = Fixture::new(mtm, false);
        let text_edit = |title: &str, action, key: &str, shift| MenuItemSpec::TextEdit {
            title: title.into(),
            action,
            shortcut: Some(KeyEquivalent {
                key: key.into(),
                command: true,
                shift,
                option: false,
                control: false,
            }),
        };
        let spec = MenuBarSpec {
            app_name: "Kelp".into(),
            quit: (0, None),
            app_items: Vec::new(),
            menus: vec![MenuSpec {
                title: "Edit".into(),
                role: MenuRole::Normal,
                items: vec![
                    text_edit("Undo", TextAction::Undo, "z", false),
                    text_edit("Redo", TextAction::Redo, "Z", true),
                ],
            }],
        };
        let _menu = MenuBar::install(&spec, |_, _| {}, |_| true, |_| None).expect("install");
        let cmd = NSEventModifierFlags::Command;
        let enabled = |title: &str| {
            let edit = NSApplication::sharedApplication(mtm)
                .mainMenu()
                .expect("menu installed")
                .itemArray()
                .iter()
                .filter_map(|item| item.submenu())
                .find(|menu| menu.title().to_string() == "Edit")
                .expect("Edit menu");
            edit.update();
            edit.itemWithTitle(&NSString::from_str(title))
                .expect("item")
                .isEnabled()
        };

        assert!(
            !f.menu_key("z", cmd, Z),
            "Cmd+Z went to the menu while not editing"
        );
        assert!(!enabled("Undo"));

        let edit = f.start("zsh");
        f.key("x", X);
        assert_eq!(f.editor_text().as_deref(), Some("x"));
        assert!(enabled("Undo"));
        assert!(f.menu_key("z", cmd, Z));
        assert_eq!(f.editor_text().as_deref(), Some("zsh"));
        assert!(enabled("Redo"));
        assert!(f.menu_key("Z", cmd | NSEventModifierFlags::Shift, Z));
        assert_eq!(f.editor_text().as_deref(), Some("x"));

        edit.commit();
        assert_eq!(f.take(), [InlineEdit::Commit("x".into())]);
        assert!(
            !f.menu_key("z", cmd, Z),
            "Cmd+Z went to the menu after editing"
        );

        // 改完一个接着改下一个：上一次打的字撤销不回来。
        let edit = f.start("vim");
        assert!(!enabled("Undo"), "undo carried over from the last edit");
        f.key("y", Y);
        assert!(enabled("Undo"));
        edit.commit();
        assert_eq!(f.take(), [InlineEdit::Commit("y".into())]);
        assert!(!f.window.isVisible());
    }

    /// 编辑时 ⌘↑ 是输入框的（移到开头），不被菜单的 Scroll to Top 拿走；没在编辑时照常是菜单的。
    /// ⌥⌘↑ 输入框不用，编辑时也照常交给菜单。
    fn command_arrows_stay_in_the_field(mtm: MainThreadMarker) {
        const TOP: u32 = 1;
        const PANE_UP: u32 = 2;
        let f = Fixture::new(mtm, false);
        let up = |option| KeyEquivalent {
            key: "\u{F700}".into(),
            command: true,
            shift: false,
            option,
            control: false,
        };
        let spec = MenuBarSpec {
            app_name: "Kelp".into(),
            quit: (0, None),
            app_items: Vec::new(),
            menus: vec![MenuSpec {
                title: "View".into(),
                role: MenuRole::Normal,
                items: vec![
                    MenuItemSpec::Command {
                        id: TOP,
                        title: "Scroll to Top".into(),
                        shortcut: Some(up(false)),
                    },
                    MenuItemSpec::Command {
                        id: PANE_UP,
                        title: "Select Pane Above".into(),
                        shortcut: Some(up(true)),
                    },
                ],
            }],
        };
        let fired = Rc::new(RefCell::new(Vec::new()));
        let sink = fired.clone();
        let _menu = MenuBar::install(
            &spec,
            move |id, _| sink.borrow_mut().push(id),
            |_| true,
            |_| None,
        )
        .expect("install");
        // 方向键的事件带数字键盘和功能键位，和真实按键一样。
        let arrow = NSEventModifierFlags::NumericPad | NSEventModifierFlags::Function;
        let cmd = NSEventModifierFlags::Command | arrow;
        let cmd_opt = cmd | NSEventModifierFlags::Option;

        assert!(f.menu_key("\u{F700}", cmd, UP));
        assert_eq!(*fired.borrow(), [TOP]);

        let edit = f.start("zsh");
        assert!(
            !f.menu_key("\u{F700}", cmd, UP),
            "Cmd+Up went to the menu while editing"
        );
        assert_eq!(*fired.borrow(), [TOP]);
        // 菜单不要，按键落到输入框：光标移到开头，不再全选。
        f.window.sendEvent(&f.key_event("\u{F700}", cmd, UP));
        let editor = f
            .field()
            .and_then(|field| field.currentEditor())
            .expect("editing");
        assert_eq!(editor.selectedRange(), NSRange::new(0, 0));
        assert!(f.menu_key("\u{F700}", cmd_opt, UP));
        assert_eq!(*fired.borrow(), [TOP, PANE_UP]);

        edit.commit();
        assert_eq!(f.take(), [InlineEdit::Commit("zsh".into())]);
        assert!(f.menu_key("\u{F700}", cmd, UP));
        assert_eq!(*fired.borrow(), [TOP, PANE_UP, TOP]);
        assert!(!f.window.isVisible());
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
            (
                "focus_goes_back_to_where_it_was",
                focus_goes_back_to_where_it_was,
            ),
            (
                "focus_goes_back_to_another_field",
                focus_goes_back_to_another_field,
            ),
            (
                "focus_goes_to_the_view_when_refused",
                focus_goes_to_the_view_when_refused,
            ),
            (
                "undo_and_redo_through_the_menu",
                undo_and_redo_through_the_menu,
            ),
            (
                "command_arrows_stay_in_the_field",
                command_arrows_stay_in_the_field,
            ),
        ];
        for (name, case) in cases {
            case(mtm);
            println!("ok   {name}");
        }
        println!("macos_inline_field: {} cases passed", cases.len());
    }
}
