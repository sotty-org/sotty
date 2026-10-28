//! 被手机控制时桌面上的样子（方案 A）：终端照常画，网格区或 pane 顶部一条控制条，手机改过尺寸的
//! 终端框出手机看到的范围，外圈描边。画在真实大小、有侧栏和 tab 的窗口里。设了
//! `KELP_CONTROL_PREVIEW`（一个目录）时把每种情况存成 PNG，给人对照设计稿看。

use super::*;
use crate::remote::Operation;
use crate::remote_chrome::{BAR_HEIGHT, bar, below_bar, button, contains};
use kelp_render::ui::{Rgba, TextLayout, TextStyle, UiFont, Weight};
use kelp_term::input::{InputReceipt, InputStatus};

/// 窗口的物理像素和 scale：1000×640 pt 的窗口。
const SIZE: (u32, u32) = (2000, 1280);
const SCALE: f64 = 2.0;
const DEVICE: &str = "Henry's iPhone";
const PHONE: GridSize = GridSize {
    cols: 45,
    rows: 14,
    ..GRID
};

fn written(receipt: &InputReceipt) {
    let until = Instant::now() + Duration::from_secs(10);
    while matches!(receipt.status(), InputStatus::Accepted { .. }) {
        assert!(Instant::now() < until, "the resize never reached the PTY");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        matches!(receipt.status(), InputStatus::Written { .. }),
        "{:?}",
        receipt.status()
    );
}

/// 真的 kelp-vt 内核和 PTY（远程要 `read_view`，假内核不支持），子进程把输入原样回显。
fn real_pane(app: &mut Session, id: PaneId) -> Pane {
    let gate = WakeupGate::default();
    let listener = ProxyListener {
        pane: id,
        main_tx: app.main_tx.clone(),
        gate: gate.clone(),
    };
    let config = crate::setup::term_config(
        GRID,
        Default::default(),
        kelp_render::theme::Theme::dark().palette(),
        "test",
    );
    Pane::spawn(
        Box::new(kelp_vt::Terminal::new(config)),
        GRID,
        SpawnOptions {
            shell: Some((
                "/bin/sh".into(),
                vec!["-c".into(), "stty raw -echo; exec cat".into()],
            )),
            ptys: app.ptys.clone(),
            ..Default::default()
        },
        gate,
        listener,
    )
    .unwrap()
}

fn open_real_tab(app: &mut Session, title: &str) -> (TabId, PaneId) {
    let tab = app.tab_ids.alloc();
    app.windows.get_mut(WIN).unwrap().tabs.open(tab);
    let id = app.panes.alloc();
    let pane = real_pane(app, id);
    app.panes.add_tab(tab, id, pane);
    app.main_message(MainMsg::CoreEvents(
        id,
        vec![TermEvent::Title(title.into())],
    ));
    (tab, id)
}

fn split_real(app: &mut Session, tab: TabId) -> PaneId {
    let id = app.panes.alloc();
    let pane = real_pane(app, id);
    let params = layout_params(app.windows.view(WIN).unwrap());
    let previous = app.panes.focused_id(tab);
    assert!(app.panes.split(tab, SplitDir::Right, id, &params));
    app.panes.insert(id, pane);
    app.pane_focus_changed(tab, previous);
    app.panes_relaid(WIN);
    id
}

/// 一段像样的终端内容，直接交给内核（不经过 PTY，同步）。先清屏。
fn fill(app: &Session, id: PaneId) {
    let text = concat!(
        "\x1b[H\x1b[2J",
        "\x1b[2m~/Documents/myproject/hjdm-labs/kelp\x1b[0m\r\n",
        "\x1b[32mhenry\x1b[0m \x1b[34mkelp\x1b[0m % cargo test -p kelp-remote\r\n",
        "   Compiling kelp-remote v0.1.0\r\n",
        "    Finished test [unoptimized] target(s)\r\n",
        "     Running unittests src/lib.rs\r\n",
        "\r\n",
        "running 39 tests\r\n",
        "test pairing::qr_round_trip ... ok\r\n",
        "test session::lease_renews ... ok\r\n",
        "\x1b[32mtest result: ok. 39 passed\x1b[0m\r\n",
        "\r\n",
        "\x1b[32mhenry\x1b[0m \x1b[34mkelp\x1b[0m % ",
    );
    app.panes
        .get(id)
        .unwrap()
        .core()
        .lock()
        .advance(text.as_bytes(), Instant::now());
}

/// 换成同样大小、共用 GPU 的离屏渲染器，不加 chrome 层：tab 栏、侧栏也画在网格层上，一次读回
/// 就是整个窗口。
fn offscreen_window(h: &mut Offscreen, light: bool) {
    let w = h.app.windows.view_mut(WIN).unwrap();
    let off = kelp_render::Renderer::new_offscreen(
        w.gpu_ctx.clone(),
        SIZE,
        SCALE,
        crate::setup::render_config(&h.app.config),
        Arc::new(|| {}),
    )
    .unwrap();
    w.renderer = off;
    w.chrome_drawn = None;
    w.tab_bar = None;
    w.remote_drawn = None;
    let theme = if light {
        kelp_render::theme::Theme::light()
    } else {
        kelp_render::theme::Theme::dark()
    };
    h.app.apply_theme(theme);
}

/// 有侧栏、四个 tab 的窗口；第一个 tab 是活动的，`split` 时它分成左右两个 pane。光标不闪。
fn window(light: bool, split: bool) -> (Offscreen, TabId, Vec<PaneId>) {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, SIZE, SCALE);
    h.app.set_titlebar(WIN, TitlebarMetrics::default());
    let (tab, first) = open_real_tab(&mut h.app, "Claude Code");
    for title in ["cargo test", "zsh", "ssh build-box"] {
        open_real_tab(&mut h.app, title);
    }
    ws_mut(&mut h.app).tabs.select(tab);
    let mut panes = vec![first];
    if split {
        panes.push(split_real(&mut h.app, tab));
        // 焦点留在左边（要被控制的）pane 上，tab 的标题也是它的。
        h.app.with_active_tree(WIN, |tree, _| tree.focus_cycle(-1));
    }
    ws_mut(&mut h.app).blink = crate::blink::Blink::new(false, Instant::now());
    offscreen_window(&mut h, light);
    // 测试直接加的 tab 没经过开 tab 的路径：按现在的网格区排一次。
    h.app.panes_relaid(WIN);
    settle(&mut h);
    (h, tab, panes)
}

/// 让布局、网格尺寸都定下来再画。字形还在后台光栅化时渲染器会要重试的帧，画到不再要为止。
fn settle(h: &mut Offscreen) {
    for _ in 0..3 {
        h.app.tick(Instant::now());
        h.app.render(WIN);
    }
    for _ in 0..50 {
        let mut v = Vec::new();
        h.app.take_frames_wanted(&mut v);
        if v.is_empty() && h.app.windows.view(WIN).unwrap().retry.at().is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
        h.app.render(WIN);
    }
    panic!("the window kept asking for frames");
}

fn rect_of(h: &Offscreen, id: PaneId) -> Rect {
    let w = h.app.windows.view(WIN).unwrap();
    let mut layout = crate::pane_tree::Layout::default();
    let tab = h.app.panes.tab_of(id).unwrap();
    h.app
        .panes
        .tree(tab)
        .unwrap()
        .layout(&layout_params(w), &mut layout);
    layout.rect_of(id).unwrap()
}

fn grid_area(h: &Offscreen) -> Rect {
    h.app.windows.view(WIN).unwrap().chrome.grid
}

/// 逻辑 pt 换成 `remote_under` 要的物理像素。
fn px(at: (f32, f32)) -> (f64, f64) {
    (f64::from(at.0) * SCALE, f64::from(at.1) * SCALE)
}

fn center(r: Rect) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

/// 把整个 Kelp 交给手机控制，手机打开 `id`、改成 `size`。返回连接。
fn control_instance(
    h: &mut Offscreen,
    id: PaneId,
    size: Option<GridSize>,
) -> crate::remote::Connection {
    let now = Instant::now();
    let c = h.app.remote_open(DEVICE).unwrap();
    let lease = h.app.remote_acquire_instance(c, now).unwrap();
    h.app.remote_watch(c, id).unwrap();
    if let Some(size) = size {
        written(
            &h.app
                .remote_operate_instance(c, id, lease, 1, Operation::Resize(size), now)
                .unwrap(),
        );
    }
    settle(h);
    c
}

/// 只把 `id` 交给手机控制，尺寸是 `size`。
fn control_pane(h: &mut Offscreen, id: PaneId, size: GridSize) -> crate::remote::Connection {
    let c = h.app.remote_open(DEVICE).unwrap();
    let v = h.app.remote_watch(c, id).unwrap();
    let (_, r) = h.app.remote_acquire(c, v, size, Instant::now()).unwrap();
    written(&r);
    settle(h);
    c
}

/// 画一帧，读回整个窗口（RGBA8）。
fn pixels(h: &mut Offscreen) -> (u32, u32, Vec<u8>) {
    let w = h.app.windows.view_mut(WIN).unwrap();
    w.chrome_drawn = None;
    h.app.redraw(WIN);
    h.app.render(WIN);
    h.app
        .windows
        .view(WIN)
        .unwrap()
        .renderer
        .read_offscreen()
        .unwrap()
}

/// `r` 里有多少种颜色（物理像素，步长 2）：画了字的地方不止一种。
fn colors_in(img: &(u32, u32, Vec<u8>), r: Rect) -> usize {
    let mut seen = HashSet::new();
    let (x0, y0) = ((r.x as f64 * SCALE) as u32, (r.y as f64 * SCALE) as u32);
    let (x1, y1) = (
        ((r.x + r.w) as f64 * SCALE) as u32,
        ((r.y + r.h) as f64 * SCALE) as u32,
    );
    for y in (y0..y1.min(img.1)).step_by(2) {
        for x in (x0..x1.min(img.0)).step_by(2) {
            let i = ((y * img.0 + x) * 4) as usize;
            seen.insert([img.2[i], img.2[i + 1], img.2[i + 2]]);
        }
    }
    seen.len()
}

fn save(name: &str, img: &(u32, u32, Vec<u8>)) {
    let Some(dir) = std::env::var_os("KELP_CONTROL_PREVIEW").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.png"));
    let file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    let mut enc = png::Encoder::new(file, img.0, img.1);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .unwrap()
        .write_image_data(&img.2)
        .unwrap();
    eprintln!("preview: {}", path.display());
}

fn theme_name(light: bool) -> &'static str {
    if light { "light" } else { "dark" }
}

/// 终端第一行在控制条下面：控制条那一条里没有终端的字，第一行的字在控制条下面画出来。
fn assert_bar_above_text(img: &(u32, u32, Vec<u8>), top: Rect, text: Rect, what: &str) {
    // 控制条中间（图标和标题之间的空白）是淡强调色的底，不是终端背景。
    let w = text.w.min(top.w);
    assert!(
        colors_in(
            img,
            Rect::new(top.x + 200.0, top.y + 2.0, (w - 400.0).max(10.0), 4.0)
        ) <= 2,
        "{what}: the bar's middle should be plain"
    );
    assert!(
        colors_in(img, Rect::new(text.x, text.y, text.w.min(300.0), 40.0)) > 2,
        "{what}: no terminal text below the bar"
    );
}

fn scenario(
    name: &'static str,
    light: bool,
    run: impl FnOnce(&mut Offscreen, TabId, &[PaneId]) + Send + 'static,
) {
    crate::test_util::with_deadline(name, crate::test_util::GPU_DEADLINE, move || {
        let split = name.starts_with("pane");
        let (mut h, tab, panes) = window(light, split);
        run(&mut h, tab, &panes);
    });
}

/// 整个 Kelp 被控制，手机比 pane 小：控制条在网格区顶部，pane 排在它下面；终端靠左上画手机的
/// 45×14，框起来，框外调暗。
#[test]
#[cfg(target_os = "macos")]
fn instance_control_with_a_smaller_phone() {
    for light in [false, true] {
        scenario("instance-smaller", light, move |h, _, panes| {
            let id = panes[0];
            control_instance(h, id, Some(PHONE));
            fill(&h.app, id);
            let img = pixels(h);
            save(&format!("instance-smaller-{}", theme_name(light)), &img);
            let area = grid_area(h);
            let top = bar(area);
            let pane = rect_of(h, id);
            assert_eq!(pane.y, top.y + BAR_HEIGHT, "panes sit below the bar");
            assert_eq!(h.app.panes.get(id).unwrap().size(), PHONE);
            assert_bar_above_text(&img, top, pane, "instance smaller");
            let w = h.app.windows.view(WIN).unwrap();
            let scene = w.remote_drawn.as_ref().unwrap();
            assert_eq!(scene.frames.len(), 1);
            assert_eq!(scene.frames[0].2, format!("{DEVICE} · 45×14"));
            assert!(scene.frames[0].1.w < pane.w && scene.frames[0].1.h < pane.h);
            // 只有网格区顶部那一条，被控制的 pane 自己不再画控制条。
            assert_eq!(scene.bars.len(), 1);
            assert_eq!(scene.bars[0].0, top);
            assert_eq!(scene.ring, Some(area));
        });
    }
}

/// 手机的尺寸和 pane 一样：框围着整个网格，没有调暗的地方也照样标出尺寸。
#[test]
#[cfg(target_os = "macos")]
fn instance_control_with_a_phone_as_large_as_the_pane() {
    for light in [false, true] {
        scenario("instance-equal", light, move |h, _, panes| {
            let id = panes[0];
            control_instance(h, id, None);
            let pane = rect_of(h, id);
            let size = h
                .app
                .windows
                .view(WIN)
                .unwrap()
                .renderer
                .grid_size_for(pane);
            let c = h.app.remote.instance.as_ref().unwrap().connection;
            let lease = h.app.remote.instance.as_ref().unwrap().lease;
            written(
                &h.app
                    .remote_operate_instance(
                        c,
                        id,
                        lease,
                        1,
                        Operation::Resize(size),
                        Instant::now(),
                    )
                    .unwrap(),
            );
            settle(h);
            fill(&h.app, id);
            let img = pixels(h);
            save(&format!("instance-equal-{}", theme_name(light)), &img);
            assert_eq!(h.app.panes.get(id).unwrap().size(), size.clamped());
            assert_bar_above_text(&img, bar(grid_area(h)), pane, "instance equal");
            let w = h.app.windows.view(WIN).unwrap();
            let frame = &w.remote_drawn.as_ref().unwrap().frames[0];
            assert_eq!(frame.2, format!("{DEVICE} · {}×{}", size.cols, size.rows));
        });
    }
}

/// 只控制一个 pane，手机比它小：控制条在那个 pane 顶部，旁边本地的 pane 不受影响。
#[test]
#[cfg(target_os = "macos")]
fn pane_control_with_a_smaller_phone() {
    for light in [false, true] {
        scenario("pane-smaller", light, move |h, _, panes| {
            let (id, other) = (panes[0], panes[1]);
            fill(&h.app, other);
            control_pane(h, id, PHONE);
            fill(&h.app, id);
            let img = pixels(h);
            save(&format!("pane-smaller-{}", theme_name(light)), &img);
            let rect = rect_of(h, id);
            assert_bar_above_text(&img, bar(rect), below_bar(rect), "pane smaller");
            // 终端的第一行在 pane 的控制条下面。
            let frame = h
                .app
                .windows
                .view(WIN)
                .unwrap()
                .remote_drawn
                .as_ref()
                .unwrap()
                .frames[0]
                .clone();
            assert!(frame.1.y >= rect.y + BAR_HEIGHT, "{frame:?}");
            let w = h.app.windows.view(WIN).unwrap();
            let scene = w.remote_drawn.as_ref().unwrap();
            assert_eq!(scene.bars.len(), 1);
            assert_eq!(scene.bars[0].0, bar(rect));
            assert_eq!(
                scene.bars[0].1.title,
                format!("{DEVICE} is controlling this terminal")
            );
            // 本地的 pane 照常：没有控制条，第一行就在 pane 顶上。
            let local = rect_of(h, other);
            assert!(colors_in(&img, Rect::new(local.x, local.y, 300.0, 30.0)) > 2);
            assert!(h.app.panes.get(other).unwrap().control.local);
        });
    }
}

/// 只控制一个 pane，手机和 pane 去掉控制条以后的区域一样大。
#[test]
#[cfg(target_os = "macos")]
fn pane_control_with_a_phone_as_large_as_the_pane() {
    for light in [false, true] {
        scenario("pane-equal", light, move |h, _, panes| {
            let (id, other) = (panes[0], panes[1]);
            fill(&h.app, other);
            let rect = rect_of(h, id);
            let size = h
                .app
                .windows
                .view(WIN)
                .unwrap()
                .renderer
                .grid_size_for(below_bar(rect));
            control_pane(h, id, size);
            fill(&h.app, id);
            let img = pixels(h);
            save(&format!("pane-equal-{}", theme_name(light)), &img);
            assert_bar_above_text(&img, bar(rect), below_bar(rect), "pane equal");
            // 终端的第一行在 pane 的控制条下面。
            let frame = h
                .app
                .windows
                .view(WIN)
                .unwrap()
                .remote_drawn
                .as_ref()
                .unwrap()
                .frames[0]
                .clone();
            assert!(frame.1.y >= rect.y + BAR_HEIGHT, "{frame:?}");
            assert_eq!(h.app.panes.get(id).unwrap().size(), size.clamped());
        });
    }
}

/// 手机断开：标题换成断开，按钮不变，终端仍是手机的尺寸。
#[test]
#[cfg(target_os = "macos")]
fn instance_control_after_the_phone_disconnects() {
    for light in [false, true] {
        scenario("instance-disconnected", light, move |h, _, panes| {
            let id = panes[0];
            let c = control_instance(h, id, Some(PHONE));
            h.app.remote_disconnect(c).unwrap();
            settle(h);
            fill(&h.app, id);
            let img = pixels(h);
            save(
                &format!("instance-disconnected-{}", theme_name(light)),
                &img,
            );
            let w = h.app.windows.view(WIN).unwrap();
            let scene = w.remote_drawn.as_ref().unwrap();
            assert_eq!(scene.bars[0].1.title, format!("{DEVICE} disconnected"));
            assert_eq!(scene.frames[0].2, format!("{DEVICE} · 45×14"));
        });
    }
}

/// 实例租约放掉了、谁也没在控制：控制条写明，终端仍不能输入，收回按钮照旧。
#[test]
#[cfg(target_os = "macos")]
fn no_device_is_controlling_kelp() {
    for light in [false, true] {
        scenario("instance-unowned", light, move |h, _, panes| {
            let id = panes[0];
            let c = control_instance(h, id, Some(PHONE));
            let lease = h.app.remote.instance.as_ref().unwrap().lease;
            h.app
                .remote_release_instance(c, lease, Instant::now())
                .unwrap();
            settle(h);
            fill(&h.app, id);
            let img = pixels(h);
            save(&format!("instance-unowned-{}", theme_name(light)), &img);
            let w = h.app.windows.view(WIN).unwrap();
            let scene = w.remote_drawn.as_ref().unwrap();
            assert_eq!(scene.bars[0].1.title, "No device is controlling Kelp");
            // 框还在（终端仍是手机的尺寸），但谁也没在控制，不写设备名。
            assert_eq!(scene.frames[0].2, "45×14");
            assert!(w.control_bar);
            assert!(!h.app.panes.get(id).unwrap().commit_text("x"));
        });
    }
}

/// 第一台设备的租约过期、第二台接管：框上的设备名跟着换成第二台，终端仍是第一台改的尺寸。
#[test]
#[cfg(target_os = "macos")]
fn the_frame_names_the_device_in_control() {
    scenario("instance-second-device", false, move |h, _, panes| {
        let id = panes[0];
        control_instance(h, id, Some(PHONE));
        let deadline = h.app.remote.instance.as_ref().unwrap().deadline;
        let label = |h: &mut Offscreen| {
            settle(h);
            let w = h.app.windows.view(WIN).unwrap();
            let scene = w.remote_drawn.as_ref().unwrap();
            (scene.bars[0].1.title.clone(), scene.frames[0].2.clone())
        };
        h.app.remote_tick(deadline);
        assert!(h.app.remote.instance_unowned);
        assert_eq!(
            label(h),
            (
                "No device is controlling Kelp".to_owned(),
                "45×14".to_owned()
            )
        );
        let ipad = h.app.remote_open("Henry's iPad").unwrap();
        h.app.remote_acquire_instance(ipad, deadline).unwrap();
        assert_eq!(
            label(h),
            (
                "Henry's iPad is controlling Kelp".to_owned(),
                "Henry's iPad · 45×14".to_owned()
            )
        );
        assert_eq!(h.app.panes.get(id).unwrap().size(), PHONE);
    });
}

/// 谁也没在控制时控制条上的 Take Back Control 一样能按：命中测试按整个 Kelp 算（按钮在网格区
/// 顶部那一条上），按下松开就收回。指针离开窗口时按钮的高亮跟着清掉。
#[test]
#[cfg(target_os = "macos")]
fn the_button_takes_back_when_no_device_controls() {
    scenario("instance-unowned-hit", false, move |h, _, panes| {
        let id = panes[0];
        let c = control_instance(h, id, Some(PHONE));
        let lease = h.app.remote.instance.as_ref().unwrap().lease;
        h.app
            .remote_release_instance(c, lease, Instant::now())
            .unwrap();
        settle(h);
        assert!(h.app.remote.instance_unowned);
        let b = button(bar(grid_area(h)));
        assert_eq!(
            h.app.remote_under(WIN, px(center(b))).map(|(_, b)| b),
            Some(true)
        );
        h.app.hover(WIN, px(center(b)));
        assert!(ws(&h.app).remote_hot.is_some(), "the button lit up");
        h.app.pointer_left(WIN);
        assert_eq!(ws(&h.app).remote_hot, None, "left the window");
        let left = Some(kelp_core::MouseButton::Left);
        ws_mut(&mut h.app).pointer = Some(px(center(b)));
        assert!(h.app.remote_mouse_button(WIN, left, true));
        assert!(h.app.remote_mouse_button(WIN, left, false));
        assert!(!h.app.remote.instance_unowned);
        assert!(h.app.panes.get(id).unwrap().control.local);
        settle(h);
        assert!(!h.app.windows.view(WIN).unwrap().control_bar);
    });
}

/// 收回以后控制条、框和描边都没了，pane 回到整个网格区，终端回到桌面的尺寸。
#[test]
#[cfg(target_os = "macos")]
fn taking_back_control_restores_the_full_grid() {
    scenario("instance-restored", false, move |h, _, panes| {
        let id = panes[0];
        control_instance(h, id, Some(PHONE));
        h.app.take_local_control(id).unwrap();
        settle(h);
        assert!(!h.app.windows.view(WIN).unwrap().control_bar);
        assert_eq!(rect_of(h, id).y, grid_area(h).y);
        let scene = h
            .app
            .windows
            .view(WIN)
            .unwrap()
            .remote_drawn
            .clone()
            .unwrap();
        assert!(scene.bars.is_empty() && scene.frames.is_empty() && scene.ring.is_none());
        let pane = rect_of(h, id);
        let size = h
            .app
            .windows
            .view(WIN)
            .unwrap()
            .renderer
            .grid_size_for(pane);
        assert_eq!(h.app.panes.get(id).unwrap().size(), size.clamped());
    });
}

/// 手机没打开的 pane 在整个 Kelp 被控制时仍然跟着布局：控制条让出的高度不会裁掉它的最后几行。
#[test]
#[cfg(target_os = "macos")]
fn unwatched_panes_follow_the_layout_below_the_bar() {
    scenario("instance-unwatched", false, move |h, _, panes| {
        let id = panes[0];
        let before = h.app.panes.get(id).unwrap().size();
        control_instance(h, id, None);
        let pane = rect_of(h, id);
        let fit = h
            .app
            .windows
            .view(WIN)
            .unwrap()
            .renderer
            .grid_size_for(pane);
        let now = h.app.panes.get(id).unwrap().size();
        assert_eq!(now, fit.clamped());
        assert!(
            now.rows < before.rows,
            "{now:?} should be shorter than {before:?}"
        );
        assert!(h.app.panes.get(id).unwrap().phone_frame().is_none());
        assert!(
            h.app
                .windows
                .view(WIN)
                .unwrap()
                .remote_drawn
                .as_ref()
                .unwrap()
                .frames
                .is_empty()
        );
    });
}

/// 命中测试只认控制条上的按钮；终端区（包括以前按钮所在的 pane 中间）吃掉鼠标、不收回。
#[test]
#[cfg(target_os = "macos")]
fn only_the_new_button_takes_back_control() {
    scenario("instance-hit", false, move |h, _, panes| {
        let id = panes[0];
        control_instance(h, id, Some(PHONE));
        let area = grid_area(h);
        let b = button(bar(area));
        assert_eq!(
            h.app.remote_under(WIN, px(center(b))).map(|(_, b)| b),
            Some(true)
        );
        // 以前的按钮在网格区正中偏下；现在那里是终端区，不是按钮。
        let old = crate::remote_chrome::contains(area, center(area));
        assert!(old);
        assert_eq!(
            h.app.remote_under(WIN, px(center(area))).map(|(_, b)| b),
            Some(false)
        );
        // 控制条上按钮以外的地方也不是按钮。
        let title = (area.x + 80.0, area.y + BAR_HEIGHT / 2.0);
        assert_eq!(
            h.app.remote_under(WIN, px(title)).map(|(_, b)| b),
            Some(false)
        );
        let left = Some(kelp_core::MouseButton::Left);
        for spot in [center(area), title] {
            ws_mut(&mut h.app).pointer = Some(px(spot));
            assert!(h.app.remote_mouse_button(WIN, left, true));
            assert!(h.app.remote_mouse_button(WIN, left, false));
            assert!(
                h.app.remote.instance.is_some(),
                "a click away from the button took back"
            );
        }
        ws_mut(&mut h.app).pointer = Some(px(center(b)));
        assert!(h.app.remote_mouse_button(WIN, left, true));
        assert!(h.app.remote_mouse_button(WIN, left, false));
        assert!(h.app.remote.instance.is_none());
        assert!(h.app.panes.get(id).unwrap().control.local);
    });
}

/// 按 pane 控制时按钮在那个 pane 的控制条上；别的 pane 不归它管。
#[test]
#[cfg(target_os = "macos")]
fn the_pane_button_is_on_the_pane_bar() {
    scenario("pane-hit", false, move |h, _, panes| {
        let (id, other) = (panes[0], panes[1]);
        control_pane(h, id, PHONE);
        let rect = rect_of(h, id);
        let b = button(bar(rect));
        assert_eq!(h.app.remote_under(WIN, px(center(b))), Some((id, true)));
        assert_eq!(
            h.app.remote_under(WIN, px(center(below_bar(rect)))),
            Some((id, false))
        );
        assert_eq!(h.app.remote_under(WIN, px(center(rect_of(h, other)))), None);
        // 按钮的高亮跟着指针，变了才要帧。
        h.app.hover(WIN, px(center(b)));
        assert_eq!(ws(&h.app).remote_hot, Some(id));
        let mut v = Vec::new();
        h.app.take_frames_wanted(&mut v);
        assert!(!v.is_empty(), "the button lit up");
        h.app.render(WIN);
        h.app.take_frames_wanted(&mut Vec::new());
        h.app.hover(WIN, px((center(b).0 + 1.0, center(b).1)));
        let mut v = Vec::new();
        h.app.take_frames_wanted(&mut v);
        assert!(v.is_empty(), "moving on the same button");
        h.app.hover(WIN, px(center(below_bar(rect))));
        assert_eq!(ws(&h.app).remote_hot, None);
        // 收回控制后按钮不在了，高亮也要清掉，下次再被控制时不会带着旧高亮。
        h.app.hover(WIN, px(center(b)));
        assert_eq!(ws(&h.app).remote_hot, Some(id));
        h.app.take_local_control(id).unwrap();
        assert_eq!(ws(&h.app).remote_hot, None);
    });
}

/// 菜单的 Take Back Control 只在被控制时可用，执行了就收回。
#[test]
#[cfg(target_os = "macos")]
fn the_menu_command_is_available_only_while_controlled() {
    scenario("pane-menu", false, move |h, _, panes| {
        let available = |app: &Session| {
            commands::available(
                Action::TakeBackControl,
                &WindowCommands {
                    session: app,
                    win: Some(WIN),
                },
            )
        };
        assert!(!available(&h.app));
        let (id, other) = (panes[0], panes[1]);
        control_pane(h, id, PHONE);
        assert!(available(&h.app));
        // 焦点在本地的 pane 上也一样：同一个 tab 里有被控制的。
        assert!(h.app.panes.get(other).unwrap().control.local);
        h.app.perform(WIN, Action::TakeBackControl);
        assert!(h.app.panes.get(id).unwrap().control.local);
        assert!(!available(&h.app));
        let c = control_instance(h, id, None);
        assert!(available(&h.app));
        assert!(
            !commands::available(
                Action::TakeBackControl,
                &WindowCommands {
                    session: &h.app,
                    win: None,
                },
            ),
            "without a window"
        );
        h.app.perform(WIN, Action::TakeBackControl);
        assert!(h.app.remote.instance.is_none());
        assert!(!available(&h.app));
        let _ = c;
    });
}

/// 被控制的窗口闲着：状态没变时不重建控制条、不要帧；指针在终端区里挪动也不要帧。
#[test]
#[cfg(target_os = "macos")]
fn an_idle_controlled_window_stays_asleep() {
    scenario("instance-idle", false, move |h, _, panes| {
        let id = panes[0];
        control_instance(h, id, Some(PHONE));
        // 测试的钟拨到以后：开窗口时的动画（tab 滑动之类）按这个钟早就结束了。
        h.app.clock = Some(Instant::now() + Duration::from_secs(10));
        settle(h);
        // 不变就不重建：再画一帧，控制条的列表还是那一版，也不再要帧。
        let before = h.app.windows.view_mut(WIN).unwrap().remote_ui.revision();
        // 要这一帧的是测试自己：先取走，画完再看有没有新要的。
        h.app.redraw(WIN);
        h.app.take_frames_wanted(&mut Vec::new());
        h.app.render(WIN);
        assert_eq!(
            h.app.windows.view_mut(WIN).unwrap().remote_ui.revision(),
            before
        );
        let mut v = Vec::new();
        h.app.take_frames_wanted(&mut v);
        assert!(v.is_empty(), "an idle controlled window asked for a frame");
        // 指针在终端区里挪动不要帧（不在按钮上，高亮没变）。
        let pane = rect_of(h, id);
        h.app.hover(WIN, px(center(pane)));
        h.app.hover(WIN, px((center(pane).0 + 5.0, center(pane).1)));
        let mut v = Vec::new();
        h.app.take_frames_wanted(&mut v);
        assert!(v.is_empty(), "hovering the terminal asked for a frame");
        // tick 的时间用真的钟：测试的钟在租约到期以后，到期会收回控制、要一帧。
        h.app.tick(Instant::now());
        let mut v = Vec::new();
        h.app.take_frames_wanted(&mut v);
        assert!(v.is_empty(), "a tick asked for a frame");
    });
}

/// 被控制时按键：不进终端，控制条闪一下；闪完不再要帧。
#[test]
#[cfg(target_os = "macos")]
fn a_blocked_key_flashes_the_bar_once() {
    scenario("instance-flash", false, move |h, _, panes| {
        let id = panes[0];
        control_instance(h, id, Some(PHONE));
        let t0 = Instant::now() + Duration::from_secs(10);
        h.app.clock = Some(t0);
        settle(h);
        let key = |c: char| KeyInput {
            physical: crate::input::PhysicalKeyId(9),
            event: kelp_core::KeyEvent {
                logical: kelp_core::Key::Char(c),
                unmodified: kelp_core::Key::Char(c),
                base_layout: None,
                location: kelp_core::KeyLocation::Standard,
                state: KeyState::Press,
                mods: kelp_core::Modifiers::empty(),
                text: Some(c.to_string()),
            },
            mods: kelp_core::Modifiers::empty(),
            modifier_only: false,
        };
        // 按住不放的重复和松开不闪。
        for state in [KeyState::Repeat, KeyState::Release] {
            let mut held = key('Z');
            held.event.state = state;
            h.app.handle_key(WIN, held);
            assert_eq!(ws(&h.app).control_flash, None, "{state:?} flashed the bar");
        }
        // 按键和输入法提交的字各自都会闪。
        h.app.handle_key(WIN, key('Z'));
        assert_eq!(ws(&h.app).control_flash, Some(t0), "a key flashes the bar");
        ws_mut(&mut h.app).control_flash = None;
        h.app.ime_commit(WIN, "Q");
        assert_eq!(
            ws(&h.app).control_flash,
            Some(t0),
            "committed text flashes the bar"
        );
        let mut v = Vec::new();
        h.app.take_frames_wanted(&mut v);
        assert_eq!(v, [WIN], "the flash starts");
        let mut flashed = Vec::new();
        for ms in [0, 100, 200, 300, 400] {
            h.app.clock = Some(t0 + Duration::from_millis(ms));
            h.app.render(WIN);
            flashed.push(
                h.app
                    .windows
                    .view(WIN)
                    .unwrap()
                    .remote_drawn
                    .as_ref()
                    .unwrap()
                    .flash,
            );
            let mut v = Vec::new();
            h.app.take_frames_wanted(&mut v);
            assert_eq!(v, [WIN], "the flash is still running at {ms} ms");
        }
        assert!(flashed.windows(2).all(|p| p[0] > p[1]), "{flashed:?}");
        h.app.clock = Some(t0 + crate::remote_chrome::FLASH);
        h.app.render(WIN);
        assert_eq!(
            h.app
                .windows
                .view(WIN)
                .unwrap()
                .remote_drawn
                .as_ref()
                .unwrap()
                .flash,
            0
        );
        assert_eq!(ws(&h.app).control_flash, None);
        let mut v = Vec::new();
        h.app.take_frames_wanted(&mut v);
        assert!(v.is_empty(), "the flash ended but frames keep coming");
        // tick 的时间用真的钟：测试的钟在租约到期以后，到期会收回控制、要一帧。
        h.app.tick(Instant::now());
        let mut v = Vec::new();
        h.app.take_frames_wanted(&mut v);
        assert!(v.is_empty(), "a tick after the flash asked for a frame");
        // 按键没有进终端：内核里没有回显出来的字。
        std::thread::sleep(Duration::from_millis(100));
        let mut out = kelp_core::RenderSnapshot::default();
        h.app.panes.get(id).unwrap().core().lock().read_view(
            kelp_core::ViewRequest {
                start: kelp_core::ViewStart::Live,
                rows: PHONE.rows,
            },
            &mut out,
        );
        let text: String = out
            .rows
            .iter()
            .flat_map(|r| r.cells.iter().map(|c| c.ch))
            .collect();
        assert!(!text.contains('Z') && !text.contains('Q'), "{text:?}");
    });
}

/// VoiceOver：收回按钮是新的矩形，说明读控制条上的标题和说明；网格那一块不含控制条。
#[test]
#[cfg(target_os = "macos")]
fn voiceover_reads_the_bar() {
    scenario("instance-a11y", false, |h, _, panes| {
        let id = panes[0];
        control_instance(h, id, Some(PHONE));
        let chrome = h.app.a11y_chrome(WIN).unwrap();
        let area = grid_area(h);
        let item = chrome
            .items
            .iter()
            .find(|i| matches!(i, A11yItem::TakeControl { .. }))
            .unwrap();
        assert_eq!(item.rect(), button(bar(area)));
        assert_eq!(item.label(), Some("Take Back Control"));
        assert_eq!(
            item.help(),
            Some("Henry's iPhone is controlling Kelp. Typing on this Mac is paused.")
        );
        assert_eq!(chrome.grid, below_bar(area));
        assert!(
            h.app
                .a11y_perform(WIN, item.kind(), item.id(), A11yAction::Press)
        );
        assert!(h.app.remote.instance.is_none());
    });
}

/// 按钮的标题在固定宽度里放得下（命中测试不排版文字）。
#[test]
#[cfg(target_os = "macos")]
fn the_button_title_fits() {
    let (h, _, _) = window(false, false);
    let w = h.app.windows.view(WIN).unwrap();
    let style = TextStyle {
        font: UiFont::System,
        size_pt: 11.5,
        weight: Weight::Semibold,
        color: Rgba::rgb(0, 0, 0),
    };
    let m = w.renderer.text_measurer().measure(
        crate::remote_chrome::TAKE_BACK,
        &style,
        TextLayout::default(),
    );
    assert!(
        m.width + 16.0 <= button(bar(grid_area(&h))).w,
        "{} does not fit",
        m.width
    );
    assert!(contains(
        button(bar(grid_area(&h))),
        center(button(bar(grid_area(&h))))
    ));
}
