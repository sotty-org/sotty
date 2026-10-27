//! TLS线程与主线程之间只传有界消息；每个view的内容读取在独立worker完成。
use crate::main_queue::MainSender;
use crate::remote::{Connection, Lease, View};
use crate::remote_publish::Subscription;
use crate::session::MainMsg;
use kelp_remote::{Incoming, Responses, ServerHandle, Sink, wire};
use kelp_term::input::InputReceipt;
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
    pub fn remove(&self, peer: u64, terminal: u64) {
        self.0.lock().unwrap().remove(&(peer, terminal));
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
}
pub(crate) struct Peer {
    pub id: u64,
    pub connection: Connection,
    pub responses: Responses,
    pub views: HashMap<u64, (View, u64, Subscription)>,
    pub leases: HashMap<u64, Lease>,
    pub pending: Vec<(u64, InputReceipt)>,
    pub acquiring: Vec<(u64, Lease, InputReceipt)>,
    pub catalog: Vec<wire::Terminal>,
}
impl Peer {
    pub fn new(id: u64, connection: Connection, responses: Responses) -> Self {
        Self {
            id,
            connection,
            responses,
            views: HashMap::new(),
            leases: HashMap::new(),
            pending: Vec::new(),
            acquiring: Vec::new(),
            catalog: Vec::new(),
        }
    }
}

/// 本地CLI控制请求，Debug不包含配对结果。响应通道的Value可能有token，不写日志。
pub struct ShareRequest {
    pub action: kelp_ipc::RemoteShare,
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
