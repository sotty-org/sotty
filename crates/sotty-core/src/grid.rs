//! 快照里的行和格子。

use std::num::NonZeroU32;

use bitflags::bitflags;

use crate::color::Color;

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct CellFlags: u16 {
        const BOLD = 1 << 0;
        const ITALIC = 1 << 1;
        /// SGR 2（faint）。
        const DIM = 1 << 2;
        const INVERSE = 1 << 3;
        /// SGR 8（invisible）。
        const HIDDEN = 1 << 4;
        const STRIKE = 1 << 5;
        const BLINK = 1 << 6;
        /// 宽字符的首格。
        const WIDE = 1 << 7;
        /// 宽字符的第二格，`ch` 为空格，不画字形。
        const WIDE_SPACER = 1 << 8;
        /// 宽字符在行尾放不下、折到下一行时，在本行行尾留下的空格。
        const LEADING_WIDE_SPACER = 1 << 9;
        const OVERLINE = 1 << 10;
        /// 下划线样式占 3 位，用 `underline()` / `with_underline()` 读写。
        const UNDERLINE_MASK = 0b111 << 11;
        /// kitty 的 Unicode placeholder：这一格由 `RenderSnapshot::images` 里的图片覆盖，不画字形。
        const IMAGE_PLACEHOLDER = 1 << 14;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnderlineStyle {
    #[default]
    None = 0,
    Single = 1,
    Double = 2,
    Curly = 3,
    Dotted = 4,
    Dashed = 5,
}

impl CellFlags {
    pub fn underline(self) -> UnderlineStyle {
        match (self.bits() & Self::UNDERLINE_MASK.bits()) >> 11 {
            1 => UnderlineStyle::Single,
            2 => UnderlineStyle::Double,
            3 => UnderlineStyle::Curly,
            4 => UnderlineStyle::Dotted,
            5 => UnderlineStyle::Dashed,
            _ => UnderlineStyle::None,
        }
    }

    pub fn with_underline(self, style: UnderlineStyle) -> Self {
        let bits = (self.bits() & !Self::UNDERLINE_MASK.bits()) | (style as u16) << 11;
        Self::from_bits_retain(bits)
    }
}

/// OSC 8 超链接的 id，在同一个终端的快照之间保持稳定。URI 用 `TerminalCore::hit_test` 查。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HyperlinkId(pub NonZeroU32);

/// 一个格子，16 字节。少见的属性（多码点 grapheme、下划线颜色、超链接）放在行内的 `extras` 表里。
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// cluster 的首码点。空格子、宽字符占位格都是 `' '`。
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub flags: CellFlags,
    /// 0 表示没有额外属性；n 表示 `Row::extras[n - 1]`。
    pub extra: u16,
}

const _: () = assert!(std::mem::size_of::<Cell>() == 16);

impl Cell {
    pub const BLANK: Cell = Cell {
        ch: ' ',
        fg: Color::DEFAULT,
        bg: Color::DEFAULT,
        flags: CellFlags::empty(),
        extra: 0,
    };
}

impl Default for Cell {
    fn default() -> Self {
        Self::BLANK
    }
}

/// `Row::text` 里的一段，单位是字节。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextRange {
    pub start: u32,
    pub len: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellExtra {
    /// 完整的 cluster（含首码点、组合字符、ZWJ、VS16），只有多码点时才有。
    pub grapheme: Option<TextRange>,
    /// SGR 58。`Color::DEFAULT` 表示跟随前景色。
    pub underline_color: Color,
    pub hyperlink: Option<HyperlinkId>,
}

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct RowFlags: u8 {
        /// 软换行：本行内容接到下一行。
        const WRAPPED = 1 << 0;
        /// OSC 133;A 所在的行，给以后的命令块 UI 用。
        const PROMPT = 1 << 1;
    }
}

/// 视口里的一行。`cells`、`extras`、`text` 都会被反复复用，稳态下拷贝不分配内存。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub flags: RowFlags,
    /// 长度等于列数。
    pub cells: Vec<Cell>,
    pub extras: Vec<CellExtra>,
    /// 多码点 grapheme 的文本，由 `CellExtra::grapheme` 引用。
    pub text: String,
}

impl Row {
    /// 清空成 `cols` 个空格子，保留已分配的容量。
    pub fn reset(&mut self, cols: usize) {
        self.flags = RowFlags::empty();
        self.cells.clear();
        self.cells.resize(cols, Cell::BLANK);
        self.extras.clear();
        self.text.clear();
    }

    pub fn extra(&self, cell: &Cell) -> Option<&CellExtra> {
        (cell.extra as usize)
            .checked_sub(1)
            .and_then(|i| self.extras.get(i))
    }

    /// 给 `cells[col]` 挂上额外属性。和上一条记录完全相同、又不含 grapheme 时直接共用，
    /// 所以按从左到右的顺序写入时，一个超链接（或一段同色下划线）只占一条记录。
    pub fn push_extra(&mut self, col: usize, extra: CellExtra) {
        if extra.grapheme.is_some() || self.extras.last() != Some(&extra) {
            self.extras.push(extra);
        }
        self.cells[col].extra = u16::try_from(self.extras.len()).expect("extras 超过 u16 上限");
    }

    /// 把多码点 cluster 写进 `text`，返回给 `CellExtra::grapheme` 用的范围。
    ///
    /// 内容来自程序输出，不能因为超长而 panic：超过 `u16::MAX` 字节的 cluster 在字符边界处截断。
    /// 内核本身也应该限制 cluster 长度，这里只是兜底。
    pub fn push_text(&mut self, cluster: &str) -> TextRange {
        let start = u32::try_from(self.text.len()).expect("行文本超过 u32 上限");
        let mut end = cluster.len().min(u16::MAX as usize);
        while !cluster.is_char_boundary(end) {
            end -= 1;
        }
        let len = end as u16;
        self.text.push_str(&cluster[..end]);
        TextRange { start, len }
    }

    /// 这一格要画的文本：多码点 cluster 返回完整文本，否则返回 None（直接用 `cell.ch`）。
    pub fn grapheme(&self, cell: &Cell) -> Option<&str> {
        let range = self.extra(cell)?.grapheme?;
        let start = range.start as usize;
        self.text.get(start..start + range.len as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_cluster_is_truncated_on_char_boundary() {
        let mut row = Row::default();
        row.reset(1);
        let cluster: String = std::iter::once('a')
            .chain(std::iter::repeat_n('\u{301}', 40_000))
            .collect();
        let range = row.push_text(&cluster);
        let text = &row.text[range.start as usize..][..range.len as usize];
        assert!(text.len() <= u16::MAX as usize);
        assert!(cluster.starts_with(text) && text.starts_with('a'));
    }

    #[test]
    fn link_cells_share_one_extra() {
        let mut row = Row::default();
        row.reset(6);
        let link = CellExtra {
            hyperlink: Some(HyperlinkId(NonZeroU32::new(7).unwrap())),
            ..Default::default()
        };
        for col in 0..4 {
            row.push_extra(col, link);
        }
        let range = row.push_text("e\u{301}");
        let grapheme = CellExtra {
            grapheme: Some(range),
            ..link
        };
        row.push_extra(4, grapheme);
        row.push_extra(5, link);
        assert_eq!(row.extras.len(), 3);
        assert!(row.cells[..4].iter().all(|c| c.extra == 1));
        assert_eq!(row.extra(&row.cells[5]).unwrap().hyperlink, link.hyperlink);
    }

    #[test]
    fn underline_bits() {
        let flags = CellFlags::BOLD.with_underline(UnderlineStyle::Curly);
        assert_eq!(flags.underline(), UnderlineStyle::Curly);
        assert!(flags.contains(CellFlags::BOLD));
        assert_eq!(flags.with_underline(UnderlineStyle::None), CellFlags::BOLD);
    }

    #[test]
    fn grapheme_lookup() {
        let mut row = Row::default();
        row.reset(4);
        row.cells[1].ch = 'e';
        let range = row.push_text("e\u{301}");
        row.push_extra(
            1,
            CellExtra {
                grapheme: Some(range),
                ..Default::default()
            },
        );
        assert_eq!(row.grapheme(&row.cells[1]), Some("e\u{301}"));
        assert_eq!(row.grapheme(&row.cells[0]), None);

        row.reset(4);
        assert!(row.extras.is_empty() && row.text.is_empty());
        assert_eq!(row.cells, vec![Cell::BLANK; 4]);
    }
}
