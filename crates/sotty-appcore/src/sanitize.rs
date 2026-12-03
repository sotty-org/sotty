//! 显示来自终端程序的文字（标题、链接地址）之前的清理：去掉看不见、却能改变显示效果的字符，
//! 限制组合字符的叠加，防止伪装和撑爆界面。
//!
//! 字符范围按 Unicode 的 Default_Ignorable_Code_Point 和 Cf（格式字符）类整理，没有引入
//! Unicode 数据库依赖；范围来自 Unicode 15 的 DerivedCoreProperties.txt 和 UnicodeData.txt。

/// 看不见的字符：控制字符、Default_Ignorable_Code_Point、Cf 类格式字符、行和段分隔符。
/// 改变方向和断行的那些（bidi 控制字符、行和段分隔符）和 `sotty import` 的报告共用
/// [`sotty_import::is_bidi_control`]，下面的表里不再重复。
pub fn is_invisible(c: char) -> bool {
    if c.is_control() || sotty_import::is_bidi_control(c) {
        return true;
    }
    let u = c as u32;
    matches!(
        u,
        0x00AD          // soft hyphen
        | 0x034F        // combining grapheme joiner
        | 0x115F..=0x1160 // hangul choseong/jungseong fillers
        | 0x17B4..=0x17B5
        | 0x180B..=0x180F // mongolian variation selectors, vowel separator
        | 0x200B..=0x200D // zero width space/non-joiner/joiner
        | 0x2060..=0x2065 // word joiner, invisible operators
        | 0x206A..=0x206F // deprecated formats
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

/// 组合字符（Unicode General_Category = Mark：Mn、Mc、Me），不止拉丁文的附加符号块，
/// 希伯来文、泰文、阿拉伯文的标记也算。叠几十个就能让一行字往上下撑出去（"Zalgo"）。
fn is_combining(c: char) -> bool {
    unicode_normalization::char::is_combining_mark(c)
}

/// 每个基字符后面最多保留的组合字符数。缅甸文、藏文的正常音节会连着用到三四个，
/// 再少就会截坏正常文字。
const MAX_COMBINING: usize = 4;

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

/// agent 状态附带的提示（比如 Claude OSC 7501 的 msg "approve Bash: …"）最多显示这么多字符。
pub const MAX_DETAIL_CHARS: usize = 120;

/// 终端通知（OSC 9、777、99）的标题最多显示这么多字符（`docs/design/term-notify.md` §4.4）。
pub const MAX_NOTICE_TITLE_CHARS: usize = 120;
/// 终端通知的正文最多显示这么多字符。
pub const MAX_NOTICE_BODY_CHARS: usize = 512;

/// 清理 agent 状态的 detail：见 [`one_line`]，最多 [`MAX_DETAIL_CHARS`] 个字符。
pub fn detail_for_display(detail: &str) -> Option<String> {
    one_line(detail, MAX_DETAIL_CHARS)
}

/// 终端通知的标题：按 [`clean`] 去掉看不见的字符、截到 [`MAX_NOTICE_TITLE_CHARS`]，去掉两端的空白。
/// 清理完是空的就当没有。
pub fn notice_title(title: &str) -> Option<String> {
    let shown = clean(title, MAX_NOTICE_TITLE_CHARS);
    let shown = shown.trim();
    (!shown.is_empty()).then(|| shown.to_owned())
}

/// 终端通知的正文：见 [`one_line`]，最多 [`MAX_NOTICE_BODY_CHARS`] 个字符。空的是空字符串。
pub fn notice_body(body: &str) -> String {
    one_line(body, MAX_NOTICE_BODY_CHARS).unwrap_or_default()
}

/// 换行、制表符等空白压成一个空格（直接删掉会把两行字粘在一起），再按 [`clean`] 去掉控制字符和
/// bidi 字符、截到 `max_chars`。清理完是空的就当没有。
fn one_line(text: &str, max_chars: usize) -> Option<String> {
    let spaced = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let shown = clean(&spaced, max_chars);
    // 去掉看不见的字符后，原来隔着它们的空格可能挨在一起或留在两端。
    let shown = shown
        .split(' ')
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!shown.is_empty()).then_some(shown)
}

/// 把 host 换成给人看的形式：非 ASCII 的标签转成 punycode（`xn--…`），这样同形字仿冒
/// （比如西里尔字母的 а 冒充拉丁字母 a）一眼就能看出来。
pub fn display_host(host: &str) -> String {
    // 先按 DNS 的限制截断（整个 host 253 字节、每个标签 63 个字符），再编码：punycode 是
    // O(n²) 的，百万字符的恶意链接直接编码会让主线程卡好几秒。
    let mut end = host.len().min(MAX_HOST_BYTES);
    while !host.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = end < host.len();
    let shown = host[..end]
        .split('.')
        .map(|label| {
            let label: String = label.chars().take(MAX_LABEL_CHARS).collect();
            display_label(&label)
        })
        .collect::<Vec<_>>()
        .join(".");
    if truncated {
        format!("{shown}…")
    } else {
        shown
    }
}

const MAX_HOST_BYTES: usize = 253;
const MAX_LABEL_CHARS: usize = 63;

fn display_label(label: &str) -> String {
    if label.is_ascii() {
        return label.to_ascii_lowercase();
    }
    punycode(&label.to_lowercase())
        .map_or_else(|| clean(label, MAX_LABEL_CHARS), |p| format!("xn--{p}"))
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

/// 写日志或 Debug 时代替链接全文：链接里可能带 token、用户名或者私密的路径，只留 scheme 和
/// 长度。认不出 scheme 时 scheme 留空。
pub fn uri_for_log(uri: &str) -> String {
    let scheme = uri
        .split_once(':')
        .map(|(scheme, _)| scheme)
        .filter(|s| {
            s.starts_with(|c: char| c.is_ascii_alphabetic())
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        })
        .unwrap_or("");
    format!("{scheme}: <{} bytes>", uri.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_in_logs_keep_only_the_scheme_and_length() {
        assert_eq!(
            uri_for_log("https://user:secret@example.com/x"),
            "https: <33 bytes>"
        );
        assert_eq!(uri_for_log("/Users/me/private.txt"), ": <21 bytes>");
        assert_eq!(uri_for_log("\u{1b}]8;;x:y"), ": <8 bytes>");
    }

    #[test]
    fn invisible_characters_are_removed() {
        let tricky =
            "a\u{200B}b\u{2060}c\u{FEFF}d\u{00AD}e\u{034F}f\u{180E}g\u{E0041}h\u{FE0F}i\u{3164}j";
        assert_eq!(clean(tricky, 100), "abcdefghij");
        assert_eq!(clean("x\u{202E}y\u{2066}z\u{2028}\u{7}", 100), "xyz");
        // 和 sotty import 共用的 bidi 集合（LRM、RLM、ALM、段分隔符等）都去掉
        assert_eq!(
            clean("a\u{200E}b\u{200F}c\u{061C}d\u{2029}e\u{2069}f", 100),
            "abcdef"
        );
    }

    #[test]
    fn combining_marks_are_capped_per_base_character() {
        let zalgo = format!("a{}b", "\u{0301}".repeat(50));
        assert_eq!(
            clean(&zalgo, 100),
            format!("a{}b", "\u{0301}".repeat(MAX_COMBINING))
        );
        // 附加符号块以外的标记也受限：希伯来文点符号、泰文元音符号。
        let hebrew = format!("\u{05D0}{}", "\u{05B8}".repeat(30));
        assert_eq!(clean(&hebrew, 100).chars().count(), 1 + MAX_COMBINING);
        let thai = format!("\u{0E01}{}", "\u{0E34}".repeat(30));
        assert_eq!(clean(&thai, 100).chars().count(), 1 + MAX_COMBINING);
        // 缅甸文的正常音节不被截坏：မြန်မာ。
        assert_eq!(clean("မြန်မာ", 100), "မြန်မာ");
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
    fn agent_details_are_one_clean_line() {
        assert_eq!(
            detail_for_display("approve Bash: python3 x.py").as_deref(),
            Some("approve Bash: python3 x.py")
        );
        // 换行和制表符变成一个空格，不把两行字粘在一起。
        assert_eq!(
            detail_for_display("  line one\r\n\tline two  ").as_deref(),
            Some("line one line two")
        );
        // bidi 覆盖、零宽字符、转义序列的 ESC 都去掉；它们两边的空格不叠在一起。
        assert_eq!(
            detail_for_display("rm \u{202E}fdp.exe\u{202C} \u{200B} \u{1b}[31mok").as_deref(),
            Some("rm fdp.exe [31mok")
        );
        // 只有空白或看不见的字符：没有 detail。
        assert_eq!(detail_for_display(" \n\u{200B}\u{2066} "), None);
        assert_eq!(detail_for_display(""), None);
        // 截断按字符数，末尾加省略号。
        let long = "中".repeat(MAX_DETAIL_CHARS + 10);
        let shown = detail_for_display(&long).unwrap();
        assert_eq!(shown.chars().count(), MAX_DETAIL_CHARS + 1);
        assert!(shown.ends_with('…'));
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

    #[test]
    fn huge_hosts_are_cut_to_dns_limits_before_encoding() {
        let huge = "ü".repeat(1_000_000);
        let started = std::time::Instant::now();
        let shown = display_host(&huge);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(100),
            "{:?}",
            started.elapsed()
        );
        assert!(shown.starts_with("xn--") && shown.ends_with('…'), "{shown}");
        assert!(shown.len() < 400, "{}", shown.len());
    }
}
