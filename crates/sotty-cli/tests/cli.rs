//! 跑编译出来的 `sotty`，对着临时目录里的真实 sotty-ipc 服务端。

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::json;
use sotty_ipc::{Incoming, Request, Server, ServerHandle};

const SOTTY: &str = env!("CARGO_BIN_EXE_sotty");
const TIMEOUT: Duration = Duration::from_secs(2);

fn server(dir: &Path) -> (ServerHandle, mpsc::Receiver<Incoming>) {
    let (tx, rx) = mpsc::channel();
    let handle = Server::bind_in(dir, 7001)
        .unwrap()
        .spawn(move |incoming| {
            let reply = matches!(incoming.request, Request::SessionList { .. })
                .then(|| Ok(json!([{"pane_id": "pane-1", "tab_index": 0, "active": true, "title": "build", "pid": 42, "exited": false}])));
            tx.send(incoming).unwrap();
            reply
        })
        .unwrap();
    (handle, rx)
}

fn sotty(args: &[&str], socket: Option<&Path>, stdin: &[u8]) -> Output {
    let mut cmd = Command::new(SOTTY);
    cmd.args(args)
        .env_remove("SOTTY_SOCKET")
        .env_remove("SOTTY_PANE_ID")
        .env_remove("SOTTY_TOKEN");
    if let Some(socket) = socket {
        cmd.env("SOTTY_SOCKET", socket)
            .env("SOTTY_PANE_ID", "pane-1")
            .env("SOTTY_TOKEN", "tok");
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn agent_event_forwards_the_hook_payload_with_the_agent_pid() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = server(tmp.path());
    let out = sotty(
        &["agent", "event", "--agent", "claude", "--event", "Stop"],
        Some(handle.path()),
        br#"{"session_id":"s-1","hook_event_name":"Stop"}"#,
    );
    assert!(out.status.success());
    assert!(
        out.stdout.is_empty() && out.stderr.is_empty(),
        "hooks must stay quiet"
    );
    let Request::AgentEvent(event) = rx.recv_timeout(TIMEOUT).unwrap().request else {
        panic!()
    };
    assert_eq!(
        (event.agent.as_str(), event.event.as_str()),
        ("claude", "Stop")
    );
    assert_eq!(event.auth.pane_id, "pane-1");
    assert!(event.auth.verify("tok"));
    assert_eq!(event.payload["session_id"], "s-1");
    // hook 的父进程就是 agent；这里是跑测试的进程。
    assert_eq!(event.agent_pid, Some(std::process::id()));
}

/// 审查发现的 bug：hook 命令不是一条简单命令（`… || true`）时，sh 不会 exec，sotty 的父进程
/// 是每次新起的 sh。之前报上去的 agent_pid 就是这个 sh，所有 hook 都被当成嵌套调用丢掉。
#[test]
fn agent_pid_skips_the_shell_running_a_compound_hook_command() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = server(tmp.path());
    let script = format!("'{SOTTY}' agent event --agent claude --event Stop || true");
    let mut child = Command::new("/bin/sh")
        .args(["-c", &script])
        .env("SOTTY_SOCKET", handle.path())
        .env("SOTTY_PANE_ID", "pane-1")
        .env("SOTTY_TOKEN", "tok")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{}").unwrap();
    assert!(child.wait().unwrap().success());
    let Request::AgentEvent(event) = rx.recv_timeout(TIMEOUT).unwrap().request else {
        panic!()
    };
    // 跳过 sh，落到起 sh 的"agent"，也就是跑测试的进程。
    assert_eq!(event.agent_pid, Some(std::process::id()));
}

#[test]
fn huge_payloads_are_trimmed_before_sending() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = server(tmp.path());
    let big = json!({"session_id": "s-1", "tool_response": {"stdout": "y".repeat(2_000_000)}});
    let out = sotty(
        &[
            "agent",
            "event",
            "--agent",
            "claude",
            "--event",
            "PostToolUse",
        ],
        Some(handle.path()),
        &serde_json::to_vec(&big).unwrap(),
    );
    assert!(out.status.success());
    let Request::AgentEvent(event) = rx.recv_timeout(TIMEOUT).unwrap().request else {
        panic!()
    };
    assert_eq!(event.payload["sotty_truncated"], true);
    assert_eq!(event.payload["session_id"], "s-1");
}

#[test]
fn outside_sotty_hooks_exit_zero_silently() {
    let out = sotty(
        &["agent", "event", "--agent", "codex", "--event", "Stop"],
        None,
        b"{}",
    );
    assert!(out.status.success());
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    // socket 指向不存在的地方也一样。
    let out = sotty(
        &["agent", "report", "--state", "working"],
        Some(Path::new("/nonexistent/sotty.sock")),
        b"",
    );
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
}

#[test]
fn a_hook_that_never_closes_stdin_does_not_hang_sotty() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = server(tmp.path());
    let mut child = Command::new(SOTTY)
        .args(["agent", "event", "--agent", "claude", "--event", "Stop"])
        .env("SOTTY_SOCKET", handle.path())
        .env("SOTTY_PANE_ID", "pane-1")
        .env("SOTTY_TOKEN", "tok")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(br#"{"session_id":"s-1""#).unwrap(); // 写一半，不关
    // stdin 一直开着：sotty 不能等它关。要验证的是"会自己放弃、退出"，不是多快退出
    // （1 s 的上限在负载高时会误报），所以最多等 30 s，一退出就往下走；真卡住了就失败，
    // 而不是让测试一直挂着。
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            // kill 之后 wait，不留僵尸进程。
            let _ = child.kill();
            let _ = child.wait();
            panic!("sotty waited on an open stdin for 30 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success());
    drop(stdin);
    // 读不完整：照样上报事件名，标记裁剪过。
    let Request::AgentEvent(event) = rx.recv_timeout(TIMEOUT).unwrap().request else {
        panic!()
    };
    assert_eq!(event.payload["sotty_truncated"], true);
}

#[test]
fn agent_report_and_session_list() {
    let tmp = tempfile::tempdir().unwrap();
    let (handle, rx) = server(tmp.path());
    let out = sotty(
        &[
            "agent",
            "report",
            "--state",
            "blocked",
            "--kind",
            "permission",
        ],
        Some(handle.path()),
        b"",
    );
    assert!(out.status.success());
    let Request::AgentReport(report) = rx.recv_timeout(TIMEOUT).unwrap().request else {
        panic!()
    };
    assert_eq!(
        (report.state.as_str(), report.kind.as_deref()),
        ("blocked", Some("permission"))
    );

    let out = sotty(&["session", "list", "--json"], Some(handle.path()), b"");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let list: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(list[0]["pane_id"], "pane-1");

    let out = sotty(&["session", "list"], Some(handle.path()), b"");
    let text = String::from_utf8(out.stdout).unwrap();
    // 测试服务端不给工作目录：显示 -。
    assert!(text.contains("* 1  pane-1  pid 42  -  build"), "{text}");
}

#[test]
fn session_list_reports_errors_to_people() {
    let out = sotty(
        &["session", "list"],
        Some(Path::new("/nonexistent/sotty.sock")),
        b"",
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("could not reach Sotty"));
}

#[test]
fn import_is_dispatched() {
    // 这两种调用都不读也不写文件，和 HOME 无关。
    let out = sotty(&["import"], None, b"");
    assert_eq!(out.status.code(), Some(2));
    // 未知命令也是退出码 2，所以还要看错误来自 sotty-import。
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("sotty import: say which terminal"), "{err}");
    let out = sotty(&["import", "--help"], None, b"");
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("sotty import otty"));
}
