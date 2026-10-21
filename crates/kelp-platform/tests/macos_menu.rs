//! 在主线程上安装菜单栏，用合成的按键事件走 AppKit 的快捷键匹配，确认命中的是对的命令。
//! 标准测试框架在工作线程上跑，AppKit 菜单不能用，所以这个测试自己写 main（harness = false）。

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use kelp_platform::{KeyEquivalent, MenuBar, MenuBarSpec, MenuItemSpec, MenuRole, MenuSpec};
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType};
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSString};

    const NEW_TAB: u32 = 1;
    const PREV_TAB: u32 = 2;
    const PAGE_UP: u32 = 3; // 菜单里有这一项，但快捷键不交给系统
    const QUIT: u32 = 9;
    const CLOSE_TAB: u32 = 4;
    const COPY: u32 = 5; // 菜单里有，但 is_enabled 说它不可用（没有选区）
    const RELOAD: u32 = 6; // 应用菜单里的项，Cmd+Shift+,
    const SETTINGS: u32 = 7; // 应用菜单里的项，Cmd+,
    const FULL_SCREEN: u32 = 8; // Ctrl+Cmd+F
    // 下面几项按不按 Shift 字符都一样。
    const ZOOM_PANE: u32 = 10; // Cmd+Shift+Return，排在 Cmd+Return 前面
    const OPEN: u32 = 11; // Cmd+Return
    const MOVE_TAB_LEFT: u32 = 12; // Cmd+Shift+Left
    const PALETTE: u32 = 13; // Cmd+Shift+Space，is_enabled 说它不可用

    fn key(key: &str, command: bool, shift: bool) -> Option<KeyEquivalent> {
        Some(KeyEquivalent {
            key: key.into(),
            command,
            shift,
            option: false,
            control: false,
        })
    }

    fn command(id: u32, title: &str, shortcut: Option<KeyEquivalent>) -> MenuItemSpec {
        MenuItemSpec::Command {
            id,
            title: title.into(),
            shortcut,
        }
    }

    pub fn run() {
        let mtm = MainThreadMarker::new().expect("test must run on the main thread");
        let app = NSApplication::sharedApplication(mtm);

        let spec = MenuBarSpec {
            app_name: "Kelp".into(),
            quit: (QUIT, key("q", true, false)),
            app_items: vec![
                command(SETTINGS, "Settings…", key(",", true, false)),
                command(RELOAD, "Reload Configuration", key("<", true, true)),
            ],
            menus: vec![
                MenuSpec {
                    title: "Shell".into(),
                    role: MenuRole::Normal,
                    items: vec![
                        command(NEW_TAB, "New Tab", key("t", true, false)),
                        command(CLOSE_TAB, "Close Tab", key("w", true, false)),
                        command(COPY, "Copy", key("c", true, false)),
                        command(ZOOM_PANE, "Zoom Pane", key("\r", true, true)),
                        command(MOVE_TAB_LEFT, "Move Tab Left", key("\u{F702}", true, true)),
                        command(PALETTE, "Show Palette", key(" ", true, true)),
                    ],
                },
                MenuSpec {
                    title: "View".into(),
                    role: MenuRole::Normal,
                    items: vec![
                        command(OPEN, "Open", key("\r", true, false)),
                        command(PAGE_UP, "Scroll Up One Page", key("\u{F72C}", false, true)),
                        command(
                            FULL_SCREEN,
                            "Toggle Full Screen",
                            Some(KeyEquivalent {
                                key: "f".into(),
                                command: true,
                                shift: false,
                                option: false,
                                control: true,
                            }),
                        ),
                    ],
                },
                MenuSpec {
                    title: "Window".into(),
                    role: MenuRole::Window,
                    items: vec![
                        MenuItemSpec::Separator,
                        command(PREV_TAB, "Show Previous Tab", key("{", true, true)),
                    ],
                },
            ],
        };
        let fired = Rc::new(RefCell::new(Vec::new()));
        let sink = fired.clone();
        let full_screen = Rc::new(Cell::new(false));
        let shown = full_screen.clone();
        let _menu = MenuBar::install(
            &spec,
            move |id, repeat| sink.borrow_mut().push((id, repeat)),
            |id| id != COPY && id != PALETTE,
            move |id| match id {
                FULL_SCREEN if shown.get() => Some("Exit Full Screen"),
                FULL_SCREEN => Some("Enter Full Screen"),
                _ => None,
            },
        )
        .expect("install");
        let main_menu = app.mainMenu().expect("main menu set");

        let cases: &[(&str, &str, NSEventModifierFlags, Option<u32>)] = &[
            ("t", "t", NSEventModifierFlags::Command, Some(NEW_TAB)),
            ("q", "q", NSEventModifierFlags::Command, Some(QUIT)),
            // 美式键盘上 Shift+, 打出来的是 "<"，charactersIgnoringModifiers 也是 "<"（不忽略
            // Shift）。实测 key equivalent 写 "," 加 Shift 匹配不上，要写 "<"，和 "{" 一样。
            (
                "<",
                "<",
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
                Some(RELOAD),
            ),
            (",", ",", NSEventModifierFlags::Command, Some(SETTINGS)),
            // Ctrl+Cmd+F：characters 是控制字符 ^F，charactersIgnoringModifiers 是 "f"。
            (
                "\u{6}",
                "f",
                NSEventModifierFlags::Command | NSEventModifierFlags::Control,
                Some(FULL_SCREEN),
            ),
            // 只按 Cmd+F 不算。
            ("f", "f", NSEventModifierFlags::Command, None),
            // Cmd+Shift+[：charactersIgnoringModifiers 不忽略 Shift，所以是 "{"。
            (
                "{",
                "{",
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
                Some(PREV_TAB),
            ),
            // 修饰键要严格相等。AppKit 自己匹配时不看 Shift，Cmd+Return 会触发排在前面的
            // Cmd+Shift+Return；要轮到真正的 Cmd+Return。藏起来的 key equivalent 匹配完要装回去，
            // 下一行的 Cmd+Shift+Return 照常触发。
            ("\r", "\r", NSEventModifierFlags::Command, Some(OPEN)),
            (
                "\r",
                "\r",
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
                Some(ZOOM_PANE),
            ),
            // 方向键的事件带 NumericPad 和 Function 位，这时 AppKit 自己会比 Shift。比较修饰键时
            // 不能把这两位算进去，否则 Cmd+Shift+Left 自己也匹配不上。
            (
                "\u{F702}",
                "\u{F702}",
                arrow(NSEventModifierFlags::Command),
                None,
            ),
            (
                "\u{F702}",
                "\u{F702}",
                arrow(NSEventModifierFlags::Command | NSEventModifierFlags::Shift),
                Some(MOVE_TAB_LEFT),
            ),
            // 变灰的项本来会吃掉按键（见下面的 disabled Cmd+C），只差 Shift 时不能吃。
            (" ", " ", NSEventModifierFlags::Command, None),
            // 不带 Command 的快捷键不装到菜单上：给 Shift+PageUp 设 key equivalent 的话，
            // AppKit 连不带 Shift 的 PageUp 也会吃掉。这两种都要留给 app 和终端。
            ("\u{F72C}", "\u{F72C}", NSEventModifierFlags::Shift, None),
            // 终端要收到的组合键不能被菜单吃掉。
            ("\u{3}", "c", NSEventModifierFlags::Control, None),
            ("t", "t", NSEventModifierFlags::empty(), None),
            ("\u{F72C}", "\u{F72C}", NSEventModifierFlags::empty(), None),
        ];

        let mut failures = Vec::new();
        for &(chars, ignoring, flags, expected) in cases {
            fired.borrow_mut().clear();
            let event = key_event(chars, ignoring, flags, false);
            let handled = main_menu.performKeyEquivalent(&event);
            let got: Vec<u32> = fired.borrow().iter().map(|(id, _)| *id).collect();
            let want: Vec<u32> = expected.into_iter().collect();
            let ok = got == want && handled == expected.is_some();
            println!(
                "{} {ignoring:?} {flags:?}: handled={handled} fired={got:?}",
                if ok { "ok  " } else { "FAIL" }
            );
            if !ok {
                failures.push(ignoring.to_owned());
            }
        }
        // 自动重复：菜单在重复时也会触发，回调要能区分出来，app 才能挡住按住 Cmd+W 连关 tab。
        // 事件经 NSApp 的队列取出来，这样它就是 currentEvent，和真实派发时一样。
        for repeat in [false, true] {
            fired.borrow_mut().clear();
            app.postEvent_atStart(
                &key_event("w", "w", NSEventModifierFlags::Command, repeat),
                true,
            );
            let event = app
                .nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&NSDate::distantPast()),
                    unsafe { NSDefaultRunLoopMode },
                    true,
                )
                .expect("posted event comes back");
            main_menu.performKeyEquivalent(&event);
            let got = fired.borrow().clone();
            let ok = got == [(CLOSE_TAB, repeat)];
            println!(
                "{} isARepeat={repeat}: fired={got:?}",
                if ok { "ok  " } else { "FAIL" }
            );
            if !ok {
                failures.push(format!("repeat={repeat}"));
            }
        }

        // 变灰的菜单项照样吃掉 key equivalent：performKeyEquivalent 返回 YES，命令不执行，
        // 按键也不会再到视图。所以"不可用时交给终端"的命令不能装 key equivalent
        // （docs/design/kelp-shell.md §10.3）。AppKit 改了这个行为时，那一节要重看。
        fired.borrow_mut().clear();
        let event = key_event("c", "c", NSEventModifierFlags::Command, false);
        let handled = main_menu.performKeyEquivalent(&event);
        let got = fired.borrow().clone();
        let ok = handled && got.is_empty();
        println!(
            "{} disabled Cmd+C: handled={handled} fired={got:?}",
            if ok { "ok  " } else { "FAIL" }
        );
        if !ok {
            failures.push("disabled item".to_owned());
        }

        // 随状态变的标题：菜单打开前 AppKit 会 validate（这里用 update 代替打开），标题换成
        // 回调给的；回调说 None 的项保持 spec 里的标题。
        let view = main_menu
            .itemArray()
            .iter()
            .filter_map(|item| item.submenu())
            .find(|menu| menu.title().to_string() == "View")
            .expect("View menu");
        for (state, want) in [(false, "Enter Full Screen"), (true, "Exit Full Screen")] {
            full_screen.set(state);
            view.update();
            let got = |tag| {
                view.itemWithTag(tag as isize)
                    .map(|item| item.title().to_string())
            };
            let titles = (got(FULL_SCREEN), got(PAGE_UP));
            let ok = titles == (Some(want.to_owned()), Some("Scroll Up One Page".to_owned()));
            println!(
                "{} full screen={state}: titles={titles:?}",
                if ok { "ok  " } else { "FAIL" }
            );
            if !ok {
                failures.push(format!("title full screen={state}"));
            }
        }

        assert!(failures.is_empty(), "failed cases: {failures:?}");
        println!("macos_menu: {} cases passed", cases.len() + 5);
    }

    fn arrow(flags: NSEventModifierFlags) -> NSEventModifierFlags {
        flags | NSEventModifierFlags::NumericPad | NSEventModifierFlags::Function
    }

    fn key_event(
        chars: &str,
        ignoring: &str,
        flags: NSEventModifierFlags,
        repeat: bool,
    ) -> objc2::rc::Retained<NSEvent> {
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            0,
            None,
            &NSString::from_str(chars),
            &NSString::from_str(ignoring),
            repeat,
            13,
        )
        .expect("key event")
    }
}
