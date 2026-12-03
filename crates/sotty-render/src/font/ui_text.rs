//! UI 文字（tab 栏、侧栏）：比例字体，用 CoreText `CTLine` 排版和回退，按字形光栅化。
//! 和网格文字不同，这里一个 cluster 可能对应多个字形，位置由 CoreText 给出。设计见 §7.4。

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::{Arc, Mutex};

use objc2_core_foundation::{
    CFArray, CFAttributedString, CFDictionary, CFIndex, CFNumber, CFRange, CFRetained, CFString,
    CFType, CGFloat, CGPoint,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGGlyph, CGImageAlphaInfo,
};
use objc2_core_text::{
    CTFont, CTFontDescriptor, CTFontOrientation, CTFontUIFontType, CTLine, CTLineTruncationType,
    CTRun, kCTFontAttributeName, kCTFontCascadeListAttribute, kCTFontOpticalSizeAttribute,
    kCTFontTraitsAttribute, kCTFontWeightTrait,
};

use super::coretext::{DEFAULT_FAMILY, Face, FaceInner, MAX_FALLBACK, PixelBox, load_font};
use super::{GlyphKind, RasterOutput};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UiFont {
    /// 系统 UI 字体（SF）
    System,
    /// 网格用的等宽字体
    Mono,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Weight {
    #[default]
    Regular,
    Medium,
    Semibold,
    Bold,
}

impl Weight {
    /// CoreText 的字重 trait 值，与 NSFontWeight 一致
    fn trait_value(self) -> CGFloat {
        match self {
            Weight::Regular => 0.0,
            Weight::Medium => 0.23,
            Weight::Semibold => 0.3,
            Weight::Bold => 0.4,
        }
    }
}

/// 排好的一个字形：`x` 是相对行首的笔位置，`y` 是相对基线的偏移（向上为正），单位与排版字号一致
#[derive(Clone, Copy, Debug)]
pub struct PlacedGlyph {
    pub face: u32,
    pub glyph: u16,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, Default)]
pub struct LineLayout {
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub truncated: bool,
    pub glyphs: Vec<PlacedGlyph>,
}

/// 字体 id 表：回退可能落到任意字体，按 PostScript 名和字号给每个字体一个稳定编号，字形缓存用它做键
#[derive(Default)]
struct Faces {
    ids: HashMap<(String, u32), u32>,
    faces: Vec<Face>,
}

pub struct UiTextSystem {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    mono_family: String,
    /// 和网格同一份回退列表，作为 cascade list 放在系统 cascade 前面
    fallback: Vec<String>,
    base: HashMap<(UiFont, Weight, u32, u32), Face>,
    faces: Faces,
}

impl UiTextSystem {
    pub fn new(mono_family: &str, fallback: &[String]) -> Arc<UiTextSystem> {
        Arc::new(UiTextSystem {
            state: Mutex::new(State {
                mono_family: mono_family.to_owned(),
                fallback: fallback.to_vec(),
                ..Default::default()
            }),
        })
    }

    /// 换字体配置（`Renderer::set_font`）。已经交出去的 `TextMeasurer` 共用这个对象，跟着生效。
    /// 只清基础字体的缓存；字体 id 表保留，已经排好的字形 id 仍然有效
    pub fn set_fonts(&self, mono_family: &str, fallback: &[String]) {
        let mut st = self.state.lock().unwrap();
        if st.mono_family != mono_family || st.fallback != fallback {
            st.mono_family = mono_family.to_owned();
            st.fallback = fallback.to_vec();
            st.base.clear();
        }
    }

    /// 回退列表放在系统默认 cascade 前面。CTLine 按这个顺序给主字体缺的字找字体
    fn with_cascade(
        fallback: &[String],
        font: CFRetained<CTFont>,
        size: f32,
    ) -> CFRetained<CTFont> {
        let mut list: Vec<CFRetained<CTFontDescriptor>> = fallback
            .iter()
            .take(MAX_FALLBACK)
            .filter_map(|name| load_font(name, size as CGFloat))
            .map(|f| unsafe { f.font_descriptor() })
            .collect();
        if list.is_empty() {
            return font;
        }
        if let Some(sys) = unsafe { font.default_cascade_list_for_languages(None) } {
            let sys: &CFArray<CTFontDescriptor> = unsafe { sys.cast_unchecked() };
            list.extend((0..sys.len()).filter_map(|i| sys.get(i)));
        }
        let cascade = CFArray::from_retained_objects(&list);
        let key: &CFString = unsafe { kCTFontCascadeListAttribute };
        let attrs = CFDictionary::<CFString, CFType>::from_slices(&[key], &[cascade.as_ref()]);
        let desc = unsafe { CTFontDescriptor::with_attributes(attrs.as_ref()) };
        unsafe { font.copy_with_attributes(0.0, ptr::null(), Some(&desc)) }
    }

    /// `size` 是排版用的字号（像素），`pt` 是它在屏幕上的字号：系统字体按 `pt` 选光学尺寸和字距。
    /// 不指定的话 2x 屏上 11 pt 的字按 22 pt 排，字距是大字号的，每个字都偏窄。
    fn base_font(
        &self,
        st: &mut State,
        font: UiFont,
        weight: Weight,
        size: f32,
        pt: f32,
    ) -> CFRetained<CTFont> {
        let key = (font, weight, size.to_bits(), pt.to_bits());
        if let Some(f) = st.base.get(&key) {
            return f.0.font.clone();
        }
        let base = match font {
            UiFont::System => unsafe {
                CTFont::new_ui_font_for_language(CTFontUIFontType::System, size as CGFloat, None)
            }
            .map(|f| {
                let opsz = CFNumber::new_cgfloat(pt as CGFloat);
                let key: &CFString = unsafe { kCTFontOpticalSizeAttribute };
                let attrs = CFDictionary::<CFString, CFType>::from_slices(&[key], &[opsz.as_ref()]);
                let desc = unsafe { CTFontDescriptor::with_attributes(attrs.as_ref()) };
                unsafe { f.copy_with_attributes(0.0, ptr::null(), Some(&desc)) }
            })
            .unwrap_or_else(|| unsafe {
                CTFont::with_name(
                    &CFString::from_str("Helvetica"),
                    size as CGFloat,
                    ptr::null(),
                )
            }),
            UiFont::Mono => load_font(&st.mono_family, size as CGFloat)
                .or_else(|| load_font(DEFAULT_FAMILY, size as CGFloat))
                .expect("没有找到 Menlo"),
        };
        let base = Self::with_cascade(&st.fallback, base, size);
        let font = if weight == Weight::Regular {
            base
        } else {
            let w = CFNumber::new_cgfloat(weight.trait_value());
            let wkey: &CFString = unsafe { kCTFontWeightTrait };
            let traits = CFDictionary::<CFString, CFNumber>::from_slices(&[wkey], &[&w]);
            let tkey: &CFString = unsafe { kCTFontTraitsAttribute };
            let attrs = CFDictionary::<CFString, CFType>::from_slices(&[tkey], &[traits.as_ref()]);
            let desc = unsafe { CTFontDescriptor::with_attributes(attrs.as_ref()) };
            unsafe { base.copy_with_attributes(0.0, ptr::null(), Some(&desc)) }
        };
        st.base.insert(key, Face::new(font.clone(), false, false));
        font
    }

    /// 排一行文字，字号 `size` 像素、屏幕上是 `pt`（[`Self::base_font`]）。`max_width` 超出时按
    /// `ellipsis` 截断加 "…"，否则只标记 truncated、由调用方裁剪。`with_glyphs = false` 时只测量。
    #[allow(clippy::too_many_arguments)]
    pub fn layout(
        &self,
        text: &str,
        font: UiFont,
        weight: Weight,
        size: f32,
        pt: f32,
        max_width: Option<f32>,
        ellipsis: bool,
        with_glyphs: bool,
    ) -> LineLayout {
        let mut st = self.state.lock().unwrap();
        let base = self.base_font(&mut st, font, weight, size, pt);
        let make_line = |s: &str| {
            let s = CFString::from_str(s);
            let key: &CFString = unsafe { kCTFontAttributeName };
            let attrs = CFDictionary::<CFString, CFType>::from_slices(&[key], &[base.as_ref()]);
            let attributed =
                unsafe { CFAttributedString::new(None, Some(&s), Some(attrs.as_ref())) }
                    .expect("CFAttributedString");
            unsafe { CTLine::with_attributed_string(&attributed) }
        };
        let mut line = make_line(text);
        let mut out = LineLayout::default();
        let mut width =
            unsafe { line.typographic_bounds(ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) }
                as f32;
        if let Some(max) = max_width
            && width > max + 0.01
        {
            out.truncated = true;
            if ellipsis {
                let token = make_line("…");
                if let Some(t) = unsafe {
                    line.truncated_line(max as f64, CTLineTruncationType::End, Some(&token))
                } {
                    line = t;
                }
                width = unsafe {
                    line.typographic_bounds(ptr::null_mut(), ptr::null_mut(), ptr::null_mut())
                } as f32;
            } else {
                width = max;
            }
        }
        let (mut ascent, mut descent): (CGFloat, CGFloat) = (0.0, 0.0);
        unsafe { line.typographic_bounds(&mut ascent, &mut descent, ptr::null_mut()) };
        out.width = width;
        out.ascent = ascent as f32;
        out.descent = descent as f32;
        if !with_glyphs {
            return out;
        }
        let runs = unsafe { line.glyph_runs() };
        let runs: &objc2_core_foundation::CFArray<CTRun> = unsafe { runs.cast_unchecked() };
        for i in 0..runs.len() {
            let Some(run) = runs.get(i) else { continue };
            let n = unsafe { run.glyph_count() } as usize;
            if n == 0 {
                continue;
            }
            let attrs = unsafe { run.attributes() };
            let attrs: &CFDictionary<CFString, CTFont> = unsafe { attrs.cast_unchecked() };
            let key: &CFString = unsafe { kCTFontAttributeName };
            let run_font = attrs.get(key).unwrap_or_else(|| base.clone());
            let face = intern(&mut st.faces, run_font);
            let mut glyphs = vec![0 as CGGlyph; n];
            let mut positions = vec![CGPoint { x: 0.0, y: 0.0 }; n];
            let all = CFRange {
                location: 0,
                length: n as CFIndex,
            };
            unsafe {
                run.glyphs(all, NonNull::new(glyphs.as_mut_ptr()).unwrap());
                run.positions(all, NonNull::new(positions.as_mut_ptr()).unwrap());
            }
            for (g, p) in glyphs.into_iter().zip(positions) {
                out.glyphs.push(PlacedGlyph {
                    face,
                    glyph: g,
                    x: p.x as f32,
                    y: p.y as f32,
                });
            }
        }
        out
    }

    /// 光栅化一个字形。`frac_x` 是笔位置的小数部分（亚像素定位）。offset 是位图左上角相对
    /// "笔位置取整、基线"的位置，y 向下。
    pub fn rasterize(&self, face: u32, glyph: u16, frac_x: f32) -> RasterOutput {
        let face = {
            let st = self.state.lock().unwrap();
            st.faces.faces[face as usize].clone()
        };
        raster_glyph(&face.0, glyph, frac_x as f64)
    }
}

fn intern(faces: &mut Faces, font: CFRetained<CTFont>) -> u32 {
    let name = unsafe { font.post_script_name() }.to_string();
    let size = (unsafe { font.size() } as f32).to_bits();
    if let Some(&id) = faces.ids.get(&(name.clone(), size)) {
        return id;
    }
    let id = faces.faces.len() as u32;
    faces.faces.push(Face::new(font, false, false));
    faces.ids.insert((name, size), id);
    id
}

fn raster_glyph(face: &FaceInner, glyph: CGGlyph, frac_x: f64) -> RasterOutput {
    let font = &face.font;
    let g = glyph;
    let b = unsafe {
        font.bounding_rects_for_glyphs(
            CTFontOrientation::Horizontal,
            NonNull::from(&g),
            ptr::null_mut(),
            1,
        )
    };
    let mut b = b;
    b.origin.x += frac_x;
    let Some(bx) = PixelBox::around(b, 1.0) else {
        return RasterOutput::default();
    };
    let (bpp, space, info) = if face.color {
        (
            4,
            CGColorSpace::new_device_rgb(),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    } else {
        (1, None, CGImageAlphaInfo::Only.0)
    };
    let mut pixels = vec![0u8; bx.w * bx.h * bpp];
    let Some(ctx) = (unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr() as *mut c_void,
            bx.w,
            bx.h,
            8,
            bx.w * bpp,
            space.as_deref(),
            info,
        )
    }) else {
        return RasterOutput::default();
    };
    CGContext::set_should_antialias(Some(&ctx), true);
    CGContext::set_gray_fill_color(Some(&ctx), 1.0, 1.0);
    let origin = CGPoint {
        x: frac_x - bx.x0,
        y: -bx.y0,
    };
    unsafe { font.draw_glyphs(NonNull::from(&g), NonNull::from(&origin), 1, &ctx) };
    drop(ctx);

    RasterOutput {
        kind: Some(if face.color {
            GlyphKind::Color
        } else {
            GlyphKind::Mask
        }),
        width: bx.w as u16,
        height: bx.h as u16,
        offset: [bx.x0 as i16, -bx.y1 as i16],
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sys() -> Arc<UiTextSystem> {
        UiTextSystem::new("Menlo", &[])
    }

    fn faces_of(t: &UiTextSystem, text: &str) -> Vec<String> {
        let l = t.layout(
            text,
            UiFont::System,
            Weight::Regular,
            24.0,
            24.0,
            None,
            true,
            true,
        );
        let st = t.state.lock().unwrap();
        l.glyphs
            .iter()
            .map(|g| st.faces.faces[g.face as usize].name().to_owned())
            .collect()
    }

    #[test]
    fn fallback_list_comes_before_system_cascade() {
        let t = UiTextSystem::new("Menlo", &["Hiragino Sans".to_owned()]);
        let faces = faces_of(&t, "a中😀");
        assert!(faces[1].starts_with("HiraginoSans"), "{faces:?}");
        // 系统 cascade 仍然接在后面
        assert!(faces[2].contains("AppleColorEmoji"), "{faces:?}");
        // 不配置时系统选的是别的字体（PingFang），说明上面是回退列表起的作用
        let default = &faces_of(&sys(), "中")[0];
        assert!(!default.starts_with("HiraginoSans"), "{default}");
    }

    #[test]
    fn measures_and_truncates() {
        let t = sys();
        let full = t.layout(
            "zsh — ~/项目/sotty",
            UiFont::System,
            Weight::Regular,
            12.0,
            12.0,
            None,
            true,
            false,
        );
        assert!(full.width > 50.0 && !full.truncated);
        assert!(full.ascent > 5.0 && full.descent > 1.0);
        let cut = t.layout(
            "zsh — ~/项目/sotty",
            UiFont::System,
            Weight::Regular,
            12.0,
            12.0,
            Some(40.0),
            true,
            true,
        );
        assert!(cut.truncated && cut.width <= 40.5, "{}", cut.width);
        let clipped = t.layout(
            "zsh — ~/项目/sotty",
            UiFont::System,
            Weight::Regular,
            12.0,
            12.0,
            Some(40.0),
            false,
            false,
        );
        assert!(clipped.truncated && clipped.width == 40.0);
    }

    #[test]
    fn fallback_glyphs_come_from_other_faces() {
        let t = sys();
        let l = t.layout(
            "a中✳⠋",
            UiFont::System,
            Weight::Regular,
            24.0,
            24.0,
            None,
            true,
            true,
        );
        assert_eq!(l.glyphs.len(), 4);
        let faces: std::collections::HashSet<u32> = l.glyphs.iter().map(|g| g.face).collect();
        assert!(faces.len() >= 2, "中文、盲文应当回退到别的字体: {faces:?}");
        for g in &l.glyphs {
            let out = t.rasterize(g.face, g.glyph, g.x.fract());
            assert!(!out.is_empty(), "字形 {g:?} 光栅化为空");
        }
        // 笔位置单调递增
        assert!(l.glyphs.windows(2).all(|w| w[1].x > w[0].x));
    }

    #[test]
    fn weight_changes_glyphs() {
        let t = sys();
        let ink = |w| {
            let l = t.layout("M", UiFont::System, w, 24.0, 24.0, None, true, true);
            let g = l.glyphs[0];
            t.rasterize(g.face, g.glyph, 0.0)
                .pixels
                .iter()
                .map(|&p| p as u64)
                .sum::<u64>()
        };
        assert!(ink(Weight::Bold) > ink(Weight::Regular) * 11 / 10);
    }
}
