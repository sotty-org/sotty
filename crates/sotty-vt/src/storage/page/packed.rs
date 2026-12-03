//! 压着的历史页：格子、样式表和旁表编码成一段字节，行元数据照旧常驻（`docs/design/sotty-vt-compress.md`）。
//!
//! `data` 的格式，整数都是 LEB128 变长整数：
//! - 样式表：个数，然后按 id 顺序每个样式的前景、背景、下划线颜色和标志位。解出来 id 不变，格子里的
//!   样式 id 原样用。
//! - 每行 `len` 格（压缩时收紧到最后一个非 0 格），分成高 40 位（种类、宽窄、标记、语义区、样式 id）
//!   相同的段：段长、高 40 位，然后段里每格的低 24 位（码点、调色板索引或 RGB）。格子按位原样存，
//!   任何值都能还原，不经过 `char`。
//! - grapheme：个数，每项的行、列、UTF-8 字节数和字节。
//! - 超链接：个数，每项的行、列和 id。

use sotty_core::{CellFlags, Color, ColorKind, Rgb};

use super::super::Style;
use super::super::cell::{Cell, ContentTag};
use super::super::extra::Extra;
use super::{Page, Row, RowFlags};
use crate::handoff::{self, In, Out};
use crate::storage::style::MAX_STYLE_CAP;

/// 格子的低 24 位：内容。
const CONTENT_BITS: u32 = 24;

pub(crate) struct Packed {
    serial: u64,
    style_epoch: u32,
    cols: u16,
    /// 行元数据：第 `i` 行的 `off` 是 `i × cols`，`len` 收紧到最后一个非 0 格。解出来的页的行和这里
    /// 一一对得上。提示符跳转、软换行这些只看标志的地方不用解码。
    pub(crate) rows: Vec<Row>,
    /// 每行的 [`Page::text_end`]：低 16 位是格数，第 16 位是行尾是 spacer head。
    text_end: Box<[u32]>,
    /// 用到的超链接 id，去过重。
    link_ids: Box<[u32]>,
    link_cells: u32,
    data: Box<[u8]>,
}

impl Page {
    /// 编码成压着的页。页本身不变。
    pub(crate) fn pack(&self) -> Packed {
        let cols = self.cols as usize;
        let written: usize = self.rows.iter().map(Row::len).sum();
        let mut out = Vec::with_capacity(written + self.rows.len() * 3 + 64);
        put(&mut out, self.styles.len() as u64);
        for id in 1..=self.styles.len() {
            put_style(&mut out, &self.styles.get(id as u16));
        }
        let mut rows = Vec::with_capacity(self.rows.len());
        let mut text_end = Vec::with_capacity(self.rows.len());
        let mut graphemes = Vec::new();
        let mut links = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let cells = &self.cells(row)[..row.len()];
            let len = cells
                .iter()
                .rposition(|c| !c.is_blank())
                .map_or(0, |p| p + 1);
            let (n, spacer) = self.text_end(row);
            text_end.push(n as u32 | u32::from(spacer) << 16);
            rows.push(Row {
                off: (i * cols) as u32,
                len: len as u16,
                flags: row.flags,
            });
            let mut x = 0;
            while x < len {
                let head = cells[x].bits() >> CONTENT_BITS;
                let end = cells[x..len]
                    .iter()
                    .position(|c| c.bits() >> CONTENT_BITS != head)
                    .map_or(len, |p| x + p);
                put(&mut out, (end - x) as u64);
                put(&mut out, head);
                for c in &cells[x..end] {
                    put(&mut out, c.bits() & ((1 << CONTENT_BITS) - 1));
                }
                x = end;
            }
            if row.flags.intersects(RowFlags::SIDE) {
                for (col, c) in cells[..len].iter().enumerate() {
                    if c.tag() == ContentTag::Grapheme
                        && let Some(e) = self.grapheme_extra(row, col)
                    {
                        graphemes.push((i, col, e));
                    }
                    if c.has_link()
                        && let Some(id) = self.link(row, col)
                    {
                        links.push((i, col, id));
                    }
                }
            }
        }
        put(&mut out, graphemes.len() as u64);
        for &(i, col, e) in &graphemes {
            put(&mut out, i as u64);
            put(&mut out, col as u64);
            put(&mut out, e.len() as u64);
            out.extend_from_slice(e.as_bytes());
        }
        put(&mut out, links.len() as u64);
        for &(i, col, id) in &links {
            put(&mut out, i as u64);
            put(&mut out, col as u64);
            put(&mut out, id as u64);
        }
        let mut link_ids: Vec<u32> = links.iter().map(|&(_, _, id)| id).collect();
        link_ids.sort_unstable();
        link_ids.dedup();
        Packed {
            serial: self.serial,
            style_epoch: self.style_epoch,
            cols: self.cols,
            rows,
            text_end: text_end.into_boxed_slice(),
            link_ids: link_ids.into_boxed_slice(),
            link_cells: links.len() as u32,
            data: out.into_boxed_slice(),
        }
    }
}

impl Packed {
    /// 解成常驻的页，容量正好是行数。
    pub(crate) fn unpack(&self) -> Page {
        let mut page = Page::new(self.cols, self.rows.len() as u16, self.serial);
        self.decode_into(&mut page);
        page
    }

    /// 解进 `scratch`：列数一样、装得下就清空了复用，否则换一个临时页（[`Page::new_heap`]）。
    pub(crate) fn unpack_into<'a>(&self, scratch: &'a mut Option<Page>) -> &'a Page {
        let n = self.rows.len();
        match scratch {
            Some(p) if p.cols == self.cols && p.cap as usize >= n => p.reset(self.serial),
            _ => *scratch = Some(Page::new_heap(self.cols, n as u16, self.serial)),
        }
        let page = scratch.as_mut().unwrap();
        self.decode_into(page);
        page
    }

    /// `page` 是空的、列数一样、装得下。
    pub(super) fn decode_into(&self, page: &mut Page) {
        debug_assert!(page.rows.is_empty() && page.cols == self.cols);
        page.style_epoch = self.style_epoch;
        let mut r = Reader {
            data: &self.data,
            at: 0,
        };
        for _ in 0..r.get() {
            page.styles.adopt(r.style());
        }
        for row in &self.rows {
            let i = page.push_blank_row();
            debug_assert_eq!(page.rows[i].off, row.off, "行的槽位和压缩前的编号对不上");
            page.rows[i] = *row;
            let off = row.off as usize;
            let cells = &mut page.cells[off..off + row.len()];
            let mut x = 0;
            while x < cells.len() {
                let run = r.get() as usize;
                let head = r.get() << CONTENT_BITS;
                for c in &mut cells[x..x + run] {
                    *c = Cell::from_bits(head | r.get());
                }
                x += run;
            }
        }
        for _ in 0..r.get() {
            let off = self.off(r.get(), r.get());
            let n = r.get() as usize;
            let s = std::str::from_utf8(r.bytes(n)).expect("grapheme 不是 UTF-8");
            page.side.graphemes.insert(off, Extra::from_str(s));
        }
        for _ in 0..r.get() {
            let off = self.off(r.get(), r.get());
            page.side.links.insert(off, r.get() as u32);
        }
        debug_assert_eq!(r.at, self.data.len(), "没有读完");
    }

    fn off(&self, row: u64, col: u64) -> u32 {
        self.rows[row as usize].off + col as u32
    }

    /// 第 `i` 行的 [`Page::text_end`]。
    pub(crate) fn text_end(&self, i: usize) -> (usize, bool) {
        let v = self.text_end[i];
        ((v & 0xffff) as usize, v >> 16 != 0)
    }

    pub(crate) fn link_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.link_ids.iter().copied()
    }

    pub(crate) fn link_cells(&self) -> usize {
        self.link_cells as usize
    }

    pub(crate) fn cols(&self) -> u16 {
        self.cols
    }

    /// 实际占的内存。
    pub(crate) fn heap_bytes(&self) -> usize {
        self.data.len()
            + self.rows.capacity() * size_of::<Row>()
            + (self.text_end.len() + self.link_ids.len()) * size_of::<u32>()
    }
}

fn put(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_color(out: &mut Vec<u8>, c: Color) {
    match c.kind() {
        ColorKind::Default => out.push(0),
        ColorKind::Indexed(i) => out.extend_from_slice(&[1, i]),
        ColorKind::Rgb(c) => out.extend_from_slice(&[2, c.r, c.g, c.b]),
    }
}

fn put_style(out: &mut Vec<u8>, s: &Style) {
    put_color(out, s.fg);
    put_color(out, s.bg);
    put_color(out, s.underline_color);
    put(out, s.flags.bits() as u64);
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn get(&mut self) -> u64 {
        let (mut v, mut shift) = (0u64, 0);
        loop {
            let b = self.data[self.at];
            self.at += 1;
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return v;
            }
            shift += 7;
        }
    }

    fn bytes(&mut self, n: usize) -> &[u8] {
        let s = &self.data[self.at..self.at + n];
        self.at += n;
        s
    }

    fn color(&mut self) -> Color {
        match self.bytes(1)[0] {
            0 => Color::DEFAULT,
            1 => Color::indexed(self.bytes(1)[0]),
            _ => {
                let c = self.bytes(3);
                Color::rgb(Rgb::new(c[0], c[1], c[2]))
            }
        }
    }

    fn style(&mut self) -> Style {
        Style {
            fg: self.color(),
            bg: self.color(),
            underline_color: self.color(),
            flags: CellFlags::from_bits_retain(self.get() as u16),
        }
    }
}

/// 导出、导入（`crate::handoff`）：压着的页原样交，不解码。
impl Packed {
    /// 除了 `serial`（进程内的编号）以外的全部字段。行的 `off` 是 `i × cols`，不写。
    pub(crate) fn export(&self, out: &mut Out) {
        out.u(self.style_epoch.into());
        out.u(self.cols.into());
        out.u(self.rows.len() as u64);
        for (row, &end) in self.rows.iter().zip(self.text_end.iter()) {
            out.u(row.len.into());
            out.u(row.flags.0.into());
            out.u(end.into());
        }
        out.u(self.link_ids.len() as u64);
        for &id in self.link_ids.iter() {
            out.u(id.into());
        }
        out.u(self.link_cells.into());
        out.bytes(&self.data);
    }

    /// [`Packed::export`] 的逆过程。`data` 先整个走一遍查过（[`Packed::verify`]），以后解码不会因为
    /// 导入的字节不对而 panic。
    pub(crate) fn import(r: &mut In, serial: u64) -> handoff::Result<Packed> {
        let style_epoch = r.u32()?;
        let cols = r.u16()?;
        let n = r.u16()? as usize;
        let mut rows = Vec::with_capacity(n);
        let mut text_end = Vec::with_capacity(n);
        for i in 0..n {
            let len = r.u16()?;
            let flags = RowFlags(r.u8()?);
            let end = r.u32()?;
            if len > cols || end & 0xffff > u32::from(cols) || end >> 17 != 0 {
                return handoff::corrupt("packed row out of range");
            }
            rows.push(Row {
                off: (i * cols as usize) as u32,
                len,
                flags,
            });
            text_end.push(end);
        }
        let ids = r.usize()?;
        let mut link_ids = Vec::with_capacity(ids.min(n * cols as usize));
        for _ in 0..ids {
            link_ids.push(r.u32()?);
        }
        let link_cells = r.u32()?;
        let data = r.bytes()?.into();
        let p = Packed {
            serial,
            style_epoch,
            cols,
            rows,
            text_end: text_end.into_boxed_slice(),
            link_ids: link_ids.into_boxed_slice(),
            link_cells,
            data,
        };
        p.verify()?;
        Ok(p)
    }

    /// 按 [`Packed::decode_into`] 的读法把 `data` 走一遍，不写格子：段长、样式 id、grapheme 和超链接的
    /// 位置都在范围里，正好读完。
    fn verify(&self) -> handoff::Result<()> {
        let mut r = In::new(&self.data);
        let styles = r.upto(MAX_STYLE_CAP as u64)?;
        // 样式表要求表里的样式互不相同、没有默认样式（`StyleTable::adopt`）。
        // 页里样式多时这张表每页都建一次：用 Fx，不用 std 的 SipHash（量过占导入的一成多）。
        let mut seen = std::collections::HashSet::with_capacity_and_hasher(
            styles as usize,
            super::super::fxhash::FxBuild::default(),
        );
        for _ in 0..styles {
            let mut color = || {
                Ok(match r.raw(1)?[0] {
                    0 => Color::DEFAULT,
                    1 => Color::indexed(r.raw(1)?[0]),
                    2 => {
                        let c = r.raw(3)?;
                        Color::rgb(Rgb::new(c[0], c[1], c[2]))
                    }
                    _ => return handoff::corrupt("bad color"),
                })
            };
            let style = Style {
                fg: color()?,
                bg: color()?,
                underline_color: color()?,
                flags: CellFlags::from_bits_retain(r.u16()?),
            };
            if style.is_default() || !seen.insert(style) {
                return handoff::corrupt("style table has a default or repeated style");
            }
        }
        for row in &self.rows {
            let mut x = 0;
            while x < row.len() {
                let run = r.usize()?;
                let head = r.u()?;
                if run == 0 || run > row.len() - x || head >> 40 != 0 {
                    return handoff::corrupt("bad cell run");
                }
                if (head >> (32 - CONTENT_BITS)) & 0xffff > styles {
                    return handoff::corrupt("style id out of range");
                }
                for _ in 0..run {
                    r.upto((1 << CONTENT_BITS) - 1)?;
                }
                x += run;
            }
        }
        let n = self.rows.len() as u64;
        for _ in 0..r.u()? {
            let (row, col) = (r.upto(n.saturating_sub(1))?, r.u16()?);
            if col >= self.cols || n == 0 {
                return handoff::corrupt("grapheme out of range");
            }
            let _ = row;
            if std::str::from_utf8(r.bytes()?).is_err() {
                return handoff::corrupt("grapheme is not UTF-8");
            }
        }
        for _ in 0..r.u()? {
            let (_row, col) = (r.upto(n.saturating_sub(1))?, r.u16()?);
            if col >= self.cols || n == 0 {
                return handoff::corrupt("link out of range");
            }
            r.u32()?;
        }
        r.done()
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{Semantic, Wide};
    use super::*;

    /// 可重复的伪随机数（xorshift）。
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// 随机的一页：窄字符、宽字符、软换行行尾的 spacer head、grapheme（内联和堆上的）、超链接、调色板和 RGB
    /// 背景格、受保护格、三种语义区、多个样式（含删掉以后留下的空位）、不是合法 scalar 的码点值，以及
    /// 空行和只有样式的空格子。
    fn random_page(seed: u64, cols: u16, cap: u16) -> Page {
        let mut rng = Rng(seed | 1);
        let mut p = Page::new(cols, cap, seed);
        let styles: Vec<u16> = (0..1 + rng.below(40))
            .map(|i| {
                p.intern_style(&Style {
                    fg: Color::indexed(i as u8),
                    bg: if i % 3 == 0 {
                        Color::rgb(Rgb::new(i as u8, 2, 3))
                    } else {
                        Color::DEFAULT
                    },
                    underline_color: Color::indexed(200),
                    flags: CellFlags::from_bits_retain(i as u16 * 37),
                })
            })
            .collect();
        let rows = 1 + rng.below(cap as u64) as usize;
        for i in 0..rows {
            let r = p.push_blank_row();
            let kind = rng.below(10);
            if kind == 0 {
                continue;
            }
            let wrapped = rng.below(3) == 0 && cols > 1;
            let end = if kind == 1 {
                cols as usize
            } else {
                1 + rng.below(cols as u64) as usize
            };
            let mut x = 0;
            while x < end {
                let style = styles[rng.below(styles.len() as u64) as usize];
                let sem =
                    [Semantic::Output, Semantic::Input, Semantic::Prompt][rng.below(3) as usize];
                let mut t = Cell::template(style, sem);
                if rng.below(9) == 0 {
                    t = t.protected();
                }
                let mut row = p.row_mut(r);
                match rng.below(12) {
                    0 if x + 1 < cols as usize => {
                        row.set(x, t.with_char('中', Wide::Wide));
                        row.set(x + 1, t.with_char('\0', Wide::SpacerTail));
                        x += 2;
                        continue;
                    }
                    1 => row.set(x, Cell::bg(Color::indexed(rng.below(256) as u8))),
                    2 => row.set(
                        x,
                        Cell::bg(Color::rgb(Rgb::new(rng.next() as u8, 7, rng.next() as u8))),
                    ),
                    3 => {
                        row.set(x, t.with_char('e', Wide::Narrow));
                        row.append_grapheme(x, '\u{301}');
                        if rng.below(2) == 0 {
                            // 超过 22 字节，放到堆上。
                            for _ in 0..8 {
                                row.append_grapheme(x, '\u{e0067}');
                            }
                        }
                    }
                    4 => {
                        row.set(x, t.with_char('l', Wide::Narrow));
                        row.set_link(x, 1 + rng.below(5) as u32);
                    }
                    5 => {
                        // 代理区和超过 U+10FFFF 的值：不是合法的 char，也要原样还原。
                        let v = [0xd800u64, 0xdfff, 0x11_0000, 0xff_ffff][rng.below(4) as usize];
                        row.set(x, Cell::from_bits(t.bits() | v));
                    }
                    6 => row.set(x, t),
                    _ => row.set(
                        x,
                        t.with_char(
                            char::from_u32(0x21 + rng.below(0x5e) as u32).unwrap(),
                            Wide::Narrow,
                        ),
                    ),
                }
                x += 1;
            }
            if wrapped {
                let mut row = p.row_mut(r);
                if rng.below(4) == 0 && row.cells[cols as usize - 1].wide() != Wide::SpacerTail {
                    let mut head = Cell::BLANK;
                    head.set_wide(Wide::SpacerHead);
                    row.set(cols as usize - 1, head);
                }
                row.row.flags.insert(RowFlags::WRAPPED);
            }
            for f in [RowFlags::PROMPT, RowFlags::WRAP_CONT, RowFlags::PLACEHOLDER] {
                if rng.below(7) == 0 {
                    p.rows[r].flags.insert(f);
                }
            }
            if i % 5 == 4 {
                p.rows[r].flags.remove(RowFlags::DIRTY);
            }
        }
        // 删掉一些行，让留下的行不在连续的槽位上，再压一次样式表留出空位。
        if rows > 2 && rng.below(2) == 0 {
            p.remove_front(1);
            p.compact_styles();
        }
        p
    }

    /// 两页的内容逐格一样：行标志、每行的格子（整行）、grapheme、超链接、样式表。`a` 的行可以比 `b` 的长
    /// （`len` 收紧了），多出来的必须是空白。
    fn assert_same(a: &Page, b: &Page) {
        assert_eq!(a.rows.len(), b.rows.len());
        assert_eq!(a.styles.len(), b.styles.len());
        for id in 1..=a.styles.len() as u16 {
            assert_eq!(a.styles.get(id), b.styles.get(id), "样式 {id}");
        }
        for (i, (ra, rb)) in a.rows.iter().zip(&b.rows).enumerate() {
            assert_eq!(ra.flags, rb.flags, "第 {i} 行的标志");
            assert!(rb.len() <= ra.len(), "第 {i} 行 len 变长了");
            let (ca, cb) = (a.cells(ra), b.cells(rb));
            for x in 0..a.cols as usize {
                assert_eq!(ca[x].bits(), cb[x].bits(), "第 {i} 行第 {x} 列");
                assert_eq!(a.grapheme_extra(ra, x), b.grapheme_extra(rb, x));
                assert_eq!(a.link(ra, x), b.link(rb, x));
            }
            assert_eq!(a.text_end(ra), b.text_end(rb), "第 {i} 行的 text_end");
        }
        assert_eq!(a.link_cells(), b.link_cells());
    }

    #[test]
    fn round_trip_keeps_every_cell() {
        // 生成器真的造出了要覆盖的情况：堆上的 grapheme、超链接、不合法的码点值、spacer head、空的样式槽位。
        let (mut heap, mut links, mut invalid, mut heads, mut compacted) = (0, 0, 0, 0, 0);
        for seed in 1..400u64 {
            let cols = [1u16, 2, 3, 80, 133, 400][seed as usize % 6];
            let cap = [1u16, 2, 7, 40][seed as usize / 6 % 4];
            let page = random_page(seed * 7919, cols, cap);
            page.check();
            heap += page
                .side
                .graphemes
                .values()
                .filter(|e| e.heap_bytes() > 0)
                .count();
            links += page.link_cells();
            compacted += usize::from(page.style_epoch > 0);
            for row in &page.rows {
                for c in page.cells(row) {
                    invalid += usize::from(
                        c.tag() == ContentTag::Codepoint
                            && c.codepoint().is_none()
                            && c.bits() & 0xff_ffff != 0,
                    );
                    heads += usize::from(c.wide() == Wide::SpacerHead);
                }
            }
            let packed = page.pack();
            let back = packed.unpack();
            back.check();
            assert_same(&page, &back);
            assert_eq!(
                (back.serial, back.style_epoch),
                (page.serial, page.style_epoch)
            );
            for (i, row) in page.rows.iter().enumerate() {
                assert_eq!(
                    packed.text_end(i),
                    page.text_end(row),
                    "seed {seed} 第 {i} 行"
                );
            }
            let mut ids: Vec<u32> = page.link_ids().collect();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(packed.link_ids().collect::<Vec<_>>(), ids);
            assert_eq!(packed.link_cells(), page.link_cells());
        }
        assert!(
            heap > 0 && links > 0 && invalid > 0 && heads > 0 && compacted > 0,
            "{heap} {links} {invalid} {heads} {compacted}"
        );
    }

    /// 压缩时每行的 `len` 收紧到最后一个非 0 格：只有样式、没有文字的格子不是 0，留着。
    #[test]
    fn len_shrinks_to_the_last_nonzero_cell() {
        let mut p = Page::new(10, 3, 1);
        let (a, b, c) = (p.push_blank_row(), p.push_blank_row(), p.push_blank_row());
        p.row_mut(a).set(2, Cell::new('x', Wide::Narrow, 0));
        p.row_mut(a).extend_len(9);
        p.row_mut(b).extend_len(10);
        let id = p.intern_style(&Style {
            fg: Color::indexed(1),
            ..Style::default()
        });
        p.row_mut(c).set(5, Cell::BLANK.with_style(id));
        let packed = p.pack();
        let lens: Vec<usize> = packed.rows.iter().map(Row::len).collect();
        assert_eq!(lens, [3, 0, 6]);
        assert_same(&p, &packed.unpack());
    }

    /// 同一个临时页先后解几个不同的页：上一页的格子、grapheme、超链接、样式都不能留下来。
    #[test]
    fn scratch_reuse_leaves_nothing_behind() {
        let pages: Vec<Page> = (1..40u64)
            .map(|s| random_page(s * 104_729, 80, 40))
            .collect();
        let mut scratch = None;
        for (i, page) in pages.iter().enumerate() {
            let packed = page.pack();
            let serial = scratch.as_ref().map(|p: &Page| p.serial);
            let got = packed.unpack_into(&mut scratch);
            got.check();
            assert_same(page, got);
            assert_eq!(got.serial, page.serial, "第 {i} 页");
            if i > 0 {
                assert_ne!(Some(got.serial), serial);
            }
        }
    }

    /// 编码比格子数组小得多：80 列、一半写满 ASCII 的页。
    #[test]
    fn ascii_pages_pack_small() {
        let mut p = Page::new(80, 750, 1);
        for i in 0..750 {
            let r = p.push_blank_row();
            let n = if i % 2 == 0 { 80 } else { 40 };
            for x in 0..n {
                p.row_mut(r).set(
                    x,
                    Cell::new((b'a' + (x % 26) as u8) as char, Wide::Narrow, 0),
                );
            }
        }
        let packed = p.pack();
        assert!(
            packed.heap_bytes() * 6 < p.bytes(),
            "{} / {}",
            packed.heap_bytes(),
            p.bytes()
        );
    }

    /// 交接导入的压缩页：样式表里有重复的样式时返回 Err。解码（`StyleTable::adopt`）要求表里的样式
    /// 互不相同，以前没查，改坏的数据会在解码时 panic。
    #[test]
    fn import_refuses_repeated_styles() {
        let mut p = Page::new(4, 4, 1);
        let r = p.push_blank_row();
        for (x, i) in [1u8, 2].into_iter().enumerate() {
            let id = p.intern_style(&Style {
                fg: Color::indexed(i),
                ..Style::default()
            });
            p.row_mut(r).set(
                x,
                Cell::template(id, Semantic::Output).with_char('a', Wide::Narrow),
            );
        }
        let packed = p.pack();
        // 两个样式：前景是索引色 1、2，其余默认。
        assert_eq!(packed.data[..11], [2, 1, 1, 0, 0, 0, 1, 2, 0, 0, 0]);
        let import = |data: &[u8]| {
            let mut copy = p.pack();
            copy.data = data.into();
            let mut out = Out::default();
            copy.export(&mut out);
            Packed::import(&mut In::new(&out.buf), 2)
        };
        assert!(import(&packed.data).is_ok());
        let mut repeated = packed.data.to_vec();
        repeated[7] = 1;
        assert!(import(&repeated).is_err());
    }
}
