//! 副本终端和它的 C 接口。

use std::time::Instant;

use sotty_core::{
    GridSize, MouseTracking, RenderSnapshot, TermConfig, TerminalCore, ViewportScroll,
};
use sotty_vt::Terminal;

pub struct Replica {
    term: Option<Terminal>,
    /// 下一帧应该从哪个位置开始。
    seq: u64,
    /// 副本变了，要重画。
    pub(crate) dirty: bool,
    /// 应答写到这里再丢掉，免得每次分配。
    replies: Vec<u8>,
}

/// 格子数取快照里的；格子的像素用 Mac 的（图片占几格按它算）。scrollback 上限要够大，不比 Mac
/// 先丢历史。
fn config(cell: (u16, u16)) -> TermConfig {
    TermConfig {
        size: GridSize {
            cols: 80,
            rows: 24,
            cell_width_px: cell.0,
            cell_height_px: cell.1,
        },
        scrollback_bytes: 50 << 20,
        palette: sotty_core::Palette::xterm(),
        identity: sotty_core::Identity {
            name: "Sotty".into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        clipboard: Default::default(),
        sync_timeout: std::time::Duration::from_millis(150),
    }
}

impl Replica {
    fn new() -> Replica {
        Replica {
            term: None,
            seq: 0,
            dirty: false,
            replies: Vec::new(),
        }
    }

    pub fn snapshot(&mut self, data: &[u8], seq: u64, cell: (u16, u16)) -> bool {
        match Terminal::import_state(&mut &data[..], config(cell)) {
            Ok(t) => {
                self.term = Some(t);
                self.seq = seq;
                self.dirty = true;
                true
            }
            Err(_) => false,
        }
    }

    /// 接着上一帧的输出；位置对不上（或者还没有快照）时不吃，返回 false。
    pub fn output(&mut self, data: &[u8], seq: u64) -> bool {
        let Some(t) = self.term.as_mut().filter(|_| seq == self.seq) else {
            return false;
        };
        t.advance(data, Instant::now());
        t.take_replies(&mut self.replies);
        self.replies.clear();
        self.seq += data.len() as u64;
        self.dirty = true;
        true
    }

    pub fn resize(&mut self, size: GridSize, seq: u64) -> bool {
        let Some(t) = self.term.as_mut().filter(|_| seq == self.seq) else {
            return false;
        };
        t.resize(size);
        self.seq += 1;
        self.dirty = true;
        true
    }

    /// 拖动该交给程序（Mac 按它的模式发滚轮或方向键），而不是滚副本的历史：程序开了鼠标上报，
    /// 或者在备用屏幕上（那里没有历史可滚）。规则和 Mac 的 `mouse::wheel_target` 一致。
    pub fn wants_wheel(&self) -> bool {
        self.term.as_ref().is_some_and(|t| {
            let m = t.modes();
            m.mouse != MouseTracking::Off || m.alt_screen
        })
    }

    /// 本地滚历史，正数往回看。
    pub fn scroll(&mut self, lines: i32) {
        if let Some(t) = self.term.as_mut() {
            t.scroll_viewport(ViewportScroll::Lines(lines));
            self.dirty = true;
        }
    }

    pub fn scroll_to_bottom(&mut self) {
        if let Some(t) = self.term.as_mut() {
            t.scroll_viewport(ViewportScroll::Bottom);
            self.dirty = true;
        }
    }

    /// 写渲染快照；还没有快照时 false。
    pub(crate) fn render_snapshot(&mut self, snap: &mut RenderSnapshot) -> bool {
        match self.term.as_mut() {
            Some(t) => {
                t.tick(Instant::now());
                t.snapshot(snap);
                true
            }
            None => false,
        }
    }
}

/// 新建一个空的副本；收到第一份快照之前什么也不画。
/// 这个副本解析的版本（`sotty_core::REPLICA_VERSION`）：Mac 的 catalog 报的一样才订阅副本流。
#[unsafe(no_mangle)]
pub extern "C" fn sotty_replica_version() -> u32 {
    sotty_core::REPLICA_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn sotty_replica_new() -> *mut Replica {
    Box::into_raw(Box::new(Replica::new()))
}

/// # Safety
/// `r` 来自 [`sotty_replica_new`]，之后不再使用。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_replica_free(r: *mut Replica) {
    if !r.is_null() {
        drop(unsafe { Box::from_raw(r) });
    }
}

/// # Safety
/// `r` 有效，`data` 指向 `len` 个字节。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_replica_snapshot(
    r: *mut Replica,
    data: *const u8,
    len: usize,
    seq: u64,
    cell_width: u16,
    cell_height: u16,
) -> bool {
    unsafe { (*r).snapshot(bytes(data, len), seq, (cell_width, cell_height)) }
}

/// # Safety
/// 同 [`sotty_replica_snapshot`]。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_replica_output(
    r: *mut Replica,
    data: *const u8,
    len: usize,
    seq: u64,
) -> bool {
    unsafe { (*r).output(bytes(data, len), seq) }
}

/// # Safety
/// `r` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_replica_resize(
    r: *mut Replica,
    cols: u16,
    rows: u16,
    cell_width: u16,
    cell_height: u16,
    seq: u64,
) -> bool {
    let size = GridSize {
        cols,
        rows,
        cell_width_px: cell_width,
        cell_height_px: cell_height,
    };
    unsafe { (*r).resize(size, seq) }
}

/// 下一帧应该从哪个位置开始，也是要回给 Mac 的确认位置。
///
/// # Safety
/// `r` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_replica_seq(r: *const Replica) -> u64 {
    unsafe { (*r).seq }
}

/// 有没有收到过快照。
///
/// # Safety
/// `r` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_replica_ready(r: *const Replica) -> bool {
    unsafe { (*r).term.is_some() }
}

/// # Safety
/// `r` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_replica_wants_wheel(r: *const Replica) -> bool {
    unsafe { (*r).wants_wheel() }
}

/// # Safety
/// `r` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_replica_scroll(r: *mut Replica, lines: i32) {
    unsafe { (*r).scroll(lines) }
}

/// # Safety
/// `r` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_replica_scroll_to_bottom(r: *mut Replica) {
    unsafe { (*r).scroll_to_bottom() }
}

unsafe fn bytes<'a>(data: *const u8, len: usize) -> &'a [u8] {
    if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(data, len) }
    }
}
