//! 显示来自终端程序的文字（标题、链接地址）之前的清理：去掉看不见、却能改变显示效果的字符，
//! 限制组合字符的叠加，防止伪装和撑爆界面。
//!
//! 字符范围按 Unicode 的 Default_Ignorable_Code_Point 和 Cf（格式字符）类整理，没有引入
//! Unicode 数据库依赖；范围来自 Unicode 15 的 DerivedCoreProperties.txt 和 UnicodeData.txt。

/// 看不见的字符：控制字符、Default_Ignorable_Code_Point、Cf 类格式字符、行和段分隔符。
pub fn is_invisible(c: char) -> bool {
    if c.is_control() {
        return true;
    }
    let u = c as u32;
    matches!(
        u,
        0x00AD          // soft hyphen
        | 0x034F        // combining grapheme joiner
        | 0x061C        // arabic letter mark
        | 0x115F..=0x1160 // hangul choseong/jungseong fillers
        | 0x17B4..=0x17B5
        | 0x180B..=0x180F // mongolian variation selectors, vowel separator
        | 0x200B..=0x200F // zero width space/non-joiner/joiner, LRM, RLM
        | 0x2028..=0x202E // line/paragraph separators, bidi embeddings and overrides
        | 0x2060..=0x206F // word joiner, invisible operators, bidi isolates, deprecated formats
        | 0x3164        // hangul filler
        | 0xFE00..=0xFE0F // variation selectors
        | 0xFEFF        // zero width no-break space / BOM
        | 0xFFA0        // halfwidth hangul filler
        | 0xFFF0..=0xFFFB // unassigned specials and interlinear annotation
        | 0x0600..=0x0605
        | 0x06DD
        | 0x070F
        | 0x0890..=0x0891
        | 0x08E2
        | 0x110BD
        | 0x110CD
        | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A
        | 0xE0000..=0xE0FFF // tags, variation selectors supplement
    )
}

/// 常见的组合附加符号块。叠几十个就能让一行字往上下撑出去（"Zalgo"）。
fn is_combining(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F | 0x0483..=0x0489 | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

/// 每个基字符后面最多保留的组合字符数。
const MAX_COMBINING: usize = 2;

/// 去掉看不见的字符、限制组合字符叠加，最多保留 `max_chars` 个字符，超出时末尾加 "…"。
pub fn clean(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max_chars.saturating_mul(4)));
    let mut kept = 0;
    let mut combining = 0;
    for c in text.chars() {
        if is_invisible(c) {
            continue;
        }
        if is_combining(c) {
            combining += 1;
            if combining > MAX_COMBINING {
                continue;
            }
        } else {
            combining = 0;
        }
        if kept == max_chars {
            out.push('…');
            return out;
        }
        out.push(c);
        kept += 1;
    }
    out
}

/// 把 host 换成给人看的形式：非 ASCII 的标签转成 punycode（`xn--…`），这样同形字仿冒
/// （比如西里尔字母的 а 冒充拉丁字母 a）一眼就能看出来。
pub fn display_host(host: &str) -> String {
    host.split('.')
        .map(|label| {
            if label.is_ascii() {
                label.to_ascii_lowercase()
            } else {
                punycode(&label.to_lowercase())
                    .map_or_else(|| clean(label, 63), |p| format!("xn--{p}"))
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// RFC 3492 punycode 编码（只用于显示，不做 IDNA 的规范化和映射）。
fn punycode(input: &str) -> Option<String> {
    const BASE: u32 = 36;
    const T_MIN: u32 = 1;
    const T_MAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;

    fn adapt(mut delta: u32, points: u32, first: bool) -> u32 {
        delta = if first { delta / DAMP } else { delta / 2 };
        delta += delta / points;
        let mut k = 0;
        while delta > ((BASE - T_MIN) * T_MAX) / 2 {
            delta /= BASE - T_MIN;
            k += BASE;
        }
        k + (BASE - T_MIN + 1) * delta / (delta + SKEW)
    }
    fn digit(d: u32) -> char {
        (if d < 26 {
            b'a' + d as u8
        } else {
            b'0' + (d - 26) as u8
        }) as char
    }

    let points: Vec<u32> = input.chars().map(|c| c as u32).collect();
    let mut out: String = input.chars().filter(char::is_ascii).collect();
    let basic = out.len() as u32;
    if basic > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias, mut handled) = (0x80u32, 0u32, 72u32, basic);
    while (handled as usize) < points.len() {
        let m = *points.iter().filter(|&&c| c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(handled + 1)?)?;
        n = m;
        for &c in &points {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias {
                        T_MIN
                    } else if k >= bias + T_MAX {
                        T_MAX
                    } else {
                        k - bias
                    };
                    if q < t {
                        break;
                    }
                    out.push(digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                out.push(digit(q));
                bias = adapt(delta, handled + 1, handled == basic);
                delta = 0;
                handled += 1;
            }
        }
        delta += 1;
        n += 1;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invisible_characters_are_removed() {
        let tricky =
            "a\u{200B}b\u{2060}c\u{FEFF}d\u{00AD}e\u{034F}f\u{180E}g\u{E0041}h\u{FE0F}i\u{3164}j";
        assert_eq!(clean(tricky, 100), "abcdefghij");
        assert_eq!(clean("x\u{202E}y\u{2066}z\u{2028}\u{7}", 100), "xyz");
    }

    #[test]
    fn combining_marks_are_capped_per_base_character() {
        let zalgo = format!("a{}b", "\u{0301}".repeat(50));
        assert_eq!(clean(&zalgo, 100), "a\u{0301}\u{0301}b");
        // 正常的单个附加符号不受影响。
        assert_eq!(clean("e\u{0301}", 100), "e\u{0301}");
    }

    #[test]
    fn long_text_is_cut_with_an_ellipsis() {
        assert_eq!(clean("abcdef", 3), "abc…");
        assert_eq!(clean("abc", 3), "abc");
        assert_eq!(clean("中文标题", 2), "中文…");
    }

    #[test]
    fn punycode_matches_rfc_3492_examples() {
        assert_eq!(punycode("bücher").as_deref(), Some("bcher-kva"));
        assert_eq!(punycode("münchen").as_deref(), Some("mnchen-3ya"));
        assert_eq!(punycode("例え").as_deref(), Some("r8jz45g"));
        assert_eq!(display_host("Bücher.Example"), "xn--bcher-kva.example");
        // 西里尔字母 а（U+0430）冒充拉丁字母 a。
        assert_eq!(display_host("\u{0430}pple.com"), "xn--pple-43d.com");
        assert_eq!(display_host("github.com"), "github.com");
    }
}
