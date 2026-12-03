//! 空闲（§8.1 第 5 项、§8.2 B 能自动化的部分）：内容画完以后，渲染器不再要求定时唤醒，
//! 它的线程（字形 worker、图片解码、字体扫描）也不占 CPU。窗口层面的"空闲时 0 帧"由 app 的
//! 帧调度决定（sotty-app 的 wake_plan 测试），真实窗口里的 CPU 占用仍由用户用 top 看。
//!
//! 这个文件只放一个测试：CPU 时间按整个进程算，同一个测试二进制里并行跑的别的测试会算进来。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::{
    Cell, ImageData, ImageFormat, ImageId, ImageLayer, ImagePlacement, PixelRect, RenderSnapshot,
};
use sotty_render::{FontConfig, FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};

/// 进程累计的 CPU 时间（所有线程）
fn cpu_time() -> Duration {
    #[repr(C)]
    struct Timespec {
        sec: i64,
        nsec: i64,
    }
    unsafe extern "C" {
        fn clock_gettime(clock: i32, tp: *mut Timespec) -> i32;
    }
    // macOS 的 CLOCK_PROCESS_CPUTIME_ID
    const CLOCK_PROCESS_CPUTIME_ID: i32 = 12;
    let mut t = Timespec { sec: 0, nsec: 0 };
    assert_eq!(
        unsafe { clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &mut t) },
        0
    );
    Duration::new(t.sec as u64, t.nsec as u32)
}

#[test]
fn renderer_threads_are_idle_once_everything_is_drawn() {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut r = Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        (1, 1),
        2.0,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap();
    let m = r.cell_metrics();
    let (cols, rows) = (40u16, 6u16);
    r.resize((cols as u32 * m.cell_w as u32, rows as u32 * m.cell_h as u32));
    let mut snap = RenderSnapshot::default();
    snap.reset(cols, rows);
    // 汉字、emoji、私用区图标：让字形 worker、字体扫描都动起来；再放一张图让解码线程干活
    for (i, ch) in "abc 中文字体 😀 \u{f07c} \u{2588}".chars().enumerate() {
        snap.rows[0].cells[i] = Cell { ch, ..Cell::BLANK };
    }
    let img = Arc::new(ImageData {
        id: ImageId(1),
        format: ImageFormat::Rgba,
        width: 32,
        height: 32,
        data: Arc::from(vec![200u8; 32 * 32 * 4]),
    });
    snap.images = vec![ImagePlacement {
        image: img,
        row: 2,
        col: 0,
        offset_px: (0, 0),
        size_px: (32, 32),
        cols: 3,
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
    let mut pane = PaneView::default();
    // 画到字形、图片全部就绪
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        snap.damage.full = true;
        snap.damage.images = true;
        let done = matches!(r.render(&mut pane, &mut snap), FrameOutcome::Presented(st) if st.pending_rows == 0)
            && r.image_stats().pending == 0;
        if done {
            break;
        }
        assert!(Instant::now() < deadline, "30 秒内没画完");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(r.next_wakeup().is_none(), "没有动画时不该要求定时唤醒");
    // 字体扫描线程是建字体时就开始的，给它一点时间结束
    std::thread::sleep(Duration::from_millis(300));
    let t0 = cpu_time();
    std::thread::sleep(Duration::from_secs(1));
    let used = cpu_time() - t0;
    assert!(
        used < Duration::from_millis(3),
        "空闲 1 秒用了 {used:?} CPU"
    );
}
