//! 全局分配器：2 MiB 以上的块直接向系统要页（`mmap`），释放时还给系统（`munmap`）；其余交给 std 的
//! `System`（系统 malloc）。kelp-app 和 kelp-ffi 各声明一次 `#[global_allocator]`。
//!
//! 为什么（macOS 27.0.1；实测数字见 `docs/design/kelp-alloc.md`）：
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
//! malloc 放进缓存，µs 级）。`realloc` 缩小时原地还掉尾部的页；变大时先在原映射后面接着要页，后面被占了
//! 才搬到新的映射再拷一遍。以后可以用 `mach_vm_remap` 搬页表代替拷贝（Linux 上是 `mremap`），或者把
//! `munmap` 挪到后台线程。
//!
//! 只在 Unix 上走 `mmap`；别的平台全部交给 `System`。

use std::alloc::{GlobalAlloc, Layout, System};

/// 从这么大起直接向系统要页：xzone 从这里起按 huge chunk 处理、放进上面说的缓存。
pub const BIG: usize = 2 << 20;

/// 见模块文档。
pub struct BigAlloc;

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
            unsafe { pages::unmap(ptr, layout.size()) }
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
                        // 缩小：原地还掉尾部的页。
                        // SAFETY: `[ptr + n, ptr + old_len)` 是这块映射的尾部，按页对齐，调用方不再用它。
                        unsafe { pages::unmap(ptr.add(n), layout.size() - n) };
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
        let page = pages::size();
        let l = layout(3 * BIG, 8);
        // SAFETY: 同上。
        unsafe {
            let p = BigAlloc.alloc(l);
            fill(p, 3 * BIG, 3);
            assert_eq!(BigAlloc.realloc(p, l, 3 * BIG - 1), p, "同样多页");
            let q = BigAlloc.realloc(p, layout(3 * BIG - 1, 8), 2 * BIG + 1);
            assert_eq!(q, p, "缩小原地");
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

    /// 大块后面的地址空着时，`realloc` 变大原地接上，不搬。先映射两倍再还掉后一半，腾出紧挨着的空位；
    /// 别的测试线程可能在这之间占走它，所以试几次，有一次原地就算过。
    #[cfg(unix)]
    #[test]
    fn big_realloc_grows_in_place_when_the_pages_after_are_free() {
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

    /// 对齐不超过一页的大块自己映射，地址按页对齐；超过一页的交给 System，跨过分界线 realloc 也一直在
    /// System 那边。
    #[test]
    fn alignment_beyond_a_page_goes_to_the_system() {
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
