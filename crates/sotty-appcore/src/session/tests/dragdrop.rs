use super::events::take_frames;
use super::*;
use crate::drop_zone::Zone;
use crate::tabdrag::{EDGE_MAX_STEP, EDGE_SPEED, GROW, TEAR};
use DropAt::Slot;
use sotty_render::Reserve;

/// `win` 现在的 tab 栏布局（不算拖动）。
#[cfg(target_os = "macos")]
fn strip(app: &Session, win: WindowId) -> tabbar::Layout {
    let ws = app.windows.get(win).unwrap();
    ws.tab_layout(ws.view.as_ref().unwrap())
}

/// `win` 有空位时的格子：系统拖动经过时按它算空位落在哪（[`crate::tabdrag::gap_at`]）。
#[cfg(target_os = "macos")]
fn slotted(app: &Session, win: WindowId) -> tabbar::Layout {
    let ws = app.windows.get(win).unwrap();
    let torn = app.torn_tab(ws);
    ws.slotted_layout(ws.view.as_ref().unwrap(), ws.opening(torn, Some(0)))
}

/// 矩形的中心（逻辑 pt）。
fn center(r: Rect) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

/// 派发到现在为止的效果，收下 BEGIN_TAB_DRAG。
#[cfg(target_os = "macos")]
fn tab_drags(app: &mut Session) -> Vec<(WindowId, TabId, Rect, String)> {
    let mut out = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(
            win,
            WindowEffect::BeginTabDrag {
                tab, rect, title, ..
            },
        ) = effect
        {
            out.push((win, tab, rect, title));
        }
    });
    out
}

/// 在 `win` 的第 `i` 个 tab 中间按下，沿 tab 栏拖 10 pt，再往下拖出 tab 栏。返回指针最后在哪
/// （逻辑 pt）。
#[cfg(target_os = "macos")]
fn tear(h: &mut Offscreen, win: WindowId, i: usize) -> (f32, f32) {
    let l = strip(&h.app, win);
    let (x, y) = center(l.tabs[i].tab);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(win, px(x, y));
    h.app.mouse_button(win, left, true, None);
    h.app.pointer_moved(win, px(x + 10.0, y));
    let out = (x + 10.0, l.bar.y + l.bar.h + TEAR + 1.0);
    h.app.pointer_moved(win, px(out.0, out.1));
    out
}

/// 有两个窗口的离屏 Session：WIN 里开 `here` 个 tab，WIN2 里一共 `there` 个。
#[cfg(target_os = "macos")]
fn two_windows(here: usize, there: usize) -> (Offscreen, Vec<TabId>, Vec<TabId>) {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.app.started = true;
    h.attach(WIN2, 0);
    let a = (0..here)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab)
        .collect();
    for _ in 1..there {
        open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    }
    drain(&mut h.app, |_| {});
    let b = h.tabs(WIN2);
    assert_eq!(b.len(), there);
    (h, a, b)
}

/// 在 tab 上按下、拖过阈值以后沿垂直于 tab 栏的方向离开超过 TEAR：发一次 BEGIN_TAB_DRAG（tab、
/// 拖动图像的矩形、标题），栏里的排序结束，tab 原位收起，源窗口切到右边一个 tab，tab 列表不变；
/// 之后再动不再发。刚好 TEAR 时还不算。drag_end 撤掉收起、切回拖出去的 tab，再调一次什么也不做。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_dragged_across_the_bar_tears_off_once() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let [a, b, c] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    let l = strip(&h.app, WIN);
    let t = l.tabs[1].tab;
    let (x, y) = center(t);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x + 10.0, y));
    assert_eq!(ws(&h.app).dragged_tab(), Some(1));
    // 按下时切到了 b，这一次发出去。
    native_fx(&mut h.app);
    let edge = l.bar.y + l.bar.h + TEAR;
    h.app.pointer_moved(WIN, px(x + 10.0, edge));
    assert_eq!(tab_drags(&mut h.app), [], "exactly TEAR below");

    h.app.pointer_moved(WIN, px(x + 10.0, edge + 1.0));
    let title = h.app.tab_title(b);
    // 已经变成了标题图：宽是 tab 的宽，高 28，指针还在它的正中间（按在 tab 的正中间）。
    let image_h = crate::tabdrag::TITLE_IMAGE_HEIGHT;
    let rect = Rect::new(t.x + 10.0, edge + 1.0 - image_h / 2.0, t.w, image_h);
    assert_eq!(tab_drags(&mut h.app), [(WIN, b, rect, title)]);
    assert!(ws(&h.app).tab_drag.is_none(), "the reorder is over");
    assert_eq!(h.tabs(WIN), [a, b, c]);
    let model = h.app.tab_bar_model(ws(&h.app));
    assert_eq!((model.hidden, model.faded), (Some(1), None));
    assert_eq!(h.app.active_tab(WIN), Some(c), "the neighbor on the right");
    let tabs = [a, b, c].map(|id| (id, h.app.tab_title(id))).to_vec();
    assert_eq!(
        native_fx(&mut h.app),
        [NativeFx::Tabs(tabs.clone(), Some(c))],
        "the list is the same, only the active tab changed"
    );
    h.app.pointer_moved(WIN, px(x + 40.0, edge + 60.0));
    h.app.pointer_moved(WIN, px(x, y));
    assert_eq!(tab_drags(&mut h.app), [], "once per press");

    h.app.drag_end(WIN);
    assert_eq!(h.app.tab_bar_model(ws(&h.app)).hidden, None);
    assert!(h.app.system_drag.is_none());
    assert_eq!(
        h.app.active_tab(WIN),
        Some(b),
        "cancelled: back to the dragged tab"
    );
    h.app.drag_end(WIN);
    h.app.mouse_button(WIN, left, false, None);
    assert_eq!(h.tabs(WIN), [a, b, c], "the release moves nothing");
    assert_eq!(native_fx(&mut h.app), [NativeFx::Tabs(tabs, Some(b))]);
}

/// 拖出最后一个 tab 时切到左边一个；松手挪进别的窗口以后不切回来；放回自己的 tab 栏时切回来。
#[test]
#[cfg(target_os = "macos")]
fn the_source_shows_a_neighbor_until_the_tab_comes_back() {
    let (mut h, a, b) = two_windows(3, 1);
    tear(&mut h, WIN, 2);
    assert_eq!(h.app.active_tab(WIN), Some(a[1]), "no tab on the right");
    let y = center(strip(&h.app, WIN2).bar).1;
    assert_eq!(
        h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab),
        Some(Slot(0))
    );
    h.app.tab_move_to_window(WIN2, a[2], 0);
    h.app.drag_end(WIN);
    assert_eq!(h.tabs(WIN), &a[..2]);
    assert_eq!(h.app.active_tab(WIN), Some(a[1]));
    assert_eq!(h.tabs(WIN2), [a[2], b[0]]);

    // 放回自己的 tab 栏：挪到最前面，切回它。
    tear(&mut h, WIN, 1);
    assert_eq!(h.app.active_tab(WIN), Some(a[0]));
    let first = center(slotted(&h.app, WIN).tabs[0].tab);
    assert_eq!(
        h.app.drop_hover(WIN, px(first.0, first.1), DropKind::Tab),
        Some(Slot(0))
    );
    h.app.tab_move_to_window(WIN, a[1], 0);
    h.app.drag_end(WIN);
    assert_eq!(h.tabs(WIN), [a[1], a[0]]);
    assert_eq!(h.app.active_tab(WIN), Some(a[1]));

    // 松在所有窗口外面：tab 等新窗口建好才挪走，drag_end 时不切回去。
    h.app.set_can_open_windows(true);
    tear(&mut h, WIN, 0);
    assert_eq!(h.app.active_tab(WIN), Some(a[0]));
    h.app.tab_move_to_new_window(WIN, a[1]);
    h.app.drag_end(WIN);
    assert_eq!(
        h.tabs(WIN),
        [a[1], a[0]],
        "still here until the window opens"
    );
    assert_eq!(h.app.active_tab(WIN), Some(a[0]));
}

/// 窗口里只有一个 tab 时也能拖出来，它不收起，画淡留在原位；经过自己的 tab 栏时落在它自己那一格
/// （虚线框画在它那里）。Esc 取消了的拖动、没过阈值的按下不会拖出来。
#[test]
#[cfg(target_os = "macos")]
fn tearing_off_needs_a_live_drag_but_not_a_second_tab() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let lone = open_fake_tab(&mut h.app, "exec sleep 30", None).tab;
    drain(&mut h.app, |_| {});
    tear(&mut h, WIN, 0);
    let torn = tab_drags(&mut h.app);
    assert_eq!(torn.len(), 1, "{torn:?}");
    assert_eq!(torn[0].1, lone);
    let model = h.app.tab_bar_model(ws(&h.app));
    assert_eq!((model.hidden, model.faded), (None, Some(0)));
    let l = strip(&h.app, WIN);
    let (x, y) = center(l.tabs[0].tab);
    assert_eq!(
        h.app.drop_hover(WIN, px(x, y), DropKind::Tab),
        Some(Slot(0))
    );
    let model = h.app.tab_bar_model(ws(&h.app));
    assert_eq!(model.drop_slot, Some(l.tabs[0].tab));
    let grid = center(h.app.windows.view(WIN).unwrap().chrome.grid);
    assert_eq!(
        h.app.drop_hover(WIN, px(grid.0, grid.1), DropKind::Tab),
        None,
        "the grid shows the dragged tab itself"
    );
    assert_eq!(
        h.app
            .drop_hover(WIN, px(l.area.x + l.area.w - 1.0, y), DropKind::Tab),
        Some(Slot(0))
    );
    h.app.drag_end(WIN);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.mouse_button(WIN, left, false, None);

    // 拖起来以后按 Esc，再拖出去：不算。
    let l = strip(&h.app, WIN);
    let (x, y) = center(l.tabs[0].tab);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x + 10.0, y));
    let mut esc = plain_key('x');
    esc.event.logical = sotty_core::Key::Named(sotty_core::NamedKey::Escape);
    h.app.key(WIN, esc);
    h.app.pointer_moved(WIN, px(x + 10.0, 200.0));
    assert_eq!(tab_drags(&mut h.app), [], "cancelled");
    h.app.mouse_button(WIN, left, false, None);
    // 没过阈值就直接跳到下面（一次移动）：这一下开始拖，同时拖出来了。
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x, y + 2.0));
    assert_eq!(tab_drags(&mut h.app), [], "a click");
    assert!(h.app.system_drag.is_none());
}

/// drop_hover：tab 栏上指针在哪一格就让出哪一格，画虚线框，被拖的 tab 跟着指针画；终端区上分进
/// 活动 tab 的 pane（[`a_tab_dropped_on_a_pane_joins_its_tab`]）；源窗口里拖出去的 tab 收起，返回值
/// 按完整列表算；拖的东西对不上时不收并清掉提示。drop_exit 清掉提示。drag_end 清掉所有窗口的，之后
/// 什么都不收。
#[test]
#[cfg(target_os = "macos")]
fn drop_hover_opens_a_gap_where_the_tab_would_land() {
    let (mut h, a, _) = two_windows(2, 2);
    tear(&mut h, WIN, 0);
    assert_eq!(tab_drags(&mut h.app).len(), 1);
    let mark = |app: &Session, win| app.windows.get(win).unwrap().drop_hint.map(|h| h.mark);
    let s2 = slotted(&h.app, WIN2);
    assert_eq!(s2.tabs.len(), 3, "two tabs and the gap");
    let slot = |l: &tabbar::Layout, i: usize| center(l.tabs[i].tab);
    let hover = |h: &mut Offscreen, win, (x, y): (f32, f32), kind| {
        take_frames(&h.app);
        let got = h.app.drop_hover(win, px(x, y), kind);
        (got, take_frames(&h.app).contains(&win))
    };

    assert_eq!(
        hover(&mut h, WIN2, slot(&s2, 1), DropKind::Tab),
        (Some(Slot(1)), true)
    );
    assert_eq!(mark(&h.app, WIN2), Some(DropMark::Gap(1)));
    let model = h.app.tab_bar_model(h.app.windows.get(WIN2).unwrap());
    assert_eq!(model.drop_slot, Some(s2.tabs[1].tab));
    let (x, y) = slot(&s2, 1);
    let r = s2.tabs[1].tab;
    let follow = Rect::new(x - r.w / 2.0, y - r.h / 2.0, r.w, r.h);
    let title = h.app.tab_title(a[0]);
    assert_eq!(
        model.floating.map(|(item, rect)| (item.title, rect)),
        Some((title, follow)),
        "the dragged tab follows the pointer"
    );
    let w2 = h.app.windows.get(WIN2).unwrap();
    let drawn = w2.arranged_tab_layout(w2.view.as_ref().unwrap(), None);
    assert_eq!(drawn.tabs[0].tab, s2.tabs[0].tab);
    assert_eq!(
        drawn.tabs[1].tab, s2.tabs[2].tab,
        "the second tab moved over"
    );
    assert_eq!(
        hover(&mut h, WIN2, slot(&s2, 1), DropKind::Tab),
        (Some(Slot(1)), false),
        "unchanged, no frame"
    );
    let (x, y) = slot(&s2, 1);
    assert_eq!(
        hover(&mut h, WIN2, (x + 3.0, y), DropKind::Tab),
        (Some(Slot(1)), true),
        "the same gap, but the tab follows"
    );
    let (x, y) = slot(&s2, 0);
    assert_eq!(
        h.app.drop_hover(WIN2, px(x, y), DropKind::Tab),
        Some(Slot(0))
    );
    let grid = center(h.app.windows.view(WIN2).unwrap().chrome.grid);
    let shown = h
        .app
        .panes
        .focused_id(h.app.active_tab(WIN2).unwrap())
        .unwrap();
    let left = Zone::Edge(SplitDir::Left);
    assert_eq!(
        hover(&mut h, WIN2, grid, DropKind::Tab),
        (Some(DropAt::Pane(shown, left)), true)
    );
    assert_eq!(mark(&h.app, WIN2), Some(DropMark::Pane(shown, left)));
    let model = h.app.tab_bar_model(h.app.windows.get(WIN2).unwrap());
    assert_eq!((model.drop_slot, model.floating), (None, None));
    assert_eq!(
        hover(&mut h, WIN2, (grid.0 - 5.0, grid.1), DropKind::Tab),
        (Some(DropAt::Pane(shown, left)), false),
        "the same zone: no frame"
    );

    assert_eq!(
        h.app.drop_hover(WIN2, px(grid.0, grid.1), DropKind::Pane),
        None
    );
    assert_eq!(mark(&h.app, WIN2), None, "a pane is not being dragged");
    let (x, y) = slot(&s2, 1);
    h.app.drop_hover(WIN2, px(x, y), DropKind::Tab);
    h.app.drop_exit(WIN2);
    assert_eq!(mark(&h.app, WIN2), None);

    // 源窗口：拖出去的第 0 个收起，还剩一个 tab 加空位两格。第 1 格在收起的 tab 后面，换成完整
    // 列表是 2；终端区上显示的是相邻的 tab，分进它的 pane。
    let s1 = slotted(&h.app, WIN);
    assert_eq!(s1.tabs.len(), 2);
    assert_eq!(h.app.tab_bar_model(ws(&h.app)).hidden, Some(0));
    let (x, y) = slot(&s1, 1);
    assert_eq!(
        h.app.drop_hover(WIN, px(x, y), DropKind::Tab),
        Some(Slot(2))
    );
    let (x0, y0) = slot(&s1, 0);
    assert_eq!(
        h.app.drop_hover(WIN, px(x0, y0), DropKind::Tab),
        Some(Slot(0))
    );
    let grid = center(h.app.windows.view(WIN).unwrap().chrome.grid);
    let neighbor = h.app.panes.focused_id(a[1]).unwrap();
    assert_eq!(h.app.active_tab(WIN), Some(a[1]));
    assert_eq!(
        h.app.drop_hover(WIN, px(grid.0, grid.1), DropKind::Tab),
        Some(DropAt::Pane(neighbor, left))
    );

    h.app.drop_hover(WIN, px(x, y), DropKind::Tab);
    let (x2, y2) = slot(&s2, 1);
    h.app.drop_hover(WIN2, px(x2, y2), DropKind::Tab);
    h.app.drag_end(WIN);
    assert_eq!((mark(&h.app, WIN), mark(&h.app, WIN2)), (None, None));
    assert_eq!(
        h.app.drop_hover(WIN2, px(x2, y2), DropKind::Tab),
        None,
        "nothing is being dragged"
    );
    assert_eq!(h.tabs(WIN), a);
}

/// 挂着 sheet（发了 SHOW_DIALOG、还没回报）、正在关的窗口不收：drop_hover 返回 None，
/// tab_move_to_window 什么也不做，两者都清掉提示。sheet 收起以后又收。
#[test]
#[cfg(target_os = "macos")]
fn a_window_with_a_sheet_takes_no_drop() {
    let (mut h, a, b) = two_windows(2, 1);
    tear(&mut h, WIN, 0);
    let y = center(strip(&h.app, WIN2).bar).1;
    assert_eq!(
        h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab),
        Some(Slot(0))
    );
    h.app.key_window = Some(WIN2);
    h.app
        .notice(NoticeKind::Config, SETTINGS_NOT_APPLIED, "detail");
    let mut shown = Vec::new();
    drain(&mut h.app, |effect| {
        if let Effect::Window(WIN2, WindowEffect::ShowSheet { id, .. }) = effect {
            shown.push(id);
        }
    });
    assert_eq!(shown.len(), 1);
    let hint = |app: &Session| app.windows.get(WIN2).unwrap().drop_hint;
    assert_eq!(h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab), None);
    assert_eq!(hint(&h.app), None);
    h.app.tab_move_to_window(WIN2, a[0], 0);
    assert_eq!(h.tabs(WIN2), b, "refused while the sheet shows");

    h.app.main_message(MainMsg::SheetEnded(shown[0]));
    assert_eq!(
        h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab),
        Some(Slot(0))
    );
    h.app.tab_move_to_window(WIN2, a[0], 0);
    assert_eq!(h.tabs(WIN2), [a[0], b[0]]);
    assert_eq!(hint(&h.app), None, "the drop clears the line");

    h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab);
    h.app.windows.get_mut(WIN2).unwrap().closing = true;
    assert_eq!(h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab), None);
    assert_eq!(hint(&h.app), None);
}

/// 侧栏折叠了（tab 栏看不见）：别的窗口哪里都按 pane 算，不再画框、插到最后。
#[test]
#[cfg(target_os = "macos")]
fn a_collapsed_sidebar_leaves_only_the_panes() {
    let mut app = session(&clipboard(), Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen(app);
    h.app.started = true;
    h.app.set_reduce_motion(true);
    h.attach(WIN2, 0);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    open_fake_tab(&mut h.app, "exec sleep 30", None);
    open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    h.app.perform(WIN2, Action::ToggleSidebar);
    assert!(strip(&h.app, WIN2).collapsed);
    drain(&mut h.app, |_| {});
    let l = strip(&h.app, WIN);
    let (x, y) = center(l.tabs[0].tab);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x, y + 10.0));
    h.app
        .pointer_moved(WIN, px(l.bar.x + l.bar.w + TEAR + 1.0, y + 10.0));
    assert_eq!(tab_drags(&mut h.app).len(), 1);

    let shown = h
        .app
        .panes
        .focused_id(h.app.active_tab(WIN2).unwrap())
        .unwrap();
    let l2 = strip(&h.app, WIN2);
    let grid = h.app.windows.view(WIN2).unwrap().chrome.grid;
    // 侧栏原来的地方，和网格上方那一条：取最近的 pane，按最近的边。
    for (x, y, dir) in [
        (l2.bar.x + 2.0, center(grid).1, SplitDir::Left),
        (center(grid).0, 2.0, SplitDir::Up),
    ] {
        assert_eq!(
            h.app.drop_hover(WIN2, px(x, y), DropKind::Tab),
            Some(DropAt::Pane(shown, Zone::Edge(dir))),
            "{x}, {y}"
        );
    }
    let model = h.app.tab_bar_model(h.app.windows.get(WIN2).unwrap());
    assert_eq!((model.drop_slot, model.floating), (None, None));
}

/// 系统拖动会话拖着 pane：tab 栏上收 PANE，自己身上不收，同一个 tab 里别的 pane 上收；按 TAB 问
/// 不收。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_drag_lands_on_a_strip_or_beside_a_pane() {
    let (mut h, a, b, ra, rb) = stacked_panes();
    h.app.start_system_drag(WIN, Dragged::Pane(b.pane));
    let (x, y) = center(slotted(&h.app, WIN).tabs[1].tab);
    assert_eq!(
        h.app.drop_hover(WIN, px(x, y), DropKind::Pane),
        Some(Slot(1))
    );
    let title = h.app.panes.get(b.pane).unwrap().title.clone();
    let model = h.app.tab_bar_model(ws(&h.app));
    assert_eq!(
        model.floating.map(|(item, _)| item.title),
        Some(title),
        "drawn as a tab with the pane's title"
    );
    assert_eq!(h.app.drop_hover(WIN, px(x, y), DropKind::Tab), None);
    assert_eq!(
        h.app
            .drop_hover(WIN, px(rb.x + 20.0, rb.y + 20.0), DropKind::Pane),
        None,
        "onto itself"
    );
    assert_eq!(
        h.app
            .drop_hover(WIN, px(ra.x + 2.0, ra.y + ra.h / 2.0), DropKind::Pane),
        Some(DropAt::Pane(a.pane, Zone::Edge(SplitDir::Left)))
    );
    h.app.drag_end(WIN);
    assert!(h.app.system_drag.is_none());
}

/// tab 落在别的窗口的 pane 上松手：预览画在那个 pane 要让出的一半上；整棵树分进那一边，焦点给
/// 拖进来的 tab 原来的焦点 pane，pane 不重启；原来的 tab 消失，源窗口空了收到 Close，不问。松手
/// 以后预览清掉。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_dropped_on_a_pane_joins_its_tab() {
    let (mut h, a, b) = two_windows(1, 2);
    let top = h.app.panes.focused_id(a[0]).unwrap();
    let lower = split_fake_to(&mut h.app, a[0], "exec sleep 30", SplitDir::Down);
    drain(&mut h.app, |_| {});
    tear(&mut h, WIN, 0);
    assert_eq!(h.app.active_tab(WIN2), Some(b[1]));
    let target = h.app.panes.focused_id(b[1]).unwrap();
    let grid = h.app.windows.view(WIN2).unwrap().chrome.grid;
    let at = (grid.x + grid.w - 3.0, center(grid).1);
    let right = Zone::Edge(SplitDir::Right);
    assert_eq!(
        h.app.drop_hover(WIN2, px(at.0, at.1), DropKind::Tab),
        Some(DropAt::Pane(target, right))
    );
    h.app.render(WIN2);
    let rect = h.app.active_layout(WIN2).rect_of(target).unwrap();
    let drawn = |app: &Session| {
        let w = app.windows.view(WIN2).unwrap();
        w.drop_drawn.as_ref().map(|(area, swap, _)| (*area, *swap))
    };
    assert_eq!(
        drawn(&h.app),
        Some((crate::drop_zone::area(rect, right), None))
    );
    drain(&mut h.app, |_| {});
    // 拖走的 tab 在分组里记着的东西，松手以后跟着删。
    let derived = crate::groups::derive(GroupBy::Status, None, None).unwrap();
    h.app.overrides.place(
        GroupBy::Status,
        a[0],
        crate::groups::GroupKey::Working,
        derived,
    );
    h.app.roots.of_tab(a[0], None, &mut Vec::new());

    assert!(h.app.drop_perform(WIN2, px(at.0, at.1), DropKind::Tab));
    h.app.drag_end(WIN);
    assert_eq!(h.app.overrides.count(), 0);
    assert_eq!(h.app.roots.tabs(), 0);
    let tree = h.app.panes.tree(b[1]).unwrap();
    assert_eq!(tree.panes(), [target, top, lower.pane]);
    assert_eq!(tree.focused(), lower.pane);
    assert!(h.app.panes.tree(a[0]).is_none());
    assert_eq!(h.app.windows.of_tab(a[0]), None);
    assert_eq!(h.tabs(WIN2), b);
    assert_eq!(h.app.panes.tab_of(lower.pane), Some(b[1]), "the same pane");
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
    assert_eq!(h.app.windows.get(WIN2).unwrap().drop_hint, None);
    h.app.render(WIN2);
    assert_eq!(drawn(&h.app), None, "the preview is gone");
}

/// 活动 tab 放大着时 pane 上不收（N1），tab 条上照收。拖动会话开着时放大着常驻的还原那一格不画。
#[test]
#[cfg(target_os = "macos")]
fn a_zoomed_tab_takes_drops_only_on_its_strip() {
    let (mut h, _, b) = two_windows(1, 2);
    split_fake_to(&mut h.app, b[1], "exec sleep 30", SplitDir::Right);
    h.app.panes.tree_mut(b[1]).unwrap().toggle_zoom();
    let badge = |h: &mut Offscreen| {
        h.app.render(WIN2);
        h.app.windows.view(WIN2).unwrap().handle_drawn.is_some()
    };
    assert!(badge(&mut h));
    let wanted = |h: &mut Offscreen| {
        let mut v = Vec::new();
        h.app.tick(Instant::now());
        h.app.take_frames_wanted(&mut v);
        v
    };
    wanted(&mut h);
    tear(&mut h, WIN, 0);
    assert!(
        wanted(&mut h).contains(&WIN2),
        "the other window hides its cell"
    );
    assert!(!badge(&mut h), "hidden during a drag session");
    let grid = center(h.app.windows.view(WIN2).unwrap().chrome.grid);
    assert_eq!(
        h.app.drop_hover(WIN2, px(grid.0, grid.1), DropKind::Tab),
        None
    );
    assert!(!h.app.drop_perform(WIN2, px(grid.0, grid.1), DropKind::Tab));
    let (x, y) = center(slotted(&h.app, WIN2).tabs[0].tab);
    assert_eq!(
        h.app.drop_hover(WIN2, px(x, y), DropKind::Tab),
        Some(Slot(0))
    );
    // 在 B 的 tab 条上停过又移开，再在 A 结束拖动：B 空闲着也自己要一帧，那一格回来。
    h.app.drop_exit(WIN2);
    assert!(!badge(&mut h));
    wanted(&mut h);
    h.app.drag_end(WIN);
    assert!(
        wanted(&mut h).contains(&WIN2),
        "the cell comes back by itself"
    );
    assert!(badge(&mut h));
}

/// 分完放不下的边不算：并排两个 pane 的 tab 分不进窄窗口的左右两边（分完以后最小尺寸加起来超过
/// 宽度），指针在左边时落到上下里近的那条。
#[test]
#[cfg(target_os = "macos")]
fn a_side_the_tab_does_not_fit_is_skipped() {
    let (mut h, a, b) = two_windows(1, 2);
    split_fake_to(&mut h.app, a[0], "exec sleep 30", SplitDir::Right);
    h.app.resize_view(WIN2, (250.0, 250.0), 2.0);
    tear(&mut h, WIN, 0);
    let target = h.app.panes.focused_id(b[1]).unwrap();
    let p = layout_params(h.app.windows.view(WIN2).unwrap());
    let fits = |dir| {
        let tree = h.app.panes.tree(b[1]).unwrap().clone();
        let other = h.app.panes.tree(a[0]).unwrap().clone();
        tree.clone().graft(target, dir, other, &p).is_ok()
    };
    assert!(
        !fits(SplitDir::Left),
        "the premise: {:?} {:?}",
        p.min,
        p.area
    );
    assert!(fits(SplitDir::Up));
    let grid = h.app.windows.view(WIN2).unwrap().chrome.grid;
    let near_left = (grid.x + 2.0, grid.y + grid.h * 0.6);
    assert_eq!(
        h.app
            .drop_hover(WIN2, px(near_left.0, near_left.1), DropKind::Tab),
        Some(DropAt::Pane(target, Zone::Edge(SplitDir::Down)))
    );
}

/// 同一个 tab 里拖 pane：边缘区从原位拿下来分到那一边，中间区两个换位置（预览两个都铺一层），
/// 焦点都给被拖的 pane。别的窗口的 pane 上不收（B2）。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_rearranges_within_its_tab() {
    let (mut h, a, b, ra, _) = stacked_panes();
    h.app.start_system_drag(WIN, Dragged::Pane(b.pane));
    let left = (ra.x + 2.0, ra.y + ra.h / 2.0);
    assert!(h.app.drop_perform(WIN, px(left.0, left.1), DropKind::Pane));
    let tree = h.app.panes.tree(a.tab).unwrap();
    assert_eq!(tree.panes(), [b.pane, a.pane]);
    assert_eq!(tree.focused(), b.pane);
    let layout = h.app.active_layout(WIN);
    let (rb, ra) = (
        layout.rect_of(b.pane).unwrap(),
        layout.rect_of(a.pane).unwrap(),
    );
    assert!(rb.x < ra.x && rb.h == ra.h, "{rb:?} {ra:?}");
    h.app.drag_end(WIN);

    // 中间区：换位置，大小不变。
    h.app.start_system_drag(WIN, Dragged::Pane(b.pane));
    h.app.panes.tree_mut(a.tab).unwrap().focus(a.pane);
    let mid = center(ra);
    assert_eq!(
        h.app.drop_hover(WIN, px(mid.0, mid.1), DropKind::Pane),
        Some(DropAt::Pane(a.pane, Zone::Center))
    );
    h.app.render(WIN);
    let w = h.app.windows.view(WIN).unwrap();
    assert_eq!(
        w.drop_drawn.as_ref().map(|(area, swap, _)| (*area, *swap)),
        Some((ra, Some(rb)))
    );
    assert!(h.app.drop_perform(WIN, px(mid.0, mid.1), DropKind::Pane));
    let layout = h.app.active_layout(WIN);
    assert_eq!(layout.rect_of(b.pane), Some(ra));
    assert_eq!(layout.rect_of(a.pane), Some(rb));
    assert_eq!(h.app.panes.focused_id(a.tab), Some(b.pane));
    h.app.drag_end(WIN);

    // 别的窗口的 pane。
    h.attach(WIN2, 0);
    open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    h.app.start_system_drag(WIN, Dragged::Pane(b.pane));
    let grid = center(h.app.windows.view(WIN2).unwrap().chrome.grid);
    assert_eq!(
        h.app.drop_hover(WIN2, px(grid.0, grid.1), DropKind::Pane),
        None
    );
    assert!(!h.app.drop_perform(WIN2, px(grid.0, grid.1), DropKind::Pane));
}

/// 同一个 tab 里拖 pane，分到那一边放不下（窄窗口里左右分不开）：边缘区不算，落到中间区换位置。
#[test]
#[cfg(target_os = "macos")]
fn a_side_the_pane_does_not_fit_falls_back_to_a_swap() {
    let (mut h, a, b, _, _) = stacked_panes();
    h.app.resize_view(WIN, (150.0, 250.0), 2.0);
    h.app.start_system_drag(WIN, Dragged::Pane(b.pane));
    let p = layout_params(h.app.windows.view(WIN).unwrap());
    let tree = h.app.panes.tree(a.tab).unwrap();
    assert!(
        !tree.clone().move_to(b.pane, a.pane, SplitDir::Left, &p),
        "the premise: {:?} {:?}",
        p.min,
        p.area
    );
    let ra = h.app.active_layout(WIN).rect_of(a.pane).unwrap();
    assert_eq!(
        h.app
            .drop_hover(WIN, px(ra.x + 2.0, ra.y + ra.h / 2.0), DropKind::Pane),
        Some(DropAt::Pane(a.pane, Zone::Center))
    );
}

/// 在 `rect`（pane）的抓手上按下左键。
#[cfg(target_os = "macos")]
fn press_handle(h: &mut Offscreen, rect: Rect) {
    h.app
        .pointer_moved(WIN, px(rect.x + rect.w / 2.0, rect.y + 2.0));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
}

#[cfg(target_os = "macos")]
fn release(h: &mut Offscreen) {
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
}

/// 派发到现在为止的效果，收下 BEGIN_PANE_DRAG（pane、矩形、标题）。
#[cfg(target_os = "macos")]
fn pane_drags(app: &mut Session) -> Vec<(PaneId, Rect, String)> {
    let mut out = Vec::new();
    drain(app, |effect| {
        if let Effect::Window(
            WIN,
            WindowEffect::BeginPaneDrag {
                pane, rect, title, ..
            },
        ) = effect
        {
            out.push((pane, rect, title));
        }
    });
    out
}

/// 按着抓手拖过 4 pt（3.9 pt 还不算）：发一次 BEGIN_PANE_DRAG（pane、它现在的矩形、标题），改记
/// 系统拖动，按下结束、抓手藏起来；之后再动不再发。到发出为止不报给程序。之后自己窗口里的落点走
/// drop_hover、drop_perform：拖到自己的 tab 条上拆成新 tab。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_drag_starts_a_system_drag_after_four_points() {
    let (mut h, a, b, _, rb) = stacked_panes();
    for fake in [&a, &b] {
        fake.modes.lock().unwrap().mouse = sotty_core::MouseTracking::Motion;
    }
    press_handle(&mut h, rb);
    for fake in [&a, &b] {
        fake.calls.lock().unwrap().clear();
    }
    let start = (rb.x + rb.w / 2.0, rb.y + 2.0);
    h.app.pointer_moved(WIN, px(start.0 + 3.9, start.1));
    assert_eq!(pane_drags(&mut h.app), [], "below the threshold");
    assert!(ws(&h.app).handle_press.is_some());
    assert!(h.app.system_drag.is_none());
    h.app.pointer_moved(WIN, px(start.0 + 4.0, start.1));
    let title = crate::tabbar::display_title(&h.app.panes.get(b.pane).unwrap().title);
    assert_eq!(pane_drags(&mut h.app), [(b.pane, rb, title)]);
    assert!(ws(&h.app).handle_press.is_none());
    assert_eq!(ws(&h.app).handle, None, "no handle while dragging");
    assert_eq!(
        h.app.system_drag.map(|d| d.item),
        Some(Dragged::Pane(b.pane))
    );
    for fake in [&a, &b] {
        let calls = fake.calls.lock().unwrap();
        assert!(
            !calls
                .iter()
                .any(|c| matches!(c, crate::fake_core::Call::Mouse(_))),
            "{calls:?}"
        );
    }
    // 会话开着时 AppKit 不再给 view 发移动；就算来了，也不再发一次。
    h.app.pointer_moved(WIN, px(start.0 + 40.0, start.1 + 40.0));
    assert_eq!(pane_drags(&mut h.app), [], "once per press");
    // 会话里落在自己的 tab 条上。
    let (x, y) = center(slotted(&h.app, WIN).tabs[1].tab);
    assert_eq!(
        h.app.drop_hover(WIN, px(x, y), DropKind::Pane),
        Some(Slot(1))
    );
    assert!(h.app.drop_perform(WIN, px(x, y), DropKind::Pane));
    h.app.drag_end(WIN);
    let tabs = h.tabs(WIN);
    assert_eq!(tabs.len(), 2);
    assert_eq!(h.app.panes.tab_of(b.pane), Some(tabs[1]));
}

/// 抓手按下就松开（没拖过 4 pt）：什么也不做，不开系统拖动。按着时失焦（可能收不到松开）：按下
/// 结束，之后再动也不发 BEGIN_PANE_DRAG。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_press_without_a_drag_does_nothing() {
    let (mut h, a, _, _, rb) = stacked_panes();
    let before = h.app.panes.tree(a.tab).unwrap().clone();
    press_handle(&mut h, rb);
    release(&mut h);
    assert_eq!(h.app.panes.tree(a.tab).unwrap(), &before, "a click");
    assert!(ws(&h.app).handle_press.is_none());
    assert!(h.app.system_drag.is_none());
    assert_eq!(pane_drags(&mut h.app), []);
    press_handle(&mut h, rb);
    h.app.focus_changed(WIN, false);
    assert!(ws(&h.app).handle_press.is_none());
    h.app
        .pointer_moved(WIN, px(rb.x + rb.w / 2.0 + 20.0, rb.y + 20.0));
    assert_eq!(pane_drags(&mut h.app), [], "after focus loss");
    release(&mut h);
    assert_eq!(h.app.panes.tree(a.tab).unwrap(), &before);
}

/// 漏调了 drag_end：源窗口下一次按下时 Rust 自己收尾（收起、空位），别的窗口里的按下不算。
#[test]
#[cfg(target_os = "macos")]
fn the_next_press_in_the_source_ends_a_forgotten_drag() {
    let (mut h, _, _) = two_windows(2, 1);
    let out = tear(&mut h, WIN, 1);
    let y = center(strip(&h.app, WIN2).bar).1;
    h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.mouse_button(WIN2, left, true, None);
    h.app.mouse_button(WIN2, left, false, None);
    assert!(h.app.system_drag.is_some(), "a press elsewhere");
    h.app.pointer_moved(WIN, px(out.0, out.1));
    h.app.mouse_button(WIN, left, true, None);
    assert!(h.app.system_drag.is_none());
    assert_eq!(h.app.tab_bar_model(ws(&h.app)).hidden, None);
    assert_eq!(h.app.windows.get(WIN2).unwrap().drop_hint, None);
}

/// 拖动只属于源窗口：只有源窗口里的 tab 收起，松手挪进别的窗口以后、drag_end 之前也不在那边
/// 收起；别的窗口调 drag_end 不算，拖动、收起和空位都还在。
#[test]
#[cfg(target_os = "macos")]
fn only_the_source_fades_and_ends_the_drag() {
    let (mut h, a, _) = two_windows(2, 1);
    tear(&mut h, WIN, 1);
    let y = center(strip(&h.app, WIN2).bar).1;
    assert_eq!(
        h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab),
        Some(Slot(0))
    );
    let win2 = h.app.windows.get(WIN2).unwrap();
    assert_eq!(h.app.tab_bar_model(win2).hidden, None);
    h.app.drag_end(WIN2);
    assert!(h.app.system_drag.is_some());
    assert_eq!(h.app.tab_bar_model(ws(&h.app)).hidden, Some(1));
    assert!(h.app.windows.get(WIN2).unwrap().drop_hint.is_some());
    h.app.tab_move_to_window(WIN2, a[1], 0);
    assert!(h.app.system_drag.is_some());
    assert_eq!(h.tabs(WIN2)[0], a[1]);
    let win2 = h.app.windows.get(WIN2).unwrap();
    assert_eq!(h.app.tab_bar_model(win2).hidden, None);
}

/// 漏调了 drag_end 又在别的窗口拖出一个 tab：新的拖动开始时清掉旧拖动留下的空位，旧的源
/// 窗口不再收起。
#[test]
#[cfg(target_os = "macos")]
fn a_new_drag_clears_the_marks_of_a_forgotten_one() {
    let (mut h, _, _) = two_windows(2, 1);
    tear(&mut h, WIN, 1);
    let y = center(strip(&h.app, WIN2).bar).1;
    h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab);
    assert!(h.app.windows.get(WIN2).unwrap().drop_hint.is_some());
    tear(&mut h, WIN2, 0);
    assert_eq!(tab_drags(&mut h.app).len(), 2);
    assert_eq!(h.app.windows.get(WIN2).unwrap().drop_hint, None);
    assert_eq!(h.app.tab_bar_model(ws(&h.app)).hidden, None);
}

/// 源窗口在拖动中被释放（tab 挪走以后它空了）：忘掉拖的东西，清掉别的窗口的空位。
#[test]
#[cfg(target_os = "macos")]
fn freeing_the_source_forgets_the_drag() {
    let (mut h, a, _) = two_windows(1, 1);
    tear(&mut h, WIN, 0);
    let y = center(strip(&h.app, WIN2).bar).1;
    assert_eq!(
        h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab),
        Some(Slot(0))
    );
    h.app.tab_move_to_window(WIN2, a[0], 0);
    h.app.drop_hover(WIN2, px(2.0, y), DropKind::Tab);
    assert!(h.app.windows.get(WIN2).unwrap().drop_hint.is_some());
    h.app.detach_window(WIN);
    assert!(h.app.system_drag.is_none());
    assert_eq!(h.app.windows.get(WIN2).unwrap().drop_hint, None);
    // 目标窗口被释放不影响拖动。
    let (mut h, _, _) = two_windows(2, 1);
    tear(&mut h, WIN, 0);
    h.app.detach_window(WIN2);
    assert!(h.app.system_drag.is_some());
}

/// 拖放经过时指针在 tab 栏一端：第一次只记时间，之后按经过的时间滚（一步最多按 EDGE_MAX_STEP
/// 算），返回值按滚过以后的位置算，每一步都要下一帧；画帧时指针不动也接着滚。离开两端就停，
/// 不再要帧。
#[test]
#[cfg(target_os = "macos")]
fn the_strip_scrolls_by_time_near_its_ends() {
    let (mut h, a, _) = two_windows(12, 1);
    h.app.tab_select(WIN, a[0]);
    h.app.start_system_drag(WIN2, Dragged::Tab(a[0]));
    h.app.sync_tab_scroll(WIN);
    let l = strip(&h.app, WIN);
    assert!(
        l.tabs.last().unwrap().tab.x > l.area.x + l.area.w,
        "it overflows"
    );
    let at = (l.area.x + l.area.w - 1.0, center(l.bar).1);
    let scroll = |app: &Session| app.windows.view(WIN).unwrap().tab_scroll;
    let back = |app: &mut Session, by: Duration| {
        let ws = ws_mut(app);
        ws.edge_scroll = Some(ws.edge_scroll.unwrap() - by);
    };
    let speed = EDGE_SPEED * (23.0 / 24.0);

    take_frames(&h.app);
    let first = h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab);
    assert_eq!(scroll(&h.app), 0.0, "the first step only notes the time");
    assert!(take_frames(&h.app).contains(&WIN));
    back(&mut h.app, Duration::from_millis(40));
    let second = h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab);
    let s = scroll(&h.app);
    assert!(s >= speed * 0.04 && s < speed * 0.045, "{s}");
    let (x, y) = at;
    assert_eq!(
        second,
        crate::tabdrag::gap_at(&slotted(&h.app, WIN), x, y).map(Slot)
    );
    assert!(first.is_some());
    assert!(take_frames(&h.app).contains(&WIN));
    back(&mut h.app, Duration::from_secs(10));
    h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab);
    let step = scroll(&h.app) - s;
    let cap = speed * EDGE_MAX_STEP.as_secs_f32();
    assert!(step > 0.0 && step <= cap + 0.01, "{step} vs {cap}");

    // 画帧：指针没动，接着滚。
    let s = scroll(&h.app);
    back(&mut h.app, Duration::from_millis(20));
    h.app.render(WIN);
    assert!(scroll(&h.app) > s);
    assert!(take_frames(&h.app).contains(&WIN));

    // 离开两端：停下，不再要帧。
    let (mx, my) = center(l.area);
    h.app.drop_hover(WIN, px(mx, my), DropKind::Tab);
    assert_eq!(ws(&h.app).edge_scroll, None);
    take_frames(&h.app);
    h.app.tick_edge_scroll(WIN);
    assert_eq!(take_frames(&h.app), []);
}

/// 栏里拖 tab 排序时指针到了一端也自动滚；松开就停。
#[test]
#[cfg(target_os = "macos")]
fn reordering_scrolls_near_the_ends_too() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let tabs: Vec<TabId> = (0..12)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab)
        .collect();
    h.app.tab_select(WIN, tabs[0]);
    h.app.sync_tab_scroll(WIN);
    let l = strip(&h.app, WIN);
    let (x, y) = center(l.tabs[0].tab);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x + 10.0, y));
    assert_eq!(ws(&h.app).edge_scroll, None, "not near an end");
    h.app.pointer_moved(WIN, px(l.area.x + l.area.w - 1.0, y));
    assert!(ws(&h.app).edge_scroll.is_some());
    let ws = ws_mut(&mut h.app);
    ws.edge_scroll = Some(ws.edge_scroll.unwrap() - Duration::from_millis(30));
    h.app.render(WIN);
    assert!(h.app.windows.view(WIN).unwrap().tab_scroll > 0.0);
    h.app.mouse_button(WIN, left, false, None);
    assert_eq!(super::ws(&h.app).edge_scroll, None);
}

/// 按着 tab、指针在栏的一端正在自动滚时，按下被丢掉（双击的第二下改名、窗口失焦）：自动滚动一起
/// 停下，不再要帧。tab 被拖到最左边那一格附近：前面还有 tab，往前滚。
#[test]
#[cfg(target_os = "macos")]
fn a_dropped_tab_press_stops_the_edge_scroll() {
    for how in ["double click", "focus lost"] {
        let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
        let tabs: Vec<TabId> = (0..12)
            .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab)
            .collect();
        h.app.focus_changed(WIN, true);
        h.app.set_double_click_interval(Duration::from_secs(60));
        // 滚到最后，再选露出来的第一个 tab：它贴着露出区的左边，前面还有 tab。
        h.app.tab_select(WIN, tabs[11]);
        h.app.sync_tab_scroll(WIN);
        let l = strip(&h.app, WIN);
        let lo = l.area.x;
        let j = l
            .tabs
            .iter()
            .position(|t| t.tab.x + t.tab.w > lo + 1.0)
            .unwrap();
        assert!(j > 0, "{how}");
        h.app.tab_select(WIN, tabs[j]);
        h.app.sync_tab_scroll(WIN);
        let l = strip(&h.app, WIN);
        assert!((l.tabs[j].tab.x - lo).abs() < 0.5, "{how}: {:?}", l.tabs[j]);
        let y = center(l.tabs[j].tab).1;
        let left = Some(sotty_core::MouseButton::Left);
        h.app.pointer_moved(WIN, px(lo + 12.0, y));
        h.app.mouse_button(WIN, left, true, None);
        h.app
            .pointer_moved(WIN, px(lo + 12.0 - crate::tabdrag::THRESHOLD - 2.0, y));
        assert!(ws(&h.app).edge_scroll.is_some(), "{how}: near the start");
        // 松开没送到。
        match how {
            "double click" => {
                h.app.mouse_button(WIN, left, true, None);
                assert_eq!(ws(&h.app).renaming_tab(), Some(tabs[j]), "{how}");
            }
            _ => h.app.focus_changed(WIN, false),
        }
        assert_eq!(ws(&h.app).edge_scroll, None, "{how}");
        take_frames(&h.app);
        h.app.tick_edge_scroll(WIN);
        assert_eq!(take_frames(&h.app), [] as [WindowId; 0], "{how}");
    }
}

/// 拖出去收起时其他 tab 滑过去：滑的时候每一帧都要下一帧；滑完画一次终点，之后不再要帧（空闲时
/// 不醒）。减弱动态效果时不滑。
#[test]
#[cfg(target_os = "macos")]
fn the_collapse_slides_and_then_stops_asking_for_frames() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    for _ in 0..3 {
        open_fake_tab(&mut h.app, "exec sleep 30", None);
    }
    drain(&mut h.app, |_| {});
    h.app.render(WIN);
    take_frames(&h.app);
    let moving = |app: &Session| ws(app).tab_slide.moving();
    assert!(!moving(&h.app));

    // 时钟定住：下面连着两次 render 都还在滑，不看两次之间隔了多久。
    let start = Instant::now();
    h.app.clock = Some(start);
    tear(&mut h, WIN, 1);
    take_frames(&h.app);
    h.app.render(WIN);
    assert!(moving(&h.app));
    assert_eq!(take_frames(&h.app), [WIN], "the next frame of the slide");
    h.app.render(WIN);
    assert_eq!(take_frames(&h.app), [WIN]);

    // 时钟走过 DURATION：滑动按时钟算，到点就落地。
    h.app.clock = Some(start + crate::tab_slide::DURATION);
    h.app.render(WIN);
    assert!(!moving(&h.app));
    assert_eq!(take_frames(&h.app), [], "landed: no more frames");
    h.app.render(WIN);
    assert_eq!(take_frames(&h.app), []);

    h.app.set_reduce_motion(true);
    h.app.drag_end(WIN);
    take_frames(&h.app);
    h.app.render(WIN);
    assert!(!moving(&h.app), "reduce motion");
    assert_eq!(take_frames(&h.app), []);
}

/// 往外拉到一半（变着形）按 Esc、或者松手：被拖的 tab 从画着的样子滑回原位，变形的进度一起退回
/// 0，放完照常画。在栏里拖着时进度是 0，但也按变形画（盖在最上面）。
#[test]
#[cfg(target_os = "macos")]
fn a_half_torn_tab_shrinks_back_on_escape_or_release() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    for _ in 0..3 {
        open_fake_tab(&mut h.app, "exec sleep 30", None);
    }
    drain(&mut h.app, |_| {});
    h.app.render(WIN);
    let morph = |app: &Session| {
        let m = app.tab_bar_model(ws(app)).morph?;
        Some((m.index, m.t))
    };
    let at = |t: f32| Some((0, t));
    let l = strip(&h.app, WIN);
    let (x, y) = center(l.tabs[0].tab);
    let half_out = l.bar.y + l.bar.h + TEAR / 2.0;
    let left = Some(sotty_core::MouseButton::Left);
    for release in [false, true] {
        ws_mut(&mut h.app).tab_presses.interrupt();
        h.app.pointer_moved(WIN, px(x, y));
        h.app.mouse_button(WIN, left, true, None);
        h.app.pointer_moved(WIN, px(x + 10.0, y));
        // 一过阈值就盖住，不等这一帧排出变形。
        assert_eq!(
            h.app.chrome_reserve(WIN),
            Reserve::View,
            "from the threshold"
        );
        h.app.render(WIN);
        assert_eq!(morph(&h.app), at(0.0), "in the bar");
        assert_eq!(h.app.chrome_reserve(WIN), Reserve::View, "covers the view");
        h.app.pointer_moved(WIN, px(x + 10.0, half_out));
        h.app.render(WIN);
        assert_eq!(morph(&h.app), at(0.875), "halfway out");
        let covered = h.app.windows.view(WIN).unwrap().renderer.chrome_rect_px();
        assert!(ws(&h.app).tab_drag.is_some(), "not torn yet");
        if release {
            h.app.mouse_button(WIN, left, false, None);
        } else {
            h.app.key(WIN, escape());
        }
        h.app.render(WIN);
        assert_eq!(
            morph(&h.app),
            at(0.875),
            "starts from where it was ({release})"
        );
        assert_eq!(h.app.chrome_reserve(WIN), Reserve::View, "until it is back");
        assert!(ws(&h.app).tab_slide.moving());
        ws_mut(&mut h.app)
            .tab_slide
            .rewind(crate::tab_slide::DURATION);
        h.app.render(WIN);
        assert_eq!(morph(&h.app), None, "back to a tab ({release})");
        assert_eq!(h.app.chrome_reserve(WIN), Reserve::None);
        // 退完的这一帧就交给渲染器放开：chrome 层摆回 tab 栏，渲染器自己定时缩 drawable，不用等
        // 别的原因画帧。
        let r = &h.app.windows.view(WIN).unwrap().renderer;
        assert_ne!(r.chrome_rect_px(), covered, "released ({release})");
        assert!(
            r.next_wakeup_of(Layer::Chrome).is_some(),
            "shrinks on its own ({release})"
        );
        if !release {
            h.app.mouse_button(WIN, left, false, None);
        }
    }
    assert!(tab_drags(&mut h.app).is_empty(), "never torn");

    // 拉出去：它这时已经是拖动图像，原位直接收起，不从图像那里退回 tab。
    ws_mut(&mut h.app).tab_presses.interrupt();
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x + 10.0, y));
    h.app.pointer_moved(WIN, px(x + 10.0, half_out));
    h.app.render(WIN);
    h.app.pointer_moved(WIN, px(x + 10.0, half_out + TEAR));
    assert_eq!(tab_drags(&mut h.app).len(), 1);
    h.app.render(WIN);
    assert_eq!(morph(&h.app), None, "torn");
    h.app.drag_end(WIN);
    h.app.mouse_button(WIN, left, false, None);
}

/// 在栏里拖着（进度 0）又回到按下的地方再按 Esc：画的样子和终点一样，不滑，不要帧。
#[test]
#[cfg(target_os = "macos")]
fn cancelling_where_it_was_pressed_does_not_slide() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    for _ in 0..3 {
        open_fake_tab(&mut h.app, "exec sleep 30", None);
    }
    drain(&mut h.app, |_| {});
    h.app.render(WIN);
    let l = strip(&h.app, WIN);
    let (x, y) = center(l.tabs[0].tab);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x + 10.0, y));
    h.app.render(WIN);
    h.app.pointer_moved(WIN, px(x, y));
    ws_mut(&mut h.app)
        .tab_slide
        .rewind(crate::tab_slide::DURATION);
    h.app.render(WIN);
    let morph = |app: &Session| app.tab_bar_model(ws(app)).morph.map(|m| (m.index, m.t));
    assert_eq!(morph(&h.app), Some((0, 0.0)), "in the bar");
    assert!(!ws(&h.app).tab_slide.moving());
    h.app.key(WIN, escape());
    take_frames(&h.app);
    h.app.render(WIN);
    assert!(!ws(&h.app).tab_slide.moving(), "nothing to slide back");
    assert_eq!(morph(&h.app), None);
    assert_eq!(take_frames(&h.app), [], "no more frames");
    h.app.mouse_button(WIN, left, false, None);
}

/// 缩略图在栏里拖着时画好了：拖动图像的大小从这时起长到缩略图的大小（逻辑 pt，像素除以窗口的
/// scale）。拖出时 BEGIN_TAB_DRAG 的 rect 已经朝它长了（长了多少看隔了多久），指针还在它的正中间
/// （按在 tab 的正中间）。
#[test]
#[cfg(target_os = "macos")]
fn a_ready_thumbnail_sizes_the_drag_image() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let [a, _] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    drain(&mut h.app, |_| {});
    let l = strip(&h.app, WIN);
    let tab = l.tabs[0].tab;
    let image = |app: &Session| {
        let drag = ws(app).current_tab_drag().unwrap();
        drag.image_size(tab, Instant::now() + GROW)
    };
    drag_first_tab(&mut h, a);
    let title = image(&h.app);
    assert_eq!(
        title,
        (tab.w.clamp(80.0, 240.0), crate::tabdrag::TITLE_IMAGE_HEIGHT)
    );
    thumbnail_idle(&mut h.app);
    let grid = ws(&h.app).view.as_ref().unwrap().chrome.grid;
    let (pw, ph) = crate::thumbnail::pixel_size((grid.w, grid.h), 2.0).0;
    let thumb = (pw as f32 / 2.0, ph as f32 / 2.0);
    assert_eq!(image(&h.app), thumb);
    let uploaded = |app: &Session| {
        let w = app.windows.view(WIN).unwrap();
        w.morph_image.as_ref().map(|i| i.size())
    };
    assert_eq!(uploaded(&h.app), Some((pw, ph)), "on the GPU for the morph");

    let set_ready = |app: &mut Session, at: Instant| {
        let (drag, _) = ws_mut(app).tab_drag.as_mut().unwrap();
        drag.thumb_ready(thumb, at);
    };
    // 还在栏里（进度 0）：图像在长也看不出来，不为它要帧。
    set_ready(&mut h.app, Instant::now());
    let (cx, cy) = center(tab);
    h.app.pointer_moved(WIN, px(cx + 14.0, cy));
    take_frames(&h.app);
    h.app.render(WIN);
    assert_eq!(take_frames(&h.app), [], "in the bar");

    // 变着形、图像还在长：每画一帧都要下一帧；长完不再要。
    let l2 = strip(&h.app, WIN);
    h.app
        .pointer_moved(WIN, px(cx + 10.0, l2.bar.y + l2.bar.h + TEAR / 2.0));
    set_ready(&mut h.app, Instant::now());
    h.app.render(WIN);
    take_frames(&h.app);
    h.app.render(WIN);
    assert_eq!(take_frames(&h.app), [WIN], "growing");
    set_ready(&mut h.app, Instant::now() - GROW);
    h.app.render(WIN);
    take_frames(&h.app);
    h.app.render(WIN);
    assert_eq!(take_frames(&h.app), [], "grown");

    let pointer = (center(tab).0 + 10.0, l.bar.y + l.bar.h + TEAR + 1.0);
    tear_first_tab(&mut h);
    let drags = tab_drags(&mut h.app);
    let [(_, _, rect, _)] = &drags[..] else {
        panic!("one tear: {drags:?}");
    };
    assert!(
        h.app
            .tab_bar_model(ws(&h.app))
            .morph
            .unwrap()
            .image
            .is_some(),
        "the morph shows it"
    );
    let bg = ws(&h.app)
        .view
        .as_ref()
        .unwrap()
        .renderer
        .theme()
        .terminal
        .bg;
    assert_eq!(
        h.app.tab_bar_model(ws(&h.app)).morph.unwrap().backdrop,
        sotty_render::ui::Rgba::rgb(bg.r, bg.g, bg.b),
        "over the terminal background"
    );
    let between = |v: f32, a: f32, b: f32| v >= a.min(b) && v <= a.max(b);
    assert!(between(rect.w, title.0, thumb.0), "{rect:?}");
    assert!(between(rect.h, title.1, thumb.1), "{rect:?}");
    assert!((rect.x + rect.w / 2.0 - pointer.0).abs() < 0.01, "{rect:?}");
    assert!((rect.y + rect.h / 2.0 - pointer.1).abs() < 0.01, "{rect:?}");
    // 变成了拖动会话的图像：窗口里不再画变形，图也丢掉。
    h.app.render(WIN);
    assert_eq!(uploaded(&h.app), None, "dropped after the tear");
    h.app.drag_end(WIN);
}

/// 松手后变形还在往回退时按下另一个 tab：上一次的缩略图丢掉，不跟着新拖的 tab 出现。
#[test]
#[cfg(target_os = "macos")]
fn a_new_press_drops_the_last_thumbnail() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let [a, _] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    drain(&mut h.app, |_| {});
    h.app.render(WIN);
    let uploaded = |app: &Session| app.windows.view(WIN).unwrap().morph_image.is_some();
    drag_first_tab(&mut h, a);
    thumbnail_idle(&mut h.app);
    assert!(uploaded(&h.app));
    let l = strip(&h.app, WIN);
    let (x, _) = center(l.tabs[0].tab);
    h.app
        .pointer_moved(WIN, px(x + 10.0, l.bar.y + l.bar.h + TEAR / 2.0));
    h.app.render(WIN);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.mouse_button(WIN, left, false, None);
    h.app.render(WIN);
    assert!(ws(&h.app).tab_slide.morph().is_some());
    assert!(uploaded(&h.app), "kept while it shrinks back");

    ws_mut(&mut h.app).tab_presses.interrupt();
    let (x, y) = center(l.tabs[1].tab);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    assert!(!uploaded(&h.app), "dropped on the next press");
    h.app.mouse_button(WIN, left, false, None);
}

/// 拖着 tab、tab 在滑的时候，右边那一格照旧显示状态（模型的 `sliding`），也不出 tooltip；滑完
/// 指针还在某一格上，就按悬停处理：出 "Close Tab"（sotty-10 定）。
#[test]
#[cfg(target_os = "macos")]
fn the_slot_waits_for_drags_and_slides_to_settle() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    for _ in 0..3 {
        open_fake_tab(&mut h.app, "exec sleep 30", None);
    }
    drain(&mut h.app, |_| {});
    h.app.render(WIN);
    let tip = |app: &mut Session| {
        app.update_tooltip(WIN);
        app.windows.view(WIN).unwrap().tooltip.clone()
    };
    let slot = center(strip(&h.app, WIN).tabs[2].slot);

    // 栏里拖着排序：指针移到别的 tab 的那一格上也不出 tooltip。
    let l = strip(&h.app, WIN);
    let (x, y) = center(l.tabs[0].tab);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x + 30.0, y));
    assert!(ws(&h.app).dragged_tab().is_some());
    h.app.pointer_moved(WIN, px(slot.0, slot.1));
    assert_eq!(tip(&mut h.app), None, "dragging");
    h.app.mouse_button(WIN, left, false, None);
    ws_mut(&mut h.app)
        .tab_slide
        .rewind(crate::tab_slide::DURATION);
    h.app.render(WIN);
    assert!(!ws(&h.app).tab_slide.moving());
    assert_eq!(
        tip(&mut h.app).as_deref(),
        Some(tabbar::CLOSE_TAB_TOOLTIP),
        "dropped"
    );

    // 拖出去，原位收起，别的 tab 滑过去。滑的时候指针停在某一格上：模型说在滑，不出 tooltip；
    // 滑完出 "Close Tab"。
    tear(&mut h, WIN, 1);
    h.app.render(WIN);
    assert!(ws(&h.app).tab_slide.moving(), "the others slide over");
    h.app.pointer_moved(WIN, px(slot.0, slot.1));
    assert!(matches!(
        h.app.windows.view(WIN).unwrap().tab_hover,
        Some(Hit::Close(_))
    ));
    assert!(h.app.tab_bar_model(ws(&h.app)).sliding);
    assert_eq!(tip(&mut h.app), None, "sliding");
    ws_mut(&mut h.app)
        .tab_slide
        .rewind(crate::tab_slide::DURATION);
    h.app.render(WIN);
    assert!(!h.app.tab_bar_model(ws(&h.app)).sliding);
    assert_eq!(
        tip(&mut h.app).as_deref(),
        Some(tabbar::CLOSE_TAB_TOOLTIP),
        "landed"
    );
    h.app.drag_end(WIN);
}

/// 滑动开始的那一帧（复查员 10-26 的探针）：指针停在一个 Working 的 tab 上，那一格照旧是
/// spinner（动画区不空），不换成 ×。`paint_frame` 先让 `tab_slide` 算完这一帧再建模型，顺序
/// 反过来这一帧就会画 ×。滑完以后同样悬停，换成 ×，动画区空了。
#[test]
#[cfg(target_os = "macos")]
fn the_first_frame_of_a_slide_keeps_the_status() {
    use sotty_agents::AgentState;
    use sotty_agents::process::DetectedAgent;
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let mut tabs = Vec::new();
    for _ in 0..3 {
        tabs.push(open_fake_tab(&mut h.app, "exec sleep 30", None));
    }
    drain(&mut h.app, |_| {});
    h.app.render(WIN);
    let detected = DetectedAgent {
        kind: sotty_agents::AgentKind::Claude,
        pid: 10,
        version: None,
        bypass: false,
        resume_args: None,
        session: None,
        cwd: None,
    };
    h.app
        .panes
        .get_mut(tabs[2].pane)
        .unwrap()
        .agent
        .on_detected(Some(detected), None, Instant::now());
    super::report(&mut h.app, tabs[2].pane, AgentState::Working);
    tear(&mut h, WIN, 0);
    assert!(
        !ws(&h.app).tab_slide.moving(),
        "not sliding before the frame"
    );
    h.app.windows.view_mut(WIN).unwrap().tab_hover = Some(Hit::Tab(2));
    h.app.render(WIN);
    assert!(
        ws(&h.app).tab_slide.moving(),
        "the first frame of the slide"
    );
    assert!(
        h.app
            .tab_shown(tabs[2].tab, Instant::now())
            .status
            .is_some(),
        "status survived the render"
    );
    assert!(
        !h.app
            .windows
            .view_mut(WIN)
            .unwrap()
            .tab_ui
            .animated()
            .is_empty(),
        "the spinner is drawn, not the close button"
    );
    ws_mut(&mut h.app)
        .tab_slide
        .rewind(crate::tab_slide::DURATION);
    h.app.render(WIN);
    h.app.render(WIN);
    assert!(!ws(&h.app).tab_slide.moving());
    assert!(
        h.app
            .windows
            .view_mut(WIN)
            .unwrap()
            .tab_ui
            .animated()
            .is_empty(),
        "after the slide the close button replaces the spinner"
    );
    h.app.drag_end(WIN);
}

/// 拖放经过时按"tab 加空位"的格子数滚：滚到底时最后那个空位整个露出来。
#[test]
#[cfg(target_os = "macos")]
fn the_strip_scrolls_far_enough_to_show_the_last_gap() {
    let (mut h, a, _) = two_windows(12, 1);
    h.app.tab_select(WIN, a[0]);
    h.app.start_system_drag(WIN2, Dragged::Tab(a[0]));
    h.app.sync_tab_scroll(WIN);
    let l = strip(&h.app, WIN);
    let at = (l.area.x + l.area.w - 1.0, center(l.bar).1);
    for _ in 0..200 {
        h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab);
        let ws = ws_mut(&mut h.app);
        if let Some(t) = ws.edge_scroll {
            ws.edge_scroll = Some(t - EDGE_MAX_STEP);
        }
    }
    assert_eq!(ws(&h.app).edge_scroll, None, "reached the end");
    let s = slotted(&h.app, WIN);
    let last = s.tabs.last().unwrap().tab;
    assert_eq!(s.tabs.len(), 13);
    assert!(
        last.x + last.w <= s.area.x + s.area.w + 0.01,
        "{last:?} vs {:?}",
        s.area
    );
    assert_eq!(
        h.app.drop_hover(WIN, px(at.0, at.1), DropKind::Tab),
        Some(Slot(12))
    );
}

/// 松在所有窗口外面：tab 等新窗口第一次定下网格才挪走。这段时间里它照样收起，中间画帧也不
/// 展开；挪走以后位置没变，不滑也不要帧（复查员 10-25 的推断：原来先展开、挪走后右边的 tab
/// 多冲一格再滑回来）。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_waiting_for_its_new_window_stays_collapsed() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.app.set_can_open_windows(true);
    h.app.started = true;
    let [a, b, c] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    drain(&mut h.app, |_| {});
    h.app.render(WIN);
    tear(&mut h, WIN, 1);
    h.app.render(WIN);
    ws_mut(&mut h.app)
        .tab_slide
        .rewind(crate::tab_slide::DURATION);
    h.app.render(WIN);
    assert!(!ws(&h.app).tab_slide.moving());

    h.app.tab_move_to_new_window(WIN, b);
    h.app.drag_end(WIN);
    take_frames(&h.app);
    h.app.render(WIN);
    assert_eq!(h.tabs(WIN), [a, b, c], "still here until the window opens");
    assert_eq!(h.app.tab_bar_model(ws(&h.app)).hidden, Some(1));
    assert!(!ws(&h.app).tab_slide.moving(), "it does not open up");
    assert_eq!(take_frames(&h.app), []);

    h.attach(WIN2, 1);
    assert_eq!(h.tabs(WIN), [a, c]);
    assert_eq!(h.tabs(WIN2), [b]);
    take_frames(&h.app);
    h.app.render(WIN);
    assert_eq!(h.app.tab_bar_model(ws(&h.app)).hidden, None);
    assert!(!ws(&h.app).tab_slide.moving(), "nothing moved");
    assert_eq!(take_frames(&h.app), []);
}

/// 等着挪进新窗口的 tab，新窗口没来：前端报建不了（drop_seed）、新窗口还没定下网格就关了、过了
/// SEED_TTL 前端也没来建，tab 都在原来的窗口里重新露出来，原来的窗口重画。过期那一刻要定时醒来。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_whose_new_window_never_comes_shows_again() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.app.set_can_open_windows(true);
    h.app.started = true;
    let [_, b, _] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    drain(&mut h.app, |_| {});
    let hidden = |app: &Session| app.tab_bar_model(ws(app)).hidden;

    take_frames(&h.app);
    h.app.tab_move_to_new_window(WIN, b);
    assert_eq!(hidden(&h.app), Some(1));
    assert_eq!(take_frames(&h.app), [WIN], "it collapses now");
    h.app.drop_seed(1);
    assert_eq!(hidden(&h.app), None, "the frontend could not open it");
    assert_eq!(take_frames(&h.app), [WIN]);

    h.app.tab_move_to_new_window(WIN, b);
    h.attach_unlaid(WIN2, 2);
    assert_eq!(hidden(&h.app), Some(1), "attached, not laid out yet");
    take_frames(&h.app);
    h.app.close_requested(WIN2);
    assert_eq!(hidden(&h.app), None, "closed before its first layout");
    assert!(take_frames(&h.app).contains(&WIN));
    h.app.detach_window(WIN2);

    // 前端没关就直接释放了还没定下网格的新窗口。
    h.app.tab_move_to_new_window(WIN, b);
    h.attach_unlaid(WIN2, 3);
    assert_eq!(hidden(&h.app), Some(1));
    take_frames(&h.app);
    h.app.detach_window(WIN2);
    assert_eq!(hidden(&h.app), None, "freed before its first layout");
    assert!(take_frames(&h.app).contains(&WIN));

    // 前端来建窗口时 seed 已经过期了（定时还没来得及清）。
    h.app.tab_move_to_new_window(WIN, b);
    let (_, at) = h.app.window_seeds.get_mut(&4).unwrap();
    *at -= SEED_TTL;
    take_frames(&h.app);
    h.attach_unlaid(WIN2, 4);
    assert_eq!(hidden(&h.app), None, "expired on arrival");
    assert!(take_frames(&h.app).contains(&WIN));
    h.app.detach_window(WIN2);

    h.app.tab_move_to_new_window(WIN, b);
    assert_eq!(hidden(&h.app), Some(1));
    let due = h.app.seed_expiry().expect("a wakeup when it expires");
    assert!(h.app.timers().is_some_and(|t| t <= due));
    take_frames(&h.app);
    h.app.tick(due);
    assert_eq!(h.app.seed_expiry(), None);
    assert_eq!(hidden(&h.app), None, "expired");
    assert_eq!(take_frames(&h.app), [WIN]);
}

/// Esc 键。
#[cfg(target_os = "macos")]
fn escape() -> KeyInput {
    let mut esc = plain_key('x');
    esc.event.logical = sotty_core::Key::Named(sotty_core::NamedKey::Escape);
    esc
}

/// 等缩略图的任务画完，结果经主线程队列回来、处理掉（丢掉的也要等：同时只画一张）。
#[cfg(target_os = "macos")]
fn thumbnail_idle(app: &mut Session) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.thumbs.busy() {
        assert!(Instant::now() < deadline, "the thumbnail never came back");
        std::thread::sleep(Duration::from_millis(1));
        app.process_main_queue();
    }
}

/// 下一张缩略图先不画，直到往返回的 channel 里发一次。
#[cfg(target_os = "macos")]
fn hold_thumbnail(app: &mut Session) -> mpsc::Sender<()> {
    let (tx, rx) = mpsc::channel();
    app.thumb_hold = Some(rx);
    tx
}

/// 派发到现在为止的效果：BEGIN_*_DRAG 带的缩略图（没带是 None），和 DRAG_IMAGE（窗口、种类、编号、
/// 尺寸）。
#[cfg(target_os = "macos")]
type DragThumbs = (
    Vec<Option<crate::thumbnail::Thumbnail>>,
    Vec<(WindowId, DropKind, u64, (u32, u32))>,
);

#[cfg(target_os = "macos")]
fn drag_thumbs(app: &mut Session) -> DragThumbs {
    let (mut begins, mut images) = (Vec::new(), Vec::new());
    drain(app, |effect| match effect {
        Effect::Window(_, WindowEffect::BeginTabDrag { thumb, .. })
        | Effect::Window(_, WindowEffect::BeginPaneDrag { thumb, .. }) => begins.push(thumb),
        Effect::Window(win, WindowEffect::DragImage { kind, id, thumb }) => {
            images.push((win, kind, id, (thumb.width, thumb.height)))
        }
        _ => {}
    });
    (begins, images)
}

/// 在 `pane` 的快照第一行写 20 个 W（fake 内核不碰格子，写了就一直在）。
#[cfg(target_os = "macos")]
fn write_first_row(app: &Session, pane: PaneId) {
    let snap = app.panes.get(pane).unwrap().shared_snapshot();
    let mut snap = snap.borrow_mut();
    snap.reset(40, 10);
    for cell in snap.rows[0].cells.iter_mut().take(20) {
        cell.ch = 'W';
    }
}

/// 缩略图左上角（左边 100 px、上面 `top` px）里不是背景色的像素有几个：第一行的字画在那里。
#[cfg(target_os = "macos")]
fn ink_at_the_top(app: &Session, thumb: &crate::thumbnail::Thumbnail, top: u32) -> usize {
    let bg = ws(app).view.as_ref().unwrap().renderer.theme().terminal.bg;
    let px = thumb.rgba.as_chunks::<4>().0;
    (0..top)
        .flat_map(|y| (0..100).map(move |x| (y * thumb.width + x) as usize))
        .filter(|&i| px[i][..3] != [bg.r, bg.g, bg.b])
        .count()
}

/// 在 WIN 的第 0 个 tab 上按下，拖过阈值（还在 tab 栏里）：开始画缩略图。
#[cfg(target_os = "macos")]
fn drag_first_tab(h: &mut Offscreen, tab: TabId) {
    thumbnail_idle(&mut h.app);
    // 不算双击（双击 tab 是改名）。
    ws_mut(&mut h.app).tab_presses.interrupt();
    let (x, y) = center(strip(&h.app, WIN).tabs[0].tab);
    h.app.pointer_moved(WIN, px(x, y));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    h.app.pointer_moved(WIN, px(x + 2.0, y));
    assert_eq!(h.app.thumbs.key(), None, "below the threshold");
    h.app.pointer_moved(WIN, px(x + 10.0, y));
    assert_eq!(h.app.thumbs.key(), Some(Dragged::Tab(tab)));
}

/// 接着 [`drag_first_tab`] 往下拖出 tab 栏。
#[cfg(target_os = "macos")]
fn tear_first_tab(h: &mut Offscreen) {
    let l = strip(&h.app, WIN);
    let x = center(l.tabs[0].tab).0 + 10.0;
    h.app
        .pointer_moved(WIN, px(x, l.bar.y + l.bar.h + TEAR + 1.0));
}

/// 拖 tab 的缩略图（[`crate::thumbnail`]）：过了阈值才开始画；Esc、在栏里松手、失焦、双击时丢掉。拖出时已经
/// 画好就跟着 BEGIN_TAB_DRAG 发，画的是整个网格区域（pane 从区域的左上角画起），长边 200 pt；这时
/// 不再发 DRAG_IMAGE。
#[test]
#[cfg(target_os = "macos")]
fn a_tab_drag_brings_its_thumbnail() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let [first, _] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None));
    let a = first.tab;
    write_first_row(&h.app, first.pane);
    drain(&mut h.app, |_| {});
    let left = Some(sotty_core::MouseButton::Left);
    drag_first_tab(&mut h, a);
    h.app.key(WIN, escape());
    assert_eq!(h.app.thumbs.key(), None, "Esc");
    h.app.mouse_button(WIN, left, false, None);
    drag_first_tab(&mut h, a);
    h.app.mouse_button(WIN, left, false, None);
    assert_eq!(h.app.thumbs.key(), None, "released in the bar");
    drag_first_tab(&mut h, a);
    h.app.focus_changed(WIN, false);
    assert_eq!(h.app.thumbs.key(), None, "focus lost");
    h.app.focus_changed(WIN, true);
    h.app.mouse_button(WIN, left, false, None);
    drain(&mut h.app, |_| {});
    // 松开没送到，接着又按同一个 tab：是双击（改名），拖动和缩略图一起丢掉。
    h.app.set_double_click_interval(Duration::from_secs(60));
    drag_first_tab(&mut h, a);
    h.app.mouse_button(WIN, left, true, None);
    assert_eq!(ws(&h.app).renaming_tab(), Some(a));
    assert_eq!(h.app.thumbs.key(), None, "double click");
    h.app.key(WIN, escape());
    h.app.mouse_button(WIN, left, false, None);
    drain(&mut h.app, |_| {});

    drag_first_tab(&mut h, a);
    thumbnail_idle(&mut h.app);
    tear_first_tab(&mut h);
    let (begins, images) = drag_thumbs(&mut h.app);
    let [Some(thumb)] = &begins[..] else {
        panic!("one drag with a thumbnail: {begins:?}");
    };
    let grid = ws(&h.app).view.as_ref().unwrap().chrome.grid;
    assert_eq!(
        (thumb.width, thumb.height),
        crate::thumbnail::pixel_size((grid.w, grid.h), 2.0).0
    );
    assert_eq!(thumb.width.max(thumb.height), 400);
    // 1 px 一 pt：第一行的字在 16–24 px。没减去网格区域的位置时往下错 32 pt。
    assert!(ink_at_the_top(&h.app, thumb, 32) > 20, "the first row");
    assert_eq!(images, []);
    thumbnail_idle(&mut h.app);
    assert_eq!(drag_thumbs(&mut h.app).1, [], "no DRAG_IMAGE after all");
    h.app.drag_end(WIN);
}

/// 拖改完尺寸还没补过的后台 tab：按下就切过去，切过去时按现在的布局补上，所以缩略图画的是新网格，
/// 不按旧网格画。
#[test]
#[cfg(target_os = "macos")]
fn a_stale_tab_fits_before_its_thumbnail() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let [first, _] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None));
    drain(&mut h.app, |_| {});
    h.app.resized(WIN, (400, 250));
    assert_eq!(ws(&h.app).stale_tabs, [first.tab]);
    drag_first_tab(&mut h, first.tab);
    let grid = h.app.windows.view(WIN).unwrap().grid.current();
    assert_eq!(h.app.panes.get(first.pane).unwrap().size(), grid.clamped());
    assert!(ws(&h.app).stale_tabs.is_empty());
    thumbnail_idle(&mut h.app);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
}

/// 拖出时还没画好：BEGIN_TAB_DRAG 不带图、不等；画好以后给源窗口发一次 DRAG_IMAGE，种类和编号是
/// 这个 tab。
#[test]
#[cfg(target_os = "macos")]
fn a_thumbnail_drawn_after_the_tear_follows() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let [a, _] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    drain(&mut h.app, |_| {});
    let go = hold_thumbnail(&mut h.app);
    drag_first_tab(&mut h, a);
    let started = Instant::now();
    tear_first_tab(&mut h);
    assert!(started.elapsed() < Duration::from_secs(1), "no waiting");
    let (begins, images) = drag_thumbs(&mut h.app);
    assert_eq!((begins, images), (vec![None], vec![]));
    go.send(()).unwrap();
    thumbnail_idle(&mut h.app);
    let grid = ws(&h.app).view.as_ref().unwrap().chrome.grid;
    let size = crate::thumbnail::pixel_size((grid.w, grid.h), 2.0).0;
    assert_eq!(
        drag_thumbs(&mut h.app).1,
        [(WIN, DropKind::Tab, a.get(), size)]
    );
    assert_eq!(h.app.thumbs.key(), Some(Dragged::Tab(a)), "not drawn again");
    h.app.drag_end(WIN);
    assert_eq!(h.app.thumbs.key(), None);

    // 发给源窗口 WIN2（第 0 个是接上窗口时开的 tab，测试里没有 pane 可画）。
    let (mut h, _, b) = two_windows(1, 2);
    let go = hold_thumbnail(&mut h.app);
    tear(&mut h, WIN2, 1);
    go.send(()).unwrap();
    thumbnail_idle(&mut h.app);
    let images = drag_thumbs(&mut h.app).1;
    let sent: Vec<_> = images.iter().map(|&(w, k, id, _)| (w, k, id)).collect();
    assert_eq!(sent, [(WIN2, DropKind::Tab, b[1].get())]);
    h.app.drag_end(WIN2);
}

/// 漏调了 drag_end（WIN2 拖出去的会话还记着），用户又在 WIN 里拖另一个 tab：WIN 的缩略图画好时
/// 不当成 WIN2 那次拖动的 DRAG_IMAGE 发出去，留到 WIN 拖出时跟着 BEGIN_TAB_DRAG。
#[test]
#[cfg(target_os = "macos")]
fn a_thumbnail_for_another_drag_is_not_sent_to_a_stale_one() {
    let (mut h, a, b) = two_windows(2, 2);
    tear(&mut h, WIN2, 1);
    thumbnail_idle(&mut h.app);
    // 会话开起来以后 view 收不到 mouseUp，这里也不松。
    drain(&mut h.app, |_| {});
    assert_eq!(h.app.thumbs.key(), Some(Dragged::Tab(b[1])));
    // 不经 drag_first_tab：系统拖动还记着 b[1]，过阈值之前 key 不是 None。
    let left = Some(sotty_core::MouseButton::Left);
    let (x, y) = center(strip(&h.app, WIN).tabs[0].tab);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x + 10.0, y));
    assert_eq!(h.app.thumbs.key(), Some(Dragged::Tab(a[0])));
    thumbnail_idle(&mut h.app);
    assert_eq!(drag_thumbs(&mut h.app).1, [], "nothing for WIN2's drag");
    tear_first_tab(&mut h);
    let (begins, images) = drag_thumbs(&mut h.app);
    assert!(matches!(begins[..], [Some(_)]), "{begins:?}");
    assert_eq!(images, []);
    h.app.drag_end(WIN);
}

/// 上一张还在画时开始的拖动先不画，上一张的结果回来时再起（同时只画一张）。
#[test]
#[cfg(target_os = "macos")]
fn a_drag_started_while_drawing_waits_its_turn() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let [a, _] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    drain(&mut h.app, |_| {});
    let go = hold_thumbnail(&mut h.app);
    drag_first_tab(&mut h, a);
    h.app.key(WIN, escape());
    let left = Some(sotty_core::MouseButton::Left);
    h.app.mouse_button(WIN, left, false, None);
    // 不经 drag_first_tab：它先等上一张画完。
    ws_mut(&mut h.app).tab_presses.interrupt();
    let (x, y) = center(strip(&h.app, WIN).tabs[0].tab);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    h.app.pointer_moved(WIN, px(x + 10.0, y));
    assert!(h.app.thumbs.busy());
    assert_eq!(h.app.thumbs.key(), None, "waits for the previous one");
    go.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while h.app.thumbs.key().is_none() {
        assert!(Instant::now() < deadline, "never started");
        std::thread::sleep(Duration::from_millis(1));
        h.app.process_main_queue();
    }
    assert_eq!(h.app.thumbs.key(), Some(Dragged::Tab(a)));
    thumbnail_idle(&mut h.app);
    h.app.mouse_button(WIN, left, false, None);
}

/// 画好时拖动已经结束了（drag_end），或者源窗口已经释放了：不发 DRAG_IMAGE。
#[test]
#[cfg(target_os = "macos")]
fn a_late_thumbnail_is_dropped() {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let [a, _] = std::array::from_fn(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab);
    drain(&mut h.app, |_| {});
    let go = hold_thumbnail(&mut h.app);
    drag_first_tab(&mut h, a);
    tear_first_tab(&mut h);
    h.app.drag_end(WIN);
    go.send(()).unwrap();
    thumbnail_idle(&mut h.app);
    assert_eq!(
        drag_thumbs(&mut h.app),
        (vec![None], vec![]),
        "after drag_end"
    );
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);

    // 从 WIN2 拖出去，WIN2 在画好之前释放了。
    let (mut h, _, b) = two_windows(1, 2);
    let go = hold_thumbnail(&mut h.app);
    // 第 0 个是接上窗口时开的 tab，测试里没有 pane 可画。
    tear(&mut h, WIN2, 1);
    assert_eq!(h.app.thumbs.key(), Some(Dragged::Tab(b[1])));
    h.app.detach_window(WIN2);
    go.send(()).unwrap();
    thumbnail_idle(&mut h.app);
    assert_eq!(drag_thumbs(&mut h.app).1, [], "after the window was freed");
}

/// 拖 pane 的缩略图：同上，画的是这个 pane（从它的左上角画起），在抓手上按下就开始画（还没拖过
/// 4 pt）。拖动开始时还没画好的，画好以后发 DRAG_IMAGE，种类和编号是这个 pane。取快照不动 pane
/// 自己快照里的 damage（下一帧照常吸收）。
#[test]
#[cfg(target_os = "macos")]
fn a_pane_drag_brings_its_thumbnail() {
    let (mut h, _, b, _, rb) = stacked_panes();
    let x = rb.x + rb.w / 2.0;
    write_first_row(&h.app, b.pane);
    let snapshot = h.app.panes.get(b.pane).unwrap().shared_snapshot();
    snapshot.borrow_mut().damage.full = true;
    let press = |h: &mut Offscreen| {
        thumbnail_idle(&mut h.app);
        assert_eq!(h.app.thumbs.key(), None);
        press_handle(h, rb);
        assert_eq!(h.app.thumbs.key(), Some(Dragged::Pane(b.pane)), "on press");
    };
    press(&mut h);
    assert!(snapshot.borrow().damage.full, "the pane's damage stays");
    release(&mut h);
    assert_eq!(h.app.thumbs.key(), None, "released without a drag");
    press(&mut h);
    h.app.focus_changed(WIN, false);
    assert_eq!(h.app.thumbs.key(), None, "focus lost");
    h.app.focus_changed(WIN, true);
    release(&mut h);
    // 拖着的时候用键盘换了焦点 pane：手势结束（end_mouse_gesture）。
    press(&mut h);
    h.app
        .perform(WIN, Action::FocusPane(crate::pane_tree::Direction::Up));
    assert_eq!(h.app.thumbs.key(), None, "the focus moved");
    release(&mut h);
    h.app
        .perform(WIN, Action::FocusPane(crate::pane_tree::Direction::Down));
    drain(&mut h.app, |_| {});

    press(&mut h);
    thumbnail_idle(&mut h.app);
    h.app.pointer_moved(WIN, px(x, -TEAR - 1.0));
    let (begins, _) = drag_thumbs(&mut h.app);
    let [Some(thumb)] = &begins[..] else {
        panic!("one drag with a thumbnail: {begins:?}");
    };
    let size = crate::thumbnail::pixel_size((rb.w, rb.h), 2.0).0;
    assert_eq!((thumb.width, thumb.height), size);
    assert!(ink_at_the_top(&h.app, thumb, 32) > 20, "the first row");
    // 系统拖动中再同步一次（失焦）：已经发过了，不重画。
    h.app.focus_changed(WIN, false);
    h.app.focus_changed(WIN, true);
    assert!(!h.app.thumbs.busy(), "not drawn again");
    thumbnail_idle(&mut h.app);
    assert_eq!(drag_thumbs(&mut h.app).1, [], "no DRAG_IMAGE after all");
    h.app.drag_end(WIN);
    release(&mut h);

    let go = hold_thumbnail(&mut h.app);
    press(&mut h);
    h.app.pointer_moved(WIN, px(x, -TEAR - 1.0));
    assert_eq!(drag_thumbs(&mut h.app), (vec![None], vec![]));
    go.send(()).unwrap();
    thumbnail_idle(&mut h.app);
    assert_eq!(
        drag_thumbs(&mut h.app).1,
        [(WIN, DropKind::Pane, b.pane.get(), size)]
    );
    h.app.drag_end(WIN);
}
