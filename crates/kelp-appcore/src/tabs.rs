//! Tab 列表模型：只管顺序和活动 tab，不持有 PTY 或内核。
//!
//! 设计草案 §4.5、§5：tab 和窗口的对应关系由 TabHost 决定，这里只是一个窗口内的有序列表。
//! 编号由 [`TabIds`] 发，整个 app 一份，多个窗口的 tab 不会撞号。

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TabId(u64);

impl TabId {
    /// 交给前端的编号（原生 tab 栏，C ABI 的 `uint64_t`）。
    pub const fn get(self) -> u64 {
        self.0
    }

    /// 前端传回来的编号。不保证还在列表里：Session 按它找 tab，找不到就不做。
    pub const fn from_raw(raw: u64) -> Self {
        TabId(raw)
    }
}

/// 分配 [`TabId`]：全局一份（Session 持有），tab 以后拖到别的窗口时不用换号。
#[derive(Debug, Default)]
pub struct TabIds {
    next: u64,
}

impl TabIds {
    pub fn alloc(&mut self) -> TabId {
        let id = TabId(self.next);
        self.next += 1;
        id
    }
}

#[derive(Debug, Default)]
pub struct TabList {
    order: Vec<TabId>,
    active: usize,
}

impl TabList {
    /// 在活动 tab 右边插入新 tab `id`（[`TabIds`] 发的），并切过去。
    pub fn open(&mut self, id: TabId) {
        let at = if self.order.is_empty() {
            0
        } else {
            self.active + 1
        };
        self.insert_at(at, id);
    }

    /// 在 `after` 右边插入新 tab `id`，并切过去（Duplicate Tab）。`after` 不在列表里时同
    /// [`open`](Self::open)。
    pub fn open_after(&mut self, after: TabId, id: TabId) {
        match self.index_of(after) {
            Some(idx) => self.insert_at(idx + 1, id),
            None => self.open(id),
        }
    }

    /// 把别的窗口挪来的 tab `id` 插在第 `at` 个前面（超出时放到最后），并切过去。
    pub fn insert(&mut self, at: usize, id: TabId) {
        self.insert_at(at.min(self.order.len()), id);
    }

    fn insert_at(&mut self, at: usize, id: TabId) {
        self.order.insert(at, id);
        self.active = at;
    }

    /// 关闭指定 tab。关掉活动 tab 时切到右边一个，没有右边就切到左边。
    pub fn close(&mut self, id: TabId) -> bool {
        let Some(idx) = self.index_of(id) else {
            return false;
        };
        self.order.remove(idx);
        if self.order.is_empty() {
            self.active = 0;
        } else if idx < self.active || self.active >= self.order.len() {
            self.active -= 1;
        }
        true
    }

    /// 按 0 起的位置切换；超出范围不动。
    pub fn select_index(&mut self, idx: usize) -> bool {
        if idx < self.order.len() {
            self.active = idx;
            true
        } else {
            false
        }
    }

    /// 切到 `id`；不在列表里时不动。
    pub fn select(&mut self, id: TabId) -> bool {
        match self.index_of(id) {
            Some(idx) => {
                self.active = idx;
                true
            }
            None => false,
        }
    }

    pub fn select_last(&mut self) {
        if !self.order.is_empty() {
            self.active = self.order.len() - 1;
        }
    }

    /// 循环切换：`delta` 为 1 是下一个，-1 是上一个。
    pub fn cycle(&mut self, delta: isize) {
        let len = self.order.len() as isize;
        if len > 0 {
            self.active = (self.active as isize + delta).rem_euclid(len) as usize;
        }
    }

    /// 把 `from` 位置的 tab 挪到 `to`（挪完它就在 `to`），其余 tab 保持相对顺序。活动 tab
    /// 不变（跟着 TabId 走）。任一下标越界或者 `from == to` 时不动，返回 false。
    pub fn move_tab(&mut self, from: usize, to: usize) -> bool {
        let len = self.order.len();
        if from >= len || to >= len || from == to {
            return false;
        }
        let active = self.order[self.active];
        let id = self.order.remove(from);
        self.order.insert(to, id);
        self.active = self
            .index_of(active)
            .expect("active tab is still in the list");
        true
    }

    pub fn active(&self) -> Option<TabId> {
        self.order.get(self.active).copied()
    }

    /// 活动 tab 的位置；没有 tab 时是 0。
    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn get(&self, idx: usize) -> Option<TabId> {
        self.order.get(idx).copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = TabId> + '_ {
        self.order.iter().copied()
    }

    /// 除了 `keep` 以外的所有 tab，按顺序（右键菜单的 Close Other Tabs）。
    pub fn others(&self, keep: TabId) -> Vec<TabId> {
        self.order
            .iter()
            .copied()
            .filter(|&id| id != keep)
            .collect()
    }

    /// `id` 右边的所有 tab，按顺序（Close Tabs to the Right）。`id` 不在列表里时为空。
    pub fn after(&self, id: TabId) -> Vec<TabId> {
        self.index_of(id)
            .map_or_else(Vec::new, |idx| self.order[idx + 1..].to_vec())
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    fn index_of(&self, id: TabId) -> Option<usize> {
        self.order.iter().position(|&t| t == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 开一个新 tab，交回它的编号。
    fn open(tabs: &mut TabList, ids: &mut TabIds) -> TabId {
        let id = ids.alloc();
        tabs.open(id);
        id
    }

    fn open_after(tabs: &mut TabList, ids: &mut TabIds, after: TabId) -> TabId {
        let id = ids.alloc();
        tabs.open_after(after, id);
        id
    }

    #[test]
    fn tabs_to_the_right_and_opening_after_a_tab() {
        let (mut tabs, mut ids) = (TabList::default(), TabIds::default());
        let (a, b, c) = (
            open(&mut tabs, &mut ids),
            open(&mut tabs, &mut ids),
            open(&mut tabs, &mut ids),
        );
        assert_eq!(tabs.after(a), [b, c]);
        assert_eq!(tabs.after(c), []);
        // Duplicate：新 tab 插在原 tab 后面，并且成为活动 tab。
        let d = open_after(&mut tabs, &mut ids, a);
        assert_eq!(tabs.iter().collect::<Vec<_>>(), [a, d, b, c]);
        assert_eq!(tabs.active(), Some(d));
        assert_eq!(tabs.after(a), [d, b, c]);
        // 不在列表里的 tab：after 为空，open_after 退回 open（活动 tab 右边）。
        tabs.close(c);
        assert!(tabs.after(c).is_empty());
        let e = open_after(&mut tabs, &mut ids, c);
        assert_eq!(tabs.iter().collect::<Vec<_>>(), [a, d, e, b]);
    }

    #[test]
    fn others_are_every_tab_but_the_kept_one_in_order() {
        let (mut tabs, mut ids) = (TabList::default(), TabIds::default());
        let (a, b, c) = (
            open(&mut tabs, &mut ids),
            open(&mut tabs, &mut ids),
            open(&mut tabs, &mut ids),
        );
        assert_eq!(tabs.others(b), [a, c]);
        assert_eq!(tabs.others(a), [b, c]);
        tabs.close(c);
        assert_eq!(tabs.others(a), [b]);
        assert!(tabs.others(b).len() == 1 && tabs.others(b)[0] == a);
    }

    fn list(n: usize) -> (TabList, Vec<TabId>, TabIds) {
        let (mut tabs, mut alloc) = (TabList::default(), TabIds::default());
        let ids = (0..n).map(|_| open(&mut tabs, &mut alloc)).collect();
        (tabs, ids, alloc)
    }

    #[test]
    fn open_inserts_right_of_active() {
        let (mut tabs, ids, mut alloc) = list(3);
        tabs.select_index(0);
        let new = open(&mut tabs, &mut alloc);
        assert_eq!(tabs.order, vec![ids[0], new, ids[1], ids[2]]);
        assert_eq!(tabs.active(), Some(new));
    }

    #[test]
    fn move_tab_keeps_the_active_tab() {
        let (mut tabs, ids, _) = list(4);
        // 拖的就是活动 tab
        tabs.select_index(1);
        assert!(tabs.move_tab(1, 3));
        assert_eq!(tabs.order, vec![ids[0], ids[2], ids[3], ids[1]]);
        assert_eq!(tabs.active_index(), 3);
        // 别的 tab 从左边跨过活动 tab：活动下标减一
        tabs.select_index(2);
        let active = tabs.active();
        assert!(tabs.move_tab(0, 3));
        assert_eq!(tabs.active(), active);
        assert_eq!(tabs.active_index(), 1);
        // 从右边跨过来：加一
        assert!(tabs.move_tab(3, 0));
        assert_eq!(tabs.active(), active);
        assert_eq!(tabs.active_index(), 2);
        // 越界、原地不动
        assert!(!tabs.move_tab(0, 4));
        assert!(!tabs.move_tab(4, 0));
        assert!(!tabs.move_tab(2, 2));
        assert!(!TabList::default().move_tab(0, 0));
    }

    #[test]
    fn close_active_moves_right_then_left() {
        let (mut tabs, ids, _) = list(3);
        tabs.select_index(1);
        tabs.close(ids[1]);
        assert_eq!(tabs.active(), Some(ids[2]));
        tabs.close(ids[2]);
        assert_eq!(tabs.active(), Some(ids[0]));
        tabs.close(ids[0]);
        assert_eq!(tabs.active(), None);
        assert!(tabs.is_empty());
    }

    #[test]
    fn close_left_of_active_keeps_active() {
        let (mut tabs, ids, _) = list(3);
        tabs.select_index(2);
        tabs.close(ids[0]);
        assert_eq!(tabs.active(), Some(ids[2]));
    }

    #[test]
    fn cycle_wraps() {
        let (mut tabs, ids, _) = list(3);
        tabs.cycle(1);
        assert_eq!(tabs.active(), Some(ids[0]));
        tabs.cycle(-1);
        assert_eq!(tabs.active(), Some(ids[2]));
    }

    #[test]
    fn select_index_out_of_range_is_noop() {
        let (mut tabs, ids, _) = list(2);
        assert!(!tabs.select_index(5));
        assert_eq!(tabs.active(), Some(ids[1]));
    }
}
