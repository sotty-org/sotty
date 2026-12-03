//! 画 Sotty 的 app 图标：浅色连续圆角方块，中间一个深色圆，圆里一个白色的 `>_`，底下一层投影。
//!
//! 用户 2026-11-12 从 macosicons.com 上设计师做的终端图标里挑了几个方向，选定这一版（记录在
//! 仓库根目录的 `DESIGN.md`）。每个尺寸按目标分辨率直接画，不从 1024 缩。
//!
//! - 画布 1024，方块是 n=5 的超椭圆（中心 512，半径 412，即 824 宽），描一圈 4 宽的浅灰边；
//! - 投影：方块形状下移 12、模糊 σ=16（三次盒式模糊近似高斯）、黑色、不透明度 0.22；
//! - 方块里的图案按"方块就是 1024 见方的画面"设计（`art` 里的坐标），再缩进 824 的方块；
//! - iOS 图标就是这个画面本身：1024 见方、铺满、不透明，圆角由系统裁，所以两个平台上
//!   深色圆和 `>_` 占方块的比例相同。
//!
//! 输出 sotty-icon-<尺寸>.png（16 到 1024）、Sotty.icns（用 macOS 的 iconutil 合成）和
//! sotty-icon-ios.png，提交在 assets/icon/ 里，打包直接用 Sotty.icns；sotty-ios 仓库的
//! App/Assets.xcassets/AppIcon.appiconset/AppIcon.png 是 sotty-icon-ios.png 的拷贝。
//! 改了这里要重新生成并一起提交，再更新 sotty-ios 里那份：
//!
//!     cargo run -p sotty-render --example make_icon -- assets/icon

use std::{fs, path::Path, process::Command};

use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap,
    Point, PremultipliedColorU8, Rect, SpreadMode, Stroke, Transform,
};

const SIZES: [u32; 7] = [16, 32, 64, 128, 256, 512, 1024];

const CENTER: f32 = 512.0;
const RADIUS: f32 = 412.0;
const EXPONENT: f32 = 5.0;
const EDGE: [u8; 3] = [0xE3, 0xE3, 0xE8];
const EDGE_WIDTH: f32 = 4.0;
const SHADOW_OFFSET: f32 = 12.0;
const SHADOW_SIGMA: f32 = 16.0;
const SHADOW_OPACITY: f32 = 0.22;
const TILE_TOP: [u8; 3] = [0xFF, 0xFF, 0xFF];
const TILE_BOTTOM: [u8; 3] = [0xEC, 0xEC, 0xF0];
const DISC: [u8; 3] = [0x26, 0x29, 0x34];
const INK: [u8; 3] = [0xFF, 0xFF, 0xFF];

/// 图案在 1024 见方画面里的几何。`>` 高 240、宽 134.4，`_` 宽 148.8，中间隔 38.4，
/// 整组水平居中；两者底边对齐在 632。
mod art {
    pub const DISC_RADIUS: f32 = 370.0;
    pub const STROKE: f32 = 54.0;
    pub const TOP: f32 = 392.0;
    pub const BOTTOM: f32 = 632.0;
    pub const CHEVRON_LEFT: f32 = 351.2;
    pub const CHEVRON_WIDTH: f32 = 134.4;
    pub const BAR_LEFT: f32 = 524.0;
    pub const BAR_WIDTH: f32 = 148.8;
    pub const BAR_HEIGHT: f32 = 49.68;
}

fn color([r, g, b]: [u8; 3]) -> Color {
    Color::from_rgba8(r, g, b, 255)
}

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

fn squircle() -> tiny_skia::Path {
    let mut pb = PathBuilder::new();
    let steps = 720;
    for i in 0..steps {
        let t = i as f32 / steps as f32 * std::f32::consts::TAU;
        let (s, c) = t.sin_cos();
        let x = CENTER + RADIUS * c.signum() * c.abs().powf(2.0 / EXPONENT);
        let y = CENTER + RADIUS * s.signum() * s.abs().powf(2.0 / EXPONENT);
        if i == 0 {
            pb.move_to(x, y)
        } else {
            pb.line_to(x, y)
        }
    }
    pb.close();
    pb.finish().unwrap()
}

/// 三次盒式模糊，近似高斯；`a` 是行优先的 alpha。
fn blur(a: &mut [f32], size: usize, sigma: f32) {
    let r = (((12.0 * sigma * sigma / 3.0 + 1.0).sqrt() - 1.0) / 2.0)
        .round()
        .max(1.0) as isize;
    let mut tmp = vec![0.0; a.len()];
    for _ in 0..3 {
        box_pass(a, &mut tmp, size, r, true);
        box_pass(&tmp, a, size, r, false);
    }
}

fn box_pass(src: &[f32], dst: &mut [f32], size: usize, r: isize, horizontal: bool) {
    let n = size as isize;
    let at = |line: isize, i: isize| {
        let i = i.clamp(0, n - 1);
        (if horizontal {
            line * n + i
        } else {
            i * n + line
        }) as usize
    };
    for line in 0..n {
        let mut sum: f32 = (-r..=r).map(|i| src[at(line, i)]).sum();
        for i in 0..n {
            dst[at(line, i)] = sum / (2 * r + 1) as f32;
            sum += src[at(line, i + r + 1)] - src[at(line, i - r)];
        }
    }
}

fn ground(top: f32, bottom: f32) -> Paint<'static> {
    let mut fill = paint(Color::WHITE);
    fill.shader = LinearGradient::new(
        Point::from_xy(0.0, top),
        Point::from_xy(0.0, bottom),
        vec![
            GradientStop::new(0.0, color(TILE_TOP)),
            GradientStop::new(1.0, color(TILE_BOTTOM)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    )
    .unwrap();
    fill
}

/// macOS 图标：画布里留透明边，方块和投影由图标自己画。
fn render_mac(size: u32) -> Pixmap {
    let scale = size as f32 / 1024.0;
    let canvas = Transform::from_scale(scale, scale);
    let tile = squircle();
    let mut pixmap = Pixmap::new(size, size).unwrap();

    // 投影：方块形状画进 alpha，下移、模糊，再当黑色铺底。
    let mut mask = Pixmap::new(size, size).unwrap();
    let down = canvas.pre_translate(0.0, SHADOW_OFFSET);
    mask.fill_path(&tile, &paint(Color::BLACK), FillRule::Winding, down, None);
    let mut alpha: Vec<f32> = mask
        .pixels()
        .iter()
        .map(|p| p.alpha() as f32 / 255.0)
        .collect();
    blur(&mut alpha, size as usize, SHADOW_SIGMA * scale);
    for (px, a) in pixmap.pixels_mut().iter_mut().zip(alpha) {
        let a = (a * SHADOW_OPACITY * 255.0).round() as u8;
        *px = PremultipliedColorU8::from_rgba(0, 0, 0, a).unwrap();
    }

    let fill = ground(CENTER - RADIUS, CENTER + RADIUS);
    pixmap.fill_path(&tile, &fill, FillRule::Winding, canvas, None);
    let edge = Stroke {
        width: EDGE_WIDTH,
        ..Stroke::default()
    };
    pixmap.stroke_path(&tile, &paint(color(EDGE)), &edge, canvas, None);

    // 图案：把 1024 见方的画面缩进方块。
    let k = 2.0 * RADIUS / 1024.0;
    draw_art(
        &mut pixmap,
        canvas
            .pre_translate(CENTER - RADIUS, CENTER - RADIUS)
            .pre_scale(k, k),
    );
    pixmap
}

/// iOS 图标：方块的画面铺满整张图，圆角由系统裁，不画投影和描边。
fn render_ios() -> Pixmap {
    let mut pixmap = Pixmap::new(1024, 1024).unwrap();
    let full = Rect::from_xywh(0.0, 0.0, 1024.0, 1024.0).unwrap();
    pixmap.fill_rect(full, &ground(0.0, 1024.0), Transform::identity(), None);
    draw_art(&mut pixmap, Transform::identity());
    pixmap
}

/// 画深色圆和 `>_`；`art` 把 1024 见方的画面放到目标位置。
fn draw_art(pixmap: &mut Pixmap, art: Transform) {
    let disc = PathBuilder::from_circle(512.0, 512.0, art::DISC_RADIUS).unwrap();
    pixmap.fill_path(&disc, &paint(color(DISC)), FillRule::Winding, art, None);

    let ink = paint(color(INK));
    let half = art::STROKE / 2.0;
    let mut chevron = PathBuilder::new();
    chevron.move_to(art::CHEVRON_LEFT + half, art::TOP + half);
    chevron.line_to(
        art::CHEVRON_LEFT + art::CHEVRON_WIDTH - half,
        (art::TOP + art::BOTTOM) / 2.0,
    );
    chevron.line_to(art::CHEVRON_LEFT + half, art::BOTTOM - half);
    let round = |width| Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(
        &chevron.finish().unwrap(),
        &ink,
        &round(art::STROKE),
        art,
        None,
    );

    // `_` 是两端全圆的胶囊，画成一条圆头线段。
    let r = art::BAR_HEIGHT / 2.0;
    let mut bar = PathBuilder::new();
    bar.move_to(art::BAR_LEFT + r, art::BOTTOM - r);
    bar.line_to(art::BAR_LEFT + art::BAR_WIDTH - r, art::BOTTOM - r);
    pixmap.stroke_path(
        &bar.finish().unwrap(),
        &ink,
        &round(art::BAR_HEIGHT),
        art,
        None,
    );
}

fn write_png(path: &Path, pixmap: &Pixmap) {
    // 不透明的图（iOS 图标）写成 RGB：App Store 拒收带 alpha 通道的 app 图标。
    let opaque = pixmap.pixels().iter().all(|p| p.alpha() == 255);
    let data: Vec<u8> = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
                .into_iter()
                .take(if opaque { 3 } else { 4 })
        })
        .collect();
    let mut encoder = png::Encoder::new(
        fs::File::create(path).unwrap(),
        pixmap.width(),
        pixmap.height(),
    );
    encoder.set_color(if opaque {
        png::ColorType::Rgb
    } else {
        png::ColorType::Rgba
    });
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&data)
        .unwrap();
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .expect("usage: make_icon <output-dir>");
    let out = Path::new(&out);
    fs::create_dir_all(out).unwrap();
    // iconset 要的文件名：每个点尺寸一份 1x、一份 2x。
    let iconset = std::env::temp_dir().join(format!("sotty-{}.iconset", std::process::id()));
    fs::create_dir_all(&iconset).unwrap();
    for size in SIZES {
        let path = out.join(format!("sotty-icon-{size}.png"));
        write_png(&path, &render_mac(size));
        for (points, suffix) in [(size, ""), (size / 2, "@2x")] {
            if [16, 32, 128, 256, 512].contains(&points) {
                fs::copy(
                    &path,
                    iconset.join(format!("icon_{points}x{points}{suffix}.png")),
                )
                .unwrap();
            }
        }
    }
    let status = Command::new("iconutil")
        .args(["-c", "icns", "-o"])
        .arg(out.join("Sotty.icns"))
        .arg(&iconset)
        .status()
        .unwrap();
    fs::remove_dir_all(&iconset).unwrap();
    assert!(status.success(), "iconutil failed");
    write_png(&out.join("sotty-icon-ios.png"), &render_ios());
}
