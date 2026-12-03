//! 拖动图像的缩略图（sotty.h 的 `sotty_pane_drag_s.thumb` 和 DRAG_IMAGE）：拖 tab、拖 pane 过了
//! [`crate::tabdrag::THRESHOLD`] 就在后台线程画。拖出窗口那一刻已经画好就跟着 BEGIN_*_DRAG 发
//! （[`Thumbnailer::take`]），没好不等，画好以后由 Session 另发 DRAG_IMAGE（[`Thumbnailer::arrived`]）。
//! 没拖出就结束的丢掉。
//!
//! 每次新建一个小的离屏渲染器（和窗口共用 GpuContext），按缩小后的尺寸直接画快照的副本，读回就
//! 丢。用的是新的 PaneView，不动 pane 自己的 view 和快照里的 damage。小图集参数只给这里用（见
//! [`config`]），窗口的渲染器不变。kitty 图片要重新解码，多半等不到，缩略图里缺。
//!
//! 后台线程只拿自己的数据（快照副本、配置、GpuContext），结果交给 `deliver`（Session 里是发进主线程
//! 队列），不碰 Session；Session 先释放时发送失败，线程照常结束。

use std::sync::Arc;
#[cfg(test)]
use std::sync::mpsc::Receiver;
#[cfg(test)]
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use log::debug;
use sotty_core::RenderSnapshot;
use sotty_render::ui::Rect;
use sotty_render::{FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};

/// 缩略图的长边（逻辑 pt），像素再乘窗口的 scale。pane 比它小时不放大。
pub const LONG_SIDE: f32 = 200.0;

/// 后台线程画到字形齐最多花多久，到了还没齐就不要了。和 [`READ_LIMIT`] 一起给线程占着"在忙"
/// 的时间设上限（另外还有建渲染器的时间），免得下一次拖动一直起不了。
const DRAW_LIMIT: Duration = Duration::from_millis(200);

/// 读回最多等多久（GPU 卡住时）。B1 的离屏实测：新建的渲染器第一次读回 3.5–5.8 ms（release）。
const READ_LIMIT: Duration = Duration::from_secs(1);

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
/// 32 MiB）、同步栅格化预算 25 ms（sotty-b1 的建议，实测中文 1 帧就画齐），背景不透明。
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

/// 这次拖动的缩略图到了哪一步。
enum State {
    /// 在画，任务编号。
    Drawing(u64),
    Ready(Thumbnail),
    /// 取走了，或者画不出来。这次拖动不再画。
    Done,
}

/// 同一时间最多一个缩略图任务。`K` 是画的是什么（Session 里是被拖的 tab 或 pane）。
pub struct Thumbnailer<K> {
    next: u64,
    /// 还在画的任务（结果可能已经不要了）：它的结果回来（[`Thumbnailer::arrived`]）之前不起新的。
    running: Option<u64>,
    /// 这次拖动的缩略图。
    current: Option<(K, State)>,
    #[cfg(test)]
    worker: Option<JoinHandle<()>>,
}

impl<K> Default for Thumbnailer<K> {
    fn default() -> Self {
        Thumbnailer {
            next: 0,
            running: None,
            current: None,
            #[cfg(test)]
            worker: None,
        }
    }
}

impl<K: Copy + PartialEq + std::fmt::Debug> Thumbnailer<K> {
    /// 上一个任务还在画（结果可能已经丢掉了）。
    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// 这次拖动的缩略图画的是什么（在画、画好了、取走了都算），丢掉以后是 None。
    pub fn key(&self) -> Option<K> {
        self.current.as_ref().map(|(key, _)| *key)
    }

    /// 在后台线程画 `job`，换掉现在的。画完（包括画不出来）把任务编号和结果交给 `deliver`，由它交回
    /// 主线程，主线程再调 [`Thumbnailer::arrived`]。上一个任务还在画、线程起不来时不画，返回 false。
    pub fn start(
        &mut self,
        key: K,
        job: Job,
        deliver: impl FnOnce(u64, Option<Thumbnail>) + Send + 'static,
    ) -> bool {
        if self.busy() {
            debug!("drag thumbnail for {key:?} not started: the previous one is still drawing");
            return false;
        }
        let id = self.next;
        let spawned = std::thread::Builder::new()
            .name("sotty-thumbnail".into())
            .spawn(move || {
                // 渲染器里的 panic（没想到的情况）接住，当成画不出来；GPU 超时不 panic，见 READ_LIMIT。
                let thumb = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| draw(job)))
                    .ok()
                    .flatten();
                deliver(id, thumb);
            });
        match spawned {
            Ok(_worker) => {
                self.next += 1;
                self.running = Some(id);
                self.current = Some((key, State::Drawing(id)));
                #[cfg(test)]
                {
                    self.worker = Some(_worker);
                }
                true
            }
            Err(e) => {
                debug!("drag thumbnail thread did not start: {e}");
                false
            }
        }
    }

    /// 丢掉这次拖动的缩略图（拖动结束、取消了）。还在画的照常画完，结果回来时扔掉。
    pub fn forget(&mut self) {
        self.current = None;
    }

    /// 任务 `job` 的结果回来了。是这次拖动的、画出来了，返回画的是什么：拖动已经交给系统了的话，
    /// 调用方这时取走发出去。
    pub fn arrived(&mut self, job: u64, thumb: Option<Thumbnail>) -> Option<K> {
        if self.running == Some(job) {
            self.running = None;
        }
        let (key, state) = self.current.as_mut()?;
        if !matches!(state, State::Drawing(id) if *id == job) {
            return None;
        }
        match thumb {
            Some(thumb) => {
                *state = State::Ready(thumb);
                Some(*key)
            }
            None => {
                *state = State::Done;
                None
            }
        }
    }

    /// `key` 的缩略图画好了、还没取走时看一眼。
    pub fn ready(&self, key: K) -> Option<&Thumbnail> {
        match &self.current {
            Some((current, State::Ready(thumb))) if *current == key => Some(thumb),
            _ => None,
        }
    }

    /// 取 `key` 的缩略图：画好了就给，不等。取过就没了，这次拖动不再画。
    pub fn take(&mut self, key: K) -> Option<Thumbnail> {
        let (current, state) = self.current.as_mut()?;
        if *current != key || !matches!(state, State::Ready(_)) {
            return None;
        }
        match std::mem::replace(state, State::Done) {
            State::Ready(thumb) => Some(thumb),
            _ => None,
        }
    }

    /// 测试用：拿走线程，看它是怎么结束的。
    #[cfg(test)]
    fn take_worker(&mut self) -> Option<JoinHandle<()>> {
        self.worker.take()
    }
}

/// 后台线程上：新建离屏渲染器，画到字形齐（最多 [`DRAW_LIMIT`]），读回（最多 [`READ_LIMIT`]）。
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
    let (width, height, mut rgba) = renderer.read_offscreen_within(READ_LIMIT)?;
    debug!(
        "drag thumbnail {width}x{height}: renderer {built:?}, drawn at {drawn:?} in {frames} frames, read at {:?}",
        started.elapsed()
    );
    // 背景不透明时本来就是 255；sotty.h 说恒为 255，这里保证。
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
    use std::sync::mpsc;

    use super::*;

    const LONG: Duration = Duration::from_secs(30);

    type Results = mpsc::Receiver<(u64, Option<Thumbnail>)>;

    /// 起任务，结果交到返回的 channel 里（Session 里是主线程队列）。
    fn start(t: &mut Thumbnailer<u32>, key: u32, job: Job) -> Option<Results> {
        let (tx, rx) = mpsc::channel();
        t.start(key, job, move |job, thumb| {
            // 测试先结束了：没人收。
            let _ = tx.send((job, thumb));
        })
        .then_some(rx)
    }

    /// 等结果回来，交给 `arrived`，返回它的结果。
    fn arrive(t: &mut Thumbnailer<u32>, rx: &Results) -> Option<u32> {
        let (job, thumb) = rx.recv_timeout(LONG).expect("the result comes back");
        t.arrived(job, thumb)
    }

    fn job(size: (f32, f32), text: &str) -> (Job, sotty_render::theme::Theme) {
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

    /// 画出来的：尺寸按长边，不透明，背景是主题的背景，字画上了。只能取一次。
    #[test]
    fn a_thumbnail_is_opaque_and_shows_the_text() {
        let (job, theme) = job((500.0, 250.0), "WWWWWWWWWWWWWWWWWWWW");
        let mut t = Thumbnailer::default();
        let rx = start(&mut t, 1, job).unwrap();
        assert_eq!(t.key(), Some(1));
        assert!(t.busy());
        assert_eq!(t.take(1), None, "not drawn yet");
        assert_eq!(arrive(&mut t, &rx), Some(1));
        assert!(!t.busy());
        let thumb = t.take(1).expect("drawn");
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
        assert_eq!(t.take(1), None, "taken once");
        assert_eq!(t.key(), Some(1), "this drag does not draw again");
    }

    /// 同时最多一个：上一个任务的结果回来之前不起新的，被丢掉的也算。丢掉的结果回来时只清"在忙"。
    /// 别的东西的取不到。
    #[test]
    fn one_job_at_a_time() {
        let mut t = Thumbnailer::default();
        let (first, go) = held((300.0, 200.0));
        let first = start(&mut t, 1, first).unwrap();
        assert!(t.busy());
        assert!(start(&mut t, 1, held((300.0, 200.0)).0).is_none());
        t.forget();
        assert_eq!(t.key(), None);
        assert!(
            start(&mut t, 2, job((300.0, 200.0), "").0).is_none(),
            "a forgotten job still draws"
        );
        go.send(()).unwrap();
        assert_eq!(arrive(&mut t, &first), None, "forgotten");
        assert!(!t.busy());
        assert_eq!(t.key(), None);
        let second = start(&mut t, 2, job((300.0, 200.0), "").0).unwrap();
        assert_eq!(arrive(&mut t, &second), Some(2));
        assert_eq!(t.take(1), None, "not the dragged thing");
        assert!(t.take(2).is_some());
    }

    /// 画不出来（这里是渲染器建不起来：尺寸超过纹理上限）：回来的是 None，这次拖动不再画。
    #[test]
    fn a_failed_thumbnail_is_done() {
        let mut t = Thumbnailer::default();
        let (mut job, _) = job((300.0, 200.0), "");
        job.scale = 1000.0;
        let rx = start(&mut t, 1, job).unwrap();
        assert_eq!(arrive(&mut t, &rx), None);
        assert!(!t.busy());
        assert_eq!(t.take(1), None);
        assert_eq!(t.key(), Some(1));
    }

    /// 取的一方先没了（Session 释放了）：线程照常画完、结束，不 panic。
    #[test]
    fn the_thread_outlives_its_owner() {
        let mut t = Thumbnailer::default();
        let (job, go) = held((300.0, 200.0));
        let rx = start(&mut t, 1, job).unwrap();
        let worker = t.take_worker().unwrap();
        drop(t);
        drop(rx);
        go.send(()).unwrap();
        worker.join().expect("the thread ends on its own");
    }
}
