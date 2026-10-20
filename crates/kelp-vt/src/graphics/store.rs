//! 图片仓库和摆放表的索引。程序可以发大量很小的图（1×1 的 RGBA 只有 4 字节），所以每个操作都不能
//! 扫一遍全部图片或摆放：按 kitty id、号码和最近使用时刻建索引，摆放按图片和插入顺序建索引。

use std::collections::BTreeMap;
use std::sync::Arc;

use kelp_core::ImageData;

use super::Placement;
use crate::storage::FxHashMap;

pub(super) struct Stored {
    pub(super) kitty_id: u32,
    pub(super) number: u32,
    pub(super) data: Arc<ImageData>,
    /// 最近一次传输或摆放的时刻（逻辑时钟），淘汰时按它排。
    pub(super) last_used: u64,
    /// 存进来的时刻：同一个号码有几张图时取最新的。
    pub(super) stored_at: u64,
}

/// 空闲的 kitty id，按区间记（起点 → 终点，都含）。"最小的空闲 id" 是第一个区间的起点。
struct IdSpace {
    free: BTreeMap<u32, u32>,
}

impl Default for IdSpace {
    fn default() -> Self {
        IdSpace {
            free: BTreeMap::from([(1, u32::MAX)]),
        }
    }
}

impl IdSpace {
    fn lowest(&self) -> u32 {
        self.free.keys().next().copied().unwrap_or(1)
    }

    fn take(&mut self, id: u32) {
        let Some((&start, &end)) = self.free.range(..=id).next_back() else {
            return;
        };
        if end < id {
            return;
        }
        self.free.remove(&start);
        if start < id {
            self.free.insert(start, id - 1);
        }
        if id < end {
            self.free.insert(id + 1, end);
        }
    }

    fn give(&mut self, id: u32) {
        let (mut start, mut end) = (id, id);
        if let Some((&s, &e)) = self.free.range(..id).next_back()
            && e.checked_add(1) == Some(id)
        {
            self.free.remove(&s);
            start = s;
        }
        if let Some(e) = id.checked_add(1).and_then(|next| self.free.remove(&next)) {
            end = e;
        }
        self.free.insert(start, end);
    }
}

#[derive(Default)]
pub(super) struct Images {
    map: FxHashMap<u32, Stored>,
    /// 最近使用时刻 → kitty id，最老的在最前。
    lru: BTreeMap<u64, u32>,
    /// 号码 → (存进来的时刻 → kitty id)。
    numbers: FxHashMap<u32, BTreeMap<u64, u32>>,
    ids: IdSpace,
    pub(super) bytes: usize,
}

impl Images {
    pub(super) fn len(&self) -> usize {
        self.map.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub(super) fn get(&self, kitty_id: u32) -> Option<&Stored> {
        self.map.get(&kitty_id)
    }

    pub(super) fn contains(&self, kitty_id: u32) -> bool {
        self.map.contains_key(&kitty_id)
    }

    /// 这个号码最新的一张。
    pub(super) fn by_number(&self, number: u32) -> Option<&Stored> {
        let (_, id) = self.numbers.get(&number)?.last_key_value()?;
        self.map.get(id)
    }

    pub(super) fn lowest_free_id(&self) -> u32 {
        self.ids.lowest()
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &Stored> {
        self.map.values()
    }

    /// 最久没用到的一张。
    pub(super) fn oldest(&self) -> Option<u32> {
        self.lru.first_key_value().map(|(_, &id)| id)
    }

    /// 存一张图。调用方保证这个 kitty id 现在没有图。
    pub(super) fn insert(&mut self, s: Stored) {
        debug_assert!(!self.map.contains_key(&s.kitty_id));
        self.bytes += s.data.data.len();
        self.lru.insert(s.last_used, s.kitty_id);
        if s.number != 0 {
            self.numbers
                .entry(s.number)
                .or_default()
                .insert(s.stored_at, s.kitty_id);
        }
        self.ids.take(s.kitty_id);
        self.map.insert(s.kitty_id, s);
    }

    pub(super) fn remove(&mut self, kitty_id: u32) -> Option<Stored> {
        let s = self.map.remove(&kitty_id)?;
        self.bytes -= s.data.data.len();
        self.lru.remove(&s.last_used);
        if s.number != 0
            && let Some(by_time) = self.numbers.get_mut(&s.number)
        {
            by_time.remove(&s.stored_at);
            if by_time.is_empty() {
                self.numbers.remove(&s.number);
            }
        }
        self.ids.give(kitty_id);
        Some(s)
    }

    /// 记一次使用（摆放）。`clock` 必须比之前所有时刻都大。
    pub(super) fn touch(&mut self, kitty_id: u32, clock: u64) {
        if let Some(s) = self.map.get_mut(&kitty_id) {
            self.lru.remove(&s.last_used);
            s.last_used = clock;
            self.lru.insert(clock, kitty_id);
        }
    }
}

/// 摆放表：槽位数组加两个索引（按图片、按插入顺序）。遍历按插入顺序，和以前用 Vec 时一样，
/// 同一层、同一 z 的图后摆的画在上面。
#[derive(Default)]
pub(super) struct Placements {
    slots: Vec<Option<Placement>>,
    free: Vec<usize>,
    by_image: FxHashMap<u32, Vec<usize>>,
    /// 插入序号 → 槽位。
    order: BTreeMap<u64, usize>,
    next_seq: u64,
}

impl Placements {
    pub(super) fn len(&self) -> usize {
        self.order.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub(super) fn push(&mut self, mut p: Placement) {
        p.seq = self.next_seq;
        self.next_seq += 1;
        let slot = match self.free.pop() {
            Some(i) => i,
            None => {
                self.slots.push(None);
                self.slots.len() - 1
            }
        };
        self.order.insert(p.seq, slot);
        self.by_image.entry(p.kitty_id).or_default().push(slot);
        self.slots[slot] = Some(p);
    }

    fn remove_slot(&mut self, slot: usize) -> Option<Placement> {
        let p = self.slots[slot].take()?;
        self.order.remove(&p.seq);
        if let Some(list) = self.by_image.get_mut(&p.kitty_id) {
            if let Some(i) = list.iter().position(|&s| s == slot) {
                list.swap_remove(i);
            }
            if list.is_empty() {
                self.by_image.remove(&p.kitty_id);
            }
        }
        self.free.push(slot);
        Some(p)
    }

    /// 按插入顺序遍历。
    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = &Placement> {
        self.order
            .values()
            .filter_map(|&slot| self.slots[slot].as_ref())
    }

    /// 这张图的摆放（顺序不定）。
    pub(super) fn of_image(&self, kitty_id: u32) -> impl Iterator<Item = &Placement> {
        self.by_image
            .get(&kitty_id)
            .into_iter()
            .flatten()
            .filter_map(|&slot| self.slots[slot].as_ref())
    }

    pub(super) fn has_image(&self, kitty_id: u32) -> bool {
        self.by_image.contains_key(&kitty_id)
    }

    /// 删掉这张图的全部摆放，返回删了几个。
    pub(super) fn remove_image(&mut self, kitty_id: u32) -> usize {
        let slots = self.by_image.remove(&kitty_id).unwrap_or_default();
        for &slot in &slots {
            if let Some(p) = self.slots[slot].take() {
                self.order.remove(&p.seq);
                self.free.push(slot);
            }
        }
        slots.len()
    }

    /// 删掉这张图里满足 `f` 的摆放（只看这张图的，不扫全表）。
    pub(super) fn remove_of_image(
        &mut self,
        kitty_id: u32,
        mut f: impl FnMut(&Placement) -> bool,
    ) -> usize {
        let slots: Vec<usize> = self
            .of_image_slots(kitty_id)
            .filter(|&s| self.slots[s].as_ref().is_some_and(&mut f))
            .collect();
        for &slot in &slots {
            self.remove_slot(slot);
        }
        slots.len()
    }

    fn of_image_slots(&self, kitty_id: u32) -> impl Iterator<Item = usize> + '_ {
        self.by_image.get(&kitty_id).into_iter().flatten().copied()
    }

    /// 删掉最早摆的一个。
    pub(super) fn remove_oldest(&mut self) -> Option<Placement> {
        let (_, &slot) = self.order.first_key_value()?;
        self.remove_slot(slot)
    }

    /// 只保留满足 `keep` 的摆放，把删掉的交给 `removed`，返回删了几个。代价和摆放总数成正比，
    /// 只在清屏、按位置删除、修剪这些本来就要看全部摆放的命令里用。
    pub(super) fn retain(
        &mut self,
        mut keep: impl FnMut(&Placement) -> bool,
        mut removed: impl FnMut(&Placement),
    ) -> usize {
        let doomed: Vec<usize> = self
            .order
            .values()
            .copied()
            .filter(|&slot| self.slots[slot].as_ref().is_some_and(|p| !keep(p)))
            .collect();
        for &slot in &doomed {
            if let Some(p) = self.remove_slot(slot) {
                removed(&p);
            }
        }
        doomed.len()
    }
}

#[cfg(test)]
mod tests {
    use super::IdSpace;

    #[test]
    fn id_space_tracks_lowest_free_id() {
        let mut ids = IdSpace::default();
        assert_eq!(ids.lowest(), 1);
        for id in 1..=5 {
            ids.take(id);
        }
        ids.take(7);
        assert_eq!(ids.lowest(), 6);
        ids.take(6);
        assert_eq!(ids.lowest(), 8);
        ids.give(3);
        assert_eq!(ids.lowest(), 3);
        ids.give(2);
        ids.give(4);
        assert_eq!(ids.lowest(), 2);
        ids.take(2);
        ids.take(3);
        ids.take(4);
        assert_eq!(ids.lowest(), 8);
        // 两端和大编号。
        ids.take(u32::MAX);
        ids.give(u32::MAX);
        ids.take(2_147_483_647);
        assert_eq!(ids.lowest(), 8);
        ids.give(1);
        assert_eq!(ids.lowest(), 1);
    }
}
