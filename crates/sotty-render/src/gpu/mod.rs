//! wgpu 实例、设备和队列，进程内所有窗口共享一份。
//!
//! wgpu 的错误：没有自己的处理器时，wgpu 默认 `panic!("wgpu error: …")`，渲染端一个会触发校验错误的
//! bug 就会让整个终端崩溃、所有 tab 的会话一起丢。发布构建改成记日志（同一类每秒最多一条）、计数，
//! 这一帧画坏就画坏，下一帧照常；debug 构建和测试仍然 panic，问题不会被藏起来（[`GpuErrorPolicy`]）。
//! 设备丢失记下原因，再调每个渲染器的 waker；app 被唤醒后通过 `Renderer::gpu_device_lost` 查询，
//! 提示用户重启（设计文档 §7.2）。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

#[cfg(target_vendor = "apple")]
pub(crate) mod layer;

use anyhow::Context;

use crate::glyph::Waker;

pub struct GpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub health: Arc<GpuHealth>,
    /// [`GpuContext::submit`] 和 [`GpuContext::configure`] 互斥，见 `configure`
    submit_lock: std::sync::Mutex<()>,
}

/// wgpu 报了未捕获的错误时怎么办
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuErrorPolicy {
    /// 和 wgpu 默认一样 panic：debug 构建和测试用，问题立刻暴露
    Panic,
    /// 记日志（同一类每秒最多一条）、计数，继续运行：发布构建用
    Log,
}

/// 覆盖默认策略的环境变量，取值 `panic` 或 `log`。`cargo test --release` 默认走 `Log`，校验错误
/// 只会计数、不会让测试失败，跑发布构建的测试时要设成 `panic`
pub const POLICY_ENV: &str = "SOTTY_GPU_ERRORS";

impl Default for GpuErrorPolicy {
    /// debug 构建是 `Panic`，发布构建是 `Log`，环境变量 [`POLICY_ENV`] 可以覆盖
    fn default() -> Self {
        GpuErrorPolicy::resolve(
            std::env::var(POLICY_ENV).ok().as_deref(),
            cfg!(debug_assertions),
        )
    }
}

impl GpuErrorPolicy {
    fn resolve(env: Option<&str>, debug_build: bool) -> Self {
        match env.map(str::trim) {
            Some(v) if v.eq_ignore_ascii_case("panic") => GpuErrorPolicy::Panic,
            Some(v) if v.eq_ignore_ascii_case("log") => GpuErrorPolicy::Log,
            other => {
                if let Some(v) = other.filter(|v| !v.is_empty()) {
                    log::warn!("{POLICY_ENV}={v:?} 不认识（只认 panic、log），按构建类型处理");
                }
                if debug_build {
                    GpuErrorPolicy::Panic
                } else {
                    GpuErrorPolicy::Log
                }
            }
        }
    }
}

/// 同一类错误两条日志之间至少隔这么久
const LOG_INTERVAL: Duration = Duration::from_secs(1);

/// GPU 的健康状况：未捕获的 wgpu 错误计数、设备丢失的原因
#[derive(Default)]
pub struct GpuHealth {
    errors: AtomicU64,
    /// 实际写出的日志条数（限频以后），测试用
    logged: AtomicU64,
    /// 每类错误（内存不足、校验、内部、映射失败）上一次写日志的时间
    last_log: Mutex<[Option<Instant>; 4]>,
    /// 和 `lost.reason.is_some()` 一致，每帧开头查，不用拿锁
    is_lost: AtomicBool,
    lost: Mutex<Lost>,
}

#[derive(Default)]
struct Lost {
    reason: Option<String>,
    /// 设备丢失时要唤醒的渲染器（GpuContext 是共享的，每个窗口一个渲染器）。渲染器持有 Arc，
    /// 这里只放 Weak，窗口关掉以后自然失效
    wakers: Vec<Weak<dyn Fn() + Send + Sync>>,
}

impl GpuHealth {
    /// 发布构建里记下的 wgpu 错误总数
    pub fn error_count(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }

    /// 设备丢了：原因（wgpu 给的说明）。丢了以后渲染不会恢复，app 应当提示用户重启
    pub fn device_lost(&self) -> Option<String> {
        self.lost.lock().unwrap().reason.clone()
    }

    /// 设备丢失时调这个 waker。注册时设备已经丢了就立刻调
    pub(crate) fn wake_on_loss(&self, waker: &Waker) {
        let mut lost = self.lost.lock().unwrap();
        if lost.reason.is_some() {
            drop(lost);
            waker();
            return;
        }
        lost.wakers.retain(|w| w.strong_count() > 0);
        lost.wakers.push(Arc::downgrade(waker));
    }

    fn mark_lost(&self, why: String) {
        let wakers = {
            let mut lost = self.lost.lock().unwrap();
            lost.reason = Some(why);
            self.is_lost.store(true, Ordering::Release);
            std::mem::take(&mut lost.wakers)
        };
        // 锁外调：waker 只是给 app 的事件循环发一条事件，可能在 wgpu 的内部线程上
        for w in wakers.iter().filter_map(Weak::upgrade) {
            w();
        }
    }

    pub(crate) fn is_lost(&self) -> bool {
        self.is_lost.load(Ordering::Acquire)
    }

    fn record(&self, err: &wgpu::Error) {
        let kind = match err {
            wgpu::Error::OutOfMemory { .. } => 0,
            wgpu::Error::Validation { .. } => 1,
            wgpu::Error::Internal { .. } => 2,
        };
        self.count(kind, err);
    }

    /// staging buffer 映射失败（设备丢了才会这样）：这批上传丢掉，计一次错误
    pub(crate) fn record_map_failure(&self, what: &str) {
        self.count(3, &format!("{what} 映射失败"));
    }

    fn count(&self, kind: usize, err: &dyn std::fmt::Display) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        let mut last = self.last_log.lock().unwrap();
        if last[kind].is_none_or(|t| now.duration_since(t) >= LOG_INTERVAL) {
            last[kind] = Some(now);
            self.logged.fetch_add(1, Ordering::Relaxed);
            log::error!(
                "wgpu 错误（累计 {} 次，同类每秒最多记一条）: {err}",
                self.error_count()
            );
        }
    }
}

impl GpuContext {
    pub fn new() -> anyhow::Result<Arc<GpuContext>> {
        Self::with_policy(GpuErrorPolicy::default())
    }

    /// 指定 wgpu 错误的处理方式（测试用来在 debug 构建里走发布构建的路径）
    pub fn with_policy(policy: GpuErrorPolicy) -> anyhow::Result<Arc<GpuContext>> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .context("没有可用的 GPU adapter")?;
        let info = adapter.get_info();
        log::info!("GPU: {} ({:?})", info.name, info.backend);
        // iOS 模拟器的 GPU 只有 15 个阶段间变量，比 wgpu 默认要求的 16 少一个，按默认要设备会失败
        let mut limits = wgpu::Limits::default();
        limits.max_inter_stage_shader_variables = limits
            .max_inter_stage_shader_variables
            .min(adapter.limits().max_inter_stage_shader_variables);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("sotty"),
            required_limits: limits,
            // render-bench 的 GPU 计时要时间戳查询，设备不支持就不开（gpu_timing.rs）
            #[cfg(feature = "gpu-timing")]
            required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
            ..Default::default()
        }))
        .context("request_device 失败")?;
        let health = Arc::new(GpuHealth::default());
        let h = health.clone();
        device.on_uncaptured_error(Arc::new(move |err: wgpu::Error| {
            // 设备丢了以后的错误（改尺寸、换字体时建资源等）是丢失的后果，不是渲染端的 bug，
            // debug 构建也只计数。panic 的话，展开途中 drop 资源还会再报错、再 panic，进程直接 abort
            if policy == GpuErrorPolicy::Log || h.is_lost() {
                h.record(&err);
            } else {
                panic!("wgpu error: {err}");
            }
        }));
        let h = health.clone();
        device.set_device_lost_callback(move |reason, message| {
            let why = format!("{reason:?}: {message}");
            match reason {
                // 只有我们自己调 destroy 才会是这个（目前只在测试里）
                wgpu::DeviceLostReason::Destroyed => log::info!("GPU 设备已销毁: {why}"),
                _ => log::error!("GPU 设备丢失: {why}"),
            }
            h.mark_lost(why);
        });
        Ok(Arc::new(GpuContext {
            instance,
            adapter,
            device,
            queue,
            health,
            submit_lock: std::sync::Mutex::new(()),
        }))
    }

    /// 提交命令。渲染器的提交都走这里，不直接调 `queue.submit`（[`GpuContext::configure`]）
    pub fn submit(
        &self,
        buffers: impl IntoIterator<Item = wgpu::CommandBuffer>,
    ) -> wgpu::SubmissionIndex {
        let _held = self.lock_submits();
        self.queue.submit(buffers)
    }

    /// `surface.configure`，期间别的线程不能提交。wgpu-core 30 的 configure 先等 GPU 做完，再要求
    /// 队列是空的：拖动缩略图的后台线程（appcore thumbnail.rs）和窗口共用这个 context，正好在中间
    /// 提交时报 "Failed to wait for GPU to come idle"，这次 configure 作废（测试和 debug 构建里
    /// panic）。改窗口大小、侧栏滑动和拖宽（chrome 层每帧改大小）时都会碰上
    pub fn configure(&self, surface: &wgpu::Surface<'_>, config: &wgpu::SurfaceConfiguration) {
        let _held = self.lock_submits();
        surface.configure(&self.device, config);
    }

    fn lock_submits(&self) -> std::sync::MutexGuard<'_, ()> {
        self.submit_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 写出界：一个确定会触发的校验错误
    fn provoke(ctx: &GpuContext) {
        let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("too small"),
            size: 4,
            usage: wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        ctx.queue.write_buffer(&buf, 8, &[0u8; 4]);
    }

    /// 发布构建的路径：不 panic，计数，日志限频
    #[test]
    fn log_policy_counts_errors_and_limits_the_log() {
        let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
        provoke(&ctx);
        assert_eq!(ctx.health.error_count(), 1);
        for _ in 0..5 {
            provoke(&ctx);
        }
        assert_eq!(ctx.health.error_count(), 6);
        assert_eq!(
            ctx.health.logged.load(Ordering::Relaxed),
            1,
            "一秒内同类错误只记一条"
        );
        assert!(ctx.health.device_lost().is_none());
    }

    /// debug 构建和测试：和 wgpu 默认一样 panic
    #[test]
    #[should_panic(expected = "wgpu error")]
    fn panic_policy_panics() {
        let ctx = GpuContext::with_policy(GpuErrorPolicy::Panic).unwrap();
        provoke(&ctx);
    }

    #[test]
    fn default_policy_follows_the_build_unless_overridden() {
        use GpuErrorPolicy::{Log, Panic};
        assert_eq!(GpuErrorPolicy::resolve(None, true), Panic);
        assert_eq!(GpuErrorPolicy::resolve(None, false), Log);
        // 发布构建的测试：用环境变量改回 panic
        assert_eq!(GpuErrorPolicy::resolve(Some("panic"), false), Panic);
        assert_eq!(GpuErrorPolicy::resolve(Some(" PANIC "), false), Panic);
        assert_eq!(GpuErrorPolicy::resolve(Some("log"), true), Log);
        assert_eq!(GpuErrorPolicy::resolve(Some("crash"), false), Log);
        assert_eq!(GpuErrorPolicy::resolve(Some(""), true), Panic);
    }

    /// 设备丢失记下原因（用 destroy 模拟：Apple Silicon 上没法真的拔掉 GPU）
    #[test]
    fn device_loss_is_recorded() {
        let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
        assert!(ctx.health.device_lost().is_none());
        ctx.device.destroy();
        let _ = ctx.device.poll(wgpu::PollType::Poll);
        let why = ctx.health.device_lost().expect("设备丢失没有记下来");
        assert!(why.starts_with("Destroyed"), "{why}");
    }

    /// 设备丢了以后的错误不 panic（debug 构建也一样），只计数
    #[test]
    fn errors_after_loss_do_not_panic() {
        let ctx = GpuContext::with_policy(GpuErrorPolicy::Panic).unwrap();
        ctx.device.destroy();
        let _ = ctx.device.poll(wgpu::PollType::Poll);
        assert!(ctx.health.device_lost().is_some());
        provoke(&ctx);
        assert_eq!(ctx.health.error_count(), 1);
    }

    /// 设备丢失时唤醒每个还在的渲染器各一次；已经丢了以后才注册的立刻唤醒
    #[test]
    fn device_loss_wakes_registered_renderers() {
        use std::sync::atomic::AtomicUsize;
        let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
        let counter = || {
            let n = Arc::new(AtomicUsize::new(0));
            let m = n.clone();
            let w: Waker = Arc::new(move || {
                m.fetch_add(1, Ordering::SeqCst);
            });
            (n, w)
        };
        let (a, wa) = counter();
        let (b, wb) = counter();
        let (gone, wg) = counter();
        ctx.health.wake_on_loss(&wa);
        ctx.health.wake_on_loss(&wb);
        ctx.health.wake_on_loss(&wg);
        drop(wg); // 窗口关了
        assert_eq!(a.load(Ordering::SeqCst), 0);
        ctx.device.destroy();
        let _ = ctx.device.poll(wgpu::PollType::Poll);
        assert_eq!(a.load(Ordering::SeqCst), 1);
        assert_eq!(b.load(Ordering::SeqCst), 1);
        assert_eq!(gone.load(Ordering::SeqCst), 0);
        let (late, wl) = counter();
        ctx.health.wake_on_loss(&wl);
        assert_eq!(late.load(Ordering::SeqCst), 1);
    }
}
