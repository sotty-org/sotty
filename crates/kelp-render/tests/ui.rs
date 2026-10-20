//! UI 图层的离屏测试：tab 栏模拟、文字回退（中文、✳、盲文 spinner）、细线、动画唤醒、Frame drop。
//! 设置 `KELP_SCREENSHOT_DIR` 时把画面存成 PNG，供人工看图。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use kelp_core::{
    ClipboardPolicy, GridSize, Identity, Palette, RenderSnapshot, TermConfig, TerminalCore,
};
use kelp_render::ui::{
    Border, Icon, Overflow, Rect, RectStyle, Rgba, TextLayout, TextStyle, UiFont, UiList, Weight,
};
use kelp_render::{FontConfig, FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};
use kelp_term::alacritty::AlacrittyTerminal;

const W: f32 = 560.0;
const H: f32 = 200.0;
const BAR: f32 = 36.0;
const SCALE: f64 = 2.0;

const BAR_BG: Rgba = Rgba::rgb(0x24, 0x27, 0x2e);
const TAB_BG: Rgba = Rgba::rgb(0x33, 0x37, 0x40);
const TAB_BORDER: Rgba = Rgba::rgb(0x55, 0x5a, 0x66);
const RULE: Rgba = Rgba::rgb(0xff, 0x00, 0xff);
const TEXT: Rgba = Rgba::rgb(0xe6, 0xe6, 0xe6);
const ACCENT: Rgba = Rgba::rgb(0x4c, 0x9a, 0xff);
const WARN: Rgba = Rgba::rgb(0xff, 0xb0, 0x20);

fn renderer() -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 13.0,
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        ..Default::default()
    };
    Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        ((W as f64 * SCALE) as u32, (H as f64 * SCALE) as u32),
        SCALE,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap()
}

fn term(grid: GridSize) -> AlacrittyTerminal {
    AlacrittyTerminal::new(&TermConfig {
        size: grid,
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Kelp".into(),
            version: "0.1.0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    })
}

fn style(font: UiFont, weight: Weight) -> TextStyle {
    TextStyle {
        font,
        size_pt: 12.0,
        weight,
        color: TEXT,
    }
}

fn px(img: &[u8], x: f32, y: f32) -> Rgba {
    let (x, y) = ((x as f64 * SCALE) as usize, (y as f64 * SCALE) as usize);
    let i = (y * (W as f64 * SCALE) as usize + x) * 4;
    Rgba::new(img[i], img[i + 1], img[i + 2], img[i + 3])
}

/// 逻辑像素矩形里和 `bg` 不同的像素数
fn ink(img: &[u8], r: Rect, bg: Rgba) -> usize {
    let s = SCALE as f32;
    let mut n = 0;
    for y in (r.y * s) as usize..((r.y + r.h) * s) as usize {
        for x in (r.x * s) as usize..((r.x + r.w) * s) as usize {
            let i = (y * (W * s) as usize + x) * 4;
            if Rgba::new(img[i], img[i + 1], img[i + 2], 255) != bg {
                n += 1;
            }
        }
    }
    n
}

fn save(name: &str, img: &[u8]) {
    let Some(dir) = std::env::var_os("KELP_SCREENSHOT_DIR") else {
        return;
    };
    let path = std::path::Path::new(&dir).join(name);
    let (w, h) = ((W as f64 * SCALE) as u32, (H as f64 * SCALE) as u32);
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(&path).unwrap()),
        w,
        h,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(img).unwrap();
    eprintln!("截图: {}", path.display());
}

struct Tab {
    title: &'static str,
    status: Option<Icon>,
}

/// 模拟 kelp-app 的 tab 栏。返回每个标题的矩形（给断言用）。
fn tab_bar(ui: &mut UiList) -> Vec<Rect> {
    ui.clear();
    ui.rect(
        Rect::new(0.0, 0.0, W, BAR),
        RectStyle {
            fill: Some(BAR_BG),
            ..Default::default()
        },
    );
    ui.hairline(Rect::new(0.0, BAR - 1.0, W, 0.0), RULE);
    let tabs = [
        Tab {
            title: "zsh — ~/项目/kelp",
            status: None,
        },
        Tab {
            title: "✳ Claude Code",
            status: Some(Icon::Spinner),
        },
        Tab {
            title: "⠋ cargo build --release --workspace",
            status: Some(Icon::Warning),
        },
    ];
    let mut titles = Vec::new();
    let mut x = 8.0;
    for (i, tab) in tabs.iter().enumerate() {
        let tab_w = 170.0;
        let r = Rect::new(x, 5.0, tab_w, BAR - 10.0);
        let active = i == 1;
        ui.rect(
            r,
            RectStyle {
                fill: Some(if active { TAB_BG } else { BAR_BG }),
                border: Some(Border {
                    width: 1.0,
                    color: TAB_BORDER,
                }),
                radius: 6.0,
            },
        );
        let mut tx = r.x + 10.0;
        if let Some(icon) = tab.status {
            let ir = Rect::new(tx, r.y + (r.h - 12.0) / 2.0, 12.0, 12.0);
            match icon {
                Icon::Spinner => ui.animated().icon(ir, Icon::Spinner, ACCENT),
                other => ui.icon(ir, other, WARN),
            }
            tx += 18.0;
        }
        let close = Rect::new(r.x + r.w - 22.0, r.y + (r.h - 12.0) / 2.0, 12.0, 12.0);
        let max = close.x - 6.0 - tx;
        let m = ui.text(
            [tx, r.y + r.h / 2.0 + 4.0],
            tab.title,
            &style(
                UiFont::System,
                if active {
                    Weight::Medium
                } else {
                    Weight::Regular
                },
            ),
            TextLayout {
                max_width: Some(max),
                overflow: Overflow::Ellipsis,
            },
        );
        assert!(
            m.width <= max + 0.5,
            "{} 超出 {max}: {}",
            tab.title,
            m.width
        );
        titles.push(Rect::new(tx, r.y, m.width, r.h));
        ui.icon(close, Icon::Close, TEXT);
        x += tab_w + 6.0;
    }
    ui.icon(Rect::new(x + 4.0, 12.0, 12.0, 12.0), Icon::Plus, TEXT);
    ui.icon(Rect::new(x + 24.0, 12.0, 12.0, 12.0), Icon::Dot, ACCENT);
    titles
}

#[test]
fn tab_bar_golden() {
    let mut r = renderer();
    let grid_rect = Rect::new(0.0, BAR, W, H - BAR);
    let grid = r.grid_size_for(grid_rect);
    let mut t = term(grid);
    t.advance("$ echo 中文\r\n中文".as_bytes(), Instant::now());
    let mut snap = RenderSnapshot::default();
    let mut pane = PaneView::default();
    let mut ui = UiList::new(r.text_measurer());
    let titles = tab_bar(&mut ui);

    let now = Instant::now();
    // 冷字形可能先交给 worker：一直出帧直到画完
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        t.snapshot(&mut snap);
        let mut frame = r.begin_frame_at(now);
        frame.pane(&mut pane, &mut snap, grid_rect);
        frame.ui(&mut ui);
        match frame.present() {
            FrameOutcome::Presented(_) => break,
            FrameOutcome::NeedsRedraw(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            other => panic!("没有画完: {other:?}"),
        }
    }
    let (_, _, img) = r.read_offscreen().unwrap();
    save("tab_bar.png", &img);

    // tab 栏背景、细线恰好 1 物理像素
    assert_eq!(px(&img, 2.0, 2.0), BAR_BG);
    let rule_y = ((BAR - 1.0) as f64 * SCALE) as usize;
    let at = |y: usize| {
        let i = (y * (W as f64 * SCALE) as usize + 4) * 4;
        Rgba::new(img[i], img[i + 1], img[i + 2], 255)
    };
    assert_eq!(at(rule_y), RULE);
    assert_ne!(at(rule_y + 1), RULE);
    assert_ne!(at(rule_y - 1), RULE);
    // 三个标题都有墨迹：中文目录名、✳、盲文 spinner 都要靠回退画出来
    for (i, t) in titles.iter().enumerate() {
        let bg = if i == 1 { TAB_BG } else { BAR_BG };
        let first = Rect::new(t.x, t.y + 4.0, 10.0, t.h - 8.0);
        assert!(
            ink(&img, first, Rgba { a: 255, ..bg }) > 20,
            "第 {i} 个标题开头没有墨迹"
        );
    }
    let zh = r
        .measure_text(
            "zsh — ~/",
            &style(UiFont::System, Weight::Regular),
            TextLayout::default(),
        )
        .width;
    let cjk = Rect::new(titles[0].x + zh, titles[0].y + 4.0, 20.0, titles[0].h - 8.0);
    assert!(ink(&img, cjk, BAR_BG) > 40, "中文目录名没画出来");
    // 网格从 tab 栏下面开始
    let below = Rect::new(4.0, BAR + 4.0, 60.0, 16.0);
    assert!(
        ink(&img, below, Rgba::rgb(0, 0, 0)) > 20,
        "网格没有画在 tab 栏下面"
    );
    // 有 spinner，就要定时唤醒；间隔是 1/8 秒
    let wake = r.next_wakeup().expect("有动画时 next_wakeup 不能是 None");
    assert!(wake > now && wake <= now + Duration::from_millis(126));

    // 去掉 spinner，空闲时不再唤醒
    ui.animated().clear();
    let mut frame = r.begin_frame_at(now);
    frame.ui(&mut ui);
    frame.present();
    assert!(r.next_wakeup().is_none());
}

#[test]
fn spinner_advances_with_clock_only_in_animated_list() {
    let mut r = renderer();
    let mut ui = UiList::new(r.text_measurer());
    let rect = Rect::new(20.0, 20.0, 40.0, 40.0);
    ui.animated().icon(rect, Icon::Spinner, ACCENT);
    let t0 = Instant::now();
    let shot = |r: &mut Renderer, ui: &mut UiList, t: Instant| {
        let mut f = r.begin_frame_at(t);
        f.ui(ui);
        f.present();
        r.read_offscreen().unwrap().2
    };
    let a = shot(&mut r, &mut ui, t0);
    let b = shot(&mut r, &mut ui, t0 + Duration::from_millis(10));
    let c = shot(&mut r, &mut ui, t0 + Duration::from_millis(400));
    assert_eq!(a, b, "8 fps：同一个 1/8 秒内画面不变");
    assert_ne!(a, c, "时间推进后 spinner 要转");
    assert!(ink(&a, rect, Rgba::rgb(0, 0, 0)) > 100);
}

#[test]
fn measure_text_matches_drawn_width_and_works_without_frame() {
    let r = renderer();
    let st = style(UiFont::System, Weight::Regular);
    let full = r.measure_text("⠋ cargo build --release", &st, TextLayout::default());
    let cut = r.measure_text(
        "⠋ cargo build --release",
        &st,
        TextLayout {
            max_width: Some(60.0),
            overflow: Overflow::Ellipsis,
        },
    );
    assert!(!full.truncated && cut.truncated);
    assert!(cut.width <= 60.0 && cut.width > 30.0, "{cut:?}");
    let mut ui = UiList::new(r.text_measurer());
    let drawn = ui.text(
        [0.0, 20.0],
        "⠋ cargo build --release",
        &st,
        TextLayout {
            max_width: Some(60.0),
            overflow: Overflow::Ellipsis,
        },
    );
    assert_eq!(drawn, cut);
}

#[test]
fn dropped_frame_keeps_absorbed_update() {
    let mut r = renderer();
    let rect = r.window_rect();
    let mut t = term(r.grid_size_for(rect));
    let mut snap = RenderSnapshot::default();
    let mut pane = PaneView::default();
    t.snapshot(&mut snap);
    r.render(&mut pane, &mut snap);
    let (_, _, empty) = r.read_offscreen().unwrap();

    t.advance(b"hello", Instant::now());
    t.snapshot(&mut snap);
    {
        let mut frame = r.begin_frame();
        frame.pane(&mut pane, &mut snap, rect);
        // 不调 present 就丢弃
    }
    assert!(snap.damage.is_empty(), "pane() 已经吸收并清掉了 damage");

    // 下一帧没有新变化，也要画出 hello
    t.snapshot(&mut snap);
    snap.damage.clear();
    let mut frame = r.begin_frame();
    frame.pane(&mut pane, &mut snap, rect);
    frame.present();
    let (_, _, img) = r.read_offscreen().unwrap();
    assert_ne!(img, empty, "drop 掉的那一帧的更新丢了");
    let line = Rect::new(4.0, 4.0, 40.0, 12.0);
    assert!(ink(&img, line, Rgba::rgb(0, 0, 0)) > 50);
}

/// 过去的 deadline 要照常返回（app 立刻重画，spinner 才不会停）；只有遮挡期间返回 None
#[test]
fn next_wakeup_survives_expiry_and_stops_when_occluded() {
    let mut r = renderer();
    let mut ui = UiList::new(r.text_measurer());
    ui.animated()
        .icon(Rect::new(0.0, 0.0, 12.0, 12.0), Icon::Spinner, ACCENT);
    let mut f = r.begin_frame();
    f.ui(&mut ui);
    f.present();
    assert!(r.next_wakeup().is_some());
    // 出帧之后过了 1/8 秒以上：deadline 已经过去，仍然要返回
    std::thread::sleep(Duration::from_millis(150));
    let wake = r
        .next_wakeup()
        .expect("过去的 deadline 也要返回，否则 spinner 会停住");
    assert!(wake <= Instant::now());
    r.set_occluded(true);
    assert!(r.next_wakeup().is_none(), "被遮挡时不应唤醒");
    r.set_occluded(false);
    assert!(r.next_wakeup().is_some());
    // 去掉 spinner 之后不再唤醒
    ui.animated().clear();
    let mut f = r.begin_frame();
    f.ui(&mut ui);
    f.present();
    assert!(r.next_wakeup().is_none());
}
