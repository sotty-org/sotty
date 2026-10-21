//! kelp-render 的集成测试合成一个二进制：每个二进制第一次启动要 0.1–0.35 s（测试审计）。
//! `idle.rs` 按整个进程算 CPU，`surface_view.rs` 要在主线程跑（harness = false），这两个单独留在
//! `tests/`。

mod cell_height;
mod contrast;
mod cursor_blink;
mod golden;
mod gpu_errors;
mod image;
mod image_vt;
mod nerd_icons;
mod offscreen;
mod resize;
mod review;
mod scale;
mod scroll;
mod splits;
mod surface_layer;
mod text_blink;
mod theme;
mod transparent;
mod ui;
