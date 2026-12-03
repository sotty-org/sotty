//! 字体后端：字体发现、回退、光栅化。只产出 CPU 位图，不碰 GPU。
//!
//! 约定：一个 grapheme cluster 光栅化成一张位图（组合字符、ZWJ emoji 都在后端里排好），
//! 渲染端只看到"一格（或两格）一个字形"。设计见 `docs/design/sotty-render.md` §2–§3。

pub(crate) mod constraint;
mod metrics;

#[cfg(target_vendor = "apple")]
pub mod coretext;
#[cfg(target_vendor = "apple")]
pub mod ui_text;

#[cfg(target_vendor = "apple")]
pub use coretext::installed_families as installed_font_families;
#[cfg(target_vendor = "apple")]
pub use coretext::{TerminalFontFile, terminal_font_files};
pub use metrics::CellMetrics;

/// 字体配置。字号用 pt，乘以 scale factor 得到物理像素。
#[derive(Clone, Debug, PartialEq)]
pub struct FontConfig {
    /// 主字体的族名（或 PostScript 名）。找不到时改用 Menlo，见 `Renderer::missing_fonts`。
    pub family: String,
    pub size_pt: f32,
    /// 行高倍数（`[font] cell_height`），乘在字体的自然行高上，0.8–2.0，默认 1.0
    pub cell_height: f32,
    /// 主字体缺字时按顺序试的字体，都没有再交给系统回退（私用区码点除外，见 coretext.rs）。
    /// 装不上的跳过，同样记进 `Renderer::missing_fonts`。
    pub fallback: Vec<String>,
    /// 回退时用来区分汉字统一码字形的语言，例如 `zh-Hans`。None 时用系统首选语言。
    pub language: Option<String>,
    /// 打开 CoreText 的 font smoothing（笔画加粗）。
    pub thicken: bool,
}

impl Default for FontConfig {
    fn default() -> Self {
        FontConfig {
            family: "Menlo".into(),
            size_pt: 13.0,
            cell_height: 1.0,
            fallback: Vec::new(),
            language: None,
            thicken: false,
        }
    }
}

/// 字形样式：只有影响选字和光栅化的位。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Style(u8);

impl Style {
    pub const REGULAR: Style = Style(0);
    pub const BOLD: Style = Style(1);
    pub const ITALIC: Style = Style(2);
    pub const BOLD_ITALIC: Style = Style(3);

    pub fn new(bold: bool, italic: bool) -> Style {
        Style(bold as u8 | (italic as u8) << 1)
    }
    pub fn bold(self) -> bool {
        self.0 & 1 != 0
    }
    pub fn italic(self) -> bool {
        self.0 & 2 != 0
    }
    /// 0..4，给 ASCII 快速路径做数组下标
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GlyphKind {
    /// R8 coverage
    Mask,
    /// RGBA8，已预乘 alpha
    Color,
}

/// 选字结果。Face 由后端定义，必须能跨线程交给 worker 光栅化。
#[derive(Clone, Debug)]
pub struct Resolved<F> {
    pub face: F,
    pub kind: GlyphKind,
}

/// 光栅化结果。offset 是位图左上角相对 cell 左上角的位置（物理像素），已经包含居中。
#[derive(Clone, Debug, Default)]
pub struct RasterOutput {
    pub kind: Option<GlyphKind>,
    pub width: u16,
    pub height: u16,
    pub offset: [i16; 2],
    pub pixels: Vec<u8>,
}

impl RasterOutput {
    /// 没有可见像素（空格等）
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// 字体后端。一个实例对应一组 (字体配置, scale factor)；字号或 scale 变化时新建一个。
/// `resolve` 在渲染线程调用；`rasterize` 会在 worker 线程并发调用。
pub trait FontBackend: Send + Sync + 'static {
    type Face: Clone + Send + Sync + std::fmt::Debug;

    fn metrics(&self) -> CellMetrics;
    /// 为一个 cluster 选字体（含回退和样式合成）。结果由调用方缓存。
    fn resolve(&self, text: &str, style: Style) -> Resolved<Self::Face>;
    /// 把 cluster 光栅化成位图。span 是它占的格数（1 或 2）。
    fn rasterize(&self, text: &str, resolved: &Resolved<Self::Face>, span: u8) -> RasterOutput;
}

/// Unicode 私用区（Nerd Font 图标、powerline 符号都在这里）
pub(crate) fn is_private_use(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFF)
}
