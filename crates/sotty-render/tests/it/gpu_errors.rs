//! 发布构建的 wgpu 错误处理（`GpuErrorPolicy::Log`）：出了校验错误进程不崩、计数加 1，
//! 之后的帧照常画。debug 构建的 panic 在 `gpu` 模块的单元测试里。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::{
    Cell, ImageData, ImageFormat, ImageId, ImageLayer, ImagePlacement, PixelRect, RenderSnapshot,
};
use sotty_render::ui::{Icon, Rect, Rgba, UiList};
use sotty_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, GpuErrorPolicy, PaneView, RenderConfig,
    Renderer, SkipReason,
};

/// 用 destroy 模拟设备丢失。wgpu-core 30.0.1 的 destroy 只把设备标成无效，等队列里的工作做完、
/// 下一次 poll 时才调丢失回调（真的丢失是当场调），所以要等到回调来了再往下走
fn lose(ctx: &GpuContext) {
    ctx.device.destroy();
    let deadline = Instant::now() + Duration::from_secs(10);
    while ctx.health.device_lost().is_none() {
        assert!(Instant::now() < deadline, "10 秒内没有收到设备丢失");
        let _ = ctx.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_millis(100)),
        });
    }
}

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
    for (i, ch) in "sotty".chars().enumerate() {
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

/// 设备丢失以后再画帧：新字形要上传（staging buffer 要映射）、新图片要上传、读回画面、改尺寸、
/// 换 scale，都不能 panic。画帧直接跳过（`SkipReason::DeviceLost`），读回返回 None
fn draw_after_loss(policy: GpuErrorPolicy) {
    let ctx = GpuContext::with_policy(policy).unwrap();
    let mut r = Renderer::new_offscreen(
        ctx.clone(),
        (1, 1),
        2.0,
        RenderConfig::default(),
        Arc::new(|| {}),
    )
    .unwrap();
    let m = r.cell_metrics();
    r.resize((16 * m.cell_w as u32, 4 * m.cell_h as u32));
    let mut pane = PaneView::default();
    let mut snap = RenderSnapshot::default();
    snap.reset(16, 4);
    assert!(!matches!(
        r.render(&mut pane, &mut snap),
        FrameOutcome::Skipped(_)
    ));

    lose(&ctx);
    assert!(r.gpu_device_lost().is_some());
    let errors = r.gpu_error_count();
    // 还没画过的字，和一张还没上传过的图片
    for (i, ch) in "設備遺失了".chars().enumerate() {
        snap.rows[0].cells[2 * i] = Cell { ch, ..Cell::BLANK };
    }
    snap.images = vec![ImagePlacement {
        image: Arc::new(ImageData {
            id: ImageId(7),
            format: ImageFormat::Rgba,
            width: 8,
            height: 8,
            data: Arc::from(vec![200u8; 8 * 8 * 4]),
        }),
        row: 1,
        col: 0,
        offset_px: (0, 0),
        size_px: (4 * m.cell_w as u32, 2 * m.cell_h as u32),
        cols: 4,
        rows: 2,
        src: PixelRect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        },
        layer: ImageLayer::AboveText,
        z: 0,
    }];
    // 图片在后台解码，多画几帧让它有机会走到上传
    for _ in 0..5 {
        snap.damage.full = true;
        snap.damage.images = true;
        assert!(matches!(
            r.render(&mut pane, &mut snap),
            FrameOutcome::Skipped(SkipReason::DeviceLost)
        ));
        std::thread::sleep(Duration::from_millis(20));
    }
    // 跳过的帧不碰 GPU，不会再报错
    assert_eq!(r.gpu_error_count(), errors);
    // 不经过 render、直接用 Frame 的路径：丢弃不 present 也一样
    drop(r.begin_frame());
    assert!(r.read_offscreen().is_none());
    r.resize((8 * m.cell_w as u32, 2 * m.cell_h as u32));
    r.set_scale_factor(1.0).unwrap();
    assert!(matches!(
        r.render(&mut pane, &mut snap),
        FrameOutcome::Skipped(SkipReason::DeviceLost)
    ));
}

#[test]
fn drawing_after_device_loss_does_not_panic_in_release() {
    draw_after_loss(GpuErrorPolicy::Log);
}

/// debug 构建：设备丢了以后的错误是丢失的后果，不是渲染端的 bug，不 panic
#[test]
fn drawing_after_device_loss_does_not_panic_in_debug() {
    draw_after_loss(GpuErrorPolicy::Panic);
}

/// 复查员的场景：destroy 之后丢失回调还没来（设备已经无效），马上画一帧要上传新字形的帧。
/// staging buffer 映射失败，这批上传丢掉、计数，不 panic。debug 构建这时仍会 panic（错误先于丢失
/// 回调到达），只有 destroy 才有这个空档，真的丢失是当场调回调
#[test]
fn drawing_right_after_destroy_skips_the_glyph_upload() {
    let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
    let mut r = Renderer::new_offscreen(
        ctx.clone(),
        (64, 64),
        2.0,
        RenderConfig::default(),
        Arc::new(|| {}),
    )
    .unwrap();
    let mut pane = PaneView::default();
    let mut snap = RenderSnapshot::default();
    snap.reset(4, 1);
    assert!(!matches!(
        r.render(&mut pane, &mut snap),
        FrameOutcome::Skipped(_)
    ));
    ctx.device.destroy();
    snap.rows[0].cells[0] = Cell {
        ch: '遺',
        ..Cell::BLANK
    };
    snap.damage.full = true;
    let before = r.gpu_error_count();
    let _ = r.render(&mut pane, &mut snap);
    assert!(r.gpu_error_count() > before);
    lose(&ctx);
    assert!(matches!(
        r.render(&mut pane, &mut snap),
        FrameOutcome::Skipped(SkipReason::DeviceLost)
    ));
}

/// 设备丢失时 spinner 正在转：之后 `next_wakeup` 要返回 None。帧都被跳过，spinner 的 deadline
/// 停在过去，照常返回的话 app 会一直立刻重画、主线程空转（复查员实测过去了 267 ms 还在返回）
#[test]
fn device_loss_stops_animation_wakeups() {
    let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
    let mut r = Renderer::new_offscreen(
        ctx.clone(),
        (64, 64),
        2.0,
        RenderConfig::default(),
        Arc::new(|| {}),
    )
    .unwrap();
    let mut ui = UiList::new(r.text_measurer());
    ui.animated().icon(
        Rect::new(0.0, 0.0, 12.0, 12.0),
        Icon::Spinner,
        Rgba::rgb(80, 160, 255),
    );
    let mut draw = |r: &mut Renderer| {
        let mut f = r.begin_frame();
        f.ui(&mut ui);
        f.present()
    };
    assert!(matches!(draw(&mut r), FrameOutcome::Presented(_)));
    assert!(r.next_wakeup().is_some(), "spinner 在转，要定时唤醒");
    lose(&ctx);
    assert!(r.next_wakeup().is_none(), "设备丢了还在要求唤醒");
    assert!(matches!(
        draw(&mut r),
        FrameOutcome::Skipped(SkipReason::DeviceLost)
    ));
    assert!(r.next_wakeup().is_none());
}
