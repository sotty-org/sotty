//! macOS 字体后端：CoreText 负责字体发现、回退和光栅化。
//!
//! 为什么不用 cosmic-text + swash：macOS 27 的 PingFang 是 `hvgl` 轮廓，swash 画出来是空白；
//! cosmic-text 的回退又会把汉字混进日文字形和宋体。CoreText 两个问题都没有（见设计文档 §3.6）。

use std::collections::HashMap;
use std::ffi::c_void;
use std::fmt;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail};
use objc2_core_foundation::{
    CFAttributedString, CFDictionary, CFIndex, CFRange, CFRetained, CFString, CFType,
    CGAffineTransform, CGFloat, CGPoint, CGRect, Type,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGGlyph, CGImageAlphaInfo, CGRectIsNull,
    CGTextDrawingMode,
};
use objc2_core_text::{
    CTFont, CTFontOrientation, CTFontSymbolicTraits, CTLine, kCTFontAttributeName,
};
use unicode_script::{Script, UnicodeScript};

use super::{CellMetrics, FontBackend, FontConfig, GlyphKind, RasterOutput, Resolved, Style};

/// 合成斜体的错切：x' = x + tan(12°) * y
const ITALIC_SKEW: CGAffineTransform = CGAffineTransform {
    a: 1.0,
    b: 0.0,
    c: 0.2126,
    d: 1.0,
    tx: 0.0,
    ty: 0.0,
};
/// 彩色字形缩放后占目标框的比例（与 render-proto 一致）
const COLOR_FILL: f64 = 0.96;

/// 一个可以直接光栅化的字体，包含样式合成信息。
#[derive(Clone)]
pub struct Face(pub(super) Arc<FaceInner>);

pub(super) struct FaceInner {
    pub(super) font: CFRetained<CTFont>,
    name: String,
    /// 字体族没有粗体字重时，用描边合成粗体
    synthetic_bold: bool,
    synthetic_italic: bool,
    pub(super) color: bool,
}

// SAFETY: Apple 文档说明 CTFont 不可变，可以被多个操作、队列或线程同时使用
// （Core Text Programming Guide › Overview）。objc2 对所有 toll-free bridged 类型一律不实现
// Send/Sync，这里按文档放开。CTLine 等 layout 对象不在这里，只在单个线程内创建和使用。
unsafe impl Send for FaceInner {}
unsafe impl Sync for FaceInner {}

impl fmt::Debug for Face {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.name)?;
        if self.0.synthetic_bold {
            f.write_str("+bold")?;
        }
        if self.0.synthetic_italic {
            f.write_str("+italic")?;
        }
        Ok(())
    }
}

impl Face {
    pub(super) fn new(
        font: CFRetained<CTFont>,
        synthetic_bold: bool,
        synthetic_italic: bool,
    ) -> Face {
        let name = unsafe { font.post_script_name() }.to_string();
        let color =
            unsafe { font.symbolic_traits() }.contains(CTFontSymbolicTraits::TraitColorGlyphs);
        Face(Arc::new(FaceInner {
            font,
            name,
            synthetic_bold,
            synthetic_italic,
            color,
        }))
    }

    /// 按样式取字体族里的真实字重和斜体，没有就合成
    fn styled(base: &CTFont, style: Style) -> Face {
        let mut font = base.retain();
        let mut synthetic_bold = false;
        let mut synthetic_italic = false;
        if style.bold() {
            let t = CTFontSymbolicTraits::TraitBold;
            match unsafe { font.copy_with_symbolic_traits(0.0, ptr::null(), t, t) } {
                Some(b) => font = b,
                None => synthetic_bold = true,
            }
        }
        if style.italic() {
            let t = CTFontSymbolicTraits::TraitItalic;
            match unsafe { font.copy_with_symbolic_traits(0.0, ptr::null(), t, t) } {
                Some(i) => font = i,
                None => {
                    font = unsafe { font.copy_with_attributes(0.0, &ITALIC_SKEW, None) };
                    synthetic_italic = true;
                }
            }
        }
        Face::new(font, synthetic_bold, synthetic_italic)
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }
}

pub struct CoreTextFonts {
    /// 主字体的四种样式，按 Style::index 排
    primary: [Face; 4],
    metrics: CellMetrics,
    thicken: bool,
    state: Mutex<ResolveState>,
}

struct ResolveState {
    language: Option<CFRetained<CFString>>,
    /// 回退的粗粒度缓存：同一种文字大概率落在同一个字体上，命中后再确认字体真有这些字
    by_script: HashMap<(Bucket, Style), Face>,
}

/// 回退缓存的分组：有具体文字（汉字、假名……）按文字分；emoji、箭头、符号这类 Common 文字
/// 按 128 个码点一段的区块分（审查 #5：之前 Common 不缓存，每个新符号都要调一次 CoreText 回退）
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Bucket {
    Script(Script),
    Block(u32),
}

// SAFETY: CFString 不可变，同样适用上面 CoreText 文档里的线程安全说明；并且只在 Mutex 里访问。
unsafe impl Send for ResolveState {}

impl CoreTextFonts {
    pub fn new(cfg: &FontConfig, scale_factor: f64) -> anyhow::Result<CoreTextFonts> {
        let font_px = cfg.size_pt * scale_factor as f32;
        if !(font_px.is_finite() && font_px > 0.0) {
            bail!("字号无效: {} pt × {scale_factor}", cfg.size_pt);
        }
        let base = unsafe {
            CTFont::with_name(
                &CFString::from_str(&cfg.family),
                font_px as CGFloat,
                ptr::null(),
            )
        };
        let family = unsafe { base.family_name() }.to_string();
        if !family.eq_ignore_ascii_case(&cfg.family) {
            // CoreText 找不到字体时会静默换成别的字体
            log::warn!("没有找到字体 {:?}，CoreText 换成了 {family:?}", cfg.family);
        }
        let primary = [
            Style::REGULAR,
            Style::BOLD,
            Style::ITALIC,
            Style::BOLD_ITALIC,
        ]
        .map(|s| Face::styled(&base, s));
        let metrics = compute_metrics(&base, font_px).context("计算主字体度量")?;
        log::info!(
            "主字体 {} {font_px}px → cell {}x{} baseline {}",
            primary[0].name(),
            metrics.cell_w,
            metrics.cell_h,
            metrics.baseline
        );
        Ok(CoreTextFonts {
            primary,
            metrics,
            thicken: cfg.thicken,
            state: Mutex::new(ResolveState {
                language: cfg.language.as_deref().map(CFString::from_str),
                by_script: HashMap::new(),
            }),
        })
    }
}

impl FontBackend for CoreTextFonts {
    type Face = Face;

    fn metrics(&self) -> CellMetrics {
        self.metrics
    }

    fn resolve(&self, text: &str, style: Style) -> Resolved<Face> {
        let primary = &self.primary[style.index()];
        if has_glyphs(&primary.0.font, text) {
            return resolved(primary.clone());
        }
        let bucket = text
            .chars()
            .map(|c| c.script())
            .find(|s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown))
            .map(Bucket::Script)
            .or_else(|| text.chars().next().map(|c| Bucket::Block(c as u32 >> 7)));
        let language = {
            let st = self.state.lock().unwrap();
            if let Some(b) = bucket
                && let Some(face) = st.by_script.get(&(b, style))
                && has_glyphs(&face.0.font, text)
            {
                return resolved(face.clone());
            }
            st.language.clone()
        };
        // 用常规样式的主字体做回退，让 cascade 按常规字重选，再按样式取字重或合成
        let s = CFString::from_str(text);
        let range = CFRange {
            location: 0,
            length: utf16_len(text) as CFIndex,
        };
        // CoreText 回退可能要 1 ms，期间不持锁，worker 之间不互相排队
        let fallback = unsafe {
            self.primary[0]
                .0
                .font
                .for_string_with_language(&s, range, language.as_deref())
        };
        let face = Face::styled(&fallback, style);
        if let Some(b) = bucket {
            self.state
                .lock()
                .unwrap()
                .by_script
                .insert((b, style), face.clone());
        }
        resolved(face)
    }

    fn rasterize(&self, text: &str, resolved: &Resolved<Face>, span: u8) -> RasterOutput {
        let face = &resolved.face.0;
        let span_px = self.metrics.cell_w as f64 * span.max(1) as f64;
        match resolved.kind {
            GlyphKind::Mask => self.raster_mask(face, text, span_px),
            GlyphKind::Color => self.raster_color(face, text, span_px),
        }
    }
}

fn resolved(face: Face) -> Resolved<Face> {
    let kind = if face.0.color {
        GlyphKind::Color
    } else {
        GlyphKind::Mask
    };
    Resolved { face, kind }
}

impl CoreTextFonts {
    fn raster_mask(&self, face: &FaceInner, text: &str, span_px: f64) -> RasterOutput {
        let Some(shape) = Shape::new(&face.font, text) else {
            return RasterOutput::default();
        };
        let stroke = if face.synthetic_bold {
            (self.metrics.font_px as f64 / 24.0).max(1.0)
        } else {
            0.0
        };
        let Some(bx) = PixelBox::around(shape.bounds(&face.font), 1.0 + stroke) else {
            return RasterOutput::default();
        };
        let mut pixels = vec![0u8; bx.w * bx.h];
        let info = CGImageAlphaInfo::Only.0;
        let Some(ctx) = (unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr() as *mut c_void,
                bx.w,
                bx.h,
                8,
                bx.w,
                None,
                info,
            )
        }) else {
            log::warn!("CGBitmapContextCreate 失败: {}x{}", bx.w, bx.h);
            return RasterOutput::default();
        };
        CGContext::set_should_antialias(Some(&ctx), true);
        CGContext::set_allows_font_smoothing(Some(&ctx), self.thicken);
        CGContext::set_should_smooth_fonts(Some(&ctx), self.thicken);
        CGContext::set_gray_fill_color(Some(&ctx), 1.0, 1.0);
        if face.synthetic_bold {
            CGContext::set_text_drawing_mode(Some(&ctx), CGTextDrawingMode::FillStroke);
            CGContext::set_line_width(Some(&ctx), stroke);
        }
        shape.draw(
            &face.font,
            &ctx,
            CGPoint {
                x: -bx.x0,
                y: -bx.y0,
            },
        );
        drop(ctx);
        // 回退字体的 advance 与格宽不一致时（例如 CJK 字体 1em < 2 格）水平居中
        let advance = shape.advance(&face.font);
        let pen_x = if (advance - span_px).abs() > 0.5 {
            ((span_px - advance) / 2.0).round()
        } else {
            0.0
        };
        RasterOutput {
            kind: Some(GlyphKind::Mask),
            width: bx.w as u16,
            height: bx.h as u16,
            offset: [
                (pen_x + bx.x0) as i16,
                (self.metrics.baseline as f64 - bx.y1) as i16,
            ],
            pixels,
        }
    }

    fn raster_color(&self, face: &FaceInner, text: &str, span_px: f64) -> RasterOutput {
        let Some(shape) = Shape::new(&face.font, text) else {
            return RasterOutput::default();
        };
        let b = shape.bounds(&face.font);
        if CGRectIsNull(b) || b.size.width <= 0.0 || b.size.height <= 0.0 {
            return RasterOutput::default();
        }
        // 直接按目标尺寸光栅化：等比缩放到 span 格 × 1 行
        let cell_h = self.metrics.cell_h as f64;
        let k = (span_px / b.size.width).min(cell_h / b.size.height) * COLOR_FILL;
        let size = unsafe { face.font.size() } * k;
        let font = unsafe { face.font.copy_with_attributes(size, ptr::null(), None) };
        let Some(shape) = Shape::new(&font, text) else {
            return RasterOutput::default();
        };
        let Some(bx) = PixelBox::around(shape.bounds(&font), 1.0) else {
            return RasterOutput::default();
        };
        let mut pixels = vec![0u8; bx.w * bx.h * 4];
        let space = CGColorSpace::new_device_rgb();
        // PremultipliedLast + 默认字节序 = 内存里依次是 R G B A，已预乘
        let info = CGImageAlphaInfo::PremultipliedLast.0;
        let Some(ctx) = (unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr() as *mut c_void,
                bx.w,
                bx.h,
                8,
                bx.w * 4,
                space.as_deref(),
                info,
            )
        }) else {
            log::warn!("CGBitmapContextCreate(RGBA) 失败: {}x{}", bx.w, bx.h);
            return RasterOutput::default();
        };
        CGContext::set_should_antialias(Some(&ctx), true);
        shape.draw(
            &font,
            &ctx,
            CGPoint {
                x: -bx.x0,
                y: -bx.y0,
            },
        );
        drop(ctx);
        RasterOutput {
            kind: Some(GlyphKind::Color),
            width: bx.w as u16,
            height: bx.h as u16,
            offset: [
                ((span_px - bx.w as f64) / 2.0).round() as i16,
                ((cell_h - bx.h as f64) / 2.0).round() as i16,
            ],
            pixels,
        }
    }
}

/// 单字形走 CTFontDrawGlyphs；多码点 cluster（组合字符、ZWJ、VS16）交给 CTLine 排版。
enum Shape {
    Glyph(CGGlyph),
    Line(CFRetained<CTLine>),
}

impl Shape {
    fn new(font: &CTFont, text: &str) -> Option<Shape> {
        let mut chars: Vec<u16> = text.encode_utf16().collect();
        if chars.is_empty() {
            return None;
        }
        if text.chars().nth(1).is_none() {
            let mut glyphs = [0 as CGGlyph; 2];
            let ok = unsafe {
                font.glyphs_for_characters(
                    NonNull::new(chars.as_mut_ptr())?,
                    NonNull::new(glyphs.as_mut_ptr())?,
                    chars.len() as CFIndex,
                )
            };
            if ok {
                return Some(Shape::Glyph(glyphs[0]));
            }
        }
        let s = CFString::from_str(text);
        let key: &CFString = unsafe { kCTFontAttributeName };
        let attrs = CFDictionary::<CFString, CFType>::from_slices(&[key], &[font.as_ref()]);
        let attributed = unsafe { CFAttributedString::new(None, Some(&s), Some(attrs.as_ref())) }?;
        Some(Shape::Line(unsafe {
            CTLine::with_attributed_string(&attributed)
        }))
    }

    /// 字形图像的包围盒，坐标系原点在笔位置、y 向上
    fn bounds(&self, font: &CTFont) -> CGRect {
        match self {
            Shape::Glyph(g) => unsafe {
                font.bounding_rects_for_glyphs(
                    CTFontOrientation::Horizontal,
                    NonNull::from(g),
                    ptr::null_mut(),
                    1,
                )
            },
            Shape::Line(line) => unsafe { line.image_bounds(None) },
        }
    }

    fn advance(&self, font: &CTFont) -> f64 {
        match self {
            Shape::Glyph(g) => unsafe {
                font.advances_for_glyphs(
                    CTFontOrientation::Horizontal,
                    NonNull::from(g),
                    ptr::null_mut(),
                    1,
                )
            },
            Shape::Line(line) => unsafe {
                line.typographic_bounds(ptr::null_mut(), ptr::null_mut(), ptr::null_mut())
            },
        }
    }

    fn draw(&self, font: &CTFont, ctx: &CGContext, origin: CGPoint) {
        match self {
            Shape::Glyph(g) => unsafe {
                font.draw_glyphs(NonNull::from(g), NonNull::from(&origin), 1, ctx)
            },
            Shape::Line(line) => {
                CGContext::set_text_position(Some(ctx), origin.x, origin.y);
                unsafe { line.draw(ctx) };
            }
        }
    }
}

/// 把包围盒向外扩 pad 并对齐到整数像素。y 向上：y0 是底边，y1 是顶边。
pub(super) struct PixelBox {
    pub(super) x0: f64,
    pub(super) y0: f64,
    pub(super) y1: f64,
    pub(super) w: usize,
    pub(super) h: usize,
}

impl PixelBox {
    pub(super) fn around(b: CGRect, pad: f64) -> Option<PixelBox> {
        if CGRectIsNull(b) || b.size.width <= 0.0 || b.size.height <= 0.0 {
            return None;
        }
        let x0 = (b.origin.x - pad).floor();
        let y0 = (b.origin.y - pad).floor();
        let x1 = (b.origin.x + b.size.width + pad).ceil();
        let y1 = (b.origin.y + b.size.height + pad).ceil();
        Some(PixelBox {
            x0,
            y0,
            y1,
            w: (x1 - x0) as usize,
            h: (y1 - y0) as usize,
        })
    }
}

pub(super) fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// 字体是否能直接画出 text 里的每个码点
fn has_glyphs(font: &CTFont, text: &str) -> bool {
    let mut chars: Vec<u16> = text.encode_utf16().collect();
    let mut glyphs = vec![0 as CGGlyph; chars.len()];
    let (Some(c), Some(g)) = (
        NonNull::new(chars.as_mut_ptr()),
        NonNull::new(glyphs.as_mut_ptr()),
    ) else {
        return false;
    };
    unsafe { font.glyphs_for_characters(c, g, chars.len() as CFIndex) }
}

fn compute_metrics(font: &CTFont, font_px: f32) -> anyhow::Result<CellMetrics> {
    let Some(Shape::Glyph(m)) = Shape::new(font, "M") else {
        bail!("主字体没有 'M'")
    };
    let advance = unsafe {
        font.advances_for_glyphs(
            CTFontOrientation::Horizontal,
            NonNull::from(&m),
            ptr::null_mut(),
            1,
        )
    };
    unsafe {
        Ok(CellMetrics::from_font(
            font_px,
            advance,
            font.ascent(),
            font.descent(),
            font.leading(),
            // CoreText 的下划线位置是相对基线的 y（向上为正），下划线在基线下方所以是负数
            -font.underline_position(),
            font.underline_thickness(),
            font.x_height(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts(thicken: bool) -> CoreTextFonts {
        let cfg = FontConfig {
            family: "Menlo".into(),
            size_pt: 14.0,
            language: Some("zh-Hans".into()),
            thicken,
        };
        CoreTextFonts::new(&cfg, 2.0).unwrap()
    }

    fn raster(
        f: &CoreTextFonts,
        text: &str,
        style: Style,
        span: u8,
    ) -> (Resolved<Face>, RasterOutput) {
        let r = f.resolve(text, style);
        let out = f.rasterize(text, &r, span);
        (r, out)
    }

    fn coverage(out: &RasterOutput) -> u64 {
        out.pixels.iter().map(|&p| p as u64).sum()
    }

    #[test]
    fn menlo_metrics_match_prototype() {
        // render-proto 截图：Menlo 14pt @2x 得到 cell 17x33
        let m = fonts(false).metrics();
        assert_eq!((m.cell_w, m.cell_h), (17, 33));
        assert!(m.baseline > 0 && m.baseline < m.cell_h);
        assert!(
            m.underline_pos >= m.baseline && m.underline_pos + m.underline_thickness <= m.cell_h
        );
    }

    #[test]
    fn ascii_uses_primary_and_fits_cell() {
        let f = fonts(false);
        let m = f.metrics();
        let (r, out) = raster(&f, "g", Style::REGULAR, 1);
        assert_eq!(r.face.name(), "Menlo-Regular");
        assert_eq!(out.kind, Some(GlyphKind::Mask));
        assert!(!out.is_empty());
        // 下伸部分低于基线，但不超出 cell 底边太多
        assert!(out.offset[1] + out.height as i16 > m.baseline as i16);
        assert!(out.offset[1] + out.height as i16 <= m.cell_h as i16 + 2);
    }

    #[test]
    fn space_is_empty() {
        let f = fonts(false);
        assert!(raster(&f, " ", Style::REGULAR, 1).1.is_empty());
    }

    #[test]
    fn han_falls_back_to_pingfang_and_is_not_blank() {
        let f = fonts(false);
        let m = f.metrics();
        let (r, out) = raster(&f, "中", Style::REGULAR, 2);
        assert_eq!(r.face.name(), "PingFangSC-Regular");
        assert!(coverage(&out) > 10_000, "PingFang 画出来是空白");
        // 在两格内大致居中
        let left = out.offset[0] as i32;
        let right = 2 * m.cell_w as i32 - (left + out.width as i32);
        assert!((left - right).abs() <= 2, "left {left} right {right}");
    }

    #[test]
    fn han_bold_uses_real_weight_and_italic_is_synthetic() {
        let f = fonts(false);
        assert_eq!(
            f.resolve("中", Style::BOLD).face.name(),
            "PingFangSC-Semibold"
        );
        let it = f.resolve("中", Style::ITALIC).face;
        assert!(it.0.synthetic_italic, "PingFang 没有斜体，应当合成: {it:?}");
        let (_, regular) = raster(&f, "中", Style::REGULAR, 2);
        let (_, italic) = raster(&f, "中", Style::ITALIC, 2);
        assert!(italic.width > regular.width, "错切后应当更宽");
    }

    #[test]
    fn script_cache_is_reused() {
        let f = fonts(false);
        let a = f.resolve("中", Style::REGULAR).face;
        let b = f.resolve("文", Style::REGULAR).face;
        assert!(Arc::ptr_eq(&a.0, &b.0));
    }

    #[test]
    fn zwj_emoji_is_one_color_bitmap_within_two_cells() {
        let f = fonts(false);
        let m = f.metrics();
        let (r, out) = raster(&f, "👨\u{200d}👩\u{200d}👧", Style::REGULAR, 2);
        assert_eq!(r.kind, GlyphKind::Color);
        assert_eq!(out.kind, Some(GlyphKind::Color));
        assert!(
            out.width as u32 <= 2 * m.cell_w as u32 + 2 && out.height <= m.cell_h + 2,
            "{}x{}",
            out.width,
            out.height
        );
        // 一家三口要占满大部分宽度；如果被拆成三个字形分别画，会是一个人那么窄或者超出
        assert!(out.width as u32 >= m.cell_w as u32, "宽度 {}", out.width);
    }

    #[test]
    fn combining_mark_is_drawn_in_one_bitmap() {
        let f = fonts(false);
        let (_, plain) = raster(&f, "e", Style::REGULAR, 1);
        let (_, accent) = raster(&f, "e\u{301}", Style::REGULAR, 1);
        assert!(accent.height > plain.height);
        assert!(coverage(&accent) > coverage(&plain));
    }

    #[test]
    fn synthetic_bold_adds_coverage() {
        // Menlo 有粗体，所以造一个只有常规字重的情况：Apple Braille
        let f = fonts(false);
        let (r, bold) = raster(&f, "⣿", Style::BOLD, 1);
        let (_, regular) = raster(&f, "⣿", Style::REGULAR, 1);
        if r.face.0.synthetic_bold {
            assert!(coverage(&bold) > coverage(&regular));
        }
    }

    #[test]
    fn thicken_adds_coverage() {
        let (_, thin) = raster(&fonts(false), "M", Style::REGULAR, 1);
        let (_, thick) = raster(&fonts(true), "M", Style::REGULAR, 1);
        assert!(coverage(&thick) > coverage(&thin) * 11 / 10);
    }

    #[test]
    fn concurrent_rasterize_matches_single_thread() {
        let f = Arc::new(fonts(false));
        let texts: Vec<String> = (0x4E00u32..0x4E00 + 400)
            .filter_map(char::from_u32)
            .map(String::from)
            .collect();
        let resolved: Vec<_> = texts.iter().map(|t| f.resolve(t, Style::REGULAR)).collect();
        let expected: Vec<Vec<u8>> = texts
            .iter()
            .zip(&resolved)
            .map(|(t, r)| f.rasterize(t, r, 2).pixels)
            .collect();
        let jobs = Arc::new((texts, resolved));
        let handles: Vec<_> = (0..4)
            .map(|k| {
                let (f, jobs) = (f.clone(), jobs.clone());
                std::thread::spawn(move || {
                    let (texts, resolved) = &*jobs;
                    (k..texts.len())
                        .step_by(4)
                        .map(|i| (i, f.rasterize(&texts[i], &resolved[i], 2).pixels))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for h in handles {
            for (i, px) in h.join().unwrap() {
                assert_eq!(px, expected[i], "第 {i} 个字不一致");
            }
        }
    }
}
