//! GPU 设备丢失（sotty-render 的 `Renderer::gpu_device_lost`）。丢了以后渲染不会恢复（不重建
//! 设备），app 提示用户重启一次，之后不再画帧；终端照常运行，PTY、agent 状态都不受影响。
//!
//! 设备丢失时渲染器会调 app 的 waker（RenderWake），app 收到后查一次；画帧失败时也兜底查一次。
//!
//! 丢失以后绝不能再画：sotty-render 在设备丢失后上传新字形会 panic（发布构建也是）。所以 app
//! 的每一帧都先过 [`GpuLoss::gate`]，这一关每次都直接看渲染器的状态，不依赖之前有没有收到
//! 唤醒；所有碰 GPU 的绘制都在 `App::paint` 里，只有过了这一关才调用它。
//!
//! 以后要是加恢复（重建设备、接着画），新设备上的渲染器必须换一个 id（新建一个 `Renderer`），或者
//! 清掉每个 PaneView 的缓冲：PaneView 只在渲染器 id 变了时丢掉 GPU 数据（sotty-render 的
//! `PaneView::adopt`），同一个 id 换了设备，它会接着用旧设备的缓冲，wgpu 会 panic。

/// 提示的标题和正文。wgpu 给的原因只写日志，不给用户看。
pub const TITLE: &str = "The GPU stopped responding.";
pub const BODY: &str = "Restart Sotty to continue.";

/// [`GpuLoss::gate`] 的结果。
#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    Draw,
    /// 不画。`newly_lost`：这一次才发现丢失（带原因），调用方记日志、提示用户。
    Skip {
        newly_lost: Option<String>,
    },
}

/// 只提示一次。
#[derive(Debug, Default)]
pub struct GpuLoss {
    lost: bool,
}

impl GpuLoss {
    /// 设备已经丢了（不再画帧、不再请求重画）。
    pub fn lost(&self) -> bool {
        self.lost
    }

    /// 画一帧之前：`device_lost` 是这一刻 `Renderer::gpu_device_lost()` 的返回值。
    pub fn gate(&mut self, device_lost: Option<String>) -> Gate {
        match self.observe(device_lost) {
            Some(reason) => Gate::Skip {
                newly_lost: Some(reason),
            },
            None if self.lost => Gate::Skip { newly_lost: None },
            None => Gate::Draw,
        }
    }

    /// 查到的状态（`Renderer::gpu_device_lost` 的返回值）。第一次看到丢失时返回原因，
    /// 调用方记日志、弹提示；之后都返回 None。
    pub fn observe(&mut self, device_lost: Option<String>) -> Option<String> {
        if self.lost {
            return None;
        }
        let reason = device_lost?;
        self.lost = true;
        Some(reason)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use sotty_render::{GpuContext, GpuErrorPolicy, Renderer};

    use super::*;

    /// 弄丢设备。wgpu 要等队列清空、下一次 poll 时才调丢失回调，单次 poll 不一定等得到：
    /// 循环等到渲染器报告丢失，最多 10 s（sotty-render tests/it/gpu_errors.rs 的 lose()）。
    fn lose(ctx: &GpuContext, renderer: &Renderer) {
        ctx.device.destroy();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while renderer.gpu_device_lost().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the device loss was not reported within 10 s"
            );
            let _ = ctx.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_millis(100)),
            });
        }
    }

    #[test]
    fn reports_once() {
        let mut g = GpuLoss::default();
        assert_eq!(g.observe(None), None);
        assert!(!g.lost());
        assert_eq!(
            g.observe(Some("Destroyed".into())).as_deref(),
            Some("Destroyed")
        );
        assert!(g.lost());
        assert_eq!(g.observe(Some("Destroyed".into())), None, "only once");
    }

    /// 真的弄丢一个设备（sotty-render 的模拟办法：destroy 再 poll）：渲染器唤醒 app，app 查到
    /// 原因、只报一次。用 Log 策略，debug 构建默认的 Panic 策略在 destroy 之后会直接 panic。
    #[test]
    fn a_lost_device_wakes_the_app_and_is_reported_once() {
        crate::test_util::with_deadline("gpu loss", crate::test_util::GPU_DEADLINE, || {
            let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
            let wakes = Arc::new(AtomicUsize::new(0));
            let w = wakes.clone();
            let renderer = Renderer::new_offscreen(
                ctx.clone(),
                (64, 64),
                2.0,
                crate::setup::render_config(&crate::config::Config::default()),
                Arc::new(move || {
                    w.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .unwrap();
            let mut g = GpuLoss::default();
            assert_eq!(g.observe(renderer.gpu_device_lost()), None);
            let before = wakes.load(Ordering::SeqCst);
            lose(&ctx, &renderer);
            assert!(
                wakes.load(Ordering::SeqCst) > before,
                "the app was not woken"
            );
            assert!(g.observe(renderer.gpu_device_lost()).is_some());
            assert!(g.lost());
            assert_eq!(g.observe(renderer.gpu_device_lost()), None);
        });
    }

    /// 复查要求：设备丢失以后 app 不能再画（sotty-render 丢失后上传字形会 panic）。每一帧都过
    /// gate，而且 gate 每次直接看渲染器：即使还没处理到唤醒，丢失后的第一帧也不画。
    #[test]
    fn no_frame_is_drawn_after_the_device_is_lost() {
        crate::test_util::with_deadline("gpu gate", crate::test_util::GPU_DEADLINE, || {
            let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
            let renderer = Renderer::new_offscreen(
                ctx.clone(),
                (64, 64),
                2.0,
                crate::setup::render_config(&crate::config::Config::default()),
                Arc::new(|| {}),
            )
            .unwrap();
            let mut g = GpuLoss::default();
            assert_eq!(g.gate(renderer.gpu_device_lost()), Gate::Draw);
            lose(&ctx, &renderer);
            // 没有经过 observe（模拟唤醒还没处理）：第一帧就被挡下，并且带上原因。
            match g.gate(renderer.gpu_device_lost()) {
                Gate::Skip {
                    newly_lost: Some(reason),
                } => assert!(!reason.is_empty()),
                other => panic!("{other:?}"),
            }
            for _ in 0..3 {
                assert_eq!(
                    g.gate(renderer.gpu_device_lost()),
                    Gate::Skip { newly_lost: None }
                );
            }
        });
    }
}
