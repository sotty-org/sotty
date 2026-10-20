//! 客户端：`kelp` CLI 用。连接、写一行；request 再读一行回复。

use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use crate::protocol::{encode_notification, encode_request};

/// 发一条 notification，不等回复。hook 每个事件都会调用，所以写超时很短。
pub fn notify(socket: &Path, method: &str, params: &impl Serialize) -> io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(Duration::from_millis(200)))?;
    stream.write_all(&encode_notification(method, params))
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
