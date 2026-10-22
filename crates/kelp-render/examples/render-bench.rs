//! 离屏压测，口径与 render-proto 的 `bench --offscreen` 一致，方便两边交错跑、直接对比（§8）。
//! 不开窗口。每次运行输出一行 JSON（前缀 `JSON `）。
//!
//!   render-bench steady --cols 400 --rows 120 --font-size 10 --offscreen 4800x2880 --mode full|line|scroll [--secs 4] [--panes 1|2|4] [--opacity 1]
//!   render-bench cold --kind cjk|emoji|sym [--cols 200 --rows 50 --font-size 12 --offscreen 2800x1400]
//!   render-bench startup
//!   render-bench lock [--cols 200 --rows 50 --offscreen 2800x1400] [--mb 64]
//!   render-bench fonts [--family Menlo] [--fallback 'PingFang SC,Foo'] [--font-size 12] [--language zh-Hans]
//!
//! `--panes`：分屏。2 是左右各一半，4 是 2x2；每个 pane 的网格按它的矩形算（`grid_size_for`），
//! 这时不看 `--cols`、`--rows`。full、scroll 每帧所有 pane 都变（几个 pane 同时刷屏）；line 只改第一个
//! pane 的一行（在一个 pane 里打字，别的不动）。
//!
//! `--opacity`：默认背景的不透明度（`RenderConfig::background_opacity`）。离屏只量得到渲染器这边的开销，
//! 窗口合成（WindowServer）多出来的开销要开真实窗口量，见 kelp-render.md §7.6。
//!
//! `fonts`：字体初始化（`CoreTextFonts::new`）的耗时，进程里第一次和紧接着的第二次。`--language` 是回退字体
//! 按哪种语言挑（默认 zh-Hans），给空字符串表示不指定。
//!
//! `lock`：真实的 PTY 线程（kelp-term）+ kelp-vt 内核，子进程 `cat` 一个带颜色的大文件；主线程按
//! 120 Hz 拿内核锁、取快照、离屏画一帧，记录拿锁的等待时间（§9 内核锁争用）。同一次运行里先跑一轮
//! 主线程不取快照的基线，比较两轮的吞吐量。带 `--features lock-stats` 编译时，再输出 PTY 线程每次
//! 持锁的墙钟时长、CPU 时间和被挤下 CPU 的时间（kelp-term 的 `lock_stats`），两轮各一组（`base_hold_*`、
//! `run_hold_*`）。
//!
//! 内容生成与原型相同：xorshift64* 同一个种子，ASCII 随机字符、随机 truecolor 前景、背景取 1/3 亮度、随机粗斜体。

use std::sync::Arc;
use std::time::{Duration, Instant};

use kelp_core::{Cell, CellFlags, Color, RenderSnapshot, Rgb};
use kelp_render::ui::Rect;
use kelp_render::{FontConfig, FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};

const WARMUP_FRAMES: u64 = 30;

struct Args {
    cmd: String,
    cols: u16,
    rows: u16,
    font_pt: f32,
    size: (u32, u32),
    mode: String,
    kind: String,
    secs: f32,
    mb: usize,
    family: String,
    fallback: Vec<String>,
    language: Option<String>,
    panes: usize,
    opacity: f32,
}

fn args() -> Args {
    let mut a = Args {
        cmd: String::new(),
        cols: 200,
        rows: 50,
        font_pt: 12.0,
        size: (2800, 1400),
        mode: "full".into(),
        kind: "cjk".into(),
        secs: 4.0,
        mb: 64,
        family: "Menlo".into(),
        fallback: Vec::new(),
        language: Some("zh-Hans".into()),
        panes: 1,
        opacity: 1.0,
    };
    let mut it = std::env::args().skip(1);
    a.cmd = it.next().unwrap_or_else(|| "steady".into());
    while let Some(k) = it.next() {
        let mut v = || it.next().expect("参数缺值");
        match k.as_str() {
            "--cols" => a.cols = v().parse().unwrap(),
            "--rows" => a.rows = v().parse().unwrap(),
            "--font-size" => a.font_pt = v().parse().unwrap(),
            "--secs" => a.secs = v().parse().unwrap(),
            "--mode" => a.mode = v(),
            "--kind" => a.kind = v(),
            "--panes" => a.panes = v().parse().unwrap(),
            "--opacity" => a.opacity = v().parse().unwrap(),
            "--mb" => a.mb = v().parse().unwrap(),
            "--family" => a.family = v(),
            // 逗号分隔，空的项去掉（`--fallback ''` 是不要回退字体）
            "--fallback" => {
                a.fallback = v()
                    .split(',')
                    .filter(|f| !f.is_empty())
                    .map(String::from)
                    .collect()
            }
            "--language" => a.language = Some(v()).filter(|l| !l.is_empty()),
            "--offscreen" => {
                let s = v();
                let (w, h) = s.split_once('x').expect("--offscreen WxH");
                a.size = (w.parse().unwrap(), h.parse().unwrap());
            }
            other => panic!("未知参数 {other}"),
        }
    }
    a
}

/// 与 render-proto `grid::Rng` 相同
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
}

fn rand_rgb(rng: &mut Rng) -> Rgb {
    let x = rng.next();
    Rgb::new(x as u8, (x >> 8) as u8, (x >> 16) as u8)
}

/// 与 render-proto `grid::randomize_row` 相同的分布（这里只有 ASCII，没有宽字符）
fn randomize_row(cells: &mut [Cell], rng: &mut Rng, pool: &[char]) {
    for cell in cells {
        let x = rng.next();
        let ch = pool[(x as usize >> 3) % pool.len()];
        let fg = rand_rgb(rng);
        let b = rand_rgb(rng);
        let bg = Rgb::new(b.r / 3, b.g / 3, b.b / 3);
        let mut flags = CellFlags::empty();
        if (x >> 40) & 1 != 0 {
            flags |= CellFlags::BOLD;
        }
        if (x >> 41) & 1 != 0 {
            flags |= CellFlags::ITALIC;
        }
        *cell = Cell {
            ch,
            fg: Color::rgb(fg),
            bg: Color::rgb(bg),
            flags,
            extra: 0,
        };
    }
}

fn renderer(a: &Args, ctx: Arc<GpuContext>) -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: a.font_pt,
            fallback: Vec::new(),
            cell_height: 1.0,
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        padding: 0.0,
        background_opacity: a.opacity,
        ..Default::default()
    };
    Renderer::new_offscreen(ctx, a.size, 2.0, cfg, Arc::new(|| {})).expect("renderer")
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn steady(a: &Args) {
    let ctx = GpuContext::new().unwrap();
    let mut r = renderer(a, ctx.clone());
    let m = r.cell_metrics();
    let pool: Vec<char> = (0x21u8..0x7f).map(|b| b as char).collect();
    let mut rng = Rng(0x1234_5678_9abc | 1);
    let w = r.window_rect();
    let (hw, hh) = (w.w / 2.0, w.h / 2.0);
    let rects = match a.panes {
        1 => vec![w],
        2 => vec![Rect::new(0.0, 0.0, hw, w.h), Rect::new(hw, 0.0, hw, w.h)],
        4 => vec![
            Rect::new(0.0, 0.0, hw, hh),
            Rect::new(hw, 0.0, hw, hh),
            Rect::new(0.0, hh, hw, hh),
            Rect::new(hw, hh, hw, hh),
        ],
        n => panic!("--panes 只支持 1、2、4，收到 {n}"),
    };
    let mut panes: Vec<(RenderSnapshot, PaneView, Rect)> = rects
        .into_iter()
        .map(|rect| {
            let (cols, rows) = if a.panes == 1 {
                (a.cols, a.rows)
            } else {
                let g = r.grid_size_for(rect);
                (g.cols, g.rows)
            };
            let mut snap = RenderSnapshot::default();
            snap.reset(cols, rows);
            for row in &mut snap.rows {
                randomize_row(&mut row.cells, &mut rng, &pool);
            }
            (snap, PaneView::default(), rect)
        })
        .collect();
    let (cols, rows) = (panes[0].0.cols, panes[0].0.rows_count);
    let (mut frame, mut build, mut gpu, mut upload) = (Vec::new(), Vec::new(), Vec::new(), 0usize);
    let mut line = 0usize;
    let start = Instant::now();
    let mut last: Option<Instant> = None;
    let mut n = 0u64;
    while start.elapsed().as_secs_f32() < a.secs {
        let t0 = Instant::now();
        if let Some(l) = last
            && n > WARMUP_FRAMES
        {
            frame.push(ms(t0 - l));
        }
        last = Some(t0);
        if n > 0 {
            for (k, (snap, _, _)) in panes.iter_mut().enumerate() {
                let rows = snap.rows_count as usize;
                match a.mode.as_str() {
                    // cat 大文件：每帧整屏上移一行，底部露出一行新内容（走行槽滚动，§5.2）
                    "scroll" => {
                        snap.scroll_rows(1);
                        randomize_row(&mut snap.rows[rows - 1].cells, &mut rng, &pool);
                    }
                    "line" if k == 0 => {
                        let rr = line % rows;
                        line += 1;
                        randomize_row(&mut snap.rows[rr].cells, &mut rng, &pool);
                        snap.damage.mark_row(rr);
                    }
                    "line" => {}
                    _ => {
                        for (rr, row) in snap.rows.iter_mut().enumerate() {
                            randomize_row(&mut row.cells, &mut rng, &pool);
                            snap.damage.mark_row(rr);
                        }
                    }
                }
            }
        }
        let tb = Instant::now();
        let mut f = r.begin_frame();
        let mut bytes = 0;
        for (snap, pane, rect) in &mut panes {
            bytes += f.pane(pane, snap, *rect).upload_bytes;
        }
        let bt = tb.elapsed();
        f.present();
        let tg = Instant::now();
        ctx.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(60)),
            })
            .ok();
        let gw = tg.elapsed();
        if n > WARMUP_FRAMES {
            build.push(ms(bt));
            gpu.push(ms(gw));
            upload += bytes;
        }
        n += 1;
    }
    let frames = build.len().max(1);
    let fps = frame.len() as f64 / (frame.iter().sum::<f64>() / 1000.0).max(1e-9);
    println!(
        "JSON {{\"cmd\":\"steady\",\"mode\":\"{}\",\"panes\":{},\"opacity\":{},\"cols\":{},\"rows\":{},\"cell\":[{},{}],\"surface\":[{},{}],\"frames\":{},\"fps\":{:.1},\"frame_p50\":{:.3},\"frame_p99\":{:.3},\"build_upload_p50\":{:.4},\"build_upload_p99\":{:.4},\"gpu_wait_p50\":{:.3},\"upload_kb_per_frame\":{:.2}}}",
        a.mode,
        a.panes,
        a.opacity,
        cols,
        rows,
        m.cell_w,
        m.cell_h,
        a.size.0,
        a.size.1,
        frames,
        fps,
        pct(&mut frame.clone(), 0.5),
        pct(&mut frame, 0.99),
        pct(&mut build.clone(), 0.5),
        pct(&mut build, 0.99),
        pct(&mut gpu, 0.5),
        upload as f64 / frames as f64 / 1024.0
    );
}

/// 一帧里出现大量从没见过的字形：主线程每帧多久、全部画好要多久
fn cold(a: &Args) {
    let ctx = GpuContext::new().unwrap();
    let mut r = renderer(a, ctx.clone());
    let m = r.cell_metrics();
    let mut snap = RenderSnapshot::default();
    snap.reset(a.cols, a.rows);
    let mut pane = PaneView::default();
    // 先画一帧空屏，把 ASCII 预热和 GPU 初始化排除在外
    r.render(&mut pane, &mut snap);
    ctx.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(60)),
        })
        .ok();
    let (range, wide): (std::ops::Range<u32>, bool) = match a.kind.as_str() {
        "cjk" => (0x4E00..0x9FA5, true),
        "emoji" => (0x1F300..0x1F5FF, true),
        // 箭头、数学符号、杂项技术符号、几何图形（不含程序绘制的框线和块元素）
        _ => (0x2190..0x23FF, false),
    };
    let mut chars = range.filter_map(char::from_u32).filter(|c| !c.is_control());
    let mut distinct = 0;
    for row in &mut snap.rows {
        let mut col = 0;
        while col < a.cols as usize {
            let Some(c) = chars.next() else { break };
            if wide {
                if col + 1 >= a.cols as usize {
                    break;
                }
                row.cells[col] = Cell {
                    ch: c,
                    flags: CellFlags::WIDE,
                    ..Cell::BLANK
                };
                row.cells[col + 1] = Cell {
                    flags: CellFlags::WIDE_SPACER,
                    ..Cell::BLANK
                };
                col += 2;
            } else {
                row.cells[col] = Cell {
                    ch: c,
                    ..Cell::BLANK
                };
                col += 1;
            }
            distinct += 1;
        }
    }
    snap.damage.mark_full();
    let start = Instant::now();
    let mut frames = Vec::new();
    loop {
        let t = Instant::now();
        let o = r.render(&mut pane, &mut snap);
        frames.push(ms(t.elapsed()));
        match o {
            FrameOutcome::Presented(st) if st.pending_rows == 0 => break,
            _ if start.elapsed() > Duration::from_secs(10) => panic!("10 秒内没有画完"),
            // 模拟 120 Hz：每帧之间留出 vsync 的时间
            _ => std::thread::sleep(Duration::from_micros(8333)),
        }
    }
    let total = ms(start.elapsed());
    let first = frames[0];
    let max = frames.iter().cloned().fold(0.0, f64::max);
    println!(
        "JSON {{\"cmd\":\"cold\",\"kind\":\"{}\",\"cols\":{},\"rows\":{},\"cell\":[{},{}],\"distinct\":{},\"first_frame_ms\":{:.2},\"max_frame_ms\":{:.2},\"frames\":{},\"all_ready_ms\":{:.1}}}",
        a.kind,
        a.cols,
        a.rows,
        m.cell_w,
        m.cell_h,
        distinct,
        first,
        max,
        frames.len(),
        total
    );
}

/// 进程启动到第一帧画完（离屏）：GPU 初始化、字体、shader 编译、ASCII 预热
fn startup(a: &Args, t_main: Instant) {
    let ctx = GpuContext::new().unwrap();
    let mut r = renderer(a, ctx.clone());
    let mut snap = RenderSnapshot::default();
    snap.reset(a.cols, a.rows);
    let pool: Vec<char> = (0x21u8..0x7f).map(|b| b as char).collect();
    let mut rng = Rng(0x1234_5678_9abc | 1);
    for row in &mut snap.rows {
        randomize_row(&mut row.cells, &mut rng, &pool);
    }
    let mut pane = PaneView::default();
    loop {
        if let FrameOutcome::Presented(_) = r.render(&mut pane, &mut snap) {
            break;
        }
    }
    ctx.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(60)),
        })
        .ok();
    println!(
        "JSON {{\"cmd\":\"startup\",\"cols\":{},\"rows\":{},\"first_frame_ms\":{:.1}}}",
        a.cols,
        a.rows,
        ms(t_main.elapsed())
    );
}

/// 字体初始化（`CoreTextFonts::new`）的耗时：进程里第一次（冷）和紧接着第二次（热）
fn fonts(a: &Args) {
    let cfg = FontConfig {
        family: a.family.clone(),
        size_pt: a.font_pt,
        fallback: a.fallback.clone(),
        language: a.language.clone(),
        ..Default::default()
    };
    let t = Instant::now();
    let fonts = kelp_render::PlatformFonts::new(&cfg, 2.0).unwrap();
    let cold = t.elapsed();
    // 和冷的一样留到计时之后再 drop，计时里不含释放 CoreText 对象
    let t = Instant::now();
    let _warm = kelp_render::PlatformFonts::new(&cfg, 2.0).unwrap();
    let warm = t.elapsed();
    println!(
        "JSON {{\"cmd\":\"fonts\",\"family\":{:?},\"fallback\":{:?},\"language\":{},\"missing\":{:?},\"cold_ms\":{:.2},\"warm_ms\":{:.2}}}",
        a.family,
        a.fallback,
        a.language
            .as_deref()
            .map_or("null".into(), |l| format!("{l:?}")),
        fonts.missing(),
        ms(cold),
        ms(warm)
    );
}

fn main() {
    let t_main = Instant::now();
    let a = args();
    match a.cmd.as_str() {
        "steady" => steady(&a),
        "cold" => cold(&a),
        "startup" => startup(&a, t_main),
        "lock" => lock(&a),
        "fonts" => fonts(&a),
        other => panic!("未知命令 {other}"),
    }
}

/// 带颜色的日志式文本，大约 `mb` MB：每行一个序号、一段彩色的级别、一段 ASCII 和一点中文
fn write_log(path: &std::path::Path, mb: usize) {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let words = [
        "render", "kernel", "glyph", "atlas", "snapshot", "damage", "pty", "中文", "日志",
    ];
    let mut written = 0;
    let mut n = 0u64;
    while written < mb << 20 {
        n += 1;
        let color = 31 + (rng.next() % 6);
        let mut line = format!("{n:>8} \x1b[{color}mINFO\x1b[0m ");
        for _ in 0..12 {
            line.push_str(words[(rng.next() % words.len() as u64) as usize]);
            line.push(' ');
        }
        line.push('\n');
        written += line.len();
        f.write_all(line.as_bytes()).unwrap();
    }
}

struct LockListener(Arc<std::sync::atomic::AtomicBool>);

impl kelp_term::io::PtyListener for LockListener {
    fn wakeup(&self) {}
    fn events(&self, _: Vec<kelp_core::TermEvent>) {}
    fn child_exit(&self, _: Option<std::process::ExitStatus>) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

type Shared = Arc<kelp_term::sync::FairMutex<Box<dyn kelp_core::TerminalCore>>>;

/// 起一个 kelp-vt 内核和 PTY 线程，子进程 `cat path`
fn spawn_cat(
    grid: kelp_core::GridSize,
    path: &std::path::Path,
) -> (Shared, Arc<std::sync::atomic::AtomicBool>) {
    use kelp_term::pty;
    let config = kelp_core::TermConfig {
        size: grid,
        scrollback_bytes: 8 << 20,
        palette: kelp_core::Palette::xterm(),
        identity: kelp_core::Identity {
            name: "Kelp".into(),
            version: "0.1.0".into(),
        },
        clipboard: kelp_core::ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    };
    let core: Box<dyn kelp_core::TerminalCore> = Box::new(kelp_vt::Terminal::new(config));
    let shared: Shared = Arc::new(kelp_term::sync::FairMutex::new(core));
    let options = pty::Options {
        shell: Some(pty::Shell::new(
            "/bin/cat".into(),
            vec![path.display().to_string()],
        )),
        working_directory: None,
        drain_on_exit: true,
        env: Default::default(),
    };
    let size = pty::PtySize {
        num_lines: grid.rows,
        num_cols: grid.cols,
        cell_width: grid.cell_width_px,
        cell_height: grid.cell_height_px,
    };
    let p = pty::new(&options, size).expect("pty");
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (_sender, _thread) =
        kelp_term::io::spawn(p, shared.clone(), LockListener(done.clone()), true)
            .expect("pty 线程");
    (shared, done)
}

fn lock(a: &Args) {
    use std::sync::atomic::Ordering;
    let path = std::env::temp_dir().join(format!("kelp-lock-bench-{}mb.log", a.mb));
    if std::fs::metadata(&path)
        .map(|m| m.len() < (a.mb as u64) << 20)
        .unwrap_or(true)
    {
        write_log(&path, a.mb);
    }
    let bytes = std::fs::metadata(&path).unwrap().len() as f64;
    let ctx = GpuContext::new().expect("gpu");
    let mut r = renderer(a, ctx);
    let mut grid = r.grid_size();
    grid.cols = a.cols;
    grid.rows = a.rows;

    // 基线：主线程不碰内核，只等 cat 结束
    let _ = holds("base");
    let t = Instant::now();
    let (_core, done) = spawn_cat(grid, &path);
    while !done.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(2));
    }
    let base_secs = t.elapsed().as_secs_f64();
    let base_holds = holds("base");

    // 正常出帧：120 Hz 拿锁、取快照、画一帧
    let (core, done) = spawn_cat(grid, &path);
    let mut snap = RenderSnapshot::default();
    let mut pane = PaneView::default();
    let period = Duration::from_micros(8333);
    let (mut wait, mut snapshot, mut draw) = (Vec::new(), Vec::new(), Vec::new());
    let t = Instant::now();
    while !done.load(Ordering::SeqCst) {
        let tick = Instant::now();
        let t0 = Instant::now();
        {
            let mut k = core.lock();
            wait.push(ms(t0.elapsed()));
            let t1 = Instant::now();
            k.snapshot(&mut snap);
            snapshot.push(ms(t1.elapsed()));
        }
        let t2 = Instant::now();
        let _ = r.render(&mut pane, &mut snap);
        snap.damage.clear();
        draw.push(ms(t2.elapsed()));
        if let Some(rest) = period.checked_sub(tick.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    let run_secs = t.elapsed().as_secs_f64();
    let run_holds = holds("run");
    let frames = wait.len();
    let max = |v: &[f64]| v.iter().cloned().fold(0.0, f64::max);
    let wait_max = max(&wait);
    println!(
        "JSON {{\"cmd\":\"lock\",\"cols\":{},\"rows\":{},\"mb\":{:.1},\"frames\":{},\"lock_wait_p50\":{:.3},\"lock_wait_p99\":{:.3},\"lock_wait_max\":{:.3},\"snapshot_p50\":{:.3},\"snapshot_p99\":{:.3},\"draw_p50\":{:.3},\"draw_p99\":{:.3},\"base_mb_s\":{:.1},\"run_mb_s\":{:.1}{}{}}}",
        a.cols,
        a.rows,
        bytes / 1048576.0,
        frames,
        pct(&mut wait, 0.5),
        pct(&mut wait, 0.99),
        wait_max,
        pct(&mut snapshot, 0.5),
        pct(&mut snapshot, 0.99),
        pct(&mut draw, 0.5),
        pct(&mut draw, 0.99),
        bytes / 1048576.0 / base_secs,
        bytes / 1048576.0 / run_secs,
        base_holds,
        run_holds,
    );
}

/// 取走 PTY 线程到目前为止的持锁记录，返回接在 JSON 后面的字段（以逗号开头），同时在 stderr 打一行
/// 给人看。没开 `lock-stats` feature 时返回空串
#[cfg(feature = "lock-stats")]
fn holds(round: &str) -> String {
    let (records, dropped) = kelp_term::lock_stats::take();
    let Some(s) = kelp_term::lock_stats::Summary::of(&records) else {
        return format!(",\"{round}_hold_count\":0");
    };
    eprintln!("{round}: {s}; dropped {dropped}");
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    format!(
        ",\"{round}_hold_count\":{},\"{round}_hold_dropped\":{dropped},\"{round}_hold_wall_p50\":{:.3},\"{round}_hold_wall_p99\":{:.3},\"{round}_hold_wall_max\":{:.3},\"{round}_hold_cpu_p99\":{:.3},\"{round}_hold_cpu_max\":{:.3},\"{round}_hold_off_cpu_p99\":{:.3},\"{round}_hold_off_cpu_max\":{:.3},\"{round}_hold_bytes_p50\":{}",
        s.count,
        ms(s.wall_p50),
        ms(s.wall_p99),
        ms(s.wall_max),
        ms(s.cpu_p99),
        ms(s.cpu_max),
        ms(s.off_cpu_p99),
        ms(s.off_cpu_max),
        s.bytes_p50,
    )
}

#[cfg(not(feature = "lock-stats"))]
fn holds(_round: &str) -> String {
    String::new()
}
