//! 网格：快照 → 实例。实例缓冲按固定槽位分段，脏行只重建、上传自己那几段。设计见 §5。

use bytemuck::{Pod, Zeroable};
use kelp_core::{
    Cell, CellFlags, Color, ColorKind, CursorShape, CursorSnapshot, HyperlinkId, Palette,
    RenderSnapshot, Rgb, Row, SelectionSpan, UnderlineStyle,
};

use crate::font::{CellMetrics, FontBackend, GlyphKind, Style};
use crate::glyph::{Glyphs, Lookup};
use crate::sprite::Special;

mod preedit;

pub use preedit::Preedit;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default, Debug, PartialEq)]
pub(crate) struct CellInstance {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub uv: [u16; 2],
    pub color: [u8; 4],
    pub kind: u16,
    pub page: u16,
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

fn glyph_instance(g: &crate::glyph::AtlasGlyph, x: f32, y: f32, color: Rgb) -> CellInstance {
    CellInstance {
        pos: [x + g.offset[0] as f32, y + g.offset[1] as f32],
        size: [g.width as f32, g.height as f32],
        uv: [g.placement.x, g.placement.y],
        color: rgba(color),
        kind: if g.kind == GlyphKind::Color {
            KIND_COLOR
        } else {
            KIND_MASK
        },
        page: g.placement.page,
    }
}

fn rgba(c: Rgb) -> [u8; 4] {
    [c.r, c.g, c.b, 0xff]
}

fn mix(a: Rgb, b: Rgb, wa: u16, wb: u16) -> Rgb {
    let m = |x: u8, y: u8| ((x as u16 * wa + y as u16 * wb) / (wa + wb)) as u8;
    Rgb::new(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b))
}

/// 颜色解析（§5.3）：调色板数据来自内核，怎么变成 RGB 归渲染端
pub(crate) struct Theme<'a> {
    pub palette: &'a Palette,
    pub reverse: bool,
}

impl Theme<'_> {
    pub fn default_fg(&self) -> Rgb {
        if self.reverse {
            self.palette.bg
        } else {
            self.palette.fg
        }
    }

    pub fn default_bg(&self) -> Rgb {
        if self.reverse {
            self.palette.fg
        } else {
            self.palette.bg
        }
    }

    fn color(&self, c: Color, default: Rgb) -> Rgb {
        match c.kind() {
            ColorKind::Default => default,
            ColorKind::Indexed(i) => self.palette.indexed[i as usize],
            ColorKind::Rgb(rgb) => rgb,
        }
    }

    /// 格子本身的前景和背景：反显、Dim 在这里处理，选区和光标由调用方再覆盖
    fn cell(&self, cell: &Cell) -> (Rgb, Rgb) {
        let mut fg = self.color(cell.fg, self.default_fg());
        let mut bg = self.color(cell.bg, self.default_bg());
        if cell.flags.contains(CellFlags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if cell.flags.contains(CellFlags::DIM) {
            fg = mix(fg, bg, 2, 1);
        }
        (fg, bg)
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
}

impl CursorState {
    /// block 光标通过改格子颜色画出来，其余形状画在浮层
    fn block(&self) -> bool {
        self.cursor.visible && self.focused && self.cursor.shape == CursorShape::Block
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

/// 一个 pane 的 GPU 数据：实例缓冲、脏行、上次画的光标和选区。切 tab 时换一个 PaneView。
#[derive(Default)]
pub struct PaneView {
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
}

pub(crate) struct BuildCtx<'a, B: FontBackend> {
    pub glyphs: &'a mut Glyphs<B>,
    pub metrics: CellMetrics,
    /// 网格左上角（物理像素）
    pub origin: [f32; 2],
    pub focused: bool,
    pub generation: u64,
}

impl PaneView {
    fn n(&self) -> usize {
        self.cols * self.rows
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        self.rows = rows;
        self.instances.clear();
        self.instances
            .resize(SEGMENTS * cols * rows + OVERLAY, CellInstance::default());
        self.dirty = vec![true; rows];
        self.pending = vec![false; rows];
        self.row_pages = vec![0; rows];
        self.deco_gpu = vec![[false; 2]; rows];
        self.deco_new = vec![[false; 2]; rows];
        self.upload_all = true;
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

    /// 网格左上角（物理像素）和输入法候选窗要对齐的格子，给 `Renderer::ime_cursor_area` 用
    pub(crate) fn ime_cell(&self) -> ([f32; 2], (u16, u16, u16)) {
        (self.origin, self.ime_cell)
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
            || snap.damage.full
            || snap.damage.scroll_up != 0;
        if cols != self.cols || rows != self.rows || self.instances.is_empty() {
            self.resize(cols, rows);
            full = true;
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
            focused: ctx.focused,
        };
        if self.cursor != Some(cursor) {
            if let Some(old) = self.cursor {
                mark(&mut self.dirty, old.cursor.point.row as usize);
            }
            mark(&mut self.dirty, cursor.cursor.point.row as usize);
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
        if ctx.glyphs.ready_seq() != self.ready_seq {
            for (d, p) in self.dirty.iter_mut().zip(&self.pending) {
                *d |= *p;
            }
        }

        let theme = Theme {
            palette: &snap.palette,
            reverse: snap.reverse_video,
        };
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
        theme: &Theme<'_>,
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
        theme: &Theme<'_>,
        sel: Option<&SelectionSpan>,
        cursor: CursorState,
        ctx: &mut BuildCtx<'_, B>,
    ) {
        let n = self.n();
        let m = ctx.metrics;
        let (cw, ch) = (m.cell_w as f32, m.cell_h as f32);
        let y = ctx.origin[1] + r as f32 * ch;
        let default_bg = theme.default_bg();
        let mut pending = false;
        let mut pages = 0u16;
        let had_deco = self.deco_gpu[r];
        let mut deco = [false; 2];
        for (c, cell) in row.cells.iter().enumerate().take(self.cols) {
            let i = r * self.cols + c;
            let x = ctx.origin[0] + c as f32 * cw;
            let (mut fg, mut bg) = theme.cell(cell);
            let is_selected = selected(sel, r as u16, c as u16);
            if is_selected {
                match theme.palette.selection_bg {
                    Some(sbg) => {
                        bg = sbg;
                        fg = theme.palette.selection_fg.unwrap_or(fg);
                    }
                    None => std::mem::swap(&mut fg, &mut bg),
                }
            }
            if cursor.block() && cursor.covers(r as u16, c as u16) {
                bg = theme.cursor();
                fg = theme.palette.cursor_text.unwrap_or(theme.default_bg());
            }
            let solid = |x: f32, y: f32, w: f32, h: f32, color: Rgb| CellInstance {
                pos: [x, y],
                size: [w, h],
                uv: [0; 2],
                color: rgba(color),
                kind: KIND_SOLID,
                page: 0,
            };

            self.instances[BG * n + i] = if bg == default_bg {
                CellInstance::default()
            } else {
                solid(x, y, cw, ch, bg)
            };

            let skip = cell.flags.intersects(
                CellFlags::WIDE_SPACER | CellFlags::LEADING_WIDE_SPACER | CellFlags::HIDDEN,
            ) || (cell.ch == ' ' && cell.extra == 0)
                || cell.ch == '\0';
            self.instances[FG * n + i] = if skip {
                CellInstance::default()
            } else {
                let style = Style::new(
                    cell.flags.contains(CellFlags::BOLD),
                    cell.flags.contains(CellFlags::ITALIC),
                );
                let span = if cell.flags.contains(CellFlags::WIDE) {
                    2
                } else {
                    1
                };
                // 绝大多数格子是单个码点：直接用 char 做键，不经过字符串
                let key = match row.grapheme(cell) {
                    Some(text) => ctx.glyphs.key(text, style, span),
                    None => ctx.glyphs.key_char(cell.ch, style, span),
                };
                match ctx.glyphs.get(key) {
                    Lookup::Ready(g) => {
                        pages |= page_bit(&g);
                        glyph_instance(&g, x, y, fg)
                    }
                    Lookup::Empty => CellInstance::default(),
                    // 字形还在 worker 里：先画占位块（§4.2）
                    Lookup::Pending => {
                        pending = true;
                        let k = ctx.glyphs.special_key(Special::Placeholder, span);
                        match ctx.glyphs.get(k) {
                            Lookup::Ready(g) => {
                                pages |= page_bit(&g);
                                glyph_instance(&g, x, y, fg)
                            }
                            _ => CellInstance::default(),
                        }
                    }
                }
            };

            let extra = row.extra(cell);
            let hovered =
                self.hovered.is_some() && extra.is_some_and(|e| e.hyperlink == self.hovered);
            let underline = cell.flags.underline();
            let want_under = (underline != UnderlineStyle::None || hovered)
                && !cell.flags.contains(CellFlags::HIDDEN);
            // 这一行在 GPU 上没有装饰、这一格也不要：CPU 侧的槽本来就是空的，不必再写（整屏重绘时省一半写入）
            if !want_under && !had_deco[0] {
                // 跳过
            } else if !want_under {
                self.instances[UNDER * n + i] = CellInstance::default();
            } else {
                self.instances[UNDER * n + i] = {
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
                            glyph_instance(&g, x, y, color)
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
            if want_strike {
                deco[1] = true;
                self.instances[OVER * n + i] = solid(
                    x,
                    y + m.strike_pos as f32,
                    cw,
                    m.strike_thickness as f32,
                    fg,
                );
            } else if had_deco[1] {
                self.instances[OVER * n + i] = CellInstance::default();
            }
        }
        self.pending[r] = pending;
        self.row_pages[r] = pages;
        self.deco_new[r] = deco;
    }

    fn build_overlay<B: FontBackend>(
        &mut self,
        cursor: CursorState,
        theme: &Theme<'_>,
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
                    ctx.origin[0] + col as f32 * m.cell_w as f32,
                    ctx.origin[1] + row as f32 * m.cell_h as f32,
                ],
                size: [(2.0 * t).max(2.0), m.cell_h as f32],
                uv: [0; 2],
                color: rgba(theme.cursor()),
                kind: KIND_SOLID,
                page: 0,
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
            pos: [x, y],
            size: [w, h],
            uv: [0; 2],
            color,
            kind: KIND_SOLID,
            page: 0,
        };
        if !cursor.focused {
            // 失焦：空心框
            slots[0] = q(x, y, w, t);
            slots[1] = q(x, y + ch - t, w, t);
            slots[2] = q(x, y, t, ch);
            slots[3] = q(x + w - t, y, t, ch);
            return;
        }
        slots[0] = match c.shape {
            CursorShape::Bar => q(x, y, (2.0 * t).max(2.0), ch),
            CursorShape::Underline => q(x, y + ch - 2.0 * t, w, 2.0 * t),
            CursorShape::Block => return,
        };
    }

    /// 把重建过的行写进 GPU 缓冲；连续的脏行合并成一次 write_buffer
    /// 返回写入的字节数
    pub(crate) fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> usize {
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
        let buffer = self.buffer.as_ref().unwrap();
        let stride = std::mem::size_of::<CellInstance>();
        let bytes = std::cell::Cell::new(0);
        let write = |range: std::ops::Range<usize>| {
            bytes.set(bytes.get() + range.len() * stride);
            queue.write_buffer(
                buffer,
                (range.start * stride) as u64,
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
                let start = r;
                while r < self.rows && self.dirty[r] {
                    r += 1;
                }
                for seg in [BG, FG] {
                    write(seg * n + start * cols..seg * n + r * cols);
                }
                for (k, seg) in [UNDER, OVER].into_iter().enumerate() {
                    for row in start..r {
                        if self.deco_gpu[row][k] || self.deco_new[row][k] {
                            write(seg * n + row * cols..seg * n + (row + 1) * cols);
                        }
                    }
                }
            }
            write(SEGMENTS * n..len);
        }
        self.deco_gpu.copy_from_slice(&self.deco_new);
        self.upload_all = false;
        self.dirty.iter_mut().for_each(|d| *d = false);
        bytes.get()
    }

    /// 已有的实例是不是可能画错：图集页被淘汰过、度量变了、或者网格挪了位置
    pub(crate) fn is_stale(&self, atlas_epoch: u64, generation: u64, origin: [f32; 2]) -> bool {
        !self.instances.is_empty()
            && (atlas_epoch != self.atlas_epoch
                || generation != self.generation
                || origin != self.origin)
    }

    /// 所有行引用的图集页，Frame 每帧 touch 它们
    pub(crate) fn page_mask(&self) -> u16 {
        self.row_pages.iter().fold(0, |a, &p| a | p)
    }

    /// 实例缓冲和要画的实例区间，Frame 在 present 时用它画。下划线段、删除线段整段为空时跳过：
    /// 空槽也要走顶点着色器，四段全画时 5K 整屏的 GPU 时间是原型的 1.8 倍（§8 实测）。
    /// 按段的顺序给出，仍然是 背景 → 下划线 → 字形 → 删除线 → 浮层。
    pub(crate) fn draw_info(&self) -> Option<(wgpu::Buffer, Vec<std::ops::Range<u32>>)> {
        let buffer = self.buffer.clone()?;
        let n = self.n() as u32;
        let any = |k: usize| self.deco_gpu.iter().any(|d| d[k]);
        let mut ranges = Vec::with_capacity(5);
        ranges.push(BG as u32 * n..(BG as u32 + 1) * n);
        if any(0) {
            ranges.push(UNDER as u32 * n..(UNDER as u32 + 1) * n);
        }
        ranges.push(FG as u32 * n..(FG as u32 + 1) * n);
        if any(1) {
            ranges.push(OVER as u32 * n..(OVER as u32 + 1) * n);
        }
        ranges.push(SEGMENTS as u32 * n..self.buffer_len as u32);
        Some((buffer, ranges))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kelp_core::ViewPoint;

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
        let t = Theme {
            palette: &p,
            reverse: false,
        };
        let mut cell = Cell {
            fg: Color::indexed(1),
            ..Cell::BLANK
        };
        assert_eq!(t.cell(&cell), (p.indexed[1], p.bg));
        cell.flags = CellFlags::INVERSE;
        assert_eq!(t.cell(&cell), (p.bg, p.indexed[1]));
        cell.flags = CellFlags::DIM;
        let (fg, _) = t.cell(&cell);
        assert!(fg.r < p.indexed[1].r);
        let rev = Theme {
            palette: &p,
            reverse: true,
        };
        assert_eq!(rev.cell(&Cell::BLANK), (p.bg, p.fg));
    }
}
