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
