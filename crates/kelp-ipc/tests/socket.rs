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
                Request::SessionList => Some(Ok(json!([{"pane_id": "pane-1"}]))),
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
    assert!(
        fs::symlink_metadata(dir.join("kelp.sock")).is_err(),
        "link to us is removed"
    );
}

#[test]
fn foreign_owned_dir_is_refused() {
    // /usr 归 root 所有，不能在里面放 socket。
    let err = Server::bind_in(std::path::Path::new("/usr"), 1)
        .err()
        .expect("must refuse");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
}
