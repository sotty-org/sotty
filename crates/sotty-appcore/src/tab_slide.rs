//! tab 栏的让位、收起动画（用户 10-25 定）：拖 tab 时其他 tab 让出一格、拖出去的 tab 原位收起、
//! 取消时回到原位，都从上一帧画的位置滑到新位置，[`DURATION`] 长，ease-out。侧栏分组时 tab 换了
//! 组也这样滑，组标题跟着滑，出现、消失时用同样的时长淡入淡出（sidebar-groups.md §5）。
//!
//! 做法：记下每个 tab、每个组标题上一帧画在哪。排法（[`Arrangement`]）或者分组（[`Groups`]）变了
//! 的那一帧，记下画的位置和新位置的差，之后每帧把差按剩下的比例加回去。滚动、resize、侧栏滑动、
//! 收起或展开组都不算，直接跟上，不滑。拖出 tab 栏时变了形的 tab
//! （[`crate::tabdrag::TabDrag::progress`]）松手、取消时一起退回 tab 的样子：大小跟着矩形滑回去，
//! 变形的进度同样按剩下的比例退到 0。这里只管画；点击照旧按终点的布局算。放完就不再要帧。

use std::time::{Duration, Instant};

use sotty_render::ui::Rect;

use crate::tabbar::{GroupHeader, Layout};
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
    /// 从这个窗口拖出去、交给系统拖动会话的 tab（原位收起的、画淡的都算）：它已经变成了拖动
    /// 图像，不从画着的地方滑回去，直接画在终点。
    pub torn: Option<TabId>,
}

/// 侧栏现在怎么分组：哪些组、每个 tab 在哪个组。tab 换了组或者组出现、消失就滑。不分组时都是
/// 空的。组的标识是调用方给的一个数，同一个组每帧给同一个数。
#[derive(Clone, Copy, Debug, Default)]
pub struct Groups<'a> {
    /// 各组的标识，和 `target.headers`、`headers` 一一对应。
    pub ids: &'a [u64],
    /// 各组标题上显示的东西。
    pub headers: &'a [GroupHeader],
    /// `ids` 参数里每个 tab 所在组的标识，一一对应；不分组时是空的。
    pub tabs: &'a [u64],
}

#[derive(Debug, Default)]
pub struct TabSlide {
    arrangement: Arrangement,
    /// 上一帧每个 tab 画在哪，加号画在哪。
    drawn: Vec<(TabId, Rect)>,
    plus: Option<Rect>,
    /// 上一帧的分组：各组的标识，每个 tab 所在的组。
    group_ids: Vec<u64>,
    tab_groups: Vec<(TabId, u64)>,
    /// 上一帧画的组标题（含正在淡出的）：标识、矩形、显示的东西和不透明度。
    headers: Vec<(u64, Rect, GroupHeader)>,
    /// 上一帧变着形的 tab 和进度。
    drawn_morph: Option<(TabId, f32)>,
    /// 这一帧变着形的 tab（下标）和进度（[`TabSlide::morph`]）。
    morph: Option<(usize, f32)>,
    moving: Option<Moving>,
}

#[derive(Debug)]
struct Moving {
    start: Instant,
    /// 每个 tab 起点减终点（x、y、宽、高）。上一帧没画过的 tab（刚挪进来的、藏在收起的组里的）
    /// 没有，直接画在终点。
    offsets: Vec<(TabId, [f32; 4])>,
    plus: [f32; 4],
    /// 每个组标题的起点减终点和起始的不透明度，和 `Groups::ids` 一一对应。新出现的从 0 开始。
    headers: Vec<([f32; 4], f32)>,
    /// 消失的组标题：停在上一帧画的地方淡出，`fade` 是起始的不透明度。
    gone: Vec<(u64, Rect, GroupHeader)>,
    /// 退回 tab 的样子的那个 tab 和起始进度。
    morph: Option<(TabId, f32)>,
}

impl TabSlide {
    /// 这一帧画的布局，组标题画什么见 [`TabSlide::headers`]。`target` 是终点，`ids` 依次是它的
    /// tab，`groups` 是它的分组；`pinned` 是跟着指针走的 tab，不滑，带着它变形的进度。`animate`
    /// 为 false（减弱动态效果）时直接画终点。正在淡出的组标题排在最后，布局的 `headers` 也多出它们的矩形。
    #[allow(clippy::too_many_arguments)]
    pub fn frame(
        &mut self,
        arrangement: Arrangement,
        ids: &[TabId],
        groups: Groups,
        target: &Layout,
        pinned: Option<(usize, f32)>,
        animate: bool,
        now: Instant,
    ) -> Layout {
        let regrouped = self.group_ids != groups.ids
            || ids.iter().zip(groups.tabs).any(|(id, g)| {
                self.tab_groups
                    .iter()
                    .any(|(t, before)| t == id && before != g)
            });
        // 第一帧（刚开窗口）没有可以出发的地方。
        let first = self.plus.is_none();
        if (arrangement != self.arrangement || regrouped) && !first {
            let pinned = pinned.and_then(|(i, _)| ids.get(i).copied());
            self.start(arrangement, ids, groups, target, pinned, now);
        }
        self.arrangement = arrangement;
        self.group_ids.clear();
        self.group_ids.extend_from_slice(groups.ids);
        self.tab_groups.clear();
        self.tab_groups
            .extend(ids.iter().copied().zip(groups.tabs.iter().copied()));
        if !animate {
            self.moving = None;
        }
        let mut out = target.clone();
        let mut headers: Vec<GroupHeader> = groups.headers.to_vec();
        let mut gone = Vec::new();
        self.morph = pinned;
        let pinned = pinned.map(|(i, _)| i);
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
                        *rects = rects.resized(add(rects.tab, *off, left));
                    }
                }
                out.plus = add(out.plus, m.plus, left);
                for ((rect, header), (off, from)) in
                    out.headers.iter_mut().zip(&mut headers).zip(&m.headers)
                {
                    *rect = add(*rect, *off, left);
                    header.fade = 1.0 - (1.0 - from) * left;
                }
                for (id, rect, header) in &m.gone {
                    let mut header = header.clone();
                    header.fade *= left;
                    out.headers.push(*rect);
                    headers.push(header.clone());
                    gone.push((*id, *rect, header));
                }
                if let Some((id, t)) = m.morph
                    && self.morph.is_none()
                {
                    self.morph = ids.iter().position(|i| *i == id).map(|i| (i, t * left));
                    // 标题的缩进和拖着时一样按进度算（[`crate::tabdrag::TabDrag::drawn`]），退完
                    // 正好回到原来的缩进，不跳。
                    if let Some((i, t)) = self.morph
                        && let Some(rects) = out.tabs.get_mut(i)
                    {
                        *rects = crate::tabbar::indented(rects.tab, out.inset.scaled(1.0 - t));
                    }
                }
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
        self.headers.clear();
        self.headers.extend(
            groups
                .ids
                .iter()
                .zip(&out.headers)
                .zip(&headers)
                .map(|((id, rect), header)| (*id, *rect, header.clone())),
        );
        self.headers.extend(gone);
        self.drawn_morph = self.morph.and_then(|(i, t)| Some((*ids.get(i)?, t)));
        out
    }

    /// 这一帧变着形的 tab（下标）和进度：跟着指针的那个，或者正退回 tab 的样子的那个。没有时
    /// 都照常画。
    pub fn morph(&self) -> Option<(usize, f32)> {
        self.morph
    }

    /// 上一帧（刚算完的这一帧）画的组标题，和那一帧布局的 `headers` 一一对应：
    /// [`GroupHeader::fade`] 是不透明度，正在淡出的排在最后，它们的下标不和任何一个现在的组对应。
    pub fn headers(&self) -> Vec<GroupHeader> {
        self.headers.iter().map(|(_, _, h)| h.clone()).collect()
    }

    /// 排法或分组变了：从上一帧画的样子出发。`pinned` 是跟着指针走的 tab。
    fn start(
        &mut self,
        arrangement: Arrangement,
        ids: &[TabId],
        groups: Groups,
        target: &Layout,
        pinned: Option<TabId>,
        now: Instant,
    ) {
        let offsets: Vec<_> = ids
            .iter()
            .zip(&target.tabs)
            .filter(|(id, _)| Some(**id) != arrangement.torn)
            .filter(|(_, t)| !hidden(t.tab))
            .filter_map(|(id, t)| {
                let (_, from) = self.drawn.iter().find(|(d, _)| d == id)?;
                (!hidden(*from)).then(|| (*id, diff(*from, t.tab)))
            })
            .filter(|(_, off)| *off != [0.0; 4])
            .collect();
        let plus = self.plus.map_or([0.0; 4], |p| diff(p, target.plus));
        let headers: Vec<_> = groups
            .ids
            .iter()
            .zip(&target.headers)
            .map(
                |(id, to)| match self.headers.iter().find(|(d, ..)| d == id) {
                    Some((_, from, drawn)) => (diff(*from, *to), drawn.fade),
                    None => ([0.0; 4], 0.0),
                },
            )
            .collect();
        let gone: Vec<_> = self
            .headers
            .iter()
            .filter(|(id, ..)| !groups.ids.contains(id))
            .map(|(id, rect, header)| {
                let header = GroupHeader {
                    drop_target: false,
                    ..header.clone()
                };
                (*id, *rect, header)
            })
            .collect();
        let morph = self
            .drawn_morph
            .filter(|(id, t)| *t > 0.0 && Some(*id) != arrangement.torn && Some(*id) != pinned);
        // 排法变了、画的样子却没变（挪走的 tab 本来就收起着）：不滑，不要帧。
        let still = offsets.is_empty()
            && morph.is_none()
            && plus == [0.0; 4]
            && headers
                .iter()
                .all(|&(off, from)| off == [0.0; 4] && from == 1.0)
            && gone.is_empty();
        self.moving = (!still).then_some(Moving {
            start: now,
            offsets,
            plus,
            headers,
            gone,
            morph,
        });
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

/// 藏在收起的组里的 tab（[`crate::tabbar::layout_rows`] 给的零大小矩形）：不画，不从这里滑出去，
/// 也不滑到这里来。
fn hidden(r: Rect) -> bool {
    r.w == 0.0 && r.h == 0.0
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
    use crate::tabbar::{self, Row};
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

    /// 不分组时这一帧的布局。
    fn ungrouped(
        s: &mut TabSlide,
        arrangement: Arrangement,
        ids: &[TabId],
        target: &Layout,
        pinned: Option<(usize, f32)>,
        animate: bool,
        now: Instant,
    ) -> Layout {
        let layout = s.frame(
            arrangement,
            ids,
            Groups::default(),
            target,
            pinned,
            animate,
            now,
        );
        assert!(s.headers().is_empty());
        layout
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
            ungrouped(&mut s, Arrangement::default(), &id, &before, None, true, t0),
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
        let start = ungrouped(&mut s, out, &id, &after, None, true, t0);
        assert_eq!(
            xs(&start),
            xs(&before),
            "the first frame is where they were"
        );
        assert_eq!(start.tabs[1].tab.w, 100.0);
        assert_eq!(start.plus, before.plus);
        assert!(s.moving());
        let half = ungrouped(&mut s, out, &id, &after, None, true, t0 + DURATION / 2);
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
        let end = ungrouped(&mut s, out, &id, &after, None, true, t0 + DURATION);
        assert_eq!(end, after);
        assert!(!s.moving(), "no frames once it lands");
        assert_eq!(
            ungrouped(&mut s, out, &id, &after, None, true, t0 + DURATION * 2),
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
        ungrouped(&mut s, at(3), &id, &gap(3), None, true, t0);
        ungrouped(&mut s, at(0), &id, &gap(0), None, true, t0 + DURATION * 2);
        let mid = ungrouped(
            &mut s,
            at(0),
            &id,
            &gap(0),
            None,
            true,
            t0 + DURATION * 2 + DURATION / 2,
        );
        let x = mid.tabs[0].tab.x;
        assert!(x > 0.0 && x < 100.0, "{x}");
        let back = ungrouped(
            &mut s,
            at(3),
            &id,
            &gap(3),
            None,
            true,
            t0 + DURATION * 2 + DURATION / 2,
        );
        assert_eq!(back.tabs[0].tab.x, x, "starts where it was drawn");

        let pinned = ungrouped(
            &mut s,
            at(0),
            &id,
            &gap(0),
            Some((0, 0.0)),
            true,
            t0 + DURATION * 3,
        );
        assert_eq!(
            pinned.tabs[0],
            gap(0).tabs[0],
            "the pinned tab is not offset"
        );
        assert_ne!(pinned.tabs[1], gap(0).tabs[1]);
    }

    /// 拖出 tab 栏变了形的 tab 松手、取消时退回去：矩形（连大小）滑回原位，变形的进度按剩下的
    /// 比例退到 0，放完不再变形。交给了系统拖动的 tab 不滑，直接画在终点。
    #[test]
    fn a_morphed_tab_shrinks_back_unless_it_was_torn() {
        let id = ids(3);
        let t0 = Instant::now();
        let base = row(3);
        let reorder = Arrangement {
            reorder: Some((id[1], 1)),
            ..Default::default()
        };
        // 被拖的第 1 个变形到一半，画成 200×120。
        let image = Rect::new(150.0, 100.0, 200.0, 120.0);
        let mut dragged = base.clone();
        dragged.tabs[1] = tabbar::tab_rects(image);
        let mut s = TabSlide::default();
        ungrouped(&mut s, reorder, &id, &dragged, Some((1, 0.5)), true, t0);
        assert_eq!(s.morph(), Some((1, 0.5)));

        let done = Arrangement::default();
        let start = ungrouped(&mut s, done, &id, &base, None, true, t0);
        assert_eq!(start.tabs[1].tab, image, "starts where it was drawn");
        assert_eq!(s.morph(), Some((1, 0.5)));
        let half = ungrouped(&mut s, done, &id, &base, None, true, t0 + DURATION / 2);
        let left = 1.0 - crate::sidebar_anim::ease_out(0.5);
        assert_eq!(s.morph(), Some((1, 0.5 * left)));
        let w = half.tabs[1].tab.w;
        assert!(w > 100.0 && w < 200.0, "{w}");
        assert_eq!(
            ungrouped(&mut s, done, &id, &base, None, true, t0 + DURATION),
            base
        );
        assert_eq!(s.morph(), None);
        assert!(!s.moving());

        // 只有变形、矩形正好在终点（比方在原位往外拉）：也要退，要帧。
        let mut s = TabSlide::default();
        ungrouped(&mut s, reorder, &id, &base, Some((1, 0.5)), true, t0);
        ungrouped(&mut s, done, &id, &base, None, true, t0);
        assert!(s.moving());
        assert_eq!(s.morph(), Some((1, 0.5)));

        // 拖出去了：它已经是拖动图像，原位直接收起；后面的 tab 照旧滑过来。
        let mut s = TabSlide::default();
        ungrouped(&mut s, reorder, &id, &dragged, Some((1, 1.0)), true, t0);
        let torn = Arrangement {
            out: Some(id[1]),
            torn: Some(id[1]),
            ..Default::default()
        };
        let collapsed = open_up(
            &row(2),
            Opening {
                count: 3,
                out: Some(1),
                gap: None,
            },
        );
        let first = ungrouped(&mut s, torn, &id, &collapsed, None, true, t0);
        assert_eq!(first.tabs[1], collapsed.tabs[1]);
        assert_eq!(s.morph(), None);
        assert_eq!(first.tabs[2].tab.x, 200.0, "the next one slides over");
        assert!(s.moving());
    }

    /// 分组的侧栏里变了形的 tab 退回去：标题的缩进按变形的进度算，起点和拖着时画的一样，退完回到
    /// 组里的缩进。
    #[test]
    fn a_morphed_tab_in_a_group_shrinks_back_with_its_indent() {
        let id = ids(2);
        let t0 = Instant::now();
        let rows = [Row::Header(0), Row::Tab(0), Row::Tab(1)];
        let base = tabbar::layout_rows(Rect::new(0.0, 0.0, 220.0, 640.0), 32.0, 0.0, &rows, 2, 0.0);
        assert!(base.inset.title > 0.0);
        let indent = |r: &tabbar::TabRects| r.title.x - r.tab.x;
        let flush = indent(&tabbar::tab_rects(base.tabs[0].tab));
        let reorder = Arrangement {
            reorder: Some((id[0], 0)),
            ..Default::default()
        };
        // 拖着时画的：变形到一半，缩进也退了一半（[`crate::tabdrag::TabDrag::drawn`]）。
        let mut dragged = base.clone();
        dragged.tabs[0] = tabbar::indented(
            Rect::new(240.0, 100.0, 200.0, 120.0),
            base.inset.scaled(0.5),
        );
        let mut s = TabSlide::default();
        ungrouped(&mut s, reorder, &id, &dragged, Some((0, 0.5)), true, t0);
        let done = Arrangement::default();
        let start = ungrouped(&mut s, done, &id, &base, None, true, t0);
        assert_eq!(start.tabs[0], dragged.tabs[0], "starts as it was drawn");
        let half = ungrouped(&mut s, done, &id, &base, None, true, t0 + DURATION / 2);
        let (_, t) = s.morph().unwrap();
        let want = flush + base.inset.title * (1.0 - t);
        assert!((indent(&half.tabs[0]) - want).abs() < 1e-3, "{want}");
        let end = ungrouped(&mut s, done, &id, &base, None, true, t0 + DURATION);
        assert_eq!(end.tabs[0], base.tabs[0], "back in the group");
    }

    /// 减弱动态效果：直接画终点。排法不变时滚动、resize 直接跟上。
    #[test]
    fn reduce_motion_and_scrolling_do_not_slide() {
        let mut s = TabSlide::default();
        let id = ids(3);
        let t0 = Instant::now();
        let base = row(3);
        ungrouped(&mut s, Arrangement::default(), &id, &base, None, true, t0);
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
        assert_eq!(ungrouped(&mut s, at, &id, &gap, None, false, t0), gap);
        assert!(!s.moving());
        let wide = open_up(
            &tabbar::layout(Rect::new(0.0, 0.0, 1200.0, H), 0.0, 4, 0.0),
            Opening {
                count: 3,
                out: None,
                gap: Some(0),
            },
        );
        assert_eq!(ungrouped(&mut s, at, &id, &wide, None, true, t0), wide);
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
        ungrouped(&mut s, out, &id, &collapsed, None, true, t0);
        s.rewind(DURATION);
        ungrouped(&mut s, out, &id, &collapsed, None, true, t0);
        let left = [id[0], id[2]];
        let after = row(2);
        assert_eq!(
            ungrouped(
                &mut s,
                Arrangement::default(),
                &left,
                &after,
                None,
                true,
                t0
            ),
            after
        );
        assert!(!s.moving());
    }

    /// 侧栏 300 pt 高，头部 40 pt，按 `rows` 排 `count` 个 tab。
    fn side(rows: &[Row], count: usize) -> Layout {
        tabbar::layout_rows(
            Rect::new(0.0, 0.0, 200.0, 300.0),
            40.0,
            0.0,
            rows,
            count,
            0.0,
        )
    }

    fn header(title: &str) -> GroupHeader {
        GroupHeader {
            title: title.into(),
            count: 1,
            collapsed: false,
            attention: false,
            folder: false,
            status: None,
            drop_target: false,
            fade: 1.0,
        }
    }

    /// tab 换了组：从上一帧画的位置滑过去。还在的组标题跟着滑；新出现的组标题在终点从 0 淡入，
    /// 消失的停在上一帧画的地方淡出、排在最后。放完以后画终点，不再要帧。
    #[test]
    fn changing_groups_slides_the_tabs_and_fades_the_headers() {
        let mut s = TabSlide::default();
        let t0 = Instant::now();
        let id = ids(2);
        let (a, b, c) = (1, 2, 3);
        // 前：[A] t0、[B] t1。后：[B] t1 t0、[C]（t0 换到 B，A 空了消失，C 是新的组标题）。
        let before = side(
            &[Row::Header(0), Row::Tab(0), Row::Header(1), Row::Tab(1)],
            2,
        );
        // A 是拖着的 tab 的落点：淡出时不再高亮。
        let before_headers = [
            GroupHeader {
                drop_target: true,
                ..header("A")
            },
            header("B"),
        ];
        let first = s.frame(
            Arrangement::default(),
            &id,
            Groups {
                ids: &[a, b],
                headers: &before_headers,
                tabs: &[a, b],
            },
            &before,
            None,
            true,
            t0,
        );
        assert_eq!(first, before);
        assert_eq!(
            s.headers(),
            before_headers,
            "the first frame does not fade in"
        );
        assert!(!s.moving());

        let after = side(
            &[Row::Header(0), Row::Tab(1), Row::Tab(0), Row::Header(1)],
            2,
        );
        let after_headers = [header("B"), header("C")];
        let groups = Groups {
            ids: &[b, c],
            headers: &after_headers,
            tabs: &[b, b],
        };
        let start = s.frame(Arrangement::default(), &id, groups, &after, None, true, t0);
        assert!(s.moving());
        assert_eq!(start.tabs[0].tab, before.tabs[0].tab);
        assert_eq!(start.tabs[1].tab, before.tabs[1].tab);
        assert_eq!(
            start.headers[0], before.headers[1],
            "B slides from where it was"
        );
        assert_eq!(start.headers[1], after.headers[1], "C appears in place");
        assert_eq!(s.headers()[0].fade, 1.0);
        assert_eq!(s.headers()[1].fade, 0.0, "C fades in from nothing");
        assert_eq!(s.headers()[2].title, "A", "A is drawn last, fading out");
        assert_eq!(start.headers[2], before.headers[0]);
        assert_eq!(s.headers()[2].fade, 1.0);
        assert!(
            !s.headers()[2].drop_target,
            "a fading header is not a drop target"
        );

        let half = s.frame(
            Arrangement::default(),
            &id,
            groups,
            &after,
            None,
            true,
            t0 + DURATION / 2,
        );
        let left = 1.0 - crate::sidebar_anim::ease_out(0.5);
        let y = |from: Rect, to: Rect| to.y + (from.y - to.y) * left;
        assert!((half.tabs[0].tab.y - y(before.tabs[0].tab, after.tabs[0].tab)).abs() < 0.01);
        assert!((half.headers[0].y - y(before.headers[1], after.headers[0])).abs() < 0.01);
        assert!((s.headers()[1].fade - (1.0 - left)).abs() < 0.001);
        let indent = |r: &crate::tabbar::TabRects| r.title.x - r.tab.x;
        assert_eq!(
            indent(&half.tabs[0]),
            indent(&after.tabs[0]),
            "keeps the indent"
        );
        assert!((s.headers()[2].fade - left).abs() < 0.001);
        assert_eq!(half.headers[2], before.headers[0], "A does not move");

        let end = s.frame(
            Arrangement::default(),
            &id,
            groups,
            &after,
            None,
            true,
            t0 + DURATION,
        );
        assert_eq!(end, after);
        assert_eq!(s.headers(), after_headers);
        assert!(!s.moving(), "no frames once it lands");
    }

    /// 半路又变回去：消失到一半的组标题从这一帧的不透明度接着淡入，不从 0 开始。
    #[test]
    fn a_header_coming_back_midway_fades_in_from_where_it_was() {
        let mut s = TabSlide::default();
        let t0 = Instant::now();
        let id = ids(2);
        let (a, b) = (1, 2);
        let two = side(
            &[Row::Header(0), Row::Tab(0), Row::Header(1), Row::Tab(1)],
            2,
        );
        let two_headers = [header("A"), header("B")];
        let both = Groups {
            ids: &[a, b],
            headers: &two_headers,
            tabs: &[a, b],
        };
        let one = side(&[Row::Header(0), Row::Tab(0), Row::Tab(1)], 2);
        let one_headers = [header("A")];
        let merged = Groups {
            ids: &[a],
            headers: &one_headers,
            tabs: &[a, a],
        };
        s.frame(Arrangement::default(), &id, both, &two, None, true, t0);
        let half = t0 + DURATION / 2;
        s.frame(Arrangement::default(), &id, merged, &one, None, true, t0);
        let gone = s.frame(Arrangement::default(), &id, merged, &one, None, true, half);
        let k = s.headers()[1].fade;
        assert!(k > 0.0 && k < 1.0, "{k}");
        let back = s.frame(Arrangement::default(), &id, both, &two, None, true, half);
        assert_eq!(s.headers().len(), 2, "B is not drawn twice");
        assert_eq!(s.headers()[1].fade, k);
        assert_eq!(back.headers[1], gone.headers[1]);
    }

    /// 淡入到一半又消失：从这一帧的不透明度接着淡出，不从 1 开始。
    #[test]
    fn a_header_leaving_midway_fades_out_from_where_it_was() {
        let mut s = TabSlide::default();
        let t0 = Instant::now();
        let id = ids(2);
        let one = side(&[Row::Header(0), Row::Tab(0), Row::Tab(1)], 2);
        let one_headers = [header("A")];
        let merged = Groups {
            ids: &[1],
            headers: &one_headers,
            tabs: &[1, 1],
        };
        let two = side(
            &[Row::Header(0), Row::Tab(0), Row::Header(1), Row::Tab(1)],
            2,
        );
        let two_headers = [header("A"), header("B")];
        let both = Groups {
            ids: &[1, 2],
            headers: &two_headers,
            tabs: &[1, 2],
        };
        s.frame(Arrangement::default(), &id, merged, &one, None, true, t0);
        s.frame(Arrangement::default(), &id, both, &two, None, true, t0);
        let half = t0 + DURATION / 2;
        s.frame(Arrangement::default(), &id, both, &two, None, true, half);
        let k = s.headers()[1].fade;
        assert!(k > 0.0 && k < 1.0, "{k}");
        s.frame(Arrangement::default(), &id, merged, &one, None, true, half);
        assert_eq!(s.headers()[1].title, "B", "B fades out");
        assert_eq!(s.headers()[1].fade, k);
    }

    /// 收起、展开组（组和每个 tab 所在的组都没变）不滑；减弱动态效果时换组直接到终点。藏在收起
    /// 的组里的 tab 换了组，不从零大小的矩形滑出来。
    #[test]
    fn collapsing_and_reduce_motion_do_not_slide() {
        let mut s = TabSlide::default();
        let t0 = Instant::now();
        let id = ids(3);
        let (a, b) = (1, 2);
        let headers = [header("A"), header("B")];
        let groups = Groups {
            ids: &[a, b],
            headers: &headers,
            tabs: &[a, a, b],
        };
        let open = side(
            &[
                Row::Header(0),
                Row::Tab(0),
                Row::Tab(1),
                Row::Header(1),
                Row::Tab(2),
            ],
            3,
        );
        s.frame(Arrangement::default(), &id, groups, &open, None, true, t0);
        let shut = side(
            &[Row::Header(0), Row::Tab(0), Row::Header(1), Row::Tab(2)],
            3,
        );
        let frame = s.frame(Arrangement::default(), &id, groups, &shut, None, true, t0);
        assert_eq!(frame, shut);
        assert!(!s.moving(), "collapsing is not a new arrangement");

        // t1 藏着的时候换到 B：它不从零大小的矩形滑出来，直接画在终点。
        let moved = Groups {
            ids: &[a, b],
            headers: &headers,
            tabs: &[a, b, b],
        };
        let into_b = side(
            &[
                Row::Header(0),
                Row::Tab(0),
                Row::Header(1),
                Row::Tab(1),
                Row::Tab(2),
            ],
            3,
        );
        let frame = s.frame(Arrangement::default(), &id, moved, &into_b, None, true, t0);
        assert_eq!(frame.tabs[1], into_b.tabs[1]);
        assert_eq!(
            frame.tabs[2], shut.tabs[2],
            "t2 slides down from where it was"
        );
        assert!(s.moving());

        // t1 换回收起的 A，藏起来：直接到零大小，不缩着滑过去。
        s.rewind(DURATION);
        s.frame(Arrangement::default(), &id, moved, &into_b, None, true, t0);
        let frame = s.frame(Arrangement::default(), &id, groups, &shut, None, true, t0);
        assert_eq!(frame.tabs[1], shut.tabs[1], "hidden at once");
        assert!(s.moving(), "t2 slides back up");

        let frame = s.frame(Arrangement::default(), &id, groups, &open, None, false, t0);
        assert_eq!(frame, open);
        assert_eq!(s.headers(), headers);
        assert!(!s.moving());
    }

    /// 打开分组：每个 tab 所在的组以前没有记录，靠组的列表变了发现。组标题淡入，tab 滑到组里。
    #[test]
    fn turning_grouping_on_slides() {
        let mut s = TabSlide::default();
        let t0 = Instant::now();
        let id = ids(2);
        let plain = side(&[Row::Tab(0), Row::Tab(1)], 2);
        ungrouped(&mut s, Arrangement::default(), &id, &plain, None, true, t0);
        let headers = [header("A")];
        let grouped = side(&[Row::Header(0), Row::Tab(0), Row::Tab(1)], 2);
        let groups = Groups {
            ids: &[1],
            headers: &headers,
            tabs: &[1, 1],
        };
        let frame = s.frame(
            Arrangement::default(),
            &id,
            groups,
            &grouped,
            None,
            true,
            t0,
        );
        assert!(s.moving());
        assert_eq!(
            frame.tabs[0].tab, plain.tabs[0].tab,
            "slides from where it was"
        );
        assert_eq!(
            frame.tabs[0].title.x, grouped.tabs[0].title.x,
            "indented from the start"
        );
        assert_eq!(s.headers()[0].fade, 0.0);
    }

    /// 只有组标题变：新开的 tab 进了一个新组（它没画过，不滑），或者最后一组的最后一个 tab
    /// 关掉了。别的都没动，组标题照样淡入、淡出，要帧。
    #[test]
    fn a_header_alone_fades() {
        let mut s = TabSlide::default();
        let t0 = Instant::now();
        let one = [TabId::from_raw(0)];
        let two = ids(2);
        let a_only = side(&[Row::Header(0), Row::Tab(0)], 1);
        let a_headers = [header("A")];
        let a = Groups {
            ids: &[1],
            headers: &a_headers,
            tabs: &[1],
        };
        s.frame(Arrangement::default(), &one, a, &a_only, None, true, t0);
        let both = side(
            &[Row::Header(0), Row::Tab(0), Row::Header(1), Row::Tab(1)],
            2,
        );
        let both_headers = [header("A"), header("C")];
        let with_c = Groups {
            ids: &[1, 3],
            headers: &both_headers,
            tabs: &[1, 3],
        };
        s.frame(Arrangement::default(), &two, with_c, &both, None, true, t0);
        assert!(s.moving(), "C fades in");
        assert_eq!(s.headers()[1].fade, 0.0);

        s.rewind(DURATION);
        s.frame(Arrangement::default(), &two, with_c, &both, None, true, t0);
        assert!(!s.moving());
        s.frame(Arrangement::default(), &one, a, &a_only, None, true, t0);
        assert!(s.moving(), "C fades out");
        assert_eq!(s.headers().len(), 2);
        assert_eq!(s.headers()[1].title, "C");
    }
}
