//! 独立内容订阅的唤醒；不消费桌面 WakeupGate，不定时扫描空闲终端。
use crate::pane::SharedCore;
use sotty_core::{CellFlags, ColorKind, RenderSnapshot, Rgb, ViewRead, ViewRequest, ViewStart};
use sotty_remote::{Responses, wire};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Signals {
    enabled: AtomicBool,
    listeners: Mutex<Vec<Weak<Signal>>>,
}
impl Signals {
    pub fn subscribe(&self) -> Arc<Signal> {
        let signal = Arc::new(Signal::default());
        let mut listeners = self.listeners.lock().unwrap();
        listeners.retain(|w| w.strong_count() > 0);
        listeners.push(Arc::downgrade(&signal));
        self.enabled.store(true, Ordering::Release);
        signal
    }
    pub fn notify(&self) {
        if !self.enabled.load(Ordering::Acquire) {
            return;
        }
        let mut listeners = self.listeners.lock().unwrap();
        listeners.retain(|w| {
            if let Some(signal) = w.upgrade() {
                signal.notify();
                true
            } else {
                false
            }
        });
        if listeners.is_empty() {
            self.enabled.store(false, Ordering::Release);
        }
    }
    pub fn close(&self) {
        let mut listeners = self.listeners.lock().unwrap();
        for signal in listeners.drain(..).filter_map(|w| w.upgrade()) {
            signal.stop();
        }
        self.enabled.store(false, Ordering::Release);
    }
}
#[derive(Default)]
pub(crate) struct Signal {
    state: Mutex<(bool, bool)>, // dirty, stopped
    ready: Condvar,
}
impl Signal {
    /// 等到停下（返回 true）或者过了 `wait`。
    fn stopped_within(&self, wait: Duration) -> bool {
        let s = self.state.lock().unwrap();
        self.ready
            .wait_timeout_while(s, wait, |s| !s.1)
            .unwrap()
            .0
            .1
    }
    fn notify(&self) {
        let mut s = self.state.lock().unwrap();
        s.0 = true;
        self.ready.notify_one();
    }
    fn stop(&self) {
        let mut s = self.state.lock().unwrap();
        s.1 = true;
        self.ready.notify_one();
    }
    fn next(&self, after: Instant) -> bool {
        let mut s = self.state.lock().unwrap();
        loop {
            if s.1 {
                return false;
            }
            let now = Instant::now();
            if s.0 && now >= after {
                s.0 = false;
                return true;
            }
            s = if s.0 {
                self.ready
                    .wait_timeout(s, after.saturating_duration_since(now))
                    .unwrap()
                    .0
            } else {
                self.ready.wait(s).unwrap()
            };
        }
    }
}

pub(crate) struct Subscription {
    signal: Arc<Signal>,
    /// 副本流的 view（[`Subscription::mirror`]）：手机确认到的位置。
    acked: Option<Arc<AtomicU64>>,
}
impl Subscription {
    pub fn start(
        core: SharedCore,
        signal: Arc<Signal>,
        view: u64,
        rows: u16,
        responses: Responses,
    ) -> std::io::Result<Self> {
        let wake = signal.clone();
        std::thread::Builder::new()
            .name("sotty-remote-view".into())
            .spawn(move || {
                let mut snap = RenderSnapshot::default();
                let mut revision = 0;
                let mut after = Instant::now();
                while wake.next(after) {
                    let result = {
                        let core = core.lock();
                        let cols = core.grid_size().map_or(2048, |s| s.cols).max(1);
                        let bounded = rows.min((16384 / usize::from(cols)).max(1) as u16);
                        core.read_view(
                            ViewRequest {
                                start: ViewStart::Live,
                                rows: bounded,
                            },
                            &mut snap,
                        )
                    };
                    if result == Some(ViewRead::Ready) {
                        revision += 1;
                        let Some(state) = state(&snap, view, revision) else {
                            let _ = responses.send(wire::Response::Error {
                                id: None,
                                code: "StateTooLarge".into(),
                                message: "This terminal view exceeds the direct connection limit."
                                    .into(),
                            });
                            break;
                        };
                        let guard = wake.state.lock().unwrap();
                        if guard.1 || responses.replace_latest(state).is_err() {
                            break;
                        }
                    } else if result.is_none() {
                        break;
                    }
                    // 首帧立即送；持续输出最多每8ms取一份最新状态，空闲时不唤醒。
                    after = Instant::now() + Duration::from_millis(8);
                }
            })?;
        signal.notify();
        Ok(Self {
            signal,
            acked: None,
        })
    }

    /// 聊天 view：读 agent 的会话记录，先发最后 [`CHAT_FIRST`] 条，之后每 [`CHAT_POLL`] 发新追加的。
    /// 文件被重写时重新开始（`reset`）。读文件在这个线程上，不占主线程。
    pub fn chat(
        path: std::path::PathBuf,
        kind: sotty_agents::AgentKind,
        view: u64,
        responses: Responses,
    ) -> std::io::Result<Self> {
        use sotty_agents::transcript::{TAIL_BYTES, Tail};
        let signal = Arc::new(Signal::default());
        let stop = signal.clone();
        std::thread::Builder::new()
            .name("sotty-remote-chat".into())
            .spawn(move || {
                let mut tail = None;
                loop {
                    let (entries, reset) = match tail.as_mut().map(Tail::read) {
                        Some(Ok(entries)) => (entries, false),
                        _ => match Tail::open(&path, kind.clone(), CHAT_FIRST, TAIL_BYTES) {
                            Ok((opened, entries)) => {
                                tail = Some(opened);
                                (entries, true)
                            }
                            Err(_) => (Vec::new(), false),
                        },
                    };
                    // 读的时候 view 可能已经换给了新会话的线程：停了就不再发。
                    if stop.stopped_within(Duration::ZERO)
                        || (reset || !entries.is_empty())
                            && send_chat(&responses, view, reset, entries).is_err()
                    {
                        break;
                    }
                    if stop.stopped_within(CHAT_POLL) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            signal,
            acked: None,
        })
    }

    /// 副本流的 view（`docs/design/remote-replica.md` §3）：先发快照（`from` 还在内核日志里就不发），之后
    /// 按顺序发帧。每个 view 最多 [`wire::MIRROR_WINDOW`] 字节、[`wire::MIRROR_IN_FLIGHT`] 条没确认；落后到
    /// 日志外面就重发快照。`uses` 是这个终端的日志占用（[`MirrorUse::get`]）。
    pub fn mirror(
        core: SharedCore,
        signal: Arc<Signal>,
        view: u64,
        from: Option<u64>,
        uses: Arc<MirrorUse>,
        responses: Responses,
    ) -> std::io::Result<Self> {
        let wake = signal.clone();
        let acked = Arc::new(AtomicU64::new(0));
        let seen = acked.clone();
        std::thread::Builder::new()
            .name("sotty-remote-mirror".into())
            .spawn(move || {
                // 日志的占用跟着这个线程：线程最后一轮做完才放，不会放掉以后又被它的快照开起来。
                let _uses = uses;
                let mut pos = from;
                // 上一份快照的位置。手机的确认只在 [base, pos] 里算数：快照以前的、别的流的
                // （Mac 重启以后带着旧位置重连）都不能把窗口算到别处去。
                let mut base = from.unwrap_or(0);
                // 发出去还没确认的每条 `mirror` 的末尾位置。
                let mut sent = VecDeque::new();
                let mut raw = Vec::new();
                let mut after = Instant::now();
                // 上一次带校验值的位置和时间：追上流尾、流又往前走了，最多每 [`DIGEST_EVERY`] 带一次。
                let (mut digested, mut digest_at) = (None, Instant::now());
                while wake.next(after) {
                    let acked = seen
                        .load(Ordering::Acquire)
                        .clamp(base, pos.unwrap_or(base).max(base));
                    while sent.front().is_some_and(|&end| end <= acked) {
                        sent.pop_front();
                    }
                    let window = pos.map_or(0, |p: u64| {
                        wire::MIRROR_WINDOW.saturating_sub(p.saturating_sub(acked) as usize)
                    });
                    if sent.len() >= wire::MIRROR_IN_FLIGHT || pos.is_some() && window == 0 {
                        continue; // 等确认来唤醒
                    }
                    let (next, digest) = {
                        let mut core = core.lock();
                        let next = match pos.and_then(|p| core.mirror_read(p, &mut raw, window)) {
                            Some(end) => Next::Frames(end),
                            None => snapshot(&mut **core),
                        };
                        // 整屏哈希不便宜：到点了才算。
                        let digest = (digest_at.elapsed() >= DIGEST_EVERY)
                            .then(|| core.mirror_digest())
                            .flatten()
                            .filter(|&(at, _)| Some(at) != digested && next.reaches(at));
                        (next, digest)
                    };
                    let digest = digest.map(|(seq, value)| {
                        (digested, digest_at) = (Some(seq), Instant::now());
                        wire::MirrorFrame::Digest {
                            seq,
                            value: format!("{value:016x}"),
                        }
                    });
                    let (end, mut frames) = match next {
                        Next::Frames(end) if raw.is_empty() && digest.is_none() => {
                            pos = Some(end);
                            continue;
                        }
                        Next::Frames(end) => {
                            (end, raw.drain(..).map(wire_frame).collect::<Vec<_>>())
                        }
                        Next::Snapshot(seq, data, (cell_width, cell_height)) => {
                            base = seq;
                            sent.clear();
                            let frame = wire::MirrorFrame::Snapshot {
                                seq,
                                data: b64(&data),
                                cell_width,
                                cell_height,
                            };
                            (seq, vec![frame])
                        }
                        Next::TooLarge => {
                            let _ = responses.send(wire::Response::Error {
                                id: None,
                                code: "StateTooLarge".into(),
                                message: "This terminal view exceeds the direct connection limit."
                                    .into(),
                            });
                            break;
                        }
                    };
                    frames.extend(digest);
                    pos = Some(end);
                    sent.push_back(end);
                    if responses
                        .send(wire::Response::Mirror { view, frames })
                        .is_err()
                    {
                        break;
                    }
                    after = Instant::now() + Duration::from_millis(8);
                }
            })?;
        signal.notify();
        Ok(Self {
            signal,
            acked: Some(acked),
        })
    }

    /// 手机确认到 `seq`；放开等着窗口的发送。
    pub fn ack(&self, seq: u64) {
        if let Some(acked) = &self.acked {
            // 同一条连接上的确认按顺序到，最后一个就是最新的。
            acked.store(seq, Ordering::Release);
            self.signal.notify();
        }
    }
}

/// 一个终端的副本日志的占用：内核从第一份副本快照起留着日志，最后一个副本 view 的线程退出时
/// （这个占用 drop 时）放掉。新订阅和最后一个线程退出交错时，新订阅的日志可能被放掉一次：它下一次
/// 读不到就重发快照，日志重新开起来。
pub(crate) struct MirrorUse(SharedCore);
impl MirrorUse {
    /// 这个终端现有的占用，没有就新建。`table` 按终端 id 记，顺手清掉已经放掉的。
    pub fn get(
        table: &mut std::collections::HashMap<u64, Weak<MirrorUse>>,
        terminal: u64,
        core: &SharedCore,
    ) -> Arc<MirrorUse> {
        table.retain(|_, w| w.strong_count() > 0);
        if let Some(uses) = table.get(&terminal).and_then(Weak::upgrade) {
            return uses;
        }
        let uses = Arc::new(MirrorUse(core.clone()));
        table.insert(terminal, Arc::downgrade(&uses));
        uses
    }
}
impl Drop for MirrorUse {
    fn drop(&mut self) {
        self.0.lock().mirror_stop();
    }
}

/// 快照最多这么大（导出的原始字节）；base64 以后还在一帧的上限以内。
const SNAPSHOT_MAX: usize = 2 << 20;
/// 内核日志留多少输出：手机断开这么多以内重连，只补缺的。
const MIRROR_LOG: usize = 1 << 20;

/// 流往前走了以后，最多这么久带一次校验值。
const DIGEST_EVERY: Duration = Duration::from_millis(250);

/// 副本 view 下一次发什么。
enum Next {
    /// 日志里读到了这个位置（可能没有新帧）。
    Frames(u64),
    /// 接不上，重发快照：(位置, 导出, 格子的像素)。
    Snapshot(u64, Vec<u8>, (u16, u16)),
    /// 连只带一屏的快照都超过 [`SNAPSHOT_MAX`]，或者内核不支持副本。
    TooLarge,
}

impl Next {
    /// 这一批发完以后副本到了位置 `at`。
    fn reaches(&self, at: u64) -> bool {
        match *self {
            Next::Frames(end) | Next::Snapshot(end, ..) => end == at,
            Next::TooLarge => false,
        }
    }
}

/// 带尽量多的历史、又不超过 [`SNAPSHOT_MAX`] 的快照。
fn snapshot(core: &mut dyn sotty_core::TerminalCore) -> Next {
    for rows in [5000, 1000, 200, 0] {
        let mut data = Vec::new();
        match core.mirror_snapshot(&mut data, rows, MIRROR_LOG) {
            Some(seq) if data.len() <= SNAPSHOT_MAX => {
                let cell = core
                    .grid_size()
                    .map_or((0, 0), |g| (g.cell_width_px, g.cell_height_px));
                return Next::Snapshot(seq, data, cell);
            }
            Some(_) => {}
            None => break,
        }
    }
    Next::TooLarge
}

fn b64(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn wire_frame(f: sotty_core::MirrorFrame) -> wire::MirrorFrame {
    match f {
        sotty_core::MirrorFrame::Output { at, bytes } => wire::MirrorFrame::Output {
            seq: at,
            data: b64(&bytes),
        },
        sotty_core::MirrorFrame::Resize { at, size } => wire::MirrorFrame::Resize {
            seq: at,
            cols: size.cols,
            rows: size.rows,
            cell_width: size.cell_width_px,
            cell_height: size.cell_height_px,
        },
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.signal.stop();
    }
}

fn rgb(rgb: Rgb) -> u32 {
    (u32::from(rgb.r) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.b)
}
fn color(color: sotty_core::Color, default: Rgb, snap: &RenderSnapshot) -> Rgb {
    match color.kind() {
        ColorKind::Default => default,
        ColorKind::Indexed(i) => snap.palette.indexed[usize::from(i)],
        ColorKind::Rgb(c) => c,
    }
}
fn state(snap: &RenderSnapshot, view: u64, revision: u64) -> Option<wire::State> {
    let (default_fg, default_bg) = if snap.reverse_video {
        (snap.palette.bg, snap.palette.fg)
    } else {
        (snap.palette.fg, snap.palette.bg)
    };
    let mut budget = 0usize;
    let mut lines = Vec::with_capacity(snap.rows.len());
    for row in &snap.rows {
        let mut glyphs = Vec::new();
        for (col, cell) in row.cells.iter().enumerate() {
            if cell.flags.contains(CellFlags::WIDE_SPACER) {
                continue;
            }
            let mut fg = color(cell.fg, snap.palette.fg, snap);
            let mut bg = color(cell.bg, snap.palette.bg, snap);
            if cell.flags.contains(CellFlags::INVERSE) ^ snap.reverse_video {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(CellFlags::HIDDEN) {
                fg = bg;
            }
            if cell.flags.contains(CellFlags::DIM) {
                fg = Rgb::new(fg.r / 2, fg.g / 2, fg.b / 2);
            }
            let cluster = row.extra(cell).and_then(|e| e.grapheme).and_then(|g| {
                row.text
                    .get(g.start as usize..g.start as usize + usize::from(g.len))
            });
            let flags = u8::from(cell.flags.contains(CellFlags::BOLD))
                | (u8::from(cell.flags.contains(CellFlags::ITALIC)) << 1)
                | (u8::from(cell.flags.underline() != sotty_core::UnderlineStyle::None) << 2)
                | (u8::from(cell.flags.contains(CellFlags::STRIKE)) << 4);
            if cell.ch == ' ' && cluster.is_none() && bg == default_bg && flags == 0 {
                continue;
            }
            // JSON最坏转义膨胀6倍，先限预算再分配字串。
            budget += 128 + cluster.map_or(4, str::len) * 6;
            if budget > wire::MAX_FRAME - 4096 {
                return None;
            }
            let text = cluster
                .map(str::to_owned)
                .unwrap_or_else(|| cell.ch.to_string());
            glyphs.push(wire::Glyph {
                col: col as u16,
                text,
                width: if cell.flags.contains(CellFlags::WIDE) {
                    2
                } else {
                    1
                },
                fg: rgb(fg),
                bg: rgb(bg),
                flags,
            });
        }
        lines.push(glyphs);
    }
    Some(wire::State {
        view,
        revision,
        cols: snap.cols,
        rows: snap.rows_count,
        foreground: rgb(default_fg),
        background: rgb(default_bg),
        cursor: wire::Cursor {
            row: snap.cursor.point.row,
            col: snap.cursor.point.col,
            visible: snap.cursor.visible,
        },
        lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::WakeupGate;

    #[test]
    fn remote_wake_is_independent_of_an_already_armed_desktop() {
        let gate = WakeupGate::default();
        let signal = gate.remote_signal();
        gate.arm();
        assert!(signal.next(Instant::now()));
        // 桌面从未完成一帧，第二次输出依然唤醒远程订阅。
        gate.arm();
        assert!(signal.state.lock().unwrap().0);
        signal.stop();
        assert!(!signal.next(Instant::now()));
    }
}

/// 聊天 view 第一批的条数，和之后看新行的间隔。
const CHAT_FIRST: usize = 300;
const CHAT_POLL: Duration = Duration::from_millis(250);
/// 一条 `chat` 最多带这么多字节的条目，远小于一帧的上限。
const CHAT_BATCH: usize = 512 << 10;
/// 一次最多发这么多：发送队列有上限，满了连接就断。多出来的只留最新的，手机从头显示。
const CHAT_SEND_MAX: usize = 2 << 20;

/// 按 [`CHAT_BATCH`] 分批发；`reset` 只跟第一批。
fn send_chat(
    responses: &Responses,
    view: u64,
    mut reset: bool,
    entries: Vec<sotty_agents::transcript::Entry>,
) -> Result<(), sotty_remote::SendError> {
    let entries: Vec<wire::ChatEntry> = entries.into_iter().map(wire_entry).collect();
    // 按 JSON 的长度算：工具的输入、diff 可能比文字大得多。
    let size = |e: &wire::ChatEntry| serde_json::to_string(e).map_or(0, |j| j.len()) + 8;
    let mut total = 0;
    let keep = entries
        .iter()
        .rev()
        .take_while(|e| {
            total += size(e);
            total <= CHAT_SEND_MAX
        })
        .count();
    let dropped = entries.len() - keep;
    reset |= dropped > 0;
    let mut batch = Vec::new();
    let mut bytes = 0;
    let mut entries = entries.into_iter().skip(dropped);
    loop {
        let next = entries.next();
        let size = next.as_ref().map_or(0, size);
        if next.is_none() || (!batch.is_empty() && bytes + size > CHAT_BATCH) {
            if !batch.is_empty() || reset {
                responses.send(wire::Response::Chat {
                    view,
                    reset,
                    entries: std::mem::take(&mut batch),
                })?;
                reset = false;
            }
            bytes = 0;
        }
        let Some(entry) = next else {
            return Ok(());
        };
        bytes += size;
        batch.push(entry);
    }
}

pub(crate) fn wire_entry(entry: sotty_agents::transcript::Entry) -> wire::ChatEntry {
    use sotty_agents::transcript::{Entry, FileDiff, Input};
    let diff = |files: Vec<FileDiff>| -> Vec<wire::FileDiff> {
        files
            .into_iter()
            .map(|f| wire::FileDiff {
                path: f.path,
                lines: f.lines,
            })
            .collect()
    };
    match entry {
        Entry::User { text, at } => wire::ChatEntry::User { text, at },
        Entry::Agent(text) => wire::ChatEntry::Agent { text },
        Entry::Tool(tool) => wire::ChatEntry::Tool {
            id: tool.id,
            name: tool.name,
            detail: tool.detail,
            input: tool.input.map(|input| match input {
                Input::Command(command) => wire::ToolInput::Command { command },
                Input::Diff(files) => wire::ToolInput::Diff { files: diff(files) },
                Input::Todos(items) => wire::ToolInput::Todos {
                    items: items
                        .into_iter()
                        .map(|t| wire::Todo {
                            text: t.text,
                            status: t.status,
                        })
                        .collect(),
                },
                Input::Plan(text) => wire::ToolInput::Plan { text },
                Input::Questions(items) => wire::ToolInput::Questions {
                    items: items
                        .into_iter()
                        .map(|q| wire::Question {
                            header: q.header,
                            question: q.question,
                            options: q
                                .options
                                .into_iter()
                                .map(|(label, hint)| wire::Choice { label, hint })
                                .collect(),
                            multi: q.multi,
                        })
                        .collect(),
                },
            }),
        },
        Entry::Result(result) => wire::ChatEntry::Result {
            id: result.id,
            output: result.output,
            error: result.error,
            diff: diff(result.diff),
        },
        Entry::Done => wire::ChatEntry::Done,
    }
}
