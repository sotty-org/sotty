//! 原生确认框（UI 决定：确认框用 NSAlert）。

use objc2::MainThreadMarker;
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSAlertStyle};
use objc2_foundation::NSString;

/// 弹一个模态确认框，用户点了确认按钮返回 true。不在主线程上时直接返回 false（当作取消）。
///
/// 取消是默认按钮：按回车等于取消，只有明确点确认按钮才继续。会阻塞主线程直到用户选择，
/// 只用于用户刚刚主动发起、需要马上确认的操作。
pub fn confirm(message: &str, detail: &str, confirm_label: &str, cancel_label: &str) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(message));
    alert.setInformativeText(&NSString::from_str(detail));
    let confirm = alert.addButtonWithTitle(&NSString::from_str(confirm_label));
    let cancel = alert.addButtonWithTitle(&NSString::from_str(cancel_label));
    // NSAlert 默认把回车给第一个按钮。改成给取消，确认按钮不设快捷键。
    confirm.setKeyEquivalent(&NSString::from_str(""));
    cancel.setKeyEquivalent(&NSString::from_str("\r"));
    alert.runModal() == NSAlertFirstButtonReturn
}
