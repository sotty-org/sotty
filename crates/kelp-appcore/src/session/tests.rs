use super::*;

mod frame_wake;

const GRID: GridSize = GridSize {
    cols: 80,
    rows: 24,
    cell_width_px: 16,
    cell_height_px: 32,
};

#[test]
fn grid_sits_below_the_tab_bar() {
    // macOS 27 的透明标题栏：tab 栏 32 pt，红绿灯在 x 9..69（kelp-shell.md §2.2）。
    let chrome = chrome::layout(&ChromeInput {
        width: 800.0,
        height: 600.0,
        placement: TabPlacement::Top,
        titlebar_height: 32.0,
        fullscreen: false,
        buttons: Some(Rect::new(9.0, 9.0, 60.0, 14.0)),
        sidebar_width: chrome::DEFAULT_SIDEBAR,
        sidebar_collapsed: false,
        min_grid_width: 0.0,
    });
    assert_eq!((chrome.grid.y, chrome.grid.h), (32.0, 568.0));
    // 2x 屏：tab 栏 32 逻辑像素 = 64 物理像素，再加 6 逻辑像素的留白（没有余量时）。
    let origin = (12, 64 + 12);
    // tab 栏里的点不落在任何格子上。
    assert_eq!(cell_at((100.0, 40.0), origin, (16, 32), GRID), None);
}

/// 复查发现：指针没动过时第一下滚动被丢掉；现在按网格中心算。
#[test]
fn wheel_without_a_pointer_lands_mid_grid() {
    let grid = GridSize {
        cols: 80,
        rows: 24,
        cell_width_px: 10,
        cell_height_px: 20,
    };
    let center = grid_center_px((12, 80), (10, 20), grid);
    assert_eq!(center, (412.0, 320.0));
    assert_eq!(
        cell_clamped(center, (12, 80), (10, 20), grid).0,
        ViewPoint { row: 12, col: 40 }
    );
}

#[test]
fn cell_clamped_snaps_to_the_grid_edges() {
    let grid = GridSize {
        cols: 80,
        rows: 24,
        cell_width_px: 10,
        cell_height_px: 20,
    };
    let origin = (12, 80);
    let at = |x, y| cell_clamped((x, y), origin, (10, 20), grid).0;
    assert_eq!(at(12.0 + 25.0, 80.0 + 45.0), ViewPoint { row: 2, col: 2 });
    // 左上的留白和 tab 栏：第一个格子。
    assert_eq!(at(0.0, 0.0), ViewPoint { row: 0, col: 0 });
    // 窗口右下角以外：最后一个格子。
    assert_eq!(at(5000.0, 5000.0), ViewPoint { row: 23, col: 79 });
    assert_eq!(
        cell_clamped((22.0, 100.0), origin, (10, 20), grid).1,
        (10, 20)
    );
}

#[test]
fn cell_at_maps_pixels_to_cells() {
    assert_eq!(
        cell_at((12.0, 12.0), (12, 12), (16, 32), GRID),
        Some(ViewPoint { row: 0, col: 0 })
    );
    assert_eq!(
        cell_at(
            (12.0 + 16.0 * 3.5, 12.0 + 32.0 * 2.0),
            (12, 12),
            (16, 32),
            GRID
        ),
        Some(ViewPoint { row: 2, col: 3 })
    );
    // 留白里、网格右边和下边之外都不算。
    assert_eq!(cell_at((5.0, 50.0), (12, 12), (16, 32), GRID), None);
    assert_eq!(
        cell_at((12.0 + 16.0 * 80.0, 50.0), (12, 12), (16, 32), GRID),
        None
    );
    assert_eq!(
        cell_at((50.0, 12.0 + 32.0 * 24.0), (12, 12), (16, 32), GRID),
        None
    );
}

#[test]
fn inactive_windows_use_the_inactive_chrome_background() {
    let ui = Theme::light().ui;
    assert_eq!(chrome_colors(&ui, true, false), ui);
    let inactive = chrome_colors(&ui, false, false);
    assert_eq!(inactive.tab_bar_bg, ui.chrome_inactive_bg);
    assert_eq!(inactive.text, ui.text);
    assert_eq!(inactive.tab_active_bg, ui.tab_active_bg);
    // 玻璃侧栏不画底色，失焦时也不画；别的颜色不变
    for focused in [true, false] {
        let glass = chrome_colors(&ui, focused, true);
        assert_eq!(glass.tab_bar_bg.a, 0, "{focused}");
        assert_eq!(glass.text, ui.text);
        assert_eq!(glass.tab_active_bg, ui.tab_active_bg);
    }
}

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

fn problem_report(problems: &[&str], kind: ReportKind) -> ProblemReport {
    ProblemReport {
        problems: problems.iter().map(|p| p.to_string()).collect(),
        closing: None,
        kind,
    }
}

const AUTO: ReportKind = ReportKind::Reload { manual: false };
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

/// 接线：提示用的是系统里真实的已安装列表（kelp-render 用 CoreText 列）。列表是空的话，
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

#[test]
fn confirming_the_program_title_unchanged_is_not_a_rename() {
    assert!(keeps_program_title(None, "vim", "vim"));
    assert!(!keeps_program_title(None, "vim", "editor"));
    assert!(!keeps_program_title(None, "vim", ""));
    // 两头多敲了空格、带着 agent 的状态字形或看不见的字符，存下来也是 "vim"，算原样确认。
    assert!(keeps_program_title(None, "vim", "  vim "));
    assert!(keeps_program_title(None, "vim", "✳ vim"));
    assert!(keeps_program_title(None, "vim", "v\u{200B}im"));
    // 已经起过名字：原样确认就是保留这个名字，清空才恢复。
    assert!(!keeps_program_title(Some("editor"), "editor", "editor"));
}

/// 编辑期间程序把标题从 vim 改成了 bash：原样提交预填的 vim 不是起名字。接线见
/// `renaming_keeps_the_program_title_when_unchanged`。
#[test]
fn keeps_program_title_compares_with_the_prefill() {
    assert!(keeps_program_title(None, "vim", "vim"));
    assert!(!keeps_program_title(None, "vim", "bash"));
}

#[test]
fn a_double_click_is_two_presses_on_one_tab_with_nothing_between() {
    let mut ids = TabIds::default();
    let (a, b) = (ids.alloc(), ids.alloc());
    let t0 = Instant::now();
    let ms = Duration::from_millis;
    let gap = ms(500);
    let mut p = DoublePress::default();
    assert!(!p.press(a, t0, gap));
    assert!(p.press(a, t0 + ms(200), gap));
    // 三击不算第二次双击
    assert!(!p.press(a, t0 + ms(300), gap));
    // 换了 tab
    let mut p = DoublePress::default();
    p.press(a, t0, gap);
    assert!(!p.press(b, t0 + ms(100), gap));
    // 太慢
    let mut p = DoublePress::default();
    p.press(a, t0, gap);
    assert!(!p.press(a, t0 + ms(600), gap));
    // A、终端、A
    let mut p = DoublePress::default();
    p.press(a, t0, gap);
    p.interrupt();
    assert!(!p.press(a, t0 + ms(200), gap));
}

#[test]
fn paste_prompts_use_the_agreed_copy() {
    use kelp_core::PasteRisk;
    assert_eq!(
        paste_prompt(PasteRisk::MultipleLines),
        (
            "Paste multiple lines?",
            "The shell may run each line as a command."
        )
    );
    assert_eq!(
        paste_prompt(PasteRisk::ControlCharacters),
        (
            "Paste text with control characters?",
            "The text contains characters a program could treat as commands or that change how it looks."
        )
    );
}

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

/// 复查要求：窗口被遮挡、GPU 丢了时光标闪烁不定时唤醒。
#[test]
fn blinking_does_not_wake_a_paused_window() {
    let now = Instant::now();
    let blink = crate::blink::Blink::new(true, now);
    assert!(blink_wake(&blink, true, false, false, now).is_some());
    assert_eq!(blink_wake(&blink, true, true, true, now), None, "occluded");
    assert_eq!(blink_wake(&blink, false, false, false, now), None, "steady");
}

#[test]
fn the_tab_menu_takes_the_directory_from_the_clicked_tab() {
    // 第一个 tab：没有来源。
    let mut ids = TabIds::default();
    let mut first = TabList::default();
    assert_eq!(place_new_tab(&mut first, None, ids.alloc()), None);
    // A、B、C 三个 tab，活动的是 A。
    let [a, b, c] = [ids.alloc(), ids.alloc(), ids.alloc()];
    let three = || {
        let mut tabs = TabList::default();
        for id in [a, b, c] {
            tabs.open(id);
        }
        tabs.select_index(0);
        (tabs, [a, b, c])
    };
    let (mut tabs, [a, b, c]) = three();
    assert_eq!(tabs.active(), Some(a));
    // 在非活动的 B 上右键选 New Tab 或 Duplicate Tab：插在 B 右边，从 B 取，不是活动的 A。
    for item in [Item::NewTab, Item::DuplicateTab] {
        let Some(TabMenuAction::OpenAfter(after)) = tab_menu_action(item, b) else {
            panic!("{item:?} does not open a tab");
        };
        let (mut tabs, _) = three();
        let new = ids.alloc();
        let source = place_new_tab(&mut tabs, Some(after), new);
        assert_eq!(source, Some(b), "{item:?}");
        let order: Vec<TabId> = tabs.iter().collect();
        assert_eq!(order, [a, b, new, c], "{item:?}");
    }
    // ⌘T：插在活动 tab 右边，从活动 tab 取。
    let new = ids.alloc();
    let source = place_new_tab(&mut tabs, None, new);
    assert_eq!(source, Some(a));
    assert_eq!(tabs.iter().collect::<Vec<_>>(), [a, new, b, c]);
}

#[test]
fn the_tab_menu_acts_on_the_clicked_tab() {
    let b = TabIds::default().alloc();
    assert_eq!(
        tab_menu_action(Item::RenameTab, b),
        Some(TabMenuAction::Rename(b))
    );
    assert_eq!(
        tab_menu_action(Item::CloseTab, b),
        Some(TabMenuAction::Close(b))
    );
    assert_eq!(
        tab_menu_action(Item::CloseOtherTabs, b),
        Some(TabMenuAction::CloseOthers(b))
    );
    assert_eq!(
        tab_menu_action(Item::CloseTabsAfter, b),
        Some(TabMenuAction::CloseAfter(b))
    );
    // 终端区域的几项，和不看被点的 tab 的挪 tab 栏
    for grid_only in [
        Item::Copy,
        Item::Paste,
        Item::SelectAll,
        Item::OpenLink,
        Item::CopyLink,
        Item::MoveTabsTop,
        Item::MoveTabsLeft,
        Item::MoveTabsRight,
    ] {
        assert_eq!(tab_menu_action(grid_only, b), None, "{grid_only:?}");
    }
}

/// 按键路径：Clear to Start 当场清屏；只有其他平台、alt screen 上没清（Ignored）时把键
/// 交还给程序。macOS 上不交还，清了或者没有 pane 也不交还。别的命令不碰清屏。
#[test]
fn clear_to_start_hands_the_key_back_only_off_mac_when_ignored() {
    use kelp_core::ClearOutcome::{self, Cleared, ClearedAtPrompt, Ignored};
    let run = |platform, outcome: Option<ClearOutcome>| {
        let mut cleared = 0;
        let route = key_command(platform, Dispatch::Run(Action::ClearToStart), || {
            cleared += 1;
            outcome
        });
        assert_eq!(cleared, 1, "{platform:?} {outcome:?} must clear once");
        route
    };
    assert_eq!(run(Platform::Other, Some(Ignored)), KeyCommand::Encode);
    for outcome in [Some(Cleared), Some(ClearedAtPrompt), None] {
        assert_eq!(
            run(Platform::Other, outcome),
            KeyCommand::Done,
            "{outcome:?}"
        );
    }
    for outcome in [Some(Ignored), Some(Cleared), Some(ClearedAtPrompt), None] {
        assert_eq!(run(Platform::Mac, outcome), KeyCommand::Done, "{outcome:?}");
    }
    let untouched = || -> Option<ClearOutcome> { panic!("only Clear to Start clears") };
    for platform in [Platform::Mac, Platform::Other] {
        assert_eq!(
            key_command(platform, Dispatch::Run(Action::Copy), untouched),
            KeyCommand::Perform(Action::Copy)
        );
        assert_eq!(
            key_command(platform, Dispatch::Swallow, untouched),
            KeyCommand::Done
        );
        assert_eq!(
            key_command(platform, Dispatch::Unbound, untouched),
            KeyCommand::Encode
        );
    }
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

#[test]
fn close_needs_press_and_release_on_the_same_close_button() {
    let mut ids = TabIds::default();
    let (a, b) = (ids.alloc(), ids.alloc());
    assert_eq!(close_on_release(Some(a), Some(a)), Some(a));
    // 双击：第二次按下前 tab 已经少了一个，松开落在别的 tab 的 × 上。
    assert_eq!(close_on_release(Some(a), Some(b)), None);
    // 拖出去再松开、或者根本没在 × 上按下。
    assert_eq!(close_on_release(Some(a), None), None);
    assert_eq!(close_on_release(None, Some(b)), None);

    // 按下和松开之间 a 前面的 tab 被关掉了：下标变了，但 TabId 还认得出是同一个 tab。
    let mut tabs = TabList::default();
    let (first, second) = (ids.alloc(), ids.alloc());
    tabs.open(first);
    tabs.open(second);
    let pressed = tabs.get(1);
    assert_eq!(pressed, Some(second));
    tabs.close(first);
    assert_eq!(close_on_release(pressed, tabs.get(0)), Some(second));
}

#[test]
fn failed_frames_retry_immediately_then_back_off() {
    let mut retry = FrameRetry::default();
    let now = Instant::now();
    assert!(retry.failed(now));
    assert!(retry.failed(now));
    assert!(retry.failed(now));
    assert!(!retry.failed(now));
    assert_eq!(retry.at(), Some(now + Duration::from_millis(50)));
    assert!(!retry.failed(now));
    assert_eq!(retry.at(), Some(now + Duration::from_millis(100)));
    for _ in 0..20 {
        retry.failed(now);
    }
    assert_eq!(retry.at(), Some(now + Duration::from_secs(1)), "capped");
    assert!(!retry.take_due(now));
    assert!(retry.take_due(now + Duration::from_secs(1)));
    assert_eq!(retry.at(), None);
    retry.succeeded();
    assert!(retry.failed(now), "reset after a presented frame");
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
fn grid_changes_coalesce_and_apply_once() {
    let area = Rect::new(0.0, 0.0, 800.0, 600.0);
    let mut grid = GridState::new(GRID, area);
    grid.update(GRID, area);
    assert_eq!(grid.take_pending(), None, "same size is not a change");
    grid.update(GridSize { cols: 100, ..GRID }, area);
    grid.update(GridSize { cols: 120, ..GRID }, area);
    assert_eq!(grid.take_pending(), Some(GridSize { cols: 120, ..GRID }));
    assert_eq!(grid.take_pending(), None, "applied once");
    assert_eq!(grid.current().cols, 120);
    // 分屏的 pane 按区域的矩形分：网格没变、矩形变了也要重排
    grid.update(GridSize { cols: 120, ..GRID }, Rect { w: 803.0, ..area });
    assert!(grid.take_pending().is_some());
    grid.invalidate();
    assert!(grid.take_pending().is_some(), "a changed pane tree");
    assert_eq!(grid.take_pending(), None);
}

#[test]
fn web_links_with_userinfo_need_confirmation() {
    assert_eq!(
        link_action("https://github.com@evil.example/login"),
        LinkAction::Confirm {
            scheme: "https".into()
        }
    );
    assert_eq!(
        authority("//github.com@evil.example/x"),
        Some(Authority {
            userinfo: Some("github.com"),
            host: "evil.example"
        })
    );
    assert_eq!(link_action("https:///nohost"), LinkAction::Refuse);
    let detail = confirm_detail("https://github.com@evil.example/login", "https");
    assert!(
        detail.starts_with("Scheme: https\nHost: evil.example\n"),
        "{detail}"
    );
    assert!(detail.contains("goes to evil.example"), "{detail}");
}

#[test]
fn backslash_and_non_ascii_hosts_need_confirmation() {
    // 看起来是 github.com，浏览器却去 evil.example。
    let tricky = "https://evil.example\\@github.com/";
    assert_eq!(
        link_action(tricky),
        LinkAction::Confirm {
            scheme: "https".into()
        }
    );
    let detail = confirm_detail(tricky, "https");
    assert!(detail.contains("Host: evil.example\n"), "{detail}");
    assert!(detail.contains("backslash"), "{detail}");
    // 西里尔字母 а 冒充 apple.com：显示 punycode，并且要确认。
    let homograph = "https://\u{0430}pple.com/";
    assert_eq!(
        link_action(homograph),
        LinkAction::Confirm {
            scheme: "https".into()
        }
    );
    assert!(confirm_detail(homograph, "https").contains("Host: xn--pple-43d.com"));
    assert_eq!(
        link_action("https://ex%61mple.com/"),
        LinkAction::Confirm {
            scheme: "https".into()
        }
    );
    // 路径里的反斜杠和非 ASCII 不影响 host。
    assert_eq!(
        link_action("https://example.com/a\\b/中文"),
        LinkAction::Open
    );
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

#[test]
fn links_open_only_web_urls_directly() {
    assert_eq!(link_action("https://example.com"), LinkAction::Open);
    assert_eq!(link_action("HTTP://example.com"), LinkAction::Open);
    // file: 只在 Finder 里显示，百分号编码要解开。
    assert_eq!(
        link_action("file:///Applications/X.app"),
        LinkAction::Reveal("/Applications/X.app".into())
    );
    assert_eq!(
        link_action("file://localhost/tmp/a%20b.command?x#y"),
        LinkAction::Reveal("/tmp/a b.command".into())
    );
    // 别的主机、相对路径、坏编码、NUL 都拒绝。
    assert_eq!(link_action("file://evil.example/tmp/x"), LinkAction::Refuse);
    assert_eq!(link_action("file:relative"), LinkAction::Refuse);
    assert_eq!(link_action("file:///tmp/%zz"), LinkAction::Refuse);
    assert_eq!(link_action("file:///tmp/a%00b"), LinkAction::Refuse);
    // 其他 scheme 要确认。
    assert_eq!(
        link_action("mailto:a@b.c"),
        LinkAction::Confirm {
            scheme: "mailto".into()
        }
    );
    assert_eq!(
        link_action("x-apple-systempreferences:com.apple.preference"),
        LinkAction::Confirm {
            scheme: "x-apple-systempreferences".into()
        }
    );
    // 不是合法 URI 的直接拒绝。
    assert_eq!(link_action("no-scheme"), LinkAction::Refuse);
    assert_eq!(link_action("-a:b"), LinkAction::Refuse);
    assert_eq!(link_action(":nothing"), LinkAction::Refuse);
}

/// 剪贴板：文字、文件、图片各一份，记下每次读了文字读到什么、读了几次图片。写只写文字。
#[derive(Default)]
struct FakeClipboard {
    change_count: i64,
    text: Option<String>,
    files: Vec<PathBuf>,
    png: Option<Vec<u8>>,
    /// 读剪贴板里的图片时报这个错。
    png_error: Option<paste::PngError>,
    /// 设了的话，后台读图要等它打开才返回（模拟转换很慢）。
    png_gate: Option<Gate>,
    /// 设了的话，后台读图时 panic。
    png_panic: bool,
    /// 后台真的开始读了几次（任务交出去以后，读图线程调到它才算）。
    png_started: Arc<std::sync::atomic::AtomicUsize>,
    reads: Vec<Option<String>>,
    png_reads: usize,
}

/// 后台线程等在这里，测试打开它才放行。
#[derive(Clone, Default)]
struct Gate(Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);

impl Gate {
    fn open(&self) {
        *self.0.0.lock().unwrap() = true;
        self.0.1.notify_all();
    }

    fn wait(&self) {
        let mut open = self.0.0.lock().unwrap();
        while !*open {
            open = self.0.1.wait(open).unwrap();
        }
    }
}

struct FakeHost(Rc<std::cell::RefCell<FakeClipboard>>);

impl Host for FakeHost {
    fn clipboard_snapshot(&mut self) -> paste::ClipboardSnapshot {
        use paste::ClipboardKinds;
        let clip = self.0.borrow();
        let mut kinds = ClipboardKinds::empty();
        if clip.text.is_some() {
            kinds = kinds | ClipboardKinds::TEXT;
        }
        if !clip.files.is_empty() {
            kinds = kinds | ClipboardKinds::FILE_URLS;
        }
        if clip.png.is_some() || clip.png_error.is_some() {
            kinds = kinds | ClipboardKinds::PNG;
        }
        paste::ClipboardSnapshot {
            change_count: Some(clip.change_count),
            kinds,
        }
    }

    fn clipboard_read_text(&mut self) -> Option<String> {
        let mut clip = self.0.borrow_mut();
        let text = clip.text.clone();
        clip.reads.push(text.clone());
        text
    }

    fn clipboard_read_file_urls(&mut self) -> Vec<PathBuf> {
        self.0.borrow().files.clone()
    }

    /// 读的是拿任务这一刻剪贴板里的图片。
    fn clipboard_png_reader(&mut self) -> crate::host::PngReader {
        let mut clip = self.0.borrow_mut();
        clip.png_reads += 1;
        let result = match clip.png_error {
            Some(err) => Err(err),
            None => Ok(clip.png.clone()),
        };
        let gate = clip.png_gate.clone();
        let panic = clip.png_panic;
        let started = clip.png_started.clone();
        Box::new(move || {
            started.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(gate) = gate {
                gate.wait();
            }
            assert!(!panic, "the fake reader panics");
            result
        })
    }

    fn clipboard_write(&mut self, text: String) {
        let mut clip = self.0.borrow_mut();
        clip.change_count += 1;
        clip.text = Some(text);
        clip.files.clear();
        clip.png = None;
    }
}

use crate::host::Effect;

struct NoWake;

impl Waker for NoWake {
    fn wake(&self) {}
}

/// 主线程队列来了消息就通知测试（代替事件循环）。
struct ChanWake(mpsc::Sender<()>);

impl Waker for ChanWake {
    fn wake(&self) {
        let _ = self.0.send(());
    }
}

/// 不用前端会分配的 1：Session 里有人写死窗口号的话，测试能抓到。
const WIN: WindowId = WindowId(7);

/// 测试的窗口 [`WIN`]。
fn ws(app: &Session) -> &WindowState {
    app.windows.get(WIN).expect("no test window")
}

fn ws_mut(app: &mut Session) -> &mut WindowState {
    app.windows.get_mut(WIN).expect("no test window")
}

/// 剪贴板里原来是 "old"。
fn clipboard() -> Rc<std::cell::RefCell<FakeClipboard>> {
    Rc::new(std::cell::RefCell::new(FakeClipboard {
        text: Some("old".into()),
        ..Default::default()
    }))
}

/// 默认配置的 Session，没有窗口、没有内核工厂（tab 由 [`open_fake_tab`] 开）。
fn session(clip: &Rc<std::cell::RefCell<FakeClipboard>>, waker: Arc<dyn Waker>) -> Session {
    Session::new(
        waker,
        Box::new(FakeHost(clip.clone())),
        None,
        config::Loaded {
            config: Config::default(),
            problems: Vec::new(),
        },
        Paths::infer(),
        "0.0.0",
    )
}

/// [`open_fake_tab`] 开的 tab：选区（测试设了，复制时读它）和内核收到的调用。
#[cfg(unix)]
struct FakeTab {
    tab: TabId,
    pane: PaneId,
    selection: Arc<std::sync::Mutex<Option<String>>>,
    calls: Arc<std::sync::Mutex<Vec<crate::fake_core::Call>>>,
    /// 内核报的模式（鼠标上报之类），测试里设。
    modes: Arc<std::sync::Mutex<kelp_core::Modes>>,
    /// 快照里的选区，画下一帧时进快照。
    span: Arc<std::sync::Mutex<Option<kelp_core::SelectionSpan>>>,
    /// OSC 11 改过的默认背景色，画下一帧时进快照。
    bg: Arc<std::sync::Mutex<Option<kelp_core::Rgb>>>,
    /// 视口，画下一帧时进快照。
    viewport: Arc<std::sync::Mutex<kelp_core::Viewport>>,
}

#[cfg(unix)]
impl FakeTab {
    /// 粘贴进来的文字，按顺序。
    fn pasted(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter_map(|call| match call {
                crate::fake_core::Call::Paste(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }
}

/// 开一个 tab 并切过去：子进程是 `/bin/sh -c script`（不读用户的 rc、不写 shell 历史），
/// 内核是 [`FakeCore`](crate::fake_core::FakeCore)。
#[cfg(unix)]
fn open_fake_tab(app: &mut Session, script: &str, cwd: Option<PathBuf>) -> FakeTab {
    open_fake_tab_in(app, WIN, script, cwd)
}

/// 同 [`open_fake_tab`]，开在 `win` 里。
#[cfg(unix)]
fn open_fake_tab_in(
    app: &mut Session,
    win: WindowId,
    script: &str,
    cwd: Option<PathBuf>,
) -> FakeTab {
    if app.windows.get(win).is_none() {
        app.headless_window(win);
    }
    let tab = app.tab_ids.alloc();
    app.windows.get_mut(win).unwrap().tabs.open(tab);
    let (pane, fake) = spawn_fake(app, tab, script, cwd);
    app.panes.add_tab(tab, fake.pane, pane);
    fake
}

/// 把 `tab` 的焦点 pane 往右分出一个 fake pane（同 [`open_fake_tab`]），焦点给它。有窗口时
/// 按窗口的布局分，没有时按 800×600 的区域。
#[cfg(unix)]
fn split_fake(app: &mut Session, tab: TabId, script: &str) -> FakeTab {
    split_fake_to(app, tab, script, SplitDir::Right)
}

/// 同 [`split_fake`]，往 `dir` 那边分。
#[cfg(unix)]
fn split_fake_to(app: &mut Session, tab: TabId, script: &str, dir: SplitDir) -> FakeTab {
    let (pane, fake) = spawn_fake(app, tab, script, None);
    let params = app.windows.view(WIN).map_or(
        LayoutParams {
            area: Rect::new(0.0, 0.0, 800.0, 600.0),
            scale: 2.0,
            divider: SPLIT_DIVIDER,
            min: (90.0, 60.0),
        },
        layout_params,
    );
    let previous = app.panes.focused_id(tab);
    assert!(app.panes.split(tab, dir, fake.pane, &params));
    app.panes.insert(fake.pane, pane);
    app.pane_focus_changed(tab, previous);
    app.panes_relaid(WIN);
    fake
}

#[cfg(unix)]
fn spawn_fake(
    app: &mut Session,
    tab: TabId,
    script: &str,
    cwd: Option<PathBuf>,
) -> (Pane, FakeTab) {
    let core = crate::fake_core::FakeCore::default();
    let selection = core.selection.clone();
    let calls = core.calls.clone();
    let modes = core.modes.clone();
    let span = core.span.clone();
    let bg = core.bg.clone();
    let viewport = core.viewport.clone();
    let gate = WakeupGate::default();
    let pane_id = app.panes.alloc();
    let listener = ProxyListener {
        pane: pane_id,
        main_tx: app.main_tx.clone(),
        gate: gate.clone(),
    };
    let options = SpawnOptions {
        shell: Some(("/bin/sh".into(), vec!["-c".into(), script.into()])),
        cwd,
        ptys: app.ptys.clone(),
        ..Default::default()
    };
    let grid = GridSize {
        cols: 80,
        rows: 24,
        cell_width_px: 8,
        cell_height_px: 16,
    };
    let pane = Pane::spawn(Box::new(core), grid, options, gate, listener).unwrap();
    let fake = FakeTab {
        tab,
        pane: pane_id,
        selection,
        calls,
        modes,
        span,
        bg,
        viewport,
    };
    (pane, fake)
}

/// 等到 `done` 成立，最多 5 s（子进程起来、前台换人要一点时间）。
#[cfg(unix)]
fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 派发到现在为止的效果，收下这个窗口弹出的确认（id、标题、正文）。
#[cfg(target_os = "macos")]
fn confirms(app: &mut Session) -> Vec<(u64, String, String)> {
    confirms_in(app, WIN)
}

/// 同 [`confirms`]，收下 `win` 上的；别的窗口上弹出的确认让测试失败。
#[cfg(target_os = "macos")]
fn confirms_in(app: &mut Session, win: WindowId) -> Vec<(u64, String, String)> {
    let mut confirms = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(on, WindowEffect::ShowSheet { id, sheet }) = effect
            && let crate::dialog::SheetSpec::Dialog(dialog) = sheet
        {
            assert_eq!(on, win, "{} asked on another window", dialog.title);
            confirms.push((id, dialog.title, dialog.body));
        }
    });
    confirms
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

/// Native：原生 tab 栏上点 × 关一个在跑任务的 tab，和 ⌘W 一样先问，答之前 tab 还在。
#[test]
#[cfg(target_os = "macos")]
fn native_close_asks_about_a_busy_tab() {
    let mut h = native_window(TabPlacement::Top);
    let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
    wait_until("sleep holds the foreground", || {
        h.app.panes.get(busy.pane).is_some_and(Pane::is_running)
    });
    drain(&mut h.app, |_| {});
    h.app.tab_close(WIN, busy.tab);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].1, "Close tab?");
    assert!(
        ws(&h.app).tabs.iter().any(|t| t == busy.tab),
        "kept until answered"
    );
}

/// Drawn：原生 tab 栏和侧栏的调用一律不算数：tab 不选、不关、不开、不挪、不改名，不弹菜单，
/// 侧栏不变，也不写状态文件。
#[test]
#[cfg(target_os = "macos")]
fn drawn_chrome_ignores_native_tab_calls() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kelp/state.toml");
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.state_path = Some(path.clone());
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let second = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let tabs = |app: &Session| {
        (
            ws(app).tabs.iter().collect::<Vec<_>>(),
            ws(app).tabs.active(),
        )
    };
    let before = tabs(&h.app);
    let sidebar = ws(&h.app).sidebar;
    drain(&mut h.app, |_| {});

    h.app.tab_select(WIN, first.tab);
    h.app.tab_close(WIN, second.tab);
    h.app.tab_new(WIN);
    h.app.tab_move(WIN, first.tab, 1);
    h.app.tab_renamed(WIN, first.tab, "renamed", "");
    h.app.tab_context_menu_native(WIN, first.tab);
    h.app.tab_bar_context_menu_native(WIN);
    h.app.sidebar_changed(WIN, 250.0, !sidebar.collapsed);

    assert_eq!(tabs(&h.app), before);
    assert_eq!(
        h.app.panes.focused(first.tab).and_then(Pane::custom_title),
        None,
        "not renamed"
    );
    assert_eq!(ws(&h.app).sidebar, sidebar);
    assert!(!path.exists(), "state file untouched");
    let mut shown = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(
            _,
            e @ (WindowEffect::PopupMenu { .. }
            | WindowEffect::ShowSheet { .. }
            | WindowEffect::BeginTabRename(_)),
        ) = effect
        {
            shown.push(format!("{e:?}"));
        }
    });
    assert_eq!(shown, Vec::<String>::new());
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
    h.app.quit_asking(false);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].1.as_str(), asked[0].2.as_str()),
        ("Quit Kelp?", "1 tab has a running process.")
    );
}

/// ⌘W 先关焦点 pane，焦点给兄弟；剩最后一个 pane 时关 tab。
#[test]
#[cfg(unix)]
fn close_takes_the_pane_then_the_tab() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    let second = split_fake(&mut app, first.tab, "exec sleep 30");
    app.perform(WIN, Action::Close);
    assert!(app.panes.get(second.pane).is_none());
    assert_eq!(app.panes.focused_id(first.tab), Some(first.pane));
    assert!(ws(&app).tabs.iter().any(|t| t == first.tab));
    app.perform(WIN, Action::Close);
    assert!(ws(&app).tabs.is_empty());
    assert!(app.panes.get(first.pane).is_none());
}

/// 不带修饰键的普通按键。
fn plain_key(c: char) -> KeyInput {
    let key = kelp_core::Key::Char(c);
    KeyInput {
        event: kelp_core::KeyEvent {
            logical: key,
            unmodified: key,
            base_layout: None,
            location: kelp_core::KeyLocation::Standard,
            state: KeyState::Press,
            mods: kelp_core::Modifiers::empty(),
            text: None,
        },
        mods: kelp_core::Modifiers::empty(),
        physical: crate::input::PhysicalKeyId(0),
        modifier_only: false,
    }
}

/// 分屏时在已退出的 pane 里按普通键：只关这个 pane，兄弟 pane 还在、子进程没被挂断。最后
/// 一个 pane 照旧连 tab 一起关。
#[test]
fn a_key_in_an_exited_pane_closes_only_that_pane() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let left = open_fake_tab(&mut app, "exec sleep 30", None);
    let right = split_fake(&mut app, left.tab, "exec sleep 30");
    app.main_message(MainMsg::ChildExit(right.pane, None));
    assert_eq!(app.panes.focused_id(left.tab), Some(right.pane));
    app.handle_key(WIN, plain_key('a'));
    assert!(app.panes.get(right.pane).is_none());
    assert!(ws(&app).tabs.iter().any(|t| t == left.tab));
    assert!(
        app.panes.get(left.pane).is_some_and(|p| p.exited.is_none()),
        "the sibling still runs"
    );
    app.main_message(MainMsg::ChildExit(left.pane, None));
    app.handle_key(WIN, plain_key('a'));
    assert!(ws(&app).tabs.is_empty());
}

/// 输入法的预编辑：前端给的 clusters 是空的，Session 用内核（真的 kelp-vt）量过再交给渲染端，
/// 画一帧时照着排（kelp-render 在 debug 下断言 clusters 覆盖整段文字）；清掉后渲染端也没有了。
#[test]
#[cfg(target_os = "macos")]
fn preedit_clusters_come_from_the_core() {
    use kelp_core::TextCluster;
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

/// 给 pane 报一个 agent 状态（像 hook 那样），走状态变了以后的处理。
fn report(app: &mut Session, pane: PaneId, state: kelp_agents::AgentState) {
    let now = Instant::now();
    assert!(
        app.panes
            .get_mut(pane)
            .unwrap()
            .agent
            .on_report(Some(state), None, now)
    );
    app.pane_agent_changed(pane);
}

/// 现在的 Dock 角标。
#[cfg(target_os = "macos")]
fn badge(app: &mut Session) -> Option<String> {
    app.sync_attention(Instant::now());
    app.dock_badge.clone()
}

/// Dock 角标按 pane 判断：tab 里一个 pane 是 Error、另一个有没看过的 Done，这个 tab 算进
/// 角标（没有窗口，谁都不算正看着）。
#[test]
#[cfg(target_os = "macos")]
fn the_dock_badge_counts_a_tab_by_its_panes() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let done = open_fake_tab(&mut app, "exec sleep 30", None);
    let error = split_fake(&mut app, done.tab, "exec sleep 30");
    report(&mut app, done.pane, AgentState::Done);
    report(&mut app, error.pane, AgentState::Error(None));
    assert_eq!(badge(&mut app).as_deref(), Some("1"));
    report(&mut app, done.pane, AgentState::Blocked(None));
    assert_eq!(badge(&mut app).as_deref(), Some("1"), "one tab, not two");
}

/// 这一批要发的 agent 通知（像 tick 那样先 sync_attention）：AGENT_NOTIFY 是
/// `Some((tab, kind, title))`，REQUEST_ATTENTION 是 None。
#[cfg(target_os = "macos")]
fn agent_notices(app: &mut Session) -> Vec<Option<(TabId, crate::attention::Notice, String)>> {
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

/// 状态图标的 tooltip 按 tab 栏画的那份汇总：有状态时说状态，agent 绕过权限确认时加一行；
/// Idle 时没有图标，也就没有 tooltip，bypass 看不出来。
#[test]
#[cfg(target_os = "macos")]
fn the_status_icon_tooltip_mentions_bypass() {
    use kelp_agents::AgentState;
    use kelp_agents::process::DetectedAgent;
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    // 不再 render、tick：那会跑进程探测，发现不是 agent，把状态清掉。
    let detected = DetectedAgent {
        kind: kelp_agents::AgentKind::Claude,
        pid: 10,
        version: None,
        bypass: true,
    };
    h.app
        .panes
        .get_mut(tab.pane)
        .unwrap()
        .agent
        .on_detected(Some(detected), None, Instant::now());
    report(&mut h.app, tab.pane, AgentState::Working);
    let icon = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).tabs[0].icon
    };
    ws_mut(&mut h.app).pointer = Some((
        f64::from(icon.x + icon.w / 2.0),
        f64::from(icon.y + icon.h / 2.0),
    ));
    let tip = |app: &mut Session| {
        app.update_tooltip(WIN);
        app.windows.view(WIN).unwrap().tooltip
    };
    assert_eq!(tip(&mut h.app), Some("Working\nPermissions bypassed"));
    report(&mut h.app, tab.pane, AgentState::Idle);
    assert_eq!(tip(&mut h.app), None);
}

/// 分屏：bypass 跟着显示出来的那个状态走。一个 pane 等权限、另一个 pane 带着 bypass 在
/// 干活，tab 上是"等权限"，不能再加一行 bypass。
#[test]
#[cfg(target_os = "macos")]
fn a_split_tab_takes_bypass_from_the_pane_it_shows() {
    use kelp_agents::process::DetectedAgent;
    use kelp_agents::{AgentState, BlockedReason};
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let asking = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let bold = split_fake(&mut h.app, asking.tab, "exec sleep 30");
    let detected = DetectedAgent {
        kind: kelp_agents::AgentKind::Claude,
        pid: 10,
        version: None,
        bypass: true,
    };
    h.app
        .panes
        .get_mut(bold.pane)
        .unwrap()
        .agent
        .on_detected(Some(detected), None, Instant::now());
    report(&mut h.app, bold.pane, AgentState::Working);
    let permission = Some(BlockedReason::Permission);
    report(&mut h.app, asking.pane, AgentState::Blocked(permission));
    let shown = h.app.tab_shown(asking.tab, Instant::now());
    assert_eq!(shown.status, Some(TabStatus::Blocked(permission)));
    assert!(!shown.bypass, "bypass belongs to the other pane");
    // 等权限的那个 pane 回到 idle：显示的是带 bypass 的那个 pane 在干活。
    report(&mut h.app, asking.pane, AgentState::Idle);
    let shown = h.app.tab_shown(asking.tab, Instant::now());
    assert_eq!(shown.status, Some(TabStatus::Working));
    assert!(shown.bypass);
}

/// agent 相关的醒来和探测结果只在 tab 上画出来的东西变了时才要帧：空闲的 shell 有输出就会
/// 补一次探测，以前每次都多画一帧。融合窗口到点、探测发现了 agent 时照样要帧。前端的定时
/// 到点本身也不再一律要帧。
#[test]
#[cfg(target_os = "macos")]
fn agent_wakeups_draw_only_when_the_tab_changes() {
    use kelp_agents::AgentState;
    use kelp_agents::osc::OscOutcome;
    use kelp_agents::process::DetectedAgent;
    use kelp_agents::sessions_file::ClaudeSession;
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

    // 探测：不是 agent，和之前一样。
    h.app
        .main_message(MainMsg::AgentProbe((tab.pane, None, None)));
    assert!(!wanted(&h.app), "nothing detected, nothing changed");
    let probe = |state| {
        let detected = DetectedAgent {
            kind: kelp_agents::AgentKind::Claude,
            pid: 10,
            version: None,
            bypass: false,
        };
        let session = ClaudeSession {
            session_id: None,
            name: None,
            cwd: None,
            state: Some(state),
        };
        MainMsg::AgentProbe((tab.pane, Some(detected), Some(session)))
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

/// 放大时藏起来的 pane 算没在看：它的 Done 不算已读，进角标。还原放大（焦点没变）露出它
/// 以后就算看过了。
#[test]
#[cfg(target_os = "macos")]
fn panes_hidden_by_zoom_are_unseen_until_shown() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let hidden = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let zoomed = split_fake(&mut h.app, hidden.tab, "exec sleep 30");
    h.app.perform(WIN, Action::ZoomPane);
    report(&mut h.app, hidden.pane, AgentState::Done);
    let status = |app: &Session| {
        app.panes
            .get(hidden.pane)
            .unwrap()
            .tab_status(Instant::now())
    };
    assert_eq!(status(&h.app), Some(TabStatus::Done));
    assert_eq!(badge(&mut h.app).as_deref(), Some("1"));
    h.app.perform(WIN, Action::ZoomPane);
    assert_eq!(h.app.panes.focused_id(hidden.tab), Some(zoomed.pane));
    assert_eq!(status(&h.app), Some(TabStatus::DoneSeen));
    assert_eq!(badge(&mut h.app), None);
}

/// 放大时 ⌘W：关掉放大的 pane，退出放大，焦点给剩下的那个。
#[test]
#[cfg(target_os = "macos")]
fn closing_the_zoomed_pane_unzooms() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let second = split_fake(&mut h.app, first.tab, "exec sleep 30");
    h.app.perform(WIN, Action::ZoomPane);
    assert!(h.app.panes.tree(first.tab).unwrap().zoomed());
    h.app.perform(WIN, Action::Close);
    assert!(h.app.panes.get(second.pane).is_none());
    let tree = h.app.panes.tree(first.tab).unwrap();
    assert_eq!(
        (tree.len(), tree.zoomed(), tree.focused()),
        (1, false, first.pane)
    );
}

/// pane 上挂着粘贴确认时整个 tab 关掉：确认撤掉，之后迟到的回答不往任何 pane 里粘。
#[test]
#[cfg(target_os = "macos")]
fn closing_the_tab_drops_a_paste_waiting_on_its_pane() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let other = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
    drain(&mut h.app, |_| {});
    h.app.paste_text(WIN, "ls\nrm x\n".to_owned());
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    h.app.close_tab(left.tab);
    let mut dismissed = false;
    drain(&mut h.app, |effect| {
        dismissed |= matches!(effect, Effect::Window(WIN, WindowEffect::DismissSheet(id)) if id == asked[0].0);
    });
    assert!(dismissed);
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Confirm,
    });
    assert_eq!(other.pasted(), Vec::<String>::new());
    assert!(h.app.panes.get(right.pane).is_none());
}

/// 关一个在跑任务的 pane（tab 里还有别的 pane）：问的是 pane，确认了只关它。
#[test]
#[cfg(target_os = "macos")]
fn a_busy_pane_asks_before_closing() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let idle = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let busy = split_fake(&mut h.app, idle.tab, "set -m; sleep 30; true");
    // 等名字，不只等 is_running：fork 之后、exec 之前，前台组已经换了，组长还是 shell（实测报过 "bash"）。
    wait_until("sleep holds the foreground", || {
        h.app
            .panes
            .get(busy.pane)
            .and_then(Pane::running_process)
            .as_deref()
            == Some("sleep")
    });
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Close);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].1.as_str(), asked[0].2.as_str()),
        (
            "Close pane?",
            "A process is still running in this pane: sleep."
        )
    );
    assert!(h.app.panes.get(busy.pane).is_some(), "kept until answered");
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Confirm,
    });
    assert!(h.app.panes.get(busy.pane).is_none());
    assert_eq!(h.app.panes.focused_id(idle.tab), Some(idle.pane));
}

/// 要确认的粘贴记住发起时的 pane：确认期间焦点换到别的 pane，也粘到原来那个。
#[test]
#[cfg(target_os = "macos")]
fn a_confirmed_paste_goes_to_the_pane_it_was_for() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
    drain(&mut h.app, |_| {});
    h.app.paste_text(WIN, "ls\nrm x\n".to_owned());
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    h.app.perform(WIN, Action::PrevPane);
    assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Confirm,
    });
    assert_eq!(right.pasted(), ["ls\nrm x\n"]);
    assert_eq!(left.pasted(), Vec::<String>::new());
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

/// `kelp_window_free` 要同步放掉渲染器：之后前端就释放视图了。layer 的引用计数回到 attach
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
            ChromeMode::Drawn,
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

/// 宿主给的配置文件（Swift 外壳的 `config_dir`）：Settings 打开的、写模板的都是它。
#[test]
fn the_settings_file_is_the_one_the_host_gave() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kelp/config.toml");
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_config_path(path.clone());
    app.open_settings_file();
    assert!(path.is_file(), "no template at {}", path.display());
    let mut opened = Vec::new();
    drain(&mut app, |effect| {
        if let Effect::App(AppEffect::OpenTextEditor(p)) = effect {
            opened.push(p);
        }
    });
    assert_eq!(opened, [path]);
}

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
    let err = unsafe { app.attach_window(WIN, target, (800, 500), 2.0, ChromeMode::Drawn, 0) }
        .unwrap_err();
    assert!(err.to_string().contains("display handle"), "{err}");
    assert!(app.windows.get(WIN).is_none());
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
/// 都换。程序用 DECSCUSR 设过形状的由内核保留（kelp-vt 的
/// `default_cursor_shape_applies_until_program_sets_one`），这里不重复测。
///
/// 测不到的一处：`spawn_pane` 是否经过 `new_core`。`spawn_pane` 会起用户的默认 shell，测试里
/// 不调；假 pane 走的是 `spawn_fake`。这一处靠 `spawn_pane` 里只有 `new_core` 一条建内核的路，
/// 以及手动清单（settings-window.md 第 9 条：新开的 tab 也是设置的形状）。
#[test]
#[cfg(unix)]
fn cursor_style_reaches_new_and_open_panes() {
    use crate::fake_core::{Call, FakeCore};
    use kelp_core::CursorShape;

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

/// 退回不透明和玻璃侧栏由前端报的事实算（[`Session::sync_opacity`]）："减少透明度"或原生全屏
/// 时不透明，两个都撤掉才恢复；系统有玻璃、没开"减少透明度"时能用玻璃。窗口建好之前推的
/// 值在建窗口时生效。
#[test]
#[cfg(target_os = "macos")]
fn opacity_follows_reduce_transparency_and_fullscreen() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_reduce_transparency(true);
    app.set_glass_supported(true);
    let mut h = offscreen(app);
    let state = |h: &Offscreen| {
        let w = h.app.windows.view(WIN).unwrap();
        (w.force_opaque, w.glass_available)
    };
    let fullscreen = |h: &mut Offscreen, win: WindowId, on: bool| {
        h.app.set_titlebar(
            win,
            TitlebarMetrics {
                fullscreen: on,
                ..TitlebarMetrics::default()
            },
        );
    };
    assert_eq!(state(&h), (true, false), "pushed before the window");
    h.app.set_reduce_transparency(false);
    assert_eq!(state(&h), (false, true));
    fullscreen(&mut h, WIN, true);
    assert_eq!(state(&h), (true, true));
    h.app.set_reduce_transparency(true);
    assert_eq!(state(&h), (true, false));
    fullscreen(&mut h, WIN, false);
    assert_eq!(state(&h), (true, false), "still reduced");
    h.app.set_reduce_transparency(false);
    assert_eq!(state(&h), (false, true));
    h.app.set_glass_supported(false);
    assert_eq!(state(&h), (false, false));
    // 别的窗口的标题栏不算
    fullscreen(&mut h, WindowId(99), true);
    assert_eq!(state(&h), (false, false));
}

/// 背景从透明回到不透明（kelp-render.md §7.6）：layer 和窗口先保持非 opaque，按不透明画一帧，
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

/// 玻璃关掉或者用不了时，画出来的和没有玻璃时逐字节一样（a5b 复查：一次性的 A/B 换成留在仓库里
/// 的测试）。左、右、上三种布局，不透明度 1 和 0.5，各画四帧：平时、窗口失焦、拖到待收起 50 pt、
/// 收起。两个 tab，活动的那个分屏，失焦的 pane 有选区，另一个 pane 用 OSC 11 换了背景。
/// 不透明度 1 时整帧没有透明的像素。对照：玻璃打开时左右布局的第一帧不一样，说明比得出差别。
#[test]
#[cfg(target_os = "macos")]
fn glass_off_draws_exactly_like_no_glass() {
    let frames = |placement: TabPlacement, opacity: f32, glass: bool, available: bool| {
        let clip = clipboard();
        let mut app = session(&clip, Arc::new(NoWake));
        app.config.window.tab_position = placement;
        app.config.window.background_opacity = opacity;
        app.config.window.sidebar_glass = glass;
        app.config.cursor.blink = false;
        let mut h = offscreen_at(app, (1000, 600), 1.0);
        open_fake_tab(&mut h.app, "exec sleep 30", None);
        let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
        let second = split_fake(&mut h.app, first.tab, "exec sleep 30");
        *first.span.lock().unwrap() = Some(kelp_core::SelectionSpan {
            start: kelp_core::ViewPoint { col: 0, row: 0 },
            end: kelp_core::ViewPoint { col: 6, row: 1 },
            rectangular: false,
        });
        *second.bg.lock().unwrap() = Some(kelp_core::Rgb::new(40, 60, 90));
        let mut cfg = crate::setup::render_config(&h.app.config);
        // 字形同步画完，几次画帧之间不差字
        cfg.glyphs.sync_budget = Duration::from_secs(5);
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
        h.app.set_glass_available(WIN, available);
        let mut out = Vec::new();
        let mut shot = |h: &mut Offscreen| {
            // 两帧：玻璃打开时第二帧才挖洞
            for _ in 0..2 {
                h.app.render(WIN);
            }
            let w = h.app.windows.view(WIN).unwrap();
            out.push(w.renderer.read_offscreen().unwrap().2);
        };
        shot(&mut h);
        h.app.focus_changed(WIN, false);
        shot(&mut h);
        h.app.focus_changed(WIN, true);
        ws_mut(&mut h.app).sidebar_collapsing = Some(50.0);
        shot(&mut h);
        ws_mut(&mut h.app).sidebar_collapsing = None;
        h.app.set_reduce_motion(true);
        h.app.perform(WIN, Action::ToggleSidebar);
        shot(&mut h);
        out
    };
    for placement in [TabPlacement::Left, TabPlacement::Right, TabPlacement::Top] {
        for opacity in [1.0, 0.5] {
            let case = format!("{placement:?} opacity {opacity}");
            let plain = frames(placement, opacity, false, false);
            if opacity == 1.0 {
                for (i, px) in plain.iter().enumerate() {
                    assert!(
                        px.chunks(4).all(|p| p[3] == 255),
                        "{case} frame {i} has transparent pixels"
                    );
                }
            }
            for (glass, available) in [(false, true), (true, false)] {
                let got = frames(placement, opacity, glass, available);
                for (i, (a, b)) in plain.iter().zip(&got).enumerate() {
                    assert!(
                        a == b,
                        "{case} glass {glass} available {available}: frame {i} differs"
                    );
                }
            }
            if opacity == 1.0 && placement != TabPlacement::Top {
                let on = frames(placement, opacity, true, true);
                assert!(on[0] != plain[0], "{case}: glass on should differ");
            }
        }
    }
}

/// 改名作用于 tab：tab 里每个 pane 都显示这个名字，焦点换到哪个 pane 都一样。
#[test]
#[cfg(unix)]
fn renaming_names_every_pane_of_the_tab() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    let second = split_fake(&mut app, first.tab, "exec sleep 30");
    let other = open_fake_tab(&mut app, "exec sleep 30", None);
    app.rename_tab(first.tab, Some("work"));
    let title = |p: PaneId| app.panes.get(p).map(|p| p.title.clone());
    assert_eq!(title(first.pane).as_deref(), Some("work"));
    assert_eq!(title(second.pane).as_deref(), Some("work"));
    assert_ne!(title(other.pane).as_deref(), Some("work"));
}

/// session list 列出每个 pane；active 只给活动 tab 的焦点 pane。tab 上的"退出"要所有 pane
/// 都退出了才算。
#[test]
#[cfg(unix)]
fn split_tabs_list_every_pane() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    let second = split_fake(&mut app, first.tab, "exec sleep 30");
    let list = app.session_list(false);
    let ids = |p: PaneId| app.panes.get(p).unwrap().pane_id.clone();
    let shown: Vec<_> = list
        .iter()
        .map(|s| (s.pane_id.clone(), s.tab_index, s.active))
        .collect();
    assert_eq!(
        shown,
        [(ids(first.pane), 0, false), (ids(second.pane), 0, true)]
    );
    let now = Instant::now();
    // 先退出树里靠后的那个：只看最后一个 pane 的话会错当成整个 tab 退出了
    app.main_message(MainMsg::ChildExit(second.pane, None));
    assert!(!app.tab_shown(first.tab, now).exited, "one pane still runs");
    app.main_message(MainMsg::ChildExit(first.pane, None));
    assert!(app.tab_shown(first.tab, now).exited);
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

/// 窗口是一个不挂在任何窗口上的 CAMetalLayer：不开窗口、不抢焦点（kelp-render
/// `tests/it/surface_layer.rs` 的做法）。wgpu-hal 建 surface 时自己 retain
/// 了 layer（wgpu-hal 30.0.1 `metal/surface.rs:46-48`），字段按声明顺序 drop（Session
/// 先放掉渲染器、layer 后放）只是多一层保险。
#[cfg(target_os = "macos")]
struct Offscreen {
    app: Session,
    _layer: objc2::rc::Retained<objc2_quartz_core::CAMetalLayer>,
    /// [`Offscreen::attach`] 接上的别的窗口的 layer。
    more: Vec<objc2::rc::Retained<objc2_quartz_core::CAMetalLayer>>,
}

#[cfg(target_os = "macos")]
impl Offscreen {
    /// 再接一个 800×500 的离屏窗口 `win`，带上 `seed`，然后定下网格（前端显示窗口后第一次
    /// set_titlebar）。
    fn attach(&mut self, win: WindowId, seed: u64, mode: ChromeMode) {
        self.attach_unlaid(win, seed, mode);
        self.app.set_titlebar(win, TitlebarMetrics::default());
    }

    /// 只 attach，前端还没报标题栏，窗口还没第一次定下网格。
    fn attach_unlaid(&mut self, win: WindowId, seed: u64, mode: ChromeMode) {
        let layer = objc2_quartz_core::CAMetalLayer::new();
        let ptr = &*layer as *const objc2_quartz_core::CAMetalLayer as *mut std::ffi::c_void;
        // SAFETY: layer 放进 more，比 Session 晚 drop。
        unsafe {
            self.app.attach_window(
                win,
                SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
                (800, 500),
                2.0,
                mode,
                seed,
            )
        }
        .unwrap();
        self.more.push(layer);
    }

    /// `win` 的 tab，按顺序。
    fn tabs(&self, win: WindowId) -> Vec<TabId> {
        self.app.windows.get(win).unwrap().tabs.iter().collect()
    }
}

#[cfg(target_os = "macos")]
fn offscreen(app: Session) -> Offscreen {
    offscreen_at(app, (800, 500), 2.0)
}

/// 同 [`offscreen`]，指定窗口的物理像素尺寸和 scale。
#[cfg(target_os = "macos")]
fn offscreen_at(app: Session, size: (u32, u32), scale: f64) -> Offscreen {
    offscreen_with(app, size, scale, ChromeMode::Drawn)
}

/// 同 [`offscreen_at`]，指定 tab 栏由谁画。
#[cfg(target_os = "macos")]
fn offscreen_with(app: Session, size: (u32, u32), scale: f64, mode: ChromeMode) -> Offscreen {
    let mut app = app;
    let layer = objc2_quartz_core::CAMetalLayer::new();
    let ptr = &*layer as *const objc2_quartz_core::CAMetalLayer as *mut std::ffi::c_void;
    // SAFETY: layer 放在 Offscreen 里，比 Session 晚 drop。
    unsafe {
        app.attach_window(
            WIN,
            SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
            size,
            scale,
            mode,
            0,
        )
    }
    .unwrap();
    Offscreen {
        app,
        _layer: layer,
        more: Vec::new(),
    }
}

/// 派发到现在为止的效果，交给 `apply`。
fn drain(app: &mut Session, mut apply: impl FnMut(Effect)) {
    EffectQueue::drain(app, |app| &mut app.effects, |_, effect| apply(effect));
}

#[test]
#[cfg(unix)]
fn paste_right_after_a_clipboard_write_reads_the_new_text() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let pane = open_fake_tab(&mut app, "exec sleep 30", None).pane;
    // 同一批消息里：程序用 OSC 52 写剪贴板，紧跟着用户按 ⌘V。写要在这一批里就生效。
    app.main_message(MainMsg::CoreEvents(
        pane,
        vec![TermEvent::ClipboardStore {
            kind: ClipboardKind::Clipboard,
            data: b"new".to_vec(),
        }],
    ));
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().reads, [Some("new".to_owned())]);
}

#[test]
#[cfg(unix)]
fn paste_right_after_a_copy_reads_the_selection() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    *fake.selection.lock().unwrap() = Some("copied".into());
    // ⌘C 紧跟 ⌘V（键盘和菜单都落到 perform）。
    app.perform(WIN, Action::Copy);
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().reads, [Some("copied".to_owned())]);
}

#[test]
#[cfg(unix)]
fn paste_right_after_copy_link_reads_the_link() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let tab = open_fake_tab(&mut app, "exec sleep 30", None).tab;
    // 在链接上右键弹了菜单，选了 Copy Link，紧跟着 ⌘V。
    app.context_target = Some((
        WIN,
        ContextTarget::Grid {
            tab,
            link: Some("https://example.com/a".into()),
        },
    ));
    app.main_message(MainMsg::ContextCommand(context_menu::id(Item::CopyLink)));
    app.perform(WIN, Action::Paste);
    assert_eq!(
        clip.borrow().reads,
        [Some("https://example.com/a".to_owned())]
    );
}

/// 右键菜单和就地改名开着时窗口被关（kelp_window_free）：之后才到的选择和改名结果都丢掉。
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
            link: Some("https://example.com/a".into()),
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

fn clipboard_with(fill: impl FnOnce(&mut FakeClipboard)) -> Rc<std::cell::RefCell<FakeClipboard>> {
    let mut clip = FakeClipboard {
        change_count: 1,
        ..Default::default()
    };
    fill(&mut clip);
    Rc::new(std::cell::RefCell::new(clip))
}

/// 只有图片：存成临时 PNG，粘贴它转义后的路径；同一份剪贴板内容再粘贴用同一个文件；
/// 退出时删掉。
#[test]
#[cfg(unix)]
fn pasting_an_image_pastes_the_path_of_a_saved_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let png = b"\x89PNG fake".to_vec();
    let clip = clipboard_with(|c| c.png = Some(png.clone()));
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut app);
    app.perform(WIN, Action::Paste);
    let dir = tmp
        .path()
        .join(format!("Kelp/paste/{}", std::process::id()));
    let saved: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(std::fs::read(&saved[0]).unwrap(), png);
    let path = paste::escape_paths(&saved);
    assert_eq!(fake.pasted(), [path.clone(), path]);
    assert_eq!(
        clip.borrow().png_reads,
        1,
        "the second paste reuses the file"
    );
    app.shutdown();
    assert!(!saved[0].exists(), "removed on quit");
}

/// 图片太大：不粘贴，在窗口上提示（贴了没反应又没提示是最糟的）。
#[test]
#[cfg(target_os = "macos")]
fn a_too_large_image_is_reported() {
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png_error = Some(paste::PngError::TooLarge { bytes: 100 << 20 });
        c.png_gate = Some(gate.clone());
    });
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    assert_eq!(notices(&mut h.app), [], "told once the read is done");
    gate.open();
    finish_image_pastes(&mut h.app);
    assert_eq!(
        notices(&mut h.app),
        [(
            "The image is too large to paste.".to_owned(),
            "The image is about 105 MB. Images up to 67 MB can be pasted.".to_owned()
        )]
    );
    assert_eq!(fake.pasted(), Vec::<String>::new());
}

/// 派发到现在为止的效果，收下这个窗口弹出的提示（标题、正文）。
#[cfg(target_os = "macos")]
fn notices(app: &mut Session) -> Vec<(String, String)> {
    let mut notices = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(WIN, WindowEffect::ShowSheet { sheet, .. }) = effect
            && let crate::dialog::SheetSpec::Notice(notice) = sheet
        {
            notices.push((notice.title, notice.body));
        }
    });
    notices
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
        ["Kelp couldn't move the tabs."],
        "the rest wait in line"
    );
}

/// 读出来的 PNG 超过上限（读的时候没报，比如平台估算偏小）：存图前拦下，一样提示。
#[test]
#[cfg(target_os = "macos")]
fn an_image_over_the_limit_is_not_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let clip = clipboard_with(|c| c.png = Some(vec![0; paste::MAX_IMAGE_BYTES + 1]));
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut h.app);
    assert_eq!(
        notices(&mut h.app),
        [(
            "The image is too large to paste.".to_owned(),
            "The image is about 68 MB. Images up to 67 MB can be pasted.".to_owned()
        )]
    );
    assert_eq!(fake.pasted(), Vec::<String>::new());
    assert!(!tmp.path().join("Kelp").exists(), "nothing written");
}

/// 存不了图（临时目录的位置是个普通文件）：不粘贴，提示。
#[test]
#[cfg(target_os = "macos")]
fn an_image_that_cannot_be_saved_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("file");
    std::fs::write(&base, b"").unwrap();
    let clip = clipboard_with(|c| c.png = Some(b"\x89PNG fake".to_vec()));
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.paste_store = paste::PasteStore::in_dir(&base, std::process::id());
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut h.app);
    let shown = notices(&mut h.app);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].0, "Kelp couldn't paste the image.");
    assert!(!shown[0].1.is_empty());
    assert_eq!(fake.pasted(), Vec::<String>::new());
}

/// 读图时 panic 了：提示，这次不粘贴。读图线程还在，下一次 ⌘V 照常粘贴。
#[test]
#[cfg(target_os = "macos")]
fn a_read_that_panics_is_reported_and_the_next_paste_still_works() {
    let tmp = tempfile::tempdir().unwrap();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_panic = true;
    });
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut h.app);
    assert_eq!(
        notices(&mut h.app),
        [(
            "Kelp couldn't paste the image.".to_owned(),
            "Kelp couldn't read the image from the clipboard.".to_owned()
        )]
    );
    assert_eq!(fake.pasted(), Vec::<String>::new());
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
        c.png_panic = false;
    }
    h.app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut h.app);
    let pasted = fake.pasted();
    assert_eq!(pasted.len(), 1, "{pasted:?}");
}

/// 读图线程意外没了（发不进去）：排在它那里的读图作废，提示一次，记录清掉（不然之后都在
/// 等它），起新线程读这一次。
#[test]
#[cfg(target_os = "macos")]
fn a_lost_image_reader_is_replaced_and_its_pastes_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    // 线程没了：换成一个收不到的发送端（原来的线程收到"不要了"，读完第一张也不存）。
    let (tx, rx) = mpsc::channel();
    drop(rx);
    h.app.image_worker = Some(ImageWorker {
        tx,
        alive: Arc::new(AtomicBool::new(true)),
    });
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
        c.png_gate = None;
    }
    h.app.perform(WIN, Action::Paste);
    assert_eq!(
        notices(&mut h.app),
        [(
            "Kelp couldn't paste an earlier image.".to_owned(),
            "Kelp stopped reading it before it finished. Copy the image again to paste it."
                .to_owned()
        )]
    );
    gate.open();
    finish_image_pastes(&mut h.app);
    let dir = tmp
        .path()
        .join(format!("Kelp/paste/{}", std::process::id()));
    let saved: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert_eq!(std::fs::read(&saved[0]).unwrap(), b"\x89PNG two");
    assert_eq!(fake.pasted(), [paste::escape_paths(&saved)]);
}

/// 读图线程没了，但作废的那张图等着的 pane 都退出了：不提示，这一次照常贴进现在的 pane。
#[test]
#[cfg(target_os = "macos")]
fn a_lost_image_reader_says_nothing_when_no_pane_is_waiting() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    let second = split_fake(&mut h.app, first.tab, "exec sleep 30");
    h.app.panes.get_mut(first.pane).unwrap().exited = Some(None);
    let (tx, rx) = mpsc::channel();
    drop(rx);
    h.app.image_worker = Some(ImageWorker {
        tx,
        alive: Arc::new(AtomicBool::new(true)),
    });
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
        c.png_gate = None;
    }
    h.app.perform(WIN, Action::Paste);
    assert_eq!(notices(&mut h.app), []);
    gate.open();
    finish_image_pastes(&mut h.app);
    assert_eq!(first.pasted(), Vec::<String>::new());
    assert_eq!(second.pasted().len(), 1);
}

/// 退出（`shutdown`）以后读图线程不再干活：排着的不读，正在读的读完不存，不会把清理掉的
/// 目录建回来。
#[test]
#[cfg(unix)]
fn image_reads_stop_after_shutdown() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let started = clip.borrow().png_started.clone();
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
        c.png_gate = None;
    }
    app.perform(WIN, Action::Paste);
    let deadline = Instant::now() + Duration::from_secs(5);
    while started.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "the first read never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.shutdown();
    gate.open();
    // 给读图线程一点时间：没停下的话第二张会读，第一张会存。
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(started.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(
        !tmp.path().join("Kelp").exists(),
        "nothing written after shutdown"
    );
}

/// 剪贴板换了图再按 ⌘V：只有一个读图线程，后一张等前一张读完才读，按按下的顺序粘贴。
#[test]
#[cfg(unix)]
fn different_images_are_read_one_at_a_time_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
        c.png_gate = None;
    }
    app.perform(WIN, Action::Paste);
    // 第二张不用等 gate，但读图线程卡在第一张上。
    let until = Instant::now() + Duration::from_millis(100);
    while Instant::now() < until {
        app.process_main_queue();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.image_pastes.len(), 2, "the second waits for the first");
    assert_eq!(fake.pasted(), Vec::<String>::new());
    gate.open();
    finish_image_pastes(&mut app);
    let dir = tmp
        .path()
        .join(format!("Kelp/paste/{}", std::process::id()));
    let path_of = |png: &[u8]| {
        std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| std::fs::read(p).unwrap() == png)
            .unwrap()
    };
    let one = paste::escape_paths(&[path_of(b"\x89PNG one")]);
    let two = paste::escape_paths(&[path_of(b"\x89PNG two")]);
    assert_eq!(fake.pasted(), [one, two]);
}

/// 有风险的粘贴在等确认时，⌘V（菜单照样会来）和拖放都不读剪贴板、不粘贴：
/// 不能换掉正在问的确认，也不能绕过它写进程序。
#[test]
#[cfg(target_os = "macos")]
fn nothing_is_pasted_while_a_confirm_is_open() {
    let clip = clipboard_with(|c| c.text = Some("echo hi\n".into()));
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    assert!(
        h.app.windows.view(WIN).unwrap().sheets.asking(),
        "asks first"
    );
    assert_eq!(clip.borrow().reads.len(), 1);

    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.text = Some("ls".into());
    }
    h.app.perform(WIN, Action::Paste);
    assert_eq!(
        clip.borrow().reads.len(),
        1,
        "the clipboard is not read again"
    );

    h.app.file_dropped(WIN, "/tmp/a.png".into());
    h.app.tick(Instant::now());
    assert_eq!(fake.pasted(), Vec::<String>::new());
    assert!(
        h.app.windows.view(WIN).unwrap().sheets.asking(),
        "still asking"
    );
}

/// pane 的子进程已经退出：粘贴了也没人读，剪贴板不读、图不存。
#[test]
#[cfg(unix)]
fn nothing_is_read_for_an_exited_pane() {
    let clip = clipboard_with(|c| {
        c.text = Some("x".into());
        c.png = Some(b"png".to_vec());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.main_message(MainMsg::ChildExit(fake.pane, None));
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().reads, []);
    assert_eq!(clip.borrow().png_reads, 0);
}

/// 启动时清掉已经不在的实例留下的粘贴图片，自己的留着。`measuring` 时这几步都不做。
#[test]
#[cfg(unix)]
fn start_sweeps_pastes_left_by_dead_instances() {
    assert_eq!(
        StartSteps::new(false),
        StartSteps {
            bin_dir: true,
            ipc: true,
            sweep_pastes: true
        }
    );
    assert_eq!(
        StartSteps::new(true),
        StartSteps {
            bin_dir: false,
            ipc: false,
            sweep_pastes: false
        }
    );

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
    let root = tmp.path().join("Kelp/paste");
    assert!(!root.join(dead.to_string()).exists());
    assert!(root.join(own.to_string()).exists());
}

/// 只有 TIFF、太大不转：没有 PNG 的大小可报，提示里不写数字，建议拖文件进来。
#[test]
#[cfg(target_os = "macos")]
fn an_image_too_large_to_convert_is_reported_without_a_size() {
    let clip = clipboard_with(|c| c.png_error = Some(paste::PngError::TooLargeToConvert));
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    finish_image_pastes(&mut h.app);
    assert_eq!(
        notices(&mut h.app),
        [(
            "The image is too large to paste.".to_owned(),
            "The image is too large to convert for pasting. Save it as a file and drag the \
                 file into the window instead."
                .to_owned()
        )]
    );
    assert_eq!(fake.pasted(), Vec::<String>::new());
}

/// 等后台的图片粘贴都回来，处理掉（代替事件循环）。
#[cfg(unix)]
fn finish_image_pastes(app: &mut Session) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.process_main_queue();
        if app.image_pastes.is_empty() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for the image");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// 只有图片的 ⌘V 在后台读，主线程不等。读完粘贴进发起时的 pane，中间切到别的 tab 也一样。
#[test]
#[cfg(unix)]
fn an_image_is_read_in_the_background_and_goes_to_its_pane() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG fake".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    assert_eq!(first.pasted(), Vec::<String>::new(), "not waited for");
    let second = open_fake_tab(&mut app, "exec sleep 30", None);
    assert_eq!(app.active_pane_id(WIN), Some(second.pane));
    gate.open();
    finish_image_pastes(&mut app);
    let pasted = first.pasted();
    assert_eq!(pasted.len(), 1, "{pasted:?}");
    assert!(pasted[0].contains("kelp-paste-"), "{pasted:?}");
    assert_eq!(second.pasted(), Vec::<String>::new());
}

/// 同一份剪贴板内容在读的时候再按 ⌘V：不再读一次，只粘贴一次。剪贴板换了内容就另读一次，
/// 两次各自粘贴。
#[test]
#[cfg(unix)]
fn a_paste_while_the_same_image_is_read_is_not_repeated() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG one".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().png_reads, 1);
    {
        let mut c = clip.borrow_mut();
        c.change_count += 1;
        c.png = Some(b"\x89PNG two".to_vec());
    }
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().png_reads, 2, "new content is read again");
    gate.open();
    finish_image_pastes(&mut app);
    let pasted = fake.pasted();
    assert_eq!(pasted.len(), 2, "{pasted:?}");
    assert_ne!(pasted[0], pasted[1]);
}

/// 同一份图片在读的时候，别的 pane 也按了 ⌘V：只读一次，每个 pane 都收到。先按的 pane 在
/// 读完之前退出了，后按的照样收到。
#[test]
#[cfg(unix)]
fn every_pane_that_pastes_the_same_image_gets_it() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG fake".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    let second = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    let third = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().png_reads, 1);
    app.main_message(MainMsg::ChildExit(first.pane, None));
    gate.open();
    finish_image_pastes(&mut app);
    assert_eq!(first.pasted(), Vec::<String>::new());
    let pasted = second.pasted();
    assert_eq!(pasted.len(), 1, "{pasted:?}");
    assert_eq!(third.pasted(), pasted);
}

/// 存好的图片没交给 PasteStore 登记（结果送不回主线程，或者消息没处理就丢了）：删掉文件。
/// 登记过的不删。
#[test]
#[cfg(unix)]
fn an_unclaimed_saved_image_is_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let lost = tmp.path().join("lost.png");
    let kept = tmp.path().join("kept.png");
    std::fs::write(&lost, b"png").unwrap();
    std::fs::write(&kept, b"png").unwrap();
    drop(MainMsg::ImageRead(ImageRead {
        id: 0,
        outcome: ImageOutcome::Saved(SavedImage(Some(lost.clone()))),
    }));
    assert!(!lost.exists());
    let claimed = SavedImage(Some(kept.clone())).take();
    assert_eq!(claimed, kept);
    assert!(kept.exists());
}

/// 读完的时候发起粘贴的 pane 已经退出：不粘贴。存好的文件照样登记，退出时删掉。
#[test]
#[cfg(unix)]
fn an_image_read_for_an_exited_pane_is_dropped_and_cleaned_up() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG fake".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    app.main_message(MainMsg::ChildExit(fake.pane, None));
    gate.open();
    finish_image_pastes(&mut app);
    assert_eq!(fake.pasted(), Vec::<String>::new());
    let dir = tmp
        .path()
        .join(format!("Kelp/paste/{}", std::process::id()));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "saved");
    app.shutdown();
    assert!(!dir.exists(), "removed on quit");
}

/// 读完发现图片太大，但发起粘贴的 pane 已经退出：不提示（用户已经不在那里了）。
#[test]
#[cfg(target_os = "macos")]
fn a_too_large_image_for_an_exited_pane_is_not_reported() {
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png_error = Some(paste::PngError::TooLargeToConvert);
        c.png_gate = Some(gate.clone());
    });
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::Paste);
    h.app.main_message(MainMsg::ChildExit(fake.pane, None));
    gate.open();
    finish_image_pastes(&mut h.app);
    assert_eq!(notices(&mut h.app), []);
}

/// 读的时候剪贴板换了内容（读到的可能是新的图）：照样粘贴。再按 ⌘V 是新的版本号，重新读，
/// 不会拿到按旧版本号记下的文件。
#[test]
#[cfg(unix)]
fn an_image_read_while_the_clipboard_changed_is_pasted() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::default();
    let clip = clipboard_with(|c| {
        c.png = Some(b"\x89PNG fake".to_vec());
        c.png_gate = Some(gate.clone());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.paste_store = paste::PasteStore::in_dir(tmp.path(), std::process::id());
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    clip.borrow_mut().change_count += 1;
    gate.open();
    finish_image_pastes(&mut app);
    assert_eq!(fake.pasted().len(), 1);
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().png_reads, 2, "read again");
    finish_image_pastes(&mut app);
    assert_eq!(fake.pasted().len(), 2);
}

/// 有文字也有图（Numbers 复制单元格）：贴文字，图片根本不读。
#[test]
#[cfg(unix)]
fn text_wins_over_an_image_and_the_image_is_not_read() {
    let clip = clipboard_with(|c| {
        c.text = Some("a1".into());
        c.png = Some(b"png".to_vec());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    assert_eq!(fake.pasted(), ["a1"]);
    assert_eq!(clip.borrow().png_reads, 0);
}

/// Finder 复制的文件：贴转义后的路径，空格分隔；不是绝对路径的丢掉。
#[test]
#[cfg(unix)]
fn pasting_files_pastes_their_escaped_paths() {
    let clip = clipboard_with(|c| {
        c.text = Some("a b.png".into());
        c.files = vec![
            "/tmp/a b.png".into(),
            "relative.png".into(),
            "/tmp/c.png".into(),
        ];
    });
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", None);
    app.perform(WIN, Action::Paste);
    assert_eq!(fake.pasted(), ["/tmp/a\\ b.png /tmp/c.png"]);
    assert_eq!(clip.borrow().reads, [], "the file name text is not read");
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

/// 没有 pane 可贴：剪贴板一样都不读（不会为它存图）。
#[test]
fn nothing_is_read_without_a_pane() {
    let clip = clipboard_with(|c| {
        c.text = Some("x".into());
        c.png = Some(b"png".to_vec());
    });
    let mut app = session(&clip, Arc::new(NoWake));
    app.perform(WIN, Action::Paste);
    assert_eq!(clip.borrow().reads, []);
    assert_eq!(clip.borrow().png_reads, 0);
}

/// 一次拖进来几个文件（winit 一个文件一个事件）：攒到 tick 一次粘贴，空格分隔。别的窗口的
/// 不算。
#[test]
#[cfg(target_os = "macos")]
fn dropped_files_are_pasted_together_on_tick() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.file_dropped(WIN, "/tmp/a b.png".into());
    h.app.file_dropped(WindowId(99), "/tmp/other.png".into());
    h.app.file_dropped(WIN, "/tmp/c.png".into());
    assert_eq!(fake.pasted(), Vec::<String>::new(), "not before tick");
    h.app.tick(Instant::now());
    assert_eq!(fake.pasted(), ["/tmp/a\\ b.png /tmp/c.png"]);
    h.app.tick(Instant::now());
    assert_eq!(fake.pasted().len(), 1, "pasted once");
}

/// Swift 的拖放（`kelp_window_drop_files`、`drop_text`）：落在哪个 pane 就当场粘进哪个，
/// 不改焦点；落在分隔线上时粘进焦点 pane。相对路径、空的、别的窗口的都不算。
#[test]
#[cfg(target_os = "macos")]
fn drops_go_to_the_pane_under_the_pointer() {
    let (mut h, left, right) = split_window();
    let l = h.app.active_layout(WIN).rect_of(left.pane).unwrap();
    let r = h.app.active_layout(WIN).rect_of(right.pane).unwrap();
    let (x, y) = center(l);
    let at = (f64::from(x), f64::from(y));
    assert!(!h.app.files_dropped_at(
        WIN,
        at,
        vec!["/tmp/a b.png".into(), "rel.png".into(), "/tmp/c".into()],
    ));
    assert_eq!(
        left.pasted(),
        Vec::<String>::new(),
        "a relative path drops the batch"
    );
    assert!(
        h.app
            .files_dropped_at(WIN, at, vec!["/tmp/a b.png".into(), "/tmp/c".into()])
    );
    assert_eq!(left.pasted(), ["/tmp/a\\ b.png /tmp/c"]);
    assert_eq!(right.pasted(), Vec::<String>::new());
    assert_eq!(
        h.app.panes.focused_id(left.tab),
        Some(right.pane),
        "the focus stays"
    );

    let divider = (f64::from((l.x + l.w + r.x) / 2.0), at.1);
    assert!(h.app.text_dropped_at(WIN, divider, "echo hi".into()));
    assert_eq!(right.pasted(), ["echo hi"]);

    assert!(
        !h.app
            .files_dropped_at(WindowId(99), at, vec!["/tmp/x".into()])
    );
    assert!(!h.app.files_dropped_at(WIN, at, vec!["x".into()]));
    assert!(!h.app.files_dropped_at(WIN, at, Vec::new()));
    assert!(!h.app.text_dropped_at(WIN, at, String::new()));
    assert_eq!(left.pasted().len(), 1);
}

/// 拖进来的文字和粘贴一样：有风险时先确认；确认开着时再拖什么都不粘。
#[test]
#[cfg(target_os = "macos")]
fn dropped_text_is_guarded_like_a_paste() {
    let (mut h, left, _right) = split_window();
    let (x, y) = center(h.app.active_layout(WIN).rect_of(left.pane).unwrap());
    let at = (f64::from(x), f64::from(y));
    drain(&mut h.app, |_| {});
    assert!(
        h.app.text_dropped_at(WIN, at, "rm -rf ~/x\n".into()),
        "asking counts"
    );
    assert!(
        h.app.windows.view(WIN).unwrap().sheets.asking(),
        "asks first"
    );
    assert_eq!(left.pasted(), Vec::<String>::new());
    assert!(!h.app.files_dropped_at(WIN, at, vec!["/tmp/a".into()]));
    assert!(!h.app.text_dropped_at(WIN, at, "ls".into()));
    assert_eq!(left.pasted(), Vec::<String>::new());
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

/// ⌃⌘S（和侧栏开关）只翻转折叠、宽度不动，并记进状态文件；tab 在上方时什么也不做、
/// 不写文件。
#[test]
fn toggle_sidebar_flips_the_fold_and_saves_it() {
    let session = |placement| {
        let mut config = Config::default();
        config.window.tab_position = placement;
        config.window.sidebar_width = 300.0;
        Session::new(
            Arc::new(NoWake),
            Box::new(FakeHost(Rc::default())),
            None,
            config::Loaded {
                config,
                problems: Vec::new(),
            },
            Paths::infer(),
            "0.0.0",
        )
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kelp/state.toml");

    let mut app = session(TabPlacement::Left);
    app.headless_window(WIN);
    app.state_path = Some(path.clone());
    assert!(app.command_state(Some(WIN)).sidebar_shown());
    app.perform(WIN, Action::ToggleSidebar);
    assert_eq!(ws(&app).sidebar, SidebarState::new(300.0, true));
    assert!(!app.command_state(Some(WIN)).sidebar_shown());
    assert_eq!(
        state_file::load(&path),
        state_file::State::new(SidebarState::new(300.0, true), 300.0)
    );
    app.perform(WIN, Action::ToggleSidebar);
    assert_eq!(ws(&app).sidebar, SidebarState::new(300.0, false));
    assert!(!state_file::load(&path).sidebar_collapsed);

    let top_path = dir.path().join("top/state.toml");
    let mut top = session(TabPlacement::Top);
    top.headless_window(WIN);
    top.state_path = Some(top_path.clone());
    top.perform(WIN, Action::ToggleSidebar);
    assert_eq!(ws(&top).sidebar, SidebarState::new(300.0, false));
    assert!(!top_path.exists());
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

/// 有没有要画的帧（取走）。
#[cfg(target_os = "macos")]
fn take_frames(app: &Session) -> Vec<WindowId> {
    let mut wins = Vec::new();
    app.take_frames_wanted(&mut wins);
    wins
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
            ChromeMode::Drawn,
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
    let path = dir.path().join("kelp/state.toml");
    let saved = SidebarState::new(260.0, true);
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let config_width = app.config.window.sidebar_width;
    state_file::save(&path, &state_file::State::new(saved, config_width)).unwrap();
    app.set_state_path(Some(path));
    let h = offscreen(app);
    assert_eq!(ws(&h.app).sidebar, saved);
}

/// 切 tab 时窗口标题换成新的活动 tab 的。
#[test]
#[cfg(target_os = "macos")]
fn switching_tabs_retitles_the_window() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let second = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.panes.get_mut(first.pane).unwrap().title = "first".into();
    h.app.panes.get_mut(second.pane).unwrap().title = "second".into();
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::SelectTab(0));
    let mut titles = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(WIN, WindowEffect::SetTitle(title)) = effect {
            titles.push(title);
        }
    });
    assert_eq!(titles, ["first"]);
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
    h.attach(WIN2, 0, ChromeMode::Native);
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
        // 原窗口 GPU 设备的缓冲（main 上另一个问题，kelp-d9 在修），这里只看要不要帧。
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

/// 拖选途中滚视口：滚轮、翻页，打字、输入法提交、粘贴滚回底部以后，内核先收到滚动，再收到
/// 一条 Update，端点落在指针所在的格子（指针没动，底下换成了别的行）。
#[test]
#[cfg(target_os = "macos")]
fn scrolling_mid_drag_moves_the_selection_head_to_the_pointer() {
    use crate::fake_core::Call;
    use kelp_core::{SelectOp, ViewportScroll};

    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    let mut h = offscreen_at(app, (800, 500), 1.0);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    // 视口在 scrollback 中间，滚轮往哪边都能滚。
    *fake.viewport.lock().unwrap() = kelp_core::Viewport {
        display_offset: 50,
        history: 100,
    };
    h.app.render(WIN);
    let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
    let (x, y) = (f64::from(grid.x) + 20.0, f64::from(grid.y + grid.h / 2.0));
    h.app.pointer_moved(WIN, (x, y));
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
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
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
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
    use kelp_core::SelectOp;

    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    let mut h = offscreen_at(app, (800, 500), 1.0);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    *fake.viewport.lock().unwrap() = kelp_core::Viewport {
        display_offset: 50,
        history: 100,
    };
    h.app.render(WIN);
    let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
    let at = (f64::from(grid.x) + 20.0, f64::from(grid.y + grid.h / 2.0));
    h.app.pointer_moved(WIN, at);
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
    h.app
        .scroll_wheel(WIN, crate::mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 });
    h.app.perform(WIN, Action::ScrollPageUp);
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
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
            .any(|c| matches!(c, Call::Scroll(kelp_core::ViewportScroll::Lines(_)))),
        "the wheel still scrolls"
    );
}

/// 左键在 `at`（逻辑 pt，测试窗口的 scale 是 1）按下再松开。前端不给连击次数（别的平台，
/// 或者 macOS 上读不到时）。
#[cfg(target_os = "macos")]
fn click_at(app: &mut Session, at: (f32, f32)) {
    clicks_at(app, at, None);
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
    let left = Some(kelp_core::MouseButton::Left);
    let writes = |clip: &Rc<std::cell::RefCell<FakeClipboard>>| clip.borrow().change_count;
    let drag = |app: &mut Session, mods: kelp_core::Modifiers| {
        app.set_modifiers(mods);
        app.pointer_moved(WIN, (f64::from(x), f64::from(y)));
        app.mouse_button(WIN, left, true, Some(1));
        app.pointer_moved(WIN, (f64::from(x + 80.0), f64::from(y)));
    };

    // 拖选：拖的途中不复制，松开时复制一次。
    drag(&mut h.app, kelp_core::Modifiers::empty());
    assert_eq!(writes(&clip), 0, "nothing is copied while dragging");
    // 拖的途中按一下中键：选区还没松开，不复制。
    let middle = Some(kelp_core::MouseButton::Middle);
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
    h.app.set_modifiers(kelp_core::Modifiers::empty());
    for count in [2, 3] {
        clicks_at(&mut h.app, (x, y), Some(count));
        assert_eq!(writes(&clip), i64::from(count), "clicks={count}");
    }

    // Shift 点击扩展已有的选区（假内核有选区文字，就算有选区）。
    h.app.set_modifiers(kelp_core::Modifiers::SHIFT);
    clicks_at(&mut h.app, (x + 40.0, y), Some(1));
    assert_eq!(writes(&clip), 4);

    // 松开时没有选区（文字为空）：不碰剪贴板。
    *fake.selection.lock().unwrap() = None;
    drag(&mut h.app, kelp_core::Modifiers::empty());
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(writes(&clip), 4);
    *fake.selection.lock().unwrap() = Some("picked".into());

    // 程序开着鼠标上报：拖动归程序，不复制；按住 Shift 拖出来的选区照样复制。
    fake.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Drag;
    drag(&mut h.app, kelp_core::Modifiers::empty());
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(writes(&clip), 4);
    drag(&mut h.app, kelp_core::Modifiers::SHIFT);
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(writes(&clip), 5);
    fake.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Off;

    // 设置关着：⌘C 照常，松开不复制。
    h.app.config.selection.copy_on_select = false;
    drag(&mut h.app, kelp_core::Modifiers::empty());
    h.app.mouse_button(WIN, left, false, Some(1));
    assert_eq!(writes(&clip), 5);
    h.app.perform(WIN, Action::Copy);
    assert_eq!(writes(&clip), 6);
}

/// 同 [`click_at`]，前端给了连击次数。
#[cfg(target_os = "macos")]
fn clicks_at(app: &mut Session, at: (f32, f32), count: Option<u8>) {
    app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    app.mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, count);
    app.mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, count);
}

/// 选区和鼠标上报：fake 内核收到的 `Select`、`Mouse` 调用。
#[cfg(target_os = "macos")]
fn pointer_calls(fake: &FakeTab) -> Vec<crate::fake_core::Call> {
    use crate::fake_core::Call;
    fake.calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, Call::Select(_) | Call::Mouse(_)))
        .cloned()
        .collect()
}

#[cfg(target_os = "macos")]
fn center(r: Rect) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

/// 左右分屏（scale 1），焦点在右边新分出来的 pane。
#[cfg(target_os = "macos")]
fn split_window() -> (Offscreen, FakeTab, FakeTab) {
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let left = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let right = split_fake(&mut h.app, left.tab, "exec sleep 30");
    (h, left, right)
}

/// 拖选途中滚轮滚在别的 pane 上：滚那个 pane，选区所在的焦点 pane 没动，选区也不跟。
#[test]
#[cfg(target_os = "macos")]
fn the_wheel_over_another_pane_mid_drag_leaves_the_selection() {
    use crate::fake_core::Call;
    let (mut h, left, right) = split_window();
    *left.viewport.lock().unwrap() = kelp_core::Viewport {
        display_offset: 50,
        history: 100,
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
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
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
            [Call::Scroll(kelp_core::ViewportScroll::Lines(_))]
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
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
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
            .contains(&Call::Scroll(kelp_core::ViewportScroll::Bottom))
    );
    assert_eq!(pointer_calls(&right), []);
}

/// 点没有焦点的 pane：只把焦点切过去，这一下不交给程序、不开始选区（和 Ghostty 一样），
/// 松开也吞掉。再点一下才照常处理。
#[test]
#[cfg(target_os = "macos")]
fn clicking_an_unfocused_pane_only_moves_focus() {
    use crate::fake_core::Call;
    let (mut h, left, right) = split_window();
    let at = center(h.app.active_layout(WIN).rect_of(left.pane).unwrap());
    click_at(&mut h.app, at);
    assert_eq!(h.app.panes.focused_id(left.tab), Some(left.pane));
    assert_eq!(pointer_calls(&left), [], "the focus click goes nowhere");
    assert_eq!(pointer_calls(&right), []);
    click_at(&mut h.app, at);
    let calls = pointer_calls(&left);
    assert!(
        matches!(
            calls[..],
            [Call::Select(kelp_core::SelectOp::Arm {
                kind: kelp_core::SelectionKind::Char,
                ..
            })]
        ),
        "{calls:?}"
    );
}

/// 拖选区从哪个 pane 开始就留在哪个 pane：拖到别的 pane 上，端点贴在它的边上。
#[test]
#[cfg(target_os = "macos")]
fn a_drag_selection_stays_in_its_pane() {
    use crate::fake_core::Call;
    use kelp_core::SelectOp;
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
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
    to(&mut h.app, center(l));
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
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
    let button = Some(kelp_core::MouseButton::Left);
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

/// 指针停着不动、布局变了（关掉分隔线另一边的 pane、再分屏）：下一帧画之前按指针现在的
/// 位置重算光标，不用等指针再动。kelp-ffi 会丢掉位置没变的移动（`move_pointer`），Swift
/// 在同一点反复报移动也到不了这里。
#[test]
#[cfg(target_os = "macos")]
fn the_divider_cursor_follows_the_layout_under_a_resting_pointer() {
    let (mut h, left, right) = split_window();
    let cursors = |app: &mut Session| {
        let mut shapes = Vec::new();
        drain(app, |effect| {
            if let Effect::Window(WIN, WindowEffect::SetCursor(shape)) = effect {
                shapes.push(shape);
            }
        });
        shapes
    };
    let at = center(h.app.active_layout(WIN).dividers[0].rect);
    cursors(&mut h.app);
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    assert_eq!(cursors(&mut h.app), [CursorShape::ColResize]);

    h.app.close_pane(right.pane);
    h.app.render(WIN);
    assert!(h.app.active_layout(WIN).dividers.is_empty());
    assert_eq!(cursors(&mut h.app), [CursorShape::Default]);

    split_fake(&mut h.app, left.tab, "exec sleep 30");
    h.app.render(WIN);
    let divider = h.app.active_layout(WIN).dividers[0].rect;
    assert!(chrome::contains(divider, at.0, at.1), "{divider:?} {at:?}");
    assert_eq!(cursors(&mut h.app), [CursorShape::ColResize]);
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
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
    h.app
        .pointer_moved(WIN, (f64::from(at.0 + 100.0), f64::from(at.1)));
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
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
        fake.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Click;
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
    right.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Motion;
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

/// 分隔线的双击要两下都按在这条线上：拖完马上再点一下不算；前端给的连击次数跨目标累加，
/// 先点 pane 再点线（clickCount 2）也不算；中间点了 tab 栏也不算。
#[test]
#[cfg(target_os = "macos")]
fn only_two_presses_on_the_divider_make_a_double_click() {
    use kelp_core::MouseButton::Left;
    let (mut h, left, right) = split_window();
    h.app.set_double_click_interval(Duration::from_secs(60));
    let at = |(x, y): (f32, f32)| (f64::from(x), f64::from(y));
    let click = |app: &mut Session, pos: (f32, f32), count: Option<u8>| {
        app.pointer_moved(WIN, at(pos));
        app.mouse_button(WIN, Some(Left), true, count);
        app.mouse_button(WIN, Some(Left), false, count);
    };
    let divider = |app: &Session| center(app.active_layout(WIN).dividers[0].rect);
    let even = |app: &Session| {
        let layout = app.active_layout(WIN);
        let (l, r) = (
            layout.rect_of(left.pane).unwrap().w,
            layout.rect_of(right.pane).unwrap().w,
        );
        (l - r).abs() <= 1.0
    };
    let drag = |app: &mut Session| {
        let from = divider(app);
        app.pointer_moved(WIN, at(from));
        app.mouse_button(WIN, Some(Left), true, None);
        app.pointer_moved(WIN, at((from.0 + 100.0, from.1)));
        app.mouse_button(WIN, Some(Left), false, None);
        assert!(!even(app));
    };

    drag(&mut h.app);
    let d = divider(&h.app);
    click(&mut h.app, d, None);
    assert!(!even(&h.app), "the drag is not the first click");
    let d = divider(&h.app);
    click(&mut h.app, d, None);
    assert!(even(&h.app));

    drag(&mut h.app);
    let l = h.app.active_layout(WIN).rect_of(left.pane).unwrap();
    click(&mut h.app, center(l), Some(1));
    let d = divider(&h.app);
    click(&mut h.app, d, Some(2));
    assert!(!even(&h.app), "clickCount 2 counted a click on a pane");

    let tab = {
        let w = h.app.windows.view(WIN).unwrap();
        center(ws(&h.app).tab_layout(w).tabs[0].title)
    };
    click(&mut h.app, tab, None);
    let d = divider(&h.app);
    click(&mut h.app, d, None);
    assert!(!even(&h.app), "a click on the tab bar in between");

    // 右键按在线上（按在 pane 上的话 split_press 本来就会打断）
    let d = divider(&h.app);
    h.app.pointer_moved(WIN, at(d));
    for pressed in [true, false] {
        h.app
            .mouse_button(WIN, Some(kelp_core::MouseButton::Right), pressed, None);
    }
    let d = divider(&h.app);
    click(&mut h.app, d, None);
    assert!(!even(&h.app), "a right click on the divider in between");
}

/// Swift 外壳的改尺寸（[`Session::resize_view`]）：点按 scale 四舍五入成像素，当场画好这一帧，
/// present 走 CA 事务，不再请求下一帧（前端也不再调 frame，一次改尺寸只画一帧）。scale 变了
/// 一样只画一帧。尺寸、scale 都没变时不重新 configure surface。
#[test]
#[cfg(target_os = "macos")]
fn resize_view_draws_one_frame_at_the_rounded_size() {
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 2.0);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    // 返回 drawableSize、这次有没有画（tab 栏在画帧时才建）、画完要不要下一帧
    let resize = |h: &mut Offscreen, pt: (f64, f64), scale: f64| {
        h.app.take_frames_wanted(&mut Vec::new());
        h.app.windows.view_mut(WIN).unwrap().tab_bar = None;
        h.app.resize_view(WIN, pt, scale);
        let d = h._layer.drawableSize();
        let drawn = h.app.windows.view(WIN).unwrap().tab_bar.is_some();
        let mut wanted = Vec::new();
        h.app.take_frames_wanted(&mut wanted);
        ((d.width, d.height), drawn, wanted)
    };
    let configures = |h: &Offscreen| {
        h.app
            .windows
            .view(WIN)
            .unwrap()
            .renderer
            .surface_configure_count()
    };

    let before = h.app.panes.get(fake.pane).unwrap().size();
    assert_eq!(
        resize(&mut h, (400.25, 300.75), 2.0),
        ((801.0, 602.0), true, vec![]),
        "800.5、601.5 四舍五入"
    );
    assert!(h._layer.presentsWithTransaction(), "和改尺寸同一个事务");
    let after = h.app.panes.get(fake.pane).unwrap().size();
    assert!(after.cols < before.cols && after.rows < before.rows);

    let n = configures(&h);
    assert_eq!(resize(&mut h, (400.25, 300.75), 2.0).0, (801.0, 602.0));
    assert_eq!(configures(&h), n, "没变时不重新 configure");

    assert_eq!(
        resize(&mut h, (500.0, 300.0), 1.5),
        ((750.0, 450.0), true, vec![]),
        "换 scale 也只画一帧"
    );
    assert_eq!(h.app.windows.view(WIN).unwrap().scale, 1.5);
}

/// 按着键时网格变小了，然后手势被打断（失焦）：补发的 Release 报在现在的网格里，不报出
/// 网格以外的格子。
#[test]
#[cfg(target_os = "macos")]
fn a_release_after_the_grid_shrank_stays_on_the_grid() {
    use crate::fake_core::Call;
    use kelp_core::MouseButton::Left;
    let clip = clipboard_with(|_| {});
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    fake.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Click;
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
            Call::Mouse(e) if e.kind == kelp_core::MouseEventKind::Release(Left) => Some(e.point),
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
    use kelp_core::{MouseButton::Left, MouseEventKind};
    let (mut h, left, _right) = split_window();
    left.modes.lock().unwrap().mouse = kelp_core::MouseTracking::Click;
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

/// 拖窗口边缘期间网格贴左上角（指针换算格子用同一个原点），松手重新居中并要一帧。拖动期间
/// 拖动开始和每次改尺寸都定一个 RESIZE_SYNC 之后的唤醒；到点还在拖就接着定，松手以后不再定。
/// 不是拖动的改尺寸照旧居中，也不定时。
#[test]
#[cfg(target_os = "macos")]
fn the_grid_hugs_the_top_left_while_the_window_edge_is_dragged() {
    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    let mut h = offscreen_at(app, (2000, 1200), 2.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let pad = (kelp_render::DEFAULT_PADDING * 2.0).round() as u32;
    let origin = |app: &Session| {
        let rect = app.active_layout(WIN).rect_of(tab.pane).unwrap();
        let corner = (
            (rect.x * 2.0).round() as u32 + pad,
            (rect.y * 2.0).round() as u32 + pad,
        );
        let at = app.pane_geom(WIN, tab.pane).unwrap().origin;
        assert_eq!(
            at,
            app.windows
                .view(WIN)
                .unwrap()
                .renderer
                .grid_origin_for(rect)
        );
        at == corner
    };
    let check = |app: &Session| app.windows.view(WIN).unwrap().live_resize_check;
    let wanted = |app: &Session| {
        let mut v = Vec::new();
        app.take_frames_wanted(&mut v);
        !v.is_empty()
    };
    assert!(!origin(&h.app), "this size leaves spare room, centered");

    h.app.set_live_resize(WIN, true);
    // 按住了还没动：也要回来看，不然一直不动就松手时 winit 读不到结束。
    let held = check(&h.app).expect("comes back before any resize");
    assert!(h.app.timers().is_some_and(|t| t <= held));
    h.app.resized(WIN, (2010, 1214));
    assert!(origin(&h.app), "top left while dragging");
    let at = check(&h.app).expect("comes back to see if the drag ended");
    assert!(h.app.timers().is_some_and(|t| t <= at));
    // 停在那里不动：到点还在拖，接着定时。
    h.app.tick(at);
    assert!(check(&h.app).is_some_and(|t| t > at));
    wanted(&h.app);

    h.app.set_live_resize(WIN, false);
    assert!(!origin(&h.app), "centered again");
    assert!(wanted(&h.app), "redraws at the new place");
    assert_eq!(check(&h.app), None);
    h.app.set_live_resize(WIN, false);
    assert!(!wanted(&h.app), "nothing changed");

    // 不是拖动的改尺寸（全屏、缩放按钮）：居中，不定时。
    h.app.resized(WIN, (2030, 1222));
    assert!(!origin(&h.app));
    assert_eq!(check(&h.app), None);
}

/// 拖分屏的分隔线、侧栏的分隔条期间 pane 的尺寸也在连续变：同样贴左上角，松手（或者被失焦
/// 打断）以后下一轮 tick 重新居中，要一帧。
#[test]
#[cfg(target_os = "macos")]
fn the_grid_hugs_the_top_left_while_a_divider_is_dragged() {
    use kelp_core::MouseButton::Left;
    // 第一个格子是不是贴着 pane 的左上角（加留白）。指针换算用的原点和渲染器的一致。
    let hugs = |app: &Session, pane: PaneId| {
        let rect = app.active_layout(WIN).rect_of(pane).unwrap();
        let pad = kelp_render::DEFAULT_PADDING.round() as u32;
        let corner = (rect.x.round() as u32 + pad, rect.y.round() as u32 + pad);
        let at = app.pane_geom(WIN, pane).unwrap().origin;
        assert_eq!(
            at,
            app.windows
                .view(WIN)
                .unwrap()
                .renderer
                .grid_origin_for(rect)
        );
        at == corner
    };
    let wanted = |app: &Session| {
        let mut v = Vec::new();
        app.take_frames_wanted(&mut v);
        !v.is_empty()
    };

    let (mut h, left, _right) = split_window();
    let divider = h.app.active_layout(WIN).dividers[0];
    let at = center(divider.rect);
    assert!(
        !hugs(&h.app, left.pane),
        "this size leaves spare room, centered"
    );
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app
        .pointer_moved(WIN, (f64::from(at.0 + 37.0), f64::from(at.1)));
    h.app.render(WIN);
    assert!(ws(&h.app).split_drag.is_some());
    assert!(hugs(&h.app, left.pane), "top left while the divider moves");
    h.app.mouse_button(WIN, Some(Left), false, None);
    wanted(&h.app);
    h.app.tick(Instant::now());
    assert!(h.app.windows.view(WIN).unwrap().center_grid);
    assert!(wanted(&h.app), "redraws centered");

    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let g = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).grip
    };
    let at = (f64::from(g.x + g.w / 2.0), f64::from(g.y + g.h / 2.0));
    h.app.pointer_moved(WIN, at);
    h.app.mouse_button(WIN, Some(Left), true, None);
    h.app.pointer_moved(WIN, (at.0 + 23.0, at.1));
    h.app.render(WIN);
    assert!(ws(&h.app).sidebar_drag.is_some());
    assert!(
        hugs(&h.app, tab.pane),
        "top left while the sidebar grip moves"
    );
    // 拖到一半失焦：拖动结束，同样回到居中。
    h.app.focus_changed(WIN, false);
    assert!(ws(&h.app).sidebar_drag.is_none());
    wanted(&h.app);
    h.app.tick(Instant::now());
    assert!(h.app.windows.view(WIN).unwrap().center_grid);
    assert!(wanted(&h.app), "redraws centered");
}

/// scale 2、tab 在左边的侧栏里：网格不从窗口左上角开始，物理像素和逻辑 pt 要换算对。
#[test]
#[cfg(target_os = "macos")]
fn split_hit_tests_at_scale_two_beside_a_sidebar() {
    use crate::fake_core::Call;
    use kelp_core::{MouseButton::Left, SelectOp};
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
    assert_eq!(origin, renderer.grid_origin_for(l));
    let pad = (kelp_render::DEFAULT_PADDING * 2.0).round();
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
    let (x0, y0) = renderer.grid_origin_for(l);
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

/// 侧栏开关点了就换位置：双击时第二下落在拖动区上，不能当成双击标题栏（发 TitlebarPress，
/// 平台层按 clickCount 2 缩放窗口）。展开、折叠两个方向都试；过了双击间隔再点那里，照常拖窗口。
/// 前端给了连击次数时只挡第二下：点完开关马上在那里单击（拖窗口）照常交给标题栏。
#[test]
#[cfg(target_os = "macos")]
fn double_clicking_the_sidebar_toggle_does_not_zoom_the_window() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let toggle = |app: &Session| {
        let w = app.windows.view(WIN).unwrap();
        let t = ws(app).tab_layout(w).toggle;
        assert!(t.w > 0.0, "the toggle is shown");
        (t.x + t.w / 2.0, t.y + t.h / 2.0)
    };
    let presses = |app: &mut Session| {
        let mut n = 0;
        drain(app, |effect| {
            if matches!(effect, Effect::Window(_, WindowEffect::TitlebarPress)) {
                n += 1;
            }
        });
        n
    };
    for collapsed in [true, false] {
        presses(&mut h.app);
        let at = toggle(&h.app);
        click_at(&mut h.app, at);
        assert_eq!(ws(&h.app).sidebar.collapsed, collapsed);
        // 开关挪走了，原地是拖动区：没有这条保护的话第二下会发 TitlebarPress
        let w = h.app.windows.view(WIN).unwrap();
        assert!(w.chrome.in_drag(at.0, at.1), "{at:?}");
        assert_eq!(
            h.app.tab_bar_hit(WIN, (f64::from(at.0), f64::from(at.1))),
            None
        );
        click_at(&mut h.app, at);
        assert_eq!(presses(&mut h.app), 0, "collapsed={collapsed}");
        assert_eq!(ws(&h.app).sidebar.collapsed, collapsed);
    }
    // 前端给连击次数：第二下（2）挡掉，单击（1）照常拖窗口。
    for (count, want) in [(2, 0), (1, 1)] {
        let at = toggle(&h.app);
        clicks_at(&mut h.app, at, Some(1));
        presses(&mut h.app);
        clicks_at(&mut h.app, at, Some(count));
        assert_eq!(presses(&mut h.app), want, "count={count}");
    }
    h.app.set_double_click_interval(Duration::ZERO);
    let at = toggle(&h.app);
    click_at(&mut h.app, at);
    presses(&mut h.app);
    click_at(&mut h.app, at);
    assert_eq!(presses(&mut h.app), 1);
}

/// 就地改名的效果：开始（编号、矩形、字号、字重、预填）和结束（编号、是否提交）。
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq)]
enum Edit {
    Begin(u64, Rect, f32, f32, String),
    End(u64, bool),
}

/// 派发到现在为止的效果，收下就地改名的那些。
#[cfg(target_os = "macos")]
fn edits(app: &mut Session) -> Vec<Edit> {
    let mut out = Vec::new();
    drain(app, |effect| match effect {
        Effect::Window(
            WIN,
            WindowEffect::BeginInlineEdit {
                id,
                rect,
                font_size,
                font_weight,
                text,
            },
        ) => out.push(Edit::Begin(id, rect, font_size, font_weight, text)),
        Effect::Window(WIN, WindowEffect::EndInlineEdit { id, keep }) => {
            out.push(Edit::End(id, keep))
        }
        _ => {}
    });
    out
}

/// 开始一次就地改名，返回编号。
#[cfg(target_os = "macos")]
fn begin(app: &mut Session, tab: TabId) -> u64 {
    app.begin_rename(tab);
    match edits(app).as_slice() {
        [Edit::Begin(id, ..)] => *id,
        other => panic!("expected one Begin, got {other:?}"),
    }
}

#[test]
fn visible_in_needs_every_edge_inside() {
    let area = Rect::new(10.0, 20.0, 100.0, 50.0);
    assert!(visible_in(area, Rect::new(10.0, 20.0, 100.0, 50.0)));
    assert!(visible_in(area, Rect::new(30.0, 30.0, 20.0, 10.0)));
    for r in [
        Rect::new(9.0, 30.0, 20.0, 10.0),
        Rect::new(91.0, 30.0, 20.0, 10.0),
        Rect::new(30.0, 19.0, 20.0, 10.0),
        Rect::new(30.0, 61.0, 20.0, 10.0),
    ] {
        assert!(!visible_in(area, r), "{r:?}");
    }
}

/// 后台 tab 的输入框用常规字重，和它画出来的标题一样；侧栏滚走、标题没有完整露出来的
/// tab 先滚到完整露出来再开始编辑；侧栏矮得放不下一行时不开始。
#[test]
#[cfg(target_os = "macos")]
fn renaming_a_background_or_scrolled_tab() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 300), 1.0);
    let tabs = (0..14)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect::<Vec<_>>();
    h.app.render(WIN);
    edits(&mut h.app);

    let back = tabs[tabs.len() - 2].tab;
    h.app.begin_rename(back);
    let id = match edits(&mut h.app).as_slice() {
        [Edit::Begin(id, _, _, weight, _)] => {
            assert_eq!(*weight, tabbar::title_font_weight(false));
            *id
        }
        other => panic!("{other:?}"),
    };
    h.app
        .main_message(MainMsg::InlineEditEnded { id, text: None });
    assert_eq!(ws(&h.app).renaming_tab(), None);

    let first = |app: &Session| {
        let w = app.windows.view(WIN).unwrap();
        let l = ws(app).tab_layout(w);
        (l.area, l.tabs[0].title_for(true))
    };
    let (area, title) = first(&h.app);
    assert!(!visible_in(area, title), "the first tab is scrolled away");
    h.app.begin_rename(tabs[0].tab);
    let (area, title) = first(&h.app);
    assert!(visible_in(area, title), "scrolled into view");
    match edits(&mut h.app).as_slice() {
        [Edit::Begin(_, rect, ..)] => assert_eq!(*rect, title),
        other => panic!("{other:?}"),
    }
    assert_eq!(ws(&h.app).renaming_tab(), Some(tabs[0].tab));

    // 侧栏矮得放不下一行：滚也露不全，不开始。
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 50), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    h.app.render(WIN);
    edits(&mut h.app);
    let (area, title) = first(&h.app);
    assert!(!visible_in(area, title), "{area:?} {title:?}");
    h.app.begin_rename(tab);
    assert_eq!(edits(&mut h.app), []);
    assert_eq!(ws(&h.app).renaming_tab(), None);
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

/// 双击 tab 标题：在标题上叠输入框，预填标题、字号和字重和画出来的一样（活动 tab 是
/// Medium）；编辑时这个 tab 的标题不画。提交的名字设到 tab 上，标题恢复画。
#[test]
#[cfg(target_os = "macos")]
fn double_clicking_a_tab_renames_it_in_place() {
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.main_message(MainMsg::CoreEvents(
        first.pane,
        vec![TermEvent::Title("vim".into())],
    ));
    h.app.render(WIN);
    let title = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).tabs[0].title_for(true)
    };
    let at = (title.x + 4.0, title.y + title.h / 2.0);
    edits(&mut h.app);
    click_at(&mut h.app, at);
    assert_eq!(ws(&h.app).tabs.active(), Some(first.tab));
    assert_eq!(edits(&mut h.app), []);
    click_at(&mut h.app, at);
    let id = match edits(&mut h.app).as_slice() {
        [Edit::Begin(id, rect, size, weight, text)] => {
            assert_eq!(*rect, title);
            assert_eq!((*size, *weight), (tabbar::TITLE_PT, 0.23));
            assert_eq!(text, "vim");
            *id
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(ws(&h.app).renaming_tab(), Some(first.tab));
    assert_eq!(h.app.tab_bar_model(ws(&h.app)).renaming, Some(0));

    h.app.main_message(MainMsg::InlineEditEnded {
        id,
        text: Some("work".into()),
    });
    let pane = h.app.panes.get(first.pane).unwrap();
    assert_eq!(pane.title, "work");
    assert_eq!(ws(&h.app).renaming_tab(), None);
    assert_eq!(h.app.tab_bar_model(ws(&h.app)).renaming, None);
}

/// 改名时 agent 的状态变了，状态图标出现又消失：输入框不挪，不提交。
#[test]
#[cfg(target_os = "macos")]
fn renaming_survives_a_status_change() {
    use kelp_agents::AgentState;
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let id = begin(&mut h.app, tab.tab);
    for state in [AgentState::Working, AgentState::Idle] {
        report(&mut h.app, tab.pane, state);
        h.app.tick(Instant::now());
        h.app.render(WIN);
        assert!(
            !edits(&mut h.app).iter().any(|e| matches!(e, Edit::End(..))),
            "rename ended"
        );
    }
    assert_eq!(ws(&h.app).renaming_tab(), Some(tab.tab));
    h.app
        .main_message(MainMsg::InlineEditEnded { id, text: None });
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

/// 端到端（真 kelp-vt、真 PTY）：Claude Code 风格的标题，先 `Claude Code`，过一会儿换成
/// 会话主题，主题那一条是单独的一块输出，之后不再有输出。tab 上显示的要是主题。标题字符串
/// 是照 Claude Code 的格式造的（✳ 前缀、主题、" | 用户名"），不是录制里的原样；"OSC 0 以
/// BEL 结尾、前后不在同步更新块里、之后没有输出"是看录制 claude-2.kelprec（2.1.304）时的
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
        r"printf '\033[?2026h\033]0;\342\227\220 Kelp tab title\007\r\nworking\033[?2026l'; sleep 0.2; ",
        r"printf '\033]0;\342\227\221 Kelp tab title\007'; sleep 0.2; ",
        r"printf 'done\r\n\033]0;\342\234\263 Kelp tab title\007'; exec sleep 30",
    );
    let tab = open_vt_tab(&mut h.app, script);
    let want = "Kelp tab title";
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
        let last = raw(&h.app).as_deref() == Some("\u{2733} Kelp tab title");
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

/// 开一个 tab 并切过去，内核是真的 kelp-vt，子进程是 `/bin/sh -c script`（不读用户的 rc、
/// 不写 shell 历史）。
#[cfg(unix)]
fn open_vt_tab(app: &mut Session, script: &str) -> TabId {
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
        kelp_render::theme::Theme::dark().palette(),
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
    let core = Box::new(kelp_vt::Terminal::new(config));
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

/// 标题出栈回到"程序没设过"（kelp-vt 推一个空标题，见 `title_pop_returns_to_never_set`）：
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
        app.mouse_button(WIN, Some(kelp_core::MouseButton::Left), pressed, None);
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

/// 原生 tab 栏（Native）的窗口：scale 1，1000×600，配置的 tab 位置是 `placement`。
#[cfg(target_os = "macos")]
fn native_window(placement: TabPlacement) -> Offscreen {
    let mut config = Config::default();
    config.window.tab_position = placement;
    config.window.sidebar_width = 300.0;
    let app = Session::new(
        Arc::new(NoWake),
        Box::new(FakeHost(Rc::default())),
        None,
        config::Loaded {
            config,
            problems: Vec::new(),
        },
        Paths::infer(),
        "0.0.0",
    );
    offscreen_with(app, (1000, 600), 1.0, ChromeMode::Native)
}

/// 发给原生 tab 栏的效果。
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq)]
enum NativeFx {
    Tabs(Vec<(TabId, String)>, Option<TabId>),
    Layout(TabLayout),
    Rename(TabId),
    Menu(Option<(f64, f64)>),
}

/// 像 kelp-ffi 那样先同步再派发，收下原生 tab 栏的效果。
#[cfg(target_os = "macos")]
fn native_fx(app: &mut Session) -> Vec<NativeFx> {
    app.sync_native_chrome();
    let mut out = Vec::new();
    drain(app, |effect| match effect {
        Effect::Window(WIN, WindowEffect::TabsChanged { tabs, active }) => out.push(
            NativeFx::Tabs(tabs.into_iter().map(|t| (t.id, t.title)).collect(), active),
        ),
        Effect::Window(WIN, WindowEffect::TabLayoutChanged(layout)) => {
            out.push(NativeFx::Layout(layout))
        }
        Effect::Window(WIN, WindowEffect::BeginTabRename(tab)) => out.push(NativeFx::Rename(tab)),
        Effect::Window(WIN, WindowEffect::PopupMenu { at, .. }) => out.push(NativeFx::Menu(at)),
        _ => {}
    });
    out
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

/// Native：建窗口时发一次布局和空的 tab 列表；之后变了才发，每次同步最多一次；Drawn 不发。
#[test]
#[cfg(target_os = "macos")]
fn native_tabs_are_sent_once_per_change() {
    let mut h = native_window(TabPlacement::Left);
    let layout = TabLayout {
        placement: TabPlacement::Left,
        collapsed: false,
        sidebar_glass: Config::default().window.sidebar_glass,
        width: 300.0,
    };
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Layout(layout), NativeFx::Tabs(Vec::new(), None)]
    );
    assert_eq!(native_fx(&mut h.app), [], "nothing changed");

    let a = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    let title = |app: &Session, tab| app.panes.focused(tab).unwrap().title.clone();
    let ta = title(&h.app, a);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(vec![(a, ta.clone())], Some(a))]
    );
    assert_eq!(native_fx(&mut h.app), []);

    h.app.tab_renamed(WIN, a, "build", &ta);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(vec![(a, "build".into())], Some(a))]
    );

    let b = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    ws_mut(&mut h.app).tabs.select_index(1);
    let tb = title(&h.app, b);
    native_fx(&mut h.app);
    h.app.tab_select(WIN, a);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(
            vec![(a, "build".into()), (b, tb.clone())],
            Some(a)
        )],
        "a select shows up in the same call"
    );
    h.app.tab_move(WIN, b, 99);
    assert_eq!(native_fx(&mut h.app), [], "already last");
    h.app.tab_move(WIN, b, 0);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(vec![(b, tb), (a, "build".into())], Some(a))]
    );

    // 快照之后关掉的 tab、别的窗口：什么都不做。
    let gone = TabId::from_raw(999);
    h.app.tab_select(WIN, gone);
    h.app.tab_move(WIN, gone, 0);
    h.app.tab_renamed(WIN, gone, "x", "");
    h.app.tab_close(WIN, gone);
    h.app.tab_context_menu_native(WIN, gone);
    h.app.tab_select(WindowId(99), b);
    assert_eq!(native_fx(&mut h.app), []);

    let mut drawn = offscreen(session(&clipboard(), Arc::new(NoWake)));
    open_fake_tab(&mut drawn.app, "exec sleep 30", None);
    assert_eq!(native_fx(&mut drawn.app), [], "drawn chrome sends nothing");
}

/// Native：agent 的状态变了也发，带上状态和 tooltip；没变不再发。
#[test]
#[cfg(target_os = "macos")]
fn native_tabs_follow_the_agent_status() {
    let mut h = native_window(TabPlacement::Top);
    let fake = open_fake_tab(&mut h.app, "exec sleep 30", None);
    native_fx(&mut h.app);
    let statuses = |app: &mut Session| {
        app.sync_native_chrome();
        let mut got = Vec::new();
        drain(app, |effect| {
            if let Effect::Window(WIN, WindowEffect::TabsChanged { tabs, .. }) = effect {
                got.push(
                    tabs.into_iter()
                        .map(|t| (t.status, t.tooltip))
                        .collect::<Vec<_>>(),
                );
            }
        });
        got
    };
    report(&mut h.app, fake.pane, kelp_agents::AgentState::Working);
    assert_eq!(
        statuses(&mut h.app),
        [vec![(Some(TabStatus::Working), Some("Working"))]]
    );
    assert_eq!(statuses(&mut h.app), Vec::<Vec<_>>::new());
    report(&mut h.app, fake.pane, kelp_agents::AgentState::Error(None));
    assert_eq!(
        statuses(&mut h.app),
        [vec![(Some(TabStatus::Error), Some("Error"))]]
    );
}

/// Native：原样提交、原来没起过名字时不算起名字；空的清掉起的名字。
#[test]
#[cfg(target_os = "macos")]
fn native_rename_follows_the_prefill_rule() {
    let mut h = native_window(TabPlacement::Top);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    let custom = |app: &Session| {
        app.panes
            .focused(a)
            .unwrap()
            .custom_title()
            .map(str::to_owned)
    };
    let prefill = h.app.panes.focused(a).unwrap().title.clone();
    h.app.tab_renamed(WIN, a, &prefill, &prefill);
    assert_eq!(
        custom(&h.app),
        None,
        "unchanged text keeps the program title"
    );
    h.app.tab_renamed(WIN, a, "logs", &prefill);
    assert_eq!(custom(&h.app).as_deref(), Some("logs"));
    h.app.tab_renamed(WIN, a, "  ", "logs");
    assert_eq!(custom(&h.app), None, "blank clears the name");
}

/// Native：菜单的 Rename Tab 让前端在 tab 上编辑，不叠输入框；tab 的右键菜单在前端记下的
/// 位置弹，选了照常执行。
#[test]
#[cfg(target_os = "macos")]
fn native_rename_and_tab_menu_go_through_the_front_end() {
    let mut h = native_window(TabPlacement::Top);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    native_fx(&mut h.app);
    h.app.begin_rename(a);
    assert_eq!(native_fx(&mut h.app), [NativeFx::Rename(a)]);
    assert!(h.app.windows.view(WIN).unwrap().renames.is_empty());

    h.app.tab_context_menu_native(WIN, b);
    assert_eq!(native_fx(&mut h.app), [NativeFx::Menu(None)]);
    assert!(matches!(h.app.context_target, Some((WIN, ContextTarget::Tab(t))) if t == b));
    h.app.tab_bar_context_menu_native(WIN);
    assert_eq!(native_fx(&mut h.app), [NativeFx::Menu(None)]);
    assert!(matches!(
        h.app.context_target,
        Some((WIN, ContextTarget::TabBar))
    ));
}

/// Native：侧栏的回报夹到范围里存进状态文件，不回声；夹过的下次同步时发回去。菜单的
/// Hide Sidebar 不做 Rust 这边的动画，发新布局。
#[test]
#[cfg(target_os = "macos")]
fn native_sidebar_reports_are_saved_without_an_echo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kelp/state.toml");
    let mut h = native_window(TabPlacement::Left);
    h.app.state_path = Some(path.clone());
    let layout = |width, collapsed| TabLayout {
        placement: TabPlacement::Left,
        collapsed,
        sidebar_glass: Config::default().window.sidebar_glass,
        width,
    };
    native_fx(&mut h.app);

    h.app.sidebar_changed(WIN, 250.0, false);
    assert_eq!(ws(&h.app).sidebar, SidebarState::new(250.0, false));
    assert_eq!(state_file::load(&path).sidebar_width, Some(250.0));
    assert_eq!(native_fx(&mut h.app), [], "no echo");

    h.app.sidebar_changed(WIN, 1000.0, false);
    assert_eq!(ws(&h.app).sidebar.width, chrome::MAX_SIDEBAR);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Layout(layout(chrome::MAX_SIDEBAR, false))]
    );

    h.app.perform(WIN, Action::ToggleSidebar);
    assert!(ws(&h.app).sidebar_anim.is_none(), "the front end animates");
    assert!(state_file::load(&path).sidebar_collapsed);
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Layout(layout(chrome::MAX_SIDEBAR, true))]
    );

    h.app.sidebar_changed(WindowId(99), 200.0, false);
    assert_eq!(ws(&h.app).sidebar.width, chrome::MAX_SIDEBAR);
}

// ---- 多窗口（macos-shell.md 第 4b 阶段第 9 节） ----

const WIN2: WindowId = WindowId(8);
const WIN3: WindowId = WindowId(9);

/// 菜单命令的 id。
fn command_id(action: Action) -> crate::spec::CommandId {
    (0..)
        .find(|&id| commands::action(id) == Some(action))
        .unwrap()
}

/// 派发到现在为止的效果，按 Debug 记下来。
fn effects(app: &mut Session) -> Vec<String> {
    let mut seen = Vec::new();
    drain(app, |effect| seen.push(format!("{effect:?}")));
    seen
}

/// New Window：seed 记下发命令的窗口焦点 pane 的工作目录，没有窗口时是 None（主目录）；
/// 前端开不了新窗口时什么也不发。
#[test]
#[cfg(unix)]
fn new_window_seeds_the_cwd_of_the_window_it_came_from() {
    let dir = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir.path()).unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let fake = open_fake_tab(&mut app, "exec sleep 30", Some(dir.clone()));
    wait_until("the shell is in the directory", || {
        app.panes.get(fake.pane).and_then(Pane::working_dir) == Some(dir.clone())
    });
    drain(&mut app, |_| {});

    app.perform(WIN, Action::NewWindow);
    assert_eq!(
        effects(&mut app),
        Vec::<String>::new(),
        "winit has one window"
    );
    assert!(app.window_seeds.is_empty());

    app.set_can_open_windows(true);
    app.perform(WIN, Action::NewWindow);
    app.main_message(MainMsg::Command(None, command_id(Action::NewWindow), false));
    assert_eq!(
        effects(&mut app),
        ["App(NewWindow(1))", "App(NewWindow(2))"]
    );
    assert_eq!(app.window_seeds[&1].0, Seed::Cwd(Some(dir)));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    assert_eq!(app.window_seeds[&2].0, Seed::Cwd(home));
}

/// 前端建好窗口、第一次定下网格时按 seed 开 tab，seed 用掉；seed 是 0 或者不认识时也开一个。
/// start 之前建的窗口（第一个）不在这里开。
#[test]
#[cfg(target_os = "macos")]
fn a_new_window_opens_a_tab_from_its_seed() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.set_titlebar(WIN, TitlebarMetrics::default());
    assert_eq!(h.tabs(WIN), [], "the first tab is start's");
    h.app.set_can_open_windows(true);
    h.app.started = true;
    h.app.request_window(Seed::Cwd(None));
    h.attach(WIN2, 1, ChromeMode::Drawn);
    assert!(h.app.window_seeds.is_empty(), "taken");
    assert_eq!(h.tabs(WIN2).len(), 1);
    h.attach(WIN3, 0, ChromeMode::Drawn);
    assert_eq!(h.tabs(WIN3).len(), 1);
    h.attach(WindowId(10), 99, ChromeMode::Drawn);
    assert_eq!(h.tabs(WindowId(10)).len(), 1);
    // 之后的 set_titlebar（尺寸、全屏）不再开。
    h.app.set_titlebar(WIN2, TitlebarMetrics::default());
    assert_eq!(h.tabs(WIN2).len(), 1);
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
    let attached =
        unsafe { app.attach_window(WIN2, target, (800, 500), 2.0, ChromeMode::Drawn, 1) };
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
    h.attach(WIN2, 1, ChromeMode::Native);
    assert_eq!(h.tabs(WIN2), [b.tab]);
    assert_eq!(h.tabs(WIN), [a.tab]);
    assert_eq!(h.app.panes.focused_id(b.tab), Some(b.pane));
    assert_eq!(h.app.panes.get(b.pane).unwrap().child_pid(), pid);

    // 挪之前 tab 关了：开一个新的。
    let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.tab_move_to_new_window(WIN, a.tab);
    h.app.close_tab(a.tab);
    h.attach(WIN3, 2, ChromeMode::Native);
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
    h.attach(WIN2, 1, ChromeMode::Native);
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

/// 新窗口出来之前 tab 被拖进了第三个窗口：新窗口不去抢，开一个新 tab；第三个窗口不动。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_seed_does_not_take_a_tab_that_moved_on() {
    let mut h = native_window(TabPlacement::Top);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    h.attach(WIN2, 0, ChromeMode::Native);
    let other = h.tabs(WIN2);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});

    h.app.tab_move_to_new_window(WIN, b.tab);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
    h.app.tab_move_to_window(WIN2, b.tab, 0);
    assert_eq!(h.tabs(WIN2)[0], b.tab);
    h.attach(WIN3, 1, ChromeMode::Native);
    let opened = h.tabs(WIN3);
    assert_eq!(opened.len(), 1);
    assert!(opened[0] != b.tab, "{opened:?}");
    assert_eq!(h.tabs(WIN2), [&[b.tab][..], &other].concat());
    assert_eq!(h.tabs(WIN), [a.tab]);
    // 登记之后离开过、新窗口出来时又回到了登记时的窗口：照样挪过去。只看新窗口出来那一刻
    // tab 在不在登记时的窗口里。
    h.app.tab_move_to_window(WIN, b.tab, 9);
    h.app.tab_move_to_new_window(WIN, b.tab);
    h.app.tab_move_to_window(WIN2, b.tab, 0);
    h.app.tab_move_to_window(WIN, b.tab, 9);
    assert_eq!(h.tabs(WIN), [a.tab, b.tab]);
    h.attach(WindowId(10), 2, ChromeMode::Native);
    assert_eq!(
        h.tabs(WindowId(10)),
        [b.tab],
        "it is back in the window it came from"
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
    h.attach_unlaid(WIN2, 1, ChromeMode::Native);
    h.app.close_requested(WIN2);
    h.app.set_titlebar(WIN2, TitlebarMetrics::default());
    assert!(h.tabs(WIN2).is_empty());
    assert_eq!(h.tabs(WIN), [a.tab, b.tab]);
}

/// kelp_tab_move_to_new_window 什么也不做的情况：Drawn、正在关的窗口、tab 不在这个窗口里、
/// 唯一的 tab、同一个 tab 已经有新窗口在等。等着的 seed 用掉、丢掉或者过期以后可以再拖。
#[test]
#[cfg(target_os = "macos")]
fn dragging_a_tab_out_is_refused_when_it_should_be() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.set_can_open_windows(true);
    h.app.started = true;
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let _b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.tab_move_to_new_window(WIN, a.tab);
    assert_eq!(effects(&mut h.app), Vec::<String>::new(), "drawn chrome");

    let mut h = native_window(TabPlacement::Top);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    h.attach(WIN2, 0, ChromeMode::Native);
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

/// kelp_tab_move_to_window：index 按挪之前的快照算（同一个窗口里落在自己前后那一格就是不动），
/// 超出时放到最后；同一个窗口里排序时活动 tab 不变，挪进别的窗口时成为那里的活动 tab；源窗口
/// 挪空了收到 Close，不问。
#[test]
#[cfg(target_os = "macos")]
fn dropping_a_tab_on_a_tab_strip() {
    let mut h = native_window(TabPlacement::Top);
    h.attach(WIN2, 0, ChromeMode::Native);
    let x = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None).tab;
    let [a, b, c] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    assert_eq!(ws(&h.app).tabs.active(), Some(c));
    for (index, expected) in [(0, [a, b, c]), (1, [a, b, c]), (2, [b, a, c])] {
        h.app.tab_move_to_window(WIN, a, 0);
        h.app.tab_move_to_window(WIN, a, index);
        assert_eq!(h.tabs(WIN), expected, "index {index}");
    }
    h.app.tab_move_to_window(WIN, a, 99);
    assert_eq!(h.tabs(WIN), [b, c, a]);
    assert_eq!(
        ws(&h.app).tabs.active(),
        Some(c),
        "reordering keeps the active tab"
    );

    h.app.tab_move_to_window(WIN2, c, 1);
    assert_eq!(h.tabs(WIN2), [x, c]);
    assert_eq!(h.app.windows.get(WIN2).unwrap().tabs.active(), Some(c));
    assert_eq!(h.tabs(WIN), [b, a]);
    h.app.tab_move_to_window(WIN2, b, 99);
    assert_eq!(h.tabs(WIN2), [x, c, b]);
    drain(&mut h.app, |_| {});
    h.app.tab_move_to_window(WIN2, a, 0);
    assert_eq!(h.tabs(WIN2), [a, x, c, b]);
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

/// kelp_tab_move_to_window 什么也不做的情况：Drawn、目标窗口正在关、tab 不认识。
#[test]
#[cfg(target_os = "macos")]
fn dropping_a_tab_is_refused_when_it_should_be() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let [a, b] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    h.app.tab_move_to_window(WIN, a, 2);
    assert_eq!(h.tabs(WIN), [a, b], "drawn chrome");

    let mut h = native_window(TabPlacement::Top);
    h.attach(WIN2, 0, ChromeMode::Native);
    let [a, b] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    h.app.tab_move_to_window(WIN, TabId::from_raw(999), 0);
    assert_eq!(h.tabs(WIN), [a, b]);
    h.app.close_window(WIN2);
    h.app.tab_move_to_window(WIN2, a, 0);
    assert_eq!(h.tabs(WIN), [a, b], "closing");
    assert!(h.tabs(WIN2).is_empty());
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
    h.attach(WIN2, 0, ChromeMode::Native);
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

/// 关窗口（红灯）只数这个窗口里在跑任务的 tab，确认挂在这个窗口上；取消了什么都不关，
/// 确认了关掉它的 tab、发 Close，别的窗口不动。
#[test]
#[cfg(target_os = "macos")]
fn closing_a_window_asks_about_its_own_tabs_only() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0, ChromeMode::Drawn);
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

/// 关掉一个窗口的最后一个 tab：还有别的窗口时只关这个窗口，不问；只剩它时退出。
#[test]
#[cfg(target_os = "macos")]
fn closing_the_last_tab_closes_only_its_window() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0, ChromeMode::Drawn);
    let first = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let second = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    drain(&mut h.app, |_| {});

    h.app.close_tab(second.tab);
    let seen = effects(&mut h.app);
    assert!(
        seen.contains(&format!("Window({WIN2:?}, Close)")),
        "{seen:?}"
    );
    assert!(
        !seen
            .iter()
            .any(|e| e.contains("Quit") || e.contains("ShowSheet"))
    );
    h.app.detach_window(WIN2);

    h.app.close_tab(first.tab);
    let seen = effects(&mut h.app);
    assert!(seen.contains(&"App(Quit)".to_owned()), "{seen:?}");
    assert!(!seen.iter().any(|e| e.contains("Close")), "{seen:?}");
}

/// 前端没经过 close_window 就释放了窗口（退出时逐个释放）：detach 关掉它剩下的 tab 和
/// pane，不发 Close 也不退出。
#[test]
#[cfg(target_os = "macos")]
fn detaching_a_window_closes_its_tabs() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0, ChromeMode::Drawn);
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

/// ⌘Q：数所有窗口的 tab，确认挂在 key window 上（不是发命令的窗口）；没有 key window 时
/// 挂在第一个窗口上。
#[test]
#[cfg(target_os = "macos")]
fn quitting_asks_on_the_key_window() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0, ChromeMode::Drawn);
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
    let expected = crate::closing::quit_prompt(2).unwrap();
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

/// 同一个窗口里 move_tab 的 index 是"插在哪一格"：往后挪时自己空出来的那格不算。
#[test]
#[cfg(target_os = "macos")]
fn moving_a_tab_within_its_window_inserts_before_the_slot() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let [a, b, c] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    h.app.move_tab(a, WIN, 2);
    assert_eq!(h.tabs(WIN), [b, a, c]);
    h.app.move_tab(c, WIN, 0);
    assert_eq!(h.tabs(WIN), [c, b, a]);
    h.app.move_tab(c, WIN, 3);
    assert_eq!(h.tabs(WIN), [b, a, c]);
}

/// 跨窗口 move_tab：pane 和进程不变，在目标窗口成为活动 tab；源窗口里跟它有关的状态清掉，
/// 两个窗口都发 TABS_CHANGED；源窗口空了就关掉，不问。
#[test]
#[cfg(target_os = "macos")]
fn moving_a_tab_to_another_window() {
    let mut h = native_window(TabPlacement::Top);
    h.attach(WIN2, 0, ChromeMode::Native);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let c = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    let pid = h.app.panes.get(b.pane).unwrap().child_pid();
    h.app.sync_native_chrome();
    drain(&mut h.app, |_| {});
    ws_mut(&mut h.app).pressed_close = Some(b.tab);
    h.app.context_target = Some((WIN, ContextTarget::Tab(b.tab)));

    h.app.move_tab(b.tab, WIN2, 0);
    assert_eq!(h.tabs(WIN2), [b.tab, c.tab]);
    assert_eq!(h.app.windows.get(WIN2).unwrap().tabs.active(), Some(b.tab));
    assert_eq!(h.tabs(WIN), [a.tab]);
    assert_eq!(ws(&h.app).tabs.active(), Some(a.tab));
    assert_eq!(h.app.panes.focused_id(b.tab), Some(b.pane));
    assert_eq!(h.app.panes.get(b.pane).unwrap().child_pid(), pid);
    assert_eq!(ws(&h.app).pressed_close, None);
    assert!(h.app.context_target.is_none());
    h.app.sync_native_chrome();
    let mut changed = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(win, WindowEffect::TabsChanged { .. }) = effect {
            changed.push(win);
        }
    });
    changed.sort_by_key(|w| w.0);
    assert_eq!(changed, [WIN, WIN2]);

    h.app.move_tab(a.tab, WIN2, 9);
    assert_eq!(h.tabs(WIN2), [b.tab, c.tab, a.tab]);
    let seen = effects(&mut h.app);
    assert!(
        seen.contains(&format!("Window({WIN:?}, Close)")),
        "{seen:?}"
    );
    assert!(
        !seen
            .iter()
            .any(|e| e.contains("ShowSheet") || e.contains("Quit"))
    );
    assert!(h.app.panes.get(a.pane).is_some(), "nothing closed");
}

// ---- 第 1 步变异核对漏掉的四处（macos-shell.md 第 4b 阶段第 1 节） ----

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

// ---- 第 2 步复查（afb）的后续 ----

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
            Action::OpenSettings => assert_eq!(seen, ["App(OpenSettingsWindow)"]),
            Action::IncreaseFontSize => assert!(app.font_size > 13.0),
            Action::DecreaseFontSize => assert!(app.font_size < 13.0),
            Action::ResetFontSize => {
                app.font_size = 15.0;
                app.perform(WIN, action);
                assert_eq!(app.font_size, 13.0);
            }
            Action::ReloadConfiguration => assert_eq!(app.config.font.size, 20.0),
            other => panic!("add a check for {other:?}"),
        }
    }
}

/// 派发到现在为止的效果，收下各窗口弹出的提示（窗口、id、标题）。
#[cfg(target_os = "macos")]
fn notices_anywhere(app: &mut Session) -> Vec<(WindowId, u64, String)> {
    let mut notices = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(win, WindowEffect::ShowSheet { id, sheet }) = effect
            && let crate::dialog::SheetSpec::Notice(notice) = sheet
        {
            notices.push((win, id, notice.title));
        }
    });
    notices
}

/// 没有窗口时出的提示（这里是 Reload 读到坏的配置）先存着，下一个窗口第一次定下网格时
/// 挂上去。
#[test]
#[cfg(target_os = "macos")]
fn a_notice_without_a_window_waits_for_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, "[font\n").unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.set_config_path(config);
    app.main_message(MainMsg::Command(
        None,
        command_id(Action::ReloadConfiguration),
        false,
    ));
    assert_eq!(app.held_notices.len(), 1);
    let mut h = offscreen(app);
    assert_eq!(
        notices_anywhere(&mut h.app),
        [],
        "not shown before the window is"
    );
    h.app.set_titlebar(WIN, TitlebarMetrics::default());
    let shown = notices_anywhere(&mut h.app);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].0, WIN);
    assert!(h.app.held_notices.is_empty());
}

/// 处理主线程队列、收下提示，直到收到一条或者过了 `max`。
#[cfg(target_os = "macos")]
fn notices_within(app: &mut Session, max: Duration) -> Vec<(WindowId, u64, String)> {
    let deadline = Instant::now() + max;
    loop {
        app.process_main_queue();
        let shown = notices_anywhere(app);
        if !shown.is_empty() || Instant::now() >= deadline {
            return shown;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 启动时的配置问题只在第一个窗口上提示一次，之后开的窗口不再提示。装不上的字体每个窗口
/// 都装不上，最容易重复提示，所以配置里写一个不存在的字体（字体提示在线程里算，要等）。
#[test]
#[cfg(target_os = "macos")]
fn startup_problems_are_shown_once() {
    let mut config = Config::default();
    config.font.family = "Kelp No Such Font".into();
    let app = Session::new(
        Arc::new(NoWake),
        Box::new(FakeHost(Rc::default())),
        None,
        config::Loaded {
            config,
            problems: vec!["line 3: unknown key `colour`".into()],
        },
        Paths::infer(),
        "0.0.0",
    );
    let mut h = offscreen(app);
    let started = Instant::now();
    h.app.set_titlebar(WIN, TitlebarMetrics::default());
    let first = notices_within(&mut h.app, Duration::from_secs(5));
    let took = started.elapsed();
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0].0, WIN);
    // 关掉它：不然重复的提示会排在它后面，不弹出来。
    h.app.main_message(MainMsg::DialogResult {
        id: first[0].1,
        answer: Answer::Confirm,
    });
    h.attach(WIN2, 0, ChromeMode::Drawn);
    let again = notices_within(&mut h.app, (took * 3).max(Duration::from_secs(1)));
    assert_eq!(again, []);
}

/// 系统发起的退出正问着（挂在窗口 A 上，在跑的任务在窗口 B），A 被关掉：退出确认不按
/// 取消回答（那样会拒绝注销、关机），改到 B 上重新问。
#[test]
#[cfg(target_os = "macos")]
fn closing_a_window_moves_the_quit_prompt_elsewhere() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0, ChromeMode::Drawn);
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
    assert_eq!((asked[0].0, asked[0].2.as_str()), (WIN2, "Quit Kelp?"));
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].1,
        answer: Answer::Confirm,
    });
    assert_eq!(effects(&mut h.app), ["App(ReplyTerminate(true))"]);
}

/// 系统发起的退出正问着，最后一个窗口被关掉：这次关窗本来就是退出，答复退出。
#[test]
#[cfg(target_os = "macos")]
fn closing_the_last_window_under_a_quit_prompt_lets_the_system_quit() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let busy = open_fake_tab(&mut h.app, "set -m; sleep 30; true", None);
    wait_until("sleep holds the foreground", || {
        h.app.panes.get(busy.pane).is_some_and(Pane::is_running)
    });
    drain(&mut h.app, |_| {});
    h.app.main_message(MainMsg::TerminateRequested);
    assert_eq!(confirms(&mut h.app).len(), 1);
    h.app.close_window(WIN);
    let seen: Vec<_> = effects(&mut h.app)
        .into_iter()
        .filter(|e| e.starts_with("App("))
        .collect();
    assert_eq!(seen, ["App(ReplyTerminate(true))"]);
}

// ---- 4a-6：把 pane 拆成 tab ----

/// WIN 里两个 tab：A 有 a、b 两个 pane（焦点在 b），后面是 C（一个 pane）。A 是活动 tab。
#[cfg(target_os = "macos")]
fn split_tab_then_another(h: &mut Offscreen) -> (FakeTab, FakeTab, FakeTab) {
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = split_fake(&mut h.app, a.tab, "exec sleep 30");
    let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.switch_tab(WIN, |tabs| {
        tabs.select_index(0);
    });
    (a, b, c)
}

#[cfg(target_os = "macos")]
fn move_pane_enabled(app: &Session, win: WindowId) -> bool {
    let id = command_id(Action::MovePaneToNewTab);
    commands::menu_item_enabled(id, &app.command_state(Some(win)), false)
}

/// Move Pane to New Tab：焦点 pane 拆出来，插在当前 tab 后面，成为活动 tab；PTY 不重启。
/// 原来的 tab 焦点交给剩下的 pane。只剩一个 pane 的 tab 上菜单项变灰，执行了也不动。
#[test]
#[cfg(target_os = "macos")]
fn the_focused_pane_moves_into_a_tab_after_the_current_one() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let (a, b, c) = split_tab_then_another(&mut h);
    let pid = h.app.panes.get(b.pane).unwrap().child_pid();
    assert!(move_pane_enabled(&h.app, WIN));
    h.app.perform(WIN, Action::MovePaneToNewTab);
    let tabs = h.tabs(WIN);
    assert_eq!(tabs.len(), 3);
    assert_eq!((tabs[0], tabs[2]), (a.tab, c.tab));
    let new = tabs[1];
    assert_eq!(h.app.active_tab(WIN), Some(new));
    assert_eq!(h.app.panes.tab_of(b.pane), Some(new));
    assert_eq!(h.app.panes.focused_id(new), Some(b.pane));
    assert_eq!(h.app.panes.tree(a.tab).unwrap().panes(), [a.pane]);
    assert_eq!(h.app.panes.focused_id(a.tab), Some(a.pane));
    assert_eq!(h.app.panes.get(b.pane).unwrap().child_pid(), pid);

    assert!(!move_pane_enabled(&h.app, WIN));
    h.app.perform(WIN, Action::MovePaneToNewTab);
    assert_eq!(h.tabs(WIN), tabs);
}

/// index 是插到哪一格：插在第 index 个 tab 前面，超出时放到最后。
#[test]
#[cfg(target_os = "macos")]
fn a_split_pane_lands_in_the_given_slot() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let (a, b, c) = split_tab_then_another(&mut h);
    h.app.move_pane_to_tab(WIN, b.pane, 0);
    let first = h.app.panes.tab_of(b.pane).unwrap();
    assert_eq!(h.tabs(WIN), [first, a.tab, c.tab]);
    assert_eq!(h.app.active_tab(WIN), Some(first));

    let d = split_fake(&mut h.app, a.tab, "exec sleep 30");
    h.app.move_pane_to_tab(WIN, d.pane, 99);
    let last = h.app.panes.tab_of(d.pane).unwrap();
    assert_eq!(h.tabs(WIN), [first, a.tab, c.tab, last]);
    assert_eq!(h.app.active_tab(WIN), Some(last));
}

/// 唯一的 pane 挪的是整个 tab，index 也按挪之前的列表算：落在它自己前面或后面那一格就是
/// 不动（kelp.h 的 kelp_pane_move_to_tab，Swift 照落点直接传）。
#[test]
#[cfg(target_os = "macos")]
fn a_lone_pane_moves_its_whole_tab() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
    for index in [0, 1] {
        h.app.move_pane_to_tab(WIN, a.pane, index);
        assert_eq!(h.tabs(WIN), [a.tab, b.tab, c.tab], "slot {index}");
    }
    h.app.move_pane_to_tab(WIN, a.pane, 2);
    assert_eq!(h.tabs(WIN), [b.tab, a.tab, c.tab]);
    h.app.move_pane_to_tab(WIN, a.pane, 99);
    assert_eq!(h.tabs(WIN), [b.tab, c.tab, a.tab]);
    assert_eq!(
        h.app.panes.tab_of(a.pane),
        Some(a.tab),
        "the tab itself moved"
    );
}

/// 同一个窗口里拆出焦点 pane：原来的 tab 马上退到后面，接过焦点的 pane 不报获得焦点再
/// 报失去焦点；拆出来的 pane 报获得焦点。拆的不是焦点 pane 时，原来的焦点 pane 照切 tab
/// 报失去焦点。
#[test]
#[cfg(target_os = "macos")]
fn moving_a_pane_out_reports_focus_once() {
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
    let (a, b, _) = split_tab_then_another(&mut h);
    h.app.focus_changed(WIN, true);
    drain(&mut h.app, |_| {});
    let _ = (focus(&a), focus(&b));
    h.app.move_pane_to_tab(WIN, b.pane, 1);
    assert_eq!(focus(&a), Vec::<bool>::new());
    assert_eq!(focus(&b), [true]);

    // 回到 A 再分一个 pane d（焦点在 d），拆 a：a 不是焦点 pane，d 照切 tab 报失去焦点。
    h.app.switch_tab(WIN, |tabs| {
        tabs.select_index(0);
    });
    let d = split_fake(&mut h.app, a.tab, "exec sleep 30");
    let _ = (focus(&a), focus(&d));
    h.app.move_pane_to_tab(WIN, a.pane, 1);
    assert_eq!(focus(&d), [false]);
    assert_eq!(focus(&a), [true]);
}

/// pane 可以在别的窗口里：拆出来放进目标窗口，原来的窗口留下剩下的 pane。原来的窗口被
/// 挪空时关掉它（CLOSE_WINDOW），目标窗口还在，不会是退出。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_moves_to_another_window() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0, ChromeMode::Native);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = split_fake(&mut h.app, a.tab, "exec sleep 30");
    drain(&mut h.app, |_| {});
    h.app.move_pane_to_tab(WIN2, b.pane, 0);
    let moved = h.app.panes.tab_of(b.pane).unwrap();
    assert_eq!(h.tabs(WIN2), [moved]);
    assert_eq!(h.app.active_tab(WIN2), Some(moved));
    assert_eq!(h.tabs(WIN), [a.tab]);
    assert_eq!(h.app.panes.tree(a.tab).unwrap().panes(), [a.pane]);
    let seen = effects(&mut h.app);
    assert!(
        !seen
            .iter()
            .any(|e| e.contains("Close") || e.contains("Quit")),
        "{seen:?}"
    );

    h.app.move_pane_to_tab(WIN2, a.pane, 99);
    assert_eq!(h.tabs(WIN2), [moved, a.tab]);
    let seen = effects(&mut h.app);
    assert!(
        seen.contains(&format!("Window({WIN:?}, Close)")),
        "{seen:?}"
    );
    assert!(!seen.iter().any(|e| e.contains("Quit")), "{seen:?}");
}

/// 每个窗口有自己的 GPU device：tab、pane 挪到别的窗口以后，它们的 view 要在新窗口里重建，
/// 不然画新窗口时 wgpu 报 "Cannot get BufferId…" panic（复查员 ac7 发现）。两个窗口一样大，
/// 行列数不变，不会因为 resize 碰巧重建。
#[test]
#[cfg(target_os = "macos")]
fn panes_moved_to_another_window_draw_there() {
    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    // 和 attach 接的 WIN2 一样大
    let mut h = offscreen_with(app, (800, 500), 2.0, ChromeMode::Native);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    h.attach(WIN2, 0, ChromeMode::Native);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let c = split_fake(&mut h.app, b.tab, "exec sleep 30");
    let draw_both = |h: &mut Offscreen| {
        drain(&mut h.app, |_| {});
        h.app.frame(WIN);
        h.app.frame(WIN2);
    };
    draw_both(&mut h);

    // 整个 tab（两个 pane）挪过去
    h.app.tab_move_to_window(WIN2, b.tab, 0);
    assert_eq!(h.app.windows.of_tab(b.tab), Some(WIN2));
    draw_both(&mut h);

    // 一个 pane 挪回来，成为新 tab
    h.app.pane_move_to_tab(WIN, c.pane, 99);
    let back = h.app.panes.tab_of(c.pane).unwrap();
    assert_eq!(h.app.windows.of_tab(back), Some(WIN));
    assert_eq!(h.app.windows.of_tab(a.tab), Some(WIN));
    draw_both(&mut h);
}

/// 终端区的右键菜单：tab 有两个以上 pane 时 Move Pane to New Tab 可用，选了拆焦点 pane。
#[test]
#[cfg(target_os = "macos")]
fn the_grid_menu_moves_the_pane() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let (a, b, c) = split_tab_then_another(&mut h);
    drain(&mut h.app, |_| {});
    assert!(h.app.grid_context_menu(WIN, (200.0, 200.0), false));
    let mut facts = None;
    drain(&mut h.app, |effect| {
        if let Effect::Window(_, WindowEffect::PopupMenu { facts: f, .. }) = effect {
            facts = Some(f);
        }
    });
    assert!(facts.unwrap().splits);
    h.app
        .context_command(context_menu::id(Item::MovePaneToNewTab));
    let new = h.app.panes.tab_of(b.pane).unwrap();
    assert_eq!(h.tabs(WIN), [a.tab, new, c.tab]);

    assert!(h.app.grid_context_menu(WIN, (200.0, 200.0), false));
    let mut facts = None;
    drain(&mut h.app, |effect| {
        if let Effect::Window(_, WindowEffect::PopupMenu { facts: f, .. }) = effect {
            facts = Some(f);
        }
    });
    assert!(!facts.unwrap().splits);
}

// ---- 4a-6：pane 的抓手 ----

/// 原生 tab 栏的窗口，一个 tab 上下分成 a（上）、b（下），焦点在 b。返回两个 pane 的矩形
/// （逻辑 pt）。
#[cfg(target_os = "macos")]
fn stacked_panes(mode: ChromeMode) -> (Offscreen, FakeTab, FakeTab, Rect, Rect) {
    let clip = clipboard();
    let mut h = offscreen_with(session(&clip, Arc::new(NoWake)), (800, 500), 2.0, mode);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = split_fake_to(&mut h.app, a.tab, "exec sleep 30", SplitDir::Down);
    let layout = h.app.active_layout(WIN);
    let (ra, rb) = (
        layout.rect_of(a.pane).unwrap(),
        layout.rect_of(b.pane).unwrap(),
    );
    drain(&mut h.app, |_| {});
    (h, a, b, ra, rb)
}

/// 逻辑 pt 换成这个窗口（scale 2）的物理像素。
fn px(x: f32, y: f32) -> (f64, f64) {
    (f64::from(x) * 2.0, f64::from(y) * 2.0)
}

#[cfg(target_os = "macos")]
fn shapes(app: &mut Session) -> Vec<CursorShape> {
    let mut out = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(_, WindowEffect::SetCursor(shape)) = effect {
            out.push(shape);
        }
    });
    out
}

/// 指针靠近 pane 顶边时显示抓手，到命中区里换成张开的手；离开 view 时收起。
#[test]
#[cfg(target_os = "macos")]
fn the_handle_shows_near_the_top_edge() {
    let (mut h, a, b, _, rb) = stacked_panes(ChromeMode::Native);
    let mid = rb.x + rb.w / 2.0;
    h.app.pointer_moved(WIN, px(mid, rb.y + 20.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, false)));
    assert_eq!(shapes(&mut h.app), Vec::<CursorShape>::new());
    h.app.pointer_moved(WIN, px(mid, rb.y + 2.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, true)));
    assert_eq!(shapes(&mut h.app), [CursorShape::OpenHand]);
    h.app.pointer_moved(WIN, px(mid, rb.y + 40.0));
    assert_eq!(ws_mut(&mut h.app).handle, None);
    h.app.pointer_moved(WIN, px(mid, 5.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((a.pane, true)));
    h.app.pointer_left(WIN);
    assert_eq!(ws_mut(&mut h.app).handle, None);
}

/// 只有一个 pane、放大时（只看得到一个）、Drawn 时都没有抓手。
#[test]
#[cfg(target_os = "macos")]
fn no_handle_without_a_second_visible_pane() {
    // 放大后那个 pane 铺满 view：指针在它的顶边上（没放大时那里是上面 pane 的抓手）。
    let (mut h, a, b, ra, _) = stacked_panes(ChromeMode::Native);
    let at = px(ra.x + ra.w / 2.0, ra.y + 2.0);
    h.app.pointer_moved(WIN, at);
    assert_eq!(ws_mut(&mut h.app).handle, Some((a.pane, true)));
    h.app.perform(WIN, Action::ZoomPane);
    let zoomed = h.app.active_layout(WIN).rect_of(b.pane).unwrap();
    assert_eq!((zoomed.x, zoomed.y, zoomed.w), (ra.x, ra.y, ra.w));
    h.app.pointer_moved(WIN, at);
    assert_eq!(ws_mut(&mut h.app).handle, None);

    let (mut h, _, _, _, rb) = stacked_panes(ChromeMode::Drawn);
    h.app.pointer_moved(WIN, px(rb.x + rb.w / 2.0, rb.y + 2.0));
    assert_eq!(ws_mut(&mut h.app).handle, None);
}

/// 在抓手上按下：发 BEGIN_PANE_DRAG（pane、整个 pane 的矩形、标题），不开始选区、不切焦点、
/// 不拖分隔线。命中区往上伸进分隔线的那一段也归抓手；40 pt 以外照常拖分隔线。
#[test]
#[cfg(target_os = "macos")]
fn pressing_the_handle_starts_a_pane_drag() {
    let (mut h, a, b, ra, rb) = stacked_panes(ChromeMode::Native);
    let mid = rb.x + rb.w / 2.0;
    // 焦点在 b；按 a 的抓手，焦点不动。
    h.app.pointer_moved(WIN, px(mid, ra.y + 1.0));
    drain(&mut h.app, |_| {});
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, Some(1));
    let mut drags = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(WIN, WindowEffect::BeginPaneDrag { pane, rect, title }) = effect {
            drags.push((pane, rect, title));
        }
    });
    assert_eq!(drags.len(), 1);
    assert_eq!((drags[0].0, drags[0].1), (a.pane, ra));
    assert_eq!(
        drags[0].2,
        crate::tabbar::display_title(&h.app.panes.get(a.pane).unwrap().title)
    );
    assert_eq!(h.app.panes.focused_id(a.tab), Some(b.pane));
    assert!(ws_mut(&mut h.app).mouse.idle(), "no selection started");

    // b 的顶边往上 2 pt 在分隔线上，中间 40 pt 归抓手。
    h.app.pointer_moved(WIN, px(mid, rb.y - 2.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, true)));
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, Some(1));
    assert!(ws_mut(&mut h.app).split_drag.is_none());
    let seen = effects(&mut h.app);
    assert!(seen.iter().any(|e| e.contains("BeginPaneDrag")), "{seen:?}");

    // 40 pt 以外：抓手还显示着，但按下去拖的是分隔线。
    h.app.pointer_moved(WIN, px(rb.x + 10.0, rb.y - 2.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, false)));
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, Some(1));
    assert!(ws_mut(&mut h.app).split_drag.is_some());
}

/// kelp_pane_move_to_tab 只在原生 tab 栏的窗口上算数（拖放只在那里有），Drawn 时什么也不
/// 做；菜单命令两种都能用。
#[test]
#[cfg(target_os = "macos")]
fn dropping_a_pane_needs_native_tabs() {
    let (mut h, a, b, _, _) = stacked_panes(ChromeMode::Drawn);
    h.app.pane_move_to_tab(WIN, b.pane, 0);
    assert_eq!(h.tabs(WIN), [a.tab]);
    h.app.perform(WIN, Action::MovePaneToNewTab);
    assert_eq!(h.tabs(WIN).len(), 2);

    let (mut h, a, b, _, _) = stacked_panes(ChromeMode::Native);
    h.app.pane_move_to_tab(WIN, b.pane, 0);
    let moved = h.app.panes.tab_of(b.pane).unwrap();
    assert_eq!(h.tabs(WIN), [moved, a.tab]);
}

/// Ctrl+点击抓手是右键，不开始拖；按抓手会打断网格上的连击计数（下一下不算双击）。
#[test]
#[cfg(target_os = "macos")]
fn the_handle_takes_plain_left_presses_only() {
    let (mut h, _, b, _, rb) = stacked_panes(ChromeMode::Native);
    let mid = rb.x + rb.w / 2.0;
    h.app.pointer_moved(WIN, px(mid, rb.y + 40.0));
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
    assert!(format!("{:?}", ws_mut(&mut h.app).clicks).contains("Some"));
    h.app.pointer_moved(WIN, px(mid, rb.y + 2.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, true)));
    drain(&mut h.app, |_| {});
    h.app.set_modifiers(kelp_core::Modifiers::CTRL);
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
    let seen = effects(&mut h.app);
    assert!(
        !seen.iter().any(|e| e.contains("BeginPaneDrag")),
        "{seen:?}"
    );
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, None);
    h.app.set_modifiers(kelp_core::Modifiers::empty());
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, None);
    let seen = effects(&mut h.app);
    assert!(seen.iter().any(|e| e.contains("BeginPaneDrag")), "{seen:?}");
    assert!(format!("{:?}", ws_mut(&mut h.app).clicks).contains("None"));
}

/// 拆出来的 pane 不带走 tab 起的名字，留下的 pane 还叫原来的名字；整个 tab 挪过去时名字
/// 留着。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_moved_out_drops_the_tab_name() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let (a, b, c) = split_tab_then_another(&mut h);
    h.app.rename_tab(a.tab, Some("work"));
    h.app.rename_tab(c.tab, Some("logs"));
    h.app.perform(WIN, Action::MovePaneToNewTab);
    let title = |h: &Offscreen, pane| {
        h.app
            .panes
            .get(pane)
            .unwrap()
            .custom_title()
            .map(str::to_owned)
    };
    assert_eq!(title(&h, b.pane), None);
    assert_eq!(title(&h, a.pane).as_deref(), Some("work"));

    h.app.move_pane_to_tab(WIN, c.pane, 0);
    assert_eq!(h.app.panes.tab_of(c.pane), Some(c.tab));
    assert_eq!(title(&h, c.pane).as_deref(), Some("logs"));
}

/// 指针停在 b 的抓手上不动，放大 b：抓手不再画也按不到（afb 实测的情况），指针形状也换回来。
#[test]
#[cfg(target_os = "macos")]
fn zooming_under_a_still_pointer_drops_the_handle() {
    let (mut h, _, b, _, rb) = stacked_panes(ChromeMode::Native);
    h.app.pointer_moved(WIN, px(rb.x + rb.w / 2.0, rb.y + 2.0));
    assert_eq!(ws_mut(&mut h.app).handle, Some((b.pane, true)));
    drain(&mut h.app, |_| {});
    h.app.perform(WIN, Action::ZoomPane);
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), true, Some(1));
    let seen = effects(&mut h.app);
    assert!(
        !seen.iter().any(|e| e.contains("BeginPaneDrag")),
        "{seen:?}"
    );
    h.app
        .mouse_button(WIN, Some(kelp_core::MouseButton::Left), false, Some(1));
    drain(&mut h.app, |_| {});
    h.app.render(WIN);
    assert_eq!(ws_mut(&mut h.app).handle, None);
    assert_eq!(shapes(&mut h.app), [CursorShape::Default]);
}

/// 窗口发了 CLOSE_WINDOW、前端还没释放时不再接窗口的命令：快捷键、菜单、tab 栏的 +、拖进来
/// 的 pane 都丢掉，菜单按没有窗口算。和窗口无关的命令照常执行。
#[test]
#[cfg(target_os = "macos")]
fn a_closing_window_takes_only_app_commands() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.attach(WIN2, 0, ChromeMode::Native);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = split_fake(&mut h.app, a.tab, "exec sleep 30");
    let new_tab = command_id(Action::NewTab);
    let enabled = |app: &Session, win| {
        commands::menu_item_enabled(new_tab, &app.command_state(Some(win)), false)
    };
    assert!(enabled(&h.app, WIN2));
    h.app.close_window(WIN2);
    assert!(!enabled(&h.app, WIN2));
    h.app.perform(WIN2, Action::NewTab);
    h.app
        .main_message(MainMsg::Command(Some(WIN2), new_tab, false));
    h.app.tab_new(WIN2);
    h.app.pane_move_to_tab(WIN2, b.pane, 0);
    assert!(h.tabs(WIN2).is_empty());
    assert_eq!(h.app.panes.tab_of(b.pane), Some(a.tab));
    h.app.set_can_open_windows(true);
    drain(&mut h.app, |_| {});
    h.app.perform(WIN2, Action::NewWindow);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
    let size = h.app.font_size;
    h.app.perform(WIN2, Action::IncreaseFontSize);
    assert!(h.app.font_size > size);
    // 窗口的命令不用 tab 也能起作用的：侧栏开关（tab 在侧边时；状态文件写到临时目录）。
    let dir = tempfile::tempdir().unwrap();
    h.app.state_path = Some(dir.path().join("state.toml"));
    h.app.config.window.tab_position = TabPlacement::Left;
    let collapsed = |app: &Session, win| app.windows.get(win).unwrap().sidebar.collapsed;
    let (win, win2) = (collapsed(&h.app, WIN), collapsed(&h.app, WIN2));
    h.app.perform(WIN2, Action::ToggleSidebar);
    assert_eq!(collapsed(&h.app, WIN2), win2);
    h.app.perform(WIN, Action::ToggleSidebar);
    assert_eq!(collapsed(&h.app, WIN), !win);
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
    h.attach(WIN2, 0, ChromeMode::Native);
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
    use kelp_core::MouseButton::Left;
    let (mut h, left, right) = split_window();
    h.attach(WIN2, 0, ChromeMode::Native);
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
    h.attach(WIN2, 0, ChromeMode::Native);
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
