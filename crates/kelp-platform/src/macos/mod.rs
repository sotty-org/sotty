//! macOS 实现（objc2 + AppKit）。所有 AppKit 调用都要在主线程上，入口用 `MainThreadMarker` 保证。

mod dialog;
mod dock;
mod fonts;
mod menu;
mod open;
mod popup;
mod terminate;
mod view;
mod window;

pub use dialog::{confirm, confirm_sheet, notice, text_sheet};
pub use dock::{app_is_active, dock_badge, request_attention, set_dock_badge};
pub use fonts::font_families;
pub use open::open_in_text_editor;
pub use popup::pop_up_menu;

pub use menu::MenuBar;
pub use terminate::{handle_terminate_requests, reply_to_terminate, terminate_pending};
pub use view::{ViewContent, discard_marked_text, extend_view, forget_view, set_tooltip};
pub use window::{
    double_click_action, double_click_interval, keep_window_still_on_drag, set_window_background,
    titlebar_metrics, titlebar_mouse_down,
};

/// 关掉 macOS 的自动窗口 tabbing。Kelp 的 tab 是自绘的；系统 tab 打开的话，Window 菜单里会多出
/// "Show Previous Tab"、"Merge All Windows" 这类和自绘 tab 重复的项。要在创建窗口之前调用。
pub fn disable_automatic_window_tabbing() {
    if let Some(mtm) = objc2::MainThreadMarker::new() {
        objc2_app_kit::NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
    }
}
