//! 改列数时的 reflow：按新列数把所有行重新折行（方案见 `docs/design/sotty-vt-reflow.md` §3）。
//!
//! 规则跟 libghostty 的 `PageList.resizeCols` 和 `ReflowCursor` 一致（读源码借鉴规则，代码是自己写的）：
//! - 从最老的一行往后流式写。软换行的行接着写在上一行后面（接回），写满一行就折行；
//! - 硬换行的行裁掉行尾的空格子；空行先欠着，后面有内容才补写，所以末尾的空行不写；
//! - 跟踪点（光标、保存的光标、图片锚点）在写到那一格时换算成新位置。光标所在的行要写到光标那一格，
//!   其他跟踪点在空白区时夹到当前目标行的行末；
//! - 写完后行数不够屏幕时在底部补空行，再按"光标下方原来有几行"补行，让光标的屏幕行号尽量不变。
//!
//! 没有跟踪点、没有旁表数据的行按段拷贝（`Writer::run`），其余逐格写。

use std::collections::VecDeque;

use super::{PageList, Slot, Tracked, page_cap, retire};
use crate::graphics::placeholder::PLACEHOLDER;
use crate::storage::{Cell, Page, Row, RowFlags, Wide};

/// reflow 里的一个跟踪点。下标 0 是光标。
struct Point {
    t: Tracked,
    /// 已经换算成新布局的位置。
    moved: bool,
}

/// 样式缓存的键：(源页 serial, 源页 epoch, 目标页 serial, 目标页 epoch, 源 id)。
type StyleKey = (u64, u32, u64, u32, u16);

/// 写入的目标：新的 PageList 和写到哪一格。
struct Writer {
    out: PageList,
    x: u16,
    /// 最后一列已经写过，下一格要先折行。
    pending_wrap: bool,
    /// 欠着的空行：后面有内容才补写。
    new_rows: usize,
    /// 样式 id 的单项缓存：键 → 目标 id。
    style_memo: Option<(StyleKey, u16)>,
}

impl Writer {
    /// 当前目标行的稳定编号。
    fn stable(&self) -> u64 {
        self.out.pruned + self.out.total_rows as u64 - 1
    }

    fn new_row(&mut self) {
        self.out.append_blank_row();
        self.x = 0;
        self.pending_wrap = false;
    }

    fn forward(&mut self) {
        if self.x == self.out.cols - 1 {
            self.pending_wrap = true;
        } else {
            self.x += 1;
        }
    }

    fn last_row(&mut self) -> (&mut Page, usize) {
        let page = self.out.tail_mut();
        let i = page.rows.len() - 1;
        (page, i)
    }

    /// 目标行的提示符标记照源行设（libghostty 的 `copyRowMetadata`：每个源行开头、每次折行都设）。
    fn copy_prompt(&mut self, src: RowFlags) {
        let (page, i) = self.last_row();
        let flags = &mut page.rows[i].flags;
        flags.remove(RowFlags::PROMPT_ROWS);
        for f in [RowFlags::PROMPT, RowFlags::PROMPT_CONT] {
            if src.contains(f) {
                flags.insert(f);
            }
        }
    }

    fn write(&mut self, src: &Page, row: &Row, col: usize, mut cell: Cell) {
        let x = self.x as usize;
        let page = self.out.tail_mut();
        let sid = cell.style();
        if sid != 0 {
            cell.set_style(map_style(&mut self.style_memo, src, page, sid));
        }
        let i = page.rows.len() - 1;
        if row.flags.contains(RowFlags::PLACEHOLDER) && cell.codepoint() == Some(PLACEHOLDER) {
            page.rows[i].flags.insert(RowFlags::PLACEHOLDER);
        }
        if row.flags.intersects(RowFlags::SIDE) {
            page.put_from(i, x, cell, src, row, col);
        } else {
            page.put(i, x, cell);
        }
        self.forward();
    }

    /// 按段拷贝：从 `cells` 开头起，把目标行剩下的空间能放下的格子整段写进去，返回写了几格。遇到 spacer
    /// head 停下；宽字符正好落在最后一列时也停下（都交给逐格写，见 `row`）。
    fn run(&mut self, src: &Page, cells: &[Cell]) -> usize {
        let (cols, dx) = (self.out.cols as usize, self.x as usize);
        let space = cols - dx;
        let mut n = cells.len().min(space);
        if n == space && n > 0 && cells[n - 1].wide() == Wide::Wide {
            n -= 1;
        }
        let memo = &mut self.style_memo;
        let page = self.out.tail_mut();
        let i = page.rows.len() - 1;
        let n = page.put_run(i, dx, &cells[..n], |page, sid| {
            map_style(memo, src, page, sid)
        });
        if n == 0 {
            return 0;
        }
        if dx + n == cols {
            self.x = cols as u16 - 1;
            self.pending_wrap = true;
        } else {
            self.x = (dx + n) as u16;
        }
        n
    }

    /// 写一个源行。`here`：在这一行上的跟踪点（`pts` 的下标，升序）。
    fn row(&mut self, src: &Page, row: &Row, pts: &mut [Point], here: &[usize]) {
        let cols = self.out.cols as usize;
        let cells = src.cells(row);
        let wrapped = row.flags.contains(RowFlags::WRAPPED);
        let mut len = if wrapped {
            cells.len()
        } else {
            let mut n = row.len();
            while n > 0 && cells[n - 1].is_empty() {
                n -= 1;
            }
            // 带提示符标记的空行有意义，至少写一格。
            if n == 0 && row.flags.intersects(RowFlags::PROMPT_ROWS) {
                1
            } else {
                n
            }
        };
        // 欠着空行或者 pending wrap 时，这一行从目标行的第 0 列开始写。
        let dst_x = if self.new_rows > 0 || self.pending_wrap {
            0
        } else {
            self.x as usize
        };
        for &k in here {
            let p = &mut pts[k].t;
            p.col = p.col.min(cells.len() as u16 - 1);
            if k != 0 {
                // 其他跟踪点在空白区时，夹到这一行写进目标行后的行末。
                if p.col as usize >= len {
                    p.col = p.col.min((cols - 1 - dst_x) as u16);
                }
                len = len.max(p.col as usize + 1);
            }
        }
        // 光标前面的空白也要写：它们在下一次打字之前。
        if here.first() == Some(&0) {
            len = len.max(pts[0].t.col as usize + 1);
        }
        if len == 0 {
            // 空的续行属于上一行，不另起一行。
            if !row.flags.contains(RowFlags::WRAP_CONT) {
                self.new_rows += 1;
            }
            return;
        }
        while self.new_rows > 0 {
            self.new_row();
            self.new_rows -= 1;
        }
        self.copy_prompt(row.flags);
        // 没有跟踪点、没有旁表数据的行按段拷贝，其余逐格写。
        let plain = here.is_empty()
            && !row.flags.intersects(RowFlags::SIDE)
            && !row.flags.contains(RowFlags::PLACEHOLDER);
        let mut x = 0;
        while x < len {
            if self.pending_wrap {
                let (page, i) = self.last_row();
                page.rows[i].flags.insert(RowFlags::WRAPPED);
                self.new_row();
                let (page, i) = self.last_row();
                page.rows[i].flags.insert(RowFlags::WRAP_CONT);
                self.copy_prompt(row.flags);
            }
            if plain {
                let n = self.run(src, &cells[x..len]);
                if n > 0 {
                    x += n;
                    continue;
                }
            }
            for &k in here {
                let p = &mut pts[k];
                if !p.moved && p.t.col as usize == x {
                    p.t = Tracked {
                        row: self.stable(),
                        col: self.x,
                    };
                    p.moved = true;
                }
            }
            let cell = cells[x];
            match cell.wide() {
                // spacer head 不搬，需要时在下面重新生成。
                Wide::SpacerHead => x += 1,
                Wide::Wide if self.x as usize == cols - 1 => {
                    // 宽字符落在最后一列：这一格写 spacer head，宽字符折到下一行再写。
                    let (page, i) = self.last_row();
                    let mut head = Cell::BLANK;
                    head.set_wide(Wide::SpacerHead);
                    page.put(i, cols - 1, head);
                    self.forward();
                }
                _ => {
                    self.write(src, row, x, cell);
                    x += 1;
                }
            }
        }
        if !wrapped {
            self.new_rows += 1;
        }
    }
}

/// 把源页的样式 id 换算成目标页的，带单项缓存（键见 [`StyleKey`]）。
fn map_style(memo: &mut Option<(StyleKey, u16)>, src: &Page, page: &mut Page, sid: u16) -> u16 {
    let key = |page: &Page| {
        (
            src.serial,
            src.style_epoch,
            page.serial,
            page.style_epoch,
            sid,
        )
    };
    match *memo {
        Some((k, to)) if k == key(page) => to,
        _ => {
            // 登记可能压缩目标页的样式表、改变 epoch，所以键在登记之后取。
            let to = page.intern_style(&src.styles.get(sid));
            *memo = Some((key(page), to));
            to
        }
    }
}

impl PageList {
    /// 改列数并 reflow，行数不变。`cursor` 是光标，其他跟踪点在 `others` 里，返回时都换算成新布局的位置
    /// （见 [`Tracked`]）。`remaining` 是 resize 前光标下方的行数，用来补行。
    ///
    /// `pin` 是 `others` 里视口 pin 的下标。返回它在 reflow 写完、按光标补行之前是不是落在了活动区：
    /// libghostty 在这时就切回底部（PL:1523-1532），之后补的行把它推回 scrollback 也不再 pin 回去。
    pub(super) fn reflow_cols(
        &mut self,
        cols: u16,
        cursor: &mut Tracked,
        others: &mut [Tracked],
        remaining: usize,
        pin: Option<usize>,
    ) -> bool {
        let rows = self.rows as usize;
        let old_top = self.first_stable() + self.history() as u64;
        let wrapped_before = self.continuations(old_top, cursor.row);
        let hidden = self.hidden();
        // 写出来注定要被修剪掉的最老的行不写，和 `hidden` 一样直接算修剪掉。
        let doomed = self.doomed_rows(cols, hidden);
        let mut out = PageList {
            pages: VecDeque::new(),
            pool: Vec::new(),
            cols,
            rows: self.rows,
            page_cap: page_cap(cols, self.rows),
            max_history_bytes: self.max_history_bytes,
            history_bytes: 0,
            accounted: VecDeque::new(),
            total_rows: 0,
            // 上限为 0 时还没删掉的行（`hidden`）不搬，直接算修剪掉。
            pruned: self.pruned + (hidden + doomed) as u64,
            next_serial: self.next_serial,
            remap: Vec::new(),
            kept_out: 0,
            count_from_active_top: self.count_from_active_top,
            activity: self.activity + 1,
            unpacked: self.unpacked,
        };
        out.append_blank_row();
        let mut w = Writer {
            out,
            x: 0,
            pending_wrap: false,
            new_rows: 0,
            style_memo: None,
        };

        let mut pts: Vec<Point> = std::iter::once(&*cursor)
            .chain(others.iter())
            .map(|&t| Point { t, moved: false })
            .collect();
        // 按行排序；同一行里按下标，光标在前。
        let mut order: Vec<usize> = (0..pts.len()).collect();
        order.sort_by_key(|&k| (pts[k].t.row, k));
        let mut next = 0;
        let mut stable = self.pruned;
        let mut skip = hidden + doomed;
        // 原来活动区的第一行写到了输出的哪一行：欠着空行或者 pending wrap 时，它从下一行开始。
        let mut screen_top = None;
        // 逐页取出源页，写完就释放；输出在写的过程中就按上限修剪（`prune_written`）。变宽时输出比源页
        // 多，从最老的行写起的话，输出写到上限时还没读的源页还剩上限的 (1 − 旧列数/新列数)，120 → 200 列
        // 时峰值是上限的 1.3 倍（sotty-vt-reflow.md §6.6）。所以注定被修剪掉的行先跳过（`doomed_rows`），
        // 剩下的源页写出来约 1 倍上限，峰值约 1 倍上限加几页。压着的页逐页解进同一个临时页再写，不先
        // 全部解开：峰值是压缩后的数据加上约 1 倍上限的输出。
        let mut scratch = None;
        for slot in std::mem::take(&mut self.pages) {
            let src = match &slot {
                Slot::Live(p) => p,
                Slot::Packed(p) => p.unpack_into(&mut scratch),
            };
            // 原来活动区的第一行在这一页里时，页在它前面切开，写到它时记下位置。不在每一行上比较：
            // 热循环里多一次比较，100k 行的 resize 慢 5–10%。
            let len = src.rows.len();
            let at = old_top
                .checked_sub(stable)
                .filter(|&k| k < len as u64)
                .map_or(len, |k| k as usize);
            for (half, rows) in [&src.rows[..at], &src.rows[at..]].into_iter().enumerate() {
                if half == 1 && !rows.is_empty() && skip == 0 {
                    screen_top = Some(w.stable() + u64::from(w.new_rows > 0 || w.pending_wrap));
                }
                for row in rows {
                    if skip > 0 {
                        skip -= 1;
                    } else {
                        while next < order.len() && pts[order[next]].t.row < stable {
                            next += 1;
                        }
                        let mut end = next;
                        while end < order.len() && pts[order[end]].t.row == stable {
                            end += 1;
                        }
                        w.row(src, row, &mut pts, &order[next..end]);
                        next = end;
                    }
                    stable += 1;
                }
            }
        }
        let mut out = w.out;

        // 行数不够屏幕时在底部补空行（libghostty 的 `grow()`）。
        let mut blank = rows.saturating_sub(out.total_rows);
        let pin_active = pin.is_some_and(|i| {
            pts[1 + i].t.row >= out.pruned + (out.total_rows + blank - rows) as u64
        });
        // 光标在活动区里时，按光标下方原来的行数补行，减去光标前面多出来的续行（这些续行已经把内容
        // 往下推了），免得把 scrollback 拉下来（`clear` 之后缩列是典型场景）。
        //
        // 续行只数原来那一屏的：末尾的空行还没补，活动区这时往上盖住了 scrollback 末尾的行，它们的续行
        // 不是光标前面多出来的。libghostty 从活动区顶行数起，于是少补了行、把历史拉进了屏幕（差异清单
        // reflow-keeps-history-out）。
        //
        // 光标不在最后一行时，活动区顶行也不高于原来那一屏的第一行：变宽时上面的内容变短，libghostty
        // 让光标留在原来的行号，空出来的行从 scrollback 补；sotty 让光标跟着内容上移，在底部补空行。
        // 顶行比它高时光标离它不到一屏，挪过去光标还在活动区里。
        if pts[0].moved {
            let total = out.total_rows + blank;
            let top = out.pruned + (total - rows) as u64;
            let row = pts[0].t.row;
            if row >= top {
                let current = rows - 1 - (row - top) as usize;
                let need = |wrapped_now: usize| {
                    remaining
                        .saturating_sub(wrapped_now.saturating_sub(wrapped_before))
                        .saturating_sub(current)
                };
                let from = screen_top.map_or(top, |t| t.max(top));
                let mut n = need(out.continuations(from, row));
                if remaining > 0
                    && let Some(t) = screen_top
                {
                    n += t.saturating_sub(top + n as u64) as usize;
                }
                let ghostty = need(out.continuations(top, row));
                out.kept_out = n.saturating_sub(ghostty);
                blank += if self.count_from_active_top {
                    ghostty
                } else {
                    n
                };
            }
        }
        for _ in 0..blank {
            out.append_blank_row();
        }
        out.gather_active();
        out.prune();
        *self = out;

        *cursor = pts[0].t;
        for (t, p) in others.iter_mut().zip(&pts[1..]) {
            *t = p.t;
        }
        pin_active
    }

    /// reflow 到 `cols` 列时从最老的行（`hidden` 之后）起可以不写的行数：写出来以后肯定会被字节上限修剪
    /// 掉。从最新的行往前，按 `Writer::row` 换行的规则把源行分成段（一段写成连着的输出行），估计每段写出来
    /// 的行数，够留下的页数再加三页就停，停在段的开头。估计只能偏少（宽字符在新的行尾折行、跟踪点拉长的
    /// 行都不算），偏多了留下的就比写完再修剪少。留下的页数按空页的字节数（`Page::empty_bytes`，真实的
    /// 页只会更大）算，所以多写的最多是几页，结果仍由 `prune_written` 和 `prune` 修剪。只看行的元数据和
    /// 行尾，代价和留下的行数成正比。
    pub(super) fn doomed_rows(&self, cols: u16, hidden: usize) -> usize {
        let cap = page_cap(cols, self.rows);
        let keep_pages = self.max_history_bytes / Page::empty_bytes(cols, cap) + 3;
        let Some(keep) = keep_pages.checked_mul(cap as usize) else {
            return 0;
        };
        let cols = cols as usize;
        // 活动区不跳：要原样写，reflow 还要在它前面切页（`old_top`）。
        let history = self.total_rows - self.rows as usize;
        // `line`：比第 `i` 行新、还没算进 `out_rows` 的那一段的格子数；`open`：已经有这样一段（第一行
        // 之前没有）。
        let (mut out_rows, mut line, mut open) = (0usize, 0usize, false);
        let mut i = self.total_rows;
        for slot in self.pages.iter().rev() {
            for (j, row) in slot.rows().iter().enumerate().rev() {
                i -= 1;
                if i < hidden {
                    return 0;
                }
                let wrapped = row.flags.contains(RowFlags::WRAPPED);
                // 压着的页不用解码：压缩时记下了每行的这两个数。
                let (mut n, spacer) = slot.text_end(j);
                // `Writer::row` 写完这一行换不换行：没有软换行、也不是空的续行（空的续行直接返回，下一行
                // 接着写在同一行上）。只看本行，不看下一行有没有续行标记：两者可以不成对（清屏、IL、DL、
                // EL 只清本行的标记，复查员 ac7）。
                let breaks = !wrapped && !(n == 0 && row.flags.contains(RowFlags::WRAP_CONT));
                if breaks && open {
                    out_rows += line.div_ceil(cols).max(1);
                    line = 0;
                    if out_rows >= keep {
                        return (i + 1).min(history).saturating_sub(hidden);
                    }
                }
                // 软换行行尾的 spacer head 不写。算进去的话，一段刚好是新列数的整数倍时多估一行；宽字符
                // 多的内容会估多一倍（自查：21 列的汉字行拉到 40 列，多修剪了四成）。
                if spacer {
                    n -= 1;
                }
                line += n;
                open = true;
            }
        }
        0
    }

    /// 在末尾追加一个空行，不管活动区是否在最后一页（reflow 写完后由 `gather_active` 收拾）。
    fn append_blank_row(&mut self) {
        if self
            .pages
            .back()
            .is_none_or(|s| s.live().is_none_or(Page::is_full))
        {
            self.prune_written();
            let page = self.alloc_page();
            self.pages.push_back(Slot::Live(page));
            self.accounted.push_back(0);
        }
        self.tail_mut().push_blank_row();
        self.total_rows += 1;
    }

    /// 写的过程中就按字节上限丢掉最老的页，不等写完再 `prune()`：变宽时每个旧行都变成一整行新宽度，
    /// 写出来的字节可以是上限的几十倍。
    ///
    /// 只在最后一页写满、要换新页时调用。最后一页正在写，可能含活动区，不修剪；它前面的页后面至少还有
    /// 一整页（`page_cap` ≥ 2×行数 + 8）的行，`gather_active` 和补行都碰不到，肯定是历史。这些页的字节
    /// 和超过上限时，写完以后的 `prune()` 也一定会丢掉最老的那一页（最后的历史包含这些页，字节只会
    /// 更多），所以结果和写完再修剪一样。丢掉的页放回池子，给后面的新页用。
    fn prune_written(&mut self) {
        debug_assert!(
            self.pages
                .back()
                .is_none_or(|s| s.live().is_none_or(Page::is_full))
        );
        loop {
            let written = self.pages.len().saturating_sub(1);
            let mut bytes = 0;
            for i in 0..written {
                bytes += self.page(i).bytes();
                if bytes > self.max_history_bytes {
                    break;
                }
            }
            if bytes <= self.max_history_bytes {
                return;
            }
            let Some(Slot::Live(page)) = self.pages.pop_front() else {
                unreachable!("reflow 写出来的页都是常驻的");
            };
            self.accounted.pop_front();
            self.total_rows -= page.rows.len();
            self.pruned += page.rows.len() as u64;
            self.recycle(page);
        }
    }

    /// 稳定编号从 `top`（活动区顶行）到 `row` 的行（含两端）里有几个续行。`row` 在 `top` 之上时是 0。
    /// libghostty 用它算光标前面续行数的变化。
    fn continuations(&self, top: u64, row: u64) -> usize {
        if row < top {
            return 0;
        }
        let skip = (top - self.pruned) as usize;
        let n = (row - top) as usize + 1;
        self.pages
            .iter()
            .flat_map(Slot::rows)
            .skip(skip)
            .take(n)
            .filter(|r| r.flags.contains(RowFlags::WRAP_CONT))
            .count()
    }

    /// 活动区跨页时，把最后 `rows` 行搬进一个新页，恢复"活动区在最后一页"的约定，再重算字节账。
    fn gather_active(&mut self) {
        let rows = self.rows as usize;
        if self.tail().rows.len() < rows {
            let mut page = self.alloc_page();
            // 要搬的行从第 `first` 页的第 `start` 行开始。
            let mut need = rows;
            let mut first = self.pages.len();
            let start = loop {
                first -= 1;
                let n = self.pages[first].rows().len();
                if n >= need {
                    break n - need;
                }
                need -= n;
            };
            for pi in first..self.pages.len() {
                let src = self.page(pi);
                let from = if pi == first { start } else { 0 };
                for r in &src.rows[from..] {
                    page.copy_row_from(src, r);
                }
            }
            self.pages.truncate(first + 1);
            self.accounted.truncate(first + 1);
            if start == 0 {
                self.pages.pop_back();
                self.accounted.pop_back();
            } else {
                let p = self.page_mut(first);
                p.truncate(start);
                retire(p);
            }
            self.pages.push_back(Slot::Live(page));
            self.accounted.push_back(0);
        }
        let n = self.pages.len();
        self.history_bytes = 0;
        for i in 0..n {
            let bytes = if i + 1 < n {
                self.page_mut(i).settle()
            } else {
                0
            };
            self.accounted[i] = bytes;
            self.history_bytes += bytes;
        }
    }
}
