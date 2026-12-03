//! 会话恢复的数据（`docs/design/session-restore.md`）：每个窗口一份 JSON，这里编码，也在这里
//! 校验交回来的数据。规则见 sotty.h 的 `sotty_window_restore`。
//!
//! 交回来的数据来自用户目录里的文件，当它不可信：整份不用的情况返回 [`Reject`]，只丢一项的
//! 情况记进 [`SavedWindow::dropped`]。里面有路径和用户写的标题，Debug 只给长度。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value, json};
use sotty_agents::resume::{self, Agent, Resume};

use crate::groups::{GroupBy, GroupKey};
use crate::pane_tree::{Axis, Flat, flat_is_tree};

/// 格式的版本。只加可选字段时不升。
pub const VERSION: u64 = 1;
/// 交回来的数据最多这么多字节，再多整份不用。
pub const MAX_BYTES: usize = 256 * 1024;
/// JSON 最多嵌套这么多层（对象、数组都算一层）。
pub const MAX_NESTING: usize = 16;
/// 一个窗口最多恢复这么多 tab，多出来的丢掉。
pub const MAX_TABS: usize = 1024;
/// 一个 tab 最多这么多 pane，再多丢掉这个 tab。
pub const MAX_PANES: usize = 256;
/// 整个 app（所有窗口加起来）最多恢复这么多 pane，开到再开就超的 tab 丢掉。每个 pane 占一个
/// 伪终端，系统的伪终端总数有限（macOS 的 kern.tty.ptmx_max 默认 511）。
pub const MAX_RESTORED_PANES: usize = 256;
/// 收起的组最多这么多项，多出来的丢掉。
pub const MAX_COLLAPSED: usize = 1024;
/// 分屏比例夹到这个范围。
pub const RATIO: (f32, f32) = (0.05, 0.95);

/// 一个窗口要恢复的内容。
#[derive(Clone, Default, PartialEq)]
pub struct SavedWindow {
    /// 活动 tab 在 `tabs` 里的位置。
    pub active: usize,
    pub tabs: Vec<SavedTab>,
    /// 侧栏里收起的组。
    pub collapsed: Vec<(GroupBy, GroupKey)>,
    /// 读的时候丢了几项（只记日志用）。编码时不看它。
    pub dropped: usize,
}

#[derive(Clone, PartialEq)]
pub struct SavedTab {
    /// 对外编号；没有、或者不是合法的 UUID 时是 None（恢复时换新的）。
    pub uid: Option<String>,
    /// 分屏，平铺（[`Flat`]）。读出来的一定能还原成一棵树。
    pub layout: Vec<Flat<SavedPane>>,
    /// 焦点 pane 是 `layout` 里的第几个 pane（只数叶子）。
    pub focus: usize,
    pub zoomed: bool,
    /// 按文件夹分组时这个 tab 上一次的项目根，本机的绝对路径，是焦点 pane 的 `cwd` 本身或者它的
    /// 上级（读的时候查）。恢复时先用它分组，后台找到真的以前不落进 Other。
    pub root: Option<PathBuf>,
}

#[derive(Clone, PartialEq)]
pub struct SavedPane {
    /// 对外编号（`SOTTY_PANE_ID`），同 [`SavedTab::uid`]。
    pub uid: Option<String>,
    /// 工作目录，绝对路径；在不在由恢复时查。
    pub cwd: Option<PathBuf>,
    /// 用户自己改的标题，最多 [`crate::tabbar::MAX_TITLE_CHARS`] 个字符。
    pub title: Option<String>,
    /// 退出时前台跑着的交互 agent 会话，恢复时敲一行命令接回来。
    pub agent: Option<Resume>,
}

impl std::fmt::Debug for SavedWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            active,
            tabs,
            collapsed,
            dropped,
        } = self;
        f.debug_struct("SavedWindow")
            .field("active", active)
            .field("tabs", tabs)
            // 按文件夹分的组是路径：只给个数。
            .field("collapsed", &collapsed.len())
            .field("dropped", dropped)
            .finish()
    }
}

/// 项目根只给字节数。
impl std::fmt::Debug for SavedTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            uid,
            layout,
            focus,
            zoomed,
            root,
        } = self;
        f.debug_struct("SavedTab")
            .field("uid", uid)
            .field("layout", layout)
            .field("focus", focus)
            .field("zoomed", zoomed)
            .field("root_bytes", &root.as_ref().map(|p| p.as_os_str().len()))
            .finish()
    }
}

/// 只给路径和标题的字节数。
impl std::fmt::Debug for SavedPane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            uid,
            cwd,
            title,
            agent,
        } = self;
        f.debug_struct("SavedPane")
            .field("uid", uid)
            .field("cwd_bytes", &cwd.as_ref().map(|p| p.as_os_str().len()))
            .field("title_bytes", &title.as_ref().map(String::len))
            .field("agent", agent)
            .finish()
    }
}

/// 整份不用的原因（写 debug 日志，不带内容）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    TooLarge,
    NotJson,
    TooDeep,
    Version,
    /// 丢完以后一个 tab 也不剩。
    Empty,
}

/// 编码。`window.tabs` 是空的也照样编，由调用方决定存不存。
pub fn encode(window: &SavedWindow) -> String {
    let encoded = encode_all(window);
    if encoded.len() <= MAX_BYTES {
        return encoded;
    }
    // 超了读回来整个窗口都不认：从最占地方的 agent 起不带，直到放得下，布局、目录、标题照样
    // 恢复。每个 agent 占的字节先算好（不算逗号，宁可多去一个），只再编一次。
    let mut window = window.clone();
    let mut agents: Vec<(usize, usize, usize)> = (window.tabs.iter().enumerate())
        .flat_map(|(t, tab)| {
            tab.layout
                .iter()
                .enumerate()
                .filter_map(move |(i, item)| match item {
                    Flat::Leaf(SavedPane { agent: Some(a), .. }) if a.valid() => {
                        Some((r#""agent":"#.len() + agent_json(a).to_string().len(), t, i))
                    }
                    _ => None,
                })
        })
        .collect();
    agents.sort_unstable_by(|a, b| b.cmp(a));
    let mut over = encoded.len() - MAX_BYTES;
    for (size, t, i) in agents {
        if over == 0 {
            break;
        }
        if let Flat::Leaf(pane) = &mut window.tabs[t].layout[i] {
            pane.agent = None;
        }
        over = over.saturating_sub(size);
    }
    encode_all(&window)
}

fn agent_json(agent: &Resume) -> Value {
    json!({
        "app": agent.agent.name(),
        "session": agent.session,
        "args": agent.args,
        "cwd": agent.cwd.to_str(),
    })
}

fn encode_all(window: &SavedWindow) -> String {
    let tabs: Vec<Value> = window.tabs.iter().map(encode_tab).collect();
    let collapsed: Vec<Value> = window
        .collapsed
        .iter()
        .filter_map(|(by, key)| Some(json!([by.name(), key_name(*by, key)?])))
        .collect();
    json!({
        "sotty_session": VERSION,
        "active": window.active,
        "collapsed": collapsed,
        "tabs": tabs,
    })
    .to_string()
}

fn encode_tab(tab: &SavedTab) -> Value {
    let layout: Vec<Value> = tab
        .layout
        .iter()
        .map(|item| match item {
            Flat::Split { axis, ratio } => json!({
                "split": match axis {
                    Axis::LeftRight => "right",
                    Axis::TopBottom => "down",
                },
                "ratio": ratio,
            }),
            Flat::Leaf(pane) => {
                let mut p = Map::new();
                if let Some(uid) = &pane.uid {
                    p.insert("uid".into(), uid.as_str().into());
                }
                // 不是 UTF-8 的路径存不进 JSON，不存，恢复时用 home。
                if let Some(cwd) = pane.cwd.as_deref().and_then(Path::to_str) {
                    p.insert("cwd".into(), cwd.into());
                }
                if let Some(title) = &pane.title {
                    p.insert("title".into(), title.as_str().into());
                }
                // 存之前也查一遍：读回来不认的不白占整个窗口的字节上限。
                if let Some(agent) = pane.agent.as_ref().filter(|a| a.valid()) {
                    p.insert("agent".into(), agent_json(agent));
                }
                json!({ "pane": p })
            }
        })
        .collect();
    let focus = leaves(&tab.layout)
        .nth(tab.focus)
        .and_then(|pane| pane.uid.as_deref());
    let mut t = Map::new();
    if let Some(uid) = &tab.uid {
        t.insert("uid".into(), uid.as_str().into());
    }
    if let Some(focus) = focus {
        t.insert("focus".into(), focus.into());
    }
    t.insert("zoomed".into(), tab.zoomed.into());
    // 同 cwd：不是 UTF-8 的不存。
    if let Some(root) = tab.root.as_deref().and_then(Path::to_str) {
        t.insert("root".into(), root.into());
    }
    t.insert("layout".into(), layout.into());
    Value::Object(t)
}

fn leaves<L>(layout: &[Flat<L>]) -> impl Iterator<Item = &L> {
    layout.iter().filter_map(|item| match item {
        Flat::Leaf(leaf) => Some(leaf),
        Flat::Split { .. } => None,
    })
}

/// 组在数据里的写法。按状态分时是固定的几个词，按文件夹分时是项目根的路径；路径不是 UTF-8
/// 时是 None（不存）。
fn key_name(by: GroupBy, key: &GroupKey) -> Option<String> {
    match (by, key) {
        (GroupBy::None, _) => None,
        (_, GroupKey::Other) => Some("other".to_owned()),
        (GroupBy::Status, GroupKey::NeedsAttention) => Some("needs_attention".to_owned()),
        (GroupBy::Status, GroupKey::Working) => Some("working".to_owned()),
        (GroupBy::Folder, GroupKey::Folder(root)) => root.to_str().map(str::to_owned),
        _ => None,
    }
}

fn parse_key(by: GroupBy, name: &str) -> Option<GroupKey> {
    match (by, name) {
        (GroupBy::None, _) => None,
        (_, "other") => Some(GroupKey::Other),
        (GroupBy::Status, "needs_attention") => Some(GroupKey::NeedsAttention),
        (GroupBy::Status, "working") => Some(GroupKey::Working),
        (GroupBy::Folder, path) if Path::new(path).is_absolute() => {
            Some(GroupKey::Folder(Arc::from(Path::new(path))))
        }
        _ => None,
    }
}

/// 读交回来的数据。
pub fn decode(bytes: &[u8]) -> Result<SavedWindow, Reject> {
    if bytes.len() > MAX_BYTES {
        return Err(Reject::TooLarge);
    }
    // serde_json 自己限制递归 128 层，读的时候不会把栈用完。
    let value: Value = serde_json::from_slice(bytes).map_err(|_| Reject::NotJson)?;
    if nesting(&value) > MAX_NESTING {
        return Err(Reject::TooDeep);
    }
    let Some(top) = value.as_object() else {
        return Err(Reject::Version);
    };
    if top.get("sotty_session").and_then(Value::as_u64) != Some(VERSION) {
        return Err(Reject::Version);
    }
    let mut window = SavedWindow::default();
    let raw_tabs = top
        .get("tabs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    if raw_tabs.len() > MAX_TABS {
        window.dropped += raw_tabs.len() - MAX_TABS;
    }
    // 活动 tab 按原来的位置找：前面丢了 tab，位置要跟着挪。
    let active = top.get("active").and_then(Value::as_u64);
    let mut active_at = None;
    for (i, raw) in raw_tabs.iter().take(MAX_TABS).enumerate() {
        match decode_tab(raw, &mut window.dropped) {
            Some(tab) => {
                if active == Some(i as u64) {
                    active_at = Some(window.tabs.len());
                }
                window.tabs.push(tab);
            }
            None => window.dropped += 1,
        }
    }
    if window.tabs.is_empty() {
        return Err(Reject::Empty);
    }
    window.active = active_at.unwrap_or(0);
    if let Some(raw) = top.get("collapsed").and_then(Value::as_array) {
        if raw.len() > MAX_COLLAPSED {
            window.dropped += raw.len() - MAX_COLLAPSED;
        }
        for item in raw.iter().take(MAX_COLLAPSED) {
            let pair = item.as_array().filter(|a| a.len() == 2);
            let parsed = pair.and_then(|a| {
                let by = GroupBy::from_name(a[0].as_str()?).filter(|by| *by != GroupBy::None)?;
                Some((by, parse_key(by, a[1].as_str()?)?))
            });
            match parsed {
                Some(entry) => window.collapsed.push(entry),
                None => window.dropped += 1,
            }
        }
    }
    Ok(window)
}

/// 一个 tab；还原不成一棵树、pane 太多时是 None（丢掉这个 tab）。
fn decode_tab(raw: &Value, dropped: &mut usize) -> Option<SavedTab> {
    let raw = raw.as_object()?;
    let items = raw.get("layout")?.as_array()?;
    // 能还原成树的话，n 个 pane 正好是 2n - 1 项：按项数挡住就是挡住 pane 数，也不为太大的
    // tab 解析每一项。
    if items.len() > 2 * MAX_PANES - 1 {
        return None;
    }
    let mut layout = Vec::with_capacity(items.len());
    for item in items {
        let item = item.as_object()?;
        if let Some(split) = item.get("split") {
            let axis = match split.as_str()? {
                "right" => Axis::LeftRight,
                "down" => Axis::TopBottom,
                _ => return None,
            };
            let ratio = item.get("ratio")?.as_f64()? as f32;
            if !ratio.is_finite() {
                return None;
            }
            layout.push(Flat::Split {
                axis,
                ratio: ratio.clamp(RATIO.0, RATIO.1),
            });
        } else {
            let pane = item.get("pane")?.as_object()?;
            layout.push(Flat::Leaf(decode_pane(pane, dropped)));
        }
    }
    if !flat_is_tree(&layout) {
        return None;
    }
    let focus = raw
        .get("focus")
        .and_then(Value::as_str)
        .and_then(|uid| leaves(&layout).position(|p| p.uid.as_deref() == Some(uid)))
        .unwrap_or(0);
    // 项目根只认焦点 pane 目录的上级（按整段目录名比，等于也算）：手改过、坏掉的数据不会把 tab
    // 放进不相干的组。不查磁盘。
    let cwd = leaves(&layout).nth(focus).and_then(|p| p.cwd.as_deref());
    let root = path_field(raw, "root", dropped).and_then(|root| {
        let under = cwd.is_some_and(|cwd| cwd.starts_with(&root));
        if !under {
            *dropped += 1;
        }
        under.then_some(root)
    });
    Some(SavedTab {
        uid: uid_field(raw, dropped),
        layout,
        focus,
        zoomed: raw.get("zoomed").and_then(Value::as_bool).unwrap_or(false),
        root,
    })
}

/// 存路径的字段：绝对路径才要，写了但不是的算丢了一项。
fn path_field(raw: &Map<String, Value>, key: &str, dropped: &mut usize) -> Option<PathBuf> {
    let value = raw.get(key)?;
    let path = value.as_str().map(Path::new).filter(|p| p.is_absolute());
    if path.is_none() {
        *dropped += 1;
    }
    path.map(Path::to_path_buf)
}

fn decode_pane(raw: &Map<String, Value>, dropped: &mut usize) -> SavedPane {
    let cwd = path_field(raw, "cwd", dropped);
    let title = raw.get("title").and_then(|v| {
        let title = v
            .as_str()
            .filter(|t| t.chars().count() <= crate::tabbar::MAX_TITLE_CHARS);
        if title.is_none() {
            *dropped += 1;
        }
        title.map(str::to_owned)
    });
    let agent = raw.get("agent").and_then(|v| {
        let agent = decode_agent(v);
        if agent.is_none() {
            *dropped += 1;
        }
        agent
    });
    SavedPane {
        uid: uid_field(raw, dropped),
        cwd,
        title,
        agent,
    }
}

/// pane 的 `agent`。这一行要敲进 shell，所以只认两个 CLI，其余按 [`Resume::valid`] 查。
fn decode_agent(raw: &Value) -> Option<Resume> {
    let raw = raw.as_object()?;
    let args = raw.get("args")?.as_array()?;
    let resume = Resume {
        agent: Agent::from_name(raw.get("app")?.as_str()?)?,
        session: raw.get("session")?.as_str()?.to_owned(),
        args: args
            .iter()
            .take(resume::MAX_ARGS + 1)
            .map(|a| a.as_str().map(str::to_owned))
            .collect::<Option<_>>()?,
        cwd: raw.get("cwd")?.as_str()?.into(),
    };
    resume.valid().then_some(resume)
}

/// `uid` 字段：合法的 UUID 才要，写了但不合法的算丢了一项。
fn uid_field(raw: &Map<String, Value>, dropped: &mut usize) -> Option<String> {
    let value = raw.get("uid")?;
    let uid = value.as_str().filter(|s| is_uuid(s)).map(str::to_owned);
    if uid.is_none() {
        *dropped += 1;
    }
    uid
}

/// 小写的 8-4-4-4-12 十六进制，和 pane 生成的编号同一种写法。
pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_digit() || (b'a'..=b'f').contains(&c),
        })
}

/// 最深嵌套几层：对象、数组各算一层，标量不算。不递归。
fn nesting(value: &Value) -> usize {
    let mut deepest = 0;
    let mut stack = vec![(value, 0)];
    while let Some((v, depth)) = stack.pop() {
        let children: Box<dyn Iterator<Item = &Value>> = match v {
            Value::Array(a) => Box::new(a.iter()),
            Value::Object(o) => Box::new(o.values()),
            _ => continue,
        };
        let depth = depth + 1;
        deepest = deepest.max(depth);
        stack.extend(children.map(|c| (c, depth)));
    }
    deepest
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0a1b2c3d-0000-4000-8000-00000000000a";
    const B: &str = "0a1b2c3d-0000-4000-8000-00000000000b";
    const C: &str = "0a1b2c3d-0000-4000-8000-00000000000c";
    const T: &str = "0a1b2c3d-0000-4000-8000-0000000000ff";

    fn pane(uid: &str, cwd: &str, title: Option<&str>) -> Flat<SavedPane> {
        Flat::Leaf(SavedPane {
            uid: Some(uid.to_owned()),
            cwd: Some(PathBuf::from(cwd)),
            title: title.map(str::to_owned),
            agent: None,
        })
    }

    fn sample() -> SavedWindow {
        SavedWindow {
            active: 1,
            tabs: vec![
                SavedTab {
                    uid: Some(T.to_owned()),
                    layout: vec![pane(A, "/w/sotty/crates", Some("api"))],
                    focus: 0,
                    zoomed: false,
                    root: Some("/w/sotty".into()),
                },
                SavedTab {
                    uid: None,
                    layout: vec![
                        Flat::Split {
                            axis: Axis::LeftRight,
                            ratio: 0.25,
                        },
                        pane(B, "/usr", None),
                        Flat::Split {
                            axis: Axis::TopBottom,
                            ratio: 0.75,
                        },
                        pane(C, "/", None),
                        Flat::Leaf(SavedPane {
                            uid: None,
                            cwd: None,
                            title: None,
                            agent: None,
                        }),
                    ],
                    focus: 1,
                    zoomed: true,
                    root: None,
                },
            ],
            collapsed: vec![
                (GroupBy::Status, GroupKey::Working),
                (
                    GroupBy::Folder,
                    GroupKey::Folder(Arc::from(Path::new("/src/sotty"))),
                ),
                (GroupBy::Folder, GroupKey::Other),
            ],
            dropped: 0,
        }
    }

    fn decode_json(value: Value) -> Result<SavedWindow, Reject> {
        decode(value.to_string().as_bytes())
    }

    /// 编码再读回来，内容一样：结构、比例、目录、标题、对外编号、焦点、放大、活动 tab、收起的组。
    #[test]
    fn a_window_round_trips() {
        let mut window = sample();
        if let Flat::Leaf(pane) = &mut window.tabs[0].layout[0] {
            pane.agent = Some(Resume {
                agent: Agent::Claude,
                session: A.to_owned(),
                args: vec!["--model".into(), "opus".into()],
                cwd: "/w/sotty/.worktrees/x".into(),
            });
        }
        assert_eq!(decode(encode(&window).as_bytes()), Ok(window));
    }

    /// agent 的长参数把窗口撑过上限时，存的是不带 agent 的窗口，不是读回来整个不认的。
    #[test]
    fn oversized_agents_are_left_out() {
        let mut window = sample();
        let tab = window.tabs[0].clone();
        window.tabs = vec![tab; 80];
        for (n, item) in window
            .tabs
            .iter_mut()
            .flat_map(|tab| &mut tab.layout)
            .enumerate()
        {
            if let Flat::Leaf(pane) = item {
                // 第一个参数短，其余的长。
                let long = if n == 0 { 1 } else { 4000 };
                pane.agent = Some(Resume {
                    agent: Agent::Claude,
                    session: A.to_owned(),
                    args: vec!["--append-system-prompt".into(), "x".repeat(long)],
                    cwd: "/w".into(),
                });
            }
        }
        let encoded = encode(&window);
        assert!(encoded.len() <= MAX_BYTES);
        let back = decode(encoded.as_bytes()).unwrap();
        assert_eq!(back.tabs.len(), 80);
        let kept: Vec<_> = (back.tabs.iter())
            .map(|tab| leaves(&tab.layout).next().unwrap().agent.is_some())
            .collect();
        // 先去掉长的：短的那个留着，长的也只去掉放不下的那些。
        assert!(kept[0]);
        assert!(kept.iter().filter(|&&k| k).count() > 1);
        assert!(kept.iter().any(|&k| !k));
    }

    /// agent 只认两个 CLI、合法的会话 id、敲得进 shell 的参数；不认的算丢了一项，pane 照样恢复。
    #[test]
    fn unusable_agents_are_dropped() {
        let ok = json!({ "app": "codex", "session": A, "args": ["--yolo"], "cwd": "/w" });
        let ok_agy =
            json!({ "app": "agy", "session": A, "args": ["--model", "gemini"], "cwd": "/w" });
        let bad = [
            json!({ "app": "x", "session": A, "args": [], "cwd": "/w" }),
            json!({ "app": "claude", "session": "../x", "args": [], "cwd": "/w" }),
            json!({ "app": "claude", "session": A, "args": ["a\nrm -rf ~"], "cwd": "/w" }),
            json!({ "app": "claude", "session": A, "args": vec!["-v"; resume::MAX_ARGS + 1], "cwd": "/w" }),
            json!({ "app": "claude", "session": A, "args": [], "cwd": "relative" }),
            json!({ "app": "claude", "session": A, "args": [] }),
            json!({ "app": "claude", "session": A, "cwd": "/w" }),
        ];
        let tab = |agent: &Value| json!({ "sotty_session": 1, "tabs": [{ "layout": [{ "pane": { "agent": agent } }] }] });
        for (raw, want) in [(&ok, Agent::Codex), (&ok_agy, Agent::Agy)] {
            let w = decode_json(tab(raw)).unwrap();
            assert_eq!(
                leaves(&w.tabs[0].layout)
                    .next()
                    .unwrap()
                    .agent
                    .as_ref()
                    .map(|a| a.agent),
                Some(want)
            );
        }
        for agent in &bad {
            let w = decode_json(tab(agent)).unwrap();
            assert_eq!(
                (
                    leaves(&w.tabs[0].layout).next().unwrap().agent.as_ref(),
                    w.dropped
                ),
                (None, 1),
                "{agent}"
            );
        }
    }

    /// 读到的焦点按 uid 找；找不到时是第一个 pane。焦点 pane 没有 uid 时不写 focus。
    #[test]
    fn focus_falls_back_to_the_first_pane() {
        let mut window = sample();
        window.tabs[1].focus = 2; // 没有 uid 的那个
        let back = decode(encode(&window).as_bytes()).unwrap();
        assert_eq!(back.tabs[1].focus, 0);
    }

    fn tab_with(layout: Value) -> Value {
        json!({ "sotty_session": 1, "tabs": [{ "layout": layout }] })
    }

    fn one_pane() -> Value {
        json!([{ "pane": { "uid": A } }])
    }

    /// 整份不用的每一种。
    #[test]
    fn whole_state_rejections() {
        let mut big = vec![b' '; MAX_BYTES + 1];
        big[..2].copy_from_slice(b"{}");
        assert_eq!(decode(&big), Err(Reject::TooLarge));
        assert_eq!(decode(b"{\"sotty_session\": 1, "), Err(Reject::NotJson));
        assert_eq!(decode(&[0xff, 0xfe]), Err(Reject::NotJson));
        // 超出 f64 的数，serde_json 当解析错误。
        let huge = br#"{ "sotty_session": 1, "active": 1e400, "tabs": [] }"#;
        assert_eq!(decode(huge), Err(Reject::NotJson));

        // 嵌套：17 层不要，16 层可以（版本对不上是另一回事）。
        let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert_eq!(
            decode(deep(MAX_NESTING + 1).as_bytes()),
            Err(Reject::TooDeep)
        );
        assert_eq!(decode(deep(MAX_NESTING).as_bytes()), Err(Reject::Version));
        // 远超 serde_json 的递归上限也只是"不是 JSON"，不崩。
        assert_eq!(decode(deep(100_000).as_bytes()), Err(Reject::NotJson));

        for version in [json!(2), json!(0), json!("1"), Value::Null] {
            let mut v = tab_with(one_pane());
            v["sotty_session"] = version.clone();
            assert_eq!(decode_json(v), Err(Reject::Version), "{version}");
        }
        let mut v = tab_with(one_pane());
        v.as_object_mut().unwrap().remove("sotty_session");
        assert_eq!(decode_json(v), Err(Reject::Version));
        assert_eq!(decode_json(json!([1])), Err(Reject::Version));

        assert_eq!(
            decode_json(json!({ "sotty_session": 1 })),
            Err(Reject::Empty)
        );
        assert_eq!(
            decode_json(json!({ "sotty_session": 1, "tabs": 3 })),
            Err(Reject::Empty)
        );
        // 唯一的 tab 被丢掉，也是一个不剩。
        assert_eq!(decode_json(tab_with(json!([]))), Err(Reject::Empty));
    }

    /// 只丢那一个 tab 的每一种：别的 tab 照常恢复，活动 tab 跟着挪。
    #[test]
    fn broken_tabs_are_dropped_alone() {
        let split = |ratio: Value| json!({ "split": "right", "ratio": ratio });
        let leaf = |uid: &str| json!({ "pane": { "uid": uid } });
        let broken = [
            // 项数不够：split 缺 b 那一半。
            json!([split(json!(0.5)), leaf(A)]),
            // 多了一项。
            json!([leaf(A), leaf(B)]),
            // ratio 不是数、没有 ratio。
            json!([split(json!("half")), leaf(A), leaf(B)]),
            json!([{ "split": "right" }, leaf(A), leaf(B)]),
            // 转成 f32 是 inf。
            json!([split(json!(1e39)), leaf(A), leaf(B)]),
            // 不认识的方向。
            json!([{ "split": "left", "ratio": 0.5 }, leaf(A), leaf(B)]),
            // 既不是 split 也不是 pane。
            json!([{ "tab": {} }]),
            json!([3]),
            json!("layout"),
        ];
        for layout in broken {
            let v = json!({
                "sotty_session": 1,
                "active": 2,
                "tabs": [{ "layout": one_pane() }, { "layout": layout.clone() }, { "layout": [leaf(C)] }],
            });
            let w = decode_json(v).unwrap();
            assert_eq!(w.tabs.len(), 2, "{layout}");
            assert_eq!(w.dropped, 1, "{layout}");
            // 原来第 2 个是活动的，丢了中间那个以后是第 1 个。
            assert_eq!(w.active, 1, "{layout}");
        }
        let w = decode_json(json!({ "sotty_session": 1, "tabs": [{ "layout": one_pane() }, 7] }))
            .unwrap();
        assert_eq!((w.tabs.len(), w.dropped), (1, 1));
    }

    /// n 个 pane 往同一个方向连着分（每次分新的那个）是一条链。
    fn chain(n: usize, depth_first: bool) -> Value {
        let mut items = Vec::new();
        for i in 0..n - 1 {
            items.push(json!({ "split": "right", "ratio": 0.5 }));
            if !depth_first {
                items.push(json!({ "pane": { "uid": uuid(i) } }));
            }
        }
        if depth_first {
            for i in 0..n {
                items.push(json!({ "pane": { "uid": uuid(i) } }));
            }
        } else {
            items.push(json!({ "pane": { "uid": uuid(n - 1) } }));
        }
        Value::Array(items)
    }

    fn uuid(i: usize) -> String {
        format!("0a1b2c3d-0000-4000-8000-{i:012x}")
    }

    /// 一个 tab 超过 256 个 pane、嵌套超过分屏的上限时丢掉这个 tab；正好在上限上的可以。
    #[test]
    fn pane_count_and_depth_limits() {
        // 平衡的 256 个 pane：8 层。
        let mut balanced = Vec::new();
        fn build(out: &mut Vec<Value>, lo: usize, n: usize) {
            if n == 1 {
                out.push(json!({ "pane": { "uid": uuid(lo) } }));
            } else {
                out.push(json!({ "split": "down", "ratio": 0.5 }));
                build(out, lo, n / 2);
                build(out, lo + n / 2, n - n / 2);
            }
        }
        build(&mut balanced, 0, MAX_PANES);
        let w = decode_json(tab_with(Value::Array(balanced.clone()))).unwrap();
        assert_eq!(leaves(&w.tabs[0].layout).count(), MAX_PANES);
        let mut more = vec![json!({ "split": "right", "ratio": 0.5 })];
        more.extend(balanced);
        more.push(json!({ "pane": {} }));
        assert_eq!(
            decode_json(tab_with(Value::Array(more))),
            Err(Reject::Empty)
        );

        // 链：分屏最多嵌套 MAX_DEPTH 层，正好 MAX_DEPTH 层可以，再深一层丢掉。
        let depth = crate::pane_tree::MAX_DEPTH;
        assert!(decode_json(tab_with(chain(depth + 1, false))).is_ok());
        assert!(decode_json(tab_with(chain(depth + 1, true))).is_ok());
        assert_eq!(
            decode_json(tab_with(chain(depth + 2, false))),
            Err(Reject::Empty)
        );
        assert_eq!(
            decode_json(tab_with(chain(depth + 2, true))),
            Err(Reject::Empty)
        );
    }

    /// 256 个 pane 都往右分（平衡的树，8 层）：经过分屏树和编码、读回，结构一样。
    #[test]
    fn two_hundred_fifty_six_panes_round_trip() {
        use crate::pane_tree::{PaneIds, PaneTree};
        fn build(out: &mut Vec<Flat<usize>>, lo: usize, n: usize) {
            if n == 1 {
                out.push(Flat::Leaf(lo));
            } else {
                out.push(Flat::Split {
                    axis: Axis::LeftRight,
                    ratio: 0.5,
                });
                build(out, lo, n / 2);
                build(out, lo + n / 2, n - n / 2);
            }
        }
        let mut shape = Vec::new();
        build(&mut shape, 0, MAX_PANES);
        let mut alloc = PaneIds::default();
        let ids: Vec<_> = (0..MAX_PANES).map(|_| alloc.alloc()).collect();
        let flat: Vec<_> = shape
            .iter()
            .map(|item| match item {
                Flat::Split { axis, ratio } => Flat::Split {
                    axis: *axis,
                    ratio: *ratio,
                },
                Flat::Leaf(i) => Flat::Leaf(ids[*i]),
            })
            .collect();
        let tree = PaneTree::from_flat(&flat, Some(ids[200]), false).unwrap();
        assert_eq!(tree.flatten(), flat);
        assert_eq!(tree.focused(), ids[200]);

        let window = SavedWindow {
            tabs: vec![SavedTab {
                uid: None,
                layout: shape
                    .iter()
                    .map(|item| match item {
                        Flat::Split { axis, ratio } => Flat::Split {
                            axis: *axis,
                            ratio: *ratio,
                        },
                        Flat::Leaf(i) => Flat::Leaf(SavedPane {
                            uid: Some(uuid(*i)),
                            cwd: None,
                            title: None,
                            agent: None,
                        }),
                    })
                    .collect(),
                focus: 200,
                zoomed: false,
                root: None,
            }],
            ..Default::default()
        };
        assert_eq!(decode(encode(&window).as_bytes()), Ok(window));
    }

    /// 超过 1024 个 tab：多出来的丢掉。
    #[test]
    fn extra_tabs_are_dropped() {
        let tabs: Vec<Value> = (0..MAX_TABS + 3)
            .map(|_| json!({ "layout": [{ "pane": {} }] }))
            .collect();
        let w = decode_json(json!({ "sotty_session": 1, "active": MAX_TABS + 1, "tabs": tabs }))
            .unwrap();
        assert_eq!((w.tabs.len(), w.dropped, w.active), (MAX_TABS, 3, 0));
    }

    /// 只丢那一项的字段：不合法的编号、相对路径、太长的标题；比例夹到范围里；类型不对的字段
    /// 当作没有。
    #[test]
    fn bad_fields_are_dropped_alone() {
        let long = "x".repeat(crate::tabbar::MAX_TITLE_CHARS + 1);
        let fine = "y".repeat(crate::tabbar::MAX_TITLE_CHARS);
        let v = json!({
            "sotty_session": 1,
            "active": "first",
            "tabs": [{
                "uid": "not-a-uuid",
                "zoomed": "yes",
                "focus": 3,
                "root": "relative/dir",
                "layout": [
                    { "split": "down", "ratio": 1.5 },
                    { "split": "right", "ratio": -2 },
                    { "pane": { "uid": A.to_uppercase(), "cwd": "relative/dir", "title": long } },
                    { "pane": { "uid": A, "cwd": "/tmp", "title": fine, "agent": { "app": "x" } } },
                    { "pane": { "uid": 7, "cwd": 7, "title": 7 } },
                ],
            }],
            "collapsed": [["status", "working"], ["status", "/src"], ["folder", "relative"], ["none", "other"], "x", ["folder"]],
        });
        let w = decode_json(v).unwrap();
        let tab = &w.tabs[0];
        assert_eq!(tab.uid, None);
        assert_eq!(tab.root, None);
        assert!(!tab.zoomed);
        assert_eq!(tab.focus, 0);
        assert_eq!(w.active, 0);
        assert_eq!(
            tab.layout[..2],
            [
                Flat::Split {
                    axis: Axis::TopBottom,
                    ratio: RATIO.1
                },
                Flat::Split {
                    axis: Axis::LeftRight,
                    ratio: RATIO.0
                },
            ]
        );
        let panes: Vec<&SavedPane> = leaves(&tab.layout).collect();
        assert_eq!(
            panes[0],
            &SavedPane {
                uid: None,
                cwd: None,
                title: None,
                agent: None,
            }
        );
        assert_eq!(
            panes[1],
            &SavedPane {
                uid: Some(A.to_owned()),
                cwd: Some("/tmp".into()),
                title: Some(fine),
                agent: None,
            }
        );
        assert_eq!(
            panes[2],
            &SavedPane {
                uid: None,
                cwd: None,
                title: None,
                agent: None,
            }
        );
        assert_eq!(w.collapsed, [(GroupBy::Status, GroupKey::Working)]);
        // tab 的 uid、root 2；pane 0 的 uid、cwd、title 3；pane 1 的 agent 1；pane 2 的 3；收起的组 5。
        assert_eq!(w.dropped, 14);
    }

    /// 超过 1024 项收起的组：多出来的丢掉。
    #[test]
    fn extra_collapsed_groups_are_dropped() {
        let collapsed: Vec<Value> = (0..MAX_COLLAPSED + 2)
            .map(|i| json!(["folder", format!("/p/{i}")]))
            .collect();
        let v = json!({ "sotty_session": 1, "tabs": [{ "layout": one_pane() }], "collapsed": collapsed });
        let w = decode_json(v).unwrap();
        assert_eq!((w.collapsed.len(), w.dropped), (MAX_COLLAPSED, 2));
    }

    /// 没有项目根的数据（加这个字段以前存的）照样读，不算丢。项目根不是字符串、不是绝对路径、
    /// 不是焦点 pane 目录的上级（按整段目录名比）、焦点 pane 没有目录时，只丢这一项。
    #[test]
    fn the_root_must_hold_the_focused_directory() {
        let w = decode_json(tab_with(one_pane())).unwrap();
        assert_eq!((w.tabs[0].root.clone(), w.dropped), (None, 0));
        let root = |root: Value, focus: Option<&str>| {
            let mut v = json!({ "sotty_session": 1, "tabs": [{
                "root": root,
                "layout": [
                    { "split": "right", "ratio": 0.5 },
                    { "pane": { "uid": A, "cwd": "/w/sotty/src" } },
                    { "pane": { "uid": B, "cwd": "/w/other" } },
                ],
            }] });
            if let Some(focus) = focus {
                v["tabs"][0]["focus"] = focus.into();
            }
            let w = decode_json(v).unwrap();
            (w.tabs[0].root.clone(), w.dropped)
        };
        let kept = |p: &str| (Some(PathBuf::from(p)), 0);
        assert_eq!(root(json!("/w/sotty"), None), kept("/w/sotty"));
        assert_eq!(
            root(json!("/w/sotty/src"), None),
            kept("/w/sotty/src"),
            "equal"
        );
        assert_eq!(root(json!("/"), None), kept("/"));
        assert_eq!(
            root(json!("/w/other"), Some(B)),
            kept("/w/other"),
            "by focus"
        );
        // 空串没有一段目录名，按 starts_with 算是任何路径的上级：要靠绝对路径这一条挡住。
        for bad in [
            json!(7),
            json!(""),
            json!("w/sotty"),
            json!("/w/ke"),
            json!("/w/sotty/src/a"),
        ] {
            assert_eq!(root(bad.clone(), None), (None, 1), "{bad}");
        }
        assert_eq!(
            root(json!("/w/sotty"), Some(B)),
            (None, 1),
            "not the focused pane"
        );
        let mut v = tab_with(one_pane());
        v["tabs"][0]["root"] = json!("/");
        assert_eq!(decode_json(v).unwrap().dropped, 1, "no directory to hold");
    }

    /// 不认识的字段不管：以后只加可选字段时不用升版本。
    #[test]
    fn unknown_fields_are_ignored() {
        let mut v = tab_with(one_pane());
        v["windows_frame"] = json!([1, 2]);
        v["tabs"][0]["color"] = json!("red");
        let w = decode_json(v).unwrap();
        assert_eq!((w.tabs.len(), w.dropped), (1, 0));
    }

    #[test]
    fn uuids_are_lowercase_canonical() {
        assert!(is_uuid(A));
        assert!(!is_uuid(&A.to_uppercase()));
        assert!(!is_uuid(&A[1..]));
        assert!(!is_uuid(&A.replace('-', "0")));
        assert!(!is_uuid("0a1b2c3d-0000-4000-8000-00000000000g"));
        assert!(is_uuid(&crate::pane::random_uuid()));
    }

    /// 整串比对：多打一个字段、把路径或标题换成原文都会挂。
    #[test]
    fn debug_is_exact() {
        let window = SavedWindow {
            active: 0,
            tabs: vec![SavedTab {
                uid: Some("u".into()),
                layout: vec![Flat::Leaf(SavedPane {
                    uid: Some("p".into()),
                    cwd: Some("/w".into()),
                    title: Some("t".into()),
                    agent: None,
                })],
                focus: 0,
                zoomed: true,
                root: Some("/w".into()),
            }],
            collapsed: Vec::new(),
            dropped: 2,
        };
        assert_eq!(
            format!("{window:?}"),
            concat!(
                r#"SavedWindow { active: 0, tabs: [SavedTab { uid: Some("u"), layout: [Leaf(SavedPane { "#,
                r#"uid: Some("p"), cwd_bytes: Some(2), title_bytes: Some(1), agent: None })], focus: 0, zoomed: true, "#,
                r#"root_bytes: Some(2) }], collapsed: 0, dropped: 2 }"#,
            )
        );
    }

    /// Debug 不带路径和标题。
    #[test]
    fn debug_hides_paths_and_titles() {
        let text = format!("{:?}", sample());
        for secret in ["/usr", "api", "/src", "/w/"] {
            assert!(!text.contains(secret), "{text}");
        }
    }
}
