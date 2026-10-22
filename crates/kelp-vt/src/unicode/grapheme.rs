//! UAX #29 扩展 grapheme cluster 的边界判断，增量版：一次看一对相邻码点。
//!
//! 内核写入时逐个码点调用 `is_break`，判断新码点是接到上一个 cluster 上，还是开始一个新的。
//! 需要跨多个码点的规则（GB9c、GB11、GB12/13）由 `BreakState` 记住上下文。

use super::{Gcb, InCB, Props};

/// 截至上一个码点为止的上下文。每个 cluster 序列从 `Default` 开始。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BreakState {
    /// GB11：已经看到 `ExtPict Extend*`（`Pict`），或者再加一个 ZWJ（`PictZwj`）。
    emoji: Emoji,
    /// GB9c：已经看到 `Linker [Extend Linker]*`。UCD 18.0 起 Linker 前面不再要求有 Consonant
    /// （GraphemeBreakTest 里有 `094D × 0915`、`0061 × 094D × 0924` 这样的用例）。
    linked: bool,
    /// GB12/13：连续区域指示符的个数是奇数。
    ri_odd: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Emoji {
    #[default]
    None,
    Pict,
    PictZwj,
}

/// `prev` 和 `next` 之间是否断开。调用后 `state` 更新为包含 `next` 的上下文。
///
/// 序列的第一个码点没有 `prev`：调用方直接用 `BreakState::default()` 加 `state.push(next)`。
pub fn is_break(state: &mut BreakState, prev: Props, next: Props) -> bool {
    let brk = decide(state, prev, next);
    state.push_after(prev.gcb(), next, brk);
    brk
}

impl BreakState {
    /// 以 `first` 开始一个新序列。
    pub fn start(first: Props) -> Self {
        let mut state = Self::default();
        state.push_after(Gcb::Control, first, true);
        state
    }

    fn push_after(&mut self, prev: Gcb, next: Props, brk: bool) {
        let gcb = next.gcb();
        // 断开时 `next` 开始一个新 cluster，前一个 cluster 的 emoji、GB9c 上下文不再适用（和 uucode
        // 一样）。原先只有 RI 看 `brk`：肤色修饰符在不接的地方断开以后，后面的 ZWJ、Consonant
        // 还会接着前面的状态。GB9c 的 Linker 自己就是 `next`（U+1CF5 这类 GCB 为 Other 的 Linker），
        // 不受影响。
        let (emoji, linked) = if brk {
            (Emoji::None, false)
        } else {
            (self.emoji, self.linked)
        };
        self.emoji = match (emoji, gcb) {
            _ if next.extended_pictographic() => Emoji::Pict,
            (Emoji::Pict, Gcb::Extend) => Emoji::Pict,
            (Emoji::Pict, Gcb::Zwj) => Emoji::PictZwj,
            _ => Emoji::None,
        };
        // 肤色修饰符的 InCB 是 Extend，uucode 把它单独归类、不延续 Linker 序列。这里不用单独判断：
        // 修饰符只在 Emoji_Modifier_Base 或 Prepend 之后才接，UCD 18 里这两类都没有 InCB，`linked`
        // 已经是 false；其他位置修饰符前面断开，上面清掉了。
        self.linked = match next.incb() {
            InCB::Linker => true,
            InCB::Extend => linked,
            InCB::Consonant | InCB::None => false,
        };
        self.ri_odd = gcb == Gcb::RegionalIndicator
            && (brk || prev != Gcb::RegionalIndicator || !self.ri_odd);
    }
}

fn decide(state: &BreakState, prev_props: Props, next: Props) -> bool {
    use Gcb::*;
    let (prev, next_gcb) = (prev_props.gcb(), next.gcb());
    // GB3–GB5（CR、LF、Control 前后断开）不用：Control、CR、LF 按 Other 处理，和 libghostty 用的
    // uucode grapheme_break_no_control 一样（components.zig:2685）。C0、C1 不进打印路径；预编辑的
    // `measure`（terminal/measure.rs）也先用 `is_control` 把 Cc 挑出去，不调 `is_break`。剩下的
    // Control 是 U+00AD、U+200B、U+2028 这类格式字符：xterm 不分 cluster，零宽字符照样接在前一格
    // 上（charproc.c 的 addXtermCombining），libghostty 也接。按 GB4/GB5 断开的话，mode 2027 下
    // 组合字符接不上、被丢掉。
    match (prev, next_gcb) {
        (L, L | V | LV | LVT) => false, // GB6
        (LV | V, V | T) => false,       // GB7
        (LVT | T, T) => false,          // GB8
        // 肤色修饰符的 GCB 是 Extend，但只有紧跟在 Emoji_Modifier_Base 后面才算修饰（UTS #51
        // ED-13），单独出现时按色块显示。和 uucode、libghostty 的 tailoring 一致：其他位置一律断开，
        // 只有 GB9b 的 Prepend 例外。
        (Prepend, _) if next.emoji_modifier() => false, // GB9b
        (_, Extend) if next.emoji_modifier() => !prev_props.emoji_modifier_base(),
        (_, Extend | Zwj) => false, // GB9
        (_, SpacingMark) => false,  // GB9a
        (Prepend, _) => false,      // GB9b
        _ if state.linked && next.incb() == InCB::Consonant => false, // GB9c
        _ if state.emoji == Emoji::PictZwj && next.extended_pictographic() => false, // GB11
        (RegionalIndicator, RegionalIndicator) => !state.ri_odd, // GB12, GB13
        _ => true,                  // GB999
    }
}
