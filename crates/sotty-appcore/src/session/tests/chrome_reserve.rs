//! 拖侧栏、侧栏滑动时 chrome 层的 drawable 预留（sotty-render.md §7.8）：开始时按这段时间里最宽的
//! 时候分配一次，中途只挪位置、不改大小；结束 1 s 后到点那一帧缩回台阶。单独放一个文件，少和别的
//! 测试的改动冲突。

use super::*;

/// 左侧栏的窗口，2x，画过第一帧，光标不闪。
#[cfg(target_os = "macos")]
fn sidebar_window() -> (Offscreen, FakeTab) {
    let clip = clipboard();
    let mut app = session(&clip, Arc::new(NoWake));
    app.config.window.tab_position = TabPlacement::Left;
    let mut h = offscreen_at(app, (1600, 1000), 2.0);
    let tab = open_fake_tab(&mut h.app, "exec sleep 30", None);
    ws_mut(&mut h.app).blink = crate::blink::Blink::new(false, Instant::now());
    h.app.render(WIN);
    (h, tab)
}

/// chrome 层的 drawable 改过几次大小、现在多大、摆在哪
#[cfg(target_os = "macos")]
type Chrome = (u32, (u32, u32), [i32; 4]);

/// 现在的 [`Chrome`]
#[cfg(target_os = "macos")]
fn chrome(app: &Session) -> Chrome {
    let r = &app.windows.view(WIN).unwrap().renderer;
    (
        r.chrome_resize_count().unwrap(),
        r.chrome_drawable_px().unwrap(),
        r.chrome_rect_px().unwrap(),
    )
}

/// 一直画到侧栏的动画放完，返回每一帧之后的 [`chrome`] 和两层各画没画
#[cfg(target_os = "macos")]
fn slide_to_the_end(h: &mut Offscreen) -> Vec<(Chrome, [u32; 2])> {
    let mut frames = vec![];
    for _ in 0..100 {
        if ws(&h.app).sidebar_anim.is_none() {
            return frames;
        }
        let before = h.app.windows.view(WIN).unwrap().painted;
        h.app.render(WIN);
        let after = h.app.windows.view(WIN).unwrap().painted;
        frames.push((chrome(&h.app), [after[0] - before[0], after[1] - before[1]]));
        std::thread::sleep(Duration::from_millis(8));
    }
    panic!("100 帧内动画没放完");
}

/// 等到 chrome 层到点（预留结束 1 s 后），tick 照常排上一帧，这一帧缩回台阶，两层都画
#[cfg(target_os = "macos")]
fn shrink_when_due(h: &mut Offscreen) -> (u32, (u32, u32)) {
    let (count, size, _) = chrome(&h.app);
    let due = h
        .app
        .windows
        .view(WIN)
        .unwrap()
        .renderer
        .next_wakeup_of(Layer::Chrome)
        .expect("预留结束以后要定时缩 drawable");
    // 先把别的原因要的帧画掉（失焦、松手后回到居中都会要一帧），再看没到点时 tick 要不要帧
    let mut wanted = vec![];
    for _ in 0..3 {
        h.app.tick(Instant::now());
        h.app.take_frames_wanted(&mut wanted);
        if wanted.is_empty() {
            break;
        }
        wanted.clear();
        h.app.render(WIN);
    }
    assert_eq!(chrome(&h.app).0, count, "没到点就缩了");
    h.app.tick(due - Duration::from_millis(50));
    h.app.take_frames_wanted(&mut wanted);
    assert!(wanted.is_empty(), "没到点就要了帧");
    std::thread::sleep(due.saturating_duration_since(Instant::now()));
    h.app.tick(Instant::now());
    h.app.take_frames_wanted(&mut wanted);
    assert_eq!(wanted, [WIN], "到点了要一帧");
    let before = h.app.windows.view(WIN).unwrap().painted;
    h.app.render(WIN);
    let after = h.app.windows.view(WIN).unwrap().painted;
    assert_eq!(after, [before[0] + 1, before[1] + 1], "缩的那一帧两层都画");
    let (shrunk, small, _) = chrome(&h.app);
    assert_eq!(shrunk, count + 1, "到点那一帧缩一次");
    assert!(small.0 < size.0, "{small:?} 没比 {size:?} 小");
    (shrunk, small)
}

/// 收起：动画的第一帧扩一次，之后每帧只挪位置（侧栏滑出窗口，x 变成负的），两层每帧都画；放完
/// 不当场缩，1 s 后到点那一帧缩回台阶。
#[test]
#[cfg(target_os = "macos")]
fn sliding_the_sidebar_only_moves_the_chrome_layer() {
    let (mut h, _tab) = sidebar_window();
    let (count, _, _) = chrome(&h.app);
    h.app.perform(WIN, Action::ToggleSidebar);
    let frames = slide_to_the_end(&mut h);
    assert!(frames.len() >= 3, "动画只有 {} 帧", frames.len());
    let ((first, size, _), _) = frames[0];
    assert_eq!(first, count + 1, "第一帧按最宽的时候扩一次");
    for ((n, s, px), drew) in &frames {
        assert_eq!((*n, *s), (first, size), "动画中途改了大小");
        assert_eq!(*drew, [1, 1], "两层要在同一帧上屏");
        assert!(px[2] > 0);
    }
    // 最后一帧是放完的那一帧，按收起后的布局画（chrome 层只剩开关和加号）
    let xs: Vec<i32> = frames[..frames.len() - 1]
        .iter()
        .map(|((_, _, px), _)| px[0])
        .collect();
    assert!(xs.windows(2).all(|p| p[1] <= p[0]), "{xs:?}");
    assert!(xs.iter().any(|&x| x < 0), "侧栏没滑出窗口：{xs:?}");
    // 放完了：收起后 chrome 层只剩开关和加号，但不当场缩
    h.app.render(WIN);
    assert_eq!(chrome(&h.app).0, first, "放完以后不当场缩");
    shrink_when_due(&mut h);
}

/// 放到一半又按一次：从当前位置往回走，预留一直在，不再改大小；连着收起再展开也一样
#[test]
#[cfg(target_os = "macos")]
fn reversing_a_slide_keeps_the_reserved_drawable() {
    let (mut h, _tab) = sidebar_window();
    h.app.perform(WIN, Action::ToggleSidebar);
    for _ in 0..3 {
        h.app.render(WIN);
        std::thread::sleep(Duration::from_millis(8));
    }
    assert!(ws(&h.app).sidebar_anim.is_some(), "还在滑");
    let (count, size, _) = chrome(&h.app);
    h.app.perform(WIN, Action::ToggleSidebar);
    let back = slide_to_the_end(&mut h);
    assert!(!back.is_empty());
    assert!(back.iter().all(|((n, s, _), _)| (*n, *s) == (count, size)));
    // 展开放完马上收起：上一次的余量还在（不到 1 s），不扩也不缩
    h.app.render(WIN);
    h.app.perform(WIN, Action::ToggleSidebar);
    let again = slide_to_the_end(&mut h);
    assert!(again.iter().all(|((n, s, _), _)| (*n, *s) == (count, size)));
}

/// 拖分隔条：按下以后第一帧按最宽能拖到的宽度扩一次，拖宽拖窄、窗口跟着变小、拖到待收起再松手
/// 滑走，都不再改大小；滑完 1 s 后缩回台阶。
#[test]
#[cfg(target_os = "macos")]
fn dragging_the_sidebar_reserves_the_widest_drawable() {
    let (mut h, _tab) = sidebar_window();
    let (count, _, _) = chrome(&h.app);
    let (scale, g) = {
        let w = h.app.windows.view(WIN).unwrap();
        (w.scale, ws(&h.app).tab_layout(w).grip)
    };
    let at = |x: f32, y: f32| (f64::from(x) * scale, f64::from(y) * scale);
    let (x, y) = (g.x + g.w / 2.0, g.y + g.h / 2.0);
    h.app.pointer_moved(WIN, at(x, y));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    assert!(ws(&h.app).sidebar_drag.is_some());
    h.app.render(WIN);
    let (first, size, _) = chrome(&h.app);
    assert_eq!(first, count + 1, "按下后的第一帧扩一次");
    // 400 pt（侧栏最宽）是 800 px，取整到 832
    assert_eq!(size.0, 832);
    let mut widths = vec![];
    for dx in (4..=160).step_by(4).chain((-160..0).rev().step_by(4)) {
        h.app.pointer_moved(WIN, at(x + dx as f32, y));
        h.app.render(WIN);
        widths.push(chrome(&h.app).2[2]);
        assert_eq!(chrome(&h.app).0, first, "拖到 {dx} pt 时改了大小");
    }
    assert!(widths.iter().max() > widths.iter().min(), "{widths:?}");
    // 拖动中窗口变窄（侧栏最宽能拖到的宽度跟着变小）：只扩不缩
    h.app.resized(WIN, (1200, 1000));
    h.app.render(WIN);
    assert_eq!(chrome(&h.app).0, first, "拖动中窗口变窄时缩了");
    // 拖到待收起再松手：从松手的位置滑走，中途不改大小
    h.app.pointer_moved(WIN, at(20.0, y));
    h.app.render(WIN);
    assert!(ws(&h.app).sidebar_collapsing.is_some(), "待收起");
    assert_eq!(chrome(&h.app).0, first);
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), false, None);
    assert!(ws(&h.app).sidebar_anim.is_some(), "松手后滑走");
    let frames = slide_to_the_end(&mut h);
    assert!(frames.iter().all(|((n, _, _), _)| *n == first));
    h.app.render(WIN);
    shrink_when_due(&mut h);
}

/// 拖到一半失焦（手势取消）：预留结束，1 s 后缩回台阶
#[test]
#[cfg(target_os = "macos")]
fn a_cancelled_drag_shrinks_the_drawable_later() {
    let (mut h, _tab) = sidebar_window();
    let (scale, g) = {
        let w = h.app.windows.view(WIN).unwrap();
        (w.scale, ws(&h.app).tab_layout(w).grip)
    };
    let at = |x: f32, y: f32| (f64::from(x) * scale, f64::from(y) * scale);
    let (x, y) = (g.x + g.w / 2.0, g.y + g.h / 2.0);
    h.app.pointer_moved(WIN, at(x, y));
    h.app
        .mouse_button(WIN, Some(sotty_core::MouseButton::Left), true, None);
    h.app.pointer_moved(WIN, at(x + 30.0, y));
    h.app.render(WIN);
    let (grown, size, _) = chrome(&h.app);
    assert_eq!(size.0, 832);
    h.app.focus_changed(WIN, false);
    assert!(ws(&h.app).sidebar_drag.is_none());
    h.app.render(WIN);
    assert_eq!(chrome(&h.app).0, grown, "取消那一帧不缩");
    let (_, small) = shrink_when_due(&mut h);
    assert!(small.0 < 832);
}
