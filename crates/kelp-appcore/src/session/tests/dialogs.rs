use super::*;

/// 确认期间切走或关掉了 tab：都不粘。上一次 sheet 迟到的结果由 dialog 按 id 丢掉。
#[test]
fn a_confirmed_paste_only_goes_to_the_tab_it_was_for() {
    let mut ids = TabIds::default();
    let (a, b) = (ids.alloc(), ids.alloc());
    assert!(paste_applies(a, &Answer::Confirm, Some(a)));
    assert!(!paste_applies(a, &Answer::Cancel, Some(a)), "cancelled");
    assert!(
        !paste_applies(a, &Answer::Confirm, Some(b)),
        "switched away"
    );
    assert!(!paste_applies(a, &Answer::Confirm, None), "closed");
}

/// 分屏后关 tab：tab 里任何一个 pane 在跑任务都要问，不只是焦点 pane。
#[test]
#[cfg(target_os = "macos")]
fn closing_a_split_tab_asks_about_every_pane() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
    let idle = split_fake(&mut h.app, busy.tab, "exec sleep 30");
    assert_eq!(h.app.panes.focused_id(busy.tab), Some(idle.pane));
    wait_until("sleep holds the foreground", || {
        h.app.panes.get(busy.pane).is_some_and(Pane::is_running)
    });
    drain(&mut h.app, |_| {});
    h.app.close_tab_asking(busy.tab);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].1, "Close tab?");
    assert!(
        ws(&h.app).tabs.iter().any(|t| t == busy.tab),
        "kept until answered"
    );
}

/// 退出的确认说的是 tab：一个 tab 里两个 pane 在跑任务，算一个 tab。
#[test]
#[cfg(target_os = "macos")]
fn quitting_counts_busy_tabs_not_panes() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let first = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
    let second = split_fake(&mut h.app, first.tab, "set -m; sleep 30; true");
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    wait_until("both panes run sleep", || {
        [first.pane, second.pane]
            .iter()
            .all(|&id| h.app.panes.get(id).is_some_and(Pane::is_running))
    });
    drain(&mut h.app, |_| {});
    h.app.quit_asking(false);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].1.as_str(), asked[0].2.as_str()),
        ("Quit Kelp?", "1 tab has a running process.")
    );
}
