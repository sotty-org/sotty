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
pub(crate) use fxhash::{FxHashMap, table_bytes};
#[cfg(test)]
pub(crate) use page::MAX_GRAPHEME_CODEPOINTS;
pub(crate) use page::{Page, Row, RowFlags, RowMut};
pub(crate) use pagelist::{ListImport, PageList, Tracked};
pub(crate) use style::Style;
