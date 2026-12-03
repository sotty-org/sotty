//! 写 `RenderSnapshot`（约定见 sotty_core::snapshot 的模块文档）。
//!
//! 持锁时只做这一件事：把变过的行拷进快照。行的"变过"记在行元数据的 DIRTY 位上，
//! 行在页内交换、整屏滚动时 DIRTY 位跟着行走，所以不用另外换算坐标。

use std::num::NonZeroU32;
use std::ops::ControlFlow;

use sotty_core::{
    Cell as SnapCell, CellExtra, CellFlags, Color, CursorSnapshot, HitInfo, Hyperlink, HyperlinkId,
    ImagePlacement, RenderSnapshot, Row as SnapRow, RowFlags as SnapRowFlags, Screen as SnapScreen,
    SemanticZone, ViewPoint, Viewport,
};

use super::Terminal;
use crate::graphics::placeholder::{self, PLACEHOLDER};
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

        let offset = self.st.viewport_offset();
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
            // 回看历史：整份重写（M2 再做增量）。视口里压着的页先解开：回看时一般要连着画好几帧。
            let total = screen.pages.history() + rows as usize;
            let start = total - rows as usize - offset.min(screen.pages.history());
            screen.pages.unpack(start..start + rows as usize);
            for (y, (page, row)) in screen
                .pages
                .resident()
                .rows_from(start)
                .take(rows as usize)
                .enumerate()
            {
                write_row(page, row, &mut snap.rows[y]);
            }
        }
        self.st.full_damage = false;

        // 图片摆放：整份算一遍，和上次不同才重写（比较 Arc 只比指针，很便宜）。
        let pages = &self.st.screen().pages;
        let (scrollback, first) = (pages.keeps_history(), pages.first_stable());
        let alt = self.st.alt_active;
        let cell_px = self.st.cell_px;
        self.st.graphics.prune(alt, scrollback, first, cell_px);
        debug_assert!(
            !scrollback || !self.st.graphics.anchored_before(alt, first),
            "prune 之后还有锚点早于第 {first} 行的摆放"
        );
        let images = self.images();
        if snap.images != images {
            snap.images = images;
            snap.damage.images = true;
        }

        self.write_meta(snap);
    }
}

impl Terminal {
    /// 见 `TerminalCore::rows_below_viewport`。压着的页解进临时页读，不改页的状态。
    pub(super) fn write_rows_below_viewport(&self, max: usize, out: &mut Vec<SnapRow>) {
        let st = &self.st;
        // alt 屏没有历史，`viewport_offset` 是 0
        let n = st.viewport_offset().min(max);
        out.resize_with(n, SnapRow::default);
        if n == 0 {
            return;
        }
        // 视口下面正好有 offset 行，读得满 n 行
        let screen = st.screen();
        let start = screen.pages.history() - st.viewport_offset() + st.rows as usize;
        let mut y = 0;
        screen.pages.scan_rows(start, |page, row| {
            write_row(page, row, &mut out[y]);
            y += 1;
            if y == n {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        debug_assert_eq!(y, n);
    }

    /// 视口坐标上的超链接和语义区。
    pub(super) fn hit(&self, point: ViewPoint) -> HitInfo {
        let screen = self.st.screen();
        let history = screen.pages.history();
        let offset = self.st.viewport_offset();
        let col = point.col as usize;
        let mut found = None;
        screen
            .pages
            .scan_rows(history - offset + point.row as usize, |page, row| {
                if col < page.cols() as usize {
                    let cell = page.cells(row)[col];
                    found = Some((cell, cell.has_link().then(|| page.link(row, col)).flatten()));
                }
                ControlFlow::Break(())
            });
        let Some((cell, link)) = found else {
            return HitInfo::default();
        };
        let hyperlink = link.and_then(|id| {
            Some(Hyperlink {
                id: HyperlinkId(NonZeroU32::new(id)?),
                uri: self.st.links.uri(id)?,
            })
        });
        let zone = self.st.semantic_seen.then(|| match cell.semantic() {
            Semantic::Prompt => SemanticZone::Prompt,
            Semantic::Input => SemanticZone::Input,
            Semantic::Output => SemanticZone::Output,
        });
        HitInfo { hyperlink, zone }
    }

    /// 不看 damage、不改任何状态，整份写一份快照。给测试和诊断用：增量快照必须和它一致。
    pub fn snapshot_full(&self, snap: &mut RenderSnapshot) {
        self.snapshot_from(self.viewport_top(), snap);
    }

    /// 同 [`Terminal::snapshot_full`]，但行从整个屏幕（scrollback 加活动区）的第 `start` 行起，不管
    /// 视口在哪。差分测试读 scrollback 用，读的时候不用滚动视口。
    #[doc(hidden)]
    pub fn snapshot_from(&self, start: usize, snap: &mut RenderSnapshot) {
        let (cols, rows) = (self.st.cols, self.st.rows);
        snap.reset(cols, rows);
        let screen = self.st.screen();
        let mut y = 0;
        // 压着的页解进临时页读，不改页的状态：这个快照只给测试和诊断用。
        screen.pages.scan_rows(start, |page, row| {
            if y == rows as usize {
                return ControlFlow::Break(());
            }
            write_row(page, row, &mut snap.rows[y]);
            y += 1;
            ControlFlow::Continue(())
        });
        snap.sync_held = false;
        snap.images = self.images();
        self.write_meta(snap);
    }

    /// 视口里的全部图片摆放：直接摆放加 Unicode placeholder，按 (layer, z) 排好序。
    fn images(&self) -> Vec<ImagePlacement> {
        self.images_for(self.viewport_top(), self.st.rows)
    }

    pub(super) fn images_for(&self, start: usize, rows: u16) -> Vec<ImagePlacement> {
        let st = &self.st;
        let screen = st.screen();
        let pages = &screen.pages;
        let top = pages.first_stable() + start as u64;
        let mut out = Vec::new();
        // 锚点所在的行已经被修剪掉的不画。增量快照刚 prune 过，snapshot_full 没有，两边都靠
        // visible 按 first_kept 过滤才一致。
        if st.graphics.has_placements() {
            st.graphics.visible(
                st.alt_active,
                top,
                pages.first_kept(),
                rows,
                st.cell_px,
                &mut out,
            );
        }
        // 只有带 placeholder 的行要读格子，先看行标志，压着的页没有这种行就不解。
        let marked = pages
            .rows_meta_from(start)
            .take(rows as usize)
            .any(|row| row.flags.contains(RowFlags::PLACEHOLDER));
        if marked {
            let mut y = 0;
            pages.scan_rows(start, |page, row| {
                if y == rows as i32 {
                    return ControlFlow::Break(());
                }
                if row.flags.contains(RowFlags::PLACEHOLDER) {
                    self.placeholder_row(page, row, y, &mut out);
                }
                y += 1;
                ControlFlow::Continue(())
            });
        }
        out.sort_by_key(|p| (p.layer, p.z));
        out
    }

    /// 一行里的 placeholder：同一张图、列号连续的格子合成一段，每段换算成一个摆放。
    fn placeholder_row(&self, page: &Page, row: &Row, y: i32, out: &mut Vec<ImagePlacement>) {
        let st = &self.st;
        // (第一格解出来的信息, 起始列, 格数)
        let mut run: Option<(placeholder::Cell, usize, u32)> = None;
        let mut prev: Option<placeholder::Cell> = None;
        let flush = |run: Option<(placeholder::Cell, usize, u32)>,
                     out: &mut Vec<ImagePlacement>| {
            let Some((first, x, n)) = run else { return };
            let Some((image, gc, gr, z)) =
                st.graphics
                    .virtual_placement(first.image_id, first.placement_id, st.cell_px)
            else {
                return;
            };
            let r = placeholder::Run {
                view_row: y,
                view_col: x as i32,
                grid_row: first.row,
                grid_col: first.col,
                n,
            };
            out.extend(placeholder::placement(&image, (gc, gr), z, &r, st.cell_px));
        };
        let cells = page.cells(row);
        for (x, &cell) in cells.iter().enumerate().take(row.len()) {
            if cell.codepoint() != Some(PLACEHOLDER) {
                flush(run.take(), out);
                prev = None;
                continue;
            }
            let style = page.styles.get(cell.style());
            let extra = page.grapheme_extra(row, x).unwrap_or("");
            let Some(d) = placeholder::decode(style.fg, style.underline_color, extra, prev) else {
                flush(run.take(), out);
                prev = None;
                continue;
            };
            run = match run {
                Some((first, start, n))
                    if first.image_id == d.image_id
                        && first.placement_id == d.placement_id
                        && first.row == d.row
                        && first.col + n == d.col =>
                {
                    Some((first, start, n + 1))
                }
                other => {
                    flush(other, out);
                    Some((d, x, 1))
                }
            };
            prev = Some(d);
        }
        flush(run, out);
    }

    fn write_meta(&self, snap: &mut RenderSnapshot) {
        self.write_view_meta(snap, self.viewport_top(), self.st.rows);
        snap.selection = self.selection_span();
    }

    pub(super) fn write_view_meta(&self, snap: &mut RenderSnapshot, start: usize, rows: u16) {
        let st = &self.st;
        let c = st.screen().cursor;
        let pages = &st.screen().pages;
        let visible_row = (pages.history() + c.y as usize).checked_sub(start);
        let wide = {
            let screen = st.screen();
            let tail = screen.pages.tail();
            let row = tail.rows[screen.row_index(c.y)];
            tail.cells(&row)[c.x as usize].wide() == Wide::Wide
        };
        snap.cursor = CursorSnapshot {
            point: ViewPoint {
                row: visible_row.unwrap_or(0).min(u16::MAX as usize) as u16,
                col: c.x,
            },
            shape: st.cursor_shape.unwrap_or(st.default_cursor_shape),
            blinking: st.cursor_blink,
            visible: st.modes.get(Mode::CursorVisible)
                && visible_row.is_some_and(|y| y < rows as usize),
            wide,
        };
        snap.selection = None;
        if snap.palette != st.palette {
            snap.palette = st.palette.clone();
        }
        snap.reverse_video = st.modes.get(Mode::ReverseVideo);
        snap.screen = if st.alt_active {
            SnapScreen::Alternate
        } else {
            SnapScreen::Primary
        };
        let history = pages.history() + (st.rows - rows) as usize;
        snap.viewport = Viewport {
            display_offset: history - start,
            history,
            top: pages.first_stable() + start as u64,
        };
    }
}

/// 把存储里的一行转成快照里的一行。
pub(super) fn write_row(page: &Page, row: &Row, out: &mut SnapRow) {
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
        if cell.codepoint() == Some(PLACEHOLDER) {
            flags.insert(CellFlags::IMAGE_PLACEHOLDER);
        }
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
