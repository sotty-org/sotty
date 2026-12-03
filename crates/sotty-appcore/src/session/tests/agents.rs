use super::*;

/// 光标闪烁的下一次切换算进 Session 要醒来的时间。
#[test]
fn the_blink_wakes_the_session() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.headless_window(WIN);
    assert_eq!(app.timers(), None);
    let at = Instant::now() + Duration::from_millis(250);
    ws_mut(&mut app).blink_wake_at = Some(at);
    assert_eq!(app.timers(), Some(at));
}

/// 一条 OSC 9、777、99 的通知事件。
fn osc_notice(title: Option<&str>, body: &str, silent: bool) -> TermEvent {
    TermEvent::Notify {
        title: title.map(Into::into),
        body: body.into(),
        source: if title.is_some() {
            sotty_core::NotifySource::Osc777
        } else {
            sotty_core::NotifySource::Osc9
        },
        silent,
    }
}

/// 一个终端通知效果的各字段：(窗口, tab, 标题, 副标题, 正文, 不出声)。
#[cfg(target_os = "macos")]
type TermNote = (WindowId, TabId, String, String, String, bool);

/// 像 tick 那样先 sync_attention，收下这一批的 TERM_NOTIFY；Debug 里不能有正文、标题的原文。
#[cfg(target_os = "macos")]
fn term_notices(app: &mut Session) -> Vec<TermNote> {
    app.sync_attention(Instant::now());
    let mut out = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(
            win,
            ref e @ WindowEffect::TermNotify {
                tab,
                ref title,
                ref subtitle,
                ref body,
                silent,
            },
        ) = effect
        {
            let shown = format!("{e:?}");
            for text in [title, subtitle, body].into_iter().filter(|t| t.len() > 3) {
                assert!(!shown.contains(text.as_str()), "{shown}");
            }
            out.push((
                win,
                tab,
                title.clone(),
                subtitle.clone(),
                body.clone(),
                silent,
            ));
        }
    });
    out
}

/// Sotty 在后台时程序发的通知变成 TERM_NOTIFY：OSC 9 没有标题，用 tab 标题、副标题空着；带标题的
/// 用程序给的标题，副标题是 tab 标题。silent 原样带过去。
#[test]
#[cfg(target_os = "macos")]
fn background_osc_notices_become_term_notify() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(false);
    let one = open_fake_tab(&mut app, "exec sleep 30", None);
    let two = open_fake_tab(&mut app, "exec sleep 30", None);
    term_notices(&mut app);
    app.main_message(MainMsg::CoreEvents(
        one.pane,
        vec![osc_notice(None, "Build\nfinished", false)],
    ));
    app.main_message(MainMsg::CoreEvents(
        two.pane,
        vec![osc_notice(Some("Tests"), "All passed", true)],
    ));
    let (t1, t2) = (app.tab_title(one.tab), app.tab_title(two.tab));
    assert!(!t1.is_empty());
    assert_eq!(
        term_notices(&mut app),
        [
            (
                WIN,
                one.tab,
                t1,
                String::new(),
                "Build finished".into(),
                false
            ),
            (WIN, two.tab, "Tests".into(), t2, "All passed".into(), true),
        ]
    );
    assert_eq!(term_notices(&mut app), [], "sent once");
}

/// 标题、正文按 sotty.h 写的上限截断：程序给的标题 120 个字符、正文 512 个，补 "…"；tab 标题（当
/// 副标题时）最多 256 个，不补。清理完是空的不发。
#[test]
#[cfg(target_os = "macos")]
fn term_notices_are_cleaned_and_capped() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(false);
    let tabs: Vec<_> = (0..2)
        .map(|_| open_fake_tab(&mut app, "exec sleep 30", None))
        .collect();
    app.main_message(MainMsg::CoreEvents(
        tabs[0].pane,
        vec![TermEvent::Title("t".repeat(300))],
    ));
    term_notices(&mut app);
    app.main_message(MainMsg::CoreEvents(
        tabs[0].pane,
        vec![osc_notice(Some(&"a".repeat(200)), &"b ".repeat(600), false)],
    ));
    // 只有看不见的字符和空白：清理完是空的。
    app.main_message(MainMsg::CoreEvents(
        tabs[1].pane,
        vec![osc_notice(Some(" \u{200B} "), "\u{2066}\u{200B}", false)],
    ));
    let got = term_notices(&mut app);
    let [(_, tab, title, subtitle, body, _)] = got.as_slice() else {
        panic!("{got:?}");
    };
    assert_eq!(*tab, tabs[0].tab);
    assert_eq!(*title, format!("{}…", "a".repeat(120)));
    assert_eq!(*subtitle, "t".repeat(256));
    assert_eq!(body.chars().count(), 513);
    assert!(body.starts_with("b b ") && body.ends_with('…'), "{body}");
}

/// Sotty 在前台时不发，发通知的 pane 在别的 tab 也不发；回到后台以后也不补发。
#[test]
#[cfg(target_os = "macos")]
fn term_notices_wait_for_the_background() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let one = open_fake_tab(&mut app, "exec sleep 30", None);
    open_fake_tab(&mut app, "exec sleep 30", None);
    assert_ne!(app.active_tab(WIN), Some(one.tab));
    app.main_message(MainMsg::CoreEvents(
        one.pane,
        vec![osc_notice(None, "done", false)],
    ));
    assert_eq!(term_notices(&mut app), []);
    app.set_app_active(false);
    assert_eq!(term_notices(&mut app), [], "not sent later");
}

/// 看得见的 pane（有焦点的窗口的活动 tab）发的不发，别的 tab 的照发。窗口焦点和 app 在不在前台是
/// 两路消息：这里造出"窗口还有焦点、app 已经在后台"，单测看得见这一道。
#[test]
#[cfg(target_os = "macos")]
fn the_watched_pane_sends_no_term_notice() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let one = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let two = open_fake_tab(&mut h.app, "exec sleep 30", None);
    assert_eq!(h.app.active_tab(WIN), Some(two.tab));
    h.app.focus_changed(WIN, true);
    h.app.set_app_active(false);
    term_notices(&mut h.app);
    for pane in [one.pane, two.pane] {
        h.app.main_message(MainMsg::CoreEvents(
            pane,
            vec![osc_notice(None, "done", false)],
        ));
    }
    let sent: Vec<_> = term_notices(&mut h.app).into_iter().map(|n| n.1).collect();
    assert_eq!(sent, [one.tab]);
}

/// OSC 99 只给了 body：按协议把它当程序给的标题（副标题是 tab 标题，标题截到 120 个字符），正文
/// 空着。OSC 99 给了标题的、OSC 9 只有正文的照旧。
#[test]
#[cfg(target_os = "macos")]
fn an_osc_99_body_alone_is_the_title() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(false);
    let tabs: Vec<_> = (0..3)
        .map(|_| open_fake_tab(&mut app, "exec sleep 30", None))
        .collect();
    term_notices(&mut app);
    let osc99 = |title: Option<&str>, body: &str| TermEvent::Notify {
        title: title.map(Into::into),
        body: body.into(),
        source: sotty_core::NotifySource::Osc99,
        silent: false,
    };
    let long = "a".repeat(200);
    let events = [
        osc99(None, &long),
        osc99(Some("Tests"), "All passed"),
        osc_notice(None, "Build finished", false),
    ];
    for (tab, event) in tabs.iter().zip(events) {
        app.main_message(MainMsg::CoreEvents(tab.pane, vec![event]));
    }
    let titles: Vec<_> = tabs.iter().map(|t| app.tab_title(t.tab)).collect();
    assert_eq!(
        term_notices(&mut app),
        [
            (
                WIN,
                tabs[0].tab,
                format!("{}…", "a".repeat(120)),
                titles[0].clone(),
                String::new(),
                false
            ),
            (
                WIN,
                tabs[1].tab,
                "Tests".into(),
                titles[1].clone(),
                "All passed".into(),
                false
            ),
            (
                WIN,
                tabs[2].tab,
                titles[2].clone(),
                String::new(),
                "Build finished".into(),
                false
            ),
        ]
    );
}

/// pane 关了以后，它排着的通知不发，也不占全 app 的连发名额：后面几个 tab 的照样全发。
#[test]
#[cfg(target_os = "macos")]
fn a_closed_pane_spends_no_notice_token() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(false);
    let tabs: Vec<_> = (0..=crate::term_notice::BURST)
        .map(|_| open_fake_tab(&mut app, "exec sleep 30", None))
        .collect();
    term_notices(&mut app);
    for tab in &tabs {
        app.main_message(MainMsg::CoreEvents(
            tab.pane,
            vec![osc_notice(None, "done", false)],
        ));
    }
    app.close_tab(tabs[0].tab);
    let sent: Vec<_> = term_notices(&mut app).into_iter().map(|n| n.1).collect();
    let open: Vec<_> = tabs[1..].iter().map(|t| t.tab).collect();
    assert_eq!(sent, open);
}

/// 同一批里这个 tab 发了 agent 通知：这个 tab 里别的 pane 的终端通知也不发，agent 通知照发。用户
/// 还没看过这个 tab，之后它的终端通知也都不发；别的 tab 的照发。
#[test]
#[cfg(target_os = "macos")]
fn an_agent_notice_wins_over_a_terminal_one() {
    use crate::attention::Notice;
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(false);
    let one = open_fake_tab(&mut app, "exec sleep 30", None);
    let side = split_fake(&mut app, one.tab, "exec sleep 30");
    let two = open_fake_tab(&mut app, "exec sleep 30", None);
    super::render::agent_notices(&mut app);
    report(&mut app, one.pane, AgentState::Done);
    app.main_message(MainMsg::CoreEvents(
        side.pane,
        vec![osc_notice(None, "turn_complete", false)],
    ));
    app.sync_attention(Instant::now());
    let mut agent = Vec::new();
    let mut term = 0;
    drain(&mut app, |effect| match effect {
        Effect::Window(_, WindowEffect::AgentNotify { tab, kind, .. }) => agent.push((tab, kind)),
        Effect::Window(_, WindowEffect::TermNotify { .. }) => term += 1,
        _ => {}
    });
    assert_eq!(agent, [(one.tab, Notice::Done)]);
    assert_eq!(term, 0);
    for pane in [one.pane, side.pane, two.pane] {
        app.main_message(MainMsg::CoreEvents(
            pane,
            vec![osc_notice(None, "again", false)],
        ));
    }
    let sent: Vec<_> = term_notices(&mut app).into_iter().map(|n| n.1).collect();
    assert_eq!(sent, [two.tab], "the agent notice is unseen");
}

/// 用户看过发了 agent 通知的 tab 以后，那个 tab 的终端通知又可以发；发 agent 通知的 pane 自己还要
/// 等满 10 秒（按 pane 算）。
#[test]
#[cfg(target_os = "macos")]
fn a_seen_agent_notice_lets_its_tab_notify_again() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let one = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let side = split_fake(&mut h.app, one.tab, "exec sleep 30");
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.focus_changed(WIN, true);
    h.app.set_app_active(false);
    super::render::agent_notices(&mut h.app);
    report(&mut h.app, one.pane, AgentState::Done);
    assert_eq!(super::render::agent_notices(&mut h.app).len(), 1);
    // 看一眼再切走。
    h.app.perform(WIN, Action::SelectTab(0));
    term_notices(&mut h.app);
    h.app.perform(WIN, Action::SelectTab(1));
    term_notices(&mut h.app);
    for pane in [one.pane, side.pane] {
        h.app.main_message(MainMsg::CoreEvents(
            pane,
            vec![osc_notice(None, "again", false)],
        ));
    }
    let sent: Vec<_> = term_notices(&mut h.app).into_iter().map(|n| n.1).collect();
    assert_eq!(sent, [one.tab], "only the other pane, within 10 s");
}
