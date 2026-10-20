use super::*;
use crate::font::CellMetrics;

/// 奇数尺寸，最容易出现缝和重叠
fn metrics() -> CellMetrics {
    CellMetrics::from_font(26.0, 15.4, 20.0, 6.0, 0.0, 2.6, 1.6, 14.0)
}

/// 把输出铺回整格：返回 cell_w × cell_h 的 coverage（落在格子外的像素丢掉）
fn grid(out: &RasterOutput, span: u8) -> (usize, usize, Vec<u8>) {
    let m = metrics();
    let (w, h) = (m.cell_w as usize * span as usize, m.cell_h as usize);
    let mut g = vec![0u8; w * h];
    for y in 0..out.height as i32 {
        for x in 0..out.width as i32 {
            let (gx, gy) = (x + out.offset[0] as i32, y + out.offset[1] as i32);
            if (0..w as i32).contains(&gx) && (0..h as i32).contains(&gy) {
                g[gy as usize * w + gx as usize] = out.pixels[(y * out.width as i32 + x) as usize];
            }
        }
    }
    (w, h, g)
}

fn cell(c: char) -> (usize, usize, Vec<u8>) {
    grid(&draw_char(c, 1, &metrics()), 1)
}

#[test]
fn covers_expected_ranges() {
    assert!(covers('─') && covers('█') && covers('⣿') && covers('\u{e0b0}'));
    assert!(!covers('a') && !covers('中'));
}

#[test]
fn horizontal_and_vertical_lines_reach_cell_edges() {
    let (w, h, g) = cell('─');
    let mid = (0..h).find(|&y| g[y * w] == 255).expect("─ 没有像素");
    assert!(
        (0..w).all(|x| g[mid * w + x] == 255),
        "─ 必须横贯整格，左右格子才接得上"
    );
    let (w, h, g) = cell('│');
    let col = (0..w).find(|&x| g[x] == 255).expect("│ 没有像素");
    assert!((0..h).all(|y| g[y * w + col] == 255), "│ 必须纵贯整格");
}

#[test]
fn corner_joins_its_neighbours() {
    // ┌ 的横线要和右边 ─ 的横线在同一行，竖线要和下面 │ 的竖线在同一列
    let (w, h, corner) = cell('┌');
    let (_, _, hline) = cell('─');
    let (_, _, vline) = cell('│');
    for y in 0..h {
        assert_eq!(
            corner[y * w + w - 1],
            hline[y * w + w - 1],
            "第 {y} 行右边缘对不上"
        );
    }
    for x in 0..w {
        assert_eq!(
            corner[(h - 1) * w + x],
            vline[(h - 1) * w + x],
            "第 {x} 列下边缘对不上"
        );
    }
}

#[test]
fn heavy_is_thicker_than_light() {
    let count = |c| cell(c).2.iter().filter(|&&p| p == 255).count();
    assert_eq!(count('━'), 2 * count('─'));
}

#[test]
fn double_lines_have_a_gap() {
    let (w, h, g) = cell('═');
    let rows: Vec<usize> = (0..h).filter(|&y| g[y * w] == 255).collect();
    assert!(rows.len() >= 2);
    assert!(
        rows.windows(2).any(|p| p[1] - p[0] > 1),
        "═ 的两条线中间要有空隙: {rows:?}"
    );
}

#[test]
fn arcs_and_diagonals_are_antialiased_and_connect() {
    let (w, h, g) = cell('╭');
    assert!(g.iter().any(|&p| p > 0 && p < 255), "圆角应当有抗锯齿");
    // 下边缘和 │ 对齐，右边缘和 ─ 对齐
    let (_, _, vline) = cell('│');
    let (_, _, hline) = cell('─');
    let bottom = |g: &[u8]| {
        (0..w)
            .filter(|&x| g[(h - 1) * w + x] > 128)
            .collect::<Vec<_>>()
    };
    let right = |g: &[u8]| {
        (0..h)
            .filter(|&y| g[y * w + w - 1] > 128)
            .collect::<Vec<_>>()
    };
    assert_eq!(bottom(&g), bottom(&vline));
    assert_eq!(right(&g), right(&hline));
    let diag = draw_char('╱', 1, &metrics());
    assert!(
        diag.offset[0] < 0 || diag.offset[1] < 0,
        "斜线要越过格子边角一点"
    );
}

#[test]
fn blocks_tile_without_gaps_or_overlap() {
    let (w, h, full) = cell('█');
    assert!(full.iter().all(|&p| p == 255) && full.len() == w * h);
    let (_, _, upper) = cell('▀');
    let (_, _, lower) = cell('▄');
    let upper_rows = (0..h).filter(|&y| upper[y * w] == 255).count();
    let lower_rows = (0..h).filter(|&y| lower[y * w] == 255).count();
    assert!(upper_rows + lower_rows >= h);
    // 四个象限拼起来不留缝；奇数尺寸时上游有意让两半一样大、中间重叠 1 像素（同色，看不出来）
    let quads: Vec<Vec<u8>> = ['▘', '▝', '▖', '▗'].iter().map(|&c| cell(c).2).collect();
    for i in 0..w * h {
        assert!(
            quads.iter().any(|q| q[i] == 255),
            "像素 {i} 没有被任何象限覆盖"
        );
    }
    let area = |q: &Vec<u8>| q.iter().filter(|&&p| p == 255).count();
    assert!(
        quads.iter().all(|q| area(q) == area(&quads[0])),
        "四个象限应当一样大"
    );
    let (_, _, shade) = cell('▒');
    assert!(shade.iter().all(|&p| p == 0x80));
}

#[test]
fn braille_dots() {
    assert!(draw_char('⠀', 1, &metrics()).is_empty());
    let (w, h, g) = cell('⣿');
    // 数连通的点：每行有点的地方分两段
    let dotted_rows: Vec<usize> = (0..h)
        .filter(|&y| (0..w).any(|x| g[y * w + x] > 0))
        .collect();
    assert!(!dotted_rows.is_empty());
    let (_, _, one) = cell('⠁');
    let (_, _, all) = (w, h, g);
    assert!(one.iter().filter(|&&p| p > 0).count() * 8 == all.iter().filter(|&&p| p > 0).count());
}

#[test]
fn powerline_triangle_fills_left_edge() {
    let (w, h, g) = cell('\u{e0b0}');
    assert!((1..h - 1).all(|y| g[y * w] > 128), "▶ 的左边缘要整列填满");
    assert!(g[(h / 2) * w + w - 2] > 0, "尖端在右边中间");
    let (_, _, flipped) = cell('\u{e0b2}');
    assert!((1..h - 1).all(|y| flipped[y * w + w - 1] > 128));
}

#[test]
fn every_underline_style_is_drawn_and_curly_tiles() {
    let m = metrics();
    for style in [
        UnderlineStyle::Single,
        UnderlineStyle::Double,
        UnderlineStyle::Curly,
        UnderlineStyle::Dotted,
        UnderlineStyle::Dashed,
    ] {
        let out = draw_special(Special::Underline(style), 1, &m);
        assert!(!out.is_empty(), "{style:?} 是空的");
        assert!(
            out.offset[1] as i32 >= m.baseline as i32,
            "{style:?} 应当在基线下方"
        );
    }
    // 波浪线一个周期正好一格：左右边缘的高度一致，相邻格子能接上
    let (w, h, g) = grid(
        &draw_special(Special::Underline(UnderlineStyle::Curly), 1, &m),
        1,
    );
    let col = |x: usize| (0..h).filter(|&y| g[y * w + x] > 128).collect::<Vec<_>>();
    assert_eq!(col(0), col(w - 1));
}

#[test]
fn placeholder_is_faint() {
    let out = draw_special(Special::Placeholder, 2, &metrics());
    assert!(!out.is_empty());
    assert!(out.pixels.iter().all(|&p| p == 0x33));
    assert!(out.width > metrics().cell_w, "两格宽的占位块");
}

/// 复查 #2：极小的格子（set_font_size(2.0)、1x 屏）下所有 sprite 都不能 panic
#[test]
fn tiny_cells_do_not_panic() {
    for (adv, asc, desc) in [(1.0, 1.5, 0.5), (0.4, 0.6, 0.3), (2.2, 3.0, 1.0)] {
        let m = CellMetrics::from_font(2.0, adv, asc, desc, 0.0, 0.3, 0.2, 1.0);
        for cp in (0x2500u32..=0x259f)
            .chain(0x2800..=0x28ff)
            .chain(0xe0b0..=0xe0bf)
        {
            for span in [1, 2] {
                draw_char(char::from_u32(cp).unwrap(), span, &m);
            }
        }
        for s in [
            UnderlineStyle::Single,
            UnderlineStyle::Double,
            UnderlineStyle::Curly,
            UnderlineStyle::Dotted,
            UnderlineStyle::Dashed,
        ] {
            draw_special(Special::Underline(s), 1, &m);
        }
        draw_special(Special::Placeholder, 1, &m);
    }
}

/// 复查 #7：圆角在格子边缘的像素要和 ─ │ 完全一样（不是 223，也没有外面的虚边）
#[test]
fn arc_edges_match_straight_lines_exactly() {
    let (w, h, hline) = cell('─');
    let (_, _, vline) = cell('│');
    // (字符, 上边或下边, 左边或右边)
    for (c, top, left) in [
        ('╯', true, true),
        ('╰', true, false),
        ('╮', false, true),
        ('╭', false, false),
    ] {
        let (_, _, g) = cell(c);
        let y = if top { 0 } else { h - 1 };
        let x = if left { 0 } else { w - 1 };
        let row: Vec<u8> = (0..w).map(|i| g[y * w + i]).collect();
        let col: Vec<u8> = (0..h).map(|j| g[j * w + x]).collect();
        let vrow: Vec<u8> = (0..w).map(|i| vline[y * w + i]).collect();
        let hcol: Vec<u8> = (0..h).map(|j| hline[j * w + x]).collect();
        assert_eq!(row, vrow, "{c} 的竖直出口和 │ 不一样");
        assert_eq!(col, hcol, "{c} 的水平出口和 ─ 不一样");
    }
}

/// 复查补充 #3：圆角的抗锯齿不能伸出格子（旁边是空格时会看到一个淡点）
#[test]
fn arcs_stay_inside_the_cell() {
    for (adv, asc, desc) in [
        (6.0, 7.0, 2.0),
        (7.0, 9.0, 3.0),
        (15.4, 20.0, 6.0),
        (9.0, 15.0, 4.0),
    ] {
        let m = CellMetrics::from_font(12.0, adv, asc, desc, 0.0, 1.0, 1.0, 5.0);
        for c in ['╭', '╮', '╯', '╰'] {
            let out = draw_char(c, 1, &m);
            let (x, y) = (out.offset[0] as i32, out.offset[1] as i32);
            assert!(
                x >= 0 && y >= 0,
                "{c} 在 {}x{} 下伸出左上: {:?}",
                m.cell_w,
                m.cell_h,
                out.offset
            );
            assert!(
                x + out.width as i32 <= m.cell_w as i32 && y + out.height as i32 <= m.cell_h as i32,
                "{c} 在 {}x{} 下伸出右下",
                m.cell_w,
                m.cell_h
            );
        }
    }
}
