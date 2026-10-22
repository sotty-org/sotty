//! 选区。端点用行的稳定编号记，滚动、scrollback 增长时选区跟着内容走；
//! 端点所在的行被修剪掉之后，端点夹到最早一行的行首，选区保留（和 libghostty 一样）。

use kelp_core::{SelectOp, SelectionKind, SelectionSpan, ViewPoint};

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
}

/// 选词时当作分隔符的字符（另外空白也是）。
const WORD_SEPARATORS: &str = " \t\"'`()[]{}<>|,;│";

/// 第 `i` 行（整个屏幕里的行号）的提示符标记，没有这一行时返回 None。提示符行和续行互斥（写标记时
/// 先清掉另一个）。
fn mark(pages: &PageList, i: usize) -> Option<Mark> {
    pages.row(i).map(|(_, r)| {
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

fn class(c: Option<char>) -> Class {
    match c {
        None | Some(' ') => Class::Blank,
        Some(c) if WORD_SEPARATORS.contains(c) => Class::Separator(c),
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
    fn stable_row(&self, row: u16) -> u64 {
        let pages = &self.screen().pages;
        let history = pages.history();
        let top = history - self.viewport_offset();
        pages.first_stable() + (top + row as usize) as u64
    }

    pub(super) fn row_at(&self, stable: u64) -> Option<(&Page, &Row)> {
        let pages = &self.screen().pages;
        let i = stable.checked_sub(pages.first_stable())?;
        pages.row(i as usize)
    }

    pub(crate) fn select(&mut self, op: SelectOp) {
        match op {
            SelectOp::Start { point, kind } | SelectOp::Arm { point, kind } => {
                let p = self.point(point);
                self.selection = Some(Selection {
                    anchor: p,
                    head: p,
                    kind,
                    alt: self.alt_active,
                    armed: matches!(op, SelectOp::Arm { .. }),
                });
            }
            SelectOp::Update { point } => {
                let p = self.point(point);
                let Some(sel) = &mut self.selection else {
                    return;
                };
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
            }
            SelectOp::Clear => self.selection = None,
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
            SelectionKind::Line => {
                // 软换行连着的几行算一个逻辑行。
                while start.0 > first
                    && self
                        .row_at(start.0 - 1)
                        .is_some_and(|(_, r)| r.flags.contains(RowFlags::WRAPPED))
                {
                    start.0 -= 1;
                }
                while self
                    .row_at(end.0)
                    .is_some_and(|(_, r)| r.flags.contains(RowFlags::WRAPPED))
                {
                    end.0 += 1;
                }
                start.1 = 0;
                end.1 = self.cols - 1;
            }
            SelectionKind::Word => {
                start.1 = self.word_edge(start, -1);
                end.1 = self.word_edge(end, 1);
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
        self.row_at(p.0)
            .and_then(|(page, row)| page.cells(row).get(p.1 as usize).map(|c| c.wide()))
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
        let inside = |p: Point| (top..=bottom).contains(&p.0);
        let (lo, hi) = (sel.anchor.0.min(sel.head.0), sel.anchor.0.max(sel.head.0));
        match (inside(sel.anchor), inside(sel.head)) {
            (true, true) => {
                let shift = |p: &mut Point| {
                    let row = p.0 as i64 - n as i64;
                    let ok = (top as i64..=bottom as i64).contains(&row);
                    p.0 = row.max(0) as u64;
                    ok
                };
                if !(shift(&mut sel.anchor) & shift(&mut sel.head)) {
                    self.selection = None;
                }
            }
            (false, false) if hi < top || lo > bottom => {}
            _ => self.selection = None,
        }
    }

    /// 从 `p` 往左（-1）或往右（1）扩到同一类字符的边上（只在本行内）。
    fn word_edge(&self, p: Point, dir: i32) -> u16 {
        let Some((page, row)) = self.row_at(p.0) else {
            return p.1;
        };
        let cells = page.cells(row);
        let char_at = |x: usize| {
            let mut x = x;
            if cells[x].wide() == Wide::SpacerTail && x > 0 {
                x -= 1;
            }
            cells[x].codepoint()
        };
        let target = class(char_at(p.1 as usize));
        let mut x = p.1 as i32;
        loop {
            let next = x + dir;
            if next < 0 || next >= cells.len() as i32 || class(char_at(next as usize)) != target {
                return x as u16;
            }
            x = next;
        }
    }

    /// 和 `selection_text().is_some()` 一样，但不拼字符串（菜单每次校验 Copy 都会问）：边界算得出来、
    /// 两头的行都还在（中间的行就都在）。
    pub(crate) fn has_selection(&self) -> bool {
        self.selection_bounds()
            .is_some_and(|(s, e, _)| self.row_at(s.0).is_some() && self.row_at(e.0).is_some())
    }

    pub(crate) fn selection_text(&self) -> Option<String> {
        let (start, end, block) = self.selection_bounds()?;
        let mut out = String::new();
        for stable in start.0..=end.0 {
            let (page, row) = self.row_at(stable)?;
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
        }
        Some(out)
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
