//! 字形缓存：GlyphKey → 图集里的位置。未命中时在同步预算内当场光栅化，超出预算交给 worker，
//! 先返回 `Pending` 让调用方画占位。设计见 §4。

mod worker;

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::atlas::{AllocEvent, AtlasTexture, PageAllocator, Placement, Uploads};
use crate::font::{FontBackend, GlyphKind, RasterOutput, Style};
use crate::sprite::{self, Special};

pub use worker::Waker;
use worker::{Job, Workers};

/// 小整数键用的哈希（与 render-proto 相同）
#[derive(Default)]
struct FxHasher(u64);

impl Hasher for FxHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn write_u32(&mut self, i: u32) {
        self.write_u64(i as u64)
    }
    fn write_u8(&mut self, i: u8) {
        self.write_u64(i as u64)
    }
}

type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

const CLUSTER_BIT: u32 = 1 << 31;
/// 不对应码点的特殊字形（下划线、占位块），由 sprite 绘制
const SPECIAL_BIT: u32 = 1 << 30;

/// 字形的缓存键：文本（单个 char，或 intern 过的多码点 cluster）+ 样式 + 占几格
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    text: u32,
    style: Style,
    span: u8,
}

impl GlyphKey {
    pub fn style(self) -> Style {
        self.style
    }
    pub fn span(self) -> u8 {
        self.span
    }
}

/// 图集里的一个字形。offset 相对 cell 左上角（物理像素）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtlasGlyph {
    pub placement: Placement,
    pub width: u16,
    pub height: u16,
    pub offset: [i16; 2],
    pub kind: GlyphKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lookup {
    Ready(AtlasGlyph),
    /// 没有可见像素（空格等）
    Empty,
    /// 还在 worker 里光栅化，先画占位
    Pending,
}

/// 本帧图集放不下
#[derive(Debug)]
pub struct NoRoom;

enum Placed {
    Ready(AtlasGlyph),
    Empty,
    NoRoom,
}

/// UI 文字字形的缓存键：字体 id（`UiTextSystem` 分配）、glyph id、1/4 像素的亚像素位置
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UiGlyphKey {
    pub face: u32,
    pub glyph: u16,
    pub sub: u8,
}

#[derive(Clone, Copy)]
enum Slot {
    Ready(AtlasGlyph),
    Empty,
    Pending,
}

#[derive(Clone, Debug)]
pub struct GlyphConfig {
    pub mask_page: u32,
    pub mask_pages: usize,
    pub color_page: u32,
    pub color_pages: usize,
    pub workers: usize,
    /// 每帧在渲染线程上当场光栅化的时间预算
    pub sync_budget: Duration,
    /// 每帧排空 worker 结果时最多攒多少上传字节
    pub drain_budget_bytes: usize,
    /// 框线、块元素、盲文、powerline 由程序绘制（§5.4）；关掉后用字体里的字形
    pub procedural: bool,
}

impl Default for GlyphConfig {
    fn default() -> Self {
        GlyphConfig {
            mask_page: 4096,
            mask_pages: 4,
            color_page: 2048,
            color_pages: 2,
            // §3.6 C：CoreText 超过 2 个线程基本不再加速
            workers: 2,
            sync_budget: Duration::from_millis(1),
            drain_budget_bytes: 4 << 20,
            procedural: true,
        }
    }
}

/// 一帧里字形缓存发生的事，渲染端据此决定要不要重建行、重建 bind group
#[derive(Clone, Debug, Default)]
pub struct GlyphFrame {
    /// 本帧有 Pending 的字形画好了，之前画占位的行要重建
    pub newly_ready: usize,
    /// 有图集页被淘汰，引用它的行要重建（简单起见全屏重建）
    pub evicted: bool,
    /// 图集纹理换了（扩层），bind group 要重建
    pub textures_changed: bool,
    pub sync_rasterized: usize,
    pub submitted: usize,
    pub sync_time: Duration,
    /// 本帧的字形上传失败了（staging buffer 映射失败，设备丢了才会这样）
    pub upload_failed: bool,
}

struct Interner {
    ids: HashMap<Box<str>, u32>,
    texts: Vec<Box<str>>,
}

pub struct Glyphs<B: FontBackend> {
    fonts: Arc<B>,
    cfg: GlyphConfig,
    texts: Interner,
    /// ASCII × 4 种样式的快速路径（span 恒为 1）
    ascii: Vec<Option<Slot>>,
    /// `ascii` 里 `get` 确认过有效的字形和它的页位（`touch_pages` 的格式），
    /// 只在 `fast_epoch == atlas_epoch`（之后没有淘汰过页）时可信
    fast: Vec<Option<(AtlasGlyph, u16)>>,
    fast_epoch: u64,
    /// 快速路径命中的页先记在这里，分配图集之前（`upload`）和下一帧开始时再真正 touch
    touched: u16,
    map: FxMap<GlyphKey, Slot>,
    ui: FxMap<UiGlyphKey, Slot>,
    mask_alloc: PageAllocator,
    color_alloc: PageAllocator,
    mask_tex: AtlasTexture,
    color_tex: AtlasTexture,
    uploads: Uploads,
    /// 本帧图集放不下（所有页都在本帧用过）的结果，下一帧再放
    deferred: Vec<(GlyphKey, RasterOutput)>,
    workers: Workers<B>,
    /// 已经交给 worker、结果还没取回的数量
    in_flight: usize,
    /// 每淘汰一页加 1。PaneView 和 UI 缓存记下见过的值，对不上就整份重建（审查 #1）
    atlas_epoch: u64,
    /// 每有一个 Pending 字形画好加 1，单调递增。PaneView 记下见过的值，对不上就重建画了占位的行。
    /// 不能用"本帧有没有字形就绪"：那一帧 pane 可能没被画到（切 tab、同步输出），信号就丢了（审查 #2）
    ready_seq: u64,
    frame: u64,
    current: GlyphFrame,
}

impl<B: FontBackend> Glyphs<B> {
    pub fn new(device: &wgpu::Device, fonts: Arc<B>, cfg: GlyphConfig, waker: Waker) -> Self {
        let workers = Workers::new(fonts.clone(), cfg.workers, waker);
        Glyphs {
            // 页位掩码每种格式只有 8 位（见 `touch_pages`）
            mask_alloc: PageAllocator::new(cfg.mask_page, cfg.mask_pages.min(8)),
            color_alloc: PageAllocator::new(cfg.color_page, cfg.color_pages.min(8)),
            mask_tex: AtlasTexture::new(
                device,
                "mask atlas",
                wgpu::TextureFormat::R8Unorm,
                cfg.mask_page,
                1,
            ),
            color_tex: AtlasTexture::new(
                device,
                "color atlas",
                wgpu::TextureFormat::Rgba8Unorm,
                cfg.color_page,
                1,
            ),
            fonts,
            cfg,
            texts: Interner {
                ids: HashMap::new(),
                texts: Vec::new(),
            },
            ascii: vec![None; 4 * 128],
            fast: vec![None; 4 * 128],
            fast_epoch: 0,
            touched: 0,
            map: FxMap::default(),
            ui: FxMap::default(),
            uploads: Uploads::default(),
            deferred: Vec::new(),
            workers,
            in_flight: 0,
            atlas_epoch: 0,
            ready_seq: 0,
            frame: 0,
            current: GlyphFrame::default(),
        }
    }

    pub fn fonts(&self) -> &Arc<B> {
        &self.fonts
    }

    pub fn mask_view(&self) -> &wgpu::TextureView {
        self.mask_tex.view()
    }

    pub fn color_view(&self) -> &wgpu::TextureView {
        self.color_tex.view()
    }

    pub fn key_char(&self, c: char, style: Style, span: u8) -> GlyphKey {
        GlyphKey {
            text: c as u32,
            style,
            span: span.max(1),
        }
    }

    pub fn key(&mut self, text: &str, style: Style, span: u8) -> GlyphKey {
        let mut chars = text.chars();
        let id = match (chars.next(), chars.next()) {
            (Some(c), None) => c as u32,
            _ => match self.texts.ids.get(text) {
                Some(&id) => id,
                None => {
                    let id = CLUSTER_BIT | self.texts.texts.len() as u32;
                    self.texts.texts.push(text.into());
                    self.texts.ids.insert(text.into(), id);
                    id
                }
            },
        };
        GlyphKey {
            text: id,
            style,
            span: span.max(1),
        }
    }

    /// 特殊字形（下划线样式、占位块）的键
    pub(crate) fn special_key(&self, s: Special, span: u8) -> GlyphKey {
        GlyphKey {
            text: SPECIAL_BIT | s.id(),
            style: Style::REGULAR,
            span: span.max(1),
        }
    }

    fn text(&self, key: GlyphKey) -> Box<str> {
        if key.text & CLUSTER_BIT != 0 {
            self.texts.texts[(key.text & !CLUSTER_BIT) as usize].clone()
        } else {
            char::from_u32(key.text)
                .map(|c| c.to_string().into())
                .unwrap_or_default()
        }
    }

    fn ascii_index(key: GlyphKey) -> Option<usize> {
        (key.text < 128 && key.span == 1).then(|| key.style.index() * 128 + key.text as usize)
    }

    fn slot(&self, key: GlyphKey) -> Option<Slot> {
        match Self::ascii_index(key) {
            Some(i) => self.ascii[i],
            None => self.map.get(&key).copied(),
        }
    }

    fn remove_slot(&mut self, key: GlyphKey) {
        match Self::ascii_index(key) {
            Some(i) => (self.ascii[i], self.fast[i]) = (None, None),
            None => {
                self.map.remove(&key);
            }
        }
    }

    fn set_slot(&mut self, key: GlyphKey, slot: Slot) {
        match Self::ascii_index(key) {
            // 快表随槽一起作废。不变量：Ready 的槽只在淘汰之后才会被改写，那时 atlas_epoch 已经变了，
            // 快表整体失效，所以这句和 `remove_slot` 里那句目前只是兜底，现有测试测不到。以后加了不经过
            // 淘汰就改写或删掉 ASCII 槽的路径（例如不新建 Glyphs、直接清空缓存），这两句就是必需的，
            // 要补测试
            Some(i) => (self.ascii[i], self.fast[i]) = (Some(slot), None),
            None => {
                self.map.insert(key, slot);
            }
        }
    }

    /// 每帧构建实例之前调用：排空 worker 结果。返回本帧新画好的字形数，
    /// 大于 0 时调用方要重建之前画了占位的行。
    pub fn begin_frame(&mut self) -> usize {
        self.flush_touched();
        self.frame += 1;
        self.current = GlyphFrame::default();
        self.workers.rearm();
        // 上一帧放不下的结果只重试一次；还放不下就丢掉，等用到它的 pane 再画时重新申请。
        // 否则一个已经不画的 pane 留下的结果会每帧和正在画的内容抢页。
        for (key, out) in std::mem::take(&mut self.deferred) {
            match self.upload(&out) {
                Placed::Ready(g) => {
                    self.set_slot(key, Slot::Ready(g));
                    self.current.newly_ready += 1;
                    self.ready_seq += 1;
                }
                Placed::Empty => self.set_slot(key, Slot::Empty),
                Placed::NoRoom => {
                    self.remove_slot(key);
                    // 画了占位的行下次构建时会重新申请
                    self.ready_seq += 1;
                }
            }
        }
        while self.uploads.bytes() < self.cfg.drain_budget_bytes {
            let Some(done) = self.workers.try_recv() else {
                break;
            };
            self.in_flight -= 1;
            // 期间可能因为淘汰或清空已经不是 Pending 了，那就丢掉
            if matches!(self.slot(done.key), Some(Slot::Pending)) {
                self.finish(done.key, done.out);
            }
        }
        self.current.newly_ready
    }

    /// 还有字形在 worker 里，或者结果没排空。worker 完成时会调 waker，
    /// 但结果超过每帧上传上限时不会再唤醒，所以调用方看到 true 应当再请求一帧。
    pub fn has_backlog(&self) -> bool {
        self.in_flight > 0 || !self.deferred.is_empty()
    }

    /// worker 手上没有没画完的字形（结果可能还在通道里，下一帧才取）
    pub fn workers_idle(&self) -> bool {
        self.workers.idle()
    }

    fn finish(&mut self, key: GlyphKey, out: RasterOutput) {
        if let Some(slot) = self.place(key, out) {
            self.set_slot(key, slot);
            self.current.newly_ready += 1;
            self.ready_seq += 1;
        }
    }

    /// 整屏重建时每格都要查一次。ASCII 命中快表时只记下页位，不碰分配器
    #[inline(always)]
    pub fn get(&mut self, key: GlyphKey) -> Lookup {
        if let Some(i) = Self::ascii_index(key)
            && self.fast_epoch == self.atlas_epoch
            && let Some((g, bit)) = self.fast[i]
        {
            self.touched |= bit;
            return Lookup::Ready(g);
        }
        self.get_slow(key)
    }

    #[inline(never)]
    fn get_slow(&mut self, key: GlyphKey) -> Lookup {
        match self.slot(key) {
            Some(Slot::Ready(g)) => {
                let alloc = if g.kind == GlyphKind::Color {
                    &mut self.color_alloc
                } else {
                    &mut self.mask_alloc
                };
                if alloc.is_valid(g.placement) {
                    alloc.touch(g.placement.page, self.frame);
                    if let Some(i) = Self::ascii_index(key) {
                        if self.fast_epoch != self.atlas_epoch {
                            self.fast.fill(None);
                            self.fast_epoch = self.atlas_epoch;
                        }
                        let page = g.placement.page.min(7);
                        let bit = if g.kind == GlyphKind::Color {
                            1 << (8 + page)
                        } else {
                            1 << page
                        };
                        self.fast[i] = Some((g, bit));
                    }
                    return Lookup::Ready(g);
                }
            }
            Some(Slot::Empty) => return Lookup::Empty,
            Some(Slot::Pending) => return Lookup::Pending,
            None => {}
        }
        self.miss(key)
    }

    #[cold]
    fn miss(&mut self, key: GlyphKey) -> Lookup {
        // sprite 很便宜，总是同步画，不占同步预算
        let sprite = if key.text & SPECIAL_BIT != 0 {
            let s = Special::from_id(key.text & !SPECIAL_BIT).unwrap_or(Special::Placeholder);
            Some(sprite::draw_special(s, key.span, &self.fonts.metrics()))
        } else {
            char::from_u32(key.text)
                .filter(|&c| {
                    self.cfg.procedural && key.text & CLUSTER_BIT == 0 && sprite::covers(c)
                })
                .map(|c| sprite::draw_char(c, key.span, &self.fonts.metrics()))
        };
        if let Some(out) = sprite {
            return match self.place(key, out) {
                Some(slot) => {
                    self.set_slot(key, slot);
                    match slot {
                        Slot::Ready(g) => Lookup::Ready(g),
                        Slot::Empty => Lookup::Empty,
                        Slot::Pending => Lookup::Pending,
                    }
                }
                None => Lookup::Pending,
            };
        }
        let text = self.text(key);
        if self.current.sync_time < self.cfg.sync_budget {
            // 选字也计入预算：emoji、符号这类回退一次可能要 1 ms（审查 #5）
            let t = Instant::now();
            let resolved = self.fonts.resolve(&text, key.style);
            let out = self.fonts.rasterize(&text, &resolved, key.span);
            self.current.sync_time += t.elapsed();
            self.current.sync_rasterized += 1;
            return match self.place(key, out) {
                Some(slot) => {
                    self.set_slot(key, slot);
                    match slot {
                        Slot::Ready(g) => Lookup::Ready(g),
                        Slot::Empty => Lookup::Empty,
                        Slot::Pending => Lookup::Pending,
                    }
                }
                None => Lookup::Pending,
            };
        }
        // 超出预算：选字和光栅化都交给 worker，渲染线程不再调用 CoreText
        self.workers.submit(Job {
            key,
            text,
            style: key.style,
            span: key.span,
        });
        self.in_flight += 1;
        self.current.submitted += 1;
        self.set_slot(key, Slot::Pending);
        Lookup::Pending
    }

    /// 同步画好可打印 ASCII × 4 种样式，不占帧预算。启动、换字体、换 scale 时调：字形缓存是新的，
    /// 不预热的话 1 ms 的同步预算连 ASCII 都画不完，第一帧会有字没画上（设计文档 §4）。
    /// 结果在下一帧的 `end_frame` 里上传
    pub fn warm_ascii(&mut self) {
        for style in [
            Style::REGULAR,
            Style::BOLD,
            Style::ITALIC,
            Style::BOLD_ITALIC,
        ] {
            for c in '!'..='~' {
                let key = self.key_char(c, style, 1);
                if self.slot(key).is_some() {
                    continue;
                }
                let text = self.text(key);
                let resolved = self.fonts.resolve(&text, style);
                let out = self.fonts.rasterize(&text, &resolved, 1);
                if let Some(slot) = self.place(key, out) {
                    self.set_slot(key, slot);
                }
            }
        }
    }

    /// 分配图集并排队上传。本帧放不下时存进 deferred，返回 None。
    fn place(&mut self, key: GlyphKey, out: RasterOutput) -> Option<Slot> {
        match self.upload(&out) {
            Placed::Ready(g) => Some(Slot::Ready(g)),
            Placed::Empty => Some(Slot::Empty),
            Placed::NoRoom => {
                self.set_slot(key, Slot::Pending);
                self.deferred.push((key, out));
                None
            }
        }
    }

    fn upload(&mut self, out: &RasterOutput) -> Placed {
        let Some(kind) = out.kind.filter(|_| !out.is_empty()) else {
            return Placed::Empty;
        };
        // 分配可能淘汰本帧没 touch 过的页：快速路径命中过的页要先算上
        self.flush_touched();
        let alloc = if kind == GlyphKind::Color {
            &mut self.color_alloc
        } else {
            &mut self.mask_alloc
        };
        let Some((placement, event)) =
            alloc.allocate(out.width as u32, out.height as u32, self.frame)
        else {
            if (out.width as u32) < alloc.page_size() && (out.height as u32) < alloc.page_size() {
                return Placed::NoRoom;
            }
            log::warn!("字形 {}x{} 比图集页还大，不画", out.width, out.height);
            return Placed::Empty;
        };
        if let AllocEvent::Evicted(_) = event {
            self.current.evicted = true;
            self.atlas_epoch += 1;
        }
        let bpp = if kind == GlyphKind::Color { 4 } else { 1 };
        self.uploads.push(
            placement,
            out.width as u32,
            out.height as u32,
            bpp,
            &out.pixels,
        );
        Placed::Ready(AtlasGlyph {
            placement,
            width: out.width,
            height: out.height,
            offset: out.offset,
            kind,
        })
    }

    /// 本帧到目前为止有没有图集页被淘汰。调用方据此重建引用旧页的实例。
    pub fn atlas_epoch(&self) -> u64 {
        self.atlas_epoch
    }

    pub fn ready_seq(&self) -> u64 {
        self.ready_seq
    }

    /// 这些页本帧被引用了（位 0–7 是 mask 页，8–15 是彩色页），本帧不能被淘汰
    pub fn touch_pages(&mut self, pages: u16) {
        for i in 0..8u16 {
            if pages & (1 << i) != 0 {
                self.mask_alloc.touch(i, self.frame);
            }
            if pages & (1 << (8 + i)) != 0 {
                self.color_alloc.touch(i, self.frame);
            }
        }
    }

    fn flush_touched(&mut self) {
        let pages = std::mem::take(&mut self.touched);
        self.touch_pages(pages);
    }

    pub fn evicted_this_frame(&self) -> bool {
        self.current.evicted
    }

    /// 缓存的实例还在用这个字形，本帧不要淘汰它所在的页
    pub fn touch(&mut self, g: &AtlasGlyph) {
        let alloc = if g.kind == GlyphKind::Color {
            &mut self.color_alloc
        } else {
            &mut self.mask_alloc
        };
        alloc.touch(g.placement.page, self.frame);
    }

    /// UI 文字的字形（按字体 id 和 glyph id 缓存，见 §7.4）。总是同步光栅化，UI 字形很少。
    /// `Ok(None)` 表示没有可见像素；`Err(NoRoom)` 表示本帧图集放不下，调用方要在下一帧重试。
    pub fn ui_glyph(
        &mut self,
        key: UiGlyphKey,
        raster: impl FnOnce() -> RasterOutput,
    ) -> Result<Option<AtlasGlyph>, NoRoom> {
        match self.ui.get(&key) {
            Some(Slot::Ready(g)) => {
                let g = *g;
                let alloc = if g.kind == GlyphKind::Color {
                    &mut self.color_alloc
                } else {
                    &mut self.mask_alloc
                };
                if alloc.is_valid(g.placement) {
                    alloc.touch(g.placement.page, self.frame);
                    return Ok(Some(g));
                }
            }
            Some(Slot::Empty) => return Ok(None),
            _ => {}
        }
        match self.upload(&raster()) {
            Placed::Ready(g) => {
                self.ui.insert(key, Slot::Ready(g));
                Ok(Some(g))
            }
            Placed::Empty => {
                self.ui.insert(key, Slot::Empty);
                Ok(None)
            }
            Placed::NoRoom => Err(NoRoom),
        }
    }

    /// 构建完实例之后调用：扩纹理、把本帧的新字形拷进图集
    pub fn end_frame(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) -> GlyphFrame {
        let grew_mask =
            self.mask_tex
                .ensure_layers(device, encoder, self.mask_alloc.pages() as u32);
        let grew_color =
            self.color_tex
                .ensure_layers(device, encoder, self.color_alloc.pages() as u32);
        self.current.textures_changed = grew_mask || grew_color;
        self.current.upload_failed =
            !self
                .uploads
                .flush(device, encoder, &self.mask_tex, &self.color_tex);
        std::mem::take(&mut self.current)
    }
}

#[cfg(all(test, target_vendor = "apple"))]
mod tests;
