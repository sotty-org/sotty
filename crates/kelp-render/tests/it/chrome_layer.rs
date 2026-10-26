//! tab 条和侧栏单独一层（`Renderer::add_chrome_layer`）的离屏测试。
//!
//! 主要的一条：网格层和 chrome 层按预乘 alpha 叠起来（Core Animation 叠 sublayer 的做法），要和
//! 以前在一层里接着画逐像素一样（差的只是 8 位取整），不透明和半透明背景、1x 和 2x 都比。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use kelp_render::ui::{
    Border, Icon, Rect, RectStyle, Rgba, TextLayout, TextStyle, UiFont, UiList, Weight,
};
use kelp_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, Layer, RenderConfig, Renderer,
};

const W: f32 = 420.0;
const H: f32 = 180.0;
/// 左侧栏，宽度不是整数，1x 和 2x 下右边缘都要取整
const SIDEBAR: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 150.5,
    h: H,
};

fn renderer(scale: f64, opacity: f32) -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 13.0,
            cell_height: 1.0,
            fallback: Vec::new(),
            language: None,
            thicken: false,
        },
        glyphs: GlyphConfig {
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
        background_opacity: opacity,
        ..Default::default()
    };
    Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        ((W as f64 * scale) as u32, (H as f64 * scale) as u32),
        scale,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap()
}

/// 网格层上的东西：一块横跨侧栏边缘的色块（chrome 层下面不是一片清屏色）
fn grid_ui(r: &Renderer) -> UiList {
    let mut ui = UiList::new(r.text_measurer());
    ui.rect(
        Rect::new(100.0, 40.0, 200.0, 60.0),
        RectStyle {
            fill: Some(Rgba::new(200, 60, 40, 255)),
            ..Default::default()
        },
    );
    ui
}

/// 右侧栏：左边缘不在整数位置，chrome 层的原点不是 0
const RIGHT: Rect = Rect {
    x: W - 150.5,
    y: 0.0,
    w: 150.5,
    h: H,
};

/// chrome 层上的东西，摆在 `bar` 里：半透明底色、带描边的圆角块、文字、图标、贴着边缘的分隔线
fn chrome_ui(r: &Renderer, bar: Rect) -> UiList {
    let x = bar.x;
    let mut ui = UiList::new(r.text_measurer());
    ui.rect(
        bar,
        RectStyle {
            fill: Some(Rgba::new(40, 44, 52, 200)),
            ..Default::default()
        },
    );
    ui.rect(
        Rect::new(x + 8.0, 36.0, 134.0, 28.0),
        RectStyle {
            fill: Some(Rgba::new(90, 140, 220, 160)),
            border: Some(Border {
                width: 1.0,
                color: Rgba::new(230, 230, 230, 120),
            }),
            radius: 6.0,
        },
    );
    // 裁剪框在 chrome 层里也要减去层的原点：框比文字窄，切掉文字的后半截
    ui.push_clip(Rect::new(x + 12.5, 40.0, 60.0, 20.0));
    ui.text(
        [x + 16.0, 55.0],
        "zsh — ~/项目",
        &TextStyle {
            font: UiFont::System,
            size_pt: 12.0,
            weight: Weight::Medium,
            color: Rgba::new(240, 240, 240, 255),
        },
        TextLayout::default(),
    );
    ui.pop_clip();
    ui.icon(
        Rect::new(x + 124.0, 44.0, 12.0, 12.0),
        Icon::Close,
        Rgba::new(220, 220, 220, 255),
    );
    ui.hairline(
        Rect::new(x + bar.w - 1.0, 0.0, 1.0, H),
        Rgba::new(255, 255, 255, 90),
    );
    ui
}

fn present(r: &mut Renderer, layer: Layer, ui: &mut UiList) {
    for _ in 0..20 {
        let mut f = r.begin_frame_on(layer);
        f.ui(ui);
        match f.present() {
            FrameOutcome::Presented(_) => return,
            FrameOutcome::NeedsRedraw(_) => std::thread::sleep(Duration::from_millis(5)),
            FrameOutcome::Skipped(why) => panic!("{layer:?} skipped: {why:?}"),
        }
    }
    panic!("{layer:?} 20 帧内没有画完");
}

/// 预乘 alpha 的 over：chrome 层（`top`，大小 `tw`×`th`）叠在网格层 `img` 的 (`x`, `y`) 上
fn over(img: &mut [u8], w: usize, top: &[u8], tw: usize, x: usize, y: usize) {
    for (row, line) in top.chunks(tw * 4).enumerate() {
        for (col, p) in line.chunks(4).enumerate() {
            let i = ((y + row) * w + x + col) * 4;
            let keep = 255 - u32::from(p[3]);
            for c in 0..4 {
                let under = u32::from(img[i + c]);
                img[i + c] = (u32::from(p[c]) + (under * keep + 127) / 255).min(255) as u8;
            }
        }
    }
}

#[test]
fn two_layers_composite_to_the_single_layer_frame() {
    for (scale, opacity, bar) in [1.0, 2.0]
        .into_iter()
        .flat_map(|s| [1.0, 0.75].map(|o| (s, o)))
        .flat_map(|(s, o)| [SIDEBAR, RIGHT].map(|b| (s, o, b)))
    {
        {
            let mut one = renderer(scale, opacity);
            let (mut g, mut c) = (grid_ui(&one), chrome_ui(&one, bar));
            for _ in 0..20 {
                let mut f = one.begin_frame();
                f.ui(&mut g);
                f.ui(&mut c);
                if let FrameOutcome::Presented(_) = f.present() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let (w, _, want) = one.read_offscreen().unwrap();

            let mut two = renderer(scale, opacity);
            two.add_chrome_layer().unwrap();
            assert!(two.set_chrome_rect(bar));
            let [x, y, cw, ch] = two.chrome_rect_px().unwrap();
            let px = |v: f32| (v as f64 * scale).round() as i32;
            assert_eq!(
                [x, y, cw, ch],
                [px(bar.x), 0, px(bar.x + bar.w) - px(bar.x), px(H)]
            );
            let (mut g, mut c) = (grid_ui(&two), chrome_ui(&two, bar));
            present(&mut two, Layer::Grid, &mut g);
            present(&mut two, Layer::Chrome, &mut c);
            let (_, _, mut got) = two.read_offscreen().unwrap();
            let (tw, th, top) = two.read_offscreen_of(Layer::Chrome).unwrap();
            assert_eq!((tw as i32, th as i32), (cw, ch));
            over(
                &mut got,
                w as usize,
                &top,
                tw as usize,
                x as usize,
                y as usize,
            );

            let bad: Vec<usize> = got
                .chunks(4)
                .zip(want.chunks(4))
                .enumerate()
                .filter(|(_, (a, b))| a.iter().zip(*b).any(|(p, q)| p.abs_diff(*q) > 2))
                .map(|(i, _)| i)
                .collect();
            assert!(
                bad.is_empty(),
                "{scale}x 不透明度 {opacity} {bar:?}：{} 个像素不同，第一个在 ({}, {})",
                bad.len(),
                bad[0] % w as usize,
                bad[0] / w as usize
            );
            // chrome 层确实画了东西（不是两边都空着蒙混过关）
            assert!(top.chunks(4).any(|p| p[3] > 0), "chrome 层是空的");
        }
    }
}

/// 只画一层时另一层不动：spinner 只在 chrome 层转时，网格层的内容原样留着，反过来也一样
#[test]
fn drawing_one_layer_leaves_the_other_alone() {
    let mut r = renderer(2.0, 1.0);
    r.add_chrome_layer().unwrap();
    r.set_chrome_rect(SIDEBAR);
    let (mut g, mut c) = (grid_ui(&r), chrome_ui(&r, SIDEBAR));
    present(&mut r, Layer::Grid, &mut g);
    present(&mut r, Layer::Chrome, &mut c);
    let grid = r.read_offscreen().unwrap();
    let chrome = r.read_offscreen_of(Layer::Chrome).unwrap();

    let mut empty = UiList::new(r.text_measurer());
    present(&mut r, Layer::Chrome, &mut empty);
    assert_eq!(r.read_offscreen().unwrap(), grid, "画 chrome 层动了网格层");
    let cleared = r.read_offscreen_of(Layer::Chrome).unwrap();
    assert!(cleared.2.iter().all(|&v| v == 0), "chrome 层没有清成全透明");

    present(&mut r, Layer::Chrome, &mut c);
    present(&mut r, Layer::Grid, &mut empty);
    assert_eq!(
        r.read_offscreen_of(Layer::Chrome).unwrap(),
        chrome,
        "画网格层动了 chrome 层"
    );
}

/// spinner 在 chrome 层上：到点的是 chrome 层，网格层不用醒；只画网格层不会把 chrome 层的
/// 动画时间清掉
#[test]
fn spinner_wakes_only_the_chrome_layer() {
    let mut r = renderer(2.0, 1.0);
    r.add_chrome_layer().unwrap();
    r.set_chrome_rect(SIDEBAR);
    let mut c = UiList::new(r.text_measurer());
    c.animated().icon(
        Rect::new(8.0, 8.0, 12.0, 12.0),
        Icon::Spinner,
        Rgba::rgb(80, 160, 255),
    );
    present(&mut r, Layer::Chrome, &mut c);
    let due = r.next_wakeup_of(Layer::Chrome).expect("spinner 要定时醒来");
    assert_eq!(r.next_wakeup_of(Layer::Grid), None);
    assert_eq!(r.next_wakeup(), Some(due));
    let mut g = grid_ui(&r);
    present(&mut r, Layer::Grid, &mut g);
    assert_eq!(r.next_wakeup_of(Layer::Chrome), Some(due));
    assert_eq!(r.next_wakeup_of(Layer::Grid), None);
    // spinner 没了：画过一帧以后不再醒
    let mut none = UiList::new(r.text_measurer());
    present(&mut r, Layer::Chrome, &mut none);
    assert_eq!(r.next_wakeup(), None);
}

/// 矩形按物理像素取整；同样的像素位置不算变；换 scale 时按逻辑矩形重算
#[test]
fn chrome_rect_snaps_to_pixels_and_follows_the_scale() {
    let mut r = renderer(2.0, 1.0);
    assert!(!r.set_chrome_rect(SIDEBAR), "没加 chrome 层时什么都不做");
    assert_eq!(r.chrome_rect_px(), None);
    r.add_chrome_layer().unwrap();
    assert!(r.add_chrome_layer().is_err(), "只能加一次");
    assert!(r.set_chrome_rect(Rect::new(10.2, 0.0, 100.3, 32.0)));
    assert_eq!(r.chrome_rect_px(), Some([20, 0, 201, 64]));
    assert!(
        !r.set_chrome_rect(Rect::new(10.24, 0.0, 100.28, 32.0)),
        "像素位置没变"
    );
    // 10.24 到 110.52：两条边各自取整
    r.set_scale_factor(1.0).unwrap();
    assert_eq!(r.chrome_rect_px(), Some([10, 0, 101, 32]));
    // 换 scale 后 chrome 层照样能画、大小跟着变
    let mut c = chrome_ui(&r, SIDEBAR);
    present(&mut r, Layer::Chrome, &mut c);
    let (w, h, _) = r.read_offscreen_of(Layer::Chrome).unwrap();
    assert_eq!((w, h), (101, 32));
}

/// drawable 按 64 px 的台阶取整、比矩形大：矩形里的内容 1:1 画在左上角（叠起来和一层画的一样，
/// 见上面的 `two_layers_composite_to_the_single_layer_frame`，那里的矩形也不是台阶的倍数），矩形
/// 外面多出来的右边和底边全透明，越过矩形画的东西也被裁掉
#[test]
fn the_rounded_up_drawable_is_clear_outside_the_rect() {
    let mut r = renderer(2.0, 1.0);
    r.add_chrome_layer().unwrap();
    r.set_chrome_rect(SIDEBAR);
    // 150.5×180 pt 是 301×360 px，取整到 320×384
    assert_eq!(r.chrome_rect_px(), Some([0, 0, 301, 360]));
    assert_eq!(r.chrome_drawable_px(), Some((320, 384)));
    let mut c = chrome_ui(&r, SIDEBAR);
    // 越过矩形的右边和底边
    c.rect(
        Rect::new(100.0, 150.0, 200.0, 100.0),
        RectStyle {
            fill: Some(Rgba::new(250, 250, 250, 255)),
            ..Default::default()
        },
    );
    present(&mut r, Layer::Chrome, &mut c);
    let (w, h, all) = r.read_chrome_drawable().unwrap();
    assert_eq!((w, h), (320, 384));
    let outside = all
        .chunks(4)
        .enumerate()
        .filter(|&(i, p)| (i % 320 >= 301 || i / 320 >= 360) && p != [0, 0, 0, 0])
        .count();
    assert_eq!(outside, 0, "矩形外面画上了东西");
    // 矩形里那块就是 read_offscreen_of 读到的，右下角那块越界的色块确实画到了矩形边上
    let (cw, ch, inside) = r.read_offscreen_of(Layer::Chrome).unwrap();
    assert_eq!((cw, ch), (301, 360));
    for y in 0..360 {
        assert_eq!(
            &inside[y * 301 * 4..(y + 1) * 301 * 4],
            &all[y * 320 * 4..(y * 320 + 301) * 4],
            "第 {y} 行"
        );
    }
    assert_eq!(&inside[(359 * 301 + 300) * 4..], [250, 250, 250, 255]);
}

/// 拖侧栏：宽度每次变 2 pt，drawable 只在跨过台阶时改大小；变窄要窄过一整个台阶才缩；在台阶边上
/// 来回拖不改
#[test]
fn dragging_the_sidebar_resizes_the_drawable_only_across_steps() {
    let mut r = renderer(2.0, 1.0);
    r.add_chrome_layer().unwrap();
    let bar = |w: f32| Rect::new(0.0, 0.0, w, H);
    r.set_chrome_rect(bar(220.0));
    assert_eq!(r.chrome_drawable_px(), Some((448, 384)));
    assert_eq!(r.chrome_resize_count(), Some(1));
    let mut sizes = vec![];
    // 220 到 260 pt（440 到 520 px）：跨过 448 和 512 各一次
    for w in (222..=260).step_by(2) {
        assert!(r.set_chrome_rect(bar(w as f32)));
        sizes.push(r.chrome_drawable_px().unwrap().0);
    }
    assert_eq!(r.chrome_drawable_px(), Some((576, 384)));
    assert_eq!(r.chrome_resize_count(), Some(3), "{sizes:?}");
    // 拖回 220 pt：要窄到 448 px（224 pt）才缩，缩到 448 再加一个台阶
    for w in (220..=258).rev().step_by(2) {
        r.set_chrome_rect(bar(w as f32));
    }
    assert_eq!(r.chrome_drawable_px(), Some((512, 384)));
    assert_eq!(r.chrome_resize_count(), Some(4));
    // 在 448 px 的台阶边上来回（446、450 px）：不改
    for i in 0..20 {
        r.set_chrome_rect(bar(if i % 2 == 0 { 225.0 } else { 223.0 }));
    }
    assert_eq!(r.chrome_resize_count(), Some(4));
    // 改了大小以后照样能画，读回的是矩形那么大
    let mut c = chrome_ui(&r, bar(223.0));
    present(&mut r, Layer::Chrome, &mut c);
    let (w, h, _) = r.read_offscreen_of(Layer::Chrome).unwrap();
    assert_eq!((w, h), (446, 360));
}

/// 预留：drawable 一开始就按预留宽度分配，之后矩形怎么挪、预留怎么变小都不缩，也不再改大小。
/// 预留结束以后再留 1 s，其间又有预留就接着留；到点时 chrome 层要醒来，那一帧缩回台阶
#[test]
fn a_reserved_drawable_shrinks_a_second_after_the_reserve_ends() {
    let mut r = renderer(2.0, 1.0);
    r.add_chrome_layer().unwrap();
    let bar = |x: f32, w: f32| Rect::new(x, 0.0, w, H);
    let t0 = Instant::now();
    let ms = |n: u64| t0 + Duration::from_millis(n);
    // 400 pt 是 800 px，取整到 832
    assert!(r.set_chrome_rect_reserving(bar(0.0, 220.0), 400.0, t0));
    assert_eq!(r.chrome_drawable_px(), Some((832, 384)));
    assert_eq!(r.chrome_resize_count(), Some(1));
    // 预留期间：变宽变窄、滑出窗口（x 是负的）、预留变小，都不改大小；不用定时醒来
    for (i, (x, w, reserve)) in [
        (0.0, 160.0, 400.0),
        (0.0, 400.0, 400.0),
        (-100.0, 220.0, 300.0),
        (-220.0, 220.0, 300.0),
    ]
    .into_iter()
    .enumerate()
    {
        r.set_chrome_rect_reserving(bar(x, w), reserve, ms(10 * i as u64));
        assert_eq!(
            r.chrome_drawable_px(),
            Some((832, 384)),
            "{x} {w} {reserve}"
        );
    }
    assert_eq!(r.chrome_rect_px(), Some([-440, 0, 440, 360]));
    assert_eq!(r.chrome_resize_count(), Some(1));
    assert_eq!(r.next_wakeup_of(Layer::Chrome), None);
    // 预留结束（最后一次预留在 30 ms）：还留着，31 ms 后到点要醒来
    assert!(r.set_chrome_rect_reserving(bar(0.0, 220.0), 0.0, ms(100)));
    assert_eq!(r.chrome_drawable_px(), Some((832, 384)));
    assert_eq!(r.next_wakeup_of(Layer::Chrome), Some(ms(1030)));
    // 1 s 之内又有预留：接着留，到点的时间从这一次算
    r.set_chrome_rect_reserving(bar(0.0, 220.0), 400.0, ms(600));
    r.set_chrome_rect_reserving(bar(0.0, 220.0), 0.0, ms(700));
    assert_eq!(r.next_wakeup_of(Layer::Chrome), Some(ms(1600)));
    assert!(
        !r.set_chrome_rect_reserving(bar(0.0, 220.0), 0.0, ms(1599)),
        "没到点不缩"
    );
    assert_eq!(r.chrome_drawable_px(), Some((832, 384)));
    // 到点：缩回台阶（440 px 要 448，缩完留一个台阶是 512），要重画，不再醒来
    assert!(r.set_chrome_rect_reserving(bar(0.0, 220.0), 0.0, ms(1600)));
    assert_eq!(r.chrome_drawable_px(), Some((512, 384)));
    assert_eq!(r.chrome_resize_count(), Some(2));
    assert_eq!(r.next_wakeup_of(Layer::Chrome), None);
    let mut c = chrome_ui(&r, bar(0.0, 220.0));
    present(&mut r, Layer::Chrome, &mut c);
    assert_eq!(r.read_offscreen_of(Layer::Chrome).unwrap().0, 440);
}

/// 侧栏滑到一半、左边在窗口外（原点是负的）：叠起来和一层里画的一样，chrome 层不是从窗口左边
/// 截断后挤过去
#[test]
fn a_chrome_layer_partly_left_of_the_window_composites_in_place() {
    let bar = Rect::new(-60.5, 0.0, 150.5, H);
    let mut one = renderer(2.0, 1.0);
    let (mut g, mut c) = (grid_ui(&one), chrome_ui(&one, bar));
    for _ in 0..20 {
        let mut f = one.begin_frame();
        f.ui(&mut g);
        f.ui(&mut c);
        if let FrameOutcome::Presented(_) = f.present() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let (w, h, want) = one.read_offscreen().unwrap();

    let mut two = renderer(2.0, 1.0);
    two.add_chrome_layer().unwrap();
    two.set_chrome_rect(bar);
    let [x, y, cw, ch] = two.chrome_rect_px().unwrap();
    assert_eq!([x, y, cw, ch], [-121, 0, 301, 360]);
    let (mut g, mut c) = (grid_ui(&two), chrome_ui(&two, bar));
    present(&mut two, Layer::Grid, &mut g);
    present(&mut two, Layer::Chrome, &mut c);
    let (_, _, mut got) = two.read_offscreen().unwrap();
    let (tw, _, top) = two.read_offscreen_of(Layer::Chrome).unwrap();
    // 窗口里看得到的那一段：chrome 层的第 121 列起，叠在网格层的第 0 列起
    let skip = (-x) as usize;
    let visible: Vec<u8> = top
        .chunks(tw as usize * 4)
        .flat_map(|row| row[skip * 4..].iter().copied())
        .collect();
    over(&mut got, w as usize, &visible, tw as usize - skip, 0, 0);
    let bad = got
        .chunks(4)
        .zip(want.chunks(4))
        .filter(|(a, b)| a.iter().zip(*b).any(|(p, q)| p.abs_diff(*q) > 2))
        .count();
    assert_eq!(bad, 0, "{w}×{h} 里 {bad} 个像素不同");
    assert!(visible.chunks(4).any(|p| p[3] > 0), "看得到的那一段是空的");
}

/// 没加 chrome 层时不能在 chrome 层上画
#[test]
#[should_panic(expected = "add_chrome_layer")]
fn the_chrome_layer_must_be_added_first() {
    let mut r = renderer(1.0, 1.0);
    let _ = r.begin_frame_on(Layer::Chrome);
}

/// 用来检查 `next_wakeup` 不会只看网格层（spinner 定时以前只在一个地方）
#[test]
fn next_wakeup_without_a_chrome_layer_is_the_grid_one() {
    let mut r = renderer(1.0, 1.0);
    let mut g = UiList::new(r.text_measurer());
    g.animated().icon(
        Rect::new(8.0, 8.0, 12.0, 12.0),
        Icon::Spinner,
        Rgba::rgb(80, 160, 255),
    );
    present(&mut r, Layer::Grid, &mut g);
    let due = r.next_wakeup_of(Layer::Grid).unwrap();
    assert!(due > Instant::now() - Duration::from_secs(1));
    assert_eq!(r.next_wakeup(), Some(due));
    assert_eq!(r.next_wakeup_of(Layer::Chrome), None);
}

/// 换字号、换 scale 以后字形图集是新建的，chrome 层也要跟着用新图集：画出来和一开始就用新字号、
/// 新 scale 建的渲染器一样
#[test]
fn chrome_text_follows_a_font_or_scale_change() {
    let draw = |r: &mut Renderer| {
        r.add_chrome_layer().ok();
        r.set_chrome_rect(SIDEBAR);
        let mut c = chrome_ui(r, SIDEBAR);
        present(r, Layer::Chrome, &mut c);
        r.read_offscreen_of(Layer::Chrome).unwrap()
    };
    // 两种都比完再报，一次看到哪种不对
    let diff = |a: &(u32, u32, Vec<u8>), b: &(u32, u32, Vec<u8>), what: &str| {
        let bad =
            a.2.chunks(4)
                .zip(b.2.chunks(4))
                .filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > 2))
                .count();
        ((a.0, a.1) != (b.0, b.1) || bad > 0).then(|| {
            format!(
                "{what}：{}×{} 对 {}×{}，{bad} 个像素不同",
                a.0, a.1, b.0, b.1
            )
        })
    };

    let mut r = renderer(2.0, 1.0);
    draw(&mut r);
    r.set_font_size(16.0).unwrap();
    let mut fresh = renderer(2.0, 1.0);
    fresh.set_font_size(16.0).unwrap();
    let font = diff(&draw(&mut r), &draw(&mut fresh), "换字号");

    let mut r = renderer(1.0, 1.0);
    draw(&mut r);
    r.set_scale_factor(2.0).unwrap();
    r.resize(((W * 2.0) as u32, (H * 2.0) as u32));
    let scale = diff(&draw(&mut r), &draw(&mut renderer(2.0, 1.0)), "换 scale");
    let bad: Vec<String> = [font, scale].into_iter().flatten().collect();
    assert!(bad.is_empty(), "{bad:?}");
}
