//! 给窗口视图的扩展（Services、无障碍）提供文字：活动 pane
//! 最近一次画出来的可见文本和有没有选区，以及内核里的选区文字。
//!
//! 可见文本和有没有选区读的是 pane 自己的那份快照（[`Pane::shared_snapshot`]），不另外向内核取：
//! 内核按快照的 `source` 做增量，换一份快照去取，渲染端那份下一帧就得整份重写；也不用在主线程上
//! 等内核锁。
//!
//! 无障碍（`docs/design/macos-accessibility.md` §2）另有一份带下标的文本（[`A11yView`]）：光标、
//! 选区、按点和按范围的查询都用可见文本里的 UTF-16 下标（NSRange 的单位）。

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use sotty_core::{CellFlags, RenderSnapshot, Row, ViewPoint};

use crate::pane::{Pane, SharedCore};
use crate::pane_tree::PaneId;

struct Source {
    pane: PaneId,
    snapshot: Rc<RefCell<RenderSnapshot>>,
    stamp: Rc<Cell<u64>>,
    core: SharedCore,
}

/// 活动 pane 的文字来源。主线程上用，`paint` 每帧更新指向哪个 pane。
#[derive(Default)]
pub struct ViewText {
    active: RefCell<Option<Source>>,
}

/// 无障碍读的可见文本和光标、选区，出自同一份快照。下标都是 `text` 里的 UTF-16 下标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct A11yView {
    /// 和 [`visible_text`] 一样，只是光标那一行的行尾空白保留到光标为止。
    pub text: String,
    /// 快照的编号（[`Pane::shared_snapshot_stamp`]）：按范围、按点的查询带着它，对不上就是过期了。
    pub stamp: u64,
    /// 光标；藏起来、不在视口里时 None。
    pub cursor: Option<usize>,
    /// 选区，截在视口里。矩形选区给的是从起点到终点的连续范围。
    pub selection: Option<Range<usize>>,
}

impl ViewText {
    /// 换成 `pane`（没有活动 pane 时是 None）。
    pub fn show(&self, pane: Option<(PaneId, &Pane)>) {
        *self.active.borrow_mut() = pane.map(|(id, p)| Source {
            pane: id,
            snapshot: p.shared_snapshot(),
            stamp: p.shared_snapshot_stamp(),
            core: p.core().clone(),
        });
    }

    pub fn visible(&self) -> String {
        let active = self.active.borrow();
        // 正在画（快照借出去了）时问不到，给空串；AppKit 不会在我们画的时候回调，这里只是兜底。
        active
            .as_ref()
            .and_then(|s| s.snapshot.try_borrow().ok().map(|snap| visible_text(&snap)))
            .unwrap_or_default()
    }

    /// 无障碍的文本、光标和选区。没有活动 pane、快照借出去了时 None。
    pub fn a11y_view(&self) -> Option<A11yView> {
        let active = self.active.borrow();
        let source = active.as_ref()?;
        let snap = source.snapshot.try_borrow().ok()?;
        Some(a11y_view(&snap, source.stamp.get()))
    }

    /// `stamp` 对得上时：活动 pane 和那份快照的排布（按范围、按点的查询用）。
    pub fn a11y_layout(&self, stamp: u64) -> Option<(PaneId, TextLayout)> {
        let active = self.active.borrow();
        let source = active.as_ref().filter(|s| s.stamp.get() == stamp)?;
        let snap = source.snapshot.try_borrow().ok()?;
        Some((source.pane, layout(&snap).1))
    }

    pub fn selection(&self) -> Option<String> {
        let active = self.active.borrow();
        let source = active.as_ref()?;
        source
            .core
            .lock()
            .selection_text()
            .filter(|text| !text.is_empty())
    }

    /// 有没有选区：最近一次画出来的快照里有没有（[`RenderSnapshot::selection`]），不拿内核锁。
    /// AppKit 判断 Services 能不能用（`validRequestor`）时在主线程上频繁地问，子进程大量输出时
    /// 等内核锁会卡住主线程。为了便宜，接受和内核的 `has_selection` 有这些不一致：
    /// - 落后一帧：选中、清掉以后要等下一帧画出来才变；窗口没在画时停在最后画的那一帧。
    /// - 选区整个滚出了视口时是 false（快照里的选区截在视口里）：Services 菜单不亮，Copy 照常。
    /// - 只选中了空白时是 true、[`selection`](Self::selection) 是 None：Services 菜单亮着，
    ///   选了也没有文字可发。
    pub fn has_selection(&self) -> bool {
        let active = self.active.borrow();
        // 正在画时问不到，同 visible。
        active.as_ref().is_some_and(|s| {
            s.snapshot
                .try_borrow()
                .is_ok_and(|snap| snap.selection.is_some())
        })
    }
}

/// 无障碍文本里每一行的排布。
#[derive(Debug, Clone, PartialEq, Eq)]
struct LineLayout {
    /// 这一行在文本里的起点（UTF-16）。
    start: usize,
    /// 这一行的长度（UTF-16，不含 `\n`）。
    len: usize,
    /// 每一格落在这一行的哪个下标：字符的起点；宽字符的占位格给前面那个字符的；文字以后的格子
    /// 都给行尾（`len`）。
    cols: Vec<usize>,
    /// 有文字的那几格（行尾去掉的空白不算）上那个字符的终点（不含）。长度就是有文字的格数。
    ends: Vec<usize>,
}

impl LineLayout {
    /// 行尾那一格（`\n` 或文本末尾所在的格子）：文字后面的第一格；一行写满时是最后一格。
    fn end_col(&self) -> usize {
        self.ends.len().min(self.cols.len().saturating_sub(1))
    }
}

/// 无障碍文本的排布：格子和 UTF-16 下标互相换算。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextLayout {
    lines: Vec<LineLayout>,
}

impl TextLayout {
    /// 文本的长度（UTF-16）。
    pub fn len(&self) -> usize {
        self.lines.last().map_or(0, |l| l.start + l.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn line(&self, row: u16) -> Option<&LineLayout> {
        self.lines.get(usize::from(row)).or(self.lines.last())
    }

    /// 格子在文本里的下标：字符的起点，行尾以后的格子给行尾。超出的行、列贴到边上。
    pub fn index_at(&self, p: ViewPoint) -> usize {
        self.line(p.row).map_or(0, |line| {
            line.start
                + line
                    .cols
                    .get(usize::from(p.col))
                    .copied()
                    .unwrap_or(line.len)
        })
    }

    /// 格子上那个字符的终点（不含）。行尾以后的格子给行尾。
    fn char_end(&self, p: ViewPoint) -> usize {
        self.line(p.row).map_or(0, |line| {
            line.start
                + line
                    .ends
                    .get(usize::from(p.col))
                    .copied()
                    .unwrap_or(line.len)
        })
    }

    /// `[loc, loc + len)` 盖住的格子，(行, 列) 的半开范围；几行时是并集的外框。`len` 为 0 时是 `loc`
    /// 那一格（插入点）。下标落在字符中间时算整个字符；包含一行的行尾（`\n` 或文本末尾）时算上
    /// 行尾那一格（[`LineLayout::end_col`]）。超出文本末尾时 None，末尾本身（`loc` 等于长度、`len`
    /// 为 0）不算超出。
    pub fn cells(&self, loc: usize, len: usize) -> Option<(Range<u16>, Range<u16>)> {
        let end = loc.checked_add(len)?;
        if end > self.len() {
            return None;
        }
        let (first, last) = (loc, if len == 0 { loc + 1 } else { end });
        let mut rows: Option<Range<usize>> = None;
        let mut cols: Option<Range<usize>> = None;
        let mut add = |r: usize, c: usize| {
            rows = Some(
                rows.clone()
                    .map_or(r..r + 1, |x| x.start.min(r)..x.end.max(r + 1)),
            );
            cols = Some(
                cols.clone()
                    .map_or(c..c + 1, |x| x.start.min(c)..x.end.max(c + 1)),
            );
        };
        for (r, line) in self.lines.iter().enumerate() {
            // 这一行占 [start, start + len + 1)：算上行尾那一格。
            if line.start + line.len < first || line.start >= last {
                continue;
            }
            let (a, b) = (first.saturating_sub(line.start), last - line.start);
            for (c, &e) in line.ends.iter().enumerate() {
                if line.cols[c] < b && a < e {
                    add(r, c);
                }
            }
            if line.len < b && a <= line.len && !line.cols.is_empty() {
                add(r, line.end_col());
            }
        }
        let (rows, cols) = (rows?, cols?);
        let to = |x: Range<usize>| x.start as u16..x.end as u16;
        Some((to(rows), to(cols)))
    }
}

/// 一格的文字：多码点的 cluster 借自那一行，单个字符按值放，不为每一格分配。
#[derive(Clone, Copy)]
enum Piece<'a> {
    Cluster(&'a str),
    Char(char),
}

impl Piece<'_> {
    fn is_blank(self) -> bool {
        match self {
            Piece::Cluster(s) => s.chars().all(char::is_whitespace),
            Piece::Char(c) => c.is_whitespace(),
        }
    }

    /// 追加到 `text`，返回 UTF-16 长度。
    fn push(self, text: &mut String) -> usize {
        match self {
            Piece::Cluster(s) => {
                text.push_str(s);
                s.chars().map(char::len_utf16).sum()
            }
            Piece::Char(c) => {
                text.push(c);
                c.len_utf16()
            }
        }
    }
}

fn a11y_view(snap: &RenderSnapshot, stamp: u64) -> A11yView {
    let (text, layout) = layout(snap);
    A11yView {
        text,
        stamp,
        cursor: snap
            .cursor
            .visible
            .then(|| layout.index_at(snap.cursor.point)),
        // 起点那个字符的起点到终点那个字符的终点。
        selection: snap.selection.map(|s| {
            let start = layout.index_at(s.start);
            start..layout.char_end(s.end).max(start)
        }),
    }
}

/// 无障碍的文本和排布：和 [`visible_text`] 一样按行用 `\n` 连接、去掉行尾空白、占位格不出字，
/// 只是光标那一行保留到光标为止（光标在提示符后面的空格上时，下标才对得上）。
fn layout(snap: &RenderSnapshot) -> (String, TextLayout) {
    let cursor = snap.cursor.visible.then_some(snap.cursor.point);
    let mut text = String::new();
    let mut lines = Vec::with_capacity(snap.rows.len());
    let mut start = 0;
    for (r, row) in snap.rows.iter().enumerate() {
        if r > 0 {
            text.push('\n');
            start += 1;
        }
        let keep_to = cursor
            .filter(|p| usize::from(p.row) == r)
            .map_or(0, |p| usize::from(p.col));
        let line = row_layout(row, keep_to, &mut text, start);
        start += line.len;
        lines.push(line);
    }
    (text, TextLayout { lines })
}

/// 一行的文字追加到 `text`，返回它的排布。至少保留前 `keep_to` 格（空白也留着）。
fn row_layout(row: &Row, keep_to: usize, text: &mut String, start: usize) -> LineLayout {
    let skip =
        CellFlags::WIDE_SPACER | CellFlags::LEADING_WIDE_SPACER | CellFlags::IMAGE_PLACEHOLDER;
    let pieces: Vec<Option<Piece>> = row
        .cells
        .iter()
        .map(|cell| {
            (!cell.flags.intersects(skip)).then(|| match row.grapheme(cell) {
                Some(cluster) => Piece::Cluster(cluster),
                None => Piece::Char(cell.ch),
            })
        })
        .collect();
    let mut kept = pieces
        .iter()
        .rposition(|p| p.is_some_and(|p| !p.is_blank()))
        .map_or(0, |i| i + 1)
        .max(keep_to.min(pieces.len()));
    // 最后一个字符是宽字符时，它的占位格也算有文字。
    while row
        .cells
        .get(kept)
        .is_some_and(|c| c.flags.contains(CellFlags::WIDE_SPACER))
    {
        kept += 1;
    }
    let mut cols = Vec::with_capacity(pieces.len());
    let mut len = 0;
    for piece in &pieces[..kept] {
        cols.push(len);
        if let Some(piece) = piece {
            let at = len;
            len += piece.push(text);
            *cols.last_mut().unwrap() = at;
        } else if let Some(&lead) = cols.iter().rev().nth(1) {
            // 占位格给前面那个字符。
            *cols.last_mut().unwrap() = lead;
        }
    }
    cols.resize(pieces.len(), len);
    // 有文字的格子上那个字符的终点：往后找第一个起点不同的格子。
    let mut ends = vec![len; kept];
    for c in (0..kept.saturating_sub(1)).rev() {
        ends[c] = if cols[c + 1] != cols[c] {
            cols[c + 1]
        } else {
            ends[c + 1]
        };
    }
    LineLayout {
        start,
        len,
        cols,
        ends,
    }
}

/// 快照里的可见文本，按行用 `\n` 连接，去掉行尾空白。宽字符的占位格、kitty 图片占位格不出字；
/// 多码点的 cluster 整个输出。
pub fn visible_text(snap: &RenderSnapshot) -> String {
    let lines: Vec<String> = snap.rows.iter().map(row_text).collect();
    lines.join("\n")
}

fn row_text(row: &Row) -> String {
    let skip =
        CellFlags::WIDE_SPACER | CellFlags::LEADING_WIDE_SPACER | CellFlags::IMAGE_PLACEHOLDER;
    let mut line = String::with_capacity(row.cells.len());
    for cell in row.cells.iter().filter(|c| !c.flags.intersects(skip)) {
        match row.grapheme(cell) {
            Some(cluster) => line.push_str(cluster),
            None => line.push(cell.ch),
        }
    }
    line.truncate(line.trim_end().len());
    line
}

#[cfg(test)]
mod tests {
    use sotty_core::{Cell, CellExtra};

    use super::*;

    fn row(text: &str, cols: usize) -> Row {
        let mut row = Row::default();
        row.reset(cols);
        for (cell, ch) in row.cells.iter_mut().zip(text.chars()) {
            cell.ch = ch;
        }
        row
    }

    #[test]
    fn rows_become_lines_without_trailing_blanks() {
        let snap = RenderSnapshot {
            rows: vec![row("$ ls", 10), row("", 10), row("a  b", 10)],
            ..Default::default()
        };
        assert_eq!(visible_text(&snap), "$ ls\n\na  b");
    }

    #[test]
    fn wide_and_placeholder_cells_do_not_add_spaces() {
        let mut r = row("", 8);
        r.cells[0] = Cell {
            ch: '中',
            flags: CellFlags::WIDE,
            ..Cell::BLANK
        };
        r.cells[1].flags = CellFlags::WIDE_SPACER;
        r.cells[2].ch = 'x';
        r.cells[3] = Cell {
            ch: '\u{10EEEE}',
            flags: CellFlags::IMAGE_PLACEHOLDER,
            ..Cell::BLANK
        };
        r.cells[4].ch = 'y';
        // 行尾放不下的宽字符留下的空格。
        r.cells[7].flags = CellFlags::LEADING_WIDE_SPACER;
        let snap = RenderSnapshot {
            rows: vec![r],
            ..Default::default()
        };
        assert_eq!(visible_text(&snap), "中xy");
    }

    #[test]
    fn multi_codepoint_clusters_come_out_whole() {
        let mut r = row("", 4);
        let range = r.push_text("e\u{301}");
        r.cells[0].ch = 'e';
        r.push_extra(
            0,
            CellExtra {
                grapheme: Some(range),
                ..Default::default()
            },
        );
        r.cells[1].ch = '!';
        let snap = RenderSnapshot {
            rows: vec![r],
            ..Default::default()
        };
        assert_eq!(visible_text(&snap), "e\u{301}!");
    }

    fn point(row: u16, col: u16) -> ViewPoint {
        ViewPoint { row, col }
    }

    fn with_cursor(rows: Vec<Row>, cursor: Option<ViewPoint>) -> RenderSnapshot {
        let mut snap = RenderSnapshot {
            rows,
            ..Default::default()
        };
        if let Some(p) = cursor {
            snap.cursor.point = p;
            snap.cursor.visible = true;
        }
        snap
    }

    /// 中（宽）、x、😀（宽，UTF-16 两个单位）、é（两个码点的 cluster）、!，一共 7 格。
    fn mixed_row() -> Row {
        let mut r = row("", 10);
        r.cells[0] = Cell {
            ch: '中',
            flags: CellFlags::WIDE,
            ..Cell::BLANK
        };
        r.cells[1].flags = CellFlags::WIDE_SPACER;
        r.cells[2].ch = 'x';
        r.cells[3] = Cell {
            ch: '😀',
            flags: CellFlags::WIDE,
            ..Cell::BLANK
        };
        r.cells[4].flags = CellFlags::WIDE_SPACER;
        let range = r.push_text("e\u{301}");
        r.cells[5].ch = 'e';
        r.push_extra(
            5,
            CellExtra {
                grapheme: Some(range),
                ..Default::default()
            },
        );
        r.cells[6].ch = '!';
        r
    }

    /// 光标藏起来时，无障碍的文本和 visible_text 一字不差。
    #[test]
    fn the_a11y_text_is_the_visible_text() {
        let snap = with_cursor(vec![mixed_row(), row("$ ls  ", 10), row("", 10)], None);
        assert_eq!(layout(&snap).0, visible_text(&snap));
        assert_eq!(layout(&snap).0, "中x😀e\u{301}!\n$ ls\n");
    }

    /// 下标是 UTF-16：宽字符的占位格给前面那个字符，cluster 整个算一个字符的范围。
    #[test]
    fn cells_and_utf16_indices() {
        let (text, l) = layout(&with_cursor(vec![mixed_row()], None));
        assert_eq!(text.encode_utf16().count(), 7);
        assert_eq!(l.len(), 7);
        let at = |col| l.index_at(point(0, col));
        assert_eq!(
            [
                at(0),
                at(1),
                at(2),
                at(3),
                at(4),
                at(5),
                at(6),
                at(7),
                at(9)
            ],
            [0, 0, 1, 2, 2, 4, 6, 7, 7]
        );
        assert_eq!(
            l.index_at(point(5, 2)),
            1,
            "rows past the end clamp to the last"
        );
        assert_eq!(
            l.cells(0, 1),
            Some((0..1, 0..2)),
            "a wide character is two cells"
        );
        assert_eq!(l.cells(3, 0), Some((0..1, 3..5)), "inside a surrogate pair");
        assert_eq!(l.cells(5, 1), Some((0..1, 5..6)), "inside a cluster");
        assert_eq!(l.cells(1, 3), Some((0..1, 2..5)));
        assert_eq!(
            l.cells(7, 0),
            Some((0..1, 7..8)),
            "the end of the text is not past it"
        );
        assert_eq!(l.cells(7, 1), None);
        assert_eq!(l.cells(8, 0), None);
        assert_eq!(l.cells(usize::MAX, 2), None);
        // 行尾最后一个字是宽字符：它的占位格也算有文字，行尾那一格在占位格后面。
        let mut r = row("a", 6);
        r.cells[1] = Cell {
            ch: '中',
            flags: CellFlags::WIDE,
            ..Cell::BLANK
        };
        r.cells[2].flags = CellFlags::WIDE_SPACER;
        let (text, l) = layout(&with_cursor(vec![r], None));
        assert_eq!(text, "a中");
        assert_eq!(
            l.cells(1, 1),
            Some((0..1, 1..3)),
            "both cells of the last character"
        );
        assert_eq!(
            l.cells(2, 0),
            Some((0..1, 3..4)),
            "the end comes after its spacer"
        );
        assert_eq!(l.index_at(point(0, 2)), 1);
    }

    /// 几行时是外框：行尾的 `\n` 算文字后面那一格。一行写满时行尾是最后一格。
    #[test]
    fn ranges_over_lines_give_the_bounding_cells() {
        let (text, l) = layout(&with_cursor(
            vec![row("ab", 6), row("cdef", 6), row("ghijkl", 6)],
            None,
        ));
        assert_eq!(text, "ab\ncdef\nghijkl");
        assert_eq!(l.cells(1, 3), Some((0..2, 0..3)), "b, the newline and c");
        assert_eq!(l.cells(2, 1), Some((0..1, 2..3)), "just the newline");
        assert_eq!(l.cells(0, 14), Some((0..3, 0..6)));
        assert_eq!(
            l.cells(14, 0),
            Some((2..3, 5..6)),
            "a full last row ends on its last cell"
        );
        assert_eq!(
            l.index_at(point(0, 5)),
            2,
            "past the end of a line is its end"
        );
        assert_eq!(l.index_at(point(1, 0)), 3);
    }

    /// 光标那一行保留到光标为止：提示符后面的空格在文本里，光标的下标对得上。
    #[test]
    fn the_cursor_row_keeps_blanks_up_to_the_cursor() {
        let snap = with_cursor(vec![row("$", 10), row("x", 10)], Some(point(0, 4)));
        let (text, l) = layout(&snap);
        assert_eq!(text, "$   \nx");
        assert_eq!(l.index_at(snap.cursor.point), 4);
        assert_eq!(l.cells(4, 0), Some((0..1, 4..5)));
        // 光标在字符上：下标是那个字符的起点，不多留空白。
        let snap = with_cursor(vec![mixed_row()], Some(point(0, 4)));
        let (text, l) = layout(&snap);
        assert_eq!(text, "中x😀e\u{301}!");
        assert_eq!(l.index_at(snap.cursor.point), 2);
    }

    /// 选区：起点那个字符的起点到终点那个字符的终点；终点在行尾以后时到行尾。光标藏起来时 None。
    #[test]
    fn selections_become_utf16_ranges() {
        let mut snap = with_cursor(vec![mixed_row(), row("cd", 10)], None);
        let mut range = |start, end, rectangular| {
            snap.selection = Some(sotty_core::SelectionSpan {
                start,
                end,
                rectangular,
            });
            let view = a11y_view(&snap, 3);
            assert_eq!((view.stamp, view.cursor), (3, None));
            view.selection.unwrap()
        };
        assert_eq!(
            range(point(0, 1), point(0, 3), false),
            0..4,
            "from 中 through 😀"
        );
        assert_eq!(
            range(point(0, 6), point(1, 0), false),
            6..9,
            "!, the newline and c"
        );
        assert_eq!(
            range(point(0, 6), point(1, 0), true),
            6..9,
            "a rectangle is given as a run"
        );
        assert_eq!(range(point(0, 8), point(0, 9), false), 7..7, "only blanks");
        snap.selection = None;
        snap.cursor.visible = true;
        snap.cursor.point = point(1, 1);
        let view = a11y_view(&snap, 3);
        assert_eq!((view.cursor, view.selection), (Some(9), None));
        assert_eq!(ViewText::default().a11y_view(), None, "no pane");
    }

    /// 只量 layout 和 visible_text 各要多久（无障碍每帧最多问一次），release 下手动跑：
    /// `cargo test --release -p sotty-appcore --lib a11y_view_cost -- --ignored --nocapture`。
    #[test]
    #[ignore = "timing, run by hand"]
    fn a11y_view_cost() {
        for (cols, rows) in [(200usize, 50usize), (1000, 300)] {
            // 每行大半是 ASCII，夹几个宽字符，最后留一段空白。
            let mut r = row(&"abcdefghij".repeat(cols / 10), cols);
            for c in (0..cols * 3 / 4).step_by(16) {
                r.cells[c] = Cell {
                    ch: '中',
                    flags: CellFlags::WIDE,
                    ..Cell::BLANK
                };
                r.cells[c + 1].flags = CellFlags::WIDE_SPACER;
            }
            for cell in &mut r.cells[cols * 3 / 4..] {
                cell.ch = ' ';
            }
            let snap = with_cursor(vec![r; rows], Some(point(0, 0)));
            let time = |f: &dyn Fn() -> usize| {
                let n = 50;
                let mut best = std::time::Duration::MAX;
                for _ in 0..n {
                    let t = std::time::Instant::now();
                    std::hint::black_box(f());
                    best = best.min(t.elapsed());
                }
                best
            };
            let a11y = time(&|| layout(&snap).0.len());
            let visible = time(&|| visible_text(&snap).len());
            println!("{cols}x{rows}: layout {a11y:?}, visible_text {visible:?} (best of 50)");
        }
    }

    #[test]
    fn nothing_to_show_without_a_pane() {
        let text = ViewText::default();
        assert_eq!(text.visible(), "");
        assert_eq!(text.selection(), None);
        assert!(!text.has_selection());
    }
}
