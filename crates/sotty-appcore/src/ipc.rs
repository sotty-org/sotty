//! app 这一侧的 IPC（设计草案 §6.1）：sotty-ipc 的服务端加上 pane token 校验。
//!
//! 服务端的处理函数跑在 IPC 的连接线程上。校验通过的消息经 [`IpcSink`] 交给主线程；
//! app 里的实现经 [`crate::main_queue::MainSender`] 回主线程，测试里换成一个记录下来的假实现。

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use log::debug;
use serde_json::Value;
use sotty_ipc::{AgentEvent, AgentReport, Auth, Request, Server, ServerHandle, SessionInfo};

use sotty_agents::{AgentState, BlockedReason};

/// pane_id → token。pane 启动时登记，关闭时删掉；IPC 线程只读。
#[derive(Clone, Default)]
pub struct Tokens(Arc<Mutex<HashMap<String, String>>>);

impl Tokens {
    pub fn insert(&self, pane_id: &str, token: &str) {
        self.lock().insert(pane_id.to_owned(), token.to_owned());
    }

    pub fn remove(&self, pane_id: &str) {
        self.lock().remove(pane_id);
    }

    /// 上报里的 token 和这个 pane 登记的一致才放行。不认识的 pane 一律拒绝。
    pub fn authorized(&self, auth: &Auth) -> bool {
        self.lock()
            .get(&auth.pane_id)
            .is_some_and(|token| auth.verify(token))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// 校验通过的消息交给谁。在 IPC 连接线程上调用。
pub trait IpcSink: Send + Sync + 'static {
    fn remote_share(&self, _command: sotty_ipc::RemoteShare) -> Option<serde_json::Value> {
        None
    }
    fn agent_event(&self, event: AgentEvent);
    fn agent_report(&self, report: AgentReport);
    /// 主线程汇总的会话列表；主线程没及时回复时返回 None。`reveal` 为 false（调用方没带有效
    /// token）时不用算标题和工作目录，算了也会被清掉。
    fn session_list(&self, reveal: bool) -> Option<Vec<SessionInfo>>;
    /// `caller`（校验过 token 的 pane）对别的 pane 做一件事；结果或者给人看的错误原因。
    fn pane(&self, _caller: String, _command: sotty_ipc::PaneCommand) -> Result<Value, String> {
        Err("Not supported.".into())
    }
}

/// 在默认运行目录下启动这个实例的 socket。
pub fn start(tokens: Tokens, sink: impl IpcSink) -> io::Result<ServerHandle> {
    // 单元测试不能在用户的运行目录里建 socket、改 sotty.sock、清别的实例：不管 HOME 指到哪里，
    // 一律用 [`start_in`]（Session 用它自己的临时目录，session/mod.rs 的 TestRoot）。
    if cfg!(test) {
        panic!("unit tests must not use the default run directory; use start_in");
    }
    serve(Server::bind_instance()?, tokens, sink)
}

/// 同上，目录和 pid 由调用方给（测试用）。
pub fn start_in(
    dir: &Path,
    pid: u32,
    tokens: Tokens,
    sink: impl IpcSink,
) -> io::Result<ServerHandle> {
    serve(Server::bind_in(dir, pid)?, tokens, sink)
}

fn serve(server: Server, tokens: Tokens, sink: impl IpcSink) -> io::Result<ServerHandle> {
    server.spawn(move |incoming| match incoming.request {
        Request::RemoteShare { auth, command } => Some(Ok(if tokens.authorized(&auth) {
            sink.remote_share(command)
                .unwrap_or_else(|| serde_json::json!({"error":"Sotty did not respond."}))
        } else {
            serde_json::json!({"error":"Authentication required."})
        })),
        Request::Pane { auth, command } => Some(if tokens.authorized(&auth) {
            sink.pane(auth.pane_id, command)
        } else {
            Err("This command only works inside Sotty.".into())
        }),
        Request::AgentEvent(event) => {
            if tokens.authorized(&event.auth) {
                sink.agent_event(event);
            } else {
                // 只记 pane_id，token 不进日志（Auth 的 Debug 也会打码）。
                debug!("{}", rejected("agent.event", &event.auth));
            }
            None
        }
        Request::AgentReport(report) => {
            if tokens.authorized(&report.auth) {
                sink.agent_report(report);
            } else {
                debug!("{}", rejected("agent.report", &report.auth));
            }
            None
        }
        // socket 是 0600，能连上的都是本机同一个用户；但标题里可能有命令行、路径，工作目录
        // 本身就是路径，只给带了有效 pane token 的调用方（也就是在 Sotty 某个 tab 里运行的进程）。
        Request::SessionList { auth } => {
            let reveal = auth.as_ref().is_some_and(|a| tokens.authorized(a));
            Some(
                sink.session_list(reveal)
                    .map(|mut list| {
                        if !reveal {
                            list.iter_mut().for_each(|s| {
                                s.title.clear();
                                s.cwd = None;
                            });
                        }
                        list
                    })
                    .ok_or_else(|| "Sotty did not answer in time".to_owned())
                    .and_then(|list| serde_json::to_value(list).map_err(|e| e.to_string())),
            )
        }
    })
}

/// `sotty agent report --state … [--kind …] [--msg …]` → 状态。`Some(None)` 是 `clear`（删掉状态），
/// 不认识的状态返回 `None`（忽略这条上报）。
pub fn report_state(
    state: &str,
    kind: Option<&str>,
    msg: Option<&str>,
) -> Option<Option<AgentState>> {
    let reason = match kind {
        Some("permission") => Some(BlockedReason::Permission),
        Some("question") => Some(BlockedReason::Question),
        Some("auth") => Some(BlockedReason::Auth),
        _ => None,
    };
    Some(Some(match state {
        "idle" => AgentState::Idle,
        "working" => AgentState::Working,
        "blocked" => AgentState::Blocked(reason),
        "done" => AgentState::Done,
        "error" => AgentState::Error(msg.map(str::to_owned)),
        "clear" => return Some(None),
        _ => return None,
    }))
}

/// 没过校验的消息记的那行日志。pane_id 是没过鉴权的对端随便发的，长度不限：截到
/// [`sotty_ipc::MAX_QUOTED`] 字节。
fn rejected(method: &str, auth: &Auth) -> String {
    format!(
        "rejected {method} for pane {}",
        sotty_ipc::quoted(&auth.pane_id)
    )
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Sender};
    use std::time::Duration;

    use sotty_ipc::{METHOD_AGENT_REPORT, METHOD_SESSION_LIST, PROTOCOL_VERSION};

    use super::*;

    struct Recorder {
        reports: Mutex<Sender<AgentReport>>,
        reveals: Mutex<Sender<bool>>,
    }

    /// 兜底没了的话这条会在默认运行目录里建 socket：变异只在临时 HOME 下跑。
    #[test]
    #[should_panic(expected = "must not use the default run directory")]
    fn unit_tests_cannot_use_the_default_run_directory() {
        let (reports, _) = mpsc::channel();
        let (reveals, _) = mpsc::channel();
        let _ = start(
            Tokens::default(),
            Recorder {
                reports: Mutex::new(reports),
                reveals: Mutex::new(reveals),
            },
        );
    }

    impl IpcSink for Recorder {
        fn agent_event(&self, _event: AgentEvent) {}

        fn agent_report(&self, report: AgentReport) {
            let _ = self.reports.lock().unwrap().send(report);
        }

        /// 不管 `reveal` 都给标题和目录：看服务端自己会不会清掉。
        fn session_list(&self, reveal: bool) -> Option<Vec<SessionInfo>> {
            let _ = self.reveals.lock().unwrap().send(reveal);
            Some(vec![SessionInfo {
                pane_id: "pane-1".into(),
                tab_index: 0,
                active: true,
                title: "Shell".into(),
                cwd: Some("/Users/u/src".into()),
                pid: 42,
                exited: false,
                agent: None,
            }])
        }
    }

    fn report(pane: &str, token: &str) -> AgentReport {
        AgentReport {
            v: PROTOCOL_VERSION,
            auth: Auth {
                pane_id: pane.into(),
                token: token.into(),
            },
            state: "working".into(),
            kind: None,
            session_id: None,
            agent_pid: None,
            msg: None,
        }
    }

    #[test]
    fn tokens_gate_by_pane() {
        let tokens = Tokens::default();
        tokens.insert("pane-1", "secret");
        assert!(tokens.authorized(&report("pane-1", "secret").auth));
        assert!(!tokens.authorized(&report("pane-1", "wrong").auth));
        assert!(
            !tokens.authorized(&report("pane-2", "secret").auth),
            "unknown pane"
        );
        tokens.remove("pane-1");
        assert!(
            !tokens.authorized(&report("pane-1", "secret").auth),
            "closed pane"
        );
    }

    /// 真实 socket 上：token 对的上报送到主线程，错的和不认识的 pane 被丢掉；session.list 有回复。
    #[test]
    fn reports_over_the_socket_are_checked_against_pane_tokens() {
        let tmp = tempfile::tempdir().unwrap();
        let tokens = Tokens::default();
        tokens.insert("pane-1", "secret");
        let (tx, rx) = mpsc::channel();
        let (reveal_tx, reveals) = mpsc::channel();
        let handle = start_in(
            tmp.path(),
            5001,
            tokens,
            Recorder {
                reports: Mutex::new(tx),
                reveals: Mutex::new(reveal_tx),
            },
        )
        .unwrap();

        for (pane, token) in [
            ("pane-1", "wrong"),
            ("pane-9", "secret"),
            ("pane-1", "secret"),
        ] {
            sotty_ipc::notify(handle.path(), METHOD_AGENT_REPORT, &report(pane, token)).unwrap();
        }
        let got = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(got.auth.pane_id, "pane-1");
        assert!(got.auth.verify("secret"));
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "forged reports must be dropped"
        );

        let list = |params: serde_json::Value| {
            sotty_ipc::request(
                handle.path(),
                METHOD_SESSION_LIST,
                &params,
                Duration::from_secs(2),
            )
            .unwrap()
        };
        // 不带 token：有 pane，但没有标题和工作目录。
        let anonymous = list(serde_json::json!({}));
        assert_eq!(anonymous[0]["pane_id"], "pane-1");
        assert_eq!(anonymous[0]["pid"], 42);
        assert_eq!(anonymous[0]["title"], "");
        assert!(anonymous[0].get("cwd").is_none(), "{anonymous}");
        // token 不对也一样。
        let wrong = list(serde_json::json!({"pane_id": "pane-1", "token": "nope"}));
        assert_eq!(wrong[0]["title"], "");
        assert!(wrong[0].get("cwd").is_none(), "{wrong}");
        // 带上有效的 token 才有标题和工作目录。
        let mine = list(serde_json::json!({"pane_id": "pane-1", "token": "secret"}));
        assert_eq!(mine[0]["title"], "Shell");
        assert_eq!(mine[0]["cwd"], "/Users/u/src");
        // 主线程也知道哪几次不用算。
        assert_eq!(reveals.try_iter().collect::<Vec<_>>(), [false, false, true]);
    }

    #[test]
    fn report_states_parse() {
        assert_eq!(
            report_state("working", None, None),
            Some(Some(AgentState::Working))
        );
        assert_eq!(
            report_state("blocked", Some("permission"), None),
            Some(Some(AgentState::Blocked(Some(BlockedReason::Permission))))
        );
        assert_eq!(
            report_state("blocked", None, None),
            Some(Some(AgentState::Blocked(None)))
        );
        assert_eq!(
            report_state("error", None, Some("rate_limit")),
            Some(Some(AgentState::Error(Some("rate_limit".into()))))
        );
        assert_eq!(report_state("clear", None, None), Some(None));
        assert_eq!(report_state("bogus", None, None), None);
    }

    #[test]
    fn rejected_pane_ids_are_cut() {
        let auth = |pane_id: String| Auth {
            pane_id,
            token: "secret-token".into(),
        };
        assert_eq!(
            rejected("agent.event", &auth("p1".into())),
            r#"rejected agent.event for pane "p1""#
        );
        let line = rejected("agent.report", &auth("x".repeat(1 << 20)));
        assert_eq!(
            line,
            format!(
                "rejected agent.report for pane \"{}\"… (1048576 bytes)",
                "x".repeat(64)
            )
        );
        assert!(!line.contains("secret"), "{line}");
    }
}
