use std::collections::{BTreeMap, HashMap};
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio_rustls::TlsAcceptor;

use crate::font::Shelf;
use crate::identity::Identity;
use crate::wire::{self, Request, Response, State};

const MAX_CONNECTIONS: usize = 16;
const MAX_PENDING: usize = 64;
const MAX_VIEWS: usize = 8;
const MAX_REQUEST: usize = 64 * 1024;
/// TLS 握手加读 hello 合计多久。
const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
/// 未认证的连接最多几个，同一个来源 IP 最多几个；认证过以后才占 [`MAX_CONNECTIONS`] 的名额。
const MAX_UNAUTHENTICATED: usize = 8;
const MAX_UNAUTHENTICATED_PER_IP: usize = 2;
/// 认证失败以后按来源 IP 退避：第一次 1 秒，之后翻倍，最多 60 秒；10 分钟没再失败就忘掉。表里
/// 最多记这么多个 IP，满了丢最久没失败的。超时不算失败（[`Auth::TimedOut`]）。
const BACKOFF_FIRST: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const BACKOFF_FORGET: Duration = Duration::from_secs(600);
const BACKOFF_TABLE: usize = 256;
/// 失败的 warn 最多多久写一条。中间压下的次数到时候补写（[`Gate::flush`]），停的时候也写。
const LOG_EVERY: Duration = Duration::from_secs(60);
/// accept 出错（文件描述符用完之类）以后歇多久再接。
const ACCEPT_RETRY: Duration = Duration::from_millis(50);
/// 关监听、停服务时最多等网络线程多久。网络线程不阻塞，正常是零点几毫秒。
const CLOSE_WAIT: Duration = Duration::from_secs(1);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// 每个连接同时在途的 `font` 请求。一块整帧写出去才算结束；客户端收到一块再发下一块时
/// 留一个余量，不会撞上 busy。
const MAX_FONT_REQUESTS: usize = 2;
/// `new_tab`/`close_tab` 共用：每个连接同时在途几个、每秒最多几个。一次请求在宿主的回复整帧写
/// 出去以后才算结束（[`Written::Tab`]）。超出的在网络线程直接回 busy，不送到宿主主线程。
const MAX_TAB_OPS: usize = 1;
const TAB_OPS_PER_SECOND: usize = 2;
const TAB_OP_WINDOW: Duration = Duration::from_secs(1);

pub type PeerId = u64;

/// 宿主的非阻塞投递端。connected 在该连接的 request 之前调用。
/// 返回 false 表示宿主已关闭/队列溢出；disconnected 必须不丢失地通知宿主撤权。
pub trait Sink: Send + Sync + 'static {
    fn connected(&self, peer: PeerId, device: String, responses: Responses) -> bool;
    fn request(&self, incoming: Incoming) -> bool;
    fn disconnected(&self, peer: PeerId);
}

/// 宿主处理完必须 drop，让下一个请求使用额度；不实现 Debug，避免暴露输入。
pub struct Incoming {
    pub peer: PeerId,
    pub request: Request,
    pub responses: Responses,
    _permit: OwnedSemaphorePermit,
    tab_slot: Option<TabSlot>,
}
impl Incoming {
    /// `new_tab`/`close_tab` 的在途名额（别的请求没有）。宿主把它和回复一起交给
    /// [`Responses::send_after_write`]，回复写出去才让出；不取走的话随 Incoming drop 让出。
    pub fn take_tab_slot(&mut self) -> Option<TabSlot> {
        self.tab_slot.take()
    }
}

/// 一次 `new_tab`/`close_tab` 占着的在途名额，drop 时让出。宿主要晚一点才能回复时（新开窗口）
/// 留着它，回复时交回 [`Responses::send_after_write`]。
pub struct TabSlot {
    in_flight: Arc<AtomicUsize>,
}
impl Drop for TabSlot {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}
impl std::fmt::Debug for TabSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TabSlot")
    }
}

/// 一个连接的 `new_tab`/`close_tab` 额度：同时在途 [`MAX_TAB_OPS`] 个，任意 1 秒内最多
/// [`TAB_OPS_PER_SECOND`] 个。只在这个连接的读循环里用。
#[derive(Default)]
struct TabGate {
    in_flight: Arc<AtomicUsize>,
    recent: std::collections::VecDeque<std::time::Instant>,
}
impl TabGate {
    fn admit(&mut self, now: std::time::Instant) -> Option<TabSlot> {
        while self
            .recent
            .front()
            .is_some_and(|&t| now.saturating_duration_since(t) >= TAB_OP_WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() >= TAB_OPS_PER_SECOND {
            return None;
        }
        self.in_flight
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_TAB_OPS).then_some(n + 1)
            })
            .ok()?;
        self.recent.push_back(now);
        Some(TabSlot {
            in_flight: self.in_flight.clone(),
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Pairing {
    pub version: u32,
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub token: String,
    /// 连不上 `host` 时按顺序试的 IP（局域网的 `.local` 解析不了时用），主网卡的在前。空的时候
    /// 序列化省略这个键，旧客户端忽略它，`version` 不变。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
}
impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pairing")
            .field("version", &self.version)
            .field("port", &self.port)
            .field("host_bytes", &self.host.len())
            .field("addresses", &self.addresses.len())
            .field("token", &"<redacted>")
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendError {
    Closed,
    Full,
    TooLarge,
}
impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "remote send {self:?}")
    }
}
impl std::error::Error for SendError {}

#[derive(Default)]
struct Latest {
    states: BTreeMap<u64, State>,
    views: BTreeMap<u64, Arc<AtomicBool>>,
    after: Option<u64>,
}
impl Latest {
    fn register(&mut self, view: u64) -> Result<Arc<AtomicBool>, SendError> {
        if !self.views.contains_key(&view) && self.views.len() >= MAX_VIEWS {
            return Err(SendError::Full);
        }
        Ok(self
            .views
            .entry(view)
            .or_insert_with(|| Arc::new(AtomicBool::new(false)))
            .clone())
    }
    fn pop(&mut self) -> Option<State> {
        let eligible = || {
            self.states.keys().copied().filter(|id| {
                self.views
                    .get(id)
                    .is_some_and(|ready| ready.load(Ordering::Acquire))
            })
        };
        let next = self
            .after
            .and_then(|last| eligible().find(|&id| id > last))
            .or_else(|| eligible().next())?;
        self.after = Some(next);
        self.states.remove(&next)
    }
}

struct Reliable {
    response: Response,
    done: Option<Written>,
}

/// 可靠响应整帧写完以后才做的事；与队列优先级无关。
enum Written {
    /// Watching：解除对应 view 的 state 屏障。
    Ready(Arc<AtomicBool>),
    /// `font` 的回复：写完（或连接关了、回复被丢掉）时 drop，让出在途名额和请求额度。
    /// 这样连发的请求最多让 [`MAX_FONT_REQUESTS`] 个大块排在可靠队列里。
    Font(FontSlot),
    /// `new_tab`/`close_tab` 的回复：写完（或丢掉）时让出在途名额。
    Tab(TabSlot),
}
struct FontSlot {
    in_flight: Arc<AtomicUsize>,
    _permit: OwnedSemaphorePermit,
}
impl Drop for FontSlot {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Outbox {
    // 主线程尚未处理断连/旧请求时仍占连接额度，连接抖动不能绕过总内存上限。
    _slot: Option<OwnedSemaphorePermit>,
    reliable: mpsc::Sender<Reliable>,
    latest: Mutex<Latest>,
    notify: Notify,
    close: watch::Sender<bool>,
}

/// 克隆句柄不会增加队列额度。可靠响应满了就断开，不静默丢控制消息。
#[derive(Clone)]
pub struct Responses(Arc<Outbox>);
impl Responses {
    pub fn send(&self, response: Response) -> Result<(), SendError> {
        if *self.0.close.borrow() {
            return Err(SendError::Closed);
        }
        if let Response::State(state) = response {
            return self.replace_latest(state);
        }
        let done = if let Response::Watching { view, .. } = &response {
            let result = self
                .0
                .latest
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .register(*view);
            match result {
                Ok(ready) => Some(Written::Ready(ready)),
                Err(error) => {
                    self.close();
                    return Err(error);
                }
            }
        } else {
            None
        };
        self.enqueue(Reliable { response, done })
    }
    /// 同 [`Responses::send`]，`slot` 等这条回复整帧写出去（或连接关了、回复被丢掉）才让出。
    /// 只用于普通的可靠回复，不用于 state 和 watching。
    pub fn send_after_write(
        &self,
        response: Response,
        slot: Option<TabSlot>,
    ) -> Result<(), SendError> {
        match slot {
            None => self.send(response),
            Some(slot) => self.enqueue(Reliable {
                response,
                done: Some(Written::Tab(slot)),
            }),
        }
    }
    fn enqueue(&self, reliable: Reliable) -> Result<(), SendError> {
        if *self.0.close.borrow() {
            return Err(SendError::Closed);
        }
        self.0.reliable.try_send(reliable).map_err(|e| {
            self.close();
            match e {
                mpsc::error::TrySendError::Full(_) => SendError::Full,
                mpsc::error::TrySendError::Closed(_) => SendError::Closed,
            }
        })
    }
    pub fn replace_latest(&self, state: State) -> Result<(), SendError> {
        if *self.0.close.borrow() {
            return Err(SendError::Closed);
        }
        // 原始对象也有限额，避免在序列化之前保留任意多内存。
        let glyphs: usize = state.lines.iter().map(Vec::len).sum();
        let text: usize = state.lines.iter().flatten().map(|g| g.text.len()).sum();
        if state.lines.len() > 1024 || glyphs > 32_768 || text > 256 * 1024 {
            self.close();
            return Err(SendError::TooLarge);
        }
        let mut latest = self.0.latest.lock().unwrap_or_else(|e| e.into_inner());
        if !latest.views.contains_key(&state.view) {
            return Err(SendError::Closed);
        }
        latest.states.insert(state.view, state);
        drop(latest);
        self.0.notify.notify_one();
        Ok(())
    }
    /// 取消未开始发送的状态；已开始的一帧仍须完整发送，客户端用关闭的view过滤。
    pub fn remove_view(&self, view: u64) {
        let mut latest = self.0.latest.lock().unwrap_or_else(|e| e.into_inner());
        latest.states.remove(&view);
        latest.views.remove(&view);
    }
    pub fn close(&self) {
        self.0.close.send_replace(true);
    }
    pub fn is_closed(&self) -> bool {
        *self.0.close.borrow()
    }
}

pub struct Server;

/// 一个在监听的地址：要求绑的（端口可能是 0）、实际绑上的，和让它的 accept task 关掉监听的口子。
struct Bound {
    requested: SocketAddr,
    local: SocketAddr,
    close: oneshot::Sender<std::sync::mpsc::Sender<()>>,
}

/// 网络线程收的命令。
enum Command {
    /// 开始在这个（已经 bind 好的）监听上 accept。收到关闭的口子时关掉监听，再回一声。
    Listen(
        std::net::TcpListener,
        oneshot::Receiver<std::sync::mpsc::Sender<()>>,
    ),
}

pub struct ServerHandle {
    fingerprint: String,
    token: String,
    listeners: Vec<Bound>,
    commands: mpsc::UnboundedSender<Command>,
    stop: watch::Sender<bool>,
    /// 网络线程关掉所有监听以后发一声（[`ServerHandle::stop`] 等它）。
    closed: Option<std::sync::mpsc::Receiver<()>>,
    fonts: Arc<Shelf>,
    reach: Arc<Mutex<Reach>>,
}
impl std::fmt::Debug for ServerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerHandle")
            .field("listeners", &self.local_addrs())
            .finish_non_exhaustive()
    }
}
impl ServerHandle {
    /// 现在在监听的地址（实际绑上的），按 [`ServerHandle::set_listeners`] 给的顺序。
    pub fn local_addrs(&self) -> Vec<SocketAddr> {
        self.listeners.iter().map(|b| b.local).collect()
    }
    /// 换成在 `addrs` 上监听：不在里面的关掉（等它真的关了才返回，最多 [`CLOSE_WAIT`]），新的
    /// bind，已经在听的不动。已有的连接不受影响。每个地址的结果按 `addrs` 的顺序给出（重复的
    /// 只算一次），成功时是实际绑上的地址。
    pub fn set_listeners(
        &mut self,
        addrs: &[SocketAddr],
    ) -> Vec<(SocketAddr, io::Result<SocketAddr>)> {
        let mut wanted: Vec<SocketAddr> = Vec::new();
        for addr in addrs {
            if !wanted.contains(addr) {
                wanted.push(*addr);
            }
        }
        let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.listeners)
            .into_iter()
            .partition(|b| wanted.contains(&b.requested));
        close_all(gone);
        self.listeners = keep;
        let mut results = Vec::new();
        for addr in wanted {
            if let Some(bound) = self.listeners.iter().find(|b| b.requested == addr) {
                results.push((addr, Ok(bound.local)));
                continue;
            }
            let result = self.listen(addr);
            results.push((addr, result));
        }
        results
    }
    fn listen(&mut self, addr: SocketAddr) -> io::Result<SocketAddr> {
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let local = listener.local_addr()?;
        let (close, closing) = oneshot::channel();
        self.commands
            .send(Command::Listen(listener, closing))
            .map_err(|_| io::Error::other("remote server stopped"))?;
        self.listeners.push(Bound {
            requested: addr,
            local,
            close,
        });
        Ok(local)
    }
    /// 配对内容：`host` 和监听的端口（第一个监听的地址的端口，没在听时是 0）。`addresses` 由
    /// 宿主按需要填。
    pub fn pairing(&self, host: impl Into<String>) -> Pairing {
        Pairing {
            version: wire::VERSION,
            host: host.into(),
            port: self.listeners.first().map_or(0, |b| b.local.port()),
            fingerprint: self.fingerprint.clone(),
            token: self.token.clone(),
            addresses: Vec::new(),
        }
    }
    /// 停止：关掉所有监听（等它们真的关了才返回，最多 [`CLOSE_WAIT`]），断开所有连接。
    pub fn stop(&mut self) {
        self.stop.send_replace(true);
        self.listeners.clear();
        if let Some(closed) = self.closed.take() {
            let _ = closed.recv_timeout(CLOSE_WAIT);
        }
    }
    /// 换成现在的配对地址（[`ServerHandle::pairing`] 的 `host` 加上宿主填的 `addresses`），
    /// 之后连上的手机在 welcome 里收到它，更新存着的配对。
    pub fn set_reach(&self, host: String, addresses: Vec<String>) {
        *self.reach.lock().unwrap_or_else(|e| e.into_inner()) = Reach { host, addresses };
    }
    /// 允许下载的字体清单。`font` 请求在网络线程按它直接回复，不经宿主主线程。
    pub fn fonts(&self) -> &Arc<Shelf> {
        &self.fonts
    }
}
impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 让这些监听关掉，等它们都回过一声（或者网络线程已经没了），最多 [`CLOSE_WAIT`]。
fn close_all(listeners: Vec<Bound>) {
    let deadline = std::time::Instant::now() + CLOSE_WAIT;
    let acks: Vec<_> = listeners
        .into_iter()
        .filter_map(|b| {
            let (ack, acked) = std::sync::mpsc::channel();
            b.close.send(ack).ok().map(|()| acked)
        })
        .collect();
    for acked in acks {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let _ = acked.recv_timeout(left);
    }
}

/// 现在的配对地址，宿主在开始/换网络时更新，welcome 带给手机。
#[derive(Clone, Default)]
struct Reach {
    host: String,
    addresses: Vec<String>,
}

/// 网络线程上各个连接共用的东西。
struct Shared {
    acceptor: TlsAcceptor,
    token: String,
    epoch: String,
    sink: Arc<dyn Sink>,
    fonts: Arc<Shelf>,
    reach: Arc<Mutex<Reach>>,
    /// 认证过的连接的名额（[`MAX_CONNECTIONS`]）。
    slots: Arc<Semaphore>,
    /// 还没认证的连接和失败的退避（[`Gate`]）。
    gate: Arc<Mutex<Gate>>,
}

impl Shared {
    fn new(
        identity: &Identity,
        sink: Arc<dyn Sink>,
        fonts: Arc<Shelf>,
        reach: Arc<Mutex<Reach>>,
    ) -> io::Result<Shared> {
        Ok(Shared {
            acceptor: TlsAcceptor::from(Arc::new(identity.server_config()?)),
            token: identity.token().to_owned(),
            epoch: crate::identity::random_hex(16)?,
            sink,
            fonts,
            reach,
            slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            gate: Arc::default(),
        })
    }
}

impl Server {
    /// 用 `identity` 的证书和 token 起网络线程，还不监听：调 [`ServerHandle::set_listeners`] 才
    /// 开始。调用方决定可达地址，并显式展示/保存配对材料。
    pub fn start(identity: &Identity, sink: Arc<dyn Sink>) -> io::Result<ServerHandle> {
        let fonts = Arc::new(Shelf::default());
        let reach = Arc::<Mutex<Reach>>::default();
        let shared = Arc::new(Shared::new(identity, sink, fonts.clone(), reach.clone())?);
        let (stop, stopped) = watch::channel(false);
        let (commands, received) = mpsc::unbounded_channel();
        let (closed_tx, closed) = std::sync::mpsc::channel();
        // 单线程：一个连接的读和写本来就在同一个 task 里，多线程只让几台手机之间并行；空闲时
        // 只有这一个线程（remote-qr-pairing.md §6.1）。读字体文件在 blocking 池。
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("sotty-remote".into())
            .spawn(move || {
                runtime.block_on(serve(shared, received, stopped, closed_tx));
            })?;
        Ok(ServerHandle {
            fingerprint: identity.fingerprint().to_owned(),
            token: identity.token().to_owned(),
            listeners: Vec::new(),
            commands,
            stop,
            closed: Some(closed),
            fonts,
            reach,
        })
    }
}

async fn serve(
    shared: Arc<Shared>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut stopped: watch::Receiver<bool>,
    closed: std::sync::mpsc::Sender<()>,
) {
    let (accepted_tx, mut accepted) = mpsc::channel(16);
    let mut acceptors = tokio::task::JoinSet::new();
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = stopped.changed() => break,
            command = commands.recv() => match command {
                Some(Command::Listen(listener, close)) => {
                    acceptors.spawn(accept(listener, close, accepted_tx.clone()));
                }
                None => break,
            },
            Some(_) = acceptors.join_next(), if !acceptors.is_empty() => {},
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {},
            Some((stream, from)) = accepted.recv() => admit(&shared, &mut tasks, stream, from),
        }
    }
    // join_next 在 task 的 future 析构以后才返回：这时监听都关了。
    acceptors.abort_all();
    while acceptors.join_next().await.is_some() {}
    let _ = closed.send(());
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    // 压着没写的失败次数（还没到补写的时候）停的时候写出来。
    if let Some(count) = lock(&shared.gate).drain() {
        log_failures(count);
    }
}

/// 一个地址上的 accept。收到关闭的口子（或者口子的另一头没了）就关掉监听，回一声再结束。
async fn accept(
    listener: std::net::TcpListener,
    mut close: oneshot::Receiver<std::sync::mpsc::Sender<()>>,
    accepted: mpsc::Sender<(tokio::net::TcpStream, SocketAddr)>,
) {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
        return;
    };
    loop {
        tokio::select! {
            ack = &mut close => {
                drop(listener);
                if let Ok(ack) = ack {
                    let _ = ack.send(());
                }
                return;
            }
            next = listener.accept() => match next {
                Ok(pair) => {
                    if accepted.send(pair).await.is_err() {
                        return;
                    }
                }
                // 文件描述符用完之类：歇一下再接，不空转。
                Err(_) => tokio::time::sleep(ACCEPT_RETRY).await,
            },
        }
    }
}

/// 新连接：退避中、未认证的连接太多、或者同一个来源已经有 [`MAX_UNAUTHENTICATED_PER_IP`] 个在
/// 认证时，接了就关，不做 TLS。
fn admit(
    shared: &Arc<Shared>,
    tasks: &mut tokio::task::JoinSet<()>,
    stream: tokio::net::TcpStream,
    from: SocketAddr,
) {
    let Some(ticket) = Ticket::admit(&shared.gate, from.ip(), std::time::Instant::now()) else {
        return;
    };
    if stream.set_nodelay(true).is_err() {
        return;
    }
    static NEXT_PEER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let Ok(peer) = NEXT_PEER.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
    else {
        return;
    };
    tasks.spawn(connection(stream, shared.clone(), peer, ticket));
}

/// 已通知connected后，无论socket错误、超时、cancel还是shutdown，都恰好通知一次disconnect。
struct Connected {
    peer: PeerId,
    sink: Arc<dyn Sink>,
    responses: Responses,
}
impl Drop for Connected {
    fn drop(&mut self) {
        self.responses.close();
        self.sink.disconnected(self.peer);
    }
}

/// 认证的结果。
enum Auth<S> {
    /// TLS 流、hello 的 id 和设备名。流装箱：比另外两个变体大得多，一个连接只装一次。
    Passed(Box<tokio_rustls::server::TlsStream<S>>, u64, String),
    /// 明确的失败：TLS 没握成（包括客户端拒绝我们的证书）、hello 不对、token 或版本不对。
    /// 按来源 IP 退避。
    Failed,
    /// 合计 [`AUTH_TIMEOUT`] 没走完。不算失败：慢网络上合法的手机也会超时；占着连接不放靠
    /// 未认证的限额（总数、每个来源）挡。
    TimedOut,
}

/// TLS 握手加读 hello，合计 [`AUTH_TIMEOUT`]。
async fn authenticate<S>(stream: S, acceptor: &TlsAcceptor, token: &str) -> Auth<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let hello = async {
        let mut tls = acceptor.accept(stream).await.ok()?;
        let frame = read_frame(&mut tls, MAX_REQUEST).await.ok()?;
        Some((tls, frame))
    };
    let Ok(done) = tokio::time::timeout(AUTH_TIMEOUT, hello).await else {
        return Auth::TimedOut;
    };
    let Some((tls, frame)) = done else {
        return Auth::Failed;
    };
    let Ok(Request::Hello {
        id,
        version,
        token: supplied,
        device,
    }) = serde_json::from_slice::<Request>(&frame)
    else {
        return Auth::Failed;
    };
    if version != wire::VERSION
        || device.len() > 256
        || supplied.len() != token.len()
        || !bool::from(supplied.as_bytes().ct_eq(token.as_bytes()))
    {
        return Auth::Failed;
    }
    Auth::Passed(Box::new(tls), id, device)
}

async fn connection<S>(stream: S, shared: Arc<Shared>, peer: PeerId, ticket: Ticket)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (tls, id, device) = match authenticate(stream, &shared.acceptor, &shared.token).await {
        Auth::Passed(tls, id, device) => (*tls, id, device),
        // 让出未认证的名额（ticket drop），不记失败。
        Auth::TimedOut => return,
        Auth::Failed => return failed(&shared, ticket),
    };
    // 认证过了：让出未认证的名额，清掉这个来源的失败记录，再占认证过的。满了就关，不算失败。
    ticket.succeeded();
    let Ok(slot) = shared.slots.clone().try_acquire_owned() else {
        return;
    };
    let (tx, rx) = mpsc::channel(MAX_PENDING);
    let (close, closed) = watch::channel(false);
    let responses = Responses(Arc::new(Outbox {
        _slot: Some(slot),
        reliable: tx,
        latest: Mutex::new(Latest::default()),
        notify: Notify::new(),
        close,
    }));
    let sink = shared.sink.clone();
    if !sink.connected(peer, device, responses.clone()) {
        return;
    }
    let _connected = Connected {
        peer,
        sink: sink.clone(),
        responses: responses.clone(),
    };
    let reach = shared
        .reach
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if responses
        .send(Response::Welcome {
            id,
            version: wire::VERSION,
            host_epoch: shared.epoch.clone(),
            host: reach.host,
            addresses: reach.addresses,
        })
        .is_err()
    {
        return;
    }
    let (reader, writer) = tokio::io::split(tls);
    let reads = read_requests(reader, peer, sink, shared.fonts.clone(), responses.clone());
    let writes = write_responses(writer, rx, responses.clone());
    tokio::pin!(reads, writes);
    let mut closed = closed;
    tokio::select! {
        _ = reads => {},
        _ = writes => {},
        _ = closed.changed() => {},
    }
    responses.close();
}

/// 认证失败了：记进退避，按 [`Gate::failed`] 的安排写日志。压下的那一批到时候由一个一次性的
/// 定时补写，没有压下的失败时不定时，空闲不多唤醒。
fn failed(shared: &Arc<Shared>, ticket: Ticket) {
    match ticket.failed(std::time::Instant::now()) {
        Report::Now(count) => log_failures(count),
        Report::Later { due, round } => {
            let gate = shared.gate.clone();
            tokio::spawn(async move {
                tokio::time::sleep_until(tokio::time::Instant::from_std(due)).await;
                if let Some(count) = lock(&gate).flush(round, std::time::Instant::now()) {
                    log_failures(count);
                }
            });
        }
        Report::Queued => {}
    }
}

fn log_failures(count: u64) {
    log::warn!("remote sharing: {count} failed connection attempts");
}

/// 未认证的连接（总数和每个来源）和认证失败的退避，按来源 IP 记。时间由调用方给，测试不用真等。
#[derive(Default)]
struct Gate {
    pending: HashMap<IpAddr, usize>,
    total: usize,
    failures: HashMap<IpAddr, Failures>,
    /// 上次写 warn 以后又失败了几次，和上次写的时间：每分钟最多一条。
    unlogged: u64,
    logged_at: Option<std::time::Instant>,
    /// 写过几条 warn。补写的定时只认它约好时的那一轮：那以后已经写过（下一次失败正好过了
    /// 一分钟、自己写了）就不再写。
    round: u64,
}
struct Failures {
    count: u32,
    last: std::time::Instant,
}
/// 一次失败以后日志怎么写（[`Gate::failed`]）。
#[derive(Debug, PartialEq, Eq)]
enum Report {
    /// 现在写这么多次（包括之前压下的）。
    Now(u64),
    /// 压下了，是这一分钟里第一次压：到 `due` 时调 [`Gate::flush`]（带上 `round`）补写。
    Later { due: std::time::Instant, round: u64 },
    /// 压下了，补写已经约过。
    Queued,
}
impl Gate {
    fn admit(&mut self, ip: IpAddr, now: std::time::Instant) -> bool {
        if let Some(f) = self.failures.get(&ip) {
            if now.saturating_duration_since(f.last) >= BACKOFF_FORGET {
                self.failures.remove(&ip);
            } else if now < f.last + backoff(f.count) {
                return false;
            }
        }
        let here = self.pending.get(&ip).copied().unwrap_or(0);
        if self.total >= MAX_UNAUTHENTICATED || here >= MAX_UNAUTHENTICATED_PER_IP {
            return false;
        }
        self.total += 1;
        self.pending.insert(ip, here + 1);
        true
    }
    fn release(&mut self, ip: IpAddr) {
        self.total = self.total.saturating_sub(1);
        if let Some(n) = self.pending.get_mut(&ip) {
            *n -= 1;
            if *n == 0 {
                self.pending.remove(&ip);
            }
        }
    }
    /// 记一次失败。距上次写 warn 一分钟以上时现在写，否则压下，第一次压下时约好补写的时间。
    fn failed(&mut self, ip: IpAddr, now: std::time::Instant) -> Report {
        if !self.failures.contains_key(&ip) && self.failures.len() >= BACKOFF_TABLE {
            let oldest = self
                .failures
                .iter()
                .min_by_key(|(_, f)| f.last)
                .map(|(ip, _)| *ip);
            if let Some(oldest) = oldest {
                self.failures.remove(&oldest);
            }
        }
        let entry = self.failures.entry(ip).or_insert(Failures {
            count: 0,
            last: now,
        });
        // 早就该忘掉的旧记录从头算。
        if now.saturating_duration_since(entry.last) >= BACKOFF_FORGET {
            entry.count = 0;
        }
        entry.count = entry.count.saturating_add(1);
        entry.last = now;
        self.unlogged += 1;
        match self.logged_at {
            Some(at) if now.saturating_duration_since(at) < LOG_EVERY => {
                if self.unlogged == 1 {
                    Report::Later {
                        due: at + LOG_EVERY,
                        round: self.round,
                    }
                } else {
                    Report::Queued
                }
            }
            _ => Report::Now(self.wrote(now)),
        }
    }
    /// 补写（[`Report::Later`] 约的时间到了）：约好以后还没写过、也还有压着的才写。
    fn flush(&mut self, round: u64, now: std::time::Instant) -> Option<u64> {
        (round == self.round && self.unlogged > 0).then(|| self.wrote(now))
    }
    /// 停的时候：压着的都写出来。
    fn drain(&mut self) -> Option<u64> {
        (self.unlogged > 0).then(|| std::mem::take(&mut self.unlogged))
    }
    fn wrote(&mut self, now: std::time::Instant) -> u64 {
        self.logged_at = Some(now);
        self.round += 1;
        std::mem::take(&mut self.unlogged)
    }
    fn succeeded(&mut self, ip: IpAddr) {
        self.failures.remove(&ip);
    }
}

/// 第 `count` 次失败以后要等多久：1 秒起，每次翻倍，最多 [`BACKOFF_MAX`]。
fn backoff(count: u32) -> Duration {
    let doublings = count.saturating_sub(1).min(16);
    (BACKOFF_FIRST * (1u32 << doublings)).min(BACKOFF_MAX)
}

/// 一个还没认证的连接占着的名额。drop 时让出；认证的结果经 [`Ticket::failed`]、
/// [`Ticket::succeeded`] 记进 [`Gate`]。
struct Ticket {
    gate: Arc<Mutex<Gate>>,
    ip: IpAddr,
}
impl Ticket {
    fn admit(gate: &Arc<Mutex<Gate>>, ip: IpAddr, now: std::time::Instant) -> Option<Ticket> {
        let ip = ip.to_canonical();
        lock(gate).admit(ip, now).then(|| Ticket {
            gate: gate.clone(),
            ip,
        })
    }
    fn failed(self, now: std::time::Instant) -> Report {
        lock(&self.gate).failed(self.ip, now)
    }
    fn succeeded(self) {
        lock(&self.gate).succeeded(self.ip);
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        lock(&self.gate).release(self.ip);
    }
}
fn lock(gate: &Mutex<Gate>) -> std::sync::MutexGuard<'_, Gate> {
    gate.lock().unwrap_or_else(|e| e.into_inner())
}

async fn read_requests(
    mut reader: impl AsyncRead + Unpin,
    peer: PeerId,
    sink: Arc<dyn Sink>,
    fonts: Arc<Shelf>,
    responses: Responses,
) {
    let capacity = Arc::new(Semaphore::new(MAX_PENDING));
    let font_requests = Arc::new(AtomicUsize::new(0));
    let mut tabs = TabGate::default();
    loop {
        let Ok(Ok(frame)) =
            tokio::time::timeout(IDLE_TIMEOUT, read_frame(&mut reader, MAX_REQUEST)).await
        else {
            return;
        };
        let Ok(request) = serde_json::from_slice::<Request>(&frame) else {
            return;
        };
        if !valid_request(&request) {
            return;
        }
        let Ok(permit) = capacity.clone().try_acquire_owned() else {
            return;
        };
        if let Request::Font { id, font, offset } = request {
            if serve_font(
                &fonts,
                &font_requests,
                &responses,
                (id, font, offset),
                permit,
            )
            .is_err()
            {
                return;
            }
            continue;
        }
        let tab_slot = if request.is_tab_op() {
            let Some(slot) = tabs.admit(std::time::Instant::now()) else {
                if responses.send(tab_busy(request.id())).is_err() {
                    return;
                }
                continue;
            };
            Some(slot)
        } else {
            None
        };
        if !sink.request(Incoming {
            peer,
            request,
            responses: responses.clone(),
            _permit: permit,
            tab_slot,
        }) {
            return;
        }
    }
}
/// 每个连接最多 [`MAX_FONT_REQUESTS`] 个 `font` 请求在途，再多的回 busy。一次请求在它的回复
/// 整帧写出去以后才结束（[`Written::Font`]），所以不等回复连发的客户端也只能让这么多个大块排在
/// 可靠队列里，挡不住 state。读文件在 blocking 池里，不占网络线程，也不经宿主主线程和终端锁。
fn serve_font(
    fonts: &Arc<Shelf>,
    in_flight: &Arc<AtomicUsize>,
    responses: &Responses,
    request: (u64, String, u64),
    permit: OwnedSemaphorePermit,
) -> Result<(), SendError> {
    let (id, font, offset) = request;
    if in_flight
        .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < MAX_FONT_REQUESTS).then_some(n + 1)
        })
        .is_err()
    {
        return responses.send(font_error(id, "busy"));
    }
    let slot = FontSlot {
        in_flight: in_flight.clone(),
        _permit: permit,
    };
    let (fonts, responses) = (fonts.clone(), responses.clone());
    tokio::spawn(async move {
        let read = {
            let font = font.clone();
            tokio::task::spawn_blocking(move || fonts.read(&font, offset)).await
        };
        let response = match read {
            Ok(Ok((data, total))) => {
                use base64::Engine;
                Response::FontChunk {
                    id,
                    font,
                    offset,
                    total,
                    data: base64::engine::general_purpose::STANDARD.encode(data),
                }
            }
            Ok(Err(code)) => font_error(id, code),
            Err(_) => font_error(id, "font_changed"),
        };
        let _ = responses.enqueue(Reliable {
            response,
            done: Some(Written::Font(slot)),
        });
    });
    Ok(())
}
fn font_error(id: u64, code: &str) -> Response {
    let message = match code {
        "unknown_font" => "The font is not listed.",
        "busy" => "Too many font requests are still running.",
        "bad_offset" => "The offset is past the end of the font.",
        _ => "The font changed. Request the catalog again.",
    };
    Response::Error {
        id: Some(id),
        code: code.into(),
        message: message.into(),
    }
}

fn tab_busy(id: u64) -> Response {
    Response::Error {
        id: Some(id),
        code: "busy".into(),
        message: "Too many tab requests are still running.".into(),
    }
}

fn valid_request(request: &Request) -> bool {
    match request {
        Request::Hello { .. } => false,
        Request::Input { input, .. } => match input {
            wire::Input::Text { text } | wire::Input::Paste { text } => text.len() <= 16 * 1024,
            wire::Input::Key { key, mods } => key.len() <= 32 && *mods < 16,
            wire::Input::Focus { .. } | wire::Input::Wheel { .. } => true,
        },
        _ => true,
    }
}

async fn write_responses(
    mut writer: impl AsyncWrite + Unpin,
    mut reliable: mpsc::Receiver<Reliable>,
    responses: Responses,
) {
    loop {
        // 优先控制响应，但每轮也发送最多一个state，避免两类消息互相饿死。
        for _ in 0..8 {
            let Ok(response) = reliable.try_recv() else {
                break;
            };
            if send_reliable(&mut writer, response).await.is_err() {
                return;
            }
        }
        let state = responses
            .0
            .latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop();
        if let Some(state) = state {
            if send_frame(&mut writer, &Response::State(state))
                .await
                .is_err()
            {
                return;
            }
            continue;
        }
        tokio::select! {
            response = reliable.recv() => {
                let Some(response) = response else { return; };
                if send_reliable(&mut writer, response).await.is_err() { return; }
            },
            _ = responses.0.notify.notified() => {},
        }
    }
}

async fn send_reliable(
    writer: &mut (impl AsyncWrite + Unpin),
    reliable: Reliable,
) -> io::Result<()> {
    send_frame(writer, &reliable.response).await?;
    match reliable.done {
        Some(Written::Ready(ready)) => ready.store(true, Ordering::Release),
        // drop 即结束这次 font 请求。
        Some(Written::Font(slot)) => drop(slot),
        Some(Written::Tab(slot)) => drop(slot),
        None => {}
    }
    Ok(())
}

pub(crate) async fn read_frame(
    reader: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<Vec<u8>> {
    let length = reader.read_u32().await? as usize;
    if length == 0 || length > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "remote frame size",
        ));
    }
    let mut data = vec![0; length];
    reader.read_exact(&mut data).await?;
    Ok(data)
}

struct Limited(Vec<u8>);
impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > wire::MAX_FRAME.saturating_sub(self.0.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "remote frame size",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
pub(crate) fn encode<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let mut out = Limited(Vec::new());
    serde_json::to_writer(&mut out, value).map_err(io::Error::other)?;
    Ok(out.0)
}
async fn send_frame(writer: &mut (impl AsyncWrite + Unpin), response: &Response) -> io::Result<()> {
    let bytes = encode(response)?;
    tokio::time::timeout(WRITE_TIMEOUT, async {
        writer.write_u32(bytes.len() as u32).await?;
        writer.write_all(&bytes).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "remote write timeout"))?
}

#[cfg(test)]
mod tests;
