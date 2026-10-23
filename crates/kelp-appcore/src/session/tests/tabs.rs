use super::*;

#[test]
fn the_tab_menu_takes_the_directory_from_the_clicked_tab() {
    // 第一个 tab：没有来源。
    let mut ids = TabIds::default();
    let mut first = TabList::default();
    assert_eq!(place_new_tab(&mut first, None, ids.alloc()), None);
    // A、B、C 三个 tab，活动的是 A。
    let [a, b, c] = [ids.alloc(), ids.alloc(), ids.alloc()];
    let three = || {
        let mut tabs = TabList::default();
        for id in [a, b, c] {
            tabs.open(id);
        }
        tabs.select_index(0);
        (tabs, [a, b, c])
    };
    let (mut tabs, [a, b, c]) = three();
    assert_eq!(tabs.active(), Some(a));
    // 在非活动的 B 上右键选 New Tab 或 Duplicate Tab：插在 B 右边，从 B 取，不是活动的 A。
    for item in [Item::NewTab, Item::DuplicateTab] {
        let Some(TabMenuAction::OpenAfter(after)) = tab_menu_action(item, b) else {
            panic!("{item:?} does not open a tab");
        };
        let (mut tabs, _) = three();
        let new = ids.alloc();
        let source = place_new_tab(&mut tabs, Some(after), new);
        assert_eq!(source, Some(b), "{item:?}");
        let order: Vec<TabId> = tabs.iter().collect();
        assert_eq!(order, [a, b, new, c], "{item:?}");
    }
    // ⌘T：插在活动 tab 右边，从活动 tab 取。
    let new = ids.alloc();
    let source = place_new_tab(&mut tabs, None, new);
    assert_eq!(source, Some(a));
    assert_eq!(tabs.iter().collect::<Vec<_>>(), [a, new, b, c]);
}

/// 改名作用于 tab：tab 里每个 pane 都显示这个名字，焦点换到哪个 pane 都一样。
#[test]
#[cfg(unix)]
fn renaming_names_every_pane_of_the_tab() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    let second = split_fake(&mut app, first.tab, "exec sleep 30");
    let other = open_fake_tab(&mut app, "exec sleep 30", None);
    app.rename_tab(first.tab, Some("work"));
    let title = |p: PaneId| app.panes.get(p).map(|p| p.title.clone());
    assert_eq!(title(first.pane).as_deref(), Some("work"));
    assert_eq!(title(second.pane).as_deref(), Some("work"));
    assert_ne!(title(other.pane).as_deref(), Some("work"));
}

/// 关掉一个窗口的最后一个 tab：还有别的窗口时只关这个窗口，不问；只剩它时退出。
#[test]
#[cfg(target_os = "macos")]
fn closing_the_last_tab_closes_only_its_window() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0, ChromeMode::Drawn);
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let second = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    drain(&mut h.app, |_| {});

    h.app.close_tab(second.tab);
    let seen = effects(&mut h.app);
    assert!(
        seen.contains(&format!("Window({WIN2:?}, Close)")),
        "{seen:?}"
    );
    assert!(
        !seen
            .iter()
            .any(|e| e.contains("Quit") || e.contains("ShowSheet"))
    );
    h.app.detach_window(WIN2);

    h.app.close_tab(first.tab);
    let seen = effects(&mut h.app);
    assert!(seen.contains(&"App(Quit)".to_owned()), "{seen:?}");
    assert!(!seen.iter().any(|e| e.contains("Close")), "{seen:?}");
}

/// 同一个窗口里 move_tab 的 index 是"插在哪一格"：往后挪时自己空出来的那格不算。
#[test]
#[cfg(target_os = "macos")]
fn moving_a_tab_within_its_window_inserts_before_the_slot() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let [a, b, c] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    h.app.move_tab(a, WIN, 2);
    assert_eq!(h.tabs(WIN), [b, a, c]);
    h.app.move_tab(c, WIN, 0);
    assert_eq!(h.tabs(WIN), [c, b, a]);
    h.app.move_tab(c, WIN, 3);
    assert_eq!(h.tabs(WIN), [b, a, c]);
}

/// index 是插到哪一格：插在第 index 个 tab 前面，超出时放到最后。
#[test]
#[cfg(target_os = "macos")]
fn a_split_pane_lands_in_the_given_slot() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let (a, b, c) = split_tab_then_another(&mut h);
    h.app.move_pane_to_tab(WIN, b.pane, 0);
    let first = h.app.panes.tab_of(b.pane).unwrap();
    assert_eq!(h.tabs(WIN), [first, a.tab, c.tab]);
    assert_eq!(h.app.active_tab(WIN), Some(first));

    let d = split_fake(&mut h.app, a.tab, "exec sleep 30");
    h.app.move_pane_to_tab(WIN, d.pane, 99);
    let last = h.app.panes.tab_of(d.pane).unwrap();
    assert_eq!(h.tabs(WIN), [first, a.tab, c.tab, last]);
    assert_eq!(h.app.active_tab(WIN), Some(last));
}

/// 唯一的 pane 挪的是整个 tab，index 也按挪之前的列表算：落在它自己前面或后面那一格就是
/// 不动（kelp.h 的 kelp_pane_move_to_tab，Swift 照落点直接传）。
#[test]
#[cfg(target_os = "macos")]
fn a_lone_pane_moves_its_whole_tab() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
    for index in [0, 1] {
        h.app.move_pane_to_tab(WIN, a.pane, index);
        assert_eq!(h.tabs(WIN), [a.tab, b.tab, c.tab], "slot {index}");
    }
    h.app.move_pane_to_tab(WIN, a.pane, 2);
    assert_eq!(h.tabs(WIN), [b.tab, a.tab, c.tab]);
    h.app.move_pane_to_tab(WIN, a.pane, 99);
    assert_eq!(h.tabs(WIN), [b.tab, c.tab, a.tab]);
    assert_eq!(
        h.app.panes.tab_of(a.pane),
        Some(a.tab),
        "the tab itself moved"
    );
}

/// 同一个窗口里拆出焦点 pane：原来的 tab 马上退到后面，接过焦点的 pane 不报获得焦点再
/// 报失去焦点；拆出来的 pane 报获得焦点。拆的不是焦点 pane 时，原来的焦点 pane 照切 tab
/// 报失去焦点。
#[test]
#[cfg(target_os = "macos")]
fn moving_a_pane_out_reports_focus_once() {
    use crate::fake_core::Call;
    let focus = |t: &FakeTab| -> Vec<bool> {
        let calls = std::mem::take(&mut *t.calls.lock().unwrap());
        calls
            .into_iter()
            .filter_map(|c| match c {
                Call::Focus(f) => Some(f),
                _ => None,
            })
            .collect()
    };
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let (a, b, _) = split_tab_then_another(&mut h);
    h.app.focus_changed(WIN, true);
    drain(&mut h.app, |_| {});
    let _ = (focus(&a), focus(&b));
    h.app.move_pane_to_tab(WIN, b.pane, 1);
    assert_eq!(focus(&a), Vec::<bool>::new());
    assert_eq!(focus(&b), [true]);

    // 回到 A 再分一个 pane d（焦点在 d），拆 a：a 不是焦点 pane，d 照切 tab 报失去焦点。
    h.app.switch_tab(WIN, |tabs| {
        tabs.select_index(0);
    });
    let d = split_fake(&mut h.app, a.tab, "exec sleep 30");
    let _ = (focus(&a), focus(&d));
    h.app.move_pane_to_tab(WIN, a.pane, 1);
    assert_eq!(focus(&d), [false]);
    assert_eq!(focus(&a), [true]);
}

/// pane 可以在别的窗口里：拆出来放进目标窗口，原来的窗口留下剩下的 pane。原来的窗口被
/// 挪空时关掉它（CLOSE_WINDOW），目标窗口还在，不会是退出。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_moves_to_another_window() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0, ChromeMode::Native);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = split_fake(&mut h.app, a.tab, "exec sleep 30");
    drain(&mut h.app, |_| {});
    h.app.move_pane_to_tab(WIN2, b.pane, 0);
    let moved = h.app.panes.tab_of(b.pane).unwrap();
    assert_eq!(h.tabs(WIN2), [moved]);
    assert_eq!(h.app.active_tab(WIN2), Some(moved));
    assert_eq!(h.tabs(WIN), [a.tab]);
    assert_eq!(h.app.panes.tree(a.tab).unwrap().panes(), [a.pane]);
    let seen = effects(&mut h.app);
    assert!(
        !seen
            .iter()
            .any(|e| e.contains("Close") || e.contains("Quit")),
        "{seen:?}"
    );

    h.app.move_pane_to_tab(WIN2, a.pane, 99);
    assert_eq!(h.tabs(WIN2), [moved, a.tab]);
    let seen = effects(&mut h.app);
    assert!(
        seen.contains(&format!("Window({WIN:?}, Close)")),
        "{seen:?}"
    );
    assert!(!seen.iter().any(|e| e.contains("Quit")), "{seen:?}");
}

/// 拆出来的 pane 不带走 tab 起的名字，留下的 pane 还叫原来的名字；整个 tab 挪过去时名字
/// 留着。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_moved_out_drops_the_tab_name() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let (a, b, c) = split_tab_then_another(&mut h);
    h.app.rename_tab(a.tab, Some("work"));
    h.app.rename_tab(c.tab, Some("logs"));
    h.app.perform(WIN, Action::MovePaneToNewTab);
    let title = |h: &Offscreen, pane| {
        h.app
            .panes
            .get(pane)
            .unwrap()
            .custom_title()
            .map(str::to_owned)
    };
    assert_eq!(title(&h, b.pane), None);
    assert_eq!(title(&h, a.pane).as_deref(), Some("work"));

    h.app.move_pane_to_tab(WIN, c.pane, 0);
    assert_eq!(h.app.panes.tab_of(c.pane), Some(c.tab));
    assert_eq!(title(&h, c.pane).as_deref(), Some("logs"));
}
