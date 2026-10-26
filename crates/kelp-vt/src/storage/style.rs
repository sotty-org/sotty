//! 样式和页内的样式表。

use kelp_core::{CellFlags, Color};

use super::fxhash::FxHashMap;

/// 一种样式。`flags` 只用 kelp_core::CellFlags 里和样式有关的位（粗体、斜体、下划线样式……），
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

    /// 用 `keep` 里的样式重建表（按旧 id 顺序），返回旧 id → 新 id 的映射（下标是旧 id）。
    pub(crate) fn rebuild(&mut self, used: &[bool]) -> Vec<u16> {
        let mut remap = vec![0u16; self.styles.len() + 1];
        let old = std::mem::take(&mut self.styles);
        self.index.clear();
        for (i, style) in old.into_iter().enumerate() {
            if used.get(i + 1).copied().unwrap_or(false) {
                self.styles.push(style);
                let id = self.styles.len() as u16;
                self.index.insert(style, id);
                remap[i + 1] = id;
            }
        }
        if self.styles.len() * 4 > self.cap * 3 {
            self.cap = (self.cap * 2).min(MAX_STYLE_CAP);
        }
        remap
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

    /// 按桶数算的占用（`table_bytes`），给 `Terminal::memory_stats` 用。`used_bytes` 是 scrollback 字节
    /// 上限用的估算。
    pub(crate) fn capacity_bytes(&self) -> usize {
        self.styles.capacity() * size_of::<Style>() + super::table_bytes(&self.index)
    }

    /// 按登记的样式个数算的字节数，不按容量：页从 pool 拿回来时样式表清空但容量留着，按容量算的话，同样的
    /// 内容在重用的页和新页上记的账不一样（scrollback 的上限用它，见 `Page::bytes`）。
    pub(crate) fn used_bytes(&self) -> usize {
        self.styles.len() * (2 * size_of::<Style>() + size_of::<u16>() + 1)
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
        let remap = t.rebuild(&[false, false, true, false, true]);
        assert_eq!(remap, vec![0, 0, 1, 0, 2]);
        assert_eq!((t.len(), t.get(1), t.get(2)), (2, red(2), red(4)));
        assert_eq!(t.intern(&red(4)), Some(2));
    }
}
