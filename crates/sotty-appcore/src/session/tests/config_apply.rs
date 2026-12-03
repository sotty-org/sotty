use super::*;

#[test]
fn config_problems_are_listed_cleaned_and_capped() {
    let problems: Vec<String> = (0..10).map(|i| format!("problem {i}\u{202E}")).collect();
    let detail = config_problem_detail(&problems, Some(STARTUP_CLOSING));
    assert!(detail.starts_with("problem 0\nproblem 1\n"), "{detail}");
    assert!(!detail.contains('\u{202E}'));
    assert!(!detail.contains("problem 8"));
    assert!(detail.contains("and 2 more"));
    assert!(detail.ends_with(STARTUP_CLOSING));
}

/// 结语另起一段；没有问题时不出现结语。
#[test]
fn the_closing_is_a_separate_paragraph() {
    let detail = config_problem_detail(&["bad".into()], Some(KEPT_PREVIOUS));
    assert_eq!(detail, format!("bad\n\n{KEPT_PREVIOUS}"));
    assert_eq!(config_problem_detail(&[], Some(KEPT_PREVIOUS)), "");
    assert_eq!(config_problem_detail(&["bad".into()], None), "bad");
}

pub(super) fn problem_report(problems: &[&str], kind: ReportKind) -> ProblemReport {
    ProblemReport {
        problems: problems.iter().map(|p| p.to_string()).collect(),
        closing: None,
        kind,
    }
}

pub(super) const AUTO: ReportKind = ReportKind::Reload { manual: false };
const MANUAL: ReportKind = ReportKind::Reload { manual: true };

/// 后台算完得晚的旧报告直接丢掉，最新的那次照常提示；同一次不会结束两次。
#[test]
fn a_superseded_report_is_dropped() {
    let mut notices = ProblemNotices::new(Vec::new());
    let old = notices.begin(AUTO).generation;
    let new = notices.begin(AUTO).generation;
    assert_eq!(
        notices.finish(old, problem_report(&["old"], AUTO), &[]),
        None
    );
    assert_eq!(
        notices.finish(new, problem_report(&["new"], AUTO), &[]),
        Some("new".to_owned())
    );
    assert_eq!(
        notices.finish(new, problem_report(&["new"], AUTO), &[]),
        None
    );
    // 被丢掉的那次没有记成报过。
    assert_eq!(notices.reported, ["new"]);
}

/// 启动报告还在后台时配置文件变了：启动时就有的问题照样提示，不因为"已经报过"被吞掉。
#[test]
fn a_startup_report_taken_over_by_a_reload_still_shows() {
    let mut notices = ProblemNotices::new(vec!["bad".to_owned()]);
    let _startup = notices.begin(ReportKind::Startup).generation;
    let reload = notices.begin(AUTO).generation;
    assert_eq!(
        notices.finish(reload, problem_report(&["bad"], AUTO), &[]),
        Some("bad".to_owned())
    );
    // 之后的自动重载按重载的规则：问题没变就不弹。
    let next = notices.begin(AUTO).generation;
    assert_eq!(
        notices.finish(next, problem_report(&["bad"], AUTO), &[]),
        None
    );
}

/// 手动 Reload 还在后台时又来了一次自动重载：仍按手动提示（问题没变也提示）。
#[test]
fn a_manual_reload_taken_over_by_an_automatic_one_still_shows() {
    let mut notices = ProblemNotices::new(vec!["bad".to_owned()]);
    let _manual = notices.begin(MANUAL).generation;
    let auto = notices.begin(AUTO).generation;
    assert_eq!(
        notices.finish(auto, problem_report(&["bad"], AUTO), &[]),
        Some("bad".to_owned())
    );
}

/// 报告在后台时系统换了明暗：结束时接上的是换过之后的主题问题，换明暗记下的不会被晚到的
/// 结果盖掉。
#[test]
fn a_late_report_uses_the_theme_problems_of_its_finish() {
    let mut notices = ProblemNotices::new(Vec::new());
    let old_theme = vec!["theme light missing".to_owned()];
    let new_theme = vec!["theme dark missing".to_owned()];
    let generation = notices.begin(AUTO).generation;
    notices.replace_theme(&old_theme, &new_theme);
    notices.finish(generation, problem_report(&["font"], AUTO), &new_theme);
    assert_eq!(notices.reported, ["font", "theme dark missing"]);
    // 下次重载问题没变：不弹。
    let next = notices.begin(AUTO).generation;
    assert_eq!(
        notices.finish(next, problem_report(&["font"], AUTO), &new_theme),
        None
    );
}

/// 启动报告还没结束时来了一次没换字体的重载：启动时装不上的字体改用渲染器现在的，不丢。
/// 自己带了字体问题的重载、不是取代启动报告的，都用自己的。
#[test]
fn a_reload_taking_over_startup_brings_the_current_missing_fonts() {
    let current = || vec!["No Such Font".to_owned()];
    let mut notices = ProblemNotices::new(Vec::new());
    let startup = notices.begin(ReportKind::Startup);
    assert!(!startup.takes_over_startup);
    assert_eq!(startup.missing_fonts(vec![], current), Vec::<String>::new());

    let reload = notices.begin(AUTO);
    assert!(reload.takes_over_startup);
    assert_eq!(reload.missing_fonts(vec![], current), ["No Such Font"]);
    let own = vec!["Other Font".to_owned()];
    assert_eq!(reload.missing_fonts(own.clone(), current), own);
    // 又被一次重载取代：仍然带上。
    let again = notices.begin(AUTO);
    assert!(again.takes_over_startup);
    notices.finish(again.generation, problem_report(&[], AUTO), &[]);
    // 启动报告结束以后的重载按自己的。
    let later = notices.begin(AUTO);
    assert!(!later.takes_over_startup);
    assert_eq!(later.missing_fonts(vec![], current), Vec::<String>::new());
}

/// 取代了启动报告的重载：按启动的规则提示，但截断按重载（启动时读配置已经截过，重载的
/// 问题只在这里截）。
#[test]
fn a_reload_taking_over_startup_is_capped_like_a_reload() {
    let many: Vec<String> = (0..30).map(|i| format!("problem {i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let mut notices = ProblemNotices::new(Vec::new());
    notices.begin(ReportKind::Startup);
    let reload = notices.begin(AUTO).generation;
    let detail = notices
        .finish(reload, problem_report(&many, AUTO), &[])
        .unwrap();
    // 截到 16 条（15 条加 "and 15 more problems"），提示里显示 8 条，再说还有 8 条。
    assert!(detail.ends_with("\nand 8 more"), "{detail}");
}

/// 没有待结束的报告时系统换了明暗：报过的问题里换掉主题那部分，之后问题没变的自动
/// 重载不弹。
#[test]
fn an_appearance_change_between_reports_keeps_quiet_reloads_quiet() {
    let light = vec!["theme light missing".to_owned()];
    let dark = vec!["theme dark missing".to_owned()];
    let mut notices = ProblemNotices::new(Vec::new());
    let first = notices.begin(AUTO).generation;
    assert_eq!(
        notices.finish(first, problem_report(&["font"], AUTO), &light),
        Some("font\ntheme light missing".to_owned())
    );
    notices.replace_theme(&light, &dark);
    assert_eq!(notices.reported, ["font", "theme dark missing"]);
    let next = notices.begin(AUTO).generation;
    assert_eq!(
        notices.finish(next, problem_report(&["font"], AUTO), &dark),
        None
    );
}

/// 起不了后台线程：不猜名，照样把装不上的字体报上去；起得来时交给线程，这里不结束报告。
#[test]
fn font_problems_are_reported_without_the_thread_too() {
    let missing = vec!["No Such Font 13".to_owned()];
    let report = problem_report(&["bad"], ReportKind::Startup);
    let failed = with_font_problems(
        report.clone(),
        missing.clone(),
        missing[0].clone(),
        Vec::new,
        |_job| Err(std::io::Error::other("no threads")),
    )
    .unwrap();
    assert_eq!(
        failed.problems,
        ["bad", "Font not found: No Such Font 13, using Menlo"]
    );
    let mut handed = None;
    let started = with_font_problems(report, missing, "x".into(), Vec::new, |job| {
        handed = Some(job);
        Ok(())
    });
    assert!(started.is_none());
    assert!(handed.is_some());
}

/// 后台线程上的那份活：列已安装的字体用来猜名；列字体时 panic 不能把报告丢掉，退回不带
/// 猜名的说明（`with_font_problems` 里的 catch_unwind）。
#[test]
fn the_font_job_hints_and_survives_a_panicking_font_list() {
    let missing = vec!["Menlo 13".to_owned()];
    let report = problem_report(&["bad"], ReportKind::Startup);
    let job = |installed: fn() -> Vec<String>| {
        let mut handed = None;
        let started = with_font_problems(
            report.clone(),
            missing.clone(),
            "Menlo 13".into(),
            installed,
            |job| {
                handed = Some(job);
                Ok(())
            },
        );
        assert!(started.is_none());
        handed.expect("handed to the thread")()
    };
    let menlo = || vec!["Menlo".to_owned()];
    assert_eq!(
        job(menlo).problems,
        [
            "bad",
            "Font not found: Menlo 13, using Menlo. Font names don't include a size; try \"Menlo\""
        ]
    );
    let panics = || -> Vec<String> { panic!("listing fonts failed") };
    assert_eq!(
        job(panics).problems,
        ["bad", "Font not found: Menlo 13, using Menlo"]
    );
}

/// 配置里写了没装的字体：主字体说明改用了 Menlo，回退列表里的说明跳过了。
#[test]
fn missing_fonts_become_problems() {
    let none = Vec::new;
    let missing = ["maple mono nf cn".to_owned(), "No Such Symbols".to_owned()];
    assert_eq!(
        font_problems(&missing, "Maple Mono NF CN", none),
        [
            "Font not found: maple mono nf cn, using Menlo",
            "Fallback font not found: No Such Symbols, skipped"
        ]
    );
    // 没有字体装不上时不去列已安装的字体。
    let unused = || -> Vec<String> { panic!("listed installed fonts") };
    assert!(font_problems(&[], "Menlo", unused).is_empty());
    // 复查发现：同一个字体既是 family 又在回退列表里，只有第一条说改用 Menlo。
    let twice = ["Maple".to_owned(), "maple".to_owned()];
    assert_eq!(
        font_problems(&twice, "Maple", none),
        [
            "Font not found: Maple, using Menlo",
            "Fallback font not found: maple, skipped"
        ]
    );
    // 只缺字体时也有内容可显示。
    let detail = config_problem_detail(
        &font_problems(&missing[1..], "Menlo", none),
        Some(STARTUP_CLOSING),
    );
    assert!(
        detail.starts_with("Fallback font not found: No Such Symbols"),
        "{detail}"
    );
}

/// 找不到的字体名带字号、只写了族名前面一段时，提示接在说明后面；主字体和回退字体都有。
#[test]
fn missing_fonts_get_hints() {
    let installed = || {
        [
            "Menlo",
            "Maple Mono NF CN",
            "Maple Mono NF",
            "PingFang SC",
            "Maple Mono NF",
        ]
        .map(String::from)
        .to_vec()
    };
    let missing = [
        "Maple Mono NF CN Medium 13".to_owned(),
        "maple mono".to_owned(),
        "苹方-简".to_owned(),
    ];
    assert_eq!(
        font_problems(&missing, "Maple Mono NF CN Medium 13", installed),
        [
            "Font not found: Maple Mono NF CN Medium 13, using Menlo. \
                 Font names don't include a size; try \"Maple Mono NF CN Medium\"",
            "Fallback font not found: maple mono, skipped. \
                 Installed families starting with \"maple mono\": \"Maple Mono NF\", \"Maple Mono NF CN\"",
            "Fallback font not found: 苹方-简, skipped",
        ]
    );
}

#[test]
fn font_hints() {
    let installed: Vec<String> = [
        "Menlo",
        "Maple Mono",
        "Maple Mono NF CN",
        "Maple Mono NF",
        "Maple Mono CN",
        "Maple Mono Normal NF",
        "MapleMonoX",
        "PingFang SC",
    ]
    .map(String::from)
    .to_vec();
    let hint = |name| font_hint(name, &installed);
    let size = |rest| Some(format!("Font names don't include a size; try \"{rest}\""));
    let starting = |name, list| {
        Some(format!(
            "Installed families starting with \"{name}\": {list}"
        ))
    };
    // 带字号：去掉后是族名，或者族名加字重，才建议去掉字号。
    assert_eq!(hint("Menlo 13"), size("Menlo"));
    assert_eq!(hint("menlo 13"), size("menlo"));
    assert_eq!(
        hint("Maple Mono NF CN Medium 12.5"),
        size("Maple Mono NF CN Medium")
    );
    assert_eq!(hint(" Menlo  13 "), size("Menlo"));
    // 族名本身装了，哪怕还有更长的族名以它开头。
    assert_eq!(hint("Maple Mono NF 13"), size("Maple Mono NF"));
    // 去掉字号后没装：按前缀找；什么也找不到就不提示。
    assert_eq!(
        hint("Maple Mono Normal 13"),
        starting("Maple Mono Normal", "\"Maple Mono Normal NF\"")
    );
    assert_eq!(hint("PingFang 13"), starting("PingFang", "\"PingFang SC\""));
    assert_eq!(hint("Monaco 13"), None);
    assert_eq!(hint("Maple Mo 13"), None);
    // 只有数字，或者结尾不是数字，都不算带字号。
    assert_eq!(hint("13"), None);
    assert_eq!(hint("Foo inf"), None);
    assert_eq!(hint("Foo 13pt"), None);
    // 前缀：按词对齐，不分大小写，短的在前，最多列 3 个。
    assert_eq!(
        hint("maple mono nf"),
        starting("maple mono nf", "\"Maple Mono NF CN\"")
    );
    assert_eq!(
        hint("Maple"),
        starting(
            "Maple",
            "\"Maple Mono\", \"Maple Mono CN\", \"Maple Mono NF\" and 2 more"
        )
    );
    assert_eq!(hint("Maple Mo"), None);
    assert_eq!(hint("Ping"), None);
    assert_eq!(hint("苹方-简"), None);
    assert_eq!(hint("SF Mono"), None);
    assert_eq!(hint(""), None);
    assert_eq!(hint("Maple Mono NF CN Medium"), None);
}

/// 接线：提示用的是系统里真实的已安装列表（sotty-render 用 CoreText 列）。列表是空的话，
/// 下面两条都不会有提示。
#[cfg(target_os = "macos")]
#[test]
fn hints_use_the_installed_fonts() {
    let problems = font_problems(
        &["Menlo 13".to_owned(), "PingFang".to_owned()],
        "Menlo 13",
        installed_font_families,
    );
    assert_eq!(
        problems[0],
        "Font not found: Menlo 13, using Menlo. Font names don't include a size; try \"Menlo\""
    );
    assert!(
        problems[1].contains("Installed families starting with \"PingFang\": \"PingFang "),
        "{problems:?}"
    );
}

/// 只改了失焦变暗的设置（`[window]`）：要重画一帧，设置是画帧时读的。
#[test]
#[cfg(target_os = "macos")]
fn changing_split_dimming_redraws() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let mut wanted = Vec::new();
    h.app.take_frames_wanted(&mut wanted);
    wanted.clear();
    h.app.config.window.unfocused_split_opacity = 0.5;
    h.app.apply_config(&reload::Changes {
        window: true,
        ..Default::default()
    });
    h.app.take_frames_wanted(&mut wanted);
    assert_eq!(wanted, [WIN]);
}

/// `[cursor] style`：新 pane 的内核一建好就拿到配置的形状；热重载时每个 tab 的每个 pane
/// 都换。程序用 DECSCUSR 设过形状的由内核保留（sotty-vt 的
/// `default_cursor_shape_applies_until_program_sets_one`），这里不重复测。
///
/// 测不到的一处：`spawn_pane` 是否经过 `new_core`。`spawn_pane` 会起用户的默认 shell，测试里
/// 不调；假 pane 走的是 `spawn_fake`。这一处靠 `spawn_pane` 里只有 `new_core` 一条建内核的路，
/// 以及手动清单（settings-window.md 第 9 条：新开的 tab 也是设置的形状）。
#[test]
#[cfg(unix)]
fn cursor_style_reaches_new_and_open_panes() {
    use crate::fake_core::{Call, FakeCore};
    use sotty_core::CursorShape;

    let calls: Arc<std::sync::Mutex<Vec<Call>>> = Arc::default();
    let shared = calls.clone();
    let mut config = Config::default();
    config.cursor.style = CursorShape::Bar;
    let factory: crate::setup::CoreFactory = Box::new(move |_| {
        let mut core = FakeCore::default();
        core.calls = shared.clone();
        Box::new(core)
    });
    let app = Session::new(
        Arc::new(NoWake),
        Box::new(FakeHost(Rc::default())),
        Some(factory),
        config::Loaded {
            config,
            problems: Vec::new(),
        },
        Paths::infer(),
        "0.0.0",
    );
    let grid = GridSize {
        cols: 80,
        rows: 24,
        cell_width_px: 8,
        cell_height_px: 16,
    };
    assert!(app.new_core(WIN, grid).is_some());
    assert_eq!(
        *calls.lock().unwrap(),
        [Call::DefaultCursorShape(CursorShape::Bar)]
    );

    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    let second = split_fake(&mut app, first.tab, "exec sleep 30");
    let other = open_fake_tab(&mut app, "exec sleep 30", None);
    let shapes = |t: &FakeTab| -> Vec<CursorShape> {
        t.calls
            .lock()
            .unwrap()
            .iter()
            .filter_map(|c| match c {
                Call::DefaultCursorShape(s) => Some(*s),
                _ => None,
            })
            .collect()
    };
    app.config.cursor.style = CursorShape::Underline;
    app.apply_config(&reload::Changes {
        cursor: true,
        ..Default::default()
    });
    for t in [&first, &second, &other] {
        assert_eq!(shapes(t), [CursorShape::Underline]);
    }
    // 别的设置变了不碰光标。
    app.apply_config(&reload::Changes {
        text: true,
        ..Default::default()
    });
    for t in [&first, &second, &other] {
        assert_eq!(shapes(t).len(), 1);
    }
}

/// 每种提示的标题都是完整的句子（`Sheets::notice` 里的 debug_assert 查）：这里把每个标题都
/// 弹一次。贴图失败的两种由上下的贴图测试弹。
#[test]
#[cfg(target_os = "macos")]
fn notice_titles_are_sentences() {
    let clip = clipboard_with(|_| {});
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.move_tabs_failed("detail");
    h.app.settings_failed("detail");
    h.app
        .notice(NoticeKind::Config, SETTINGS_NOT_APPLIED, "detail");
    h.app.image_unusable(paste::PngError::TooLargeToConvert);
    let app = &mut h.app;
    Session::announce_gpu_loss(app.windows.view_mut(WIN).unwrap(), &mut app.effects, "test");
    let titles: Vec<String> = notices(&mut h.app).into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        titles,
        ["Sotty couldn't move the tabs."],
        "the rest wait in line"
    );
}

#[test]
fn shortcuts_hot_reload_publishes_once_and_rejects_an_invalid_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.toml");
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_config_path(path.clone());
    let changed = |app: &mut Session| {
        let mut count = 0;
        drain(app, |effect| {
            if matches!(effect, Effect::App(AppEffect::ShortcutsChanged)) {
                count += 1;
            }
        });
        count
    };
    std::fs::write(&path, "[shortcuts]\nnew_tab=['ctrl+t']\n").unwrap();
    app.refresh_configuration();
    assert_eq!(changed(&mut app), 1);
    let revision = app.shortcuts_revision();
    assert!(revision > 0);
    assert!(app.shortcuts().mac_shortcut(Action::NewTab).is_none());
    app.refresh_configuration();
    assert_eq!(changed(&mut app), 0);
    assert_eq!(app.shortcuts_revision(), revision);
    let previous = app.shortcuts().clone();
    std::fs::write(&path, "[shortcuts]\nnew_tab=['cmd+d']\n").unwrap();
    app.refresh_configuration();
    assert_eq!(app.shortcuts(), &previous);
    assert_eq!(changed(&mut app), 0);
    assert_eq!(app.shortcuts_revision(), revision);
}

#[test]
#[cfg(target_os = "macos")]
fn shortcuts_primary_and_alternative_use_same_runtime_and_unbound_does_nothing() {
    use sotty_core::{Key, Modifiers as M, NamedKey};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.toml");
    std::fs::write(
        &path,
        "[shortcuts]\nopen_settings=['cmd+ctrl+u','cmd+ctrl+i']\n",
    )
    .unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let tab = open_fake_tab(&mut app, "exec sleep 30", None);
    app.set_config_path(path);
    app.refresh_configuration();
    drain(&mut app, |_| {});
    let input = |c| {
        let mut input = plain_key(c);
        input.mods = M::SUPER | M::CTRL;
        input.event.mods = input.mods;
        input
    };
    for key in ['u', 'i'] {
        assert!(app.perform_key_equivalent(WIN, input(key), true));
        let mut opened = 0;
        drain(&mut app, |effect| {
            if matches!(effect, Effect::App(AppEffect::OpenSettingsWindow)) {
                opened += 1;
            }
        });
        assert_eq!(opened, 1);
    }
    let before = tab.calls.lock().unwrap().len();
    assert!(!app.perform_key_equivalent(WIN, input('j'), false));
    assert!(!app.perform_key_equivalent(WIN, plain_key('u'), false));
    let mut release = input('u');
    release.event.state = KeyState::Release;
    assert!(!app.perform_key_equivalent(WIN, release, false));
    let mut arrow = input('u');
    arrow.event.logical = Key::Named(NamedKey::ArrowLeft);
    arrow.mods = M::SUPER;
    assert!(
        !app.perform_key_equivalent(WIN, arrow, true),
        "composition owns text editing"
    );
    assert_eq!(tab.calls.lock().unwrap().len(), before);
    app.shutdown();
}

#[test]
#[cfg(target_os = "macos")]
fn shortcuts_modified_escape_obeys_command_repeat_policy() {
    use sotty_core::{Key, Modifiers as M, NamedKey};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.toml");
    std::fs::write(&path, "[shortcuts]\nincrease_font_size=['cmd+escape']").unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let _tab = open_fake_tab(&mut app, "exec sleep 30", None);
    app.set_config_path(path);
    app.refresh_configuration();
    let before = app.font_size;
    for state in [KeyState::Press, KeyState::Repeat] {
        let mut input = plain_key('x');
        input.event.logical = Key::Named(NamedKey::Escape);
        input.mods = M::SUPER;
        input.event.mods = input.mods;
        input.event.state = state;
        assert!(app.perform_key_equivalent(WIN, input, false));
    }
    assert_eq!(app.font_size, before + 2.0 * FONT_SIZE_STEP);
    app.shutdown();
}
