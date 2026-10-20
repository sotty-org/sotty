//! wgpu 实例、设备和队列，进程内所有窗口共享一份。
//!
//! wgpu 的错误：没有自己的处理器时，wgpu 默认 `panic!("wgpu error: …")`，渲染端一个会触发校验错误的
//! bug 就会让整个终端崩溃、所有 tab 的会话一起丢。发布构建改成记日志（同一类每秒最多一条）、计数，
//! 这一帧画坏就画坏，下一帧照常；debug 构建和测试仍然 panic，问题不会被藏起来（[`GpuErrorPolicy`]）。
//! 设备丢失记下原因，app 通过 `Renderer::gpu_device_lost` 查询后提示用户重启（设计文档 §7.2）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
pub(crate) mod layer;

use anyhow::Context;

pub struct GpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub health: Arc<GpuHealth>,
}

/// wgpu 报了未捕获的错误时怎么办
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuErrorPolicy {
    /// 和 wgpu 默认一样 panic：debug 构建和测试用，问题立刻暴露
    Panic,
    /// 记日志（同一类每秒最多一条）、计数，继续运行：发布构建用
    Log,
}

impl Default for GpuErrorPolicy {
    fn default() -> Self {
        if cfg!(debug_assertions) {
            GpuErrorPolicy::Panic
        } else {
            GpuErrorPolicy::Log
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
    /// 每类错误（内存不足、校验、内部）上一次写日志的时间
    last_log: Mutex<[Option<Instant>; 3]>,
    lost: Mutex<Option<String>>,
}

impl GpuHealth {
    /// 发布构建里记下的 wgpu 错误总数
    pub fn error_count(&self) -> u64 {
        self.errors.load(Ordering::Relaxed)
    }

    /// 设备丢了：原因（wgpu 给的说明）。丢了以后渲染不会恢复，app 应当提示用户重启
    pub fn device_lost(&self) -> Option<String> {
        self.lost.lock().unwrap().clone()
    }

    fn record(&self, err: &wgpu::Error) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        let kind = match err {
            wgpu::Error::OutOfMemory { .. } => 0,
            wgpu::Error::Validation { .. } => 1,
            wgpu::Error::Internal { .. } => 2,
        };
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
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("kelp"),
            ..Default::default()
        }))
        .context("request_device 失败")?;
        let health = Arc::new(GpuHealth::default());
        let h = health.clone();
        device.on_uncaptured_error(Arc::new(move |err: wgpu::Error| match policy {
            GpuErrorPolicy::Panic => panic!("wgpu error: {err}"),
            GpuErrorPolicy::Log => h.record(&err),
        }));
        let h = health.clone();
        device.set_device_lost_callback(move |reason, message| {
            let why = format!("{reason:?}: {message}");
            match reason {
                // 只有我们自己调 destroy 才会是这个（目前只在测试里）
                wgpu::DeviceLostReason::Destroyed => log::info!("GPU 设备已销毁: {why}"),
                _ => log::error!("GPU 设备丢失: {why}"),
            }
            *h.lost.lock().unwrap() = Some(why);
        });
        Ok(Arc::new(GpuContext {
            instance,
            adapter,
            device,
            queue,
            health,
        }))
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
    fn default_policy_follows_the_build() {
        assert_eq!(
            GpuErrorPolicy::default(),
            if cfg!(debug_assertions) {
                GpuErrorPolicy::Panic
            } else {
                GpuErrorPolicy::Log
            }
        );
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
}
