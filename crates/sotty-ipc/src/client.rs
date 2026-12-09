//! 客户端：`sotty` CLI 用。连接、写一行；request 再读一行回复。

use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::deadline::{is_timeout, until_deadline};
use crate::protocol::{encode_notification, encode_request};

/// notification 从连上到写完的总时限。hook 可能是同步执行的，Sotty 再慢也不能拖住 agent。
pub const NOTIFY_DEADLINE: Duration = Duration::from_millis(300);

/// 发一条 notification，不等回复。payload 要先用 [`crate::trim_payload`] 裁过。
/// 整次写入共用 [`NOTIFY_DEADLINE`]：每次 write 之前把超时设成剩下的时间（和服务端同一套
/// 重设循环，超时早醒也不会提前放弃），所以服务端读得再慢，这个函数也会在时限内返回（超时
/// 返回 `TimedOut`，消息作废）。
///
/// TODO(linux): Linux 上对端 backlog 满了时 connect 会一直阻塞（std 没有带超时的 connect）。
/// macOS 上这时直接返回错误。
pub fn notify(socket: &Path, method: &str, params: &impl Serialize) -> io::Result<()> {
    let deadline = Instant::now() + NOTIFY_DEADLINE;
    let stream = UnixStream::connect(socket)?;
    let mut buf: &[u8] = &encode_notification(method, params);
    // 超时（包括到期）统一报 TimedOut，消息作废。
    let timed_out = |err: io::Error| {
        if is_timeout(&err) {
            io::Error::new(io::ErrorKind::TimedOut, "notify deadline passed")
        } else {
            err
        }
    };
    while !buf.is_empty() {
        let written = until_deadline(&stream, deadline, UnixStream::set_write_timeout, || {
            let mut s = &stream;
            s.write(buf)
        });
        match written {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => buf = &buf[n..],
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(timed_out(err)),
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
    // 旧版 app 收到不认识的方法时不回复，直接断开。
    if line.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Sotty did not answer; it may be too old for this command. Update and restart Sotty.",
        ));
    }
    let reply: Value = serde_json::from_slice(&line)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("bad reply: {e}")))?;
    if let Some(message) = reply.pointer("/error/message") {
        return Err(io::Error::other(
            message.as_str().unwrap_or("error").to_owned(),
        ));
    }
    Ok(reply.get("result").cloned().unwrap_or(Value::Null))
}
