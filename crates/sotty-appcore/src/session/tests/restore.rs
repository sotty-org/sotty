//! 会话恢复（S2）的接线：存下来再交给另一个 Session 恢复，坏数据，什么时候发
//! RESTORABLE_CHANGED。数据格式本身的规则在 `crate::restore` 的测试里。
//!
//! pane 起的是 `/bin/sh -c`（[`Session::test_shell`]），不起用户的登录 shell，不读 rc、不写历史。

#![cfg(target_os = "macos")]

use std::path::Path;

use super::events::ChanWake;
use super::*;
use crate::config::RestoreMode;
use crate::pane_tree::{Axis, Flat};
use crate::restore::{self, SavedPane, SavedTab, SavedWindow};

/// 有内核工厂（fake 内核）的 Session，pane 里跑 `sleep`。
fn app_with(mode: RestoreMode) -> Session {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.restore_mode = mode;
    app.core_factory = Some(Box::new(
        |_| Box::new(crate::fake_core::FakeCore::default()),
    ));
    app.test_shell = Some(sh("exec sleep 60"));
    app
}

fn sh(script: &str) -> (String, Vec<String>) {
    ("/bin/sh".into(), vec!["-c".into(), script.into()])
}

/// 照前端的顺序：接上窗口、定下网格、start。
fn started(app: Session) -> Offscreen {
    let mut h = offscreen(app);
    h.app.set_titlebar(WIN, TitlebarMetrics::default());
    h.app.start();
    h
}

/// 照恢复时的顺序：接上窗口、交恢复数据、定下网格、start。返回 restore_window 的结果。
fn restored(app: Session, state: &str) -> (Offscreen, bool) {
    let mut h = offscreen(app);
    let used = h.app.restore_window(WIN, state.as_bytes());
    h.app.set_titlebar(WIN, TitlebarMetrics::default());
    h.app.start();
    (h, used)
}

fn decoded(app: &mut Session, win: WindowId) -> SavedWindow {
    restore::decode(app.restorable_state(win).unwrap().as_bytes()).unwrap()
}

fn panes_of(w: &SavedWindow) -> Vec<&SavedPane> {
    w.tabs
        .iter()
        .flat_map(|t| &t.layout)
        .filter_map(|item| match item {
            Flat::Leaf(p) => Some(p),
            Flat::Split { .. } => None,
        })
        .collect()
}

/// 一次派发里每个窗口收到几次 RESTORABLE_CHANGED（前端每次派发调一次 sync_restorable）。
fn changed(app: &mut Session) -> HashMap<WindowId, usize> {
    app.sync_restorable();
    let mut seen = HashMap::new();
    drain(app, |effect| {
        if let Effect::Window(win, WindowEffect::RestorableChanged) = effect {
            *seen.entry(win).or_insert(0) += 1;
        }
    });
    seen
}

/// 改一下 Session。
type Step = Box<dyn Fn(&mut Session)>;

fn once(win: WindowId) -> HashMap<WindowId, usize> {
    HashMap::from([(win, 1)])
}

/// 存下来再恢复：tab 的顺序和活动 tab、分屏的结构和比例、焦点、放大、用户改的标题、工作目录、
/// 收起的组、tab 和 pane 的对外编号都一样。
#[test]
fn a_window_round_trips() {
    let mut a = started(app_with(RestoreMode::System));
    let first = a.app.active_tab(WIN).unwrap();
    a.app.split(WIN, SplitDir::Right);
    a.app.split(WIN, SplitDir::Down);
    a.app.with_active_tree(WIN, |tree, p| {
        assert!(tree.nudge(crate::pane_tree::Direction::Left, 40.0, p));
        tree.toggle_zoom();
    });
    a.app.rename_tab(first, Some("api"));
    a.app.open_tab(WIN);
    // 活动的是后开的那个（第 1 个）。
    let folder = GroupKey::Folder(Arc::from(Path::new("/src/sotty")));
    a.app
        .windows
        .view_mut(WIN)
        .unwrap()
        .collapsed
        .insert((GroupBy::Folder, folder.clone()));
    let saved = decoded(&mut a.app, WIN);
    // 先确认存的就是做过的那些。
    assert_eq!((saved.tabs.len(), saved.active), (2, 1));
    assert!(saved.tabs[0].zoomed);
    assert_eq!(panes_of(&saved).len(), 4);
    assert!(
        panes_of(&saved)[..3]
            .iter()
            .all(|p| p.title.as_deref() == Some("api"))
    );
    assert!(panes_of(&saved).iter().all(|p| p.cwd.is_some()));
    assert_eq!(saved.collapsed, [(GroupBy::Folder, folder)]);

    let state = a.app.restorable_state(WIN).unwrap();
    let (mut b, used) = restored(app_with(RestoreMode::System), &state);
    assert!(used);
    assert_eq!(decoded(&mut b.app, WIN), saved);
    // 恢复出来的 pane 真的用着存下的编号，tab 的标题也回来了。
    assert_eq!(b.app.active_tab(WIN), Some(b.tabs(WIN)[1]));
    let tab = b.tabs(WIN)[0];
    let ids: Vec<&str> = b
        .app
        .panes
        .of_tab(tab)
        .map(|p| p.pane_id.as_str())
        .collect();
    let want: Vec<&str> = panes_of(&saved)[..3]
        .iter()
        .map(|p| p.uid.as_deref().unwrap())
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(ids.iter().all(|id| want.contains(id)), "{ids:?} {want:?}");
    assert_eq!(b.app.tab_title(tab), "api");
}

/// 恢复出来的 shell 看到的 `$SOTTY_PANE_ID` 和存的时候一样（真的 sotty-vt，子进程把它打到屏幕上）。
#[test]
fn the_shell_sees_the_saved_pane_id() {
    let vt = |mode| {
        let (tx, wakes) = mpsc::channel();
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(ChanWake(tx)));
        app.restore_mode = mode;
        app.core_factory = Some(Box::new(|config| {
            Box::new(sotty_vt::Terminal::new(config.clone()))
        }));
        app.test_shell = Some(sh("printf 'id=%s\\n' \"$SOTTY_PANE_ID\"; exec sleep 60"));
        (app, wakes)
    };
    let shows = |h: &mut Offscreen, wakes: &mpsc::Receiver<()>, text: &str| {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            h.app.process_main_queue();
            h.app.tick(Instant::now());
            h.app.render(WIN);
            let tab = h.app.active_tab(WIN).unwrap();
            let screen =
                crate::view_text::visible_text(&h.app.panes.focused(tab).unwrap().snapshot());
            if screen.contains(text) {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "timed out waiting for {text:?}: {screen:?}"
            );
            let _ = wakes.recv_timeout(left.min(Duration::from_millis(50)));
        }
    };

    let (app, wakes) = vt(RestoreMode::Always);
    let mut a = started(app);
    let tab = a.app.active_tab(WIN).unwrap();
    let id = a.app.panes.focused(tab).unwrap().pane_id.clone();
    shows(&mut a, &wakes, &format!("id={id}"));
    let state = a.app.restorable_state(WIN).unwrap();
    drop(a);

    let (app, wakes) = vt(RestoreMode::Always);
    let (mut b, used) = restored(app, &state);
    assert!(used);
    shows(&mut b, &wakes, &format!("id={id}"));
}

/// 编号已经被活着的 tab、pane 占了（或者同一份数据里重复）时换新的；工作目录不在了、或者不是
/// 目录时用 home。
#[test]
fn taken_ids_and_missing_dirs_are_replaced() {
    let mut h = started(app_with(RestoreMode::System));
    let live_tab = h.app.active_tab(WIN).unwrap();
    let live_tab_uid = h.app.tab_uid(live_tab);
    let live_pane = h.app.panes.focused(live_tab).unwrap().pane_id.clone();
    let fresh = "0a1b2c3d-0000-4000-8000-00000000abcd";
    let pane = |uid: &str, cwd: &str| {
        Flat::Leaf(SavedPane {
            uid: Some(uid.to_owned()),
            cwd: Some(cwd.into()),
            title: None,
            agent: None,
        })
    };
    let saved = SavedWindow {
        tabs: vec![SavedTab {
            uid: Some(live_tab_uid.clone()),
            layout: vec![
                Flat::Split {
                    axis: Axis::LeftRight,
                    ratio: 0.5,
                },
                pane(&live_pane, "/no/such/dir/for/sotty"),
                Flat::Split {
                    axis: Axis::TopBottom,
                    ratio: 0.5,
                },
                pane(fresh, "/"),
                // 是文件，不是目录。
                pane(fresh, "/etc/hosts"),
            ],
            focus: 0,
            zoomed: false,
            root: None,
        }],
        ..Default::default()
    };
    h.attach_unlaid(WIN2, 0);
    assert!(
        h.app
            .restore_window(WIN2, restore::encode(&saved).as_bytes())
    );
    h.app.set_titlebar(WIN2, TitlebarMetrics::default());

    let back = decoded(&mut h.app, WIN2);
    let tab_uid = back.tabs[0].uid.clone().unwrap();
    assert_ne!(tab_uid, live_tab_uid);
    assert!(restore::is_uuid(&tab_uid));
    let uids: Vec<String> = panes_of(&back)
        .iter()
        .map(|p| p.uid.clone().unwrap())
        .collect();
    assert_ne!(uids[0], live_pane);
    assert!(restore::is_uuid(&uids[0]));
    // 第一个用上 fresh，重复的那个换新的。
    assert_eq!(uids[1], fresh);
    assert_ne!(uids[2], fresh);
    assert!(restore::is_uuid(&uids[2]));

    // 不在了的目录换成 home：shell 起在 home 里。
    let home = std::fs::canonicalize(std::env::var_os("HOME").unwrap()).unwrap();
    let tab = h.app.windows.get(WIN2).unwrap().tabs.active().unwrap();
    let ids = h.app.panes.tree(tab).unwrap().panes();
    for id in [ids[0], ids[2]] {
        wait_until("the restored shell reports its directory", || {
            h.app
                .panes
                .get(id)
                .and_then(Pane::shell_cwd)
                .and_then(|d| std::fs::canonicalize(d).ok())
                == Some(home.clone())
        });
    }
}

/// 一个 tab 有 `n` 个 pane（往右连着分）。
fn tab_of(n: usize) -> SavedTab {
    let mut layout = Vec::new();
    for _ in 1..n {
        layout.push(Flat::Split {
            axis: Axis::LeftRight,
            ratio: 0.5,
        });
    }
    layout.extend((0..n).map(|_| {
        Flat::Leaf(SavedPane {
            uid: None,
            cwd: None,
            title: None,
            agent: None,
        })
    }));
    SavedTab {
        uid: None,
        layout,
        focus: 0,
        zoomed: false,
        root: None,
    }
}

/// 恢复的 pane 总数所有窗口一起算：开了就超的 tab 整个丢掉，后面装得下的照常开。
#[test]
fn restored_panes_share_one_limit() {
    let mut app = app_with(RestoreMode::System);
    app.restore_budget = 3;
    let first = SavedWindow {
        tabs: vec![tab_of(2)],
        ..Default::default()
    };
    let (mut h, used) = restored(app, &restore::encode(&first));
    assert!(used);
    assert_eq!(h.app.restore_budget, 1);

    let second = SavedWindow {
        tabs: vec![tab_of(2), tab_of(1)],
        ..Default::default()
    };
    h.attach_unlaid(WIN2, 0);
    assert!(
        h.app
            .restore_window(WIN2, restore::encode(&second).as_bytes())
    );
    h.app.set_titlebar(WIN2, TitlebarMetrics::default());
    let back = decoded(&mut h.app, WIN2);
    assert_eq!(back.tabs.len(), 1, "the two-pane tab is dropped");
    assert_eq!(panes_of(&back).len(), 1);
    assert_eq!(h.app.restore_budget, 0);
    // 一个也开不出来：照常开默认的 tab。
    h.attach_unlaid(WindowId(9), 0);
    assert!(
        h.app
            .restore_window(WindowId(9), restore::encode(&second).as_bytes())
    );
    h.app.set_titlebar(WindowId(9), TitlebarMetrics::default());
    assert_eq!(h.app.windows.get(WindowId(9)).unwrap().tabs.len(), 1);
    // 存的是开出来的默认 tab。
    let tab = h
        .app
        .windows
        .get(WindowId(9))
        .unwrap()
        .tabs
        .active()
        .unwrap();
    let live = h.app.panes.focused(tab).unwrap().pane_id.clone();
    let back = decoded(&mut h.app, WindowId(9));
    assert_eq!(back.tabs.len(), 1);
    assert_eq!(panes_of(&back).len(), 1);
    assert_eq!(panes_of(&back)[0].uid.as_deref(), Some(live.as_str()));
}

/// 起不来的 tab 不占额度。
#[test]
fn tabs_that_do_not_start_use_no_budget() {
    let mut app = app_with(RestoreMode::System);
    app.restore_budget = 3;
    let mut h = started(app);
    let good = h.app.test_shell.take();
    h.app.test_shell = Some(("/no/such/shell/for/sotty".into(), Vec::new()));
    let three = SavedWindow {
        tabs: vec![tab_of(3)],
        ..Default::default()
    };
    h.attach_unlaid(WIN2, 0);
    assert!(
        h.app
            .restore_window(WIN2, restore::encode(&three).as_bytes())
    );
    h.app.set_titlebar(WIN2, TitlebarMetrics::default());
    assert_eq!(h.app.restore_budget, 3);

    h.app.test_shell = good;
    h.attach_unlaid(WindowId(9), 0);
    assert!(
        h.app
            .restore_window(WindowId(9), restore::encode(&three).as_bytes())
    );
    h.app.set_titlebar(WindowId(9), TitlebarMetrics::default());
    assert_eq!(panes_of(&decoded(&mut h.app, WindowId(9))).len(), 3);
    assert_eq!(h.app.restore_budget, 0);
}

/// 交了恢复数据、tab 还没开出来时，交回交进来的那份（还没开 tab 就退出时上次存的不丢）；开出来
/// 以后按开出来的 tab 编码。tab 都关了、正在关、没交过数据也没开 tab、never 时什么也不存。
#[test]
fn a_window_waiting_to_restore_hands_back_its_state() {
    let mut a = started(app_with(RestoreMode::System));
    a.app.split(WIN, SplitDir::Right);
    let state = a.app.restorable_state(WIN).unwrap();
    let saved = restore::decode(state.as_bytes()).unwrap();

    let mut h = offscreen(app_with(RestoreMode::System));
    assert!(h.app.restore_window(WIN, state.as_bytes()));
    let pending = h.app.restorable_state(WIN).unwrap();
    assert_eq!(restore::decode(pending.as_bytes()).unwrap(), saved);
    h.app.set_titlebar(WIN, TitlebarMetrics::default());
    h.app.start();
    let opened = decoded(&mut h.app, WIN);
    let uids = |w: &SavedWindow| -> Vec<Option<String>> {
        panes_of(w).iter().map(|p| p.uid.clone()).collect()
    };
    assert_eq!(uids(&opened), uids(&saved));

    // 没交过数据、还没开 tab。
    h.attach_unlaid(WIN2, 0);
    assert_eq!(h.app.restorable_state(WIN2), None);
    // 交了数据、还没开 tab 就关掉。
    h.attach_unlaid(WindowId(9), 0);
    assert!(h.app.restore_window(WindowId(9), state.as_bytes()));
    assert!(h.app.restorable_state(WindowId(9)).is_some());
    h.app.close_window(WindowId(9));
    assert_eq!(h.app.restorable_state(WindowId(9)), None);
    // tab 都关了。
    for tab in h.tabs(WIN) {
        h.app.close_tab(tab);
    }
    assert_eq!(h.app.restorable_state(WIN), None);

    let mut never = offscreen(app_with(RestoreMode::Never));
    assert!(!never.app.restore_window(WIN, state.as_bytes()));
    assert_eq!(never.app.restorable_state(WIN), None);
}

/// 整份不用：never、不是 JSON、交得太晚（已经定下网格）。窗口照常开一个默认的 tab。
#[test]
fn unusable_state_opens_the_default_tab() {
    let mut a = started(app_with(RestoreMode::System));
    a.app.split(WIN, SplitDir::Right);
    let state = a.app.restorable_state(WIN).unwrap();

    let (mut never, used) = restored(app_with(RestoreMode::Never), &state);
    assert!(!used);
    assert_eq!(ws(&never.app).tabs.len(), 1);
    assert_eq!(never.app.restorable_state(WIN), None);

    let (mut garbage, used) = restored(app_with(RestoreMode::System), "{\"sotty_session\": 1");
    assert!(!used);
    let tab = garbage.app.active_tab(WIN).unwrap();
    assert_eq!(garbage.app.panes.tree(tab).unwrap().len(), 1);
    assert_eq!(decoded(&mut garbage.app, WIN).tabs.len(), 1);

    // 已经定下网格，还没 start（还没有 tab）：也不再收。
    let mut laid = offscreen(app_with(RestoreMode::System));
    laid.app.set_titlebar(WIN, TitlebarMetrics::default());
    assert!(!laid.app.restore_window(WIN, state.as_bytes()));
    laid.app.start();
    assert_eq!(laid.app.panes.tree(laid.tabs(WIN)[0]).unwrap().len(), 1);

    // 已经定下网格，也开了 tab：不再收。
    let mut late = started(app_with(RestoreMode::System));
    assert!(!late.app.restore_window(WIN, state.as_bytes()));
    // start 之后建的窗口，定下网格之前交的照样用上，定下网格时开。
    late.attach_unlaid(WIN2, 0);
    assert!(late.app.restore_window(WIN2, state.as_bytes()));
    assert!(late.tabs(WIN2).is_empty());
    late.app.set_titlebar(WIN2, TitlebarMetrics::default());
    let tab = late.tabs(WIN2)[0];
    assert_eq!(late.app.panes.tree(tab).unwrap().len(), 2);
    // 定下网格以后再交：不收。
    assert!(!late.app.restore_window(WIN2, state.as_bytes()));
}

/// restore 是 never 时一次也不发。
#[test]
fn never_sends_no_restorable_changes() {
    let mut h = started(app_with(RestoreMode::Never));
    assert!(changed(&mut h.app).is_empty());
    h.app.split(WIN, SplitDir::Right);
    h.app.open_tab(WIN);
    assert!(changed(&mut h.app).is_empty());
    assert_eq!(h.app.restorable_state(WIN), None);
}

/// 内容变了才发，一次派发里每个窗口最多一次；拖分隔线的过程中不发，松手时发。
#[test]
fn restorable_changes_are_sent_once_per_window() {
    use sotty_core::MouseButton::Left;
    let mut h = started(app_with(RestoreMode::System));
    // 窗口第一次有了 tab。
    assert_eq!(changed(&mut h.app), once(WIN));
    assert!(changed(&mut h.app).is_empty());

    // 几件事攒在一次派发里：只发一次。
    let first = h.app.active_tab(WIN).unwrap();
    h.app.split(WIN, SplitDir::Right);
    h.app.rename_tab(first, Some("api"));
    h.app.open_tab(WIN);
    assert_eq!(changed(&mut h.app), once(WIN));
    assert!(changed(&mut h.app).is_empty());

    // 拖分隔线：过程中不发，松手时发一次。
    h.app.perform(WIN, Action::SelectTab(0));
    assert_eq!(changed(&mut h.app), once(WIN));
    let divider = h.app.active_layout(WIN).dividers[0].rect;
    // 窗口是 2x：指针给物理像素。
    let at = px(divider.x + divider.w / 2.0, divider.y + divider.h / 2.0);
    h.app.pointer_moved(WIN, at);
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.pointer_moved(WIN, (at.0 + 30.0, at.1));
    assert!(ws(&h.app).split_drag.is_some());
    assert!(changed(&mut h.app).is_empty());
    h.app.pointer_moved(WIN, (at.0 + 60.0, at.1));
    assert!(changed(&mut h.app).is_empty());
    h.app.mouse_button(WIN, Some(Left), false, None);
    assert_eq!(changed(&mut h.app), once(WIN));

    // 每一种变化各自都发。
    let steps: Vec<(&str, Step)> = vec![
        // 先换焦点再放大：放大着换焦点会顺带还原，测不出焦点本身。
        (
            "focus",
            Box::new(|app| {
                app.with_active_tree(WIN, |t, _| {
                    assert!(!t.zoomed());
                    t.focus_cycle(1);
                })
            }),
        ),
        (
            "zoom",
            Box::new(|app| app.with_active_tree(WIN, |t, _| t.toggle_zoom())),
        ),
        (
            "cwd",
            Box::new(|app| {
                let tab = app.active_tab(WIN).unwrap();
                app.panes.focused_mut(tab).unwrap().reported_cwd =
                    Some(Arc::from(Path::new("/tmp")));
            }),
        ),
        (
            "collapse",
            Box::new(|app| {
                app.windows
                    .view_mut(WIN)
                    .unwrap()
                    .collapsed
                    .insert((GroupBy::Status, GroupKey::Working));
            }),
        ),
        (
            "rename",
            Box::new(|app| {
                let tab = app.active_tab(WIN).unwrap();
                app.rename_tab(tab, Some("db"));
            }),
        ),
        ("split", Box::new(|app| app.split(WIN, SplitDir::Down))),
        (
            "switch tab",
            Box::new(|app| app.perform(WIN, Action::SelectTab(1))),
        ),
        (
            "close tab",
            Box::new(|app| app.perform(WIN, Action::CloseTab)),
        ),
    ];
    for (what, step) in steps {
        step(&mut h.app);
        assert_eq!(changed(&mut h.app), once(WIN), "{what}");
    }
}

/// tab 挪到别的窗口：两个窗口都发，各一次。
#[test]
fn moving_a_tab_changes_both_windows() {
    let mut h = started(app_with(RestoreMode::System));
    h.app.open_tab(WIN);
    h.attach(WIN2, 0);
    let _ = changed(&mut h.app);
    let tab = h.app.active_tab(WIN).unwrap();
    h.app.move_tab(tab, WIN2, 0);
    assert_eq!(changed(&mut h.app), HashMap::from([(WIN, 1), (WIN2, 1)]));
    assert!(changed(&mut h.app).is_empty());
}

/// 往同一个方向连着分屏到嵌套的上限（每次分新的那个），存了再恢复，结构一样。256 个 pane 的
/// 结构在 `crate::restore` 的测试里（这里每个 pane 一个 PTY）。
#[test]
fn the_deepest_chain_of_splits_round_trips() {
    let depth = crate::pane_tree::MAX_DEPTH;
    let uid = |i: usize| format!("0a1b2c3d-0000-4000-8000-{i:012x}");
    let mut layout = Vec::new();
    for i in 0..depth {
        layout.push(Flat::Split {
            axis: Axis::LeftRight,
            ratio: 0.5,
        });
        layout.push(Flat::Leaf(SavedPane {
            uid: Some(uid(i)),
            cwd: Some("/".into()),
            title: None,
            agent: None,
        }));
    }
    layout.push(Flat::Leaf(SavedPane {
        uid: Some(uid(depth)),
        cwd: Some("/".into()),
        title: None,
        agent: None,
    }));
    let saved = SavedWindow {
        tabs: vec![SavedTab {
            uid: Some(uid(999)),
            layout,
            focus: depth,
            zoomed: false,
            root: None,
        }],
        ..Default::default()
    };
    let (mut h, used) = restored(app_with(RestoreMode::System), &restore::encode(&saved));
    assert!(used);
    let back = decoded(&mut h.app, WIN);
    assert_eq!(back.tabs[0].layout.len(), saved.tabs[0].layout.len());
    // 工作目录取的是 shell 当时的目录，不比；别的都一样。
    let strip = |w: &SavedWindow| -> Vec<Flat<Option<String>>> {
        w.tabs[0]
            .layout
            .iter()
            .map(|item| match item {
                Flat::Split { axis, ratio } => Flat::Split {
                    axis: *axis,
                    ratio: *ratio,
                },
                Flat::Leaf(p) => Flat::Leaf(p.uid.clone()),
            })
            .collect()
    };
    assert_eq!(strip(&back), strip(&saved));
    assert_eq!(back.tabs[0].focus, depth);
    assert_eq!(back.tabs[0].uid, saved.tabs[0].uid);
}

/// 启动时恢复几个窗口：都在 start 之前交，start 时每个窗口各开各的；交不出数据的窗口开默认的
/// tab。
#[test]
fn every_window_open_at_start_gets_its_tabs() {
    let mut a = started(app_with(RestoreMode::System));
    a.app.split(WIN, SplitDir::Right);
    let state = a.app.restorable_state(WIN).unwrap();

    let mut h = offscreen(app_with(RestoreMode::System));
    h.attach_unlaid(WIN2, 0);
    h.attach_unlaid(WindowId(9), 0);
    assert!(h.app.restore_window(WIN, state.as_bytes()));
    assert!(h.app.restore_window(WIN2, state.as_bytes()));
    for win in [WIN, WIN2, WindowId(9)] {
        h.app.set_titlebar(win, TitlebarMetrics::default());
    }
    h.app.start();
    let panes = |h: &Offscreen, win| {
        let tabs = h.tabs(win);
        assert_eq!(tabs.len(), 1, "{win:?}");
        h.app.panes.tree(tabs[0]).unwrap().len()
    };
    assert_eq!(panes(&h, WIN), 2);
    assert_eq!(panes(&h, WIN2), 2);
    assert_eq!(panes(&h, WindowId(9)), 1);
    // 两个窗口交的是同一份数据：先开的用上存下的编号，后开的撞了，换新的。
    let uids = |h: &mut Offscreen, win| {
        let w = decoded(&mut h.app, win);
        let mut ids: Vec<String> = panes_of(&w)
            .iter()
            .map(|p| p.uid.clone().unwrap())
            .collect();
        ids.extend(w.tabs.iter().map(|t| t.uid.clone().unwrap()));
        ids
    };
    let saved = uids(&mut a, WIN);
    let (first, second) = (uids(&mut h, WIN), uids(&mut h, WIN2));
    assert_eq!(first, saved, "the first window keeps the saved ids");
    for id in &second {
        assert!(!saved.contains(id), "{id} is taken by the other window");
        assert!(restore::is_uuid(id));
    }
}

/// tab 的对外编号在 tab 没了以后从表里删掉：关掉的、整个拖进别的 tab 的都是。
#[test]
fn gone_tabs_forget_their_ids() {
    let mut h = started(app_with(RestoreMode::System));
    let first = h.app.active_tab(WIN).unwrap();
    h.app.open_tab(WIN);
    h.app.open_tab(WIN);
    let ids: Vec<TabId> = h.tabs(WIN);
    for &tab in &ids {
        h.app.tab_uid(tab);
    }
    assert_eq!(h.app.tab_uids.len(), 3);
    // 存的时候生成，不多生成。
    let _ = h.app.restorable_state(WIN);
    assert_eq!(h.app.tab_uids.len(), 3);

    h.app.close_tab(ids[2]);
    assert_eq!(h.app.tab_uids.len(), 2);
    assert!(!h.app.tab_uids.contains_key(&ids[2]));

    let target = h.app.panes.focused_id(first).unwrap();
    assert!(h.app.graft_tab(ids[1], target, SplitDir::Right));
    assert_eq!(h.app.tab_uids.len(), 1);
    assert!(h.app.tab_uids.contains_key(&first));
}
