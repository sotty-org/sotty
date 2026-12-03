//! 侧栏分组（`docs/design/sidebar-groups.md`）：按现在的分组方式推导每个 tab 的组，套上用户的
//! 覆盖，排成组；按文件夹分组时项目根在后台线程找（`project_root`）。

use super::*;
use crate::group_drag::{self, Drop};
use crate::groups::{self, Basis, Group, GroupKey};

impl Session {
    /// `win` 的 tab 分成的组，组内按 tab 列表的顺序（§2）。tab 在侧栏和上方时一样；不分组时是 None。
    ///
    /// 推导出的依据变了的覆盖在这里作废。按文件夹分组时，还没找过的项目根交给后台线程，
    /// 找完以后重画。冻结着时（[`Session::holds_groups`]）tab 留在冻结时的组里。
    pub(super) fn sidebar_groups(&mut self, win: WindowId) -> Option<Vec<Group>> {
        let by = self.group_by;
        let mut held = self.hold_groups(win);
        if by == GroupBy::None {
            return None;
        }
        let order: Vec<TabId> = self.windows.get(win)?.tabs.iter().collect();
        let now = Instant::now();
        let mut wanted = Vec::new();
        let mut keys = HashMap::new();
        for &tab in &order {
            if let Some(key) = held.as_ref().and_then(|held| held.get(&tab)) {
                keys.insert(tab, key.clone());
            } else if let Some(derived) = self.derived(by, tab, now, &mut wanted) {
                let key = self.overrides.resolve(by, tab, derived);
                // 冻结着时新开的 tab 马上放进它的组，之后也冻结在那里。
                if let Some(held) = held.as_mut() {
                    held.insert(tab, key.clone());
                }
                keys.insert(tab, key);
            }
        }
        if let Some(w) = self.windows.view_mut(win) {
            w.held_groups = held;
        }
        self.find_roots(wanted);
        Some(groups::arrange(by, &order, |tab| {
            keys.get(&tab).cloned().unwrap_or(GroupKey::Other)
        }))
    }

    /// `win` 按文件夹分组时的组，侧栏现在按什么分组都照样算，规则与 [`Session::sidebar_groups`]
    /// 相同（推导、拖动留下的覆盖、组的顺序）；正按文件夹分组时就是侧栏的组。按文件夹分组不冻结。
    /// 项目根还没找过的交给后台线程，先用上一次的。
    pub(super) fn folder_groups(&mut self, win: WindowId) -> Vec<Group> {
        if self.group_by == GroupBy::Folder {
            return self.sidebar_groups(win).unwrap_or_default();
        }
        let Some(ws) = self.windows.get(win) else {
            return Vec::new();
        };
        let order: Vec<TabId> = ws.tabs.iter().collect();
        let now = Instant::now();
        let mut wanted = Vec::new();
        let mut keys = HashMap::new();
        for &tab in &order {
            if let Some(derived) = self.derived(GroupBy::Folder, tab, now, &mut wanted) {
                keys.insert(tab, self.overrides.resolve(GroupBy::Folder, tab, derived));
            }
        }
        self.find_roots(wanted);
        groups::arrange(GroupBy::Folder, &order, |tab| {
            keys.get(&tab).cloned().unwrap_or(GroupKey::Other)
        })
    }

    /// 取出 `win` 冻结着的组成员（`View::held_groups`），用完放回去。该冻结时还没冻结的，按上一帧
    /// 画出来的组冻结；不该冻结时清掉，返回 None。
    fn hold_groups(&mut self, win: WindowId) -> Option<HashMap<TabId, GroupKey>> {
        let hold = self.holds_groups(win);
        let w = self.windows.view_mut(win)?;
        let held = w.held_groups.take().filter(|_| hold);
        if !hold || held.is_some() {
            return held;
        }
        let shown = match &w.groups {
            Some((GroupBy::Status, groups)) => groups.as_slice(),
            _ => &[],
        };
        Some(
            shown
                .iter()
                .flat_map(|g| g.tabs.iter().map(|&tab| (tab, g.key.clone())))
                .collect(),
        )
    }

    /// `win` 的组该不该冻结（§15）：按状态分组、tab 在上方时，窗口在前台、指针停在 tab 条上，
    /// 或者正在拖动（栏里拖 tab，或者 tab、pane 的系统拖动），状态变了只换图标，不换组，免得要点
    /// 的 tab、要放的落点从指针下面挪走。系统拖动只在源窗口还开着时算：源窗口关了，拖的东西也
    /// 跟着关了。按项目分组时组很少变，不冻结。
    pub(super) fn holds_groups(&self, win: WindowId) -> bool {
        if self.group_by != GroupBy::Status {
            return false;
        }
        let Some(ws) = self.windows.get(win) else {
            return false;
        };
        let Some(w) = ws.view.as_ref() else {
            return false;
        };
        if w.chrome.placement != TabPlacement::Top {
            return false;
        }
        let dragging = self
            .system_drag
            .is_some_and(|d| self.windows.get(d.source).is_some_and(|s| !s.closing));
        if ws.tab_drag.is_some() || dragging {
            return true;
        }
        w.focused
            && ws.pointer.is_some_and(|pos| {
                let (x, y) = Self::logical(w, pos);
                chrome::contains(w.chrome.tab_strip, x, y)
            })
    }

    /// 指针离开 tab 条、离开窗口，窗口失焦，或者拖完了：`win` 冻结着的组不该再冻结时重画，画帧前
    /// 按新的状态重排，换了组的 tab 滑过去。
    pub(super) fn thaw_groups(&mut self, win: WindowId) {
        let held = self
            .windows
            .view(win)
            .is_some_and(|w| w.held_groups.is_some());
        if held && !self.holds_groups(win) {
            self.redraw(win);
        }
    }

    /// 对每个窗口做一次 [`Session::thaw_groups`]：拖动结束、源窗口关掉时。
    pub(super) fn thaw_all_groups(&mut self) {
        for id in self.windows.ids() {
            self.thaw_groups(id);
        }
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
                let cwd = self.panes.focused(tab).and_then(Pane::group_cwd);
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
        // 松在自己所在的收起的组的标题上（拖出窗口又拖回来）：已经在这个组里，不挪。
        if matches!(drop, Drop::Header(_)) && group.tabs.contains(&tab) {
            return;
        }
        let order: Vec<TabId> = ws.tabs.iter().collect();
        // 系统拖动到一半，tab 自己关掉了（shell 退出）：不挪，也不给它记覆盖。
        let Some(from) = order.iter().position(|&t| t == tab) else {
            return;
        };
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
        let to = group_drag::anchor(drop, &shown, &all)
            .and_then(|anchor| group_drag::order_index(&order, tab, anchor));
        if let Some(to) = to {
            ws.tabs.move_tab(from, to);
        }
        // 冻结着的组跟着这次放下改，不等解冻。
        if let Some(mut held) = self.hold_groups(win) {
            held.insert(tab, group.key.clone());
            if let Some(w) = self.windows.view_mut(win) {
                w.held_groups = Some(held);
            }
        }
        let mut wanted = Vec::new();
        if let Some(derived) = self.derived(by, tab, Instant::now(), &mut wanted) {
            self.overrides.place(by, tab, group.key, derived);
        }
        self.find_roots(wanted);
        self.redraw(win);
    }

    /// 画帧前刷新 `win` 上一帧排好的组（`View::groups`）和组标签的宽度（`View::group_labels`）。
    /// 点击、悬停、滚动都按它们排。变了的话指针下面可能换了一行，重新算悬停。
    pub(super) fn refresh_groups(&mut self, win: WindowId) {
        let groups = self
            .sidebar_groups(win)
            .map(|groups| (self.group_by, groups));
        let Some(w) = self.windows.view_mut(win) else {
            return;
        };
        let mut changed = false;
        if w.groups != groups {
            w.groups = groups;
            changed = true;
            w.renumber_a11y_groups();
        }
        // 宽度跟着组名、个数、收起和最急的状态变，这些不一定换组，所以每帧都量。
        let labels = self.group_labels(win);
        if let Some(w) = self.windows.view_mut(win)
            && w.group_labels != labels
        {
            w.group_labels = labels;
            changed = true;
        }
        if changed {
            self.rehover(win);
        }
    }

    /// tab 在上方分组时各组标签的宽度，按 `View::groups` 量，内容没变的标签用上次量的
    /// （`View::label_widths`）；侧栏和不分组时是空的。
    fn group_labels(&mut self, win: WindowId) -> Vec<f32> {
        let Some(w) = self.windows.view_mut(win) else {
            return Vec::new();
        };
        if w.chrome.placement != TabPlacement::Top {
            return Vec::new();
        }
        let mut cache = std::mem::take(&mut w.label_widths);
        // tab 栏要重建：字体、scale 可能变了，之前量的不算数。
        if w.tab_bar.is_none() {
            cache.clear();
        }
        let Some(ws) = self.windows.get(win) else {
            return Vec::new();
        };
        let Some(w) = ws.view.as_ref() else {
            return Vec::new();
        };
        let headers = self.group_headers(ws, Instant::now());
        let widths = cache.widths(&headers, |h| tabbar::label_width(&w.tab_ui, h));
        if let Some(w) = self.windows.view_mut(win) {
            w.label_widths = cache;
        }
        widths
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

    /// pane 发了 OSC 7。只认本机的目录（[`Pane::cwd`]），和上次一样就不管。第一次报时不再用
    /// 启动时的目录（别的主机的目录也算报过：ssh 里归 Other）。没有 pane 在用的目录从项目根的
    /// 记录里删掉。按文件夹分组时重画它所在的窗口。
    pub(super) fn pane_cwd_reported(&mut self, id: PaneId) {
        let Some(pane) = self.panes.get_mut(id) else {
            return;
        };
        let cwd = pane.cwd().map(Arc::from);
        let launched = pane.launch_cwd.take().is_some();
        if pane.reported_cwd == cwd && !launched {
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
                .any(|p| p.group_cwd().map(|c| &**c) == Some(cwd))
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

    /// 分组时栏内拖动时现在松手会落在哪（§6），按没有空位的布局找。不分组、没在拖、指针在 tab 栏
    /// 外面（松开就是取消）时为 None。
    pub(super) fn group_drop(&self, v: &View, drag: &TabDrag) -> Option<Drop> {
        let rows = sidebar_rows(v, &self.tabs)?;
        let layout = self.tab_layout(v);
        let lead = drag.lead(&layout)?;
        // 被拖的 tab 沿排列方向的一半：侧栏是行高，横排是 tab 宽。
        let t = layout.tabs.get(drag.from())?.tab;
        let half = if layout.vertical { t.h } else { t.w } / 2.0;
        let collapsed = |g: usize| self.group_collapsed(v, g);
        group_drag::target(&layout, &rows, collapsed, Some(drag.from()), lead + half)
    }

    /// 第 `g` 个组收起着（按上一帧排好的组）。
    fn group_collapsed(&self, v: &View, g: usize) -> bool {
        v.groups.as_ref().is_some_and(|(by, groups)| {
            groups
                .get(g)
                .is_some_and(|group| v.collapsed.contains(&(*by, group.key.clone())))
        })
    }

    /// 系统拖动经过分组侧栏时侧栏上的行：从这个窗口拖出去的 tab（`torn`）原位收起，不算一行；
    /// 窗口里只有它一个时它画淡留在原位（[`WindowState::opening`]），照样算。不分组时为 None。
    fn rows_without(&self, v: &View, torn: Option<usize>) -> Option<Vec<tabbar::Row>> {
        let mut rows = sidebar_rows(v, &self.tabs)?;
        if self.opening(torn, None).out.is_some() {
            rows.retain(|&r| Some(r) != torn.map(tabbar::Row::Tab));
        }
        Some(rows)
    }

    /// 系统拖动经过分组侧栏、指针在 `at`（逻辑 pt）时松手会落在哪（§6）：按没有空位的行找，拖的
    /// 东西不在这些行里，指针越过一行的中线就算越过了它。窗口里只有拖出去的那个 tab 时它还占着
    /// 一行，跳过这一行，和栏里拖它一样。不分组、侧栏折叠着、指针不在 tab 栏上时为 None。
    pub(super) fn group_drop_at(
        &self,
        v: &View,
        torn: Option<usize>,
        at: (f32, f32),
    ) -> Option<Drop> {
        let rows = self.rows_without(v, torn)?;
        let scroll = tab_scroll(v, &self.tabs);
        let layout = tabbar::layout_for_rows(
            &v.chrome,
            Some(&rows),
            &v.group_labels,
            self.tabs.len(),
            scroll,
        );
        if layout.collapsed || !chrome::contains(layout.bar, at.0, at.1) {
            return None;
        }
        let collapsed = |g: usize| self.group_collapsed(v, g);
        let center = if layout.vertical { at.1 } else { at.0 };
        group_drag::target(&layout, &rows, collapsed, torn, center)
    }

    /// 系统拖动经过时的落点（[`DropMark::Group`]）。
    pub(super) fn group_mark(&self) -> Option<Drop> {
        match self.drop_hint?.mark {
            DropMark::Group(drop) => Some(drop),
            _ => None,
        }
    }

    /// 系统拖动时分组侧栏的样子（§6）：拖出去的 tab 原位收起（[`WindowState::rows_without`]），
    /// 经过时在落点让出一行空位；落在收起的组的标题上时不让。`torn` 见 [`Session::torn_tab`]。
    /// 不分组、没有拖出去的 tab 也没有东西经过时为 None，照普通布局画。
    pub(super) fn grouped_opening(&self, v: &View, torn: Option<usize>) -> Option<GroupedOpening> {
        let drop = self.group_mark();
        if torn.is_none() && drop.is_none() {
            return None;
        }
        let rows = self.rows_without(v, torn)?;
        let count = self.tabs.len();
        let scroll = tab_scroll(v, &self.tabs);
        // 空位用多出来的一行（下标 `count`），排完再拿掉；拖的东西跟着指针画，和空位一样大。
        let gap = count;
        let lone = torn.is_some() && self.opening(torn, None).out.is_none();
        let moved = match drop {
            Some(drop @ Drop::Row { .. }) if !lone => {
                Some(group_drag::moved_rows(&rows, gap, drop))
            }
            _ => None,
        };
        let mut layout = match &moved {
            Some(moved) => {
                tabbar::layout_for_rows(&v.chrome, Some(moved), &v.group_labels, count + 1, scroll)
            }
            None => tabbar::layout_for_rows(&v.chrome, Some(&rows), &v.group_labels, count, scroll),
        };
        let slot = match (drop, &moved) {
            (Some(Drop::Row { .. }), Some(_)) => layout.tabs.get(gap).map(|t| t.tab),
            // 只有它一个：不另让空位，框画在它自己那一格。
            (Some(Drop::Row { .. }), None) => torn.and_then(|t| layout.tabs.get(t)).map(|t| t.tab),
            _ => None,
        };
        let size = match (slot, drop) {
            (Some(slot), _) => Some((slot.w, slot.h)),
            (None, Some(_)) => {
                let mut sized = rows.clone();
                sized.push(tabbar::Row::Tab(gap));
                let l = tabbar::layout_for_rows(
                    &v.chrome,
                    Some(&sized),
                    &v.group_labels,
                    count + 1,
                    scroll,
                );
                l.tabs.get(gap).map(|t| (t.tab.w, t.tab.h))
            }
            (None, None) => None,
        };
        let place = moved
            .as_deref()
            .and_then(|m| m.iter().position(|&r| r == tabbar::Row::Tab(gap)));
        layout.tabs.truncate(count);
        Some(GroupedOpening {
            layout,
            slot,
            size,
            place,
        })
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
                &v.group_labels,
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

/// 系统拖动时分组侧栏的样子（[`WindowState::grouped_opening`]）。
pub(super) struct GroupedOpening {
    /// 要画的布局：拖出去的 tab 收起，空位在落点。
    pub layout: tabbar::Layout,
    /// 空位（落脚点的虚线框）。落在收起的组上、没在经过时没有。
    pub slot: Option<Rect>,
    /// 跟着指针画的被拖的东西多大：和空位一样，没有空位时是一行 tab 的大小。没有东西经过时没有。
    pub size: Option<(f32, f32)>,
    /// 空位在第几行，排法变了就滑（[`crate::tab_slide::Arrangement::gap`]）。没有空位时没有：
    /// 落在收起的组的标题上时行不动，不用滑。
    pub place: Option<usize>,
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
