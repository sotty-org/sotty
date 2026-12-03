// 响铃：tab 上不标（docs/design/term-notify.md §11），也不重画、不发 TABS_CHANGED。
// 窗口要有 view 才有焦点，用离屏窗口。

use super::events::take_frames;
use super::*;

/// 后台 tab 的 pane 响铃什么也不改：没状态的 tab 还是没状态，在转圈的还是转圈，不要帧，
/// TABS_CHANGED 也不发。
#[test]
#[cfg(target_os = "macos")]
fn a_background_bell_changes_nothing() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let one = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let two = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.focus_changed(WIN, true);
    assert_eq!(h.app.active_tab(WIN), Some(two.tab));
    h.app.main_message(MainMsg::CoreEvents(
        one.pane,
        vec![TermEvent::Progress(
            sotty_core::ProgressState::Indeterminate,
        )],
    ));
    h.app.sync_native_chrome();
    drain(&mut h.app, |_| {});
    take_frames(&h.app);

    for pane in [one.pane, two.pane] {
        let bells = (0..3).map(|_| TermEvent::Bell).collect();
        h.app.main_message(MainMsg::CoreEvents(pane, bells));
    }
    let shown = |app: &Session, tab| app.tab_shown(tab, Instant::now()).status;
    assert_eq!(shown(&h.app, one.tab), Some(TabStatus::Working));
    assert_eq!(shown(&h.app, two.tab), None);
    assert_eq!(take_frames(&h.app), [] as [WindowId; 0]);
    h.app.sync_native_chrome();
    drain(&mut h.app, |effect| {
        if let Effect::Window(_, WindowEffect::TabsChanged { .. }) = effect {
            panic!("TABS_CHANGED after a bell");
        }
    });
}
