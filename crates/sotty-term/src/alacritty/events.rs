//! alacritty 的事件回调 → PTY 应答和 `TermEvent`。
//!
//! alacritty 在解析时同步回调 `EventListener`，这时 `Term` 还被借用着，所以回调里只排队，
//! 等 `advance` 返回后再统一处理（处理 ColorRequest 要读调色板）。

use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::term::ClipboardType;
use sotty_core::ClipboardKind;

#[derive(Clone, Default)]
pub(super) struct Listener(Arc<Mutex<Vec<Event>>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}

impl Listener {
    pub(super) fn take(&self, out: &mut Vec<Event>) {
        out.append(&mut self.0.lock().unwrap());
    }
}

/// OSC 52 读取的应答格式化函数，按剪贴板类型各存一个，等 app 调用 `reply_clipboard` 时用。
pub(super) type ClipboardFormatter = Arc<dyn Fn(&str) -> String + Send + Sync>;

pub(super) fn clipboard_kind(ty: ClipboardType) -> ClipboardKind {
    match ty {
        ClipboardType::Clipboard => ClipboardKind::Clipboard,
        ClipboardType::Selection => ClipboardKind::Primary,
    }
}

pub(super) fn clipboard_slot(kind: ClipboardKind) -> usize {
    match kind {
        ClipboardKind::Clipboard => 0,
        ClipboardKind::Primary => 1,
    }
}
