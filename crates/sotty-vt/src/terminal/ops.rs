//! 屏幕操作：打印、光标移动、滚动、擦除、插入删除。都是 `State` 的方法，
//! 由 `dispatch` 按控制序列调用。

use sotty_core::ClearOutcome;

use super::State;
use super::measure::{Join, join_width};
use super::screen::Protection;
use crate::modes::{Mode, ModeSet};
use crate::storage::{Cell, ContentTag, RowFlags, RowMut, Semantic, Wide};
use crate::unicode;

/// ED / EL 的范围。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Erase {
    /// 光标到结尾（含光标）。
    Below,
    /// 开头到光标（含光标）。
    Above,
    All,
    /// ED 3：scrollback。
    Scrollback,
}

impl State {
    #[inline]
    fn cols_usize(&self) -> usize {
        self.cols as usize
    }

    /// 擦除用的格子：带当前背景色（BCE）。
    #[inline]
    fn blank(&self) -> Cell {
        Cell::bg(self.screen().cursor.pen.bg)
    }

    /// 左右边距是整行（没有用 DECSLRM 设过，或者已经重置）。
    #[inline]
    pub(crate) fn full_width(&self) -> bool {
        debug_assert_eq!(
            self.lr_margins,
            self.left > 0 || self.right < self.cols - 1,
            "lr_margins 没跟着边距改"
        );
        !self.lr_margins
    }

    /// 设左右边距（两端都包含），`lr_margins` 跟着改。
    pub(crate) fn set_lr(&mut self, left: u16, right: u16) {
        self.left = left;
        self.right = right;
        self.lr_margins = left > 0 || right < self.cols - 1;
    }

    /// 打印时这一行写到哪一列为止（不含）：光标在右边距或它左边时是右边距，在右边距右边时是屏幕
    /// 右边（libghostty print 的 `right_limit`）。没有左右边距时就是列数。
    #[inline]
    fn right_limit(&self) -> usize {
        self.limit_at(self.screen().cursor.x as usize)
    }

    /// 光标在第 `x` 列时的 `right_limit`（已经取了光标位置的地方用它，不再取一次屏幕）。
    #[inline]
    fn limit_at(&self, x: usize) -> usize {
        if x > self.right as usize {
            self.cols_usize()
        } else {
            self.right as usize + 1
        }
    }

    // ---------------------------------------------------------------- 打印

    /// 一段不含控制字符的文本。纯 ASCII 走快路径：整段写进当前行。
    pub(crate) fn put_str(&mut self, s: &str) {
        self.scrollback_erased = false;
        let fast = !self.modes.get(Mode::Insert) && self.screen().charsets.is_ascii();
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if fast && is_plain_ascii(bytes[i]) {
                let run = bytes[i..]
                    .iter()
                    .position(|&b| !is_plain_ascii(b))
                    .map_or(bytes.len(), |n| i + n);
                self.print_ascii(&bytes[i..run]);
                i = run;
            } else if fast {
                let run = bytes[i..]
                    .iter()
                    .position(|&b| is_plain_ascii(b))
                    .map_or(bytes.len(), |n| i + n);
                self.print_unicode(&s[i..run], i > 0);
                i = run;
            } else {
                // s 是合法 UTF-8，i 总是落在字符边界上。
                let c = s[i..].chars().next().unwrap();
                self.put_char(c);
                i += c.len_utf8();
            }
        }
    }

    /// 可打印 ASCII（0x20–0x7e）。前提：非插入模式、字符集是 ASCII。
    fn print_ascii(&mut self, mut bytes: &[u8]) {
        let cols = self.cols_usize();
        let autowrap = self.modes.get(Mode::Autowrap);
        while !bytes.is_empty() {
            if self.screen().cursor.pending_wrap {
                if autowrap {
                    self.wrap();
                } else {
                    self.screen_mut().cursor.pending_wrap = false;
                }
            }
            let (blank, right) = (self.blank(), self.right as usize);
            let full = self.full_width();
            let screen = self.screen_mut();
            let tmpl = screen.template();
            let link = screen.cursor.link;
            let (x, y) = (screen.cursor.x as usize, screen.cursor.y);
            let limit = if full || x > right { cols } else { right + 1 };
            let n = bytes.len().min(limit - x);
            let mut r = screen.row_mut(y);
            // 第 0、1 列要写的格子里，只要有一格拆掉了从上一行折下来的宽字符就算（写窄字不会改动
            // 另一格的宽窄，所以都按写入前的格子判断）。
            let unwrapped =
                x <= 1 && y > 0 && (x..(x + n).min(2)).any(|p| breaks_wrapped_wide(&r, p, 1));
            // 边界上的宽字符被盖掉一半时，另一半清成带当前背景色的空格（同 `clear_wide_at`）。
            if r.cells[x].wide() == Wide::SpacerTail && x > 0 {
                r.set(x - 1, blank);
            }
            if x + n < cols && r.cells[x + n].wide() == Wide::SpacerTail {
                r.set(x + n, blank);
            }
            if r.has_side() || link.is_some() {
                for (k, &b) in bytes[..n].iter().enumerate() {
                    r.set(x + k, tmpl.with_char(b as char, Wide::Narrow));
                    if let Some(id) = link {
                        r.set_link(x + k, id);
                    }
                }
            } else {
                for (cell, &b) in r.cells[x..x + n].iter_mut().zip(&bytes[..n]) {
                    *cell = tmpl.with_char(b as char, Wide::Narrow);
                }
                r.extend_len(x + n);
            }
            if unwrapped {
                self.clear_spacer_head_above(y);
            }
            self.preceding = Some(bytes[n - 1] as char);
            let screen = self.screen_mut();
            if x + n >= limit {
                screen.cursor.x = (limit - 1) as u16;
                screen.cursor.pending_wrap = true;
            } else {
                screen.cursor.x = (x + n) as u16;
            }
            bytes = &bytes[n..];
        }
    }

    /// 一段非 ASCII 文本（中日韩、emoji……）。宽度 1 和 2 的字符在同一行里连续写，
    /// 不用每个字符都重新取行；零宽字符和行尾放不下的宽字符交给 `put_char`。
    /// 前提同 `print_ascii`。
    ///
    /// `after_ascii`：前面紧挨着刚用 `print_ascii` 写过字。这时光标前面那一格（`extend_cluster`
    /// 找的前一格）就是最后写的 ASCII 字符，只有一种情况例外：DECAWM 关、ASCII 写到倒数第二列，
    /// 光标停在最后一列，而最后一列原来有字，前一格是那个字。所以 DECAWM 关、光标在最后一列时
    /// 不用这个提示。
    fn print_unicode(&mut self, s: &str, after_ascii: bool) {
        let cols = self.cols_usize();
        let autowrap = self.modes.get(Mode::Autowrap);
        let clusters = self.modes.get(Mode::GraphemeCluster);
        let mut chars = s.chars();
        let mut next = chars.next();
        // 连续几个码点接在同一个 cluster 上时，带着上一次的断字状态，不用每次从格子里重放。
        let mut tail = None;
        // 前一格是可打印 ASCII 时，多数字符不用找格子就知道接不上（见 `single_breaks_ascii`）。
        // 只对这一段的第一个字符成立。2027 关时用不到，先看 `clusters`，不去读光标。
        let mut after_ascii = clusters
            && after_ascii
            && (autowrap || (self.screen().cursor.x as usize) < self.right_limit() - 1);
        while let Some(first) = next {
            let pf = unicode::props(first);
            let ascii_before = std::mem::take(&mut after_ascii);
            // mode 2027 下，第一个字符可能接在光标前面那一格的 cluster 上。
            if clusters
                && first as u32 > 0xff
                && self.screen().cursor.x > 0
                && !(ascii_before && single_breaks_ascii(pf))
                && self.extend_cluster(first, pf, &mut tail)
            {
                next = chars.next();
                continue;
            }
            // 下面会写字，可能盖掉缓存记的那一格（例如 Latin-1 盖掉最后一列），格子位置还对得上，
            // 内容已经变了。
            tail = None;
            let w = if first as u32 <= 0xff {
                1
            } else {
                pf.width() as usize
            };
            let cx = self.screen().cursor.x as usize;
            if w == 0 || (w == 2 && cx == self.limit_at(cx) - 1) {
                self.put_char(first);
                next = chars.next();
                continue;
            }
            if self.screen().cursor.pending_wrap {
                if autowrap {
                    self.wrap();
                    if w == 2 && cols < 2 {
                        self.put_char(first);
                        next = chars.next();
                        continue;
                    }
                } else {
                    self.screen_mut().cursor.pending_wrap = false;
                }
            }
            let (blank, right) = (self.blank(), self.right as usize);
            let screen = self.screen_mut();
            let tmpl = screen.template();
            let link = screen.cursor.link;
            let y = screen.cursor.y;
            let mut x = screen.cursor.x as usize;
            let limit = if x > right { cols } else { right + 1 };
            let mut pending = false;
            let (mut c, mut w, mut pc) = (first, w, pf);
            let mut r = screen.row_mut(y);
            let mut unwrapped = false;
            next = loop {
                if x <= 1 && y > 0 {
                    unwrapped |= breaks_wrapped_wide(&r, x, w);
                }
                write_char(&mut r, x, c, w, tmpl, blank, link);
                x += w;
                if x >= limit {
                    x = limit - 1;
                    pending = true;
                    break chars.next();
                }
                match chars.next() {
                    Some(n) => {
                        let pn = unicode::props(n);
                        let (nw, joins) = if n as u32 <= 0xff {
                            (1, false)
                        } else {
                            (pn.width() as usize, clusters && joins_single(pc, pn))
                        };
                        // DECAWM 关、停在最后一列而那一格有字时，下一个码点的前一格是那一格，不是刚写的
                        // 字（见 `extend_cluster`），交给它判断。
                        let edge = x == limit - 1
                            && clusters
                            && !autowrap
                            && r.cells[x].codepoint().is_some();
                        if nw == 0 || joins || (nw == 2 && x == limit - 1) || edge {
                            break Some(n);
                        }
                        (c, w, pc) = (n, nw, pn);
                    }
                    None => break None,
                }
            };
            if unwrapped {
                self.clear_spacer_head_above(y);
            }
            let cursor = &mut self.screen_mut().cursor;
            cursor.x = x as u16;
            cursor.pending_wrap = pending;
            // 循环结束时 c 就是最后写进去的字符。
            self.preceding = Some(c);
        }
    }

    /// 一个字符，任意宽度。
    pub(crate) fn put_char(&mut self, c: char) {
        if c == '\x7f' {
            return;
        }
        self.scrollback_erased = false;
        // REP 重复的是收到的字符，按那时的字符集重新转换（xterm 的 lastchar、libghostty 的
        // previous_char 都是转换之前的）。挂着 SS2/SS3 时 REP 会用掉这次切换，这一点只和 libghostty
        // 一致：xterm 的 REP 直接用 GL，不碰单次切换（charproc.c CASE_REP）。
        let raw = c;
        let c = self.screen_mut().charsets.take().map(c);
        let clusters = self.modes.get(Mode::GraphemeCluster);
        if clusters
            && c as u32 > 0xff
            && self.screen().cursor.x > 0
            && self.extend_cluster(c, unicode::props(c), &mut None)
        {
            return;
        }
        let width = char_width(c);
        if width == 0 {
            // mode 2027 下，接不上前一个 cluster 的零宽码点直接丢掉（libghostty 相同）。
            if !clusters {
                self.attach_zero_width(c);
            }
            return;
        }
        self.preceding = Some(raw);
        let cols = self.cols_usize();
        let autowrap = self.modes.get(Mode::Autowrap);
        if self.screen().cursor.pending_wrap {
            if autowrap {
                self.wrap();
            } else {
                self.screen_mut().cursor.pending_wrap = false;
            }
        }
        if self.modes.get(Mode::Insert) {
            let x = self.screen().cursor.x as usize;
            if x + width < cols {
                self.insert_chars(width as u16);
            }
        }
        let limit = self.right_limit();
        if width == 2 && self.screen().cursor.x as usize == limit - 1 {
            // 最后一列（或右边距）放不下宽字符。
            if !autowrap || cols < 2 {
                return;
            }
            let (y, blank) = (self.screen().cursor.y, self.blank());
            let mut r = self.screen_mut().row_mut(y);
            // 边界在第 1 列时（2 列的屏幕），盖掉的可能是从上一行折下来的宽字符。
            let unwrapped = y > 0 && limit <= 2 && breaks_wrapped_wide(&r, limit - 1, 1);
            clear_wide_at(&mut r, limit - 1, blank);
            self.put_spacer_head(y, limit - 1);
            if unwrapped {
                self.clear_spacer_head_above(y);
            }
            self.wrap();
        }
        let blank = self.blank();
        let screen = self.screen_mut();
        let tmpl = screen.template();
        let link = screen.cursor.link;
        let (x, y) = (screen.cursor.x as usize, screen.cursor.y);
        let mut r = screen.row_mut(y);
        let unwrapped = x <= 1 && y > 0 && breaks_wrapped_wide(&r, x, width);
        write_char(&mut r, x, c, width, tmpl, blank, link);
        if unwrapped {
            self.clear_spacer_head_above(y);
        }
        // 折了行的话光标到了左边距，边界要重新算。
        let limit = self.right_limit();
        let screen = self.screen_mut();
        if x + width >= limit {
            screen.cursor.x = (limit - 1) as u16;
            screen.cursor.pending_wrap = true;
        } else {
            screen.cursor.x = (x + width) as u16;
        }
    }

    /// mode 2027：`c` 和光标前面那一格属于同一个 grapheme cluster 时接上去，按 libghostty 的规则
    /// 改宽度（Terminal.print 的 grapheme 分支、graphemeWidthEffect）：
    /// - VS16 让 cluster 变成 2 格，VS15 变成 1 格，只在前一个码点有 emoji 变体序列时有效，否则丢掉；
    /// - 接上去的码点不是"在 cluster 里不占宽度"的那一类，cluster 变成 2 格；
    /// - 最后一列放不下变宽的 cluster 时，留下 spacer head，整个 cluster 折到下一行。
    ///
    /// 返回 false 表示 `c` 开始一个新的 cluster，由调用方照常写。
    ///
    /// `tail` 是上一次调用接上码点以后的断字上下文。只有 `tail` 记的格子就是这次找到的前一格时
    /// 才用它，否则从格子里的码点重放；调用方要保证两次调用之间没有别的操作改过格子（`print_unicode`
    /// 只在连续接上码点时带着它）。返回时 `tail` 描述调用后这一格里的 cluster，返回 false 时清空。
    fn extend_cluster(
        &mut self,
        c: char,
        pc: unicode::Props,
        tail: &mut Option<ClusterTail>,
    ) -> bool {
        let cols = self.cols_usize();
        // libghostty 在这里按光标算一次，cluster 折到下一行以后也用它。
        let limit = self.right_limit();
        let autowrap = self.modes.get(Mode::Autowrap);
        let screen = self.screen_mut();
        let (x, y, pending) = (
            screen.cursor.x as usize,
            screen.cursor.y,
            screen.cursor.pending_wrap,
        );
        let mut r = screen.row_mut(y);
        // 前一格：折行待定时就是光标所在的格子。DECAWM 关闭时没有待定折行，最后一列有字就算前一格。
        let mut left = if autowrap {
            usize::from(!pending)
        } else if x != limit - 1 {
            1
        } else {
            usize::from(r.cells[x].codepoint().is_none())
        };
        if x > left && r.cells[x - left].wide() == Wide::SpacerTail {
            left += 1;
        }
        let px = x - left;
        // 连续两次接上码点也可能不是同一格：DECAWM 关时 cluster 变宽后光标停在最后一列，最后一列
        // 原来有字，前一格就换成了那一格。
        let cached = tail.take().filter(|t| (t.row, t.col) == (y, px));
        let Some(base) = r.cells[px].codepoint() else {
            return false;
        };
        let before = match cached {
            Some(t) => t,
            None => {
                // 前一格只有一个码点时，多数情况不用查 grapheme 表、进断字状态机就知道接不上。
                let pb = unicode::props(base);
                let single = r.cells[px].tag() != ContentTag::Grapheme;
                if single && unicode::single_breaks_before(pb, pc) {
                    return false;
                }
                let mut state = unicode::BreakState::start(pb);
                let mut last = pb;
                if !single {
                    for cp in r.grapheme_extra(px).unwrap_or_default().chars() {
                        let p = unicode::props(cp);
                        unicode::is_break(&mut state, last, p);
                        last = p;
                    }
                }
                ClusterTail {
                    row: y,
                    col: px,
                    state,
                    last,
                }
            }
        };
        let mut state = before.state;
        if unicode::is_break(&mut state, before.last, pc) {
            return false;
        }
        // 下面几处不接上 `c` 就返回的，格子没变，断字上下文还是接 `c` 之前的。
        let wide = match join_width(c, before.last, pc) {
            Join::Ignore => {
                *tail = Some(before);
                return true;
            }
            Join::Wide => Some(true),
            Join::Narrow => Some(false),
            Join::Keep => None,
        };
        let is_wide = r.cells[px].wide() == Wide::Wide;
        // 多数情况（接 ZWJ、肤色修饰符、宽字符后面的 VS16）在开头取的这一行上改完。cluster 由窄变宽时
        // 右半格要用当前样式的模板，`template` 可能往页里登记样式，只能放开这一行、取完模板再取一次。
        let (row, col, stored) = match wide {
            Some(true) if !is_wide && px == limit - 1 => {
                // 最后一列（或右边距）放不下：本格换成 spacer head（右边距上是空格），cluster 搬到
                // 下一行行首（左边距）。
                if !autowrap {
                    *tail = Some(before);
                    return true;
                }
                let extra = r.grapheme_extra(px).unwrap_or_default().to_owned();
                self.put_spacer_head(y, px);
                self.wrap();
                let blank = self.blank();
                let screen = self.screen_mut();
                let (tmpl, link) = (screen.template(), screen.cursor.link);
                let (row, col) = (screen.cursor.y, screen.cursor.x as usize);
                let mut r = screen.row_mut(row);
                let unwrapped = row > 0 && col <= 1 && breaks_wrapped_wide(&r, col, 2);
                write_char(&mut r, col, base, 2, tmpl, blank, link);
                for cp in extra.chars() {
                    r.append_grapheme(col, cp);
                }
                let stored = r.append_grapheme(col, c);
                if unwrapped {
                    self.clear_spacer_head_above(row);
                }
                self.after_widened(col, limit);
                (row, col, stored)
            }
            Some(true) if !is_wide => {
                let blank = Cell::bg(screen.cursor.pen.bg);
                let (tmpl, link) = (screen.template(), screen.cursor.link);
                let mut r = screen.row_mut(y);
                // 右半格落在第 1 列时，和写字一样要看会不会拆掉折下来的宽字符（libghostty 这里也走
                // writeCell）。
                let unwrapped = px == 0 && y > 0 && breaks_wrapped_wide(&r, 0, 2);
                r.cells[px].set_wide(Wide::Wide);
                clear_wide_at(&mut r, px + 1, blank);
                r.set(px + 1, tmpl.with_char('\0', Wide::SpacerTail));
                if let Some(id) = link {
                    r.set_link(px + 1, id);
                }
                let stored = r.append_grapheme(px, c);
                if unwrapped {
                    self.clear_spacer_head_above(y);
                }
                self.after_widened(px, limit);
                (y, px, stored)
            }
            Some(false) if is_wide => {
                r.cells[px].set_wide(Wide::Narrow);
                if px + 1 < cols {
                    r.cells[px + 1].set_wide(Wide::Narrow);
                }
                let stored = r.append_grapheme(px, c);
                screen.cursor.pending_wrap = false;
                screen.cursor.x = (px + 1).min(limit - 1) as u16;
                (y, px, stored)
            }
            _ => (y, px, r.append_grapheme(px, c)),
        };
        *tail = Some(if stored {
            ClusterTail {
                row,
                col,
                state,
                last: pc,
            }
        } else {
            ClusterTail { row, col, ..before }
        });
        true
    }

    /// 第 `x` 格的 cluster 刚变成 2 格：光标移到它的右半格之后，右半格在这一行的边界（`limit` 之前
    /// 那一列，见 `right_limit`）上时折行待定。
    fn after_widened(&mut self, x: usize, limit: usize) {
        let cursor = &mut self.screen_mut().cursor;
        if x + 1 >= limit - 1 {
            cursor.x = (limit - 1) as u16;
            cursor.pending_wrap = true;
        } else {
            cursor.x = (x + 2) as u16;
            cursor.pending_wrap = false;
        }
    }

    /// 活动区第 `y` 行（`y > 0`）的上一行行尾是 spacer head 时改成窄格（见 `breaks_wrapped_wide`）。
    /// 只改宽窄标记，内容和样式不动（libghostty 相同）。
    fn clear_spacer_head_above(&mut self, y: u16) {
        let cols = self.cols_usize();
        if let Some(prev) = self.screen_mut().row_above_mut(y)
            && prev.cells[cols - 1].wide() == Wide::SpacerHead
        {
            prev.cells[cols - 1].set_wide(Wide::Narrow);
            prev.row.flags.insert(RowFlags::DIRTY);
        }
    }

    /// 组合字符、VS15/VS16、ZWJ 等：挂到前一个字符上。
    fn attach_zero_width(&mut self, c: char) {
        let screen = self.screen_mut();
        let (x, y, pending) = (
            screen.cursor.x as usize,
            screen.cursor.y,
            screen.cursor.pending_wrap,
        );
        // 折行待定时前一个字符就在光标下。DECAWM 关闭、写满最后一列时也是：挂到最后一格
        // （divergences.toml 的 zero-width-at-edge-nowrap）。
        let left = if pending { 0 } else { 1 };
        if x < left {
            return;
        }
        let mut r = screen.row_mut(y);
        let mut col = x - left;
        if r.cells[col].wide() == Wide::SpacerTail {
            if col == 0 {
                return;
            }
            col -= 1;
        }
        let Some(base) = r.cells[col].codepoint() else {
            return;
        };
        // VS15/VS16 只挂在 emoji 上，包括 Emoji_Modifier_Base（👍 这类；divergences.toml 的
        // vs-after-modifier-base）。
        if matches!(c, '\u{fe0e}' | '\u{fe0f}') && !unicode::props(base).extended_pictographic() {
            return;
        }
        r.append_grapheme(col, c);
    }

    /// 自动折行：光标到下一行的左边距。写到屏幕最右一列才把本行标成软换行；在右边距上折行的不算，
    /// 那一行后面还有边距外的内容（libghostty 的 printWrap）。
    fn wrap(&mut self) {
        let cursor = self.screen().cursor;
        let mark = cursor.x == self.cols - 1;
        if mark {
            self.screen_mut()
                .row_mut(cursor.y)
                .row
                .flags
                .insert(RowFlags::WRAPPED);
        }
        // 软折行不是行尾：133;I 的输入区折到下一行还是输入（libghostty 的 printWrap 同样在 index
        // 前后保存、恢复语义区）。
        self.index();
        let left = self.left;
        let screen = self.screen_mut();
        screen.cursor.x = left;
        screen.cursor.pending_wrap = false;
        screen.cursor.semantic = cursor.semantic;
        screen.cursor.input_ends_at_eol = cursor.input_ends_at_eol;
        if mark {
            let y = screen.cursor.y;
            screen.row_mut(y).row.flags.insert(RowFlags::WRAP_CONT);
        }
    }

    /// 宽字符在最后一列放不下、要折到下一行时，这一格写成 spacer head。和普通格子一样带当前样式、
    /// 语义区和超链接（libghostty 用 `writeCell(0, .spacer_head)` 写），所以背景色延续到行尾。
    /// 在右边距上放不下时写成同样的空格，不是 spacer head：那一行没有软换行。
    fn put_spacer_head(&mut self, y: u16, x: usize) {
        let wide = if x == self.cols_usize() - 1 {
            Wide::SpacerHead
        } else {
            Wide::Narrow
        };
        let screen = self.screen_mut();
        let (tmpl, link) = (screen.template(), screen.cursor.link);
        let mut r = screen.row_mut(y);
        r.set(x, tmpl.with_char('\0', wide));
        if let Some(id) = link {
            r.set_link(x, id);
        }
    }

    /// 这一行不再接到下一行（libghostty 的 `cursorResetWrap`）：去掉软换行，下一行不再算续行，行尾留着的
    /// spacer head 清掉。
    fn reset_wrap(&mut self, y: u16) {
        let (cols, rows, blank) = (self.cols_usize(), self.rows, self.blank());
        let screen = self.screen_mut();
        let mut r = screen.row_mut(y);
        if !r.row.flags.contains(RowFlags::WRAPPED) {
            return;
        }
        r.row.flags.remove(RowFlags::WRAPPED);
        if r.cells[cols - 1].wide() == Wide::SpacerHead {
            r.set(cols - 1, blank);
        }
        if y + 1 < rows {
            screen.row_mut(y + 1).row.flags.remove(RowFlags::WRAP_CONT);
        }
    }

    // ---------------------------------------------------------------- 光标

    /// CUU：上移，光标在滚动区顶边或以下时停在顶边，否则停在屏幕顶。
    pub(crate) fn cursor_up(&mut self, n: u16) {
        let top = self.top;
        let c = &mut self.screen_mut().cursor;
        let limit = if c.y >= top { top } else { 0 };
        c.y = c.y.saturating_sub(n.max(1)).max(limit);
        c.pending_wrap = false;
    }

    /// CUD：下移，光标在滚动区底边或以上时停在底边（即使在滚动区上方），否则停在屏幕底。
    pub(crate) fn cursor_down(&mut self, n: u16) {
        let (bottom, rows) = (self.bottom, self.rows);
        let c = &mut self.screen_mut().cursor;
        let limit = if c.y <= bottom { bottom } else { rows - 1 };
        c.y = c.y.saturating_add(n.max(1)).min(limit);
        c.pending_wrap = false;
    }

    /// CUB、BS：左移。光标在左边距或它右边时停在左边距，在左边距左边时停在第 0 列（xterm 的
    /// `CursorBack`；libghostty 不看左边距，差异清单 cub-left-margin）。
    ///
    /// DECAWM 开着、又开了反向折行时，到了左边距接着退到上一行的右边距（和 libghostty 的
    /// `cursorLeft` 一样）：
    /// - ?45：只退进软换行接过来的上一行，到滚动区顶行为止。光标本来就在顶行或更上面、又在左边距时，
    ///   直接去滚动区左上角；
    /// - ?1045（优先）：不管上一行是不是软换行；退过滚动区顶行时绕到底行的右边距，到第 0 行为止。
    ///
    /// 两种反向折行下，pending wrap 的光标先抵掉一步。
    #[inline]
    pub(crate) fn cursor_left(&mut self, n: u16) {
        const REVERSE: u64 = ModeSet::mask(&[Mode::ReverseWrap, Mode::ReverseWrapExt]);
        // 快路径（BS 的绝大多数情况）：没有左边距、两种反向折行都没开，直接左移。内联到 BS 里，
        // 边距和反向折行放在单独的函数里，不让它们把这里撑大。
        if self.left == 0 && !self.modes.any(REVERSE) {
            let c = &mut self.screen_mut().cursor;
            c.x = c.x.saturating_sub(n.max(1));
            c.pending_wrap = false;
            return;
        }
        self.cursor_left_slow(n);
    }

    #[inline(never)]
    fn cursor_left_slow(&mut self, n: u16) {
        let mut n = n.max(1);
        let extended = self.modes.get(Mode::ReverseWrapExt);
        let reverse =
            self.modes.get(Mode::Autowrap) && (extended || self.modes.get(Mode::ReverseWrap));
        let (top, bottom, right) = (self.top, self.bottom, self.right);
        let x = self.screen().cursor.x;
        let left = if x < self.left { 0 } else { self.left };
        let c = &mut self.screen_mut().cursor;
        if !reverse {
            c.x = x.saturating_sub(n).max(left);
            c.pending_wrap = false;
            return;
        }
        if c.pending_wrap {
            c.pending_wrap = false;
            n -= 1;
            if n == 0 {
                return;
            }
        }
        if !extended && c.x == left && c.y <= top {
            c.x = left;
            c.y = top;
            return;
        }
        loop {
            let c = &mut self.screen_mut().cursor;
            let step = (c.x - left).min(n);
            c.x -= step;
            n -= step;
            if n == 0 {
                break;
            }
            if c.y == top {
                if !extended {
                    break;
                }
                (c.x, c.y) = (right, bottom);
                n -= 1;
                continue;
            }
            if c.y == 0 {
                break;
            }
            let y = c.y;
            if !extended {
                let wrapped = self
                    .screen_mut()
                    .row_above_mut(y)
                    .is_some_and(|r| r.row.flags.contains(RowFlags::WRAPPED));
                if !wrapped {
                    break;
                }
            }
            let c = &mut self.screen_mut().cursor;
            (c.x, c.y) = (right, y - 1);
            n -= 1;
        }
    }

    /// CUF：右移，光标在右边距或它左边时停在右边距，否则停在屏幕右边。
    pub(crate) fn cursor_right(&mut self, n: u16) {
        let (cols, right) = (self.cols, self.right);
        let c = &mut self.screen_mut().cursor;
        let limit = if c.x <= right { right } else { cols - 1 };
        c.x = c.x.saturating_add(n.max(1)).min(limit);
        c.pending_wrap = false;
    }

    /// 绝对定位（从 0 开始）。DECOM 打开时行号相对滚动区、列号相对左右边距。
    pub(crate) fn goto(&mut self, x: u16, y: u16) {
        let rows = self.rows;
        let (y, max_y) = if self.modes.get(Mode::Origin) {
            (y.saturating_add(self.top), self.bottom)
        } else {
            (y, rows - 1)
        };
        let x = self.origin_col(x);
        let c = &mut self.screen_mut().cursor;
        c.x = x;
        c.y = y.min(max_y);
        c.pending_wrap = false;
    }

    pub(crate) fn goto_col(&mut self, x: u16) {
        let x = self.origin_col(x);
        let c = &mut self.screen_mut().cursor;
        c.x = x;
        c.pending_wrap = false;
    }

    /// 定位到的列：DECOM 打开时相对左边距、不超过右边距，否则不超过屏幕右边（libghostty 的
    /// setCursorPos）。
    fn origin_col(&self, x: u16) -> u16 {
        if self.modes.get(Mode::Origin) {
            x.saturating_add(self.left).min(self.right)
        } else {
            x.min(self.cols - 1)
        }
    }

    /// VPA、VPR：列不动。DECOM 打开时传给 `goto` 的是相对左边距的列号（xterm 的 CursorSet 加
    /// CursorCol）；libghostty 传的是绝对列号，有左边距时光标会右移（差异清单 origin-relative-moves）。
    pub(crate) fn goto_row(&mut self, y: u16) {
        self.goto(self.col_for_report(), y);
    }

    /// 当前列号，DECOM 打开时相对左边距（给 HPR、DSR 用）。
    pub(crate) fn col_for_report(&self) -> u16 {
        let x = self.screen().cursor.x;
        if self.modes.get(Mode::Origin) {
            x.saturating_sub(self.left)
        } else {
            x
        }
    }

    /// 当前行号，DECOM 打开时相对滚动区（给 VPR、DSR 用）。
    pub(crate) fn row_for_report(&self) -> u16 {
        let y = self.screen().cursor.y;
        if self.modes.get(Mode::Origin) {
            y.saturating_sub(self.top)
        } else {
            y
        }
    }

    /// CR：回到左边距。光标在左边距左边、又没开 DECOM 时回到第 0 列（libghostty 的 carriageReturn）。
    pub(crate) fn carriage_return(&mut self) {
        let left = self.left;
        // 没有左边距时（常见情况）不用看光标和 DECOM。
        let x = if left > 0 && self.screen().cursor.x < left && !self.modes.get(Mode::Origin) {
            0
        } else {
            left
        };
        let c = &mut self.screen_mut().cursor;
        c.x = x;
        c.pending_wrap = false;
    }

    /// BS：左移一格。处于 pending wrap 时也左移（光标此时在最后一列，和 libghostty、xterm 一致）。
    pub(crate) fn backspace(&mut self) {
        self.cursor_left(1);
    }

    /// LF / VT / FF：下移一行，到滚动区底部时滚动。LNM 打开时同时回车。
    pub(crate) fn linefeed(&mut self) {
        self.index();
        if self.modes.get(Mode::Newline) {
            self.carriage_return();
        }
    }

    /// IND：下移一行，到滚动区底部时滚动。光标在左右边距外面时在底部停住，不滚动。
    pub(crate) fn index(&mut self) {
        let (x, y) = (self.screen().cursor.x, self.screen().cursor.y);
        let (bottom, rows) = (self.bottom, self.rows);
        self.screen_mut().cursor.pending_wrap = false;
        if y == bottom {
            if self.full_width() || (self.left..=self.right).contains(&x) {
                self.scroll_up(1, true);
            }
        } else if y < rows - 1 {
            self.screen_mut().cursor.y += 1;
        }
        // 在提示符或输入区里换行、折行：新的光标行算提示符的续行。不少 shell 的续行不发 133;P;k=s，
        // libghostty 的 index 也这样补（用错了由 133;C 纠正，见 `osc_semantic`）。133;I 开始的输入区
        // 到这里就结束了，回到输出，新行不标。
        let screen = self.screen_mut();
        if screen.cursor.semantic != Semantic::Output {
            if screen.cursor.input_ends_at_eol {
                screen.cursor.set_semantic(Semantic::Output);
            } else {
                // 标记整个换掉：这一行原来如果是 133;A 的行（比如屏幕清过、光标回到那一行），也改成续行。
                let y = screen.cursor.y;
                let flags = &mut screen.row_mut(y).row.flags;
                flags.remove(RowFlags::PROMPT_ROWS);
                flags.insert(RowFlags::PROMPT_CONT);
            }
        }
    }

    /// RI：上移一行，到滚动区顶部时往下滚。光标在左右边距外面时在顶部停住，不滚动。往下滚的时候光标
    /// 没动，pending wrap 留着（libghostty 的 scrollDown 保存、恢复它），否则清掉。
    pub(crate) fn reverse_index(&mut self) {
        let (x, y) = (self.screen().cursor.x, self.screen().cursor.y);
        let top = self.top;
        if y == top && (self.left..=self.right).contains(&x) {
            self.scroll_down(1);
            return;
        }
        self.screen_mut().cursor.pending_wrap = false;
        if y != top && y > 0 {
            self.screen_mut().cursor.y -= 1;
        }
    }

    /// HT：到下一个 tab stop，最远到右边距；已经在右边距或它右边时不动（libghostty 的
    /// horizontalTab）。
    pub(crate) fn tab(&mut self, n: u16) {
        let right = self.right as usize;
        for _ in 0..n.max(1) {
            let x = self.screen().cursor.x as usize;
            if x >= right {
                break;
            }
            let next = (x + 1..right).find(|&i| self.tabs[i]).unwrap_or(right);
            self.screen_mut().cursor.x = next as u16;
        }
    }

    /// CBT：到上一个 tab stop，最远到第 0 列，DECOM 打开时到左边距（libghostty 的
    /// horizontalTabBack）。
    pub(crate) fn back_tab(&mut self, n: u16) {
        let lim = if self.modes.get(Mode::Origin) {
            self.left as usize
        } else {
            0
        };
        for _ in 0..n.max(1) {
            let x = self.screen().cursor.x as usize;
            let prev = if x > lim {
                (lim..x).rev().find(|&i| self.tabs[i]).unwrap_or(lim)
            } else {
                x
            };
            let c = &mut self.screen_mut().cursor;
            c.x = prev as u16;
            c.pending_wrap = false;
        }
    }

    // ---------------------------------------------------------------- 滚动

    /// 滚动区内容上移 `n` 行，底部补空行。`keep_wrap` 见 `rotate_rows`。
    ///
    /// 滚动区从第 0 行开始时，移出去的行进 scrollback：整屏的话整个活动区上移；不到最后一行的话
    /// （底部有固定状态栏的程序），滚动区下面的行原地不动，空行补在滚动区底部。没有 scrollback 时
    /// （alt screen，或上限是 0）只有整屏走这条路，其他情况原地转动滚动区。这些都跟 libghostty 的
    /// index / scrollUp（cursorScrollAbove）。
    ///
    /// 有左右边距时只搬边距之间的格子，不进 scrollback（见 `shift_cols`）。
    pub(crate) fn scroll_up(&mut self, n: u16, keep_wrap: bool) {
        let (top, bottom, rows) = (self.top, self.bottom, self.rows);
        let n = n.min(bottom - top + 1);
        if n == 0 {
            return;
        }
        let blank = self.blank();
        if !self.full_width() {
            self.shift_cols(top, bottom, n as i32, blank);
            return;
        }
        let full = bottom == rows - 1;
        if top == 0 && (full || self.screen().pages.keeps_history()) {
            for _ in 0..n {
                let screen = self.screen_mut();
                screen.pages.push_row();
                // 整个活动区上移了一行，快照报 scroll。超过一屏快照就整份重写，计数饱和即可。
                screen.scrolled = screen.scrolled.saturating_add(1).min(rows as i32);
                if !full {
                    // 新行在活动区最后一行：滚动区下面的行往下转一行回到原位，新行转到滚动区底部。
                    // 和上移后的旧画面比，变了的就是这几行，`rotate_rows` 把它们标脏。
                    self.rotate_rows(bottom, rows - 1, -1, blank, true);
                } else if !blank.is_blank() {
                    let cols = screen.pages.cols() as usize;
                    screen.row_mut(rows - 1).fill(0, cols, blank);
                }
            }
            self.screen_mut().pen_changed();
        } else {
            self.rotate_rows(top, bottom, n as i32, blank, keep_wrap);
        }
    }

    /// 滚动区内容下移 `n` 行，顶部补空行。不涉及 scrollback。
    pub(crate) fn scroll_down(&mut self, n: u16) {
        let (top, bottom) = (self.top, self.bottom);
        let n = n.min(bottom - top + 1);
        if n == 0 {
            return;
        }
        let blank = self.blank();
        self.shift_rows(top, bottom, -(n as i32), blank);
    }

    /// 滚动区里 `[top, bottom]` 的内容上移 `n` 行（n < 0 为下移），空出来的用 `blank` 补。没有左右
    /// 边距时整行搬（`rotate_rows`），有的话只搬边距之间的格子（`shift_cols`）。
    fn shift_rows(&mut self, top: u16, bottom: u16, n: i32, blank: Cell) {
        if self.full_width() {
            self.rotate_rows(top, bottom, n, blank, false);
        } else {
            self.shift_cols(top, bottom, n, blank);
        }
    }

    /// 有左右边距时的 `rotate_rows`：`[top, bottom]` 这几行只有 `[left, right]` 这几列的格子上移 `n`
    /// 行（n < 0 为下移），空出来的格子用 `blank` 补。行本身不动，软换行、提示符这些行的标记都留着
    /// （libghostty insertLines / deleteLines 的 left_right 分支）。
    ///
    /// 搬之前每一行先照 libghostty 的 rowWillBeShifted 处理边界：被左边距或右边距切成两半的宽字符，
    /// 两半都改成空的窄格（样式留着）；右边距在最后一列、或者左边距在第 0、1 列时，行尾的 spacer head
    /// 改成窄格（它对应的宽字符会被搬走或者清掉）。
    ///
    /// 选区碰到被搬的格子就清掉（差异清单 decslrm-selection）。kitty 图片不跟着动：摆放按行记，
    /// 行没有动（sotty-vt.md §9 第 10 项，局部滚动区里本来就不调整）。
    fn shift_cols(&mut self, top: u16, bottom: u16, n: i32, blank: Cell) {
        let (cols, left, right) = (self.cols_usize(), self.left as usize, self.right as usize);
        let (stable_top, stable_bottom) = (self.active_stable(top), self.active_stable(bottom));
        self.clip_selection(stable_top, stable_bottom, self.left, self.right);
        let screen = self.screen_mut();
        let (a, b) = (screen.row_index(top), screen.row_index(bottom) + 1);
        let tail = screen.pages.tail_mut();
        for i in a..b {
            let mut r = tail.row_mut(i);
            if (right == cols - 1 || left < 2) && r.cells[cols - 1].wide() == Wide::SpacerHead {
                r.cells[cols - 1].set_wide(Wide::Narrow);
            }
            if r.cells[left].wide() == Wide::SpacerTail {
                empty_half(&mut r, left - 1);
                empty_half(&mut r, left);
            }
            if r.cells[right].wide() == Wide::Wide {
                empty_half(&mut r, right);
                empty_half(&mut r, right + 1);
            }
            r.row.flags.insert(RowFlags::DIRTY);
        }
        let k = (n.unsigned_abs() as usize).min(b - a);
        if n > 0 {
            for i in a..b - k {
                tail.move_cells(i + k, i, left, right + 1);
            }
        } else {
            for i in (a + k..b).rev() {
                tail.move_cells(i - k, i, left, right + 1);
            }
        }
        let cleared = if n > 0 { b - k..b } else { a..a + k };
        for i in cleared {
            tail.row_mut(i).fill(left, right + 1, blank);
        }
    }

    /// `[top, bottom]` 里的行上移 `n` 行（n < 0 为下移），空出来的行清空。只换行元数据。
    ///
    /// 挪过的行默认不再是软换行或续行，行尾的 spacer head 改成窄格（libghostty 的 insertLines /
    /// deleteLines 在整行宽的滚动区里这样做，见它的 rowWillBeShifted；SU、SD、RI、IL、DL 都走它们）；
    /// `keep_wrap` 时都保留，是 LF 到滚动区底部的情况（libghostty 的 cursorScrollRegionUp 只重置补出来
    /// 的空行）。滚动区上面那一行的 WRAPPED 都不动。
    fn rotate_rows(&mut self, top: u16, bottom: u16, n: i32, blank: Cell, keep_wrap: bool) {
        let (stable_top, stable_bottom) = (self.active_stable(top), self.active_stable(bottom));
        self.rotate_selection(stable_top, stable_bottom, n);
        // LF 到滚动区底部时，libghostty 把区内的跟踪点跟着内容上移，顶行上的挪到滚动区上面那一行，
        // 在页的第一行上的只把列归零（cursorScrollRegionUp，Screen.zig:1397-1403），sotty 不知道它的页怎么分，
        // 只在整个屏幕的第一行上这样做（sotty-vt.md §9 第 11 项）；IL、DL、SU、SD 只换行、
        // 不动跟踪点。视口 pin 是跟踪点，回到底部后也留在原处，之后 reflow 时它所在的行至少写一格。
        if keep_wrap && n > 0 && !self.alt_active {
            let first = self.primary.pages.first_stable();
            let pin = &mut self.primary.viewport_pin;
            for _ in 0..n {
                if !(stable_top..=stable_bottom).contains(&pin.row) {
                    break;
                }
                if pin.row == first {
                    pin.col = 0;
                    break;
                }
                pin.row -= 1;
            }
        }
        let cols = self.cols_usize();
        let screen = self.screen_mut();
        let (a, b) = (screen.row_index(top), screen.row_index(bottom) + 1);
        let tail = screen.pages.tail_mut();
        let k = n.unsigned_abs() as usize;
        if n > 0 {
            tail.rows[a..b].rotate_left(k);
        } else {
            tail.rows[a..b].rotate_right(k);
        }
        let cleared = if n > 0 { b - k..b } else { a..a + k };
        for i in cleared {
            tail.clear_row(i);
            if !blank.is_blank() {
                tail.row_mut(i).fill(0, cols, blank);
            }
        }
        for i in a..b {
            let r = tail.row_mut(i);
            r.row.flags.insert(RowFlags::DIRTY);
            if !keep_wrap {
                r.row.flags.remove(RowFlags::WRAPPED);
                r.row.flags.remove(RowFlags::WRAP_CONT);
                if r.cells[cols - 1].wide() == Wide::SpacerHead {
                    r.cells[cols - 1].set_wide(Wide::Narrow);
                }
            }
        }
    }

    /// SU（CSI S）：和到达底部的 LF 一样处理。
    pub(crate) fn scroll_up_cmd(&mut self, n: u16) {
        self.scroll_up(n.max(1), false);
    }

    pub(crate) fn scroll_down_cmd(&mut self, n: u16) {
        self.scroll_down(n.max(1));
    }

    /// IL：在光标行插入 `n` 个空行（只在滚动区和左右边距内），光标回到左边距。
    pub(crate) fn insert_lines(&mut self, n: u16) {
        if let Some((y, n)) = self.lines_at_cursor(n) {
            let blank = self.blank();
            self.shift_rows(y, self.bottom, -n, blank);
            self.cursor_to_left_margin();
        }
    }

    /// DL：删除光标行起的 `n` 行，下面的行上移（只在滚动区和左右边距内），光标回到左边距。
    pub(crate) fn delete_lines(&mut self, n: u16) {
        if let Some((y, n)) = self.lines_at_cursor(n) {
            let blank = self.blank();
            self.shift_rows(y, self.bottom, n, blank);
            self.cursor_to_left_margin();
        }
    }

    /// IL、DL 动哪几行：光标行和要动的行数（不超过光标到滚动区底部）。光标在滚动区或左右边距外面时
    /// 什么都不做，返回 None。
    fn lines_at_cursor(&self, n: u16) -> Option<(u16, i32)> {
        let c = self.screen().cursor;
        if c.y < self.top || c.y > self.bottom || c.x < self.left || c.x > self.right {
            return None;
        }
        Some((c.y, n.max(1).min(self.bottom - c.y + 1) as i32))
    }

    fn cursor_to_left_margin(&mut self) {
        let left = self.left;
        let c = &mut self.screen_mut().cursor;
        c.x = left;
        c.pending_wrap = false;
    }

    // ---------------------------------------------------------------- 擦除和插入

    /// EL；`selective` 是 DECSEL（`CSI ? K`）。按要不要跳过受保护的格子分成两份（const 泛型），
    /// 不看保护的那份里没有保护的分支。
    pub(crate) fn erase_line(&mut self, mode: Erase, selective: bool) {
        if self.screen().erase_skips_protected(selective) {
            self.erase_line_impl::<true>(mode);
        } else {
            self.erase_line_impl::<false>(mode);
        }
    }

    fn erase_line_impl<const PROTECT: bool>(&mut self, mode: Erase) {
        let cols = self.cols_usize();
        let blank = self.blank();
        let screen = self.screen_mut();
        let (x, y) = (screen.cursor.x as usize, screen.cursor.y);
        screen.cursor.pending_wrap = false;
        let mut r = screen.row_mut(y);
        match mode {
            Erase::Below => {
                let from = if r.cells[x].wide() == Wide::SpacerTail {
                    x - 1
                } else {
                    x
                };
                r.erase(from, cols, blank, PROTECT);
                self.reset_wrap(y);
            }
            Erase::Above => {
                let to = if r.cells[x].wide() == Wide::Wide {
                    x + 2
                } else {
                    x + 1
                };
                r.erase(0, to.min(cols), blank, PROTECT);
            }
            Erase::All | Erase::Scrollback => {
                r.erase(0, cols, blank, PROTECT);
                self.reset_wrap(y);
            }
        }
    }

    /// ED；`selective` 是 DECSED（`CSI ? J`）。ED 3 不看保护。同 [`Self::erase_line`] 分成两份。
    pub(crate) fn erase_display(&mut self, mode: Erase, selective: bool) {
        if self.screen().erase_skips_protected(selective) {
            self.erase_display_impl::<true>(mode);
        } else {
            self.erase_display_impl::<false>(mode);
        }
    }

    fn erase_display_impl<const PROTECT: bool>(&mut self, mode: Erase) {
        let (cols, rows) = (self.cols_usize(), self.rows);
        let blank = self.blank();
        match mode {
            Erase::Below => {
                self.erase_line_impl::<PROTECT>(Erase::Below);
                let y = self.screen().cursor.y;
                for row in y + 1..rows {
                    self.clear_screen_row(row, cols, blank, PROTECT);
                }
            }
            Erase::Above => {
                self.erase_line_impl::<PROTECT>(Erase::Above);
                let y = self.screen().cursor.y;
                for row in 0..y {
                    self.clear_screen_row(row, cols, blank, PROTECT);
                }
            }
            Erase::All => {
                // 主屏上最后一个有文字的行是 OSC 133 提示符（或它的续行）时，先把屏幕内容推进 scrollback
                // 再清屏：在提示符下按 ^L 不丢输出（libghostty 的做法，见差异清单 ed2-scrollback）。
                // ED 3 之后还没写过字（`clear` 发的 ESC[3J ESC[H ESC[2J）就不推：程序刚清掉
                // scrollback，再推进去违背本意（差异清单 ed2-after-ed3）。
                let push = if !self.alt_active && self.ends_at_prompt() {
                    self.last_nonempty_row()
                } else {
                    None
                };
                if push.is_some() && self.scrollback_erased {
                    self.ed2_after_ed3_hits += 1;
                }
                if let Some(last) = push
                    && (!self.scrollback_erased || self.ed2_after_ed3_pushes)
                {
                    let (top, bottom, left, right) = (self.top, self.bottom, self.left, self.right);
                    let c = self.screen().cursor;
                    (self.top, self.bottom) = (0, rows - 1);
                    self.set_lr(0, self.cols - 1);
                    self.scroll_up(last + 1, true);
                    (self.top, self.bottom) = (top, bottom);
                    self.set_lr(left, right);
                    // 光标跟着内容一起上移；移出屏幕顶部的话停在左上角。
                    let cursor = &mut self.screen_mut().cursor;
                    match c.y.checked_sub(last + 1) {
                        Some(y) => cursor.y = y,
                        None => (cursor.x, cursor.y) = (0, 0),
                    }
                }
                self.clear_active(blank, PROTECT);
            }
            Erase::Scrollback => {
                let (alt, cell_px) = (self.alt_active, self.cell_px);
                let pages = &self.screen().pages;
                let (scrollback, first) = (pages.keeps_history(), pages.first_stable());
                let top = self.active_stable(0);
                self.graphics.prune(alt, scrollback, first, cell_px);
                self.graphics.clear_history(alt, scrollback, top);
                self.screen_mut().pages.clear_history();
                if !alt {
                    self.viewport = super::Viewport::Active;
                    self.scrollback_erased = true;
                }
                self.full_damage = true;
            }
        }
    }

    /// 清空整个活动区，光标不动；`protect` 时受保护的格子留着。
    fn clear_active(&mut self, blank: Cell, protect: bool) {
        let cols = self.cols_usize();
        for row in 0..self.rows {
            self.clear_screen_row(row, cols, blank, protect);
        }
        self.screen_mut().cursor.pending_wrap = false;
        // 清屏连同屏幕上的图片摆放一起清掉（推进 scrollback 的那部分保留），
        // 再删掉没有摆放的图片。
        let top = self.active_stable(0);
        let (alt, cell_px) = (self.alt_active, self.cell_px);
        self.graphics.clear_screen(alt, top, cell_px);
    }

    /// 光标在不在提示符上，照 libghostty 的 `cursorIsAtPrompt`：alt screen 上总是否；光标行有提示符
    /// 标记（133;A 的行或续行），或者光标的语义区是提示符或输入，就算在。
    pub(crate) fn cursor_at_prompt(&self) -> bool {
        if self.alt_active {
            return false;
        }
        let screen = self.screen();
        let c = screen.cursor;
        let row = screen.pages.tail().rows[screen.row_index(c.y)];
        c.semantic != Semantic::Output || row.flags.intersects(RowFlags::PROMPT_ROWS)
    }

    /// ⌘K（宿主调用，不是控制序列），照 libghostty 的 `Termio.clearScreen`。alt screen 上不动；
    /// 否则清掉选区和 scrollback，再看光标：在提示符或输入区就整屏清空，由宿主让 shell 重画
    /// 提示符；不在就删掉光标行以上的行，光标行成为第 0 行，并删掉全部 kitty 图片。
    pub(crate) fn clear_to_start(&mut self) -> ClearOutcome {
        if self.alt_active {
            return ClearOutcome::Ignored;
        }
        self.selection = None;
        self.erase_display(Erase::Scrollback, false);
        let c = self.screen().cursor;
        if self.cursor_at_prompt() {
            // 不走 ED 2 的提示符启发式，那会把屏幕推进刚清空的 scrollback（差异清单
            // clear-to-start-at-prompt）。保护照 ED 2 的规则（libghostty 这里调 eraseDisplay）。
            let blank = self.blank();
            let protect = self.screen().erase_skips_protected(false);
            self.clear_active(blank, protect);
            return ClearOutcome::ClearedAtPrompt;
        }
        // 先删图再删行：光标行以上的行里锚着的摆放要连同图片一起删掉。反过来的话，删行时那些摆放
        // 先被当成 scrollback 里的摆放删掉，图片留下来成了没摆放的图（libghostty 删行时把这些摆放
        // 挪到第 0 行，随后的 d=A 照样删得到）。
        let alt = self.alt_active;
        self.graphics.delete_all(alt);
        if c.y > 0 {
            // 光标行以上的行推进 scrollback 再清掉 scrollback，就是把它们删了；底部补默认空行。
            let screen = self.screen_mut();
            for _ in 0..c.y {
                screen.pages.push_row();
            }
            screen.pen_changed();
            screen.cursor.y = 0;
            self.erase_display(Erase::Scrollback, false);
        }
        self.full_damage = true;
        ClearOutcome::Cleared
    }

    /// 活动区第 `y` 行的稳定编号。
    pub(crate) fn active_stable(&self, y: u16) -> u64 {
        let pages = &self.screen().pages;
        pages.first_stable() + (pages.history() + y as usize) as u64
    }

    /// 从活动区底部往上，先碰到带提示符标记的行，还是先碰到有文字的行（libghostty eraseDisplay 的
    /// 判断：没有文字的行跳过，带标记的空行也算提示符）。
    fn ends_at_prompt(&self) -> bool {
        let screen = self.screen();
        let tail = screen.pages.tail();
        for y in (0..self.rows).rev() {
            let row = tail.rows[screen.row_index(y)];
            if row.flags.intersects(RowFlags::PROMPT_ROWS) {
                return true;
            }
            if tail.cells(&row)[..row.len()].iter().any(|c| c.has_text()) {
                return false;
            }
        }
        false
    }

    /// 活动区里最后一个不空的行（`Cell::is_empty`：只有背景色的格子、宽字符的占位格也算不空）。
    fn last_nonempty_row(&self) -> Option<u16> {
        let screen = self.screen();
        let tail = screen.pages.tail();
        (0..self.rows).rev().find(|&y| {
            let row = tail.rows[screen.row_index(y)];
            tail.cells(&row)[..row.len()].iter().any(|c| !c.is_empty())
        })
    }

    fn clear_screen_row(&mut self, y: u16, cols: usize, blank: Cell, protect: bool) {
        if protect {
            // 只清没受保护的格子，行的属性（软换行、续行、提示符标记）都留着（libghostty 的 clearRows）。
            self.screen_mut()
                .row_mut(y)
                .fill_unprotected(0, cols, blank);
            return;
        }
        let screen = self.screen_mut();
        let i = screen.row_index(y);
        let tail = screen.pages.tail_mut();
        tail.clear_row(i);
        if !blank.is_blank() {
            tail.row_mut(i).fill(0, cols, blank);
        }
    }

    /// ECH：从光标起擦掉 `n` 格，不移动光标。
    pub(crate) fn erase_chars(&mut self, n: u16) {
        let cols = self.cols_usize();
        let blank = self.blank();
        let screen = self.screen_mut();
        let (x, y) = (screen.cursor.x as usize, screen.cursor.y);
        screen.cursor.pending_wrap = false;
        // ECH 只在最近一次打开保护用的是 SPA 时跳过受保护的格子，没有 DECSEL 那样的变体。
        let protect = screen.protection == Protection::Iso;
        self.split_wrapped_wide(x, y, blank);
        let mut r = self.screen_mut().row_mut(y);
        let mut from = x;
        let mut to = (x + n.max(1) as usize).min(cols);
        if r.cells[from].wide() == Wide::SpacerTail {
            if protect {
                // 起点切开的宽字符整个清掉，受保护也一样（libghostty 先 splitCellBoundary，不看保护）。
                r.fill(from - 1, from + 1, blank);
            } else {
                from -= 1;
            }
        }
        if to < cols && r.cells[to].wide() == Wide::SpacerTail {
            to += 1;
        }
        r.erase(from, to, blank, protect);
        // 擦掉的格子不再接到下一行（libghostty 的 eraseChars 也调 cursorResetWrap）。
        self.reset_wrap(y);
    }

    /// DCH、ECH 从第 `x` 列（0 或 1）动第 `y` 行，而行首是从上一行折下来的宽字符（本行是续行）时，
    /// 上一行行尾的 spacer head 用 `blank` 清掉（libghostty 的 splitCellBoundary）。第 0 行的上一行在
    /// scrollback 里，libghostty 的 `page_pin.up(1)` 也会走到那里。
    fn split_wrapped_wide(&mut self, x: usize, y: u16, blank: Cell) {
        let cols = self.cols_usize();
        let screen = self.screen_mut();
        let r = screen.row_mut(y);
        if x > 1 || !r.row.flags.contains(RowFlags::WRAP_CONT) || r.cells[0].wide() != Wide::Wide {
            return;
        }
        if let Some(mut prev) = screen.row_above_mut(y)
            && prev.cells[cols - 1].wide() == Wide::SpacerHead
        {
            prev.set(cols - 1, blank);
            prev.row.flags.insert(RowFlags::DIRTY);
        }
    }

    /// ICH：在光标处插入 `n` 个空格，右边到右边距的内容右移（移出右边距的丢掉）。光标在左右边距外面
    /// 时不动（libghostty 的 insertBlanks）。
    pub(crate) fn insert_chars(&mut self, n: u16) {
        let (cols, left, right) = (self.cols_usize(), self.left, self.right);
        let end = right as usize + 1;
        let blank = self.blank();
        let screen = self.screen_mut();
        let (x, y) = (screen.cursor.x, screen.cursor.y);
        screen.cursor.pending_wrap = false;
        if x < left || x > right {
            return;
        }
        let x = x as usize;
        let mut r = screen.row_mut(y);
        // 光标在宽字符的右半格上才拆开它；在首格上时整个字符往右挪（libghostty 的 insertBlanks）。
        split_wide_at(&mut r, x, blank);
        // 右边距上的宽字符，右半格在边距外面，挪动或者清掉都会落单，先整个清掉。
        if end < cols && r.cells[end - 1].wide() == Wide::Wide {
            r.set(end - 1, blank);
            r.set(end, blank);
        }
        r.shift_right(x, end, n.max(1) as usize, blank);
        repair_wide(&mut r, end - 1, end, blank);
    }

    /// DCH。删除区间的两条边界和行尾照 libghostty 的 `splitCellBoundary` 处理：只拆开会被切成
    /// 两半的宽字符（边界落在它的后半格上）。原先边界上的宽字符首格也会被清掉，`a中\r\e[P` 删掉
    /// `a` 之后 `中` 跟着没了（复查发现，readline、zsh 在中文前面删字符都会碰到）。
    ///
    /// 有左右边距时只动光标到右边距这一段。光标在边距外面时什么都不做，pending wrap 也留着
    /// （libghostty 的 deleteChars 在清它之前就返回了；ICH 不一样，先清）。
    pub(crate) fn delete_chars(&mut self, n: u16) {
        let (cols, left, right) = (self.cols_usize(), self.left, self.right);
        let end = right as usize + 1;
        let blank = self.blank();
        let screen = self.screen_mut();
        let (x, y) = (screen.cursor.x, screen.cursor.y);
        if x < left || x > right {
            return;
        }
        screen.cursor.pending_wrap = false;
        let x = x as usize;
        let n = (n.max(1) as usize).min(end - x);
        self.split_wrapped_wide(x, y, blank);
        let screen = self.screen_mut();
        let mut r = screen.row_mut(y);
        split_wide_at(&mut r, x, blank);
        split_wide_at(&mut r, x + n, blank);
        split_wide_at(&mut r, end, blank);
        // 软换行的行尾留着 spacer head 时也清掉，不然它会被挪到行中间。
        if r.row.flags.contains(RowFlags::WRAPPED) && r.cells[cols - 1].wide() == Wide::SpacerHead {
            r.set(cols - 1, blank);
        }
        r.shift_left(x, end, n, blank);
        // 这一行不再接到下一行（libghostty 的 deleteChars 也总是去掉软换行）。
        self.reset_wrap(y);
    }

    /// REP：把上一个打印的字符再打 `n` 次。
    ///
    /// 超过一屏的格子数时，多出来的部分只按一行能放几个这个字符取余：写满一屏之后光标已经在滚动区
    /// 底部，再写整行只是把同样的行推进 scrollback，屏幕、光标和 pending wrap 都不变。不设上限时一段
    /// 小输入（`a ESC[65535b` 重复几千次）能长时间占着锁（差异清单 rep-cap）。整段交给 `put_str`，
    /// 走批量写入的快路径。
    pub(crate) fn repeat(&mut self, n: u16) {
        let Some(c) = self.preceding else { return };
        let (n, cap) = (n.max(1) as usize, self.cols as usize * self.rows as usize);
        let n = if n > cap {
            let per_row = (self.cols as usize / char_width(c).max(1)).max(1);
            cap + (n - cap) % per_row
        } else {
            n
        };
        let mut buf = String::with_capacity(n * c.len_utf8());
        buf.extend(std::iter::repeat_n(c, n));
        self.put_str(&buf);
    }

    /// DECALN：整屏填 E，光标回原点，滚动区和左右边距复位，关掉 DECOM。SGR 属性清掉、前景和背景色留着
    /// （xterm 的 resetRendition 和 libghostty 的 decaln 一样）。E 用这个样式，照 libghostty；xterm 填的 E
    /// 是默认色、不带属性（`ScrnFillRectangle` 的 keepColors 是 False）。
    pub(crate) fn screen_alignment(&mut self) {
        let (cols, rows) = (self.cols_usize(), self.rows);
        self.top = 0;
        self.bottom = rows - 1;
        self.set_lr(0, self.cols - 1);
        self.modes.set(Mode::Origin, false);
        let screen = self.screen_mut();
        let pen = screen.cursor.pen;
        screen.cursor.pen = crate::storage::Style {
            fg: pen.fg,
            bg: pen.bg,
            ..Default::default()
        };
        screen.pen_changed();
        let e = Cell::new('E', Wide::Narrow, screen.pen_id());
        for y in 0..rows {
            let mut r = screen.row_mut(y);
            r.fill(0, cols, Cell::BLANK);
            for x in 0..cols {
                r.set(x, e);
            }
            r.row.flags.remove(RowFlags::WRAPPED);
        }
        screen.cursor.x = 0;
        screen.cursor.y = 0;
        screen.cursor.pending_wrap = false;
    }
}

/// 在 `x` 写一个宽度为 1 或 2 的字符（会处理被盖掉一半的宽字符），挂上超链接。
#[inline]
fn write_char(
    r: &mut RowMut<'_>,
    x: usize,
    c: char,
    width: usize,
    tmpl: Cell,
    blank: Cell,
    link: Option<u32>,
) {
    if c == crate::graphics::placeholder::PLACEHOLDER {
        r.row.flags.insert(RowFlags::PLACEHOLDER);
    }
    // 快路径（中日韩文本几乎都走这里）：行里没有旁表数据，要覆盖的格子左边不是宽字符的右半格、
    // 右边也不是宽字符的左半格，就没有别的格子要清，直接写。
    let end = x + width;
    if !r.has_side()
        && end <= r.cells.len()
        && r.cells[x].wide() != Wide::SpacerTail
        && r.cells[end - 1].wide() != Wide::Wide
    {
        if width == 2 {
            r.cells[x] = tmpl.with_char(c, Wide::Wide);
            r.cells[x + 1] = tmpl.with_char('\0', Wide::SpacerTail);
        } else {
            r.cells[x] = tmpl.with_char(c, Wide::Narrow);
        }
        r.extend_len(end);
        if let Some(id) = link {
            for col in x..end {
                r.set_link(col, id);
            }
        }
        return;
    }
    clear_wide_at(r, x, blank);
    if width == 2 {
        clear_wide_at(r, x + 1, blank);
        r.set(x, tmpl.with_char(c, Wide::Wide));
        r.set(x + 1, tmpl.with_char('\0', Wide::SpacerTail));
        if let Some(id) = link {
            r.set_link(x, id);
            r.set_link(x + 1, id);
        }
    } else {
        r.set(x, tmpl.with_char(c, Wide::Narrow));
        if let Some(id) = link {
            r.set_link(x, id);
        }
    }
}

/// 左右边距把宽字符切成两半时，第 `x` 格（其中一半）改成空的窄格，样式留着（libghostty
/// rowWillBeShifted 只清码点和宽窄标记）。超链接也去掉：空格子上的链接点不到（libghostty 留着，差异
/// 清单 `margin-split-wide-drops-link`）。
fn empty_half(r: &mut RowMut<'_>, x: usize) {
    let mut cell = r.cells[x].with_char('\0', Wide::Narrow);
    cell.set_link_bit(false);
    r.set(x, cell);
}

/// 第 `x` 格是宽字符的后半格时，`x` 左边的边界会把它切成两半：整个清掉（带当前背景色）。
fn split_wide_at(r: &mut RowMut<'_>, x: usize, blank: Cell) {
    if x > 0 && x < r.cells.len() && r.cells[x].wide() == Wide::SpacerTail {
        r.set(x - 1, blank);
        r.set(x, blank);
    }
}

/// 要往 `x` 写东西之前：如果它是宽字符的一半，把另一半清成 `blank`（带当前背景色；libghostty 的
/// writeCell 用 `blankCell` 清）。`x` 本身马上会被覆盖。
#[inline]
fn clear_wide_at(r: &mut RowMut<'_>, x: usize, blank: Cell) {
    if x >= r.cells.len() {
        return;
    }
    match r.cells[x].wide() {
        Wide::Wide => {
            if x + 1 < r.cells.len() {
                r.set(x + 1, blank);
            }
            r.set(x, Cell::BLANK);
        }
        Wide::SpacerTail if x > 0 => {
            r.set(x - 1, blank);
            r.set(x, Cell::BLANK);
        }
        _ => {}
    }
}

/// `[from, to)` 里落单的宽字符半格换成 `blank`（插入删除之后用；libghostty 用光标的背景色清格子）。
fn repair_wide(r: &mut RowMut<'_>, from: usize, to: usize, blank: Cell) {
    let cols = r.cells.len();
    for x in from..to.min(cols) {
        match r.cells[x].wide() {
            Wide::Wide if x + 1 >= cols || r.cells[x + 1].wide() != Wide::SpacerTail => {
                r.set(x, blank)
            }
            Wide::SpacerTail if x == 0 || r.cells[x - 1].wide() != Wide::Wide => r.set(x, blank),
            _ => {}
        }
    }
}

/// mode 2027：前一格是可打印 ASCII 时，后面接上属性为 `pn` 的码点是否一定断开。可打印 ASCII 的
/// GCB 都是 Other、没有 InCB（测试 `printable_ascii_props`），和 `single_breaks_before` 的前一格
/// 条件一致。
#[inline]
fn single_breaks_ascii(pn: unicode::Props) -> bool {
    unicode::single_breaks_before(unicode::props(' '), pn)
}

/// mode 2027：刚写下的单码点 cluster（属性为 `pc`）后面接上属性为 `pn` 的码点时，是不是同一个
/// cluster。批量写入时每个字符都要判断一次，大多数情况（CJK、大部分符号）不进断字状态机就能确定
/// 断开，见 `unicode::single_breaks_before`。
#[inline]
fn joins_single(pc: unicode::Props, pn: unicode::Props) -> bool {
    if unicode::single_breaks_before(pc, pn) {
        return false;
    }
    !unicode::is_break(&mut unicode::BreakState::start(pc), pc, pn)
}

/// mode 2027：活动区第 `row` 行第 `col` 格的 cluster 截至最后一个码点的断字上下文（见
/// `State::extend_cluster`）。
#[derive(Clone, Copy)]
struct ClusterTail {
    row: u16,
    col: usize,
    state: unicode::BreakState,
    /// cluster 最后一个码点的属性。
    last: unicode::Props,
}

/// 在第 0、1 列写一个 `width` 格的字符，会不会拆掉从上一行折下来的宽字符（这时上一行行尾的
/// spacer head 要改成窄格）。照 libghostty `printCell` 的条件：窄字盖住宽字符首格，任何字盖住
/// 尾格，或者宽字符的右半格落在第 1 列的宽字符首格上；换成另一个同样宽的字符时结构不变，不算。
/// libghostty 不看上一行是不是软换行，也只看活动区里的上一行，调用方只在 `y > 0` 时调用。
fn breaks_wrapped_wide(r: &RowMut<'_>, x: usize, width: usize) -> bool {
    let cols = r.cells.len();
    match r.cells[x].wide() {
        Wide::Wide => width == 1 && x + 1 < cols,
        Wide::SpacerTail => true,
        _ => width == 2 && x == 0 && cols > 2 && r.cells[1].wide() == Wide::Wide,
    }
}

/// 一个字符占几格。Latin-1 一律 1 格（和 libghostty 一致）。
#[inline]
pub(super) fn char_width(c: char) -> usize {
    if (c as u32) <= 0xff {
        1
    } else {
        unicode::width(c) as usize
    }
}

/// 快路径能直接写的字节：可打印 ASCII，不含 DEL。
#[inline]
fn is_plain_ascii(b: u8) -> bool {
    (0x20..0x7f).contains(&b)
}
