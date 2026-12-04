//! 网格：快照 → 实例。实例缓冲按固定槽位分段，脏行只重建、上传自己那几段。设计见 §5。
//!
//! 行槽（§5.2）：实例里只存行内的 y，屏幕上的 y 由 `row_y[槽号]` 给出。屏幕第 r 行放在槽
//! `(r + head) % rows`。整屏滚动 n 行时只挪 `head`、重建新露出的 n 行、上传 `row_y`（每行 4 字节），
//! 不必重建、重传整屏。
//!
//! 文件末尾的 [`constraint_width`]、[`is_graphics_element`] 移植自 Ghostty（commit 765ea37）
//! `src/renderer/cell.zig`，MIT 许可，全文见 crate 根目录的 LICENSE-ghostty；改动处标了 `Sotty:`。

use bytemuck::{Pod, Zeroable};
use sotty_core::{
    Cell, CellFlags, Color, ColorKind, CursorShape, CursorSnapshot, HyperlinkId, Palette,
    RenderSnapshot, Rgb, Row, SelectionSpan, UnderlineStyle,
};

use crate::font::{CellMetrics, FontBackend, GlyphKind, Style};
use crate::glyph::{Glyphs, Lookup};
use crate::sprite::Special;

mod find;
mod links;
mod preedit;

pub use find::FindSpan;
pub use links::UrlSpan;
pub use preedit::Preedit;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default, Debug, PartialEq)]
pub(crate) struct CellInstance {
    /// 物理像素，左上角；行内实例的 y 相对行顶。坐标和尺寸都是整数像素（origin、cell 尺寸、
    /// 字形偏移都取整过），用 16 位存，每格 20 B（原型 32 B），打字时少传 30%（§8.1 第 3 项）
    pub pos: [i16; 2],
    pub size: [u16; 2],
    pub uv: [u16; 2],
    pub color: [u8; 4],
    /// 低 8 位 kind，高 8 位图集页
    pub kind_page: u16,
    /// 行槽号；`ABS_SLOT` 表示 pos 已经是屏幕坐标（光标浮层）
    pub slot: u16,
}

const _: () = assert!(std::mem::size_of::<CellInstance>() == 20);

pub(crate) const ABS_SLOT: u16 = u16::MAX;

/// kitty 的 Unicode placeholder 码点（后面跟的组合附加符号编码行列号）
const PLACEHOLDER: char = '\u{10EEEE}';

const fn kind_page(kind: u16, page: u16) -> u16 {
    kind | page << 8
}

pub(crate) const KIND_SOLID: u16 = 0;
pub(crate) const KIND_MASK: u16 = 1;
pub(crate) const KIND_COLOR: u16 = 2;

/// 每格的固定槽位分段，按这个顺序绘制
const BG: usize = 0;
const UNDER: usize = 1;
const FG: usize = 2;
const OVER: usize = 3;
const SEGMENTS: usize = 4;
/// 网格之后的浮层槽位：非 block 光标、空心光标（4 条边）
const OVERLAY: usize = 4;

fn page_bit(g: &crate::glyph::AtlasGlyph) -> u16 {
    let page = g.placement.page.min(7);
    if g.kind == GlyphKind::Color {
        1 << (8 + page)
    } else {
        1 << page
    }
}

fn glyph_instance(
    g: &crate::glyph::AtlasGlyph,
    x: f32,
    y: f32,
    color: Rgb,
    slot: u16,
) -> CellInstance {
    let kind = if g.kind == GlyphKind::Color {
        KIND_COLOR
    } else {
        KIND_MASK
    };
    CellInstance {
        pos: [px(x + g.offset[0] as f32), px(y + g.offset[1] as f32)],
        size: [g.width, g.height],
        uv: [g.placement.x, g.placement.y],
        color: rgba(color),
        kind_page: kind_page(kind, g.placement.page),
        slot,
    }
}

/// 像素坐标转成实例里的 16 位整数（越界时饱和）
fn px(v: f32) -> i16 {
    v as i16
}

fn rgba(c: Rgb) -> [u8; 4] {
    [c.r, c.g, c.b, 0xff]
}

fn mix(a: Rgb, b: Rgb, wa: u16, wb: u16) -> Rgb {
    let m = |x: u8, y: u8| ((x as u16 * wa + y as u16 * wb) / (wa + wb)) as u8;
    Rgb::new(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b))
}

/// 颜色解析（§5.3）：调色板数据来自内核，怎么变成 RGB 归渲染端
pub(crate) struct CellColors<'a> {
    pub palette: &'a Palette,
    /// 主题命名色（默认前景、背景和 0–15 号色）的文字对背景至少这么大的对比度；≤ 1 关闭
    pub min_contrast: f32,
    /// 粗体的 0–7 号前景色换成 8–15 号
    pub bold_is_bright: bool,
    /// 不达标的 (前景, 背景) 组合调整后的结果（直接映射缓存）：同一帧里组合通常很少
    memo: std::cell::RefCell<Option<Box<Memo>>>,
    /// 缓存没命中时按前景色查的表（`theme::ContrastRamp`），命名色通常不到 20 个
    ramps: std::cell::RefCell<Vec<crate::theme::ContrastRamp>>,
    /// 上一次的 (前景, 背景) 和结果：一行里颜色通常成片，大多数格子在这里就返回
    last: std::cell::Cell<(u64, Rgb)>,
    lut: &'static [f32; 256],
    /// 反显（DECSCNM）已经算进去的默认前景、背景：每格都要用，不要每次再判断
    fg: Rgb,
    bg: Rgb,
}

/// 每帧最多建这么多张对比度表（每张约 2 KB，建一张约几微秒）
const MAX_RAMPS: usize = 64;

/// minimum_contrast 缓存的槽数（2 的 10 次方，散列取高 10 位）
const MEMO: usize = 1 << 10;

/// (前景, 背景) 打包成的键 → 调整后的前景
type Memo = [(u64, Rgb); MEMO];

/// 一个格子解析出的颜色。`*_named` 表示这个颜色来自主题（默认色、0–15 号色、选区和光标色），
/// 不是程序指定的真彩色或 16–255 号色：只有主题色受 minimum_contrast 调整
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Resolved {
    pub fg: Rgb,
    pub bg: Rgb,
    pub fg_named: bool,
    pub bg_named: bool,
}

impl Resolved {
    fn swap(&mut self) {
        std::mem::swap(&mut self.fg, &mut self.bg);
        std::mem::swap(&mut self.fg_named, &mut self.bg_named);
    }
}

fn named(c: Color) -> bool {
    match c.kind() {
        ColorKind::Default => true,
        ColorKind::Indexed(i) => i < 16,
        ColorKind::Rgb(_) => false,
    }
}

impl<'a> CellColors<'a> {
    pub fn new(
        palette: &'a Palette,
        reverse: bool,
        min_contrast: f32,
        bold_is_bright: bool,
    ) -> CellColors<'a> {
        let (fg, bg) = if reverse {
            (palette.bg, palette.fg)
        } else {
            (palette.fg, palette.bg)
        };
        CellColors {
            palette,
            fg,
            bg,
            min_contrast,
            bold_is_bright,
            memo: std::cell::RefCell::new(None),
            ramps: std::cell::RefCell::new(Vec::new()),
            last: std::cell::Cell::new((u64::MAX, Rgb::default())),
            lut: crate::theme::linear_lut(),
        }
    }

    pub fn default_fg(&self) -> Rgb {
        self.fg
    }

    pub fn default_bg(&self) -> Rgb {
        self.bg
    }

    fn color(&self, c: Color, default: Rgb) -> Rgb {
        match c.kind() {
            ColorKind::Default => default,
            ColorKind::Indexed(i) => self.palette.indexed[i as usize],
            ColorKind::Rgb(rgb) => rgb,
        }
    }

    /// 格子本身的前景和背景：粗体提亮、反显、Dim 在这里处理，选区和光标由调用方再覆盖。
    /// 格子落在认出来的链接里时传链接色：程序没设前景色、也没反显的格子用它，当主题色看待（照常受
    /// minimum_contrast 调整、Dim 照常混色）
    fn cell(&self, cell: &Cell, link: Option<Rgb>) -> Resolved {
        let mut fg_color = cell.fg;
        if self.bold_is_bright
            && cell.flags.contains(CellFlags::BOLD)
            && let ColorKind::Indexed(i @ 0..8) = cell.fg.kind()
        {
            fg_color = Color::indexed(i + 8);
        }
        let mut c = Resolved {
            fg: self.color(fg_color, self.default_fg()),
            bg: self.color(cell.bg, self.default_bg()),
            fg_named: named(fg_color),
            bg_named: named(cell.bg),
        };
        if cell.flags.contains(CellFlags::INVERSE) {
            c.swap();
        } else if let Some(link) = link
            && cell.fg.is_default()
        {
            c.fg = link;
            c.fg_named = true;
        }
        if cell.flags.contains(CellFlags::DIM) {
            c.fg = mix(c.fg, c.bg, 2, 1);
        }
        c
    }

    /// 文字的颜色：前景是主题色时，对背景的对比度不够 `min_contrast` 就调亮度（往离背景更远的方向），
    /// 不直接换成黑白。程序指定的真彩色不动
    fn text(&self, c: &Resolved) -> Rgb {
        if !(c.fg_named && self.min_contrast > 1.0) {
            return c.fg;
        }
        let (f, b) = (c.fg, c.bg);
        let key = (f.r as u64) << 40
            | (f.g as u64) << 32
            | (f.b as u64) << 24
            | (b.r as u64) << 16
            | (b.g as u64) << 8
            | b.b as u64;
        let last = self.last.get();
        if last.0 == key {
            return last.1;
        }
        // 本来就达标的直接算（查 6 次表），不达标的才查缓存、二分调整
        let (lf, lb) = (
            crate::theme::luminance_lut(self.lut, f),
            crate::theme::luminance_lut(self.lut, b),
        );
        let out = if (lf.max(lb) + 0.05) >= self.min_contrast * (lf.min(lb) + 0.05) {
            f
        } else {
            let mut memo = self.memo.borrow_mut();
            let memo = memo.get_or_insert_with(|| Box::new([(u64::MAX, Rgb::default()); MEMO]));
            let slot = &mut memo[(key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 54) as usize];
            if slot.0 != key {
                slot.0 = key;
                slot.1 = self.ramp_readable(f, b, lb);
            }
            slot.1
        };
        self.last.set((key, out));
        out
    }

    /// 缓存没命中：按前景色的表查（背景各不相同时缓存基本不命中，这里是主要开销）
    fn ramp_readable(&self, f: Rgb, b: Rgb, lb: f32) -> Rgb {
        let mut ramps = self.ramps.borrow_mut();
        match ramps.iter().position(|r| r.fg == f) {
            Some(i) => ramps[i].readable(lb, self.min_contrast),
            // Dim 等会产生很多不同的前景色：表的数量有上限，超出就逐个算
            None if ramps.len() >= MAX_RAMPS => crate::theme::readable(f, b, self.min_contrast),
            None => {
                let ramp = crate::theme::ContrastRamp::new(f);
                let out = ramp.readable(lb, self.min_contrast);
                ramps.push(ramp);
                out
            }
        }
    }

    fn cursor(&self) -> Rgb {
        self.palette.cursor.unwrap_or(self.default_fg())
    }
}

fn selected(sel: Option<&SelectionSpan>, row: u16, col: u16) -> bool {
    let Some(s) = sel else { return false };
    if row < s.start.row || row > s.end.row {
        return false;
    }
    if s.rectangular {
        let (l, r) = (s.start.col.min(s.end.col), s.start.col.max(s.end.col));
        return (l..=r).contains(&col);
    }
    (row > s.start.row || col >= s.start.col) && (row < s.end.row || col <= s.end.col)
}

fn span_rows(sel: Option<&SelectionSpan>) -> std::ops::RangeInclusive<usize> {
    match sel {
        Some(s) => s.start.row as usize..=s.end.row as usize,
        #[allow(clippy::reversed_empty_ranges)]
        None => 1..=0,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct CursorState {
    cursor: CursorSnapshot,
    focused: bool,
    /// 闪烁的"灭"相位（`PaneView::set_cursor_blink_on(false)`）。只影响有焦点时的光标
    blink_off: bool,
}

impl CursorState {
    /// block 光标通过改格子颜色画出来，其余形状画在浮层
    fn block(&self) -> bool {
        self.cursor.visible
            && self.focused
            && !self.blink_off
            && self.cursor.shape == CursorShape::Block
    }

    fn covers(&self, row: u16, col: u16) -> bool {
        let p = self.cursor.point;
        row == p.row && (col == p.col || (self.cursor.wide && col == p.col + 1))
    }
}

/// 本次 `PaneView::update` 的统计
#[derive(Clone, Copy, Debug, Default)]
pub struct PaneStats {
    pub rows_rebuilt: usize,
    pub pending_rows: usize,
    pub full: bool,
    /// 本帧写进 GPU 实例缓冲的字节数
    pub upload_bytes: usize,
}

impl PaneStats {
    /// 一帧里几个 pane 的合计：行数、字节相加，有一个整屏重建就算整屏
    pub(crate) fn add(&mut self, other: PaneStats) {
        self.rows_rebuilt += other.rows_rebuilt;
        self.pending_rows += other.pending_rows;
        self.full |= other.full;
        self.upload_bytes += other.upload_bytes;
    }
}

/// 一个 pane 的 GPU 数据：实例缓冲、脏行、上次画的光标和选区。切 tab 时换一个 PaneView。
#[derive(Default)]
pub struct PaneView {
    /// 上次画它的渲染器（`Renderer::id`），0 是还没画过
    renderer: u64,
    cols: usize,
    rows: usize,
    /// 渲染器的度量代际（字号、scale 变化时递增），对不上就整屏重建
    generation: u64,
    /// 上次构建时网格左上角的位置（物理像素），变了要整屏重建
    origin: [f32; 2],
    instances: Vec<CellInstance>,
    buffer: Option<wgpu::Buffer>,
    buffer_len: usize,
    /// 已经重建、还没上传的行
    dirty: Vec<bool>,
    /// 画了占位（字形还在 worker 里）的行
    pending: Vec<bool>,
    /// 每行的下划线 / 删除线段：GPU 上现在有没有内容、这次重建后有没有。两者都没有就跳过上传
    deco_gpu: Vec<[bool; 2]>,
    deco_new: Vec<[bool; 2]>,
    cursor: Option<CursorState>,
    selection: Option<SelectionSpan>,
    /// app 设置的悬停超链接，和上次画出来的那个
    hovered: Option<HyperlinkId>,
    hovered_drawn: Option<HyperlinkId>,
    /// app 设的认出来的链接（`set_url_spans`）：代际、最新的一份，和下一次 update 要不要重新分到各行
    url_generation: Option<u64>,
    url_spans: Vec<UrlSpan>,
    url_changed: bool,
    /// 每行画进实例里的链接段，跟着行环转
    url_rows: Vec<Vec<links::RowLink>>,
    /// app 设的悬停的认出来的链接，和上次画出来的那个
    hovered_url: Option<u32>,
    hovered_url_drawn: Option<u32>,
    /// 上次建行用的链接色（`BuildCtx::link`），变了整屏重建
    link_drawn: Rgb,
    /// app 的光标闪烁处在"灭"相位
    blink_off: bool,
    /// 分屏时不是活动 pane（`set_focused(false)`）。默认 false，只有一个 pane 时不用管
    unfocused: bool,
    /// 文字闪烁（SGR 5）处在"灭"相位，和建行时用的相位。两者不同时重建 `blink_rows` 标出的行
    text_blink_off: bool,
    text_blink_drawn: bool,
    /// 上次构建时这一行有没有看得见的闪烁文字
    blink_rows: Vec<bool>,
    /// IME 预编辑；changed 表示下一次 update 要重建相关的行
    preedit: Option<Preedit>,
    preedit_changed: bool,
    /// 上次画了预编辑的行
    preedit_row: Option<usize>,
    /// 合成预编辑行用的临时行，复用容量
    scratch: Row,
    /// 输入法候选窗要对齐的格子：(行, 列, 宽几格)
    ime_cell: (u16, u16, u16),
    upload_all: bool,
    /// 上次构建时见到的图集代际和字形就绪序号（见 `Glyphs::atlas_epoch` / `ready_seq`）
    atlas_epoch: u64,
    ready_seq: u64,
    /// 每行实例引用的图集页（位 0–7 mask 页，8–15 彩色页）。每帧都要 touch，
    /// 否则静止不动的行所在的页会被 LRU 当成没人用而淘汰（审查 #1）
    row_pages: Vec<u16>,
    /// 行槽环的起点：屏幕第 r 行在槽 (r + head) % rows
    head: usize,
    /// 每个槽的屏幕 y（物理像素），给 shader 查
    row_y: Vec<f32>,
    row_y_dirty: bool,
    row_y_gpu: Option<wgpu::Buffer>,
    row_bind: Option<wgpu::BindGroup>,
    /// app 设的查找高亮（`set_find_highlights`）
    find: Vec<FindSpan>,
    /// GPU 上的查找高亮实例，和建的时候复用的临时缓冲
    find_instances: Vec<CellInstance>,
    find_scratch: Vec<CellInstance>,
    find_buffer: Option<wgpu::Buffer>,
    /// 网格离 pane 矩形左边、上边的留白还多出多少（物理像素），没画过是 None：没停住的方向是上一帧
    /// 的，停住的方向是开始停时的（[`crate::Renderer::set_grid_hold`]）
    spare: Option<[f32; 2]>,
}

impl PaneView {
    pub(crate) fn spare(&self) -> Option<[f32; 2]> {
        self.spare
    }

    pub(crate) fn set_spare(&mut self, spare: [f32; 2]) {
        self.spare = Some(spare);
    }
}

pub(crate) struct BuildCtx<'a, B: FontBackend> {
    pub glyphs: &'a mut Glyphs<B>,
    pub metrics: CellMetrics,
    /// 网格左上角（物理像素）
    pub origin: [f32; 2],
    pub focused: bool,
    pub generation: u64,
    /// 见 `RenderConfig::minimum_contrast`
    pub min_contrast: f32,
    pub bold_is_bright: bool,
    /// 认出来的链接的颜色（`TerminalColors::link`）
    pub link: Rgb,
}

impl PaneView {
    /// 由 `renderer` 来画。和上次不是同一个渲染器时（pane 挪到了别的窗口，每个窗口一个渲染器），
    /// 缓冲是那个渲染器的 device 建的、实例指着它的图集，拿来用 wgpu 会 panic 或者画错字：除了 app
    /// 设的状态，其余都清掉，这一帧整个重建（`is_stale` 见到没有实例就重建，同步输出中也一样）。
    /// 每个 PaneView 第一次画时也走这里（0 不是任何渲染器的 id），那时清掉的本来就是初始值。
    ///
    /// 每个字段都写明留下还是清掉，不用 `..Default::default()`：新加字段时编译器会要求在这里做决定。
    pub(crate) fn adopt(&mut self, renderer: u64) {
        if self.renderer == renderer {
            return;
        }
        let old = std::mem::take(self);
        *self = PaneView {
            renderer,
            // 留下：app 设了就不再重复设的。悬停的链接只在变了时设，预编辑只在输入法有变化时设
            // （留着的预编辑要在新的实例里重画）。
            hovered: old.hovered,
            // 留下：认出来的链接只在变了时设，要在新的实例里重画。
            url_generation: old.url_generation,
            url_spans: old.url_spans,
            hovered_url: old.hovered_url,
            preedit_changed: old.preedit.is_some(),
            preedit: old.preedit,
            // 留下：查找高亮只在变了时设，要在新的缓冲里重画。
            find: old.find,
            // 留下：app 每帧都设，留着也无妨。
            unfocused: old.unfocused,
            blink_off: old.blink_off,
            text_blink_off: old.text_blink_off,
            // 留下：`Renderer::ime_cursor_area` 用这两个，下一帧重建之前候选窗还在原来的格子上。
            // 新窗口的 scale 不同时这期间位置会偏，重建（`update`）以后就对了。
            ime_cell: old.ime_cell,
            origin: old.origin,
            // 留下：指针换算（`Renderer::grid_origin_for`）不经过这里，清掉的话这一帧画的位置和
            // 它报的不一样。
            spare: old.spare,
            // 清掉：GPU 资源，是原来那个渲染器的 device 建的。
            buffer: None,
            buffer_len: 0,
            row_y_gpu: None,
            row_bind: None,
            // 清掉：按原来那个渲染器的图集、度量和已经建好的实例算出来的。
            cols: 0,
            rows: 0,
            generation: 0,
            instances: Vec::new(),
            dirty: Vec::new(),
            pending: Vec::new(),
            deco_gpu: Vec::new(),
            deco_new: Vec::new(),
            cursor: None,
            selection: None,
            hovered_drawn: None,
            // 清掉：`cols` 是 0，第一次 update 走 `resize`，在那里重新分到各行。
            url_changed: false,
            url_rows: Vec::new(),
            hovered_url_drawn: None,
            link_drawn: Rgb::default(),
            text_blink_drawn: false,
            blink_rows: Vec::new(),
            preedit_row: None,
            scratch: Row::default(),
            upload_all: false,
            atlas_epoch: 0,
            ready_seq: 0,
            row_pages: Vec::new(),
            head: 0,
            row_y: Vec::new(),
            row_y_dirty: false,
            find_instances: Vec::new(),
            find_scratch: Vec::new(),
            find_buffer: None,
        };
    }

    fn n(&self) -> usize {
        self.cols * self.rows
    }

    /// 屏幕第 r 行所在的槽
    fn slot(&self, r: usize) -> usize {
        (r + self.head) % self.rows.max(1)
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        self.rows = rows;
        self.head = 0;
        self.row_y = vec![0.0; rows];
        self.row_y_dirty = true;
        self.row_y_gpu = None;
        self.row_bind = None;
        self.instances.clear();
        self.instances
            .resize(SEGMENTS * cols * rows + OVERLAY, CellInstance::default());
        self.dirty = vec![true; rows];
        self.pending = vec![false; rows];
        self.blink_rows = vec![false; rows];
        self.url_rows = vec![Vec::new(); rows];
        self.url_changed = true;
        self.row_pages = vec![0; rows];
        self.deco_gpu = vec![[false; 2]; rows];
        self.deco_new = vec![[false; 2]; rows];
        self.upload_all = true;
    }

    /// 分屏时这个 pane 是不是活动 pane。光标按"窗口有焦点（`Renderer::set_focused`）且是活动 pane"
    /// 画：不是时画空心框、不闪。只有值变了才重画光标
    pub fn set_focused(&mut self, focused: bool) {
        self.unfocused = !focused;
    }

    /// 光标闪烁的相位，由 app 的定时器驱动（程序要求闪烁时每 0.5 s 切一次；失焦、10 s 没有输入时停在常亮）。
    /// false 时这一帧不画终端光标（实心块、竖线、下划线）；失焦时的空心框和输入法预编辑的插入点不受影响。
    /// 只有值变了才重画：实心块重建光标所在的那一行，竖线、下划线只改浮层，都不会整屏重建
    pub fn set_cursor_blink_on(&mut self, on: bool) {
        self.blink_off = !on;
    }

    /// 文字闪烁（SGR 5）的相位，由 app 的定时器驱动：和光标闪烁同周期，相位独立（不随输入归零）。
    /// false 时带闪烁属性的字（连同它的下划线、删除线）不画，背景照画。只有值变了才重画，只重建有
    /// 闪烁文字的行
    pub fn set_text_blink_on(&mut self, on: bool) {
        self.text_blink_off = !on;
    }

    /// 上一帧画出来的内容里有没有看得见的闪烁文字。app 只在有的时候才为文字闪烁安排定时唤醒；
    /// 带闪烁属性的空格只在画得出东西（下划线、删除线、组合字符）时才算
    pub fn has_blinking_text(&self) -> bool {
        self.blink_rows.contains(&true)
    }

    /// 鼠标悬停的超链接（app 用 `TerminalCore::hit_test` 查到的 id）。同一个链接的所有格子画下划线，
    /// 下一帧只重建新旧链接所在的行。
    pub fn set_hovered_link(&mut self, link: Option<HyperlinkId>) {
        self.hovered = link;
    }

    /// IME 预编辑（winit `Ime::Preedit`），None 表示结束。只在渲染端覆盖光标所在行，不写回内核。
    pub fn set_preedit(&mut self, preedit: Option<Preedit>) {
        let preedit = preedit.filter(|p| !p.text.is_empty());
        if preedit != self.preedit {
            self.preedit = preedit;
            self.preedit_changed = true;
        }
    }

    /// 正在显示的预编辑（空文字已经当作 None）。
    pub fn preedit(&self) -> Option<&Preedit> {
        self.preedit.as_ref()
    }

    /// 网格左上角（物理像素）和输入法候选窗要对齐的格子，给 `Renderer::ime_cursor_area` 用
    pub(crate) fn ime_cell(&self) -> ([f32; 2], (u16, u16, u16)) {
        (self.origin, self.ime_cell)
    }

    /// 内容整体上移 n 行（n < 0 为下移）：挪环的起点，按行的记录跟着旋转。新露出的行由快照的
    /// damage 标脏（`Damage::merge_scroll` 保证）。光标块、选区、预编辑是画进行实例里的，
    /// 会跟着内容一起移走，所以把它们原来所在的行（平移之后的位置）标脏重画。
    fn scroll(&mut self, n: i32) {
        let rows = self.rows as i32;
        if rows == 0 || n.abs() >= rows {
            return;
        }
        let k = n.rem_euclid(rows) as usize;
        self.head = (self.head + k) % self.rows;
        self.dirty.rotate_left(k);
        self.pending.rotate_left(k);
        self.blink_rows.rotate_left(k);
        self.url_rows.rotate_left(k);
        // 转进来的是新露出的行，留着的是滚出去那几行的链接，不能等 app 给新的一份才清
        let exposed = if n > 0 {
            self.rows - k..self.rows
        } else {
            0..(-n) as usize
        };
        for r in &mut self.url_rows[exposed] {
            r.clear();
        }
        self.deco_gpu.rotate_left(k);
        self.deco_new.rotate_left(k);
        self.row_pages.rotate_left(k);
        self.row_y_dirty = true;
        let shifted = |r: usize| -> Option<usize> {
            let r = r as i32 - n;
            (0..rows).contains(&r).then_some(r as usize)
        };
        let mut moved = Vec::new();
        if let Some(c) = self.cursor.take() {
            moved.extend(shifted(c.cursor.point.row as usize));
        }
        for r in span_rows(self.selection.take().as_ref()) {
            moved.extend(shifted(r));
        }
        if let Some(r) = self.preedit_row.take() {
            moved.extend(shifted(r));
            self.preedit_changed = true;
        }
        for r in moved {
            self.dirty[r] = true;
        }
    }

    /// 吸收快照的变化，重建脏行的实例。调用方随后要 `snap.damage.clear()`。
    pub(crate) fn update<B: FontBackend>(
        &mut self,
        snap: &RenderSnapshot,
        ctx: &mut BuildCtx<'_, B>,
    ) -> PaneStats {
        let (cols, rows) = (snap.cols as usize, snap.rows_count as usize);
        // 图集页在这个 pane 没被画到的时候被淘汰过（比如它在后台 tab），实例可能还指着旧页
        let mut full = ctx.glyphs.atlas_epoch() != self.atlas_epoch
            || ctx.generation != self.generation
            || ctx.origin != self.origin
            || ctx.link != self.link_drawn
            || snap.damage.full;
        self.link_drawn = ctx.link;
        if cols != self.cols || rows != self.rows || self.instances.is_empty() {
            self.resize(cols, rows);
            full = true;
        }
        if !full && snap.damage.scroll_up != 0 {
            self.scroll(snap.damage.scroll_up);
        }
        if full
            || self.row_y_dirty
            || ctx.origin != self.origin
            || ctx.generation != self.generation
        {
            let ch = ctx.metrics.cell_h as f32;
            for r in 0..rows {
                let s = self.slot(r);
                self.row_y[s] = ctx.origin[1] + r as f32 * ch;
            }
            self.row_y_dirty = true;
        }
        self.generation = ctx.generation;
        self.origin = ctx.origin;
        let mark = |dirty: &mut Vec<bool>, r: usize| {
            if let Some(d) = dirty.get_mut(r) {
                *d = true;
            }
        };
        if full {
            self.dirty.iter_mut().for_each(|d| *d = true);
        } else {
            for r in snap.damage.rows.iter() {
                mark(&mut self.dirty, r);
            }
        }
        // 渲染端自己的变化：光标、选区、字形就绪
        let cursor = CursorState {
            cursor: snap.cursor,
            focused: ctx.focused && !self.unfocused,
            blink_off: self.blink_off,
        };
        if self.cursor != Some(cursor) {
            // 只是闪烁相位变了、又不是实心块（实心块画在格子里）：只改浮层，不重建行
            let overlay_only = self.cursor.is_some_and(|old| {
                CursorState {
                    blink_off: cursor.blink_off,
                    ..old
                } == cursor
                    && !(cursor.cursor.visible
                        && cursor.focused
                        && cursor.cursor.shape == CursorShape::Block)
            });
            if !overlay_only {
                if let Some(old) = self.cursor {
                    mark(&mut self.dirty, old.cursor.point.row as usize);
                }
                mark(&mut self.dirty, cursor.cursor.point.row as usize);
            }
            self.cursor = Some(cursor);
        }
        if std::mem::take(&mut self.preedit_changed) {
            if let Some(r) = self.preedit_row.take() {
                mark(&mut self.dirty, r);
            }
            mark(&mut self.dirty, cursor.cursor.point.row as usize);
        }
        // 有预编辑时 ime_cell 是上次合成出来的插入点，只在光标所在行重建时更新；这里不能重置成终端光标，
        // 否则别的行有 damage（比如 Claude Code 的 spinner 行在刷新）时候选窗和插入点会跳回去
        if self.preedit.is_none() {
            let c = cursor.cursor;
            self.ime_cell = (c.point.row, c.point.col, if c.wide { 2 } else { 1 });
        }
        if self.text_blink_off != self.text_blink_drawn {
            for (d, &b) in self.dirty.iter_mut().zip(&self.blink_rows) {
                *d |= b;
            }
            self.text_blink_drawn = self.text_blink_off;
        }
        if self.selection != snap.selection {
            for r in span_rows(self.selection.as_ref()).chain(span_rows(snap.selection.as_ref())) {
                mark(&mut self.dirty, r);
            }
            self.selection = snap.selection;
        }
        if self.hovered != self.hovered_drawn {
            let ids = [self.hovered, self.hovered_drawn];
            for (r, row) in snap.rows.iter().enumerate() {
                if row
                    .extras
                    .iter()
                    .any(|e| e.hyperlink.is_some() && ids.contains(&e.hyperlink))
                {
                    mark(&mut self.dirty, r);
                }
            }
            self.hovered_drawn = self.hovered;
        }
        self.absorb_links();
        if ctx.glyphs.ready_seq() != self.ready_seq {
            for (d, p) in self.dirty.iter_mut().zip(&self.pending) {
                *d |= *p;
            }
        }

        let theme = CellColors::new(
            &snap.palette,
            snap.reverse_video,
            ctx.min_contrast,
            ctx.bold_is_bright,
        );
        let mut stats = PaneStats {
            full,
            ..Default::default()
        };
        let epoch_before = ctx.glyphs.atlas_epoch();
        for pass in 0..2 {
            for r in 0..rows {
                if self.dirty[r] {
                    self.build_any_row(r, snap, &theme, cursor, ctx);
                    stats.rows_rebuilt += 1;
                }
            }
            // 构建时淘汰了图集页，没重建的行可能还引用着它：同一帧里整屏再建一遍
            if pass == 0 && ctx.glyphs.atlas_epoch() != epoch_before {
                self.dirty.iter_mut().for_each(|d| *d = true);
                stats.full = true;
                continue;
            }
            break;
        }
        self.atlas_epoch = ctx.glyphs.atlas_epoch();
        self.ready_seq = ctx.glyphs.ready_seq();
        self.build_overlay(cursor, &theme, ctx);
        stats.pending_rows = self.pending.iter().filter(|&&p| p).count();
        stats
    }

    /// 光标所在行有预编辑时，先把预编辑合成进这一行的拷贝再建实例
    fn build_any_row<B: FontBackend>(
        &mut self,
        r: usize,
        snap: &RenderSnapshot,
        theme: &CellColors<'_>,
        cursor: CursorState,
        ctx: &mut BuildCtx<'_, B>,
    ) {
        let sel = snap.selection.as_ref();
        let Some(p) = self
            .preedit
            .as_ref()
            .filter(|_| r == cursor.cursor.point.row as usize)
        else {
            self.build_row(r, &snap.rows[r], theme, sel, cursor, ctx);
            return;
        };
        let mut scratch = std::mem::take(&mut self.scratch);
        preedit::copy_row(&mut scratch, &snap.rows[r]);
        let placed = preedit::compose(&mut scratch, p, cursor.cursor.point.col);
        // 预编辑期间不画终端光标，插入点在浮层里画
        let hidden = CursorState {
            cursor: CursorSnapshot {
                visible: false,
                ..cursor.cursor
            },
            ..cursor
        };
        self.build_row(r, &scratch, theme, sel, hidden, ctx);
        self.scratch = scratch;
        self.preedit_row = Some(r);
        self.ime_cell = (r as u16, placed.caret_col, 1);
    }

    fn build_row<B: FontBackend>(
        &mut self,
        r: usize,
        row: &Row,
        theme: &CellColors<'_>,
        sel: Option<&SelectionSpan>,
        cursor: CursorState,
        ctx: &mut BuildCtx<'_, B>,
    ) {
        let n = self.n();
        let m = ctx.metrics;
        let (cw, ch) = (m.cell_w as f32, m.cell_h as f32);
        // 行内坐标：屏幕 y 由 row_y[槽] 给出
        let y = 0.0;
        let slot = self.slot(r);
        let slot16 = slot as u16;
        let default_bg = theme.default_bg();
        let mut pending = false;
        let mut pages = 0u16;
        let had_deco = self.deco_gpu[r];
        let mut deco = [false; 2];
        let mut blinks = false;
        // 这一行四段实例各自的切片：循环里按列下标写，不用每格算偏移、查边界
        let cols = self.cols;
        let base = slot * cols;
        let (bg_seg, rest) = self.instances.split_at_mut(n);
        let (under_seg, rest) = rest.split_at_mut(n);
        let (fg_seg, rest) = rest.split_at_mut(n);
        let over_row = &mut rest[base..base + cols];
        let under_row = &mut under_seg[base..base + cols];
        // block 光标只可能在这一行。行判断只是提前剪枝：`covers` 自己也判断行，去掉它结果不变，只是每格多算一次
        let cursor_here = cursor.block() && cursor.cursor.point.row as usize == r;
        // 有预编辑的那一行（`build_any_row`）盖住的格子不是原来的文字，不画认出来的链接
        let composed = self.preedit.is_some() && r == cursor.cursor.point.row as usize;
        let row_links: &[links::RowLink] = match self.url_rows.get(r) {
            Some(l) if !composed => l,
            _ => &[],
        };
        let mut li = 0;
        for (c, ((cell, bg_out), fg_out)) in row
            .cells
            .iter()
            .zip(&mut bg_seg[base..base + cols])
            .zip(&mut fg_seg[base..base + cols])
            .enumerate()
        {
            let x = ctx.origin[0] + c as f32 * cw;
            while row_links.get(li).is_some_and(|l| (l.1 as usize) < c) {
                li += 1;
            }
            let link = row_links.get(li).filter(|l| l.0 as usize <= c);
            let mut colors = theme.cell(cell, link.map(|_| ctx.link));
            let is_selected = selected(sel, r as u16, c as u16);
            if is_selected {
                match theme.palette.selection_bg {
                    Some(sbg) => {
                        colors.bg = sbg;
                        colors.bg_named = true;
                        if let Some(sfg) = theme.palette.selection_fg {
                            colors.fg = sfg;
                            colors.fg_named = true;
                        }
                    }
                    None => colors.swap(),
                }
            }
            if cursor_here && cursor.covers(r as u16, c as u16) {
                colors.bg = theme.cursor();
                colors.fg = theme.palette.cursor_text.unwrap_or(theme.default_bg());
                (colors.fg_named, colors.bg_named) = (true, true);
            }
            let (fg, bg) = (colors.fg, colors.bg);
            let solid = |x: f32, y: f32, w: f32, h: f32, color: Rgb| CellInstance {
                pos: [px(x), px(y)],
                size: [w as u16, h as u16],
                uv: [0; 2],
                color: rgba(color),
                kind_page: kind_page(KIND_SOLID, 0),
                slot: slot16,
            };

            *bg_out = if bg == default_bg {
                CellInstance::default()
            } else {
                solid(x, y, cw, ch, bg)
            };

            // kitty 的 Unicode placeholder 格子由图片覆盖，只画背景。内核没设标志时按码点兜底
            let skip = cell.flags.intersects(
                CellFlags::WIDE_SPACER
                    | CellFlags::LEADING_WIDE_SPACER
                    | CellFlags::HIDDEN
                    | CellFlags::IMAGE_PLACEHOLDER,
            ) || (cell.ch == ' ' && cell.extra == 0)
                || cell.ch == '\0'
                || cell.ch == PLACEHOLDER;
            let blinking = cell.flags.contains(CellFlags::BLINK);
            // 文字闪烁的"灭"相位：字和它的装饰线不画，背景照画
            let blink_hidden = blinking && self.text_blink_off;
            // 只带超链接或下划线颜色的空格画不出字，不算闪烁文字，否则定时器一直开着、画面却不变
            blinks |= blinking
                && !skip
                && (cell.ch != ' ' || row.extra(cell).is_some_and(|e| e.grapheme.is_some()));
            *fg_out = if skip || blink_hidden {
                CellInstance::default()
            } else {
                let style = Style::new(
                    cell.flags.contains(CellFlags::BOLD),
                    cell.flags.contains(CellFlags::ITALIC),
                );
                let span = constraint_width(&row.cells, c);
                // 绝大多数格子是单个码点：直接用 char 做键，不经过字符串
                let key = match row.grapheme(cell) {
                    Some(text) => ctx.glyphs.key(text, style, span),
                    None => ctx.glyphs.key_char(cell.ch, style, span),
                };
                // 程序化字形（框线、块元素）不做对比度调整：相邻格子要接得上
                let text_fg = if cell.extra == 0 && crate::sprite::covers(cell.ch) {
                    fg
                } else {
                    theme.text(&colors)
                };
                match ctx.glyphs.get(key) {
                    Lookup::Ready(g) => {
                        pages |= page_bit(&g);
                        glyph_instance(&g, x, y, text_fg, slot16)
                    }
                    Lookup::Empty => CellInstance::default(),
                    // 字形还在 worker 里：先画占位块（§4.2）
                    Lookup::Pending => {
                        pending = true;
                        let k = ctx.glyphs.special_key(Special::Placeholder, span);
                        match ctx.glyphs.get(k) {
                            Lookup::Ready(g) => {
                                pages |= page_bit(&g);
                                glyph_instance(&g, x, y, fg, slot16)
                            }
                            _ => CellInstance::default(),
                        }
                    }
                }
            };

            let extra = row.extra(cell);
            let hovered = (self.hovered.is_some()
                && extra.is_some_and(|e| e.hyperlink == self.hovered))
                || link.is_some_and(|l| Some(l.2) == self.hovered_url);
            let underline = cell.flags.underline();
            let want_under = (underline != UnderlineStyle::None || hovered)
                && !cell.flags.contains(CellFlags::HIDDEN);
            blinks |= blinking && want_under;
            let want_under = want_under && !blink_hidden;
            // 这一行在 GPU 上没有装饰、这一格也不要：CPU 侧的槽本来就是空的，不必再写（整屏重绘时省一半写入）
            if !want_under && !had_deco[0] {
                // 跳过
            } else if !want_under {
                under_row[c] = CellInstance::default();
            } else {
                under_row[c] = {
                    deco[0] = true;
                    let color = extra
                        .map(|e| e.underline_color)
                        .filter(|c| !c.is_default())
                        .map(|c| theme.color(c, fg))
                        .unwrap_or(fg);
                    // 五种样式都是一格宽的 sprite，相邻格子首尾相接（§5.7）；悬停的链接画单线
                    let style = if underline == UnderlineStyle::None {
                        UnderlineStyle::Single
                    } else {
                        underline
                    };
                    let k = ctx.glyphs.special_key(Special::Underline(style), 1);
                    match ctx.glyphs.get(k) {
                        Lookup::Ready(g) => {
                            pages |= page_bit(&g);
                            glyph_instance(&g, x, y, color, slot16)
                        }
                        _ => solid(
                            x,
                            y + m.underline_pos as f32,
                            cw,
                            m.underline_thickness as f32,
                            color,
                        ),
                    }
                };
            }
            let want_strike =
                cell.flags.contains(CellFlags::STRIKE) && !cell.flags.contains(CellFlags::HIDDEN);
            blinks |= blinking && want_strike;
            let want_strike = want_strike && !blink_hidden;
            if want_strike {
                deco[1] = true;
                over_row[c] = solid(
                    x,
                    y + m.strike_pos as f32,
                    cw,
                    m.strike_thickness as f32,
                    fg,
                );
            } else if had_deco[1] {
                over_row[c] = CellInstance::default();
            }
        }
        self.pending[r] = pending;
        self.row_pages[r] = pages;
        self.deco_new[r] = deco;
        self.blink_rows[r] = blinks;
    }

    fn build_overlay<B: FontBackend>(
        &mut self,
        cursor: CursorState,
        theme: &CellColors<'_>,
        ctx: &BuildCtx<'_, B>,
    ) {
        let base = SEGMENTS * self.n();
        let slots = &mut self.instances[base..base + OVERLAY];
        slots.fill(CellInstance::default());
        let c = cursor.cursor;
        if self.preedit.is_some() && self.preedit_row.is_some() {
            // 预编辑的插入点：竖线
            let m = ctx.metrics;
            let (row, col, _) = self.ime_cell;
            let t = (m.box_thickness as f32).max(1.0);
            slots[0] = CellInstance {
                pos: [
                    px(ctx.origin[0] + col as f32 * m.cell_w as f32),
                    px(ctx.origin[1] + row as f32 * m.cell_h as f32),
                ],
                size: [(2.0 * t).max(2.0) as u16, m.cell_h],
                uv: [0; 2],
                color: rgba(theme.cursor()),
                kind_page: kind_page(KIND_SOLID, 0),
                slot: ABS_SLOT,
            };
            return;
        }
        if !c.visible
            || cursor.block()
            || c.point.row as usize >= self.rows
            || c.point.col as usize >= self.cols
        {
            return;
        }
        let m = ctx.metrics;
        let (cw, ch) = (m.cell_w as f32, m.cell_h as f32);
        let w = if c.wide { 2.0 * cw } else { cw };
        let x = ctx.origin[0] + c.point.col as f32 * cw;
        let y = ctx.origin[1] + c.point.row as f32 * ch;
        let t = (m.box_thickness as f32).max(1.0);
        let color = rgba(theme.cursor());
        let q = |x: f32, y: f32, w: f32, h: f32| CellInstance {
            pos: [px(x), px(y)],
            size: [w as u16, h as u16],
            uv: [0; 2],
            color,
            kind_page: kind_page(KIND_SOLID, 0),
            slot: ABS_SLOT,
        };
        if !cursor.focused {
            // 失焦：空心框（失焦时不闪）
            slots[0] = q(x, y, w, t);
            slots[1] = q(x, y + ch - t, w, t);
            slots[2] = q(x, y, t, ch);
            slots[3] = q(x + w - t, y, t, ch);
            return;
        }
        if cursor.blink_off {
            return;
        }
        slots[0] = match c.shape {
            CursorShape::Bar => q(x, y, (2.0 * t).max(2.0), ch),
            CursorShape::Underline => q(x, y + ch - 2.0 * t, w, 2.0 * t),
            CursorShape::Block => return,
        };
    }

    /// 把重建过的行写进 GPU 缓冲；槽号连续的脏行合并成一次拷贝。返回写入的字节数。
    ///
    /// 经过渲染器的 StagingBelt 录进本帧的 encoder：`queue.write_buffer` 每次调用都新建一块暂存缓冲，
    /// 整屏 1.9 MB 拷进全新的内存页，实测占了整屏重建上传的约三成。暂存映射失败（设备丢了）时这次
    /// 上传丢掉、计一次错误，下次整块重传
    pub(crate) fn upload(
        &mut self,
        device: &wgpu::Device,
        belt: &mut wgpu::util::StagingBelt,
        encoder: &mut wgpu::CommandEncoder,
        health: &crate::gpu::GpuHealth,
        row_layout: &wgpu::BindGroupLayout,
    ) -> usize {
        let len = self.instances.len();
        if self.buffer.is_none() || self.buffer_len != len {
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pane instances"),
                size: (len.max(1) * std::mem::size_of::<CellInstance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.buffer_len = len;
            self.upload_all = true;
        }
        if self.row_y_gpu.is_none() {
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pane row y"),
                size: (self.rows.max(1) * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.row_bind = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("pane rows"),
                layout: row_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buf.as_entire_binding(),
                }],
            }));
            self.row_y_gpu = Some(buf);
            self.row_y_dirty = true;
        }
        let buffer = self.buffer.as_ref().unwrap();
        let stride = std::mem::size_of::<CellInstance>();
        let bytes = std::cell::Cell::new(0);
        let failed = std::cell::Cell::new(false);
        let mut put = |target: &wgpu::Buffer, offset: usize, data: &[u8]| {
            if stage(belt, encoder, target, offset as u64, data) {
                bytes.set(bytes.get() + data.len());
            } else {
                failed.set(true);
            }
        };
        if self.row_y_dirty && !self.row_y.is_empty() {
            put(
                self.row_y_gpu.as_ref().unwrap(),
                0,
                bytemuck::cast_slice(&self.row_y),
            );
            self.row_y_dirty = false;
        }
        let mut write = |range: std::ops::Range<usize>| {
            put(
                buffer,
                range.start * stride,
                bytemuck::cast_slice(&self.instances[range]),
            );
        };
        if self.upload_all {
            write(0..len);
        } else {
            let (n, cols) = (self.n(), self.cols);
            let mut r = 0;
            while r < self.rows {
                if !self.dirty[r] {
                    r += 1;
                    continue;
                }
                // 一段屏幕行连续、槽号也连续（环在这里没有绕回）
                let start = r;
                let s0 = self.slot(r);
                r += 1;
                while r < self.rows && self.dirty[r] && self.slot(r) == s0 + (r - start) {
                    r += 1;
                }
                let s1 = s0 + (r - start);
                for seg in [BG, FG] {
                    write(seg * n + s0 * cols..seg * n + s1 * cols);
                }
                for (k, seg) in [UNDER, OVER].into_iter().enumerate() {
                    for row in start..r {
                        if self.deco_gpu[row][k] || self.deco_new[row][k] {
                            let s = self.slot(row);
                            write(seg * n + s * cols..seg * n + (s + 1) * cols);
                        }
                    }
                }
            }
            write(SEGMENTS * n..len);
        }
        self.deco_gpu.copy_from_slice(&self.deco_new);
        self.upload_all = failed.get();
        self.row_y_dirty |= failed.get();
        if failed.get() {
            health.record_map_failure("实例暂存");
        }
        self.dirty.iter_mut().for_each(|d| *d = false);
        bytes.get()
    }

    /// 已有的实例是不是需要重建：图集页被淘汰过、度量变了、网格挪了位置，或者有画着占位块的行
    /// 而字形已经从 worker 回来了（同步输出期间也要换掉占位块，复查补充 #1）。还没有实例、快照里
    /// 有行时（刚建、刚换了渲染器）也要建：同步输出中不建的话，一直画成空白到同步结束（afb 复查）。
    pub(crate) fn is_stale(
        &self,
        atlas_epoch: u64,
        generation: u64,
        origin: [f32; 2],
        ready_seq: u64,
        snap_has_rows: bool,
    ) -> bool {
        if self.instances.is_empty() {
            return snap_has_rows;
        }
        atlas_epoch != self.atlas_epoch
            || generation != self.generation
            || origin != self.origin
            || (ready_seq != self.ready_seq && self.pending.iter().any(|&p| p))
    }

    /// 所有行引用的图集页，Frame 每帧 touch 它们
    pub(crate) fn page_mask(&self) -> u16 {
        self.row_pages.iter().fold(0, |a, &p| a | p)
    }

    /// 实例缓冲和要画的实例区间，Frame 在 present 时用它画。下划线段、删除线段整段为空时跳过：
    /// 空槽也要走顶点着色器，四段全画时 5K 整屏的 GPU 时间是原型的 1.8 倍（§8 实测）。
    /// 背景、文字（下划线 → 字形 → 删除线）、浮层分开给出，图片按层插在它们之间。
    pub(crate) fn draw_info(&self) -> Option<GridDraw> {
        let buffer = self.buffer.clone()?;
        let rows = self.row_bind.clone()?;
        let n = self.n() as u32;
        let any = |k: usize| self.deco_gpu.iter().any(|d| d[k]);
        let mut text = Vec::with_capacity(3);
        if any(0) {
            text.push(UNDER as u32 * n..(UNDER as u32 + 1) * n);
        }
        text.push(FG as u32 * n..(FG as u32 + 1) * n);
        if any(1) {
            text.push(OVER as u32 * n..(OVER as u32 + 1) * n);
        }
        let find = self
            .find_buffer
            .clone()
            .filter(|_| !self.find_instances.is_empty())
            .map(|b| (b, 0..self.find_instances.len() as u32));
        Some(GridDraw {
            buffer,
            rows,
            bg: BG as u32 * n..(BG as u32 + 1) * n,
            find,
            text,
            overlay: SEGMENTS as u32 * n..self.buffer_len as u32,
        })
    }
}

/// 经渲染器的 StagingBelt 把 `data` 拷到 `target` 的 `offset`，拷贝录进本帧的 encoder。
/// 暂存块映射失败（设备丢了）时返回 false，什么都不录
fn stage(
    belt: &mut wgpu::util::StagingBelt,
    encoder: &mut wgpu::CommandEncoder,
    target: &wgpu::Buffer,
    offset: u64,
    data: &[u8],
) -> bool {
    let Some(size) = wgpu::BufferSize::new(data.len() as u64) else {
        return true;
    };
    let slice = belt.allocate(
        size,
        wgpu::BufferSize::new(wgpu::COPY_BUFFER_ALIGNMENT).unwrap(),
    );
    let Ok(mut view) = slice.get_mapped_range_mut() else {
        return false;
    };
    view.copy_from_slice(data);
    drop(view);
    encoder.copy_buffer_to_buffer(slice.buffer(), slice.offset(), target, offset, size.get());
    true
}

#[cfg(feature = "gpu-timing")]
impl PaneView {
    /// 要画的背景段和文字段各有多少实例、其中多少是空槽（和 `draw_info` 画的一致）
    pub fn slot_counts(&self) -> crate::gpu_timing::SlotCounts {
        use crate::gpu_timing::is_empty;
        let mut c = crate::gpu_timing::SlotCounts::default();
        for (seg, range) in self.drawn_segments() {
            let part = &self.instances[range];
            let empty = part.iter().filter(|i| is_empty(i)).count();
            if seg == BG {
                (c.bg, c.bg_empty) = (part.len(), empty);
            } else {
                c.text += part.len();
                c.text_empty += empty;
            }
        }
        c
    }

    /// 背景段和文字段挤掉空槽后的实例，后面接浮层原样；返回实例和两段的长度
    pub(crate) fn compacted(&self) -> (Vec<CellInstance>, u32, u32) {
        let mut out = Vec::with_capacity(self.instances.len());
        let (mut bg, mut text) = (0, 0);
        for (seg, range) in self.drawn_segments() {
            let before = out.len();
            out.extend(
                self.instances[range]
                    .iter()
                    .filter(|i| !crate::gpu_timing::is_empty(i)),
            );
            let added = (out.len() - before) as u32;
            if seg == BG {
                bg += added
            } else {
                text += added
            }
        }
        out.extend_from_slice(&self.instances[SEGMENTS * self.n()..]);
        (out, bg, text)
    }

    /// `draw_info` 会画的网格段（段号，实例区间）
    fn drawn_segments(&self) -> Vec<(usize, std::ops::Range<usize>)> {
        let n = self.n();
        let any = |k: usize| self.deco_gpu.iter().any(|d| d[k]);
        [(BG, true), (UNDER, any(0)), (FG, true), (OVER, any(1))]
            .into_iter()
            .filter(|&(_, drawn)| drawn)
            .map(|(seg, _)| (seg, seg * n..(seg + 1) * n))
            .collect()
    }
}

/// 一个 pane 的网格怎么画，见 `PaneView::draw_info`
pub(crate) struct GridDraw {
    pub buffer: wgpu::Buffer,
    pub rows: wgpu::BindGroup,
    pub bg: std::ops::Range<u32>,
    /// 查找高亮：自己的缓冲和实例区间，画在背景之后。没有高亮时是 None
    pub find: Option<(wgpu::Buffer, std::ops::Range<u32>)>,
    pub text: Vec<std::ops::Range<u32>>,
    pub overlay: std::ops::Range<u32>,
}

/// 格子里的字形约束到几格（font/constraint.rs）。宽字符 2 格；Nerd Font 图标（私用区码点，不含
/// 程序化的 powerline）后一格空着时可以占 2 格，否则 1 格。
///
/// 规则移植自 Ghostty（https://github.com/ghostty-org/ghostty ，commit 765ea37）`src/renderer/cell.zig`
/// 的 `constraintWidth`，Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors，MIT 许可，
/// 全文见 crate 根目录的 LICENSE-ghostty。
/// Sotty: Ghostty 的"符号"是一张按码点生成的表，这里只算私用区。
fn constraint_width(cells: &[Cell], c: usize) -> u8 {
    let cell = &cells[c];
    if cell.flags.contains(CellFlags::WIDE) {
        return 2;
    }
    let symbol = |ch: char| crate::font::is_private_use(ch);
    // Sotty: grapheme cluster（extra != 0）直接 1 格，Ghostty 只看第一个码点。
    // Sotty: 程序化画的字形（sprite::covers，含 powerline）直接 1 格，它们自己按格子画。
    if cell.extra != 0 || !symbol(cell.ch) || crate::sprite::covers(cell.ch) {
        return 1;
    }
    // 行尾只能 1 格
    let Some(next) = cells.get(c + 1) else {
        return 1;
    };
    // 前一格也是图标：约束成 1 格，几个图标连着时宽度一致、对得齐。前一格是 powerline 这类
    // 图形元素时不算
    if c > 0 && symbol(cells[c - 1].ch) && !is_graphics_element(cells[c - 1].ch) {
        return 1;
    }
    // Sotty: 后一格还要不是宽字符、不是 grapheme cluster，Ghostty 只看码点
    if next.extra == 0
        && !next.flags.contains(CellFlags::WIDE)
        && matches!(next.ch, '\0' | ' ' | '\u{2002}')
    {
        2
    } else {
        1
    }
}

/// 终端里的图形：框线、块元素、Legacy Computing、powerline（Ghostty `isGraphicsElement`）
fn is_graphics_element(ch: char) -> bool {
    matches!(
        ch as u32,
        0x2500..=0x259F | 0x1FB00..=0x1FBFF | 0x1CC00..=0x1CEBF | 0xE0B0..=0xE0D7
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sotty_core::ViewPoint;

    /// 空文字的预编辑当作没有；`preedit()` 读到的是交进来的那份（appcore 的测试用它查 clusters）。
    #[test]
    fn the_preedit_reads_back_and_empty_text_clears_it() {
        let mut pane = PaneView::default();
        let p = Preedit {
            text: "a".into(),
            cursor: None,
            clusters: vec![sotty_core::TextCluster { end: 1, width: 1 }],
        };
        pane.set_preedit(Some(p.clone()));
        assert_eq!(pane.preedit(), Some(&p));
        pane.set_preedit(Some(Preedit::default()));
        assert_eq!(pane.preedit(), None);
    }

    /// 设备丢了、暂存块映射不出来：这次上传整个丢掉、计一次错误，下次整块重传（行槽表也是）
    #[cfg(target_vendor = "apple")]
    #[test]
    fn upload_retries_everything_when_staging_cannot_be_mapped() {
        use crate::gpu::{GpuContext, GpuErrorPolicy};
        let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
        let device = &ctx.device;
        let row_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let mut belt = wgpu::util::StagingBelt::new(device.clone(), 1024);
        let mut pane = PaneView::default();
        pane.resize(4, 2);
        device.destroy();
        let errors = ctx.health.error_count();
        let mut enc = device.create_command_encoder(&Default::default());
        let bytes = pane.upload(device, &mut belt, &mut enc, &ctx.health, &row_layout);
        assert_eq!(bytes, 0);
        assert!(pane.upload_all && pane.row_y_dirty);
        assert!(pane.dirty.iter().all(|d| !d), "脏行由整块重传兜住");
        assert!(ctx.health.error_count() > errors, "映射失败要计数");
    }

    fn span(a: (u16, u16), b: (u16, u16), rectangular: bool) -> SelectionSpan {
        SelectionSpan {
            start: ViewPoint { row: a.0, col: a.1 },
            end: ViewPoint { row: b.0, col: b.1 },
            rectangular,
        }
    }

    #[test]
    fn linear_selection_wraps_rows() {
        let s = span((1, 5), (3, 2), false);
        assert!(!selected(Some(&s), 1, 4));
        assert!(selected(Some(&s), 1, 5));
        assert!(selected(Some(&s), 2, 0));
        assert!(selected(Some(&s), 3, 2));
        assert!(!selected(Some(&s), 3, 3));
        assert!(!selected(Some(&s), 0, 9));
    }

    #[test]
    fn rectangular_selection_keeps_columns() {
        let s = span((1, 5), (3, 2), true);
        assert!(selected(Some(&s), 2, 3));
        assert!(!selected(Some(&s), 2, 6));
    }

    #[test]
    fn theme_inverse_and_dim() {
        let p = Palette::xterm();
        let t = CellColors::new(&p, false, 1.0, false);
        let mut cell = Cell {
            fg: Color::indexed(1),
            ..Cell::BLANK
        };
        let pair = |c: Resolved| (c.fg, c.bg);
        assert_eq!(pair(t.cell(&cell, None)), (p.indexed[1], p.bg));
        cell.flags = CellFlags::INVERSE;
        assert_eq!(pair(t.cell(&cell, None)), (p.bg, p.indexed[1]));
        cell.flags = CellFlags::DIM;
        let fg = t.cell(&cell, None).fg;
        assert!(fg.r < p.indexed[1].r);
        let rev = CellColors::new(&p, true, 1.0, false);
        assert_eq!(pair(rev.cell(&Cell::BLANK, None)), (p.bg, p.fg));
    }

    /// Nerd Font 图标占几格（Ghostty `constraintWidth` 的规则）
    #[test]
    fn icon_constraint_width_follows_neighbours() {
        const I: char = '\u{f015}';
        let cells = |text: &str| -> Vec<Cell> {
            text.chars().map(|ch| Cell { ch, ..Cell::BLANK }).collect()
        };
        let widths = |text: &str| -> Vec<u8> {
            let row = cells(text);
            (0..row.len()).map(|c| constraint_width(&row, c)).collect()
        };
        // 后一格空着才占 2 格；行尾 1 格
        assert_eq!(widths(&format!("{I} ")), [2, 1]);
        assert_eq!(widths(&format!("{I}\u{2002}")), [2, 1]);
        assert_eq!(widths(&format!("{I}i")), [1, 1]);
        assert_eq!(widths(&format!("a{I}")), [1, 1]);
        // 前一格也是图标：两个都 1 格，宽度一致（复查员实测 "II " 时第二个占了 2 格）
        assert_eq!(widths(&format!("{I}{I} ")), [1, 1, 1]);
        // 前一格是 powerline 分隔符（图形元素）不算图标
        assert_eq!(widths(&format!("\u{e0b0}{I} ")), [1, 2, 1]);
        // 程序化画的 powerline 本身不约束；宽字符总是 2 格
        assert_eq!(widths("\u{e0b0} "), [1, 1]);
        let mut wide = cells("中 ");
        wide[0].flags |= CellFlags::WIDE;
        assert_eq!(constraint_width(&wide, 0), 2);
    }
}
