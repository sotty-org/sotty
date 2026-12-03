use super::*;

mod chrome_reserve;
#[cfg(unix)]
mod control_ui;
mod frame_wake;
mod layers;
#[cfg(unix)]
mod remote;
mod remote_chrome;
#[cfg(unix)]
mod remote_direct;
#[cfg(unix)]
mod remote_instance;
#[cfg(unix)]
mod remote_share;
#[cfg(target_os = "macos")]
mod remote_tabs;

const GRID: GridSize = GridSize {
    cols: 80,
    rows: 24,
    cell_width_px: 16,
    cell_height_px: 32,
};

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
    modes: Arc<std::sync::Mutex<sotty_core::Modes>>,
    /// 快照里的选区，画下一帧时进快照。
    span: Arc<std::sync::Mutex<Option<sotty_core::SelectionSpan>>>,
    /// 视口，画下一帧时进快照。
    viewport: Arc<std::sync::Mutex<sotty_core::Viewport>>,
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

/// 不带修饰键的普通按键。
fn plain_key(c: char) -> KeyInput {
    let key = sotty_core::Key::Char(c);
    KeyInput {
        event: sotty_core::KeyEvent {
            logical: key,
            unmodified: key,
            base_layout: None,
            location: sotty_core::KeyLocation::Standard,
            state: KeyState::Press,
            mods: sotty_core::Modifiers::empty(),
            text: None,
        },
        mods: sotty_core::Modifiers::empty(),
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

/// 给 pane 报一个 agent 状态（像 hook 那样），走状态变了以后的处理。
fn report(app: &mut Session, pane: PaneId, state: sotty_agents::AgentState) {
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

/// OSC 7501 的根记录报了 `state` 和 `msg`（[`sotty_agents::osc::OscOutcome`] 的 detail，原文，
/// 还没清理）。
fn report_osc(app: &mut Session, pane: PaneId, state: sotty_agents::AgentState, msg: Option<&str>) {
    let outcome = sotty_agents::osc::OscOutcome {
        state: Some(state),
        agent: None,
        detail: msg.map(Into::into),
        title: None,
    };
    app.panes
        .get_mut(pane)
        .unwrap()
        .agent
        .on_osc(outcome, Instant::now());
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
    use sotty_agents::AgentState;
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

/// 状态的 tooltip 按 tab 栏画的那份汇总，出在 tab 上右边那一格以外的地方：有状态时说状态，
/// agent 绕过权限确认时加一行。指针移进那一格换成 "Close Tab"，移出来换回去，每次只发一条
/// SetTooltip。Idle 时没有状态，tab 上就没有 tooltip，bypass 看不出来；那一格照样是 × 的。
#[test]
#[cfg(target_os = "macos")]
fn the_status_tooltip_mentions_bypass_and_the_slot_says_close_tab() {
    use sotty_agents::AgentState;
    use sotty_agents::process::DetectedAgent;
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    // 不再 render、tick：那会跑进程探测，发现不是 agent，把状态清掉。
    let detected = DetectedAgent {
        kind: sotty_agents::AgentKind::Claude,
        pid: 10,
        version: None,
        bypass: true,
        resume_args: None,
        session: None,
        cwd: None,
    };
    h.app
        .panes
        .get_mut(tab.pane)
        .unwrap()
        .agent
        .on_detected(Some(detected), None, Instant::now());
    report(&mut h.app, tab.pane, AgentState::Working);
    let rects = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).tabs[0]
    };
    // scale 是 1，指针的物理坐标就是逻辑坐标。
    let tip_at = |app: &mut Session, r: Rect| {
        ws_mut(app).pointer = Some((f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0)));
        app.update_tooltip(WIN);
        app.windows.view(WIN).unwrap().tooltip.clone()
    };
    drain(&mut h.app, |_| {});
    let working = Some("Working\nPermissions bypassed");
    assert_eq!(tip_at(&mut h.app, rects.title).as_deref(), working);
    assert_eq!(
        tip_at(&mut h.app, rects.slot).as_deref(),
        Some(tabbar::CLOSE_TAB_TOOLTIP)
    );
    assert_eq!(tip_at(&mut h.app, rects.title).as_deref(), working);
    let mut sent = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(WIN, WindowEffect::SetTooltip(text)) = effect {
            sent.push(text);
        }
    });
    assert_eq!(
        sent.iter().map(Option::as_deref).collect::<Vec<_>>(),
        [working, Some(tabbar::CLOSE_TAB_TOOLTIP), working]
    );
    report(&mut h.app, tab.pane, AgentState::Idle);
    assert_eq!(tip_at(&mut h.app, rects.title), None);
    assert_eq!(
        tip_at(&mut h.app, rects.slot).as_deref(),
        Some(tabbar::CLOSE_TAB_TOOLTIP)
    );
}

/// agent 的说明（7501 的 msg）清理过以后另起一行，接在画出来的状态 tooltip 后面；Working
/// 时不写。
#[test]
#[cfg(target_os = "macos")]
fn the_status_tooltip_carries_the_agents_message() {
    use sotty_agents::{AgentState, BlockedReason};
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    let title = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).tabs[0].title
    };
    let tip = |app: &mut Session| {
        ws_mut(app).pointer = Some((
            f64::from(title.x + title.w / 2.0),
            f64::from(title.y + title.h / 2.0),
        ));
        app.update_tooltip(WIN);
        app.windows.view(WIN).unwrap().tooltip.clone()
    };
    report_osc(
        &mut h.app,
        tab.pane,
        AgentState::Error(None),
        Some("API request failed:\n\u{202E}connection refused"),
    );
    assert_eq!(
        tip(&mut h.app).as_deref(),
        Some("Error\nAPI request failed: connection refused")
    );
    let auth = AgentState::Blocked(Some(BlockedReason::Auth));
    report_osc(
        &mut h.app,
        tab.pane,
        auth,
        Some("Run /login to authenticate"),
    );
    assert_eq!(
        tip(&mut h.app).as_deref(),
        Some("Waiting for sign-in\nRun /login to authenticate")
    );
    report_osc(
        &mut h.app,
        tab.pane,
        AgentState::Working,
        Some("Reading files"),
    );
    assert_eq!(tip(&mut h.app).as_deref(), Some("Working"));
    report_osc(&mut h.app, tab.pane, AgentState::Done, None);
    assert_eq!(tip(&mut h.app).as_deref(), Some("Done"));
}

/// 指针停着不动，tooltip 也没变：动画期间每帧都会算一次 tooltip，不能每帧都重发 SetTooltip。
#[test]
#[cfg(target_os = "macos")]
fn a_resting_pointer_sends_the_tooltip_once() {
    use sotty_agents::AgentState;
    let clip = clipboard();
    let mut h = offscreen_at(session(&clip, Arc::new(NoWake)), (1000, 600), 1.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    h.app.render(WIN);
    report_osc(
        &mut h.app,
        tab.pane,
        AgentState::Error(None),
        Some("Overloaded"),
    );
    drain(&mut h.app, |_| {});
    let title = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w).tabs[0].title
    };
    ws_mut(&mut h.app).pointer = Some((
        f64::from(title.x + title.w / 2.0),
        f64::from(title.y + title.h / 2.0),
    ));
    h.app.update_tooltip(WIN);
    h.app.update_tooltip(WIN);
    let mut sent = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(WIN, WindowEffect::SetTooltip(tip)) = effect {
            sent.push(tip);
        }
    });
    assert_eq!(sent, [Some("Error\nOverloaded".to_owned())]);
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

/// 宿主给的配置文件（Swift 外壳的 `config_dir`）：Settings 打开的、写模板的都是它。
#[test]
fn the_settings_file_is_the_one_the_host_gave() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sotty/config.toml");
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

/// Open settings file 在交给编辑器之前就失败了：Rust 不自己弹，原因经 `AppEffect::SettingsFailed`
/// 交给前端（它决定弹在设置窗口上还是交回 `settings_failed`）。写不了模板（路径是个目录）、没有
/// 配置路径，各一次，都只有这一个效果，终端窗口上没有提示。
#[test]
#[cfg(target_os = "macos")]
fn a_settings_file_failure_goes_to_the_frontend() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::create_dir(&path).unwrap();
    let clip = clipboard_with(|_| {});
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let effects = |app: &mut Session| {
        let mut failed = Vec::new();
        let mut notices = 0;
        drain(app, |effect| match effect {
            Effect::App(AppEffect::SettingsFailed(reason)) => failed.push(reason),
            Effect::App(AppEffect::OpenTextEditor(p)) => panic!("opened {}", p.display()),
            Effect::Window(_, WindowEffect::ShowSheet { .. }) => notices += 1,
            _ => {}
        });
        (failed, notices)
    };

    h.app.set_config_path(path.clone());
    h.app.open_settings_file();
    let want = format!("{}: it is not a regular file", path.display());
    assert_eq!(effects(&mut h.app), (vec![want.clone()], 0));
    // 原因里有路径，效果队列打日志时不能带出来。
    let debug = format!("{:?}", AppEffect::SettingsFailed(want));
    assert!(!debug.contains("config.toml"), "{debug}");

    h.app.config_path = None;
    h.app.open_settings_file();
    assert_eq!(
        effects(&mut h.app),
        (
            vec!["Neither XDG_CONFIG_HOME nor HOME is set.".to_owned()],
            0
        )
    );
}

/// 前端弹不了时调回 `settings_failed`：在终端窗口上弹一次提示，不再发 `SettingsFailed`。
#[test]
#[cfg(target_os = "macos")]
fn settings_failed_shows_one_notice() {
    let clip = clipboard_with(|_| {});
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.settings_failed("detail");
    let mut shown = Vec::new();
    drain(&mut h.app, |effect| match effect {
        Effect::App(AppEffect::SettingsFailed(_)) => panic!("sent SettingsFailed again"),
        Effect::Window(WIN, WindowEffect::ShowSheet { sheet, .. }) => shown.push(sheet),
        _ => {}
    });
    let notice = crate::dialog::NoticeSpec {
        kind: NoticeKind::SettingsFailed,
        title: crate::settings::OPEN_FAILED_TITLE.into(),
        body: "detail".into(),
    };
    assert_eq!(shown, [crate::dialog::SheetSpec::Notice(notice)]);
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

/// 窗口是一个不挂在任何窗口上的 CAMetalLayer：不开窗口、不抢焦点（sotty-render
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
    fn attach(&mut self, win: WindowId, seed: u64) {
        self.attach_unlaid(win, seed);
        self.app.set_titlebar(win, TitlebarMetrics::default());
    }

    /// 只 attach，前端还没报标题栏，窗口还没第一次定下网格。
    fn attach_unlaid(&mut self, win: WindowId, seed: u64) {
        let layer = objc2_quartz_core::CAMetalLayer::new();
        let ptr = &*layer as *const objc2_quartz_core::CAMetalLayer as *mut std::ffi::c_void;
        // SAFETY: layer 放进 more，比 Session 晚 drop。
        unsafe {
            self.app.attach_window(
                win,
                SurfaceTargetUnsafe::CoreAnimationLayer(ptr),
                (800, 500),
                2.0,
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
fn paste_right_after_copy_link_reads_the_link() {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    let tab = open_fake_tab(&mut app, "exec sleep 30", None).tab;
    // 在链接上右键弹了菜单，选了 Copy Link，紧跟着 ⌘V。
    app.context_target = Some((
        WIN,
        ContextTarget::Grid {
            tab,
            link: Some(osc8_link("https://example.com/a")),
        },
    ));
    app.main_message(MainMsg::ContextCommand(context_menu::id(Item::CopyLink)));
    app.perform(WIN, Action::Paste);
    assert_eq!(
        clip.borrow().reads,
        [Some("https://example.com/a".to_owned())]
    );
}

fn clipboard_with(fill: impl FnOnce(&mut FakeClipboard)) -> Rc<std::cell::RefCell<FakeClipboard>> {
    let mut clip = FakeClipboard {
        change_count: 1,
        ..Default::default()
    };
    fill(&mut clip);
    Rc::new(std::cell::RefCell::new(clip))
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

/// 左键在 `at`（逻辑 pt，测试窗口的 scale 是 1）按下再松开。前端不给连击次数（别的平台，
/// 或者 macOS 上读不到时）。
#[cfg(target_os = "macos")]
fn click_at(app: &mut Session, at: (f32, f32)) {
    clicks_at(app, at, None);
}

/// 同 [`click_at`]，前端给了连击次数。
#[cfg(target_os = "macos")]
fn clicks_at(app: &mut Session, at: (f32, f32), count: Option<u8>) {
    app.pointer_moved(WIN, (f64::from(at.0), f64::from(at.1)));
    app.mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, count);
    app.mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, count);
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
        ws(&h.app).tab_layout(w).tabs[0].title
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
    use sotty_agents::AgentState;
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

/// scale 1、1000×600 的窗口，配置的 tab 位置是 `placement`，侧栏宽 300。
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
    offscreen_at(app, (1000, 600), 1.0)
}

/// 发给前端的 tab 列表（TABS_CHANGED）。
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq)]
enum NativeFx {
    Tabs(Vec<(TabId, String)>, Option<TabId>),
}

/// 像 sotty-ffi 那样先同步再派发，收下 tab 列表。
#[cfg(target_os = "macos")]
fn native_fx(app: &mut Session) -> Vec<NativeFx> {
    app.sync_native_chrome();
    let mut out = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(WIN, WindowEffect::TabsChanged { tabs, active }) = effect {
            out.push(NativeFx::Tabs(
                tabs.into_iter().map(|t| (t.id, t.title)).collect(),
                active,
            ));
        }
    });
    out
}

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
    h.attach(WIN2, 1);
    assert!(h.app.window_seeds.is_empty(), "taken");
    assert_eq!(h.tabs(WIN2).len(), 1);
    h.attach(WIN3, 0);
    assert_eq!(h.tabs(WIN3).len(), 1);
    h.attach(WindowId(10), 99);
    assert_eq!(h.tabs(WindowId(10)).len(), 1);
    // 之后的 set_titlebar（尺寸、全屏）不再开。
    h.app.set_titlebar(WIN2, TitlebarMetrics::default());
    assert_eq!(h.tabs(WIN2).len(), 1);
}

/// 跨窗口 move_tab：pane 和进程不变，在目标窗口成为活动 tab；源窗口里跟它有关的状态清掉，
/// 两个窗口都发 TABS_CHANGED；源窗口空了就关掉，不问。
#[test]
#[cfg(target_os = "macos")]
fn moving_a_tab_to_another_window() {
    let mut h = native_window(TabPlacement::Top);
    h.attach(WIN2, 0);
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
    config.font.family = "Sotty No Such Font".into();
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
    h.attach(WIN2, 0);
    let again = notices_within(&mut h.app, (took * 3).max(Duration::from_secs(1)));
    assert_eq!(again, []);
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

/// 每个窗口有自己的 GPU device：tab、pane 挪到别的窗口以后，它们的 view 要在新窗口里重建，
/// 不然画新窗口时 wgpu 报 "Cannot get BufferId…" panic（复查员 ac7 发现）。两个窗口一样大，
/// 行列数不变，不会因为 resize 碰巧重建。
#[test]
#[cfg(target_os = "macos")]
fn panes_moved_to_another_window_draw_there() {
    let clip = clipboard();
    let app = session(&clip, Arc::new(NoWake));
    // 和 attach 接的 WIN2 一样大
    let mut h = offscreen_at(app, (800, 500), 2.0);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    h.attach(WIN2, 0);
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

/// 悬停的链接记在 pane 上：pane 挪进别的窗口以后还在（新窗口的渲染器照样画它，见 sotty-render 的
/// `a_pane_drawn_by_another_renderer_is_rebuilt_there`），指针在原来的窗口里再一动就清掉：指针
/// 下面已经不是它了。
#[test]
#[cfg(target_os = "macos")]
fn a_hovered_link_moves_with_its_pane_until_the_pointer_moves() {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    h.app.started = true;
    h.attach(WIN2, 0);
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let c = split_fake(&mut h.app, a.tab, "exec sleep 30");
    drain(&mut h.app, |_| {});
    let link = crate::pane::HoveredLink::Osc8(sotty_core::Hyperlink {
        id: sotty_core::HyperlinkId(std::num::NonZeroU32::new(7).unwrap()),
        uri: "https://example.com/a".into(),
    });
    h.app.set_hover(WIN, Some((c.pane, link)));
    let hovered = |app: &Session| {
        let pane = app.panes.get(c.pane).unwrap();
        pane.hovered_link.as_ref().map(|l| l.target().to_owned())
    };
    let uri = Some("https://example.com/a".to_owned());
    assert_eq!(hovered(&h.app), uri);
    h.app.frame(WIN);

    h.app.pane_move_to_tab(WIN2, c.pane, 0);
    let moved = h.app.panes.tab_of(c.pane).unwrap();
    assert_eq!(h.app.windows.of_tab(moved), Some(WIN2));
    assert_eq!(hovered(&h.app), uri, "moved with its pane");
    drain(&mut h.app, |_| {});
    h.app.frame(WIN2);
    h.app.frame(WIN);

    h.app.pointer_moved(WIN, px(200.0, 200.0));
    assert_eq!(hovered(&h.app), None);
}

/// 拖出开的新窗口（`Seed::Tab`）真的把挪过去的 tab 画出来：它的 pane 在原来的窗口里画过，view
/// 是那个窗口的渲染器建的，新窗口的渲染器要自己重建（sotty-render 的 `PaneView::adopt`）。两个
/// 窗口都画到 present 成功，没有 wgpu 错误。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_torn_into_a_new_window_is_drawn_there() {
    let mut h = native_window(TabPlacement::Top);
    h.app.set_can_open_windows(true);
    h.app.started = true;
    let a = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let b = open_fake_tab(&mut h.app, "exec sleep 30", None);
    split_fake(&mut h.app, b.tab, "exec sleep 30");
    drain(&mut h.app, |_| {});
    presented(&mut h.app, WIN);
    drain(&mut h.app, |_| {});

    h.app.tab_move_to_new_window(WIN, b.tab);
    assert_eq!(effects(&mut h.app), ["App(NewWindow(1))"]);
    h.attach(WIN2, 1);
    assert_eq!(h.tabs(WIN2), [b.tab]);
    assert_eq!(h.tabs(WIN), [a.tab]);
    drain(&mut h.app, |_| {});
    presented(&mut h.app, WIN2);
    presented(&mut h.app, WIN);
}

/// 画 `win`，直到 present 成功（字形还在 worker 里时是 NeedsRedraw，等一下再画），最多一秒。
/// 每次画之前把失败次数设成 1：present 成功会清零，NeedsRedraw 加一，跳过（尺寸是 0 之类）不动，
/// 所以跳过不会被当成画出来了。
#[cfg(target_os = "macos")]
fn presented(app: &mut Session, win: WindowId) {
    for _ in 0..50 {
        app.windows.view_mut(win).unwrap().retry.failures = 1;
        app.frame(win);
        let w = app.windows.view(win).unwrap();
        assert_eq!(w.renderer.gpu_error_count(), 0);
        match w.retry.failures {
            0 => return,
            2 => std::thread::sleep(Duration::from_millis(20)),
            n => panic!("{win:?} skipped the frame ({n})"),
        }
    }
    panic!("{win:?} never presented");
}

/// 一个 tab 上下分成 a（上）、b（下），焦点在 b。返回两个 pane 的矩形（逻辑 pt）。
#[cfg(target_os = "macos")]
fn stacked_panes() -> (Offscreen, FakeTab, FakeTab, Rect, Rect) {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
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

/// 右键菜单目标里的 OSC 8 链接。
fn osc8_link(uri: &str) -> crate::pane::HoveredLink {
    crate::pane::HoveredLink::Osc8(sotty_core::Hyperlink {
        id: sotty_core::HyperlinkId(std::num::NonZeroU32::new(1).unwrap()),
        uri: uri.into(),
    })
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

mod a11y_chrome;
mod agents;
mod bell;
mod clipboard;
mod config_apply;
mod dialogs;
mod dragdrop;
mod events;
mod find;
mod grid_mouse;
mod grouping;
mod input;
mod lifecycle;
mod links;
mod menus;
mod native_tabs;
mod pointer;
mod render;
mod resize;
mod resize_bench;
mod restore;
mod tabs;
mod update;
