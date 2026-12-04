//! 副本终端和它的 C 接口。

use std::time::Instant;

use sotty_core::{
    GridSize, MouseTracking, RenderSnapshot, TermConfig, TermEvent, TerminalCore, ViewportScroll,
};
use sotty_vt::Terminal;

pub struct Replica {
    term: Option<Terminal>,
    /// 下一帧应该从哪个位置开始。
    seq: u64,
    /// 副本变了，要重画。
    pub(crate) dirty: bool,
    /// 应答和事件（标题、响铃、剪贴板……）取到这里再丢掉：副本不回应程序，也不通知用户，但内核里攒着
    /// 不取会一直涨。
    replies: Vec<u8>,
    events: Vec<TermEvent>,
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
            events: Vec::new(),
        }
    }

    pub fn snapshot(&mut self, data: &[u8], seq: u64, cell: (u16, u16)) -> bool {
        match Terminal::import_state(&mut &data[..], config(cell)) {
            // 快照带着 Mac 那边滚到的位置；副本从最新的输出看起。
            Ok(mut t) => {
                t.scroll_viewport(ViewportScroll::Bottom);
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
        t.drain_events(&mut self.events);
        self.replies.clear();
        self.events.clear();
        self.seq += data.len() as u64;
        self.dirty = true;
        true
    }

    pub fn resize(&mut self, size: GridSize, seq: u64) -> bool {
        let Some(t) = self.term.as_mut().filter(|_| seq == self.seq) else {
            return false;
        };
        t.resize(size);
        t.drain_events(&mut self.events);
        self.events.clear();
        self.seq += 1;
        self.dirty = true;
        true
    }

    /// Mac 在位置 `seq` 的校验值。副本也在这个位置时算自己的比对；对不上说明哪里漏了（重放不出 Mac 的
    /// 状态），丢掉副本，返回 false：外壳不带位置重新订阅，Mac 发新快照。同步更新期间副本不该看，不比。
    pub fn check(&mut self, seq: u64, digest: u64) -> bool {
        let Some(t) = self.term.as_ref().filter(|_| seq == self.seq) else {
            return self.term.is_some();
        };
        if t.replica_digest().is_some_and(|d| d != digest) {
            self.term = None;
            return false;
        }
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
            // 不调 `tick`：同步更新的超时按 Mac 的时钟算，到点时 Mac 发新快照。
            Some(t) => {
                t.snapshot(snap);
                true
            }
            None => false,
        }
    }
}

/// 新建一个空的副本；收到第一份快照之前什么也不画。
/// 这个副本的版本（`sotty_vt::REPLICA_VERSION`，源码的哈希），以 NUL 结尾：订阅时带上，Mac 的内核不是
/// 同一份源码就拒绝。
#[unsafe(no_mangle)]
pub extern "C" fn sotty_replica_version() -> *const std::ffi::c_char {
    static VERSION: std::sync::LazyLock<std::ffi::CString> =
        std::sync::LazyLock::new(|| std::ffi::CString::new(sotty_vt::REPLICA_VERSION).unwrap());
    VERSION.as_ptr()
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

/// 见 [`Replica::check`]。
///
/// # Safety
/// `r` 有效。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sotty_replica_check(r: *mut Replica, seq: u64, digest: u64) -> bool {
    unsafe { (*r).check(seq, digest) }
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
