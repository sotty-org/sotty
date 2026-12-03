//! 主题：渲染端的颜色全部来自 Theme，切换不用改代码。设置 `SOTTY_SCREENSHOT_DIR` 时存截图。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::{
    ClipboardPolicy, GridSize, Identity, RenderSnapshot, Rgb, TermConfig, TerminalCore,
};
use sotty_render::theme::Theme;
use sotty_render::ui::{Icon, Rect, RectStyle, TextLayout, TextStyle, UiFont, UiList, Weight};
use sotty_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneView, RenderConfig, Renderer,
};
use sotty_term::alacritty::AlacrittyTerminal;

const W: f32 = 520.0;
const H: f32 = 180.0;
const BAR: f32 = 32.0;

fn renderer(theme: Theme) -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 13.0,
            fallback: Vec::new(),
            cell_height: 1.0,
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        theme,
        glyphs: GlyphConfig {
            sync_budget: Duration::from_secs(5),
            ..Default::default()
        },
        ..Default::default()
    };
    Renderer::new_offscreen(
        GpuContext::new().unwrap(),
        ((W * 2.0) as u32, (H * 2.0) as u32),
        2.0,
        cfg,
        Arc::new(|| {}),
    )
    .unwrap()
}

fn term(r: &Renderer, rect: Rect) -> AlacrittyTerminal {
    let grid: GridSize = r.grid_size_for(rect);
    AlacrittyTerminal::new(&TermConfig {
        size: grid,
        scrollback_bytes: 1 << 20,
        palette: r.theme().palette(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    })
}

fn px(img: &[u8], x: f32, y: f32) -> Rgb {
    let i = (((y * 2.0) as usize) * (W * 2.0) as usize + (x * 2.0) as usize) * 4;
    Rgb::new(img[i], img[i + 1], img[i + 2])
}

/// tab 栏用 renderer.theme().ui 的颜色画，模拟 sotty-app
fn tab_bar(r: &Renderer) -> UiList {
    let ui_colors = r.theme().ui.clone();
    let mut ui = UiList::new(r.text_measurer());
    ui.rect(
        Rect::new(0.0, 0.0, W, BAR),
        RectStyle {
            fill: Some(ui_colors.tab_bar_bg),
            ..Default::default()
        },
    );
    ui.rect(
        Rect::new(6.0, 4.0, 160.0, BAR - 8.0),
        RectStyle {
            fill: Some(ui_colors.tab_active_bg),
            radius: 6.0,
            ..Default::default()
        },
    );
    ui.icon(
        Rect::new(14.0, 10.0, 12.0, 12.0),
        Icon::Dot,
        ui_colors.status_done,
    );
    let style = TextStyle {
        font: UiFont::System,
        size_pt: 12.0,
        weight: Weight::Medium,
        color: ui_colors.text,
    };
    ui.text([32.0, 21.0], "zsh — ~/项目", &style, TextLayout::default());
    ui.hairline(Rect::new(0.0, BAR - 1.0, W, 0.0), ui_colors.separator);
    ui
}

fn frame(
    r: &mut Renderer,
    t: &mut AlacrittyTerminal,
    snap: &mut RenderSnapshot,
    pane: &mut PaneView,
    ui: &mut UiList,
) -> Vec<u8> {
    let grid = Rect::new(0.0, BAR, W, H - BAR);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        t.snapshot(snap);
        let mut f = r.begin_frame();
        f.pane(pane, snap, grid);
        f.ui(ui);
        if let FrameOutcome::Presented(_) = f.present() {
            return r.read_offscreen().unwrap().2;
        }
        assert!(Instant::now() < deadline);
    }
}

fn save(name: &str, img: &[u8]) {
    let Some(dir) = std::env::var_os("SOTTY_SCREENSHOT_DIR") else {
        return;
    };
    let path = std::path::Path::new(&dir).join(name);
    let mut enc = png::Encoder::new(
        std::io::BufWriter::new(std::fs::File::create(&path).unwrap()),
        (W * 2.0) as u32,
        (H * 2.0) as u32,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(img).unwrap();
}

const TEXT: &str = "$ ls --color\r\n\x1b[1;34msrc\x1b[0m  \x1b[32mrun.sh\x1b[0m  \x1b[31merror.log\x1b[0m  \x1b[33mREADME\x1b[0m  中文\r\n\x1b[7m 反显 \x1b[0m \x1b[4m下划线\x1b[0m ┌──┐\r\n$ ";

#[test]
fn light_theme_drives_grid_and_ui_colors() {
    let mut r = renderer(Theme::light());
    let light = Theme::light();
    let mut t = term(&r, Rect::new(0.0, BAR, W, H - BAR));
    t.advance(TEXT.as_bytes(), Instant::now());
    let (mut snap, mut pane) = (RenderSnapshot::default(), PaneView::default());
    let mut ui = tab_bar(&r);
    let img = frame(&mut r, &mut t, &mut snap, &mut pane, &mut ui);
    save("theme_light.png", &img);
    // 网格背景、留白是浅色主题的背景色，tab 栏是主题的 UI 颜色
    assert_eq!(px(&img, 1.0, H - 2.0), light.terminal.bg);
    assert_eq!(
        px(&img, W - 4.0, 4.0),
        Rgb::new(
            light.ui.tab_bar_bg.r,
            light.ui.tab_bar_bg.g,
            light.ui.tab_bar_bg.b
        )
    );
    // 终端文字是深色：第一行文字区里最暗的像素接近前景色（网格在余量里居中，第一行最多往下
    // 挪半行，所以多看几个像素）
    let darkest = (0..300)
        .flat_map(|x| (0..40).map(move |y| (x as f32 / 2.0 + 4.0, BAR + 6.0 + y as f32 / 2.0)))
        .map(|(x, y)| px(&img, x, y))
        .map(|c| c.r as u32 + c.g as u32 + c.b as u32)
        .min()
        .unwrap();
    assert!(darkest < 200, "浅色主题下文字应当是深色的");
}

#[test]
fn switching_theme_repaints_everything() {
    let mut r = renderer(Theme::dark());
    let mut t = term(&r, Rect::new(0.0, BAR, W, H - BAR));
    t.advance(TEXT.as_bytes(), Instant::now());
    let (mut snap, mut pane) = (RenderSnapshot::default(), PaneView::default());
    let mut ui = tab_bar(&r);
    let dark = frame(&mut r, &mut t, &mut snap, &mut pane, &mut ui);
    save("theme_dark.png", &dark);
    assert_eq!(px(&dark, 1.0, H - 2.0), Theme::dark().terminal.bg);
    // 切到浅色：渲染器换主题，app 把调色板交给内核，tab 栏按新主题重画
    let light = Theme::light();
    r.set_theme(light.clone());
    t.set_palette(&light.palette());
    let mut ui = tab_bar(&r);
    let img = frame(&mut r, &mut t, &mut snap, &mut pane, &mut ui);
    assert_eq!(px(&img, 1.0, H - 2.0), light.terminal.bg);
    let bar = light.ui.tab_bar_bg;
    assert_eq!(px(&img, W - 4.0, 4.0), Rgb::new(bar.r, bar.g, bar.b));
}

#[test]
fn clear_color_without_panes_follows_theme() {
    let mut r = renderer(Theme::light());
    let mut ui = UiList::new(r.text_measurer());
    ui.icon(
        Rect::new(0.0, 0.0, 10.0, 10.0),
        Icon::Dot,
        r.theme().ui.status_done,
    );
    let mut f = r.begin_frame();
    f.ui(&mut ui);
    f.present();
    let img = r.read_offscreen().unwrap().2;
    assert_eq!(px(&img, W - 2.0, H - 2.0), Theme::light().terminal.bg);
}
