//! tab 条和侧栏单独一层（`Renderer::add_chrome_layer`）的离屏测试。
//!
//! 主要的一条：网格层和 chrome 层按预乘 alpha 叠起来（Core Animation 叠 sublayer 的做法），要和
//! 以前在一层里接着画逐像素一样（差的只是 8 位取整），不透明和半透明背景、1x 和 2x 都比。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_render::ui::{
    Border, Icon, Rect, RectStyle, Rgba, Shadow, TextLayout, TextStyle, UiFont, UiList, Weight,
};
use sotty_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, Layer, RenderConfig, Renderer, Reserve,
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
    renderer_on(GpuContext::new().unwrap(), scale, opacity)
}

fn renderer_on(ctx: Arc<GpuContext>, scale: f64, opacity: f32) -> Renderer {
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
        ctx,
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
    assert!(r.set_chrome_rect_reserving(bar(0.0, 220.0), Reserve::Width(400.0), t0));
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
        r.set_chrome_rect_reserving(bar(x, w), Reserve::Width(reserve), ms(10 * i as u64));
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
    // 宽度不是正数和不预留一样
    assert!(r.set_chrome_rect_reserving(bar(0.0, 220.0), Reserve::Width(0.0), ms(100)));
    assert_eq!(r.chrome_drawable_px(), Some((832, 384)));
    assert_eq!(r.next_wakeup_of(Layer::Chrome), Some(ms(1030)));
    // 1 s 之内又有预留：接着留，到点的时间从这一次算
    r.set_chrome_rect_reserving(bar(0.0, 220.0), Reserve::Width(400.0), ms(600));
    r.set_chrome_rect_reserving(bar(0.0, 220.0), Reserve::None, ms(700));
    assert_eq!(r.next_wakeup_of(Layer::Chrome), Some(ms(1600)));
    assert!(
        !r.set_chrome_rect_reserving(bar(0.0, 220.0), Reserve::Width(f32::INFINITY), ms(1599)),
        "没到点不缩"
    );
    assert_eq!(r.chrome_drawable_px(), Some((832, 384)));
    // 到点：缩回台阶（440 px 要 448，缩完留一个台阶是 512），要重画，不再醒来
    assert!(r.set_chrome_rect_reserving(bar(0.0, 220.0), Reserve::None, ms(1600)));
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

/// 读回的图里逻辑坐标 (x, y) 那个像素
fn pixel(rgba: &[u8], w: u32, scale: f64, x: f32, y: f32) -> [u8; 4] {
    let i = (((y as f64 * scale) as u32 * w + (x as f64 * scale) as u32) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

fn close(p: [u8; 4], want: [u8; 4]) -> bool {
    p.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1)
}

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

fn solid(r: &Renderer, c: [u8; 4]) -> sotty_render::ui::UiImage {
    r.create_ui_image(1, 1, c.to_vec())
}

/// UI 图整张缩放到矩形里，乘上 alpha，和别的命令按调用顺序叠；app 丢了自己的句柄，列表里那份照样
/// 能画。chrome 层的原点不在 0 时也画在窗口坐标的同一个地方
#[test]
fn ui_images_scale_into_the_rect_in_command_order_on_both_layers() {
    for scale in [1.0, 2.0] {
        let mut r = renderer(scale, 1.0);
        r.add_chrome_layer().unwrap();
        r.set_chrome_rect(RIGHT);
        // 2×1 的图：左边纯红，右边纯蓝
        let img = r.create_ui_image(2, 1, [RED, BLUE].concat());
        assert_eq!(img.size(), (2, 1));
        let fill = |c: Rgba| RectStyle {
            fill: Some(c),
            ..Default::default()
        };
        let mut ui = UiList::new(r.text_measurer());
        ui.rect(
            Rect::new(10.0, 20.0, 140.0, 60.0),
            fill(Rgba::rgb(0, 255, 0)),
        );
        ui.image(Rect::new(20.0, 30.0, 100.0, 40.0), &img, 0.0, 1.0);
        ui.rect(
            Rect::new(60.0, 45.0, 10.0, 10.0),
            fill(Rgba::rgb(255, 255, 255)),
        );
        let mut top = UiList::new(r.text_measurer());
        let x = RIGHT.x + 20.0;
        top.image(Rect::new(x, 30.0, 100.0, 40.0), &img, 0.0, 0.5);
        drop(img);
        present(&mut r, Layer::Grid, &mut ui);
        let (w, _, grid) = r.read_offscreen().unwrap();
        for (x, y, want, what) in [
            (30.0, 50.0, RED, "图的左半"),
            (110.0, 50.0, BLUE, "图的右半"),
            (65.0, 50.0, [255; 4], "后画的矩形盖住图"),
            (15.0, 50.0, [0, 255, 0, 255], "图外面是先画的矩形"),
        ] {
            assert_eq!(pixel(&grid, w, scale, x, y), want, "{scale}x {what}");
        }
        // chrome 层是透明的画布，半透明的图是预乘过的颜色
        present(&mut r, Layer::Chrome, &mut top);
        let [cx, cy, ..] = r.chrome_rect_px().unwrap();
        let (tw, _, layer) = r.read_offscreen_of(Layer::Chrome).unwrap();
        let s = scale as f32;
        let local = |x: f32, y: f32| pixel(&layer, tw, scale, x - cx as f32 / s, y - cy as f32 / s);
        for (p, want) in [
            (local(x + 10.0, 50.0), [128, 0, 0, 128]),
            (local(x + 90.0, 50.0), [0, 0, 128, 128]),
            (local(x - 5.0, 50.0), [0; 4]),
        ] {
            assert!(close(p, want), "{scale}x chrome 层 {p:?}，要 {want:?}");
        }
    }
}

/// 一张列表里有几张图，中间夹着别的命令：每张图取自己的纹理，最后一张图后面的命令照画，裁剪区域
/// 也管图
#[test]
fn several_images_in_one_list_each_use_their_own_texture() {
    for scale in [1.0, 2.0] {
        let mut r = renderer(scale, 1.0);
        let (red, blue) = (solid(&r, RED), solid(&r, BLUE));
        let gray = RectStyle {
            fill: Some(Rgba::rgb(128, 128, 128)),
            ..Default::default()
        };
        let mut ui = UiList::new(r.text_measurer());
        ui.rect(Rect::new(0.0, 0.0, 20.0, 20.0), gray);
        ui.image(Rect::new(20.0, 0.0, 20.0, 20.0), &red, 0.0, 1.0);
        ui.rect(Rect::new(40.0, 0.0, 20.0, 20.0), gray);
        ui.image(Rect::new(60.0, 0.0, 20.0, 20.0), &blue, 0.0, 1.0);
        ui.image(Rect::new(80.0, 0.0, 20.0, 20.0), &red, 0.0, 1.0);
        ui.push_clip(Rect::new(100.0, 0.0, 10.0, 20.0));
        ui.image(Rect::new(100.0, 0.0, 20.0, 20.0), &blue, 0.0, 1.0);
        ui.pop_clip();
        ui.rect(Rect::new(120.0, 0.0, 20.0, 20.0), gray);
        // 第二帧列表没变，走缓存：图要照样画
        for frame in ["重建", "缓存"] {
            present(&mut r, Layer::Grid, &mut ui);
            let (w, _, grid) = r.read_offscreen().unwrap();
            let bg = pixel(&grid, w, scale, 200.0, 10.0);
            let gray = [128, 128, 128, 255];
            for (x, want) in [
                (10.0, gray),
                (30.0, RED),
                (50.0, gray),
                (70.0, BLUE),
                (90.0, RED),
                (105.0, BLUE),
                (115.0, bg),
                (130.0, gray),
            ] {
                assert_eq!(
                    pixel(&grid, w, scale, x, 10.0),
                    want,
                    "{scale}x {frame} x = {x}"
                );
            }
        }
        assert_eq!(r.ui_cache_images(), 4);
    }
}

/// 一直留着的列表换了图：画的是新图，缓存里只剩新图（旧图的纹理放掉）
#[test]
fn rebuilding_a_list_drops_its_old_images() {
    let mut r = renderer(1.0, 1.0);
    let mut ui = UiList::new(r.text_measurer());
    for c in [RED, BLUE, RED] {
        let img = solid(&r, c);
        ui.clear();
        ui.image(Rect::new(20.0, 20.0, 20.0, 20.0), &img, 0.0, 1.0);
        drop(img);
        present(&mut r, Layer::Grid, &mut ui);
        let (w, _, grid) = r.read_offscreen().unwrap();
        assert_eq!(pixel(&grid, w, 1.0, 30.0, 30.0), c);
        assert_eq!(r.ui_cache_images(), 1);
    }
}

/// 丢掉的列表下一帧就清掉缓存（包括图），不等老化
#[test]
fn dropped_lists_free_their_cache_on_the_next_frame() {
    let mut r = renderer(1.0, 1.0);
    let mut lists: Vec<UiList> = (0..30)
        .map(|_| {
            let mut ui = UiList::new(r.text_measurer());
            ui.image(Rect::new(0.0, 0.0, 10.0, 10.0), &solid(&r, RED), 0.0, 1.0);
            ui
        })
        .collect();
    for ui in &mut lists {
        present(&mut r, Layer::Grid, ui);
    }
    assert_eq!(r.ui_cache_len(), 30);
    assert_eq!(r.ui_cache_images(), 30);
    let mut keep = lists.pop().unwrap();
    drop(lists);
    present(&mut r, Layer::Grid, &mut keep);
    assert_eq!(r.ui_cache_len(), 1);
    assert_eq!(r.ui_cache_images(), 1);
}

/// 用不了的尺寸（0、超过最大纹理边长、字节数不对）换成 1×1 的空图，同一张列表里别的东西照画，
/// 不报 GPU 错误
#[test]
fn unusable_image_sizes_become_a_blank_image() {
    let ctx = GpuContext::new().unwrap();
    let max = ctx.device.limits().max_texture_dimension_2d;
    let mut r = renderer_on(ctx, 1.0, 1.0);
    // 正好是最大边长的还能用
    let edge = r.create_ui_image(max, 1, vec![0; max as usize * 4]);
    assert_eq!(edge.size(), (max, 1));
    let bad = [
        r.create_ui_image(0, 0, Vec::new()),
        r.create_ui_image(0, 4, Vec::new()),
        r.create_ui_image(4, 0, Vec::new()),
        r.create_ui_image(max + 1, 1, vec![255; (max as usize + 1) * 4]),
        r.create_ui_image(1, max + 1, vec![255; (max as usize + 1) * 4]),
        r.create_ui_image(2, 2, vec![255; 4]),
    ];
    let mut ui = UiList::new(r.text_measurer());
    for (i, img) in bad.iter().enumerate() {
        assert_eq!(img.size(), (1, 1), "第 {i} 张");
        ui.image(Rect::new(20.0 * i as f32, 0.0, 20.0, 20.0), img, 0.0, 1.0);
    }
    ui.rect(
        Rect::new(0.0, 30.0, 20.0, 20.0),
        RectStyle {
            fill: Some(Rgba::rgb(0, 255, 0)),
            ..Default::default()
        },
    );
    present(&mut r, Layer::Grid, &mut ui);
    let (w, _, grid) = r.read_offscreen().unwrap();
    let bg = pixel(&grid, w, 1.0, 200.0, 100.0);
    assert_eq!(pixel(&grid, w, 1.0, 10.0, 40.0), [0, 255, 0, 255]);
    for i in 0..bad.len() {
        assert_eq!(
            pixel(&grid, w, 1.0, 20.0 * i as f32 + 10.0, 10.0),
            bg,
            "第 {i} 张"
        );
    }
}

/// 图的四角按 radius 切圆，radius 是 0 时是直角
#[test]
fn ui_image_corners_follow_the_radius() {
    for scale in [1.0, 2.0] {
        let mut r = renderer(scale, 1.0);
        r.add_chrome_layer().unwrap();
        r.set_chrome_rect(Rect::new(0.0, 0.0, W, H));
        let white = solid(&r, [255; 4]);
        let mut ui = UiList::new(r.text_measurer());
        ui.image(Rect::new(20.0, 20.0, 40.0, 40.0), &white, 10.0, 1.0);
        ui.image(Rect::new(80.0, 20.0, 40.0, 40.0), &white, 0.0, 1.0);
        present(&mut r, Layer::Chrome, &mut ui);
        let (w, _, layer) = r.read_offscreen_of(Layer::Chrome).unwrap();
        let at = |x, y| pixel(&layer, w, scale, x, y);
        assert_eq!(at(20.5, 20.5), [0; 4], "{scale}x 圆角外");
        assert_eq!(at(40.0, 21.0), [255; 4], "{scale}x 上边中间");
        assert_eq!(at(40.0, 40.0), [255; 4], "{scale}x 中间");
        assert_eq!(at(80.5, 20.5), [255; 4], "{scale}x 直角");
    }
}

/// 阴影从形状的边往外淡出：形状里面是阴影色，边上约一半，往外 radius 以后没有；整个往下挪
/// offset_y。后画的形状盖在阴影上面
#[test]
fn shadows_fade_out_from_the_shape_edge() {
    for scale in [1.0, 2.0] {
        let mut r = renderer(scale, 1.0);
        r.add_chrome_layer().unwrap();
        r.set_chrome_rect(Rect::new(0.0, 0.0, W, H));
        let shape = Rect::new(100.0, 60.0, 80.0, 40.0);
        let mut ui = UiList::new(r.text_measurer());
        ui.shadow(
            shape,
            6.0,
            Shadow {
                radius: 8.0,
                offset_y: 4.0,
                color: Rgba::new(0, 0, 0, 200),
            },
        );
        ui.rect(
            Rect::new(130.0, 70.0, 20.0, 20.0),
            RectStyle {
                fill: Some(Rgba::rgb(255, 255, 255)),
                ..Default::default()
            },
        );
        present(&mut r, Layer::Chrome, &mut ui);
        let (w, _, layer) = r.read_offscreen_of(Layer::Chrome).unwrap();
        let alpha = |x, y| pixel(&layer, w, scale, x, y)[3];
        assert_eq!(
            pixel(&layer, w, scale, 140.0, 80.0),
            [255; 4],
            "{scale}x 形状"
        );
        // 下边挪到了 104，边上约一半，里面 8 pt 以外是满的，外面 8 pt 以外没有
        assert!(
            (80..=120).contains(&alpha(140.0, 104.0)),
            "{scale}x 下边 {}",
            alpha(140.0, 104.0)
        );
        assert!(
            alpha(140.0, 95.0) >= 199,
            "{scale}x 下边里面 {}",
            alpha(140.0, 95.0)
        );
        assert_eq!(alpha(140.0, 113.0), 0, "{scale}x 下边外面");
        // 上边也挪到了 64：60 处在淡出里面，55 已经没有
        assert!(
            (1..100).contains(&alpha(140.0, 60.0)),
            "{scale}x 上边外面 {}",
            alpha(140.0, 60.0)
        );
        assert_eq!(alpha(140.0, 55.0), 0, "{scale}x 上边外面 9 pt");
        // 左右没挪
        assert!(
            (80..=120).contains(&alpha(100.0, 84.0)),
            "{scale}x 左边 {}",
            alpha(100.0, 84.0)
        );
        assert_eq!(alpha(91.0, 84.0), 0, "{scale}x 左边外面");
    }
}

/// Reserve::View：chrome 层盖住整个 view，原点在 (0, 0)，矩形外面也能画；窗口改了大小跟着改。
/// 回到 None 以后矩形回原处，drawable 再留 1 s 才缩
#[test]
fn reserve_view_covers_the_view_until_a_second_after_it_ends() {
    let mut r = renderer(2.0, 1.0);
    r.add_chrome_layer().unwrap();
    let bar = Rect::new(0.0, 0.0, W, 38.0);
    let t0 = Instant::now();
    let ms = |n: u64| t0 + Duration::from_millis(n);
    r.set_chrome_rect_reserving(bar, Reserve::None, t0);
    assert_eq!(r.chrome_rect_px(), Some([0, 0, 840, 76]));
    assert!(r.set_chrome_rect_reserving(bar, Reserve::View, ms(10)));
    assert_eq!(r.chrome_rect_px(), Some([0, 0, 840, 360]));
    assert_eq!(r.chrome_drawable_px(), Some((896, 384)));
    // tab 条下面、矩形外面画一张图，读回的位置就是窗口坐标
    let red = solid(&r, RED);
    let mut ui = UiList::new(r.text_measurer());
    ui.image(Rect::new(200.0, 120.0, 40.0, 30.0), &red, 0.0, 1.0);
    present(&mut r, Layer::Chrome, &mut ui);
    let (w, h, layer) = r.read_offscreen_of(Layer::Chrome).unwrap();
    assert_eq!((w, h), (840, 360));
    assert_eq!(pixel(&layer, w, 2.0, 220.0, 135.0), RED);
    assert_eq!(pixel(&layer, w, 2.0, 220.0, 20.0), [0; 4]);
    // 窗口变大：跟着盖住新的 view
    r.resize((1000, 500));
    r.set_chrome_rect_reserving(bar, Reserve::View, ms(20));
    assert_eq!(r.chrome_rect_px(), Some([0, 0, 1000, 500]));
    let resizes = r.chrome_resize_count().unwrap();
    // 拖完：矩形回到 tab 条，drawable 先留着，1 s 后醒来缩回
    assert!(r.set_chrome_rect_reserving(bar, Reserve::None, ms(100)));
    assert_eq!(r.chrome_rect_px(), Some([0, 0, 840, 76]));
    assert_eq!(r.chrome_resize_count(), Some(resizes));
    assert_eq!(r.next_wakeup_of(Layer::Chrome), Some(ms(1020)));
    // 840×76 取整到 896×128，缩完各留一个台阶
    assert!(r.set_chrome_rect_reserving(bar, Reserve::None, ms(1020)));
    assert_eq!(r.chrome_drawable_px(), Some((960, 192)));
}
