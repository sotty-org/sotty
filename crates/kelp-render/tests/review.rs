//! 代码审查（main 0edbadb）发现的问题的回归测试，编号对应审查结果。
//! #1、#2 改写自审查方的离屏探针。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use kelp_core::{
    ClipboardPolicy, GridSize, Identity, Palette, RenderSnapshot, TermConfig, TerminalCore,
};
use kelp_render::ui::{Icon, Overflow, Rect, Rgba, TextLayout, TextStyle, UiFont, UiList, Weight};
use kelp_render::{
    CellMetrics, FontConfig, FrameOutcome, GlyphConfig, GpuContext, PaneView, RenderConfig,
    Renderer,
};
use kelp_term::alacritty::AlacrittyTerminal;

const COLS: u16 = 20;
const ROWS: u16 = 4;

fn renderer_with(glyphs: GlyphConfig) -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 14.0,
            fallback: Vec::new(),
            cell_height: 1.0,
            language: Some("zh-Hans".into()),
            thicken: false,
        },
        padding: 0.0,
        glyphs,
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

fn term(m: CellMetrics) -> AlacrittyTerminal {
    AlacrittyTerminal::new(&TermConfig {
        size: GridSize {
            cols: COLS,
            rows: ROWS,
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
        sync_timeout: Duration::from_secs(5),
    })
}

struct Pane {
    term: AlacrittyTerminal,
    snap: RenderSnapshot,
    view: PaneView,
}

impl Pane {
    fn new(r: &Renderer, text: &str) -> Pane {
        let mut term = term(r.cell_metrics());
        term.advance(text.as_bytes(), Instant::now());
        Pane {
            term,
            snap: RenderSnapshot::default(),
            view: PaneView::default(),
        }
    }

    /// 出帧直到字形全部画好，返回画面
    fn settle(&mut self, r: &mut Renderer) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.term.snapshot(&mut self.snap);
            match r.render(&mut self.view, &mut self.snap) {
                FrameOutcome::Presented(st) if st.pending_rows == 0 => {
                    return r.read_offscreen().unwrap().2;
                }
                // 返回 Presented 却还有画着占位的行，而且没有请求重画：这些行会一直空白
                FrameOutcome::Presented(st) => {
                    panic!("还有 {} 行在等字形，却没有请求重画", st.pending_rows)
                }
                FrameOutcome::NeedsRedraw(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                other => panic!("没有画完: {other:?}"),
            }
        }
    }
}

fn ink(px: &[u8]) -> usize {
    px.chunks(4).filter(|p| p[0] > 128).count()
}

/// 第 0 行的墨迹（不含光标所在的行，光标块本身就有几百个像素）
fn ink_first_row(r: &Renderer, px: &[u8]) -> usize {
    let w = COLS as usize * r.cell_metrics().cell_w as usize;
    let h = r.cell_metrics().cell_h as usize;
    px[..w * h * 4].chunks(4).filter(|p| p[0] > 128).count()
}

/// #1：pane 在后台时图集页被淘汰，切回来不能画错字
#[test]
fn background_pane_survives_atlas_eviction() {
    // 一页放得下一屏（约 100 个字形），两页放不下所有 tab 的字形，必然淘汰
    let mut r = renderer_with(GlyphConfig {
        mask_page: 256,
        mask_pages: 2,
        ..Default::default()
    });
    let mut a = Pane::new(&r, "ABCDEFGHIJKLMNOPQRST\r\nabcdefghijklmnopqrst\r\n\r\n");
    let before = a.settle(&mut r);
    // 别的 tab 画了大量新字形，把图集撑满、淘汰掉旧页
    for k in 0..6u32 {
        let s: String = (0..80)
            .map(|i| {
                char::from_u32(0x0410 + ((k * 80 + i) % 0x60) + if k % 2 == 0 { 0 } else { 0x400 })
                    .unwrap_or('x')
            })
            .collect();
        Pane::new(&r, &s).settle(&mut r);
    }
    // 切回 A：A 没有新的 damage，但图集代际变了，必须整屏重建（这也证明上面确实发生了淘汰）
    a.term.snapshot(&mut a.snap);
    match r.render(&mut a.view, &mut a.snap) {
        FrameOutcome::Presented(st) | FrameOutcome::NeedsRedraw(st) => {
            assert!(st.full, "淘汰之后 A 没有整屏重建: {st:?}")
        }
        other => panic!("{other:?}"),
    }
    let after = a.settle(&mut r);
    let diff = before.iter().zip(&after).filter(|(x, y)| x != y).count();
    assert_eq!(diff, 0, "后台淘汰之后 A 有 {diff} 个像素画错了");
}

/// #1：同一帧里后画的 pane 不能淘汰先画的 pane 正在用的页
#[test]
fn later_pane_in_same_frame_cannot_evict_earlier_pane() {
    let mut r = renderer_with(GlyphConfig {
        mask_page: 256,
        mask_pages: 2,
        ..Default::default()
    });
    let half = {
        let w = r.window_rect();
        Rect::new(0.0, 0.0, w.w / 2.0, w.h)
    };
    let mut a = Pane::new(&r, "ABCDEFGHIJ\r\nabcdefghij\r\n");
    // 先单独画 A，得到参考画面
    a.term.snapshot(&mut a.snap);
    let reference = {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            a.term.snapshot(&mut a.snap);
            let mut f = r.begin_frame();
            f.pane(&mut a.view, &mut a.snap, half);
            if let FrameOutcome::Presented(_) = f.present() {
                break r.read_offscreen().unwrap().2;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    // 同一帧里先画 A，再画一个满是新字形的 B
    let s: String = (0..80)
        .map(|i| char::from_u32(0x0410 + i).unwrap())
        .collect();
    let mut b = Pane::new(&r, &s);
    let right = Rect::new(half.w, 0.0, half.w, half.h);
    for _ in 0..3 {
        a.term.snapshot(&mut a.snap);
        b.term.snapshot(&mut b.snap);
        let mut f = r.begin_frame();
        f.pane(&mut a.view, &mut a.snap, half);
        f.pane(&mut b.view, &mut b.snap, right);
        f.present();
        let img = r.read_offscreen().unwrap().2;
        let w = r.window_rect().w as usize * 2;
        let left_half_diff = img
            .chunks(4)
            .zip(reference.chunks(4))
            .enumerate()
            .filter(|(i, (x, y))| (i % w) < w / 2 && x != y)
            .count();
        assert_eq!(left_half_diff, 0, "B 淘汰了 A 本帧正在用的页");
    }
}

/// #2：worker 结果到达的那一帧 pane 没被更新（同步输出中），之后也要把占位的行重建
#[test]
fn ready_signal_survives_sync_held_frame() {
    let mut r = renderer_with(GlyphConfig {
        sync_budget: Duration::ZERO,
        ..Default::default()
    });
    let mut p = Pane::new(&r, "中文字符测试\r\n\r\n\r\n");
    p.term.snapshot(&mut p.snap);
    r.render(&mut p.view, &mut p.snap);
    std::thread::sleep(Duration::from_millis(300));
    // 结果到达的这一帧正好在同步输出中
    p.term.advance(b"\x1b[?2026h", Instant::now());
    p.term.snapshot(&mut p.snap);
    assert!(p.snap.sync_held);
    let rect = r.window_rect();
    let mut f = r.begin_frame();
    f.pane(&mut p.view, &mut p.snap, rect);
    f.present();
    p.term.advance(b"\x1b[?2026l", Instant::now());
    let img = p.settle(&mut r);
    assert!(ink_first_row(&r, &img) > 300, "ESU 之后中文还是空白");
}

/// #2：worker 结果到达时 pane 在后台 tab，切回来要画出来
#[test]
fn ready_signal_survives_tab_switch() {
    let mut r = renderer_with(GlyphConfig {
        sync_budget: Duration::ZERO,
        ..Default::default()
    });
    let mut a = Pane::new(&r, "漢字が見えない\r\n\r\n\r\n");
    let mut b = Pane::new(&r, "hello");
    a.term.snapshot(&mut a.snap);
    r.render(&mut a.view, &mut a.snap);
    std::thread::sleep(Duration::from_millis(300));
    b.settle(&mut r);
    let img = a.settle(&mut r);
    assert!(ink_first_row(&r, &img) > 300, "切回 tab A 之后中文还是空白");
}

fn style() -> TextStyle {
    TextStyle {
        font: UiFont::System,
        size_pt: 12.0,
        weight: Weight::Regular,
        color: Rgba::rgb(255, 255, 255),
    }
}

/// UI 文字最右边有墨迹的像素（逻辑像素）
fn rightmost_ink(r: &Renderer, img: &[u8]) -> f32 {
    let w = (r.window_rect().w * 2.0) as usize;
    let mut right = 0;
    for (i, p) in img.chunks(4).enumerate() {
        if p[0] > 40 {
            right = right.max(i % w);
        }
    }
    (right + 1) as f32 / 2.0
}

/// #3：measure_text 的宽度要和 2x 下实际画出来的一致
#[test]
fn measured_width_matches_drawn_width() {
    let mut r = renderer_with(GlyphConfig::default());
    for (text, max) in [
        ("zsh — ~/项目/kelp", None),
        ("Claude Code", Some(50.0)),
        ("cargo build --release", None),
    ] {
        let layout = TextLayout {
            max_width: max,
            overflow: Overflow::Ellipsis,
        };
        let m = r.measure_text(text, &style(), layout);
        let mut ui = UiList::new(r.text_measurer());
        ui.text([0.0, 20.0], text, &style(), layout);
        let mut f = r.begin_frame();
        f.ui(&mut ui);
        f.present();
        let drawn = rightmost_ink(&r, &r.read_offscreen().unwrap().2);
        assert!(
            (drawn - m.width).abs() <= 1.5,
            "{text:?}: 测量 {} 实际画到 {drawn}",
            m.width
        );
    }
}

/// #4：换字号时不能等 worker 把队列里的冷字形画完
#[test]
fn font_change_does_not_wait_for_queued_glyphs() {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 14.0,
            fallback: Vec::new(),
            cell_height: 1.0,
            language: Some("zh-Hans".into()),
            thicken: false,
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
    let m = r.cell_metrics();
    let (cols, rows) = (160u16, 50u16);
    r.resize((cols as u32 * m.cell_w as u32, rows as u32 * m.cell_h as u32));
    let mut t = AlacrittyTerminal::new(&TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: m.cell_w,
            cell_height_px: m.cell_h,
        },
        scrollback_bytes: 1 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "K".into(),
            version: "0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_millis(150),
    });
    let s: String = (0x4E00u32..0x4E00 + 80 * 50)
        .filter_map(char::from_u32)
        .collect();
    t.advance(s.as_bytes(), Instant::now());
    let (mut snap, mut pane) = (RenderSnapshot::default(), PaneView::default());
    t.snapshot(&mut snap);
    r.render(&mut pane, &mut snap);
    let t0 = Instant::now();
    r.set_font_size(15.0).unwrap();
    let took = t0.elapsed();
    // 审查时（不取消）阻塞 178 ms；取消后只等正在画的那一个字
    assert!(
        took < Duration::from_millis(60),
        "set_font_size 阻塞了 {took:?}"
    );
}

/// #7：UI 字形本帧放不进图集时，下一帧要补上，不能永久缺字
#[test]
fn ui_glyph_without_room_is_retried() {
    // 很小的图集：一页 64×64（约 6 个字形），只有一页
    let mut r = renderer_with(GlyphConfig {
        mask_page: 64,
        mask_pages: 1,
        ..Default::default()
    });
    let mut p = Pane::new(&r, "ABCDEFGHIJ");
    let mut ui = UiList::new(r.text_measurer());
    ui.text([0.0, 60.0], "zz", &style(), TextLayout::default());
    // 这一帧 pane 占满了图集，UI 的字形放不下
    p.term.snapshot(&mut p.snap);
    let rect = r.window_rect();
    let mut f = r.begin_frame();
    f.pane(&mut p.view, &mut p.snap, Rect::new(0.0, 0.0, rect.w, 20.0));
    f.ui(&mut ui);
    let first = f.present();
    // 之后只画 UI，图集里的旧页可以淘汰了
    let deadline = Instant::now() + Duration::from_secs(2);
    let img = loop {
        let mut f = r.begin_frame();
        f.ui(&mut ui);
        if let FrameOutcome::Presented(_) = f.present() {
            break r.read_offscreen().unwrap().2;
        }
        assert!(
            Instant::now() < deadline,
            "UI 一直画不完（第一帧 {first:?}）"
        );
    };
    assert!(ink(&img) > 20, "UI 文字缺字");
}

/// #8：不再画的 UiList 要释放 GPU 缓存
#[test]
fn unused_ui_caches_are_released() {
    let mut r = renderer_with(GlyphConfig::default());
    for _ in 0..10 {
        let mut ui = UiList::new(r.text_measurer());
        ui.icon(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Icon::Dot,
            Rgba::rgb(255, 0, 0),
        );
        let mut f = r.begin_frame();
        f.ui(&mut ui);
        f.present();
    }
    assert_eq!(r.ui_cache_len(), 10);
    let mut keep = UiList::new(r.text_measurer());
    keep.icon(
        Rect::new(0.0, 0.0, 10.0, 10.0),
        Icon::Dot,
        Rgba::rgb(0, 255, 0),
    );
    for _ in 0..700 {
        let mut f = r.begin_frame();
        f.ui(&mut keep);
        f.present();
    }
    assert_eq!(r.ui_cache_len(), 1);
}

/// #9：动画区继承主体当时打开的裁剪区域
#[test]
fn animated_items_inherit_base_clip() {
    let mut r = renderer_with(GlyphConfig::default());
    let mut ui = UiList::new(r.text_measurer());
    ui.push_clip(Rect::new(0.0, 0.0, 30.0, 30.0));
    ui.animated().icon(
        Rect::new(10.0, 10.0, 40.0, 40.0),
        Icon::Dot,
        Rgba::rgb(255, 255, 255),
    );
    ui.pop_clip();
    let mut f = r.begin_frame();
    f.ui(&mut ui);
    f.present();
    let img = r.read_offscreen().unwrap().2;
    let w = (r.window_rect().w * 2.0) as usize;
    let at = |x: usize, y: usize| img[(y * w + x) * 4];
    assert!(at(56, 56) > 128, "裁剪区内要画出来");
    assert_eq!(at(70, 70), 0, "裁剪区外不能画");
}

/// #10：换字号失败时 Renderer 保持原样
#[test]
fn failed_font_change_keeps_state() {
    let mut r = renderer_with(GlyphConfig::default());
    let before = r.grid_size();
    let metrics = r.cell_metrics();
    assert!(r.set_font_size(0.0).is_err());
    assert_eq!(r.grid_size(), before);
    assert_eq!(r.cell_metrics(), metrics);
    // 之后用回原来的字号不会触发重建，渲染照常
    let mut p = Pane::new(&r, "still fine");
    assert!(ink(&p.settle(&mut r)) > 50);
}

/// 复查 #3：pane 在同步输出中（sync_held）时，别的 pane 淘汰了图集页，这个 pane 不能画错字
#[test]
fn sync_held_pane_survives_eviction_by_another_pane() {
    let mut r = renderer_with(GlyphConfig {
        mask_page: 256,
        mask_pages: 2,
        ..Default::default()
    });
    let mut a = Pane::new(&r, "ABCDEFGHIJKLMNOPQRST\r\nabcdefghijklmnopqrst\r\n\r\n");
    let before = a.settle(&mut r);
    a.term.advance(b"\x1b[?2026h", Instant::now());
    a.term.snapshot(&mut a.snap);
    assert!(a.snap.sync_held);
    for k in 0..6u32 {
        let s: String = (0..80)
            .map(|i| {
                char::from_u32(0x0410 + ((k * 80 + i) % 0x60) + if k % 2 == 0 { 0 } else { 0x400 })
                    .unwrap_or('x')
            })
            .collect();
        Pane::new(&r, &s).settle(&mut r);
    }
    // A 仍在同步输出中
    a.term.snapshot(&mut a.snap);
    assert!(a.snap.sync_held);
    let rect = r.window_rect();
    let deadline = Instant::now() + Duration::from_secs(5);
    let after = loop {
        let mut f = r.begin_frame();
        f.pane(&mut a.view, &mut a.snap, rect);
        if let FrameOutcome::Presented(_) = f.present() {
            break r.read_offscreen().unwrap().2;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    };
    let diff = before.iter().zip(&after).filter(|(x, y)| x != y).count();
    assert_eq!(diff, 0, "同步输出期间 A 有 {diff} 个像素画错了");
    // 同步输出期间不吸收 damage：ESU 之后的变化照常画出来
    a.term.advance(b"!\x1b[?2026l", Instant::now());
    let end = a.settle(&mut r);
    assert_ne!(end, before);
}

/// 复查补充 #1：同步输出期间字形从 worker 回来了，占位块要换掉，不能留到 ESU
#[test]
fn sync_held_pane_swaps_placeholders_when_glyphs_arrive() {
    let mut r = renderer_with(GlyphConfig {
        sync_budget: Duration::ZERO,
        ..Default::default()
    });
    let mut p = Pane::new(&r, "中文字符测试\r\n\r\n\r\n");
    p.term.snapshot(&mut p.snap);
    r.render(&mut p.view, &mut p.snap);
    p.term.advance(b"\x1b[?2026h", Instant::now());
    p.term.snapshot(&mut p.snap);
    assert!(p.snap.sync_held);
    std::thread::sleep(Duration::from_millis(300));
    let rect = r.window_rect();
    let mut f = r.begin_frame();
    f.pane(&mut p.view, &mut p.snap, rect);
    f.present();
    let img = r.read_offscreen().unwrap().2;
    assert!(
        ink_first_row(&r, &img) > 300,
        "同步输出期间占位块没有换成字形"
    );
}
