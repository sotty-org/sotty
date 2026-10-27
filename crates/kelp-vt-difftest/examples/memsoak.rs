//! 内存回归测试的 L2：只有 kelp-vt 加 kelp-alloc 的进程，按真实节奏喂合成的 agent 会话输出，
//! 每 10 秒记一次 phys_footprint（`docs/design/kelp-vt-memsoak.md` §4）。
//!
//! ```text
//! cargo run --release -p kelp-vt-difftest --example memsoak -- --minutes 90 --out soak.csv
//! cargo run --release -p kelp-vt-difftest --example memsoak -- --emit      # L3：输出写到 stdout
//! cargo run --release -p kelp-vt-difftest --example memsoak -- --analyze soak.csv   # 判定
//! ```
//!
//! 参数：`--minutes`（默认 90：默认负载约 35 分钟灌满，判定要灌满以后 50 分钟）、`--scrollback-mib`（默认 10；app 的默认是 50，按默认负载要灌约 3 小时）、`--speed`（节奏的倍数，
//! 默认 1）、`--seed`、`--out`（CSV，默认 `memsoak.csv`）、`--emit`；负载的比例（默认值见
//! `agent_load::Rates`）：`--frames-per-sec`、`--content-percent`、`--content-bytes`、
//! `--burst-permille`、`--link-percent`；`--clear-every-min`、`--ed3-every-min`（每隔几分钟 ⌘K、ED 3，
//! 默认 0 不做）、`--resize-every-min`（每隔几分钟改一次列数，默认 1）。进程自己降到 nice 10。

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kelp_alloc::BigAlloc;
use kelp_core::{GridSize, Identity, Palette, RenderSnapshot, TermConfig, TerminalCore};
use kelp_vt::Terminal;
use kelp_vt_difftest::agent_load::{AgentLoad, Rates};
use kelp_vt_difftest::soak_verdict;

#[global_allocator]
static ALLOC: BigAlloc = BigAlloc;

const TICK: Duration = Duration::from_millis(100);
const SAMPLE: Duration = Duration::from_secs(10);
const FRAME: Duration = Duration::from_millis(16);
const ROWS: u16 = 40;

struct Args {
    minutes: f64,
    clear_every_min: f64,
    ed3_every_min: f64,
    resize_every_min: f64,
    scrollback_mib: usize,
    rates: Rates,
    speed: f64,
    seed: u64,
    out: String,
    emit: bool,
    analyze: Option<String>,
}

fn args() -> Args {
    let mut a = Args {
        minutes: 90.0,
        clear_every_min: 0.0,
        ed3_every_min: 0.0,
        resize_every_min: 1.0,
        scrollback_mib: 10,
        rates: Rates::default(),
        speed: 1.0,
        seed: 1,
        out: "memsoak.csv".into(),
        emit: false,
        analyze: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        if k == "--emit" {
            a.emit = true;
            continue;
        }
        let v = it.next().unwrap_or_else(|| usage(&k));
        match k.as_str() {
            "--minutes" => a.minutes = num(&k, &v),
            "--clear-every-min" => a.clear_every_min = num(&k, &v),
            "--ed3-every-min" => a.ed3_every_min = num(&k, &v),
            "--resize-every-min" => a.resize_every_min = num(&k, &v),
            "--scrollback-mib" => a.scrollback_mib = num(&k, &v),
            "--frames-per-sec" => a.rates.frames_per_sec = num(&k, &v),
            "--content-percent" => a.rates.content_percent = num(&k, &v),
            "--content-bytes" => a.rates.content_bytes = num(&k, &v),
            "--burst-permille" => a.rates.burst_permille = num(&k, &v),
            "--link-percent" => a.rates.link_percent = num(&k, &v),
            "--speed" => a.speed = num(&k, &v),
            "--seed" => a.seed = num(&k, &v),
            "--out" => a.out = v,
            "--analyze" => a.analyze = Some(v),
            _ => usage(&k),
        }
    }
    if a.speed <= 0.0 {
        usage("--speed");
    }
    a
}

fn num<T: std::str::FromStr>(k: &str, v: &str) -> T {
    v.parse().unwrap_or_else(|_| usage(k))
}

fn usage(k: &str) -> ! {
    eprintln!("memsoak: bad argument {k}; see the comment at the top of examples/memsoak.rs");
    std::process::exit(2)
}

/// 本进程的 phys_footprint（活动监视器里的"内存"）。footprint 和内存压力只在 macOS 上读得到，别的平台
/// 只能 `--analyze`（`main`）。
#[cfg(target_os = "macos")]
fn footprint() -> u64 {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut std::ffi::c_void) -> i32;
    }
    let mut b = [0u64; 64];
    // SAFETY: flavor 2 是 RUSAGE_INFO_V2，结构体不到 512 字节；ri_phys_footprint 是第 10 个 u64。
    let r = unsafe { proc_pid_rusage(std::process::id() as i32, 2, b.as_mut_ptr().cast()) };
    if r == 0 { b[9] } else { 0 }
}

fn loadavg() -> f64 {
    let mut l = [0f64; 3];
    // SAFETY: 写 1 个 double 到长度 3 的数组。
    let n = unsafe { libc::getloadavg(l.as_mut_ptr(), 1) };
    if n == 1 { l[0] } else { -1.0 }
}

#[cfg(not(target_os = "macos"))]
fn footprint() -> u64 {
    0
}

/// 系统的内存压力（只读 sysctl）：1 正常，2 warn，4 critical；读不到是 -1。
#[cfg(target_os = "macos")]
fn pressure() -> i32 {
    let mut v: i32 = -1;
    let mut len = size_of::<i32>();
    // SAFETY: 名字以 NUL 结尾；输出缓冲是一个 i32，长度如实传入。
    let r = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&raw mut v).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r == 0 { v } else { -1 }
}

#[cfg(not(target_os = "macos"))]
fn pressure() -> i32 {
    -1
}

fn size(cols: u16) -> GridSize {
    GridSize {
        cols,
        rows: ROWS,
        cell_width_px: 8,
        cell_height_px: 16,
    }
}

fn main() {
    let a = args();
    if let Some(path) = &a.analyze {
        std::process::exit(analyze(path, a.scrollback_mib));
    }
    if !cfg!(target_os = "macos") {
        eprintln!(
            "memsoak: footprint and memory pressure are only read on macOS; use --analyze here"
        );
        std::process::exit(2);
    }
    // SAFETY: 只改本进程的优先级。
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 10) };
    let ticks = (a.minutes * 60.0 * 10.0) as u64;
    let tick = TICK.div_f64(a.speed);
    let mut load = AgentLoad::new(a.seed, 120, a.rates);
    if a.emit {
        emit(&mut load, ticks, tick, every(a.ed3_every_min));
        return;
    }
    kelp_alloc::start_reclaimer().expect("start the reclaimer");
    let term = Arc::new(Mutex::new(Terminal::new(TermConfig {
        size: size(120),
        scrollback_bytes: a.scrollback_mib << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Kelp".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    })));
    let done = Arc::new(AtomicBool::new(false));
    let fed = Arc::new(AtomicU64::new(0));
    let done_ticks = Arc::new(AtomicU64::new(0));
    let start = Instant::now();

    // 渲染端：每 16 ms 持锁取一次快照。
    let snapper = {
        let (term, done) = (term.clone(), done.clone());
        std::thread::spawn(move || {
            let mut snap = RenderSnapshot::default();
            while !done.load(Ordering::Relaxed) {
                term.lock().unwrap().snapshot(&mut snap);
                std::thread::sleep(FRAME);
            }
        })
    };
    // PTY 读线程：按节奏喂，每块 advance 以后取走应答和事件。偶尔拖窗口、⌘K、ED 3。
    let (clear_every, ed3_every) = (every(a.clear_every_min), every(a.ed3_every_min));
    let resize_every = every(a.resize_every_min);
    let feeder = {
        let (term, done, fed, done_ticks) =
            (term.clone(), done.clone(), fed.clone(), done_ticks.clone());
        std::thread::spawn(move || {
            let (mut replies, mut events) = (Vec::new(), Vec::new());
            for k in 1..=ticks {
                let due = start + tick * k as u32;
                if let Some(d) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(d);
                }
                let bytes = load.tick();
                fed.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                let mut t = term.lock().unwrap();
                let now = Instant::now();
                t.advance(bytes, now);
                // 列数按 tick 号算，确定性。
                if k.is_multiple_of(resize_every) {
                    let cols = 80 + (k / resize_every * 37 % 121) as u16;
                    t.resize(size(cols));
                    load.set_cols(cols);
                }
                if k.is_multiple_of(clear_every) {
                    t.clear_to_start();
                    load.forget_status();
                }
                if k.is_multiple_of(ed3_every) {
                    t.advance(b"\x1b[3J", now);
                }
                t.take_replies(&mut replies);
                t.drain_events(&mut events);
                drop(t);
                replies.clear();
                events.clear();
                done_ticks.store(k, Ordering::Relaxed);
            }
            done.store(true, Ordering::Relaxed);
        })
    };

    let mut out = std::fs::File::create(&a.out).expect("create the CSV file");
    writeln!(
        out,
        "t_s,footprint,kernel_total,pages,pool_pages,links,load1,pressure,fed_bytes,ticks_done,ticks_due"
    )
    .unwrap();
    let mut next = start;
    loop {
        let finished = done.load(Ordering::Relaxed);
        let s = term.lock().unwrap().memory_stats();
        let t = start.elapsed();
        let due = ((t.as_secs_f64() / tick.as_secs_f64()) as u64).min(ticks);
        writeln!(
            out,
            "{:.1},{},{},{},{},{},{:.2},{},{},{},{}",
            t.as_secs_f64(),
            footprint(),
            s.total(),
            s.pages,
            s.pool_pages,
            s.links,
            loadavg(),
            pressure(),
            fed.load(Ordering::Relaxed),
            done_ticks.load(Ordering::Relaxed),
            due,
        )
        .unwrap();
        out.flush().unwrap();
        if finished {
            break;
        }
        next += SAMPLE;
        // 每秒醒一次看看喂完了没有，喂完马上记最后一个样本。
        while Instant::now() < next && !done.load(Ordering::Relaxed) {
            std::thread::sleep(
                Duration::from_secs(1).min(next.saturating_duration_since(Instant::now())),
            );
        }
    }
    feeder.join().unwrap();
    snapper.join().unwrap();
    eprintln!("memsoak: wrote {}", a.out);
}

/// 每隔几分钟换算成每隔几次 tick；0 换成 `u64::MAX`，永远轮不到。
fn every(minutes: f64) -> u64 {
    if minutes > 0.0 {
        ((minutes * 600.0) as u64).max(1)
    } else {
        u64::MAX
    }
}

/// L3 用：同样的输出按节奏写到 stdout，在要测的终端里跑。拖窗口和 ⌘K 由人做，这里只发 ED 3。
fn emit(load: &mut AgentLoad, ticks: u64, tick: Duration, ed3_every: u64) {
    let start = Instant::now();
    let mut stdout = std::io::stdout().lock();
    for k in 1..=ticks {
        let due = start + tick * k as u32;
        if let Some(d) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
        if stdout
            .write_all(load.tick())
            .and_then(|_| stdout.flush())
            .is_err()
        {
            return;
        }
        if k.is_multiple_of(ed3_every) {
            let _ = stdout.write_all(b"\x1b[3J");
        }
    }
    let _ = stdout.write_all(b"\x1b[0m\r\n");
}

/// 读 CSV 判定（`kelp_vt_difftest::soak_verdict`），打出各项，返回退出码：0 通过，1 不通过，2 作废。
fn analyze(path: &str, scrollback_mib: usize) -> i32 {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let mut report = Vec::new();
    let verdict = soak_verdict::analyze(&text, scrollback_mib, &mut report);
    for line in report {
        println!("{line}");
    }
    println!("{verdict}");
    verdict.code()
}
