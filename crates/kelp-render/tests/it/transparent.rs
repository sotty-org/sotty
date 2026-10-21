//! 透明背景（`RenderConfig::background_opacity`）：帧缓冲存预乘 alpha，只有默认背景透明。
//!
//! 检查办法：透明渲染的结果按预乘 alpha 叠到一块纯色"桌面"上，应当和"先把背景色和桌面色混好、
//! 再不透明地渲染"逐像素一样（差的只是 8 位取整）。文字边缘的半透明像素也在比较范围内，
//! 混合方式不对时边缘会发黑或发白，这个比较就过不了。
//! 对比图写到 `$CARGO_TARGET_TMPDIR/transparent/`：正确的合成、把预乘数据当直通 alpha 合成（发黑）、
//! 写直通 alpha 却按预乘合成（发白）。
#![cfg(target_os = "macos")]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kelp_core::{Cell, Color, CursorShape, Palette, RenderSnapshot, Rgb, ViewPoint};
use kelp_render::ui::{Rect, RectStyle, Rgba, UiList};
use kelp_render::{
    FontConfig, Frame, FrameOutcome, GlyphConfig, GpuContext, PaneView, RenderConfig, Renderer,
};

const SCALE: f64 = 2.0;
const COLS: u16 = 16;
const ROWS: u16 = 3;
/// 主题背景：不用黑色，预乘以后颜色才看得出变化
const BG: Rgb = Rgb {
    r: 30,
    g: 60,
    b: 90,
};
const RED: Rgb = Rgb {
    r: 200,
    g: 40,
    b: 40,
};

fn renderer(theme_bg: Rgb, opacity: f32) -> Renderer {
    let mut cfg = RenderConfig {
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
        // 关掉对比度调整：文字颜色不随背景色变，两种渲染的文字才能逐像素比
        minimum_contrast: 1.0,
        background_opacity: opacity,
        ..Default::default()
    };
    cfg.theme.terminal.bg = theme_bg;
    let mut r = Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        (1, 1),
        SCALE,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap();
    let m = r.cell_metrics();
    let pad = (RenderConfig::default().padding as f64 * SCALE) as u32;
    r.resize((
        COLS as u32 * m.cell_w as u32 + 2 * pad,
        ROWS as u32 * m.cell_h as u32 + 2 * pad,
    ));
    r
}

/// 第一行：默认背景上的文字（拉丁、中文、emoji）；第二行：程序设了背景色的格子；第三行：选区
fn snapshot(bg: Rgb) -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    s.reset(COLS, ROWS);
    s.palette = Palette {
        bg,
        fg: Rgb {
            r: 230,
            g: 230,
            b: 230,
        },
        cursor: None,
        // 选区指定颜色：不指定时前景背景对调，选区里的字是默认背景色，两种渲染的参照背景不同，
        // 字的颜色也就不同
        selection_bg: Some(Rgb::new(70, 70, 150)),
        selection_fg: Some(Rgb::new(255, 255, 255)),
        ..Palette::xterm()
    };
    let mut col = 0;
    for ch in "Kelp 中文 ok 🙂".chars() {
        let wide = !ch.is_ascii();
        s.rows[0].cells[col] = Cell {
            ch,
            fg: if ch == 'o' {
                Color::indexed(3)
            } else {
                Color::DEFAULT
            },
            ..Cell::BLANK
        };
        if wide {
            s.rows[0].cells[col].flags = kelp_core::CellFlags::WIDE;
            s.rows[0].cells[col + 1].flags = kelp_core::CellFlags::WIDE_SPACER;
            col += 1;
        }
        col += 1;
    }
    for (i, ch) in "red bg".chars().enumerate() {
        s.rows[1].cells[i] = Cell {
            ch,
            bg: Color::rgb(RED),
            ..Cell::BLANK
        };
    }
    for (i, ch) in "selected".chars().enumerate() {
        s.rows[2].cells[i].ch = ch;
    }
    s.selection = Some(kelp_core::SelectionSpan {
        start: ViewPoint { row: 2, col: 0 },
        end: ViewPoint { row: 2, col: 7 },
        rectangular: false,
    });
    s.cursor.visible = false;
    s
}

struct Image {
    w: usize,
    px: Vec<u8>,
}

impl Image {
    fn at(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.w + x) * 4;
        self.px[i..i + 4].try_into().unwrap()
    }
}

fn draw(r: &mut Renderer, snap: &mut RenderSnapshot) -> Image {
    draw_with(r, snap, |_| {})
}

/// 画完 pane 以后再交给 `then` 往这一帧里加东西（挖洞、UI）
fn draw_with(
    r: &mut Renderer,
    snap: &mut RenderSnapshot,
    mut then: impl FnMut(&mut Frame),
) -> Image {
    let mut pane = PaneView::default();
    for _ in 0..50 {
        let rect = r.window_rect();
        let mut f = r.begin_frame();
        f.pane(&mut pane, snap, rect);
        then(&mut f);
        match f.present() {
            FrameOutcome::Presented(_) => {
                let (w, _, px) = r.read_offscreen().unwrap();
                return Image { w: w as usize, px };
            }
            FrameOutcome::NeedsRedraw(_) => std::thread::sleep(Duration::from_millis(5)),
            other => panic!("{other:?}"),
        }
    }
    panic!("50 帧内没画完");
}

/// 背景色和桌面色按不透明度混好（不透明渲染的参照用这个当主题背景）
fn mix(bg: Rgb, desk: Rgb, a: f32) -> Rgb {
    let m = |b: u8, d: u8| (b as f32 * a + d as f32 * (1.0 - a)).round() as u8;
    Rgb {
        r: m(bg.r, desk.r),
        g: m(bg.g, desk.g),
        b: m(bg.b, desk.b),
    }
}

/// 三种把帧缓冲叠到桌面上的方式
#[derive(Clone, Copy, PartialEq)]
enum Composite {
    /// 预乘数据按预乘合成：Core Animation 实际做的（我们写的也是预乘）
    Premultiplied,
    /// 预乘数据却当直通 alpha 合成：颜色又乘一次 alpha，发黑
    ReadAsStraight,
    /// 先把数据还原成直通 alpha 再按预乘合成：相当于 shader 写直通 alpha，发白
    WrittenStraight,
}

fn composite(img: &Image, desk: impl Fn(usize, usize) -> Rgb, how: Composite) -> Image {
    let mut px = Vec::with_capacity(img.px.len());
    for (i, p) in img.px.as_chunks::<4>().0.iter().enumerate() {
        let d = desk(i % img.w, i / img.w);
        let a = p[3] as f32 / 255.0;
        let ch = |c: u8, d: u8| {
            let c = c as f32 / 255.0;
            let d = d as f32 / 255.0;
            let c = match how {
                Composite::Premultiplied => c,
                Composite::ReadAsStraight => c * a,
                Composite::WrittenStraight if a > 0.0 => (c / a).min(1.0),
                Composite::WrittenStraight => 0.0,
            };
            ((c + d * (1.0 - a)).min(1.0) * 255.0).round() as u8
        };
        px.extend_from_slice(&[ch(p[0], d.r), ch(p[1], d.g), ch(p[2], d.b), 255]);
    }
    Image { w: img.w, px }
}

fn max_diff(a: &Image, b: &Image) -> u8 {
    a.px.iter()
        .zip(&b.px)
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .unwrap()
}

fn write_png(name: &str, img: &Image) {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("transparent")
        .join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(&path).unwrap()),
        img.w as u32,
        (img.px.len() / 4 / img.w) as u32,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .unwrap()
        .write_image_data(&img.px)
        .unwrap();
}

/// 透明渲染叠到纯色桌面上，等于把背景先和桌面混好再不透明渲染。文字边缘（抗锯齿像素）、emoji、
/// 程序设的背景色、选区都在比较范围内
#[test]
fn transparent_frame_composites_like_an_opaque_frame_over_the_desktop() {
    const A: f32 = 0.6;
    let clear = draw(&mut renderer(BG, A), &mut snapshot(BG));
    let desks = [
        ("white", Rgb::new(255, 255, 255)),
        ("black", Rgb::new(0, 0, 0)),
        ("orange", Rgb::new(240, 150, 30)),
    ];
    for (name, desk) in desks {
        let mixed = mix(BG, desk, A);
        let want = draw(&mut renderer(mixed, 1.0), &mut snapshot(mixed));
        let got = composite(&clear, |_, _| desk, Composite::Premultiplied);
        // 8 位帧缓冲里存预乘值，取整误差最多 2
        let diff = max_diff(&got, &want);
        assert!(diff <= 2, "叠到 {name} 上和不透明渲染差 {diff}");
        // 两种错误的合成方式在文字边缘或背景上差得多
        for how in [Composite::ReadAsStraight, Composite::WrittenStraight] {
            let wrong = composite(&clear, |_, _| desk, how);
            assert!(
                max_diff(&wrong, &want) > 20,
                "{name}: 错误的合成方式也对上了"
            );
        }
    }
}

/// 透明的只有默认背景：程序设的背景色、选区、文字所在的格子不透明；默认背景存的是预乘值
#[test]
fn only_the_default_background_is_translucent() {
    let mut r = renderer(BG, 0.5);
    let img = draw(&mut r, &mut snapshot(BG));
    let m = r.cell_metrics();
    let pad = (RenderConfig::default().padding as f64 * SCALE) as usize;
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    // 左上角的留白：预乘的默认背景
    let corner = img.at(1, 1);
    let half = |c: u8| (c as f32 * 0.5).round() as u8;
    for (got, want) in corner.iter().zip([half(BG.r), half(BG.g), half(BG.b), 128]) {
        assert!(got.abs_diff(want) <= 1, "留白 {corner:?}");
    }
    // 第二行第 4 格（"red bg" 中间的空格）：程序设的背景，整格不透明
    let y = pad + ch + ch / 2;
    let red = img.at(pad + 3 * cw + cw / 2, y);
    assert_eq!(red, [RED.r, RED.g, RED.b, 255]);
    // 选区里的空白处（"selected" 的格子之间没有空白，取格子的上边缘）不透明
    let sel = img.at(pad + cw / 2, pad + 2 * ch + 1);
    assert_eq!(sel[3], 255, "选区 {sel:?}");
    // 第二行右边没有设背景的格子：透明
    let plain = img.at(pad + (COLS as usize - 1) * cw + cw / 2, y);
    assert_eq!(plain[3], 128, "默认背景的格子 {plain:?}");
}

/// 写出对比图：正确的合成、发黑、发白，桌面是一条渐变，放大看文字边缘
#[test]
fn write_comparison_images() {
    let a = 0.6;
    let clear = draw(&mut renderer(BG, a), &mut snapshot(BG));
    let desk = |x: usize, y: usize| {
        let t = x as f32 / clear.w as f32;
        let stripe = (y / 24).is_multiple_of(2);
        Rgb::new(
            (255.0 * t) as u8,
            if stripe { 230 } else { 40 },
            (255.0 * (1.0 - t)) as u8,
        )
    };
    for (name, how) in [
        ("premultiplied.png", Composite::Premultiplied),
        ("read-as-straight.png", Composite::ReadAsStraight),
        ("written-straight.png", Composite::WrittenStraight),
    ] {
        write_png(name, &composite(&clear, desk, how));
    }
    write_png("framebuffer.png", &clear);
}

/// 改不透明度热生效：同一个渲染器 1 → 0.5 → 1，每一步都和直接按这个值新建的渲染器逐像素一样
#[test]
fn opacity_changes_take_effect_on_the_next_frame() {
    let mut r = renderer(BG, 1.0);
    let opaque = draw(&mut r, &mut snapshot(BG));
    assert_eq!(opaque.at(1, 1)[3], 255);
    r.set_background_opacity(0.5);
    let half = draw(&mut r, &mut snapshot(BG));
    let fresh = draw(&mut renderer(BG, 0.5), &mut snapshot(BG));
    assert_eq!(max_diff(&half, &fresh), 0);
    r.set_background_opacity(1.0);
    assert_eq!(max_diff(&draw(&mut r, &mut snapshot(BG)), &opaque), 0);
}

/// 分屏时 OSC 11 改过背景的 pane 先填自己的底色，这块底色也是默认背景，跟着透明；
/// pane 之外露出的主题背景同样透明，两处的 alpha 完全一样。
///
/// 不透明度取 128.5/255，正好在两个 8 位值中间：【实测】（M5，2026-10-22）GPU 把清屏色的浮点 alpha
/// 转成 8 位时，k + 0.5（k ≥ 128）取 k，CPU 的 `round` 取 k + 1。渲染器不先量化的话，清屏色是 128、
/// 底色矩形是 129，这个测试就过不了。0.3 这类值两边都取到同一个数，守不住量化
#[test]
fn osc11_pane_fill_is_translucent_too() {
    const A: f32 = 128.5 / 255.0;
    let mut r = renderer(BG, A);
    let full = r.window_rect();
    let half_w = (full.w / 2.0).floor();
    let rects = [
        Rect::new(0.0, 0.0, half_w - 2.0, full.h),
        Rect::new(half_w + 2.0, 0.0, full.w - half_w - 2.0, full.h),
    ];
    let other = Rgb::new(120, 20, 80);
    let mut snaps = [snapshot(BG), snapshot(other)];
    let mut panes = [PaneView::default(), PaneView::default()];
    let img = loop {
        let mut f = r.begin_frame();
        for i in 0..2 {
            f.pane(&mut panes[i], &mut snaps[i], rects[i]);
        }
        if let FrameOutcome::Presented(_) = f.present() {
            let (w, _, px) = r.read_offscreen().unwrap();
            break Image { w: w as usize, px };
        }
    };
    let s = SCALE as f32;
    let px = |x: f32, y: f32| img.at((x * s) as usize, (y * s) as usize);
    // alpha 量化到 1/255（129）；预乘的颜色允许差 1（GPU 的取整）
    let a = (A * 255.0).round();
    let near = |got: [u8; 4], c: Rgb, what: &str| {
        let pre = |c: u8| (c as f32 * a / 255.0).round() as u8;
        let want = [pre(c.r), pre(c.g), pre(c.b), a as u8];
        assert!(
            got[..3].iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 1) && got[3] == want[3],
            "{what}: {got:?}，应为 {want:?}"
        );
    };
    // 底色替换清屏色，不叠在上面（叠的话 alpha 是 1 − 0.7² = 0.51）
    near(px(full.w - 2.0, full.h - 2.0), other, "OSC 11 的底色");
    // 两个 pane 之间的缝露出主题背景
    near(px(half_w, full.h - 2.0), BG, "pane 之间的缝");
}

/// 光标是实心块时整格不透明，光标里的字用默认背景色但不透明
#[test]
fn block_cursor_stays_opaque() {
    let mut r = renderer(BG, 0.3);
    let mut snap = snapshot(BG);
    snap.cursor.visible = true;
    snap.cursor.shape = CursorShape::Block;
    snap.cursor.point = ViewPoint { row: 1, col: 10 };
    let img = draw(&mut r, &mut snap);
    let m = r.cell_metrics();
    let pad = (RenderConfig::default().padding as f64 * SCALE) as usize;
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    let c = img.at(pad + 10 * cw + cw / 2, pad + ch + ch / 2);
    assert_eq!(c[3], 255, "光标 {c:?}");
}

/// 玻璃侧栏（kelp-render.md §7.7）：`see_through` 时不透明度是 1 也能把一块挖成全透明，之后画的 UI
/// 按预乘叠在洞上；洞外和没挖洞时完全一样。不 `see_through`、不透明度也是 1 时挖洞什么也不做
#[test]
fn clear_rect_leaves_a_hole_that_ui_draws_over() {
    // 逻辑 pt：左边 20 pt 宽的一条，盖住第一行开头的字
    let hole = Rect::new(0.0, 0.0, 20.0, 30.0);
    let (solid, half) = (Rgba::new(200, 100, 50, 255), Rgba::new(200, 100, 50, 128));
    let paint = |f: &mut Frame, ui: &mut UiList| {
        f.clear_rect(hole);
        f.ui(ui);
    };
    let mut r = renderer(BG, 1.0);
    let mut ui = UiList::new(r.text_measurer());
    ui.rect(
        Rect::new(2.0, 2.0, 6.0, 6.0),
        RectStyle {
            fill: Some(solid),
            ..Default::default()
        },
    );
    ui.rect(
        Rect::new(10.0, 2.0, 6.0, 6.0),
        RectStyle {
            fill: Some(half),
            ..Default::default()
        },
    );
    let plain = draw_with(&mut r, &mut snapshot(BG), |f| f.ui(&mut ui));
    // 不 see_through：surface 不透明，挖洞没有效果
    let ignored = draw_with(&mut r, &mut snapshot(BG), |f| paint(f, &mut ui));
    assert_eq!(max_diff(&ignored, &plain), 0);

    r.set_see_through(true);
    let img = draw_with(&mut r, &mut snapshot(BG), |f| paint(f, &mut ui));
    let px = |x: f32, y: f32| img.at((x * SCALE as f32) as usize, (y * SCALE as f32) as usize);
    // 洞里没有 UI 的地方全透明，原来的字也挖掉了
    for y in 0..(30.0 * SCALE) as usize {
        for x in 0..(20.0 * SCALE) as usize {
            let inside = |rx: f32| {
                (rx * 2.0..(rx + 6.0) * 2.0).contains(&(x as f32))
                    && (4.0..16.0).contains(&(y as f32))
            };
            if !inside(2.0) && !inside(10.0) {
                assert_eq!(img.at(x, y), [0, 0, 0, 0], "({x}, {y})");
            }
        }
    }
    // 不透明的 UI 照常；半透明的按预乘叠在洞上：(c·a, a)
    assert_eq!(px(5.0, 5.0), [200, 100, 50, 255]);
    let h = px(13.0, 5.0);
    assert_eq!(h[3], 128, "{h:?}");
    for (got, c) in h[..3].iter().zip([200u32, 100, 50]) {
        assert!((*got as i32 - (c * 128 / 255) as i32).abs() <= 1, "{h:?}");
    }
    // 洞外和不挖洞时逐像素一样
    let w = plain.w;
    let hole_px = |i: usize| (i % w) < (20.0 * SCALE) as usize && (i / w) < (30.0 * SCALE) as usize;
    for (i, (a, b)) in img
        .px
        .as_chunks::<4>()
        .0
        .iter()
        .zip(plain.px.as_chunks::<4>().0)
        .enumerate()
    {
        if !hole_px(i) {
            assert_eq!(a, b, "pixel {i}");
        }
    }
    // 关掉以后回到不透明，挖洞又没效果
    r.set_see_through(false);
    let back = draw_with(&mut r, &mut snapshot(BG), |f| paint(f, &mut ui));
    assert_eq!(max_diff(&back, &plain), 0);
}
