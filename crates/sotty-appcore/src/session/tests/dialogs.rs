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

/// 点 tab 右边那一格（悬停时是 ×，整格都算）：tab 里有任务在跑时先问，不直接关；没有时直接关。
/// 那一格盖住了原来状态图标的位置，点到格子的角上也一样。
#[test]
#[cfg(target_os = "macos")]
fn clicking_the_slot_of_a_busy_tab_asks_first() {
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
    let idle = open_fake_tab(&mut h.app, "exec sleep 30", None);
    wait_until("sleep holds the foreground", || {
        h.app.panes.get(busy.pane).is_some_and(Pane::is_running)
    });
    h.app.render(WIN);
    drain(&mut h.app, |_| {});
    let slots: Vec<Rect> = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app)
            .tab_layout(w)
            .tabs
            .iter()
            .map(|t| t.slot)
            .collect()
    };
    let corner = (slots[0].x + 1.0, slots[0].y + slots[0].h - 1.0);
    click_at(&mut h.app, corner);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].1, "Close tab?");
    assert_eq!(h.tabs(WIN), [busy.tab, idle.tab], "kept until answered");

    let s = slots[1];
    click_at(&mut h.app, (s.x + s.w / 2.0, s.y + s.h / 2.0));
    assert_eq!(confirms(&mut h.app), [], "nothing runs in the other tab");
    assert_eq!(h.tabs(WIN), [busy.tab]);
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
    h.app.quit_asking(false, false);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].1.as_str(), asked[0].2.as_str()),
        ("Quit Sotty?", "1 tab has a running process.")
    );
}
