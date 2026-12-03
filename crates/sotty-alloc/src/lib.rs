//! 全局分配器：2 MiB 以上的块直接向系统要页（`mmap`），释放时还给系统（`munmap`）；其余交给 std 的
//! `System`（系统 malloc）。sotty-ffi 声明 `#[global_allocator]`。
//!
//! 为什么（macOS 27.0.1；实测数字见 `docs/design/sotty-alloc.md`）：
//! - 系统 malloc（xzone）把释放的大于 2 MiB 的块放进一个 64 条的缓存，登记到内核的 deferred
//!   reclaim 环里，这些页继续算进进程的 footprint（活动监视器里的"内存"）。缓存只把一条分给大小在它
//!   1/2 到 1 倍之间的请求（libmalloc-812.100.31 `xzone_malloc.h`、`xzone_segment.c`）。
//! - 内核约每 10 s 采样一次，只在可回收的字节长期不少于历史最高 footprint 的 10% 时收回（内存紧张时
//!   5%、1%），要 jetsam 之前全部收回（xnu `vm_reclaim.c`）。`malloc_zone_pressure_relief` 对 xzone
//!   什么也不做，程序没法要求马上收回。
//! - 按倍数长大的 `Vec`（大小事先不知道的图片数据之类）每一档都在缓存里留一块，后来的请求用不上，
//!   footprint 只涨不降：连传 6 张 48 MiB 的 PNG，footprint 从 228 MiB 涨到 469 MiB；换成这个分配器，
//!   第 2 张以后停在 228 MiB。
//!
//! 代价：大块每次都是新页，第一次写要缺页清零；释放时 `munmap` 写过的页，256 MiB 要 2–7 ms（系统
//! malloc 放进缓存，µs 级）。图片这样的大块是在持终端锁时释放的，所以 `start_reclaimer` 起一个后台线程，
//! `RECLAIM_AT` 以上的 `munmap` 交给它做。`realloc` 缩小时原地还掉尾部的页；变大时先在原映射后面接着要页，
//! 后面被占了才搬到新的映射再拷一遍。以后可以用 `mach_vm_remap` 搬页表代替拷贝（Linux 上是 `mremap`）。
//!
//! 只在 Unix 上走 `mmap`；别的平台全部交给 `System`。

use std::alloc::{GlobalAlloc, Layout, System};

mod page_buf;

pub use page_buf::{
    POOL_LIMIT, PageBuf, PageBufStats, SPARE_LIMIT, ZeroBits, page_buf_stats, recycling,
    reset_page_buf_peak,
};

/// 从这么大起直接向系统要页：xzone 从这里起按 huge chunk 处理、放进上面说的缓存。
pub const BIG: usize = 2 << 20;

/// 从这么大起，`start_reclaimer` 以后的 `munmap` 交给后台线程。小一些的当场还：4 MiB 写过的页
/// `munmap` 约 20–70 µs，交出去省不了多少。
pub const RECLAIM_AT: usize = 16 << 20;

/// 见模块文档。
pub struct BigAlloc;

/// 起后台线程，之后 `RECLAIM_AT` 以上的块释放时只把地址和长度交给它，由它 `munmap`，持锁的路径上不用
/// 等。进程里调一次（sotty-ffi 的 `sotty_app_new`），多调的什么也不做。不调时（单元
/// 测试、别的进程）当场 `munmap`。不在分配器里自己起线程：分配器在进程退出、TLS 析构、`fork` 之后也会被
/// 调，那时起线程不安全。
pub fn start_reclaimer() -> std::io::Result<()> {
    reclaim::start()
}

/// 这个大小和对齐的块是不是自己映射的页。分配、释放、`realloc` 都按它分流，所以同一块内存不管经过几次
/// `realloc`，释放时都回到分配它的那一边。对齐超过一页时 `mmap` 保证不了，交给 `System`。
fn is_big(layout: Layout) -> bool {
    cfg!(unix) && layout.size() >= BIG && layout.align() <= pages::size()
}

// SAFETY: 大块是 `mmap` 得到的私有匿名映射，按页对齐（`is_big` 只收对齐不超过一页的），长度按页取整，
// 不和别的分配重叠，`munmap` 之前一直有效；其余原样交给 `System`。释放和 `realloc` 按 `is_big` 判断，
// 和分配时走的是同一边（`GlobalAlloc` 保证收到的 `layout` 就是分配时的那个）。
unsafe impl GlobalAlloc for BigAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_big(layout) {
            pages::map(layout.size())
        } else {
            // SAFETY: 调用方保证的条件原样转给 System。
            unsafe { System.alloc(layout) }
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if is_big(layout) {
            // 匿名映射的页本来就是 0。
            pages::map(layout.size())
        } else {
            // SAFETY: 同 `alloc`。
            unsafe { System.alloc_zeroed(layout) }
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if is_big(layout) {
            // SAFETY: `ptr` 是 `map(layout.size())` 返回的，还没释放（`GlobalAlloc::dealloc` 的约定）。
            unsafe { reclaim::release(ptr, layout.size()) }
        } else {
            // SAFETY: `ptr` 是 System 按这个 `layout` 分配的。
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: 调用方保证 `new_size` 非零、按 `layout.align()` 取整后不溢出 isize。
        let new = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        match (is_big(layout), is_big(new)) {
            // SAFETY: 两头都是 System 的块，条件原样转给它。
            (false, false) => unsafe { System.realloc(ptr, layout, new_size) },
            (true, true) => {
                let (old_len, new_len) = (pages::round(layout.size()), pages::round(new_size));
                match new_len {
                    Some(n) if Some(n) == old_len => ptr,
                    Some(n) if Some(n) < old_len => {
                        // 缩小：原地还掉尾部的页。尾部交给了后台线程、还没还掉时又变大，`extend` 接
                        // 不上（尾部还映射着），一定会搬家：结果正确，只是多一次拷贝。
                        // SAFETY: `[ptr + n, ptr + old_len)` 是这块映射的尾部，按页对齐，调用方不再用它。
                        unsafe { reclaim::release(ptr.add(n), layout.size() - n) };
                        ptr
                    }
                    // 变大：先试着在原映射后面接着要页，接上了就不用拷。
                    Some(n) if old_len.is_some_and(|old| pages::extend(ptr, old, n)) => ptr,
                    // SAFETY: 同下面跨过分界线的情况。
                    _ => unsafe { self.moved(ptr, layout, new) },
                }
            }
            // 跨过 `BIG` 这条线（或者对齐让它换了一边）：搬到另一边。
            // SAFETY: `ptr` 按 `layout` 分配、还没释放，`new` 非零。
            _ => unsafe { self.moved(ptr, layout, new) },
        }
    }
}

impl BigAlloc {
    /// 分配 `new`，拷过去，释放原来的。分配失败时原来的不动，返回空指针（`realloc` 的约定）。
    ///
    /// # Safety
    /// `ptr` 是这个分配器按 `old` 分配、还没释放的块；`new` 的大小非零。
    unsafe fn moved(&self, ptr: *mut u8, old: Layout, new: Layout) -> *mut u8 {
        // SAFETY: `new` 非零。
        let q = unsafe { self.alloc(new) };
        if !q.is_null() {
            // SAFETY: 两块都有效、不重叠，各自至少有这么长。
            unsafe { std::ptr::copy_nonoverlapping(ptr, q, old.size().min(new.size())) };
            // SAFETY: 调用方保证 `ptr` 按 `old` 分配、还没释放。
            unsafe { self.dealloc(ptr, old) };
        }
        q
    }
}

#[cfg(unix)]
mod pages {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static PAGE: AtomicUsize = AtomicUsize::new(0);

    /// 页的大小（Apple Silicon 16 KiB，Intel 4 KiB）。
    pub(super) fn size() -> usize {
        match PAGE.load(Ordering::Relaxed) {
            0 => {
                // SAFETY: sysconf 没有前置条件。
                let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
                let n = usize::try_from(n)
                    .ok()
                    .filter(|n| n.is_power_of_two())
                    .unwrap_or(4096);
                PAGE.store(n, Ordering::Relaxed);
                n
            }
            n => n,
        }
    }

    /// `len` 按页向上取整，溢出时返回 None。
    pub(super) fn round(len: usize) -> Option<usize> {
        let mask = size() - 1;
        len.checked_add(mask).map(|n| n & !mask)
    }

    /// 映射 `len` 字节（按页取整）可读写的匿名内存，失败时返回空指针。
    pub(super) fn map(len: usize) -> *mut u8 {
        let Some(len) = round(len) else {
            return std::ptr::null_mut();
        };
        // SAFETY: 让内核挑地址的私有匿名映射，不碰已有的内存。
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            std::ptr::null_mut()
        } else {
            p.cast()
        }
    }

    /// 在 `map` 得到的 `[ptr, ptr + old)` 后面接着映射，让它长到 `new` 字节（都已按页取整）。后面的地址
    /// 被占了就不接，返回 false，原来的映射不动。只把 `ptr + old` 当作提示交给 `mmap`（不用 `MAP_FIXED`，
    /// 不会盖掉别的映射），拿到的不是这个地址就还回去。
    pub(super) fn extend(ptr: *mut u8, old: usize, new: usize) -> bool {
        let hint = ptr.wrapping_add(old);
        // SAFETY: 提示地址只是建议，内核不会覆盖已有的映射。
        let p = unsafe {
            libc::mmap(
                hint.cast(),
                new - old,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return false;
        }
        if p.cast() == hint {
            return true;
        }
        // SAFETY: `p` 是刚映射、没交出去的 `new - old` 字节。
        unsafe { libc::munmap(p, new - old) };
        false
    }

    /// 还掉 `map` 得到的从 `ptr` 起 `len` 字节（按页取整）。
    ///
    /// # Safety
    /// `[ptr, ptr + len)` 按页取整以后整个在一块 `map` 得到、还没还掉的映射里，`ptr` 按页对齐，之后不再用。
    pub(super) unsafe fn unmap(ptr: *mut u8, len: usize) {
        // `map` 时同样的长度取整过，不会溢出。
        let len = round(len).unwrap_or(len);
        // SAFETY: 调用方保证这一段是自己的映射。失败（参数不对）时内存还在，只是漏了，不影响正确性。
        unsafe { libc::munmap(ptr.cast(), len) };
    }
}

#[cfg(not(unix))]
mod pages {
    pub(super) fn size() -> usize {
        0
    }

    pub(super) fn round(len: usize) -> Option<usize> {
        Some(len)
    }

    pub(super) fn map(_: usize) -> *mut u8 {
        unreachable!("is_big 在非 Unix 上总是 false")
    }

    pub(super) fn extend(_: *mut u8, _: usize, _: usize) -> bool {
        unreachable!("is_big 在非 Unix 上总是 false")
    }

    pub(super) unsafe fn unmap(_: *mut u8, _: usize) {
        unreachable!("is_big 在非 Unix 上总是 false")
    }
}

/// 后台 `munmap`：释放的线程把（地址, 长度）放进一个固定大小的静态环，后台线程取出来还掉。环满了、或者
/// 没起后台线程时当场还。
///
/// 环用 pthread 的互斥锁和条件变量：静态初始化，不分配内存（这里就在分配器里面），Unix 上都有，以后上
/// Linux 不用换。持锁只是放进、取出几个数，`munmap` 在锁外做。
#[cfg(unix)]
mod reclaim {
    use std::cell::UnsafeCell;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// 环里最多攒这么多块。后台线程一次全取走，正常时攒不满；满了说明后台线程跟不上，当场还。
    const SLOTS: usize = 64;

    pub(super) struct Ring {
        lock: UnsafeCell<libc::pthread_mutex_t>,
        ready: UnsafeCell<libc::pthread_cond_t>,
        /// 攒着的块和块数，只在拿着 `lock` 时读写。
        data: UnsafeCell<([(usize, usize); SLOTS], usize)>,
    }

    // SAFETY: `lock`、`ready` 是给多线程用的 pthread 对象，`data` 只在拿着 `lock` 时读写。
    unsafe impl Sync for Ring {}

    impl Ring {
        pub(super) const fn new() -> Ring {
            Ring {
                lock: UnsafeCell::new(libc::PTHREAD_MUTEX_INITIALIZER),
                ready: UnsafeCell::new(libc::PTHREAD_COND_INITIALIZER),
                data: UnsafeCell::new(([(0, 0); SLOTS], 0)),
            }
        }

        /// 放进一块，唤醒后台线程。满了返回 false。
        pub(super) fn push(&self, addr: usize, len: usize) -> bool {
            // SAFETY: `lock` 是静态初始化的互斥锁，地址不变。
            if unsafe { libc::pthread_mutex_lock(self.lock.get()) } != 0 {
                return false;
            }
            // SAFETY: 拿着 `lock`，没有别人碰 `data`。
            let (slots, n) = unsafe { &mut *self.data.get() };
            let ok = *n < SLOTS;
            if ok {
                slots[*n] = (addr, len);
                *n += 1;
                // SAFETY: 静态初始化的条件变量。
                unsafe { libc::pthread_cond_signal(self.ready.get()) };
            }
            // SAFETY: 上面拿到的锁。
            unsafe { libc::pthread_mutex_unlock(self.lock.get()) };
            ok
        }

        /// 等到环里有东西，全部取到 `out`，返回取了几块。
        pub(super) fn take(&self, out: &mut [(usize, usize); SLOTS]) -> usize {
            // SAFETY: 同 `push`。
            if unsafe { libc::pthread_mutex_lock(self.lock.get()) } != 0 {
                return 0;
            }
            // SAFETY: 拿着 `lock` 时读 `data`；`pthread_cond_wait` 时把锁交出去，醒来时重新拿到，所以每次
            // 都重新借。
            while unsafe { (*self.data.get()).1 } == 0 {
                unsafe { libc::pthread_cond_wait(self.ready.get(), self.lock.get()) };
            }
            // SAFETY: 拿着 `lock`。
            let (slots, n) = unsafe { &mut *self.data.get() };
            let taken = *n;
            out[..taken].copy_from_slice(&slots[..taken]);
            *n = 0;
            // SAFETY: 上面拿到的锁。
            unsafe { libc::pthread_mutex_unlock(self.lock.get()) };
            taken
        }
    }

    pub(super) static RING: Ring = Ring::new();
    /// 后台线程起来了。`fork` 出来的子进程里清掉（子进程没有这个线程，环的锁也可能停在被拿着的状态）。
    pub(super) static RUNNING: AtomicBool = AtomicBool::new(false);
    static STARTED: AtomicBool = AtomicBool::new(false);

    pub(super) fn start() -> std::io::Result<()> {
        if STARTED.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        extern "C" fn in_child() {
            RUNNING.store(false, Ordering::Relaxed);
        }
        // SAFETY: 只登记一个不分配内存、不拿锁的回调。
        let r = unsafe { libc::pthread_atfork(None, None, Some(in_child)) };
        if r != 0 {
            STARTED.store(false, Ordering::Release);
            return Err(std::io::Error::from_raw_os_error(r));
        }
        let spawned = std::thread::Builder::new()
            .name("sotty-reclaim".into())
            .spawn(|| serve(&RING));
        match spawned {
            Ok(_) => {
                RUNNING.store(true, Ordering::Release);
                Ok(())
            }
            Err(e) => {
                STARTED.store(false, Ordering::Release);
                Err(e)
            }
        }
    }

    /// 后台线程：一直取、一直还。
    pub(super) fn serve(ring: &Ring) -> ! {
        let mut out = [(0, 0); SLOTS];
        loop {
            let n = ring.take(&mut out);
            for &(addr, len) in &out[..n] {
                // SAFETY: 放进环的是交出来、之后没人再用的整页映射（`defer`）。
                unsafe { libc::munmap(addr as *mut libc::c_void, len) };
            }
        }
    }

    /// 还掉 `map` 得到的从 `ptr` 起 `len` 字节：`RECLAIM_AT` 以上、后台线程在跑时交给它，否则当场还。
    ///
    /// # Safety
    /// 同 `pages::unmap`。
    pub(super) unsafe fn release(ptr: *mut u8, len: usize) {
        let running = RUNNING.load(Ordering::Acquire);
        // SAFETY: 调用方保证。
        unsafe { defer(&RING, running, ptr, len) }
    }

    /// `release` 的实现，环和"后台线程在跑"由调用方给（测试用自己的环）。
    ///
    /// # Safety
    /// 同 `pages::unmap`。
    pub(super) unsafe fn defer(ring: &Ring, running: bool, ptr: *mut u8, len: usize) {
        if running
            && len >= super::RECLAIM_AT
            && let Some(rounded) = super::pages::round(len)
            && ring.push(ptr as usize, rounded)
        {
            return;
        }
        // SAFETY: 调用方保证。
        unsafe { super::pages::unmap(ptr, len) }
    }
}

#[cfg(not(unix))]
mod reclaim {
    pub(super) fn start() -> std::io::Result<()> {
        Ok(())
    }

    pub(super) unsafe fn release(_: *mut u8, _: usize) {
        unreachable!("is_big 在非 Unix 上总是 false")
    }
}

/// 这些测试一个一个跑（`PageBuf` 的测试也用它）。好几个测试要看某个地址还映射着没有（`mapped_at`），
/// 并行时别的测试可能刚好把刚还掉的地址映射走，结果时对时错（加了 `a_missed_extend_returns_what_it_mapped`
/// 以后，15 轮里错了 6 轮）。
#[cfg(test)]
fn test_serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        /// 系统 malloc 分配的块有多大；不是 malloc 分配的地址返回 0。
        #[cfg(target_os = "macos")]
        fn malloc_size(ptr: *const std::ffi::c_void) -> usize;
    }

    /// 这块内存是不是自己映射的（macOS 上用 `malloc_size` 核对；别的平台只能信 `is_big`）。
    fn mapped(ptr: *mut u8) -> Option<bool> {
        #[cfg(target_os = "macos")]
        // SAFETY: malloc_size 接受任意地址。
        return Some(unsafe { malloc_size(ptr.cast()) } == 0);
        #[cfg(not(target_os = "macos"))]
        {
            let _ = ptr;
            None
        }
    }

    use crate::test_serial as serial;

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    /// 写满 `len` 字节可以重现的内容。
    unsafe fn fill(ptr: *mut u8, len: usize, seed: u8) {
        for i in 0..len {
            // SAFETY: 调用方保证 `ptr` 有 `len` 字节。
            unsafe { *ptr.add(i) = (i as u8).wrapping_mul(31).wrapping_add(seed) };
        }
    }

    unsafe fn check(ptr: *const u8, len: usize, seed: u8) {
        for i in 0..len {
            // SAFETY: 调用方保证 `ptr` 有 `len` 字节。
            let b = unsafe { *ptr.add(i) };
            assert_eq!(
                b,
                (i as u8).wrapping_mul(31).wrapping_add(seed),
                "第 {i} 个字节"
            );
        }
    }

    const SIZES: [usize; 6] = [1, 4096, BIG - 1, BIG, BIG + 1, 3 * BIG + 5];

    #[test]
    fn alloc_and_dealloc_on_both_sides_of_the_line() {
        let _serial = serial();
        for size in SIZES {
            let l = layout(size, 8);
            // SAFETY: 大小非零；用完按同一个 layout 释放。
            unsafe {
                let p = BigAlloc.alloc(l);
                assert!(!p.is_null());
                assert_eq!(p as usize % 8, 0);
                if let Some(m) = mapped(p) {
                    assert_eq!(m, size >= BIG, "{size} 字节");
                }
                fill(p, size, 1);
                check(p, size, 1);
                BigAlloc.dealloc(p, l);
            }
        }
    }

    #[test]
    fn alloc_zeroed_is_zero_on_both_sides() {
        let _serial = serial();
        for size in SIZES {
            let l = layout(size, 8);
            // SAFETY: 同上。
            unsafe {
                let p = BigAlloc.alloc_zeroed(l);
                assert!(!p.is_null());
                assert!(std::slice::from_raw_parts(p, size).iter().all(|&b| b == 0));
                BigAlloc.dealloc(p, l);
            }
        }
    }

    /// 所有大小两两组合 realloc：内容保留到较短的那个长度，之后的块在它新大小该在的那一边，释放正常。
    #[test]
    fn realloc_keeps_contents_across_the_line_both_ways() {
        let _serial = serial();
        let sizes = [
            1,
            4096,
            BIG - 1,
            BIG,
            BIG + 1,
            BIG + pages::size(),
            3 * BIG + 5,
        ];
        for from in sizes {
            for to in sizes {
                let l = layout(from, 8);
                // SAFETY: 大小非零；p 按 l 分配，realloc 以后按新大小释放。
                unsafe {
                    let p = BigAlloc.alloc(l);
                    fill(p, from, 7);
                    let q = BigAlloc.realloc(p, l, to);
                    assert!(!q.is_null(), "{from} → {to}");
                    check(q, from.min(to), 7);
                    if let Some(m) = mapped(q) {
                        assert_eq!(m, to >= BIG, "{from} → {to}");
                    }
                    // 新长出来的部分可写。
                    fill(q, to, 9);
                    check(q, to, 9);
                    BigAlloc.dealloc(q, layout(to, 8));
                }
            }
        }
    }

    /// 页内缩小、变大都原地；缩到少几页时原地还掉尾部。
    #[test]
    fn big_realloc_within_the_pages_stays_in_place() {
        let _serial = serial();
        let page = pages::size();
        let l = layout(3 * BIG, 8);
        // SAFETY: 同上。
        unsafe {
            let p = BigAlloc.alloc(l);
            fill(p, 3 * BIG, 3);
            assert_eq!(BigAlloc.realloc(p, l, 3 * BIG - 1), p, "同样多页");
            let q = BigAlloc.realloc(p, layout(3 * BIG - 1, 8), 2 * BIG + 1);
            assert_eq!(q, p, "缩小原地");
            #[cfg(unix)]
            assert!(!mapped_at(p.add(2 * BIG + page), BIG - page), "尾部还掉了");
            check(q, 2 * BIG + 1, 3);
            assert_eq!(
                BigAlloc.realloc(q, layout(2 * BIG + 1, 8), 2 * BIG + page),
                q
            );
            BigAlloc.dealloc(q, layout(2 * BIG + page, 8));
        }
    }

    /// 原地变大只在后面的地址空着时成功；后面已经映射了（这里是上一次接上的那段）就不接，也不动那里的内容。
    #[cfg(unix)]
    #[test]
    fn extend_never_maps_over_existing_pages() {
        let _serial = serial();
        let p = pages::map(BIG);
        assert!(!p.is_null());
        if !pages::extend(p, BIG, 2 * BIG) {
            // 后面恰好被占了：同样不该覆盖，换不出空位就不测了。
            // SAFETY: `p` 是刚映射的 BIG 字节。
            unsafe { pages::unmap(p, BIG) };
            return;
        }
        // SAFETY: 接上以后 `[p, p + 2 * BIG)` 都是自己的。
        unsafe {
            fill(p, 2 * BIG, 4);
            assert!(!pages::extend(p, BIG, 2 * BIG), "后面已经映射了");
            check(p, 2 * BIG, 4);
            pages::unmap(p, 2 * BIG);
        }
    }

    /// 要接的那段只有一部分被占（原块后面空一页，再后面是别人的映射）：同样不接，别人的映射不动。
    #[cfg(unix)]
    #[test]
    fn extend_never_maps_over_a_partial_overlap() {
        let _serial = serial();
        let page = pages::size();
        let p = pages::map(BIG + 2 * page);
        assert!(!p.is_null());
        // SAFETY: `[p, p + BIG + 2 * page)` 是刚映射的。还掉中间一页，最后一页当作"别人的映射"。
        unsafe {
            pages::unmap(p.add(BIG), page);
            let other = p.add(BIG + page);
            fill(other, page, 9);
            assert!(!pages::extend(p, BIG, BIG + 2 * page), "后半段被占了");
            check(other, page, 9);
            assert!(mapped_at(p, BIG), "原块还在");
            pages::unmap(p, BIG);
            pages::unmap(other, page);
        }
    }

    /// 提示地址没拿到时，`extend` 把拿到的那段还回去：反复失败，进程的虚拟内存不跟着涨。
    #[cfg(target_os = "macos")]
    #[test]
    fn a_missed_extend_returns_what_it_mapped() {
        let _serial = serial();
        fn virtual_size() -> u64 {
            // SAFETY: proc_taskinfo 只有整数字段，全零是合法的值。
            let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
            // SAFETY: `info` 是 `size` 字节的可写缓冲区。
            let r = unsafe {
                libc::proc_pidinfo(
                    std::process::id() as i32,
                    libc::PROC_PIDTASKINFO,
                    0,
                    (&raw mut info).cast(),
                    size,
                )
            };
            assert_eq!(r, size);
            info.pti_virtual_size
        }
        const GROW: usize = 64 << 20;
        let p = pages::map(2 * BIG);
        assert!(!p.is_null());
        let before = virtual_size();
        for _ in 0..64 {
            // 后面紧挨着就是 `p` 自己的后一半，提示地址拿不到。
            assert!(!pages::extend(p, BIG, BIG + GROW));
        }
        let grew = virtual_size().saturating_sub(before);
        // 不还的话涨 4 GiB；别的测试线程同时分配的远小于这个。
        assert!(grew < 1 << 30, "虚拟内存涨了 {} MiB", grew >> 20);
        // SAFETY: `p` 是映射的 2 * BIG 字节。
        unsafe { pages::unmap(p, 2 * BIG) };
    }

    /// 大块后面的地址空着时，`realloc` 变大原地接上，不搬。先映射两倍再还掉后一半，腾出紧挨着的空位；
    /// 别的测试线程可能在这之间占走它，所以试几次，有一次原地就算过。
    #[cfg(unix)]
    #[test]
    fn big_realloc_grows_in_place_when_the_pages_after_are_free() {
        let _serial = serial();
        let mut in_place = false;
        for _ in 0..16 {
            let p = pages::map(2 * BIG);
            assert!(!p.is_null());
            // SAFETY: `p` 是刚映射的 2 * BIG 字节，还掉后一半以后剩下的就是 `map(BIG)` 的样子。
            unsafe {
                pages::unmap(p.add(BIG), BIG);
                fill(p, BIG, 6);
                let q = BigAlloc.realloc(p, layout(BIG, 8), 3 * BIG);
                assert!(!q.is_null());
                check(q, BIG, 6);
                fill(q, 3 * BIG, 8);
                BigAlloc.dealloc(q, layout(3 * BIG, 8));
                in_place |= q == p;
            }
            if in_place {
                break;
            }
        }
        assert!(in_place);
    }

    fn mapped_at(p: *mut u8, len: usize) -> bool {
        // SAFETY: msync 只查这段地址，没映射时返回 ENOMEM。
        unsafe { libc::msync(p.cast(), len, libc::MS_ASYNC) == 0 }
    }

    /// 后台线程在跑、环有空位时，`RECLAIM_AT` 以上的块交给环，不当场还；小块、没起后台线程时当场还。
    #[cfg(unix)]
    #[test]
    fn big_frees_go_to_the_ring_when_the_reclaimer_runs() {
        let _serial = serial();
        static RING: reclaim::Ring = reclaim::Ring::new();
        let mut out = [(0, 0); 64];
        for (len, running, deferred) in [
            (RECLAIM_AT, true, true),
            (RECLAIM_AT - 1, true, false),
            (RECLAIM_AT, false, false),
        ] {
            let p = pages::map(len);
            assert!(!p.is_null());
            // SAFETY: `p` 是刚映射的 `len` 字节，交出去以后不再用。
            unsafe { reclaim::defer(&RING, running, p, len) };
            assert_eq!(
                mapped_at(p, len),
                deferred,
                "{len} 字节，后台线程 {running}"
            );
            if deferred {
                assert_eq!(RING.take(&mut out), 1);
                assert_eq!(out[0], (p as usize, pages::round(len).unwrap()));
                // SAFETY: 环里取出来的就是这块映射。
                unsafe { pages::unmap(p, len) };
            }
        }
    }

    /// 后台线程在跑时，`dealloc` 把大块交给全局的环。这里只把标记打开、不起线程，自己从环里取出来还掉；
    /// 别的测试没有这么大的块，不会混进来。
    #[cfg(unix)]
    #[test]
    fn dealloc_hands_big_blocks_to_the_reclaimer() {
        let _serial = serial();
        use std::sync::atomic::Ordering;
        let l = layout(RECLAIM_AT, 8);
        reclaim::RUNNING.store(true, Ordering::Release);
        // SAFETY: 大小非零，按同一个 layout 释放；交出去以后只从环里取出来还掉。
        unsafe {
            let p = BigAlloc.alloc(l);
            BigAlloc.dealloc(p, l);
            reclaim::RUNNING.store(false, Ordering::Release);
            assert!(mapped_at(p, RECLAIM_AT), "交给了环，还没还");
            let mut out = [(0, 0); 64];
            assert_eq!(reclaim::RING.take(&mut out), 1);
            assert_eq!(out[0].0, p as usize);
            pages::unmap(p, RECLAIM_AT);
        }
    }

    /// 环满了（后台线程跟不上）就当场还，不丢、不等。
    #[cfg(unix)]
    #[test]
    fn a_full_ring_unmaps_on_the_spot() {
        let _serial = serial();
        static RING: reclaim::Ring = reclaim::Ring::new();
        let page = pages::size();
        let mut held = Vec::new();
        while RING.push(0, page) {
            held.push(());
        }
        assert_eq!(held.len(), 64);
        let p = pages::map(RECLAIM_AT);
        // SAFETY: `p` 是刚映射的，交出去以后不再用。
        unsafe { reclaim::defer(&RING, true, p, RECLAIM_AT) };
        assert!(!mapped_at(p, RECLAIM_AT), "环满了，当场还");
        let mut out = [(0, 0); 64];
        assert_eq!(RING.take(&mut out), 64);
        assert!(out.iter().all(|&(a, _)| a == 0), "环里还是原来那些");
        assert!(RING.push(1, page));
        assert_eq!(RING.take(&mut out), 1, "取完就空了");
    }

    /// 后台线程取出来就还掉；还完睡下以后，再放进来的也会把它叫醒（`push` 不唤醒的话，第二块永远没人还）。
    #[cfg(unix)]
    #[test]
    fn the_reclaimer_unmaps_what_it_takes() {
        let _serial = serial();
        static RING: reclaim::Ring = reclaim::Ring::new();
        std::thread::spawn(|| reclaim::serve(&RING));
        for round in 0..2 {
            let p = pages::map(RECLAIM_AT);
            // SAFETY: 同上。
            unsafe { reclaim::defer(&RING, true, p, RECLAIM_AT) };
            let t = std::time::Instant::now();
            while mapped_at(p, RECLAIM_AT) {
                assert!(
                    t.elapsed() < std::time::Duration::from_secs(10),
                    "第 {round} 块后台线程没还"
                );
                std::thread::yield_now();
            }
            // 等后台线程回到 `take` 里睡下。睡没睡下看不到，等一会儿；没睡下时这个测试只是测不到丢唤醒，
            // 不会误报。
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// 对齐不超过一页的大块自己映射，地址按页对齐；超过一页的交给 System，跨过分界线 realloc 也一直在
    /// System 那边。
    #[test]
    fn alignment_beyond_a_page_goes_to_the_system() {
        let _serial = serial();
        let page = pages::size();
        for (align, ours) in [(page, true), (2 * page, false)] {
            let l = layout(BIG, align);
            assert_eq!(is_big(l), ours && cfg!(unix));
            // SAFETY: 同上。
            unsafe {
                let p = BigAlloc.alloc(l);
                assert!(!p.is_null());
                assert_eq!(p as usize % align, 0, "对齐 {align}");
                if let Some(m) = mapped(p) {
                    assert_eq!(m, ours, "对齐 {align}");
                }
                fill(p, BIG, 5);
                let q = BigAlloc.realloc(p, l, 3 * BIG);
                assert_eq!(q as usize % align, 0);
                check(q, BIG, 5);
                let r = BigAlloc.realloc(q, layout(3 * BIG, align), 100);
                assert_eq!(r as usize % align, 0);
                check(r, 100, 5);
                BigAlloc.dealloc(r, layout(100, align));
            }
        }
    }

    /// 零大小的布局不算大块（`GlobalAlloc` 不会拿零大小来调，这里只看分流）；大小溢出时分配失败，
    /// 不 panic。
    #[test]
    fn zero_and_huge_sizes() {
        let _serial = serial();
        assert!(!is_big(layout(0, 1)));
        assert!(!is_big(layout(0, 4096)));
        assert_eq!(
            pages::round(usize::MAX),
            if cfg!(unix) { None } else { Some(usize::MAX) }
        );
        let l = layout(isize::MAX as usize - 4096, 8);
        // SAFETY: 大小非零。分配不出来，返回空指针。
        assert!(unsafe { BigAlloc.alloc(l) }.is_null());
    }
}
