//! 侧栏分组（`docs/design/sidebar-groups.md`）：按现在的分组方式推导每个 tab 的组，套上用户的
//! 覆盖，排成组；按文件夹分组时项目根在后台线程找（`project_root`）。

use super::*;
use crate::group_drag::{self, Drop};
use crate::groups::{self, Basis, Group, GroupKey};

impl Session {
    /// `win` 的侧栏分成的组，组内按 tab 列表的顺序（§2）。不分组、tab 在上方时是 None。
    ///
    /// 推导出的依据变了的覆盖在这里作废。按文件夹分组时，还没找过的项目根交给后台线程，
    /// 找完以后重画。
    pub(super) fn sidebar_groups(&mut self, win: WindowId) -> Option<Vec<Group>> {
        let by = self.group_by;
        if by == GroupBy::None || self.config.window.tab_position == TabPlacement::Top {
            return None;
        }
        let order: Vec<TabId> = self.windows.get(win)?.tabs.iter().collect();
        let now = Instant::now();
        let mut wanted = Vec::new();
        let mut keys = HashMap::new();
        for &tab in &order {
            if let Some(derived) = self.derived(by, tab, now, &mut wanted) {
                keys.insert(tab, self.overrides.resolve(by, tab, derived));
            }
        }
        self.find_roots(wanted);
        Some(groups::arrange(by, &order, |tab| {
            keys.get(&tab).cloned().unwrap_or(GroupKey::Other)
        }))
    }

    /// `tab` 按 `by` 推导出的组和依据（不管覆盖）。按文件夹分组、项目根还没找过时，cwd 放进
    /// `wanted`，先用上一次的。
    fn derived(
        &mut self,
        by: GroupBy,
        tab: TabId,
        now: Instant,
        wanted: &mut Vec<Arc<std::path::Path>>,
    ) -> Option<(GroupKey, Basis)> {
        let (status, root) = match by {
            GroupBy::Status => (
                TabStatus::summary(self.panes.of_tab(tab).map(|p| p.tab_status(now))),
                None,
            ),
            _ => {
                let cwd = self
                    .panes
                    .focused(tab)
                    .and_then(|p| p.reported_cwd.as_ref());
                (None, self.roots.of_tab(tab, cwd, wanted))
            }
        };
        groups::derive(by, status, root.as_ref())
    }

    /// 分组的侧栏里拖动排序松手（§6）：在 tab 列表里挪到落点那个组的成员旁边。落点的组不是推导
    /// 出的组时记一条覆盖，拖回推导出的组时删掉覆盖。
    pub(super) fn drop_in_group(&mut self, win: WindowId, tab: TabId, drop: Drop) {
        let Some(ws) = self.windows.get_mut(win) else {
            return;
        };
        let Some(v) = ws.view.as_ref() else {
            return;
        };
        let Some((by, group)) = v
            .groups
            .as_ref()
            .and_then(|(by, groups)| Some((*by, groups.get(drop.group())?.clone())))
        else {
            return;
        };
        let order: Vec<TabId> = ws.tabs.iter().collect();
        let shown: Vec<TabId> = ws
            .shown_members(v, drop.group())
            .into_iter()
            .filter(|&t| t != tab)
            .collect();
        let all: Vec<TabId> = group
            .tabs
            .iter()
            .copied()
            .filter(|&t| t != tab && order.contains(&t))
            .collect();
        let from = order.iter().position(|&t| t == tab);
        let to = group_drag::anchor(drop, &shown, &all)
            .and_then(|anchor| group_drag::order_index(&order, tab, anchor));
        if let (Some(from), Some(to)) = (from, to) {
            ws.tabs.move_tab(from, to);
        }
        let mut wanted = Vec::new();
        if let Some(derived) = self.derived(by, tab, Instant::now(), &mut wanted) {
            self.overrides.place(by, tab, group.key, derived);
        }
        self.find_roots(wanted);
        self.redraw(win);
    }

    /// 画帧前刷新 `win` 上一帧排好的组（`View::groups`）。点击、悬停、滚动都按它排。组变了，
    /// 指针下面可能换了一行，重新算悬停。
    pub(super) fn refresh_groups(&mut self, win: WindowId) {
        let groups = self
            .sidebar_groups(win)
            .map(|groups| (self.group_by, groups));
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        if w.groups != groups {
            w.groups = groups;
            self.rehover(win);
        }
    }

    /// 侧栏的行变了（换组、收起、展开）：按指针现在的位置重新算 tab 栏的悬停，变了才重画。
    /// 只算这一样，不走整个 [`Session::hover`]（那会推进拖动、更新缩略图）。拖 tab、拖分隔线
    /// 时不动：那时不显示悬停。
    fn rehover(&mut self, win: WindowId) {
        let Some(ws) = self.windows.get(win) else {
            return;
        };
        let busy =
            ws.dragged_tab().is_some() || ws.split_drag.is_some() || ws.sidebar_drag.is_some();
        let Some(pos) = ws.pointer.filter(|_| !busy) else {
            return;
        };
        let hit = self.tab_bar_hit(win, pos);
        if let Some(w) = self.windows.view_mut(win)
            && w.tab_hover != hit
        {
            w.tab_hover = hit;
            self.redraw(win);
        }
    }

    /// 点了第 `g` 个组的标题：收起或展开。按上一帧画出来的组找，和指针下面的一致。
    pub(super) fn toggle_group(&mut self, win: WindowId, g: usize) {
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        let Some(key) = w
            .groups
            .as_ref()
            .and_then(|(by, groups)| Some((*by, groups.get(g)?.key.clone())))
        else {
            return;
        };
        if !w.collapsed.remove(&key) {
            w.collapsed.insert(key);
        }
        self.rehover(win);
        self.redraw(win);
    }

    /// 交给找项目根的线程，还没有就起一个。线程意外没了（发不进去）：在等的都作废，下次排组时
    /// 重新找。
    fn find_roots(&mut self, wanted: Vec<Arc<std::path::Path>>) {
        if wanted.is_empty() {
            return;
        }
        if self.root_finder.is_none() {
            let main_tx = self.main_tx.clone();
            match project_root::Finder::start(move |cwd, root| {
                main_tx.send(MainMsg::ProjectRoot { cwd, root });
            }) {
                Ok(finder) => self.root_finder = Some(finder),
                Err(err) => {
                    warn!("could not start finding project roots: {err}");
                    return;
                }
            }
        }
        let Some(finder) = &self.root_finder else {
            return;
        };
        for cwd in wanted {
            if !finder.send(cwd.clone()) {
                warn!("the project root finder stopped");
                self.root_finder = None;
                self.roots.lost();
                return;
            }
            self.roots.sent(cwd);
        }
    }

    /// 后台找到了一个项目根。还在用的话，按文件夹分组时重画侧栏。
    pub(super) fn root_found(&mut self, cwd: Arc<std::path::Path>, root: Arc<std::path::Path>) {
        if self.roots.arrived(cwd, root) && self.group_by == GroupBy::Folder {
            for win in self.windows.ids() {
                self.redraw(win);
            }
        }
    }

    /// pane 发了 OSC 7。只认本机的目录（[`Pane::cwd`]），和上次一样就不管。没有 pane 在用的
    /// 目录从项目根的记录里删掉。按文件夹分组时重画它所在的窗口。
    pub(super) fn pane_cwd_reported(&mut self, id: PaneId) {
        let Some(pane) = self.panes.get_mut(id) else {
            return;
        };
        let cwd = pane.cwd().map(Arc::from);
        if pane.reported_cwd == cwd {
            return;
        }
        pane.reported_cwd = cwd;
        self.forget_unused_roots();
        if self.group_by == GroupBy::Folder
            && let Some(win) = self.panes.tab_of(id).and_then(|t| self.windows.of_tab(t))
        {
            self.redraw(win);
        }
    }

    /// tab 没了（关掉、整个拖进别的 tab 的 pane 里）：它的覆盖和项目根的记录跟着删。
    pub(super) fn forget_tab_groups(&mut self, tab: TabId) {
        self.overrides.forget(tab);
        self.roots.forget(tab);
        self.forget_unused_roots();
    }

    /// 没有 pane 在用的目录从项目根的记录里删掉（cwd 换了、pane 关了）：回来时重新找，中间可能
    /// `git init` 过。
    pub(super) fn forget_unused_roots(&mut self) {
        let panes = &self.panes;
        self.roots.retain(|cwd| {
            panes
                .values()
                .any(|p| p.reported_cwd.as_deref() == Some(cwd))
        });
    }

    /// 按看到的顺序选 tab（§9，⌘ 数字、Show Next Tab 这些）。侧栏分组时 `pick` 拿到看到的 tab
    /// 和当前 tab 在其中的位置，返回要选的，None 就不动；不分组时照 `plain` 在 tab 列表上选。
    pub(super) fn select_seen(
        &mut self,
        win: WindowId,
        pick: impl FnOnce(&[TabId], Option<usize>) -> Option<TabId>,
        plain: impl FnOnce(&mut TabList),
    ) {
        let Some(seen) = self.windows.get(win).and_then(WindowState::seen_tabs) else {
            self.switch_tab(win, plain);
            return;
        };
        let at = self
            .active_tab(win)
            .and_then(|active| seen.iter().position(|&t| t == active));
        if let Some(id) = pick(&seen, at) {
            self.switch_tab(win, |tabs| {
                tabs.select(id);
            });
        }
    }
}

/// 看到的 tab 里从当前位置 `at` 走 `delta` 步，到头绕回（Show Next Tab、Show Previous Tab）。
pub(super) fn step_seen(seen: &[TabId], at: Option<usize>, delta: isize) -> Option<TabId> {
    let len = seen.len() as isize;
    let at = at? as isize;
    seen.get((at + delta).rem_euclid(len.max(1)) as usize)
        .copied()
}

impl WindowState {
    /// 侧栏上看到的 tab，从上到下（§9）：按组排，收起的组里只剩当前 tab。没分组时为 None，看到的
    /// 就是 tab 列表的顺序。按上一帧排好的组算，和画出来的一致。
    pub(super) fn seen_tabs(&self) -> Option<Vec<TabId>> {
        let rows = sidebar_rows(self.view.as_ref()?, &self.tabs)?;
        Some(
            rows.into_iter()
                .filter_map(|r| match r {
                    tabbar::Row::Tab(i) => self.tabs.get(i),
                    tabbar::Row::Header(_) => None,
                })
                .collect(),
        )
    }

    /// `tab` 要离开 tab 列表（关掉、挪走、拖出窗口）以后选哪个：侧栏分组、它是当前 tab 时，是看到的
    /// 下一个，没有就是上一个（§9）。别的情况为 None，由 tab 列表自己选（右边一个，没有就左边一个）。
    pub(super) fn successor(&self, tab: TabId) -> Option<TabId> {
        if self.tabs.active() != Some(tab) {
            return None;
        }
        let seen = self.seen_tabs()?;
        let at = seen.iter().position(|&t| t == tab)?;
        let before = at.checked_sub(1).and_then(|i| seen.get(i));
        seen.get(at + 1).or(before).copied()
    }

    /// 第 `g` 个组标题下面画出来的 tab（展开时是全部成员，收起时最多只有当前 tab）。
    fn shown_members(&self, v: &View, g: usize) -> Vec<TabId> {
        let Some(rows) = sidebar_rows(v, &self.tabs) else {
            return Vec::new();
        };
        let Some(header) = rows.iter().position(|&r| r == tabbar::Row::Header(g)) else {
            return Vec::new();
        };
        rows[header + 1..]
            .iter()
            .map_while(|&r| match r {
                tabbar::Row::Tab(i) => self.tabs.get(i),
                tabbar::Row::Header(_) => None,
            })
            .collect()
    }

    /// 分组的侧栏里栏内拖动时现在松手会落在哪（§6），按没有空位的布局找。不分组、没在拖、指针
    /// 在侧栏外面（松开就是取消）时为 None。
    pub(super) fn group_drop(&self, v: &View, drag: &TabDrag) -> Option<Drop> {
        let (by, groups) = v.groups.as_ref()?;
        let rows = sidebar_rows(v, &self.tabs)?;
        let layout = self.tab_layout(v);
        let lead = drag.lead(&layout)?;
        let collapsed = |g: usize| {
            groups
                .get(g)
                .is_some_and(|group| v.collapsed.contains(&(*by, group.key.clone())))
        };
        group_drag::target(&layout, &rows, collapsed, drag.from(), lead)
    }

    /// 分组的侧栏里拖动中的样子：被拖的那一行挪到落点（它占的位置就是空位），被拖的 tab 跟着
    /// 指针。不分组时为 None。
    pub(super) fn grouped_drag(&self, v: &View, drag: &TabDrag) -> Option<GroupedDrag> {
        let rows = sidebar_rows(v, &self.tabs)?;
        let plain = self.tab_layout(v);
        let from = drag.from();
        let drop = self.group_drop(v, drag);
        let moved = drop.map(|drop| group_drag::moved_rows(&rows, from, drop));
        let mut layout = match &moved {
            Some(moved) => tabbar::layout_for_rows(
                &v.chrome,
                Some(moved),
                self.tabs.len(),
                tab_scroll(v, &self.tabs),
            ),
            None => plain.clone(),
        };
        let slot = match drop {
            Some(Drop::Row { .. }) => layout.tabs.get(from).map(|t| t.tab),
            _ => None,
        };
        // 排法（[`crate::tab_slide::Arrangement`]）：被拖的那一行排在第几行；放进收起的组时
        // 接在行数后面按组算，不和任何一行撞。
        let place = match drop {
            Some(Drop::Header(g)) => rows.len() + g,
            _ => moved
                .as_deref()
                .unwrap_or(&rows)
                .iter()
                .position(|&r| r == tabbar::Row::Tab(from))?,
        };
        if from < layout.tabs.len() {
            layout.tabs[from] = drag.drawn(&plain, v.renderer.window_rect(), Instant::now());
        }
        Some(GroupedDrag {
            layout,
            slot,
            place,
        })
    }

    /// `tab` 下面看到的 tab（侧栏的 Close Tabs Below）。没分组时是 tab 列表里它后面的。
    pub(super) fn seen_after(&self, tab: TabId) -> Vec<TabId> {
        match self.seen_tabs() {
            Some(seen) => match seen.iter().position(|&t| t == tab) {
                Some(at) => seen[at + 1..].to_vec(),
                None => Vec::new(),
            },
            None => self.tabs.after(tab),
        }
    }
}

/// 分组的侧栏里拖动中的样子（[`WindowState::grouped_drag`]）。
pub(super) struct GroupedDrag {
    /// 要画的布局：空位在落点，被拖的 tab 跟着指针。
    pub layout: tabbar::Layout,
    /// 空位（落脚点的虚线框）。落在收起的组上、指针在侧栏外面时没有。
    pub slot: Option<Rect>,
    /// 被拖的 tab 落在第几行，排法变了就滑（[`crate::tab_slide::Arrangement::reorder`]）。
    pub place: usize,
}
