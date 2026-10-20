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
use std::sync::{Arc, Mutex};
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
    lock: InstanceLock,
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
        // 先拿到自己的实例锁，别的实例据此知道这个 socket 的主人还活着。
        let lock = InstanceLock::acquire(&lock_path(&path))?;
        remove_stale_sockets(dir);
        // 同一个 pid 留下的旧文件（上次崩溃、pid 被复用）直接删掉。
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        // kelp.sock 只是给 Kelp 外面的 kelp 命令找最新实例用的，更新失败不影响这个实例本身。
        if let Err(err) = with_link_lock(dir, || point_link_at(&link, &path, pid)) {
            warn!(
                "could not point {} at {}: {err}",
                link.display(),
                path.display()
            );
        }
        Ok(Server {
            listener,
            path,
            link,
            dir: dir.to_owned(),
            lock,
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
            lock,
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
            lock,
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
        // 满了就接下来马上关掉：accept 线程不能停下来等，否则内核的 backlog 会塞满，之后的
        // connect 直接被拒，新启动的实例还会把这个活着的实例当成陈旧的。
        let Some(slot) = slots.try_acquire() else {
            debug!("ipc busy ({MAX_CONNECTIONS} connections), dropping one");
            drop(stream);
            continue;
        };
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
    /// 持有到最后；进程崩溃时内核会释放它，别的实例就能判定这里的 socket 已经陈旧。
    lock: InstanceLock,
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
        let _ = fs::remove_file(&self.lock.path);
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
    let mut writer = DeadlineWriter {
        stream: stream.try_clone()?,
        deadline,
        set: UnixStream::set_write_timeout,
    };
    let reader = DeadlineReader {
        stream,
        deadline,
        set: UnixStream::set_read_timeout,
    };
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
            writer.write_all(&encode_response(&id, result))?;
        }
    }
}

/// 每次读之前把超时设成离截止时间还剩多少，这样整个连接的总时长有上限，而不是每次读各算各的。
struct DeadlineReader {
    stream: UnixStream,
    deadline: Instant,
    /// 设读超时，就是 `UnixStream::set_read_timeout`；测试换成提前醒的。
    set: fn(&UnixStream, Option<Duration>) -> io::Result<()>,
}

impl Read for DeadlineReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let stream = &self.stream;
        until_deadline(stream, self.deadline, self.set, || {
            let mut s = stream;
            s.read(buf)
        })
    }
}

/// 写的那一半：和 [`DeadlineReader`] 一样，每次写之前把超时设成离截止时间还剩多少。回复
/// 可能比 socket 缓冲区大，`write_all` 会分几次写，每次都重新设。
struct DeadlineWriter {
    stream: UnixStream,
    deadline: Instant,
    /// 设写超时，就是 `UnixStream::set_write_timeout`；测试换成提前醒的。
    set: fn(&UnixStream, Option<Duration>) -> io::Result<()>,
}

impl Write for DeadlineWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let stream = &self.stream;
        until_deadline(stream, self.deadline, self.set, || {
            let mut s = stream;
            s.write(buf)
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 设好超时后做一次读或写。超时可能比截止时间早一点醒（Linux 的 SO_RCVTIMEO、SO_SNDTIMEO
/// 按 jiffies 计，会早不到一个 tick）：没到截止时间就重设超时再做，到了由 set_timeout 报
/// TimedOut。
fn until_deadline<T>(
    stream: &UnixStream,
    deadline: Instant,
    set: fn(&UnixStream, Option<Duration>) -> io::Result<()>,
    mut op: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    loop {
        set_timeout(stream, deadline, set)?;
        match op() {
            Err(err) if is_timeout(&err) && Instant::now() < deadline => continue,
            result => return result,
        }
    }
}

/// 读写超时：macOS、Linux 上是 WouldBlock（EAGAIN），Windows 上是 TimedOut。
fn is_timeout(err: &io::Error) -> bool {
    matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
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
    // SO_RCVTIMEO 是 timeval，std 把不足 1 µs 的部分舍掉：向上取整到微秒，超时就不会比
    // 截止时间早。
    let left = Duration::from_micros(
        left.as_nanos()
            .div_ceil(1000)
            .try_into()
            .unwrap_or(u64::MAX),
    );
    // macOS 上对端已经关闭的 socket 调 setsockopt 会返回 EINVAL，缓冲区里的数据照样能读完，
    // 所以这里的错误不能让连接作废。
    let _ = set(stream, Some(left));
    Ok(())
}

/// 计数信号量，限制同时处理的连接数。
struct Slots {
    used: Mutex<usize>,
    max: usize,
}

struct Slot(Arc<Slots>);

impl Slots {
    fn new(max: usize) -> Self {
        Slots {
            used: Mutex::new(0),
            max,
        }
    }

    /// 有空位就占一个，满了返回 None，不等。
    fn try_acquire(self: &Arc<Self>) -> Option<Slot> {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        if *used >= self.max {
            return None;
        }
        *used += 1;
        Some(Slot(self.clone()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut used = self.0.used.lock().unwrap_or_else(|e| e.into_inner());
        *used -= 1;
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

/// 每个实例在整个生命周期里对 `kelp-<pid>.lock` 持有排他的 flock，进程退出或崩溃时由内核释放。
struct InstanceLock {
    path: PathBuf,
    _file: File,
}

impl InstanceLock {
    /// 拿到排他锁才返回。两种竞态要处理：
    /// - 别的实例正持着这把锁做陈旧清理（pid 被复用时会碰上）：短暂重试，等它删完；
    /// - 锁文件在我们 open 之后、flock 之前被别人删了：手里的 fd 指向一个已经不在路径上的
    ///   inode，锁了也没用。用 fstat 比对路径上的 inode，不一致就重开再来。
    fn acquire(path: &Path) -> io::Result<InstanceLock> {
        for _ in 0..50 {
            let file = open_lock_file(path)?;
            if !try_flock(&file)? {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            if same_inode(&file, path) {
                return Ok(InstanceLock {
                    path: path.to_owned(),
                    _file: file,
                });
            }
        }
        Err(io::Error::new(
            ErrorKind::AddrInUse,
            format!("{} is held by a running instance", path.display()),
        ))
    }
}

/// fd 指向的文件还是不是 `path` 上的那个（没被删、没被换）。
fn same_inode(file: &File, path: &Path) -> bool {
    match (file.metadata(), fs::metadata(path)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

fn lock_path(socket: &Path) -> PathBuf {
    socket.with_extension("lock")
}

fn open_lock_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)
}

/// 非阻塞地拿排他锁。拿到返回 true；被别人持有返回 false。
fn try_flock(file: &File) -> io::Result<bool> {
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(false)
    } else {
        Err(err)
    }
}

/// socket 的主人是不是已经不在了。返回 `Some` 表示陈旧，里面是（有锁文件时）我们拿到的
/// 那把锁：调用方要持着它完成删除，免得删到一个刚刚拿到锁的新实例头上。
///
/// 有锁文件就看锁：拿得到说明主人已经退出（锁随进程释放），拿不到说明它还活着，哪怕它忙得
/// 暂时接不了连接。没有锁文件（旧版本留下的）才退回去看 connect：只有连接被拒、文件不在才算陈旧。
fn probe_stale(socket: &Path) -> Option<Option<File>> {
    let lock = lock_path(socket);
    if lock.exists() {
        let file = open_lock_file(&lock).ok()?;
        return (try_flock(&file).ok()? && same_inode(&file, &lock)).then_some(Some(file));
    }
    match UnixStream::connect(socket) {
        Ok(_) => None,
        Err(err) => matches!(
            err.kind(),
            ErrorKind::ConnectionRefused | ErrorKind::NotFound
        )
        .then_some(None),
    }
}

fn is_stale(socket: &Path) -> bool {
    probe_stale(socket).is_some()
}

/// 删掉已经没有进程在听的 `kelp-*.sock`（上次崩溃留下的），删除时持着它的锁。
fn remove_stale_sockets(dir: &Path) {
    for path in instance_sockets(dir) {
        if let Some(_held) = probe_stale(&path) {
            debug!("removing stale socket {}", path.display());
            let _ = fs::remove_file(&path);
            let _ = fs::remove_file(lock_path(&path));
        }
    }
}

fn live_instances(dir: &Path) -> Vec<PathBuf> {
    instance_sockets(dir)
        .into_iter()
        .filter(|p| !is_stale(p))
        .collect()
}

/// 改 `kelp.sock` 时持有目录里的锁文件，几个实例同时启动、退出时不会互相覆盖。
/// 不阻塞等待：最多重试约 0.5 s，拿不到就放弃这次更新（Drop 在主线程上调用，退出不能卡住）。
fn with_link_lock<R>(dir: &Path, f: impl FnOnce() -> io::Result<R>) -> io::Result<R> {
    let lock = open_lock_file(&dir.join(".kelp.sock.lock"))?;
    for _ in 0..50 {
        if try_flock(&lock)? {
            // 文件关闭时锁自动释放。
            return f();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(io::Error::new(
        ErrorKind::WouldBlock,
        "kelp.sock lock is busy",
    ))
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

    /// 复查要求：读超时比截止时间早醒（Linux 按 jiffies 计）时不能提前切断连接。这里的
    /// 读超时每次最多 20 ms，远早于 300 ms 的截止时间：读要一直等到截止时间才以超时结束。
    #[test]
    fn an_early_read_timeout_does_not_end_the_connection_before_the_deadline() {
        fn early(stream: &UnixStream, t: Option<Duration>) -> io::Result<()> {
            stream.set_read_timeout(t.map(|t| t.min(Duration::from_millis(20))))
        }
        let (stream, _peer) = UnixStream::pair().unwrap();
        let started = Instant::now();
        let deadline = started + Duration::from_millis(300);
        let mut reader = DeadlineReader {
            stream,
            deadline,
            set: early,
        };
        let err = reader.read(&mut [0u8; 8]).unwrap_err();
        assert!(is_timeout(&err), "{err}");
        assert!(Instant::now() >= deadline, "{:?}", started.elapsed());
    }

    /// 复查建议：写的一半也不能因为超时早醒而提前切断。对端不读，缓冲区写满以后每次写最多
    /// 等 20 ms，要一直写到截止时间才以超时结束。
    #[test]
    fn an_early_write_timeout_does_not_end_the_connection_before_the_deadline() {
        fn early(stream: &UnixStream, t: Option<Duration>) -> io::Result<()> {
            stream.set_write_timeout(t.map(|t| t.min(Duration::from_millis(20))))
        }
        let (stream, _peer) = UnixStream::pair().unwrap();
        let started = Instant::now();
        let deadline = started + Duration::from_millis(300);
        let mut writer = DeadlineWriter {
            stream,
            deadline,
            set: early,
        };
        let err = writer.write_all(&vec![0u8; 16 << 20]).unwrap_err();
        assert!(is_timeout(&err), "{err}");
        assert!(Instant::now() >= deadline, "{:?}", started.elapsed());
    }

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
    fn acquire_waits_for_a_brief_holder_instead_of_failing() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("kelp-1.lock");
        // 模拟别的实例正持着锁做陈旧清理。
        let holder = open_lock_file(&path).unwrap();
        assert!(try_flock(&holder).unwrap());
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(holder);
        });
        let started = Instant::now();
        let lock = InstanceLock::acquire(&path).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(90));
        assert!(same_inode(&lock._file, &path));
        release.join().unwrap();
    }

    #[test]
    fn a_lock_file_removed_or_replaced_under_us_is_detected() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("kelp-2.lock");
        let file = open_lock_file(&path).unwrap();
        assert!(same_inode(&file, &path));
        fs::remove_file(&path).unwrap();
        assert!(!same_inode(&file, &path), "deleted");
        let _replacement = open_lock_file(&path).unwrap();
        assert!(!same_inode(&file, &path), "replaced by a new file");
        // acquire 重开之后拿到的是路径上现在那个文件。
        let lock = InstanceLock::acquire(&path).unwrap();
        assert!(same_inode(&lock._file, &path));
    }

    #[test]
    fn slots_refuse_at_the_limit_and_free_on_drop() {
        let slots = Arc::new(Slots::new(2));
        let a = slots.try_acquire().unwrap();
        let _b = slots.try_acquire().unwrap();
        assert!(slots.try_acquire().is_none(), "full");
        drop(a);
        assert!(slots.try_acquire().is_some());
    }
}
