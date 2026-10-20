//! 窗口外观：标题栏几何、在自绘标题栏区域拖动和双击窗口、窗口背景色
//! （`docs/design/kelp-shell.md` §2、§6）。
//!
//! 窗口用 winit 的透明标题栏加铺满内容（`with_titlebar_transparent`、
//! `with_fullsize_content_view`），标题栏区域的点击会进 winit 的视图，系统不再替我们拖窗口、
//! 处理双击，所以由这里补上。入参都是 winit 给的 `ns_view`，也就是窗口的内容视图。

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSColor, NSEventModifierFlags, NSEventType, NSView, NSWindow, NSWindowButton,
    NSWindowStyleMask,
};
use objc2_foundation::{NSRect, NSString, NSUserDefaults};

use crate::window::{DoubleClickAction, Rect, TitlebarMetrics, parse_double_click_action};

/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
unsafe fn view_ref<'a>(ns_view: NonNull<c_void>) -> &'a NSView {
    // SAFETY: 调用方保证。
    unsafe { ns_view.cast().as_ref() }
}

/// 视图坐标里的矩形换成左上角为原点、y 向下。
fn top_left(view: &NSView, r: NSRect) -> Rect {
    let y = if view.isFlipped() {
        r.origin.y
    } else {
        view.bounds().size.height - r.origin.y - r.size.height
    };
    Rect {
        x: r.origin.x,
        y,
        w: r.size.width,
        h: r.size.height,
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect {
        x,
        y,
        w: (a.x + a.w).max(b.x + b.w) - x,
        h: (a.y + a.h).max(b.y + b.h) - y,
    }
}

/// 读标题栏几何。不在主线程上、或者视图还没放进窗口时返回 None。
///
/// 窗口尺寸、全屏状态、scale factor 变化后都要重新读（读几个 frame，开销可以忽略）。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn titlebar_metrics(ns_view: NonNull<c_void>) -> Option<TitlebarMetrics> {
    MainThreadMarker::new()?;
    // SAFETY: 调用方保证。
    let view = unsafe { view_ref(ns_view) };
    let window = view.window()?;
    // contentLayoutRect 是窗口里不被标题栏挡住的部分（窗口坐标），换到视图里，它的顶边
    // 就是标题栏盖住的高度。标准标题栏时两者重合，高度为 0。全屏时也照样读，不直接当 0：
    // 用户开了"全屏时始终显示菜单栏"时，标题栏可能一直压在内容上（设计文档 §2.5）。
    let layout = top_left(
        view,
        view.convertRect_fromView(window.contentLayoutRect(), None),
    );
    let height = layout.y.max(0.0);

    let mut buttons: Option<Rect> = None;
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        let Some(button) = window.standardWindowButton(kind) else {
            continue;
        };
        // 全屏时按钮挪到系统另建的标题栏窗口里，坐标换不到我们的视图上，不算。
        if button.isHidden() || button.window().as_deref() != Some(&*window) {
            continue;
        }
        let r = top_left(view, button.convertRect_toView(button.bounds(), Some(view)));
        buttons = Some(buttons.map_or(r, |b| union(b, r)));
    }
    // 标准标题栏时按钮在内容视图上方（y 为负），不压在内容上，不用让位。
    let buttons = buttons.filter(|b| b.y + b.h > 0.0);
    Some(TitlebarMetrics {
        height,
        buttons,
        fullscreen: window.styleMask().contains(NSWindowStyleMask::FullScreen),
    })
}

/// 在自绘标题栏的拖动区按下左键时调用（winit 的 `MouseInput` 是在 `mouseDown:` 里同步分发的，
/// 这时 `NSApp.currentEvent` 就是这次按下）。
///
/// 先看 clickCount：双击按系统设置执行缩放、最小化或者不动作；否则开始拖动窗口。
/// 当前事件不是这个窗口的左键按下、带了 Ctrl（macOS 上 Ctrl+点击等于右键）、或者窗口在全屏时
/// 什么也不做。
///
/// 开始拖动后，这次按下对应的 mouseUp 可能被拖动吃掉、不会送到视图，调用方不能等它来清状态。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn titlebar_mouse_down(ns_view: NonNull<c_void>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // SAFETY: 调用方保证。
    let view = unsafe { view_ref(ns_view) };
    let Some(window) = view.window() else {
        return;
    };
    // 全屏时窗口不能拖，双击缩放也没有意义。
    if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
        return;
    }
    let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() else {
        return;
    };
    if event.r#type() != NSEventType::LeftMouseDown
        || event.window(mtm).as_deref() != Some(&*window)
        || event
            .modifierFlags()
            .contains(NSEventModifierFlags::Control)
    {
        return;
    }
    if event.clickCount() == 2 {
        perform(&window, double_click_action());
    } else {
        window.performWindowDragWithEvent(&event);
    }
}

fn perform(window: &NSWindow, action: DoubleClickAction) {
    match action {
        DoubleClickAction::Zoom => window.zoom(None),
        DoubleClickAction::Minimize => window.miniaturize(None),
        DoubleClickAction::None => {}
    }
}

/// 读系统设置里"连按窗口标题栏"的动作。
pub fn double_click_action() -> DoubleClickAction {
    let defaults = NSUserDefaults::standardUserDefaults();
    let value = defaults.stringForKey(&NSString::from_str("AppleActionOnDoubleClick"));
    let legacy = defaults.boolForKey(&NSString::from_str("AppleMiniaturizeOnDoubleClick"));
    parse_double_click_action(value.map(|v| v.to_string()).as_deref(), legacy)
}

/// 设置窗口背景色（sRGB）。内容还没画出来时（比如 live resize 的边缘）露出的就是它，
/// 设成主题的终端背景色，避免闪一下系统默认的白色或灰色。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn set_window_background(ns_view: NonNull<c_void>, rgb: [u8; 3]) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: 调用方保证。
    let view = unsafe { view_ref(ns_view) };
    let Some(window) = view.window() else {
        return;
    };
    let [r, g, b] = rgb.map(|c| c as f64 / 255.0);
    window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        r, g, b, 1.0,
    )));
}
