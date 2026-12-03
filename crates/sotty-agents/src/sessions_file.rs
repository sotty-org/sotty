//! Claude Code 的 `~/.claude/sessions/<pid>.json`（调研 §2.4，未文档化的内部格式）。
//!
//! 最便宜的 "pid → session id / 名字 / busy" 映射，不装 hook 也能用。格式随时可能变，所以
//! 每个字段都按可选处理，读不出来就当没有。
//!
//! **同一个目录里的 `<pid>.<hash>.key` 是凭据，绝不读取**：这里只会打开 `<pid>.json`。

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::AgentState;

/// 只取 Sotty 用得到的字段。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaudeSession {
    pub session_id: Option<String>,
    pub name: Option<String>,
    pub cwd: Option<String>,
    /// `busy` → Working，`idle` → Idle，其他不认识的值不给状态。
    pub state: Option<AgentState>,
}

/// `<sessions_dir>/<pid>.json`。路径只由 pid 拼出来，不可能指到 `.key` 文件。
pub fn path_for(sessions_dir: &Path, pid: u32) -> PathBuf {
    sessions_dir.join(format!("{pid}.json"))
}

/// 默认目录：`$CLAUDE_CONFIG_DIR/sessions`，没设时是 `~/.claude/sessions`。
pub fn default_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(dir).join("sessions"));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude/sessions"))
}

/// 文件很小（几百字节）。超过 64 KiB 就不是我们认识的格式，不读。
const MAX_BYTES: u64 = 64 * 1024;

/// 只打开一次，检查和读取都对着同一个 fd：
/// - `O_NOFOLLOW`：`<pid>.json` 是符号链接（比如指向旁边的 `.key`）时打开失败；
/// - `O_NONBLOCK`：它是 FIFO 时 open 不会卡住探测线程；
/// - 对 fd 做 fstat，不是普通文件、或者链接数不是 1（硬链接到 `.key` 也能绕过
///   `O_NOFOLLOW`）就不读；读的时候最多读上限加一个字节，读到超限就不认，
///   检查和读取之间文件被换掉、变大都不怕。
pub fn read(sessions_dir: &Path, pid: u32) -> Option<ClaudeSession> {
    let file = open(&path_for(sessions_dir, pid))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    parse(&bytes, pid)
}

/// 按 [`read`] 的规则打开。确认是只有一个链接的普通文件以后清掉 `O_NONBLOCK`，之后按普通
/// 的阻塞读来；`O_NOCTTY` 让路径万一是终端设备时也不会成为控制终端。
fn open(path: &Path) -> Option<std::fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return None;
    }
    let fd = file.as_raw_fd();
    // SAFETY: fd 属于活着的 file。
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) } < 0 {
        return None;
    }
    Some(file)
}

/// 解析文件内容。`pid` 字段和请求的 pid 对不上时（文件是别的进程的）不认。
pub fn parse(bytes: &[u8], pid: u32) -> Option<ClaudeSession> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    if value.get("pid").and_then(serde_json::Value::as_u64) != Some(u64::from(pid)) {
        return None;
    }
    let text = |key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    Some(ClaudeSession {
        session_id: text("sessionId"),
        name: text("name"),
        cwd: text("cwd"),
        state: match value.get("status").and_then(serde_json::Value::as_str) {
            Some("busy") => Some(AgentState::Working),
            Some("idle") => Some(AgentState::Idle),
            _ => None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_observed_shape() {
        let bytes = br#"{"pid":4242,"sessionId":"s-1","cwd":"/tmp/p","name":"my-app-3f","status":"busy","kind":"interactive"}"#;
        let got = parse(bytes, 4242).unwrap();
        assert_eq!(got.session_id.as_deref(), Some("s-1"));
        assert_eq!(got.name.as_deref(), Some("my-app-3f"));
        assert_eq!(got.state, Some(AgentState::Working));
        // pid 对不上、坏 JSON、不认识的 status。
        assert!(parse(bytes, 1).is_none());
        assert!(parse(b"{", 4242).is_none());
        assert_eq!(
            parse(br#"{"pid":4242,"status":"weird"}"#, 4242)
                .unwrap()
                .state,
            None
        );
    }

    #[test]
    fn only_the_json_file_is_ever_opened() {
        let tmp = tempfile::tempdir().unwrap();
        // 旁边放一个 key 文件：path_for 只会指向 <pid>.json。
        std::fs::write(tmp.path().join("4242.abcdef.key"), b"secret").unwrap();
        assert_eq!(path_for(tmp.path(), 4242), tmp.path().join("4242.json"));
        assert!(read(tmp.path(), 4242).is_none(), "no json file yet");
        std::fs::write(
            tmp.path().join("4242.json"),
            br#"{"pid":4242,"status":"idle"}"#,
        )
        .unwrap();
        assert_eq!(
            read(tmp.path(), 4242).unwrap().state,
            Some(AgentState::Idle)
        );
        // 过大的文件不读。
        std::fs::write(
            tmp.path().join("7.json"),
            vec![b' '; (MAX_BYTES + 1) as usize],
        )
        .unwrap();
        assert!(read(tmp.path(), 7).is_none());
    }

    /// 审查发现的 bug：之前 metadata 和 read 都跟随符号链接，把 `<pid>.json` 做成指向
    /// `.key` 的链接，key 文件就会被读进来。
    #[test]
    fn a_symlink_to_the_key_file_is_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let key = tmp.path().join("4242.abcdef.key");
        // 内容故意写成能解析的 JSON：只要被读到，read 就会返回 Some。
        std::fs::write(
            &key,
            br#"{"pid":4242,"status":"idle","peerToken":"secret"}"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(&key, tmp.path().join("4242.json")).unwrap();
        assert!(read(tmp.path(), 4242).is_none());
    }

    #[test]
    fn regular_files_are_read_in_blocking_mode() {
        use std::os::fd::AsRawFd;
        let tmp = tempfile::tempdir().unwrap();
        let path = path_for(tmp.path(), 4242);
        std::fs::write(&path, br#"{"pid":4242}"#).unwrap();
        let file = open(&path).unwrap();
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(flags & libc::O_NONBLOCK, 0);
    }

    /// 复查发现：硬链接不是符号链接，`O_NOFOLLOW` 拦不住。`<pid>.json` 硬链接到 `.key`
    /// 时链接数是 2，不读。
    #[test]
    fn a_hard_link_to_the_key_file_is_not_read() {
        let tmp = tempfile::tempdir().unwrap();
        let key = tmp.path().join("4242.abcdef.key");
        std::fs::write(
            &key,
            br#"{"pid":4242,"status":"idle","peerToken":"secret"}"#,
        )
        .unwrap();
        std::fs::hard_link(&key, tmp.path().join("4242.json")).unwrap();
        assert!(read(tmp.path(), 4242).is_none());
    }

    /// 审查发现的 bug：`<pid>.json` 是 FIFO 时，之前的 fs::read 会在 open 上永久阻塞探测线程。
    #[test]
    fn a_fifo_does_not_block_the_probe_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("4242.json");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let dir = tmp.path().to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read(&dir, 4242));
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("read returned instead of blocking on the FIFO");
        assert!(got.is_none());
    }
}
