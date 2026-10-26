//! 拖动 tab 调整顺序（`docs/design/kelp-shell.md` §4.1）。纯函数状态机，不碰窗口和 tab 列表：
//! app 在按下、移动、松开时把逻辑 pt 坐标和当时的 [`Layout`] 交进来，松开时按返回的
//! [`Release`] 去挪 tab。
//!
//! - 按下后移动不到 [`THRESHOLD`] 不算拖动：单击切换 tab 不受影响；
//! - 拖动时被拖的 tab 跟着指针（只沿排列方向），其他 tab 立即让出位置；
//! - 指针离开 tab 栏（竖排时是侧栏）时预览回到原位，这时松开就是取消；沿垂直于 tab 栏的方向
//!   离开超过 [`TEAR`]，或者沿排列方向越过 view 的边超过 [`TEAR`]，就拖出来了
//!   （[`TabDrag::torn`]），app 改走系统的拖动会话（kelp.h 的 BEGIN_TAB_DRAG）；
//! - 按 Esc（[`TabDrag::cancel`]）也是取消：tab 回到原位，直到松开都不再跟着指针。
//!
//! 系统拖动经过 tab 栏时的排法也在这里：从这个窗口拖出去的 tab 原位收起，指针所在的那一格
//! 让出来（[`Opening`]、[`gap_at`]、[`open_up`]）；指针在两端时自动滚动（[`edge_speed`]）。

use std::time::Duration;

use kelp_render::ui::Rect;

use crate::tabbar::{Layout, TabRects};

/// 按下后移动超过这么多（逻辑 pt）才算开始拖动。
pub const THRESHOLD: f32 = 4.0;

/// 拖动中沿垂直于 tab 栏的方向离开 tab 栏超过这么多（逻辑 pt），tab 就拖出来了。
pub const TEAR: f32 = 24.0;

/// 指针离 tab 露出区的一端不到这么多（逻辑 pt）时，tab 栏自动滚动。
pub const EDGE: f32 = 24.0;

/// 自动滚动最快的速度（逻辑 pt/s）：指针在露出区的端点上或者更外面时。越往里越慢，到
/// [`EDGE`] 处为 0。
pub const EDGE_SPEED: f32 = 600.0;

/// 自动滚动一步最多按这么长的时间算：两次之间隔得太久（主线程卡了）时不一下跳很远。
pub const EDGE_MAX_STEP: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq)]
pub struct TabDrag {
    from: usize,
    press: (f32, f32),
    pointer: (f32, f32),
    /// 按下时指针到被拖 tab 起点（沿排列方向）的距离，拖动时保持不变。
    grab: f32,
    dragging: bool,
    /// 按了 Esc：手势还没结束（鼠标还按着），但已经不算拖动。
    cancelled: bool,
}

/// 松开时该做什么。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    /// 没拖起来，就是一次单击（切换已经在按下时做了）。
    Click,
    /// 把 `from` 挪到 `to`。
    Move { from: usize, to: usize },
    /// 拖到了 tab 栏外面，或者放回了原位：什么也不做。
    Cancel,
}

impl TabDrag {
    /// 在第 `from` 个 tab 上按下。
    pub fn press(layout: &Layout, from: usize, x: f32, y: f32) -> Self {
        let start = layout
            .tabs
            .get(from)
            .map_or(0.0, |t| along(layout, t.tab.x, t.tab.y));
        TabDrag {
            from,
            press: (x, y),
            pointer: (x, y),
            grab: along(layout, x, y) - start,
            dragging: false,
            cancelled: false,
        }
    }

    /// 指针移动了。返回这次移动是不是归拖动管（已经在拖、这一下开始拖，或者拖动被取消了
    /// 但鼠标还没松开），是的话 app 不再拿它更新悬停。
    pub fn moved(&mut self, x: f32, y: f32) -> bool {
        self.pointer = (x, y);
        if self.cancelled {
            return true;
        }
        if !self.dragging {
            let (dx, dy) = (x - self.press.0, y - self.press.1);
            self.dragging = dx.hypot(dy) >= THRESHOLD;
        }
        self.dragging
    }

    /// 被拖的 tab 现在的位置。按下之后前面的 tab 关掉了，下标要跟着改（app 按 TabId 找）。
    pub fn with_from(self, from: usize) -> Self {
        TabDrag { from, ..self }
    }

    pub fn dragging(&self) -> bool {
        self.dragging && !self.cancelled
    }

    /// 拖动被 Esc 取消了，鼠标可能还按着。
    pub fn cancelled(&self) -> bool {
        self.cancelled
    }

    /// 取消拖动（Esc）：tab 回到原位，松开时什么也不做。还没拖起来时不算数，返回 false。
    pub fn cancel(&mut self) -> bool {
        let was = self.dragging();
        self.cancelled |= was;
        was
    }

    pub fn from(&self) -> usize {
        self.from
    }

    /// 拖出来了：在拖（没被 Esc 取消），指针沿垂直于 tab 栏的方向离开 tab 栏超过 [`TEAR`]
    /// （上方的 tab 栏看上下，侧栏看左右），或者沿排列方向越过 `view`（整个 view，逻辑 pt）的边
    /// 超过 [`TEAR`]（用户 10-25 定：侧栏第一个 tab 往上拖要能拖出来）。在 view 里沿排列方向越过
    /// 列表的两头不算，照旧排序、自动滚动。
    pub fn torn(&self, layout: &Layout, view: Rect) -> bool {
        if !self.dragging() {
            return false;
        }
        let (x, y) = self.pointer;
        let b = layout.bar;
        let (across, along) = if layout.vertical {
            ((x, b.x, b.x + b.w), (y, view.y, view.y + view.h))
        } else {
            ((y, b.y, b.y + b.h), (x, view.x, view.x + view.w))
        };
        let out = |(p, lo, hi): (f32, f32, f32)| p < lo - TEAR || p > hi + TEAR;
        out(across) || out(along)
    }

    /// 被拖的 tab 跟着指针画的话在哪：原位的整块 tab 挪过指针从按下以来移动的距离，两个方向都
    /// 跟（拖出来以后不再夹在 tab 栏里）。拖动图像从这里开始，指针在图像里的位置和按下时一样。
    pub fn follow_rect(&self, layout: &Layout) -> Option<Rect> {
        let t = layout.tabs.get(self.from)?.tab;
        let (dx, dy) = (self.pointer.0 - self.press.0, self.pointer.1 - self.press.1);
        Some(Rect::new(t.x + dx, t.y + dy, t.w, t.h))
    }

    /// 被拖的 tab 现在的起点（沿排列方向，逻辑 pt）：指针的位置减去按下时指针到 tab 起点的距离。
    /// 没在拖、指针在 tab 栏外面（松开就是取消）时为 None。分组的侧栏按它找落点
    /// （[`crate::group_drag::target`]）。
    pub fn lead(&self, layout: &Layout) -> Option<f32> {
        (self.dragging() && contains(layout.bar, self.pointer))
            .then(|| along(layout, self.pointer.0, self.pointer.1) - self.grab)
    }

    /// 现在松开的话，被拖的 tab 会落到哪个位置。指针在 tab 栏外面时是原位。
    pub fn target(&self, layout: &Layout) -> usize {
        let count = layout.tabs.len();
        if !self.dragging() || count == 0 || !contains(layout.bar, self.pointer) {
            return self.from;
        }
        let first = &layout.tabs[0].tab;
        let item = length(layout, first);
        if item <= 0.0 {
            return self.from;
        }
        // 被拖的 tab 的中点越过哪个位置，就落在哪个位置。
        let center = along(layout, self.pointer.0, self.pointer.1) - self.grab + item / 2.0;
        let slot = ((center - along(layout, first.x, first.y)) / item).floor();
        slot.clamp(0.0, (count - 1) as f32) as usize
    }

    /// 要标出来的落脚点：现在松开的话 tab 会落到的位置。落回原位也标，让用户知道松开不会动；
    /// 没在拖、指针在 tab 栏外面（松开就是取消）时没有。
    pub fn drop_slot(&self, layout: &Layout) -> Option<usize> {
        let in_bar = contains(layout.bar, self.pointer);
        (self.dragging() && self.from < layout.tabs.len() && in_bar).then(|| self.target(layout))
    }

    pub fn release(&self, layout: &Layout) -> Release {
        if self.cancelled {
            return Release::Cancel;
        }
        if !self.dragging {
            return Release::Click;
        }
        let to = self.target(layout);
        if to == self.from {
            Release::Cancel
        } else {
            Release::Move {
                from: self.from,
                to,
            }
        }
    }

    /// 拖动中的样子：其他 tab 让出位置，被拖的 tab 跟着指针，夹在露出来的区域里。下标还是
    /// 原来的顺序，只是位置变了；没在拖时原样返回。
    pub fn arrange(&self, layout: &Layout) -> Layout {
        let mut out = layout.clone();
        let count = layout.tabs.len();
        if !self.dragging() || self.from >= count {
            return out;
        }
        let to = self.target(layout);
        let item = length(layout, &layout.tabs[0].tab);
        for (i, rects) in out.tabs.iter_mut().enumerate() {
            let slot = if i == self.from {
                continue;
            } else if self.from < to && (self.from + 1..=to).contains(&i) {
                i - 1
            } else if to < self.from && (to..self.from).contains(&i) {
                i + 1
            } else {
                i
            };
            *rects = shift(layout, rects, (slot as f32 - i as f32) * item);
        }
        out.tabs[self.from] = self.pinned(layout);
        out
    }

    /// 拖动中被拖的 tab 画在哪：跟着指针，夹在露出来的区域里；指针在 tab 栏外面时在原位。
    /// `layout` 是没让位的布局。
    pub fn pinned(&self, layout: &Layout) -> TabRects {
        let original = &layout.tabs[self.from];
        let here = along(layout, original.tab.x, original.tab.y);
        let wanted = self.lead(layout).unwrap_or(here);
        let item = length(layout, &original.tab);
        let area = layout.area;
        let (lo, hi) = if layout.vertical {
            (area.y, area.y + area.h - item)
        } else {
            (area.x, area.x + area.w - item)
        };
        let to_pos = wanted.min(hi).max(lo);
        shift(layout, original, to_pos - here)
    }
}

/// 系统拖动经过时一个窗口的 tab 栏怎么排。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Opening {
    /// 一共几个 tab，包括拖出去的那个。
    pub count: usize,
    /// 从这个窗口拖出去、原位收起的 tab（不占格子）。
    pub out: Option<usize>,
    /// 让出来的空位：插在看得见的 tab 里的第几个前面（0..=看得见的个数）。
    pub gap: Option<usize>,
}

impl Opening {
    /// 看得见的 tab 有几个。
    pub fn visible(&self) -> usize {
        self.count - usize::from(self.out.is_some_and(|i| i < self.count))
    }

    /// tab 栏上排几格：看得见的 tab，加上空位。
    pub fn slots(&self) -> usize {
        self.visible() + usize::from(self.gap.is_some())
    }

    /// 空位换成挪动之前的完整列表里的位置（kelp.h 的 `kelp_window_drop_hover`）：插在第几个
    /// tab 前面，收起的 tab 也算。落在收起的 tab 原来那一格就是它自己的位置，不动。
    pub fn index(&self, gap: usize) -> usize {
        match self.out {
            Some(out) if gap > out => gap + 1,
            _ => gap,
        }
    }
}

/// 系统拖动经过 tab 栏时空位落在第几格：`slotted` 是按 [`Opening::slots`] 排的布局（空位也算
/// 一格），指针在哪一格就是哪一格，两头之外算第一格、最后一格。格子数不随空位的位置变，所以
/// 指针不动时空位不会来回跳。指针不在 tab 栏上、侧栏折叠了（tab 栏看不见）时为 None。
pub fn gap_at(slotted: &Layout, x: f32, y: f32) -> Option<usize> {
    if slotted.collapsed || !contains(slotted.bar, (x, y)) {
        return None;
    }
    let first = &slotted.tabs.first()?.tab;
    let item = length(slotted, first);
    if item <= 0.0 {
        return Some(0);
    }
    let slot = ((along(slotted, x, y) - along(slotted, first.x, first.y)) / item).floor();
    Some(slot.clamp(0.0, (slotted.tabs.len() - 1) as f32) as usize)
}

/// 按 `opening` 排的 tab 栏：`slotted` 是按 [`Opening::slots`] 排好的格子，看得见的 tab 按原来的
/// 顺序依次放进去，跳过空位那一格。收起的 tab 宽度（竖排是高度）为 0，放在它前后两个 tab
/// 之间，点不到；返回的布局还是 `opening.count` 个 tab，下标和 tab 列表一样。
pub fn open_up(slotted: &Layout, opening: Opening) -> Layout {
    let mut out = slotted.clone();
    let slots = &slotted.tabs;
    let mut visible = 0;
    out.tabs = (0..opening.count)
        .map(|i| {
            let slot = visible + usize::from(opening.gap.is_some_and(|g| g <= visible));
            if opening.out == Some(i) {
                return collapsed(slotted, slots, slot);
            }
            visible += 1;
            slots
                .get(slot)
                .copied()
                .unwrap_or_else(|| collapsed(slotted, slots, slot))
        })
        .collect();
    out
}

/// 空位那一格的矩形（没让位时的位置，画虚线框）。
pub fn gap_rect(slotted: &Layout, gap: usize) -> Option<Rect> {
    slotted.tabs.get(gap).map(|t| t.tab)
}

/// 宽度（竖排是高度）为 0 的 tab，放在第 `slot` 格的开头；没有这一格时放在最后一格的末尾。
fn collapsed(layout: &Layout, slots: &[TabRects], slot: usize) -> TabRects {
    let at = |r: Rect, start: bool| {
        let (x, y) = if layout.vertical {
            (r.x, if start { r.y } else { r.y + r.h })
        } else {
            (if start { r.x } else { r.x + r.w }, r.y)
        };
        let (w, h) = if layout.vertical {
            (r.w, 0.0)
        } else {
            (0.0, r.h)
        };
        crate::tabbar::tab_rects(Rect::new(x, y, w, h))
    };
    match (slots.get(slot), slots.last()) {
        (Some(t), _) => at(t.tab, true),
        (None, Some(t)) => at(t.tab, false),
        (None, None) => at(layout.area, true),
    }
}

/// 指针在 `(x, y)` 时 tab 栏自动滚动的速度（逻辑 pt/s，正数往后翻，见 [`tabbar::scrolled`]）：
/// 在 tab 栏上、离露出区的一端不到 [`EDGE`] 时，越近越快，在端点外（横排的加号上、竖排的头部
/// 里）最快；那一头已经滚到底时为 0。其余都是 0。
///
/// [`tabbar::scrolled`]: crate::tabbar::scrolled
pub fn edge_speed(layout: &Layout, x: f32, y: f32) -> f32 {
    // 头尾按画出来的行找：分组的侧栏里有组标题，下标的顺序也不是行的顺序，藏起来的 tab 没有大小。
    let rows = layout
        .tabs
        .iter()
        .map(|t| t.tab)
        .chain(layout.headers.iter().copied())
        .filter(|r| length(layout, r) > 0.0);
    let (start, end) = rows.fold((f32::MAX, f32::MIN), |(lo, hi), r| {
        let at = along(layout, r.x, r.y);
        (lo.min(at), hi.max(at + length(layout, &r)))
    });
    if start > end || layout.collapsed || !contains(layout.bar, (x, y)) {
        return 0.0;
    }
    let a = layout.area;
    let (p, lo, hi) = if layout.vertical {
        (y, a.y, a.y + a.h)
    } else {
        (x, a.x, a.x + a.w)
    };
    // 露出区两头外面还有没有 tab：留一点余量，免得浮点误差让它在底上来回抖。
    let speed = |dist: f32| EDGE_SPEED * ((EDGE - dist) / EDGE).clamp(0.0, 1.0);
    if p - lo < EDGE && start < lo - 0.5 {
        -speed(p - lo)
    } else if hi - p < EDGE && end > hi + 0.5 {
        speed(hi - p)
    } else {
        0.0
    }
}

/// 沿排列方向的坐标：横排是 x，竖排是 y。
fn along(layout: &Layout, x: f32, y: f32) -> f32 {
    if layout.vertical { y } else { x }
}

fn length(layout: &Layout, r: &Rect) -> f32 {
    if layout.vertical { r.h } else { r.w }
}

fn shift(layout: &Layout, rects: &TabRects, by: f32) -> TabRects {
    let (dx, dy) = if layout.vertical {
        (0.0, by)
    } else {
        (by, 0.0)
    };
    let m = |r: Rect| Rect::new(r.x + dx, r.y + dy, r.w, r.h);
    TabRects {
        tab: m(rects.tab),
        title: m(rects.title),
        slot: m(rects.slot),
    }
}

fn contains(r: Rect, (x, y): (f32, f32)) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabbar;

    const H: f32 = 32.0;
    /// 竖排时第一行 tab 的顶边：头部再加节标题那一行。
    const TOP: f32 = H + tabbar::SECTION_HEIGHT;

    /// 横排 5 个 tab，每个 100 pt 宽，从 x = 0 开始。
    fn row() -> Layout {
        // 5 × 100 + 加号，正好每个 100。
        tabbar::layout(Rect::new(0.0, 0.0, 500.0 + 34.0, H), 0.0, 5, 0.0)
    }

    fn column() -> Layout {
        tabbar::layout_vertical(Rect::new(0.0, 0.0, 220.0, 640.0), H, 0.0, 5, 0.0)
    }

    #[test]
    fn small_moves_are_a_click() {
        let l = row();
        assert_eq!(l.tabs[1].tab.x, 100.0);
        let mut d = TabDrag::press(&l, 1, 150.0, 16.0);
        assert!(!d.moved(152.0, 18.0), "under the threshold");
        assert_eq!(d.release(&l), Release::Click);
        assert_eq!(d.arrange(&l), l);
    }

    #[test]
    fn dragging_right_moves_past_the_neighbors() {
        let l = row();
        let mut d = TabDrag::press(&l, 1, 150.0, 16.0);
        assert!(d.moved(160.0, 16.0));
        // 抓的是 tab 中间：中点在 160，还在原位
        assert_eq!(d.target(&l), 1);
        // 中点到 300 以后落在第 3 个位置
        d.moved(310.0, 16.0);
        assert_eq!(d.target(&l), 3);
        let a = d.arrange(&l);
        // 2、3 往左让出一格，0、4 不动，被拖的跟着指针
        assert_eq!(a.tabs[2].tab.x, 100.0);
        assert_eq!(a.tabs[3].tab.x, 200.0);
        assert_eq!(a.tabs[0].tab.x, 0.0);
        assert_eq!(a.tabs[4].tab.x, 400.0);
        assert_eq!(a.tabs[1].tab.x, 260.0);
        assert_eq!(
            a.tabs[1].slot.x - a.tabs[1].tab.x,
            l.tabs[1].slot.x - l.tabs[1].tab.x
        );
        assert_eq!(d.release(&l), Release::Move { from: 1, to: 3 });
    }

    #[test]
    fn dragging_left_and_clamping_at_the_ends() {
        let l = row();
        let mut d = TabDrag::press(&l, 3, 350.0, 16.0);
        d.moved(-500.0, 16.0);
        // 指针在栏外（x < 0）：预览回到原位，松开取消
        assert_eq!(d.target(&l), 3);
        assert_eq!(d.release(&l), Release::Cancel);
        d.moved(20.0, 16.0);
        assert_eq!(d.target(&l), 0);
        let a = d.arrange(&l);
        assert_eq!(a.tabs[0].tab.x, 100.0);
        assert_eq!(a.tabs[2].tab.x, 300.0);
        assert_eq!(a.tabs[3].tab.x, 0.0, "clamped to the start of the area");
        assert_eq!(d.release(&l), Release::Move { from: 3, to: 0 });
        // 拖到最右边
        let mut d = TabDrag::press(&l, 0, 50.0, 16.0);
        d.moved(520.0, 16.0);
        assert_eq!(d.target(&l), 4);
        assert_eq!(d.arrange(&l).tabs[0].tab.x, 400.0);
    }

    #[test]
    fn leaving_the_bar_cancels() {
        let l = row();
        let mut d = TabDrag::press(&l, 1, 150.0, 16.0);
        d.moved(270.0, 16.0);
        assert_eq!(d.target(&l), 2);
        // 拖到网格上
        d.moved(270.0, 200.0);
        assert_eq!(d.target(&l), 1);
        assert_eq!(d.arrange(&l), l, "preview shows the original order");
        assert_eq!(d.release(&l), Release::Cancel);
    }

    #[test]
    fn a_closed_tab_before_the_dragged_one_shifts_it() {
        let l = row();
        let mut d = TabDrag::press(&l, 2, 250.0, 16.0);
        d.moved(255.0, 16.0);
        // 第 0 个关掉了：被拖的现在是第 1 个，还剩 4 个
        let l4 = tabbar::layout(Rect::new(0.0, 0.0, 400.0 + 34.0, H), 0.0, 4, 0.0);
        let d = d.with_from(1);
        assert_eq!(d.from(), 1);
        assert!(d.dragging());
        assert_eq!(d.target(&l4), 2, "pointer is over the third slot");
        assert_eq!(d.arrange(&l4).tabs[0], l4.tabs[0]);
    }

    #[test]
    fn the_drop_slot_follows_the_target_and_hides_outside_the_bar() {
        let l = row();
        let mut d = TabDrag::press(&l, 1, 150.0, 16.0);
        d.moved(152.0, 16.0);
        assert_eq!(d.drop_slot(&l), None, "a click shows no slot");
        d.moved(160.0, 16.0);
        assert_eq!(d.drop_slot(&l), Some(1), "back where it was");
        d.moved(310.0, 16.0);
        assert_eq!(d.drop_slot(&l), Some(3));
        d.moved(310.0, 200.0);
        assert_eq!(d.drop_slot(&l), None, "outside the bar");
        let c = column();
        let mut d = TabDrag::press(&c, 0, 100.0, H + 10.0);
        d.moved(100.0, H + 2.0 * tabbar::ROW_HEIGHT + 10.0);
        assert_eq!(d.drop_slot(&c), Some(2));
        d.moved(400.0, H + 2.0 * tabbar::ROW_HEIGHT + 10.0);
        assert_eq!(d.drop_slot(&c), None, "off the sidebar");
    }

    #[test]
    fn escape_cancels_until_the_button_is_released() {
        let l = row();
        let mut d = TabDrag::press(&l, 1, 150.0, 16.0);
        assert!(!d.cancel(), "not dragging yet");
        d.moved(310.0, 16.0);
        assert!(d.cancel());
        assert!(!d.dragging());
        assert_eq!(d.drop_slot(&l), None);
        assert_eq!(d.arrange(&l), l, "back to the original order");
        assert!(d.moved(320.0, 16.0), "later moves still belong to the drag");
        assert!(!d.dragging(), "and do not restart it");
        assert_eq!(d.release(&l), Release::Cancel);
    }

    #[test]
    fn vertical_drag_moves_rows() {
        let l = column();
        let row_y = |i: usize| TOP + i as f32 * tabbar::ROW_HEIGHT;
        assert_eq!(l.tabs[0].tab.y, row_y(0));
        let mut d = TabDrag::press(&l, 0, 100.0, row_y(0) + 10.0);
        // 横着拖不改变顺序
        d.moved(180.0, row_y(0) + 10.0);
        assert!(d.dragging());
        assert_eq!(d.target(&l), 0);
        d.moved(100.0, row_y(2) + 10.0);
        assert_eq!(d.target(&l), 2);
        let a = d.arrange(&l);
        assert_eq!(a.tabs[1].tab.y, row_y(0));
        assert_eq!(a.tabs[2].tab.y, row_y(1));
        assert_eq!(a.tabs[0].tab.y, row_y(2));
        assert_eq!(a.tabs[0].tab.x, l.tabs[0].tab.x, "stays in the sidebar");
        // 拖到侧栏外（网格上）取消
        d.moved(400.0, row_y(2) + 10.0);
        assert_eq!(d.release(&l), Release::Cancel);
    }

    /// 竖排往上拖过了头：被拖的行停在节标题那一行的下沿，不伸进节标题行，也不压到头部。
    #[test]
    fn vertical_drag_stops_below_the_section_row() {
        let l = column();
        let row_y = |i: usize| TOP + i as f32 * tabbar::ROW_HEIGHT;
        let mut d = TabDrag::press(&l, 2, 100.0, row_y(2) + 10.0);
        d.moved(100.0, H + 2.0);
        assert!(d.dragging());
        assert_eq!(d.pinned(&l).tab.y, TOP, "on the section row");
        d.moved(100.0, 5.0);
        assert_eq!(d.pinned(&l).tab.y, TOP, "in the header");
    }

    /// 拖出来：垂直于 tab 栏的方向离开 tab 栏超过 TEAR（横排看上下，竖排看左右），或者沿排列方向
    /// 越过 view 的边超过 TEAR。在 view 里沿排列方向越过列表两头、没拖起来、被 Esc 取消了都不算。
    #[test]
    fn tearing_off_needs_to_leave_across_the_bar() {
        let l = row();
        let view = Rect::new(0.0, 0.0, 800.0, 600.0);
        let mut d = TabDrag::press(&l, 1, 150.0, 16.0);
        d.moved(152.0, 18.0);
        assert!(!d.torn(&l, view), "not dragging yet");
        d.moved(150.0, H + TEAR);
        assert!(d.dragging());
        assert!(!d.torn(&l, view), "exactly TEAR below");
        d.moved(150.0, H + TEAR + 0.5);
        assert!(d.torn(&l, view));
        d.moved(150.0, -TEAR - 0.5);
        assert!(d.torn(&l, view), "above the bar");
        d.moved(700.0, 16.0);
        assert!(
            !d.torn(&l, view),
            "past the end of the bar, inside the view"
        );
        d.moved(800.0 + TEAR, 16.0);
        assert!(!d.torn(&l, view), "exactly TEAR right of the view");
        d.moved(800.0 + TEAR + 0.5, 16.0);
        assert!(d.torn(&l, view), "out of the view on the right");
        d.moved(-TEAR - 0.5, 16.0);
        assert!(d.torn(&l, view), "out of the view on the left");
        d.moved(-TEAR, 16.0);
        assert!(!d.torn(&l, view), "exactly TEAR left of the view");
        d.moved(150.0, H + 100.0);
        assert!(d.cancel());
        assert!(!d.torn(&l, view), "cancelled");

        let c = column();
        let view = Rect::new(0.0, 0.0, 900.0, 640.0);
        let mut d = TabDrag::press(&c, 0, 100.0, H + 10.0);
        d.moved(100.0, 630.0);
        assert!(d.dragging());
        assert!(!d.torn(&c, view), "down the column, inside the view");
        d.moved(100.0, 0.0);
        assert!(!d.torn(&c, view), "up past the first tab, inside the view");
        d.moved(100.0, -TEAR);
        assert!(!d.torn(&c, view), "exactly TEAR above the view");
        d.moved(100.0, -TEAR - 0.5);
        assert!(d.torn(&c, view), "out of the view at the top");
        d.moved(100.0, 640.0 + TEAR + 0.5);
        assert!(d.torn(&c, view), "out of the view at the bottom");
        d.moved(220.0 + TEAR + 1.0, H + 10.0);
        assert!(d.torn(&c, view));
        d.moved(-TEAR - 1.0, H + 10.0);
        assert!(d.torn(&c, view), "left of the sidebar");
    }

    /// 拖出来时的矩形：整块 tab 跟着指针，两个方向都跟。
    #[test]
    fn the_follow_rect_moves_with_the_pointer() {
        let l = row();
        let mut d = TabDrag::press(&l, 1, 150.0, 16.0);
        d.moved(170.0, 90.0);
        assert_eq!(d.follow_rect(&l), Some(Rect::new(120.0, 74.0, 100.0, H)));
        assert_eq!(d.clone().with_from(9).follow_rect(&l), None);
    }

    /// 空位：指针在哪一格就是哪一格，两头之外算第一格、最后一格；不在 tab 栏上、侧栏折叠时
    /// 没有。
    #[test]
    fn the_gap_is_the_slot_under_the_pointer() {
        let l = row();
        assert_eq!(gap_at(&l, 0.0, 16.0), Some(0));
        assert_eq!(gap_at(&l, 99.0, 16.0), Some(0));
        assert_eq!(gap_at(&l, 100.0, 16.0), Some(1));
        assert_eq!(gap_at(&l, 499.0, 16.0), Some(4));
        assert_eq!(gap_at(&l, 520.0, 16.0), Some(4), "over the plus");
        assert_eq!(gap_at(&l, 260.0, H + 1.0), None, "below the bar");
        let c = column();
        let row_y = |i: usize| TOP + i as f32 * tabbar::ROW_HEIGHT;
        assert_eq!(gap_at(&c, 100.0, 5.0), Some(0), "in the header");
        assert_eq!(gap_at(&c, 100.0, H + 5.0), Some(0), "on the section row");
        assert_eq!(gap_at(&c, 100.0, row_y(2) + 1.0), Some(2));
        assert_eq!(gap_at(&c, 100.0, 639.0), Some(4), "below the last row");
        assert_eq!(gap_at(&c, 300.0, row_y(2)), None, "off the sidebar");
        let collapsed = Layout {
            collapsed: true,
            ..c
        };
        assert_eq!(gap_at(&collapsed, 100.0, row_y(2)), None);
    }

    /// 横排 `n` 格，每格 100 pt 宽。
    fn slots(n: usize) -> Layout {
        tabbar::layout(Rect::new(0.0, 0.0, 100.0 * n as f32 + 34.0, H), 0.0, n, 0.0)
    }

    /// 看得见的 tab 依次放进格子，跳过空位；收起的 tab 宽度为 0，夹在前后两个之间，点不到。
    /// 空位换成完整列表里的位置时算上收起的 tab。
    #[test]
    fn open_up_skips_the_gap_and_collapses_the_torn_tab() {
        let xs = |l: &Layout| l.tabs.iter().map(|t| t.tab.x).collect::<Vec<_>>();
        let o = Opening {
            count: 4,
            out: None,
            gap: Some(2),
        };
        assert_eq!((o.visible(), o.slots()), (4, 5));
        let a = open_up(&slots(5), o);
        assert_eq!(xs(&a), [0.0, 100.0, 300.0, 400.0]);
        assert_eq!(a.plus, slots(5).plus);
        assert_eq!(
            a.tabs[2],
            tabbar::tab_rects(Rect::new(300.0, 0.0, 100.0, H))
        );
        assert_eq!(
            (0..=4).map(|g| o.index(g)).collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );

        // 源窗口：第 1 个收起，空位在看得见的第 3 个前面。
        let o = Opening {
            count: 5,
            out: Some(1),
            gap: Some(3),
        };
        assert_eq!((o.visible(), o.slots()), (4, 5));
        let a = open_up(&slots(5), o);
        assert_eq!(xs(&a), [0.0, 100.0, 100.0, 200.0, 400.0]);
        assert_eq!(a.tabs[1].tab.w, 0.0);
        assert_eq!(tabbar::hit(&a, 100.0, 16.0), Some(tabbar::Hit::Tab(2)));
        // 0 和 1 都在它自己前后，不动；越过它以后加一。
        assert_eq!(
            (0..=4).map(|g| o.index(g)).collect::<Vec<_>>(),
            [0, 1, 3, 4, 5]
        );

        // 收起最后一个、没有空位：放在最后一格的末尾。
        let o = Opening {
            count: 3,
            out: Some(2),
            gap: None,
        };
        let a = open_up(&slots(2), o);
        assert_eq!(xs(&a), [0.0, 100.0, 200.0]);
        assert_eq!(a.tabs[2].tab.w, 0.0);

        // 竖排：收起的高度为 0。
        let c = tabbar::layout_vertical(Rect::new(0.0, 0.0, 220.0, 640.0), H, 0.0, 2, 0.0);
        let a = open_up(
            &c,
            Opening {
                count: 3,
                out: Some(0),
                gap: None,
            },
        );
        assert_eq!(a.tabs[0].tab, Rect::new(0.0, TOP, 220.0, 0.0));
        assert_eq!(a.tabs[1].tab, c.tabs[0].tab);
        assert_eq!(gap_rect(&c, 1), Some(c.tabs[1].tab));
        assert_eq!(gap_rect(&c, 2), None);
    }

    /// 自动滚动：在两端 EDGE 以内越近越快，端点外最快，那一头滚到底了不滚，不在栏上不滚。
    #[test]
    fn the_edges_scroll_only_where_there_is_more() {
        // 20 个 tab 放不下，每个 MIN_TAB_WIDTH。
        let bar = Rect::new(0.0, 0.0, 534.0, H);
        let start = tabbar::layout(bar, 0.0, 20, 0.0);
        let end = tabbar::layout(bar, 0.0, 20, 1.0e6);
        let middle = tabbar::layout(bar, 0.0, 20, 500.0);
        let hi = start.area.x + start.area.w;
        assert_eq!(edge_speed(&start, 5.0, 16.0), 0.0, "already at the start");
        assert_eq!(edge_speed(&start, hi - 12.0, 16.0), EDGE_SPEED / 2.0);
        assert_eq!(
            edge_speed(&start, hi + 10.0, 16.0),
            EDGE_SPEED,
            "over the plus"
        );
        assert_eq!(edge_speed(&start, hi - EDGE, 16.0), 0.0);
        assert_eq!(edge_speed(&end, hi - 1.0, 16.0), 0.0, "already at the end");
        assert_eq!(edge_speed(&end, 0.0, 16.0), -EDGE_SPEED);
        assert_eq!(edge_speed(&middle, 6.0, 16.0), -EDGE_SPEED * 0.75);
        assert_eq!(edge_speed(&middle, 6.0, H + 1.0), 0.0, "off the bar");
        assert_eq!(edge_speed(&row(), 1.0, 16.0), 0.0, "everything fits");
        assert_eq!(
            edge_speed(&tabbar::layout(bar, 0.0, 0, 0.0), 1.0, 16.0),
            0.0,
            "no tabs"
        );
        // 收起、藏起来的 tab 没有大小，不算头尾：不管它的矩形摆在哪，放得下时都不滚。
        let mut hidden = row();
        let last = hidden.tabs.len() - 1;
        let far = hidden.area.x + hidden.area.w + 1000.0;
        hidden.tabs[last].tab = Rect::new(far, 0.0, 0.0, H);
        let hi = hidden.area.x + hidden.area.w;
        assert_eq!(edge_speed(&hidden, hi - 1.0, 16.0), 0.0, "a folded tab");
        hidden.tabs[last].tab = Rect::new(-1000.0, 0.0, 0.0, H);
        assert_eq!(edge_speed(&hidden, 1.0, 16.0), 0.0);
        // 竖排：头部里往前滚；滚到头、滚到底时那一头不滚（不再要帧）。
        let side = Rect::new(0.0, 0.0, 220.0, 300.0);
        let col = tabbar::layout_vertical(side, H, 0.0, 30, 100.0);
        assert_eq!(edge_speed(&col, 100.0, 5.0), -EDGE_SPEED);
        assert_eq!(edge_speed(&col, 100.0, 299.0), EDGE_SPEED * (23.0 / 24.0));
        let top = tabbar::layout_vertical(side, H, 0.0, 30, 0.0);
        assert_eq!(edge_speed(&top, 100.0, 5.0), 0.0, "already at the top");
        assert_eq!(edge_speed(&top, 100.0, 299.0), EDGE_SPEED * (23.0 / 24.0));
        let bottom = tabbar::layout_vertical(side, H, 0.0, 30, 1.0e6);
        assert_eq!(
            edge_speed(&bottom, 100.0, 299.0),
            0.0,
            "already at the bottom"
        );
        assert_eq!(edge_speed(&bottom, 100.0, 5.0), -EDGE_SPEED);
    }
}
