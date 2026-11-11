use super::*;
#[cfg(target_os = "macos")]
use crate::session::{A11yAction, A11yItem};
use kelp_remote::{
    client::PinnedClient,
    wire::{Input, Request, Response},
};

pub(super) fn response_id(response: &Response) -> Option<u64> {
    match response {
        Response::Welcome { id, .. }
        | Response::Catalog { id, .. }
        | Response::Watching { id, .. }
        | Response::Control { id, .. }
        | Response::Ack { id, .. } => Some(*id),
        Response::FontChunk { id, .. }
        | Response::TabOpened { id, .. }
        | Response::TabClosed { id, .. } => Some(*id),
        Response::Error { id, .. } => *id,
        Response::State(_) => None,
    }
}
pub(super) fn response(client: &mut PinnedClient, id: u64) -> Response {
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
    // 可选：把这个文件当作清单里的字体（roles 为 symbols），给 probe 测下载。
    app.direct.fonts.inject = std::env::var_os("KELP_DIRECT_FONT").map(Into::into);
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

/// 像 Session 回 catalog 请求那样，先现算分组再生成。
pub(super) fn catalog_of(
    app: &mut Session,
    connection: crate::remote::Connection,
) -> crate::remote_direct::Catalog {
    let groups = app.direct_groups();
    app.direct_catalog(connection, &groups).unwrap()
}

fn approx(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.01)
}

/// catalog 的 tabs：窗口按最近成为 key window 的顺序，tab 按窗口里的顺序；active、焦点 pane、
/// 标题和状态与 tab 条一致；分组取侧栏的组，不分组时为 null。terminals 按 tab 和 pane 树的
/// 顺序，rect 按 tab 布局的外接矩形归一化，status 是 pane 自己的（不含响铃）。
#[test]
#[cfg(target_os = "macos")]
fn catalog_lists_tabs_in_window_order_with_layout_groups_and_status() {
    use kelp_agents::{AgentState, BlockedReason};
    use kelp_remote::wire::Status;
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let right = split_fake(&mut h.app, b.tab, "exec sleep 30");
    let lower = split_fake_to(&mut h.app, b.tab, "exec sleep 30", SplitDir::Down);
    let c = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    h.app.focus_changed(WIN2, true);
    h.app.focus_changed(WIN2, false);
    h.app.focus_changed(WIN, true);
    report(&mut h.app, b.pane, AgentState::Working);
    report(
        &mut h.app,
        right.pane,
        AgentState::Blocked(Some(BlockedReason::Permission)),
    );
    // a 在后台，响铃只标在 tab 上。
    h.app
        .main_message(MainMsg::CoreEvents(a.pane, vec![TermEvent::Bell]));
    let connection = h.app.remote_open("Phone").unwrap();
    let catalog = catalog_of(&mut h.app, connection);

    let tabs: Vec<_> = catalog
        .tabs
        .iter()
        .map(|t| (t.tab, t.window, t.window_index, t.index, t.active))
        .collect();
    assert_eq!(
        tabs,
        [
            (a.tab.get(), WIN.0, 0, 0, false),
            (b.tab.get(), WIN.0, 0, 1, true),
            (c.tab.get(), WIN2.0, 1, 0, true),
        ]
    );
    let [ta, tb, tc] = &catalog.tabs[..] else {
        panic!("three tabs")
    };
    assert_eq!(ta.status, Some(Status::Bell));
    assert_eq!(tb.status, Some(Status::Blocked));
    assert_eq!(tc.status, None);
    assert_eq!(tb.focused, Some(lower.pane.get()));
    assert_eq!(ta.focused, Some(a.pane.get()));
    assert_eq!(tb.title, h.app.tab_title(b.tab));
    assert!(!tb.bypass);
    assert!(
        catalog.tabs.iter().all(|t| t.group.is_none()),
        "not grouped"
    );

    let order: Vec<_> = catalog.terminals.iter().map(|t| t.terminal).collect();
    assert_eq!(
        order,
        [a.pane, b.pane, right.pane, lower.pane, c.pane].map(PaneId::get)
    );
    let term = |id: PaneId| {
        catalog
            .terminals
            .iter()
            .find(|t| t.terminal == id.get())
            .unwrap()
    };
    assert_eq!(term(a.pane).rect, [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(term(c.pane).rect, [0.0, 0.0, 1.0, 1.0]);
    assert!(
        approx(term(b.pane).rect, [0.0, 0.0, 0.5, 1.0]),
        "{:?}",
        term(b.pane).rect
    );
    assert!(approx(term(right.pane).rect, [0.5, 0.0, 0.5, 0.5]));
    assert!(approx(term(lower.pane).rect, [0.5, 0.5, 0.5, 0.5]));
    for t in &catalog.terminals {
        assert!(t.rect.iter().all(
            |v| (0.0..=1.0).contains(v) && ((v * 10_000.0).round() - v * 10_000.0).abs() < 1e-6
        ));
    }
    assert_eq!(term(b.pane).status, Some(Status::Working));
    assert_eq!(term(right.pane).status, Some(Status::Blocked));
    assert_eq!(term(lower.pane).status, None);
    assert_eq!(term(a.pane).status, None, "panes never carry the bell");

    // 按状态分组：按侧栏的规则现算，不等窗口画帧。
    h.app.set_group_by(GroupBy::Status);
    let catalog = catalog_of(&mut h.app, connection);
    let groups: Vec<_> = catalog
        .tabs
        .iter()
        .map(|t| t.group.clone().map(|g| (g.key, g.title)))
        .collect();
    let group = |k: &str, t: &str| Some((k.to_owned(), t.to_owned()));
    assert_eq!(
        groups,
        [
            group("other", "Other"),
            group("needs_attention", "Needs Attention"),
            group("other", "Other"),
        ]
    );
    h.app.set_group_by(GroupBy::None);
    assert!(
        catalog_of(&mut h.app, connection).tabs[..2]
            .iter()
            .all(|t| t.group.is_none())
    );

    // 另一个窗口成为 key window 后排到最前。
    h.app.focus_changed(WIN, false);
    h.app.focus_changed(WIN2, true);
    let catalog = catalog_of(&mut h.app, connection);
    assert_eq!(
        catalog
            .tabs
            .iter()
            .map(|t| (t.tab, t.window_index))
            .collect::<Vec<_>>(),
        [(c.tab.get(), 0), (a.tab.get(), 1), (b.tab.get(), 1)]
    );
    assert_eq!(catalog.terminals[0].terminal, c.pane.get());
}

/// 放大的 tab 照样给出所有 pane 的矩形。
#[test]
#[cfg(target_os = "macos")]
fn zoomed_tabs_still_report_every_pane() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = split_fake_to(&mut h.app, a.tab, "exec sleep 30", SplitDir::Down);
    h.app.panes.tree_mut(a.tab).unwrap().toggle_zoom();
    let connection = h.app.remote_open("Phone").unwrap();
    let catalog = catalog_of(&mut h.app, connection);
    let rect = |id: PaneId| {
        catalog
            .terminals
            .iter()
            .find(|t| t.terminal == id.get())
            .unwrap()
            .rect
    };
    assert!(approx(rect(a.pane), [0.0, 0.0, 1.0, 0.5]));
    assert!(approx(rect(b.pane), [0.0, 0.5, 1.0, 0.5]));
}

fn font_bytes() -> Vec<u8> {
    (0..kelp_remote::font::CHUNK * 3 + 9)
        .map(|i| (i % 253) as u8)
        .collect()
}
fn sha(bytes: &[u8]) -> String {
    let path = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(path.path(), bytes).unwrap();
    kelp_remote::font::hash_file(path.path()).unwrap().0
}
fn download(c: &mut PinnedClient, font: &str, first_id: u64) -> Vec<u8> {
    use base64::Engine;
    let mut got = Vec::new();
    for id in first_id.. {
        c.send(&Request::Font {
            id,
            font: font.into(),
            offset: got.len() as u64,
        })
        .unwrap();
        match response(c, id) {
            Response::FontChunk { total, data, .. } => {
                got.extend(
                    base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .unwrap(),
                );
                if got.len() as u64 == total {
                    return got;
                }
            }
            _ => panic!("expected a font chunk"),
        }
    }
    unreachable!()
}
fn pushed_catalog(c: &mut PinnedClient) -> crate::remote_direct::Catalog {
    loop {
        if let Response::Catalog {
            id: 0,
            terminals,
            tabs,
            fonts,
            folders,
            ..
        } = c.receive().unwrap()
        {
            return crate::remote_direct::Catalog {
                terminals,
                tabs,
                fonts,
                folders,
                folder_dirs: Vec::new(),
                home: false,
            };
        }
    }
}

/// 注入的字体经真实 TLS 连接完整下载，SHA-256 与清单一致；catalog 不变时不推送，tab 变了推送；
/// 文件换了以后下载回 font_changed，Host 重新扫描并推送新的 ID。
#[test]
fn catalog_pushes_changes_and_fonts_download_through_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Symbols.ttf");
    let bytes = font_bytes();
    std::fs::write(&path, &bytes).unwrap();
    let (mut app, pane) = super::remote::host();
    app.direct.fonts.inject = Some(path.clone());
    let pair = app
        .start_remote_direct("127.0.0.1:0".parse().unwrap(), "127.0.0.1")
        .unwrap();
    // 没有手机连上时不算字体的哈希。
    for _ in 0..20 {
        app.process_main_queue();
        app.tick(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!app.direct.fonts.started(), "fonts hash before any phone");
    let (step_tx, step_rx) = mpsc::channel::<&'static str>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let expected = sha(&bytes);
    let client = std::thread::spawn(move || {
        let mut c = PinnedClient::connect(&pair, "Phone").unwrap();
        c.send(&Request::Catalog { id: 1 }).unwrap();
        let Response::Catalog {
            terminals,
            tabs,
            mut fonts,
            ..
        } = response(&mut c, 1)
        else {
            panic!("catalog")
        };
        // 哈希在第一台手机连上后才开始，算完经推送的清单送到。
        while fonts.is_empty() {
            fonts = pushed_catalog(&mut c).fonts;
        }
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].focused, Some(pane.get()));
        assert_eq!(terminals[0].rect, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(fonts.len(), 1);
        assert_eq!(fonts[0].font, expected);
        assert_eq!(fonts[0].roles, [kelp_remote::wire::FontRole::Symbols]);
        let got = download(&mut c, &fonts[0].font, 10);
        assert_eq!(sha(&got), fonts[0].font);
        assert_eq!(got.len() as u64, fonts[0].bytes);
        // 没有变化：不推送。
        c.set_read_timeout(Duration::from_millis(2500)).unwrap();
        assert!(c.receive().is_err(), "nothing changed, nothing pushed");
        c.set_read_timeout(Duration::from_secs(10)).unwrap();

        step_tx.send("tab").unwrap();
        go_rx.recv().unwrap();
        let pushed = pushed_catalog(&mut c);
        assert_eq!(pushed.tabs.len(), 2);
        assert_eq!(pushed.terminals.len(), 2);

        step_tx.send("replace").unwrap();
        go_rx.recv().unwrap();
        c.send(&Request::Font {
            id: 50,
            font: fonts[0].font.clone(),
            offset: 0,
        })
        .unwrap();
        assert!(
            matches!(response(&mut c, 50), Response::Error { code, .. } if code == "font_changed")
        );
        let pushed = pushed_catalog(&mut c);
        assert_eq!(pushed.fonts.len(), 1);
        assert_ne!(pushed.fonts[0].font, fonts[0].font);
        assert_eq!(pushed.fonts[0].bytes, 3);
        let got = download(&mut c, &pushed.fonts[0].font, 60);
        assert_eq!(got, b"new");
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    while !client.is_finished() {
        app.process_main_queue();
        app.tick(Instant::now());
        match step_rx.try_recv() {
            Ok("tab") => {
                super::remote::add_terminal(&mut app);
                go_tx.send(()).unwrap();
            }
            Ok(_) => {
                std::fs::write(&path, b"new").unwrap();
                go_tx.send(()).unwrap();
            }
            Err(_) => {}
        }
        assert!(Instant::now() < deadline, "client did not finish");
        std::thread::sleep(Duration::from_millis(1));
    }
    client.join().unwrap();
    app.stop_remote_direct();
}

/// 归一化按外接矩形：原点不在 0、中间有分隔线时也落在 0–1，4 位小数。
#[test]
fn rects_normalize_to_the_layout_bounds() {
    use crate::session::remote_direct::normalized;
    let (a, b) = (PaneId::from_raw(1), PaneId::from_raw(2));
    let rects = normalized(&[
        (a, Rect::new(200.0, 40.0, 299.0, 300.0)),
        (b, Rect::new(500.0, 40.0, 100.0, 300.0)),
    ]);
    assert_eq!(
        rects,
        [(a, [0.0, 0.0, 0.7475, 1.0]), (b, [0.75, 0.0, 0.25, 1.0])]
    );
    assert_eq!(
        normalized(&[(a, Rect::new(10.0, 10.0, 0.0, 0.0))]),
        [(a, [0.0, 0.0, 1.0, 1.0])]
    );
}

/// tab 的 bypass 和 tab 条一致：显示出来的状态所属的 pane 绕过了权限确认才是 true，没有状态时
/// 是 false。
#[test]
#[cfg(target_os = "macos")]
fn catalog_tab_bypass_follows_the_shown_status() {
    use kelp_agents::AgentState;
    use kelp_agents::process::DetectedAgent;
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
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
        .get_mut(a.pane)
        .unwrap()
        .agent
        .on_detected(Some(detected), None, Instant::now());
    let connection = h.app.remote_open("Phone").unwrap();
    assert!(
        !catalog_of(&mut h.app, connection).tabs[0].bypass,
        "no status"
    );
    report(&mut h.app, a.pane, AgentState::Working);
    let tab = catalog_of(&mut h.app, connection).tabs[0].clone();
    assert_eq!(tab.status, Some(kelp_remote::wire::Status::Working));
    assert!(tab.bypass);
    assert_eq!(h.app.tab_shown(a.tab, Instant::now()).bypass, tab.bypass);
}

/// 按文件夹分组：key 是 folder:<项目根>，标题是项目根的目录名；项目根在后台找到以后出现。
#[test]
#[cfg(target_os = "macos")]
fn catalog_folder_groups_carry_the_project_root() {
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    let repo = base.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.app.set_group_by(GroupBy::Folder);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.panes.get_mut(a.pane).unwrap().launch_cwd = Some(Arc::from(repo.join("src").as_path()));
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let connection = h.app.remote_open("Phone").unwrap();
    let key = format!("folder:{}", repo.display());
    let deadline = Instant::now() + Duration::from_secs(5);
    let groups = loop {
        h.app.process_main_queue();
        let catalog = catalog_of(&mut h.app, connection);
        let groups: Vec<_> = catalog
            .tabs
            .iter()
            .map(|t| t.group.clone().map(|g| (g.key, g.title)))
            .collect();
        if groups[0].as_ref().is_some_and(|g| g.0 != "other") {
            break groups;
        }
        assert!(Instant::now() < deadline, "the project root did not arrive");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        groups,
        [
            Some((key, "repo".to_owned())),
            Some(("other".to_owned(), "Other".to_owned())),
        ]
    );
    let _ = b;
}

/// 被遮挡的窗口不画帧，上一帧排好的组停在旧状态上；catalog 现算分组，状态和组一致。
#[test]
#[cfg(target_os = "macos")]
fn occluded_windows_still_get_current_groups() {
    use kelp_agents::AgentState;
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.app.set_group_by(GroupBy::Status);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    report(&mut h.app, a.pane, AgentState::Working);
    h.app.render(WIN);
    h.app.occlusion_changed(WIN, true);
    h.app.take_frames_wanted(&mut Vec::new());
    report(&mut h.app, a.pane, AgentState::Error(None));
    // 被遮挡时状态变了也不要帧，前端不会画，refresh_groups 不会跑。
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);
    assert!(frames.is_empty(), "{frames:?}");
    let painted = h.app.windows.view(WIN).unwrap().groups.clone();
    assert_eq!(
        painted.map(|(_, g)| g[0].key.clone()),
        Some(crate::groups::GroupKey::Working),
        "the occluded window kept its last painted groups"
    );
    let connection = h.app.remote_open("Phone").unwrap();
    let tab = catalog_of(&mut h.app, connection).tabs[0].clone();
    assert_eq!(tab.status, Some(kelp_remote::wire::Status::Error));
    assert_eq!(tab.group.map(|g| g.key).as_deref(), Some("needs_attention"));
}
