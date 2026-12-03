//! 手机新建、关闭 tab，和 catalog 的 `folders`。请求都经真实 TLS 连接（loopback）走到 Session；
//! 窗口是离屏的，不显示。
use super::remote_direct::{catalog_of, response};
use super::*;
use crate::groups::GroupKey;
use sotty_remote::client::PinnedClient;
use sotty_remote::wire::{self, Request, Response};
use std::path::Path;

/// 离屏窗口 WIN，里面一个真内核的 tab。新 tab 的 shell 是 `/bin/sh -c script`，内核也是真的
/// （watch 要读得出内容）。
fn host(script: &str) -> (Offscreen, PaneId) {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.app.core_factory = Some(Box::new(|config| {
        Box::new(sotty_vt::Terminal::new(config.clone()))
    }));
    h.app.test_shell = Some(("/bin/sh".into(), vec!["-c".into(), script.into()]));
    let first = super::remote::add_terminal(&mut h.app);
    (h, first)
}

/// 临时目录（规范化过：/var 是 /private/var 的链接）下的项目 `name`（有 .git）。
fn project(base: &Path, name: &str) -> PathBuf {
    let dir = base.join(name);
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    dir
}
fn temp_base() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    (dir, base)
}

/// 让 `pane` 的目录在 `dir` 里（按文件夹分组看的是它）。
fn put_in(app: &mut Session, pane: PaneId, dir: &Path) {
    app.panes.get_mut(pane).unwrap().launch_cwd = Some(Arc::from(dir));
}

/// 等到 `win` 按文件夹分组时有 `roots` 这些组（项目根在后台线程找）。
fn wait_roots(app: &mut Session, win: WindowId, roots: &[&Path]) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.process_main_queue();
        let groups = app.folder_groups(win);
        let found = roots.iter().all(|root| {
            groups
                .iter()
                .any(|g| matches!(&g.key, GroupKey::Folder(r) if &**r == *root))
        });
        if found {
            return;
        }
        assert!(Instant::now() < deadline, "project roots did not arrive");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap()
}
fn key(root: &Path) -> String {
    format!("folder:{}", root.display())
}
fn listed(folders: &[wire::Folder]) -> Vec<(String, String, String)> {
    folders
        .iter()
        .map(|f| (f.key.clone(), f.title.clone(), f.path.clone()))
        .collect()
}
fn home_entry() -> (String, String, String) {
    ("home".into(), "Home".into(), home().display().to_string())
}

/// folders 按文件夹分组的规则从所有窗口的 tab 推出：窗口从前到后、窗口里按侧栏的组序，去重，
/// 没有目录的 tab（Other）不列，最后是 Home。按状态分组、不分组时照样给；按文件夹分组时 key 和
/// tabs[].group.key 相同。
#[test]
fn folders_follow_the_folder_grouping_in_every_grouping() {
    let (_tmp, base) = temp_base();
    let (a, b, c) = (
        project(&base, "a"),
        project(&base, "b"),
        project(&base, "c"),
    );
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let ta = open_fake_tab(&mut h.app, "exec sleep 30", Some(a.join("src")));
    let tb = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let ta2 = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let other = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let tc = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    let tb2 = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    put_in(&mut h.app, ta.pane, &a.join("src"));
    put_in(&mut h.app, tb.pane, &b);
    put_in(&mut h.app, ta2.pane, &a);
    put_in(&mut h.app, tc.pane, &c);
    put_in(&mut h.app, tb2.pane, &b.join("src"));
    let _ = other;
    // WIN2 先成为 key window，再换成 WIN：WIN 在前。
    h.app.focus_changed(WIN2, true);
    h.app.focus_changed(WIN2, false);
    h.app.focus_changed(WIN, true);
    h.app.set_group_by(GroupBy::Status);
    wait_roots(&mut h.app, WIN, &[&a, &b]);
    wait_roots(&mut h.app, WIN2, &[&c, &b]);
    let connection = h.app.remote_open("Phone").unwrap();
    let expected = vec![
        (key(&a), "a".to_owned(), a.display().to_string()),
        (key(&b), "b".to_owned(), b.display().to_string()),
        (key(&c), "c".to_owned(), c.display().to_string()),
        home_entry(),
    ];
    let catalog = catalog_of(&mut h.app, connection);
    assert_eq!(listed(&catalog.folders), expected, "grouped by status");
    assert_eq!(
        catalog.folder_dirs,
        [&a, &b, &c, &home()].map(|p| Arc::<Path>::from(p.as_path()))
    );
    h.app.set_group_by(GroupBy::None);
    assert_eq!(
        listed(&catalog_of(&mut h.app, connection).folders),
        expected,
        "not grouped"
    );
    h.app.set_group_by(GroupBy::Folder);
    let catalog = catalog_of(&mut h.app, connection);
    assert_eq!(listed(&catalog.folders), expected, "grouped by folder");
    let group_of = |tab: TabId| {
        catalog
            .tabs
            .iter()
            .find(|t| t.tab == tab.get())
            .and_then(|t| t.group.clone())
            .map(|g| g.key)
    };
    assert_eq!(group_of(ta.tab), Some(key(&a)));
    assert_eq!(group_of(ta2.tab), Some(key(&a)));
    assert_eq!(group_of(tb2.tab), Some(key(&b)));
    assert_eq!(group_of(tc.tab), Some(key(&c)));
    assert_eq!(group_of(other.tab).as_deref(), Some("other"));

    // WIN2 到前面：它的组先列。
    h.app.focus_changed(WIN, false);
    h.app.focus_changed(WIN2, true);
    let catalog = catalog_of(&mut h.app, connection);
    assert_eq!(
        catalog
            .folders
            .iter()
            .map(|f| f.key.clone())
            .collect::<Vec<_>>(),
        [key(&c), key(&b), key(&a), "home".into()]
    );
}

/// 最多 32 项，最后一项是 Home；key 重复的只留第一个；同名的项目根标题往上加目录区分。
#[test]
fn folders_are_capped_with_home_last() {
    use crate::session::remote_direct::{MAX_FOLDERS, direct_folders};
    let roots: Vec<Arc<Path>> = (0..40)
        .map(|i| Arc::from(Path::new(&format!("/p/{i}/sotty"))))
        .collect();
    let mut with_dup = roots.clone();
    with_dup.insert(1, roots[0].clone());
    let (folders, dirs) = direct_folders(&with_dup, Some(Path::new("/Users/someone")));
    assert_eq!(folders.len(), MAX_FOLDERS);
    assert_eq!(MAX_FOLDERS, 32);
    assert_eq!(dirs.len(), MAX_FOLDERS);
    assert_eq!(dirs[..31], roots[..31]);
    assert_eq!(folders[0].key, "folder:/p/0/sotty");
    assert_eq!(
        folders[1].key, "folder:/p/1/sotty",
        "the duplicate is dropped"
    );
    assert_eq!(folders[0].title, "sotty — 0");
    let last = folders.last().unwrap();
    assert_eq!(
        (last.key.as_str(), last.title.as_str(), last.path.as_str()),
        ("home", "Home", "/Users/someone")
    );
    assert_eq!(&*dirs[31], Path::new("/Users/someone"));
    let (folders, _) = direct_folders(&roots[..2], None);
    assert_eq!(folders.len(), 2, "no HOME, no Home");
}

/// 客户端线程跑 `body`；它调 `step(name)` 时停下，主线程跑 `on(h, name)` 再放行。主线程平时一直
/// 转 Session；`hold` 这一步之后不转（请求在主线程队列里等着），到下一步再转。
fn phone(
    h: &mut Offscreen,
    body: impl FnOnce(&mut PinnedClient, &dyn Fn(&'static str)) + Send + 'static,
    mut on: impl FnMut(&mut Offscreen, &'static str),
) {
    let pair = h
        .app
        .start_remote_direct("127.0.0.1:0".parse().unwrap(), "127.0.0.1")
        .unwrap();
    let (step_tx, step_rx) = mpsc::channel::<&'static str>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let client = std::thread::spawn(move || {
        let mut c = PinnedClient::connect(&pair, "Test phone").unwrap();
        let step = |name| {
            step_tx.send(name).unwrap();
            go_rx.recv().unwrap();
        };
        body(&mut c, &step);
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut held = false;
    while !client.is_finished() {
        if !held {
            h.app.process_main_queue();
            h.app.tick(Instant::now());
        }
        if let Ok(name) = step_rx.try_recv() {
            held = name == "hold";
            on(h, name);
            go_tx.send(()).unwrap();
        }
        assert!(Instant::now() < deadline, "the phone did not finish");
        std::thread::sleep(Duration::from_millis(1));
    }
    client.join().unwrap();
    while !h.app.direct.peers.is_empty() {
        h.app.process_main_queue();
        h.app.tick(Instant::now());
        assert!(Instant::now() < deadline, "disconnect was not delivered");
        std::thread::sleep(Duration::from_millis(1));
    }
    h.app.stop_remote_direct();
}

struct Listed {
    fonts: Vec<wire::Font>,
    folders: Vec<wire::Folder>,
    tabs: Vec<wire::Tab>,
    terminals: Vec<wire::Terminal>,
}
fn catalog(c: &mut PinnedClient, id: u64) -> Listed {
    c.send(&Request::Catalog { id }).unwrap();
    match response(c, id) {
        Response::Catalog {
            fonts,
            folders,
            tabs,
            terminals,
            ..
        } => Listed {
            fonts,
            folders,
            tabs,
            terminals,
        },
        _ => panic!("catalog"),
    }
}
/// 等一份满足 `wanted` 的推送（id 0）。
fn pushed(c: &mut PinnedClient, wanted: impl Fn(&Listed) -> bool) -> Listed {
    loop {
        if let Response::Catalog {
            id: 0,
            fonts,
            folders,
            tabs,
            terminals,
            ..
        } = c.receive().unwrap()
        {
            let listed = Listed {
                fonts,
                folders,
                tabs,
                terminals,
            };
            if wanted(&listed) {
                return listed;
            }
        }
    }
}
fn acquire(c: &mut PinnedClient, id: u64) -> u64 {
    c.send(&Request::Acquire { id }).unwrap();
    match response(c, id) {
        Response::Control { lease, .. } => lease,
        _ => panic!("acquire"),
    }
}
fn code(response: Response) -> String {
    match response {
        Response::Error { code, .. } => code,
        Response::TabOpened { .. } => "tab_opened".into(),
        Response::TabClosed { .. } => "tab_closed".into(),
        _ => panic!("unexpected response"),
    }
}
/// 发一个 tab 请求，等它的回复；被限速（busy）时过一会儿重发。
fn tab_request(c: &mut PinnedClient, request: &Request) -> Response {
    loop {
        c.send(request).unwrap();
        let reply = response(c, request.id());
        if matches!(&reply, Response::Error { code, .. } if code == "busy") {
            std::thread::sleep(Duration::from_millis(550));
            continue;
        }
        return reply;
    }
}
fn new_tab(id: u64, lease: u64, folder: &str, window: Option<u64>) -> Request {
    Request::NewTab {
        id,
        lease,
        folder: folder.into(),
        window,
    }
}

/// 窗口效果、app 效果里有没有把窗口带到前面、弹确认的。
fn assert_quiet(seen: &[String]) {
    for effect in seen {
        assert!(
            !effect.contains("Activate") && !effect.contains("ShowSheet"),
            "{effect}"
        );
    }
}

/// 经真实 TLS：没有控制权、文件夹不在清单里、窗口和 tab 不存在各回各的错误码。拿到控制权以后
/// 在项目文件夹里开 tab：放在窗口最后、成为当前 tab，工作目录是那个文件夹，新 pane 归手机，
/// key window 不变，不把 app 带到前面；window 为 null 时开在最前面的窗口。随后的 catalog 推送里
/// 有它，可以 watch。关掉跑着进程的 tab 不弹确认，进程跟着 tab 结束；关掉窗口最后一个 tab 时
/// 窗口跟着关。
#[test]
fn a_phone_opens_and_closes_tabs_over_tls() {
    let (_tmp, base) = temp_base();
    let repo = project(&base, "repo");
    let (mut h, first) = host("set -m; sleep 30; true");
    put_in(&mut h.app, first, &repo.join("src"));
    wait_roots(&mut h.app, WIN, &[&repo]);
    // WIN 里两个 tab，当前的是第一个：新 tab 要放在最后，不是当前 tab 的右边。
    super::remote::add_terminal(&mut h.app);
    assert!(ws_mut(&mut h.app).tabs.select_index(0));
    // WIN2 是 key window（最前面），手机指定开在 WIN。没 start 过，WIN2 不自己开 tab。
    h.attach(WIN2, 0);
    assert!(h.tabs(WIN2).is_empty());
    h.app.focus_changed(WIN, true);
    h.app.focus_changed(WIN, false);
    h.app.focus_changed(WIN2, true);
    let repo_key = key(&repo);
    let ids = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let seen = ids.clone();
    let folder = repo_key.clone();
    let lease_out = Arc::new(std::sync::Mutex::new(0u64));
    let lease_in = lease_out.clone();
    phone(
        &mut h,
        move |c, step| {
            let listed = catalog(c, 1);
            assert_eq!(listed.folders.len(), 2);
            assert_eq!(listed.folders[0].key, folder);
            assert_eq!(listed.folders[1].key, "home");
            assert_eq!(
                code(tab_request(c, &new_tab(2, 0, &folder, None))),
                "not_controlling",
                "read-only"
            );
            let lease = acquire(c, 3);
            *lease_in.lock().unwrap() = lease;
            assert_eq!(
                code(tab_request(c, &new_tab(4, lease + 1, &folder, None))),
                "not_controlling",
                "someone else's lease"
            );
            assert_eq!(
                code(tab_request(c, &new_tab(5, lease, "folder:/nowhere", None))),
                "unknown_folder"
            );
            assert_eq!(
                code(tab_request(c, &new_tab(6, lease, &folder, Some(4242)))),
                "unknown_window"
            );
            assert_eq!(
                code(tab_request(
                    c,
                    &Request::CloseTab {
                        id: 7,
                        lease,
                        tab: 4242
                    }
                )),
                "unknown_tab"
            );
            let (tab, terminal) = match tab_request(c, &new_tab(8, lease, &folder, Some(WIN.0))) {
                Response::TabOpened { tab, terminal, .. } => (tab, terminal),
                other => panic!("expected tab_opened, got {}", code(other)),
            };
            seen.lock().unwrap().extend([tab, terminal]);
            step("opened");
            let listed = pushed(c, |l| l.tabs.iter().any(|t| t.tab == tab));
            let new = listed.tabs.iter().find(|t| t.tab == tab).unwrap();
            assert_eq!((new.window, new.active), (WIN.0, true));
            assert_eq!(
                new.index as usize,
                listed.tabs.iter().filter(|t| t.window == WIN.0).count() - 1
            );
            let pane = listed
                .terminals
                .iter()
                .find(|t| t.terminal == terminal)
                .unwrap();
            assert_eq!(pane.owner, wire::Owner::Remote);
            assert_eq!(pane.tab, tab);
            c.send(&Request::Watch {
                id: 9,
                terminal,
                rows: 24,
            })
            .unwrap();
            assert!(matches!(response(c, 9), Response::Watching { .. }));
            // window 为 null：最前面的窗口（WIN2）。
            let (front, _) = match tab_request(c, &new_tab(10, lease, "home", None)) {
                Response::TabOpened { tab, terminal, .. } => (tab, terminal),
                other => panic!("expected tab_opened, got {}", code(other)),
            };
            seen.lock().unwrap().push(front);
            step("front");
            match tab_request(c, &Request::CloseTab { id: 11, lease, tab }) {
                Response::TabClosed {
                    id: 11,
                    tab: closed,
                } => assert_eq!(closed, tab),
                other => panic!("expected tab_closed, got {}", code(other)),
            }
            step("closed");
            pushed(c, |l| l.tabs.iter().all(|t| t.tab != tab));
            assert_eq!(
                code(tab_request(
                    c,
                    &Request::CloseTab {
                        id: 12,
                        lease,
                        tab: front
                    }
                )),
                "tab_closed"
            );
            step("last");
        },
        |h, name| {
            let ids = ids.lock().unwrap().clone();
            let seen = effects(&mut h.app);
            assert_quiet(&seen);
            assert_eq!(h.app.key_window, Some(WIN2), "{name}: key window kept");
            assert_eq!(h.app.key_order.first(), Some(&WIN2));
            match name {
                "opened" => {
                    let (tab, terminal) = (TabId::from_raw(ids[0]), PaneId::from_raw(ids[1]));
                    let ws = ws(&h.app);
                    assert_eq!(ws.tabs.iter().last(), Some(tab), "appended");
                    assert_eq!(ws.tabs.active(), Some(tab), "made current");
                    assert_eq!(h.app.panes.focused_id(tab), Some(terminal));
                    let pane = h.app.panes.get(terminal).unwrap();
                    assert!(!pane.control.local, "the phone owns the new pane");
                    assert_eq!(
                        pane.control.remote.as_ref().map(|r| r.lease.0),
                        Some(*lease_out.lock().unwrap())
                    );
                    assert_eq!(pane.launch_cwd.as_deref(), Some(repo.as_path()));
                    wait_until("sleep runs in the folder", || {
                        let pane = h.app.panes.get(terminal).unwrap();
                        pane.running_process().as_deref() == Some("sleep")
                            && pane.working_dir().as_deref() == Some(repo.as_path())
                    });
                }
                "front" => {
                    let front = TabId::from_raw(ids[2]);
                    assert_eq!(h.tabs(WIN2), [front]);
                    let pane = h.app.panes.focused(front).unwrap();
                    assert_eq!(pane.launch_cwd.as_deref(), Some(home().as_path()));
                }
                "closed" => {
                    let (tab, terminal) = (TabId::from_raw(ids[0]), PaneId::from_raw(ids[1]));
                    assert!(h.app.windows.of_tab(tab).is_none());
                    assert!(h.app.panes.get(terminal).is_none());
                    assert!(confirms(&mut h.app).is_empty(), "no close confirmation");
                    assert!(
                        !seen.iter().any(|e| e.contains("Close)")),
                        "no window closed: {seen:?}"
                    );
                }
                "last" => {
                    // WIN2 的最后一个 tab：窗口跟着关（还有 WIN，不退出）。
                    assert!(h.app.windows.get(WIN2).unwrap().closing);
                    assert!(
                        seen.iter().any(|e| e == "Window(WindowId(8), Close)"),
                        "{seen:?}"
                    );
                    assert!(!seen.iter().any(|e| e.contains("Quit")), "{seen:?}");
                }
                _ => unreachable!(),
            }
        },
    );
    assert!(h.app.windows.get(WIN).is_some_and(|w| !w.closing));
}

/// 不等回复连发：前一个还在途时下一个回 busy，不送到主线程；任意 1 秒内最多两个。守规矩的
/// 客户端（收到回复再发）不会碰到在途的 busy。
#[test]
fn tab_requests_wait_for_the_previous_reply_and_two_per_second() {
    let (mut h, _) = host("exec cat");
    phone(
        &mut h,
        |c, step| {
            let listed = catalog(c, 1);
            assert_eq!(listed.folders.last().unwrap().key, "home");
            let lease = acquire(c, 2);
            step("hold");
            c.send(&new_tab(10, lease, "home", None)).unwrap();
            c.send(&new_tab(11, lease, "home", None)).unwrap();
            assert_eq!(code(response(c, 11)), "busy", "one in flight");
            step("release");
            let tab = match response(c, 10) {
                Response::TabOpened { tab, .. } => tab,
                other => panic!("expected tab_opened, got {}", code(other)),
            };
            c.send(&Request::CloseTab { id: 12, lease, tab }).unwrap();
            assert_eq!(code(response(c, 12)), "tab_closed", "the reply ended it");
            c.send(&new_tab(13, lease, "home", None)).unwrap();
            assert_eq!(code(response(c, 13)), "busy", "two per second");
            std::thread::sleep(Duration::from_millis(1050));
            c.send(&new_tab(14, lease, "home", None)).unwrap();
            assert_eq!(code(response(c, 14)), "tab_opened");
        },
        |h, name| {
            if name == "release" {
                // 主线程停着的时候只有第一个请求排在队列里。
                assert_eq!(h.tabs(WIN).len(), 1);
            }
        },
    );
    assert_eq!(h.tabs(WIN).len(), 2);
}

/// 没有终端窗口：和 New Window 一样请前端开一个，不把 app 带到前面；窗口第一次定下网格时 tab
/// 开在里面，这时才回复 tab_opened。开不了窗口、窗口一直没来时回通用错误，在途名额跟着让出。
#[test]
fn without_a_window_the_phone_gets_a_new_one() {
    let (mut h, _) = host("exec cat");
    h.app.started = true;
    h.app.set_can_open_windows(true);
    phone(
        &mut h,
        |c, step| {
            catalog(c, 1);
            let lease = acquire(c, 2);
            step("no windows");
            c.send(&new_tab(3, lease, "home", None)).unwrap();
            // 等窗口的时候这个请求还在途：下一个回 busy。
            std::thread::sleep(Duration::from_millis(1050));
            c.send(&Request::CloseTab {
                id: 30,
                lease,
                tab: 4242,
            })
            .unwrap();
            assert_eq!(code(response(c, 30)), "busy", "waiting for the window");
            step("open it");
            let tab = match response(c, 3) {
                Response::TabOpened { tab, .. } => tab,
                other => panic!("expected tab_opened, got {}", code(other)),
            };
            assert!(tab > 0);
            step("opened");
            step("no windows again");
            assert_eq!(
                code(tab_request(c, &new_tab(4, lease, "home", None))),
                "Unsupported",
                "this frontend cannot open windows"
            );
            step("windows allowed");
            // 等过这一秒的速率额度，这个请求要等到 seed 过期才有回复。
            std::thread::sleep(Duration::from_millis(1050));
            c.send(&new_tab(5, lease, "home", None)).unwrap();
            step("never opened");
            assert_eq!(code(response(c, 5)), "Unsupported", "the seed expired");
            // 名额已经让出：下一个不是在途的 busy（速率满了就等一等）。
            assert_eq!(
                code(tab_request(c, &new_tab(6, lease, "home", None))),
                "Unsupported"
            );
        },
        |h, name| match name {
            "no windows" => {
                h.app.close_window(WIN);
                h.app.detach_window(WIN);
                assert!(h.app.windows.ids().is_empty());
                effects(&mut h.app);
            }
            "open it" => {
                let seed = new_window_seed(h);
                h.attach(WIN2, seed);
                // 整个 Sotty 被手机控制：新窗口一出来终端区就归遮罩管，不等下一轮 tick。
                let grid = h.app.windows.view(WIN2).unwrap().chrome.grid;
                let at = ((grid.x + 10.0) as f64 * 2.0, (grid.y + 10.0) as f64 * 2.0);
                assert_eq!(h.app.remote_under(WIN2, at).map(|(_, b)| b), Some(false));
                assert!(h.app.instance_mask().is_some());
            }
            "opened" => {
                let tabs = h.tabs(WIN2);
                assert_eq!(tabs.len(), 1);
                let id = h.app.panes.focused_id(tabs[0]).unwrap();
                let pane = h.app.panes.get(id).unwrap();
                assert_eq!(pane.launch_cwd.as_deref(), Some(home().as_path()));
                assert!(!pane.control.local, "the phone owns the new pane");
                let peer = *h.app.direct.peers.keys().next().unwrap();
                assert!(h.app.direct.revocations.contains(peer, id.get()));
            }
            "no windows again" => {
                h.app.close_window(WIN2);
                h.app.detach_window(WIN2);
                h.app.set_can_open_windows(false);
                effects(&mut h.app);
            }
            "windows allowed" => h.app.set_can_open_windows(true),
            "never opened" => {
                let deadline = Instant::now() + Duration::from_secs(5);
                while h.app.window_seeds.is_empty() {
                    h.app.process_main_queue();
                    assert!(Instant::now() < deadline, "no seed");
                    std::thread::sleep(Duration::from_millis(1));
                }
                // 前端一直没来建窗口：把登记时间往前拨过 SEED_TTL，tick 到点丢掉。
                for (_, at) in h.app.window_seeds.values_mut() {
                    *at -= SEED_TTL;
                }
                h.app.tick(Instant::now());
                assert!(h.app.window_seeds.is_empty());
                h.app.set_can_open_windows(false);
            }
            _ => unreachable!(),
        },
    );
}

/// 手机的请求在主线程队列里：转到它发出 NEW_WINDOW，返回 seed。
fn new_window_seed(h: &mut Offscreen) -> u64 {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        h.app.process_main_queue();
        let seen = effects(&mut h.app);
        assert_quiet(&seen);
        if let Some(seed) = seen.iter().find_map(|e| {
            e.strip_prefix("App(NewWindow(")?
                .strip_suffix("))")?
                .parse::<u64>()
                .ok()
        }) {
            return seed;
        }
        assert!(Instant::now() < deadline, "no NEW_WINDOW");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// folders 参与"变了才推送"：只是多了一个项目根（tab 和 terminal 都没变）也推一次新的 catalog。
#[test]
fn a_new_folder_alone_is_pushed() {
    let (_tmp, base) = temp_base();
    let repo = project(&base, "repo");
    let (mut h, first) = host("exec cat");
    // 字体清单固定成一个文件：它算完哈希也会推送一次，等它到了再改目录。
    let font = base.join("Symbols.ttf");
    std::fs::write(&font, b"font").unwrap();
    h.app.direct.fonts.inject = Some(font);
    let folder = key(&repo);
    phone(
        &mut h,
        move |c, step| {
            let before = catalog(c, 1);
            assert_eq!(
                before
                    .folders
                    .iter()
                    .map(|f| f.key.as_str())
                    .collect::<Vec<_>>(),
                ["home"]
            );
            // 等字体算完（算完也会推送一次）。之后用请求取：请求也更新这个连接上次拿到的
            // catalog，所以 move 以后的推送只能是 folders 变了。
            let mut id = 2;
            let settled = loop {
                let listed = catalog(c, id);
                if !listed.fonts.is_empty() {
                    break listed;
                }
                id += 1;
                std::thread::sleep(Duration::from_millis(20));
            };
            assert_eq!(settled.folders.len(), 1);
            step("move");
            let after = pushed(c, |l| l.folders.len() == 2);
            assert_eq!(after.folders[0].key, folder);
            assert_eq!(after.folders[0].title, "repo");
            assert_eq!(after.fonts, settled.fonts, "fonts unchanged");
            assert!(after.tabs == before.tabs, "tabs unchanged");
            assert!(after.terminals == before.terminals, "terminals unchanged");
        },
        |h, _| {
            put_in(&mut h.app, first, &repo.join("src"));
            wait_roots(&mut h.app, WIN, &[&repo]);
        },
    );
}

/// 租约要现在还控制着实例：Mac 上收回控制以后，手机手里的旧租约开不了也关不了 tab。目录在
/// catalog 发出以后被删掉时回 unknown_folder。
#[test]
fn a_taken_back_lease_or_a_removed_folder_is_refused() {
    let (_tmp, base) = temp_base();
    let repo = project(&base, "repo");
    let (mut h, first) = host("exec cat");
    put_in(&mut h.app, first, &repo.join("src"));
    wait_roots(&mut h.app, WIN, &[&repo]);
    let folder = key(&repo);
    let gone = repo.clone();
    let tab = h.tabs(WIN)[0].get();
    phone(
        &mut h,
        move |c, step| {
            assert_eq!(catalog(c, 1).folders[0].key, folder);
            let lease = acquire(c, 2);
            step("remove the folder");
            assert_eq!(
                code(tab_request(c, &new_tab(3, lease, &folder, None))),
                "unknown_folder"
            );
            assert_eq!(
                code(tab_request(c, &new_tab(4, lease, "home", None))),
                "tab_opened"
            );
            step("take back");
            assert_eq!(
                code(tab_request(c, &new_tab(5, lease, "home", None))),
                "not_controlling"
            );
            assert_eq!(
                code(tab_request(c, &Request::CloseTab { id: 6, lease, tab })),
                "not_controlling"
            );
        },
        |h, name| match name {
            "remove the folder" => std::fs::remove_dir_all(&gone).unwrap(),
            "take back" => h.app.take_local_instance_control(),
            _ => unreachable!(),
        },
    );
    assert_eq!(h.tabs(WIN).len(), 2, "the first tab is still open");
}

/// 关掉 WIN（唯一的窗口）并释放，清掉效果。
fn close_all(h: &mut Offscreen) {
    h.app.close_window(WIN);
    h.app.detach_window(WIN);
    assert!(h.app.windows.ids().is_empty());
    effects(&mut h.app);
}

/// 手机在开着的窗口里开出来的 pane 也登记撤销（和 acquire 时已有的 pane 一样）：连接断了，
/// 网络线程当场撤掉它排着的输入，不等主线程。
#[test]
fn a_pane_the_phone_opens_is_registered_for_revocation() {
    let (mut h, first) = host("exec cat");
    let opened = Arc::new(std::sync::Mutex::new(0u64));
    let out = opened.clone();
    phone(
        &mut h,
        move |c, step| {
            catalog(c, 1);
            let lease = acquire(c, 2);
            let terminal = match tab_request(c, &new_tab(3, lease, "home", Some(WIN.0))) {
                Response::TabOpened { terminal, .. } => terminal,
                other => panic!("expected tab_opened, got {}", code(other)),
            };
            *out.lock().unwrap() = terminal;
            step("opened");
        },
        move |h, _| {
            let peer = *h.app.direct.peers.keys().next().unwrap();
            let terminal = *opened.lock().unwrap();
            let revocations = &h.app.direct.revocations;
            assert!(revocations.contains(peer, first.get()), "open at acquire");
            assert!(revocations.contains(peer, terminal), "opened by the phone");
        },
    );
}

/// 主目录只以最后的 Home 出现一次。项目根就是主目录（在 ~ 里、上面没有 .git 的 tab）时不单列，
/// 最后那项的 key 用这个分组的 key，tabs[].group.key 对得上；没有这个分组时 key 是 "home"。
#[test]
fn home_is_listed_once() {
    use crate::session::remote_direct::direct_folders;
    let home = Path::new("/Users/someone");
    let sotty: Arc<Path> = Arc::from(Path::new("/p/sotty"));
    for (roots, home_key) in [
        (
            vec![Arc::from(home), sotty.clone()],
            "folder:/Users/someone",
        ),
        (vec![sotty.clone()], "home"),
    ] {
        let (folders, dirs) = direct_folders(&roots, Some(home));
        assert_eq!(
            listed(&folders),
            [
                ("folder:/p/sotty".into(), "sotty".into(), "/p/sotty".into()),
                (home_key.into(), "Home".into(), "/Users/someone".into()),
            ],
            "{home_key}"
        );
        assert_eq!(dirs, [sotty.clone(), Arc::from(home)]);
    }
}

/// `$HOME` 带结尾斜杠：主目录是分组时，Home 的 key、路径和目录都用那个项目根，key 和
/// tabs[].group.key 一样是 `folder:/Users/someone`；不是分组时路径和目录也不带斜杠。
#[test]
fn home_with_a_trailing_slash_keys_like_its_group() {
    use crate::session::remote_direct::direct_folders;
    let root: Arc<Path> = Arc::from(Path::new("/Users/someone"));
    let sotty: Arc<Path> = Arc::from(Path::new("/p/sotty"));
    for (roots, home_key) in [
        (vec![root.clone(), sotty.clone()], "folder:/Users/someone"),
        (vec![sotty.clone()], "home"),
    ] {
        let (folders, dirs) = direct_folders(&roots, Some(Path::new("/Users/someone/")));
        assert_eq!(
            listed(&folders).last().unwrap(),
            &(home_key.into(), "Home".into(), "/Users/someone".into()),
        );
        // Path 按组成部分比，结尾的斜杠比不出来：比字符串。
        assert_eq!(
            dirs.last().unwrap().as_os_str(),
            "/Users/someone",
            "{home_key}"
        );
    }
}

/// 测试用的主目录：临时目录下的 home（没有 .git，项目根就是它自己）。`slash` 时 `$HOME` 带结尾
/// 斜杠。
fn fake_home(h: &mut Offscreen, base: &Path, slash: bool) -> PathBuf {
    let home = base.join("home");
    std::fs::create_dir(&home).unwrap();
    let mut raw = home.clone().into_os_string();
    if slash {
        raw.push("/");
    }
    h.app.test_home = Some(Some(raw.into()));
    home
}

/// 主目录成了文件夹分组（key 是 `folder:<主目录>`）以后，new_tab 用这个 key 和 "home" 都开在
/// 主目录里。
#[test]
fn both_home_keys_open_in_home() {
    let (_tmp, base) = temp_base();
    let (mut h, first) = host("exec cat");
    let home = fake_home(&mut h, &base, false);
    put_in(&mut h.app, first, &home);
    wait_roots(&mut h.app, WIN, &[&home]);
    let home_key = key(&home);
    let wanted = home.clone();
    phone(
        &mut h,
        move |c, step| {
            assert_eq!(
                listed(&catalog(c, 1).folders),
                [(home_key.clone(), "Home".into(), home.display().to_string())]
            );
            let lease = acquire(c, 2);
            for (id, folder) in [(3, home_key.as_str()), (4, "home")] {
                assert_eq!(
                    code(tab_request(c, &new_tab(id, lease, folder, Some(WIN.0)))),
                    "tab_opened",
                    "{folder}"
                );
            }
            step("opened");
        },
        move |h, _| {
            let tabs = h.tabs(WIN);
            assert_eq!(tabs.len(), 3);
            for tab in &tabs[1..] {
                let pane = h.app.panes.focused(*tab).unwrap();
                assert_eq!(pane.launch_cwd.as_deref(), Some(wanted.as_path()));
            }
        },
    );
}

/// 手机按主目录是分组时的 catalog（key `folder:<主目录>`）发 new_tab，在途时 ~ 里的 tab 离开了
/// 主目录、catalog 改推 "home"：这个 key 照样开在主目录里。`$HOME` 带结尾斜杠时也一样。
#[test]
fn a_home_group_key_still_opens_after_home_stops_being_a_group() {
    for slash in [false, true] {
        let (_tmp, base) = temp_base();
        let repo = project(&base, "repo");
        let (mut h, first) = host("exec cat");
        let home = fake_home(&mut h, &base, slash);
        put_in(&mut h.app, first, &home);
        wait_roots(&mut h.app, WIN, &[&home]);
        let home_key = key(&home);
        let wanted = home.clone();
        phone(
            &mut h,
            move |c, step| {
                let last = catalog(c, 1).folders.pop().unwrap();
                assert_eq!(last.key, home_key, "slash {slash}");
                let lease = acquire(c, 2);
                step("leave home");
                pushed(c, |l| l.folders.last().is_some_and(|f| f.key == "home"));
                assert_eq!(
                    code(tab_request(c, &new_tab(3, lease, &home_key, Some(WIN.0)))),
                    "tab_opened",
                    "slash {slash}"
                );
                step("opened");
            },
            move |h, name| match name {
                "leave home" => {
                    put_in(&mut h.app, first, &repo);
                    wait_roots(&mut h.app, WIN, &[&repo]);
                }
                "opened" => {
                    let tabs = h.tabs(WIN);
                    assert_eq!(tabs.len(), 2);
                    let pane = h.app.panes.focused(tabs[1]).unwrap();
                    assert_eq!(pane.launch_cwd.as_deref(), Some(wanted.as_path()));
                }
                _ => unreachable!(),
            },
        );
    }
}

/// `$HOME` 带结尾斜杠，Mac 自己开的第一个 tab（没有来源，从主目录起）：启动目录存成不带斜杠的
/// 写法，shell 报 OSC 7 之前分组的 key 和 Home 的路径也不带。主目录不再是分组以后，按旧 key
/// 发的 new_tab 照样开在主目录里，catalog 的 key 和路径全程不带斜杠。
#[test]
fn a_mac_tab_in_a_slashed_home_keys_home_without_the_slash() {
    let (_tmp, base) = temp_base();
    let repo = project(&base, "repo");
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.app.core_factory = Some(Box::new(|config| {
        Box::new(sotty_vt::Terminal::new(config.clone()))
    }));
    h.app.test_shell = Some(("/bin/sh".into(), vec!["-c".into(), "exec cat".into()]));
    let home = fake_home(&mut h, &base, true);
    h.app.set_group_by(GroupBy::Folder);
    h.app.open_tab(WIN);
    let tab = h.tabs(WIN)[0];
    let first = h.app.panes.focused_id(tab).unwrap();
    // Path 按组成部分比，结尾的斜杠比不出来：比字符串。
    let launch = h.app.panes.get(first).unwrap().launch_cwd.clone().unwrap();
    assert_eq!(launch.as_os_str(), home.as_os_str());
    wait_roots(&mut h.app, WIN, &[&home]);
    let (home_key, path) = (key(&home), home.display().to_string());
    let repo_entry = (key(&repo), "repo".to_owned(), repo.display().to_string());
    let wanted = home.clone();
    phone(
        &mut h,
        move |c, step| {
            let grouped = catalog(c, 1);
            assert_eq!(
                listed(&grouped.folders),
                [(home_key.clone(), "Home".into(), path.clone())]
            );
            assert_eq!(
                grouped.tabs[0].group.as_ref().map(|g| g.key.as_str()),
                Some(home_key.as_str())
            );
            let lease = acquire(c, 2);
            step("leave home");
            let ungrouped = pushed(c, |l| l.folders.last().is_some_and(|f| f.key == "home"));
            assert_eq!(
                listed(&ungrouped.folders),
                [repo_entry, ("home".into(), "Home".into(), path.clone())]
            );
            assert_eq!(
                code(tab_request(c, &new_tab(3, lease, &home_key, Some(WIN.0)))),
                "tab_opened"
            );
            step("opened");
        },
        move |h, name| match name {
            "leave home" => {
                put_in(&mut h.app, first, &repo);
                wait_roots(&mut h.app, WIN, &[&repo]);
            }
            "opened" => {
                let tabs = h.tabs(WIN);
                assert_eq!(tabs.len(), 2);
                let pane = h.app.panes.focused(tabs[1]).unwrap();
                let launch = pane.launch_cwd.as_deref().unwrap();
                assert_eq!(launch.as_os_str(), wanted.as_os_str());
            }
            _ => unreachable!(),
        },
    );
}

/// 调用方给的启动目录（命令行的 `--cwd`、拖进来的文件夹、恢复的目录）带结尾斜杠和中间的 `.`：
/// 存下的启动目录（OSC 7 之前分组用的）也去掉。
#[test]
fn a_given_launch_directory_is_stored_without_the_slash() {
    let (_tmp, base) = temp_base();
    let (mut h, _) = host("exec cat");
    let dir = base.join("dir");
    std::fs::create_dir(&dir).unwrap();
    let mut given = dir.join(".").into_os_string();
    given.push("/");
    let tab = h
        .app
        .open_tab_placed(WIN, TabPlace::End, Some(given.into()))
        .unwrap();
    let pane = h.app.panes.focused(tab).unwrap();
    let launch = pane.launch_cwd.as_deref().unwrap();
    assert_eq!(launch.as_os_str(), dir.as_os_str());
}

/// 项目根是主目录、写法带结尾斜杠（`folder:<主目录>/`，不该再出现，防万一）：主目录不再是分组
/// 以后，按这个 key 发的 new_tab 也按路径认作主目录，开在主目录里。
#[test]
fn a_home_group_key_with_a_slash_still_opens_home() {
    let (_tmp, base) = temp_base();
    let repo = project(&base, "repo");
    let (mut h, first) = host("exec cat");
    let home = fake_home(&mut h, &base, true);
    let mut slashed = home.clone().into_os_string();
    slashed.push("/");
    let slashed = PathBuf::from(slashed);
    put_in(&mut h.app, first, &slashed);
    wait_roots(&mut h.app, WIN, &[&home]);
    let old_key = format!("{}/", key(&home));
    let wanted = home.clone();
    phone(
        &mut h,
        move |c, step| {
            let last = catalog(c, 1).folders.pop().unwrap();
            assert_eq!(last.key, old_key);
            let lease = acquire(c, 2);
            step("leave home");
            pushed(c, |l| l.folders.last().is_some_and(|f| f.key == "home"));
            assert_eq!(
                code(tab_request(c, &new_tab(3, lease, &old_key, Some(WIN.0)))),
                "tab_opened"
            );
            step("opened");
        },
        move |h, name| match name {
            "leave home" => {
                put_in(&mut h.app, first, &repo);
                wait_roots(&mut h.app, WIN, &[&repo]);
            }
            "opened" => {
                let tabs = h.tabs(WIN);
                assert_eq!(tabs.len(), 2);
                let pane = h.app.panes.focused(tabs[1]).unwrap();
                let launch = pane.launch_cwd.as_deref().unwrap();
                assert_eq!(launch.as_os_str(), wanted.as_os_str());
            }
            _ => unreachable!(),
        },
    );
}

/// 没有 `HOME` 时 folders 里没有 Home，"home" 不是能开 tab 的文件夹：回 unknown_folder，不开。
#[test]
fn without_home_the_home_key_is_unknown() {
    let (_tmp, base) = temp_base();
    let repo = project(&base, "repo");
    let (mut h, first) = host("exec cat");
    h.app.test_home = Some(None);
    put_in(&mut h.app, first, &repo);
    wait_roots(&mut h.app, WIN, &[&repo]);
    let folder = key(&repo);
    phone(
        &mut h,
        move |c, step| {
            let keys: Vec<String> = catalog(c, 1).folders.into_iter().map(|f| f.key).collect();
            assert_eq!(keys, [folder]);
            let lease = acquire(c, 2);
            assert_eq!(
                code(tab_request(c, &new_tab(3, lease, "home", Some(WIN.0)))),
                "unknown_folder"
            );
            step("check");
        },
        |h, _| assert_eq!(h.tabs(WIN).len(), 1),
    );
}

/// 等新窗口的时候 Mac 收回了控制：窗口出来时不再在手机要的文件夹里开 tab，照普通的 New Window
/// 开；手机收到 not_controlling，在途名额跟着让出。
#[test]
fn control_taken_back_while_the_window_opens() {
    let (_tmp, base) = temp_base();
    let repo = project(&base, "repo");
    let (mut h, first) = host("exec cat");
    h.app.started = true;
    h.app.set_can_open_windows(true);
    put_in(&mut h.app, first, &repo.join("src"));
    wait_roots(&mut h.app, WIN, &[&repo]);
    let folder = key(&repo);
    phone(
        &mut h,
        move |c, step| {
            assert_eq!(catalog(c, 1).folders[0].key, folder);
            let lease = acquire(c, 2);
            // 停住主线程：关掉窗口以后不推新的 catalog，这个连接的清单里还有 repo。
            step("hold");
            c.send(&new_tab(3, lease, &folder, None)).unwrap();
            step("take back, then open");
            assert_eq!(code(response(c, 3)), "not_controlling");
            // 名额已经让出：等过速率的一秒，下一个不是在途的 busy。
            std::thread::sleep(Duration::from_millis(1050));
            c.send(&new_tab(4, lease, "home", None)).unwrap();
            assert_eq!(code(response(c, 4)), "not_controlling");
        },
        move |h, name| match name {
            "hold" => close_all(h),
            "take back, then open" => {
                let seed = new_window_seed(h);
                h.app.take_local_instance_control();
                h.attach(WIN2, seed);
                let tabs = h.tabs(WIN2);
                assert_eq!(tabs.len(), 1, "opened like New Window");
                let pane = h.app.panes.focused(tabs[0]).unwrap();
                assert_ne!(pane.launch_cwd.as_deref(), Some(repo.as_path()));
                assert!(pane.control.local);
                let grid = h.app.windows.view(WIN2).unwrap().chrome.grid;
                let at = ((grid.x + 10.0) as f64 * 2.0, (grid.y + 10.0) as f64 * 2.0);
                assert_eq!(h.app.remote_under(WIN2, at), None);
            }
            _ => unreachable!(),
        },
    );
}

/// 前端在新窗口第一次定下网格之前就释放了它：不开 tab，手机收到通用错误，名额让出。
#[test]
fn a_window_freed_before_its_layout_answers_the_phone() {
    let (mut h, _) = host("exec cat");
    h.app.started = true;
    h.app.set_can_open_windows(true);
    phone(
        &mut h,
        |c, step| {
            catalog(c, 1);
            let lease = acquire(c, 2);
            step("no windows");
            c.send(&new_tab(3, lease, "home", None)).unwrap();
            step("free it");
            assert_eq!(code(response(c, 3)), "Unsupported");
            std::thread::sleep(Duration::from_millis(1050));
            c.send(&Request::CloseTab {
                id: 4,
                lease,
                tab: 4242,
            })
            .unwrap();
            assert_eq!(code(response(c, 4)), "unknown_tab", "the slot was released");
        },
        |h, name| match name {
            "no windows" => close_all(h),
            "free it" => {
                let seed = new_window_seed(h);
                h.attach_unlaid(WIN2, seed);
                h.app.detach_window(WIN2);
                assert!(h.app.windows.ids().is_empty());
            }
            _ => unreachable!(),
        },
    );
}

/// 正在关的窗口（前端还没释放）不算开着：指定它时回 unknown_window，不指定时开在后面开着的
/// 窗口里。
#[test]
fn a_closing_window_is_not_a_target() {
    let (mut h, _) = host("exec cat");
    h.attach(WIN2, 0);
    h.app.focus_changed(WIN, true);
    h.app.focus_changed(WIN, false);
    h.app.focus_changed(WIN2, true);
    phone(
        &mut h,
        |c, step| {
            catalog(c, 1);
            let lease = acquire(c, 2);
            step("close WIN2");
            assert_eq!(
                code(tab_request(c, &new_tab(3, lease, "home", Some(WIN2.0)))),
                "unknown_window"
            );
            assert_eq!(
                code(tab_request(c, &new_tab(4, lease, "home", None))),
                "tab_opened"
            );
            step("check");
        },
        |h, name| match name {
            "close WIN2" => {
                h.app.close_window(WIN2);
                assert!(h.app.windows.get(WIN2).unwrap().closing);
                assert_eq!(h.app.window_order().first(), Some(&WIN2));
            }
            "check" => {
                assert_eq!(h.tabs(WIN).len(), 2, "opened in the open window");
                assert!(h.tabs(WIN2).is_empty());
            }
            _ => unreachable!(),
        },
    );
}
