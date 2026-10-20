//! 选区。端点用行的稳定编号记，滚动、scrollback 增长时选区跟着内容走；
//! 选中的行被修剪掉之后选区作废。

use kelp_core::{SelectOp, SelectionKind, SelectionSpan, ViewPoint};

use super::{State, Terminal};
use crate::storage::{Page, Row, RowFlags, Wide};

/// 选区端点：(行的稳定编号, 列)。
type Point = (u64, u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    anchor: Point,
    head: Point,
    kind: SelectionKind,
    /// 建立选区时是不是在 alt screen：切屏后选区作废。
    alt: bool,
}

/// 选词时当作分隔符的字符（另外空白也是）。
const WORD_SEPARATORS: &str = " \t\"'`()[]{}<>|,;│";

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
    /// 上一个（`dir = -1`）或下一个（`dir = 1`）OSC 133 提示符行放到视口顶上时的 `viewport_offset`。
    pub(crate) fn prompt_offset(&self, dir: i32) -> Option<usize> {
        let pages = &self.screen().pages;
        let history = pages.history();
        let top = history - self.viewport_offset.min(history);
        let is_prompt = |i: usize| {
            pages
                .row(i)
                .is_some_and(|(_, r)| r.flags.contains(RowFlags::PROMPT))
        };
        let found = if dir < 0 {
            (0..top).rev().find(|&i| is_prompt(i))
        } else {
            (top + 1..=history).find(|&i| is_prompt(i))
        };
        // 往下找不到时回到底部。
        found.map(|i| history - i).or((dir > 0).then_some(0))
    }

    /// 视口第 `row` 行的稳定编号。
    fn stable_row(&self, row: u16) -> u64 {
        let pages = &self.screen().pages;
        let history = pages.history();
        let top = history - self.viewport_offset.min(history);
        pages.first_stable() + (top + row as usize) as u64
    }

    fn row_at(&self, stable: u64) -> Option<(&Page, &Row)> {
        let pages = &self.screen().pages;
        let i = stable.checked_sub(pages.first_stable())?;
        pages.row(i as usize)
    }

    pub(crate) fn select(&mut self, op: SelectOp) {
        match op {
            SelectOp::Start { point, kind } => {
                let p = (self.stable_row(point.row), point.col.min(self.cols - 1));
                self.selection = Some(Selection {
                    anchor: p,
                    head: p,
                    kind,
                    alt: self.alt_active,
                });
            }
            SelectOp::Update { point } => {
                let p = (self.stable_row(point.row), point.col.min(self.cols - 1));
                if let Some(sel) = &mut self.selection {
                    sel.head = p;
                }
            }
            SelectOp::Clear => self.selection = None,
        }
    }

    /// 选区的两端（已排序、已按选词 / 选行扩展），选区作废时返回 None。
    fn selection_bounds(&self) -> Option<(Point, Point, bool)> {
        let sel = self.selection?;
        if sel.alt != self.alt_active {
            return None;
        }
        let first = self.screen().pages.first_stable();
        if sel.anchor.0 < first || sel.head.0 < first {
            return None;
        }
        let (mut start, mut end) = if sel.anchor <= sel.head {
            (sel.anchor, sel.head)
        } else {
            (sel.head, sel.anchor)
        };
        match sel.kind {
            SelectionKind::Char => {}
            SelectionKind::Block => {
                let (l, r) = (sel.anchor.1.min(sel.head.1), sel.anchor.1.max(sel.head.1));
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
        Some((start, end, false))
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
