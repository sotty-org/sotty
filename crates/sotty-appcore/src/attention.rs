//! Dock 图标的角标和"跳一下"该怎么显示（sotty-f1 2026-10-20 定的规则）。纯逻辑，AppKit 调用在
//! Swift 外壳（`macos/SottyShell/Runtime.swift`）。
//!
//! - 角标：数"不是用户正看着的 tab、状态为 Blocked 或者 Done 还没看过"的 tab。用户正看着 =
//!   活动 tab 并且窗口有焦点；Sotty 在后台时，活动 tab 也算没在看。
//! - 跳一下：Sotty 在后台、有 tab 新变成 Blocked 时，用 informational 模式跳一次，Done 不跳。Sotty
//!   在前台时变成的 Blocked，之后转到后台也不补跳。同一个 tab 跳过之后，要等用户看过它，再变成
//!   Blocked 才算新的一次。
//! - "新的一次 Blocked"按状态转换算：上一轮不是 Blocked、这一轮是。不能看 agent 状态的 `since`：
//!   它是最近一条信号的时间，同一次 Blocked 里再来一条信号（比如权限确认之后 60 秒的
//!   idle_prompt）也会变。两轮之间 Blocked → Working → Blocked 来回一趟时看不出来，算同一次；
//!   每轮事件之后都会更新，这种情况只在一批事件里同时发生时才会出现。
//! - 从 Done 直接变成的 Blocked 不算新的一次，不跳：Claude 一轮结束 60 秒后，idle_prompt 会把
//!   Done 变成 Blocked(Question)，这不是新的事情。只有从别的状态进入 Blocked 才跳。角标照常数
//!   （没读过的 Done 本来就算在里面）。
//! - 系统通知（direction.md S3，sotty-f6 2026-10-23 定）：跳一下的同时发一条 Blocked 通知。另外
//!   Done 也通知，规则对称：Sotty 在后台、pane 不在用户眼前、新变成 Done（上一轮 agent 不是
//!   Done），在前台时变成的不补发；通知过之后要等用户看过这个 pane，下一次 Done 才通知。Done 的
//!   这份"通知过"和 Blocked 的分开记：共用的话，没看过的 Done 会挡住之后新的一次 Blocked，"跳一下"
//!   的行为就变了。

use std::collections::HashMap;
use std::hash::Hash;

use crate::tabbar::TabStatus;
use crate::tabs::TabId;

/// 一个 tab 此刻的情况。分屏时"跳一下"按 pane 记（`K` 是 `PaneId`，`visible` 是它所在的 tab
/// 的）：同一个 tab 里另一个 pane 新变成 Blocked 也算新的一次。角标照样按 tab 数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabView<K = TabId> {
    pub tab: K,
    /// tab 上显示的状态（Done 已读时是 DoneSeen，见 `Pane::tab_status`）。
    pub status: Option<TabStatus>,
    /// 用户正看着它：活动 tab，并且窗口有焦点。
    pub visible: bool,
    /// agent 此刻是 Done，读没读过都算。
    pub agent_done: bool,
}

/// 角标上的数：每一项是一个 tab 里的 pane（没分屏时只有一个）。tab 里有一个 pane 不在用户
/// 眼前、状态是 Blocked 或者没看过的 Done，就算这个 tab。按 pane 判断，不看 tab 汇总出来的
/// 那一个状态：汇总按显示的优先级取，以后改了优先级也不能让角标漏数。
pub fn badge_count<'a, K: 'a>(tabs: impl IntoIterator<Item = &'a [TabView<K>]>) -> usize {
    tabs.into_iter()
        .filter(|panes| {
            panes.iter().any(|p| {
                !p.visible && matches!(p.status, Some(TabStatus::Blocked(_) | TabStatus::Done))
            })
        })
        .count()
}

/// 角标的文字：0 时不显示。
pub fn badge_label(count: usize) -> Option<String> {
    (count > 0).then(|| count.to_string())
}

/// 要通知用户的一件事（[`Attention::update`] 的结果）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// 新的一次 Blocked：跳一下，并发通知。
    Blocked,
    /// 新变成 Done：只发通知，不跳。
    Done,
}

/// 记着每个 tab（分屏时是每个 pane）跳过、通知过没有。
#[derive(Debug)]
pub struct Attention<K = TabId> {
    tabs: HashMap<K, Mark>,
}

impl<K> Default for Attention<K> {
    fn default() -> Self {
        Attention {
            tabs: HashMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Mark {
    /// 跳过之后、用户看到它之前为 false：这期间再变成 Blocked 也不跳。
    armed: bool,
    /// 上一轮是不是 Blocked（判断是不是新的一次）。
    blocked: bool,
    /// 上一轮 agent 是不是 Done：从 Done 变成的 Blocked 不算新的一次。
    done: bool,
    /// 这一次 Blocked 已经处理过（跳过、在前台时出现，或者用户看到过）。
    handled: bool,
    /// Done 的 `armed`：通知过之后、用户看到它之前为 false。
    done_armed: bool,
    /// 这一次 Done 已经处理过（通知过、在前台时出现，或者用户看到过）。
    done_handled: bool,
}

impl Default for Mark {
    fn default() -> Self {
        Mark {
            armed: true,
            blocked: false,
            done: false,
            handled: false,
            done_armed: true,
            done_handled: false,
        }
    }
}

impl<K: Copy + Eq + Hash> Attention<K> {
    /// 按 tab 现在的情况更新，返回这次要通知的：`(tab, 哪种)`，一个 tab 最多一项。有
    /// [`Notice::Blocked`] 就要跳一下。`app_active` 为 false 表示 Sotty 在后台。
    ///
    /// 这里的 tab 在分屏时是 pane。调用方（`Session::sync_attention`）同一批里一个 tab 只发一条，
    /// Blocked 优先：被压掉的那个 pane 的 Done 在这里已经算通知过了，要等用户看过它才会再发。
    pub fn update(&mut self, tabs: &[TabView<K>], app_active: bool) -> Vec<(K, Notice)> {
        self.tabs.retain(|id, _| tabs.iter().any(|t| t.tab == *id));
        let mut notices = Vec::new();
        for t in tabs {
            let mark = self.tabs.entry(t.tab).or_default();
            let blocked = matches!(t.status, Some(TabStatus::Blocked(_)));
            if blocked && !mark.blocked {
                // 从 Done 过来的（idle_prompt）不跳，当作已经处理过。对所有 agent 都这样，
                // 不只 Claude Code（sotty-f6 定的，用户可以推翻，见 sotty-shell.md §7 第 15 项）。
                mark.handled = mark.done;
            }
            if t.agent_done && !mark.done {
                mark.done_handled = false;
            }
            mark.blocked = blocked;
            mark.done = t.agent_done;
            if t.visible {
                // 用户看到了：下一次 Blocked、Done 可以再通知；正在的这一次算处理过。
                mark.armed = true;
                mark.done_armed = true;
                mark.handled |= blocked;
                mark.done_handled |= t.agent_done;
                continue;
            }
            // Sotty 在前台时变成的：角标、tab 上的状态已经能看到，之后转到后台也不补发。
            if blocked && !mark.handled {
                mark.handled = true;
                if !app_active && mark.armed {
                    mark.armed = false;
                    notices.push((t.tab, Notice::Blocked));
                    continue;
                }
            }
            if t.agent_done && !mark.done_handled {
                mark.done_handled = true;
                if !app_active && mark.done_armed {
                    mark.done_armed = false;
                    notices.push((t.tab, Notice::Done));
                }
            }
        }
        notices
    }

    /// 发过 agent 通知（Blocked 或 Done），用户还没看到这个 tab（分屏时是 pane）。
    pub fn unseen_notice(&self, tab: K) -> bool {
        self.tabs
            .get(&tab)
            .is_some_and(|m| !m.armed || !m.done_armed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::TabIds;

    struct World {
        ids: Vec<TabId>,
        status: Vec<Option<TabStatus>>,
        /// agent 的原始状态是不是 Done（已读的 Done 在 `status` 里是 None）。
        done: Vec<bool>,
        active: usize,
        focused: bool,
    }

    impl World {
        fn new(n: usize) -> World {
            let mut tabs = TabIds::default();
            let ids = (0..n).map(|_| tabs.alloc()).collect();
            World {
                ids,
                status: vec![None; n],
                done: vec![false; n],
                active: 0,
                focused: true,
            }
        }

        /// 带原因的 Blocked；角标那条测试用不带原因的，两种都算 Blocked。
        fn blocked(&mut self, i: usize) {
            let reason = Some(sotty_agents::BlockedReason::Permission);
            self.set(i, Some(TabStatus::Blocked(reason)));
        }

        fn set(&mut self, i: usize, s: Option<TabStatus>) {
            self.status[i] = s;
            self.done[i] = s == Some(TabStatus::Done);
        }

        fn views(&self) -> Vec<TabView> {
            self.ids
                .iter()
                .zip(&self.status)
                .enumerate()
                .map(|(i, (&tab, &status))| TabView {
                    tab,
                    status,
                    visible: self.focused && i == self.active,
                    agent_done: self.done[i],
                })
                .collect()
        }

        fn count(&self) -> usize {
            badge_count(self.views().chunks(1))
        }

        fn close(&mut self, i: usize) {
            self.ids.remove(i);
            self.status.remove(i);
            self.done.remove(i);
            if i < self.active {
                self.active -= 1;
            }
            self.active = self.active.min(self.ids.len().saturating_sub(1));
        }
    }

    /// 这次要不要跳（有 Blocked 通知）。
    fn bounced(notices: Vec<(TabId, Notice)>) -> bool {
        notices.iter().any(|&(_, n)| n == Notice::Blocked)
    }

    /// 分屏的 tab：有一个 pane 要算就算这个 tab，两个都要算也只算一次。Error 和没看过的 Done
    /// 在同一个 tab 里时也算（不能只看汇总出来的那一个状态）。
    #[test]
    fn badge_counts_a_split_tab_once_when_any_pane_needs_attention() {
        let pane = |status| TabView {
            tab: 0u8,
            status: Some(status),
            visible: false,
            agent_done: false,
        };
        let error_and_done = [pane(TabStatus::Error), pane(TabStatus::Done)];
        let done_and_error = [pane(TabStatus::Done), pane(TabStatus::Error)];
        let both_blocked = [
            pane(TabStatus::Blocked(None)),
            pane(TabStatus::Blocked(None)),
        ];
        let error_and_working = [pane(TabStatus::Error), pane(TabStatus::Working)];
        assert_eq!(badge_count([&error_and_done[..]]), 1);
        assert_eq!(badge_count([&done_and_error[..]]), 1);
        assert_eq!(badge_count([&both_blocked[..]]), 1);
        assert_eq!(badge_count([&error_and_working[..]]), 0);
        // 看过的 Done 不算。
        assert_eq!(badge_count([&[pane(TabStatus::DoneSeen)][..]]), 0);
    }

    #[test]
    fn badge_counts_blocked_and_unread_done_outside_the_visible_tab() {
        let mut w = World::new(4);
        w.blocked(1);
        w.set(2, Some(TabStatus::Done));
        w.set(3, Some(TabStatus::Working));
        assert_eq!(w.count(), 2);
        // 正看着的 tab 不算。
        w.blocked(0);
        assert_eq!(w.count(), 2);
        // 切过去：那个 tab 不算了（Done 由 app 标成已读，状态变 None）。
        w.active = 2;
        w.set(2, None);
        assert_eq!(w.count(), 2, "tab 0 is now out of sight");
        // 窗口失焦：活动 tab 也算没在看。
        w.focused = false;
        w.blocked(2);
        assert_eq!(w.count(), 3);
        // 回来。
        w.focused = true;
        assert_eq!(w.count(), 2);
        // 关掉一个 Blocked 的 tab。
        w.close(1);
        assert_eq!(w.count(), 1);
        assert_eq!(badge_label(0), None);
        assert_eq!(badge_label(3).as_deref(), Some("3"));
    }

    #[test]
    fn bounces_once_per_blocked_until_seen() {
        let mut w = World::new(2);
        let mut a = Attention::default();
        // Sotty 在前台：后台 tab 变 Blocked，不跳。
        w.blocked(1);
        assert!(!bounced(a.update(&w.views(), true)));
        // 转到后台：前台时就有的那次 Blocked 不补跳。同一次 Blocked 里再来信号（agent 的
        // since 会变，状态还是 Blocked）也不算新的一次。
        w.focused = false;
        assert!(!bounced(a.update(&w.views(), false)));
        assert!(!bounced(a.update(&w.views(), false)));
        // 在后台新进入 Blocked：跳一次，之后不再跳。
        w.set(1, Some(TabStatus::Working));
        assert!(!bounced(a.update(&w.views(), false)));
        w.blocked(1);
        assert!(bounced(a.update(&w.views(), false)));
        assert!(!bounced(a.update(&w.views(), false)));
        // 没看过之前又进了一次 Blocked：不跳。
        w.set(1, Some(TabStatus::Working));
        assert!(!bounced(a.update(&w.views(), false)));
        w.blocked(1);
        assert!(!bounced(a.update(&w.views(), false)));
        // 回来看了这个 tab，再切走、转后台：还是同一次 Blocked，不跳。
        w.focused = true;
        w.active = 1;
        assert!(!bounced(a.update(&w.views(), true)));
        w.active = 0;
        w.focused = false;
        assert!(!bounced(a.update(&w.views(), false)));
        // 看过之后新的一次 Blocked：跳。
        w.set(1, None);
        assert!(!bounced(a.update(&w.views(), false)));
        w.blocked(1);
        assert!(bounced(a.update(&w.views(), false)));
        // Done 不跳。
        w.set(0, Some(TabStatus::Done));
        assert!(!bounced(a.update(&w.views(), false)));
    }

    #[test]
    fn blocked_right_after_done_does_not_bounce() {
        let mut w = World::new(2);
        let mut a = Attention::default();
        w.focused = false;
        // Claude 一轮结束（Done，没读），60 秒后 idle_prompt 变成 Blocked(Question)：不跳。
        w.set(1, Some(TabStatus::Done));
        assert!(!bounced(a.update(&w.views(), false)));
        w.blocked(1);
        assert!(!bounced(a.update(&w.views(), false)));
        assert_eq!(w.count(), 1, "the badge still counts it");
        // 读过的 Done（显示为 None，agent 仍是 Done）也一样。
        w.set(1, None);
        w.done[1] = true;
        assert!(!bounced(a.update(&w.views(), false)));
        w.blocked(1);
        assert!(!bounced(a.update(&w.views(), false)));
        // 用户回了一句、Claude 又开始干活，之后要权限：这是新的一次，跳。
        w.set(1, Some(TabStatus::Working));
        assert!(!bounced(a.update(&w.views(), false)));
        w.blocked(1);
        assert!(bounced(a.update(&w.views(), false)));
    }

    #[test]
    fn the_active_tab_counts_when_sotty_is_in_the_background() {
        let mut w = World::new(1);
        let mut a = Attention::default();
        w.focused = false;
        w.blocked(0);
        assert_eq!(w.count(), 1);
        assert!(bounced(a.update(&w.views(), false)));
        // 关掉 tab 后记录也清掉；同一个 id 不会复用，所以只是不留垃圾。
        w.close(0);
        assert!(!bounced(a.update(&w.views(), false)));
        assert!(a.tabs.is_empty());
    }

    /// Blocked 的通知和跳一下是同一件事，带着是哪个 tab。
    #[test]
    fn a_new_blocked_notifies_the_tab_it_bounces_for() {
        let mut w = World::new(3);
        let mut a = Attention::default();
        w.focused = false;
        w.blocked(2);
        assert_eq!(a.update(&w.views(), false), [(w.ids[2], Notice::Blocked)]);
        assert_eq!(a.update(&w.views(), false), []);
    }

    #[test]
    fn done_notifies_once_until_seen() {
        let mut w = World::new(2);
        let mut a = Attention::default();
        // Sotty 在前台时变成的 Done：不通知，转到后台也不补发。
        w.set(1, Some(TabStatus::Working));
        assert_eq!(a.update(&w.views(), true), []);
        w.set(1, Some(TabStatus::Done));
        assert_eq!(a.update(&w.views(), true), []);
        w.focused = false;
        assert_eq!(a.update(&w.views(), false), []);
        // 在后台新变成 Done：通知一次，只通知（不跳），之后不再通知。
        w.set(1, Some(TabStatus::Working));
        assert_eq!(a.update(&w.views(), false), []);
        w.set(1, Some(TabStatus::Done));
        assert_eq!(a.update(&w.views(), false), [(w.ids[1], Notice::Done)]);
        assert_eq!(a.update(&w.views(), false), []);
        // 没看过之前又做完一轮：不通知。
        w.set(1, Some(TabStatus::Working));
        assert_eq!(a.update(&w.views(), false), []);
        w.set(1, Some(TabStatus::Done));
        assert_eq!(a.update(&w.views(), false), []);
        // 回来看了，再切走、转后台：还是同一次 Done，不通知。
        w.focused = true;
        w.active = 1;
        assert_eq!(a.update(&w.views(), true), []);
        w.active = 0;
        w.focused = false;
        assert_eq!(a.update(&w.views(), false), []);
        // 看过之后新的一次 Done：通知。
        w.set(1, Some(TabStatus::Working));
        assert_eq!(a.update(&w.views(), false), []);
        w.set(1, Some(TabStatus::Done));
        assert_eq!(a.update(&w.views(), false), [(w.ids[1], Notice::Done)]);
    }

    /// 通知过的 Blocked、Done 都算"还没看到"，用户看到这个 tab 以后不算。
    #[test]
    fn notices_stay_unseen_until_the_tab_is_seen() {
        let mut w = World::new(3);
        let mut a = Attention::default();
        w.focused = false;
        w.blocked(1);
        w.set(2, Some(TabStatus::Done));
        assert_eq!(a.update(&w.views(), false).len(), 2);
        let unseen = |a: &Attention| {
            (0..3)
                .map(|i| a.unseen_notice(w.ids[i]))
                .collect::<Vec<_>>()
        };
        assert_eq!(unseen(&a), [false, true, true]);
        w.focused = true;
        w.active = 1;
        a.update(&w.views(), true);
        w.active = 2;
        a.update(&w.views(), true);
        assert_eq!(unseen(&a), [false, false, false]);
    }

    /// Done 和 Blocked 各记各的"通知过"（sotty-f6 2026-10-23 定）：Blocked 通知过、没去看，
    /// 之后做完了照样通知 Done；没看过的 Done 也不挡之后新的一次 Blocked。
    #[test]
    fn done_and_blocked_are_armed_separately() {
        let mut w = World::new(2);
        let mut a = Attention::default();
        w.focused = false;
        w.blocked(1);
        assert_eq!(a.update(&w.views(), false), [(w.ids[1], Notice::Blocked)]);
        w.set(1, Some(TabStatus::Working));
        assert_eq!(a.update(&w.views(), false), []);
        w.set(1, Some(TabStatus::Done));
        assert_eq!(a.update(&w.views(), false), [(w.ids[1], Notice::Done)]);

        let mut w = World::new(2);
        let mut a = Attention::default();
        w.focused = false;
        w.set(1, Some(TabStatus::Done));
        assert_eq!(a.update(&w.views(), false), [(w.ids[1], Notice::Done)]);
        w.set(1, Some(TabStatus::Working));
        assert_eq!(a.update(&w.views(), false), []);
        w.blocked(1);
        assert_eq!(a.update(&w.views(), false), [(w.ids[1], Notice::Blocked)]);
    }
}
