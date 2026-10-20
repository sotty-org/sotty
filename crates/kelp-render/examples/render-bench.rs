//! 离屏压测，口径与 render-proto 的 `bench --offscreen` 一致，方便两边交错跑、直接对比（§8）。
//! 不开窗口。每次运行输出一行 JSON（前缀 `JSON `）。
//!
//!   render-bench steady --cols 400 --rows 120 --font-size 10 --offscreen 4800x2880 --mode full|line|scroll [--secs 4]
//!   render-bench cold --kind cjk|emoji|sym [--cols 200 --rows 50 --font-size 12 --offscreen 2800x1400]
//!   render-bench startup
//!
//! 内容生成与原型相同：xorshift64* 同一个种子，ASCII 随机字符、随机 truecolor 前景、背景取 1/3 亮度、随机粗斜体。

use std::sync::Arc;
use std::time::{Duration, Instant};

use kelp_core::{Cell, CellFlags, Color, RenderSnapshot, Rgb};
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
    let mut snap = RenderSnapshot::default();
    snap.reset(a.cols, a.rows);
    let mut pane = PaneView::default();
    let pool: Vec<char> = (0x21u8..0x7f).map(|b| b as char).collect();
    let mut rng = Rng(0x1234_5678_9abc | 1);
    for row in &mut snap.rows {
        randomize_row(&mut row.cells, &mut rng, &pool);
    }
    let rect = r.window_rect();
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
            match a.mode.as_str() {
                // cat 大文件：每帧整屏上移一行，底部露出一行新内容（走行槽滚动，§5.2）
                "scroll" => {
                    snap.scroll_rows(1);
                    let last = a.rows as usize - 1;
                    randomize_row(&mut snap.rows[last].cells, &mut rng, &pool);
                }
                "line" => {
                    let rr = line % a.rows as usize;
                    line += 1;
                    randomize_row(&mut snap.rows[rr].cells, &mut rng, &pool);
                    snap.damage.mark_row(rr);
                }
                _ => {
                    for (rr, row) in snap.rows.iter_mut().enumerate() {
                        randomize_row(&mut row.cells, &mut rng, &pool);
                        snap.damage.mark_row(rr);
                    }
                }
            }
        }
        let tb = Instant::now();
        let mut f = r.begin_frame();
        let st = f.pane(&mut pane, &mut snap, rect);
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
            upload += st.upload_bytes;
        }
        n += 1;
    }
    let frames = build.len().max(1);
    let fps = frame.len() as f64 / (frame.iter().sum::<f64>() / 1000.0).max(1e-9);
    println!(
        "JSON {{\"cmd\":\"steady\",\"mode\":\"{}\",\"cols\":{},\"rows\":{},\"cell\":[{},{}],\"surface\":[{},{}],\"frames\":{},\"fps\":{:.1},\"frame_p50\":{:.3},\"frame_p99\":{:.3},\"build_upload_p50\":{:.4},\"build_upload_p99\":{:.4},\"gpu_wait_p50\":{:.3},\"upload_kb_per_frame\":{:.2}}}",
        a.mode,
        a.cols,
        a.rows,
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

fn main() {
    let t_main = Instant::now();
    let a = args();
    match a.cmd.as_str() {
        "steady" => steady(&a),
        "cold" => cold(&a),
        "startup" => startup(&a, t_main),
        other => panic!("未知命令 {other}"),
    }
}
