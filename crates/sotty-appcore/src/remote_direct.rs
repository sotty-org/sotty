//! TLS线程与主线程之间只传有界消息；每个view的内容读取在独立worker完成。
use crate::main_queue::MainSender;
use crate::remote::{Connection, Lease, View};
use crate::remote_publish::Subscription;
use crate::session::MainMsg;
use sotty_remote::{Incoming, Responses, ServerHandle, Sink, wire};
use sotty_term::input::InputReceipt;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Instant;

pub(crate) enum Event {
    Connected(u64, String, Responses),
    Request(Incoming),
    Disconnected(u64),
}
pub struct Message {
    pub(crate) instance: u64,
    pub(crate) event: Event,
}
impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteDirectMessage")
    }
}
type Cancel = Box<dyn Fn() + Send + Sync>;
#[derive(Clone, Default)]
pub(crate) struct Revocations(Arc<Mutex<HashMap<(u64, u64), Cancel>>>);
impl Revocations {
    pub fn add(&self, peer: u64, terminal: u64, cancel: Cancel, responses: &Responses) {
        let mut entries = self.0.lock().unwrap();
        if responses.is_closed() {
            cancel();
        } else {
            entries.insert((peer, terminal), cancel);
        }
    }
    pub fn disconnected(&self, peer: u64) {
        let mut entries = self.0.lock().unwrap();
        entries.retain(|(p, _), cancel| {
            if *p == peer {
                cancel();
                false
            } else {
                true
            }
        });
    }
    pub fn retain_terminals(&self, alive: &std::collections::HashSet<u64>) {
        self.0
            .lock()
            .unwrap()
            .retain(|(_, terminal), _| alive.contains(terminal));
    }
    pub fn remove(&self, peer: u64, terminal: u64) {
        self.0.lock().unwrap().remove(&(peer, terminal));
    }
    #[cfg(test)]
    pub fn contains(&self, peer: u64, terminal: u64) -> bool {
        self.0.lock().unwrap().contains_key(&(peer, terminal))
    }
}
pub(crate) struct Proxy {
    pub revocations: Revocations,
    pub instance: u64,
    pub sender: MainSender<MainMsg>,
}
impl Sink for Proxy {
    fn connected(&self, peer: u64, device: String, responses: Responses) -> bool {
        self.sender.send(MainMsg::RemoteDirect(Message {
            instance: self.instance,
            event: Event::Connected(peer, device, responses),
        }))
    }
    fn request(&self, incoming: Incoming) -> bool {
        self.sender.send(MainMsg::RemoteDirect(Message {
            instance: self.instance,
            event: Event::Request(incoming),
        }))
    }
    fn disconnected(&self, peer: u64) {
        self.revocations.disconnected(peer);
        self.sender.send(MainMsg::RemoteDirect(Message {
            instance: self.instance,
            event: Event::Disconnected(peer),
        }));
    }
}
#[derive(Default)]
pub(crate) struct Direct {
    pub revocations: Revocations,
    pub server: Option<ServerHandle>,
    pub instance: u64,
    pub peers: HashMap<u64, Peer>,
    pub catalog_at: Option<Instant>,
    pub fonts: crate::remote_fonts::Fonts,
    /// 每个终端的副本日志占用（[`crate::remote_publish::MirrorUse`]），按终端 id。
    pub mirrors: HashMap<u64, std::sync::Weak<crate::remote_publish::MirrorUse>>,
    /// 手机的 `say` 和 `sotty send` 粘贴完还没按的回车。放在这里而不是连接上：发的一方这时断了，
    /// 回车也照样按，消息不会留在输入框里。
    pub says: Vec<Say>,
    /// 发给 Codex 终端、还没在 Codex 的记录里找到的消息：终端、内容、发出的时间。
    pub codex_said: Vec<(u64, String, std::time::SystemTime)>,
    /// 下一次去 Codex 的记录里找 `codex_said` 的时间（没有手机连着时也找：`sotty chat` 要用）。
    pub codex_at: Option<Instant>,
    /// 按手机发的消息对上的 Codex 会话，按终端。新版 Codex 的记录由共享的后台进程打开，
    /// 从进程上认不出哪个终端是哪个会话。
    pub codex_sessions: HashMap<u64, String>,
    /// 列表上每个 agent 终端最后一条消息，按终端；只在有手机连着时跟着会话记录读。
    pub previews: HashMap<u64, Preview>,
}
/// 一条粘贴完、等着按回车的消息。
pub(crate) struct Say {
    pub at: Instant,
    pub terminal: u64,
    pub reply: SayReply,
}

/// 回车按下以后回谁。
pub(crate) enum SayReply {
    /// 手机：连接和请求 id。
    Phone { peer: u64, id: u64 },
    /// `sotty send`：IPC 线程在等。
    Ipc(mpsc::Sender<Result<serde_json::Value, String>>),
}

/// 跟着一个终端的会话记录读到哪了，和要显示的最后一条。
pub(crate) struct Preview {
    pub session: String,
    /// 记录还没写出来时为 None，过一会儿再找。
    pub tail: Option<(std::path::PathBuf, sotty_agents::transcript::Tail)>,
    /// 上次找记录的时间。
    pub checked: Option<Instant>,
    pub shown: Option<wire::Preview>,
}
/// 一次 catalog 的内容（control 另算）；推送时整体比较，变了才发。
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Catalog {
    pub terminals: Vec<wire::Terminal>,
    pub tabs: Vec<wire::Tab>,
    pub fonts: Vec<wire::Font>,
    pub folders: Vec<wire::Folder>,
    /// 和 `folders` 一一对应的目录。`new_tab` 只按这里找目录：客户端给的是 key，给不出路径；
    /// `folders[].path` 是给人看的（非 UTF-8 的路径经过替换）。
    pub folder_dirs: Vec<std::sync::Arc<std::path::Path>>,
    /// `folders` 的最后一项是主目录（它的 key 也可能是 `folder:<主目录>`）。
    pub home: bool,
}
pub(crate) struct Peer {
    pub id: u64,
    /// 手机给的设备名（hello 的 device）。面板上显示，不进日志。
    pub device: String,
    pub connection: Connection,
    pub responses: Responses,
    pub views: HashMap<u64, (View, u64, Subscription)>,
    pub lease: Option<Lease>,
    pub pending: Vec<(u64, InputReceipt)>,
    pub catalog_control: Option<wire::HostControl>,
    pub catalog: Catalog,
    /// 聊天 view，id 和 `views` 的分开编号（[`CHAT_VIEW`] 起）。
    pub chats: HashMap<u64, Chat>,
    pub next_chat: u64,
}
/// 一个聊天 view 在读哪个终端的哪个会话。会话记录还没写出来时（Claude Code 第一条消息之后才写）
/// 没有读的线程。
pub(crate) struct Chat {
    pub terminal: u64,
    pub session: String,
    pub reader: Option<Subscription>,
    /// 最后发给手机的菜单（`prompt`），变了才再发。
    pub prompt: Option<wire::Prompt>,
}
/// 聊天 view 的 id 从这里往上编，不和 Host 的 view 撞。
pub(crate) const CHAT_VIEW: u64 = 1 << 62;
impl Peer {
    pub fn new(id: u64, device: String, connection: Connection, responses: Responses) -> Self {
        Self {
            id,
            device,
            connection,
            responses,
            views: HashMap::new(),
            lease: None,
            pending: Vec::new(),
            catalog_control: None,
            catalog: Catalog::default(),
            chats: HashMap::new(),
            next_chat: CHAT_VIEW,
        }
    }
}

/// 本地CLI控制请求，Debug不包含配对结果。响应通道的Value可能有token，不写日志。
pub struct ShareRequest {
    pub action: sotty_ipc::RemoteShare,
    pub reply: mpsc::Sender<serde_json::Value>,
}
impl std::fmt::Debug for ShareRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RemoteShareRequest")
    }
}

pub(crate) fn proxy(
    instance: u64,
    sender: MainSender<MainMsg>,
    revocations: Revocations,
) -> Arc<dyn Sink> {
    Arc::new(Proxy {
        instance,
        sender,
        revocations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_unwatched_panes_releases_their_cancellation_handles() {
        let registry = Revocations::default();
        let held = Arc::new(());
        for id in 1..100 {
            let capture = held.clone();
            registry.0.lock().unwrap().insert(
                (1, id),
                Box::new(move || {
                    let _ = &capture;
                }),
            );
        }
        assert_eq!(Arc::strong_count(&held), 100);
        registry.retain_terminals(&[1].into_iter().collect());
        assert_eq!(Arc::strong_count(&held), 2);
        registry.retain_terminals(&Default::default());
        assert_eq!(Arc::strong_count(&held), 1);
    }
}
