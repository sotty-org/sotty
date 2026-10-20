//! 客户端：`kelp` CLI 用。连接、写一行；request 再读一行回复。

use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::protocol::{encode_notification, encode_request};

/// notification 从连上到写完的总时限。hook 可能是同步执行的，Kelp 再慢也不能拖住 agent。
pub const NOTIFY_DEADLINE: Duration = Duration::from_millis(300);

/// 发一条 notification，不等回复。payload 要先用 [`crate::trim_payload`] 裁过。
/// 整次写入共用 [`NOTIFY_DEADLINE`]：每次 write 之前把超时设成剩下的时间，所以服务端读得
/// 再慢，这个函数也会在时限内返回（超时返回 `TimedOut`，消息作废）。
///
/// TODO(linux): Linux 上对端 backlog 满了时 connect 会一直阻塞（std 没有带超时的 connect）。
/// macOS 上这时直接返回错误。
pub fn notify(socket: &Path, method: &str, params: &impl Serialize) -> io::Result<()> {
    let deadline = Instant::now() + NOTIFY_DEADLINE;
    let mut stream = UnixStream::connect(socket)?;
    let mut buf: &[u8] = &encode_notification(method, params);
    while !buf.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "notify deadline passed",
            ));
        }
        stream.set_write_timeout(Some(left))?;
        match stream.write(buf) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => buf = &buf[n..],
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            // 写超时在 macOS 上报 WouldBlock（EAGAIN），统一当成超时。
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "notify deadline passed",
                ));
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// 发一条 request 并等回复，返回 `result`。服务端回了 `error` 时转成 `io::Error`。
pub fn request(
    socket: &Path,
    method: &str,
    params: &impl Serialize,
    timeout: Duration,
) -> io::Result<Value> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(timeout))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.write_all(&encode_request(method, params, 1))?;
    stream.shutdown(Shutdown::Write)?;
    let mut line = Vec::new();
    BufReader::new(stream).read_until(b'\n', &mut line)?;
    let reply: Value = serde_json::from_slice(&line)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("bad reply: {e}")))?;
    if let Some(message) = reply.pointer("/error/message") {
        return Err(io::Error::other(
            message.as_str().unwrap_or("error").to_owned(),
        ));
    }
    Ok(reply.get("result").cloned().unwrap_or(Value::Null))
}
