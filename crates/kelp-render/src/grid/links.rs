//! 从普通文字里认出来的网址和路径（`docs/design/url-detect.md` §3）：认是 app 的事，这里只按
//! app 给的列区间改颜色、画悬停的下划线。

use super::PaneView;

/// 认出来的一个链接在视口某一行里的一段：列 `start_col..=end_col`（宽字符的两格都算）。跨行的链接
/// 每行一段，几段共用一个 `id`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UrlSpan {
    pub row: u16,
    pub start_col: u16,
    pub end_col: u16,
    pub id: u32,
}

/// 画进一行实例里的一段：(首列, 末列, id)
pub(super) type RowLink = (u16, u16, u32);

impl PaneView {
    /// 设整份认出来的链接，按行、行里按列排好，同一行的段不重叠。`generation` 和上次一样时什么都不做：
    /// app 只在认出来的链接变了时加一，平常的帧不用比。超出网格的行不画。
    ///
    /// 行号是这一帧快照里的：快照报了滚动时，app 那边的结果已经跟着转过。下一次 `update` 先吸收
    /// 滚动，再逐行和上次画的比，只重建列区间变了的行。
    pub fn set_url_spans(&mut self, generation: u64, spans: &[UrlSpan]) {
        if Some(generation) == self.url_generation {
            return;
        }
        debug_assert!(spans.is_sorted_by_key(|s| (s.row, s.start_col)));
        self.url_generation = Some(generation);
        self.url_spans.clear();
        self.url_spans.extend_from_slice(spans);
        self.url_changed = true;
    }

    /// 鼠标悬停的认出来的链接（`UrlSpan::id`）。它的每一段画下划线，下一帧只重建新旧两个链接所在的行
    pub fn set_hovered_url(&mut self, id: Option<u32>) {
        self.hovered_url = id;
    }

    /// 最近一次 [`PaneView::set_url_spans`] 给的那份。
    pub fn url_spans(&self) -> &[UrlSpan] {
        &self.url_spans
    }

    /// 最近一次 [`PaneView::set_hovered_url`] 给的 id。
    pub fn hovered_url(&self) -> Option<u32> {
        self.hovered_url
    }

    /// `update` 里、吸收完滚动以后调：把 app 新给的一份分到各行，和上次画的不一样的行标脏；悬停变了
    /// 的话，新旧两个 id 所在的行标脏
    pub(super) fn absorb_links(&mut self) {
        let hovered = self.hovered_url_drawn;
        if std::mem::take(&mut self.url_changed) {
            let spans = std::mem::take(&mut self.url_spans);
            let mut i = 0;
            for r in 0..self.rows {
                while i < spans.len() && (spans[i].row as usize) < r {
                    i += 1;
                }
                let from = i;
                while i < spans.len() && spans[i].row as usize == r {
                    i += 1;
                }
                let new = &spans[from..i];
                let old = &mut self.url_rows[r];
                // 颜色只看列区间；下划线还要看是不是正悬停着的那个
                let same = old.len() == new.len()
                    && old.iter().zip(new).all(|(o, n)| {
                        (o.0, o.1) == (n.start_col, n.end_col)
                            && (Some(o.2) == hovered) == (Some(n.id) == hovered)
                    });
                if !same {
                    self.dirty[r] = true;
                }
                old.clear();
                old.extend(new.iter().map(|s| (s.start_col, s.end_col, s.id)));
            }
            self.url_spans = spans;
        }
        if self.hovered_url != hovered {
            let ids = [self.hovered_url, hovered];
            for (d, row) in self.dirty.iter_mut().zip(&self.url_rows) {
                if row.iter().any(|l| ids.contains(&Some(l.2))) {
                    *d = true;
                }
            }
            self.hovered_url_drawn = self.hovered_url;
        }
    }
}
