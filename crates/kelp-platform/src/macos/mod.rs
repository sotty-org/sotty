//! macOS 实现（objc2 + AppKit）。所有 AppKit 调用都要在主线程上，入口用 `MainThreadMarker` 保证。
//! 例外：`clipboard` 只用 NSPasteboard 和 NSBitmapImageRep，不要求主线程（原因见那个模块）。

mod backdrop;
pub(crate) mod clipboard;
mod dialog;
mod dock;
mod inline_field;
mod menu;
mod open;
mod popup;
mod terminate;
mod view;
mod window;

pub use backdrop::{Backdrop, glass_available};
pub use dialog::{Sheet, bring_to_front, confirm_sheet, notice};
pub use dock::{app_is_active, dock_badge, request_attention, set_dock_badge};
pub use inline_field::{InlineEdit, InlineField, InlineFieldFont, inline_text_field};
pub use open::open_in_text_editor;
pub use popup::pop_up_menu;

pub use menu::MenuBar;
pub use terminate::{handle_terminate_requests, reply_to_terminate, terminate_pending};
pub use view::{ViewContent, discard_marked_text, extend_view, forget_view, set_tooltip};
pub use window::{
    DisplayOptionsObserver, close_key_window, current_click_count, double_click_action,
    double_click_interval, in_live_resize, in_native_fullscreen, keep_window_still_on_drag,
    key_window_is_elsewhere, observe_display_options, set_window_background, titlebar_metrics,
    titlebar_mouse_down,
};

/// 关掉 macOS 的自动窗口 tabbing。Kelp 的 tab 是自绘的；系统 tab 打开的话，Window 菜单里会多出
/// "Show Previous Tab"、"Merge All Windows" 这类和自绘 tab 重复的项。要在创建窗口之前调用。
pub fn disable_automatic_window_tabbing() {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
    }
}
