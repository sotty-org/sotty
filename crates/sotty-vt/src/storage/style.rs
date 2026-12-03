//! 样式和页内的样式表。

use sotty_core::{CellFlags, Color};

use super::fxhash::FxHashMap;

/// 一种样式。`flags` 只用 sotty_core::CellFlags 里和样式有关的位（粗体、斜体、下划线样式……），
/// 宽字符相关的位由格子自己记录。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Style {
    pub fg: Color,
    pub bg: Color,
    pub underline_color: Color,
    pub flags: CellFlags,
}

impl Style {
    pub(crate) fn is_default(&self) -> bool {
        *self == Style::default()
    }
}

/// 页内样式表：id → 样式，以及反查。id 0 永远是默认样式，不进表。
///
/// 不做引用计数：写入路径只需要一次查表。表满了由页做一次压缩（扫一遍本页的格子，
/// 只保留还在用的样式），见 `Page::compact_styles`。
#[derive(Clone, Debug)]
pub(crate) struct StyleTable {
    /// `styles[id - 1]`。
    styles: Vec<Style>,
    index: FxHashMap<Style, u16>,
    cap: usize,
}

/// 新页的样式表容量。满了先压缩，压缩后仍然超过 3/4 就翻倍。
pub(crate) const INITIAL_STYLE_CAP: usize = 256;
pub(crate) const MAX_STYLE_CAP: usize = u16::MAX as usize;

impl StyleTable {
    pub(crate) fn new() -> Self {
        Self {
            styles: Vec::new(),
            index: FxHashMap::default(),
            cap: INITIAL_STYLE_CAP,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.styles.len()
    }

    /// 现在的容量（满了先压缩再翻倍的那个数），导出用。
    pub(crate) fn cap(&self) -> usize {
        self.cap
    }

    /// 导入时恢复容量。不能比现有的样式少，也不能超过上限。
    pub(crate) fn set_cap(&mut self, cap: usize) -> bool {
        let ok = (self.styles.len()..=MAX_STYLE_CAP).contains(&cap);
        if ok {
            self.cap = cap;
        }
        ok
    }

    /// 清空，容量留着：页从 pool 拿回来写同样多的样式时不用再分配。
    pub(crate) fn clear(&mut self) {
        self.styles.clear();
        self.index.clear();
        self.cap = INITIAL_STYLE_CAP;
    }

    #[inline]
    pub(crate) fn get(&self, id: u16) -> Style {
        match id {
            0 => Style::default(),
            n => self.styles[n as usize - 1],
        }
    }

    /// 找到或登记 `style`。表满时返回 None，调用方压缩页之后再试。
    #[inline]
    pub(crate) fn intern(&mut self, style: &Style) -> Option<u16> {
        if style.is_default() {
            return Some(0);
        }
        if let Some(&id) = self.index.get(style) {
            return Some(id);
        }
        if self.styles.len() >= self.cap {
            return None;
        }
        self.styles.push(*style);
        let id = self.styles.len() as u16;
        self.index.insert(*style, id);
        Some(id)
    }

    /// 容量翻倍；已经到上限时返回 false。
    pub(crate) fn grow(&mut self) -> bool {
        if self.cap >= MAX_STYLE_CAP {
            return false;
        }
        self.cap = (self.cap * 2).min(MAX_STYLE_CAP);
        true
    }

    /// 登记一个确定不在表里的样式（从另一张表拷过来，那张表里的样式互不相同），不查表。满了就扩容：
    /// 拷过来的样式数不超过那张表的，不会超过上限。
    pub(crate) fn adopt(&mut self, style: Style) -> u16 {
        debug_assert!(!style.is_default() && !self.index.contains_key(&style));
        if self.styles.len() >= self.cap {
            self.grow();
        }
        self.styles.push(style);
        let id = self.styles.len() as u16;
        self.index.insert(style, id);
        id
    }

    /// 只留 `used` 里的样式（按旧 id 的顺序），新 id 是 [`UsedStyles::new_id`]。原地挪，不分配：页满了
    /// 反复压缩时，表的容量是从 pool 拿的页留着的。
    pub(crate) fn retain(&mut self, used: &UsedStyles) {
        let mut n = 0;
        for i in 0..self.styles.len() {
            if used.contains(i as u16 + 1) {
                self.styles[n] = self.styles[i];
                n += 1;
            }
        }
        self.styles.truncate(n);
        self.index.clear();
        for (i, style) in self.styles.iter().enumerate() {
            self.index.insert(*style, i as u16 + 1);
        }
        if self.styles.len() * 4 > self.cap * 3 {
            self.cap = (self.cap * 2).min(MAX_STYLE_CAP);
        }
    }

    /// 检查内部约定，测试用：不超过容量，反查表和 id 一一对应。
    #[cfg(any(test, feature = "invariants"))]
    pub(crate) fn check(&self) {
        assert!(self.styles.len() <= self.cap, "样式表超过容量");
        assert_eq!(self.index.len(), self.styles.len());
        for (i, style) in self.styles.iter().enumerate() {
            assert_eq!(self.index.get(style), Some(&(i as u16 + 1)));
        }
    }

    /// 按桶数算的占用（`table_bytes`），给 `Terminal::memory_stats` 用。scrollback 字节上限用
    /// [`StyleTable::accounted_bytes`]。
    pub(crate) fn capacity_bytes(&self) -> usize {
        self.styles.capacity() * size_of::<Style>() + super::table_bytes(&self.index)
    }

    /// 内存缩到不超过 [`StyleTable::accounted_bytes`] 记的账，见 `Page::settle`。
    pub(crate) fn settle(&mut self) {
        let room = super::style_room(self.styles.len());
        self.styles.shrink_to(vec_room(room));
        self.index.shrink_to(room);
    }

    /// scrollback 字节上限用的账：只看登记的样式个数，按 [`super::style_room`] 留的 Vec 和哈希表算。
    /// `settle` 以后实际占用不比它多。
    pub(crate) fn accounted_bytes(&self) -> usize {
        let room = super::style_room(self.styles.len());
        vec_room(room) * size_of::<Style>() + super::table_bytes_for::<Style, u16>(room)
    }
}

/// 样式 Vec 留的容量：取到 2 的幂。Vec 一项一项长时容量是 2 的幂，新页、从压缩状态解开的页都不用缩。
fn vec_room(room: usize) -> usize {
    match room {
        0 => 0,
        n => n.next_power_of_two(),
    }
}

/// 页里还在用的样式 id（位图），压缩样式表用。新 id 是旧 id 在其中的名次，按 64 位一组先数好前缀。
/// 一共 10 KB，放在栈上。
pub(crate) struct UsedStyles {
    bits: [u64; WORDS],
    /// 前 `i` 组里的个数。
    before: [u16; WORDS],
}

const WORDS: usize = (MAX_STYLE_CAP + 1).div_ceil(64);

impl UsedStyles {
    /// 由 `ids` 里出现过的非 0 id 组成。
    pub(crate) fn new(ids: impl Iterator<Item = u16>) -> Self {
        let mut bits = [0u64; WORDS];
        for id in ids {
            bits[id as usize / 64] |= 1 << (id % 64);
        }
        bits[0] &= !1;
        let mut before = [0u16; WORDS];
        let mut n = 0;
        for (b, w) in before.iter_mut().zip(&bits) {
            *b = n;
            n += w.count_ones() as u16;
        }
        Self { bits, before }
    }

    pub(crate) fn contains(&self, id: u16) -> bool {
        self.bits[id as usize / 64] >> (id % 64) & 1 != 0
    }

    /// 在用的旧 id 压缩后的 id。
    pub(crate) fn new_id(&self, id: u16) -> u16 {
        let w = id as usize / 64;
        let below = self.bits[w] & ((1u64 << (id % 64)) - 1);
        self.before[w] + below.count_ones() as u16 + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red(i: u8) -> Style {
        Style {
            fg: Color::indexed(i),
            ..Style::default()
        }
    }

    #[test]
    fn intern_dedups_and_fills() {
        let mut t = StyleTable::new();
        assert_eq!(t.intern(&Style::default()), Some(0));
        assert_eq!(t.intern(&red(1)), Some(1));
        assert_eq!(t.intern(&red(2)), Some(2));
        assert_eq!(t.intern(&red(1)), Some(1));
        assert_eq!(t.get(2), red(2));
        for i in 3..=INITIAL_STYLE_CAP {
            let s = Style {
                bg: Color::indexed(i as u8),
                fg: Color::indexed((i / 256) as u8),
                ..Style::default()
            };
            assert!(t.intern(&s).is_some(), "{i}");
        }
        assert_eq!(t.len(), INITIAL_STYLE_CAP);
        let extra = Style {
            underline_color: Color::indexed(9),
            ..Style::default()
        };
        assert_eq!(t.intern(&extra), None);
    }

    #[test]
    fn rebuild_keeps_used() {
        let mut t = StyleTable::new();
        for i in 1..=4 {
            t.intern(&red(i));
        }
        let used = UsedStyles::new([2, 4, 0].into_iter());
        t.retain(&used);
        assert_eq!((used.new_id(2), used.new_id(4)), (1, 2));
        assert!(!used.contains(0) && !used.contains(3));
        assert_eq!((t.len(), t.get(1), t.get(2)), (2, red(2), red(4)));
        assert_eq!(t.intern(&red(4)), Some(2));
    }
}
