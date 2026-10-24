use super::*;

#[test]
fn inactive_windows_use_the_inactive_chrome_background() {
    let ui = Theme::light().ui;
    assert_eq!(chrome_colors(&ui, true, false), ui);
    let inactive = chrome_colors(&ui, false, false);
    assert_eq!(inactive.tab_bar_bg, ui.chrome_inactive_bg);
    assert_eq!(inactive.text, ui.text);
    assert_eq!(inactive.tab_active_bg, ui.tab_active_bg);
    // 玻璃侧栏不画底色，失焦时也不画；别的颜色不变
    for focused in [true, false] {
        let glass = chrome_colors(&ui, focused, true);
        assert_eq!(glass.tab_bar_bg.a, 0, "{focused}");
        assert_eq!(glass.text, ui.text);
        assert_eq!(glass.tab_active_bg, ui.tab_active_bg);
    }
}

/// Native：原生 tab 栏上点 × 关一个在跑任务的 tab，和 ⌘W 一样先问，答之前 tab 还在。
#[test]
#[cfg(target_os = "macos")]
fn native_close_asks_about_a_busy_tab() {
    let mut h = native_window(TabPlacement::Top);
    let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
    wait_until("sleep holds the foreground", || {
        h.app.panes.get(busy.pane).is_some_and(Pane::is_running)
    });
    drain(&mut h.app, |_| {});
    h.app.tab_close(WIN, busy.tab);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].1, "Close tab?");
    assert!(
        ws(&h.app).tabs.iter().any(|t| t == busy.tab),
        "kept until answered"
    );
}

/// Drawn：原生 tab 栏和侧栏的调用一律不算数：tab 不关、不开、不挪、不改名，不弹菜单，侧栏不变，
/// 也不写状态文件。`kelp_tab_select` 例外：点 agent 的通知要切过去，两种 chrome 都切。
#[test]
#[cfg(target_os = "macos")]
fn drawn_chrome_ignores_native_tab_calls() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kelp/state.toml");
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.state_path = Some(path.clone());
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let second = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let tabs = |app: &Session| {
        (
            ws(app).tabs.iter().collect::<Vec<_>>(),
            ws(app).tabs.active(),
        )
    };
    let before = tabs(&h.app);
    let sidebar = ws(&h.app).sidebar;
    drain(&mut h.app, |_| {});

    h.app.tab_close(WIN, second.tab);
    h.app.tab_new(WIN);
    h.app.tab_move(WIN, first.tab, 1);
    h.app.tab_renamed(WIN, first.tab, "renamed", "");
    h.app.tab_context_menu_native(WIN, first.tab);
    h.app.tab_bar_context_menu_native(WIN);
    h.app.sidebar_changed(WIN, 250.0, !sidebar.collapsed);

    assert_eq!(tabs(&h.app), before);
    assert_eq!(
        h.app.panes.focused(first.tab).and_then(Pane::custom_title),
        None,
        "not renamed"
    );
    assert_eq!(ws(&h.app).sidebar, sidebar);
    assert!(!path.exists(), "state file untouched");
    let mut shown = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(
            _,
            e @ (WindowEffect::PopupMenu { .. }
            | WindowEffect::ShowSheet { .. }
            | WindowEffect::BeginTabRename(_)),
        ) = effect
        {
            shown.push(format!("{e:?}"));
        }
    });
    assert_eq!(shown, Vec::<String>::new());

    h.app.tab_select(WIN, first.tab);
    assert_eq!(
        ws(&h.app).tabs.active(),
        Some(first.tab),
        "select works on drawn"
    );
}

/// Drawn 窗口也发 tab 列表（无障碍、点通知切 tab 用），不发原生布局。建好、加 tab、关 tab、
/// 改名各发一次；没变化、拖动预览、侧栏滑动的时候不发。
#[test]
#[cfg(target_os = "macos")]
fn drawn_windows_send_the_tab_list() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    let sent = |app: &mut Session| {
        let fx = native_fx(app);
        assert!(
            !fx.iter().any(|f| matches!(f, NativeFx::Layout(_))),
            "{fx:?}"
        );
        fx.into_iter()
            .filter_map(|f| match f {
                NativeFx::Tabs(tabs, active) => Some((tabs, active)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(sent(&mut h.app), [(vec![], None)], "built");
    assert_eq!(sent(&mut h.app), [], "unchanged");
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let added = sent(&mut h.app);
    assert_eq!(added.len(), 1, "{added:?}");
    assert_eq!(added[0].1, Some(a.tab));
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    assert_eq!(sent(&mut h.app).len(), 1);
    h.app.close_tab(b.tab);
    let closed = sent(&mut h.app);
    assert_eq!(closed.len(), 1, "{closed:?}");
    assert_eq!(closed[0].0.iter().map(|t| t.0).collect::<Vec<_>>(), [a.tab]);
    h.app.rename_tab(a.tab, Some("renamed"));
    let renamed = sent(&mut h.app);
    assert_eq!(renamed.len(), 1, "{renamed:?}");
    assert_eq!(renamed[0].0, [(a.tab, "renamed".to_owned())]);

    // 拖动预览：按住活动 tab 往上拖，其他 tab 让位，列表不变。
    let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    assert_eq!(sent(&mut h.app).len(), 1);
    let (scale, rect) = {
        let w = ws(&h.app);
        let v = w.view.as_ref().unwrap();
        (v.scale, w.tab_layout(v).tabs[1].tab)
    };
    let at = |x: f32, y: f32| (f64::from(x) * scale, f64::from(y) * scale);
    let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    let left = Some(kelp_core::MouseButton::Left);
    h.app.pointer_moved(WIN, at(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, at(x, y - rect.h));
    assert!(ws(&h.app).dragged_tab().is_some(), "dragging");
    h.app.render(WIN);
    assert_eq!(sent(&mut h.app), [], "drag preview");
    h.app.mouse_button(WIN, left, false, None);
    let dropped = sent(&mut h.app);
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(
        dropped[0].0.iter().map(|t| t.0).collect::<Vec<_>>(),
        [c.tab, a.tab]
    );

    // 侧栏滑动：收起、展开的动画每一帧都不发。
    for _ in 0..2 {
        h.app.perform(WIN, Action::ToggleSidebar);
        for frame in 0..5 {
            h.app.render(WIN);
            // 动画 200 ms，第一帧还在中途：证明下面量到的是动画中的帧。
            if frame == 0 {
                assert!(ws(&h.app).sidebar_anim.is_some(), "the sidebar is sliding");
            }
            assert_eq!(sent(&mut h.app), [], "sidebar slide");
        }
    }
}

/// 分屏：bypass 跟着显示出来的那个状态走。一个 pane 等权限、另一个 pane 带着 bypass 在
/// 干活，tab 上是"等权限"，不能再加一行 bypass。
#[test]
#[cfg(target_os = "macos")]
fn a_split_tab_takes_bypass_from_the_pane_it_shows() {
    use kelp_agents::process::DetectedAgent;
    use kelp_agents::{AgentState, BlockedReason};
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let asking = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let bold = split_fake(&mut h.app, asking.tab, "exec sleep 30");
    let detected = DetectedAgent {
        kind: kelp_agents::AgentKind::Claude,
        pid: 10,
        version: None,
        bypass: true,
    };
    h.app
        .panes
        .get_mut(bold.pane)
        .unwrap()
        .agent
        .on_detected(Some(detected), None, Instant::now());
    report(&mut h.app, bold.pane, AgentState::Working);
    let permission = Some(BlockedReason::Permission);
    report(&mut h.app, asking.pane, AgentState::Blocked(permission));
    let shown = h.app.tab_shown(asking.tab, Instant::now());
    assert_eq!(shown.status, Some(TabStatus::Blocked(permission)));
    assert!(!shown.bypass, "bypass belongs to the other pane");
    // 等权限的那个 pane 回到 idle：显示的是带 bypass 的那个 pane 在干活。
    report(&mut h.app, asking.pane, AgentState::Idle);
    let shown = h.app.tab_shown(asking.tab, Instant::now());
    assert_eq!(shown.status, Some(TabStatus::Working));
    assert!(shown.bypass);
}

/// Native：建窗口时发一次布局和空的 tab 列表；之后变了才发，每次同步最多一次；Drawn 只发 tab
/// 列表，不发布局（见 [`drawn_windows_send_the_tab_list`]）。
#[test]
#[cfg(target_os = "macos")]
fn native_tabs_are_sent_once_per_change() {
    let mut h = native_window(TabPlacement::Left);
    let layout = TabLayout {
        placement: TabPlacement::Left,
        collapsed: false,
        sidebar_glass: Config::default().window.sidebar_glass,
        width: 300.0,
    };
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Layout(layout), NativeFx::Tabs(Vec::new(), None)]
    );
    assert_eq!(native_fx(&mut h.app), [], "nothing changed");

    let a = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    let title = |app: &Session, tab| app.panes.focused(tab).unwrap().title.clone();
    let ta = title(&h.app, a);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(vec![(a, ta.clone())], Some(a))]
    );
    assert_eq!(native_fx(&mut h.app), []);

    h.app.tab_renamed(WIN, a, "build", &ta);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(vec![(a, "build".into())], Some(a))]
    );

    let b = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    ws_mut(&mut h.app).tabs.select_index(1);
    let tb = title(&h.app, b);
    native_fx(&mut h.app);
    h.app.tab_select(WIN, a);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(
            vec![(a, "build".into()), (b, tb.clone())],
            Some(a)
        )],
        "a select shows up in the same call"
    );
    h.app.tab_move(WIN, b, 99);
    assert_eq!(native_fx(&mut h.app), [], "already last");
    h.app.tab_move(WIN, b, 0);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(vec![(b, tb), (a, "build".into())], Some(a))]
    );

    // 快照之后关掉的 tab、别的窗口：什么都不做。
    let gone = TabId::from_raw(999);
    h.app.tab_select(WIN, gone);
    h.app.tab_move(WIN, gone, 0);
    h.app.tab_renamed(WIN, gone, "x", "");
    h.app.tab_close(WIN, gone);
    h.app.tab_context_menu_native(WIN, gone);
    h.app.tab_select(WindowId(99), b);
    assert_eq!(native_fx(&mut h.app), []);

    let mut drawn = offscreen(session(&clipboard(), Arc::new(NoWake)));
    assert_eq!(
        native_fx(&mut drawn.app),
        [NativeFx::Tabs(Vec::new(), None)]
    );
    let tab = open_fake_tab(&mut drawn.app, "exec sleep 30", None).tab;
    let fx = native_fx(&mut drawn.app);
    assert!(
        matches!(&fx[..], [NativeFx::Tabs(tabs, Some(active))] if tabs.len() == 1 && *active == tab),
        "drawn chrome sends the tab list only: {fx:?}"
    );
}

/// Native：agent 的状态变了也发，带上状态和 tooltip；没变不再发。
#[test]
#[cfg(target_os = "macos")]
fn native_tabs_follow_the_agent_status() {
    let mut h = native_window(TabPlacement::Top);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    native_fx(&mut h.app);
    let statuses = |app: &mut Session| {
        app.sync_native_chrome();
        let mut got = Vec::new();
        drain(app, |effect| {
            if let Effect::Window(WIN, WindowEffect::TabsChanged { tabs, .. }) = effect {
                got.push(
                    tabs.into_iter()
                        .map(|t| (t.status, t.tooltip))
                        .collect::<Vec<_>>(),
                );
            }
        });
        got
    };
    report(&mut h.app, fake.pane, kelp_agents::AgentState::Working);
    assert_eq!(
        statuses(&mut h.app),
        [vec![(Some(TabStatus::Working), Some("Working"))]]
    );
    assert_eq!(statuses(&mut h.app), Vec::<Vec<_>>::new());
    report(&mut h.app, fake.pane, kelp_agents::AgentState::Error(None));
    assert_eq!(
        statuses(&mut h.app),
        [vec![(Some(TabStatus::Error), Some("Error"))]]
    );
}

/// Native：原样提交、原来没起过名字时不算起名字；空的清掉起的名字。
#[test]
#[cfg(target_os = "macos")]
fn native_rename_follows_the_prefill_rule() {
    let mut h = native_window(TabPlacement::Top);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    let custom = |app: &Session| {
        app.panes
            .focused(a)
            .unwrap()
            .custom_title()
            .map(str::to_owned)
    };
    let prefill = h.app.panes.focused(a).unwrap().title.clone();
    h.app.tab_renamed(WIN, a, &prefill, &prefill);
    assert_eq!(
        custom(&h.app),
        None,
        "unchanged text keeps the program title"
    );
    h.app.tab_renamed(WIN, a, "logs", &prefill);
    assert_eq!(custom(&h.app).as_deref(), Some("logs"));
    h.app.tab_renamed(WIN, a, "  ", "logs");
    assert_eq!(custom(&h.app), None, "blank clears the name");
}

/// Native：菜单的 Rename Tab 让前端在 tab 上编辑，不叠输入框；tab 的右键菜单在前端记下的
/// 位置弹，选了照常执行。
#[test]
#[cfg(target_os = "macos")]
fn native_rename_and_tab_menu_go_through_the_front_end() {
    let mut h = native_window(TabPlacement::Top);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    native_fx(&mut h.app);
    h.app.begin_rename(a);
    assert_eq!(native_fx(&mut h.app), [NativeFx::Rename(a)]);
    assert!(h.app.windows.view(WIN).unwrap().renames.is_empty());

    h.app.tab_context_menu_native(WIN, b);
    assert_eq!(native_fx(&mut h.app), [NativeFx::Menu(None)]);
    assert!(matches!(h.app.context_target, Some((WIN, ContextTarget::Tab(t))) if t == b));
    h.app.tab_bar_context_menu_native(WIN);
    assert_eq!(native_fx(&mut h.app), [NativeFx::Menu(None)]);
    assert!(matches!(
        h.app.context_target,
        Some((WIN, ContextTarget::TabBar))
    ));
}

/// 新窗口出来之前 tab 被拖进了第三个窗口：新窗口不去抢，开一个新 tab；第三个窗口不动。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_seed_does_not_take_a_tab_that_moved_on() {
    let mut h = native_window(TabPlacement::Top);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    h.attach(WIN2, 0, ChromeMode::Native);
    let other = h.tabs(WIN2);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});

    h.app.tab_move_to_new_window(WIN, b.tab);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
    h.app.tab_move_to_window(WIN2, b.tab, 0);
    assert_eq!(h.tabs(WIN2)[0], b.tab);
    h.attach(WIN3, 1, ChromeMode::Native);
    let opened = h.tabs(WIN3);
    assert_eq!(opened.len(), 1);
    assert!(opened[0] != b.tab, "{opened:?}");
    assert_eq!(h.tabs(WIN2), [&[b.tab][..], &other].concat());
    assert_eq!(h.tabs(WIN), [a.tab]);
    // 登记之后离开过、新窗口出来时又回到了登记时的窗口：照样挪过去。只看新窗口出来那一刻
    // tab 在不在登记时的窗口里。
    h.app.tab_move_to_window(WIN, b.tab, 9);
    h.app.tab_move_to_new_window(WIN, b.tab);
    h.app.tab_move_to_window(WIN2, b.tab, 0);
    h.app.tab_move_to_window(WIN, b.tab, 9);
    assert_eq!(h.tabs(WIN), [a.tab, b.tab]);
    h.attach(WindowId(10), 2, ChromeMode::Native);
    assert_eq!(
        h.tabs(WindowId(10)),
        [b.tab],
        "it is back in the window it came from"
    );
}

/// kelp_tab_move_to_window：index 按挪之前的快照算（同一个窗口里落在自己前后那一格就是不动），
/// 超出时放到最后；同一个窗口里排序时活动 tab 不变，挪进别的窗口时成为那里的活动 tab；源窗口
/// 挪空了收到 Close，不问。
#[test]
#[cfg(target_os = "macos")]
fn dropping_a_tab_on_a_tab_strip() {
    let mut h = native_window(TabPlacement::Top);
    h.attach(WIN2, 0, ChromeMode::Native);
    let x = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None).tab;
    let [a, b, c] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    assert_eq!(ws(&h.app).tabs.active(), Some(c));
    for (index, expected) in [(0, [a, b, c]), (1, [a, b, c]), (2, [b, a, c])] {
        h.app.tab_move_to_window(WIN, a, 0);
        h.app.tab_move_to_window(WIN, a, index);
        assert_eq!(h.tabs(WIN), expected, "index {index}");
    }
    h.app.tab_move_to_window(WIN, a, 99);
    assert_eq!(h.tabs(WIN), [b, c, a]);
    assert_eq!(
        ws(&h.app).tabs.active(),
        Some(c),
        "reordering keeps the active tab"
    );

    h.app.tab_move_to_window(WIN2, c, 1);
    assert_eq!(h.tabs(WIN2), [x, c]);
    assert_eq!(h.app.windows.get(WIN2).unwrap().tabs.active(), Some(c));
    assert_eq!(h.tabs(WIN), [b, a]);
    h.app.tab_move_to_window(WIN2, b, 99);
    assert_eq!(h.tabs(WIN2), [x, c, b]);
    drain(&mut h.app, |_| {});
    h.app.tab_move_to_window(WIN2, a, 0);
    assert_eq!(h.tabs(WIN2), [a, x, c, b]);
    let seen = effects(&mut h.app);
    assert!(
        seen.contains(&format!("Window({WIN:?}, Close)")),
        "{seen:?}"
    );
    assert!(
        !seen
            .iter()
            .any(|e| e.contains("ShowSheet") || e.contains("Quit")),
        "{seen:?}"
    );
}

/// kelp_tab_move_to_window 什么也不做的情况：Drawn、目标窗口正在关、tab 不认识。
#[test]
#[cfg(target_os = "macos")]
fn dropping_a_tab_is_refused_when_it_should_be() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let [a, b] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    h.app.tab_move_to_window(WIN, a, 2);
    assert_eq!(h.tabs(WIN), [a, b], "drawn chrome");

    let mut h = native_window(TabPlacement::Top);
    h.attach(WIN2, 0, ChromeMode::Native);
    let [a, b] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    h.app.tab_move_to_window(WIN, TabId::from_raw(999), 0);
    assert_eq!(h.tabs(WIN), [a, b]);
    h.app.close_window(WIN2);
    h.app.tab_move_to_window(WIN2, a, 0);
    assert_eq!(h.tabs(WIN), [a, b], "closing");
    assert!(h.tabs(WIN2).is_empty());
}

/// kelp_pane_move_to_tab 只在原生 tab 栏的窗口上算数（拖放只在那里有），Drawn 时什么也不
/// 做；菜单命令两种都能用。
#[test]
#[cfg(target_os = "macos")]
fn dropping_a_pane_needs_native_tabs() {
    let (mut h, a, b, _, _) = stacked_panes(ChromeMode::Drawn);
    h.app.pane_move_to_tab(WIN, b.pane, 0);
    assert_eq!(h.tabs(WIN), [a.tab]);
    h.app.perform(WIN, Action::MovePaneToNewTab);
    assert_eq!(h.tabs(WIN).len(), 2);

    let (mut h, a, b, _, _) = stacked_panes(ChromeMode::Native);
    h.app.pane_move_to_tab(WIN, b.pane, 0);
    let moved = h.app.panes.tab_of(b.pane).unwrap();
    assert_eq!(h.tabs(WIN), [moved, a.tab]);
}
