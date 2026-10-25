//! 跨窗口的拖放（kelp.h 的"tab 和 pane 的拖放"）：tab 拖出 tab 栏、pane 的抓手按下以后，前端开
//! 系统的拖动会话；Rust 记着拖的是什么、从哪个窗口来，到 [`Session::drag_end`] 为止。拖出去的
//! tab 在源窗口原位收起（只有它一个时画淡），源窗口切到相邻的 tab。经过的窗口问
//! [`Session::drop_hover`] 松手会插到哪，Rust 在那里让出一格、画虚线框（[`crate::tabdrag::Opening`]），
//! 指针在 tab 栏两端时自动滚动。

use super::*;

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
    /// 侧栏折叠了，tab 栏看不见：沿内容区的边画一圈框。
    Frame,
}

impl Session {
    /// 拖动中指针在 `win` 上（`kelp_window_drop_hover`），`pos` 是物理像素。返回松在这里时插到
    /// 第几格，按挪动之前的完整列表算（[`crate::tabdrag::Opening::index`]），None 是不收（SIZE_MAX）。
    /// 规则见 kelp.h：tab 栏上指针在哪一格就让出哪一格；不在 tab 栏上时只有别的窗口收 tab，插到
    /// 最后；窗口正在关、挂着 sheet、`kind` 和正在拖的东西对不上时不收。不收时清掉提示。先按时间
    /// 自动滚动，返回值按滚过以后的位置算。
    pub fn drop_hover(&mut self, win: WindowId, pos: (f64, f64), kind: DropKind) -> Option<usize> {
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
        self.sync_tab_scroll(win);
        self.edge_scroll(win, Some(at), Instant::now());
        let torn = self.windows.get(win).and_then(|ws| self.torn_tab(ws));
        let ws = self.windows.get_mut(win)?;
        let w = ws.view.as_ref()?;
        // 有空位时的排法：格子数不随空位的位置变（[`crate::tabdrag::gap_at`]）。
        let opening = ws.opening(torn, Some(0));
        let slotted = ws.slotted_layout(w, opening);
        let target = match crate::tabdrag::gap_at(&slotted, at.0, at.1) {
            Some(gap) => Some((gap, DropMark::Gap(gap))),
            None if kind == DropKind::Tab && drag.source != win => {
                let end = opening.visible();
                let mark = if slotted.collapsed {
                    DropMark::Frame
                } else {
                    DropMark::Gap(end)
                };
                Some((end, mark))
            }
            None => None,
        };
        let hint = target.map(|(_, mark)| DropHint { at, mark });
        let changed = ws.drop_hint.map(|h| h.mark) != hint.map(|h| h.mark);
        ws.drop_hint = hint;
        if changed {
            self.redraw(win);
        }
        target.map(|(gap, _)| opening.index(gap))
    }

    /// 拖动会话在 `win` 上松手（`kelp_window_drop_perform`），`pos` 是物理像素：按松手的位置做
    /// [`Session::drop_hover`] 说的那件事，返回收没收。
    pub fn drop_perform(&mut self, win: WindowId, pos: (f64, f64), kind: DropKind) -> bool {
        let (Some(index), Some(drag)) = (self.drop_hover(win, pos, kind), self.system_drag) else {
            debug!("{kind:?} dropped on {win:?}, which does not take it there");
            return false;
        };
        match drag.item {
            Dragged::Tab(tab) => self.tab_move_to_window(win, tab, index),
            Dragged::Pane(pane) => self.pane_move_to_tab(win, pane, index),
        }
        true
    }

    /// 拖动离开了 `win`（`kelp_window_drop_exit`）：清掉提示（空位、框），停下自动滚动。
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
        self.start_system_drag(win, Dragged::Tab(tab));
        let title = self.tab_title(tab);
        self.effects
            .push_window(win, WindowEffect::BeginTabDrag { tab, rect, title });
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
