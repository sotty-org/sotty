//! 测试用假内核：记下 PTY 输出，按键只发 `text`。不做任何 VT 解析。

use std::sync::{Arc, Mutex};
use std::time::Instant;

use kelp_core::{
    ClipboardKind, GridSize, HitInfo, KeyEvent, Modes, MouseEvent, Palette, ProgramStatus,
    RenderSnapshot, SelectOp, TermEvent, TerminalCore, ViewPoint, ViewportScroll,
};

#[derive(Default)]
pub struct FakeCore {
    /// 和测试共享：core 装进 `Box<dyn TerminalCore>` 之后拿不回具体类型。
    pub output: Arc<Mutex<Vec<u8>>>,
    events: Vec<TermEvent>,
}

impl TerminalCore for FakeCore {
    fn advance(&mut self, bytes: &[u8], _now: Instant) {
        self.output.lock().unwrap().extend_from_slice(bytes);
        self.events.push(TermEvent::Damage);
    }

    fn take_replies(&mut self, _out: &mut Vec<u8>) {}

    fn drain_events(&mut self, out: &mut Vec<TermEvent>) {
        out.append(&mut self.events);
    }

    fn tick(&mut self, _now: Instant) -> Option<Instant> {
        None
    }

    fn on_child_exit(&mut self) {}

    fn resize(&mut self, _size: GridSize) {}

    fn snapshot(&mut self, _snap: &mut RenderSnapshot) {}

    fn encode_key(&self, event: &KeyEvent, out: &mut Vec<u8>) -> bool {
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

    fn encode_mouse(&self, _event: &MouseEvent, _out: &mut Vec<u8>) -> bool {
        false
    }

    fn encode_focus(&self, _focused: bool, _out: &mut Vec<u8>) -> bool {
        false
    }

    fn encode_paste(&self, text: &str, out: &mut Vec<u8>) {
        out.extend_from_slice(text.as_bytes());
    }

    fn scroll_viewport(&mut self, _scroll: ViewportScroll) {}

    fn select(&mut self, _op: SelectOp) {}

    fn selection_text(&self) -> Option<String> {
        None
    }

    fn hit_test(&self, _point: ViewPoint) -> HitInfo {
        HitInfo::default()
    }

    fn reply_clipboard(&mut self, _kind: ClipboardKind, _data: &[u8]) {}

    fn set_palette(&mut self, _palette: &Palette) {}

    fn modes(&self) -> Modes {
        Modes::default()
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
