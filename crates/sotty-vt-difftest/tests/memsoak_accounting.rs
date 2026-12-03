//! `memory_stats` 的账和真实分配对得上（`docs/design/sotty-vt-memsoak.md` §3）：全局分配器换成数字节的，
//! 照 L1 的用法灌一阵以后 drop 终端，释放的字节就是终端占的。格子数组不经过全局分配器（sotty-alloc 的
//! `PageBuf`），这部分看 `page_buf_stats().in_use` 少了多少（按页取整，和账目同一口径）。这个文件只能有
//! 一个测试：别的测试线程的分配也会记进同一个计数。

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use sotty_alloc::page_buf_stats;
use sotty_core::{
    GridSize, Identity, Palette, RenderSnapshot, TermConfig, TermEvent, TerminalCore,
};
use sotty_vt::Terminal;
use sotty_vt_difftest::agent_load::{AgentLoad, Rates};

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);

// SAFETY: 原样转给 System，只多记一下字节数。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: 调用方保证的条件原样转给 System。
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            LIVE.fetch_add(l.size() as isize, Relaxed);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        // SAFETY: 同 `alloc`。
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            LIVE.fetch_add(l.size() as isize, Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: `p` 是 System 按这个 `l` 分配的。
        unsafe { System.dealloc(p, l) };
        LIVE.fetch_sub(l.size() as isize, Relaxed);
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        // SAFETY: 同 `dealloc`，新大小由调用方保证。
        let q = unsafe { System.realloc(p, l, n) };
        if !q.is_null() {
            LIVE.fetch_add(n as isize - l.size() as isize, Relaxed);
        }
        q
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

fn size(cols: u16) -> GridSize {
    GridSize {
        cols,
        rows: 40,
        cell_width_px: 8,
        cell_height_px: 16,
    }
}

/// 超链接表回收过几轮、页进出过 pool、改过列数、清过屏以后，账目和终端真实占的字节差不到 1%（实测 -0.03%）。账少算了，
/// L1 的上限就形同虚设（复查员 ac7 的探针：超链接表的哈希表删过项以后 `capacity()` 变小，账上只剩
/// 实际的六成）。
#[test]
fn memory_stats_matches_allocations() {
    let scrollback = 1 << 20;
    let mut term = Terminal::new(TermConfig {
        size: size(120),
        scrollback_bytes: scrollback,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    });
    let rates = Rates {
        frames_per_sec: 10.0,
        content_percent: 100,
        content_bytes: 1500,
        burst_permille: 0,
        link_percent: 25,
    };
    let mut load = AgentLoad::new(1, 120, rates);
    let mut snap = RenderSnapshot::default();
    let (mut replies, mut events) = (Vec::new(), Vec::<TermEvent>::new());
    let mut now = Instant::now();
    let (mut fed, mut tick, mut links) = (0, 0u64, 0);
    loop {
        tick += 1;
        now += Duration::from_millis(100);
        let bytes = load.tick();
        fed += bytes.len();
        term.advance(bytes, now);
        term.take_replies(&mut replies);
        term.drain_events(&mut events);
        replies.clear();
        events.clear();
        term.snapshot(&mut snap);
        if tick.is_multiple_of(2000) {
            let cols = 80 + (tick / 2000 * 37 % 121) as u16;
            term.resize(size(cols));
            load.set_cols(cols);
        }
        // 清屏和 ED 3 让页成批回到 pool 或还给系统。
        if tick.is_multiple_of(7001) {
            term.clear_to_start();
            load.forget_status();
        }
        if tick.is_multiple_of(11003) {
            term.advance(b"\x1b[3J", now);
        }
        // 停在超链接表刚回收完的时候：这时表里删掉的项最多，账最容易算错。
        let now_links = term.memory_stats().links;
        if fed >= 35 * scrollback && now_links < links {
            break;
        }
        links = now_links;
    }
    let stats = term.memory_stats();
    let (heap, bufs) = (LIVE.load(Relaxed), page_buf_stats().in_use);
    drop(term);
    let owned = (heap - LIVE.load(Relaxed)) as f64 + (bufs - page_buf_stats().in_use) as f64;
    let total = stats.total() as f64;
    eprintln!(
        "终端占 {owned} 字节，账上 {total}，差 {:+.2}%：{stats:?}",
        (total / owned - 1.0) * 100.0
    );
    assert!(
        (total / owned - 1.0).abs() < 0.01,
        "账上 {total}，实际 {owned}"
    );
}
