//! `render-bench drag`：拖 tab 时 chrome 层盖住整个 view 的开销（拖出时 tab 边拉边变成缩略图的做法）。
//! 渲染器画在一个不挂窗口的 CAMetalLayer 上（不开窗口），chrome 层是它的 sublayer。每次运行输出一行
//! JSON（前缀 `JSON `）。
//!
//!   render-bench drag --phase steady --view 1440x900 --scale 2 --canvas bar|full [--thumb] [--hz 120] [--secs 6] [--gpu] [--latency 2]
//!   render-bench drag --phase configure --view 1440x900 --scale 2 [--reps 20] [--hz 120]
//!   render-bench drag --phase upload --view 1440x900 --scale 2 [--reps 50]
//!   render-bench drag --phase composite --view 1440x900 --scale 2 [--reps 200]
//!
//! - `steady`：按 `--hz` 每个 vsync 画一帧 chrome 层，指针来回拉（tab 条里到离开 tab 条 60 pt），网格层
//!   不动。tab 条每帧重建（tab 让位、被拖的 tab 挪动）。`bar`：画布只有 tab 条那么大，被拖的 tab 只沿
//!   tab 条走（现在的做法）；`full`：画布是整个 view，被拖的 tab 跟着指针上下左右走；再加 `--thumb`：离开
//!   tab 条以后按距离从 tab 变成缩略图（长边 200 pt），缩略图按距离淡入，下面垫一层阴影。记每帧主线程的
//!   墙钟和 CPU 时间、进程的 CPU 和 GPU 时间（ioreg 里本进程的 accumulatedGPUTime）、phys_footprint。
//!   `--gpu` 时每帧等 GPU 做完读 chrome 层那个 pass 的 GPU 时间（要 `--features gpu-timing`），这时 CPU
//!   的数字不能用。`--latency` 是 `RenderConfig::frame_latency`，drawable 有它加 1 张。
//! - `configure`：画布从 tab 条变成整个 view（开始拖，`Reserve::View`）、再变回来（拖完，等过
//!   `CHROME_HOLD` 缩回），各记 `set_chrome_rect_reserving` 的墙钟
//!   和之后第一帧、紧接着几帧的墙钟。
//! - `upload`：缩略图（RGBA8）传成纹理：`create_ui_image` 的 CPU 墙钟、等 GPU 做完的墙钟，和之后第一次
//!   画它的那一帧。
//! - `composite`：窗口合成（WindowServer）的开销量不到（不开窗口），用离屏的代理：把两张 view 大小的图
//!   （网格层、chrome 层）叠起来画一遍的 GPU 时间，对比只叠 tab 条那一条的。chrome 层每出一帧，合成器
//!   要重新叠的就是这一层的范围。【推断】合成器的实际做法不同，只能看量级。

use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2_quartz_core::CAMetalLayer;
use sotty_core::{Cell, RenderSnapshot};
use sotty_render::ui::{
    Border, Icon, Rect, RectStyle, Rgba, Shadow, TextLayout, TextStyle, UiFont, UiImage, UiList,
    Weight,
};
use sotty_render::{FrameOutcome, GpuContext, Layer, PaneView, RenderConfig, Renderer, Reserve};

use super::{ms, pct, qos};

/// tab 条高度、tab 的大小、离开 tab 条多远算拖出（pt）
const BAR: f32 = 38.0;
const TAB: (f32, f32) = (160.0, 28.0);
const TEAR: f32 = 48.0;
/// 缩略图长边（pt），和 appcore 的 `thumbnail::LONG_SIDE` 一样
const LONG_SIDE: f32 = 200.0;

struct Opts {
    phase: String,
    view: (f32, f32),
    scale: f64,
    canvas: String,
    thumb: bool,
    hz: f64,
    secs: f64,
    gpu: bool,
    reps: u32,
    latency: u32,
}

fn opts() -> Opts {
    let mut o = Opts {
        phase: "steady".into(),
        view: (1440.0, 900.0),
        scale: 2.0,
        canvas: "bar".into(),
        thumb: false,
        hz: 120.0,
        secs: 6.0,
        gpu: false,
        reps: 0,
        latency: RenderConfig::default().frame_latency,
    };
    let mut it = std::env::args().skip(2);
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| panic!("{k} 缺值"));
        match k.as_str() {
            "--phase" => o.phase = v(),
            "--view" => {
                let s = v();
                let (w, h) = s.split_once('x').expect("--view WxH");
                o.view = (w.parse().unwrap(), h.parse().unwrap());
            }
            "--scale" => o.scale = v().parse().unwrap(),
            "--canvas" => o.canvas = v(),
            "--thumb" => o.thumb = true,
            "--hz" => o.hz = v().parse().unwrap(),
            "--secs" => o.secs = v().parse().unwrap(),
            "--gpu" => o.gpu = true,
            "--reps" => o.reps = v().parse().unwrap(),
            "--latency" => o.latency = v().parse().unwrap(),
            other => panic!("drag 不认 {other}"),
        }
    }
    assert!(
        matches!(o.canvas.as_str(), "bar" | "full"),
        "--canvas bar|full"
    );
    assert!(!o.thumb || o.canvas == "full", "--thumb 只配 --canvas full");
    o
}

unsafe extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
}

/// 本进程用过的 GPU 时间（ns）：GPU 驱动给每个进程记的 accumulatedGPUTime（`ioreg` 里本进程的
/// AGXDeviceUserClient），活动监视器的 GPU 时间也是它。`TASK_POWER_INFO_V2` 的 GPU 时间在这台机器上
/// 一直是 0（实测）。起一次 ioreg 要几十毫秒，只在计时窗口前后各读一次
fn gpu_ns() -> u64 {
    let out = std::process::Command::new("ioreg")
        .args(["-r", "-d", "1", "-w", "0", "-c", "AGXDeviceUserClient"])
        .output()
        .expect("ioreg");
    // 每个 user client 一块（"+-o" 开头），块里 AppUsage 和 IOUserClientCreator 的先后不固定
    let me = format!("\"pid {},", std::process::id());
    let mut total = 0u64;
    for block in String::from_utf8_lossy(&out.stdout).split("+-o ") {
        if !block.contains(&me) {
            continue;
        }
        for part in block.split("\"accumulatedGPUTime\"=").skip(1) {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            total += digits.parse::<u64>().unwrap_or(0);
        }
    }
    total
}

/// phys_footprint（MiB）：`rusage_info_v0` 的第 10 个字段（16 字节 uuid 之后第 8 个 u64）
fn footprint_mib() -> f64 {
    let mut r = [0u64; 16];
    // SAFETY: rusage_info_v0 是 16 字节 uuid 加 10 个 u64，r 有 128 字节
    let rc = unsafe { proc_pid_rusage(std::process::id() as i32, 0, r.as_mut_ptr()) };
    assert_eq!(rc, 0, "proc_pid_rusage");
    r[2 + 7] as f64 / (1 << 20) as f64
}

fn process_cpu() -> Duration {
    // SAFETY: getrusage 只写 ru
    let mut ru: Rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { getrusage(0, &mut ru) };
    assert_eq!(rc, 0, "getrusage");
    let tv = |t: Timeval| Duration::new(t.sec as u64, t.usec as u32 * 1000);
    tv(ru.utime) + tv(ru.stime)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timeval {
    sec: i64,
    usec: i32,
}

/// `struct rusage`：两个 timeval，后面 14 个 long
#[repr(C)]
struct Rusage {
    utime: Timeval,
    stime: Timeval,
    rest: [i64; 14],
}

unsafe extern "C" {
    fn getrusage(who: i32, usage: *mut Rusage) -> i32;
}

fn px(v: (f32, f32), scale: f64) -> (u32, u32) {
    (
        (f64::from(v.0) * scale).round() as u32,
        (f64::from(v.1) * scale).round() as u32,
    )
}

/// 渲染器画在一个不挂窗口的 CAMetalLayer 上；layer 要活得比渲染器久
fn layer_renderer(o: &Opts) -> (objc2::rc::Retained<CAMetalLayer>, Arc<GpuContext>, Renderer) {
    let layer = CAMetalLayer::new();
    let ctx = GpuContext::new().unwrap();
    let ptr = &*layer as *const CAMetalLayer as *mut std::ffi::c_void;
    // SAFETY: layer 是 CAMetalLayer，调用方让它活得比渲染器久
    let r = unsafe {
        Renderer::new_unsafe(
            ctx.clone(),
            wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
            px(o.view, o.scale),
            o.scale,
            RenderConfig {
                frame_latency: o.latency,
                ..Default::default()
            },
            Arc::new(|| {}),
        )
    }
    .expect("renderer");
    (layer, ctx, r)
}

/// 网格层画一次：提示符加十来行输出，其余空白（拖 tab 时网格不动）
fn grid_once(r: &mut Renderer) {
    let g = r.grid_size();
    let mut snap = RenderSnapshot::default();
    snap.reset(g.cols, g.rows);
    let lines = [
        "~/sotty ❯ cargo build --release",
        "   Compiling sotty-render v0.1.0",
        "   Compiling sotty-appcore v0.1.0",
        "    Finished `release` profile [optimized] target(s) in 41.2s",
        "~/sotty ❯ git status",
        "On branch main",
        "nothing to commit, working tree clean",
        "~/sotty ❯ ",
    ];
    for (row, line) in snap.rows.iter_mut().zip(lines) {
        for (cell, ch) in row.cells.iter_mut().zip(line.chars()) {
            *cell = Cell { ch, ..Cell::BLANK };
        }
    }
    snap.damage.mark_full();
    let mut pane = PaneView::default();
    for _ in 0..50 {
        let rect = r.window_rect();
        let mut f = r.begin_frame();
        f.pane(&mut pane, &mut snap, rect);
        if let FrameOutcome::Presented(_) = f.present() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("网格层 50 帧没画完");
}

const BAR_BG: Rgba = Rgba::rgb(0x23, 0x25, 0x2f);
const TAB_BG: Rgba = Rgba::rgb(0x33, 0x36, 0x44);
const TEXT: Rgba = Rgba::rgb(0xe6, 0xe6, 0xea);

fn title_style(alpha: u8) -> TextStyle {
    TextStyle {
        font: UiFont::System,
        size_pt: 12.0,
        weight: Weight::Regular,
        color: Rgba::new(TEXT.r, TEXT.g, TEXT.b, alpha),
    }
}

const TITLES: [&str; 6] = [
    "zsh — ~/项目/sotty",
    "✳ Claude Code",
    "cargo build --release",
    "vim src/main.rs",
    "ssh build-box",
    "htop",
];

/// 一个 tab 的样子：圆角底、描边、标题、右边的状态图标。`alpha` 乘在所有颜色上
fn tab_look(ui: &mut UiList, r: Rect, title: &str, alpha: f32) {
    let a = |c: Rgba| Rgba::new(c.r, c.g, c.b, (f32::from(c.a) * alpha) as u8);
    ui.rect(
        r,
        RectStyle {
            fill: Some(a(TAB_BG)),
            border: Some(Border {
                width: 1.0,
                color: a(Rgba::new(255, 255, 255, 40)),
            }),
            radius: 6.0,
        },
    );
    ui.push_clip(Rect::new(r.x + 10.0, r.y, (r.w - 34.0).max(0.0), r.h));
    ui.text(
        [r.x + 10.0, r.y + r.h / 2.0 + 4.0],
        title,
        &title_style((255.0 * alpha) as u8),
        TextLayout::default(),
    );
    ui.pop_clip();
    ui.icon(
        Rect::new(r.x + r.w - 22.0, r.y + (r.h - 12.0) / 2.0, 12.0, 12.0),
        Icon::Dot,
        a(Rgba::rgb(0x4c, 0x9a, 0xff)),
    );
}

/// tab 条：底色、分隔线、6 个 tab，被拖的那个（第 2 个）的位置空着，空位按指针的 x 挪
fn tab_bar(ui: &mut UiList, view_w: f32, gap_x: f32) {
    ui.clear();
    ui.rect(
        Rect::new(0.0, 0.0, view_w, BAR),
        RectStyle {
            fill: Some(BAR_BG),
            ..Default::default()
        },
    );
    ui.hairline(
        Rect::new(0.0, BAR - 1.0, view_w, 0.0),
        Rgba::new(255, 255, 255, 30),
    );
    let slot = TAB.0 + 4.0;
    let gap = ((gap_x - 8.0) / slot).round().clamp(0.0, 5.0) as usize;
    let mut x = 8.0;
    for (i, title) in TITLES.iter().enumerate() {
        if i == 1 {
            continue;
        }
        if (i - usize::from(i > 1)) == gap {
            x += slot;
        }
        tab_look(
            ui,
            Rect::new(x, (BAR - TAB.1) / 2.0, TAB.0, TAB.1),
            title,
            1.0,
        );
        x += slot;
    }
}

/// 指针在第 `t` 秒的位置（pt）：每 1.6 s 从 tab 条中间往下拉到离开 tab 条 TEAR + 12，再推回来；
/// 左右慢慢晃
fn pointer(t: f64, view: (f32, f32)) -> (f32, f32) {
    let period = 1.6;
    let phase = (t / period).fract();
    let tri = if phase < 0.5 {
        phase * 2.0
    } else {
        2.0 - phase * 2.0
    } as f32;
    let y = BAR / 2.0 + tri * (BAR / 2.0 + TEAR + 12.0);
    let x = view.0 * 0.3 + 120.0 * (t * 2.3).sin() as f32;
    (x, y)
}

/// 被拖的东西这一帧画在哪：`bar` 只沿 tab 条走；`full` 跟着指针，离开 tab 条以后按距离从 tab 的大小
/// 变成缩略图的大小（`--thumb` 时），指针一直在按下时的相对位置（tab 的正中）。返回矩形和缩略图的
/// 比例（0 是 tab，1 是缩略图）
fn dragged(o: &Opts, p: (f32, f32), thumb: (f32, f32)) -> (Rect, f32) {
    if o.canvas == "bar" {
        return (
            Rect::new(p.0 - TAB.0 / 2.0, (BAR - TAB.1) / 2.0, TAB.0, TAB.1),
            0.0,
        );
    }
    let k = if o.thumb {
        ((p.1 - BAR).max(0.0) / TEAR).min(1.0)
    } else {
        0.0
    };
    let (w, h) = (TAB.0 + (thumb.0 - TAB.0) * k, TAB.1 + (thumb.1 - TAB.1) * k);
    (Rect::new(p.0 - w / 2.0, p.1 - h / 2.0, w, h), k)
}

fn thumb_size(view: (f32, f32)) -> (f32, f32) {
    let k = LONG_SIDE / view.0.max(view.1);
    (view.0 * k, view.1 * k)
}

/// 缩略图的像素（和 appcore 一样长边 200 pt 乘 scale）：不透明，内容是渐变加格纹，代价和真的一样
fn thumb_pixels(view: (f32, f32), scale: f64) -> (u32, u32, Vec<u8>) {
    let (w, h) = px(thumb_size(view), scale);
    let mut v = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = if (x / 6 + y / 9) % 2 == 0 { 40 } else { 200 };
            v.extend_from_slice(&[(x * 255 / w) as u8, c, (y * 255 / h) as u8, 255]);
        }
    }
    (w, h, v)
}

/// 摆 chrome 层：矩形总是 tab 条，`full` 时盖住整个 view。返回摆没摆
fn place(r: &mut Renderer, o: &Opts, canvas: &str, now: Instant) -> bool {
    let reserve = match canvas {
        "bar" => Reserve::None,
        _ => Reserve::View,
    };
    r.set_chrome_rect_reserving(Rect::new(0.0, 0.0, o.view.0, BAR), reserve, now)
}

/// 被拖的东西下面的阴影
const DRAG_SHADOW: Shadow = Shadow {
    radius: 12.0,
    offset_y: 4.0,
    color: Rgba::new(0, 0, 0, 90),
};

/// 画 chrome 层的一帧；返回墙钟和主线程 CPU（ms）
fn chrome_frame(
    r: &mut Renderer,
    o: &Opts,
    bar: &mut UiList,
    item: &mut UiList,
    thumb: Option<&UiImage>,
    t: f64,
) -> (f64, f64, bool) {
    let (w0, c0) = (Instant::now(), qos::thread_cpu());
    let p = pointer(t, o.view);
    let (rect, k) = dragged(o, p, thumb_size(o.view));
    tab_bar(bar, o.view.0, p.0 - TAB.0 / 2.0);
    item.clear();
    if o.canvas == "full" {
        item.shadow(rect, 6.0, DRAG_SHADOW);
    }
    tab_look(item, rect, TITLES[1], 1.0 - k);
    if let Some(img) = thumb {
        item.image(rect, img, 6.0, k);
    }
    let mut f = r.begin_frame_on(Layer::Chrome);
    f.ui(bar);
    f.ui(item);
    let ok = matches!(f.present(), FrameOutcome::Presented(_));
    (ms(w0.elapsed()), ms(qos::thread_cpu() - c0), ok)
}

/// 打开 chrome 层 pass 的 GPU 计时；没开 `gpu-timing` 或设备不支持时间戳时 false
#[cfg(feature = "gpu-timing")]
fn probe_on(r: &mut Renderer) -> bool {
    r.set_gpu_probe(Default::default())
}

#[cfg(not(feature = "gpu-timing"))]
fn probe_on(_: &mut Renderer) -> bool {
    false
}

#[cfg(feature = "gpu-timing")]
fn pass_ms(r: &mut Renderer) -> Option<f64> {
    r.last_pass_gpu_ms()
}

#[cfg(not(feature = "gpu-timing"))]
fn pass_ms(_: &mut Renderer) -> Option<f64> {
    None
}

/// 按 vsync 走：睡到下一拍
struct Ticker {
    at: Instant,
    step: Duration,
}

impl Ticker {
    fn new(hz: f64) -> Ticker {
        Ticker {
            at: Instant::now(),
            step: Duration::from_secs_f64(1.0 / hz),
        }
    }
    fn wait(&mut self) {
        self.at += self.step;
        std::thread::sleep(self.at.saturating_duration_since(Instant::now()));
    }
}

pub fn run() {
    let o = opts();
    qos::set_foreground_role();
    qos::set_self(qos::USER_INTERACTIVE);
    match o.phase.as_str() {
        "steady" => steady(&o),
        "configure" => configure(&o),
        "upload" => upload(&o),
        "composite" => composite(&o),
        other => panic!("--phase steady|configure|upload|composite，收到 {other}"),
    }
}

fn head(o: &Opts) -> String {
    let (w, h) = px(o.view, o.scale);
    format!(
        "\"phase\":\"{}\",\"view\":\"{}x{}\",\"scale\":{},\"px\":\"{w}x{h}\",\"hz\":{}",
        o.phase, o.view.0, o.view.1, o.scale, o.hz
    )
}

fn steady(o: &Opts) {
    let (_layer, _ctx, mut r) = layer_renderer(o);
    let foot0 = footprint_mib();
    grid_once(&mut r);
    r.add_chrome_layer().expect("chrome 层");
    place(&mut r, o, &o.canvas, Instant::now());
    let thumb = o.thumb.then(|| {
        let (w, h, v) = thumb_pixels(o.view, o.scale);
        r.create_ui_image(w, h, v)
    });
    if o.gpu {
        assert!(probe_on(&mut r), "没开 gpu-timing，或者设备不支持时间戳");
    }
    let (mut bar, mut item) = (
        UiList::new(r.text_measurer()),
        UiList::new(r.text_measurer()),
    );
    let start = Instant::now();
    let mut tick = Ticker::new(o.hz);
    // 预热 1.5 s：字形、管线、第一批 drawable
    while start.elapsed() < Duration::from_millis(1500) {
        tick.wait();
        chrome_frame(
            &mut r,
            o,
            &mut bar,
            &mut item,
            thumb.as_ref(),
            start.elapsed().as_secs_f64(),
        );
        if o.gpu {
            pass_ms(&mut r);
        }
    }
    let (mut walls, mut cpus, mut passes) = (Vec::new(), Vec::new(), Vec::new());
    let (mut missed, mut peak) = (0u32, 0f64);
    let (cpu0, proc0, gpu0, wall0) = (qos::thread_cpu(), process_cpu(), gpu_ns(), Instant::now());
    while wall0.elapsed().as_secs_f64() < o.secs {
        tick.wait();
        let (w, c, ok) = chrome_frame(
            &mut r,
            o,
            &mut bar,
            &mut item,
            thumb.as_ref(),
            start.elapsed().as_secs_f64(),
        );
        walls.push(w);
        cpus.push(c);
        missed += u32::from(!ok);
        if o.gpu
            && let Some(g) = pass_ms(&mut r)
        {
            passes.push(g);
        }
        peak = peak.max(footprint_mib());
    }
    let secs = wall0.elapsed().as_secs_f64();
    let per_s = |d: Duration| ms(d) / secs;
    let main_cpu = per_s(qos::thread_cpu() - cpu0);
    let proc_cpu = per_s(process_cpu() - proc0);
    let gpu = (gpu_ns() - gpu0) as f64 / 1e6 / secs;
    let n = walls.len();
    let over = walls.iter().filter(|&&w| w > 1000.0 / o.hz).count();
    let drawable = r.chrome_drawable_px().unwrap();
    println!(
        "JSON {{{},\"canvas\":\"{}\",\"thumb\":{},\"gpu_mode\":{},\"drawable\":\"{}x{}\",\"frames\":{n},\"missed\":{missed},\
         \"wall_p50\":{:.3},\"wall_p99\":{:.3},\"wall_max\":{:.3},\"over_vsync\":{over},\"cpu_p50\":{:.3},\"cpu_p99\":{:.3},\
         \"main_cpu_ms_s\":{main_cpu:.2},\"proc_cpu_ms_s\":{proc_cpu:.2},\"gpu_ms_s\":{gpu:.2},\
         \"pass_p50\":{:.4},\"pass_p99\":{:.4},\"passes\":{},\"footprint_start\":{foot0:.1},\"footprint_peak\":{peak:.1},\"main_pri\":{},\"latency\":{}}}",
        head(o),
        o.canvas,
        o.thumb,
        o.gpu,
        drawable.0,
        drawable.1,
        pct(&mut walls.clone(), 0.5),
        pct(&mut walls.clone(), 0.99),
        pct(&mut walls, 1.0),
        pct(&mut cpus.clone(), 0.5),
        pct(&mut cpus, 0.99),
        pct(&mut passes.clone(), 0.5),
        pct(&mut passes.clone(), 0.99),
        passes.len(),
        qos::cur_pri(None),
        o.latency,
    );
}

fn configure(o: &Opts) {
    let reps = if o.reps == 0 { 20 } else { o.reps };
    let (_layer, _ctx, mut r) = layer_renderer(o);
    grid_once(&mut r);
    r.add_chrome_layer().expect("chrome 层");
    place(&mut r, o, "bar", Instant::now());
    let full = Opts {
        canvas: "full".into(),
        thumb: false,
        phase: o.phase.clone(),
        ..*o
    };
    let (mut bar, mut item) = (
        UiList::new(r.text_measurer()),
        UiList::new(r.text_measurer()),
    );
    let start = Instant::now();
    let mut tick = Ticker::new(o.hz);
    // 按 vsync 连着画 n 帧（拖动中），结果不记
    let mut paced =
        |r: &mut Renderer, opts: &Opts, n: usize, bar: &mut UiList, item: &mut UiList| {
            for _ in 0..n {
                tick.wait();
                chrome_frame(r, opts, bar, item, None, start.elapsed().as_secs_f64());
            }
        };
    // 单独一帧：先空 50 ms，前面的 drawable 都还回来了，墙钟里没有等 drawable 的时间
    let one = |r: &mut Renderer, opts: &Opts, bar: &mut UiList, item: &mut UiList| {
        std::thread::sleep(Duration::from_millis(50));
        let (w, c, ok) = chrome_frame(r, opts, bar, item, None, start.elapsed().as_secs_f64());
        assert!(ok, "没画出来");
        (w, c)
    };
    paced(&mut r, o, (o.hz * 1.5) as usize, &mut bar, &mut item);
    // 改大小以后第 1 帧紧跟着画（和开始拖时一样），第 2–4 帧各空 50 ms：每张新大小的 drawable
    // 第一次用时才分配，drawable 有 frame_latency + 1 张
    let mut v: [Vec<(f64, f64)>; 10] = Default::default();
    let [
        ctrl_bar,
        full1,
        full2,
        full3,
        full4,
        ctrl_full,
        bar1,
        bar2,
        bar3,
        bar4,
    ] = &mut v;
    let (mut grow, mut shrink) = (Vec::new(), Vec::new());
    let (mut foot_full, mut foot_bar) = (0f64, 0f64);
    let resizes0 = r.chrome_resize_count().unwrap();
    for _ in 0..reps {
        ctrl_bar.push(one(&mut r, o, &mut bar, &mut item));
        std::thread::sleep(Duration::from_millis(50));
        let t = Instant::now();
        assert!(place(&mut r, o, "full", t));
        grow.push(ms(t.elapsed()));
        // 开始拖：改大小和第一帧在同一次事件里
        let (w0, c0) = (Instant::now(), qos::thread_cpu());
        let (_, _, ok) = chrome_frame(
            &mut r,
            &full,
            &mut bar,
            &mut item,
            None,
            start.elapsed().as_secs_f64(),
        );
        assert!(ok);
        full1.push((ms(w0.elapsed()), ms(qos::thread_cpu() - c0)));
        for out in [&mut *full2, &mut *full3, &mut *full4] {
            out.push(one(&mut r, &full, &mut bar, &mut item));
        }
        paced(&mut r, &full, 30, &mut bar, &mut item);
        foot_full = foot_full.max(footprint_mib());
        ctrl_full.push(one(&mut r, &full, &mut bar, &mut item));
        std::thread::sleep(Duration::from_millis(50));
        // 拖完：矩形回到 tab 条，drawable 留过 CHROME_HOLD 再缩；这里量的是缩的那一次
        place(&mut r, o, "bar", Instant::now());
        let t = Instant::now();
        assert!(place(&mut r, o, "bar", t + Duration::from_secs(2)));
        shrink.push(ms(t.elapsed()));
        let (w0, c0) = (Instant::now(), qos::thread_cpu());
        let (_, _, ok) = chrome_frame(
            &mut r,
            o,
            &mut bar,
            &mut item,
            None,
            start.elapsed().as_secs_f64(),
        );
        assert!(ok);
        bar1.push((ms(w0.elapsed()), ms(qos::thread_cpu() - c0)));
        for out in [&mut *bar2, &mut *bar3, &mut *bar4] {
            out.push(one(&mut r, o, &mut bar, &mut item));
        }
        paced(&mut r, o, 30, &mut bar, &mut item);
        foot_bar = foot_bar.max(footprint_mib());
    }
    let resizes = r.chrome_resize_count().unwrap() - resizes0;
    let s = |v: &[f64]| {
        let mut v = v.to_vec();
        format!(
            "[{:.3},{:.3},{:.3}]",
            pct(&mut v.clone(), 0.5),
            pct(&mut v.clone(), 0.9),
            pct(&mut v, 1.0)
        )
    };
    let pair = |v: &[(f64, f64)]| {
        let (w, c): (Vec<f64>, Vec<f64>) = v.iter().copied().unzip();
        format!("{{\"wall\":{},\"cpu\":{}}}", s(&w), s(&c))
    };
    let names = [
        "ctrl_bar",
        "full1",
        "full2",
        "full3",
        "full4",
        "ctrl_full",
        "bar1",
        "bar2",
        "bar3",
        "bar4",
    ];
    let frames: Vec<String> = names
        .iter()
        .zip(&v)
        .map(|(n, v)| format!("\"{n}\":{}", pair(v)))
        .collect();
    println!(
        "JSON {{{},\"reps\":{reps},\"resizes\":{resizes},\"grow_ms\":{},\"shrink_ms\":{},{},\
         \"footprint_full_max\":{foot_full:.1},\"footprint_bar_max\":{foot_bar:.1},\"note\":\"[p50,p90,max] ms\"}}",
        head(o),
        s(&grow),
        s(&shrink),
        frames.join(","),
    );
}

fn upload(o: &Opts) {
    let reps = if o.reps == 0 { 50 } else { o.reps };
    let full = Opts {
        canvas: "full".into(),
        thumb: true,
        phase: o.phase.clone(),
        ..*o
    };
    let (_layer, ctx, mut r) = layer_renderer(o);
    grid_once(&mut r);
    r.add_chrome_layer().expect("chrome 层");
    place(&mut r, o, "full", Instant::now());
    let (mut bar, mut item) = (
        UiList::new(r.text_measurer()),
        UiList::new(r.text_measurer()),
    );
    let start = Instant::now();
    let mut tick = Ticker::new(o.hz);
    for _ in 0..(o.hz as usize) {
        tick.wait();
        chrome_frame(
            &mut r,
            &full,
            &mut bar,
            &mut item,
            None,
            start.elapsed().as_secs_f64(),
        );
    }
    let (w, h, pixels) = thumb_pixels(o.view, o.scale);
    let (mut cpu, mut gpu_wait, mut first, mut without) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..reps {
        let v = pixels.clone();
        tick.wait();
        let (_, c, _) = chrome_frame(&mut r, &full, &mut bar, &mut item, None, 0.9);
        without.push(c);
        let t = Instant::now();
        let img = r.create_ui_image(w, h, v);
        cpu.push(ms(t.elapsed()));
        // 传纹理在下一次提交时才真的做：交一个空的 command buffer，等 GPU 做完
        let t = Instant::now();
        ctx.queue.submit([]);
        ctx.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(5)),
            })
            .expect("等 GPU");
        gpu_wait.push(ms(t.elapsed()));
        tick.wait();
        // 指针停在拖满的位置（0.9 s 时离开 tab 条最远），缩略图整张画上
        let (_, c, _) = chrome_frame(&mut r, &full, &mut bar, &mut item, Some(&img), 0.9);
        first.push(c);
    }
    let s = |v: &mut Vec<f64>| {
        format!(
            "[{:.3},{:.3},{:.3}]",
            pct(&mut v.clone(), 0.5),
            pct(&mut v.clone(), 0.9),
            pct(v, 1.0)
        )
    };
    println!(
        "JSON {{{},\"thumb_px\":\"{w}x{h}\",\"bytes\":{},\"reps\":{reps},\"create_cpu\":{},\"gpu_wait\":{},\
         \"first_frame_cpu\":{},\"frame_cpu_without\":{},\"note\":\"[p50,p90,max] ms\"}}",
        head(o),
        pixels.len(),
        s(&mut cpu),
        s(&mut gpu_wait),
        s(&mut first),
        s(&mut without),
    );
}

fn composite(o: &Opts) {
    let reps = if o.reps == 0 { 200 } else { o.reps };
    let size = px(o.view, o.scale);
    let mut r = Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        size,
        o.scale,
        RenderConfig::default(),
        Arc::new(|| {}),
    )
    .expect("renderer");
    assert!(probe_on(&mut r), "没开 gpu-timing，或者设备不支持时间戳");
    let bar_h = (f64::from(BAR) * o.scale).round() as u32;
    // 一层的像素：网格层不透明；chrome 层只有 tab 条那一条不透明，其余透明
    let layer = |r: &Renderer, h: u32, opaque: bool| {
        let mut v = Vec::with_capacity((size.0 * h * 4) as usize);
        for y in 0..h {
            for x in 0..size.0 {
                let a = if opaque || y < bar_h { 255 } else { 0 };
                let c = ((x ^ y) & 0xff) as u8;
                let p = |v: u8| (u32::from(v) * a / 255) as u8;
                v.extend_from_slice(&[p(c), p(c / 2), p(255 - c), a as u8]);
            }
        }
        r.create_ui_image(size.0, h, v)
    };
    let (grid, chrome) = (layer(&r, size.1, true), layer(&r, size.1, false));
    let (grid_bar, chrome_bar) = (layer(&r, bar_h, true), layer(&r, bar_h, true));
    let two = |r: &Renderer, rect: Rect, a: &UiImage, b: &UiImage| {
        let mut ui = UiList::new(r.text_measurer());
        ui.image(rect, a, 0.0, 1.0);
        ui.image(rect, b, 0.0, 1.0);
        ui
    };
    let mut empty = UiList::new(r.text_measurer());
    let mut full = two(&r, Rect::new(0.0, 0.0, o.view.0, o.view.1), &grid, &chrome);
    let mut bar = two(
        &r,
        Rect::new(0.0, 0.0, o.view.0, BAR),
        &grid_bar,
        &chrome_bar,
    );
    let one = |r: &mut Renderer, ui: &mut UiList| {
        let mut f = r.begin_frame();
        f.ui(ui);
        f.present();
        pass_ms(r).expect("GPU 时间戳")
    };
    // 三种交错着画，GPU 频率的起伏三边一样
    let (mut base, mut f, mut b) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..reps + 20 {
        let x = one(&mut r, &mut empty);
        let y = one(&mut r, &mut full);
        let z = one(&mut r, &mut bar);
        if i >= 20 {
            base.push(x);
            f.push(y);
            b.push(z);
        }
    }
    let s = |v: &mut Vec<f64>| {
        format!(
            "[{:.4},{:.4},{:.4}]",
            pct(&mut v.clone(), 0.5),
            pct(&mut v.clone(), 0.9),
            pct(v, 1.0)
        )
    };
    println!(
        "JSON {{{},\"reps\":{reps},\"clear_only\":{},\"two_layers_full\":{},\"two_layers_bar\":{},\"note\":\"[p50,p90,max] GPU ms of the pass, proxy for WindowServer\"}}",
        head(o),
        s(&mut base),
        s(&mut f),
        s(&mut b),
    );
}
