//! Kelp 的 GPU 渲染层：从内核快照到屏幕像素。设计见 `docs/design/kelp-render.md`。

pub mod atlas;
pub mod font;
pub mod glyph;
mod gpu;
mod grid;
mod image;
mod opacity;
#[cfg(target_os = "macos")]
mod renderer;
mod sprite;
pub mod theme;
pub mod ui;

#[cfg(target_os = "macos")]
pub use font::installed_font_families;
pub use font::{CellMetrics, FontConfig};
pub use glyph::{GlyphConfig, Waker};
pub use gpu::{GpuContext, GpuErrorPolicy};
pub use grid::{PaneStats, PaneView, Preedit};
pub use image::{ImageConfig, ImageStats};
pub use opacity::quantize_opacity;
#[cfg(target_os = "macos")]
pub use renderer::{
    DEFAULT_PADDING, Frame, FrameOutcome, PlatformFonts, RenderConfig, Renderer, SkipReason,
};
