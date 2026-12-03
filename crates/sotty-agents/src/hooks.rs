//! hook 原始 JSON → 状态（调研 §2.1、§3.4、§6.8）。
//!
//! `sotty agent event` 把 hook 从 stdin 收到的 JSON 原样转发过来，字段的含义全在这里解释，
//! 这样 Codex 的 hook 信任（绑定 hook 内容的 hash）不会因为 Sotty 升级而失效。

use serde_json::Value;

use crate::{AgentKind, AgentState, BlockedReason};

/// 一条 hook 事件说明了什么。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookOutcome {
    /// `Some(Some(s))`：切到 s；`Some(None)`：会话结束，清掉；`None`：这条事件不改变状态。
    pub state: Option<Option<AgentState>>,
    pub session_id: Option<String>,
    /// SessionStart：新会话开始（或 resume、clear），可以换绑 session_id。
    pub session_start: bool,
}

/// 解释一条 hook 事件。`agent` 是 `sotty agent event --agent` 的值，`event` 是 hook 的事件名。
pub fn interpret(agent: &AgentKind, event: &str, payload: &Value) -> HookOutcome {
    let session_id = payload
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let state = match agent {
        AgentKind::Codex => codex(event),
        // Claude，以及读了 ~/.claude/settings.json 的兼容 CLI，按 Claude 的事件名解释。
        _ => claude(event, payload),
    };
    HookOutcome {
        state,
        session_id,
        session_start: event == "SessionStart",
    }
}

fn claude(event: &str, payload: &Value) -> Option<Option<AgentState>> {
    use AgentState::*;
    Some(Some(match event {
        "SessionStart" => Idle,
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure"
        | "PostToolBatch" | "SubagentStart" | "PreCompact" | "PostCompact" => Working,
        "PermissionRequest" => Blocked(Some(BlockedReason::Permission)),
        "Elicitation" => Blocked(Some(BlockedReason::Question)),
        "Notification" => return notification(payload),
        // Otty 踩过的坑：Stop 时后台还有 subagent 在跑，这一轮没有真正结束，不能算 done，
        // 否则每个 subagent 都会触发一次假的"完成"。
        "Stop" if background_work_running(payload) => Working,
        "Stop" => Done,
        "StopFailure" => Error(
            payload
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_owned),
        ),
        "SessionEnd" => return Some(None),
        // SubagentStop、CwdChanged 等：不改变状态。
        _ => return None,
    }))
}

fn notification(payload: &Value) -> Option<Option<AgentState>> {
    let kind = payload.get("notification_type").and_then(Value::as_str)?;
    let state = match kind {
        "permission_prompt" => AgentState::Blocked(Some(BlockedReason::Permission)),
        "idle_prompt" | "elicitation_dialog" | "elicitation_url_dialog" | "agent_needs_input" => {
            AgentState::Blocked(Some(BlockedReason::Question))
        }
        k if k.starts_with("auth") && k != "auth_success" => {
            AgentState::Blocked(Some(BlockedReason::Auth))
        }
        "agent_completed" => AgentState::Done,
        _ => return None,
    };
    Some(Some(state))
}

/// Stop 的 `background_tasks` 里还有没结束的 **subagent**。只算 subagent：后台的 Bash 任务
/// （dev server 之类）可以一直跑下去，算上它这一轮就永远到不了 done。
///
/// 字段格式没有文档【推断，待录制核实】：任务类型看 `type`、`kind`、`task_type` 里有没有
/// "agent"；认不出类型的不算。subagent 没标明已结束（completed / done / failed / stopped /
/// cancelled），包括没有 status 字段的，都算还在跑。
fn background_work_running(payload: &Value) -> bool {
    let Some(tasks) = payload.get("background_tasks").and_then(Value::as_array) else {
        return false;
    };
    tasks.iter().filter(|task| is_subagent(task)).any(|task| {
        let status = task.get("status").and_then(Value::as_str);
        !matches!(
            status,
            Some("completed" | "done" | "failed" | "stopped" | "cancelled")
        )
    })
}

fn is_subagent(task: &Value) -> bool {
    ["type", "kind", "task_type"].iter().any(|key| {
        task.get(key)
            .and_then(Value::as_str)
            .is_some_and(|t| t.to_ascii_lowercase().contains("agent"))
    })
}

fn codex(event: &str) -> Option<Option<AgentState>> {
    use AgentState::*;
    Some(Some(match event {
        "SessionStart" => Idle,
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "SubagentStart" | "PreCompact"
        | "PostCompact" => Working,
        "PermissionRequest" => Blocked(Some(BlockedReason::Permission)),
        "Stop" => Done,
        // Codex 有 Interrupt（Claude 没有）：用户按 Esc 中断，回到空闲。
        "Interrupt" => Idle,
        "SessionEnd" => return Some(None),
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn claude_state(event: &str, payload: Value) -> Option<Option<AgentState>> {
        interpret(&AgentKind::Claude, event, &payload).state
    }

    #[test]
    fn claude_events_map_to_states() {
        use AgentState::*;
        assert_eq!(
            claude_state("UserPromptSubmit", json!({})),
            Some(Some(Working))
        );
        assert_eq!(
            claude_state("PreToolUse", json!({"tool_name": "Bash"})),
            Some(Some(Working))
        );
        assert_eq!(
            claude_state("PermissionRequest", json!({})),
            Some(Some(Blocked(Some(BlockedReason::Permission))))
        );
        assert_eq!(claude_state("Stop", json!({})), Some(Some(Done)));
        assert_eq!(
            claude_state("StopFailure", json!({"error": "rate_limit"})),
            Some(Some(Error(Some("rate_limit".into()))))
        );
        assert_eq!(
            claude_state("SessionEnd", json!({"reason": "other"})),
            Some(None)
        );
        assert_eq!(claude_state("SubagentStop", json!({})), None);
    }

    #[test]
    fn stop_with_running_subagents_is_not_done() {
        let running =
            json!({"background_tasks": [{"id": "a", "type": "subagent", "status": "running"}]});
        assert_eq!(
            claude_state("Stop", running),
            Some(Some(AgentState::Working))
        );
        let finished =
            json!({"background_tasks": [{"id": "a", "type": "subagent", "status": "completed"}]});
        assert_eq!(claude_state("Stop", finished), Some(Some(AgentState::Done)));
        // subagent 没有 status 字段时保守地当作还在跑。
        let unknown = json!({"background_tasks": [{"id": "a", "kind": "local_agent"}]});
        assert_eq!(
            claude_state("Stop", unknown),
            Some(Some(AgentState::Working))
        );
        assert_eq!(
            claude_state("Stop", json!({"background_tasks": []})),
            Some(Some(AgentState::Done))
        );
    }

    /// 审查发现的 bug：后台跑着 dev server 这类 Bash 任务（没有 status 字段，或者一直
    /// running），之前 Stop 一律判成 working，这一轮永远出不了 done。
    #[test]
    fn background_shell_tasks_do_not_hold_off_done() {
        for tasks in [
            json!([{"id": "b1", "type": "bash", "command": "npm run dev"}]),
            json!([{"id": "b1", "type": "shell", "status": "running"}]),
            json!([{"id": "b1"}]),
        ] {
            assert_eq!(
                claude_state("Stop", json!({ "background_tasks": tasks })),
                Some(Some(AgentState::Done)),
                "{tasks}"
            );
        }
        // 和一个还在跑的 subagent 混在一起：subagent 说了算。
        let mixed = json!({"background_tasks": [
            {"id": "b1", "type": "bash", "status": "running"},
            {"id": "a1", "type": "subagent", "status": "running"},
        ]});
        assert_eq!(claude_state("Stop", mixed), Some(Some(AgentState::Working)));
    }

    #[test]
    fn notifications_by_type() {
        let n = |t: &str| claude_state("Notification", json!({"notification_type": t}));
        assert_eq!(
            n("permission_prompt"),
            Some(Some(AgentState::Blocked(Some(BlockedReason::Permission))))
        );
        assert_eq!(
            n("idle_prompt"),
            Some(Some(AgentState::Blocked(Some(BlockedReason::Question))))
        );
        assert_eq!(
            n("auth_required"),
            Some(Some(AgentState::Blocked(Some(BlockedReason::Auth))))
        );
        assert_eq!(n("auth_success"), None);
        assert_eq!(claude_state("Notification", json!({})), None);
    }

    #[test]
    fn codex_events_including_interrupt() {
        let c = |e: &str| interpret(&AgentKind::Codex, e, &json!({"session_id": "t-1"}));
        assert_eq!(c("UserPromptSubmit").state, Some(Some(AgentState::Working)));
        assert_eq!(c("Interrupt").state, Some(Some(AgentState::Idle)));
        assert_eq!(c("Stop").state, Some(Some(AgentState::Done)));
        assert_eq!(c("SessionEnd").state, Some(None));
        assert_eq!(c("Stop").session_id.as_deref(), Some("t-1"));
        assert!(c("SessionStart").session_start);
    }
}
