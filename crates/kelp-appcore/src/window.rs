//! 窗口：编号，和前端推送进来的标题栏几何（`docs/design/macos-shell.md` §3.1、§2.3）。

/// 前端交给 [`crate::session::Session::attach_window`] 的绘制目标（NSView 或 CAMetalLayer）。
pub use wgpu::SurfaceTargetUnsafe;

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
    /// tab 栏的地方（`docs/design/kelp-shell.md` §2.5）。
    pub fullscreen: bool,
}
