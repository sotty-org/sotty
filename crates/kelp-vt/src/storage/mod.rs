//! 屏幕和 scrollback 的存储（设计文档 §3）。
//!
//! 结构参照 Ghostty 的分页存储（只借鉴设计，代码是自己写的）：
//! - [`Cell`] 8 字节，样式只存 id，真值在页内的样式表里；
//! - [`Page`] 是一块固定行数的存储，页内的行可以只交换元数据来"移动"；
//! - [`PageList`] 把页串起来，按字节上限整页修剪 scrollback，修剪下来的页放回池里复用。
//!
//! 和 Ghostty 的一个不同：活动区（屏幕上的那些行）始终放在最后一页里。这样滚动区、
//! 插入/删除行这些操作都在一页之内，只交换行元数据，样式 id 也不用跨页换算。

mod cell;
mod extra;
mod fxhash;
mod page;
mod pagelist;
mod style;

pub(crate) use cell::{Cell, ContentTag, Semantic, Wide};
pub(crate) use fxhash::{FxHashMap, table_bytes, table_bytes_for};
#[cfg(test)]
pub(crate) use page::MAX_GRAPHEME_CODEPOINTS;
pub(crate) use page::{Page, Row, RowFlags, RowMut};
pub(crate) use pagelist::{ListImport, PageList, Tracked};
pub(crate) use style::Style;

/// 进 scrollback 的页的旁表留几项的空间（`Page::settle`）：项数按这页的行数放大到整页（`cap` 行），
/// 至少 4，空表不留。账按这么大的表记，只看项数和页的行数、容量，新页和从 pool 拿的页一样；超出的内存
/// 缩掉，账不比实际占用少。样式表不放大，见 [`style_room`]。
///
/// 按整页留是为了复用时不分配：这页修剪下来以后从 pool 拿去当最后一页，一直写到满，内容均匀时项数和
/// 行数成正比，表不用长。只留历史行要的大小的话，大屏幕上活动区占半页，每换一页表都要长一次。
#[derive(Clone, Copy)]
pub(crate) struct Room {
    pub cap: usize,
    pub rows: usize,
}

impl Room {
    pub(crate) fn of(self, len: usize) -> usize {
        match (len, self.rows) {
            (0, _) => 0,
            (n, 0) => n.max(4),
            (n, rows) => (n * self.cap.max(rows)).div_ceil(rows).max(4),
        }
    }
}

/// 进 scrollback 的页的样式表留几项的空间：项数本身，至少 4，空表不留。和旁表不同，不按行数放大：
/// 换页时搬走的行的 grapheme 和超链接会删掉，样式不删，旧页的样式表里已经是整页的样式；再放大一次，
/// 取 2 的幂以后账就翻倍（250×110、4096 种样式时留下的行少 20–28%）。
pub(crate) fn style_room(len: usize) -> usize {
    match len {
        0 => 0,
        n => n.max(4),
    }
}
