//! 选区。端点用行的稳定编号记，滚动、scrollback 增长时选区跟着内容走；
//! 端点所在的行被修剪掉之后，端点夹到最早一行的行首，选区保留（和 libghostty 一样）。

use std::ops::ControlFlow;

use sotty_core::{GridPos, SelectOp, SelectionKind, SelectionSpan, ViewPoint};

use super::{State, Terminal};
use crate::storage::{Page, PageList, Row, RowFlags, Wide};

/// 选区端点：(行的稳定编号, 列)。
type Point = (u64, u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(super) anchor: Point,
    pub(super) head: Point,
    pub(super) kind: SelectionKind,
    /// 选区属于哪个屏。在另一个屏上时不画也不复制，切回它的屏时清掉（`switch_screen`）。
    pub(super) alt: bool,
    /// `SelectOp::Arm` 记下、还没被 `Update` 生效的起点（`head` 和 `anchor` 相同）。照样跟着内容走，
    /// 但不画也不复制。
    pub(super) armed: bool,
    /// 选词、选行时扩展好的两端 (start, end)：`Start` / `Update` 时算一次，之后和 anchor、head 一样跟着
    /// 内容走，和 libghostty 一样在选的时候定下两端。每一帧的快照不用再扩展一遍（很长的折行上要扫上千行）。
    /// 选行的两端在 resize 以后按 anchor、head 重算（`relocate_line_ends`）。按字、按块选，或者还没生效时
    /// 是 None。
    pub(super) ends: Option<(Point, Point)>,
}

/// 选词时往前、往后各最多扫这么多格（至少一整屏），限住很长的折行（压缩过的 JSON 之类）上双击、拖动
/// 的开销：扫一格约几 ns，见 `examples/word_select_bench.rs`。
pub(super) const WORD_MAX_CELLS: usize = 64 * 1024;

/// 选行时往上、往下各最多扫这么多行（比最大的屏幕还多），限住很长的折行上三击、拖动的开销：只看行的
/// 软换行标记，见 `examples/word_select_bench.rs`。
pub(super) const LINE_MAX_ROWS: usize = 64 * 1024;

/// 第 `i` 行（整个屏幕里的行号）的提示符标记，没有这一行时返回 None。提示符行和续行互斥（写标记时
/// 先清掉另一个）。
fn mark(pages: &PageList, i: usize) -> Option<Mark> {
    pages.rows_meta_from(i).next().map(|r| {
        if r.flags.contains(RowFlags::PROMPT) {
            Mark::Prompt
        } else if r.flags.contains(RowFlags::PROMPT_CONT) {
            Mark::Cont
        } else {
            Mark::None
        }
    })
}

/// 从第 `from` 行（含）往上找到的第一个提示符的开头，libghostty `PromptIterator.nextLeftUp` 的第一个
/// 结果：碰到提示符行就是它；碰到续行，往上找到提示符的开头，或者没有标记的行下面那一行。
pub(super) fn prompt_start(pages: &PageList, from: usize) -> Option<usize> {
    for i in (0..=from).rev() {
        match mark(pages, i)? {
            Mark::None => {}
            Mark::Prompt => return Some(i),
            Mark::Cont => {
                for end in (1..=i).rev() {
                    match mark(pages, end - 1)? {
                        Mark::None => return Some(end),
                        Mark::Prompt => return Some(end - 1),
                        Mark::Cont => {}
                    }
                }
                // 上面没有行了（scrollback 修剪过）：就用这一行。
                return Some(i);
            }
        }
    }
    None
}

/// 第 `top`、`bottom` 行（整个屏幕里的行号）往上、往下各有几行软换行连着，各最多数 `max` 行。只看行
/// 标志，压着的页不用解码。
fn wrapped_extent(pages: &PageList, top: usize, bottom: usize, max: usize) -> (usize, usize) {
    let wrapped = |r: &&Row| r.flags.contains(RowFlags::WRAPPED);
    // 上一行软换行到这一行就接着往上。
    let up = pages
        .rows_meta_back_from(top)
        .skip(1)
        .take(max)
        .take_while(wrapped)
        .count();
    // 这一行软换行、并且有下一行就接着往下。
    let down = pages
        .rows_meta_from(bottom)
        .zip(pages.rows_meta_from(bottom + 1))
        .take(max)
        .take_while(|(r, _)| wrapped(r))
        .count();
    (up, down)
}

/// 行上的 OSC 133 提示符标记。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    None,
    Prompt,
    Cont,
}

#[derive(PartialEq, Eq)]
enum Class {
    Blank,
    Separator(char),
    Word,
}

/// 选词时 `x` 那一格算哪个字：宽字符的右半格算左半格的字；行尾的 SpacerHead 算下一行（`next`）开头
/// 那个宽字符，和 libghostty 的 `selectWordCodepoint` 一样。
fn word_char(page: &Page, row: &Row, x: usize, next: Option<(&Page, &Row)>) -> Option<char> {
    let cells = page.cells(row);
    match cells[x].wide() {
        Wide::SpacerTail if x > 0 => cells[x - 1].codepoint(),
        Wide::SpacerHead => next
            .map(|(p, r)| p.cells(r)[0])
            .filter(|c| c.wide() == Wide::Wide)
            .and_then(|c| c.codepoint()),
        _ => cells[x].codepoint(),
    }
}

fn class(c: Option<char>) -> Class {
    match c {
        None | Some(' ') => Class::Blank,
        // 选词时当作分隔符的字符（另外空白也是）。
        Some(
            c @ ('\t' | '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '|'
            | ',' | ';' | '│'),
        ) => Class::Separator(c),
        Some(_) => Class::Word,
    }
}

impl State {
    /// 上一个（`dir = -1`）或下一个（`dir = 1`）OSC 133 提示符的第一行，行号是整个屏幕里的行号；找不到
    /// 时返回 None。规则照 libghostty 的 `scrollPrompt` 和 `PromptIterator`（PL:3510-3560、6239-6386）：
    /// 续行（`PROMPT_CONT`）也算提示符，往上碰到续行时往上找到提示符的开头，或者没有标记的行下面那一行；
    /// 往下时如果视口顶行在提示符上，先跳过它的续行。
    pub(crate) fn prompt_row(&self, dir: i32) -> Option<usize> {
        let pages = &self.screen().pages;
        let top = pages.history() - self.viewport_offset();
        let mark = |i| mark(pages, i);
        if dir < 0 {
            return prompt_start(pages, top.checked_sub(1)?);
        }
        let mut start = top + 1;
        // 跳到最后一行就停：最后一行是续行时它就是找到的提示符（libghostty 的 `down(1) orelse break`）。
        if mark(top)? != Mark::None {
            while mark(start) == Some(Mark::Cont) && mark(start + 1).is_some() {
                start += 1;
            }
        }
        (start..)
            .map_while(|i| Some((i, mark(i)?)))
            .find(|&(_, m)| m != Mark::None)
            .map(|(i, _)| i)
    }

    /// 视口里的一点换成选区端点，行和列都夹到屏幕里：resize 前后宿主发来的点可能出界，出界的行
    /// 号在快照里画得出选区，`selection_text` 却取不到那一行。
    fn point(&self, p: ViewPoint) -> Point {
        (
            self.stable_row(p.row.min(self.rows - 1)),
            p.col.min(self.cols - 1),
        )
    }

    /// 视口第 `row` 行的稳定编号。
    pub(super) fn stable_row(&self, row: u16) -> u64 {
        let pages = &self.screen().pages;
        let history = pages.history();
        let top = history - self.viewport_offset();
        pages.first_stable() + (top + row as usize) as u64
    }

    /// 稳定编号是 `stable` 的行还在（没被修剪掉，也不在最后一行之后）。
    fn has_row(&self, stable: u64) -> bool {
        let pages = &self.screen().pages;
        stable
            .checked_sub(pages.first_stable())
            .is_some_and(|i| (i as usize) < pages.len())
    }

    /// 读稳定编号是 `stable` 的那一行；压着的页解进临时页读，不改页的状态。
    pub(super) fn with_row<R>(&self, stable: u64, f: impl FnOnce(&Page, &Row) -> R) -> Option<R> {
        let pages = &self.screen().pages;
        let i = stable.checked_sub(pages.first_stable())? as usize;
        let (mut f, mut out) = (Some(f), None);
        pages.scan_rows(i, |page, row| {
            out = f.take().map(|f| f(page, row));
            ControlFlow::Break(())
        });
        out
    }

    /// 选词要读 `a`、`b` 两点所在的逻辑行（软换行连着的行，最多 [`State::word_rows`] 行），还有它的上一行
    /// （往前扩到第 0 列时看它是不是软换行）和下一行：这些行所在的压着的页先解开，`word_edge` 才读得到。
    fn unpack_word_rows(&mut self, a: Point, b: Point) {
        let pages = &self.screen().pages;
        let first = pages.first_stable();
        let at = |p: Point| p.0.saturating_sub(first) as usize;
        let (top, bottom) = (at(a).min(at(b)), at(a).max(at(b)));
        let (up, down) = wrapped_extent(pages, top, bottom, self.word_rows());
        let rows = (top - up).saturating_sub(1)..bottom + down + 2;
        self.screen_mut().pages.unpack(rows);
    }

    /// 选词时往前、往后各最多跨这么多行。
    fn word_rows(&self) -> usize {
        (self.rows as usize).max(WORD_MAX_CELLS / self.cols as usize)
    }

    pub(crate) fn select(&mut self, op: SelectOp) {
        match op {
            SelectOp::Start { point, kind } | SelectOp::Arm { point, kind } => {
                let p = self.point(point);
                let armed = matches!(op, SelectOp::Arm { .. });
                if !armed && kind == SelectionKind::Word {
                    self.unpack_word_rows(p, p);
                }
                self.selection = Some(Selection {
                    anchor: p,
                    head: p,
                    kind,
                    alt: self.alt_active,
                    armed,
                    ends: if armed { None } else { self.ends(kind, p, p) },
                });
            }
            SelectOp::Update { point } => {
                let p = self.point(point);
                let Some(sel) = &mut self.selection else {
                    return;
                };
                // 选区在另一个屏上：点是这个屏的，不动它（切回它的屏时清掉）。
                if sel.alt != self.alt_active {
                    return;
                }
                // 没生效的起点所在的行被修剪掉、或被 ED 3 清掉了：跟不住，丢掉。稳定编号只增不减，
                // 所以生效以前起点在最早一行之前，就是这一行没了。已生效的选区照 libghostty 夹到
                // 最早一行（`selection_bounds`）。
                let pages = if sel.alt {
                    &self.alt.pages
                } else {
                    &self.primary.pages
                };
                if sel.armed && sel.anchor.0 < pages.first_stable() {
                    self.selection = None;
                    return;
                }
                sel.head = p;
                sel.armed = false;
                let (kind, anchor) = (sel.kind, sel.anchor);
                if kind == SelectionKind::Word {
                    self.unpack_word_rows(anchor, p);
                }
                let ends = self.ends(kind, anchor, p);
                if let Some(sel) = &mut self.selection {
                    sel.ends = ends;
                }
            }
            SelectOp::Clear => self.selection = None,
            SelectOp::Span { start, end, layout } => {
                let first = self.screen().pages.first_stable();
                if layout != self.layout || start.row < first || !self.has_row(end.row) {
                    return;
                }
                let at = |p: GridPos| (p.row, p.col.min(self.cols - 1));
                self.selection = Some(Selection {
                    anchor: at(start),
                    head: at(end),
                    kind: SelectionKind::Char,
                    alt: self.alt_active,
                    armed: false,
                    ends: None,
                });
            }
        }
    }

    /// 见 [`Terminal::selection_ends`]。
    pub(super) fn selection_ends(&self) -> Option<((usize, u16), (usize, u16))> {
        let sel = self.selection?;
        if sel.alt != self.alt_active {
            return None;
        }
        let first = self.screen().pages.first_stable();
        let at = |p: Point| match p.0.checked_sub(first) {
            Some(row) => (row as usize, p.1),
            None => (0, 0),
        };
        Some((at(sel.anchor), at(sel.head)))
    }

    /// `selection_bounds` 的两端换成整个屏幕里的行号（差分测试用）。
    pub(super) fn selection_bounds_screen(&self) -> Option<((usize, u16), (usize, u16))> {
        let (start, end, _) = self.selection_bounds()?;
        let first = self.screen().pages.first_stable();
        let at = |p: Point| ((p.0 - first) as usize, p.1);
        Some((at(start), at(end)))
    }

    /// 选区的两端（已排序、已按选词 / 选行扩展），选区作废或还没生效时返回 None。
    fn selection_bounds(&self) -> Option<(Point, Point, bool)> {
        let sel = self.selection?;
        if sel.alt != self.alt_active || sel.armed {
            return None;
        }
        let first = self.screen().pages.first_stable();
        // 端点所在的行被修剪掉：夹到最早一行的行首，选区保留。libghostty 把被淘汰页上的 pin 挪到
        // 新的第一页的左上角；原先这里整个选区作废，全选之后 scrollback 一满选区就没了（复查发现）。
        let clamp = |p: Point| if p.0 < first { (first, 0) } else { p };
        let (anchor, head) = (clamp(sel.anchor), clamp(sel.head));
        let (mut start, mut end) = if anchor <= head {
            (anchor, head)
        } else {
            (head, anchor)
        };
        match sel.kind {
            SelectionKind::Char => {}
            SelectionKind::Block => {
                let (l, r) = (anchor.1.min(head.1), anchor.1.max(head.1));
                return Some(((start.0, l), (end.0, r), true));
            }
            SelectionKind::Word | SelectionKind::Line => {
                let (s, e) = sel.ends.or_else(|| self.ends(sel.kind, start, end))?;
                // 两端被修剪掉时夹到最早一行的行首，和 libghostty 一样：整个选区都被修剪掉时只剩左上角一格。
                (start, end) = (clamp(s), clamp(e));
            }
        }
        // 端点落在宽字符的右半格上时，把整个字符包进来：起点挪到左半格，终点挪到右半格。
        if self.wide_at(start) == Wide::SpacerTail {
            start.1 -= 1;
        }
        if self.wide_at(end) == Wide::Wide {
            end.1 = (end.1 + 1).min(self.cols - 1);
        }
        Some((start, end, false))
    }

    fn wide_at(&self, p: Point) -> Wide {
        self.with_row(p.0, |page, row| {
            page.cells(row).get(p.1 as usize).map(|c| c.wide())
        })
        .flatten()
        .filter(|w| *w != Wide::SpacerTail || p.1 > 0)
        .unwrap_or(Wide::Narrow)
    }

    /// 活动区里稳定编号 `[top, bottom]` 这几行的内容上移 `n` 行（n < 0 为下移，IL / DL / 局部滚动）：
    /// 选区跟着内容走。端点被移出这一段、只有一个端点在这一段里、或者这一段夹在选区中间
    /// （中间的内容变了），选区作废。
    pub(crate) fn rotate_selection(&mut self, top: u64, bottom: u64, n: i32) {
        let Some(sel) = &mut self.selection else {
            return;
        };
        if sel.alt != self.alt_active {
            return;
        }
        let inside = |p: &Point| (top..=bottom).contains(&p.0);
        let mut ends = sel.ends.map(|(s, e)| [s, e]);
        let mut points: Vec<&mut Point> = [&mut sel.anchor, &mut sel.head]
            .into_iter()
            .chain(ends.iter_mut().flatten())
            .collect();
        let lo = points.iter().map(|p| p.0).min().unwrap_or(0);
        let hi = points.iter().map(|p| p.0).max().unwrap_or(0);
        if points.iter().all(|p| inside(p)) {
            let mut ok = true;
            for p in &mut points {
                let row = p.0 as i64 - n as i64;
                ok &= (top as i64..=bottom as i64).contains(&row);
                p.0 = row.max(0) as u64;
            }
            sel.ends = ends.map(|[s, e]| (s, e));
            if !ok {
                self.selection = None;
            }
        } else if points.iter().any(|p| inside(p)) || (hi >= top && lo <= bottom) {
            self.selection = None;
        }
    }

    /// 活动区里稳定编号 `[top, bottom]` 这几行的 `[left, right]` 列被上下搬动了（左右边距之间的滚动、
    /// IL、DL）：选区里有这一块里的格子就作废。行没有动，内容只在这几列里挪，选区跟不过去。
    pub(crate) fn clip_selection(&mut self, top: u64, bottom: u64, left: u16, right: u16) {
        let Some(sel) = self.selection else {
            return;
        };
        if sel.alt != self.alt_active {
            return;
        }
        let cols = self.cols;
        let hit = match self.selection_bounds() {
            Some((start, end, block)) => {
                if end.0 < top || start.0 > bottom {
                    false
                } else if block {
                    start.1 <= right && end.1 >= left
                } else {
                    // 按字选：首行从起点到行尾，末行从行首到终点，中间的行是整行。
                    (start.0.max(top)..=end.0.min(bottom)).any(|row| {
                        let lo = if row == start.0 { start.1 } else { 0 };
                        let hi = if row == end.0 { end.1 } else { cols - 1 };
                        lo <= right && hi >= left
                    })
                }
            }
            // 还没生效的起点（`Arm`）只有一格。
            None => {
                sel.armed
                    && (top..=bottom).contains(&sel.anchor.0)
                    && (left..=right).contains(&sel.anchor.1)
            }
        };
        if hit {
            self.selection = None;
        }
    }

    /// 选词、选行时 `a`、`b` 两点扩展好的两端，按字、按块选时返回 None。
    fn ends(&self, kind: SelectionKind, a: Point, b: Point) -> Option<(Point, Point)> {
        match kind {
            SelectionKind::Word => Some(self.word_ends(a, b)),
            SelectionKind::Line => Some(self.line_ends(a, b)),
            SelectionKind::Char | SelectionKind::Block => None,
        }
    }

    /// resize 以后重算选行的两端：reflow 以后逻辑行的最后一行不一定还是原来那行，记下的行尾跟不住。
    /// 选词的两端是跟踪点，不重算。
    pub(super) fn relocate_line_ends(&mut self) {
        let Some(sel) = self.selection else {
            return;
        };
        if sel.kind == SelectionKind::Line && sel.alt == self.alt_active && !sel.armed {
            let ends = self.line_ends(sel.anchor, sel.head);
            if let Some(sel) = &mut self.selection {
                sel.ends = Some(ends);
            }
        }
    }

    /// 选行：`a`、`b` 两点所在的逻辑行（软换行连着的几行）连起来，从行首到行尾。往上、往下各最多扫
    /// `LINE_MAX_ROWS` 行。端点所在的行被修剪掉时先夹到最早一行。
    fn line_ends(&self, a: Point, b: Point) -> (Point, Point) {
        let pages = &self.screen().pages;
        let first = pages.first_stable();
        let (a, b) = (a.0.max(first), b.0.max(first));
        let (top, bottom) = (a.min(b), a.max(b));
        let (up, down) = wrapped_extent(
            pages,
            (top - first) as usize,
            (bottom - first) as usize,
            LINE_MAX_ROWS,
        );
        ((top - up as u64, 0), (bottom + down as u64, self.cols - 1))
    }

    /// 选词：`a`、`b` 两点所在的词连起来的两端 (start, end)。端点所在的行被修剪掉时先夹到最早一行的行首。
    fn word_ends(&self, a: Point, b: Point) -> (Point, Point) {
        let first = self.screen().pages.first_stable();
        let clamp = |p: Point| if p.0 < first { (first, 0) } else { p };
        let (a, b) = (clamp(a), clamp(b));
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        (self.word_edge(start, -1), self.word_edge(end, 1))
    }

    /// 从 `p` 往前（-1）或往后（1）扩到同一类字符的边上。一行软换行到下一行时接着扩，和 libghostty 的
    /// `selectWord` 一样；最多跨 `WORD_MAX_CELLS` 格那么多行。
    ///
    /// 要读的行由 `unpack_word_rows` 先解开。
    fn word_edge(&self, p: Point, dir: i32) -> Point {
        let pages = self.screen().pages.resident();
        let Some(i) = p.0.checked_sub(self.screen().pages.first_stable()) else {
            return p;
        };
        let i = i as usize;
        let Some((page, row)) = pages.row(i) else {
            return p;
        };
        let target = class(word_char(page, row, p.1 as usize, pages.row(i + 1)));
        let (mut stable, mut x, mut prev) = (p.0, p.1 as usize, p);
        let max_rows = self.word_rows();
        if dir > 0 {
            let mut rows = pages.rows_from(i + 1).take(max_rows).peekable();
            let (mut page, mut row) = (page, row);
            loop {
                x += 1;
                if x >= page.cells(row).len() {
                    if !row.flags.contains(RowFlags::WRAPPED) {
                        return prev;
                    }
                    let Some(next) = rows.next() else {
                        return prev;
                    };
                    (page, row) = next;
                    (stable, x) = (stable + 1, 0);
                }
                if class(word_char(page, row, x, rows.peek().copied())) != target {
                    return prev;
                }
                prev = (stable, x as u16);
            }
        } else {
            let mut rows = pages.rows_back_from(i).skip(1).take(max_rows);
            // 当前行的下一行：行尾的 SpacerHead 要看它。
            let (mut page, mut row, mut below) = (page, row, None);
            loop {
                if x == 0 {
                    let Some(above) = rows.next() else {
                        return prev;
                    };
                    if !above.1.flags.contains(RowFlags::WRAPPED) {
                        return prev;
                    }
                    below = Some((page, row));
                    (page, row) = above;
                    (stable, x) = (stable - 1, page.cells(row).len() - 1);
                } else {
                    x -= 1;
                }
                if class(word_char(page, row, x, below)) != target {
                    return prev;
                }
                prev = (stable, x as u16);
            }
        }
    }

    /// 和 `selection_text().is_some()` 一样，但不拼字符串（菜单每次校验 Copy 都会问）：边界算得出来、
    /// 两头的行都还在（中间的行就都在）。
    pub(crate) fn has_selection(&self) -> bool {
        self.selection_bounds()
            .is_some_and(|(s, e, _)| self.has_row(s.0) && self.has_row(e.0))
    }

    pub(crate) fn selection_text(&self) -> Option<String> {
        let (start, end, block) = self.selection_bounds()?;
        let mut out = String::new();
        let pages = &self.screen().pages;
        let i = start.0.checked_sub(pages.first_stable())? as usize;
        // 压着的页解进临时页读（`scan_rows`），复制不改页的状态。
        let (mut stable, mut done) = (start.0, false);
        pages.scan_rows(i, |page, row| {
            let (from, to) = if block {
                (start.1, end.1)
            } else {
                (
                    if stable == start.0 { start.1 } else { 0 },
                    if stable == end.0 {
                        end.1
                    } else {
                        self.cols - 1
                    },
                )
            };
            let mut line = String::new();
            let cells = page.cells(row);
            let to = (to as usize).min(cells.len() - 1);
            // 块选区的左边落在宽字符右半格上时，同样把整个字符包进来。
            let from = if from > 0
                && cells.get(from as usize).map(|c| c.wide()) == Some(Wide::SpacerTail)
            {
                from - 1
            } else {
                from
            };
            for (x, &cell) in cells.iter().enumerate().take(to + 1).skip(from as usize) {
                if matches!(cell.wide(), Wide::SpacerTail | Wide::SpacerHead) {
                    continue;
                }
                match cell.codepoint() {
                    Some(c) => {
                        line.push(c);
                        if let Some(extra) = page.grapheme_extra(row, x) {
                            line.push_str(extra);
                        }
                    }
                    None => line.push(' '),
                }
            }
            let wrapped = !block && row.flags.contains(RowFlags::WRAPPED) && stable != end.0;
            if wrapped {
                out.push_str(&line);
            } else {
                out.push_str(line.trim_end());
                if stable != end.0 {
                    out.push('\n');
                }
            }
            if stable == end.0 {
                done = true;
                return ControlFlow::Break(());
            }
            stable += 1;
            ControlFlow::Continue(())
        });
        done.then_some(out)
    }
}

impl Terminal {
    /// 视口坐标下的选区，给快照用。
    pub(super) fn selection_span(&self) -> Option<SelectionSpan> {
        let st = &self.st;
        let (start, end, block) = st.selection_bounds()?;
        let top = st.stable_row(0);
        let bottom = top + st.rows as u64 - 1;
        if end.0 < top || start.0 > bottom {
            return None;
        }
        // 伸出视口的部分截到视口边上：块选区保留列，普通选区截到行首 / 行尾。
        let s = if start.0 < top {
            ViewPoint {
                row: 0,
                col: if block { start.1 } else { 0 },
            }
        } else {
            ViewPoint {
                row: (start.0 - top) as u16,
                col: start.1,
            }
        };
        let e = if end.0 > bottom {
            ViewPoint {
                row: st.rows - 1,
                col: if block { end.1 } else { st.cols - 1 },
            }
        } else {
            ViewPoint {
                row: (end.0 - top) as u16,
                col: end.1,
            }
        };
        Some(SelectionSpan {
            start: s,
            end: e,
            rectangular: block,
        })
    }
}
