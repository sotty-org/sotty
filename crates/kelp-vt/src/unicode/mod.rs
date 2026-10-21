//! Unicode 属性：单码点宽度、grapheme cluster 边界。
//!
//! 表在构建前用 `tools/gen_unicode.py` 从 UCD 生成（`tables.rs`），运行时只查表，
//! 不依赖通用的 segmentation 库。宽度规则见生成脚本里的 `cell_width`；
//! cluster 合并后的宽度（VS16、国旗等）由内核在写入时决定（设计文档 §3.7）。

mod grapheme;
mod tables;

pub use grapheme::{BreakState, is_break};

pub const UNICODE_VERSION: &str = tables::UNICODE_VERSION;

/// UAX #29 的 Grapheme_Cluster_Break 属性。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gcb {
    Other,
    CR,
    LF,
    Control,
    Extend,
    Zwj,
    RegionalIndicator,
    Prepend,
    SpacingMark,
    L,
    V,
    T,
    LV,
    LVT,
}

/// Indic_Conjunct_Break 属性，只用于 GB9c。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InCB {
    None,
    Linker,
    Consonant,
    Extend,
}

const GCB_FROM_BITS: [Gcb; 16] = [
    Gcb::Other,
    Gcb::CR,
    Gcb::LF,
    Gcb::Control,
    Gcb::Extend,
    Gcb::Zwj,
    Gcb::RegionalIndicator,
    Gcb::Prepend,
    Gcb::SpacingMark,
    Gcb::L,
    Gcb::V,
    Gcb::T,
    Gcb::LV,
    Gcb::LVT,
    Gcb::Other,
    Gcb::Other,
];

const INCB_FROM_BITS: [InCB; 4] = [InCB::None, InCB::Linker, InCB::Consonant, InCB::Extend];

/// 一个码点的属性，打包成 u16（布局见 `tools/gen_unicode.py`）。
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Props(u16);

impl Props {
    /// 单个码点占几格：0、1 或 2。
    #[inline]
    pub fn width(self) -> u8 {
        (self.0 & 0b11) as u8
    }

    #[inline]
    pub fn gcb(self) -> Gcb {
        GCB_FROM_BITS[(self.0 >> 2 & 0b1111) as usize]
    }

    #[inline]
    pub fn extended_pictographic(self) -> bool {
        self.0 & 1 << 6 != 0
    }

    #[inline]
    pub fn incb(self) -> InCB {
        INCB_FROM_BITS[(self.0 >> 7 & 0b11) as usize]
    }

    /// 有 emoji 变体序列：后面跟 VS16（U+FE0F）时按 emoji 呈现，跟 VS15 时按文本呈现。
    #[inline]
    pub fn has_emoji_variation(self) -> bool {
        self.0 & 1 << 9 != 0
    }
}

impl std::fmt::Debug for Props {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Props")
            .field("width", &self.width())
            .field("gcb", &self.gcb())
            .field("extended_pictographic", &self.extended_pictographic())
            .field("incb", &self.incb())
            .field("has_emoji_variation", &self.has_emoji_variation())
            .finish()
    }
}

#[inline]
pub fn props(c: char) -> Props {
    let cp = c as u32;
    let block = tables::STAGE1[(cp >> tables::SHIFT) as usize] as usize;
    let low = (cp & ((1 << tables::SHIFT) - 1)) as usize;
    Props(tables::STAGE2[block << tables::SHIFT | low])
}

/// 单个码点占几格。ASCII 走快路径，不查表。
#[inline]
pub fn width(c: char) -> u8 {
    if (' '..'\x7f').contains(&c) {
        1
    } else {
        props(c).width()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths() {
        let cases = [
            ('a', 1),
            ('~', 1),
            ('\u{7f}', 0),
            ('\u{a0}', 1),
            ('\u{ad}', 1),   // 软连字符
            ('\u{301}', 0),  // 组合重音
            ('\u{600}', 1),  // 阿拉伯数字符号：Prepend 的 Cf，可见
            ('\u{fff9}', 1), // 行间注释符：不是 Default_Ignorable 的 Cf，可见
            ('\u{2028}', 0), // 行分隔符
            ('\u{200b}', 0), // 零宽空格
            ('\u{200d}', 0), // ZWJ
            ('\u{fe0f}', 0), // VS16
            ('中', 2),
            ('ア', 2),
            ('ｱ', 1), // 半角片假名
            ('한', 2),
            ('\u{1100}', 2), // 韩文初声
            ('\u{115f}', 0), // 韩文初声填充符：Default_Ignorable
            ('\u{1160}', 0), // 韩文中声
            ('\u{11a8}', 0), // 韩文终声
            ('😀', 2),
            ('\u{2764}', 1),  // ❤ 默认文本呈现
            ('\u{1f1e8}', 2), // 区域指示符
            ('\u{2800}', 1),  // Braille spinner
            ('✳', 1),
            ('\u{2e3a}', 2),  // 双连长破折号
            ('\u{2e3b}', 2),  // 三连长破折号：封顶 2 格
            ('\u{20000}', 2), // CJK 扩展 B
            ('\u{3fffd}', 2), // 未分配但在 Wide 的 @missing 区间里
            ('\u{e000}', 1),  // 私用区
        ];
        for (c, w) in cases {
            assert_eq!(width(c), w, "U+{:04X}", c as u32);
        }
    }

    #[test]
    fn ascii_fast_path_matches_table() {
        for c in ' '..'\x7f' {
            assert_eq!(props(c).width(), 1, "{c:?}");
        }
    }

    #[test]
    fn properties() {
        assert_eq!(props('\u{200d}').gcb(), Gcb::Zwj);
        assert_eq!(props('\u{1f1e8}').gcb(), Gcb::RegionalIndicator);
        assert_eq!(props('\r').gcb(), Gcb::CR);
        assert!(props('😀').extended_pictographic());
        assert!(!props('a').extended_pictographic());
        assert_eq!(props('\u{94d}').incb(), InCB::Linker); // 天城文 virama
        assert_eq!(props('क').incb(), InCB::Consonant);
        assert!(props('\u{2764}').has_emoji_variation());
        assert!(!props('中').has_emoji_variation());
    }
}
