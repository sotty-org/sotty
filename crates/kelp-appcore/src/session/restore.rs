//! 会话恢复（`docs/design/session-restore.md`）：编出窗口要存的内容，收下前端交回来的数据、
//! 开恢复的 tab，以及内容变了时请前端重新存（RESTORABLE_CHANGED）。数据的格式和校验在
//! [`crate::restore`]。

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use super::*;
use crate::config::RestoreMode;
use crate::pane_tree::{Flat, Layout};
use crate::restore::{self, SavedPane, SavedTab, SavedWindow};

impl Session {
    /// 启动时读到的 `window.restore`（kelp.h 的 `kelp_app_restore_mode`）。
    pub fn restore_mode(&self) -> RestoreMode {
        self.restore_mode
    }

    /// tab 的对外编号，第一次要时生成。
    pub(super) fn tab_uid(&mut self, tab: TabId) -> String {
        self.tab_uids
            .entry(tab)
            .or_insert_with(crate::pane::random_uuid)
            .clone()
    }

    /// `win` 现在要存的内容（kelp.h 的 `kelp_window_restorable_state`）。restore 是 never、tab 都
    /// 关了、还没开过 tab 也没交过恢复数据时是 None。还在等恢复（交了数据、tab 还没开出来）时
    /// 交回交进来的那份，还没开 tab 就退出时上次存的不丢。每个 pane 查一次工作目录
    /// （[`Pane::working_dir`]），不拿内核的锁。
    pub fn restorable_state(&mut self, win: WindowId) -> Option<String> {
        if self.restore_mode == RestoreMode::Never {
            return None;
        }
        let ws = self.windows.get(win)?;
        if ws.tabs.is_empty() {
            // 正在关的窗口不算：关掉最后一个窗口时不再恢复它。
            return ws
                .restore
                .as_ref()
                .filter(|_| !ws.closing)
                .map(restore::encode);
        }
        let ids: Vec<TabId> = ws.tabs.iter().collect();
        let active = ws.tabs.active_index();
        let collapsed = ws
            .view
            .as_ref()
            .map(|w| w.collapsed.iter().cloned().collect())
            .unwrap_or_default();
        let mut window = SavedWindow {
            collapsed,
            ..Default::default()
        };
        for (i, tab) in ids.into_iter().enumerate() {
            // 没有 pane 树的 tab（没有内核后端时）没什么可存。
            let Some(tree) = self.panes.tree(tab) else {
                continue;
            };
            if i == active {
                window.active = window.tabs.len();
            }
            let focused = tree.focused();
            let zoomed = tree.zoomed();
            let mut focus = 0;
            let mut leaf = 0;
            let layout = tree
                .flatten()
                .into_iter()
                .map(|item| match item {
                    Flat::Split { axis, ratio } => Flat::Split { axis, ratio },
                    Flat::Leaf(id) => {
                        if id == focused {
                            focus = leaf;
                        }
                        leaf += 1;
                        Flat::Leaf(self.saved_pane(id))
                    }
                })
                .collect();
            window.tabs.push(SavedTab {
                uid: Some(self.tab_uid(tab)),
                layout,
                focus,
                zoomed,
                root: self.saved_root(tab).map(|root| root.to_path_buf()),
            });
        }
        if window.tabs.is_empty() {
            return None;
        }
        let state = restore::encode(&window);
        if state.len() > restore::MAX_BYTES {
            // 交回来时会整份不用；照样交给前端存，日志里留个底。
            warn!(
                "{win:?}: the restorable state is {} bytes, over the {} byte limit",
                state.len(),
                restore::MAX_BYTES
            );
        }
        Some(state)
    }

    /// 存进恢复数据的项目根：只在按文件夹分组时存，别的时候没人在更新它，存下的可能早就过时了。
    fn saved_root(&self, tab: TabId) -> Option<&Arc<Path>> {
        (self.group_by == GroupBy::Folder)
            .then(|| self.roots.last_of(tab))
            .flatten()
    }

    fn saved_pane(&self, id: PaneId) -> SavedPane {
        let pane = self.panes.get(id);
        SavedPane {
            uid: pane.map(|p| p.pane_id.clone()),
            cwd: pane.and_then(Pane::working_dir),
            title: pane.and_then(Pane::custom_title).map(str::to_owned),
            agent: pane.and_then(Pane::saved_agent).cloned(),
        }
    }

    /// 前端交回来的恢复数据（kelp.h 的 `kelp_window_restore`）。用得上时记下，返回 true：
    /// [`Session::start`] 之前交的，start 时开；之后交的，第一次定下网格时开。原因只写 debug
    /// 日志，不打内容。
    pub fn restore_window(&mut self, win: WindowId, bytes: &[u8]) -> bool {
        if self.restore_mode == RestoreMode::Never {
            debug!("{win:?}: restore is never; saved state ignored");
            return false;
        }
        let Some(ws) = self.windows.get_mut(win) else {
            return false;
        };
        if !ws.tabs.is_empty() || ws.view.as_ref().is_some_and(|w| w.laid_out) {
            debug!("{win:?}: saved state came after the window was laid out; ignored");
            return false;
        }
        match restore::decode(bytes) {
            Ok(saved) => {
                if saved.dropped > 0 {
                    debug!(
                        "{win:?}: dropped {} unusable entries from the saved state",
                        saved.dropped
                    );
                }
                ws.restore = Some(saved);
                true
            }
            Err(reason) => {
                debug!("{win:?}: saved state not used: {reason:?}");
                false
            }
        }
    }

    /// 按存下的内容开 tab（`fill_new_window`）。一个也没开出来（shell 都起不来）时返回 false，
    /// 调用方照常开默认的 tab。
    pub(super) fn open_restored(&mut self, win: WindowId, saved: SavedWindow) -> bool {
        let Some(w) = self.windows.view(win) else {
            return false;
        };
        let params = layout_params(w);
        let grid = w.grid.current();
        let home = self.home_dir();
        let SavedWindow {
            active,
            tabs,
            collapsed,
            ..
        } = saved;
        let mut used = HashSet::new();
        let mut opened = Vec::new();
        for (i, tab) in tabs.into_iter().enumerate() {
            if self
                .open_saved_tab(win, tab, &params, grid, home.as_deref(), &mut used)
                .is_some()
            {
                opened.push(i);
            }
        }
        if opened.is_empty() {
            return false;
        }
        let Some(ws) = self.windows.get_mut(win) else {
            return false;
        };
        ws.tabs
            .select_index(opened.iter().position(|&i| i == active).unwrap_or(0));
        if let Some(w) = ws.view.as_mut() {
            w.collapsed = collapsed.into_iter().collect();
        }
        info!("{win:?}: restored {} tabs", opened.len());
        self.tab_switched(win, None);
        true
    }

    /// 开一个存下的 tab，放在最后。有 pane 起不来、或者开了就超过整个 app 恢复的 pane 总数
    /// （[`restore::MAX_RESTORED_PANES`]）时，整个 tab 不开（已经起了的跟着挂断）。
    fn open_saved_tab(
        &mut self,
        win: WindowId,
        tab: SavedTab,
        params: &LayoutParams,
        grid: GridSize,
        home: Option<&Path>,
        used: &mut HashSet<String>,
    ) -> Option<TabId> {
        let count = tab
            .layout
            .iter()
            .filter(|item| matches!(item, Flat::Leaf(_)))
            .count();
        if count > self.restore_budget {
            debug!("{win:?}: a saved tab with {count} panes is over the restore limit; dropped");
            return None;
        }
        let mut ids = Vec::new();
        let mut saved = Vec::new();
        let flat: Vec<Flat<PaneId>> = tab
            .layout
            .into_iter()
            .map(|item| match item {
                Flat::Split { axis, ratio } => Flat::Split { axis, ratio },
                Flat::Leaf(pane) => {
                    let id = self.panes.alloc();
                    ids.push(id);
                    saved.push(pane);
                    Flat::Leaf(id)
                }
            })
            .collect();
        let focus = ids.get(tab.focus).copied();
        // 读的时候查过能还原成树。
        let tree = PaneTree::from_flat(&flat, focus, tab.zoomed)?;
        // 放大着的 tab 也按分屏的布局给每个 pane 定网格，还原放大时不用再改。
        let mut layout = Layout::default();
        PaneTree::from_flat(&flat, focus, false)?.layout(params, &mut layout);
        let sizes: Vec<GridSize> = {
            let w = self.windows.view(win)?;
            ids.iter()
                .map(|id| {
                    layout
                        .rect_of(*id)
                        .map_or(grid, |rect| w.renderer.grid_size_for(rect))
                })
                .collect()
        };
        let mut panes: Vec<(PaneId, Pane)> = Vec::with_capacity(ids.len());
        // 焦点 pane 换成了 home 时，存下的项目根（它原来目录的上级）用不上。
        let mut root = tab.root;
        for (i, ((id, size), saved)) in ids.into_iter().zip(sizes).zip(saved).enumerate() {
            let had_uid = saved.uid.is_some();
            let uid = saved
                .uid
                .filter(|uid| self.pane_by_uuid(uid).is_none() && used.insert(uid.clone()));
            // uid 已经有人用了：这个 pane 恢复过一次，它的 agent 也已经接回去了。
            let fresh = !had_uid || uid.is_some();
            let cwd = saved.cwd.filter(|dir| dir.is_dir());
            if i == tab.focus && cwd.is_none() {
                root = None;
            }
            let cwd = cwd.or_else(|| home.map(Path::to_path_buf));
            match self.spawn_pane_as(win, id, size, cwd, uid) {
                Some(mut pane) => {
                    if saved.title.is_some() {
                        pane.set_custom_title(saved.title.as_deref());
                    }
                    // agent 原来的目录没了就不接：换个目录接回来，它会在别处接着干活。
                    pane.restored_agent = saved.agent.filter(|agent| fresh && agent.cwd.is_dir());
                    panes.push((id, pane));
                }
                None => {
                    for (_, pane) in &panes {
                        self.tokens.remove(&pane.pane_id);
                    }
                    debug!("{win:?}: a saved tab did not start; dropped");
                    return None;
                }
            }
        }
        let id = self.tab_ids.alloc();
        let uid = tab
            .uid
            .filter(|uid| !self.tab_uids.values().any(|u| u == uid) && used.insert(uid.clone()));
        if let Some(uid) = uid {
            self.tab_uids.insert(id, uid);
        }
        self.windows.get_mut(win)?.tabs.insert(usize::MAX, id);
        self.panes.add_tree(id, tree, panes);
        if let Some(root) = root {
            self.roots.seed(id, Arc::from(root));
        }
        self.restore_budget -= count;
        Some(id)
    }

    /// 派发效果之前调：要恢复的内容变了的窗口发一次 [`WindowEffect::RestorableChanged`]。
    /// restore 是 never 时不发；正在拖分隔线时不比，松手以后再比。前端每次派发只调一次，同一次
    /// 派发里每个窗口最多发一次。
    pub fn sync_restorable(&mut self) {
        if self.restore_mode == RestoreMode::Never {
            return;
        }
        for win in self.windows.ids() {
            let Some(ws) = self.windows.get(win) else {
                continue;
            };
            if ws.split_drag.is_some() || ws.tabs.is_empty() {
                continue;
            }
            let digest = self.restorable_digest(ws);
            if ws.restorable_sent != Some(digest) {
                if let Some(ws) = self.windows.get_mut(win) {
                    ws.restorable_sent = Some(digest);
                }
                self.effects
                    .push_window(win, WindowEffect::RestorableChanged);
            }
        }
    }

    /// 要恢复的内容的摘要：tab 的顺序和活动 tab、分屏的结构和比例、焦点、放大、用户改的标题、
    /// pane 报的工作目录（OSC 7，记在 pane 上的那份，不锁内核）、前台的 agent 会话、按文件夹
    /// 分组时 tab 的项目根、收起的组。
    fn restorable_digest(&self, ws: &WindowState) -> u64 {
        let mut h = DefaultHasher::new();
        ws.tabs.active_index().hash(&mut h);
        for tab in ws.tabs.iter() {
            tab.hash(&mut h);
            let Some(tree) = self.panes.tree(tab) else {
                continue;
            };
            tree.focused().hash(&mut h);
            tree.zoomed().hash(&mut h);
            for item in tree.flatten() {
                match item {
                    Flat::Split { axis, ratio } => {
                        (axis == crate::pane_tree::Axis::LeftRight).hash(&mut h);
                        ratio.to_bits().hash(&mut h);
                    }
                    Flat::Leaf(id) => {
                        id.hash(&mut h);
                        if let Some(pane) = self.panes.get(id) {
                            pane.custom_title().hash(&mut h);
                            pane.reported_cwd.hash(&mut h);
                            pane.saved_agent().hash(&mut h);
                        }
                    }
                }
            }
            // 后台找到了新的项目根：存下的要跟着换。
            self.saved_root(tab).hash(&mut h);
        }
        // HashSet 没有固定的顺序：每一项单独算，再异或起来。
        if let Some(w) = &ws.view {
            let set = w.collapsed.iter().fold(0u64, |acc, key| {
                let mut e = DefaultHasher::new();
                key.hash(&mut e);
                acc ^ e.finish()
            });
            (w.collapsed.len(), set).hash(&mut h);
        }
        h.finish()
    }
}
