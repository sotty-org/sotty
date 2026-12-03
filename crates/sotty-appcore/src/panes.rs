//! Session 里所有的 pane：每个 tab 一棵 [`PaneTree`]，pane 本身按 [`PaneId`] 存
//! （`docs/design/splits.md` §4 的"存放"）。
//!
//! 只管"哪个 pane 属于哪个 tab、tab 的焦点 pane 是哪个"，不碰 PTY、内核和布局，按 pane 类型
//! 泛型，测试用不着起 shell。

use std::collections::HashMap;

use crate::pane_tree::{CloseOutcome, LayoutParams, PaneId, PaneIds, PaneTree, SplitDir};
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

    /// 新 tab 和整棵树（会话恢复）：`panes` 是树里的每个 pane。`tab` 已经有树时换掉旧的
    /// （调用方保证不会发生）。
    pub fn add_tree(&mut self, tab: TabId, tree: PaneTree, panes: Vec<(PaneId, P)>) {
        debug_assert!(panes.iter().all(|(id, _)| tree.contains(*id)));
        if let Some(old) = self.trees.insert(tab, tree) {
            debug_assert!(false, "{tab:?} already had panes {:?}", old.panes());
            for gone in old.panes() {
                self.panes.remove(&gone);
            }
        }
        self.panes.extend(panes);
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

    /// 改焦点、放大、挪分隔线用。增删 pane 走 [`split`](Self::split) 和 [`close`](Self::close)，
    /// 树和 pane 表才对得上。
    pub fn tree_mut(&mut self, tab: TabId) -> Option<&mut PaneTree> {
        self.trees.get_mut(&tab)
    }

    /// 把 tab 的焦点 pane 一分为二，`new` 在 `dir` 那一边并拿到焦点（[`PaneTree::split`]）。
    /// 放不下时什么都不改，返回 false。成功以后由调用方起好 pane，再 [`insert`](Self::insert)。
    pub fn split(&mut self, tab: TabId, dir: SplitDir, new: PaneId, p: &LayoutParams) -> bool {
        let Some(tree) = self.trees.get_mut(&tab) else {
            return false;
        };
        let target = tree.focused();
        tree.split(target, dir, new, p)
    }

    /// tab 拖进 pane：`from` 整棵树分进 `target` 的 `dir` 那一边（[`PaneTree::graft`]），`from`
    /// 没有树了，pane 照旧按号存着，`tab_of` 找到的是 `target` 的 tab。放不下、`target` 不在任何
    /// tab 里、就在 `from` 里时什么都不改，返回 false。
    pub fn graft(&mut self, target: PaneId, dir: SplitDir, from: TabId, p: &LayoutParams) -> bool {
        let Some(tab) = self.tab_of(target).filter(|&tab| tab != from) else {
            return false;
        };
        // tab_of 找到了 tab，它一定有树。
        let (Some(other), Some(tree)) = (self.trees.remove(&from), self.trees.get_mut(&tab)) else {
            return false;
        };
        match tree.graft(target, dir, other, p) {
            Ok(()) => true,
            Err(back) => {
                self.trees.insert(from, back);
                false
            }
        }
    }

    /// 放进 [`split`](Self::split) 分出来的 pane。
    pub fn insert(&mut self, id: PaneId, pane: P) {
        debug_assert!(self.tab_of(id).is_some(), "{id:?} is not in any tree");
        self.panes.insert(id, pane);
    }

    /// 关掉一个 pane（[`PaneTree::close`]）。`Closed` 时把它交回来（drop 时挂断子进程），焦点
    /// 给了兄弟子树里离它最近的 pane。`Last` 时什么都不动，由调用方关 tab
    /// （[`remove_tab`](Self::remove_tab)）。
    pub fn close(&mut self, id: PaneId) -> (CloseOutcome, Option<P>) {
        let Some(tab) = self.tab_of(id) else {
            return (CloseOutcome::NotFound, None);
        };
        let outcome = self
            .trees
            .get_mut(&tab)
            .map_or(CloseOutcome::NotFound, |tree| tree.close(id));
        let pane = match outcome {
            CloseOutcome::Closed(_) => self.panes.remove(&id),
            CloseOutcome::Last | CloseOutcome::NotFound => None,
        };
        (outcome, pane)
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

    /// 第一个符合 `pred` 的 pane 的号（比如按 agent 上报的 `SOTTY_PANE_ID` 找）。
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
    use crate::tabs::TabIds;

    fn two_tabs() -> (TabId, TabId) {
        let mut tabs = TabIds::default();
        (tabs.alloc(), tabs.alloc())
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

    fn params() -> LayoutParams {
        LayoutParams {
            area: sotty_render::ui::Rect::new(0.0, 0.0, 800.0, 600.0),
            scale: 2.0,
            divider: 1.0,
            min: (90.0, 60.0),
        }
    }

    #[test]
    fn split_panes_join_the_tab_and_closing_hands_them_back() {
        let (a, b) = two_tabs();
        let mut panes = Panes::default();
        let (pa, pb) = (panes.alloc(), panes.alloc());
        panes.add_tab(a, pa, "a");
        panes.add_tab(b, pb, "b");
        let pc = panes.alloc();
        assert!(panes.split(a, SplitDir::Right, pc, &params()));
        panes.insert(pc, "c");
        assert_eq!(panes.focused_id(a), Some(pc), "the new pane takes focus");
        assert_eq!(panes.tab_of(pc), Some(a));
        assert_eq!(panes.of_tab(a).collect::<Vec<_>>(), [&"a", &"c"]);

        assert_eq!(panes.close(pc), (CloseOutcome::Closed(pa), Some("c")));
        assert_eq!(panes.get(pc), None);
        assert_eq!(panes.focused_id(a), Some(pa));
        // 最后一个 pane 由调用方关 tab，这里不动
        assert_eq!(panes.close(pa), (CloseOutcome::Last, None));
        assert_eq!(panes.get(pa), Some(&"a"));
        assert_eq!(panes.close(pc), (CloseOutcome::NotFound, None));
        assert_eq!(panes.of_tab(b).collect::<Vec<_>>(), [&"b"]);
    }

    #[test]
    fn a_split_without_room_changes_nothing() {
        let (a, _) = two_tabs();
        let mut panes = Panes::default();
        let pa = panes.alloc();
        panes.add_tab(a, pa, "a");
        let tight = LayoutParams {
            min: (500.0, 400.0),
            ..params()
        };
        let pb = panes.alloc();
        assert!(!panes.split(a, SplitDir::Down, pb, &tight));
        assert_eq!(panes.tab_of(pb), None);
        assert_eq!(panes.focused_id(a), Some(pa));
    }

    /// tab 拖进 pane：整棵树并过去，原来的 tab 没有树了；放不下时原样留着。
    #[test]
    fn a_tab_grafts_into_another() {
        let (a, b) = two_tabs();
        let mut panes = Panes::default();
        let (pa, pb) = (panes.alloc(), panes.alloc());
        panes.add_tab(a, pa, "a");
        panes.add_tab(b, pb, "b");
        let tight = LayoutParams {
            min: (500.0, 400.0),
            ..params()
        };
        assert!(!panes.graft(pa, SplitDir::Right, b, &tight));
        assert!(
            !panes.graft(pa, SplitDir::Right, a, &params()),
            "into itself"
        );
        assert_eq!(panes.tab_of(pb), Some(b));
        assert!(panes.graft(pa, SplitDir::Right, b, &params()));
        assert_eq!(panes.tab_of(pb), Some(a));
        assert!(panes.tree(b).is_none());
        assert_eq!(panes.focused_id(a), Some(pb));
        assert_eq!(panes.of_tab(a).collect::<Vec<_>>(), [&"a", &"b"]);
        assert!(!panes.graft(pa, SplitDir::Right, b, &params()), "b is gone");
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
