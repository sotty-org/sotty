//! v2 JSON 值类型；帧边界和大小限制由传输层执行。输入不实现 Debug。
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 3;
/// `say` 一条消息最多这么多字节（UTF-8）。
pub const SAY_MAX: usize = 16 * 1024;
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Hello {
        id: u64,
        version: u32,
        token: String,
        device: String,
    },
    Catalog {
        id: u64,
    },
    Watch {
        id: u64,
        terminal: u64,
        rows: u16,
    },
    Unwatch {
        id: u64,
        view: u64,
    },
    Acquire {
        id: u64,
    },
    Renew {
        id: u64,
        lease: u64,
    },
    Release {
        id: u64,
        lease: u64,
    },
    Input {
        id: u64,
        terminal: u64,
        lease: u64,
        seq: u64,
        input: Input,
    },
    Resize {
        id: u64,
        terminal: u64,
        lease: u64,
        seq: u64,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    },
    /// 下载 catalog 列出的字体文件的一块；不需要控制权。
    Font {
        id: u64,
        font: String,
        offset: u64,
    },
    /// 在 catalog 列出的文件夹里新建 tab；`window` 为 null 时用最前面的终端窗口。需要控制权。
    NewTab {
        id: u64,
        lease: u64,
        folder: String,
        window: Option<u64>,
    },
    /// 关一个 tab，Mac 上不再确认。需要控制权。
    CloseTab {
        id: u64,
        lease: u64,
        tab: u64,
    },
    /// 订阅一个终端的副本流（`docs/design/remote-replica.md` §3）。`replica` 是客户端内核的副本版本（源码的哈希），
    /// 必须和这个终端的内核相同，否则回 `Unsupported`；`from` 是断线前读到的位置，接得上就只补后面的，否则先发快照。
    /// 回 `watching`，之后是这个 view 的 `mirror`。
    Mirror {
        id: u64,
        terminal: u64,
        replica: String,
        #[serde(default)]
        from: Option<u64>,
    },
    /// 副本已经用到了 `seq`。Host 每个 view 只发出有限的未确认数据（`MIRROR_WINDOW`）。不回复。
    MirrorAck {
        id: u64,
        view: u64,
        seq: u64,
    },
    /// 像在 Mac 键盘上打字一样写进终端，不需要控制权。只收 `text`、`paste`、`key`。回 `ack`。
    Type {
        id: u64,
        terminal: u64,
        input: Input,
    },
    /// 给终端里的 agent 发一条消息：作为粘贴写进去，等它收下后再按回车。回 `ack`。
    Say {
        id: u64,
        terminal: u64,
        text: String,
    },
    /// 终端现在屏幕上的文字。回 `screen`。
    Screen {
        id: u64,
        terminal: u64,
    },
    /// 订阅终端里 agent 的对话（它自己的会话记录）。回 `watching`，之后是这个 view 的 `chat`，
    /// agent 等人选的时候还有 `prompt`；用 `unwatch` 退订。没有能读的会话记录时回 `MissingChat`。
    Chat {
        id: u64,
        terminal: u64,
    },
    /// 在终端画面上的菜单里选第 `option` 项（从 0 数）。`prompt` 是手机看到的那个菜单的 `key`：
    /// 菜单已经换了或者没了就不按，回 `PromptChanged`。回 `ack`。
    Answer {
        id: u64,
        terminal: u64,
        prompt: String,
        option: u32,
    },
}
impl Request {
    pub fn id(&self) -> u64 {
        match self {
            Self::Hello { id, .. }
            | Self::Catalog { id }
            | Self::Watch { id, .. }
            | Self::Unwatch { id, .. }
            | Self::Acquire { id, .. }
            | Self::Renew { id, .. }
            | Self::Release { id, .. }
            | Self::Input { id, .. }
            | Self::Resize { id, .. }
            | Self::Font { id, .. }
            | Self::NewTab { id, .. }
            | Self::CloseTab { id, .. }
            | Self::Mirror { id, .. }
            | Self::MirrorAck { id, .. }
            | Self::Type { id, .. }
            | Self::Say { id, .. }
            | Self::Screen { id, .. }
            | Self::Chat { id, .. }
            | Self::Answer { id, .. } => *id,
        }
    }
    /// 新建、关闭 tab：每个连接共用一份在途和速率额度。
    pub fn is_tab_op(&self) -> bool {
        matches!(self, Self::NewTab { .. } | Self::CloseTab { .. })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    Text {
        text: String,
    },
    Paste {
        text: String,
    },
    Key {
        key: String,
        mods: u8,
    },
    Focus {
        focused: bool,
    },
    /// 手机上竖着拖了 `lines` 行（正数往回看），手指在 (`col`, `row`)。Host 按终端当前的模式发给程序
    /// （鼠标上报）或转成方向键，和 Mac 上的滚轮一样；该滚视口的时候什么也不发（手机滚自己的副本）。
    Wheel {
        lines: i32,
        col: u16,
        row: u16,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Welcome {
        id: u64,
        version: u32,
        host_epoch: String,
    },
    Catalog {
        id: u64,
        terminals: Vec<Terminal>,
        control: HostControl,
        /// 旧 Host 不发；缺省为空，客户端按 `terminals[].tab` 自行分组。
        #[serde(default)]
        tabs: Vec<Tab>,
        #[serde(default)]
        fonts: Vec<Font>,
        /// 旧 Host 不发；缺省为空，客户端据此不显示新建入口。
        #[serde(default)]
        folders: Vec<Folder>,
    },
    Watching {
        id: u64,
        view: u64,
    },
    Control {
        id: u64,
        lease: u64,
    },
    Ack {
        id: u64,
        status: AckStatus,
        #[serde(default)]
        written: usize,
    },
    Error {
        id: Option<u64>,
        code: String,
        message: String,
    },
    State(State),
    /// `data` 是 base64 的原始字节，最多 [`crate::font::CHUNK`]；`offset + 解码长度 == total` 即结束。
    FontChunk {
        id: u64,
        font: String,
        offset: u64,
        total: u64,
        data: String,
    },
    /// `new_tab` 成功：新 tab 和它唯一的 pane。
    TabOpened {
        id: u64,
        tab: u64,
        terminal: u64,
    },
    /// `close_tab` 成功。
    TabClosed {
        id: u64,
        tab: u64,
    },
    /// 一个 view 的副本流，按顺序：快照之后接着它的位置，后面每帧接着前一帧。
    Mirror {
        view: u64,
        frames: Vec<MirrorFrame>,
    },
    Screen {
        id: u64,
        text: String,
    },
    /// 一个聊天 view 的新条目。`reset` 时手机先清空再放：第一批，或者 agent 换了会话。
    Chat {
        view: u64,
        reset: bool,
        entries: Vec<ChatEntry>,
    },
    /// 一个聊天 view 的终端画面上现在等人选的菜单；选完、没了是 null。变了才发。
    Prompt {
        view: u64,
        prompt: Option<Prompt>,
    },
}

/// 聊天里的一条，见 `sotty_agents::transcript::Entry`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatEntry {
    User {
        text: String,
        /// Unix 毫秒。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    Agent {
        text: String,
    },
    Tool {
        #[serde(default)]
        id: String,
        name: String,
        detail: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<ToolInput>,
    },
    /// 前面 `id` 那次调用的结果。
    Result {
        id: String,
        output: String,
        error: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        diff: Vec<FileDiff>,
    },
    Done,
}

/// 工具调用里手机要展开显示的部分。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolInput {
    Command { command: String },
    Diff { files: Vec<FileDiff> },
    Todos { items: Vec<Todo> },
    Plan { text: String },
    Questions { items: Vec<Question> },
}

/// 一个文件的改动，统一 diff 的行（`@@` 段落头，其余以 ` `、`+`、`-` 开头）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    pub lines: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    pub text: String,
    /// `pending`、`in_progress`、`completed`。
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub header: String,
    pub question: String,
    pub options: Vec<Choice>,
    pub multi: bool,
}

/// 菜单或者提问里的一个选项和它的说明。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub label: String,
    #[serde(default)]
    pub hint: String,
}

/// 终端画面上 agent 等人选的菜单，见 `sotty_agents::prompt::Prompt`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    /// 回答时原样带回（`answer` 的 `prompt`）。
    pub key: String,
    pub title: Option<String>,
    pub question: Option<String>,
    pub body: Vec<String>,
    pub options: Vec<Choice>,
}

/// 副本流的一帧。`seq` 是这一帧开始的位置：输出按字节计，一次改尺寸计 1。`data` 是 base64。
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MirrorFrame {
    /// Host 内核的导出（只带最近一段历史），副本整个换成它；`seq` 是它在流里的位置。格子的像素
    /// 尺寸不在导出里，副本按这里的建（图片占几格按它算）。
    Snapshot {
        seq: u64,
        data: String,
        cell_width: u16,
        cell_height: u16,
    },
    Output {
        seq: u64,
        data: String,
    },
    Resize {
        seq: u64,
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    },
    /// 流到 `seq` 为止时 Host 状态的校验值（`Terminal::replica_digest`，16 位十六进制）。副本到了同一个
    /// 位置算自己的，对不上就是哪里漏了：丢掉副本，不带 `from` 重新订阅。
    Digest {
        seq: u64,
        value: String,
    },
}

/// 每个 view 最多发出这么多还没确认的输出（快照另算），和最多这么多条还没确认的 `mirror`。
pub const MIRROR_WINDOW: usize = 512 << 10;
pub const MIRROR_IN_FLIGHT: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AckStatus {
    Ok,
    Accepted,
    Written,
    Canceled,
    Partial,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostControl {
    pub owner: Owner,
    pub device: Option<String>,
    pub connected: bool,
    pub mine: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Terminal {
    pub terminal: u64,
    pub tab: u64,
    pub title: String,
    pub cwd: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub owner: Owner,
    pub device: Option<String>,
    pub connected: bool,
    pub exited: bool,
    /// 在所属 tab 布局里的归一化矩形 `[x, y, w, h]`，0–1，4 位小数。
    #[serde(default = "whole")]
    pub rect: [f64; 4],
    /// pane 自己的状态，不含 `bell`。
    #[serde(default)]
    pub status: Option<Status>,
    /// 前台的 agent：`claude`、`codex`、`agy` 或别的 CLI 报的名字。`claude`、`codex` 可以订阅 `chat`。
    #[serde(default)]
    pub agent: Option<String>,
    /// agent 会话里最后一条消息的开头（列表上显示）；`from_agent` 为 false 时是人发的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    pub text: String,
    pub from_agent: bool,
    /// 会话记录最后写入的时间，Unix 秒。
    pub at: u64,
}
fn whole() -> [f64; 4] {
    [0.0, 0.0, 1.0, 1.0]
}

/// tab 和 pane 的 agent 状态，规则与 Mac tab 条相同。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Working,
    Blocked,
    Done,
    DoneSeen,
    Error,
    /// 响过铃。2026-11-13 起 Mac 不再发（tab 上不标响铃），留着是为了还能解码旧版 Mac 发来的。
    Bell,
}

/// Mac 上一个终端窗口里的一个 tab。标题和组名可能带路径，不实现 Debug。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub tab: u64,
    pub window: u64,
    /// 0 为最前。
    pub window_index: u32,
    pub index: u32,
    pub active: bool,
    pub title: String,
    pub group: Option<Group>,
    pub focused: Option<u64>,
    pub status: Option<Status>,
    pub bypass: bool,
}

/// 侧栏分组；key 不透明，只用来把同组的 tab 放在一起。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub key: String,
    pub title: String,
}

/// 可以在里面新建 tab 的文件夹。路径和标题可能暴露目录结构，Debug 只给字节数。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    /// 不透明；文件夹分组的 key 与 `tabs[].group.key` 相同，Home 是 `"home"`。
    pub key: String,
    pub title: String,
    /// 只用于显示，客户端不能拿它指定目录。
    pub path: String,
}
impl std::fmt::Debug for Folder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Folder")
            .field("key_bytes", &self.key.len())
            .field("title_bytes", &self.title.len())
            .field("path_bytes", &self.path.len())
            .finish()
    }
}

/// 终端渲染在用、可以下载的字体文件。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Font {
    /// 文件内容的 SHA-256，小写十六进制；也是下载 ID。
    pub font: String,
    pub family: String,
    pub style: String,
    pub roles: Vec<FontRole>,
    pub bytes: u64,
    pub format: FontFormat,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontRole {
    Primary,
    Symbols,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontFormat {
    Ttf,
    Otf,
    Ttc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    Local,
    Remote,
    Unowned,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub view: u64,
    pub revision: u64,
    pub cols: u16,
    pub rows: u16,
    pub foreground: u32,
    pub background: u32,
    pub cursor: Cursor,
    pub lines: Vec<Vec<Glyph>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    pub visible: bool,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Glyph {
    pub col: u16,
    pub text: String,
    pub width: u8,
    pub fg: u32,
    pub bg: u32,
    pub flags: u8,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn state_is_flat_and_requests_reject_unknown_fields() {
        let state = State {
            view: 2,
            revision: 3,
            cols: 2,
            rows: 1,
            foreground: 0xffffff,
            background: 0,
            cursor: Cursor {
                row: 0,
                col: 0,
                visible: true,
            },
            lines: vec![vec![]],
        };
        let value = serde_json::to_value(Response::State(state)).unwrap();
        assert_eq!(value["type"], "state");
        assert_eq!(value["view"], 2);
        assert!(
            serde_json::from_str::<Request>(r#"{"type":"catalog","id":1,"token":"bad"}"#).is_err()
        );
    }

    #[test]
    fn v2_extension_fields_are_optional_and_font_messages_are_snake_case() {
        let old = r#"{"type":"catalog","id":1,"control":{"owner":"unowned","device":null,"connected":false,"mine":false},
            "terminals":[{"terminal":1,"tab":2,"title":"t","cwd":null,"cols":80,"rows":24,"owner":"local","device":null,"connected":true,"exited":false}]}"#;
        match serde_json::from_str::<Response>(old).unwrap() {
            Response::Catalog {
                terminals,
                tabs,
                fonts,
                ..
            } => {
                assert!(tabs.is_empty() && fonts.is_empty());
                assert_eq!(terminals[0].rect, [0.0, 0.0, 1.0, 1.0]);
                assert_eq!(terminals[0].status, None);
            }
            _ => panic!("catalog"),
        }
        let request: Request =
            serde_json::from_str(r#"{"type":"font","id":3,"font":"ab","offset":65536}"#).unwrap();
        assert!(matches!(
            request,
            Request::Font {
                id: 3,
                offset: 65536,
                ..
            }
        ));
        let chunk = Response::FontChunk {
            id: 3,
            font: "ab".into(),
            offset: 0,
            total: 1,
            data: "AA==".into(),
        };
        assert_eq!(serde_json::to_value(chunk).unwrap()["type"], "font_chunk");
        assert_eq!(serde_json::to_value(Status::DoneSeen).unwrap(), "done_seen");
    }

    #[test]
    fn tab_requests_and_folders_use_the_documented_names() {
        let open: Request = serde_json::from_str(
            r#"{"type":"new_tab","id":5,"lease":9,"folder":"home","window":null}"#,
        )
        .unwrap();
        assert!(matches!(
            &open,
            Request::NewTab { id: 5, lease: 9, folder, window: None } if folder == "home"
        ));
        assert!(open.is_tab_op());
        let close: Request =
            serde_json::from_str(r#"{"type":"close_tab","id":6,"lease":9,"tab":3}"#).unwrap();
        assert!(matches!(close, Request::CloseTab { id: 6, tab: 3, .. }));
        assert!(
            serde_json::from_str::<Request>(
                r#"{"type":"close_tab","id":6,"lease":9,"tab":3,"path":"/"}"#
            )
            .is_err(),
            "unknown fields are refused"
        );
        let opened = serde_json::to_value(Response::TabOpened {
            id: 5,
            tab: 2,
            terminal: 4,
        })
        .unwrap();
        assert_eq!(
            opened,
            serde_json::json!({"type":"tab_opened","id":5,"tab":2,"terminal":4})
        );
        let closed = serde_json::to_value(Response::TabClosed { id: 6, tab: 3 }).unwrap();
        assert_eq!(
            closed,
            serde_json::json!({"type":"tab_closed","id":6,"tab":3})
        );
        let folder = Folder {
            key: "folder:/Users/someone/secret".into(),
            title: "secret".into(),
            path: "/Users/someone/secret".into(),
        };
        let shown = format!("{folder:?}");
        assert!(!shown.contains("secret"), "{shown}");
        assert_eq!(
            serde_json::to_value(&folder).unwrap(),
            serde_json::json!({"key":"folder:/Users/someone/secret","title":"secret","path":"/Users/someone/secret"})
        );
    }
}
