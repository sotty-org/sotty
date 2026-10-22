//! 窗口外观：标题栏几何、在自绘标题栏区域拖动和双击窗口、窗口背景色
//! （`docs/design/kelp-shell.md` §2、§6）。
//!
//! 窗口用 winit 的透明标题栏加铺满内容（`with_titlebar_transparent`、
//! `with_fullsize_content_view`），标题栏区域的点击会进 winit 的视图，系统不再替我们拖窗口、
//! 处理双击，所以由这里补上。入参都是 winit 给的 `ns_view`，也就是窗口的内容视图。

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{ClassType, MainThreadMarker, sel};
use objc2_app_kit::{
    NSApplication, NSColor, NSEvent, NSEventModifierFlags, NSEventType, NSView, NSWindow,
    NSWindowButton, NSWindowStyleMask, NSWorkspace,
    NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSOperationQueue, NSRect, NSString, NSUserDefaults,
};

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

/// 这次鼠标按下的连击次数（`NSEvent.clickCount`），给 winit 前端用：winit 的 `MouseInput` 不带
/// 它。winit 0.30.13 在 `mouseDown:` 里同步分发 `MouseInput`，这时 `NSApp.currentEvent` 就是
/// 这次按下（`tests/macos_click_count.rs`）。
///
/// winit 正在处理别的事件时（处理器里进了嵌套的事件循环），按下会推迟到处理器返回以后再分发，
/// 那时当前事件已经换成嵌套期间最后取出的那个（【实测】，同一个测试）。所以要核对当前事件就是
/// winit 报的这次按下：`button` 是 winit 报的键换回的 `buttonNumber`（winit 按它分左右中键），
/// `at` 是 winit 在这次 `MouseInput` 之前发的 `CursorMoved` 的位置（视图里的物理像素，winit 用
/// 这次按下的 `locationInWindow` 算的）。两个都对上才算；推迟的按下读到的是同一个位置、同一个键
/// 的另一次按下时仍然对得上，那两下本来就在连击，后果最小。
///
/// 对不上、或者当前事件不是 `ns_view` 所在窗口的鼠标按下时返回 None，调用方自己数：没有当前
/// 事件、事件不是从 NSApp 的队列取出来的（直接调视图的 `mouseDown:`）、或者上面说的推迟。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn current_click_count(
    ns_view: NonNull<c_void>,
    button: isize,
    at: (f64, f64),
) -> Option<u8> {
    let mtm = MainThreadMarker::new()?;
    // SAFETY: 调用方保证。
    let view = unsafe { view_ref(ns_view) };
    let window = view.window()?;
    let event = NSApplication::sharedApplication(mtm).currentEvent()?;
    let down = matches!(
        event.r#type(),
        NSEventType::LeftMouseDown | NSEventType::RightMouseDown | NSEventType::OtherMouseDown
    );
    if !down || event.window(mtm).as_deref() != Some(&*window) || event.buttonNumber() != button {
        return None;
    }
    // 和 winit 的算法一样（视图坐标乘 backingScaleFactor），应该完全相等；留半个像素的余量。
    let p = view.convertPoint_fromView(event.locationInWindow(), None);
    let scale = window.backingScaleFactor();
    if (p.x * scale - at.0).abs() > 0.5 || (p.y * scale - at.1).abs() > 0.5 {
        return None;
    }
    Some(event.clickCount().clamp(1, u8::MAX.into()) as u8)
}

/// 让窗口不再被"按住内容视图拖动"移走：给视图的类加上返回 NO 的 `mouseDownCanMoveWindow`。
///
/// 透明标题栏加铺满内容时，标题栏区域里按下的视图如果 `mouseDownCanMoveWindow` 为 YES，按住
/// 拖动就由系统直接移动窗口，app 照样收到 mouseDown（所以 tab 能切换）。NSView 不透明时这个
/// 属性默认 NO，否则 YES；winit 的视图不是不透明的，所以按住 tab 拖动时整个窗口跟着走，tab
/// 不会重排（用户反馈）。改成 NO 以后，标题栏空白处的拖动全靠 [`titlebar_mouse_down`] 里的
/// `performWindowDragWithEvent:` 发起，它不看这个属性（【推断】，手动验证见设计文档 §7）。
///
/// 方法加在视图所属的类上（winit 的 `WinitView` 自己没有实现它），这个类的所有实例都生效，
/// 之后 [`crate::extend_view`] 换上的子类也会继承。不改 NSView 本身。类自己已经实现了这个
/// 方法、而且返回 YES 时，返回错误，不覆盖。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn keep_window_still_on_drag(ns_view: NonNull<c_void>) -> Result<(), String> {
    if MainThreadMarker::new().is_none() {
        return Err("keep_window_still_on_drag must run on the main thread".into());
    }
    // SAFETY: 调用方保证。
    let view = unsafe { view_ref(ns_view) };
    if !view.mouseDownCanMoveWindow() {
        return Ok(());
    }
    let object: &AnyObject = view;
    let class: &AnyClass = object.class();
    if std::ptr::eq(class, NSView::class()) {
        return Err("the view is a plain NSView; not changing NSView itself".into());
    }
    let sel = sel!(mouseDownCanMoveWindow);
    let method = NSView::class()
        .instance_method(sel)
        .ok_or("NSView has no mouseDownCanMoveWindow")?;
    // SAFETY: 签名是 `- (BOOL)mouseDownCanMoveWindow`，和 `cannot_move_window` 一致；类型编码
    // 直接用 NSView 的。函数指针之间的 transmute 是 objc2 文档里给 Imp 的用法。
    let added = unsafe {
        let types = objc2::ffi::method_getTypeEncoding(method);
        let imp: Imp = std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel) -> Bool, Imp>(
            cannot_move_window,
        );
        objc2::ffi::class_addMethod(std::ptr::from_ref(class).cast_mut(), sel, imp, types)
    };
    if !added.as_bool() || view.mouseDownCanMoveWindow() {
        return Err(format!(
            "{} already decides mouseDownCanMoveWindow itself",
            class.name().to_string_lossy()
        ));
    }
    Ok(())
}

extern "C-unwind" fn cannot_move_window(_this: &AnyObject, _sel: Sel) -> Bool {
    Bool::NO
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

/// 系统设置里的双击间隔（系统设置 → 鼠标/触控板，默认 0.5 s）。读到的值不合理时用 0.5 s，
/// 并限制在 0.1–5 s 之间。
pub fn double_click_interval() -> std::time::Duration {
    let secs = NSEvent::doubleClickInterval();
    let secs = if secs.is_finite() && secs > 0.0 {
        secs
    } else {
        0.5
    };
    std::time::Duration::from_secs_f64(secs.clamp(0.1, 5.0))
}

/// 设置窗口背景色（sRGB）。内容还没画出来时（比如 live resize 的边缘）露出的就是它，
/// 设成主题的终端背景色，避免闪一下系统默认的白色或灰色。
///
/// `opacity` 小于 1（透明背景，kelp-render.md §7.6）时窗口设成非 opaque，背景换成几乎全透明的白色，
/// 透出来多少由渲染器画的内容决定；不用完全透明的 clear：【推断】完全透明的像素上点击会穿透到
/// 下面的窗口（Ghostty 也用 alpha 0.001 的白色）。等于 1 时窗口 opaque，和没有这个设置时一样。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn set_window_background(ns_view: NonNull<c_void>, rgb: [u8; 3], opacity: f32) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: 调用方保证。
    let view = unsafe { view_ref(ns_view) };
    let Some(window) = view.window() else {
        return;
    };
    let transparent = opacity < 1.0;
    let color = if transparent {
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.001)
    } else {
        let [r, g, b] = rgb.map(|c| c as f64 / 255.0);
        NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0)
    };
    if window.isOpaque() == transparent {
        window.setOpaque(!transparent);
        // 非 opaque 窗口的阴影按内容的 alpha 算，切换后重算
        window.invalidateShadow();
    }
    window.setBackgroundColor(Some(&color));
}

/// `ns_view` 所在窗口在不在原生全屏里（styleMask 里有 FullScreen）。透明背景在全屏时退回不透明
/// （kelp-render.md §7.6）：全屏 Space 里窗口后面没有桌面，透明只会让画面变暗，Ghostty 也这样做。
/// 不在主线程、view 不在窗口里时是 false。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn in_native_fullscreen(ns_view: NonNull<c_void>) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    // SAFETY: 调用方保证。
    let view = unsafe { view_ref(ns_view) };
    view.window()
        .is_some_and(|w| w.styleMask().contains(NSWindowStyleMask::FullScreen))
}

/// 用户是不是正在拖窗口边缘改尺寸（`NSView.inLiveResize`）。winit 没有 live resize 开始和结束的
/// 事件，app 每轮读它：拖动期间网格不居中（kelp-render.md §5）。进出全屏、缩放按钮改尺寸时是
/// false。不在主线程时是 false。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn in_live_resize(ns_view: NonNull<c_void>) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    // SAFETY: 调用方保证。
    unsafe { view_ref(ns_view) }.inLiveResize()
}

/// Kelp 用到的辅助功能显示选项（系统设置 → 辅助功能 → 显示）。
#[derive(Clone, Copy)]
struct DisplayOptions {
    reduce_transparency: bool,
    reduce_motion: bool,
}

impl DisplayOptions {
    fn read() -> Self {
        let workspace = NSWorkspace::sharedWorkspace();
        Self {
            reduce_transparency: workspace.accessibilityDisplayShouldReduceTransparency(),
            reduce_motion: workspace.accessibilityDisplayShouldReduceMotion(),
        }
    }
}

/// 辅助功能的显示选项（"减少透明度"、"减弱动态效果"）的观察者，drop 时注销。建观察者时读一次，
/// 之后只在通知里更新，前端每轮读缓存，不再问系统。
pub struct DisplayOptionsObserver {
    center: Retained<NSNotificationCenter>,
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    options: Rc<Cell<DisplayOptions>>,
}

impl DisplayOptionsObserver {
    /// 系统开了"减少透明度"（缓存的值）。透明背景这时退回不透明（kelp-render.md §7.6）。
    pub fn reduce_transparency(&self) -> bool {
        self.options.get().reduce_transparency
    }

    /// 系统开了"减弱动态效果"（缓存的值）。界面上的动画这时直接到位（kelp-shell.md §4.3）。
    pub fn reduce_motion(&self) -> bool {
        self.options.get().reduce_motion
    }
}

impl Drop for DisplayOptionsObserver {
    fn drop(&mut self) {
        let token: &AnyObject = self.token.as_ref();
        // SAFETY: token 是这个 center 的 addObserverForName 返回的。
        unsafe { self.center.removeObserver(token) };
    }
}

/// 辅助功能的显示选项变了时，在主线程上更新缓存，再调 `changed`。用户在系统设置里改的时候
/// Kelp 多半不在前台，事件循环不一定醒，`changed` 负责叫醒它，前端再读
/// [`DisplayOptionsObserver::reduce_transparency`]、[`DisplayOptionsObserver::reduce_motion`]。
/// 两个选项变了都发同一个通知（SDK 的 NSAccessibility.h）。
pub fn observe_display_options(changed: impl Fn() + 'static) -> DisplayOptionsObserver {
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    let cached = Rc::new(Cell::new(DisplayOptions::read()));
    let update = cached.clone();
    let block = RcBlock::new(move |_: NonNull<NSNotification>| {
        update.set(DisplayOptions::read());
        changed();
    });
    // SAFETY: 在 main queue 上回调，block 不会跑到别的线程；名字是 AppKit 的常量。
    let token = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
            None,
            Some(&NSOperationQueue::mainQueue()),
            &block,
        )
    };
    DisplayOptionsObserver {
        center,
        token,
        options: cached,
    }
}

/// key window 是不是 `ns_view` 所在窗口以外的窗口（比如设置窗口）。`ns_view` 所在窗口上的
/// sheet 不算；没有 key window（app 不在前台时点菜单栏）也不算。只比较指针，不访问 `ns_view`。
pub fn key_window_is_elsewhere(ns_view: NonNull<c_void>) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(key) = NSApplication::sharedApplication(mtm).keyWindow() else {
        return false;
    };
    let hosts_view = |window: &NSWindow| {
        window
            .contentView()
            .is_some_and(|view| std::ptr::eq(Retained::as_ptr(&view).cast(), ns_view.as_ptr()))
    };
    !(hosts_view(&key) || key.sheetParent().is_some_and(|parent| hosts_view(&parent)))
}

/// 关掉 key window，和点它的关闭按钮一样（`performClose:`，窗口可以拒绝）。
pub fn close_key_window() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    if let Some(key) = NSApplication::sharedApplication(mtm).keyWindow() {
        key.performClose(None);
    }
}
