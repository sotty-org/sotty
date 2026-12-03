//! 角落里的重启按钮（`docs/design/upgrade-handoff.md` §2.5）：状态变了才重排重画，点了、VoiceOver
//! 按了都走 `restart_requested`，tooltip 和无障碍的 help 按新版本说。

use super::events::take_frames;
use super::*;
use crate::session::{A11yAction, A11yItem};
use crate::update::{UpdateInfo, UpdateKind};

fn update(kind: UpdateKind) -> Option<UpdateInfo> {
    Some(UpdateInfo {
        version: "1.2".into(),
        kind,
    })
}

/// 离屏窗口（1000×600，scale 1），一个 tab，tab 在 `placement`。画过一帧，要帧清掉了。
#[cfg(target_os = "macos")]
fn window(placement: TabPlacement) -> Offscreen {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = placement;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    take_frames(&h.app);
    h
}

#[cfg(target_os = "macos")]
fn restart_button(app: &Session) -> Rect {
    let w = app.windows.view(WIN).unwrap();
    ws(app).tab_layout(w).restart
}

/// 有了新版本：角落出来，要一帧；同样的值再报一次什么也不做；只换了种类（角落还是那样）不重画；
/// 又和自己一样了（None）角落收起，再要一帧。
#[test]
#[cfg(target_os = "macos")]
fn the_corner_follows_the_update_and_redraws_only_on_change() {
    for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
        let mut h = window(placement);
        assert_eq!(restart_button(&h.app).w, 0.0, "{placement:?}");
        h.app.set_update_available(update(UpdateKind::NewBuild));
        assert_eq!(take_frames(&h.app), [WIN], "{placement:?}");
        assert!(restart_button(&h.app).w > 0.0, "{placement:?}");
        assert_eq!(
            h.app.windows.view(WIN).unwrap().chrome_input.corner_items,
            chrome::CornerItems::RESTART
        );
        h.app.set_update_available(update(UpdateKind::NewBuild));
        assert_eq!(take_frames(&h.app), [] as [WindowId; 0], "{placement:?}");
        h.app.set_update_available(update(UpdateKind::NewVersion));
        assert_eq!(take_frames(&h.app), [] as [WindowId; 0], "{placement:?}");
        h.app.set_update_available(None);
        assert_eq!(take_frames(&h.app), [WIN], "{placement:?}");
        assert_eq!(restart_button(&h.app).w, 0.0, "{placement:?}");
    }
}

/// 新开的窗口一开始就带着角落。
#[test]
#[cfg(target_os = "macos")]
fn a_new_window_starts_with_the_corner() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Top;
    app.set_update_available(update(UpdateKind::NewBuild));
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    assert!(restart_button(&h.app).w > 0.0);
}

/// 窗口第一次拿到标题栏几何时（`apply_titlebar`）就按角落排，不等下一轮重排。
#[test]
#[cfg(target_os = "macos")]
fn the_first_titlebar_lays_out_the_corner() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    app.set_update_available(update(UpdateKind::NewBuild));
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    h.app.set_titlebar(WIN, TitlebarMetrics::default());
    let w = h.app.windows.view(WIN).unwrap();
    assert!(w.laid_out);
    assert_eq!(w.chrome_input.corner_items, chrome::CornerItems::RESTART);
    assert_eq!(w.chrome.corner.h, chrome::FOOTER_HEIGHT);
}

/// 点重启按钮走 `restart_requested`，不开 tab、不拖窗口；按在角落里按钮旁边是拖窗口。
#[test]
#[cfg(target_os = "macos")]
fn clicking_the_restart_button_requests_a_restart() {
    for placement in [TabPlacement::Top, TabPlacement::Left] {
        let mut h = window(placement);
        h.app.set_update_available(update(UpdateKind::NewVersion));
        let r = restart_button(&h.app);
        let tabs = ws(&h.app).tabs.len();
        click_at(&mut h.app, (r.x + r.w / 2.0, r.y + r.h / 2.0));
        assert_eq!(h.app.restart_requests, 1, "{placement:?}");
        assert_eq!(ws(&h.app).tabs.len(), tabs, "{placement:?}");
        assert_eq!(titlebar_presses(&mut h.app), 0, "{placement:?}");
    }
    // tab 在上方时角落在 tab 栏里，按钮旁边那一点间距是拖动区。
    let mut h = window(TabPlacement::Top);
    h.app.set_update_available(update(UpdateKind::NewVersion));
    let r = restart_button(&h.app);
    drain(&mut h.app, |_| {});
    click_at(&mut h.app, (r.x - 1.0, r.y + r.h / 2.0));
    assert_eq!(titlebar_presses(&mut h.app), 1);
    assert_eq!(h.app.restart_requests, 0);
}

#[cfg(target_os = "macos")]
fn titlebar_presses(app: &mut Session) -> usize {
    let mut n = 0;
    drain(app, |e| {
        if matches!(e, Effect::Window(_, WindowEffect::TitlebarPress)) {
            n += 1;
        }
    });
    n
}

/// tooltip 按新版本说：版本号不同时带版本号，只是构建不同时说 "A new build"。
#[test]
#[cfg(target_os = "macos")]
fn the_restart_tooltip_names_the_version_when_it_changed() {
    let mut h = window(TabPlacement::Top);
    let tip = |app: &mut Session| {
        let r = restart_button(app);
        ws_mut(app).pointer = Some((f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0)));
        app.update_tooltip(WIN);
        app.windows.view(WIN).unwrap().tooltip.clone()
    };
    h.app.set_update_available(update(UpdateKind::NewVersion));
    assert_eq!(
        tip(&mut h.app).as_deref(),
        Some("Sotty 1.2 is installed. Restart to use it.")
    );
    h.app.set_update_available(update(UpdateKind::NewBuild));
    assert_eq!(
        tip(&mut h.app).as_deref(),
        Some("A new build of Sotty is installed. Restart to use it.")
    );
}

/// 无障碍：重启按钮排在最后（横排在加号后面，侧栏在 tab 后面），label "Restart Sotty"，help 和
/// tooltip 一样，JSON 里带 help；Press 走 `restart_requested`，别的动作不接。侧栏折叠时没有它。
#[test]
#[cfg(target_os = "macos")]
fn voiceover_finds_the_restart_button_last() {
    for placement in [TabPlacement::Top, TabPlacement::Left] {
        let mut h = window(placement);
        h.app.set_update_available(update(UpdateKind::NewVersion));
        let c = h.app.a11y_chrome(WIN).unwrap();
        let last = c.items.last().unwrap();
        assert_eq!(
            last.kind(),
            A11yItem::RESTART,
            "{placement:?}: {:?}",
            c.items
        );
        assert_eq!(last.rect(), restart_button(&h.app));
        assert_eq!(last.label(), Some("Restart Sotty"));
        let help = "Sotty 1.2 is installed. Restart to use it.";
        assert_eq!(last.help(), Some(help));
        let v: serde_json::Value = serde_json::from_str(&c.to_json()).unwrap();
        let item = v["items"].as_array().unwrap().last().unwrap().clone();
        assert_eq!(item["kind"], u64::from(A11yItem::RESTART));
        assert_eq!(item["label"], "Restart Sotty");
        assert_eq!(item["help"], help);
        assert!(item.get("id").is_none() && item.get("visible").is_none());
        assert!(
            v["items"].as_array().unwrap()[..c.items.len() - 1]
                .iter()
                .all(|i| i.get("help").is_none())
        );

        assert!(
            !h.app
                .a11y_perform(WIN, A11yItem::RESTART, 0, A11yAction::ShowMenu)
        );
        assert_eq!(h.app.restart_requests, 0);
        assert!(
            h.app
                .a11y_perform(WIN, A11yItem::RESTART, 0, A11yAction::Press)
        );
        assert_eq!(h.app.restart_requests, 1);

        h.app.set_update_available(None);
        let c = h.app.a11y_chrome(WIN).unwrap();
        assert!(c.items.iter().all(|i| i.kind() != A11yItem::RESTART));
        assert!(
            !h.app
                .a11y_perform(WIN, A11yItem::RESTART, 0, A11yAction::Press)
        );
    }
}

/// 改窗口大小（`resized` 走 `relayout`）和换 scale 时角落还在，跟着新的尺寸走：这一帧就画对，不等
/// 下一轮的 `relayout_if_changed`。
#[test]
#[cfg(target_os = "macos")]
fn resizing_keeps_the_corner() {
    for placement in [TabPlacement::Top, TabPlacement::Left, TabPlacement::Right] {
        let mut h = window(placement);
        h.app.set_update_available(update(UpdateKind::NewBuild));
        h.app.resized(WIN, (900, 560));
        let w = h.app.windows.view(WIN).unwrap();
        assert_eq!(
            w.chrome_input.corner_items,
            chrome::CornerItems::RESTART,
            "{placement:?}"
        );
        let c = w.chrome.corner;
        match placement {
            TabPlacement::Top => assert_eq!((c.x + c.w, c.w), (900.0, 38.0)),
            _ => assert_eq!(
                (c.y + c.h, c.h),
                (560.0, chrome::FOOTER_HEIGHT),
                "{placement:?}"
            ),
        }
        h.app.scale_changed(WIN, 2.0);
        let w = h.app.windows.view(WIN).unwrap();
        assert_eq!(
            w.chrome_input.corner_items,
            chrome::CornerItems::RESTART,
            "{placement:?} after the scale"
        );
        assert!(w.chrome.corner.w > 0.0, "{placement:?} after the scale");
    }
}

/// 在重启按钮上右键（Ctrl+点击走同一处）弹的是 tab 栏空白处的菜单，和 +、侧栏开关一样；不重启。
#[test]
#[cfg(target_os = "macos")]
fn right_clicking_the_restart_button_shows_the_bar_menu() {
    for placement in [TabPlacement::Top, TabPlacement::Left] {
        let mut h = window(placement);
        h.app.set_update_available(update(UpdateKind::NewBuild));
        drain(&mut h.app, |_| {});
        let r = restart_button(&h.app);
        let at = (f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0));
        assert!(h.app.chrome_context_menu(WIN, at), "{placement:?}");
        let mut menus = Vec::new();
        drain(&mut h.app, |e| {
            if let Effect::Window(WIN, WindowEffect::PopupMenu { items, .. }) = e {
                menus.push(items);
            }
        });
        assert_eq!(
            menus,
            [crate::context_menu::bar_menu(placement)],
            "{placement:?}"
        );
        assert_eq!(h.app.restart_requests, 0, "{placement:?}");
    }
}

/// 收下确认框的标题和 app 的效果（Debug），别的效果丢掉。
#[cfg(target_os = "macos")]
fn asked_and_app_effects(app: &mut Session) -> (Vec<(WindowId, u64, String)>, Vec<String>) {
    let (mut asked, mut seen) = (Vec::new(), Vec::new());
    drain(app, |effect| match effect {
        Effect::Window(
            win,
            WindowEffect::ShowSheet {
                id,
                sheet: crate::dialog::SheetSpec::Dialog(dialog),
            },
        ) => asked.push((win, id, dialog.title)),
        Effect::App(app) => seen.push(format!("{app:?}")),
        _ => {}
    });
    (asked, seen)
}

/// `win` 里开一个前台有任务在跑的 tab，等它真的在跑。
#[cfg(target_os = "macos")]
fn busy_tab(app: &mut Session, win: WindowId) -> TabId {
    let busy = open_fake_tab_in(app, win, "set -m; sleep 30; true", None);
    wait_until("sleep holds the foreground", || {
        app.panes.get(busy.pane).is_some_and(Pane::is_running)
    });
    busy.tab
}

/// 重启和 ⌘Q 一样问：没有任务在跑时点了按钮当场 QuitRelaunch；有任务在跑时先问
/// "Restart Sotty?"，取消什么也不发，确认以后 QuitRelaunch，不发 Quit。菜单的命令走同一条路。
#[test]
#[cfg(target_os = "macos")]
fn restarting_asks_like_quitting_then_relaunches() {
    let mut h = window(TabPlacement::Top);
    h.app.set_update_available(update(UpdateKind::NewVersion));
    drain(&mut h.app, |_| {});
    let r = restart_button(&h.app);
    click_at(&mut h.app, (r.x + r.w / 2.0, r.y + r.h / 2.0));
    let (asked, seen) = asked_and_app_effects(&mut h.app);
    assert_eq!((asked, seen), (vec![], vec!["QuitRelaunch".to_owned()]));

    busy_tab(&mut h.app, WIN);
    h.app.focus_changed(WIN, true);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Restart);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].1.as_str(), asked[0].2.as_str()),
        ("Restart Sotty?", "1 tab has a running process.")
    );
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Cancel,
    });
    assert_eq!(asked_and_app_effects(&mut h.app), (vec![], vec![]));

    h.app
        .main_message(MainMsg::Command(None, command_id(Action::Restart), false));
    let (asked, _) = asked_and_app_effects(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].2, "Restart Sotty?");
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].1,
        answer: Answer::Confirm,
    });
    assert_eq!(
        asked_and_app_effects(&mut h.app),
        (vec![], vec!["QuitRelaunch".to_owned()])
    );
}

/// 退出和重启算两种确认，后来的换掉先问的（换下的收起以后再弹新的）：
/// - 退出正问着时要重启，改问重启，换下的退出按取消处理，什么也不发；
/// - 重启正问着时再要重启，不再弹；
/// - 系统发起的退出在重启正问着时进来，改问退出，确认以后只答复系统，不再打开。
#[test]
#[cfg(target_os = "macos")]
fn quit_and_restart_prompts_replace_each_other() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    busy_tab(&mut h.app, WIN);
    h.app.focus_changed(WIN, true);
    drain(&mut h.app, |_| {});
    let titles = |asked: &[(WindowId, u64, String)]| -> Vec<String> {
        asked.iter().map(|a| a.2.clone()).collect()
    };

    // 外壳收起换下的那个以后回报一次（ffi 收到 DismissSheet 时自己回报）。
    let ended = |app: &mut Session, id: u64| {
        app.main_message(MainMsg::DialogResult {
            id,
            answer: Answer::Cancel,
        });
    };

    h.app.perform(WIN, Action::Quit);
    let (asked, seen) = asked_and_app_effects(&mut h.app);
    assert_eq!((titles(&asked), seen), (vec!["Quit Sotty?".into()], vec![]));

    h.app.perform(WIN, Action::Restart);
    ended(&mut h.app, asked[0].1);
    let (asked, seen) = asked_and_app_effects(&mut h.app);
    assert_eq!(
        (titles(&asked), seen),
        (vec!["Restart Sotty?".into()], vec![])
    );

    h.app.perform(WIN, Action::Restart);
    assert_eq!(asked_and_app_effects(&mut h.app), (vec![], vec![]));

    h.app.main_message(MainMsg::TerminateRequested);
    ended(&mut h.app, asked[0].1);
    let (asked, seen) = asked_and_app_effects(&mut h.app);
    assert_eq!(titles(&asked), ["Quit Sotty?"]);
    assert!(!seen.iter().any(|e| e.contains("Quit")), "{seen:?}");
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].1,
        answer: Answer::Confirm,
    });
    assert_eq!(
        asked_and_app_effects(&mut h.app),
        (vec![], vec!["ReplyTerminate(true)".to_owned()])
    );
}

/// 系统发起的退出正问着时用户要重启：改问重启，换下的退出当场答复系统不退（只答一次，外壳收起
/// 换下的那个后回报的取消不再答复），确认以后 QuitRelaunch。
#[test]
#[cfg(target_os = "macos")]
fn restarting_while_the_system_asks_to_quit_answers_the_system_first() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    busy_tab(&mut h.app, WIN);
    h.app.focus_changed(WIN, true);
    drain(&mut h.app, |_| {});

    h.app.main_message(MainMsg::TerminateRequested);
    let (asked, seen) = asked_and_app_effects(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].2, "Quit Sotty?");
    // 系统发起时 app 可能在后台，先带到前面。
    assert_eq!(seen, ["Activate"]);

    h.app.perform(WIN, Action::Restart);
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].1,
        answer: Answer::Cancel,
    });
    let (asked, seen) = asked_and_app_effects(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].2, "Restart Sotty?");
    assert_eq!(seen, ["ReplyTerminate(false)"]);

    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].1,
        answer: Answer::Confirm,
    });
    assert_eq!(
        asked_and_app_effects(&mut h.app),
        (vec![], vec!["QuitRelaunch".to_owned()])
    );
}

/// 重启正问着，问的那个窗口关了：还有别的窗口时改到那里接着问重启，确认以后 QuitRelaunch；
/// 关的是最后一个窗口时照常退出，重启没答过，不再打开。
#[test]
#[cfg(target_os = "macos")]
fn closing_a_window_keeps_or_drops_the_restart_prompt() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let idle = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let busy = busy_tab(&mut h.app, WIN2);
    h.app.focus_changed(WIN, true);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Restart);
    let (asked, _) = asked_and_app_effects(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!((asked[0].0, asked[0].2.as_str()), (WIN, "Restart Sotty?"));

    h.app.close_tab(idle.tab);
    let (asked, seen) = asked_and_app_effects(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!((asked[0].0, asked[0].2.as_str()), (WIN2, "Restart Sotty?"));
    assert_eq!(seen, [] as [String; 0]);

    h.app.close_tab(busy);
    let (asked, seen) = asked_and_app_effects(&mut h.app);
    assert_eq!(asked, []);
    assert_eq!(seen, ["Quit"]);
}
