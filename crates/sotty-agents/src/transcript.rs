//! agent CLI 自己写的会话记录（JSONL，只追加）→ 聊天条目，给手机的聊天视图用。
//!
//! Claude Code：`~/.claude/projects/<目录>/<session>.jsonl`；Codex：
//! `~/.codex/sessions/YYYY/MM/DD/rollout-…-<session>.jsonl`。两个都是未文档化的内部格式，每个字段都按
//! 可选处理，认不出来的行跳过。只读这两个文件，同目录的凭据文件不碰。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::AgentKind;

/// 聊天里的一条。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    /// 用户敲进去的消息（斜杠命令写成 `/name args`），`at` 是记录里的时间（Unix 毫秒）。
    User { text: String, at: Option<u64> },
    /// agent 的回答（Markdown）。
    Agent(String),
    Tool(Tool),
    /// 一次工具调用的结果，按 `id` 对上前面的 [`Tool`]；可能在后面的批次里才来。
    Result(ToolResult),
    /// 一轮结束。
    Done,
}

/// 一次工具调用：工具名、一行说明（命令、文件、搜索词），以及手机要展开显示的那部分输入。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub input: Option<Input>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// 完整的命令。
    Command(String),
    /// 要改的文件（还没改：权限确认时看的就是这个）。
    Diff(Vec<FileDiff>),
    Todos(Vec<Todo>),
    /// 计划全文（Markdown）。
    Plan(String),
    Questions(Vec<Question>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolResult {
    pub id: String,
    /// 输出的开头。
    pub output: String,
    pub error: bool,
    /// 实际改了的文件。
    pub diff: Vec<FileDiff>,
}

/// 一个文件的改动，按统一 diff 的行：`@@` 开头的段落头，其余行以 ` `、`+`、`-` 开头。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub lines: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Todo {
    pub text: String,
    /// `pending`、`in_progress`、`completed`。
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub header: String,
    pub question: String,
    /// (选项, 说明)。
    pub options: Vec<(String, String)>,
    pub multi: bool,
}

const TEXT_MAX: usize = 32 * 1024;
const DETAIL_MAX: usize = 200;
const COMMAND_MAX: usize = 4 * 1024;
/// 工具输出只留开头这么多字符、这么多行：手机上看个大概，全文在 Mac 上。
const OUTPUT_MAX: usize = 2 * 1024;
const OUTPUT_LINES: usize = 40;
/// 一个文件的 diff 最多这么多行、每行这么多字符；一次最多这么多个文件。
// 一条记录里的 diff 最多约 10 × 400 × 200 字节 = 800 KB，一定发得出去（手机端一次最多 2 MiB）。
const DIFF_LINES: usize = 400;
const DIFF_LINE_MAX: usize = 200;
const DIFF_FILES: usize = 10;
/// 第一次读只从文件尾部往前读这么多，长会话不整份读进来。
pub const TAIL_BYTES: u64 = 8 << 20;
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
            Tail::open(path, AgentKind::Codex, 20, TAIL_BYTES).is_ok_and(|(_, entries)| {
                entries
                    .iter()
                    .any(|e| matches!(e, Entry::User { text: t, .. } if t.trim() == text))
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

/// Codex 进程启动以后多久之内建的会话才算它的。实测终端里的 codex 第一行日志比它的会话早
/// 1.2–4.8 秒（2026-12-07 的 6 个会话，Codex 0.172–0.174）。
const CODEX_THREAD_START: Duration = Duration::from_secs(30);

/// `me` 启动时建的终端会话（`originator` 是 `codex-tui`，不是子线程）：`me.cwd` 里、`me` 启动后
/// [`CODEX_THREAD_START`] 之内建的，并且建的时候同一目录里最后启动的 codex 是 `me`（`live` 是本机在跑的
/// 所有 codex）。两个 codex 先后在一个目录里启动、后一个先发了消息时，它的会话归它，不归前一个。
/// 会话 id 是 UUIDv7，前 48 位是建的时刻（毫秒），不用读文件就能先筛掉。刚好一个才算，宁可认不出
/// 也不接错。会话文件要等第一条消息才写出来，之前是 None。
pub fn codex_session_started(
    home: &Path,
    me: &crate::process::CodexLaunch,
    live: &[crate::process::CodexLaunch],
) -> Option<String> {
    let window = me.started.checked_sub(Duration::from_secs(1))?..=me.started + CODEX_THREAD_START;
    // 建的时候同一目录里最后启动的 codex。
    let owner = |created: SystemTime| {
        live.iter()
            .filter(|l| l.cwd == me.cwd && l.started <= created)
            .max_by_key(|l| l.started)
            .map(|l| l.pid)
    };
    // 日期目录是会话建的那天（本地时间）：一个 codex 开着跑几天，会话也还在最近一周里。
    let mut found = codex_days(home)
        .take(7)
        .flat_map(|day| rollouts(&day).collect::<Vec<_>>())
        .filter_map(|path| {
            let name = path.file_stem()?.to_str()?;
            let created = uuid7_time(name.get(name.len().checked_sub(36)?..)?)?;
            (window.contains(&created) && owner(created) == Some(me.pid)).then_some(path)
        })
        .filter_map(|path| {
            let (_, meta) = crate::process::rollout_meta(&path)?;
            let meta = &meta["payload"];
            let id = meta["id"].as_str()?;
            (meta["originator"] == "codex-tui"
                && meta["session_id"] == id
                && meta["cwd"].as_str().map(Path::new) == Some(me.cwd.as_path()))
            .then(|| id.to_owned())
        });
    let session = found.next()?;
    found.next().is_none().then_some(session)
}

/// UUIDv7 里的时刻（前 48 位，Unix 毫秒）。
fn uuid7_time(id: &str) -> Option<SystemTime> {
    let hex: String = id.chars().filter(|c| *c != '-').take(12).collect();
    let ms = u64::from_str_radix(&hex, 16).ok()?;
    (hex.len() == 12 && id.as_bytes().get(14) == Some(&b'7'))
        .then(|| UNIX_EPOCH + Duration::from_millis(ms))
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
    /// 打开文件，在最后 `bytes` 字节里读出最后 `last` 条。
    pub fn open(
        path: &Path,
        kind: AgentKind,
        last: usize,
        bytes: u64,
    ) -> std::io::Result<(Tail, Vec<Entry>)> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let start = len.saturating_sub(bytes);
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
    // Claude Code 把每次请求的原文也记进来（`api-request-blob`，一行几百 KB），解析它们比解析其余的
    // 都慢；`type` 写在每行最前面，看开头就能跳过。
    if line.get(..48).is_some_and(|head| head.windows(11).any(|w| w == b"api-request")) {
        return;
    }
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
    let at = record["timestamp"].as_str().and_then(unix_ms);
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
                // 带图片或多段的消息；tool_result 是工具结果，不是人敲的。
                Value::Array(blocks) => {
                    let mut parts = Vec::new();
                    for block in blocks {
                        match block["type"].as_str() {
                            Some("text") => {
                                parts.extend(block["text"].as_str().and_then(claude_typed))
                            }
                            Some("image") => parts.push("[Image]".to_owned()),
                            Some("tool_result") => out.push(Entry::Result(ToolResult {
                                id: block["tool_use_id"].as_str().unwrap_or("").to_owned(),
                                output: output_of(&claude_result_text(&block["content"])),
                                error: block["is_error"].as_bool() == Some(true),
                                diff: claude_patch(&record["toolUseResult"]),
                            })),
                            _ => {}
                        }
                    }
                    (!parts.is_empty()).then(|| parts.join("\n"))
                }
                _ => None,
            };
            out.extend(text.map(|t| Entry::User {
                text: clip(&t, TEXT_MAX),
                at,
            }));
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
                        let input = &block["input"];
                        out.push(Entry::Tool(Tool {
                            id: block["id"].as_str().unwrap_or("").to_owned(),
                            name: name.to_owned(),
                            detail: line_of(&claude_detail(name, input)),
                            input: claude_input(name, input),
                        }));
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
        "AskUserQuestion" => input["questions"][0]["question"].as_str().map(str::to_owned),
        "TodoWrite" | "ExitPlanMode" => Some(String::new()),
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

/// 手机展开时要看的那部分输入。
fn claude_input(tool: &str, input: &Value) -> Option<Input> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_owned();
    let path = || text(&input["file_path"]);
    Some(match tool {
        "Bash" => Input::Command(clip(input["command"].as_str()?, COMMAND_MAX)),
        // 还没改的时候只有新旧两段：整段删、整段加。
        "Edit" => Input::Diff(vec![replaced(path(), &input["old_string"], &input["new_string"])]),
        "MultiEdit" => {
            let mut lines = Vec::new();
            for edit in input["edits"].as_array()? {
                lines.extend(replaced(String::new(), &edit["old_string"], &edit["new_string"]).lines);
            }
            Input::Diff(vec![FileDiff {
                path: path(),
                lines: capped(lines),
            }])
        }
        "Write" => Input::Diff(vec![FileDiff {
            path: path(),
            lines: capped(prefixed('+', input["content"].as_str()?)),
        }]),
        "TodoWrite" => Input::Todos(
            input["todos"]
                .as_array()?
                .iter()
                .map(|t| Todo {
                    text: clip(t["content"].as_str().unwrap_or(""), DETAIL_MAX),
                    status: text(&t["status"]),
                })
                .collect(),
        ),
        "ExitPlanMode" => Input::Plan(clip(input["plan"].as_str()?, TEXT_MAX)),
        "AskUserQuestion" => Input::Questions(
            input["questions"]
                .as_array()?
                .iter()
                .map(|q| Question {
                    header: text(&q["header"]),
                    question: text(&q["question"]),
                    options: q["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|o| (text(&o["label"]), text(&o["description"])))
                        .collect(),
                    multi: q["multiSelect"].as_bool() == Some(true),
                })
                .collect(),
        ),
        _ => return None,
    })
}

fn replaced(path: String, old: &Value, new: &Value) -> FileDiff {
    let mut lines = prefixed('-', old.as_str().unwrap_or(""));
    lines.extend(prefixed('+', new.as_str().unwrap_or("")));
    FileDiff {
        path,
        lines: capped(lines),
    }
}

/// 工具结果里的文字（字符串，或者文字块的数组）。
fn claude_result_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Edit、MultiEdit、Write 改完后 Claude Code 记下的改动：`structuredPatch` 的段落，新建文件时是全文。
fn claude_patch(result: &Value) -> Vec<FileDiff> {
    let Some(path) = result["filePath"].as_str() else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for hunk in result["structuredPatch"].as_array().into_iter().flatten() {
        let n = |key: &str| hunk[key].as_u64().unwrap_or(0);
        lines.push(format!(
            "@@ -{},{} +{},{} @@",
            n("oldStart"),
            n("oldLines"),
            n("newStart"),
            n("newLines")
        ));
        lines.extend(
            hunk["lines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
    }
    if lines.is_empty() && result["type"] == "create" {
        lines = prefixed('+', result["content"].as_str().unwrap_or(""));
    }
    if lines.is_empty() {
        return Vec::new();
    }
    vec![FileDiff {
        path: path.to_owned(),
        lines: capped(lines),
    }]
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
            let id = item["id"].as_str().unwrap_or("").to_owned();
            let text = || {
                item["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let mut tool = |name: &str, detail: &str, input, result: Option<ToolResult>| {
                out.push(Entry::Tool(Tool {
                    id: id.clone(),
                    name: name.to_owned(),
                    detail: line_of(detail),
                    input,
                }));
                out.extend(result.map(Entry::Result));
            };
            let result = |output: &str, error: bool, diff| ToolResult {
                id: id.clone(),
                output: output_of(output),
                error,
                diff,
            };
            match item["type"].as_str() {
                Some("UserMessage") => {
                    let text = text();
                    let text = text.trim();
                    // Codex 把注入的上下文也记成用户消息，都以标签开头。
                    if !text.is_empty() && !text.starts_with('<') {
                        out.push(Entry::User {
                            text: clip(text, TEXT_MAX),
                            at: record["timestamp"].as_str().and_then(unix_ms),
                        });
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
                    let failed = item["status"] == "failed"
                        || item["exit_code"].as_i64().is_some_and(|c| c != 0);
                    tool(
                        "Shell",
                        command,
                        Some(Input::Command(clip(command, COMMAND_MAX))),
                        Some(result(
                            item["aggregated_output"].as_str().unwrap_or(""),
                            failed,
                            Vec::new(),
                        )),
                    );
                }
                Some("FileChange") => {
                    let changes = item["changes"].as_object();
                    let files: Vec<&str> = changes
                        .into_iter()
                        .flatten()
                        .map(|(k, _)| k.as_str())
                        .collect();
                    let diff = changes
                        .into_iter()
                        .flatten()
                        .take(DIFF_FILES)
                        .map(|(path, change)| FileDiff {
                            path: path.clone(),
                            lines: capped(match change["unified_diff"].as_str() {
                                Some(diff) => diff.lines().map(str::to_owned).collect(),
                                None => prefixed(
                                    if change["type"] == "delete" { '-' } else { '+' },
                                    change["content"].as_str().unwrap_or(""),
                                ),
                            }),
                        })
                        .collect();
                    tool(
                        "Edit",
                        &files.join(", "),
                        None,
                        Some(result("", item["status"] == "failed", diff)),
                    );
                }
                // 0.17x 写成 `web.search`，更早的是 `web_search`。
                Some("Extension") if matches!(item["kind"].as_str(), Some("web.search" | "web_search")) => {
                    let query = item["query"]
                        .as_str()
                        .or_else(|| item["action"]["url"].as_str())
                        .unwrap_or("");
                    tool("Search", query, None, None);
                }
                Some("McpToolCall") => tool(
                    item["tool"].as_str().unwrap_or("Tool"),
                    item["server"].as_str().unwrap_or(""),
                    None,
                    Some(result(
                        &claude_result_text(&item["result"]["content"]),
                        item["status"] == "failed",
                        Vec::new(),
                    )),
                ),
                Some("ImageView") => tool(
                    "View Image",
                    item["path"].as_str().unwrap_or("").trim_start_matches("file://"),
                    None,
                    None,
                ),
                _ => {}
            }
        }
        _ => {}
    }
}

/// `2026-12-07T13:25:59.232Z` → Unix 毫秒。别的写法认不出就是 None。
fn unix_ms(stamp: &str) -> Option<u64> {
    let b = stamp.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[10] != b'T' || !stamp.ends_with('Z') {
        return None;
    }
    let num = |r: std::ops::Range<usize>| stamp.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let secs = num(11..13)? * 3600 + num(14..16)? * 60 + num(17..19)?;
    let millis = match stamp.get(19..20) {
        Some(".") => {
            let frac = &stamp[20..stamp.len() - 1];
            frac.get(..3.min(frac.len()))?.parse::<i64>().ok()? * 10_i64.pow(3 - frac.len().min(3) as u32)
        }
        _ => 0,
    };
    // 公历日期 → 1970-01-01 起的天数（Howard Hinnant 的 days_from_civil）。
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    u64::try_from((days * 86_400 + secs) * 1000 + millis).ok()
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}

/// 每行加上前缀（diff 的 `+`、`-`）。
fn prefixed(mark: char, text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.lines().map(|l| format!("{mark}{l}")).collect()
}

/// diff 最多 [`DIFF_LINES`] 行、每行 [`DIFF_LINE_MAX`] 个字符；截掉的地方留一行说明。
fn capped(lines: Vec<String>) -> Vec<String> {
    let total = lines.len();
    let mut lines: Vec<String> = lines
        .into_iter()
        .take(DIFF_LINES)
        .map(|l| clip(&l, DIFF_LINE_MAX))
        .collect();
    if total > DIFF_LINES {
        lines.push(format!("@@ {} more lines", total - DIFF_LINES));
    }
    lines
}

/// 输出的开头：最多 [`OUTPUT_LINES`] 行、[`OUTPUT_MAX`] 个字符。
fn output_of(text: &str) -> String {
    let text = text.trim_end();
    let head: Vec<&str> = text.lines().take(OUTPUT_LINES).collect();
    let mut out = clip(&head.join("\n"), OUTPUT_MAX);
    if text.lines().count() > OUTPUT_LINES && !out.ends_with('…') {
        out.push('…');
    }
    out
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
    use serde_json::json;

    fn project(kind: AgentKind, lines: &[Value]) -> Vec<Entry> {
        let mut out = Vec::new();
        for line in lines {
            project_line(&kind, line.to_string().as_bytes(), &mut out);
        }
        out
    }

    fn user(text: &str) -> Entry {
        Entry::User {
            text: text.into(),
            at: None,
        }
    }

    fn tool(id: &str, name: &str, detail: &str, input: Option<Input>) -> Entry {
        Entry::Tool(Tool {
            id: id.into(),
            name: name.into(),
            detail: detail.into(),
            input,
        })
    }

    #[test]
    fn claude_turn() {
        let got = project(
            AgentKind::Claude,
            &[
                json!({"type": "user", "timestamp": "2026-12-07T13:25:59.232Z", "message": {"role": "user", "content": "fix the bug"}}),
                json!({"type": "user", "isMeta": true, "message": {"content": "<local-command-caveat>x"}}),
                json!({"type": "assistant", "message": {"content": [{"type": "thinking", "thinking": "hm"}]}}),
                json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls\npwd"}}]}}),
                json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": "a", "is_error": true}]}}),
                json!({"type": "api-request-blob", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {}}]}}),
                json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done."}]}}),
                json!({"type": "user", "message": {"content": "<command-name>/model</command-name>\n<command-args>opus</command-args>"}}),
                json!({"type": "system", "subtype": "turn_duration"}),
            ],
        );
        assert_eq!(
            got,
            [
                Entry::User {
                    text: "fix the bug".into(),
                    at: Some(1_796_649_959_232),
                },
                tool("t1", "Bash", "ls", Some(Input::Command("ls\npwd".into()))),
                Entry::Result(ToolResult {
                    id: "t1".into(),
                    output: "a".into(),
                    error: true,
                    diff: Vec::new(),
                }),
                Entry::Agent("Done.".into()),
                user("/model opus"),
                Entry::Done,
            ]
        );
    }

    /// 写进记录时还没回答：问题、待办、计划、要改的内容都在调用的输入里；改完的 diff 在结果里。
    #[test]
    fn claude_inputs_and_patches() {
        let got = project(
            AgentKind::Claude,
            &[
                json!({"type": "assistant", "message": {"content": [
                    {"type": "tool_use", "id": "q", "name": "AskUserQuestion", "input": {"questions": [{"question": "Which?", "header": "Pick", "multiSelect": false, "options": [{"label": "A", "description": "first"}]}]}},
                    {"type": "tool_use", "id": "t", "name": "TodoWrite", "input": {"todos": [{"content": "Write it", "status": "in_progress", "activeForm": "Writing"}]}},
                    {"type": "tool_use", "id": "p", "name": "ExitPlanMode", "input": {"plan": "# Plan"}},
                    {"type": "tool_use", "id": "e", "name": "Edit", "input": {"file_path": "/a.txt", "old_string": "x\ny", "new_string": "z"}},
                ]}}),
                json!({"type": "user", "toolUseResult": {"filePath": "/a.txt", "structuredPatch": [{"oldStart": 3, "oldLines": 2, "newStart": 3, "newLines": 1, "lines": [" k", "-x", "-y", "+z"]}]},
                       "message": {"content": [{"type": "tool_result", "tool_use_id": "e", "content": "ok"}]}}),
                json!({"type": "user", "toolUseResult": {"type": "create", "filePath": "/b.txt", "content": "hi\n", "structuredPatch": []},
                       "message": {"content": [{"type": "tool_result", "tool_use_id": "w", "content": "ok"}]}}),
            ],
        );
        let diff = |path: &str, lines: &[&str]| FileDiff {
            path: path.into(),
            lines: lines.iter().map(|l| l.to_string()).collect(),
        };
        assert_eq!(
            got,
            [
                tool(
                    "q",
                    "AskUserQuestion",
                    "Which?",
                    Some(Input::Questions(vec![Question {
                        header: "Pick".into(),
                        question: "Which?".into(),
                        options: vec![("A".into(), "first".into())],
                        multi: false,
                    }]))
                ),
                tool(
                    "t",
                    "TodoWrite",
                    "",
                    Some(Input::Todos(vec![Todo {
                        text: "Write it".into(),
                        status: "in_progress".into(),
                    }]))
                ),
                tool("p", "ExitPlanMode", "", Some(Input::Plan("# Plan".into()))),
                tool(
                    "e",
                    "Edit",
                    "/a.txt",
                    Some(Input::Diff(vec![diff("/a.txt", &["-x", "-y", "+z"])]))
                ),
                Entry::Result(ToolResult {
                    id: "e".into(),
                    output: "ok".into(),
                    error: false,
                    diff: vec![diff("/a.txt", &["@@ -3,2 +3,1 @@", " k", "-x", "-y", "+z"])],
                }),
                Entry::Result(ToolResult {
                    id: "w".into(),
                    output: "ok".into(),
                    error: false,
                    diff: vec![diff("/b.txt", &["+hi"])],
                }),
            ]
        );
    }

    #[test]
    fn codex_turn() {
        let item = |item: Value| json!({"type": "event_msg", "payload": {"type": "item_completed", "item": item}});
        let got = project(
            AgentKind::Codex,
            &[
                item(json!({"type": "UserMessage", "content": [{"type": "text", "text": "<environment_context>"}]})),
                item(json!({"type": "UserMessage", "content": [{"type": "text", "text": "hi"}]})),
                item(json!({"type": "CommandExecution", "id": "c", "command": ["/bin/zsh", "-lc", "cat a"], "aggregated_output": "boom\n", "exit_code": 1, "status": "failed"})),
                item(json!({"type": "FileChange", "id": "f", "changes": {"/a": {"type": "update", "unified_diff": "@@ -1 +1 @@\n-a\n+b\n"}}})),
                item(json!({"type": "Extension", "kind": "web.search", "id": "s", "query": "rust"})),
                item(json!({"type": "AgentMessage", "content": [{"type": "text", "text": "ok"}]})),
                json!({"type": "event_msg", "payload": {"type": "task_complete"}}),
            ],
        );
        let result = |id: &str, output: &str, error: bool, diff: Vec<FileDiff>| {
            Entry::Result(ToolResult {
                id: id.into(),
                output: output.into(),
                error,
                diff,
            })
        };
        assert_eq!(
            got,
            [
                user("hi"),
                tool("c", "Shell", "cat a", Some(Input::Command("cat a".into()))),
                result("c", "boom", true, Vec::new()),
                tool("f", "Edit", "/a", None),
                result(
                    "f",
                    "",
                    false,
                    vec![FileDiff {
                        path: "/a".into(),
                        lines: vec!["@@ -1 +1 @@".into(), "-a".into(), "+b".into()],
                    }]
                ),
                tool("s", "Search", "rust", None),
                Entry::Agent("ok".into()),
                Entry::Done,
            ]
        );
    }

    #[test]
    fn timestamps() {
        assert_eq!(unix_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(unix_ms("2000-03-01T00:00:01.5Z"), Some(951_868_801_500));
        assert_eq!(unix_ms("2026-12-07 13:25"), None);
    }

    #[test]
    fn tail_keeps_half_lines_for_later() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let line = |t: &str| format!("{}\n", json!({"type": "user", "message": {"content": t}}));
        std::fs::write(&path, line("a") + &line("b")).unwrap();
        let (mut tail, first) = Tail::open(&path, AgentKind::Claude, 1, TAIL_BYTES).unwrap();
        assert_eq!(first, [user("b")]);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        let c = line("c");
        f.write_all(&c.as_bytes()[..5]).unwrap();
        assert!(tail.read().unwrap().is_empty());
        f.write_all(&c.as_bytes()[5..]).unwrap();
        assert_eq!(tail.read().unwrap(), [user("c")]);
    }
}
