//! OSC 7501（Program Status Protocol）→ 状态。内核负责解析和记录树，这里只解释根记录的变化。
//!
//! 录制结论（`recordings-2026-10-20.md`）：
//! - Claude 报 `app=claude-code`，Codex 报 `app=codex`；
//! - Codex 的 blocked 不带 kind；Claude 的 msg 在任何状态下都可能出现（比如 "approve Bash: …"）；
//! - 两个 CLI 退出时都发 `state=clear`（内核把它变成删除记录）。

use kelp_core::{AgentState as WireState, BlockedKind, StatusChange};

use crate::{AgentKind, AgentState, BlockedReason};

/// 根记录变化之后的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OscOutcome {
    /// `None`：记录被删掉了（`state=clear`、RIS、子进程退出）。
    pub state: Option<AgentState>,
    pub agent: Option<AgentKind>,
    pub detail: Option<String>,
}

/// 只看根记录（`id` 为空）；子记录（subagent、子任务）留给以后的任务树显示。
pub fn interpret(change: &StatusChange) -> Option<OscOutcome> {
    match change {
        StatusChange::Set(status) if status.id.is_empty() => Some(OscOutcome {
            state: Some(state(status.state, status.kind)),
            agent: status.app.as_deref().map(AgentKind::from_app),
            detail: status.msg.clone().or_else(|| status.title.clone()),
        }),
        StatusChange::Removed { id } if id.is_empty() => Some(cleared()),
        StatusChange::Cleared => Some(cleared()),
        _ => None,
    }
}

fn cleared() -> OscOutcome {
    OscOutcome {
        state: None,
        agent: None,
        detail: None,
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
    use kelp_core::ProgramStatus;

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
}
