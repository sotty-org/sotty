use super::*;
use crate::remote::{Error, LEASE_TIME, Operation};
#[cfg(target_os = "macos")]
use crate::session::{A11yAction, A11yItem};
use sotty_term::input::{InputReceipt, InputStatus};

fn written(receipt: InputReceipt) {
    let until = Instant::now() + Duration::from_secs(5);
    while matches!(receipt.status(), InputStatus::Accepted { .. }) {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(receipt.status(), InputStatus::Written { .. }));
}

#[test]
fn instance_lease_covers_existing_and_new_panes_without_resizing_them() {
    let (mut app, first) = super::remote::host();
    let second = super::remote::add_terminal(&mut app);
    let phone = app.remote_open("Phone").unwrap();
    let other = app.remote_open("Other").unwrap();
    let now = Instant::now();
    let lease = app.remote_acquire_instance(phone, now).unwrap();
    assert_eq!(app.remote_acquire_instance(other, now), Err(Error::Busy));
    assert!(app.instance_catalog_control(phone).mine);
    assert!(!app.instance_catalog_control(other).mine);
    for id in [first, second] {
        let pane = app.panes.get(id).unwrap();
        assert_eq!(pane.size(), GRID);
        assert!(!pane.commit_text("LOCAL_MUST_NOT_WRITE"));
    }
    // 走生产spawn路径，而非测试直接插入pane。
    app.core_factory = Some(Box::new(|config| {
        Box::new(sotty_vt::Terminal::new(config.clone()))
    }));
    app.test_shell = Some((
        "/bin/sh".into(),
        vec!["-c".into(), "stty raw -echo; exec cat".into()],
    ));
    let new = app.panes.alloc();
    let pane = app.spawn_pane(WIN, new, GRID, None).unwrap();
    assert!(!pane.commit_text("NEW_LOCAL_MUST_NOT_WRITE"));
    assert_eq!(pane.size(), GRID);
    let tab = app.tab_ids.alloc();
    app.windows.get_mut(WIN).unwrap().tabs.open(tab);
    app.panes.add_tab(tab, new, pane);

    let watch_a = app.remote_watch(phone, first).unwrap();
    let _watch_b = app.remote_watch(phone, second).unwrap();
    written(
        app.remote_operate_instance(phone, first, lease, 1, Operation::Text("FIRST"), now)
            .unwrap(),
    );
    written(
        app.remote_operate_instance(phone, second, lease, 2, Operation::Text("SECOND"), now)
            .unwrap(),
    );
    let mobile = GridSize {
        cols: 40,
        rows: 12,
        ..GRID
    };
    written(
        app.remote_operate_instance(phone, second, lease, 3, Operation::Resize(mobile), now)
            .unwrap(),
    );
    assert_eq!(app.panes.get(first).unwrap().size(), GRID);
    assert_eq!(app.panes.get(second).unwrap().size(), mobile);
    assert_eq!(app.panes.get(new).unwrap().size(), GRID);
    app.remote_unwatch(phone, watch_a).unwrap();
    assert!(app.remote.instance.is_some());
    assert!(matches!(
        app.remote_operate_instance(phone, first, lease, 4, Operation::Text("UNWATCHED"), now),
        Err(Error::MissingView)
    ));
    app.remote_watch(phone, first).unwrap();
    written(
        app.remote_operate_instance(phone, first, lease, 5, Operation::Text("BACK"), now)
            .unwrap(),
    );
    let permits: Vec<_> = app
        .panes
        .values()
        .map(|p| p.control.authority.permit())
        .collect();
    app.take_local_control(second).unwrap();
    assert!(
        app.panes
            .values()
            .all(|p| p.control.local && p.size() == GRID)
    );
    assert!(permits.iter().all(|p| !p.is_current()));
    assert!(!app.instance_catalog_control(phone).mine);
    assert!(matches!(
        app.remote_operate_instance(phone, first, lease, 6, Operation::Text("STALE"), now),
        Err(Error::StaleLease)
    ));
}

/// 被控制期间桌面的布局不改任何终端的尺寸：手机改过的保持手机的尺寸，手机没打开的保持原来的
/// 尺寸（遮罩盖着，桌面看不到）。收回时都换成最新的桌面尺寸；下次被控制时同样不跟布局。
#[test]
fn the_desktop_layout_never_resizes_a_controlled_terminal() {
    let (mut app, first) = super::remote::host();
    let second = super::remote::add_terminal(&mut app);
    let now = Instant::now();
    let phone = app.remote_open("Phone").unwrap();
    let lease = app.remote_acquire_instance(phone, now).unwrap();
    app.remote_watch(phone, first).unwrap();
    let mobile = GridSize {
        cols: 40,
        rows: 12,
        ..GRID
    };
    written(
        app.remote_operate_instance(phone, first, lease, 1, Operation::Resize(mobile), now)
            .unwrap(),
    );
    let desktop = GridSize {
        cols: GRID.cols - 2,
        rows: GRID.rows - 3,
        ..GRID
    };
    for id in [first, second] {
        app.panes.get_mut(id).unwrap().resize(desktop);
    }
    assert_eq!(app.panes.get(first).unwrap().size(), mobile);
    assert_eq!(app.panes.get(second).unwrap().size(), GRID, "never watched");

    app.take_local_control(first).unwrap();
    for id in [first, second] {
        assert_eq!(app.panes.get(id).unwrap().size(), desktop);
    }
    let lease = app.remote_acquire_instance(phone, Instant::now()).unwrap();
    app.panes.get_mut(first).unwrap().resize(GRID);
    assert_eq!(app.panes.get(first).unwrap().size(), desktop);
    app.remote_release_instance(phone, lease, Instant::now())
        .unwrap();
    // 谁也没在控制（租约放掉了）时也一样。
    app.panes.get_mut(first).unwrap().resize(GRID);
    assert_eq!(app.panes.get(first).unwrap().size(), desktop);
    app.take_local_instance_control();
    assert_eq!(app.panes.get(first).unwrap().size(), GRID);
}

/// 收回时终端已经是桌面的尺寸（手机没改过，或者改了又改回来）：不 resize 内核，程序的同步输出
/// （DEC 2026）不被收回控制打断。尺寸不一样时照常 resize。
#[test]
fn taking_back_at_the_desktop_size_keeps_a_synchronized_update() {
    let (mut app, untouched) = super::remote::host();
    let restored = super::remote::add_terminal(&mut app);
    let resized = super::remote::add_terminal(&mut app);
    let now = Instant::now();
    let phone = app.remote_open("Phone").unwrap();
    let lease = app.remote_acquire_instance(phone, now).unwrap();
    for id in [restored, resized] {
        app.remote_watch(phone, id).unwrap();
    }
    let mobile = GridSize {
        cols: 40,
        rows: 12,
        ..GRID
    };
    let mut seq = 0;
    let mut resize = |app: &mut Session, id: PaneId, size: GridSize| {
        seq += 1;
        written(
            app.remote_operate_instance(phone, id, lease, seq, Operation::Resize(size), now)
                .unwrap(),
        );
    };
    resize(&mut app, restored, mobile);
    resize(&mut app, restored, GRID);
    resize(&mut app, resized, mobile);
    let sync_held = |app: &Session, id: PaneId| {
        let mut snap = sotty_core::RenderSnapshot::default();
        app.panes.get(id).unwrap().core().lock().snapshot(&mut snap);
        snap.sync_held
    };
    for id in [untouched, restored, resized] {
        let core = app.panes.get(id).unwrap().core();
        core.lock().advance(b"\x1b[?2026h", Instant::now());
        assert!(sync_held(&app, id));
    }
    app.take_local_control(untouched).unwrap();
    for id in [untouched, restored, resized] {
        assert_eq!(app.panes.get(id).unwrap().size(), GRID);
    }
    assert!(sync_held(&app, untouched), "never resized by the phone");
    assert!(sync_held(&app, restored), "resized back by the phone");
    assert!(!sync_held(&app, resized), "a real resize ends the update");
}

#[test]
fn instance_disconnect_expiry_and_release_never_implicitly_grant_local_input() {
    let (mut app, first) = super::remote::host();
    let second = super::remote::add_terminal(&mut app);
    let now = Instant::now();
    let phone = app.remote_open("Phone").unwrap();
    let lease = app.remote_acquire_instance(phone, now).unwrap();
    let old: Vec<_> = app
        .panes
        .values()
        .map(|p| p.control.authority.permit())
        .collect();
    app.remote_disconnect(phone).unwrap();
    assert!(old.iter().all(|p| !p.is_current()));
    assert!(!app.instance_catalog_control(phone).connected);
    assert!(app.panes.values().all(|p| !p.commit_text("BLOCKED")));
    app.remote_tick(now + LEASE_TIME + Duration::from_secs(1));
    assert!(app.remote.instance_unowned);
    let other = app.remote_open("Other").unwrap();
    let fresh = app.remote_acquire_instance(other, Instant::now()).unwrap();
    assert_ne!(fresh, lease);
    for permit in old {
        permit.revoke_generation();
    }
    assert!(
        app.panes
            .values()
            .all(|p| p.control.authority.permit().is_current())
    );
    app.remote_release_instance(other, fresh, Instant::now())
        .unwrap();
    assert!(app.panes.values().all(|p| !p.commit_text("BLOCKED")));
    app.take_local_control(first).unwrap();
    assert!(app.panes.get(second).unwrap().control.local);
}

#[cfg(target_os = "macos")]
#[test]
fn instance_accessibility_has_one_control_and_reclaims_all_panes() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let first = super::remote::add_terminal(&mut h.app);
    let second = super::remote::add_terminal(&mut h.app);
    let connection = h.app.remote_open("Phone").unwrap();
    h.app
        .remote_acquire_instance(connection, Instant::now())
        .unwrap();
    let chrome = h.app.a11y_chrome(WIN).unwrap();
    let buttons: Vec<_> = chrome
        .items
        .iter()
        .filter(|i| i.kind() == A11yItem::TAKE_CONTROL)
        .collect();
    assert_eq!(buttons.len(), 1);
    assert!(h.app.a11y_perform(
        WIN,
        A11yItem::TAKE_CONTROL,
        buttons[0].id(),
        A11yAction::Press
    ));
    assert!(h.app.panes.get(first).unwrap().control.local);
    assert!(h.app.panes.get(second).unwrap().control.local);
}

/// 租约到点就不再算控制着实例，不等下一轮 tick 收回（手机的 new_tab、close_tab 按这个判断）。
#[test]
fn an_expired_lease_no_longer_holds_the_instance() {
    let (mut app, _) = super::remote::host();
    let phone = app.remote_open("Phone").unwrap();
    let now = Instant::now();
    let lease = app.remote_acquire_instance(phone, now).unwrap();
    assert!(app.holds_instance(phone, lease, now));
    assert!(!app.holds_instance(phone, lease, now + LEASE_TIME));
    assert!(app.remote.instance.is_none());
}
