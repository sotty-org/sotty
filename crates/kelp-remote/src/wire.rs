//! v2 JSON 值类型；帧边界和大小限制由传输层执行。输入不实现 Debug。
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 2;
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
            | Self::Resize { id, .. } => *id,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    Text { text: String },
    Paste { text: String },
    Key { key: String, mods: u8 },
    Focus { focused: bool },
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
}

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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}
