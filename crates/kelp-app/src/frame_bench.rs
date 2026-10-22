//! `frame-stats` feature 下的一次性测量（kelp-appcore 的 `frame_bench`）。设了 `KELP_FRAME_BENCH`
//! 时窗口要显示（被遮挡就不画帧），但不抢焦点：activation policy 是 accessory、启动时不激活，
//! 用 `orderFrontRegardless` 显示，不 makeKey（winit 的 `set_visible` 会 makeKeyAndOrderFront）。

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_app_kit::NSView;

pub fn on() -> bool {
    std::env::var_os("KELP_FRAME_BENCH").is_some()
}

/// 把 view 所在的窗口放到最前面，不变成 key window。
pub fn show(view: NonNull<c_void>) {
    // SAFETY: winit 给的 NSView，窗口活着时一直有效。
    let view: &NSView = unsafe { view.cast().as_ref() };
    if let Some(window) = view.window() {
        window.orderFrontRegardless();
    }
}
