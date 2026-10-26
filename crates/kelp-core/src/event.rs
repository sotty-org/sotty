//! 内核产生、交给 app 的事件。内核持锁时只排队，宿主放锁后用 `TerminalCore::drain_events` 取走。

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClipboardKind {
    Clipboard,
    /// X11 / Wayland 的 primary selection。
    Primary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NotifySource {
    /// OSC 9（iTerm2 风格）。
    Osc9,
    /// OSC 777;notify。
    Osc777,
    /// OSC 99（kitty）。
    Osc99,
}

/// OSC 9;4 进度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressState {
    Clear,
    Set(u8),
    Error(Option<u8>),
    Indeterminate,
    Paused(Option<u8>),
}

/// OSC 7501 的状态取值。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentState {
    Idle,
    Working,
    Blocked,
    Done,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockedKind {
    Permission,
    Question,
    Auth,
}

/// OSC 7501 的一条记录。`msg` 和 `title` 已经做过 base64 解码和安全过滤。Debug 手写，
/// 见下面。
#[derive(Clone, PartialEq, Eq)]
pub struct ProgramStatus {
    /// 记录路径，例如 `""`（根）或 `"task/3"`，最多 8 层。
    pub id: String,
    pub state: AgentState,
    pub kind: Option<BlockedKind>,
    /// 0–100。
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

// title、msg 是程序写的，可能带路径、命令行：只给字节数。
impl std::fmt::Debug for ProgramStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProgramStatus")
            .field("id", &self.id)
            .field("state", &self.state)
            .field("kind", &self.kind)
            .field("progress", &self.progress)
            .field("app", &self.app)
            .field("title_bytes", &self.title.as_ref().map(String::len))
            .field("msg_bytes", &self.msg.as_ref().map(String::len))
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusChange {
    Set(ProgramStatus),
    Removed {
        id: String,
    },
    /// RIS、子进程退出等导致整棵记录树被清空。
    Cleared,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TermEvent {
    /// 有新内容需要重画。宿主自行合并，不必每个都 request_redraw。
    Damage,
    Title(String),
    IconTitle(String),
    Bell,
    /// OSC 7。
    Cwd(String),
    ProgramStatus(StatusChange),
    Progress(ProgressState),
    Notify {
        title: Option<String>,
        body: String,
        source: NotifySource,
    },
    /// OSC 52 写入。是否放行由 app 按 `ClipboardPolicy` 决定。
    ClipboardStore {
        kind: ClipboardKind,
        data: Vec<u8>,
    },
    /// OSC 52 读取。app 授权后调用 `TerminalCore::reply_clipboard`。
    ClipboardLoad {
        kind: ClipboardKind,
    },
    /// OSC 133;A 或 133;N。
    PromptStart,
    /// OSC 133;C。
    CommandStart,
    /// OSC 133;D。
    CommandFinished {
        exit_code: Option<i32>,
    },
    CursorShapeChanged,
    /// 鼠标上报模式变了，app 据此切换光标图标、决定鼠标事件交给谁。
    MouseModeChanged,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_status_debug_leaves_out_title_and_msg() {
        let status = ProgramStatus {
            id: "task/3".to_owned(),
            state: AgentState::Blocked,
            kind: Some(BlockedKind::Permission),
            progress: Some(40),
            app: Some("claude-code".to_owned()),
            title: Some("deploy ~/secret".to_owned()),
            msg: Some("approve Bash: cat ~/.ssh/id_ed25519".to_owned()),
        };
        // 套在事件里打印也一样。
        let shown = format!("{:?}", TermEvent::ProgramStatus(StatusChange::Set(status)));
        assert!(!shown.contains("secret"), "{shown}");
        assert!(!shown.contains("id_ed25519"), "{shown}");
        assert!(shown.contains("title_bytes: Some(15)"), "{shown}");
        assert!(shown.contains("msg_bytes: Some(35)"), "{shown}");
        for kept in ["task/3", "Blocked", "Permission", "Some(40)", "claude-code"] {
            assert!(shown.contains(kept), "{kept} missing: {shown}");
        }
    }
}
