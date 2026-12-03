//! IME 预编辑：在光标位置用预编辑文本覆盖网格（只在渲染端替换，不写回内核）。设计见 §5.8。

use sotty_core::{Cell, CellExtra, CellFlags, Row, TextCluster, UnderlineStyle};
use unicode_script::{Script, UnicodeScript};

/// 与 winit `Ime::Preedit(text, cursor)` 对应。`cursor` 是 text 里的字节区间：
/// 起止相同表示插入点，不同表示输入法选中的分句（画粗下划线），插入点取区间末尾。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preedit {
    pub text: String,
    pub cursor: Option<(usize, usize)>,
    /// `TerminalCore::measure_text(text)` 的结果：簇怎么切、各占几格和上屏以后的网格一致。前端
    /// 留空，appcore 交给 [`PaneView::set_preedit`] 之前填。
    ///
    /// [`PaneView::set_preedit`]: crate::PaneView::set_preedit
    pub clusters: Vec<TextCluster>,
}

struct Cluster {
    text: std::ops::Range<usize>,
    width: u16,
}

/// 排进一行后的结果
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Placed {
    pub start_col: u16,
    pub caret_col: u16,
}

/// 量出来的簇换成字节区间。开头宽 0 的簇（组合符打头）按 1 格排，不然没有地方画。
fn clusters(measured: &[TextCluster]) -> Vec<Cluster> {
    let mut start = 0;
    measured
        .iter()
        .map(|c| {
            let text = start..c.end;
            start = c.end;
            Cluster {
                text,
                width: u16::from(c.width).clamp(1, 2),
            }
        })
        .collect()
}

/// 调用方没量时的退路（release；debug 下先报错）：继承前一个字的文字体系的码点（组合符、ZWJ、
/// 变体选择符）并进前一个簇，在开头时自成一个宽 0 的簇；其余每个字符一簇、一格。不知道宽度表，
/// 宽字符也只给一格。
fn unmeasured(text: &str) -> Vec<TextCluster> {
    let mut out: Vec<TextCluster> = Vec::new();
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        match out.last_mut() {
            Some(last) if c.script() == Script::Inherited => last.end = end,
            _ => out.push(TextCluster {
                end,
                width: u8::from(c.script() != Script::Inherited),
            }),
        }
    }
    out
}

/// `clusters` 要覆盖整段文字：end 严格递增、落在字符边界上、最后一个是 `text.len()`。
fn covers(p: &Preedit) -> bool {
    let mut start = 0;
    p.clusters.iter().all(|c| {
        let ok = c.end > start && p.text.is_char_boundary(c.end);
        start = c.end;
        ok
    }) && start == p.text.len()
}

/// 把预编辑文本写进 `row`（`row` 已经是光标所在行的拷贝），返回起始列和插入点列。
/// 超出行尾时整体左移；比整行还宽时丢掉开头，保证插入点可见。
pub(crate) fn compose(row: &mut Row, p: &Preedit, cursor_col: u16) -> Placed {
    let covers = covers(p);
    // 只打字节数和簇数，不打文字：预编辑是用户正在打的内容，可能是密码。
    debug_assert!(
        covers,
        "preedit clusters don't cover the text: {} bytes, {} clusters",
        p.text.len(),
        p.clusters.len()
    );
    if covers {
        place(row, p, &p.clusters, cursor_col)
    } else {
        place(row, p, &unmeasured(&p.text), cursor_col)
    }
}

/// 按 `measured` 的簇排 `p`。
fn place(row: &mut Row, p: &Preedit, measured: &[TextCluster], cursor_col: u16) -> Placed {
    let cols = row.cells.len() as u16;
    let mut cl = clusters(measured);
    let caret_byte = p.cursor.map(|(_, end)| end).unwrap_or(p.text.len());
    let selected = p.cursor.filter(|(a, b)| a != b).map(|(a, b)| a..b);
    let width = |cl: &[Cluster]| cl.iter().map(|c| c.width).sum::<u16>();
    while width(&cl) > cols && !cl.is_empty() && cl[0].text.end <= caret_byte {
        cl.remove(0);
    }
    let total = width(&cl).min(cols);
    let start_col = cursor_col.min(cols.saturating_sub(total));
    // 起点落在宽字符的右半格：左半格的宽字形会和预编辑的第一个字重叠，把它清掉（复查 #6）
    if start_col > 0
        && row
            .cells
            .get(start_col as usize)
            .is_some_and(|c| c.flags.contains(CellFlags::WIDE_SPACER))
    {
        row.cells[start_col as usize - 1] = Cell::BLANK;
    }
    let mut col = start_col;
    let mut caret_col = start_col;
    for c in &cl {
        // 插入点落在簇中间时算到簇的终点：已经打出来的部分都在插入点左边。
        if c.text.start < caret_byte {
            caret_col = col + c.width;
        }
        if col + c.width > cols {
            break;
        }
        let s = &p.text[c.text.clone()];
        let underline = if selected
            .as_ref()
            .is_some_and(|r| r.start <= c.text.start && c.text.end <= r.end)
        {
            UnderlineStyle::Double
        } else {
            UnderlineStyle::Single
        };
        let flags = CellFlags::empty().with_underline(underline);
        let first = s.chars().next().unwrap_or(' ');
        row.cells[col as usize] = Cell {
            ch: first,
            flags: if c.width == 2 {
                flags | CellFlags::WIDE
            } else {
                flags
            },
            ..Cell::BLANK
        };
        if s.chars().nth(1).is_some() {
            let range = row.push_text(s);
            row.push_extra(
                col as usize,
                CellExtra {
                    grapheme: Some(range),
                    ..Default::default()
                },
            );
        }
        if c.width == 2 {
            row.cells[col as usize + 1] = Cell {
                flags: flags | CellFlags::WIDE_SPACER,
                ..Cell::BLANK
            };
        }
        col += c.width;
    }
    // 预编辑盖住了半个宽字符时，把剩下的那一半清掉
    if let Some(next) = row.cells.get_mut(col as usize)
        && next.flags.contains(CellFlags::WIDE_SPACER)
    {
        *next = Cell::BLANK;
    }
    Placed {
        start_col,
        caret_col: caret_col.min(cols.saturating_sub(1)),
    }
}

/// 把 `src` 拷进 `dst`，复用 dst 的容量
pub(crate) fn copy_row(dst: &mut Row, src: &Row) {
    dst.flags = src.flags;
    dst.cells.clone_from(&src.cells);
    dst.extras.clone_from(&src.extras);
    dst.text.clone_from(&src.text);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用 sotty-vt 量（mode 2027 开着），和 appcore 填 `clusters` 的方式一样。
    fn measured(text: &str, cursor: Option<(usize, usize)>) -> Preedit {
        use sotty_core::{ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TerminalCore};
        let mut term = sotty_vt::Terminal::new(TermConfig {
            size: GridSize {
                cols: 80,
                rows: 4,
                cell_width_px: 8,
                cell_height_px: 16,
            },
            scrollback_bytes: 0,
            palette: Palette::xterm(),
            identity: Identity {
                name: "Sotty".into(),
                version: "0".into(),
            },
            clipboard: ClipboardPolicy::default(),
            sync_timeout: std::time::Duration::from_millis(150),
        });
        term.advance(b"\x1b[?2027h", std::time::Instant::now());
        let mut clusters = Vec::new();
        term.measure_text(text, &mut clusters);
        Preedit {
            text: text.into(),
            cursor,
            clusters,
        }
    }

    /// 直接给出每个簇的文字和宽度。
    fn given(parts: &[(&str, u8)], cursor: Option<(usize, usize)>) -> Preedit {
        let mut p = Preedit {
            cursor,
            ..Preedit::default()
        };
        for (text, width) in parts {
            p.text.push_str(text);
            p.clusters.push(TextCluster {
                end: p.text.len(),
                width: *width,
            });
        }
        p
    }

    fn row(cols: usize) -> Row {
        let mut r = Row::default();
        r.reset(cols);
        r
    }

    fn text(r: &Row) -> String {
        r.cells
            .iter()
            .filter(|c| !c.flags.contains(CellFlags::WIDE_SPACER))
            .map(|c| c.ch)
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    #[test]
    fn places_at_cursor_with_underline() {
        let mut r = row(20);
        let p = measured("zhong文", Some((8, 8)));
        let placed = compose(&mut r, &p, 3);
        assert_eq!(
            placed,
            Placed {
                start_col: 3,
                caret_col: 10
            }
        );
        assert_eq!(text(&r), "   zhong文");
        assert_eq!(r.cells[3].flags.underline(), UnderlineStyle::Single);
        assert!(r.cells[8].flags.contains(CellFlags::WIDE));
        assert!(r.cells[9].flags.contains(CellFlags::WIDE_SPACER));
    }

    #[test]
    fn selected_clause_is_double_underlined() {
        let mut r = row(20);
        // "你好 世界"：选中 "世界"
        let p = measured("你好世界", Some((6, 12)));
        compose(&mut r, &p, 0);
        assert_eq!(r.cells[0].flags.underline(), UnderlineStyle::Single);
        assert_eq!(r.cells[4].flags.underline(), UnderlineStyle::Double);
    }

    #[test]
    fn shifts_left_at_line_end_and_keeps_caret_visible() {
        let mut r = row(10);
        let p = measured("abcdef", None);
        let placed = compose(&mut r, &p, 8);
        assert_eq!(placed.start_col, 4);
        assert_eq!(text(&r), "    abcdef");
        let mut r = row(4);
        let p = measured("abcdefgh", None);
        let placed = compose(&mut r, &p, 0);
        assert_eq!(text(&r), "efgh");
        assert_eq!(placed.caret_col, 3);
    }

    #[test]
    fn vs16_and_flags_are_two_cells() {
        let mut r = row(10);
        let placed = compose(
            &mut r,
            &measured("\u{2764}\u{FE0F}\u{1F1E8}\u{1F1F3}x", None),
            0,
        );
        assert_eq!(r.grapheme(&r.cells[0]), Some("\u{2764}\u{FE0F}"));
        assert!(r.cells[0].flags.contains(CellFlags::WIDE));
        assert_eq!(r.grapheme(&r.cells[2]), Some("\u{1F1E8}\u{1F1F3}"));
        assert!(r.cells[2].flags.contains(CellFlags::WIDE));
        assert_eq!(r.cells[4].ch, 'x');
        assert_eq!(placed.caret_col, 5);
    }

    #[test]
    fn start_on_right_half_of_wide_char_clears_left_half() {
        // 行尾附近有个宽字符，预编辑左移后起点正好落在它的右半格
        let mut r = row(6);
        r.cells[2] = Cell {
            ch: '中',
            flags: CellFlags::WIDE,
            ..Cell::BLANK
        };
        r.cells[3] = Cell {
            flags: CellFlags::WIDE_SPACER,
            ..Cell::BLANK
        };
        let placed = compose(&mut r, &measured("abc", None), 5);
        assert_eq!(placed.start_col, 3);
        assert_eq!(r.cells[2], Cell::BLANK, "左半格的宽字形会和预编辑重叠");
        assert_eq!(text(&r), "   abc");
    }

    #[test]
    fn combining_marks_join_their_base() {
        let mut r = row(10);
        compose(&mut r, &measured("e\u{301}x", None), 0);
        assert_eq!(r.grapheme(&r.cells[0]), Some("e\u{301}"));
        assert_eq!(r.cells[1].ch, 'x');
    }

    /// 宽度照 clusters 排，不自己猜：同一个"中"给 1 格就占 1 格。
    #[test]
    fn widths_come_from_the_clusters() {
        let mut r = row(10);
        let placed = compose(&mut r, &given(&[("中", 1), ("a", 2)], None), 0);
        assert!(!r.cells[0].flags.contains(CellFlags::WIDE));
        assert_eq!(r.cells[1].ch, 'a');
        assert!(r.cells[1].flags.contains(CellFlags::WIDE));
        assert_eq!(placed.caret_col, 3);
    }

    /// 插入点落在簇中间（e 和组合符之间）时算到簇的终点；在簇的起点上时还在簇前面。
    #[test]
    fn a_caret_inside_a_cluster_goes_after_it() {
        let parts = [("e\u{301}", 1), ("x", 1)];
        let placed = compose(&mut row(10), &given(&parts, Some((1, 1))), 0);
        assert_eq!(placed.caret_col, 1);
        let placed = compose(&mut row(10), &given(&parts, Some((0, 0))), 0);
        assert_eq!(placed.caret_col, 0);
    }

    /// 组合符打头时 measure_text 给一个宽 0 的簇，按 1 格排。
    #[test]
    fn a_leading_zero_width_cluster_takes_one_cell() {
        let mut r = row(10);
        let p = measured("\u{301}a", None);
        assert_eq!(p.clusters[0].width, 0);
        let placed = compose(&mut r, &p, 0);
        assert_eq!(r.cells[0].ch, '\u{301}');
        assert_eq!(r.cells[1].ch, 'a');
        assert_eq!(placed.caret_col, 2);
    }

    #[test]
    fn clusters_must_cover_the_text() {
        let c = |end| TextCluster { end, width: 1 };
        let p = |text: &str, ends: &[usize]| Preedit {
            text: text.into(),
            cursor: None,
            clusters: ends.iter().map(|&e| c(e)).collect(),
        };
        assert!(covers(&p("ab", &[1, 2])));
        assert!(!covers(&p("ab", &[])), "not measured");
        assert!(!covers(&p("ab", &[1])), "stops short");
        assert!(!covers(&p("ab", &[1, 1, 2])), "empty cluster");
        assert!(!covers(&p("ab", &[2, 1])), "goes back");
        assert!(!covers(&p("中", &[1, 3])), "inside a character");
        assert!(!covers(&p("ab", &[1, 3])), "past the end");
    }

    /// 没量时的退路：组合符、ZWJ、变体选择符并进前一个簇，打头时自成宽 0 的簇；其余每字一格。
    #[test]
    fn the_unmeasured_fallback_keeps_marks_with_their_base() {
        let c = |end, width| TextCluster { end, width };
        assert_eq!(
            unmeasured("\u{301}e\u{301}中\u{2764}\u{fe0f}x"),
            [c(2, 0), c(5, 1), c(8, 1), c(14, 1), c(15, 1)]
        );
        assert_eq!(unmeasured(""), []);
    }

    /// 退路的簇和量过的一样排：打头宽 0 的簇占一格，插入点在簇中间时算到终点。
    #[test]
    fn the_fallback_is_laid_out_like_measured_clusters() {
        let p = Preedit {
            text: "\u{301}e\u{301}x".into(),
            cursor: Some((3, 3)),
            clusters: Vec::new(),
        };
        let mut r = row(10);
        let placed = place(&mut r, &p, &unmeasured(&p.text), 0);
        assert_eq!(r.cells[0].ch, '\u{301}');
        assert_eq!(r.grapheme(&r.cells[1]), Some("e\u{301}"));
        assert_eq!(r.cells[2].ch, 'x');
        assert_eq!(placed.caret_col, 2);
    }

    /// 没量过是调用方的错，debug 下报出来；报错里没有预编辑的文字。
    #[test]
    #[cfg(debug_assertions)]
    fn unmeasured_text_is_caught_without_printing_it() {
        let p = Preedit {
            text: "hunter2".into(),
            ..Preedit::default()
        };
        let err = std::panic::catch_unwind(|| compose(&mut row(10), &p, 0)).unwrap_err();
        let msg = err.downcast_ref::<String>().expect("formatted message");
        assert!(
            msg.contains("preedit clusters don't cover the text"),
            "{msg}"
        );
        assert!(msg.contains("7 bytes, 0 clusters"), "{msg}");
        assert!(!msg.contains("hunter2"), "{msg}");
    }
}
