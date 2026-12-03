//! 分屏 chrome 走真实的离屏渲染（`docs/design/splits.md` §3）：2x2 分屏，左上是焦点 pane。
//! 失焦变暗只让没有焦点的 pane 朝黑色变暗，焦点 pane 不变；分隔线画在 pane 之间的缝里。
//!
//! 对比图：`SOTTY_SPLIT_PREVIEW=<目录> cargo test -p sotty-appcore --test split_chrome -- --ignored`
//! 写出深浅两套主题、五档 `unfocused_split_opacity` 的图（黑色叠加），另外几个背景不是纯黑的深色
//! 主题在 0.7 时黑色叠加和背景色叠加各一张，对比深色主题会不会变难看。
#![cfg(target_os = "macos")]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_appcore::pane_tree::{Layout, LayoutParams, PaneId, PaneIds, PaneTree, SplitDir};
use sotty_appcore::split_chrome;
use sotty_core::{
    ClipboardPolicy, GridSize, Identity, RenderSnapshot, Rgb, TermConfig, TerminalCore,
};
use sotty_render::theme::{Theme, ThemeOverrides, builtin_themes};
use sotty_render::ui::{Rect, UiList};
use sotty_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneView, RenderConfig, Renderer,
};

const SCALE: f32 = 2.0;
/// 逻辑像素
const PADDING: f32 = 4.0;

/// 和 sotty-render 的 golden `splits.png` 同一个场景：左上、右上、左下、右下
const FEEDS: [&str; 4] = [
    "focused\r\n$ ls\x1b[2;5H",
    "\x1b[4 qbar\r\n\x1b[32mgreen\x1b[0m",
    "\x1b[6 q中文\r\nabc",
    "\x1b]11;rgb:30/30/60\x1b\\osc 11\r\nbg",
];

struct Image {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Image {
    fn at(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.w + x) * 4;
        self.px[i..i + 4].try_into().unwrap()
    }

    /// 矩形（逻辑像素，四边各往里缩 `inset` 个物理像素）里每个像素和 `bg` 的差加起来。
    /// `bg` 是黑色时就是 RGB 的总和
    fn ink(&self, r: Rect, inset: usize, bg: Rgb) -> u64 {
        let (x0, y0) = (
            (r.x * SCALE) as usize + inset,
            (r.y * SCALE) as usize + inset,
        );
        let (x1, y1) = (
            ((r.x + r.w) * SCALE) as usize - inset,
            ((r.y + r.h) * SCALE) as usize - inset,
        );
        let mut sum = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = self.at(x, y);
                sum += [
                    p[0].abs_diff(bg.r),
                    p[1].abs_diff(bg.g),
                    p[2].abs_diff(bg.b),
                ]
                .iter()
                .map(|&d| d as u64)
                .sum::<u64>();
            }
        }
        sum
    }
}

struct Scene {
    img: Image,
    layout: Layout,
    focused: PaneId,
    /// 每个 pane 的默认背景，按 `layout.panes` 的顺序
    bgs: Vec<Rgb>,
}

/// `fill` 是变暗层的颜色（`unfocused_split_fill`）
fn render(theme: &Theme, opacity: f32, fill: Rgb) -> Scene {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 14.0,
            cell_height: 1.0,
            fallback: Vec::new(),
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        padding: PADDING,
        glyphs: GlyphConfig {
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
        theme: theme.clone(),
        ..Default::default()
    };
    let mut r = Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        (1, 1),
        SCALE as f64,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap();
    let m = r.cell_metrics();
    let pad = (PADDING * SCALE) as u32;
    let pane_w = 12 * m.cell_w as u32 + 2 * pad + 6;
    let pane_h = 3 * m.cell_h as u32 + 2 * pad;
    // 分隔线 1 pt = 2 物理像素
    let size = (2 * pane_w + 2, 2 * pane_h + 2);
    r.resize(size);
    let p = LayoutParams {
        area: Rect::new(0.0, 0.0, size.0 as f32 / SCALE, size.1 as f32 / SCALE),
        scale: SCALE,
        divider: 1.0,
        min: (
            (10 * m.cell_w as u32 + 2 * pad) as f32 / SCALE,
            (3 * m.cell_h as u32 + 2 * pad) as f32 / SCALE,
        ),
    };
    let mut ids = PaneIds::default();
    let [a, b, c, d] = [ids.alloc(), ids.alloc(), ids.alloc(), ids.alloc()];
    let mut tree = PaneTree::new(a);
    assert!(tree.split(a, SplitDir::Right, b, &p));
    assert!(tree.split(a, SplitDir::Down, c, &p));
    assert!(tree.split(b, SplitDir::Down, d, &p));
    tree.focus(a);
    let mut layout = Layout::default();
    tree.layout(&p, &mut layout);
    let feed_of = |id: PaneId| FEEDS[[a, b, c, d].iter().position(|x| *x == id).unwrap()];
    let mut panes: Vec<_> = layout
        .panes
        .iter()
        .map(|&(id, rect)| {
            let g = r.grid_size_for(rect);
            let mut term = sotty_vt::Terminal::new(TermConfig {
                size: GridSize {
                    cols: g.cols,
                    rows: g.rows,
                    cell_width_px: m.cell_w,
                    cell_height_px: m.cell_h,
                },
                scrollback_bytes: 1 << 20,
                palette: theme.palette(),
                identity: Identity {
                    name: "Sotty".into(),
                    version: "0".into(),
                },
                clipboard: ClipboardPolicy::default(),
                sync_timeout: Duration::from_millis(150),
            });
            term.advance(feed_of(id).as_bytes(), Instant::now());
            let mut view = PaneView::default();
            view.set_focused(id == tree.focused());
            (id, term, RenderSnapshot::default(), view, rect)
        })
        .collect();
    let colors = r.theme().ui.clone();
    let mut ui = UiList::new(r.text_measurer());
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut bgs = Vec::new();
    loop {
        let mut f = r.begin_frame();
        bgs.clear();
        for (_, term, snap, view, rect) in &mut panes {
            term.snapshot(snap);
            bgs.push(snap.palette.bg);
            f.pane(view, snap, *rect);
        }
        split_chrome::build(&mut ui, &layout, tree.focused(), fill, opacity, &colors);
        f.ui(&mut ui);
        match f.present() {
            FrameOutcome::Presented(_) => break,
            FrameOutcome::NeedsRedraw(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            other => panic!("渲染没有完成: {other:?}"),
        }
    }
    let (w, h, px) = r.read_offscreen().unwrap();
    Scene {
        img: Image {
            w: w as usize,
            h: h as usize,
            px,
        },
        layout,
        focused: tree.focused(),
        bgs,
    }
}

const BLACK: Rgb = split_chrome::DEFAULT_UNFOCUSED_FILL;

/// 深色、浅色主题都一样：盖一层 30% 的黑色，失焦 pane 每个像素剩约 70% 的亮度（包括背景）
#[test]
fn unfocused_panes_darken_toward_black() {
    for theme in [Theme::dark(), Theme::light()] {
        let plain = render(&theme, 1.0, BLACK);
        let dim = render(&theme, 0.7, BLACK);
        for (k, &(id, rect)) in plain.layout.panes.iter().enumerate() {
            assert!(
                plain.img.ink(rect, 3, plain.bgs[k]) > 0,
                "pane {k} 里要有字"
            );
            // 缩进 3 px：不算 opacity = 1 时焦点 pane 四周的边框
            let (before, after) = (plain.img.ink(rect, 3, BLACK), dim.img.ink(rect, 3, BLACK));
            if id == plain.focused {
                assert_eq!(before, after, "{}: 焦点 pane 不变", theme.name);
            } else {
                let ratio = after as f64 / before as f64;
                assert!(
                    (0.68..0.72).contains(&ratio),
                    "{} pane {k}: {ratio}",
                    theme.name
                );
            }
        }
        assert_dividers(&theme, &plain);
        assert_dividers(&theme, &dim);
    }
}

fn assert_dividers(theme: &Theme, scene: &Scene) {
    let sep = theme.ui.separator;
    for d in &scene.layout.dividers {
        let (x, y) = (
            ((d.rect.x + d.rect.w / 2.0) * SCALE) as usize,
            ((d.rect.y + d.rect.h / 2.0) * SCALE) as usize,
        );
        assert_eq!(scene.img.at(x, y), [sep.r, sep.g, sep.b, 255], "{d:?}");
    }
}

fn write_png(path: &Path, img: &Image) {
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(path).unwrap()),
        img.w as u32,
        img.h as u32,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .unwrap()
        .write_image_data(&img.px)
        .unwrap();
}

/// 对比图：`<主题>-<opacity>.png`（黑色叠加）；`<自带主题>-{black,bg}-0.7.png` 是背景不是纯黑的
/// 深色主题在 0.7 时用黑色、用背景色叠加的（Sotty Dark 的背景就是 #000000，两种一样）
#[test]
#[ignore = "只在 SOTTY_SPLIT_PREVIEW 指定目录时出对比图"]
fn preview() {
    let Some(dir) = std::env::var_os("SOTTY_SPLIT_PREVIEW") else {
        return;
    };
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).unwrap();
    for (name, theme) in [("dark", Theme::dark()), ("light", Theme::light())] {
        for opacity in [1.0, 0.85, 0.8, 0.7, 0.6] {
            let scene = render(&theme, opacity, BLACK);
            write_png(&dir.join(format!("{name}-{opacity}.png")), &scene.img);
        }
    }
    for name in ["Dracula", "Solarized Dark", "Catppuccin Mocha"] {
        let src = builtin_themes().iter().find(|(n, _)| *n == name).unwrap().1;
        let theme = Theme::from_toml(src, &ThemeOverrides::default()).unwrap().0;
        let file = name.to_lowercase().replace(' ', "-");
        for (kind, fill) in [("black", BLACK), ("bg", theme.terminal.bg)] {
            let scene = render(&theme, 0.7, fill);
            write_png(&dir.join(format!("{file}-{kind}-0.7.png")), &scene.img);
        }
    }
}
