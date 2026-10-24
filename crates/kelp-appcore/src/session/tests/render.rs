use super::*;

/// 玻璃的 frame 只在背景不透明时往网格那一侧伸出余量；上方布局没有侧栏，原样返回。
#[test]
fn the_glass_reaches_toward_the_grid_only_when_opaque() {
    let strip = Rect::new(-20.0, 0.0, 240.0, 600.0);
    assert_eq!(
        glass_frame(strip, TabPlacement::Left, true),
        Rect::new(-20.0, 0.0, 240.0 + GLASS_MARGIN, 600.0)
    );
    assert_eq!(
        glass_frame(strip, TabPlacement::Right, true),
        Rect::new(-20.0 - GLASS_MARGIN, 0.0, 240.0 + GLASS_MARGIN, 600.0)
    );
    for placement in [TabPlacement::Left, TabPlacement::Right, TabPlacement::Top] {
        assert_eq!(glass_frame(strip, placement, false), strip, "{placement:?}");
    }
    assert_eq!(glass_frame(strip, TabPlacement::Top, true), strip);
}

#[test]
fn skipped_frames_that_lost_their_present_are_retried() {
    let stats = kelp_render::PaneStats::default();
    assert!(needs_another_frame(FrameOutcome::NeedsRedraw(stats)));
    assert!(needs_another_frame(FrameOutcome::Skipped(
        SkipReason::Reconfigured
    )));
    assert!(needs_another_frame(FrameOutcome::Skipped(
        SkipReason::Timeout
    )));
    assert!(!needs_another_frame(FrameOutcome::Skipped(
        SkipReason::Occluded
    )));
    assert!(!needs_another_frame(FrameOutcome::Skipped(
        SkipReason::SyncHeld
    )));
    assert!(!needs_another_frame(FrameOutcome::Presented(stats)));
}

#[test]
fn displayed_uri_drops_bidi_and_control_characters() {
    // U+202E 能把后面的文字倒过来显示，让 "exe.txt" 看起来像 "txt.exe"。
    let tricky = "https://example.com/\u{202E}gpj.exe\u{2066}\u{2028}\n\u{7}x";
    assert_eq!(display_uri(tricky, 300), "https://example.com/gpj.exex");
    let long = format!("https://example.com/{}", "a".repeat(500));
    let shown = display_uri(&long, 300);
    assert_eq!(shown.chars().count(), 301);
    assert!(shown.ends_with('…'));
    let detail = confirm_detail("mailto:a@b.c\u{202E}", "mailto");
    assert!(!detail.contains('\u{202E}'));
    assert!(detail.starts_with("Scheme: mailto\n"), "{detail}");
}

/// 这一批要发的 agent 通知（像 tick 那样先 sync_attention）：AGENT_NOTIFY 是
/// `Some((tab, kind, title))`，REQUEST_ATTENTION 是 None。
#[cfg(target_os = "macos")]
pub(super) fn agent_notices(
    app: &mut Session,
) -> Vec<Option<(TabId, crate::attention::Notice, String)>> {
    app.sync_attention(Instant::now());
    let mut out = Vec::new();
    drain(app, |effect| match effect {
        Effect::Window(WIN, WindowEffect::AgentNotify { tab, kind, title }) => {
            out.push(Some((tab, kind, title)))
        }
        Effect::App(AppEffect::RequestAttention) => out.push(None),
        _ => {}
    });
    out
}

/// Kelp 在后台时 agent 做完了、要权限：发 AGENT_NOTIFY，带着 tab 和它的标题；Blocked 同时跳一下，
/// Done 不跳。分屏的 tab 里两个 pane 同时要权限，只发一条。
#[test]
#[cfg(target_os = "macos")]
fn agent_notices_name_the_tab_and_come_once_per_tab() {
    use crate::attention::Notice;
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(false);
    let one = open_fake_tab(&mut app, "exec sleep 30", None);
    let two = open_fake_tab(&mut app, "exec sleep 30", None);
    let other = split_fake(&mut app, two.tab, "exec sleep 30");
    agent_notices(&mut app);
    report(&mut app, one.pane, AgentState::Done);
    let title = app.tab_title(one.tab);
    assert_eq!(
        agent_notices(&mut app),
        [Some((one.tab, Notice::Done, title))]
    );
    report(&mut app, two.pane, AgentState::Blocked(None));
    report(&mut app, other.pane, AgentState::Blocked(None));
    let title = app.tab_title(two.tab);
    assert_eq!(
        agent_notices(&mut app),
        [Some((two.tab, Notice::Blocked, title)), None]
    );
    assert_eq!(agent_notices(&mut app), []);
}

/// 通知带的是 tab 的标题（焦点 pane 的，和 tab 栏上一样），不是发通知的那个 pane 的。
#[test]
#[cfg(target_os = "macos")]
fn an_agent_notice_carries_the_tab_title() {
    use crate::attention::Notice;
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(false);
    let tab = open_fake_tab(&mut app, "exec sleep 30", None);
    let other = split_fake(&mut app, tab.tab, "exec sleep 30");
    let focused = app.panes.focused_id(tab.tab).unwrap();
    let unfocused = if focused == tab.pane {
        other.pane
    } else {
        tab.pane
    };
    app.panes.get_mut(focused).unwrap().title = "focused title".into();
    app.panes.get_mut(unfocused).unwrap().title = "agent title".into();
    agent_notices(&mut app);
    report(&mut app, unfocused, AgentState::Done);
    assert_eq!(
        agent_notices(&mut app),
        [Some((tab.tab, Notice::Done, "focused title".into()))]
    );
}

/// Kelp 在前台时不发通知也不跳（角标、tab 上的状态看得到），转到后台也不补发。
#[test]
#[cfg(target_os = "macos")]
fn agent_notices_wait_for_kelp_to_be_in_the_background() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(true);
    let one = open_fake_tab(&mut app, "exec sleep 30", None);
    let two = open_fake_tab(&mut app, "exec sleep 30", None);
    agent_notices(&mut app);
    report(&mut app, one.pane, AgentState::Done);
    report(&mut app, two.pane, AgentState::Blocked(None));
    assert_eq!(agent_notices(&mut app), []);
    app.set_app_active(false);
    assert_eq!(agent_notices(&mut app), []);
}

/// 同一批里同一个 tab 一个 pane 做完、另一个要权限：只发 Blocked 那一条（要用户动手的优先）。
#[test]
#[cfg(target_os = "macos")]
fn blocked_wins_over_done_within_a_tab() {
    use crate::attention::Notice;
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_app_active(false);
    let tab = open_fake_tab(&mut app, "exec sleep 30", None);
    let other = split_fake(&mut app, tab.tab, "exec sleep 30");
    open_fake_tab(&mut app, "exec sleep 30", None);
    agent_notices(&mut app);
    report(&mut app, tab.pane, AgentState::Done);
    report(&mut app, other.pane, AgentState::Blocked(None));
    let title = app.tab_title(tab.tab);
    assert_eq!(
        agent_notices(&mut app),
        [Some((tab.tab, Notice::Blocked, title)), None]
    );
}

/// 背景不透明度热重载：渲染器、layer 和窗口背景一起在 1 和小于 1 之间来回切，并重画一帧。
/// layer 是真的 CAMetalLayer（不挂在窗口上），opaque 由 wgpu 按 alpha mode 设。回到 1 时晚一帧
/// 切（`going_opaque_draws_one_opaque_frame_before_the_layer_turns_opaque`），这里每次都画两帧再看。
#[test]
#[cfg(target_os = "macos")]
fn background_opacity_reloads_without_restart() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let bg = h
        .app
        .windows
        .view(WIN)
        .unwrap()
        .renderer
        .theme()
        .terminal
        .bg;
    // 渲染器把 alpha 量化到 1/255
    let q = |a: f32| (a * 255.0).round() / 255.0;
    let mut backgrounds = Vec::new();
    drain(&mut h.app, |_| {});
    assert!(h._layer.isOpaque(), "默认 1 时 layer 是 opaque");
    for (opacity, opaque) in [(0.8, false), (1.0, true), (0.5, false)] {
        h.app.config.window.background_opacity = opacity;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
        let mut wanted = Vec::new();
        h.app.take_frames_wanted(&mut wanted);
        assert_eq!(wanted, [WIN], "{opacity}");
        h.app.render(WIN);
        h.app.render(WIN);
        assert_eq!(h._layer.isOpaque(), opaque, "{opacity}");
        let renderer = &h.app.windows.view(WIN).unwrap().renderer;
        assert_eq!(renderer.background_alpha(), q(opacity));
        drain(&mut h.app, |effect| {
            if let Effect::Window(WIN, WindowEffect::SetBackground { rgb, opacity }) = effect {
                backgrounds.push((rgb, opacity));
            }
        });
    }
    let rgb = [bg.r, bg.g, bg.b];
    assert_eq!(backgrounds, [(rgb, q(0.8)), (rgb, 1.0), (rgb, q(0.5))]);

    // 原生全屏或"减少透明度"：退回不透明；期间改配置不切换；恢复后用最新的配置
    let mut sent = Vec::new();
    let mut step = |h: &mut Offscreen, force: Option<bool>, opacity: f32| {
        if let Some(on) = force {
            h.app.set_force_opaque(WIN, on);
        } else {
            h.app.config.window.background_opacity = opacity;
            h.app.apply_config(&reload::Changes {
                window: true,
                ..Default::default()
            });
        }
        h.app.render(WIN);
        h.app.render(WIN);
        drain(&mut h.app, |effect| {
            if let Effect::Window(WIN, WindowEffect::SetBackground { opacity, .. }) = effect {
                sent.push(opacity);
            }
        });
        (
            h._layer.isOpaque(),
            h.app.windows.view(WIN).unwrap().renderer.background_alpha(),
        )
    };
    assert_eq!(step(&mut h, Some(true), 0.0), (true, 1.0));
    assert_eq!(
        step(&mut h, Some(true), 0.0),
        (true, 1.0),
        "没变时不重复切换"
    );
    assert_eq!(step(&mut h, None, 0.7), (true, 1.0), "退回期间改配置");
    assert_eq!(step(&mut h, Some(false), 0.0), (false, q(0.7)));
    assert_eq!(sent, [1.0, q(0.7)]);
    // 别的窗口 id 不管
    h.app.set_force_opaque(WindowId(99), true);
    assert!(!h._layer.isOpaque());

    // 0.999 量化以后是 1：layer、窗口和渲染器都按不透明，和 1 一样，不发窗口背景
    h.app.config.window.background_opacity = 1.0;
    h.app.apply_config(&reload::Changes {
        window: true,
        ..Default::default()
    });
    h.app.render(WIN);
    h.app.render(WIN);
    drain(&mut h.app, |_| {});
    h.app.config.window.background_opacity = 0.999;
    h.app.apply_config(&reload::Changes {
        window: true,
        ..Default::default()
    });
    assert!(h._layer.isOpaque());
    assert_eq!(
        h.app.windows.view(WIN).unwrap().renderer.background_alpha(),
        1.0
    );
    drain(&mut h.app, |effect| {
        assert!(
            !matches!(
                effect,
                Effect::Window(_, WindowEffect::SetBackground { .. })
            ),
            "{effect:?}"
        );
    });

    // 只改了别的 [window] 设置：不再发窗口背景
    h.app.config.window.unfocused_split_opacity = 0.4;
    h.app.apply_config(&reload::Changes {
        window: true,
        ..Default::default()
    });
    drain(&mut h.app, |effect| {
        assert!(
            !matches!(
                effect,
                Effect::Window(_, WindowEffect::SetBackground { .. })
            ),
            "{effect:?}"
        );
    });
}

/// 背景模糊（kelp-render.md §7.7）只在默认背景实际透明时开：配置打开、不透明度小于 1、没有暂时
/// 退回不透明。默认设置一次 SetBackdrop 也不发（前端也就不建这一层），之后只在变化时发。画帧时
/// 才同步。
#[test]
fn background_blur_follows_the_effective_opacity() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let backdrops = |h: &mut Offscreen| {
        // 回到不透明时第二帧才撤模糊
        h.app.render(WIN);
        h.app.render(WIN);
        let mut sent = Vec::new();
        drain(&mut h.app, |effect| {
            if let Effect::Window(WIN, WindowEffect::SetBackdrop { blur, glass }) = effect {
                sent.push((blur, glass));
            }
        });
        sent
    };
    assert_eq!(backdrops(&mut h), []);
    let reload = |h: &mut Offscreen, blur: bool, opacity: f32| {
        h.app.config.window.background_blur = blur;
        h.app.config.window.background_opacity = opacity;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
        backdrops(h)
    };
    assert_eq!(reload(&mut h, true, 1.0), [], "不透明时不模糊");
    assert_eq!(reload(&mut h, true, 0.8), [(true, None)]);
    assert_eq!(reload(&mut h, true, 0.6), [], "没变时不重发");
    h.app.set_force_opaque(WIN, true);
    assert_eq!(backdrops(&mut h), [(false, None)], "全屏、减少透明度");
    h.app.set_force_opaque(WIN, false);
    assert_eq!(backdrops(&mut h), [(true, None)]);
    assert_eq!(reload(&mut h, false, 0.6), [(false, None)]);
}

/// 玻璃侧栏（kelp-render.md §7.7）：设置开着、前端说能用、侧栏展开时，layer 改成非 opaque，玻璃
/// 的 frame 跟着这一帧画的侧栏走（拖到待收起时侧栏往外退），侧栏不画底色。任何一个条件不满足，
/// 都回到纯色侧栏和 opaque 的 layer。opaque 和非 opaque 之间切换时隔一帧实底，并要下一帧。
/// 只在变化时发 SetBackdrop；侧栏在动时 present 走 CA 事务。
#[test]
#[cfg(target_os = "macos")]
fn the_glass_sidebar_follows_the_drawn_strip() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    let strip = h.app.windows.view(WIN).unwrap().chrome.tab_strip;
    assert!(strip.w > 0.0);
    let margin = |r: Rect| Rect {
        w: r.w + GLASS_MARGIN,
        ..r
    };
    let solid = {
        let w = h.app.windows.view(WIN).unwrap();
        chrome_colors(&w.renderer.theme().ui, w.focused, false)
            .tab_bar_bg
            .a
    };
    assert_ne!(solid, 0);
    // 画一帧，返回这一帧发的 SetBackdrop、layer 是否 opaque、侧栏底色的 alpha，以及画完后要不要
    // 下一帧（别的原因也可能要，所以只在切换时检查）
    let step = |h: &mut Offscreen| {
        h.app.take_frames_wanted(&mut Vec::new());
        h.app.render(WIN);
        let mut sent = Vec::new();
        drain(&mut h.app, |effect| {
            if let Effect::Window(WIN, WindowEffect::SetBackdrop { blur, glass }) = effect {
                sent.push((blur, glass));
            }
        });
        let w = h.app.windows.view(WIN).unwrap();
        let bg = w.tab_bar.as_ref().unwrap().colors.tab_bar_bg.a;
        let mut wanted = Vec::new();
        h.app.take_frames_wanted(&mut wanted);
        ((sent, h._layer.isOpaque(), bg), wanted == [WIN])
    };
    // 打开：先切非 opaque、发玻璃，侧栏还是实底；下一帧挖洞
    let turn_on = |h: &mut Offscreen, frame: Rect, case: &str| {
        let (first, again) = step(h);
        assert_eq!(first, (vec![(false, Some(frame))], false, solid), "{case}");
        assert!(again, "{case}");
        assert_eq!(step(h).0, (vec![], false, 0), "{case}");
    };
    // 关掉：先画实底、玻璃留着；下一帧切回 opaque、撤掉玻璃
    let turn_off = |h: &mut Offscreen, case: &str| {
        let (first, again) = step(h);
        assert_eq!(first, (vec![], false, solid), "{case}");
        assert!(again, "{case}");
        assert_eq!(step(h).0, (vec![(false, None)], true, solid), "{case}");
    };
    assert_eq!(step(&mut h).0, (vec![], true, solid), "前端还没说能用");

    h.app.set_glass_available(WIN, true);
    turn_on(&mut h, margin(strip), "能用了");
    assert_eq!(step(&mut h).0, (vec![], false, 0), "没变时不重发");
    assert!(!h._layer.presentsWithTransaction());

    // 拖到待收起：侧栏往外退 50，宽度不变；在动，present 走事务
    ws_mut(&mut h.app).sidebar_collapsing = Some(50.0);
    let out = Rect {
        x: strip.x - 50.0,
        ..strip
    };
    assert_eq!(step(&mut h).0, (vec![(false, Some(margin(out)))], false, 0));
    assert!(h._layer.presentsWithTransaction());
    ws_mut(&mut h.app).sidebar_collapsing = None;
    assert_eq!(
        step(&mut h).0,
        (vec![(false, Some(margin(strip)))], false, 0)
    );
    assert!(!h._layer.presentsWithTransaction());

    // 背景透明：不伸余量，模糊照常
    h.app.config.window.background_blur = true;
    h.app.config.window.background_opacity = 0.8;
    h.app.apply_config(&reload::Changes {
        window: true,
        ..Default::default()
    });
    assert_eq!(step(&mut h).0, (vec![(true, Some(strip))], false, 0));
    h.app.config.window.background_blur = false;
    h.app.config.window.background_opacity = 1.0;
    h.app.apply_config(&reload::Changes {
        window: true,
        ..Default::default()
    });
    assert_eq!(
        step(&mut h).0,
        (vec![(false, Some(margin(strip)))], false, 0)
    );

    // 设置热重载，并要一帧
    let reload = |h: &mut Offscreen, glass: bool| {
        h.app.take_frames_wanted(&mut Vec::new());
        h.app.config.window.sidebar_glass = glass;
        h.app.apply_config(&reload::Changes {
            window: true,
            ..Default::default()
        });
        let mut wanted = Vec::new();
        h.app.take_frames_wanted(&mut wanted);
        assert_eq!(wanted, [WIN], "{glass}");
    };
    reload(&mut h, false);
    turn_off(&mut h, "设置关掉");
    reload(&mut h, true);
    turn_on(&mut h, margin(strip), "设置打开");

    // 收起（直接到位）、展开
    h.app.set_reduce_motion(true);
    h.app.perform(WIN, Action::ToggleSidebar);
    turn_off(&mut h, "收起");
    h.app.perform(WIN, Action::ToggleSidebar);
    turn_on(&mut h, margin(strip), "展开");

    // "减少透明度"：前端说不能用了。画帧之外只要求重画，等画帧时按那一帧的布局同步
    h.app.set_glass_available(WIN, false);
    assert!(h.app.windows.view(WIN).unwrap().glass.is_some());
    turn_off(&mut h, "减少透明度");
    h.app.set_glass_available(WIN, true);
    turn_on(&mut h, margin(strip), "恢复");

    // 关到一半又打开：layer 还是非 opaque，直接挖洞
    h.app.set_glass_available(WIN, false);
    assert_eq!(step(&mut h).0, (vec![], false, solid));
    h.app.set_glass_available(WIN, true);
    assert_eq!(step(&mut h).0, (vec![], false, 0));

    // 上方布局没有侧栏
    h.app.config.window.tab_position = TabPlacement::Top;
    h.app.apply_config(&reload::Changes {
        window: true,
        ..Default::default()
    });
    turn_off(&mut h, "上方布局");
}

/// 玻璃侧栏开着时，画帧把侧栏挖空：侧栏里没画东西的地方全透明，网格照样不透明。关掉后侧栏
/// 回到实底。换成离屏渲染器才读得回像素。
#[test]
#[cfg(target_os = "macos")]
fn the_glass_sidebar_is_cut_out_of_the_frame() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    let cfg = crate::setup::render_config(&h.app.config);
    let w = h.app.windows.view_mut(WIN).unwrap();
    w.renderer = Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        (1000, 600),
        1.0,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap();
    h.app.fonts_changed(WIN);
    let (strip, grid) = {
        let c = &h.app.windows.view(WIN).unwrap().chrome;
        (c.tab_strip, c.grid)
    };
    // 侧栏底部的正中（只有一个 tab，那里没有内容），和网格的正中
    let points = [
        (strip.x + strip.w / 2.0, strip.y + strip.h - 10.0),
        (grid.x + grid.w / 2.0, grid.y + grid.h / 2.0),
    ];
    let alphas = |h: &mut Offscreen| {
        h.app.render(WIN);
        let (width, _, px) = h
            .app
            .windows
            .view(WIN)
            .unwrap()
            .renderer
            .read_offscreen()
            .unwrap();
        points.map(|(x, y)| px[(y as usize * width as usize + x as usize) * 4 + 3])
    };
    assert_eq!(alphas(&mut h), [255, 255]);
    h.app.set_glass_available(WIN, true);
    // 第一帧先切非 opaque，侧栏还是实底
    assert_eq!(alphas(&mut h), [255, 255]);
    assert_eq!(alphas(&mut h), [0, 255]);
    h.app.set_glass_available(WIN, false);
    assert_eq!(alphas(&mut h), [255, 255]);
    assert_eq!(alphas(&mut h), [255, 255]);
}

/// 分屏以后每个 pane 按自己在布局里的矩形 resize，画帧时画出两个 pane 和一条分隔线。
#[test]
#[cfg(target_os = "macos")]
fn split_panes_are_sized_by_their_rects() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
    h.app.render(WIN);
    let whole = h.app.windows.view(WIN).unwrap().grid.current();
    let last_size = |fake: &FakeTab| {
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|c| match c {
                crate::fake_core::Call::Resize(size) => Some(*size),
                _ => None,
            })
    };
    let (l, r) = (last_size(&left).unwrap(), last_size(&right).unwrap());
    assert_eq!((l.rows, r.rows), (whole.rows, whole.rows));
    assert!(
        l.cols >= MIN_PANE_COLUMNS && r.cols >= MIN_PANE_COLUMNS,
        "{l:?} {r:?}"
    );
    assert!(l.cols + r.cols <= whole.cols, "{l:?} {r:?} in {whole:?}");
    assert!(l.cols.abs_diff(r.cols) <= 1, "halves: {l:?} {r:?}");
    let w = h.app.windows.view(WIN).unwrap();
    assert_eq!(w.split_layout.panes.len(), 2);
    assert_eq!(w.split_layout.dividers.len(), 1);
    // 放大：只画焦点 pane，占满整个区域
    h.app.perform(WIN, Action::ZoomPane);
    h.app.render(WIN);
    assert_eq!(last_size(&right).unwrap().cols, whole.cols);
    let w = h.app.windows.view(WIN).unwrap();
    assert_eq!(w.split_layout.panes.len(), 1);
}

#[test]
#[cfg(target_os = "macos")]
fn frame_requests_name_their_window() {
    let clip = clipboard();
    let h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.redraw(WIN);
    h.app.redraw(WIN);
    let mut wanted = Vec::new();
    h.app.take_frames_wanted(&mut wanted);
    assert_eq!(wanted, [WIN], "requested twice, drawn once");
    wanted.clear();
    h.app.take_frames_wanted(&mut wanted);
    assert_eq!(wanted, [], "taken once");
}

/// 侧栏滑进滑出：切换时网格马上 resize 到最终尺寸，PTY 只收到一次，动画中途只平移，每帧
/// 再要一帧；放完后按最终的布局画、不再要帧。还在滑时再按一次，从当前位置往回滑；系统开了
/// 减弱动态效果时直接到位。
#[test]
#[cfg(target_os = "macos")]
fn the_sidebar_slides_with_one_resize() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let resizes = || {
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| matches!(c, crate::fake_core::Call::Resize(_)))
            .count()
    };
    let frame_wanted = |app: &Session| {
        let mut wins = Vec::new();
        app.take_frames_wanted(&mut wins);
        !wins.is_empty()
    };
    let pane_x = |app: &Session| {
        let w = app.windows.view(WIN).unwrap();
        w.split_layout.rect_of(fake.pane).unwrap().x
    };
    // 先把字形画好：字形还在 worker 里时渲染器也会要下一帧，和动画要的分不开。
    let settle = |app: &mut Session| {
        for _ in 0..100 {
            app.render(WIN);
            if !frame_wanted(app) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("frames never settled");
    };
    settle(&mut h.app);
    let before = resizes();
    let open_x = pane_x(&h.app);
    assert!(open_x > 100.0, "{open_x}");

    // 收起：网格马上是最终尺寸（左侧布局收起后从 x 0 开始），画出来的还在侧栏右边。
    h.app.perform(WIN, Action::ToggleSidebar);
    // 切换本身要的那一帧先收掉，下面看的是画完这一帧以后动画自己要的。
    assert!(frame_wanted(&h.app));
    h.app.render(WIN);
    assert_eq!(resizes(), before + 1);
    assert!(ws(&h.app).sidebar_anim.is_some());
    let w = h.app.windows.view(WIN).unwrap();
    assert_eq!(w.chrome.grid.x, 0.0, "hit tests use the final layout");
    let x = pane_x(&h.app);
    assert!(x > 0.0 && x <= open_x, "{x}");
    assert!(
        frame_wanted(&h.app),
        "asks for the next frame while sliding"
    );
    // display link 那条路：画完一帧时取走的是同一个标志，取走以后不再列进 take_frames_wanted。
    let id = h.app.windows.view(WIN).unwrap().id;
    h.app.render(WIN);
    assert!(
        !h.app.take_frame_wanted(WindowId(id.0 + 1)),
        "another window"
    );
    assert!(h.app.take_frame_wanted(id), "the next vsync draws again");
    assert!(!frame_wanted(&h.app), "taken, no REQUEST_FRAME");
    assert!(!h.app.take_frame_wanted(id));

    // 中途再按：从当前位置往回走，不跳到收起的那一端再出发。
    let now = Instant::now();
    let shown = ws(&h.app).sidebar_anim.unwrap().shown(now);
    h.app.perform(WIN, Action::ToggleSidebar);
    let back = ws(&h.app).sidebar_anim.unwrap();
    assert!((back.shown(now) - shown).abs() < 0.05, "{shown}");
    assert!(!back.finished(now));

    // 放完：清掉动画，按最终的布局画，不再要帧；PTY 一共 resize 两次（两次切换各一次）。
    let done = now + crate::sidebar_anim::DURATION;
    assert!(h.app.sliding_chrome(WIN, done).is_none());
    assert!(ws(&h.app).sidebar_anim.is_none());
    // tick 里应用新网格时会要一帧，先收掉。
    h.app.tick(Instant::now());
    frame_wanted(&h.app);
    h.app.render(WIN);
    assert_eq!(pane_x(&h.app), open_x);
    assert!(!frame_wanted(&h.app));
    assert_eq!(resizes(), before + 2);

    // 减弱动态效果：直接到位。
    h.app.set_reduce_motion(true);
    h.app.perform(WIN, Action::ToggleSidebar);
    assert!(ws(&h.app).sidebar_anim.is_none());
    frame_wanted(&h.app);
    h.app.render(WIN);
    assert_eq!(pane_x(&h.app), 0.0);
    assert!(!frame_wanted(&h.app));
    assert_eq!(resizes(), before + 3);
}

/// 滑动中途网格的位置：左侧布局的 x、y 都在两端之间走（y 不在第一帧就跳到终点）；右侧
/// 布局网格的 x、y 都不动，侧栏盖在网格上滑。大小一直是终点的。
#[test]
#[cfg(target_os = "macos")]
fn the_grid_moves_smoothly_while_the_sidebar_slides() {
    let between = |v: f32, a: f32, b: f32| a.min(b) < v && v < a.max(b);
    for placement in [TabPlacement::Left, TabPlacement::Right] {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = placement;
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        let grid = |app: &Session| app.windows.view(WIN).unwrap().chrome.grid;
        for collapse in [true, false] {
            let case = format!("{placement:?} collapse {collapse}");
            let from = grid(&h.app);
            let t0 = Instant::now();
            h.app.perform(WIN, Action::ToggleSidebar);
            assert_eq!(ws(&h.app).sidebar.collapsed, collapse, "{case}");
            let to = grid(&h.app);
            let half = crate::sidebar_anim::DURATION / 2;
            let mid = h.app.sliding_chrome(WIN, t0 + half).expect(&case).grid;
            assert_eq!((mid.w, mid.h), (to.w, to.h), "{case}");
            if placement == TabPlacement::Left {
                assert_ne!(from.y, to.y, "{case}");
                assert!(between(mid.y, from.y, to.y), "{case}: {mid:?}");
                assert!(between(mid.x, from.x, to.x), "{case}: {mid:?}");
            } else {
                assert_eq!((from.x, from.y), (to.x, to.y), "{case}");
                assert_eq!((mid.x, mid.y), (to.x, to.y), "{case}");
            }
            // 放完：清掉动画，下一次切换从头开始。
            assert!(h.app.sliding_chrome(WIN, t0 + 4 * half).is_none(), "{case}");
        }
    }
}

/// 侧栏还在滑时按住终点布局的分隔条：动画停在终点，拖动从那里开始。
#[test]
#[cfg(target_os = "macos")]
fn pressing_the_grip_while_sliding_starts_a_drag() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    // 先直接收起（减弱动态效果），再展开：展开的动画还在放。
    h.app.set_reduce_motion(true);
    h.app.perform(WIN, Action::ToggleSidebar);
    assert!(ws(&h.app).sidebar.collapsed);
    h.app.set_reduce_motion(false);
    h.app.perform(WIN, Action::ToggleSidebar);
    assert!(ws(&h.app).sidebar_anim.is_some());
    let g = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).grip
    };
    assert!(g.w > 0.0);
    let at = (f64::from(g.x + g.w / 2.0), f64::from(g.y + g.h / 2.0));
    h.app.pointer_moved(WIN, at);
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
    assert!(ws(&h.app).sidebar_anim.is_none());
    assert!(ws(&h.app).sidebar_drag.is_some());
}

/// 拖分隔条过了收起的界线：先是待收起（宽度停在最小值、网格不 resize、侧栏压暗），松手才
/// 收起，从松手时画的位置滑过去；拖回界线以内就取消。失焦按没收起处理，停在最小宽度；减弱
/// 动态效果时松手直接到位。
#[test]
#[cfg(target_os = "macos")]
fn dragging_past_the_threshold_collapses_on_release() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.toml");
    app.state_path = Some(path.clone());
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let resizes = || {
        fake.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| matches!(c, crate::fake_core::Call::Resize(_)))
            .count()
    };
    let move_to = |app: &mut Session, x: f32| {
        app.pointer_moved(WIN, (f64::from(x), 300.0));
    };
    let press = |app: &mut Session, pressed| {
        app.mouse_button(WIN, Some(kelp_core::MouseButton::Left), pressed, None);
    };
    // 在分隔条上按下，拖到最窄（还没过界）。
    let grab = |app: &mut Session| {
        let g = {
            let w = app.windows.view(WIN).unwrap();
            ws(app).tab_layout(w).grip
        };
        assert!(g.w > 0.0);
        app.pointer_moved(
            WIN,
            (f64::from(g.x + g.w / 2.0), f64::from(g.y + g.h / 2.0)),
        );
        press(app, true);
        move_to(app, 150.0);
        assert_eq!(
            ws(app).sidebar,
            SidebarState::new(chrome::MIN_SIDEBAR, false)
        );
        assert_eq!(ws(app).sidebar_collapsing, None);
        app.render(WIN);
    };
    let start = ws(&h.app).sidebar;
    grab(&mut h.app);
    let before = resizes();

    // 过界：不收起、不 resize，处在待收起；画出来的边缘比最小宽度再往里退一点。宽度没变，
    // 也要重画出提示。
    let frame_wanted = |app: &Session| {
        let mut wins = Vec::new();
        app.take_frames_wanted(&mut wins);
        !wins.is_empty()
    };
    frame_wanted(&h.app);
    move_to(&mut h.app, 60.0);
    assert!(frame_wanted(&h.app));
    assert_eq!(
        ws(&h.app).sidebar,
        SidebarState::new(chrome::MIN_SIDEBAR, false)
    );
    let over = ws(&h.app).sidebar_collapsing.expect("collapsing");
    assert!(over > 0.0, "{over}");
    assert!(h.app.tab_bar_model(ws(&h.app)).collapsing_sidebar);
    h.app.render(WIN);
    assert_eq!(resizes(), before);
    let drawn = h
        .app
        .sliding_chrome(WIN, Instant::now())
        .expect("drawn sliding");
    let edge = drawn.tab_strip.x + drawn.tab_strip.w;
    assert!((edge - (chrome::MIN_SIDEBAR - over)).abs() <= 1.0, "{edge}");

    // 拖回界线以内：取消，按真实的布局画。
    move_to(&mut h.app, 150.0);
    assert_eq!(ws(&h.app).sidebar_collapsing, None);
    assert!(!h.app.tab_bar_model(ws(&h.app)).collapsing_sidebar);
    assert!(h.app.sliding_chrome(WIN, Instant::now()).is_none());

    // 再过界后松手：收起（宽度回到按下时的），从松手时画的位置滑过去，PTY 只 resize 一次。
    move_to(&mut h.app, 60.0);
    let shown = (chrome::MIN_SIDEBAR - over) / chrome::MIN_SIDEBAR;
    let now = Instant::now();
    press(&mut h.app, false);
    assert_eq!(ws(&h.app).sidebar, SidebarState::new(start.width, true));
    assert_eq!(ws(&h.app).sidebar_collapsing, None);
    let anim = ws(&h.app).sidebar_anim.expect("collapse animation");
    assert!((anim.shown(now) - shown).abs() < 0.05, "{shown}");
    assert!(state_file::load(&path).sidebar_collapsed);
    assert_eq!(state_file::load(&path).sidebar_width, Some(start.width));
    h.app.render(WIN);
    assert_eq!(resizes(), before + 1);

    // 拖到待收起时失焦：不收起，停在最小宽度。
    h.app.set_reduce_motion(true);
    h.app.perform(WIN, Action::ToggleSidebar);
    assert!(!ws(&h.app).sidebar.collapsed);
    grab(&mut h.app);
    move_to(&mut h.app, 60.0);
    assert!(ws(&h.app).sidebar_collapsing.is_some());
    h.app.focus_changed(WIN, false);
    assert_eq!(
        ws(&h.app).sidebar,
        SidebarState::new(chrome::MIN_SIDEBAR, false)
    );
    assert_eq!(ws(&h.app).sidebar_collapsing, None);
    assert!(ws(&h.app).sidebar_anim.is_none());
    assert_eq!(
        state_file::load(&path).sidebar_width,
        Some(chrome::MIN_SIDEBAR)
    );

    // 减弱动态效果：松手直接收起，没有动画。
    h.app.focus_changed(WIN, true);
    grab(&mut h.app);
    move_to(&mut h.app, 60.0);
    press(&mut h.app, false);
    assert!(ws(&h.app).sidebar.collapsed);
    assert!(ws(&h.app).sidebar_anim.is_none());

    // 待收起时按 ⌃⌘S：等于松手，收起，宽度回到按下时的值（不是拖到的最小宽度）；再展开
    // 时不带着提示。
    h.app.set_sidebar(WIN, SidebarState::new(300.0, false));
    grab(&mut h.app);
    move_to(&mut h.app, 60.0);
    h.app.perform(WIN, Action::ToggleSidebar);
    assert_eq!(ws(&h.app).sidebar, SidebarState::new(300.0, true));
    assert_eq!(ws(&h.app).sidebar_collapsing, None);
    assert_eq!(state_file::load(&path).sidebar_width, Some(300.0));
    h.app.perform(WIN, Action::ToggleSidebar);
    assert_eq!(ws(&h.app).sidebar, SidebarState::new(300.0, false));
    assert!(!h.app.tab_bar_model(ws(&h.app)).collapsing_sidebar);
    assert!(h.app.sliding_chrome(WIN, Instant::now()).is_none());

    // 拖到待收起时配置热重载把 tab 换到上方：按取消处理，松手也不收起。
    grab(&mut h.app);
    move_to(&mut h.app, 60.0);
    h.app.config.window.tab_position = TabPlacement::Top;
    h.app.relayout_if_changed(WIN);
    assert_eq!(ws(&h.app).sidebar_collapsing, None);
    assert!(ws(&h.app).sidebar_drag.is_none());
    press(&mut h.app, false);
    assert_eq!(
        ws(&h.app).sidebar,
        SidebarState::new(chrome::MIN_SIDEBAR, false)
    );
    assert!(!state_file::load(&path).sidebar_collapsed);
}

/// 换成上方布局：侧栏没了，动画马上清掉，不等下一帧。
#[test]
#[cfg(target_os = "macos")]
fn moving_the_tabs_to_the_top_drops_the_animation() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.perform(WIN, Action::ToggleSidebar);
    assert!(ws(&h.app).sidebar_anim.is_some());
    h.app.config.window.tab_position = TabPlacement::Top;
    h.app.relayout_if_changed(WIN);
    assert!(ws(&h.app).sidebar_anim.is_none());
}

/// 菜单的 Enter/Exit Full Screen 照前端推来的标题栏几何回答；没有窗口时不算全屏。
#[test]
#[cfg(target_os = "macos")]
fn full_screen_follows_the_pushed_titlebar() {
    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    assert!(!app.command_state(Some(WIN)).is_full_screen());
    let mut h = offscreen(app);
    for fullscreen in [true, false] {
        h.app.set_titlebar(
            WIN,
            TitlebarMetrics {
                fullscreen,
                ..TitlebarMetrics::default()
            },
        );
        assert_eq!(h.app.command_state(Some(WIN)).is_full_screen(), fullscreen);
    }
}

/// Shift+点击扩不扩选区，现问内核，不看上一帧的快照：单击用 Arm 清掉了旧选区、下一帧还没
/// 画出来时又 Shift+点击，要重新 Arm，不能发 Update 让还没生效的起点生效。
#[test]
#[cfg(target_os = "macos")]
fn shift_click_asks_the_core_whether_there_is_a_selection() {
    use crate::fake_core::Call;
    use kelp_core::SelectOp;

    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    let mut h = offscreen_at(app, (800, 500), 1.0);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
    let (x, y) = (grid.x + 20.0, grid.y + grid.h / 2.0);
    // 上一帧画的时候有选区。
    *fake.selection.lock().unwrap() = Some("picked".into());
    *fake.span.lock().unwrap() = Some(kelp_core::SelectionSpan {
        start: kelp_core::ViewPoint { col: 0, row: 0 },
        end: kelp_core::ViewPoint { col: 4, row: 0 },
        rectangular: false,
    });
    h.app.render(WIN);
    // 单击把它清掉了（假内核不管 Arm，这里手动清），快照还是上一帧的。
    clicks_at(&mut h.app, (x, y), Some(1));
    *fake.selection.lock().unwrap() = None;
    fake.calls.lock().unwrap().clear();
    h.app.set_modifiers(kelp_core::Modifiers::SHIFT);
    clicks_at(&mut h.app, (x + 40.0, y), Some(1));
    let calls = pointer_calls(&fake);
    assert!(
        matches!(calls.as_slice(), [Call::Select(SelectOp::Arm { .. })]),
        "{calls:?}"
    );

    // 内核里有选区：照常扩展。
    *fake.selection.lock().unwrap() = Some("picked".into());
    fake.calls.lock().unwrap().clear();
    clicks_at(&mut h.app, (x + 80.0, y), Some(1));
    let calls = pointer_calls(&fake);
    assert!(
        matches!(calls.as_slice(), [Call::Select(SelectOp::Update { .. })]),
        "{calls:?}"
    );
}

/// 侧栏还在滑时（[`SidebarAnim`]）tab 画在半路，输入框只能按最终位置摆，下一帧就因为
/// 标题挪了位置被提交：不开始。滑完就能改，之后照常画帧也不提交。拖分隔条到了待收起时
/// 也一样。
#[test]
#[cfg(target_os = "macos")]
fn renaming_waits_for_the_sidebar_to_stop_sliding() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    h.app.set_reduce_motion(true);
    h.app.perform(WIN, Action::ToggleSidebar);
    h.app.render(WIN);
    edits(&mut h.app);

    // 展开（收起时 tab 不露出来，本来就不开始）。
    h.app.set_reduce_motion(false);
    h.app.perform(WIN, Action::ToggleSidebar);
    assert!(ws(&h.app).sidebar_anim.is_some());
    h.app.begin_rename(tab);
    assert_eq!(edits(&mut h.app), []);
    assert_eq!(ws(&h.app).renaming_tab(), None);

    let done = Instant::now() + crate::sidebar_anim::DURATION;
    assert!(h.app.sliding_chrome(WIN, done).is_none());
    let id = begin(&mut h.app, tab);
    h.app.render(WIN);
    assert_eq!(edits(&mut h.app), []);
    assert_eq!(ws(&h.app).renaming_tab(), Some(tab));
    h.app
        .main_message(MainMsg::InlineEditEnded { id, text: None });

    // 拖分隔条到了待收起：侧栏的边缘往里退了一截，tab 也不在最终的位置上。
    ws_mut(&mut h.app).sidebar_collapsing = Some(10.0);
    h.app.begin_rename(tab);
    assert_eq!(edits(&mut h.app), []);
    assert_eq!(ws(&h.app).renaming_tab(), None);
    ws_mut(&mut h.app).sidebar_collapsing = None;
    begin(&mut h.app, tab);
}

/// Native：网格铺满 view，不画 tab 栏（没有 spinner 要的帧），标题栏几何不算数，
/// 最小尺寸只算网格。
#[test]
#[cfg(target_os = "macos")]
fn native_chrome_gives_the_whole_view_to_the_grid() {
    let mut h = native_window(TabPlacement::Left);
    h.app.set_titlebar(
        WIN,
        TitlebarMetrics {
            height: 40.0,
            ..TitlebarMetrics::default()
        },
    );
    assert!(!h.app.command_state(Some(WIN)).is_full_screen());
    // 几何不用，全屏状态照记（菜单标题按它显示）。
    h.app.set_titlebar(
        WIN,
        TitlebarMetrics {
            height: 28.0,
            fullscreen: true,
            ..TitlebarMetrics::default()
        },
    );
    assert!(h.app.command_state(Some(WIN)).is_full_screen());
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let w = h.app.windows.view(WIN).unwrap();
    assert_eq!(w.chrome.grid, Rect::new(0.0, 0.0, 1000.0, 600.0));
    assert!(w.chrome.sidebar.is_none() && w.chrome.drag.is_empty());
    assert!(w.tab_ui.is_empty(), "no tab bar drawn");
    assert_eq!(w.tab_bar, None);
    assert!(h.app.tab_bar_hit(WIN, (10.0, 10.0)).is_none());
    let (min_w, min_h) = min_window_size(w);
    assert!(min_w > 0.0 && min_h > 0.0);
    assert_eq!(
        min_w, w.chrome_input.min_grid_width,
        "no sidebar in the minimum"
    );
    assert_eq!(
        chrome::min_size(&w.chrome_input, min_h).0,
        min_w + chrome::SQUEEZED_SIDEBAR,
        "drawn chrome would add the squeezed sidebar"
    );
}
