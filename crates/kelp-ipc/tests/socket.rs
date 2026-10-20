//! 真实 unix socket 上的端到端测试：权限、旧 socket 清理、notification、request、坏消息。

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;
use std::time::Duration;

use kelp_ipc::{
    AgentEvent, Auth, Incoming, METHOD_AGENT_EVENT, METHOD_SESSION_LIST, PROTOCOL_VERSION, Request,
    Server, notify, request,
};
use serde_json::json;

const TIMEOUT: Duration = Duration::from_secs(2);

fn event(name: &str) -> AgentEvent {
    AgentEvent {
        v: PROTOCOL_VERSION,
        auth: Auth {
            pane_id: "pane-1".into(),
            token: "tok".into(),
        },
        agent: "claude".into(),
        event: name.into(),
        agent_pid: Some(4242),
        payload: json!({"session_id": "s-1"}),
    }
}

fn start(dir: &std::path::Path) -> (kelp_ipc::ServerHandle, mpsc::Receiver<Incoming>) {
    let (tx, rx) = mpsc::channel();
    let server = Server::bind_in(dir, 4242).unwrap();
    let handle = server
        .spawn(move |incoming| {
            let reply = match incoming.request {
                Request::SessionList { .. } => Some(Ok(json!([{"pane_id": "pane-1"}]))),
                _ => None,
            };
            tx.send(incoming).unwrap();
            reply
        })
        .unwrap();
    (handle, rx)
}

#[test]
fn notification_reaches_handler_with_tight_permissions() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("run");
    let (handle, rx) = start(&dir);

    let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(handle.path()), 0o600);
    assert_eq!(fs::read_link(dir.join("kelp.sock")).unwrap(), handle.path());

    notify(handle.path(), METHOD_AGENT_EVENT, &event("Stop")).unwrap();
    let got = rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(
        got,
        Incoming {
            id: None,
            request: Request::AgentEvent(event("Stop"))
        }
    );
}

#[test]
fn request_gets_a_reply_through_the_latest_link() {
    let tmp = tempfile::tempdir().unwrap();
    let (_handle, _rx) = start(tmp.path());
    let result = request(
        &tmp.path().join("kelp.sock"),
        METHOD_SESSION_LIST,
        &json!({}),
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(result, json!([{"pane_id": "pane-1"}]));
}

#[test]
fn unsupported_request_gets_an_error_reply() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, _rx) = start(tmp.path());
    // agent.event 带上 id 就成了 request，handler 没有结果给它。
    let err = request(handle.path(), METHOD_AGENT_EVENT, &event("Stop"), TIMEOUT).unwrap_err();
    assert!(err.to_string().contains("not supported"), "{err}");
}

#[test]
fn bad_lines_are_skipped_and_later_lines_still_count() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = start(tmp.path());
    let mut stream = UnixStream::connect(handle.path()).unwrap();
    stream
        .write_all(b"garbage\n\n{\"jsonrpc\":\"2.0\",\"method\":\"nope\"}\n")
        .unwrap();
    stream
        .write_all(&kelp_ipc::encode_notification(
            METHOD_AGENT_EVENT,
            &event("Notification"),
        ))
        .unwrap();
    drop(stream);
    let got = rx.recv_timeout(TIMEOUT).unwrap();
    assert!(matches!(got.request, Request::AgentEvent(e) if e.event == "Notification"));
}

#[test]
fn oversized_connection_is_cut_off_without_stopping_the_server() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = start(tmp.path());
    let mut stream = UnixStream::connect(handle.path()).unwrap();
    // 超过 1 MiB 的一行：服务端读到上限就放弃这个连接。
    let _ = stream.write_all(&vec![b'x'; kelp_ipc::MAX_MESSAGE_BYTES + 1024]);
    drop(stream);
    notify(handle.path(), METHOD_AGENT_EVENT, &event("Stop")).unwrap();
    let got = rx.recv_timeout(TIMEOUT).unwrap();
    assert!(matches!(got.request, Request::AgentEvent(e) if e.event == "Stop"));
}

#[test]
fn stale_sockets_are_removed_and_live_ones_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir_all(dir).unwrap();
    // 崩溃留下的 socket：文件在，但没人在听。
    let stale = dir.join("kelp-111.sock");
    drop(UnixListener::bind(&stale).unwrap());
    assert!(stale.exists());
    // 另一个还活着的实例。
    let live = dir.join("kelp-222.sock");
    let _live_listener = UnixListener::bind(&live).unwrap();

    let (handle, _rx) = start(dir);
    assert!(!stale.exists(), "stale socket should be removed");
    assert!(live.exists(), "live socket must be kept");

    let path = handle.path().to_owned();
    drop(handle);
    assert!(!path.exists());
    // 还有一个活着的实例，kelp.sock 改指向它。
    assert_eq!(fs::read_link(dir.join("kelp.sock")).unwrap(), live);
}

#[test]
fn foreign_owned_dir_is_refused() {
    // /usr 归 root 所有，不能在里面放 socket。
    let err = Server::bind_in(std::path::Path::new("/usr"), 1)
        .err()
        .expect("must refuse");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn slow_client_does_not_block_other_reports() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = start(tmp.path());
    // 每 0.3 s 发一个字节的客户端，比单次读超时短，以前能一直占着串行的服务线程。
    let path = handle.path().to_owned();
    let slow = std::thread::spawn(move || {
        let mut s = UnixStream::connect(&path).unwrap();
        for _ in 0..10 {
            if s.write_all(b"x").is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    });
    std::thread::sleep(Duration::from_millis(100));
    let started = std::time::Instant::now();
    notify(handle.path(), METHOD_AGENT_EVENT, &event("Stop")).unwrap();
    let got = rx.recv_timeout(TIMEOUT).unwrap();
    assert!(matches!(got.request, Request::AgentEvent(e) if e.event == "Stop"));
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "took {:?}",
        started.elapsed()
    );
    slow.join().unwrap();
}

#[test]
fn slow_client_is_cut_off_at_the_connection_deadline() {
    use std::io::Read;
    let tmp = tempfile::tempdir().unwrap();
    let (handle, _rx) = start(tmp.path());
    let mut s = UnixStream::connect(handle.path()).unwrap();
    s.write_all(b"{").unwrap();
    s.set_read_timeout(Some(kelp_ipc::CONNECTION_DEADLINE * 2))
        .unwrap();
    let started = std::time::Instant::now();
    // 服务端到点关掉连接，这边读到 EOF。
    let n = s.read(&mut [0u8; 16]).unwrap();
    assert_eq!(n, 0);
    let took = started.elapsed();
    assert!(
        took >= kelp_ipc::CONNECTION_DEADLINE - Duration::from_millis(200),
        "{took:?}"
    );
    assert!(
        took < kelp_ipc::CONNECTION_DEADLINE + Duration::from_secs(1),
        "{took:?}"
    );
}

#[test]
fn trimmed_large_payload_arrives_intact() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = start(tmp.path());
    let mut big = event("PostToolUse");
    big.payload = json!({"session_id": "s-1", "tool_response": {"stdout": "y".repeat(900_000)}});
    assert!(kelp_ipc::trim_payload(
        &mut big.payload,
        kelp_ipc::MAX_PAYLOAD_BYTES
    ));
    notify(handle.path(), METHOD_AGENT_EVENT, &big).unwrap();
    let got = rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(got.request, Request::AgentEvent(big));
}

#[test]
fn latest_link_falls_back_to_an_older_live_instance() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let older = Server::bind_in(dir, 1001).unwrap().spawn(|_| None).unwrap();
    let newer = Server::bind_in(dir, 1002).unwrap().spawn(|_| None).unwrap();
    let link = dir.join("kelp.sock");
    assert_eq!(fs::read_link(&link).unwrap(), newer.path());

    drop(newer);
    assert_eq!(
        fs::read_link(&link).unwrap(),
        older.path(),
        "falls back to the live instance"
    );

    let older_path = older.path().to_owned();
    drop(older);
    assert!(
        fs::symlink_metadata(&link).is_err(),
        "no live instance left"
    );
    assert!(!older_path.exists());
}

#[test]
fn connections_beyond_the_limit_are_closed_not_queued() {
    use std::io::Read;
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = start(tmp.path());
    // 占满所有连接槽：连上但什么都不发。
    let idle: Vec<_> = (0..kelp_ipc::MAX_CONNECTIONS)
        .map(|_| UnixStream::connect(handle.path()).unwrap())
        .collect();
    std::thread::sleep(Duration::from_millis(200));
    // 再来一个：照样被 accept，然后马上关掉，而不是在 backlog 里一直排着。
    let mut extra = UnixStream::connect(handle.path()).unwrap();
    extra
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let started = std::time::Instant::now();
    assert_eq!(extra.read(&mut [0u8; 8]).unwrap(), 0);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "{:?}",
        started.elapsed()
    );
    // 占着的连接走了以后，上报恢复正常。
    drop(idle);
    std::thread::sleep(Duration::from_millis(100));
    notify(handle.path(), METHOD_AGENT_EVENT, &event("Stop")).unwrap();
    assert!(matches!(
        rx.recv_timeout(TIMEOUT).unwrap().request,
        Request::AgentEvent(_)
    ));
}

#[test]
fn socket_of_a_locked_instance_is_kept_even_if_it_refuses_connections() {
    use std::os::fd::AsRawFd;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir_all(dir).unwrap();
    // 一个"活着但暂时接不了连接"的实例：socket 没人 listen（connect 会被拒），但锁还拿着。
    let busy_sock = dir.join("kelp-3003.sock");
    drop(UnixListener::bind(&busy_sock).unwrap());
    let lock = fs::File::create(dir.join("kelp-3003.lock")).unwrap();
    assert_eq!(
        unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );

    let first = Server::bind_in(dir, 4001).unwrap();
    assert!(
        busy_sock.exists(),
        "a locked instance must not be treated as stale"
    );
    drop(first);

    // 锁释放（进程退出）之后，它的 socket 和锁文件都会被清理。
    drop(lock);
    let _second = Server::bind_in(dir, 4002).unwrap();
    assert!(!busy_sock.exists());
    assert!(!dir.join("kelp-3003.lock").exists());
}

#[test]
fn notify_gives_up_at_its_total_deadline_when_nobody_reads() {
    let tmp = tempfile::tempdir().unwrap();
    // 连得上（backlog 里排着），但永远没人 accept、没人读：socket 缓冲区写满后 write 就会卡住。
    let path = tmp.path().join("kelp-9.sock");
    let _listener = UnixListener::bind(&path).unwrap();
    let mut big = event("PostToolUse");
    big.payload = json!({"stdout": "z".repeat(4_000_000)});
    let started = std::time::Instant::now();
    let err = notify(&path, METHOD_AGENT_EVENT, &big).unwrap_err();
    let took = started.elapsed();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "{err}");
    assert!(
        took >= kelp_ipc::NOTIFY_DEADLINE - Duration::from_millis(50),
        "{took:?}"
    );
    assert!(
        took < kelp_ipc::NOTIFY_DEADLINE + Duration::from_millis(300),
        "{took:?}"
    );
}
