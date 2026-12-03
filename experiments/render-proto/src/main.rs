//! Sotty 终端网格 GPU 渲染原型。
//!
//!   render-proto show  [--font-size 14] [--cols 100 --rows 34] [--out screenshot.png] [--secs 3]
//!   render-proto bench --cols 200 --rows 50 --mode full|mixed|line|cjk [--secs 5] [--font-size 12]
//!                      [--no-damage] [--present immediate|fifo|auto-novsync] [--latency 2]
//!                      [--offscreen 4800x2880] [--gpu-sync] [--tag name]

mod glyph;
mod grid;
mod renderer;
mod term;

use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

use glyph::GlyphCache;
use grid::{Grid, Rng};
use renderer::{Gpu, Offscreen, Renderer};

const FONT_FAMILY: &str = "Menlo";

#[derive(Clone, Debug)]
struct Args {
    cmd: String,
    cols: usize,
    rows: usize,
    font_pt: f32,
    secs: f32,
    mode: String,
    damage: bool,
    present: String,
    latency: u32,
    offscreen: Option<(u32, u32)>,
    gpu_sync: bool,
    out: String,
    tag: String,
    scale_override: Option<f32>,
}

fn parse_args() -> Args {
    let mut it = std::env::args().skip(1);
    let cmd = it.next().unwrap_or_else(|| "show".into());
    let show = cmd == "show";
    let mut a = Args {
        cmd,
        cols: if show { 100 } else { 200 },
        rows: if show { 34 } else { 50 },
        font_pt: if show { 14.0 } else { 12.0 },
        secs: if show { 3.0 } else { 5.0 },
        mode: "full".into(),
        damage: true,
        present: "immediate".into(),
        latency: 2,
        offscreen: None,
        gpu_sync: false,
        out: "screenshot.png".into(),
        tag: String::new(),
        scale_override: None,
    };
    while let Some(k) = it.next() {
        let mut v = || it.next().expect("缺少参数值");
        match k.as_str() {
            "--cols" => a.cols = v().parse().unwrap(),
            "--rows" => a.rows = v().parse().unwrap(),
            "--font-size" => a.font_pt = v().parse().unwrap(),
            "--secs" => a.secs = v().parse().unwrap(),
            "--mode" => a.mode = v(),
            "--no-damage" => a.damage = false,
            "--present" => a.present = v(),
            "--latency" => a.latency = v().parse().unwrap(),
            "--offscreen" => {
                let s = v();
                let (w, h) = s.split_once('x').expect("WxH");
                a.offscreen = Some((w.parse().unwrap(), h.parse().unwrap()));
            }
            "--gpu-sync" => a.gpu_sync = true,
            "--out" => a.out = v(),
            "--tag" => a.tag = v(),
            "--scale" => a.scale_override = Some(v().parse().unwrap()),
            _ => panic!("未知参数 {k}"),
        }
    }
    a
}

// ---------------------------------------------------------------- 统计

#[derive(Default)]
struct Series(Vec<f64>); // 毫秒
impl Series {
    fn push(&mut self, d: Duration) {
        self.0.push(d.as_secs_f64() * 1000.0);
    }
    fn pct(&self, p: f64) -> f64 {
        if self.0.is_empty() {
            return 0.0;
        }
        let mut v = self.0.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let i = ((v.len() - 1) as f64 * p).round() as usize;
        v[i]
    }
    fn avg(&self) -> f64 {
        if self.0.is_empty() { 0.0 } else { self.0.iter().sum::<f64>() / self.0.len() as f64 }
    }
    fn max(&self) -> f64 {
        self.0.iter().cloned().fold(0.0, f64::max)
    }
    fn json(&self) -> String {
        format!("{{\"avg\":{:.4},\"p50\":{:.4},\"p99\":{:.4},\"max\":{:.4}}}", self.avg(), self.pct(0.5), self.pct(0.99), self.max())
    }
}

#[derive(Default)]
struct Stats {
    content: Series,
    build: Series,
    upload: Series,
    acquire: Series,
    submit_present: Series,
    gpu_wait: Series,
    cpu_total: Series,
    frame: Series,
    frames: u64,
    skipped: u64,
    skip_reasons: std::collections::BTreeMap<&'static str, u64>,
    upload_bytes: u64,
    rows_rebuilt: u64,
    cold: Vec<String>, // cjk 模式逐帧记录
}

// ---------------------------------------------------------------- 内容驱动

struct Content {
    mode: String,
    rng: Rng,
    pool: Vec<char>,
    next_cjk: u32,
    line: usize,
}

impl Content {
    fn new(mode: &str) -> Self {
        let pool = match mode {
            "mixed" => grid::mixed_pool(),
            _ => (0x21u8..0x7f).map(|b| b as char).collect(),
        };
        Content { mode: mode.into(), rng: Rng::new(0x1234_5678_9abc), pool, next_cjk: 0x4E00, line: 0 }
    }
    fn init(&mut self, g: &mut Grid) {
        if self.mode != "cjk" {
            for r in 0..g.rows {
                let row = g.row_mut(r);
                grid::randomize_row(row, &mut self.rng, &self.pool);
            }
        }
    }
    fn step(&mut self, g: &mut Grid) {
        match self.mode.as_str() {
            "full" | "mixed" => {
                for r in 0..g.rows {
                    let row = g.row_mut(r);
                    grid::randomize_row(row, &mut self.rng, &self.pool);
                }
            }
            "line" => {
                // 模拟打字：每帧只有一行变化
                let r = self.line % g.rows;
                self.line += 1;
                let row = g.row_mut(r);
                grid::randomize_row(row, &mut self.rng, &self.pool);
            }
            "cjk" => {
                self.next_cjk = grid::fill_cjk_unique(g, self.next_cjk);
            }
            m => panic!("未知 mode {m}"),
        }
    }
}

// ---------------------------------------------------------------- 应用

struct State {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
    glyphs: GlyphCache,
    renderer: Renderer,
    grid: Grid,
    content: Option<Content>,
    stats: Stats,
    start: Instant,
    last_frame: Option<Instant>,
    frame_no: u64,
    present_actual: String,
    adapter_desc: String,
    scale: f64,
    screenshot_done: bool,
    window_shot_started: bool,
    finished: bool,
    show_info: Vec<String>,
    first_frame: Option<f64>,
}

struct App {
    args: Args,
    state: Option<State>,
    t_launch: Instant,
}

const WARMUP_FRAMES: u64 = 30;

impl App {
    fn init(&mut self, el: &ActiveEventLoop) {
        let a = &self.args;
        let attrs = Window::default_attributes()
            .with_title(format!("render-proto {} {}x{}", a.cmd, a.cols, a.rows))
            .with_inner_size(LogicalSize::new(800.0, 600.0))
            .with_resizable(false)
            // 置顶但不抢焦点：压测期间用户切换窗口也不会把它完全遮住（被遮住时 wgpu-metal 会返回 Occluded）
            .with_window_level(if std::env::var_os("PROTO_NORMAL_LEVEL").is_some() {
                winit::window::WindowLevel::Normal
            } else {
                winit::window::WindowLevel::AlwaysOnTop
            })
            .with_active(false)
            .with_visible(false);
        let window = Arc::new(el.create_window(attrs).expect("创建窗口失败"));
        let scale = a.scale_override.map(|s| s as f64).unwrap_or_else(|| window.scale_factor());
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance.create_surface(window.clone()).expect("create_surface");
        let (gpu, adapter_desc) = Gpu::with_instance(instance, Some(&surface));
        let font_px = a.font_pt * scale as f32;
        let t = Instant::now();
        let glyphs = GlyphCache::new(&gpu.device, FONT_FAMILY, font_px);
        let font_init = t.elapsed();
        let (cw, ch) = (glyphs.metrics.cell_w, glyphs.metrics.cell_h);
        let want = PhysicalSize::new(cw * a.cols as u32, ch * a.rows as u32);
        let _ = window.request_inner_size(want);
        window.set_visible(true);
        let got = window.inner_size();
        let caps = surface.get_capabilities(&gpu.adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| *f == wgpu::TextureFormat::Bgra8Unorm)
            .unwrap_or(caps.formats[0]);
        let want_mode = match a.present.as_str() {
            "fifo" => wgpu::PresentMode::Fifo,
            "auto-novsync" => wgpu::PresentMode::AutoNoVsync,
            _ => wgpu::PresentMode::Immediate,
        };
        let present_mode = if want_mode == wgpu::PresentMode::Immediate && !caps.present_modes.contains(&want_mode) {
            log::warn!("Immediate 不支持，回退 AutoNoVsync");
            wgpu::PresentMode::AutoNoVsync
        } else {
            want_mode
        };
        let mut config = surface.get_default_config(&gpu.adapter, got.width.max(1), got.height.max(1)).expect("default config");
        config.format = format;
        config.present_mode = present_mode;
        config.desired_maximum_frame_latency = a.latency;
        surface.configure(&gpu.device, &config);
        let present_actual = format!("{:?} (caps {:?})", present_mode, caps.present_modes);
        let renderer = Renderer::new(&gpu, &glyphs, format, a.cols, a.rows, (got.width, got.height));
        let mut info = vec![
            format!("adapter: {adapter_desc}"),
            format!("scale_factor: {scale}  font: {FONT_FAMILY} {}pt = {font_px}px", a.font_pt),
            format!("cell: {cw}x{ch} px, grid {}x{}, 期望 {}x{} 实际 surface {}x{}", a.cols, a.rows, want.width, want.height, got.width, got.height),
            format!("surface format: {format:?}, present: {present_actual}, latency {}", a.latency),
            format!("FontSystem 初始化(含系统字体扫描) {:.1} ms", font_init.as_secs_f64() * 1000.0),
        ];
        let (grid, content) = if a.cmd == "show" {
            let (g, parse, conv) = term::build_showcase(a.cols, a.rows);
            info.push(format!(
                "alacritty_terminal 解析展示 ANSI {:.3} ms, Term->Grid 转换 {:.3} ms",
                parse.as_secs_f64() * 1000.0,
                conv.as_secs_f64() * 1000.0
            ));
            (g, None)
        } else {
            let mut g = Grid::new(a.cols, a.rows);
            let mut c = Content::new(&a.mode);
            c.init(&mut g);
            (g, Some(c))
        };
        for l in &info {
            println!("{l}");
        }
        el.set_control_flow(ControlFlow::Poll);
        self.state = Some(State {
            window,
            surface,
            config,
            gpu,
            glyphs,
            renderer,
            grid,
            content,
            stats: Stats::default(),
            start: Instant::now(),
            last_frame: None,
            frame_no: 0,
            present_actual,
            adapter_desc,
            scale,
            screenshot_done: false,
            window_shot_started: false,
            finished: false,
            show_info: info,
            first_frame: None,
        });
    }

    fn frame(&mut self, el: &ActiveEventLoop) {
        let a = self.args.clone();
        let Some(s) = self.state.as_mut() else { return };
        if s.finished {
            return;
        }
        // 1. 获取 drawable（窗口被遮挡时 wgpu-metal 直接返回 Occluded，不计入统计）
        let ta = Instant::now();
        let tex = match s.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            other => {
                let name = match other {
                    wgpu::CurrentSurfaceTexture::Timeout => "Timeout",
                    wgpu::CurrentSurfaceTexture::Occluded => "Occluded",
                    wgpu::CurrentSurfaceTexture::Outdated => "Outdated",
                    wgpu::CurrentSurfaceTexture::Lost => "Lost",
                    _ => "Validation",
                };
                if s.stats.skipped < 3 {
                    log::warn!("get_current_texture: {name} (frame {})", s.frame_no);
                }
                s.stats.skipped += 1;
                *s.stats.skip_reasons.entry(name).or_default() += 1;
                if name != "Occluded" {
                    s.surface.configure(&s.gpu.device, &s.config);
                }
                s.last_frame = None;
                if s.frame_no == 0 {
                    s.start = Instant::now();
                }
                if self.t_launch.elapsed().as_secs_f32() > a.secs + 20.0 {
                    println!("窗口一直不可见，放弃");
                    s.finished = true;
                    finish(&a, s);
                    el.exit();
                }
                std::thread::sleep(Duration::from_millis(2));
                return;
            }
        };
        let acquire_t = ta.elapsed();
        let t0 = ta;
        if let Some(last) = s.last_frame {
            if s.frame_no > WARMUP_FRAMES {
                s.stats.frame.push(t0 - last);
            }
        }
        s.last_frame = Some(t0);
        if s.frame_no == 0 {
            s.start = Instant::now();
        }

        // 2. 内容变化（模拟终端状态更新，不算渲染器开销）
        let tc = Instant::now();
        if let Some(c) = s.content.as_mut() {
            if s.frame_no > 0 || c.mode == "cjk" {
                c.step(&mut s.grid);
            }
        }
        let content_t = tc.elapsed();

        // 3. 构建实例 + 上传
        let r0 = s.glyphs.stats.clone();
        let bt = s.renderer.prepare(&mut s.grid, &mut s.glyphs, &s.gpu.queue, a.damage);

        // 4. 编码 + 提交 + present
        let tsub = Instant::now();
        let view = tex.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = s.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        s.renderer.encode(&mut enc, &view);
        let shot = if a.cmd == "show" && !s.screenshot_done && s.frame_no >= 1 {
            let off = Offscreen::new(&s.gpu.device, s.renderer.format, (s.config.width, s.config.height));
            s.renderer.encode(&mut enc, &off.view);
            Some(off)
        } else {
            None
        };
        s.gpu.queue.submit([enc.finish()]);
        s.gpu.queue.present(tex);
        let sp_t = tsub.elapsed();
        let gpu_t = if a.gpu_sync {
            let tg = Instant::now();
            s.gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).ok();
            Some(tg.elapsed())
        } else {
            None
        };
        if let Some(off) = shot {
            off.save_png(&s.gpu, &a.out);
            s.screenshot_done = true;
            println!("截图已保存: {}", a.out);
        }
        let cpu_t = t0.elapsed();
        if s.frame_no == 0 {
            s.first_frame = Some(cpu_t.as_secs_f64() * 1000.0);
            println!(
                "首帧: 总 {:.2} ms (build {:.2} ms, 其中 shaping {:.2} / raster {:.2} / atlas upload {:.2} ms, 新字形 {}), 启动到首帧 {:.1} ms",
                cpu_t.as_secs_f64() * 1000.0,
                bt.build.as_secs_f64() * 1000.0,
                (s.glyphs.stats.shape_time - r0.shape_time).as_secs_f64() * 1000.0,
                (s.glyphs.stats.raster_time - r0.raster_time).as_secs_f64() * 1000.0,
                (s.glyphs.stats.upload_time - r0.upload_time).as_secs_f64() * 1000.0,
                s.glyphs.stats.misses - r0.misses,
                self.t_launch.elapsed().as_secs_f64() * 1000.0,
            );
        }
        if a.mode == "cjk" && s.frame_no < 12 {
            let st = &s.glyphs.stats;
            let new = st.misses - r0.misses;
            let line = format!(
                "{{\"frame\":{},\"new_glyphs\":{},\"build_ms\":{:.3},\"shape_ms\":{:.3},\"raster_ms\":{:.3},\"atlas_upload_ms\":{:.3},\"upload_kb\":{:.1},\"cpu_total_ms\":{:.3},\"atlas_used\":{:.3},\"atlas_resets\":{}}}",
                s.frame_no,
                new,
                bt.build.as_secs_f64() * 1000.0,
                (st.shape_time - r0.shape_time).as_secs_f64() * 1000.0,
                (st.raster_time - r0.raster_time).as_secs_f64() * 1000.0,
                (st.upload_time - r0.upload_time).as_secs_f64() * 1000.0,
                (st.upload_bytes - r0.upload_bytes) as f64 / 1024.0,
                cpu_t.as_secs_f64() * 1000.0,
                s.glyphs.mask_atlas_used(),
                st.atlas_resets
            );
            println!("cjk {line}");
            s.stats.cold.push(line);
        }
        if s.frame_no > WARMUP_FRAMES {
            let st = &mut s.stats;
            st.content.push(content_t);
            st.build.push(bt.build);
            st.upload.push(bt.upload);
            st.acquire.push(acquire_t);
            st.submit_present.push(sp_t);
            if let Some(g) = gpu_t {
                st.gpu_wait.push(g);
            }
            st.cpu_total.push(cpu_t - content_t);
            st.frames += 1;
            st.upload_bytes += bt.upload_bytes as u64;
            st.rows_rebuilt += bt.rows_rebuilt as u64;
        }
        s.frame_no += 1;

        if s.start.elapsed().as_secs_f32() >= a.secs {
            s.finished = true;
            finish(&a, s);
            el.exit();
        } else if a.cmd == "show" {
            // 额外用系统 screencapture 抓一次真实窗口（验证 present 到屏幕后的颜色/缩放），需要屏幕录制权限
            if !s.window_shot_started && s.start.elapsed().as_secs_f32() > 1.2 {
                s.window_shot_started = true;
                if let (Ok(pos), size) = (s.window.inner_position(), s.window.inner_size()) {
                    let k = s.window.scale_factor();
                    let r = format!(
                        "{},{},{},{}",
                        (pos.x as f64 / k).round(),
                        (pos.y as f64 / k).round(),
                        (size.width as f64 / k).round(),
                        (size.height as f64 / k).round()
                    );
                    let out = a.out.replace(".png", "-window.png");
                    match std::process::Command::new("/usr/sbin/screencapture").args(["-x", "-R", &r, &out]).spawn() {
                        Ok(_) => println!("screencapture -R {r} -> {out}"),
                        Err(e) => println!("screencapture 失败: {e}"),
                    }
                }
            }
            // 展示模式不需要狂刷
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

fn finish(a: &Args, s: &State) {
    let st = &s.stats;
    let measured = st.frame.0.iter().sum::<f64>() / 1000.0;
    let fps = if measured > 0.0 { st.frame.0.len() as f64 / measured } else { 0.0 };
    let g = &s.glyphs;
    let fallback: Vec<String> = {
        let mut v: Vec<_> = g.fallback_fonts.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1));
        v.iter().take(8).map(|(k, n)| format!("{k}:{n}")).collect()
    };
    let json = format!(
        "{{\"tag\":\"{}\",\"cmd\":\"{}\",\"mode\":\"{}\",\"cols\":{},\"rows\":{},\"cell\":[{},{}],\"surface\":[{},{}],\"scale\":{},\"damage\":{},\"present\":\"{}\",\"latency\":{},\"gpu_sync\":{},\"frames\":{},\"skipped\":{},\"skip_reasons\":\"{}\",\"fps\":{:.1},\"frame_ms\":{},\"content_ms\":{},\"build_ms\":{},\"upload_ms\":{},\"acquire_ms\":{},\"submit_present_ms\":{},\"gpu_wait_ms\":{},\"cpu_render_ms\":{},\"upload_mb_per_frame\":{:.3},\"rows_rebuilt_per_frame\":{:.1},\"instances\":{},\"cached_glyphs\":{},\"color_glyphs\":{},\"atlas_used\":{:.3},\"atlas_resets\":{},\"glyph_misses\":{},\"shape_ms_total\":{:.2},\"raster_ms_total\":{:.2},\"atlas_upload_ms_total\":{:.2},\"first_frame_ms\":{:.2},\"fallback\":\"{}\",\"adapter\":\"{}\"}}",
        a.tag,
        a.cmd,
        a.mode,
        a.cols,
        a.rows,
        g.metrics.cell_w,
        g.metrics.cell_h,
        s.config.width,
        s.config.height,
        s.scale,
        a.damage,
        s.present_actual.split(' ').next().unwrap_or(""),
        a.latency,
        a.gpu_sync,
        st.frames,
        st.skipped,
        format!("{:?}", st.skip_reasons).replace('"', ""),
        fps,
        st.frame.json(),
        st.content.json(),
        st.build.json(),
        st.upload.json(),
        st.acquire.json(),
        st.submit_present.json(),
        st.gpu_wait.json(),
        st.cpu_total.json(),
        st.upload_bytes as f64 / st.frames.max(1) as f64 / 1e6,
        st.rows_rebuilt as f64 / st.frames.max(1) as f64,
        s.renderer.instances.len(),
        g.cached_glyphs(),
        g.stats.color_glyphs,
        g.mask_atlas_used(),
        g.stats.atlas_resets,
        g.stats.misses,
        g.stats.shape_time.as_secs_f64() * 1000.0,
        g.stats.raster_time.as_secs_f64() * 1000.0,
        g.stats.upload_time.as_secs_f64() * 1000.0,
        s.first_frame.unwrap_or(0.0),
        fallback.join(" "),
        s.adapter_desc.replace('"', "'"),
    );
    println!(
        "== {} {}x{} mode={} damage={} present={} | FPS {:.1} | frame p50 {:.3} p99 {:.3} ms | build p50 {:.3} p99 {:.3} | upload p50 {:.3} | acquire p50 {:.3} p99 {:.3} | submit+present p50 {:.3} p99 {:.3} | gpu_wait p50 {:.3}",
        a.tag, a.cols, a.rows, a.mode, a.damage, s.present_actual, fps,
        st.frame.pct(0.5), st.frame.pct(0.99), st.build.pct(0.5), st.build.pct(0.99), st.upload.pct(0.5),
        st.acquire.pct(0.5), st.acquire.pct(0.99), st.submit_present.pct(0.5), st.submit_present.pct(0.99), st.gpu_wait.pct(0.5)
    );
    for l in &s.show_info {
        log::debug!("{l}");
    }
    println!("RESULT {json}");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("results/bench.jsonl") {
        let _ = writeln!(f, "{json}");
        for c in &st.cold {
            let _ = writeln!(f, "{{\"tag\":\"{}\",\"cold\":{c}}}", a.tag);
        }
    }
    let _ = &s.window;
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.state.is_none() {
            self.init(el);
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                if let Some(s) = self.state.as_mut() {
                    if size.width > 0 && size.height > 0 && (size.width != s.config.width || size.height != s.config.height) {
                        s.config.width = size.width;
                        s.config.height = size.height;
                        s.surface.configure(&s.gpu.device, &s.config);
                        s.renderer.set_screen(&s.gpu.queue, (size.width, size.height));
                        log::info!("surface resized -> {}x{}", size.width, size.height);
                    }
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(s) = self.state.as_mut() {
                    if (scale_factor - s.scale).abs() > 1e-6 && self.args.scale_override.is_none() {
                        log::info!("scale factor {} -> {}", s.scale, scale_factor);
                        s.scale = scale_factor;
                        s.glyphs.rescale(self.args.font_pt * scale_factor as f32);
                        s.grid.mark_all_dirty();
                    }
                }
            }
            WindowEvent::RedrawRequested => {}
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        // 不走 request_redraw：macOS 上 RedrawRequested 绑定 display cycle，会把帧率锁到刷新率
        self.frame(el);
    }
}

// ---------------------------------------------------------------- 离屏压测（无窗口、无 present）

fn offscreen_bench(a: &Args, (w, h): (u32, u32)) {
    let (gpu, desc) = Gpu::new(None);
    let scale = a.scale_override.unwrap_or(2.0);
    let font_px = a.font_pt * scale;
    let mut glyphs = GlyphCache::new(&gpu.device, FONT_FAMILY, font_px);
    let (cw, ch) = (glyphs.metrics.cell_w, glyphs.metrics.cell_h);
    let format = wgpu::TextureFormat::Bgra8Unorm;
    let off = Offscreen::new(&gpu.device, format, (w, h));
    let mut renderer = Renderer::new(&gpu, &glyphs, format, a.cols, a.rows, (w, h));
    let mut grid = Grid::new(a.cols, a.rows);
    let mut content = Content::new(&a.mode);
    content.init(&mut grid);
    println!("adapter: {desc}");
    println!("offscreen {w}x{h}, cell {cw}x{ch}, grid 像素 {}x{}", cw * a.cols as u32, ch * a.rows as u32);
    let mut st = Stats::default();
    let start = Instant::now();
    let mut last: Option<Instant> = None;
    let mut n = 0u64;
    while start.elapsed().as_secs_f32() < a.secs {
        let t0 = Instant::now();
        if let Some(l) = last {
            if n > WARMUP_FRAMES {
                st.frame.push(t0 - l);
            }
        }
        last = Some(t0);
        let tc = Instant::now();
        if n > 0 {
            content.step(&mut grid);
        }
        let ct = tc.elapsed();
        let bt = renderer.prepare(&mut grid, &mut glyphs, &gpu.queue, a.damage);
        let ts = Instant::now();
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        renderer.encode(&mut enc, &off.view);
        gpu.queue.submit([enc.finish()]);
        let sp = ts.elapsed();
        let tg = Instant::now();
        gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).ok();
        let gw = tg.elapsed();
        if n > WARMUP_FRAMES {
            st.content.push(ct);
            st.build.push(bt.build);
            st.upload.push(bt.upload);
            st.submit_present.push(sp);
            st.gpu_wait.push(gw);
            st.cpu_total.push(t0.elapsed() - ct);
            st.frames += 1;
            st.upload_bytes += bt.upload_bytes as u64;
            st.rows_rebuilt += bt.rows_rebuilt as u64;
        }
        n += 1;
    }
    if a.out != "screenshot.png" {
        off.save_png(&gpu, &a.out);
    }
    let measured = st.frame.0.iter().sum::<f64>() / 1000.0;
    let fps = st.frame.0.len() as f64 / measured.max(1e-9);
    println!(
        "== {} offscreen {}x{} grid {}x{} mode={} | 帧率(串行 CPU+GPU) {:.1} | frame p50 {:.3} p99 {:.3} | build p50 {:.3} p99 {:.3} | upload p50 {:.3} | submit p50 {:.3} | gpu_wait p50 {:.3} p99 {:.3}",
        a.tag, w, h, a.cols, a.rows, a.mode, fps, st.frame.pct(0.5), st.frame.pct(0.99), st.build.pct(0.5), st.build.pct(0.99),
        st.upload.pct(0.5), st.submit_present.pct(0.5), st.gpu_wait.pct(0.5), st.gpu_wait.pct(0.99)
    );
    let json = format!(
        "{{\"tag\":\"{}\",\"cmd\":\"offscreen\",\"mode\":\"{}\",\"cols\":{},\"rows\":{},\"cell\":[{cw},{ch}],\"surface\":[{w},{h}],\"damage\":{},\"frames\":{},\"fps\":{:.1},\"frame_ms\":{},\"build_ms\":{},\"upload_ms\":{},\"submit_ms\":{},\"gpu_wait_ms\":{},\"cpu_render_ms\":{},\"upload_mb_per_frame\":{:.3},\"instances\":{},\"adapter\":\"{}\"}}",
        a.tag, a.mode, a.cols, a.rows, a.damage, st.frames, fps, st.frame.json(), st.build.json(), st.upload.json(),
        st.submit_present.json(), st.gpu_wait.json(), st.cpu_total.json(),
        st.upload_bytes as f64 / st.frames.max(1) as f64 / 1e6, renderer.instances.len(), desc.replace('"', "'")
    );
    println!("RESULT {json}");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("results/bench.jsonl") {
        let _ = writeln!(f, "{json}");
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,render_proto=info")).init();
    let t_launch = Instant::now();
    let args = parse_args();
    let _ = std::fs::create_dir_all("results");
    if let (true, Some(sz)) = (args.cmd == "bench", args.offscreen) {
        offscreen_bench(&args, sz);
        return;
    }
    let el = EventLoop::new().expect("event loop");
    let mut app = App { args, state: None, t_launch };
    el.run_app(&mut app).expect("run_app");
}
