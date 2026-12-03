//! 一页：固定容量的若干行，以及这些行共用的样式表、grapheme 表和超链接表。

use super::cell::{Cell, ContentTag};
use super::extra::Extra;
use super::fxhash::FxHashMap;
use super::style::{StyleTable, UsedStyles};
use sotty_alloc::PageBuf;

#[cfg(test)]
#[allow(unsafe_code)]
mod heap_tests;
mod packed;

pub(crate) use packed::Packed;

use crate::handoff::{self, In, Out};

/// 每行的标志位。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowFlags(u8);

impl RowFlags {
    /// 软换行：内容接到下一行。
    pub(crate) const WRAPPED: RowFlags = RowFlags(1 << 0);
    /// 本行有多码点 grapheme（清除时要顺带清 grapheme 表）。
    pub(crate) const GRAPHEME: RowFlags = RowFlags(1 << 1);
    /// 自上次快照以来变过。
    pub(crate) const DIRTY: RowFlags = RowFlags(1 << 2);
    /// OSC 133;A 所在的行。
    pub(crate) const PROMPT: RowFlags = RowFlags(1 << 3);
    /// 本行有超链接（清除时要顺带清超链接表）。
    pub(crate) const LINK: RowFlags = RowFlags(1 << 4);
    /// 本行写过 kitty 的 Unicode placeholder（U+10EEEE），快照时才需要扫这一行。
    pub(crate) const PLACEHOLDER: RowFlags = RowFlags(1 << 5);
    /// 提示符的续行：光标在提示符或输入区里换行、折行到的行（libghostty 的 `prompt_continuation`）。
    /// 判断光标在不在提示符上、跳转提示符时用，快照不看它。
    pub(crate) const PROMPT_CONT: RowFlags = RowFlags(1 << 6);
    /// 续行：从上一行软换行接下来的行（libghostty 的 `wrap_continuation`）。一般和上一行的 WRAPPED
    /// 成对出现，但清屏、IL/DL 这类操作只清本行的标记，上一行的 WRAPPED 还留着（libghostty 相同）。
    /// reflow 按它判断空行要不要单独占一行。
    pub(crate) const WRAP_CONT: RowFlags = RowFlags(1 << 7);
    /// 提示符所在的行或它的续行。
    pub(crate) const PROMPT_ROWS: RowFlags = RowFlags(Self::PROMPT.0 | Self::PROMPT_CONT.0);
    /// 格子有旁表数据（grapheme 或超链接）的行。
    pub(crate) const SIDE: RowFlags = RowFlags(Self::GRAPHEME.0 | Self::LINK.0);

    #[inline]
    pub(crate) fn contains(self, f: RowFlags) -> bool {
        self.0 & f.0 == f.0
    }

    #[inline]
    pub(crate) fn intersects(self, f: RowFlags) -> bool {
        self.0 & f.0 != 0
    }

    #[inline]
    pub(crate) fn insert(&mut self, f: RowFlags) {
        self.0 |= f.0;
    }

    #[inline]
    pub(crate) fn remove(&mut self, f: RowFlags) {
        self.0 &= !f.0;
    }
}

/// 一行的元数据。格子在 `Page::cells[off..off + cols]`。
///
/// `len` 是"可能非空"的上界：`cells[off + len..]` 一定是空格子，也没有旁表数据。
/// 清除和拷贝都只碰前 `len` 格，短行（日志、shell 输出）的开销就很小。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    off: u32,
    len: u16,
    pub(crate) flags: RowFlags,
}

impl Row {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.len as usize
    }
}

/// 格子的旁表：多码点 grapheme 和超链接。键是格子在本页里的偏移。
#[derive(Default)]
struct Side {
    /// 首码点之后的其余码点。
    graphemes: FxHashMap<u32, Extra>,
    /// 超链接 id（终端级的 `Links` 表里的 id）。
    links: FxHashMap<u32, u32>,
}

impl Side {
    #[inline]
    fn remove(&mut self, off: u32, cell: Cell) {
        if cell.tag() == ContentTag::Grapheme {
            self.graphemes.remove(&off);
        }
        if cell.has_link() {
            self.links.remove(&off);
        }
    }

    /// 清空，桶留着：页从 pool 拿回来写同样多的 grapheme 和超链接时不用再分配。
    fn clear(&mut self) {
        self.graphemes.clear();
        self.links.clear();
    }

    /// 内存缩到不超过 [`Side::accounted_bytes`] 记的账，见 `Page::settle`。
    fn settle(&mut self, room: super::Room) {
        self.graphemes.shrink_to(room.of(self.graphemes.len()));
        self.links.shrink_to(room.of(self.links.len()));
    }

    /// scrollback 字节上限用的账：按 [`super::Room`] 留的表加上 grapheme 在堆上的部分。
    fn accounted_bytes(&self, room: super::Room) -> usize {
        super::table_bytes_for::<u32, Extra>(room.of(self.graphemes.len()))
            + self.heap_bytes()
            + super::table_bytes_for::<u32, u32>(room.of(self.links.len()))
    }

    fn heap_bytes(&self) -> usize {
        self.graphemes.values().map(Extra::heap_bytes).sum()
    }

    /// 按哈希表的桶数算（`table_bytes`），给 `memory_stats` 用。
    fn capacity_bytes(&self) -> usize {
        super::table_bytes(&self.graphemes) + self.heap_bytes() + super::table_bytes(&self.links)
    }
}

pub(crate) struct Page {
    /// 每次（重新）启用时换一个，用来让"样式 id 缓存"之类的东西失效。
    pub(crate) serial: u64,
    /// 样式表压缩后加一：之前拿到的样式 id 都不能再用。
    pub(crate) style_epoch: u32,
    /// 样式表压缩后仍然装不下时，接下来这么多次登记失败直接退回默认样式，不再压缩。
    style_backoff: u32,
    cols: u16,
    cap: u16,
    pub(crate) rows: Vec<Row>,
    /// 空闲的格子槽位（偏移），里面的格子一定是空白。
    free: Vec<u32>,
    /// sotty-alloc 的 `PageBuf`：新建时是 0（`Cell::BLANK`），页释放、缩小时那部分当场不算 footprint。
    cells: PageBuf<Cell>,
    pub(crate) styles: StyleTable,
    side: Side,
}

impl Page {
    pub(crate) fn new(cols: u16, cap: u16, serial: u64) -> Page {
        Page::with_cells(
            cols,
            cap,
            serial,
            PageBuf::zeroed(cols as usize * cap as usize),
        )
    }

    /// 同 [`Page::new`]，格子数组从全局分配器要（[`PageBuf::zeroed_heap`]）：查找、复制时临时解开压着的页用。
    pub(crate) fn new_heap(cols: u16, cap: u16, serial: u64) -> Page {
        Page::with_cells(
            cols,
            cap,
            serial,
            PageBuf::zeroed_heap(cols as usize * cap as usize),
        )
    }

    fn with_cells(cols: u16, cap: u16, serial: u64, cells: PageBuf<Cell>) -> Page {
        let free = (0..cap as u32).rev().map(|i| i * cols as u32).collect();
        Page {
            serial,
            style_epoch: 0,
            style_backoff: 0,
            cols,
            cap,
            rows: Vec::with_capacity(cap as usize),
            free,
            cells,
            styles: StyleTable::new(),
            side: Side::default(),
        }
    }

    pub(crate) fn cols(&self) -> u16 {
        self.cols
    }

    pub(crate) fn cap(&self) -> u16 {
        self.cap
    }

    /// 导出常驻的页（`crate::handoff`）：先用压缩页的编码压，再加容量和样式表的状态。
    pub(crate) fn export_live(&self, out: &mut Out) {
        self.pack().export(out);
        out.u(self.cap.into());
        out.u(self.styles.cap() as u64);
        out.u(self.style_backoff.into());
    }

    /// [`Page::export_live`] 的逆过程：按原来的容量解成常驻的页。
    pub(crate) fn import_live(r: &mut In, serial: u64) -> handoff::Result<Page> {
        let packed = Packed::import(r, serial)?;
        let cap = r.u16()?;
        if packed.cols() == 0 || (cap as usize) < packed.rows.len().max(1) {
            return handoff::corrupt("page capacity too small");
        }
        if cap as usize * packed.cols() as usize > handoff::MAX_PAGE_CELLS {
            return handoff::corrupt("page capacity too large");
        }
        let style_cap = r.usize()?;
        let backoff = r.u32()?;
        let mut page = Page::new(packed.cols(), cap, serial);
        packed.decode_into(&mut page);
        if !page.styles.set_cap(style_cap) {
            return handoff::corrupt("style table capacity out of range");
        }
        page.style_backoff = backoff;
        Ok(page)
    }

    pub(crate) fn is_full(&self) -> bool {
        self.rows.len() >= self.cap as usize
    }

    /// 清空，准备复用。代价和页里实际写过的格子数成正比。行数组留着容量：拿走的话复用的页每加一行
    /// 都可能扩容，scrollback 满了以后每换一页要分配九次。
    pub(crate) fn reset(&mut self, serial: u64) {
        for row in self.rows.drain(..) {
            let off = row.off as usize;
            self.cells[off..off + row.len()].fill(Cell::BLANK);
            self.free.push(row.off);
        }
        self.free.sort_unstable_by(|a, b| b.cmp(a));
        self.side.clear();
        self.styles.clear();
        self.style_epoch = 0;
        self.style_backoff = 0;
        self.serial = serial;
    }

    /// 按容量算的占用 `[格子和行, 旁表, 样式表]`，给 `Terminal::memory_stats` 用。格子和行和 `bytes`
    /// 一样；样式表和旁表按实际的容量算，`settle` 以后不比 `bytes` 记的多。
    pub(crate) fn capacity_bytes(&self) -> [usize; 3] {
        [
            self.cells.used_bytes()
                + self.rows.capacity() * size_of::<Row>()
                + self.free.capacity() * size_of::<u32>(),
            self.side.capacity_bytes(),
            self.styles.capacity_bytes(),
        ]
    }

    /// 一个新建的 `cols` 列、`cap` 行的页的 `bytes` 的下界，不算样式表和旁表，格子数组不按页取整。任何这个
    /// 尺寸的页都不比它小。
    pub(crate) fn empty_bytes(cols: u16, cap: u16) -> usize {
        cols as usize * cap as usize * size_of::<Cell>()
            + cap as usize * (size_of::<Row>() + size_of::<u32>())
    }

    /// scrollback 字节上限记的账。格子数组按实际在用的页算（`PageBuf::used_bytes`，按页取整）：上限对的是
    /// 真实的 footprint，不会因为取整悄悄超出去。样式表和旁表只看项数，按 `style_room`、`Room` 留的
    /// 表算：同样的内容不管页是新的还是从 pool 拿的，记的账一样。
    pub(crate) fn bytes(&self) -> usize {
        self.cells.used_bytes()
            + self.rows.capacity() * size_of::<Row>()
            + self.free.capacity() * size_of::<u32>()
            + self.styles.accounted_bytes()
            + self.side.accounted_bytes(self.room())
    }

    fn room(&self) -> super::Room {
        super::Room {
            cap: self.cap as usize,
            rows: self.rows.len(),
        }
    }

    /// 页进 scrollback 时调：样式表和旁表多出 `bytes` 记的账的内存缩掉，返回 `bytes`。页从 pool 拿来时表
    /// 留着上次的容量，可能比这页的内容要的大；不缩的话实际占用会比账多。
    pub(crate) fn settle(&mut self) -> usize {
        self.styles.settle();
        self.side.settle(self.room());
        self.bytes()
    }

    /// 容量缩到现有的行数，多出来的格子当场不算 footprint。resize 留下的历史页以后不会再加行，空着的行太多时
    /// 用它缩（sotty-vt.md §9 第 9 项）。占着前 `行数 × cols` 格以外槽位的行先挪进前面空着的槽位，再缩
    /// 格子数组：尾部整页当场不算 footprint，指针不变。缩完页是满的。
    pub(crate) fn shrink_to_rows(&mut self) {
        let cols = self.cols as usize;
        let n = self.rows.len();
        let limit = (n * cols) as u32;
        let mut low: Vec<u32> = self.free.iter().copied().filter(|&o| o < limit).collect();
        for i in 0..n {
            let row = self.rows[i];
            if row.off < limit {
                continue;
            }
            // n 行占 n 个槽位：每有一行在界外，界内就有一个空槽位。
            let to = low.pop().expect("界内有空槽位");
            let (from, len) = (row.off as usize, row.len());
            // 空槽位里都是空格子，只要搬前 len 格。
            self.cells.copy_within(from..from + len, to as usize);
            if row.flags.intersects(RowFlags::SIDE) {
                for col in 0..len as u32 {
                    if let Some(g) = self.side.graphemes.remove(&(row.off + col)) {
                        self.side.graphemes.insert(to + col, g);
                    }
                    if let Some(id) = self.side.links.remove(&(row.off + col)) {
                        self.side.links.insert(to + col, id);
                    }
                }
            }
            self.rows[i].off = to;
        }
        self.cells.truncate(n * cols);
        self.free = Vec::new();
        self.rows.shrink_to_fit();
        self.cap = n as u16;
    }

    /// 在末尾追加一个空行，返回它的下标。调用方保证没满。
    pub(crate) fn push_blank_row(&mut self) -> usize {
        let off = self.free.pop().expect("page full");
        self.rows.push(Row {
            off,
            len: 0,
            flags: RowFlags::DIRTY,
        });
        self.rows.len() - 1
    }

    /// 去掉下标 `from` 及之后的行，槽位清空后放回空闲表。
    pub(crate) fn truncate(&mut self, from: usize) {
        while self.rows.len() > from {
            let row = self.rows.pop().unwrap();
            self.clear_cells(&row);
            self.free.push(row.off);
        }
    }

    /// 去掉前 `n` 行：格子清空，槽位放回空闲表。
    pub(crate) fn remove_front(&mut self, n: usize) {
        for i in 0..n {
            let row = self.rows[i];
            self.clear_cells(&row);
            self.free.push(row.off);
        }
        self.rows.drain(..n);
    }

    fn clear_cells(&mut self, row: &Row) {
        let off = row.off as usize;
        if row.flags.intersects(RowFlags::SIDE) {
            for i in off..off + row.len() {
                self.side.remove(i as u32, self.cells[i]);
            }
        }
        self.cells[off..off + row.len()].fill(Cell::BLANK);
    }

    /// 清空第 `i` 行（保留槽位），标脏。
    pub(crate) fn clear_row(&mut self, i: usize) {
        let row = self.rows[i];
        self.clear_cells(&row);
        self.rows[i] = Row {
            off: row.off,
            len: 0,
            flags: RowFlags::DIRTY,
        };
    }

    #[inline]
    pub(crate) fn cells(&self, row: &Row) -> &[Cell] {
        let off = row.off as usize;
        &self.cells[off..off + self.cols as usize]
    }

    /// 第 `i` 行的可写视图。
    #[inline]
    pub(crate) fn row_mut(&mut self, i: usize) -> RowMut<'_> {
        let row = &mut self.rows[i];
        let off = row.off as usize;
        RowMut {
            cells: &mut self.cells[off..off + self.cols as usize],
            row,
            side: &mut self.side,
            off: off as u32,
        }
    }

    /// 首码点之后的其余码点。
    pub(crate) fn grapheme_extra(&self, row: &Row, col: usize) -> Option<&str> {
        self.side
            .graphemes
            .get(&(row.off + col as u32))
            .map(Extra::as_str)
    }

    /// 这一格的超链接 id。
    pub(crate) fn link(&self, row: &Row, col: usize) -> Option<u32> {
        self.side.links.get(&(row.off + col as u32)).copied()
    }

    /// 第 `row` 行 reflow 时要写的格数，和行尾是不是 spacer head（reflow 估算 `doomed_rows` 用）：软换行的
    /// 行是整行；其余去掉行尾的空格子，带提示符标记的空行算一格。
    pub(crate) fn text_end(&self, row: &Row) -> (usize, bool) {
        let cells = self.cells(row);
        let n = if row.flags.contains(RowFlags::WRAPPED) {
            cells.len()
        } else {
            let mut n = row.len();
            while n > 0 && cells[n - 1].is_empty() {
                n -= 1;
            }
            n.max(usize::from(row.flags.intersects(RowFlags::PROMPT_ROWS)))
        };
        (n, n > 0 && cells[n - 1].is_spacer_head())
    }

    /// 本页带超链接的格子数。
    pub(crate) fn link_cells(&self) -> usize {
        self.side.links.len()
    }

    /// 去掉本页所有格子上的超链接（文字不动），返回去掉了几个。超链接表装不下时用来放弃
    /// scrollback 里旧链接的可点性。
    pub(crate) fn drop_links(&mut self) -> usize {
        let n = self.side.links.len();
        if n == 0 {
            return 0;
        }
        for &off in self.side.links.keys() {
            self.cells[off as usize].set_link_bit(false);
        }
        self.side.links.clear();
        for row in &mut self.rows {
            row.flags.remove(RowFlags::LINK);
        }
        n
    }

    /// 本页用到的超链接 id，超链接表回收时用。
    pub(crate) fn link_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.side.links.values().copied()
    }

    /// 从另一页拷一行过来，追加到本页末尾（样式 id 和旁表换算成本页的）。
    pub(crate) fn copy_row_from(&mut self, src: &Page, src_row: &Row) {
        let i = self.push_blank_row();
        let len = src_row.len().min(self.cols as usize);
        {
            let row = &mut self.rows[i];
            row.flags = src_row.flags;
            row.flags.remove(RowFlags::SIDE);
            row.len = len as u16;
        }
        let src_cells = src.cells(src_row);
        let side = src_row.flags.intersects(RowFlags::SIDE);
        let mut last = (u16::MAX, 0u16);
        for (col, &src_cell) in src_cells[..len].iter().enumerate() {
            let mut cell = src_cell;
            let sid = cell.style();
            if sid != 0 {
                if last.0 != sid {
                    last = (sid, self.intern_style(&src.styles.get(sid)));
                }
                cell.set_style(last.1);
            }
            let off = self.rows[i].off;
            self.cells[(off as usize) + col] = cell;
            if side {
                if cell.tag() == ContentTag::Grapheme
                    && let Some(extra) = src.grapheme_extra(src_row, col)
                {
                    self.side
                        .graphemes
                        .insert(off + col as u32, Extra::from_str(extra));
                    self.rows[i].flags.insert(RowFlags::GRAPHEME);
                }
                if cell.has_link()
                    && let Some(id) = src.link(src_row, col)
                {
                    self.side.links.insert(off + col as u32, id);
                    self.rows[i].flags.insert(RowFlags::LINK);
                }
            }
        }
    }

    /// 把 `src` 的这些行按顺序拷进本页（本页必须是空的），换页时用。格子整段拷，再把样式 id 查数组
    /// 换算成本页的：某个 id 第一次出现时才把样式登记进本页，不像 `copy_row_from` 那样逐格判断、逐段查
    /// 哈希表（400×120 的 b_sgr 下逐段登记比原来的换页慢 3%）。`remap` 是调用方留着的查数组，每次换页
    /// 重用，不再分配。
    pub(crate) fn copy_rows_from(&mut self, src: &Page, rows: &[Row], remap: &mut Vec<u16>) {
        debug_assert!(self.rows.is_empty());
        remap.clear();
        remap.resize(src.styles.len() + 1, u16::MAX);
        remap[0] = 0;
        for src_row in rows {
            let i = self.push_blank_row();
            let len = src_row.len().min(self.cols as usize);
            let off = self.rows[i].off as usize;
            {
                let row = &mut self.rows[i];
                row.flags = src_row.flags;
                row.flags.remove(RowFlags::SIDE);
                row.len = len as u16;
            }
            let cells = &mut self.cells[off..off + len];
            cells.copy_from_slice(&src.cells(src_row)[..len]);
            if src.styles.len() > 0 {
                for cell in cells.iter_mut() {
                    let id = &mut remap[cell.style() as usize];
                    if *id == u16::MAX {
                        *id = self.styles.adopt(src.styles.get(cell.style()));
                    }
                    cell.set_style(*id);
                }
            }
            if src_row.flags.intersects(RowFlags::SIDE) {
                for col in 0..len {
                    let cell = self.cells[off + col];
                    self.copy_side(src, src_row, i, col, cell);
                }
            }
        }
    }

    /// `copy_rows_from` 用：拷一格的旁表数据（grapheme、超链接），和 `copy_row_from` 里的一样。
    fn copy_side(&mut self, src: &Page, src_row: &Row, i: usize, col: usize, cell: Cell) {
        let off = self.rows[i].off;
        if cell.tag() == ContentTag::Grapheme
            && let Some(extra) = src.grapheme_extra(src_row, col)
        {
            self.side
                .graphemes
                .insert(off + col as u32, Extra::from_str(extra));
            self.rows[i].flags.insert(RowFlags::GRAPHEME);
        }
        if cell.has_link()
            && let Some(id) = src.link(src_row, col)
        {
            self.side.links.insert(off + col as u32, id);
            self.rows[i].flags.insert(RowFlags::LINK);
        }
    }

    /// 左右边距之间的行搬移用：第 `src` 行 `[from, to)` 的格子搬到第 `dst` 行的同样几列，旁表数据跟着
    /// 搬。同一页，样式 id 不用换算。第 `dst` 行这几格原来的内容丢掉，第 `src` 行这几格搬完是空白
    /// （libghostty 的 `Page.moveCells`）。
    pub(crate) fn move_cells(&mut self, src: usize, dst: usize, from: usize, to: usize) {
        debug_assert!(src != dst && from < to && to <= self.cols as usize);
        let (s, d) = (self.rows[src], self.rows[dst]);
        let (so, doff) = (s.off as usize, d.off as usize);
        // 旁表只在 `len` 以内（`Row` 的约定）。
        if d.flags.intersects(RowFlags::SIDE) {
            for col in from..to.min(d.len()) {
                self.side.remove(d.off + col as u32, self.cells[doff + col]);
            }
        }
        self.cells.copy_within(so + from..so + to, doff + from);
        if s.flags.intersects(RowFlags::SIDE) {
            for col in from..to.min(s.len()) {
                let cell = self.cells[so + col];
                if cell.tag() == ContentTag::Grapheme
                    && let Some(e) = self.side.graphemes.remove(&(s.off + col as u32))
                {
                    self.side.graphemes.insert(d.off + col as u32, e);
                    self.rows[dst].flags.insert(RowFlags::GRAPHEME);
                }
                if cell.has_link()
                    && let Some(id) = self.side.links.remove(&(s.off + col as u32))
                {
                    self.side.links.insert(d.off + col as u32, id);
                    self.rows[dst].flags.insert(RowFlags::LINK);
                }
            }
        }
        if s.flags.contains(RowFlags::PLACEHOLDER) {
            self.rows[dst].flags.insert(RowFlags::PLACEHOLDER);
        }
        // `len` 是上界：`src` 的不用缩，`dst` 的推到搬过来的最后一个非空格子之后。
        if let Some(p) = self.cells[doff + from..doff + to]
            .iter()
            .rposition(|c| !c.is_blank())
            && from + p + 1 > d.len()
        {
            self.rows[dst].len = (from + p + 1) as u16;
        }
        self.cells[so + from..so + to].fill(Cell::BLANK);
    }

    /// reflow 用：在第 `i` 行的 `col` 写一格。这一格原来必须是空的、没有旁表数据（新行从左往右写）。
    #[inline]
    pub(crate) fn put(&mut self, i: usize, col: usize, cell: Cell) {
        let row = &mut self.rows[i];
        self.cells[row.off as usize + col] = cell;
        if !cell.is_blank() && col >= row.len() {
            row.len = col as u16 + 1;
        }
    }

    /// reflow 的按段拷贝：把 `cells`（没有旁表数据）从头写到第 `i` 行从 `col` 起的空格子里，遇到 spacer
    /// head 停下，返回写了几格。样式 id 由 `map(本页, 源 id)` 换算成本页的。
    ///
    /// 换算可能压缩本页的样式表，而压缩只扫每行 `len` 以内的格子，所以按"连续同一个样式"分段：先换算
    /// 这一段的样式、再写这一段（还没写的格子保持全 0），换算之前先把 `len` 推到已经写过的位置。
    pub(crate) fn put_run(
        &mut self,
        i: usize,
        col: usize,
        cells: &[Cell],
        mut map: impl FnMut(&mut Page, u16) -> u16,
    ) -> usize {
        let off = self.rows[i].off as usize + col;
        let n = cells.len();
        // 上一个换算结果：(源 id, 换算时本页的 epoch, 本页 id)。
        let mut last: Option<(u16, u32, u16)> = None;
        let mut k = 0;
        while k < n && !cells[k].is_spacer_head() {
            let sid = cells[k].style();
            let to = match last {
                _ if sid == 0 => 0,
                Some((s, ep, to)) if s == sid && ep == self.style_epoch => to,
                _ => {
                    self.extend_len(i, col, k);
                    let to = map(self, sid);
                    last = Some((sid, self.style_epoch, to));
                    to
                }
            };
            // 一遍扫完这一段：边找段尾边写。
            let dst = &mut self.cells[off..off + n];
            while k < n {
                let c = cells[k];
                if c.style() != sid || c.is_spacer_head() {
                    break;
                }
                dst[k] = c.with_style(to);
                k += 1;
            }
        }
        self.extend_len(i, col, k);
        k
    }

    /// 第 `i` 行从 `col` 起刚写了 `n` 格：`len` 推到其中最后一个非空格子之后。按写进去的格子判断，和
    /// [`Page::put`] 一样：样式表装不下、换算成 id 0 时，只有样式的格子写进去是全 0。
    fn extend_len(&mut self, i: usize, col: usize, n: usize) {
        let off = self.rows[i].off as usize + col;
        if let Some(p) = self.cells[off..off + n].iter().rposition(|c| !c.is_blank()) {
            let row = &mut self.rows[i];
            if col + p + 1 > row.len() {
                row.len = (col + p + 1) as u16;
            }
        }
    }

    /// 同 [`Page::put`]，grapheme 和超链接从 `src` 的 `(src_row, src_col)` 搬过来。样式 id 由调用方
    /// 换算成本页的。
    pub(crate) fn put_from(
        &mut self,
        i: usize,
        col: usize,
        cell: Cell,
        src: &Page,
        src_row: &Row,
        src_col: usize,
    ) {
        self.put(i, col, cell);
        let off = self.rows[i].off + col as u32;
        let src_off = src_row.off + src_col as u32;
        if cell.tag() == ContentTag::Grapheme
            && let Some(extra) = src.side.graphemes.get(&src_off)
        {
            self.side.graphemes.insert(off, extra.clone());
            self.rows[i].flags.insert(RowFlags::GRAPHEME);
        }
        if cell.has_link()
            && let Some(&id) = src.side.links.get(&src_off)
        {
            self.side.links.insert(off, id);
            self.rows[i].flags.insert(RowFlags::LINK);
        }
    }

    /// 登记样式。表满时：如果样式数已经接近本页写过的格子数（说明有很多样式已经没人用了），
    /// 压缩本页；否则直接扩容。这样压缩的代价（扫一遍本页格子）总能摊到至少同样多次新登记上，
    /// 一页里样式很多、但都还在用的情况（比如每个词一种真彩色）不会反复压缩。
    /// 压缩会改变已有 id，`style_epoch` 随之加一。
    ///
    /// 大窗口的一页可以超过 65535 格（400×120 时约 99k 格），压缩之后仍然可能装不下
    /// （比如逐格真彩色的图片）。这时退回默认样式（id 0）：丢颜色，不 panic。
    /// 根本的办法是把样式 id 扩到 24 位，留到 M4。
    pub(crate) fn intern_style(&mut self, style: &super::Style) -> u16 {
        if let Some(id) = self.styles.intern(style) {
            return id;
        }
        // 上次压缩完仍然装不下：先直接退回默认样式，攒够一定次数再压缩，
        // 否则每个新样式都会扫一遍整页（逐格真彩色时每个字符都是新样式）。
        if self.style_backoff > 0 {
            self.style_backoff -= 1;
            return 0;
        }
        let written: usize = self.rows.iter().map(Row::len).sum();
        if self.styles.len() * 2 >= written || !self.styles.grow() {
            self.compact_styles();
        }
        self.styles.intern(style).unwrap_or_else(|| {
            self.style_backoff = STYLE_BACKOFF;
            0
        })
    }

    /// 只保留本页格子还在用的样式。不内联：不标的话彩色输出实测慢 2%–4%（位图在栈上
    /// 占 10 KB，内联进 `intern_style` 以后它的栈帧跟着变大）。
    #[cold]
    #[inline(never)]
    pub(crate) fn compact_styles(&mut self) {
        let used = UsedStyles::new(self.rows.iter().flat_map(|row| {
            let off = row.off as usize;
            self.cells[off..off + row.len()].iter().map(|c| c.style())
        }));
        self.styles.retain(&used);
        for row in &self.rows {
            let off = row.off as usize;
            for cell in &mut self.cells[off..off + row.len()] {
                let id = cell.style();
                if id != 0 {
                    cell.set_style(used.new_id(id));
                }
            }
        }
        self.style_epoch += 1;
    }

    /// 检查内部约定，测试和差分测试用（[`crate::Terminal::check_invariants`]）。
    #[cfg(test)]
    pub(crate) fn check(&self) {
        self.check_with(true);
    }

    /// 同 [`Page::check`]；`free_slots` 为 false 时不扫空闲槽位是不是空白。这一项要扫几乎整页（每页
    /// 预分配约 6 万格），差分测试每次比较都扫的话 reflow 套件慢 10 倍，所以差分测试默认不扫。
    #[cfg(any(test, feature = "invariants"))]
    pub(crate) fn check_with(&self, free_slots: bool) {
        self.styles.check();
        let cols = self.cols as usize;
        // 行和空闲表合起来正好占满 cap 个槽位：每个偏移都是整槽、不越界、不重复，个数等于 cap。
        let mut seen = vec![false; self.cap as usize];
        for off in self
            .rows
            .iter()
            .map(|r| r.off)
            .chain(self.free.iter().copied())
        {
            let slot = off as usize / cols;
            assert!(
                (off as usize).is_multiple_of(cols) && slot < seen.len() && !seen[slot],
                "槽位 {off} 重复或不对齐"
            );
            seen[slot] = true;
        }
        assert_eq!(self.rows.len() + self.free.len(), seen.len(), "槽位丢失");
        for &off in self.free.iter().filter(|_| free_slots) {
            assert!(
                self.cells[off as usize..off as usize + cols]
                    .iter()
                    .all(|c| c.is_blank()),
                "空闲槽位不是空白"
            );
        }
        let mut graphemes = 0;
        let mut links = 0;
        for row in &self.rows {
            assert!(row.len() <= cols, "len 超过列数");
            let cells = self.cells(row);
            assert!(
                cells[row.len()..].iter().all(|c| c.is_blank()),
                "len 之后有非空格子"
            );
            // len 之后全是 0，没有标记，只看 len 以内。只查带标记的格子在表里有项，再比项数：每个带标记
            // 的格子对应表里不同的项，项数相等就说明表里没有别的项（孤儿）。比逐格查两次哈希表快得多，
            // 差分测试每次比较都要查一遍。
            for (col, cell) in cells[..row.len()].iter().enumerate() {
                assert!((cell.style() as usize) <= self.styles.len(), "样式 id 越界");
                let off = row.off + col as u32;
                if cell.tag() == ContentTag::Grapheme {
                    let extra = self.side.graphemes.get(&off);
                    let n = extra.map_or(0, |e| e.as_str().chars().count());
                    assert!(n > 0, "grapheme 标记的格子在表里没有项");
                    assert!(n < MAX_GRAPHEME_CODEPOINTS, "grapheme 项有 {n} 个码点");
                    graphemes += 1;
                    assert!(
                        row.flags.contains(RowFlags::GRAPHEME),
                        "有 grapheme 的行没有标志"
                    );
                }
                if cell.has_link() {
                    assert!(
                        self.side.links.contains_key(&off),
                        "超链接标记的格子在表里没有项"
                    );
                    links += 1;
                    assert!(row.flags.contains(RowFlags::LINK), "有超链接的行没有标志");
                }
                match cell.wide() {
                    super::Wide::Wide => assert!(
                        col + 1 < cols && cells[col + 1].wide() == super::Wide::SpacerTail,
                        "宽字符后面不是 spacer"
                    ),
                    super::Wide::SpacerTail => assert!(
                        col > 0 && cells[col - 1].wide() == super::Wide::Wide,
                        "孤立的 spacer"
                    ),
                    // 宽字符在最后一列放不下、折到下一行时才写 spacer head。没有证明过各条路径（resize、
                    // 边距、reflow）都守住这一条，靠断言兜底：触发了要么是那条路径有 bug，要么是这条约定
                    // 写错了。
                    super::Wide::SpacerHead => assert!(
                        col == cols - 1 && row.flags.contains(RowFlags::WRAPPED),
                        "spacer head 不在软换行行的最后一列（第 {col} 列）"
                    ),
                    _ => {}
                }
            }
        }
        assert_eq!(
            graphemes,
            self.side.graphemes.len(),
            "grapheme 表里有孤儿项"
        );
        assert_eq!(links, self.side.links.len(), "超链接表里有孤儿项");
    }
}

/// 样式表满了以后，两次压缩之间至少隔这么多次登记失败（压缩一次要扫整页，这样摊下来
/// 每次失败只多几十次操作）。
const STYLE_BACKOFF: u32 = 4096;

/// 一个 grapheme cluster 最多保留的码点数（含首码点）。最长的标准 emoji ZWJ 序列是 10 个码点。
pub(crate) const MAX_GRAPHEME_CODEPOINTS: usize = 32;

/// 一行的可写视图：格子、行元数据和本页的旁表。
pub(crate) struct RowMut<'a> {
    pub(crate) cells: &'a mut [Cell],
    pub(crate) row: &'a mut Row,
    side: &'a mut Side,
    off: u32,
}

impl RowMut<'_> {
    /// 写一格。会清掉这一格原来的 grapheme 和超链接。
    #[inline]
    pub(crate) fn set(&mut self, col: usize, cell: Cell) {
        let old = self.cells[col];
        if old.tag() == ContentTag::Grapheme || old.has_link() {
            self.side.remove(self.off + col as u32, old);
        }
        self.cells[col] = cell;
        if !cell.is_blank() && col >= self.row.len() {
            self.row.len = col as u16 + 1;
        }
    }

    /// 直接写过 `cells[..end]` 之后调用，更新 `len`。
    #[inline]
    pub(crate) fn extend_len(&mut self, end: usize) {
        if end > self.row.len() {
            self.row.len = end as u16;
        }
    }

    /// 本行有没有旁表数据（有的话不能直接覆盖 `cells`，要走 `set`）。
    #[inline]
    pub(crate) fn has_side(&self) -> bool {
        self.row.flags.intersects(RowFlags::SIDE)
    }

    /// 把 `[from, to)` 填成 `fill`（空白或只有背景色的格子）。
    pub(crate) fn fill(&mut self, from: usize, to: usize, fill: Cell) {
        let to = to.min(self.cells.len());
        if from >= to {
            return;
        }
        let len = self.row.len();
        // 空白填到 len 之后没有意义，那里本来就是空白。
        let end = if fill.is_blank() { to.min(len) } else { to };
        if self.has_side() {
            self.drop_side(from, end.min(len));
        }
        if from < end {
            self.cells[from..end].fill(fill);
        }
        if fill.is_blank() {
            if to >= len && from < len {
                self.row.len = from as u16;
            }
        } else if to > len {
            self.row.len = to as u16;
        }
    }

    /// 同 [`RowMut::fill`]，但跳过受保护的格子（libghostty 的 `clearUnprotectedCells`）。很少走到，不内联：
    /// 内联进 EL、ED 会把不看保护的快路径撑大（ED 微基准多 2.5% 指令）。
    #[cold]
    #[inline(never)]
    pub(crate) fn fill_unprotected(&mut self, from: usize, to: usize, fill: Cell) {
        let to = to.min(self.cells.len());
        let mut x = from;
        while x < to {
            if self.cells[x].is_protected() {
                x += 1;
                continue;
            }
            let start = x;
            while x < to && !self.cells[x].is_protected() {
                x += 1;
            }
            self.fill(start, x, fill);
        }
    }

    /// 同 `fill`；`protect` 时跳过受保护的格子。
    #[inline]
    pub(crate) fn erase(&mut self, from: usize, to: usize, fill: Cell, protect: bool) {
        if protect {
            self.fill_unprotected(from, to, fill);
        } else {
            self.fill(from, to, fill);
        }
    }

    /// 把 `[from, to)` 往右挪 `n` 格（右边挪出去的丢掉），空出来的用 `fill` 补。ICH 用。
    pub(crate) fn shift_right(&mut self, from: usize, to: usize, n: usize, fill: Cell) {
        let n = n.min(to - from);
        if self.has_side() {
            self.drop_side(to - n, to);
            self.move_side(from, to - n, n as i64);
        }
        self.cells.copy_within(from..to - n, from + n);
        let len = self.row.len();
        if len > from {
            self.row.len = (len + n).min(to).max(len) as u16;
        }
        // 挪出来的空位已经没有旁表数据了，先清掉格子再填，避免 fill 误删挪过去的项。
        self.cells[from..from + n].fill(Cell::BLANK);
        self.fill(from, from + n, fill);
    }

    /// 把 `[from + n, to)` 往左挪到 `from`，右边空出来的用 `fill` 补。DCH 用。
    pub(crate) fn shift_left(&mut self, from: usize, to: usize, n: usize, fill: Cell) {
        let n = n.min(to - from);
        if self.has_side() {
            self.drop_side(from, from + n);
            self.move_side(from + n, to, -(n as i64));
        }
        self.cells.copy_within(from + n..to, from);
        self.cells[to - n..to].fill(Cell::BLANK);
        self.fill(to - n, to, fill);
    }

    fn drop_side(&mut self, from: usize, to: usize) {
        for col in from..to {
            self.side.remove(self.off + col as u32, self.cells[col]);
        }
    }

    fn move_side(&mut self, from: usize, to: usize, delta: i64) {
        // 先全部取出再放回，避免往同一个方向挪时覆盖还没挪走的项。
        let mut graphemes = Vec::new();
        let mut links = Vec::new();
        for col in from..to {
            let off = self.off + col as u32;
            let cell = self.cells[col];
            if cell.tag() == ContentTag::Grapheme
                && let Some(s) = self.side.graphemes.remove(&off)
            {
                graphemes.push((col, s));
            }
            if cell.has_link()
                && let Some(id) = self.side.links.remove(&off)
            {
                links.push((col, id));
            }
        }
        let to_off = |col: usize| (self.off as i64 + col as i64 + delta) as u32;
        for (col, s) in graphemes {
            self.side.graphemes.insert(to_off(col), s);
        }
        for (col, id) in links {
            self.side.links.insert(to_off(col), id);
        }
    }

    /// 给 `col` 上的字符追加一个码点（组合字符、VS16、ZWJ 序列……）。
    ///
    /// 一个 cluster 最多 [`MAX_GRAPHEME_CODEPOINTS`] 个码点，多出来的丢掉：否则一个格子可以挂
    /// 任意长的组合字符，内存不受 scrollback 字节上限约束，快照里的文本长度也会超出 u16。返回
    /// `c` 有没有存进去。
    pub(crate) fn append_grapheme(&mut self, col: usize, c: char) -> bool {
        let extra = self
            .side
            .graphemes
            .entry(self.off + col as u32)
            .or_default();
        if !extra.push(c) {
            if extra.is_empty() {
                self.side.graphemes.remove(&(self.off + col as u32));
            }
            return false;
        }
        self.cells[col].mark_grapheme();
        self.row.flags.insert(RowFlags::GRAPHEME);
        true
    }

    /// 给 `col`（已经写好字符）挂上超链接。行的 len 推到这一格：默认样式的空格子（例如右边距上的
    /// 占位格）`set` 时不推 len，不推的话清行时漏掉它，链接留在旁表里。
    #[inline]
    pub(crate) fn set_link(&mut self, col: usize, id: u32) {
        self.cells[col].set_link_bit(true);
        self.side.links.insert(self.off + col as u32, id);
        self.row.flags.insert(RowFlags::LINK);
        self.extend_len(col + 1);
    }

    /// `col` 上首码点之后的其余码点。
    pub(crate) fn grapheme_extra(&self, col: usize) -> Option<&str> {
        self.side
            .graphemes
            .get(&(self.off + col as u32))
            .map(Extra::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Style, Wide};
    use super::*;
    use sotty_core::Color;

    /// 交接导入的常驻页：容量大得离谱（2048 列 × 65535 行，1 GiB 的格子）时返回 Err，不按它分配。
    #[test]
    fn import_refuses_a_huge_capacity() {
        let p = Page::new(2048, 2, 1);
        let live = |cap: u16| {
            let mut out = Out::default();
            p.pack().export(&mut out);
            out.u(cap.into());
            out.u(p.styles.cap() as u64);
            out.u(0);
            Page::import_live(&mut In::new(&out.buf), 2).map(|page| page.cap)
        };
        assert_eq!(live(2).ok(), Some(2));
        assert!(live(u16::MAX).is_err());
    }

    /// 新页的格子来自新映射的页（全 0），不逐格写：每一格都必须是空格子，而且是 `Cell::BLANK`。
    /// 写过以后丢掉、再建同样大小的页，拿到的也是全新的空页。
    #[test]
    fn fresh_pages_are_blank_without_writing_them() {
        for _ in 0..2 {
            let mut p = Page::new(80, 750, 1);
            assert!(p.cells.iter().all(|c| *c == Cell::BLANK && c.is_empty()));
            for _ in 0..750 {
                p.push_blank_row();
            }
            for i in 0..750 {
                p.row_mut(i).fill(0, 80, Cell::new('x', Wide::Narrow, 0));
            }
            assert!(p.cells.iter().all(|c| c.has_text()));
        }
    }

    /// 格子数组按实际在用的页算（scrollback 上限和 `memory_stats` 都是），不按元素个数：一页 7 列 3 行
    /// 只有 168 字节，算的是整页。
    #[cfg(unix)]
    #[test]
    fn cells_count_whole_pages() {
        let p = Page::new(7, 3, 1);
        let used = p.cells.used_bytes();
        assert!(used >= 4096 && used > 7 * 3 * size_of::<Cell>(), "{used}");
        let rows = p.rows.capacity() * size_of::<Row>() + p.free.capacity() * size_of::<u32>();
        assert_eq!(p.capacity_bytes()[0], used + rows);
        assert_eq!(
            p.bytes(),
            used + rows + p.styles.accounted_bytes() + p.side.accounted_bytes(p.room())
        );
    }

    /// 从 pool 拿回来重用的页（`reset` 以后表清空、容量留着）和新页写同样的内容，记的账一样：不然
    /// scrollback 留多少行要看 pool 里有没有页。`settle` 以后实际占的内存不比账多。
    #[test]
    fn a_reused_page_counts_like_a_new_one() {
        let style = |i: u8| Style {
            fg: Color::indexed(i),
            ..Style::default()
        };
        // 登记 `styles` 种样式，3 行里每行前 `marks` 格带组合字符。
        let fill = |p: &mut Page, styles: u8, marks: usize| {
            for i in 0..styles {
                p.intern_style(&style(i));
            }
            for _ in 0..3 {
                let y = p.push_blank_row();
                let mut r = p.row_mut(y);
                for x in 0..marks {
                    r.set(x, Cell::new('e', Wide::Narrow, 0));
                    r.append_grapheme(x, '\u{301}');
                }
            }
        };
        for n in [0, 3, 31, 32, 33, 56, 57, 100, 200] {
            let mut reused = Page::new(80, 3, 1);
            fill(&mut reused, 200, 80);
            reused.reset(2);
            fill(&mut reused, n, n as usize % 7);
            let mut fresh = Page::new(80, 3, 3);
            fill(&mut fresh, n, n as usize % 7);
            assert_eq!(reused.bytes(), fresh.bytes(), "{n} styles");
            for p in [&mut reused, &mut fresh] {
                assert_eq!(p.settle(), p.bytes());
                assert!(p.bytes() >= p.capacity_bytes().iter().sum(), "{n} styles");
            }
        }
    }

    #[test]
    fn rows_and_slots() {
        let mut p = Page::new(4, 3, 1);
        let a = p.push_blank_row();
        let b = p.push_blank_row();
        p.row_mut(a).set(0, Cell::new('a', Wide::Narrow, 0));
        p.row_mut(b).set(2, Cell::new('b', Wide::Narrow, 0));
        assert_eq!((p.rows[a].len(), p.rows[b].len()), (1, 3));
        p.rows.swap(a, b);
        assert_eq!(p.cells(&p.rows[0])[2].codepoint(), Some('b'));
        p.check();
        p.truncate(1);
        assert_eq!(p.rows.len(), 1);
        p.check();
        p.reset(2);
        assert!(p.rows.is_empty());
        p.check();
    }

    /// 只有样式的格子换算成 id 0（样式表装不下）时，写进去是全 0，`len` 和逐格 `put` 一样不算它们。
    #[test]
    fn put_run_len_follows_written_cells() {
        let cells = [
            Cell::new('a', Wide::Narrow, 0),
            Cell::BLANK.with_style(5),
            Cell::BLANK.with_style(5),
        ];
        let mut p = Page::new(6, 2, 1);
        let (i, j) = (p.push_blank_row(), p.push_blank_row());
        assert_eq!(p.put_run(i, 1, &cells, |_, _| 0), 3);
        for (k, &c) in cells.iter().enumerate() {
            p.put(j, 1 + k, c.with_style(0));
        }
        assert_eq!((p.rows[i].len(), p.rows[j].len()), (2, 2));
        p.check();
    }

    #[test]
    fn fill_tracks_len() {
        let mut p = Page::new(10, 1, 1);
        let i = p.push_blank_row();
        let mut r = p.row_mut(i);
        for c in 0..6 {
            r.set(c, Cell::new('x', Wide::Narrow, 0));
        }
        r.fill(4, 10, Cell::BLANK);
        assert_eq!(r.row.len(), 4);
        r.fill(2, 8, Cell::bg(Color::indexed(1)));
        assert_eq!(r.row.len(), 8);
        p.check();
    }

    #[test]
    fn graphemes_follow_shifts() {
        let mut p = Page::new(6, 1, 1);
        let i = p.push_blank_row();
        let mut r = p.row_mut(i);
        r.set(1, Cell::new('e', Wide::Narrow, 0));
        r.append_grapheme(1, '\u{301}');
        r.shift_right(0, 6, 2, Cell::BLANK);
        assert_eq!(r.grapheme_extra(3), Some("\u{301}"));
        assert_eq!(r.cells[3].codepoint(), Some('e'));
        r.shift_left(0, 6, 3, Cell::BLANK);
        assert_eq!(r.grapheme_extra(0), Some("\u{301}"));
        p.check();
    }

    #[test]
    fn inline_and_heap_graphemes_survive_moves() {
        // 家庭簇首码点之后 21 字节（内联），英格兰旗之后 24 字节（在堆上）。
        let family = "\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}";
        let flag = "\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}";
        let mut p = Page::new(8, 1, 1);
        let i = p.push_blank_row();
        let mut r = p.row_mut(i);
        // 宽度和这里测的无关，都按单宽写，省掉 spacer。
        r.set(1, Cell::new('\u{1f468}', Wide::Narrow, 0));
        r.set(3, Cell::new('\u{1f3f4}', Wide::Narrow, 0));
        for (col, s) in [(1, family), (3, flag)] {
            assert!(s.chars().all(|c| r.append_grapheme(col, c)));
        }
        let heap = |p: &Page| {
            p.side
                .graphemes
                .values()
                .map(Extra::heap_bytes)
                .sum::<usize>()
        };
        assert_eq!((p.side.graphemes.len(), heap(&p)), (2, flag.len()));
        let mut r = p.row_mut(i);
        r.shift_right(0, 8, 2, Cell::BLANK);
        assert_eq!(
            (r.grapheme_extra(3), r.grapheme_extra(5)),
            (Some(family), Some(flag))
        );
        r.shift_left(0, 8, 3, Cell::BLANK);
        assert_eq!(
            (r.grapheme_extra(0), r.grapheme_extra(2)),
            (Some(family), Some(flag))
        );
        p.check();
        let row = p.rows[i];
        let mut q = Page::new(8, 1, 2);
        q.copy_row_from(&p, &row);
        assert_eq!(q.grapheme_extra(&q.rows[0], 0), Some(family));
        assert_eq!(q.grapheme_extra(&q.rows[0], 2), Some(flag));
        q.check();
        // 覆盖掉格子，表项跟着删掉。
        let mut r = p.row_mut(i);
        r.set(0, Cell::new('a', Wide::Narrow, 0));
        r.set(2, Cell::new('b', Wide::Narrow, 0));
        assert!(p.side.graphemes.is_empty());
        p.check();
    }

    /// 缩到实际行数时，占着界外槽位的行挪进界内的空槽位，格子、grapheme、超链接都跟着走。
    #[test]
    fn shrink_moves_rows_out_of_dropped_slots() {
        let mut p = Page::new(6, 4, 1);
        for _ in 0..4 {
            p.push_blank_row();
        }
        {
            let mut r = p.row_mut(3);
            for (col, c) in "abcde".chars().enumerate() {
                r.set(col, Cell::new(c, Wide::Narrow, 0));
            }
            r.append_grapheme(4, '\u{301}');
            r.set_link(0, 7);
        }
        // 第 1 行和第 3 行交换槽位，再去掉后两行：留下的第 1 行占着最后一个槽位。
        p.rows.swap(1, 3);
        p.truncate(2);
        p.check();
        p.shrink_to_rows();
        p.check();
        assert_eq!(p.cap(), 2);
        let row = p.rows[1];
        let text: String = p.cells(&row).iter().filter_map(|c| c.codepoint()).collect();
        assert_eq!(text, "abcde");
        assert_eq!(p.grapheme_extra(&row, 4), Some("\u{301}"));
        assert_eq!(p.link(&row, 0), Some(7));
    }

    #[test]
    fn links_follow_shifts_and_copies() {
        let mut p = Page::new(6, 2, 1);
        let i = p.push_blank_row();
        let mut r = p.row_mut(i);
        for col in 0..3 {
            r.set(col, Cell::new('l', Wide::Narrow, 0));
            r.set_link(col, 7);
        }
        r.shift_right(1, 6, 2, Cell::BLANK);
        assert_eq!(
            (0..6).map(|c| r.cells[c].has_link()).collect::<Vec<_>>(),
            [true, false, false, true, true, false]
        );
        r.set(3, Cell::new('x', Wide::Narrow, 0));
        r.shift_left(0, 6, 1, Cell::BLANK);
        let row = p.rows[i];
        assert_eq!(
            (0..6).map(|c| p.link(&row, c)).collect::<Vec<_>>(),
            [None, None, None, Some(7), None, None]
        );
        p.check();
        let mut q = Page::new(6, 1, 2);
        q.copy_row_from(&p, &row);
        assert_eq!(q.link(&q.rows[0], 3), Some(7));
        q.check();
        assert_eq!(q.link_ids().collect::<Vec<_>>(), [7]);
        p.clear_row(i);
        p.check();
    }

    #[test]
    fn copy_between_pages_remaps_styles() {
        let mut a = Page::new(4, 2, 1);
        let mut b = Page::new(4, 2, 2);
        let red = Style {
            fg: Color::indexed(1),
            ..Style::default()
        };
        let blue = Style {
            fg: Color::indexed(4),
            ..Style::default()
        };
        b.intern_style(&blue);
        let id = a.intern_style(&red);
        let i = a.push_blank_row();
        let mut r = a.row_mut(i);
        r.set(0, Cell::new('x', Wide::Narrow, id));
        r.append_grapheme(0, '\u{301}');
        let row = a.rows[i];
        b.copy_row_from(&a, &row);
        let cell = b.cells(&b.rows[0])[0];
        assert_eq!(b.styles.get(cell.style()), red);
        assert_eq!(b.grapheme_extra(&b.rows[0], 0), Some("\u{301}"));
        b.check();
    }

    /// 换页时把历史行拷进新页（`copy_rows_from`）：只带走这些行用到的样式，id 换算成新页的，旁表
    /// 跟着走；样式比新页的初始容量多时扩容，不退回默认样式。
    #[test]
    fn copy_rows_keeps_only_used_styles() {
        let fg = |n| Style {
            fg: Color::indexed(n),
            ..Style::default()
        };
        let mut a = Page::new(4, 3, 1);
        let (red, green, blue) = (
            a.intern_style(&fg(1)),
            a.intern_style(&fg(2)),
            a.intern_style(&fg(4)),
        );
        for _ in 0..3 {
            a.push_blank_row();
        }
        {
            let mut r = a.row_mut(0);
            r.set(0, Cell::new('x', Wide::Narrow, blue));
            r.set(1, Cell::new('y', Wide::Narrow, red));
            r.append_grapheme(1, '\u{301}');
            r.set_link(0, 7);
        }
        a.row_mut(1).set(0, Cell::new('z', Wide::Narrow, red));
        a.row_mut(2).set(0, Cell::new('w', Wide::Narrow, green));
        let mut b = Page::new(4, 2, 2);
        b.copy_rows_from(&a, &a.rows[..2], &mut Vec::new());
        b.check();
        assert_eq!(b.styles.len(), 2, "第 3 行的 green 不跟过来");
        let style = |p: &Page, i: usize, col: usize| p.styles.get(p.cells(&p.rows[i])[col].style());
        assert_eq!(
            [style(&b, 0, 0), style(&b, 0, 1), style(&b, 1, 0)],
            [fg(4), fg(1), fg(1)]
        );
        assert_eq!(b.grapheme_extra(&b.rows[0], 1), Some("\u{301}"));
        assert_eq!(b.link(&b.rows[0], 0), Some(7));

        let mut a = Page::new(300, 1, 1);
        let i = a.push_blank_row();
        for col in 0..300 {
            let id = a.intern_style(&Style {
                fg: Color::rgb(sotty_core::Rgb::new(col as u8, (col >> 8) as u8, 0)),
                ..Style::default()
            });
            a.row_mut(i).set(col, Cell::new('x', Wide::Narrow, id));
        }
        assert_eq!(a.styles.len(), 300);
        let mut b = Page::new(300, 1, 2);
        b.copy_rows_from(&a, &a.rows[..1], &mut Vec::new());
        b.check();
        assert_eq!(b.styles.len(), 300);
        for col in 0..300 {
            assert_eq!(style(&b, 0, col), style(&a, 0, col));
        }
    }

    #[test]
    fn compaction_frees_unused_styles() {
        let mut p = Page::new(2, 1, 1);
        let i = p.push_blank_row();
        for n in 0..=255u8 {
            let id = p.intern_style(&Style {
                fg: Color::indexed(n),
                ..Style::default()
            });
            p.row_mut(i).set(0, Cell::new('x', Wide::Narrow, id));
        }
        // 第 257 种：表满，压缩后只剩正在用的那一种。
        let id = p.intern_style(&Style {
            bg: Color::indexed(1),
            ..Style::default()
        });
        assert_eq!(p.styles.len(), 2);
        assert_eq!(p.style_epoch, 1);
        let kept = p.cells(&p.rows[i])[0].style();
        assert_eq!(p.styles.get(kept).fg, Color::indexed(255));
        assert_ne!(id, kept);
        p.check();
    }
}
