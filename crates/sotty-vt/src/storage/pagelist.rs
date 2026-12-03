//! 页链表：scrollback 加活动区。活动区始终是最后一页的最后 `rows` 行。

use std::collections::VecDeque;
use std::ops::{ControlFlow, Range};

use super::page::{Packed, Page, Row, RowMut};
use crate::handoff::{self, In, Out};

mod reflow;

/// 每页大约放这么多格子（480 KB）。不超过 u16 样式 id 能表示的数量，所以一页里的
/// 样式再多也装得下。
const PAGE_CELLS: usize = 60_000;
/// 测试用的小页，见 [`page_cells`]。
#[cfg(any(test, feature = "invariants"))]
const SMALL_PAGE_CELLS: usize = 1_000;
/// 池里最多留几页备用。
const POOL_MAX: usize = 2;
/// resize 留下的历史页空着的行超过容量的 1/SPARSE 时，原地缩到实际行数（`retire`）。取 8：只在 resize
/// 时做一次，不在写入路径上；120×40 和 80×24 正常换页留下的空行（7.8%、3.1%）都不到这个比例。
const SPARSE: usize = 8;
/// 换页时把历史行拷进大小正好的页，拷的行数最多是原来搬的行数（活动区的 rows − 1 行）的
/// COPY_TENTHS / 10 倍，见 [`copies_history`]。
const COPY_TENTHS: usize = 12;

/// resize 时要跟着内容走的位置（光标、保存的光标、图片锚点……）：行的稳定编号和列。
/// `PageList::resize` 返回时它们是新布局里的位置；行号小于 `first_stable()` 表示那一行已经被修剪掉。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Tracked {
    pub(crate) row: u64,
    pub(crate) col: u16,
}

/// 一页的两种状态：常驻，或者压着（`page/packed.rs`）。最后一页总是常驻的。
enum Slot {
    Live(Page),
    Packed(Packed),
}

impl Slot {
    fn rows(&self) -> &[Row] {
        match self {
            Slot::Live(p) => &p.rows,
            Slot::Packed(p) => &p.rows,
        }
    }

    fn live(&self) -> Option<&Page> {
        match self {
            Slot::Live(p) => Some(p),
            Slot::Packed(_) => None,
        }
    }

    fn link_cells(&self) -> usize {
        match self {
            Slot::Live(p) => p.link_cells(),
            Slot::Packed(p) => p.link_cells(),
        }
    }

    /// 第 `i` 行的 [`Page::text_end`]，压着的页不用解码。
    fn text_end(&self, i: usize) -> (usize, bool) {
        match self {
            Slot::Live(p) => p.text_end(&p.rows[i]),
            Slot::Packed(p) => p.text_end(i),
        }
    }
}

/// 读格子的视图（[`PageList::resident`]）：要读的行先 [`PageList::unpack`] 过。碰到压着的页就停，测试里
/// 断言失败。
pub(crate) struct Resident<'a> {
    list: &'a PageList,
}

/// `Resident` 用：碰到压着的页就停。
fn live_or_stop(slot: &Slot) -> Option<&Page> {
    let page = slot.live();
    debug_assert!(page.is_some(), "读到了压着的页：读之前没有 unpack");
    page
}

impl<'a> Resident<'a> {
    /// 从最老一行起第 `i` 行。
    pub(crate) fn row(&self, i: usize) -> Option<(&'a Page, &'a Row)> {
        self.rows_from(i).next()
    }

    /// 从第 `start` 行（0 是最老的 scrollback 行）起按从老到新的顺序迭代。
    pub(crate) fn rows_from(&self, start: usize) -> impl Iterator<Item = (&'a Page, &'a Row)> + 'a {
        let list = self.list;
        let (first, skip) = list.locate(start);
        list.pages
            .range(first..)
            .map_while(live_or_stop)
            .enumerate()
            .flat_map(move |(i, p)| {
                p.rows[if i == 0 { skip } else { 0 }..]
                    .iter()
                    .map(move |r| (p, r))
            })
    }

    /// 从第 `start` 行起按从新到老的顺序往回迭代到第 0 行；没有第 `start` 行时什么也不出。
    pub(crate) fn rows_back_from(
        &self,
        start: usize,
    ) -> impl Iterator<Item = (&'a Page, &'a Row)> + 'a {
        let list = self.list;
        let (last, skip) = list.locate(start);
        let end = if last < list.pages.len() { last + 1 } else { 0 };
        list.pages
            .range(..end)
            .rev()
            .map_while(live_or_stop)
            .enumerate()
            .flat_map(move |(i, p)| {
                p.rows[..if i == 0 { skip + 1 } else { p.rows.len() }]
                    .iter()
                    .rev()
                    .map(move |r| (p, r))
            })
            .take(start + 1)
    }
}

pub(crate) struct PageList {
    pages: VecDeque<Slot>,
    pool: Vec<Page>,
    cols: u16,
    rows: u16,
    page_cap: u16,
    /// 非最后一页的字节上限；超过就从最老的页开始整页丢弃。0 表示不留 scrollback（alt screen）。
    max_history_bytes: usize,
    /// 非最后一页的字节数（页离开末尾时记账）。
    history_bytes: usize,
    /// 每页离开末尾时记下的字节数，和 `pages` 一一对应（最后一页是 0）。
    accounted: VecDeque<usize>,
    total_rows: usize,
    /// 从最老的一端丢掉过的行数。行的稳定编号 = `pruned` + 从最老一行起的下标，选区靠它跟着内容走。
    pruned: u64,
    next_serial: u64,
    /// `Page::copy_rows_from` 的样式 id 查数组，换页时重用。
    remap: Vec<u16>,
    /// 上一次 resize 里，按光标补行时 sotty 的数法比 libghostty 的多补的行数（差异清单
    /// reflow-keeps-history-out），差分测试用。
    pub(crate) kept_out: usize,
    /// 差分测试用：按光标补行时照 libghostty 从活动区顶行数续行。resize 之前由 `Terminal` 设好。
    pub(crate) count_from_active_top: bool,
    /// 页结构的变化计数，见 [`PageList::activity`]。
    activity: u64,
    /// 累计解开过几页（测试用：正常画图不解页）。
    unpacked: u64,
}

/// 最后一页（总是常驻的）。只借 `pages`，和别的字段一起用时不冲突。
#[inline]
fn live_tail(pages: &mut VecDeque<Slot>) -> &mut Page {
    match pages.back_mut() {
        Some(Slot::Live(p)) => p,
        _ => unreachable!("最后一页总是常驻的"),
    }
}

/// 页离开末尾、成为历史时调用：空着的行太多就缩到实际行数，见 [`SPARSE`]。缩了返回 true。
fn retire(page: &mut Page) -> bool {
    let (n, cap) = (page.rows.len(), page.cap() as usize);
    let sparse = n > 0 && (cap - n) * SPARSE > cap;
    if sparse {
        page.shrink_to_rows();
    }
    sparse
}

/// 最后一页（容量 `cap` 行）写满、换页时，走不走"最后一页留着，把历史行拷进大小正好的页"这条路
/// （`split_tail`）。原来的做法搬活动区的 rows − 1 行，旧页留下 n = cap − rows + 1 行当历史，空着的
/// rows − 1 行照样占内存。拷历史行要拷 n 行，所以只在 n ≤ 1.2 × (rows − 1)、拷的和原来搬的差不多时走
/// （数字见 sotty-vt-reflow.md §6.5）：
/// - 400×120：每页 248 行，n = 129 ≤ 142.8，走。10 MiB 留下的行从 1682 到 3230；写入比原来快；
/// - 250×81：每页 240 行，n = 160 > 96，不走。系数取 2 时走，写入慢 5%–12%；
/// - 200×50：每页 300 行，n = 251 > 58.8，不走，有效率维持 84%（sotty-vt.md §9 第 9 项）；
/// - 120×40、80×24：空着的不到 8%，不走。
fn copies_history(cap: usize, rows: usize) -> bool {
    let n = cap - (rows - 1);
    n * 10 <= COPY_TENTHS * (rows - 1)
}

/// 每页的格子数。测试用：设了环境变量 `SOTTY_VT_SMALL_PAGES`，用 [`SMALL_PAGE_CELLS`]（每页还是要放得下
/// 活动区，见 [`page_cap`]）。默认的页大，历史不长的测试和差分测试在 `SOTTY_VT_COMPRESS_ALL` 下几乎没有页
/// 能压，两个一起设才真的在压缩下跑。产品构建里总是 [`PAGE_CELLS`]。
fn page_cells() -> usize {
    #[cfg(any(test, feature = "invariants"))]
    {
        static SMALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *SMALL.get_or_init(|| std::env::var_os("SOTTY_VT_SMALL_PAGES").is_some()) {
            return SMALL_PAGE_CELLS;
        }
    }
    PAGE_CELLS
}

/// 测试用：开着 `SOTTY_VT_SMALL_PAGES`。断言默认页大小下的几何（每页几行、哪几页要搬）的测试这时跳过。
#[cfg(test)]
fn small_pages() -> bool {
    page_cells() != PAGE_CELLS
}

fn page_cap(cols: u16, rows: u16) -> u16 {
    let by_bytes = page_cells() / cols.max(1) as usize;
    // 活动区必须放得进一页，并且留出余量，避免每滚一行就换页。
    by_bytes.max(rows as usize * 2 + 8).min(u16::MAX as usize) as u16
}

/// 导入时压着的页记的账的上限（1 TiB）。
const MAX_PACKED_ACCOUNTED: u64 = 1 << 40;

/// 导入一个页链表（`crate::handoff`）：头一段给出列数、行数和页数，然后一页一段。
pub(crate) struct ListImport {
    cols: u16,
    rows: u16,
    pruned: u64,
    left: usize,
    pages: VecDeque<Slot>,
    accounted: VecDeque<usize>,
    next_serial: u64,
}

impl ListImport {
    /// 还要几页。
    pub(crate) fn remaining(&self) -> usize {
        self.left
    }

    /// 读一页（一段 PAGE 的正文）。
    pub(crate) fn page(&mut self, r: &mut In) -> handoff::Result<()> {
        if self.left == 0 {
            return handoff::corrupt("more pages than announced");
        }
        let live = r.b()?;
        let serial = self.next_serial;
        self.next_serial += 1;
        let slot = if live {
            let mut page = Page::import_live(r, serial)?;
            // 常驻页的账只看内容（`Page::bytes`），当场重算：历史页照进 scrollback 时那样 `settle`，内存不比账多。
            let accounted = if self.left == 1 { 0 } else { page.settle() };
            page.serial = serial;
            self.accounted.push_back(accounted);
            Slot::Live(page)
        } else {
            // 上限只防各页相加时溢出：真的页记的账远小于它。
            self.accounted
                .push_back(r.upto(MAX_PACKED_ACCOUNTED)? as usize);
            Slot::Packed(Packed::import(r, serial)?)
        };
        r.done()?;
        let cols = match &slot {
            Slot::Live(p) => p.cols(),
            Slot::Packed(p) => p.cols(),
        };
        if cols != self.cols {
            return handoff::corrupt("page width differs from the screen");
        }
        self.pages.push_back(slot);
        self.left -= 1;
        Ok(())
    }

    /// 页都读完了：拼成页链表。`max_history_bytes` 用新进程的配置，比原来的小就照正常规则修剪。
    pub(crate) fn finish(self, max_history_bytes: usize) -> handoff::Result<PageList> {
        if self.left != 0 {
            return handoff::corrupt("fewer pages than announced");
        }
        let Some(Slot::Live(tail)) = self.pages.back() else {
            return handoff::corrupt("the last page is not resident");
        };
        if tail.rows.len() < self.rows as usize {
            return handoff::corrupt("the last page is shorter than the screen");
        }
        let total_rows = self.pages.iter().map(|s| s.rows().len()).sum();
        let history_bytes = self.accounted.iter().rev().skip(1).sum();
        let mut list = PageList {
            pages: self.pages,
            pool: Vec::new(),
            cols: self.cols,
            rows: self.rows,
            page_cap: page_cap(self.cols, self.rows),
            max_history_bytes,
            history_bytes,
            accounted: self.accounted,
            total_rows,
            pruned: self.pruned,
            next_serial: self.next_serial,
            remap: Vec::new(),
            kept_out: 0,
            count_from_active_top: false,
            activity: 0,
            unpacked: 0,
        };
        list.prune();
        Ok(list)
    }
}

impl PageList {
    /// 导出时从第几页开始，至少留 `history_rows` 行历史。整页地丢最老的；留下的第一行是软换行接下来的
    /// 续行时多留一页（最多几页），副本里不出现半截的逻辑行（resize 时它会重排得和主副本不同）。没有 scrollback
    /// 时不丢：那时最后一页里藏着的行另有算法（[`PageList::hidden`]）。
    pub(crate) fn export_from(&self, history_rows: usize) -> usize {
        if !self.keeps_history() {
            return 0;
        }
        let mut kept = history_rows.saturating_add(self.rows.into());
        let mut from = self.pages.len();
        while from > 0 && kept > 0 {
            from -= 1;
            kept = kept.saturating_sub(self.pages[from].rows().len());
        }
        // 最多多留 `MAX_BACKOFF` 页：一条巨大的单行（几 MB 的单行 JSON）不能把整个历史都带上。
        const MAX_BACKOFF: usize = 4;
        for _ in 0..MAX_BACKOFF {
            let continues = self.pages[from]
                .rows()
                .first()
                .is_some_and(|r| r.flags.contains(super::RowFlags::WRAP_CONT));
            if from == 0 || !continues {
                break;
            }
            from -= 1;
        }
        from
    }

    /// 导出的头一段：列数、行数、修剪掉的行数、页数，从第 `from` 页（[`PageList::export_from`]）起。
    /// 之前的页按修剪掉算，行的稳定编号不变。之后每页一段，见 [`PageList::export_page`]。
    pub(crate) fn export_head(&self, from: usize, out: &mut Out) {
        let skipped: usize = self.pages.iter().take(from).map(|s| s.rows().len()).sum();
        out.u(self.cols.into());
        out.u(self.rows.into());
        out.u(self.pruned + skipped as u64);
        out.u((self.pages.len() - from) as u64);
    }

    pub(crate) fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// 第 `i` 页：常驻还是压着、页本身。压着的页还写记的账；常驻页的账导入时从内容重算。
    pub(crate) fn export_page(&self, i: usize, out: &mut Out) {
        match &self.pages[i] {
            Slot::Live(p) => {
                out.b(true);
                p.export_live(out);
            }
            Slot::Packed(p) => {
                out.b(false);
                out.u(self.accounted[i] as u64);
                p.export(out);
            }
        }
    }

    /// 读 [`PageList::export_head`] 写的头，开始导入。
    pub(crate) fn import_head(r: &mut In) -> handoff::Result<ListImport> {
        let cols = r.u16()?;
        let rows = r.u16()?;
        let pruned = r.u()?;
        let left = r.usize()?;
        if cols == 0 || rows == 0 || left == 0 {
            return handoff::corrupt("empty screen");
        }
        Ok(ListImport {
            cols,
            rows,
            pruned,
            left,
            pages: VecDeque::new(),
            accounted: VecDeque::new(),
            next_serial: 1,
        })
    }
}

impl PageList {
    pub(crate) fn new(cols: u16, rows: u16, max_history_bytes: usize) -> PageList {
        let mut list = PageList {
            pages: VecDeque::new(),
            pool: Vec::new(),
            cols,
            rows,
            page_cap: page_cap(cols, rows),
            max_history_bytes,
            history_bytes: 0,
            accounted: VecDeque::new(),
            total_rows: 0,
            pruned: 0,
            next_serial: 1,
            remap: Vec::new(),
            kept_out: 0,
            count_from_active_top: false,
            activity: 0,
            unpacked: 0,
        };
        let mut page = list.alloc_page();
        for _ in 0..rows {
            page.push_blank_row();
        }
        list.total_rows = rows as usize;
        list.pages.push_back(Slot::Live(page));
        list.accounted.push_back(0);
        list
    }

    pub(crate) fn cols(&self) -> u16 {
        self.cols
    }

    pub(crate) fn rows(&self) -> u16 {
        self.rows
    }

    /// 最老一行的稳定编号。
    pub(crate) fn first_stable(&self) -> u64 {
        self.pruned + self.hidden() as u64
    }

    /// 锚在哪一行之前的图片摆放不再画：有 scrollback 时是最老一行（更早的已经被修剪掉），没有
    /// scrollback 时是 0（按结束行修剪，上半截滚出去的图照画，见 `Graphics::remove_above`）。
    pub(crate) fn first_kept(&self) -> u64 {
        if self.keeps_history() {
            self.first_stable()
        } else {
            0
        }
    }

    /// 有没有 scrollback：上限为 0 时没有（alt screen，或者主屏的 scrollback 设成了 0）。
    pub(crate) fn keeps_history(&self) -> bool {
        self.max_history_bytes > 0
    }

    /// 没有 scrollback（上限为 0，alt screen）时，最后一页里活动区以上、还没删掉的行数。这些行
    /// 对外一律当作已经修剪掉：`history()`、`first_stable()`、`rows_from()` 都跳过它们，只是要等最后
    /// 一页满了才一次删掉（见 `prune`），每滚一行的开销才是 O(1)。
    fn hidden(&self) -> usize {
        if !self.keeps_history() {
            self.total_rows - self.rows as usize
        } else {
            0
        }
    }

    /// 第 `start` 行（0 是最老的 scrollback 行）在哪一页、页里的第几行；超出时页号是页数。
    fn locate(&self, start: usize) -> (usize, usize) {
        let mut skip = start + self.hidden();
        let mut first = 0;
        while first < self.pages.len() && skip >= self.pages[first].rows().len() {
            skip -= self.pages[first].rows().len();
            first += 1;
        }
        (first, skip)
    }

    /// scrollback 加活动区的行数（不含 `hidden`）。
    pub(crate) fn len(&self) -> usize {
        self.total_rows - self.hidden()
    }

    /// 读格子的视图，见 [`Resident`]。
    pub(crate) fn resident(&self) -> Resident<'_> {
        Resident { list: self }
    }

    /// 从第 `start` 行起按从老到新的顺序读，`f` 返回 `Break` 就停。压着的页解进一个临时页（普通堆内存）
    /// 读，页本身不变，也不算活动。
    pub(crate) fn scan_rows(
        &self,
        start: usize,
        mut f: impl FnMut(&Page, &Row) -> ControlFlow<()>,
    ) {
        let (first, mut skip) = self.locate(start);
        let mut scratch = None;
        for slot in self.pages.range(first..) {
            let page = match slot {
                Slot::Live(p) => p,
                Slot::Packed(p) => p.unpack_into(&mut scratch),
            };
            for row in &page.rows[skip..] {
                if f(page, row).is_break() {
                    return;
                }
            }
            skip = 0;
        }
    }

    /// 只看行元数据（标志位），压着的页不用解码：从第 `start` 行起按从老到新的顺序。
    pub(crate) fn rows_meta_from(&self, start: usize) -> impl Iterator<Item = &Row> {
        let (first, skip) = self.locate(start);
        self.pages
            .range(first..)
            .enumerate()
            .flat_map(move |(i, s)| s.rows()[if i == 0 { skip } else { 0 }..].iter())
    }

    /// 同 [`PageList::rows_meta_from`]，从第 `start` 行往回到第 0 行。
    pub(crate) fn rows_meta_back_from(&self, start: usize) -> impl Iterator<Item = &Row> {
        let (last, skip) = self.locate(start);
        let end = if last < self.pages.len() { last + 1 } else { 0 };
        self.pages
            .range(..end)
            .rev()
            .enumerate()
            .flat_map(move |(i, s)| {
                let rows = s.rows();
                rows[..if i == 0 { skip + 1 } else { rows.len() }]
                    .iter()
                    .rev()
            })
            .take(start + 1)
    }

    /// scrollback 里的行数（不含活动区）。上限为 0 时始终是 0。
    pub(crate) fn history(&self) -> usize {
        self.total_rows - self.rows as usize - self.hidden()
    }

    fn alloc_page(&mut self) -> Page {
        self.alloc_page_of(self.page_cap)
    }

    /// 容量为 `cap` 行的页，池里有同样大小的就复用（清空的代价只和写过的格子数成正比）。
    fn alloc_page_of(&mut self, cap: u16) -> Page {
        let serial = self.next_serial;
        self.next_serial += 1;
        let cols = self.cols;
        match self
            .pool
            .iter()
            .position(|p| p.cols() == cols && p.cap() == cap)
        {
            Some(i) => {
                let mut p = self.pool.swap_remove(i);
                p.reset(serial);
                p
            }
            None => Page::new(cols, cap, serial),
        }
    }

    /// 修剪下来的页放回池子。池子满了就换掉最早放进去的，留下最近用得上的尺寸。
    fn recycle(&mut self, page: Page) {
        if self.pool.len() >= POOL_MAX {
            self.pool.remove(0);
        }
        self.pool.push(page);
    }

    #[inline]
    pub(crate) fn tail(&self) -> &Page {
        match self.pages.back() {
            Some(Slot::Live(p)) => p,
            _ => unreachable!("最后一页总是常驻的"),
        }
    }

    #[inline]
    pub(crate) fn tail_mut(&mut self) -> &mut Page {
        live_tail(&mut self.pages)
    }

    /// 第 `i` 页，调用方知道它是常驻的（reflow、重建写出来的页，`unpack` 过的页）。
    fn page(&self, i: usize) -> &Page {
        self.pages[i].live().expect("这一页是压着的")
    }

    fn page_mut(&mut self, i: usize) -> &mut Page {
        match &mut self.pages[i] {
            Slot::Live(p) => p,
            Slot::Packed(_) => panic!("这一页是压着的"),
        }
    }

    /// 测试用：第 `row` 行所在的页压着。
    #[cfg(test)]
    pub(crate) fn row_is_packed(&self, row: usize) -> bool {
        matches!(self.pages.get(self.locate(row).0), Some(Slot::Packed(_)))
    }

    /// 测试用：每一页第一行的行号。
    #[cfg(test)]
    pub(crate) fn page_starts(&self) -> Vec<usize> {
        let mut first = 0;
        self.pages
            .iter()
            .map(|s| {
                let at = first;
                first += s.rows().len();
                at
            })
            .collect()
    }

    /// 测试用：每一页是不是压着。
    #[cfg(test)]
    pub(crate) fn packed_slots(&self) -> Vec<bool> {
        self.pages
            .iter()
            .map(|s| matches!(s, Slot::Packed(_)))
            .collect()
    }

    /// 测试用：所有的页，都必须是常驻的。
    #[cfg(test)]
    fn live_pages(&self) -> impl Iterator<Item = &Page> {
        self.pages.iter().map(|s| s.live().expect("压着的页"))
    }

    /// 页结构的变化计数：换页、修剪、清 scrollback、resize、页被解开时加一。只改活动区格子的输出不算，
    /// 否则一直在原地重画的程序（spinner、agent 的 TUI）永远等不到空闲。宿主看到它变了，就把压缩的空闲
    /// 计时重新开始。[`PageList::compress_step`] 不改它。
    pub(crate) fn activity(&self) -> u64 {
        self.activity
    }

    /// 累计解开过的页数。
    pub(crate) fn unpacked(&self) -> u64 {
        self.unpacked
    }

    /// 第 `i` 页，压着的先解开。
    fn unpack_at(&mut self, i: usize) -> &mut Page {
        if let Slot::Packed(p) = &self.pages[i] {
            self.pages[i] = Slot::Live(p.unpack());
            self.activity += 1;
            self.unpacked += 1;
        }
        self.page_mut(i)
    }

    /// 第 `rows` 范围里的行（0 是最老的 scrollback 行）所在的压着的页解开成常驻，之后可以用
    /// [`PageList::resident`] 读、用 [`PageList::for_rows_mut`] 写。解了页时活动计数加一。
    pub(crate) fn unpack(&mut self, rows: Range<usize>) {
        if rows.is_empty() {
            return;
        }
        let (first, _) = self.locate(rows.start);
        let (last, _) = self.locate(rows.end - 1);
        for i in first..=last.min(self.pages.len() - 1) {
            self.unpack_at(i);
        }
    }

    /// 压一页历史：从最老的一页往后找第一个能压的常驻页，压了返回 true，没有能压的返回 false。最后两页
    /// 不压（最后一页是活动区；前一页的最后一行会被 `row_above_active_mut` 改到），和 `keep` 里任何一段
    /// 行（视口、选区的两端）相交的页也不压。没有 scrollback 时不压。不改活动计数：否则空闲计时被压缩
    /// 自己一直往后推。
    pub(crate) fn compress_step(&mut self, keep: &[Range<usize>]) -> bool {
        if !self.keeps_history() {
            return false;
        }
        let mut first = 0;
        for i in 0..self.pages.len().saturating_sub(2) {
            let n = self.pages[i].rows().len();
            let rows = first..first + n;
            first += n;
            let Slot::Live(page) = &self.pages[i] else {
                continue;
            };
            if n == 0
                || keep
                    .iter()
                    .any(|k| k.start < rows.end && rows.start < k.end)
            {
                continue;
            }
            self.pages[i] = Slot::Packed(page.pack());
            return true;
        }
        false
    }

    /// 活动区第 0 行在最后一页里的下标。
    #[inline]
    pub(crate) fn active_base(&self) -> usize {
        self.tail().rows.len() - self.rows as usize
    }

    /// 活动区第 0 行的上一行，也就是 scrollback 的最后一行；没有 scrollback 时是 `None`。
    pub(crate) fn row_above_active_mut(&mut self) -> Option<RowMut<'_>> {
        if self.history() == 0 {
            return None;
        }
        let base = self.active_base();
        if base > 0 {
            return Some(self.tail_mut().row_mut(base - 1));
        }
        let i = self.pages.len().checked_sub(2)?;
        let page = self.unpack_at(i);
        let last = page.rows.len().checked_sub(1)?;
        Some(page.row_mut(last))
    }

    /// 整屏上滚一行：活动区顶上那一行进 scrollback，底部补一个空行。
    pub(crate) fn push_row(&mut self) {
        if self.tail().is_full() {
            self.split_tail();
        }
        self.tail_mut().push_blank_row();
        self.total_rows += 1;
        self.prune();
    }

    /// 最后一页满了，活动区以上的行（加上活动区第一行，它马上要成为历史）离开最后一页，成为一页历史。
    ///
    /// 平常把活动区除第一行外的 rows − 1 行搬去新页，旧页留下当历史。大屏幕上每页的行数由
    /// `rows × 2 + 8` 决定，这样旧页空出将近一半，scrollback 只装得下字节上限的一半（sotty-vt.md §9
    /// 第 9 项）。[`copies_history`] 成立时反过来：最后一页留着，把历史行拷进一个大小正好的页。不在
    /// 换页时缩旧页：那样新的最后一页每次都要新分配、清零，e_scroll 在 400×120 下慢三成（sotty-vt-reflow.md
    /// §6.5，M1 也试过，见 sotty-vt.md 附：M1 结果）；大小正好的历史页从修剪下来的页里复用，只清写过的格子。
    fn split_tail(&mut self) {
        let cap = self.tail().cap() as usize;
        let n = cap - (self.rows as usize - 1);
        let mut page = if copies_history(cap, self.rows as usize) {
            let mut page = self.alloc_page_of(n as u16);
            let tail = live_tail(&mut self.pages);
            page.copy_rows_from(tail, &tail.rows[..n], &mut self.remap);
            tail.remove_front(n);
            page
        } else {
            let mut page = self.alloc_page();
            let tail = live_tail(&mut self.pages);
            page.copy_rows_from(tail, &tail.rows[n..], &mut self.remap);
            tail.truncate(n);
            std::mem::swap(tail, &mut page);
            page
        };
        let bytes = page.settle();
        let at = self.pages.len() - 1;
        self.pages.insert(at, Slot::Live(page));
        self.accounted.insert(at, bytes);
        self.history_bytes += bytes;
        self.activity += 1;
    }

    fn prune(&mut self) {
        while self.pages.len() > 1 && self.history_bytes > self.max_history_bytes {
            let slot = self.pages.pop_front().unwrap();
            self.history_bytes -= self.accounted.pop_front().unwrap();
            self.total_rows -= slot.rows().len();
            self.pruned += slot.rows().len() as u64;
            self.activity += 1;
            // 压着的页直接丢：池子要的是常驻页，解开再放进去不划算。
            if let Slot::Live(page) = slot {
                self.recycle(page);
            }
        }
        if self.max_history_bytes == 0 {
            // 没有 scrollback（alt screen）：最后一页满了才把活动区以上的行一次删掉。每滚一行就删的话，
            // 每次都要把整个活动区的行元数据挪一遍，less 这类在 alt 上逐行滚动的程序会慢一半以上
            // （复查实测）。删之前这些行对外不存在，见 `hidden`。
            if self.tail().is_full() {
                self.drop_hidden();
            }
        }
    }

    /// 删掉最后一页里活动区以上的行（上限为 0 时就是 `hidden` 的那些）。
    fn drop_hidden(&mut self) {
        let base = self.active_base();
        if base == 0 {
            return;
        }
        let tail = self.tail_mut();
        let rows: Vec<Row> = tail.rows.drain(..base).collect();
        for row in rows {
            // 借用 truncate 的清理逻辑：先放回末尾再截掉。
            tail.rows.push(row);
            let n = tail.rows.len();
            tail.truncate(n - 1);
        }
        self.total_rows -= base;
        self.pruned += base as u64;
    }

    /// 清掉全部 scrollback（ED 3）。
    pub(crate) fn clear_history(&mut self) {
        while self.pages.len() > 1 {
            let slot = self.pages.pop_front().unwrap();
            self.accounted.pop_front();
            self.total_rows -= slot.rows().len();
            self.pruned += slot.rows().len() as u64;
        }
        self.history_bytes = 0;
        self.activity += 1;
        let base = self.active_base();
        if base > 0 {
            let tail = self.tail_mut();
            let active: Vec<Row> = tail.rows.drain(base..).collect();
            let old: Vec<Row> = std::mem::replace(&mut tail.rows, active);
            for row in old {
                tail.rows.push(row);
                let n = tail.rows.len();
                tail.truncate(n - 1);
            }
            self.total_rows -= base;
            self.pruned += base as u64;
        }
    }

    /// 从最老的一页起去掉超链接，直到去掉了至少 `target` 个带链接的格子。最后一页（活动区所在的页）
    /// 不动，含第 `keep_from` 行（从最老一行起数）及之后的页也不动：用户往回翻时正在看的视口里的链接
    /// 也保住。返回实际去掉的个数。
    pub(crate) fn drop_oldest_links(&mut self, target: usize, keep_from: usize) -> usize {
        let mut dropped = 0;
        let mut first_row = 0;
        let n = self.pages.len();
        for slot in self.pages.iter_mut().take(n.saturating_sub(1)) {
            let rows = slot.rows().len();
            if dropped >= target || first_row + rows > keep_from {
                break;
            }
            dropped += match slot {
                Slot::Live(page) => page.drop_links(),
                // 压着的页解开、去掉链接、再压回去。这条路很少走（链接表满了才回收）。
                Slot::Packed(p) if p.link_cells() > 0 => {
                    let mut page = p.unpack();
                    let n = page.drop_links();
                    *p = page.pack();
                    n
                }
                Slot::Packed(_) => 0,
            };
            first_row += rows;
        }
        dropped
    }

    /// scrollback 里（最后一页以外）带超链接的格子数。
    pub(crate) fn history_link_cells(&self) -> usize {
        let n = self.pages.len();
        self.pages
            .iter()
            .take(n.saturating_sub(1))
            .map(Slot::link_cells)
            .sum()
    }

    /// 带超链接的格子数（每页旁表的大小相加，代价和页数成正比）。
    pub(crate) fn link_cells(&self) -> usize {
        self.pages.iter().map(Slot::link_cells).sum()
    }

    /// 页和 pool 的占用，见 `Terminal::memory_stats`。
    pub(crate) fn memory(&self, s: &mut crate::MemoryStats) {
        for slot in &self.pages {
            s.pages += 1;
            match slot {
                Slot::Live(p) => {
                    let [cells, side, styles] = p.capacity_bytes();
                    s.cells += cells;
                    s.side += side;
                    s.styles += styles;
                }
                Slot::Packed(p) => {
                    s.packed_pages += 1;
                    s.packed += p.heap_bytes();
                }
            }
        }
        s.accounted += self.history_bytes;
        s.pool_pages += self.pool.len();
        s.pool += self
            .pool
            .iter()
            .map(|p| p.capacity_bytes().iter().sum::<usize>())
            .sum::<usize>();
        s.other += self.accounted.capacity() * size_of::<usize>()
            + self.pages.capacity() * size_of::<Slot>()
            + self.pool.capacity() * size_of::<Page>();
    }

    /// 所有页里用到的超链接 id（同一页里去过重）。
    pub(crate) fn for_each_link_id(&self, mut f: impl FnMut(u32)) {
        for slot in &self.pages {
            match slot {
                Slot::Live(p) => p.link_ids().for_each(&mut f),
                Slot::Packed(p) => p.link_ids().for_each(&mut f),
            }
        }
    }

    /// 第 `rows` 范围里的行（0 是最老的 scrollback 行），按从老到新的顺序各调一次 `f`。压着的页先解开。
    pub(crate) fn for_rows_mut(&mut self, rows: Range<usize>, mut f: impl FnMut(RowMut<'_>)) {
        self.unpack(rows.clone());
        let (mut skip, mut n) = (rows.start + self.hidden(), rows.len());
        for slot in &mut self.pages {
            let len = slot.rows().len();
            if skip >= len {
                skip -= len;
                continue;
            }
            let Slot::Live(page) = slot else {
                unreachable!("unpack 过的行");
            };
            for i in skip..len.min(skip + n) {
                f(page.row_mut(i));
            }
            n -= len.min(skip + n) - skip;
            skip = 0;
            if n == 0 {
                break;
            }
        }
    }

    /// 改尺寸。列数变了、并且 `reflow` 时（主屏、DECAWM 开）按新列数重新折行（见 `reflow.rs`）；
    /// 否则列多了补空、少了截断（alt screen、DECAWM 关）。活动区按底部对齐。
    ///
    /// 行数变化时：变少先去掉底部没有文字、也没有跟踪点的行（到光标为止），再把顶上的行推进
    /// scrollback；变多时，光标在最后一行就先从 scrollback 拉回行，不够（或光标不在最后一行）就在底部
    /// 补空行。顺序跟 libghostty：reflow 时变宽先改列再改行，变窄先改行再改列。
    ///
    /// `cursor` 和 `others` 里的位置换算到新布局（见 [`Tracked`]）。返回改行数时光标行号的偏移
    /// （reflow 时只含改行数那部分，调用方应该用 `cursor`），以及视口 pin（`others[pin]`）在 resize
    /// 中途有没有落进活动区。libghostty 除了 resize 结束时，还在 reflow 写完之后、改行数拉回 scrollback
    /// 之后各查一次，落进去就切回底部（PL:1523-1532、2943-2949）；只查最后的位置，变宽同时变矮、变窄
    /// 同时变高时会漏掉。
    pub(crate) fn resize(
        &mut self,
        cols: u16,
        rows: u16,
        reflow: bool,
        cursor: &mut Tracked,
        others: &mut [Tracked],
        pin: Option<usize>,
    ) -> (i32, bool) {
        // 旧页一边读完一边释放、新页一边写一边要：释放的格子数组不进池子，直接给新页用，结束时剩下的再交给池子。
        sotty_alloc::recycling(|| self.resize_now(cols, rows, reflow, cursor, others, pin))
    }

    fn resize_now(
        &mut self,
        cols: u16,
        rows: u16,
        reflow: bool,
        cursor: &mut Tracked,
        others: &mut [Tracked],
        pin: Option<usize>,
    ) -> (i32, bool) {
        let cursor_row = self.active_y(cursor).unwrap_or(0);
        self.kept_out = 0;
        if cols == self.cols || !reflow {
            let keep = self.keep_row(cursor, others);
            if cols == self.cols
                && let Some(shift) = self.resize_rows_in_place(rows, cursor_row, keep)
            {
                return (shift, false);
            }
            return (self.rebuild(cols, rows, cursor_row, keep), false);
        }
        // 判断要不要从 scrollback 拉回行用 resize 前的光标行号，补行也按它算（libghostty 相同：它把
        // resize 前的光标坐标一路传下去）。
        if cols > self.cols {
            let remaining = (self.rows as usize).saturating_sub(cursor_row as usize + 1);
            let pin_active = self.reflow_cols(cols, cursor, others, remaining, pin);
            let keep = self.keep_row(cursor, others);
            (self.resize_rows(rows, cursor_row, keep), pin_active)
        } else {
            // 没有 scrollback 时 libghostty 滚动就删行，只有 resize 里改行数推出顶部的行留到 reflow
            // 之后才删（Screen.zig resize 的 eraseHistory）：这些行要和活动区一起 reflow，接回从它们
            // 折下来的续行。sotty 先删掉以前滚动留下的 `hidden` 行，改行数和 reflow 期间临时当作有
            // scrollback，写完再恢复上限、修剪。
            let none = !self.keeps_history();
            if none {
                self.prune();
                self.drop_hidden();
                self.max_history_bytes = usize::MAX;
            }
            let keep = self.keep_row(cursor, others);
            let shift = self.resize_rows(rows, cursor_row, keep);
            // 拉回了 scrollback 才查（libghostty 只在这条路上查）。
            let pulled = shift > 0 && pin.is_some_and(|i| self.active_y(&others[i]).is_some());
            let remaining = (rows as usize).saturating_sub(cursor_row as usize + 1);
            let pin_active = self.reflow_cols(cols, cursor, others, remaining, pin);
            if none {
                self.max_history_bytes = 0;
                self.prune();
            }
            (shift, pulled || pin_active)
        }
    }

    /// 跟踪点在活动区里的行号。
    fn active_y(&self, t: &Tracked) -> Option<u16> {
        let top = self.first_stable() + self.history() as u64;
        (t.row >= top && t.row < top + self.rows as u64).then(|| (t.row - top) as u16)
    }

    /// 行数变少时从底部往上删空行，删到这一行为止（不含）：活动区里最下面的跟踪点所在的行。
    fn keep_row(&self, cursor: &Tracked, others: &[Tracked]) -> u16 {
        std::iter::once(cursor)
            .chain(others)
            .filter_map(|t| self.active_y(t))
            .max()
            .unwrap_or(0)
    }

    /// 只改行数。
    fn resize_rows(&mut self, rows: u16, cursor_row: u16, keep: u16) -> i32 {
        if rows == self.rows {
            return 0;
        }
        match self.resize_rows_in_place(rows, cursor_row, keep) {
            Some(shift) => shift,
            None => self.rebuild(self.cols, rows, cursor_row, keep),
        }
    }

    /// 只改行数、要动的行都在最后一页里时原地改，不重建整个 PageList（拖窗口高度时每次都走这里）。
    /// 规则和 `rebuild` 一样；放不下（新的活动区超过最后一页的容量、要拉回的行在前一页里）时返回
    /// `None`，由调用方重建。
    fn resize_rows_in_place(&mut self, rows: u16, cursor_row: u16, keep: u16) -> Option<i32> {
        let old_rows = self.rows as usize;
        let new_rows = rows as usize;
        let cap = self.tail().cap() as usize;
        if new_rows > cap {
            return None;
        }
        let shift = if new_rows > old_rows {
            let grow = new_rows - old_rows;
            let pull = if cursor_row as usize == old_rows - 1 && self.keeps_history() {
                grow.min(self.history())
            } else {
                0
            };
            let blank = grow - pull;
            if pull > self.active_base() || self.tail().rows.len() + blank > cap {
                return None;
            }
            for _ in 0..blank {
                self.tail_mut().push_blank_row();
            }
            self.total_rows += blank;
            pull as i32
        } else {
            let excess = old_rows - new_rows;
            let base = self.active_base();
            let tail = self.tail();
            let mut dropped = 0;
            while dropped < excess && old_rows - 1 - dropped > keep as usize {
                let r = tail.rows[base + old_rows - 1 - dropped];
                if tail.cells(&r)[..r.len()].iter().any(|c| c.has_text()) {
                    break;
                }
                dropped += 1;
            }
            let n = tail.rows.len();
            self.tail_mut().truncate(n - dropped);
            self.total_rows -= dropped;
            -((excess - dropped) as i32)
        };
        self.rows = rows;
        self.page_cap = page_cap(self.cols, rows);
        let base = self.active_base();
        for r in &mut self.tail_mut().rows[base..] {
            r.flags.insert(super::RowFlags::DIRTY);
        }
        // 换到拷历史行的尺寸（例如 250×110 → 250×111）时，之前按原路径换页留下的半空历史页也缩，
        // 不然要等修剪掉才释放。缩过一次以后再 resize 只是逐页看一眼。
        if copies_history(cap, new_rows) {
            self.retire_history();
        }
        self.prune();
        Some(shift)
    }

    /// 把半空的历史页缩到实际行数，按缩完的字节数重新记账。
    fn retire_history(&mut self) {
        for i in 0..self.pages.len() - 1 {
            if let Slot::Live(page) = &mut self.pages[i]
                && retire(page)
            {
                let bytes = page.settle();
                self.history_bytes = self.history_bytes - self.accounted[i] + bytes;
                self.accounted[i] = bytes;
            }
        }
    }

    /// 把行搬进新尺寸的页，见 `resize`。列数不变时只搬最后几页（`untouched_pages`），前面的页原样留着：
    /// 只改行数时要动的只有活动区和从 scrollback 拉回的行，全部重搬的话代价和 scrollback 成正比。
    fn rebuild(&mut self, cols: u16, rows: u16, cursor_row: u16, keep: u16) -> i32 {
        let untouched = if cols == self.cols {
            self.untouched_pages(rows)
        } else {
            0
        };
        self.rebuild_from(untouched, cols, rows, cursor_row, keep)
    }

    /// 只改行数时可以原样留着的最老的页数：后面的页加起来要有新的行数那么多行，拉回的行才在要搬的页里。
    /// 旧的活动区不用另算，它总在最后一页里。没有 scrollback 时只有一页，返回 0，`hidden` 的行也跟着搬。
    fn untouched_pages(&self, rows: u16) -> usize {
        let need = rows as usize;
        let mut n = 0;
        for (i, slot) in self.pages.iter().enumerate().rev() {
            n += slot.rows().len();
            if n >= need {
                return i;
            }
        }
        0
    }

    /// 前 `untouched` 页原样留着，其余的行搬进新尺寸的页。
    fn rebuild_from(
        &mut self,
        untouched: usize,
        cols: u16,
        rows: u16,
        cursor_row: u16,
        keep: u16,
    ) -> i32 {
        debug_assert!(untouched == 0 || (cols == self.cols && self.keeps_history()));
        let old_rows = self.rows as usize;
        // 要搬的页先解开（原样留着的页不动，压着的照样压着）。
        for i in untouched..self.pages.len() {
            self.unpack_at(i);
        }
        let kept: VecDeque<Slot> = self.pages.drain(..untouched).collect();
        let kept_accounted: VecDeque<usize> = self.accounted.drain(..untouched).collect();
        let kept_rows: usize = kept.iter().map(|p| p.rows().len()).sum();
        // 上限为 0 时还没删掉的行（`hidden`）不搬，直接算修剪掉。
        let hidden = self.hidden();
        let mut all: Vec<(usize, Row)> = Vec::with_capacity(self.total_rows - kept_rows - hidden);
        for (pi, p) in self.pages.iter().enumerate() {
            all.extend(p.rows().iter().map(|r| (pi, *r)));
        }
        all.drain(..hidden);
        let mut shift: i32 = 0;
        let mut active_len = old_rows;
        if rows as usize > old_rows
            && cursor_row as usize == old_rows - 1
            && self.max_history_bytes > 0
        {
            // 光标在最后一行时才从 scrollback 拉回行，否则在底部补空行（和 libghostty 一致，
            // 见差异清单 grow-rows-pull-history）。没有 scrollback 的屏幕（alt screen）不拉：
            // 页里还留着缩小时推出顶部、按页修剪还没丢掉的行，拉回来内容就整体下移了，
            // libghostty 是在底部补空行（用户拖窗口时发现）。
            let pull = (rows as usize - old_rows).min(all.len() - old_rows);
            active_len += pull;
            shift += pull as i32;
        } else if (rows as usize) < old_rows {
            let excess = old_rows - rows as usize;
            // 最下面的跟踪点下方、没有文字的行（只有背景色的也算）直接丢掉，和 libghostty 一致。按截断
            // 到新列数之后的内容算：libghostty 不 reflow 时先改列再改行，截掉的部分和被截成两半、清掉的
            // 宽字符都不算文字。
            let first_active = all.len() - old_rows;
            let mut dropped = 0;
            while dropped < excess && old_rows - 1 - dropped > keep as usize {
                let (pi, r) = all[first_active + old_rows - 1 - dropped];
                let cells = &self.page(pi).cells(&r)[..r.len().min(cols as usize)];
                let split = cells.len() == cols as usize
                    && cols < self.cols
                    && cells[cells.len() - 1].wide() == super::Wide::Wide;
                let kept = &cells[..cells.len() - split as usize];
                if kept.iter().any(|c| c.has_text()) {
                    break;
                }
                dropped += 1;
            }
            all.truncate(all.len() - dropped);
            active_len -= dropped;
            shift -= (excess - dropped) as i32;
            active_len -= excess - dropped;
        }

        let mut next = PageList {
            history_bytes: kept_accounted.iter().sum(),
            pages: kept,
            pool: Vec::new(),
            cols,
            rows,
            page_cap: page_cap(cols, rows),
            max_history_bytes: self.max_history_bytes,
            accounted: kept_accounted,
            total_rows: 0,
            pruned: self.pruned + hidden as u64,
            next_serial: self.next_serial,
            remap: Vec::new(),
            kept_out: 0,
            count_from_active_top: self.count_from_active_top,
            activity: self.activity + 1,
            unpacked: self.unpacked,
        };
        let mut page = next.alloc_page();
        let blank_rows = rows as usize - active_len.min(rows as usize);
        let n = all.len();
        for (idx, (pi, r)) in all.into_iter().enumerate() {
            // 活动区必须整个落在最后一页：剩下的行（加上要补的空行）放不下时就先换页。
            let remaining = n - idx + blank_rows;
            if page.is_full()
                || (remaining <= rows as usize && page.rows.len() + remaining > page.cap() as usize)
            {
                // 为了让活动区落在最后一页而提前换页时，这一页没写满。
                retire(&mut page);
                let bytes = page.settle();
                next.history_bytes += bytes;
                next.accounted.push_back(bytes);
                next.pages.push_back(Slot::Live(page));
                page = next.alloc_page();
            }
            page.copy_row_from(self.page(pi), &r);
            let i = page.rows.len() - 1;
            fix_edge(&mut page, i, self.cols, cols);
            page.rows[i].flags.insert(super::RowFlags::DIRTY);
        }
        for _ in 0..blank_rows {
            page.push_blank_row();
        }
        next.total_rows = kept_rows + n + blank_rows;
        next.pages.push_back(Slot::Live(page));
        next.accounted.push_back(0);
        // 原样留着的页里可能有原路径换页留下的半空页，换到拷历史行的尺寸时也缩，和原地改一样。
        if copies_history(next.page_cap as usize, rows as usize) {
            next.retire_history();
        }
        next.prune();
        *self = next;
        shift
    }

    #[cfg(test)]
    pub(crate) fn check(&self) {
        self.check_with(true);
    }

    /// 同 [`PageList::check`]，`free_slots` 见 [`Page::check_with`]。
    #[cfg(any(test, feature = "invariants"))]
    pub(crate) fn check_with(&self, free_slots: bool) {
        let mut total = 0;
        let mut scratch = None;
        let last = self.pages.len() - 1;
        for (i, slot) in self.pages.iter().enumerate() {
            total += slot.rows().len();
            let p = match slot {
                Slot::Live(page) => {
                    page.check_with(free_slots);
                    // 历史页记的账不低于实际占用，上限才管得住内存。
                    let real: usize = page.capacity_bytes().iter().sum();
                    assert!(
                        i == last || self.accounted[i] >= real,
                        "第 {i} 页记账 {} 字节，实际占 {real}",
                        self.accounted[i]
                    );
                    continue;
                }
                Slot::Packed(p) => p,
            };
            // 压着的页：解开以后照常查，行元数据、text_end、超链接的账目要和解出来的一致。
            let page = p.unpack_into(&mut scratch);
            page.check_with(free_slots);
            assert_eq!(page.rows, p.rows, "压着的页的行元数据和解出来的不一样");
            for (i, row) in page.rows.iter().enumerate() {
                assert_eq!(
                    p.text_end(i),
                    page.text_end(row),
                    "压着的页第 {i} 行的 text_end 不对"
                );
            }
            let mut ids: Vec<u32> = page.link_ids().collect();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(
                p.link_ids().collect::<Vec<_>>(),
                ids,
                "压着的页的超链接 id 不对"
            );
            assert_eq!(
                p.link_cells(),
                page.link_cells(),
                "压着的页的超链接格子数不对"
            );
        }
        assert_eq!(total, self.total_rows, "total_rows 不对");
        assert!(
            matches!(self.pages.back(), Some(Slot::Live(_))),
            "最后一页是压着的"
        );
        assert!(
            self.tail().rows.len() >= self.rows as usize,
            "活动区不在最后一页"
        );
        let sum: usize = self.accounted.iter().sum();
        assert_eq!(sum, self.history_bytes, "history_bytes 不对");
        // 新页的容量跟着尺寸走：留着旧值的话活动区没有余量，每滚一行都要换页。
        assert_eq!(
            self.page_cap,
            page_cap(self.cols, self.rows),
            "page_cap 不对"
        );
    }
}

/// 截断后行尾如果只剩宽字符的前半格，把它清掉。
/// 不 reflow 改列数之后修行尾：变窄时落在新的最后一列的宽字符清掉；变宽时原来最后一列的
/// spacer head 改成窄格（只改宽窄标记），软换行和续行标记也去掉：行尾多出来的空格不是内容，留着
/// 标记，之后 reflow 会把它们当成内容折进去。libghostty 在页容量不够、逐行 cloneRowFrom 时也是
/// 这样（page.zig clonePartialRowFrom），容量够时保留标记（差异清单
/// `resize-noreflow-grow-clears-wrap`）。
fn fix_edge(page: &mut Page, i: usize, old_cols: u16, cols: u16) {
    let mut r = page.row_mut(i);
    if cols > old_cols {
        r.row.flags.remove(super::RowFlags::WRAPPED);
        r.row.flags.remove(super::RowFlags::WRAP_CONT);
    }
    if cols < old_cols {
        let last = cols as usize - 1;
        if r.cells[last].wide() == super::Wide::Wide {
            r.set(last, super::Cell::BLANK);
        }
    } else if cols > old_cols {
        let last = old_cols as usize - 1;
        if r.cells[last].wide() == super::Wide::SpacerHead {
            r.cells[last].set_wide(super::Wide::Narrow);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Cell, RowFlags, Wide};
    use super::*;

    /// 交接导入：压着的页记的账大得离谱时返回 Err，不拿它去加 `history_bytes`（会溢出）。
    #[test]
    fn import_refuses_a_huge_packed_account() {
        let mut page = Page::new(80, 2, 1);
        page.push_blank_row();
        let packed = |accounted: u64| {
            let mut out = Out::default();
            for v in [80, 2, 0, 2] {
                out.u(v);
            }
            let head = out.buf.len();
            out.b(false);
            out.u(accounted);
            page.pack().export(&mut out);
            let mut imp = PageList::import_head(&mut In::new(&out.buf)).unwrap();
            imp.page(&mut In::new(&out.buf[head..]))
        };
        assert!(packed(MAX_PACKED_ACCOUNTED).is_ok());
        assert!(packed(u64::MAX).is_err());
    }

    fn write_line(list: &mut PageList, y: usize, text: &str) {
        write_at(list, y, 0, text);
    }

    /// 同 [`write_line`]，后面再写 20 个带组合字符的 é：旁表有内容，缩页以后按新的行数重新记账（`settle`）
    /// 的路径才查得到。
    fn write_marked_line(list: &mut PageList, y: usize, text: &str) {
        write_line(list, y, text);
        let base = list.active_base();
        let mut r = list.tail_mut().row_mut(base + y);
        for x in 10..30 {
            r.set(x, Cell::new('e', Wide::Narrow, 0));
            r.append_grapheme(x, '\u{301}');
        }
    }

    /// 从第 `x` 列起写。
    fn write_at(list: &mut PageList, y: usize, x: usize, text: &str) {
        let base = list.active_base();
        let mut r = list.tail_mut().row_mut(base + y);
        for (i, c) in text.chars().enumerate() {
            r.set(x + i, Cell::new(c, Wide::Narrow, 0));
        }
    }

    /// 每格一种颜色、每 4 格一个组合字符写满上限，再写纯文本：历史页实际占的内存（按容量算）一直不超过
    /// 上限，从 pool 拿回来的页不留着上一轮长大的样式表和旁表。
    #[test]
    fn styled_history_stays_within_the_limit() {
        let max = 2 << 20;
        let mut l = PageList::new(200, 50, max);
        let real = |l: &PageList| -> usize {
            let n = l.pages.len() - 1;
            l.pages
                .range(..n)
                .map(|s| match s {
                    Slot::Live(p) => p.capacity_bytes().iter().sum::<usize>(),
                    Slot::Packed(_) => unreachable!(),
                })
                .sum()
        };
        let mut most = 0;
        for i in 0..3000u32 {
            let y = l.active_base() + 49;
            if i < 1500 {
                for x in 0..200u32 {
                    let [_, r, g, b] = (i * 200 + x).to_be_bytes();
                    let style = super::super::Style {
                        fg: sotty_core::Color::rgb(sotty_core::Rgb { r, g, b }),
                        ..Default::default()
                    };
                    let id = l.tail_mut().intern_style(&style);
                    let mut row = l.tail_mut().row_mut(y);
                    row.set(x as usize, Cell::new('x', Wide::Narrow, id));
                    if x % 4 == 0 {
                        row.append_grapheme(x as usize, '\u{301}');
                    }
                }
            } else {
                write_line(&mut l, 49, "plain");
            }
            l.push_row();
            most = most.max(real(&l));
            if i % 100 == 0 {
                l.check();
            }
        }
        assert!(l.history() > 0);
        assert!(most <= max, "历史页最多占 {most} 字节，上限 {max}");
    }

    /// 压过又解开的页，表是从空长起来的，样式 Vec 的容量是 2 的幂，比项数大。行数正好等于容量的页（拷
    /// 历史行的尺寸，这里 400×120）解开以后格子数组一样大，样式表的账要按 2 的幂留才不低于实际占用
    /// （`check` 查）。每行 5 种样式。
    #[test]
    fn unpacked_exact_pages_stay_within_the_account() {
        if small_pages() {
            return;
        }
        let mut l = PageList::new(400, 120, usize::MAX);
        assert!(copies_history(l.page_cap as usize, 120));
        for _ in 0..1_000 {
            let y = l.active_base() + 119;
            for x in 0..5 {
                let style = super::super::Style {
                    fg: sotty_core::Color::indexed(x as u8 + 1),
                    ..Default::default()
                };
                let id = l.tail_mut().intern_style(&style);
                l.tail_mut()
                    .row_mut(y)
                    .set(x, Cell::new('s', Wide::Narrow, id));
            }
            l.push_row();
        }
        while l.compress_step(&[]) {}
        assert!(l.packed_slots().iter().filter(|&&p| p).count() >= 3);
        l.unpack(0..l.history());
        assert!(!l.packed_slots().iter().any(|&p| p));
        l.check();
    }

    /// 不 reflow 的 resize，光标在活动区第 `y` 行。
    fn truncate_resize(l: &mut PageList, cols: u16, rows: u16, y: u16) -> i32 {
        let mut cursor = Tracked {
            row: l.first_stable() + l.history() as u64 + y as u64,
            col: 0,
        };
        l.resize(cols, rows, false, &mut cursor, &mut [], None).0
    }

    fn line(page: &Page, row: &Row) -> String {
        page.cells(row)
            .iter()
            .map(|c| c.codepoint().unwrap_or(' '))
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    fn active(list: &PageList) -> Vec<String> {
        let base = list.active_base();
        let tail = list.tail();
        tail.rows[base..].iter().map(|r| line(tail, r)).collect()
    }

    #[test]
    fn scrolling_crosses_pages_and_keeps_history() {
        let mut l = PageList::new(10, 3, usize::MAX);
        let n = l.page_cap as usize * 2 + 5;
        for i in 0..n {
            write_line(&mut l, 2, &format!("{i}"));
            l.push_row();
        }
        l.check();
        assert_eq!(l.pages.len(), 3);
        assert_eq!(l.history(), n);
        assert_eq!(
            active(&l),
            [format!("{}", n - 2), format!("{}", n - 1), String::new()]
        );
        // 最初的 3 个空行里，前两行成了最老的历史，第 3 行写了 "0"。
        let hist: Vec<String> = l
            .resident()
            .rows_from(0)
            .take(4)
            .map(|(p, r)| line(p, r))
            .collect();
        assert_eq!(hist, ["", "", "0", "1"]);
        let cap = l.page_cap as usize;
        let around: Vec<String> = l
            .resident()
            .rows_from(cap - 1)
            .take(3)
            .map(|(p, r)| line(p, r))
            .collect();
        assert_eq!(
            around,
            [
                format!("{}", cap - 3),
                format!("{}", cap - 2),
                format!("{}", cap - 1)
            ]
        );
    }

    #[test]
    fn byte_limit_prunes_whole_pages() {
        let mut l = PageList::new(10, 3, 1);
        let n = l.page_cap as usize * 3;
        for i in 0..n {
            write_line(&mut l, 2, &format!("{i}"));
            l.push_row();
        }
        l.check();
        assert_eq!(l.pages.len(), 1, "上限 1 字节：离开末尾的页立刻被丢掉");
        assert!(l.history() < l.page_cap as usize);
        assert_eq!(
            active(&l),
            [format!("{}", n - 2), format!("{}", n - 1), String::new()]
        );
    }

    #[test]
    fn alt_screen_keeps_no_history() {
        let mut l = PageList::new(10, 3, 0);
        let mut most_kept = 0;
        for i in 0..5000 {
            write_line(&mut l, 2, &format!("{i}"));
            l.push_row();
            // 滚出活动区的行要等最后一页满了才一次删掉（每滚一行的开销才是 O(1)），删之前对外不存在：
            // 没有 history，从最老一行迭代只有活动区，第 0 行上面没有行，稳定编号照常往前走
            // （复查发现原先最多留着一页看得到的行）。
            assert_eq!(l.history(), 0, "第 {i} 行之后");
            assert_eq!(l.resident().rows_from(0).count(), 3, "第 {i} 行之后");
            assert!(l.row_above_active_mut().is_none(), "第 {i} 行之后");
            assert_eq!(l.first_stable(), i as u64 + 1);
            most_kept = most_kept.max(l.tail().rows.len());
        }
        assert!(most_kept > 3, "按页批量删，不是每行都删");
        l.check();
        assert_eq!(active(&l), ["4998", "4999", ""]);
        assert_eq!(l.pages.len(), 1);
        assert_eq!(l.first_stable(), 5000);
        // 缩小行数时推出活动区的行也不留。
        truncate_resize(&mut l, 10, 2, 2);
        l.check();
        assert_eq!(l.history(), 0);
        assert_eq!(l.first_stable(), 5001);
        assert_eq!(active(&l), ["4999", ""]);
    }

    /// 往回迭代和往前迭代出的行相同、顺序相反，跨页、有没修剪的隐藏行时都一样。
    #[test]
    fn rows_back_from_reverses_rows_from() {
        // 列数大，一页只放几十行。
        for max in [usize::MAX, 0] {
            let mut l = PageList::new(3000, 3, max);
            for i in 0..300 {
                write_line(&mut l, 2, &format!("{i}"));
                l.push_row();
            }
            let all: Vec<*const Row> = l
                .resident()
                .rows_from(0)
                .map(|(_, r)| r as *const Row)
                .collect();
            assert!(
                max == 0 || l.pages.len() > 2,
                "要跨页：{} 页",
                l.pages.len()
            );
            for start in 0..all.len() {
                let back: Vec<*const Row> = l
                    .resident()
                    .rows_back_from(start)
                    .map(|(_, r)| r as *const Row)
                    .collect();
                let want: Vec<*const Row> = all[..=start].iter().rev().copied().collect();
                assert_eq!(back, want, "max {max} start {start}");
            }
            assert_eq!(l.resident().rows_back_from(all.len()).count(), 0);
        }
    }

    /// 只改行数、原地改不了时只重搬最后几页：前面的页还是原来那些（serial 不变），结果和全部重搬一样。
    /// 变高（要拉回前一页的行、活动区超过最后一页的容量）和变矮都走到，光标在最后一行和不在都走到。
    /// 有字节上限时修剪的边界和全部重搬不同，只比活动区，再查账目和上限。新的行数为 `None` 时取最后两页
    /// 的行数之和，正好凑够，前一页不用搬。
    #[test]
    fn rows_only_rebuild_moves_only_the_last_pages() {
        if small_pages() {
            return;
        }
        // 2000 列：一页 30 行，40 行以上按 2 × 行数 + 8 算，最后一页放不下新的活动区，要重建。
        let cases = [
            (3, Some(45), 2),
            (3, Some(45), 0),
            (45, Some(3), 44),
            (45, Some(3), 10),
            (20, Some(29), 19),
            (3, None, 2),
            (45, None, 44),
        ];
        for (max, (from, to, cursor)) in [usize::MAX, 20 << 20]
            .into_iter()
            .flat_map(|m| cases.map(|c| (m, c)))
        {
            let fill = |l: &mut PageList| {
                for i in 0..2000 {
                    write_line(l, from as usize - 1, &format!("{i}"));
                    l.push_row();
                }
            };
            let mut a = PageList::new(2000, from, max);
            let mut b = PageList::new(2000, from, max);
            fill(&mut a);
            fill(&mut b);
            let before: Vec<u64> = a.pages.iter().map(|p| p.live().unwrap().serial).collect();
            let to = to.unwrap_or_else(|| {
                let k = a.pages.len();
                a.pages
                    .range(k - 2..)
                    .map(|p| p.rows().len())
                    .sum::<usize>() as u16
            });
            // 重搬的是凑够新的行数的最少几页（旧的活动区总在最后一页里）。
            let untouched = a.untouched_pages(to);
            let need = to as usize;
            let rows_after = |i: usize| a.pages.range(i..).map(|p| p.rows().len()).sum::<usize>();
            assert!(untouched > 0, "{from} → {to}：全部重搬了");
            assert!(rows_after(untouched) >= need, "{from} → {to}");
            assert!(rows_after(untouched + 1) < need, "{from} → {to}：多搬了页");
            let sa = a.rebuild(2000, to, cursor, cursor);
            let sb = b.rebuild_from(0, 2000, to, cursor, cursor);
            let after: Vec<u64> = a.pages.iter().map(|p| p.live().unwrap().serial).collect();
            // 有上限时重搬出来的页可能比原来的多记一点账，超出上限，最前面的页被修剪掉；留下来的不动的页
            // 原样。
            let gone = before
                .iter()
                .position(|&s| s == after[0])
                .unwrap_or(before.len());
            assert!(
                gone < untouched && (gone == 0 || max != usize::MAX),
                "{from} → {to}"
            );
            assert_eq!(
                after[..untouched - gone],
                before[gone..untouched],
                "{from} → {to}"
            );
            assert_eq!(sa, sb, "{from} → {to}：光标偏移");
            let dump = |l: &PageList| {
                let rows: Vec<String> =
                    l.resident().rows_from(0).map(|(p, r)| line(p, r)).collect();
                (rows, l.history(), l.first_stable(), l.rows, l.total_rows)
            };
            if max == usize::MAX {
                assert_eq!(dump(&a), dump(&b), "{from} → {to}");
            } else {
                assert_eq!(active(&a), active(&b), "{from} → {to}");
                assert!(a.history_bytes <= max);
            }
            assert_eq!(a.history_bytes, a.accounted.iter().sum::<usize>());
            a.check();
        }
    }

    /// 只搬最后几页和全部重搬逐格一样，内容放全：页边界上的软换行和续行、行尾的 spacer head 加下一行
    /// 行首的宽字符、prompt 和 prompt 续行、语义区、受保护的格子、样式、grapheme、超链接。写入的行数
    /// 换 8 种，页边界跟着挪。有上限时两边修剪的边界不同，比共同的后缀和末尾的稳定编号，再查账目和上限。
    #[test]
    fn rows_only_rebuild_keeps_rich_content_like_full() {
        use super::super::Semantic;
        let fg = |n: usize| super::super::Style {
            fg: sotty_core::Color::indexed(n as u8),
            ..Default::default()
        };
        // 1000 列：一页按字节算 60 行，45 行时按行数算 98 行。1 MiB 也留得下一两页历史。
        let cols = 1000u16;
        // 第 `i` 行写在活动区最后一行，按 `i % 6` 轮流换内容。
        let put = |l: &mut PageList, i: usize| {
            let y = l.active_base() + l.rows as usize - 1;
            let style = l.tail_mut().intern_style(&fg(i % 7 + 1));
            let at = |sem, c| Cell::template(style, sem).with_char(c, Wide::Narrow);
            let mut r = l.tail_mut().row_mut(y);
            let flags = match i % 6 {
                0 => {
                    for x in 0..40 {
                        r.set(x, Cell::new('a', Wide::Narrow, style));
                    }
                    let mut head = Cell::BLANK;
                    head.set_wide(Wide::SpacerHead);
                    r.set(cols as usize - 1, head);
                    vec![RowFlags::WRAPPED]
                }
                1 => {
                    r.set(0, Cell::new('中', Wide::Wide, style));
                    r.set(1, Cell::new(' ', Wide::SpacerTail, style));
                    r.set(2, Cell::new('c', Wide::Narrow, 0));
                    vec![RowFlags::WRAP_CONT]
                }
                2 => {
                    for (x, c) in "$ ".chars().enumerate() {
                        r.set(x, at(Semantic::Prompt, c));
                    }
                    for (x, c) in "ls".chars().enumerate() {
                        r.set(2 + x, at(Semantic::Input, c));
                    }
                    vec![RowFlags::PROMPT, RowFlags::WRAPPED]
                }
                3 => {
                    for (x, c) in "-la".chars().enumerate() {
                        r.set(x, at(Semantic::Input, c));
                    }
                    vec![RowFlags::PROMPT_CONT, RowFlags::WRAP_CONT]
                }
                4 => {
                    r.set(0, Cell::new('p', Wide::Narrow, style).protected());
                    r.set(1, Cell::new('e', Wide::Narrow, style));
                    r.append_grapheme(1, '\u{301}');
                    r.set(2, Cell::new('L', Wide::Narrow, 0));
                    r.set_link(2, i as u32 + 1);
                    vec![]
                }
                _ => {
                    for (x, c) in format!("{i}").chars().enumerate() {
                        r.set(x, at(Semantic::Output, c));
                    }
                    vec![]
                }
            };
            for f in flags {
                l.tail_mut().rows[y].flags.insert(f);
            }
        };
        type Grid = (
            usize,
            Option<char>,
            Wide,
            super::super::Style,
            Semantic,
            bool,
            Option<String>,
            Option<u32>,
        );
        let dump = |l: &PageList| -> Vec<(Vec<Grid>, Vec<bool>)> {
            l.resident()
                .rows_from(0)
                .map(|(p, r)| {
                    // 空白格不比（spacer head 前面那一长段），省时间。
                    let cells = p.cells(r)[..r.len()]
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| **c != Cell::BLANK)
                        .map(|(x, c)| {
                            (
                                x,
                                c.codepoint(),
                                c.wide(),
                                p.styles.get(c.style()),
                                c.semantic(),
                                c.is_protected(),
                                p.grapheme_extra(r, x).map(str::to_string),
                                p.link(r, x),
                            )
                        })
                        .collect();
                    let flags = [
                        RowFlags::WRAPPED,
                        RowFlags::WRAP_CONT,
                        RowFlags::PROMPT,
                        RowFlags::PROMPT_CONT,
                        RowFlags::GRAPHEME,
                        RowFlags::LINK,
                    ]
                    .map(|f| r.flags.contains(f))
                    .to_vec();
                    (cells, flags)
                })
                .collect()
        };
        let last = |l: &PageList| l.first_stable() + (l.history() + l.rows as usize) as u64;
        let mut runs = 0;
        for max in [usize::MAX, 20 << 20, 1 << 20] {
            // 20 MiB 时要写到 2600 行以上才开始修剪。
            let base = if max == 20 << 20 { 2_600 } else { 600 };
            for lines in (0..8).map(|k| base + k * 7) {
                for (from, to, cursor) in [(3, 45, 2), (45, 3, 44), (20, 29, 19)] {
                    let msg = format!("上限 {max}，{lines} 行，{from} → {to}");
                    let mut a = PageList::new(cols, from, max);
                    let mut b = PageList::new(cols, from, max);
                    for i in 0..lines {
                        put(&mut a, i);
                        put(&mut b, i);
                        a.push_row();
                        b.push_row();
                    }
                    assert!(a.untouched_pages(to) > 0, "{msg}：全部重搬了");
                    let sa = a.rebuild(cols, to, cursor, cursor);
                    let sb = b.rebuild_from(0, cols, to, cursor, cursor);
                    assert_eq!(sa, sb, "{msg}：光标偏移");
                    let (da, db) = (dump(&a), dump(&b));
                    if max == usize::MAX {
                        assert_eq!(da, db, "{msg}");
                    } else {
                        let k = da.len().min(db.len());
                        assert!(k >= to as usize, "{msg}");
                        assert_eq!(da[da.len() - k..], db[db.len() - k..], "{msg}");
                        assert!(a.history_bytes <= max, "{msg}");
                        assert!(
                            a.first_stable() > 0 && b.first_stable() > 0,
                            "{msg}：没有修剪"
                        );
                    }
                    assert_eq!(last(&a), last(&b), "{msg}：末尾的稳定编号");
                    assert_eq!(a.history_bytes, a.accounted.iter().sum::<usize>(), "{msg}");
                    a.check();
                    runs += 1;
                }
            }
        }
        assert_eq!(runs, 72);
    }

    /// 只改行数：原地改和整个重建的结果一样（行内容、scrollback 行数、稳定编号、光标偏移）。
    /// scrollback 不设上限或为 0：有上限时重建会把行重新装满每一页，修剪的边界本来就会不同。
    /// 列数取得很大，一页只放几十行，这样要拉回的行常常在前一页里，退回重建的路径也会走到。
    #[test]
    fn rows_only_resize_in_place_matches_rebuild() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut rng = |k: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % k
        };
        // 只看每行前 `len` 格：后面一定是空的，2000 列整行转成字符串太慢。
        let dump = |l: &PageList| {
            let rows: Vec<Vec<Option<char>>> = l
                .resident()
                .rows_from(0)
                .map(|(p, r)| {
                    p.cells(r)[..r.len()]
                        .iter()
                        .map(|c| c.codepoint())
                        .collect()
                })
                .collect();
            (rows, l.history(), l.first_stable(), l.rows)
        };
        let (mut in_place, mut rebuilt) = (0, 0);
        for max in [usize::MAX, 0] {
            for _ in 0..60 {
                let mut a = PageList::new(2000, 1 + rng(8) as u16, max);
                let mut b = PageList::new(a.cols, a.rows, max);
                for step in 0..40 {
                    match rng(3) {
                        0 => {
                            let y = rng(a.rows as u64) as usize;
                            let text = if rng(3) == 0 {
                                String::new()
                            } else {
                                format!("{step}")
                            };
                            // 有的行只在后面几列有字：删空行时要看整行，不能只看第一格。
                            let x = if rng(2) == 0 { 0 } else { 1 + rng(60) as usize };
                            write_at(&mut a, y, x, &text);
                            write_at(&mut b, y, x, &text);
                        }
                        1 => {
                            for _ in 0..1 + rng(30) {
                                a.push_row();
                                b.push_row();
                            }
                        }
                        _ => {
                            // 一半的时候行数接近或超过页容量（2000 列时是 30 行，行数多了按
                            // 2 × 行数 + 8 算）：page_cap 跟着变，原地改放不下时退回重建。
                            let rows = if rng(2) == 0 {
                                1 + rng(12) as u16
                            } else {
                                20 + rng(30) as u16
                            };
                            // 一半的时候光标在最后一行，这时变高才会从 scrollback 拉回行。
                            let cursor = if rng(2) == 0 {
                                a.rows - 1
                            } else {
                                rng(a.rows as u64) as u16
                            };
                            let serial = a.tail().serial;
                            let cols = a.cols;
                            let sa = truncate_resize(&mut a, cols, rows, cursor);
                            // 对照是全部重搬：`a` 退回重建时只搬最后几页。
                            let sb = b.rebuild_from(0, b.cols, rows, cursor, cursor);
                            in_place += usize::from(a.tail().serial == serial);
                            rebuilt += usize::from(a.tail().serial != serial);
                            assert_eq!(sa, sb, "光标偏移");
                            assert_eq!(dump(&a), dump(&b), "第 {step} 步之后");
                        }
                    }
                }
                // check() 要扫整页的格子，每个序列只查一次。
                a.check();
                b.check();
            }
        }
        // 两条路径都要走到：实测原地 1308 次、重建 270 次。
        assert!(
            in_place > 1000 && rebuilt > 20,
            "原地 {in_place} 次，重建 {rebuilt} 次"
        );
    }

    /// reflow 写的过程中就按上限丢页（`prune_written`），结果要和不限上限写完、再按上限 `prune()`
    /// 完全一样：行的内容和标记、修剪掉的行数、跟踪点。先跳过了注定被修剪掉的行（`doomed_rows`）时，
    /// 输出页在别的地方切开，修剪掉的行数会差一点：这时比的是留下的行是完整输出的后缀、和写完再修剪
    /// 差不到一页、字节在上限以内，两边都留着的跟踪点离末尾一样远，光标留着。内容里有空行、空的续行、
    /// 行尾的 spacer head、不成对的软换行标记，都是 `doomed_rows` 容易估多的地方（复查员 ac7、自查）。
    #[test]
    fn reflow_prunes_while_writing_like_after() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rng = |k: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % k
        };
        let dump = |l: &PageList| {
            let rows: Vec<(Vec<Option<char>>, bool, bool)> = l
                .resident()
                .rows_from(0)
                .map(|(p, r)| {
                    let text = p.cells(r)[..r.len()]
                        .iter()
                        .map(|c| c.codepoint())
                        .collect();
                    (
                        text,
                        r.flags.contains(RowFlags::WRAPPED),
                        r.flags.contains(RowFlags::WRAP_CONT),
                    )
                })
                .collect();
            (rows, l.pruned, l.first_stable(), l.history())
        };
        let (mut pruned_early, mut skipped) = (0, 0);
        for trial in 0..16 {
            // 一页约 480 KB：上限不到一页（最老的页一写完就该丢，这时"后面至少一屏"的条件才起作用）、
            // 一两页、好几页。上限 0 不在这里比：那时最后一页里还没删的行（`hidden`）不参与 reflow，
            // 把 b 的上限放开就多出这些行。
            let limit = [100_000, 600_000, 1_500_000, 3_000_000][trial % 4];
            let cols = 4 + rng(20) as u16;
            let rows = 2 + rng(8) as u16;
            let mut a = PageList::new(cols, rows, limit);
            let mut b = PageList::new(cols, rows, limit);
            let mut wrapped = false;
            for i in 0..4000 + rng(8000) {
                a.push_row();
                b.push_row();
                let y = rows as usize - 1;
                // 有的行是空的（续行的话就是空的续行，和下一行接着写）。行号截到一行以内（4 列写不下 10000）。
                let mut text = if rng(6) == 0 {
                    String::new()
                } else {
                    format!("{i}")
                };
                text.truncate(cols as usize);
                write_line(&mut a, y, &text);
                write_line(&mut b, y, &text);
                // 有的行软换行到下一行，下一行是续行；软换行的行有一半在行尾留 spacer head（宽字符折到
                // 下一行），八分之一的续行标记和上一行不成对（清屏、IL、DL、EL 只清本行的标记）。
                let wraps = rng(4) == 0;
                let head = wraps && rng(2) == 0 && text.len() < cols as usize - 1;
                let cont = wrapped != (rng(8) == 0);
                for l in [&mut a, &mut b] {
                    let base = l.active_base();
                    if head {
                        let mut h = Cell::BLANK;
                        h.set_wide(Wide::SpacerHead);
                        l.tail_mut().row_mut(base + y).set(cols as usize - 1, h);
                    }
                    let flags = &mut l.tail_mut().rows[base + y].flags;
                    if cont {
                        flags.insert(RowFlags::WRAP_CONT);
                    }
                    if wraps {
                        flags.insert(RowFlags::WRAPPED);
                    }
                }
                wrapped = wraps;
            }
            b.max_history_bytes = usize::MAX;
            let top = a.first_stable() + a.history() as u64;
            let mut ca = Tracked {
                row: top + rng(rows as u64),
                col: rng(cols as u64) as u16,
            };
            let mut oa: Vec<Tracked> = (0..3)
                .map(|_| Tracked {
                    row: a.first_stable() + rng(a.history() as u64 + rows as u64),
                    col: rng(cols as u64) as u16,
                })
                .collect();
            let (mut cb, mut ob) = (ca, oa.clone());
            let to = if rng(3) == 0 {
                2 + rng(cols as u64) as u16
            } else {
                200 + rng(300) as u16
            };
            let (first, hidden) = (a.pruned, a.hidden());
            let doomed = a.doomed_rows(to, hidden);
            a.resize(to, rows, true, &mut ca, &mut oa, None);
            b.resize(to, rows, true, &mut cb, &mut ob, None);
            // 跳过的行也计入 `pruned`，只数跳过以外还丢了页的次数。
            pruned_early += usize::from(a.pruned > first + (hidden + doomed) as u64);
            let full = dump(&b).0;
            b.max_history_bytes = limit;
            b.prune();
            a.check();
            let msg = format!("第 {trial} 次：{cols} → {to} 列，上限 {limit}，跳过 {doomed} 行");
            if doomed == 0 {
                assert_eq!(dump(&a), dump(&b), "{msg}");
                assert_eq!((ca, oa), (cb, ob), "{msg}的跟踪点");
                continue;
            }
            skipped += 1;
            let (ra, rb) = (dump(&a).0, dump(&b).0);
            assert_eq!(ra[..], full[full.len() - ra.len()..], "{msg}");
            assert!(
                ra.len().abs_diff(rb.len()) <= page_cap(to, rows) as usize,
                "{msg}：留下 {} 行，写完再修剪留下 {} 行",
                ra.len(),
                rb.len()
            );
            assert!(a.history_bytes <= limit, "{msg}");
            let end = |l: &PageList| l.first_stable() + (l.history() + rows as usize) as u64;
            assert!(ca.row >= a.first_stable(), "{msg}：光标被修剪掉了");
            for (pa, pb) in std::iter::once(&ca)
                .chain(&oa)
                .zip(std::iter::once(&cb).chain(&ob))
            {
                if pa.row >= a.first_stable() && pb.row >= b.first_stable() {
                    assert_eq!(
                        (end(&a) - pa.row, pa.col),
                        (end(&b) - pb.row, pb.col),
                        "{msg}的跟踪点"
                    );
                }
            }
        }
        // 实测换 30 个种子是 6–14 次。
        assert!(pruned_early >= 4, "跳过以外还丢页的只有 {pruned_early} 次");
        assert!(
            (4..16).contains(&skipped),
            "跳过注定被修剪的行发生了 {skipped} 次"
        );
    }

    /// `doomed_rows` 只能估少：从它跳过的那一行起，不限上限写出来的行数要够留下的行数（上限能放下的空页
    /// 数加三页）。估多了，留下的就比写完再修剪少：软换行行尾的 spacer head 不写（自查），空的续行和下一行
    /// 接着写，软换行和续行的标记可以不成对（复查员 ac7）。跳过的那一行前面要正好换行（`Writer::row` 的
    /// 规则），不然那一段被切开，留下的就不是完整输出的后缀。内容里有宽字符、行尾的 spacer head、带提示符
    /// 标记的空行、空的续行、不成对的标记。
    #[test]
    fn doomed_rows_never_overestimates() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut rng = |k: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % k
        };
        let mut judged = 0;
        for trial in 0..24 {
            let cols = 5 + rng(30) as u16;
            let rows = 2 + rng(8) as u16;
            let to = if rng(3) == 0 {
                2 + rng(cols as u64) as u16
            } else {
                cols + 1 + rng(400) as u16
            };
            let limit = [1, 100_000, 600_000][trial % 3];
            let mut l = PageList::new(cols, rows, usize::MAX);
            let mut cont = false;
            for _ in 0..3000 + rng(4000) {
                l.push_row();
                let wrapped = rng(3) == 0;
                // 软换行的行写满；其余的随机长度，有的是空行。
                let len = if wrapped {
                    cols as usize
                } else {
                    rng(cols as u64 + 1) as usize
                };
                let base = l.active_base();
                let y = base + rows as usize - 1;
                let mut r = l.tail_mut().row_mut(y);
                let mut x = 0;
                while x < len {
                    if wrapped && x == cols as usize - 1 && rng(2) == 0 {
                        let mut head = Cell::BLANK;
                        head.set_wide(Wide::SpacerHead);
                        r.set(x, head);
                        x += 1;
                    } else if x + 1 < len && rng(3) == 0 {
                        r.set(x, Cell::new('中', Wide::Wide, 0));
                        r.set(x + 1, Cell::new(' ', Wide::SpacerTail, 0));
                        x += 2;
                    } else {
                        r.set(x, Cell::new('a', Wide::Narrow, 0));
                        x += 1;
                    }
                }
                let flags = &mut l.tail_mut().rows[y].flags;
                // 八分之一的行续行标记和上一行的软换行不成对（清屏、IL、DL、EL 只清本行的标记）。
                if cont != (rng(8) == 0) {
                    flags.insert(RowFlags::WRAP_CONT);
                }
                if wrapped {
                    flags.insert(RowFlags::WRAPPED);
                }
                if len == 0 && rng(4) == 0 {
                    flags.insert(RowFlags::PROMPT);
                }
                cont = wrapped;
            }
            l.check();
            l.max_history_bytes = limit;
            let doomed = l.doomed_rows(to, l.hidden());
            l.max_history_bytes = usize::MAX;
            if doomed == 0 {
                continue;
            }
            judged += 1;
            let msg = format!("第 {trial} 次：{cols} → {to} 列，上限 {limit}，跳过 {doomed} 行");
            let (page, prev) = l.resident().rows_from(doomed - 1).next().unwrap();
            let empty = page.cells(prev)[..prev.len()].iter().all(|c| c.is_empty())
                && !prev.flags.intersects(RowFlags::PROMPT_ROWS);
            let breaks = !prev.flags.contains(RowFlags::WRAPPED)
                && !(empty && prev.flags.contains(RowFlags::WRAP_CONT));
            assert!(breaks, "{msg}：前一行写完不换行，那一段被切开了");
            let cap = page_cap(to, rows) as usize;
            let keep = (limit / Page::empty_bytes(to, cap as u16) + 3) * cap;
            let mut cursor = Tracked {
                row: l.first_stable() + l.history() as u64 + rows as u64 - 1,
                col: 0,
            };
            let mut at = [Tracked {
                row: l.first_stable() + doomed as u64,
                col: 0,
            }];
            l.resize(to, rows, true, &mut cursor, &mut at, None);
            let end = l.first_stable() + (l.history() + rows as usize) as u64;
            assert!(
                end - at[0].row >= keep as u64,
                "{msg}：从那一行起写出 {} 行，要留 {keep} 行",
                end - at[0].row
            );
        }
        // 实测换 30 个种子是 10–19 次（复查员 ac7）。
        assert!(judged >= 8, "跳过了行的只有 {judged} 次");
    }

    /// 跳过的行不重写，里面的跟踪点（选区、搜索结果）留着旧的稳定编号；`pruned` 要加上跳过的行数，
    /// 这些点才落在 `first_stable` 之下、算修剪掉，不然会复活成活行，或者和新写出的行撞号（复查员 ac7）。
    #[test]
    fn points_in_skipped_rows_are_pruned() {
        if small_pages() {
            return;
        }
        let (rows, to) = (24u16, 200u16);
        let mut l = PageList::new(80, rows, 3_000_000);
        for i in 0..40_000 {
            l.push_row();
            write_line(&mut l, rows as usize - 1, &format!("{i}"));
        }
        let doomed = l.doomed_rows(to, l.hidden());
        // 格子数组按整页算以后，3 MB 的上限正好卡在第 7 页边上，整页掉了下去（少留 727 行），跳过的行从
        // 1701 变成 974。
        assert!(doomed > 900, "只跳过 {doomed} 行");
        let (first, last) = (l.first_stable(), l.history() - 1);
        let kept = l
            .resident()
            .rows_from(last)
            .next()
            .map(|(p, r)| line(p, r))
            .unwrap();
        let mut cursor = Tracked {
            row: first + l.history() as u64 + rows as u64 - 1,
            col: 0,
        };
        let mut at = [0, doomed / 2, doomed - 1, last].map(|k| Tracked {
            row: first + k as u64,
            col: 0,
        });
        l.resize(to, rows, true, &mut cursor, &mut at, None);
        let fs = l.first_stable();
        for (k, p) in at[..3].iter().enumerate() {
            assert!(
                p.row < fs,
                "跳过的第 {k} 个点 {} 还在（first_stable {fs}）",
                p.row
            );
        }
        // 历史里最新的一行留着，点跟着它走。
        assert!(
            at[3].row >= fs,
            "最新一行的点 {} 被修剪了（first_stable {fs}）",
            at[3].row
        );
        let (page, row) = l
            .resident()
            .rows_from((at[3].row - fs) as usize)
            .next()
            .unwrap();
        assert_eq!(line(page, row), kept);
    }

    /// 写到最后一行时正好开新页：前一页里还有活动区的 23 行，即使上限只有 1 字节也不能提前丢掉。
    #[test]
    fn reflow_keeps_active_rows_when_pruning_early() {
        let (rows, to) = (24u16, 400u16);
        let mut l = PageList::new(10, rows, 1);
        // 开头 24 个空行，再写 cap + 1 - 24 行，变宽后一共 cap + 1 行。
        let n = page_cap(to, rows) as usize + 1 - rows as usize;
        for i in 0..n {
            l.push_row();
            write_line(&mut l, rows as usize - 1, &format!("{i}"));
        }
        let mut cursor = Tracked {
            row: l.first_stable() + l.history() as u64 + rows as u64 - 1,
            col: 0,
        };
        l.resize(to, rows, true, &mut cursor, &mut [], None);
        let want: Vec<String> = (n - rows as usize..n).map(|i| format!("{i}")).collect();
        assert_eq!(active(&l), want);
        l.check();
    }

    /// 原来活动区的第一行正好是一页的第一行（刚换页）：reflow 在这一页开头记下它写到了哪里，变窄时
    /// scrollback 末尾折出来的续行不算，历史不进屏幕（差异清单 reflow-keeps-history-out）。活动区总在
    /// 最后一页里，所以它是一页最后一行只在 1 行的屏上出现，那时光标在最后一行，不按光标补行。
    #[test]
    fn reflow_finds_old_screen_top_at_page_start() {
        let (rows, cols, to) = (4u16, 3000u16, 1500u16);
        let long = "a".repeat(2000);
        // 写 n 行长行，再写 x 和三行空行，找刚换完页、活动区从最后一页第一行开始的 n。
        let build = |n: usize| {
            let mut l = PageList::new(cols, rows, usize::MAX);
            for _ in 0..n {
                write_line(&mut l, rows as usize - 1, &long);
                l.push_row();
            }
            write_line(&mut l, rows as usize - 1, "x");
            for _ in 0..3 {
                l.push_row();
            }
            l
        };
        let mut l = (1..100)
            .map(build)
            .find(|l| l.pages.len() > 1 && l.active_base() == 0)
            .expect("换页之后活动区从最后一页第一行开始");
        assert_eq!(active(&l), ["x", "", "", ""]);
        let mut cursor = Tracked {
            row: l.first_stable() + l.history() as u64,
            col: 1,
        };
        l.resize(to, rows, true, &mut cursor, &mut [], None);
        assert_eq!(active(&l), ["x", "", "", ""]);
        assert!(l.kept_out > 0);
        l.check();
    }

    /// 大屏幕上 scrollback 用满字节上限（sotty-vt.md §9 第 9 项）：400×120、10 MiB 至少装 2700 行。
    /// 页不缩时只有约 1700–1800 行。计费就是实际分配的格子：离开末尾的页没有空槽位。
    #[test]
    fn large_screen_scrollback_fills_byte_budget() {
        let mut l = PageList::new(400, 120, 10 << 20);
        for i in 0..20_000 {
            write_line(&mut l, 119, &format!("{i}"));
            l.push_row();
        }
        l.check();
        assert!(l.history() >= 2700, "只留下 {} 行", l.history());
        assert!(l.history_bytes <= l.max_history_bytes);
        for p in l.live_pages().take(l.pages.len() - 1) {
            assert_eq!(p.rows.len(), p.cap() as usize);
        }
        // 中小屏幕不缩：页还是标准容量，能回 pool 复用。
        let mut l = PageList::new(120, 40, 10 << 20);
        for _ in 0..5_000 {
            l.push_row();
        }
        l.check();
        let cap = l.page_cap;
        assert!(l.live_pages().all(|p| p.cap() == cap));
    }

    /// 哪些尺寸换页时拷历史行（`copies_history`）。250×111 在边界上：每页 240 行，n = 130 ≤ 1.2 × 110
    /// = 132。
    #[test]
    fn copies_history_only_where_copying_is_cheap() {
        if small_pages() {
            return;
        }
        let at = |cols, rows| copies_history(page_cap(cols, rows) as usize, rows as usize);
        assert!(at(400, 120));
        assert!(at(250, 111));
        // 少一行：n = 131 > 1.2 × 109 = 130.8。
        assert!(!at(250, 110));
        assert!(!at(250, 81));
        assert!(!at(250, 70));
        assert!(!at(200, 50));
        assert!(!at(120, 40));
        assert!(!at(80, 24));
        assert!(!at(80, 1));
    }

    /// 大屏幕上换页时最后一页留着，活动区以上的行拷进一个大小正好的页（`split_tail`）。槽位转动过的行
    /// （IL/DL 之后）也按顺序拷过去，格子、grapheme、超链接都跟着走。
    #[test]
    fn split_tail_copies_history_into_exact_page() {
        // 每页 max(60000 / 1000, 60 × 2 + 8) = 128 行，n = 69 ≤ 1.2 × 59，走这条路。
        let (cols, rows) = (1000u16, 60u16);
        let mut l = PageList::new(cols, rows, usize::MAX);
        let mut i = 0;
        while !l.tail().is_full() {
            write_line(&mut l, rows as usize - 1, &format!("{i}"));
            l.push_row();
            i += 1;
        }
        // 活动区最后一行写上内容，再和活动区第 0 行（换页后成为历史的最后一行）交换，像 IL/DL 转动过一样。
        let (base, last) = (l.active_base(), l.tail().rows.len() - 1);
        write_line(&mut l, rows as usize - 1, "moved e");
        {
            let mut r = l.tail_mut().row_mut(last);
            r.append_grapheme(6, '\u{301}');
            r.set_link(0, 7);
        }
        let want = line(l.tail(), &l.tail().rows[last]);
        l.tail_mut().rows[last].flags.insert(RowFlags::WRAPPED);
        l.tail_mut().rows.swap(base, last);
        let first: Vec<String> = l
            .resident()
            .rows_from(0)
            .take(base + 1)
            .map(|(p, r)| line(p, r))
            .collect();
        let serial = l.tail().serial;
        l.push_row();
        l.check();
        assert_eq!(l.tail().serial, serial, "最后一页没换");
        let old = l.page(l.pages.len() - 2);
        assert_eq!((old.cap() as usize, old.rows.len()), (base + 1, base + 1));
        let copied: Vec<String> = old.rows.iter().map(|r| line(old, r)).collect();
        assert_eq!(copied, first);
        let r = old.rows[base];
        assert_eq!(line(old, &r), want);
        assert_eq!(old.grapheme_extra(&r, 6), Some("\u{301}"));
        assert_eq!(old.link(&r, 0), Some(7));
        assert!(r.flags.contains(RowFlags::WRAPPED));
    }

    /// 小屏幕上换页时照旧把活动区搬进新页（`split_tail` 的原路径）：样式 id 换算成新页的，行标记、
    /// grapheme、超链接都跟着走。
    #[test]
    fn split_tail_moves_active_rows_with_styles_and_flags() {
        let fg = |n| super::super::Style {
            fg: sotty_core::Color::indexed(n),
            ..Default::default()
        };
        let rows = 24u16;
        let mut l = PageList::new(80, rows, usize::MAX);
        assert!(!copies_history(l.page_cap as usize, rows as usize));
        // 先登记一个搬过去用不到的样式，这样搬过去的样式 id 一定要换算。
        l.tail_mut().intern_style(&fg(2));
        while !l.tail().is_full() {
            l.push_row();
        }
        let id = l.tail_mut().intern_style(&fg(1));
        let i = l.active_base() + 5;
        {
            let mut r = l.tail_mut().row_mut(i);
            r.set(0, Cell::new('x', Wide::Narrow, id));
            r.set(1, Cell::new('y', Wide::Narrow, 0));
            r.append_grapheme(0, '\u{301}');
            r.set_link(1, 7);
        }
        l.tail_mut().rows[i].flags.insert(RowFlags::WRAPPED);
        let serial = l.tail().serial;
        l.push_row();
        l.check();
        assert_ne!(l.tail().serial, serial, "换了新的最后一页");
        // 活动区上滚了一行，原来的第 5 行现在是第 4 行。
        let tail = l.tail();
        let r = tail.rows[l.active_base() + 4];
        assert_eq!(line(tail, &r), "xy");
        assert_eq!(tail.styles.get(tail.cells(&r)[0].style()), fg(1));
        assert!(r.flags.contains(RowFlags::WRAPPED));
        assert_eq!(tail.grapheme_extra(&r, 0), Some("\u{301}"));
        assert_eq!(tail.link(&r, 1), Some(7));
    }

    /// resize 为了让活动区落在最后一页而提前换页（rebuild），或者把活动区搬进新页（reflow 的
    /// `gather_active`）时，留下的历史页没写满，也要缩。每格都挂超链接：缩页时旁表的项先删后插，表会长，
    /// 记账前要 `settle`（`check` 查账不低于实际占用）。
    #[test]
    fn resize_leaves_no_sparse_history_pages() {
        let sparse = |l: &PageList| {
            l.live_pages()
                .take(l.pages.len() - 1)
                .filter(|p| (p.cap() as usize - p.rows.len()) * SPARSE > p.cap() as usize)
                .count()
        };
        let mut hits = (0, 0);
        for n in (0..400).step_by(37) {
            for reflow in [false, true] {
                let mut l = PageList::new(600, 30, usize::MAX);
                for i in 0..n {
                    let text = format!("{i} {}", "x".repeat(i % 700));
                    write_line(&mut l, 29, &text);
                    let base = l.active_base();
                    let mut r = l.tail_mut().row_mut(base + 29);
                    for x in 0..text.len().min(600) {
                        r.set_link(x, x as u32 + 1);
                    }
                    l.push_row();
                }
                let mut cursor = Tracked {
                    row: l.first_stable() + l.history() as u64 + 29,
                    col: 0,
                };
                l.resize(500, 30, reflow, &mut cursor, &mut [], None);
                l.check();
                assert_eq!(sparse(&l), 0, "{n} 行，reflow {reflow}");
                if l.live_pages().any(|p| p.cap() < l.page_cap) {
                    if reflow {
                        hits.1 += 1;
                    } else {
                        hits.0 += 1;
                    }
                }
            }
        }
        assert!(hits.0 > 0 && hits.1 > 0, "没测到提前换页：{hits:?}");
    }

    /// 只改行数、换到拷历史行的尺寸时，原路径留下的半空历史页也缩（ac7 第 38 轮：250×110 → 250×111
    /// 之后 5 页一直半空）。换到不拷的尺寸时不缩：原路径的历史页本来就留着空行，缩了页池就用不上了。
    #[test]
    fn rows_only_resize_retires_sparse_history() {
        if small_pages() {
            return;
        }
        let sparse = |l: &PageList| {
            l.live_pages()
                .take(l.pages.len() - 1)
                .filter(|p| (p.cap() as usize - p.rows.len()) * SPARSE > p.cap() as usize)
                .count()
        };
        let fill = |rows: u16| {
            let mut l = PageList::new(250, rows, 10 << 20);
            for i in 0..2_000 {
                write_marked_line(&mut l, rows as usize - 1, &format!("{i}"));
                l.push_row();
            }
            l
        };
        let resize = |l: &mut PageList, rows: u16| {
            let mut cursor = Tracked {
                row: l.first_stable() + l.history() as u64 + l.rows as u64 - 1,
                col: 0,
            };
            let serial = l.tail().serial;
            l.resize(250, rows, false, &mut cursor, &mut [], None);
            assert_eq!(l.tail().serial, serial, "只改行数，没有重建");
            l.check();
        };
        let mut l = fill(110);
        assert!(sparse(&l) >= 5);
        let (history, bytes) = (l.history(), l.history_bytes);
        resize(&mut l, 111);
        assert_eq!(sparse(&l), 0);
        assert_eq!(l.history(), history - 1, "拉回一行，其余都留着");
        assert!(
            l.history_bytes < bytes / 2 + bytes / 4,
            "按缩完的字节数记账"
        );
        let real: usize = l
            .live_pages()
            .take(l.pages.len() - 1)
            .map(Page::bytes)
            .sum();
        assert_eq!(l.history_bytes, real);

        let mut l = fill(111);
        resize(&mut l, 110);
        assert_eq!(sparse(&l), 0, "拷历史行时留下的页本来就是满的");
        let mut l = fill(70);
        let before = sparse(&l);
        resize(&mut l, 71);
        assert_eq!(sparse(&l), before, "250×71 不拷历史行，不缩");
    }

    /// 同上，原地改不了、退回重建（只搬最后几页）时也一样：刚换完页时活动区就是整个最后一页，变高
    /// 一行要拉回的行在前一页里。换到拷历史行的尺寸时原样留着的页也缩；换到不拷的尺寸时不缩。
    #[test]
    fn rows_only_rebuild_retires_sparse_history() {
        if small_pages() {
            return;
        }
        let sparse = |l: &PageList| {
            l.live_pages()
                .take(l.pages.len() - 1)
                .filter(|p| (p.cap() as usize - p.rows.len()) * SPARSE > p.cap() as usize)
                .count()
        };
        // 写到刚换完页为止。
        let fill = |rows: u16| {
            let mut l = PageList::new(250, rows, 10 << 20);
            let mut i = 0;
            while i < 2_000 || l.active_base() != 0 {
                write_marked_line(&mut l, rows as usize - 1, &format!("{i}"));
                l.push_row();
                i += 1;
            }
            l
        };
        let resize = |l: &mut PageList, rows: u16| {
            let mut cursor = Tracked {
                row: l.first_stable() + l.history() as u64 + l.rows as u64 - 1,
                col: 0,
            };
            let serial = l.tail().serial;
            let kept = l.untouched_pages(rows);
            let before: Vec<(u64, u16)> = l.live_pages().map(|p| (p.serial, p.cap())).collect();
            l.resize(250, rows, false, &mut cursor, &mut [], None);
            assert_ne!(l.tail().serial, serial, "原地改了，没走到重建");
            assert!(kept > 0, "全部重搬了");
            let serials: Vec<u64> = l.live_pages().take(kept).map(|p| p.serial).collect();
            let want: Vec<u64> = before[..kept].iter().map(|&(s, _)| s).collect();
            assert_eq!(serials, want, "前面的页原样留着");
            l.check();
            before[..kept].to_vec()
        };
        let mut l = fill(110);
        assert!(sparse(&l) >= 5);
        let bytes = l.history_bytes;
        resize(&mut l, 111);
        assert_eq!(sparse(&l), 0);
        assert!(
            l.history_bytes < bytes / 2 + bytes / 4,
            "按缩完的字节数记账"
        );
        let real: usize = l
            .live_pages()
            .take(l.pages.len() - 1)
            .map(Page::bytes)
            .sum();
        assert_eq!(l.history_bytes, real);

        let mut l = fill(70);
        assert!(sparse(&l) > 0);
        let kept = resize(&mut l, 71);
        let caps: Vec<(u64, u16)> = l
            .live_pages()
            .take(kept.len())
            .map(|p| (p.serial, p.cap()))
            .collect();
        assert_eq!(caps, kept, "250×71 不拷历史行，留着的页不缩");
    }

    #[test]
    fn resize_keeps_bottom_aligned() {
        let mut l = PageList::new(10, 4, usize::MAX);
        for i in 0..6 {
            write_line(&mut l, 3, &format!("line{i}"));
            l.push_row();
        }
        // 光标在最后一行（空行）上方：缩到 2 行时先丢掉光标下方的空行。
        let shift = truncate_resize(&mut l, 4, 2, 2);
        l.check();
        assert_eq!(active(&l), ["line", "line"]);
        assert_eq!(shift, -1);
        // 变多、光标在最后一行：从 scrollback 拉回 3 行（第一次缩窄时已经截成 4 列）。
        let shift = truncate_resize(&mut l, 8, 5, 1);
        l.check();
        assert_eq!(shift, 3);
        assert_eq!(active(&l), ["line"; 5]);
        // 变多、光标不在最后一行：底部补空行。
        let shift = truncate_resize(&mut l, 8, 7, 2);
        l.check();
        assert_eq!(shift, 0);
        assert_eq!(active(&l), ["line", "line", "line", "line", "line", "", ""]);
    }

    /// 250×110、4096 种样式轮着用、上限 4 MiB：scrollback 留下的行数不少于样式表按项数记账时的 655 行。
    /// 换页时旧页留下 131 行当历史，样式表里已经是整页的样式（搬走的行不删样式）；样式表的账再按
    /// 行数放大到整页、取 2 的幂，就记成实际的两倍，只留 524 行。
    #[test]
    fn many_styles_keep_as_many_rows() {
        if small_pages() {
            return;
        }
        let mut l = PageList::new(250, 110, 4 << 20);
        let mut fewest = usize::MAX;
        for i in 0..3000usize {
            let y = l.active_base() + 109;
            for x in 0..80 {
                let k = (i * 80 + x) % 4096;
                let style = super::super::Style {
                    fg: sotty_core::Color::indexed((k % 256) as u8),
                    bg: sotty_core::Color::indexed((k / 256) as u8),
                    ..Default::default()
                };
                let id = l.tail_mut().intern_style(&style);
                l.tail_mut()
                    .row_mut(y)
                    .set(x, Cell::new('y', Wide::Narrow, id));
            }
            l.push_row();
            if i >= 2700 {
                fewest = fewest.min(l.history());
            }
        }
        assert!(fewest >= 655, "留下 {fewest} 行，少于 655 行");
    }
}
