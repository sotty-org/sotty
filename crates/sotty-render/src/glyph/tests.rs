use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::*;
use crate::font::coretext::CoreTextFonts;
use crate::font::{CellMetrics, FontConfig, Resolved};

fn gpu() -> (wgpu::Device, wgpu::Queue) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("没有 GPU adapter");
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        .expect("request_device")
}

fn fonts() -> Arc<CoreTextFonts> {
    let cfg = FontConfig {
        family: "Menlo".into(),
        size_pt: 14.0,
        fallback: Vec::new(),
        cell_height: 1.0,
        language: Some("zh-Hans".into()),
        thicken: false,
    };
    Arc::new(CoreTextFonts::new(&cfg, 2.0).unwrap())
}

struct Fixture<B: FontBackend = CoreTextFonts> {
    device: wgpu::Device,
    queue: wgpu::Queue,
    glyphs: Glyphs<B>,
    wakes: Arc<AtomicUsize>,
}

fn fixture(cfg: GlyphConfig) -> Fixture {
    fixture_with(cfg, fonts())
}

fn fixture_with<B: FontBackend>(cfg: GlyphConfig, fonts: Arc<B>) -> Fixture<B> {
    let (device, queue) = gpu();
    let wakes = Arc::new(AtomicUsize::new(0));
    let w = wakes.clone();
    let glyphs = Glyphs::new(
        &device,
        fonts,
        cfg,
        Arc::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
        }),
    );
    Fixture {
        device,
        queue,
        glyphs,
        wakes,
    }
}

impl<B: FontBackend> Fixture<B> {
    fn frame(&mut self, f: impl FnOnce(&mut Glyphs<B>)) -> GlyphFrame {
        self.glyphs.begin_frame();
        f(&mut self.glyphs);
        let mut enc = self.device.create_command_encoder(&Default::default());
        let out = self.glyphs.end_frame(&self.device, &mut enc);
        self.queue.submit([enc.finish()]);
        out
    }

    /// 读回某个字形在图集里的像素，返回 coverage（或 alpha）之和
    fn coverage(&self, g: AtlasGlyph) -> u64 {
        let tex = if g.kind == GlyphKind::Color {
            self.glyphs.color_tex.texture()
        } else {
            self.glyphs.mask_tex.texture()
        };
        let bpp = if g.kind == GlyphKind::Color { 4 } else { 1 };
        let (w, h) = (g.width as u32, g.height as u32);
        let bpr = (w * bpp).next_multiple_of(256);
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (bpr * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: g.placement.x as u32,
                    y: g.placement.y as u32,
                    z: g.placement.page as u32,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([enc.finish()]);
        buf.map_async(wgpu::MapMode::Read, .., |r| r.expect("map"));
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(60)),
            })
            .expect("poll 60 秒内没有完成");
        let data = buf.get_mapped_range(..).expect("mapped");
        (0..h as usize)
            .flat_map(|y| {
                let row = &data[y * bpr as usize..y * bpr as usize + (w * bpp) as usize];
                // 彩色只看 alpha
                row.iter()
                    .enumerate()
                    .filter(move |(i, _)| bpp == 1 || i % 4 == 3)
                    .map(|(_, &b)| b as u64)
                    .collect::<Vec<_>>()
            })
            .sum()
    }
}

/// 包一层 CoreText 后端：数渲染线程上的选字次数和光栅化次数；闸门关着时光栅化停在入口等，
/// 用来确定地控制 worker 手上有几个任务，不靠计时
struct Probe {
    inner: CoreTextFonts,
    render_thread: ThreadId,
    render_thread_resolves: AtomicUsize,
    rasterized: AtomicUsize,
    gate: Mutex<bool>,
    opened: Condvar,
}

impl Probe {
    fn new(gate_open: bool) -> Arc<Probe> {
        Arc::new(Probe {
            inner: Arc::into_inner(fonts()).unwrap(),
            render_thread: std::thread::current().id(),
            render_thread_resolves: AtomicUsize::new(0),
            rasterized: AtomicUsize::new(0),
            gate: Mutex::new(gate_open),
            opened: Condvar::new(),
        })
    }

    fn open(&self) {
        *self.gate.lock().unwrap() = true;
        self.opened.notify_all();
    }
}

impl FontBackend for Probe {
    type Face = <CoreTextFonts as FontBackend>::Face;

    fn metrics(&self) -> CellMetrics {
        self.inner.metrics()
    }

    fn resolve(&self, text: &str, style: Style) -> Resolved<Self::Face> {
        if std::thread::current().id() == self.render_thread {
            self.render_thread_resolves.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.resolve(text, style)
    }

    fn rasterize(&self, text: &str, resolved: &Resolved<Self::Face>, span: u8) -> RasterOutput {
        self.rasterized.fetch_add(1, Ordering::SeqCst);
        let mut open = self.gate.lock().unwrap();
        while !*open {
            open = self.opened.wait(open).unwrap();
        }
        drop(open);
        self.inner.rasterize(text, resolved, span)
    }
}

/// 等一个条件成立。上限只防测试卡死，不是性能要求
fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !cond() {
        assert!(Instant::now() < deadline, "30 秒内没有等到: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn ready(l: Lookup) -> AtlasGlyph {
    match l {
        Lookup::Ready(g) => g,
        other => panic!("期望 Ready，得到 {other:?}"),
    }
}

#[test]
fn sync_path_uploads_into_atlas() {
    let mut f = fixture(GlyphConfig {
        sync_budget: Duration::from_secs(1),
        ..Default::default()
    });
    let mut got = None;
    f.frame(|g| {
        let k = g.key("A", Style::REGULAR, 1);
        got = Some(ready(g.get(k)));
        let space = g.key(" ", Style::REGULAR, 1);
        assert_eq!(g.get(space), Lookup::Empty);
    });
    let a = got.unwrap();
    assert_eq!(a.kind, GlyphKind::Mask);
    assert!(f.coverage(a) > 5_000, "图集里的 A 是空的");
    // 第二次命中缓存，位置不变
    f.frame(|g| {
        let k = g.key("A", Style::REGULAR, 1);
        assert_eq!(ready(g.get(k)), a);
    });
}

#[test]
fn over_budget_goes_async_and_wakes() {
    let mut f = fixture(GlyphConfig {
        sync_budget: Duration::ZERO,
        ..Default::default()
    });
    let texts: Vec<String> = (0x4E00u32..0x4E00 + 50)
        .filter_map(char::from_u32)
        .map(String::from)
        .collect();
    let frame = f.frame(|g| {
        for t in &texts {
            let k = g.key(t, Style::REGULAR, 2);
            assert_eq!(g.get(k), Lookup::Pending);
        }
    });
    assert_eq!(frame.submitted, 50);
    assert!(f.glyphs.has_backlog());

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready_total = 0;
    while ready_total < 50 {
        assert!(
            Instant::now() < deadline,
            "worker 没有按时完成，已完成 {ready_total}"
        );
        std::thread::sleep(Duration::from_millis(5));
        ready_total += f.frame(|_| {}).newly_ready;
    }
    assert!(!f.glyphs.has_backlog());
    let wakes = f.wakes.load(Ordering::Relaxed);
    assert!((1..50).contains(&wakes), "唤醒应当被合并，实际 {wakes} 次");

    let mut g0 = None;
    f.frame(|g| {
        let k = g.key(&texts[0], Style::REGULAR, 2);
        g0 = Some(ready(g.get(k)));
    });
    assert!(f.coverage(g0.unwrap()) > 10_000);
}

#[test]
fn zwj_emoji_lands_in_color_atlas() {
    let mut f = fixture(GlyphConfig {
        sync_budget: Duration::from_secs(1),
        ..Default::default()
    });
    let mut got = None;
    f.frame(|g| {
        let k = g.key("👨\u{200d}👩\u{200d}👧", Style::REGULAR, 2);
        got = Some(ready(g.get(k)));
    });
    let e = got.unwrap();
    assert_eq!(e.kind, GlyphKind::Color);
    assert!(f.coverage(e) > 10_000);
}

#[test]
fn full_atlas_grows_then_evicts_without_losing_glyphs() {
    // 128×128 的小页，最多 2 页，每页只放得下十来个汉字
    let mut f = fixture(GlyphConfig {
        mask_page: 128,
        mask_pages: 2,
        sync_budget: Duration::from_secs(1),
        ..Default::default()
    });
    let mut first = None;
    let mut grew = false;
    let mut evicted = false;
    for (i, c) in (0x4E00u32..0x4E00 + 80)
        .filter_map(char::from_u32)
        .enumerate()
    {
        let frame = f.frame(|g| {
            let k = g.key(&c.to_string(), Style::REGULAR, 2);
            let got = ready(g.get(k));
            if i == 0 {
                first = Some((k, got));
            }
        });
        grew |= frame.textures_changed;
        evicted |= frame.evicted;
    }
    assert!(grew, "第一页满了应当扩层");
    assert!(evicted, "两页都满了应当淘汰");
    assert_eq!(f.glyphs.mask_tex.layers(), 2);
    // 第一个字所在的页早被淘汰，再取会重新光栅化，并且像素正确
    let (k, old) = first.unwrap();
    let mut again = None;
    f.frame(|g| again = Some(ready(g.get(k))));
    let again = again.unwrap();
    assert_ne!(again.placement.generation, old.placement.generation);
    assert!(f.coverage(again) > 10_000);
}

/// §8 第 9 项：图集满了淘汰时没有单帧卡顿。原型是整个图集清空、屏上的字当场全部重画（约 86 ms）。
/// 不计时（负载高时会误报），数光栅化次数：
/// - 每帧只画这一帧新出现的那个字，淘汰发生的那一帧也一样，被淘汰的字不在这一帧补画；
/// - 只淘汰最久没用的一页，另一页上的字再取时不重画；
/// - 被淘汰的字下次用到时各重画一次
#[test]
fn eviction_drops_one_page_and_redraws_lazily() {
    let probe = Probe::new(true);
    let mut f = fixture_with(
        GlyphConfig {
            mask_page: 128,
            mask_pages: 2,
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
        probe.clone(),
    );
    let rasterized = || probe.rasterized.load(Ordering::SeqCst);
    let mut placed: Vec<(GlyphKey, AtlasGlyph)> = Vec::new();
    let mut evicted_page = None;
    for c in (0x4E00u32..0x4E00 + 200).filter_map(char::from_u32) {
        let before = rasterized();
        let mut got = None;
        let frame = f.frame(|g| {
            let k = g.key(&c.to_string(), Style::REGULAR, 2);
            got = Some((k, ready(g.get(k))));
        });
        assert_eq!(rasterized() - before, 1, "这一帧画了不止新出现的那个字");
        let (k, g) = got.unwrap();
        if frame.evicted {
            evicted_page = Some(g.placement.page);
            break;
        }
        placed.push((k, g));
    }
    let page = evicted_page.expect("两页都满了应当淘汰");
    let (on_evicted, survived): (Vec<_>, Vec<_>) =
        placed.iter().partition(|(_, g)| g.placement.page == page);
    assert!(!survived.is_empty() && !on_evicted.is_empty());
    // 另一页上的字：还在，不重画
    let before = rasterized();
    f.frame(|g| {
        for (k, old) in &survived {
            assert_eq!(ready(g.get(*k)), *old);
        }
    });
    assert_eq!(rasterized(), before, "没被淘汰的那一页上的字被重画了");
    // 被淘汰那一页上的字：用到时各重画一次
    let before = rasterized();
    f.frame(|g| {
        for (k, _) in &on_evicted {
            g.get(*k);
        }
    });
    assert_eq!(rasterized() - before, on_evicted.len());
}

/// 审查 #5：选字（resolve）不能在渲染线程上无限制地跑。一屏 700 个不同的 emoji，
/// 审查时首帧 115 ms；现在超出预算的部分连选字一起交给 worker。
/// 不计时（负载高时会误报）：数渲染线程上的选字次数，只能等于在预算内当场画的字数
#[test]
fn resolve_counts_against_sync_budget() {
    let emoji: Vec<String> = (0x1F300u32..0x1F300 + 700)
        .filter_map(char::from_u32)
        .map(String::from)
        .collect();
    for budget in [GlyphConfig::default().sync_budget, Duration::ZERO] {
        let probe = Probe::new(true);
        let mut f = fixture_with(
            GlyphConfig {
                sync_budget: budget,
                ..Default::default()
            },
            probe.clone(),
        );
        let frame = f.frame(|g| {
            for e in &emoji {
                let k = g.key(e, Style::REGULAR, 2);
                g.get(k);
            }
        });
        assert_eq!(frame.sync_rasterized + frame.submitted, emoji.len());
        assert_eq!(
            probe.render_thread_resolves.load(Ordering::SeqCst),
            frame.sync_rasterized,
            "预算 {budget:?}：交给 worker 的字也在渲染线程上选了字体"
        );
        if budget.is_zero() {
            assert_eq!(frame.submitted, emoji.len());
        } else {
            assert!(frame.submitted > 600, "大部分应当交给 worker: {frame:?}");
        }
    }
}

/// 审查 #4：换字号、换字体时丢掉旧的 Glyphs，不能等 worker 把队列里的冷字形画完（审查时阻塞
/// 178 ms），只等正在画的那几个。不计时：闸门让两个 worker 各停在一个字上，Drop 置上取消标志以后
/// 再放行，之后不能再有字被画。
///
/// 覆盖缺口：这里只测 Workers 的取消机制，不测 `Renderer::set_font_size` → `reload_fonts` 的接线
/// （换掉 `self.glyphs`、丢掉旧的）。那一段如果改成先排空队列再换，这个测试发现不了
#[test]
fn dropping_glyphs_skips_queued_jobs() {
    let probe = Probe::new(false);
    let workers = GlyphConfig::default().workers;
    let mut f = fixture_with(
        GlyphConfig {
            sync_budget: Duration::ZERO,
            ..Default::default()
        },
        probe.clone(),
    );
    let texts: Vec<String> = (0x4E00u32..0x4E00 + 4000)
        .filter_map(char::from_u32)
        .map(String::from)
        .collect();
    let frame = f.frame(|g| {
        for t in &texts {
            let k = g.key(t, Style::REGULAR, 2);
            g.get(k);
        }
    });
    assert_eq!(frame.submitted, texts.len());
    wait_until("每个 worker 都拿到一个字", || {
        probe.rasterized.load(Ordering::SeqCst) == workers
    });
    let cancelled = f.glyphs.workers.cancelled();
    let glyphs = f.glyphs;
    let dropper = std::thread::spawn(move || drop(glyphs));
    wait_until("Drop 置上取消标志", || {
        cancelled.load(Ordering::Acquire)
    });
    probe.open();
    dropper.join().unwrap();
    assert_eq!(
        probe.rasterized.load(Ordering::SeqCst),
        workers,
        "取消以后 worker 还在画队列里的字"
    );
}

/// 复查补充 #1：彩色字形宽过暂存图（> 1024 px，约 430pt@2x）时不能 panic，并且要正确上传。
/// Apple Color Emoji 的位图最大约 1009 px，靠字号凑不出来，所以直接放一张合成的 1100 px 位图。
#[test]
fn huge_color_glyph_is_uploaded() {
    let mut f = fixture(GlyphConfig {
        color_page: 2048,
        ..Default::default()
    });
    let mut got = None;
    f.frame(|g| {
        let key = g.key("X", Style::BOLD_ITALIC, 2);
        let out = RasterOutput {
            kind: Some(GlyphKind::Color),
            width: 1100,
            height: 40,
            offset: [0, 0],
            pixels: vec![255; 1100 * 40 * 4],
        };
        match g.place(key, out) {
            Some(Slot::Ready(a)) => got = Some(a),
            _ => panic!("超宽字形没放进图集"),
        }
    });
    let e = got.unwrap();
    assert_eq!(e.width, 1100);
    // 每个像素 alpha 都是 255
    assert_eq!(f.coverage(e), 1100 * 40 * 255, "超宽彩色字形没有正确上传");
}

/// ASCII 快表：页被淘汰之后不能再交出旧位置（那块地方已经给了别的字）
#[test]
fn ascii_fast_path_drops_glyphs_after_eviction() {
    let mut f = fixture(GlyphConfig {
        mask_page: 128,
        mask_pages: 1,
        sync_budget: Duration::from_secs(5),
        ..Default::default()
    });
    let key = |f: &Fixture, c| f.glyphs.key_char(c, Style::REGULAR, 1);
    let (a, b, c) = (key(&f, 'a'), key(&f, 'b'), key(&f, 'c'));
    let mut old = Vec::new();
    // 第一次 get 画字，第二次走快表
    f.frame(|g| {
        for k in [a, c] {
            g.get(k);
            old.push(ready(g.get(k)));
        }
    });
    let mut evicted = false;
    for ch in (0x4E00u32..0x4E00 + 80).filter_map(char::from_u32) {
        let frame = f.frame(|g| {
            let k = g.key(&ch.to_string(), Style::REGULAR, 2);
            g.get(k);
        });
        if frame.evicted {
            evicted = true;
            break;
        }
    }
    assert!(evicted, "一页满了应当淘汰");
    let mut again = Vec::new();
    f.frame(|g| {
        // 淘汰之后直接查
        again.push(ready(g.get(a)));
        // 'b' 进快表、快表换到新的一代之后再查：'c' 的旧条目不能因此又变得可信
        g.get(b);
        g.get(b);
        again.push(ready(g.get(c)));
    });
    for (old, again) in old.iter().zip(&again) {
        assert_ne!(again.placement.generation, old.placement.generation);
        assert!(f.coverage(*again) > 500);
    }
}

/// 只有一页的图集：先画 'a' 并让它进快表，再一帧一个汉字把这一页正好填满（不淘汰）。
/// 返回 'a' 的键和位置，以及下一个放不下的字的键
fn page_full_after_ascii() -> (Fixture, GlyphKey, AtlasGlyph, GlyphKey) {
    let cfg = || GlyphConfig {
        mask_page: 128,
        mask_pages: 1,
        sync_budget: Duration::from_secs(5),
        ..Default::default()
    };
    let cjk = || (0x4E00u32..0x4E00 + 80).filter_map(char::from_u32);
    let setup = |f: &mut Fixture| {
        let a = f.glyphs.key_char('a', Style::REGULAR, 1);
        let mut placed = None;
        // 第一次 get 画字，第二次才进快表
        f.frame(|g| {
            g.get(a);
            placed = Some(ready(g.get(a)));
        });
        (a, placed.unwrap())
    };
    // 先数出 'a' 之后这一页还放得下几个汉字（同一台机器、同一字体，结果确定）
    let mut probe = fixture(cfg());
    setup(&mut probe);
    let fits = cjk()
        .position(|c| {
            probe
                .frame(|g| {
                    let k = g.key(&c.to_string(), Style::REGULAR, 2);
                    g.get(k);
                })
                .evicted
        })
        .expect("一页满了应当淘汰");
    let mut f = fixture(cfg());
    let (a, placed) = setup(&mut f);
    for c in cjk().take(fits) {
        let frame = f.frame(|g| {
            let k = g.key(&c.to_string(), Style::REGULAR, 2);
            g.get(k);
        });
        assert!(!frame.evicted);
    }
    let next = cjk().nth(fits).unwrap().to_string();
    let next = f.glyphs.key(&next, Style::REGULAR, 2);
    (f, a, placed, next)
}

/// 快表命中只记下页位，不立即 touch：同一帧里后面的字要淘汰页时，命中过的页也不能被选中
#[test]
fn ascii_fast_path_hits_still_protect_their_page() {
    let (mut f, a, placed, next) = page_full_after_ascii();
    let frame = f.frame(|g| {
        assert_eq!(ready(g.get(a)), placed);
        assert_eq!(g.get(next), Lookup::Pending, "放不下的字应当等下一帧");
    });
    assert!(!frame.evicted, "本帧命中过的页被淘汰了");
}

/// 反过来：上一帧命中过、这一帧没用到的页，这一帧可以淘汰（命中记在命中的那一帧，不拖到下一次分配）
#[test]
fn ascii_fast_path_hits_count_for_their_own_frame() {
    let (mut f, a, placed, next) = page_full_after_ascii();
    f.frame(|g| assert_eq!(ready(g.get(a)), placed));
    let mut got = None;
    let frame = f.frame(|g| got = Some(g.get(next)));
    assert!(frame.evicted, "这一页这一帧没人用，应当淘汰");
    ready(got.unwrap());
}
