//! macOS 上 surface 背后的 CAMetalLayer：拖动改尺寸时不拉伸旧帧，新帧和窗口尺寸变化同步上屏（§7.2）。
//!
//! layer 是 raw-window-metal 建的子 layer，`contentsGravity` 是默认的 `kCAGravityResize`：窗口变大、
//! 新尺寸的帧还没画出来时，旧帧被拉伸到新的 bounds 上；present 又是异步的，新帧和窗口尺寸变化
//! 不在同一个 Core Animation 事务里，内容会一帧大一帧小地跳（用户在真实窗口里确认过"有些许拉伸、
//! 忽大忽小的抖动"）。Ghostty 的 IOSurfaceLayer 也是把 gravity 设成 topLeft，并在尺寸变化时同步画一帧。

use objc2_quartz_core::{CAMetalLayer, kCAGravityTopLeft};

/// 改尺寸后保持同步 present 的时长：拖动是一串连续的尺寸变化，停下来以后再切回异步
pub(crate) const RESIZE_SYNC: std::time::Duration = std::time::Duration::from_millis(300);

/// 新尺寸的帧画出来之前，旧帧贴在左上角显示，不拉伸
pub(crate) fn configure(layer: &CAMetalLayer) {
    unsafe { layer.setContentsGravity(kCAGravityTopLeft) };
}

/// 改尺寸期间打开 `presentsWithTransaction`：wgpu 先等命令缓冲被调度，再在当前线程同步 present，
/// 新帧和窗口尺寸变化在同一个事务里提交。平时关掉，免得每帧都在主线程上等
pub(crate) fn set_resizing(layer: &CAMetalLayer, on: bool) {
    if layer.presentsWithTransaction() != on {
        layer.setPresentsWithTransaction(on);
    }
}

/// 取 wgpu surface 背后的 CAMetalLayer（不是 Metal 后端时什么都不做）
pub(crate) fn with_layer(surface: &wgpu::Surface<'_>, f: impl FnOnce(&CAMetalLayer)) {
    // SAFETY: 只读写 layer 的 contentsGravity、presentsWithTransaction，不碰 wgpu 管理的
    // drawable 和设备；wgpu 每次取 drawable 时会重新读 presentsWithTransaction
    if let Some(hal) = unsafe { surface.as_hal::<wgpu::hal::api::Metal>() } {
        f(&hal.render_layer().lock());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 不开窗口：直接建一个 CAMetalLayer，检查设置生效
    #[test]
    fn layer_keeps_old_frames_unstretched_and_syncs_during_resize() {
        let layer = CAMetalLayer::new();
        configure(&layer);
        assert_eq!(&*layer.contentsGravity(), unsafe { kCAGravityTopLeft });
        assert!(!layer.presentsWithTransaction());
        set_resizing(&layer, true);
        assert!(layer.presentsWithTransaction());
        set_resizing(&layer, false);
        assert!(!layer.presentsWithTransaction());
    }
}
