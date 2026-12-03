//! OSC 7501（Program Status Protocol）的记录树。
//!
//! 字段规则、长度上限和取值字母表按规范（https://www.superlogical.com/rex/docs/build/program-status），
//! 和 Ghostty `src/terminal/osc/parsers/program_status.zig`（@765ea37）逐条对过；
//! 两个 CLI 的实测行为见 docs/research/recordings-2026-10-20.md。要点：
//! - 单个字段宽松：没有 `=` 的、键不认识的、值里有字母表以外字节的，跳过这一项，不影响整条；
//!   所以 `state=idle:` 这种末尾多一个冒号的也收；
//! - 整条报文严格：缺 `state` 或 `state` 不认识、任一键或值超长、id 不合法、title/msg 解不开，整条丢弃；
//! - 同一个键出现多次，取最后一个；
//! - `state=clear` 删掉这条记录和它下面的所有记录，不带 id 就是全部删掉；
//! - BEL 和 `ESC \` 两种终止符都要接受。

use sotty_core::{AgentState, BlockedKind, ProgramStatus, StatusChange};

use crate::base64;

/// 规范要求至少 64 条，最多 256 条，超出按 LRU 淘汰。
pub(crate) const MAX_RECORDS: usize = 256;
/// 整条报文（`7501;` 之后的部分）的长度上限，超过整条丢弃：整个序列最长 4096 字节，
/// 减去 `ESC ] 7501 ;` 和较长的终止符 `ESC \`。
pub(crate) const MAX_REPORT_BYTES: usize = 4096 - 7 - 2;
const MAX_KEY: usize = 16;
const MAX_ID: usize = 128;
const MAX_ID_SEGMENT: usize = 32;
const MAX_ID_DEPTH: usize = 8;
const MAX_APP: usize = 32;
const MAX_TITLE_ENCODED: usize = 256;
const MAX_TITLE: usize = 192;
const MAX_MSG_ENCODED: usize = 2732;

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

/// `id` 是 `parent` 本身或者在它下面。空的 `parent` 是根，所有记录都在它下面。
fn under(id: &str, parent: &str) -> bool {
    parent.is_empty()
        || id == parent
        || id
            .strip_prefix(parent)
            .is_some_and(|rest| rest.starts_with('/'))
}

impl StatusStore {
    /// 记录占的字节（按容量，字符串按长度），见 `Terminal::memory_stats`。
    pub(crate) fn heap_bytes(&self) -> usize {
        self.records.capacity() * size_of::<ProgramStatus>()
            + self
                .records
                .iter()
                .map(|r| {
                    r.id.len()
                        + [&r.app, &r.title, &r.msg]
                            .iter()
                            .map(|f| f.as_ref().map_or(0, String::len))
                            .sum::<usize>()
                })
                .sum::<usize>()
    }

    pub(crate) fn records(&self) -> &[ProgramStatus] {
        &self.records
    }

    /// 处理一条报文（`7501;` 之后的部分）。不合法时整条丢弃，返回空。
    /// 一条报文可能带来几个变化：LRU 淘汰掉的旧记录、clear 删掉的一棵子树。
    pub(crate) fn apply(&mut self, body: &[u8]) -> Vec<StatusChange> {
        if body.len() > MAX_REPORT_BYTES {
            return Vec::new();
        }
        let Some(report) = parse(body) else {
            return Vec::new();
        };
        let mut changes = Vec::new();
        match report {
            Report::Set(rec) => {
                if let Some(i) = self.records.iter().position(|r| r.id == rec.id) {
                    self.records.remove(i);
                } else if self.records.len() >= MAX_RECORDS {
                    let gone = self.records.remove(0);
                    changes.push(StatusChange::Removed { id: gone.id });
                }
                self.records.push(rec.clone());
                changes.push(StatusChange::Set(rec));
            }
            Report::Clear(id) if id.is_empty() => {
                if !self.records.is_empty() {
                    self.records.clear();
                    changes.push(StatusChange::Cleared);
                }
            }
            Report::Clear(id) => self.records.retain(|r| {
                let gone = under(&r.id, &id);
                if gone {
                    changes.push(StatusChange::Removed { id: r.id.clone() });
                }
                !gone
            }),
        }
        changes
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

/// 名字（`app` 和 id 的每一段）能用的字节；值还可以多用 `,/=`（base64 也在里面）。
fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-')
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_name_byte)
}

fn is_value(s: &str) -> bool {
    s.bytes()
        .all(|b| is_name_byte(b) || matches!(b, b',' | b'/' | b'='))
}

fn valid_id(id: &str) -> Option<()> {
    if id.len() > MAX_ID || id.split('/').count() > MAX_ID_DEPTH {
        return None;
    }
    id.split('/')
        .all(|seg| seg.len() <= MAX_ID_SEGMENT && is_name(seg))
        .then_some(())
}

fn parse(body: &[u8]) -> Option<Report> {
    let body = std::str::from_utf8(body).ok()?;
    let (mut state, mut id, mut kind, mut progress, mut app, mut title, mut msg) =
        (None, None, None, None, None, None, None);
    for pair in body.split(':') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let key = key.trim_ascii();
        if key.len() > MAX_KEY {
            return None;
        }
        let value = value.trim_ascii();
        if !is_value(value) {
            continue;
        }
        match key {
            "state" => state = Some(value),
            "id" => {
                valid_id(value)?;
                id = Some(value);
            }
            "kind" => kind = Some(value),
            "progress" => progress = Some(value),
            "app" if value.len() > MAX_APP => return None,
            "app" => app = Some(value),
            "title" if value.len() > MAX_TITLE_ENCODED => return None,
            "title" => title = Some(value),
            "msg" if value.len() > MAX_MSG_ENCODED => return None,
            "msg" => msg = Some(value),
            // 未知字段忽略，给协议以后加字段留余地。
            _ => {}
        }
    }
    let title = match title {
        Some(v) => decode_text(v)?,
        None => None,
    };
    if title.as_ref().is_some_and(|t| t.len() > MAX_TITLE) {
        return None;
    }
    let msg = match msg {
        Some(v) => decode_text(v)?,
        None => None,
    };
    let state = match state? {
        "idle" => AgentState::Idle,
        "working" => AgentState::Working,
        "done" => AgentState::Done,
        "blocked" => AgentState::Blocked,
        "error" => AgentState::Error,
        "clear" => return Some(Report::Clear(id.unwrap_or_default().to_string())),
        _ => return None,
    };
    Some(Report::Set(ProgramStatus {
        id: id.unwrap_or_default().to_string(),
        state,
        // 认不得的 kind 当作没有；只有 blocked 才看 kind。
        kind: match (state, kind) {
            (AgentState::Blocked, Some("permission")) => Some(BlockedKind::Permission),
            (AgentState::Blocked, Some("question")) => Some(BlockedKind::Question),
            (AgentState::Blocked, Some("auth")) => Some(BlockedKind::Auth),
            _ => None,
        },
        // 只有 working 和 blocked 才有进度；不是 0–100 的整数当作没有（不确定的进度）。
        progress: match state {
            AgentState::Working | AgentState::Blocked => progress.and_then(parse_progress),
            _ => None,
        },
        app: app.filter(|a| is_name(a)).map(str::to_string),
        title,
        msg,
    }))
}

fn parse_progress(v: &str) -> Option<u8> {
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    v.parse::<u32>().ok().filter(|&p| p <= 100).map(|p| p as u8)
}

/// base64 → UTF-8。解不开、不是 UTF-8、含控制字符的拒收（整条丢弃）；bidi 控制字符去掉；
/// 空的当作没有（返回 `Some(None)`）。
fn decode_text(value: &str) -> Option<Option<String>> {
    if value.is_empty() {
        return Some(None);
    }
    let bytes = base64::decode(value.as_bytes())?;
    let text = String::from_utf8(bytes).ok()?;
    if text.chars().any(char::is_control) {
        return None;
    }
    let text: String = text.chars().filter(|c| !is_bidi_control(*c)).collect();
    Some((!text.is_empty()).then_some(text))
}

pub(crate) fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// 导出、导入（`crate::handoff`）：记录按原来的先后。
impl StatusStore {
    pub(crate) fn export(&self, out: &mut crate::handoff::Out) {
        use sotty_core::{AgentState, BlockedKind};
        out.u(self.records.len() as u64);
        for s in &self.records {
            let ProgramStatus {
                id,
                state,
                kind,
                progress,
                app,
                title,
                msg,
            } = s;
            out.str(id);
            out.u(match state {
                AgentState::Idle => 0,
                AgentState::Working => 1,
                AgentState::Blocked => 2,
                AgentState::Done => 3,
                AgentState::Error => 4,
            });
            out.u(match kind {
                None => 0,
                Some(BlockedKind::Permission) => 1,
                Some(BlockedKind::Question) => 2,
                Some(BlockedKind::Auth) => 3,
            });
            out.u(progress.map_or(0, |p| u64::from(p) + 1));
            out.opt_str(app.as_deref());
            out.opt_str(title.as_deref());
            out.opt_str(msg.as_deref());
        }
    }

    pub(crate) fn import(r: &mut crate::handoff::In) -> crate::handoff::Result<StatusStore> {
        use crate::handoff::corrupt;
        use sotty_core::{AgentState, BlockedKind};
        let n = r.usize()?;
        let mut records = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            let id = r.str()?.to_owned();
            let state = match r.u()? {
                0 => AgentState::Idle,
                1 => AgentState::Working,
                2 => AgentState::Blocked,
                3 => AgentState::Done,
                4 => AgentState::Error,
                _ => return corrupt("bad program state"),
            };
            let kind = match r.u()? {
                0 => None,
                1 => Some(BlockedKind::Permission),
                2 => Some(BlockedKind::Question),
                3 => Some(BlockedKind::Auth),
                _ => return corrupt("bad blocked kind"),
            };
            let progress = match r.upto(101)? {
                0 => None,
                p => Some(p as u8 - 1),
            };
            records.push(ProgramStatus {
                id,
                state,
                kind,
                progress,
                app: r.opt_str()?.map(str::to_owned),
                title: r.opt_str()?.map(str::to_owned),
                msg: r.opt_str()?.map(str::to_owned),
            });
        }
        Ok(StatusStore { records })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只关心最后一个变化（大多数报文只有一个）。
    fn apply(s: &mut StatusStore, body: &str) -> Option<StatusChange> {
        s.apply(body.as_bytes()).pop()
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
        // 不带 id 的 clear 删掉全部记录。
        assert_eq!(apply(&mut s, "state=clear"), Some(StatusChange::Cleared));
        assert!(s.records().is_empty());
        assert_eq!(apply(&mut s, "state=clear"), None);
    }

    #[test]
    fn rejects_bad_reports() {
        let mut s = StatusStore::default();
        assert!(apply(&mut s, "app=x").is_none(), "没有 state");
        assert!(apply(&mut s, "state=sleeping").is_none());
        assert!(apply(&mut s, "state=idle:msg=A").is_none(), "base64 解不开");
        let ctrl = base64::encode(b"a\x1bb");
        assert!(
            apply(&mut s, &format!("state=idle:msg={ctrl}")).is_none(),
            "含控制字符"
        );
        assert!(apply(&mut s, "state=idle:id=a//b").is_none(), "空的 id 段");
        assert!(
            apply(&mut s, "state=idle:id=a/b/c/d/e/f/g/h/i").is_none(),
            "超过 8 层"
        );
        assert!(s.apply(&vec![b'x'; MAX_REPORT_BYTES + 1]).is_empty());
        assert!(
            apply(
                &mut s,
                &format!("state=idle:app={}", "a".repeat(MAX_APP + 1))
            )
            .is_none(),
            "app 超长"
        );
        assert!(
            apply(&mut s, &format!("state=idle:{}=1", "k".repeat(MAX_KEY + 1))).is_none(),
            "键超长"
        );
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

    /// 回归（M2 审查问题 5）：id 和 app 只能用名字字母表，bidi 字符进不来；
    /// 单个坏字段跳过（包括末尾多出来的冒号）；clear 删整棵子树；LRU 淘汰发 Removed。
    #[test]
    fn spec_field_rules() {
        let mut s = StatusStore::default();
        // 末尾冒号、没有 = 的项、未知字段：都跳过。
        let Some(StatusChange::Set(r)) = apply(&mut s, "state=idle:") else {
            panic!()
        };
        assert_eq!(r.state, AgentState::Idle);
        assert!(apply(&mut s, "state=working:oops:future=yes:id=a").is_some());
        // 同一个键取最后一个。
        let Some(StatusChange::Set(r)) = apply(&mut s, "state=idle:state=done:id=a") else {
            panic!()
        };
        assert_eq!(r.state, AgentState::Done);
        // app 里有 bidi 或别的非名字字符：这一项跳过（当作没有 app），报文照收。
        let Some(StatusChange::Set(r)) = apply(&mut s, "state=idle:app=cl\u{202e}de") else {
            panic!()
        };
        assert_eq!(r.app, None);
        // id 里有 bidi：值里有字母表以外的字节，这一项跳过；剩下没有 id，就是根记录。
        let Some(StatusChange::Set(r)) = apply(&mut s, "state=idle:id=x\u{2066}y") else {
            panic!()
        };
        assert_eq!(r.id, "");
        // id 字母表以内但段不合法（空段）：整条丢弃，免得 clear 落到根上删掉全部。
        assert!(apply(&mut s, "state=clear:id=a/").is_none());
        // kind 只在 blocked 时有效，progress 只在 working/blocked 时有效。
        let Some(StatusChange::Set(r)) =
            apply(&mut s, "state=idle:kind=permission:progress=5:id=k")
        else {
            panic!()
        };
        assert_eq!((r.kind, r.progress), (None, None));
        let Some(StatusChange::Set(r)) = apply(&mut s, "state=working:progress=101:id=k") else {
            panic!()
        };
        assert_eq!(r.progress, None, "超出范围当作不确定的进度");
        // 空的 title 当作没有。
        let Some(StatusChange::Set(r)) = apply(&mut s, "state=idle:title=:id=k") else {
            panic!()
        };
        assert_eq!(r.title, None);

        // clear 删掉这条和它下面的所有记录，不碰前缀相同的兄弟。
        let mut s = StatusStore::default();
        for id in ["deploy", "deploy/us", "deploy/us/1", "deployx", "other"] {
            apply(&mut s, &format!("state=working:id={id}")).unwrap();
        }
        let changes = s.apply(b"state=clear:id=deploy");
        assert_eq!(
            changes,
            ["deploy", "deploy/us", "deploy/us/1"]
                .map(|id| StatusChange::Removed { id: id.into() })
        );
        assert_eq!(
            s.records()
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            ["deployx", "other"]
        );
        // 不带 id 的 clear 删掉全部。
        assert_eq!(s.apply(b"state=clear"), [StatusChange::Cleared]);
        assert!(s.apply(b"state=clear").is_empty());

        // LRU 淘汰：先发被淘汰记录的 Removed，再发新记录的 Set。
        let mut s = StatusStore::default();
        for i in 0..MAX_RECORDS {
            apply(&mut s, &format!("state=working:id=t{i}")).unwrap();
        }
        let changes = s.apply(b"state=working:id=new");
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0], StatusChange::Removed { id: "t0".into() });
        assert!(matches!(&changes[1], StatusChange::Set(r) if r.id == "new"));
    }
}
