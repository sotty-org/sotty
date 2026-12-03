//! 图片仓库和摆放表的索引。程序可以发大量很小的图（1×1 的 RGBA 只有 4 字节），所以每个操作都不能
//! 扫一遍全部图片或摆放：按 kitty id、号码和最近使用时刻建索引，摆放按图片和插入顺序建索引。

use std::collections::BTreeMap;
use std::sync::Arc;

use sotty_core::ImageData;

use super::{Geometry, Placement};
use crate::storage::FxHashMap;

#[cfg(test)]
thread_local! {
    /// 按位置删除扫过的紧凑数组项数（本线程）。测试用它判断有没有多扫，不靠墙钟：负载高时按墙钟
    /// 判断的测试会误报。
    pub(crate) static DENSE_SCANNED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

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

/// 摆放表。程序可以摆几千个摆放再反复清屏、删除，所以每个操作的代价只和它删掉的摆放数成正比，
/// 不扫全表（M2 复查：在上限附近每条 ED 2 都扫一遍，64 KiB 输入占锁好几秒）。按位置删除
/// （`remove_hits`）例外：它是二维查询，扫当前屏幕的紧凑数组，靠摆放数上限控制代价。按行删
/// （按格子、按行）先用两个有序索引预判，这一行两边不是都有摆放就不扫。
///
/// 直接摆放按锚点行和结束行（锚点加覆盖的行数）各建一个有序索引。覆盖的行数取决于格子的像素尺寸，
/// 缓存在每个摆放里，尺寸变了（`set_cell_px`）才整体重算。
#[derive(Default)]
pub(super) struct Placements {
    slots: Vec<Option<Entry>>,
    free: Vec<u32>,
    /// 插入序号 → 槽位。遍历按插入顺序，同一层、同一 z 的图后摆的画在上面。
    order: BTreeMap<u64, u32>,
    /// (屏幕, kitty id) → 槽位，按 id 有序（d=r 按范围删）。
    by_image: BTreeMap<(bool, u32), Vec<u32>>,
    /// (kitty id, 摆放 id, 屏幕) → 槽位。摆放 id 非 0 的才有，同一组至多一个（再摆就替换）。
    by_pid: FxHashMap<(u32, u32, bool), u32>,
    /// 虚拟摆放：(kitty id, 插入序号) → 槽位。
    virtuals: BTreeMap<(u32, u64), u32>,
    /// 主屏、alt screen 上的直接摆放。
    screens: [Screen; 2],
    /// 缓存的几何是按这个格子像素尺寸算的。
    cell_px: (u16, u16),
    next_seq: u64,
    /// 最后一个摆放被删掉的图片（`take_emptied` 取走）。
    emptied: Vec<u32>,
}

struct Entry {
    p: Placement,
    geo: Geometry,
    /// 在 `by_image` 那一项的列表里的下标。
    img_pos: u32,
    /// 在屏幕紧凑数组里的下标；虚拟摆放没有。
    dense_pos: u32,
}

impl Entry {
    /// 覆盖的最后一行的下一行。
    fn end(&self) -> u64 {
        self.p.anchor_row + self.geo.rows as u64
    }
}

#[derive(Default)]
struct Screen {
    /// (锚点行, 插入序号) → 槽位。
    by_anchor: BTreeMap<(u64, u64), u32>,
    /// (结束行, 插入序号) → 槽位；结束行不含。
    by_end: BTreeMap<(u64, u64), u32>,
    dense: Dense,
}

/// 按位置删除要看的字段，每个字段一个数组：扫描是简单的比较循环，编译器能向量化。
/// 覆盖范围存成起点加长度，"r 在 [起点, 起点 + 长度) 里"就是一次无符号比较 `r - 起点 < 长度`。
#[derive(Default)]
struct Dense {
    anchor: Vec<u64>,
    rows: Vec<u64>,
    col: Vec<u32>,
    cols: Vec<u32>,
    z: Vec<i32>,
    slot: Vec<u32>,
}

/// 按位置删除的条件。
#[derive(Clone, Copy)]
pub(super) enum Hit {
    /// 覆盖这一格；`z` 给了时还要 z 相同。
    Cell {
        row: u64,
        col: u32,
        z: Option<i32>,
    },
    Row(u64),
    Col(u32),
    Z(i32),
}

impl Dense {
    fn len(&self) -> usize {
        self.slot.len()
    }

    fn clear(&mut self) {
        *self = Dense::default();
    }

    fn push(&mut self, e: &Entry, slot: u32) {
        self.anchor.push(e.p.anchor_row);
        self.rows.push(e.geo.rows as u64);
        self.col.push(e.p.col as u32);
        self.cols.push(e.geo.cols as u32);
        self.z.push(e.p.z);
        self.slot.push(slot);
    }

    /// 删掉第 `i` 个（拿最后一个补上），返回补上来的那个的槽位。
    fn swap_remove(&mut self, i: usize) -> Option<u32> {
        self.anchor.swap_remove(i);
        self.rows.swap_remove(i);
        self.col.swap_remove(i);
        self.cols.swap_remove(i);
        self.z.swap_remove(i);
        self.slot.swap_remove(i);
        self.slot.get(i).copied()
    }

    /// 满足条件的槽位。先数一遍（向量化），一个都没有就不再走第二遍。
    fn matching(&self, hit: Hit) -> Vec<u32> {
        #[cfg(test)]
        DENSE_SCANNED.with(|n| n.set(n.get() + self.len() as u64));
        let rows = |r: u64| {
            self.anchor
                .iter()
                .zip(&self.rows)
                .map(move |(&a, &n)| r.wrapping_sub(a) < n)
        };
        let cols = |c: u32| {
            self.col
                .iter()
                .zip(&self.cols)
                .map(move |(&a, &n)| c.wrapping_sub(a) < n)
        };
        let zs = |z: i32| self.z.iter().map(move |&v| v == z);
        let collect = |m: &mut dyn Iterator<Item = bool>| -> Vec<u32> {
            #[cfg(test)]
            DENSE_SCANNED.with(|n| n.set(n.get() + self.len() as u64));
            m.zip(&self.slot)
                .filter(|(m, _)| *m)
                .map(|(_, &s)| s)
                .collect()
        };
        match hit {
            Hit::Cell { row, col, z } => {
                let all = || {
                    rows(row)
                        .zip(cols(col))
                        .zip(&self.z)
                        .map(move |((r, c), &v)| r & c & z.is_none_or(|z| v == z))
                };
                if all().filter(|&m| m).count() == 0 {
                    return Vec::new();
                }
                collect(&mut all())
            }
            Hit::Row(r) => {
                if rows(r).filter(|&m| m).count() == 0 {
                    return Vec::new();
                }
                collect(&mut rows(r))
            }
            Hit::Col(c) => {
                if cols(c).filter(|&m| m).count() == 0 {
                    return Vec::new();
                }
                collect(&mut cols(c))
            }
            Hit::Z(z) => {
                if zs(z).filter(|&m| m).count() == 0 {
                    return Vec::new();
                }
                collect(&mut zs(z))
            }
        }
    }
}

impl Placements {
    pub(super) fn len(&self) -> usize {
        self.order.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    fn entry(&self, slot: u32) -> &Entry {
        self.slots[slot as usize].as_ref().expect("索引指向空槽位")
    }

    /// 格子像素尺寸变了：重算每个摆放的几何，重建结束行索引和紧凑数组。
    pub(super) fn set_cell_px(&mut self, cell_px: (u16, u16)) {
        if cell_px == self.cell_px {
            return;
        }
        self.cell_px = cell_px;
        for scr in &mut self.screens {
            scr.by_end.clear();
            scr.dense.clear();
        }
        for (slot, e) in self.slots.iter_mut().enumerate() {
            let Some(e) = e else { continue };
            e.geo = e.p.geometry(cell_px);
            if !e.p.virtual_placement {
                let scr = &mut self.screens[usize::from(e.p.alt)];
                scr.by_end.insert((e.end(), e.p.seq), slot as u32);
                e.dense_pos = scr.dense.len() as u32;
                scr.dense.push(e, slot as u32);
            }
        }
    }

    /// 屏幕 `alt` 上直接摆放的锚点（行的稳定编号, 列），去重。resize 时交给 PageList 跟踪。
    pub(super) fn anchors(&self, alt: bool) -> Vec<(u64, u16)> {
        let mut out: Vec<_> = self.screens[usize::from(alt)]
            .by_anchor
            .values()
            .map(|&slot| {
                let p = &self.entry(slot).p;
                (p.anchor_row, p.col)
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// 内容 reflow 之后，屏幕 `alt` 上的直接摆放换到新锚点：`f` 收到旧的（行, 列），返回新的。
    /// 按锚点和结束行的有序索引、紧凑数组都重建（和 `set_cell_px` 一样）。
    pub(super) fn remap_anchors(&mut self, alt: bool, mut f: impl FnMut(u64, u16) -> (u64, u16)) {
        let scr = &mut self.screens[usize::from(alt)];
        scr.by_anchor.clear();
        scr.by_end.clear();
        scr.dense.clear();
        for (slot, e) in self.slots.iter_mut().enumerate() {
            let Some(e) = e else { continue };
            if e.p.virtual_placement || e.p.alt != alt {
                continue;
            }
            (e.p.anchor_row, e.p.col) = f(e.p.anchor_row, e.p.col);
            scr.by_anchor.insert((e.p.anchor_row, e.p.seq), slot as u32);
            scr.by_end.insert((e.end(), e.p.seq), slot as u32);
            e.dense_pos = scr.dense.len() as u32;
            scr.dense.push(e, slot as u32);
        }
    }

    pub(super) fn push(&mut self, mut p: Placement) {
        p.seq = self.next_seq;
        self.next_seq += 1;
        let slot = match self.free.pop() {
            Some(i) => i,
            None => {
                self.slots.push(None);
                (self.slots.len() - 1) as u32
            }
        };
        let geo = p.geometry(self.cell_px);
        let list = self.by_image.entry((p.alt, p.kitty_id)).or_default();
        let mut e = Entry {
            img_pos: list.len() as u32,
            dense_pos: u32::MAX,
            geo,
            p,
        };
        list.push(slot);
        self.order.insert(e.p.seq, slot);
        if e.p.placement_id != 0 {
            self.by_pid
                .insert((e.p.kitty_id, e.p.placement_id, e.p.alt), slot);
        }
        if e.p.virtual_placement {
            self.virtuals.insert((e.p.kitty_id, e.p.seq), slot);
        } else {
            let scr = &mut self.screens[usize::from(e.p.alt)];
            scr.by_anchor.insert((e.p.anchor_row, e.p.seq), slot);
            scr.by_end.insert((e.end(), e.p.seq), slot);
            e.dense_pos = scr.dense.len() as u32;
            scr.dense.push(&e, slot);
        }
        self.slots[slot as usize] = Some(e);
    }

    fn remove_slot(&mut self, slot: u32) -> Option<Placement> {
        let e = self.slots[slot as usize].take()?;
        let p = &e.p;
        self.order.remove(&p.seq);
        let key = (p.alt, p.kitty_id);
        if let Some(list) = self.by_image.get_mut(&key) {
            let i = e.img_pos as usize;
            list.swap_remove(i);
            if let Some(&moved) = list.get(i) {
                self.slots[moved as usize].as_mut().unwrap().img_pos = i as u32;
            }
            if list.is_empty() {
                self.by_image.remove(&key);
                if !self.by_image.contains_key(&(!p.alt, p.kitty_id)) {
                    self.emptied.push(p.kitty_id);
                }
            }
        }
        if p.placement_id != 0 {
            let k = (p.kitty_id, p.placement_id, p.alt);
            if self.by_pid.get(&k) == Some(&slot) {
                self.by_pid.remove(&k);
            }
        }
        if p.virtual_placement {
            self.virtuals.remove(&(p.kitty_id, p.seq));
        } else {
            let scr = &mut self.screens[usize::from(p.alt)];
            scr.by_anchor.remove(&(p.anchor_row, p.seq));
            scr.by_end.remove(&(e.end(), p.seq));
            let i = e.dense_pos as usize;
            if let Some(moved) = scr.dense.swap_remove(i) {
                self.slots[moved as usize].as_mut().unwrap().dense_pos = i as u32;
            }
        }
        self.free.push(slot);
        Some(e.p)
    }

    fn remove_slots(&mut self, slots: Vec<u32>) -> usize {
        slots
            .into_iter()
            .filter(|&s| self.remove_slot(s).is_some())
            .count()
    }

    /// 按插入顺序遍历。
    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = &Placement> {
        self.order.values().map(|&slot| &self.entry(slot).p)
    }

    pub(super) fn has_image(&self, kitty_id: u32) -> bool {
        self.by_image.contains_key(&(false, kitty_id))
            || self.by_image.contains_key(&(true, kitty_id))
    }

    /// 取走最后一个摆放被删掉的图片（可能有重复，也可能后来又摆上了）。
    pub(super) fn take_emptied(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.emptied)
    }

    /// 删掉这张图在两个屏幕上的全部摆放，返回删了几个。
    pub(super) fn remove_image(&mut self, kitty_id: u32) -> usize {
        let mut slots = Vec::new();
        for alt in [false, true] {
            if let Some(list) = self.by_image.get(&(alt, kitty_id)) {
                slots.extend_from_slice(list);
            }
        }
        self.remove_slots(slots)
    }

    /// 删掉 `alt` 屏幕上这张图的摆放；`placement_id` 非 0 时只删这一个。
    pub(super) fn remove_image_on(&mut self, alt: bool, kitty_id: u32, placement_id: u32) -> usize {
        let slots = if placement_id != 0 {
            self.by_pid
                .get(&(kitty_id, placement_id, alt))
                .copied()
                .into_iter()
                .collect()
        } else {
            self.by_image
                .get(&(alt, kitty_id))
                .cloned()
                .unwrap_or_default()
        };
        self.remove_slots(slots)
    }

    /// 删掉 `alt` 屏幕上 kitty id 在 `[lo, hi]` 里的图的全部摆放。
    pub(super) fn remove_images_in(&mut self, alt: bool, lo: u32, hi: u32) -> usize {
        if lo > hi {
            return 0;
        }
        let slots: Vec<u32> = self
            .by_image
            .range((alt, lo)..=(alt, hi))
            .flat_map(|(_, list)| list.iter().copied())
            .collect();
        self.remove_slots(slots)
    }

    /// 删掉 `alt` 屏幕上全部直接摆放（虚拟摆放不动）。
    pub(super) fn remove_direct(&mut self, alt: bool) -> usize {
        let slots = self.screens[usize::from(alt)]
            .by_anchor
            .values()
            .copied()
            .collect();
        self.remove_slots(slots)
    }

    /// 删掉 `alt` 屏幕上和 `[from, ..)` 相交的直接摆放：结束行在 `from` 之后。用于清屏，屏幕以下没有锚点。
    pub(super) fn remove_ending_after(&mut self, alt: bool, from: u64) -> usize {
        let slots = self.screens[usize::from(alt)]
            .by_end
            .range((from + 1, 0)..)
            .map(|(_, &s)| s)
            .collect();
        self.remove_slots(slots)
    }

    /// 删掉 `alt` 屏幕上在 `row` 之前就结束（最后一行在 `row` 上面）的直接摆放。
    pub(super) fn remove_ending_by(&mut self, alt: bool, row: u64) -> usize {
        let slots = self.screens[usize::from(alt)]
            .by_end
            .range(..(row + 1, 0))
            .map(|(_, &s)| s)
            .collect();
        self.remove_slots(slots)
    }

    /// 删掉 `alt` 屏幕上锚点在 `to` 之前的直接摆放。用于清 scrollback 和修剪。
    pub(super) fn remove_anchored_before(&mut self, alt: bool, to: u64) -> usize {
        let slots = self.screens[usize::from(alt)]
            .by_anchor
            .range(..(to, 0))
            .map(|(_, &s)| s)
            .collect();
        self.remove_slots(slots)
    }

    /// `alt` 屏幕上有没有锚点在 `to` 之前的直接摆放。
    pub(super) fn any_anchored_before(&self, alt: bool, to: u64) -> bool {
        self.screens[usize::from(alt)]
            .by_anchor
            .range(..(to, 0))
            .next()
            .is_some()
    }

    /// 删掉 `alt` 屏幕上满足 `hit` 的直接摆放（按位置、按 z 删）。扫一遍紧凑数组；按行删时先用两个
    /// 有序索引看一眼：所有摆放都在这一行上面结束、或者都从这一行下面开始，就不可能有摆放覆盖它，
    /// 不用扫（常见的"在别处删"）。摆放分布在这一行的两边时仍然要扫。
    pub(super) fn remove_hits(&mut self, alt: bool, hit: Hit) -> usize {
        let scr = &self.screens[usize::from(alt)];
        if let Hit::Cell { row, .. } | Hit::Row(row) = hit {
            let starts_above = scr.by_anchor.range(..=(row, u64::MAX)).next().is_some();
            let ends_below = scr.by_end.range((row + 1, 0)..).next().is_some();
            if !starts_above || !ends_below {
                return 0;
            }
        }
        let slots = scr.dense.matching(hit);
        self.remove_slots(slots)
    }

    /// 同一张图、同一个摆放 id、同一个屏幕的摆放（再摆时替换它）。
    pub(super) fn remove_pid(&mut self, alt: bool, kitty_id: u32, placement_id: u32) {
        if let Some(&slot) = self.by_pid.get(&(kitty_id, placement_id, alt)) {
            self.remove_slot(slot);
        }
    }

    /// 删掉最早摆的一个。
    pub(super) fn remove_oldest(&mut self) -> Option<Placement> {
        let (_, &slot) = self.order.first_key_value()?;
        self.remove_slot(slot)
    }

    /// `alt` 屏幕上和 `[from, to)` 相交的直接摆放，按插入顺序，带几何。
    pub(super) fn on_rows(&self, alt: bool, from: u64, to: u64) -> Vec<(&Placement, Geometry)> {
        let mut out: Vec<&Entry> = self.screens[usize::from(alt)]
            .by_end
            .range((from + 1, 0)..)
            .map(|(_, &s)| self.entry(s))
            .filter(|e| e.p.anchor_row < to)
            .collect();
        out.sort_unstable_by_key(|e| e.p.seq);
        out.into_iter().map(|e| (&e.p, e.geo)).collect()
    }

    /// 这张图最新的虚拟摆放；`placement_id` 非 0 时是这个 id 的（两个屏幕里较新的）。
    pub(super) fn latest_virtual(
        &self,
        kitty_id: u32,
        placement_id: u32,
    ) -> Option<(&Placement, Geometry)> {
        let e = if placement_id == 0 {
            let (_, &slot) = self
                .virtuals
                .range((kitty_id, 0)..=(kitty_id, u64::MAX))
                .next_back()?;
            self.entry(slot)
        } else {
            [false, true]
                .into_iter()
                .filter_map(|alt| self.by_pid.get(&(kitty_id, placement_id, alt)))
                .map(|&s| self.entry(s))
                .filter(|e| e.p.virtual_placement)
                .max_by_key(|e| e.p.seq)?
        };
        Some((&e.p, e.geo))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Placement;
    use super::{Hit, IdSpace, Placements};
    use sotty_core::PixelRect;

    /// 主屏上锚在 (row, col)、占 2×3 格的直接摆放。
    fn placed(kitty_id: u32, row: u64, col: u16) -> Placement {
        Placement {
            kitty_id,
            placement_id: 0,
            alt: false,
            virtual_placement: false,
            anchor_row: row,
            col,
            offset_px: (0, 0),
            req: (2, 3),
            src: PixelRect {
                x: 0,
                y: 0,
                width: 16,
                height: 48,
            },
            z: 0,
            seq: 0,
        }
    }

    #[test]
    fn remapped_anchors_rebuild_every_index() {
        let mut p = Placements::default();
        p.set_cell_px((8, 16));
        // 第一个摆放 remap 之前删掉：紧凑数组 swap_remove 把最后一个挪到前面，顺序就和槽位顺序
        // 不一样了，remap 重建时每个摆放的 dense_pos 都要跟着改。
        p.push(placed(9, 0, 0));
        p.push(placed(1, 10, 0));
        p.push(placed(2, 10, 0));
        p.push(placed(3, 20, 5));
        let mut alt = placed(4, 10, 0);
        alt.alt = true;
        p.push(alt);
        // 虚拟摆放（Unicode placeholder 用的）没有锚点，remap 不碰它。
        let mut virt = placed(6, 10, 0);
        virt.virtual_placement = true;
        p.push(virt);
        assert_eq!(p.remove_image(9), 1);
        assert_eq!(p.anchors(false), [(10, 0), (20, 5)]);
        // 两个锚点都挪：(10, 0) → (12, 3)，(20, 5) → (30, 1)。alt 上的不动。
        p.remap_anchors(false, |row, col| match (row, col) {
            (10, 0) => (12, 3),
            (20, 5) => (30, 1),
            other => other,
        });
        assert_eq!(p.anchors(false), [(12, 3), (30, 1)]);
        assert_eq!(p.anchors(true), [(10, 0)]);
        let virt = p.iter().find(|q| q.kitty_id == 6).unwrap();
        assert_eq!((virt.anchor_row, virt.col), (10, 0));
        // 按锚点行：12 之前没有，13 之前有两个。
        assert!(!p.any_anchored_before(false, 12));
        assert!(p.any_anchored_before(false, 13));
        // 按位置（紧凑数组）：新锚点覆盖的格子能删到，旧位置删不到。
        let cell = |row, col| Hit::Cell { row, col, z: None };
        assert_eq!(p.remove_hits(false, cell(10, 0)), 0);
        assert_eq!(p.remove_hits(false, cell(32, 2)), 1);
        // 按结束行（不含）：锚在 12、占 3 行的两个结束行是 15。
        assert_eq!(p.remove_ending_by(false, 14), 0);
        // 剩下锚在 (12, 3) 的两个，按位置删正好两个（dense_pos 错了会删错或者删到空槽位）。
        assert_eq!(p.remove_hits(false, cell(13, 4)), 2);
        assert_eq!(p.len(), 2);
        assert_eq!(p.anchors(true), [(10, 0)]);
    }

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
