use super::*;

#[test]
fn grid_sits_below_the_tab_bar() {
    // macOS 27 的透明标题栏：tab 栏 32 pt，红绿灯在 x 9..69（sotty-shell.md §2.2）。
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
        corner_items: chrome::CornerItems::NONE,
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
            [Call::Select(sotty_core::SelectOp::Arm {
                kind: sotty_core::SelectionKind::Char,
                ..
            })]
        ),
        "{calls:?}"
    );
}

/// 指针停着不动、布局变了（关掉分隔线另一边的 pane、再分屏）：下一帧画之前按指针现在的
/// 位置重算光标，不用等指针再动。sotty-ffi 会丢掉位置没变的移动（`move_pointer`），Swift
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

/// 分隔线的双击要两下都按在这条线上：拖完马上再点一下不算；前端给的连击次数跨目标累加，
/// 先点 pane 再点线（clickCount 2）也不算；中间点了 tab 栏也不算。
#[test]
#[cfg(target_os = "macos")]
fn only_two_presses_on_the_divider_make_a_double_click() {
    use sotty_core::MouseButton::Left;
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
            .mouse_button(WIN, Some(sotty_core::MouseButton::Right), pressed, None);
    }
    let d = divider(&h.app);
    click(&mut h.app, d, None);
    assert!(!even(&h.app), "a right click on the divider in between");
}

/// 双击 tab 的第二下按住不放再移动：是在改名，不开始拖动排序，tab 的顺序不变。
/// `lost_up`：第一下的松开没送到，第一下按下时记的拖动不能留到改名以后。
#[cfg(target_os = "macos")]
fn hold_the_second_press_of_a_double_click(placement: TabPlacement, lost_up: bool) {
    let mut app = session(&clipboard(), Arc::new(NoWake));
    app.config.window.tab_position = placement;
    let mut h = offscreen(app);
    let tabs: Vec<TabId> = (0..3)
        .map(|_| open_fake_tab(&mut h.app, "exec sleep 30", None).tab)
        .collect();
    h.app.render(WIN);
    let l = {
        let w = h.app.windows.view(WIN).unwrap();
        ws(&h.app).tab_layout(w)
    };
    assert_eq!(l.vertical, placement != TabPlacement::Top);
    let (x, y) = center(l.tabs[0].tab);
    let left = Some(sotty_core::MouseButton::Left);
    h.app.pointer_moved(WIN, px(x, y));
    h.app.mouse_button(WIN, left, true, None);
    if !lost_up {
        h.app.mouse_button(WIN, left, false, None);
    }
    h.app.mouse_button(WIN, left, true, None);
    assert_eq!(ws(&h.app).renaming_tab(), Some(tabs[0]));
    // 先挪过拖动的阈值，再挪到第 2 个 tab 的中间：真在拖的话第 0 个会排到后面去。
    h.app.pointer_moved(
        WIN,
        px(
            x + crate::tabdrag::THRESHOLD + 1.0,
            y + crate::tabdrag::THRESHOLD + 1.0,
        ),
    );
    let (x2, y2) = center(l.tabs[2].tab);
    h.app.pointer_moved(WIN, px(x2, y2));
    let what = format!("{placement:?}, lost up {lost_up}");
    assert_eq!(ws(&h.app).renaming_tab(), Some(tabs[0]), "{what}");
    assert!(ws(&h.app).current_tab_drag().is_none(), "{what}");
    h.app.mouse_button(WIN, left, false, None);
    assert_eq!(ws(&h.app).tabs.iter().collect::<Vec<_>>(), tabs, "{what}");
    assert_eq!(ws(&h.app).renaming_tab(), Some(tabs[0]), "{what}");
}

#[test]
#[cfg(target_os = "macos")]
fn holding_a_double_click_on_a_top_tab_renames_without_dragging() {
    hold_the_second_press_of_a_double_click(TabPlacement::Top, false);
}

#[test]
#[cfg(target_os = "macos")]
fn holding_a_double_click_on_a_sidebar_tab_renames_without_dragging() {
    hold_the_second_press_of_a_double_click(TabPlacement::Left, false);
}

/// 第一下的 mouseUp 没送到（不是失焦、弹菜单这些会清掉按下的情况）。
#[test]
#[cfg(target_os = "macos")]
fn a_double_click_with_a_lost_first_release_does_not_drag() {
    hold_the_second_press_of_a_double_click(TabPlacement::Top, true);
}
