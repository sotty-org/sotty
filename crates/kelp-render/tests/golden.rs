//! 正确性 golden（§8）：每类效果画成一张图（几个小画面上下拼起来），和 `tests/golden/` 里的参考图
//! 逐像素比较。内容由 kelp-vt 解析 ANSI 得到，字体固定 Menlo 14 pt、2x。
//!
//! 参考图都经用户看过才提交（第一轮 2026-10-21 认可）。所以：
//! - 没有参考图时（新加的画面），把这次的结果写到 `$CARGO_TARGET_TMPDIR/golden-candidates/`，测试照样通过；
//! - 和参考图对不上时测试失败，这次的结果也写到那里，方便对比；
//! - `KELP_UPDATE_GOLDEN=1` 时把结果写进 `tests/golden/`（用户认可以后再这么做）。
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kelp_core::{
    CellExtra, CellFlags, ClipboardPolicy, GridSize, Identity, Palette, RenderSnapshot, Row,
    SelectOp, SelectionKind, TermConfig, TerminalCore, ViewPoint,
};
use kelp_render::{
    FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneView, RenderConfig, Renderer,
};

/// 一个小画面
struct Shot {
    cols: u16,
    rows: u16,
    /// 行高倍数（`[font] cell_height`）
    cell_height: f32,
    focused: bool,
    feed: String,
    /// 选区：起点、终点（视口坐标）
    select: Option<(ViewPoint, ViewPoint)>,
    /// 不经过内核、直接写快照（内核还不支持的内容，比如 mode 2027 的 grapheme 簇）
    cells: Option<fn(&mut RenderSnapshot)>,
}

impl Shot {
    fn new(cols: u16, rows: u16, feed: impl Into<String>) -> Shot {
        Shot {
            cols,
            rows,
            cell_height: 1.0,
            focused: true,
            feed: feed.into(),
            select: None,
            cells: None,
        }
    }
}

struct Image {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

fn render(shot: &Shot) -> Image {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 14.0,
            cell_height: shot.cell_height,
            fallback: Vec::new(),
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        padding: 4.0,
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
    let pad = 8;
    let grid = r.resize((
        shot.cols as u32 * m.cell_w as u32 + 2 * pad,
        shot.rows as u32 * m.cell_h as u32 + 2 * pad,
    ));
    assert_eq!((grid.cols, grid.rows), (shot.cols, shot.rows));
    r.set_focused(shot.focused);
    let mut term = kelp_vt::Terminal::new(TermConfig {
        size: GridSize {
            cols: shot.cols,
            rows: shot.rows,
            cell_width_px: m.cell_w,
            cell_height_px: m.cell_h,
        },
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Kelp".into(),
            version: "0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    });
    term.advance(shot.feed.as_bytes(), Instant::now());
    if let Some((a, b)) = shot.select {
        term.select(SelectOp::Start {
            point: a,
            kind: SelectionKind::Char,
        });
        term.select(SelectOp::Update { point: b });
    }
    let mut snap = RenderSnapshot::default();
    let mut pane = PaneView::default();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match shot.cells {
            Some(fill) => {
                snap.reset(shot.cols, shot.rows);
                snap.cursor.visible = false;
                fill(&mut snap);
                snap.damage.full = true;
            }
            None => term.snapshot(&mut snap),
        }
        match r.render(&mut pane, &mut snap) {
            FrameOutcome::Presented(_) => break,
            FrameOutcome::NeedsRedraw(_) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            other => panic!("渲染没有完成: {other:?}"),
        }
    }
    let (w, h, px) = r.read_offscreen().unwrap();
    Image {
        w: w as usize,
        h: h as usize,
        px,
    }
}

/// 上下拼起来，中间隔 4 px 的灰线，宽度不够的右边补灰
fn stack(images: &[Image]) -> Image {
    const GAP: usize = 4;
    const GRAY: [u8; 4] = [128, 128, 128, 255];
    let w = images.iter().map(|i| i.w).max().unwrap();
    let mut px = Vec::new();
    for (k, img) in images.iter().enumerate() {
        if k > 0 {
            px.extend(std::iter::repeat_n(GRAY, w * GAP).flatten());
        }
        for y in 0..img.h {
            px.extend_from_slice(&img.px[y * img.w * 4..(y + 1) * img.w * 4]);
            px.extend(std::iter::repeat_n(GRAY, w - img.w).flatten());
        }
    }
    Image {
        w,
        h: px.len() / 4 / w,
        px,
    }
}

fn write_png(path: &Path, img: &Image) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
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

fn candidate(name: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("golden-candidates")
        .join(name)
}

/// 和参考图比较，每通道容差 2（不同 GPU 的抗锯齿可能差一点）
fn golden(name: &str, shots: &[Shot]) {
    let images: Vec<Image> = shots.iter().map(render).collect();
    let img = stack(&images);
    let reference = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("KELP_UPDATE_GOLDEN").is_some() {
        write_png(&reference, &img);
        return;
    }
    let Ok(file) = std::fs::File::open(&reference) else {
        let path = candidate(name);
        write_png(&path, &img);
        eprintln!("还没有参考图，这次的结果: {}", path.display());
        return;
    };
    let mut dec = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .unwrap();
    let mut want = vec![0; dec.output_buffer_size().unwrap()];
    let info = dec.next_frame(&mut want).unwrap();
    let bad = if (info.width as usize, info.height as usize) == (img.w, img.h) {
        img.px
            .chunks(4)
            .zip(want.chunks(4))
            .filter(|(a, b)| a.iter().zip(*b).any(|(x, y)| x.abs_diff(*y) > 2))
            .count()
    } else {
        usize::MAX
    };
    if bad != 0 {
        let path = candidate(name);
        write_png(&path, &img);
        panic!(
            "{name} 和参考图不同（{}），这次的结果: {}",
            if bad == usize::MAX {
                format!("尺寸 {}x{} → {}x{}", info.width, info.height, img.w, img.h)
            } else {
                format!("{bad} 个像素")
            },
            path.display()
        );
    }
}

/// 光标三种形状、空心框（失焦）、宽字符上的光标（2 格宽）
#[test]
fn cursors() {
    let at = |col: u16, shape: u8| format!("ab中cd\x1b[{shape} q\x1b[1;{col}H");
    let mut hollow = Shot::new(8, 1, at(2, 2));
    hollow.focused = false;
    golden(
        "cursors.png",
        &[
            Shot::new(8, 1, at(2, 2)),
            Shot::new(8, 1, at(3, 2)),
            Shot::new(8, 1, at(2, 4)),
            Shot::new(8, 1, at(3, 4)),
            Shot::new(8, 1, at(2, 6)),
            hollow,
        ],
    );
}

/// 五种下划线（SGR 4:1–4:5）、SGR 58 下划线颜色、删除线
#[test]
fn decorations() {
    let styles = "\x1b[4:1msingle\x1b[24m \x1b[4:2mdouble\x1b[24m \x1b[4:3mcurly\x1b[24m \
                  \x1b[4:4mdotted\x1b[24m \x1b[4:5mdashed\x1b[24m";
    let feed = format!(
        "{styles}\r\n\x1b[58;2;255;80;80m{styles}\x1b[59m\r\n\
         \x1b[9mstrike\x1b[0m \x1b[4;9mboth\x1b[0m \x1b[31;4mred fg\x1b[0m \
         \x1b[31;4;58;5;4mblue line\x1b[0m"
    );
    golden("decorations.png", &[Shot::new(40, 3, feed)]);
}

/// 一行里依次放格子：(文本, 是否宽 2 格)。多码点的文本挂成 grapheme
fn line(row: &mut Row, items: &[(&str, bool)]) {
    let mut col = 0;
    for &(text, wide) in items {
        row.cells[col].ch = text.chars().next().unwrap();
        if text.chars().count() > 1 {
            let g = row.push_text(text);
            row.push_extra(
                col,
                CellExtra {
                    grapheme: Some(g),
                    ..Default::default()
                },
            );
        }
        if wide {
            row.cells[col].flags |= CellFlags::WIDE;
            row.cells[col + 1].flags = CellFlags::WIDE_SPACER;
            col += 2;
        } else {
            col += 1;
        }
    }
}

/// 组合字符、ZWJ、肤色、VS16、国旗都各画成一个字形，竖线检查对齐。kelp-vt 还没有 mode 2027
/// （ZWJ 序列和肤色会被拆成几格），这里直接写快照，测的是渲染端拿到一个簇时画成一个字形。
/// 最后一行是没配成对的区域指示符（2027 之前国旗就是这样两格），要看得见
#[test]
fn graphemes() {
    let mut shot = Shot::new(16, 5, "");
    shot.cells = Some(|s| {
        let bar = ("|", false);
        line(
            &mut s.rows[0],
            &[
                bar,
                ("e\u{301}", false),
                bar,
                ("a\u{308}", false),
                bar,
                ("n\u{303}", false),
                bar,
            ],
        );
        line(
            &mut s.rows[1],
            &[
                bar,
                ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", true),
                bar,
                ("\u{1f44d}\u{1f3fd}", true),
                bar,
                ("\u{1f1e8}\u{1f1f3}", true),
                bar,
            ],
        );
        line(
            &mut s.rows[2],
            &[
                bar,
                ("\u{2764}", false),
                bar,
                ("\u{2764}\u{fe0f}", true),
                bar,
                ("\u{263a}", false),
                bar,
                ("\u{263a}\u{fe0f}", true),
                bar,
            ],
        );
        line(
            &mut s.rows[3],
            &[
                bar,
                ("中", true),
                bar,
                ("文", true),
                bar,
                ("\u{1f600}", true),
                bar,
                ("a", false),
                ("b", false),
                bar,
            ],
        );
        line(
            &mut s.rows[4],
            &[
                bar,
                ("\u{1f1e8}", false),
                bar,
                ("\u{1f1e8}", false),
                ("\u{1f1f3}", false),
                bar,
            ],
        );
    });
    golden("graphemes.png", &[shot]);
}

/// 选区、反显、Dim、Hidden、粗体、斜体
#[test]
fn attributes() {
    let mut shot = Shot::new(
        44,
        3,
        concat!(
            "selected text and the rest\r\n",
            "\x1b[7minverse\x1b[0m \x1b[2mdim\x1b[0m [\x1b[8mhidden\x1b[0m] \x1b[1mbold\x1b[0m ",
            "\x1b[3mitalic\x1b[0m \x1b[1;3mboth\x1b[0m\r\n",
            "\x1b[31mred \x1b[2mdim red\x1b[22m \x1b[7minverse red\x1b[0m \x1b[1;31mbold red\x1b[0m",
        ),
    );
    shot.select = Some((ViewPoint { row: 0, col: 0 }, ViewPoint { row: 0, col: 12 }));
    golden("attributes.png", &[shot]);
}

/// 框线、块元素、盲文、powerline 在行高 1.0 / 1.2 / 1.5 下上下左右都连续；圆角和斜线平滑
#[test]
fn box_drawing() {
    let feed = concat!(
        "╭──┬──╮ ┏━━┓ ╔══╗ █▀▄▌▐ ░▒▓\r\n",
        "│  │  │ ┃  ┃ ║  ║ ▁▂▃▄▅▆▇█\r\n",
        "├──┼──┤ ┣━━┫ ╠══╣ ╱╲╳ ⣿⠿⡇\r\n",
        "╰──┴──╯ ┗━━┛ ╚══╝ \u{e0b0}\u{e0b2}\u{e0b4}\u{e0b6}",
    );
    let shots: Vec<Shot> = [1.0, 1.2, 1.5]
        .into_iter()
        .map(|h| Shot {
            cell_height: h,
            ..Shot::new(30, 4, feed)
        })
        .collect();
    golden("box_drawing.png", &shots);
}

/// 中文默认用 PingFang、不空白；简体字形不混进日文字形（骨、直、关、门、写、次这几个字两边写法不同）
#[test]
fn cjk() {
    golden(
        "cjk.png",
        &[Shot::new(
            30,
            2,
            "骨 直 关 门 写 次 海 返 说\r\n中英混排 mixed 文字 1234",
        )],
    );
}
