//! 格子里首码点之后的其余码点（grapheme 表的值）。
//!
//! 绝大多数 cluster 只多几个码点（VS16、肤色修饰符、短的 ZWJ 序列），直接存在表项里，不单独分配：
//! 和 `String` 一样占 24 字节，表的桶大小不变。放不下的才放到堆上。

use super::page::MAX_GRAPHEME_CODEPOINTS;

/// 表项里最多放这么多字节。和判别式、长度字节一起正好 24 字节（下面的断言）。
const INLINE: usize = 22;

#[derive(Clone, Debug)]
pub(crate) enum Extra {
    /// `buf[..len]` 是 UTF-8。22 字节最多 22 个码点，碰不到 `MAX_GRAPHEME_CODEPOINTS`。
    Inline { len: u8, buf: [u8; INLINE] },
    /// 超过 22 字节的：国旗 tag 序列、长组合符串等。
    Heap(Box<str>),
}

const _: () = assert!(size_of::<Extra>() == 24);
const _: () = assert!(size_of::<(u32, Extra)>() == 32);

impl Default for Extra {
    fn default() -> Self {
        Extra::Inline {
            len: 0,
            buf: [0; INLINE],
        }
    }
}

impl Extra {
    pub(crate) fn from_str(s: &str) -> Self {
        if s.len() <= INLINE {
            let mut buf = [0; INLINE];
            buf[..s.len()].copy_from_slice(s.as_bytes());
            Extra::Inline {
                len: s.len() as u8,
                buf,
            }
        } else {
            Extra::Heap(s.into())
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        match self {
            Extra::Inline { len, buf } => {
                // 只有 `from_str` 和 `push` 写 `buf`，写进去的都是完整的 UTF-8。
                let s = std::str::from_utf8(&buf[..*len as usize]);
                debug_assert!(s.is_ok(), "内联的 grapheme 不是 UTF-8");
                s.unwrap_or_default()
            }
            Extra::Heap(s) => s,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Extra::Inline { len, .. } => *len == 0,
            Extra::Heap(s) => s.is_empty(),
        }
    }

    /// 追加一个码点。整个 cluster（首码点加这些）超过 `MAX_GRAPHEME_CODEPOINTS` 时丢掉，返回 false。
    pub(crate) fn push(&mut self, c: char) -> bool {
        if let Extra::Inline { len, buf } = self {
            let at = *len as usize;
            if at + c.len_utf8() <= INLINE {
                c.encode_utf8(&mut buf[at..]);
                *len += c.len_utf8() as u8;
                return true;
            }
        }
        let s = self.as_str();
        if s.chars().count() + 1 >= MAX_GRAPHEME_CODEPOINTS {
            return false;
        }
        let mut grown = String::with_capacity(s.len() + c.len_utf8());
        grown.push_str(s);
        grown.push(c);
        *self = Extra::Heap(grown.into_boxed_str());
        true
    }

    /// 表项之外占的堆内存。
    pub(crate) fn heap_bytes(&self) -> usize {
        match self {
            Extra::Inline { .. } => 0,
            Extra::Heap(s) => s.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pushed(cs: impl IntoIterator<Item = char>) -> (Extra, Vec<bool>) {
        let mut e = Extra::default();
        let stored = cs.into_iter().map(|c| e.push(c)).collect();
        (e, stored)
    }

    #[test]
    fn inline_up_to_22_bytes() {
        // 22 个 1 字节码点放满，第 23 个转到堆上，内容不变。
        let (mut e, stored) = pushed(std::iter::repeat_n('a', INLINE));
        assert!(stored.iter().all(|&s| s));
        assert!(matches!(e, Extra::Inline { len: 22, .. }));
        assert_eq!(e.heap_bytes(), 0);
        assert!(e.push('b'));
        assert!(matches!(e, Extra::Heap(_)));
        assert_eq!(e.as_str(), format!("{}b", "a".repeat(INLINE)));
        assert_eq!(e.heap_bytes(), INLINE + 1);
    }

    #[test]
    fn multibyte_code_point_that_does_not_fit_moves_to_heap() {
        // 20 字节之后再来一个 4 字节码点：放不下，整体转到堆上。
        let (mut e, _) = pushed(std::iter::repeat_n('\u{301}', 10));
        assert!(matches!(e, Extra::Inline { len: 20, .. }));
        assert!(e.push('\u{1f3fd}'));
        assert!(matches!(e, Extra::Heap(_)));
        assert_eq!(e.as_str(), format!("{}\u{1f3fd}", "\u{301}".repeat(10)));
    }

    #[test]
    fn family_and_flag_sequences() {
        // 👨‍👩‍👧‍👦 首码点之后 21 字节，内联；🏴󠁧󠁢󠁥󠁮󠁧󠁿 之后 24 字节，在堆上。
        let family = "\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}";
        let (e, _) = pushed(family.chars());
        assert!(matches!(e, Extra::Inline { len: 21, .. }));
        assert_eq!(e.as_str(), family);
        let flag = "\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}";
        let (e, _) = pushed(flag.chars());
        assert!(matches!(e, Extra::Heap(_)));
        assert_eq!(e.as_str(), flag);
        assert_eq!(Extra::from_str(family).as_str(), family);
        assert_eq!(Extra::from_str(flag).as_str(), flag);
    }

    #[test]
    fn code_points_past_the_limit_are_dropped() {
        // 首码点加 31 个额外码点到上限，再多的丢掉；内联和堆上一样。
        for c in ['a', '\u{301}'] {
            let (e, stored) = pushed(std::iter::repeat_n(c, MAX_GRAPHEME_CODEPOINTS + 3));
            let kept = MAX_GRAPHEME_CODEPOINTS - 1;
            assert!(stored[..kept].iter().all(|&s| s));
            assert!(stored[kept..].iter().all(|&s| !s));
            assert_eq!(e.as_str().chars().count(), kept);
        }
    }

    #[test]
    fn empty() {
        assert!(Extra::default().is_empty());
        assert_eq!(Extra::default().as_str(), "");
        assert!(!pushed(['x']).0.is_empty());
    }
}
