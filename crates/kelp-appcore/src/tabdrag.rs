//! 拖动 tab 调整顺序（`docs/design/kelp-shell.md` §4.1）。纯函数状态机，不碰窗口和 tab 列表：
//! app 在按下、移动、松开时把逻辑 pt 坐标和当时的 [`Layout`] 交进来，松开时按返回的
//! [`Release`] 去挪 tab。
//!
//! - 按下后移动不到 [`THRESHOLD`] 不算拖动：单击切换 tab 不受影响；
//! - 拖动时被拖的 tab 跟着指针（只沿排列方向），其他 tab 立即让出位置；
//! - 指针离开 tab 栏（竖排时是侧栏）时预览回到原位，这时松开就是取消；沿垂直于 tab 栏的方向
//!   离开超过 [`TEAR`] 就拖出来了（[`TabDrag::torn`]），app 改走系统的拖动会话（kelp.h 的
//!   BEGIN_TAB_DRAG）；
//! - 按 Esc（[`TabDrag::cancel`]）也是取消：tab 回到原位，直到松开都不再跟着指针。
//!
//! 拖放经过 tab 栏时落在哪一格（[`insertion`]）、指针在两端时自动滚动（[`edge_speed`]）也在这里。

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
    /// （上方的 tab 栏看上下，侧栏看左右）。沿排列方向跑出去不算。
    pub fn torn(&self, layout: &Layout) -> bool {
        if !self.dragging() {
            return false;
        }
        let (x, y) = self.pointer;
        let b = layout.bar;
        let (p, lo, hi) = if layout.vertical {
            (x, b.x, b.x + b.w)
        } else {
            (y, b.y, b.y + b.h)
        };
        p < lo - TEAR || p > hi + TEAR
    }

    /// 被拖的 tab 跟着指针画的话在哪：原位的整块 tab 挪过指针从按下以来移动的距离，两个方向都
    /// 跟（拖出来以后不再夹在 tab 栏里）。拖动图像从这里开始，指针在图像里的位置和按下时一样。
    pub fn follow_rect(&self, layout: &Layout) -> Option<Rect> {
        let t = layout.tabs.get(self.from)?.tab;
        let (dx, dy) = (self.pointer.0 - self.press.0, self.pointer.1 - self.press.1);
        Some(Rect::new(t.x + dx, t.y + dy, t.w, t.h))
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
        let original = &layout.tabs[self.from];
        let here = along(layout, original.tab.x, original.tab.y);
        let wanted = if contains(layout.bar, self.pointer) {
            along(layout, self.pointer.0, self.pointer.1) - self.grab
        } else {
            here
        };
        let area = layout.area;
        let (lo, hi) = if layout.vertical {
            (area.y, area.y + area.h - item)
        } else {
            (area.x, area.x + area.w - item)
        };
        let to_pos = wanted.min(hi).max(lo);
        out.tabs[self.from] = shift(layout, original, to_pos - here);
        out
    }
}

/// 拖放经过 tab 栏时松手会插到第几格：0..=n，插在第 index 个 tab 前面。指针越过哪个 tab 的
/// 中点就插在它后面。指针不在 tab 栏上、或者侧栏折叠了（tab 栏看不见）时为 None。
pub fn insertion(layout: &Layout, x: f32, y: f32) -> Option<usize> {
    if layout.collapsed || !contains(layout.bar, (x, y)) {
        return None;
    }
    let p = along(layout, x, y);
    Some(
        layout
            .tabs
            .iter()
            .take_while(|t| along(layout, t.tab.x, t.tab.y) + length(layout, &t.tab) / 2.0 <= p)
            .count(),
    )
}

/// 指针在 `(x, y)` 时 tab 栏自动滚动的速度（逻辑 pt/s，正数往后翻，见 [`tabbar::scrolled`]）：
/// 在 tab 栏上、离露出区的一端不到 [`EDGE`] 时，越近越快，在端点外（横排的加号上、竖排的头部
/// 里）最快；那一头已经滚到底时为 0。其余都是 0。
///
/// [`tabbar::scrolled`]: crate::tabbar::scrolled
pub fn edge_speed(layout: &Layout, x: f32, y: f32) -> f32 {
    let (Some(first), Some(last)) = (layout.tabs.first(), layout.tabs.last()) else {
        return 0.0;
    };
    if layout.collapsed || !contains(layout.bar, (x, y)) {
        return 0.0;
    }
    let a = layout.area;
    let (p, lo, hi) = if layout.vertical {
        (y, a.y, a.y + a.h)
    } else {
        (x, a.x, a.x + a.w)
    };
    // 露出区两头外面还有没有 tab：留一点余量，免得浮点误差让它在底上来回抖。
    let start = along(layout, first.tab.x, first.tab.y);
    let end = along(layout, last.tab.x, last.tab.y) + length(layout, &last.tab);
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
        icon: m(rects.icon),
        title: m(rects.title),
        close: m(rects.close),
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
            a.tabs[1].close.x - a.tabs[1].tab.x,
            l.tabs[1].close.x - l.tabs[1].tab.x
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
        let row_y = |i: usize| H + i as f32 * tabbar::ROW_HEIGHT;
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

    /// 拖出来只看垂直于 tab 栏的方向：横排看上下，竖排看左右，超过 TEAR 才算；沿排列方向跑出去、
    /// 没拖起来、被 Esc 取消了都不算。
    #[test]
    fn tearing_off_needs_to_leave_across_the_bar() {
        let l = row();
        let mut d = TabDrag::press(&l, 1, 150.0, 16.0);
        d.moved(152.0, 18.0);
        assert!(!d.torn(&l), "not dragging yet");
        d.moved(150.0, H + TEAR);
        assert!(d.dragging());
        assert!(!d.torn(&l), "exactly TEAR below");
        d.moved(150.0, H + TEAR + 0.5);
        assert!(d.torn(&l));
        d.moved(150.0, -TEAR - 0.5);
        assert!(d.torn(&l), "above the bar");
        d.moved(-500.0, 16.0);
        assert!(!d.torn(&l), "along the bar");
        d.moved(150.0, H + 100.0);
        assert!(d.cancel());
        assert!(!d.torn(&l), "cancelled");

        let c = column();
        let mut d = TabDrag::press(&c, 0, 100.0, H + 10.0);
        d.moved(100.0, 600.0);
        assert!(!d.torn(&c), "down the column");
        d.moved(220.0 + TEAR + 1.0, H + 10.0);
        assert!(d.torn(&c));
        d.moved(-TEAR - 1.0, H + 10.0);
        assert!(d.torn(&c), "left of the sidebar");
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

    /// 插入位置按 tab 的中点算，0..=n；不在 tab 栏上、侧栏折叠时没有。
    #[test]
    fn insertion_counts_the_midpoints_passed() {
        let l = row();
        assert_eq!(insertion(&l, 0.0, 16.0), Some(0));
        assert_eq!(insertion(&l, 49.0, 16.0), Some(0));
        assert_eq!(insertion(&l, 50.0, 16.0), Some(1));
        assert_eq!(insertion(&l, 260.0, 16.0), Some(3));
        assert_eq!(insertion(&l, 499.0, 16.0), Some(5));
        assert_eq!(insertion(&l, 520.0, 16.0), Some(5), "over the plus");
        assert_eq!(insertion(&l, 260.0, H + 1.0), None, "below the bar");
        let c = column();
        let row_y = |i: usize| H + i as f32 * tabbar::ROW_HEIGHT;
        assert_eq!(insertion(&c, 100.0, 5.0), Some(0), "in the header");
        assert_eq!(insertion(&c, 100.0, row_y(2) + 1.0), Some(2));
        assert_eq!(
            insertion(&c, 100.0, row_y(2) + tabbar::ROW_HEIGHT - 1.0),
            Some(3)
        );
        assert_eq!(insertion(&c, 300.0, row_y(2)), None, "off the sidebar");
        let collapsed = Layout {
            collapsed: true,
            ..c
        };
        assert_eq!(insertion(&collapsed, 100.0, row_y(2)), None);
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
