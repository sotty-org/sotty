//! 共享给 iPhone 的状态机（`docs/design/remote-qr-pairing.md` §13）。存储用内存、假存储或临时
//! 目录里的文件，不碰钥匙串；地址用假的 127.0.0.1，不列本机网卡。
use super::*;
use crate::remote_net::Available;
use crate::remote_share::PORT_TRIES;
use crate::remote_share::{Phase, RESCAN_DELAY};
use crate::remote_store::{IdentityStore, MemoryStore, Scripted, StoreError, StoreKind, Stored};
use crate::state_file::RemoteTable;
use sotty_remote::{
    Pairing,
    client::PinnedClient,
    wire::{Input, Request, Response},
};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::atomic::{AtomicU16, Ordering};

const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;

fn lan() -> Available {
    Available {
        lan: vec![LOOPBACK],
        tailscale: None,
    }
}

/// 找端口从这里开始：这一段 [`PORT_TRIES`] 个现在都空闲。同一进程里的测试并行跑，各拿不重叠
/// 的一段（在临时端口范围下面，按进程号错开）。
fn free_ports() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let base = 21000 + (std::process::id() % 1000) as u16 * 20;
    for _ in 0..100 {
        let first = base.wrapping_add(NEXT.fetch_add(PORT_TRIES, Ordering::Relaxed));
        if !(21000..49000).contains(&first) {
            continue;
        }
        if (first..first + PORT_TRIES).all(|p| TcpListener::bind((LOOPBACK, p)).is_ok()) {
            return first;
        }
    }
    panic!("no run of free ports");
}

/// 占住一个端口。刚关掉的（包括 [`free_ports`] 试过的）可能还在别的测试 fork 出来的子进程里
/// （见 [`settle`]），等一会儿再试。
fn hold(port: u16) -> TcpListener {
    for _ in 0..100 {
        if let Ok(listener) = TcpListener::bind((LOOPBACK, port)) {
            return listener;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("port {port} stays busy");
}

fn host_with(
    store: Arc<dyn IdentityStore>,
    table: Option<RemoteTable>,
    available: Available,
) -> Session {
    let mut app = session(&clipboard(), Arc::new(NoWake));
    app.headless_window(WIN);
    app.set_remote_store_for_test(store, table);
    app.share.fake = Some(available);
    app.share.first_port = free_ports();
    app
}

fn host_in_memory() -> Session {
    host_with(Arc::new(MemoryStore::default()), None, lan())
}

fn event(app: &mut Session, json: &str) -> serde_json::Value {
    serde_json::from_str(&app.remote_panel_event(json).expect("panel event")).unwrap()
}

fn select(app: &mut Session, network: &str) -> serde_json::Value {
    event(
        app,
        &format!(r#"{{"action":"select","network":"{network}"}}"#),
    )
}

fn open(app: &mut Session) -> serde_json::Value {
    serde_json::from_str(&app.remote_panel_open()).unwrap()
}

fn pairing(view: &serde_json::Value) -> Pairing {
    serde_json::from_str(view["pairing"].as_str().expect("pairing while listening")).unwrap()
}

/// 网络环境报了变化（主机名、主网卡照旧），过了去抖的时间。
fn network_changed(app: &mut Session, available: Available) {
    app.share.fake = Some(available);
    let env = app.share.env.clone();
    app.share_network(env);
    app.share_tick(Instant::now() + RESCAN_DELAY * 2);
}

/// 重新绑刚关掉的端口：同一进程里别的测试正好 fork 了子进程（开终端），子进程 exec 之前拿着
/// 父进程全部 fd 的副本，监听要等它 exec 才真的关，这时绑会报端口被占（单线程跑、或者这组测试
/// 不开终端时不出现）。产品里网络一变就重试；这里走同一条路重试，最多约 1 s。
fn settle(app: &mut Session, available: Available) {
    for _ in 0..100 {
        if app.share.phase != Phase::Error {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
        network_changed(app, available.clone());
    }
}

/// 在另一个线程跑 `body`（手机），这边一直转主循环，直到它跑完。
fn with_phone<T: Send + 'static>(
    app: &mut Session,
    body: impl FnOnce() -> T + Send + 'static,
) -> T {
    let phone = std::thread::spawn(body);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !phone.is_finished() {
        app.process_main_queue();
        app.tick(Instant::now());
        assert!(Instant::now() < deadline, "the phone did not finish");
        std::thread::sleep(Duration::from_millis(1));
    }
    phone.join().unwrap()
}

/// 连上、拿一次清单。
fn reaches(app: &mut Session, pair: &Pairing) -> bool {
    let pair = pair.clone();
    with_phone(app, move || {
        let mut c = match PinnedClient::connect(&pair, "Phone") {
            Ok(c) => c,
            Err(err) => {
                eprintln!("connect: {err} ({:?})", err.kind());
                return false;
            }
        };
        c.send(&Request::Catalog { id: 1 }).unwrap();
        loop {
            match c.receive() {
                Ok(Response::Catalog { id: 1, .. }) => return true,
                Ok(_) => {}
                Err(err) => {
                    eprintln!("receive: {err} ({:?})", err.kind());
                    return false;
                }
            }
        }
    })
}

fn wait_disconnected(app: &mut Session) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !app.direct.peers.is_empty() {
        app.process_main_queue();
        app.tick(Instant::now());
        assert!(Instant::now() < deadline, "disconnect was not delivered");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn choosing_a_network_listens_and_the_pairing_works() {
    let mut app = host_in_memory();
    let view = open(&mut app);
    assert_eq!(view["phase"], "off");
    assert_eq!(view["can_stop"], false);
    assert!(view["pairing"].is_null());
    assert_eq!(view["available"]["lan"], true);
    assert_eq!(view["available"]["tailscale"], false);

    let view = select(&mut app, "lan");
    assert_eq!(view["phase"], "listening", "{view}");
    assert_eq!(view["network"], "lan");
    assert_eq!(view["can_stop"], true);
    assert_eq!(view["can_reset"], true);
    assert!(view["message"].is_null(), "no warning: {view}");
    let pair = pairing(&view);
    assert_eq!(pair.host, "127.0.0.1");
    // 从 first_port 起找（试过的端口偶尔还被别的测试 fork 的子进程拿着，见 settle，所以不要求
    // 正好是第一个）。
    let first = app.share.first_port;
    assert!(
        (first..first + PORT_TRIES).contains(&pair.port),
        "{}",
        pair.port
    );
    assert_eq!(app.share.stored.as_ref().unwrap().port, Some(pair.port));
    assert_eq!(view["port"], pair.port);
    assert_eq!(view["address"], "127.0.0.1");
    assert!(reaches(&mut app, &pair));
    wait_disconnected(&mut app);
    app.stop_remote_direct();
}

#[test]
fn a_local_host_name_goes_in_the_pairing_with_the_addresses_after_it() {
    let mut app = host_in_memory();
    app.share.env.local_host_name = Some("sotty-test".into());
    open(&mut app);
    let view = select(&mut app, "lan");
    let pair = pairing(&view);
    assert_eq!(pair.host, "sotty-test.local");
    assert_eq!(pair.addresses, ["127.0.0.1"]);
    assert_eq!(view["host"], "sotty-test.local");
    assert_eq!(view["address"], "127.0.0.1");
    app.stop_remote_direct();
}

#[test]
fn losing_the_address_waits_and_its_return_listens_with_the_same_pairing() {
    let mut app = host_in_memory();
    open(&mut app);
    let before = pairing(&select(&mut app, "lan"));

    network_changed(&mut app, Available::default());
    assert_eq!(app.share.phase, Phase::Waiting);
    assert!(app.direct.server.as_ref().unwrap().local_addrs().is_empty());
    let view = open(&mut app);
    assert_eq!(view["message"], "No local network found.");
    assert!(view["pairing"].is_null());
    assert_eq!(view["can_stop"], true);
    assert!(!reaches(&mut app, &before), "nothing listens while waiting");

    network_changed(&mut app, lan());
    settle(&mut app, lan());
    assert_eq!(app.share.phase, Phase::Listening);
    let after = pairing(&open(&mut app));
    assert_eq!(after.fingerprint, before.fingerprint);
    assert_eq!(after.token, before.token);
    assert_eq!(after.port, before.port);
    assert!(reaches(&mut app, &after));
    wait_disconnected(&mut app);
    app.stop_remote_direct();
}

#[test]
fn switching_networks_rebinds_with_the_same_identity() {
    let mut app = host_with(
        Arc::new(MemoryStore::default()),
        None,
        Available {
            lan: Vec::new(),
            tailscale: Some(LOOPBACK),
        },
    );
    open(&mut app);
    let view = select(&mut app, "lan");
    assert_eq!(view["phase"], "waiting");
    assert!(
        app.direct.server.is_none(),
        "waiting does not start a server"
    );
    let view = select(&mut app, "tailscale");
    assert_eq!(view["phase"], "listening", "{view}");
    assert_eq!(view["network"], "tailscale");
    let pair = pairing(&view);
    assert_eq!(pair.host, "127.0.0.1");
    assert!(pair.addresses.is_empty());
    assert!(reaches(&mut app, &pair));
    wait_disconnected(&mut app);

    // 回到局域网：有地址了就监听，身份和端口不变。
    network_changed(&mut app, lan());
    select(&mut app, "lan");
    settle(&mut app, lan());
    let view = open(&mut app);
    assert_eq!(view["phase"], "listening", "{view}");
    let again = pairing(&view);
    assert_eq!(again.fingerprint, pair.fingerprint);
    assert_eq!(again.port, pair.port);
    app.stop_remote_direct();
}

#[test]
fn tailscale_without_its_address_waits_and_does_not_fall_back_to_the_lan() {
    let mut app = host_in_memory();
    open(&mut app);
    let view = select(&mut app, "tailscale");
    assert_eq!(view["phase"], "waiting");
    assert_eq!(view["message"], "Tailscale isn't connected.");
    assert!(view["pairing"].is_null());
    assert!(
        app.direct
            .server
            .as_ref()
            .is_none_or(|s| s.local_addrs().is_empty()),
        "nothing listens on the LAN"
    );
}

#[test]
fn a_busy_first_port_takes_the_next_but_a_remembered_one_is_an_error() {
    let mut app = host_in_memory();
    let first = app.share.first_port;
    let busy = hold(first);
    open(&mut app);
    let view = select(&mut app, "lan");
    let port = pairing(&view).port;
    assert!(port > first && port < first + PORT_TRIES, "{port}");
    drop(busy);

    // 记住的端口被别的程序占了：报错，不换端口（手机里存的配对还指着它）。
    event(&mut app, r#"{"action":"stop"}"#);
    let taken = hold(port);
    let view = select(&mut app, "lan");
    assert_eq!(view["phase"], "error", "{view}");
    assert_eq!(
        view["message"],
        format!("Port {port} is in use by another app.")
    );
    assert!(view["pairing"].is_null());
    assert_eq!(view["can_reset"], true);
    assert_eq!(app.share.stored.as_ref().unwrap().port, Some(port));

    // 那个程序退了，网络一变（或者再选一次）就接着监听。
    drop(taken);
    network_changed(&mut app, lan());
    settle(&mut app, lan());
    assert_eq!(app.share.phase, Phase::Listening);
    app.stop_remote_direct();
}

#[test]
fn all_ports_busy_is_an_error_naming_the_range() {
    let mut app = host_in_memory();
    let first = app.share.first_port;
    let _held: Vec<_> = (first..first + PORT_TRIES).map(hold).collect();
    open(&mut app);
    let view = select(&mut app, "lan");
    assert_eq!(view["phase"], "error");
    assert_eq!(
        view["message"],
        format!("Ports {first} to {} are all in use.", first + 9)
    );
    assert_eq!(app.share.stored.as_ref().unwrap().port, None);
}

#[test]
fn stop_closes_everything_and_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.toml");
    let store: Arc<dyn IdentityStore> = Arc::new(MemoryStore::default());
    let mut app = host_with(store.clone(), Some(RemoteTable::Remote), lan());
    app.set_state_path(Some(state.clone()));
    open(&mut app);
    let pair = pairing(&select(&mut app, "lan"));
    let prefs = RemoteTable::Remote.get(&state_file::load(&state)).unwrap();
    assert!(prefs.sharing);

    let view = event(&mut app, r#"{"action":"stop"}"#);
    assert_eq!(view["phase"], "off");
    assert_eq!(view["can_stop"], false);
    assert!(app.direct.server.is_none());
    assert!(!reaches(&mut app, &pair));
    let prefs = RemoteTable::Remote.get(&state_file::load(&state)).unwrap();
    assert!(!prefs.sharing);
    assert_eq!(
        prefs.network,
        Some(crate::state_file::RemoteNetwork::Lan),
        "the network stays for next time"
    );

    // 下次启动不监听。
    let mut next = host_with(store, Some(RemoteTable::Remote), lan());
    next.set_state_path(Some(state));
    next.share_resume();
    assert_eq!(next.share.phase, Phase::Off);
    assert!(next.direct.server.is_none());
}

#[test]
fn reset_drops_phones_and_the_old_pairing_stops_working() {
    let mut app = host_in_memory();
    open(&mut app);
    let old = pairing(&select(&mut app, "lan"));
    let (ready_tx, ready_rx) = mpsc::channel();
    let phone_pair = old.clone();
    let phone = std::thread::spawn(move || {
        let mut c = PinnedClient::connect(&phone_pair, "Phone").unwrap();
        c.send(&Request::Catalog { id: 1 }).unwrap();
        assert!(matches!(response(&mut c, 1), Response::Catalog { .. }));
        ready_tx.send(()).unwrap();
        c.set_read_timeout(Duration::from_secs(10)).unwrap();
        // 收到推送也接着读，直到连接断开。
        loop {
            match c.receive() {
                Ok(_) => {}
                Err(err) => return err.kind(),
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while ready_rx.try_recv().is_err() {
        app.process_main_queue();
        app.tick(Instant::now());
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(app.direct.peers.len(), 1);
    let view = event(&mut app, r#"{"action":"reset"}"#);
    assert!(app.direct.peers.is_empty());
    let kind = phone.join().unwrap();
    assert_ne!(
        kind,
        std::io::ErrorKind::WouldBlock,
        "closed, not timed out"
    );
    assert_ne!(kind, std::io::ErrorKind::TimedOut, "closed, not timed out");

    assert_eq!(view["phase"], "listening");
    let new = pairing(&view);
    assert_ne!(new.fingerprint, old.fingerprint);
    assert_ne!(new.token, old.token);
    assert!(reaches(&mut app, &new));
    wait_disconnected(&mut app);
    // 失败会让这个地址退避，放在最后。
    let mut stale = new.clone();
    stale.token = old.token.clone();
    assert!(!reaches(&mut app, &stale), "the old token is refused");
    assert!(!reaches(&mut app, &old), "the old certificate is refused");
    app.stop_remote_direct();
}

#[test]
fn reset_while_off_makes_a_new_identity_without_listening() {
    let mut app = host_in_memory();
    open(&mut app);
    let old = pairing(&select(&mut app, "lan"));
    event(&mut app, r#"{"action":"stop"}"#);
    let view = event(&mut app, r#"{"action":"reset"}"#);
    assert_eq!(view["phase"], "off");
    assert!(app.direct.server.is_none());
    let stored = app.share.stored.as_ref().unwrap();
    assert_ne!(stored.identity.fingerprint(), old.fingerprint);
    assert_eq!(stored.port, None, "the port is chosen again");
}

#[test]
fn a_restart_resumes_with_the_same_pairing_and_no_control() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.toml");
    let store: Arc<dyn IdentityStore> = Arc::new(MemoryStore::default());
    let mut app = host_with(store.clone(), Some(RemoteTable::Remote), lan());
    app.set_state_path(Some(state.clone()));
    open(&mut app);
    let pair = pairing(&select(&mut app, "lan"));
    let terminal = super::remote::add_terminal(&mut app).get();

    // 手机拿到控制权，然后 Sotty 退出（连接跟着断）。
    let (lease_tx, lease_rx) = mpsc::channel();
    let (quit_tx, quit_rx) = mpsc::channel::<()>();
    let phone_pair = pair.clone();
    let phone = std::thread::spawn(move || {
        let mut c = PinnedClient::connect(&phone_pair, "Phone").unwrap();
        c.send(&Request::Watch {
            id: 2,
            terminal,
            rows: 24,
        })
        .unwrap();
        assert!(matches!(response(&mut c, 2), Response::Watching { .. }));
        c.send(&Request::Acquire { id: 3 }).unwrap();
        let Response::Control { lease, .. } = response(&mut c, 3) else {
            panic!("acquire")
        };
        lease_tx.send(lease).unwrap();
        quit_rx.recv_timeout(Duration::from_secs(20)).unwrap();
        lease
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    let lease = loop {
        app.process_main_queue();
        app.tick(Instant::now());
        if let Ok(lease) = lease_rx.try_recv() {
            break lease;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    };
    drop(app);
    quit_tx.send(()).unwrap();
    assert_eq!(phone.join().unwrap(), lease);

    let mut next = host_with(store, Some(RemoteTable::Remote), lan());
    next.set_state_path(Some(state));
    next.share_resume();
    settle(&mut next, lan());
    assert_eq!(
        next.share.phase,
        Phase::Listening,
        "resumed without the panel"
    );
    assert!(next.share.panel.is_none());
    let view = open(&mut next);
    let again = pairing(&view);
    assert_eq!(again.fingerprint, pair.fingerprint);
    assert_eq!(again.token, pair.token);
    assert_eq!(again.port, pair.port);

    // 旧的控制权不跟着重启走：拿它发的输入被拒。
    let terminal = super::remote::add_terminal(&mut next).get();
    let refused = with_phone(&mut next, move || {
        let mut c = PinnedClient::connect(&again, "Phone").unwrap();
        c.send(&Request::Watch {
            id: 2,
            terminal,
            rows: 24,
        })
        .unwrap();
        assert!(matches!(response(&mut c, 2), Response::Watching { .. }));
        c.send(&Request::Input {
            id: 4,
            terminal,
            lease,
            seq: 1,
            input: Input::Text { text: "x".into() },
        })
        .unwrap();
        matches!(response(&mut c, 4), Response::Error { .. })
    });
    assert!(refused);
    wait_disconnected(&mut next);
    next.stop_remote_direct();
}

#[test]
fn a_remembered_tailscale_share_waits_when_only_the_lan_is_up() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.toml");
    let store: Arc<dyn IdentityStore> = Arc::new(MemoryStore::default());
    let tailscale = Available {
        lan: Vec::new(),
        tailscale: Some(LOOPBACK),
    };
    let mut app = host_with(store.clone(), Some(RemoteTable::Remote), tailscale);
    app.set_state_path(Some(state.clone()));
    open(&mut app);
    select(&mut app, "tailscale");
    drop(app);

    let mut next = host_with(store, Some(RemoteTable::Remote), lan());
    next.set_state_path(Some(state));
    next.share_resume();
    assert_eq!(next.share.phase, Phase::Waiting);
    assert!(
        next.direct
            .server
            .as_ref()
            .is_none_or(|s| s.local_addrs().is_empty())
    );
    let view = open(&mut next);
    assert_eq!(view["network"], "tailscale");
}

#[test]
fn a_command_line_share_uses_the_same_identity_and_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.toml");
    let store: Arc<dyn IdentityStore> = Arc::new(MemoryStore::default());
    let mut app = host_with(store.clone(), Some(RemoteTable::Remote), lan());
    app.set_state_path(Some(state.clone()));
    let pair = app
        .start_remote_direct("127.0.0.1:0".parse().unwrap(), "127.0.0.1")
        .unwrap();
    assert!(state_file::load(&state).remote.is_none(), "not remembered");
    let view = open(&mut app);
    assert_eq!(view["network"], "custom");
    assert_eq!(view["phase"], "listening");
    assert_eq!(view["message"], "Started from the command line.");
    assert_eq!(pairing(&view).fingerprint, pair.fingerprint);
    // 正在共享时再开一次：报错，不动现在的。
    assert!(
        app.start_remote_direct("127.0.0.1:0".parse().unwrap(), "127.0.0.1")
            .is_err()
    );
    drop(app);

    let mut next = host_with(store.clone(), Some(RemoteTable::Remote), lan());
    next.set_state_path(Some(state));
    next.share_resume();
    assert_eq!(next.share.phase, Phase::Off);
    // 同一份身份：面板开的共享和命令行开的指纹一样。
    open(&mut next);
    let panel = pairing(&select(&mut next, "lan"));
    assert_eq!(panel.fingerprint, pair.fingerprint);
    assert_eq!(panel.token, pair.token);
    next.stop_remote_direct();
}

/// `sotty remote start` 的回复发不出去（命令行已经超时走了）：停掉，不留一个没人知道凭据的监听。
#[test]
fn a_command_line_share_stops_when_its_reply_cannot_be_sent() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.toml");
    let mut app = host_with(
        Arc::new(MemoryStore::default()),
        Some(RemoteTable::Remote),
        lan(),
    );
    app.set_state_path(Some(state.clone()));
    let (reply, gone) = mpsc::channel();
    drop(gone);
    app.share_custom("127.0.0.1:0".parse().unwrap(), "127.0.0.1".into(), reply);
    assert_eq!(app.share.phase, Phase::Off);
    assert_eq!(app.share.desired, None);
    assert!(app.share.reply.is_none());
    assert!(app.direct.server.is_none(), "not listening");
    assert!(!state.exists(), "nothing remembered");
    // 之后照常能开。
    let pair = app
        .start_remote_direct("127.0.0.1:0".parse().unwrap(), "127.0.0.1")
        .unwrap();
    assert!(reaches(&mut app, &pair));
    app.stop_remote_direct();
}

/// 启动时恢复共享，用的是 sotty_app_start 之前报的网络环境（那时还在队列里）；别的排着的消息
/// 照原来的顺序留到下一轮。
#[test]
fn resuming_at_start_uses_the_network_reported_before_it() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.toml");
    let mut saved = state_file::State::default();
    RemoteTable::Remote.set(
        &mut saved,
        state_file::RemotePrefs {
            sharing: true,
            network: Some(state_file::RemoteNetwork::Lan),
        },
    );
    state_file::save(&state, &saved).unwrap();
    let mut app = session(&clipboard(), Arc::new(NoWake));
    app.set_state_path(Some(state));
    app.set_remote_store_for_test(Arc::new(MemoryStore::default()), Some(RemoteTable::Remote));
    app.share.fake = Some(lan());
    app.share.first_port = free_ports();
    let (list_tx, list_rx) = mpsc::channel();
    app.main_tx().send(MainMsg::SessionList(list_tx, false));
    for name in ["sotty-old-name", "sotty-test-host"] {
        let json = format!(r#"{{"local_host_name":"{name}","primary_interface":null}}"#);
        app.main_tx().send(MainMsg::RemoteNetwork(
            crate::remote_net::NetworkEnv::parse(Some(&json)),
        ));
    }
    app.start();
    settle(&mut app, lan());
    assert_eq!(app.share.phase, Phase::Listening);
    assert_eq!(app.share_deadline(), None, "no extra rescan was queued");
    let view = open(&mut app);
    assert_eq!(view["host"], "sotty-test-host.local", "the latest report");
    assert_eq!(pairing(&view).host, "sotty-test-host.local");
    assert!(list_rx.try_recv().is_err(), "left for the next turn");
    app.process_main_queue();
    assert!(list_rx.try_recv().is_ok());
    app.stop_remote_direct();
}

/// 拖侧栏、开关侧栏、换分组都只改自己的那几项：`[remote]` 和 `[remote_debug]` 照原样留着。
#[test]
#[cfg(target_os = "macos")]
fn sidebar_writes_keep_the_sharing_tables() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.toml");
    let release = state_file::RemotePrefs {
        sharing: true,
        network: Some(state_file::RemoteNetwork::Lan),
    };
    let debug = state_file::RemotePrefs {
        sharing: false,
        network: Some(state_file::RemoteNetwork::Tailscale),
    };
    let mut saved = state_file::State::default();
    RemoteTable::Remote.set(&mut saved, release);
    RemoteTable::RemoteDebug.set(&mut saved, debug);
    state_file::save(&path, &saved).unwrap();
    app.state_path = Some(path.clone());
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let kept = |what: &str| {
        let state = state_file::load(&path);
        assert_eq!(state.remote, Some(release), "after {what}");
        assert_eq!(state.remote_debug, Some(debug), "after {what}");
        state
    };

    let g = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).grip
    };
    assert!(g.w > 0.0);
    h.app.pointer_moved(
        WIN,
        (f64::from(g.x + g.w / 2.0), f64::from(g.y + g.h / 2.0)),
    );
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    h.app.pointer_moved(WIN, (300.0, 300.0));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    let dragged = ws(&h.app).sidebar.width;
    assert_eq!(kept("dragging").sidebar_width, Some(dragged.round()));

    h.app.perform(WIN, Action::ToggleSidebar);
    assert!(kept("hiding the sidebar").sidebar_collapsed);
    h.app.set_group_by(GroupBy::Folder);
    assert_eq!(kept("grouping").group_by, Some(GroupBy::Folder));
}

#[test]
fn the_panel_state_is_pushed_only_while_open_and_only_when_it_changes() {
    let mut app = host_in_memory();
    open(&mut app);
    select(&mut app, "lan");
    let _ = effects(&mut app);
    app.share_tick(Instant::now());
    assert!(effects(&mut app).is_empty(), "unchanged: nothing pushed");

    network_changed(&mut app, Available::default());
    let seen = effects(&mut app);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].starts_with("App(RemoteState("), "{seen:?}");

    app.remote_panel_close();
    network_changed(&mut app, lan());
    settle(&mut app, lan());
    assert!(effects(&mut app).is_empty(), "closed: nothing pushed");
    assert_eq!(app.share.phase, Phase::Listening, "closing does not stop");
    assert!(app.remote_panel_event(r#"{"action":"stop"}"#).is_none());
    assert_eq!(
        app.share.phase,
        Phase::Listening,
        "events need an open panel"
    );
    app.stop_remote_direct();
}

#[test]
fn unknown_panel_events_are_ignored() {
    let mut app = host_in_memory();
    open(&mut app);
    for bad in [
        "",
        "{}",
        r#"{"action":"select"}"#,
        r#"{"action":"select","network":"custom"}"#,
        r#"{"action":"start"}"#,
    ] {
        assert!(app.remote_panel_event(bad).is_none(), "{bad}");
    }
    assert_eq!(app.share.phase, Phase::Off);
}

#[test]
fn a_store_that_cannot_be_read_is_an_error_until_chosen_again() {
    let store = Scripted::new(Err(StoreError::Denied));
    let mut app = host_with(store.clone(), None, lan());
    open(&mut app);
    let view = select(&mut app, "lan");
    assert_eq!(view["phase"], "error");
    assert_eq!(view["message"], "Sotty couldn't read the pairing.");
    assert_eq!(view["can_reset"], true);
    assert!(app.direct.server.is_none());
    let loads = || store.loads.load(Ordering::Relaxed);
    assert_eq!(loads(), 1);
    // 网络变了、面板回到前面、重新打开、tick 都不重读（不反复弹授权框）。
    network_changed(&mut app, lan());
    event(&mut app, r#"{"action":"refresh"}"#);
    app.remote_panel_close();
    open(&mut app);
    app.share_tick(Instant::now());
    assert_eq!(app.share.phase, Phase::Error);
    assert_eq!(loads(), 1, "denied once, not asked again");
    assert!(store.saves.lock().unwrap().is_empty());

    // 允许了以后再选一次就好。
    let made = Stored::generate().unwrap();
    *store.load.lock().unwrap() = Ok(Some(made.encode()));
    let view = select(&mut app, "lan");
    assert_eq!(loads(), 2, "choosing again reads again");
    assert_eq!(view["phase"], "listening", "{view}");
    assert_eq!(pairing(&view).fingerprint, made.identity.fingerprint());
    app.stop_remote_direct();
}

#[test]
fn a_failed_save_still_listens_and_says_so() {
    let store = Scripted::new(Ok(None));
    *store.save.lock().unwrap() = Err(StoreError::Failed);
    let mut app = host_with(store, None, lan());
    open(&mut app);
    let view = select(&mut app, "lan");
    assert_eq!(view["phase"], "listening");
    assert_eq!(view["message"], "Sotty couldn't save the pairing.");
    assert_eq!(view["detail"], "The pairing works until Sotty quits.");
    assert!(!view["pairing"].is_null());
    app.stop_remote_direct();
}

/// 文件存储（Debug 构建）：在后台线程读写，先是 loading，读完再监听；重启读回同一份。
#[test]
fn the_file_store_loads_in_the_background_and_keeps_the_identity() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.toml");
    let start = |state: &std::path::Path| {
        let mut app = session(&clipboard(), Arc::new(NoWake));
        app.headless_window(WIN);
        app.set_state_path(Some(state.to_owned()));
        app.set_remote_store(StoreKind::File);
        app.share.fake = Some(lan());
        app.share.first_port = free_ports();
        app
    };
    let mut app = start(&state);
    assert_eq!(app.share.table, Some(RemoteTable::RemoteDebug));
    open(&mut app);
    let view = select(&mut app, "lan");
    assert_eq!(view["phase"], "loading");
    assert!(view["message"].is_null(), "no keychain prompt to wait for");
    assert_eq!(view["can_reset"], false);
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.share.phase != Phase::Listening {
        app.process_main_queue();
        app.tick(Instant::now());
        assert!(Instant::now() < deadline, "{:?}", app.share);
        std::thread::sleep(Duration::from_millis(1));
    }
    let pair = pairing(&open(&mut app));
    // 端口记下以后写回文件也在后台：等写完。
    let file = dir.path().join(crate::remote_store::DEBUG_FILE);
    while Stored::decode(&std::fs::read(&file).unwrap_or_default())
        .and_then(|s| s.port)
        .is_none()
    {
        app.process_main_queue();
        assert!(Instant::now() < deadline, "the port was not saved");
        std::thread::sleep(Duration::from_millis(1));
    }
    let prefs = RemoteTable::RemoteDebug
        .get(&state_file::load(&state))
        .unwrap();
    assert!(prefs.sharing);
    assert!(
        state_file::load(&state).remote.is_none(),
        "the release table is untouched"
    );
    drop(app);

    let mut next = start(&state);
    next.share_resume();
    while next.share.phase != Phase::Listening {
        next.process_main_queue();
        next.tick(Instant::now());
        settle(&mut next, lan());
        assert!(Instant::now() < deadline, "{:?}", next.share);
        std::thread::sleep(Duration::from_millis(1));
    }
    let again = pairing(&open(&mut next));
    assert_eq!(again.fingerprint, pair.fingerprint);
    assert_eq!(again.port, pair.port);
    next.stop_remote_direct();
}

#[test]
fn debug_output_never_shows_the_pairing() {
    let mut app = host_in_memory();
    app.share.env.local_host_name = Some("secret-host".into());
    open(&mut app);
    let pair = pairing(&select(&mut app, "lan"));
    network_changed(&mut app, Available::default());
    let mut shown = format!("{:?}", app.share);
    shown += &format!("{:?}", app.share.stored);
    shown += &format!("{pair:?}");
    for effect in effects(&mut app) {
        shown += &effect;
    }
    assert!(!shown.contains(&pair.token), "{shown}");
    assert!(!shown.contains(&pair.fingerprint), "{shown}");
    assert!(!shown.contains("secret-host"), "{shown}");
    app.stop_remote_direct();
}

fn response(client: &mut PinnedClient, id: u64) -> Response {
    loop {
        let next = client.receive().unwrap();
        let matches = match &next {
            Response::Welcome { id: got, .. }
            | Response::Catalog { id: got, .. }
            | Response::Watching { id: got, .. }
            | Response::Control { id: got, .. }
            | Response::Ack { id: got, .. }
            | Response::FontChunk { id: got, .. }
            | Response::TabOpened { id: got, .. }
            | Response::TabClosed { id: got, .. } => *got == id,
            Response::Error { id: got, .. } => *got == Some(id),
            Response::State(_) => false,
        };
        if matches {
            return next;
        }
    }
}

// ---- 角落里的共享图标（§6） ----

/// 离屏窗口（800×500 物理像素、scale 2，和 `grouping::chrome_pixels` 的渲染器一样大），一个 tab，tab 在
/// `placement`；身份在内存里，地址是假的 127.0.0.1。画过一帧、转过一轮，要帧清掉了。
#[cfg(target_os = "macos")]
fn sharing_window(placement: TabPlacement) -> Offscreen {
    let mut app = session(&clipboard(), Arc::new(NoWake));
    app.config.window.tab_position = placement;
    app.set_remote_store_for_test(Arc::new(MemoryStore::default()), None);
    app.share.fake = Some(lan());
    app.share.first_port = free_ports();
    let mut h = offscreen(app);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    h.app.tick(Instant::now());
    super::events::take_frames(&h.app);
    h
}

#[cfg(target_os = "macos")]
fn share_button(app: &Session) -> Rect {
    let w = app.windows.view(WIN).unwrap();
    ws(app).tab_layout(w).share
}

/// 转一轮主循环，返回要了帧的窗口。
#[cfg(target_os = "macos")]
fn tick_frames(app: &mut Session) -> Vec<WindowId> {
    app.tick(Instant::now());
    super::events::take_frames(app)
}

/// 指针停在共享图标上时的 tooltip。
#[cfg(target_os = "macos")]
fn share_tip(app: &mut Session) -> Option<String> {
    let r = share_button(app);
    let at = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    ws_mut(app).pointer = Some((f64::from(at.0) * 2.0, f64::from(at.1) * 2.0));
    app.update_tooltip(WIN);
    app.windows.view(WIN).unwrap().tooltip.clone()
}

/// 不共享时角落里没有图标；开始共享（面板上选了网络）那一轮出现、要一帧；之后状态不变时转多少轮
/// 都不再要帧。网络没了（waiting）、回来（listening）只换样子，各要一帧；Stop 以后图标没了，再要
/// 一帧。各状态的 tooltip 按状态说。
#[test]
#[cfg(target_os = "macos")]
fn the_share_icon_follows_the_sharing_and_redraws_only_on_change() {
    for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
        let mut h = sharing_window(placement);
        let app = &mut h.app;
        assert_eq!(share_button(app).w, 0.0, "{placement:?}");
        assert!(!app.corner_items().share);
        assert_eq!(tick_frames(app), [] as [WindowId; 0], "{placement:?} off");

        open(app);
        select(app, "lan");
        assert_eq!(tick_frames(app), [WIN], "{placement:?} started");
        assert!(share_button(app).w > 0.0, "{placement:?}");
        assert_eq!(app.share_look(), Some(ShareLook::Idle));
        for _ in 0..5 {
            assert_eq!(tick_frames(app), [] as [WindowId; 0], "{placement:?} idle");
        }
        assert_eq!(
            share_tip(app).as_deref(),
            Some("Sharing with iPhone. No iPhone is connected.")
        );

        network_changed(app, Available::default());
        assert_eq!(app.share.phase, Phase::Waiting);
        assert_eq!(tick_frames(app), [WIN], "{placement:?} waiting");
        assert_eq!(app.share_look(), Some(ShareLook::Waiting));
        assert!(share_button(app).w > 0.0, "{placement:?} still shown");
        assert_eq!(tick_frames(app), [] as [WindowId; 0], "{placement:?}");
        assert_eq!(
            share_tip(app).as_deref(),
            Some("Waiting for a local network.")
        );

        network_changed(app, lan());
        settle(app, lan());
        assert_eq!(app.share.phase, Phase::Listening);
        assert_eq!(tick_frames(app), [WIN], "{placement:?} back");
        assert_eq!(app.share_look(), Some(ShareLook::Idle));

        event(app, r#"{"action":"stop"}"#);
        assert_eq!(tick_frames(app), [WIN], "{placement:?} stopped");
        assert_eq!(share_button(app).w, 0.0, "{placement:?}");
        assert_eq!(app.share_look(), None);
        assert_eq!(tick_frames(app), [] as [WindowId; 0], "{placement:?}");
        app.stop_remote_direct();
    }
}

/// 只换样子（listening → waiting）时，下一帧画出来的图标就是新颜色：tab 栏的缓存把样子算在 key
/// 里，不会接着用旧的图。
#[test]
#[cfg(target_os = "macos")]
fn a_new_look_is_drawn_on_the_next_frame() {
    let mut h = sharing_window(TabPlacement::Left);
    open(&mut h.app);
    select(&mut h.app, "lan");
    h.app.tick(Instant::now());
    let r = share_button(&h.app);
    let icon = Rect::new(r.x + 8.0, r.y + 6.0, 12.0, 12.0);
    // chrome 层只有侧栏那么宽（左侧布局时从窗口左边起），500 像素高。
    let count = |px: &[u8], c: sotty_render::ui::Rgba| {
        let stride = px.len() / 4 / 500;
        let (x0, y0) = ((icon.x * 2.0) as usize, (icon.y * 2.0) as usize);
        (0..24)
            .flat_map(|dy| (0..24).map(move |dx| (dx, dy)))
            .filter(|&(dx, dy)| {
                let i = ((y0 + dy) * stride + x0 + dx) * 4;
                sotty_render::ui::Rgba::rgb(px[i], px[i + 1], px[i + 2]) == c
            })
            .count()
    };
    let idle = super::grouping::chrome_pixels(&mut h);
    let colors = h
        .app
        .windows
        .view(WIN)
        .unwrap()
        .tab_bar
        .as_ref()
        .unwrap()
        .colors
        .clone();
    assert!(count(&idle, colors.text_dim) > 20);
    assert_eq!(count(&idle, colors.status_blocked), 0);

    network_changed(&mut h.app, Available::default());
    h.app.tick(Instant::now());
    let waiting = super::grouping::chrome_pixels(&mut h);
    assert!(count(&waiting, colors.status_blocked) > 20);
    assert_eq!(count(&waiting, colors.text_dim), 0);
    h.app.stop_remote_direct();
}

/// 点共享图标打开面板（OPEN_REMOTE_PANEL），不开 tab、不拖窗口；tab 在上方时按在图标左边一点是
/// 拖窗口。
#[test]
#[cfg(target_os = "macos")]
fn clicking_the_share_icon_opens_the_panel() {
    for placement in [TabPlacement::Top, TabPlacement::Left] {
        let mut h = sharing_window(placement);
        open(&mut h.app);
        select(&mut h.app, "lan");
        h.app.tick(Instant::now());
        let r = share_button(&h.app);
        let tabs = ws(&h.app).tabs.len();
        let _ = effects(&mut h.app);
        // click_at 给的是物理像素，这个窗口的 scale 是 2。
        click_at(
            &mut h.app,
            ((r.x + r.w / 2.0) * 2.0, (r.y + r.h / 2.0) * 2.0),
        );
        let seen = effects(&mut h.app);
        let opened = seen.iter().filter(|e| *e == "App(OpenRemotePanel)").count();
        assert_eq!(opened, 1, "{placement:?}: {seen:?}");
        assert!(
            !seen.iter().any(|e| e.contains("TitlebarPress")),
            "{seen:?}"
        );
        assert_eq!(ws(&h.app).tabs.len(), tabs, "{placement:?}");
        h.app.stop_remote_direct();
    }
}

/// 无障碍：共享图标排在最后（在重启按钮后面，和画的从左到右一样），label "Share to iPhone"，help
/// 和 tooltip 一样；Press 打开面板，别的动作不接。不共享、侧栏折叠时没有它。
#[test]
#[cfg(target_os = "macos")]
fn voiceover_finds_the_share_icon_after_the_restart_button() {
    use crate::session::{A11yAction, A11yItem};
    let mut h = sharing_window(TabPlacement::Left);
    let app = &mut h.app;
    let none = app.a11y_chrome(WIN).unwrap();
    assert!(none.items.iter().all(|i| i.kind() != A11yItem::SHARE));
    open(app);
    select(app, "lan");
    app.set_update_available(Some(crate::update::UpdateInfo {
        version: "1.2".into(),
        kind: crate::update::UpdateKind::NewBuild,
    }));
    app.tick(Instant::now());
    let c = app.a11y_chrome(WIN).unwrap();
    let kinds: Vec<u8> = c.items.iter().map(A11yItem::kind).collect();
    assert_eq!(
        kinds[kinds.len() - 2..],
        [A11yItem::RESTART, A11yItem::SHARE],
        "{:?}",
        c.items
    );
    let last = c.items.last().unwrap();
    assert_eq!(last.rect(), share_button(app));
    assert_eq!(last.label(), Some("Share to iPhone"));
    let help = "Sharing with iPhone. No iPhone is connected.";
    assert_eq!(last.help(), Some(help));
    let v: serde_json::Value = serde_json::from_str(&c.to_json()).unwrap();
    let item = v["items"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(item["kind"], u64::from(A11yItem::SHARE));
    assert_eq!(item["label"], "Share to iPhone");
    assert_eq!(item["help"], help);
    assert!(item.get("id").is_none());

    let _ = effects(app);
    assert!(!app.a11y_perform(WIN, A11yItem::SHARE, 0, A11yAction::ShowMenu));
    assert!(effects(app).is_empty());
    assert!(app.a11y_perform(WIN, A11yItem::SHARE, 0, A11yAction::Press));
    assert_eq!(effects(app), ["App(OpenRemotePanel)"]);

    app.toggle_sidebar(WIN);
    app.tick(Instant::now());
    let c = app.a11y_chrome(WIN).unwrap();
    assert!(c.items.iter().all(|i| i.kind() != A11yItem::SHARE));
    assert!(!app.a11y_perform(WIN, A11yItem::SHARE, 0, A11yAction::Press));
    app.stop_remote_direct();
}

/// 手机连上：图标换成"连着"的样子、要一帧，tooltip 和 VoiceOver 的 help 带上手机给的名字；断开
/// 以后回到没有手机的样子，再要一帧。设备名不出现在 Debug 里。
#[test]
#[cfg(target_os = "macos")]
fn a_connected_phone_lights_the_icon_and_names_itself() {
    use crate::session::A11yItem;
    let mut h = sharing_window(TabPlacement::Left);
    open(&mut h.app);
    let pair = pairing(&select(&mut h.app, "lan"));
    let _ = tick_frames(&mut h.app);
    let (ready_tx, ready_rx) = mpsc::channel();
    let (quit_tx, quit_rx) = mpsc::channel::<()>();
    let phone = std::thread::spawn(move || {
        let mut c = PinnedClient::connect(&pair, "Henry's iPhone").unwrap();
        c.send(&Request::Catalog { id: 1 }).unwrap();
        assert!(matches!(response(&mut c, 1), Response::Catalog { .. }));
        ready_tx.send(()).unwrap();
        quit_rx.recv_timeout(Duration::from_secs(20)).unwrap();
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while ready_rx.try_recv().is_err() {
        h.app.process_main_queue();
        h.app.tick(Instant::now());
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let app = &mut h.app;
    assert_eq!(app.share_look(), Some(ShareLook::Connected));
    assert!(super::events::take_frames(app).contains(&WIN));
    let tip = "Connected to Henry's iPhone.";
    assert_eq!(share_tip(app).as_deref(), Some(tip));
    let c = app.a11y_chrome(WIN).unwrap();
    let item = c
        .items
        .iter()
        .find(|i| i.kind() == A11yItem::SHARE)
        .unwrap();
    assert_eq!(item.help(), Some(tip));
    assert!(!format!("{c:?}").contains("Henry"), "{c:?}");
    assert_eq!(tick_frames(app), [] as [WindowId; 0], "still connected");

    quit_tx.send(()).unwrap();
    phone.join().unwrap();
    wait_disconnected(app);
    assert_eq!(app.share_look(), Some(ShareLook::Idle));
    assert!(tick_frames(app).contains(&WIN), "disconnected");
    app.stop_remote_direct();
}

/// 面板的 devices[].control 跟着控制权走：手机拿到控制权时是 true，Mac 上收回控制权以后是
/// false（手机还连着、没有发 Release）。
#[test]
fn the_panel_shows_control_only_while_the_phone_holds_it() {
    let mut app = host_in_memory();
    open(&mut app);
    let pair = pairing(&select(&mut app, "lan"));
    let terminal = super::remote::add_terminal(&mut app);
    let id = terminal.get();
    let (lease_tx, lease_rx) = mpsc::channel();
    let (quit_tx, quit_rx) = mpsc::channel::<()>();
    let phone = std::thread::spawn(move || {
        let mut c = PinnedClient::connect(&pair, "Phone").unwrap();
        c.send(&Request::Watch {
            id: 2,
            terminal: id,
            rows: 24,
        })
        .unwrap();
        assert!(matches!(response(&mut c, 2), Response::Watching { .. }));
        c.send(&Request::Acquire { id: 3 }).unwrap();
        assert!(matches!(response(&mut c, 3), Response::Control { .. }));
        lease_tx.send(()).unwrap();
        quit_rx.recv_timeout(Duration::from_secs(20)).unwrap();
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while lease_rx.try_recv().is_err() {
        app.process_main_queue();
        app.tick(Instant::now());
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let view = event(&mut app, r#"{"action":"refresh"}"#);
    assert_eq!(view["devices"][0]["control"], true, "{}", view["devices"]);
    app.take_local_control(terminal).unwrap();
    let view = event(&mut app, r#"{"action":"refresh"}"#);
    assert_eq!(view["devices"][0]["control"], false, "{}", view["devices"]);
    quit_tx.send(()).unwrap();
    phone.join().unwrap();
    wait_disconnected(&mut app);
    app.stop_remote_direct();
}
