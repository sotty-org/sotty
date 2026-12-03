use super::events::take_frames;
use super::*;
use crate::drop_zone::Zone;
use crate::group_drag::Drop;
use crate::groups::{self, Group, GroupKey};

fn group(key: GroupKey, tabs: &[TabId]) -> Group {
    Group {
        key,
        tabs: tabs.to_vec(),
    }
}

/// tab 在侧栏、按状态分组时，三组按固定的顺序排，组内按 tab 列表的顺序。不分组、tab 在上方时
/// 没有组。
#[test]
#[cfg(unix)]
fn tabs_group_by_their_status() {
    use sotty_agents::{AgentState, BlockedReason};
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let idle = open_fake_tab(&mut app, "exec sleep 30", None);
    let busy = open_fake_tab(&mut app, "exec sleep 30", None);
    let asking = open_fake_tab(&mut app, "exec sleep 30", None);
    assert_eq!(app.sidebar_groups(WIN), None, "not grouped");

    app.set_group_by(GroupBy::Status);
    report(&mut app, busy.pane, AgentState::Working);
    report(
        &mut app,
        asking.pane,
        AgentState::Blocked(Some(BlockedReason::Permission)),
    );
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::NeedsAttention, &[asking.tab]),
            group(GroupKey::Working, &[busy.tab]),
            group(GroupKey::Other, &[idle.tab]),
        ])
    );

    app.config.window.tab_position = TabPlacement::Top;
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::NeedsAttention, &[asking.tab]),
            group(GroupKey::Working, &[busy.tab]),
            group(GroupKey::Other, &[idle.tab]),
        ]),
        "the top bar groups the same way"
    );
}

/// 拖到别的组的 tab 留在那里，直到它的状态变了；tab 关掉时覆盖跟着删。
#[test]
#[cfg(unix)]
fn an_override_holds_until_the_status_changes() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    app.set_group_by(GroupBy::Status);
    let a = open_fake_tab(&mut app, "exec sleep 30", None);
    let b = open_fake_tab(&mut app, "exec sleep 30", None);
    let derived = groups::derive(GroupBy::Status, None, None).unwrap();
    app.overrides
        .place(GroupBy::Status, a.tab, GroupKey::Working, derived);
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[a.tab]),
            group(GroupKey::Other, &[b.tab]),
        ])
    );

    report(&mut app, a.pane, AgentState::Error(None));
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::NeedsAttention, &[a.tab]),
            group(GroupKey::Other, &[b.tab]),
        ])
    );
    assert_eq!(app.overrides.count(), 0, "dropped once the status changed");

    let derived = groups::derive(GroupBy::Status, None, None).unwrap();
    app.overrides
        .place(GroupBy::Status, b.tab, GroupKey::Working, derived);
    app.close_tab(b.tab);
    assert_eq!(app.overrides.count(), 0, "dropped with the tab");
}

/// 跑一轮主线程队列，直到 `done` 成立，最多 5 s。
#[cfg(unix)]
fn pump_until(app: &mut Session, what: &str, done: impl Fn(&mut Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.process_main_queue();
        if done(app) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 子进程用 OSC 7 报 `dir`（`host` 是 URL 里的主机名），再一直睡着。
#[cfg(unix)]
fn osc7_script(host: &str, dir: &std::path::Path) -> String {
    format!(
        "printf '\\033]7;file://{host}{}\\007'; exec sleep 30",
        dir.display()
    )
}

/// 侧栏在左、按文件夹分组的 Session，新 tab 和分屏走真正的 spawn（vt 内核、`/bin/sh -c`，跑
/// `script`）。
#[cfg(target_os = "macos")]
fn spawning(script: &str) -> Offscreen {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    app.core_factory = Some(Box::new(|config| {
        Box::new(sotty_vt::Terminal::new(config.clone()))
    }));
    app.test_shell = Some(("/bin/sh".into(), vec!["-c".into(), script.into()]));
    let mut h = offscreen(app);
    h.app.set_group_by(GroupBy::Folder);
    h
}

/// 临时目录下的 repo（有 `.git`）、repo/src 和不在 repo 里的 plain。路径是解析过链接的
/// （/var 是 /private/var 的链接），和 shell 进程报的目录一致。
#[cfg(target_os = "macos")]
fn folders() -> (tempfile::TempDir, [std::path::PathBuf; 3]) {
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    let (repo, plain) = (base.join("repo"), base.join("plain"));
    let src = repo.join("src");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&plain).unwrap();
    (dir, [repo, src, plain])
}

#[cfg(target_os = "macos")]
fn launch_cwd(app: &Session, tab: TabId) -> Option<Arc<std::path::Path>> {
    app.panes.focused(tab).and_then(|p| p.launch_cwd.clone())
}

/// 按文件夹分组时 ⌘T：新 tab 从来源 tab 的目录起 shell，还没报 OSC 7、目录的项目根还没找到
/// 时，就跟来源 tab 在一个组，每一帧都不落进 Other。拖进来别处的目录（不在来源的项目根下面）
/// 不继承：项目根找到以前在 Other。
#[test]
#[cfg(target_os = "macos")]
fn a_new_tab_starts_in_its_source_tabs_folder_group() {
    let (_dir, [repo, src, plain]) = folders();
    let mut h = spawning("exec sleep 30");
    h.app.open_tab_in(WIN, None, Some(src.clone()));
    let source = ws(&h.app).tabs.active().unwrap();
    assert_eq!(launch_cwd(&h.app, source).as_deref(), Some(src.as_path()));
    // 来源 tab 报的是项目根本身，src 的项目根没人找过：⌘T 开在 src，要等它找完。
    h.app.panes.focused_mut(source).unwrap().reported_cwd = Some(Arc::from(repo.as_path()));
    h.app.forget_unused_roots();
    let folder = |dir: &std::path::Path| GroupKey::Folder(Arc::from(dir));
    pump_until(&mut h.app, "the source tab's root arrives", |app| {
        app.sidebar_groups(WIN) == Some(vec![group(folder(&repo), &[source])])
    });

    h.app.open_tab(WIN);
    let new = ws(&h.app).tabs.active().unwrap();
    assert_ne!(new, source);
    assert_eq!(launch_cwd(&h.app, new).as_deref(), Some(src.as_path()));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.app.roots.knows(&src) {
        h.app.render(WIN);
        assert_eq!(
            h.app.sidebar_groups(WIN),
            Some(vec![group(folder(&repo), &[source, new])]),
            "never in Other"
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for src's root"
        );
        std::thread::sleep(Duration::from_millis(5));
        h.app.process_main_queue();
    }
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![group(folder(&repo), &[source, new])])
    );
    // src 只有新 tab 的启动目录在用，也算有人用：找到的项目根留着。
    h.app.forget_unused_roots();
    assert!(h.app.roots.knows(&src));

    let elsewhere = {
        h.app.open_tab_in(WIN, Some(new), Some(plain.clone()));
        ws(&h.app).tabs.active().unwrap()
    };
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(folder(&repo), &[source, new]),
            group(GroupKey::Other, &[elsewhere]),
        ]),
        "not under the source's root"
    );
    pump_until(&mut h.app, "plain's root arrives", |app| {
        app.sidebar_groups(WIN)
            .is_some_and(|g| g.len() == 2 && g[1].key == folder(&plain))
    });
}

/// 启动时的目录只用到第一次收到 OSC 7：报的是别的主机的目录（ssh 里）时归 Other，不再挂在
/// 本机的启动目录下。
#[test]
#[cfg(target_os = "macos")]
fn the_first_osc7_replaces_the_launch_directory() {
    let (_dir, [_, _, plain]) = folders();
    let mut h = spawning(&osc7_script("elsewhere.invalid", &plain));
    h.app.open_tab_in(WIN, None, Some(plain.clone()));
    let tab = ws(&h.app).tabs.active().unwrap();
    assert_eq!(launch_cwd(&h.app, tab).as_deref(), Some(plain.as_path()));
    pump_until(&mut h.app, "the remote OSC 7 arrives", |app| {
        launch_cwd(app, tab).is_none()
    });
    assert_eq!(h.app.panes.focused(tab).unwrap().reported_cwd, None);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![group(GroupKey::Other, &[tab])])
    );

    // 报的目录前后都是 None，只是不再用启动目录：组变了，照样重画。直接调，不经过 shell 的
    // 输出（输出本身也会要帧）。
    let pane = h.app.panes.focused_id(tab).unwrap();
    h.app.panes.get_mut(pane).unwrap().launch_cwd = Some(Arc::from(plain.as_path()));
    h.app.take_frames_wanted(&mut Vec::new());
    h.app.pane_cwd_reported(pane);
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);
    assert_eq!(frames, [WIN]);
    assert_eq!(launch_cwd(&h.app, tab), None);
}

/// 分屏：新 pane 拿到焦点，还没报 OSC 7 时按它启动的目录分组，tab 留在原来的组里，不闪进
/// Other。
#[test]
#[cfg(target_os = "macos")]
fn a_split_keeps_the_tab_in_its_folder_group() {
    let (_dir, [repo, src, _]) = folders();
    let mut h = spawning("exec sleep 30");
    h.app.open_tab_in(WIN, None, Some(src.clone()));
    let tab = ws(&h.app).tabs.active().unwrap();
    let in_repo = Some(vec![group(
        GroupKey::Folder(Arc::from(repo.as_path())),
        &[tab],
    )]);
    pump_until(&mut h.app, "src's root arrives", |app| {
        app.sidebar_groups(WIN) == in_repo
    });
    // 侧栏占了左边，窗口要够宽，右边才放得下两个 pane。
    h.app.set_titlebar(WIN, TitlebarMetrics::default());
    h.app.resize_view(WIN, (1400.0, 700.0), 1.0);
    let before = h.app.panes.focused_id(tab).unwrap();
    h.app.split(WIN, crate::pane_tree::SplitDir::Right);
    let after = h.app.panes.focused_id(tab).unwrap();
    assert_ne!(after, before, "the new pane has the focus");
    let pane = h.app.panes.get(after).unwrap();
    assert_eq!(pane.reported_cwd, None);
    assert_eq!(pane.launch_cwd.as_deref(), Some(src.as_path()));
    h.app.render(WIN);
    assert_eq!(h.app.sidebar_groups(WIN), in_repo);
}

/// shell 起不来、新 tab 没开成：不给它留项目根的记录。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_that_fails_to_start_leaves_no_root_behind() {
    let (_dir, [repo, src, _]) = folders();
    let mut h = spawning("exec sleep 30");
    h.app.open_tab_in(WIN, None, Some(src.clone()));
    let source = ws(&h.app).tabs.active().unwrap();
    pump_until(&mut h.app, "src's root arrives", |app| {
        app.sidebar_groups(WIN)
            == Some(vec![group(
                GroupKey::Folder(Arc::from(repo.as_path())),
                &[source],
            )])
    });
    let remembered = h.app.roots.tabs();
    h.app.test_shell = Some(("/no/such/sotty/shell".into(), Vec::new()));
    // 新目录在来源的项目根下面：开成了的话会继承。
    h.app.open_tab_in(WIN, Some(source), Some(src.clone()));
    assert_eq!(ws(&h.app).tabs.len(), 1, "the tab did not open");
    assert_eq!(h.app.roots.tabs(), remembered);
}

/// 按文件夹分组、侧栏在左，恢复一个只有 `tab` 的窗口。pane 跑真的 sotty-vt 和
/// `/bin/sh -c script`。返回时已经 start，还没跑过主线程队列（后台找到的项目根都还没收）。
#[cfg(target_os = "macos")]
fn restored_tab_in_folder(script: &str, tab: crate::restore::SavedTab) -> Offscreen {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    app.restore_mode = crate::config::RestoreMode::System;
    app.core_factory = Some(Box::new(|config| {
        Box::new(sotty_vt::Terminal::new(config.clone()))
    }));
    app.test_shell = Some(("/bin/sh".into(), vec!["-c".into(), script.into()]));
    app.set_group_by(GroupBy::Folder);
    let saved = crate::restore::SavedWindow {
        tabs: vec![tab],
        ..Default::default()
    };
    let mut h = offscreen(app);
    assert!(
        h.app
            .restore_window(WIN, crate::restore::encode(&saved).as_bytes())
    );
    h.app.set_titlebar(WIN, TitlebarMetrics::default());
    h.app.start();
    h
}

/// 存下的一个 pane，目录是 `cwd`。
#[cfg(target_os = "macos")]
fn saved_pane_in(cwd: &std::path::Path) -> crate::pane_tree::Flat<crate::restore::SavedPane> {
    crate::pane_tree::Flat::Leaf(crate::restore::SavedPane {
        uid: None,
        cwd: Some(cwd.to_path_buf()),
        title: None,
        agent: None,
    })
}

/// 同 [`restored_tab_in_folder`]：一个 tab，一个 pane，目录是 `cwd`，存下的项目根是 `root`。
#[cfg(target_os = "macos")]
fn restored_in_folder(
    script: &str,
    cwd: &std::path::Path,
    root: Option<&std::path::Path>,
) -> Offscreen {
    restored_tab_in_folder(
        script,
        crate::restore::SavedTab {
            uid: None,
            layout: vec![saved_pane_in(cwd)],
            focus: 0,
            zoomed: false,
            root: root.map(std::path::Path::to_path_buf),
        },
    )
}

/// 一次派发里这个窗口收到几次 RESTORABLE_CHANGED。
#[cfg(target_os = "macos")]
fn restorable_changes(app: &mut Session) -> usize {
    app.sync_restorable();
    let mut seen = 0;
    drain(app, |effect| {
        if matches!(effect, Effect::Window(WIN, WindowEffect::RestorableChanged)) {
            seen += 1;
        }
    });
    seen
}

/// 存下的项目根（恢复数据里的）。
#[cfg(target_os = "macos")]
fn saved_root(app: &mut Session) -> Option<std::path::PathBuf> {
    let state = app.restorable_state(WIN).unwrap();
    let saved = crate::restore::decode(state.as_bytes()).unwrap();
    saved.tabs[0].root.clone()
}

/// 会话恢复开出来的 pane 从存下的目录起 shell，还没报 OSC 7 时按这个目录分组。
#[test]
#[cfg(target_os = "macos")]
fn a_restored_pane_groups_by_its_saved_directory() {
    let (_dir, [repo, src, _]) = folders();
    let mut h = restored_in_folder("exec sleep 30", &src, None);
    let tab = ws(&h.app).tabs.active().unwrap();
    assert_eq!(launch_cwd(&h.app, tab).as_deref(), Some(src.as_path()));
    pump_until(&mut h.app, "src's root arrives", |app| {
        app.sidebar_groups(WIN)
            == Some(vec![group(
                GroupKey::Folder(Arc::from(repo.as_path())),
                &[tab],
            )])
    });
}

/// 存下了项目根的 tab，第一帧就在这个组里，不等后台找；目录换成了 home（存下的已经没了）时
/// 用不上，归 Other。按状态分组时不存项目根。
#[test]
#[cfg(target_os = "macos")]
fn a_restored_tab_starts_in_its_saved_folder_group() {
    let (_dir, [repo, src, plain]) = folders();
    let folder = |dir: &std::path::Path| GroupKey::Folder(Arc::from(dir));
    let mut h = restored_in_folder("exec sleep 30", &src, Some(&repo));
    let tab = ws(&h.app).tabs.active().unwrap();
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![group(folder(&repo), &[tab])]),
        "the first frame"
    );
    assert_eq!(saved_root(&mut h.app).as_deref(), Some(repo.as_path()));
    h.app.set_group_by(GroupBy::Status);
    assert_eq!(
        saved_root(&mut h.app),
        None,
        "not saved when grouping by status"
    );

    let gone = plain.join("gone");
    let mut h = restored_in_folder("exec sleep 30", &gone, Some(&plain));
    let tab = ws(&h.app).tabs.active().unwrap();
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![group(GroupKey::Other, &[tab])]),
        "the directory is gone"
    );
}

/// 分屏的 tab 按焦点 pane 判断存下的项目根用不用：焦点 pane（第二个）的目录没了、换成 home 时
/// 不用，哪怕第一个 pane 的目录还在；焦点 pane 的目录在、第一个的没了时照常用。
#[test]
#[cfg(target_os = "macos")]
fn a_split_tab_trusts_its_root_by_the_focused_pane() {
    let (_dir, [repo, src, _]) = folders();
    let gone = repo.join("gone");
    // 焦点按 uid 存：pane 要有 uid，读回来焦点才是第二个。
    let with_uid = |pane: crate::pane_tree::Flat<crate::restore::SavedPane>| match pane {
        crate::pane_tree::Flat::Leaf(p) => {
            crate::pane_tree::Flat::Leaf(crate::restore::SavedPane {
                uid: Some(crate::pane::random_uuid()),
                ..p
            })
        }
        split => split,
    };
    let split = |first: &std::path::Path, focused: &std::path::Path| crate::restore::SavedTab {
        uid: None,
        layout: vec![
            crate::pane_tree::Flat::Split {
                axis: crate::pane_tree::Axis::LeftRight,
                ratio: 0.5,
            },
            with_uid(saved_pane_in(first)),
            with_uid(saved_pane_in(focused)),
        ],
        focus: 1,
        zoomed: false,
        root: Some(repo.clone()),
    };
    let first_frame = |h: &mut Offscreen| {
        let tab = ws(&h.app).tabs.active().unwrap();
        h.app.render(WIN);
        (tab, h.app.sidebar_groups(WIN))
    };

    let mut h = restored_tab_in_folder("exec sleep 30", split(&src, &gone));
    let (tab, groups) = first_frame(&mut h);
    assert_eq!(
        groups,
        Some(vec![group(GroupKey::Other, &[tab])]),
        "the focused pane's directory is gone"
    );

    let mut h = restored_tab_in_folder("exec sleep 30", split(&gone, &src));
    let (tab, groups) = first_frame(&mut h);
    assert_eq!(
        groups,
        Some(vec![group(
            GroupKey::Folder(Arc::from(repo.as_path())),
            &[tab]
        )]),
        "only the first pane's directory is gone"
    );
}

/// 后台找到的项目根一到就换掉存下的那个：仓库的 .git 删掉了，tab 进它自己目录的组，存下的
/// 跟着换，再发一次 RESTORABLE_CHANGED；之后没变就不再发。
#[test]
#[cfg(target_os = "macos")]
fn a_found_root_replaces_the_restored_one() {
    let (_dir, [repo, src, _]) = folders();
    std::fs::remove_dir(repo.join(".git")).unwrap();
    let folder = |dir: &std::path::Path| GroupKey::Folder(Arc::from(dir));
    let mut h = restored_in_folder("exec sleep 30", &src, Some(&repo));
    let tab = ws(&h.app).tabs.active().unwrap();
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![group(folder(&repo), &[tab])])
    );
    assert_eq!(restorable_changes(&mut h.app), 1, "the restored window");
    assert_eq!(restorable_changes(&mut h.app), 0);
    pump_until(&mut h.app, "src's own root arrives", |app| {
        app.sidebar_groups(WIN) == Some(vec![group(folder(&src), &[tab])])
    });
    assert_eq!(restorable_changes(&mut h.app), 1, "the root changed");
    assert_eq!(saved_root(&mut h.app).as_deref(), Some(src.as_path()));
    h.app.render(WIN);
    assert_eq!(restorable_changes(&mut h.app), 0, "nothing changed since");
}

/// 恢复出来的 pane 报的是别的主机的目录（ssh 里）：不再用存下的项目根，归 Other。
#[test]
#[cfg(target_os = "macos")]
fn a_restored_tab_on_another_host_leaves_its_saved_group() {
    let (_dir, [repo, src, _]) = folders();
    let mut h = restored_in_folder(&osc7_script("elsewhere.example", &src), &src, Some(&repo));
    let tab = ws(&h.app).tabs.active().unwrap();
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![group(
            GroupKey::Folder(Arc::from(repo.as_path())),
            &[tab]
        )])
    );
    pump_until(&mut h.app, "the remote directory is reported", |app| {
        app.sidebar_groups(WIN) == Some(vec![group(GroupKey::Other, &[tab])])
    });
    assert_eq!(saved_root(&mut h.app), None);
}

/// 按文件夹分组：OSC 7 报的目录交给后台找项目根，找到以前 tab 在 Other，找到以后重画、归到
/// 项目根的组。没报目录、报的是别的主机的目录（ssh 里）都归 Other。
#[test]
#[cfg(target_os = "macos")]
fn tabs_group_by_their_project_root() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let src = repo.join("src");
    let plain = dir.path().join("plain");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&plain).unwrap();

    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    h.app.set_group_by(GroupBy::Folder);
    let none = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    let in_repo = super::events::open_vt_tab(&mut h.app, &osc7_script("localhost", &src));
    let in_plain = super::events::open_vt_tab(&mut h.app, &osc7_script("", &plain));
    let remote = super::events::open_vt_tab(&mut h.app, &osc7_script("elsewhere.invalid", &plain));
    let reported =
        |app: &Session, tab: TabId| app.panes.focused(tab).and_then(|p| p.reported_cwd.clone());
    pump_until(&mut h.app, "both local tabs report a directory", |app| {
        reported(app, in_repo).is_some() && reported(app, in_plain).is_some()
    });
    assert_eq!(reported(&h.app, in_repo).as_deref(), Some(src.as_path()));
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);

    let all_other = Some(vec![group(
        GroupKey::Other,
        &[none, in_repo, in_plain, remote],
    )]);
    assert_eq!(h.app.sidebar_groups(WIN), all_other, "roots not found yet");
    pump_until(&mut h.app, "the project roots arrive", |app| {
        app.sidebar_groups(WIN) != all_other
    });
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);
    assert_eq!(frames, [WIN], "redrawn when a root arrives");
    pump_until(&mut h.app, "both project roots arrive", |app| {
        app.sidebar_groups(WIN).is_some_and(|g| g.len() == 3)
    });
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Folder(Arc::from(repo.as_path())), &[in_repo]),
            group(GroupKey::Folder(Arc::from(plain.as_path())), &[in_plain]),
            group(GroupKey::Other, &[none, remote]),
        ])
    );
    assert_eq!(reported(&h.app, remote), None, "another host's directory");
    // 文件夹组的标题画文件夹，Other 不画。
    h.app.render(WIN);
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    let folders: Vec<bool> = heads.iter().map(|g| g.folder).collect();
    assert_eq!(folders, [true, true, false]);

    // 目录变了才重画：同一个目录又报一遍不算。先取掉之前要的帧（项目根到了时要的）。
    let pane = h.app.panes.focused_id(in_repo).unwrap();
    let cwd_event = |app: &mut Session| {
        app.process_main_queue();
        app.take_frames_wanted(&mut Vec::new());
        app.main_message(MainMsg::CoreEvents(
            pane,
            vec![TermEvent::Cwd(String::new())],
        ));
        let mut frames = Vec::new();
        app.take_frames_wanted(&mut frames);
        frames
    };
    assert_eq!(cwd_event(&mut h.app), Vec::<WindowId>::new());
    h.app.panes.get_mut(pane).unwrap().reported_cwd = None;
    assert_eq!(cwd_event(&mut h.app), [WIN]);
    assert_eq!(reported(&h.app, in_repo).as_deref(), Some(src.as_path()));

    // 找到一个还在等的项目根时重画；不在等的（没人用了）不重画。
    let elsewhere: Arc<std::path::Path> = Arc::from(dir.path());
    let found = |app: &mut Session| {
        app.process_main_queue();
        app.take_frames_wanted(&mut Vec::new());
        app.root_found(elsewhere.clone(), elsewhere.clone());
        let mut frames = Vec::new();
        app.take_frames_wanted(&mut frames);
        frames
    };
    assert_eq!(found(&mut h.app), Vec::<WindowId>::new(), "not waited for");
    h.app.roots.sent(elsewhere.clone());
    assert_eq!(found(&mut h.app), [WIN]);

    assert_eq!(h.app.roots.tabs(), 4);
    h.app.close_tab(in_plain);
    assert_eq!(h.app.roots.tabs(), 3, "forgotten with the tab");
}

/// 侧栏分组：画一帧以后有组标题。点组标题收起，组里别的 tab 藏起来、点不到，当前 tab 照样
/// 显示；标题上记着个数和最急的状态，chrome 层跟着重建。再点一下展开。
#[test]
#[cfg(target_os = "macos")]
fn clicking_a_group_header_collapses_it() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let c = open_fake_tab(&mut h.app, "exec sleep 30", None);
    report(&mut h.app, a.pane, AgentState::Working);
    report(&mut h.app, b.pane, AgentState::Working);
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let layout = |app: &Session| ws(app).tab_layout(app.windows.view(WIN).unwrap());
    let shown = |l: &tabbar::Layout, i: usize| l.tabs[i].tab.h > 0.0;
    let rows = |app: &Session| {
        let key = app.windows.view(WIN).unwrap().tab_bar.as_ref().unwrap();
        key.rows.clone().unwrap().len()
    };
    let l = layout(&h.app);
    assert_eq!(l.headers.len(), 2, "Working and Other");
    assert!(l.tabs[0].tab.y < l.headers[1].y && l.tabs[2].tab.y > l.headers[1].y);
    assert_eq!(rows(&h.app), 5);

    h.app.take_frames_wanted(&mut Vec::new());
    click_at(&mut h.app, center(l.headers[0]));
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);
    assert_eq!(frames, [WIN], "redrawn");
    h.app.render(WIN);
    let l = layout(&h.app);
    assert!(!shown(&l, 0) && !shown(&l, 1), "Working is collapsed");
    assert!(shown(&l, 2));
    assert_eq!(l.tabs[2].tab.y, l.headers[1].y + tabbar::HEADER_HEIGHT);
    assert_eq!(rows(&h.app), 3, "the chrome layer is rebuilt");
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    assert_eq!(
        (heads[0].count, heads[0].collapsed, heads[0].status),
        (2, true, Some(TabStatus::Working))
    );
    assert_eq!(
        (heads[1].count, heads[1].collapsed, heads[1].status),
        (1, false, None)
    );

    // 收起的组里的 tab 成了当前 tab：这一行照样显示，组里别的不显示。
    h.app.tab_select(WIN, b.tab);
    h.app.render(WIN);
    let l = layout(&h.app);
    assert!(!shown(&l, 0) && shown(&l, 1));
    assert_eq!(l.tabs[1].tab.y, l.headers[0].y + tabbar::HEADER_HEIGHT);

    click_at(&mut h.app, center(l.headers[0]));
    h.app.render(WIN);
    let l = layout(&h.app);
    assert!((0..3).all(|i| shown(&l, i)), "expanded again");

    // 上一帧以后新开的 tab 还没分组：先排在最后，不挤掉别的 tab 的位置。
    let d = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let at = |app: &Session, tab: TabId| ws(app).tabs.iter().position(|t| t == tab).unwrap();
    assert_eq!(at(&h.app, d.tab), 2, "opened after the active tab");
    let l = layout(&h.app);
    let (ci, di) = (at(&h.app, c.tab), at(&h.app, d.tab));
    assert_eq!(l.tabs[di].tab.y, l.tabs[ci].tab.y + tabbar::ROW_HEIGHT);

    // 展开的组不显示状态；关掉的 tab 不算进个数（上一帧排好的组里还有它）。
    h.app.render(WIN);
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    assert_eq!((heads[0].count, heads[0].status), (2, None));
    h.app.close_tab(a.tab);
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    assert_eq!(heads[0].count, 1);
    assert!(heads.iter().all(|g| !g.attention));

    // Needs Attention 的标题前面画手。
    report(
        &mut h.app,
        d.pane,
        AgentState::Blocked(Some(sotty_agents::BlockedReason::Permission)),
    );
    h.app.render(WIN);
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    let flags: Vec<_> = heads
        .iter()
        .map(|g| (g.title.as_str(), g.attention))
        .collect();
    assert_eq!(
        flags,
        [
            ("Needs Attention", true),
            ("Working", false),
            ("Other", false)
        ]
    );

    // 收起、展开都要求重画（点击以外，以后无障碍的动作也走这里）。
    for _ in 0..2 {
        h.app.take_frames_wanted(&mut Vec::new());
        h.app.toggle_group(WIN, 1);
        let mut frames = Vec::new();
        h.app.take_frames_wanted(&mut frames);
        assert_eq!(frames, [WIN]);
    }
}

/// 分组的侧栏按行的真实高度滚：组标题也占地方，滚到底时最后一行正好露全。
#[test]
#[cfg(target_os = "macos")]
fn the_grouped_sidebar_scrolls_to_its_last_row() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 400), 1.0);
    let tabs: Vec<FakeTab> = (0..16)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    for t in tabs.iter().step_by(3) {
        report(&mut h.app, t.pane, AgentState::Working);
    }
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let w = h.app.windows.view(WIN).unwrap();
    let side = w.chrome.tab_strip;
    // 缩放是 1，逻辑 pt 就是物理像素。
    let at = (
        f64::from(side.x + side.w / 2.0),
        f64::from(side.y + side.h / 2.0),
    );
    h.app.tab_wheel(
        WIN,
        at,
        crate::mouse::ScrollDelta::Pixels { x: 0.0, y: -1.0e5 },
    );
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let bottom = l
        .tabs
        .iter()
        .map(|t| t.tab.y + t.tab.h)
        .fold(f32::MIN, f32::max);
    assert_eq!(bottom, l.area.y + l.area.h, "the last row is fully shown");
}

/// `n` 个 tab 的离屏窗口，tab 放在 `placement`，按 `by` 分组，画过一帧。
#[cfg(target_os = "macos")]
fn window_of(n: usize, placement: TabPlacement, by: GroupBy) -> (Offscreen, Vec<TabId>) {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = placement;
    let mut h = offscreen(app);
    let tabs = (0..n)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab)
        .collect();
    h.app.set_group_by(by);
    h.app.render(WIN);
    (h, tabs)
}

/// 在第一个 tab 中间按下，拖到第三个 tab 的中间再松开。返回松开前的样子：有没有在拖动排序、
/// 要画的布局和普通布局一不一样、有没有虚线框、tab 要不要滑。
#[cfg(target_os = "macos")]
fn drag_first_onto_third(h: &mut Offscreen) -> [bool; 4] {
    let w = h.app.windows.view(WIN).unwrap();
    let l = ws(&h.app).tab_layout(w);
    let mid = |r: Rect| (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let ((x, y), to) = (mid(l.tabs[0].tab), mid(l.tabs[2].tab));
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(to.0, to.1));
    h.app.render(WIN);
    let s = ws(&h.app);
    let v = s.view.as_ref().unwrap();
    let seen = [
        s.dragged_tab().is_some(),
        s.arranged_tab_layout(v, None) != s.tab_layout(v),
        s.tab_drop_slot(None).is_some(),
        s.arrangement(None).reorder.is_some(),
    ];
    h.app.mouse_button(WIN, left, false, None);
    seen
}

/// 拖动排序在 tab 在上方、侧栏分不分组时都一样：被拖的 tab 跟着指针，标出落点，松开就挪。只有
/// 一个组时和不分组时挪到同一个位置。
#[test]
#[cfg(target_os = "macos")]
fn dragging_reorders_tabs_in_every_layout() {
    for (placement, by) in [
        (TabPlacement::Top, GroupBy::None),
        (TabPlacement::Top, GroupBy::Status),
        (TabPlacement::Left, GroupBy::None),
        (TabPlacement::Left, GroupBy::Status),
    ] {
        let (mut h, t) = window_of(3, placement, by);
        let seen = drag_first_onto_third(&mut h);
        assert_eq!(seen, [true; 4], "{placement:?} {by:?}");
        assert_eq!(h.tabs(WIN), [t[1], t[2], t[0]], "{placement:?} {by:?}");
    }
}

/// 在侧栏里按住第 `from` 个 tab 的中间，拖到 `to`（被拖的 tab 的中点跟着指针）并画一帧，不松开。
#[cfg(target_os = "macos")]
fn hold_tab_at(h: &mut Offscreen, from: usize, to: (f32, f32)) {
    // 上一次按的也是这个 tab 时不算双击。
    h.app.windows.get_mut(WIN).unwrap().tab_presses.interrupt();
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let (x, y) = center(l.tabs[from].tab);
    h.app.pointer_moved(WIN, px(x, y));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    h.app.pointer_moved(WIN, px(to.0, to.1));
    h.app.render(WIN);
}

#[cfg(target_os = "macos")]
fn release(h: &mut Offscreen) {
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    h.app.render(WIN);
}

/// 第 `i` 个 tab 现在的中点。
#[cfg(target_os = "macos")]
fn tab_center(h: &Offscreen, i: usize) -> (f32, f32) {
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    center(l.tabs[i].tab)
}

/// 把第 `from` 个 tab 拖到第 `onto` 个 tab 的中间，不松开。
#[cfg(target_os = "macos")]
fn hold_tab_on(h: &mut Offscreen, from: usize, onto: usize) {
    let to = tab_center(h, onto);
    hold_tab_at(h, from, to);
}

/// 分组的侧栏里在组内拖（§6）：空位在落点所在的组里让出来，松开按看到的顺序挪，不记覆盖。
#[test]
#[cfg(target_os = "macos")]
fn dragging_within_a_group_reorders_it() {
    let (mut h, t) = seen_in_groups();
    // Working 是 t1 t3。把 t1 拖到 t3 上。
    let old = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    hold_tab_on(&mut h, 1, 3);
    let s = ws(&h.app);
    assert_eq!(
        s.tab_drop_slot(None),
        Some(old.tabs[3].tab),
        "t3 makes room"
    );
    let v = s.view.as_ref().unwrap();
    let arranged = s.arranged_tab_layout(v, None);
    assert_eq!(arranged.tabs[3].tab, old.tabs[1].tab, "t3 moves up");
    // 被拖的那一行和不分组时一样画在 TabDrag::drawn（离开侧栏时跟着变形）。
    let drag = s.current_tab_drag().unwrap();
    let view = v.renderer.window_rect();
    assert_eq!(arranged.tabs[1], drag.drawn(&old, view, Instant::now()));
    assert_ne!(
        arranged.tabs[1].tab, old.tabs[1].tab,
        "t1 follows the pointer"
    );
    assert_eq!(arranged.headers, old.headers, "nothing leaves the group");
    assert_eq!(
        s.arrangement(None).reorder,
        Some((t[1], 2)),
        "the second row"
    );
    release(&mut h);
    assert_eq!(h.tabs(WIN), [t[0], t[2], t[3], t[1]]);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[3], t[1]]),
            group(GroupKey::Other, &[t[0], t[2]]),
        ])
    );
    assert_eq!(h.app.overrides.count(), 0);
}

/// 拖到别的组（§6）：tab 进那个组，记一条覆盖；拖回推导出的组时覆盖删掉。
#[test]
#[cfg(target_os = "macos")]
fn dragging_into_another_group_overrides_it() {
    let (mut h, t) = seen_in_groups();
    // t0 在 Other，拖到 Working 的 t3 上：插在 t1 后面。
    let old = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    hold_tab_on(&mut h, 0, 3);
    let s = ws(&h.app);
    assert_eq!(s.tab_drop_slot(None), Some(old.tabs[3].tab));
    let v = s.view.as_ref().unwrap();
    let arranged = s.arranged_tab_layout(v, None);
    assert_eq!(arranged.headers[1].y, old.headers[1].y + tabbar::ROW_HEIGHT);
    // Working 多了一行，Other 的 t2 补上 t0 的位置，整体往下一行。
    let mut t2 = old.tabs[0].tab;
    t2.y += tabbar::ROW_HEIGHT;
    assert_eq!(arranged.tabs[2].tab, t2);
    release(&mut h);
    assert_eq!(h.tabs(WIN), [t[1], t[0], t[2], t[3]]);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[1], t[0], t[3]]),
            group(GroupKey::Other, &[t[2]]),
        ])
    );
    assert_eq!(h.app.overrides.count(), 1);

    // 拖回 Other，放在 t2 后面。
    let i = |h: &Offscreen, tab| h.tabs(WIN).iter().position(|&x| x == tab).unwrap();
    let (from, onto) = (i(&h, t[0]), i(&h, t[2]));
    hold_tab_on(&mut h, from, onto);
    release(&mut h);
    assert_eq!(h.tabs(WIN), [t[1], t[2], t[0], t[3]]);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[1], t[3]]),
            group(GroupKey::Other, &[t[2], t[0]]),
        ])
    );
    assert_eq!(h.app.overrides.count(), 0, "back where it belongs");
}

/// 拖到收起的组的标题上（§6）：标题高亮，不让空位；松开放进这个组，排在全部成员的最后。
#[test]
#[cfg(target_os = "macos")]
fn dropping_on_a_collapsed_header_files_the_tab() {
    let (mut h, t) = seen_in_groups();
    // 当前 tab t3 在 Working；收起 Other（t0 t2）。
    h.app.toggle_group(WIN, 1);
    h.app.render(WIN);
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    hold_tab_at(&mut h, 1, center(l.headers[1]));
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    assert_eq!(
        heads.iter().map(|g| g.drop_target).collect::<Vec<_>>(),
        [false, true]
    );
    let s = ws(&h.app);
    assert_eq!(s.tab_drop_slot(None), None, "no gap");
    assert!(s.arrangement(None).reorder.is_some());
    release(&mut h);
    assert_eq!(h.tabs(WIN), [t[0], t[2], t[1], t[3]]);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[3]]),
            group(GroupKey::Other, &[t[0], t[2], t[1]]),
        ])
    );
    assert_eq!(h.app.overrides.count(), 1);
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    assert!(
        heads.iter().all(|g| !g.drop_target),
        "lit only while dragging"
    );
}

/// 在侧栏外面松开（没拖出窗口）、按 Esc 取消：都不挪，不记覆盖。
#[test]
#[cfg(target_os = "macos")]
fn a_drag_left_outside_or_cancelled_moves_nothing() {
    let (mut h, t) = seen_in_groups();
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let (_, y) = tab_center(&h, 3);
    let outside = l.bar.x + l.bar.w + crate::tabdrag::TEAR / 2.0;
    hold_tab_at(&mut h, 0, (outside, y));
    assert!(h.app.system_drag.is_none(), "not torn off");
    assert_eq!(ws(&h.app).tab_drop_slot(None), None);
    release(&mut h);
    assert_eq!(h.tabs(WIN), t);

    hold_tab_on(&mut h, 0, 3);
    let mut esc = plain_key('x');
    esc.event.logical = sotty_core::Key::Named(sotty_core::NamedKey::Escape);
    h.app.key(WIN, esc);
    assert_eq!(ws(&h.app).tab_drop_slot(None), None);
    release(&mut h);
    assert_eq!(h.tabs(WIN), t);
    assert_eq!(h.app.overrides.count(), 0);
}

/// 分组的侧栏放不下时，拖到底边自动往下滚，按行的真实高度滚到底。最后一行是下标最小的 tab
/// 时也滚得动（不按下标找头尾）。
#[test]
#[cfg(target_os = "macos")]
fn dragging_to_the_edge_scrolls_the_grouped_sidebar() {
    use sotty_agents::AgentState;
    let (mut h, t) = window_of(12, TabPlacement::Left, GroupBy::Status);
    // t0 单独在 Other，排在最后一行；其余在 Working。
    for &tab in &t[1..] {
        let pane = h.app.panes.focused_id(tab).unwrap();
        report(&mut h.app, pane, AgentState::Working);
    }
    h.app.tab_select(WIN, t[1]);
    h.app.render(WIN);
    // 事件循环每一轮都会同步平移量（露出当前 tab）。
    h.app.sync_tab_scroll(WIN);
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let bottom = (l.area.x + 10.0, l.area.y + l.area.h - 1.0);
    hold_tab_at(&mut h, 1, bottom);
    assert!(ws(&h.app).edge_scroll.is_some(), "scrolling");
    let mut now = Instant::now();
    for _ in 0..1000 {
        now += crate::tabdrag::EDGE_MAX_STEP;
        h.app.edge_scroll(WIN, Some(bottom), now);
    }
    let w = h.app.windows.view(WIN).unwrap();
    let rows = sidebar_rows(w, &ws(&h.app).tabs);
    let end = tabbar::scrolled_rows(&w.chrome, rows.as_deref(), &[], 12, 0.0, 1.0e6);
    assert_eq!(w.tab_scroll, end, "down to the last row");
    release(&mut h);
}

/// 分组的侧栏里拖着的 tab 按整个 view 算变形，不按侧栏、网格算：沿侧栏往下拖到 view 的底边以内
/// 不变形，越过底边半个 TEAR 时变到 0.875，越过上边 10 pt 时按 10 pt 算，画的矩形和按 view 算的
/// 一样。侧栏在右边时网格从标题条下面开始，比 view 矮。
#[test]
#[cfg(target_os = "macos")]
fn a_grouped_drag_morphs_past_the_edge_of_the_view() {
    use crate::tabdrag::TEAR;
    for placement in [TabPlacement::Left, TabPlacement::Right] {
        let (mut h, _) = window_of(3, placement, GroupBy::Status);
        let view = h.app.windows.view(WIN).unwrap().renderer.window_rect();
        if placement == TabPlacement::Right {
            let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
            assert!(
                grid.y > view.y,
                "the grid starts below the title strip: {grid:?}"
            );
        }
        let (x, _) = tab_center(&h, 1);
        let drawn = |h: &Offscreen| {
            let s = ws(&h.app);
            let w = s.view.as_ref().unwrap();
            let drag = s.reordering().unwrap();
            let plain = s.tab_layout(w);
            (
                drag.progress(&plain, view),
                arranged(h).tabs[1],
                drag.drawn(&plain, view, Instant::now()),
                plain.tabs[1].tab,
            )
        };
        hold_tab_at(&mut h, 1, (x, view.y + view.h - 2.0));
        let (t, got, want, tab) = drawn(&h);
        assert_eq!(t, 0.0, "inside the view ({placement:?})");
        assert_eq!(got, want);
        assert_eq!((got.tab.w, got.tab.h), (tab.w, tab.h));
        h.app
            .pointer_moved(WIN, px(x, view.y + view.h + TEAR / 2.0));
        h.app.render(WIN);
        let (t, got, want, tab) = drawn(&h);
        assert_eq!(t, 0.875, "half a TEAR past the bottom ({placement:?})");
        assert_eq!(got, want);
        assert_ne!(got.tab.h, tab.h, "morphing");
        h.app.pointer_moved(WIN, px(x, view.y - 10.0));
        h.app.render(WIN);
        let (t, got, want, _) = drawn(&h);
        assert_eq!(
            t,
            crate::sidebar_anim::ease_out(10.0 / TEAR),
            "10 pt past the top ({placement:?})"
        );
        assert_eq!(got, want);
        release(&mut h);
    }
}

/// 分组的侧栏和不分组时一样收系统拖动：拖出去的 tab 原位收起，经过时有落点，指针在两端时自动
/// 滚动。
#[test]
#[cfg(target_os = "macos")]
fn the_grouped_sidebar_takes_drops() {
    for by in [GroupBy::None, GroupBy::Status] {
        // 放不下，侧栏滚得动。
        let (mut h, t) = window_of(12, TabPlacement::Left, by);
        h.app.tab_select(WIN, t[0]);
        h.app.render(WIN);
        let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
        let (x, y) = center(l.tabs[0].tab);
        tear(&mut h, 0);
        assert_eq!(h.app.torn_tab(ws(&h.app)), Some(0), "{by:?}");

        let over = h.app.drop_hover(WIN, px(x, y + 10.0), DropKind::Tab);
        let opening = ws(&h.app).opening(Some(0), None);
        let bottom = (l.area.x + 10.0, l.area.y + l.area.h - 1.0);
        h.app.drop_hover(WIN, px(bottom.0, bottom.1), DropKind::Tab);
        let scrolling = ws(&h.app).edge_scroll.is_some();
        match by {
            GroupBy::None => assert!(matches!(over, Some(DropAt::Slot(_))), "{over:?}"),
            _ => assert!(matches!(over, Some(DropAt::Group(_))), "{over:?}"),
        }
        assert_eq!(opening.out, Some(0), "{by:?}");
        assert!(scrolling, "{by:?}");
        h.app.drag_end(WIN);
        assert_eq!(h.tabs(WIN), t);
    }
}

/// 在侧栏里按住第 `i` 个 tab、拖出窗口（发 BEGIN_TAB_DRAG）。
#[cfg(target_os = "macos")]
fn tear(h: &mut Offscreen, i: usize) {
    h.app.windows.get_mut(WIN).unwrap().tab_presses.interrupt();
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let (x, y) = center(l.tabs[i].tab);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x, y + 10.0));
    let out = l.bar.x + l.bar.w + crate::tabdrag::TEAR + 1.0;
    h.app.pointer_moved(WIN, px(out, y + 10.0));
    assert!(h.app.system_drag.is_some(), "torn off");
    h.app.render(WIN);
}

/// 要画的侧栏（拖出去的 tab 收起、空位让出来以后）。
#[cfg(target_os = "macos")]
fn arranged(h: &Offscreen) -> tabbar::Layout {
    let s = ws(&h.app);
    s.arranged_tab_layout(s.view.as_ref().unwrap(), h.app.torn_tab(s))
}

/// 从分组的侧栏拖出去的 tab 原位收起（不画、不占一行），下面的行补上来，滑过去；只有它一个时
/// 画淡留在原位。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_torn_from_the_grouped_sidebar_folds_away() {
    let (mut h, t) = seen_in_groups();
    let old = arranged(&h);
    tear(&mut h, 1);
    let s = ws(&h.app);
    assert_eq!(s.arrangement(Some(1)).out, Some(t[1]));
    let model = h.app.tab_bar_model(s);
    assert_eq!((model.hidden, model.faded), (Some(1), None));
    // 看到的顺序 t1 t3 t0 t2：t3 补上 t1 的位置，Other 整组上移一行。
    let l = arranged(&h);
    assert_eq!(l.tabs[1].tab.h, 0.0, "folded");
    assert_eq!(l.tabs[3].tab, old.tabs[1].tab);
    assert_eq!(l.headers[1].y, old.headers[1].y - tabbar::ROW_HEIGHT);
    assert!(ws(&h.app).tab_slide.moving(), "slides");
    h.app.drag_end(WIN);
    assert_eq!(arranged(&h), old);
    assert_eq!(h.tabs(WIN), t);

    // 只有一个 tab：画淡，不收。
    let (mut h, _) = window_of(1, TabPlacement::Left, GroupBy::Status);
    let old = arranged(&h);
    tear(&mut h, 0);
    let model = h.app.tab_bar_model(ws(&h.app));
    assert_eq!((model.hidden, model.faded), (None, Some(0)));
    assert_eq!(arranged(&h), old);
    // 经过它自己：不另让空位，框画在它自己那一格。
    let (x, y) = center(old.tabs[0].tab);
    let over = h.app.drop_hover(WIN, px(x, y), DropKind::Tab);
    assert_eq!(over, Some(DropAt::Group(Drop::Row { group: 0, at: 0 })));
    assert_eq!(ws(&h.app).tab_drop_slot(Some(0)), Some(old.tabs[0].tab));
    assert_eq!(arranged(&h), old);
    h.app.drag_end(WIN);
}

/// 系统拖动经过分组的侧栏（§6）：按收起后的行找落点，越过一行的中线就算越过；落点所在的组里让出
/// 一行空位，被拖的 tab 跟着指针画，和空位一样大。松在这里：挪到落点那个组里，换了组就记覆盖。
#[test]
#[cfg(target_os = "macos")]
fn a_torn_tab_dropped_back_lands_in_the_group() {
    let (mut h, t) = seen_in_groups();
    tear(&mut h, 1);
    // 收起 t1 以后的行：Working 标题、t3、Other 标题、t0、t2。指针过了 t0 的中线。
    let l = arranged(&h);
    let t0 = l.tabs[0].tab;
    let at = (t0.x + 10.0, t0.y + t0.h / 2.0 + 1.0);
    let over = h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab);
    let drop = Drop::Row { group: 1, at: 1 };
    assert_eq!(over, Some(DropAt::Group(drop)));
    assert_eq!(ws(&h.app).group_mark(), Some(drop));
    h.app.render(WIN);
    // 空位在 t0 下面，t2 往下让一行。
    let gap = l.tabs[2].tab;
    let s = ws(&h.app);
    assert_eq!(s.tab_drop_slot(Some(1)), Some(gap));
    let mut t2 = gap;
    t2.y += tabbar::ROW_HEIGHT;
    assert_eq!(arranged(&h).tabs[2].tab, t2);
    assert!(s.arrangement(Some(1)).gap.is_some());
    let model = h.app.tab_bar_model(s);
    let (_, float) = model.floating.unwrap();
    assert_eq!((float.w, float.h), (gap.w, gap.h));
    assert_eq!(center(float), at);
    // 落点不变、指针动了：跟着指针画的 tab 要跟上，要一帧。
    h.app.render(WIN);
    take_frames(&h.app);
    let nudged = (at.0 + 3.0, at.1 + 2.0);
    let over = h.app.drop_hover(WIN, px(nudged.0, nudged.1), DropKind::Tab);
    assert_eq!(over, Some(DropAt::Group(drop)));
    assert_eq!(take_frames(&h.app), [WIN], "the dragged tab follows");
    // 指针没过 t0 的中线：插在 t0 前面。
    let above = (t0.x + 10.0, t0.y + t0.h / 2.0 - 1.0);
    let over = h.app.drop_hover(WIN, px(above.0, above.1), DropKind::Tab);
    assert_eq!(over, Some(DropAt::Group(Drop::Row { group: 1, at: 0 })));

    assert!(h.app.drop_perform(WIN, px(at.0, at.1), DropKind::Tab));
    h.app.drag_end(WIN);
    assert_eq!(h.tabs(WIN), [t[0], t[1], t[2], t[3]]);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[3]]),
            group(GroupKey::Other, &[t[0], t[1], t[2]]),
        ])
    );
    assert_eq!(h.app.overrides.count(), 1, "Working, placed in Other");
}

/// 系统拖动到一半，被拖的 tab 自己关掉了（shell 退出），再松在分组的侧栏上：什么都不挪，也不给
/// 关掉的 tab 记覆盖。
#[test]
#[cfg(target_os = "macos")]
fn letting_go_after_the_tab_closed_records_nothing() {
    let (mut h, t) = seen_in_groups();
    h.app.started = true;
    h.attach(WIN2, 0);
    let a = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None).tab;
    open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    // a 空闲（Other），拖到 Working 的 t3 下面。
    h.app.start_system_drag(WIN2, Dragged::Tab(a));
    let t3 = arranged(&h).tabs[3].tab;
    let at = (t3.x + 10.0, t3.y + t3.h - 1.0);
    let over = h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab);
    assert_eq!(over, Some(DropAt::Group(Drop::Row { group: 0, at: 2 })));
    h.app.close_tab(a);
    h.app.drop_perform(WIN, px(at.0, at.1), DropKind::Tab);
    h.app.drag_end(WIN2);
    assert_eq!(h.tabs(WIN), t);
    assert_eq!(h.app.overrides.count(), 0);
}

/// 侧栏分组时把 tab 拖到终端上：和不分组时一样分进 pane，不按组放，不记覆盖。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_dropped_on_the_terminal_joins_the_pane_when_grouped() {
    let (mut h, t) = seen_in_groups();
    h.app.started = true;
    h.attach(WIN2, 0);
    let a = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    let active = h.app.active_tab(WIN).unwrap();
    let target = h.app.panes.focused_id(active).unwrap();
    h.app.start_system_drag(WIN2, Dragged::Tab(a.tab));
    let grid = h.app.windows.view(WIN).unwrap().chrome.grid;
    let at = (grid.x + grid.w - 3.0, center(grid).1);
    let over = h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab);
    assert!(
        matches!(over, Some(DropAt::Pane(p, Zone::Edge(_))) if p == target),
        "{over:?}"
    );
    assert!(h.app.drop_perform(WIN, px(at.0, at.1), DropKind::Tab));
    h.app.drag_end(WIN2);
    assert_eq!(h.tabs(WIN), t, "no new tab in the sidebar");
    assert_eq!(h.app.panes.tab_of(a.pane), Some(active));
    assert_eq!(h.app.overrides.count(), 0);
}

/// 别的窗口的 tab、pane 拖进分组的侧栏：放进落点那个组，换了组记覆盖（覆盖跟着 tab，不分窗口）。
#[test]
#[cfg(target_os = "macos")]
fn drops_from_another_window_land_in_the_group() {
    let (mut h, t) = seen_in_groups();
    h.app.started = true;
    h.attach(WIN2, 0);
    let a = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None).tab;
    let b = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None).tab;
    drain(&mut h.app, |_| {});
    // a 空闲（Other），拖到 Working 的 t3 下面。
    h.app.start_system_drag(WIN2, Dragged::Tab(a));
    let l = arranged(&h);
    let t3 = l.tabs[3].tab;
    let at = (t3.x + 10.0, t3.y + t3.h - 1.0);
    let over = h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab);
    assert_eq!(over, Some(DropAt::Group(Drop::Row { group: 0, at: 2 })));
    assert!(h.app.drop_perform(WIN, px(at.0, at.1), DropKind::Tab));
    h.app.drag_end(WIN2);
    assert_eq!(h.tabs(WIN), [t[0], t[1], t[2], t[3], a]);
    let groups = h.app.sidebar_groups(WIN).unwrap();
    assert_eq!(groups[0], group(GroupKey::Working, &[t[1], t[3], a]));
    assert_eq!(h.app.overrides.count(), 1);

    // WIN2 里拆出一个 pane，拖到 Other 的开头：成了 WIN 里的新 tab，本来就该在 Other，不记覆盖。
    // split_fake 按 WIN 的网格分，侧栏占掉了大半宽，往下分。
    let pane = split_fake_to(&mut h.app, b, "exec sleep 30", SplitDir::Down).pane;
    h.app.render(WIN);
    h.app.start_system_drag(WIN2, Dragged::Pane(pane));
    let l = arranged(&h);
    let other = l.headers[1];
    let at = (other.x + 10.0, other.y + other.h - 1.0);
    let over = h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Pane);
    assert_eq!(over, Some(DropAt::Group(Drop::Row { group: 1, at: 0 })));
    assert!(h.app.drop_perform(WIN, px(at.0, at.1), DropKind::Pane));
    h.app.drag_end(WIN2);
    let new = h.app.panes.tab_of(pane).unwrap();
    assert_ne!(new, b);
    assert_eq!(h.app.windows.of_tab(new), Some(WIN));
    let groups = h.app.sidebar_groups(WIN).unwrap();
    assert_eq!(groups[1].tabs.first(), Some(&new));
    assert_eq!(h.app.overrides.count(), 1, "no new override");
}

/// 系统拖动经过收起的组的标题（§6）：标题高亮，不让空位，被拖的东西照样跟着指针画（一行 tab
/// 的大小）；松开放进这个组，排在最后。
#[test]
#[cfg(target_os = "macos")]
fn a_drop_on_a_collapsed_header_files_the_tab() {
    let (mut h, t) = seen_in_groups();
    // 当前 tab t3 在 Working；收起 Other（t0 t2），再拖出 t1。
    h.app.toggle_group(WIN, 1);
    h.app.render(WIN);
    tear(&mut h, 1);
    let l = arranged(&h);
    let at = center(l.headers[1]);
    let over = h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab);
    assert_eq!(over, Some(DropAt::Group(Drop::Header(1))));
    h.app.render(WIN);
    let s = ws(&h.app);
    let heads = h.app.group_headers(s, Instant::now());
    assert_eq!(
        heads.iter().map(|g| g.drop_target).collect::<Vec<_>>(),
        [false, true]
    );
    assert_eq!(s.tab_drop_slot(Some(1)), None, "no gap");
    assert_eq!(arranged(&h), l);
    let model = h.app.tab_bar_model(s);
    let (_, float) = model.floating.unwrap();
    assert_eq!((float.w, float.h), (l.tabs[3].tab.w, l.tabs[3].tab.h));
    assert!(h.app.drop_perform(WIN, px(at.0, at.1), DropKind::Tab));
    h.app.drag_end(WIN);
    assert_eq!(h.tabs(WIN), [t[0], t[2], t[1], t[3]]);
    assert_eq!(
        h.app.sidebar_groups(WIN).unwrap()[1],
        group(GroupKey::Other, &[t[0], t[2], t[1]])
    );
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    assert!(heads.iter().all(|g| !g.drop_target), "lit only while over");
}

/// 系统拖动经过分组的侧栏、指针在底边：按收起后的行加一行空位滚，滚到底时最后一行和空位都露出来。
#[test]
#[cfg(target_os = "macos")]
fn a_system_drag_scrolls_the_grouped_sidebar_to_the_end() {
    use sotty_agents::AgentState;
    let (mut h, t) = window_of(12, TabPlacement::Left, GroupBy::Status);
    for &tab in &t[1..] {
        let pane = h.app.panes.focused_id(tab).unwrap();
        report(&mut h.app, pane, AgentState::Working);
    }
    h.app.tab_select(WIN, t[1]);
    h.app.render(WIN);
    h.app.sync_tab_scroll(WIN);
    tear(&mut h, 5);
    let l = arranged(&h);
    let bottom = (l.area.x + 10.0, l.area.y + l.area.h - 1.0);
    h.app.drop_hover(WIN, px(bottom.0, bottom.1), DropKind::Tab);
    assert!(ws(&h.app).edge_scroll.is_some(), "scrolling");
    let mut now = Instant::now();
    for _ in 0..1000 {
        now += crate::tabdrag::EDGE_MAX_STEP;
        h.app.edge_scroll(WIN, Some(bottom), now);
    }
    let w = h.app.windows.view(WIN).unwrap();
    let mut rows = sidebar_rows(w, &ws(&h.app).tabs).unwrap();
    rows.retain(|&r| r != tabbar::Row::Tab(5));
    rows.push(tabbar::Row::Tab(12));
    let end = tabbar::scrolled_rows(&w.chrome, Some(&rows), &[], 13, 0.0, 1.0e6);
    assert_eq!(w.tab_scroll, end, "down to the gap after the last row");
    h.app.drag_end(WIN);
}

/// 当前 tab 在收起的组里（收起时它还露着）：轻拖一下、没离开自己那一行就松手，自己组的标题不亮，
/// 顺序不变。拖出窗口再松回自己组的标题上也不挪。
#[test]
#[cfg(target_os = "macos")]
fn letting_go_in_its_own_collapsed_group_moves_nothing() {
    let (mut h, t) = seen_in_groups();
    // 当前 tab 换成 t0（Other：t0 t2，t0 排在 tab 列表最前面）；收起 Other，只露出 t0。
    h.app.tab_select(WIN, t[0]);
    h.app.toggle_group(WIN, 1);
    h.app.render(WIN);
    let (x, y) = tab_center(&h, 0);
    hold_tab_at(&mut h, 0, (x, y + 6.0));
    assert!(ws(&h.app).dragged_tab().is_some(), "dragging");
    let heads = h.app.group_headers(ws(&h.app), Instant::now());
    assert!(
        heads.iter().all(|g| !g.drop_target),
        "its own header stays dark"
    );
    release(&mut h);
    assert_eq!(h.tabs(WIN), t);
    assert_eq!(h.app.overrides.count(), 0);

    tear(&mut h, 0);
    let l = arranged(&h);
    let at = center(l.headers[1]);
    let over = h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab);
    assert_eq!(over, Some(DropAt::Group(Drop::Header(1))));
    assert!(h.app.drop_perform(WIN, px(at.0, at.1), DropKind::Tab));
    h.app.drag_end(WIN);
    assert_eq!(h.tabs(WIN), t, "already in that group");
    assert_eq!(h.app.overrides.count(), 0);
}

/// 侧栏分组时右键菜单的 Close Tabs Below 关看到的、在它下面的 tab：t3 在 tab 列表的最后，但看到的
/// 顺序是 t1 t3 t0 t2，关的是 t0、t2。
#[test]
#[cfg(target_os = "macos")]
fn close_tabs_below_closes_the_rows_below() {
    let (mut h, t) = seen_in_groups();
    assert!(h.app.open_tab_menu(WIN, t[3], (10.0, 10.0)));
    drain(&mut h.app, |_| {});
    h.app
        .context_command(context_menu::id(Item::CloseTabsAfter));
    // 里面有在跑的任务时先问，确认了再关。
    for (id, _, _) in confirms(&mut h.app) {
        h.app.main_message(MainMsg::DialogResult {
            id,
            answer: Answer::Confirm,
        });
    }
    assert_eq!(h.tabs(WIN), [t[1], t[3]]);
}

/// 读回来的 chrome 层（tab 栏、侧栏）的像素。窗口的 surface 读不回像素，换成同样大小的离屏
/// 渲染器再画。
#[cfg(target_os = "macos")]
pub(super) fn chrome_pixels(h: &mut Offscreen) -> Vec<u8> {
    let w = h.app.windows.view_mut(WIN).unwrap();
    if w.renderer.read_offscreen_of(Layer::Chrome).is_none() {
        let mut off = sotty_render::Renderer::new_offscreen(
            w.gpu_ctx.clone(),
            (800, 500),
            2.0,
            crate::setup::render_config(&h.app.config),
            Arc::new(|| {}),
        )
        .unwrap();
        off.add_chrome_layer().unwrap();
        w.renderer = off;
    }
    let w = h.app.windows.view_mut(WIN).unwrap();
    w.chrome_drawn = None;
    h.app.redraw(WIN);
    h.app.render(WIN);
    let r = &h.app.windows.view(WIN).unwrap().renderer;
    r.read_offscreen_of(Layer::Chrome).unwrap().2
}

/// 侧栏和上方的 tab 栏都会分组：换成按状态分组，像素变了；再取消分组，回到原来的像素。比的是
/// 终点，打开减弱动态效果，不滑。
#[test]
#[cfg(target_os = "macos")]
fn ungrouping_restores_the_plain_tab_bar() {
    for placement in [TabPlacement::Top, TabPlacement::Left] {
        let (mut h, _) = window_of(3, placement, GroupBy::None);
        h.app.set_reduce_motion(true);
        let plain = chrome_pixels(&mut h);
        h.app.set_group_by(GroupBy::Status);
        assert!(
            chrome_pixels(&mut h) != plain,
            "{placement:?}: grouped looks plain"
        );
        h.app.set_group_by(GroupBy::None);
        assert!(
            chrome_pixels(&mut h) == plain,
            "{placement:?}: the plain bar changed"
        );
    }
}

/// 分组方式全 app 一个：换了以后每个窗口都重画（另一个窗口的侧栏也要排成组）；没换不重画。
#[test]
#[cfg(target_os = "macos")]
fn changing_the_grouping_redraws_every_window() {
    let mut app = session(&clipboard(), Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    h.app.started = true;
    h.attach(WIN2, 0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    let frames = |app: &mut Session| {
        let mut frames = Vec::new();
        app.take_frames_wanted(&mut frames);
        frames.sort_by_key(|w| w.0);
        frames
    };
    frames(&mut h.app);
    h.app.set_group_by(GroupBy::Status);
    let mut both = [WIN, WIN2];
    both.sort_by_key(|w| w.0);
    assert_eq!(frames(&mut h.app), both);
    h.app.set_group_by(GroupBy::Status);
    assert_eq!(frames(&mut h.app), [], "unchanged");
}

/// 按状态分组的四个 tab：t1、t3 在跑（Working），t0、t2 空闲（Other）。看到的顺序是 t1 t3 t0 t2。
#[cfg(target_os = "macos")]
fn seen_in_groups() -> (Offscreen, Vec<TabId>) {
    seen_in_groups_at(TabPlacement::Left)
}

/// 同 [`seen_in_groups`]，tab 在 `placement`。tab 在上方时窗口宽 1000 pt（2x），4 个 tab 和两个
/// 组标签放得下，不用滚。
#[cfg(target_os = "macos")]
fn seen_in_groups_at(placement: TabPlacement) -> (Offscreen, Vec<TabId>) {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = placement;
    let mut h = if placement == TabPlacement::Top {
        offscreen_at(app, (2000, 500), 2.0)
    } else {
        offscreen(app)
    };
    let tabs: Vec<FakeTab> = (0..4)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    for t in [&tabs[1], &tabs[3]] {
        report(&mut h.app, t.pane, AgentState::Working);
    }
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let t: Vec<TabId> = tabs.iter().map(|t| t.tab).collect();
    assert_eq!(ws(&h.app).seen_tabs(), Some(vec![t[1], t[3], t[0], t[2]]));
    (h, t)
}

/// ⌘ 数字、Show Next Tab、Show Previous Tab 按看到的顺序（§9），到头绕回；收起的组里藏起来的
/// tab 不算。
#[test]
#[cfg(target_os = "macos")]
fn tab_shortcuts_follow_the_rows_in_the_sidebar() {
    let (mut h, t) = seen_in_groups();
    let active = |h: &Offscreen| ws(&h.app).tabs.active().unwrap();
    for (action, want) in [
        (Action::SelectTab(0), t[1]),
        (Action::SelectTab(2), t[0]),
        (Action::SelectLastTab, t[2]),
        (Action::NextTab, t[1]),
        (Action::PrevTab, t[2]),
        (Action::PrevTab, t[0]),
    ] {
        h.app.perform(WIN, action);
        assert_eq!(active(&h), want, "{action:?}");
    }

    // 关掉的不是当前 tab：当前 tab 不变（看到的下一个 t3 不会被选上）。
    h.app.close_tab(t[1]);
    assert_eq!(active(&h), t[0]);

    // 收起 Working：当前 tab t0 不在里面，看到的只剩 t0 t2。
    h.app.render(WIN);
    h.app.toggle_group(WIN, 0);
    h.app.render(WIN);
    assert_eq!(ws(&h.app).seen_tabs(), Some(vec![t[0], t[2]]));
    let commands = WindowCommands {
        session: &h.app,
        win: Some(WIN),
    };
    assert_eq!((commands.tab_count(), commands.shown_tab_count()), (3, 2));
    assert!(crate::commands::When::TabExists(1).holds(&commands));
    assert!(!crate::commands::When::TabExists(2).holds(&commands));
    h.app.perform(WIN, Action::SelectTab(2));
    assert_eq!(active(&h), t[0], "a hidden tab is not counted");
    h.app.perform(WIN, Action::NextTab);
    assert_eq!(active(&h), t[2]);
    h.app.perform(WIN, Action::NextTab);
    assert_eq!(active(&h), t[0], "wraps past the collapsed group");
}

/// 侧栏分组时，关掉、挪走、拖出当前 tab 以后选看到的下一个，没有就上一个；Close Tabs Below 关
/// 看到的、在它下面的。tab 列表自己选的话会是另一个（右边一个，没有就左边一个）。
#[test]
#[cfg(target_os = "macos")]
fn leaving_tabs_hand_over_to_the_next_row() {
    let (mut h, t) = seen_in_groups();
    let active = |h: &Offscreen| ws(&h.app).tabs.active().unwrap();
    assert_eq!(ws(&h.app).seen_after(t[1]), [t[3], t[0], t[2]]);
    assert_eq!(ws(&h.app).seen_after(t[2]), []);

    // 关掉 t3：看到的下一个是 t0（tab 列表会选左边的 t2）。
    h.app.perform(WIN, Action::SelectTab(1));
    assert_eq!(active(&h), t[3]);
    h.app.close_tab(t[3]);
    assert_eq!(active(&h), t[0]);

    // 关掉看到的最后一个 t2：选上一个 t0（tab 列表会选左边的 t1）。
    h.app.render(WIN);
    h.app.perform(WIN, Action::SelectLastTab);
    assert_eq!(active(&h), t[2]);
    h.app.close_tab(t[2]);
    assert_eq!(active(&h), t[0]);

    // 挪到别的窗口：同样选看到的下一个。t1 在 tab 列表里右边是 t2，看到的下一个是 t3。
    let (mut h, t) = seen_in_groups();
    h.app.started = true;
    h.attach(WIN2, 0);
    h.app.tab_select(WIN, t[1]);
    h.app.render(WIN);
    h.app.move_tab(t[1], WIN2, 0);
    assert_eq!(active(&h), t[3]);
    assert_eq!(h.tabs(WIN), [t[0], t[2], t[3]]);
}

/// 从分组的侧栏把当前 tab 拖出窗口：源窗口切到看到的下一个（tab 列表会切到右边一个）。
#[test]
#[cfg(target_os = "macos")]
fn tearing_off_hands_over_to_the_next_row() {
    let (mut h, t) = seen_in_groups();
    let w = h.app.windows.view(WIN).unwrap();
    let l = ws(&h.app).tab_layout(w);
    // t1 是看到的第一个，tab 列表里它右边是 t2，看到的下一个是 t3。
    let r = l.tabs[1].tab;
    let (x, y) = (r.x + 10.0, r.y + 10.0);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    assert_eq!(ws(&h.app).tabs.active(), Some(t[1]));
    h.app.pointer_moved(WIN, px(x, y + 10.0));
    let out = l.bar.x + l.bar.w + crate::tabdrag::TEAR + 1.0;
    h.app.pointer_moved(WIN, px(out, y + 10.0));
    assert!(h.app.system_drag.is_some(), "torn off");
    assert_eq!(ws(&h.app).tabs.active(), Some(t[3]));
    h.app.drag_end(WIN);
}

/// 组变了（换组、收起、展开），指针没动，下面换了一行：悬停跟着换，× 画在指针下面那个 tab 上。
#[test]
#[cfg(target_os = "macos")]
fn hover_follows_the_rows_when_groups_change() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let tabs: Vec<FakeTab> = (0..3)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    for t in &tabs {
        report(&mut h.app, t.pane, AgentState::Working);
    }
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let hovered = |app: &Session| app.windows.view(WIN).unwrap().tab_hover;
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    // 指针停在 b 的 × 上。
    let at = center(l.tabs[1].slot);
    let pos = (f64::from(at.0), f64::from(at.1));
    h.app.pointer_moved(WIN, pos);
    assert_eq!(hovered(&h.app), Some(Hit::Close(1)));

    // b 闲下来，换到 Other：c 补上来。
    report(&mut h.app, tabs[1].pane, AgentState::Idle);
    h.app.render(WIN);
    assert_eq!(hovered(&h.app), h.app.tab_bar_hit(WIN, pos));
    assert_eq!(
        hovered(&h.app),
        Some(Hit::Close(2)),
        "c is under the pointer"
    );

    // 收起 Working（当前 tab c 照样显示）：指针下面换成 Other 的标题。
    h.app.toggle_group(WIN, 0);
    assert_eq!(hovered(&h.app), h.app.tab_bar_hit(WIN, pos));
    assert_ne!(hovered(&h.app), Some(Hit::Close(2)));
    h.app.toggle_group(WIN, 0);
    assert_eq!(hovered(&h.app), Some(Hit::Close(2)), "expanded again");
}

/// 没有 pane 在用的目录不再记项目根：cwd 换了、pane 关了、tab 关了都算。回来时重新找。
#[test]
#[cfg(target_os = "macos")]
fn unused_project_roots_are_forgotten() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let a = open_fake_tab(&mut app, "exec sleep 30", None);
    let a2 = split_fake(&mut app, a.tab, "exec sleep 30");
    let b = open_fake_tab(&mut app, "exec sleep 30", None);
    let dirs: Vec<Arc<std::path::Path>> = ["/w/a", "/w/a2", "/w/b"]
        .iter()
        .map(|d| Arc::from(std::path::Path::new(d)))
        .collect();
    for (pane, dir) in [a.pane, a2.pane, b.pane].into_iter().zip(&dirs) {
        app.panes.get_mut(pane).unwrap().reported_cwd = Some(dir.clone());
        app.roots.sent(dir.clone());
        assert!(app.roots.arrived(dir.clone(), dir.clone()));
    }
    let known = |app: &Session| dirs.iter().map(|d| app.roots.knows(d)).collect::<Vec<_>>();
    assert_eq!(known(&app), [true; 3]);

    // 假内核不报目录：a 的 cwd 变成没有。
    app.pane_cwd_reported(a.pane);
    assert_eq!(known(&app), [false, true, true], "the directory changed");
    app.close_pane(a2.pane);
    assert_eq!(known(&app), [false, false, true], "the pane closed");
    app.close_tab(b.tab);
    assert_eq!(known(&app), [false; 3], "the tab closed");
}

/// pane 在 sub（上面没有 .git）里，关掉；上一层 `git init`；新 tab 回到 sub：重新找，归到上一层。
#[test]
#[cfg(target_os = "macos")]
fn a_project_root_is_found_again_after_its_tab_closed() {
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    let sub = proj.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    h.app.set_group_by(GroupBy::Folder);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    let first = super::events::open_vt_tab(&mut h.app, &osc7_script("", &sub));
    let in_group = |key: GroupKey| {
        move |app: &mut Session| {
            app.sidebar_groups(WIN)
                .is_some_and(|g| g.iter().any(|g| g.key == key))
        }
    };
    let sub_key = GroupKey::Folder(Arc::from(sub.as_path()));
    pump_until(&mut h.app, "sub is a root", in_group(sub_key));
    h.app.close_tab(first);
    std::fs::create_dir(proj.join(".git")).unwrap();
    super::events::open_vt_tab(&mut h.app, &osc7_script("", &sub));
    let proj_key = GroupKey::Folder(Arc::from(proj.as_path()));
    pump_until(&mut h.app, "proj is the root now", in_group(proj_key));
}

/// 一个 tab 有几个 pane 时：按状态取最要紧的（§3），按文件夹看焦点 pane（§4）。
#[test]
#[cfg(unix)]
fn a_split_tab_groups_by_its_panes() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let first = open_fake_tab(&mut app, "exec sleep 30", None);
    let focused = split_fake(&mut app, first.tab, "exec sleep 30");
    assert_eq!(app.panes.focused_id(first.tab), Some(focused.pane));

    // 焦点 pane 空闲，另一个在跑。
    app.set_group_by(GroupBy::Status);
    report(&mut app, first.pane, AgentState::Working);
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![group(GroupKey::Working, &[first.tab])])
    );

    let (a, b): (Arc<std::path::Path>, Arc<std::path::Path>) = (
        Arc::from(std::path::Path::new("/w/a")),
        Arc::from(std::path::Path::new("/w/b")),
    );
    for (pane, dir) in [(first.pane, &a), (focused.pane, &b)] {
        app.panes.get_mut(pane).unwrap().reported_cwd = Some(dir.clone());
        app.roots.sent(dir.clone());
        assert!(app.roots.arrived(dir.clone(), dir.clone()));
    }
    app.set_group_by(GroupBy::Folder);
    assert_eq!(
        app.sidebar_groups(WIN),
        Some(vec![group(GroupKey::Folder(b), &[first.tab])])
    );
}

/// 收起的组标题显示组里最急的状态，不是排在前面的那个；有 tab 进来也不自动展开，个数跟着变。
/// 选中组里藏着的 tab 时只露出这一行。
#[test]
#[cfg(target_os = "macos")]
fn a_collapsed_group_stays_shut_and_shows_the_worst_status() {
    use sotty_agents::{AgentState, BlockedReason};
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let failed = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let asking = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let late = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let here = open_fake_tab(&mut h.app, "exec sleep 30", None);
    report(&mut h.app, failed.pane, AgentState::Error(None));
    let permission = AgentState::Blocked(Some(BlockedReason::Permission));
    report(&mut h.app, asking.pane, permission);
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    h.app.toggle_group(WIN, 0);
    h.app.render(WIN);
    let head = |app: &Session| {
        let heads = app.group_headers(ws(app), Instant::now());
        (
            heads[0].title.clone(),
            heads[0].count,
            heads[0].collapsed,
            heads[0].status,
        )
    };
    let blocked = Some(TabStatus::Blocked(Some(BlockedReason::Permission)));
    assert_eq!(head(&h.app), ("Needs Attention".into(), 2, true, blocked));

    report(&mut h.app, late.pane, AgentState::Error(None));
    h.app.render(WIN);
    assert_eq!(head(&h.app), ("Needs Attention".into(), 3, true, blocked));
    let shown = |app: &Session, tab: TabId| {
        let i = ws(app).tabs.iter().position(|t| t == tab).unwrap();
        ws(app).tab_layout(app.windows.view(WIN).unwrap()).tabs[i]
            .tab
            .h
            > 0.0
    };
    assert!(!shown(&h.app, late.tab), "not expanded");

    // 选中藏着的 tab（点通知）：只露出它。
    h.app.tab_select(WIN, asking.tab);
    h.app.render(WIN);
    assert!(shown(&h.app, asking.tab));
    assert!(!shown(&h.app, failed.tab) && !shown(&h.app, late.tab));
    assert!(head(&h.app).2, "still collapsed");
    assert!(shown(&h.app, here.tab));
}

/// 点开 Needs Attention 里没看过的 Done：看过了，马上换到 Other（§5 不加例外）。
#[test]
#[cfg(target_os = "macos")]
fn a_done_tab_moves_as_soon_as_it_is_seen() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let done = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let here = open_fake_tab(&mut h.app, "exec sleep 30", None);
    report(&mut h.app, done.pane, AgentState::Done);
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::NeedsAttention, &[done.tab]),
            group(GroupKey::Other, &[here.tab]),
        ])
    );
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    click_at(&mut h.app, center(l.tabs[0].tab));
    assert_eq!(ws(&h.app).tabs.active(), Some(done.tab));
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![group(GroupKey::Other, &[done.tab, here.tab])])
    );
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    assert_eq!(l.headers.len(), 1, "Needs Attention is gone");
}

/// 换组、收起以后侧栏的滚动位置不动，活动 tab 滑出露出来的地方也不跟着滚（§5）。之后换了活动
/// tab，照样露出它。
#[test]
#[cfg(target_os = "macos")]
fn regrouping_keeps_the_scroll_position() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 300), 1.0);
    let tabs: Vec<FakeTab> = (0..14)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    h.app.sync_tab_scroll(WIN);
    let last = tabs.len() - 1;
    let shown = |app: &Session, i: usize| {
        let l = ws(app).tab_layout(app.windows.view(WIN).unwrap());
        visible_in(l.area, l.tabs[i].tab)
    };
    let scroll = |app: &Session| app.windows.view(WIN).unwrap().tab_scroll;
    assert!(shown(&h.app, last));
    let before = scroll(&h.app);
    assert!(before > 0.0, "scrolled down");

    // 活动 tab 开始跑：Working 排第一，它到了最上面，滚动位置不动。
    report(&mut h.app, tabs[last].pane, AgentState::Working);
    h.app.render(WIN);
    h.app.sync_tab_scroll(WIN);
    assert_eq!(scroll(&h.app), before, "the sidebar does not follow it");
    assert!(!shown(&h.app, last), "moved to the top, out of view");

    // 收起 Working：活动 tab 那一行照样显示，也不滚。
    h.app.toggle_group(WIN, 0);
    h.app.render(WIN);
    h.app.sync_tab_scroll(WIN);
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    assert!(l.tabs[last].tab.h > 0.0, "the active row stays");
    assert_eq!(scroll(&h.app), before);

    // 换了活动 tab：照旧露出。每轮事件都会同步一次滚动位置（`sync_tab_scroll`）。
    h.app.switch_tab(WIN, |t| {
        t.select_index(0);
    });
    h.app.sync_tab_scroll(WIN);
    h.app.switch_tab(WIN, |t| {
        t.select_index(last);
    });
    h.app.render(WIN);
    assert!(shown(&h.app, last), "revealed after switching tabs");
}

/// 14 个分组的 tab，活动 tab 是 `active`：先露出它，再让它开始跑、挪到最上面的 Working 组，
/// 侧栏不跟着滚，它出了露出区。
#[cfg(target_os = "macos")]
fn active_moved_out_of_view(active: usize) -> (Offscreen, Vec<FakeTab>) {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 300), 1.0);
    let tabs: Vec<FakeTab> = (0..14)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    h.app.set_group_by(GroupBy::Status);
    h.app.switch_tab(WIN, |t| {
        t.select_index(active);
    });
    h.app.render(WIN);
    h.app.sync_tab_scroll(WIN);
    assert!(active_shown(&h.app));
    report(&mut h.app, tabs[active].pane, AgentState::Working);
    h.app.render(WIN);
    h.app.sync_tab_scroll(WIN);
    assert!(!active_shown(&h.app), "moved to the top, out of view");
    (h, tabs)
}

#[cfg(target_os = "macos")]
fn active_shown(app: &Session) -> bool {
    let w = ws(app);
    let l = w.tab_layout(app.windows.view(WIN).unwrap());
    visible_in(l.area, l.tabs[w.tabs.active_index()].tab)
}

/// 换组以后不跟着活动 tab 滚，但 tab 数变了（关掉别的 tab），照旧露出活动 tab。
#[test]
#[cfg(target_os = "macos")]
fn closing_another_tab_reveals_the_active_tab_after_a_regroup() {
    let (mut h, tabs) = active_moved_out_of_view(10);
    h.app.close_tab(tabs[13].tab);
    assert_eq!(ws(&h.app).tabs.active_index(), 10, "the same index");
    h.app.render(WIN);
    assert!(active_shown(&h.app));
}

/// 换组以后不跟着活动 tab 滚，但窗口布局变了（改了窗口高度），照旧露出活动 tab。
#[test]
#[cfg(target_os = "macos")]
fn resizing_reveals_the_active_tab_after_a_regroup() {
    let (mut h, _tabs) = active_moved_out_of_view(13);
    h.app.resize_view(WIN, (1000.0, 280.0), 1.0);
    assert!(active_shown(&h.app));
}

/// 滚到底以后收起一个组，能滚的长度变短了。往上滚一格，侧栏马上动，不先抵掉收起时多出来的那段。
#[test]
#[cfg(target_os = "macos")]
fn scrolling_up_after_collapsing_moves_at_once() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 400), 1.0);
    let tabs: Vec<FakeTab> = (0..24)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    for t in &tabs[..8] {
        report(&mut h.app, t.pane, AgentState::Working);
    }
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let side = h.app.windows.view(WIN).unwrap().chrome.tab_strip;
    // 缩放是 1，逻辑 pt 就是物理像素。
    let at = (
        f64::from(side.x + side.w / 2.0),
        f64::from(side.y + side.h / 2.0),
    );
    let wheel = |app: &mut Session, y: f64| {
        app.tab_wheel(WIN, at, crate::mouse::ScrollDelta::Pixels { x: 0.0, y });
        app.render(WIN);
    };
    let last_y = |app: &Session| {
        let l = ws(app).tab_layout(app.windows.view(WIN).unwrap());
        l.tabs[tabs.len() - 1].tab.y
    };
    wheel(&mut h.app, -1.0e5);
    assert_eq!(
        h.app.sidebar_groups(WIN).unwrap()[0].key,
        GroupKey::Working,
        "Working is first"
    );
    h.app.toggle_group(WIN, 0);
    h.app.render(WIN);
    let before = last_y(&h.app);
    wheel(&mut h.app, f64::from(tabbar::ROW_HEIGHT));
    assert_eq!(last_y(&h.app), before + tabbar::ROW_HEIGHT);
}

/// 换组时 tab 滑过去，组标题淡入淡出：滑的时候每帧要下一帧，放完不再要帧（空闲时不唤醒）。
/// 打开减弱动态效果时直接到位，不要帧。
#[test]
#[cfg(target_os = "macos")]
fn regrouping_slides_and_then_stops_asking_for_frames() {
    use sotty_agents::AgentState;
    let (mut h, tabs) = window_of(3, TabPlacement::Left, GroupBy::Status);
    // 时钟定住：两次 render 之间隔多久都还在滑（机器忙时隔过 DURATION 会滑完）。
    let start = Instant::now();
    h.app.clock = Some(start);
    let pane = |app: &Session, t: TabId| app.panes.focused_id(t).unwrap();
    let frames = |app: &mut Session| {
        let mut frames = Vec::new();
        app.take_frames_wanted(&mut frames);
        frames
    };
    frames(&mut h.app);
    let p0 = pane(&h.app, tabs[0]);
    report(&mut h.app, p0, AgentState::Working);
    h.app.render(WIN);
    assert!(ws(&h.app).tab_slide.moving(), "t0 slides into Working");
    // 画的是滑动这一帧的组标题：Working 刚出现，从透明开始。
    let model = h.app.tab_bar_model(ws(&h.app));
    let titles: Vec<_> = model
        .groups
        .iter()
        .map(|g| (g.title.as_str(), g.fade))
        .collect();
    assert_eq!(titles, [("Working", 0.0), ("Other", 1.0)]);
    assert_eq!(frames(&mut h.app), [WIN]);
    h.app.render(WIN);
    assert_eq!(frames(&mut h.app), [WIN], "the next frame of the slide");
    // 时钟走过 DURATION：滑动按时钟算，到点就落地。
    h.app.clock = Some(start + crate::tab_slide::DURATION);
    h.app.render(WIN);
    assert!(!ws(&h.app).tab_slide.moving());
    assert_eq!(frames(&mut h.app), [], "landed: no more frames");
    h.app.render(WIN);
    assert_eq!(frames(&mut h.app), []);

    h.app.set_reduce_motion(true);
    frames(&mut h.app);
    report(&mut h.app, p0, AgentState::Idle);
    h.app.render(WIN);
    assert!(!ws(&h.app).tab_slide.moving(), "t0 leaves Working in place");
    // 报状态时要的那一帧已经画了。
    frames(&mut h.app);
    h.app.render(WIN);
    assert_eq!(frames(&mut h.app), []);
}

/// 组的列表没变、只有一个 tab 换了组：也滑。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_changing_groups_alone_slides() {
    use sotty_agents::AgentState;
    let (mut h, t) = seen_in_groups();
    // Working 是 t1 t3，Other 是 t0 t2。t0 开始跑，进 Working，两个组都还在。
    let p0 = h.app.panes.focused_id(t[0]).unwrap();
    report(&mut h.app, p0, AgentState::Working);
    h.app.render(WIN);
    let groups = h.app.sidebar_groups(WIN).unwrap();
    assert_eq!(groups.len(), 2);
    assert!(ws(&h.app).tab_slide.moving());
}

/// 侧栏分组时就地改名：按画出来的行滚，露出要改名的 tab。
#[test]
#[cfg(target_os = "macos")]
fn renaming_reveals_the_row_in_the_grouped_sidebar() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 300), 1.0);
    let tabs: Vec<FakeTab> = (0..14)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    // t0 空闲，排在最后一行；其余在跑。
    for t in &tabs[1..] {
        report(&mut h.app, t.pane, AgentState::Working);
    }
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    h.app.sync_tab_scroll(WIN);
    edits(&mut h.app);
    let first = |app: &Session| {
        let l = ws(app).tab_layout(app.windows.view(WIN).unwrap());
        (l.area, l.tabs[0].title)
    };
    let (area, title) = first(&h.app);
    assert!(!visible_in(area, title), "the last row is scrolled away");
    h.app.begin_rename(tabs[0].tab);
    let (area, title) = first(&h.app);
    assert!(visible_in(area, title), "scrolled into view");
    match edits(&mut h.app).as_slice() {
        [Edit::Begin(_, rect, ..)] => assert_eq!(*rect, title),
        other => panic!("{other:?}"),
    }
}

/// 只有组标题变了（按文件夹分组时项目根换了，行不变）：chrome 层也重建。
#[test]
#[cfg(target_os = "macos")]
fn a_header_change_alone_rebuilds_the_chrome_layer() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let cwd: Arc<std::path::Path> = Arc::from(std::path::Path::new("/w/proj/sub"));
    h.app.panes.get_mut(tab.pane).unwrap().reported_cwd = Some(cwd.clone());
    let found = |app: &mut Session, root: &str| {
        app.roots.retain(|_| false);
        app.roots.sent(cwd.clone());
        assert!(
            app.roots
                .arrived(cwd.clone(), Arc::from(std::path::Path::new(root)))
        );
        app.redraw(WIN);
        app.render(WIN);
    };
    h.app.set_group_by(GroupBy::Folder);
    found(&mut h.app, "/w/proj/sub");
    let drawn = |app: &Session| {
        let key = app.windows.view(WIN).unwrap().tab_bar.as_ref().unwrap();
        (key.rows.clone(), key.groups.clone())
    };
    let (rows, before) = drawn(&h.app);
    assert_eq!(before, h.app.group_headers(ws(&h.app), Instant::now()));

    found(&mut h.app, "/w/proj");
    let (same_rows, after) = drawn(&h.app);
    assert_eq!(same_rows, rows, "the rows did not change");
    assert_ne!(after[0].title, before[0].title);
    assert_eq!(after, h.app.group_headers(ws(&h.app), Instant::now()));
}

/// 侧栏正在滑（展开到一半）时组变了：重新算的悬停按终点的布局，和点击一致。
#[test]
#[cfg(target_os = "macos")]
fn regrouping_mid_slide_hovers_by_the_final_layout() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let tabs: Vec<FakeTab> = (0..3)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    for t in &tabs {
        report(&mut h.app, t.pane, AgentState::Working);
    }
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let at = center(l.tabs[2].slot);
    let pos = (f64::from(at.0), f64::from(at.1));
    h.app.pointer_moved(WIN, pos);
    ws_mut(&mut h.app).sidebar_anim = Some(crate::sidebar_anim::SidebarAnim::starting_at(
        0.3,
        true,
        Instant::now(),
    ));
    report(&mut h.app, tabs[1].pane, AgentState::Idle);
    h.app.render(WIN);
    assert!(ws(&h.app).sidebar_anim.is_some(), "still sliding");
    let hovered = h.app.windows.view(WIN).unwrap().tab_hover;
    assert_eq!(hovered, h.app.tab_bar_hit(WIN, pos));
    assert_eq!(
        hovered,
        Some(Hit::Header(1)),
        "Other's header moved up under it"
    );
}

/// 拖着 tab 时组变了：不显示悬停，也不为重新算悬停多要一帧（拖动本身指针不动就不重画）。状态
/// 都用不动的图标（Working 的转圈每帧都要重画）。
#[test]
#[cfg(target_os = "macos")]
fn regrouping_while_dragging_leaves_the_hover_alone() {
    use sotty_agents::{AgentState, BlockedReason};
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let tabs: Vec<FakeTab> = (0..3)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None))
        .collect();
    let blocked = AgentState::Blocked(Some(BlockedReason::Permission));
    report(&mut h.app, tabs[0].pane, blocked.clone());
    report(&mut h.app, tabs[1].pane, blocked);
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    // Needs Attention 是 t0 t1。按住 t0 拖一点（没出组）。
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let (x, y) = center(l.tabs[0].tab);
    h.app.pointer_moved(WIN, (f64::from(x), f64::from(y)));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    h.app.pointer_moved(WIN, (f64::from(x), f64::from(y + 6.0)));
    assert!(ws(&h.app).dragged_tab().is_some());
    // 拖起来时别的 tab 滑开（150 ms），滑完就不再要帧。
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        h.app.take_frames_wanted(&mut Vec::new());
        h.app.render(WIN);
        let mut frames = Vec::new();
        h.app.take_frames_wanted(&mut frames);
        if frames.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "still sliding");
        std::thread::sleep(Duration::from_millis(20));
    }
    // t1 在 t0 下面换组再换回来，t0 那一行不动。换组本身会滑、要帧，这里只看悬停：不滑。
    h.app.set_reduce_motion(true);
    for state in [AgentState::Idle, AgentState::Error(None)] {
        report(&mut h.app, tabs[1].pane, state.clone());
        h.app.take_frames_wanted(&mut Vec::new());
        h.app.render(WIN);
        assert_eq!(h.app.windows.view(WIN).unwrap().tab_hover, None);
        let mut frames = Vec::new();
        h.app.take_frames_wanted(&mut frames);
        assert_eq!(frames, Vec::<WindowId>::new(), "{state:?}");
    }
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
}

/// tab 在上方时也分组：每组前面一个组标签，宽度是画帧前量好的；从左往右按组排。点组标签收起，
/// 组里别的 tab 藏起来，标签加上个数变宽；再点展开。侧栏不量组标签。
#[test]
#[cfg(target_os = "macos")]
fn the_top_bar_groups_behind_labels() {
    let (mut h, t) = seen_in_groups_at(TabPlacement::Top);
    let layout = |app: &Session| ws(app).tab_layout(app.windows.view(WIN).unwrap());
    let labels = |app: &Session| app.windows.view(WIN).unwrap().group_labels.clone();
    let l = layout(&h.app);
    assert!(!l.vertical);
    assert_eq!(labels(&h.app).len(), 2);
    assert_eq!(
        l.headers.iter().map(|r| r.w).collect::<Vec<_>>(),
        labels(&h.app)
    );
    // Working 的标签、t1、t3，Other 的标签、t0、t2。
    let x = |i: usize| l.tabs[i].tab.x;
    assert!(l.headers[0].x < x(1) && x(1) < x(3) && x(3) < l.headers[1].x);
    assert!(l.headers[1].x < x(0) && x(0) < x(2));
    assert_eq!(ws(&h.app).seen_tabs(), Some(vec![t[1], t[3], t[0], t[2]]));
    // ⌘ 数字按看到的顺序。
    let active = |h: &Offscreen| ws(&h.app).tabs.active().unwrap();
    h.app.perform(WIN, Action::SelectTab(2));
    assert_eq!(active(&h), t[0]);
    h.app.perform(WIN, Action::SelectTab(1));
    assert_eq!(active(&h), t[3]);

    // 当前 tab t3 在 Working；收起 Other。
    let open = labels(&h.app)[1];
    let (cx, cy) = center(l.headers[1]);
    click_at(&mut h.app, (cx * 2.0, cy * 2.0));
    h.app.render(WIN);
    let l = layout(&h.app);
    assert_eq!(
        (l.tabs[0].tab.w, l.tabs[2].tab.w),
        (0.0, 0.0),
        "Other is collapsed"
    );
    assert!(labels(&h.app)[1] > open, "the count widens the label");
    let (cx, cy) = center(l.headers[1]);
    click_at(&mut h.app, (cx * 2.0, cy * 2.0));
    h.app.render(WIN);
    let l = layout(&h.app);
    assert!((0..4).all(|i| l.tabs[i].tab.w > 0.0), "expanded again");
    assert_eq!(labels(&h.app)[1], open);

    let (h, _) = seen_in_groups();
    assert!(h.app.windows.view(WIN).unwrap().group_labels.is_empty());
}

/// tab 在上方时拖动排序和侧栏一样按组放（§6）：拖到别的组记一条覆盖，组内拖只改顺序；落点按
/// x 算。
#[test]
#[cfg(target_os = "macos")]
fn dragging_in_the_top_bar_follows_the_groups() {
    let (mut h, t) = seen_in_groups_at(TabPlacement::Top);
    // t0 在 Other，拖到 Working 的 t3 上：插在 t1 后面，空位就是 t3 原来那一格。
    let old = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    hold_tab_on(&mut h, 0, 3);
    assert_eq!(ws(&h.app).tab_drop_slot(None), Some(old.tabs[3].tab));
    release(&mut h);
    assert_eq!(h.tabs(WIN), [t[1], t[0], t[2], t[3]]);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[1], t[0], t[3]]),
            group(GroupKey::Other, &[t[2]]),
        ])
    );
    assert_eq!(h.app.overrides.count(), 1);

    // 组内：t1 拖到 t3 上，排到 t3 后面。
    hold_tab_on(&mut h, 0, 3);
    release(&mut h);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[0], t[3], t[1]]),
            group(GroupKey::Other, &[t[2]]),
        ])
    );
    assert_eq!(h.app.overrides.count(), 1);

    // 中点按被拖 tab 自己的宽度算：t0 的中点刚过 t3 的左边，往右拖越过起点就算越过了 t3。
    let i = |h: &Offscreen, tab| h.tabs(WIN).iter().position(|&x| x == tab).unwrap();
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let r = l.tabs[i(&h, t[3])].tab;
    let (_, y) = center(r);
    let from = i(&h, t[0]);
    hold_tab_at(&mut h, from, (r.x + 0.1 * r.w, y));
    release(&mut h);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[3], t[0], t[1]]),
            group(GroupKey::Other, &[t[2]]),
        ]),
        "past the left edge of t3"
    );
}

/// tab 在上方分组时收系统拖动：经过时按组找落点，指针到右端时自动滚动，取消了顺序不变。
#[test]
#[cfg(target_os = "macos")]
fn the_grouped_top_bar_takes_drops() {
    let (mut h, t) = window_of(12, TabPlacement::Top, GroupBy::Status);
    h.app.tab_select(WIN, t[0]);
    h.app.render(WIN);
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let (x, y) = center(l.tabs[0].tab);
    tear(&mut h, 0);
    let over = h.app.drop_hover(WIN, px(x + 10.0, y), DropKind::Tab);
    assert!(matches!(over, Some(DropAt::Group(_))), "{over:?}");
    // 落点沿 x 找：拖出去的 t0 收起以后，指针在原来 t2 的中点左边一点，越过了两个 tab 的中线。
    let (x2, _) = center(l.tabs[2].tab);
    let over = h.app.drop_hover(WIN, px(x2 - 10.0, y), DropKind::Tab);
    assert_eq!(over, Some(DropAt::Group(Drop::Row { group: 0, at: 2 })));
    let end = (l.area.x + l.area.w - 1.0, l.area.y + 10.0);
    h.app.drop_hover(WIN, px(end.0, end.1), DropKind::Tab);
    assert!(ws(&h.app).edge_scroll.is_some(), "scrolling");
    h.app.drag_end(WIN);
    assert_eq!(h.tabs(WIN), t);
}

/// 按状态分组、tab 在上方、宽到右边留空白的窗口，三个空闲的 tab。指针停在加号右边的空白上
/// （不在哪个 tab 或按钮上，进出它不换悬停，不会因此重画），t0 开始干活：组冻结着，不换。
/// 返回空白处的位置。
#[cfg(target_os = "macos")]
fn held_top_bar() -> (Offscreen, Vec<TabId>, (f32, f32)) {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Top;
    let mut h = offscreen_at(app, (2400, 500), 2.0);
    let t: Vec<TabId> = (0..3)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab)
        .collect();
    h.app.set_group_by(GroupBy::Status);
    h.app.render(WIN);
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let idle = (l.plus.x + l.plus.w + 20.0, l.bar.y + l.bar.h / 2.0);
    assert_eq!(h.app.tab_bar_hit(WIN, px(idle.0, idle.1)), None);
    h.app.pointer_moved(WIN, px(idle.0, idle.1));
    let p0 = h.app.panes.focused_id(t[0]).unwrap();
    report(&mut h.app, p0, AgentState::Working);
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![group(GroupKey::Other, &t)])
    );
    (h, t, idle)
}

/// 按状态分组、tab 在上方时，指针停在 tab 条上不换组（§15）：状态图标照常换，新开的 tab 马上
/// 进它的组、之后也不换，键盘按冻结的顺序走。指针离开 tab 条就重画，按新的状态重排，滑过去。
#[test]
#[cfg(target_os = "macos")]
fn the_top_bar_holds_groups_under_the_pointer() {
    use sotty_agents::AgentState;
    let (mut h, t, idle) = held_top_bar();
    let model = h.app.tab_bar_model(ws(&h.app));
    assert_eq!(model.tabs[0].status, Some(TabStatus::Working), "the icon");
    assert!(!ws(&h.app).tab_slide.moving());

    let t3 = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    report(&mut h.app, t3.pane, AgentState::Working);
    h.app.render(WIN);
    let t3 = t3.tab;
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![group(GroupKey::Other, &[t[0], t[1], t[2], t3])]),
        "a new tab joins its group at once and stays"
    );
    assert_eq!(ws(&h.app).seen_tabs(), Some(vec![t[0], t[1], t[2], t3]));

    h.app.take_frames_wanted(&mut Vec::new());
    // 网格中间：离 pane 的上沿远，抓手不出来，不会因此重画。
    h.app.pointer_moved(WIN, px(idle.0, 200.0));
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);
    assert_eq!(frames, [WIN], "leaving the bar asks for a frame");
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[0], t3]),
            group(GroupKey::Other, &[t[1], t[2]]),
        ])
    );
    assert!(
        ws(&h.app).tab_slide.moving(),
        "t0 and t3 slide into Working"
    );
}

/// 冻结的组在指针离开窗口、窗口失焦时解冻；拖动中一直冻结，拖完解冻，别的窗口也一样（§15）。
#[test]
#[cfg(target_os = "macos")]
fn held_groups_thaw_when_the_pointer_or_focus_leaves() {
    use sotty_agents::AgentState;
    let thawed = |h: &mut Offscreen, t: &[TabId]| {
        let mut frames = Vec::new();
        h.app.take_frames_wanted(&mut frames);
        assert_eq!(frames, [WIN]);
        h.app.render(WIN);
        assert_eq!(
            h.app.sidebar_groups(WIN),
            Some(vec![
                group(GroupKey::Working, &[t[0]]),
                group(GroupKey::Other, &[t[1], t[2]]),
            ])
        );
    };
    for leave in [
        |app: &mut Session| app.pointer_left(WIN),
        |app: &mut Session| app.focus_changed(WIN, false),
    ] {
        let (mut h, t, _) = held_top_bar();
        h.app.take_frames_wanted(&mut Vec::new());
        leave(&mut h.app);
        thawed(&mut h, &t);
    }

    // 从这个窗口拖出去：指针不在 tab 条上，拖动中照样冻结。
    let (mut h, t, _) = held_top_bar();
    tear(&mut h, 1);
    assert!(
        h.app.holds_groups(WIN),
        "the pointer is off the bar, the drag holds"
    );
    let p2 = h.app.panes.focused_id(t[2]).unwrap();
    report(&mut h.app, p2, AgentState::Working);
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN).unwrap().len(),
        1,
        "held while dragging"
    );
    h.app.take_frames_wanted(&mut Vec::new());
    h.app.drag_end(WIN);
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);
    assert_eq!(frames, [WIN]);
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[0], t[2]]),
            group(GroupKey::Other, &[t[1]]),
        ])
    );

    // 从别的窗口拖过来再拖走：这个窗口一直冻结，拖完也要一帧。
    let (mut h, t, _) = held_top_bar();
    h.app.pointer_left(WIN);
    h.app.render(WIN);
    h.app.started = true;
    h.attach(WIN2, 0);
    let a = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None).tab;
    open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    drain(&mut h.app, |_| {});
    h.app.start_system_drag(WIN2, Dragged::Tab(a));
    h.app.render(WIN);
    let p1 = h.app.panes.focused_id(t[1]).unwrap();
    report(&mut h.app, p1, AgentState::Working);
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[0]]),
            group(GroupKey::Other, &[t[1], t[2]]),
        ]),
        "held while another window drags"
    );
    h.app.take_frames_wanted(&mut Vec::new());
    h.app.drag_end(WIN2);
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);
    assert!(frames.contains(&WIN), "{frames:?}");
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[0], t[1]]),
            group(GroupKey::Other, &[t[2]]),
        ])
    );
}

/// 在 tab 上按下、没拖起来就滑出了 tab 条：按着时照样冻结，松开才解冻（§15）。
#[test]
#[cfg(target_os = "macos")]
fn a_press_on_the_top_bar_holds_until_release() {
    use sotty_agents::AgentState;
    let (mut h, t, _) = held_top_bar();
    h.app.pointer_left(WIN);
    h.app.render(WIN);
    let l = ws(&h.app).tab_layout(h.app.windows.view(WIN).unwrap());
    let r = l.tabs[1].tab;
    let bottom = r.y + r.h - 1.0;
    h.app.pointer_moved(WIN, px(r.x + 10.0, bottom));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    // 往下挪 2 pt，出了 tab 条，没到拖动的阈值。
    h.app.pointer_moved(WIN, px(r.x + 10.0, bottom + 2.0));
    assert!(h.app.holds_groups(WIN), "the press holds");
    let p2 = h.app.panes.focused_id(t[2]).unwrap();
    report(&mut h.app, p2, AgentState::Working);
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[0]]),
            group(GroupKey::Other, &[t[1], t[2]]),
        ])
    );
    h.app.take_frames_wanted(&mut Vec::new());
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    let mut frames = Vec::new();
    h.app.take_frames_wanted(&mut frames);
    assert_eq!(frames, [WIN], "the release thaws");
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[0], t[2]]),
            group(GroupKey::Other, &[t[1]]),
        ])
    );
}

/// 组标签的宽度量一次以后照用（`View::label_widths`），内容没变不再量；换了字体（tab 栏要重建）
/// 重新量。用一份"旧字体量出来"的宽度代替真的旧字体：系统 UI 字体不跟着配置变。
#[test]
#[cfg(target_os = "macos")]
fn group_label_widths_last_until_the_fonts_change() {
    let (mut h, _) = window_of(3, TabPlacement::Top, GroupBy::Status);
    let measured = h.app.windows.view(WIN).unwrap().group_labels.clone();
    assert_eq!(measured.len(), 1);
    let headers = h.app.group_headers(ws(&h.app), Instant::now());
    let w = h.app.windows.view_mut(WIN).unwrap();
    w.label_widths.clear();
    w.label_widths.widths(&headers, |_| 99.0);
    for frame in 0..2 {
        h.app.redraw(WIN);
        h.app.render(WIN);
        assert_eq!(
            h.app.windows.view(WIN).unwrap().group_labels,
            [99.0],
            "unchanged labels are not measured again (frame {frame})"
        );
    }
    h.app.fonts_changed(WIN);
    h.app.render(WIN);
    assert_eq!(h.app.windows.view(WIN).unwrap().group_labels, measured);
}

/// 别的窗口里的系统拖动（拖 tab 或 pane）让这个窗口冻结；源窗口关掉或者被前端释放，拖的东西
/// 跟着没了，这个窗口要一帧、解冻，不等永远不会来的 drag_end（§15）。
#[test]
#[cfg(target_os = "macos")]
fn a_closed_drag_source_stops_holding_groups() {
    use sotty_agents::AgentState;
    let gone: [fn(&mut Session); 2] = [|app| app.close_window(WIN2), |app| app.detach_window(WIN2)];
    for (k, gone) in gone.into_iter().enumerate() {
        let (mut h, t, _) = held_top_bar();
        h.app.pointer_left(WIN);
        h.app.render(WIN);
        h.app.started = true;
        h.attach(WIN2, 0);
        let a = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
        open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
        // 第三个窗口也冻结着：解冻要看每个窗口，不只是第一个。
        h.attach(WIN3, 0);
        let c = open_fake_tab_in(&mut h.app, WIN3, "exec sleep 30", None);
        drain(&mut h.app, |_| {});
        let item = if k == 0 {
            Dragged::Pane(a.pane)
        } else {
            Dragged::Tab(a.tab)
        };
        h.app.start_system_drag(WIN2, item);
        assert!(h.app.holds_groups(WIN), "{item:?} holds");
        h.app.render(WIN);
        h.app.render(WIN3);
        let p1 = h.app.panes.focused_id(t[1]).unwrap();
        report(&mut h.app, p1, AgentState::Working);
        report(&mut h.app, c.pane, AgentState::Working);
        h.app.render(WIN);
        h.app.render(WIN3);
        assert_eq!(h.app.sidebar_groups(WIN3).unwrap()[0].key, GroupKey::Other);
        assert_eq!(h.app.sidebar_groups(WIN).unwrap().len(), 2, "held");
        assert_eq!(
            h.app.sidebar_groups(WIN).unwrap()[1],
            group(GroupKey::Other, &[t[1], t[2]])
        );
        h.app.take_frames_wanted(&mut Vec::new());
        gone(&mut h.app);
        assert!(!h.app.holds_groups(WIN), "case {k}");
        let mut frames = Vec::new();
        h.app.take_frames_wanted(&mut frames);
        assert!(frames.contains(&WIN), "case {k}: {frames:?}");
        assert!(frames.contains(&WIN3), "case {k}: {frames:?}");
        h.app.render(WIN);
        assert_eq!(
            h.app.sidebar_groups(WIN),
            Some(vec![
                group(GroupKey::Working, &[t[0], t[1]]),
                group(GroupKey::Other, &[t[2]]),
            ]),
            "case {k}"
        );
    }
}

/// 只在按状态分组、tab 在上方时冻结：tab 在侧栏、按项目分组时指针在 tab 栏上也不冻结。
#[test]
#[cfg(target_os = "macos")]
fn only_the_top_bar_by_status_holds_groups() {
    use sotty_agents::AgentState;
    let (mut h, t) = window_of(3, TabPlacement::Left, GroupBy::Status);
    let (x, y) = tab_center(&h, 1);
    h.app.pointer_moved(WIN, px(x, y));
    assert!(!h.app.holds_groups(WIN));
    let p0 = h.app.panes.focused_id(t[0]).unwrap();
    report(&mut h.app, p0, AgentState::Working);
    h.app.render(WIN);
    assert_eq!(
        h.app.sidebar_groups(WIN),
        Some(vec![
            group(GroupKey::Working, &[t[0]]),
            group(GroupKey::Other, &[t[1], t[2]]),
        ])
    );

    let (mut h, _) = window_of(3, TabPlacement::Top, GroupBy::Folder);
    let (x, y) = tab_center(&h, 1);
    h.app.pointer_moved(WIN, px(x, y));
    assert!(!h.app.holds_groups(WIN));
    h.app.set_group_by(GroupBy::Status);
    assert!(h.app.holds_groups(WIN));
}
