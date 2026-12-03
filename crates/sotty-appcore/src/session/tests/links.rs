//! 认出来的网址和路径接到悬停、⌘点击、右键菜单和打开上（`docs/design/url-detect.md` §6）。打开
//! 不真的调 `open`：测试构建里 `launch_path` 只记下路径。

use std::path::Path;

use super::events::open_vt_tab;
use super::*;
use crate::pane::HoveredLink;
use crate::url_detect::{DetectedLink, LinkKind};

fn launched() -> Vec<PathBuf> {
    LAUNCHED_PATHS.with(|l| std::mem::take(&mut *l.borrow_mut()))
}

/// 活动 pane 第 `row` 行第 `col` 列那格的中心（物理像素）。
#[cfg(target_os = "macos")]
fn cell_px(app: &Session, col: u16, row: u16) -> (f64, f64) {
    let tab = app.active_tab(WIN).unwrap();
    let g = app
        .pane_geom(WIN, app.panes.focused_id(tab).unwrap())
        .unwrap();
    (
        f64::from(g.origin.0) + (f64::from(col) + 0.5) * f64::from(g.cell.0),
        f64::from(g.origin.1) + (f64::from(row) + 0.5) * f64::from(g.cell.1),
    )
}

/// 一直画，直到第 0 行第 `col` 列认出了链接（认链接是在画的时候）。
#[cfg(target_os = "macos")]
fn wait_for_link(h: &mut Offscreen, col: u16) -> HoveredLink {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        h.app.frame(WIN);
        let at = cell_px(&h.app, col, 0);
        if let Some((_, link)) = h.app.link_under(WIN, at) {
            return link;
        }
        assert!(Instant::now() < deadline, "timed out waiting for a link");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn detected(kind: LinkKind, target: &str) -> DetectedLink {
    DetectedLink {
        id: 1,
        kind,
        target: target.into(),
        base: None,
    }
}

#[test]
fn detected_links_open_as_files_or_links() {
    let home = Path::new("/Users/someone");
    let open = |kind, target| detected_open(&detected(kind, target), Some(home));
    assert_eq!(
        open(LinkKind::Path, "~/shots/a\\ b.png"),
        DetectedOpen::Path("/Users/someone/shots/a b.png".into())
    );
    assert_eq!(
        open(LinkKind::Path, "/tmp/a.png"),
        DetectedOpen::Path("/tmp/a.png".into())
    );
    // 不知道 home 在哪：`~/` 的不开，绝对路径照开。
    assert_eq!(
        detected_open(&detected(LinkKind::Path, "~/a.png"), None),
        DetectedOpen::Refuse
    );
    assert_eq!(
        detected_open(&detected(LinkKind::Path, "/tmp/a.png"), None),
        DetectedOpen::Path("/tmp/a.png".into())
    );
    // 识别时查过扩展名，这里再查一次：不在清单里的不当路径开。
    assert_eq!(
        open(LinkKind::Path, "/System/Applications/Calculator.app"),
        DetectedOpen::Refuse
    );
    assert_eq!(open(LinkKind::Path, "~/run.command"), DetectedOpen::Refuse);
    // 本机的 `file://`，扩展名在清单里：当路径，百分号解开。
    assert_eq!(
        open(LinkKind::Url, "file:///tmp/a%20b.PNG"),
        DetectedOpen::Path("/tmp/a b.PNG".into())
    );
    assert_eq!(
        open(LinkKind::Url, "FILE://localhost/tmp/a.pdf"),
        DetectedOpen::Path("/tmp/a.pdf".into())
    );
    // 别的主机、解开以后有 NUL、扩展名不在清单里：照旧交给 link_action（拒绝，或在 Finder 里显示）。
    assert_eq!(
        open(LinkKind::Url, "file://evil.example/tmp/a.png"),
        DetectedOpen::Link
    );
    assert_eq!(
        open(LinkKind::Url, "file:///tmp/a%00.png"),
        DetectedOpen::Link
    );
    assert_eq!(
        open(LinkKind::Url, "file:///tmp/run.command"),
        DetectedOpen::Link
    );
    assert_eq!(
        open(LinkKind::Url, "https://example.com/a.png"),
        DetectedOpen::Link
    );
    // 只有 file: 才当本机文件，http 的 localhost 也是网址
    assert_eq!(
        open(LinkKind::Url, "https://localhost/a.png"),
        DetectedOpen::Link
    );
}

/// 悬停：认出来的路径记在 pane 上，状态栏显示它；⌘点击是普通文件就直接打开。
#[test]
#[cfg(target_os = "macos")]
fn hovering_and_command_clicking_a_detected_path() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shot.png");
    std::fs::write(&file, b"").unwrap();
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_vt_tab(
        &mut h.app,
        &format!("printf '%s\\n' '{}'; exec sleep 30", file.display()),
    );
    let link = wait_for_link(&mut h, 3);
    assert!(link.is_path(), "{link:?}");
    assert_eq!(link.target(), file.to_str().unwrap());

    let at = cell_px(&h.app, 3, 0);
    h.app.pointer_moved(WIN, at);
    let tab = h.app.active_tab(WIN).unwrap();
    let pane = h.app.panes.focused_id(tab).unwrap();
    assert_eq!(
        h.app.panes.get(pane).unwrap().hovered_link.as_ref(),
        Some(&link)
    );
    assert_eq!(shapes(&mut h.app), [CursorShape::Pointer]);
    // 认出来的那份交给了渲染端，悬停的画下划线
    let view = &h.app.panes.get(pane).unwrap().view;
    let HoveredLink::Detected(d) = &link else {
        unreachable!()
    };
    assert_eq!(view.hovered_url(), Some(d.id));
    assert!(
        view.url_spans().iter().any(|s| s.id == d.id && s.row == 0),
        "{:?}",
        view.url_spans()
    );
    // 移开：下划线清掉
    h.app.pointer_moved(WIN, cell_px(&h.app, 0, 3));
    assert_eq!(h.app.panes.get(pane).unwrap().view.hovered_url(), None);
    h.app.pointer_moved(WIN, at);

    launched();
    h.app.set_modifiers(sotty_core::Modifiers::SUPER);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, Some(1));
    assert_eq!(launched(), std::slice::from_ref(&file));
    assert_eq!(confirms(&mut h.app), []);
}

/// 状态条上现在的文字（画一帧以后）。
#[cfg(target_os = "macos")]
fn status_text(h: &mut Offscreen) -> Option<String> {
    h.app.frame(WIN);
    ws(&h.app).view.as_ref()?.status.as_ref()?.0.clone()
}

#[cfg(target_os = "macos")]
fn command_click(h: &mut Offscreen, at: (f64, f64)) {
    h.app.pointer_moved(WIN, at);
    h.app.set_modifiers(sotty_core::Modifiers::SUPER);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, Some(1));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    h.app.set_modifiers(sotty_core::Modifiers::empty());
}

/// 相对路径（§9.2）：接到 pane 现在的目录上，OSC 7 报的比 shell 进程的目录先用。悬停时状态条显示
/// 接出来的绝对路径，⌘点击打开的就是它，行号去掉；悬停没换链接时目录不重算。找不到时状态条说一声，
/// 两秒后回到悬停的路径。
#[test]
#[cfg(target_os = "macos")]
fn relative_paths_open_from_the_pane_directory() {
    let shell_dir = tempfile::tempdir().unwrap();
    let shell = shell_dir.path().canonicalize().unwrap();
    let reported = tempfile::tempdir().unwrap();
    let reported = reported.path().canonicalize().unwrap();
    // 两个目录里都有 out/shot.png，打开的应该是 OSC 7 报的那个
    for dir in [shell.as_path(), reported.as_path()] {
        std::fs::create_dir(dir.join("out")).unwrap();
        std::fs::write(dir.join("out/shot.png"), b"").unwrap();
    }
    let file = reported.join("out/shot.png");
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_vt_tab(
        &mut h.app,
        &format!(
            "cd '{}'; printf '\\033]7;file://localhost%s\\007' '{}'; \
             printf '%s\\n' 'see out/shot.png:3 out/gone.png'; exec sleep 30",
            shell.display(),
            reported.display()
        ),
    );
    let link = wait_for_link(&mut h, 4);
    assert_eq!(link.target(), "out/shot.png:3");
    // 识别时不知道目录，悬停时才接上
    let HoveredLink::Detected(d) = &link else {
        unreachable!()
    };
    assert_eq!(d.base, None);

    let at = cell_px(&h.app, 4, 0);
    h.app.pointer_moved(WIN, at);
    assert_eq!(status_text(&mut h).as_deref(), file.to_str());
    launched();
    command_click(&mut h, at);
    assert_eq!(launched(), std::slice::from_ref(&file));
    assert_eq!(confirms(&mut h.app), []);

    // 程序报了新目录，指针没离开这个链接：还按悬停开始时的目录开，和状态条上的一致
    let tab = h.app.active_tab(WIN).unwrap();
    let pane = h.app.panes.focused_id(tab).unwrap();
    let report = |h: &mut Offscreen, dir: &Path| {
        let osc7 = format!("\x1b]7;file://localhost{}\x07", dir.display());
        h.app
            .panes
            .get(pane)
            .unwrap()
            .core()
            .lock()
            .advance(osc7.as_bytes(), Instant::now());
    };
    report(&mut h, &shell);
    assert_eq!(status_text(&mut h).as_deref(), file.to_str());
    command_click(&mut h, at);
    assert_eq!(launched(), std::slice::from_ref(&file));
    // 移开再回来：按新目录
    h.app.pointer_moved(WIN, cell_px(&h.app, 0, 3));
    h.app.pointer_moved(WIN, at);
    assert_eq!(
        status_text(&mut h).as_deref(),
        shell.join("out/shot.png").to_str()
    );
    report(&mut h, &reported);

    let gone = reported.join("out/gone.png");
    let at = cell_px(&h.app, 19, 0);
    h.app.pointer_moved(WIN, at);
    assert_eq!(status_text(&mut h).as_deref(), gone.to_str());
    command_click(&mut h, at);
    assert!(launched().is_empty());
    assert_eq!(
        status_text(&mut h).as_deref(),
        Some("Sotty couldn't find gone.png.")
    );
    let until = ws(&h.app)
        .view
        .as_ref()
        .unwrap()
        .status_notice
        .as_ref()
        .unwrap()
        .1;
    let left = until.saturating_duration_since(Instant::now());
    assert!(
        left > Duration::from_millis(1500) && left <= Duration::from_secs(2),
        "{left:?}"
    );
    assert!(h.app.timers().is_some_and(|t| t <= until));
    h.app.tick(until - Duration::from_millis(1));
    assert_eq!(
        status_text(&mut h).as_deref(),
        Some("Sotty couldn't find gone.png.")
    );
    h.app.tick(until);
    assert_eq!(status_text(&mut h).as_deref(), gone.to_str());
}

/// 前台在跑别的程序时，相对路径接到它此刻的目录上（agent 自己 cd 过的情况），不用 OSC 7 报的。
#[test]
#[cfg(target_os = "macos")]
fn a_reused_link_id_does_not_carry_the_old_directory() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().canonicalize().unwrap();
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_vt_tab(
        &mut h.app,
        &format!(
            "cd '{}'; printf '%s\\n' 'see out/shot.png'; exec sleep 30",
            dir.display()
        ),
    );
    let link = wait_for_link(&mut h, 4);
    let HoveredLink::Detected(d) = &link else {
        unreachable!()
    };
    let tab = h.app.active_tab(WIN).unwrap();
    let pane = h.app.panes.focused_id(tab).unwrap();
    let pane = h.app.panes.get_mut(pane).unwrap();
    // 正悬停的是另一个链接，只是 id 一样（id 用完一圈以后会复用）：不能沿用它的目录
    pane.hovered_link = Some(HoveredLink::Detected(DetectedLink {
        target: "old/shot.png".into(),
        base: Some(Path::new("/elsewhere").into()),
        ..d.clone()
    }));
    let HoveredLink::Detected(got) = pane.with_base(link.clone()) else {
        unreachable!()
    };
    assert_eq!(got.base.as_deref(), Some(dir.as_path()));
}

#[test]
#[cfg(target_os = "macos")]
fn relative_paths_follow_a_program_in_the_foreground() {
    let reported = tempfile::tempdir().unwrap();
    let reported = reported.path().canonicalize().unwrap();
    let program = tempfile::tempdir().unwrap();
    let program = program.path().canonicalize().unwrap();
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    // `set -m` 让 sh 把子 shell 放进自己的进程组，交给终端当前台
    open_vt_tab(
        &mut h.app,
        &format!(
            "printf '\\033]7;file://localhost%s\\007' '{}'; printf '%s\\n' 'see out/shot.png'; \
             set -m; (cd '{}' && exec sleep 30)",
            reported.display(),
            program.display()
        ),
    );
    wait_for_link(&mut h, 4);
    let tab = h.app.active_tab(WIN).unwrap();
    let pane = h.app.panes.focused_id(tab).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.app.panes.get(pane).unwrap().foreground_cwd()
        != (crate::pane::Foreground::Program {
            cwd: Some(program.clone()),
        })
    {
        assert!(
            Instant::now() < deadline,
            "the program never took the foreground"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    h.app.pointer_moved(WIN, cell_px(&h.app, 4, 0));
    assert_eq!(
        status_text(&mut h).as_deref(),
        program.join("out/shot.png").to_str()
    );
}

/// 右键菜单：Open File 接上 pane 的目录、去掉行号；Copy Path 复制屏上的原文，行号也在。
#[test]
#[cfg(target_os = "macos")]
fn the_grid_menu_on_a_relative_path() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().canonicalize().unwrap();
    std::fs::write(dir.join("a.md"), b"").unwrap();
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_vt_tab(
        &mut h.app,
        &format!(
            "cd '{}'; printf '%s\\n' 'see ./a.md:12'; exec sleep 30",
            dir.display()
        ),
    );
    wait_for_link(&mut h, 4);
    drain(&mut h.app, |_| {});
    // 没悬停过：弹菜单时现接目录
    let at = cell_px(&h.app, 4, 0);
    assert!(h.app.grid_context_menu(WIN, at, false));
    drain(&mut h.app, |_| {});
    h.app.context_command(context_menu::id(Item::CopyPath));
    assert_eq!(clip.borrow().text.as_deref(), Some("./a.md:12"));

    launched();
    assert!(h.app.grid_context_menu(WIN, at, false));
    drain(&mut h.app, |_| {});
    h.app.context_command(context_menu::id(Item::OpenFile));
    assert_eq!(launched(), [dir.join("./a.md")]);
}

/// 符号链接：先问，框里写最终指向的文件（链接套链接时不写中间那个），连点两次只有一个问题；确认了
/// 才打开，取消不开。
#[test]
#[cfg(target_os = "macos")]
fn a_symlinked_path_asks_before_opening() {
    let dir = tempfile::tempdir().unwrap();
    let link_path = dir.path().join("shot.png");
    // 测试构建不真的调 open，最终指向的 `.command` 是个空文件
    std::fs::write(dir.path().join("x.command"), b"").unwrap();
    std::os::unix::fs::symlink(dir.path().join("x.command"), dir.path().join("hop.png")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("hop.png"), &link_path).unwrap();
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_vt_tab(&mut h.app, "exec sleep 30");
    launched();
    let link = HoveredLink::Detected(detected(LinkKind::Path, link_path.to_str().unwrap()));
    h.app.open_hovered(WIN, &link);
    h.app.open_hovered(WIN, &link);
    let asked = confirms(&mut h.app);
    assert_eq!(asked.len(), 1, "{asked:?}");
    let (id, title, body) = &asked[0];
    assert_eq!(title, "Open this symbolic link?");
    assert!(
        body.contains("Points to: ") && body.contains("x.command"),
        "{body}"
    );
    assert!(!body.contains("hop.png"), "{body}");
    assert!(launched().is_empty());
    h.app.main_message(MainMsg::DialogResult {
        id: *id,
        answer: Answer::Confirm,
    });
    assert_eq!(launched(), std::slice::from_ref(&link_path));

    h.app.open_hovered(WIN, &link);
    let asked = confirms(&mut h.app);
    h.app.main_message(MainMsg::DialogResult {
        id: asked[0].0,
        answer: Answer::Cancel,
    });
    assert!(launched().is_empty());

    // 文件不存在、链接指向不存在的文件、叫 `x.png` 的目录、链接指向目录：什么也不做
    std::os::unix::fs::symlink(
        dir.path().join("missing.png"),
        dir.path().join("dangling.png"),
    )
    .unwrap();
    std::fs::create_dir(dir.path().join("folder.png")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("folder.png"), dir.path().join("to-dir.png"))
        .unwrap();
    for name in ["gone.png", "dangling.png", "folder.png", "to-dir.png"] {
        let path = dir.path().join(name);
        let link = HoveredLink::Detected(detected(LinkKind::Path, path.to_str().unwrap()));
        h.app.open_hovered(WIN, &link);
        assert_eq!(
            (launched(), confirms(&mut h.app)),
            (vec![], vec![]),
            "{name}"
        );
    }
}

/// 只刷新了快照、还没画（查找、拖滚动条、拖 tab、全选时）：缓存里的链接位置是上一份快照的，不能按
/// 它到新快照里取字。这里同一行先是一个认出来的 `.png` 路径，再被等长的 `.app` 路径盖掉。
#[cfg(target_os = "macos")]
fn no_stale_link_after(refresh: fn(&mut crate::pane::Pane)) {
    let shown = format!("/tmp/{}.png", "a".repeat(26));
    let app = "/System/Applications/Calculator.app";
    assert_eq!(shown.len(), app.len());
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_vt_tab(&mut h.app, &format!("printf '%s' '{shown}'; exec sleep 30"));
    assert_eq!(wait_for_link(&mut h, 3).target(), shown);
    let tab = h.app.active_tab(WIN).unwrap();
    let pane = h.app.panes.focused_id(tab).unwrap();
    {
        let p = h.app.panes.get_mut(pane).unwrap();
        p.core()
            .lock()
            .advance(format!("\r{app}").as_bytes(), Instant::now());
        refresh(p);
    }
    let at = cell_px(&h.app, 3, 0);
    assert_eq!(h.app.link_under(WIN, at), None);
    launched();
    h.app.set_modifiers(sotty_core::Modifiers::SUPER);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, Some(1));
    assert!(launched().is_empty());
    // 画过以后按新的字重认：`.app` 不在清单里
    h.app.frame(WIN);
    assert_eq!(h.app.link_under(WIN, at), None);
}

#[test]
#[cfg(target_os = "macos")]
fn a_snapshot_refreshed_without_drawing_finds_no_stale_link() {
    no_stale_link_after(|p| {
        p.refresh_snapshot();
    });
}

#[test]
#[cfg(target_os = "macos")]
fn select_all_leaves_no_stale_link() {
    no_stale_link_after(crate::pane::Pane::select_all);
}

/// 指针没动、悬停的链接被输出盖掉：画完下一帧，悬停、下划线清掉，指针变回箭头，状态栏不再显示它。
/// 认出来的和 OSC 8 的都一样。内容没变的帧什么也不改。
#[test]
#[cfg(target_os = "macos")]
fn a_hovered_link_overwritten_under_a_still_pointer_is_dropped() {
    for script in [
        "printf '%s' '/tmp/hover-shot.png'; exec sleep 30",
        "printf '\\033]8;;https://example.com/x\\033\\\\osc8 link text\\033]8;;\\033\\\\'; exec sleep 30",
    ] {
        let clip = clipboard();
        let mut h = offscreen(session(&clip, Arc::new(NoWake)));
        open_vt_tab(&mut h.app, script);
        let link = wait_for_link(&mut h, 3);
        let at = cell_px(&h.app, 3, 0);
        h.app.pointer_moved(WIN, at);
        let tab = h.app.active_tab(WIN).unwrap();
        let pane = h.app.panes.focused_id(tab).unwrap();
        let hovered = |app: &Session| app.panes.get(pane).unwrap().hovered_link.clone();
        assert_eq!(hovered(&h.app), Some(link.clone()), "{script}");
        shapes(&mut h.app);
        h.app.frame(WIN);
        assert_eq!(hovered(&h.app), Some(link.clone()), "{script}");
        assert_eq!(shapes(&mut h.app), [], "{script}");

        h.app
            .panes
            .get(pane)
            .unwrap()
            .core()
            .lock()
            .advance(format!("\r{}", " ".repeat(20)).as_bytes(), Instant::now());
        h.app.frame(WIN);
        assert_eq!(hovered(&h.app), None, "{script}");
        assert_eq!(shapes(&mut h.app), [CursorShape::Default], "{script}");
        let view = &h.app.panes.get(pane).unwrap().view;
        assert_eq!(view.hovered_url(), None, "{script}");
    }
}

/// 指针停着不动、链接新出现在它下面：不开始悬停，等指针动了再认。悬停只由指针移动开始
/// （`Session::hover`），画完一帧以后的重查（`Session::recheck_hover`）只跟着已有的悬停走：指针停在
/// 网格上、输出不断滚过时，链接一经过指针就变手形、每帧都锁一次内核。
#[test]
#[cfg(target_os = "macos")]
fn a_link_appearing_under_a_still_pointer_waits_for_the_pointer_to_move() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_vt_tab(&mut h.app, "printf '%s' 'plain words here'; exec sleep 30");
    let tab = h.app.active_tab(WIN).unwrap();
    let pane = h.app.panes.focused_id(tab).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        h.app.frame(WIN);
        let snap = h.app.panes.get(pane).unwrap().snapshot();
        if snap.rows[0].cells.first().is_some_and(|c| c.ch == 'p') {
            break;
        }
        drop(snap);
        assert!(Instant::now() < deadline, "timed out waiting for the text");
        std::thread::sleep(Duration::from_millis(20));
    }
    let at = cell_px(&h.app, 3, 0);
    h.app.pointer_moved(WIN, at);
    let hovered = |app: &Session| app.panes.get(pane).unwrap().hovered_link.clone();
    assert_eq!(hovered(&h.app), None);
    shapes(&mut h.app);

    h.app
        .panes
        .get(pane)
        .unwrap()
        .core()
        .lock()
        .advance(b"\r/tmp/still-shot.png", Instant::now());
    h.app.frame(WIN);
    assert_eq!(hovered(&h.app), None);
    assert_eq!(shapes(&mut h.app), []);
    // 指针一动（还在同一格里也算）就认出来
    h.app.pointer_moved(WIN, at);
    assert_eq!(
        hovered(&h.app).as_ref().map(HoveredLink::target),
        Some("/tmp/still-shot.png")
    );
}

/// 先让悬停留在一个链接上（指针下面其实没有链接，重查的话会清掉它），画一帧，悬停还在。
#[cfg(target_os = "macos")]
fn hover_kept_through_a_frame(h: &mut Offscreen, pane: PaneId, what: &str) {
    let link = HoveredLink::Detected(detected(LinkKind::Path, "/tmp/a.png"));
    h.app.set_hover(WIN, Some((pane, link.clone())));
    h.app.frame(WIN);
    assert_eq!(
        h.app.panes.get(pane).unwrap().hovered_link,
        Some(link),
        "{what}"
    );
    h.app.set_hover(WIN, None);
}

/// 拖分隔线、侧栏分隔条、tab，按着 pane 顶边的控件时，画完一帧也不重查悬停：`Session::hover` 这时
/// 只管拖，不查链接，两边一致。
#[test]
#[cfg(target_os = "macos")]
fn frames_during_a_drag_leave_the_hover_alone() {
    use sotty_core::MouseButton::Left;
    let (mut h, left, _right) = split_window();
    h.app.render(WIN);
    let at = center(h.app.active_layout(WIN).dividers[0].rect);
    h.app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    h.app.mouse_button(WIN, Some(Left), true, None);
    assert!(ws(&h.app).split_drag.is_some());
    hover_kept_through_a_frame(&mut h, left.pane, "dragging the divider");
    h.app.mouse_button(WIN, Some(Left), false, None);
    assert!(ws(&h.app).split_drag.is_none());

    // 指针挪到左边 pane 中间（假 tab 没有字，那里没有链接），按住它的抓手
    let mid = center(h.app.active_layout(WIN).rect_of(left.pane).unwrap());
    h.app
        .pointer_moved(WIN, (f64::from(mid.0), f64::from(mid.1)));
    h.app
        .press_pane_handle(WIN, left.pane, crate::pane_handle::Part::Grip, mid);
    hover_kept_through_a_frame(&mut h, left.pane, "pressing the pane handle");
    ws_mut(&mut h.app).handle_press = None;

    let layout = {
        let w = ws(&h.app);
        w.tab_layout(w.view.as_ref().unwrap())
    };
    ws_mut(&mut h.app).tab_drag = Some((TabDrag::press(&layout, 0, 10.0, 10.0), left.tab));
    hover_kept_through_a_frame(&mut h, left.pane, "dragging a tab");
    ws_mut(&mut h.app).tab_drag = None;
    // 都放开以后照常重查：指针下面没有链接，清掉
    let link = HoveredLink::Detected(detected(LinkKind::Path, "/tmp/a.png"));
    h.app.set_hover(WIN, Some((left.pane, link)));
    h.app.frame(WIN);
    assert_eq!(h.app.panes.get(left.pane).unwrap().hovered_link, None);

    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let g = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).grip
    };
    h.app.pointer_moved(
        WIN,
        (f64::from(g.x + g.w / 2.0), f64::from(g.y + g.h / 2.0)),
    );
    h.app.mouse_button(WIN, Some(Left), true, None);
    assert!(ws(&h.app).sidebar_drag.is_some());
    hover_kept_through_a_frame(&mut h, tab.pane, "dragging the sidebar edge");
}

/// 右键在认出来的路径上：最前面是 Open File、Copy Path。Copy Path 复制屏上的原文，Open File 打开
/// 还原了 `\ ` 的路径。
#[test]
#[cfg(target_os = "macos")]
fn the_grid_menu_on_a_detected_path() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a b.png");
    std::fs::write(&file, b"").unwrap();
    let shown = format!("{}/a\\ b.png", dir.path().display());
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_vt_tab(
        &mut h.app,
        &format!("printf '%s\\n' '{shown}'; exec sleep 30"),
    );
    wait_for_link(&mut h, 2);
    drain(&mut h.app, |_| {});
    let at = cell_px(&h.app, 2, 0);
    // 绝对路径的状态条照旧显示原文
    h.app.pointer_moved(WIN, at);
    assert_eq!(status_text(&mut h).as_deref(), Some(shown.as_str()));
    drain(&mut h.app, |_| {});
    assert!(h.app.grid_context_menu(WIN, at, false));
    let mut titles = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(_, WindowEffect::PopupMenu { items, .. }) = effect {
            titles = items
                .iter()
                .filter_map(|i| match i {
                    crate::spec::MenuItemSpec::Command { title, .. } => Some(title.clone()),
                    _ => None,
                })
                .collect();
        }
    });
    assert_eq!(titles[..2], ["Open File", "Copy Path"]);
    h.app.context_command(context_menu::id(Item::CopyPath));
    assert_eq!(clip.borrow().text.as_deref(), Some(shown.as_str()));

    launched();
    assert!(h.app.grid_context_menu(WIN, at, false));
    drain(&mut h.app, |_| {});
    h.app.context_command(context_menu::id(Item::OpenFile));
    assert_eq!(launched(), std::slice::from_ref(&file));
}

/// 回看历史，视口最后一行是折开的路径的第一行，扩展名在视口下面：照样认出来，打开用完整的路径。
/// 视口下面的行是取快照时一起拷的（`Pane::refresh_snapshot`）。
#[test]
#[cfg(target_os = "macos")]
fn a_path_cut_by_the_bottom_edge_opens_in_full() {
    let path = format!("/private/tmp/{}/shot.png", "d".repeat(200));
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_vt_tab(
        &mut h.app,
        &format!(
            "i=0; while [ $i -lt 60 ]; do echo l$i; i=$((i+1)); done; \
             printf '%s\\n' '{path}'; printf 'a\\nb\\nc\\n'; exec sleep 30"
        ),
    );
    let tab = h.app.active_tab(WIN).unwrap();
    let pane = h.app.panes.focused_id(tab).unwrap();
    // 网格和窗口里的一样大，指针按格子算的位置才对得上
    let grid = h.app.pane_geom(WIN, pane).unwrap().grid;
    h.app.panes.get_mut(pane).unwrap().resize(grid);
    // 等到整段都画出来：底部的状态下路径整个在屏上
    let deadline = Instant::now() + Duration::from_secs(5);
    let first = loop {
        h.app.frame(WIN);
        let snap = h.app.panes.get(pane).unwrap().snapshot();
        let text: Vec<String> = snap
            .rows
            .iter()
            .map(|r| r.cells.iter().map(|c| c.ch).collect())
            .collect();
        if text.iter().any(|t| t.starts_with('c')) {
            break text.iter().position(|t| t.starts_with("/private")).unwrap();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the output"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let rows = h.app.panes.get(pane).unwrap().snapshot().rows.len();
    let below = (rows - 1 - first) as i32;
    h.app
        .panes
        .get(pane)
        .unwrap()
        .core()
        .lock()
        .scroll_viewport(ViewportScroll::Lines(below));
    h.app.frame(WIN);
    let at = cell_px(&h.app, 3, (rows - 1) as u16);
    let (_, link) = h.app.link_under(WIN, at).expect("the cut path is found");
    assert_eq!(link.target(), path);
}

/// 只给 `open` 绝对路径、扩展名在清单里的：相对的（`HOME` 是相对路径时展开出来的）不开。
#[test]
fn only_absolute_paths_are_launched() {
    launched();
    launch_path(Path::new("shots/a.png"));
    assert!(launched().is_empty());
    launch_path(Path::new("/tmp/a.png"));
    assert_eq!(launched(), [PathBuf::from("/tmp/a.png")]);
    // 扩展名不在清单里的也不开
    launch_path(Path::new("/System/Applications/Calculator.app"));
    launch_path(Path::new("/tmp/run.command"));
    assert!(launched().is_empty());
}

/// OSC 7 报的主机不是本机（ssh 里）：输出里的路径是远端机器上的，不认；网址照认。
#[test]
#[cfg(target_os = "macos")]
fn remote_sessions_detect_urls_but_not_paths() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    open_vt_tab(
        &mut h.app,
        "printf '\\033]7;file://elsewhere.example/tmp\\007'; \
         printf '%s\\n' 'https://example.com/a' '/tmp/remote.png'; exec sleep 30",
    );
    let link = wait_for_link(&mut h, 3);
    assert_eq!(link.target(), "https://example.com/a");
    h.app.pointer_moved(WIN, cell_px(&h.app, 3, 0));
    assert_eq!(
        status_text(&mut h).as_deref(),
        Some("https://example.com/a")
    );
    h.app.frame(WIN);
    assert_eq!(h.app.link_under(WIN, cell_px(&h.app, 3, 1)), None);
}
