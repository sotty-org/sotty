//! 原生确认框和输入框（UI 决定：确认框用 NSAlert）。全是不阻塞的 sheet，不用 runModal：
//! 嵌套的 run loop 里可能再去拿已经持有的内核锁（kelp-shell.md §6）。排队由 appcore 的
//! `dialog` 管，这里一次只挂一个。

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertStyle, NSApplication,
    NSModalResponse, NSModalResponseCancel, NSTextField, NSWindow,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

/// 把 app 带到前面（不在前台时激活）。不在主线程上时什么也不做。
pub fn bring_to_front() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    if app.isActive() {
        return;
    }
    // `activate` 从 macOS 14 才有；Kelp 最低支持 14.0（kelp-shell.md §11）。
    app.activate();
}

/// 挂在窗口上的一个确认 sheet，用来从程序这边收起它（比如被新的确认换下）。只在主线程上用。
pub struct Sheet {
    alert: Retained<NSAlert>,
    parent: Retained<NSWindow>,
}

impl Sheet {
    /// 用取消码收起：完成回调照常调一次，当作取消。已经收起了什么也不做。
    pub fn dismiss(&self) {
        let sheet = self.alert.window();
        // 只收自己：用户刚好点了按钮、sheet 已经收起时，父窗口上挂的不是它。
        if self.parent.attachedSheet().as_deref() == Some(&*sheet) {
            self.parent
                .endSheet_returnCode(&sheet, NSModalResponseCancel);
        }
    }
}

/// 在 view 所在的窗口上挂一个提示 sheet，只有一个 "OK" 按钮。不阻塞：马上返回，用户点了
/// 按钮 sheet 自己关掉，然后在主线程上调用 `on_done`。用于告诉用户发生了什么（比如配置文件
/// 有错，已经用默认值启动），不需要用户做选择。view 还不在窗口里、或者不在主线程上时不显示，
/// 当场调用 `on_done`。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn notice(
    ns_view: std::ptr::NonNull<std::ffi::c_void>,
    message: &str,
    detail: &str,
    on_done: impl FnOnce() + 'static,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        on_done();
        return;
    };
    // SAFETY: 调用方保证这是一个活着的 NSView。
    let view: &objc2_app_kit::NSView = unsafe { ns_view.cast().as_ref() };
    let Some(window) = view.window() else {
        on_done();
        return;
    };
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(message));
    alert.setInformativeText(&NSString::from_str(detail));
    alert.addButtonWithTitle(&NSString::from_str("OK"));
    let on_done = std::cell::Cell::new(Some(on_done));
    let handler = block2::RcBlock::new(move |_: NSModalResponse| {
        if let Some(f) = on_done.take() {
            f();
        }
    });
    alert.beginSheetModalForWindow_completionHandler(&window, Some(&handler));
}

/// 在 view 所在的窗口上挂一个确认 sheet，不阻塞：马上返回，用户选完后在主线程上调用
/// `on_done(true)`（点了确认按钮）或 `on_done(false)`（取消）。
///
/// 按键：Esc 取消；Return 不触发任何按钮（确认要用鼠标点，或者 Tab 过去按空格）。view
/// 还不在窗口里、或者不在主线程上时，当场调用 `on_done(false)`，返回 None。返回的 [`Sheet`]
/// 可以用来从程序这边收起它。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn confirm_sheet(
    ns_view: std::ptr::NonNull<std::ffi::c_void>,
    message: &str,
    detail: &str,
    confirm_label: &str,
    cancel_label: &str,
    on_done: impl FnOnce(bool) + 'static,
) -> Option<Sheet> {
    let Some(mtm) = MainThreadMarker::new() else {
        on_done(false);
        return None;
    };
    // SAFETY: 调用方保证这是一个活着的 NSView。
    let view: &objc2_app_kit::NSView = unsafe { ns_view.cast().as_ref() };
    let Some(window) = view.window() else {
        on_done(false);
        return None;
    };
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(message));
    alert.setInformativeText(&NSString::from_str(detail));
    // 取消先加，排在最右边。AppKit 只按标题 "Cancel" 自动给 Esc，Return 并不会绑到第一个
    // 按钮上（复查时在进程里建 NSAlert 实测过）：两个按钮的快捷键都显式写，标题不是
    // "Cancel" 时 Esc 也有效，确认按钮不绑任何键。
    let cancel = alert.addButtonWithTitle(&NSString::from_str(cancel_label));
    cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    let confirm = alert.addButtonWithTitle(&NSString::from_str(confirm_label));
    confirm.setKeyEquivalent(&NSString::from_str(""));
    // block 是 Fn，回调只会调一次：放进 Cell 里取出来。
    let on_done = std::cell::Cell::new(Some(on_done));
    let handler = block2::RcBlock::new(move |response: NSModalResponse| {
        if let Some(f) = on_done.take() {
            f(response == NSAlertSecondButtonReturn);
        }
    });
    alert.beginSheetModalForWindow_completionHandler(&window, Some(&handler));
    Some(Sheet {
        alert,
        parent: window,
    })
}

/// 在 view 所在的窗口上挂一个带输入框的 sheet（比如给 tab 改名），不阻塞。输入框预填
/// `initial` 并全选；Return 确认、Esc 取消。用户选完后在主线程上调用 `on_done(Some(文字))`
/// 或 `on_done(None)`（取消）。原生输入框，输入法照常可用。view 还不在窗口里、或者不在主线程
/// 上时，当场调用 `on_done(None)`，返回 None。
///
/// # Safety
///
/// `ns_view` 必须指向一个活着的 NSView。
pub unsafe fn text_sheet(
    ns_view: std::ptr::NonNull<std::ffi::c_void>,
    message: &str,
    detail: &str,
    initial: &str,
    confirm_label: &str,
    cancel_label: &str,
    on_done: impl FnOnce(Option<String>) + 'static,
) -> Option<Sheet> {
    let Some(mtm) = MainThreadMarker::new() else {
        on_done(None);
        return None;
    };
    // SAFETY: 调用方保证这是一个活着的 NSView。
    let view: &objc2_app_kit::NSView = unsafe { ns_view.cast().as_ref() };
    let Some(window) = view.window() else {
        on_done(None);
        return None;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(message));
    alert.setInformativeText(&NSString::from_str(detail));
    let confirm = alert.addButtonWithTitle(&NSString::from_str(confirm_label));
    confirm.setKeyEquivalent(&NSString::from_str("\r"));
    let cancel = alert.addButtonWithTitle(&NSString::from_str(cancel_label));
    cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    let field = NSTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(280.0, 24.0)),
    );
    field.setStringValue(&NSString::from_str(initial));
    alert.setAccessoryView(Some(&field));
    let on_done = std::cell::Cell::new(Some(on_done));
    let result = field.clone();
    let handler = block2::RcBlock::new(move |response: NSModalResponse| {
        if let Some(f) = on_done.take() {
            f((response == NSAlertFirstButtonReturn).then(|| result.stringValue().to_string()));
        }
    });
    alert.beginSheetModalForWindow_completionHandler(&window, Some(&handler));
    alert.window().makeFirstResponder(Some(&field));
    // SAFETY: sender 可以为空。
    unsafe { field.selectText(None) };
    Some(Sheet {
        alert,
        parent: window,
    })
}
