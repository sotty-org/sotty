//! 不来事件、只是时间到了的时候，谁要帧。前端的定时到点不再一律要帧（[`Session::timer_fired`]
//! 只管失败帧的重试），所以 [`Session::tick`] 里光标闪烁、滚动条消失、tab 上的动画这几处是它们
//! 唯一出帧的路径：去掉哪一处，那样东西就停在原样。单独放一个文件，少和 session.rs 的改动冲突。

use super::*;

/// 取走要帧的标志：有没有窗口要画。
fn wanted(app: &Session) -> bool {
    let mut v = Vec::new();
    app.take_frames_wanted(&mut v);
    !v.is_empty()
}

/// 光标到了亮灭切换的时刻要一帧，之前不要。
#[test]
#[cfg(target_os = "macos")]
fn the_cursor_blink_asks_for_a_frame_when_it_flips() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let t0 = Instant::now();
    ws_mut(&mut h.app).blink = crate::blink::Blink::new(true, t0);
    // 程序要闪烁的光标（DECSCUSR 1）。tick 不取快照，这里设的一直留到下一帧。
    {
        let snapshot = h.app.panes.get(tab.pane).unwrap().shared_snapshot();
        let mut s = snapshot.borrow_mut();
        s.cursor.blinking = true;
        s.cursor.visible = true;
    }
    h.app.tick(t0);
    wanted(&h.app);
    let flip = t0 + crate::blink::PERIOD;
    assert_eq!(ws(&h.app).blink_wake_at, Some(flip));
    h.app.tick(flip - Duration::from_millis(1));
    assert!(!wanted(&h.app), "before the flip");
    h.app.tick(flip);
    assert!(wanted(&h.app), "the cursor flips");
}

/// 滚动停下以后，到了滚动条消失的时刻要一帧，之前、之后都不要。
#[test]
#[cfg(target_os = "macos")]
fn the_scrollbar_asks_for_a_frame_when_it_hides() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let t0 = Instant::now();
    ws_mut(&mut h.app).scrollbar.scrolled(t0);
    h.app.tick(t0);
    wanted(&h.app);
    let hide = ws(&h.app)
        .scrollbar
        .hide_at()
        .expect("shown after a scroll");
    h.app.tick(hide - Duration::from_millis(1));
    assert!(!wanted(&h.app), "still showing");
    h.app.tick(hide);
    assert!(wanted(&h.app), "the scrollbar hides");
    h.app.tick(hide + Duration::from_secs(1));
    assert!(!wanted(&h.app), "hidden, nothing more to draw");
}

/// tab 栏由 Kelp 画（Drawn）、有 tab 在 Working 时，渲染器给的 spinner 下一格到了要一帧
/// （`Wake::Now`）。先画到没有要重试的帧为止，下面要的帧只能来自动画。
#[test]
#[cfg(target_os = "macos")]
fn a_working_tab_asks_for_the_spinners_next_frame() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    report(&mut h.app, tab.pane, AgentState::Working);
    for _ in 0..50 {
        h.app.render(WIN);
        let w = h.app.windows.view(WIN).unwrap();
        if w.retry.at().is_none() {
            break;
        }
        wait_until("the glyphs are rasterized", || {
            w.renderer.raster_workers_idle()
        });
    }
    let w = h.app.windows.view(WIN).unwrap();
    assert_eq!(w.retry.at(), None, "a frame still wants a retry");
    let due = w.renderer.next_wakeup().expect("the spinner animates");
    wanted(&h.app);
    wait_until("the spinner's next frame is due", || Instant::now() >= due);
    h.app.tick(Instant::now());
    assert!(wanted(&h.app), "the spinner's next frame");
}

/// done 被看过以后 tab 图标换成淡色的勾，状态本身（连 `since`）不变。比较前后的 agent_view
/// 要看得出来，不然画面不更新。
#[test]
#[cfg(unix)]
fn seeing_a_done_changes_the_agent_view() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let tab = open_fake_tab(&mut app, "exec sleep 30", None);
    report(&mut app, tab.pane, AgentState::Done);
    let now = Instant::now();
    let pane = app.panes.get_mut(tab.pane).unwrap();
    assert_eq!(pane.tab_status(now), Some(TabStatus::Done));
    let before = pane.agent_view(now);
    pane.mark_seen(now);
    assert_eq!(pane.tab_status(now), Some(TabStatus::DoneSeen));
    assert_ne!(pane.agent_view(now), before);
}
