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
            kelp_core::NotifySource::Osc777
        } else {
            kelp_core::NotifySource::Osc9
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

/// Kelp 在后台时程序发的通知变成 TERM_NOTIFY：OSC 9 没有标题，用 tab 标题、副标题空着；带标题的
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

/// 标题、正文按 kelp.h 写的上限截断：程序给的标题 120 个字符、正文 512 个，补 "…"；tab 标题（当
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

/// Kelp 在前台时不发，发通知的 pane 在别的 tab 也不发；回到后台以后也不补发。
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

/// 同一批里这个 tab 发了 agent 通知：这个 tab 里别的 pane 的终端通知也不发，agent 通知照发；之后
/// 10 秒内发 agent 通知的那个 pane 的终端通知也不发，同 tab 别的 pane 的照发（10 秒按 pane 算）。
#[test]
#[cfg(target_os = "macos")]
fn an_agent_notice_wins_over_a_terminal_one() {
    use crate::attention::Notice;
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(false);
    let one = open_fake_tab(&mut app, "exec sleep 30", None);
    let side = split_fake(&mut app, one.tab, "exec sleep 30");
    open_fake_tab(&mut app, "exec sleep 30", None);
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
    app.main_message(MainMsg::CoreEvents(
        one.pane,
        vec![osc_notice(None, "again", false)],
    ));
    assert_eq!(
        term_notices(&mut app),
        [],
        "within 10 s of the agent notice"
    );
    app.main_message(MainMsg::CoreEvents(
        side.pane,
        vec![osc_notice(None, "again", false)],
    ));
    let sent: Vec<_> = term_notices(&mut app).into_iter().map(|n| n.1).collect();
    assert_eq!(sent, [one.tab], "the other pane of the tab");
}
