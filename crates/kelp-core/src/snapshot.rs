//! 渲染快照：内核持锁时把变化写进来，渲染端放锁后再慢慢用。
//!
//! 约定（内核和渲染端都要遵守）：
//!
//! 1. **快照是视口的完整镜像**。每个 pane 一份，由渲染端持有、反复传给同一个终端的
//!    `TerminalCore::snapshot`。`rows` 的长度始终等于视口行数，没变的行保持上次的内容，
//!    所以渲染端可以随时根据自己的需要（选区、光标闪烁、悬停）重建任意一行。
//! 2. **damage 只由内核追加，由渲染端清除**。内核每次调用都把新的变化合并进 `damage`，
//!    渲染端把变化完整吸收（建实例、上传 GPU）之后调用 `Damage::clear`。没有 present 出去的帧
//!    （Occluded、Lost）也照常吸收；如果某一帧没来得及吸收，下一次快照会把变化累加上去，不会丢。
//! 3. **滚动先于脏行**。`damage.scroll_up = N` 表示从渲染端上次清除 damage 时的画面看，
//!    内容整体上移了 N 行（N < 0 为下移），`rows` 已经按同样的方式旋转过；之后凡是内容和
//!    "旧画面第 r + N 行"不同的第 r 行，一定在 `damage.rows` 里。
//!    - 整屏滚动：只有新露出的行不同。
//!    - 从第 1 行开始、不到最后一行的滚动区（DECSTBM，底部有状态栏）把行推进 scrollback 时也报
//!      scroll：滚动区底部的新行、滚动区下面转回原位的行都标脏。
//!    - 其他局部滚动区（不从第 1 行开始，或者没有 scrollback 的屏）不报 scroll，把区域里的行标脏。
//! 4. **快照和终端一一对应**。`source` 记录写入它的终端和次数；对不上时（新建的快照、
//!    换了终端），内核整份重写并报 `full`。
//! 5. **图片摆放整份重写**。`images` 有任何变化（包括报 scroll 的滚动带来的位置变化）时，内核整份重写
//!    这个列表并设置 `damage.images`；渲染端按 `ImageId` 缓存纹理，不再出现的 id 可以淘汰。

use crate::color::Palette;
use crate::grid::Row;
use crate::image::ImagePlacement;

/// 视口坐标，左上角是 (0, 0)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewPoint {
    pub row: u16,
    pub col: u16,
}

/// 按行号的位图。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowBits {
    words: Vec<u64>,
    len: usize,
}

impl RowBits {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|&w| w == 0)
    }

    /// 改变长度，并清空所有位。
    pub fn reset(&mut self, len: usize) {
        self.words.clear();
        self.words.resize(len.div_ceil(64), 0);
        self.len = len;
    }

    pub fn clear(&mut self) {
        self.words.iter_mut().for_each(|w| *w = 0);
    }

    pub fn set(&mut self, row: usize) {
        assert!(row < self.len, "行号 {row} 超出范围 {}", self.len);
        self.words[row / 64] |= 1 << (row % 64);
    }

    pub fn set_range(&mut self, rows: std::ops::Range<usize>) {
        rows.for_each(|r| self.set(r));
    }

    pub fn contains(&self, row: usize) -> bool {
        row < self.len && self.words[row / 64] & (1 << (row % 64)) != 0
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.len).filter(|&r| self.contains(r))
    }

    /// 内容上移 n 行（n < 0 为下移）：第 i 位变成原来的第 i + n 位，移出去的丢掉，空出来的补 0。
    fn shift_up(&mut self, n: i32) {
        let old = std::mem::take(&mut self.words);
        let len = self.len;
        self.words = vec![0; old.len()];
        for r in 0..len {
            let src = r as i64 + n as i64;
            if (0..len as i64).contains(&src)
                && old[src as usize / 64] & (1 << (src as usize % 64)) != 0
            {
                self.words[r / 64] |= 1 << (r % 64);
            }
        }
    }
}

/// 自渲染端上次清除以来，视口发生的变化。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Damage {
    /// 整份重建：尺寸变化、主屏和 alt screen 切换、调色板变化、RIS、累计滚动超过一屏。
    pub full: bool,
    /// 滚动的累计行数，正数为上移（哪些滚动会报见模块文档第 3 条）。`full` 时为 0。
    pub scroll_up: i32,
    /// 需要重建的行（已换算成当前坐标）。`full` 时不用看。
    pub rows: RowBits,
    /// `RenderSnapshot::images` 变了（增删、移动、滚动、换图）。
    pub images: bool,
}

impl Damage {
    pub fn is_empty(&self) -> bool {
        !self.full && !self.images && self.scroll_up == 0 && self.rows.is_empty()
    }

    /// 渲染端吸收完变化后调用。
    pub fn clear(&mut self) {
        self.full = false;
        self.images = false;
        self.scroll_up = 0;
        self.rows.clear();
    }

    pub fn mark_full(&mut self) {
        self.full = true;
        self.images = true;
        self.scroll_up = 0;
        self.rows.clear();
    }

    pub fn mark_row(&mut self, row: usize) {
        if !self.full {
            self.rows.set(row);
        }
    }

    /// 合并一次滚动。已有的脏行跟着平移，新露出的行标脏；累计超过一屏就退化成 `full`。
    /// 调用方还要负责把快照的 `rows` 做同样的旋转（见 `RenderSnapshot::scroll_rows`）。
    pub fn merge_scroll(&mut self, n: i32) {
        if self.full || n == 0 {
            return;
        }
        let len = self.rows.len() as i32;
        let total = self.scroll_up + n;
        if n.abs() >= len || total.abs() >= len {
            self.mark_full();
            return;
        }
        self.scroll_up = total;
        self.rows.shift_up(n);
        if n > 0 {
            self.rows.set_range((len - n) as usize..len as usize);
        } else {
            self.rows.set_range(0..(-n) as usize);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CursorSnapshot {
    pub point: ViewPoint,
    pub shape: CursorShape,
    pub blinking: bool,
    /// DECTCEM 打开，并且在视口内。
    pub visible: bool,
    /// 光标压在宽字符上，要画 2 格宽。
    pub wide: bool,
}

/// 视口坐标下的选区，两端都包含，`start <= end`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionSpan {
    pub start: ViewPoint,
    pub end: ViewPoint,
    /// 矩形选区。
    pub rectangular: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Primary,
    Alternate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Viewport {
    /// 视口底部离最新一行有多少行；0 表示跟随输出。
    pub display_offset: usize,
    /// scrollback 里有多少行（不含视口），给滚动条用。
    pub history: usize,
    /// 视口第一行的稳定编号（见 [`crate::GridPos`]），把搜索的匹配换成视口坐标用。不支持搜索的内核填 0。
    pub top: u64,
}

#[derive(Clone, Debug)]
pub struct RenderSnapshot {
    /// 写入这份快照的终端 id 和写入次数，由内核维护，其他人不要改。
    pub source: (u64, u64),
    pub cols: u16,
    pub rows_count: u16,
    pub damage: Damage,
    /// 视口的每一行，长度等于 `rows_count`。
    pub rows: Vec<Row>,
    pub cursor: CursorSnapshot,
    pub selection: Option<SelectionSpan>,
    pub palette: Palette,
    /// DECSCNM 整屏反显。
    pub reverse_video: bool,
    pub screen: Screen,
    pub viewport: Viewport,
    /// DEC 2026 同步更新中（还没收到 ESU，也没超时）。这时内核不写入任何东西，渲染端可以跳过这一帧。
    pub sync_held: bool,
    /// 视口里可见的图片摆放，按 (layer, z) 排好序。每次有变化时内核整份重写，并设置 `damage.images`。
    pub images: Vec<ImagePlacement>,
}

impl Default for RenderSnapshot {
    fn default() -> Self {
        Self {
            source: (0, 0),
            cols: 0,
            rows_count: 0,
            damage: Damage::default(),
            rows: Vec::new(),
            cursor: CursorSnapshot::default(),
            selection: None,
            palette: Palette::xterm(),
            reverse_video: false,
            screen: Screen::Primary,
            viewport: Viewport::default(),
            sync_held: false,
            images: Vec::new(),
        }
    }
}

impl RenderSnapshot {
    /// 改成 cols × rows，所有行清空并标记 `full`。内核在 resize 或 `source` 对不上时调用。
    pub fn reset(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows_count = rows;
        self.rows.resize_with(rows as usize, Row::default);
        self.rows.iter_mut().for_each(|r| r.reset(cols as usize));
        self.images.clear();
        self.damage.rows.reset(rows as usize);
        self.damage.mark_full();
    }

    /// 整屏上移 n 行（n < 0 为下移），同时更新 damage。新露出的行内容未定义，调用方必须重写。
    pub fn scroll_rows(&mut self, n: i32) {
        let len = self.rows.len() as i32;
        if n == 0 || len == 0 {
            return;
        }
        let k = n.rem_euclid(len) as usize;
        self.rows.rotate_left(k);
        self.damage.merge_scroll(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(d: &Damage) -> Vec<usize> {
        d.rows.iter().collect()
    }

    #[test]
    fn scroll_shifts_existing_damage() {
        let mut d = Damage::default();
        d.rows.reset(10);
        d.mark_row(5);
        d.merge_scroll(2);
        assert_eq!(d.scroll_up, 2);
        assert_eq!(rows(&d), vec![3, 8, 9]);
    }

    #[test]
    fn scroll_up_then_down_composes() {
        let mut d = Damage::default();
        d.rows.reset(10);
        d.merge_scroll(3);
        d.merge_scroll(-1);
        assert_eq!(d.scroll_up, 2);
        // 第一次露出的 7..10 下移 1 行变成 8..10（9 移出），再加上第二次露出的第 0 行。
        assert_eq!(rows(&d), vec![0, 8, 9]);
    }

    #[test]
    fn image_damage_is_tracked_and_cleared() {
        let mut d = Damage::default();
        d.rows.reset(4);
        assert!(d.is_empty());
        d.images = true;
        assert!(!d.is_empty());
        d.clear();
        assert!(d.is_empty() && !d.images);
        d.mark_full();
        assert!(d.images);
    }

    #[test]
    fn scroll_beyond_screen_is_full() {
        let mut d = Damage::default();
        d.rows.reset(10);
        d.merge_scroll(6);
        d.merge_scroll(4);
        assert!(d.full);
        assert_eq!(d.scroll_up, 0);
    }

    #[test]
    fn snapshot_rotation_matches_damage() {
        let mut s = RenderSnapshot::default();
        s.reset(2, 4);
        s.damage.clear();
        for (i, row) in s.rows.iter_mut().enumerate() {
            row.cells[0].ch = char::from(b'a' + i as u8);
        }
        s.scroll_rows(1);
        let chars: Vec<char> = s.rows.iter().map(|r| r.cells[0].ch).collect();
        assert_eq!(&chars[..3], &['b', 'c', 'd']);
        assert_eq!(rows(&s.damage), vec![3]);
    }
}
