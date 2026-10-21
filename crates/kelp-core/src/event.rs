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

/// OSC 7501 的一条记录。`msg` 和 `title` 已经做过 base64 解码和安全过滤。
#[derive(Clone, Debug, PartialEq, Eq)]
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
