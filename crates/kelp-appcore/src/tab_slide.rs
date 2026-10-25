//! tab 栏的让位、收起动画（用户 10-25 定）：拖 tab 时其他 tab 让出一格、拖出去的 tab 原位收起、
//! 取消时回到原位，都从上一帧画的位置滑到新位置，[`DURATION`] 长，ease-out。
//!
//! 做法：记下每个 tab 上一帧画在哪。排法（[`Arrangement`]）变了的那一帧，记下画的位置和新位置
//! 的差，之后每帧把差按剩下的比例加回去。滚动、resize、侧栏滑动不改排法，直接跟上，不滑。
//! 这里只管画；点击照旧按终点的布局算。放完就不再要帧。

use std::time::{Duration, Instant};

use kelp_render::ui::Rect;

use crate::tabbar::{Layout, tab_rects};
use crate::tabs::TabId;

/// 滑一次的时长。
pub const DURATION: Duration = Duration::from_millis(150);

/// tab 栏现在怎么排：变了就滑。只放拖动相关的东西，tab 开关、换活动 tab 不滑。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Arrangement {
    /// 栏里拖着排序的 tab 和它现在落在第几格。
    pub reorder: Option<(TabId, usize)>,
    /// 拖出去、原位收起的 tab。
    pub out: Option<TabId>,
    /// 系统拖动经过时让出的空位（[`crate::tabdrag::Opening::gap`]）。
    pub gap: Option<usize>,
}

#[derive(Debug, Default)]
pub struct TabSlide {
    arrangement: Arrangement,
    /// 上一帧每个 tab 画在哪，加号画在哪。
    drawn: Vec<(TabId, Rect)>,
    plus: Option<Rect>,
    moving: Option<Moving>,
}

#[derive(Debug)]
struct Moving {
    start: Instant,
    /// 每个 tab 起点减终点（x、y、宽、高）。上一帧没画过的 tab（刚挪进来的）没有，直接画在终点。
    offsets: Vec<(TabId, [f32; 4])>,
    plus: [f32; 4],
}

impl TabSlide {
    /// 这一帧画的布局。`target` 是终点，`ids` 依次是它的 tab；`pinned` 是跟着指针走的 tab，
    /// 不滑。`animate` 为 false（减弱动态效果）时直接画终点。
    pub fn frame(
        &mut self,
        arrangement: Arrangement,
        ids: &[TabId],
        target: &Layout,
        pinned: Option<usize>,
        animate: bool,
        now: Instant,
    ) -> Layout {
        if arrangement != self.arrangement {
            self.arrangement = arrangement;
            let offsets: Vec<_> = ids
                .iter()
                .zip(&target.tabs)
                .filter_map(|(id, t)| {
                    let (_, from) = self.drawn.iter().find(|(d, _)| d == id)?;
                    Some((*id, diff(*from, t.tab)))
                })
                .filter(|(_, off)| *off != [0.0; 4])
                .collect();
            let plus = self.plus.map_or([0.0; 4], |p| diff(p, target.plus));
            // 排法变了、画的位置却没变（挪走的 tab 本来就收起着）：不滑，不要帧。
            let still = offsets.is_empty() && plus == [0.0; 4];
            self.moving = (!still).then_some(Moving {
                start: now,
                offsets,
                plus,
            });
        }
        if !animate {
            self.moving = None;
        }
        let mut out = target.clone();
        if let Some(m) = &self.moving {
            let t = now.saturating_duration_since(m.start).as_secs_f32() / DURATION.as_secs_f32();
            if t >= 1.0 {
                self.moving = None;
            } else {
                let left = 1.0 - crate::sidebar_anim::ease_out(t);
                for (i, (id, rects)) in ids.iter().zip(out.tabs.iter_mut()).enumerate() {
                    if Some(i) == pinned {
                        continue;
                    }
                    if let Some((_, off)) = m.offsets.iter().find(|(o, _)| o == id) {
                        *rects = tab_rects(add(rects.tab, *off, left));
                    }
                }
                out.plus = add(out.plus, m.plus, left);
                // 横排的露出区到加号为止：加号还在往回滑时，最后一个 tab 不能先被裁掉。
                if !out.vertical {
                    let end = (out.plus.x).min(out.bar.x + out.bar.w);
                    out.area.w = out.area.w.max(end - out.area.x);
                }
            }
        }
        self.drawn.clear();
        self.drawn
            .extend(ids.iter().zip(&out.tabs).map(|(id, t)| (*id, t.tab)));
        self.plus = Some(out.plus);
        out
    }

    /// 还在滑：画完这一帧还要下一帧。
    pub fn moving(&self) -> bool {
        self.moving.is_some()
    }

    /// 测试用：把正在滑的这一次往前挪 `by`，像是已经滑了这么久。
    #[cfg(test)]
    pub fn rewind(&mut self, by: Duration) {
        if let Some(m) = self.moving.as_mut() {
            m.start -= by;
        }
    }
}

fn diff(from: Rect, to: Rect) -> [f32; 4] {
    [from.x - to.x, from.y - to.y, from.w - to.w, from.h - to.h]
}

fn add(r: Rect, off: [f32; 4], k: f32) -> Rect {
    Rect::new(
        r.x + off[0] * k,
        r.y + off[1] * k,
        (r.w + off[2] * k).max(0.0),
        (r.h + off[3] * k).max(0.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabbar;
    use crate::tabdrag::{Opening, open_up};

    const H: f32 = 32.0;

    fn ids(n: u64) -> Vec<TabId> {
        (0..n).map(TabId::from_raw).collect()
    }

    /// 横排 `slots` 格，每格 100 pt 宽。
    fn row(slots: usize) -> Layout {
        tabbar::layout(
            Rect::new(0.0, 0.0, 100.0 * slots as f32 + 34.0, H),
            0.0,
            slots,
            0.0,
        )
    }

    fn xs(l: &Layout) -> Vec<f32> {
        l.tabs.iter().map(|t| t.tab.x).collect()
    }

    /// 排法变了：从上一帧画的位置出发，按 ease-out 滑到终点；放完以后画终点、不再要帧。滑的时候
    /// 加号跟着滑，露出区不先缩。
    #[test]
    fn a_new_arrangement_slides_from_where_the_tabs_were_drawn() {
        let mut s = TabSlide::default();
        let id = ids(3);
        let t0 = Instant::now();
        let before = open_up(
            &row(3),
            Opening {
                count: 3,
                ..Default::default()
            },
        );
        assert_eq!(
            s.frame(Arrangement::default(), &id, &before, None, true, t0),
            before
        );
        assert!(!s.moving(), "the first frame has nothing to slide from");

        // 第 1 个拖出去收起：第 2 个从 200 滑到 100，第 1 个变成 0 宽。
        let opening = Opening {
            count: 3,
            out: Some(1),
            gap: None,
        };
        let after = open_up(&row(2), opening);
        let out = Arrangement {
            out: Some(id[1]),
            ..Default::default()
        };
        let start = s.frame(out, &id, &after, None, true, t0);
        assert_eq!(
            xs(&start),
            xs(&before),
            "the first frame is where they were"
        );
        assert_eq!(start.tabs[1].tab.w, 100.0);
        assert_eq!(start.plus, before.plus);
        assert!(s.moving());
        let half = s.frame(out, &id, &after, None, true, t0 + DURATION / 2);
        let left = 1.0 - crate::sidebar_anim::ease_out(0.5);
        assert!((half.tabs[2].tab.x - (100.0 + 100.0 * left)).abs() < 0.01);
        assert!((half.tabs[1].tab.w - 100.0 * left).abs() < 0.01);
        assert_eq!(
            half.area.w, half.plus.x,
            "the area ends at the sliding plus button"
        );
        assert!(half.area.w > after.area.w);
        assert_eq!(
            half.tabs[2].title,
            tabbar::tab_rects(half.tabs[2].tab).title
        );
        let end = s.frame(out, &id, &after, None, true, t0 + DURATION);
        assert_eq!(end, after);
        assert!(!s.moving(), "no frames once it lands");
        assert_eq!(
            s.frame(out, &id, &after, None, true, t0 + DURATION * 2),
            after
        );
        assert!(!s.moving());
    }

    /// 半路又变了：从这一帧画的位置接着滑，不跳回起点或终点。跟着指针的 tab 不滑。
    #[test]
    fn a_change_midway_starts_from_the_drawn_position() {
        let mut s = TabSlide::default();
        let id = ids(3);
        let t0 = Instant::now();
        let plain = row(4);
        let gap = |g| {
            open_up(
                &plain,
                Opening {
                    count: 3,
                    out: None,
                    gap: Some(g),
                },
            )
        };
        let at = |g| Arrangement {
            gap: Some(g),
            ..Default::default()
        };
        s.frame(at(3), &id, &gap(3), None, true, t0);
        s.frame(at(0), &id, &gap(0), None, true, t0 + DURATION * 2);
        let mid = s.frame(
            at(0),
            &id,
            &gap(0),
            None,
            true,
            t0 + DURATION * 2 + DURATION / 2,
        );
        let x = mid.tabs[0].tab.x;
        assert!(x > 0.0 && x < 100.0, "{x}");
        let back = s.frame(
            at(3),
            &id,
            &gap(3),
            None,
            true,
            t0 + DURATION * 2 + DURATION / 2,
        );
        assert_eq!(back.tabs[0].tab.x, x, "starts where it was drawn");

        let pinned = s.frame(at(0), &id, &gap(0), Some(0), true, t0 + DURATION * 3);
        assert_eq!(
            pinned.tabs[0],
            gap(0).tabs[0],
            "the pinned tab is not offset"
        );
        assert_ne!(pinned.tabs[1], gap(0).tabs[1]);
    }

    /// 减弱动态效果：直接画终点。排法不变时滚动、resize 直接跟上。
    #[test]
    fn reduce_motion_and_scrolling_do_not_slide() {
        let mut s = TabSlide::default();
        let id = ids(3);
        let t0 = Instant::now();
        let base = row(3);
        s.frame(Arrangement::default(), &id, &base, None, true, t0);
        let gap = open_up(
            &row(4),
            Opening {
                count: 3,
                out: None,
                gap: Some(0),
            },
        );
        let at = Arrangement {
            gap: Some(0),
            ..Default::default()
        };
        assert_eq!(s.frame(at, &id, &gap, None, false, t0), gap);
        assert!(!s.moving());
        let wide = open_up(
            &tabbar::layout(Rect::new(0.0, 0.0, 1200.0, H), 0.0, 4, 0.0),
            Opening {
                count: 3,
                out: None,
                gap: Some(0),
            },
        );
        assert_eq!(s.frame(at, &id, &wide, None, true, t0), wide);
        assert!(!s.moving(), "a resize is not a new arrangement");
    }

    /// 排法变了、每个 tab 画的位置都没变（收起的 tab 挪走了）：不滑，不要帧。
    #[test]
    fn a_change_that_moves_nothing_does_not_slide() {
        let mut s = TabSlide::default();
        let t0 = Instant::now();
        let id = ids(3);
        let opening = Opening {
            count: 3,
            out: Some(1),
            gap: None,
        };
        let out = Arrangement {
            out: Some(id[1]),
            ..Default::default()
        };
        let collapsed = open_up(&row(2), opening);
        s.frame(out, &id, &collapsed, None, true, t0);
        s.rewind(DURATION);
        s.frame(out, &id, &collapsed, None, true, t0);
        let left = [id[0], id[2]];
        let after = row(2);
        assert_eq!(
            s.frame(Arrangement::default(), &left, &after, None, true, t0),
            after
        );
        assert!(!s.moving());
    }
}
