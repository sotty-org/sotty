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
    use objc2_app_kit::{
        NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSMenu,
    };
    use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSException, NSPoint, NSString};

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
    const SPLIT_RIGHT: u32 = 14; // Cmd+D
    const SPLIT_DOWN: u32 = 15; // Cmd+Shift+D，key 写大写 "D"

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
                        command(SPLIT_RIGHT, "Split Right", key("d", true, false)),
                        command(SPLIT_DOWN, "Split Down", key("D", true, true)),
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
        let throw = Rc::new(Cell::new(false));
        let thrower = throw.clone();
        let _menu = MenuBar::install(
            &spec,
            move |id, repeat| {
                sink.borrow_mut().push((id, repeat));
                if id == OPEN && thrower.get() {
                    // 模拟 AppKit 匹配途中抛 ObjC 异常。
                    // SAFETY: userInfo 为空，名字和原因是字符串。
                    let exception = unsafe {
                        NSException::exceptionWithName_reason_userInfo(
                            &NSString::from_str("KelpTest"),
                            Some(&NSString::from_str("thrown from a menu command")),
                            None,
                        )
                    };
                    exception.raise();
                }
            },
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
            // 字母带 Shift 时字符本身就是大写："D" 加 Shift 的项只认 Cmd+Shift+D。
            ("d", "d", NSEventModifierFlags::Command, Some(SPLIT_RIGHT)),
            (
                "D",
                "D",
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
                Some(SPLIT_DOWN),
            ),
            // Caps Lock 开着（实测）：Cmd+D 照样是 Split Right，Cmd+Shift+D 照样是 Split Down。
            // 不管字符是大写还是小写，只要没按 Shift 就不会是 Split Down：AppKit 开着 Caps Lock
            // 时按小写匹配，只差 Shift 的 "D" 项也藏起来了。
            (
                "d",
                "d",
                NSEventModifierFlags::Command | NSEventModifierFlags::CapsLock,
                Some(SPLIT_RIGHT),
            ),
            (
                "D",
                "d",
                NSEventModifierFlags::Command | NSEventModifierFlags::CapsLock,
                Some(SPLIT_RIGHT),
            ),
            (
                "D",
                "D",
                NSEventModifierFlags::Command | NSEventModifierFlags::CapsLock,
                Some(SPLIT_RIGHT),
            ),
            (
                "D",
                "D",
                NSEventModifierFlags::Command
                    | NSEventModifierFlags::Shift
                    | NSEventModifierFlags::CapsLock,
                Some(SPLIT_DOWN),
            ),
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
        // 变灰的 Cmd+Shift+Space 自己被按下时也一样吃掉；只差 Shift 时才放行（上面的用例）。
        fired.borrow_mut().clear();
        let event = key_event(
            " ",
            " ",
            NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
            false,
        );
        let handled = main_menu.performKeyEquivalent(&event);
        let got = fired.borrow().clone();
        let ok = handled && got.is_empty();
        println!(
            "{} disabled Cmd+Shift+Space: handled={handled} fired={got:?}",
            if ok { "ok  " } else { "FAIL" }
        );
        if !ok {
            failures.push("disabled exact item".to_owned());
        }

        // 真实的派发路径：NSApp 的 sendEvent: 要把带 Command 的按键交给主菜单的
        // performKeyEquivalent:，也就是 KelpMainMenu 的那个。用 Cmd+Return 确认走到了：
        // 只有经过它，排在前面的 Cmd+Shift+Return 才不会抢先。没有窗口，事件不会到别处。
        fired.borrow_mut().clear();
        app.sendEvent(&key_event("\r", "\r", NSEventModifierFlags::Command, false));
        let got: Vec<u32> = fired.borrow().iter().map(|(id, _)| *id).collect();
        let ok = got == [OPEN];
        println!(
            "{} NSApp sendEvent Cmd+Return: fired={got:?}",
            if ok { "ok  " } else { "FAIL" }
        );
        if !ok {
            failures.push("sendEvent".to_owned());
        }

        // 匹配途中抛了 ObjC 异常：AppKit 平时记日志接着跑，藏起来的 key equivalent 不能一直丢着。
        // Cmd+Return 会先藏起 Cmd+Shift+Return，再触发 Open，Open 的回调抛异常。
        fired.borrow_mut().clear();
        throw.set(true);
        let event = key_event("\r", "\r", NSEventModifierFlags::Command, false);
        let caught = objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
            main_menu.performKeyEquivalent(&event)
        }))
        .is_err();
        throw.set(false);
        let zoom = shell_item(&main_menu, ZOOM_PANE)
            .keyEquivalent()
            .to_string();
        let ok = caught && zoom == "\r";
        println!(
            "{} exception: caught={caught} Zoom Pane key={zoom:?}",
            if ok { "ok  " } else { "FAIL" }
        );
        if !ok {
            failures.push("exception".to_owned());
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

        // 上面所有用例跑完，每一项的 key equivalent 和修饰键都和 spec 一样：藏起来的都装回了。
        // 平台自己加的 Hide、Hide Others、Minimize 也一样。
        let before = failures.len();
        let mut installed = Vec::new();
        let top: Vec<_> = main_menu
            .itemArray()
            .iter()
            .filter_map(|item| item.submenu())
            .collect();
        let quit = command(QUIT, "Quit Kelp", spec.quit.1.clone());
        let app_items = spec.app_items.iter().chain([&quit]);
        let menus = std::iter::once((&top[0], app_items.collect::<Vec<_>>())).chain(
            spec.menus
                .iter()
                .zip(&top[1..])
                .map(|(m, ns)| (ns, m.items.iter().collect())),
        );
        for (ns, items) in menus {
            for item in items {
                let MenuItemSpec::Command { id, shortcut, .. } = item else {
                    continue;
                };
                let want = match shortcut {
                    Some(k) if k.command => (k.key.clone(), Some(mask(k))),
                    _ => (String::new(), None),
                };
                installed.push((*id, ns.itemWithTag(*id as isize), want));
            }
        }
        for (id, item, (key, mask)) in installed {
            let item = item.unwrap_or_else(|| panic!("item {id} missing"));
            let got = item.keyEquivalent().to_string();
            let got_mask = item.keyEquivalentModifierMask();
            let ok = got == key && mask.is_none_or(|m| m == got_mask);
            if !ok {
                println!("FAIL item {id}: key={got:?} mask={got_mask:?}, want {key:?} {mask:?}");
                failures.push(format!("restored {id}"));
            }
        }
        for (title, key, mask) in [
            ("Hide Kelp", "h", NSEventModifierFlags::Command),
            (
                "Hide Others",
                "h",
                NSEventModifierFlags::Command | NSEventModifierFlags::Option,
            ),
        ] {
            let item = top[0]
                .itemWithTitle(&NSString::from_str(title))
                .expect(title);
            let (got, got_mask) = (
                item.keyEquivalent().to_string(),
                item.keyEquivalentModifierMask(),
            );
            if got != key || got_mask != mask {
                println!("FAIL {title}: key={got:?} mask={got_mask:?}, want {key:?} {mask:?}");
                failures.push(format!("restored {title}"));
            }
        }
        let window = top
            .iter()
            .find(|m| m.title().to_string() == "Window")
            .unwrap();
        let minimize = window
            .itemWithTitle(&NSString::from_str("Minimize"))
            .expect("Minimize");
        if minimize.keyEquivalent().to_string() != "m" {
            failures.push("restored Minimize".to_owned());
        }
        println!(
            "{} every key equivalent matches the spec",
            if failures.len() == before {
                "ok  "
            } else {
                "FAIL"
            }
        );

        assert!(failures.is_empty(), "failed cases: {failures:?}");
        println!("macos_menu: {} cases passed", cases.len() + 9);
    }

    fn mask(k: &KeyEquivalent) -> NSEventModifierFlags {
        let mut mask = NSEventModifierFlags::empty();
        for (on, flag) in [
            (k.command, NSEventModifierFlags::Command),
            (k.shift, NSEventModifierFlags::Shift),
            (k.option, NSEventModifierFlags::Option),
            (k.control, NSEventModifierFlags::Control),
        ] {
            if on {
                mask |= flag;
            }
        }
        mask
    }

    fn shell_item(main_menu: &NSMenu, id: u32) -> objc2::rc::Retained<objc2_app_kit::NSMenuItem> {
        main_menu
            .itemArray()
            .iter()
            .filter_map(|item| item.submenu())
            .find_map(|menu| menu.itemWithTag(id as isize))
            .expect("item")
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
