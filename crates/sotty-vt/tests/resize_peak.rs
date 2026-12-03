//! 改列数时的峰值内存。
//!
//! - 额外分配：用计数分配器量 resize 期间多分配了多少。变宽时每个旧行都变成一整行新宽度，写出来的字节
//!   可以是上限的几十倍（复查实测 10×24 → 400 列是 30 倍）。reflow 写的过程中一超过上限就丢掉最老的
//!   输出页，所以 resize 期间额外分配的不超过上限加几页。源页是逐页读完就释放的。
//! - 格子数组占的 footprint：resize 期间释放的格子数组先留着不标（`sotty_alloc::recycling`），给后面新建
//!   的页用，留着的也算 footprint。历史页拷成了大小正好的页、reflow 写的是整页时，留着的一块也用不上，
//!   全留着的话峰值是 scrollback 的 2 倍；所以留着的有上限（`sotty_alloc::SPARE_LIMIT`）。
//!
//! 单独一个测试二进制：分配计数是进程级的，别的测试会干扰，这里的测试拿同一把锁轮流跑。

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use sotty_vt::Terminal;

struct Counting;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: 只在 System 的分配前后记账，不改分配本身。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: 原样转给 System。
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = CURRENT.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: 原样转给 System。
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            let now = CURRENT.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: 原样转给 System。
        unsafe { System.dealloc(ptr, layout) };
        CURRENT.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: 原样转给 System。
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            if new_size >= layout.size() {
                let grow = new_size - layout.size();
                let now = CURRENT.fetch_add(grow, Ordering::Relaxed) + grow;
                PEAK.fetch_max(now, Ordering::Relaxed);
            } else {
                CURRENT.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        p
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// 计数是进程级的，测试轮流跑。
static SERIAL: Mutex<()> = Mutex::new(());

fn terminal(cols: u16, rows: u16, scrollback_bytes: usize) -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(3600),
    })
}

fn resize(t: &mut Terminal, cols: u16, rows: u16) {
    t.resize(GridSize {
        cols,
        rows,
        cell_width_px: 8,
        cell_height_px: 16,
    });
}

/// 写满 scrollback 以后从 `from` 列改到 `to` 列，返回 resize 期间比 resize 之前多分配的峰值字节数。
/// 格子数组（`PageBuf`）不经过全局分配器，单独记账：两边的峰值相加，比真实的峰值只多不少。
fn extra_peak(from: u16, rows: u16, to: u16, limit: usize) -> usize {
    let mut t = terminal(from, rows, limit);
    // 短行：变宽时每行都变成一整行新宽度。写到上限的好几倍，保证 scrollback 是满的。
    let line = b"0123456\r\n";
    let n = 4 * limit / (from as usize * 8);
    let mut input = Vec::with_capacity(n * line.len());
    for _ in 0..n {
        input.extend_from_slice(line);
    }
    t.advance(&input, Instant::now());
    drop(input);
    let heap = CURRENT.load(Ordering::Relaxed);
    PEAK.store(heap, Ordering::Relaxed);
    sotty_alloc::reset_page_buf_peak();
    let before = heap + sotty_alloc::page_buf_stats().in_use;
    resize(&mut t, to, rows);
    PEAK.load(Ordering::Relaxed) + sotty_alloc::page_buf_stats().peak - before
}

#[test]
fn widening_peak_stays_near_the_limit() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let limit = 4 << 20;
    for (from, rows, to) in [(10, 24, 400), (120, 40, 400)] {
        let extra = extra_peak(from, rows, to, limit);
        // 一页约 480 KB（60000 格 × 8 字节）。写的过程中最多比上限多出活动区所在的几页。
        let bound = limit + 4 * 60_000 * 8;
        assert!(
            extra <= bound,
            "{from}x{rows} → {to} 列：resize 期间多分配了 {extra} 字节，上限 {limit}，允许 {bound}"
        );
    }
}

/// 400×120、默认上限 50 MiB 写满以后改一次列数：格子数组占的 footprint（在用的加上留着没标的）不超过
/// resize 之前的 1.2 倍。不设上限时是 2 倍：400×120 的历史页拷成了大小正好的页，比 reflow 写的整页小。
#[test]
fn resident_peak_stays_near_the_scrollback() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let limit = 50 << 20;
    let mut t = terminal(400, 120, limit);
    let line = b"0123456\r\n";
    let n = 2 * limit / (400 * 8);
    let mut input = Vec::with_capacity(n * line.len());
    for _ in 0..n {
        input.extend_from_slice(line);
    }
    t.advance(&input, Instant::now());
    drop(input);
    sotty_alloc::reset_page_buf_peak();
    let before = sotty_alloc::page_buf_stats().in_use;
    resize(&mut t, 399, 120);
    let peak = sotty_alloc::page_buf_stats().resident_peak;
    assert!(
        peak <= before + before / 5,
        "resize 之前格子数组 {before} 字节，resize 期间最多 {peak} 字节"
    );
}
