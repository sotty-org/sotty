//! sotty-ipc：Sotty 的本地控制接口（设计草案 §6.1）。
//!
//! 每个 Sotty 实例在运行目录下监听一个 unix socket，协议是 NDJSON 上的 JSON-RPC 2.0：
//! 每行一个对象，`params` 里带协议版本 `v`。agent 的 hook 经 `sotty` CLI 上报用 notification
//! （没有 `id`，服务端不回复）；`session.list` 这类查询用 request。
//!
//! 安全：运行目录 0700、socket 0600，只有同一个用户能连；每条上报还带 pane 的 token，
//! 由 app 校验（这个 crate 不知道 token）。

mod client;
mod deadline;
mod path;
mod protocol;
mod server;

pub use client::{NOTIFY_DEADLINE, notify, request};
pub use path::{instance_socket, latest_link, runtime_dir};
pub use protocol::{
    AgentEvent, AgentReport, Auth, Incoming, MAX_PAYLOAD_BYTES, MAX_QUOTED, MAX_SEND_BYTES,
    METHOD_AGENT_EVENT, METHOD_AGENT_REPORT, METHOD_PANE, METHOD_REMOTE_SHARE, METHOD_SESSION_LIST,
    PROTOCOL_VERSION, PaneCommand, RemoteShare, Request, SessionAgent, SessionInfo, SessionPrompt,
    decode, encode_notification, encode_request, encode_response, quoted, trim_payload,
};
pub use server::{CONNECTION_DEADLINE, MAX_CONNECTIONS, Server, ServerHandle};

/// 一个连接最多读这么多字节，超出的部分丢弃（hook 的 JSON 一般只有几 KB）。
pub const MAX_MESSAGE_BYTES: usize = 1 << 20;
