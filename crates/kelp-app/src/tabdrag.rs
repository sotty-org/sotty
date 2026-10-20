//! 拖动 tab 调整顺序（`docs/design/kelp-shell.md` §4.1）。纯函数状态机，不碰窗口和 tab 列表：
//! app 在按下、移动、松开时把逻辑 pt 坐标和当时的 [`Layout`] 交进来，松开时按返回的
//! [`Release`] 去挪 tab。
//!
//! - 按下后移动不到 [`THRESHOLD`] 不算拖动：单击切换 tab 不受影响；
//! - 拖动时被拖的 tab 跟着指针（只沿排列方向），其他 tab 立即让出位置；
//! - 指针离开 tab 栏（竖排时是侧栏）时预览回到原位，这时松开就是取消。v1 不拆成新窗口；
//! - 按 Esc（[`TabDrag::cancel`]）也是取消：tab 回到原位，直到松开都不再跟着指针。

use kelp_render::ui::Rect;

use crate::tabbar::{Layout, TabRects};

/// 按下后移动超过这么多（逻辑 pt）才算开始拖动。
pub const THRESHOLD: f32 = 4.0;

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
        badge: m(rects.badge),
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
}
