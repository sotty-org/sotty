//! 拖动图像的缩略图（kelp.h 的 `kelp_pane_drag_s.thumb`）：拖 tab、拖 pane 过了
//! [`crate::tabdrag::THRESHOLD`] 就在后台线程画，拖出窗口那一刻取（[`Thumbnailer::take`]），最多等
//! [`WAIT`]。没拖出就结束的丢掉。
//!
//! 每次新建一个小的离屏渲染器（和窗口共用 GpuContext），按缩小后的尺寸直接画快照的副本，读回就
//! 丢。用的是新的 PaneView，不动 pane 自己的 view 和快照里的 damage。小图集参数只给这里用（见
//! [`config`]），窗口的渲染器不变。kitty 图片要重新解码，多半等不到，缩略图里缺。
//!
//! 后台线程只拿自己的数据（快照副本、配置、GpuContext），结果只经 channel 交回，不碰 Session；
//! 取的一方先没了（Session 释放、结果被丢掉）时发送失败，线程照常结束。

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kelp_core::RenderSnapshot;
use kelp_render::ui::Rect;
use kelp_render::{FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};
use log::debug;

/// 拖出那一刻图还没好时，主线程最多再等多久。依据（10-25 离屏实测，小图集）：后台画从交出去到
/// 拿到图，ASCII 和半屏中文 p50 4–7 ms，最大 16.0 ms。120 Hz 下是 2 帧。
pub const WAIT: Duration = Duration::from_millis(16);

/// 发效果时实际等多久：release 构建是 [`WAIT`]。debug 构建画得慢得多（没优化的字形栅格化、编码），
/// 16 ms 里几乎画不完，测试（kelp-ffi、Swift 的 RuntimeTests）又要看到图，所以等 2 s。
pub fn wait() -> Duration {
    if cfg!(debug_assertions) {
        Duration::from_secs(2)
    } else {
        WAIT
    }
}

/// 缩略图的长边（逻辑 pt），像素再乘窗口的 scale。pane 比它小时不放大。
pub const LONG_SIDE: f32 = 200.0;

/// 后台线程画到字形齐最多花多久，到了还没齐就不要了。只是给线程的寿命设个上限：主线程最多等
/// [`WAIT`]，比这早得多就不等了。
const DRAW_LIMIT: Duration = Duration::from_millis(200);

/// 一张缩略图：RGBA8，一行 `width * 4` 字节，alpha 恒为 255。
#[derive(Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Thumbnail {
    // 像素是终端内容：只给尺寸。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Thumbnail({}x{})", self.width, self.height)
    }
}

/// 要画的东西：整块区域多大（逻辑 pt），每个 pane 在区域里的矩形和它的快照副本。
pub struct Job {
    pub gpu: Arc<GpuContext>,
    /// 用 [`config`] 改过的渲染配置。
    pub config: RenderConfig,
    /// 窗口的 scale factor。
    pub scale: f64,
    pub size: (f32, f32),
    pub panes: Vec<(Rect, RenderSnapshot)>,
    /// 测试用：线程收到这个才开始画。
    #[cfg(test)]
    pub hold: Option<Receiver<()>>,
}

/// 缩略图渲染器的配置：在窗口的配置上换成小图集（mask 1024²、color 512²，约 2 MiB，默认的约
/// 32 MiB）、同步栅格化预算 25 ms（kelp-b1 的建议，实测中文 1 帧就画齐），背景不透明。
pub fn config(mut cfg: RenderConfig) -> RenderConfig {
    cfg.glyphs.mask_page = 1024;
    cfg.glyphs.color_page = 512;
    cfg.glyphs.sync_budget = Duration::from_millis(25);
    cfg.background_opacity = 1.0;
    cfg.see_through = false;
    cfg
}

/// 缩略图的像素尺寸和渲染器的 scale：长边 [`LONG_SIDE`] pt 乘窗口的 scale，保持宽高比。
pub fn pixel_size(size: (f32, f32), scale: f64) -> ((u32, u32), f64) {
    let k = (f64::from(LONG_SIDE) / f64::from(size.0.max(size.1))).min(1.0);
    let s = scale * k;
    let px = |v: f32| ((f64::from(v) * s).round() as u32).max(1);
    ((px(size.0), px(size.1)), s)
}

/// 同一时间最多一个缩略图任务。`K` 是画的是什么（Session 里是被拖的 tab 或 pane）。
pub struct Thumbnailer<K> {
    /// 最近起的线程。被丢掉的任务线程还在跑时也留着，免得同时画两张。
    worker: Option<JoinHandle<()>>,
    pending: Option<(K, Receiver<Option<Thumbnail>>)>,
}

impl<K> Default for Thumbnailer<K> {
    fn default() -> Self {
        Thumbnailer {
            worker: None,
            pending: None,
        }
    }
}

impl<K: Copy + PartialEq + std::fmt::Debug> Thumbnailer<K> {
    /// 上一个线程还在跑（结果可能已经丢掉了）。
    pub fn busy(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| !w.is_finished())
    }

    /// 正在等着取的任务画的是什么。
    pub fn pending(&self) -> Option<K> {
        self.pending.as_ref().map(|(key, _)| *key)
    }

    /// 在后台线程画 `job`，换掉还没取的结果。上一个线程还在跑、线程起不来时不画，返回 false。
    pub fn start(&mut self, key: K, job: Job) -> bool {
        if self.busy() {
            debug!("drag thumbnail for {key:?} not started: the previous one is still drawing");
            return false;
        }
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("kelp-thumbnail".into())
            .spawn(move || {
                // read_offscreen 等 GPU 超时会 panic：接住，当成画不出来。
                let thumb = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| draw(job)))
                    .ok()
                    .flatten();
                // 取的一方已经没了（丢掉了、Session 释放了）：没人要，不算错。
                let _ = tx.send(thumb);
            });
        match spawned {
            Ok(worker) => {
                self.worker = Some(worker);
                self.pending = Some((key, rx));
                true
            }
            Err(e) => {
                debug!("drag thumbnail thread did not start: {e}");
                self.pending = None;
                false
            }
        }
    }

    /// 丢掉还没取的结果（拖动结束、取消了）。线程画完时发送失败，自己结束。
    pub fn discard(&mut self) {
        self.pending = None;
    }

    /// 取 `key` 的缩略图：已经好了直接给，没好最多等 `wait`。没有它的任务、画不出来、超时时
    /// 为 None。取过就没了。
    pub fn take(&mut self, key: K, wait: Duration) -> Option<Thumbnail> {
        let (pending, rx) = self.pending.take()?;
        if pending != key {
            return None;
        }
        let started = Instant::now();
        let got = rx.recv_timeout(wait);
        let waited = started.elapsed();
        match got {
            Ok(thumb) => {
                debug!(
                    "drag thumbnail for {key:?}: waited {waited:?}, {}",
                    if thumb.is_some() { "drawn" } else { "failed" }
                );
                thumb
            }
            Err(RecvTimeoutError::Timeout) => {
                debug!("drag thumbnail for {key:?}: timed out after {waited:?}");
                None
            }
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }

    /// 测试用：拿走线程，看它是怎么结束的。
    #[cfg(test)]
    fn take_worker(&mut self) -> Option<JoinHandle<()>> {
        self.worker.take()
    }
}

/// 后台线程上：新建离屏渲染器，画到字形齐（最多 [`DRAW_LIMIT`]），读回。
fn draw(job: Job) -> Option<Thumbnail> {
    let Job {
        gpu,
        config,
        scale,
        size,
        mut panes,
        ..
    } = job;
    #[cfg(test)]
    if let Some(hold) = job.hold {
        let _ = hold.recv();
    }
    let (px, s) = pixel_size(size, scale);
    let started = Instant::now();
    let mut renderer = Renderer::new_offscreen(gpu, px, s, config, Arc::new(|| {}))
        .inspect_err(|e| debug!("drag thumbnail renderer: {e:#}"))
        .ok()?;
    let built = started.elapsed();
    let mut views: Vec<PaneView> = panes.iter().map(|_| PaneView::default()).collect();
    let deadline = Instant::now() + DRAW_LIMIT;
    let mut frames = 0;
    loop {
        frames += 1;
        let mut frame = renderer.begin_frame();
        for ((rect, snap), view) in panes.iter_mut().zip(&mut views) {
            frame.pane(view, snap, *rect);
        }
        match frame.present() {
            FrameOutcome::Presented(_) => break,
            FrameOutcome::Skipped(reason) => {
                debug!("drag thumbnail frame skipped: {reason:?}");
                return None;
            }
            FrameOutcome::NeedsRedraw(_) if Instant::now() >= deadline => {
                debug!("drag thumbnail: glyphs not ready in {DRAW_LIMIT:?}");
                return None;
            }
            // 字形还在 worker 里。
            FrameOutcome::NeedsRedraw(_) => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    let drawn = started.elapsed();
    let (width, height, mut rgba) = renderer.read_offscreen()?;
    debug!(
        "drag thumbnail {width}x{height}: renderer {built:?}, drawn at {drawn:?} in {frames} frames, read at {:?}",
        started.elapsed()
    );
    // 背景不透明时本来就是 255；kelp.h 说恒为 255，这里保证。
    for p in rgba.as_chunks_mut::<4>().0 {
        p[3] = 255;
    }
    Some(Thumbnail {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(30);

    fn job(size: (f32, f32), text: &str) -> (Job, kelp_render::theme::Theme) {
        // 窗口的背景半透明：缩略图照样不透明。
        let mut window = crate::setup::render_config(&crate::config::Config::default());
        window.background_opacity = 0.5;
        let config = config(window);
        let theme = config.theme.clone();
        let mut snap = RenderSnapshot::default();
        snap.reset(40, 10);
        for (cell, ch) in snap.rows[0].cells.iter_mut().zip(text.chars()) {
            cell.ch = ch;
        }
        let job = Job {
            gpu: GpuContext::new().unwrap(),
            config,
            scale: 2.0,
            size,
            panes: vec![(Rect::new(0.0, 0.0, size.0, size.1), snap)],
            hold: None,
        };
        (job, theme)
    }

    fn held(size: (f32, f32)) -> (Job, mpsc::Sender<()>) {
        let (mut job, _) = job(size, "");
        let (tx, rx) = mpsc::channel();
        job.hold = Some(rx);
        (job, tx)
    }

    /// 长边 200 pt 乘 scale，保持宽高比；比它小的不放大。
    #[test]
    fn the_long_side_is_200_points() {
        assert_eq!(pixel_size((1000.0, 700.0), 2.0), ((400, 280), 0.4));
        assert_eq!(pixel_size((300.0, 600.0), 1.0).0, (100, 200));
        assert_eq!(pixel_size((150.0, 100.0), 2.0), ((300, 200), 2.0));
    }

    /// 画出来的：尺寸按长边，不透明，背景是主题的背景，字画上了。
    #[test]
    fn a_thumbnail_is_opaque_and_shows_the_text() {
        let (job, theme) = job((500.0, 250.0), "WWWWWWWWWWWWWWWWWWWW");
        let mut t = Thumbnailer::default();
        assert!(t.start(1, job));
        assert_eq!(t.pending(), Some(1));
        let thumb = t.take(1, LONG).expect("drawn");
        assert_eq!((thumb.width, thumb.height), (400, 200));
        assert_eq!(thumb.rgba.len(), 400 * 200 * 4);
        let px: Vec<[u8; 4]> = thumb.rgba.as_chunks::<4>().0.to_vec();
        assert!(px.iter().all(|p| p[3] == 255));
        let bg = theme.terminal.bg;
        let corner = px[(199 * 400 + 399) as usize];
        assert_eq!([corner[0], corner[1], corner[2]], [bg.r, bg.g, bg.b]);
        // 第一行有字：左上角那一条里有不是背景色的像素。
        let ink = (0..20)
            .flat_map(|y| (0..200).map(move |x| y * 400 + x))
            .filter(|&i| px[i][..3] != [bg.r, bg.g, bg.b])
            .count();
        assert!(ink > 50, "{ink}");
        assert_eq!(t.pending(), None, "taken once");
        assert_eq!(t.take(1, Duration::ZERO), None);
    }

    /// 同时最多一个：上一个线程还在画时不起新的，被丢掉的也算。别的东西的任务取不到，也不等。
    #[test]
    fn one_job_at_a_time() {
        let mut t = Thumbnailer::default();
        let (first, go) = held((300.0, 200.0));
        assert!(t.start(1, first));
        assert!(t.busy());
        let started = Instant::now();
        assert_eq!(t.take(2, LONG), None, "not the dragged thing");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!t.start(1, held((300.0, 200.0)).0));
        t.discard();
        assert!(
            !t.start(2, job((300.0, 200.0), "").0),
            "a discarded job still draws"
        );
        assert_eq!(t.pending(), None);
        go.send(()).unwrap();
        t.take_worker().unwrap().join().unwrap();
        assert!(!t.busy());
        assert!(t.start(2, job((300.0, 200.0), "").0));
        assert!(t.take(2, LONG).is_some());
    }

    /// 没好就最多等 `wait`，等不到给 None。
    #[test]
    fn take_gives_up_after_the_wait() {
        let mut t = Thumbnailer::default();
        let (job, go) = held((300.0, 200.0));
        assert!(t.start(1, job));
        let started = Instant::now();
        assert_eq!(t.take(1, WAIT), None);
        let waited = started.elapsed();
        assert!(
            waited >= WAIT && waited < Duration::from_secs(1),
            "{waited:?}"
        );
        go.send(()).unwrap();
        t.take_worker().unwrap().join().unwrap();
    }

    /// 取的一方先没了（Session 释放了）：线程照常画完、结束，不 panic。
    #[test]
    fn the_thread_outlives_its_owner() {
        let mut t = Thumbnailer::default();
        let (job, go) = held((300.0, 200.0));
        assert!(t.start(1, job));
        let worker = t.take_worker().unwrap();
        drop(t);
        go.send(()).unwrap();
        worker.join().expect("the thread ends on its own");
    }
}
