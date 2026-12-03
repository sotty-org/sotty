//! 分组时拖动排序（`docs/design/sidebar-groups.md` §6）。纯函数，不碰窗口和 tab 列表：
//! app 交进来按 [`Row`] 排好的布局和被拖 tab 现在的位置，这里算落点、拖动中的行、松手后在
//! tab 列表里挪到哪。侧栏沿 y 算，tab 在上方时沿 x 算，规则一样（下面说的"上""下"在横排时是
//! "左""右"）。
//!
//! - 落点按没有空位的布局算（被拖的 tab 还在原位），所以空位出现以后指针不动时落点不会来回跳；
//! - 只在落点所在的组里让出一格：被拖的那一行挪到落点，它原来占的位置并掉；
//! - 落在收起的组的标题上就放进这个组，排在最后，标题高亮，不让空位。被拖的 tab 本来就在这个
//!   收起的组里（它是当前 tab，收起时还露着）时不算落在标题上，原地松手不挪；
//! - 系统拖动经过时拖的东西不在这些行里（别的窗口的 tab、pane，或者从这里拖出去、原位收起的
//!   tab），指针越过一行的中线就算越过了这一行。

use crate::tabbar::{Layout, Row};
use crate::tabs::TabId;
use sotty_render::ui::Rect;

/// 松手会落在哪。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drop {
    /// 展开的第 `group` 个组里，插在看得到的成员（不算被拖的）里的第 `at` 个前面。
    Row { group: usize, at: usize },
    /// 收起的第 `group` 个组的标题上：放进这个组，排在最后。
    Header(usize),
}

impl Drop {
    pub fn group(self) -> usize {
        match self {
            Drop::Row { group, .. } | Drop::Header(group) => group,
        }
    }
}

/// 被拖的东西的中点在 `center`（逻辑 pt，沿排列方向）时落在哪。`layout` 是按 `rows` 排的、没有空位的布局。
/// 栏里拖第 `from` 个 tab 时，它的中点越过一行靠近它的那条边（上面的行看下边，下面的行看上边）
/// 就算越过了这一行，和不分组时拖动排序一样；拖的东西不在 `rows` 里（`from` 是 None）时看中线。
/// 越过了哪个组标题就落在哪个组，在组里越过了几个成员就插在第几个后面；在第一个组标题上面算
/// 第一个组的开头。落在收起的组里是 [`Drop::Header`]，被拖的 tab 自己在这个组里时除外。
/// `collapsed(g)` 说第 `g` 个组收起着。没有组时为 None。
pub fn target(
    layout: &Layout,
    rows: &[Row],
    collapsed: impl Fn(usize) -> bool,
    from: Option<usize>,
    center: f32,
) -> Option<Drop> {
    let here = from.and_then(|from| rows.iter().position(|&r| r == Row::Tab(from)));
    let span = |r: Rect| {
        if layout.vertical {
            (r.y, r.h)
        } else {
            (r.x, r.w)
        }
    };
    let edge = |k: usize, r: Rect| {
        let (start, len) = span(r);
        match here {
            Some(here) if k < here => start + len,
            Some(_) => start,
            None => start + len / 2.0,
        }
    };
    let mut group = None;
    let mut at = 0;
    for (k, &row) in rows.iter().enumerate() {
        match row {
            Row::Header(g) => {
                let r = *layout.headers.get(g)?;
                if group.is_some() && center < edge(k, r) {
                    break;
                }
                group = Some(g);
                at = 0;
            }
            Row::Tab(i) if Some(i) == from => {}
            Row::Tab(i) => {
                if center < edge(k, layout.tabs.get(i)?.tab) {
                    break;
                }
                at += 1;
            }
        }
    }
    let group = group?;
    // 被拖的那一行在哪个组里。
    let mine = here.and_then(|h| {
        rows[..h].iter().rev().find_map(|&r| match r {
            Row::Header(g) => Some(g),
            Row::Tab(_) => None,
        })
    });
    Some(if collapsed(group) && mine != Some(group) {
        Drop::Header(group)
    } else {
        Drop::Row { group, at }
    })
}

/// 拖动中的行：被拖的那一行（`Tab(from)`）挪到落点，按新的行排时它占的位置就是空位。落在收起的
/// 组的标题上时这一行拿掉（放进去以后看不见）。
pub fn moved_rows(rows: &[Row], from: usize, drop: Drop) -> Vec<Row> {
    let mut out: Vec<Row> = rows
        .iter()
        .copied()
        .filter(|&r| r != Row::Tab(from))
        .collect();
    let Drop::Row { group, at } = drop else {
        return out;
    };
    let Some(header) = out.iter().position(|&r| r == Row::Header(group)) else {
        return out;
    };
    // 组里的成员一直排到下一个组标题前面。
    let members = out[header + 1..]
        .iter()
        .take_while(|r| matches!(r, Row::Tab(_)))
        .count();
    out.insert(header + 1 + at.min(members), Row::Tab(from));
    out
}

/// 落点组里被拖的 tab 前后的那个成员：松手后插在它前面或后面。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    Before(TabId),
    After(TabId),
}

/// 被拖的 tab 松手后在 tab 列表里挨着谁。`shown` 是落点组里看得到的成员、`all` 是这个组的全部成员
/// （收起时藏起来的也算），都按 tab 列表的顺序，都不含被拖的 tab。组里没有别的成员时为 None：
/// tab 列表的顺序不用动。
pub fn anchor(drop: Drop, shown: &[TabId], all: &[TabId]) -> Option<Anchor> {
    match drop {
        Drop::Row { at: 0, .. } => shown.first().map(|&t| Anchor::Before(t)),
        Drop::Row { at, .. } => shown
            .get(at - 1)
            .or(shown.last())
            .map(|&t| Anchor::After(t)),
        Drop::Header(_) => all.last().map(|&t| Anchor::After(t)),
    }
}

/// 按 `anchor` 挪完以后被拖的 tab 在 tab 列表里的位置（[`crate::tabs::TabList::move_tab`] 的
/// `to`）。`order` 是现在的 tab 列表。`dragged` 或 `anchor` 不在列表里时为 None。
pub fn order_index(order: &[TabId], dragged: TabId, anchor: Anchor) -> Option<usize> {
    if !order.contains(&dragged) {
        return None;
    }
    let mut rest = order.iter().filter(|&&t| t != dragged);
    match anchor {
        Anchor::Before(t) => rest.position(|&x| x == t),
        Anchor::After(t) => rest.position(|&x| x == t).map(|i| i + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabbar::{HEADER_HEIGHT, ROW_HEIGHT, SECTION_HEIGHT, layout_rows};
    use crate::tabs::TabIds;
    use Row::{Header, Tab};

    /// 两个组：组 0 是 t0 t2，组 1 是 t1 t3。从 y = 0 起排，组标题 24、tab 30。
    fn rows() -> Vec<Row> {
        vec![Header(0), Tab(0), Tab(2), Header(1), Tab(1), Tab(3)]
    }

    /// 侧栏顶边往上挪了节标题那一行的高度：第一行从 y = 0 开始。
    fn laid(rows: &[Row]) -> Layout {
        let bar = Rect::new(0.0, -SECTION_HEIGHT, 220.0, 600.0 + SECTION_HEIGHT);
        layout_rows(bar, 0.0, 0.0, rows, 4, 0.0)
    }

    /// 行的上边：组 0 标题 0，t0 24，t2 54，组 1 标题 84，t1 108，t3 138。中点 = lead + 15。
    #[test]
    fn the_center_picks_the_group_and_the_place() {
        let (rows, l) = (rows(), laid(&rows()));
        assert_eq!(l.headers[1].y, 84.0);
        let open = |_| false;
        // 往下拖 t0：下面的行看上边。
        let at = |lead: f32| target(&l, &rows, open, Some(0), lead + ROW_HEIGHT / 2.0).unwrap();
        assert_eq!(at(-50.0), Drop::Row { group: 0, at: 0 }, "above every row");
        assert_eq!(at(24.0), Drop::Row { group: 0, at: 0 }, "where it was");
        assert_eq!(at(38.0), Drop::Row { group: 0, at: 0 }, "short of t2");
        assert_eq!(at(39.0), Drop::Row { group: 0, at: 1 }, "on t2's top edge");
        assert_eq!(at(68.0), Drop::Row { group: 0, at: 1 });
        assert_eq!(at(69.0), Drop::Row { group: 1, at: 0 }, "on group 1's top");
        assert_eq!(at(93.0), Drop::Row { group: 1, at: 1 });
        assert_eq!(at(123.0), Drop::Row { group: 1, at: 2 });
        assert_eq!(at(500.0), Drop::Row { group: 1, at: 2 }, "below every row");
        // 往上拖 t3：上面的行看下边。t1 的下边 138，组 1 标题的下边 108，t2 的下边 84。
        let up = |lead: f32| target(&l, &rows, open, Some(3), lead + ROW_HEIGHT / 2.0).unwrap();
        assert_eq!(up(138.0), Drop::Row { group: 1, at: 1 }, "where it was");
        assert_eq!(up(123.0), Drop::Row { group: 1, at: 1 }, "on t1's bottom");
        assert_eq!(up(122.0), Drop::Row { group: 1, at: 0 });
        assert_eq!(up(93.0), Drop::Row { group: 1, at: 0 });
        assert_eq!(up(92.0), Drop::Row { group: 0, at: 2 }, "above group 1");
        assert_eq!(up(68.0), Drop::Row { group: 0, at: 1 });
        // 组 1 收起着：落在它的标题上。
        let shut = |g| g == 1;
        assert_eq!(
            target(&l, &rows, shut, Some(0), 85.0),
            Some(Drop::Header(1))
        );
        assert_eq!(target(&l, &[], open, Some(0), 15.0), None, "no groups");
    }

    /// 拖的东西不在这些行里（系统拖动）：越过一行的中线就算越过了它，组标题也一样。中线：组 0
    /// 标题 12，t0 39，t2 69，组 1 标题 96，t1 123，t3 153。
    #[test]
    fn a_drag_from_outside_crosses_rows_at_their_middle() {
        let (rows, l) = (rows(), laid(&rows()));
        let open = |_| false;
        let at = |y: f32| target(&l, &rows, open, None, y).unwrap();
        assert_eq!(at(-50.0), Drop::Row { group: 0, at: 0 }, "above every row");
        assert_eq!(
            at(-SECTION_HEIGHT / 2.0),
            Drop::Row { group: 0, at: 0 },
            "on the section row: before the first row"
        );
        assert_eq!(at(38.9), Drop::Row { group: 0, at: 0 });
        assert_eq!(at(39.0), Drop::Row { group: 0, at: 1 }, "t0's middle");
        assert_eq!(at(68.9), Drop::Row { group: 0, at: 1 });
        assert_eq!(at(69.0), Drop::Row { group: 0, at: 2 }, "t2's middle");
        assert_eq!(
            at(95.9),
            Drop::Row { group: 0, at: 2 },
            "above group 1's middle"
        );
        assert_eq!(at(96.0), Drop::Row { group: 1, at: 0 }, "group 1's middle");
        assert_eq!(at(122.9), Drop::Row { group: 1, at: 0 });
        assert_eq!(at(123.0), Drop::Row { group: 1, at: 1 });
        assert_eq!(at(153.0), Drop::Row { group: 1, at: 2 });
        assert_eq!(at(500.0), Drop::Row { group: 1, at: 2 }, "below every row");
        let shut = |g| g == 1;
        assert_eq!(target(&l, &rows, shut, None, 100.0), Some(Drop::Header(1)));
        assert_eq!(
            target(&l, &rows, shut, None, 90.0),
            Some(Drop::Row { group: 0, at: 2 })
        );
        // 被拖的 tab 自己在收起的组 1 里（它是当前 tab，露着）：不算落在标题上。
        let mine = [Header(0), Tab(0), Tab(2), Header(1), Tab(1)];
        let l = laid(&mine);
        let own = |center: f32| target(&l, &mine, shut, Some(1), center);
        assert_eq!(
            own(123.0),
            Some(Drop::Row { group: 1, at: 0 }),
            "its own row"
        );
        assert_eq!(
            own(110.0),
            Some(Drop::Row { group: 1, at: 0 }),
            "past its header"
        );
        assert_eq!(own(60.0), Some(Drop::Row { group: 0, at: 1 }));
        // 从这里拖出去的 tab 不在行里：`from` 是一个不在 `rows` 里的下标也按中线算。
        assert_eq!(
            target(&l, &rows, open, Some(9), 39.0),
            Some(Drop::Row { group: 0, at: 1 })
        );
    }

    /// 被拖的那一行挪到落点；其他组不让位，跟着被拖的那一行进出整体挪一行。
    #[test]
    fn the_dragged_row_moves_into_the_gap() {
        let rows = rows();
        assert_eq!(
            moved_rows(&rows, 0, Drop::Row { group: 1, at: 1 }),
            [Header(0), Tab(2), Header(1), Tab(1), Tab(0), Tab(3)]
        );
        assert_eq!(
            moved_rows(&rows, 0, Drop::Row { group: 0, at: 1 }),
            [Header(0), Tab(2), Tab(0), Header(1), Tab(1), Tab(3)]
        );
        assert_eq!(
            moved_rows(&rows, 3, Drop::Row { group: 0, at: 9 }),
            [Header(0), Tab(0), Tab(2), Tab(3), Header(1), Tab(1)],
            "past the end of the group"
        );
        assert_eq!(
            moved_rows(&rows, 0, Drop::Header(1)),
            [Header(0), Tab(2), Header(1), Tab(1), Tab(3)],
            "into a collapsed group: not shown"
        );
        // 挪完排出来，空位（被拖的那一行）在组 1 里，组 0 的标题不动。
        let l = laid(&moved_rows(&rows, 0, Drop::Row { group: 1, at: 1 }));
        assert_eq!(l.headers[0].y, 0.0);
        assert_eq!(l.headers[1].y, ROW_HEIGHT + HEADER_HEIGHT);
        assert_eq!(l.tabs[0].tab.y, 2.0 * HEADER_HEIGHT + 2.0 * ROW_HEIGHT);
    }

    /// 插在看得到的成员前后；收起的组排在全部成员（藏起来的也算）的最后；组里没别人时不挪。
    /// 换成 tab 列表的位置时被拖的那个不算。
    #[test]
    fn drops_land_next_to_a_member() {
        let mut ids = TabIds::default();
        let t: Vec<TabId> = (0..5).map(|_| ids.alloc()).collect();
        let shown = [t[1], t[3]];
        let all = [t[1], t[3], t[4]];
        let row = |at| Drop::Row { group: 0, at };
        assert_eq!(anchor(row(0), &shown, &all), Some(Anchor::Before(t[1])));
        assert_eq!(anchor(row(1), &shown, &all), Some(Anchor::After(t[1])));
        assert_eq!(anchor(row(2), &shown, &all), Some(Anchor::After(t[3])));
        assert_eq!(anchor(row(7), &shown, &all), Some(Anchor::After(t[3])));
        assert_eq!(
            anchor(Drop::Header(0), &[], &all),
            Some(Anchor::After(t[4]))
        );
        assert_eq!(anchor(row(0), &[], &[]), None);
        assert_eq!(anchor(Drop::Header(0), &[], &[]), None);

        // 列表 t0 t1 t2 t3 t4，拖 t2。
        let order = &t[..];
        assert_eq!(order_index(order, t[2], Anchor::Before(t[1])), Some(1));
        assert_eq!(
            order_index(order, t[2], Anchor::After(t[1])),
            Some(2),
            "stays"
        );
        assert_eq!(order_index(order, t[2], Anchor::After(t[3])), Some(3));
        assert_eq!(order_index(order, t[2], Anchor::After(t[4])), Some(4));
        assert_eq!(order_index(order, t[0], Anchor::After(t[4])), Some(4));
        assert_eq!(order_index(order, t[4], Anchor::Before(t[0])), Some(0));
        let stranger = ids.alloc();
        assert_eq!(order_index(order, stranger, Anchor::Before(t[0])), None);
        assert_eq!(order_index(order, t[0], Anchor::Before(stranger)), None);
    }
}
