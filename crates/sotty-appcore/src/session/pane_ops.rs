//! IPC 的 `pane`（`sotty send`、`screen`、`chat`、`interrupt`、`run`）：一个 pane 里的程序，通常是
//! agent，操作别的 pane。读哪个 pane 都行；写（`send`、`interrupt`）只写跑着 agent 的 pane，不写调用方
//! 自己，也不写用户正在打字、或者手机正控制着的 pane：往普通 shell 里敲命令的口子不开。
//! 粘贴后按回车和手机发消息走同一条路（[`Session::say`]）。

use super::remote_direct::{named_key, say_settle, send_ok};
use super::*;
use crate::remote::Error;
use crate::remote_direct::{Say, SayReply};
use serde_json::{Value, json};
use sotty_ipc::PaneCommand;

/// 一次 `pane` 请求：调用方 pane 的编号（token 已经校验过）、要做的事、回复给等着的 IPC 线程。
pub struct PaneRequest {
    pub(crate) caller: String,
    pub(crate) command: PaneCommand,
    pub(crate) reply: mpsc::Sender<Result<Value, String>>,
}

impl std::fmt::Debug for PaneRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PaneRequest")
            .field("command", &self.command)
            .finish()
    }
}

/// 用户最后一次在 pane 里打字以后，多久才往里写。
const TYPING_GRACE: Duration = Duration::from_secs(2);
/// agent 上次换状态以后用户打过字：多半是还没发出去的草稿，这么久之内不往里写。
const DRAFT_GRACE: Duration = Duration::from_secs(60);
/// `sotty run` 的新 shell 一直不报提示符（没有 shell integration）时，过这么久照样敲命令。
const STARTUP_DEADLINE: Duration = Duration::from_secs(5);
/// `sotty chat` 从会话记录末尾读多少字节、最多给几条。
const CHAT_BYTES: u64 = 1 << 20;
const MAX_CHAT_ENTRIES: usize = 200;

impl Session {
    pub(super) fn pane_request(&mut self, request: PaneRequest) {
        let PaneRequest {
            caller,
            command,
            reply,
        } = request;
        let now = Instant::now();
        let Some(caller) = self.pane_by_uuid(&caller) else {
            let _ = reply.send(Err("The calling pane is gone.".into()));
            return;
        };
        let target = match command.target().map(|t| self.pane_by_uuid(t).ok_or(t)) {
            Some(Ok(id)) => Some(id),
            Some(Err(t)) => {
                let _ = reply.send(Err(format!("No pane {}.", sotty_ipc::quoted(t))));
                return;
            }
            None => None,
        };
        let result = match (command, target) {
            (PaneCommand::Send { text, .. }, Some(target)) => {
                let checked = self.writable(caller, target, now).and_then(|()| {
                    sendable(&text)?;
                    self.accepts_message(target, now)
                });
                match checked {
                    Ok(()) => {
                        info!("send {caller:?} -> {target:?}, {} bytes", text.len());
                        // 回车按下以后才回复（[`Session::press_said`]）。
                        let reply = SayReply::Ipc(reply);
                        if let Err(error) = self.say(target, &text, reply, now) {
                            debug!("send to {target:?} failed: {error:?}");
                        }
                        return;
                    }
                    Err(error) => Err(error),
                }
            }
            (PaneCommand::Screen { .. }, Some(target)) => self
                .screen_text(target)
                .map(|text| json!({ "text": text }))
                .ok_or_else(|| "The pane has no screen to read.".into()),
            (PaneCommand::Chat { last, .. }, Some(target)) => self.chat_tail(target, last, now),
            (PaneCommand::Interrupt { .. }, Some(target)) => {
                self.writable(caller, target, now).map(|()| {
                    info!("interrupt {caller:?} -> {target:?}");
                    if let Some(pane) = self.panes.get(target) {
                        press(pane, "Escape");
                    }
                    json!({})
                })
            }
            (PaneCommand::Run { line, cwd }, _) => self.run_beside(caller, line, cwd),
            (_, None) => Err("No target pane.".into()),
        };
        let _ = reply.send(result);
    }

    /// 像在键盘上一样给 `terminal` 里的 agent 发一条消息：作为粘贴写进去，`say_settle` 以后再按
    /// 回车（[`Session::press_said`]），按完回复 `reply`。粘贴和回车分两次写：同一次写进去时 agent
    /// 可能把回车当成粘贴的一部分，消息留在输入框里没发。
    pub(super) fn say(
        &mut self,
        terminal: PaneId,
        text: &str,
        reply: SayReply,
        now: Instant,
    ) -> Result<(), Error> {
        let pane = self.panes.get(terminal).ok_or(Error::MissingTerminal)?;
        let pending = self.direct.says.iter().any(|say| say.terminal == terminal.get());
        if !pane.control.local || pending {
            return Err(Error::Busy);
        }
        pane.paste(text);
        // 新版 Codex 认不出终端里是哪个会话：到它的记录里找这条消息（[`Session::match_codex_said`]）。
        if self.chat_agent(terminal, now) == Some(sotty_agents::AgentKind::Codex) {
            self.direct
                .codex_said
                .push((terminal.get(), text.to_owned(), std::time::SystemTime::now()));
            self.direct
                .codex_at
                .get_or_insert(now + Duration::from_secs(1));
        }
        self.direct.says.push(Say {
            at: now + say_settle(text),
            terminal: terminal.get(),
            reply,
        });
        Ok(())
    }

    /// 到点的回车按下去，回复发消息的一方（手机或 `sotty send`）。发的一方已经走了也照样按。
    pub(super) fn press_said(&mut self, now: Instant) {
        let (due, waiting): (Vec<Say>, Vec<Say>) = std::mem::take(&mut self.direct.says)
            .into_iter()
            .partition(|say| say.at <= now);
        self.direct.says = waiting;
        for say in due {
            let mut pane = self.panes.get_mut(PaneId::from_raw(say.terminal));
            if let Some(pane) = pane.as_deref_mut() {
                press(pane, "Enter");
                pane.said_at = Some(now);
            }
            let pressed = pane.is_some();
            match say.reply {
                SayReply::Phone { peer, id } => {
                    if let Some(peer) = self.direct.peers.get(&peer) {
                        let _ = send_ok(peer, id);
                    }
                }
                SayReply::Ipc(reply) => {
                    let _ = reply.send(if pressed {
                        Ok(json!({ "sent": true }))
                    } else {
                        Err("The pane closed before the message was sent.".into())
                    });
                }
            }
        }
    }

    /// `caller` 能不能往 `target` 里写；不能时是给人看的原因。
    fn writable(&self, caller: PaneId, target: PaneId, now: Instant) -> Result<(), String> {
        let pane = self.panes.get(target).ok_or("The pane is gone.")?;
        if target == caller {
            return Err("A pane cannot send to itself.".into());
        }
        if pane.exited.is_some() {
            return Err("The pane's process has exited.".into());
        }
        // agent 退出后 tracker 还留着它的 done：前台回到 shell 了就不算 agent pane。
        if pane.agent.agent().is_none() || !pane.is_running() {
            return Err("The pane is not running an agent; Sotty only types into agent panes.".into());
        }
        if !pane.control.local {
            return Err("A phone is controlling the pane.".into());
        }
        let changed = pane.agent.status(now).map(|s| s.since);
        let typing = pane.typed_at.is_some_and(|t| {
            now < t + TYPING_GRACE || (changed.is_some_and(|c| t > c) && now < t + DRAFT_GRACE)
        });
        if pane.composing || typing {
            return Err("Someone is typing in the pane; try again in a moment.".into());
        }
        Ok(())
    }

    /// 能不能现在给 `target` 发一条消息：agent 在等人回答时，粘贴和回车会落到菜单上替人选；
    /// 上一条的回车还没按时，两条会拼成一条。
    fn accepts_message(&self, target: PaneId, now: Instant) -> Result<(), String> {
        if matches!(self.shown_status(target, now), Some(TabStatus::Blocked(_))) {
            return Err(
                "The agent is waiting for a person to answer a prompt; Sotty does not type into it."
                    .into(),
            );
        }
        if self.direct.says.iter().any(|say| say.terminal == target.get()) {
            return Err(
                "Another message to the pane is still being sent; try again in a moment.".into(),
            );
        }
        Ok(())
    }

    /// agent 自己的会话记录里最后 `last` 条，格式和手机的聊天一样。
    fn chat_tail(&self, terminal: PaneId, last: usize, now: Instant) -> Result<Value, String> {
        use sotty_agents::transcript::{Tail, locate};
        let (kind, session) = self.chat_session(terminal, now).ok_or(
            "Sotty cannot read this pane's conversation (only Claude Code and Codex); use sotty screen.",
        )?;
        let path = self
            .home_dir()
            .and_then(|home| locate(&kind, &session, &home))
            .ok_or("The conversation has not been written yet.")?;
        let (_, entries) = Tail::open(&path, kind, last.clamp(1, MAX_CHAT_ENTRIES), CHAT_BYTES)
            .map_err(|e| format!("Could not read the conversation: {e}"))?;
        let entries: Vec<_> = entries
            .into_iter()
            .map(crate::remote_publish::wire_entry)
            .collect();
        Ok(json!({ "entries": entries }))
    }

    /// 在 `caller` 的 tab 右边开一个新 tab，不切过去；shell 第一次显示提示符时敲 `line`。
    fn run_beside(
        &mut self,
        caller: PaneId,
        line: String,
        cwd: Option<String>,
    ) -> Result<Value, String> {
        if line.trim().is_empty() || line.contains(['\n', '\r']) {
            return Err("The command must be one non-empty line.".into());
        }
        let cwd = cwd.map(PathBuf::from);
        if cwd.as_ref().is_some_and(|dir| !dir.is_absolute() || !dir.is_dir()) {
            return Err("The directory must be an absolute path to an existing folder.".into());
        }
        let tab = self.panes.tab_of(caller).ok_or("The calling pane is gone.")?;
        let win = self.windows.of_tab(tab).ok_or("The calling pane has no window.")?;
        let opened = self
            .open_tab_placed(win, TabPlace::Behind(tab), cwd)
            .ok_or("Sotty could not open a tab.")?;
        let pane = self
            .panes
            .focused_id(opened)
            .and_then(|id| self.panes.get_mut(id))
            .ok_or("Sotty could not open a tab.")?;
        info!("run from {caller:?} in a new tab, {} bytes", line.len());
        pane.startup_line = Some((line, Instant::now() + STARTUP_DEADLINE));
        Ok(json!({ "pane_id": pane.pane_id.clone() }))
    }

    /// `session.list` 里 agent 那一项补上状态的细节：tab 上显示的状态（和手机一样）、开始了多久、
    /// 是不是最近一次发消息以后才开始的，blocked 时画面上的菜单（只给 `reveal` 的调用方）。
    pub(super) fn describe_agent(
        &self,
        id: PaneId,
        agent: &mut sotty_ipc::SessionAgent,
        reveal: bool,
        now: Instant,
    ) {
        let Some(pane) = self.panes.get(id) else {
            return;
        };
        if let Some(shown) = self.shown_status(id, now) {
            agent.state = Some(state_name(shown).into());
        }
        let ms = |t: Instant| now.saturating_duration_since(t).as_millis() as u64;
        agent.said_ms = pane.said_at.map(ms);
        if let Some(status) = pane.agent.status(now) {
            agent.since_ms = Some(ms(status.since));
            agent.after_send = pane.said_at.is_some_and(|said| status.since > said);
        }
        if reveal && matches!(self.shown_status(id, now), Some(TabStatus::Blocked(_))) {
            agent.prompt = self
                .screen_prompt(id, now)
                .map(|menu| sotty_ipc::SessionPrompt {
                    question: menu.question.or(menu.title).unwrap_or_default(),
                    options: menu.options.into_iter().map(|c| c.label).collect(),
                });
        }
    }
}

fn state_name(status: TabStatus) -> &'static str {
    match status {
        TabStatus::Working => "working",
        TabStatus::Blocked(_) => "blocked",
        TabStatus::Done | TabStatus::DoneSeen => "done",
        TabStatus::Error => "error",
    }
}

fn sendable(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("The message is empty.".into());
    }
    if text.len() > sotty_ipc::MAX_SEND_BYTES {
        return Err(format!(
            "The message is longer than {} KB.",
            sotty_ipc::MAX_SEND_BYTES / 1024
        ));
    }
    Ok(())
}

/// 按一下再松开 `name`（[`named_key`] 认的键名）。
fn press(pane: &Pane, name: &str) {
    let mut key = named_key(name, 0).expect("a known key name");
    pane.key(&key);
    key.state = sotty_core::KeyState::Release;
    pane.key(&key);
}
