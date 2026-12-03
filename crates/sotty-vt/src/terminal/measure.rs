//! 预编辑的切簇和宽度（`TerminalCore::measure_text`）。和写进网格时用同一套规则：码点宽度是
//! `ops::char_width`，mode 2027 下接上 cluster 时宽度怎么变是 `join_width`（`extend_cluster` 也用它）。

use sotty_core::TextCluster;

use super::ops::char_width;
use crate::unicode::{self, BreakState, Props};

/// mode 2027：码点接上一个 cluster 以后，cluster 的宽度怎么变（libghostty 的 graphemeWidthEffect）。
pub(super) enum Join {
    /// VS15/VS16 跟在没有 emoji 变体序列的码点后面：丢掉，断字上下文也不变。
    Ignore,
    /// VS16，或者接上的码点在 cluster 里也占宽度：变成 2 格。
    Wide,
    /// VS15：变成 1 格。
    Narrow,
    Keep,
}

/// cluster 的最后一个码点是 `last`，接上 `c`（属性 `pc`）。
pub(super) fn join_width(c: char, last: Props, pc: Props) -> Join {
    match c {
        '\u{fe0e}' | '\u{fe0f}' if !last.has_emoji_variation() => Join::Ignore,
        '\u{fe0f}' => Join::Wide,
        '\u{fe0e}' => Join::Narrow,
        _ if !pc.zero_in_grapheme() => Join::Wide,
        _ => Join::Keep,
    }
}

/// 见 `TerminalCore::measure_text`。`clusters`：mode 2027 开着。
pub(super) fn measure(text: &str, clusters: bool, out: &mut Vec<TextCluster>) {
    out.clear();
    // 最后一个簇的断字上下文和最后一个码点（2027 开时用）。开头宽 0 的簇没有。
    let mut tail: Option<(BreakState, Props)> = None;
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        // 控制字符不写进网格。
        if c.is_control() {
            extend_last(out, end);
            continue;
        }
        let pc = unicode::props(c);
        // Latin-1 不接在前一个 cluster 上（写网格的快路径也这样）。`tail` 有值时最后一个簇就是它
        // 描述的那个。
        if clusters
            && c as u32 > 0xff
            && let Some((state, last)) = &mut tail
            && let Some(cluster) = out.last_mut()
        {
            let mut next = *state;
            if !unicode::is_break(&mut next, *last, pc) {
                cluster.end = end;
                match join_width(c, *last, pc) {
                    Join::Ignore => continue,
                    Join::Wide => cluster.width = 2,
                    Join::Narrow => cluster.width = 1,
                    Join::Keep => {}
                }
                (*state, *last) = (next, pc);
                continue;
            }
        }
        let width = char_width(c);
        // 接不上的零宽码点：2027 开时网格丢掉它，关时挂到前一格上，都不占格子。
        if width == 0 {
            extend_last(out, end);
            continue;
        }
        out.push(TextCluster {
            end,
            width: width as u8,
        });
        tail = Some((BreakState::start(pc), pc));
    }
}

/// 不占格子的码点并进最后一个簇；还没有簇时自成一个宽 0 的簇。
fn extend_last(out: &mut Vec<TextCluster>, end: usize) {
    match out.last_mut() {
        Some(c) => c.end = end,
        None => out.push(TextCluster { end, width: 0 }),
    }
}
