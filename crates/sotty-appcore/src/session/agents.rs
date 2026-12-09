use super::*;

impl Session {
    /// agent 上报带的 `SOTTY_PANE_ID` 是哪个 pane。
    pub(super) fn pane_by_uuid(&self, pane_id: &str) -> Option<PaneId> {
        self.panes.find(|p| p.pane_id == pane_id)
    }

    /// agent 状态变了之后：用户正看着这个 tab 时，done 直接算已读；然后重画 tab 栏。
    pub(super) fn agent_changed(&mut self, tab: TabId) {
        let Some(win) = self.windows.of_tab(tab) else {
            return;
        };
        if self.active_tab(win) == Some(tab) {
            self.mark_active_seen(win);
        }
        self.redraw(win);
    }

    /// pane 的 agent 状态变了：按它所在的 tab 走 [`Session::agent_changed`]。
    pub(super) fn pane_agent_changed(&mut self, id: PaneId) {
        if let Some(tab) = self.panes.tab_of(id) {
            self.agent_changed(tab);
        }
    }

    pub(super) fn handle_agent_event(&mut self, event: sotty_ipc::AgentEvent) {
        let Some(id) = self.pane_by_uuid(&event.auth.pane_id) else {
            return;
        };
        let kind = sotty_agents::AgentKind::from_app(&event.agent);
        let outcome = sotty_agents::hooks::interpret(&kind, &event.event, &event.payload);
        let Some(pane) = self.panes.get_mut(id) else {
            return;
        };
        let accepted = pane
            .agent
            .on_hook(kind, outcome, event.agent_pid, Instant::now());
        debug!("{}", event_line(&event, &pane.pane_id, accepted));
        self.pane_agent_changed(id);
    }

    /// 有输出、或者前台可能换了：没有标题的 pane 按需重算后备标题（`Pane::title_activity`，
    /// 限频），变了就更新窗口标题和 tab 栏。
    pub(super) fn title_activity(&mut self, id: PaneId) {
        let changed = self
            .panes
            .get_mut(id)
            .is_some_and(|pane| pane.title_activity(Instant::now()));
        if changed {
            self.pane_title_changed(id);
        }
    }

    /// pane 显示的标题变了：按它所在的 tab 走 [`Session::title_changed`]。
    pub(super) fn pane_title_changed(&mut self, id: PaneId) {
        if let Some(tab) = self.panes.tab_of(id) {
            self.title_changed(tab);
        }
        // 手机在看的终端：每个窗口的遮罩上写着它的标题。
        if self.phone_pane() == Some(id) {
            self.instance_mask_changed();
        }
    }

    /// 显示的标题变了：活动 tab 的话窗口标题跟着变；tab 栏显示每个 tab 的标题，后台 tab 也要重画。
    pub(super) fn title_changed(&mut self, tab: TabId) {
        let Some(win) = self.windows.of_tab(tab) else {
            return;
        };
        if self.active_tab(win) == Some(tab) {
            self.update_title(win);
        }
        self.redraw(win);
    }

    /// 有输出、或者 shell 开始一条命令时，请求一次进程探测（每个 pane 每秒最多一次）。
    pub(super) fn maybe_probe(&mut self, id: PaneId) {
        let Some(prober) = &self.prober else { return };
        let Some(pane) = self.panes.get_mut(id) else {
            return;
        };
        // 限频时 Pane 记下推迟的这一次，间隔一到由 about_to_wait 补上（见 `agent_timers`）。
        if pane.want_probe(Instant::now())
            && let Some(pgid) = pane.foreground_pgid()
        {
            prober.request(id, pgid);
        }
    }

    /// agent 的定时事情到点了：补上被推迟的探测；融合窗口结束让 tab 图标变了，重画
    /// （tab 栏按状态缓存，状态变了才重建），用户正看着的那次 done 记为已读。
    /// 除了渲染以外要按时醒来的事：agent 的定时（融合窗口、补探测）、拖选区的自动滚动和
    /// 配置重载的去抖。
    pub(super) fn timers(&self) -> Option<Instant> {
        let windows = self.windows.iter().flat_map(|w| {
            [
                w.autoscroll_at,
                w.scrollbar.hide_at(),
                w.blink_wake_at,
                w.catch_up_at,
                w.view.as_ref().and_then(|v| v.live_resize_check),
                w.view
                    .as_ref()
                    .and_then(|v| v.status_notice.as_ref())
                    .map(|n| n.1),
                w.view
                    .as_ref()
                    .and_then(|v| v.held_since)
                    .map(|t| t + WAKEUP_HOLD_MAX),
            ]
        });
        [
            self.agent_wake_at,
            self.reload_debounce.due(),
            self.seed_expiry(),
            self.remote_deadline(),
            self.direct_deadline(),
            self.share_deadline(),
            #[cfg(feature = "frame-stats")]
            self.bench
                .as_ref()
                .and_then(crate::frame_bench::Bench::wake),
        ]
        .into_iter()
        .chain(windows)
        .flatten()
        .min()
    }

    /// `due` 是这次醒来定的时刻（[`Session::tick`] 的 `agent_wake_at`），不晚于 `now`。
    pub(super) fn agent_timers(&mut self, due: Instant, now: Instant) {
        // 融合窗口在 `due` 结束时 tab 图标会变；只是补探测（结果之后经消息回来）、补算标题
        // （变了自己重画）时画面不变。比较 `due` 之前一刻和现在画出来的样子，变了才重画。
        let just_before = due.checked_sub(Duration::from_nanos(1)).unwrap_or(due);
        let before: Vec<_> = self
            .panes
            .iter()
            .map(|(id, p)| (id, p.agent_view(just_before)))
            .collect();
        let probes: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(_, p)| p.probe_pending && probe::due(p.last_probe, now))
            .map(|(id, _)| id)
            .collect();
        for id in probes {
            self.maybe_probe(id);
        }
        for pane in self.panes.values_mut() {
            if pane.startup_line.as_ref().is_some_and(|&(_, at)| at <= now) {
                pane.type_startup_line();
            }
        }
        let retitled: Vec<PaneId> = self
            .panes
            .iter_mut()
            .filter_map(|(id, pane)| pane.title_timer(now).then_some(id))
            .collect();
        for id in retitled {
            self.pane_title_changed(id);
        }
        for win in self.windows.ids() {
            self.mark_active_seen(win);
        }
        // 画出来的样子变了的 pane，重画它所在的窗口。
        let changed: Vec<WindowId> = before
            .into_iter()
            .filter(|(id, view)| {
                self.panes
                    .get(*id)
                    .is_some_and(|p| p.agent_view(now) != *view)
            })
            .filter_map(|(id, _)| self.windows.of_tab(self.panes.tab_of(id)?))
            .collect();
        for win in changed {
            self.redraw(win);
        }
    }

    pub(super) fn handle_agent_report(&mut self, report: sotty_ipc::AgentReport) {
        let Some(id) = self.pane_by_uuid(&report.auth.pane_id) else {
            return;
        };
        let Some(state) =
            ipc::report_state(&report.state, report.kind.as_deref(), report.msg.as_deref())
        else {
            // state 是 `sotty agent report --state` 原样给的，可能是任何文字：只给字节数。
            debug!(
                "ignored agent.report with an unknown state of {} bytes",
                report.state.len()
            );
            return;
        };
        if let Some(pane) = self.panes.get_mut(id) {
            debug!("agent.report {} from pane {}", report.state, pane.pane_id);
            pane.agent
                .on_report(state, report.agent_pid, Instant::now());
        }
        self.pane_agent_changed(id);
    }

    /// `tab_index` 是 tab 在它的窗口里排第几。
    pub(super) fn session_list(&self, reveal: bool) -> Vec<sotty_ipc::SessionInfo> {
        let now = Instant::now();
        self.windows
            .iter()
            .flat_map(|w| {
                let active = w.tabs.active();
                w.tabs.iter().enumerate().flat_map(move |(tab_index, tab)| {
                    // 分屏时列出每个 pane；active 是活动 tab 的焦点 pane。
                    let focused = self.panes.focused_id(tab);
                    self.panes
                        .tree(tab)
                        .map(PaneTree::panes)
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(move |id| {
                            let pane = self.panes.get(id)?;
                            let active = active == Some(tab) && focused == Some(id);
                            let mut info = pane.session_info(tab_index, active, reveal);
                            if let Some(agent) = &mut info.agent {
                                self.describe_agent(id, agent, reveal, now);
                            }
                            Some(info)
                        })
                })
            })
            .collect()
    }

    /// Dock 图标的角标、"跳一下"和 agent 的系统通知（规则见 `attention.rs`）。
    #[cfg(target_os = "macos")]
    pub(super) fn sync_attention(&mut self, now: Instant) {
        use crate::attention::{Notice, TabView, badge_count, badge_label};
        // 分屏时角标按 tab 数、按 pane 判断，跳不跳按 pane 记（attention.rs）。用户看得到的
        // pane 和 `mark_active_seen` 算已读的是同一批：有焦点的窗口的活动 tab 里画出来的
        // （[`shown`]），放大时藏起来的 pane 算没在看。所有窗口的 tab 都算。
        let mut tabs = Vec::new();
        let mut panes: Vec<TabView<PaneId>> = Vec::new();
        // 和 `panes` 一一对应：pane 在哪个窗口的哪个 tab。
        let mut owners = Vec::new();
        for w in self.windows.iter() {
            let focused = w.view.as_ref().is_some_and(|v| v.focused);
            let active = w.tabs.active();
            for tab in w.tabs.iter() {
                let Some(tree) = self.panes.tree(tab) else {
                    continue;
                };
                let start = panes.len();
                for id in tree.panes() {
                    let Some(pane) = self.panes.get(id) else {
                        continue;
                    };
                    panes.push(TabView {
                        tab: id,
                        status: pane.tab_status(now),
                        visible: focused && active == Some(tab) && shown(tree, id),
                        agent_done: pane
                            .agent
                            .status(now)
                            .is_some_and(|s| s.state == sotty_agents::AgentState::Done),
                    });
                    owners.push((w.id, tab));
                }
                tabs.push(start..panes.len());
            }
        }
        let label = badge_label(badge_count(tabs.into_iter().map(|r| &panes[r])));
        if label != self.dock_badge {
            self.effects.push_app(AppEffect::DockBadge(label.clone()));
            self.dock_badge = label;
        }
        let notices = self.attention.update(&panes, self.app_active);
        // 一个 tab 最多发一条通知：几个 pane 同时有时 Blocked 优先。
        let mut notified: Vec<TabId> = Vec::new();
        for kind in [Notice::Blocked, Notice::Done] {
            for &(pane, n) in &notices {
                let Some(i) = panes.iter().position(|p| p.tab == pane) else {
                    continue;
                };
                let (win, tab) = owners[i];
                if n != kind || notified.contains(&tab) {
                    continue;
                }
                notified.push(tab);
                let title = self.tab_title(tab);
                self.effects
                    .push_window(win, WindowEffect::AgentNotify { tab, kind, title });
            }
        }
        for &(pane, _) in &notices {
            self.term_notices.agent_notified(pane, now);
        }
        if notices.iter().any(|&(_, n)| n == Notice::Blocked) {
            self.effects.push_app(AppEffect::RequestAttention);
        }
        self.send_term_notices(&panes, &owners, now);
    }

    /// 程序要发的系统通知（OSC 9、777、99）：清理好排着，等 [`Session::sync_attention`] 判断。
    pub(super) fn queue_term_notice(
        &mut self,
        pane: PaneId,
        title: Option<&str>,
        body: &str,
        silent: bool,
    ) {
        #[cfg(target_os = "macos")]
        self.pending_term_notices.push(crate::term_notice::Notice {
            pane,
            title: title.and_then(crate::sanitize::notice_title),
            body: crate::sanitize::notice_body(body),
            silent,
        });
        #[cfg(not(target_os = "macos"))]
        let _ = (pane, title, body, silent);
    }

    /// 排着的终端通知交给 [`crate::term_notice`] 判断，要发的变成 TERM_NOTIFY。`panes`、`owners`
    /// 同 [`Session::sync_attention`]。
    #[cfg(target_os = "macos")]
    fn send_term_notices(
        &mut self,
        panes: &[crate::attention::TabView<PaneId>],
        owners: &[(WindowId, TabId)],
        now: Instant,
    ) {
        let pending = std::mem::take(&mut self.pending_term_notices);
        if pending.is_empty() {
            return;
        }
        let owner = |pane: PaneId| {
            let i = panes.iter().position(|p| p.tab == pane)?;
            Some((panes[i].visible, owners[i]))
        };
        // 这个 tab 有用户还没看到的 agent 通知（包括这一批刚发的）：两种通知共用一条横幅，终端
        // 通知会把它替换掉，不发（用户 10-27 定，term-notify.md §4.2）。
        let unseen: Vec<TabId> = panes
            .iter()
            .zip(owners)
            .filter(|(p, _)| self.attention.unseen_notice(p.tab))
            .map(|(_, &(_, tab))| tab)
            .collect();
        // pane 已经关了（不在任何窗口里）的也丢掉。
        let send = self
            .term_notices
            .select(pending, self.app_active, now, |pane| {
                owner(pane).is_none_or(|(visible, (_, tab))| visible || unseen.contains(&tab))
            });
        for n in send {
            let Some((_, (win, tab))) = owner(n.pane) else {
                continue;
            };
            // 程序给了标题时副标题是 tab 标题，好知道是哪个 tab。tab 标题不会是空的（最后落到
            // pane::DEFAULT_TITLE）。
            let tab_title = self.tab_title(tab);
            let (title, subtitle) = match n.title {
                Some(title) => (title, tab_title),
                None => (tab_title, String::new()),
            };
            self.effects.push_window(
                win,
                WindowEffect::TermNotify {
                    tab,
                    title,
                    subtitle,
                    body: n.body,
                    silent: n.silent,
                },
            );
        }
    }
}

/// 收到 hook 事件时记的那行日志。agent 和事件名是对端发的，截到 [`sotty_ipc::MAX_QUOTED`] 字节。
fn event_line(event: &sotty_ipc::AgentEvent, pane_id: &str, accepted: bool) -> String {
    format!(
        "agent.event {} {} from pane {pane_id}{}",
        sotty_ipc::quoted(&event.agent),
        sotty_ipc::quoted(&event.event),
        if accepted {
            ""
        } else {
            " (ignored: nested agent)"
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_lines_cut_long_names() {
        let mut event = sotty_ipc::AgentEvent {
            v: sotty_ipc::PROTOCOL_VERSION,
            auth: sotty_ipc::Auth {
                pane_id: "p".into(),
                token: "t".into(),
            },
            agent: "claude".into(),
            event: "Stop".into(),
            agent_pid: None,
            payload: serde_json::json!({ "msg": "~/secret" }),
        };
        assert_eq!(
            event_line(&event, "p", true),
            r#"agent.event "claude" "Stop" from pane p"#
        );
        event.agent = "a".repeat(1000);
        event.event = "e".repeat(65);
        assert_eq!(
            event_line(&event, "p", false),
            format!(
                "agent.event \"{}\"… (1000 bytes) \"{}\"… (65 bytes) from pane p (ignored: nested agent)",
                "a".repeat(64),
                "e".repeat(64)
            )
        );
    }
}
