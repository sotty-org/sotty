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
        GCB_FROM_BITS[self.gcb_bits() as usize]
    }

    /// GCB 的 4 位编码（`GCB_FROM_BITS` 的下标）。
    #[inline]
    fn gcb_bits(self) -> u32 {
        (self.0 >> 2 & 0b1111) as u32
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

    /// 接在 grapheme cluster 里时不占宽度（组合符、ZWJ、VS、肤色修饰符、韩文中声终声、Prepend 等）。
    /// mode 2027 下，接上去的码点不是这一类，整个 cluster 就变成 2 格。
    #[inline]
    pub fn zero_in_grapheme(self) -> bool {
        self.0 & 1 << 10 != 0
    }

    /// Emoji_Modifier_Base：后面可以跟肤色修饰符的 emoji，例如 👍。
    #[inline]
    pub fn emoji_modifier_base(self) -> bool {
        self.0 & 1 << 11 != 0
    }

    /// Emoji_Modifier：肤色修饰符 U+1F3FB..U+1F3FF。
    #[inline]
    pub fn emoji_modifier(self) -> bool {
        self.0 & 1 << 12 != 0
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
            .field("zero_in_grapheme", &self.zero_in_grapheme())
            .field("emoji_modifier_base", &self.emoji_modifier_base())
            .field("emoji_modifier", &self.emoji_modifier())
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

/// GCB 编码的集合：第 i 位表示编码 i 的 GCB 在 `gcbs` 里。
const fn gcb_set(gcbs: &[Gcb]) -> u16 {
    let mut set = 0;
    let mut i = 0;
    while i < GCB_FROM_BITS.len() {
        let mut j = 0;
        while j < gcbs.len() {
            if GCB_FROM_BITS[i] as u8 == gcbs[j] as u8 {
                set |= 1 << i;
            }
            j += 1;
        }
        i += 1;
    }
    set
}

const SINGLE_BREAK_NEXT: u16 = gcb_set(&[Gcb::Other, Gcb::L, Gcb::LV, Gcb::LVT]);
const SINGLE_BREAK_PREV: u16 = gcb_set(&[Gcb::Other, Gcb::LV, Gcb::LVT, Gcb::V, Gcb::T]);

/// 不进断字状态机就能确定：单码点的 cluster `a` 和后面的 `b` 之间断开。覆盖批量写入里最常见的
/// 情况：`b` 是 Other 或韩文音节、初声（L、LV、LVT），`a` 是 Other 或 LV、LVT、V、T，这些组合在
/// UAX #29 里只能按 GB999 断开（GB6–GB8 只让 L 接音节、LV/V 接 V/T、LVT/T 接 T）。`a` 是 InCB
/// Linker 时要排除：UCD 18 里有 GCB 为 Other 的 Linker（U+1CF5、U+1CF6），后面接 Consonant 时
/// 按 GB9c 合并。
///
/// 批量写入时每个字符都要判断一次，GCB 直接按编码查位集合，不经过 `GCB_FROM_BITS`。
#[inline]
pub fn single_breaks_before(a: Props, b: Props) -> bool {
    (SINGLE_BREAK_NEXT >> b.gcb_bits()) & (SINGLE_BREAK_PREV >> a.gcb_bits()) & 1 != 0
        && a.incb() != InCB::Linker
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

    /// 批量写入在 ASCII 后面判断接不接时只用 `' '` 的属性，所有可打印 ASCII 都要一样。
    #[test]
    fn printable_ascii_props() {
        for c in ' '..='~' {
            let p = props(c);
            assert_eq!((p.gcb(), p.incb()), (Gcb::Other, InCB::None), "{c:?}");
        }
    }

    /// 位集合的写法和按 GCB 逐个比较的写法，在所有出现过的属性组合上结果一样。
    #[test]
    fn single_breaks_before_matches_gcb_lists() {
        let mut all: Vec<Props> = (0..=0x10ffff)
            .filter_map(char::from_u32)
            .map(props)
            .collect();
        all.sort_by_key(|p| p.0);
        all.dedup();
        for &a in &all {
            for &b in &all {
                let expected = matches!(b.gcb(), Gcb::Other | Gcb::L | Gcb::LV | Gcb::LVT)
                    && matches!(a.gcb(), Gcb::Other | Gcb::LV | Gcb::LVT | Gcb::V | Gcb::T)
                    && a.incb() != InCB::Linker;
                assert_eq!(single_breaks_before(a, b), expected, "{a:?} {b:?}");
            }
        }
    }

    /// `grapheme::BreakState::push_after` 依赖这一条：肤色修饰符能接上的两类前一个码点
    /// （Emoji_Modifier_Base、Prepend）都没有 InCB，所以修饰符不会延续 Linker 序列。
    #[test]
    fn modifier_bases_and_prepend_have_no_incb() {
        for c in (0..=0x10ffff).filter_map(char::from_u32) {
            let p = props(c);
            if p.emoji_modifier_base() || p.gcb() == Gcb::Prepend {
                assert_eq!(p.incb(), InCB::None, "U+{:04X}", c as u32);
            }
        }
    }

    /// `single_breaks_before` 说断开的，断字状态机也必须断开。按属性值去重后两两检查。
    #[test]
    fn single_breaks_before_agrees_with_is_break() {
        let seen: std::collections::BTreeSet<u16> = (0..=0x10ffff)
            .filter_map(char::from_u32)
            .map(|c| props(c).0)
            .collect();
        for &a in &seen {
            for &b in &seen {
                let (a, b) = (Props(a), Props(b));
                if single_breaks_before(a, b) {
                    assert!(
                        is_break(&mut BreakState::start(a), a, b),
                        "{:#06x} 后面接 {:#06x}",
                        a.0,
                        b.0
                    );
                }
            }
        }
        // 快路径要覆盖 CJK 和韩文音节。
        assert!(single_breaks_before(props('中'), props('文')));
        assert!(single_breaks_before(props('가'), props('각')));
    }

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
        for c in [
            '\u{301}',
            '\u{200d}',
            '\u{fe0f}',
            '\u{1f3fb}',
            '\u{1160}',
            '\u{600}',
        ] {
            assert!(props(c).zero_in_grapheme(), "U+{:04X}", c as u32);
        }
        for c in ['a', '中', '\u{93f}', '\u{1f1e6}', '\u{ad}'] {
            assert!(!props(c).zero_in_grapheme(), "U+{:04X}", c as u32);
        }
        assert!(
            props('\u{1f44d}').emoji_modifier_base() && !props('\u{2764}').emoji_modifier_base()
        );
        assert!(props('\u{1f3fd}').emoji_modifier() && !props('\u{1f44d}').emoji_modifier());
    }
}
