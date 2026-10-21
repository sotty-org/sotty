//! Session 里所有的 pane：每个 tab 一棵 [`PaneTree`]，pane 本身按 [`PaneId`] 存
//! （`docs/design/splits.md` §4 的"存放"）。
//!
//! 只管"哪个 pane 属于哪个 tab、tab 的焦点 pane 是哪个"，不碰 PTY、内核和布局，按 pane 类型
//! 泛型，测试用不着起 shell。

use std::collections::HashMap;

use crate::pane_tree::{PaneId, PaneIds, PaneTree};
use crate::tabs::TabId;

pub struct Panes<P> {
    ids: PaneIds,
    trees: HashMap<TabId, PaneTree>,
    panes: HashMap<PaneId, P>,
}

impl<P> Default for Panes<P> {
    fn default() -> Self {
        Panes {
            ids: PaneIds::default(),
            trees: HashMap::new(),
            panes: HashMap::new(),
        }
    }
}

impl<P> Panes<P> {
    /// 给要起的 pane 先分一个号：PTY 线程的消息要带着它，pane 起来之前就得有。
    pub fn alloc(&mut self) -> PaneId {
        self.ids.alloc()
    }

    /// 新 tab 和它的第一个 pane。`tab` 已经有树时换掉旧的（调用方保证不会发生）。
    pub fn add_tab(&mut self, tab: TabId, id: PaneId, pane: P) {
        if let Some(old) = self.trees.insert(tab, PaneTree::new(id)) {
            debug_assert!(false, "{tab:?} already had panes {:?}", old.panes());
            for gone in old.panes() {
                self.panes.remove(&gone);
            }
        }
        self.panes.insert(id, pane);
    }

    /// 关掉 tab：它的 pane 全部交回来（drop 时挂断子进程），按树的顺序。
    pub fn remove_tab(&mut self, tab: TabId) -> Vec<P> {
        let Some(tree) = self.trees.remove(&tab) else {
            return Vec::new();
        };
        tree.panes()
            .into_iter()
            .filter_map(|id| self.panes.remove(&id))
            .collect()
    }

    pub fn tree(&self, tab: TabId) -> Option<&PaneTree> {
        self.trees.get(&tab)
    }

    /// tab 的焦点 pane 的号。
    pub fn focused_id(&self, tab: TabId) -> Option<PaneId> {
        self.trees.get(&tab).map(PaneTree::focused)
    }

    /// tab 的焦点 pane：作用在"这个 tab"上的操作（键盘、粘贴、标题）都落在它上面。
    pub fn focused(&self, tab: TabId) -> Option<&P> {
        self.focused_id(tab).and_then(|id| self.panes.get(&id))
    }

    pub fn focused_mut(&mut self, tab: TabId) -> Option<&mut P> {
        let id = self.focused_id(tab)?;
        self.panes.get_mut(&id)
    }

    pub fn get(&self, id: PaneId) -> Option<&P> {
        self.panes.get(&id)
    }

    pub fn get_mut(&mut self, id: PaneId) -> Option<&mut P> {
        self.panes.get_mut(&id)
    }

    /// pane 在哪个 tab 里。PTY 线程的消息只带 pane 的号，tab 层面的事（标题、tab 栏、
    /// 提醒）要从这里找回 tab。tab 不多，逐个查树就够了。
    pub fn tab_of(&self, id: PaneId) -> Option<TabId> {
        self.trees
            .iter()
            .find(|(_, tree)| tree.contains(id))
            .map(|(&tab, _)| tab)
    }

    /// tab 里所有的 pane，按树的顺序。
    pub fn of_tab(&self, tab: TabId) -> impl Iterator<Item = &P> {
        self.trees
            .get(&tab)
            .map(PaneTree::panes)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|id| self.panes.get(&id))
    }

    /// 第一个符合 `pred` 的 pane 的号（比如按 agent 上报的 `KELP_PANE_ID` 找）。
    pub fn find(&self, pred: impl Fn(&P) -> bool) -> Option<PaneId> {
        self.panes
            .iter()
            .find(|(_, pane)| pred(pane))
            .map(|(&id, _)| id)
    }

    pub fn iter(&self) -> impl Iterator<Item = (PaneId, &P)> {
        self.panes.iter().map(|(&id, pane)| (id, pane))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (PaneId, &mut P)> {
        self.panes.iter_mut().map(|(&id, pane)| (id, pane))
    }

    pub fn values(&self) -> impl Iterator<Item = &P> {
        self.panes.values()
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut P> {
        self.panes.values_mut()
    }

    /// 全部放掉（退出时）。
    pub fn clear(&mut self) {
        self.trees.clear();
        self.panes.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::TabList;

    fn two_tabs() -> (TabId, TabId) {
        let mut tabs = TabList::default();
        (tabs.open(), tabs.open())
    }

    #[test]
    fn a_tab_starts_with_its_first_pane_focused() {
        let (a, b) = two_tabs();
        let mut panes = Panes::default();
        let (pa, pb) = (panes.alloc(), panes.alloc());
        assert_ne!(pa, pb);
        panes.add_tab(a, pa, "a");
        panes.add_tab(b, pb, "b");
        assert_eq!(panes.focused_id(a), Some(pa));
        assert_eq!(panes.focused(b), Some(&"b"));
        assert_eq!(panes.get(pa), Some(&"a"));
        assert_eq!(panes.tab_of(pb), Some(b));
        assert_eq!(panes.of_tab(a).collect::<Vec<_>>(), [&"a"]);
        assert_eq!(panes.find(|p| *p == "b"), Some(pb));
    }

    #[test]
    fn removing_a_tab_hands_back_only_its_panes() {
        let (a, b) = two_tabs();
        let mut panes = Panes::default();
        let (pa, pb) = (panes.alloc(), panes.alloc());
        panes.add_tab(a, pa, "a");
        panes.add_tab(b, pb, "b");
        assert_eq!(panes.remove_tab(a), ["a"]);
        assert_eq!(panes.get(pa), None);
        assert_eq!(panes.tab_of(pa), None);
        assert_eq!(panes.focused(a), None);
        assert_eq!(panes.remove_tab(a), Vec::<&str>::new(), "already gone");
        assert_eq!(panes.values().collect::<Vec<_>>(), [&"b"]);
    }

    #[test]
    fn unknown_ids_find_nothing() {
        let (a, _) = two_tabs();
        let mut panes: Panes<&str> = Panes::default();
        let stray = panes.alloc();
        assert_eq!(panes.focused(a), None);
        assert_eq!(panes.get(stray), None);
        assert_eq!(panes.tab_of(stray), None);
        assert_eq!(panes.of_tab(a).count(), 0);
    }
}
