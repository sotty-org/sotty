// Ported from Ghostty (https://github.com/ghostty-org/ghostty), file
// `src/terminal/xt_checksum.zig` at commit 765ea37, plus the DECRQCRA and XTCHECKSUM parsing in
// `src/terminal/stream.zig` and `Terminal.rectXtChecksum`.
// Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors. MIT license, see
// LICENSE-GHOSTTY at the crate root.
//
// Sotty: rewritten against Sotty's page storage; the rectangle is kept as active-area rows and
// columns instead of a Selection, and the tests feed escape sequences instead of calling the
// functions directly.

//! DECRQCRA（矩形区域的校验和）和 XTCHECKSUM（选校验和的算法）。算法照 xterm 的 `xtermCheckRect`。
//!
//! 默认不应答：程序可以一格一格地算校验和，把屏幕上的内容（包括别的程序的输出）读回去。见
//! [`super::Terminal::set_checksum_reports`]。

use sotty_core::{CellFlags, UnderlineStyle};

use super::State;
use super::screen::Screen;
use crate::parser::Params;
use crate::storage::{Cell, Style, Wide};

/// XTCHECKSUM（`CSI Ps # y`）的位，即 xterm 的 `CSBITS`。0 是 DEC 的算法；RIS 和 DECSTR 恢复成
/// [`super::Terminal::set_checksum_default`] 设的值，默认 0。
///
/// xterm 的文档有两处和代码不一致，照代码：文档说 8 是"不算没初始化的格子"，代码里没有这一位时跳过、
/// 有这一位时按空格算；man page 列的 32（不把格子的值截成 7 位）`xtermCheckRect` 从来不看。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Flags(u8);

impl Flags {
    /// 导出用（`crate::handoff`）。
    pub(super) fn bits(self) -> u8 {
        self.0
    }

    /// 不取负。
    const POSITIVE: u8 = 1;
    /// 不加 VT100 的视频属性。
    const NO_ATTRIBUTES: u8 = 2;
    /// 不省略空格。DEC 的算法只在矩形的第一格算普通空格。
    const NO_TRIM: u8 = 4;
    /// 没写过的格子按空格算，不跳过。
    const UNDRAWN: u8 = 8;
    /// 用完整的码点，不用 DEC 的 8 位值。宽字符的右半格跳过，和 xterm 一样不算组合字符。
    const FULL: u8 = 16;

    /// 认识的位以外的忽略，和 xterm 一样。
    pub(super) fn from_bits(bits: u16) -> Flags {
        Flags((bits & 0x1f) as u8)
    }

    fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
}

/// `CSI Pi ; Pg ; Pt ; Pl ; Pb ; Pr * y`。坐标从 1 开始，0 表示缺省；页号 Pg 不管（只有一页）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Request {
    id: u16,
    top: u16,
    left: u16,
    bottom: u16,
    right: u16,
}

/// 活动区里的矩形 (top, left, bottom, right)，从 0 开始，两端都包含。
type Rect = (u16, u16, u16, u16);

impl Request {
    /// 夹到屏幕内的矩形；`origin` 是 DECOM 打开时坐标的起点 (行, 列)：滚动区的上边和左边距，和 xterm 的
    /// `limitedParseRow`、`limitedParseCol` 一样。矩形是空的时返回
    /// None。
    fn rect(self, rows: u16, cols: u16, origin: (u16, u16)) -> Option<Rect> {
        let limit = |v: u16, default: u16, margin: u16, max: u16| {
            (if v == 0 { default } else { v })
                .saturating_add(margin)
                .clamp(1, max)
        };
        let top = limit(self.top, 1, origin.0, rows);
        let left = limit(self.left, 1, origin.1, cols);
        let bottom = limit(self.bottom, rows, origin.0, rows);
        let right = limit(self.right, cols, origin.1, cols);
        (top <= bottom && left <= right).then(|| (top - 1, left - 1, bottom - 1, right - 1))
    }
}

/// 一格怎么算。
enum Value {
    /// 不算。
    Skip,
    /// 没写过。
    Undrawn,
    /// 字符的值，还没加属性。
    Char(u16),
}

fn value(cell: Cell, flags: Flags) -> Value {
    // 宽字符的右半格。xterm 在那里放一个 8 位以外的占位值，所以 DEC 的算法按 ESC 算。
    if cell.wide() == Wide::SpacerTail {
        return if flags.has(Flags::FULL) {
            Value::Skip
        } else {
            Value::Char(0x1b)
        };
    }
    let Some(c) = cell.codepoint() else {
        return Value::Undrawn;
    };
    let cp = c as u32;
    if flags.has(Flags::FULL) {
        return Value::Char(cp as u16);
    }
    // xterm 的 `xtermCharSetDec` 对 ASCII 字符集给出的 DEC 8 位值。xterm 用收到的字节、在字符集转换
    // 之前算，所以 DEC 画线字符按发来的字母算；这里只有转换后的码点，它们按 8 位以外的字符算。
    Value::Char(match cp {
        0x7f | 0xff => 0,
        0x20..=0x7e | 0x80..=0x9f | 0xa1..=0xfe => (cp & 0x7f) as u16,
        _ => 0x1b,
    })
}

/// xterm 加到每一格上的 VT100 视频属性。
fn attributes(style: &Style) -> u16 {
    let f = style.flags;
    let mut v = 0;
    if f.contains(CellFlags::HIDDEN) {
        v += 0x08;
    }
    if f.underline() != UnderlineStyle::None {
        v += 0x10;
    }
    if f.contains(CellFlags::INVERSE) {
        v += 0x20;
    }
    if f.contains(CellFlags::BLINK) {
        v += 0x40;
    }
    if f.contains(CellFlags::BOLD) {
        v += 0x80;
    }
    v
}

/// xterm 不加到和里、但能让空格不被省略的属性。
fn extended(style: &Style) -> bool {
    style
        .flags
        .intersects(CellFlags::DIM | CellFlags::ITALIC | CellFlags::STRIKE)
        || style.flags.underline() == UnderlineStyle::Double
}

/// 矩形的校验和，只报 16 位，一路按 2^16 回绕。
fn compute(screen: &Screen, rect: Option<Rect>, flags: Flags) -> u16 {
    // 空矩形照样应答，和是 0。
    let Some((top, left, bottom, right)) = rect else {
        return 0;
    };
    let no_trim = flags.has(Flags::NO_TRIM);
    let page = screen.pages.tail();
    let mut sum: u16 = 0;
    // DEC 的算法只在整个矩形算到的第一格保留普通空格。
    let mut first = true;
    for y in top..=bottom {
        let row = &page.rows[screen.row_index(y)];
        let cells = page.cells(row);
        let span = cells.iter().enumerate().take(right as usize + 1);
        for (x, &cell) in span.skip(left as usize) {
            let mut ch = match value(cell, flags) {
                Value::Skip => continue,
                Value::Undrawn if no_trim || flags.has(Flags::UNDRAWN) => b' ' as u16,
                Value::Undrawn => continue,
                Value::Char(v) => v,
            };
            let style = page.styles.get(cell.style());
            if !flags.has(Flags::NO_ATTRIBUTES) {
                ch = ch.wrapping_add(attributes(&style));
                // 受保护（DECSCA、SPA）的格子加 0x04。
                if cell.is_protected() {
                    ch = ch.wrapping_add(0x04);
                }
            }
            if no_trim {
                sum = sum.wrapping_add(ch);
                // xterm 只在 DEC 的算法、不省略空格时加组合字符。
                if !flags.has(Flags::FULL)
                    && let Some(extra) = page.grapheme_extra(row, x)
                {
                    for c in extra.chars() {
                        sum = sum.wrapping_add(c as u32 as u16);
                    }
                }
            } else if first || ch != b' ' as u16 || extended(&style) {
                sum = sum.wrapping_add(ch);
            }
            first = no_trim;
        }
        if !no_trim {
            first = false;
        }
    }
    if flags.has(Flags::POSITIVE) {
        sum
    } else {
        sum.wrapping_neg()
    }
}

impl State {
    /// DECRQCRA：应答 `DCS Pi ! ~ XXXX ST`。没打开时不应答；参数超过 6 个整条忽略。
    pub(super) fn report_checksum(&mut self, params: &Params) {
        if !self.checksum_reports || params.len() > 6 {
            return;
        }
        let p = |i| super::dispatch::param0(params, i);
        let req = Request {
            id: p(0),
            top: p(2),
            left: p(3),
            bottom: p(4),
            right: p(5),
        };
        let origin = if self.modes.get(crate::modes::Mode::Origin) {
            (self.top, self.left)
        } else {
            (0, 0)
        };
        let rect = req.rect(self.rows, self.cols, origin);
        let sum = compute(self.screen(), rect, self.checksum);
        let reply = format!("\x1bP{}!~{sum:04X}\x1b\\", req.id);
        self.reply(reply.as_bytes());
    }

    /// XTCHECKSUM：没打开 DECRQCRA 应答时忽略；参数超过 1 个整条忽略。
    pub(super) fn select_checksum(&mut self, params: &Params) {
        if self.checksum_reports && params.len() <= 1 {
            self.checksum = Flags::from_bits(super::dispatch::param0(params, 0));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use sotty_core::TerminalCore;

    use super::super::Terminal;
    use super::*;

    fn term() -> Terminal {
        let mut config = super::super::tests::config();
        config.size.cols = 10;
        config.size.rows = 5;
        let mut t = Terminal::new(config);
        t.set_checksum_reports(true);
        t
    }

    /// 写入 `input`，返回所有应答。
    fn feed(t: &mut Terminal, input: &str) -> String {
        t.advance(input.as_bytes(), Instant::now());
        let mut out = Vec::new();
        t.take_replies(&mut out);
        String::from_utf8(out).unwrap()
    }

    /// 用 XTCHECKSUM `bits` 算 `rect`（DECRQCRA 的 Pt;Pl;Pb;Pr）的校验和。
    fn sum(t: &mut Terminal, bits: u16, rect: &str) -> u16 {
        let reply = feed(t, &format!("\x1b[{bits}#y\x1b[7;1;{rect}*y"));
        let hex = reply
            .strip_prefix("\x1bP7!~")
            .and_then(|s| s.strip_suffix("\x1b\\"))
            .unwrap_or_else(|| panic!("reply {reply:?}"));
        u16::from_str_radix(hex, 16).unwrap()
    }

    /// 各字符的值之和。
    fn chars(s: &str) -> u16 {
        s.bytes().map(u16::from).sum()
    }

    const POSITIVE: u16 = 1;
    const NO_ATTRIBUTES: u16 = 2;
    const NO_TRIM: u16 = 4;
    const UNDRAWN: u16 = 8;
    const FULL: u16 = 16;

    #[test]
    fn reply_format() {
        let mut t = term();
        assert_eq!(feed(&mut t, "\x1b[65535*y"), "\x1bP65535!~0000\x1b\\");
        feed(&mut t, "\x1b[1#y");
        // 'a' 是 0x61。
        assert_eq!(feed(&mut t, "a\x1b[1;1*y"), "\x1bP1!~0061\x1b\\");
        assert_eq!(feed(&mut t, "\x1b[0#y\x1b[*y"), "\x1bP0!~FF9F\x1b\\");
    }

    #[test]
    fn disabled_by_default() {
        let mut t = term();
        t.set_checksum_reports(false);
        assert_eq!(feed(&mut t, "a\x1b[1*y"), "");
        // 关着时 XTCHECKSUM 也不生效。
        feed(&mut t, "\x1b[1#y");
        t.set_checksum_reports(true);
        assert_eq!(feed(&mut t, "\x1b[1*y"), "\x1bP1!~FF9F\x1b\\");
    }

    #[test]
    fn too_many_params_are_ignored() {
        let mut t = term();
        assert_eq!(feed(&mut t, "\x1b[1;1;1;1;1;1;1*y"), "");
        feed(&mut t, "\x1b[1;1#y");
        assert_eq!(feed(&mut t, "a\x1b[1*y"), "\x1bP1!~FF9F\x1b\\");
    }

    #[test]
    fn trim_keeps_only_the_first_cell_of_the_rect() {
        // 第一行一格都没写过，第一格的"算空格"也不带到第二行：第二行开头的空格照样省略。
        let mut t = term();
        feed(&mut t, "\x1b[2;1H a");
        assert_eq!(sum(&mut t, POSITIVE, "1;1;2;10"), chars("a"));
    }

    #[test]
    fn resets_restore_the_dec_checksum() {
        let mut t = term();
        for reset in ["\x1bc", "\x1b[!p"] {
            feed(&mut t, &format!("\x1b[1#y{reset}"));
            assert_eq!(
                feed(&mut t, "\x1b[2J\x1b[Ha\x1b[1;1*y"),
                "\x1bP1!~FF9F\x1b\\",
                "{reset:?}"
            );
        }
        // RIS 不关应答。
        assert!(t.st.checksum_reports);
    }

    #[test]
    fn resets_restore_the_configured_checksum() {
        let mut t = term();
        t.set_checksum_default(POSITIVE);
        assert_eq!(feed(&mut t, "a\x1b[1;1*y"), "\x1bP1!~0061\x1b\\");
        for reset in ["\x1bc", "\x1b[!p"] {
            feed(&mut t, &format!("\x1b[0#y{reset}"));
            assert_eq!(
                feed(&mut t, "\x1b[2J\x1b[Ha\x1b[1;1*y"),
                "\x1bP1!~0061\x1b\\",
                "{reset:?}"
            );
        }
    }

    #[test]
    fn rect_defaults_and_clamping() {
        let r = Request::default();
        assert_eq!(r.rect(5, 10, (0, 0)), Some((0, 0, 4, 9)));
        let r = Request {
            top: 2,
            left: 3,
            bottom: 99,
            right: 99,
            ..r
        };
        assert_eq!(r.rect(5, 10, (0, 0)), Some((1, 2, 4, 9)));
        let empty = |top, left, bottom, right| Request {
            top,
            left,
            bottom,
            right,
            id: 0,
        };
        assert_eq!(empty(3, 0, 2, 0).rect(5, 10, (0, 0)), None);
        assert_eq!(empty(0, 3, 0, 2).rect(5, 10, (0, 0)), None);
    }

    #[test]
    fn rect_origin_mode() {
        let r = Request::default();
        assert_eq!(r.rect(5, 10, (1, 2)), Some((1, 2, 4, 9)));
        let r = Request {
            top: 1,
            left: 1,
            bottom: 1,
            right: 1,
            id: 0,
        };
        assert_eq!(r.rect(5, 10, (1, 2)), Some((1, 2, 1, 2)));
    }

    #[test]
    fn origin_mode_offsets_by_the_scroll_region() {
        let mut t = term();
        feed(&mut t, "\x1b[2;1Hb\x1b[2;4r\x1b[?6h");
        assert_eq!(sum(&mut t, POSITIVE, "1;1;1;1"), b'b' as u16);
        feed(&mut t, "\x1b[?6l");
        assert_eq!(sum(&mut t, POSITIVE, "1;1;1;1"), 0);
    }

    #[test]
    fn origin_mode_offsets_by_the_left_margin() {
        let mut t = term();
        feed(&mut t, "\x1b[2;3Hb\x1b[2;4r\x1b[?69h\x1b[3;5s\x1b[?6h");
        assert_eq!(sum(&mut t, POSITIVE, "1;1;1;1"), b'b' as u16);
        // 矩形夹在屏幕里，不夹在边距里。
        assert_eq!(sum(&mut t, POSITIVE, "1;0;1;9"), b'b' as u16);
        feed(&mut t, "\x1b[?6l");
        assert_eq!(sum(&mut t, POSITIVE, "1;1;1;1"), 0);
    }

    #[test]
    fn dec_trims_blanks_and_skips_undrawn_cells() {
        let mut t = term();
        feed(&mut t, "a b");
        // 只算第一行整行：空格省略，没写过的格子跳过。
        let ab = chars("ab");
        assert_eq!(sum(&mut t, 0, "1;0;1;0"), ab.wrapping_neg());
        assert_eq!(sum(&mut t, POSITIVE, "1;0;1;0"), ab);
        // 不省略空格时算上空格，没写过的格子按空格算。
        assert_eq!(
            sum(&mut t, POSITIVE | NO_TRIM, "1;0;1;0"),
            ab + b' ' as u16 * 8
        );
        // 没写过的格子按空格算，再被省略。
        assert_eq!(sum(&mut t, POSITIVE | UNDRAWN, "1;0;1;0"), ab);
    }

    #[test]
    fn dec_counts_a_leading_space() {
        let mut t = term();
        feed(&mut t, " a\r\n b");
        // 整个矩形的第一格是空格也算，之后各行的第一格不算。
        assert_eq!(sum(&mut t, POSITIVE, "0;0;0;0"), chars(" ab"));
    }

    #[test]
    fn empty_rectangle() {
        let mut t = term();
        feed(&mut t, "abc");
        assert_eq!(sum(&mut t, 0, "0;3;0;2"), 0);
    }

    #[test]
    fn rectangle_bounds() {
        let mut t = term();
        feed(&mut t, "abc\r\ndef\r\nghi");
        assert_eq!(sum(&mut t, POSITIVE, "2;2;3;3"), chars("efhi"));
    }

    #[test]
    fn attributes_are_added() {
        let mut t = term();
        feed(&mut t, "\x1b[1;4ma\x1b[0;7;5m \x1b[0;8mb");
        assert_eq!(
            sum(&mut t, POSITIVE, "1;0;1;0"),
            b'a' as u16 + 0x80 + 0x10 + b' ' as u16 + 0x20 + 0x40 + b'b' as u16 + 0x08
        );
        assert_eq!(
            sum(&mut t, POSITIVE | NO_ATTRIBUTES, "1;0;1;0"),
            chars("ab")
        );
    }

    #[test]
    fn extended_attributes_keep_a_space() {
        let mut t = term();
        feed(&mut t, "a\x1b[3m \x1b[0;21m ");
        assert_eq!(
            sum(&mut t, POSITIVE, "1;0;1;0"),
            b'a' as u16 + b' ' as u16 + b' ' as u16 + 0x10
        );
    }

    #[test]
    fn dec_8bit_values() {
        let mut t = term();
        // é 是 0xE9，截成 7 位；欧元符号在 8 位以外。
        feed(&mut t, "é€");
        assert_eq!(sum(&mut t, POSITIVE, "1;0;1;0"), 0x69 + 0x1b);
        assert_eq!(sum(&mut t, POSITIVE | FULL, "1;0;1;0"), 0xe9 + 0x20ac);
    }

    #[test]
    fn wide_characters() {
        let mut t = term();
        feed(&mut t, "橋");
        assert_eq!(sum(&mut t, POSITIVE, "1;0;1;0"), 0x1b + 0x1b);
        assert_eq!(sum(&mut t, POSITIVE | FULL, "1;0;1;0"), 0x6a4b);
    }

    #[test]
    fn combining_marks() {
        let mut t = term();
        feed(&mut t, "e\u{301}");
        assert_eq!(sum(&mut t, POSITIVE, "1;0;1;1"), b'e' as u16);
        assert_eq!(
            sum(&mut t, POSITIVE | NO_TRIM, "1;0;1;1"),
            b'e' as u16 + 0x301
        );
        assert_eq!(
            sum(&mut t, POSITIVE | NO_TRIM | FULL, "1;0;1;1"),
            b'e' as u16
        );
    }

    #[test]
    fn sum_wraps_at_16_bits() {
        let mut t = term();
        // 每格 U+FFFF（截成 u16 还是 0xFFFF），50 格的和回绕。
        feed(&mut t, &"\u{ffff}".repeat(50));
        assert_eq!(
            sum(&mut t, POSITIVE | FULL, "0;0;0;0"),
            (0xffffu32 * 50 % 0x10000) as u16
        );
    }

    #[test]
    fn protected_cells_add_4() {
        let mut t = term();
        feed(&mut t, "a\x1b[1\"qb\x1b[0\"q\x1bVc\x1bW");
        assert_eq!(sum(&mut t, POSITIVE, "1;1;1;3"), chars("abc") + 8);
        assert_eq!(
            sum(&mut t, POSITIVE | NO_ATTRIBUTES, "1;1;1;3"),
            chars("abc")
        );
    }
}
