//! kelp-platform：平台原生集成。
//!
//! UI 采用混合模式（`docs/design/kelp-core.md` 末尾）：窗口、菜单栏、右键菜单、确认框、
//! 通知、输入法、无障碍用原生实现，放在这里；tab 栏、侧栏等 chrome 由 kelp-render 自绘。
//! 这里只接收平台无关的描述（比如 [`MenuBarSpec`]），内容由 app 的命令表生成。

mod clipboard;
mod window;

// 菜单 spec 的定义在 kelp-appcore（第 0 阶段第 3 步），这里照旧导出，调用方不用改。
pub use clipboard::{
    ClipboardKinds, ClipboardSnapshot, PngError, clipboard_read_file_urls, clipboard_read_png,
    clipboard_read_text, clipboard_snapshot,
};
pub use kelp_appcore::spec::{
    CommandId, KeyEquivalent, MenuBarSpec, MenuItemSpec, MenuRole, MenuSpec, TextAction,
};
pub use window::{DoubleClickAction, Rect, TitlebarMetrics, parse_double_click_action};

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::{
    Backdrop, DisplayOptionsObserver, InlineEdit, InlineField, InlineFieldFont, MenuBar, Sheet,
    ViewContent, app_is_active, bring_to_front, close_key_window, confirm_sheet,
    current_click_count, disable_automatic_window_tabbing, discard_marked_text, dock_badge,
    double_click_action, double_click_interval, extend_view, forget_view, glass_available,
    handle_terminate_requests, in_live_resize, in_native_fullscreen, inline_text_field,
    keep_window_still_on_drag, key_window_is_elsewhere, notice, observe_display_options,
    open_in_text_editor, pop_up_menu, reply_to_terminate, request_attention, set_dock_badge,
    set_tooltip, set_window_background, terminate_pending, titlebar_metrics, titlebar_mouse_down,
};
