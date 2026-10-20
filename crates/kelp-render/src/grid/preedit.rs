//! IME 预编辑：在光标位置用预编辑文本覆盖网格（只在渲染端替换，不写回内核）。设计见 §5.8。

use kelp_core::{Cell, CellExtra, CellFlags, Row, UnderlineStyle};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// 与 winit `Ime::Preedit(text, cursor)` 对应。`cursor` 是 text 里的字节区间：
/// 起止相同表示插入点，不同表示输入法选中的分句（画粗下划线），插入点取区间末尾。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preedit {
    pub text: String,
    pub cursor: Option<(usize, usize)>,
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

fn is_regional_indicator(c: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)
}

fn clusters(text: &str) -> Vec<Cluster> {
    let mut out: Vec<Cluster> = Vec::new();
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        let join = match out.last() {
            None => false,
            Some(last) => {
                let prev = &text[last.text.clone()];
                // 组合字符、VS16 这类零宽字符，以及 ZWJ 前后的字符，并进前一个 cluster；
                // 两个地区指示符配成一面国旗
                c.width() == Some(0)
                    || c == '\u{200d}'
                    || prev.ends_with('\u{200d}')
                    || (is_regional_indicator(c)
                        && prev.chars().count() == 1
                        && prev.chars().all(is_regional_indicator))
            }
        };
        match out.last_mut() {
            Some(last) if join => last.text.end = end,
            _ => out.push(Cluster {
                text: i..end,
                width: 0,
            }),
        }
    }
    // 宽度按整个 cluster 算：VS16 让前一个字符变成两格宽的 emoji，国旗也是两格（复查 #8）
    for c in &mut out {
        c.width = (UnicodeWidthStr::width(&text[c.text.clone()]) as u16).clamp(1, 2);
    }
    out
}

/// 把预编辑文本写进 `row`（`row` 已经是光标所在行的拷贝），返回起始列和插入点列。
/// 超出行尾时整体左移；比整行还宽时丢掉开头，保证插入点可见。
pub(crate) fn compose(row: &mut Row, p: &Preedit, cursor_col: u16) -> Placed {
    let cols = row.cells.len() as u16;
    let mut cl = clusters(&p.text);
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
        let p = Preedit {
            text: "zhong文".into(),
            cursor: Some((8, 8)),
        };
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
        let p = Preedit {
            text: "你好世界".into(),
            cursor: Some((6, 12)),
        };
        compose(&mut r, &p, 0);
        assert_eq!(r.cells[0].flags.underline(), UnderlineStyle::Single);
        assert_eq!(r.cells[4].flags.underline(), UnderlineStyle::Double);
    }

    #[test]
    fn shifts_left_at_line_end_and_keeps_caret_visible() {
        let mut r = row(10);
        let p = Preedit {
            text: "abcdef".into(),
            cursor: None,
        };
        let placed = compose(&mut r, &p, 8);
        assert_eq!(placed.start_col, 4);
        assert_eq!(text(&r), "    abcdef");
        let mut r = row(4);
        let p = Preedit {
            text: "abcdefgh".into(),
            cursor: None,
        };
        let placed = compose(&mut r, &p, 0);
        assert_eq!(text(&r), "efgh");
        assert_eq!(placed.caret_col, 3);
    }

    #[test]
    fn vs16_and_flags_are_two_cells() {
        let mut r = row(10);
        let placed = compose(
            &mut r,
            &Preedit {
                text: "\u{2764}\u{FE0F}\u{1F1E8}\u{1F1F3}x".into(),
                cursor: None,
            },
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
        let placed = compose(
            &mut r,
            &Preedit {
                text: "abc".into(),
                cursor: None,
            },
            5,
        );
        assert_eq!(placed.start_col, 3);
        assert_eq!(r.cells[2], Cell::BLANK, "左半格的宽字形会和预编辑重叠");
        assert_eq!(text(&r), "   abc");
    }

    #[test]
    fn combining_marks_join_their_base() {
        let mut r = row(10);
        compose(
            &mut r,
            &Preedit {
                text: "e\u{301}x".into(),
                cursor: None,
            },
            0,
        );
        assert_eq!(r.grapheme(&r.cells[0]), Some("e\u{301}"));
        assert_eq!(r.cells[1].ch, 'x');
    }
}
