//! 测试用假内核：记下 PTY 输出，按键只发 `text`。不做任何 VT 解析。
//! app 交给内核的视口滚动、选区、鼠标和按键事件都记在 `calls` 里，模式可以从测试里设。

use std::sync::{Arc, Mutex};
use std::time::Instant;

use kelp_core::{
    ClearOutcome, ClipboardKind, CursorShape, GridSize, HitInfo, KeyEvent, Modes, MouseEvent,
    Palette, ProgramStatus, RenderSnapshot, Rgb, SelectOp, SelectionSpan, TermEvent, TerminalCore,
    ViewPoint, Viewport, ViewportScroll,
};

/// app 对内核的一次调用（只记测试关心的几种）。
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Scroll(ViewportScroll),
    Select(SelectOp),
    Mouse(MouseEvent),
    Key(KeyEvent),
    Resize(GridSize),
    /// 粘贴进来的文字（`encode_paste`）。
    Paste(String),
    /// `set_default_cursor_shape`
    DefaultCursorShape(CursorShape),
    /// `encode_focus`：app 要给程序报焦点（程序没开 1004 时真内核什么也不编码）。
    Focus(bool),
}

#[derive(Default)]
pub struct FakeCore {
    /// 和测试共享：core 装进 `Box<dyn TerminalCore>` 之后拿不回具体类型。
    pub output: Arc<Mutex<Vec<u8>>>,
    pub calls: Arc<Mutex<Vec<Call>>>,
    pub modes: Arc<Mutex<Modes>>,
    /// `clear_to_start` 返回什么；None 时是 Ignored。
    pub clear: Arc<Mutex<Option<ClearOutcome>>>,
    /// 选区的文字（`selection_text` 返回它，`has_selection` 也看它），测试里设。
    pub selection: Arc<Mutex<Option<String>>>,
    /// 快照里的选区（`snapshot` 写进去，画的时候用），测试里设。
    pub span: Arc<Mutex<Option<SelectionSpan>>>,
    /// 程序用 OSC 11 改过的默认背景色，测试里设；None 时快照的调色板不动。
    pub bg: Arc<Mutex<Option<Rgb>>>,
    /// 快照里的视口（滚轮看它判断还能不能滚），测试里设。`scroll_viewport` 不改它。
    pub viewport: Arc<Mutex<Viewport>>,
    events: Vec<TermEvent>,
    /// 等 PTY 线程取走的应答。`set_palette` 放一行 `palette-set`，代替真内核的 997 通知。
    replies: Vec<u8>,
}

impl TerminalCore for FakeCore {
    fn advance(&mut self, bytes: &[u8], _now: Instant) {
        self.output.lock().unwrap().extend_from_slice(bytes);
        self.events.push(TermEvent::Damage);
    }

    fn take_replies(&mut self, out: &mut Vec<u8>) {
        out.append(&mut self.replies);
    }

    fn drain_events(&mut self, out: &mut Vec<TermEvent>) {
        out.append(&mut self.events);
    }

    fn tick(&mut self, _now: Instant) -> Option<Instant> {
        None
    }

    fn on_child_exit(&mut self) {}

    fn resize(&mut self, size: GridSize) {
        self.calls.lock().unwrap().push(Call::Resize(size));
    }

    fn snapshot(&mut self, snap: &mut RenderSnapshot) {
        snap.selection = *self.span.lock().unwrap();
        snap.viewport = *self.viewport.lock().unwrap();
        if let Some(bg) = *self.bg.lock().unwrap() {
            snap.palette.bg = bg;
        }
    }

    fn encode_key(&self, event: &KeyEvent, out: &mut Vec<u8>) -> bool {
        self.calls.lock().unwrap().push(Call::Key(event.clone()));
        match &event.text {
            Some(text) => {
                out.extend_from_slice(text.as_bytes());
                true
            }
            None => false,
        }
    }

    fn encode_text(&self, text: &str, out: &mut Vec<u8>) -> bool {
        out.extend_from_slice(text.as_bytes());
        true
    }

    /// 逐码点、每个宽 1。要真实宽度的测试用 kelp-vt 的 `Terminal`。
    fn measure_text(&self, text: &str, out: &mut Vec<kelp_core::TextCluster>) {
        out.clear();
        out.extend(text.char_indices().map(|(i, c)| kelp_core::TextCluster {
            end: i + c.len_utf8(),
            width: 1,
        }));
    }

    /// 开了鼠标上报时记下事件、算作发出去了。
    fn encode_mouse(&self, event: &MouseEvent, _out: &mut Vec<u8>) -> bool {
        if self.modes.lock().unwrap().mouse == kelp_core::MouseTracking::Off {
            return false;
        }
        self.calls.lock().unwrap().push(Call::Mouse(*event));
        true
    }

    fn encode_focus(&self, focused: bool, _out: &mut Vec<u8>) -> bool {
        self.calls.lock().unwrap().push(Call::Focus(focused));
        false
    }

    fn encode_paste(&self, text: &str, out: &mut Vec<u8>) {
        self.calls
            .lock()
            .unwrap()
            .push(Call::Paste(text.to_owned()));
        out.extend_from_slice(text.as_bytes());
    }

    fn scroll_viewport(&mut self, scroll: ViewportScroll) {
        self.calls.lock().unwrap().push(Call::Scroll(scroll));
    }

    fn select(&mut self, op: SelectOp) {
        self.calls.lock().unwrap().push(Call::Select(op));
    }

    fn selection_text(&self) -> Option<String> {
        self.selection.lock().unwrap().clone()
    }

    fn hit_test(&self, _point: ViewPoint) -> HitInfo {
        HitInfo::default()
    }

    fn reply_clipboard(&mut self, _kind: ClipboardKind, _data: &[u8]) {}

    fn set_palette(&mut self, _palette: &Palette) {
        self.replies.extend_from_slice(b"palette-set\n");
    }

    fn set_default_cursor_shape(&mut self, shape: CursorShape) {
        self.calls
            .lock()
            .unwrap()
            .push(Call::DefaultCursorShape(shape));
    }

    fn clear_to_start(&mut self) -> ClearOutcome {
        self.clear.lock().unwrap().unwrap_or(ClearOutcome::Ignored)
    }

    fn modes(&self) -> Modes {
        *self.modes.lock().unwrap()
    }

    fn program_status(&self) -> &[ProgramStatus] {
        &[]
    }

    fn cwd(&self) -> Option<&str> {
        None
    }

    fn title(&self) -> &str {
        ""
    }
}
