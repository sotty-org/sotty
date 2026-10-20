//! 原生确认框（UI 决定：确认框用 NSAlert）。

use objc2::MainThreadMarker;
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSAlertStyle};
use objc2_foundation::NSString;

/// 弹一个模态确认框，用户点了确认按钮返回 true。不在主线程上时直接返回 false（当作取消）。
///
/// 会阻塞主线程直到用户选择，只用于用户刚刚主动发起、需要马上确认的操作。
pub fn confirm(message: &str, detail: &str, confirm_label: &str, cancel_label: &str) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(message));
    alert.setInformativeText(&NSString::from_str(detail));
    alert.addButtonWithTitle(&NSString::from_str(confirm_label));
    // 第二个按钮是取消，Esc 会触发它。
    alert.addButtonWithTitle(&NSString::from_str(cancel_label));
    alert.runModal() == NSAlertFirstButtonReturn
}
