//! 连接的总期限：每次读写之前把超时设成离截止时间还剩多少，这样整个连接的总时长有上限，
//! 而不是每次读写各算各的。服务端和客户端（`notify`）共用。

use std::io::{self, ErrorKind};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// 设好超时后做一次读或写。超时可能比截止时间早一点醒（Linux 的 SO_RCVTIMEO、SO_SNDTIMEO
/// 按 jiffies 计，会早不到一个 tick）：没到截止时间就重设超时再做，到了由 set_timeout 报
/// TimedOut。
pub(crate) fn until_deadline<T>(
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
pub(crate) fn is_timeout(err: &io::Error) -> bool {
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
