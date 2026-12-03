//! 内嵌图片：离屏画出来逐像素检查。快照手工构造（不经过内核），覆盖三种格式、三个 layer 和文字的
//! 遮挡关系、滚动、部分滚出视口、placeholder 格子、纹理淘汰后重新出现、缩小时的 mip 过滤。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::{
    Cell, CellFlags, Color, ImageData, ImageFormat, ImageId, ImageLayer, ImagePlacement, PixelRect,
    RenderSnapshot, Rgb,
};
use sotty_render::{
    CellMetrics, FontConfig, FrameOutcome, GlyphConfig, GpuContext, ImageConfig, PaneView,
    RenderConfig, Renderer,
};

const COLS: u16 = 12;
const ROWS: u16 = 6;

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const YELLOW: [u8; 3] = [255, 255, 0];
const GREEN_BG: Rgb = Rgb::new(0, 160, 0);

fn renderer(images: ImageConfig) -> Renderer {
    padded_renderer(images, 0.0)
}

/// `padding` 是逻辑像素；窗口正好是网格加四周的留白
fn padded_renderer(images: ImageConfig, padding: f32) -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            fallback: Vec::new(),
            cell_height: 1.0,
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        padding,
        glyphs: GlyphConfig {
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
        images,
        ..Default::default()
    };
    let mut r = Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        (1, 1),
        2.0,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap();
    let m = r.cell_metrics();
    let pad = (padding * 2.0).round() as u32 * 2;
    r.resize((
        COLS as u32 * m.cell_w as u32 + pad,
        ROWS as u32 * m.cell_h as u32 + pad,
    ));
    r
}

fn blank() -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    s.reset(COLS, ROWS);
    s.cursor.visible = false;
    s
}

fn image(id: u64, format: ImageFormat, w: u32, h: u32, data: Vec<u8>) -> Arc<ImageData> {
    Arc::new(ImageData {
        id: ImageId(id),
        format,
        width: w,
        height: h,
        data: Arc::from(data),
    })
}

fn solid_rgba(id: u64, c: [u8; 3]) -> Arc<ImageData> {
    let px: Vec<u8> = (0..16).flat_map(|_| [c[0], c[1], c[2], 255]).collect();
    image(id, ImageFormat::Rgba, 4, 4, px)
}

fn png_bytes(w: u32, h: u32, color: png::ColorType, pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(color);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .unwrap()
        .write_image_data(pixels)
        .unwrap();
    out
}

/// 铺满 cols × rows 格的摆放（size_px 按内核"给了 c 和 r"的规则算）
fn place(
    img: &Arc<ImageData>,
    m: CellMetrics,
    row: i32,
    col: i32,
    cols: u16,
    rows: u16,
    layer: ImageLayer,
) -> ImagePlacement {
    ImagePlacement {
        image: img.clone(),
        row,
        col,
        offset_px: (0, 0),
        size_px: (cols as u32 * m.cell_w as u32, rows as u32 * m.cell_h as u32),
        cols,
        rows,
        src: PixelRect {
            x: 0,
            y: 0,
            width: img.width,
            height: img.height,
        },
        layer,
        z: 0,
    }
}

struct Shot {
    w: usize,
    rgba: Vec<u8>,
    m: CellMetrics,
}

impl Shot {
    fn px(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.w + x) * 4;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2]]
    }

    /// 格子 (row, col) 里的所有像素
    fn cell(&self, row: usize, col: usize) -> Vec<[u8; 3]> {
        let (cw, ch) = (self.m.cell_w as usize, self.m.cell_h as usize);
        (row * ch..(row + 1) * ch)
            .flat_map(|y| (col * cw..(col + 1) * cw).map(move |x| (x, y)))
            .map(|(x, y)| self.px(x, y))
            .collect()
    }

    fn center(&self, row: usize, col: usize) -> [u8; 3] {
        let (cw, ch) = (self.m.cell_w as usize, self.m.cell_h as usize);
        self.px(col * cw + cw / 2, row * ch + ch / 2)
    }
}

fn rgb(c: Rgb) -> [u8; 3] {
    [c.r, c.g, c.b]
}

/// 画到图片全部就绪为止（解码在线程里，第一帧通常还没有）。超时只在失败时才会等满；
/// debug 构建解 1500² 的 PNG 在负载高时要好几秒，给足余量（复查）
fn draw(r: &mut Renderer, pane: &mut PaneView, snap: &mut RenderSnapshot) -> Shot {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        snap.damage.images = true;
        match r.render(pane, snap) {
            FrameOutcome::Presented(_) | FrameOutcome::NeedsRedraw(_) => {}
            other => panic!("{other:?}"),
        }
        if r.image_stats().pending == 0 {
            let (w, _, rgba) = r.read_offscreen().unwrap();
            return Shot {
                w: w as usize,
                rgba,
                m: r.cell_metrics(),
            };
        }
        assert!(Instant::now() < deadline, "图片 30 秒内没解码完");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn png_rgba_and_rgb_all_show_up() {
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let png = image(
        1,
        ImageFormat::Png,
        2,
        2,
        png_bytes(2, 2, png::ColorType::Rgb, &[255, 0, 0].repeat(4)),
    );
    let rgba = solid_rgba(2, BLUE);
    let raw_rgb = image(3, ImageFormat::Rgb, 2, 2, [255, 255, 0].repeat(4));
    let mut snap = blank();
    snap.images = vec![
        place(&png, m, 0, 0, 2, 2, ImageLayer::AboveText),
        place(&rgba, m, 0, 3, 2, 2, ImageLayer::AboveText),
        place(&raw_rgb, m, 0, 6, 2, 2, ImageLayer::AboveText),
    ];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    for (col, color) in [(0, RED), (3, BLUE), (6, YELLOW)] {
        for (dr, dc) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            assert!(
                shot.cell(dr, col + dc).iter().all(|p| *p == color),
                "格子 ({dr}, {}) 应当整格是 {color:?}",
                col + dc
            );
        }
    }
    // 摆放之外仍是背景
    let bg = rgb(snap.palette.bg);
    assert_eq!(shot.center(0, 2), bg);
    assert_eq!(shot.center(2, 0), bg);
    assert_eq!(r.image_stats().ready, 3);
}

#[test]
fn layers_stack_with_cell_background_and_text() {
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let mut snap = blank();
    // 第 0 行：默认背景上的文字；第 1 行：绿色背景的空格
    for c in 0..COLS as usize {
        snap.rows[0].cells[c] = Cell {
            ch: 'M',
            ..Cell::BLANK
        };
        snap.rows[1].cells[c] = Cell {
            bg: Color::rgb(GREEN_BG),
            ..Cell::BLANK
        };
    }
    let (a, b, c) = (
        solid_rgba(1, RED),
        solid_rgba(2, BLUE),
        solid_rgba(3, YELLOW),
    );
    snap.images = vec![
        place(&a, m, 0, 0, 2, 2, ImageLayer::BelowBackground),
        place(&b, m, 0, 3, 2, 2, ImageLayer::BelowText),
        place(&c, m, 0, 6, 2, 2, ImageLayer::AboveText),
    ];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    let has_text = |px: &[[u8; 3]], under: [u8; 3]| px.iter().any(|p| *p != under);
    // 背景下面：默认背景透明，看得到图和上面的字；有背景色的格子把图盖住
    let a0 = shot.cell(0, 0);
    assert!(
        a0.contains(&RED) && has_text(&a0, RED),
        "BelowBackground：图在字下面"
    );
    assert!(
        shot.cell(1, 0).iter().all(|p| *p == rgb(GREEN_BG)),
        "BelowBackground：背景色盖住图"
    );
    // 背景上面、文字下面
    let b0 = shot.cell(0, 3);
    assert!(
        b0.contains(&BLUE) && has_text(&b0, BLUE),
        "BelowText：字画在图上"
    );
    assert!(
        shot.cell(1, 3).iter().all(|p| *p == BLUE),
        "BelowText：图盖住背景色"
    );
    // 文字上面：整格都是图
    assert!(
        shot.cell(0, 6).iter().all(|p| *p == YELLOW),
        "AboveText：图盖住字"
    );
    assert!(shot.cell(1, 6).iter().all(|p| *p == YELLOW));
    // 对照：没有图的格子照常有字
    assert!(has_text(&shot.cell(0, 10), rgb(snap.palette.bg)));
}

#[test]
fn same_layer_draws_in_list_order() {
    // 内核按 (layer, z) 排好序，后面的盖住前面的
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let (a, b) = (solid_rgba(1, RED), solid_rgba(2, BLUE));
    let mut snap = blank();
    let mut top = place(&b, m, 0, 1, 2, 1, ImageLayer::AboveText);
    top.z = 5;
    snap.images = vec![place(&a, m, 0, 0, 2, 1, ImageLayer::AboveText), top];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    assert_eq!(shot.center(0, 0), RED);
    assert_eq!(shot.center(0, 1), BLUE);
    assert_eq!(shot.center(0, 2), BLUE);
}

/// 上半红、下半蓝的图，像素尺寸正好是 w × h（画的时候不缩放，交界处不会因为过滤而混色）
fn two_tone(id: u64, w: u32, h: u32) -> Arc<ImageData> {
    let mut px = Vec::new();
    for y in 0..h {
        for _ in 0..w {
            let c = if y < h / 2 { RED } else { BLUE };
            px.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    image(id, ImageFormat::Rgba, w, h, px)
}

#[test]
fn placements_follow_scroll_and_clip_at_the_top() {
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let img = two_tone(1, 2 * m.cell_w as u32, 2 * m.cell_h as u32);
    let mut snap = blank();
    let mut pane = PaneView::default();
    snap.images = vec![place(&img, m, 2, 4, 2, 2, ImageLayer::AboveText)];
    let shot = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(shot.center(2, 4), RED);
    assert_eq!(shot.center(3, 4), BLUE);
    // 内核报整屏上移 1 行，摆放跟着上移（内核整份重写 images）
    snap.scroll_rows(1);
    snap.rows[ROWS as usize - 1].reset(COLS as usize);
    snap.images[0].row = 1;
    let shot = draw(&mut r, &mut pane, &mut snap);
    let bg = rgb(snap.palette.bg);
    assert_eq!(shot.center(1, 4), RED);
    assert_eq!(shot.center(2, 4), BLUE);
    assert_eq!(shot.center(3, 4), bg, "旧位置没有残影");
    // 再上移 2 行：上半部分滚出视口，下半部分（蓝）留在第 0 行
    snap.scroll_rows(2);
    snap.images[0].row = -1;
    let shot = draw(&mut r, &mut pane, &mut snap);
    assert_eq!(shot.center(0, 4), BLUE);
    assert_eq!(shot.center(1, 4), bg);
    assert!(
        shot.cell(0, 4).iter().all(|p| *p == BLUE),
        "滚出视口的上半部分不能画到第 0 行"
    );
}

#[test]
fn src_rect_offset_and_pixel_size() {
    // 只取图的下半（蓝），从格子里偏移 (3, 2) 像素开始画，尺寸不按格子取整
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let img = two_tone(1, 4, 4);
    let mut snap = blank();
    let mut p = place(&img, m, 1, 1, 2, 2, ImageLayer::AboveText);
    p.src = PixelRect {
        x: 0,
        y: 2,
        width: 4,
        height: 2,
    };
    p.offset_px = (3, 2);
    p.size_px = (10, 6);
    snap.images = vec![p];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    let (x0, y0) = (m.cell_w as usize + 3, m.cell_h as usize + 2);
    let bg = rgb(snap.palette.bg);
    for y in y0..y0 + 6 {
        for x in x0..x0 + 10 {
            assert_eq!(shot.px(x, y), BLUE, "({x}, {y})");
        }
    }
    assert_eq!(shot.px(x0 - 1, y0), bg);
    assert_eq!(shot.px(x0, y0 - 1), bg);
    assert_eq!(shot.px(x0 + 10, y0), bg);
    assert_eq!(shot.px(x0, y0 + 6), bg);
}

#[test]
fn placeholder_cells_draw_background_but_no_glyph() {
    let mut r = renderer(ImageConfig::default());
    let mut snap = blank();
    for c in 0..4 {
        snap.rows[0].cells[c] = Cell {
            ch: 'X',
            bg: Color::rgb(GREEN_BG),
            flags: CellFlags::IMAGE_PLACEHOLDER,
            ..Cell::BLANK
        };
        snap.rows[1].cells[c] = Cell {
            ch: 'X',
            bg: Color::rgb(GREEN_BG),
            ..Cell::BLANK
        };
        // 复查：内核没设标志时，U+10EEEE 本身也不画（以前画成缺字方框）
        snap.rows[2].cells[c] = Cell {
            ch: '\u{10EEEE}',
            bg: Color::rgb(GREEN_BG),
            ..Cell::BLANK
        };
    }
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    for c in 0..4 {
        assert!(
            shot.cell(2, c).iter().all(|p| *p == rgb(GREEN_BG)),
            "U+10EEEE 格子 {c} 画了字形"
        );
        assert!(
            shot.cell(0, c).iter().all(|p| *p == rgb(GREEN_BG)),
            "placeholder 格子 {c} 画了字形"
        );
        assert!(
            shot.cell(1, c).iter().any(|p| *p != rgb(GREEN_BG)),
            "对照格子 {c} 应当有字"
        );
    }
}

#[test]
fn evicted_textures_come_back() {
    let mut r = renderer(ImageConfig {
        ttl_frames: 3,
        ..Default::default()
    });
    let m = r.cell_metrics();
    let img = solid_rgba(1, RED);
    let mut snap = blank();
    let mut pane = PaneView::default();
    snap.images = vec![place(&img, m, 0, 0, 2, 1, ImageLayer::AboveText)];
    assert_eq!(draw(&mut r, &mut pane, &mut snap).center(0, 0), RED);
    let shown = snap.images.clone();
    // 图片不再出现，过了 TTL 释放纹理
    snap.images.clear();
    for _ in 0..5 {
        draw(&mut r, &mut pane, &mut snap);
    }
    assert_eq!(r.image_stats().cached, 0);
    assert_eq!(r.image_stats().gpu_bytes, 0);
    // 再次出现（比如切回这个 tab）：重新解码、重新上传
    snap.images = shown;
    assert_eq!(draw(&mut r, &mut pane, &mut snap).center(0, 0), RED);
    assert_eq!(r.image_stats().ready, 1);
}

/// 图片只画在网格层，TTL 只数网格层的帧：chrome 层的帧（spinner 一秒 8 帧）不算。不然切走的
/// tab 上的图片，spinner 转一会儿就被淘汰，切回来要重新解码
#[test]
fn chrome_frames_do_not_age_grid_images() {
    let mut r = renderer(ImageConfig {
        ttl_frames: 3,
        ..Default::default()
    });
    r.add_chrome_layer().unwrap();
    r.set_chrome_rect(sotty_render::ui::Rect::new(0.0, 0.0, 40.0, 20.0));
    let m = r.cell_metrics();
    let img = solid_rgba(1, RED);
    let mut snap = blank();
    let mut pane = PaneView::default();
    snap.images = vec![place(&img, m, 0, 0, 2, 1, ImageLayer::AboveText)];
    assert_eq!(draw(&mut r, &mut pane, &mut snap).center(0, 0), RED);
    // 图片不再出现：画一帧网格，中间 chrome 层画 10 帧，再画一帧网格，一共只过了 2 帧
    snap.images.clear();
    draw(&mut r, &mut pane, &mut snap);
    for _ in 0..10 {
        let f = r.begin_frame_on(sotty_render::Layer::Chrome);
        match f.present() {
            FrameOutcome::Presented(_) | FrameOutcome::NeedsRedraw(_) => {}
            other => panic!("{other:?}"),
        }
    }
    draw(&mut r, &mut pane, &mut snap);
    assert_eq!(r.image_stats().cached, 1, "chrome 层的帧也算进了 TTL");
    // 网格层再过 2 帧，超过 TTL，照常释放
    for _ in 0..2 {
        draw(&mut r, &mut pane, &mut snap);
    }
    assert_eq!(r.image_stats().cached, 0);
}

#[test]
fn gpu_budget_evicts_least_recently_drawn() {
    // 每张 4x4 图连 mip 共 (16 + 4 + 1) × 4 = 84 字节，上限只够两张
    let mut r = renderer(ImageConfig {
        max_gpu_bytes: 200,
        ..Default::default()
    });
    let m = r.cell_metrics();
    let imgs: Vec<_> = (1..=3).map(|i| solid_rgba(i, RED)).collect();
    let mut snap = blank();
    let mut pane = PaneView::default();
    for img in &imgs {
        snap.images = vec![place(img, m, 0, 0, 1, 1, ImageLayer::AboveText)];
        draw(&mut r, &mut pane, &mut snap);
        draw(&mut r, &mut pane, &mut snap);
    }
    let st = r.image_stats();
    assert!(st.gpu_bytes <= 200, "{st:?}");
    assert_eq!(st.ready, 2, "{st:?}");
    // 本帧在画的那张一定还在：再画一帧不需要解码
    snap.images = vec![place(&imgs[2], m, 0, 0, 1, 1, ImageLayer::AboveText)];
    r.render(&mut pane, &mut snap);
    assert_eq!(r.image_stats().pending, 0);
}

#[test]
fn visible_images_are_kept_even_over_budget() {
    // 本帧要画的图不淘汰，否则每帧都要重新解码；放不下的那张用更小的 mip 级（复查 #3）
    let mut r = renderer(ImageConfig {
        max_gpu_bytes: 100,
        ..Default::default()
    });
    let m = r.cell_metrics();
    let (a, b) = (solid_rgba(1, RED), solid_rgba(2, BLUE));
    let mut snap = blank();
    snap.images = vec![
        place(&a, m, 0, 0, 1, 1, ImageLayer::AboveText),
        place(&b, m, 0, 1, 1, 1, ImageLayer::AboveText),
    ];
    let mut pane = PaneView::default();
    let shot = draw(&mut r, &mut pane, &mut snap);
    assert_eq!((shot.center(0, 0), shot.center(0, 1)), (RED, BLUE));
    let shot = draw(&mut r, &mut pane, &mut snap);
    assert_eq!((shot.center(0, 0), shot.center(0, 1)), (RED, BLUE));
    assert_eq!(r.image_stats().ready, 2);
    assert!(r.image_stats().gpu_bytes <= 100, "{:?}", r.image_stats());
}

#[test]
fn shrinking_uses_mipmaps() {
    // 1 px 黑白棋盘缩小约 20 倍（不取整数倍，采样点不会恰好落在像素交界上）。解码时先盒式缩到
    // 显示需要的尺寸，采样时再走 mip，两步都不能留下零散的黑白点：有 mip 时是均匀的灰；只做线性过滤会取到零散的黑白点
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let n = 256u32;
    let mut px = Vec::new();
    for y in 0..n {
        for x in 0..n {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            px.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let img = image(1, ImageFormat::Rgba, n, n, px);
    let mut snap = blank();
    let mut p = place(&img, m, 0, 0, 1, 1, ImageLayer::AboveText);
    p.size_px = (13, 13);
    snap.images = vec![p];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    for y in 1..12 {
        for x in 1..12 {
            let [v, _, _] = shot.px(x, y);
            assert!(
                (110..=145).contains(&v),
                "({x}, {y}) = {v}，缩小时没有用 mip"
            );
        }
    }
}

#[test]
fn corrupt_png_is_skipped_without_breaking_the_frame() {
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let bad = image(
        1,
        ImageFormat::Png,
        2,
        2,
        b"\x89PNG\r\n\x1a\nnot really".to_vec(),
    );
    let good = solid_rgba(2, BLUE);
    let mut snap = blank();
    snap.images = vec![
        place(&bad, m, 0, 0, 2, 1, ImageLayer::AboveText),
        place(&good, m, 0, 3, 2, 1, ImageLayer::AboveText),
    ];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    assert_eq!(shot.center(0, 0), rgb(snap.palette.bg));
    assert_eq!(shot.center(0, 3), BLUE);
    assert_eq!(r.image_stats().ready, 1);
}

/// 审查 #1：比 GPU 纹理单边上限（默认 limits 是 8192）还大的图，解码时缩小，不能让 create_texture panic
#[test]
fn images_wider_than_the_texture_limit_are_shrunk() {
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let wide = image(
        1,
        ImageFormat::Rgba,
        9000,
        2,
        [255, 0, 0, 255].repeat(18_000),
    );
    let tall = image(
        2,
        ImageFormat::Rgba,
        2,
        9000,
        [0, 0, 255, 255].repeat(18_000),
    );
    let mut snap = blank();
    let mut a = place(&wide, m, 0, 0, 2, 1, ImageLayer::AboveText);
    a.size_px = (9000, 2 * m.cell_h as u32);
    let mut b = place(&tall, m, 2, 0, 1, 2, ImageLayer::AboveText);
    b.size_px = (m.cell_w as u32, 9000);
    snap.images = vec![a, b];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    assert_eq!(r.image_stats().ready, 2, "{:?}", r.image_stats());
    assert_eq!(shot.center(0, 0), RED);
    assert_eq!(shot.center(2, 0), BLUE);
    // 两张都缩到了 8192 以内：底图 + mip 链小于原图的 4/3
    assert!(r.image_stats().gpu_bytes < 2 * 9000 * 2 * 4 * 4 / 3);
}

/// 纯蓝 PNG。逐行写，不在内存里拼整张原图（大图测试要量解码的峰值内存）
fn solid_png(id: u64, w: u32, h: u32) -> Arc<ImageData> {
    use std::io::Write;
    let mut data = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut data, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        let mut stream = writer.stream_writer().unwrap();
        let row = [0u8, 0, 255].repeat(w as usize);
        for _ in 0..h {
            stream.write_all(&row).unwrap();
        }
        stream.finish().unwrap();
    }
    image(id, ImageFormat::Png, w, h, data)
}

/// 审查 #2：小文件解出大纹理。按显示尺寸和单张图预算缩小，显存有上限
#[test]
fn decoded_textures_respect_display_size_and_budget() {
    // 摆成 2×1 格：纹理不超过显示尺寸的 2 倍。（debug 下解 3000² 的 PNG 要 6 秒以上，负载高时会超时，所以用 1500²）
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let big = solid_png(1, 1500, 1500);
    let mut snap = blank();
    snap.images = vec![place(&big, m, 0, 0, 2, 1, ImageLayer::AboveText)];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    assert_eq!(shot.center(0, 0), BLUE);
    let side = 2 * 2 * m.cell_h as usize; // 正方形图按较短的一边（高）缩
    assert!(
        r.image_stats().gpu_bytes <= side * side * 4 * 4 / 3 + 64,
        "{:?}",
        r.image_stats()
    );
    // 显示得很大：单张图预算生效
    let budget = 1 << 20;
    let mut r = renderer(ImageConfig {
        max_image_bytes: budget,
        ..Default::default()
    });
    let mut p = place(&big, m, 0, 0, 2, 1, ImageLayer::AboveText);
    p.size_px = (1500, 1500);
    snap.images = vec![p];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    assert_eq!(shot.center(0, 0), BLUE);
    let st = r.image_stats();
    assert!(st.ready == 1 && st.gpu_bytes <= budget, "{st:?}");
}

/// 审查 #2 的原始场景：74 KB 的 8000×8000 纯色 PNG，默认配置下纹理不超过单张图预算（64 MB）。
/// debug 构建解码 6400 万像素要十几秒，所以默认不跑；release 下用来量解码线程的峰值内存：
/// `cargo test --release -p sotty-render --test image -- --ignored huge`
#[test]
#[ignore]
fn huge_png_stays_within_the_image_budget() {
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let big = solid_png(1, 8000, 8000);
    let mut snap = blank();
    let mut p = place(&big, m, 0, 0, 2, 1, ImageLayer::AboveText);
    p.size_px = (8000, 8000);
    snap.images = vec![p];
    let t = Instant::now();
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    eprintln!("8000x8000 PNG: {:?}, {:?}", t.elapsed(), r.image_stats());
    assert_eq!(shot.center(0, 0), BLUE);
    assert!(r.image_stats().gpu_bytes <= ImageConfig::default().max_image_bytes);
}

/// 审查 #4：部分滚出视口的图不能画进 pane 的留白
#[test]
fn images_are_clipped_to_the_grid_not_the_padding() {
    let mut r = padded_renderer(ImageConfig::default(), 6.0);
    let m = r.cell_metrics();
    let pad = 12usize;
    let img = solid_rgba(1, RED);
    let mut snap = blank();
    snap.images = vec![
        // 上半滚出视口
        place(&img, m, -1, 0, 2, 2, ImageLayer::AboveText),
        // 下半超出最后一行，左边伸进左侧留白
        place(&img, m, ROWS as i32 - 1, -1, 3, 2, ImageLayer::AboveText),
    ];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    let bg = rgb(snap.palette.bg);
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    let grid_bottom = pad + ROWS as usize * ch;
    // 网格里照常画
    assert_eq!(shot.px(pad + 1, pad + 1), RED);
    assert_eq!(shot.px(pad + 1, grid_bottom - 1), RED);
    // 上、下、左的留白保持背景色
    for x in [pad + 1, pad + cw] {
        for y in 0..pad {
            assert_eq!(shot.px(x, y), bg, "顶部留白 ({x}, {y})");
        }
        for y in grid_bottom..grid_bottom + pad {
            assert_eq!(shot.px(x, y), bg, "底部留白 ({x}, {y})");
        }
    }
    for x in 0..pad {
        assert_eq!(shot.px(x, grid_bottom - 2), bg, "左侧留白 ({x})");
    }
}

/// 1 px 黑白棋盘
fn checker(id: u64, n: u32) -> Arc<ImageData> {
    let mut px = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            px.extend_from_slice(&[v, v, v, 255]);
        }
    }
    image(id, ImageFormat::Rgba, n, n, px)
}

/// 左上角 n × n 像素和 1 px 棋盘对不上的个数（每通道容差 2）
fn checker_misses(shot: &Shot, n: usize) -> usize {
    (0..n)
        .flat_map(|y| (0..n).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let want = if (x + y) % 2 == 0 { 255 } else { 0 };
            shot.px(x, y).iter().any(|&v| v.abs_diff(want) > 2)
        })
        .count()
}

/// 复查 #2：只显示原图的一小块时，按这一块的显示尺寸需要的分辨率解码，不能把整张图缩到显示尺寸
#[test]
fn cropped_src_is_decoded_at_the_resolution_it_needs() {
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let img = checker(1, 2000);
    let mut p = place(&img, m, 0, 0, 1, 1, ImageLayer::AboveText);
    p.src = PixelRect {
        x: 0,
        y: 0,
        width: 100,
        height: 100,
    };
    p.size_px = (100, 100);
    let mut snap = blank();
    snap.images = vec![p];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    assert_eq!(checker_misses(&shot, 100), 0, "1:1 显示的那一块糊了");
}

/// 复查 #3：先按缩略图的尺寸解码，之后显示大图时重新解码；新纹理回来之前照常画旧的
#[test]
fn larger_placement_redecodes_and_draws_the_old_texture_meanwhile() {
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let n = 160u32;
    let img = checker(1, n);
    let mut p = place(&img, m, 0, 0, 1, 1, ImageLayer::AboveText);
    p.size_px = (10, 10);
    let mut snap = blank();
    snap.images = vec![p.clone()];
    let mut pane = PaneView::default();
    draw(&mut r, &mut pane, &mut snap);
    // 放大到 1:1：这一帧刚提交重解，画的还是 10×10 的旧纹理（放大后是一片灰），不能空着
    p.size_px = (n, n);
    snap.images = vec![p];
    snap.damage.images = true;
    r.render(&mut pane, &mut snap);
    let (w, _, rgba) = r.read_offscreen().unwrap();
    let shot = Shot {
        w: w as usize,
        rgba,
        m,
    };
    let [v, _, _] = shot.px(n as usize / 2, n as usize / 2);
    assert!((60..=200).contains(&v), "重解期间没画旧纹理: {v}");
    // 新纹理回来以后逐像素正确
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        snap.damage.images = true;
        r.render(&mut pane, &mut snap);
        let (w, _, rgba) = r.read_offscreen().unwrap();
        let shot = Shot {
            w: w as usize,
            rgba,
            m,
        };
        let misses = checker_misses(&shot, n as usize);
        if misses == 0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "5 秒后仍有 {misses} 个像素不对：没有按大尺寸重新解码"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// 复查 #3：同时可见的图片加起来也不超过显存上限，放不下的用更小的 mip 级，仍然都画出来
#[test]
fn visible_images_share_the_gpu_budget() {
    // 每张 16×16 连 mip 共 1364 字节，12 张 16368 字节。上限 12000：前 8 张放得下，
    // 后面的只能用更小的 mip 级。（上限紧到连 1×1 都放不下时，最小一级照常上传）
    let budget = 12_000;
    let mut r = renderer(ImageConfig {
        max_gpu_bytes: budget,
        ..Default::default()
    });
    let m = r.cell_metrics();
    let colors: Vec<[u8; 3]> = (0..12u8).map(|i| [i * 20, 255 - i * 20, 128]).collect();
    let mut snap = blank();
    snap.images = colors
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let px: Vec<u8> = (0..256).flat_map(|_| [c[0], c[1], c[2], 255]).collect();
            let img = image(i as u64 + 1, ImageFormat::Rgba, 16, 16, px);
            place(&img, m, 0, i as i32, 1, 1, ImageLayer::AboveText)
        })
        .collect();
    let mut pane = PaneView::default();
    for _ in 0..2 {
        let shot = draw(&mut r, &mut pane, &mut snap);
        let st = r.image_stats();
        assert!(st.gpu_bytes <= budget, "{st:?}");
        assert_eq!(st.ready, 12, "{st:?}");
        for (i, c) in colors.iter().enumerate() {
            assert_eq!(shot.center(0, i), *c, "第 {i} 张");
        }
    }
}

/// 复查：只取一块、两个方向缩放比例差很多时（横向缩小 32 倍、纵向 1:1），src 之外的颜色不能混进来
#[test]
fn anisotropic_crop_does_not_bleed_neighbor_rows() {
    let mut r = renderer(ImageConfig::default());
    let m = r.cell_metrics();
    let (w, h) = (1024u32, 64u32);
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let c = if (16..48).contains(&y) {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        };
        for _ in 0..w {
            px.extend_from_slice(&c);
        }
    }
    let img = image(1, ImageFormat::Rgba, w, h, px);
    let mut p = place(&img, m, 0, 0, 1, 1, ImageLayer::AboveText);
    p.src = PixelRect {
        x: 0,
        y: 16,
        width: w,
        height: 32,
    };
    p.size_px = (32, 32);
    let mut snap = blank();
    snap.images = vec![p];
    let shot = draw(&mut r, &mut PaneView::default(), &mut snap);
    let worst = (0..32)
        .flat_map(|y| (0..32).map(move |x| (x, y)))
        .map(|(x, y)| shot.px(x, y)[2])
        .max()
        .unwrap();
    assert!(worst <= 2, "src 外的蓝色混进来了，最多 {worst}/255");
}
