//! 端到端：alacritty 后端解析 ANSI → 快照 → 离屏渲染 → 读回像素。
//! 设置 `SOTTY_SCREENSHOT_DIR` 时把画面存成 PNG，供人工看图。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::{
    ClipboardPolicy, GridSize, Identity, Palette, RenderSnapshot, Rgb, SelectOp, SelectionKind,
    TermConfig, TerminalCore, ViewPoint,
};
use sotty_render::{
    CellMetrics, FontConfig, FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer,
};
use sotty_term::alacritty::AlacrittyTerminal;

const COLS: u16 = 64;
const ROWS: u16 = 12;
const PAD: f32 = 6.0;

struct Scene {
    term: AlacrittyTerminal,
    snap: RenderSnapshot,
    pane: PaneView,
    renderer: Renderer,
    m: CellMetrics,
}

fn scene() -> Scene {
    let (renderer, m) = renderer();
    let term = AlacrittyTerminal::new(&TermConfig {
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
            version: "0.1.0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    });
    Scene {
        term,
        snap: RenderSnapshot::default(),
        pane: PaneView::default(),
        renderer,
        m,
    }
}

/// 一个离屏渲染器，有自己的 GpuContext（和每个窗口一样），网格是 COLS × ROWS
fn renderer() -> (Renderer, CellMetrics) {
    let ctx = GpuContext::new().expect("GPU");
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 14.0,
            fallback: Vec::new(),
            cell_height: 1.0,
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        padding: PAD,
        ..Default::default()
    };
    // 先用 1x1 建出来拿度量，再按网格算尺寸
    let mut renderer = Renderer::new_offscreen(ctx, (1, 1), 2.0, cfg, Arc::new(|| {})).unwrap();
    let m = renderer.cell_metrics();
    let pad = (PAD * 2.0) as u32;
    let size = (
        COLS as u32 * m.cell_w as u32 + 2 * pad,
        ROWS as u32 * m.cell_h as u32 + 2 * pad,
    );
    let grid = renderer.resize(size);
    assert_eq!((grid.cols, grid.rows), (COLS, ROWS));
    (renderer, m)
}

impl Scene {
    fn feed(&mut self, s: &str) {
        self.term.advance(s.as_bytes(), Instant::now());
    }

    /// 渲染直到字形全部画好，返回最后一帧读回的像素
    fn frame(&mut self) -> (u32, Vec<u8>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.term.snapshot(&mut self.snap);
            match self.renderer.render(&mut self.pane, &mut self.snap) {
                FrameOutcome::Presented(_) => break,
                FrameOutcome::NeedsRedraw(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                other => panic!("渲染没有完成: {other:?}"),
            }
        }
        let (w, _h, px) = self.renderer.read_offscreen().unwrap();
        (w, px)
    }

    /// cell 中心的像素
    fn cell_px(&self, w: u32, px: &[u8], row: u16, col: u16) -> Rgb {
        let pad = (PAD * 2.0) as u32;
        let x = pad + col as u32 * self.m.cell_w as u32 + self.m.cell_w as u32 / 2;
        let y = pad + row as u32 * self.m.cell_h as u32 + 2;
        let i = ((y * w + x) * 4) as usize;
        Rgb::new(px[i], px[i + 1], px[i + 2])
    }

    /// 第 0 行第 col 格下划线位置的像素
    fn underline_px(&self, w: u32, px: &[u8], col: u16) -> Rgb {
        let pad = (PAD * 2.0) as u32;
        let x = pad + col as u32 * self.m.cell_w as u32 + self.m.cell_w as u32 / 2;
        let y = pad + self.m.underline_pos as u32;
        let i = ((y * w + x) * 4) as usize;
        Rgb::new(px[i], px[i + 1], px[i + 2])
    }

    /// 一格里和背景色不同的像素数
    fn ink(&self, w: u32, px: &[u8], row: u16, col: u16, bg: Rgb) -> usize {
        let pad = (PAD * 2.0) as u32;
        let (x0, y0) = (
            pad + col as u32 * self.m.cell_w as u32,
            pad + row as u32 * self.m.cell_h as u32,
        );
        let mut n = 0;
        for y in y0..y0 + self.m.cell_h as u32 {
            for x in x0..x0 + self.m.cell_w as u32 {
                let i = ((y * w + x) * 4) as usize;
                if Rgb::new(px[i], px[i + 1], px[i + 2]) != bg {
                    n += 1;
                }
            }
        }
        n
    }
}

fn save(name: &str, w: u32, px: &[u8]) {
    let Some(dir) = std::env::var_os("SOTTY_SCREENSHOT_DIR") else {
        return;
    };
    let path = std::path::Path::new(&dir).join(name);
    let file = std::fs::File::create(&path).unwrap();
    let h = px.len() as u32 / 4 / w;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(px).unwrap();
    eprintln!("截图: {}", path.display());
}

const SHOWCASE: &str = concat!(
    " ASCII: The quick brown fox 0123456789 {}[]()<>=>\r\n",
    " \x1b[1m粗体 Bold\x1b[0m \x1b[3m斜体 Italic\x1b[0m \x1b[2mDim\x1b[0m \x1b[7m反显\x1b[0m \x1b[4m下划线\x1b[0m \x1b[9mstrike\x1b[0m\r\n",
    " \x1b[31mred\x1b[32mgreen\x1b[34mblue\x1b[0m \x1b[41m  \x1b[42m  \x1b[44m  \x1b[0m \x1b[38;2;255;128;0mtruecolor\x1b[0m\r\n",
    " 中文：终端里的宽字符正好占两格。|中|文|对|齐|\r\n",
    "       |ab|cd|ef|gh|\r\n",
    " Emoji: 😀 🚀 🦀 👨\u{200d}👩\u{200d}👧 e\u{301}\r\n",
    " ┌──────┬──────┐ █▓▒░ ⣿\r\n",
    " $ ",
);

#[test]
fn renders_showcase() {
    let mut s = scene();
    s.feed(SHOWCASE);
    let (w, px) = s.frame();
    save("showcase.png", w, &px);
    let p = Palette::xterm();

    // 留白和空格子是默认背景
    assert_eq!(Rgb::new(px[0], px[1], px[2]), p.bg);
    assert_eq!(s.cell_px(w, &px, 10, 50), p.bg);
    // 第 2 行（从 0 数）"  " 用红、绿、蓝背景
    let row2 = " redgreenblue ";
    let col = row2.len() as u16;
    assert_eq!(s.cell_px(w, &px, 2, col), p.indexed[1]);
    assert_eq!(s.cell_px(w, &px, 2, col + 2), p.indexed[2]);
    assert_eq!(s.cell_px(w, &px, 2, col + 4), p.indexed[4]);
    // 文字有墨迹：A、中、emoji
    assert!(s.ink(w, &px, 0, 1, p.bg) > 20, "ASCII 没画出来");
    assert!(
        s.ink(w, &px, 3, 1, p.bg) + s.ink(w, &px, 3, 2, p.bg) > 40,
        "中文没画出来"
    );
    assert!(
        s.ink(w, &px, 5, 8, p.bg) + s.ink(w, &px, 5, 9, p.bg) > 40,
        "emoji 没画出来"
    );
    // 光标是 block，在最后一行 "$ " 之后，背景是光标色（默认前景色）
    let cursor = s.snap.cursor.point;
    assert_eq!(s.cell_px(w, &px, cursor.row, cursor.col), p.fg);
}

#[test]
fn incremental_frames_rebuild_only_damaged_rows() {
    let mut s = scene();
    s.feed("hello\r\nworld");
    s.frame();
    s.feed("!");
    s.term.snapshot(&mut s.snap);
    let stats = match s.renderer.render(&mut s.pane, &mut s.snap) {
        FrameOutcome::Presented(st) | FrameOutcome::NeedsRedraw(st) => st,
        other => panic!("{other:?}"),
    };
    assert!(!stats.full);
    assert_eq!(stats.rows_rebuilt, 1, "只有光标所在的第 1 行变了");
    assert!(s.snap.damage.is_empty(), "render 之后 damage 应当被清掉");
}

#[test]
fn selection_and_unfocused_cursor() {
    let mut s = scene();
    s.feed("select me");
    s.term.select(SelectOp::Start {
        point: ViewPoint { row: 0, col: 0 },
        kind: SelectionKind::Char,
    });
    s.term.select(SelectOp::Update {
        point: ViewPoint { row: 0, col: 5 },
    });
    s.renderer.set_focused(false);
    let (w, px) = s.frame();
    save("selection.png", w, &px);
    let p = Palette::xterm();
    // 没设选区颜色时选区反显：背景变成前景色
    assert_eq!(s.cell_px(w, &px, 0, 2), p.fg);
    assert_eq!(s.cell_px(w, &px, 0, 7), p.bg);
    // 失焦时光标是空心框：格子中心仍是背景色，但有边框
    let c = s.snap.cursor.point;
    assert_eq!(s.cell_px(w, &px, c.row, c.col), p.bg);
    assert!(s.ink(w, &px, c.row, c.col, p.bg) > 0);
}

#[test]
fn hovered_hyperlink_is_underlined() {
    let mut s = scene();
    s.feed("\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ plain\r\nnext line");
    let p = Palette::xterm();
    let (w, px) = s.frame();
    // 没悬停时不画下划线（"k" 的中线位置也没有墨迹）
    assert_eq!(s.underline_px(w, &px, 3), p.bg);

    let id = s
        .term
        .hit_test(ViewPoint { row: 0, col: 1 })
        .hyperlink
        .expect("超链接")
        .id;
    s.pane.set_hovered_link(Some(id));
    s.term.snapshot(&mut s.snap);
    let stats = match s.renderer.render(&mut s.pane, &mut s.snap) {
        FrameOutcome::Presented(st) | FrameOutcome::NeedsRedraw(st) => st,
        other => panic!("{other:?}"),
    };
    let (w, _, px) = s.renderer.read_offscreen().unwrap();
    save("hover.png", w, &px);
    assert_eq!(s.underline_px(w, &px, 3), p.fg, "悬停时链接要有下划线");
    assert_eq!(s.underline_px(w, &px, 6), p.bg, "链接外的格子不画");
    assert!(
        stats.rows_rebuilt <= 2,
        "只重建链接所在的行和光标行: {stats:?}"
    );

    s.pane.set_hovered_link(None);
    let (w, px) = s.frame();
    assert_eq!(s.underline_px(w, &px, 3), p.bg);
}

/// pane 挪进别的窗口（每个窗口一个渲染器、一个 device）以后由那个渲染器画：PaneView 自己发现
/// 换了渲染器，整个重建。沿用旧缓冲的话 wgpu 会 panic（另一个 device 的资源）。悬停的链接是 app
/// 只在变了时才设的，挪过去以后也要照样画出来。
#[test]
fn a_pane_drawn_by_another_renderer_is_rebuilt_there() {
    let mut s = scene();
    s.feed("\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ plain");
    let p = Palette::xterm();
    let id = s
        .term
        .hit_test(ViewPoint { row: 0, col: 1 })
        .hyperlink
        .expect("超链接")
        .id;
    s.pane.set_hovered_link(Some(id));
    let (w, px) = s.frame();
    assert_eq!(s.underline_px(w, &px, 3), p.fg);

    // 原来的窗口还开着，它的渲染器留着
    let (other, m) = renderer();
    assert_eq!(m, s.m);
    let _old = std::mem::replace(&mut s.renderer, other);
    let (w, px) = s.frame();
    save("moved.png", w, &px);
    assert!(s.ink(w, &px, 0, 0, p.bg) > 0, "新渲染器上要画出文字");
    assert!(s.ink(w, &px, 0, 6, p.bg) > 0);
    assert_eq!(
        s.underline_px(w, &px, 3),
        p.fg,
        "悬停的链接在新渲染器上也要有下划线"
    );
}

/// 程序在同步输出（?2026h）时 pane 换了渲染器：快照照旧，新渲染器上要用它把实例建出来。只在同步
/// 结束后才建的话，这期间一直是空白（afb 复查，agent 的 TUI 常用同步输出，拖 tab 时会碰上）。
#[test]
fn a_pane_moved_during_synchronized_output_is_drawn_there() {
    let mut s = scene();
    s.feed("hello sync");
    let p = Palette::xterm();
    let (w, px) = s.frame();
    assert!(s.ink(w, &px, 0, 0, p.bg) > 0);

    s.feed("\x1b[?2026h");
    let (other, _) = renderer();
    let _old = std::mem::replace(&mut s.renderer, other);
    let (w, px) = s.frame();
    // 确认这一帧确实画在同步输出中，否则测不到要测的路径。现在的后端只在 `tick` 到点时才结束同步
    // 输出，这个测试不调它，所以不会超时；防的是以后测试里调了 tick，或者换成按时间判超时的后端。
    assert!(s.snap.sync_held, "同步输出在这一帧之前就结束了");
    assert!(
        s.ink(w, &px, 0, 0, p.bg) > 0,
        "同步输出中换了渲染器，文字要照样画出来"
    );
    assert!(s.ink(w, &px, 0, 6, p.bg) > 0);
}

#[test]
fn preedit_overlays_cursor_row_and_reports_ime_area() {
    use sotty_render::ui::Rect;
    let mut s = scene();
    s.feed("$ ");
    let p = Palette::xterm();
    s.frame();
    // "zhong" 5 格 + "文" 2 格，插入点在末尾
    s.pane
        .set_preedit(Some(crate::preedit("zhong文", Some((8, 8)))));
    let (w, px) = s.frame();
    save("preedit.png", w, &px);
    for col in 2..9 {
        assert!(
            s.ink(w, &px, 0, col, p.bg) > 0,
            "第 {col} 列应当有预编辑文字"
        );
    }
    // 下划线画在预编辑下面
    let pad = (PAD * 2.0) as u32;
    let under = |col: u16| {
        let x = pad + col as u32 * s.m.cell_w as u32 + 2;
        let y = pad + s.m.underline_pos as u32;
        let i = ((y * w + x) * 4) as usize;
        Rgb::new(px[i], px[i + 1], px[i + 2])
    };
    assert_eq!(under(2), p.fg);
    assert_eq!(under(12), p.bg);
    // 插入点竖线在第 9 列左边缘；原来的 block 光标不画
    let caret = {
        let x = pad + 9 * s.m.cell_w as u32;
        let y = pad + s.m.cell_h as u32 / 2;
        let i = ((y * w + x) * 4) as usize;
        Rgb::new(px[i], px[i + 1], px[i + 2])
    };
    assert_eq!(caret, p.fg);
    // 候选窗对齐插入点：逻辑像素
    let area = s.renderer.ime_cursor_area(&s.pane);
    let expect_x = (pad as f32 + 9.0 * s.m.cell_w as f32) / 2.0;
    assert_eq!(
        area,
        Rect::new(
            expect_x,
            PAD,
            s.m.cell_w as f32 / 2.0,
            s.m.cell_h as f32 / 2.0
        )
    );

    // 结束预编辑：恢复原状，光标回到第 2 列
    s.pane.set_preedit(None);
    let (w, px) = s.frame();
    assert_eq!(s.ink(w, &px, 0, 4, p.bg), 0);
    assert_eq!(s.cell_px(w, &px, 0, 2), p.fg, "block 光标回来了");
    let area = s.renderer.ime_cursor_area(&s.pane);
    assert_eq!(area.x, (pad as f32 + 2.0 * s.m.cell_w as f32) / 2.0);
}

#[test]
fn ime_area_follows_grid_rect_offset() {
    use sotty_render::ui::Rect;
    let mut s = scene();
    s.feed("ab");
    s.pane.set_preedit(Some(crate::preedit("x", Some((1, 1)))));
    let rect = Rect::new(10.0, 30.0, 300.0, 100.0);
    s.term.snapshot(&mut s.snap);
    let mut f = s.renderer.begin_frame();
    f.pane(&mut s.pane, &mut s.snap, rect);
    f.present();
    let area = s.renderer.ime_cursor_area(&s.pane);
    let cw = s.m.cell_w as f32 / 2.0;
    // 网格在 rect 里居中，原点是留白加上平分的余量
    let (x0, y0) = s.renderer.grid_origin_for(rect, &s.pane);
    assert!(x0 as f32 / 2.0 >= 10.0 + PAD && y0 as f32 / 2.0 >= 30.0 + PAD);
    assert_eq!(area.x, x0 as f32 / 2.0 + 3.0 * cw, "插入点在 'abx' 之后");
    assert_eq!(area.y, y0 as f32 / 2.0);
}

#[test]
fn box_drawing_connects_across_cells_and_underline_styles_render() {
    let mut s = scene();
    s.feed("┌──┬──┐ ╭─╮ ▀▄█▒ ⣿⠋ \u{e0b0}\u{e0b2}\r\n│  │  │ ╰─╯\r\n└──┴──┘\r\n");
    s.feed("\x1b[4:1msingle\x1b[0m \x1b[4:2mdouble\x1b[0m \x1b[4:3mcurly\x1b[0m \x1b[4:4mdotted\x1b[0m \x1b[4:5mdashed\x1b[0m");
    let (w, px) = s.frame();
    save("sprites.png", w, &px);
    let p = Palette::xterm();
    let pad = (PAD * 2.0) as u32;
    let lit = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        Rgb::new(px[i], px[i + 1], px[i + 2]) != p.bg
    };
    let (cw, ch) = (s.m.cell_w as u32, s.m.cell_h as u32);
    // 第 0 行的横线从第 0 格中线一直连到第 6 格中线，中间没有断点
    let y = pad
        + (0..ch)
            .find(|&dy| lit(pad + cw + cw / 2, pad + dy))
            .expect("横线没画出来");
    for x in pad + cw / 2..pad + 6 * cw + cw / 2 {
        assert!(lit(x, y), "横线在 x = {x} 断开");
    }
    // 第 0 列的竖线从第 0 行中间连到第 2 行中间
    let x = pad
        + (0..cw)
            .find(|&dx| lit(pad + dx, pad + ch + ch / 2))
            .expect("竖线没画出来");
    for y in pad + ch / 2..pad + 2 * ch + ch / 2 {
        assert!(lit(x, y), "竖线在 y = {y} 断开");
    }
    // 五种下划线都画在第 3 行文字下方
    for (start, word) in [
        (0, "single"),
        (7, "double"),
        (14, "curly"),
        (20, "dotted"),
        (27, "dashed"),
    ] {
        let under = Rect {
            row: 3,
            col: start,
            len: word.len() as u16,
        };
        assert!(
            s.ink_below_baseline(w, &px, under, p.bg) > 0,
            "{word} 的下划线没画出来"
        );
    }
}

struct Rect {
    row: u16,
    col: u16,
    len: u16,
}

impl Scene {
    /// 基线以下（下划线区域）和背景不同的像素数
    fn ink_below_baseline(&self, w: u32, px: &[u8], r: Rect, bg: Rgb) -> usize {
        let pad = (PAD * 2.0) as u32;
        let (cw, ch) = (self.m.cell_w as u32, self.m.cell_h as u32);
        let y0 = pad + r.row as u32 * ch + self.m.baseline as u32 + 1;
        let y1 = pad + (r.row as u32 + 1) * ch;
        let x0 = pad + r.col as u32 * cw;
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x0 + r.len as u32 * cw {
                let i = ((y * w + x) * 4) as usize;
                if Rgb::new(px[i], px[i + 1], px[i + 2]) != bg {
                    n += 1;
                }
            }
        }
        n
    }
}

/// 复查 #1：别的行有 damage 时，预编辑的插入点和候选窗位置不能跳回终端光标
#[test]
fn preedit_caret_stays_when_other_rows_change() {
    let mut s = scene();
    s.feed("$ ");
    s.frame();
    s.pane
        .set_preedit(Some(crate::preedit("zhongwen", Some((8, 8)))));
    s.frame();
    let before = s.renderer.ime_cursor_area(&s.pane);
    // 只让第 3 行变化（光标先移过去写字再回来，模拟 spinner 行刷新）
    s.feed("\x1b7\x1b[4;1H|spinner|\x1b8");
    let (w, px) = s.frame();
    let after = s.renderer.ime_cursor_area(&s.pane);
    assert_eq!(before, after, "候选窗位置跳了");
    // 插入点竖线仍在预编辑末尾（第 10 列左边缘）
    let pad = (PAD * 2.0) as u32;
    let x = pad + 10 * s.m.cell_w as u32;
    let y = pad + s.m.cell_h as u32 / 2;
    let i = ((y * w + x) * 4) as usize;
    assert_eq!(
        Rgb::new(px[i], px[i + 1], px[i + 2]),
        Palette::xterm().fg,
        "插入点竖线不在预编辑末尾"
    );
}
