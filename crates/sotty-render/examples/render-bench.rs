//! 离屏压测，口径与 render-proto 的 `bench --offscreen` 一致，方便两边交错跑、直接对比（§8）。
//! 不开窗口。每次运行输出一行 JSON（前缀 `JSON `）。
//!
//!   render-bench steady --cols 400 --rows 120 --font-size 10 --offscreen 4800x2880 --mode full|line|scroll|static [--secs 4] [--panes 1|2|4] [--opacity 1] [--content random|sparse|ascii|cjk|urls] [--links] [--probe all|bg|text] [--compact]
//!   render-bench cold --kind cjk|emoji|sym [--cols 200 --rows 50 --font-size 12 --offscreen 2800x1400]
//!   render-bench startup
//!   render-bench lock [--cols 200 --rows 50 --offscreen 2800x1400] [--mb 64] [--stall-ms 0 --stall-every 12] [--type-hz 0] [--load 0] [--pty-qos default|initiated|interactive] [--lease wide|narrow] [--role app|cli]
//!   render-bench fonts [--family Menlo] [--fallback 'PingFang SC,Foo'] [--font-size 12] [--language zh-Hans]
//!   render-bench drag --phase steady|configure|upload|composite ...（拖 tab 时 chrome 层盖住整个 view 的开销，见 render-bench/drag.rs）
//!
//! `--panes`：分屏。2 是左右各一半，4 是 2x2；每个 pane 的网格按它的矩形算（`grid_size_for`），
//! 这时不看 `--cols`、`--rows`。full、scroll 每帧所有 pane 都变（几个 pane 同时刷屏）；line 只改第一个
//! pane 的一行（在一个 pane 里打字，别的不动）。
//!
//! `--content`：屏幕内容。random（默认）是随机 ASCII、随机前景和背景色，每格都有背景和字形；sparse 是
//! 提示符加十来行输出，其余空白；ascii 是满屏 ASCII；cjk 是满屏汉字（每个占两格，后一格是 spacer）。
//! urls 是满屏网址（每行几个固定位置的 `https://…`，编号每次重新生成）。
//! 后四种都用默认前景、背景色，背景段全是空槽。`--mode static` 内容不变、每帧照画，等字形都画好
//! （连续 10 帧没有占位）才开始计时，只看 GPU 的开销；full 每帧按 `--content` 重新生成整屏；scroll、
//! line 只支持 random。
//!
//! 空槽的 GPU 开销（§8）：带 `--features gpu-timing` 编译时，整帧 pass 前后写 GPU 时间戳，JSON 里多出
//! `gpu_pass_p50/p99`（GPU 上的时间，不是 CPU 等的墙钟）和要画的背景段、文字段实例数及其中的空槽数。
//! `--probe bg|text` 只画背景段或文字段，`--compact` 把空槽挤掉再画（上限对照），见 sotty-render 的
//! `gpu_timing`。
//!
//! `--links`：每帧把认出来的链接交给渲染端（`PaneView::set_url_spans`），和 app 一样，内容变了就换一个
//! generation。urls 内容给每个网址的列区间，别的内容给空的一份。不带时不调，作对照
//! （`docs/design/url-detect.md` §4.3）。scroll 支持 random 和 urls。
//!
//! `--opacity`：默认背景的不透明度（`RenderConfig::background_opacity`）。离屏只量得到渲染器这边的开销，
//! 窗口合成（WindowServer）多出来的开销要开真实窗口量，见 sotty-render.md §7.6。
//!
//! `fonts`：字体初始化（`CoreTextFonts::new`）的耗时，进程里第一次和紧接着的第二次。`--language` 是回退字体
//! 按哪种语言挑（默认 zh-Hans），给空字符串表示不指定。
//!
//! `lock`：真实的 PTY 线程（sotty-term）+ sotty-vt 内核，子进程 `cat` 一个带颜色的大文件；主线程按
//! 120 Hz 拿内核锁、取快照、离屏画一帧，记录拿锁的等待时间（§9 内核锁争用）。同一次运行里先跑一轮
//! 主线程不取快照的基线，比较两轮的吞吐量。带 `--features lock-stats` 编译时，再输出 PTY 线程每次
//! 持锁的墙钟时长、CPU 时间和被挤下 CPU 的时间（sotty-term 的 `lock_stats`），两轮各一组（`base_hold_*`、
//! `run_hold_*`）。
//!
//! 优先级反转（§9.1）：主线程设成 user-interactive，和 app 的主线程一样。`--load N` 另起 N 个 default
//! QoS 的忙循环线程，两轮都开着，人为把 CPU 占满。`--pty-qos` 在 PTY 线程起来以后把它的 QoS 抬到
//! user-initiated 或 user-interactive（`pthread_override_qos_class_start_np`，只抬不降），不改
//! sotty-term。macOS 上 PTY 线程自己起来就是 user-initiated（sotty-term 的 `set_pty_thread_qos`），
//! `default` 就是不再另外抬。主线程拿锁拆成两步记：先等 lease（PTY 线程整个读、解析的循环都占着它），再等数据锁。
//! 另外记主线程每帧醒来晚了多少（`main_late_*`），以及取快照加画一帧期间被挤下 CPU 的时间
//! （墙钟减本线程 CPU 时间，`main_off_cpu_*`）。每轮开头记 loadavg。`lock-stats` 下还输出 PTY 线程
//! 每次占着 lease 的时长（`{base,run}_lease_*`）；`--lease narrow` 打开 sotty-term 的实验开关，PTY 线程
//! 要拿数据锁时才占 lease（`lock_stats::set_narrow_lease`，只有 `lock-stats` 下能用）。
//!
//! `--role app`（默认）先把进程的 task role 设成前台 app。从终端起的进程 role 是 unspecified，
//! user-initiated、user-interactive 都被压在 default 的优先级 31 上，上面这些 QoS 都不生效；
//! `--role cli` 就是这种情形（从终端 `cargo run` 起 Sotty 时一样）。JSON 里的 `main_pri`、`pty_pri`、
//! `load_pri` 是三类线程实际的调度优先级；`pty_pri` 等 PTY 线程把自己设成 user-initiated（以及
//! `--pty-qos` 抬过）以后再读。
//!
//! `lock --stall-ms N`：出帧那一轮每 `--stall-every` 帧，主线程拿着锁多待 N 毫秒（模拟改窗口大小时
//! 重排、长时间的主线程操作）。PTY 线程这段时间读不进内核，积压最多 1 MiB，放锁后分几次持锁、每次
//! 最多 64 KB 解析掉（§9.2）。`--type-hz H`：两轮都每秒往 PTY 写 H 次 BEL，子进程里另一个 `cat` 把输入原样写回（终端
//! 关掉回显和行缓冲），记下写出到内核报出 Bell 事件的时间。每个 BEL 后面跟一个设标题的序列：同一次
//! feed 里连着的 BEL 只报一个 Bell，负载大时两次回显可能落进同一次 feed，中间隔着 Title 事件就不合并，
//! 第 i 次写出仍然配第 i 个 Bell。量的是近似"持续输出时打字"的回显延迟（不含
//! 画帧）。不用 tty 自己的回显：输出队列被 cat 灌满时，tty 的回显会丢（实测 34 个只回来 8–11 个），
//! 进程写回的会排队等。
//!
//! 内容生成与原型相同：xorshift64* 同一个种子，ASCII 随机字符、随机 truecolor 前景、背景取 1/3 亮度、随机粗斜体。

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::{Cell, CellFlags, Color, RenderSnapshot, Rgb};
use sotty_render::ui::Rect;
use sotty_render::{FontConfig, FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};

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
    load: usize,
    pty_qos: String,
    lease: String,
    role: String,
    content: String,
    links: bool,
    probe: String,
    compact: bool,
    stall_ms: f64,
    stall_every: usize,
    type_hz: f64,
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
        load: 0,
        pty_qos: "default".into(),
        lease: "wide".into(),
        role: "app".into(),
        content: "random".into(),
        links: false,
        probe: "all".into(),
        compact: false,
        stall_ms: 0.0,
        stall_every: 12,
        type_hz: 0.0,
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
            "--content" => a.content = v(),
            "--links" => a.links = true,
            "--probe" => a.probe = v(),
            "--compact" => a.compact = true,
            "--mb" => a.mb = v().parse().unwrap(),
            "--stall-ms" => a.stall_ms = v().parse().unwrap(),
            "--stall-every" => a.stall_every = v().parse::<usize>().unwrap().max(1),
            "--type-hz" => a.type_hz = v().parse().unwrap(),
            "--load" => a.load = v().parse().unwrap(),
            "--pty-qos" => a.pty_qos = v(),
            "--lease" => a.lease = v(),
            "--role" => a.role = v(),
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

/// `--content urls` 每行重复的一段：网址在 4..41 列，编号 4 位
const URL_UNIT: &str = "see https://example.com/items/0000?page=2 ok ";
const URL_START: usize = 4;
const URL_LEN: usize = 37;

/// 一行网址，编号随机，位置固定（见 [`url_spans`]）
fn url_row(cells: &mut [Cell], rng: &mut Rng) {
    let unit: Vec<char> = URL_UNIT.chars().collect();
    for (i, cell) in cells.iter_mut().enumerate() {
        let k = i % unit.len();
        let ch = if (URL_START + 26..URL_START + 30).contains(&k) {
            char::from(b'0' + (rng.next() % 10) as u8)
        } else {
            unit[k]
        };
        *cell = Cell {
            ch,
            ..Cell::default()
        };
    }
}

/// urls 内容里每个整段落在行里的网址的列区间，id 按位置编
fn url_spans(cols: u16, rows: u16) -> Vec<sotty_render::UrlSpan> {
    let unit = URL_UNIT.chars().count();
    let mut out = Vec::new();
    for row in 0..rows {
        let mut start = URL_START;
        while start + URL_LEN <= cols as usize {
            out.push(sotty_render::UrlSpan {
                row,
                start_col: start as u16,
                end_col: (start + URL_LEN - 1) as u16,
                id: u32::from(row) * 1000 + start as u32,
            });
            start += unit;
        }
    }
    out
}

/// `--content` 生成一屏。random 和以前一样；其余四种用默认颜色，见模块文档
fn fill_screen(snap: &mut RenderSnapshot, content: &str, rng: &mut Rng, pool: &[char]) {
    let blank = |cells: &mut [Cell]| cells.fill(Cell::default());
    let text = |ch: char| Cell {
        ch,
        ..Cell::default()
    };
    let cols = snap.cols as usize;
    match content {
        "random" => {
            for row in &mut snap.rows {
                randomize_row(&mut row.cells, rng, pool);
            }
        }
        "ascii" => {
            for row in &mut snap.rows {
                for cell in &mut row.cells {
                    *cell = text(pool[(rng.next() as usize >> 3) % pool.len()]);
                }
            }
        }
        "cjk" => {
            for row in &mut snap.rows {
                blank(&mut row.cells);
                for pair in row.cells.as_chunks_mut::<2>().0 {
                    // 常用区的前 500 个，图集放得下
                    let ch = char::from_u32(0x4E00 + (rng.next() >> 3) as u32 % 500).unwrap();
                    pair[0] = Cell {
                        flags: CellFlags::WIDE,
                        ..text(ch)
                    };
                    pair[1] = Cell {
                        flags: CellFlags::WIDE_SPACER,
                        ..text(' ')
                    };
                }
            }
        }
        // 一般的提示符加几行输出：第 0 行提示符和命令，接着 10 行长短不一的输出（单词之间有空格），
        // 再一行提示符，其余空白
        "sparse" => {
            for row in &mut snap.rows {
                blank(&mut row.cells);
            }
            let put = |row: &mut [Cell], s: &str| {
                for (cell, ch) in row.iter_mut().zip(s.chars()) {
                    *cell = text(ch);
                }
            };
            let prompt = "henry@mac ~/src/sotty % ";
            put(&mut snap.rows[0].cells, &format!("{prompt}ls -la crates"));
            for r in 1..=10 {
                let len = (40 + rng.next() % 61) as usize;
                let line: String = (0..len.min(cols))
                    .map(|_| match rng.next() % 7 {
                        0 => ' ',
                        _ => pool[(rng.next() as usize >> 3) % pool.len()],
                    })
                    .collect();
                put(&mut snap.rows[r].cells, &line);
            }
            put(&mut snap.rows[11].cells, prompt);
        }
        "urls" => {
            for row in &mut snap.rows {
                url_row(&mut row.cells, rng);
            }
        }
        other => panic!("--content 只认 random、sparse、ascii、cjk、urls，收到 {other}"),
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
            fill_screen(&mut snap, &a.content, &mut rng, &pool);
            (snap, PaneView::default(), rect)
        })
        .collect();
    let (cols, rows) = (panes[0].0.cols, panes[0].0.rows_count);
    assert!(
        a.content == "random"
            || matches!(a.mode.as_str(), "full" | "static")
            || (a.mode == "scroll" && a.content == "urls"),
        "--mode line 只支持 --content random，scroll 只支持 random、urls"
    );
    // 每个 pane 一份链接的列区间（urls 以外是空的），generation 每次内容变了加一
    let spans: Vec<Vec<sotty_render::UrlSpan>> = panes
        .iter()
        .map(|(snap, _, _)| {
            if a.content == "urls" {
                url_spans(snap.cols, snap.rows_count)
            } else {
                Vec::new()
            }
        })
        .collect();
    let mut generation = 0u64;
    #[cfg(feature = "gpu-timing")]
    {
        use sotty_render::gpu_timing::{Probe, Segments};
        let segments = match a.probe.as_str() {
            "all" => Segments::All,
            "bg" => Segments::Bg,
            "text" => Segments::Text,
            other => panic!("--probe 只认 all、bg、text，收到 {other}"),
        };
        let timestamps = r.set_gpu_probe(Probe {
            segments,
            compact: a.compact,
        });
        assert!(timestamps, "设备不支持时间戳查询，量不了 GPU 时间");
    }
    #[cfg(not(feature = "gpu-timing"))]
    assert!(
        a.probe == "all" && !a.compact,
        "--probe、--compact 要带 --features gpu-timing 编译"
    );
    // static：先画到字形都就绪（连续 10 帧没有占位），再开始计时
    if a.mode == "static" {
        let (mut settled, t) = (0, Instant::now());
        while settled < 10 {
            assert!(t.elapsed() < Duration::from_secs(30), "字形 30 秒还没画好");
            let mut f = r.begin_frame();
            let mut pending = 0;
            for (snap, pane, rect) in &mut panes {
                pending += f.pane(pane, snap, *rect).pending_rows;
            }
            f.present();
            ctx.device
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(Duration::from_secs(60)),
                })
                .ok();
            #[cfg(feature = "gpu-timing")]
            let _ = r.last_pass_gpu_ms();
            settled = if pending == 0 { settled + 1 } else { 0 };
        }
    }
    #[cfg(feature = "gpu-timing")]
    let mut gpu_pass = Vec::new();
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
                        if a.content == "urls" {
                            url_row(&mut snap.rows[rows - 1].cells, &mut rng);
                        } else {
                            randomize_row(&mut snap.rows[rows - 1].cells, &mut rng, &pool);
                        }
                    }
                    "line" if k == 0 => {
                        let rr = line % rows;
                        line += 1;
                        randomize_row(&mut snap.rows[rr].cells, &mut rng, &pool);
                        snap.damage.mark_row(rr);
                    }
                    "line" | "static" => {}
                    _ => {
                        fill_screen(snap, &a.content, &mut rng, &pool);
                        for rr in 0..rows {
                            snap.damage.mark_row(rr);
                        }
                    }
                }
            }
        }
        let tb = Instant::now();
        // app 每次内容变了（滚动也算，链接挪了行）都给新的一份；static 不变
        if a.links {
            if a.mode != "static" || n == 0 {
                generation += 1;
            }
            for ((_, pane, _), spans) in panes.iter_mut().zip(&spans) {
                pane.set_url_spans(generation, spans);
            }
        }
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
        #[cfg(feature = "gpu-timing")]
        let pass = r.last_pass_gpu_ms();
        if n > WARMUP_FRAMES {
            build.push(ms(bt));
            gpu.push(ms(gw));
            upload += bytes;
            #[cfg(feature = "gpu-timing")]
            gpu_pass.extend(pass);
        }
        n += 1;
    }
    let frames = build.len().max(1);
    let fps = frame.len() as f64 / (frame.iter().sum::<f64>() / 1000.0).max(1e-9);
    #[cfg(feature = "gpu-timing")]
    let timing = {
        let mut s = sotty_render::gpu_timing::SlotCounts::default();
        for (_, pane, _) in &panes {
            let c = pane.slot_counts();
            s.bg += c.bg;
            s.bg_empty += c.bg_empty;
            s.text += c.text;
            s.text_empty += c.text_empty;
        }
        format!(
            ",\"gpu_pass_n\":{},\"gpu_pass_p50\":{:.4},\"gpu_pass_p99\":{:.4},\"bg_slots\":{},\"bg_empty\":{},\"text_slots\":{},\"text_empty\":{}",
            gpu_pass.len(),
            pct(&mut gpu_pass.clone(), 0.5),
            pct(&mut gpu_pass, 0.99),
            s.bg,
            s.bg_empty,
            s.text,
            s.text_empty,
        )
    };
    #[cfg(not(feature = "gpu-timing"))]
    let timing = String::new();
    println!(
        "JSON {{\"cmd\":\"steady\",\"links\":{},\"content\":\"{}\",\"probe\":\"{}\",\"compact\":{},\"mode\":\"{}\",\"panes\":{},\"opacity\":{},\"cols\":{},\"rows\":{},\"cell\":[{},{}],\"surface\":[{},{}],\"frames\":{},\"fps\":{:.1},\"frame_p50\":{:.3},\"frame_p99\":{:.3},\"build_upload_p50\":{:.4},\"build_upload_p99\":{:.4},\"gpu_wait_p50\":{:.3},\"upload_kb_per_frame\":{:.2}{}}}",
        a.links,
        a.content,
        a.probe,
        a.compact,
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
        upload as f64 / frames as f64 / 1024.0,
        timing,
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
    let fonts = sotty_render::PlatformFonts::new(&cfg, 2.0).unwrap();
    let cold = t.elapsed();
    // 和冷的一样留到计时之后再 drop，计时里不含释放 CoreText 对象
    let t = Instant::now();
    let _warm = sotty_render::PlatformFonts::new(&cfg, 2.0).unwrap();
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

#[cfg(target_os = "macos")]
#[path = "render-bench/drag.rs"]
mod drag;

fn main() {
    let t_main = Instant::now();
    #[cfg(target_os = "macos")]
    if std::env::args().nth(1).as_deref() == Some("drag") {
        return drag::run();
    }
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

/// 子进程退出的标志，以及每次 Bell 事件到达的时刻（`--type-hz`）、`cat path` 结束的标志
struct LockListener(
    Arc<std::sync::atomic::AtomicBool>,
    Bells,
    Arc<std::sync::atomic::AtomicBool>,
);

/// `--type-hz` 时 `cat path` 结束后子进程输出的标题，见 [`spawn_cat`]
const END_TITLE: &str = "sotty-bench-end";

/// `--type-hz` 每次写的：BEL 后面跟一个设标题的序列，隔开回显里相邻的两个 BEL，见模块说明
const TYPED: &[u8] = b"\x07\x1b]2;k\x1b\\";

type Bells = Arc<std::sync::Mutex<Vec<Instant>>>;

impl sotty_term::io::PtyListener for LockListener {
    fn wakeup(&self) {}
    fn events(&self, events: Vec<sotty_core::TermEvent>) {
        let now = Instant::now();
        let n = events
            .iter()
            .filter(|e| matches!(e, sotty_core::TermEvent::Bell))
            .count();
        if n > 0 {
            self.1.lock().unwrap().extend(std::iter::repeat_n(now, n));
        }
        if events
            .iter()
            .any(|e| matches!(e, sotty_core::TermEvent::Title(t) if t == END_TITLE))
        {
            self.2.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    fn child_exit(&self, _: Option<std::process::ExitStatus>) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

type Shared = Arc<sotty_term::sync::FairMutex<Box<dyn sotty_core::TerminalCore>>>;

/// QoS 的几档（`sys/qos.h`）。
#[cfg(target_os = "macos")]
mod qos {
    pub const USER_INTERACTIVE: u32 = 0x21;
    pub const USER_INITIATED: u32 = 0x19;

    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos: u32, rel: i32) -> i32;
        fn pthread_get_qos_class_np(thread: Pthread, qos: *mut u32, rel: *mut i32) -> i32;
        fn pthread_override_qos_class_start_np(
            thread: Pthread,
            qos: u32,
            rel: i32,
        ) -> *mut std::ffi::c_void;
        fn clock_gettime(clock: i32, ts: *mut Timespec) -> i32;
        static mach_task_self_: u32;
        fn task_policy_set(task: u32, flavor: u32, info: *const i32, count: u32) -> i32;
        fn pthread_mach_thread_np(thread: Pthread) -> u32;
        fn pthread_self() -> Pthread;
        fn thread_info(thread: u32, flavor: u32, info: *mut i32, count: *mut u32) -> i32;
    }

    /// 把进程的 task role 设成前台 app（`TASK_CATEGORY_POLICY` = 1，`TASK_FOREGROUND_APPLICATION` = 1）。
    /// 从终端或 agent 起的进程 role 是 unspecified，user-initiated、user-interactive 都被压在
    /// default 的优先级 31 上（实测）；由 LaunchServices 起的 app 是前台 role，user-interactive 是 47。
    /// 不设的话量出来的是同优先级的时间片轮转，不是 app 里的情形。
    pub fn set_foreground_role() {
        // SAFETY: 只改本进程的 task policy；role 是一个 i32。
        let rc = unsafe { task_policy_set(mach_task_self_, 1, &1, 1) };
        assert_eq!(rc, 0, "task_policy_set");
    }

    /// 线程现在的调度优先级（`THREAD_EXTENDED_INFO` 的 `pth_curpri`），`None` 是当前线程。
    pub fn cur_pri(thread: Option<Pthread>) -> i32 {
        // thread_extended_info：两个 u64、八个 i32、64 字节的名字，共 28 个 natural_t；
        // pth_curpri 是第 10 个 i32（下标 9）。
        let mut info = [0i32; 28];
        let mut count = 28u32;
        // SAFETY: pthread_mach_thread_np 不加引用；info 是 28 个 natural_t 的缓冲。
        let rc = unsafe {
            let port = pthread_mach_thread_np(thread.unwrap_or_else(|| pthread_self()));
            thread_info(port, 5, info.as_mut_ptr(), &mut count)
        };
        if rc == 0 { info[9] } else { -1 }
    }

    type Pthread = std::os::unix::thread::RawPthread;

    #[repr(C)]
    struct Timespec {
        sec: i64,
        nsec: i64,
    }

    /// 本线程的 QoS。
    pub fn set_self(qos: u32) {
        // SAFETY: 只改本线程的 QoS。
        let rc = unsafe { pthread_set_qos_class_self_np(qos, 0) };
        assert_eq!(rc, 0, "pthread_set_qos_class_self_np");
    }

    /// 线程现在的 QoS 档（不含 override）。
    pub fn class(thread: Pthread) -> u32 {
        let (mut qos, mut rel) = (0, 0);
        // SAFETY: thread 是活着的线程，两个出参都有效。
        let rc = unsafe { pthread_get_qos_class_np(thread, &mut qos, &mut rel) };
        assert_eq!(rc, 0, "pthread_get_qos_class_np");
        qos
    }

    /// 把别的线程的 QoS 抬到 `qos`，直到进程结束（override 不撤）。
    pub fn raise(thread: Pthread, qos: u32) {
        // SAFETY: thread 是活着的线程（JoinHandle 还在调用方手里）。
        let o = unsafe { pthread_override_qos_class_start_np(thread, qos, 0) };
        assert!(!o.is_null(), "pthread_override_qos_class_start_np");
    }

    /// 本线程到目前为止用掉的 CPU 时间（`CLOCK_THREAD_CPUTIME_ID` 是 16）。
    pub fn thread_cpu() -> std::time::Duration {
        let mut ts = Timespec { sec: 0, nsec: 0 };
        // SAFETY: 只写 ts。
        unsafe { clock_gettime(16, &mut ts) };
        std::time::Duration::new(ts.sec as u64, ts.nsec as u32)
    }
}

/// 本线程到目前为止用掉的 CPU 时间。只在 macOS 上量，别处是 0（被挤下 CPU 的时间就等于墙钟）。
fn thread_cpu() -> Duration {
    #[cfg(target_os = "macos")]
    return qos::thread_cpu();
    #[cfg(not(target_os = "macos"))]
    Duration::ZERO
}

/// `--pty-qos` 的值换成 QoS 档，default 是不抬。
#[cfg(target_os = "macos")]
fn pty_qos(name: &str) -> Option<u32> {
    match name {
        "default" => None,
        "initiated" => Some(qos::USER_INITIATED),
        "interactive" => Some(qos::USER_INTERACTIVE),
        other => panic!("--pty-qos 只认 default、initiated、interactive，收到 {other}"),
    }
}

/// N 个忙循环线程，`stop` 置位时退出。
fn start_load(
    n: usize,
    stop: &Arc<std::sync::atomic::AtomicBool>,
) -> Vec<std::thread::JoinHandle<()>> {
    (0..n)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut x = 0u64;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                    std::hint::black_box(x);
                }
            })
        })
        .collect()
}

fn loadavg() -> String {
    std::process::Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// 起一个 sotty-vt 内核和 PTY 线程，子进程 `cat path`。`typing` 时另起一个 `cat` 把输入原样写回
/// （`stty -icanon -echo`），往 PTY 写的 BEL 回来时内核报 Bell 事件。`cat path` 结束后先输出
/// 标题 [`END_TITLE`]，打字那边看到就停，再等 0.5 秒才停掉回显的 `cat`：马上停的话，最后发出的
/// BEL 没人回显，算成丢了（2026-10-23 一次 35 个只回来 34 个）
struct Cat {
    core: Shared,
    done: Arc<std::sync::atomic::AtomicBool>,
    bells: Bells,
    /// 收到了 [`END_TITLE`]
    ended: Arc<std::sync::atomic::AtomicBool>,
    sender: sotty_term::io::PtySender,
    /// PTY 线程起来、抬完 QoS 以后的调度优先级（macOS 以外是 -1）
    pty_pri: i32,
}

fn spawn_cat(a: &Args, grid: sotty_core::GridSize, path: &std::path::Path, typing: bool) -> Cat {
    use sotty_term::pty;
    let config = sotty_core::TermConfig {
        size: grid,
        scrollback_bytes: 8 << 20,
        palette: sotty_core::Palette::xterm(),
        identity: sotty_core::Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: sotty_core::ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    };
    let core: Box<dyn sotty_core::TerminalCore> = Box::new(sotty_vt::Terminal::new(config));
    let shared: Shared = Arc::new(sotty_term::sync::FairMutex::new(core));
    let options = pty::Options {
        shell: Some(if typing {
            pty::Shell::new(
                "/bin/sh".into(),
                vec![
                    "-c".into(),
                    concat!(
                        "stty -icanon -echo min 1 && exec 3<&0 && ",
                        r#"{ /bin/cat <&3 & c=$!; /bin/cat "$0"; s=$?; "#,
                        r#"printf '\033]2;sotty-bench-end\033\\'; sleep 0.5; kill $c; exit $s; }"#
                    )
                    .into(),
                    path.display().to_string(),
                ],
            )
        } else {
            pty::Shell::new("/bin/cat".into(), vec![path.display().to_string()])
        }),
        working_directory: None,
        drain_on_exit: true,
        ..Default::default()
    };
    let size = pty::PtySize {
        num_lines: grid.rows,
        num_cols: grid.cols,
        cell_width: grid.cell_width_px,
        cell_height: grid.cell_height_px,
    };
    let p = pty::new(&options, size).expect("pty");
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let bells = Bells::default();
    let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (sender, thread) = sotty_term::io::spawn(
        p,
        shared.clone(),
        LockListener(done.clone(), bells.clone(), ended.clone()),
        true,
    )
    .expect("pty 线程");
    #[cfg(target_os = "macos")]
    let pri = {
        use std::os::unix::thread::JoinHandleExt;
        // PTY 线程起来以后才把自己设成 user-initiated（sotty-term 的 `set_pty_thread_qos`），
        // spawn 一返回就读，多半读到设之前的优先级
        let deadline = Instant::now() + Duration::from_secs(1);
        while qos::class(thread.as_pthread_t()) != qos::USER_INITIATED {
            assert!(
                Instant::now() < deadline,
                "PTY 线程 1 s 内没有设成 user-initiated"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(q) = pty_qos(&a.pty_qos) {
            qos::raise(thread.as_pthread_t(), q);
        }
        qos::cur_pri(Some(thread.as_pthread_t()))
    };
    #[cfg(not(target_os = "macos"))]
    let pri = {
        let _ = (a, thread);
        -1
    };
    Cat {
        core: shared,
        done,
        bells,
        ended,
        sender,
        pty_pri: pri,
    }
}

/// `--type-hz`：到点了就往 PTY 写一个 BEL 加 [`TYPED`] 里的标题序列，记下时刻。`cat path` 结束以后不再写
struct Typist {
    period: Option<Duration>,
    next: Instant,
    sent: Vec<Instant>,
}

impl Typist {
    fn new(hz: f64) -> Typist {
        Typist {
            period: (hz > 0.0).then(|| Duration::from_secs_f64(1.0 / hz)),
            next: Instant::now(),
            sent: Vec::new(),
        }
    }

    fn poll(&mut self, cat: &Cat) {
        let Some(period) = self.period else { return };
        if cat.ended.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let now = Instant::now();
        if now >= self.next {
            self.next = now + period;
            self.sent.push(now);
            cat.sender
                .send(sotty_term::io::PtyMsg::Input(std::borrow::Cow::Borrowed(
                    TYPED,
                )))
                .unwrap();
        }
    }

    /// 第 i 次写出配第 i 个 Bell，返回接在 JSON 后面的字段（以逗号开头）。没开时返回空串。
    /// 个数对不上（丢了或多了 Bell）时只报个数
    fn json(&self, round: &str, cat: &Cat) -> String {
        if self.period.is_none() {
            return String::new();
        }
        let bells = cat.bells.lock().unwrap();
        let mut f = format!(
            ",\"{round}_typed\":{},\"{round}_bells\":{}",
            self.sent.len(),
            bells.len()
        );
        if bells.len() == self.sent.len() && !bells.is_empty() {
            let mut echo: Vec<f64> = self
                .sent
                .iter()
                .zip(bells.iter())
                .map(|(s, b)| ms(b.saturating_duration_since(*s)))
                .collect();
            let max = echo.iter().cloned().fold(0.0, f64::max);
            f += &format!(
                ",\"{round}_echo_p50\":{:.3},\"{round}_echo_p99\":{:.3},\"{round}_echo_max\":{:.3}",
                pct(&mut echo, 0.5),
                pct(&mut echo, 0.99),
                max
            );
        }
        f
    }
}

fn lock(a: &Args) {
    use std::sync::atomic::Ordering;
    let path = std::env::temp_dir().join(format!("sotty-lock-bench-{}mb.log", a.mb));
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
    // `--role app`（默认）：和 LaunchServices 起的 app 一样是前台 role，QoS 才真的分出高低；
    // `--role cli` 保持终端里起的样子（见 `qos::set_foreground_role`）。
    #[cfg(target_os = "macos")]
    match a.role.as_str() {
        "app" => qos::set_foreground_role(),
        "cli" => {}
        other => panic!("--role 只认 app、cli，收到 {other}"),
    }
    #[cfg(target_os = "macos")]
    qos::set_self(qos::USER_INTERACTIVE);
    set_lease(&a.lease);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let loaders = start_load(a.load, &stop);
    // 主线程和一个忙线程实际的调度优先级，写进 JSON，证明 QoS 生效了。
    #[cfg(target_os = "macos")]
    let (main_pri, load_pri) = {
        use std::os::unix::thread::JoinHandleExt;
        let load = loaders
            .first()
            .map_or(-1, |l| qos::cur_pri(Some(l.as_pthread_t())));
        (qos::cur_pri(None), load)
    };
    #[cfg(not(target_os = "macos"))]
    let (main_pri, load_pri) = (-1, -1);

    let typing = a.type_hz > 0.0;

    // 基线：主线程不碰内核，只等 cat 结束
    let _ = holds("base");
    let base_loadavg = loadavg();
    let t = Instant::now();
    let cat = spawn_cat(a, grid, &path, typing);
    let mut typist = Typist::new(a.type_hz);
    while !cat.done.load(Ordering::SeqCst) {
        typist.poll(&cat);
        std::thread::sleep(Duration::from_millis(2));
    }
    let base_secs = t.elapsed().as_secs_f64();
    let base_holds = holds("base");
    let base_typing = typist.json("base", &cat);

    // 正常出帧：120 Hz 拿锁、取快照、画一帧；`--stall-ms` 时隔几帧多拿着锁待一会儿
    let run_loadavg = loadavg();
    let cat = spawn_cat(a, grid, &path, typing);
    let pty_pri = cat.pty_pri;
    let mut typist = Typist::new(a.type_hz);
    let mut snap = RenderSnapshot::default();
    let mut pane = PaneView::default();
    let period = Duration::from_micros(8333);
    let (mut wait, mut lease_wait, mut snapshot, mut draw) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut late, mut off_cpu) = (Vec::new(), Vec::new());
    // 停顿之后那一帧的拿锁等待：积压一次解析完时，等的就是这一次持锁
    let mut after_stall = Vec::new();
    let stall = Duration::from_secs_f64(a.stall_ms / 1e3);
    let t = Instant::now();
    let mut due = t;
    while !cat.done.load(Ordering::SeqCst) {
        typist.poll(&cat);
        let tick = Instant::now();
        let frame = wait.len();
        late.push(ms(tick.saturating_duration_since(due)));
        due = tick + period;
        let t0 = Instant::now();
        let (t1, cpu1);
        // `--stall-ms` 故意睡的时间，不算被挤下 CPU，也不算下一帧晚醒
        let mut slept = Duration::ZERO;
        {
            // 和 `FairMutex::lock` 一样先 lease 再数据锁，只是两段分开计时。
            let lease = cat.core.lease();
            lease_wait.push(ms(t0.elapsed()));
            let mut k = cat.core.lock_unfair();
            drop(lease);
            let w = ms(t0.elapsed());
            wait.push(w);
            if a.stall_ms > 0.0 && frame > 0 && (frame - 1) % a.stall_every == 0 {
                after_stall.push(w);
            }
            t1 = Instant::now();
            cpu1 = thread_cpu();
            k.snapshot(&mut snap);
            snapshot.push(ms(t1.elapsed()));
            if a.stall_ms > 0.0 && frame % a.stall_every == 0 {
                let s = Instant::now();
                std::thread::sleep(stall);
                slept = s.elapsed();
                due += slept;
            }
        }
        let t2 = Instant::now();
        let _ = r.render(&mut pane, &mut snap);
        snap.damage.clear();
        draw.push(ms(t2.elapsed()));
        // 拿到锁以后到画完：墙钟减去本线程的 CPU 时间，是这段里被挤下 CPU 的时间。
        off_cpu.push(ms(t1
            .elapsed()
            .saturating_sub(slept)
            .saturating_sub(thread_cpu().saturating_sub(cpu1))));
        if let Some(rest) = period.checked_sub(tick.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    let run_secs = t.elapsed().as_secs_f64();
    let run_holds = holds("run");
    let run_typing = typist.json("run", &cat);
    stop.store(true, Ordering::Relaxed);
    for l in loaders {
        let _ = l.join();
    }
    let frames = wait.len();
    let max = |v: &[f64]| v.iter().cloned().fold(0.0, f64::max);
    let (wait_max, lease_max, late_max) = (max(&wait), max(&lease_wait), max(&late));
    let off_max = max(&off_cpu);
    let off_p99 = pct(&mut off_cpu, 0.99);
    let stalls = if after_stall.is_empty() {
        String::new()
    } else {
        format!(
            ",\"stall_ms\":{},\"stall_every\":{},\"after_stall_n\":{},\"after_stall_wait_p50\":{:.3},\"after_stall_wait_max\":{:.3}",
            a.stall_ms,
            a.stall_every,
            after_stall.len(),
            pct(&mut after_stall.clone(), 0.5),
            max(&after_stall),
        )
    };
    println!(
        "JSON {{\"cmd\":\"lock\",\"cols\":{},\"rows\":{},\"mb\":{:.1},\"load\":{},\"pty_qos\":\"{}\",\"lease\":\"{}\",\"role\":\"{}\",\"main_pri\":{},\"pty_pri\":{},\"load_pri\":{},\"base_loadavg\":\"{}\",\"run_loadavg\":\"{}\",\"frames\":{},\"lock_wait_p50\":{:.3},\"lock_wait_p99\":{:.3},\"lock_wait_max\":{:.3},\"lease_wait_p99\":{:.3},\"lease_wait_max\":{:.3},\"main_late_p99\":{:.3},\"main_late_max\":{:.3},\"main_off_cpu_p99\":{:.3},\"main_off_cpu_max\":{:.3},\"snapshot_p50\":{:.3},\"snapshot_p99\":{:.3},\"draw_p50\":{:.3},\"draw_p99\":{:.3},\"base_mb_s\":{:.1},\"run_mb_s\":{:.1}{}{}{}{}{}}}",
        a.cols,
        a.rows,
        bytes / 1048576.0,
        a.load,
        a.pty_qos,
        a.lease,
        a.role,
        main_pri,
        pty_pri,
        load_pri,
        base_loadavg,
        run_loadavg,
        frames,
        pct(&mut wait, 0.5),
        pct(&mut wait, 0.99),
        wait_max,
        pct(&mut lease_wait, 0.99),
        lease_max,
        pct(&mut late, 0.99),
        late_max,
        off_p99,
        off_max,
        pct(&mut snapshot, 0.5),
        pct(&mut snapshot, 0.99),
        pct(&mut draw, 0.5),
        pct(&mut draw, 0.99),
        bytes / 1048576.0 / base_secs,
        bytes / 1048576.0 / run_secs,
        base_holds,
        run_holds,
        base_typing,
        run_typing,
        stalls,
    );
}

/// 取走 PTY 线程到目前为止的持数据锁和占 lease 的记录，返回接在 JSON 后面的字段（以逗号开头），
/// 同时在 stderr 打两行给人看。没开 `lock-stats` feature 时返回空串
#[cfg(feature = "lock-stats")]
fn holds(round: &str) -> String {
    use sotty_term::lock_stats::{take, take_leases};
    let (data, dropped) = take();
    let (leases, leases_dropped) = take_leases();
    summary(&format!("{round}_hold"), &data, dropped)
        + &summary(&format!("{round}_lease"), &leases, leases_dropped)
}

#[cfg(feature = "lock-stats")]
fn summary(key: &str, records: &[sotty_term::lock_stats::Hold], dropped: u64) -> String {
    let Some(s) = sotty_term::lock_stats::Summary::of(records) else {
        return format!(",\"{key}_count\":0");
    };
    eprintln!("{key}: {s}; dropped {dropped}");
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    format!(
        ",\"{key}_count\":{},\"{key}_dropped\":{dropped},\"{key}_wall_p50\":{:.3},\"{key}_wall_p99\":{:.3},\"{key}_wall_max\":{:.3},\"{key}_cpu_p99\":{:.3},\"{key}_cpu_max\":{:.3},\"{key}_off_cpu_p99\":{:.3},\"{key}_off_cpu_max\":{:.3},\"{key}_bytes_p50\":{},\"{key}_bytes_p99\":{},\"{key}_bytes_max\":{}",
        s.count,
        ms(s.wall_p50),
        ms(s.wall_p99),
        ms(s.wall_max),
        ms(s.cpu_p99),
        ms(s.cpu_max),
        ms(s.off_cpu_p99),
        ms(s.off_cpu_max),
        s.bytes_p50,
        s.bytes_p99,
        s.bytes_max,
    )
}

#[cfg(feature = "lock-stats")]
fn set_lease(lease: &str) {
    match lease {
        "wide" => sotty_term::lock_stats::set_narrow_lease(false),
        "narrow" => sotty_term::lock_stats::set_narrow_lease(true),
        other => panic!("--lease {other}：只认 wide、narrow"),
    }
}

#[cfg(not(feature = "lock-stats"))]
fn set_lease(lease: &str) {
    assert_eq!(
        lease, "wide",
        "--lease narrow 要带 --features lock-stats 编译"
    );
}

#[cfg(not(feature = "lock-stats"))]
fn holds(_round: &str) -> String {
    String::new()
}
