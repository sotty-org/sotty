//! socket 服务端（设计草案 §6.1）。
//!
//! 一个 accept 线程，每个连接交给一个短命线程处理，最多同时 [`MAX_CONNECTIONS`] 个；每个连接
//! 从 accept 开始最多活 [`CONNECTION_DEADLINE`]。这样一个慢吞吞的客户端（比如每 0.9 s 发一个
//! 字节）占不住服务端，别的 hook 上报照样能进来。

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use serde_json::Value;

use crate::MAX_MESSAGE_BYTES;
use crate::path::{instance_socket, latest_link, runtime_dir};
use crate::protocol::{Incoming, decode, encode_response};

/// 同时处理的连接数上限。满了以后 accept 线程等一个连接结束再接下一个。
pub const MAX_CONNECTIONS: usize = 16;
/// 一个连接从 accept 起最多活多久，读和写都算在里面。
pub const CONNECTION_DEADLINE: Duration = Duration::from_secs(2);

type Handler = dyn Fn(Incoming) -> Option<Result<Value, String>> + Send + Sync;

pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    link: PathBuf,
    dir: PathBuf,
}

impl Server {
    /// 在运行目录下为当前进程建 socket，并把 `kelp.sock` 指向它。
    pub fn bind_instance() -> io::Result<Server> {
        Self::bind_in(&runtime_dir()?, std::process::id())
    }

    /// 同上，目录和 pid 由调用方给（测试用）。
    pub fn bind_in(dir: &Path, pid: u32) -> io::Result<Server> {
        prepare_dir(dir)?;
        let path = instance_socket(dir, pid)?;
        let link = latest_link(dir)?;
        remove_stale_sockets(dir);
        // 同一个 pid 留下的旧文件（上次崩溃、pid 被复用）直接删掉。
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        with_link_lock(dir, || point_link_at(&link, &path, pid))?;
        Ok(Server {
            listener,
            path,
            link,
            dir: dir.to_owned(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 启动服务。`handler` 会在多个连接线程上并发调用；对 request 返回 `Some(结果)`，
    /// 对 notification 的返回值会被忽略。
    pub fn spawn<H>(self, handler: H) -> io::Result<ServerHandle>
    where
        H: Fn(Incoming) -> Option<Result<Value, String>> + Send + Sync + 'static,
    {
        let Server {
            listener,
            path,
            link,
            dir,
        } = self;
        let handler: Arc<Handler> = Arc::new(handler);
        let stop = Arc::new(AtomicBool::new(false));
        let slots = Arc::new(Slots::new(MAX_CONNECTIONS));
        let accept_stop = stop.clone();
        let accept_path = path.clone();
        std::thread::Builder::new()
            .name("kelp-ipc".into())
            .spawn(move || accept_loop(&listener, &accept_path, &handler, &slots, &accept_stop))?;
        Ok(ServerHandle {
            path,
            link,
            dir,
            stop,
        })
    }
}

fn accept_loop(
    listener: &UnixListener,
    path: &Path,
    handler: &Arc<Handler>,
    slots: &Arc<Slots>,
    stop: &AtomicBool,
) {
    let mut backoff = Backoff::default();
    for stream in listener.incoming() {
        if stop.load(Ordering::Acquire) {
            return;
        }
        let stream = match stream {
            Ok(stream) => stream,
            Err(err) => {
                // 比如 fd 用完（EMFILE）：立刻重试只会空转，退避一下，日志也只在开头记一次。
                if backoff.failures() == 0 {
                    warn!(
                        "ipc accept failed on {}: {err}; backing off",
                        path.display()
                    );
                }
                std::thread::sleep(backoff.next_delay());
                continue;
            }
        };
        if backoff.failures() > 0 {
            info!("ipc accept recovered after {} failures", backoff.failures());
            backoff.reset();
        }
        let deadline = Instant::now() + CONNECTION_DEADLINE;
        let slot = slots.acquire();
        let handler = handler.clone();
        let spawned = std::thread::Builder::new()
            .name("kelp-ipc-conn".into())
            .spawn(move || {
                let _slot = slot;
                if let Err(err) = serve(stream, &*handler, deadline) {
                    debug!("ipc connection ended with error: {err}");
                }
            });
        if let Err(err) = spawned {
            // 线程起不来时这个连接就不处理了（slot 随闭包一起释放）。
            warn!("could not start an ipc connection thread: {err}");
        }
    }
}

/// 持有它期间服务有效。drop 时停掉 accept 线程、删掉 socket 文件；`kelp.sock` 还指向自己
/// 的话，改指向另一个还活着的实例，没有就删掉。
pub struct ServerHandle {
    path: PathBuf,
    link: PathBuf,
    dir: PathBuf,
    stop: Arc<AtomicBool>,
}

impl ServerHandle {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // accept 阻塞着，连一下把它叫醒，它看到 stop 就退出。
        let _ = UnixStream::connect(&self.path);
        let _ = fs::remove_file(&self.path);
        let _ = with_link_lock(&self.dir, || {
            if fs::read_link(&self.link).is_ok_and(|target| target == self.path) {
                match live_instances(&self.dir).into_iter().next() {
                    Some(other) => point_link_at(&self.link, &other, std::process::id())?,
                    None => fs::remove_file(&self.link)?,
                }
            }
            Ok(())
        });
    }
}

fn serve(stream: UnixStream, handler: &Handler, deadline: Instant) -> io::Result<()> {
    let mut writer = stream.try_clone()?;
    let reader = DeadlineReader { stream, deadline };
    let mut reader = BufReader::new(reader.take(MAX_MESSAGE_BYTES as u64));
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = reader.read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(());
        }
        if !line.ends_with(b"\n") && reader.get_ref().limit() == 0 {
            debug!("dropped ipc message over {MAX_MESSAGE_BYTES} bytes");
            return Ok(());
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let incoming = match decode(&line) {
            Ok(incoming) => incoming,
            Err(err) => {
                debug!("dropped ipc message: {err}");
                continue;
            }
        };
        let id = incoming.id.clone();
        let reply = handler(incoming);
        if let Some(id) = id {
            let result = reply.unwrap_or_else(|| Err("request not supported".into()));
            set_timeout(&writer, deadline, UnixStream::set_write_timeout)?;
            writer.write_all(&encode_response(&id, result))?;
        }
    }
}

/// 每次读之前把超时设成离截止时间还剩多少，这样整个连接的总时长有上限，而不是每次读各算各的。
struct DeadlineReader {
    stream: UnixStream,
    deadline: Instant,
}

impl Read for DeadlineReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        set_timeout(&self.stream, self.deadline, UnixStream::set_read_timeout)?;
        self.stream.read(buf)
    }
}

fn set_timeout(
    stream: &UnixStream,
    deadline: Instant,
    set: fn(&UnixStream, Option<Duration>) -> io::Result<()>,
) -> io::Result<()> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::Error::new(
            ErrorKind::TimedOut,
            "ipc connection deadline passed",
        ));
    }
    // macOS 上对端已经关闭的 socket 调 setsockopt 会返回 EINVAL，缓冲区里的数据照样能读完，
    // 所以这里的错误不能让连接作废。
    let _ = set(stream, Some(left));
    Ok(())
}

/// 计数信号量，限制同时处理的连接数。
struct Slots {
    used: Mutex<usize>,
    freed: Condvar,
    max: usize,
}

struct Slot(Arc<Slots>);

impl Slots {
    fn new(max: usize) -> Self {
        Slots {
            used: Mutex::new(0),
            freed: Condvar::new(),
            max,
        }
    }

    fn acquire(self: &Arc<Self>) -> Slot {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        while *used >= self.max {
            used = self.freed.wait(used).unwrap_or_else(|e| e.into_inner());
        }
        *used += 1;
        Slot(self.clone())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut used = self.0.used.lock().unwrap_or_else(|e| e.into_inner());
        *used -= 1;
        self.0.freed.notify_one();
    }
}

/// accept 连续出错时的等待：10 ms 起，每次翻倍，最多 1 s。
#[derive(Debug, Default)]
struct Backoff {
    failures: u32,
}

impl Backoff {
    fn failures(&self) -> u32 {
        self.failures
    }

    fn next_delay(&mut self) -> Duration {
        let delay =
            Duration::from_millis(10u64 << self.failures.min(7)).min(Duration::from_secs(1));
        self.failures = self.failures.saturating_add(1);
        delay
    }

    fn reset(&mut self) {
        self.failures = 0;
    }
}

/// 建目录并确认它属于当前用户、权限是 0700。目录归别人所有时报错，不往里面放 socket。
fn prepare_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    let uid = unsafe { libc::geteuid() };
    if !meta.is_dir() || meta.uid() != uid {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!("{} is not a directory owned by uid {uid}", dir.display()),
        ));
    }
    if meta.mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn instance_sockets(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with("kelp-") && name.ends_with(".sock")
        })
        .map(|e| e.path())
        .collect()
}

/// 只有确定没人在听（连接被拒绝、文件已经不在）才算陈旧。别的错误，比如对方 backlog 满了，
/// 说明实例可能还活着，不能删。
fn is_stale(path: &Path) -> bool {
    match UnixStream::connect(path) {
        Ok(_) => false,
        Err(err) => matches!(
            err.kind(),
            ErrorKind::ConnectionRefused | ErrorKind::NotFound
        ),
    }
}

/// 删掉已经没有进程在听的 `kelp-*.sock`（上次崩溃留下的）。
fn remove_stale_sockets(dir: &Path) {
    for path in instance_sockets(dir) {
        if is_stale(&path) {
            debug!("removing stale socket {}", path.display());
            let _ = fs::remove_file(&path);
        }
    }
}

fn live_instances(dir: &Path) -> Vec<PathBuf> {
    instance_sockets(dir)
        .into_iter()
        .filter(|p| UnixStream::connect(p).is_ok())
        .collect()
}

/// 改 `kelp.sock` 时持有目录里的锁文件，几个实例同时启动、退出时不会互相覆盖。
fn with_link_lock<R>(dir: &Path, f: impl FnOnce() -> io::Result<R>) -> io::Result<R> {
    let lock: File = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join(".kelp.sock.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // 文件关闭时锁自动释放。
    f()
}

/// 先建一个临时链接再 rename 覆盖，别的进程看到的 `kelp.sock` 要么是旧的、要么是新的。
fn point_link_at(link: &Path, target: &Path, pid: u32) -> io::Result<()> {
    let tmp = link.with_file_name(format!(".kelp.sock.{pid}.tmp"));
    let _ = fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    fs::rename(&tmp, link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_to_a_cap_and_resets() {
        let mut b = Backoff::default();
        let delays: Vec<_> = (0..10).map(|_| b.next_delay()).collect();
        assert_eq!(delays[0], Duration::from_millis(10));
        assert_eq!(delays[1], Duration::from_millis(20));
        assert!(delays.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(*delays.last().unwrap(), Duration::from_secs(1));
        b.reset();
        assert_eq!(b.next_delay(), Duration::from_millis(10));
    }

    #[test]
    fn slots_block_at_the_limit_until_one_is_freed() {
        let slots = Arc::new(Slots::new(2));
        let a = slots.acquire();
        let _b = slots.acquire();
        let waiter = {
            let slots = slots.clone();
            std::thread::spawn(move || {
                let started = Instant::now();
                let _c = slots.acquire();
                started.elapsed()
            })
        };
        std::thread::sleep(Duration::from_millis(100));
        drop(a);
        assert!(waiter.join().unwrap() >= Duration::from_millis(90));
    }
}
