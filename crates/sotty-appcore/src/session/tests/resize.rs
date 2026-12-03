//! 改窗口尺寸时只当场 resize 活动 tab：后台 tab 切过去时、画它之前补上，没切过去的停下
//! `CATCH_UP_DELAY` 以后在 tick 里一次补一个 pane（`Session::apply_pending_grid`）。

#![cfg(target_os = "macos")]

use super::*;

fn size_of(app: &Session, pane: PaneId) -> GridSize {
    app.panes.get(pane).unwrap().size()
}

/// 后台 tab 不当场 resize；切过去时、画第一帧之前补上。
#[test]
fn a_background_tab_resizes_when_it_is_shown() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    assert_eq!(ws(&h.app).tabs.active(), Some(b.tab));
    let before = size_of(&h.app, a.pane);
    h.app.resized(WIN, (400, 250));
    let after = size_of(&h.app, b.pane);
    assert_ne!(after, before);
    assert_eq!(size_of(&h.app, a.pane), before, "left for later");
    assert_eq!(ws(&h.app).stale_tabs, [a.tab]);

    // 还在拖：又改了一次，没切过去的照样落后，只记一次。
    h.app.resized(WIN, (420, 260));
    let after = size_of(&h.app, b.pane);
    assert_eq!(ws(&h.app).stale_tabs, [a.tab]);
    h.app.tab_select(WIN, a.tab);
    assert_eq!(size_of(&h.app, a.pane), after, "before its first frame");
    assert!(ws(&h.app).stale_tabs.is_empty());
}

/// 没切过去的：停下 `CATCH_UP_DELAY` 以后 tick 一次补一个 pane，隔 `CATCH_UP_STEP` 补下一个，
/// 补完不再定时。
#[test]
fn background_panes_catch_up_one_per_tick() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let a2 = split_fake(&mut h.app, a.tab, "exec sleep 30");
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    let old = [size_of(&h.app, a.pane), size_of(&h.app, a2.pane)];
    let moved = |app: &Session| {
        [a.pane, a2.pane]
            .iter()
            .zip(old)
            .filter(|&(&p, old)| size_of(app, p) != old)
            .count()
    };
    let resized = Instant::now();
    h.app.resized(WIN, (400, 250));
    let due = ws(&h.app).catch_up_at.unwrap();
    assert!(
        due >= resized + CATCH_UP_DELAY,
        "waits for the drag to settle"
    );
    assert!(h.app.timers().is_some_and(|t| t <= due));

    h.app.tick(due - Duration::from_millis(1));
    assert_eq!(moved(&h.app), 0, "still settling");
    h.app.tick(due);
    assert_eq!(moved(&h.app), 1, "one pane per tick");
    h.app.tick(due);
    assert_eq!(moved(&h.app), 1, "the next one waits a step");
    h.app.tick(due + CATCH_UP_STEP);
    assert_eq!(moved(&h.app), 2);
    h.app.tick(due + CATCH_UP_STEP * 2);
    assert!(ws(&h.app).stale_tabs.is_empty());
    assert_eq!(ws(&h.app).catch_up_at, None, "nothing left to schedule");

    // 补过的 tab 切过去不用再 resize。
    let sizes = [size_of(&h.app, a.pane), size_of(&h.app, a2.pane)];
    h.app.tab_select(WIN, a.tab);
    assert_eq!([size_of(&h.app, a.pane), size_of(&h.app, a2.pane)], sizes);
}

/// 还在拖：每次改尺寸都把补的时刻往后推，停下 `CATCH_UP_DELAY` 以前一个也不补。
#[test]
fn every_resize_postpones_the_catch_up() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.resized(WIN, (400, 250));
    let before = size_of(&h.app, a.pane);
    // 第一次改尺寸已经过了 `CATCH_UP_DELAY`（拖了一阵），定的时刻到了。
    let early = Instant::now();
    ws_mut(&mut h.app).catch_up_at = Some(early);
    let resized = Instant::now();
    h.app.resized(WIN, (420, 260));
    let due = ws(&h.app).catch_up_at.unwrap();
    assert!(due >= resized + CATCH_UP_DELAY, "pushed back");
    h.app.tick(due - Duration::from_millis(1));
    assert_eq!(size_of(&h.app, a.pane), before, "still dragging");
    h.app.tick(due);
    assert_ne!(size_of(&h.app, a.pane), before);
}

/// 所有窗口加起来一次 tick 只补一个 pane：两个窗口同时到点，先补一个，另一个等下一次 tick。
#[test]
fn one_pane_per_tick_across_windows() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    let c = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    let old = [size_of(&h.app, a.pane), size_of(&h.app, c.pane)];
    let moved = |app: &Session| {
        [a.pane, c.pane]
            .iter()
            .zip(old)
            .filter(|&(&p, old)| size_of(app, p) != old)
            .count()
    };
    h.app.resized(WIN, (400, 250));
    h.app.resized(WIN2, (400, 250));
    let due = Instant::now() + CATCH_UP_DELAY;
    h.app.tick(due);
    assert_eq!(moved(&h.app), 1, "one pane in all");
    h.app.tick(due);
    assert_eq!(moved(&h.app), 2);
}

/// 窗口被遮挡时照样补：切过去之前不用再等。
#[test]
fn an_occluded_window_still_catches_up() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.resized(WIN, (400, 250));
    let before = size_of(&h.app, a.pane);
    h.app.occlusion_changed(WIN, true);
    let due = ws(&h.app).catch_up_at.unwrap();
    assert!(h.app.timers().is_some_and(|t| t <= due), "still wakes up");
    h.app.tick(due);
    assert_ne!(size_of(&h.app, a.pane), before);
    assert!(ws(&h.app).stale_tabs.is_empty());
}

/// 落后的后台 tab 挪到别的窗口：按那个窗口的尺寸排。
#[test]
fn a_moved_background_tab_fits_its_new_window() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.attach(WIN2, 0);
    h.app.resized(WIN2, (1200, 900));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    h.app.resized(WIN, (400, 250));
    assert_eq!(ws(&h.app).stale_tabs, [a.tab]);

    h.app.move_tab(a.tab, WIN2, 0);
    h.app.render(WIN2);
    let grid = h.app.windows.view(WIN2).unwrap().grid.current();
    assert_eq!(size_of(&h.app, a.pane), grid.clamped());
    // 原来的窗口里不再补它。
    h.app.tick(Instant::now() + CATCH_UP_DELAY);
    assert!(ws(&h.app).stale_tabs.is_empty());
}

/// 改完尺寸立刻退出：要恢复的内容和后台 pane 的网格无关，不受影响。
#[test]
fn quitting_right_after_a_resize_saves_the_same_state() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    split_fake(&mut h.app, a.tab, "exec sleep 30");
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    let before = h.app.restorable_state(WIN).unwrap();
    h.app.resized(WIN, (400, 250));
    assert_eq!(ws(&h.app).stale_tabs, [a.tab]);
    assert_eq!(h.app.restorable_state(WIN).unwrap(), before);
}

/// tick 里应用待处理的网格：pane 的网格没变（只是区域挪了、布局重算）也重画一帧。
#[test]
fn a_pending_grid_redraws_even_when_no_pane_changes() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let pane = open_fake_tab(&mut h.app, "exec sleep 30", None).pane;
    // 先对齐一次：直接开出来的 fake pane 的网格不一定和布局一样。
    h.app.windows.view_mut(WIN).unwrap().grid.invalidate();
    h.app.tick(Instant::now());
    super::events::take_frames(&h.app);
    h.app.tick(Instant::now());
    assert_eq!(super::events::take_frames(&h.app), [], "idle");
    let size = h.app.panes.get(pane).unwrap().size();
    h.app.windows.view_mut(WIN).unwrap().grid.invalidate();
    h.app.tick(Instant::now());
    assert_eq!(h.app.panes.get(pane).unwrap().size(), size);
    assert_eq!(super::events::take_frames(&h.app), [WIN]);
}

/// 按 `WIN` 现在的布局，`pane` 该有的网格。
fn laid_out(app: &Session, pane: PaneId) -> GridSize {
    let w = app.windows.view(WIN).unwrap();
    let tab = app.panes.tab_of(pane).unwrap();
    let mut layout = crate::pane_tree::Layout::default();
    app.panes
        .tree(tab)
        .unwrap()
        .layout(&layout_params(w), &mut layout);
    w.renderer
        .grid_size_for(layout.rect_of(pane).unwrap())
        .clamped()
}

/// 把整个 Sotty 交给手机控制。
fn control_instance(app: &mut Session) {
    let phone = app.remote_open("Phone").unwrap();
    app.remote_acquire_instance(phone, Instant::now()).unwrap();
}

/// 整个 Sotty 被控制期间桌面的布局改了又改回来（窗口缩小再放回、进出全屏、字号变大再变回）：
/// 被控的终端一直不动；收回时换成桌面这时的尺寸，不是中间那一次的。
#[test]
fn taking_back_uses_the_layout_at_that_moment() {
    type Step = fn(&mut Offscreen);
    let paths: [(&str, Step, Step); 3] = [
        (
            "window",
            |h| h.app.resized(WIN, (500, 300)),
            |h| h.app.resized(WIN, (800, 500)),
        ),
        (
            "full screen",
            |h| {
                h.app.set_titlebar(
                    WIN,
                    TitlebarMetrics {
                        height: 0.0,
                        buttons: None,
                        fullscreen: true,
                    },
                );
                h.app.resized(WIN, (1600, 1000));
            },
            |h| {
                h.app.set_titlebar(WIN, TitlebarMetrics::default());
                h.app.resized(WIN, (800, 500));
            },
        ),
        (
            "font size",
            |h| {
                h.app.set_font_size(h.app.font_size + 6.0);
                h.app.apply_font_size();
                h.app.render(WIN);
            },
            |h| {
                h.app.set_font_size(h.app.font_size - 6.0);
                h.app.apply_font_size();
                h.app.render(WIN);
            },
        ),
    ];
    for (what, away, back) in paths {
        let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
        let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
        // 直接开出来的 fake pane 的网格不一定和布局一样：先对齐一次。
        h.app.panes_relaid(WIN);
        h.app.render(WIN);
        let before = size_of(&h.app, a.pane);
        assert_eq!(before, laid_out(&h.app, a.pane), "{what}: laid out");
        control_instance(&mut h.app);
        away(&mut h);
        assert_ne!(laid_out(&h.app, a.pane), before, "{what}: the layout moved");
        assert_eq!(size_of(&h.app, a.pane), before, "{what}: masked");
        back(&mut h);
        assert_eq!(laid_out(&h.app, a.pane), before, "{what}: back");
        h.app.take_back_control(WIN);
        assert_eq!(size_of(&h.app, a.pane), before, "{what}: taken back");
    }
}

/// 整个 Sotty 被控制时改窗口大小：后台分屏 tab 里被控的 pane 记下桌面的尺寸就算补完，tick 不再
/// 每隔 `CATCH_UP_STEP` 醒来补它们。收回时换成补的时候记下的尺寸。
#[test]
fn controlled_background_panes_finish_catching_up() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let a2 = split_fake(&mut h.app, a.tab, "exec sleep 30");
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    control_instance(&mut h.app);
    let before = [size_of(&h.app, a.pane), size_of(&h.app, a2.pane)];
    h.app.resized(WIN, (400, 250));
    let due = ws(&h.app).catch_up_at.unwrap();
    for step in 0..4 {
        h.app.tick(due + CATCH_UP_STEP * step);
    }
    assert!(ws(&h.app).stale_tabs.is_empty());
    assert_eq!(ws(&h.app).catch_up_at, None, "nothing left to schedule");
    assert_eq!(
        [size_of(&h.app, a.pane), size_of(&h.app, a2.pane)],
        before,
        "masked"
    );
    h.app.take_back_control(WIN);
    for pane in [a.pane, a2.pane] {
        assert_eq!(size_of(&h.app, pane), laid_out(&h.app, pane));
    }
}
