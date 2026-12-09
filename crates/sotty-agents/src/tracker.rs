//! 每个 pane 一份的融合状态（设计草案 §6.8）。
//!
//! 规则：
//! - hook 和 OSC 7501 之间以**最近**的为准，这样 Claude 被 Esc 中断后（没有 hook，只有
//!   OSC 的 idle）能回到空闲。OSC 紧跟在 hook 后面（[`CONFLICT_WINDOW`] 之内）到达时，先显示
//!   hook 的，窗口过去以后 OSC 才生效，所以 [`PaneAgent::status`] 要传入当前时间，调用方在
//!   [`PaneAgent::next_change`] 那一刻重画。
//! - 一轮结束：hook 说 done 或 error，之后的 OSC idle/done/error 说的是同一件事，不覆盖它
//!   （否则 done 的未读提醒和 error 的原因会丢）。
//! - 进程表和会话文件只说 busy/idle，只在这个会话还没有任何 hook 或 OSC 信号时才用。
//! - agent 退出、shell 重新显示提示符（OSC 133;A）时，丢掉 working、blocked 和 idle，保留 done
//!   和 error（OSC 7501 规范的要求）。
//! - 同一个 pane 里嵌套的 `claude -p` 也会触发 hook（Otty 踩过的坑）：pid 或 session id 和
//!   已经绑定的对不上，就当作嵌套调用忽略掉，免得短命的子会话覆盖真正的那个。

use std::time::{Duration, Instant};

use crate::hooks::HookOutcome;
use crate::osc::OscOutcome;
use crate::process::DetectedAgent;
use crate::resume::{Agent, Resume};
use crate::sessions_file::ClaudeSession;
use crate::{AgentKind, AgentState, Signal, Source};

/// OSC 在 hook 之后这么久之内到达时，算同一次状态变化，先以可信度高的 hook 为准。
pub const CONFLICT_WINDOW: Duration = Duration::from_secs(1);
/// 等 agent 的会话最多补探测这么多次（每次隔一个探测间隔，约 1 秒）。
pub const MAX_SESSION_PROBES: u8 = 30;

/// tab 上要显示的东西。
#[derive(Clone, PartialEq, Eq)]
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

// 说明可能带路径、命令行，会话名可能是用户写的：都只给字节数。
impl std::fmt::Debug for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            agent,
            state,
            since,
            detail,
            bypass,
            session_id,
            name,
        } = self;
        f.debug_struct("Status")
            .field("agent", agent)
            .field("state", state)
            .field("since", since)
            .field("detail_bytes", &detail.as_ref().map(String::len))
            .field("bypass", bypass)
            .field("session_id", session_id)
            .field("name_bytes", &name.as_ref().map(String::len))
            .finish()
    }
}

#[derive(Clone, Default)]
pub struct PaneAgent {
    agent: Option<AgentKind>,
    pid: Option<u32>,
    session_id: Option<String>,
    name: Option<String>,
    bypass: bool,
    /// 恢复会话时怎么把它接回来（[`PaneAgent::resume`]）。
    resume: Option<Resume>,
    /// 连着几次探测到能接回的 agent，却还不知道它的会话（[`PaneAgent::awaits_session`]）。
    unresolved: u8,
    /// 按 [`Source`] 的值下标，每路最近的一条。
    signals: [Option<Signal>; 3],
}

// 会话名只给字节数，理由同 [`Status`]。
impl std::fmt::Debug for PaneAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            agent,
            pid,
            session_id,
            name,
            bypass,
            resume,
            unresolved,
            signals,
        } = self;
        f.debug_struct("PaneAgent")
            .field("agent", agent)
            .field("pid", pid)
            .field("session_id", session_id)
            .field("name_bytes", &name.as_ref().map(String::len))
            .field("bypass", bypass)
            .field("resume", resume)
            .field("unresolved", unresolved)
            .field("signals", signals)
            .finish()
    }
}

impl PaneAgent {
    /// hook 上报（`sotty agent event`）。返回这条事件有没有被采纳。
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

    /// `sotty agent report --state …`：和 hook 同样可信。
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
        self.bypass = detected.bypass;
        // 接回哪个会话按 agent 自己现在报的来：Claude 的会话文件、Codex 的 rollout 文件、agy 的
        // presence 锁文件，中途 /clear、/resume 换了会话也跟得上；都没有时用 hook 报的。Codex 例外：
        // 0.172 起探测到的是它启动时建的会话（[`crate::process::CodexLaunches`]），/new 以后还是那个，
        // hook 报的（SessionStart 时换绑）排在它前面。
        let hook = self.session_id.clone();
        let current = session.as_ref().and_then(|s| s.session_id.clone()).or(
            if detected.kind == AgentKind::Codex {
                hook.or(detected.session)
            } else {
                detected.session.or(hook)
            },
        );
        let resumable = Agent::from_kind(&detected.kind)
            .zip(detected.resume_args)
            .zip(detected.cwd);
        self.unresolved = if resumable.is_some() && current.is_none() {
            self.unresolved.saturating_add(1)
        } else {
            0
        };
        self.resume = resumable
            .zip(current)
            .map(|(((agent, args), cwd), session)| Resume {
                agent,
                session,
                args,
                cwd,
            })
            .filter(Resume::valid);
        self.agent = Some(detected.kind);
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

    /// 前台的 agent 带着绕过权限确认的参数启动（只看进程探测到的 argv）。和状态无关：
    /// 还没有任何状态信号时也成立，agent 退出时清掉。
    pub fn bypass(&self) -> bool {
        self.bypass
    }

    /// 前台的交互 agent 会话，恢复时据此接回来；agent 退出时清掉。
    pub fn resume(&self) -> Option<&Resume> {
        self.resume.as_ref()
    }

    /// 探测到了能接回的 agent，还不知道它的会话：Codex 启动约 3 秒后才打开会话文件，Claude 的
    /// 会话文件也可能晚到，之后没有输出就不会再探测。这时调用方隔一个间隔再探测，最多
    /// [`MAX_SESSION_PROBES`] 次，不一直轮询。
    pub fn awaits_session(&self) -> bool {
        (1..=MAX_SESSION_PROBES).contains(&self.unresolved)
    }

    /// `now` 时该显示什么；没有 agent 或没有状态时是 `None`。
    pub fn status(&self, now: Instant) -> Option<Status> {
        let signal = self.chosen(now)?;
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

    /// 认出来的 agent（进程探测、hook 或 OSC 7501 的 `app`），还没有任何状态时也有。
    pub fn agent(&self) -> Option<&AgentKind> {
        self.agent.as_ref()
    }

    /// `now` 时 [`status`](Self::status) 取自哪一路。
    pub fn source(&self, now: Instant) -> Option<Source> {
        self.chosen(now).map(|s| s.source)
    }

    /// 不来新信号、只是时间往前走，[`status`](Self::status) 的结果也会变的那个时刻：
    /// 紧跟在 hook 后面的 OSC 在窗口结束时生效。调用方到时重画。
    pub fn next_change(&self, now: Instant) -> Option<Instant> {
        let (hook, osc) = (self.live(Source::Hook)?, self.live(Source::Osc)?);
        let at = hook.at + CONFLICT_WINDOW;
        (osc.at > hook.at && !same_turn_end(hook, osc) && at > now).then_some(at)
    }

    fn live(&self, source: Source) -> Option<&Signal> {
        self.signals[source as usize]
            .as_ref()
            .filter(|s| s.state.is_some())
    }

    fn chosen(&self, now: Instant) -> Option<&Signal> {
        match (self.live(Source::Hook), self.live(Source::Osc)) {
            (None, None) => self.live(Source::Process),
            (Some(s), None) | (None, Some(s)) => Some(s),
            // 两路都有：OSC 更新、并且 hook 之后的窗口已经过去，才用 OSC。
            (Some(h), Some(o)) => Some(
                if o.at > h.at && !same_turn_end(h, o) && now >= h.at + CONFLICT_WINDOW {
                    o
                } else {
                    h
                },
            ),
        }
    }

    fn set(
        &mut self,
        source: Source,
        state: Option<AgentState>,
        detail: Option<String>,
        now: Instant,
    ) {
        // 同一路 done 之后又是 done，说的是同一轮的结束（Claude 只剩后台 shell 时报的 done，
        // shell 跑完再报一次）：保留原来的时刻，看过的 done 不会变回未读。
        let slot = &mut self.signals[source as usize];
        let at = match slot {
            Some(old) if old.state == Some(AgentState::Done) && state == old.state => old.at,
            _ => now,
        };
        *slot = Some(Signal {
            source,
            state,
            at,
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
    /// session id 一定清掉：下一个 agent 是新会话，没配 SessionStart hook 时，留着旧 id
    /// 会让它的 hook 全被当成嵌套调用。
    fn agent_exited(&mut self) {
        self.pid = None;
        self.bypass = false;
        self.resume = None;
        self.unresolved = 0;
        self.session_id = None;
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
        }
    }
}

/// hook 已经说这一轮结束了（done、error），OSC 随后的 idle/done/error 说的是同一件事。
fn same_turn_end(hook: &Signal, osc: &Signal) -> bool {
    matches!(hook.state, Some(AgentState::Done | AgentState::Error(_)))
        && matches!(
            osc.state,
            Some(AgentState::Idle | AgentState::Done | AgentState::Error(_))
        )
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
            title: None,
        }
    }

    /// 不涉及时间窗口的测试：看很久以后的结果。
    fn state(agent: &PaneAgent) -> Option<AgentState> {
        state_at(agent, Instant::now() + Duration::from_secs(3600))
    }

    fn state_at(agent: &PaneAgent, now: Instant) -> Option<AgentState> {
        agent.status(now).map(|s| s.state)
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(3600)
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
        assert_eq!(a.status(later()).unwrap().session_id.as_deref(), Some("s"));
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
        assert_eq!(
            a.status(later()).unwrap().session_id.as_deref(),
            Some("next")
        );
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
        // 用户按 Esc 中断：Claude 没有对应的 hook，只发 OSC idle。
        a.on_osc(osc(Some(AgentState::Idle)), t0 + Duration::from_secs(5));
        assert_eq!(state(&a), Some(AgentState::Idle));
        assert_eq!(a.next_change(t0 + Duration::from_secs(5)), None);
    }

    /// 审查复现的 bug：hook 之后 1 s 内按 Esc，唯一的 OSC idle 落在窗口里。之前它被 hook
    /// 永远压住，tab 一直停在 working。现在窗口内先显示 hook 的，窗口一过 OSC 就生效。
    #[test]
    fn osc_inside_the_window_takes_effect_when_the_window_ends() {
        let t0 = Instant::now();
        for (event, before) in [
            ("UserPromptSubmit", AgentState::Working),
            (
                "PermissionRequest",
                AgentState::Blocked(Some(BlockedReason::Permission)),
            ),
        ] {
            let mut a = PaneAgent::default();
            a.on_hook(AgentKind::Claude, hook(event, json!({})), Some(10), t0);
            let esc = t0 + Duration::from_millis(400);
            a.on_osc(osc(Some(AgentState::Idle)), esc);
            assert_eq!(state_at(&a, esc), Some(before.clone()), "{event}");
            // app 在窗口结束时重画。
            let end = t0 + CONFLICT_WINDOW;
            assert_eq!(a.next_change(esc), Some(end), "{event}");
            assert_eq!(state_at(&a, end), Some(AgentState::Idle), "{event}");
            assert_eq!(
                state_at(&a, t0 + Duration::from_secs(60)),
                Some(AgentState::Idle),
                "{event}"
            );
            assert_eq!(a.next_change(end), None, "{event}");
        }
    }

    /// 同一轮的 done 报两次（只剩后台 shell 时一次，shell 跑完一次）：since 不变，已读的不会
    /// 变回未读。中间隔了 working 才是新的一轮。
    #[test]
    fn a_repeated_done_keeps_its_since() {
        let t0 = Instant::now();
        let mut a = PaneAgent::default();
        a.on_osc(osc(Some(AgentState::Done)), t0);
        a.on_osc(osc(Some(AgentState::Done)), t0 + Duration::from_secs(35));
        assert_eq!(a.status(t0).unwrap().since, t0);
        let t1 = t0 + Duration::from_secs(40);
        a.on_osc(osc(Some(AgentState::Working)), t1);
        a.on_osc(osc(Some(AgentState::Done)), t1 + Duration::from_secs(4));
        assert_eq!(a.status(t1).unwrap().since, t1 + Duration::from_secs(4));
    }

    /// 一轮结束时两路都会报：hook 的 Done 不被随后的 OSC idle/done 盖掉（done 的 since 不变，
    /// 已读判断才对）；hook 的 Error 也一样，原因留着。
    #[test]
    fn turn_end_from_both_sources_keeps_the_hook_result() {
        let t0 = Instant::now();
        for osc_state in [AgentState::Idle, AgentState::Done] {
            let mut a = PaneAgent::default();
            a.on_hook(AgentKind::Claude, hook("Stop", json!({})), Some(10), t0);
            a.on_osc(
                osc(Some(osc_state.clone())),
                t0 + Duration::from_millis(200),
            );
            let s = a.status(t0 + Duration::from_secs(60)).unwrap();
            assert_eq!((s.state, s.since), (AgentState::Done, t0), "{osc_state:?}");
            assert_eq!(a.next_change(t0), None);
        }
        let mut a = PaneAgent::default();
        a.on_hook(
            AgentKind::Claude,
            hook("StopFailure", json!({"error": "rate_limit"})),
            Some(10),
            t0,
        );
        a.on_osc(osc(Some(AgentState::Idle)), t0 + Duration::from_millis(200));
        assert_eq!(
            state(&a),
            Some(AgentState::Error(Some("rate_limit".into())))
        );
        // 但新的一轮开始（OSC working）照常生效。
        a.on_osc(osc(Some(AgentState::Working)), t0 + Duration::from_secs(5));
        assert_eq!(state(&a), Some(AgentState::Working));
    }

    /// Stop 时后台还有任务（hook 说 working），随后 OSC 说 done：过了窗口以 OSC 为准，
    /// 这一轮不会卡在 working。
    #[test]
    fn osc_done_after_a_stop_with_background_tasks_lands() {
        let t0 = Instant::now();
        let mut a = PaneAgent::default();
        a.on_hook(
            AgentKind::Claude,
            hook(
                "Stop",
                json!({"background_tasks": [{"type": "subagent", "status": "running"}]}),
            ),
            Some(10),
            t0,
        );
        assert_eq!(state_at(&a, t0), Some(AgentState::Working));
        a.on_osc(osc(Some(AgentState::Done)), t0 + Duration::from_millis(100));
        assert_eq!(state(&a), Some(AgentState::Done));
    }

    /// 上一个 agent 做完退出（done 留着），新起的 claude 没配 SessionStart hook，直接报了
    /// 别的事件：不能因为旧的 session id 还绑着就被当成嵌套调用丢掉。
    #[test]
    fn a_new_agent_without_session_start_is_not_taken_for_nested() {
        let t0 = Instant::now();
        let mut a = PaneAgent::default();
        a.on_hook(
            AgentKind::Claude,
            hook("Stop", json!({"session_id": "old"})),
            Some(10),
            t0,
        );
        a.on_prompt_start();
        assert_eq!(state(&a), Some(AgentState::Done), "done stays until seen");
        assert!(a.on_hook(
            AgentKind::Claude,
            hook("UserPromptSubmit", json!({"session_id": "new"})),
            Some(40),
            t0 + Duration::from_secs(5)
        ));
        assert_eq!(state(&a), Some(AgentState::Working));
        assert_eq!(
            a.status(later()).unwrap().session_id.as_deref(),
            Some("new")
        );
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
                title: None,
            },
            t0,
        );
        let s = a.status(later()).unwrap();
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
            resume_args: None,
            session: None,
            cwd: None,
        };
        let busy = ClaudeSession {
            session_id: Some("s".into()),
            name: Some("my-app".into()),
            cwd: None,
            state: Some(AgentState::Working),
        };
        let mut a = PaneAgent::default();
        // 只探测到进程、还没有任何状态：bypass 已经知道了。
        a.on_detected(Some(detected.clone()), None, t0);
        assert_eq!(a.status(later()), None);
        assert!(a.bypass());
        a.on_detected(Some(detected.clone()), Some(busy), t0);
        let s = a.status(later()).unwrap();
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
            resume_args: None,
            session: None,
            cwd: None,
        };
        let mut a = PaneAgent::default();
        a.on_detected(Some(detected.clone()), None, t0);
        a.on_osc(osc(Some(AgentState::Working)), t0);
        a.on_detected(None, None, t0);
        assert_eq!(state(&a), None, "working is gone with the agent");
        assert_eq!(a.status(later()), None);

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
            resume_args: None,
            session: None,
            cwd: None,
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

    /// 说明、会话名、出错原因可能带路径和命令行，Debug 里只有字节数。
    #[test]
    fn debug_leaves_out_details_and_names() {
        let t0 = Instant::now();
        let mut a = PaneAgent::default();
        let detected = DetectedAgent {
            kind: AgentKind::Claude,
            pid: 10,
            version: None,
            bypass: false,
            resume_args: None,
            session: None,
            cwd: None,
        };
        let session = ClaudeSession {
            session_id: Some("s-1".into()),
            name: Some("fix ~/secret-repo".into()),
            cwd: None,
            state: Some(AgentState::Working),
        };
        a.on_detected(Some(detected), Some(session), t0);
        a.on_osc(
            OscOutcome {
                state: Some(AgentState::Blocked(None)),
                agent: Some(AgentKind::Claude),
                detail: Some("approve Bash: cat ~/.ssh/id_ed25519".into()),
                title: None,
            },
            t0,
        );
        a.on_report(
            Some(AgentState::Error(Some("quota for ~/work".into()))),
            Some(10),
            t0,
        );
        let shown = format!("{a:?}");
        for raw in ["secret-repo", ".ssh", "~/work"] {
            assert!(!shown.contains(raw), "{raw} leaked: {shown}");
        }
        for want in [
            "name_bytes: Some(17)",
            "detail_bytes: Some(35)",
            "Error(<16 bytes>)",
            "s-1",
        ] {
            assert!(shown.contains(want), "{want} missing: {shown}");
        }

        let status = Status {
            agent: Some(AgentKind::Claude),
            state: AgentState::Error(Some("quota for ~/work".into())),
            since: t0,
            detail: Some("approve Bash: cat ~/.ssh/id_ed25519".into()),
            bypass: true,
            session_id: Some("s-1".into()),
            name: Some("fix ~/secret-repo".into()),
        };
        let shown = format!("{status:?}");
        for raw in ["secret-repo", ".ssh", "~/work"] {
            assert!(!shown.contains(raw), "{raw} leaked: {shown}");
        }
        for want in [
            "name_bytes: Some(17)",
            "detail_bytes: Some(35)",
            "Error(<16 bytes>)",
            "bypass: true",
            "s-1",
        ] {
            assert!(shown.contains(want), "{want} missing: {shown}");
        }
    }

    /// Codex 0.172 起探测到的是启动时建的会话：/new 以后 hook 报的新会话要排在它前面。
    #[test]
    fn codex_hook_session_beats_the_launch_session() {
        let t0 = Instant::now();
        let mut a = PaneAgent::default();
        let launch = "01a25022-ea61-72e2-8388-7ce85403ed23";
        let renewed = "01a25026-9c7f-70c2-8704-cb0cc0129483";
        let detected = DetectedAgent {
            kind: AgentKind::Codex,
            pid: 60,
            version: None,
            bypass: false,
            resume_args: Some(Vec::new()),
            session: Some(launch.into()),
            cwd: Some("/w".into()),
        };
        a.on_detected(Some(detected.clone()), None, t0);
        assert_eq!(a.resume().unwrap().session, launch);
        let start = crate::hooks::interpret(
            &AgentKind::Codex,
            "SessionStart",
            &json!({ "session_id": renewed }),
        );
        a.on_hook(AgentKind::Codex, start, Some(60), t0);
        a.on_detected(Some(detected), None, t0);
        assert_eq!(a.resume().unwrap().session, renewed);
    }

    #[test]
    fn agy_session_builds_and_updates_resume() {
        let t0 = Instant::now();
        let mut a = PaneAgent::default();
        let mut detected = DetectedAgent {
            kind: AgentKind::Agy,
            pid: 50,
            version: None,
            bypass: false,
            resume_args: Some(vec!["--model".into(), "gemini".into()]),
            session: None,
            cwd: Some("/w".into()),
        };
        // 刚启动还没开出锁文件：先记着等下一次补探测。
        a.on_detected(Some(detected.clone()), None, t0);
        assert!(a.resume().is_none());
        assert!(a.awaits_session());
        // 探测到锁文件后有了 resume，中途换了会话也跟着更新。
        let first = "a88e3c0e-b143-463b-b0fc-7ef0d74ca30c";
        detected.session = Some(first.into());
        a.on_detected(Some(detected.clone()), None, t0);
        assert!(!a.awaits_session());
        assert_eq!(
            a.resume().unwrap().command(std::path::Path::new("/w")),
            format!("agy --conversation {first} --model gemini")
        );
        let second = "5e91fac4-76a8-41af-8745-3676547685d8";
        detected.session = Some(second.into());
        a.on_detected(Some(detected), None, t0);
        assert_eq!(
            a.resume().unwrap().command(std::path::Path::new("/w")),
            format!("agy --conversation {second} --model gemini")
        );
    }
}
