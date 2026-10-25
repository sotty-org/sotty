use super::*;

#[test]
fn confirming_the_program_title_unchanged_is_not_a_rename() {
    assert!(keeps_program_title(None, "vim", "vim"));
    assert!(!keeps_program_title(None, "vim", "editor"));
    assert!(!keeps_program_title(None, "vim", ""));
    // 两头多敲了空格、带着 agent 的状态字形或看不见的字符，存下来也是 "vim"，算原样确认。
    assert!(keeps_program_title(None, "vim", "  vim "));
    assert!(keeps_program_title(None, "vim", "✳ vim"));
    assert!(keeps_program_title(None, "vim", "v\u{200B}im"));
    // 已经起过名字：原样确认就是保留这个名字，清空才恢复。
    assert!(!keeps_program_title(Some("editor"), "editor", "editor"));
}

/// 编辑期间程序把标题从 vim 改成了 bash：原样提交预填的 vim 不是起名字。接线见
/// `renaming_keeps_the_program_title_when_unchanged`。
#[test]
fn keeps_program_title_compares_with_the_prefill() {
    assert!(keeps_program_title(None, "vim", "vim"));
    assert!(!keeps_program_title(None, "vim", "bash"));
}

#[test]
fn the_tab_menu_acts_on_the_clicked_tab() {
    let b = TabIds::default().alloc();
    assert_eq!(
        tab_menu_action(Item::RenameTab, b),
        Some(TabMenuAction::Rename(b))
    );
    assert_eq!(
        tab_menu_action(Item::CloseTab, b),
        Some(TabMenuAction::Close(b))
    );
    assert_eq!(
        tab_menu_action(Item::CloseOtherTabs, b),
        Some(TabMenuAction::CloseOthers(b))
    );
    assert_eq!(
        tab_menu_action(Item::CloseTabsAfter, b),
        Some(TabMenuAction::CloseAfter(b))
    );
    // 终端区域的几项，和不看被点的 tab 的挪 tab 栏
    for grid_only in [
        Item::Copy,
        Item::Paste,
        Item::SelectAll,
        Item::OpenLink,
        Item::CopyLink,
        Item::MoveTabsTop,
        Item::MoveTabsLeft,
        Item::MoveTabsRight,
    ] {
        assert_eq!(tab_menu_action(grid_only, b), None, "{grid_only:?}");
    }
}

/// 终端区右键菜单的命令项：两个 Split 分别往右、往下分；链接两项和 tab 菜单的项不是命令。
#[test]
fn the_grid_menu_maps_items_to_commands() {
    for (item, action) in [
        (Item::Copy, Action::Copy),
        (Item::Paste, Action::Paste),
        (Item::SelectAll, Action::SelectAll),
        (Item::SplitRight, Action::Split(SplitDir::Right)),
        (Item::SplitDown, Action::Split(SplitDir::Down)),
        (Item::MovePaneToNewTab, Action::MovePaneToNewTab),
    ] {
        assert_eq!(grid_menu_action(item), Some(action), "{item:?}");
    }
    for other in [
        Item::OpenLink,
        Item::CopyLink,
        Item::CloseTab,
        Item::MoveTabsTop,
    ] {
        assert_eq!(grid_menu_action(other), None, "{other:?}");
    }
}

#[test]
fn web_links_with_userinfo_need_confirmation() {
    assert_eq!(
        link_action("https://github.com@evil.example/login"),
        LinkAction::Confirm {
            scheme: "https".into()
        }
    );
    assert_eq!(
        authority("//github.com@evil.example/x"),
        Some(Authority {
            userinfo: Some("github.com"),
            host: "evil.example"
        })
    );
    assert_eq!(link_action("https:///nohost"), LinkAction::Refuse);
    let detail = confirm_detail("https://github.com@evil.example/login", "https");
    assert!(
        detail.starts_with("Scheme: https\nHost: evil.example\n"),
        "{detail}"
    );
    assert!(detail.contains("goes to evil.example"), "{detail}");
}

#[test]
fn backslash_and_non_ascii_hosts_need_confirmation() {
    // 看起来是 github.com，浏览器却去 evil.example。
    let tricky = "https://evil.example\\@github.com/";
    assert_eq!(
        link_action(tricky),
        LinkAction::Confirm {
            scheme: "https".into()
        }
    );
    let detail = confirm_detail(tricky, "https");
    assert!(detail.contains("Host: evil.example\n"), "{detail}");
    assert!(detail.contains("backslash"), "{detail}");
    // 西里尔字母 а 冒充 apple.com：显示 punycode，并且要确认。
    let homograph = "https://\u{0430}pple.com/";
    assert_eq!(
        link_action(homograph),
        LinkAction::Confirm {
            scheme: "https".into()
        }
    );
    assert!(confirm_detail(homograph, "https").contains("Host: xn--pple-43d.com"));
    assert_eq!(
        link_action("https://ex%61mple.com/"),
        LinkAction::Confirm {
            scheme: "https".into()
        }
    );
    // 路径里的反斜杠和非 ASCII 不影响 host。
    assert_eq!(
        link_action("https://example.com/a\\b/中文"),
        LinkAction::Open
    );
}

#[test]
fn links_open_only_web_urls_directly() {
    assert_eq!(link_action("https://example.com"), LinkAction::Open);
    assert_eq!(link_action("HTTP://example.com"), LinkAction::Open);
    // file: 只在 Finder 里显示，百分号编码要解开。
    assert_eq!(
        link_action("file:///Applications/X.app"),
        LinkAction::Reveal("/Applications/X.app".into())
    );
    assert_eq!(
        link_action("file://localhost/tmp/a%20b.command?x#y"),
        LinkAction::Reveal("/tmp/a b.command".into())
    );
    // 别的主机、相对路径、坏编码、NUL 都拒绝。
    assert_eq!(link_action("file://evil.example/tmp/x"), LinkAction::Refuse);
    assert_eq!(link_action("file:relative"), LinkAction::Refuse);
    assert_eq!(link_action("file:///tmp/%zz"), LinkAction::Refuse);
    assert_eq!(link_action("file:///tmp/a%00b"), LinkAction::Refuse);
    // 其他 scheme 要确认。
    assert_eq!(
        link_action("mailto:a@b.c"),
        LinkAction::Confirm {
            scheme: "mailto".into()
        }
    );
    assert_eq!(
        link_action("x-apple-systempreferences:com.apple.preference"),
        LinkAction::Confirm {
            scheme: "x-apple-systempreferences".into()
        }
    );
    // 不是合法 URI 的直接拒绝。
    assert_eq!(link_action("no-scheme"), LinkAction::Refuse);
    assert_eq!(link_action("-a:b"), LinkAction::Refuse);
    assert_eq!(link_action(":nothing"), LinkAction::Refuse);
}

#[test]
fn visible_in_needs_every_edge_inside() {
    let area = Rect::new(10.0, 20.0, 100.0, 50.0);
    assert!(visible_in(area, Rect::new(10.0, 20.0, 100.0, 50.0)));
    assert!(visible_in(area, Rect::new(30.0, 30.0, 20.0, 10.0)));
    for r in [
        Rect::new(9.0, 30.0, 20.0, 10.0),
        Rect::new(91.0, 30.0, 20.0, 10.0),
        Rect::new(30.0, 19.0, 20.0, 10.0),
        Rect::new(30.0, 61.0, 20.0, 10.0),
    ] {
        assert!(!visible_in(area, r), "{r:?}");
    }
}

/// 后台 tab 的输入框用常规字重，和它画出来的标题一样；侧栏滚走、标题没有完整露出来的
/// tab 先滚到完整露出来再开始编辑；侧栏矮得放不下一行时不开始。
#[test]
#[cfg(target_os = "macos")]
fn renaming_a_background_or_scrolled_tab() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 300), 1.0);
    let tabs = (0..14)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect::<Vec<_>>();
    h.app.render(WIN);
    edits(&mut h.app);

    let back = tabs[tabs.len() - 2].tab;
    h.app.begin_rename(back);
    let id = match edits(&mut h.app).as_slice() {
        [Edit::Begin(id, _, _, weight, _)] => {
            assert_eq!(*weight, tabbar::title_font_weight(false));
            *id
        }
        other => panic!("{other:?}"),
    };
    h.app
        .main_message(MainMsg::InlineEditEnded { id, text: None });
    assert_eq!(ws(&h.app).renaming_tab(), None);

    let first = |app: &Session| {
        let w = app.windows.view(WIN).unwrap();
        let l = ws(app).tab_layout(w);
        (l.area, l.tabs[0].title_for(true))
    };
    let (area, title) = first(&h.app);
    assert!(!visible_in(area, title), "the first tab is scrolled away");
    h.app.begin_rename(tabs[0].tab);
    let (area, title) = first(&h.app);
    assert!(visible_in(area, title), "scrolled into view");
    match edits(&mut h.app).as_slice() {
        [Edit::Begin(_, rect, ..)] => assert_eq!(*rect, title),
        other => panic!("{other:?}"),
    }
    assert_eq!(ws(&h.app).renaming_tab(), Some(tabs[0].tab));

    // 侧栏矮得放不下一行：滚也露不全，不开始。
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 50), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    h.app.render(WIN);
    edits(&mut h.app);
    let (area, title) = first(&h.app);
    assert!(!visible_in(area, title), "{area:?} {title:?}");
    h.app.begin_rename(tab);
    assert_eq!(edits(&mut h.app), []);
    assert_eq!(ws(&h.app).renaming_tab(), None);
}

/// 终端区的右键菜单：tab 有两个以上 pane 时 Move Pane to New Tab 可用，选了拆焦点 pane。
#[test]
#[cfg(target_os = "macos")]
fn the_grid_menu_moves_the_pane() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let (a, b, c) = split_tab_then_another(&mut h);
    drain(&mut h.app, |_| {});
    assert!(h.app.grid_context_menu(WIN, (200.0, 200.0), false));
    let mut facts = None;
    drain(&mut h.app, |effect| {
        if let Effect::Window(_, WindowEffect::PopupMenu { facts: f, .. }) = effect {
            facts = Some(f);
        }
    });
    assert!(facts.unwrap().splits);
    h.app
        .context_command(context_menu::id(Item::MovePaneToNewTab));
    let new = h.app.panes.tab_of(b.pane).unwrap();
    assert_eq!(h.tabs(WIN), [a.tab, new, c.tab]);

    assert!(h.app.grid_context_menu(WIN, (200.0, 200.0), false));
    let mut facts = None;
    drain(&mut h.app, |effect| {
        if let Effect::Window(_, WindowEffect::PopupMenu { facts: f, .. }) = effect {
            facts = Some(f);
        }
    });
    assert!(!facts.unwrap().splits);
}
