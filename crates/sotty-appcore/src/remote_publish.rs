//! 独立内容订阅的唤醒；不消费桌面 WakeupGate，不定时扫描空闲终端。
use crate::pane::SharedCore;
use sotty_core::{CellFlags, ColorKind, RenderSnapshot, Rgb, ViewRead, ViewRequest, ViewStart};
use sotty_remote::{Responses, wire};
use std::sync::atomic::{AtomicBool, Ordering};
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
        Ok(Self { signal })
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
