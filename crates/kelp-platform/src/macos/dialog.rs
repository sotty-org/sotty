//! 原生确认框（UI 决定：确认框用 NSAlert）。

use objc2::MainThreadMarker;
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSAlertStyle};
use objc2_foundation::NSString;

/// 弹一个模态确认框，用户点了确认按钮返回 true。不在主线程上时直接返回 false（当作取消）。
///
/// 只有明确点击确认按钮才继续：确认按钮不绑定任何键，按回车什么也不发生；取消按钮保留
/// AppKit 给 "Cancel" 的 Esc。一个按钮只能有一个快捷键，回车和 Esc 不能同时给取消，所以
/// 选了两个都确定可靠的组合：Esc 一定能关掉，回车一定不会误确认。会阻塞主线程直到用户选择，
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
    // NSAlert 默认把回车给第一个按钮，去掉；取消按钮显式绑定 Esc（标题不是 "Cancel" 时也成立）。
    confirm.setKeyEquivalent(&NSString::from_str(""));
    cancel.setKeyEquivalent(&NSString::from_str("\u{1b}"));
    alert.runModal() == NSAlertFirstButtonReturn
}
