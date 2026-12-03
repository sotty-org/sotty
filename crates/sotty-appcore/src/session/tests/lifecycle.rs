use super::*;

/// 还没有窗口时的菜单命令：app 的命令（Settings、字号、Reload、Quit）照样执行；要窗口的
/// 命令丢掉，New Tab 不开 tab（前端能开窗口时开一个新窗口）。
#[test]
fn app_commands_run_without_a_window() {
    let menu_id = |action| {
        (0..)
            .find(|&id| commands::action(id) == Some(action))
            .unwrap()
    };
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[font]\nsize = 20.0\n").unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_config_path(config);
    let size = app.font_size;
    let send = |app: &mut Session, action| {
        app.main_message(MainMsg::Command(None, menu_id(action), false));
    };
    send(&mut app, Action::NewTab);
    send(&mut app, Action::Split(SplitDir::Right));
    send(&mut app, Action::OpenSettings);
    let mut effects = Vec::new();
    drain(&mut app, |effect| effects.push(format!("{effect:?}")));
    assert_eq!(effects, ["App(OpenSettingsWindow)"]);
    assert_eq!(app.panes.values().count(), 0);

    send(&mut app, Action::IncreaseFontSize);
    assert!(app.font_size > size);
    send(&mut app, Action::ResetFontSize);
    assert_eq!(app.font_size, size);
    send(&mut app, Action::ReloadConfiguration);
    assert_eq!(app.config.font.size, 20.0);

    app.set_can_open_windows(true);
    send(&mut app, Action::NewTab);
    send(&mut app, Action::Quit);
    let mut effects = Vec::new();
    drain(&mut app, |effect| {
        if let Effect::App(e) = effect {
            effects.push(format!("{e:?}"));
        }
    });
    assert_eq!(effects, ["NewWindow(1)", "Quit"]);
}

/// 不带 display handle 的绘制目标：当场拒绝，说明该怎么改（不建渲染器，也不碰 view）。
#[test]
fn a_surface_target_without_a_display_handle_is_refused() {
    use wgpu::rwh::{AppKitWindowHandle, RawWindowHandle};
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let target = SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: None,
        raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(
            std::ptr::NonNull::dangling(),
        )),
    };
    // SAFETY: 检查在建 surface 之前，view 指针不会被用到。
    let err = unsafe { app.attach_window(WIN, target, (800, 500), 2.0, 0) }.unwrap_err();
    assert!(err.to_string().contains("display handle"), "{err}");
    assert!(app.windows.get(WIN).is_none());
}

/// 退回不透明由前端报的事实算（[`Session::sync_opacity`]）："减少透明度"或原生全屏时不透明，
/// 两个都撤掉才恢复。窗口建好之前推的值在建窗口时生效。
#[test]
#[cfg(target_os = "macos")]
fn opacity_follows_reduce_transparency_and_fullscreen() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_reduce_transparency(true);
    let mut h = offscreen(app);
    let opaque = |h: &Offscreen| h.app.windows.view(WIN).unwrap().force_opaque;
    let fullscreen = |h: &mut Offscreen, win: WindowId, on: bool| {
        h.app.set_titlebar(
            win,
            TitlebarMetrics {
                fullscreen: on,
                ..TitlebarMetrics::default()
            },
        );
    };
    assert!(opaque(&h), "pushed before the window");
    h.app.set_reduce_transparency(false);
    assert!(!opaque(&h));
    fullscreen(&mut h, WIN, true);
    assert!(opaque(&h));
    h.app.set_reduce_transparency(true);
    assert!(opaque(&h));
    fullscreen(&mut h, WIN, false);
    assert!(opaque(&h), "still reduced");
    h.app.set_reduce_transparency(false);
    assert!(!opaque(&h));
    // 别的窗口的标题栏不算
    fullscreen(&mut h, WindowId(99), true);
    assert!(!opaque(&h));
}

/// 启动时清掉已经不在的实例留下的粘贴图片，自己的留着。
#[test]
#[cfg(unix)]
fn start_sweeps_pastes_left_by_dead_instances() {
    let tmp = tempfile::tempdir().unwrap();
    // 一个已经结束、被收掉的进程的 pid（理论上可能被复用，概率可以忽略）。
    let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let own = std::process::id();
    for pid in [dead, own] {
        let mut left = paste::PasteStore::in_dir(tmp.path(), pid);
        left.save_png(Some(1), b"png").unwrap();
        std::mem::forget(left);
    }
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), own);
    app.sweep_pastes();
    let root = tmp.path().join("Sotty/paste");
    assert!(!root.join(dead.to_string()).exists());
    assert!(root.join(own.to_string()).exists());
}

/// 同一个 WindowId 不能接两次：第二次报错，第一次接上的窗口不动。
#[test]
#[cfg(target_os = "macos")]
fn attaching_the_same_window_twice_fails() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let layer = objc2_quartz_core::CAMetalLayer::new();
    let ptr = &*layer as *const objc2_quartz_core::CAMetalLayer as *mut std::ffi::c_void;
    // SAFETY: 第二次接不上，渲染器不会建，layer 不会被用到。
    let err = unsafe {
        h.app.attach_window(
            WIN,
            SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
            (800, 500),
            2.0,
            0,
        )
    }
    .unwrap_err();
    assert!(err.to_string().contains("already attached"), "{err}");
    assert_eq!(h.app.windows.ids(), [WIN]);
}

/// 窗口接上时侧栏取状态文件里存的宽度和折叠状态。
#[test]
#[cfg(target_os = "macos")]
fn a_new_window_takes_the_saved_sidebar() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sotty/state.toml");
    let saved = SidebarState::new(260.0, true);
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let config_width = app.config.window.sidebar_width;
    let state = state_file::State::new(saved, config_width, GroupBy::None);
    state_file::save(&path, &state).unwrap();
    app.set_state_path(Some(path));
    let h = offscreen(app);
    assert_eq!(ws(&h.app).sidebar, saved);
}

/// 退出时等 PTY 线程收完尸再返回：子进程 150 ms 内不理挂断，shutdown 等到它被挂断为止。
///
/// 时间从 ready 文件的 mtime 算，不从测试线程看到它的时刻算：机器忙的时候测试线程可能晚
/// 很久才看到，从那时算，正确的实现也会显得"没等"。子进程最早在 mtime 之后 150 ms 才能被
/// 挂断，所以 shutdown 返回时离 mtime 至少这么久。代价是测试线程晚到 150 ms 以后，不等的
/// 实现也能过，这种情况只在机器很忙时出现。
#[test]
#[cfg(unix)]
fn shutdown_waits_for_the_ptys() {
    let dir = tempfile::tempdir().unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    open_fake_tab(
        &mut app,
        "trap '' HUP; : > ready; sleep 0.15; trap - HUP; exec sleep 30",
        Some(dir.path().to_owned()),
    );
    let ready = dir.path().join("ready");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.exists() {
        assert!(Instant::now() < deadline, "the shell never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    let ready_at = std::fs::metadata(&ready).unwrap().modified().unwrap();
    app.shutdown();
    let took = std::time::SystemTime::now()
        .duration_since(ready_at)
        .unwrap_or_default();
    assert_eq!(app.ptys.live(), 0, "returned {took:?} after ready");
    // 留 10 ms 给文件时间戳和时钟的误差。
    assert!(
        took >= Duration::from_millis(140),
        "returned {took:?} after ready"
    );
}

/// 退出时视图的文字来源放掉 pane：之后 Services 问不到已经关掉的内核。
#[test]
#[cfg(target_os = "macos")]
fn shutdown_lets_go_of_the_view_text() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    *fake.selection.lock().unwrap() = Some("picked".into());
    h.app.render(WIN);
    let text = h.app.view_text(WIN).unwrap();
    assert_eq!(text.selection().as_deref(), Some("picked"));
    h.app.shutdown();
    assert_eq!(text.selection(), None);
}

/// frame-stats 的钩子：画的帧、按键到它之后有输出再上屏的那一帧都记下，shutdown 时落盘。
#[test]
#[cfg(all(feature = "frame-stats", target_os = "macos"))]
fn frame_stats_record_frames_and_keys() {
    let dir = tempfile::tempdir().unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.state_path = Some(dir.path().join("state.toml"));
    app.record_frame_stats("winit");
    let mut h = offscreen(app);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let id = h.app.windows.view(WIN).unwrap().id;
    h.app.render(WIN);
    h.app.key(id, plain_key('a'));
    h.app.main_message(MainMsg::Wakeup(fake.pane));
    h.app.render(WIN);
    h.app.shutdown();
    let file = std::fs::read_dir(dir.path().join("frame-stats"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let text = std::fs::read_to_string(file).unwrap();
    let count = |ev: &str| text.matches(&format!(r#""ev":"{ev}""#)).count();
    assert_eq!(count("start"), 1, "{text}");
    assert!(count("frame") >= 2, "{text}");
    assert_eq!(count("key"), 1, "{text}");
    assert!(text.contains(r#""frontend":"winit""#), "{text}");
}

/// 拿着闸时按键、它的回显又不会再唤醒：放闸时补记输出，按键记在这一帧上，不会一直挂着。
#[test]
#[cfg(all(feature = "frame-stats", target_os = "macos"))]
fn a_key_during_a_held_wakeup_settles_on_the_next_frame() {
    let dir = tempfile::tempdir().unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.state_path = Some(dir.path().join("state.toml"));
    app.record_frame_stats("swift");
    let mut h = offscreen(app);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let gate = h.app.panes.get(fake.pane).unwrap().wakeup.clone();
    let id = h.app.windows.view(WIN).unwrap().id;
    h.app.render(WIN);
    assert!(gate.arm());
    h.app.main_message(MainMsg::Wakeup(fake.pane));
    h.app.key(id, plain_key('a'));
    // 回显到了，闸还拿着：PTY 线程不发 Wakeup
    assert!(!gate.arm());
    h.app.render(WIN);
    h.app.shutdown();
    let file = std::fs::read_dir(dir.path().join("frame-stats"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let text = std::fs::read_to_string(file).unwrap();
    assert_eq!(text.matches(r#""ev":"key""#).count(), 1, "{text}");
}

/// bench 一步里先记 mark 再按键：命令那一串键算进 cat 段，不算进前面的打字段。时间表在过去
/// 跑（tick 给的 now 早于记 mark 的时刻），按键的时刻要取当下，不能用 tick 的 now。
#[test]
#[cfg(feature = "frame-stats")]
fn bench_keys_belong_to_the_phase_their_step_starts() {
    let dir = tempfile::tempdir().unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.state_path = Some(dir.path().join("state.toml"));
    app.record_frame_stats("winit");
    let mut h = offscreen(app);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let t0 = Instant::now() - Duration::from_secs(100);
    h.app.bench = Some(crate::frame_bench::Bench::new(
        "/tmp/f".into(),
        crate::frame_bench::FULL,
        t0,
    ));
    // idle、typing、60 个字母，然后是 cat 那一步。这个 pane 不出提示符、不回显，等提示符和
    // 等回显都等到上限（时间是拨过去的，不用真等）。
    while !h.app.bench.as_ref().unwrap().started_cat() {
        let at = h.app.bench.as_ref().unwrap().wake().unwrap();
        h.app.run_bench(at);
    }
    h.app.main_message(MainMsg::Wakeup(fake.pane));
    h.app.render(WIN);
    h.app.shutdown();
    let file = std::fs::read_dir(dir.path().join("frame-stats"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let lines: Vec<serde_json::Value> = std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let cat = lines.iter().find(|l| l["name"] == "cat").expect("cat mark")["t"]
        .as_u64()
        .unwrap();
    let keys = |after: bool| {
        lines
            .iter()
            .filter(|l| l["ev"] == "key" && (l["t"].as_u64().unwrap() >= cat) == after)
            .count()
    };
    // Ctrl-U、命令、回车在 cat 段；60 个字母在打字段。
    let command = "while :; do cat '/tmp/f' || break; done".len();
    assert_eq!((keys(false), keys(true)), (60, command + 2), "{lines:?}");
}

/// 建窗口失败：attach 失败或者前端在 attach 之前就失败了（drop_seed），seed 都丢掉。
#[test]
#[cfg(target_os = "macos")]
fn a_window_that_fails_to_open_drops_its_seed() {
    use wgpu::rwh::{AppKitWindowHandle, RawWindowHandle};
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_can_open_windows(true);
    app.request_window(Seed::Cwd(None));
    app.request_window(Seed::Cwd(None));
    let target = SurfaceTargetUnsafe::RawHandle {
        raw_display_handle: None,
        raw_window_handle: RawWindowHandle::AppKit(AppKitWindowHandle::new(
            std::ptr::NonNull::dangling(),
        )),
    };
    // SAFETY: 检查在建 surface 之前，view 指针不会被用到。
    let attached = unsafe { app.attach_window(WIN2, target, (800, 500), 2.0, 1) };
    assert!(attached.is_err());
    assert!(!app.window_seeds.contains_key(&1));
    app.drop_seed(2);
    app.drop_seed(77);
    assert!(app.window_seeds.is_empty());
}

/// 同时等着的 seed 最多 [`MAX_SEEDS`] 个；过了 [`SEED_TTL`] 的在下次登记时丢掉，取的时候也不算。
#[test]
fn window_seeds_are_capped_and_expire() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_can_open_windows(true);
    for _ in 0..MAX_SEEDS + 1 {
        app.request_window(Seed::Cwd(None));
    }
    assert_eq!(app.window_seeds.len(), MAX_SEEDS);
    assert_eq!(effects(&mut app).len(), MAX_SEEDS);

    let old = Instant::now()
        .checked_sub(SEED_TTL + Duration::from_secs(1))
        .unwrap();
    for id in [1, 2] {
        app.window_seeds.get_mut(&id).unwrap().1 = old;
    }
    app.request_window(Seed::Cwd(None));
    assert_eq!(app.window_seeds.len(), MAX_SEEDS - 1);
    assert!(!app.window_seeds.contains_key(&1));
    assert_eq!(
        effects(&mut app),
        [format!("App(NewWindow({}))", MAX_SEEDS + 1)]
    );

    app.window_seeds.get_mut(&3).unwrap().1 = old;
    assert_eq!(app.take_seed(3), None, "expired");
    assert_eq!(app.take_seed(4), Some(Seed::Cwd(None)));
}

/// `Seed::Tab`：新窗口把那个 tab 挪过来（pane 和进程不变），不另开；那个 tab 在新窗口出来
/// 之前一直在原来的窗口里，已经关了时开一个新 tab。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_seed_moves_the_tab_into_the_new_window() {
    let mut h = native_window(TabPlacement::Top);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let pid = h.app.panes.get(b.pane).unwrap().child_pid();
    drain(&mut h.app, |_| {});

    h.app.tab_move_to_new_window(WIN, b.tab);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
    assert_eq!(h.tabs(WIN), [a.tab, b.tab], "stays until the window opens");
    h.attach(WIN2, 1);
    assert_eq!(h.tabs(WIN2), [b.tab]);
    assert_eq!(h.tabs(WIN), [a.tab]);
    assert_eq!(h.app.panes.focused_id(b.tab), Some(b.pane));
    assert_eq!(h.app.panes.get(b.pane).unwrap().child_pid(), pid);

    // 挪之前 tab 关了：开一个新的。
    let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.tab_move_to_new_window(WIN, a.tab);
    h.app.close_tab(a.tab);
    h.attach(WIN3, 2);
    let opened = h.tabs(WIN3);
    assert_eq!(opened.len(), 1);
    assert!(opened[0] != a.tab && opened[0] != c.tab, "{opened:?}");
    assert_eq!(h.tabs(WIN), [c.tab]);
}

/// 拖出开新窗口，新窗口出来之前源窗口的另一个 tab 关了：新窗口拿走最后一个 tab，源窗口
/// 空了只关窗（`Window(.., Close)`），不问，也不当作退出（还有新窗口）。
#[test]
#[cfg(target_os = "macos")]
fn a_seed_that_takes_the_last_tab_closes_the_source_window() {
    let mut h = native_window(TabPlacement::Top);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});

    h.app.tab_move_to_new_window(WIN, b.tab);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
    h.app.close_tab(a.tab);
    assert_eq!(h.tabs(WIN), [b.tab]);
    drain(&mut h.app, |_| {});
    h.attach(WIN2, 1);
    assert_eq!(h.tabs(WIN2), [b.tab]);
    let seen = effects(&mut h.app);
    assert!(
        seen.contains(&format!("Window({WIN:?}, Close)")),
        "{seen:?}"
    );
    assert!(
        !seen
            .iter()
            .any(|e| e.contains("ShowSheet") || e.contains("Quit")),
        "{seen:?}"
    );
}

/// 新窗口在第一次定下网格之前就关了（兜底，Swift 现在走不到）：不按 seed 挪 tab，tab 留在
/// 原来的窗口里。
#[test]
#[cfg(target_os = "macos")]
fn a_window_closed_before_its_first_layout_takes_no_tab() {
    let mut h = native_window(TabPlacement::Top);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});

    h.app.tab_move_to_new_window(WIN, b.tab);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
    h.attach_unlaid(WIN2, 1);
    h.app.close_requested(WIN2);
    h.app.set_titlebar(WIN2, TitlebarMetrics::default());
    assert!(h.tabs(WIN2).is_empty());
    assert_eq!(h.tabs(WIN), [a.tab, b.tab]);
}

/// sotty_tab_move_to_new_window 什么也不做的情况：正在关的窗口、tab 不在这个窗口里、唯一的
/// tab、同一个 tab 已经有新窗口在等。等着的 seed 用掉、丢掉或者过期以后可以再拖。
#[test]
#[cfg(target_os = "macos")]
fn dragging_a_tab_out_is_refused_when_it_should_be() {
    let mut h = native_window(TabPlacement::Top);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    h.attach(WIN2, 0);
    let lone = h.tabs(WIN2)[0];
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.tab_move_to_new_window(WIN2, a.tab);
    h.app.tab_move_to_new_window(WIN, lone);
    h.app.tab_move_to_new_window(WIN, TabId::from_raw(999));
    h.app.tab_move_to_new_window(WIN2, lone);
    assert_eq!(effects(&mut h.app), Vec::<String>::new());
    assert!(h.app.window_seeds.is_empty());

    h.app.tab_move_to_new_window(WIN, a.tab);
    h.app.tab_move_to_new_window(WIN, a.tab);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"], "one per tab");
    h.app.tab_move_to_new_window(WIN, b.tab);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(2))"], "another tab");
    h.app.drop_seed(1);
    h.app.tab_move_to_new_window(WIN, a.tab);
    assert_eq!(
        effects(&mut h.app),
        ["App(NewWindow(3))"],
        "after drop_seed"
    );
    let old = Instant::now()
        .checked_sub(SEED_TTL + Duration::from_secs(1))
        .unwrap();
    h.app.window_seeds.get_mut(&3).unwrap().1 = old;
    h.app.tab_move_to_new_window(WIN, a.tab);
    assert_eq!(
        effects(&mut h.app),
        ["App(NewWindow(4))"],
        "after it expired"
    );

    // 正在关的窗口：tab 在 close_window 里已经全关了。
    h.app.close_window(WIN2);
    assert!(h.tabs(WIN2).is_empty());
    drain(&mut h.app, |_| {});
    h.app.tab_move_to_new_window(WIN2, lone);
    assert_eq!(effects(&mut h.app), Vec::<String>::new(), "closing");
}

/// 关窗口（红灯）只数这个窗口里在跑任务的 tab，确认挂在这个窗口上；取消了什么都不关，
/// 确认了关掉它的 tab、发 Close，别的窗口不动。
#[test]
#[cfg(target_os = "macos")]
fn closing_a_window_asks_about_its_own_tabs_only() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let mine = open_fake_tab_in(&mut h.app, WIN2, "set -m; sleep 30; true", None);
    let idle = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    let others: Vec<_> = (0..2)
        .map(|_| open_fake_tab(&mut h.app, "set -m; sleep 30; true", None))
        .collect();
    wait_until("every sleep holds the foreground", || {
        [mine.pane, others[0].pane, others[1].pane]
            .iter()
            .all(|&p| h.app.panes.get(p).is_some_and(Pane::is_running))
    });
    assert_eq!(h.app.busy_tab_count_in(WIN2), 1);
    drain(&mut h.app, |_| {});

    h.app.close_requested(WIN2);
    let asked = confirms_in(&mut h.app, WIN2);
    let expected = crate::closing::close_window_prompt(1).unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].1.as_str(), &asked[0].2),
        (expected.0, &expected.1)
    );
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Cancel,
    });
    assert_eq!(h.tabs(WIN2), [mine.tab, idle.tab]);
    assert!(!effects(&mut h.app).iter().any(|e| e.contains("Close")));

    h.app.close_requested(WIN2);
    let asked = confirms_in(&mut h.app, WIN2);
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Confirm,
    });
    assert_eq!(h.tabs(WIN2), []);
    assert!(h.app.panes.get(mine.pane).is_none() && h.app.panes.get(idle.pane).is_none());
    let seen = effects(&mut h.app);
    assert!(
        seen.contains(&format!("Window({WIN2:?}, Close)")),
        "{seen:?}"
    );
    assert!(!seen.iter().any(|e| e.contains("Quit")), "{seen:?}");
    assert_eq!(h.tabs(WIN).len(), 2);
    // 前端关窗口时 detach。
    h.app.detach_window(WIN2);
    assert_eq!(h.app.busy_tab_count(), 2);
}

/// 关最后一个窗口（没有任务在跑）：直接退出，不发 Close。
#[test]
#[cfg(target_os = "macos")]
fn closing_the_last_window_quits() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.close_requested(WIN);
    let seen = effects(&mut h.app);
    assert!(seen.contains(&"App(Quit)".to_owned()), "{seen:?}");
    assert!(!seen.iter().any(|e| e.contains("Close")), "{seen:?}");
    assert!(h.app.panes.get(tab.pane).is_none());
}

/// 前端没经过 close_window 就释放了窗口（退出时逐个释放）：detach 关掉它剩下的 tab 和
/// pane，不发 Close 也不退出。
#[test]
#[cfg(target_os = "macos")]
fn detaching_a_window_closes_its_tabs() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let kept = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let gone = open_fake_tab_in(&mut h.app, WIN2, "set -m; sleep 30; true", None);
    wait_until("sleep holds the foreground", || {
        h.app.panes.get(gone.pane).is_some_and(Pane::is_running)
    });
    drain(&mut h.app, |_| {});
    h.app.detach_window(WIN2);
    assert!(h.app.panes.get(gone.pane).is_none());
    assert!(h.app.panes.get(kept.pane).is_some());
    assert_eq!(h.app.busy_tab_count(), 0);
    let seen = effects(&mut h.app);
    assert!(
        !seen
            .iter()
            .any(|e| e.contains("Close") || e.contains("Quit")),
        "{seen:?}"
    );
}

/// 从窗口来的 app 命令（`commands::is_app`）每一个都真的执行了，不会在 perform 里被吞掉。
/// 名单里加了新命令，这里要跟着加一条检查。
#[test]
fn every_app_command_runs_from_a_window() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[font]\nsize = 20.0\n").unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.headless_window(WIN);
    app.set_config_path(config);
    app.set_can_open_windows(true);
    let apps = commands::COMMANDS
        .iter()
        .map(|c| c.action)
        .filter(|&a| commands::is_app(a));
    for action in apps {
        app.config.font.size = 13.0;
        app.font_size = 13.0;
        app.perform(WIN, action);
        let seen = effects(&mut app);
        match action {
            Action::NewWindow => assert_eq!(seen, ["App(NewWindow(1))"]),
            Action::Quit => assert_eq!(seen, ["App(Quit)"]),
            Action::Restart => assert_eq!(seen, ["App(QuitRelaunch)"]),
            Action::OpenSettings => assert_eq!(seen, ["App(OpenSettingsWindow)"]),
            Action::ShareToIPhone => assert_eq!(seen, ["App(OpenRemotePanel)"]),
            Action::IncreaseFontSize => assert!(app.font_size > 13.0),
            Action::DecreaseFontSize => assert!(app.font_size < 13.0),
            Action::ResetFontSize => {
                app.font_size = 15.0;
                app.perform(WIN, action);
                assert_eq!(app.font_size, 13.0);
            }
            Action::ReloadConfiguration => assert_eq!(app.config.font.size, 20.0),
            Action::GroupTabs(by) => assert_eq!(app.group_by, by),
            other => panic!("add a check for {other:?}"),
        }
    }
}

/// 监视线程没了（panic）：下一次 watch_config 重起它，每次最多重起一次；重起的也没了就放下，
/// 下一次重读配置时再起。
#[test]
fn a_dead_config_watcher_is_started_again_once() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().canonicalize().unwrap().join("config.toml");
    std::fs::write(&config, "").unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_config_path(config);
    let spawns = || reload::SPAWNS.with(std::cell::Cell::get);
    let alive = |app: &Session| {
        app.config_watch
            .as_ref()
            .is_some_and(|t| t.watch(reload::Targets::default()))
    };

    app.config_watch = Some(reload::WatchThread::dead());
    let before = spawns();
    app.watch_config();
    assert_eq!(spawns() - before, 1, "started again once");
    assert!(alive(&app));

    // 重起的也马上没了：只重起这一次，放下。
    reload::SPAWN_DEAD.with(|d| d.set(true));
    app.config_watch = Some(reload::WatchThread::dead());
    let before = spawns();
    app.watch_config();
    reload::SPAWN_DEAD.with(|d| d.set(false));
    assert_eq!(spawns() - before, 1, "only once");
    assert!(app.config_watch.is_none());

    // 下一次重读配置时再起。
    app.watch_config();
    assert!(alive(&app));
}

/// 监视配置在单独的线程上（`reload::WatchThread`）：改配置照样排上重读，Session 释放时主线程
/// 不等那个线程放掉 notify 的监视（notify 放监视时要 join 它自己的线程）。
#[test]
fn the_config_watcher_runs_off_the_main_thread() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().canonicalize().unwrap();
    let config = dir.join("config.toml");
    std::fs::write(&config, "").unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_config_path(config.clone());
    app.watch_config();
    assert_eq!(
        app.config_watch.as_ref().and_then(|t| t.thread_name()),
        Some(reload::WATCH_THREAD)
    );
    // 线程建好监视之前改的收不到（sotty-shell.md §9.2 的限制），一直改到收到为止。
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut size = 14;
    while app.reload_debounce.due().is_none() {
        assert!(
            Instant::now() < deadline,
            "the config edit was not reported"
        );
        std::fs::write(&config, format!("[font]\nsize = {size}\n")).unwrap();
        size += 1;
        std::thread::sleep(Duration::from_millis(100));
        app.process_main_queue();
    }

    let started = Instant::now();
    drop(app);
    let took = started.elapsed();
    assert!(
        took < Duration::from_millis(50),
        "dropping the session took {took:?}"
    );
}

/// 单元测试的 Session 把 socket 放在自己的临时目录里；drop 以后 socket 先关，目录随后删掉。
#[test]
fn a_test_session_keeps_its_socket_in_its_own_directory() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.start();
    let root = app.test_root.path().to_owned();
    let socket = app
        .ipc
        .as_ref()
        .expect("the socket started")
        .path()
        .to_owned();
    assert!(socket.starts_with(&root), "{}", socket.display());
    assert!(socket.exists());
    drop(app);
    assert!(!socket.exists());
    assert!(!root.exists());
}

/// start 清的是 Session 自己临时目录里死掉的实例留下的命令行目录和粘贴目录：清的地方要是换成了
/// 用户的 $TMPDIR，这里放的就还在。
#[cfg(unix)]
#[test]
fn a_test_session_sweeps_only_its_own_directory() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let root = app.test_root.path().to_owned();
    let bin = root.join(format!("sotty-{dead}"));
    let paste = root.join("Sotty").join("paste").join(dead.to_string());
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&paste).unwrap();
    app.start();
    assert!(!bin.exists(), "{}", bin.display());
    assert!(!paste.exists(), "{}", paste.display());
}
