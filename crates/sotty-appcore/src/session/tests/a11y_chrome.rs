//! tab 条和侧栏的无障碍元素（`Session::a11y_chrome`）和动作（`Session::a11y_perform`）。

use super::*;
use crate::session::{A11yAction, A11yChrome, A11yItem};

fn chrome(app: &Session) -> A11yChrome {
    app.a11y_chrome(WIN).expect("the window has a view")
}

/// 每一项的种类和编号（按钮是 0），按顺序。
fn kinds(c: &A11yChrome) -> Vec<(u8, u64)> {
    c.items.iter().map(|i| (i.kind(), i.id())).collect()
}

fn groups(c: &A11yChrome) -> Vec<(u64, String, bool)> {
    c.items
        .iter()
        .filter_map(|i| match i {
            A11yItem::Group {
                id,
                label,
                expanded,
                ..
            } => Some((*id, label.clone(), *expanded)),
            _ => None,
        })
        .collect()
}

fn popups(app: &mut Session) -> usize {
    let mut n = 0;
    drain(app, |e| {
        if matches!(e, Effect::Window(_, WindowEffect::PopupMenu { .. })) {
            n += 1;
        }
    });
    n
}

const TAB: u8 = A11yItem::TAB;
const GROUP: u8 = A11yItem::GROUP;
const NEW_TAB: u8 = A11yItem::NEW_TAB;
const TOGGLE: u8 = A11yItem::SIDEBAR_TOGGLE;
const GROUP_MENU: u8 = A11yItem::GROUP_MENU;

/// tab 在上方、不分组：tab 从左往右，最后是加号；没有开关和分组按钮。
#[test]
#[cfg(target_os = "macos")]
fn the_top_bar_lists_tabs_then_the_plus() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Top;
    let mut h = offscreen(app);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let c = chrome(&h.app);
    assert!(!c.vertical);
    assert_eq!(
        kinds(&c),
        [(TAB, a.tab.get()), (TAB, b.tab.get()), (NEW_TAB, 0)]
    );
    let w = h.app.windows.view(WIN).unwrap();
    assert_eq!(c.grid, w.chrome.grid);
    assert_eq!(c.bar, Some(w.chrome.tab_strip));
    let l = ws(&h.app).tab_layout(w);
    assert_eq!(c.items[0].rect(), l.tabs[0].tab);
    assert_eq!(c.items[2].rect(), l.plus);
    assert_eq!(c.items[2].label(), Some("New Tab"));
    assert_eq!(c.items[0].label(), None, "tabs are named from TABS_CHANGED");
}

/// 侧栏按状态分组：头部的开关和加号、分组按钮、然后一行行的组标题和 tab。组标题的名字是
/// "组名, N tabs"，收起时加上组里最急的状态；收起的组只列当前 tab。编号收起前后不变。
#[test]
#[cfg(target_os = "macos")]
fn the_grouped_sidebar_lists_headers_and_rows_in_order() {
    use sotty_agents::AgentState;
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
    let ch = chrome(&h.app);
    assert!(ch.vertical);
    let ids: Vec<u64> = groups(&ch).iter().map(|g| g.0).collect();
    assert_eq!(ids.len(), 2);
    let head: Vec<u8> = ch.items.iter().map(A11yItem::kind).take(3).collect();
    let mut buttons = head.clone();
    buttons.sort();
    assert_eq!(buttons, [NEW_TAB, TOGGLE, GROUP_MENU], "{head:?}");
    assert_eq!(head[2], GROUP_MENU, "the group button is below the header");
    assert_eq!(
        kinds(&ch)[3..],
        [
            (GROUP, ids[0]),
            (TAB, a.tab.get()),
            (TAB, b.tab.get()),
            (GROUP, ids[1]),
            (TAB, c.tab.get()),
        ]
    );
    assert_eq!(
        groups(&ch),
        [
            (ids[0], "Working, 2 tabs".to_owned(), true),
            (ids[1], "Other, 1 tab".to_owned(), true),
        ]
    );
    let menu = ch.items.iter().find(|i| i.kind() == GROUP_MENU).unwrap();
    assert_eq!(
        (menu.label(), menu.value()),
        (Some("Group Tabs"), Some("By Status"))
    );
    let toggle = ch.items.iter().find(|i| i.kind() == TOGGLE).unwrap();
    assert_eq!(toggle.label(), Some("Hide Sidebar"));

    // 收起 Working：只留当前 tab（c 在 Other 里，所以 Working 一个也不留），名字带上状态。
    assert!(h.app.a11y_perform(WIN, GROUP, ids[0], A11yAction::Press));
    h.app.render(WIN);
    let ch = chrome(&h.app);
    assert_eq!(
        kinds(&ch)[3..],
        [(GROUP, ids[0]), (GROUP, ids[1]), (TAB, c.tab.get())]
    );
    assert_eq!(
        groups(&ch)[0],
        (ids[0], "Working, 2 tabs, Working".to_owned(), false)
    );

    // 收起的组里的 tab 成了当前 tab：它照样列出来，跟在组标题后面。
    h.app.tab_select(WIN, b.tab);
    h.app.render(WIN);
    assert_eq!(
        kinds(&chrome(&h.app))[3..],
        [
            (GROUP, ids[0]),
            (TAB, b.tab.get()),
            (GROUP, ids[1]),
            (TAB, c.tab.get())
        ]
    );
}

/// 组的编号：同一个组一直是同一个号；组消失（换了分组方式、没有成员了）以后号作废，再出现时
/// 拿新号；记着的只有现在有的组。
#[test]
#[cfg(target_os = "macos")]
fn group_ids_last_as_long_as_the_group() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let _b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.set_group_by(GroupBy::Status);
    report(&mut h.app, a.pane, AgentState::Working);
    h.app.render(WIN);
    let first: Vec<u64> = groups(&chrome(&h.app)).iter().map(|g| g.0).collect();
    assert_eq!(first.len(), 2, "Working and Other");
    let known = |app: &Session| app.windows.view(WIN).unwrap().a11y_group_ids.len();
    assert_eq!(known(&h.app), 2);

    h.app.render(WIN);
    let again: Vec<u64> = groups(&chrome(&h.app)).iter().map(|g| g.0).collect();
    assert_eq!(again, first, "the same groups keep their ids");

    // Working 没了：只剩 Other，号不变；Working 的号丢掉。
    report(&mut h.app, a.pane, AgentState::Idle);
    h.app.render(WIN);
    let only: Vec<u64> = groups(&chrome(&h.app)).iter().map(|g| g.0).collect();
    assert_eq!(only, [first[1]]);
    assert_eq!(known(&h.app), 1, "a gone group is forgotten");

    // Working 回来了：新号。
    report(&mut h.app, a.pane, AgentState::Working);
    h.app.render(WIN);
    let back: Vec<u64> = groups(&chrome(&h.app)).iter().map(|g| g.0).collect();
    assert_eq!(back.len(), 2);
    assert!(!first.contains(&back[0]), "{first:?} {back:?}");
    assert_eq!(back[1], first[1]);

    // 不分组了：没有组，表也空了。
    h.app.set_group_by(GroupBy::None);
    h.app.render(WIN);
    assert!(groups(&chrome(&h.app)).is_empty());
    assert_eq!(known(&h.app), 0);
}

/// 换了分组方式就是别的组、别的号：按状态和按项目时的 Other 也不同号，换回来再拿新号。
#[test]
#[cfg(target_os = "macos")]
fn switching_the_grouping_gives_new_ids() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    let mut ids = Vec::new();
    for by in [GroupBy::Status, GroupBy::Folder, GroupBy::Status] {
        h.app.set_group_by(by);
        h.app.render(WIN);
        let g = groups(&chrome(&h.app));
        assert_eq!(g.len(), 1, "{by:?}: everything is in Other");
        assert_eq!(g[0].1, "Other, 2 tabs");
        ids.push(g[0].0);
    }
    assert!(
        ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2],
        "{ids:?}"
    );
}

/// Debug 不带组的 label：组名可能是项目的文件夹名。
#[test]
fn debug_leaves_out_group_labels() {
    let item = A11yItem::Group {
        id: 3,
        rect: Rect::default(),
        visible: true,
        expanded: false,
        label: "secret-project, 2 tabs".into(),
    };
    let chrome = A11yChrome {
        vertical: true,
        bar: None,
        grid: Rect::default(),
        items: vec![item.clone()],
    };
    for debug in [format!("{item:?}"), format!("{chrome:?}")] {
        assert!(!debug.contains("secret"), "{debug}");
        assert!(debug.contains("label_bytes: 22"), "{debug}");
    }
}

/// 动作和点了一样：press 切 tab、开新 tab、弹分组菜单；tab 的 SHOW_MENU 弹 tab 菜单，组不支持；
/// 找不到的项、不支持的动作返回 false。
#[test]
#[cfg(target_os = "macos")]
fn actions_do_what_a_click_does() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    popups(&mut h.app);

    assert_eq!(ws(&h.app).tabs.active(), Some(b.tab));
    assert!(h.app.a11y_perform(WIN, TAB, a.tab.get(), A11yAction::Press));
    assert_eq!(ws(&h.app).tabs.active(), Some(a.tab));

    assert!(
        h.app
            .a11y_perform(WIN, TAB, b.tab.get(), A11yAction::ShowMenu)
    );
    assert_eq!(popups(&mut h.app), 1, "the tab menu");
    assert_eq!(
        ws(&h.app).tabs.active(),
        Some(a.tab),
        "a menu does not switch"
    );

    assert!(h.app.a11y_perform(WIN, GROUP_MENU, 0, A11yAction::Press));
    assert_eq!(popups(&mut h.app), 1, "the group menu");
    assert!(h.app.a11y_perform(WIN, GROUP_MENU, 0, A11yAction::ShowMenu));
    assert_eq!(popups(&mut h.app), 1);

    let group = groups(&chrome(&h.app))[0].0;
    assert!(!h.app.a11y_perform(WIN, GROUP, group, A11yAction::ShowMenu));
    assert!(!h.app.a11y_perform(WIN, GROUP, group, A11yAction::Close));
    assert!(!h.app.a11y_perform(WIN, NEW_TAB, 0, A11yAction::Close));
    assert!(!h.app.a11y_perform(WIN, TAB, u64::MAX, A11yAction::Press));
    assert!(!h.app.a11y_perform(WIN, 99, 0, A11yAction::Press));
    assert_eq!(popups(&mut h.app), 0);

    let before = ws(&h.app).tabs.len();
    assert!(h.app.a11y_perform(WIN, NEW_TAB, 0, A11yAction::Press));
    assert_eq!(ws(&h.app).tabs.len(), before + 1);
}

/// 关 tab 和点 × 一样：里面有任务在跑时先问，确认了才关。
#[test]
#[cfg(target_os = "macos")]
fn closing_a_busy_tab_asks_first() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Top;
    let mut h = offscreen(app);
    let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
    let other = open_fake_tab(&mut h.app, "exec sleep 30", None);
    wait_until("sleep holds the foreground", || {
        h.app
            .panes
            .get(busy.pane)
            .and_then(Pane::running_process)
            .as_deref()
            == Some("sleep")
    });
    h.app.render(WIN);
    drain(&mut h.app, |_| {});
    assert!(
        h.app
            .a11y_perform(WIN, TAB, busy.tab.get(), A11yAction::Close)
    );
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(
        ws(&h.app).tabs.iter().any(|t| t == busy.tab),
        "kept until answered"
    );
    // 确认框开着时不动 tab：不再问一次，也不切 tab。
    let active = ws(&h.app).tabs.active();
    for (tab, action) in [
        (busy.tab, A11yAction::Close),
        (other.tab, A11yAction::Press),
        (other.tab, A11yAction::ShowMenu),
    ] {
        assert!(!h.app.a11y_perform(WIN, TAB, tab.get(), action));
    }
    assert!(confirms(&mut h.app).is_empty(), "the open sheet stays");
    assert_eq!(ws(&h.app).tabs.active(), active);
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Confirm,
    });
    assert!(!ws(&h.app).tabs.iter().any(|t| t == busy.tab));
}

/// 滚出去的 tab 标成看不见；SCROLL_TO_VISIBLE 把它整个滚进来，不切 tab。
#[test]
#[cfg(target_os = "macos")]
fn scrolled_out_tabs_can_be_revealed() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Top;
    let mut h = offscreen_at(app, (600, 400), 1.0);
    let tabs: Vec<FakeTab> = (0..20)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    let first = tabs[0].tab;
    h.app.render(WIN);
    let visible = |app: &Session, tab: TabId| {
        chrome(app).items.iter().find_map(|i| match i {
            A11yItem::Tab { id, visible, .. } if *id == tab => Some(*visible),
            _ => None,
        })
    };
    let last = tabs[19].tab;
    assert_eq!(visible(&h.app, last), Some(true), "the active tab is shown");
    assert_eq!(visible(&h.app, first), Some(false), "scrolled out");

    assert!(
        h.app
            .a11y_perform(WIN, TAB, first.get(), A11yAction::ScrollToVisible)
    );
    h.app.render(WIN);
    assert_eq!(visible(&h.app, first), Some(true));
    let c = chrome(&h.app);
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let r = c
        .items
        .iter()
        .find(|i| i.id() == first.get())
        .unwrap()
        .rect();
    assert!(r.x >= l.area.x && r.x + r.w <= l.area.x + l.area.w + 0.01);
    assert_eq!(ws(&h.app).tabs.active(), Some(last), "it does not switch");

    // 已经看得见：什么也不做。
    assert!(
        h.app
            .a11y_perform(WIN, TAB, first.get(), A11yAction::ScrollToVisible)
    );
    assert_eq!(chrome(&h.app), c);
}

/// 正在关的窗口：什么也不列，动作都返回 false。
#[test]
#[cfg(target_os = "macos")]
fn a_closing_window_lists_nothing() {
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    assert!(h.app.a11y_chrome(WIN).is_some());
    h.app.windows.get_mut(WIN).unwrap().closing = true;
    assert!(h.app.a11y_chrome(WIN).is_none());
    assert!(!h.app.a11y_perform(WIN, TAB, a.tab.get(), A11yAction::Press));
}

/// 侧栏收起：没有整块的矩形，只有停在网格上方那一条里的开关和加号。
#[test]
#[cfg(target_os = "macos")]
fn a_collapsed_sidebar_lists_only_its_buttons() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    assert!(h.app.a11y_perform(WIN, TOGGLE, 0, A11yAction::Press));
    // 滑完再看。
    let until = Instant::now() + Duration::from_secs(5);
    while ws(&h.app).sidebar_anim.is_some() && Instant::now() < until {
        h.app.render(WIN);
        std::thread::sleep(Duration::from_millis(10));
    }
    h.app.render(WIN);
    let c = chrome(&h.app);
    assert!(c.vertical);
    assert_eq!(c.bar, None);
    let mut k: Vec<u8> = c.items.iter().map(A11yItem::kind).collect();
    k.sort();
    assert_eq!(k, [NEW_TAB, TOGGLE]);
    let toggle = c.items.iter().find(|i| i.kind() == TOGGLE).unwrap();
    assert_eq!(toggle.label(), Some("Show Sidebar"));
}

/// JSON 的样子（sotty.h）：kind 是数字，按钮没有 id 和 visible，组带 expanded，分组按钮带 value。
#[test]
#[cfg(target_os = "macos")]
fn the_json_follows_sotty_h() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let c = chrome(&h.app);
    let v: serde_json::Value = serde_json::from_str(&c.to_json()).unwrap();
    assert_eq!(v["orientation"], "vertical");
    let bar = c.bar.unwrap();
    assert_eq!(v["bar"], serde_json::json!([bar.x, bar.y, bar.w, bar.h]));
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), c.items.len());
    let of = |kind: u8| {
        items
            .iter()
            .find(|i| i["kind"] == u64::from(kind))
            .unwrap_or_else(|| panic!("no kind {kind}: {items:?}"))
    };
    let menu = of(GROUP_MENU);
    assert_eq!(
        (menu["label"].as_str(), menu["value"].as_str()),
        (Some("Group Tabs"), Some("By Status"))
    );
    assert!(menu.get("id").is_none() && menu.get("visible").is_none());
    let group = of(GROUP);
    assert_eq!(group["label"], "Other, 1 tab");
    assert_eq!(
        (group["expanded"].as_bool(), group["visible"].as_bool()),
        (Some(true), Some(true))
    );
    let tab = of(TAB);
    assert_eq!(tab["id"], a.tab.get());
    assert!(tab.get("label").is_none());
    assert_eq!(tab["visible"], true);
}

/// 一次查询加拼 JSON 的耗时：50 个 tab，按项目分 5 组和按状态分组。手动跑：
/// `cargo test -p sotty-appcore --release --lib -- --ignored a11y_chrome_cost --nocapture`。
#[test]
#[ignore]
#[cfg(target_os = "macos")]
fn a11y_chrome_cost() {
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    let roots: Vec<PathBuf> = (0..5)
        .map(|i| {
            let r = base.join(format!("project-{i}"));
            std::fs::create_dir_all(r.join(".git")).unwrap();
            r
        })
        .collect();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1200, 900), 2.0);
    // 项目组要等 shell 用 OSC 7 报了目录、后台找到项目根。
    for i in 0..50 {
        let report = format!(
            "printf '\\033]7;file://localhost{}\\007'; exec sleep 30",
            roots[i % 5].display()
        );
        super::events::open_vt_tab(&mut h.app, &report);
    }
    h.app.set_group_by(GroupBy::Folder);
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        h.app.process_main_queue();
        h.app.render(WIN);
        let n = groups(&chrome(&h.app)).len();
        if n == 5 || Instant::now() > until {
            assert_eq!(n, 5, "five project groups");
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let cost = |app: &Session| {
        let mut best = Duration::MAX;
        let mut len = 0;
        for _ in 0..50 {
            let t = Instant::now();
            let json = chrome(app).to_json();
            best = best.min(t.elapsed());
            len = json.len();
        }
        (best, len)
    };
    let (best, len) = cost(&h.app);
    println!("a11y_chrome + json, 50 tabs in 5 projects: {best:?} (best of 50), {len} bytes");
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let (best, len) = cost(&h.app);
    let items = chrome(&h.app).items.len();
    println!(
        "a11y_chrome + json, 50 tabs by status: {best:?} (best of 50), {len} bytes, {items} items"
    );
}
