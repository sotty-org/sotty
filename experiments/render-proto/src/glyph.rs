//! 字形缓存：cosmic-text 负责字体选择/回退 + shaping，swash 负责光栅化，
//! 结果用 etagere 打包进两张 GPU 图集（R8 单色 mask / RGBA8 彩色 emoji）。
//! 每个 (char, style) 只光栅化一次；ASCII 走数组快速路径，其余走 FxHash 表。

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::time::{Duration, Instant};

use cosmic_text::{fontdb, Fallback, PlatformFallback, Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style, SwashCache, SwashContent, Weight, Wrap};
use etagere::{AtlasAllocator, size2};
use unicode_script::{Script, UnicodeScript};

const CJK_FAMILY: &str = "Hiragino Sans GB";

use crate::grid::{BOLD, ITALIC};

pub const MASK_ATLAS_SIZE: u32 = 4096;
pub const COLOR_ATLAS_SIZE: u32 = 2048;

#[derive(Default)]
pub struct FxHasher(u64);
impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.write_u64(i as u64)
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.write_u64(i as u64)
    }
}
type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

/// 一个已缓存字形。size==0 表示无可见像素（空格等）。
#[derive(Clone, Copy, Debug, Default)]
pub struct GlyphEntry {
    pub off: [i16; 2],  // 相对 cell 左上角的偏移（物理像素）
    pub size: [u16; 2], // 屏幕上 quad 尺寸
    pub uv: [u16; 4],   // 图集内 x,y,w,h
    pub kind: u8,       // 1 = mask, 2 = color
}

#[derive(Default, Clone, Debug)]
pub struct RasterStats {
    pub misses: u64,
    pub shape_time: Duration,
    pub raster_time: Duration,
    pub upload_time: Duration,
    pub upload_bytes: u64,
    pub atlas_resets: u64,
    pub color_glyphs: u64,
}

pub struct CellMetrics {
    pub font_size: f32,
    pub cell_w: u32,
    pub cell_h: u32,
    pub baseline: f32,
    pub advance: f32,
}

pub struct GlyphCache {
    pub fs: FontSystem,
    swash: SwashCache,
    buffer: Buffer,
    family: String,
    pub metrics: CellMetrics,
    ascii: Vec<Option<GlyphEntry>>, // [style][128]
    map: FxMap<(char, u8), GlyphEntry>,
    mask_alloc: AtlasAllocator,
    color_alloc: AtlasAllocator,
    pub mask_tex: wgpu::Texture,
    pub color_tex: wgpu::Texture,
    pub stats: RasterStats,
    /// 本帧发生过图集重置，调用方需要重建所有行
    pub reset_happened: bool,
    pub fallback_fonts: FxMap<String, u64>,
}

/// 自定义回退：汉字优先 Hiragino Sans GB（CFF 轮廓，swash 可渲染），替代渲染不了的 PingFang
struct SottyFallback;
impl Fallback for SottyFallback {
    fn common_fallback(&self) -> &[&'static str] {
        &[".SF NS", "Menlo", "Apple Color Emoji", "Hiragino Sans GB", "Apple Symbols", "Geneva", "Arial Unicode MS"]
    }
    fn forbidden_fallback(&self) -> &[&'static str] {
        &[".LastResort", "PingFang SC", "PingFang TC", "PingFang HK"]
    }
    fn script_fallback(&self, script: Script, locale: &str) -> &[&'static str] {
        match script {
            Script::Han | Script::Bopomofo => &["Hiragino Sans GB", "Hiragino Sans", "Songti SC"],
            Script::Hiragana | Script::Katakana => &["Hiragino Sans", "Hiragino Sans GB"],
            _ => PlatformFallback.script_fallback(script, locale),
        }
    }
}

fn make_font_system() -> FontSystem {
    let locale = std::env::var("LANG").ok().and_then(|l| l.split('.').next().map(|s| s.replace('_', "-"))).unwrap_or_else(|| "en-US".into());
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    if std::env::var_os("PROTO_DEFAULT_FALLBACK").is_some() {
        return FontSystem::new_with_locale_and_db_and_fallback(locale, db, PlatformFallback);
    }
    FontSystem::new_with_locale_and_db_and_fallback(locale, db, SottyFallback)
}

fn attrs_for(family: &str, style: u8) -> Attrs<'_> {
    Attrs::new()
        .family(Family::Name(family))
        .weight(if style & BOLD != 0 { Weight::BOLD } else { Weight::NORMAL })
        .style(if style & ITALIC != 0 { Style::Italic } else { Style::Normal })
}

impl GlyphCache {
    pub fn new(device: &wgpu::Device, family: &str, font_size_px: f32) -> Self {
        let t = Instant::now();
        let mut fs = make_font_system();
        log::info!("FontSystem 加载系统字体 {} 个, 耗时 {:?}", fs.db().len(), t.elapsed());
        // 坑：macOS 26+ 的 PingFang 只在 FontServices 私有目录（fontdb 扫不到），而且它是 `hvgl`
        // 轮廓格式（无 glyf/CFF），swash 无法光栅化——强行加载会得到空白字形。仅留开关用于复现。
        if std::env::var_os("PROTO_LOAD_PINGFANG").is_some() {
            let p = "/System/Library/PrivateFrameworks/FontServices.framework/Versions/A/Resources/Reserved/PingFangUI.ttc";
            if let Err(e) = fs.db_mut().load_font_file(p) {
                log::warn!("加载 PingFang 失败: {e}");
            }
        }
        let metrics = Self::compute_metrics(&mut fs, family, font_size_px);
        let mut buffer = Buffer::new(&mut fs, Metrics::new(font_size_px, metrics.cell_h as f32));
        buffer.set_wrap(Wrap::None);
        buffer.set_size(None, None);
        let mk = |label, size, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        GlyphCache {
            fs,
            swash: SwashCache::new(),
            buffer,
            family: family.to_string(),
            metrics,
            ascii: vec![None; 4 * 128],
            map: FxMap::default(),
            mask_alloc: AtlasAllocator::new(size2(MASK_ATLAS_SIZE as i32, MASK_ATLAS_SIZE as i32)),
            color_alloc: AtlasAllocator::new(size2(COLOR_ATLAS_SIZE as i32, COLOR_ATLAS_SIZE as i32)),
            mask_tex: mk("mask atlas", MASK_ATLAS_SIZE, wgpu::TextureFormat::R8Unorm),
            color_tex: mk("color atlas", COLOR_ATLAS_SIZE, wgpu::TextureFormat::Rgba8Unorm),
            stats: RasterStats::default(),
            reset_happened: false,
            fallback_fonts: FxMap::default(),
        }
    }

    fn compute_metrics(fs: &mut FontSystem, family: &str, font_size: f32) -> CellMetrics {
        // 用主字体的 'M' 求 advance，用字体 ascent/descent 求行高与基线（所有回退字体共用此基线）
        let mut b = Buffer::new(fs, Metrics::new(font_size, font_size * 2.0));
        b.set_text("M", &attrs_for(family, 0), Shaping::Advanced, None);
        b.shape_until_scroll(fs, false);
        let g = b.layout_runs().next().and_then(|r| r.glyphs.first().cloned()).expect("主字体 shaping 失败");
        let font = fs.get_font(g.font_id, g.font_weight).expect("font");
        let name = fs.db().face(g.font_id).map(|f| f.post_script_name.clone()).unwrap_or_default();
        let m = font.as_swash().metrics(&[]).scale(font_size);
        let cell_w = g.w.round().max(1.0) as u32;
        let cell_h = (m.ascent + m.descent + m.leading).ceil() as u32;
        let baseline = (m.ascent + m.leading / 2.0).round();
        log::info!(
            "主字体 {name}: size={font_size}px advance={:.2} ascent={:.2} descent={:.2} leading={:.2} => cell {}x{} baseline {}",
            g.w, m.ascent, m.descent, m.leading, cell_w, cell_h, baseline
        );
        CellMetrics { font_size, cell_w, cell_h, baseline, advance: g.w }
    }

    #[inline]
    pub fn get(&mut self, ch: char, style: u8, cells: u32, queue: &wgpu::Queue) -> GlyphEntry {
        let style = style & (BOLD | ITALIC);
        if (ch as u32) < 128 {
            let idx = style as usize * 128 + ch as usize;
            if let Some(e) = self.ascii[idx] {
                return e;
            }
            let e = self.rasterize(ch, style, cells, queue);
            self.ascii[idx] = Some(e);
            return e;
        }
        if let Some(e) = self.map.get(&(ch, style)) {
            return *e;
        }
        let e = self.rasterize(ch, style, cells, queue);
        self.map.insert((ch, style), e);
        e
    }

    fn reset_atlas(&mut self) {
        log::warn!("图集已满，整体清空重建（缓存字形 {} 个）", self.map.len());
        self.mask_alloc.clear();
        self.color_alloc.clear();
        self.ascii.iter_mut().for_each(|e| *e = None);
        self.map.clear();
        self.stats.atlas_resets += 1;
        self.reset_happened = true;
    }

    #[cold]
    fn rasterize(&mut self, ch: char, style: u8, cells: u32, queue: &wgpu::Queue) -> GlyphEntry {
        self.stats.misses += 1;
        if ch == ' ' || ch.is_control() {
            return GlyphEntry::default();
        }
        let t0 = Instant::now();
        let mut tmp = [0u8; 4];
        // 坑：cosmic-text 的脚本回退只接受与请求字重完全相同(diff==0)的 face。Hiragino Sans GB 只有
        // W3(300)/W6(600)，按 400 请求永远匹配不上，汉字会落到 Hiragino Sans(日文字形，缺简体字)
        // 和 Songti SC(宋体) 混排。所以汉字由我们自己指定 CJK 主字体与对应字重，缺字时 cosmic-text 再回退。
        let is_han = matches!(ch.script(), Script::Han | Script::Bopomofo);
        let attrs = if is_han && std::env::var_os("PROTO_DEFAULT_FALLBACK").is_none() {
            Attrs::new()
                .family(Family::Name(CJK_FAMILY))
                .weight(if style & BOLD != 0 { Weight(600) } else { Weight(300) })
                .style(if style & ITALIC != 0 { Style::Italic } else { Style::Normal })
        } else {
            attrs_for(&self.family, style)
        };
        self.buffer.set_text(ch.encode_utf8(&mut tmp), &attrs, Shaping::Advanced, None);
        self.buffer.shape_until_scroll(&mut self.fs, false);
        let glyph = self.buffer.layout_runs().next().and_then(|r| r.glyphs.first().cloned());
        let t1 = Instant::now();
        self.stats.shape_time += t1 - t0;
        let Some(mut glyph) = glyph else { return GlyphEntry::default() };
        if let Some(face) = self.fs.db().face(glyph.font_id) {
            *self.fallback_fonts.entry(face.post_script_name.clone()).or_default() += 1;
        }
        let advance = glyph.w;
        glyph.x = 0.0;
        let mut phys = glyph.physical((0.0, self.metrics.baseline), 1.0);
        let Some(mut img) = self.swash.get_image_uncached(&mut self.fs, phys.cache_key) else {
            self.stats.raster_time += t1.elapsed();
            return GlyphEntry::default();
        };
        // 彩色 emoji 按字号光栅化后明显小于 cell 高度：放大字号重新光栅化，让它填满约 cell 高度
        if matches!(img.content, SwashContent::Color) && img.placement.height > 0 {
            let span = (self.metrics.cell_w * cells) as f32;
            let k = (span / img.placement.width as f32).min(self.metrics.cell_h as f32 / img.placement.height as f32) * 0.96;
            if k > 1.05 {
                glyph.font_size *= k;
                phys = glyph.physical((0.0, self.metrics.baseline), 1.0);
                if let Some(i2) = self.swash.get_image_uncached(&mut self.fs, phys.cache_key) {
                    img = i2;
                }
            }
        }
        let t2 = Instant::now();
        self.stats.raster_time += t2 - t1;
        let (w, h) = (img.placement.width, img.placement.height);
        if w == 0 || h == 0 {
            return GlyphEntry::default();
        }
        let is_color = matches!(img.content, SwashContent::Color);
        let (data, bpp): (std::borrow::Cow<[u8]>, u32) = match img.content {
            SwashContent::Mask => (img.data.as_slice().into(), 1),
            SwashContent::Color => (img.data.as_slice().into(), 4),
            // 不应出现（cosmic-text 用 Format::Alpha），取 alpha 近似
            SwashContent::SubpixelMask => (img.data.chunks(4).map(|p| p[1]).collect::<Vec<u8>>().into(), 1),
        };

        // 分配图集（1px padding 防止线性采样串色）
        let alloc = loop {
            let a = if is_color { &mut self.color_alloc } else { &mut self.mask_alloc };
            match a.allocate(size2(w as i32 + 2, h as i32 + 2)) {
                Some(a) => break a,
                None => self.reset_atlas(),
            }
        };
        let ax = alloc.rectangle.min.x as u32 + 1;
        let ay = alloc.rectangle.min.y as u32 + 1;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: if is_color { &self.color_tex } else { &self.mask_tex },
                mip_level: 0,
                origin: wgpu::Origin3d { x: ax, y: ay, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * bpp), rows_per_image: None },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.stats.upload_time += t2.elapsed();
        self.stats.upload_bytes += (w * h * bpp) as u64;

        let cw = self.metrics.cell_w as f32;
        let ch_px = self.metrics.cell_h as f32;
        let span = cw * cells as f32;
        let mut off_x = phys.x as f32 + img.placement.left as f32;
        let mut off_y = phys.y as f32 - img.placement.top as f32;
        let (mut qw, mut qh) = (w as f32, h as f32);
        if is_color {
            self.stats.color_glyphs += 1;
            // 彩色位图（Apple Color Emoji 是 sbix 位图）可能比 2 格大：等比缩放并居中
            let s = (span / qw).min(ch_px / qh).min(1.0);
            qw = (qw * s).round();
            qh = (qh * s).round();
            off_x = ((span - qw) / 2.0).round();
            off_y = ((ch_px - qh) / 2.0).round();
        } else if (advance - span).abs() > 0.5 {
            // 回退字体的 advance 与网格不一致（例如 CJK 字体 1em < 2 格）：水平居中
            off_x += ((span - advance) / 2.0).round();
        }
        GlyphEntry {
            off: [off_x as i16, off_y as i16],
            size: [qw as u16, qh as u16],
            uv: [ax as u16, ay as u16, w as u16, h as u16],
            kind: if is_color { 2 } else { 1 },
        }
    }

    /// scale factor 变化（窗口拖到不同 DPI 的屏幕）：重算 cell 尺寸并清空图集
    pub fn rescale(&mut self, font_size_px: f32) {
        self.metrics = Self::compute_metrics(&mut self.fs, &self.family, font_size_px);
        self.buffer.set_metrics(Metrics::new(font_size_px, self.metrics.cell_h as f32));
        self.reset_atlas();
    }

    pub fn cached_glyphs(&self) -> usize {
        self.map.len() + self.ascii.iter().filter(|e| e.is_some()).count()
    }
    pub fn mask_atlas_used(&self) -> f32 {
        self.mask_alloc.allocated_space() as f32 / (MASK_ATLAS_SIZE * MASK_ATLAS_SIZE) as f32
    }
}
