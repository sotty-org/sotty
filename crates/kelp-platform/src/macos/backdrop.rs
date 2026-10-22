//! Metal 层下面的背景（kelp-render.md §7.7）：透明背景时模糊桌面的 `NSVisualEffectView`，竖排 tab
//! 侧栏的 `NSGlassEffectView`（macOS 26 起）。只用公开 API。
//!
//! 【事实】winit 0.30 把窗口的 contentView 直接当成它的 WinitView 用（`window_delegate.rs` 的
//! `view()`），所以不能把 contentView 换成我们的容器。wgpu 的 CAMetalLayer 是 WinitView 背后 layer
//! 的子 layer（raw-window-metal `observer.rs`），zPosition 是默认的 0。这里的容器是 WinitView 的
//! 子 view，layer 的 zPosition 设成 −1，压在 Metal 层下面；`hitTest:` 返回 nil，点击照样落到
//! WinitView。第 1 阶段的 Swift 外壳上线后，这一层改由 Swift 的容器 view 建。
//!
//! 容器第一次要用时才建；模糊和玻璃都不要时只是藏起来。
//!
//! 容器、模糊和玻璃的 `mouseDownCanMoveWindow` 都返回 NO。【推断】透明标题栏加铺满内容时，不透明
//! 为否的 view 默认是 YES，系统可能把它们占的地方当成拖窗口的区域，按住 tab 拖动又会变成拖窗口
//! （见 `keep_window_still_on_drag`）。

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::OnceLock;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSGlassEffectView, NSGlassEffectViewStyle, NSResponder, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindowOrderingMode,
};
use objc2_foundation::{NSObject, NSPoint, NSRect};

use crate::Rect;

define_class!(
    // SAFETY: NSView 子类只覆盖了下面三个方法，没有 ivars，不实现 Drop。
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KelpBackdropView"]
    struct BackdropView;

    impl BackdropView {
        /// 不接任何点击，鼠标事件照样交给 WinitView。
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }

        /// 左上角为原点，玻璃的矩形直接用 session 给的逻辑坐标。
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }
    }
);

define_class!(
    // SAFETY: 只覆盖 `mouseDownCanMoveWindow`，没有 ivars，不实现 Drop。
    #[unsafe(super(NSVisualEffectView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KelpBackdropBlur"]
    struct BackdropBlur;

    impl BackdropBlur {
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }
    }
);

define_class!(
    // SAFETY: 只覆盖 `mouseDownCanMoveWindow`，没有 ivars，不实现 Drop。类第一次用到时才注册，
    // 只在 [`glass_available`] 时用，所以老系统上没有父类也不会注册失败。
    #[unsafe(super(NSGlassEffectView, NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KelpBackdropGlass"]
    struct BackdropGlass;

    impl BackdropGlass {
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool {
            false
        }
    }
);

/// 这台机器有没有 `NSGlassEffectView`（macOS 26 起）。没有时玻璃侧栏退回纯色。前端每轮问，只查一次。
/// 设置窗口按同一个类名灰掉 "Liquid Glass Sidebar"（kelp-appcore `settings.rs` 的
/// `requires_class`），改名时一起改。
pub fn glass_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| AnyClass::get(c"NSGlassEffectView").is_some())
}

/// 一个窗口的背景容器。drop 时从 view 里移走。
pub struct Backdrop {
    container: Retained<BackdropView>,
    blur: Option<Retained<BackdropBlur>>,
    glass: Option<Retained<BackdropGlass>>,
}

impl Backdrop {
    /// 在 `ns_view`（WinitView）里建一个隐藏的容器，压在 Metal 层下面。不在主线程上时是 None。
    ///
    /// # Safety
    ///
    /// `ns_view` 必须指向一个活着的 NSView。
    pub unsafe fn new(ns_view: NonNull<c_void>) -> Option<Backdrop> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: 调用方保证。
        let view: &NSView = unsafe { ns_view.cast().as_ref() };
        let this = BackdropView::alloc(mtm).set_ivars(());
        let container: Retained<BackdropView> =
            unsafe { msg_send![super(this), initWithFrame: view.bounds()] };
        container.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        container.setWantsLayer(true);
        container.setHidden(true);
        set_z_position(&container, -1.0);
        view.addSubview_positioned_relativeTo(&container, NSWindowOrderingMode::Below, None);
        Some(Backdrop {
            container,
            blur: None,
            glass: None,
        })
    }

    /// `blur`：整个 view 下面垫 behind-window 的模糊。`glass`：侧栏占的矩形（逻辑 pt，左上角为原点），
    /// None 时不显示玻璃；系统没有 `NSGlassEffectView` 时忽略。返回玻璃是不是真的显示出来了。
    pub fn set(&mut self, blur: bool, glass: Option<Rect>) -> bool {
        let mtm = MainThreadMarker::from(&*self.container);
        if blur && self.blur.is_none() {
            let this = BackdropBlur::alloc(mtm).set_ivars(());
            let v: Retained<BackdropBlur> =
                unsafe { msg_send![super(this), initWithFrame: self.container.bounds()] };
            v.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            // 和 glass-bench 的配置 D 一样
            v.setMaterial(NSVisualEffectMaterial::UnderWindowBackground);
            v.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            v.setState(NSVisualEffectState::Active);
            // 模糊在玻璃下面
            self.container
                .addSubview_positioned_relativeTo(&v, NSWindowOrderingMode::Below, None);
            self.blur = Some(v);
        }
        if let Some(v) = &self.blur {
            v.setHidden(!blur);
        }
        if glass.is_some() && self.glass.is_none() && glass_available() {
            let this = BackdropGlass::alloc(mtm).set_ivars(());
            let g: Retained<BackdropGlass> = unsafe { msg_send![super(this), init] };
            g.setStyle(NSGlassEffectViewStyle::Regular);
            self.container.addSubview(&g);
            self.glass = Some(g);
        }
        let shown = match (&self.glass, glass) {
            (Some(g), Some(r)) => {
                g.setFrame(NSRect::new(
                    objc2_foundation::NSPoint::new(r.x, r.y),
                    objc2_foundation::NSSize::new(r.w, r.h),
                ));
                g.setHidden(false);
                true
            }
            (Some(g), None) => {
                g.setHidden(true);
                false
            }
            (None, _) => false,
        };
        self.container.setHidden(!blur && !shown);
        shown
    }

    /// 容器 view（测试用）。
    #[doc(hidden)]
    pub fn container(&self) -> &NSView {
        &self.container
    }
}

impl Drop for Backdrop {
    fn drop(&mut self) {
        self.container.removeFromSuperview();
    }
}

/// `view.layer.zPosition = z`。kelp-platform 不依赖 QuartzCore 的绑定，直接发消息。
fn set_z_position(view: &NSView, z: f64) {
    // SAFETY: wantsLayer 之后 layer 是 CALayer；zPosition 是 CGFloat。
    unsafe {
        let layer: *mut AnyObject = msg_send![view, layer];
        if let Some(layer) = layer.as_ref() {
            let _: () = msg_send![layer, setZPosition: z];
        }
    }
}
