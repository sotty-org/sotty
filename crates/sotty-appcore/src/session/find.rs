//! 查找栏（S1）的接线。命令和 sotty.h 的 `sotty_window_find_*` 改窗口的 [`FindState`]，后台扫描的
//! 结果经主线程队列回来（[`MainMsg::Find`]）；每轮 tick 同步一次：被查的 pane、查找栏的区域、进度
//! （[`Session::sync_find`]）。效果的约定见 sotty.h 的 `SOTTY_EFFECT_FIND_*`。
//!
//! 查的是活动 tab 的焦点 pane（放大着就是放大的那个）。它变了就用同一个查询串在新的上面重查；
//! 新的不支持搜索时收起查找栏，查询串留着。

use log::debug;
use sotty_core::{SearchMatch, SelectOp, ViewportScroll};
use sotty_render::ui::Rect;

use super::{MainMsg, PaneGeom, Session};
use crate::commands::Action;
use crate::find::{Job, Reply};
use crate::host::WindowEffect;
use crate::pane::Pane;
use crate::pane_tree::PaneId;
use crate::window::WindowId;

/// pane 顶边的控件显示着时（两个以上 pane，或者放大着），查找栏的区域顶边让出控件的命中区。
const HANDLE_INSET: f32 = 24.0;

impl Session {
    /// 查找的四个菜单命令（⌘F、⌘G、⇧⌘G、⌘E）。
    pub(super) fn find_command(&mut self, win: WindowId, action: Action) {
        match action {
            Action::Find => self.open_find(win, None),
            Action::FindNext | Action::FindPrevious => {
                let backward = action == Action::FindPrevious;
                let Some((open, empty)) = self
                    .windows
                    .get(win)
                    .map(|ws| (ws.find.open, ws.find.query.is_empty()))
                else {
                    return;
                };
                if open {
                    self.find_step(win, backward);
                } else if empty {
                    self.open_find(win, None);
                } else {
                    self.open_find(win, Some(backward));
                }
            }
            Action::UseSelectionForFind => self.use_selection_for_find(win),
            other => debug!("{other:?} is not a find command"),
        }
    }

    /// 打开查找栏，或者重新聚焦开着的查找栏（再发一次 FIND_SHOW，全选输入框，不重扫）。关着时用
    /// 记着的查询串打开并马上整个重扫（关着的时候内容可能变了）；`step` 是关着时按了 ⌘G（false）、
    /// ⇧⌘G（true）：扫完以后从收起时的位置跳一步。活动 pane 不支持搜索时什么也不做。
    fn open_find(&mut self, win: WindowId, step: Option<bool>) {
        let Some(pane) = self.searchable_pane(win) else {
            return;
        };
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        self.effects.push_window(
            win,
            WindowEffect::FindShow {
                query: ws.find.query.clone(),
                case_sensitive: ws.find.case_sensitive,
                focus: true,
            },
        );
        if ws.find.open {
            return;
        }
        ws.find.open = true;
        // Swift 收起时清掉了显示：打开以后一定报一次进度，区域也重新报。
        ws.find.resend_status();
        ws.find_frame = None;
        if let Some(backward) = step {
            ws.find.defer_step(backward);
        }
        self.retarget_find(win, pane);
        // 不管从哪条路打开（菜单、快捷键、sotty_window_command），区域和进度都紧跟着 FIND_SHOW 发，
        // 不等下一轮 tick（sotty.h 的 FIND_SHOW）。
        self.sync_find(win);
    }

    /// 选区的第一行（到第一个换行为止）设成查询串，空的不要。查找栏开着时换掉输入框的文字（不抢
    /// 焦点）并重扫；关着时只记下，下次打开时用。
    fn use_selection_for_find(&mut self, win: WindowId) {
        let Some(text) = self
            .active_pane(win)
            .and_then(|p| p.core().lock().selection_text())
        else {
            return;
        };
        let line = text.split('\n').next().unwrap_or_default();
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            return;
        }
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let case_sensitive = ws.find.case_sensitive;
        if !ws.find.set_query(line, case_sensitive) || !ws.find.open {
            return;
        }
        self.effects.push_window(
            win,
            WindowEffect::FindShow {
                query: line.to_owned(),
                case_sensitive,
                focus: false,
            },
        );
        self.start_find_scan(win, true);
        self.redraw(win);
    }

    /// 输入框的文字或大小写开关变了（`sotty_window_find_query`）。查找栏没开时丢掉。只交给后台去扫，
    /// 进度在之后的 tick 里报。
    pub fn find_query(&mut self, win: WindowId, text: &str, case_sensitive: bool) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if !ws.find.open {
            debug!("find query for a closed find bar; dropped");
            return;
        }
        if ws.find.set_query(text, case_sensitive) {
            self.start_find_scan(win, true);
            self.redraw(win);
        }
    }

    /// 上一个（`backward`）、下一个，到头循环，滚到新的当前项。没有匹配也算跳了一步：进度照样
    /// 报一次，带 STEPPED。
    pub fn find_step(&mut self, win: WindowId, backward: bool) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if !ws.find.open {
            return;
        }
        if ws.find.step(backward).is_some() {
            self.reveal_find_match(win);
        }
        self.redraw(win);
    }

    /// 查找栏里的 Esc、关闭按钮（`sotty_window_find_close`）：收起高亮，当前项设成选区，发
    /// FIND_HIDE。
    pub fn find_close(&mut self, win: WindowId) {
        self.close_find(win, true);
    }

    /// 查找栏现在实际占的矩形（逻辑 pt，view 左上角原点），None 是不挡。跳到匹配时让当前项避开它。
    pub fn find_bar_rect(&mut self, win: WindowId, rect: Option<Rect>) {
        if let Some(ws) = self.windows.get_mut(win)
            && ws.find.open
        {
            ws.find_bar = rect;
        }
    }

    /// 后台任务交回来的一条。定下了当前项（新查询、关着时的 ⌘G）就滚过去。攒着的新输出在下一次
    /// [`Session::sync_find`] 里重扫。
    pub(super) fn find_reply(&mut self, win: WindowId, job: u64, reply: Reply) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if ws.find.reply(job, reply).reveal {
            self.reveal_find_match(win);
        }
        self.redraw(win);
    }

    /// `pane` 有新输出（`Wakeup`）：在查它的窗口记下，下一次同步时增量重扫。任务在飞时攒着，扫完
    /// 再起，所以一直有输出时每次唤醒最多重扫一次。
    pub(super) fn find_output(&mut self, pane: PaneId) {
        for ws in self.windows.iter_mut() {
            if ws.find.pane == Some(pane) {
                ws.find.output();
            }
        }
    }

    /// 每轮 tick 一次（网格大小定下来以后）：活动 pane 变了就在新的上面重查，网格大小变了就整个
    /// 重扫，攒着新输出就增量重扫；区域变了报 FIND_FRAME；进度变了报 FIND_STATUS。查找栏关着时
    /// 什么也不做。
    pub(super) fn sync_find(&mut self, win: WindowId) {
        if !self.windows.get(win).is_some_and(|ws| ws.find.open) {
            return;
        }
        let Some(pane) = self.searchable_pane(win) else {
            // 新的活动 pane 不支持搜索（或者没有 tab 了）：收起，查询串留着，回来时不自动打开。
            self.close_find(win, false);
            return;
        };
        let size = self.panes.get(pane).map(Pane::size);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if ws.find.pane != Some(pane) || ws.find_grid != size {
            self.retarget_find(win, pane);
        } else if ws.find.needs_rescan() {
            self.start_find_scan(win, false);
        }
        let frame = self.find_frame(win, pane);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if let Some(rect) = frame.filter(|&r| Some(r) != ws.find_frame) {
            ws.find_frame = Some(rect);
            self.effects.push_window(win, WindowEffect::FindFrame(rect));
        }
        if let Some(status) = ws.find.take_status() {
            self.effects
                .push_window(win, WindowEffect::FindStatus(status));
        }
    }

    /// 查 `pane`（新打开、换了被查的 pane、它的网格大小变了）：旧的位置全部作废，整个重扫。
    fn retarget_find(&mut self, win: WindowId, pane: PaneId) {
        let size = self.panes.get(pane).map(Pane::size);
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        ws.find.pane = Some(pane);
        ws.find_grid = size;
        self.start_find_scan(win, true);
        self.redraw(win);
    }

    /// 活动 pane，支持搜索时。
    fn searchable_pane(&self, win: WindowId) -> Option<PaneId> {
        self.active_pane_id(win)
            .filter(|&id| self.panes.get(id).is_some_and(Pane::searchable))
    }

    /// 在被查的 pane 上起一次扫描（`full`：丢掉所有匹配从视口最后一行起整个重扫；否则从上次的
    /// `live_from` 增量重扫）。没有可扫的查询串（空的、太长的）时停掉任务、清掉匹配。
    fn start_find_scan(&mut self, win: WindowId, full: bool) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let Some(pane) = ws.find.pane.and_then(|id| self.panes.get(id)) else {
            return;
        };
        if !ws.find.wants_scan() {
            ws.find.cancel();
            ws.find.clear_matches();
            return;
        }
        // 上次画出来的视口：用户看到的那一屏。
        let rows = u64::from(pane.size().rows.max(1));
        let bottom = pane.snapshot().viewport.top + rows - 1;
        let (id, latest, scan, limit, kept) = ws.find.begin(full, bottom);
        let job = Job {
            id,
            latest,
            core: pane.core().clone(),
            text: ws.find.query.clone(),
            case_sensitive: ws.find.case_sensitive,
            scan,
            limit,
            kept,
        };
        let tx = self.main_tx.clone();
        self.find_worker.start(job, move |job, reply| {
            tx.send(MainMsg::Find { win, job, reply });
        });
    }

    /// 收起查找栏：停掉扫描、收起高亮，发 FIND_HIDE。`select`：当前项设成选区（Esc、关闭按钮）；
    /// 查询串只含空白时不设，原来的选区留着（`selection_text` 去掉末尾空白，复制出来是空的）。
    fn close_find(&mut self, win: WindowId, select: bool) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        if !ws.find.open {
            return;
        }
        let pane = ws.find.pane;
        let blank = ws.find.query.chars().all(char::is_whitespace);
        let current = ws.find.close();
        ws.find_bar = None;
        ws.find_frame = None;
        self.effects.push_window(win, WindowEffect::FindHide);
        if select
            && !blank
            && let Some((m, layout)) = current
            && let Some(p) = pane.and_then(|id| self.panes.get(id))
        {
            p.core().lock().select(SelectOp::Span {
                start: m.start,
                end: m.end,
                layout,
            });
        }
        self.redraw(win);
    }

    /// 查找栏可以放的区域：被查 pane 的矩形，顶边控件显示着时往下让出它的命中区。
    fn find_frame(&self, win: WindowId, pane: PaneId) -> Option<Rect> {
        let layout = self.active_layout(win);
        let rect = layout.rect_of(pane)?;
        let inset = if layout.panes.len() > 1 || self.active_zoomed(win) {
            HANDLE_INSET.min(rect.h)
        } else {
            0.0
        };
        Some(Rect::new(rect.x, rect.y + inset, rect.w, rect.h - inset))
    }

    /// 滚到当前项：先 `Reveal`；当前项有格子落在查找栏下面时，再往回看几行，让它落到查找栏下面
    /// 第一行。历史不够时内核滚到顶为止，alt screen 上盖住就盖住。
    fn reveal_find_match(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let (Some(id), Some(m)) = (ws.find.pane, ws.find.current()) else {
            return;
        };
        let bar = ws.find_bar;
        let geom = self.pane_geom(win, id);
        let scale = self.windows.view(win).map_or(1.0, |v| v.scale);
        let Some(pane) = self.panes.get_mut(id) else {
            return;
        };
        pane.core()
            .lock()
            .scroll_viewport(ViewportScroll::Reveal(m.start.row));
        if let (Some(bar), Some(geom)) = (bar, geom) {
            let top = pane.refresh_snapshot().viewport.top;
            if let Some(n) = lines_under_bar(m, top, &geom, bar, scale) {
                pane.core().lock().scroll_viewport(ViewportScroll::Lines(n));
            }
        }
        self.redraw(win);
    }
}

/// 视口第一行是 `top` 时，匹配 `m` 有格子落在查找栏 `bar`（逻辑 pt）下面的话，要往回看几行才能让
/// 它落到查找栏下面第一行；没盖住时为 None。`geom` 是 pane 的网格（物理像素）。
fn lines_under_bar(
    m: SearchMatch,
    top: u64,
    geom: &PaneGeom,
    bar: Rect,
    scale: f64,
) -> Option<i32> {
    let (cw, ch) = (f64::from(geom.cell.0), f64::from(geom.cell.1));
    if ch <= 0.0 || m.start.row < top {
        return None;
    }
    let (ox, oy) = (f64::from(geom.origin.0), f64::from(geom.origin.1));
    let left = f64::from(bar.x) * scale;
    let right = f64::from(bar.x + bar.w) * scale;
    let bar_top = f64::from(bar.y) * scale;
    let bar_bottom = f64::from(bar.y + bar.h) * scale;
    let first = m.start.row - top;
    let last = m.end.row - top;
    let cols = u64::from(geom.grid.cols.max(1));
    let covered = (first..=last).any(|r| {
        let y0 = oy + r as f64 * ch;
        let c0 = if r == first {
            u64::from(m.start.col)
        } else {
            0
        };
        let c1 = if r == last {
            u64::from(m.end.col)
        } else {
            cols - 1
        };
        let x0 = ox + c0 as f64 * cw;
        let x1 = ox + (c1 + 1) as f64 * cw;
        y0 < bar_bottom && y0 + ch > bar_top && x0 < right && x1 > left
    });
    if !covered {
        return None;
    }
    // 查找栏下面第一整行。
    let free = ((bar_bottom - oy) / ch).ceil().max(0.0) as u64;
    let n = free.saturating_sub(first);
    (n > 0).then(|| i32::try_from(n).unwrap_or(i32::MAX))
}

#[cfg(test)]
mod tests {
    use sotty_core::{GridPos, GridSize};

    use super::*;

    /// 格子 10×20 物理像素，网格从 (4, 40) 起，80 列 24 行；scale 2。
    fn geom() -> PaneGeom {
        PaneGeom {
            id: PaneId::from_raw(1),
            rect: Rect::new(0.0, 0.0, 402.0, 260.0),
            origin: (4, 40),
            cell: (10, 20),
            grid: GridSize {
                cols: 80,
                rows: 24,
                cell_width_px: 10,
                cell_height_px: 20,
            },
        }
    }

    fn on(row: u64, col: u16, end_col: u16) -> SearchMatch {
        SearchMatch {
            start: GridPos { row, col },
            end: GridPos { row, col: end_col },
        }
    }

    /// 查找栏在右上角：x 300–400 pt、y 20–50 pt，也就是物理像素 600–800、40–100，盖住视口第 0–2 行
    /// 的第 59 列以后。盖住了就往回看到查找栏下面第一整行（第 3 行）；没盖住、左边的、已经在下面的
    /// 都不动。
    #[test]
    fn a_match_under_the_find_bar_scrolls_to_the_first_row_below_it() {
        let bar = Rect::new(300.0, 20.0, 100.0, 30.0);
        let g = geom();
        let top = 1000;
        assert_eq!(
            lines_under_bar(on(1000, 70, 72), top, &g, bar, 2.0),
            Some(3)
        );
        assert_eq!(
            lines_under_bar(on(1002, 59, 60), top, &g, bar, 2.0),
            Some(1)
        );
        assert_eq!(
            lines_under_bar(on(1000, 0, 5), top, &g, bar, 2.0),
            None,
            "left of it"
        );
        assert_eq!(
            lines_under_bar(on(1003, 70, 72), top, &g, bar, 2.0),
            None,
            "below it"
        );
        // 只差一格：第 58 列的右边是 4 + 59×10 = 594 < 600。
        assert_eq!(lines_under_bar(on(1001, 50, 58), top, &g, bar, 2.0), None);
        // 跨行的匹配：第一行一直到行尾，伸进了查找栏下面，从它那一行算。
        let wrapped = SearchMatch {
            start: GridPos { row: 1001, col: 10 },
            end: GridPos { row: 1002, col: 3 },
        };
        assert_eq!(lines_under_bar(wrapped, top, &g, bar, 2.0), Some(2));
        // 已经滚出视口上面的不管（Reveal 之后不会这样）。
        assert_eq!(lines_under_bar(on(999, 70, 72), top, &g, bar, 2.0), None);
    }
}
