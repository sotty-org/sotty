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
    preedit: bool,
}

impl Scene {
    fn new(r: &Renderer, selection: bool, preedit: bool) -> Scene {
        let mut pane = PaneView::default();
        if preedit {
            pane.set_preedit(Some(Preedit {
                text: "拼音".into(),
                cursor: None,
            }));
        }
        Scene {
            pane,
            selection,
            preedit,
        }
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
    let mut scene = Scene::new(&r, selection, preedit);
    let at_2x = scene.draw(&mut r);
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
        let want = Scene::new(&fresh, selection, preedit).draw(&mut fresh);
        let diff = got
            .chunks(4)
            .zip(want.chunks(4))
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(
            diff, 0,
            "selection={selection} preedit={preedit}: 换到 {scale}x 以后有 {diff} 个像素和新建的不一样"
        );
    }
    let back = scene.draw(&mut r);
    assert_eq!(back.len(), at_2x.len());
    assert!(back == at_2x, "换回 2x 以后和一开始的画面不一样");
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
