//! 给窗口视图的扩展（kelp-platform 的 `extend_view`：Services、无障碍）提供文字：活动 pane
//! 最近一次画出来的可见文本，和内核里的选区。
//!
//! 可见文本读的是 pane 自己的那份快照（[`Pane::shared_snapshot`]），不另外向内核取：内核按
//! 快照的 `source` 做增量，换一份快照去取，渲染端那份下一帧就得整份重写。

use std::cell::RefCell;
use std::rc::Rc;

use kelp_core::{CellFlags, RenderSnapshot, Row};

use crate::pane::{Pane, SharedCore};

/// 活动 pane 的文字来源。主线程上用，`paint` 每帧更新指向哪个 pane。
#[derive(Default)]
pub struct ViewText {
    active: RefCell<Option<(Rc<RefCell<RenderSnapshot>>, SharedCore)>>,
}

impl ViewText {
    /// 换成 `pane`（没有活动 pane 时是 None）。
    pub fn show(&self, pane: Option<&Pane>) {
        *self.active.borrow_mut() = pane.map(|p| (p.shared_snapshot(), p.core().clone()));
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn visible(&self) -> String {
        let active = self.active.borrow();
        // 正在画（快照借出去了）时问不到，给空串；AppKit 不会在我们画的时候回调，这里只是兜底。
        active
            .as_ref()
            .and_then(|(snap, _)| snap.try_borrow().ok().map(|snap| visible_text(&snap)))
            .unwrap_or_default()
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn selection(&self) -> Option<String> {
        let active = self.active.borrow();
        let (_, core) = active.as_ref()?;
        core.lock().selection_text().filter(|text| !text.is_empty())
    }

    /// 有没有选区，不拼选区文本（AppKit 判断 Services 能不能用时可能频繁地问）。只选中了空白
    /// 时这里是 true、[`selection`](Self::selection) 是 None：Services 菜单亮着，选了也没有
    /// 文字可发。为了便宜，接受这一点不一致。
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn has_selection(&self) -> bool {
        let active = self.active.borrow();
        active
            .as_ref()
            .is_some_and(|(_, core)| core.lock().has_selection())
    }
}

#[cfg(target_os = "macos")]
impl kelp_platform::ViewContent for ViewText {
    fn visible_text(&self) -> String {
        self.visible()
    }

    fn selection_text(&self) -> Option<String> {
        self.selection()
    }

    fn has_selection(&self) -> bool {
        ViewText::has_selection(self)
    }
}

/// 快照里的可见文本，按行用 `\n` 连接，去掉行尾空白。宽字符的占位格、kitty 图片占位格不出字；
/// 多码点的 cluster 整个输出。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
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
    use kelp_core::{Cell, CellExtra};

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

    #[test]
    fn nothing_to_show_without_a_pane() {
        let text = ViewText::default();
        assert_eq!(text.visible(), "");
        assert_eq!(text.selection(), None);
        assert!(!text.has_selection());
    }
}
