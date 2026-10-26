//! 查找栏（S1）的接线：命令、kelp.h 的 find_* 调用、后台扫描的结果和每轮 tick 的同步。内核是真的
//! kelp-vt（fake 内核不支持搜索）。

use super::events::{ChanWake, open_vt_tab};
use super::*;
use crate::find::Status;

/// 查找栏收到的效果。
#[derive(Default, Debug)]
struct Bar {
    /// FIND_SHOW：查询串的字节数和 focus。
    shows: Vec<(usize, bool)>,
    hides: usize,
    statuses: Vec<Status>,
    frames: Vec<Rect>,
}

impl Bar {
    fn last(&self) -> Option<Status> {
        self.statuses.last().copied()
    }
}

/// 派发到现在为止的效果，收下查找栏的。
fn take_bar(app: &mut Session, bar: &mut Bar) {
    drain(app, |effect| match effect {
        Effect::Window(WIN, WindowEffect::FindShow { query, focus, .. }) => {
            bar.shows.push((query.len(), focus))
        }
        Effect::Window(WIN, WindowEffect::FindHide) => bar.hides += 1,
        Effect::Window(WIN, WindowEffect::FindStatus(s)) => bar.statuses.push(s),
        Effect::Window(WIN, WindowEffect::FindFrame(r)) => bar.frames.push(r),
        _ => {}
    });
}

/// 处理主线程队列、跑一次 tick、画一帧（放开唤醒闸），直到 `done` 成立（最多 10 s）。
fn pump(
    h: &mut Offscreen,
    wakes: &mpsc::Receiver<()>,
    bar: &mut Bar,
    what: &str,
    mut done: impl FnMut(&Session, &Bar) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        h.app.process_main_queue();
        h.app.tick(Instant::now());
        h.app.render(WIN);
        take_bar(&mut h.app, bar);
        if done(&h.app, bar) {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "timed out waiting until {what}: {bar:?}");
        let _ = wakes.recv_timeout(left.min(Duration::from_millis(50)));
    }
}

/// 扫完了、找到 `total` 处。
fn settled(total: u32) -> impl FnMut(&Session, &Bar) -> bool {
    move |_, bar| bar.last().is_some_and(|s| !s.searching && s.total == total)
}

/// 一个 tab，内核是 kelp-vt，打出 `lines` 行 "needle"，然后不退出。
fn needles(lines: usize) -> (Offscreen, mpsc::Receiver<()>, TabId) {
    let (tx, wakes) = mpsc::channel();
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(ChanWake(tx))));
    let script =
        format!("i=0; while [ $i -lt {lines} ]; do echo needle; i=$((i+1)); done; exec sleep 30");
    let tab = open_vt_tab(&mut h.app, &script);
    (h, wakes, tab)
}

/// ⌘F 打开（focus），同一次派发里接着报区域和进度；输入查询串以后扫出全部匹配，当前项是视口
/// 最后一行往上最近的那处；上一个、下一个到头循环，每跳一步都报一次、带 stepped。
#[test]
#[cfg(target_os = "macos")]
fn find_counts_matches_and_steps_around() {
    let (mut h, wakes, tab) = needles(5);
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app.tick(Instant::now());
    take_bar(&mut h.app, &mut bar);
    assert_eq!(bar.shows, [(0, true)]);
    assert_eq!(bar.frames.len(), 1, "{bar:?}");
    assert_eq!(
        bar.last(),
        Some(Status::default()),
        "reported once on opening"
    );

    h.app.find_query(WIN, "needle", false);
    pump(&mut h, &wakes, &mut bar, "five needles", settled(5));
    assert_eq!(bar.last().unwrap().current, Some(4));
    assert!(bar.statuses.iter().all(|s| !s.stepped));

    h.app.find_step(WIN, false);
    pump(&mut h, &wakes, &mut bar, "a step", |_, b| {
        b.last().unwrap().stepped
    });
    assert_eq!(bar.last().unwrap().current, Some(0), "wraps to the first");
    h.app.find_step(WIN, true);
    pump(&mut h, &wakes, &mut bar, "a step", |_, b| {
        b.last().unwrap().stepped
    });
    assert_eq!(bar.last().unwrap().current, Some(4), "wraps to the last");
    let n = bar.statuses.len();
    h.app.find_step(WIN, true);
    h.app.tick(Instant::now());
    take_bar(&mut h.app, &mut bar);
    assert_eq!(bar.statuses.len(), n + 1, "one report per step");
    assert_eq!(bar.last().unwrap().current, Some(3));

    // ⌘F 开着时：重新聚焦，不重扫。
    let jobs = ws(&h.app).find.jobs_begun();
    h.app.perform(WIN, Action::Find);
    take_bar(&mut h.app, &mut bar);
    assert_eq!(bar.shows.last(), Some(&(6, true)));
    assert_eq!(ws(&h.app).find.jobs_begun(), jobs);
    assert!(h.app.panes.focused(tab).is_some());
}

/// 关查找栏：发 FIND_HIDE，当前项设成选区（关了可以直接 ⌘C）；之后不再报进度和区域。查询串只含
/// 空白时不设选区。
#[test]
#[cfg(target_os = "macos")]
fn closing_selects_the_current_match() {
    let (tx, wakes) = mpsc::channel();
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(ChanWake(tx))));
    let tab = open_vt_tab(
        &mut h.app,
        "for i in 1 2 3; do echo 'n eed le'; done; exec sleep 30",
    );
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app.find_query(WIN, "eed", false);
    pump(&mut h, &wakes, &mut bar, "three matches", settled(3));
    h.app.find_close(WIN);
    take_bar(&mut h.app, &mut bar);
    assert_eq!(bar.hides, 1);
    let selected = |app: &Session| {
        app.panes
            .focused(tab)
            .unwrap()
            .core()
            .lock()
            .selection_text()
    };
    assert_eq!(selected(&h.app).as_deref(), Some("eed"));
    let (statuses, frames) = (bar.statuses.len(), bar.frames.len());
    h.app.tick(Instant::now());
    take_bar(&mut h.app, &mut bar);
    assert_eq!((bar.statuses.len(), bar.frames.len()), (statuses, frames));

    // 只含空白：原来的选区留着。
    h.app.perform(WIN, Action::Find);
    h.app.find_query(WIN, " ", false);
    pump(&mut h, &wakes, &mut bar, "blank matches", settled(6));
    h.app.find_close(WIN);
    assert_eq!(selected(&h.app).as_deref(), Some("eed"));
}

/// 关着时按 ⌘G：用记着的查询串打开、整个重扫，扫完以后从关掉时的位置往后跳一步；⇧⌘G 往前。
/// 没有查询串时 ⌘G 和 ⌘F 一样。
#[test]
#[cfg(target_os = "macos")]
fn find_next_reopens_and_steps_from_where_it_closed() {
    let (mut h, wakes, _) = needles(5);
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::FindNext);
    take_bar(&mut h.app, &mut bar);
    assert_eq!(bar.shows, [(0, true)], "no query: like Find");
    h.app.find_query(WIN, "needle", false);
    pump(&mut h, &wakes, &mut bar, "five needles", settled(5));
    h.app.find_step(WIN, true);
    h.app.find_step(WIN, true);
    pump(&mut h, &wakes, &mut bar, "two steps", |_, b| {
        b.last().unwrap().current == Some(2)
    });
    h.app.find_close(WIN);

    let jobs = ws(&h.app).find.jobs_begun();
    h.app.perform(WIN, Action::FindNext);
    pump(
        &mut h,
        &wakes,
        &mut bar,
        "the step after reopening",
        |_, b| b.last().is_some_and(|s| s.stepped && !s.searching),
    );
    assert_eq!(bar.shows.last(), Some(&(6, true)));
    assert_eq!(bar.last().unwrap().current, Some(3));
    assert!(
        ws(&h.app).find.jobs_begun() > jobs,
        "rescanned on reopening"
    );
    h.app.find_close(WIN);
    h.app.perform(WIN, Action::FindPrevious);
    pump(&mut h, &wakes, &mut bar, "the step back", |_, b| {
        b.last().is_some_and(|s| s.stepped && !s.searching)
    });
    assert_eq!(bar.last().unwrap().current, Some(2));
}

/// 切到不支持搜索的 pane（fake 内核）：收起查找栏，查询串留着；⌘F 在那里变灰、什么也不做。
/// 切回来不自动打开。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_without_search_hides_the_find_bar() {
    let (mut h, wakes, tab) = needles(2);
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app.find_query(WIN, "needle", false);
    pump(&mut h, &wakes, &mut bar, "two needles", settled(2));
    let fake = split_fake_to(&mut h.app, tab, "exec sleep 30", SplitDir::Down);
    assert_eq!(h.app.panes.focused_id(tab), Some(fake.pane));
    h.app.tick(Instant::now());
    take_bar(&mut h.app, &mut bar);
    assert_eq!(bar.hides, 1);
    assert_eq!(ws(&h.app).find.query, "needle");
    let state = WindowCommands {
        session: &h.app,
        win: Some(WIN),
    };
    assert!(!commands::available(Action::Find, &state));
    h.app.perform(WIN, Action::Find);
    h.app.perform(WIN, Action::FindNext);
    take_bar(&mut h.app, &mut bar);
    assert!(bar.shows.len() == 1, "{bar:?}");

    h.app.perform(WIN, Action::PrevPane);
    h.app.tick(Instant::now());
    take_bar(&mut h.app, &mut bar);
    assert!(!ws(&h.app).find.open);
    let state = WindowCommands {
        session: &h.app,
        win: Some(WIN),
    };
    assert!(commands::available(Action::Find, &state));
}

/// 查找栏的区域：被查 pane 的矩形；两个以上 pane、或者放大着时顶边让出控件的 24 pt。打开时和
/// FIND_SHOW 在同一次派发里报，之后变了才报；布局变了只报区域。
#[test]
#[cfg(target_os = "macos")]
fn the_find_frame_follows_the_pane_and_clears_its_handle() {
    let (mut h, wakes, tab) = needles(1);
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    take_bar(&mut h.app, &mut bar);
    let whole = h
        .app
        .active_layout(WIN)
        .rect_of(h.app.panes.focused_id(tab).unwrap())
        .unwrap();
    assert_eq!(bar.frames, [whole], "with FIND_SHOW, before any tick");
    assert_eq!(bar.statuses.len(), 1);
    h.app.tick(Instant::now());
    h.app.tick(Instant::now());
    take_bar(&mut h.app, &mut bar);
    assert_eq!(bar.frames.len(), 1, "only when it changes");

    // 分出一个能搜的 pane：换了被查的 pane，区域重报、让出 24 pt，不重发 FIND_SHOW。
    let b = split_vt(&mut h.app, tab, "echo needle; echo needle; exec sleep 30");
    h.app.find_query(WIN, "needle", false);
    pump(
        &mut h,
        &wakes,
        &mut bar,
        "two needles in the new pane",
        settled(2),
    );
    let rb = h.app.active_layout(WIN).rect_of(b).unwrap();
    assert_eq!(
        bar.frames.last(),
        Some(&Rect::new(rb.x, rb.y + 24.0, rb.w, rb.h - 24.0))
    );
    assert_eq!(bar.shows.len(), 1);
    assert_eq!(ws(&h.app).find.pane, Some(b));

    // 放大 b：只看得到它一个，控件还在，照样让出 24 pt。
    h.app.perform(WIN, Action::ZoomPane);
    h.app.tick(Instant::now());
    take_bar(&mut h.app, &mut bar);
    let full = h.app.active_layout(WIN).rect_of(b).unwrap();
    assert_eq!(full.w, whole.w);
    assert_eq!(
        bar.frames.last(),
        Some(&Rect::new(full.x, full.y + 24.0, full.w, full.h - 24.0))
    );
}

/// 查找栏关着时，kelp_window_find_step 和 find_bar_rect 都丢掉（kelp.h）：不跳、不记区域，下次
/// 打开时第一次进度不带 STEPPED。
#[test]
#[cfg(target_os = "macos")]
fn a_closed_find_bar_drops_steps_and_rects() {
    let (mut h, wakes, _) = needles(2);
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app.find_query(WIN, "needle", false);
    pump(&mut h, &wakes, &mut bar, "two needles", settled(2));
    h.app
        .find_bar_rect(WIN, Some(Rect::new(10.0, 10.0, 100.0, 30.0)));
    assert!(ws(&h.app).find_bar.is_some());
    h.app.find_close(WIN);
    assert_eq!(ws(&h.app).find_bar, None, "closing forgets the rect");
    h.app.find_step(WIN, false);
    h.app
        .find_bar_rect(WIN, Some(Rect::new(10.0, 10.0, 100.0, 30.0)));
    assert_eq!(ws(&h.app).find_bar, None);
    take_bar(&mut h.app, &mut bar);
    let seen = bar.statuses.len();
    h.app.perform(WIN, Action::Find);
    pump(&mut h, &wakes, &mut bar, "two needles again", settled(2));
    assert!(
        bar.statuses[seen..].iter().all(|s| !s.stepped),
        "{:?}",
        &bar.statuses[seen..]
    );
}

/// 切到别的 tab：在新的活动 pane 上用同一个查询串重查；切回来再重查。
#[test]
#[cfg(target_os = "macos")]
fn switching_tabs_refinds_in_the_new_tab() {
    let (mut h, wakes, tab) = needles(3);
    let a = h.app.panes.focused_id(tab).unwrap();
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app.find_query(WIN, "needle", false);
    pump(&mut h, &wakes, &mut bar, "three needles", settled(3));
    let other = open_vt_tab(&mut h.app, "echo needle; exec sleep 30");
    let b = h.app.panes.focused_id(other).unwrap();
    pump(
        &mut h,
        &wakes,
        &mut bar,
        "one needle in the new tab",
        settled(1),
    );
    assert_eq!(ws(&h.app).find.pane, Some(b));
    h.app.perform(WIN, Action::PrevTab);
    pump(&mut h, &wakes, &mut bar, "three needles again", settled(3));
    assert_eq!(ws(&h.app).find.pane, Some(a));
}

/// tail -f 那样一直有输出：每次唤醒最多重扫一次，没有任务在飞时才起；扫到的数跟着涨。
#[test]
#[cfg(target_os = "macos")]
fn steady_output_rescans_at_most_once_per_wakeup() {
    let (tx, wakes) = mpsc::channel();
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(ChanWake(tx))));
    open_vt_tab(
        &mut h.app,
        "i=0; while [ $i -lt 200 ]; do echo needle $i; i=$((i+1)); sleep 0.005; done; exec sleep 30",
    );
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app.find_query(WIN, "needle", false);
    let jobs = ws(&h.app).find.jobs_begun();
    let outputs = ws(&h.app).find.outputs;
    pump(&mut h, &wakes, &mut bar, "all 200 lines", settled(200));
    let rescans = ws(&h.app).find.jobs_begun() - jobs;
    let wakeups = ws(&h.app).find.outputs - outputs;
    assert!(rescans >= 2, "rescanned as output came: {rescans}");
    assert!(
        rescans <= wakeups,
        "{rescans} rescans for {wakeups} wakeups"
    );
    // 计数只增不减（增量重扫不清掉旧的匹配）。
    let totals: Vec<u32> = bar.statuses.iter().map(|s| s.total).collect();
    assert!(totals.windows(2).all(|w| w[0] <= w[1]), "{totals:?}");
}

/// ⌘E：选区的第一行设成查询串。关着时只记下，不打开；开着时换掉输入框的文字（不抢焦点）并重扫。
#[test]
#[cfg(target_os = "macos")]
fn use_selection_for_find_takes_the_first_line() {
    let (mut h, wakes, tab) = needles(3);
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app.find_query(WIN, "needle", false);
    pump(&mut h, &wakes, &mut bar, "three needles", settled(3));
    h.app.find_close(WIN);
    take_bar(&mut h.app, &mut bar);
    // 关掉时设的选区是 "needle"，再往下扩一行。
    {
        let pane = h.app.panes.focused(tab).unwrap();
        let mut core = pane.core().lock();
        core.select(kelp_core::SelectOp::Start {
            point: ViewPoint { row: 1, col: 1 },
            kind: kelp_core::SelectionKind::Char,
        });
        core.select(kelp_core::SelectOp::Update {
            point: ViewPoint { row: 2, col: 3 },
        });
    }
    h.app.perform(WIN, Action::UseSelectionForFind);
    take_bar(&mut h.app, &mut bar);
    assert!(bar.shows.is_empty() || bar.shows.len() == 1, "{bar:?}");
    let shows = bar.shows.len();
    assert_eq!(ws(&h.app).find.query, "eedle");
    assert!(!ws(&h.app).find.open);

    h.app.perform(WIN, Action::Find);
    take_bar(&mut h.app, &mut bar);
    assert_eq!(bar.shows.len(), shows + 1);
    assert_eq!(bar.shows.last(), Some(&(5, true)));
    {
        let pane = h.app.panes.focused(tab).unwrap();
        let mut core = pane.core().lock();
        core.select(kelp_core::SelectOp::Start {
            point: ViewPoint { row: 0, col: 0 },
            kind: kelp_core::SelectionKind::Char,
        });
        core.select(kelp_core::SelectOp::Update {
            point: ViewPoint { row: 0, col: 2 },
        });
    }
    h.app.perform(WIN, Action::UseSelectionForFind);
    take_bar(&mut h.app, &mut bar);
    assert_eq!(bar.shows.last(), Some(&(3, false)));
    pump(&mut h, &wakes, &mut bar, "three nee", settled(3));
}

/// 高亮只画在被查的 pane 上：查到了画，切到别的 pane 时旧的清掉、新的画上，关掉查找栏以后清掉。
#[test]
#[cfg(target_os = "macos")]
fn highlights_follow_the_searched_pane() {
    let (mut h, wakes, tab) = needles(3);
    let a = h.app.panes.focused_id(tab).unwrap();
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app.find_query(WIN, "needle", false);
    pump(&mut h, &wakes, &mut bar, "three needles", settled(3));
    h.app.render(WIN);
    let drawn = |app: &Session, id| app.panes.get(id).unwrap().view.find_instance_count();
    assert!(drawn(&h.app, a) > 0);

    let b = split_vt(&mut h.app, tab, "echo needle; exec sleep 30");
    pump(&mut h, &wakes, &mut bar, "one needle in b", settled(1));
    h.app.render(WIN);
    assert_eq!(drawn(&h.app, a), 0, "the old pane is cleared");
    assert!(drawn(&h.app, b) > 0);

    // 两个 pane 一样大：焦点回到 a 时网格大小没变，换了 pane 本身就要重查。
    let size = |app: &Session, id| app.panes.get(id).unwrap().size();
    assert_eq!(size(&h.app, a), size(&h.app, b));
    h.app.panes.tree_mut(tab).unwrap().focus(a);
    pump(
        &mut h,
        &wakes,
        &mut bar,
        "three needles in a again",
        settled(3),
    );
    h.app.render(WIN);
    assert_eq!(drawn(&h.app, b), 0);
    assert!(drawn(&h.app, a) > 0);

    h.app.find_close(WIN);
    h.app.render(WIN);
    assert_eq!(drawn(&h.app, a), 0);
}

/// 一个 tab，内核是 kelp-vt，子进程不输出；内容由测试直接写进内核。先画一帧，网格大小定下来。
fn quiet_tab() -> (Offscreen, mpsc::Receiver<()>, PaneId) {
    let (tx, wakes) = mpsc::channel();
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(ChanWake(tx))));
    let tab = open_vt_tab(&mut h.app, "exec sleep 30");
    h.app.tick(Instant::now());
    h.app.render(WIN);
    let id = h.app.panes.focused_id(tab).unwrap();
    (h, wakes, id)
}

fn feed(h: &mut Offscreen, id: PaneId, text: &str) {
    h.app
        .panes
        .get(id)
        .unwrap()
        .core()
        .lock()
        .advance(text.as_bytes(), Instant::now());
    h.app.render(WIN);
}

fn offset(h: &Offscreen, id: PaneId) -> usize {
    h.app
        .panes
        .get(id)
        .unwrap()
        .snapshot()
        .viewport
        .display_offset
}

/// 新查询定下的当前项在历史里：滚过去（视口离开底部）。
#[test]
#[cfg(target_os = "macos")]
fn the_first_match_in_history_is_revealed() {
    let (mut h, wakes, id) = quiet_tab();
    feed(
        &mut h,
        id,
        &format!("needle\r\n{}", "filler\r\n".repeat(100)),
    );
    assert_eq!(offset(&h, id), 0);
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app.find_query(WIN, "needle", false);
    pump(&mut h, &wakes, &mut bar, "the needle", settled(1));
    assert!(offset(&h, id) > 0, "scrolled up to it");
}

/// 当前项在视口第一行、查找栏盖住视口前两行：往回看两行，让它落到查找栏下面。
#[test]
#[cfg(target_os = "macos")]
fn the_current_match_moves_out_from_under_the_find_bar() {
    let (mut h, wakes, id) = quiet_tab();
    let rows = usize::from(h.app.panes.get(id).unwrap().size().rows);
    // 光标停在最后一行的下一行：视口是最后 rows 行，needle 落在视口第一行。
    feed(
        &mut h,
        id,
        &format!(
            "{}needle\r\n{}",
            "filler\r\n".repeat(30),
            "filler\r\n".repeat(rows - 2)
        ),
    );
    let g = h.app.pane_geom(WIN, id).unwrap();
    let scale = h.app.windows.view(WIN).unwrap().scale as f32;
    let cell_h = f32::from(g.cell.1) / scale;
    let top = g.origin.1 as f32 / scale;
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app
        .find_bar_rect(WIN, Some(Rect::new(g.rect.x, top, g.rect.w, 2.0 * cell_h)));
    h.app.find_query(WIN, "needle", false);
    pump(&mut h, &wakes, &mut bar, "the needle", settled(1));
    assert_eq!(offset(&h, id), 2);
}

/// 被查 pane 的网格大小变了（这里是改字号）：没有新输出也整个重扫。
#[test]
#[cfg(target_os = "macos")]
fn a_new_grid_size_rescans() {
    let (mut h, wakes, id) = quiet_tab();
    feed(&mut h, id, "needle\r\nneedle\r\n");
    let mut bar = Bar::default();
    h.app.perform(WIN, Action::Find);
    h.app.find_query(WIN, "needle", false);
    pump(&mut h, &wakes, &mut bar, "two needles", settled(2));
    let size = h.app.panes.get(id).unwrap().size();
    let jobs = ws(&h.app).find.jobs_begun();
    h.app.perform(WIN, Action::IncreaseFontSize);
    pump(&mut h, &wakes, &mut bar, "the rescan", |app, b| {
        ws(app).find.jobs_begun() > jobs && settled(2)(app, b)
    });
    assert_ne!(h.app.panes.get(id).unwrap().size(), size);
}

/// 查询串可能是密码：FIND_SHOW 的 Debug 只给字节数。
#[test]
fn find_show_debug_hides_the_query() {
    let shown = format!(
        "{:?}",
        WindowEffect::FindShow {
            query: "hunter2".into(),
            case_sensitive: false,
            focus: true,
        }
    );
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(shown.contains("<7 bytes>"), "{shown}");
}

/// 往下分出一个 pane，内核是 kelp-vt（同 [`open_vt_tab`]），焦点给它。
fn split_vt(app: &mut Session, tab: TabId, script: &str) -> PaneId {
    let grid = GRID;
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
    let params = app.windows.view(WIN).map(layout_params).unwrap();
    let previous = app.panes.focused_id(tab);
    assert!(app.panes.split(tab, SplitDir::Down, pane_id, &params));
    app.panes.insert(pane_id, pane);
    app.pane_focus_changed(tab, previous);
    app.panes_relaid(WIN);
    pane_id
}
