//! 无障碍的查询（`docs/design/macos-accessibility.md` §2）：按范围、按点在活动 pane 的快照和
//! 网格之间换算。文本、光标和选区由 [`ViewText::a11y_view`] 给，不经过 Session。

use super::*;

impl Session {
    /// `[loc, loc + len)` 在视图里的外框，物理像素，原点在视图左上角（网格的 padding、tab 栏都已经
    /// 算在里面）。`stamp` 是 [`ViewText::a11y_view`] 给的。快照换过、范围超出文本、那个 pane 不在
    /// 活动 tab 里（放大时被藏起来）时 None。
    pub fn a11y_range_rect(
        &self,
        win: WindowId,
        stamp: u64,
        loc: usize,
        len: usize,
    ) -> Option<(f64, f64, f64, f64)> {
        let (pane, layout) = self.windows.get(win)?.view_text.a11y_layout(stamp)?;
        let (rows, cols) = layout.cells(loc, len)?;
        let g = self.pane_geom(win, pane)?;
        let (cw, ch) = (f64::from(g.cell.0), f64::from(g.cell.1));
        Some((
            f64::from(g.origin.0) + f64::from(cols.start) * cw,
            f64::from(g.origin.1) + f64::from(rows.start) * ch,
            f64::from(cols.end - cols.start) * cw,
            f64::from(rows.end - rows.start) * ch,
        ))
    }

    /// 视图里一点（物理像素）落在文本的哪个下标上。网格外的点贴到最近的格子。`stamp` 和 None 的
    /// 情况同 [`Session::a11y_range_rect`]。
    pub fn a11y_index_at(&self, win: WindowId, stamp: u64, pos: (f64, f64)) -> Option<usize> {
        let (pane, layout) = self.windows.get(win)?.view_text.a11y_layout(stamp)?;
        let g = self.pane_geom(win, pane)?;
        Some(layout.index_at(cell_clamped(pos, g.origin, g.cell, g.grid).0))
    }
}
