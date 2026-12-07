use super::*;

/// 复查要求：窗口被遮挡、GPU 丢了时光标闪烁不定时唤醒。
#[test]
fn blinking_does_not_wake_a_paused_window() {
    let now = Instant::now();
    let blink = crate::blink::Blink::new(true, now);
    assert!(blink_wake(&blink, true, false, false, now).is_some());
    assert_eq!(blink_wake(&blink, true, true, true, now), None, "occluded");
    assert_eq!(blink_wake(&blink, false, false, false, now), None, "steady");
}

/// SGR 5：光标和文字共用一个醒来时间，取两个翻转时刻里较早的那个。光标的相位随输入
/// 归零，文字的按固定时钟走，所以两者错开时一个周期醒两次。
#[test]
fn blinking_text_and_cursor_share_the_earlier_wake() {
    let t = Instant::now();
    let mut blink = crate::blink::Blink::new(true, t);
    let ms = Duration::from_millis;
    // 300 ms 时有输入：光标下次在 800 ms 翻转，文字在 500 ms。
    blink.activity(t + ms(300));
    let now = t + ms(300);
    assert_eq!(
        blink_wake(&blink, true, true, false, now),
        Some(t + ms(500))
    );
    assert_eq!(
        blink_wake(&blink, true, false, false, now),
        Some(t + ms(800)),
        "cursor only"
    );
    assert_eq!(
        blink_wake(&blink, false, true, false, now),
        Some(t + ms(500)),
        "text only"
    );
    let now = t + ms(600);
    assert_eq!(
        blink_wake(&blink, true, true, false, now),
        Some(t + ms(800))
    );
    // 只有闪烁的字：光标不闪也照样醒；被遮挡、GPU 丢了时不醒。
    assert_eq!(blink_wake(&blink, false, true, true, now), None, "paused");
    // 失焦：文字停在亮，不为它醒来。
    blink.set_focused(false, now);
    assert_eq!(
        blink_wake(&blink, false, true, false, now),
        None,
        "unfocused"
    );
}

#[test]
fn new_tabs_open_in_the_source_tab_directory_or_home() {
    let source = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (s, h) = (Some(source.path().to_owned()), Some(home.path().to_owned()));
    assert_eq!(new_tab_cwd(s.clone(), h.clone()), s);
    // 来源 tab 各级都读不到，或者第一个 tab（没有来源）：主目录。
    assert_eq!(new_tab_cwd(None, h.clone()), h);
    // `$HOME` 带结尾斜杠和中间的 `.`：同一个目录，存不带的写法（Path 比不出斜杠，比字符串）。
    let mut slashed = home.path().join(".").into_os_string();
    slashed.push("/");
    assert_eq!(
        new_tab_cwd(None, Some(slashed.into())).unwrap().as_os_str(),
        home.path().as_os_str()
    );
    assert_eq!(
        new_tab_cwd(None, Some(home.path().join("gone"))),
        None,
        "no home either"
    );
}

#[test]
fn agent_wakes_are_kept_even_without_animation() {
    let now = Instant::now();
    let soon = now + Duration::from_millis(300);
    let later = now + Duration::from_secs(1);
    assert_eq!(next_wake(None, None), None);
    assert_eq!(next_wake(None, Some(soon)), Some(soon));
    assert_eq!(next_wake(Some(later), Some(soon)), Some(soon));
    assert_eq!(next_wake(Some(soon), Some(later)), Some(soon));
}

/// 主线程队列来了消息就通知测试（代替事件循环）。
pub(super) struct ChanWake(pub(super) mpsc::Sender<()>);

impl Waker for ChanWake {
    fn wake(&self) {
        let _ = self.0.send(());
    }
}

/// 输入法的预编辑：前端给的 clusters 是空的，Session 用内核（真的 sotty-vt）量过再交给渲染端，
/// 画一帧时照着排（sotty-render 在 debug 下断言 clusters 覆盖整段文字）；清掉后渲染端也没有了。
#[test]
#[cfg(target_os = "macos")]
fn preedit_clusters_come_from_the_core() {
    use sotty_core::TextCluster;
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let tab = open_vt_tab(&mut h.app, "exec sleep 30");
    let shown = |app: &Session| {
        app.panes
            .focused(tab)
            .and_then(|p| p.view.preedit().cloned())
    };
    h.app.preedit(
        WIN,
        Some(Preedit {
            text: "你a".into(),
            cursor: Some((3, 3)),
            clusters: Vec::new(),
        }),
    );
    let cluster = |end, width| TextCluster { end, width };
    assert_eq!(
        shown(&h.app).map(|p| p.clusters),
        Some(vec![cluster(3, 2), cluster(4, 1)])
    );
    h.app.render(WIN);
    h.app.preedit(WIN, None);
    assert_eq!(shown(&h.app), None);
    h.app.render(WIN);
}

/// agent 相关的醒来和探测结果只在 tab 上画出来的东西变了时才要帧：空闲的 shell 有输出就会
/// 补一次探测，以前每次都多画一帧。融合窗口到点、探测发现了 agent 时照样要帧。前端的定时
/// 到点本身也不再一律要帧。
#[test]
#[cfg(target_os = "macos")]
fn agent_wakeups_draw_only_when_the_tab_changes() {
    use sotty_agents::AgentState;
    use sotty_agents::osc::OscOutcome;
    use sotty_agents::process::DetectedAgent;
    use sotty_agents::sessions_file::ClaudeSession;
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let wanted = |app: &Session| {
        let mut v = Vec::new();
        app.take_frames_wanted(&mut v);
        !v.is_empty()
    };
    wanted(&h.app);

    // 前端的定时到点，没有要重试的帧：不要帧。
    h.app.timer_fired();
    assert!(!wanted(&h.app), "a timer alone");

    // 探测：不是 agent，和之前一样。结果只认探测时还在前台的进程组。
    let pgid = h
        .app
        .panes
        .get(tab.pane)
        .and_then(Pane::foreground_pgid)
        .expect("sleep is in the foreground");
    h.app
        .main_message(MainMsg::AgentProbe((tab.pane, pgid, None, None)));
    assert!(!wanted(&h.app), "nothing detected, nothing changed");
    let probe = |state| {
        let detected = DetectedAgent {
            kind: sotty_agents::AgentKind::Claude,
            pid: 10,
            version: None,
            bypass: false,
            resume_args: None,
            session: None,
            cwd: None,
        };
        let session = ClaudeSession {
            session_id: None,
            name: None,
            cwd: None,
            state: Some(state),
        };
        MainMsg::AgentProbe((tab.pane, pgid, Some(detected), Some(session)))
    };
    h.app.main_message(probe(AgentState::Working));
    assert!(wanted(&h.app), "found a working agent");
    h.app.main_message(probe(AgentState::Working));
    assert!(!wanted(&h.app), "the same again");

    // 补被推迟的探测时醒来：结果之后经消息回来，现在画面不变。（`maybe_probe` 按真实时间
    // 判断，这里的时间是拨快的，它会再推迟一次；画面照样不变。）
    let t0 = Instant::now();
    {
        let pane = h.app.panes.get_mut(tab.pane).unwrap();
        pane.probe_pending = true;
        pane.last_probe = Some(t0);
    }
    h.app.tick(t0);
    wanted(&h.app);
    let at = t0 + probe::MIN_INTERVAL;
    assert_eq!(h.app.agent_wake_at, Some(at));
    h.app.tick(at);
    assert!(!wanted(&h.app), "a deferred probe");
    h.app.panes.get_mut(tab.pane).unwrap().probe_pending = false;

    // 融合窗口：hook 说 working，紧跟着 OSC 说 idle。窗口结束时 tab 图标变，要一帧。
    let t1 = at + Duration::from_millis(10);
    {
        let agent = &mut h.app.panes.get_mut(tab.pane).unwrap().agent;
        agent.on_report(Some(AgentState::Working), None, t1);
        let idle = OscOutcome {
            state: Some(AgentState::Idle),
            agent: None,
            detail: None,
            title: None,
        };
        agent.on_osc(idle, t1 + Duration::from_millis(100));
    }
    let t2 = t1 + Duration::from_millis(200);
    h.app.tick(t2);
    wanted(&h.app);
    let pane = h.app.panes.get(tab.pane).unwrap();
    let flip = pane
        .agent
        .next_change(t2)
        .expect("the OSC takes over later");
    assert_eq!(h.app.agent_wake_at, Some(flip));
    h.app.tick(flip);
    assert!(
        wanted(&h.app),
        "the conflict window ended, the icon changes"
    );
}

/// 系统发起的退出在等确认时窗口被释放：当场答复不退，不让 AppKit 一直等着；之后迟到的
/// 回答什么也不做。
#[test]
#[cfg(target_os = "macos")]
fn detaching_answers_a_waiting_system_quit() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
    wait_until("sleep holds the foreground", || {
        h.app
            .panes
            .get(busy.pane)
            .and_then(Pane::running_process)
            .as_deref()
            == Some("sleep")
    });
    drain(&mut h.app, |_| {});
    h.app.main_message(MainMsg::TerminateRequested);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");

    let replies = |app: &mut Session| {
        let mut out = Vec::new();
        drain(app, |effect| {
            if let Effect::App(AppEffect::ReplyTerminate(ok)) = effect {
                out.push(ok);
            }
        });
        out
    };
    h.app.detach_window(WIN);
    assert_eq!(replies(&mut h.app), [false]);
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Confirm,
    });
    assert_eq!(replies(&mut h.app), Vec::<bool>::new());
}

/// `sotty_window_free` 要同步放掉渲染器：之后前端就释放视图了。layer 的引用计数回到 attach
/// 之前，说明 surface 已经放掉；之后对这个窗口的调用都不做事。
#[test]
#[cfg(target_os = "macos")]
fn a_detached_window_lets_go_of_its_surface() {
    let retains = |layer: &objc2_quartz_core::CAMetalLayer| -> usize {
        // SAFETY: retainCount 是 NSObject 的方法，只读。
        unsafe { objc2::msg_send![layer, retainCount] }
    };
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let layer = objc2_quartz_core::CAMetalLayer::new();
    let before = retains(&layer);
    let ptr = &*layer as *const objc2_quartz_core::CAMetalLayer as *mut std::ffi::c_void;
    // SAFETY: layer 活到测试结束，比渲染器久。
    unsafe {
        app.attach_window(
            WIN,
            SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
            (800, 500),
            2.0,
            0,
        )
    }
    .unwrap();
    assert!(
        retains(&layer) > before,
        "the renderer should hold the layer"
    );
    drain(&mut app, |_| {});

    app.detach_window(WIN);
    assert_eq!(retains(&layer), before);
    assert!(app.windows.get(WIN).is_none());
    app.resize_view(WIN, (400.0, 250.0), 1.0);
    app.focus_changed(WIN, false);
    app.pointer_moved(WIN, (10.0, 10.0));
    app.frame(WIN);
    app.detach_window(WIN);
    let mut frames = Vec::new();
    app.take_frames_wanted(&mut frames);
    assert!(frames.is_empty(), "{frames:?}");
    let mut effects = Vec::new();
    drain(&mut app, |effect| effects.push(format!("{effect:?}")));
    assert!(effects.is_empty(), "{effects:?}");
}

/// 背景从透明回到不透明（sotty-render.md §7.6）：layer 和窗口先保持非 opaque，按不透明画一帧，
/// 下一帧再切成 opaque、发窗口背景、撤掉模糊。layer 的 opaque 随 CA 事务生效，屏上那一帧还是
/// 预乘过的半透明背景时就被当成不透明合成，会暗一帧（【推断】，a5b 复查提出）。配置改回 1、进
/// 全屏或"减少透明度"都走这条路；反过来变透明时没有这个问题，当场切。
#[test]
#[cfg(target_os = "macos")]
fn going_opaque_draws_one_opaque_frame_before_the_layer_turns_opaque() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let q = |a: f32| (a * 255.0).round() / 255.0;
    let set_opacity = |h: &mut Offscreen, opacity: f32| {
        h.app.config.window.background_opacity = opacity;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
    };
    // 发出去的窗口背景不透明度和模糊开关；layer 是否 opaque；渲染器按多少 alpha 画；要不要下一帧
    let look = |h: &mut Offscreen| {
        let mut backgrounds = Vec::new();
        let mut blur = Vec::new();
        drain(&mut h.app, |effect| match effect {
            Effect::Window(WIN, WindowEffect::SetBackground { opacity, .. }) => {
                backgrounds.push(opacity)
            }
            Effect::Window(WIN, WindowEffect::SetBackdrop { blur: on, .. }) => blur.push(on),
            _ => {}
        });
        let alpha = h.app.windows.view(WIN).unwrap().renderer.background_alpha();
        let mut wanted = Vec::new();
        h.app.take_frames_wanted(&mut wanted);
        (
            backgrounds,
            blur,
            h._layer.isOpaque(),
            alpha,
            wanted == [WIN],
        )
    };
    let frame = |h: &mut Offscreen| {
        h.app.take_frames_wanted(&mut Vec::new());
        h.app.render(WIN);
        look(h)
    };
    // surface 的 configure 次数：每次都要等 GPU，改的当下不该来回切 alpha mode
    let configures = |h: &Offscreen| {
        h.app
            .windows
            .view(WIN)
            .unwrap()
            .renderer
            .surface_configure_count()
    };
    h.app.config.window.background_blur = true;
    set_opacity(&mut h, 0.5);
    frame(&mut h);
    assert!(!h._layer.isOpaque());

    for how in ["config", "force opaque"] {
        let before = configures(&h);
        match how {
            "config" => set_opacity(&mut h, 1.0),
            _ => h.app.set_force_opaque(WIN, true),
        }
        // 改的当下什么都不切，只要一帧
        assert_eq!(look(&mut h), (vec![], vec![], false, 1.0, true), "{how}");
        assert_eq!(configures(&h), before, "{how}");
        // 第一帧按不透明画，layer 和窗口还是非 opaque，模糊留着，再要一帧
        assert_eq!(frame(&mut h), (vec![], vec![], false, 1.0, true), "{how}");
        // 第二帧才切
        assert_eq!(
            frame(&mut h),
            (vec![1.0], vec![false], true, 1.0, false),
            "{how}"
        );
        assert_eq!(configures(&h), before + 1, "{how}");
        // 变透明：当场切
        match how {
            "config" => set_opacity(&mut h, 0.5),
            _ => h.app.set_force_opaque(WIN, false),
        }
        assert_eq!(
            look(&mut h),
            (vec![q(0.5)], vec![], false, q(0.5), true),
            "{how}"
        );
        assert_eq!(
            frame(&mut h),
            (vec![], vec![true], false, q(0.5), false),
            "{how}"
        );
    }

    // 切到一半又改回透明：直接回去，不切 opaque。窗口一直是 0.5，不重发背景
    for frames_between in [0, 1] {
        set_opacity(&mut h, 1.0);
        for _ in 0..frames_between {
            frame(&mut h);
        }
        set_opacity(&mut h, 0.5);
        let (backgrounds, _, opaque, ..) = look(&mut h);
        assert!(!opaque, "{frames_between}");
        assert_eq!(backgrounds, Vec::<f32>::new(), "{frames_between}");
        for _ in 0..2 {
            let (backgrounds, _, opaque, ..) = frame(&mut h);
            assert!(!opaque, "{frames_between}");
            assert_eq!(backgrounds, Vec::<f32>::new(), "{frames_between}");
        }
    }
}

/// 右键菜单和就地改名开着时窗口被关（sotty_window_free）：之后才到的选择和改名结果都丢掉。
#[test]
#[cfg(target_os = "macos")]
fn a_late_menu_choice_or_rename_after_detach_is_dropped() {
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (800, 500), 1.0);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    edits(&mut h.app);
    h.app.begin_rename(fake.tab);
    let id = match edits(&mut h.app).as_slice() {
        [Edit::Begin(id, ..)] => *id,
        other => panic!("{other:?}"),
    };
    h.app.context_target = Some((
        WIN,
        ContextTarget::Grid {
            tab: fake.tab,
            link: Some(osc8_link("https://example.com/a")),
        },
    ));

    // 挪 tab 栏的几项不看目标是哪个窗口，只靠 detach 清掉菜单的目标挡住。配置写到临时目录。
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    h.app.set_config_path(config.clone());

    h.app.detach_window(WIN);
    h.app.main_message(MainMsg::ContextCommand(context_menu::id(
        Item::MoveTabsLeft,
    )));
    assert!(
        !config.exists(),
        "moved the tabs after the window went away"
    );
    h.app
        .main_message(MainMsg::ContextCommand(context_menu::id(Item::CopyLink)));
    h.app.main_message(MainMsg::InlineEditEnded {
        id,
        text: Some("work".into()),
    });
    assert_eq!(clip.borrow().text.as_deref(), Some("old"));
    // detach 兜底关掉了窗口的 tab，迟到的改名找不到 pane，也不会建出来。
    assert!(h.app.panes.get(fake.pane).is_none());
    assert!(!h.app.panes.values().any(|p| p.title == "work"));
}

/// PTY 线程的消息带的是 pane 的号：落在那个 pane 上，不是活动 tab 的 pane。
#[test]
#[cfg(unix)]
fn messages_reach_the_pane_they_name() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let back = open_fake_tab(&mut app, "exec sleep 30", None);
    let front = open_fake_tab(&mut app, "exec sleep 30", None);
    assert_eq!(ws(&app).tabs.active(), Some(front.tab));
    app.main_message(MainMsg::CoreEvents(
        back.pane,
        vec![TermEvent::Title("from the back".into())],
    ));
    app.main_message(MainMsg::ChildExit(back.pane, None));
    let title = |p: PaneId| app.panes.get(p).map(|p| p.title.clone());
    assert_eq!(title(back.pane).as_deref(), Some("from the back"));
    assert_ne!(title(front.pane).as_deref(), Some("from the back"));
    assert!(app.panes.get(back.pane).unwrap().exited.is_some());
    assert!(app.panes.get(front.pane).unwrap().exited.is_none());
    // 关掉 tab 时它的 pane 一起放掉，之后迟到的消息找不到 pane，什么也不做。
    app.close_tab(back.tab);
    assert!(app.panes.get(back.pane).is_none());
    app.main_message(MainMsg::ChildExit(back.pane, None));
    assert!(app.panes.get(front.pane).unwrap().exited.is_none());
}

/// 没有标题的 tab 有了输出：按 shell 的工作目录算出后备标题，经效果设成窗口标题。
#[test]
#[cfg(target_os = "macos")]
fn output_brings_the_fallback_title_to_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let want = dir.path().file_name().unwrap().to_str().unwrap().to_owned();
    let clip = clipboard();
    let (tx, wakes) = mpsc::channel();
    let mut h = offscreen(session(&clip, Arc::new(ChanWake(tx))));
    // attach_window 排的外观、背景色都是这个窗口的。
    drain(&mut h.app, |effect| {
        assert!(matches!(effect, Effect::Window(WIN, _)), "{effect:?}")
    });
    // 前台一直是 shell（exec 之后 sleep 就是它）：后备标题是工作目录的最后一段。
    open_fake_tab(
        &mut h.app,
        "printf x; exec sleep 30",
        Some(dir.path().into()),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut titles = Vec::new();
    while !titles.contains(&want) {
        let left = deadline.saturating_duration_since(Instant::now());
        if wakes.recv_timeout(left).is_err() {
            panic!("no title {want:?} from the output, got {titles:?}");
        }
        h.app.process_main_queue();
        drain(&mut h.app, |effect| {
            if let Effect::Window(win, WindowEffect::SetTitle(title)) = effect {
                assert_eq!(win, WIN);
                titles.push(title);
            }
        });
    }
}

/// 有没有要画的帧（取走）。
#[cfg(target_os = "macos")]
pub(super) fn take_frames(app: &Session) -> Vec<WindowId> {
    let mut wins = Vec::new();
    app.take_frames_wanted(&mut wins);
    wins
}

/// 后台 tab 的输出照常解析，但不画；窗口的活动 tab 有输出才要一帧。
#[test]
#[cfg(target_os = "macos")]
fn output_redraws_only_when_the_window_shows_it() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let background = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let shown = open_fake_tab(&mut h.app, "exec sleep 30", None);
    // 第一次有输出时标题会标上活动、tab 栏要重画（后台 tab 也一样），先过掉这一下。
    h.app.main_message(MainMsg::Wakeup(background.pane));
    h.app.main_message(MainMsg::Wakeup(shown.pane));
    take_frames(&h.app);
    h.app.main_message(MainMsg::Wakeup(background.pane));
    assert!(take_frames(&h.app).is_empty());
    h.app.main_message(MainMsg::Wakeup(shown.pane));
    assert_eq!(take_frames(&h.app), [WIN]);
}

/// 窗口要画的 pane：唤醒闸拿到这一帧开画才放，中间的输出不再唤醒（不然 display link 那条
/// 路上持续输出时每秒上万次，macos-shell.md §1.2.1）。不画的 pane 处理 Wakeup 时就放。
#[test]
#[cfg(target_os = "macos")]
fn a_shown_pane_wakes_once_per_frame() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let background = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let shown = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let bg = h.app.panes.get(background.pane).unwrap().wakeup.clone();
    let fg = h.app.panes.get(shown.pane).unwrap().wakeup.clone();
    drain(&mut h.app, |_| {});
    // 每一轮从"闸开着"开始：上一轮最后的 arm 把它设成已发，reset 再放开
    for _ in 0..3 {
        // PTY 线程有输出：arm 成功才发 Wakeup
        assert!(fg.arm());
        h.app.main_message(MainMsg::Wakeup(shown.pane));
        assert_eq!(take_frames(&h.app), [WIN]);
        assert!(!fg.arm(), "held until the frame");
        assert!(!fg.arm());
        h.app.frame(WIN);
        assert!(fg.arm(), "released when the frame starts");
        assert!(!fg.reset());
    }
    assert!(bg.arm());
    h.app.main_message(MainMsg::Wakeup(background.pane));
    assert!(bg.arm(), "a background tab is not drawn, so not held");
    assert_eq!(h.app.windows.view(WIN).unwrap().held_expired, 0);
}

/// 拿着闸、帧却不会来：被遮挡时放；前端一直不画，到 WAKEUP_HOLD_MAX 由 tick 放（也排进下次
/// 醒来的时间）；关窗口时放。
#[test]
#[cfg(target_os = "macos")]
fn held_wakeups_are_released_when_no_frame_comes() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let shown = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let fg = h.app.panes.get(shown.pane).unwrap().wakeup.clone();
    drain(&mut h.app, |_| {});
    let wake = |app: &mut Session| {
        assert!(fg.arm());
        app.main_message(MainMsg::Wakeup(shown.pane));
        assert!(!fg.arm(), "held");
    };

    wake(&mut h.app);
    h.app.occlusion_changed(WIN, true);
    assert!(fg.arm(), "released on occlusion");
    h.app.main_message(MainMsg::Wakeup(shown.pane));
    assert!(fg.arm(), "not held while occluded");
    assert!(!fg.reset());
    h.app.occlusion_changed(WIN, false);

    wake(&mut h.app);
    let since = h.app.windows.view(WIN).unwrap().held_since.unwrap();
    let next = h.app.tick(since + WAKEUP_HOLD_MAX / 2);
    assert!(
        next.is_some_and(|t| t <= since + WAKEUP_HOLD_MAX),
        "{next:?}"
    );
    assert!(!fg.arm(), "still held before the limit");
    h.app.tick(since + WAKEUP_HOLD_MAX);
    assert!(fg.arm(), "released at the limit");
    assert!(!fg.reset());
    assert_eq!(h.app.windows.view(WIN).unwrap().held_expired, 1);

    // 兜底放闸时再要一帧：前端原来要的那一帧已经取走了，拿着期间的输出要有人画
    wake(&mut h.app);
    assert!(!fg.arm(), "more output while held");
    take_frames(&h.app);
    let since = h.app.windows.view(WIN).unwrap().held_since.unwrap();
    h.app.tick(since + WAKEUP_HOLD_MAX);
    assert_eq!(take_frames(&h.app), [WIN], "the held output gets drawn");
    assert!(fg.arm(), "released, not held again");
    assert!(!fg.reset());

    wake(&mut h.app);
    h.app.detach_window(WIN);
    assert!(fg.arm(), "released when the window goes away");
}

/// pane 拿着闸被挪到别的窗口：新窗口的帧画过以后又来了输出（不再唤醒），原窗口开画放闸时
/// 给新窗口要一帧，不然这段输出一直画不出来（ac7 复查）。兜底放闸也一样。
#[test]
#[cfg(target_os = "macos")]
fn a_held_pane_moved_to_another_window_is_redrawn_there() {
    let (from, to) = (WIN, WIN2);
    let mut h = native_window(TabPlacement::Top);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    h.attach(WIN2, 0);
    let _stays = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let moved = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let gate = h.app.panes.get(moved.pane).unwrap().wakeup.clone();
    drain(&mut h.app, |_| {});
    h.app.frame(WIN);
    h.app.frame(WIN2);

    for fallback in [false, true] {
        if fallback {
            // 挪回 WIN 再来一遍，这次靠兜底放
            h.app.tab_move_to_window(from, moved.tab, 0);
            drain(&mut h.app, |_| {});
            take_frames(&h.app);
        }
        assert!(gate.arm());
        h.app.main_message(MainMsg::Wakeup(moved.pane));
        assert!(
            !h.app.windows.view(from).unwrap().held.is_empty(),
            "held in {from:?}"
        );
        h.app.tab_move_to_window(to, moved.tab, 0);
        drain(&mut h.app, |_| {});
        // 新窗口要的帧前端已经取走了。不真的画：挪过窗口的 pane 现在画会碰上 PaneView 还拿着
        // 原窗口 GPU 设备的缓冲（main 上另一个问题，sotty-d9 在修），这里只看要不要帧。
        take_frames(&h.app);
        assert!(!gate.arm(), "more output, no wakeup");
        if fallback {
            let since = h.app.windows.view(from).unwrap().held_since.unwrap();
            h.app.tick(since + WAKEUP_HOLD_MAX);
        } else {
            h.app.frame(from);
        }
        assert!(
            take_frames(&h.app).contains(&to),
            "the window now showing the pane draws the held output (fallback {fallback})"
        );
        assert!(gate.arm(), "released");
        assert!(!gate.reset());
    }
}

/// tick 里各窗口自己的定时：滚动条到时间藏起来要重画；被遮挡时不为闪烁定时；失败帧退避后
/// 的重试时间算进下一次醒来。
#[test]
#[cfg(target_os = "macos")]
fn tick_runs_the_window_timers() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    let t0 = Instant::now();

    // 滚动条：显示到期，tick 时重画一次。闪烁的定时先清掉，免得它也要帧。
    ws_mut(&mut h.app).scrollbar.scrolled(t0);
    ws_mut(&mut h.app).blink_wake_at = None;
    take_frames(&h.app);
    h.app.tick(t0 + Duration::from_secs(5));
    assert_eq!(take_frames(&h.app), [WIN], "the scrollbar hides");

    // 闪烁的字：看得见时定时，被遮挡时不定时。
    ws_mut(&mut h.app).text_blinking = true;
    h.app.tick(Instant::now());
    assert!(ws(&h.app).blink_wake_at.is_some());
    h.app.occlusion_changed(WIN, true);
    h.app.tick(Instant::now());
    assert_eq!(ws(&h.app).blink_wake_at, None, "occluded");
    h.app.occlusion_changed(WIN, false);
    ws_mut(&mut h.app).text_blinking = false;

    // 连续失败过了马上重试的次数，下一次按退避的时间定时。
    let now = Instant::now();
    let at = {
        let w = h.app.windows.view_mut(WIN).unwrap();
        while w.retry.failed(now) {}
        w.retry.at().unwrap()
    };
    let next = h.app.tick(now);
    assert!(next.is_some_and(|t| t <= at), "{next:?} {at:?}");
}

/// 拖选途中滚视口：滚轮、翻页，打字、输入法提交、粘贴滚回底部以后，内核先收到滚动，再收到
/// 一条 Update，端点落在指针所在的格子（指针没动，底下换成了别的行）。
#[test]
#[cfg(target_os = "macos")]
fn scrolling_mid_drag_moves_the_selection_head_to_the_pointer() {
    use crate::fake_core::Call;
    use sotty_core::{SelectOp, ViewportScroll};

    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    let mut h = offscreen_at(app, (800, 500), 1.0);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    // 视口在 scrollback 中间，滚轮往哪边都能滚。
    *fake.viewport.lock().unwrap() = sotty_core::Viewport {
        display_offset: 50,
        history: 100,
        top: 0,
    };
    h.app.render(WIN);
    let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
    let (x, y) = (f64::from(grid.x) + 20.0, f64::from(grid.y + grid.h / 2.0));
    h.app.pointer_moved(WIN, (x, y));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    h.app.pointer_moved(WIN, (x + 40.0, y));
    let head = match pointer_calls(&fake).last() {
        Some(Call::Select(SelectOp::Update { point })) => *point,
        other => panic!("{other:?}"),
    };
    let scroll_calls = |fake: &FakeTab| -> Vec<Call> {
        std::mem::take(&mut *fake.calls.lock().unwrap())
            .into_iter()
            .filter(|c| matches!(c, Call::Scroll(_) | Call::Select(_)))
            .collect()
    };
    scroll_calls(&fake);
    let update = Call::Select(SelectOp::Update { point: head });

    h.app
        .scroll_wheel(WIN, crate::mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 });
    let calls = scroll_calls(&fake);
    assert!(
        matches!(&calls[..], [Call::Scroll(ViewportScroll::Lines(_)), u] if *u == update),
        "{calls:?}"
    );

    h.app.perform(WIN, Action::ScrollPageUp);
    assert_eq!(
        scroll_calls(&fake),
        [Call::Scroll(ViewportScroll::Pages(1)), update.clone()]
    );

    let mut a = plain_key('a');
    a.event.text = Some("a".into());
    h.app.key(WIN, a);
    assert_eq!(
        scroll_calls(&fake),
        [Call::Scroll(ViewportScroll::Bottom), update.clone()]
    );

    // 输入法提交、粘贴（剪贴板里是 "old"）也滚回底部。
    h.app.commit_text(WIN, "x");
    assert_eq!(
        scroll_calls(&fake),
        [Call::Scroll(ViewportScroll::Bottom), update.clone()]
    );
    h.app.perform(WIN, Action::Paste);
    assert_eq!(
        scroll_calls(&fake),
        [Call::Scroll(ViewportScroll::Bottom), update]
    );

    // 松开以后再滚，选区不动。
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    h.app.perform(WIN, Action::ScrollPageUp);
    assert_eq!(
        scroll_calls(&fake),
        [Call::Scroll(ViewportScroll::Pages(1))]
    );
}

/// 只按下还没拖时滚视口，不发 Update：触控板的惯性滚动常在点击时还没停，不能把一次单击
/// 变成选区。
#[test]
#[cfg(target_os = "macos")]
fn scrolling_before_the_drag_starts_leaves_the_click_alone() {
    use crate::fake_core::Call;
    use sotty_core::SelectOp;

    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    let mut h = offscreen_at(app, (800, 500), 1.0);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    *fake.viewport.lock().unwrap() = sotty_core::Viewport {
        display_offset: 50,
        history: 100,
        top: 0,
    };
    h.app.render(WIN);
    let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
    let at = (f64::from(grid.x) + 20.0, f64::from(grid.y + grid.h / 2.0));
    h.app.pointer_moved(WIN, at);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    h.app
        .scroll_wheel(WIN, crate::mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 });
    h.app.perform(WIN, Action::ScrollPageUp);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    let calls = pointer_calls(&fake);
    assert!(
        matches!(calls[..], [Call::Select(SelectOp::Arm { .. })]),
        "{calls:?}"
    );
    assert!(
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .any(|c| matches!(c, Call::Scroll(sotty_core::ViewportScroll::Lines(_)))),
        "the wheel still scrolls"
    );
}

/// 选中即复制：拖选、双击、Shift 点击扩展、程序开着鼠标上报时按住 Shift 拖，松开时复制，内容
/// 和 ⌘C 一样；单击（不拖）、上报给程序的拖动、设置关着时都不碰剪贴板。拖的途中不复制。
#[test]
#[cfg(target_os = "macos")]
fn copy_on_select_copies_when_a_selection_is_released() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.selection.copy_on_select = true;
    let mut h = offscreen_at(app, (800, 500), 1.0);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    *fake.selection.lock().unwrap() = Some("picked".into());
    let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
    let (x, y) = (grid.x + 20.0, grid.y + grid.h / 2.0);
    let left = Some(sotty_core::MouseButton::Left);
    let writes = |clip: &Rc<std::cell::RefCell<FakeClipboard>>| clip.borrow().change_count;
    let drag = |app: &mut Session, mods: sotty_core::Modifiers| {
        app.set_modifiers(mods);
        app.pointer_moved(WIN, (f64::from(x), f64::from(y)));
        app.mouse_button(WIN, left, true, Some(1));
        app.pointer_moved(WIN, (f64::from(x + 80.0), f64::from(y)));
    };

    // 拖选：拖的途中不复制，松开时复制一次。
    drag(&mut h.app, sotty_core::Modifiers::empty());
    assert_eq!(writes(&clip), 0, "nothing is copied while dragging");
    // 拖的途中按一下中键：选区还没松开，不复制。
    let middle = Some(sotty_core::MouseButton::Middle);
    h.app.mouse_button(WIN, middle, true, None);
    h.app.mouse_button(WIN, middle, false, None);
    assert_eq!(writes(&clip), 0, "middle click mid-drag");
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(writes(&clip), 1);
    assert_eq!(clip.borrow().text.as_deref(), Some("picked"));

    // 单击不拖：没开始选区，不复制（假内核的选区文字还在，复制了就会数到）。
    clicks_at(&mut h.app, (x, y), Some(1));
    assert_eq!(writes(&clip), 1);

    // 双击、三击选词、选行：按下就开始了，松开时复制。
    h.app.set_modifiers(sotty_core::Modifiers::empty());
    for count in [2, 3] {
        clicks_at(&mut h.app, (x, y), Some(count));
        assert_eq!(writes(&clip), i64::from(count), "clicks={count}");
    }

    // Shift 点击扩展已有的选区（假内核有选区文字，就算有选区）。
    h.app.set_modifiers(sotty_core::Modifiers::SHIFT);
    clicks_at(&mut h.app, (x + 40.0, y), Some(1));
    assert_eq!(writes(&clip), 4);

    // 松开时没有选区（文字为空）：不碰剪贴板。
    *fake.selection.lock().unwrap() = None;
    drag(&mut h.app, sotty_core::Modifiers::empty());
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(writes(&clip), 4);
    *fake.selection.lock().unwrap() = Some("picked".into());

    // 程序开着鼠标上报：拖动归程序，不复制；按住 Shift 拖出来的选区照样复制。
    fake.modes.lock().unwrap().mouse = sotty_core::MouseTracking::Drag;
    drag(&mut h.app, sotty_core::Modifiers::empty());
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(writes(&clip), 4);
    drag(&mut h.app, sotty_core::Modifiers::SHIFT);
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(writes(&clip), 5);
    fake.modes.lock().unwrap().mouse = sotty_core::MouseTracking::Off;

    // 设置关着：⌘C 照常，松开不复制。
    h.app.config.selection.copy_on_select = false;
    drag(&mut h.app, sotty_core::Modifiers::empty());
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(writes(&clip), 5);
    h.app.perform(WIN, Action::Copy);
    assert_eq!(writes(&clip), 6);
}

/// 拖选途中滚轮滚在别的 pane 上：滚那个 pane，选区所在的焦点 pane 没动，选区也不跟。
#[test]
#[cfg(target_os = "macos")]
fn the_wheel_over_another_pane_mid_drag_leaves_the_selection() {
    use crate::fake_core::Call;
    let (mut h, left, right) = split_window();
    *left.viewport.lock().unwrap() = sotty_core::Viewport {
        display_offset: 50,
        history: 100,
        top: 0,
    };
    h.app.render(WIN);
    let layout = h.app.active_layout(WIN);
    let (l, r) = (
        layout.rect_of(left.pane).unwrap(),
        layout.rect_of(right.pane).unwrap(),
    );
    let to = |app: &mut Session, (x, y): (f32, f32)| {
        app.pointer_moved(WIN, (f64::from(x), f64::from(y)));
    };
    to(&mut h.app, center(r));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    to(&mut h.app, (r.x + r.w / 2.0 + 40.0, r.y + r.h / 2.0));
    to(&mut h.app, center(l));
    for fake in [&left, &right] {
        fake.calls.lock().unwrap().clear();
    }
    h.app
        .scroll_wheel(WIN, crate::mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 });
    let calls = left.calls.lock().unwrap().clone();
    assert!(
        matches!(
            calls[..],
            [Call::Scroll(sotty_core::ViewportScroll::Lines(_))]
        ),
        "{calls:?}"
    );
    assert_eq!(pointer_calls(&right), []);
}

/// 拖选途中粘贴进别的 pane（确认过的粘贴回到发起的 pane、后台读完的图片）：滚回底部的是
/// 那个 pane，焦点 pane 的选区不跟。
#[test]
#[cfg(target_os = "macos")]
fn a_paste_into_another_pane_mid_drag_leaves_the_selection() {
    use crate::fake_core::Call;
    let (mut h, left, right) = split_window();
    let r = h.app.active_layout(WIN).rect_of(right.pane).unwrap();
    h.app.pointer_moved(
        WIN,
        (f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0)),
    );
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    h.app.pointer_moved(
        WIN,
        (
            f64::from(r.x + r.w / 2.0 + 40.0),
            f64::from(r.y + r.h / 2.0),
        ),
    );
    assert!(ws(&h.app).mouse.selecting());
    right.calls.lock().unwrap().clear();
    h.app.send_paste(left.pane, "x");
    assert_eq!(left.pasted(), ["x"]);
    assert!(
        left.calls
            .lock()
            .unwrap()
            .contains(&Call::Scroll(sotty_core::ViewportScroll::Bottom))
    );
    assert_eq!(pointer_calls(&right), []);
}

/// 拖选区从哪个 pane 开始就留在哪个 pane：拖到别的 pane 上，端点贴在它的边上。
#[test]
#[cfg(target_os = "macos")]
fn a_drag_selection_stays_in_its_pane() {
    use crate::fake_core::Call;
    use sotty_core::SelectOp;
    let (mut h, left, right) = split_window();
    let layout = h.app.active_layout(WIN);
    let (l, r) = (
        layout.rect_of(left.pane).unwrap(),
        layout.rect_of(right.pane).unwrap(),
    );
    let to = |app: &mut Session, (x, y): (f32, f32)| {
        app.pointer_moved(WIN, (f64::from(x), f64::from(y)));
    };
    to(&mut h.app, (r.x + r.w / 2.0, r.y + r.h / 2.0));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    to(&mut h.app, center(l));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    let updates: Vec<_> = pointer_calls(&right)
        .into_iter()
        .filter_map(|c| match c {
            Call::Select(SelectOp::Update { point }) => Some(point),
            _ => None,
        })
        .collect();
    assert!(!updates.is_empty(), "{:?}", pointer_calls(&right));
    assert!(updates.iter().all(|p| p.col == 0), "{updates:?}");
    assert_eq!(pointer_calls(&left), []);
    assert_eq!(h.app.panes.focused_id(left.tab), Some(right.pane));
}

/// 分屏时的选中即复制：在没焦点的 pane 上拖，那一下只切焦点（不开始选区），不复制；焦点过去
/// 以后再拖，复制的是这个 pane 的选区。从焦点 pane 拖到别的 pane 上，复制的仍是起点那个。
#[test]
#[cfg(target_os = "macos")]
fn copy_on_select_in_splits_copies_the_pane_the_drag_started_in() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.selection.copy_on_select = true;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
    *left.selection.lock().unwrap() = Some("left text".into());
    *right.selection.lock().unwrap() = Some("right text".into());
    let layout = h.app.active_layout(WIN);
    let (l, r) = (
        layout.rect_of(left.pane).unwrap(),
        layout.rect_of(right.pane).unwrap(),
    );
    let button = Some(sotty_core::MouseButton::Left);
    let drag = |app: &mut Session, from: (f32, f32), to: (f32, f32)| {
        app.pointer_moved(WIN, (f64::from(from.0), f64::from(from.1)));
        app.mouse_button(WIN, button, true, None);
        app.pointer_moved(WIN, (f64::from(to.0), f64::from(to.1)));
        app.mouse_button(WIN, button, false, None);
    };
    let (lx, ly) = (l.x + 10.0, l.y + l.h / 2.0);

    drag(&mut h.app, (lx, ly), (lx + 60.0, ly));
    assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
    assert_eq!(clip.borrow().change_count, 0, "focus click");

    drag(&mut h.app, (lx, ly), (lx + 60.0, ly));
    assert_eq!(clip.borrow().change_count, 1);
    assert_eq!(clip.borrow().text.as_deref(), Some("left text"));

    // 从左边（现在的焦点）拖到右边 pane 上：选区留在左边，复制左边的。
    drag(&mut h.app, (lx, ly), (r.x + r.w / 2.0, ly));
    assert_eq!(clip.borrow().change_count, 2);
    assert_eq!(clip.borrow().text.as_deref(), Some("left text"));
    assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
}

/// 拖分隔线：指针在线上时是左右箭头，拖过去两边的 pane 跟着改尺寸，焦点不变。双击等分。
#[test]
#[cfg(target_os = "macos")]
fn dragging_and_double_clicking_the_divider() {
    let (mut h, left, right) = split_window();
    let layout = h.app.active_layout(WIN);
    let divider = layout.dividers[0];
    let before = layout.rect_of(left.pane).unwrap().w;
    let at = center(divider.rect);
    drain(&mut h.app, |_| {});
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    let mut cursors = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(WIN, WindowEffect::SetCursor(shape)) = effect {
            cursors.push(shape);
        }
    });
    assert_eq!(cursors, [CursorShape::ColResize]);
    // 拖的这一下和后面的双击分开算
    h.app.set_double_click_interval(Duration::ZERO);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    h.app
        .pointer_moved(WIN, (f64::from(at.0 + 100.0), f64::from(at.1)));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    let layout = h.app.active_layout(WIN);
    let after = layout.rect_of(left.pane).unwrap().w;
    assert!((after - before - 100.0).abs() <= 1.0, "{before} -> {after}");
    assert_eq!(h.app.panes.focused_id(left.tab), Some(right.pane));
    h.app.render(WIN);
    let cols = |fake: &FakeTab| {
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|c| match c {
                crate::fake_core::Call::Resize(size) => Some(size.cols),
                _ => None,
            })
            .unwrap()
    };
    assert!(
        cols(&left) > cols(&right),
        "{} {}",
        cols(&left),
        cols(&right)
    );
    assert_eq!(pointer_calls(&left), []);
    assert_eq!(pointer_calls(&right), []);

    h.app.set_double_click_interval(Duration::from_secs(60));
    let at = center(layout.dividers[0].rect);
    click_at(&mut h.app, at);
    click_at(&mut h.app, at);
    let layout = h.app.active_layout(WIN);
    let (l, r) = (
        layout.rect_of(left.pane).unwrap().w,
        layout.rect_of(right.pane).unwrap().w,
    );
    assert!((l - r).abs() <= 1.0, "{l} {r}");
}

/// 滚轮给指针下的 pane，不一定是焦点 pane。
#[test]
#[cfg(target_os = "macos")]
fn the_wheel_goes_to_the_pane_under_the_pointer() {
    use crate::fake_core::Call;
    let (mut h, left, right) = split_window();
    for fake in [&left, &right] {
        fake.modes.lock().unwrap().mouse = sotty_core::MouseTracking::Click;
    }
    let at = center(h.app.active_layout(WIN).rect_of(left.pane).unwrap());
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    h.app
        .scroll_wheel(WIN, crate::mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 });
    assert!(
        matches!(pointer_calls(&left)[..], [Call::Mouse(_)]),
        "{:?}",
        pointer_calls(&left)
    );
    assert_eq!(pointer_calls(&right), []);
    assert_eq!(h.app.panes.focused_id(left.tab), Some(right.pane));
}

/// 没按键时的移动只报给指针下的焦点 pane：指针移到别的 pane 上，焦点 pane 不会收到贴在
/// 边上的格子。
#[test]
#[cfg(target_os = "macos")]
fn motion_reports_stay_with_the_pane_under_the_pointer() {
    let (mut h, left, right) = split_window();
    right.modes.lock().unwrap().mouse = sotty_core::MouseTracking::Motion;
    let layout = h.app.active_layout(WIN);
    let (l, r) = (
        layout.rect_of(left.pane).unwrap(),
        layout.rect_of(right.pane).unwrap(),
    );
    let at = center(r);
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    let reported = pointer_calls(&right).len();
    assert_eq!(reported, 1, "{:?}", pointer_calls(&right));
    let at = center(l);
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    assert_eq!(pointer_calls(&right).len(), reported);
    assert_eq!(pointer_calls(&left), []);
}

/// 按着键时网格变小了，然后手势被打断（失焦）：补发的 Release 报在现在的网格里，不报出
/// 网格以外的格子。
#[test]
#[cfg(target_os = "macos")]
fn a_release_after_the_grid_shrank_stays_on_the_grid() {
    use crate::fake_core::Call;
    use sotty_core::MouseButton::Left;
    let clip = clipboard_with(|_| {});
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    fake.modes.lock().unwrap().mouse = sotty_core::MouseTracking::Click;
    let g = h.app.pane_geom(WIN, fake.pane).unwrap();
    let corner = (
        f64::from(g.origin.0) + f64::from(g.grid.cols) * f64::from(g.cell.0) - 1.0,
        f64::from(g.origin.1) + f64::from(g.grid.rows) * f64::from(g.cell.1) - 1.0,
    );
    h.app.pointer_moved(WIN, corner);
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.resized(WIN, (400, 250));
    let size = h.app.panes.get(fake.pane).unwrap().size();
    assert!(
        size.rows < g.grid.rows && size.cols < g.grid.cols,
        "{size:?}"
    );
    h.app.focus_changed(WIN, false);
    let released: Vec<_> = pointer_calls(&fake)
        .into_iter()
        .filter_map(|c| match c {
            Call::Mouse(e) if e.kind == sotty_core::MouseEventKind::Release(Left) => Some(e.point),
            _ => None,
        })
        .collect();
    assert_eq!(
        released,
        [ViewPoint {
            row: size.rows - 1,
            col: size.cols - 1
        }]
    );
}

/// 只切焦点的那一下要是没等到松开（mouseUp 被系统吃掉），下一次点击照常：按下和松开都交给
/// 程序。中间窗口失焦一次也一样。
#[test]
#[cfg(target_os = "macos")]
fn a_lost_release_after_a_focus_click_does_not_eat_the_next_one() {
    use crate::fake_core::Call;
    use sotty_core::{MouseButton::Left, MouseEventKind};
    let (mut h, left, _right) = split_window();
    left.modes.lock().unwrap().mouse = sotty_core::MouseTracking::Click;
    let kinds = |fake: &FakeTab| {
        pointer_calls(fake)
            .into_iter()
            .filter_map(|c| match c {
                Call::Mouse(event) => Some(event.kind),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let at = center(h.app.active_layout(WIN).rect_of(left.pane).unwrap());
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    h.app.mouse_button(WIN, Some(Left), true, None);
    assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.mouse_button(WIN, Some(Left), false, None);
    assert_eq!(
        kinds(&left),
        [MouseEventKind::Press(Left), MouseEventKind::Release(Left)]
    );

    h.app.perform(WIN, Action::NextPane);
    assert_ne!(h.app.panes.focused_id(left.tab), Some(left.pane));
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.focus_changed(WIN, false);
    h.app.focus_changed(WIN, true);
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.mouse_button(WIN, Some(Left), false, None);
    assert_eq!(kinds(&left).len(), 4, "{:?}", kinds(&left));
}

/// `pane` 的网格离留白多出的余量（物理像素）：现在的，和居中时会是多少。指针换算用的原点和
/// 渲染器画的一致。
#[cfg(target_os = "macos")]
fn grid_spare(app: &Session, pane: PaneId) -> ((u32, u32), (u32, u32)) {
    let w = app.windows.view(WIN).unwrap();
    let s = w.scale as f32;
    let rect = app.active_layout(WIN).rect_of(pane).unwrap();
    let pad = (sotty_render::DEFAULT_PADDING * s).round() as u32;
    let corner = (
        (rect.x * s).round() as u32 + pad,
        (rect.y * s).round() as u32 + pad,
    );
    let at = app.pane_geom(WIN, pane).unwrap().origin;
    let view = &app.panes.get(pane).unwrap().view;
    assert_eq!(at, w.renderer.grid_origin_for(rect, view));
    let centered = w
        .renderer
        .grid_origin_for(rect, &sotty_render::PaneView::default());
    (
        (at.0 - corner.0, at.1 - corner.1),
        (centered.0 - corner.0, centered.1 - corner.1),
    )
}

/// 网格放下整行整列以后剩下的空白（物理像素），`[x, y]`。
#[cfg(target_os = "macos")]
fn grid_room(app: &Session, pane: PaneId) -> [u32; 2] {
    let w = app.windows.view(WIN).unwrap();
    let s = w.scale as f32;
    let rect = app.active_layout(WIN).rect_of(pane).unwrap();
    let pad = (sotty_render::DEFAULT_PADDING * s).round() as u32;
    let g = w.renderer.grid_size_for(rect);
    let m = w.renderer.cell_metrics();
    [
        (rect.w * s).round() as u32 - 2 * pad - u32::from(g.cols) * u32::from(m.cell_w),
        (rect.h * s).round() as u32 - 2 * pad - u32::from(g.rows) * u32::from(m.cell_h),
    ]
}

/// 拖窗口边缘期间网格两个方向都停在开始拖时的位置（按住还没动时不跳），尺寸变了空白落在右边和
/// 底边；松手重新居中并要一帧。拖动开始和每次改尺寸都定一个 RESIZE_SYNC 之后的唤醒；到点还在拖
/// 就接着定，松手以后不再定。不是拖动的改尺寸照旧居中，也不定时。
#[test]
#[cfg(target_os = "macos")]
fn the_grid_holds_still_while_the_window_edge_is_dragged() {
    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    let mut h = offscreen_at(app, (2000, 1200), 2.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let check = |app: &Session| app.windows.view(WIN).unwrap().live_resize_check;
    let wanted = |app: &Session| {
        let mut v = Vec::new();
        app.take_frames_wanted(&mut v);
        !v.is_empty()
    };
    h.app.render(WIN);
    let (before, centered) = grid_spare(&h.app, tab.pane);
    assert_eq!(before, centered);
    assert_ne!(before, (0, 0), "this size leaves spare room");

    h.app.set_live_resize(WIN, true);
    assert_eq!(grid_spare(&h.app, tab.pane).0, before, "no jump on press");
    // 按住了还没动：也要回来看，不然一直不动就松手时 winit 读不到结束。
    let held = check(&h.app).expect("comes back before any resize");
    assert!(h.app.timers().is_some_and(|t| t <= held));
    // 宽高各多 2 px，放不下新的一行一列：空白都落在右边和底边。
    h.app.resized(WIN, (2002, 1202));
    h.app.render(WIN);
    let (now, centered) = grid_spare(&h.app, tab.pane);
    assert_eq!(now, before, "held while dragging");
    assert_ne!(centered, before, "the premise: centering would move it");
    let at = check(&h.app).expect("comes back to see if the drag ended");
    assert!(h.app.timers().is_some_and(|t| t <= at));
    // 停在那里不动：到点还在拖，接着定时。
    h.app.tick(at);
    assert!(check(&h.app).is_some_and(|t| t > at));
    wanted(&h.app);

    h.app.set_live_resize(WIN, false);
    let (now, centered) = grid_spare(&h.app, tab.pane);
    assert_eq!(now, centered, "centered again");
    assert!(wanted(&h.app), "redraws at the new place");
    assert_eq!(check(&h.app), None);
    h.app.set_live_resize(WIN, false);
    assert!(!wanted(&h.app), "nothing changed");

    // 不是拖动的改尺寸（全屏、缩放按钮）：居中，不定时。
    h.app.resized(WIN, (2030, 1222));
    h.app.render(WIN);
    let (now, centered) = grid_spare(&h.app, tab.pane);
    assert_eq!(now, centered);
    assert_eq!(check(&h.app), None);
}

/// 停住的方向拖到放不下：余量夹到剩下的空白以内，网格不超出 pane 的留白；空出来了回到开始拖时
/// 的位置。
#[test]
#[cfg(target_os = "macos")]
fn a_held_grid_is_clamped_when_it_no_longer_fits() {
    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    let mut h = offscreen_at(app, (2000, 1200), 2.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let (before, _) = grid_spare(&h.app, tab.pane);
    assert!(before.0 > 0, "the premise: spare room on the left");
    h.app.set_live_resize(WIN, true);
    let mut width = 2000;
    while grid_room(&h.app, tab.pane)[0] >= before.0 {
        width -= 1;
        h.app.resized(WIN, (width, 1200));
    }
    h.app.render(WIN);
    let room = grid_room(&h.app, tab.pane)[0];
    assert_eq!(grid_spare(&h.app, tab.pane).0.0, room, "clamped");
    h.app.resized(WIN, (2000, 1200));
    h.app.render(WIN);
    assert_eq!(grid_spare(&h.app, tab.pane).0, before, "back in place");
    h.app.set_live_resize(WIN, false);
}

/// 按着往右（`axis` 是 1 时往下）一 pt 一 pt 地拖，每一步那个方向都留在按下时的位置（放不下时
/// 夹住），直到居中会让它挪开的那一步。
#[cfg(target_os = "macos")]
fn drag_until_centering_moves(
    h: &mut Offscreen,
    pane: PaneId,
    at: (f32, f32),
    before: (u32, u32),
    axis: usize,
) {
    let pick = |p: (u32, u32)| [p.0, p.1][axis];
    for d in 1..=40 {
        let d = d as f32;
        let to = if axis == 0 {
            (at.0 + d, at.1)
        } else {
            (at.0, at.1 + d)
        };
        h.app.pointer_moved(WIN, (f64::from(to.0), f64::from(to.1)));
        h.app.render(WIN);
        let (now, centered) = grid_spare(&h.app, pane);
        let room = grid_room(&h.app, pane)[axis];
        assert_eq!(pick(now), pick(before).min(room), "+{d} on {axis}");
        if pick(centered) != pick(now) {
            return;
        }
    }
    panic!("centering never moved the grid");
}

/// 拖分屏的分隔线、侧栏的分隔条期间只停尺寸在变的那个方向：按下还没动时不跳；拖左右分屏的竖线、
/// 侧栏时水平方向留在按下时的位置，垂直方向照常居中（拖着时窗口变高了也居中）；上下分屏的横线
/// 反过来。松手（或者被失焦
/// 打断）以后下一轮 tick 重新居中，要一帧。
#[test]
#[cfg(target_os = "macos")]
fn the_grid_holds_the_dragged_axis_while_a_divider_is_dragged() {
    use sotty_core::MouseButton::Left;
    let wanted = |app: &Session| {
        let mut v = Vec::new();
        app.take_frames_wanted(&mut v);
        !v.is_empty()
    };

    let (mut h, left, _right) = split_window();
    h.app.render(WIN);
    let divider = h.app.active_layout(WIN).dividers[0];
    let at = center(divider.rect);
    let (before, _) = grid_spare(&h.app, left.pane);
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.render(WIN);
    assert!(ws(&h.app).split_drag.is_some());
    assert_eq!(grid_spare(&h.app, left.pane).0, before, "no jump on press");
    drag_until_centering_moves(&mut h, left.pane, at, before, 0);
    let (now, centered) = grid_spare(&h.app, left.pane);
    assert_eq!(now.1, centered.1, "the other axis stays centered");
    h.app.mouse_button(WIN, Some(Left), false, None);
    wanted(&h.app);
    h.app.tick(Instant::now());
    let (now, centered) = grid_spare(&h.app, left.pane);
    assert_eq!(now, centered);
    assert!(wanted(&h.app), "redraws centered");

    // 上下分屏的横线：反过来，停垂直方向。
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let top = open_fake_tab(&mut h.app, "exec sleep 30", None);
    split_fake_to(&mut h.app, top.tab, "exec sleep 30", SplitDir::Down);
    h.app.render(WIN);
    let divider = h.app.active_layout(WIN).dividers[0];
    let at = center(divider.rect);
    let (before, _) = grid_spare(&h.app, top.pane);
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    h.app.mouse_button(WIN, Some(Left), true, None);
    drag_until_centering_moves(&mut h, top.pane, at, before, 1);
    let (now, centered) = grid_spare(&h.app, top.pane);
    assert_eq!(now.0, centered.0, "the other axis stays centered");
    h.app.mouse_button(WIN, Some(Left), false, None);

    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let (before, _) = grid_spare(&h.app, tab.pane);
    let g = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).grip
    };
    let at = (f64::from(g.x + g.w / 2.0), f64::from(g.y + g.h / 2.0));
    h.app.pointer_moved(WIN, at);
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.render(WIN);
    assert!(ws(&h.app).sidebar_drag.is_some());
    assert_eq!(grid_spare(&h.app, tab.pane).0, before, "no jump on press");
    let at = (at.0 as f32, at.1 as f32);
    drag_until_centering_moves(&mut h, tab.pane, at, before, 0);
    assert_eq!(
        grid_spare(&h.app, tab.pane).0.1,
        before.1,
        "the height did not change"
    );
    // 拖着的时候窗口变高（不是拖窗口边缘）：垂直方向照常居中。
    h.app.resized(WIN, (1000, 609));
    h.app.render(WIN);
    let (now, centered) = grid_spare(&h.app, tab.pane);
    assert_ne!(
        centered.1, before.1,
        "the premise: the vertical spare moved"
    );
    assert_eq!(now.1, centered.1);
    // 拖到一半失焦：拖动结束，同样回到居中。
    h.app.focus_changed(WIN, false);
    assert!(ws(&h.app).sidebar_drag.is_none());
    wanted(&h.app);
    h.app.tick(Instant::now());
    let (now, centered) = grid_spare(&h.app, tab.pane);
    assert_eq!(now, centered);
    assert!(wanted(&h.app), "redraws centered");
}

/// 按下前窗口普通地改过尺寸（不是拖动）：没停住的方向每帧都记下新的余量，按下侧栏分隔条时
/// 沿用的是上一帧的，网格不跳。
#[test]
#[cfg(target_os = "macos")]
fn a_press_after_a_plain_resize_does_not_jump() {
    use sotty_core::MouseButton::Left;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let (first, _) = grid_spare(&h.app, tab.pane);
    h.app.resized(WIN, (1007, 605));
    h.app.render(WIN);
    let (before, _) = grid_spare(&h.app, tab.pane);
    assert_ne!(first.0, before.0, "the premise: the plain resize moved x");
    let g = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).grip
    };
    let at = (f64::from(g.x + g.w / 2.0), f64::from(g.y + g.h / 2.0));
    h.app.pointer_moved(WIN, at);
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.render(WIN);
    assert!(ws(&h.app).sidebar_drag.is_some());
    assert_eq!(grid_spare(&h.app, tab.pane).0, before, "no jump on press");
}

/// scale 2、tab 在左边的侧栏里：网格不从窗口左上角开始，物理像素和逻辑 pt 要换算对。
#[test]
#[cfg(target_os = "macos")]
fn split_hit_tests_at_scale_two_beside_a_sidebar() {
    use crate::fake_core::Call;
    use sotty_core::{MouseButton::Left, SelectOp};
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (2000, 1200), 2.0);
    let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let _right = split_fake(&mut h.app, left.tab, "exec sleep 30");
    let px = |(x, y): (f32, f32)| (f64::from(x) * 2.0, f64::from(y) * 2.0);
    let layout = h.app.active_layout(WIN);
    let l = layout.rect_of(left.pane).unwrap();
    assert!(l.x > 0.0, "the sidebar pushes the grid right: {l:?}");
    // 指针换算格子用的原点就是渲染器画网格的原点：余量在 pane 里居中，不是左上角加留白
    let renderer = &h.app.windows.view(WIN).unwrap().renderer;
    let origin = h.app.pane_geom(WIN, left.pane).unwrap().origin;
    let view = &h.app.panes.get(left.pane).unwrap().view;
    assert_eq!(origin, renderer.grid_origin_for(l, view));
    let pad = (sotty_render::DEFAULT_PADDING * 2.0).round();
    let corner = ((l.x * 2.0).round() + pad, (l.y * 2.0).round() + pad);
    assert_ne!(
        origin,
        (corner.0 as u32, corner.1 as u32),
        "this size leaves spare room"
    );

    drain(&mut h.app, |_| {});
    h.app
        .pointer_moved(WIN, px(center(layout.dividers[0].rect)));
    let mut cursors = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(WIN, WindowEffect::SetCursor(shape)) = effect {
            cursors.push(shape);
        }
    });
    assert_eq!(cursors, [CursorShape::ColResize]);

    h.app.pointer_moved(WIN, px(center(l)));
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.mouse_button(WIN, Some(Left), false, None);
    assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));

    // 第 1 行第 2 列按下，拖到第 5 列
    let renderer = &h.app.windows.view(WIN).unwrap().renderer;
    let m = renderer.cell_metrics();
    let view = &h.app.panes.get(left.pane).unwrap().view;
    let (x0, y0) = renderer.grid_origin_for(l, view);
    let x0 = f64::from(x0);
    let y = f64::from(y0) + f64::from(m.cell_h) * 1.5;
    let col = |c: f64| x0 + f64::from(m.cell_w) * (c + 0.5);
    h.app.pointer_moved(WIN, (col(2.0), y));
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.pointer_moved(WIN, (col(5.0), y));
    h.app.mouse_button(WIN, Some(Left), false, None);
    let points: Vec<_> = pointer_calls(&left)
        .into_iter()
        .filter_map(|c| match c {
            Call::Select(SelectOp::Arm { point, .. } | SelectOp::Update { point }) => {
                Some((point.row, point.col))
            }
            _ => None,
        })
        .collect();
    assert_eq!(points, [(1, 2), (1, 5)]);
}

/// 和 Finder 一样，点了别处、执行命令、切 tab、窗口失焦、标题挪了位置都提交；每次编辑只发
/// 一次提交。Esc（取消）不改名；清空后提交恢复程序设的标题。
#[test]
#[cfg(target_os = "macos")]
fn renaming_ends_like_finder() {
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let back = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let front = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let ends = |app: &mut Session| {
        edits(app)
            .into_iter()
            .filter(|e| matches!(e, Edit::End(..)))
            .collect::<Vec<_>>()
    };
    let title = |app: &Session, p: PaneId| app.panes.get(p).unwrap().title.clone();

    // 点了网格
    let id = begin(&mut h.app, front.tab);
    let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
    click_at(&mut h.app, (grid.x + 100.0, grid.y + 100.0));
    assert_eq!(ends(&mut h.app), [Edit::End(id, true)]);
    // 结果回来之前再点一下：已经在提交了，不再发。
    click_at(&mut h.app, (grid.x + 100.0, grid.y + 100.0));
    assert_eq!(ends(&mut h.app), []);
    h.app.main_message(MainMsg::InlineEditEnded {
        id,
        text: Some("one".into()),
    });
    assert_eq!(title(&h.app, front.pane), "one");

    // 执行命令（菜单、快捷键）
    let id = begin(&mut h.app, front.tab);
    h.app.perform(WIN, Action::ResetFontSize);
    assert_eq!(ends(&mut h.app), [Edit::End(id, true)]);
    // Esc：取消，不改名
    h.app
        .main_message(MainMsg::InlineEditEnded { id, text: None });
    assert_eq!(title(&h.app, front.pane), "one");

    // 窗口失焦
    let id = begin(&mut h.app, front.tab);
    h.app.focus_changed(WIN, false);
    assert_eq!(ends(&mut h.app), [Edit::End(id, true)]);
    h.app.focus_changed(WIN, true);
    // 清空后提交：恢复程序设的标题
    h.app.main_message(MainMsg::InlineEditEnded {
        id,
        text: Some(String::new()),
    });
    assert_ne!(title(&h.app, front.pane), "one");

    // 切 tab（这里改的是后面那个 tab，切走的是活动 tab：只要切换就提交）
    let id = begin(&mut h.app, back.tab);
    let previous = ws(&h.app).tabs.active();
    ws_mut(&mut h.app).tabs.select_index(0);
    h.app.tab_switched(WIN, previous);
    assert_eq!(ends(&mut h.app), [Edit::End(id, true)]);
    h.app
        .main_message(MainMsg::InlineEditEnded { id, text: None });

    // 标题挪了位置（窗口变窄，tab 跟着变窄）：画下一帧时提交
    let id = begin(&mut h.app, front.tab);
    h.app.render(WIN);
    assert_eq!(ends(&mut h.app), [], "nothing moved yet");
    h.app.resized(WIN, (400, 600));
    h.app.tick(Instant::now());
    h.app.render(WIN);
    assert_eq!(ends(&mut h.app), [Edit::End(id, true)]);
    h.app
        .main_message(MainMsg::InlineEditEnded { id, text: None });
}

/// 端到端（真 sotty-vt、真 PTY）：Claude Code 风格的标题，先 `Claude Code`，过一会儿换成
/// 会话主题，主题那一条是单独的一块输出，之后不再有输出。tab 上显示的要是主题。标题字符串
/// 是照 Claude Code 的格式造的（✳ 前缀、主题、" | 用户名"），不是录制里的原样；"OSC 0 以
/// BEL 结尾、前后不在同步更新块里、之后没有输出"是看录制 claude-2.sottyrec（2.1.304）时的
/// 观察，【待验证】没有逐字节核对。
#[test]
#[cfg(target_os = "macos")]
fn an_agent_title_set_after_the_last_output_reaches_the_tab() {
    let clip = clipboard();
    let (tx, wakes) = mpsc::channel();
    let mut h = offscreen(session(&clip, Arc::new(ChanWake(tx))));
    let script = r"printf '\033]0;Claude Code\007'; sleep 0.2; printf 'hi\r\n'; sleep 0.2; printf '\033]0;\342\234\263 Respond to greeting | henrylo\007'; exec sleep 30";
    let tab = open_vt_tab(&mut h.app, script);
    let want = "Respond to greeting | henrylo";
    let label = |app: &Session| {
        let model = app.tab_bar_model(ws(app));
        let i = ws(app).tabs.iter().position(|id| id == tab).unwrap();
        model.tabs[i].title.clone()
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    while label(&h.app) != want {
        let left = deadline.saturating_duration_since(Instant::now());
        if wakes.recv_timeout(left).is_err() {
            panic!("the tab stayed at {:?}, saw {seen:?}", label(&h.app));
        }
        h.app.process_main_queue();
        let now = label(&h.app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
    }
}

/// Claude Code 工作时的标题：字形 ◐/◑ 交替，空闲时换回 ✳，OSC 0 有时夹在 DEC 2026 同步输出
/// 里，前后穿插着普通输出（字节序列来自静态阅读 2.1.308 的打包 JS）。tab 和窗口标题都只显示
/// 去掉字形以后的标题，字形一换不再重设窗口标题。
#[test]
#[cfg(target_os = "macos")]
fn a_busy_agent_title_inside_synchronized_output_reaches_the_tab() {
    let clip = clipboard();
    let (tx, wakes) = mpsc::channel();
    let mut h = offscreen(session(&clip, Arc::new(ChanWake(tx))));
    let script = concat!(
        r"printf '\033]0;\342\234\263 Claude Code\007'; sleep 0.2; ",
        r"printf '\033[?2026h\033[2K\r> fix the tab title\033[?2026l'; sleep 0.2; ",
        r"printf '\033[?2026h\033]0;\342\227\220 Sotty tab title\007\r\nworking\033[?2026l'; sleep 0.2; ",
        r"printf '\033]0;\342\227\221 Sotty tab title\007'; sleep 0.2; ",
        r"printf 'done\r\n\033]0;\342\234\263 Sotty tab title\007'; exec sleep 30",
    );
    let tab = open_vt_tab(&mut h.app, script);
    let want = "Sotty tab title";
    let label = |app: &Session| {
        let model = app.tab_bar_model(ws(app));
        let i = ws(app).tabs.iter().position(|id| id == tab).unwrap();
        model.tabs[i].title.clone()
    };
    let raw = |app: &Session| {
        app.panes
            .focused(tab)
            .map(|p| p.core().lock().title().to_owned())
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut windows = Vec::new();
    // 内核收到最后的 ✳ 以后再处理一轮，它带来的事件才都处理过。
    loop {
        let last = raw(&h.app).as_deref() == Some("\u{2733} Sotty tab title");
        h.app.process_main_queue();
        drain(&mut h.app, |effect| {
            if let Effect::Window(WIN, WindowEffect::SetTitle(t)) = effect {
                windows.push(t);
            }
        });
        if last {
            break;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if wakes.recv_timeout(left).is_err() {
            panic!("the core title stayed at {:?}", raw(&h.app));
        }
    }
    assert_eq!(label(&h.app), want);
    assert_eq!(windows, ["Claude Code", want]);
}

/// 开一个 tab 并切过去，内核是真的 sotty-vt，子进程是 `/bin/sh -c script`（不读用户的 rc、
/// 不写 shell 历史）。
#[cfg(unix)]
pub(super) fn open_vt_tab(app: &mut Session, script: &str) -> TabId {
    if app.windows.get(WIN).is_none() {
        app.headless_window(WIN);
    }
    let tab = app.tab_ids.alloc();
    ws_mut(app).tabs.open(tab);
    let grid = GridSize {
        cols: 80,
        rows: 24,
        cell_width_px: 8,
        cell_height_px: 16,
    };
    let config = crate::setup::term_config(
        grid,
        Default::default(),
        sotty_render::theme::Theme::dark().palette(),
        env!("CARGO_PKG_VERSION"),
    );
    let gate = WakeupGate::default();
    let pane_id = app.panes.alloc();
    let listener = ProxyListener {
        pane: pane_id,
        main_tx: app.main_tx.clone(),
        gate: gate.clone(),
    };
    let options = SpawnOptions {
        shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
        ptys: app.ptys.clone(),
        ..Default::default()
    };
    let core = Box::new(sotty_vt::Terminal::new(config));
    let pane = Pane::spawn(core, grid, options, gate, listener).unwrap();
    app.panes.add_tab(tab, pane_id, pane);
    tab
}

/// 程序把同样的标题又发了一遍（shell 每次出提示符都发）：窗口标题不重设。变了照常设。
#[test]
#[cfg(target_os = "macos")]
fn a_repeated_program_title_does_not_reset_the_window_title() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let set_title = |app: &mut Session, t: &str| {
        app.main_message(MainMsg::CoreEvents(
            tab.pane,
            vec![TermEvent::Title(t.into())],
        ));
        let mut titles = Vec::new();
        drain(app, |effect| {
            if let Effect::Window(WIN, WindowEffect::SetTitle(t)) = effect {
                titles.push(t);
            }
        });
        titles
    };
    assert_eq!(set_title(&mut h.app, "vim"), ["vim"]);
    assert_eq!(set_title(&mut h.app, "vim"), Vec::<String>::new());
    assert_eq!(set_title(&mut h.app, "top"), ["top"]);
}

/// 标题出栈回到"程序没设过"（sotty-vt 推一个空标题，见 `title_pop_returns_to_never_set`）：
/// tab 退回后备的名字，不是空标题，也不留着出栈前的标题。
#[test]
#[cfg(target_os = "macos")]
fn a_title_popped_back_to_unset_falls_back() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let fallback = h.app.panes.get(tab.pane).unwrap().title.clone();
    assert!(!fallback.is_empty());
    for t in ["nvim", ""] {
        h.app.main_message(MainMsg::CoreEvents(
            tab.pane,
            vec![TermEvent::Title(t.into())],
        ));
    }
    let title = &h.app.panes.get(tab.pane).unwrap().title;
    assert!(!title.is_empty());
    assert_ne!(title, "nvim");
}

/// 编辑期间程序改了标题（OSC 2）：标题位置不变，不打断编辑；原样提交预填的标题不算起名字，
/// 之后显示程序的新标题。
#[test]
#[cfg(target_os = "macos")]
fn renaming_keeps_the_program_title_when_unchanged() {
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let set_title = |app: &mut Session, t: &str| {
        app.main_message(MainMsg::CoreEvents(
            tab.pane,
            vec![TermEvent::Title(t.into())],
        ));
    };
    set_title(&mut h.app, "vim");
    h.app.render(WIN);
    let id = begin(&mut h.app, tab.tab);
    set_title(&mut h.app, "bash");
    h.app.render(WIN);
    assert_eq!(edits(&mut h.app), [], "a new title does not end the edit");
    h.app.main_message(MainMsg::InlineEditEnded {
        id,
        text: Some("vim".into()),
    });
    let pane = h.app.panes.get(tab.pane).unwrap();
    assert_eq!(pane.custom_title(), None);
    assert_eq!(pane.title, "bash");
    // 程序之后再改，照样跟着变。
    set_title(&mut h.app, "top");
    assert_eq!(h.app.panes.get(tab.pane).unwrap().title, "top");
}

/// 被改名的 tab 关掉了：输入框丢掉、不回报；万一结果已经在路上，编号对不上，不算。改另一个
/// tab 时先提交这一个，它的结果晚到也照样生效。
#[test]
#[cfg(target_os = "macos")]
fn renaming_results_are_claimed_by_id() {
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);

    // 先改 a，再改 b：a 先提交，结果晚到
    let first = begin(&mut h.app, a.tab);
    h.app.begin_rename(b.tab);
    let second = match edits(&mut h.app).as_slice() {
        [Edit::End(id, true), Edit::Begin(next, ..)] if *id == first => *next,
        other => panic!("{other:?}"),
    };
    assert_ne!(first, second);
    assert_eq!(ws(&h.app).renaming_tab(), Some(b.tab));
    h.app.main_message(MainMsg::InlineEditEnded {
        id: first,
        text: Some("alpha".into()),
    });
    assert_eq!(h.app.panes.get(a.pane).unwrap().title, "alpha");
    assert_eq!(ws(&h.app).renaming_tab(), Some(b.tab));

    // b 关掉：丢掉，不提交
    h.app.close_tab(b.tab);
    assert_eq!(edits(&mut h.app), [Edit::End(second, false)]);
    assert_eq!(ws(&h.app).renaming_tab(), None);
    // 过期的结果（前端在丢掉之前已经发出）：不算，也不会落到别的 tab 上
    h.app.main_message(MainMsg::InlineEditEnded {
        id: second,
        text: Some("beta".into()),
    });
    assert_ne!(h.app.panes.get(c.pane).unwrap().title, "beta");
    assert_ne!(h.app.panes.get(a.pane).unwrap().title, "beta");
    // 没在编辑时，关 tab 不发结束
    h.app.close_tab(c.tab);
    assert_eq!(edits(&mut h.app), []);
}

/// 分隔条：指针移上去变左右箭头、移开变回来；只按不拖不写状态文件；拖动时指针在哪里都不算
/// 悬停；拖到一半失焦就结束，之后移动指针侧栏不再跟着走。
#[test]
#[cfg(target_os = "macos")]
fn the_sidebar_grip_drag_lifecycle() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.toml");
    app.state_path = Some(path.clone());
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    let layout = |app: &Session| {
        let w = app.windows.view(WIN).unwrap();
        ws(app).tab_layout(w)
    };
    let cursors = |app: &mut Session| {
        let mut shapes = Vec::new();
        drain(app, |effect| {
            if let Effect::Window(_, WindowEffect::SetCursor(shape)) = effect {
                shapes.push(shape);
            }
        });
        shapes
    };
    let move_to = |app: &mut Session, (x, y): (f32, f32)| {
        app.pointer_moved(WIN, (f64::from(x), f64::from(y)));
    };
    let press = |app: &mut Session, pressed| {
        app.mouse_button(WIN, Some(sotty_core::MouseButton::Left), pressed, None);
    };
    let g = layout(&h.app).grip;
    assert!(g.w > 0.0);
    let grip = (g.x + g.w / 2.0, g.y + g.h / 2.0);
    let grid = (700.0, 300.0);

    cursors(&mut h.app);
    move_to(&mut h.app, grip);
    assert_eq!(cursors(&mut h.app), [CursorShape::ColResize]);
    move_to(&mut h.app, grid);
    assert_eq!(cursors(&mut h.app), [CursorShape::Default]);

    // 只按不拖：宽度没变，不写文件。
    let before = ws(&h.app).sidebar;
    move_to(&mut h.app, grip);
    press(&mut h.app, true);
    press(&mut h.app, false);
    assert_eq!(ws(&h.app).sidebar, before);
    assert!(!path.exists());

    // 拖到最窄（夹到 MIN_SIDEBAR）以后指针在侧栏里的 tab 上：不算悬停。
    let t = layout(&h.app).tabs[0].tab;
    let over_tab = (140.0, t.y + t.h / 2.0);
    cursors(&mut h.app);
    press(&mut h.app, true);
    move_to(&mut h.app, over_tab);
    // 用户看到的：拖动中光标一直是左右箭头，不会切回普通箭头或手形。
    assert!(
        cursors(&mut h.app)
            .iter()
            .all(|shape| *shape == CursorShape::ColResize)
    );
    assert_eq!(ws(&h.app).sidebar.width, chrome::MIN_SIDEBAR);
    assert!(!ws(&h.app).sidebar.collapsed);
    assert!(chrome::contains(
        layout(&h.app).tabs[0].tab,
        over_tab.0,
        over_tab.1
    ));
    // 还是按下时的分隔条，没换成指针下的 tab。
    assert_eq!(h.app.windows.view(WIN).unwrap().tab_hover, Some(Hit::Grip));
    press(&mut h.app, false);
    assert_eq!(
        state_file::load(&path).sidebar_width,
        Some(chrome::MIN_SIDEBAR)
    );

    // 拖到一半失焦：拖动结束，之后移动指针侧栏不动。
    let g = layout(&h.app).grip;
    move_to(&mut h.app, (g.x + g.w / 2.0, g.y + g.h / 2.0));
    press(&mut h.app, true);
    move_to(&mut h.app, (250.0, 300.0));
    let dragged = ws(&h.app).sidebar;
    h.app.focus_changed(WIN, false);
    move_to(&mut h.app, (350.0, 300.0));
    assert_eq!(ws(&h.app).sidebar, dragged);
    // 文件里的宽度取整到 pt。
    assert_eq!(
        state_file::load(&path).sidebar_width,
        Some(dragged.width.round())
    );
}

/// tab 挪进没有焦点的窗口：它的 pane 报失去焦点，源窗口切到的 tab 报得到焦点；前端随后把
/// 目标窗口设成 key，两边各报一次。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_moved_to_another_window_hands_focus_over() {
    use crate::fake_core::Call;
    let focus = |t: &FakeTab| -> Vec<bool> {
        let calls = std::mem::take(&mut *t.calls.lock().unwrap());
        calls
            .into_iter()
            .filter_map(|c| match c {
                Call::Focus(f) => Some(f),
                _ => None,
            })
            .collect()
    };
    let mut h = native_window(TabPlacement::Top);
    h.attach(WIN2, 0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.focus_changed(WIN2, false);
    h.app.focus_changed(WIN, true);
    h.app.render(WIN);
    drain(&mut h.app, |_| {});
    let _ = (focus(&a), focus(&b));

    h.app.tab_move_to_window(WIN2, b.tab, 0);
    assert_eq!(focus(&a), [true]);
    assert_eq!(focus(&b), [false]);

    h.app.focus_changed(WIN, false);
    h.app.focus_changed(WIN2, true);
    assert_eq!(focus(&a), [false]);
    assert_eq!(focus(&b), [true]);
}

/// ⌘Q：数所有窗口的 tab，确认挂在 key window 上（不是发命令的窗口）；没有 key window 时
/// 挂在第一个窗口上。
#[test]
#[cfg(target_os = "macos")]
fn quitting_asks_on_the_key_window() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let a = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
    let b = open_fake_tab_in(&mut h.app, WIN2, "set -m; sleep 30; true", None);
    wait_until("both sleeps hold the foreground", || {
        [a.pane, b.pane]
            .iter()
            .all(|&p| h.app.panes.get(p).is_some_and(Pane::is_running))
    });
    h.app.focus_changed(WIN, true);
    h.app.focus_changed(WIN, false);
    h.app.focus_changed(WIN2, true);
    drain(&mut h.app, |_| {});

    h.app.perform(WIN, Action::Quit);
    let asked = confirms_in(&mut h.app, WIN2);
    let expected = crate::closing::quit_prompt(2, &[]).unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].1.as_str(), &asked[0].2),
        (expected.0, &expected.1)
    );
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Cancel,
    });

    h.app.focus_changed(WIN2, false);
    h.app
        .main_message(MainMsg::Command(None, command_id(Action::Quit), false));
    assert_eq!(confirms_in(&mut h.app, WIN).len(), 1);
}

/// PTY 输出落在窗口的活动 tab：光标重新开始闪；后台 tab 的输出不算。
#[test]
#[cfg(unix)]
fn output_in_the_active_tab_restarts_the_blink() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let background = open_fake_tab(&mut app, "exec sleep 30", None);
    let active = open_fake_tab(&mut app, "exec sleep 30", None);
    assert_eq!(ws(&app).tabs.active(), Some(active.tab));
    // 很久没有输入：已经停在常亮，不再定时。
    let idle = |app: &mut Session| {
        let old = Instant::now()
            .checked_sub(crate::blink::IDLE_STOP + Duration::from_secs(1))
            .unwrap();
        ws_mut(app).blink = crate::blink::Blink::new(true, old);
    };
    let blinking = |app: &Session| ws(app).blink.next_change(true, Instant::now()).is_some();
    idle(&mut app);
    app.main_message(MainMsg::Wakeup(background.pane));
    assert!(!blinking(&app), "a background tab's output");
    app.main_message(MainMsg::Wakeup(active.pane));
    assert!(blinking(&app));
}

/// 拖选区的自动滚动到点才推进：没到点时定时不动，到点了才跑（这里没在拖，跑完就清掉）。
#[test]
fn autoscroll_runs_only_when_due() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.headless_window(WIN);
    let now = Instant::now();
    let later = now + Duration::from_secs(60);
    ws_mut(&mut app).autoscroll_at = Some(later);
    app.window_timers(WIN, now);
    assert_eq!(ws(&app).autoscroll_at, Some(later), "not due yet");
    ws_mut(&mut app).autoscroll_at = Some(now);
    app.window_timers(WIN, now);
    assert_eq!(ws(&app).autoscroll_at, None, "ran");
}

/// 窗口失焦时拖到一半的 tab 回到原位：松开收不到，不能一直挂着。
#[test]
#[cfg(target_os = "macos")]
fn losing_focus_drops_a_tab_drag() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    let layout = {
        let w = ws(&h.app);
        w.tab_layout(w.view.as_ref().unwrap())
    };
    ws_mut(&mut h.app).tab_drag = Some((TabDrag::press(&layout, 0, 10.0, 10.0), first.tab));
    h.app.focus_changed(WIN, false);
    assert!(ws(&h.app).tab_drag.is_none());
}

/// 系统发起的退出正问着（挂在窗口 A 上，在跑的任务在窗口 B），A 被关掉：退出确认不按
/// 取消回答（那样会拒绝注销、关机），改到 B 上重新问。
#[test]
#[cfg(target_os = "macos")]
fn closing_a_window_moves_the_quit_prompt_elsewhere() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let idle = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let busy = open_fake_tab_in(&mut h.app, WIN2, "set -m; sleep 30; true", None);
    wait_until("sleep holds the foreground", || {
        h.app.panes.get(busy.pane).is_some_and(Pane::is_running)
    });
    h.app.focus_changed(WIN, true);
    drain(&mut h.app, |_| {});
    h.app.main_message(MainMsg::TerminateRequested);
    assert_eq!(confirms_in(&mut h.app, WIN).len(), 1);

    h.app.close_tab(idle.tab);
    let mut asked = Vec::new();
    let mut seen = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(win, WindowEffect::ShowSheet { id, sheet }) = &effect
            && let crate::dialog::SheetSpec::Dialog(dialog) = sheet
        {
            asked.push((*win, *id, dialog.title.clone()));
        }
        seen.push(format!("{effect:?}"));
    });
    assert!(
        !seen.iter().any(|e| e.contains("ReplyTerminate")),
        "{seen:?}"
    );
    assert!(
        seen.contains(&format!("Window({WIN:?}, Close)")),
        "{seen:?}"
    );
    assert_eq!(asked.len(), 1, "{seen:?}");
    assert_eq!((asked[0].0, asked[0].2.as_str()), (WIN2, "Quit Sotty?"));
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].1,
        answer: Answer::Confirm,
    });
    assert_eq!(effects(&mut h.app), ["App(ReplyTerminate(true))"]);
}

/// pane 右上角按钮 `part` 的中心（逻辑 pt）。
#[cfg(target_os = "macos")]
fn button_at(pane: Rect, part: Part) -> (f32, f32) {
    let right = pane.x + pane.w - 6.0;
    let x = if part == Part::Close {
        right - 10.0
    } else {
        right - 30.0
    };
    (x, pane.y + 12.0)
}

/// 派发到现在为止的效果（先跑一次 tick），收下设的 tooltip。
#[cfg(target_os = "macos")]
fn tooltips(app: &mut Session) -> Vec<Option<String>> {
    app.tick(Instant::now());
    let mut out = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(_, WindowEffect::SetTooltip(tip)) = effect {
            out.push(tip);
        }
    });
    out
}

/// 指针靠近 pane 顶边时显示控件；在三个点上换成张开的手，在按钮上是箭头、有 tooltip；离开 view
/// 时收起。
#[test]
#[cfg(target_os = "macos")]
fn the_handle_shows_near_the_top_edge() {
    let (mut h, a, b, ra, rb) = stacked_panes();
    let mid = rb.x + rb.w / 2.0;
    h.app.pointer_moved(WIN, px(mid, rb.y + 30.0));
    assert_eq!(ws_mut(&mut h.app).handle, None);
    h.app.pointer_moved(WIN, px(mid, rb.y + 23.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, Some(Part::Grip))));
    assert_eq!(shapes(&mut h.app), [CursorShape::OpenHand]);
    h.app.pointer_moved(WIN, px(rb.x + 10.0, rb.y + 20.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, None)));
    assert_eq!(shapes(&mut h.app), [CursorShape::Default]);
    let (x, y) = button_at(rb, Part::Zoom);
    h.app.pointer_moved(WIN, px(x, y));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, Some(Part::Zoom))));
    assert_eq!(shapes(&mut h.app), Vec::<CursorShape>::new(), "an arrow");
    assert_eq!(tooltips(&mut h.app), [Some("Zoom Pane".to_owned())]);
    let (x, y) = button_at(rb, Part::Close);
    h.app.pointer_moved(WIN, px(x, y));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, Some(Part::Close))));
    assert_eq!(tooltips(&mut h.app), [Some("Close Pane".to_owned())]);
    assert_eq!(shapes(&mut h.app), Vec::<CursorShape>::new(), "an arrow");
    h.app.pointer_moved(WIN, px(mid, rb.y + 40.0));
    assert_eq!(ws_mut(&mut h.app).handle, None);
    assert_eq!(tooltips(&mut h.app), [None::<String>]);
    h.app.pointer_moved(WIN, px(mid, ra.y + 2.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((a.pane, Some(Part::Grip))));
    h.app.pointer_left(WIN);
    assert_eq!(ws_mut(&mut h.app).handle, None);
}

/// 只有一个 pane：都不显示。放大着：只有两个按钮，放大那个的 tooltip 是 Exit Zoom，三个点的位置
/// 什么也不是。
#[test]
#[cfg(target_os = "macos")]
fn a_zoomed_pane_shows_only_the_buttons() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let only = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let r = h.app.active_layout(WIN).rect_of(only.pane).unwrap();
    let (x, y) = button_at(r, Part::Close);
    h.app.pointer_moved(WIN, px(x, y));
    assert_eq!(ws_mut(&mut h.app).handle, None, "one pane");

    let (mut h, _, b, ra, _) = stacked_panes();
    h.app.perform(WIN, Action::ZoomPane);
    let zoomed = h.app.active_layout(WIN).rect_of(b.pane).unwrap();
    assert_eq!((zoomed.x, zoomed.y, zoomed.w), (ra.x, ra.y, ra.w));
    h.app
        .pointer_moved(WIN, px(zoomed.x + zoomed.w / 2.0, zoomed.y + 12.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, None)), "no grip");
    let (x, y) = button_at(zoomed, Part::Zoom);
    h.app.pointer_moved(WIN, px(x, y));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, Some(Part::Zoom))));
    assert_eq!(tooltips(&mut h.app), [Some("Exit Zoom".to_owned())]);
}

/// 放大着：指针不在顶边附近时还原那一格也一直画；靠近时展开成整套，离开后缩回那一格。只是按着
/// 鼠标照画，拖选区时不画。点它还原，还原以后不靠近就什么都不画。
#[test]
#[cfg(target_os = "macos")]
fn a_zoomed_pane_keeps_its_exit_zoom_cell() {
    let (mut h, _, b, _, rb) = stacked_panes();
    let drawn = |h: &mut Offscreen| {
        h.app.render(WIN);
        let shown = h.app.windows.view(WIN).unwrap().handle_drawn;
        shown.map(|s| (s.pane, s.near))
    };
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(rb.x + rb.w / 2.0, rb.y + 40.0));
    assert_eq!(drawn(&mut h), None, "not zoomed");

    h.app.perform(WIN, Action::ZoomPane);
    let full = h.app.active_layout(WIN).rect_of(b.pane).unwrap();
    let (mid_x, mid_y) = (full.x + full.w / 2.0, full.y + full.h / 2.0);
    h.app.pointer_moved(WIN, px(mid_x, mid_y));
    assert_eq!(drawn(&mut h), Some((full, false)), "away from the edge");
    h.app.pointer_moved(WIN, px(mid_x, full.y + 12.0));
    assert_eq!(drawn(&mut h), Some((full, true)), "near the edge");
    h.app.pointer_moved(WIN, px(mid_x, mid_y));
    assert_eq!(drawn(&mut h), Some((full, false)), "shrinks back");
    // 静止的一格：画完以后不再要帧。
    let mut wanted = Vec::new();
    h.app.take_frames_wanted(&mut wanted);
    wanted.clear();
    h.app.render(WIN);
    h.app.tick(Instant::now());
    h.app.take_frames_wanted(&mut wanted);
    assert!(wanted.is_empty(), "{wanted:?}");

    h.app.mouse_button(WIN, left, true, Some(1));
    assert_eq!(drawn(&mut h), Some((full, false)), "a press alone");
    h.app.pointer_moved(WIN, px(mid_x + 80.0, mid_y + 40.0));
    assert!(ws_mut(&mut h.app).mouse.selecting());
    assert_eq!(drawn(&mut h), None, "while selecting");
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(drawn(&mut h), Some((full, false)));
    ws_mut(&mut h.app).scrollbar.drag = Some(0.0);
    assert_eq!(drawn(&mut h), None, "while dragging the scrollbar");
    ws_mut(&mut h.app).scrollbar.drag = None;

    click_button(&mut h, full, Part::Zoom);
    assert!(!h.app.panes.tree(b.tab).unwrap().zoomed(), "restored");
    h.app.pointer_moved(WIN, px(rb.x + rb.w / 2.0, rb.y + 40.0));
    assert_eq!(drawn(&mut h), None);
}

/// 在三个点上按下：记下按下的 pane（拖的手势在 dragdrop 的测试里），还不发 BEGIN_PANE_DRAG；不开始
/// 选区、不切焦点。在分隔线上（控件显示着，但不在命中区里）按下照常拖分隔线。
#[test]
#[cfg(target_os = "macos")]
fn pressing_the_handle_starts_a_pane_gesture() {
    let (mut h, a, b, ra, rb) = stacked_panes();
    let mid = rb.x + rb.w / 2.0;
    let pressed = |app: &mut Session| ws_mut(app).handle_press.map(|d| (d.pane, d.part));
    let left = Some(sotty_core::MouseButton::Left);
    // 焦点在 b；按 a 的抓手，焦点不动。
    h.app.pointer_moved(WIN, px(mid, ra.y + 1.0));
    drain(&mut h.app, |_| {});
    h.app.mouse_button(WIN, left, true, Some(1));
    assert_eq!(pressed(&mut h.app), Some((a.pane, Part::Grip)));
    let seen = effects(&mut h.app);
    assert!(
        !seen.iter().any(|e| e.contains("BeginPaneDrag")),
        "{seen:?}"
    );
    assert_eq!(h.app.panes.focused_id(a.tab), Some(b.pane));
    assert!(ws_mut(&mut h.app).mouse.idle(), "no selection started");
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(pressed(&mut h.app), None);

    // b 的顶边往上 2 pt 在分隔线上：控件显示着，按下去拖的是分隔线。
    h.app.pointer_moved(WIN, px(mid, rb.y - 2.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, None)));
    h.app.mouse_button(WIN, left, true, Some(1));
    assert_eq!(pressed(&mut h.app), None);
    assert!(ws_mut(&mut h.app).split_drag.is_some());
}

/// Ctrl+点击抓手是右键，不开始拖；按抓手会打断网格上的连击计数（下一下不算双击）。
#[test]
#[cfg(target_os = "macos")]
fn the_handle_takes_plain_left_presses_only() {
    let (mut h, _, b, _, rb) = stacked_panes();
    let mid = rb.x + rb.w / 2.0;
    h.app.pointer_moved(WIN, px(mid, rb.y + 40.0));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    assert!(format!("{:?}", ws_mut(&mut h.app).clicks).contains("Some"));
    h.app.pointer_moved(WIN, px(mid, rb.y + 2.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, Some(Part::Grip))));
    drain(&mut h.app, |_| {});
    h.app.set_modifiers(sotty_core::Modifiers::CTRL);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    assert!(ws_mut(&mut h.app).handle_press.is_none());
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    h.app.set_modifiers(sotty_core::Modifiers::empty());
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    assert!(ws_mut(&mut h.app).handle_press.is_some());
    assert!(format!("{:?}", ws_mut(&mut h.app).clicks).contains("None"));
}

/// 指针停在 b 的抓手上不动，放大 b：b 铺满 view，指针落在它中间，控件不再画也按不到，指针形状也
/// 换回来。
#[test]
#[cfg(target_os = "macos")]
fn zooming_under_a_still_pointer_drops_the_handle() {
    let (mut h, _, b, _, rb) = stacked_panes();
    h.app.pointer_moved(WIN, px(rb.x + rb.w / 2.0, rb.y + 2.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, Some(Part::Grip))));
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::ZoomPane);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, Some(1));
    assert!(ws_mut(&mut h.app).handle_press.is_none());
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, Some(1));
    drain(&mut h.app, |_| {});
    h.app.render(WIN);
    assert_eq!(ws_mut(&mut h.app).handle, None);
    assert_eq!(shapes(&mut h.app), [CursorShape::Default]);
}

/// 在 `pane` 的按钮 `part` 上点一下（按下、松开）。
#[cfg(target_os = "macos")]
fn click_button(h: &mut Offscreen, pane: Rect, part: Part) {
    let (x, y) = button_at(pane, part);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, Some(1));
    h.app.mouse_button(WIN, left, false, Some(1));
}

/// 放大按钮：放大被点的 pane（不是焦点 pane），焦点切过去；再点（还原的那个）还原。在按钮上按下
/// 不开始选区、不报给程序；按下以后移开再松手不算点。
#[test]
#[cfg(target_os = "macos")]
fn the_zoom_button_zooms_the_pane_it_is_on() {
    let (mut h, a, b, ra, _) = stacked_panes();
    for fake in [&a, &b] {
        fake.modes.lock().unwrap().mouse = sotty_core::MouseTracking::Motion;
    }
    let zoomed = |app: &Session| app.panes.tree(a.tab).unwrap().zoomed();
    let left = Some(sotty_core::MouseButton::Left);
    // 按下、移开、松手。
    let (x, y) = button_at(ra, Part::Zoom);
    h.app.pointer_moved(WIN, px(x, y));
    for fake in [&a, &b] {
        fake.calls.lock().unwrap().clear();
    }
    h.app.mouse_button(WIN, left, true, Some(1));
    assert!(ws_mut(&mut h.app).mouse.idle(), "no selection started");
    assert_eq!(
        h.app.panes.focused_id(a.tab),
        Some(b.pane),
        "not focused yet"
    );
    assert_eq!(h.app.thumbs.key(), None, "no thumbnail for a button");
    // 按着按钮时控件照常显示（按着抓手时才收起），按着的那个照旧是深色。按着时移动不更新控件，
    // 每帧画之前按指针位置重算（`refresh_handle`），所以要画一帧。
    h.app.pointer_moved(WIN, px(x + 1.0, y));
    h.app.render(WIN);
    assert_eq!(
        ws_mut(&mut h.app).handle,
        Some((a.pane, Some(Part::Zoom))),
        "shown while a button is held"
    );
    h.app.pointer_moved(WIN, px(x - 40.0, y));
    assert!(h.app.system_drag.is_none(), "a button does not drag");
    h.app.mouse_button(WIN, left, false, Some(1));
    assert!(!zoomed(&h.app), "released elsewhere");
    for fake in [&a, &b] {
        let calls = fake.calls.lock().unwrap();
        assert!(
            !calls
                .iter()
                .any(|c| matches!(c, crate::fake_core::Call::Mouse(_))),
            "{calls:?}"
        );
    }

    click_button(&mut h, ra, Part::Zoom);
    assert!(zoomed(&h.app));
    assert_eq!(h.app.panes.focused_id(a.tab), Some(a.pane));
    let full = h.app.active_layout(WIN).rect_of(a.pane).unwrap();
    assert_eq!(full.y, ra.y);
    assert!(full.h > ra.h, "{full:?}");
    click_button(&mut h, full, Part::Zoom);
    assert!(!zoomed(&h.app), "restored");
    assert_eq!(h.app.active_layout(WIN).rect_of(a.pane), Some(ra));
}

/// 在 a 的放大按钮上按下，挪到 b 的同一个按钮上松手：不算点，哪个都不放大。
#[test]
#[cfg(target_os = "macos")]
fn releasing_on_another_panes_button_is_not_a_click() {
    let (mut h, a, b, ra, rb) = stacked_panes();
    let left = Some(sotty_core::MouseButton::Left);
    let (x, y) = button_at(ra, Part::Zoom);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, Some(1));
    let (x, y) = button_at(rb, Part::Zoom);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.render(WIN);
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, Some(Part::Zoom))));
    h.app.mouse_button(WIN, left, false, Some(1));
    assert!(!h.app.panes.tree(a.tab).unwrap().zoomed());
    assert_eq!(h.app.panes.focused_id(a.tab), Some(b.pane));
}

/// 关闭按钮关被点的 pane，不是焦点 pane；放大着时也能关。
#[test]
#[cfg(target_os = "macos")]
fn the_close_button_closes_the_pane_it_is_on() {
    let (mut h, a, b, ra, _) = stacked_panes();
    assert_eq!(h.app.panes.focused_id(a.tab), Some(b.pane));
    click_button(&mut h, ra, Part::Close);
    assert!(h.app.panes.get(a.pane).is_none());
    assert!(h.app.panes.get(b.pane).is_some());
    assert_eq!(h.tabs(WIN).len(), 1);
}

/// 关闭按钮照 ⌘W 的规则：pane 里有任务在跑时先问，问的是被点的 pane。
#[test]
#[cfg(target_os = "macos")]
fn the_close_button_asks_about_a_busy_pane() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
    let idle = split_fake_to(&mut h.app, busy.tab, "exec sleep 30", SplitDir::Down);
    wait_until("sleep holds the foreground", || {
        h.app
            .panes
            .get(busy.pane)
            .and_then(Pane::running_process)
            .as_deref()
            == Some("sleep")
    });
    drain(&mut h.app, |_| {});
    let r = h.app.active_layout(WIN).rect_of(busy.pane).unwrap();
    assert_eq!(h.app.panes.focused_id(busy.tab), Some(idle.pane));
    click_button(&mut h, r, Part::Close);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].1.as_str(), "Close pane?");
    assert!(h.app.panes.get(busy.pane).is_some(), "kept until answered");
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Confirm,
    });
    assert!(h.app.panes.get(busy.pane).is_none());
    assert!(h.app.panes.get(idle.pane).is_some());
}

/// 终端区右键菜单作用在被右键点的 pane 上：右键按下时焦点切过去，菜单的命令
/// （[`grid_menu_action`]，Split Right、Split Down 等）都作用在焦点 pane 上。测试里没有内核后端，
/// 分不出新 pane，这里用 Move Pane to New Tab 看作用在哪个 pane 上。
#[test]
#[cfg(target_os = "macos")]
fn the_grid_menu_acts_on_the_pane_it_was_opened_on() {
    let (mut h, a, b, ra, _) = stacked_panes();
    assert_eq!(h.app.panes.focused_id(a.tab), Some(b.pane));
    h.app
        .pointer_moved(WIN, px(ra.x + ra.w / 2.0, ra.y + ra.h / 2.0));
    let right = Some(sotty_core::MouseButton::Right);
    h.app.mouse_button(WIN, right, true, Some(1));
    h.app.mouse_button(WIN, right, false, Some(1));
    assert_eq!(h.app.panes.focused_id(a.tab), Some(a.pane));
    let menus = effects(&mut h.app);
    assert!(menus.iter().any(|e| e.contains("Split Right")), "{menus:?}");
    h.app
        .context_command(context_menu::id(Item::MovePaneToNewTab));
    let tabs = h.tabs(WIN);
    assert_eq!(tabs.len(), 2);
    assert_eq!(h.app.panes.tab_of(a.pane), Some(tabs[1]));
    assert_eq!(h.app.panes.tab_of(b.pane), Some(tabs[0]));
}

/// 拆出正在组字的 pane：组字取消，不带到新 tab 里。
#[test]
#[cfg(target_os = "macos")]
fn moving_a_pane_out_cancels_its_composition() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let (_, b, _) = split_tab_then_another(&mut h);
    h.app.preedit(
        WIN,
        Some(Preedit {
            text: "你".into(),
            cursor: Some((3, 3)),
            clusters: Vec::new(),
        }),
    );
    let composing = |app: &Session| {
        let pane = app.panes.get(b.pane).unwrap();
        (pane.composing, pane.view.preedit().is_some())
    };
    assert_eq!(composing(&h.app), (true, true));
    h.app.perform(WIN, Action::MovePaneToNewTab);
    assert_eq!(composing(&h.app), (false, false));
}

/// pane 上挂着粘贴确认时把它拆到别的窗口：确认撤掉，迟到的回答不往里粘。同一个窗口里
/// 切 tab 本来就撤掉粘贴确认；挪到别的窗口时原来的 tab 还在前面，只有这一处管。
#[test]
#[cfg(target_os = "macos")]
fn moving_a_pane_out_drops_a_paste_waiting_on_it() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let (_, b, _) = split_tab_then_another(&mut h);
    drain(&mut h.app, |_| {});
    h.app.paste_text(WIN, "ls\nrm x\n".to_owned());
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    h.app.move_pane_to_tab(WIN2, b.pane, 0);
    let mut dismissed = false;
    drain(&mut h.app, |effect| {
        dismissed |= matches!(effect, Effect::Window(WIN, WindowEffect::DismissSheet(id)) if id == asked[0].0);
    });
    assert!(dismissed);
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Confirm,
    });
    assert_eq!(b.pasted(), Vec::<String>::new());
}

/// 拖着分隔线时把它旁边的 pane 拆出去：拖动结束。拆的是焦点 pane、或者在同一个窗口里时，
/// 结束手势、切 tab 也会结束它；这里拆的是另一个 pane，挪到别的窗口，只有这一处管。
#[test]
#[cfg(target_os = "macos")]
fn moving_a_pane_out_ends_a_divider_drag() {
    use sotty_core::MouseButton::Left;
    let (mut h, left, right) = split_window();
    h.attach(WIN2, 0);
    assert_eq!(h.app.panes.focused_id(left.tab), Some(right.pane));
    let divider = h.app.active_layout(WIN).dividers[0].rect;
    let at = (
        f64::from(divider.x + divider.w / 2.0),
        f64::from(divider.y + divider.h / 2.0),
    );
    h.app.pointer_moved(WIN, at);
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.pointer_moved(WIN, (at.0 + 30.0, at.1));
    assert!(ws(&h.app).split_drag.is_some());
    h.app.move_pane_to_tab(WIN2, left.pane, 0);
    assert!(ws(&h.app).split_drag.is_none());
}

/// pane 挪到别的窗口：原来的窗口按剩下的 pane 重排（下一帧 resize）。焦点：拆出来的 pane
/// 在没有焦点的目标窗口里报失去焦点，留下的 pane 接过焦点；前端随后把目标窗口设成 key，
/// 两边各报一次。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_moved_to_another_window_relays_both_and_hands_focus_over() {
    use crate::fake_core::Call;
    let focus = |t: &FakeTab| -> Vec<bool> {
        let calls = std::mem::take(&mut *t.calls.lock().unwrap());
        calls
            .into_iter()
            .filter_map(|c| match c {
                Call::Focus(f) => Some(f),
                _ => None,
            })
            .collect()
    };
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = split_fake(&mut h.app, a.tab, "exec sleep 30");
    // WIN 是 key 窗口；WIN2 建出来时当作有焦点，这里让它交出去。
    h.app.focus_changed(WIN2, false);
    h.app.focus_changed(WIN, true);
    h.app.render(WIN);
    drain(&mut h.app, |_| {});
    let half = h.app.panes.get(a.pane).unwrap().size().cols;
    let _ = (focus(&a), focus(&b));

    h.app.move_pane_to_tab(WIN2, b.pane, 0);
    h.app.render(WIN);
    assert!(h.app.panes.get(a.pane).unwrap().size().cols > half);
    assert_eq!(focus(&a), [true]);
    assert_eq!(focus(&b), [false]);

    h.app.focus_changed(WIN, false);
    h.app.focus_changed(WIN2, true);
    assert_eq!(focus(&a), [false]);
    assert_eq!(focus(&b), [true]);
}

/// OSC 7501 根记录的一次 Set（`title` 是记录里的 title）。
fn status_set(id: &str, title: Option<&str>) -> TermEvent {
    TermEvent::ProgramStatus(sotty_core::StatusChange::Set(sotty_core::ProgramStatus {
        id: id.into(),
        state: sotty_core::AgentState::Working,
        kind: None,
        progress: None,
        app: Some("grok-build".into()),
        title: title.map(Into::into),
        msg: None,
    }))
}

/// 这一批里发出的窗口标题。
#[cfg(target_os = "macos")]
fn window_titles(app: &mut Session) -> Vec<String> {
    let mut out = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(WIN, WindowEffect::SetTitle(title)) = effect {
            out.push(title);
        }
    });
    out
}

/// 7501 根记录的 title 排在 OSC 0/2 的标题前面、用户起的名字后面（term-notify.md §2）。记录
/// 整条替换：没带 title 就清掉；记录删掉、回到提示符、子进程退出时也清掉，回到 OSC 0/2 的标题。
/// 子记录的 title 不用。活动 tab 的窗口标题跟着变。
#[test]
#[cfg(target_os = "macos")]
fn a_status_title_names_the_tab_until_the_program_ends() {
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let feed = |app: &mut Session, event: TermEvent| app.handle_core_events(tab.pane, vec![event]);
    let title = |app: &Session| app.panes.get(tab.pane).unwrap().title.clone();
    feed(&mut h.app, TermEvent::Title("⠋ grok".into()));
    let osc = title(&h.app);
    window_titles(&mut h.app);

    feed(&mut h.app, status_set("", Some("Fix\u{202E} the build")));
    assert_eq!(title(&h.app), "Fix the build", "cleaned like OSC 0/2");
    assert_eq!(window_titles(&mut h.app), ["Fix the build"]);
    feed(&mut h.app, status_set("task/1", Some("subagent")));
    assert_eq!(title(&h.app), "Fix the build", "child records are not used");
    feed(&mut h.app, TermEvent::Title("other".into()));
    assert_eq!(title(&h.app), "Fix the build", "OSC 0/2 comes after it");
    feed(&mut h.app, TermEvent::Title("⠋ grok".into()));

    let pane = h.app.panes.get_mut(tab.pane).unwrap();
    pane.set_custom_title(Some("Mine"));
    assert_eq!(title(&h.app), "Mine", "a renamed tab keeps its name");
    h.app
        .panes
        .get_mut(tab.pane)
        .unwrap()
        .set_custom_title(None);
    assert_eq!(title(&h.app), "Fix the build");

    feed(&mut h.app, status_set("", None));
    assert_eq!(title(&h.app), osc, "a record without a title clears it");
    window_titles(&mut h.app);

    for end in [
        TermEvent::ProgramStatus(sotty_core::StatusChange::Cleared),
        TermEvent::ProgramStatus(sotty_core::StatusChange::Removed { id: String::new() }),
        TermEvent::PromptStart,
    ] {
        feed(&mut h.app, status_set("", Some("session")));
        assert_eq!(title(&h.app), "session");
        window_titles(&mut h.app);
        feed(&mut h.app, end.clone());
        assert_eq!(title(&h.app), osc, "{end:?}");
        assert_eq!(
            window_titles(&mut h.app),
            std::slice::from_ref(&osc),
            "{end:?}"
        );
    }
    feed(&mut h.app, status_set("", Some("session")));
    h.app.main_message(MainMsg::ChildExit(tab.pane, None));
    assert_eq!(title(&h.app), osc, "the child exited");
}

/// OSC 9;4：没有 agent 状态时 tab 上转圈（暂停也是），2 是 Error，0 清掉；回到提示符、子进程
/// 退出也清掉。有 agent 状态（Idle 也算）时不看它。不进角标，不发 AGENT_NOTIFY。
#[test]
#[cfg(target_os = "macos")]
fn progress_shows_on_a_tab_without_an_agent() {
    use crate::tabbar::TabStatus;
    use sotty_agents::AgentState;
    use sotty_core::ProgressState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(false);
    let tab = open_fake_tab(&mut app, "exec sleep 30", None);
    let feed = |app: &mut Session, event: TermEvent| app.handle_core_events(tab.pane, vec![event]);
    let status = |app: &Session| app.panes.get(tab.pane).unwrap().tab_status(Instant::now());
    super::render::agent_notices(&mut app);

    for (state, want) in [
        (ProgressState::Set(30), Some(TabStatus::Working)),
        (ProgressState::Indeterminate, Some(TabStatus::Working)),
        (ProgressState::Paused(Some(30)), Some(TabStatus::Working)),
        (ProgressState::Error(None), Some(TabStatus::Error)),
        (ProgressState::Clear, None),
    ] {
        feed(&mut app, TermEvent::Progress(state));
        assert_eq!(status(&app), want, "{state:?}");
        assert_eq!(app.tab_shown(tab.tab, Instant::now()).status, want);
        assert_eq!(super::render::agent_notices(&mut app), [], "{state:?}");
        assert_eq!(app.dock_badge, None, "{state:?}");
    }

    feed(&mut app, TermEvent::Progress(ProgressState::Indeterminate));
    feed(&mut app, TermEvent::PromptStart);
    assert_eq!(status(&app), None, "back at the prompt");
    feed(&mut app, TermEvent::Progress(ProgressState::Indeterminate));
    report(&mut app, tab.pane, AgentState::Idle);
    assert_eq!(status(&app), None, "an idle agent wins");
    report(&mut app, tab.pane, AgentState::Blocked(None));
    assert_eq!(status(&app), Some(TabStatus::Blocked(None)));

    let other = open_fake_tab(&mut app, "exec sleep 30", None);
    app.handle_core_events(
        other.pane,
        vec![TermEvent::Progress(ProgressState::Indeterminate)],
    );
    app.main_message(MainMsg::ChildExit(other.pane, None));
    assert_eq!(
        app.panes
            .get(other.pane)
            .unwrap()
            .tab_status(Instant::now()),
        None,
        "the child exited"
    );
}

/// tab 上显示的变了才要一帧：一样的进度再来、百分比变了、暂停（还是转圈）都不要帧，程序每个
/// 百分比都报一次；有 agent 状态时进度怎么变都不要帧。
#[test]
fn progress_changes_ask_for_a_frame() {
    use sotty_core::ProgressState;
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let wanted = |app: &Session| {
        let mut v = Vec::new();
        app.take_frames_wanted(&mut v);
        !v.is_empty()
    };
    wanted(&h.app);
    let feed = |app: &mut Session, state| {
        app.handle_core_events(tab.pane, vec![TermEvent::Progress(state)]);
    };

    feed(&mut h.app, ProgressState::Indeterminate);
    assert!(wanted(&h.app), "started");
    h.app.render(WIN);
    wanted(&h.app);
    feed(&mut h.app, ProgressState::Indeterminate);
    assert!(!wanted(&h.app), "the same progress again");
    feed(&mut h.app, ProgressState::Clear);
    assert!(wanted(&h.app), "cleared");
    h.app.render(WIN);
    wanted(&h.app);
    feed(&mut h.app, ProgressState::Clear);
    assert!(!wanted(&h.app), "cleared again");

    feed(&mut h.app, ProgressState::Set(30));
    assert!(wanted(&h.app), "started again");
    h.app.render(WIN);
    wanted(&h.app);
    for state in [
        ProgressState::Set(31),
        ProgressState::Paused(Some(31)),
        ProgressState::Indeterminate,
    ] {
        feed(&mut h.app, state);
        assert!(!wanted(&h.app), "{state:?} still spins");
    }
    feed(&mut h.app, ProgressState::Error(None));
    assert!(wanted(&h.app), "error");
    h.app.render(WIN);
    wanted(&h.app);

    report(&mut h.app, tab.pane, sotty_agents::AgentState::Working);
    h.app.render(WIN);
    wanted(&h.app);
    for state in [ProgressState::Set(5), ProgressState::Clear] {
        feed(&mut h.app, state);
        assert!(!wanted(&h.app), "{state:?} under an agent");
    }
}

/// 恢复的 agent 敲进去以后一直存着，直到那条命令跑完回到提示符：一起接回十几个 agent 时探测要
/// 十几秒才认全，这期间退出不能把没认出来的丢掉（2026-11-28 一次 ⌘Q 丢了 14 个）。提示符重画
/// （PS1 里的标记）不算命令结束。
#[test]
#[cfg(unix)]
fn a_typed_resume_is_kept_until_its_command_ends() {
    use sotty_agents::resume::{Agent, Resume};
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let tab = open_fake_tab(&mut app, "exec sleep 30", None);
    let resume = Resume {
        agent: Agent::Claude,
        session: "0190a1b2-c3d4-4e5f-8a9b-0c1d2e3f4a5b".into(),
        args: vec!["--model".into(), "opus".into()],
        cwd: std::env::temp_dir(),
    };
    app.panes.get_mut(tab.pane).unwrap().restored_agent = Some(resume.clone());
    let feed = |app: &mut Session, event: TermEvent| app.handle_core_events(tab.pane, vec![event]);
    let saved = |app: &Session| app.panes.get(tab.pane).unwrap().saved_agent().cloned();

    for (event, want, why) in [
        (TermEvent::PromptStart, true, "typed, not detected yet"),
        (
            TermEvent::PromptStart,
            true,
            "a prompt redraw before it runs",
        ),
        (TermEvent::CommandStart, true, "running, not detected yet"),
        (TermEvent::PromptStart, false, "the command ended"),
    ] {
        feed(&mut app, event);
        assert_eq!(saved(&app), want.then(|| resume.clone()), "{why}");
    }

    // 还没敲进去就跑了别的命令：不再替它接。
    let other = open_fake_tab(&mut app, "exec sleep 30", None);
    app.panes.get_mut(other.pane).unwrap().restored_agent = Some(resume);
    app.handle_core_events(other.pane, vec![TermEvent::CommandStart]);
    assert_eq!(app.panes.get(other.pane).unwrap().saved_agent(), None);
}
