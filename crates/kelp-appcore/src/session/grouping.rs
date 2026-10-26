//! 侧栏分组（`docs/design/sidebar-groups.md`）：按现在的分组方式推导每个 tab 的组，套上用户的
//! 覆盖，排成组；按文件夹分组时项目根在后台线程找（`project_root`）。

use super::*;
use crate::groups::{self, Group, GroupKey};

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
                    (None, self.roots.of_tab(tab, cwd, &mut wanted))
                }
            };
            if let Some(derived) = groups::derive(by, status, root.as_ref()) {
                keys.insert(tab, self.overrides.resolve(by, tab, derived));
            }
        }
        self.find_roots(wanted);
        Some(groups::arrange(by, &order, |tab| {
            keys.get(&tab).cloned().unwrap_or(GroupKey::Other)
        }))
    }

    /// 画帧前刷新 `win` 上一帧排好的组（`View::groups`）。点击、悬停、滚动都按它排。
    pub(super) fn refresh_groups(&mut self, win: WindowId) {
        let groups = self
            .sidebar_groups(win)
            .map(|groups| (self.group_by, groups));
        if let Some(w) = self.windows.view_mut(win) {
            w.groups = groups;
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
        let panes = &self.panes;
        self.roots.retain(|cwd| {
            panes
                .values()
                .any(|p| p.reported_cwd.as_deref() == Some(cwd))
        });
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
