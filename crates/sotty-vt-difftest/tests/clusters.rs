//! grapheme cluster 的随机对照：sotty-vt 对照 libghostty，DEC 2027 开、关各一遍。从容易出错的码点
//! （ZWJ 序列、肤色修饰符、VS15/VS16、国旗、keycap、韩文字母、天城文、Prepend、格式字符……）里随机拼序列，
//! 写进很窄的终端，让 cluster 经常落在行尾、跨行、碰上 DECAWM 关闭。种子固定，失败可以复现。

#![cfg(feature = "ghostty")]

use sotty_vt::unicode;
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;
use sotty_vt_difftest::{Compare, Reference, Wide, diff_with_history, feed_chunked};

const COLS: u16 = 7;
const ROWS: u16 = 5;

const PIECES: &[&str] = &[
    "a",
    " ",
    "1",
    "中",
    "\u{1f44d}", // 👍 Emoji_Modifier_Base
    "\u{1f600}", // 😀
    "\u{2764}",  // ❤ 默认文本呈现，有 emoji 变体
    "\u{2733}",  // ✳
    "\u{231a}",  // ⌚ 默认 emoji 呈现，有文本变体
    "\u{200d}",  // ZWJ
    "\u{200c}",  // ZWNJ
    "\u{fe0f}",  // VS16
    "\u{fe0e}",  // VS15
    "\u{1f3fb}", // 肤色修饰符
    "\u{1f3fd}",
    "\u{1f1fa}", // 区域指示符
    "\u{1f1f8}",
    "\u{20e3}",  // keycap
    "\u{301}",   // 组合重音
    "\u{1100}",  // 韩文初声
    "\u{1161}",  // 中声
    "\u{11a8}",  // 终声
    "\u{ac00}",  // 가 LV
    "\u{ac01}",  // 각 LVT
    "\u{915}",   // क
    "\u{94d}",   // virama
    "\u{937}",   // ष
    "\u{93f}",   // ि SpacingMark
    "\u{600}",   // Prepend
    "\u{e0067}", // tag
    "\u{e007f}", // cancel tag
    "\u{e33}",   // Thai sara am，SpacingMark
    // GCB 为 Control 的格式字符：断字时当 Other（和 libghostty 一样），组合字符接在上面。
    "\u{ad}",    // 软连字符，占 1 格
    "\u{fff9}",  // interlinear annotation anchor，占 1 格
    "\u{13430}", // 埃及象形文字格式控制，占 1 格
    "\u{200b}",  // 零宽空格
    "\u{200e}",  // LRM
    "\u{200f}",  // RLM
    "\u{2028}",  // 行分隔符
    "\u{2029}",  // 段分隔符
    "\u{2060}",  // word joiner
    "\u{feff}",  // BOM
    "\u{e0001}", // language tag
    "\r\n",
    "\x1b[5G",
    "\x1b[7G",
    "\x1b[?7l",
    "\x1b[?7h",
    "\x1b[4h", // 插入模式
    "\x1b[4l",
];

/// xorshift64*：不需要外部依赖，种子固定。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// 2027 关时和 libghostty 的两处已知差异（divergences.toml），随机序列里不生成：
/// - zero-width-at-edge-nowrap：DECAWM 关、写满最后一列之后来零宽字符；
/// - vs-after-modifier-base：VS15/VS16 挂到 Emoji_Modifier_Base（👍 这类）上。
///
/// `probe` 是已经喂过前面各片的 sotty，用它的光标和屏幕判断这一片会不会碰上。
fn hits_known_divergence(probe: &mut Sotty, autowrap: bool, piece: &str) -> bool {
    let Some(c) = piece.chars().next() else {
        return false;
    };
    if c < ' ' || unicode::width(c) != 0 {
        return false;
    }
    let d = probe.dump();
    let (x, pending) = (d.cursor.col as usize, d.cursor.pending_wrap);
    if !autowrap && pending {
        return true;
    }
    if !matches!(c, '\u{fe0e}' | '\u{fe0f}') {
        return false;
    }
    let cells = &d.lines[d.cursor.row as usize].cells;
    let Some(mut col) = (if pending { Some(x) } else { x.checked_sub(1) }) else {
        return false;
    };
    if cells[col].wide == Wide::Spacer {
        let Some(left) = col.checked_sub(1) else {
            return false;
        };
        col = left;
    }
    cells[col]
        .text
        .chars()
        .next()
        .is_some_and(|b| unicode::props(b).emoji_modifier_base())
}

fn check(mode: &str, seed: u64) {
    let skip_known = mode == "\x1b[?2027l";
    let mut rng = Rng(seed);
    let mut failures = Vec::new();
    for case in 0..3000 {
        sotty_vt_difftest::watchdog::case(seed, case);
        let mut s = String::from(mode);
        let mut probe = Sotty::new(COLS, ROWS, 1 << 16);
        probe.feed(mode.as_bytes());
        let mut autowrap = true;
        for _ in 0..1 + rng.below(30) {
            let piece = PIECES[rng.below(PIECES.len())];
            if skip_known {
                if hits_known_divergence(&mut probe, autowrap, piece) {
                    continue;
                }
                probe.feed(piece.as_bytes());
                autowrap = match piece {
                    "\x1b[?7l" => false,
                    "\x1b[?7h" => true,
                    _ => autowrap,
                };
            }
            s.push_str(piece);
        }
        let mut k = Sotty::new(COLS, ROWS, 1 << 16);
        let mut g = Ghostty::new(COLS, ROWS, Scrollback::Lines(100));
        // sotty 轮流整块喂（PTY 读到整块时走批量写入）和按 1–3 字节切块喂（cluster 的码点分在不同的
        // 块里也要接得上）。
        let chunk = match case % 4 {
            0 => s.len(),
            n => n,
        };
        feed_chunked(&mut k, s.as_bytes(), chunk);
        g.feed(s.as_bytes());
        let d = diff_with_history(&mut k, &mut g, Compare::default());
        if !d.is_empty() {
            failures.push(format!("{s:?}\n  {}", d[0]));
            if failures.len() >= 8 {
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{mode:?} 和 libghostty 不一致：\n{}",
        failures.join("\n")
    );
}

#[test]
fn random_clusters_match_libghostty_with_2027() {
    check("\x1b[?2027h", 0x2027);
}

#[test]
fn random_clusters_match_libghostty_without_2027() {
    check("\x1b[?2027l", 0x7202);
}
