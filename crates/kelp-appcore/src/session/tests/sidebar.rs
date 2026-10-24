use super::*;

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
