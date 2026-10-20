//! OSC 7501（Program Status Protocol）的记录树。
//!
//! 规范 rev 0.4 加上两个 CLI 的实测行为（docs/research/recordings-2026-10-20.md）：
//! - `state=clear` 表示删掉这条记录（规范的状态列表里没有，但两个 CLI 退出时都会发）；
//! - `kind` 可选；`msg` 在任何状态下都可能出现；
//! - BEL 和 `ESC \` 两种终止符都要接受。

use kelp_core::{AgentState, BlockedKind, ProgramStatus, StatusChange};

use crate::base64;

/// 规范要求至少 64 条，最多 256 条，超出按 LRU 淘汰。
pub(crate) const MAX_RECORDS: usize = 256;
/// 整条报文的长度上限，超过整条丢弃。
pub(crate) const MAX_REPORT_BYTES: usize = 8 * 1024;
const MAX_ID_DEPTH: usize = 8;

/// `OSC 7501;?` 的应答（不含 `ESC ]` 和终止符）。
pub(crate) const QUERY_REPLY: &str =
    "7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth";

#[derive(Default)]
pub(crate) struct StatusStore {
    /// 按最近使用排序，最新的在最后。
    records: Vec<ProgramStatus>,
}

enum Report {
    Set(ProgramStatus),
    Clear(String),
}

impl StatusStore {
    pub(crate) fn records(&self) -> &[ProgramStatus] {
        &self.records
    }

    /// 处理一条报文（`7501;` 之后的部分）。不合法时整条丢弃，返回 None。
    pub(crate) fn apply(&mut self, body: &[u8]) -> Option<StatusChange> {
        if body.len() > MAX_REPORT_BYTES {
            return None;
        }
        match parse(body)? {
            Report::Set(rec) => {
                if let Some(i) = self.records.iter().position(|r| r.id == rec.id) {
                    self.records.remove(i);
                } else if self.records.len() >= MAX_RECORDS {
                    self.records.remove(0);
                }
                self.records.push(rec.clone());
                Some(StatusChange::Set(rec))
            }
            Report::Clear(id) => {
                let i = self.records.iter().position(|r| r.id == id)?;
                self.records.remove(i);
                Some(StatusChange::Removed { id })
            }
        }
    }

    /// OSC 133;A 或子进程退出：程序已经不在了，丢掉进行中的状态，保留 done 和 error。
    pub(crate) fn end_of_program(&mut self) -> Vec<StatusChange> {
        let mut changes = Vec::new();
        self.records.retain(|r| {
            let keep = matches!(r.state, AgentState::Done | AgentState::Error);
            if !keep {
                changes.push(StatusChange::Removed { id: r.id.clone() });
            }
            keep
        });
        changes
    }

    /// RIS。
    pub(crate) fn clear(&mut self) -> Option<StatusChange> {
        if self.records.is_empty() {
            return None;
        }
        self.records.clear();
        Some(StatusChange::Cleared)
    }
}

fn parse(body: &[u8]) -> Option<Report> {
    let body = std::str::from_utf8(body).ok()?;
    let mut state = None;
    let mut rec = ProgramStatus {
        id: String::new(),
        state: AgentState::Idle,
        kind: None,
        progress: None,
        app: None,
        title: None,
        msg: None,
    };
    for field in body.split(':') {
        let (key, value) = field.split_once('=')?;
        match key {
            "state" => {
                state = Some(match value {
                    "idle" => Some(AgentState::Idle),
                    "working" => Some(AgentState::Working),
                    "done" => Some(AgentState::Done),
                    "blocked" => Some(AgentState::Blocked),
                    "error" => Some(AgentState::Error),
                    "clear" => None,
                    _ => return None,
                })
            }
            "id" => {
                if value.split('/').count() > MAX_ID_DEPTH || value.chars().any(char::is_control) {
                    return None;
                }
                rec.id = value.to_string();
            }
            "kind" => {
                rec.kind = match value {
                    "permission" => Some(BlockedKind::Permission),
                    "question" => Some(BlockedKind::Question),
                    "auth" => Some(BlockedKind::Auth),
                    // 认不得的 kind 当作没有，不影响整条报文。
                    _ => None,
                }
            }
            "progress" => rec.progress = Some(value.parse::<u8>().ok().filter(|&p| p <= 100)?),
            "app" => {
                if value.chars().any(char::is_control) {
                    return None;
                }
                rec.app = Some(value.to_string());
            }
            "title" => rec.title = Some(decode_text(value)?),
            "msg" => rec.msg = Some(decode_text(value)?),
            // 未知字段忽略，给协议以后加字段留余地。
            _ => {}
        }
    }
    match state? {
        Some(s) => {
            rec.state = s;
            Some(Report::Set(rec))
        }
        None => Some(Report::Clear(rec.id)),
    }
}

/// base64 → UTF-8。含控制字符的拒收（整条丢弃），bidi 控制字符去掉。
fn decode_text(value: &str) -> Option<String> {
    let bytes = base64::decode(value.as_bytes())?;
    let text = String::from_utf8(bytes).ok()?;
    if text.chars().any(char::is_control) {
        return None;
    }
    Some(text.chars().filter(|c| !is_bidi_control(*c)).collect())
}

pub(crate) fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(s: &mut StatusStore, body: &str) -> Option<StatusChange> {
        s.apply(body.as_bytes())
    }

    #[test]
    fn claude_and_codex_reports() {
        let mut s = StatusStore::default();
        let msg = base64::encode("approve Bash: python3 x.py".as_bytes());
        let Some(StatusChange::Set(r)) = apply(
            &mut s,
            &format!("state=blocked:app=claude-code:kind=permission:msg={msg}"),
        ) else {
            panic!()
        };
        assert_eq!(
            (r.state, r.kind, r.app.as_deref(), r.msg.as_deref()),
            (
                AgentState::Blocked,
                Some(BlockedKind::Permission),
                Some("claude-code"),
                Some("approve Bash: python3 x.py")
            )
        );
        // Codex 的 blocked 没有 kind；同一个 id（根）覆盖原记录。
        apply(&mut s, "state=blocked:app=codex").unwrap();
        assert_eq!(s.records().len(), 1);
        assert_eq!(s.records()[0].kind, None);
        assert_eq!(
            apply(&mut s, "state=clear"),
            Some(StatusChange::Removed { id: String::new() })
        );
        assert!(s.records().is_empty());
        assert_eq!(apply(&mut s, "state=clear"), None);
    }

    #[test]
    fn rejects_bad_reports() {
        let mut s = StatusStore::default();
        assert!(apply(&mut s, "app=x").is_none(), "没有 state");
        assert!(apply(&mut s, "state=sleeping").is_none());
        assert!(apply(&mut s, "state=idle:msg=@@@").is_none(), "base64 非法");
        let ctrl = base64::encode(b"a\x1bb");
        assert!(
            apply(&mut s, &format!("state=idle:msg={ctrl}")).is_none(),
            "含控制字符"
        );
        assert!(apply(&mut s, "state=idle:progress=101").is_none());
        assert!(
            apply(&mut s, "state=idle:id=a/b/c/d/e/f/g/h/i").is_none(),
            "超过 8 层"
        );
        assert!(s.apply(&vec![b'x'; MAX_REPORT_BYTES + 1]).is_none());
        let bidi = base64::encode("a\u{202e}b".as_bytes());
        let Some(StatusChange::Set(r)) = apply(&mut s, &format!("state=idle:title={bidi}")) else {
            panic!()
        };
        assert_eq!(r.title.as_deref(), Some("ab"));
    }

    #[test]
    fn lru_and_lifecycle() {
        let mut s = StatusStore::default();
        for i in 0..MAX_RECORDS + 5 {
            apply(&mut s, &format!("state=working:id=task/{i}")).unwrap();
        }
        assert_eq!(s.records().len(), MAX_RECORDS);
        assert_eq!(s.records()[0].id, "task/5");
        apply(&mut s, "state=done:id=task/7").unwrap();
        apply(&mut s, "state=error:id=task/8").unwrap();
        let removed = s.end_of_program();
        assert_eq!(removed.len(), MAX_RECORDS - 2);
        assert_eq!(
            s.records()
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            ["task/7", "task/8"]
        );
        assert_eq!(s.clear(), Some(StatusChange::Cleared));
        assert_eq!(s.clear(), None);
    }
}
