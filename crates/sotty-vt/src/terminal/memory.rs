//! 内核自己记的内存账目，给内存回归测试用（`docs/design/sotty-vt-memsoak.md` 的 L1）。

use std::mem::size_of;

use sotty_core::TermEvent;

use super::Terminal;

/// [`Terminal::memory_stats`] 的结果，单位是字节（`pages`、`pool_pages` 是页数）。都按容量算：
/// 清空了但没还给分配器的也算，长时间运行涨不涨看的是这个。
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryStats {
    /// 两个屏在用的页数（含压着的）。
    pub pages: usize,
    /// 其中压着的页数。
    pub packed_pages: usize,
    /// page pool 里等着复用的页数。
    pub pool_pages: usize,
    /// 在用的页的格子和行。
    pub cells: usize,
    /// 在用的页的 grapheme、超链接旁表。
    pub side: usize,
    /// 在用的页的样式表。
    pub styles: usize,
    /// page pool 里的页（格子、旁表、样式表都算）。
    pub pool: usize,
    /// 压着的页：编码后的数据和行元数据。
    pub packed: usize,
    /// 超链接表。
    pub links: usize,
    /// kitty graphics 仓库里图片解出来的字节。
    pub images: usize,
    /// 其他：页列表本身、状态记录、标题栈、还没取走的应答和事件、标题和 cwd。
    pub other: usize,
    /// scrollback 按上限记的账（页压之前的大小，压着的页也按这个算），和 `scrollback_bytes` 比的就是它。
    /// 不是内存，不算进 [`MemoryStats::total`]。
    pub accounted: usize,
}

impl MemoryStats {
    pub fn total(&self) -> usize {
        self.cells
            + self.side
            + self.styles
            + self.pool
            + self.packed
            + self.links
            + self.images
            + self.other
    }
}

impl Terminal {
    /// 内核的内存账目，见 [`MemoryStats`]。要走一遍所有的页，别在热路径上调。
    #[doc(hidden)]
    pub fn memory_stats(&self) -> MemoryStats {
        let st = &self.st;
        let mut s = MemoryStats::default();
        st.primary.pages.memory(&mut s);
        st.alt.pages.memory(&mut s);
        s.links = st.links.heap_bytes();
        s.images = st.graphics.stored_bytes();
        s.other += st.status.heap_bytes()
            + st.notifications.heap_bytes()
            + st.title_stack.capacity() * size_of::<super::dispatch::SavedTitle>()
            + st.title_stack.iter().map(|t| t.heap_bytes()).sum::<usize>()
            + st.replies.capacity()
            + st.events.capacity() * size_of::<TermEvent>()
            + st.title.capacity()
            + st.icon_title.capacity()
            + st.cwd.as_ref().map_or(0, String::capacity)
            + st.cwd_host.as_ref().map_or(0, String::capacity)
            + st.tabs.capacity();
        s
    }
}
