//! Sotty 的应用核心：会话、tab 和 pane、命令、配置、渲染调度，和具体的窗口系统无关。
//!
//! Swift 外壳经 sotty-ffi 建在它上面（`docs/design/macos-shell.md` §2.2）。这里不能依赖 winit 和
//! objc2-app-kit，`tests/deps.rs` 检查依赖图。
//!
//! 第 0 阶段（同一文档 §5）按步骤把 winit 前端 sotty-app 里和 winit 无关的部分搬了进来；sotty-app
//! 2026-10-23 已删。注释里提到 winit 前端的地方是历史，行为以 Swift 外壳为准。

pub mod attention;
#[cfg(unix)]
pub mod bin_dir;
pub mod blink;
pub mod chrome;
pub mod closing;
pub mod commands;
pub mod config;
pub mod config_write;
pub mod context_menu;
pub mod dialog;
pub mod drop_zone;
#[cfg(test)]
pub mod fake_core;
pub mod find;
pub mod frame;
#[cfg(feature = "frame-stats")]
mod frame_bench;
#[cfg(feature = "frame-stats")]
mod frame_stats;
pub mod gpu_loss;
pub mod group_drag;
pub mod groups;
pub mod host;
pub mod input;
pub mod ipc;
pub mod main_queue;
pub mod mouse;
pub mod pane;
pub mod pane_handle;
pub mod pane_tree;
pub mod panes;
pub mod paste;
pub mod paths;
pub mod probe;
pub mod project_root;
pub mod reload;
pub mod remote;
mod remote_chrome;
mod remote_direct;
mod remote_fonts;
pub mod remote_net;
mod remote_publish;
pub mod remote_share;
pub mod remote_store;
pub mod restore;
pub mod sanitize;
pub mod scrollbar;
pub mod session;
pub mod settings;
#[cfg(target_os = "macos")]
pub mod settings_ui;
pub mod setup;
pub mod shell_integration;
pub mod shortcuts;
pub mod sidebar_anim;
pub mod spec;
pub mod split_chrome;
pub mod state_file;
pub mod status;
pub mod tab_position;
pub mod tab_slide;
pub mod tabbar;
pub mod tabdrag;
pub mod tabs;
pub mod term_notice;
#[cfg(test)]
pub mod test_util;
pub mod themes;
pub mod thumbnail;
pub mod update;
pub mod url_detect;
pub mod view_text;
pub mod window;
