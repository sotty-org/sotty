//! tab 栏和侧栏单独一层（sotty-render.md §7.8）时，哪些请求只画一层。只画一层的路径只有这几条：
//! PTY 输出、光标和字的闪烁、滚动条消失（网格层；后两个在 tick 里走同一句），chrome 层的 spinner
//! 到点（chrome 层）。每条都要证明另一层该画的时候不会漏：tab_ui 的内容变了、chrome 层挪了位置、
//! spinner 到点、重试，都会两层一起画。单独放一个文件，少和别的测试的改动冲突。

use super::*;

/// 网格层、chrome 层到现在各画了几帧。
fn painted(app: &Session) -> [u32; 2] {
    app.windows.view(WIN).unwrap().painted
}

/// 这一轮要画哪几层（不取走）。
fn layers_wanted(app: &Session) -> Layers {
    app.windows.view(WIN).unwrap().layers_wanted.get()
}

/// 开一个 tab，画第一帧，关掉光标闪烁（不让它在测试中途要帧）。
#[cfg(target_os = "macos")]
fn window_with_a_tab() -> (Offscreen, FakeTab) {
    let clip = clipboard();
    let mut h = offscreen(session(&clip, Arc::new(NoWake)));
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    ws_mut(&mut h.app).blink = crate::blink::Blink::new(false, Instant::now());
    h.app.render(WIN);
    (h, tab)
}

/// 窗口一建好就有 chrome 层，第一帧两层都画，chrome 层摆在 tab 栏上。
#[test]
#[cfg(target_os = "macos")]
fn the_first_frame_draws_both_layers() {
    let (h, _tab) = window_with_a_tab();
    let w = h.app.windows.view(WIN).unwrap();
    assert!(w.renderer.has_chrome_layer());
    assert_eq!(w.painted, [1, 1]);
    let [x, y, cw, ch] = w.renderer.chrome_rect_px().unwrap();
    let s = w.scale as f32;
    let bar = w.chrome.tab_strip;
    assert_eq!(
        [x, y, cw, ch],
        [
            (bar.x * s).round() as i32,
            (bar.y * s).round() as i32,
            (bar.w * s).round() as i32,
            (bar.h * s).round() as i32
        ]
    );
}

/// 有 chrome 层时 tab 栏只画在 chrome 层上：网格层在 tab 栏底下是一片清屏色（两层都画的话，
/// 半透明的底色叠两遍会变深）。
#[test]
#[cfg(target_os = "macos")]
fn the_tab_strip_is_drawn_only_on_the_chrome_layer() {
    let (mut h, _tab) = window_with_a_tab();
    offscreen_renderer(&mut h, true);
    let r = &h.app.windows.view(WIN).unwrap().renderer;
    let [x, y, cw, ch] = r.chrome_rect_px().unwrap();
    assert!(uniform(r, [x, y, cw, ch]), "网格层上画了 tab 栏");
    let (_, _, chrome) = r.read_offscreen_of(Layer::Chrome).unwrap();
    assert!(chrome.chunks(4).any(|p| p[3] > 0), "chrome 层是空的");
}

/// 加不上 chrome 层（lifecycle 里 add_chrome_layer 失败）时照旧一层：每帧都画网格层，tab 栏画在
/// 网格层上。
#[test]
#[cfg(target_os = "macos")]
fn without_a_chrome_layer_the_tab_strip_is_drawn_on_the_grid() {
    let (mut h, tab) = window_with_a_tab();
    offscreen_renderer(&mut h, false);
    let w = h.app.windows.view(WIN).unwrap();
    assert!(!w.renderer.has_chrome_layer());
    let s = w.scale as f32;
    let bar = w.chrome.tab_strip;
    let px = [bar.x, bar.y, bar.w, bar.h].map(|v| (v * s).round() as i32);
    assert!(!uniform(&w.renderer, px), "tab 栏没画在网格层上");
    // spinner 在单层时也在网格层上转
    report(&mut h.app, tab.pane, sotty_agents::AgentState::Working);
    h.app.render(WIN);
    let before = painted(&h.app);
    h.app.redraw_layer(WIN, Layer::Chrome);
    h.app.render(WIN);
    assert_eq!(painted(&h.app), [before[0] + 1, before[1]]);
}

/// 测试窗口的 surface 读不回像素：换成同样大小、共用 GPU 的离屏渲染器（`chrome` 时也加 chrome
/// 层）再画一帧
#[cfg(target_os = "macos")]
fn offscreen_renderer(h: &mut Offscreen, chrome: bool) {
    let w = h.app.windows.view_mut(WIN).unwrap();
    let mut off = sotty_render::Renderer::new_offscreen(
        w.gpu_ctx.clone(),
        (800, 500),
        2.0,
        crate::setup::render_config(&h.app.config),
        Arc::new(|| {}),
    )
    .unwrap();
    if chrome {
        off.add_chrome_layer().unwrap();
    }
    w.renderer = off;
    w.chrome_drawn = None;
    h.app.redraw(WIN);
    h.app.render(WIN);
}

/// 网格层上 `px`（物理像素 x、y、宽、高）里的像素都一样
#[cfg(target_os = "macos")]
fn uniform(r: &sotty_render::Renderer, px: [i32; 4]) -> bool {
    let [x, y, cw, ch] = px.map(|v| u32::try_from(v).expect("chrome 层在窗口里"));
    let (w, _, grid) = r.read_offscreen().unwrap();
    let at = |px: u32, py: u32| {
        let i = ((py * w + px) * 4) as usize;
        &grid[i..i + 4]
    };
    (y..y + ch).all(|py| (x..x + cw).all(|qx| at(qx, py) == at(x, y)))
}

/// PTY 有输出：只画网格层。
#[test]
#[cfg(target_os = "macos")]
fn output_draws_only_the_grid_layer() {
    let (mut h, tab) = window_with_a_tab();
    // 第一次输出可能改了 tab 的状态（标题的活动标记），先过一次
    h.app.main_message(MainMsg::Wakeup(tab.pane));
    h.app.render(WIN);
    let before = painted(&h.app);
    h.app.main_message(MainMsg::Wakeup(tab.pane));
    assert_eq!(
        layers_wanted(&h.app),
        Layers {
            grid: true,
            chrome: false
        }
    );
    h.app.render(WIN);
    assert_eq!(painted(&h.app), [before[0] + 1, before[1]]);
}

/// 只要网格层的时候 tab 的标题变了（程序发了 OSC 2）：chrome 层照样重画。
#[test]
#[cfg(target_os = "macos")]
fn a_new_tab_title_redraws_the_chrome_layer_on_a_grid_frame() {
    let (mut h, tab) = window_with_a_tab();
    let before = painted(&h.app);
    h.app.panes.get_mut(tab.pane).unwrap().title_generation += 1;
    h.app.redraw_layer(WIN, Layer::Grid);
    h.app.render(WIN);
    assert_eq!(painted(&h.app), [before[0] + 1, before[1] + 1]);
}

/// 光标亮灭切换：只画网格层。
#[test]
#[cfg(target_os = "macos")]
fn the_cursor_blink_draws_only_the_grid_layer() {
    let (mut h, tab) = window_with_a_tab();
    let t0 = Instant::now();
    ws_mut(&mut h.app).blink = crate::blink::Blink::new(true, t0);
    {
        let snapshot = h.app.panes.get(tab.pane).unwrap().shared_snapshot();
        let mut s = snapshot.borrow_mut();
        s.cursor.blinking = true;
        s.cursor.visible = true;
    }
    h.app.tick(t0);
    let mut v = Vec::new();
    h.app.take_frames_wanted(&mut v);
    h.app.windows.view(WIN).unwrap().layers_wanted.take();
    let before = painted(&h.app);
    h.app.tick(t0 + crate::blink::PERIOD);
    assert_eq!(
        layers_wanted(&h.app),
        Layers {
            grid: true,
            chrome: false
        }
    );
    h.app.render(WIN);
    assert_eq!(painted(&h.app), [before[0] + 1, before[1]]);
}

/// tab 上的 spinner 到了下一帧的时间：只画 chrome 层。
#[test]
#[cfg(target_os = "macos")]
fn the_spinner_draws_only_the_chrome_layer() {
    let (mut h, tab) = window_with_a_tab();
    report(&mut h.app, tab.pane, sotty_agents::AgentState::Working);
    h.app.render(WIN);
    let w = h.app.windows.view(WIN).unwrap();
    let due = w
        .renderer
        .next_wakeup_of(Layer::Chrome)
        .expect("the spinner sets a deadline");
    assert_eq!(w.renderer.next_wakeup_of(Layer::Grid), None);
    let mut v = Vec::new();
    h.app.take_frames_wanted(&mut v);
    w.layers_wanted.take();
    let before = painted(&h.app);
    while Instant::now() < due {
        std::thread::sleep(Duration::from_millis(5));
    }
    h.app.tick(Instant::now());
    assert_eq!(
        layers_wanted(&h.app),
        Layers {
            grid: false,
            chrome: true
        }
    );
    h.app.render(WIN);
    assert_eq!(painted(&h.app), [before[0], before[1] + 1]);
}

/// chrome 层挪了位置（侧栏拖宽、动画、换位置）的那一帧两层都画：同步 present 只管同一次调用里
/// 画了的层，只画一层的话另一层会晚一帧跟上。
#[test]
#[cfg(target_os = "macos")]
fn moving_the_chrome_layer_draws_both_layers() {
    let (mut h, _tab) = window_with_a_tab();
    let before = painted(&h.app);
    let w = h.app.windows.view_mut(WIN).unwrap();
    let px = w.renderer.chrome_rect_px();
    w.chrome_rect.w -= 10.0;
    h.app.redraw_layer(WIN, Layer::Chrome);
    h.app.render(WIN);
    assert_eq!(painted(&h.app), [before[0] + 1, before[1] + 1]);
    let w = h.app.windows.view(WIN).unwrap();
    assert_ne!(w.renderer.chrome_rect_px(), px);
}

/// 只要网格层的一帧（输出）赶上 spinner 到点：chrome 层也画，spinner 不用等下一次 tick。
#[test]
#[cfg(target_os = "macos")]
fn a_grid_frame_also_draws_a_due_spinner() {
    let (mut h, tab) = window_with_a_tab();
    report(&mut h.app, tab.pane, sotty_agents::AgentState::Working);
    h.app.render(WIN);
    let due = h
        .app
        .windows
        .view(WIN)
        .unwrap()
        .renderer
        .next_wakeup_of(Layer::Chrome)
        .unwrap();
    let before = painted(&h.app);
    while Instant::now() < due {
        std::thread::sleep(Duration::from_millis(5));
    }
    h.app.redraw_layer(WIN, Layer::Grid);
    h.app.render(WIN);
    assert_eq!(painted(&h.app), [before[0] + 1, before[1] + 1]);
}

/// 失败帧的重试到点时，就算只有 chrome 层的 spinner 也到了点，两层都画（失败的可能是网格层）。
#[test]
#[cfg(target_os = "macos")]
fn a_due_retry_draws_both_layers() {
    let (mut h, tab) = window_with_a_tab();
    report(&mut h.app, tab.pane, sotty_agents::AgentState::Working);
    h.app.render(WIN);
    let w = h.app.windows.view_mut(WIN).unwrap();
    let due = w.renderer.next_wakeup_of(Layer::Chrome).unwrap();
    // 连续失败到要退避，退避的时间已经过去
    let past = Instant::now() - Duration::from_secs(5);
    while w.retry.failed(past) {}
    assert!(w.retry.at().is_some_and(|t| t <= Instant::now()));
    w.layers_wanted.take();
    while Instant::now() < due {
        std::thread::sleep(Duration::from_millis(5));
    }
    h.app.tick(Instant::now());
    assert_eq!(layers_wanted(&h.app), Layers::BOTH);
    assert_eq!(h.app.windows.view(WIN).unwrap().retry.at(), None);
}

/// 只要了帧、没说哪层（失败帧在 paint_frame 里马上重试就是这样）：两层都画。
#[test]
#[cfg(target_os = "macos")]
fn a_frame_wanted_without_layers_draws_both() {
    let (mut h, _tab) = window_with_a_tab();
    let before = painted(&h.app);
    let w = h.app.windows.view(WIN).unwrap();
    w.frame_wanted.set(true);
    assert_eq!(w.layers_wanted.get(), Layers::default());
    h.app.render(WIN);
    assert_eq!(painted(&h.app), [before[0] + 1, before[1] + 1]);
}

/// 一帧之前来了几个请求：要的层加起来，不是后来的盖掉前面的。
#[test]
#[cfg(target_os = "macos")]
fn requests_before_a_frame_add_up() {
    let (mut h, _tab) = window_with_a_tab();
    let before = painted(&h.app);
    h.app.redraw_layer(WIN, Layer::Grid);
    h.app.redraw_layer(WIN, Layer::Chrome);
    assert_eq!(layers_wanted(&h.app), Layers::BOTH);
    h.app.render(WIN);
    assert_eq!(painted(&h.app), [before[0] + 1, before[1] + 1]);
}

/// 别的请求（这里是换主题、悬停这类都走的 `redraw`）两层都画。
#[test]
#[cfg(target_os = "macos")]
fn other_redraws_draw_both_layers() {
    let (mut h, _tab) = window_with_a_tab();
    let before = painted(&h.app);
    h.app.redraw(WIN);
    h.app.render(WIN);
    assert_eq!(painted(&h.app), [before[0] + 1, before[1] + 1]);
}
