//! Claude Code 的 `~/.claude/sessions/<pid>.json`（调研 §2.4，未文档化的内部格式）。
//!
//! 最便宜的 "pid → session id / 名字 / busy" 映射，不装 hook 也能用。格式随时可能变，所以
//! 每个字段都按可选处理，读不出来就当没有。
//!
//! **同一个目录里的 `<pid>.<hash>.key` 是凭据，绝不读取**：这里只会打开 `<pid>.json`。

use std::path::{Path, PathBuf};

use crate::AgentState;

/// 只取 Kelp 用得到的字段。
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

pub fn read(sessions_dir: &Path, pid: u32) -> Option<ClaudeSession> {
    let path = path_for(sessions_dir, pid);
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    parse(&std::fs::read(&path).ok()?, pid)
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
}
