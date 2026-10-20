//! 换 scale factor（窗口在内置屏和外接屏之间移动，§7.2）：2x → 1x → 2x，每一步的画面都要和直接按
//! 新 scale 新建的渲染器逐像素一样。网格文字（含中文、emoji、框线）、选区、预编辑、图片、UI 文字和
//! 图标都在画面里；UI 每次按当前的测量重建（图标摆在量出来的文字宽度后面）。真实拖动窗口的效果仍由用户手动看（步骤见 §7.2）。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use kelp_core::{
    Cell, CellFlags, ImageData, ImageFormat, ImageId, ImageLayer, ImagePlacement, PixelRect,
    RenderSnapshot, SelectionSpan, ViewPoint,
};
use kelp_render::ui::{Icon, Rect, RectStyle, Rgba, TextLayout, TextStyle, UiFont, UiList, Weight};
use kelp_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneView, Preedit, RenderConfig, Renderer,
};

/// 窗口的逻辑尺寸
const W: f32 = 400.0;
const H: f32 = 160.0;
const BAR: f32 = 28.0;
const COLS: u16 = 24;
const ROWS: u16 = 4;

fn renderer(scale: f64) -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            cell_height: 1.0,
            fallback: Vec::new(),
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        glyphs: GlyphConfig {
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
        ..Default::default()
    };
    let size = ((W as f64 * scale) as u32, (H as f64 * scale) as u32);
    Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        size,
        scale,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap()
}

fn snapshot(with_selection: bool) -> RenderSnapshot {
    let mut s = RenderSnapshot::default();
    s.reset(COLS, ROWS);
    s.cursor.visible = true;
    s.cursor.point = ViewPoint { row: 1, col: 6 };
    let mut col = 0;
    for c in "ab 中文 😀 \u{2502}\u{256d}\u{2500}".chars() {
        let wide = matches!(c, '中' | '文' | '😀');
        s.rows[0].cells[col] = Cell {
            ch: c,
            flags: if wide {
                CellFlags::WIDE
            } else {
                CellFlags::empty()
            },
            ..Cell::BLANK
        };
        if wide {
            s.rows[0].cells[col + 1] = Cell {
                ch: ' ',
                flags: CellFlags::WIDE_SPACER,
                ..Cell::BLANK
            };
            col += 2;
        } else {
            col += 1;
        }
    }
    if with_selection {
        s.selection = Some(SelectionSpan {
            start: ViewPoint { row: 0, col: 1 },
            end: ViewPoint { row: 0, col: 5 },
            rectangular: false,
        });
    }
    s
}

/// 一张 8×8 的两色图，摆在第 2 行第 12 列起的 4×2 格（size_px 按当前度量算，内核就是这样给的）
fn image_at(r: &Renderer) -> ImagePlacement {
    let px: Vec<u8> = (0..64)
        .flat_map(|i| {
            if i % 8 < 4 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            }
        })
        .collect();
    let m = r.cell_metrics();
    ImagePlacement {
        image: Arc::new(ImageData {
            id: ImageId(1),
            format: ImageFormat::Rgba,
            width: 8,
            height: 8,
            data: Arc::from(px),
        }),
        row: 2,
        col: 12,
        offset_px: (0, 0),
        size_px: (4 * m.cell_w as u32, 2 * m.cell_h as u32),
        cols: 4,
        rows: 2,
        src: PixelRect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        },
        layer: ImageLayer::AboveText,
        z: 0,
    }
}

fn ui(r: &Renderer) -> UiList {
    let mut ui = UiList::new(r.text_measurer());
    ui.rect(
        Rect::new(0.0, 0.0, W, BAR),
        RectStyle {
            fill: Some(Rgba::rgb(40, 40, 46)),
            ..Default::default()
        },
    );
    let style = TextStyle {
        font: UiFont::System,
        size_pt: 12.0,
        weight: Weight::Regular,
        color: Rgba::rgb(230, 230, 230),
    };
    ui.icon(
        Rect::new(8.0, 8.0, 12.0, 12.0),
        Icon::Unlocked,
        Rgba::rgb(150, 150, 160),
    );
    // 图标紧跟在量出来的文字后面：测量用的 scale 不对时，位置就不对
    let m = ui.text([30.0, 6.0], "zsh — ~/项目", &style, TextLayout::default());
    ui.icon(
        Rect::new(30.0 + m.width.round() + 4.0, 8.0, 12.0, 12.0),
        Icon::Dot,
        Rgba::rgb(80, 160, 255),
    );
    ui
}

struct Scene {
    pane: PaneView,
    selection: bool,
}

impl Scene {
    fn new(selection: bool, preedit: bool) -> Scene {
        let mut pane = PaneView::default();
        if preedit {
            pane.set_preedit(Some(Preedit {
                text: "拼音".into(),
                cursor: None,
            }));
        }
        Scene { pane, selection }
    }

    /// 画到字形、图片都就绪，返回画面
    fn draw(&mut self, r: &mut Renderer) -> Vec<u8> {
        let mut snap = snapshot(self.selection);
        snap.images = vec![image_at(r)];
        let grid = Rect::new(0.0, BAR, W, H - BAR);
        // app 换屏以后会重新布局：每次都按当前的测量重建 UI
        let mut list = ui(r);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            snap.damage.full = true;
            snap.damage.images = true;
            let mut frame = r.begin_frame_at(Instant::now());
            frame.pane(&mut self.pane, &mut snap, grid);
            frame.ui(&mut list);
            if let FrameOutcome::Presented(st) = frame.present()
                && st.pending_rows == 0
                && r.image_stats().pending == 0
            {
                return r.read_offscreen().unwrap().2;
            }
            assert!(Instant::now() < deadline, "30 秒内没画完");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn check(selection: bool, preedit: bool) {
    let mut r = renderer(2.0);
    let mut scene = Scene::new(selection, preedit);
    let at_2x = scene.draw(&mut r);
    let (mut got_2x, mut fresh_2x) = (Vec::new(), Vec::new());
    for scale in [1.0, 2.0] {
        r.set_scale_factor(scale).unwrap();
        r.resize(((W as f64 * scale) as u32, (H as f64 * scale) as u32));
        let mut fresh = renderer(scale);
        assert_eq!(
            r.cell_metrics(),
            fresh.cell_metrics(),
            "{scale}x 度量不一样"
        );
        let got = scene.draw(&mut r);
        let want = Scene::new(selection, preedit).draw(&mut fresh);
        let diff = got
            .chunks(4)
            .zip(want.chunks(4))
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(
            diff, 0,
            "selection={selection} preedit={preedit}: 换到 {scale}x 以后有 {diff} 个像素和新建的不一样"
        );
        (got_2x, fresh_2x) = (got, want);
    }
    let back = scene.draw(&mut r);
    assert_eq!(back.len(), at_2x.len());
    if back != at_2x {
        // 偶发过一次（全量跑、负载高时），复现不了。失败时把能区分原因的信息都留下：是同一个渲染器
        // 第二次画得不一样（back 和上一帧 got_2x 不同），还是两个新建的渲染器第一帧就不一样
        // （at_2x 和 fresh_2x 不同）。两张图存在 CARGO_TARGET_TMPDIR 里
        let w = (W * 2.0) as usize;
        let summary = |a: &[u8], b: &[u8]| {
            let (mut n, mut x0, mut y0, mut x1, mut y1) = (0, usize::MAX, usize::MAX, 0, 0);
            for (i, (p, q)) in a.chunks(4).zip(b.chunks(4)).enumerate() {
                if p != q {
                    let (x, y) = (i % w, i / w);
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                    n += 1;
                }
            }
            if n == 0 {
                "一样".to_string()
            } else {
                format!("{n} 个像素不同，范围 x {x0}..={x1} y {y0}..={y1}")
            }
        };
        let dir = env!("CARGO_TARGET_TMPDIR");
        for (name, img) in [("first", &at_2x), ("back", &back)] {
            let path = format!("{dir}/scale-{selection}-{preedit}-{name}.png");
            let mut e = png::Encoder::new(
                std::fs::File::create(&path).unwrap(),
                w as u32,
                (H * 2.0) as u32,
            );
            e.set_color(png::ColorType::Rgba);
            e.set_depth(png::BitDepth::Eight);
            e.write_header().unwrap().write_image_data(img).unwrap();
        }
        panic!(
            "selection={selection} preedit={preedit}: 换回 2x 以后和一开始的画面不一样：{}。\
             和上一帧 2x 比：{}；一开始和新建渲染器的 2x 比：{}。图存在 {dir}",
            summary(&back, &at_2x),
            summary(&back, &got_2x),
            summary(&at_2x, &fresh_2x),
        );
    }
}

#[test]
fn scale_change_matches_a_fresh_renderer() {
    check(false, false);
}

#[test]
fn scale_change_with_selection() {
    check(true, false);
}

#[test]
fn scale_change_with_preedit() {
    check(false, true);
}

/// 状态条这类 UI：app 只在内容或位置变了时重建 UiList，换屏后逻辑坐标不变，列表不会重建。
/// 列表里只存文字和排版要求（不存测量结果），渲染端按当前 scale 重新排版：换 scale 以后拿旧列表画，
/// 要和新建的渲染器拿新列表画逐像素一样（包括按宽度截断的省略号）
#[test]
fn ui_lists_built_before_a_scale_change_follow_the_new_scale() {
    use kelp_render::ui::{Border, Overflow};
    let build = |r: &Renderer| {
        let mut ui = UiList::new(r.text_measurer());
        let area = Rect::new(8.0, H - 30.0, 220.0, 22.0);
        ui.rect(
            area,
            RectStyle {
                fill: Some(Rgba::rgb(40, 40, 40)),
                border: Some(Border {
                    width: 1.0,
                    color: Rgba::rgb(90, 90, 90),
                }),
                radius: 5.0,
            },
        );
        ui.push_clip(area);
        ui.text(
            [area.x + 8.0, area.y + 15.0],
            "https://example.com/a/very/long/path/that/does/not/fit/in/the/status/bar",
            &TextStyle {
                font: UiFont::System,
                size_pt: 11.0,
                weight: Weight::Regular,
                color: Rgba::rgb(230, 230, 230),
            },
            TextLayout {
                max_width: Some(area.w - 16.0),
                overflow: Overflow::Ellipsis,
            },
        );
        ui.pop_clip();
        ui
    };
    let draw = |r: &mut Renderer, ui: &mut UiList| {
        let mut frame = r.begin_frame();
        frame.ui(ui);
        assert!(matches!(frame.present(), FrameOutcome::Presented(_)));
        r.read_offscreen().unwrap().2
    };
    let mut r = renderer(2.0);
    let mut ui = build(&r);
    let at_2x = draw(&mut r, &mut ui);
    assert!(at_2x.chunks(4).any(|p| p[1] > 200), "没画出文字");
    r.set_scale_factor(1.0).unwrap();
    r.resize((W as u32, H as u32));
    let reused = draw(&mut r, &mut ui);
    let mut fresh = renderer(1.0);
    let mut fresh_ui = build(&fresh);
    let want = draw(&mut fresh, &mut fresh_ui);
    assert!(
        reused == want,
        "换到 1x 以后，旧的 UiList 画出来和新建的不一样"
    );
}

/// 启动和换 scale 以后的第一帧，ASCII（4 种样式）已经画好，不等 worker：字形缓存是新的，
/// 渲染器先同步预热 ASCII。同步预算设成 0，没有预热的话这些字全都会是 Pending
#[test]
fn ascii_is_ready_on_the_first_frame_after_startup_and_scale_change() {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            cell_height: 1.0,
            fallback: Vec::new(),
            language: None,
            thicken: false,
        },
        glyphs: GlyphConfig {
            sync_budget: Duration::ZERO,
            ..Default::default()
        },
        padding: 0.0,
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
    let ascii: Vec<char> = ('!'..='~').collect();
    let mut snap = RenderSnapshot::default();
    snap.reset(ascii.len() as u16, 4);
    let styles = [
        CellFlags::empty(),
        CellFlags::BOLD,
        CellFlags::ITALIC,
        CellFlags::BOLD | CellFlags::ITALIC,
    ];
    for (row, flags) in styles.into_iter().enumerate() {
        for (col, &ch) in ascii.iter().enumerate() {
            snap.rows[row].cells[col] = Cell {
                ch,
                flags,
                ..Cell::BLANK
            };
        }
    }
    let mut first_frame = |r: &mut Renderer, scale: f64| {
        let m = r.cell_metrics();
        r.resize((ascii.len() as u32 * m.cell_w as u32, 4 * m.cell_h as u32));
        snap.damage.full = true;
        let mut pane = PaneView::default();
        match r.render(&mut pane, &mut snap) {
            FrameOutcome::Presented(st) => {
                assert_eq!(
                    st.pending_rows, 0,
                    "{scale}x 第一帧有 ASCII 还没画上: {st:?}"
                )
            }
            other => panic!("{scale}x 第一帧: {other:?}"),
        }
    };
    first_frame(&mut r, 2.0);
    r.set_scale_factor(1.0).unwrap();
    first_frame(&mut r, 1.0);
}
