//! kelp-platform：平台原生集成。
//!
//! UI 采用混合模式（`docs/design/kelp-core.md` 末尾）：窗口、菜单栏、右键菜单、确认框、
//! 通知、输入法、无障碍用原生实现，放在这里；tab 栏、侧栏等 chrome 由 kelp-render 自绘。
//! 这里只接收平台无关的描述（比如 [`MenuBarSpec`]），内容由 app 的命令表生成。

mod menu;

pub use menu::{CommandId, KeyEquivalent, MenuBarSpec, MenuItemSpec, MenuRole, MenuSpec};

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::{
    MenuBar, ViewContent, confirm, disable_automatic_window_tabbing, discard_marked_text,
    extend_view, forget_view, notice, set_tooltip,
};
