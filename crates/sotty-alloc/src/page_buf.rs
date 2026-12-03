//! `PageBuf`：直接向系统要页的定长数组，开始时全 0。释放、缩小时这部分内存当场不再算进 footprint。
//!
//! 给终端的页（sotty-vt 的格子数组，约 469 KiB）用。这个大小走系统 malloc，xzone 释放以后要过几秒到
//! 几十秒才从 footprint 里扣掉（`docs/design/sotty-vt-memsoak.md` §4.2）；重排一次就把所有页换一遍，
//! 旧页留在 footprint 里，scrollback 压缩以后省下的格子数组也一样。只给页用，不改全局分配器的分界线
//! （`BIG`）：那样 app 里所有这个大小的分配都要多两次系统调用。
//!
//! 匿名映射的页本来就是 0，所以只收"全 0 的位是合法值"的类型（[`ZeroBits`]）。
//!
//! macOS 上释放的映射不 `munmap`，标成 `MADV_FREE_REUSABLE` 放进一个进程级的池子：标过的页当场不算
//! footprint，系统要内存时可以直接收走。新建时从池子里拿容量够的最小一块，前面要用的一段标回
//! `MADV_FREE_REUSE` 再清零，后面没用到的照样留着标记。每次都新映射的话，第一次写每页都要缺页、由内核
//! 清零，重排把所有页换一遍时比 malloc 复用释放的内存慢一倍以上。池子最多留 [`POOL_LIMIT`] 地址空间，
//! 超了还掉最早放进去的。标记、清零都在这个模块里，拿到的 `PageBuf` 一定是标回来、清过零的。
//!
//! 标记一次也有代价（每页一来一回两次 `madvise`，重排时比直接复用慢三到五成）。所以 resize 期间
//! （[`recycling`]）释放的先留在当前线程、不标，给同一次 resize 里后面新建的页用。拿到的和要的一样大时
//! 只清零；要的比它在用的部分大，多出来的一段标回 `MADV_FREE_REUSE`；要的小，用不到的尾部标成
//! `MADV_FREE_REUSABLE`。resize 结束时剩下的再标好放进池子。留着的最多 [`SPARE_LIMIT`]：没标的照样算
//! footprint，后面要的页又可能比它们都大、一块也用不上（历史页拷成了大小正好的页，reflow 写的是整页），
//! 全留着的话 resize 期间 footprint 是 scrollback 的两倍。多了的，比这次 resize 要过的最大一块小就当场
//! `munmap`：这次用不上，标记也要一次 `madvise`，进了池子还会把早先放进去的大块挤出去；够大的标好放进
//! 池子，给后面要的页用。
//!
//! 别的 Unix 直接 `mmap`/`munmap`，不留池子；Unix 以外退回 `alloc_zeroed`。

use std::alloc::Layout;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicUsize, Ordering};

/// 池子最多留这么多地址空间。
pub const POOL_LIMIT: usize = 64 << 20;

/// [`recycling`] 里最多留这么多没标的字节（每个线程）。约 5 个 400×120 的整页（248 行 × 400 列 × 8 字节，
/// 约 0.76 MiB）：能复用时一边释放一边就被拿走，留着的只有一两页，够用；用不上时多出来的不再算 footprint。
pub const SPARE_LIMIT: usize = 4 << 20;

/// 全 0 的位是合法值的类型。
///
/// # Safety
/// 这个类型任何一个全 0 的位模式都是合法、可以读的值。
pub unsafe trait ZeroBits: Copy + 'static {}

// SAFETY: 整数全 0 就是 0。
unsafe impl ZeroBits for u8 {}
// SAFETY: 同上。
unsafe impl ZeroBits for u16 {}
// SAFETY: 同上。
unsafe impl ZeroBits for u32 {}
// SAFETY: 同上。
unsafe impl ZeroBits for u64 {}

static IN_USE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static RECYCLED: AtomicUsize = AtomicUsize::new(0);
static SPARE: AtomicUsize = AtomicUsize::new(0);
static RESIDENT_PEAK: AtomicUsize = AtomicUsize::new(0);
static MAPPED: AtomicUsize = AtomicUsize::new(0);
static POOL_HITS: AtomicUsize = AtomicUsize::new(0);
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
static UNMAPPED: AtomicUsize = AtomicUsize::new(0);

/// 进程里 `PageBuf` 的内存，见 [`page_buf_stats`]。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageBufStats {
    /// 所有 `PageBuf` 正在用的字节数（按页取整）。写过的部分算进 footprint。
    pub in_use: usize,
    /// 上次 [`reset_page_buf_peak`] 以来 `in_use` 的最大值。格子数组不经过全局分配器，量内存峰值的
    /// 测试要把这部分加上。
    pub peak: usize,
    /// 池子里留着的地址空间，不算 footprint。
    pub pooled: usize,
    /// 累计有多少次直接拿了 [`recycling`] 里留着的数组：不经过池子。一样大时不用 `madvise`，大小不同时
    /// 只标多出来或用不到的那一段。
    pub recycled: usize,
    /// 所有线程的 [`recycling`] 里留着、还没标的字节。没在用，但算 footprint。
    pub spare: usize,
    /// 上次 [`reset_page_buf_peak`] 以来 `in_use + spare` 的最大值：`PageBuf` 占的 footprint 的峰值。
    pub resident_peak: usize,
    /// 累计新要了多少块内存（新映射；Unix 以外是新分配）：第一次写每页都要缺页、由内核清零。
    pub mapped: usize,
    /// 累计有多少次从池子里拿：要标回 `MADV_FREE_REUSE`、清零，不缺页。
    pub pool_hits: usize,
    /// 累计有多少块在 [`recycling`] 里放不下、又比这次要过的都小，当场还给了系统（macOS）。
    pub unmapped: usize,
}

pub fn page_buf_stats() -> PageBufStats {
    PageBufStats {
        in_use: IN_USE.load(Ordering::Relaxed),
        peak: PEAK.load(Ordering::Relaxed),
        pooled: sys::pooled(),
        recycled: RECYCLED.load(Ordering::Relaxed),
        spare: SPARE.load(Ordering::Relaxed),
        resident_peak: RESIDENT_PEAK.load(Ordering::Relaxed),
        mapped: MAPPED.load(Ordering::Relaxed),
        pool_hits: POOL_HITS.load(Ordering::Relaxed),
        unmapped: UNMAPPED.load(Ordering::Relaxed),
    }
}

/// 把 [`PageBufStats::peak`] 重设成现在的 `in_use`，[`PageBufStats::resident_peak`] 重设成现在的
/// `in_use + spare`。
pub fn reset_page_buf_peak() {
    let in_use = IN_USE.load(Ordering::Relaxed);
    PEAK.store(in_use, Ordering::Relaxed);
    RESIDENT_PEAK.store(in_use + SPARE.load(Ordering::Relaxed), Ordering::Relaxed);
}

fn grew(n: usize) {
    let now = IN_USE.fetch_add(n, Ordering::Relaxed) + n;
    PEAK.fetch_max(now, Ordering::Relaxed);
    RESIDENT_PEAK.fetch_max(now + SPARE.load(Ordering::Relaxed), Ordering::Relaxed);
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn spared(n: usize) {
    let now = SPARE.fetch_add(n, Ordering::Relaxed) + n;
    RESIDENT_PEAK.fetch_max(now + IN_USE.load(Ordering::Relaxed), Ordering::Relaxed);
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn unspared(n: usize) {
    SPARE.fetch_sub(n, Ordering::Relaxed);
}

fn shrank(n: usize) {
    IN_USE.fetch_sub(n, Ordering::Relaxed);
}

/// 开始时全 0 的定长数组，内存直接向系统要页，见模块文档。
pub struct PageBuf<T: ZeroBits> {
    ptr: NonNull<T>,
    len: usize,
    /// 在用的字节数（按页取整）：`[ptr, ptr + used)`。
    used: usize,
    /// 这块映射（或分配）的字节数，不小于 `used`；0 表示什么也没要（长度为 0 或零大小类型）。
    cap: usize,
    /// 从全局分配器要的（[`PageBuf::zeroed_heap`]），不是直接要的页。
    heap: bool,
    _owns: PhantomData<T>,
}

// SAFETY: 独占自己的内存，和 `Box<[T]>` 一样。
unsafe impl<T: ZeroBits + Send> Send for PageBuf<T> {}
// SAFETY: 同上，共享时只给 `&[T]`。
unsafe impl<T: ZeroBits + Sync> Sync for PageBuf<T> {}

impl<T: ZeroBits> PageBuf<T> {
    /// `len` 个全 0 的元素。要不到内存时和普通分配失败一样终止进程。
    pub fn zeroed(len: usize) -> PageBuf<T> {
        let layout = Layout::array::<T>(len).expect("PageBuf 太大");
        if layout.size() == 0 {
            return PageBuf {
                ptr: NonNull::dangling(),
                len,
                used: 0,
                cap: 0,
                heap: false,
                _owns: PhantomData,
            };
        }
        let (p, used, cap) = sys::acquire(layout);
        let Some(ptr) = NonNull::new(p.cast::<T>()) else {
            std::alloc::handle_alloc_error(layout);
        };
        grew(used);
        PageBuf {
            ptr,
            len,
            used,
            cap,
            heap: false,
            _owns: PhantomData,
        }
    }

    /// 同 [`PageBuf::zeroed`]，但内存从全局分配器要：给只用一会儿的临时缓冲（例如查找时解开的页），
    /// 不走池子，也不算进 [`page_buf_stats`]。缩小时整块留着。
    pub fn zeroed_heap(len: usize) -> PageBuf<T> {
        let layout = Layout::array::<T>(len).expect("PageBuf 太大");
        let ptr = if layout.size() == 0 {
            NonNull::dangling()
        } else {
            // SAFETY: 大小非零。
            let p = unsafe { std::alloc::alloc_zeroed(layout) };
            let Some(p) = NonNull::new(p.cast::<T>()) else {
                std::alloc::handle_alloc_error(layout);
            };
            p
        };
        PageBuf {
            ptr,
            len,
            used: 0,
            cap: layout.size(),
            heap: true,
            _owns: PhantomData,
        }
    }

    /// 缩到 `len` 个元素（不比现在长），尾部整页当场不再算 footprint。
    pub fn truncate(&mut self, len: usize) {
        if len >= self.len {
            return;
        }
        self.len = len;
        if self.cap == 0 || self.heap {
            return;
        }
        let keep = sys::keep(len * size_of::<T>(), self.used);
        if keep < self.used {
            // SAFETY: `[ptr + keep, ptr + used)` 是这块内存按页对齐的一段，`len` 以后的元素不再用。
            self.cap =
                unsafe { sys::release_tail(self.ptr.as_ptr().cast(), keep, self.used, self.cap) };
            shrank(self.used - keep);
            self.used = keep;
        }
    }

    /// 在用的字节数（按页取整以后）。
    pub fn used_bytes(&self) -> usize {
        self.used
    }
}

impl<T: ZeroBits> Deref for PageBuf<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        // SAFETY: `ptr` 指向至少 `len` 个已初始化（全 0 或写过）的 `T`，对齐；零长度时是 dangling。
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl<T: ZeroBits> DerefMut for PageBuf<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: 同 `deref`，而且是独占的。
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl<T: ZeroBits> Drop for PageBuf<T> {
    fn drop(&mut self) {
        if self.heap {
            if self.cap > 0 {
                // SAFETY: `zeroed_heap` 按 `cap` 字节、`T` 的对齐分配的，之后不再用。
                unsafe {
                    std::alloc::dealloc(
                        self.ptr.as_ptr().cast(),
                        Layout::from_size_align_unchecked(self.cap, align_of::<T>()),
                    )
                };
            }
        } else if self.cap > 0 {
            shrank(self.used);
            // SAFETY: 这块内存是 `sys::acquire` 给的，现在用着前 `used` 字节，之后不再用。
            unsafe {
                sys::release(
                    self.ptr.as_ptr().cast(),
                    self.used,
                    self.cap,
                    align_of::<T>(),
                )
            };
        }
    }
}

impl<T: ZeroBits + std::fmt::Debug> std::fmt::Debug for PageBuf<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// 在 `f` 里释放的 [`PageBuf`] 先留在当前线程，不标 REUSABLE，给 `f` 里后面新建的用（大小不同时只标多出来
/// 或用不到的那一段），`f` 结束时剩下的再标好放进池子，见模块文档。给 resize 用：旧页一边读完一边释放，新页一边写一边要。
/// 可以嵌套，最外层结束时放。只在 macOS 上起作用。
pub fn recycling<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(target_os = "macos")]
    let _scope = sys::Scope::enter();
    f()
}

#[cfg(target_os = "macos")]
mod sys {
    use std::alloc::Layout;
    use std::cell::RefCell;
    use std::sync::{Mutex, MutexGuard};

    use crate::pages;

    /// 留着复用的一块映射。前 `live` 字节没标 REUSABLE（还算 footprint），后面的标过。
    #[derive(Clone, Copy)]
    struct Map {
        addr: usize,
        cap: usize,
        live: usize,
    }

    /// 进程级的池子：里面的映射全部标过 REUSABLE（`live` 是 0），最早放进去的在前面。
    struct Pool {
        maps: Vec<Map>,
        bytes: usize,
    }

    static POOL: Mutex<Pool> = Mutex::new(Pool {
        maps: Vec::new(),
        bytes: 0,
    });

    fn pool() -> MutexGuard<'static, Pool> {
        // 持锁时只挪几个数，不会停在一半；真中毒了里面的数也是一致的。
        POOL.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `recycling` 期间释放、还没标的映射，只给当前线程。
    struct Spare {
        depth: usize,
        maps: Vec<Map>,
        /// `maps` 里没标的字节（`live` 的和），不超过 [`super::SPARE_LIMIT`]。
        bytes: usize,
        /// 这次 `recycling` 里要过的最大的字节数。
        need: usize,
    }

    thread_local! {
        static SPARE: RefCell<Spare> = const { RefCell::new(Spare { depth: 0, maps: Vec::new(), bytes: 0, need: 0 }) };
    }

    pub(super) struct Scope;

    impl Scope {
        pub(super) fn enter() -> Scope {
            SPARE.with_borrow_mut(|s| s.depth += 1);
            Scope
        }
    }

    impl Drop for Scope {
        fn drop(&mut self) {
            let maps = SPARE.with_borrow_mut(|s| {
                s.depth -= 1;
                if s.depth == 0 {
                    s.need = 0;
                    super::unspared(std::mem::take(&mut s.bytes));
                    std::mem::take(&mut s.maps)
                } else {
                    Vec::new()
                }
            });
            for m in maps {
                // SAFETY: 留着的映射是释放了的 `PageBuf` 的，没有别人用。
                unsafe { to_pool(m) };
            }
        }
    }

    pub(super) fn pooled() -> usize {
        pool().bytes
    }

    /// 容量够 `need` 的里面最小的；一样大时拿后放进去的，它的页更可能还在内存里。
    fn take_fit(maps: &mut Vec<Map>, need: usize) -> Option<Map> {
        let i = (0..maps.len())
            .filter(|&i| maps[i].cap >= need)
            .min_by_key(|&i| (maps[i].cap, std::cmp::Reverse(i)))?;
        Some(maps.remove(i))
    }

    /// 给 `layout` 一块内存，返回（地址, 在用的字节数, 映射的字节数）；失败时地址是空指针。先找
    /// `recycling` 里留着的，再找池子，都没有才新映射。
    pub(super) fn acquire(layout: Layout) -> (*mut u8, usize, usize) {
        assert!(layout.align() <= pages::size(), "PageBuf 的对齐超过一页");
        let Some(need) = pages::round(layout.size()) else {
            return (std::ptr::null_mut(), 0, 0);
        };
        let spare = SPARE
            .try_with(|s| {
                let mut s = s.borrow_mut();
                if s.depth > 0 {
                    s.need = s.need.max(need);
                }
                let m = take_fit(&mut s.maps, need)?;
                s.bytes -= m.live;
                super::unspared(m.live);
                Some(m)
            })
            .ok()
            .flatten();
        if spare.is_some() {
            super::RECYCLED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let hit = spare.or_else(|| {
            let mut pool = pool();
            let m = take_fit(&mut pool.maps, need)?;
            pool.bytes -= m.cap;
            super::POOL_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Some(m)
        });
        let Some(m) = hit else {
            super::MAPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return (pages::map(layout.size()), need, need);
        };
        let p = m.addr as *mut u8;
        if m.live < need {
            // SAFETY: `[p + live, p + need)` 是这块映射里标过的一段，没有别人用。标回来，重新算 footprint。
            let r = unsafe {
                libc::madvise(p.add(m.live).cast(), need - m.live, libc::MADV_FREE_REUSE)
            };
            debug_assert_eq!(r, 0, "MADV_FREE_REUSE 失败");
        } else {
            // SAFETY: `[p + need, p + live)` 这次用不到。
            unsafe { reusable(p.add(need), m.live - need) };
        }
        // 内容是上次用剩的，或者被系统收走以后的 0，一律清零。
        // SAFETY: `[p, p + need)` 是这块映射，可写，没有别人用。
        unsafe { std::ptr::write_bytes(p, 0, layout.size()) };
        (p, need, m.cap)
    }

    /// 缩到 `len` 字节时还要在用的字节数：按页向上取整。
    pub(super) fn keep(len: usize, used: usize) -> usize {
        pages::round(len).unwrap_or(used).min(used)
    }

    /// 把 `[ptr + keep, ptr + used)` 标成 REUSABLE，返回映射的字节数（不变）。
    ///
    /// # Safety
    /// `[ptr, ptr + cap)` 是 `acquire` 给的映射，`keep` 按页对齐，`[ptr + keep, ..)` 不再用。
    pub(super) unsafe fn release_tail(ptr: *mut u8, keep: usize, used: usize, cap: usize) -> usize {
        // SAFETY: 调用方保证。
        unsafe { reusable(ptr.add(keep), used - keep) };
        cap
    }

    /// 在 `recycling` 里、留着的没超过 [`super::SPARE_LIMIT`] 时先留在当前线程、不标，给后面新建的用；
    /// 否则标成 REUSABLE 放进池子。
    ///
    /// # Safety
    /// `[ptr, ptr + cap)` 是 `acquire` 给的映射，之后不再用。
    pub(super) unsafe fn release(ptr: *mut u8, used: usize, cap: usize, _align: usize) {
        let m = Map {
            addr: ptr as usize,
            cap,
            live: used,
        };
        let kept = SPARE
            .try_with(|s| {
                let mut s = s.borrow_mut();
                if s.depth == 0 {
                    return false;
                }
                if s.bytes + m.live > super::SPARE_LIMIT {
                    if m.cap >= s.need {
                        return false;
                    }
                    // SAFETY: 调用方保证。
                    unsafe { pages::unmap(ptr, cap) };
                    super::UNMAPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    return true;
                }
                s.maps.push(m);
                s.bytes += m.live;
                super::spared(m.live);
                true
            })
            .unwrap_or(false);
        if !kept {
            // SAFETY: 调用方保证。
            unsafe { to_pool(m) };
        }
    }

    /// 标成 REUSABLE 放进池子；池子超过上限时还掉最早放进去的。比上限还大的直接还掉。
    ///
    /// # Safety
    /// `m` 是 `acquire` 给的映射，之后不再用。
    unsafe fn to_pool(m: Map) {
        let p = m.addr as *mut u8;
        if m.cap > super::POOL_LIMIT {
            // SAFETY: 调用方保证。
            unsafe { pages::unmap(p, m.cap) };
            return;
        }
        // SAFETY: 调用方保证。
        unsafe { reusable(p, m.live) };
        let mut evicted = Vec::new();
        {
            let mut pool = pool();
            pool.maps.push(Map { live: 0, ..m });
            pool.bytes += m.cap;
            while pool.bytes > super::POOL_LIMIT {
                let old = pool.maps.remove(0);
                pool.bytes -= old.cap;
                evicted.push(old);
            }
        }
        for old in evicted {
            // SAFETY: 从池子里拿出来的映射没有别人用。
            unsafe { pages::unmap(old.addr as *mut u8, old.cap) };
        }
    }

    /// # Safety
    /// `[ptr, ptr + len)` 是 `acquire` 给的映射里按页对齐的一段，不再用。
    unsafe fn reusable(ptr: *mut u8, len: usize) {
        if len == 0 {
            return;
        }
        // SAFETY: 调用方保证。
        let r = unsafe { libc::madvise(ptr.cast(), len, libc::MADV_FREE_REUSABLE) };
        debug_assert_eq!(r, 0, "MADV_FREE_REUSABLE 失败");
    }

    /// 测试用：把池子里的全部还掉。
    #[cfg(test)]
    pub(super) fn drain_pool() {
        let maps = {
            let mut pool = pool();
            pool.bytes = 0;
            std::mem::take(&mut pool.maps)
        };
        for m in maps {
            // SAFETY: 从池子里拿出来的映射没有别人用。
            unsafe { pages::unmap(m.addr as *mut u8, m.cap) };
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod sys {
    use std::alloc::Layout;

    use crate::pages;

    pub(super) fn pooled() -> usize {
        0
    }

    pub(super) fn acquire(layout: Layout) -> (*mut u8, usize, usize) {
        assert!(layout.align() <= pages::size(), "PageBuf 的对齐超过一页");
        let bytes = pages::round(layout.size()).unwrap_or(0);
        super::MAPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        (pages::map(layout.size()), bytes, bytes)
    }

    pub(super) fn keep(len: usize, used: usize) -> usize {
        pages::round(len).unwrap_or(used).min(used)
    }

    /// 尾部还掉，返回剩下的映射字节数。
    ///
    /// # Safety
    /// `[ptr, ptr + cap)` 是 `acquire` 给的映射，`keep` 按页对齐，`[ptr + keep, ..)` 不再用。
    pub(super) unsafe fn release_tail(
        ptr: *mut u8,
        keep: usize,
        _used: usize,
        cap: usize,
    ) -> usize {
        // SAFETY: 调用方保证。
        unsafe { pages::unmap(ptr.add(keep), cap - keep) };
        keep
    }

    /// # Safety
    /// `[ptr, ptr + cap)` 是 `acquire` 给的映射，之后不再用。
    pub(super) unsafe fn release(ptr: *mut u8, _used: usize, cap: usize, _align: usize) {
        // SAFETY: 调用方保证。
        unsafe { pages::unmap(ptr, cap) };
    }
}

#[cfg(not(unix))]
mod sys {
    use std::alloc::Layout;

    pub(super) fn pooled() -> usize {
        0
    }

    pub(super) fn acquire(layout: Layout) -> (*mut u8, usize, usize) {
        super::MAPPED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // SAFETY: 大小非零（调用方先排除了 0）。
        let p = unsafe { std::alloc::alloc_zeroed(layout) };
        (p, layout.size(), layout.size())
    }

    /// 不按页还：分配器的块不能只还一截，缩的时候整块留着。
    pub(super) fn keep(_: usize, used: usize) -> usize {
        used
    }

    pub(super) unsafe fn release_tail(_: *mut u8, _: usize, _: usize, cap: usize) -> usize {
        cap
    }

    /// # Safety
    /// `ptr` 是 `acquire` 按 `cap` 字节、`align` 对齐分配的，之后不再用。
    pub(super) unsafe fn release(ptr: *mut u8, _used: usize, cap: usize, align: usize) {
        // SAFETY: 调用方保证，分配时用的就是这个 layout。
        unsafe { std::alloc::dealloc(ptr, Layout::from_size_align_unchecked(cap, align)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_zeroed_and_keeps_what_is_written() {
        let _serial = crate::test_serial();
        for len in [1usize, 7, 4096, 60_000, 60_001] {
            let mut b = PageBuf::<u64>::zeroed(len);
            assert_eq!(b.len(), len);
            assert!(b.iter().all(|&x| x == 0), "{len}");
            for (i, x) in b.iter_mut().enumerate() {
                *x = i as u64 * 3 + 1;
            }
            assert!(b.iter().enumerate().all(|(i, &x)| x == i as u64 * 3 + 1));
        }
    }

    /// `zeroed_heap`：全 0、写了留着，缩小以后前面的不变；不算进统计，也不进池子。
    #[test]
    fn heap_buffers_stay_out_of_the_stats() {
        let _serial = crate::test_serial();
        let before = page_buf_stats();
        for len in [0usize, 1, 60_000] {
            let mut b = PageBuf::<u64>::zeroed_heap(len);
            assert_eq!(b.len(), len);
            assert!(b.iter().all(|&x| x == 0), "{len}");
            b.fill(5);
            b.truncate(len / 2);
            assert_eq!(b.len(), len / 2);
            assert!(b.iter().all(|&x| x == 5));
            assert_eq!(page_buf_stats().in_use, before.in_use);
        }
        assert_eq!(page_buf_stats().pooled, before.pooled);
    }

    #[test]
    fn empty_buffers_use_nothing() {
        let _serial = crate::test_serial();
        let b = PageBuf::<u64>::zeroed(0);
        assert!(b.is_empty());
        assert_eq!(b.used_bytes(), 0);
        let mut b = PageBuf::<u64>::zeroed(100);
        b.truncate(0);
        assert!(b.is_empty());
        #[cfg(unix)]
        assert_eq!(b.used_bytes(), 0);
    }

    /// `recycling` 里释放的比后面要的都小、一块也用不上时（400×120 的历史页拷成了大小正好的页，reflow
    /// 写的是整页），留着没标的不超过 [`SPARE_LIMIT`]：`PageBuf` 占的 footprint 不会多出一整份
    /// scrollback。照 reflow 的顺序：释放一块旧的，要一块新的。
    #[cfg(target_os = "macos")]
    #[test]
    fn unusable_spare_stays_under_the_limit() {
        let _serial = crate::test_serial();
        // 135 行和 248 行，各 400 列。40 块小的约 16 MiB，是上限的 4 倍。
        let (small, big, n) = (135 * 400, 248 * 400, 40);
        let mut old: Vec<PageBuf<u64>> = (0..n).map(|_| PageBuf::zeroed(small)).collect();
        for b in &mut old {
            b.fill(1);
        }
        let others = page_buf_stats().in_use - n * old[0].used_bytes();
        reset_page_buf_peak();
        let mut new = Vec::with_capacity(n);
        recycling(|| {
            for b in old.drain(..) {
                drop(b);
                assert!(page_buf_stats().spare > 0, "释放的没有留着");
                new.push(PageBuf::<u64>::zeroed(big));
                assert!(page_buf_stats().spare <= SPARE_LIMIT, "留着的超过上限");
            }
        });
        let s = page_buf_stats();
        assert_eq!(s.spare, 0, "recycling 结束以后还留着");
        // 最后一块要到的时候在用的最多：峰值至少是这么多，留着的另算。
        assert!(s.resident_peak >= others + n * new[0].used_bytes());
        let bound = others + n * new[0].used_bytes() + SPARE_LIMIT;
        assert!(
            s.resident_peak <= bound,
            "峰值 {} 字节，允许 {bound}",
            s.resident_peak
        );
    }

    /// macOS：`recycling` 里留不下的，比这次要过的最大一块还小时当场还掉，不标、不进池子（进了池子会把
    /// 早先放进去的大块挤出去）；够大的照样放进池子，给后面要的页用。要过的大小每次 `recycling` 重新算。
    #[cfg(target_os = "macos")]
    #[test]
    fn overflow_is_unmapped_only_when_too_small_for_this_resize() {
        let _serial = crate::test_serial();
        sys::drain_pool();
        // 照 reflow 的顺序：释放一块旧的，要一块新的。旧的（135 行）比新的（248 行）小，一块也用不上。
        let (small, big, n) = (135 * 400, 248 * 400, 40);
        let old: Vec<PageBuf<u64>> = (0..n).map(|_| PageBuf::zeroed(small)).collect();
        let cap = old[0].used_bytes();
        let before = page_buf_stats();
        let mut new = Vec::with_capacity(n);
        recycling(|| {
            for b in old {
                drop(b);
                new.push(PageBuf::<u64>::zeroed(big));
            }
        });
        let s = page_buf_stats();
        // 结束时放进池子的只有留着的那几块，其余当场还掉了。
        let kept = s.pooled / cap;
        assert_eq!(s.pooled, kept * cap);
        assert!(kept > 0 && kept * cap <= SPARE_LIMIT, "留了 {kept} 块");
        assert_eq!(s.unmapped - before.unmapped, n - kept, "留不下的没有还掉");
        assert_eq!(s.pool_hits, before.pool_hits);
        drop(new);
        sys::drain_pool();

        // 先要过一块，之后释放的映射都一样大（在用的只有小的那么多：历史页从池子里拿了大的映射）：
        // 留不下的放进池子，一块也不还。
        let bufs: Vec<PageBuf<u64>> = (0..n)
            .map(|_| {
                let mut b = PageBuf::zeroed(big);
                b.truncate(small);
                b
            })
            .collect();
        let before = page_buf_stats();
        recycling(|| {
            drop(PageBuf::<u64>::zeroed(big));
            drop(bufs);
        });
        let s = page_buf_stats();
        assert_eq!(s.unmapped, before.unmapped, "够大的也还掉了");
        assert_eq!(s.pooled, (n + 1) * new_cap(big));
        sys::drain_pool();

        // 新的一次 recycling 没要过：留不下的照样放进池子，不按上一次要过的大小还掉。
        let bufs: Vec<PageBuf<u64>> = (0..n).map(|_| PageBuf::zeroed(small)).collect();
        let before = page_buf_stats();
        recycling(|| drop(bufs));
        let s = page_buf_stats();
        assert_eq!(s.unmapped, before.unmapped, "用了上一次要过的大小");
        assert_eq!(s.pooled, n * cap);
        sys::drain_pool();
    }

    /// `len` 个 `u64` 的映射有多大（按页取整）。
    #[cfg(target_os = "macos")]
    fn new_cap(len: usize) -> usize {
        crate::pages::round(len * size_of::<u64>()).unwrap()
    }

    /// 缩的时候尾部整页不再在用，留下的内容不变；再缩到更长什么也不做。
    #[cfg(unix)]
    #[test]
    fn truncate_releases_whole_tail_pages() {
        let _serial = crate::test_serial();
        let page = crate::pages::size();
        let per = page / size_of::<u64>();
        let mut b = PageBuf::<u64>::zeroed(per * 8);
        for (i, x) in b.iter_mut().enumerate() {
            *x = i as u64;
        }
        // 留 2 页多一个元素：第 3 页还要用。
        b.truncate(per * 2 + 1);
        assert_eq!(b.len(), per * 2 + 1);
        assert_eq!(b.used_bytes(), page * 3);
        assert!(b.iter().enumerate().all(|(i, &x)| x == i as u64));
        b.truncate(per * 4);
        assert_eq!(b.len(), per * 2 + 1);
    }

    /// `PageBufStats` 跟着新建、缩小、释放走；放进池子的不算在用，算进 `pooled`。
    #[cfg(unix)]
    #[test]
    fn stats_follow_the_buffers() {
        let _serial = crate::test_serial();
        #[cfg(target_os = "macos")]
        sys::drain_pool();
        let page = crate::pages::size();
        let per = page / size_of::<u64>();
        let base = page_buf_stats();
        reset_page_buf_peak();
        let mut b = PageBuf::<u64>::zeroed(per * 8);
        assert_eq!(page_buf_stats().in_use, base.in_use + page * 8);
        b.truncate(per * 3);
        assert_eq!(page_buf_stats().in_use, base.in_use + page * 3);
        assert_eq!(page_buf_stats().peak, base.in_use + page * 8, "峰值");
        drop(b);
        let s = page_buf_stats();
        assert_eq!(s.in_use, base.in_use);
        #[cfg(target_os = "macos")]
        assert_eq!(s.pooled, page * 8, "缩过的映射整块放进池子");
    }

    /// macOS：释放的映射放进池子，再新建时复用。容量够的里面拿最小的，内容清零，只用前面一段。
    #[cfg(target_os = "macos")]
    #[test]
    fn pool_reuses_the_smallest_fit_zeroed() {
        let _serial = crate::test_serial();
        sys::drain_pool();
        let page = crate::pages::size();
        let per = page / size_of::<u64>();
        let mut big = PageBuf::<u64>::zeroed(per * 8);
        let mut mid = PageBuf::<u64>::zeroed(per * 4);
        big.fill(7);
        mid.fill(7);
        let (pb, pm) = (big.as_ptr(), mid.as_ptr());
        drop(big);
        drop(mid);
        assert_eq!(page_buf_stats().pooled, page * 12);
        // 要 3 页：4 页的那块放得下，也最小。在用的按要的 3 页算，不按整块。
        let in_use = page_buf_stats().in_use;
        let b = PageBuf::<u64>::zeroed(per * 3 - 1);
        assert_eq!(b.as_ptr(), pm, "没有复用最小的那块");
        assert!(b.iter().all(|&x| x == 0), "复用的没有清零");
        assert_eq!(b.used_bytes(), page * 3);
        assert_eq!(page_buf_stats().in_use, in_use + page * 3);
        // 要 5 页：只有 8 页的那块放得下，前 5 页清零，后面不碰。
        let c = PageBuf::<u64>::zeroed(per * 5);
        assert_eq!(c.as_ptr(), pb);
        assert!(c.iter().all(|&x| x == 0));
        assert_eq!(c.used_bytes(), page * 5);
        assert_eq!(page_buf_stats().pooled, 0);
        // 池子空了就新映射。
        let d = PageBuf::<u64>::zeroed(per);
        assert!(d.as_ptr() != pb && d.as_ptr() != pm);
        drop((b, c, d));
        // 用 5 页的那块放回去时还是整块 8 页。
        assert_eq!(page_buf_stats().pooled, page * (4 + 8 + 1));
        sys::drain_pool();
    }

    /// macOS：新映射、从池子拿、拿 `recycling` 里留着的，各记各的。
    #[cfg(target_os = "macos")]
    #[test]
    fn counters_tell_where_each_buffer_came_from() {
        let _serial = crate::test_serial();
        sys::drain_pool();
        let page = crate::pages::size();
        let s0 = page_buf_stats();
        let a = PageBuf::<u8>::zeroed(page * 4);
        let s1 = page_buf_stats();
        assert_eq!((s1.mapped, s1.pool_hits), (s0.mapped + 1, s0.pool_hits));
        drop(a);
        let b = PageBuf::<u8>::zeroed(page * 2);
        let s2 = page_buf_stats();
        assert_eq!((s2.mapped, s2.pool_hits), (s1.mapped, s1.pool_hits + 1));
        recycling(|| {
            drop(b);
            drop(PageBuf::<u8>::zeroed(page * 3));
        });
        let s3 = page_buf_stats();
        assert_eq!(
            (s3.mapped, s3.pool_hits, s3.recycled),
            (s2.mapped, s2.pool_hits, s2.recycled + 1)
        );
        sys::drain_pool();
    }

    /// macOS：一样大的拿后放进去的。
    #[cfg(target_os = "macos")]
    #[test]
    fn pool_takes_the_latest_of_equal_fits() {
        let _serial = crate::test_serial();
        sys::drain_pool();
        let page = crate::pages::size();
        let (a, b) = (
            PageBuf::<u8>::zeroed(page * 2),
            PageBuf::<u8>::zeroed(page * 2),
        );
        let pb = b.as_ptr();
        drop(a);
        drop(b);
        let c = PageBuf::<u8>::zeroed(page);
        assert_eq!(c.as_ptr(), pb, "拿了先放进去的");
        drop(c);
        sys::drain_pool();
    }

    /// macOS：`recycling` 里 panic 了，留着的照样放进池子，之后释放的也照常进池子（嵌套深度回到 0）。
    #[cfg(target_os = "macos")]
    #[test]
    fn recycling_survives_a_panic() {
        let _serial = crate::test_serial();
        sys::drain_pool();
        let page = crate::pages::size();
        let r = std::panic::catch_unwind(|| {
            recycling(|| {
                recycling(|| drop(PageBuf::<u8>::zeroed(page * 3)));
                panic!("resize 里出错");
            })
        });
        assert!(r.is_err());
        assert_eq!(
            page_buf_stats().pooled,
            page * 3,
            "panic 时留着的没有放进池子"
        );
        drop(PageBuf::<u8>::zeroed(page * 5));
        assert_eq!(
            page_buf_stats().pooled,
            page * 8,
            "panic 以后释放的还留在线程里"
        );
        sys::drain_pool();
    }

    /// macOS：`recycling` 里释放的先不进池子，给后面新建的用（清零）；嵌套时只在最外层结束时把剩下的
    /// 放进池子，放进去的是整块映射。
    #[cfg(target_os = "macos")]
    #[test]
    fn recycling_reuses_before_pooling() {
        let _serial = crate::test_serial();
        sys::drain_pool();
        let page = crate::pages::size();
        let per = page / size_of::<u64>();
        let recycled = page_buf_stats().recycled;
        recycling(|| {
            let mut a = PageBuf::<u64>::zeroed(per * 8);
            a.fill(7);
            let pa = a.as_ptr();
            recycling(|| drop(a));
            assert_eq!(page_buf_stats().pooled, 0, "里层结束时放进了池子");
            let mut b = PageBuf::<u64>::zeroed(per * 3);
            assert_eq!(b.as_ptr(), pa, "没有复用");
            assert!(b.iter().all(|&x| x == 0), "复用的没有清零");
            assert_eq!(b.used_bytes(), page * 3);
            b.fill(7);
            drop(b);
            let c = PageBuf::<u64>::zeroed(per * 5);
            assert_eq!(c.as_ptr(), pa);
            assert!(c.iter().all(|&x| x == 0), "标回来的部分没有清零");
            drop(c);
            assert_eq!(page_buf_stats().pooled, 0);
        });
        assert_eq!(page_buf_stats().recycled, recycled + 2);
        assert_eq!(page_buf_stats().pooled, page * 8, "结束时没有放进池子");
        sys::drain_pool();
    }

    /// macOS：池子超过上限时还掉最早放进去的，留下的不超过上限；比上限还大的不进池子。
    #[cfg(target_os = "macos")]
    #[test]
    fn pool_returns_the_oldest_over_the_limit() {
        let _serial = crate::test_serial();
        sys::drain_pool();
        let each = 4 << 20;
        let bufs: Vec<PageBuf<u8>> = (0..POOL_LIMIT / each + 2)
            .map(|_| PageBuf::zeroed(each))
            .collect();
        let ptrs: Vec<*const u8> = bufs.iter().map(|b| b.as_ptr()).collect();
        drop(bufs);
        assert_eq!(page_buf_stats().pooled, POOL_LIMIT);
        assert!(!mapped_at(ptrs[0], each), "最早的还映射着");
        assert!(!mapped_at(ptrs[1], each));
        assert!(mapped_at(ptrs[2], each));
        assert!(mapped_at(*ptrs.last().unwrap(), each));
        let huge = PageBuf::<u8>::zeroed(POOL_LIMIT + 1);
        let p = huge.as_ptr();
        drop(huge);
        assert!(!mapped_at(p, POOL_LIMIT));
        assert_eq!(page_buf_stats().pooled, POOL_LIMIT);
        sys::drain_pool();
    }

    /// macOS：一块大的放进满的池子时，最早的几块一直还到不超过上限为止。
    #[cfg(target_os = "macos")]
    #[test]
    fn pool_returns_as_many_as_needed() {
        let _serial = crate::test_serial();
        sys::drain_pool();
        let each = 4 << 20;
        let bufs: Vec<PageBuf<u8>> = (0..POOL_LIMIT / each)
            .map(|_| PageBuf::zeroed(each))
            .collect();
        let ptrs: Vec<*const u8> = bufs.iter().map(|b| b.as_ptr()).collect();
        drop(bufs);
        assert_eq!(page_buf_stats().pooled, POOL_LIMIT);
        drop(PageBuf::<u8>::zeroed(each * 3));
        assert_eq!(page_buf_stats().pooled, POOL_LIMIT, "池子超过了上限");
        assert!(ptrs[..3].iter().all(|&p| !mapped_at(p, each)));
        assert!(mapped_at(ptrs[3], each));
        sys::drain_pool();
    }

    /// 别的 Unix：释放时当场 `munmap`。
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn drop_unmaps_on_the_spot() {
        let _serial = crate::test_serial();
        let b = PageBuf::<u64>::zeroed(60_000);
        let (p, bytes) = (b.as_ptr().cast::<u8>(), b.used_bytes());
        assert!(mapped_at(p, bytes));
        drop(b);
        assert!(!mapped_at(p, bytes));
    }

    /// 这一段地址还映射着没有。
    #[cfg(unix)]
    fn mapped_at(p: *const u8, len: usize) -> bool {
        // SAFETY: msync 只查这段地址，没映射时返回 ENOMEM。
        unsafe { libc::msync(p.cast_mut().cast(), len, libc::MS_ASYNC) == 0 }
    }
}
