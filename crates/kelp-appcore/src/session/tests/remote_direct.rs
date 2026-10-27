use super::*;
#[cfg(target_os = "macos")]
use crate::session::{A11yAction, A11yItem};
use kelp_remote::{
    client::PinnedClient,
    wire::{Input, Request, Response},
};

fn response_id(response: &Response) -> Option<u64> {
    match response {
        Response::Welcome { id, .. }
        | Response::Catalog { id, .. }
        | Response::Watching { id, .. }
        | Response::Control { id, .. }
        | Response::Ack { id, .. } => Some(*id),
        Response::Error { id, .. } => *id,
        Response::State(_) => None,
    }
}
fn response(client: &mut PinnedClient, id: u64) -> Response {
    loop {
        let next = client.receive().unwrap();
        if response_id(&next) == Some(id) {
            return next;
        }
    }
}
fn with_client(body: impl FnOnce(PinnedClient, u64) + Send + 'static) -> (Session, PaneId) {
    let (mut app, pane) = super::remote::host();
    super::remote::add_terminal(&mut app);
    let pair = app
        .start_remote_direct("127.0.0.1:0".parse().unwrap(), "127.0.0.1")
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let client = std::thread::spawn(move || {
        let c = PinnedClient::connect(&pair, "Test phone").unwrap();
        body(c, pane.get());
        tx.send(()).unwrap();
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.process_main_queue();
        app.tick(Instant::now());
        match rx.try_recv() {
            Ok(()) => break,
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        assert!(Instant::now() < deadline, "TLS client did not complete");
        std::thread::sleep(Duration::from_millis(1));
    }
    client.join().unwrap();
    while !app.direct.peers.is_empty() {
        app.process_main_queue();
        app.tick(Instant::now());
        assert!(Instant::now() < deadline, "disconnect was not delivered");
        std::thread::sleep(Duration::from_millis(1));
    }
    (app, pane)
}

#[test]
fn direct_tls_controls_real_pty_and_publishes_without_desktop_present() {
    let (mut app, pane) = with_client(|mut c, terminal| {
        c.send(&Request::Catalog { id: 2 }).unwrap();
        assert!(
            matches!(response(&mut c,2),Response::Catalog{terminals,..} if terminals.iter().any(|t|t.terminal==terminal))
        );
        c.send(&Request::Watch {
            id: 3,
            terminal,
            rows: 256,
        })
        .unwrap();
        let view = match response(&mut c, 3) {
            Response::Watching { view, .. } => view,
            _ => panic!("watch failed"),
        };
        c.send(&Request::Acquire { id: 4 }).unwrap();
        let lease = match response(&mut c, 4) {
            Response::Control { lease, .. } => lease,
            _ => panic!("acquire failed"),
        };
        c.send(&Request::Resize {
            id: 40,
            terminal,
            lease,
            seq: 1,
            cols: 40,
            rows: 12,
            cell_width: 8,
            cell_height: 16,
        })
        .unwrap();
        // 连续提交，不等逐键/逐操作ACK。
        for seq in 2..=21 {
            c.send(&Request::Input {
                id: 40 + seq,
                terminal,
                lease,
                seq,
                input: Input::Text { text: "x".into() },
            })
            .unwrap();
        }
        c.send(&Request::Input {
            id: 25,
            terminal,
            lease,
            seq: 22,
            input: Input::Text {
                text: "DIRECT_OK".into(),
            },
        })
        .unwrap();
        loop {
            if let Response::State(s) = c.receive().unwrap() {
                assert_eq!(s.view, view);
                if s.lines
                    .iter()
                    .flatten()
                    .map(|g| g.text.as_str())
                    .collect::<String>()
                    .contains("DIRECT_OK")
                {
                    assert_eq!((s.cols, s.rows), (40, 12));
                    break;
                }
            }
        }
        c.send(&Request::Release { id: 26, lease }).unwrap();
        assert!(matches!(response(&mut c, 26), Response::Ack { .. }));
        c.send(&Request::Input {
            id: 27,
            terminal,
            lease,
            seq: 23,
            input: Input::Text {
                text: "STALE".into(),
            },
        })
        .unwrap();
        assert!(matches!(response(&mut c, 27), Response::Error { .. }));
    });
    assert!(!app.panes.get(pane).unwrap().control.local);
    app.take_local_control(pane).unwrap();
    assert_eq!(app.panes.get(pane).unwrap().size(), GRID);
    app.stop_remote_direct();
}

#[test]
fn direct_disconnect_revokes_control_even_before_main_queue_runs() {
    let (mut app, pane) = super::remote::host();
    super::remote::add_terminal(&mut app);
    let pair = app
        .start_remote_direct("127.0.0.1:0".parse().unwrap(), "127.0.0.1")
        .unwrap();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (close_tx, close_rx) = mpsc::channel();
    let client = std::thread::spawn(move || {
        let mut c = PinnedClient::connect(&pair, "Phone").unwrap();
        c.send(&Request::Watch {
            id: 2,
            terminal: pane.get(),
            rows: 24,
        })
        .unwrap();
        assert!(matches!(response(&mut c, 2), Response::Watching { .. }));
        c.send(&Request::Acquire { id: 3 }).unwrap();
        assert!(matches!(response(&mut c, 3), Response::Control { .. }));
        ready_tx.send(()).unwrap();
        close_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        drop(c);
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    while ready_rx.try_recv().is_err() {
        app.process_main_queue();
        app.tick(Instant::now());
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    app.core_factory = Some(Box::new(|config| {
        Box::new(kelp_vt::Terminal::new(config.clone()))
    }));
    app.test_shell = Some(("/bin/sh".into(), vec!["-c".into(), "exec cat".into()]));
    let new = app.panes.alloc();
    let new_pane = app.spawn_pane(WIN, new, GRID, None).unwrap();
    let tab = app.tab_ids.alloc();
    app.windows.get_mut(WIN).unwrap().tabs.open(tab);
    app.panes.add_tab(tab, new, new_pane);
    let permits: Vec<_> = app
        .panes
        .values()
        .map(|p| p.control.authority.permit())
        .collect();
    assert_eq!(permits.len(), 3);
    close_tx.send(()).unwrap();
    client.join().unwrap();
    // 不再process_main_queue；网络线程须撤销捕获的旧代。用同一权限的测试PTY票据验证。
    while !app
        .direct
        .peers
        .values()
        .next()
        .unwrap()
        .responses
        .is_closed()
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    // close标志在disconnected回调前，等待其权限撤销完成而不驱动主线程。
    let mut revoked = false;
    while !revoked {
        // 两个permit同代仅在权限未变时相等；通过专用测试探针读取有效性。
        revoked = permits.iter().all(|permit| !permit.is_current());
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    app.process_main_queue();
    app.stop_remote_direct();
}

/// 提供真实Session/PTY给Swift无窗口probe；不在正常测试里启动。
#[test]
#[ignore = "requires KELP_DIRECT_PAIRING and an external Swift probe"]
fn direct_interop_host() {
    let path = std::env::var("KELP_DIRECT_PAIRING").expect("pairing file path");
    let done = std::env::var("KELP_DIRECT_DONE").expect("completion marker");
    let (mut app, _) = super::remote::host();
    let pairing = app
        .start_remote_direct("127.0.0.1:0".parse().unwrap(), "127.0.0.1")
        .unwrap();
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    serde_json::to_writer(file, &pairing).unwrap();
    let end = Instant::now() + Duration::from_secs(180);
    while !std::path::Path::new(&done).exists() {
        app.process_main_queue();
        app.tick(Instant::now());
        assert!(Instant::now() < end, "Swift probe did not finish");
        std::thread::sleep(Duration::from_millis(1));
    }
    app.stop_remote_direct();
}

#[test]
#[cfg(target_os = "macos")]
fn direct_control_accessibility_can_take_back_the_real_pane() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let pane = super::remote::add_terminal(&mut h.app);
    let connection = h.app.remote_open("Test Phone").unwrap();
    let view = h.app.remote_watch(connection, pane).unwrap();
    h.app
        .remote_acquire(connection, view, GRID, Instant::now())
        .unwrap();
    let chrome = h.app.a11y_chrome(WIN).unwrap();
    let button = chrome
        .items
        .iter()
        .find(|i| i.kind() == A11yItem::TAKE_CONTROL)
        .unwrap();
    assert_eq!(button.id(), pane.get());
    assert!(button.help().unwrap().contains("Test Phone"));
    assert!(
        h.app
            .a11y_perform(WIN, A11yItem::TAKE_CONTROL, pane.get(), A11yAction::Press)
    );
    assert!(h.app.panes.get(pane).unwrap().control.local);
    assert!(
        !h.app
            .a11y_chrome(WIN)
            .unwrap()
            .items
            .iter()
            .any(|i| i.kind() == A11yItem::TAKE_CONTROL)
    );
}

#[test]
fn direct_instance_lease_survives_view_switches_and_uses_one_sequence() {
    let (mut app, _) = with_client(|mut c, first| {
        c.send(&Request::Catalog { id: 2 }).unwrap();
        let second = match response(&mut c, 2) {
            Response::Catalog {
                terminals, control, ..
            } => {
                assert!(!control.mine);
                terminals
                    .iter()
                    .find(|t| t.terminal != first)
                    .unwrap()
                    .terminal
            }
            _ => panic!("catalog"),
        };
        c.send(&Request::Acquire { id: 3 }).unwrap();
        let lease = match response(&mut c, 3) {
            Response::Control { lease, .. } => lease,
            _ => panic!("acquire"),
        };
        for (seq, terminal) in [(1, first), (2, second)] {
            let id = seq * 10;
            c.send(&Request::Watch {
                id,
                terminal,
                rows: 24,
            })
            .unwrap();
            let view = match response(&mut c, id) {
                Response::Watching { view, .. } => view,
                _ => panic!("watch"),
            };
            let marker = format!("PANE_{seq}");
            c.send(&Request::Input {
                id: id + 1,
                terminal,
                lease,
                seq,
                input: Input::Text {
                    text: marker.clone(),
                },
            })
            .unwrap();
            loop {
                if let Response::State(state) = c.receive().unwrap()
                    && state.view == view
                    && state
                        .lines
                        .iter()
                        .flatten()
                        .map(|g| g.text.as_str())
                        .collect::<String>()
                        .contains(&marker)
                {
                    break;
                }
            }
            c.send(&Request::Unwatch { id: id + 2, view }).unwrap();
            assert!(matches!(response(&mut c, id + 2), Response::Ack { .. }));
        }
        c.send(&Request::Renew { id: 40, lease }).unwrap();
        assert!(matches!(response(&mut c, 40), Response::Ack { .. }));
        c.send(&Request::Catalog { id: 41 }).unwrap();
        assert!(
            matches!(response(&mut c, 41), Response::Catalog { control, .. } if control.mine && control.connected)
        );
        c.send(&Request::Release { id: 42, lease }).unwrap();
        assert!(matches!(response(&mut c, 42), Response::Ack { .. }));
    });
    assert!(app.panes.values().all(|p| !p.control.local));
    app.stop_remote_direct();
}
