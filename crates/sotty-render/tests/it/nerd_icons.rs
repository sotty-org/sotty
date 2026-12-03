//! Nerd Font 图标宽度约束（font/constraint.rs）：后一格是空格时图标可以占 2 格，否则缩到 1 格，
//! 不压住后面的字。用每台 Mac 都有的 STIX Two Math 当回退字体：它在私用区 U+E004 有一个比一格宽、
//! 不到两格的字形（坐标测试 `wide_private_use_icons_are_constrained_to_their_cells` 会核对这一点）。
#![cfg(target_os = "macos")]

use std::sync::Arc;
use std::time::Duration;

use sotty_core::{Cell, RenderSnapshot};
use sotty_render::{FontConfig, GlyphConfig, GpuContext, PaneView, RenderConfig, Renderer};

const ICON: char = '\u{e004}';

#[test]
fn icons_take_two_cells_only_before_a_space() {
    let cfg = RenderConfig {
        font: FontConfig {
            family: "Menlo".into(),
            size_pt: 12.0,
            cell_height: 1.0,
            fallback: vec!["STIX Two Math".into()],
            language: None,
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
    let (cols, rows) = (6u16, 4u16);
    let (cw, ch) = (m.cell_w as usize, m.cell_h as usize);
    r.resize((cols as u32 * cw as u32, rows as u32 * ch as u32));
    let mut snap = RenderSnapshot::default();
    snap.reset(cols, rows);
    snap.cursor.visible = false;
    let put = |s: &mut RenderSnapshot, row: usize, text: &str| {
        for (i, c) in text.chars().enumerate() {
            s.rows[row].cells[i] = Cell {
                ch: c,
                ..Cell::BLANK
            };
        }
    };
    // 第 0 行：图标后面是空格；第 1 行：图标后面紧跟 i；第 2 行：参照，只有 i；
    // 第 3 行：两个图标连着，后面是空格
    put(&mut snap, 0, &format!("{ICON} "));
    put(&mut snap, 1, &format!("{ICON}i"));
    put(&mut snap, 2, " i");
    put(&mut snap, 3, &format!("{ICON}{ICON} "));
    snap.damage.full = true;
    r.render(&mut PaneView::default(), &mut snap);
    let (w, _, px) = r.read_offscreen().unwrap();
    let w = w as usize;
    // 第 row 行第 col 格的像素
    let cell = |row: usize, col: usize| -> Vec<u8> {
        (row * ch..(row + 1) * ch)
            .flat_map(|y| px[(y * w + col * cw) * 4..(y * w + (col + 1) * cw) * 4].to_vec())
            .collect()
    };
    // 空格前：图标伸进第二格，不止边缘那 1 px 抗锯齿：至少四分之一格宽的列有墨迹
    let inked_cols = (cw..2 * cw)
        .filter(|&x| (0..ch).any(|y| px[(y * w + x) * 4] > 32))
        .count();
    assert!(
        inked_cols >= cw / 4,
        "后面是空格时图标没有占两格（第二格只有 {inked_cols} 列有墨迹）"
    );
    // 紧跟文字：图标缩在第一格里，第二格和只有 i 的参照行逐像素相同
    assert_eq!(cell(1, 1), cell(2, 1), "图标压到了后面的字");
    // 第一格里确实画了图标
    assert!(cell(1, 0).iter().any(|&v| v > 32));
    // 两个图标连着：都缩在 1 格里，宽度一致，后面的空格是空的
    assert_eq!(cell(3, 0), cell(3, 1), "连着的两个图标宽度不一致");
    assert_eq!(cell(3, 2), cell(2, 2), "第二个图标伸进了后面的空格");
}
