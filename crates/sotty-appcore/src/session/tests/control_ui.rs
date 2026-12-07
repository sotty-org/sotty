//! 被手机控制时桌面上的样子：终端区盖一块不透明的遮罩，写明谁在控制、手机在哪个终端，放一个
//! Take Back Control 按钮；下面的终端不画。画在真实大小、有侧栏和 tab 的窗口里。设了
//! `SOTTY_CONTROL_PREVIEW`（一个目录）时把每种情况存成 PNG，给人对照看。

use super::*;
use crate::remote::Operation;
use crate::remote_chrome::{Mask, Notice, button, contains, place};
use sotty_render::ui::{Rgba, TextLayout, TextStyle, UiFont, Weight};
use sotty_term::input::{InputReceipt, InputStatus};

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

/// 真的 sotty-vt 内核和 PTY（远程要 `read_view`，假内核不支持），子进程把输入原样回显。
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
        sotty_render::theme::Theme::dark().palette(),
        "test",
    );
    Pane::spawn(
        Box::new(sotty_vt::Terminal::new(config)),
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

fn set_title(app: &mut Session, id: PaneId, title: &str) {
    app.main_message(MainMsg::CoreEvents(
        id,
        vec![TermEvent::Title(title.into())],
    ));
}

fn open_real_tab(app: &mut Session, title: &str) -> (TabId, PaneId) {
    let tab = app.tab_ids.alloc();
    app.windows.get_mut(WIN).unwrap().tabs.open(tab);
    let id = app.panes.alloc();
    let pane = real_pane(app, id);
    app.panes.add_tab(tab, id, pane);
    set_title(app, id, title);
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
        "\x1b[2m~/Documents/myproject/hjdm-labs/sotty\x1b[0m\r\n",
        "\x1b[32mhenry\x1b[0m \x1b[34msotty\x1b[0m % cargo test -p sotty-remote\r\n",
        "   Compiling sotty-remote v0.1.0\r\n",
        "    Finished test [unoptimized] target(s)\r\n",
        "     Running unittests src/lib.rs\r\n",
        "\r\n",
        "running 39 tests\r\n",
        "test pairing::qr_round_trip ... ok\r\n",
        "test session::lease_renews ... ok\r\n",
        "\x1b[32mtest result: ok. 39 passed\x1b[0m\r\n",
        "\r\n",
        "\x1b[32mhenry\x1b[0m \x1b[34msotty\x1b[0m % ",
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
    let off = sotty_render::Renderer::new_offscreen(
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
        sotty_render::theme::Theme::light()
    } else {
        sotty_render::theme::Theme::dark()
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

fn frames(app: &mut Session) -> Vec<WindowId> {
    let mut v = Vec::new();
    app.take_frames_wanted(&mut v);
    v.sort_by_key(|w| w.0);
    v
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

/// 最近一帧画的遮罩。
fn scene(h: &Offscreen) -> crate::session::remote_chrome::RemoteScene {
    h.app
        .windows
        .view(WIN)
        .unwrap()
        .remote_drawn
        .clone()
        .unwrap()
}

/// 逻辑 pt 换成 `remote_under` 要的物理像素。
fn px(at: (f32, f32)) -> (f64, f64) {
    (f64::from(at.0) * SCALE, f64::from(at.1) * SCALE)
}

fn center(r: Rect) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

/// 手机连上并控制整个 Sotty。
struct Phone {
    connection: crate::remote::Connection,
    view: crate::remote::View,
    lease: crate::remote::Lease,
}

/// 把整个 Sotty 交给手机控制，手机打开 `id`、改成 `size`。
fn control_instance(h: &mut Offscreen, id: PaneId, size: Option<GridSize>) -> Phone {
    let now = Instant::now();
    let connection = h.app.remote_open(DEVICE).unwrap();
    let lease = h.app.remote_acquire_instance(connection, now).unwrap();
    let view = h.app.remote_watch(connection, id).unwrap();
    if let Some(size) = size {
        written(
            &h.app
                .remote_operate_instance(connection, id, lease, 1, Operation::Resize(size), now)
                .unwrap(),
        );
    }
    settle(h);
    Phone {
        connection,
        view,
        lease,
    }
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

/// 逻辑坐标 `at` 处的像素。
fn pixel(img: &(u32, u32, Vec<u8>), at: (f32, f32)) -> [u8; 3] {
    let (x, y) = ((at.0 as f64 * SCALE) as u32, (at.1 as f64 * SCALE) as u32);
    let i = ((y * img.0 + x) * 4) as usize;
    [img.2[i], img.2[i + 1], img.2[i + 2]]
}

fn save(name: &str, img: &(u32, u32, Vec<u8>)) {
    let Some(dir) = std::env::var_os("SOTTY_CONTROL_PREVIEW").map(PathBuf::from) else {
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

/// 遮罩盖住了 `area`：左上角终端第一行的位置只有遮罩的底色（终端没画），颜色是终端背景混一点
/// 强调色；中间画了字和按钮。
fn assert_masked(h: &Offscreen, img: &(u32, u32, Vec<u8>), area: Rect, what: &str) {
    let corner = Rect::new(
        area.x + 2.0,
        area.y + 2.0,
        280.0_f32.min(area.w / 3.0),
        40.0,
    );
    assert_eq!(
        colors_in(img, corner),
        1,
        "{what}: the terminal shows through"
    );
    let w = h.app.windows.view(WIN).unwrap();
    let bg = w.renderer.theme().terminal.bg;
    let want = crate::remote_chrome::fill(Rgba::rgb(bg.r, bg.g, bg.b), &w.renderer.theme().ui);
    let got = pixel(img, (corner.x + 10.0, corner.y + 10.0));
    for (g, w) in got.into_iter().zip([want.r, want.g, want.b]) {
        assert!(
            g.abs_diff(w) <= 3,
            "{what}: {got:?} is not the mask {want:?}"
        );
    }
    let mid = Rect::new(area.x + area.w / 2.0 - 80.0, area.y, 160.0, area.h);
    assert!(colors_in(img, mid) > 2, "{what}: nothing drawn on the mask");
}

/// 终端的第一行画出来了（左上角有字）。
fn assert_text(img: &(u32, u32, Vec<u8>), area: Rect, what: &str) {
    assert!(
        colors_in(img, Rect::new(area.x, area.y, area.w.min(300.0), 40.0)) > 2,
        "{what}: no terminal text"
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

/// 整个 Sotty 被控制：一块遮罩盖住整个网格区，写着设备、说明和手机在看的终端；终端不画，
/// 仍是手机的尺寸。
#[test]
#[cfg(target_os = "macos")]
fn instance_control_masks_the_terminal_area() {
    for light in [false, true] {
        scenario("instance", light, move |h, _, panes| {
            let id = panes[0];
            fill(&h.app, id);
            control_instance(h, id, Some(PHONE));
            let img = pixels(h);
            save(&format!("instance-{}", theme_name(light)), &img);
            let area = grid_area(h);
            assert_masked(h, &img, area, "instance");
            assert_eq!(h.app.panes.get(id).unwrap().size(), PHONE);
            let scene = scene(h);
            assert_eq!(scene.masks.len(), 1);
            let (rect, mask, hot) = &scene.masks[0];
            assert_eq!(*rect, area);
            assert!(!hot);
            assert_eq!(
                *mask,
                Mask::full(
                    Notice {
                        title: format!("{DEVICE} is controlling Sotty"),
                        detail: "Typing on this Mac is paused.",
                    },
                    Some("Claude Code".into())
                )
            );
            // pane 从网格区顶上开始：没有让出任何一条。
            assert_eq!(rect_of(h, id).y, area.y);
        });
    }
}

/// 手机断开：标题换成断开，手机不再看任何终端，"Working in" 那一行去掉。
#[test]
#[cfg(target_os = "macos")]
fn instance_control_after_the_phone_disconnects() {
    for light in [false, true] {
        scenario("instance-disconnected", light, move |h, _, panes| {
            let id = panes[0];
            fill(&h.app, id);
            let phone = control_instance(h, id, Some(PHONE));
            h.app.remote_disconnect(phone.connection).unwrap();
            settle(h);
            let img = pixels(h);
            save(
                &format!("instance-disconnected-{}", theme_name(light)),
                &img,
            );
            assert_masked(h, &img, grid_area(h), "disconnected");
            let (_, mask, _) = scene(h).masks[0].clone();
            assert_eq!(mask.notice.title, format!("{DEVICE} disconnected"));
            assert_eq!(
                mask.notice.detail,
                "Typing on this Mac stays paused until you take back control."
            );
            assert_eq!(mask.working, None);
            assert_eq!(h.app.panes.get(id).unwrap().size(), PHONE);
        });
    }
}

/// 实例租约放掉了、谁也没在控制：遮罩写明，终端仍不能输入，收回按钮照旧。
#[test]
#[cfg(target_os = "macos")]
fn no_device_is_controlling_sotty() {
    for light in [false, true] {
        scenario("instance-unowned", light, move |h, _, panes| {
            let id = panes[0];
            fill(&h.app, id);
            let phone = control_instance(h, id, Some(PHONE));
            h.app
                .remote_release_instance(phone.connection, phone.lease, Instant::now())
                .unwrap();
            settle(h);
            let img = pixels(h);
            save(&format!("instance-unowned-{}", theme_name(light)), &img);
            assert_masked(h, &img, grid_area(h), "unowned");
            let (_, mask, _) = scene(h).masks[0].clone();
            assert_eq!(mask.notice.title, "No device is controlling Sotty");
            assert_eq!(mask.working, None);
            assert!(!h.app.panes.get(id).unwrap().commit_text("x"));
        });
    }
}

/// 只控制一个 pane：紧凑的遮罩只盖那个 pane（标题和按钮），旁边本地的 pane 照常画。
#[test]
#[cfg(target_os = "macos")]
fn pane_control_masks_only_that_pane() {
    for light in [false, true] {
        scenario("pane", light, move |h, _, panes| {
            let (id, other) = (panes[0], panes[1]);
            fill(&h.app, other);
            fill(&h.app, id);
            control_pane(h, id, PHONE);
            let img = pixels(h);
            save(&format!("pane-{}", theme_name(light)), &img);
            let rect = rect_of(h, id);
            assert_masked(h, &img, rect, "pane");
            let scene = scene(h);
            assert_eq!(scene.masks.len(), 1);
            let (area, mask, _) = &scene.masks[0];
            assert_eq!(*area, rect);
            assert!(mask.compact && mask.working.is_none());
            assert_eq!(
                mask.notice.title,
                format!("{DEVICE} is controlling this terminal")
            );
            let p = place(rect, true, false);
            assert!(p.title.is_some() && p.detail.is_none() && p.badge.is_none());
            // 本地的 pane 照常：第一行就在 pane 顶上。
            assert_text(&img, rect_of(h, other), "local pane");
            assert!(h.app.panes.get(other).unwrap().control.local);
        });
    }
}

/// 手机在看的终端标题很长："Working in" 那一行在文字宽度里省略，不伸到遮罩两边。
#[test]
#[cfg(target_os = "macos")]
fn a_long_title_is_truncated() {
    scenario("instance-long-title", false, move |h, _, panes| {
        let id = panes[0];
        control_instance(h, id, Some(PHONE));
        let long = "cargo run --release --bin sotty-remote-bench -- --iterations 100000 \
                    --payload large --compare previous --report target/bench/remote.json";
        set_title(&mut h.app, id, long);
        settle(h);
        let img = pixels(h);
        save("instance-long-title-dark", &img);
        let area = grid_area(h);
        let (_, mask, _) = scene(h).masks[0].clone();
        assert_eq!(mask.working.as_deref(), Some(long));
        let y = place(area, false, true).working.unwrap();
        let cx = area.x + area.w / 2.0;
        // 文字最宽 520 pt，居中：两边各留出一段只有底色。
        let band = |x0: f32, x1: f32| Rect::new(x0, y - 12.0, x1 - x0, 16.0);
        assert!(colors_in(&img, band(cx - 200.0, cx + 200.0)) > 2, "no text");
        assert_eq!(colors_in(&img, band(area.x + 2.0, cx - 262.0)), 1);
        assert_eq!(colors_in(&img, band(cx + 262.0, area.x + area.w - 2.0)), 1);
    });
}

/// 手机换了终端、改了标题、关掉了它在看的终端：每个窗口的遮罩都跟着重画，不只是那个终端
/// 所在的窗口；不在看任何终端时没有 "Working in" 那一行。
#[test]
#[cfg(target_os = "macos")]
fn every_mask_follows_the_phone() {
    scenario("instance-follow", false, move |h, _, panes| {
        let id = panes[0];
        h.attach(WIN2, 0);
        let there = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
        let phone = control_instance(h, id, Some(PHONE));
        let working = |app: &Session| app.instance_mask().unwrap().working;
        assert_eq!(working(&h.app).as_deref(), Some("Claude Code"));
        frames(&mut h.app);
        // 手机换到 WIN2 的终端：先关旧的 view，再开新的。
        h.app.remote_unwatch(phone.connection, phone.view).unwrap();
        assert_eq!(working(&h.app), None);
        assert_eq!(frames(&mut h.app), [WIN, WIN2], "unwatch");
        let view = h.app.remote_watch(phone.connection, there.pane).unwrap();
        assert_eq!(frames(&mut h.app), [WIN, WIN2], "watch");
        set_title(&mut h.app, there.pane, "vim notes.md");
        assert_eq!(working(&h.app).as_deref(), Some("vim notes.md"));
        assert!(frames(&mut h.app).contains(&WIN), "WIN shows the new title");
        // 别的终端改标题不碰 WIN2 的遮罩。
        set_title(&mut h.app, id, "renamed");
        assert_eq!(frames(&mut h.app), [WIN]);
        // WIN 里的画面跟着换。
        settle(h);
        assert_eq!(scene(h).masks[0].1.working.as_deref(), Some("vim notes.md"));
        // 两个 view 同时开着（关旧的那个还在路上）：算最近打开的。
        let back = h.app.remote_watch(phone.connection, id).unwrap();
        assert_eq!(working(&h.app).as_deref(), Some("renamed"));
        h.app.remote_unwatch(phone.connection, back).unwrap();
        assert_eq!(working(&h.app).as_deref(), Some("vim notes.md"));
        frames(&mut h.app);
        // 关掉手机在看的终端：WIN 的遮罩去掉那一行。
        h.app.close_tab(there.tab);
        assert_eq!(working(&h.app), None);
        assert!(frames(&mut h.app).contains(&WIN), "WIN after the close");
        // 别的连接开 view 不影响遮罩。
        let other = h.app.remote_open("Henry's iPad").unwrap();
        h.app.remote_watch(other, id).unwrap();
        assert_eq!(frames(&mut h.app), []);
        assert_eq!(working(&h.app), None);
        let _ = view;
    });
}

/// 两个窗口，各一个 tab；整个 Sotty 交给手机，手机打开 WIN 里的终端。窗口要的帧已经取走。
#[cfg(target_os = "macos")]
fn two_windows_watched() -> (Offscreen, FakeTab, FakeTab, crate::remote::Connection) {
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    h.attach(WIN2, 0);
    let here = open_fake_tab(&mut h.app, "exec sleep 30", None);
    let there = open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    let phone = h.app.remote_open(DEVICE).unwrap();
    h.app
        .remote_acquire_instance(phone, Instant::now())
        .unwrap();
    h.app.remote_watch(phone, here.pane).unwrap();
    for win in [WIN, WIN2] {
        h.app.render(win);
    }
    frames(&mut h.app);
    (h, here, there, phone)
}

/// Mac 上给手机在看的终端所在的 tab 改名：每个窗口遮罩上的 "Working in" 都换成新名字，不只是
/// 那个 tab 所在的窗口。别的 tab 改名只重画它自己的窗口。
#[test]
#[cfg(target_os = "macos")]
fn renaming_the_watched_tab_redraws_every_mask() {
    let (mut h, here, there, _) = two_windows_watched();
    h.app.rename_tab(here.tab, Some("deploy"));
    let working = h.app.instance_mask().unwrap().working;
    assert_eq!(working.as_deref(), Some("deploy"));
    assert_eq!(frames(&mut h.app), [WIN, WIN2]);
    h.app.rename_tab(there.tab, Some("notes"));
    assert_eq!(frames(&mut h.app), [WIN2]);
}

/// 手机同时开着两个 view（关旧的那个还在路上），较新的那个终端关了：tick 丢掉它的 view 以后，
/// 遮罩换成较早那个终端，每个窗口都重画。
#[test]
#[cfg(target_os = "macos")]
fn closing_the_newer_view_falls_back_to_the_older_one() {
    let (mut h, here, there, phone) = two_windows_watched();
    h.app.rename_tab(here.tab, Some("older"));
    h.app.remote_watch(phone, there.pane).unwrap();
    // WIN2 关掉这个 tab 以后还留一个，窗口不关。
    open_fake_tab_in(&mut h.app, WIN2, "exec sleep 30", None);
    h.app.close_tab(there.tab);
    assert_eq!(h.app.instance_mask().unwrap().working, None);
    for win in [WIN, WIN2] {
        h.app.render(win);
    }
    frames(&mut h.app);
    h.app.tick(Instant::now());
    let working = h.app.instance_mask().unwrap().working;
    assert_eq!(working.as_deref(), Some("older"));
    assert!(frames(&mut h.app).contains(&WIN), "WIN shows the older one");
}

/// 谁也没在控制时遮罩上的 Take Back Control 一样能按：命中测试按整个 Sotty 算，按下松开就
/// 收回。指针离开窗口时按钮的高亮跟着清掉。
#[test]
#[cfg(target_os = "macos")]
fn the_button_takes_back_when_no_device_controls() {
    scenario("instance-unowned-hit", false, move |h, _, panes| {
        let id = panes[0];
        let phone = control_instance(h, id, Some(PHONE));
        h.app
            .remote_release_instance(phone.connection, phone.lease, Instant::now())
            .unwrap();
        settle(h);
        assert!(h.app.remote.instance_unowned);
        let mask = h.app.instance_mask().unwrap();
        let b = button(grid_area(h), &mask);
        assert_eq!(
            h.app.remote_under(WIN, px(center(b))).map(|(_, b)| b),
            Some(true)
        );
        h.app.hover(WIN, px(center(b)));
        assert!(ws(&h.app).remote_hot.is_some(), "the button lit up");
        h.app.pointer_left(WIN);
        assert_eq!(ws(&h.app).remote_hot, None, "left the window");
        let left = Some(sotty_core::MouseButton::Left);
        ws_mut(&mut h.app).pointer = Some(px(center(b)));
        assert!(h.app.remote_mouse_button(WIN, left, true));
        assert!(h.app.remote_mouse_button(WIN, left, false));
        assert!(!h.app.remote.instance_unowned);
        assert!(h.app.panes.get(id).unwrap().control.local);
        settle(h);
        assert!(scene(h).masks.is_empty());
    });
}

/// 收回以后遮罩没了，终端立刻整个画出来（遮着时来的输出也在），回到桌面的尺寸。
#[test]
#[cfg(target_os = "macos")]
fn taking_back_control_draws_the_terminal_again() {
    scenario("instance-restored", false, move |h, _, panes| {
        let id = panes[0];
        control_instance(h, id, Some(PHONE));
        // 遮着时来的输出：不画，连快照也不取。
        fill(&h.app, id);
        let img = pixels(h);
        assert_masked(h, &img, grid_area(h), "before");
        let shown = |app: &Session| {
            let snap = app.panes.get(id).unwrap().snapshot();
            snap.rows
                .iter()
                .flat_map(|r| r.cells.iter().map(|c| c.ch))
                .collect::<String>()
        };
        assert!(!shown(&h.app).contains("Compiling"), "drawn under the mask");
        h.app.take_local_control(id).unwrap();
        assert_eq!(frames(&mut h.app), [WIN], "taking back asks for a frame");
        settle(h);
        assert!(
            shown(&h.app).contains("Compiling"),
            "not drawn after taking back"
        );
        let img = pixels(h);
        save("instance-restored-dark", &img);
        assert!(scene(h).masks.is_empty());
        let pane = rect_of(h, id);
        assert_eq!(pane.y, grid_area(h).y);
        assert_text(&img, pane, "restored");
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

/// 命中测试只认遮罩上的按钮；遮罩的其余地方（标题、空白）吃掉鼠标、不收回。
#[test]
#[cfg(target_os = "macos")]
fn only_the_button_takes_back_control() {
    scenario("instance-hit", false, move |h, _, panes| {
        let id = panes[0];
        control_instance(h, id, Some(PHONE));
        let area = grid_area(h);
        let mask = h.app.instance_mask().unwrap();
        let placed = place(area, false, true);
        let b = button(area, &mask);
        assert_eq!(b, placed.button);
        assert_eq!(
            h.app.remote_under(WIN, px(center(b))).map(|(_, b)| b),
            Some(true)
        );
        let title = (center(area).0, placed.title.unwrap() - 5.0);
        let corner = (area.x + 10.0, area.y + 10.0);
        let below = (center(b).0, b.y + b.h + 4.0);
        for spot in [title, corner, below] {
            assert_eq!(
                h.app.remote_under(WIN, px(spot)).map(|(_, b)| b),
                Some(false),
                "{spot:?}"
            );
        }
        let left = Some(sotty_core::MouseButton::Left);
        for spot in [title, corner, below] {
            ws_mut(&mut h.app).pointer = Some(px(spot));
            assert!(h.app.remote_mouse_button(WIN, left, true));
            assert!(h.app.remote_mouse_button(WIN, left, false));
            assert!(
                h.app.remote.instance.is_some(),
                "a click away from the button took back"
            );
        }
        // 网格区外（侧栏）不归遮罩管。
        assert_eq!(
            h.app.remote_under(WIN, px((area.x - 5.0, center(area).1))),
            None
        );
        ws_mut(&mut h.app).pointer = Some(px(center(b)));
        assert!(h.app.remote_mouse_button(WIN, left, true));
        assert!(h.app.remote_mouse_button(WIN, left, false));
        assert!(h.app.remote.instance.is_none());
        assert!(h.app.panes.get(id).unwrap().control.local);
    });
}

/// 按 pane 控制时按钮在那个 pane 的遮罩上；别的 pane 不归它管。
#[test]
#[cfg(target_os = "macos")]
fn the_pane_button_is_on_the_pane_mask() {
    scenario("pane-hit", false, move |h, _, panes| {
        let (id, other) = (panes[0], panes[1]);
        control_pane(h, id, PHONE);
        let rect = rect_of(h, id);
        let b = place(rect, true, false).button;
        assert_eq!(h.app.remote_under(WIN, px(center(b))), Some((id, true)));
        let corner = (rect.x + 10.0, rect.y + 10.0);
        assert_eq!(h.app.remote_under(WIN, px(corner)), Some((id, false)));
        assert_eq!(h.app.remote_under(WIN, px(center(rect_of(h, other)))), None);
        // 按钮的高亮跟着指针，变了才要帧。
        h.app.hover(WIN, px(center(b)));
        assert_eq!(ws(&h.app).remote_hot, Some(id));
        assert!(!frames(&mut h.app).is_empty(), "the button lit up");
        h.app.render(WIN);
        frames(&mut h.app);
        assert!(scene(h).masks[0].2, "drawn lit");
        h.app.hover(WIN, px((center(b).0 + 1.0, center(b).1)));
        assert!(frames(&mut h.app).is_empty(), "moving on the same button");
        h.app.hover(WIN, px(corner));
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
        control_instance(h, id, None);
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
        settle(h);
        assert!(scene(h).masks.is_empty(), "the menu cleared the mask");
    });
}

/// 被控制的窗口闲着：状态没变时不重建遮罩、不要帧；指针在遮罩上挪动、终端有输出、光标该闪时
/// 都不要帧。收回以后输出照常要帧。
#[test]
#[cfg(target_os = "macos")]
fn an_idle_controlled_window_stays_asleep() {
    scenario("instance-idle", false, move |h, _, panes| {
        let id = panes[0];
        // 闪烁的光标：收回以后要定时醒来，遮着时不要。
        h.app
            .panes
            .get(id)
            .unwrap()
            .core()
            .lock()
            .advance(b"\x1b[1 q", Instant::now());
        settle(h);
        control_instance(h, id, Some(PHONE));
        // 测试的钟拨到以后：开窗口时的动画（tab 滑动之类）按这个钟早就结束了。
        h.app.clock = Some(Instant::now() + Duration::from_secs(10));
        settle(h);
        // 不变就不重建：再画一帧，遮罩的列表还是那一版，也不再要帧。
        let before = h.app.windows.view_mut(WIN).unwrap().remote_ui.revision();
        // 要这一帧的是测试自己：先取走，画完再看有没有新要的。
        h.app.redraw(WIN);
        frames(&mut h.app);
        h.app.render(WIN);
        assert_eq!(
            h.app.windows.view_mut(WIN).unwrap().remote_ui.revision(),
            before
        );
        assert!(
            frames(&mut h.app).is_empty(),
            "an idle window asked for a frame"
        );
        // 指针在遮罩上（不在按钮上）挪动不要帧。
        let area = grid_area(h);
        h.app.hover(WIN, px((area.x + 20.0, area.y + 20.0)));
        h.app.hover(WIN, px((area.x + 25.0, area.y + 20.0)));
        assert!(frames(&mut h.app).is_empty(), "hovering asked for a frame");
        // 终端有输出：不为它画，唤醒闸马上放开（后面的输出照常唤醒标题的活动标记）。
        let gate = &h.app.panes.get(id).unwrap().wakeup;
        gate.reset();
        assert!(gate.arm());
        h.app.main_message(MainMsg::Wakeup(id));
        assert!(frames(&mut h.app).is_empty(), "output under the mask");
        let gate = &h.app.panes.get(id).unwrap().wakeup;
        assert!(gate.arm(), "gate released");
        gate.reset();
        // 光标闪烁打开（10 s 没有输入输出才停，从现在算）。tick 的时间用真的钟：测试的钟在租约
        // 到期以后，到期会收回控制、要一帧。
        ws_mut(&mut h.app).blink = crate::blink::Blink::new(true, Instant::now());
        h.app.tick(Instant::now());
        assert!(frames(&mut h.app).is_empty(), "a tick asked for a frame");
        assert_eq!(ws(&h.app).blink_wake_at, None, "the hidden cursor blinks");
        // 收回：光标重新定时闪，输出要帧。
        h.app.take_local_control(id).unwrap();
        h.app.clock = None;
        settle(h);
        ws_mut(&mut h.app).blink = crate::blink::Blink::new(true, Instant::now());
        h.app.tick(Instant::now());
        assert!(
            ws(&h.app).blink_wake_at.is_some(),
            "the cursor blinks again"
        );
        frames(&mut h.app);
        let gate = &h.app.panes.get(id).unwrap().wakeup;
        gate.reset();
        assert!(gate.arm());
        h.app.main_message(MainMsg::Wakeup(id));
        assert_eq!(frames(&mut h.app), [WIN], "output after taking back");
    });
}

/// 手机放掉了控制以后谁也没在控制：在 Mac 上打字直接收回，字进终端，不闪也不用点按钮。
#[test]
#[cfg(target_os = "macos")]
fn typing_takes_back_control_nobody_holds() {
    scenario("instance-unowned-type", false, move |h, _, panes| {
        let id = panes[0];
        let phone = control_instance(h, id, Some(PHONE));
        h.app
            .remote_release_instance(phone.connection, phone.lease, Instant::now())
            .unwrap();
        settle(h);
        assert!(h.app.remote.instance_unowned);
        h.app.ime_commit(WIN, "Q");
        assert!(!h.app.remote.instance_unowned, "typing took control back");
        assert!(h.app.panes.get(id).unwrap().control.local);
        assert_eq!(ws(&h.app).control_flash, None, "nothing to flash");
    });
}

/// 被控制时按键：不进终端，遮罩上的按钮闪一下；闪完不再要帧。
#[test]
#[cfg(target_os = "macos")]
fn a_blocked_key_flashes_the_button_once() {
    scenario("instance-flash", false, move |h, _, panes| {
        let id = panes[0];
        control_instance(h, id, Some(PHONE));
        let t0 = Instant::now() + Duration::from_secs(10);
        h.app.clock = Some(t0);
        settle(h);
        let key = |c: char| KeyInput {
            physical: crate::input::PhysicalKeyId(9),
            event: sotty_core::KeyEvent {
                logical: sotty_core::Key::Char(c),
                unmodified: sotty_core::Key::Char(c),
                base_layout: None,
                location: sotty_core::KeyLocation::Standard,
                state: KeyState::Press,
                mods: sotty_core::Modifiers::empty(),
                text: Some(c.to_string()),
            },
            mods: sotty_core::Modifiers::empty(),
            modifier_only: false,
        };
        // 按住不放的重复和松开不闪。
        for state in [KeyState::Repeat, KeyState::Release] {
            let mut held = key('Z');
            held.event.state = state;
            h.app.handle_key(WIN, held);
            assert_eq!(ws(&h.app).control_flash, None, "{state:?} flashed");
        }
        // 按键和输入法提交的字各自都会闪。
        h.app.handle_key(WIN, key('Z'));
        assert_eq!(ws(&h.app).control_flash, Some(t0), "a key flashes");
        ws_mut(&mut h.app).control_flash = None;
        h.app.ime_commit(WIN, "Q");
        assert_eq!(ws(&h.app).control_flash, Some(t0), "committed text flashes");
        assert_eq!(frames(&mut h.app), [WIN], "the flash starts");
        let mut flashed = Vec::new();
        for ms in [0, 100, 200, 300, 400] {
            h.app.clock = Some(t0 + Duration::from_millis(ms));
            h.app.render(WIN);
            flashed.push(scene(h).flash);
            assert_eq!(frames(&mut h.app), [WIN], "still flashing at {ms} ms");
        }
        assert!(flashed.windows(2).all(|p| p[0] > p[1]), "{flashed:?}");
        // 闪的时候按钮外面有一圈，和不闪时画的不一样。
        h.app.clock = Some(t0);
        let lit = pixels(h);
        save("instance-flash-dark", &lit);
        frames(&mut h.app);
        h.app.clock = Some(t0 + crate::remote_chrome::FLASH);
        h.app.render(WIN);
        assert_eq!(scene(h).flash, 0);
        assert_eq!(ws(&h.app).control_flash, None);
        assert!(frames(&mut h.app).is_empty(), "frames after the flash");
        let calm = pixels(h);
        frames(&mut h.app);
        let b = button(grid_area(h), &h.app.instance_mask().unwrap());
        let ring = Rect::new(b.x - 5.0, b.y + b.h / 2.0 - 2.0, 4.0, 4.0);
        assert_eq!(colors_in(&calm, ring), 1);
        assert_ne!(
            pixel(&lit, (b.x - 4.0, b.y + b.h / 2.0)),
            pixel(&calm, (b.x - 4.0, b.y + b.h / 2.0)),
            "no ring while flashing"
        );
        // tick 的时间用真的钟：测试的钟在租约到期以后，到期会收回控制、要一帧。
        h.app.tick(Instant::now());
        assert!(frames(&mut h.app).is_empty(), "a tick after the flash");
        // 按键没有进终端：内核里没有回显出来的字。
        std::thread::sleep(Duration::from_millis(100));
        let mut out = sotty_core::RenderSnapshot::default();
        h.app.panes.get(id).unwrap().core().lock().read_view(
            sotty_core::ViewRequest {
                start: sotty_core::ViewStart::Live,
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

/// VoiceOver：收回按钮是遮罩上的那个矩形，说明读遮罩上的每一行；网格那一块是整个网格区。
#[test]
#[cfg(target_os = "macos")]
fn voiceover_reads_the_mask() {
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
        assert_eq!(item.rect(), place(area, false, true).button);
        assert_eq!(item.label(), Some("Take Back Control"));
        assert_eq!(
            item.help(),
            Some(
                "Henry's iPhone is controlling Sotty. Typing on this Mac is paused. \
                 Working in Claude Code."
            )
        );
        assert_eq!(chrome.grid, area);
        assert!(
            h.app
                .a11y_perform(WIN, item.kind(), item.id(), A11yAction::Press)
        );
        assert!(h.app.remote.instance.is_none());
    });
}

/// 按 pane 控制时 VoiceOver 的按钮在那个 pane 的遮罩上，说明照样读全（紧凑版画不下说明）。
#[test]
#[cfg(target_os = "macos")]
fn voiceover_reads_the_pane_mask() {
    scenario("pane-a11y", false, |h, _, panes| {
        let id = panes[0];
        control_pane(h, id, PHONE);
        let chrome = h.app.a11y_chrome(WIN).unwrap();
        let item = chrome
            .items
            .iter()
            .find(|i| matches!(i, A11yItem::TakeControl { .. }))
            .unwrap();
        assert_eq!(item.id(), id.get());
        assert_eq!(item.rect(), place(rect_of(h, id), true, false).button);
        assert_eq!(
            item.help(),
            Some("Henry's iPhone is controlling this terminal. Typing in this terminal is paused.")
        );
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
        size_pt: crate::remote_chrome::LABEL_PT,
        weight: Weight::Semibold,
        color: Rgba::rgb(0, 0, 0),
    };
    let m = w.renderer.text_measurer().measure(
        crate::remote_chrome::TAKE_BACK,
        &style,
        TextLayout::default(),
    );
    let mask = Mask::full(
        Notice::for_instance(&crate::remote::Owner::Unowned).unwrap(),
        None,
    );
    let b = button(grid_area(&h), &mask);
    assert!(m.width + 16.0 <= b.w, "{} does not fit", m.width);
    assert!(contains(b, center(b)));
}
