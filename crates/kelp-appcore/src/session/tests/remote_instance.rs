use super::*;
use crate::remote::{Error, LEASE_TIME, Operation};
#[cfg(target_os = "macos")]
use crate::session::{A11yAction, A11yItem};
use kelp_term::input::{InputReceipt, InputStatus};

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
        Box::new(kelp_vt::Terminal::new(config.clone()))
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

/// 手机改过尺寸的终端不跟桌面布局；收回控制后这个记录要清掉，下次被控制但手机没改尺寸时，
/// 终端照常跟着桌面布局（控制条会占掉网格区顶部一条）。
#[test]
fn a_phone_size_is_forgotten_after_taking_back_control() {
    let (mut app, first) = super::remote::host();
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
    app.panes.get_mut(first).unwrap().resize(desktop);
    assert_eq!(app.panes.get(first).unwrap().size(), mobile);

    app.take_local_control(first).unwrap();
    assert_eq!(app.panes.get(first).unwrap().size(), desktop);
    let lease = app.remote_acquire_instance(phone, Instant::now()).unwrap();
    assert!(!app.panes.get(first).unwrap().control.local);
    app.panes.get_mut(first).unwrap().resize(GRID);
    assert_eq!(app.panes.get(first).unwrap().size(), GRID);
    assert_eq!(app.panes.get(first).unwrap().control.sized_by, None);
    app.remote_release_instance(phone, lease, Instant::now())
        .unwrap();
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
