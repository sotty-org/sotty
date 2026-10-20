//! 每个 pane 一份的融合状态（设计草案 §6.8）。
//!
//! 规则：
//! - hook 和 OSC 7501 之间以**最近**的为准，这样 Claude 被 Esc 中断后（没有 hook，只有
//!   OSC 的 idle）能回到空闲；但两者在 [`CONFLICT_WINDOW`] 之内先后到达时，以可信度高的 hook 为准。
//! - 进程表和会话文件只说 busy/idle，只在这个会话还没有任何 hook 或 OSC 信号时才用。
//! - agent 退出、shell 重新显示提示符（OSC 133;A）时，丢掉 working、blocked 和 idle，保留 done
//!   和 error（OSC 7501 规范的要求）。
//! - 同一个 pane 里嵌套的 `claude -p` 也会触发 hook（Otty 踩过的坑）：pid 或 session id 和
//!   已经绑定的对不上，就当作嵌套调用忽略掉，免得短命的子会话覆盖真正的那个。

use std::time::{Duration, Instant};

use crate::hooks::HookOutcome;
use crate::osc::OscOutcome;
use crate::process::DetectedAgent;
use crate::sessions_file::ClaudeSession;
use crate::{AgentKind, AgentState, Signal, Source};

/// 两路信号先后到达的间隔小于它时，算同一次状态变化，以可信度高的为准。
pub const CONFLICT_WINDOW: Duration = Duration::from_secs(1);

/// tab 上要显示的东西。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub agent: Option<AgentKind>,
    pub state: AgentState,
    /// 状态从什么时候开始（app 据此判断 done 有没有被看过）。
    pub since: Instant,
    /// 比如 Claude 7501 的 msg。显示前要清理控制字符和 bidi 字符。
    pub detail: Option<String>,
    pub bypass: bool,
    pub session_id: Option<String>,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PaneAgent {
    agent: Option<AgentKind>,
    pid: Option<u32>,
    session_id: Option<String>,
    name: Option<String>,
    bypass: bool,
    /// 按 [`Source`] 的值下标，每路最近的一条。
    signals: [Option<Signal>; 3],
}

impl PaneAgent {
    /// hook 上报（`kelp agent event`）。返回这条事件有没有被采纳。
    pub fn on_hook(
        &mut self,
        agent: AgentKind,
        outcome: HookOutcome,
        agent_pid: Option<u32>,
        now: Instant,
    ) -> bool {
        if self.is_nested(
            agent_pid,
            outcome.session_id.as_deref(),
            outcome.session_start,
        ) {
            return false;
        }
        if outcome.session_start {
            // 新会话（startup、resume、clear）：换绑 session id，旧会话的状态作废。
            self.signals = Default::default();
            self.session_id = outcome.session_id.clone();
        } else if self.session_id.is_none() {
            self.session_id = outcome.session_id.clone();
        }
        if self.pid.is_none() {
            self.pid = agent_pid;
        }
        self.agent = Some(agent);
        if let Some(state) = outcome.state {
            self.set(Source::Hook, state, None, now);
        }
        true
    }

    /// `kelp agent report --state …`：和 hook 同样可信。
    pub fn on_report(
        &mut self,
        state: Option<AgentState>,
        agent_pid: Option<u32>,
        now: Instant,
    ) -> bool {
        if self.is_nested(agent_pid, None, false) {
            return false;
        }
        self.set(Source::Hook, state, None, now);
        true
    }

    /// OSC 7501 根记录的变化。
    pub fn on_osc(&mut self, outcome: OscOutcome, now: Instant) {
        if let Some(agent) = outcome.agent {
            self.agent = Some(agent);
        }
        self.set(Source::Osc, outcome.state, outcome.detail, now);
    }

    /// 进程探测的结果（大约每秒一次）。`session` 是 Claude 会话文件（只有 Claude 有）。
    pub fn on_detected(
        &mut self,
        detected: Option<DetectedAgent>,
        session: Option<ClaudeSession>,
        now: Instant,
    ) {
        let Some(detected) = detected else {
            if self.pid.is_some() {
                self.agent_exited();
            }
            return;
        };
        if self.pid.is_some_and(|pid| pid != detected.pid) {
            // 换了一个 agent 进程（上一个退出后又启动了一个）：旧的状态和会话都不算了。
            self.agent_exited();
            self.session_id = None;
            self.name = None;
            self.signals = Default::default();
        }
        self.pid = Some(detected.pid);
        self.agent = Some(detected.kind);
        self.bypass = detected.bypass;
        if let Some(session) = session {
            if self.session_id.is_none() {
                self.session_id = session.session_id;
            }
            self.name = session.name.or(self.name.take());
            self.set(Source::Process, session.state, None, now);
        }
    }

    /// shell 又显示提示符了（OSC 133;A）：前台的 agent 已经结束。
    pub fn on_prompt_start(&mut self) {
        self.agent_exited();
    }

    /// pane 的子进程（shell）退出。
    pub fn on_child_exit(&mut self) {
        self.agent_exited();
    }

    /// 现在该显示什么；没有 agent 或没有状态时是 `None`。
    pub fn status(&self) -> Option<Status> {
        let signal = self.chosen()?;
        Some(Status {
            agent: self.agent.clone(),
            state: signal.state.clone()?,
            since: signal.at,
            detail: signal.detail.clone(),
            bypass: self.bypass,
            session_id: self.session_id.clone(),
            name: self.name.clone(),
        })
    }

    fn chosen(&self) -> Option<&Signal> {
        let live = |source: Source| {
            self.signals[source as usize]
                .as_ref()
                .filter(|s| s.state.is_some())
        };
        let hook = live(Source::Hook);
        let osc = live(Source::Osc);
        match (hook, osc) {
            (None, None) => live(Source::Process),
            (Some(s), None) | (None, Some(s)) => Some(s),
            // 两路都有：OSC 明显更新时用 OSC，否则用 hook。
            (Some(h), Some(o)) => Some(if o.at > h.at + CONFLICT_WINDOW { o } else { h }),
        }
    }

    fn set(
        &mut self,
        source: Source,
        state: Option<AgentState>,
        detail: Option<String>,
        now: Instant,
    ) {
        self.signals[source as usize] = Some(Signal {
            source,
            state,
            at: now,
            detail,
        });
    }

    fn is_nested(
        &self,
        agent_pid: Option<u32>,
        session_id: Option<&str>,
        session_start: bool,
    ) -> bool {
        let other_pid = matches!((self.pid, agent_pid), (Some(a), Some(b)) if a != b);
        let other_session = !session_start
            && matches!((self.session_id.as_deref(), session_id), (Some(a), Some(b)) if a != b);
        other_pid || other_session
    }

    /// agent 不在了：working、blocked、idle 不再成立，done 和 error 留着给用户看。
    fn agent_exited(&mut self) {
        self.pid = None;
        self.bypass = false;
        for signal in self.signals.iter_mut().flatten() {
            if matches!(
                signal.state,
                Some(AgentState::Working | AgentState::Blocked(_) | AgentState::Idle)
            ) {
                signal.state = None;
            }
        }
        if self.signals.iter().flatten().all(|s| s.state.is_none()) {
            self.agent = None;
            self.session_id = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::BlockedReason;

    fn hook(event: &str, payload: serde_json::Value) -> HookOutcome {
        crate::hooks::interpret(&AgentKind::Claude, event, &payload)
    }

    fn osc(state: Option<AgentState>) -> OscOutcome {
        OscOutcome {
            state,
            agent: Some(AgentKind::Claude),
            detail: None,
        }
    }

    fn state(agent: &PaneAgent) -> Option<AgentState> {
        agent.status().map(|s| s.state)
    }

    #[test]
    fn hook_lifecycle() {
        let t0 = Instant::now();
        let mut a = PaneAgent::default();
        a.on_hook(
            AgentKind::Claude,
            hook("SessionStart", json!({"session_id": "s"})),
            Some(10),
            t0,
        );
        assert_eq!(state(&a), Some(AgentState::Idle));
        a.on_hook(
            AgentKind::Claude,
            hook("UserPromptSubmit", json!({"session_id": "s"})),
            Some(10),
            t0,
        );
        assert_eq!(state(&a), Some(AgentState::Working));
        a.on_hook(
            AgentKind::Claude,
            hook("PermissionRequest", json!({"session_id": "s"})),
            Some(10),
            t0,
        );
        assert_eq!(
            state(&a),
            Some(AgentState::Blocked(Some(BlockedReason::Permission)))
        );
        a.on_hook(
            AgentKind::Claude,
            hook("Stop", json!({"session_id": "s"})),
            Some(10),
            t0,
        );
        assert_eq!(state(&a), Some(AgentState::Done));
        assert_eq!(a.status().unwrap().session_id.as_deref(), Some("s"));
        a.on_hook(
            AgentKind::Claude,
            hook("SessionEnd", json!({"session_id": "s"})),
            Some(10),
            t0,
        );
        assert_eq!(state(&a), None);
    }

    #[test]
    fn nested_claude_p_hooks_are_ignored() {
        let t0 = Instant::now();
        let mut a = PaneAgent::default();
        a.on_hook(
            AgentKind::Claude,
            hook("UserPromptSubmit", json!({"session_id": "main"})),
            Some(10),
            t0,
        );
        // 子进程 `claude -p` 在同一个 pane 里跑完，发了 Stop：pid 不同，忽略。
        assert!(!a.on_hook(
            AgentKind::Claude,
            hook("Stop", json!({"session_id": "child"})),
            Some(11),
            t0
        ));
        // pid 不知道、但 session id 对不上的也忽略。
        assert!(!a.on_hook(
            AgentKind::Claude,
            hook("Stop", json!({"session_id": "child"})),
            None,
            t0
        ));
        assert_eq!(state(&a), Some(AgentState::Working));
        // 同一个 agent 的新会话（/clear 之后 SessionStart 带新 id）照常换绑。
        assert!(a.on_hook(
            AgentKind::Claude,
            hook("SessionStart", json!({"session_id": "next"})),
            Some(10),
            t0
        ));
        assert_eq!(a.status().unwrap().session_id.as_deref(), Some("next"));
    }

    #[test]
    fn newer_osc_overrides_stale_hook_but_not_within_the_window() {
        let t0 = Instant::now();
        let mut a = PaneAgent::default();
        a.on_hook(
            AgentKind::Claude,
            hook("UserPromptSubmit", json!({})),
            Some(10),
            t0,
        );
        // 几乎同时到的 OSC 说 idle：以 hook 为准。
        a.on_osc(osc(Some(AgentState::Idle)), t0 + Duration::from_millis(300));
        assert_eq!(state(&a), Some(AgentState::Working));
        // 用户按 Esc 中断：Claude 没有对应的 hook，只发 OSC idle，过了窗口以后它生效。
        a.on_osc(osc(Some(AgentState::Idle)), t0 + Duration::from_secs(5));
        assert_eq!(state(&a), Some(AgentState::Idle));
    }

    #[test]
    fn osc_alone_drives_state_and_carries_the_message() {
        let t0 = Instant::now();
        let mut a = PaneAgent::default();
        a.on_osc(
            OscOutcome {
                state: Some(AgentState::Blocked(Some(BlockedReason::Permission))),
                agent: Some(AgentKind::Claude),
                detail: Some("approve Bash: ls".into()),
            },
            t0,
        );
        let s = a.status().unwrap();
        assert_eq!(s.agent, Some(AgentKind::Claude));
        assert_eq!(s.detail.as_deref(), Some("approve Bash: ls"));
        // state=clear：没有状态了。
        a.on_osc(osc(None), t0);
        assert_eq!(state(&a), None);
    }

    #[test]
    fn process_signals_only_fill_in_when_nothing_better_exists() {
        let t0 = Instant::now();
        let detected = DetectedAgent {
            kind: AgentKind::Claude,
            pid: 10,
            version: None,
            bypass: true,
        };
        let busy = ClaudeSession {
            session_id: Some("s".into()),
            name: Some("my-app".into()),
            cwd: None,
            state: Some(AgentState::Working),
        };
        let mut a = PaneAgent::default();
        a.on_detected(Some(detected.clone()), Some(busy), t0);
        let s = a.status().unwrap();
        assert_eq!(
            (s.state, s.bypass, s.name.as_deref()),
            (AgentState::Working, true, Some("my-app"))
        );
        // 有了 OSC 以后，会话文件说的 idle 不再覆盖它。
        a.on_osc(osc(Some(AgentState::Blocked(None))), t0);
        let idle = ClaudeSession {
            state: Some(AgentState::Idle),
            ..Default::default()
        };
        a.on_detected(Some(detected), Some(idle), t0 + Duration::from_secs(10));
        assert_eq!(state(&a), Some(AgentState::Blocked(None)));
    }

    #[test]
    fn exit_drops_working_and_blocked_but_keeps_done_and_error() {
        let t0 = Instant::now();
        let detected = DetectedAgent {
            kind: AgentKind::Codex,
            pid: 20,
            version: None,
            bypass: false,
        };
        let mut a = PaneAgent::default();
        a.on_detected(Some(detected.clone()), None, t0);
        a.on_osc(osc(Some(AgentState::Working)), t0);
        a.on_detected(None, None, t0);
        assert_eq!(state(&a), None, "working is gone with the agent");
        assert_eq!(a.status(), None);

        a.on_detected(Some(detected), None, t0);
        a.on_osc(osc(Some(AgentState::Done)), t0);
        a.on_prompt_start();
        assert_eq!(state(&a), Some(AgentState::Done), "done stays until seen");
    }

    #[test]
    fn a_new_agent_process_starts_fresh() {
        let t0 = Instant::now();
        let first = DetectedAgent {
            kind: AgentKind::Claude,
            pid: 10,
            version: None,
            bypass: false,
        };
        let second = DetectedAgent {
            pid: 30,
            ..first.clone()
        };
        let mut a = PaneAgent::default();
        a.on_detected(Some(first), None, t0);
        a.on_hook(
            AgentKind::Claude,
            hook("Stop", json!({"session_id": "old"})),
            Some(10),
            t0,
        );
        a.on_detected(Some(second), None, t0);
        assert_eq!(state(&a), None);
        // 新进程的 hook 不会被当成嵌套调用。
        assert!(a.on_hook(
            AgentKind::Claude,
            hook("UserPromptSubmit", json!({"session_id": "new"})),
            Some(30),
            t0
        ));
        assert_eq!(state(&a), Some(AgentState::Working));
    }
}
