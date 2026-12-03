//! 本地手机模拟器：直接调用正式 Session 接口，真实 sotty-vt + PTY，无网络和窗口。
use super::*;
use crate::remote::{Error, LEASE_TIME, Operation, Owner};
use sotty_core::{ViewRead, ViewRequest, ViewStart};
use sotty_term::input::{InputReceipt, InputStatus};

pub(super) fn host() -> (Session, PaneId) {
    let mut app = session(&clipboard(), Arc::new(NoWake));
    app.headless_window(WIN);
    let id = add_terminal(&mut app);
    (app, id)
}

pub(super) fn add_terminal(app: &mut Session) -> PaneId {
    let tab = app.tab_ids.alloc();
    app.windows.get_mut(WIN).unwrap().tabs.open(tab);
    let id = app.panes.alloc();
    let gate = WakeupGate::default();
    let listener = ProxyListener {
        pane: id,
        main_tx: app.main_tx.clone(),
        gate: gate.clone(),
    };
    let config = crate::setup::term_config(
        GRID,
        Default::default(),
        sotty_render::theme::Theme::dark().palette(),
        "test",
    );
    let pane = Pane::spawn(
        Box::new(sotty_vt::Terminal::new(config)),
        GRID,
        SpawnOptions {
            shell: Some((
                "/bin/sh".into(),
                vec!["-c".into(), "stty raw -echo; printf READY; exec cat".into()],
            )),
            ptys: app.ptys.clone(),
            ..Default::default()
        },
        gate,
        listener,
    )
    .unwrap();
    app.panes.add_tab(tab, id, pane);
    wait_for(|| contents(app, id).contains("READY"));
    id
}

fn wait_for(mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < end, "remote simulation timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn contents(app: &Session, id: PaneId) -> String {
    let mut out = sotty_core::RenderSnapshot::default();
    assert_eq!(
        app.panes.get(id).unwrap().core().lock().read_view(
            ViewRequest {
                start: ViewStart::Live,
                rows: GRID.rows
            },
            &mut out
        ),
        Some(ViewRead::Ready)
    );
    out.rows
        .iter()
        .flat_map(|r| r.cells.iter().map(|c| c.ch))
        .collect()
}

fn written(receipt: &InputReceipt) {
    wait_for(|| !matches!(receipt.status(), InputStatus::Accepted { .. }));
    assert!(
        matches!(receipt.status(), InputStatus::Written { .. }),
        "{:?}",
        receipt.status()
    );
}

fn phone() -> GridSize {
    GridSize {
        cols: 40,
        rows: 12,
        ..GRID
    }
}

#[test]
fn remote_phone_controls_existing_shell_and_desktop_explicitly_takes_back() {
    let (mut app, id) = host();
    let pid = app.panes.get(id).unwrap().child_pid();
    let now = Instant::now();
    let c = app.remote_open("Phone").unwrap();
    let v = app.remote_watch(c, id).unwrap();
    let info = app.remote_catalog(c).unwrap();
    assert_eq!(info[0].terminal, id);
    let (lease, resized) = app.remote_acquire(c, v, phone(), now).unwrap();
    written(&resized);
    assert!(!app.panes.get(id).unwrap().commit_text("LOCAL"));
    let r = app
        .remote_operate(c, id, lease, 1, Operation::Text("PHONE"), now)
        .unwrap();
    written(&r);
    wait_for(|| contents(&app, id).contains("PHONE"));
    assert!(!contents(&app, id).contains("LOCAL"));
    let desired = GridSize { cols: 100, ..GRID };
    app.panes.get_mut(id).unwrap().resize(desired);
    assert_eq!(app.panes.get(id).unwrap().size(), phone());
    app.take_local_control(id).unwrap();
    assert_eq!(app.panes.get(id).unwrap().size(), desired);
    assert!(matches!(
        app.remote_operate(c, id, lease, 2, Operation::Text("STALE"), now),
        Err(Error::StaleLease)
    ));
    assert!(app.panes.get(id).unwrap().commit_text("BACK"));
    wait_for(|| contents(&app, id).contains("BACK"));
    assert_eq!(app.panes.get(id).unwrap().child_pid(), pid);
    assert_eq!(app.remote_catalog(c).unwrap()[0].owner, Owner::Local);
}

#[test]
fn remote_sequence_deduplicates_and_invalid_operations_consume_their_number() {
    let (mut app, id) = host();
    let now = Instant::now();
    let c = app.remote_open("Phone").unwrap();
    let v = app.remote_watch(c, id).unwrap();
    let (lease, resize) = app.remote_acquire(c, v, phone(), now).unwrap();
    written(&resize);
    assert!(matches!(
        app.remote_operate(c, id, lease, 2, Operation::Text("skip"), now),
        Err(Error::OutOfOrder)
    ));
    written(
        &app.remote_operate(c, id, lease, 1, Operation::Text("ONCE"), now)
            .unwrap(),
    );
    written(
        &app.remote_operate(c, id, lease, 1, Operation::Text("TWICE"), now)
            .unwrap(),
    );
    let invalid = GridSize { cols: 0, ..phone() };
    assert!(matches!(
        app.remote_operate(c, id, lease, 2, Operation::Resize(invalid), now),
        Err(Error::InvalidGeometry)
    ));
    for seq in 3..=70 {
        written(
            &app.remote_operate(c, id, lease, seq, Operation::Text("."), now)
                .unwrap(),
        );
    }
    assert!(matches!(
        app.remote_operate(c, id, lease, 1, Operation::Text("REPLAY"), now),
        Err(Error::UnknownOutcome)
    ));
    written(
        &app.remote_operate(c, id, lease, 71, Operation::Text("END"), now)
            .unwrap(),
    );
    wait_for(|| contents(&app, id).contains("END"));
    let text = contents(&app, id);
    assert_eq!(text.matches("ONCE").count(), 1);
    assert!(!text.contains("TWICE") && !text.contains("REPLAY"));
}

#[test]
fn remote_disconnect_invalidates_connection_and_expiry_preserves_size() {
    let (mut app, id) = host();
    let now = Instant::now();
    let c = app.remote_open("Phone").unwrap();
    let v = app.remote_watch(c, id).unwrap();
    let (old, resize) = app.remote_acquire(c, v, phone(), now).unwrap();
    written(&resize);
    app.remote_disconnect(c).unwrap();
    assert!(
        !app.panes
            .get(id)
            .unwrap()
            .commit_text("no implicit takeover")
    );
    assert!(matches!(
        app.remote_operate(c, id, old, 1, Operation::Text("old"), now),
        Err(Error::MissingConnection)
    ));
    let c2 = app.remote_open("Phone").unwrap();
    let v2 = app.remote_watch(c2, id).unwrap();
    assert!(matches!(
        app.remote_acquire(c2, v2, GRID, now),
        Err(Error::Busy)
    ));
    app.remote_tick(now + LEASE_TIME);
    assert_eq!(app.panes.get(id).unwrap().size(), phone());
    assert_eq!(app.remote_catalog(c2).unwrap()[0].owner, Owner::Unowned);
    let (new, resize) = app.remote_acquire(c2, v2, GRID, now + LEASE_TIME).unwrap();
    assert_ne!(old, new);
    written(&resize);
    assert!(matches!(
        app.remote_operate(c2, id, old, 1, Operation::Text("old"), now + LEASE_TIME),
        Err(Error::StaleLease)
    ));
}

#[test]
fn remote_last_view_releases_without_killing_shell_and_closed_view_stays_closed() {
    let (mut app, id) = host();
    let c = app.remote_open("Phone").unwrap();
    let v1 = app.remote_watch(c, id).unwrap();
    let v2 = app.remote_watch(c, id).unwrap();
    let (lease, resize) = app.remote_acquire(c, v1, phone(), Instant::now()).unwrap();
    written(&resize);
    app.remote_unwatch(c, v1).unwrap();
    assert!(matches!(
        app.remote_catalog(c).unwrap()[0].owner,
        Owner::Remote { .. }
    ));
    app.remote_unwatch(c, v2).unwrap();
    assert_eq!(app.remote_catalog(c).unwrap()[0].owner, Owner::Unowned);
    let mut out = sotty_core::RenderSnapshot::default();
    assert_eq!(
        app.remote_read(
            c,
            v2,
            ViewRequest {
                start: ViewStart::Live,
                rows: 10
            },
            &mut out
        ),
        Err(Error::MissingView)
    );
    assert!(app.panes.get(id).unwrap().exited.is_none());
    assert_eq!(
        app.remote_renew(c, id, lease, Instant::now()),
        Err(Error::StaleLease)
    );
}

#[test]
fn remote_read_does_not_consume_desktop_damage_and_respects_sync() {
    let (mut app, id) = host();
    let c = app.remote_open("Phone").unwrap();
    let v = app.remote_watch(c, id).unwrap();
    let mut desktop = sotty_core::RenderSnapshot::default();
    let core = app.panes.get(id).unwrap().core().clone();
    core.lock().snapshot(&mut desktop);
    core.lock().advance(b"\x1b[2;1Hchanged", Instant::now());
    let request = ViewRequest {
        start: ViewStart::Live,
        rows: 4,
    };
    let mut mobile = sotty_core::RenderSnapshot::default();
    assert_eq!(
        app.remote_read(c, v, request, &mut mobile),
        Ok(ViewRead::Ready)
    );
    core.lock().snapshot(&mut desktop);
    assert!(desktop.damage.full || !desktop.damage.rows.is_empty());
    core.lock().advance(b"\x1b[?2026hhidden", Instant::now());
    assert_eq!(
        app.remote_read(c, v, request, &mut mobile),
        Ok(ViewRead::Held)
    );
    core.lock().advance(b"\x1b[?2026l", Instant::now());
    assert_eq!(
        app.remote_read(c, v, request, &mut mobile),
        Ok(ViewRead::Ready)
    );
}

#[test]
fn remote_renew_timeout_and_terminal_removal_are_authoritative() {
    let (mut app, id) = host();
    let now = Instant::now();
    let c = app.remote_open("Phone").unwrap();
    let v = app.remote_watch(c, id).unwrap();
    let (lease, resize) = app.remote_acquire(c, v, phone(), now).unwrap();
    written(&resize);
    app.remote_renew(c, id, lease, now + Duration::from_secs(5))
        .unwrap();
    app.remote_tick(now + LEASE_TIME);
    assert!(matches!(
        app.remote_catalog(c).unwrap()[0].owner,
        Owner::Remote { .. }
    ));
    app.remote_tick(now + LEASE_TIME + Duration::from_secs(5));
    assert_eq!(
        app.remote_renew(c, id, lease, now + LEASE_TIME + Duration::from_secs(5)),
        Err(Error::StaleLease)
    );
    let tab = app.panes.tab_of(id).unwrap();
    app.panes.remove_tab(tab);
    let mut out = sotty_core::RenderSnapshot::default();
    assert_eq!(
        app.remote_read(
            c,
            v,
            ViewRequest {
                start: ViewStart::Live,
                rows: 4
            },
            &mut out
        ),
        Err(Error::MissingTerminal)
    );
    app.remote_tick(now);
    assert!(app.remote_catalog(c).unwrap().is_empty());
}

#[test]
fn remote_handles_are_scoped_and_resource_limits_are_bounded() {
    let (mut app, id) = host();
    let c = app.remote_open("Phone").unwrap();
    let other = app.remote_open("Other").unwrap();
    let view = app.remote_watch(c, id).unwrap();
    assert_eq!(app.remote_unwatch(other, view), Err(Error::MissingView));
    for _ in 1..crate::remote::MAX_VIEWS {
        app.remote_watch(c, id).unwrap();
    }
    assert_eq!(app.remote_watch(c, id), Err(Error::Limit));
    app.remote_disconnect(c).unwrap();
    assert!(app.remote_watch(other, id).is_ok());
    for _ in 1..crate::remote::MAX_CONNECTIONS {
        app.remote_open("Device").unwrap();
    }
    assert_eq!(app.remote_open("Overflow"), Err(Error::Limit));
}

#[test]
#[cfg(target_os = "macos")]
fn remote_overlay_requires_explicit_button_release_and_only_covers_owned_pane() {
    crate::test_util::with_deadline("remote overlay", crate::test_util::GPU_DEADLINE, || {
        let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
        h.app.set_titlebar(WIN, TitlebarMetrics::default());
        let id = add_terminal(&mut h.app);
        let tab = h.app.panes.tab_of(id).unwrap();
        let other = split_fake(&mut h.app, tab, "exec sleep 30");
        let c = h.app.remote_open("Phone").unwrap();
        let v = h.app.remote_watch(c, id).unwrap();
        let (_, r) = h.app.remote_acquire(c, v, phone(), Instant::now()).unwrap();
        written(&r);
        h.app.render(WIN);
        let w = h.app.windows.view(WIN).unwrap();
        let mut layout = crate::pane_tree::Layout::default();
        h.app
            .panes
            .tree(tab)
            .unwrap()
            .layout(&layout_params(w), &mut layout);
        let mask = crate::remote_chrome::Mask::compact(
            h.app.panes.get(id).unwrap().control_notice().unwrap(),
        );
        let button = crate::remote_chrome::button(layout.rect_of(id).unwrap(), &mask);
        let scale = w.scale;
        let at = (
            f64::from(button.x + button.w / 2.0) * scale,
            f64::from(button.y + button.h / 2.0) * scale,
        );
        assert_eq!(h.app.remote_under(WIN, at), Some((id, true)));
        let other_rect = layout.rect_of(other.pane).unwrap();
        assert!(
            h.app
                .remote_under(
                    WIN,
                    (
                        f64::from(other_rect.x + 1.0) * scale,
                        f64::from(other_rect.y + 1.0) * scale
                    )
                )
                .is_none()
        );
        h.app.windows.get_mut(WIN).unwrap().pointer = Some(at);
        assert!(
            h.app
                .remote_mouse_button(WIN, Some(sotty_core::MouseButton::Left), true)
        );
        assert!(h.app.panes.get(id).unwrap().control_notice().is_some());
        assert!(
            h.app
                .remote_mouse_button(WIN, Some(sotty_core::MouseButton::Left), false)
        );
        assert!(h.app.panes.get(id).unwrap().control_notice().is_none());
        h.app.render(WIN);
    });
}

#[test]
fn remote_keys_and_focus_do_not_carry_into_another_lease() {
    let (mut app, id) = host();
    let now = Instant::now();
    let c = app.remote_open("Phone").unwrap();
    let v = app.remote_watch(c, id).unwrap();
    let (lease, resize) = app.remote_acquire(c, v, phone(), now).unwrap();
    written(&resize);
    let mut key = sotty_core::KeyEvent {
        logical: sotty_core::Key::Char('a'),
        unmodified: sotty_core::Key::Char('a'),
        base_layout: None,
        location: sotty_core::KeyLocation::Standard,
        state: sotty_core::KeyState::Release,
        mods: sotty_core::Modifiers::empty(),
        text: None,
    };
    assert!(matches!(
        app.remote_operate(c, id, lease, 1, Operation::Key(&key), now),
        Err(Error::InvalidInput)
    ));
    key.state = sotty_core::KeyState::Press;
    written(
        &app.remote_operate(c, id, lease, 2, Operation::Key(&key), now)
            .unwrap(),
    );
    written(
        &app.remote_operate(c, id, lease, 3, Operation::Focus(false), now)
            .unwrap(),
    );
    key.state = sotty_core::KeyState::Repeat;
    assert!(matches!(
        app.remote_operate(c, id, lease, 4, Operation::Key(&key), now),
        Err(Error::InvalidInput)
    ));
    key.state = sotty_core::KeyState::Press;
    written(
        &app.remote_operate(c, id, lease, 5, Operation::Key(&key), now)
            .unwrap(),
    );
    app.remote_release(c, id, lease, now).unwrap();
    let (next, resize) = app.remote_acquire(c, v, phone(), now).unwrap();
    written(&resize);
    key.state = sotty_core::KeyState::Release;
    assert!(matches!(
        app.remote_operate(c, id, next, 1, Operation::Key(&key), now),
        Err(Error::InvalidInput)
    ));
}

#[test]
fn remote_renew_cannot_report_success_after_pty_observes_expiry() {
    let (mut app, id) = host();
    let now = Instant::now();
    let c = app.remote_open("Phone").unwrap();
    let v = app.remote_watch(c, id).unwrap();
    let (lease, resize) = app.remote_acquire(c, v, phone(), now).unwrap();
    written(&resize);
    // 模拟主线程取now后等权限锁，PTY已观察到旧期限届满。
    app.panes
        .get(id)
        .unwrap()
        .control
        .authority
        .set_deadline(Some(Instant::now() - Duration::from_secs(1)));
    assert_eq!(app.remote_renew(c, id, lease, now), Err(Error::StaleLease));
    assert_eq!(app.remote_catalog(c).unwrap()[0].owner, Owner::Unowned);
    let (_, resize) = app.remote_acquire(c, v, phone(), Instant::now()).unwrap();
    written(&resize);
}
