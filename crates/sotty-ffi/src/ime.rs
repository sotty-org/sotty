//! 输入法：AppKit 的 selectedRange（UTF-16 单位）换成预编辑文本里的字节区间
//! （`include/sotty.h` 的 `sotty_window_ime_preedit`）。

use sotty_render::Preedit;

/// `sotty_window_ime_preedit` 的参数 → Session 的预编辑。没有文字或者是空串时是 None（清掉）。
/// `clusters` 由 appcore 量。
pub fn preedit(text: Option<&str>, location: u64, length: u64) -> Option<Preedit> {
    let text = text.filter(|t| !t.is_empty())?;
    Some(Preedit {
        text: text.to_owned(),
        cursor: Some(byte_range(text, location, length)),
        clusters: Vec::new(),
    })
}

/// `text` 里 UTF-16 区间 `[location, location + length)` 对应的字节区间。越界的截到末尾
/// （原生拼音会给越界的值；location 是 NSNotFound 时也落到这里，插入点在末尾）；落在代理对
/// 中间的往前取整到这个字符的开头。
pub fn byte_range(text: &str, location: u64, length: u64) -> (usize, usize) {
    // length 不是负数，end 不会在 start 前面。
    (
        byte_offset(text, location),
        byte_offset(text, location.saturating_add(length)),
    )
}

/// 第 `units` 个 UTF-16 单位在 `text` 里的字节偏移。
fn byte_offset(text: &str, units: u64) -> usize {
    let mut seen: u64 = 0;
    for (i, c) in text.char_indices() {
        let next = seen + c.len_utf16() as u64;
        if next > units {
            return i;
        }
        seen = next;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NSNotFound 是 NSIntegerMax。
    const NOT_FOUND: u64 = i64::MAX as u64;

    #[test]
    fn an_empty_or_missing_text_clears() {
        assert_eq!(preedit(None, 0, 0), None);
        assert_eq!(preedit(Some(""), 0, 0), None);
        assert_eq!(
            preedit(Some("你好"), 1, 1),
            Some(Preedit {
                text: "你好".into(),
                cursor: Some((3, 6)),
                clusters: Vec::new(),
            })
        );
    }

    #[test]
    fn ascii_offsets_are_the_same() {
        assert_eq!(byte_range("nihao", 2, 0), (2, 2));
        assert_eq!(byte_range("nihao", 0, 5), (0, 5));
    }

    /// 汉字在 UTF-16 里一个单位，在 UTF-8 里三个字节。
    #[test]
    fn cjk_counts_three_bytes_per_unit() {
        assert_eq!(byte_range("你好吗", 1, 1), (3, 6));
        assert_eq!(byte_range("你好吗", 3, 0), (9, 9));
    }

    /// emoji 是代理对，两个单位、四个字节。
    #[test]
    fn surrogate_pairs_take_two_units() {
        assert_eq!(byte_range("a😀b", 1, 2), (1, 5));
        assert_eq!(byte_range("a😀b", 3, 0), (5, 5));
    }

    /// 落在代理对中间：往前取整到 emoji 的开头。
    #[test]
    fn the_middle_of_a_pair_rounds_down() {
        assert_eq!(byte_range("a😀b", 2, 0), (1, 1));
        assert_eq!(byte_range("a😀b", 0, 2), (0, 1));
    }

    /// 越界和 NSNotFound：截到末尾，插入点在最后。
    #[test]
    fn out_of_range_clamps_to_the_end() {
        assert_eq!(byte_range("拼音", 5, 3), (6, 6));
        assert_eq!(byte_range("拼音", NOT_FOUND, 0), (6, 6));
        assert_eq!(byte_range("拼音", 1, u64::MAX), (3, 6));
        assert_eq!(byte_range("", 0, 0), (0, 0));
    }
}
