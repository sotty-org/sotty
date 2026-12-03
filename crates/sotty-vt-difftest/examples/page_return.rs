//! 页的内存多快还给系统：scrollback 写满以后改列数（重排把所有页换一遍），每次 resize 以后隔一段时间看
//! phys_footprint 和内核账目（`Terminal::memory_stats`）差多少。差出来的主要是释放了、分配器还留着的
//! 旧页。全局分配器和 app 一样用 sotty-alloc。每次 resize 的耗时也打出来：进程里第一次 resize 就是冷启动
//! 后的那一次。最后一列是 sotty-alloc 池子里留着的地址空间（不算 footprint）。改两次列数以后再拖一次
//! （120 → 160 → 120 列，每步一列），同样隔一段时间看。第二个参数是 `quick` 时只量前两次 resize 的
//! 耗时，不等、不拖。
//!
//!   cargo run --release -p sotty-vt-difftest --example page_return -- [scrollback MiB] [quick]

use std::time::{Duration, Instant};

use sotty_alloc::BigAlloc;
use sotty_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use sotty_vt::Terminal;
use sotty_vt_difftest::agent_load::{AgentLoad, Rates};

#[global_allocator]
static ALLOC: BigAlloc = BigAlloc;

/// phys_footprint，字节。只在 macOS 上读得到。
#[cfg(target_os = "macos")]
fn footprint() -> u64 {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut std::ffi::c_void) -> i32;
    }
    let mut b = [0u64; 64];
    // SAFETY: flavor 2 是 RUSAGE_INFO_V2，结构体不到 512 字节；ri_phys_footprint 是第 10 个 u64。
    let r = unsafe { proc_pid_rusage(std::process::id() as i32, 2, b.as_mut_ptr().cast()) };
    assert_eq!(r, 0);
    b[9]
}

#[cfg(not(target_os = "macos"))]
fn footprint() -> u64 {
    0
}

fn size(cols: u16) -> GridSize {
    GridSize {
        cols,
        rows: 40,
        cell_width_px: 8,
        cell_height_px: 16,
    }
}

fn mb(n: u64) -> f64 {
    n as f64 / 1e6
}

fn main() {
    sotty_alloc::start_reclaimer().unwrap();
    let mib: usize = std::env::args()
        .nth(1)
        .map_or(50, |s| s.parse().expect("参数要是整数"));
    let quick = std::env::args().nth(2).as_deref() == Some("quick");
    let mut term = Terminal::new(TermConfig {
        size: size(120),
        scrollback_bytes: mib << 20,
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
        link_percent: 3,
    };
    let mut load = AgentLoad::new(1, 120, rates);
    let (mut replies, mut events) = (Vec::new(), Vec::new());
    let mut now = Instant::now();
    // 写到页数不再涨：连续 2000 次 tick 页数没变就算满了。
    let (mut pages, mut still) = (0, 0);
    while still < 2000 {
        now += Duration::from_millis(100);
        term.advance(load.tick(), now);
        term.take_replies(&mut replies);
        term.drain_events(&mut events);
        replies.clear();
        events.clear();
        let p = term.memory_stats().pages;
        if p == pages {
            still += 1;
        } else {
            (pages, still) = (p, 0);
        }
    }
    let row = |what: &str, term: &Terminal| {
        let (f, k) = (footprint(), term.memory_stats().total() as u64);
        println!(
            "{what:<16} footprint {:>7.1} MB  内核 {:>7.1} MB  差 {:>7.1} MB  池子 {:>5.1} MB",
            mb(f),
            mb(k),
            mb(f.saturating_sub(k)),
            mb(sotty_alloc::page_buf_stats().pooled as u64)
        );
    };
    println!("scrollback {mib} MiB，{pages} 页");
    row("写满", &term);
    for cols in [200, 120] {
        let t0 = Instant::now();
        term.resize(size(cols));
        let dt = t0.elapsed();
        let t1 = Instant::now();
        row(
            &format!("{cols} 列 {:.2} ms", dt.as_secs_f64() * 1e3),
            &term,
        );
        if quick {
            continue;
        }
        for at in [0.5, 1.0, 2.0, 5.0] {
            std::thread::sleep(Duration::from_secs_f64(at).saturating_sub(t1.elapsed()));
            row(&format!("  {at} s"), &term);
        }
    }
    if quick {
        return;
    }
    let t0 = Instant::now();
    for cols in (121..=160).chain((120..160).rev()) {
        term.resize(size(cols));
    }
    let dt = t0.elapsed();
    let t1 = Instant::now();
    row(&format!("拖动 {:.0} ms", dt.as_secs_f64() * 1e3), &term);
    for at in [0.5, 1.0, 2.0, 5.0] {
        std::thread::sleep(Duration::from_secs_f64(at).saturating_sub(t1.elapsed()));
        row(&format!("  {at} s"), &term);
    }
}
