//! sotty-agents：认出每个 pane 里跑的是哪个 agent、它现在在干什么（设计草案 §6.3–§6.8，
//! 调研 `agent-cli-integration.md` §4、§6.5–§6.8，录制结论 `recordings-2026-10-20.md`）。
//!
//! 三路信号，各自翻译成 [`Signal`]，再由每个 pane 一个的 [`PaneAgent`] 融合：
//! - hook 上报（[`hooks`]）：信息最全，但要装 hook，Esc 中断这类转换会漏；
//! - OSC 7501（[`osc`]）：两个 CLI 自己发，不用装；
//! - 进程树和 Claude 的会话文件（[`process`]、[`sessions_file`]）：只说明"有没有 agent、是谁"，
//!   状态只有粗略的 busy/idle。
//!
//! 这个 crate 不碰窗口、线程和时钟（时间由调用方传入），方便确定性地测试。

pub mod hooks;
pub mod osc;
pub mod process;
pub mod prompt;
pub mod resume;
pub mod sessions_file;
pub mod transcript;
mod tracker;

pub use tracker::{PaneAgent, Status};

use std::time::Instant;

/// 是哪个 agent。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AgentKind {
    Claude,
    Codex,
    Agy,
    /// 别的 CLI 通过 OSC 7501 报了 `app=…`。
    Other(String),
}

impl AgentKind {
    /// OSC 7501 的 `app` 字段：Claude Code 报 `claude-code`（不是 `claude`），Codex 报 `codex`，
    /// Antigravity CLI 报 `antigravity` / `antigravity-cli` / `agy`。
    /// hook 上报的 `--agent` 参数是 `claude` / `codex` / `agy`，也认。
    pub fn from_app(app: &str) -> AgentKind {
        match app {
            "claude-code" | "claude" => AgentKind::Claude,
            "codex" => AgentKind::Codex,
            "antigravity" | "antigravity-cli" | "agy" => AgentKind::Agy,
            other => AgentKind::Other(other.to_owned()),
        }
    }

    /// 给人和脚本看的名字；别的 CLI 是它报的 app 名，没清理过。
    pub fn name(&self) -> &str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Agy => "agy",
            AgentKind::Other(app) => app,
        }
    }
}

/// 等待用户处理的原因。Codex 的 blocked 不带原因，是 `None`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockedReason {
    Permission,
    Question,
    Auth,
}

/// agent 当前的状态（设计草案 §6.8 的状态机）。
#[derive(Clone, PartialEq, Eq)]
pub enum AgentState {
    Idle,
    Working,
    Blocked(Option<BlockedReason>),
    /// 一轮做完了。未读与否由 app 决定。
    Done,
    /// 出错结束，可能带原因（比如 `rate_limit`）。
    Error(Option<String>),
}

// 原因可能是 `sotty agent report` 的 msg 原文：只给字节数。
impl std::fmt::Debug for AgentState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Idle => f.write_str("Idle"),
            Self::Working => f.write_str("Working"),
            Self::Blocked(reason) => f.debug_tuple("Blocked").field(reason).finish(),
            Self::Done => f.write_str("Done"),
            Self::Error(None) => f.write_str("Error(None)"),
            Self::Error(Some(reason)) => write!(f, "Error(<{} bytes>)", reason.len()),
        }
    }
}

impl AgentState {
    /// OSC 7501 里的状态名。
    pub fn name(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked(_) => "blocked",
            Self::Done => "done",
            Self::Error(_) => "error",
        }
    }
}

/// 信号来源，按可信度从高到低排列。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// 进程表和 Claude 的会话文件：只能粗略说 busy/idle。
    Process = 0,
    /// OSC 7501。
    Osc = 1,
    /// hook 上报和 `sotty agent report`。
    Hook = 2,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Self::Process => "process",
            Self::Osc => "osc",
            Self::Hook => "hook",
        }
    }
}

/// 一路信号说的一件事。
#[derive(Clone, PartialEq, Eq)]
pub struct Signal {
    pub source: Source,
    /// `None` 表示这一路不再有状态（OSC 的 `state=clear`、会话结束）。
    pub state: Option<AgentState>,
    pub at: Instant,
    /// 给人看的补充说明，比如 Claude 7501 的 msg（"approve Bash: …"）。显示前 app 要清理。
    pub detail: Option<String>,
}

// 说明可能带路径、命令行：只给字节数。
impl std::fmt::Debug for Signal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            source,
            state,
            at,
            detail,
        } = self;
        f.debug_struct("Signal")
            .field("source", source)
            .field("state", state)
            .field("at", at)
            .field("detail_bytes", &detail.as_ref().map(String::len))
            .finish()
    }
}
