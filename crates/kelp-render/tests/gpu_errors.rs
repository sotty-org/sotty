//! 发布构建的 wgpu 错误处理（`GpuErrorPolicy::Log`）：出了校验错误进程不崩、计数加 1，
//! 之后的帧照常画。debug 构建的 panic 在 `gpu` 模块的单元测试里。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use kelp_core::{Cell, RenderSnapshot};
use kelp_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, GpuErrorPolicy, PaneView, RenderConfig,
    Renderer,
};

#[test]
fn a_validation_error_is_counted_and_later_frames_still_draw() {
    let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            cell_height: 1.0,
            fallback: Vec::new(),
            language: None,
            thicken: false,
        },
        padding: 0.0,
        glyphs: GlyphConfig {
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut r = Renderer::new_offscreen(ctx.clone(), (1, 1), 2.0, cfg, Arc::new(|| {})).unwrap();
    let m = r.cell_metrics();
    r.resize((8 * m.cell_w as u32, 2 * m.cell_h as u32));
    let mut snap = RenderSnapshot::default();
    snap.reset(8, 2);
    for (i, ch) in "kelp".chars().enumerate() {
        snap.rows[0].cells[i] = Cell { ch, ..Cell::BLANK };
    }
    let draw = |r: &mut Renderer, snap: &mut RenderSnapshot| {
        let mut pane = PaneView::default();
        assert!(matches!(
            r.render(&mut pane, snap),
            FrameOutcome::Presented(_)
        ));
        r.read_offscreen().unwrap().2
    };
    let before = draw(&mut r, &mut snap);
    assert!(before.chunks(4).any(|p| p[1] > 100), "画面上没有字");
    assert_eq!(r.gpu_error_count(), 0);

    // 写出界：一个确定会触发的校验错误
    let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("too small"),
        size: 4,
        usage: wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    ctx.queue.write_buffer(&buf, 8, &[0u8; 4]);
    assert_eq!(r.gpu_error_count(), 1);
    assert!(r.gpu_device_lost().is_none());

    let after = draw(&mut r, &mut snap);
    assert!(before == after, "出错之后的帧和出错之前不一样");
    assert_eq!(r.gpu_error_count(), 1);
}

/// 设备丢失时调渲染器的 waker：app 空闲不画帧时也能马上发现
#[test]
fn device_loss_wakes_the_app() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
    // 字形的 worker 也会调 waker，只数设备丢失以后的那些（app 那边也是被唤醒后再查标志）
    let wakes = Arc::new(AtomicUsize::new(0));
    let (w, health) = (wakes.clone(), ctx.health.clone());
    let r = Renderer::new_offscreen(
        ctx.clone(),
        (64, 64),
        2.0,
        RenderConfig::default(),
        Arc::new(move || {
            if health.device_lost().is_some() {
                w.fetch_add(1, Ordering::SeqCst);
            }
        }),
    )
    .unwrap();
    assert!(r.gpu_device_lost().is_none());
    ctx.device.destroy();
    let _ = ctx.device.poll(wgpu::PollType::Poll);
    assert!(wakes.load(Ordering::SeqCst) >= 1, "设备丢失没有唤醒 app");
    assert!(r.gpu_device_lost().is_some());
}
