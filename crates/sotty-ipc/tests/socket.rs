//! 真实 unix socket 上的端到端测试：权限、旧 socket 清理、notification、request、坏消息。

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::json;
use sotty_ipc::{
    AgentEvent, Auth, Incoming, METHOD_AGENT_EVENT, METHOD_SESSION_LIST, PROTOCOL_VERSION, Request,
    Server, notify, request,
};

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

fn start(dir: &std::path::Path) -> (sotty_ipc::ServerHandle, mpsc::Receiver<Incoming>) {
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
    assert_eq!(
        fs::read_link(dir.join("sotty.sock")).unwrap(),
        handle.path()
    );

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
        &tmp.path().join("sotty.sock"),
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
        .write_all(&sotty_ipc::encode_notification(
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
    let _ = stream.write_all(&vec![b'x'; sotty_ipc::MAX_MESSAGE_BYTES + 1024]);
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
    let stale = dir.join("sotty-111.sock");
    drop(UnixListener::bind(&stale).unwrap());
    assert!(stale.exists());
    // 另一个还活着的实例。
    let live = dir.join("sotty-222.sock");
    let _live_listener = UnixListener::bind(&live).unwrap();

    let (handle, _rx) = start(dir);
    assert!(!stale.exists(), "stale socket should be removed");
    assert!(live.exists(), "live socket must be kept");

    let path = handle.path().to_owned();
    drop(handle);
    assert!(!path.exists());
    // 还有一个活着的实例，sotty.sock 改指向它。
    assert_eq!(fs::read_link(dir.join("sotty.sock")).unwrap(), live);
}

#[test]
fn foreign_owned_dir_is_refused() {
    // /usr 归 root 所有，不能在里面放 socket。
    let err = Server::bind_in(std::path::Path::new("/usr"), 1)
        .err()
        .expect("must refuse");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
}

/// 一个慢客户端占着连接（发了半条消息就不发了）时，别的上报照样被处理。
///
/// 不看墙钟（负载高时 500 ms 的上限会误报）：收到 Stop 的那一刻，慢连接要还开着，说明服务端
/// 是在它占着的时候处理的 Stop。慢连接 2 s 后会被连接期限切掉；如果负载太高、Stop 到得比这
/// 还晚，这一轮说明不了什么，换一条慢连接再试，最多 5 轮。串行处理的服务端每一轮都会失败。
#[test]
fn slow_client_does_not_block_other_reports() {
    use std::io::Read;
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = start(tmp.path());
    for _attempt in 0..5 {
        let mut slow = UnixStream::connect(handle.path()).unwrap();
        slow.write_all(b"{\"jsonrpc\"").unwrap();
        // 让服务端先接到慢连接（只是顺序上的提示，不影响判断的正确性）。
        std::thread::sleep(Duration::from_millis(100));
        notify(handle.path(), METHOD_AGENT_EVENT, &event("Stop")).unwrap();
        let got = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(matches!(got.request, Request::AgentEvent(e) if e.event == "Stop"));
        slow.set_nonblocking(true).unwrap();
        match slow.read(&mut [0u8; 1]) {
            // 慢连接还开着：Stop 是在它占着的时候处理的。
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return,
            // 已经被连接期限切掉了：这一轮说明不了什么，再试。
            Ok(0) => continue,
            other => panic!("unexpected read on the slow connection: {other:?}"),
        }
    }
    panic!("the report was only handled after the slow connection was cut off, 5 times");
}

/// 每 300 ms 发一个字节、20 s 才发完的客户端：每次读都很快有数据，按单次读计时的超时永远
/// 触发不了。连接的总期限（从 accept 起算）要照样把它切掉：读到 EOF 的时刻远早于它发完。
/// 上限放得宽（期限 + 10 s），只区分"到期切断"和"一直不切"，负载高时晚一点不算错。
/// 计时从 connect 之前开始，一定早于服务端 accept，所以切断时一定已经过了整个期限，下限
/// 不需要留余量。
#[test]
fn a_dripping_client_is_cut_off_by_the_total_deadline() {
    use std::io::Read;
    let tmp = tempfile::tempdir().unwrap();
    let (handle, _rx) = start(tmp.path());
    let started = std::time::Instant::now();
    let mut reader = UnixStream::connect(handle.path()).unwrap();
    let mut writer = reader.try_clone().unwrap();
    let drip = std::thread::spawn(move || {
        for _ in 0..66 {
            if writer.write_all(b" ").is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    });
    let limit = sotty_ipc::CONNECTION_DEADLINE + Duration::from_secs(10);
    reader.set_read_timeout(Some(limit)).unwrap();
    let n = reader
        .read(&mut [0u8; 16])
        .expect("the server never cut the dripping connection off");
    assert_eq!(n, 0);
    let took = started.elapsed();
    assert!(took >= sotty_ipc::CONNECTION_DEADLINE, "{took:?}");
    drop(reader);
    drip.join().unwrap();
}

#[test]
fn slow_client_is_cut_off_at_the_connection_deadline() {
    use std::io::Read;
    let tmp = tempfile::tempdir().unwrap();
    let (handle, _rx) = start(tmp.path());
    // 和上一个测试一样，从 connect 之前计时，下限不留余量。
    let started = std::time::Instant::now();
    let mut s = UnixStream::connect(handle.path()).unwrap();
    s.write_all(b"{").unwrap();
    // 读超时放得很宽：服务端一直不切，读就会超时报错；负载高时晚一点切不算错。
    s.set_read_timeout(Some(
        sotty_ipc::CONNECTION_DEADLINE + Duration::from_secs(10),
    ))
    .unwrap();
    // 服务端到点关掉连接，这边读到 EOF。
    let n = s.read(&mut [0u8; 16]).unwrap();
    assert_eq!(n, 0);
    let took = started.elapsed();
    assert!(took >= sotty_ipc::CONNECTION_DEADLINE, "{took:?}");
}

#[test]
fn trimmed_large_payload_arrives_intact() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = start(tmp.path());
    let mut big = event("PostToolUse");
    big.payload = json!({"session_id": "s-1", "tool_response": {"stdout": "y".repeat(900_000)}});
    assert!(sotty_ipc::trim_payload(
        &mut big.payload,
        sotty_ipc::MAX_PAYLOAD_BYTES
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
    let link = dir.join("sotty.sock");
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

/// 连接数满了以后，多出来的连接被 accept 后马上关掉，而不是在 backlog 里排着。
///
/// 不靠 sleep 等服务端"应该已经处理完了"：每个占位连接都发一条消息，handler 收到后报告一声
/// 再卡住，这样收到 MAX_CONNECTIONS 声报告时，所有槽位一定都被占着，而且不会因为
/// CONNECTION_DEADLINE（2 s）到期而提前释放（机器负载高、测试跑得慢时之前的写法会因此失败）。
#[test]
fn connections_beyond_the_limit_are_closed_not_queued() {
    use std::io::Read;
    use std::sync::{Arc, Mutex};

    let tmp = tempfile::tempdir().unwrap();
    let (entered_tx, entered) = mpsc::channel::<Incoming>();
    let (release, released) = mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    let handle = Server::bind_in(tmp.path(), 4242)
        .unwrap()
        .spawn(move |incoming| {
            let _ = entered_tx.send(incoming);
            // 卡住，直到测试放行（release 被 drop 以后 recv 立刻返回）。
            let _ = released.lock().unwrap_or_else(|e| e.into_inner()).recv();
            None
        })
        .unwrap();

    // 占满所有连接槽：每个连接发一条消息，然后保持打开。
    let line = sotty_ipc::encode_notification(METHOD_AGENT_EVENT, &event("Hold"));
    let idle: Vec<_> = (0..sotty_ipc::MAX_CONNECTIONS)
        .map(|_| {
            let mut stream = UnixStream::connect(handle.path()).unwrap();
            stream.write_all(&line).unwrap();
            stream
        })
        .collect();
    for _ in 0..sotty_ipc::MAX_CONNECTIONS {
        entered.recv_timeout(Duration::from_secs(30)).unwrap();
    }

    // 再来一个：照样被 accept，然后马上关掉（读到 EOF）。如果它在 backlog 里排着，handler
    // 都卡着，没有人会处理它，读会一直等到超时（报错）。
    let mut extra = UnixStream::connect(handle.path()).unwrap();
    extra
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    assert_eq!(extra.read(&mut [0u8; 8]).unwrap(), 0);

    // 放行，占着的连接走了以后，上报恢复正常。槽位什么时候真正释放（连接线程退出）从外面
    // 看不到，所以重试到收到为止：等的是"服务端处理了这条消息"这个事件，而不是一段时间。
    drop(release);
    drop(idle);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let _ = notify(handle.path(), METHOD_AGENT_EVENT, &event("Stop"));
        let got = std::iter::from_fn(|| entered.recv_timeout(Duration::from_millis(50)).ok()).any(
            |incoming| matches!(&incoming.request, Request::AgentEvent(e) if e.event == "Stop"),
        );
        if got {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "never recovered");
    }
}

#[test]
fn socket_of_a_locked_instance_is_kept_even_if_it_refuses_connections() {
    use std::os::fd::AsRawFd;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir_all(dir).unwrap();
    // 一个"活着但暂时接不了连接"的实例：socket 没人 listen（connect 会被拒），但锁还拿着。
    let busy_sock = dir.join("sotty-3003.sock");
    drop(UnixListener::bind(&busy_sock).unwrap());
    let lock = fs::File::create(dir.join("sotty-3003.lock")).unwrap();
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
    assert!(!dir.join("sotty-3003.lock").exists());
}

#[test]
fn notify_gives_up_at_its_total_deadline_when_nobody_reads() {
    let tmp = tempfile::tempdir().unwrap();
    // 连得上（backlog 里排着），但永远没人 accept、没人读：socket 缓冲区写满后 write 就会卡住。
    let path = tmp.path().join("sotty-9.sock");
    let _listener = UnixListener::bind(&path).unwrap();
    let mut big = event("PostToolUse");
    big.payload = json!({"stdout": "z".repeat(4_000_000)});
    // 要验证的是"到期放弃、不会永远卡住"，不是计时多准：上限放到期限加 5 s，机器负载很高时
    // （并行跑全量测试，负载上百）也不会误报。notify 放进线程，真的卡住时测试失败而不是挂住。
    let (tx, rx) = mpsc::channel();
    let started = std::time::Instant::now();
    let sender_path = path.clone();
    std::thread::spawn(move || {
        let _ = tx.send(notify(&sender_path, METHOD_AGENT_EVENT, &big));
    });
    let err = rx
        .recv_timeout(sotty_ipc::NOTIFY_DEADLINE + Duration::from_secs(5))
        .expect("notify must give up at its deadline instead of blocking")
        .unwrap_err();
    let took = started.elapsed();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "{err}");
    // 计时在 notify 开始之前，期限在 notify 里面才开始算：不用留余量。
    assert!(took >= sotty_ipc::NOTIFY_DEADLINE, "{took:?}");
}
