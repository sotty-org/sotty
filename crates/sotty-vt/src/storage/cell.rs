//! 一个格子，8 字节，按位打包。

/// 格子内容的种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContentTag {
    /// 单个码点；码点为 0 表示空格子。
    Codepoint = 0,
    /// 多码点 grapheme 的首码点，其余码点在页的 grapheme 表里。
    Grapheme = 1,
    /// 没有文字、只有背景色（调色板索引），擦除时产生，不占样式表。
    BgPalette = 2,
    /// 同上，背景色是 RGB。
    BgRgb = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)] // Wide::Wide 是宽字符首格，和 sotty_core 的叫法一致
pub(crate) enum Wide {
    Narrow = 0,
    /// 宽字符的首格。
    Wide = 1,
    /// 宽字符的第二格。
    SpacerTail = 2,
    /// 宽字符在行尾放不下、折到下一行时，留在本行行尾的格子。
    SpacerHead = 3,
}

/// 位布局：
/// ```text
///  0..24  内容：码点（21 位）、调色板索引或 RGB
/// 24..26  ContentTag
/// 26..28  Wide
/// 28      有超链接（M2）
/// 29      受保护（DECSCA、SPA 之后写的字符），选择性擦除跳过
/// 32..48  样式 id，0 是默认样式
/// ```
/// 全 0 就是空格子，所以清零的内存天然是空白。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[repr(transparent)]
pub(crate) struct Cell(u64);

// 页的格子数组用 `PageBuf`：新建时全是 0，不再逐格写 `Cell::BLANK`。下面两条在编译期确认前提。
const _: () = assert!(size_of::<Cell>() == 8);
const _: () = assert!(Cell::BLANK.0 == 0);
// SAFETY: `Cell` 是 repr(transparent) 的 u64，任何位模式都是合法值，全 0 就是空格子 `Cell::BLANK`。
#[allow(unsafe_code)]
unsafe impl sotty_alloc::ZeroBits for Cell {}

const CONTENT_MASK: u64 = 0xff_ffff;
const TAG_SHIFT: u32 = 24;
const WIDE_SHIFT: u32 = 26;
const LINK_BIT: u64 = 1 << 28;
const PROTECTED_BIT: u64 = 1 << 29;
const SEMANTIC_SHIFT: u32 = 30;
const STYLE_SHIFT: u32 = 32;

/// OSC 133 划出的语义区。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Semantic {
    #[default]
    Output = 0,
    Input = 1,
    Prompt = 2,
}

const SEMANTICS: [Semantic; 4] = [
    Semantic::Output,
    Semantic::Input,
    Semantic::Prompt,
    Semantic::Output,
];

const TAGS: [ContentTag; 4] = [
    ContentTag::Codepoint,
    ContentTag::Grapheme,
    ContentTag::BgPalette,
    ContentTag::BgRgb,
];
const WIDES: [Wide; 4] = [Wide::Narrow, Wide::Wide, Wide::SpacerTail, Wide::SpacerHead];

impl Cell {
    pub(crate) const BLANK: Cell = Cell(0);

    /// 按位原样取出、放回（压缩历史页用，见 `page/packed.rs`）。
    #[inline]
    pub(crate) const fn bits(self) -> u64 {
        self.0
    }

    #[inline]
    pub(crate) const fn from_bits(bits: u64) -> Cell {
        Cell(bits)
    }

    #[inline]
    pub(crate) const fn new(c: char, wide: Wide, style: u16) -> Cell {
        Cell(c as u64 | (wide as u64) << WIDE_SHIFT | (style as u64) << STYLE_SHIFT)
    }

    /// 只有背景色的空格子。
    pub(crate) fn bg(color: sotty_core::Color) -> Cell {
        match color.kind() {
            sotty_core::ColorKind::Default => Cell::BLANK,
            sotty_core::ColorKind::Indexed(i) => {
                Cell(i as u64 | (ContentTag::BgPalette as u64) << TAG_SHIFT)
            }
            sotty_core::ColorKind::Rgb(c) => Cell(
                ((c.r as u64) << 16 | (c.g as u64) << 8 | c.b as u64)
                    | (ContentTag::BgRgb as u64) << TAG_SHIFT,
            ),
        }
    }

    /// 写字符用的模板：样式和语义区，内容为空。
    #[inline]
    pub(crate) const fn template(style: u16, semantic: Semantic) -> Cell {
        Cell((style as u64) << STYLE_SHIFT | (semantic as u64) << SEMANTIC_SHIFT)
    }

    /// 带上受保护标记（模板用：之后写的字符都受保护）。
    #[inline]
    pub(crate) const fn protected(self) -> Cell {
        Cell(self.0 | PROTECTED_BIT)
    }

    #[inline]
    pub(crate) fn is_protected(self) -> bool {
        self.0 & PROTECTED_BIT != 0
    }

    /// 在模板上填字符。
    #[inline]
    pub(crate) const fn with_char(self, c: char, wide: Wide) -> Cell {
        Cell(
            self.0 & !(CONTENT_MASK | 0b1111 << TAG_SHIFT) | c as u64 | (wide as u64) << WIDE_SHIFT,
        )
    }

    #[inline]
    pub(crate) fn semantic(self) -> Semantic {
        SEMANTICS[(self.0 >> SEMANTIC_SHIFT & 0b11) as usize]
    }

    #[inline]
    pub(crate) fn has_link(self) -> bool {
        self.0 & LINK_BIT != 0
    }

    #[inline]
    pub(crate) fn set_link_bit(&mut self, on: bool) {
        if on {
            self.0 |= LINK_BIT;
        } else {
            self.0 &= !LINK_BIT;
        }
    }

    #[inline]
    pub(crate) fn tag(self) -> ContentTag {
        TAGS[(self.0 >> TAG_SHIFT & 0b11) as usize]
    }

    #[inline]
    pub(crate) fn wide(self) -> Wide {
        WIDES[(self.0 >> WIDE_SHIFT & 0b11) as usize]
    }

    #[inline]
    pub(crate) fn set_wide(&mut self, wide: Wide) {
        self.0 = self.0 & !(0b11 << WIDE_SHIFT) | (wide as u64) << WIDE_SHIFT;
    }

    /// 同 `wide() == Wide::SpacerHead`，不查表（reflow 按段拷贝的内层循环用）。
    #[inline]
    pub(crate) fn is_spacer_head(self) -> bool {
        self.0 >> WIDE_SHIFT & 0b11 == Wide::SpacerHead as u64
    }

    #[inline]
    pub(crate) fn with_style(mut self, id: u16) -> Cell {
        self.set_style(id);
        self
    }

    #[inline]
    pub(crate) fn style(self) -> u16 {
        (self.0 >> STYLE_SHIFT) as u16
    }

    #[inline]
    pub(crate) fn set_style(&mut self, id: u16) {
        self.0 = self.0 & !(0xffff << STYLE_SHIFT) | (id as u64) << STYLE_SHIFT;
    }

    /// 首码点；空格子和只有背景色的格子返回 None。
    #[inline]
    pub(crate) fn codepoint(self) -> Option<char> {
        match self.tag() {
            ContentTag::Codepoint | ContentTag::Grapheme => {
                char::from_u32((self.0 & CONTENT_MASK) as u32).filter(|&c| c != '\0')
            }
            _ => None,
        }
    }

    pub(crate) fn mark_grapheme(&mut self) {
        self.0 = self.0 & !(0b11 << TAG_SHIFT) | (ContentTag::Grapheme as u64) << TAG_SHIFT;
    }

    /// 只有背景色的格子的颜色。
    pub(crate) fn bg_color(self) -> Option<sotty_core::Color> {
        let v = self.0 & CONTENT_MASK;
        match self.tag() {
            ContentTag::BgPalette => Some(sotty_core::Color::indexed(v as u8)),
            ContentTag::BgRgb => Some(sotty_core::Color::rgb(sotty_core::Rgb::new(
                (v >> 16) as u8,
                (v >> 8) as u8,
                v as u8,
            ))),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn has_text(self) -> bool {
        self.codepoint().is_some()
    }

    #[inline]
    pub(crate) fn is_blank(self) -> bool {
        self.0 == 0
    }

    /// 空格子：没有码点、不是宽字符的任何一半、不是背景色格子；样式和语义区不看（libghostty 的
    /// `Cell.isEmpty`）。和 `is_blank`（整个格子是 0）不同。
    #[inline]
    pub(crate) fn is_empty(self) -> bool {
        matches!(self.tag(), ContentTag::Codepoint | ContentTag::Grapheme)
            && self.codepoint().is_none()
            && self.wide() == Wide::Narrow
    }
}

impl std::fmt::Debug for Cell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cell")
            .field("tag", &self.tag())
            .field("cp", &self.codepoint())
            .field("wide", &self.wide())
            .field("style", &self.style())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sotty_core::{Color, Rgb};

    #[test]
    fn packing() {
        let mut c = Cell::new('中', Wide::Wide, 7);
        assert_eq!(c.codepoint(), Some('中'));
        assert_eq!(c.wide(), Wide::Wide);
        assert_eq!(c.style(), 7);
        c.set_style(65535);
        c.set_wide(Wide::Narrow);
        assert_eq!(
            (c.codepoint(), c.wide(), c.style()),
            (Some('中'), Wide::Narrow, 65535)
        );
        c.mark_grapheme();
        assert_eq!((c.tag(), c.codepoint()), (ContentTag::Grapheme, Some('中')));
        assert!(Cell::BLANK.is_blank() && Cell::BLANK.codepoint().is_none());
        assert_eq!(
            Cell::new('\u{10ffff}', Wide::Narrow, 0).codepoint(),
            Some('\u{10ffff}')
        );
        let t = Cell::template(9, Semantic::Prompt);
        let mut d = t.with_char('x', Wide::Narrow);
        assert_eq!(
            (d.codepoint(), d.style(), d.semantic(), d.wide()),
            (Some('x'), 9, Semantic::Prompt, Wide::Narrow)
        );
        d.set_link_bit(true);
        assert!(d.has_link());
        let e = d.with_char('y', Wide::Wide);
        assert_eq!(e.codepoint(), Some('y'));
        assert!(e.has_link(), "with_char 不动链接位");
    }

    #[test]
    fn background_cells() {
        let c = Cell::bg(Color::indexed(4));
        assert_eq!(
            (c.tag(), c.bg_color(), c.codepoint()),
            (ContentTag::BgPalette, Some(Color::indexed(4)), None)
        );
        let rgb = Color::rgb(Rgb::new(1, 2, 3));
        assert_eq!(Cell::bg(rgb).bg_color(), Some(rgb));
        assert!(Cell::bg(Color::DEFAULT).is_blank());
    }
}
