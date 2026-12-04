//! Sotty 的 GPU 渲染层：从内核快照到屏幕像素。设计见 `docs/design/sotty-render.md`。

pub mod atlas;
pub mod font;
pub mod glyph;
mod gpu;
#[cfg(feature = "gpu-timing")]
pub mod gpu_timing;
mod grid;
mod image;
mod opacity;
#[cfg(target_vendor = "apple")]
mod renderer;
mod sprite;
pub mod theme;
pub mod ui;

#[cfg(target_vendor = "apple")]
pub use font::installed_font_families;
pub use font::{CellMetrics, FontConfig};
pub use glyph::{GlyphConfig, Waker};
pub use gpu::{GpuContext, GpuErrorPolicy};
pub use grid::{FindSpan, PaneStats, PaneView, Preedit, UrlSpan};
pub use image::{ImageConfig, ImageStats};
pub use opacity::quantize_opacity;

/// 改尺寸后保持同步 present 的时长（macOS 的 gpu/layer.rs）：拖动是一串连续的尺寸变化，停下来
/// 以后再切回异步。app 拖窗口边缘期间也按它定时回来看拖动结束了没有（sotty-render.md §5）
pub const RESIZE_SYNC: std::time::Duration = std::time::Duration::from_millis(300);
#[cfg(target_vendor = "apple")]
pub use renderer::{
    DEFAULT_PADDING, Frame, FrameOutcome, Layer, PlatformFonts, RenderConfig, Renderer, Reserve,
    SkipReason,
};
