//! 滚动缓冲搜索的接口，设计见 `docs/design/sotty-vt-search.md`。
//!
//! 内核不存搜索状态：宿主先用查询串问 [`TerminalCore::search_space`](crate::TerminalCore::search_space)
//! 拿到可搜的范围，再一块一块地调 [`TerminalCore::find`](crate::TerminalCore::find)，块与块之间放锁。
//! 结果、当前项、有新输出时的增量重搜都归宿主。

/// 网格里的一格：行的稳定编号加列。行号在两次布局变化（[`SearchSpace::layout`] 变了）之间不变，
/// scrollback 修剪掉的行编号不再使用。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GridPos {
    pub row: u64,
    pub col: u16,
}

/// 一处匹配，两端都包含。宽字符算一个字，落在宽字符上的一端包含它的两格。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SearchMatch {
    pub start: GridPos,
    pub end: GridPos,
}

/// 查什么。以后加正则也加在这里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SearchQuery<'a> {
    /// 字面量。sotty-vt 里超过 4096 个码点（Unicode scalar）的什么都不匹配（限住每次调用的工作量）。
    /// 码点数按折过大小写以后算：不区分大小写时 `'İ'` 折成 `i` 加 U+0307，算 2 个。Swift 的
    /// `String.count` 数的是字素簇，不能拿来数；查找栏提示"太长"要用 sotty-core 或 appcore 提供的判断。
    pub text: &'a str,
    /// 区分大小写。不区分时两边都按 `char::to_lowercase` 比较，不做 Unicode 归一化。
    pub case_sensitive: bool,
}

impl<'a> SearchQuery<'a> {
    pub fn new(text: &'a str, case_sensitive: bool) -> Self {
        Self {
            text,
            case_sensitive,
        }
    }
}

/// 当前屏幕可以搜的范围，行号都是稳定编号。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchSpace {
    /// 布局代号。resize、切换主屏和 alt screen、RIS 之后会变，变了以后旧的行号全部作废，
    /// [`TerminalCore::find`](crate::TerminalCore::find) 返回 [`FindOutcome::Stale`]。
    pub layout: u64,
    /// 最老一行。比它小的行已经修剪掉了，起点在那里的匹配作废。
    pub first: u64,
    /// 起点从这一行起的匹配还可能因为新输出而变：活动区，再往前退到"能跨进活动区的匹配"最早的起点
    /// （软换行连着、查询串够得着的那几行）。起点在它前面的匹配，在布局变化以前不会再变。有新输出
    /// 时，宿主丢掉起点不小于上次记下的 `live_from` 的匹配，从那里重搜到 `end`。
    pub live_from: u64,
    /// 最新一行加一。
    pub end: u64,
}

/// [`TerminalCore::find`](crate::TerminalCore::find) 的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindOutcome {
    /// 这一块扫完了。`next` 是 None 时请求的行都扫完了；是 Some 时匹配数或者工作量到了上限，下一块从
    /// 这一行接着扫（不会重复，也不会漏）。
    Done { next: Option<u64> },
    /// 布局代号和当前的不一样，调用方要从 `search_space` 重新开始。
    Stale,
}
