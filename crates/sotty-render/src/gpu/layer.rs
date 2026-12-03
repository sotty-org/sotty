//! macOS 上 surface 背后的 CAMetalLayer：拖动改尺寸时不拉伸旧帧，新帧和窗口尺寸变化同步上屏（§7.2）。
//!
//! layer 是 raw-window-metal 建的子 layer，`contentsGravity` 是默认的 `kCAGravityResize`：窗口变大、
//! 新尺寸的帧还没画出来时，旧帧被拉伸到新的 bounds 上；present 又是异步的，新帧和窗口尺寸变化
//! 不在同一个 Core Animation 事务里，内容会一帧大一帧小地跳（用户在真实窗口里确认过"有些许拉伸、
//! 忽大忽小的抖动"）。Ghostty 的 IOSurfaceLayer 也是把 gravity 设成 topLeft，并在尺寸变化时同步画一帧。

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_foundation::{NSDictionary, NSNull, NSString};
use objc2_quartz_core::{CAAction, CAMetalLayer, kCAGravityTopLeft};

/// 每次 `surface.configure` 之后调用（wgpu 的 configure 会把 colorspace 改回 nil）：
/// - 新尺寸的帧画出来之前，旧帧贴在左上角显示，不拉伸；
/// - colorspace 设成 sRGB：我们的颜色（主题、真彩色、图片纹理）都是按 sRGB 写的。SDK 头文件
///   CAMetalLayer.h 说 colorspace 为 nil 时 "no colormatching occurs"，数值会原样当成显示器色彩空间
///   的值，P3 内置屏上饱和色偏艳（见设计文档 §7.2）
pub(crate) fn after_configure(layer: &CAMetalLayer) {
    unsafe { layer.setContentsGravity(kCAGravityTopLeft) };
    let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
    layer.setColorspace(srgb.as_deref());
}

/// 改尺寸期间打开 `presentsWithTransaction`：wgpu 先等命令缓冲被调度，再在当前线程同步 present，
/// 新帧和窗口尺寸变化在同一个事务里提交。平时关掉，免得每帧都在主线程上等
pub(crate) fn set_resizing(layer: &CAMetalLayer, on: bool) {
    if layer.presentsWithTransaction() != on {
        layer.setPresentsWithTransaction(on);
    }
}

/// 在 `parent` 上挂一层新的 CAMetalLayer（chrome 层，sotty.h 的 SOTTY_SURFACE_CA_METAL_LAYER 一节的
/// 约定）。先藏着，[`place_sublayer`] 摆好以后才显示
pub(crate) fn add_sublayer(parent: &CAMetalLayer) -> Retained<CAMetalLayer> {
    let layer = CAMetalLayer::new();
    layer.setActions(Some(&no_actions()));
    layer.setHidden(true);
    parent.addSublayer(&layer);
    layer
}

/// 独立的 sublayer 改这些属性默认带 0.25 s 的隐式动画（backing layer 没有）：拖窗口、侧栏动画时
/// chrome 层会慢半拍滑过去。每个都给 NSNull，Core Animation 就不找默认动画了
const STILL_KEYS: [&str; 6] = [
    "position",
    "bounds",
    "contentsScale",
    "hidden",
    "contents",
    "anchorPoint",
];

fn no_actions() -> Retained<NSDictionary<NSString, ProtocolObject<dyn CAAction>>> {
    let null = NSNull::null();
    let keys = STILL_KEYS.map(NSString::from_str);
    let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let none = ProtocolObject::<dyn CAAction>::from_ref(&*null);
    NSDictionary::from_slices(&keys, &vec![none; keys.len()])
}

/// 把 sublayer 摆到 `px`（物理像素，窗口坐标，y 向下；侧栏滑出窗口时 x 是负的，超出的部分不显示）：
/// 左上角在 (x, y)，大小和 drawable 一样，
/// Core Animation 不缩放内容。父层的 `geometryFlipped` 每次现读：没翻转时 y 向上，要按父层的高度换算。
/// `shown` 为 false（矩形的宽或高是 0）时藏起来
pub(crate) fn place_sublayer(layer: &CAMetalLayer, px: [i32; 4], shown: bool, scale: f64) {
    let [x, y, w, h] = px.map(|v| v as f64 / scale);
    let flipped = layer.superlayer().is_none_or(|p| p.isGeometryFlipped());
    let parent_h = layer.superlayer().map_or(0.0, |p| p.bounds().size.height);
    let y = if flipped { y } else { parent_h - y - h };
    layer.setContentsScale(scale);
    layer.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)));
    layer.setHidden(!shown);
}

/// 从父层上摘掉（渲染器 drop 时，sotty_window_free 返回前）
pub(crate) fn remove_sublayer(layer: &CAMetalLayer) {
    layer.removeFromSuperlayer();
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

    fn is_srgb(layer: &CAMetalLayer) -> bool {
        layer
            .colorspace()
            .and_then(|cs| CGColorSpace::name(Some(&cs)))
            .is_some_and(|n| &*n == unsafe { kCGColorSpaceSRGB })
    }

    /// 不开窗口：直接建一个 CAMetalLayer，检查设置生效
    #[test]
    fn layer_keeps_old_frames_unstretched_and_syncs_during_resize() {
        let layer = CAMetalLayer::new();
        after_configure(&layer);
        assert_eq!(&*layer.contentsGravity(), unsafe { kCAGravityTopLeft });
        assert!(!layer.presentsWithTransaction());
        set_resizing(&layer, true);
        assert!(layer.presentsWithTransaction());
        set_resizing(&layer, false);
        assert!(!layer.presentsWithTransaction());
    }

    /// 颜色空间：configure 之后是 sRGB；wgpu 再次 configure（例如 resize）会把它改回 nil，
    /// 之后重设一遍仍然是 sRGB
    #[test]
    fn colorspace_is_srgb_after_every_configure() {
        let layer = CAMetalLayer::new();
        assert!(
            layer.colorspace().is_none(),
            "新建的 layer 默认 colorspace 应当是 nil"
        );
        after_configure(&layer);
        assert!(is_srgb(&layer));
        // wgpu-hal 的 configure 对 Srgb 做的就是这一步
        layer.setColorspace(None);
        assert!(!is_srgb(&layer));
        after_configure(&layer);
        assert!(is_srgb(&layer));
    }
}
