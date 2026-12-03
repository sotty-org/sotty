//! alacritty 的格子 → sotty-core 的快照行。颜色不解析，只换个表示。

use std::collections::HashMap;
use std::num::NonZeroU32;

use alacritty_terminal::term::cell::{Cell as ACell, Flags};
use alacritty_terminal::vte::ansi::{Color as AColor, NamedColor};
use sotty_core::{
    Cell, CellExtra, CellFlags, Color, HyperlinkId, Rgb, Row, RowFlags, UnderlineStyle,
};

/// alacritty 的超链接没有数字 id，这里按 (id, uri) 分配一个稳定的编号，hit_test 再反查 uri。
#[derive(Default)]
pub(super) struct LinkTable {
    ids: HashMap<(String, String), HyperlinkId>,
    uris: Vec<std::sync::Arc<str>>,
}

impl LinkTable {
    pub(super) fn intern(&mut self, id: &str, uri: &str) -> HyperlinkId {
        if let Some(&h) = self.ids.get(&(id.to_owned(), uri.to_owned())) {
            return h;
        }
        self.uris.push(uri.into());
        let h = HyperlinkId(NonZeroU32::new(self.uris.len() as u32).expect("从 1 开始"));
        self.ids.insert((id.to_owned(), uri.to_owned()), h);
        h
    }

    pub(super) fn uri(&self, id: HyperlinkId) -> Option<std::sync::Arc<str>> {
        self.uris.get(id.0.get() as usize - 1).cloned()
    }
}

pub(super) fn color(c: AColor) -> Color {
    match c {
        AColor::Spec(rgb) => Color::rgb(Rgb::new(rgb.r, rgb.g, rgb.b)),
        AColor::Indexed(i) => Color::indexed(i),
        AColor::Named(n) => match n as usize {
            i @ 0..16 => Color::indexed(i as u8),
            // Dim 系列：Flags::DIM 已经记在格子上，颜色本身退回到普通色
            i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
                Color::indexed((i - NamedColor::DimBlack as usize) as u8)
            }
            // Foreground / Background / BrightForeground / DimForeground：按位置取默认色
            _ => Color::DEFAULT,
        },
    }
}

fn underline(flags: Flags) -> UnderlineStyle {
    if flags.contains(Flags::UNDERCURL) {
        UnderlineStyle::Curly
    } else if flags.contains(Flags::DOUBLE_UNDERLINE) {
        UnderlineStyle::Double
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        UnderlineStyle::Dotted
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        UnderlineStyle::Dashed
    } else if flags.contains(Flags::UNDERLINE) {
        UnderlineStyle::Single
    } else {
        UnderlineStyle::None
    }
}

fn cell_flags(flags: Flags) -> CellFlags {
    const MAP: [(Flags, CellFlags); 9] = [
        (Flags::BOLD, CellFlags::BOLD),
        (Flags::ITALIC, CellFlags::ITALIC),
        (Flags::DIM, CellFlags::DIM),
        (Flags::INVERSE, CellFlags::INVERSE),
        (Flags::HIDDEN, CellFlags::HIDDEN),
        (Flags::STRIKEOUT, CellFlags::STRIKE),
        (Flags::WIDE_CHAR, CellFlags::WIDE),
        (Flags::WIDE_CHAR_SPACER, CellFlags::WIDE_SPACER),
        (
            Flags::LEADING_WIDE_CHAR_SPACER,
            CellFlags::LEADING_WIDE_SPACER,
        ),
    ];
    let mut out = CellFlags::empty();
    for (a, k) in MAP {
        if flags.contains(a) {
            out |= k;
        }
    }
    out.with_underline(underline(flags))
}

/// 把 alacritty 的一行写进快照行，复用 `row` 已有的容量。
pub(super) fn write_row<'a>(
    row: &mut Row,
    cells: impl ExactSizeIterator<Item = &'a ACell>,
    links: &mut LinkTable,
) {
    row.reset(cells.len());
    let mut cluster = String::new();
    for (col, src) in cells.enumerate() {
        let spacer = src
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
        row.cells[col] = Cell {
            ch: if spacer { ' ' } else { src.c },
            fg: color(src.fg),
            bg: color(src.bg),
            flags: cell_flags(src.flags),
            extra: 0,
        };
        if src.flags.contains(Flags::WRAPLINE) {
            row.flags |= RowFlags::WRAPPED;
        }
        let zerowidth = src.zerowidth().filter(|z| !z.is_empty());
        let underline_color = src.underline_color().map(color).unwrap_or(Color::DEFAULT);
        let hyperlink = src.hyperlink().map(|h| links.intern(h.id(), h.uri()));
        if zerowidth.is_none() && underline_color.is_default() && hyperlink.is_none() {
            continue;
        }
        let grapheme = zerowidth.map(|z| {
            cluster.clear();
            cluster.push(src.c);
            cluster.extend(z);
            row.push_text(&cluster)
        });
        row.push_extra(
            col,
            CellExtra {
                grapheme,
                underline_color,
                hyperlink,
            },
        );
    }
}
