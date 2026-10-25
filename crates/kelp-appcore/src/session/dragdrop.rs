//! 跨窗口的拖放（kelp.h 的"tab 和 pane 的拖放"）：tab 拖出 tab 栏、pane 的抓手按下以后，前端开
//! 系统的拖动会话；Rust 记着拖的是什么、从哪个窗口来，到 [`Session::drag_end`] 为止。拖出去的
//! tab 在源窗口原位收起（只有它一个时画淡），源窗口切到相邻的 tab。经过的窗口问
//! [`Session::drop_hover`] 松手会落在哪：tab 条上让出一格、画虚线框（[`crate::tabdrag::Opening`]），
//! 被拖的东西画成跟着指针的 tab，指针在 tab 栏两端时自动滚动；pane 上画松手后要占的地方
//! （[`crate::drop_zone`]）。松手时 [`Session::drop_perform`] 照着做。

use super::*;
use crate::drop_zone::{self, Zone};

/// 拖的是什么（kelp.h 的 `KELP_DROP_*`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropKind {
    Tab,
    Pane,
}

/// 系统拖动会话里正在拖的东西。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dragged {
    Tab(TabId),
    Pane(PaneId),
}

impl Dragged {
    fn kind(self) -> DropKind {
        match self {
            Dragged::Tab(_) => DropKind::Tab,
            Dragged::Pane(_) => DropKind::Pane,
        }
    }
}

/// 开了系统拖动会话的那次拖动：从哪个窗口拖出来的、拖的是什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SystemDrag {
    pub(super) source: WindowId,
    pub(super) item: Dragged,
    /// 拖出 tab 时源窗口切到了相邻的 tab：结束时 tab 还在源窗口里（取消了，或者放回了自己的
    /// tab 栏）就切回来。
    pub(super) reselect: bool,
    /// 什么时候拖出窗口的（debug 日志记 DRAG_IMAGE 晚了多久）。
    pub(super) started: Instant,
}

/// 拖放经过窗口时画的提示，和指针在哪（逻辑 pt，自动滚动按它算）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct DropHint {
    pub(super) at: (f32, f32),
    pub(super) mark: DropMark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DropMark {
    /// tab 栏上让出的空位，插在看得见的 tab 里的第几个前面（[`crate::tabdrag::Opening::gap`]）。
    Gap(usize),
    /// 分进这个 pane 的一边，或者和它换位置：画出松手后要占的地方。
    Pane(PaneId, Zone),
}

/// 松手会落在哪（[`Session::drop_hover`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropAt {
    /// tab 条上的空位：插到第几格，按挪动之前的完整列表算（[`crate::tabdrag::Opening::index`]）。
    /// 这时前端藏起拖动图像，被拖的东西由 Rust 画成跟着指针的 tab（kelp.h 的
    /// `KELP_DROP_HIDE_IMAGE`）。
    Slot(usize),
    /// 分进这个 pane 的一边，或者和它换位置（[`crate::drop_zone`]）。
    Pane(PaneId, Zone),
}

/// 在 pane 的抓手上按下（kelp.h 的 BEGIN_PANE_DRAG）。拖过 [`crate::tabdrag::THRESHOLD`] 以后由
/// Rust 在窗口里处理：落点和系统拖动一样按 [`Session::drop_at`] 算、画预览，松手时照着做
/// （同一个 tab 里重排，拖到 tab 条上拆成新 tab）；Esc 取消。指针越过 view 的边超过
/// [`crate::tabdrag::TEAR`] 时发 BEGIN_PANE_DRAG，改走系统的拖动会话。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PaneDrag {
    pub(super) pane: PaneId,
    press: (f32, f32),
    pointer: (f32, f32),
    dragging: bool,
    /// 按了 Esc：手势还没结束（鼠标还按着），但已经不算拖动。
    cancelled: bool,
}

impl PaneDrag {
    fn press(pane: PaneId, at: (f32, f32)) -> Self {
        PaneDrag {
            pane,
            press: at,
            pointer: at,
            dragging: false,
            cancelled: false,
        }
    }

    /// 指针移动了。返回这次移动是不是归拖动管：已经在拖、这一下开始拖，或者被 Esc 取消了但鼠标
    /// 还没松开（取消只在拖起来以后才有）。
    fn moved(&mut self, at: (f32, f32)) -> bool {
        self.pointer = at;
        if !self.dragging {
            let (dx, dy) = (at.0 - self.press.0, at.1 - self.press.1);
            self.dragging = dx.hypot(dy) >= crate::tabdrag::THRESHOLD;
        }
        self.dragging
    }

    pub(super) fn dragging(&self) -> bool {
        self.dragging && !self.cancelled
    }

    /// 拖出了窗口：在拖，指针越过 `view`（整个 view，逻辑 pt）的哪条边超过 TEAR。不到 TEAR 的
    /// 过冲还算在窗口里，和拖 tab 一样。
    fn torn(&self, view: Rect) -> bool {
        use crate::tabdrag::TEAR;
        let (x, y) = self.pointer;
        self.dragging()
            && (x < view.x - TEAR
                || x > view.x + view.w + TEAR
                || y < view.y - TEAR
                || y > view.y + view.h + TEAR)
    }
}

/// 正在拖进一个窗口的东西：那个窗口里拖着的 pane（`pane_drag`），或者系统拖动会话拖的。
pub(super) fn dragged_in(
    pane_drag: Option<PaneDrag>,
    system: Option<SystemDrag>,
) -> Option<Dragged> {
    match pane_drag.filter(PaneDrag::dragging) {
        Some(drag) => Some(Dragged::Pane(drag.pane)),
        None => system.map(|d| d.item),
    }
}

impl Session {
    /// 拖动中指针在 `win` 上（`kelp_window_drop_hover`），`pos` 是物理像素。返回松在这里会落在
    /// 哪（[`Session::drop_at`]），None 是不收。窗口正在关、挂着 sheet、`kind` 和正在拖的东西
    /// 对不上时不收。不收时清掉提示。先按时间自动滚动，返回值按滚过以后的位置算。
    pub fn drop_hover(&mut self, win: WindowId, pos: (f64, f64), kind: DropKind) -> Option<DropAt> {
        let drag = self.system_drag.filter(|d| d.item.kind() == kind);
        let accepts = self.is_window(win) && !self.closing(win) && !self.sheet_shown(win);
        let (Some(drag), true) = (drag, accepts) else {
            self.drop_exit(win);
            return None;
        };
        let Some(at) = self.windows.view(win).map(|w| Self::logical(w, pos)) else {
            self.drop_exit(win);
            return None;
        };
        self.hint_drop(win, at, drag.item)
    }

    /// 指针在 `at`（逻辑 pt）：先按时间自动滚动 tab 栏，再按滚过以后的位置算落点，换掉 `win` 的
    /// 提示。落点变了才重画；tab 条上被拖的东西跟着指针画，指针动了就重画。
    fn hint_drop(&mut self, win: WindowId, at: (f32, f32), item: Dragged) -> Option<DropAt> {
        self.sync_tab_scroll(win);
        self.edge_scroll(win, Some(at), Instant::now());
        let target = self.drop_at(win, at, item);
        let ws = self.windows.get_mut(win)?;
        let hint = target.map(|(_, mark)| DropHint { at, mark });
        let follows = matches!(target, Some((DropAt::Slot(_), _)));
        let changed = ws.drop_hint.map(|h| h.mark) != hint.map(|h| h.mark)
            || (follows && ws.drop_hint.map(|h| h.at) != Some(at));
        ws.drop_hint = hint;
        if changed {
            self.redraw(win);
        }
        target.map(|(at, _)| at)
    }

    /// 指针在 `at`（逻辑 pt）时松手会落在哪（kelp.h 的 kelp_window_drop_hover）：
    /// - tab 条上：指针在哪一格就让出哪一格，tab 和 pane 都收。
    /// - 别的地方落在活动 tab 的 pane 上，分隔线、留白、标题栏上取最近的 pane（用户定的 N2）。
    ///   活动 tab 放大着时不收（N1）。
    ///   - tab：按最近的边分（没有中间区）。源窗口只有这一个 tab 时显示的就是它自己，不收。
    ///   - pane：只收同一个 tab 里别的 pane，离边不到 1/3 分到那一边，中间区换位置。别的窗口的
    ///     pane 留给 B2。
    ///
    ///   分完放不下（最小尺寸、层数）的边不算（[`drop_zone::zone`]）。
    fn drop_at(&self, win: WindowId, at: (f32, f32), item: Dragged) -> Option<(DropAt, DropMark)> {
        let ws = self.windows.get(win)?;
        let w = ws.view.as_ref()?;
        // 有空位时的排法：格子数不随空位的位置变（[`crate::tabdrag::gap_at`]）。
        let opening = ws.opening(self.torn_tab(ws), Some(0));
        let slotted = ws.slotted_layout(w, opening);
        if let Some(gap) = crate::tabdrag::gap_at(&slotted, at.0, at.1) {
            return Some((DropAt::Slot(opening.index(gap)), DropMark::Gap(gap)));
        }
        let tab = ws.tabs.active()?;
        let tree = self.panes.tree(tab).filter(|tree| !tree.zoomed())?;
        let p = layout_params(w);
        let mut layout = Layout::default();
        tree.layout(&p, &mut layout);
        let (target, rect) = drop_zone::nearest(&layout, at)?;
        let zone = match item {
            Dragged::Tab(dragged) if dragged != tab => {
                let other = self.panes.tree(dragged)?;
                drop_zone::zone(rect, at, false, |dir| {
                    tree.clone().graft(target, dir, other.clone(), &p).is_ok()
                })
            }
            Dragged::Pane(pane) if pane != target && tree.contains(pane) => {
                drop_zone::zone(rect, at, true, |dir| {
                    tree.clone().move_to(pane, target, dir, &p)
                })
            }
            _ => None,
        }?;
        Some((DropAt::Pane(target, zone), DropMark::Pane(target, zone)))
    }

    /// 拖动会话在 `win` 上松手（`kelp_window_drop_perform`），`pos` 是物理像素：按松手的位置做
    /// [`Session::drop_hover`] 说的那件事，返回收没收。
    /// - tab 条上：tab 挪到那一格（[`Session::tab_move_to_window`]），pane 拆成那一格的新 tab
    ///   （[`Session::pane_move_to_tab`]）；
    /// - tab 落在 pane 上：整棵分屏树分进那一边（[`Session::graft_tab`]）；
    /// - pane 落在 pane 上：分到那一边或者换位置（[`Session::rearrange_pane`]）。
    pub fn drop_perform(&mut self, win: WindowId, pos: (f64, f64), kind: DropKind) -> bool {
        let (Some(target), Some(drag)) = (self.drop_hover(win, pos, kind), self.system_drag) else {
            debug!("{kind:?} dropped on {win:?}, which does not take it there");
            return false;
        };
        self.drop_exit(win);
        self.drop_onto(win, drag.item, target)
    }

    /// 把 `item` 放到 `win` 的 `target` 上（[`Session::drop_perform`]、窗口里拖 pane 松手）。
    fn drop_onto(&mut self, win: WindowId, item: Dragged, target: DropAt) -> bool {
        match (item, target) {
            (Dragged::Tab(tab), DropAt::Slot(index)) => {
                self.tab_move_to_window(win, tab, index);
                true
            }
            (Dragged::Pane(pane), DropAt::Slot(index)) => {
                self.pane_move_to_tab(win, pane, index);
                true
            }
            (Dragged::Tab(tab), DropAt::Pane(target, Zone::Edge(dir))) => {
                self.graft_tab(tab, target, dir)
            }
            (Dragged::Pane(pane), DropAt::Pane(target, zone)) => {
                self.rearrange_pane(pane, target, zone)
            }
            // drop_at 不给 tab 中间区。
            (Dragged::Tab(_), DropAt::Pane(_, Zone::Center)) => false,
        }
    }

    /// 同一个 tab 里拖 pane 松手：分到 `target` 的那一边（[`PaneTree::move_to`]），或者和它换位置
    /// （[`PaneTree::swap`]），焦点给被拖的 pane，退出放大。PTY 不重启，下一帧按新布局 resize。
    /// 两个不在同一个 tab 里、放不下时什么都不改，返回 false。
    pub(super) fn rearrange_pane(&mut self, pane: PaneId, target: PaneId, zone: Zone) -> bool {
        let Some(tab) = self
            .panes
            .tab_of(pane)
            .filter(|&tab| self.panes.tab_of(target) == Some(tab))
        else {
            debug!("{pane:?} and {target:?} are not in one tab; not rearranged");
            return false;
        };
        let Some(win) = self.windows.of_tab(tab) else {
            return false;
        };
        let Some(p) = self.windows.view(win).map(layout_params) else {
            return false;
        };
        let previous = self.panes.focused_id(tab);
        let Some(tree) = self.panes.tree_mut(tab) else {
            return false;
        };
        let done = match zone {
            Zone::Edge(dir) => tree.move_to(pane, target, dir, &p),
            Zone::Center => tree.swap(pane, target) && tree.focus(pane),
        };
        if !done {
            debug!("{pane:?} does not fit {zone:?} of {target:?}");
            return false;
        }
        info!("moved {pane:?} to {zone:?} of {target:?} in {tab:?}");
        // 分隔线的编号跟着树变了。
        if self
            .windows
            .get(win)
            .is_some_and(|w| w.split_drag.is_some_and(|d| d.tab == tab))
        {
            self.end_split_drag(win);
        }
        self.pane_focus_changed(tab, previous);
        self.panes_relaid(win);
        true
    }

    /// 在 `pane` 的抓手上按下，指针在 `at`（逻辑 pt）：记下来，过了阈值才算拖（[`PaneDrag`]）。
    pub(super) fn press_pane_handle(&mut self, win: WindowId, pane: PaneId, at: (f32, f32)) {
        if let Some(ws) = self.windows.get_mut(win) {
            ws.pane_drag = Some(PaneDrag::press(pane, at));
        }
    }

    /// 按着抓手移动，指针在 `at`（逻辑 pt）。返回这次移动归不归拖动管，归的话 app 不再拿它更新
    /// 悬停、选区。拖出了窗口就发 BEGIN_PANE_DRAG（[`Session::tear_pane`]），不然更新预览。
    pub(super) fn pane_drag_moved(&mut self, win: WindowId, at: (f32, f32)) -> bool {
        let Some(drag) = self.windows.get_mut(win).and_then(|ws| {
            let drag = ws.pane_drag.as_mut()?;
            drag.moved(at).then_some(*drag)
        }) else {
            return false;
        };
        self.sync_thumbnail();
        if drag.dragging() && !self.tear_pane(win) {
            self.hint_drop(win, at, Dragged::Pane(drag.pane));
        }
        true
    }

    /// 窗口里拖着的 pane 越过了 view 的边（[`PaneDrag::torn`]）：结束窗口里的拖动、清掉预览，记下
    /// 系统拖动，发 BEGIN_PANE_DRAG（pane 现在的矩形、标题）。pane 留在原位，直到会话结束。没拖
    /// 出去返回 false。
    fn tear_pane(&mut self, win: WindowId) -> bool {
        let Some(ws) = self.windows.get(win) else {
            return false;
        };
        let (Some(drag), Some(w)) = (ws.pane_drag, ws.view.as_ref()) else {
            return false;
        };
        if !drag.torn(w.renderer.window_rect()) {
            return false;
        }
        let pane = drag.pane;
        let Some(rect) = self.active_layout(win).rect_of(pane) else {
            return false;
        };
        let title = self
            .panes
            .get(pane)
            .map(|p| crate::tabbar::display_title(&p.title))
            .unwrap_or_default();
        let thumb = self.thumbs.take(Dragged::Pane(pane));
        if let Some(ws) = self.windows.get_mut(win) {
            ws.pane_drag = None;
        }
        self.drop_exit(win);
        self.start_system_drag(win, Dragged::Pane(pane));
        self.effects.push_window(
            win,
            WindowEffect::BeginPaneDrag {
                pane,
                rect,
                title,
                thumb,
            },
        );
        true
    }

    /// 松开鼠标，结束抓手上的按下：拖过了阈值就按松手的地方放（[`Session::drop_at`]），落在不收
    /// 的地方、没拖起来、Esc 取消过时什么也不做。
    pub(super) fn end_pane_drag(&mut self, win: WindowId) {
        let Some(drag) = self.windows.get_mut(win).and_then(|ws| ws.pane_drag.take()) else {
            return;
        };
        let target = drag
            .dragging()
            .then(|| self.drop_at(win, drag.pointer, Dragged::Pane(drag.pane)))
            .flatten();
        self.drop_exit(win);
        self.sync_thumbnail();
        // 不按松手的位置补一次悬停：开了鼠标上报的程序会收到一次指针没动过的移动。下一帧按新布局
        // 重算抓手（refresh_handle），下一次移动更新别的。
        if let Some((target, _)) = target {
            self.drop_onto(win, Dragged::Pane(drag.pane), target);
        }
    }

    /// 按 Esc：窗口里拖着的 pane 取消拖动，清掉预览，直到松开都不再跟着指针。没在拖时返回 false。
    pub(super) fn cancel_pane_drag(&mut self, win: WindowId) -> bool {
        let Some(drag) = self
            .windows
            .get_mut(win)
            .and_then(|ws| ws.pane_drag.as_mut())
            .filter(|d| d.dragging())
        else {
            return false;
        };
        drag.cancelled = true;
        self.drop_exit(win);
        self.sync_thumbnail();
        true
    }

    /// 窗口里正在拖（过了阈值、没取消）的 tab 或 pane，和它在哪个窗口。
    fn dragged_in_windows(&self) -> Option<(WindowId, Dragged)> {
        self.windows.iter().find_map(|ws| {
            let tab = ws.dragged_tab().and_then(|i| ws.tabs.get(i));
            let item = tab.map(Dragged::Tab).or_else(|| {
                let drag = ws.pane_drag.filter(PaneDrag::dragging)?;
                Some(Dragged::Pane(drag.pane))
            })?;
            Some((ws.id, item))
        })
    }

    /// 让拖动缩略图（[`crate::thumbnail`]）跟上拖动：窗口里拖起来了、或者交给了系统还没有图，就在
    /// 后台画；拖动结束、取消了就丢掉。拖动的状态会变的地方都调它：过阈值、松手、Esc、失焦、弹菜单、
    /// tab 挪走、drag_end、上一张的结果回来。上一个任务还在画时不起新的，它的结果回来时再试。
    pub(super) fn sync_thumbnail(&mut self) {
        let want = self
            .dragged_in_windows()
            .or_else(|| self.system_drag.map(|d| (d.source, d.item)));
        if self.thumbs.key() != want.map(|(_, item)| item) {
            self.thumbs.forget();
        }
        let Some((win, item)) = want.filter(|_| self.thumbs.key().is_none() && !self.thumbs.busy())
        else {
            return;
        };
        if let Some(job) = self.thumbnail_job(win, item) {
            let tx = self.main_tx.clone();
            self.thumbs.start(item, job, move |job, thumb| {
                tx.send(MainMsg::Thumbnail { job, thumb });
            });
        }
    }

    /// 缩略图的后台任务画完了：是正在系统拖动的那个、源窗口还在，就补发 DRAG_IMAGE（拖出时还没画好，
    /// BEGIN_*_DRAG 没带图）。还在窗口里拖的留着，拖出时跟着 BEGIN_*_DRAG 发。
    pub(super) fn thumbnail_arrived(
        &mut self,
        job: u64,
        thumb: Option<crate::thumbnail::Thumbnail>,
    ) {
        if let Some(item) = self.thumbs.arrived(job, thumb)
            && let Some(drag) = self.system_drag.filter(|d| d.item == item)
            && self.is_window(drag.source)
            && let Some(thumb) = self.thumbs.take(item)
        {
            debug!(
                "drag image for {item:?} sent {:?} after it left the window",
                drag.started.elapsed()
            );
            let (kind, id) = match item {
                Dragged::Tab(tab) => (DropKind::Tab, tab.get()),
                Dragged::Pane(pane) => (DropKind::Pane, pane.get()),
            };
            self.effects
                .push_window(drag.source, WindowEffect::DragImage { kind, id, thumb });
        }
        self.sync_thumbnail();
    }

    /// 画 `item` 的缩略图要的东西：拖 pane 是这个 pane，拖 tab 是 tab 里的所有 pane，按 `win` 现在的
    /// 布局摆。快照先从内核刷新再复制一份（damage 留在 pane 自己的快照里，下一帧照常吸收）。没有视图
    /// （测试）、GPU 丢了时为 None。
    fn thumbnail_job(&mut self, win: WindowId, item: Dragged) -> Option<crate::thumbnail::Job> {
        let w = self.windows.view(win).filter(|w| !w.gpu.lost())?;
        let p = layout_params(w);
        let (area, rects) = match item {
            Dragged::Pane(pane) => {
                let rect = self.active_layout(win).rect_of(pane)?;
                (rect, vec![(pane, rect)])
            }
            Dragged::Tab(tab) => {
                let mut layout = Layout::default();
                self.panes.tree(tab)?.layout(&p, &mut layout);
                (p.area, layout.panes)
            }
        };
        let mut config = render_config(&self.config);
        config.theme = w.renderer.theme().clone();
        let (gpu, scale) = (w.gpu_ctx.clone(), w.scale);
        let panes: Vec<_> = rects
            .into_iter()
            .filter_map(|(id, r)| {
                let snap = self.panes.get_mut(id)?.refresh_snapshot().clone();
                Some((Rect::new(r.x - area.x, r.y - area.y, r.w, r.h), snap))
            })
            .collect();
        (!panes.is_empty()).then(|| crate::thumbnail::Job {
            gpu,
            config: crate::thumbnail::config(config),
            scale,
            size: (area.w, area.h),
            panes,
            #[cfg(test)]
            hold: self.thumb_hold.take(),
        })
    }

    /// 拖动离开了 `win`（`kelp_window_drop_exit`）：清掉提示（空位、pane 上的预览），停下自动滚动。
    pub fn drop_exit(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let had = ws.drop_hint.take().is_some();
        ws.edge_scroll = None;
        if had {
            self.redraw(win);
        }
    }

    /// 拖动会话结束了（`kelp_window_drag_end`），`win` 是源窗口：被拖的 tab 不再收起或画淡，清掉
    /// 源窗口 tab 栏上的按下、排序和悬停，清掉所有窗口的提示和自动滚动，忘掉正在拖的东西。拖出时
    /// 切到了相邻的 tab、被拖的 tab 还在源窗口里（取消了，或者放回了自己的 tab 栏）时切回它。
    /// 没在拖、或者 `win` 不是源窗口时什么也不做。
    pub fn drag_end(&mut self, win: WindowId) {
        match self.system_drag {
            Some(drag) if drag.source == win => {}
            Some(_) => {
                debug!("drag_end from {win:?}, which is not where the drag started; ignored");
                return;
            }
            None => return,
        };
        let drag = self.system_drag.take();
        self.sync_thumbnail();
        if let Some(ws) = self.windows.get_mut(win) {
            ws.tab_drag = None;
            ws.pressed_close = None;
            ws.tab_presses.interrupt();
            if let Some(w) = ws.view.as_mut() {
                w.tab_hover = None;
            }
        }
        self.clear_drop_hints();
        // 收起、画淡撤掉；指针还在 tab 上的话悬停下一次移动时回来。
        self.redraw(win);
        if let Some(SystemDrag {
            item: Dragged::Tab(tab),
            reselect: true,
            ..
        }) = drag
            // 松在所有窗口外面：tab 等新窗口建好才挪走，这时还在源窗口里，不切回去。
            && !self.opening_window_for(tab)
            && let Some(i) = self
                .windows
                .get(win)
                .and_then(|ws| ws.tabs.iter().position(|t| t == tab))
        {
            self.switch_tab(win, |tabs| {
                tabs.select_index(i);
            });
        }
    }

    /// 源窗口被释放了，或者漏调了 `drag_end` 又在源窗口里按下：忘掉正在拖的东西，清掉所有
    /// 窗口的提示。不是 `win` 拖出来的不动。
    pub(super) fn forget_drag_from(&mut self, win: WindowId) {
        if self.system_drag.is_some_and(|d| d.source == win) {
            self.drag_end(win);
        }
    }

    /// 开始系统拖动：记下从哪个窗口拖了什么。前一次没收尾（漏调了 `drag_end`）的提示一起清掉。
    pub(super) fn start_system_drag(&mut self, win: WindowId, item: Dragged) {
        if self.system_drag.is_some() {
            self.clear_drop_hints();
        }
        self.system_drag = Some(SystemDrag {
            source: win,
            item,
            reselect: false,
            started: Instant::now(),
        });
    }

    /// 所有窗口的提示和自动滚动。
    fn clear_drop_hints(&mut self) {
        for id in self.windows.ids() {
            self.drop_exit(id);
        }
    }

    /// `win` 上挂着 sheet（发了 SHOW_DIALOG、还没回报收起）。
    pub(super) fn sheet_shown(&self, win: WindowId) -> bool {
        self.windows.view(win).is_some_and(|w| w.sheets.showing())
    }

    /// 拖动中在 tab 上按下、拖出了 tab 栏（[`crate::tabdrag::TabDrag::torn`]）：结束栏里的排序，
    /// 记下系统拖动，发 BEGIN_TAB_DRAG。tab 原位收起（只有它一个时画淡），源窗口切到相邻的 tab
    /// （和关掉它时切到的一样：右边一个，没有就左边一个），直到 `drag_end`。没拖出来返回 false。
    pub(super) fn tear_tab(&mut self, win: WindowId) -> bool {
        let Some(ws) = self.windows.get_mut(win) else {
            return false;
        };
        let (Some(drag), Some(w)) = (ws.current_tab_drag(), ws.view.as_ref()) else {
            return false;
        };
        let layout = ws.tab_layout(w);
        let (true, Some(rect), Some(tab)) = (
            drag.torn(&layout, w.renderer.window_rect()),
            drag.follow_rect(&layout),
            ws.tabs.get(drag.from()),
        ) else {
            return false;
        };
        ws.tab_drag = None;
        ws.pressed_close = None;
        ws.edge_scroll = None;
        ws.tab_presses.interrupt();
        if let Some(w) = ws.view.as_mut() {
            w.tab_hover = None;
        }
        let neighbor = if drag.from() + 1 < ws.tabs.len() {
            Some(drag.from() + 1)
        } else {
            drag.from().checked_sub(1)
        };
        let thumb = self.thumbs.take(Dragged::Tab(tab));
        self.start_system_drag(win, Dragged::Tab(tab));
        let title = self.tab_title(tab);
        self.effects.push_window(
            win,
            WindowEffect::BeginTabDrag {
                tab,
                rect,
                title,
                thumb,
            },
        );
        self.redraw(win);
        if let Some(i) = neighbor {
            self.switch_tab(win, |tabs| {
                tabs.select_index(i);
            });
            if let Some(d) = self.system_drag.as_mut() {
                d.reselect = true;
            }
        }
        true
    }

    /// 从这个窗口拖出去的 tab 的位置：系统拖动的是 `ws` 里的一个 tab 时，或者它松在了所有窗口
    /// 外面、正等着挪进新窗口时（[`Session::leaving_tab`]）。它原位收起，只有它一个时画淡
    /// （[`WindowState::opening`]）。
    pub(super) fn torn_tab(&self, ws: &WindowState) -> Option<usize> {
        let dragged = match self.system_drag {
            Some(SystemDrag {
                source,
                item: Dragged::Tab(tab),
                ..
            }) if source == ws.id => ws.tabs.iter().position(|t| t == tab),
            _ => None,
        };
        dragged.or_else(|| self.leaving_tab(ws))
    }

    /// 自动滚动走一步：指针在 `at`（逻辑 pt）时按 [`crate::tabdrag::edge_speed`] 和距上一步的
    /// 时间滚 tab 栏，还要接着滚就要下一帧。速度为 0（指针离开了两端、滚到了底、`at` 是 None）
    /// 时停下，不再要帧。第一步只记下时间。
    pub(super) fn edge_scroll(&mut self, win: WindowId, at: Option<(f32, f32)>, now: Instant) {
        let torn = self.windows.get(win).and_then(|ws| self.torn_tab(ws));
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let (count, active) = (ws.tabs.len(), ws.tabs.active_index());
        // 拖放经过时按有空位的格子数算，最后那个空位也滚得出来。
        let slots = if ws.dragged_tab().is_some() {
            count
        } else {
            ws.opening(torn, Some(0)).slots()
        };
        let Some(w) = ws.view.as_mut() else {
            return;
        };
        let scroll = tab_scroll(w, count, active);
        let layout = tabbar::layout_for(&w.chrome, slots, scroll);
        let speed = at.map_or(0.0, |(x, y)| crate::tabdrag::edge_speed(&layout, x, y));
        if speed == 0.0 {
            ws.edge_scroll = None;
            return;
        }
        let last = ws.edge_scroll.replace(now).unwrap_or(now);
        let step = now
            .saturating_duration_since(last)
            .min(crate::tabdrag::EDGE_MAX_STEP);
        let next = tabbar::scrolled(&w.chrome, slots, scroll, speed * step.as_secs_f32());
        if next != w.tab_scroll {
            w.tab_scroll = next;
            w.tab_hover = None;
        }
        self.redraw(win);
    }

    /// 每帧画之前：正在自动滚动的话按这时的指针接着滚（指针不动时也滚）。拖 tab 排序时指针是
    /// 窗口的指针，拖放经过时是 [`DropHint::at`]。
    pub(super) fn tick_edge_scroll(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        if ws.edge_scroll.is_none() {
            return;
        }
        let at = match (ws.dragged_tab(), ws.view.as_ref()) {
            (Some(_), Some(w)) => ws.pointer.map(|pos| Self::logical(w, pos)),
            _ => ws.drop_hint.map(|h| h.at),
        };
        self.edge_scroll(win, at, Instant::now());
    }
}
