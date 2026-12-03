//! 内嵌图片端到端：sotty-vt 处理 kitty graphics 的 APC 序列，渲染端按快照画出来，逐像素检查。
//! 三个场景和 sotty-52 的 gen_apc.py 生成的样本一致（这里用 Rust 重新生成同样的字节）：
//! RGBA 的原始尺寸和 c/r + 偏移 + z<0 摆放、分块传输的 PNG、Unicode placeholder。
//! 设置 `SOTTY_SCREENSHOT_DIR` 时存截图。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::{
    CellFlags, ClipboardPolicy, GridSize, Identity, ImageFormat, ImageLayer, Palette,
    RenderSnapshot, TermConfig, TerminalCore,
};
use sotty_render::{
    CellMetrics, FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneView, RenderConfig,
    Renderer,
};

const COLS: u16 = 80;
const ROWS: u16 = 24;

fn renderer() -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            cell_height: 1.0,
            fallback: Vec::new(),
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        padding: 0.0,
        glyphs: GlyphConfig {
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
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
    r.resize((COLS as u32 * m.cell_w as u32, ROWS as u32 * m.cell_h as u32));
    r
}

fn terminal(m: CellMetrics) -> sotty_vt::Terminal {
    sotty_vt::Terminal::new(TermConfig {
        size: GridSize {
            cols: COLS,
            rows: ROWS,
            cell_width_px: m.cell_w,
            cell_height_px: m.cell_h,
        },
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    })
}

// ---- 和 gen_apc.py 相同的样本 ----

/// 标准 base64（带 = 填充）。测试专用，不为它引入依赖
fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn apc(ctrl: &str, payload: &[u8]) -> Vec<u8> {
    let mut v = b"\x1b_G".to_vec();
    v.extend_from_slice(ctrl.as_bytes());
    v.push(b';');
    v.extend_from_slice(b64(payload).as_bytes());
    v.extend_from_slice(b"\x1b\\");
    v
}

/// 没有载荷的控制序列，`;` 也省掉（`ESC _G a=p,i=7 ESC \`，kitty 允许这样写）
fn apc_bare(ctrl: &str) -> Vec<u8> {
    let mut v = b"\x1b_G".to_vec();
    v.extend_from_slice(ctrl.as_bytes());
    v.extend_from_slice(b"\x1b\\");
    v
}

/// 渐变：R 随 x，G 随 y，B 固定，不透明
fn grad_px(w: u32, h: u32, b: u8, x: u32, y: u32) -> [u8; 3] {
    [(x * 255 / (w - 1)) as u8, (y * 255 / (h - 1)) as u8, b]
}

fn grad(w: u32, h: u32, b: u8) -> Vec<u8> {
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let [r, g, b] = grad_px(w, h, b, x, y);
            [r, g, b, 255]
        })
        .collect()
}

fn sample_rgba() -> Vec<u8> {
    let mut v = b"RGBA 64x32 native:\r\n".to_vec();
    v.extend(apc("a=T,f=32,s=64,v=32,i=1,q=2", &grad(64, 32, 64)));
    v.extend_from_slice(b"\r\n\r\n\r\nRGBA c=20,r=3 + X=4,Y=6 offset, z=-1 under this text:\r\n");
    v.extend(apc("a=p,i=1,p=2,c=20,r=3,X=4,Y=6,z=-1,C=1,q=2", b""));
    v.extend_from_slice(b"text drawn over the image\r\n\r\n\r\n\r\n");
    v
}

fn sample_png() -> Vec<u8> {
    let mut png_data = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_data, 48, 48);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&grad(48, 48, 200))
            .unwrap();
    }
    let p = b64(&png_data);
    let chunks: Vec<&[u8]> = p.as_bytes().chunks(512).collect();
    let mut v = b"PNG 48x48, chunked:\r\n".to_vec();
    for (k, c) in chunks.iter().enumerate() {
        let m = if k + 1 < chunks.len() { 1 } else { 0 };
        let ctrl = if k == 0 {
            format!("a=T,f=100,i=2,q=2,m={m}")
        } else {
            format!("m={m}")
        };
        v.extend_from_slice(b"\x1b_G");
        v.extend_from_slice(ctrl.as_bytes());
        v.push(b';');
        v.extend_from_slice(c);
        v.extend_from_slice(b"\x1b\\");
    }
    v.extend_from_slice(b"\r\n\r\n\r\n\r\n");
    v
}

/// `z` 不为 0 时加在虚拟摆放上：z < 0 时图在文字下面，placeholder 格子不画字形这一条才看得出来
fn sample_placeholder(z: i32) -> Vec<u8> {
    const D: [char; 5] = ['\u{0305}', '\u{030D}', '\u{030E}', '\u{0310}', '\u{0312}'];
    let ph = '\u{10EEEE}';
    let mut v = apc("a=t,f=32,s=64,v=32,i=42,q=2", &grad(64, 32, 255));
    let z = if z == 0 {
        String::new()
    } else {
        format!(",z={z}")
    };
    v.extend(apc(&format!("a=p,U=1,i=42,c=8,r=2{z},q=2"), b""));
    v.extend_from_slice(b"placeholder 8x2 (fg 38;5;42):\r\n");
    // 每行只有第一格带行、列变音符（列 0），后面的格子靠内核推断
    for &row_mark in &D[..2] {
        let mut line = String::from("\x1b[38;5;42m");
        line.push(ph);
        line.push(row_mark);
        line.push(D[0]);
        for _ in 1..8 {
            line.push(ph);
        }
        line.push_str("\x1b[39m\r\n");
        v.extend_from_slice(line.as_bytes());
    }
    v
}

// ---- 画面 ----

struct Shot {
    w: usize,
    rgba: Vec<u8>,
}

impl Shot {
    fn px(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.w + x) * 4;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2]]
    }
}

fn run(sample: &[u8], name: &str) -> (Renderer, RenderSnapshot, Shot) {
    let mut r = renderer();
    let mut t = terminal(r.cell_metrics());
    t.advance(sample, Instant::now());
    let mut snap = RenderSnapshot::default();
    let mut pane = PaneView::default();
    // 和 image.rs 一样给足余量：debug 构建在负载高时解码要好几秒，只有失败时才会等满
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        t.snapshot(&mut snap);
        match r.render(&mut pane, &mut snap) {
            FrameOutcome::Presented(_) | FrameOutcome::NeedsRedraw(_) => {}
            other => panic!("{other:?}"),
        }
        if r.image_stats().pending == 0 {
            break;
        }
        assert!(Instant::now() < deadline, "图片 5 秒内没解码完");
        std::thread::sleep(Duration::from_millis(2));
    }
    let (w, h, rgba) = r.read_offscreen().unwrap();
    save(name, w, h, &rgba);
    (
        r,
        snap,
        Shot {
            w: w as usize,
            rgba,
        },
    )
}

fn save(name: &str, w: u32, h: u32, img: &[u8]) {
    let Some(dir) = std::env::var_os("SOTTY_SCREENSHOT_DIR") else {
        return;
    };
    let path = std::path::Path::new(&dir).join(name);
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(&path).unwrap()),
        w,
        h,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(img).unwrap();
}

/// 原图按 1:1 画在 (x0, y0)：每个像素都和原图一致
fn assert_native(shot: &Shot, x0: usize, y0: usize, w: u32, h: u32, b: u8) {
    for y in 0..h {
        for x in 0..w {
            assert_eq!(
                shot.px(x0 + x as usize, y0 + y as usize),
                grad_px(w, h, b, x, y),
                "原图 ({x}, {y})"
            );
        }
    }
}

/// 渐变（w × h）中从第 `src_y` 行起的 `src_h` 行被拉伸到 dw × dh。线性过滤下，屏幕像素中心对应的
/// 纹理坐标先夹在 src 内缩半个像素的范围里（和 shader 一样），再线性插值；渐变本身是线性的，
/// 所以期望值可以直接算出来
#[allow(clippy::too_many_arguments)]
fn expected_scaled(
    (w, h, b): (u32, u32, u8),
    (src_y, src_h): (u32, u32),
    (dw, dh): (f32, f32),
    sx: f32,
    sy: f32,
) -> [f32; 3] {
    let u = ((sx + 0.5) / dw * w as f32).clamp(0.5, w as f32 - 0.5) - 0.5;
    let v = ((sy + 0.5) / dh * src_h as f32).clamp(0.5, src_h as f32 - 0.5) - 0.5 + src_y as f32;
    [
        u * 255.0 / (w - 1) as f32,
        v * 255.0 / (h - 1) as f32,
        b as f32,
    ]
}

fn close(p: [u8; 3], e: [f32; 3], tol: f32) -> bool {
    p.iter().zip(e).all(|(&a, b)| (a as f32 - b).abs() <= tol)
}

#[test]
fn rgba_native_and_scaled_placements() {
    let (r, snap, shot) = run(&sample_rgba(), "vt_image_rgba.png");
    let m = r.cell_metrics();
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    assert_eq!(snap.images.len(), 2, "{:#?}", snap.images);
    // 内核按 (layer, z) 排序：BelowText 在前
    let (below, native) = (&snap.images[0], &snap.images[1]);
    assert_eq!(native.image.format, ImageFormat::Rgba);
    assert_eq!(
        (native.row, native.col, native.size_px, native.layer),
        (1, 0, (64, 32), ImageLayer::AboveText)
    );
    assert_eq!(below.layer, ImageLayer::BelowText);
    assert_eq!(below.offset_px, (4, 6));
    // 给了 c/r 时 size_px 扣掉偏移（sotty-52 的修正）
    assert_eq!(below.size_px, (20 * cw as u32 - 4, 3 * ch as u32 - 6));
    assert_eq!((below.cols, below.rows), (20, 3));

    assert_native(&shot, 0, ch, 64, 32, 64);

    // 拉伸的那次：从 (4, row*ch + 6) 开始，正好铺到第 20 列、第 row+3 行的边上
    let row = below.row as usize;
    let (x0, y0) = (4usize, row * ch + 6);
    let (dw, dh) = (below.size_px.0 as f32, below.size_px.1 as f32);
    // 文字只在第一行（C=1 光标不动，文字从摆放所在行开始写），后两行没有字，逐像素比较
    for y in ch - 6..(dh as usize) {
        for x in 0..dw as usize {
            let e = expected_scaled((64, 32, 64), (0, 32), (dw, dh), x as f32, y as f32);
            let p = shot.px(x0 + x, y0 + y);
            assert!(close(p, e, 2.0), "拉伸 ({x}, {y}): {p:?} vs {e:?}");
        }
    }
    let bg = [snap.palette.bg.r, snap.palette.bg.g, snap.palette.bg.b];
    let bottom = (row + 3) * ch;
    assert_eq!(shot.px(cw, bottom), bg, "下边界外");
    assert_eq!(shot.px(20 * cw, bottom - 1), bg, "右边界外");
    assert_ne!(shot.px(20 * cw - 1, bottom - 1), bg, "右下角在图里");
    // 文字画在图上面：第一行里有明显偏离渐变的像素（字形）
    let glyph = (0..20 * cw - 4)
        .flat_map(|x| (0..ch - 6).map(move |y| (x, y)))
        .filter(|&(x, y)| {
            let e = expected_scaled((64, 32, 64), (0, 32), (dw, dh), x as f32, y as f32);
            !close(shot.px(x0 + x, y0 + y), e, 40.0)
        })
        .count();
    assert!(
        glyph > 50,
        "BelowText 图上面应当能看到文字，只有 {glyph} 个像素"
    );
}

/// 复查：`a=p` 后面不带 `;`（没有载荷）的摆放命令也要认
#[test]
fn placement_without_a_semicolon_is_accepted() {
    let mut v = b"bare a=p:\r\n".to_vec();
    v.extend(apc("a=t,f=32,s=16,v=8,i=7,q=2", &grad(16, 8, 128)));
    v.extend(apc_bare("a=p,i=7,q=2"));
    v.extend_from_slice(b"\r\n");
    let (r, snap, shot) = run(&v, "vt_image_bare.png");
    assert_eq!(snap.images.len(), 1, "{:#?}", snap.images);
    let p = &snap.images[0];
    assert_eq!((p.row, p.col, p.size_px), (1, 0, (16, 8)));
    assert_native(&shot, 0, r.cell_metrics().cell_h as usize, 16, 8, 128);
}

#[test]
fn chunked_png_is_decoded_by_the_renderer() {
    let (r, snap, shot) = run(&sample_png(), "vt_image_png.png");
    let ch = r.cell_metrics().cell_h as usize;
    assert_eq!(snap.images.len(), 1, "{:#?}", snap.images);
    let p = &snap.images[0];
    assert_eq!(p.image.format, ImageFormat::Png);
    assert_eq!((p.row, p.col, p.size_px), (1, 0, (48, 48)));
    assert_native(&shot, 0, ch, 48, 48, 200);
    assert_eq!(r.image_stats().ready, 1);
}

#[test]
fn unicode_placeholders_show_the_image_without_glyphs() {
    placeholders(0, ImageLayer::AboveText, "vt_image_placeholder.png");
}

/// 图在文字下面时，U+10EEEE 如果被当成普通字符画出来（方块），就会盖在图上
#[test]
fn unicode_placeholders_below_text_draw_no_glyphs() {
    placeholders(-1, ImageLayer::BelowText, "vt_image_placeholder_below.png");
}

fn placeholders(z: i32, layer: ImageLayer, shot_name: &str) {
    let (r, snap, shot) = run(&sample_placeholder(z), shot_name);
    let m = r.cell_metrics();
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    assert_eq!(snap.images.len(), 2, "{:#?}", snap.images);
    for (k, p) in snap.images.iter().enumerate() {
        assert_eq!((p.row, p.col), (1 + k as i32, 0));
        assert_eq!((p.src.y, p.src.height), (16 * k as u32, 16));
        assert_eq!((p.cols, p.rows), (8, 1));
        assert_eq!(p.layer, layer);
    }
    for row in 1..=2 {
        for c in 0..8 {
            assert!(
                snap.rows[row].cells[c]
                    .flags
                    .contains(CellFlags::IMAGE_PLACEHOLDER),
                "({row}, {c})"
            );
        }
    }
    // 两行拼起来就是整张图拉伸到 8×2 格：逐像素和期望的渐变比较，没有字形（U+10EEEE 的方块）
    let (dw, dh) = (
        snap.images[0].size_px.0 as f32,
        snap.images[0].size_px.1 as f32,
    );
    for k in 0..2 {
        for y in 0..dh as usize {
            for x in 0..dw as usize {
                // 每行各自只取原图的一半，线性过滤夹在这一半里
                let src = (16 * k as u32, 16);
                let e = expected_scaled((64, 32, 255), src, (dw, dh), x as f32, y as f32);
                let p = shot.px(x, (1 + k) * ch + y);
                assert!(close(p, e, 2.0), "第 {k} 行 ({x}, {y}): {p:?} vs {e:?}");
            }
        }
    }
    assert_eq!(dw as usize, 8 * cw);
}
