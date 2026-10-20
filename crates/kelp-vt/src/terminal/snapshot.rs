//! 写 `RenderSnapshot`（约定见 kelp_core::snapshot 的模块文档）。
//!
//! 持锁时只做这一件事：把变过的行拷进快照。行的"变过"记在行元数据的 DIRTY 位上，
//! 行在页内交换、整屏滚动时 DIRTY 位跟着行走，所以不用另外换算坐标。

use std::num::NonZeroU32;

use kelp_core::{
    Cell as SnapCell, CellExtra, CellFlags, Color, CursorSnapshot, HitInfo, Hyperlink, HyperlinkId,
    RenderSnapshot, Row as SnapRow, RowFlags as SnapRowFlags, Screen as SnapScreen, SemanticZone,
    ViewPoint, Viewport,
};

use super::Terminal;
use crate::modes::Mode;
use crate::storage::{ContentTag, Page, Row, RowFlags, Semantic, Wide};

impl Terminal {
    pub(super) fn write_snapshot(&mut self, snap: &mut RenderSnapshot) {
        let (cols, rows) = (self.st.cols, self.st.rows);
        let fresh =
            snap.source != (self.id, self.seq) || snap.cols != cols || snap.rows_count != rows;
        // DEC 2026 同步更新期间一律不写，即使是整份写入的新快照：写进去的会是一帧画了一半的画面。
        // 渲染端先用手里的旧内容（新快照则什么都不画），等 ESU 或超时之后再整份写入。
        if self.st.sync_active() {
            snap.sync_held = true;
            return;
        }
        snap.sync_held = false;
        self.seq += 1;
        snap.source = (self.id, self.seq);

        // scrollback 被修剪到 offset 以下时，视口实际停在最顶上。
        let offset = self.st.viewport_offset.min(self.history());
        self.st.viewport_offset = offset;
        let full = fresh || self.st.full_damage || offset > 0;
        if full {
            snap.reset(cols, rows);
        } else {
            let scrolled = self.st.screen().scrolled;
            if scrolled != 0 {
                snap.scroll_rows(scrolled);
            }
        }
        let rewrite_all = snap.damage.full;
        let screen = self.st.screen_mut();
        screen.scrolled = 0;

        if offset == 0 {
            let base = screen.pages.active_base();
            let tail = screen.pages.tail_mut();
            for y in 0..rows as usize {
                let row = tail.rows[base + y];
                if rewrite_all || row.flags.contains(RowFlags::DIRTY) {
                    write_row(tail, &row, &mut snap.rows[y]);
                    snap.damage.mark_row(y);
                    tail.rows[base + y].flags.remove(RowFlags::DIRTY);
                }
            }
        } else {
            // 回看历史：整份重写（M2 再做增量）。
            let total = screen.pages.history() + rows as usize;
            let start = total - rows as usize - offset.min(screen.pages.history());
            for (y, (page, row)) in screen
                .pages
                .rows_from(start)
                .take(rows as usize)
                .enumerate()
            {
                write_row(page, row, &mut snap.rows[y]);
            }
        }
        self.st.full_damage = false;

        self.write_meta(snap);
    }
}

impl Terminal {
    /// 视口坐标上的超链接和语义区。
    pub(super) fn hit(&self, point: ViewPoint) -> HitInfo {
        let screen = self.st.screen();
        let history = screen.pages.history();
        let offset = self.st.viewport_offset.min(history);
        let Some((page, row)) = screen
            .pages
            .rows_from(history - offset + point.row as usize)
            .next()
        else {
            return HitInfo::default();
        };
        let col = point.col as usize;
        if col >= page.cols() as usize {
            return HitInfo::default();
        }
        let cell = page.cells(row)[col];
        let hyperlink = if cell.has_link() {
            page.link(row, col).and_then(|id| {
                Some(Hyperlink {
                    id: HyperlinkId(NonZeroU32::new(id)?),
                    uri: self.st.links.uri(id)?,
                })
            })
        } else {
            None
        };
        let zone = self.st.semantic_seen.then(|| match cell.semantic() {
            Semantic::Prompt => SemanticZone::Prompt,
            Semantic::Input => SemanticZone::Input,
            Semantic::Output => SemanticZone::Output,
        });
        HitInfo { hyperlink, zone }
    }

    /// 不看 damage、不改任何状态，整份写一份快照。给测试和诊断用：增量快照必须和它一致。
    pub fn snapshot_full(&self, snap: &mut RenderSnapshot) {
        let (cols, rows) = (self.st.cols, self.st.rows);
        snap.reset(cols, rows);
        let screen = self.st.screen();
        let history = screen.pages.history();
        let offset = self.st.viewport_offset.min(history);
        let start = history - offset;
        for (y, (page, row)) in screen
            .pages
            .rows_from(start)
            .take(rows as usize)
            .enumerate()
        {
            write_row(page, row, &mut snap.rows[y]);
        }
        snap.sync_held = false;
        self.write_meta(snap);
    }

    fn write_meta(&self, snap: &mut RenderSnapshot) {
        let offset = self.st.viewport_offset.min(self.history());
        let st = &self.st;
        let c = st.screen().cursor;
        let visible_row = c.y as usize + offset;
        let wide = {
            let screen = st.screen();
            let tail = screen.pages.tail();
            let row = tail.rows[screen.row_index(c.y)];
            tail.cells(&row)[c.x as usize].wide() == Wide::Wide
        };
        snap.cursor = CursorSnapshot {
            point: ViewPoint {
                row: visible_row.min(u16::MAX as usize) as u16,
                col: c.x,
            },
            shape: st.cursor_shape,
            blinking: st.cursor_blink,
            visible: st.modes.get(Mode::CursorVisible) && visible_row < st.rows as usize,
            wide,
        };
        snap.selection = self.selection_span();
        if snap.palette != st.palette {
            snap.palette = st.palette.clone();
        }
        snap.reverse_video = st.modes.get(Mode::ReverseVideo);
        snap.screen = if st.alt_active {
            SnapScreen::Alternate
        } else {
            SnapScreen::Primary
        };
        snap.viewport = Viewport {
            display_offset: offset,
            history: if st.alt_active {
                0
            } else {
                st.primary.pages.history()
            },
        };
    }
}

/// 把存储里的一行转成快照里的一行。
fn write_row(page: &Page, row: &Row, out: &mut SnapRow) {
    let cols = page.cols() as usize;
    out.reset(cols);
    out.flags = if row.flags.contains(RowFlags::WRAPPED) {
        SnapRowFlags::WRAPPED
    } else {
        SnapRowFlags::empty()
    };
    if row.flags.contains(RowFlags::PROMPT) {
        out.flags.insert(SnapRowFlags::PROMPT);
    }
    let cells = page.cells(row);
    let mut cluster = String::new();
    for (col, &cell) in cells[..row.len().min(cols)].iter().enumerate() {
        if cell.is_blank() {
            continue;
        }
        let style = page.styles.get(cell.style());
        let mut flags = style.flags;
        match cell.wide() {
            Wide::Narrow => {}
            Wide::Wide => flags.insert(CellFlags::WIDE),
            Wide::SpacerTail => flags.insert(CellFlags::WIDE_SPACER),
            Wide::SpacerHead => flags.insert(CellFlags::LEADING_WIDE_SPACER),
        }
        let (ch, bg) = match cell.tag() {
            ContentTag::BgPalette | ContentTag::BgRgb => {
                (' ', cell.bg_color().unwrap_or(Color::DEFAULT))
            }
            _ => (cell.codepoint().unwrap_or(' '), style.bg),
        };
        out.cells[col] = SnapCell {
            ch,
            fg: style.fg,
            bg,
            flags,
            extra: 0,
        };
        let grapheme = if cell.tag() == ContentTag::Grapheme {
            page.grapheme_extra(row, col).map(|extra| {
                cluster.clear();
                cluster.push(ch);
                cluster.push_str(extra);
                out.push_text(&cluster)
            })
        } else {
            None
        };
        let hyperlink = if cell.has_link() {
            page.link(row, col)
                .and_then(NonZeroU32::new)
                .map(HyperlinkId)
        } else {
            None
        };
        if grapheme.is_some() || hyperlink.is_some() || !style.underline_color.is_default() {
            out.push_extra(
                col,
                CellExtra {
                    grapheme,
                    underline_color: style.underline_color,
                    hyperlink,
                },
            );
        }
    }
}
