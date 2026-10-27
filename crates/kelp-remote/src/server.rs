use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio_rustls::TlsAcceptor;

use crate::font::Shelf;
use crate::wire::{self, Request, Response, State};

const MAX_CONNECTIONS: usize = 16;
const MAX_PENDING: usize = 64;
const MAX_VIEWS: usize = 8;
const MAX_REQUEST: usize = 64 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// 每个连接同时在途的 `font` 请求。一块整帧写出去才算结束；客户端收到一块再发下一块时
/// 留一个余量，不会撞上 busy。
const MAX_FONT_REQUESTS: usize = 2;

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
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Pairing {
    pub version: u32,
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
    pub token: String,
}
impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pairing")
            .field("version", &self.version)
            .field("port", &self.port)
            .field("host_bytes", &self.host.len())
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
pub struct ServerHandle {
    address: SocketAddr,
    fingerprint: String,
    token: String,
    stop: watch::Sender<bool>,
    fonts: Arc<Shelf>,
}
impl ServerHandle {
    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }
    pub fn pairing(&self, host: impl Into<String>) -> Pairing {
        Pairing {
            version: wire::VERSION,
            host: host.into(),
            port: self.address.port(),
            fingerprint: self.fingerprint.clone(),
            token: self.token.clone(),
        }
    }
    pub fn stop(&self) {
        self.stop.send_replace(true);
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

impl Server {
    /// 只有调用本函数才监听。调用方决定可达地址，并显式展示/保存配对材料。
    pub fn start(bind: SocketAddr, sink: Arc<dyn Sink>) -> io::Result<ServerHandle> {
        let key = rcgen::generate_simple_self_signed(vec!["kelp.local".into()])
            .map_err(io::Error::other)?;
        let cert: CertificateDer<'static> = key.cert.der().clone();
        let fingerprint = hex(digest::digest(&digest::SHA256, cert.as_ref()).as_ref());
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(io::Error::other)?
        .with_no_client_auth()
        .with_single_cert(
            vec![cert],
            PrivatePkcs8KeyDer::from(key.signing_key.serialize_der()).into(),
        )
        .map_err(io::Error::other)?;
        let token = random_hex(32)?;
        let epoch = random_hex(16)?;
        let listener = std::net::TcpListener::bind(bind)?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let (stop, stopped) = watch::channel(false);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let secret = token.clone();
        let fonts = Arc::new(Shelf::default());
        let shelf = fonts.clone();
        std::thread::Builder::new()
            .name("kelp-remote".into())
            .spawn(move || {
                runtime.block_on(serve(
                    listener,
                    TlsAcceptor::from(Arc::new(config)),
                    secret,
                    epoch,
                    sink,
                    shelf,
                    stopped,
                ));
            })?;
        Ok(ServerHandle {
            address,
            fingerprint,
            token,
            stop,
            fonts,
        })
    }
}

fn random_hex(bytes: usize) -> io::Result<String> {
    let mut value = vec![0; bytes];
    SystemRandom::new()
        .fill(&mut value)
        .map_err(|_| io::Error::other("random source unavailable"))?;
    Ok(hex(&value))
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

async fn serve(
    listener: std::net::TcpListener,
    acceptor: TlsAcceptor,
    token: String,
    epoch: String,
    sink: Arc<dyn Sink>,
    fonts: Arc<Shelf>,
    mut stopped: watch::Receiver<bool>,
) {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
        return;
    };
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks = tokio::task::JoinSet::new();
    static NEXT_PEER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    loop {
        tokio::select! {
            biased;
            _ = stopped.changed() => break,
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {},
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { break; };
                let Ok(slot) = slots.clone().try_acquire_owned() else { continue; };
                if stream.set_nodelay(true).is_err() { continue; }
                let Ok(peer) = NEXT_PEER.fetch_update(std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed, |n| n.checked_add(1)) else { break; };
                let (acceptor, token, epoch, sink, fonts) = (acceptor.clone(), token.clone(), epoch.clone(), sink.clone(), fonts.clone());
                tasks.spawn(async move {
                    connection(stream, acceptor, token, epoch, peer, sink, fonts, slot).await;
                });
            }
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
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

#[allow(clippy::too_many_arguments)]
async fn connection(
    stream: tokio::net::TcpStream,
    acceptor: TlsAcceptor,
    token: String,
    epoch: String,
    peer: PeerId,
    sink: Arc<dyn Sink>,
    fonts: Arc<Shelf>,
    slot: OwnedSemaphorePermit,
) {
    let Ok(Ok(mut tls)) = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await
    else {
        return;
    };
    let Ok(Ok(frame)) =
        tokio::time::timeout(HANDSHAKE_TIMEOUT, read_frame(&mut tls, MAX_REQUEST)).await
    else {
        return;
    };
    let Ok(Request::Hello {
        id,
        version,
        token: supplied,
        device,
    }) = serde_json::from_slice::<Request>(&frame)
    else {
        return;
    };
    if version != wire::VERSION
        || device.len() > 256
        || supplied.len() != token.len()
        || !bool::from(supplied.as_bytes().ct_eq(token.as_bytes()))
    {
        return;
    }
    let (tx, rx) = mpsc::channel(MAX_PENDING);
    let (close, closed) = watch::channel(false);
    let responses = Responses(Arc::new(Outbox {
        _slot: Some(slot),
        reliable: tx,
        latest: Mutex::new(Latest::default()),
        notify: Notify::new(),
        close,
    }));
    if !sink.connected(peer, device, responses.clone()) {
        return;
    }
    let _connected = Connected {
        peer,
        sink: sink.clone(),
        responses: responses.clone(),
    };
    if responses
        .send(Response::Welcome {
            id,
            version: wire::VERSION,
            host_epoch: epoch,
        })
        .is_err()
    {
        return;
    }
    let (reader, writer) = tokio::io::split(tls);
    let reads = read_requests(reader, peer, sink, fonts, responses.clone());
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

async fn read_requests(
    mut reader: impl AsyncRead + Unpin,
    peer: PeerId,
    sink: Arc<dyn Sink>,
    fonts: Arc<Shelf>,
    responses: Responses,
) {
    let capacity = Arc::new(Semaphore::new(MAX_PENDING));
    let font_requests = Arc::new(AtomicUsize::new(0));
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
        if !sink.request(Incoming {
            peer,
            request,
            responses: responses.clone(),
            _permit: permit,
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
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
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

fn valid_request(request: &Request) -> bool {
    match request {
        Request::Hello { .. } => false,
        Request::Input { input, .. } => match input {
            wire::Input::Text { text } | wire::Input::Paste { text } => text.len() <= 16 * 1024,
            wire::Input::Key { key, mods } => key.len() <= 32 && *mods < 16,
            wire::Input::Focus { .. } => true,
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
