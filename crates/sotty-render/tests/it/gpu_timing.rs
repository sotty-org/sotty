//! feature `gpu-timing`（只给 render-bench 用）：挤掉空槽画出来的像素和平常一模一样，所以
//! "挤掉空槽"的 GPU 时间是同一画面少画空槽时的上限；空槽计数和快照内容对得上；时间戳读得到。
#![cfg(all(target_os = "macos", feature = "gpu-timing"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::{
    Cell, CellFlags, Color, CursorShape, RenderSnapshot, Rgb, UnderlineStyle, ViewPoint,
};
use sotty_render::gpu_timing::{Probe, Segments, SlotCounts};
use sotty_render::{FontConfig, FrameOutcome, GpuContext, PaneView, RenderConfig, Renderer};

const COLS: u16 = 24;
const ROWS: u16 = 4;

/// 第 0 行：ASCII、一格有颜色的背景、两个汉字（各占两格）；第 1 行：带下划线和删除线的字；
/// 其余空白（默认背景、没有字形）；光标是空白处的竖线，画在浮层段（挤空槽时不能把它丢了）
fn snapshot() -> RenderSnapshot {
    let mut snap = RenderSnapshot::default();
    snap.reset(COLS, ROWS);
    let text = |ch| Cell {
        ch,
        ..Cell::default()
    };
    let row = &mut snap.rows[0].cells;
    for (i, ch) in "ab c".chars().enumerate() {
        row[i] = text(ch);
    }
    row[1].bg = Color::rgb(Rgb::new(200, 40, 40));
    for (i, ch) in "中文".chars().enumerate() {
        row[6 + 2 * i] = Cell {
            flags: CellFlags::WIDE,
            ..text(ch)
        };
        row[7 + 2 * i] = Cell {
            flags: CellFlags::WIDE_SPACER,
            ..text(' ')
        };
    }
    let row = &mut snap.rows[1].cells;
    for (i, ch) in "under".chars().enumerate() {
        row[i] = Cell {
            flags: CellFlags::empty().with_underline(UnderlineStyle::Single),
            ..text(ch)
        };
    }
    for (i, ch) in "strike".chars().enumerate() {
        row[8 + i] = Cell {
            flags: CellFlags::STRIKE,
            ..text(ch)
        };
    }
    snap.cursor.visible = true;
    snap.cursor.shape = CursorShape::Bar;
    snap.cursor.point = ViewPoint { row: 3, col: 20 };
    snap
}

fn renderer() -> Renderer {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 14.0,
            language: Some("zh-Hans".into()),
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
    let m = r.cell_metrics();
    r.resize((COLS as u32 * m.cell_w as u32, ROWS as u32 * m.cell_h as u32));
    r
}

/// 画到字形全部就绪，返回像素
fn draw(r: &mut Renderer, pane: &mut PaneView, snap: &mut RenderSnapshot) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match r.render(pane, snap) {
            FrameOutcome::Presented(st) if st.pending_rows == 0 => break,
            FrameOutcome::Presented(_) | FrameOutcome::NeedsRedraw(_)
                if Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(5))
            }
            other => panic!("渲染没有完成: {other:?}"),
        }
    }
    r.read_offscreen().unwrap().2
}

#[test]
fn compacting_empty_slots_draws_the_same_pixels() {
    let mut r = renderer();
    let (mut pane, mut snap) = (PaneView::default(), snapshot());
    let n = COLS as usize * ROWS as usize;

    assert!(
        r.set_gpu_probe(Probe::default()),
        "这台机器的 GPU 不支持时间戳"
    );
    let normal = draw(&mut r, &mut pane, &mut snap);
    let ms = r.last_pass_gpu_ms().expect("上一帧的 pass 时间");
    assert!(ms > 0.0 && ms < 1000.0, "{ms}");

    // 背景段：只有一格有颜色。文字段：第 1 行有装饰，下划线、字形、删除线三段都画。
    // 字形 16 个（a、b、c，空格没有字形；两个汉字；under 5 个；strike 6 个），下划线 5 格，删除线 6 格
    assert_eq!(
        pane.slot_counts(),
        SlotCounts {
            bg: n,
            bg_empty: n - 1,
            text: 3 * n,
            text_empty: 3 * n - (16 + 5 + 6),
        }
    );

    r.set_gpu_probe(Probe {
        compact: true,
        ..Probe::default()
    });
    let compact = draw(&mut r, &mut pane, &mut snap);
    assert!(normal == compact, "挤掉空槽以后画面变了");
    assert!(r.last_pass_gpu_ms().is_some());

    // 只画一段时画面确实不同（开关真的起作用）
    for segments in [Segments::Bg, Segments::Text] {
        r.set_gpu_probe(Probe {
            segments,
            compact: false,
        });
        assert!(draw(&mut r, &mut pane, &mut snap) != normal, "{segments:?}");
    }
}
