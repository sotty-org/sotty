//! socket 服务端：一个线程，阻塞 accept，连接按顺序处理（hook 都是短连接，见设计草案 §6.1）。

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use log::{debug, warn};
use serde_json::Value;

use crate::MAX_MESSAGE_BYTES;
use crate::path::{instance_socket, latest_link, runtime_dir};
use crate::protocol::{Incoming, decode, encode_response};

/// 一个连接的读写超时。客户端是 hook，不能让一个卡住的连接堵住后面的上报。
const IO_TIMEOUT: Duration = Duration::from_secs(1);

pub struct Server {
    listener: UnixListener,
    path: PathBuf,
    link: PathBuf,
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
        point_link_at(&link, &path, pid)?;
        Ok(Server {
            listener,
            path,
            link,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 启动服务线程。`handler` 在服务线程上调用；对 request 返回 `Some(结果)`，
    /// 对 notification 的返回值会被忽略。
    pub fn spawn<H>(self, mut handler: H) -> io::Result<ServerHandle>
    where
        H: FnMut(Incoming) -> Option<Result<Value, String>> + Send + 'static,
    {
        let Server {
            listener,
            path,
            link,
        } = self;
        let handle = ServerHandle {
            path: path.clone(),
            link,
        };
        std::thread::Builder::new()
            .name("kelp-ipc".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    match stream {
                        Ok(stream) => {
                            if let Err(err) = serve(stream, &mut handler) {
                                debug!("ipc connection ended with error: {err}");
                            }
                        }
                        Err(err) => warn!("ipc accept failed on {}: {err}", path.display()),
                    }
                }
            })?;
        Ok(handle)
    }
}

/// 持有它期间 socket 有效；drop 时删掉 socket 文件，`kelp.sock` 还指向自己的话也一起删。
pub struct ServerHandle {
    path: PathBuf,
    link: PathBuf,
}

impl ServerHandle {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        if fs::read_link(&self.link).is_ok_and(|target| target == self.path) {
            let _ = fs::remove_file(&self.link);
        }
    }
}

fn serve<H>(stream: UnixStream, handler: &mut H) -> io::Result<()>
where
    H: FnMut(Incoming) -> Option<Result<Value, String>>,
{
    // macOS 上对端已经关闭的 socket 调 setsockopt 会返回 EINVAL。hook 发完 notification 就关，
    // 服务端 accept 得晚一点就会碰上，这时缓冲区里的数据照样能读，所以不能因此放弃连接。
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream.take(MAX_MESSAGE_BYTES as u64));
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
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

/// 建目录并确认它属于当前用户、权限是 0700。目录归别人所有时报错，不往里面放 socket。
fn prepare_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    let uid = unsafe { libc::geteuid() };
    if !meta.is_dir() || meta.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a directory owned by uid {uid}", dir.display()),
        ));
    }
    if meta.mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// 删掉已经没有进程在听的 `kelp-*.sock`（上次崩溃留下的）。连得上的说明实例还活着，留着。
fn remove_stale_sockets(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("kelp-") && name.ends_with(".sock")) {
            continue;
        }
        let path = entry.path();
        if UnixStream::connect(&path).is_err() {
            debug!("removing stale socket {}", path.display());
            let _ = fs::remove_file(&path);
        }
    }
}

/// 先建一个临时链接再 rename 覆盖，别的进程看到的 `kelp.sock` 要么是旧的、要么是新的。
fn point_link_at(link: &Path, target: &Path, pid: u32) -> io::Result<()> {
    let tmp = link.with_file_name(format!(".kelp.sock.{pid}.tmp"));
    let _ = fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    fs::rename(&tmp, link)
}
