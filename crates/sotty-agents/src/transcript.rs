//! agent CLI 自己写的会话记录（JSONL，只追加）→ 聊天条目，给手机的聊天视图用。
//!
//! Claude Code：`~/.claude/projects/<目录>/<session>.jsonl`；Codex：
//! `~/.codex/sessions/YYYY/MM/DD/rollout-…-<session>.jsonl`。两个都是未文档化的内部格式，每个字段都按
//! 可选处理，认不出来的行跳过。只读这两个文件，同目录的凭据文件不碰。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::AgentKind;

/// 聊天里的一条。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// 用户敲进去的消息（斜杠命令写成 `/name args`）。
    User(String),
    /// agent 的回答（Markdown）。
    Agent(String),
    /// 一次工具调用：工具名和一行说明（命令、文件、搜索词）。
    Tool { name: String, detail: String },
    /// 一轮结束。
    Done,
}

const TEXT_MAX: usize = 32 * 1024;
const DETAIL_MAX: usize = 200;
/// 第一次读只从文件尾部往前读这么多，长会话不整份读进来。
const TAIL_BYTES: u64 = 8 << 20;
/// 一行超过这么长（多半是 base64 图片）就整行丢掉。
const LINE_MAX: usize = 4 << 20;

/// 这个会话的记录文件；还没写出来时为 None。
pub fn locate(kind: &AgentKind, session: &str, home: &Path) -> Option<PathBuf> {
    if !crate::resume::is_session_id(session) {
        return None;
    }
    match kind {
        AgentKind::Claude => {
            let root = std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude"))
                .join("projects");
            let name = format!("{session}.jsonl");
            std::fs::read_dir(root)
                .ok()?
                .flatten()
                .map(|dir| dir.path().join(&name))
                .find(|p| p.is_file())
        }
        AgentKind::Codex => {
            let suffix = format!("-{session}.jsonl");
            codex_days(home).find_map(|day| {
                rollouts(&day).find(|f| {
                    f.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(&suffix))
                })
            })
        }
        _ => None,
    }
}

/// 在 `since` 之后写过、最后几条用户消息里有 `text` 的 Codex 会话。手机发给一个终端的消息出现在
/// 哪个记录里，那个终端的 Codex 就是哪个会话：新版 Codex 的记录由共享的后台进程打开，从进程上
/// 对不上。不止一个会话有这条消息时不认，宁可认不出也不接错。
pub fn codex_session_with(text: &str, since: std::time::SystemTime, home: &Path) -> Option<String> {
    let text = text.trim();
    let mut found = codex_days(home)
        .take(2) // 今天，和跨过零点时的昨天
        .flat_map(|day| rollouts(&day).collect::<Vec<_>>())
        .filter(|path| {
            std::fs::metadata(path)
                .and_then(|m| m.modified())
                .is_ok_and(|m| m >= since)
        })
        .filter(|path| {
            Tail::open(path, AgentKind::Codex, 20).is_ok_and(|(_, entries)| {
                entries
                    .iter()
                    .any(|e| matches!(e, Entry::User(t) if t.trim() == text))
            })
        })
        .filter_map(|path| {
            let name = path.file_stem()?.to_str()?;
            let session = name.get(name.len().checked_sub(36)?..)?;
            crate::resume::is_session_id(session).then(|| session.to_owned())
        });
    let session = found.next()?;
    found.next().is_none().then_some(session)
}

/// Codex 记录的日期目录（`sessions/YYYY/MM/DD`），新的在前：活着的会话几乎都在最近几天里。
fn codex_days(home: &Path) -> impl Iterator<Item = PathBuf> {
    let root = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"))
        .join("sessions");
    newest_first(&root)
        .into_iter()
        .flat_map(|year| newest_first(&year))
        .flat_map(|month| newest_first(&month))
}

/// 一个日期目录里的 rollout 文件；读不了的目录当成空的。
fn rollouts(day: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(day)
        .into_iter()
        .flatten()
        .flatten()
        .map(|f| f.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
        })
}

fn newest_first(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort_unstable_by(|a, b| b.cmp(a));
    dirs
}

/// 跟着一个记录文件往下读：每次只读新追加的字节，最后半行留到下次。
pub struct Tail {
    file: File,
    kind: AgentKind,
    offset: u64,
    partial: Vec<u8>,
    /// 正在跳过一行超长的行，直到下一个换行。
    skipping: bool,
}

impl Tail {
    /// 打开文件，读出最后 `last` 条。
    pub fn open(path: &Path, kind: AgentKind, last: usize) -> std::io::Result<(Tail, Vec<Entry>)> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let start = len.saturating_sub(TAIL_BYTES);
        file.seek(SeekFrom::Start(start))?;
        let mut tail = Tail {
            file,
            kind,
            offset: start,
            partial: Vec::new(),
            // 从中间开始读时，第一行是半行。
            skipping: start > 0,
        };
        let mut entries = tail.read()?;
        let cut = entries.len().saturating_sub(last);
        entries.drain(..cut);
        Ok((tail, entries))
    }

    /// 新追加的条目。文件变短（被重写）时报错，调用方重新打开。
    pub fn read(&mut self) -> std::io::Result<Vec<Entry>> {
        if self.file.metadata()?.len() < self.offset {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let mut bytes = Vec::new();
        self.file.read_to_end(&mut bytes)?;
        self.offset += bytes.len() as u64;
        let mut entries = Vec::new();
        for (i, piece) in bytes.split(|&b| b == b'\n').enumerate() {
            if i > 0 {
                let line = std::mem::take(&mut self.partial);
                if !std::mem::take(&mut self.skipping) {
                    project_line(&self.kind, &line, &mut entries);
                }
            }
            if self.skipping {
                continue;
            }
            if self.partial.len() + piece.len() > LINE_MAX {
                self.partial.clear();
                self.skipping = true;
            } else {
                self.partial.extend_from_slice(piece);
            }
        }
        Ok(entries)
    }
}

/// 一行记录 → 零到多条。
pub fn project_line(kind: &AgentKind, line: &[u8], out: &mut Vec<Entry>) {
    let Ok(record) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    match kind {
        AgentKind::Claude => claude(&record, out),
        AgentKind::Codex => codex(&record, out),
        _ => {}
    }
}

fn claude(record: &Value, out: &mut Vec<Entry>) {
    let flag = |key| record.get(key).and_then(Value::as_bool) == Some(true);
    let human = |v: &Value| v["origin"]["kind"].as_str().is_none_or(|k| k == "human");
    // 子 agent 的旁支、CLI 自己插的消息（提醒、压缩摘要、任务通知）不是对话。
    if ["isSidechain", "isMeta", "isSynthetic", "isCompactSummary"]
        .into_iter()
        .any(flag)
        || !record["parent_tool_use_id"].is_null()
        || !human(record)
        || record["message"]["model"] == "<synthetic>"
    {
        return;
    }
    // agent 忙的时候敲的消息先排队，只记成 queued_command 附件。
    let queued = &record["attachment"];
    let content = if record["type"] == "attachment" {
        if queued["type"] != "queued_command" || queued["commandMode"] != "prompt" || !human(queued)
        {
            return;
        }
        &queued["prompt"]
    } else {
        &record["message"]["content"]
    };
    match record["type"].as_str() {
        Some("user" | "attachment") => {
            let text = match content {
                Value::String(s) => claude_typed(s),
                // 带图片或多段的消息；只有 tool_result 的是工具结果，不是人敲的。
                Value::Array(blocks) => {
                    let mut parts = Vec::new();
                    for block in blocks {
                        match block["type"].as_str() {
                            Some("text") => {
                                parts.extend(block["text"].as_str().and_then(claude_typed))
                            }
                            Some("image") => parts.push("[Image]".to_owned()),
                            _ => {}
                        }
                    }
                    (!parts.is_empty()).then(|| parts.join("\n"))
                }
                _ => None,
            };
            out.extend(text.map(|t| Entry::User(clip(&t, TEXT_MAX))));
        }
        Some("assistant") => {
            for block in content.as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("text") => {
                        let text = block["text"].as_str().unwrap_or("").trim();
                        if !text.is_empty() && text != "(no content)" {
                            out.push(Entry::Agent(clip(text, TEXT_MAX)));
                        }
                    }
                    Some("tool_use") => {
                        let name = block["name"].as_str().unwrap_or("Tool");
                        out.push(Entry::Tool {
                            name: name.to_owned(),
                            detail: line_of(&claude_detail(name, &block["input"])),
                        });
                    }
                    _ => {}
                }
            }
        }
        Some("system") if record["subtype"] == "turn_duration" => out.push(Entry::Done),
        _ => {}
    }
}

/// 人敲的文字；CLI 自己插的标记（命令输出、提醒、中断）返回 None。
fn claude_typed(text: &str) -> Option<String> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("<command-name>") {
        let name = rest.split("</command-name>").next().unwrap_or("").trim();
        let args = between(text, "<command-args>", "</command-args>")
            .unwrap_or("")
            .trim();
        return Some(if args.is_empty() {
            name.to_owned()
        } else {
            format!("{name} {args}")
        });
    }
    if let Some(command) = between(text, "<bash-input>", "</bash-input>") {
        return Some(format!("! {command}"));
    }
    (!text.is_empty() && !text.starts_with('<') && !text.starts_with("[Request interrupted"))
        .then(|| text.to_owned())
}

fn claude_detail(tool: &str, input: &Value) -> String {
    let field = |key: &str| input[key].as_str().map(str::to_owned);
    match tool {
        "Bash" => field("command"),
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => field("file_path"),
        "Grep" | "Glob" => field("pattern"),
        "Task" | "Agent" => field("description"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        "Skill" => field("skill"),
        _ => None,
    }
    .or_else(|| {
        input
            .as_object()?
            .values()
            .find_map(|v| v.as_str().map(str::to_owned))
    })
    .unwrap_or_default()
}

fn codex(record: &Value, out: &mut Vec<Entry>) {
    if record["type"] != "event_msg" {
        return;
    }
    let payload = &record["payload"];
    match payload["type"].as_str() {
        Some("task_complete") => out.push(Entry::Done),
        Some("item_completed") => {
            let item = &payload["item"];
            let text = || {
                item["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            match item["type"].as_str() {
                Some("UserMessage") => {
                    let text = text();
                    let text = text.trim();
                    // Codex 把注入的上下文也记成用户消息，都以标签开头。
                    if !text.is_empty() && !text.starts_with('<') {
                        out.push(Entry::User(clip(text, TEXT_MAX)));
                    }
                }
                Some("AgentMessage") => {
                    let text = text();
                    if !text.trim().is_empty() {
                        out.push(Entry::Agent(clip(text.trim(), TEXT_MAX)));
                    }
                }
                Some("CommandExecution") => {
                    // `["/bin/zsh", "-lc", "<脚本>"]`：显示脚本。
                    let command = match &item["command"] {
                        Value::Array(args) => args.last().and_then(Value::as_str).unwrap_or(""),
                        Value::String(s) => s,
                        _ => "",
                    };
                    out.push(Entry::Tool {
                        name: "Shell".into(),
                        detail: line_of(command),
                    });
                }
                Some("FileChange") => {
                    let files: Vec<&str> = item["changes"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(k, _)| k.as_str())
                        .collect();
                    out.push(Entry::Tool {
                        name: "Edit".into(),
                        detail: line_of(&files.join(", ")),
                    });
                }
                Some("Extension") if item["kind"] == "web_search" => out.push(Entry::Tool {
                    name: "Search".into(),
                    detail: line_of(item["query"].as_str().unwrap_or("")),
                }),
                _ => {}
            }
        }
        _ => {}
    }
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}

/// 第一行，截到 [`DETAIL_MAX`] 个字符。
fn line_of(text: &str) -> String {
    clip(text.trim().lines().next().unwrap_or(""), DETAIL_MAX)
}

fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(kind: AgentKind, lines: &[Value]) -> Vec<Entry> {
        let mut out = Vec::new();
        for line in lines {
            project_line(&kind, line.to_string().as_bytes(), &mut out);
        }
        out
    }

    #[test]
    fn claude_turn() {
        let got = project(
            AgentKind::Claude,
            &[
                serde_json::json!({"type": "user", "message": {"role": "user", "content": "fix the bug"}}),
                serde_json::json!({"type": "user", "isMeta": true, "message": {"content": "<local-command-caveat>x"}}),
                serde_json::json!({"type": "assistant", "message": {"content": [{"type": "thinking", "thinking": "hm"}]}}),
                serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Bash", "input": {"command": "ls\npwd"}}]}}),
                serde_json::json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "a"}]}}),
                serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done."}]}}),
                serde_json::json!({"type": "user", "message": {"content": "<command-name>/model</command-name>\n<command-args>opus</command-args>"}}),
                serde_json::json!({"type": "system", "subtype": "turn_duration"}),
            ],
        );
        assert_eq!(
            got,
            [
                Entry::User("fix the bug".into()),
                Entry::Tool {
                    name: "Bash".into(),
                    detail: "ls".into()
                },
                Entry::Agent("Done.".into()),
                Entry::User("/model opus".into()),
                Entry::Done,
            ]
        );
    }

    #[test]
    fn codex_turn() {
        let item = |item: Value| serde_json::json!({"type": "event_msg", "payload": {"type": "item_completed", "item": item}});
        let got = project(
            AgentKind::Codex,
            &[
                item(
                    serde_json::json!({"type": "UserMessage", "content": [{"type": "text", "text": "<environment_context>"}]}),
                ),
                item(
                    serde_json::json!({"type": "UserMessage", "content": [{"type": "text", "text": "hi"}]}),
                ),
                item(
                    serde_json::json!({"type": "CommandExecution", "command": ["/bin/zsh", "-lc", "cat a"]}),
                ),
                item(
                    serde_json::json!({"type": "AgentMessage", "content": [{"type": "text", "text": "ok"}]}),
                ),
                serde_json::json!({"type": "event_msg", "payload": {"type": "task_complete"}}),
            ],
        );
        assert_eq!(
            got,
            [
                Entry::User("hi".into()),
                Entry::Tool {
                    name: "Shell".into(),
                    detail: "cat a".into()
                },
                Entry::Agent("ok".into()),
                Entry::Done,
            ]
        );
    }

    #[test]
    fn tail_keeps_half_lines_for_later() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let line = |t: &str| {
            format!(
                "{}\n",
                serde_json::json!({"type": "user", "message": {"content": t}})
            )
        };
        std::fs::write(&path, line("a") + &line("b")).unwrap();
        let (mut tail, first) = Tail::open(&path, AgentKind::Claude, 1).unwrap();
        assert_eq!(first, [Entry::User("b".into())]);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        let c = line("c");
        f.write_all(&c.as_bytes()[..5]).unwrap();
        assert!(tail.read().unwrap().is_empty());
        f.write_all(&c.as_bytes()[5..]).unwrap();
        assert_eq!(tail.read().unwrap(), [Entry::User("c".into())]);
    }
}
