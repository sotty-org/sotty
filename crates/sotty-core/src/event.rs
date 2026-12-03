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
        let Self {
            id,
            state,
            kind,
            progress,
            app,
            title,
            msg,
        } = self;
        f.debug_struct("ProgramStatus")
            .field("id", id)
            .field("state", state)
            .field("kind", kind)
            .field("progress", progress)
            .field("app", app)
            .field("title_bytes", &title.as_ref().map(String::len))
            .field("msg_bytes", &msg.as_ref().map(String::len))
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

/// Debug 手写，见下面。
#[derive(Clone, PartialEq, Eq)]
pub enum TermEvent {
    /// 有新内容需要重画。宿主自行合并，不必每个都 request_redraw。
    Damage,
    Title(String),
    IconTitle(String),
    /// BEL。sotty-vt 在同一次 advance 里连着的 BEL（中间没有别的事件）只发一个；alacritty 后端每个
    /// BEL 发一个。接收方对连着的两个 Bell 做的事一样，所以两个后端结果相同。
    Bell,
    /// OSC 7。
    Cwd(String),
    ProgramStatus(StatusChange),
    Progress(ProgressState),
    Notify {
        title: Option<String>,
        body: String,
        source: NotifySource,
        /// 不出声（OSC 99 的 `s=silent`）。OSC 9、777 恒为 false。
        silent: bool,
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

// 标题、目录、通知、剪贴板是程序写的，可能带路径、命令行、密码：只给字节数。每种都列出来，
// 加了带文字的事件，这里不改就编译不过。
impl std::fmt::Debug for TermEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Damage => f.write_str("Damage"),
            Self::Title(text) => write!(f, "Title(<{} bytes>)", text.len()),
            Self::IconTitle(text) => write!(f, "IconTitle(<{} bytes>)", text.len()),
            Self::Bell => f.write_str("Bell"),
            Self::Cwd(path) => write!(f, "Cwd(<{} bytes>)", path.len()),
            Self::ProgramStatus(change) => f.debug_tuple("ProgramStatus").field(change).finish(),
            Self::Progress(state) => f.debug_tuple("Progress").field(state).finish(),
            Self::Notify {
                title,
                body,
                source,
                silent,
            } => f
                .debug_struct("Notify")
                .field("title_bytes", &title.as_ref().map(String::len))
                .field("body_bytes", &body.len())
                .field("source", source)
                .field("silent", silent)
                .finish(),
            Self::ClipboardStore { kind, data } => f
                .debug_struct("ClipboardStore")
                .field("kind", kind)
                .field("bytes", &data.len())
                .finish(),
            Self::ClipboardLoad { kind } => {
                f.debug_struct("ClipboardLoad").field("kind", kind).finish()
            }
            Self::PromptStart => f.write_str("PromptStart"),
            Self::CommandStart => f.write_str("CommandStart"),
            Self::CommandFinished { exit_code } => f
                .debug_struct("CommandFinished")
                .field("exit_code", exit_code)
                .finish(),
            Self::CursorShapeChanged => f.write_str("CursorShapeChanged"),
            Self::MouseModeChanged => f.write_str("MouseModeChanged"),
        }
    }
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

    #[test]
    fn term_event_debug_leaves_out_the_text() {
        let raw = "ssh me@secret-host ~/private";
        let n = raw.len();
        let cases = [
            (TermEvent::Title(raw.into()), format!("Title(<{n} bytes>)")),
            (
                TermEvent::IconTitle(raw.into()),
                format!("IconTitle(<{n} bytes>)"),
            ),
            (TermEvent::Cwd(raw.into()), format!("Cwd(<{n} bytes>)")),
            (
                TermEvent::Notify {
                    title: Some(raw.into()),
                    body: raw.into(),
                    source: NotifySource::Osc9,
                    silent: true,
                },
                format!(
                    "Notify {{ title_bytes: Some({n}), body_bytes: {n}, source: Osc9, silent: true }}"
                ),
            ),
            (
                TermEvent::ClipboardStore {
                    kind: ClipboardKind::Clipboard,
                    data: raw.as_bytes().to_vec(),
                },
                format!("ClipboardStore {{ kind: Clipboard, bytes: {n} }}"),
            ),
            (
                TermEvent::CommandFinished { exit_code: Some(2) },
                "CommandFinished { exit_code: Some(2) }".to_owned(),
            ),
            (
                TermEvent::Progress(ProgressState::Set(30)),
                "Progress(Set(30))".to_owned(),
            ),
            (TermEvent::Bell, "Bell".to_owned()),
        ];
        for (event, want) in cases {
            let shown = format!("{event:?}");
            assert!(!shown.contains("secret"), "{shown}");
            assert_eq!(shown, want);
        }
    }
}
