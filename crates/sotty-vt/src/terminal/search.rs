//! 滚动缓冲搜索，设计见 `docs/design/sotty-vt-search.md`。
//!
//! 一行一行地把格子变成字符流，用 KMP 找字面量：
//! - 一格是一个簇（首码点加 grapheme 表里的其余码点），宽字符算一格，spacer 不出字符；
//! - 没有文字的格子出一个空格；硬换行（没有 `WRAPPED` 的行）行尾的空白不出；
//! - 软换行的行接着下一行，硬换行处断开；
//! - 匹配只在簇的边界开始和结束，可以重叠（和 Ghostty 一样）。不重叠的话，一处匹配算不算要看它前面
//!   整条逻辑行上的匹配怎么排，分块扫就得从逻辑行的开头扫起。
//!
//! 一个匹配的文字只取决于它跨过的那几行（格子和 `WRAPPED`），所以按起点所在的行分块扫，每块往后
//! 多读几行就能把起点在块里的匹配读完（`span_rows`）。

use std::ops::{ControlFlow, Range};

use sotty_core::{FindOutcome, GridPos, SearchMatch, SearchQuery, SearchSpace};

use super::State;
use crate::storage::{ContentTag, Page, Row, RowFlags, Wide};

/// 一次 `find` 的工作量预算，单位是"扫一个普通格子"。到了预算，扫完当前这一行就返回 `next`，
/// 保证每次持锁的时间有上限，调用方不用自己按内容估块的大小。权重按 `examples/search_bench.rs`
/// 的实测定：ASCII 格子约 1.4 ns，非 ASCII 的码点多出约 9 ns（大小写折叠查表），多码点的簇再多出
/// 约 40 ns（grapheme 旁表的哈希查找，表项多了以后每次都是 cache miss）。
const FIND_BUDGET: usize = 1_000_000;
const NON_ASCII_COST: usize = 6;
const GRAPHEME_COST: usize = 30;

/// 查询串最多这么多个码点（Unicode scalar，折过大小写以后数，`'İ'` 折成 2 个），更长的什么都不匹配。往后多读的行数和
/// KMP 表都正比于它，限住它才能限住每次调用的工作量。
const MAX_QUERY_CHARS: usize = 4096;

/// 查询串按大小写开关折好、带 KMP 失配表。
struct Needle {
    chars: Vec<char>,
    fail: Vec<usize>,
    fold: bool,
}

#[inline]
fn fold(c: char, fold: bool, mut f: impl FnMut(char)) {
    if !fold {
        f(c);
    } else if c.is_ascii() {
        f(c.to_ascii_lowercase());
    } else {
        c.to_lowercase().for_each(f);
    }
}

impl Needle {
    /// 空的、或者折过大小写以后超过 `MAX_QUERY_CHARS` 个码点的查询串返回 None。粘贴进来几 MB 的
    /// 文字也只看长度、最多折 `MAX_QUERY_CHARS` 个码点，每次持锁的工作量不跟着它涨。
    fn new(q: &SearchQuery<'_>) -> Option<Needle> {
        // 一个码点最多 4 个字节，字节数超过这么多，码点数一定超过上限；折大小写只会变多。
        if q.text.is_empty() || q.text.len() > 4 * MAX_QUERY_CHARS {
            return None;
        }
        let fold_case = !q.case_sensitive;
        let mut chars = Vec::new();
        for c in q.text.chars() {
            fold(c, fold_case, |c| chars.push(c));
            if chars.len() > MAX_QUERY_CHARS {
                return None;
            }
        }
        let mut fail = vec![0; chars.len()];
        let mut k = 0;
        for i in 1..chars.len() {
            while k > 0 && chars[i] != chars[k] {
                k = fail[k - 1];
            }
            if chars[i] == chars[k] {
                k += 1;
            }
            fail[i] = k;
        }
        Some(Needle {
            chars,
            fail,
            fold: fold_case,
        })
    }
}

/// 起点在某一行的匹配最多往后跨几行。软换行的行每格都出字符（行尾的 spacer head 和宽字符的右半格
/// 除外），所以至少出 `cols / 2` 个字符；夹在中间的行都是整行，`m` 个字符最多跨过 `m / (cols / 2)`
/// 个整行，再加上终点那一行。
fn span_rows(needle_len: usize, cols: u16) -> u64 {
    (needle_len / (cols as usize / 2).max(1)) as u64 + 1
}

/// 已经出过的一个字符所在的簇。
#[derive(Clone, Copy, Default)]
struct Slot {
    start: GridPos,
    /// 簇的第一个字符（匹配只能从这里开始）。
    first: bool,
}

/// 一段（硬换行之间）字符流上的 KMP。
struct Scan<'a> {
    needle: &'a Needle,
    /// 已经匹配上的字符数。
    state: usize,
    /// 最近 `m` 个字符的簇，按出字符的序号对 `m` 取余放。
    ring: Vec<Slot>,
    count: usize,
    /// 已经整个匹配上、要看下一个字符是不是簇的开头才能定的匹配。
    pending: Option<SearchMatch>,
    /// 起点在这个范围里的匹配才报告。
    report: Range<u64>,
    out: &'a mut Vec<SearchMatch>,
    found: usize,
    /// 已经花掉的工作量，见 `FIND_BUDGET`。
    work: usize,
}

impl Scan<'_> {
    #[inline]
    fn push(&mut self, c: char, slot: Slot, end: GridPos) {
        if let Some(m) = self.pending.take()
            && slot.first
        {
            self.accept(m);
        }
        let n = &self.needle.chars;
        while self.state > 0 && n[self.state] != c {
            self.state = self.needle.fail[self.state - 1];
        }
        if n[self.state] == c {
            self.state += 1;
        }
        let m = n.len();
        self.ring[self.count % m] = slot;
        self.count += 1;
        if self.state == m {
            let start = self.ring[self.count % m];
            if start.first {
                self.pending = Some(SearchMatch {
                    start: start.start,
                    end,
                });
            }
            self.state = self.needle.fail[m - 1];
        }
    }

    fn accept(&mut self, m: SearchMatch) {
        if self.report.contains(&m.start.row) {
            self.out.push(m);
            self.found += 1;
        }
    }

    /// 一段结束：最后一个字符之后算簇的边界。
    fn end_segment(&mut self) {
        if let Some(m) = self.pending.take() {
            self.accept(m);
        }
        self.state = 0;
        self.count = 0;
    }

    /// 第 `stable` 行的格子出字符。
    fn row(&mut self, page: &Page, row: &Row, stable: u64) {
        let cells = page.cells(row);
        let wrapped = row.flags.contains(RowFlags::WRAPPED);
        // 硬换行的行尾空白不出。
        let len = if wrapped {
            cells.len()
        } else {
            cells
                .iter()
                .rposition(|c| !matches!(c.codepoint(), None | Some(' ')))
                .map_or(0, |i| i + 1)
        };
        let fold_case = self.needle.fold;
        let last = cells.len() - 1;
        // 行尾空白不出字符，但找行尾时也扫过了。
        self.work += cells.len();
        for (x, &cell) in cells[..len].iter().enumerate() {
            let wide = cell.wide();
            if matches!(wide, Wide::SpacerTail | Wide::SpacerHead) {
                continue;
            }
            let start = GridPos {
                row: stable,
                col: x as u16,
            };
            let end = GridPos {
                row: stable,
                col: if wide == Wide::Wide {
                    (x + 1).min(last) as u16
                } else {
                    x as u16
                },
            };
            let mut first = true;
            let mut emit = |c: char| {
                fold(c, fold_case, |c| {
                    self.push(c, Slot { start, first }, end);
                    first = false;
                });
            };
            let mut cost = 0;
            match cell.codepoint() {
                None => emit(' '),
                Some(c) => {
                    emit(c);
                    if !c.is_ascii() {
                        cost += NON_ASCII_COST;
                    }
                    if cell.tag() == ContentTag::Grapheme
                        && let Some(extra) = page.grapheme_extra(row, x)
                    {
                        extra.chars().for_each(&mut emit);
                        cost += GRAPHEME_COST;
                    }
                }
            }
            self.work += cost;
        }
        if !wrapped {
            self.end_segment();
        }
    }
}

impl State {
    /// 见 [`sotty_core::TerminalCore::search_space`]。
    pub(crate) fn search_space(&self, q: &SearchQuery<'_>) -> SearchSpace {
        let pages = &self.screen().pages;
        let first = pages.first_stable();
        let top = pages.history();
        // 活动区会变，起点再往前、能跨进活动区的匹配也会变：往回退到软换行连着、查询串够得着的地方。
        // 历史行里只有最后一行会被新输出改到：它软换行到活动区时，行尾的 spacer head 会被清掉
        // （`clear_spacer_head_above`、`split_wrapped_wide`）。碰到那一格的匹配要么伸进了活动区，要么
        // 整行都在匹配里、起点比伸进活动区的还晚，所以这里不用再多退一行。
        let span = Needle::new(q).map_or(0, |n| span_rows(n.chars.len(), self.cols) as usize);
        let back = pages
            .rows_meta_back_from(top)
            .skip(1)
            .take(span)
            .take_while(|r| r.flags.contains(RowFlags::WRAPPED))
            .count();
        SearchSpace {
            layout: self.layout,
            first,
            live_from: first + (top - back) as u64,
            end: first + (top + self.rows as usize) as u64,
        }
    }

    /// 见 [`sotty_core::TerminalCore::find`]。
    pub(crate) fn find(
        &self,
        q: &SearchQuery<'_>,
        layout: u64,
        rows: Range<u64>,
        max_matches: usize,
        out: &mut Vec<SearchMatch>,
    ) -> FindOutcome {
        if layout != self.layout {
            return FindOutcome::Stale;
        }
        let pages = &self.screen().pages;
        let first = pages.first_stable();
        let end = first + (pages.history() + self.rows as usize) as u64;
        let (start, stop) = (rows.start.max(first), rows.end.min(end));
        let Some(needle) = Needle::new(q).filter(|_| start < stop) else {
            return FindOutcome::Done { next: None };
        };
        let span = span_rows(needle.chars.len(), self.cols);
        let mut scan = Scan {
            needle: &needle,
            state: 0,
            ring: vec![Slot::default(); needle.chars.len()],
            count: 0,
            pending: None,
            report: start..stop,
            out,
            found: 0,
            work: 0,
        };
        let mut next = None;
        // 压着的页解进临时页读（`scan_rows`），查找不改页的状态。
        let mut stable = start;
        pages.scan_rows((start - first) as usize, |page, row| {
            // 起点在块里的匹配都读完了：这一段已经断开，或者跨过了 `span` 行。
            if stable >= scan.report.end && (scan.count == 0 || stable >= scan.report.end + span) {
                return ControlFlow::Break(());
            }
            scan.row(page, row, stable);
            if (scan.found >= max_matches || scan.work >= FIND_BUDGET)
                && stable + 1 < scan.report.end
            {
                // 匹配数或者工作量到了上限：这一行扫完就停，起点在后面的行上的不再报。
                scan.report.end = stable + 1;
                next = Some(stable + 1);
            }
            stable += 1;
            ControlFlow::Continue(())
        });
        scan.end_segment();
        FindOutcome::Done { next }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use sotty_core::{
        FindOutcome, GridPos, GridSize, RenderSnapshot, SearchMatch, SearchQuery, SelectOp,
        TerminalCore, ViewportScroll,
    };

    use super::super::Terminal;

    fn term(cols: u16, rows: u16) -> Terminal {
        let mut c = super::super::tests::config();
        c.size.cols = cols;
        c.size.rows = rows;
        Terminal::new(c)
    }

    fn feed(t: &mut Terminal, s: &str) {
        t.advance(s.as_bytes(), Instant::now());
    }

    fn find_all(t: &Terminal, text: &str, case_sensitive: bool) -> Vec<SearchMatch> {
        let q = SearchQuery::new(text, case_sensitive);
        let s = t.search_space(&q).unwrap();
        let mut out = Vec::new();
        let r = t.find(&q, s.layout, s.first..s.end, usize::MAX, &mut out);
        assert_eq!(r, FindOutcome::Done { next: None });
        out
    }

    /// 每处匹配的文字：设成选区再取出来（顺带测 `SelectOp::Span`）。
    fn texts(t: &mut Terminal, ms: &[SearchMatch]) -> Vec<String> {
        let layout = t.search_space(&SearchQuery::new("x", true)).unwrap().layout;
        ms.iter()
            .map(|m| {
                t.select(SelectOp::Span {
                    start: m.start,
                    end: m.end,
                    layout,
                });
                t.selection_text().unwrap()
            })
            .collect()
    }

    fn pos(row: u64, col: u16) -> GridPos {
        GridPos { row, col }
    }

    fn at(start: (u64, u16), end: (u64, u16)) -> SearchMatch {
        SearchMatch {
            start: pos(start.0, start.1),
            end: pos(end.0, end.1),
        }
    }

    #[test]
    fn soft_wrapped_lines_match_across_rows() {
        let mut t = term(10, 4);
        feed(&mut t, "hello world\r\nfoo\r\nbar");
        let ms = find_all(&t, "world", true);
        assert_eq!(ms, [at((0, 6), (1, 0))]);
        assert_eq!(texts(&mut t, &ms), ["world"]);
        // 硬换行不跨。
        assert!(find_all(&t, "foobar", true).is_empty());
        assert!(find_all(&t, "foo\nbar", true).is_empty());
    }

    #[test]
    fn case_folding() {
        let mut t = term(30, 3);
        feed(&mut t, "Hello HELLO hello ÄBC äbc");
        assert_eq!(find_all(&t, "hello", false).len(), 3);
        assert_eq!(find_all(&t, "hello", true).len(), 1);
        assert_eq!(find_all(&t, "HeLLo", false).len(), 3);
        assert_eq!(find_all(&t, "äbc", false).len(), 2);
        assert_eq!(find_all(&t, "äbc", true).len(), 1);
    }

    #[test]
    fn wide_chars_cover_both_cells() {
        let mut t = term(10, 3);
        feed(&mut t, "中文中文");
        let ms = find_all(&t, "文中", true);
        assert_eq!(ms, [at((0, 2), (0, 5))]);
        assert_eq!(texts(&mut t, &ms), ["文中"]);
        // 折到下一行的宽字符：上一行行尾的 spacer head 不出字符。
        let mut t = term(5, 3);
        feed(&mut t, "abcd中x");
        let ms = find_all(&t, "d中x", true);
        assert_eq!(ms, [at((0, 3), (1, 2))]);
        assert_eq!(texts(&mut t, &ms), ["d中x"]);
    }

    #[test]
    fn matches_start_and_end_on_cluster_boundaries() {
        let mut t = term(20, 3);
        feed(&mut t, "\x1b[?2027he\u{301}x 👨\u{200d}👩\u{200d}👧 y");
        assert!(find_all(&t, "e", true).is_empty());
        assert_eq!(find_all(&t, "e\u{301}x", true), [at((0, 0), (0, 1))]);
        assert!(find_all(&t, "\u{301}x", true).is_empty());
        assert!(find_all(&t, "👩", true).is_empty());
        let family = find_all(&t, "👨\u{200d}👩\u{200d}👧", true);
        assert_eq!(family, [at((0, 3), (0, 4))]);
    }

    #[test]
    fn blanks() {
        let mut t = term(10, 3);
        // 中间写过的空格、没写过的格子都算空格；硬换行的行尾空白不算。
        feed(&mut t, "a  b\x1b[8Gc  \r\nd");
        assert_eq!(find_all(&t, "a  b", true).len(), 1);
        assert_eq!(find_all(&t, "b   c", true).len(), 1);
        assert!(find_all(&t, "c ", true).is_empty());
        // 软换行的行尾空白算。
        let mut t = term(4, 3);
        feed(&mut t, "ab  cd");
        assert_eq!(find_all(&t, "b  c", true), [at((0, 1), (1, 0))]);
    }

    #[test]
    fn matches_overlap_and_empty_query_matches_nothing() {
        let mut t = term(10, 3);
        feed(&mut t, "aaaa");
        assert_eq!(
            find_all(&t, "aa", true),
            [at((0, 0), (0, 1)), at((0, 1), (0, 2)), at((0, 2), (0, 3))]
        );
        assert!(find_all(&t, "", true).is_empty());
    }

    #[test]
    fn layout_changes_make_find_stale() {
        let q = SearchQuery::new("a", true);
        let mut t = term(10, 3);
        let stale = |t: &Terminal, layout| {
            t.find(&q, layout, 0..100, 10, &mut Vec::new()) == FindOutcome::Stale
        };
        let l0 = t.search_space(&q).unwrap().layout;
        feed(&mut t, "a\r\nb\r\nc\r\nd");
        assert!(!stale(&t, l0), "新输出不改布局");
        feed(&mut t, "\x1b[3J");
        assert!(!stale(&t, l0), "清 scrollback 不改布局");
        t.resize(GridSize {
            cols: 12,
            rows: 3,
            cell_width_px: 9,
            cell_height_px: 18,
        });
        assert!(stale(&t, l0), "resize");
        let l1 = t.search_space(&q).unwrap().layout;
        feed(&mut t, "\x1b[?1049h");
        assert!(stale(&t, l1), "切到 alt screen");
        let l2 = t.search_space(&q).unwrap().layout;
        feed(&mut t, "\x1bc");
        assert!(stale(&t, l2), "RIS");
    }

    #[test]
    fn pruned_rows_are_skipped() {
        let mut t = term(20, 5);
        for i in 0..20 {
            feed(&mut t, &format!("line {i}\r\n"));
        }
        // 清掉 scrollback：行号不重排，最老一行往后挪。
        feed(&mut t, "\x1b[3J");
        for i in 0..10 {
            feed(&mut t, &format!("line {i}\r\n"));
        }
        let q = SearchQuery::new("line", true);
        let s = t.search_space(&q).unwrap();
        assert!(s.first > 0, "要有修剪掉的行");
        let mut out = Vec::new();
        t.find(&q, s.layout, 0..s.end, usize::MAX, &mut out);
        assert!(out.iter().all(|m| m.start.row >= s.first));
        assert_eq!(out, find_all(&t, "line", true));
        let last = texts(&mut t, &out[out.len() - 1..]);
        assert_eq!(last, ["line"]);
    }

    #[test]
    fn match_limit_stops_after_the_row() {
        let mut t = term(10, 5);
        feed(&mut t, "aaaa\r\naa\r\na\r\naaa");
        let q = SearchQuery::new("a", true);
        let s = t.search_space(&q).unwrap();
        let mut out = Vec::new();
        // 第一行就有 4 个，超过上限也报完这一行。
        let r = t.find(&q, s.layout, s.first..s.end, 3, &mut out);
        assert_eq!(r, FindOutcome::Done { next: Some(1) });
        assert_eq!(out.len(), 4);
        let r = t.find(&q, s.layout, 1..s.end, 3, &mut out);
        assert_eq!(r, FindOutcome::Done { next: Some(3) });
        let r = t.find(&q, s.layout, 3..s.end, 3, &mut out);
        assert_eq!(r, FindOutcome::Done { next: Some(4) });
        let r = t.find(&q, s.layout, 4..s.end, 3, &mut out);
        assert_eq!(r, FindOutcome::Done { next: None });
        assert_eq!(out, find_all(&t, "a", true));
    }

    /// 内容很重（每格都是多码点的簇）时按工作量停，接着扫的结果和一行一行扫的一样。
    #[test]
    fn work_budget_stops_early_without_losing_matches() {
        let mut c = super::super::tests::config();
        c.size.cols = 40;
        c.scrollback_bytes = 1 << 30;
        let mut t = Terminal::new(c);
        let line = format!("{}\r\n", "É\u{301}".repeat(40));
        feed(&mut t, &line.repeat(1200));
        let q = SearchQuery::new("é\u{301}é\u{301}", false);
        let s = t.search_space(&q).unwrap();
        let (mut got, mut calls, mut from) = (Vec::new(), 0, s.first);
        loop {
            calls += 1;
            match t.find(&q, s.layout, from..s.end, usize::MAX, &mut got) {
                FindOutcome::Done { next: Some(n) } => from = n,
                FindOutcome::Done { next: None } => break,
                FindOutcome::Stale => panic!("stale"),
            }
        }
        assert!(calls > 1, "要按工作量停过");
        let mut by_row = Vec::new();
        for row in s.first..s.end {
            t.find(&q, s.layout, row..row + 1, usize::MAX, &mut by_row);
        }
        assert_eq!(got, by_row);
        assert_eq!(got.len(), 1200 * 39);
        // 太长的查询串什么都不匹配。
        let long = "é\u{301}".repeat(super::MAX_QUERY_CHARS);
        assert!(find_all(&t, &long, false).is_empty());
    }

    /// 查询串的上限按折过大小写以后的码点数算：`'İ'` 折成 `i` 加 U+0307 两个码点。
    #[test]
    fn query_limit_counts_folded_chars() {
        let max = super::MAX_QUERY_CHARS;
        let mut c = super::super::tests::config();
        c.scrollback_bytes = 1 << 30;
        let mut t = Terminal::new(c);
        feed(&mut t, &"a".repeat(max + 100));
        assert_eq!(find_all(&t, &"a".repeat(max), true).len(), 101);
        assert!(find_all(&t, &"a".repeat(max + 1), true).is_empty());
        // 几 MB 的查询串：只看长度就拒绝。
        assert!(find_all(&t, &"a".repeat(4 << 20), true).is_empty());
        let mut t = Terminal::new(super::super::tests::config());
        feed(&mut t, &"İ".repeat(max / 2 + 1));
        assert_eq!(find_all(&t, &"İ".repeat(max / 2), true).len(), 2);
        assert_eq!(find_all(&t, &"İ".repeat(max / 2), false).len(), 2);
        assert_eq!(find_all(&t, &"İ".repeat(max / 2 + 1), true).len(), 1);
        assert!(find_all(&t, &"İ".repeat(max / 2 + 1), false).is_empty());
    }

    /// 4096 个 4 字节的码点正好 16384 字节，不能被字节数那一关误拒（复查员 ac7 的探针：`>` 改成 `>=`、
    /// 4 倍改成 3 倍，原来只用 1、2 字节字符的测试都抓不到）。
    #[test]
    fn four_byte_chars_at_the_limit() {
        let max = super::MAX_QUERY_CHARS;
        let mut c = super::super::tests::config();
        c.scrollback_bytes = 1 << 30;
        let mut t = Terminal::new(c);
        let ch = "\u{1d49c}";
        assert_eq!(ch.len(), 4);
        feed(&mut t, &ch.repeat(max + 1));
        let q = ch.repeat(max);
        assert_eq!(q.len(), 4 * max);
        assert_eq!(find_all(&t, &q, true).len(), 2, "区分大小写");
        assert_eq!(find_all(&t, &q, false).len(), 2, "不区分大小写");
        assert!(find_all(&t, &ch.repeat(max + 1), true).is_empty());
    }

    /// 宽字符的行只出 `cols / 2` 个字符，往后多读和往回退的行数都要按它算（复查员 ac7 的探针）。
    #[test]
    fn wide_rows_bound_the_span() {
        let mut t = term(4, 2);
        feed(&mut t, "xxxa中中中中b\r\nq");
        let q = SearchQuery::new("a中中中中b", true);
        let all = find_all(&t, "a中中中中b", true);
        assert_eq!(all, [at((0, 3), (3, 0))]);
        let s = t.search_space(&q).unwrap();
        let mut by_row = Vec::new();
        for row in s.first..s.end {
            t.find(&q, s.layout, row..row + 1, usize::MAX, &mut by_row);
        }
        assert_eq!(by_row, all);
        // 匹配伸进了活动区（第 3、4 行），起点要落在 `live_from` 之后。
        assert_eq!((s.live_from, s.end), (0, 5));
    }

    #[test]
    fn reveal_scrolls_the_row_to_the_middle() {
        let mut t = term(10, 5);
        for i in 0..100 {
            feed(&mut t, &format!("{i}\r\n"));
        }
        let mut snap = RenderSnapshot::default();
        let top = |t: &mut Terminal, snap: &mut RenderSnapshot| {
            t.snapshot(snap);
            snap.viewport.top
        };
        let bottom = top(&mut t, &mut snap);
        assert_eq!(bottom, 96);
        // 已经在视口里：不动。
        t.scroll_viewport(ViewportScroll::Reveal(98));
        assert_eq!(top(&mut t, &mut snap), 96);
        t.scroll_viewport(ViewportScroll::Reveal(40));
        assert_eq!(top(&mut t, &mut snap), 38);
        t.scroll_viewport(ViewportScroll::Reveal(1));
        assert_eq!(top(&mut t, &mut snap), 0);
        t.scroll_viewport(ViewportScroll::Reveal(95));
        assert_eq!(top(&mut t, &mut snap), 93);
        // 活动区里的行：回到底部。
        t.scroll_viewport(ViewportScroll::Reveal(99));
        assert_eq!(top(&mut t, &mut snap), 96);
        assert_eq!(snap.viewport.display_offset, 0);
        // 活动区上半截的行也回到底部（复查发现：原来会 pin 在历史里、离底部 2 行），之后跟着新输出走。
        for active in [96, 97, 100] {
            t.scroll_viewport(ViewportScroll::Top);
            t.scroll_viewport(ViewportScroll::Reveal(active));
            assert_eq!(top(&mut t, &mut snap), 96, "Reveal({active})");
            assert_eq!(snap.viewport.display_offset, 0, "Reveal({active})");
        }
        feed(&mut t, "x\r\n");
        assert_eq!(top(&mut t, &mut snap), 97, "回到底部以后跟着输出走");
        // 历史的最后一行：滚到中间，不回到底部。
        t.scroll_viewport(ViewportScroll::Top);
        t.scroll_viewport(ViewportScroll::Reveal(96));
        assert_eq!(top(&mut t, &mut snap), 94);
        assert_eq!(snap.viewport.display_offset, 3);
    }

    #[test]
    fn span_needs_the_current_layout() {
        let mut t = term(10, 3);
        feed(&mut t, "abc");
        let q = SearchQuery::new("b", true);
        let layout = t.search_space(&q).unwrap().layout;
        let span = |layout| SelectOp::Span {
            start: pos(0, 1),
            end: pos(0, 2),
            layout,
        };
        t.select(span(layout + 1));
        assert_eq!(t.selection_text(), None);
        t.select(span(layout));
        assert_eq!(t.selection_text().as_deref(), Some("bc"));
    }

    /// 跨进活动区的匹配：活动区一变，起点在历史里的匹配也要重搜。
    #[test]
    fn live_from_covers_matches_reaching_into_the_screen() {
        let mut t = term(4, 2);
        feed(&mut t, "x\r\nzzab cdef");
        let q = SearchQuery::new("ab cde", true);
        let s = t.search_space(&q).unwrap();
        assert_eq!(find_all(&t, "ab cde", true), [at((1, 2), (2, 3))]);
        assert!(s.live_from <= 1, "{s:?}");
        // 改掉活动区第一行，匹配没了。
        feed(&mut t, "\x1b[H\x1b[2P");
        assert!(find_all(&t, "ab cde", true).is_empty());
        let now = t.search_space(&q).unwrap();
        let mut kept = vec![at((1, 2), (2, 3))];
        kept.retain(|m| m.start.row < s.live_from);
        t.find(&q, now.layout, s.live_from..now.end, usize::MAX, &mut kept);
        assert!(kept.is_empty());
        // 很短的查询串在很宽的行上也能跨进活动区：历史最后一行的行尾接活动区第一行的行首。
        let mut t = term(6, 2);
        feed(&mut t, "zzzzzab\r\nq");
        let q = SearchQuery::new("ab", true);
        let s = t.search_space(&q).unwrap();
        assert_eq!(find_all(&t, "ab", true), [at((0, 5), (1, 0))]);
        assert_eq!((s.first, s.live_from, s.end), (0, 0, 3));
    }

    /// 测试用的伪随机数（xorshift64）。
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as usize
        }
    }

    const PIECES: &[&str] = &[
        "ab",
        "中中中中",
        "b中中中中a",
        "a",
        "b",
        "A",
        " ",
        "  ",
        "中",
        "e\u{301}",
        "\r\n",
        "\r\n",
        "\x1b[3G",
        "\x1b[H",
        "\x1b[2P",
        "\x1b[3X",
        "\x1b[L",
        "\x1b[M",
        "\x1b[2;4r",
        "\x1b[r",
        "\x1b[3J",
        "\x1b[2J",
        "\x1b[K",
        "\x1b[1K",
        "\x1b[2@",
        "\x1bM",
        "\x1b[S",
        "\x1b[T",
        "\x1b[?7l",
        "\x1b[?7h",
        "\x1b[4h",
        "\x1b[4l",
    ];
    const QUERIES: &[&str] = &[
        "a",
        "ab",
        "b a",
        "aa",
        "中a",
        "AB",
        "e\u{301}",
        "  ",
        "ba中b",
        "a b a",
        // 能跨过 2 行以上宽字符的查询串（复查发现 `span_rows` 按 `cols` 算时随机测试抓不到）。
        "中中中中中",
        "b中中中中a",
        "中中中中中中中中中",
    ];

    fn random_output(rng: &mut Rng, n: usize) -> String {
        (0..n).map(|_| PIECES[rng.below(PIECES.len())]).collect()
    }

    /// 随机切块、随机匹配数上限，拼起来和一次扫完的一样。
    #[test]
    fn chunked_find_equals_one_pass() {
        let mut rng = Rng(0x5eed);
        for case in 0..300 {
            let cols = 3 + rng.below(8) as u16;
            let mut t = term(cols, 4);
            let out = random_output(&mut rng, 200);
            feed(&mut t, &out);
            for &text in QUERIES {
                let case_sensitive = rng.below(2) == 0;
                let q = SearchQuery::new(text, case_sensitive);
                let all = find_all(&t, text, case_sensitive);
                let s = t.search_space(&q).unwrap();
                let mut got = Vec::new();
                let mut row = s.first;
                while row < s.end {
                    let stop = (row + 1 + rng.below(6) as u64).min(s.end);
                    let mut from = row;
                    loop {
                        let r = t.find(&q, s.layout, from..stop, rng.below(4), &mut got);
                        match r {
                            FindOutcome::Done { next: Some(n) } => from = n,
                            FindOutcome::Done { next: None } => break,
                            FindOutcome::Stale => panic!("stale"),
                        }
                    }
                    row = stop;
                }
                assert_eq!(got, all, "case {case} cols {cols} query {text:?}: {out:?}");
            }
        }
    }

    /// 有新输出以后，起点在上次的 `live_from` 之前（且没被修剪）的匹配留着，从上次的 `live_from` 重搜，
    /// 拼起来和整个重搜的一样。这就是"历史行在两次布局变化之间不变"。
    #[test]
    fn incremental_rescan_from_live_from_equals_full_rescan() {
        let mut rng = Rng(0x11fe);
        for case in 0..300 {
            let cols = 3 + rng.below(8) as u16;
            let mut c = super::super::tests::config();
            c.size.cols = cols;
            c.size.rows = 4;
            c.scrollback_bytes = if rng.below(2) == 0 { 1 } else { 1 << 20 };
            let mut t = Terminal::new(c);
            let text = QUERIES[rng.below(QUERIES.len())];
            let q = SearchQuery::new(text, rng.below(2) == 0);
            let mut out = random_output(&mut rng, 100);
            feed(&mut t, &out);
            let mut space = t.search_space(&q).unwrap();
            let mut kept = Vec::new();
            t.find(
                &q,
                space.layout,
                space.first..space.end,
                usize::MAX,
                &mut kept,
            );
            for step in 0..20 {
                let n = 1 + rng.below(10);
                let more = random_output(&mut rng, n);
                feed(&mut t, &more);
                out.push_str(&more);
                let now = t.search_space(&q).unwrap();
                assert_eq!(now.layout, space.layout);
                kept.retain(|m| m.start.row < space.live_from && m.start.row >= now.first);
                let from = space.live_from.max(now.first);
                t.find(&q, now.layout, from..now.end, usize::MAX, &mut kept);
                let mut all = Vec::new();
                t.find(&q, now.layout, now.first..now.end, usize::MAX, &mut all);
                assert_eq!(
                    kept, all,
                    "case {case} step {step} cols {cols} {q:?}: {out:?}"
                );
                space = now;
            }
        }
    }
}
