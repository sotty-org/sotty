//! 升级交接的耗时和内存（`sotty_vt::handoff`）：导出、导入一个 pane 要多久，多少字节，期间堆多涨多少。
//! 只算 sotty-vt 的导出和导入，不含传输。
//!
//!   SOTTY_VT_BENCH_DATA=… cargo run --release -p sotty-vt --example handoff_bench [-- 场景…]
//!
//! 场景：`empty`（80×24，没有历史）、`ascii`、`sgr`（200×50，scrollback 50 MiB，用 vt-bench 的
//! a_ascii、b_sgr 填满，压缩关）、`ascii-packed`、`sgr-packed`（同上，能压的页全压完）、`images`（80×24，
//! 20 张 256×256 的 RGBA 图，共 5 MiB）、`panes`、
//! `panes-packed`（50 个 a_ascii 的 pane，串行和 8 线程）。不给就全跑。`profile-import`、
//! `profile-import-packed` 反复导入 10 s，给采样器（`sample <pid>`）看时间花在哪，只有点名时才跑。
//!
//! 内存用计数的分配器：峰值减去开始时的在用字节数。页的格子数组不走全局分配器（`PageBuf`），导入时新终端
//! 的页另看"终端"那一项（`memory_stats`）。"整块"是导出进一个 `Vec`，"流式"是边导出边丢
//! （写进 `io::sink`，相当于边写边送进 socket）；导入时输入的字节不算在内（流式导入时它们在 socket 里）。

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{self, Cursor};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use sotty_vt::Terminal;

struct Counting;

static IN_USE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grew(n: usize) {
    let now = IN_USE.fetch_add(n, Ordering::Relaxed) + n;
    PEAK.fetch_max(now, Ordering::Relaxed);
}

// SAFETY: 只在 System 的分配前后记数，不改分配本身。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        // SAFETY: 原样转给 System。
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        grew(layout.size());
        // SAFETY: 原样转给 System。
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        IN_USE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: 原样转给 System。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size > layout.size() {
            grew(new_size - layout.size());
        } else {
            IN_USE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
        }
        // SAFETY: 原样转给 System。
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// 跑 `f`，返回结果、耗时和期间堆比开始时多出来的峰值。
fn measure<T>(f: impl FnOnce() -> T) -> (T, Duration, usize) {
    let base = IN_USE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let t0 = Instant::now();
    let out = f();
    let took = t0.elapsed();
    (out, took, PEAK.load(Ordering::Relaxed).saturating_sub(base))
}

const LIMIT: usize = 50 << 20;

fn config(cols: u16, rows: u16) -> TermConfig {
    TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: LIMIT,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    }
}

fn data(name: &str) -> Vec<u8> {
    let dir = std::env::var_os("SOTTY_VT_BENCH_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../experiments/vt-bench/data")
        });
    std::fs::read(dir.join(format!("{name}.vt")))
        .unwrap_or_else(|e| panic!("读 {name}.vt：{e}（设置 SOTTY_VT_BENCH_DATA）"))
}

/// 200×50，把整个负载（64 MiB）按 64 KiB 一块喂进去：scrollback 早就到了上限。
fn filled(input: &[u8], packed: bool) -> Terminal {
    let mut t = Terminal::new(config(200, 50));
    let now = Instant::now();
    for chunk in input.chunks(64 << 10) {
        t.advance(chunk, now);
    }
    if packed {
        while t.compress_step() {}
    }
    t
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= c.len() {
                T[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// 80×24，20 张 256×256 的 RGBA 图（每张 256 KiB），分块传进来，每张摆一次。
fn with_images() -> Terminal {
    let mut t = Terminal::new(config(80, 24));
    let now = Instant::now();
    for id in 1..=20u32 {
        let pixels: Vec<u8> = (0..256 * 256 * 4)
            .map(|i| (i as u32 * 7 + id) as u8)
            .collect();
        let data = b64(&pixels);
        let chunks: Vec<&str> = data
            .as_bytes()
            .chunks(4096)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        for (i, c) in chunks.iter().enumerate() {
            let more = u8::from(i + 1 < chunks.len());
            let keys = if i == 0 {
                format!("a=T,f=32,s=256,v=256,i={id},q=2,m={more}")
            } else {
                format!("m={more}")
            };
            t.advance(format!("\x1b_G{keys};{c}\x1b\\").as_bytes(), now);
        }
    }
    t
}

fn mib(n: usize) -> f64 {
    n as f64 / (1 << 20) as f64
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn export(t: &Terminal) -> Vec<u8> {
    let mut out = Vec::new();
    t.export_state(&mut out).unwrap();
    out
}

fn import(bytes: &[u8]) -> Terminal {
    Terminal::import_state(&mut Cursor::new(bytes), config(80, 24)).unwrap()
}

const ROUNDS: usize = 5;

/// 一个 pane：每样跑 [`ROUNDS`] 次，报最小值和最大值。
fn one(name: &str, t: Terminal) {
    let stats = t.memory_stats();
    let mut whole = Vec::new();
    let mut stream = Vec::new();
    let mut imp = Vec::new();
    let mut bytes = Vec::new();
    for _ in 0..ROUNDS {
        let (b, took, peak) = measure(|| export(&t));
        whole.push((took, peak));
        let (_, took, peak) = measure(|| t.export_state(&mut io::sink()).unwrap());
        stream.push((took, peak));
        let (u, took, peak) = measure(|| import(&b));
        imp.push((took, peak));
        drop(u);
        bytes = b;
    }
    let range = |v: &[(Duration, usize)]| {
        let lo = v.iter().map(|x| ms(x.0)).fold(f64::MAX, f64::min);
        let hi = v.iter().map(|x| ms(x.0)).fold(0.0, f64::max);
        let peak = v.iter().map(|x| x.1).max().unwrap();
        format!("{lo:.2}–{hi:.2} ms，堆峰值 +{:.2} MiB", mib(peak))
    };
    println!(
        "{name}: 终端 {:.1} MiB（常驻页 {}，压着的页 {}），导出 {} 字节（{:.2} MiB）",
        mib(stats.total()),
        stats.pages,
        stats.packed_pages,
        bytes.len(),
        mib(bytes.len())
    );
    println!("  导出（整块）{}", range(&whole));
    println!("  导出（流式）{}", range(&stream));
    println!("  导入        {}", range(&imp));
}

/// 50 个 pane：串行和 8 线程的总时间。
fn panes(name: &str, input: &[u8], packed: bool) {
    const N: usize = 50;
    const THREADS: usize = 8;
    let ts: Vec<Terminal> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..THREADS)
            .map(|i| {
                s.spawn(move || {
                    (i..N)
                        .step_by(THREADS)
                        .map(|_| filled(input, packed))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    let total: usize = ts.iter().map(|t| t.memory_stats().total()).sum();
    println!("{name}: {N} 个 pane，终端共 {:.0} MiB", mib(total));
    for round in 0..3 {
        let (blobs, ex, ex_peak) = measure(|| ts.iter().map(export).collect::<Vec<_>>());
        let size: usize = blobs.iter().map(Vec::len).sum();
        let (_, im, im_peak) = measure(|| blobs.iter().map(|b| import(b)).collect::<Vec<_>>());
        let (blobs8, ex8, _) = measure(|| {
            std::thread::scope(|s| {
                let hs: Vec<_> = ts
                    .chunks(N.div_ceil(THREADS))
                    .map(|c| s.spawn(move || c.iter().map(export).collect::<Vec<_>>()))
                    .collect();
                hs.into_iter()
                    .flat_map(|h| h.join().unwrap())
                    .collect::<Vec<_>>()
            })
        });
        let (_, im8, _) = measure(|| {
            std::thread::scope(|s| {
                let hs: Vec<_> = blobs8
                    .chunks(N.div_ceil(THREADS))
                    .map(|c| s.spawn(move || c.iter().map(|b| import(b)).collect::<Vec<_>>()))
                    .collect();
                hs.into_iter()
                    .flat_map(|h| h.join().unwrap())
                    .collect::<Vec<_>>()
            })
        });
        println!(
            "  第 {} 轮：导出共 {:.1} MiB；串行 导出 {:.0} ms（堆 +{:.0} MiB，含导出的字节）、导入 {:.0} ms\
             （堆 +{:.0} MiB，含新终端）；8 线程 导出 {:.0} ms、导入 {:.0} ms",
            round + 1,
            mib(size),
            ms(ex),
            mib(ex_peak),
            ms(im),
            mib(im_peak),
            ms(ex8),
            ms(im8)
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let want = |s: &str| args.is_empty() || args.iter().any(|a| a == s);
    if want("empty") {
        one("80×24 空", Terminal::new(config(80, 24)));
    }
    if want("images") {
        one("80×24 20 张图", with_images());
    }
    let ascii = data("a_ascii");
    let sgr = data("b_sgr");
    for (key, name, input, packed) in [
        ("ascii", "200×50 a_ascii 压缩关", &ascii, false),
        ("ascii-packed", "200×50 a_ascii 全压", &ascii, true),
        ("sgr", "200×50 b_sgr 压缩关", &sgr, false),
        ("sgr-packed", "200×50 b_sgr 全压", &sgr, true),
    ] {
        if want(key) {
            one(name, filled(input, packed));
        }
    }
    if want("panes") {
        panes("a_ascii 压缩关", &ascii, false);
    }
    if want("panes-packed") {
        panes("a_ascii 全压", &ascii, true);
    }
    // 给采样器用（不在默认的场景里）：反复导入同一份状态 10 s，看时间花在哪。
    for (key, input, packed) in [
        ("profile-import", &sgr, false),
        ("profile-import-packed", &sgr, true),
    ] {
        if args.iter().any(|a| a == key) {
            let bytes = export(&filled(input, packed));
            eprintln!("pid {}，开始反复导入", std::process::id());
            let t0 = Instant::now();
            let mut n = 0;
            while t0.elapsed() < Duration::from_secs(10) {
                drop(import(&bytes));
                n += 1;
            }
            println!("{key}: {n} 次，平均 {:.2} ms", ms(t0.elapsed()) / n as f64);
        }
    }
}
