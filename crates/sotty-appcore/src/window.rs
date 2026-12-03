//! 窗口：编号，和前端推送进来的标题栏几何（`docs/design/macos-shell.md` §3.1、§2.3）。

/// 前端交给 [`crate::session::Session::attach_window`] 的绘制目标（NSView 或 CAMetalLayer）。
pub use wgpu::SurfaceTargetUnsafe;

use wgpu::rwh::{HandleError, HasDisplayHandle, HasWindowHandle};

/// 前端的窗口（winit 的 `Window` 之类）→ 绘制目标，带着 display handle。
///
/// 一定要带：`GpuContext` 的 instance 建的时候没有 display handle，wgpu 30 两边都没有时拒绝建
/// surface（`MissingDisplayHandle`），app 一启动就退出。`SurfaceTargetUnsafe::from_window` 不带，
/// 前端不要直接用它（d2127225 出过这个问题，7745664b 修的）。不经 winit 自己拼 `RawHandle`
/// 的前端（Swift 外壳传 NSView）同样要给 `Some(RawDisplayHandle::AppKit(..))`。
///
/// # Safety
///
/// 同 [`SurfaceTargetUnsafe::from_display_and_window`]：`window` 的句柄在 surface 用完之前一直有效。
pub unsafe fn surface_target<W: HasDisplayHandle + HasWindowHandle>(
    window: &W,
) -> Result<SurfaceTargetUnsafe, HandleError> {
    // SAFETY: 调用方保证。
    unsafe { SurfaceTargetUnsafe::from_display_and_window(window, window) }
}

/// 绘制目标缺 display handle（见 [`surface_target`]）。
pub(crate) fn lacks_display_handle(target: &SurfaceTargetUnsafe) -> bool {
    matches!(
        target,
        SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: None,
            ..
        }
    )
}

/// 窗口的编号，由前端分配，在进程里不重复。Session 的方法都带它，多窗口时不用改签名。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowId(pub u64);

/// 矩形，逻辑 pt，原点在内容视图左上角，y 向下。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// 标题栏压在内容视图上的那一部分，前端推送（`Session::set_titlebar`）：winit 前端每轮事件
/// 之后推一次，因为进出全屏的动画结束、窗口刚显示时它会变，却没有 Resized；Swift 外壳在窗口
/// 尺寸、全屏状态变化时推。窗口显示后至少要推一次（第一次推时定下网格）；第 4 阶段改成原生
/// 标题栏、内容不再压在标题栏下面以后，推全 0（`Default`）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TitlebarMetrics {
    /// 内容视图顶部被标题栏盖住的高度。全屏或者标题栏不和内容重叠时为 0。
    pub height: f64,
    /// 红绿灯三个按钮的并集。全屏、按钮隐藏或者不在内容视图里时为 None。
    pub buttons: Option<Rect>,
    /// 窗口在原生全屏里。这时 `height` 是系统另建的标题栏窗口盖住的高度，不是给我们画
    /// tab 栏的地方（`docs/design/sotty-shell.md` §2.5）。
    pub fullscreen: bool,
}

#[cfg(test)]
mod tests {
    use std::ptr::NonNull;

    use wgpu::rwh::{
        AppKitDisplayHandle, AppKitWindowHandle, DisplayHandle, RawDisplayHandle, WindowHandle,
    };

    use super::*;

    /// 只给出句柄的假窗口：句柄只被拷进 `SurfaceTargetUnsafe`，不会被解引用。
    struct FakeWindow;

    impl HasWindowHandle for FakeWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let raw = AppKitWindowHandle::new(NonNull::dangling()).into();
            // SAFETY: 测试里没人用这个句柄去碰 view。
            Ok(unsafe { WindowHandle::borrow_raw(raw) })
        }
    }

    impl HasDisplayHandle for FakeWindow {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            Ok(DisplayHandle::appkit())
        }
    }

    /// 回归：前端改用不带 display handle 的构造时，app 一启动就退出，而测试不开真实窗口抓不到。
    #[test]
    fn surface_targets_carry_the_display_handle() {
        // SAFETY: 只检查拼出来的值，不建 surface。
        let target = unsafe { surface_target(&FakeWindow) }.unwrap();
        assert!(
            matches!(
                target,
                SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(RawDisplayHandle::AppKit(AppKitDisplayHandle { .. })),
                    ..
                }
            ),
            "{target:?}"
        );
        assert!(!lacks_display_handle(&target));
        // SAFETY: 同上。
        let bare = unsafe { SurfaceTargetUnsafe::from_window(&FakeWindow) }.unwrap();
        assert!(lacks_display_handle(&bare), "from_window leaves it out");
    }
}
