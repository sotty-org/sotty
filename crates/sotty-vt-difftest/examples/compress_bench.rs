//! scrollback 压缩的测量（sotty-vt-compress.md §9 的 R5）：一个 pane 写满上限（默认 50 MiB）以后，
//!
//! - 压满一遍：每次 `Terminal::compress_step` 单独计时。PTY 线程和主线程都要拿终端的锁，一步压一页，所以这就是
//!   压缩时别人最多要多等的时间。全部压完以后再调 1000 次（每次都从最老的页扫到最后，什么都不压），
//!   量单步扫描的耗时；
//! - 从顶上一屏一屏往下翻（`scroll_viewport` 加 `snapshot`），每一步计时，解开了页的那几步单列；
//! - 改一次列数（要全部解开再 reflow），计时；再压满一遍。对照：压之前先在全部常驻时改一次列数；
//! - 压完以后、最后再压满以后，各等 footprint 稳下来再读一次（`settled`）：分配器过几秒才把释放掉的
//!   内存还给系统；
//! - 每个阶段之后记进程的 phys_footprint 和 `memory_stats`。
//!
//! 内容三种：`log`（5–120 列的日志行，部分词带 16 色）、`agent`（`agent_load` 的合成 agent 会话，只留
//! 静态内容）、`rgb`（每格一种 24 位颜色，压缩最不利）。一次运行只量一种，footprint 是进程级的，不同
//! 内容放在不同进程里。输出一行 JSON。
//!
//! ```text
//! cargo run --release -p sotty-vt-difftest --example compress_bench -- log [cols] [rows] [MiB]
//! ```

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use sotty_core::{
    GridSize, Identity, Palette, RenderSnapshot, TermConfig, TerminalCore, ViewportScroll,
};
use sotty_vt::Terminal;
use sotty_vt_difftest::agent_load::{AgentLoad, Rates};

/// 经过全局分配器、还没释放的字节。页的格子数组（`PageBuf`）直接向系统要内存，不在里面。
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: 原样转给 System，只多记一个数。
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: 原样转给 System。
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size(), Ordering::Relaxed);
        // SAFETY: 原样转给 System。
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: 原样转给 System。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        LIVE.fetch_add(new_size, Ordering::Relaxed);
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: 原样转给 System。
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

fn heap() -> u64 {
    LIVE.load(Ordering::Relaxed) as u64
}

/// 本进程的 phys_footprint（活动监视器里的"内存"）和它到目前为止的最大值。
#[cfg(target_os = "macos")]
fn footprint() -> (u64, u64) {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut std::ffi::c_void) -> i32;
    }
    let mut b = [0u64; 64];
    // SAFETY: flavor 4 是 RUSAGE_INFO_V4，结构体不到 512 字节；ri_phys_footprint 是第 10 个 u64，
    // ri_lifetime_max_phys_footprint 是第 31 个（sys/resource.h）。
    let r = unsafe { proc_pid_rusage(std::process::id() as i32, 4, b.as_mut_ptr().cast()) };
    if r == 0 { (b[9], b[30]) } else { (0, 0) }
}

#[cfg(not(target_os = "macos"))]
fn footprint() -> (u64, u64) {
    (0, 0)
}

/// 等 footprint 稳下来再读：本机的分配器把释放掉的内存分几秒还给系统，刚释放完读到的偏大，请它马上
/// 还（malloc_zone_pressure_relief）也不见效（实测，examples 外的小程序）。每 250 ms 读一次，连续 5 秒
/// 没再降 0.1 MiB 以上就算稳了，最多等 30 秒。返回读数和等了多少秒。
fn settled() -> (u64, f64) {
    let start = Instant::now();
    let mut low = footprint().0;
    let mut since = Instant::now();
    while since.elapsed() < Duration::from_secs(5) && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(250));
        let now = footprint().0;
        if now + (1 << 20) / 10 < low {
            since = Instant::now();
        }
        low = low.min(now);
    }
    (low, start.elapsed().as_secs_f64())
}

fn loadavg() -> f64 {
    let mut l = [0f64; 3];
    // SAFETY: 写 1 个 double 到长度 3 的数组。
    let n = unsafe { libc::getloadavg(l.as_mut_ptr(), 1) };
    if n == 1 { l[0] } else { -1.0 }
}

/// xorshift，种子固定。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// 一块 1 MB 左右的输出。
enum Load {
    Log(Rng),
    Agent(AgentLoad),
    Rgb(u32),
}

impl Load {
    fn block(&mut self, cols: u16, out: &mut Vec<u8>) {
        out.clear();
        while out.len() < 1 << 20 {
            match self {
                Load::Log(rng) => {
                    let len = 5 + rng.below(116) as usize;
                    let mut n = 0;
                    while n < len {
                        let word = 1 + rng.below(10) as usize;
                        let colored = rng.below(5) == 0;
                        if colored {
                            out.extend_from_slice(
                                format!("\x1b[3{}m", 1 + rng.below(6)).as_bytes(),
                            );
                        }
                        out.extend((0..word).map(|_| b'a' + rng.below(26) as u8));
                        if colored {
                            out.extend_from_slice(b"\x1b[m");
                        }
                        out.push(b' ');
                        n += word + 1;
                    }
                    out.extend_from_slice(b"\r\n");
                }
                Load::Agent(load) => out.extend_from_slice(load.tick()),
                Load::Rgb(i) => {
                    for _ in 0..cols {
                        let [_, r, g, b] = i.to_be_bytes();
                        *i = i.wrapping_add(1);
                        out.extend_from_slice(format!("\x1b[38;2;{r};{g};{b}mx").as_bytes());
                    }
                    out.extend_from_slice(b"\x1b[m\r\n");
                }
            }
        }
    }
}

fn size(cols: u16, rows: u16) -> GridSize {
    GridSize {
        cols,
        rows,
        cell_width_px: 8,
        cell_height_px: 16,
    }
}

/// 微秒，排好序取分位数。
fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

fn summary(name: &str, mut v: Vec<f64>) -> String {
    v.sort_by(f64::total_cmp);
    format!(
        "\"{name}_n\":{},\"{name}_p50_us\":{:.2},\"{name}_p99_us\":{:.2},\"{name}_max_us\":{:.2}",
        v.len(),
        pct(&v, 0.5),
        pct(&v, 0.99),
        v.last().copied().unwrap_or(0.0)
    )
}

/// 压到没有能压的页为止，返回每一步的耗时（微秒）。
fn compress_all(t: &mut Terminal) -> Vec<f64> {
    let mut steps = Vec::new();
    loop {
        let start = Instant::now();
        let packed = t.compress_step();
        let took = start.elapsed();
        if !packed {
            return steps;
        }
        steps.push(us(took));
    }
}

fn mib(b: u64) -> f64 {
    b as f64 / (1 << 20) as f64
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let kind = args.first().map(String::as_str).unwrap_or("log");
    let cols: u16 = args.get(1).map_or(200, |s| s.parse().unwrap());
    let rows: u16 = args.get(2).map_or(50, |s| s.parse().unwrap());
    let limit_mib: usize = args.get(3).map_or(50, |s| s.parse().unwrap());
    let mut load = match kind {
        "log" => Load::Log(Rng(0x9e37_79b9_7f4a_7c15)),
        "agent" => Load::Agent(AgentLoad::new(
            7,
            cols,
            Rates {
                frames_per_sec: 30.0,
                content_percent: 100,
                content_bytes: 2000,
                burst_permille: 0,
                link_percent: 3,
            },
        )),
        "rgb" => Load::Rgb(0),
        other => panic!("内容只认 log、agent、rgb，收到 {other}"),
    };
    let load_start = loadavg();
    let (before, _) = footprint();
    let mut t = Terminal::new(TermConfig {
        size: size(cols, rows),
        scrollback_bytes: limit_mib << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(3600),
    });

    // 写满：scrollback 的行数连着 3 块不再变多（修剪在锯齿里来回）。
    let mut block = Vec::with_capacity(2 << 20);
    let mut fed = 0usize;
    let (mut most, mut flat) = (0, 0);
    while flat < 3 {
        load.block(cols, &mut block);
        for chunk in block.chunks(64 << 10) {
            t.advance(chunk, Instant::now());
        }
        fed += block.len();
        let h = t.history();
        if h > most {
            most = h;
            flat = 0;
        } else {
            flat += 1;
        }
    }
    // 对照：全部常驻时改一次列数。之后的 resize 从 cols - 1 改到 cols - 2。
    let start = Instant::now();
    t.resize(size(cols - 1, rows));
    let resize_live = start.elapsed().as_secs_f64() * 1e3;
    let full = t.memory_stats();
    let (f_full, _) = footprint();
    let h_full = heap();

    let steps = compress_all(&mut t);
    let packed = t.memory_stats();
    let (f_packed, _) = footprint();
    let (f_packed_settled, w_packed) = settled();
    let h_packed = heap();
    let mut scans = Vec::with_capacity(1000);
    for _ in 0..1000 {
        let start = Instant::now();
        let packed = t.compress_step();
        scans.push(us(start.elapsed()));
        assert!(!packed);
    }

    // 从顶上一屏一屏往下翻：解开页的那几步单列。
    let mut snap = RenderSnapshot::default();
    t.scroll_viewport(ViewportScroll::Top);
    t.snapshot(&mut snap);
    let (mut unpack_steps, mut plain_steps) = (Vec::new(), Vec::new());
    let screens = t.history() / rows as usize;
    for _ in 0..screens {
        let before = t.unpacked_pages();
        let start = Instant::now();
        t.scroll_viewport(ViewportScroll::Pages(-1));
        t.snapshot(&mut snap);
        let took = us(start.elapsed());
        if t.unpacked_pages() > before {
            unpack_steps.push(took);
        } else {
            plain_steps.push(took);
        }
    }
    t.scroll_viewport(ViewportScroll::Bottom);
    let walked = t.memory_stats();
    let (f_walked, _) = footprint();
    // 翻完以后解开的页都常驻（这时没有新的输出，PTY 线程的空闲计时要等计数变了才会再压）。再压回去：
    let rewalk = compress_all(&mut t);

    let (_, peak_before) = footprint();
    let start = Instant::now();
    t.resize(size(cols - 2, rows));
    let resize = start.elapsed().as_secs_f64() * 1e3;
    let resized = t.memory_stats();
    let (f_resized, f_peak) = footprint();
    let back = compress_all(&mut t);
    let after = t.memory_stats();
    let (f_back, _) = footprint();
    let (f_back_settled, w_back) = settled();
    let h_back = heap();

    println!(
        "{{\"load\":\"{kind}\",\"cols\":{cols},\"rows\":{rows},\"limit_mib\":{limit_mib},\
         \"fed_mib\":{:.1},\"history\":{},\"pages\":{},\"loadavg\":[{load_start:.2},{:.2}],\
         \"total_full_mib\":{:.2},\"total_packed_mib\":{:.2},\"packed_data_mib\":{:.2},\
         \"total_back_mib\":{:.2},\"total_walked_mib\":{:.2},\"total_resized_mib\":{:.2},\
         \"fp_before_mib\":{:.2},\"fp_full_mib\":{:.2},\"fp_packed_mib\":{:.2},\"fp_packed_settled_mib\":{:.2},\"settle_packed_s\":{w_packed:.1},\"fp_walked_mib\":{:.2},\
         \"fp_resized_mib\":{:.2},\"fp_peak_before_resize_mib\":{:.2},\"fp_peak_mib\":{:.2},\"fp_back_mib\":{:.2},\"fp_back_settled_mib\":{:.2},\"settle_back_s\":{w_back:.1},\
         {},{},{},{},{},{},\"heap_full_mib\":{:.2},\"heap_packed_mib\":{:.2},\"heap_back_mib\":{:.2},\"resize_live_ms\":{resize_live:.3},\"resize_ms\":{resize:.3},\"resize_pages\":{}}}",
        mib(fed as u64),
        t.history(),
        full.pages,
        loadavg(),
        mib(full.total() as u64),
        mib(packed.total() as u64),
        mib(packed.packed as u64),
        mib(after.total() as u64),
        mib(walked.total() as u64),
        mib(resized.total() as u64),
        mib(before),
        mib(f_full),
        mib(f_packed),
        mib(f_packed_settled),
        mib(f_walked),
        mib(f_resized),
        mib(peak_before),
        mib(f_peak),
        mib(f_back),
        mib(f_back_settled),
        summary("step", steps),
        summary("scan", scans),
        summary("unpack_scroll", unpack_steps),
        summary("plain_scroll", plain_steps),
        summary("rewalk_step", rewalk),
        summary("back_step", back),
        mib(h_full),
        mib(h_packed),
        mib(h_back),
        resized.pages,
    );
}
