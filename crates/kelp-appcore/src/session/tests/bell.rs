// 响铃：用户没在看的 pane 响铃时 tab 上标一个喇叭，看到时清掉（docs/design/term-notify.md §11）。
// 窗口要有 view 才有焦点，都用离屏窗口。

use super::events::take_frames;
use super::*;
use kelp_agents::AgentState;

fn ring(app: &mut Session, pane: PaneId, times: usize) {
    let bells = (0..times).map(|_| TermEvent::Bell).collect();
    app.main_message(MainMsg::CoreEvents(pane, bells));
}

fn shown(app: &Session, tab: TabId) -> Option<TabStatus> {
    app.tab_shown(tab, Instant::now()).status
}

/// 有焦点的离屏窗口，两个 tab，第二个是活动 tab。效果和要帧都清掉了。
#[cfg(target_os = "macos")]
fn two_tabs() -> (Offscreen, FakeTab, FakeTab) {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let one = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let two = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.focus_changed(WIN, true);
    assert_eq!(h.app.active_tab(WIN), Some(two.tab));
    settle(&mut h.app);
    (h, one, two)
}

/// 发出这一轮的 TABS_CHANGED，清掉效果和要帧。
#[cfg(target_os = "macos")]
fn settle(app: &mut Session) {
    app.sync_native_chrome();
    drain(app, |_| {});
    take_frames(app);
}

/// 这一轮发出的 TABS_CHANGED 里每个 tab 的 (status, tooltip)。
#[cfg(target_os = "macos")]
fn sent(app: &mut Session) -> Vec<Vec<(Option<TabStatus>, Option<&'static str>)>> {
    app.sync_native_chrome();
    let mut out = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(WIN, WindowEffect::TabsChanged { tabs, .. }) = effect {
            out.push(tabs.into_iter().map(|t| (t.status, t.tooltip)).collect());
        }
    });
    out
}

/// 后台 tab 的 pane 响铃：tab 上是喇叭，要一帧，TABS_CHANGED 的 status 是 Bell、tooltip 是
/// "Bell rang"。切到那个 tab 以后清掉。
#[test]
#[cfg(target_os = "macos")]
fn a_background_bell_marks_its_tab_until_it_is_shown() {
    let (mut h, one, two) = two_tabs();
    ring(&mut h.app, one.pane, 1);
    assert_eq!(shown(&h.app, one.tab), Some(TabStatus::Bell));
    assert_eq!(shown(&h.app, two.tab), None);
    assert_eq!(take_frames(&h.app), [WIN]);
    assert_eq!(
        sent(&mut h.app),
        [vec![
            (Some(TabStatus::Bell), Some("Bell rang")),
            (None, None)
        ]]
    );
    h.app.perform(WIN, Action::SelectTab(0));
    assert_eq!(shown(&h.app, one.tab), None, "seen");
}

/// 正看着的 pane 响铃：不标，不要帧，不发 TABS_CHANGED。
#[test]
#[cfg(target_os = "macos")]
fn the_watched_pane_rings_without_a_mark() {
    let (mut h, _, two) = two_tabs();
    ring(&mut h.app, two.pane, 3);
    assert_eq!(shown(&h.app, two.tab), None);
    assert_eq!(take_frames(&h.app), [] as [WindowId; 0]);
    assert_eq!(sent(&mut h.app), [] as [Vec<_>; 0]);
}

/// Kelp 在后台（窗口没有焦点）时活动 tab 的 pane 响铃也标；窗口拿到焦点以后清掉，要一帧。
#[test]
#[cfg(target_os = "macos")]
fn without_focus_the_active_tab_is_marked_until_focus_returns() {
    let (mut h, _, two) = two_tabs();
    h.app.focus_changed(WIN, false);
    settle(&mut h.app);
    ring(&mut h.app, two.pane, 1);
    assert_eq!(shown(&h.app, two.tab), Some(TabStatus::Bell));
    settle(&mut h.app);
    h.app.focus_changed(WIN, true);
    assert_eq!(shown(&h.app, two.tab), None);
    assert_eq!(take_frames(&h.app), [WIN]);
}

/// 分屏：活动 tab 里画出来的另一个 pane 响铃不标；放大时被藏起来的 pane 响铃要标，还原以后
/// 露出来就清掉。
#[test]
#[cfg(target_os = "macos")]
fn split_panes_ring_by_what_is_drawn() {
    let (mut h, _, two) = two_tabs();
    let side = split_fake(&mut h.app, two.tab, "exec sleep 30");
    settle(&mut h.app);
    ring(&mut h.app, two.pane, 1);
    assert_eq!(shown(&h.app, two.tab), None, "both panes are drawn");
    // 放大焦点 pane（分出来的那个），原来的藏起来。
    h.app.perform(WIN, Action::ZoomPane);
    assert!(!h.app.watching(two.pane) && h.app.watching(side.pane));
    ring(&mut h.app, two.pane, 1);
    assert_eq!(
        shown(&h.app, two.tab),
        Some(TabStatus::Bell),
        "hidden by zoom"
    );
    h.app.perform(WIN, Action::ZoomPane);
    assert_eq!(shown(&h.app, two.tab), None, "shown again");
}

/// 回到提示符、进度清掉都不清：用户还没看到。
#[test]
#[cfg(target_os = "macos")]
fn prompts_and_cleared_progress_keep_the_mark() {
    let (mut h, one, _) = two_tabs();
    ring(&mut h.app, one.pane, 1);
    h.app.main_message(MainMsg::CoreEvents(
        one.pane,
        vec![
            TermEvent::PromptStart,
            TermEvent::Progress(kelp_core::ProgressState::Clear),
        ],
    ));
    assert_eq!(shown(&h.app, one.tab), Some(TabStatus::Bell));
}

/// 喇叭盖过转圈，看过以后转圈回来。Blocked、没看过的 Done、Error 都盖过喇叭，没了以后喇叭
/// 回来。
#[test]
#[cfg(target_os = "macos")]
fn the_speaker_sits_between_the_urgent_states_and_working() {
    let (mut h, one, two) = two_tabs();
    h.app.main_message(MainMsg::CoreEvents(
        one.pane,
        vec![TermEvent::Progress(kelp_core::ProgressState::Indeterminate)],
    ));
    assert_eq!(shown(&h.app, one.tab), Some(TabStatus::Working));
    ring(&mut h.app, one.pane, 1);
    assert_eq!(shown(&h.app, one.tab), Some(TabStatus::Bell));
    h.app.perform(WIN, Action::SelectTab(0));
    assert_eq!(shown(&h.app, one.tab), Some(TabStatus::Working), "seen");

    // 现在第二个在后台。
    ring(&mut h.app, two.pane, 1);
    for (state, want) in [
        (AgentState::Blocked(None), TabStatus::Blocked(None)),
        (AgentState::Done, TabStatus::Done),
        (AgentState::Error(None), TabStatus::Error),
        (AgentState::Working, TabStatus::Bell),
    ] {
        report(&mut h.app, two.pane, state);
        assert_eq!(shown(&h.app, two.tab), Some(want));
    }
}

/// 按状态分组时响铃不让 tab 换组，收起的组标题上最急的状态也不算它；角标和 agent 通知不变。
#[test]
#[cfg(target_os = "macos")]
fn a_bell_moves_no_group_badge_or_notice() {
    let (mut h, one, two) = two_tabs();
    h.app.config.window.tab_position = TabPlacement::Left;
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let before = h.app.sidebar_groups(WIN);
    assert!(before.is_some());
    h.app.set_app_active(false);
    h.app.focus_changed(WIN, false);
    h.app.sync_attention(Instant::now());
    settle(&mut h.app);
    ring(&mut h.app, one.pane, 1);
    ring(&mut h.app, two.pane, 1);
    assert_eq!(shown(&h.app, one.tab), Some(TabStatus::Bell));
    assert_eq!(h.app.sidebar_groups(WIN), before);
    h.app.toggle_group(WIN, 0);
    h.app.render(WIN);
    let headers = h.app.group_headers(ws(&h.app), Instant::now());
    assert!(headers[0].collapsed);
    assert_eq!(headers[0].status, None, "{headers:?}");
    h.app.sync_attention(Instant::now());
    drain(&mut h.app, |effect| match effect {
        Effect::App(AppEffect::DockBadge(Some(label))) => panic!("badge {label}"),
        Effect::App(AppEffect::RequestAttention) => panic!("attention"),
        Effect::Window(_, WindowEffect::AgentNotify { .. } | WindowEffect::TermNotify { .. }) => {
            panic!("notice")
        }
        _ => {}
    });
}

/// 连着 1000 个 BEL 只要一帧、只发一次 TABS_CHANGED；标着以后再响，什么也不要。
#[test]
#[cfg(target_os = "macos")]
fn a_thousand_bells_cost_one_frame() {
    let (mut h, one, _) = two_tabs();
    ring(&mut h.app, one.pane, 1000);
    assert_eq!(take_frames(&h.app), [WIN]);
    assert_eq!(sent(&mut h.app).len(), 1);
    ring(&mut h.app, one.pane, 1000);
    assert_eq!(take_frames(&h.app), [] as [WindowId; 0]);
    assert_eq!(sent(&mut h.app), [] as [Vec<_>; 0]);
}

/// 一批 BEL 只有第一个查"在不在看"（要找 pane 在哪个 tab，tab 多了慢）：正看着的 pane 狂响铃时
/// 每批查一次。
#[test]
#[cfg(target_os = "macos")]
fn a_batch_of_bells_checks_the_watched_pane_once() {
    let (mut h, _, two) = two_tabs();
    ring(&mut h.app, two.pane, 1000);
    assert_eq!(h.app.watch_checks.get(), 1);
    ring(&mut h.app, two.pane, 1000);
    assert_eq!(h.app.watch_checks.get(), 2);
    assert_eq!(shown(&h.app, two.tab), None);
}
