use super::*;
use crate::groups::{self, Group, GroupKey};

fn group(key: GroupKey, tabs: &[TabId]) -> Group {
    Group {
        key,
        tabs: tabs.to_vec(),
    }
}

/// tab 在侧栏、按状态分组时，三组按固定的顺序排，组内按 tab 列表的顺序。不分组、tab 在上方时
/// 没有组。
#[test]
#[cfg(unix)]
fn tabs_group_by_their_status() {
    use kelp_agents::{AgentState, BlockedReason};
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let idle = open_fake_tab(&mut app, "exec sleep 30", None);
    let busy = open_fake_tab(&mut app, "exec sleep 30", None);
    let asking = open_fake_tab(&mut app, "exec sleep 30", None);
    assert_eq!(app.sidebar_groups(WIN), None, "not grouped");

    app.set_group_by(GroupBy::Status);
    report(&mut app, busy.pane, AgentState::Working);
    report(
        &mut app,
        asking.pane,
        AgentState::Blocked(Some(BlockedReason::Permission)),
    );
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::NeedsAttention, &[asking.tab]),
            group(GroupKey::Working, &[busy.tab]),
            group(GroupKey::Other, &[idle.tab]),
        ])
    );

    app.config.window.tab_position = TabPlacement::Top;
    assert_eq!(app.sidebar_groups(WIN), None, "the tab bar is not grouped");
}

/// 拖到别的组的 tab 留在那里，直到它的状态变了；tab 关掉时覆盖跟着删。
#[test]
#[cfg(unix)]
fn an_override_holds_until_the_status_changes() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    app.set_group_by(GroupBy::Status);
    let a = open_fake_tab(&mut app, "exec sleep 30", None);
    let b = open_fake_tab(&mut app, "exec sleep 30", None);
    let derived = groups::derive(GroupBy::Status, None, None).unwrap();
    app.overrides
        .place(GroupBy::Status, a.tab, GroupKey::Working, derived);
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[a.tab]),
            group(GroupKey::Other, &[b.tab]),
        ])
    );

    report(&mut app, a.pane, AgentState::Error(None));
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::NeedsAttention, &[a.tab]),
            group(GroupKey::Other, &[b.tab]),
        ])
    );
    assert_eq!(app.overrides.count(), 0, "dropped once the status changed");

    let derived = groups::derive(GroupBy::Status, None, None).unwrap();
    app.overrides
        .place(GroupBy::Status, b.tab, GroupKey::Working, derived);
    app.close_tab(b.tab);
    assert_eq!(app.overrides.count(), 0, "dropped with the tab");
}

/// 跑一轮主线程队列，直到 `done` 成立，最多 5 s。
#[cfg(unix)]
fn pump_until(app: &mut Session, what: &str, done: impl Fn(&mut Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.process_main_queue();
        if done(app) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 子进程用 OSC 7 报 `dir`（`host` 是 URL 里的主机名），再一直睡着。
#[cfg(unix)]
fn osc7_script(host: &str, dir: &std::path::Path) -> String {
    format!(
        "printf '\\033]7;file://{host}{}\\007'; exec sleep 30",
        dir.display()
    )
}

/// 按文件夹分组：OSC 7 报的目录交给后台找项目根，找到以前 tab 在 Other，找到以后重画、归到
/// 项目根的组。没报目录、报的是别的主机的目录（ssh 里）都归 Other。
#[test]
#[cfg(target_os = "macos")]
fn tabs_group_by_their_project_root() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let src = repo.join("src");
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&plain).unwrap();

    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    h.app.set_group_by(GroupBy::Folder);
    let none = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    let in_repo = super::events::open_vt_tab(&mut h.app, &osc7_script("localhost", &src));
    let in_plain = super::events::open_vt_tab(&mut h.app, &osc7_script("", &plain));
    let remote = super::events::open_vt_tab(&mut h.app, &osc7_script("elsewhere.invalid", &plain));
    let reported =
        |app: &Session, tab: TabId| app.panes.focused(tab).and_then(|p| p.reported_cwd.clone());
    pump_until(&mut h.app, "both local tabs report a directory", |app| {
        reported(app, in_repo).is_some() && reported(app, in_plain).is_some()
    });
    assert_eq!(reported(&h.app, in_repo).as_deref(), Some(src.as_path()));
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);

    let all_other = Some(vec![group(
        GroupKey::Other,
        &[none, in_repo, in_plain, remote],
    )]);
    assert_eq!(h.app.sidebar_groups(WIN), all_other, "roots not found yet");
    pump_until(&mut h.app, "the project roots arrive", |app| {
        app.sidebar_groups(WIN) != all_other
    });
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);
    assert_eq!(frames, [WIN], "redrawn when a root arrives");
    pump_until(&mut h.app, "both project roots arrive", |app| {
        app.sidebar_groups(WIN).is_some_and(|g| g.len() == 3)
    });
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Folder(Arc::from(repo.as_path())), &[in_repo]),
            group(GroupKey::Folder(Arc::from(plain.as_path())), &[in_plain]),
            group(GroupKey::Other, &[none, remote]),
        ])
    );
    assert_eq!(reported(&h.app, remote), None, "another host's directory");

    // 目录变了才重画：同一个目录又报一遍不算。先取掉之前要的帧（项目根到了时要的）。
    let pane = h.app.panes.focused_id(in_repo).unwrap();
    let cwd_event = |app: &mut Session| {
        app.process_main_queue();
        app.take_frames_wanted(&mut Vec::new());
        app.main_message(MainMsg::CoreEvents(
            pane,
            vec![TermEvent::Cwd(String::new())],
        ));
        let mut frames = Vec::new();
        app.take_frames_wanted(&mut frames);
        frames
    };
    assert_eq!(cwd_event(&mut h.app), Vec::<WindowId>::new());
    h.app.panes.get_mut(pane).unwrap().reported_cwd = None;
    assert_eq!(cwd_event(&mut h.app), [WIN]);
    assert_eq!(reported(&h.app, in_repo).as_deref(), Some(src.as_path()));

    // 找到一个还在等的项目根时重画；不在等的（没人用了）不重画。
    let elsewhere: Arc<std::path::Path> = Arc::from(dir.path());
    let found = |app: &mut Session| {
        app.process_main_queue();
        app.take_frames_wanted(&mut Vec::new());
        app.root_found(elsewhere.clone(), elsewhere.clone());
        let mut frames = Vec::new();
        app.take_frames_wanted(&mut frames);
        frames
    };
    assert_eq!(found(&mut h.app), Vec::<WindowId>::new(), "not waited for");
    h.app.roots.sent(elsewhere.clone());
    assert_eq!(found(&mut h.app), [WIN]);

    assert_eq!(h.app.roots.tabs(), 4);
    h.app.close_tab(in_plain);
    assert_eq!(h.app.roots.tabs(), 3, "forgotten with the tab");
}

/// 侧栏分组：画一帧以后有组标题。点组标题收起，组里别的 tab 藏起来、点不到，当前 tab 照样
/// 显示；标题上记着个数和最急的状态，chrome 层跟着重建。再点一下展开。
#[test]
#[cfg(target_os = "macos")]
fn clicking_a_group_header_collapses_it() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
    report(&mut h.app, a.pane, AgentState::Working);
    report(&mut h.app, b.pane, AgentState::Working);
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let layout = |app: &Session| ws(app).tab_layout(app.windows.view(WIN).unwrap());
    let shown = |l: &tabbar::Layout, i: usize| l.tabs[i].tab.h > 0.0;
    let rows = |app: &Session| {
        let key = app.windows.view(WIN).unwrap().tab_bar.as_ref().unwrap();
        key.rows.clone().unwrap().len()
    };
    let l = layout(&h.app);
    assert_eq!(l.headers.len(), 2, "Working and Other");
    assert!(l.tabs[0].tab.y < l.headers[1].y && l.tabs[2].tab.y > l.headers[1].y);
    assert_eq!(rows(&h.app), 5);

    h.app.take_frames_wanted(&mut Vec::new());
    click_at(&mut h.app, center(l.headers[0]));
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);
    assert_eq!(frames, [WIN], "redrawn");
    h.app.render(WIN);
    let l = layout(&h.app);
    assert!(!shown(&l, 0) && !shown(&l, 1), "Working is collapsed");
    assert!(shown(&l, 2));
    assert_eq!(l.tabs[2].tab.y, l.headers[1].y + tabbar::HEADER_HEIGHT);
    assert_eq!(rows(&h.app), 3, "the chrome layer is rebuilt");
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    assert_eq!(
        (heads[0].count, heads[0].collapsed, heads[0].status),
        (2, true, Some(TabStatus::Working))
    );
    assert_eq!(
        (heads[1].count, heads[1].collapsed, heads[1].status),
        (1, false, None)
    );

    // 收起的组里的 tab 成了当前 tab：这一行照样显示，组里别的不显示。
    h.app.tab_select(WIN, b.tab);
    h.app.render(WIN);
    let l = layout(&h.app);
    assert!(!shown(&l, 0) && shown(&l, 1));
    assert_eq!(l.tabs[1].tab.y, l.headers[0].y + tabbar::HEADER_HEIGHT);

    click_at(&mut h.app, center(l.headers[0]));
    h.app.render(WIN);
    let l = layout(&h.app);
    assert!((0..3).all(|i| shown(&l, i)), "expanded again");

    // 上一帧以后新开的 tab 还没分组：先排在最后，不挤掉别的 tab 的位置。
    let d = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let at = |app: &Session, tab: TabId| ws(app).tabs.iter().position(|t| t == tab).unwrap();
    assert_eq!(at(&h.app, d.tab), 2, "opened after the active tab");
    let l = layout(&h.app);
    let (ci, di) = (at(&h.app, c.tab), at(&h.app, d.tab));
    assert_eq!(l.tabs[di].tab.y, l.tabs[ci].tab.y + tabbar::ROW_HEIGHT);

    // 展开的组不显示状态；关掉的 tab 不算进个数（上一帧排好的组里还有它）。
    h.app.render(WIN);
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    assert_eq!((heads[0].count, heads[0].status), (2, None));
    h.app.close_tab(a.tab);
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    assert_eq!(heads[0].count, 1);
    assert!(heads.iter().all(|g| !g.attention));

    // Needs Attention 的标题前面画手。
    report(
        &mut h.app,
        d.pane,
        AgentState::Blocked(Some(kelp_agents::BlockedReason::Permission)),
    );
    h.app.render(WIN);
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    let flags: Vec<_> = heads
        .iter()
        .map(|g| (g.title.as_str(), g.attention))
        .collect();
    assert_eq!(
        flags,
        [
            ("Needs Attention", true),
            ("Working", false),
            ("Other", false)
        ]
    );

    // 收起、展开都要求重画（点击以外，以后无障碍的动作也走这里）。
    for _ in 0..2 {
        h.app.take_frames_wanted(&mut Vec::new());
        h.app.toggle_group(WIN, 1);
        let mut frames = Vec::new();
        h.app.take_frames_wanted(&mut frames);
        assert_eq!(frames, [WIN]);
    }
}

/// 分组的侧栏按行的真实高度滚：组标题也占地方，滚到底时最后一行正好露全。
#[test]
#[cfg(target_os = "macos")]
fn the_grouped_sidebar_scrolls_to_its_last_row() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 400), 1.0);
    let tabs: Vec<FakeTab> = (0..16)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    for t in tabs.iter().step_by(3) {
        report(&mut h.app, t.pane, AgentState::Working);
    }
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let w = h.app.windows.view(WIN).unwrap();
    let side = w.chrome.tab_strip;
    // 缩放是 1，逻辑 pt 就是物理像素。
    let at = (
        f64::from(side.x + side.w / 2.0),
        f64::from(side.y + side.h / 2.0),
    );
    h.app.tab_wheel(
        WIN,
        at,
        crate::mouse::ScrollDelta::Pixels { x: 0.0, y: -1.0e5 },
    );
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let bottom = l
        .tabs
        .iter()
        .map(|t| t.tab.y + t.tab.h)
        .fold(f32::MIN, f32::max);
    assert_eq!(bottom, l.area.y + l.area.h, "the last row is fully shown");
}

/// `n` 个 tab 的离屏窗口，tab 放在 `placement`，按 `by` 分组，画过一帧。
#[cfg(target_os = "macos")]
fn window_of(n: usize, placement: TabPlacement, by: GroupBy) -> (Offscreen, Vec<TabId>) {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = placement;
    let mut h = offscreen(app);
    let tabs = (0..n)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab)
        .collect();
    h.app.set_group_by(by);
    h.app.render(WIN);
    (h, tabs)
}

/// 在第一个 tab 中间按下，拖到第三个 tab 的中间再松开。返回松开前的样子：有没有在拖动排序、
/// 要画的布局和普通布局一不一样、有没有虚线框、tab 要不要滑。
#[cfg(target_os = "macos")]
fn drag_first_onto_third(h: &mut Offscreen) -> [bool; 4] {
    let w = h.app.windows.view(WIN).unwrap();
    let l = ws(&h.app).tab_layout(w);
    let mid = |r: Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let ((x, y), to) = (mid(l.tabs[0].tab), mid(l.tabs[2].tab));
    let left = Some(kelp_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(to.0, to.1));
    h.app.render(WIN);
    let s = ws(&h.app);
    let v = s.view.as_ref().unwrap();
    let seen = [
        s.dragged_tab().is_some(),
        s.arranged_tab_layout(v, None) != s.tab_layout(v),
        s.tab_drop_slot(None).is_some(),
        s.arrangement(None).reorder.is_some(),
    ];
    h.app.mouse_button(WIN, left, false, None);
    seen
}

/// 拖动排序在 tab 在上方、侧栏不分组时照旧；分组的侧栏里先不生效（C5 再开）：拖不动，松开不挪。
#[test]
#[cfg(target_os = "macos")]
fn dragging_reorders_tabs_except_in_the_grouped_sidebar() {
    for (placement, by) in [
        (TabPlacement::Top, GroupBy::None),
        (TabPlacement::Top, GroupBy::Status),
        (TabPlacement::Left, GroupBy::None),
    ] {
        let (mut h, t) = window_of(3, placement, by);
        let seen = drag_first_onto_third(&mut h);
        assert_eq!(seen, [true; 4], "{placement:?} {by:?}");
        assert_eq!(h.tabs(WIN), [t[1], t[2], t[0]], "{placement:?} {by:?}");
    }

    let (mut h, t) = window_of(3, TabPlacement::Left, GroupBy::Status);
    let seen = drag_first_onto_third(&mut h);
    assert_eq!(seen, [false; 4], "nothing follows the pointer");
    assert_eq!(h.tabs(WIN), t, "released in place");
}

/// 分组的侧栏里拖出窗口照旧；系统拖动经过侧栏时不让位、不收，拖出去的 tab 画淡留在原位，不
/// 自动滚动。不分组的侧栏照常收、照常滚。
#[test]
#[cfg(target_os = "macos")]
fn the_grouped_sidebar_takes_no_drops() {
    for by in [GroupBy::None, GroupBy::Status] {
        // 放不下，侧栏滚得动。
        let (mut h, t) = window_of(12, TabPlacement::Left, by);
        h.app.tab_select(WIN, t[0]);
        h.app.render(WIN);
        let w = h.app.windows.view(WIN).unwrap();
        let l = ws(&h.app).tab_layout(w);
        let (x, y) = (l.tabs[0].tab.x + 10.0, l.tabs[0].tab.y + 10.0);
        let left = Some(kelp_core::MouseButton::Left);
        h.app.pointer_moved(WIN, px(x, y));
        h.app.mouse_button(WIN, left, true, None);
        h.app.pointer_moved(WIN, px(x, y + 10.0));
        let out = l.bar.x + l.bar.w + crate::tabdrag::TEAR + 1.0;
        h.app.pointer_moved(WIN, px(out, y + 10.0));
        assert!(h.app.system_drag.is_some(), "{by:?}: torn off");
        assert_eq!(h.app.torn_tab(ws(&h.app)), Some(0));

        let over = h.app.drop_hover(WIN, px(x, y + 10.0), DropKind::Tab);
        let opening = ws(&h.app).opening(Some(0), Some(0));
        let bottom = (l.area.x + 10.0, l.area.y + l.area.h - 1.0);
        h.app.drop_hover(WIN, px(bottom.0, bottom.1), DropKind::Tab);
        let scrolling = ws(&h.app).edge_scroll.is_some();
        if by == GroupBy::None {
            assert!(matches!(over, Some(DropAt::Slot(_))), "{over:?}");
            assert_eq!(opening.out, Some(0));
            assert!(scrolling);
        } else {
            assert_eq!(over, None);
            assert_eq!((opening.out, opening.gap), (None, None));
            assert!(!scrolling);
        }
        h.app.drag_end(WIN);
        assert_eq!(h.tabs(WIN), t);
    }
}

/// 读回来的 chrome 层（tab 栏、侧栏）的像素。窗口的 surface 读不回像素，换成同样大小的离屏
/// 渲染器再画。
#[cfg(target_os = "macos")]
fn chrome_pixels(h: &mut Offscreen) -> Vec<u8> {
    let w = h.app.windows.view_mut(WIN).unwrap();
    if w.renderer.read_offscreen_of(Layer::Chrome).is_none() {
        let mut off = kelp_render::Renderer::new_offscreen(
            w.gpu_ctx.clone(),
            (800, 500),
            2.0,
            crate::setup::render_config(&h.app.config),
            Arc::new(|| {}),
        )
        .unwrap();
        off.add_chrome_layer().unwrap();
        w.renderer = off;
    }
    let w = h.app.windows.view_mut(WIN).unwrap();
    w.chrome_drawn = None;
    h.app.redraw(WIN);
    h.app.render(WIN);
    let r = &h.app.windows.view(WIN).unwrap().renderer;
    r.read_offscreen_of(Layer::Chrome).unwrap().2
}

/// 分组只改分了组的侧栏：tab 在上方时换分组方式逐像素不变；侧栏分组再取消，回到原来的像素。
#[test]
#[cfg(target_os = "macos")]
fn grouping_leaves_the_top_bar_and_the_plain_sidebar_alone() {
    let (mut h, _) = window_of(3, TabPlacement::Top, GroupBy::None);
    let plain = chrome_pixels(&mut h);
    h.app.set_group_by(GroupBy::Status);
    assert!(chrome_pixels(&mut h) == plain, "the top bar changed");

    let (mut h, _) = window_of(3, TabPlacement::Left, GroupBy::None);
    let plain = chrome_pixels(&mut h);
    h.app.set_group_by(GroupBy::Status);
    assert!(chrome_pixels(&mut h) != plain, "grouped rows look the same");
    h.app.set_group_by(GroupBy::None);
    assert!(chrome_pixels(&mut h) == plain, "the plain sidebar changed");
}

/// 分组方式全 app 一个：换了以后每个窗口都重画（另一个窗口的侧栏也要排成组）；没换不重画。
#[test]
#[cfg(target_os = "macos")]
fn changing_the_grouping_redraws_every_window() {
    let mut app = session(&clipboard(), Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    h.app.started = true;
    h.attach(WIN2, 0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    let frames = |app: &mut Session| {
        let mut frames = Vec::new();
        app.take_frames_wanted(&mut frames);
        frames.sort_by_key(|w| w.0);
        frames
    };
    frames(&mut h.app);
    h.app.set_group_by(GroupBy::Status);
    let mut both = [WIN, WIN2];
    both.sort_by_key(|w| w.0);
    assert_eq!(frames(&mut h.app), both);
    h.app.set_group_by(GroupBy::Status);
    assert_eq!(frames(&mut h.app), [], "unchanged");
}

/// 组变了（换组、收起、展开），指针没动，下面换了一行：悬停跟着换，× 画在指针下面那个 tab 上。
#[test]
#[cfg(target_os = "macos")]
fn hover_follows_the_rows_when_groups_change() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let tabs: Vec<FakeTab> = (0..3)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    for t in &tabs {
        report(&mut h.app, t.pane, AgentState::Working);
    }
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let hovered = |app: &Session| app.windows.view(WIN).unwrap().tab_hover;
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    // 指针停在 b 的 × 上。
    let at = center(l.tabs[1].slot);
    let pos = (f64::from(at.0), f64::from(at.1));
    h.app.pointer_moved(WIN, pos);
    assert_eq!(hovered(&h.app), Some(Hit::Close(1)));

    // b 闲下来，换到 Other：c 补上来。
    report(&mut h.app, tabs[1].pane, AgentState::Idle);
    h.app.render(WIN);
    assert_eq!(hovered(&h.app), h.app.tab_bar_hit(WIN, pos));
    assert_eq!(
        hovered(&h.app),
        Some(Hit::Close(2)),
        "c is under the pointer"
    );

    // 收起 Working（当前 tab c 照样显示）：指针下面换成 Other 的标题。
    h.app.toggle_group(WIN, 0);
    assert_eq!(hovered(&h.app), h.app.tab_bar_hit(WIN, pos));
    assert_ne!(hovered(&h.app), Some(Hit::Close(2)));
    h.app.toggle_group(WIN, 0);
    assert_eq!(hovered(&h.app), Some(Hit::Close(2)), "expanded again");
}

/// 没有 pane 在用的目录不再记项目根：cwd 换了、pane 关了、tab 关了都算。回来时重新找。
#[test]
#[cfg(target_os = "macos")]
fn unused_project_roots_are_forgotten() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let a = open_fake_tab(&mut app, "exec sleep 30", None);
    let a2 = split_fake(&mut app, a.tab, "exec sleep 30");
    let b = open_fake_tab(&mut app, "exec sleep 30", None);
    let dirs: Vec<Arc<std::path::Path>> = ["/w/a", "/w/a2", "/w/b"]
        .iter()
        .map(|d| Arc::from(std::path::Path::new(d)))
        .collect();
    for (pane, dir) in [a.pane, a2.pane, b.pane].into_iter().zip(&dirs) {
        app.panes.get_mut(pane).unwrap().reported_cwd = Some(dir.clone());
        app.roots.sent(dir.clone());
        assert!(app.roots.arrived(dir.clone(), dir.clone()));
    }
    let known = |app: &Session| dirs.iter().map(|d| app.roots.knows(d)).collect::<Vec<_>>();
    assert_eq!(known(&app), [true; 3]);

    // 假内核不报目录：a 的 cwd 变成没有。
    app.pane_cwd_reported(a.pane);
    assert_eq!(known(&app), [false, true, true], "the directory changed");
    app.close_pane(a2.pane);
    assert_eq!(known(&app), [false, false, true], "the pane closed");
    app.close_tab(b.tab);
    assert_eq!(known(&app), [false; 3], "the tab closed");
}

/// pane 在 sub（上面没有 .git）里，关掉；上一层 `git init`；新 tab 回到 sub：重新找，归到上一层。
#[test]
#[cfg(target_os = "macos")]
fn a_project_root_is_found_again_after_its_tab_closed() {
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    let sub = proj.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    h.app.set_group_by(GroupBy::Folder);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    let first = super::events::open_vt_tab(&mut h.app, &osc7_script("", &sub));
    let in_group = |key: GroupKey| {
        move |app: &mut Session| {
            app.sidebar_groups(WIN)
                .is_some_and(|g| g.iter().any(|g| g.key == key))
        }
    };
    let sub_key = GroupKey::Folder(Arc::from(sub.as_path()));
    pump_until(&mut h.app, "sub is a root", in_group(sub_key));
    h.app.close_tab(first);
    std::fs::create_dir(proj.join(".git")).unwrap();
    super::events::open_vt_tab(&mut h.app, &osc7_script("", &sub));
    let proj_key = GroupKey::Folder(Arc::from(proj.as_path()));
    pump_until(&mut h.app, "proj is the root now", in_group(proj_key));
}

/// 一个 tab 有几个 pane 时：按状态取最要紧的（§3），按文件夹看焦点 pane（§4）。
#[test]
#[cfg(unix)]
fn a_split_tab_groups_by_its_panes() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    let focused = split_fake(&mut app, first.tab, "exec sleep 30");
    assert_eq!(app.panes.focused_id(first.tab), Some(focused.pane));

    // 焦点 pane 空闲，另一个在跑。
    app.set_group_by(GroupBy::Status);
    report(&mut app, first.pane, AgentState::Working);
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![group(GroupKey::Working, &[first.tab])])
    );

    let (a, b): (Arc<std::path::Path>, Arc<std::path::Path>) = (
        Arc::from(std::path::Path::new("/w/a")),
        Arc::from(std::path::Path::new("/w/b")),
    );
    for (pane, dir) in [(first.pane, &a), (focused.pane, &b)] {
        app.panes.get_mut(pane).unwrap().reported_cwd = Some(dir.clone());
        app.roots.sent(dir.clone());
        assert!(app.roots.arrived(dir.clone(), dir.clone()));
    }
    app.set_group_by(GroupBy::Folder);
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![group(GroupKey::Folder(b), &[first.tab])])
    );
}

/// 收起的组标题显示组里最急的状态，不是排在前面的那个；有 tab 进来也不自动展开，个数跟着变。
/// 选中组里藏着的 tab 时只露出这一行。
#[test]
#[cfg(target_os = "macos")]
fn a_collapsed_group_stays_shut_and_shows_the_worst_status() {
    use kelp_agents::{AgentState, BlockedReason};
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let failed = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let asking = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let late = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let here = open_fake_tab(&mut h.app, "exec sleep 30", None);
    report(&mut h.app, failed.pane, AgentState::Error(None));
    let permission = AgentState::Blocked(Some(BlockedReason::Permission));
    report(&mut h.app, asking.pane, permission);
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    h.app.toggle_group(WIN, 0);
    h.app.render(WIN);
    let head = |app: &Session| {
        let heads = app.group_headers(ws(app), Instant::now());
        (
            heads[0].title.clone(),
            heads[0].count,
            heads[0].collapsed,
            heads[0].status,
        )
    };
    let blocked = Some(TabStatus::Blocked(Some(BlockedReason::Permission)));
    assert_eq!(head(&h.app), ("Needs Attention".into(), 2, true, blocked));

    report(&mut h.app, late.pane, AgentState::Error(None));
    h.app.render(WIN);
    assert_eq!(head(&h.app), ("Needs Attention".into(), 3, true, blocked));
    let shown = |app: &Session, tab: TabId| {
        let i = ws(app).tabs.iter().position(|t| t == tab).unwrap();
        ws(app).tab_layout(app.windows.view(WIN).unwrap()).tabs[i]
            .tab
            .h
            > 0.0
    };
    assert!(!shown(&h.app, late.tab), "not expanded");

    // 选中藏着的 tab（点通知）：只露出它。
    h.app.tab_select(WIN, asking.tab);
    h.app.render(WIN);
    assert!(shown(&h.app, asking.tab));
    assert!(!shown(&h.app, failed.tab) && !shown(&h.app, late.tab));
    assert!(head(&h.app).2, "still collapsed");
    assert!(shown(&h.app, here.tab));
}

/// 点开 Needs Attention 里没看过的 Done：看过了，马上换到 Other（§5 不加例外）。
#[test]
#[cfg(target_os = "macos")]
fn a_done_tab_moves_as_soon_as_it_is_seen() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let done = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let here = open_fake_tab(&mut h.app, "exec sleep 30", None);
    report(&mut h.app, done.pane, AgentState::Done);
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::NeedsAttention, &[done.tab]),
            group(GroupKey::Other, &[here.tab]),
        ])
    );
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    click_at(&mut h.app, center(l.tabs[0].tab));
    assert_eq!(ws(&h.app).tabs.active(), Some(done.tab));
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![group(GroupKey::Other, &[done.tab, here.tab])])
    );
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    assert_eq!(l.headers.len(), 1, "Needs Attention is gone");
}

/// 换组或收起以后活动 tab 不在露出来的地方：重新露出它。
#[test]
#[cfg(target_os = "macos")]
fn regrouping_reveals_the_active_tab() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 300), 1.0);
    let tabs: Vec<FakeTab> = (0..14)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    h.app.sync_tab_scroll(WIN);
    let last = tabs.len() - 1;
    let active_shown = |app: &Session| {
        let l = ws(app).tab_layout(app.windows.view(WIN).unwrap());
        visible_in(l.area, l.tabs[last].tab)
    };
    assert!(active_shown(&h.app));
    assert!(
        h.app.windows.view(WIN).unwrap().tab_scroll > 0.0,
        "scrolled down"
    );

    // 活动 tab 开始跑：Working 排第一，它到了最上面。
    report(&mut h.app, tabs[last].pane, AgentState::Working);
    h.app.render(WIN);
    assert!(active_shown(&h.app), "moved to the top and revealed");
}

/// 侧栏分组时就地改名：按画出来的行滚，露出要改名的 tab。
#[test]
#[cfg(target_os = "macos")]
fn renaming_reveals_the_row_in_the_grouped_sidebar() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 300), 1.0);
    let tabs: Vec<FakeTab> = (0..14)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    // t0 空闲，排在最后一行；其余在跑。
    for t in &tabs[1..] {
        report(&mut h.app, t.pane, AgentState::Working);
    }
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    h.app.sync_tab_scroll(WIN);
    edits(&mut h.app);
    let first = |app: &Session| {
        let l = ws(app).tab_layout(app.windows.view(WIN).unwrap());
        (l.area, l.tabs[0].title)
    };
    let (area, title) = first(&h.app);
    assert!(!visible_in(area, title), "the last row is scrolled away");
    h.app.begin_rename(tabs[0].tab);
    let (area, title) = first(&h.app);
    assert!(visible_in(area, title), "scrolled into view");
    match edits(&mut h.app).as_slice() {
        [Edit::Begin(_, rect, ..)] => assert_eq!(*rect, title),
        other => panic!("{other:?}"),
    }
}

/// 只有组标题变了（按文件夹分组时项目根换了，行不变）：chrome 层也重建。
#[test]
#[cfg(target_os = "macos")]
fn a_header_change_alone_rebuilds_the_chrome_layer() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let cwd: Arc<std::path::Path> = Arc::from(std::path::Path::new("/w/proj/sub"));
    h.app.panes.get_mut(tab.pane).unwrap().reported_cwd = Some(cwd.clone());
    let found = |app: &mut Session, root: &str| {
        app.roots.retain(|_| false);
        app.roots.sent(cwd.clone());
        assert!(
            app.roots
                .arrived(cwd.clone(), Arc::from(std::path::Path::new(root)))
        );
        app.redraw(WIN);
        app.render(WIN);
    };
    h.app.set_group_by(GroupBy::Folder);
    found(&mut h.app, "/w/proj/sub");
    let drawn = |app: &Session| {
        let key = app.windows.view(WIN).unwrap().tab_bar.as_ref().unwrap();
        (key.rows.clone(), key.groups.clone())
    };
    let (rows, before) = drawn(&h.app);
    assert_eq!(before, h.app.group_headers(ws(&h.app), Instant::now()));

    found(&mut h.app, "/w/proj");
    let (same_rows, after) = drawn(&h.app);
    assert_eq!(same_rows, rows, "the rows did not change");
    assert_ne!(after[0].title, before[0].title);
    assert_eq!(after, h.app.group_headers(ws(&h.app), Instant::now()));
}
