//! 重排的峰值内存（`docs/design/sotty-vt-memsoak.md` §4.2）：scrollback 灌满以后改列数，记内核账目、
//! phys_footprint 和进程历史上最大的 phys_footprint，再隔一会儿看 footprint 降不降回来。全局分配器
//! 和 app 一样用 sotty-alloc。手动跑：
//!
//! ```text
//! cargo test --release -p sotty-vt-difftest --test reflow_peak -- --ignored --nocapture
//! ```

// footprint 只在 macOS 上读得到（`proc_pid_rusage`）。
#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use sotty_alloc::BigAlloc;
use sotty_core::{GridSize, Identity, Palette, RenderSnapshot, TermConfig, TerminalCore};
use sotty_vt::Terminal;
use sotty_vt_difftest::agent_load::{AgentLoad, Rates};

#[global_allocator]
static ALLOC: BigAlloc = BigAlloc;

const ROWS: u16 = 40;

/// (phys_footprint, 进程历史上最大的 phys_footprint)。
fn footprint() -> (u64, u64) {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut std::ffi::c_void) -> i32;
    }
    let mut b = [0u64; 64];
    // SAFETY: flavor 4 是 RUSAGE_INFO_V4，结构体不到 512 字节；按 u64 数，ri_phys_footprint 是下标 9，
    // ri_lifetime_max_phys_footprint 是下标 30（SDK 的 sys/resource.h）。
    let r = unsafe { proc_pid_rusage(std::process::id() as i32, 4, b.as_mut_ptr().cast()) };
    assert_eq!(r, 0);
    (b[9], b[30])
}

fn size(cols: u16) -> GridSize {
    GridSize {
        cols,
        rows: ROWS,
        cell_width_px: 8,
        cell_height_px: 16,
    }
}

fn mb(n: u64) -> String {
    format!("{:.1} MB", n as f64 / 1e6)
}

fn line(what: &str, t: &Terminal) {
    let s = t.memory_stats();
    let (now, max) = footprint();
    eprintln!(
        "{what:<28} 内核 {:>9}（{:>3} 页，pool {} 页） footprint {:>9} 历史最大 {:>9}",
        mb(s.total() as u64),
        s.pages,
        s.pool_pages,
        mb(now),
        mb(max)
    );
}

#[test]
#[ignore]
fn reflow_of_a_full_scrollback() {
    sotty_alloc::start_reclaimer().unwrap();
    let mib: usize = std::env::var("SOTTY_REFLOW_MIB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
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
    let mut snap = RenderSnapshot::default();
    let (mut replies, mut events) = (Vec::new(), Vec::new());
    let mut now = Instant::now();
    line("开始", &term);
    // 灌到页数不再涨：连续 2000 次 tick 页数没变就算满了。
    let (mut pages, mut still, mut fed) = (0, 0, 0usize);
    while still < 2000 {
        now += Duration::from_millis(100);
        let bytes = load.tick();
        fed += bytes.len();
        term.advance(bytes, now);
        term.take_replies(&mut replies);
        term.drain_events(&mut events);
        replies.clear();
        events.clear();
        term.snapshot(&mut snap);
        let p = term.memory_stats().pages;
        if p == pages {
            still += 1;
        } else {
            (pages, still) = (p, 0);
        }
    }
    eprintln!("scrollback {mib} MiB，喂了 {}", mb(fed as u64));
    line("灌满（120 列）", &term);
    for cols in [200, 80, 160, 120] {
        let t0 = Instant::now();
        term.resize(size(cols));
        let dt = t0.elapsed();
        term.snapshot(&mut snap);
        line(
            &format!("改成 {cols} 列（{:.0} ms）", dt.as_secs_f64() * 1e3),
            &term,
        );
        // 最后一次多等一会儿：看系统 malloc 留着的内存最后还不还。
        let n = if cols == 120 { 60 } else { 6 };
        for i in 1..=n {
            std::thread::sleep(Duration::from_secs(5));
            line(&format!("  过了 {} s", 5 * i), &term);
        }
    }
}
