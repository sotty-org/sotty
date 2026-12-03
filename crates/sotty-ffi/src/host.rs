//! `sotty_host_s` 的回调在 Rust 这边的样子：[`FfiWaker`]（任意线程叫醒主线程）和 [`FfiHost`]
//! （appcore 的 [`Host`]：剪贴板的同步查询和写入，`docs/design/macos-shell.md` §3.6）。

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use log::warn;
use sotty_appcore::host::{Host, PngReader};
use sotty_appcore::main_queue::Waker;
use sotty_appcore::paste::{ClipboardKinds, ClipboardSnapshot, PngError};

use crate::abi::{
    self, EffectFn, FreeStringFn, ReadFn, ReadPngFn, SnapshotFn, SottyHost, SottyPngRefused,
    SottyString, WakeupFn, WriteFn,
};

/// 调 Swift 之前、Swift 调进来时：这个线程不能拿着终端内核的锁（§3.3）。Swift 在回调里
/// 可能转 run loop 或者调回 `sotty_*`，拿着锁就会卡住 PTY 线程，或者在同一把锁上自己等自己。
/// 只在 debug 构建里检查。
pub fn assert_no_kernel_lock(at: &str) {
    debug_assert_eq!(
        sotty_term::sync::held_here(),
        0,
        "{at} while holding a terminal lock"
    );
}

/// 检查过都不是 NULL 的回调，加上 `app_ud`。
#[derive(Clone, Copy)]
pub struct HostFns {
    pub ud: *mut c_void,
    pub wakeup: WakeupFn,
    pub effect: EffectFn,
    snapshot: SnapshotFn,
    read_text: ReadFn,
    read_file_urls: ReadFn,
    read_png: ReadPngFn,
    free_string: FreeStringFn,
    write: WriteFn,
}

impl HostFns {
    /// 有一项是 NULL 时给出它的名字。
    pub fn new(host: &SottyHost, ud: *mut c_void) -> Result<HostFns, &'static str> {
        Ok(HostFns {
            ud,
            wakeup: host.wakeup.ok_or("wakeup")?,
            effect: host.effect.ok_or("effect")?,
            snapshot: host.clipboard_snapshot.ok_or("clipboard_snapshot")?,
            read_text: host.clipboard_read_text.ok_or("clipboard_read_text")?,
            read_file_urls: host
                .clipboard_read_file_urls
                .ok_or("clipboard_read_file_urls")?,
            read_png: host.clipboard_read_png.ok_or("clipboard_read_png")?,
            free_string: host.free_string.ok_or("free_string")?,
            write: host.clipboard_write.ok_or("clipboard_write")?,
        })
    }
}

/// 拷走 Swift 分配的字符串，交回去释放。`{NULL, 0}` 和长度 0 都是没有内容（§3.6）。
fn take(free: FreeStringFn, ud: *mut c_void, s: SottyString) -> Option<Vec<u8>> {
    if s.ptr.is_null() {
        return None;
    }
    // Rust 自己交出去的字符串要用 sotty_string_free 收回，交给 free_string 是拿错了释放函数。
    if crate::strings::is_ours(s) {
        crate::misuse("a clipboard_read_* callback returned a string that Rust allocated");
    }
    // SAFETY: Swift 保证 ptr 指着 len 个字节，直到 free_string。
    let bytes = unsafe { std::slice::from_raw_parts(s.ptr, s.len) }.to_vec();
    // SAFETY: 每个非 NULL 的字符串正好释放一次。
    unsafe { free(ud, s) };
    (!bytes.is_empty()).then_some(bytes)
}

/// [`Waker`]：后台线程往 MainQueue 推了消息，叫醒主线程调 `sotty_app_tick`。上一次还没被 tick
/// 消费时不再调（§3.2）。`sotty_app_free` 时关掉，之后再叫也不会调到 Swift（`app_ud` 已经失效）。
pub struct FfiWaker {
    pending: AtomicBool,
    target: Mutex<Option<WakeTarget>>,
}

struct WakeTarget {
    wakeup: WakeupFn,
    ud: *mut c_void,
}

// SAFETY: wakeup 声明为可以在任意线程上调，ud 只原样传回给它。
unsafe impl Send for WakeTarget {}

impl FfiWaker {
    pub fn new(fns: &HostFns) -> FfiWaker {
        FfiWaker {
            pending: AtomicBool::new(false),
            target: Mutex::new(Some(WakeTarget {
                wakeup: fns.wakeup,
                ud: fns.ud,
            })),
        }
    }

    /// tick 开始处理之前调：之后再来的消息要再叫一次。
    pub fn consume(&self) {
        self.pending.store(false, Ordering::Release);
    }

    pub fn close(&self) {
        *self.target.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl Waker for FfiWaker {
    fn wake(&self) {
        if self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        // 持着锁调：close 返回以后不会再有正在进行的 wakeup。
        let target = self.target.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = &*target {
            // SAFETY: app 还没释放（close 之前），wakeup 可以在任意线程上调。
            unsafe { (t.wakeup)(t.ud) };
        }
    }
}

/// appcore 的 [`Host`]。这些方法在 Session 被借用期间调用：Swift 在里面调回 `sotty_*` 时借不到
/// Session，debug 构建 panic（[`crate::app::App::with_session`]）。
pub struct FfiHost(pub HostFns);

impl Host for FfiHost {
    fn clipboard_snapshot(&mut self) -> ClipboardSnapshot {
        assert_no_kernel_lock("clipboard_snapshot");
        // SAFETY: 主线程，app_ud 有效。
        let s = unsafe { (self.0.snapshot)(self.0.ud) };
        ClipboardSnapshot {
            change_count: Some(s.change_count),
            kinds: ClipboardKinds::from_bits(s.kinds),
        }
    }

    fn clipboard_read_text(&mut self) -> Option<String> {
        assert_no_kernel_lock("clipboard_read_text");
        // SAFETY: 同上。
        let s = unsafe { (self.0.read_text)(self.0.ud) };
        let bytes = take(self.0.free_string, self.0.ud, s)?;
        String::from_utf8(bytes)
            .map_err(|_| warn!("the clipboard text is not UTF-8"))
            .ok()
    }

    fn clipboard_read_file_urls(&mut self) -> Vec<PathBuf> {
        assert_no_kernel_lock("clipboard_read_file_urls");
        // SAFETY: 同上。
        let s = unsafe { (self.0.read_file_urls)(self.0.ud) };
        let Some(bytes) = take(self.0.free_string, self.0.ud, s) else {
            return Vec::new();
        };
        bytes
            .split(|&b| b == 0)
            .filter(|p| !p.is_empty())
            .map(path_of)
            .collect()
    }

    fn clipboard_png_reader(&mut self) -> PngReader {
        let read = PngRead {
            read: self.0.read_png,
            free: self.0.free_string,
            ud: self.0.ud,
        };
        Box::new(move || read.run())
    }

    fn clipboard_write(&mut self, text: String) {
        assert_no_kernel_lock("clipboard_write");
        // SAFETY: 主线程，text 活到调用结束。
        unsafe { (self.0.write)(self.0.ud, SottyString::borrow(text.as_bytes())) };
    }
}

#[cfg(unix)]
fn path_of(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// 后台线程上读剪贴板图片的任务。
struct PngRead {
    read: ReadPngFn,
    free: FreeStringFn,
    ud: *mut c_void,
}

// SAFETY: clipboard_read_png 和 free_string 声明为可以在任意线程上调，并且不依赖 app_ud 指着的
// 对象（§3.6），ud 只原样传回。
unsafe impl Send for PngRead {}

impl PngRead {
    fn run(self) -> Result<Option<Vec<u8>>, PngError> {
        let mut refused = SottyPngRefused::default();
        // SAFETY: 见上。
        let s = unsafe { (self.read)(self.ud, &mut refused) };
        if !s.ptr.is_null() {
            return Ok(take(self.free, self.ud, s));
        }
        match refused.reason {
            abi::PNG_REFUSED_NONE => Ok(None),
            abi::PNG_REFUSED_TOO_LARGE => Err(PngError::TooLarge {
                bytes: refused.bytes,
            }),
            // 不认识的也当作太大：宁可报一个不带数字的"太大"，也不要按了 ⌘V 没反应。
            _ => Err(PngError::TooLargeToConvert),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        static FREED: Cell<usize> = const { Cell::new(0) };
    }

    /// 当作 Swift 的 free_string：收回 [`swift`] 泄漏出去的 Box，记次数。
    unsafe extern "C" fn free_swift(_: *mut c_void, s: SottyString) {
        FREED.set(FREED.get() + 1);
        let raw = std::ptr::slice_from_raw_parts_mut(s.ptr.cast_mut(), s.len);
        // SAFETY: 只收到 swift() 交出去的，每个收一次。
        drop(unsafe { Box::from_raw(raw) });
    }

    /// 当作 Swift 分配的字符串。
    fn swift(bytes: &[u8]) -> SottyString {
        let raw = Box::into_raw(bytes.to_vec().into_boxed_slice());
        SottyString {
            ptr: raw.cast::<u8>(),
            len: raw.len(),
        }
    }

    #[test]
    fn swift_strings_are_copied_then_freed_once() {
        assert_eq!(
            take(free_swift, std::ptr::null_mut(), swift(b"abc")),
            Some(b"abc".to_vec())
        );
        assert_eq!(FREED.get(), 1);
        // 长度 0 也要释放；{NULL, 0} 不调。
        assert_eq!(take(free_swift, std::ptr::null_mut(), swift(b"")), None);
        assert_eq!(
            take(free_swift, std::ptr::null_mut(), SottyString::NULL),
            None
        );
        assert_eq!(FREED.get(), 2);
    }

    /// clipboard_read_* 把 Rust 交出去的字符串交回来：debug 构建当场发现，不交给 free_string。
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "returned a string that Rust allocated")]
    fn a_rust_string_from_a_clipboard_read_is_misuse() {
        let ours = crate::strings::give(b"abc".to_vec());
        let _ = take(free_swift, std::ptr::null_mut(), ours);
        assert_eq!(FREED.get(), 0, "freed with the wrong function");
    }
}
