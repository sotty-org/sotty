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
            fallback: Vec::new(),
            cell_height: 1.0,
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
    save_sized(name, (W as f64 * SCALE) as usize, img);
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

/// spinner 是 8 根分开的辐条，从 12 点方向起顺时针数，最亮的一根是 head，往回依次变暗；时钟走
/// 1/8 秒，head 正好往前挪一根。12 pt 是 tab 上的实际大小，40 pt 放大了看渐暗。
#[test]
fn spinner_is_eight_spokes_and_the_brightest_steps_one_spoke() {
    let mut r = renderer();
    let t0 = Instant::now();
    for size in [12.0, 40.0] {
        let rect = Rect::new(20.0, 20.0, size, size);
        let mut ui = UiList::new(r.text_measurer());
        ui.rect(
            Rect::new(0.0, 0.0, W, H),
            RectStyle {
                fill: Some(BAR_BG),
                ..Default::default()
            },
        );
        ui.animated().icon(rect, Icon::Spinner, TEXT);
        let mut heads = Vec::new();
        for k in 0..3u32 {
            let mut f = r.begin_frame_at(t0 + Duration::from_millis(125) * k);
            f.ui(&mut ui);
            assert!(matches!(f.present(), FrameOutcome::Presented(_)));
            let (_, _, img) = r.read_offscreen().unwrap();
            save(&format!("spinner_{size}pt_{k}.png"), &img);
            let spokes = spokes(&img, rect);
            assert_eq!(
                spokes.len(),
                8,
                "{size} pt: 要有 8 根分开的辐条，量到 {spokes:?}"
            );
            // 加权中心落在辐条的轴上，两侧对称、都有抗锯齿。shader 里按角度取最近那根时用 floor
            // 而不是 round，每根只画出顺时针那一半，中心偏 1°（40 pt）到 4°（12 pt）。
            for (i, &(at, _)) in spokes.iter().enumerate() {
                assert!(
                    (at - i as f32 * 45.0).abs() < 0.5,
                    "{size} pt: 第 {i} 根不对称或者不在 {}°: {spokes:?}",
                    i * 45
                );
            }
            let head = (0..8).max_by_key(|&i| spokes[i].1).unwrap();
            if size > 20.0 {
                // 从 head 往回数，一根比一根暗
                for back in 1..8 {
                    let (newer, older) = ((head + 8 - back + 1) % 8, (head + 8 - back) % 8);
                    assert!(
                        spokes[older].1 < spokes[newer].1,
                        "{size} pt: 第 {older} 根不比第 {newer} 根暗: {spokes:?}"
                    );
                }
            }
            heads.push(head);
        }
        for w in heads.windows(2) {
            assert_eq!(
                w[1],
                (w[0] + 1) % 8,
                "{size} pt: head 每 1/8 秒挪一根: {heads:?}"
            );
        }
    }
}

/// 沿 `rect` 内切圆半径 0.72 倍的圆一圈采样，和背景 [`BAR_BG`] 差得多的连成一段算一根辐条。
/// 返回每根的（按墨的深浅加权的中心角度，从 12 点方向顺时针，度；最亮处和背景差多少），按角度
/// 排好。
fn spokes(img: &[u8], rect: Rect) -> Vec<(f32, u32)> {
    let s = SCALE as f32;
    let (cx, cy) = ((rect.x + rect.w / 2.0) * s, (rect.y + rect.h / 2.0) * s);
    let radius = rect.w / 2.0 * s * 0.72;
    const STEPS: usize = 720;
    let samples: Vec<u32> = (0..STEPS)
        .map(|k| {
            let a = k as f32 / STEPS as f32 * std::f32::consts::TAU;
            let (x, y) = (cx + radius * a.sin(), cy - radius * a.cos());
            let i = (y as usize * (W * s) as usize + x as usize) * 4;
            [BAR_BG.r, BAR_BG.g, BAR_BG.b]
                .iter()
                .zip(&img[i..i + 3])
                .map(|(a, b)| u32::from(a.abs_diff(*b)))
                .sum()
        })
        .collect();
    let inked = |k: usize| samples[k % STEPS] > 30;
    // 从一个空白处开始转一圈，避免把跨过 0° 的那根切成两段
    let Some(start) = (0..STEPS).find(|&k| !inked(k)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut k = start;
    while k < start + STEPS {
        if !inked(k) {
            k += 1;
            continue;
        }
        let first = k;
        while k < start + STEPS && inked(k) {
            k += 1;
        }
        // 按墨的深浅加权的中心：辐条两侧对称时落在辐条的轴上
        let weight: u32 = (first..k).map(|k| samples[k % STEPS]).sum();
        let mid = (first..k)
            .map(|k| k as f32 * samples[k % STEPS] as f32)
            .sum::<f32>()
            / weight as f32
            / STEPS as f32
            * 360.0;
        let peak = (first..k).map(|k| samples[k % STEPS]).max().unwrap();
        out.push((mid % 360.0, peak));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    // 12 点方向那根中心可能落在 359° 附近：排到最前面
    if let Some(&(last, peak)) = out.last()
        && last > 337.5
    {
        out.pop();
        out.insert(0, (last - 360.0, peak));
    }
    out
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

/// 一排 12 pt 图标（和 tab 栏一样大），按给定 scale 离屏画出来。返回 (宽, 高, RGBA, 每个图标的物理像素矩形)。
fn icon_row(scale: f64) -> (usize, usize, Vec<u8>, Vec<[usize; 4]>) {
    const ICONS: [Icon; 6] = [
        Icon::Close,
        Icon::Plus,
        Icon::Chevron,
        Icon::Dot,
        Icon::Warning,
        Icon::Check,
    ];
    icons_drawn(scale, &ICONS)
}

/// 把 `icons` 排成一排画出来，返回值同 [`icon_row`]。
fn icons_drawn(scale: f64, icons: &[Icon]) -> (usize, usize, Vec<u8>, Vec<[usize; 4]>) {
    let (w, h) = (icons.len() as f32 * 20.0 + 4.0, 24.0);
    let (pw, ph) = ((w as f64 * scale) as u32, (h as f64 * scale) as u32);
    let mut r = Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        (pw, ph),
        scale,
        RenderConfig::default(),
        Arc::new(|| {}),
    )
    .unwrap();
    let colors = r.theme().ui.clone();
    let mut ui = UiList::new(r.text_measurer());
    ui.rect(
        Rect::new(0.0, 0.0, w, h),
        RectStyle {
            fill: Some(colors.tab_bar_bg),
            ..Default::default()
        },
    );
    let s = scale as f32;
    let mut rects = Vec::new();
    for (i, &icon) in icons.iter().enumerate() {
        let rect = Rect::new(8.0 + i as f32 * 20.0, 6.0, 12.0, 12.0);
        ui.icon(rect, icon, colors.text_dim);
        rects.push([
            (rect.x * s) as usize,
            (rect.y * s) as usize,
            (rect.w * s) as usize,
            (rect.h * s) as usize,
        ]);
    }
    let mut frame = r.begin_frame_at(Instant::now());
    frame.ui(&mut ui);
    assert!(matches!(frame.present(), FrameOutcome::Presented(_)));
    let (_, _, img) = r.read_offscreen().unwrap();
    (pw as usize, ph as usize, img, rects)
}

/// 和 `tests/golden/` 里的参考图逐像素比较（每通道容差 2，不同 GPU 的抗锯齿可能差一点）。
/// 设置 `KELP_UPDATE_GOLDEN=1` 时重写参考图。
fn golden(name: &str, w: usize, h: usize, img: &[u8]) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("KELP_UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut enc = png::Encoder::new(
            std::io::BufWriter::new(std::fs::File::create(&path).unwrap()),
            w as u32,
            h as u32,
        );
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(img).unwrap();
        return;
    }
    let file = std::fs::File::open(&path).unwrap_or_else(|_| {
        panic!(
            "缺少参考图 {}，用 KELP_UPDATE_GOLDEN=1 生成",
            path.display()
        )
    });
    let mut dec = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .unwrap();
    let mut want = vec![0; dec.output_buffer_size().unwrap()];
    let info = dec.next_frame(&mut want).unwrap();
    assert_eq!(
        (info.width as usize, info.height as usize),
        (w, h),
        "{name} 尺寸变了"
    );
    let bad = img
        .chunks(4)
        .zip(want.chunks(4))
        .filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 2))
        .count();
    assert_eq!(bad, 0, "{name} 有 {bad} 个像素和参考图不同");
}

/// tab 栏用的图标在 1x 和 2x 下都和参考图一致。
#[test]
fn icons_match_the_golden_images_at_1x_and_2x() {
    for (scale, name) in [(1.0, "icons_1x.png"), (2.0, "icons_2x.png")] {
        let (w, _, img, _) = icon_row(scale);
        save_sized(name, w, &img);
        golden(name, w, img.len() / 4 / w, &img);
    }
}

/// 勾：底点偏左，右边那一笔比左边高，看得出是勾而不是 V 或者叉。
#[test]
fn check_icon_is_a_tick_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, rects) = icons_drawn(scale, &[Icon::Check]);
        let theme = RenderConfig::default().theme.ui;
        let [x0, y0, iw, ih] = rects[0];
        let inked = |x: usize, y: usize| {
            let i = (y * w + x) * 4;
            Rgba::new(img[i], img[i + 1], img[i + 2], 255) != theme.tab_bar_bg
        };
        // 每一列墨迹最上面的一行
        let tops: Vec<(usize, usize)> = (x0..x0 + iw)
            .filter_map(|x| (y0..y0 + ih).find(|&y| inked(x, y)).map(|y| (x, y)))
            .collect();
        assert!(tops.len() >= iw / 2, "{scale}x 勾几乎没画出来: {tops:?}");
        let (bottom_x, _) = *tops.iter().max_by_key(|&&(_, y)| y).unwrap();
        let (left, right) = (tops[0], *tops.last().unwrap());
        assert!(bottom_x < x0 + iw / 2, "{scale}x 底点不在左半边: {tops:?}");
        assert!(right.1 < left.1, "{scale}x 右边那一笔不比左边高: {tops:?}");
    }
}

/// 放大和还原：两个斜箭头在右上、左下，关于中心对称。放大的箭头头在外角，还原的在中心旁边：
/// 右上象限里墨点沿对角线的平均位置偏向箭头头，两个图标正好相反。
#[test]
fn zoom_icons_point_out_and_in_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, rects) = icons_drawn(scale, &[Icon::Expand, Icon::Collapse]);
        let name = format!("zoom_icons_{scale}x.png");
        save_sized(&name, w, &img);
        golden(&name, w, img.len() / 4 / w, &img);
        let bg = RenderConfig::default().theme.ui.tab_bar_bg;
        let inked = |x: usize, y: usize| {
            let i = (y * w + x) * 4;
            let p = [img[i], img[i + 1], img[i + 2]];
            p.iter()
                .zip([bg.r, bg.g, bg.b])
                .any(|(a, b)| a.abs_diff(b) > 24)
        };
        for (&[x0, y0, iw, ih], icon) in rects.iter().zip(["Expand", "Collapse"]) {
            let at = |x: usize, y: usize| inked(x0 + x, y0 + y);
            let (cx, cy) = (iw / 2, ih / 2);
            for y in 0..ih {
                for x in 0..iw {
                    let mirror = at(iw - 1 - x, ih - 1 - y);
                    assert_eq!(at(x, y), mirror, "{scale}x {icon} 在 ({x}, {y}) 不中心对称");
                    if (x < cx) == (y < cy) {
                        assert!(!at(x, y), "{scale}x {icon} 左上或右下有墨迹: ({x}, {y})");
                    }
                }
            }
            // 右上象限里每个墨点沿对角线离中心多远：箭头头那一端墨多，平均值偏向头
            let t: Vec<f32> = (0..cy)
                .flat_map(|y| (cx..iw).map(move |x| (x, y)))
                .filter(|&(x, y)| at(x, y))
                .map(|(x, y)| (x - cx) as f32 + (cy - 1 - y) as f32)
                .collect();
            let (lo, hi) = t
                .iter()
                .fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
            let mean = t.iter().sum::<f32>() / t.len() as f32;
            let outward = icon == "Expand";
            assert_eq!(
                mean > (lo + hi) / 2.0,
                outward,
                "{scale}x {icon} 墨点离中心 {lo}–{hi}，平均 {mean}"
            );
        }
    }
}

/// 还原的两个箭头尖都在中心旁边，中间要留一段空（尖离中心至少一个线宽，`max(k * 0.25, sw)`）：
/// 墨迹按 8 邻接分成两块，一个箭头一块。1x 时线宽比 k / 4 宽，最容易粘在一起
#[test]
fn collapse_arrow_tips_do_not_touch_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, rects) = icons_drawn(scale, &[Icon::Collapse]);
        let bg = RenderConfig::default().theme.ui.tab_bar_bg;
        let [x0, y0, iw, ih] = rects[0];
        let inked = |x: usize, y: usize| {
            let i = ((y0 + y) * w + x0 + x) * 4;
            [img[i], img[i + 1], img[i + 2]]
                .iter()
                .zip([bg.r, bg.g, bg.b])
                .any(|(a, b)| a.abs_diff(b) > 24)
        };
        let mut seen = vec![false; iw * ih];
        let mut pieces = 0;
        for start in 0..iw * ih {
            if seen[start] || !inked(start % iw, start / iw) {
                continue;
            }
            pieces += 1;
            let mut stack = vec![start];
            seen[start] = true;
            while let Some(i) = stack.pop() {
                let (x, y) = ((i % iw) as isize, (i / iw) as isize);
                for (dx, dy) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (dx, dy))) {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= iw as isize || ny >= ih as isize {
                        continue;
                    }
                    let j = ny as usize * iw + nx as usize;
                    if !seen[j] && inked(nx as usize, ny as usize) {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        assert_eq!(pieces, 2, "{scale}x 还原的墨迹分成 {pieces} 块");
    }
}

/// 一个图标的墨迹：和 tab 栏底色差得明显的像素，`[y][x]`
fn icon_ink(w: usize, img: &[u8], [x0, y0, iw, ih]: [usize; 4]) -> Vec<Vec<bool>> {
    let bg = RenderConfig::default().theme.ui.tab_bar_bg;
    (0..ih)
        .map(|y| {
            (0..iw)
                .map(|x| {
                    let i = ((y0 + y) * w + x0 + x) * 4;
                    [img[i], img[i + 1], img[i + 2]]
                        .iter()
                        .zip([bg.r, bg.g, bg.b])
                        .any(|(a, b)| a.abs_diff(b) > 24)
                })
                .collect()
        })
        .collect()
}

/// 侧栏组标题的两个图标（举起的手、朝右的箭头）在 1x 和 2x 下都和参考图一致
#[test]
fn group_icons_match_the_golden_images_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, _) = icons_drawn(scale, &[Icon::Hand, Icon::ChevronRight]);
        let name = format!("group_icons_{scale}x.png");
        save_sized(&name, w, &img);
        golden(&name, w, img.len() / 4 / w, &img);
    }
}

/// 按文件夹分组时组标题上的文件夹（和折叠箭头放在一起）在 1x 和 2x 下都和参考图一致
#[test]
fn folder_icon_matches_the_golden_images_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, _) = icons_drawn(scale, &[Icon::Chevron, Icon::Folder]);
        let name = format!("folder_icon_{scale}x.png");
        save_sized(&name, w, &img);
        golden(&name, w, img.len() / 4 / w, &img);
    }
}

/// 文件夹：是轮廓不是实心的；最上面的墨迹（标签）只在左半边，右边的上沿低一截；底边横跨大半个
/// 图标；左右不对称
#[test]
fn folder_is_an_outline_with_a_tab_on_the_top_left_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, rects) = icons_drawn(scale, &[Icon::Folder]);
        let ink = icon_ink(w, &img, rects[0]);
        let n = rects[0][2];
        let rows: Vec<Vec<usize>> = ink
            .iter()
            .map(|row| (0..n).filter(|&x| row[x]).collect())
            .collect();
        let top = rows.iter().position(|r| !r.is_empty()).expect("没画出来");
        let bottom = rows.iter().rposition(|r| !r.is_empty()).unwrap();
        assert!(
            rows[top].iter().all(|&x| x < n / 2),
            "{scale}x 最上面一行（第 {top} 行）的墨迹 {:?} 不只在左半边",
            rows[top]
        );
        // 右边那列（右边线）最上面的墨迹比标签低
        let right = (0..n).rev().find(|&x| ink.iter().any(|r| r[x])).unwrap();
        let right_top = (0..n).find(|&y| ink[y][right]).unwrap();
        assert!(
            right_top as f64 >= top as f64 + scale,
            "{scale}x 右边从第 {right_top} 行开始，标签在第 {top} 行，没有高出一截"
        );
        let span = |y: usize| rows[y].last().map_or(0, |&l| l - rows[y][0] + 1);
        assert!(
            span(bottom) * 3 >= n * 2,
            "{scale}x 底边只有 {} 像素宽",
            span(bottom)
        );
        // 轮廓：中间（12 格里的 (5, 6)–(7, 8)，离每条边都有两格多）是空的
        let k = n / 12;
        for (x, y) in (5 * k..7 * k).flat_map(|x| (6 * k..8 * k).map(move |y| (x, y))) {
            assert!(!ink[y][x], "{scale}x 中间 ({x}, {y}) 有墨迹，像实心的");
        }
        // 上下也不能太扁：高至少是宽的 0.6
        let width = right + 1 - (0..n).find(|&x| ink.iter().any(|r| r[x])).unwrap();
        assert!(
            (bottom + 1 - top) * 10 >= width * 6,
            "{scale}x 高 {} 宽 {width}",
            bottom + 1 - top
        );
    }
}

/// tab 上的响铃标记（实心喇叭加一道声波）在 1x 和 2x 下都和参考图一致，和同一格里的圆点放在一起
#[test]
fn speaker_icon_matches_the_golden_images_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, _) = icons_drawn(scale, &[Icon::Dot, Icon::Speaker]);
        let name = format!("speaker_icon_{scale}x.png");
        save_sized(&name, w, &img);
        golden(&name, w, img.len() / 4 / w, &img);
    }
}

/// 喇叭：中间那一行是两段分开的墨迹，左边一段是实心的喇叭（从左边三分之一里起，没有空心），
/// 右边一段是声波，在右边三分之一里；喇叭口比左边的方块高，最上面的墨迹在喇叭口，不在声波上
#[test]
fn speaker_is_solid_and_faces_right_with_one_wave_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, rects) = icons_drawn(scale, &[Icon::Speaker]);
        let ink = icon_ink(w, &img, rects[0]);
        let n = rects[0][2];
        let k = n / 12;
        let row = &ink[6 * k];
        let runs: Vec<(usize, usize)> = (0..n)
            .filter(|&x| row[x] && (x == 0 || !row[x - 1]))
            .map(|x0| (x0, (x0..n).find(|&x| !row[x]).unwrap_or(n)))
            .collect();
        let [(b0, b1), (w0, _)] = runs[..] else {
            panic!("{scale}x 中间一行的墨迹 {runs:?} 不是喇叭和声波两段");
        };
        assert!(b0 < n / 3, "{scale}x 喇叭从第 {b0} 列起");
        assert!(
            b1 - b0 >= 5 * k,
            "{scale}x 喇叭这一段只有 {} 列，不像实心的",
            b1 - b0
        );
        assert!(w0 >= 2 * n / 3, "{scale}x 声波从第 {w0} 列起");
        let column = |x: usize| (0..n).filter(|&y| ink[y][x]).count();
        assert!(
            column(5 * k) > column(2 * k) + 2 * k,
            "{scale}x 喇叭口 {} 行，方块 {} 行",
            column(5 * k),
            column(2 * k)
        );
        let top = (0..n).find(|&y| ink[y].iter().any(|&i| i)).unwrap();
        assert!(
            (0..n).filter(|&x| ink[top][x]).all(|x| x < 7 * k),
            "{scale}x 最上面一行（第 {top} 行）的墨迹在声波上"
        );
    }
}

/// 角落里的重启按钮（顺时针的圆箭头）在 1x 和 2x 下都和参考图一致
#[test]
fn restart_icon_matches_the_golden_images_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, _) = icons_drawn(scale, &[Icon::Restart]);
        let name = format!("restart_icon_{scale}x.png");
        save_sized(&name, w, &img);
        golden(&name, w, img.len() / 4 / w, &img);
    }
}

/// 重启：一圈圆弧，左右两边都有墨迹；右上方有缺口；圆弧在顶端收成朝右的箭头，上半部分最靠右的
/// 墨迹是箭头尖，在箭头两翼之间那一行，不在翼梢上
#[test]
fn restart_is_a_clockwise_arrow_open_at_the_top_right_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, rects) = icons_drawn(scale, &[Icon::Restart]);
        let ink = icon_ink(w, &img, rects[0]);
        let n = rects[0][2];
        let k = n / 12;
        let row = &ink[6 * k];
        assert!((0..3 * k).any(|x| row[x]), "{scale}x 左边没有圆弧");
        assert!((9 * k..n).any(|x| row[x]), "{scale}x 右边没有圆弧");
        assert!(
            (0..n).any(|x| ink[n - 1 - k][x] || ink[n - 2 * k][x]),
            "{scale}x 下边没有圆弧"
        );
        let gap = (8 * k + k / 2..10 * k).flat_map(|x| (2 * k..3 * k + k / 2).map(move |y| (x, y)));
        for (x, y) in gap {
            assert!(!ink[y][x], "{scale}x 右上 ({x}, {y}) 有墨迹，没有缺口");
        }
        let ink = &ink;
        let (tip_x, tip_y) = (0..4 * k)
            .flat_map(|y| (0..n).filter(move |&x| ink[y][x]).map(move |x| (x, y)))
            .max_by_key(|&(x, y)| (x, std::cmp::Reverse(y.abs_diff(2 * k))))
            .expect("上半部分没有墨迹");
        assert!(tip_x >= 7 * k, "{scale}x 箭头尖在第 {tip_x} 列");
        assert!(
            (k..=5 * k / 2).contains(&tip_y),
            "{scale}x 最靠右的墨迹在第 {tip_y} 行，不在箭头尖上"
        );
    }
}

/// 角落里的共享图标（手机轮廓）在 1x 和 2x 下都和参考图一致，和重启按钮放在一起比大小
#[test]
fn phone_icon_matches_the_golden_images_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, _) = icons_drawn(scale, &[Icon::Restart, Icon::Phone]);
        let name = format!("phone_icon_{scale}x.png");
        save_sized(&name, w, &img);
        golden(&name, w, img.len() / 4 / w, &img);
    }
}

/// 手机：竖着的轮廓，比宽高得多，左右对称；中间那一行只有左右两条边，中间是空的；靠下有一道
/// 短横线，它和底边之间（2x 下）留着空
#[test]
fn phone_is_a_tall_outline_with_a_bar_near_the_bottom_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, rects) = icons_drawn(scale, &[Icon::Phone]);
        let ink = icon_ink(w, &img, rects[0]);
        let n = rects[0][2];
        let k = n / 12;
        let cols: Vec<usize> = (0..n).filter(|&x| ink.iter().any(|r| r[x])).collect();
        let rows: Vec<usize> = (0..n).filter(|&y| ink[y].iter().any(|&i| i)).collect();
        let (Some(&left), Some(&right)) = (cols.first(), cols.last()) else {
            panic!("{scale}x 没画出来");
        };
        let (top, bottom) = (rows[0], *rows.last().unwrap());
        let (width, height) = (right + 1 - left, bottom + 1 - top);
        assert!(height * 10 >= width * 14, "{scale}x 高 {height} 宽 {width}");
        assert!(
            left.abs_diff(n - 1 - right) <= 1,
            "{scale}x 左边从第 {left} 列起，右边到第 {right} 列"
        );
        // 中间一行：两段墨迹，各在一边
        let row = &ink[6 * k];
        let runs = (0..n)
            .filter(|&x| row[x] && (x == 0 || !row[x - 1]))
            .count();
        assert_eq!(runs, 2, "{scale}x 中间一行不是左右两条边");
        for (x, y) in (5 * k..7 * k).flat_map(|x| (3 * k..7 * k).map(move |y| (x, y))) {
            assert!(!ink[y][x], "{scale}x 中间 ({x}, {y}) 有墨迹，像实心的");
        }
        // 横线：正中那一列，第 8.5 格附近有墨迹，往下到底边之间断开
        let mid = 6 * k;
        let bar = (8 * k..9 * k).find(|&y| ink[y][mid]);
        let Some(bar) = bar else {
            panic!("{scale}x 没有横线");
        };
        let bar_w = (0..n).filter(|&x| ink[bar][x]).count();
        assert!(bar_w < width, "{scale}x 横线和两边连着了");
        if scale >= 2.0 {
            assert!(
                (bar..bottom).any(|y| !ink[y][mid]),
                "{scale}x 横线和底边连在一起"
            );
        }
    }
}

/// 朝右的箭头就是朝下的转 -90°：右箭头的 (x, y) 等于下箭头的 (n - 1 - y, x)
#[test]
fn chevron_right_is_the_chevron_turned_a_quarter_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, rects) = icons_drawn(scale, &[Icon::Chevron, Icon::ChevronRight]);
        let [down, right] = [rects[0], rects[1]];
        let n = down[2];
        let at = |[x0, y0, ..]: [usize; 4], x: usize, y: usize| {
            let i = ((y0 + y) * w + x0 + x) * 4;
            [img[i], img[i + 1], img[i + 2]]
        };
        let mut ink = 0;
        for y in 0..n {
            for x in 0..n {
                let (a, b) = (at(right, x, y), at(down, n - 1 - y, x));
                assert!(
                    a.iter().zip(b).all(|(p, q)| p.abs_diff(q) <= 2),
                    "{scale}x ({x}, {y})：右箭头 {a:?}，转过来的下箭头 {b:?}"
                );
                ink += icon_ink(w, &img, right)[y][x] as usize;
            }
        }
        assert!(ink >= n, "{scale}x 右箭头几乎没画出来");
        // 尖朝右：最右边那列墨迹在中间那一行附近
        let cols = icon_ink(w, &img, right);
        let last = (0..n).rev().find(|&x| (0..n).any(|y| cols[y][x])).unwrap();
        let rows: Vec<usize> = (0..n).filter(|&y| cols[y][last]).collect();
        assert!(
            rows.iter().all(|&y| y.abs_diff(n / 2) <= n / 6 + 1),
            "{scale}x 尖不在右边中间：第 {last} 列的墨迹在 {rows:?} 行"
        );
    }
}

/// 举起的手：指尖在上面，拇指在左下，是线条不是实心的一块，和出错的三角形状不一样（三角左右对称）
#[test]
fn hand_has_fingers_on_top_and_the_thumb_lower_left_at_1x_and_2x() {
    for scale in [1.0, 2.0] {
        let (w, _, img, rects) = icons_drawn(scale, &[Icon::Hand, Icon::Warning]);
        let (hand, warning) = (icon_ink(w, &img, rects[0]), icon_ink(w, &img, rects[1]));
        let n = rects[0][2];
        let pts: Vec<(usize, usize)> = (0..n)
            .flat_map(|y| (0..n).map(move |x| (x, y)))
            .filter(|&(x, y)| hand[y][x])
            .collect();
        assert!(pts.len() >= n * 2, "{scale}x 手几乎没画出来");
        let top = pts.iter().map(|p| p.1).min().unwrap();
        let left = pts.iter().map(|p| p.0).min().unwrap();
        assert!(
            top < n / 4,
            "{scale}x 最上面的墨迹在第 {top} 行，指尖不够高"
        );
        // 最左边的墨迹是拇指，在下半截
        let thumb: Vec<usize> = pts.iter().filter(|p| p.0 == left).map(|p| p.1).collect();
        assert!(
            thumb.iter().all(|&y| y >= n / 2),
            "{scale}x 最左边的墨迹在 {thumb:?} 行，拇指不在左下"
        );
        // 2x 下指尖那几行看得出分开的手指：指缝不到 1 px，抗锯齿以后是灰的，按线条最亮处的 60%
        // 算墨迹，最上面那根两边至少三段。1x 时一根手指 1.5 px 宽，糊在一起，不查
        if scale == 2.0 {
            let [x0, y0, ..] = rects[0];
            let bg = RenderConfig::default().theme.ui.tab_bar_bg;
            let diff = |x: usize, y: usize| {
                let i = ((y0 + y) * w + x0 + x) * 4;
                [img[i], img[i + 1], img[i + 2]]
                    .iter()
                    .zip([bg.r, bg.g, bg.b])
                    .map(|(a, b)| a.abs_diff(b) as u32)
                    .sum::<u32>()
            };
            let peak = (0..n * n).map(|i| diff(i % n, i / n)).max().unwrap();
            let row = top + n / 4;
            let strong: Vec<bool> = (0..n).map(|x| diff(x, row) * 10 >= peak * 6).collect();
            let runs = (0..n)
                .filter(|&x| strong[x] && (x == 0 || !strong[x - 1]))
                .count();
            assert!(
                runs >= 3,
                "第 {row} 行只有 {runs} 段墨迹，手指糊成一片：{strong:?}"
            );
        }
        // 线条画：手掌中间（12 格里的 (6, 8)–(7, 9)，离每条线都有两格多）是空的
        let k = n / 12;
        for (x, y) in (6 * k..7 * k).flat_map(|x| (8 * k..9 * k).map(move |y| (x, y))) {
            assert!(!hand[y][x], "{scale}x 手掌中间 ({x}, {y}) 有墨迹，像实心的");
        }
        // 和出错的三角不撞形：三角左右对称，手不对称（拇指只在左边）。
        // 按图标中心镜像以后对不上的墨迹：手至少占八分之一，三角不到十分之一
        let lopsided = |ink: &Vec<Vec<bool>>| {
            let all = ink.iter().flatten().filter(|&&v| v).count();
            let off = (0..n)
                .flat_map(|y| (0..n).map(move |x| (x, y)))
                .filter(|&(x, y)| ink[y][x] && !ink[y][n - 1 - x])
                .count();
            (off, all)
        };
        let (off, all) = lopsided(&hand);
        assert!(off * 8 >= all, "{scale}x 手镜像以后只有 {off}/{all} 对不上");
        let (off, all) = lopsided(&warning);
        assert!(off * 10 < all, "{scale}x 三角镜像以后有 {off}/{all} 对不上");
    }
}

/// `measure` 只量不画：和 `text` 返回一样的尺寸，列表里不多出命令
#[test]
fn measure_returns_what_text_would_and_draws_nothing() {
    let r = renderer();
    let st = style(UiFont::System, Weight::Medium);
    let mut ui = UiList::new(r.text_measurer());
    for layout in [
        TextLayout::default(),
        TextLayout {
            max_width: Some(40.0),
            overflow: Overflow::Ellipsis,
        },
    ] {
        let m = ui.measure("Needs Attention 12", &st, layout);
        assert!(ui.is_empty(), "measure 往列表里加了命令");
        assert!(m.width > 0.0);
        assert_eq!(m, ui.text([0.0, 20.0], "Needs Attention 12", &st, layout));
        ui.clear();
    }
}

fn save_sized(name: &str, w: usize, img: &[u8]) {
    let Some(dir) = std::env::var_os("KELP_SCREENSHOT_DIR") else {
        return;
    };
    let path = std::path::Path::new(&dir).join(name);
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(&path).unwrap()),
        w as u32,
        (img.len() / 4 / w) as u32,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(img).unwrap();
    eprintln!("截图: {}", path.display());
}

/// 复查：配置热重载换字体时，网格和 UI 文字都要换，已经交出去的测量器也跟着换
#[test]
fn set_font_switches_grid_and_ui_text() {
    let mut r = renderer();
    let measurer = r.text_measurer();
    let mono = style(UiFont::Mono, Weight::Regular);
    let width =
        |m: &kelp_render::ui::TextMeasurer| m.measure("iiii", &mono, TextLayout::default()).width;
    let before = (r.cell_metrics(), width(&measurer));
    // 比例字体当"等宽字体"：i 比 Menlo 窄得多，测量结果一定不同
    let font = FontConfig {
        family: "Helvetica".into(),
        fallback: vec!["No Such Font Kelp".into()],
        cell_height: 1.0,
        ..r.font_config().clone()
    };
    r.set_font(font.clone()).unwrap();
    assert_ne!(r.cell_metrics(), before.0, "网格度量没变");
    assert!(width(&measurer) < before.1 * 0.8, "UI 等宽文字没换字体");
    assert_eq!(r.missing_fonts(), ["No Such Font Kelp"]);
    // 相同的配置什么都不做
    let m = r.cell_metrics();
    r.set_font(font).unwrap();
    assert_eq!(r.cell_metrics(), m);
}
