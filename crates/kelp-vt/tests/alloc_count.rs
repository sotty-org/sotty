//! 分配次数：PTY 线程持续收输出时内核每 MB 分配几次。只数喂数据的那个线程（线程局部开关），
//! 别的测试线程不干扰。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

use kelp_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use kelp_vt::Terminal;

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

fn bump() {
    // try_with：线程退出时 TLS 已经销毁，分配器仍可能被调用。
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = ALLOCS.try_with(|n| n.set(n.get() + 1));
        }
    });
}

// SAFETY: 只在 System 的分配前后记数，不改分配本身。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        // SAFETY: 原样转给 System。
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        // SAFETY: 原样转给 System。
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: 原样转给 System。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump();
        // SAFETY: 原样转给 System。
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// 数 `f` 期间本线程的分配次数（alloc、alloc_zeroed、realloc）。
fn count(f: impl FnOnce()) -> u64 {
    ALLOCS.with(|n| n.set(0));
    COUNTING.with(|on| on.set(true));
    f();
    COUNTING.with(|on| on.set(false));
    ALLOCS.with(|n| n.get())
}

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
            name: "Kelp".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(3600),
    })
}

/// 每行 80 字节的输出（PTY 把 \n 换成 \r\n）：`plain` 是 `yes` 那样的纯文本，否则每行换一种前景色。
/// 按 PTY 线程每次持锁的 64 KiB 一块喂，每块之后像宿主那样取走事件。返回每 MB 的分配次数和喂完时的 scrollback 行数。
fn per_mb(t: &mut Terminal, mb: usize, plain: bool) -> Vec<(u64, usize)> {
    let mut block = Vec::with_capacity(1 << 20);
    let mut i = 0;
    while block.len() < 1 << 20 {
        if plain {
            block.extend_from_slice(&[b'y'; 78]);
        } else {
            block.extend_from_slice(format!("\x1b[3{}m", i % 8).as_bytes());
            block.extend_from_slice(&[b'y'; 73]);
        }
        block.extend_from_slice(b"\r\n");
        i += 1;
    }
    let mut events = Vec::with_capacity(16);
    (0..mb)
        .map(|_| {
            let n = count(|| {
                for chunk in block.chunks(u16::MAX as usize) {
                    t.advance(chunk, Instant::now());
                    t.drain_events(&mut events);
                    events.clear();
                }
            });
            (n, t.history())
        })
        .collect()
}

const SIZES: [(u16, u16); 4] = [(80, 24), (120, 40), (200, 50), (400, 120)];

#[test]
#[ignore = "量数用：cargo test --release -p kelp-vt --test alloc_count -- --ignored --nocapture"]
fn report_scrollback_allocs() {
    for plain in [true, false] {
        for (cols, rows) in SIZES {
            let mut t = terminal(cols, rows, 10 << 20);
            let r = per_mb(&mut t, 40, plain);
            let line: Vec<String> = r.iter().map(|(n, _)| n.to_string()).collect();
            let h: Vec<String> = r.iter().step_by(10).map(|(_, h)| h.to_string()).collect();
            let kind = if plain { "纯文本" } else { "带颜色" };
            println!(
                "{kind} {cols}x{rows}：每 MB {}；scrollback 行数（每 10 MB）{}",
                line.join(" "),
                h.join(" ")
            );
        }
    }
}

/// scrollback 满了以后换页不分配：修剪下来的页留着行数组、样式 id 查数组重用。原来每换一页分配 10 次
/// （行数组从空长回去 9 次，查数组 1 次），80×24 每 MB 180 次，400×120 每 MB 816 次。
#[test]
fn full_scrollback_does_not_allocate() {
    for plain in [true, false] {
        for (cols, rows) in [(80, 24), (400, 120)] {
            // 1 MiB 的上限，喂 2 MB 就满了。
            let mut t = terminal(cols, rows, 1 << 20);
            per_mb(&mut t, 2, plain);
            let n = per_mb(&mut t, 1, plain)[0].0;
            assert_eq!(
                n, 0,
                "{cols}x{rows}，plain {plain}：满了以后每 MB 分配 {n} 次"
            );
        }
    }
}
