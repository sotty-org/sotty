//! 进程内远程会话接口的值类型。连接必须先由未来的传输层认证；这里不监听网络。
//! 句柄仅在本 Session 有效，不是认证凭据。输入与尺寸共享序号，不逐操作等待写入。

use crate::pane_tree::PaneId;
use crate::tabs::TabId;
use kelp_core::{GridSize, KeyEvent};
use kelp_term::input::{InputAuthority, InputReceipt};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

pub const LEASE_TIME: Duration = Duration::from_secs(10);
pub const MAX_INPUT_BYTES: usize = 16 * 1024;
const RESULT_WINDOW: usize = 64;
pub(crate) const MAX_CONNECTIONS: usize = 16;
pub(crate) const MAX_VIEWS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Connection(pub(crate) u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct View(pub(crate) u64);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease(pub(crate) u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    MissingConnection,
    MissingView,
    MissingTerminal,
    Unsupported,
    Busy,
    StaleLease,
    OutOfOrder,
    UnknownOutcome,
    Limit,
    InvalidGeometry,
    InvalidInput,
    Closed,
}

/// 设备名仅用于展示，身份认证由调用者完成。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    Local,
    Remote { device: String, connected: bool },
    Unowned,
}

#[derive(Clone)]
pub struct TerminalInfo {
    pub terminal: PaneId,
    pub tab: TabId,
    pub title: String,
    pub cwd: Option<std::path::PathBuf>,
    /// 内核已经生效的尺寸，尚未执行的排队 resize 不计入。
    pub size: GridSize,
    pub owner: Owner,
    pub exited: bool,
}

/// 文本是 IME commit；粘贴另走 bracketed-paste 编码。输入内容不实现 Debug。
pub enum Operation<'a> {
    Key(&'a KeyEvent),
    /// 完整一次按键；网络薄客户端不用维护物理按下状态。
    Tap(&'a KeyEvent),
    Text(&'a str),
    Paste(&'a str),
    Resize(GridSize),
    Focus(bool),
}

#[derive(Default)]
pub(crate) struct Host {
    pub connections: HashMap<Connection, String>,
    pub views: HashMap<View, (Connection, PaneId)>,
    pub controlled: HashSet<PaneId>,
    pub instance: Option<RemoteControl>,
    pub instance_unowned: bool,
}

/// 进程内不复用编号，其他 Session/旧连接的句柄不能碰巧指向新对象。
pub(crate) fn id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_update(
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
        |n| n.checked_add(1),
    )
    .expect("remote handle space exhausted")
}

pub(crate) struct RemoteControl {
    pub connection: Connection,
    pub lease: Lease,
    pub device: String,
    pub connected: bool,
    pub deadline: Instant,
    pub sequence: u64,
    pub pressed: Vec<KeyEvent>,
    pub focused: bool,
    results: VecDeque<(u64, Result<InputReceipt, Error>)>,
}

impl RemoteControl {
    pub fn new(connection: Connection, device: String, now: Instant) -> Self {
        Self {
            connection,
            lease: Lease(id()),
            device,
            connected: true,
            deadline: now + LEASE_TIME,
            sequence: 0,
            pressed: Vec::new(),
            focused: false,
            results: VecDeque::new(),
        }
    }

    pub fn previous(&self, seq: u64) -> Result<InputReceipt, Error> {
        self.results
            .iter()
            .find(|(n, _)| *n == seq)
            .map(|(_, result)| result.clone())
            .unwrap_or(Err(Error::UnknownOutcome))
    }

    pub fn record(&mut self, seq: u64, result: Result<InputReceipt, Error>) {
        self.sequence = seq;
        if self.results.len() == RESULT_WINDOW {
            self.results.pop_front();
        }
        self.results.push_back((seq, result));
    }
}

pub(crate) struct Control {
    pub authority: InputAuthority,
    pub local: bool,
    pub remote: Option<RemoteControl>,
    pub local_size: GridSize,
    /// 手机改过这个终端的尺寸：现在控制它的设备的名字（改尺寸的那台，换一台设备接管时换成新的）。
    /// 本地收回以前一直留着（断开、无人控制时终端仍是手机的尺寸）；没改过的终端跟着桌面的布局变
    /// 尺寸（[`crate::pane::Pane::resize`]）。
    pub sized_by: Option<String>,
}

impl Control {
    pub fn new(size: GridSize) -> Self {
        Self {
            authority: InputAuthority::new(usize::MAX),
            local: true,
            remote: None,
            local_size: size,
            sized_by: None,
        }
    }
    pub fn owner(&self) -> Owner {
        if self.local {
            Owner::Local
        } else if let Some(r) = &self.remote {
            Owner::Remote {
                device: r.device.clone(),
                connected: r.connected,
            }
        } else {
            Owner::Unowned
        }
    }
}
