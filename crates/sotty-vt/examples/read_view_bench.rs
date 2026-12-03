//! 独立读取的内核同步耗时和分配次数；不包含宿主锁等待、网络或渲染。
//! 拿两个共享检查槽、loadavg < 8 后运行 release；至少三轮，不能把单轮当结论。

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, RenderSnapshot, TermConfig, TerminalCore};
use sotty_vt::{Terminal, ViewRead, ViewRequest, ViewStart};

struct CountingAllocator;
static COUNT: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

// 只在此测量程序中计数，产品内核不插桩。所有操作原样交给 System。
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNT.load(Relaxed) {
            ALLOCS.fetch_add(1, Relaxed);
            BYTES.fetch_add(layout.size() as u64, Relaxed);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if COUNT.load(Relaxed) {
            ALLOCS.fetch_add(1, Relaxed);
            BYTES.fetch_add(layout.size() as u64, Relaxed);
        }
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNT.load(Relaxed) {
            ALLOCS.fetch_add(1, Relaxed);
            BYTES.fetch_add(new_size as u64, Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn terminal(cols: u16, rows: u16) -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: 20_000_000,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    })
}

fn count(f: impl FnOnce()) -> (u64, u64) {
    ALLOCS.store(0, Relaxed);
    BYTES.store(0, Relaxed);
    COUNT.store(true, Relaxed);
    f();
    COUNT.store(false, Relaxed);
    (ALLOCS.load(Relaxed), BYTES.load(Relaxed))
}

fn measure(label: &str, mut f: impl FnMut()) {
    for _ in 0..50 {
        f();
    }
    let mut samples = Vec::with_capacity(1000);
    for _ in 0..1000 {
        let start = Instant::now();
        f();
        samples.push(start.elapsed().as_nanos());
    }
    samples.sort_unstable();
    let (allocs, bytes) = count(|| {
        for _ in 0..100 {
            f();
        }
    });
    println!(
        "{label}: p50_ns={} p99_ns={} allocations_per_read={:.2} allocated_bytes_per_read={:.2}",
        samples[500],
        samples[990],
        allocs as f64 / 100.0,
        bytes as f64 / 100.0
    );
}

fn main() {
    let now = Instant::now();
    let reverse = std::env::args().nth(1).as_deref() == Some("reverse");
    for (cols, rows) in [(120, 40), (400, 120)] {
        println!("size={cols}x{rows}");
        let mut t = terminal(cols, rows);
        let line = "styled 中文 e\u{301} 👩‍💻 ".repeat(cols as usize / 12);
        for _ in 0..rows {
            t.advance(format!("\x1b[32m{line}\x1b[0m\r\n").as_bytes(), now);
        }
        let mut desktop = RenderSnapshot::default();
        let mut out = RenderSnapshot::default();
        let request = ViewRequest {
            start: ViewStart::Live,
            rows,
        };
        t.snapshot(&mut desktop);
        desktop.damage.clear();
        measure("live_read", || {
            assert_eq!(t.read_view(request, &mut out), ViewRead::Ready);
            black_box(&out);
        });
        // 同样的单行修改分组测；传 reverse 可反转组顺序。advance 不算在 snapshot 时间里。
        for remote in if reverse {
            [true, false]
        } else {
            [false, true]
        } {
            let mut samples = Vec::with_capacity(1000);
            for i in 0..1050 {
                t.advance(format!("\x1b[2;1H{i:04}").as_bytes(), now);
                if remote {
                    assert_eq!(t.read_view(request, &mut out), ViewRead::Ready);
                }
                desktop.damage.clear();
                let start = Instant::now();
                t.snapshot(&mut desktop);
                let elapsed = start.elapsed().as_nanos();
                assert!(!desktop.damage.full);
                assert_eq!(desktop.damage.rows.iter().count(), 1);
                if i >= 50 {
                    samples.push(elapsed);
                }
            }
            samples.sort_unstable();
            println!(
                "desktop_after_remote={remote}: p50_ns={} p99_ns={}",
                samples[500], samples[990]
            );
        }
        // 大段历史只用于建立压缩页；测量每次只读一屏。
        for _ in 0..2000 {
            t.advance(format!("{line}\r\n").as_bytes(), now);
        }
        while t.compress_step() {}
        assert!(t.memory_stats().packed_pages > 0);
        measure("live_read_large_history", || {
            assert_eq!(t.read_view(request, &mut out), ViewRead::Ready);
            black_box(&out);
        });
        let request = ViewRequest {
            start: ViewStart::Row(0),
            rows,
        };
        measure("compressed_history_read", || {
            assert_eq!(t.read_view(request, &mut out), ViewRead::Ready);
            black_box(&out);
        });
    }
}
