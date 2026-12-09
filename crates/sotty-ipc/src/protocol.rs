//! 消息格式。字段名和设计草案 §6.2 一致。

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: u32 = 1;

pub const METHOD_AGENT_EVENT: &str = "agent.event";
pub const METHOD_AGENT_REPORT: &str = "agent.report";
pub const METHOD_SESSION_LIST: &str = "session.list";
pub const METHOD_REMOTE_SHARE: &str = "remote.share";
/// 一个 pane 里的程序操作另一个 pane（`sotty send`、`sotty screen` 等，[`PaneCommand`]）。
pub const METHOD_PANE: &str = "pane";

/// `pane` 一次请求的上限：和手机发消息的上限一样，粘贴后等回车的时间远小于连接时限。
pub const MAX_SEND_BYTES: usize = 16 * 1024;

/// 每条上报都带上，app 用 token 确认消息确实来自这个 pane 里的进程。
///
/// `Debug` 不输出 token，日志里只会出现 pane_id。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Auth {
    pub pane_id: String,
    pub token: String,
}

impl Auth {
    /// 用常量时间比较 token，避免从响应时间推测出 token 的前缀。长度不同直接返回 false
    /// （token 长度是固定的，不算机密）。
    pub fn verify(&self, expected_token: &str) -> bool {
        let (a, b) = (self.token.as_bytes(), expected_token.as_bytes());
        if a.len() != b.len() {
            return false;
        }
        let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
        std::hint::black_box(diff) == 0
    }
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { pane_id, token: _ } = self;
        f.debug_struct("Auth")
            .field("pane_id", &format_args!("{}", quoted(pane_id)))
            .field("token", &"<redacted>")
            .finish()
    }
}

/// `sotty` CLI 转发 hook payload 时的大小上限，远低于服务端的 [`crate::MAX_MESSAGE_BYTES`]。
/// PostToolUse 这类事件会带上几百 KB 的工具输出，Sotty 用不到这些内容。
pub const MAX_PAYLOAD_BYTES: usize = 256 * 1024;

/// 单个字符串字段裁剪后保留的字节数。
const MAX_STRING_BYTES: usize = 4 * 1024;

/// 把 payload 裁到 `max_bytes` 以内，返回是否裁过。先把过长的字符串截短（结尾加 "…"），
/// 还是太大的话，只保留顶层的小字段（`session_id`、`hook_event_name` 这类），
/// 并加上 `"sotty_truncated": true`。
pub fn trim_payload(payload: &mut Value, max_bytes: usize) -> bool {
    if encoded_len(payload) <= max_bytes {
        return false;
    }
    shorten_strings(payload);
    if encoded_len(payload) > max_bytes {
        let small: serde_json::Map<String, Value> = match payload {
            Value::Object(map) => map
                .iter()
                .filter(|(_, v)| !v.is_object() && !v.is_array() && encoded_len(v) <= 1024)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            _ => serde_json::Map::new(),
        };
        *payload = Value::Object(small);
    }
    if let Value::Object(map) = payload {
        map.insert("sotty_truncated".into(), Value::Bool(true));
    }
    // 顶层小字段太多时仍可能超限（比如上千个短字段）：最后只留认会话、认事件必需的几个。
    if encoded_len(payload) > max_bytes {
        let keep = |key: &str| ESSENTIAL_FIELDS.contains(&key);
        let essential: serde_json::Map<String, Value> = match payload {
            Value::Object(map) => map
                .iter()
                .filter(|(k, v)| keep(k) && encoded_len(v) <= 1024)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            _ => serde_json::Map::new(),
        };
        *payload = Value::Object(essential);
        if let Value::Object(map) = payload {
            map.insert("sotty_truncated".into(), Value::Bool(true));
        }
    }
    true
}

/// 最后一步回退时保留的字段：sotty-agents 靠它们认出是哪个会话、什么事件。
const ESSENTIAL_FIELDS: &[&str] = &[
    "hook_event_name",
    "session_id",
    "cwd",
    "transcript_path",
    "turn_id",
];

fn encoded_len(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |v| v.len())
}

fn shorten_strings(value: &mut Value) {
    match value {
        Value::String(s) if s.len() > MAX_STRING_BYTES => {
            let mut end = MAX_STRING_BYTES;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            s.truncate(end);
            s.push('…');
        }
        Value::Array(items) => items.iter_mut().for_each(shorten_strings),
        Value::Object(map) => map.values_mut().for_each(shorten_strings),
        _ => {}
    }
}

/// hook 原样转发的事件。`payload` 是 hook 从 stdin 收到的 JSON，由 sotty-agents 解析，
/// 这样 Codex 的 hook 信任不会因为 Sotty 升级而失效（调研 §6.6）。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentEvent {
    pub v: u32,
    #[serde(flatten)]
    pub auth: Auth,
    /// `claude` / `codex`
    pub agent: String,
    /// hook 的事件名，比如 `Stop`、`PermissionRequest`。
    pub event: String,
    /// hook 进程的父进程，也就是 agent 本身。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_pid: Option<u32>,
    #[serde(default)]
    pub payload: Value,
}

/// 直接上报状态（`sotty agent report`），给不装 hook 的脚本用。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentReport {
    pub v: u32,
    #[serde(flatten)]
    pub auth: Auth,
    /// `idle` / `working` / `blocked` / `done` / `error`
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
}

/// `session.list` 的结果里的一项。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub pane_id: String,
    /// 在 tab 栏里的位置，0 起。
    pub tab_index: usize,
    pub active: bool,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub pid: u32,
    pub exited: bool,
    /// 前台的 agent 和 tab 图标依据的状态；没有 agent 也没有状态时没有这一项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<SessionAgent>,
}

/// `session.list` 里一个 pane 的 agent。认出了 agent 却没有 `state`，说明 Sotty 没收到它的
/// 任何状态（tab 上那一格空着，和 idle 一样）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAgent {
    /// `claude`、`codex`、`agy`，别的 CLI 是它在 OSC 7501 里报的 app 名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// `idle` / `working` / `blocked` / `done` / `error`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// 状态取自哪一路：`hook` / `osc` / `process`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// 这个状态开始了多久（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// 这个状态是在最近一次 `sotty send`（或手机发消息）按下回车以后开始的：`sotty wait` 据此
    /// 不把上一轮的 done 当成这一轮的。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_send: bool,
    /// 最近一次发消息按下回车是多久以前（毫秒）；没发过时没有这一项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said_ms: Option<u64>,
    /// blocked 时画面上的菜单（问题和选项），给调用方转告人。只给带了有效 token 的调用方。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<SessionPrompt>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPrompt {
    pub question: String,
    pub options: Vec<String>,
}

// 菜单文字来自终端里的程序：只给字节数。
impl std::fmt::Debug for SessionPrompt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionPrompt")
            .field("question_bytes", &self.question.len())
            .field("options", &self.options.len())
            .finish()
    }
}

/// `pane` 请求要做的事。`target` 是对方 pane 的编号（`session.list` 的 `pane_id`）；`run` 不需要，
/// 新 tab 开在调用方旁边。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PaneCommand {
    /// 像手机发消息一样：粘贴，等 agent 收下，再按回车。回车按下以后才回复。
    Send { target: String, text: String },
    /// 屏幕上现在的文字。
    Screen { target: String },
    /// agent 自己的会话记录里最后 `last` 条。
    Chat { target: String, last: usize },
    /// 按一下 Escape（打断 agent 这一轮）。
    Interrupt { target: String },
    /// 在调用方的 tab 右边开一个新 tab（不切过去），shell 准备好以后敲 `line`。回新 pane 的编号。
    Run {
        line: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
}

// 文字、命令行可能带任何东西：只给字节数。
impl std::fmt::Debug for PaneCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Send { target, text } => f
                .debug_struct("Send")
                .field("target", &format_args!("{}", quoted(target)))
                .field("text_bytes", &text.len())
                .finish(),
            Self::Screen { target } | Self::Chat { target, .. } | Self::Interrupt { target } => f
                .debug_struct(self.name())
                .field("target", &format_args!("{}", quoted(target)))
                .finish(),
            Self::Run { line, cwd } => f
                .debug_struct("Run")
                .field("line_bytes", &line.len())
                .field("cwd_bytes", &cwd.as_ref().map(String::len))
                .finish(),
        }
    }
}

impl PaneCommand {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Send { .. } => "send",
            Self::Screen { .. } => "screen",
            Self::Chat { .. } => "chat",
            Self::Interrupt { .. } => "interrupt",
            Self::Run { .. } => "run",
        }
    }

    /// 要操作的 pane；`run` 没有。
    pub fn target(&self) -> Option<&str> {
        match self {
            Self::Send { target, .. }
            | Self::Screen { target }
            | Self::Chat { target, .. }
            | Self::Interrupt { target } => Some(target),
            Self::Run { .. } => None,
        }
    }
}

#[derive(Deserialize)]
struct PaneParams {
    auth: Auth,
    command: PaneCommand,
}

// 对端发来的名字截到 [`MAX_QUOTED`] 字节；payload、说明、标题、目录可能带命令行、路径：只给
// 字节数。
impl std::fmt::Debug for AgentEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            v,
            auth,
            agent,
            event,
            agent_pid,
            payload,
        } = self;
        f.debug_struct("AgentEvent")
            .field("v", v)
            .field("auth", auth)
            .field("agent", &format_args!("{}", quoted(agent)))
            .field("event", &format_args!("{}", quoted(event)))
            .field("agent_pid", agent_pid)
            .field("payload_bytes", &encoded_len(payload))
            .finish()
    }
}

impl std::fmt::Debug for AgentReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            v,
            auth,
            state,
            kind,
            session_id,
            agent_pid,
            msg,
        } = self;
        let quote = |s: &Option<String>| match s {
            Some(s) => format!("Some({})", quoted(s)),
            None => "None".to_owned(),
        };
        f.debug_struct("AgentReport")
            .field("v", v)
            .field("auth", auth)
            .field("state", &format_args!("{}", quoted(state)))
            .field("kind", &format_args!("{}", quote(kind)))
            .field("session_id", &format_args!("{}", quote(session_id)))
            .field("agent_pid", agent_pid)
            .field("msg_bytes", &msg.as_ref().map(String::len))
            .finish()
    }
}

impl std::fmt::Debug for SessionInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            pane_id,
            tab_index,
            active,
            title,
            cwd,
            pid,
            exited,
            agent,
        } = self;
        f.debug_struct("SessionInfo")
            .field("pane_id", pane_id)
            .field("tab_index", tab_index)
            .field("active", active)
            .field("title_bytes", &title.len())
            .field("cwd_bytes", &cwd.as_ref().map(String::len))
            .field("pid", pid)
            .field("exited", exited)
            .field("agent", agent)
            .finish()
    }
}

/// 仅本地经过pane token校验的CLI可启停共享，不包含配对秘密。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum RemoteShare {
    Start { bind: String, host: String },
    Stop,
}

#[derive(Deserialize)]
struct ShareParams {
    auth: Auth,
    command: RemoteShare,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    RemoteShare {
        auth: Auth,
        command: RemoteShare,
    },
    AgentEvent(AgentEvent),
    AgentReport(AgentReport),
    /// 列出 pane。带了任意一个有效 pane 的 `auth`，才在结果里给出标题（标题可能含有
    /// 命令行、路径这类内容，Sotty 外面的进程不该随便拿到）。
    SessionList {
        auth: Option<Auth>,
    },
    /// 操作别的 pane（[`PaneCommand`]），必须带有效的 pane token。
    Pane {
        auth: Auth,
        command: PaneCommand,
    },
}

/// 收到的一条消息。`id` 为 `None` 时是 notification，不回复。
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    pub id: Option<Value>,
    pub request: Request,
}

#[derive(Serialize, Deserialize)]
struct Envelope {
    jsonrpc: String,
    method: String,
    #[serde(default)]
    params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<Value>,
}

/// 解析一行。不认识的方法、版本不对、字段不全都返回错误，由调用方决定是否回复。
pub fn decode(line: &[u8]) -> Result<Incoming, String> {
    let env: Envelope =
        serde_json::from_slice(line).map_err(|e| format!("invalid JSON-RPC: {}", reason(&e)))?;
    if env.jsonrpc != "2.0" {
        return Err(format!(
            "unsupported jsonrpc version {}",
            quoted(&env.jsonrpc)
        ));
    }
    let version = env.params.get("v").and_then(Value::as_u64);
    let request = match env.method.as_str() {
        METHOD_REMOTE_SHARE => {
            let p: ShareParams = params(env.params)?;
            Request::RemoteShare {
                auth: p.auth,
                command: p.command,
            }
        }
        METHOD_SESSION_LIST => Request::SessionList {
            auth: serde_json::from_value::<Auth>(env.params.clone()).ok(),
        },
        METHOD_PANE => {
            let p: PaneParams = params(env.params)?;
            Request::Pane {
                auth: p.auth,
                command: p.command,
            }
        }
        method => {
            if version != Some(u64::from(PROTOCOL_VERSION)) {
                return Err(format!(
                    "unsupported protocol version {version:?} for {}",
                    quoted(method)
                ));
            }
            match method {
                METHOD_AGENT_EVENT => Request::AgentEvent(params(env.params)?),
                METHOD_AGENT_REPORT => Request::AgentReport(params(env.params)?),
                other => return Err(format!("unknown method {}", quoted(other))),
            }
        }
    };
    Ok(Incoming {
        id: env.id,
        request,
    })
}

/// 对端发来的字符串写进错误信息和日志时最多留 [`MAX_QUOTED`] 字节，超了截断并标出原长度：
/// 不让一行日志被几百 KB 的垃圾撑满。
pub fn quoted(s: &str) -> String {
    if s.len() <= MAX_QUOTED {
        return format!("{s:?}");
    }
    let end = (0..=MAX_QUOTED)
        .rev()
        .find(|&i| s.is_char_boundary(i))
        .unwrap_or(0);
    format!("{:?}… ({} bytes)", &s[..end], s.len())
}

/// [`quoted`] 最多留的字节数。
pub const MAX_QUOTED: usize = 64;

fn params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|e| format!("invalid params: {}", reason(&e)))
}

/// 解析失败的原因，会写进日志。字段类型不对时 serde 的原话带着那个值（可能是 token、msg），
/// 所以只说是哪一种错；语法错误只有位置，不带原文，照原话。
fn reason(e: &serde_json::Error) -> String {
    match e.classify() {
        serde_json::error::Category::Data => "a field has the wrong type or is missing".into(),
        _ => e.to_string(),
    }
}

/// 一行 notification（含结尾的 `\n`）。
pub fn encode_notification(method: &str, params: &impl Serialize) -> Vec<u8> {
    line(&Envelope {
        jsonrpc: "2.0".into(),
        method: method.into(),
        params: serde_json::to_value(params).expect("params serialize"),
        id: None,
    })
}

pub fn encode_request(method: &str, params: &impl Serialize, id: u64) -> Vec<u8> {
    line(&Envelope {
        jsonrpc: "2.0".into(),
        method: method.into(),
        params: serde_json::to_value(params).expect("params serialize"),
        id: Some(id.into()),
    })
}

/// 回复：`Ok` 是 result，`Err` 是 JSON-RPC 错误（code 用 -32000 一类的服务端错误）。
pub fn encode_response(id: &Value, result: Result<Value, String>) -> Vec<u8> {
    let body = match result {
        Ok(result) => serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(message) => serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32000, "message": message},
        }),
    };
    line(&body)
}

fn line(value: &impl Serialize) -> Vec<u8> {
    let mut out = serde_json::to_vec(value).expect("serialize");
    out.push(b'\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> Auth {
        Auth {
            pane_id: "pane".into(),
            token: "tok".into(),
        }
    }

    #[test]
    fn agent_event_round_trips() {
        let event = AgentEvent {
            v: PROTOCOL_VERSION,
            auth: auth(),
            agent: "claude".into(),
            event: "Stop".into(),
            agent_pid: Some(42),
            payload: serde_json::json!({"session_id": "abc"}),
        };
        let bytes = encode_notification(METHOD_AGENT_EVENT, &event);
        assert_eq!(bytes.last(), Some(&b'\n'));
        let text = std::str::from_utf8(&bytes).unwrap();
        // pane_id 和 token 平铺在 params 里，和设计草案的格式一致。
        assert!(text.contains(r#""pane_id":"pane""#), "{text}");
        let incoming = decode(&bytes).unwrap();
        assert_eq!(
            incoming,
            Incoming {
                id: None,
                request: Request::AgentEvent(event)
            }
        );
    }

    #[test]
    fn request_keeps_id() {
        let bytes = encode_request(METHOD_SESSION_LIST, &serde_json::json!({}), 7);
        assert_eq!(
            decode(&bytes).unwrap(),
            Incoming {
                id: Some(7.into()),
                request: Request::SessionList { auth: None }
            }
        );
        let with_auth = encode_request(METHOD_SESSION_LIST, &auth(), 8);
        assert_eq!(
            decode(&with_auth).unwrap().request,
            Request::SessionList { auth: Some(auth()) }
        );
    }

    #[test]
    fn rejects_bad_messages() {
        assert!(decode(b"not json").is_err());
        assert!(decode(br#"{"jsonrpc":"1.0","method":"session.list"}"#).is_err());
        assert!(decode(br#"{"jsonrpc":"2.0","method":"nope","params":{"v":1}}"#).is_err());
        // 版本不对的上报整条拒收。
        let v2 = br#"{"jsonrpc":"2.0","method":"agent.report","params":{"v":2,"pane_id":"p","token":"t","state":"idle"}}"#;
        assert!(decode(v2).is_err());
        // 缺 token。
        let no_token = br#"{"jsonrpc":"2.0","method":"agent.report","params":{"v":1,"pane_id":"p","state":"idle"}}"#;
        assert!(decode(no_token).is_err());
        // 类型不对的字段，错误里不带它的值：token 写成了数字、方法名不是字符串。
        let bad_token = br#"{"jsonrpc":"2.0","method":"agent.report","params":{"v":1,"pane_id":"p","token":987654321,"state":"idle"}}"#;
        let err = decode(bad_token).unwrap_err();
        assert!(err.starts_with("invalid params: "), "{err}");
        assert!(!err.contains("987654321"), "{err}");
        let bad_method = br#"{"jsonrpc":"2.0","method":424242}"#;
        let err = decode(bad_method).unwrap_err();
        assert!(err.starts_with("invalid JSON-RPC: "), "{err}");
        assert!(!err.contains("424242"), "{err}");
    }

    /// 版本号、方法名是对端随便发的：错误信息里最多留 64 字节，标出原长度。
    #[test]
    fn errors_quote_at_most_64_bytes() {
        let line = |jsonrpc: &str, method: &str, v: bool| {
            let params = if v {
                serde_json::json!({ "v": PROTOCOL_VERSION })
            } else {
                serde_json::json!({})
            };
            let msg = serde_json::json!({ "jsonrpc": jsonrpc, "method": method, "params": params });
            decode(msg.to_string().as_bytes()).err().unwrap()
        };
        let long = format!("{}{}", "a".repeat(63), "é".repeat(100));
        let cut = format!("\"{}\"… (263 bytes)", "a".repeat(63));
        assert_eq!(
            line(&long, "x", true),
            format!("unsupported jsonrpc version {cut}")
        );
        assert_eq!(line("2.0", &long, true), format!("unknown method {cut}"));
        assert_eq!(
            line("2.0", &long, false),
            format!("unsupported protocol version None for {cut}")
        );
        // 全是一个字节的字符：65 个正好留 64 个。
        assert_eq!(
            line("2.0", &"a".repeat(65), true),
            format!("unknown method \"{}\"… (65 bytes)", "a".repeat(64))
        );
        let exact = "b".repeat(64);
        assert_eq!(
            line("2.0", &exact, true),
            format!("unknown method \"{exact}\"")
        );
        assert_eq!(
            line("1.0", "x", true),
            "unsupported jsonrpc version \"1.0\""
        );
    }

    /// 整串比对：多打一个字段、把说明或路径换成原文都会挂。对端发来的名字截到 64 字节。
    #[test]
    fn message_debug_is_exact() {
        let v = PROTOCOL_VERSION;
        let event = AgentEvent {
            v,
            auth: auth(),
            agent: "claude".into(),
            event: "e".repeat(65),
            agent_pid: Some(7),
            payload: serde_json::json!({ "msg": "~/secret" }),
        };
        assert_eq!(
            format!("{event:?}"),
            format!(
                concat!(
                    r#"AgentEvent {{ v: {}, auth: Auth {{ pane_id: "pane", token: "<redacted>" }}, "#,
                    r#"agent: "claude", event: "{}"… (65 bytes), agent_pid: Some(7), payload_bytes: 18 }}"#,
                ),
                v,
                "e".repeat(64)
            )
        );
        let report = AgentReport {
            v,
            auth: Auth {
                pane_id: "p".repeat(100),
                token: "tok".into(),
            },
            state: "blocked".into(),
            kind: Some("permission".into()),
            session_id: None,
            agent_pid: None,
            msg: Some("approve ~/secret".into()),
        };
        assert_eq!(
            format!("{report:?}"),
            format!(
                concat!(
                    r#"AgentReport {{ v: {}, auth: Auth {{ pane_id: "{}"… (100 bytes), token: "<redacted>" }}, "#,
                    r#"state: "blocked", kind: Some("permission"), session_id: None, agent_pid: None, "#,
                    r#"msg_bytes: Some(16) }}"#,
                ),
                v,
                "p".repeat(64)
            )
        );
        let info = SessionInfo {
            pane_id: "pane".into(),
            tab_index: 2,
            active: true,
            title: "ssh secret-host".into(),
            cwd: Some("/secret".into()),
            pid: 42,
            exited: false,
            agent: None,
        };
        assert_eq!(
            format!("{info:?}"),
            concat!(
                r#"SessionInfo { pane_id: "pane", tab_index: 2, active: true, title_bytes: 15, "#,
                r#"cwd_bytes: Some(7), pid: 42, exited: false, agent: None }"#,
            )
        );
    }

    #[test]
    fn token_check_and_redacted_debug() {
        let a = auth();
        assert!(a.verify("tok"));
        assert!(!a.verify("toK"));
        assert!(!a.verify("to"));
        assert!(!a.verify("tokk"));
        let debug = format!("{a:?}");
        assert_eq!(debug, r#"Auth { pane_id: "pane", token: "<redacted>" }"#);
        assert!(debug.contains("pane"), "{debug}");
        assert!(!debug.contains("tok\""), "token leaked into Debug: {debug}");
        // 包含 Auth 的消息也一样。
        let report = AgentReport {
            v: PROTOCOL_VERSION,
            auth: Auth {
                pane_id: "p".into(),
                token: "secret-token".into(),
            },
            state: "idle".into(),
            kind: None,
            session_id: None,
            agent_pid: None,
            msg: None,
        };
        assert!(!format!("{report:?}").contains("secret-token"));
    }

    #[test]
    fn small_payloads_are_left_alone() {
        let mut p = serde_json::json!({"session_id": "s", "tool_name": "Bash"});
        let before = p.clone();
        assert!(!trim_payload(&mut p, MAX_PAYLOAD_BYTES));
        assert_eq!(p, before);
    }

    #[test]
    fn long_strings_are_shortened_first() {
        let big = "日".repeat(200_000); // 600 KB，按字节截断时不能切开多字节字符
        let mut p = serde_json::json!({"session_id": "s", "tool_response": {"stdout": big}});
        assert!(trim_payload(&mut p, MAX_PAYLOAD_BYTES));
        assert!(encoded_len(&p) <= MAX_PAYLOAD_BYTES);
        let stdout = p["tool_response"]["stdout"].as_str().unwrap();
        assert!(stdout.len() <= MAX_STRING_BYTES + '…'.len_utf8());
        assert!(stdout.ends_with('…'));
        assert_eq!(p["session_id"], "s");
        assert_eq!(p["sotty_truncated"], true);
    }

    #[test]
    fn too_many_fields_fall_back_to_top_level_scalars() {
        let many: Vec<String> = (0..2000).map(|i| format!("{i:0>200}")).collect();
        let mut p =
            serde_json::json!({"session_id": "s", "hook_event_name": "PostToolUse", "items": many});
        assert!(trim_payload(&mut p, 64 * 1024));
        assert_eq!(
            p,
            serde_json::json!({"session_id": "s", "hook_event_name": "PostToolUse", "sotty_truncated": true})
        );
    }

    #[test]
    fn many_small_top_level_fields_fall_back_to_essentials() {
        let mut map = serde_json::Map::new();
        for i in 0..5000 {
            map.insert(format!("field_{i}"), Value::from(i));
        }
        map.insert("session_id".into(), "s".into());
        map.insert("hook_event_name".into(), "Stop".into());
        let mut p = Value::Object(map);
        assert!(trim_payload(&mut p, 4 * 1024));
        assert!(encoded_len(&p) <= 4 * 1024, "{}", encoded_len(&p));
        assert_eq!(
            p,
            serde_json::json!({"session_id": "s", "hook_event_name": "Stop", "sotty_truncated": true})
        );
    }

    #[test]
    fn response_shapes() {
        let ok: Value =
            serde_json::from_slice(&encode_response(&1.into(), Ok(serde_json::json!([])))).unwrap();
        assert_eq!(ok["result"], serde_json::json!([]));
        let err: Value =
            serde_json::from_slice(&encode_response(&1.into(), Err("boom".into()))).unwrap();
        assert_eq!(err["error"]["message"], "boom");
    }
}
