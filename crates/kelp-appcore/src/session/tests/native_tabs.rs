use super::*;

#[test]
fn inactive_windows_use_the_inactive_chrome_background() {
    let ui = Theme::light().ui;
    assert_eq!(chrome_colors(&ui, true), ui);
    let inactive = chrome_colors(&ui, false);
    assert_eq!(inactive.tab_bar_bg, ui.chrome_inactive_bg);
    assert_eq!(inactive.text, ui.text);
    assert_eq!(inactive.tab_active_bg, ui.tab_active_bg);
}

/// 窗口发 tab 列表（无障碍、点通知切 tab 用）。建好、加 tab、关 tab、改名各发一次；没变化、
/// 拖动预览、侧栏滑动的时候不发。
#[test]
#[cfg(target_os = "macos")]
fn windows_send_the_tab_list() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    let sent = |app: &mut Session| {
        native_fx(app)
            .into_iter()
            .map(|NativeFx::Tabs(tabs, active)| (tabs, active))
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
        resume_args: None,
        codex_session: None,
        cwd: None,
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

/// TABS_CHANGED 的 detail 是 agent 的说明，tooltip 不带它（VoiceOver 每次落到 tab 上都读
/// tooltip，kelp-ac 定）。只有说明变了也重发；Working 不带说明。分屏时取显示出来的那个状态
/// 所属的 pane 的说明。
#[test]
#[cfg(target_os = "macos")]
fn tabs_carry_the_agents_message_as_detail() {
    use kelp_agents::{AgentState, BlockedReason};
    let mut h = native_window(TabPlacement::Top);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    native_fx(&mut h.app);
    let sent = |app: &mut Session| {
        app.sync_native_chrome();
        let mut got = Vec::new();
        drain(app, |effect| {
            if let Effect::Window(WIN, WindowEffect::TabsChanged { tabs, .. }) = effect {
                got.extend(tabs.into_iter().map(|t| (t.tooltip, t.detail)));
            }
        });
        got
    };
    report_osc(
        &mut h.app,
        fake.pane,
        AgentState::Working,
        Some("Reading files"),
    );
    assert_eq!(sent(&mut h.app), [(Some("Working"), None)]);
    report_osc(
        &mut h.app,
        fake.pane,
        AgentState::Error(None),
        Some("API\nerror"),
    );
    assert_eq!(
        sent(&mut h.app),
        [(Some("Error"), Some("API error".to_owned()))]
    );
    assert_eq!(sent(&mut h.app), []);
    report_osc(
        &mut h.app,
        fake.pane,
        AgentState::Error(None),
        Some("Overloaded"),
    );
    assert_eq!(
        sent(&mut h.app),
        [(Some("Error"), Some("Overloaded".to_owned()))]
    );

    // 分屏：等登录的那个 pane 显示出来，说明也取它的。
    let other = split_fake(&mut h.app, fake.tab, "exec sleep 30");
    let auth = AgentState::Blocked(Some(BlockedReason::Auth));
    report_osc(&mut h.app, other.pane, auth, Some("Run /login"));
    assert_eq!(
        sent(&mut h.app),
        [(Some("Waiting for sign-in"), Some("Run /login".to_owned()))]
    );
    report_osc(&mut h.app, other.pane, AgentState::Idle, Some("Run /login"));
    assert_eq!(
        sent(&mut h.app),
        [(Some("Error"), Some("Overloaded".to_owned()))]
    );
}

/// 分屏时几个 pane 是同一个状态：说明取第一个 pane 的。那个 pane 没有说明就不显示说明，不借
/// 后面 pane 的，免得说明和它所属的 pane 对不上。
#[test]
#[cfg(target_os = "macos")]
fn a_split_tab_takes_the_message_from_the_first_pane_only() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let second = split_fake(&mut h.app, first.tab, "exec sleep 30");
    report_osc(
        &mut h.app,
        first.pane,
        AgentState::Error(None),
        Some("First"),
    );
    report_osc(
        &mut h.app,
        second.pane,
        AgentState::Error(None),
        Some("Second"),
    );
    let shown = h.app.tab_shown(first.tab, Instant::now());
    assert_eq!(shown.status, Some(TabStatus::Error));
    assert_eq!(shown.detail.as_deref(), Some("First"));
    report_osc(&mut h.app, first.pane, AgentState::Error(None), None);
    let shown = h.app.tab_shown(first.tab, Instant::now());
    assert_eq!(shown.status, Some(TabStatus::Error));
    assert_eq!(shown.detail, None, "the message belongs to the second pane");
}

/// 建窗口时发一次空的 tab 列表；之后变了才发，每次同步最多一次。`kelp_tab_select` 当场切过去，
/// 同一次调用就发出新的活动 tab。
#[test]
#[cfg(target_os = "macos")]
fn tabs_are_sent_once_per_change() {
    let mut h = native_window(TabPlacement::Left);
    assert_eq!(native_fx(&mut h.app), [NativeFx::Tabs(Vec::new(), None)]);
    assert_eq!(native_fx(&mut h.app), [], "nothing changed");

    let a = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    let title = |app: &Session, tab| app.panes.focused(tab).unwrap().title.clone();
    let ta = title(&h.app, a);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(vec![(a, ta.clone())], Some(a))]
    );
    assert_eq!(native_fx(&mut h.app), []);

    h.app.rename_tab(a, Some("build"));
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
    h.app.tab_move_to_window(WIN, b, 99);
    assert_eq!(native_fx(&mut h.app), [], "already last");
    h.app.tab_move_to_window(WIN, b, 0);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(vec![(b, tb), (a, "build".into())], Some(a))]
    );

    // 快照之后关掉的 tab、别的窗口：什么都不做。
    let gone = TabId::from_raw(999);
    h.app.tab_select(WIN, gone);
    h.app.tab_move_to_window(WIN, gone, 0);
    h.app.tab_select(WindowId(99), b);
    assert_eq!(native_fx(&mut h.app), []);
}

/// agent 的状态变了也发，带上状态和 tooltip；没变不再发。
#[test]
#[cfg(target_os = "macos")]
fn tabs_follow_the_agent_status() {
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

/// 新窗口出来之前 tab 被拖进了第三个窗口：新窗口不去抢，开一个新 tab；第三个窗口不动。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_seed_does_not_take_a_tab_that_moved_on() {
    let mut h = native_window(TabPlacement::Top);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    h.attach(WIN2, 0);
    let other = h.tabs(WIN2);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});

    h.app.tab_move_to_new_window(WIN, b.tab);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
    h.app.tab_move_to_window(WIN2, b.tab, 0);
    assert_eq!(h.tabs(WIN2)[0], b.tab);
    h.attach(WIN3, 1);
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
    h.attach(WindowId(10), 2);
    assert_eq!(
        h.tabs(WindowId(10)),
        [b.tab],
        "it is back in the window it came from"
    );
}

/// tab_move_to_window（tab 松在 tab 条上）：index 按挪之前的快照算（同一个窗口里落在自己前后那一格就是不动），
/// 超出时放到最后；同一个窗口里排序时活动 tab 不变，挪进别的窗口时成为那里的活动 tab；源窗口
/// 挪空了收到 Close，不问。
#[test]
#[cfg(target_os = "macos")]
fn dropping_a_tab_on_a_tab_strip() {
    let mut h = native_window(TabPlacement::Top);
    h.attach(WIN2, 0);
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

/// tab_move_to_window 什么也不做的情况：目标窗口正在关、tab 不认识。
#[test]
#[cfg(target_os = "macos")]
fn dropping_a_tab_is_refused_when_it_should_be() {
    let mut h = native_window(TabPlacement::Top);
    h.attach(WIN2, 0);
    let [a, b] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    h.app.tab_move_to_window(WIN, TabId::from_raw(999), 0);
    assert_eq!(h.tabs(WIN), [a, b]);
    h.app.close_window(WIN2);
    h.app.tab_move_to_window(WIN2, a, 0);
    assert_eq!(h.tabs(WIN), [a, b], "closing");
    assert!(h.tabs(WIN2).is_empty());
}

/// pane_move_to_tab（pane 松在 tab 条上）：pane 拆出来，成为 index 处的新 tab。
#[test]
#[cfg(target_os = "macos")]
fn dropping_a_pane_on_a_tab_strip() {
    let (mut h, a, b, _, _) = stacked_panes();
    h.app.pane_move_to_tab(WIN, b.pane, 0);
    let moved = h.app.panes.tab_of(b.pane).unwrap();
    assert_eq!(h.tabs(WIN), [moved, a.tab]);
}

/// tab 的缓存 key 都 derive Debug，里面的说明只能打出字节数，不能把原文带进日志。
#[test]
fn tab_keys_print_the_message_length_only() {
    let shown = TabShown {
        status: Some(TabStatus::Error),
        pane_status: Some(TabStatus::Error),
        exited: false,
        bypass: false,
        detail: Some("~/secret failed".into()),
    };
    let key = NativeTabsKey {
        tabs: vec![(TabId::from_raw(1), None, 0, shown)],
        active: None,
    };
    let printed = format!("{key:?}");
    assert!(!printed.contains("secret"), "{printed}");
    assert!(printed.contains("detail_bytes: Some(15)"), "{printed}");
    let tab_shown = format!("{:?}", key.tabs[0].3);
    assert_eq!(
        tab_shown,
        "TabShown { status: Some(Error), pane_status: Some(Error), exited: false, bypass: false, \
         detail_bytes: Some(15) }"
    );
}
