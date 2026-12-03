//! UI 图（`Renderer::create_ui_image`）的纹理按时还回去：看进程的 phys_footprint（GPU 纹理也算在里面）。
//! 单独一个测试程序，别的测试不会同时分配内存。
//!
//! 【实测】渲染器放掉纹理以后，footprint 要过约 0.25 s 才降下来，一次降一大截（驱动在后台还）。
//! 所以分两步看：渲染器两帧之内放掉引用（`ui_cache_images`），footprint 在 3 s 内降下来。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use sotty_render::ui::{Rect, UiList};
use sotty_render::{FrameOutcome, GpuContext, RenderConfig, Renderer};

/// 一张图 1024×2048，8 MiB；20 张 160 MiB
const SIDE: (u32, u32) = (1024, 2048);
const N: usize = 20;
const IMAGES_MIB: f64 = (SIDE.0 * SIDE.1 * 4) as f64 * N as f64 / (1 << 20) as f64;

unsafe extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
}

/// phys_footprint（rusage_info_v0 的第 10 个 u64，前面是 16 字节的 uuid）
fn footprint_mib() -> f64 {
    let mut r = [0u64; 16];
    // SAFETY: flavor 0 是 rusage_info_v0，128 字节以内
    let rc = unsafe { proc_pid_rusage(std::process::id() as i32, 0, r.as_mut_ptr()) };
    assert_eq!(rc, 0);
    r[9] as f64 / (1 << 20) as f64
}

fn present(r: &mut Renderer, ui: &mut UiList) {
    for _ in 0..20 {
        let mut f = r.begin_frame();
        f.ui(ui);
        match f.present() {
            FrameOutcome::Presented(_) => return,
            FrameOutcome::NeedsRedraw(_) => std::thread::sleep(Duration::from_millis(5)),
            FrameOutcome::Skipped(why) => panic!("skipped: {why:?}"),
        }
    }
    panic!("没画完");
}

/// 等 GPU 做完，wgpu 才真的放掉没人用的纹理
fn wait_gpu(ctx: &GpuContext) {
    ctx.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(10)),
        })
        .expect("等 GPU");
}

/// 每 50 ms 看一次 footprint，降到 `below` 以下就返回，最多等 3 s；返回看到的最小值
fn settle_below(below: f64) -> f64 {
    let mut least = footprint_mib();
    for _ in 0..60 {
        if least < below {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        least = least.min(footprint_mib());
    }
    least
}

fn image_list(r: &Renderer, i: usize) -> UiList {
    let img = r.create_ui_image(
        SIDE.0,
        SIDE.1,
        vec![i as u8; (SIDE.0 * SIDE.1 * 4) as usize],
    );
    let mut ui = UiList::new(r.text_measurer());
    ui.image(Rect::new(0.0, 0.0, 100.0, 50.0), &img, 0.0, 1.0);
    ui
}

/// 临时列表（每次新建、画完就丢）：丢掉以后两帧之内渲染器放掉纹理，不等缓存老化（600 帧），内存
/// 随后还回去。一直留着的列表一张张换图：内存不跟着涨
#[test]
fn ui_image_memory_is_returned_after_the_list_is_dropped() {
    let ctx = GpuContext::new().unwrap();
    let mut r = Renderer::new_offscreen(
        ctx.clone(),
        (200, 100),
        1.0,
        RenderConfig::default(),
        Arc::new(|| {}),
    )
    .unwrap();
    let mut empty = UiList::new(r.text_measurer());
    present(&mut r, &mut empty);
    wait_gpu(&ctx);
    let base = footprint_mib();

    let mut lists: Vec<UiList> = (0..N).map(|i| image_list(&r, i)).collect();
    for ui in &mut lists {
        present(&mut r, ui);
    }
    wait_gpu(&ctx);
    let held = footprint_mib();
    // 对照：图确实算在 footprint 里，不然下面的断言什么也证明不了
    assert!(
        held - base > IMAGES_MIB * 0.75,
        "{N} 张图只多了 {:.0} MiB（{base:.0} → {held:.0}）",
        held - base
    );
    assert_eq!(r.ui_cache_images(), N);
    drop(lists);
    present(&mut r, &mut empty);
    present(&mut r, &mut empty);
    assert_eq!(r.ui_cache_images(), 0, "两帧以后渲染器还拿着图");
    wait_gpu(&ctx);
    let after = settle_below(held - IMAGES_MIB * 0.75);
    assert!(
        held - after > IMAGES_MIB * 0.75,
        "丢掉列表 3 s 以后只还了 {:.0} MiB（{held:.0} → {after:.0}）",
        held - after
    );

    let mut ui = UiList::new(r.text_measurer());
    for i in 0..N {
        let img = r.create_ui_image(
            SIDE.0,
            SIDE.1,
            vec![i as u8; (SIDE.0 * SIDE.1 * 4) as usize],
        );
        ui.clear();
        ui.image(Rect::new(0.0, 0.0, 100.0, 50.0), &img, 0.0, 1.0);
        drop(img);
        present(&mut r, &mut ui);
    }
    assert_eq!(r.ui_cache_images(), 1);
    wait_gpu(&ctx);
    let swapped = settle_below(after + IMAGES_MIB * 0.25);
    assert!(
        swapped - after < IMAGES_MIB * 0.25,
        "换了 {N} 次图涨了 {:.0} MiB（{after:.0} → {swapped:.0}）",
        swapped - after
    );
}
