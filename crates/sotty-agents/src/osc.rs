//! OSC 7501（Program Status Protocol）→ 状态。内核负责解析和记录树，这里只解释根记录的变化。
//!
//! 录制结论（`recordings-2026-10-20.md`）：
//! - Claude 报 `app=claude-code`，Codex 报 `app=codex`；
//! - Codex 的 blocked 不带 kind；Claude 的 msg 在任何状态下都可能出现（比如 "approve Bash: …"）；
//! - 两个 CLI 退出时都发 `state=clear`。
//!
//! 内核（sotty-vt M2）的事件语义：不带 id 的 `state=clear`、RIS、子进程退出发 `Cleared`；
//! 带 id 的 `state=clear` 删掉那条记录和它下面的整棵子树，每删一条发一个 `Removed`。
//! 根记录的 id 是空串，所以只有 `Cleared`（以及防御性地，`Removed { id: "" }`）会清掉
//! tab 上的状态，删子记录不影响根记录。

use sotty_core::{AgentState as WireState, BlockedKind, StatusChange};

use crate::{AgentKind, AgentState, BlockedReason};

/// 根记录变化之后的结果。
#[derive(Clone, PartialEq, Eq)]
pub struct OscOutcome {
    /// `None`：记录被删掉了（`state=clear`、RIS、子进程退出）。
    pub state: Option<AgentState>,
    pub agent: Option<AgentKind>,
    pub detail: Option<String>,
    /// 根记录的 title（会话名），没清理过。按规范它就是窗口标题，tab 标题用它；记录里没有
    /// title、记录被删掉时是 `None`。
    pub title: Option<String>,
}

// 说明是 7501 的 msg、title 是程序起的名字，可能带路径、命令行：只给字节数。
impl std::fmt::Debug for OscOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            state,
            agent,
            detail,
            title,
        } = self;
        f.debug_struct("OscOutcome")
            .field("state", state)
            .field("agent", agent)
            .field("detail_bytes", &detail.as_ref().map(String::len))
            .field("title_bytes", &title.as_ref().map(String::len))
            .finish()
    }
}

/// 只看根记录（`id` 为空）；子记录（subagent、子任务）留给以后的任务树显示。
pub fn interpret(change: &StatusChange) -> Option<OscOutcome> {
    match change {
        StatusChange::Set(status) if status.id.is_empty() => {
            let agent = status.app.as_deref().map(AgentKind::from_app);
            let turn_ended = status.state == WireState::Working
                && agent == Some(AgentKind::Claude)
                && status.msg.as_deref().is_some_and(only_shells_running);
            Some(OscOutcome {
                state: Some(if turn_ended {
                    AgentState::Done
                } else {
                    state(status.state, status.kind)
                }),
                agent,
                // title 是会话名，不是说明：只报 title 的程序，tab 上不出第二行（sotty-10 10-26 定）。
                detail: status.msg.clone(),
                title: status.title.clone(),
            })
        }
        StatusChange::Removed { id } if id.is_empty() => Some(cleared()),
        StatusChange::Cleared => Some(cleared()),
        _ => None,
    }
}

/// Claude Code 一轮结束、只剩后台 shell 在跑时，根记录仍报 working，msg 是
/// "1 shell still running" 或 "N shells still running"【事实，录制 2.1.328】。这一轮已经结束、
/// 用户可以输入，按 done 显示。只认这整句：工作中 msg 也会是别的话（"Sleeping 40 seconds"）；
/// 措辞变了就认不出，照旧显示 working。
fn only_shells_running(msg: &str) -> bool {
    match msg.split_once(' ') {
        Some(("1", rest)) => rest == "shell still running",
        Some((n, rest)) => n.parse::<u32>().is_ok() && rest == "shells still running",
        None => false,
    }
}

fn cleared() -> OscOutcome {
    OscOutcome {
        state: None,
        agent: None,
        detail: None,
        title: None,
    }
}

fn state(state: WireState, kind: Option<BlockedKind>) -> AgentState {
    match state {
        WireState::Idle => AgentState::Idle,
        WireState::Working => AgentState::Working,
        WireState::Blocked => AgentState::Blocked(kind.map(|k| match k {
            BlockedKind::Permission => BlockedReason::Permission,
            BlockedKind::Question => BlockedReason::Question,
            BlockedKind::Auth => BlockedReason::Auth,
        })),
        WireState::Done => AgentState::Done,
        WireState::Error => AgentState::Error(None),
    }
}

#[cfg(test)]
mod tests {
    use sotty_core::ProgramStatus;

    use super::*;

    fn status(
        id: &str,
        state: WireState,
        kind: Option<BlockedKind>,
        app: &str,
        msg: Option<&str>,
    ) -> StatusChange {
        StatusChange::Set(ProgramStatus {
            id: id.into(),
            state,
            kind,
            progress: None,
            app: Some(app.into()),
            title: None,
            msg: msg.map(Into::into),
        })
    }

    #[test]
    fn claude_code_with_message() {
        let got = interpret(&status(
            "",
            WireState::Blocked,
            Some(BlockedKind::Permission),
            "claude-code",
            Some("approve Bash: python3 x.py"),
        ))
        .unwrap();
        assert_eq!(
            got.state,
            Some(AgentState::Blocked(Some(BlockedReason::Permission)))
        );
        assert_eq!(got.agent, Some(AgentKind::Claude));
        assert_eq!(got.detail.as_deref(), Some("approve Bash: python3 x.py"));
    }

    /// 第二行只写 msg。title 是会话名，有 msg 时不顶替，没有 msg 时也不顶上去。
    #[test]
    fn the_title_is_not_a_message() {
        let with = |title: Option<&str>, msg: Option<&str>| {
            interpret(&StatusChange::Set(ProgramStatus {
                id: String::new(),
                state: WireState::Done,
                kind: None,
                progress: None,
                app: Some("grok-build".into()),
                title: title.map(Into::into),
                msg: msg.map(Into::into),
            }))
            .unwrap()
            .detail
        };
        assert_eq!(with(Some("Fix the parser"), None), None);
        assert_eq!(
            with(Some("Fix the parser"), Some("Tests pass")).as_deref(),
            Some("Tests pass")
        );
    }

    /// Claude 一轮结束、只剩后台 shell：working 加这整句 msg 算 done，说明照旧带出来。
    #[test]
    fn claude_with_only_shells_running_is_done() {
        let reported = |app: &str, msg: &str| {
            interpret(&status("", WireState::Working, None, app, Some(msg)))
                .unwrap()
                .state
        };
        for msg in ["1 shell still running", "4 shells still running"] {
            assert_eq!(
                reported("claude-code", msg),
                Some(AgentState::Done),
                "{msg}"
            );
        }
        for msg in [
            "Sleeping 40 seconds",
            "shells still running",
            "4 shells still running now",
            "1 shells still running",
        ] {
            assert_eq!(
                reported("claude-code", msg),
                Some(AgentState::Working),
                "{msg}"
            );
        }
        assert_eq!(
            reported("codex", "1 shell still running"),
            Some(AgentState::Working)
        );
        let got = interpret(&status(
            "",
            WireState::Working,
            None,
            "claude-code",
            Some("1 shell still running"),
        ))
        .unwrap();
        assert_eq!(got.detail.as_deref(), Some("1 shell still running"));
    }

    #[test]
    fn codex_blocked_has_no_reason() {
        let got = interpret(&status("", WireState::Blocked, None, "codex", None)).unwrap();
        assert_eq!(got.state, Some(AgentState::Blocked(None)));
        assert_eq!(got.agent, Some(AgentKind::Codex));
    }

    #[test]
    fn clear_and_child_records() {
        assert_eq!(
            interpret(&StatusChange::Removed { id: String::new() })
                .unwrap()
                .state,
            None
        );
        assert_eq!(interpret(&StatusChange::Cleared).unwrap().state, None);
        // 子记录不影响 tab 上的状态。
        assert!(
            interpret(&status(
                "task/1",
                WireState::Working,
                None,
                "claude-code",
                None
            ))
            .is_none()
        );
        assert!(
            interpret(&StatusChange::Removed {
                id: "task/1".into()
            })
            .is_none()
        );
    }

    /// M2 的语义：`state=clear;id=task` 删掉 task 和它的子树，每条一个 Removed。根记录的
    /// 状态不受影响；之后不带 id 的 clear（Cleared）才清掉根记录。
    #[test]
    fn removing_a_subtree_leaves_the_root_alone() {
        let mut agent = crate::PaneAgent::default();
        let t0 = std::time::Instant::now();
        let changes = [
            status("", WireState::Working, None, "claude-code", Some("root")),
            status("task", WireState::Working, None, "claude-code", None),
            status("task/a", WireState::Blocked, None, "claude-code", None),
            StatusChange::Removed {
                id: "task/a".into(),
            },
            StatusChange::Removed { id: "task".into() },
        ];
        for change in &changes {
            if let Some(outcome) = interpret(change) {
                agent.on_osc(outcome, t0);
            }
        }
        let s = agent.status(t0).unwrap();
        assert_eq!(s.state, AgentState::Working);
        assert_eq!(s.detail.as_deref(), Some("root"));
        agent.on_osc(interpret(&StatusChange::Cleared).unwrap(), t0);
        assert_eq!(agent.status(t0), None);
    }

    /// 根记录的 title 原样带出来（会话名，当 tab 标题），不当说明；记录删掉时没有。
    #[test]
    fn the_root_title_comes_along() {
        let change = StatusChange::Set(ProgramStatus {
            title: Some("Fix the build".into()),
            ..set_status("")
        });
        let got = interpret(&change).unwrap();
        assert_eq!(got.title.as_deref(), Some("Fix the build"));
        assert_eq!(got.detail, None, "the title is not a detail");
        let shown = format!("{got:?}");
        assert!(!shown.contains("Fix the"), "{shown}");
        assert!(shown.contains("title_bytes: Some(13)"), "{shown}");
        assert_eq!(interpret(&StatusChange::Cleared).unwrap().title, None);
        let child = StatusChange::Set(ProgramStatus {
            title: Some("subagent".into()),
            ..set_status("task/1")
        });
        assert_eq!(interpret(&child), None);
    }

    fn set_status(id: &str) -> ProgramStatus {
        ProgramStatus {
            id: id.into(),
            state: WireState::Working,
            kind: None,
            progress: None,
            app: Some("grok-build".into()),
            title: None,
            msg: None,
        }
    }

    #[test]
    fn debug_leaves_out_the_message() {
        let got = interpret(&status(
            "",
            WireState::Blocked,
            None,
            "claude-code",
            Some("approve Bash: cat ~/.ssh/id_ed25519"),
        ))
        .unwrap();
        let shown = format!("{got:?}");
        assert!(!shown.contains(".ssh"), "{shown}");
        assert!(shown.contains("detail_bytes: Some(35)"), "{shown}");
        assert!(shown.contains("Blocked(None)"), "{shown}");
        assert!(shown.contains("Claude"), "{shown}");
    }
}
