//! 从普通文字里认出网址和文件路径（`docs/design/url-detect.md`）。
//!
//! 读的是 pane 自己的渲染快照，不碰内核锁，也不碰文件系统：路径只按扩展名认，不 stat（§1.4，碰到
//! `~/Documents` 下的路径会弹权限框）。[`LinkCache`] 按快照的 damage 增量更新，只重算变了的行所在的
//! 那一组（软换行连起来的，加上路径的硬换行接起来的）。

use kelp_core::{Cell, CellFlags, RenderSnapshot, Row, RowFlags, ViewPoint};

/// 认出来的是什么，决定打开时走哪条路。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkKind {
    /// `http://`、`https://`、`file://` 网址。
    Url,
    /// 以 `/` 或 `~/` 开头、以 [`OPEN_EXTENSIONS`] 里的扩展名结尾的路径。
    Path,
}

/// [`scan`] 的结果：`text` 里的字节范围。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub start: usize,
    pub end: usize,
    pub kind: LinkKind,
}

/// 认出来的一个链接在视口某一行里的一段：列 `start_col..=end_col`。跨行的链接每行一段，几段共用
/// 一个 `id`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    pub row: u16,
    pub start_col: u16,
    pub end_col: u16,
    pub id: u32,
    pub kind: LinkKind,
    /// 整个链接的文字的散列：重算以后位置、种类、文字都没变才沿用原来的 id
    pub hash: u64,
}

/// 指针下认出来的链接，给悬停、状态栏、菜单和打开用（`pane::HoveredLink::Detected`）
#[derive(Clone, PartialEq, Eq)]
pub struct DetectedLink {
    /// [`LinkSpan::id`]：渲染端按它画悬停的下划线，悬停换没换也比它
    pub id: u32,
    pub kind: LinkKind,
    /// 网址，或者路径的原文（`~/`、`\ ` 不展开，打开时由 [`path_for_open`] 处理）
    pub target: std::sync::Arc<str>,
}

/// 路径和网址可能带用户名、项目名，Debug 不打原文，只打长度
impl std::fmt::Debug for DetectedLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { id, kind, target } = self;
        f.debug_struct("DetectedLink")
            .field("id", id)
            .field("kind", kind)
            .field("target_bytes", &target.len())
            .finish()
    }
}

/// 第 1 阶段认的路径扩展名（§8 P1）：图片、PDF、网页。⌘点击交给系统默认的 app。
pub const OPEN_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "heic", "heif", "svg", "bmp", "tif", "tiff", "avif",
    "ico", "pdf", "html", "htm",
];

const SCHEMES: &[&str] = &["https", "http", "file"];

/// 硬换行接起来的地方（§1.4）：只有路径能跨过它，网址到这里就停。
const JOIN: char = '\u{1}';
/// OSC 8 链接的格子：一律当停止字符，认出来的不会和 OSC 8 重叠。
const OSC8: char = '\u{0}';

fn is_stop(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(c, '<' | '>' | '"' | '`')
        // CJK 标点
        || ('\u{3000}'..='\u{303F}').contains(&c)
        // 全角标点
        || matches!(
            c,
            '\u{FF01}'..='\u{FF0F}' | '\u{FF1A}'..='\u{FF20}' | '\u{FF3B}'..='\u{FF40}' | '\u{FF5B}'..='\u{FF65}'
        )
        || matches!(c, '\u{2018}' | '\u{2019}' | '\u{201C}' | '\u{201D}' | '\u{2026}')
}

/// 路径开头前面可以是什么：行首另算。
fn path_boundary(c: char) -> bool {
    c == JOIN || matches!(c, '\'' | '"' | '(' | '[' | '{' | '<' | '=') || is_stop(c)
}

/// 以 [`OPEN_EXTENSIONS`] 里的扩展名结尾（大小写不论），点前面的文件名不能是空的。
pub fn has_open_extension(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty() && OPEN_EXTENSIONS.iter().any(|e| e.eq_ignore_ascii_case(ext))
}

/// 认出 `text` 里的网址和路径，按开头排好序写进 `out`。`paths` 为 false 时不认路径（远端会话）。
pub fn scan(text: &str, paths: bool, out: &mut Vec<Found>) {
    out.clear();
    scan_urls(text, out);
    if paths {
        let urls = out.len();
        scan_paths(text, out, urls);
        out.sort_by_key(|f| f.start);
    }
}

fn scan_urls(text: &str, out: &mut Vec<Found>) {
    let b = text.as_bytes();
    let mut from = 0;
    while let Some(p) = text[from..].find("://") {
        let i = from + p;
        let mut s = i;
        while s > 0 && b[s - 1].is_ascii_alphabetic() {
            s -= 1;
        }
        let scheme = &text[s..i];
        let ok = SCHEMES.iter().any(|k| k.eq_ignore_ascii_case(scheme))
            && (s == 0 || !(b[s - 1].is_ascii_alphanumeric() || b[s - 1] == b'_'));
        let body = i + 3;
        if !ok {
            from = body;
            continue;
        }
        let mut end = body;
        for (k, c) in text[body..].char_indices() {
            if is_stop(c) {
                break;
            }
            end = body + k + c.len_utf8();
        }
        let end = trim(text, body, end);
        if end > body {
            out.push(Found {
                start: s,
                end,
                kind: LinkKind::Url,
            });
        }
        from = end.max(body);
    }
}

fn scan_paths(text: &str, out: &mut Vec<Found>, urls: usize) {
    let mut prev: Option<char> = None;
    let mut iter = text.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        let starts = match c {
            '/' => true,
            '~' => text[i + 1..].starts_with('/'),
            _ => false,
        };
        let at_boundary = prev.is_none_or(path_boundary);
        prev = Some(c);
        if !starts || !at_boundary || out[..urls].iter().any(|u| (u.start..u.end).contains(&i)) {
            continue;
        }
        let quote = text[..i]
            .chars()
            .next_back()
            .filter(|q| matches!(q, '\'' | '"'));
        let Some(end) = quote
            .and_then(|q| quoted_path(text, i, q))
            .or_else(|| bare_path(text, i))
        else {
            continue;
        };
        out.push(Found {
            start: i,
            end,
            kind: LinkKind::Path,
        });
        // 接着从路径后面找。
        while iter.peek().is_some_and(|&(k, _)| k < end) {
            prev = iter.next().map(|(_, c)| c);
        }
    }
}

/// 引号里的路径：取到配对的引号为止，中间可以有空格；不能跨行，也不修末尾。
fn quoted_path(text: &str, start: usize, quote: char) -> Option<usize> {
    let rest = &text[start..];
    let close = rest.find(|c: char| c == quote || c.is_control())?;
    (rest[close..].starts_with(quote) && has_open_extension(&rest[..close]))
        .then_some(start + close)
}

/// 不带引号的路径：取到停止字符为止，`\ ` 算路径的一部分。到硬换行的地方还没以扩展名结尾，就跳过
/// 下一行开头接着取（§1.4）。修掉末尾的标点以后必须以扩展名结尾。
fn bare_path(text: &str, start: usize) -> Option<usize> {
    let mut end = start;
    let mut chars = text[start..].char_indices().peekable();
    while let Some((k, c)) = chars.next() {
        let at = start + k;
        if c == '\\' && chars.peek().is_some_and(|&(_, n)| n == ' ') {
            chars.next();
            end = at + 2;
            continue;
        }
        if c == JOIN {
            if has_open_extension(&text[start..trim(text, start, end)]) {
                break;
            }
            end = at + c.len_utf8();
            continue;
        }
        if is_stop(c) {
            break;
        }
        end = at + c.len_utf8();
    }
    let end = trim(text, start, end);
    let path = &text[start..end];
    // 停在硬换行上的（接起来也没有扩展名）最后一个字符是 JOIN，过不了扩展名的检查。
    has_open_extension(path).then_some(end)
}

/// 修掉末尾的标点，和比左括号多出来的右括号。
fn trim(text: &str, body: usize, mut end: usize) -> usize {
    loop {
        let Some(c) = text[body..end].chars().next_back() else {
            return end;
        };
        let drop = match c {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => true,
            ')' | ']' | '}' => {
                let open = match c {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                let s = &text[body..end];
                s.matches(c).count() > s.matches(open).count()
            }
            _ => false,
        };
        if !drop {
            return end;
        }
        end -= c.len_utf8();
    }
}

/// 打开时用的路径：`~/` 换成 `home`，`\ ` 换回空格。
pub fn path_for_open(text: &str, home: &std::path::Path) -> std::path::PathBuf {
    let text = text.replace("\\ ", " ");
    match text.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => std::path::PathBuf::from(text),
    }
}

fn text_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

fn blank(cell: &Cell) -> bool {
    (cell.ch == ' ' || cell.ch == '\0') && cell.extra == 0
}

fn skipped(cell: &Cell) -> bool {
    cell.flags
        .intersects(CellFlags::WIDE_SPACER | CellFlags::LEADING_WIDE_SPACER)
}

/// 第 `y` 行接到第 `y + 1` 行：软换行，或者可能是程序插的硬换行（这一行有字，下一行开头是空格、
/// 后面还有字）。硬换行到底接不接由 [`bare_path`] 决定。
fn joins_next(snap: &RenderSnapshot, y: usize) -> bool {
    let (Some(row), Some(next)) = (snap.rows.get(y), snap.rows.get(y + 1)) else {
        return false;
    };
    row.flags.contains(RowFlags::WRAPPED) || hard_join(row, next)
}

fn hard_join(row: &Row, next: &Row) -> bool {
    !row.flags.contains(RowFlags::WRAPPED)
        && row.cells.iter().any(|c| !blank(c))
        && next.cells.first().is_some_and(blank)
        && next.cells.iter().any(|c| !blank(c))
}

/// 一组行拼起来的文字，和每个字符所在的格子。
#[derive(Default)]
struct Unit {
    text: String,
    /// (字节位置, 行, 首列, 末列)；硬换行的标记 `row == u16::MAX`。
    chars: Vec<(usize, u16, u16, u16)>,
}

impl Unit {
    fn build(&mut self, snap: &RenderSnapshot, rows: std::ops::RangeInclusive<usize>) {
        self.text.clear();
        self.chars.clear();
        let last = *rows.end();
        for y in rows {
            let row = &snap.rows[y];
            let hard = y < last && hard_join(row, &snap.rows[y + 1]);
            let came_hard = y > 0 && self.text.ends_with(JOIN);
            // 硬换行：这一行只取到最后一个有字的格子，下一行跳过开头的空格。
            let end = if hard {
                row.cells
                    .iter()
                    .rposition(|c| !blank(c))
                    .map_or(0, |e| e + 1)
            } else {
                row.cells.len()
            };
            let begin = if came_hard {
                row.cells.iter().position(|c| !blank(c)).unwrap_or(end)
            } else {
                0
            };
            for (c, cell) in row.cells.iter().enumerate().take(end).skip(begin) {
                if skipped(cell) {
                    continue;
                }
                let last_col = if cell.flags.contains(CellFlags::WIDE) {
                    c as u16 + 1
                } else {
                    c as u16
                };
                self.chars
                    .push((self.text.len(), y as u16, c as u16, last_col));
                if row.extra(cell).is_some_and(|e| e.hyperlink.is_some()) {
                    self.text.push(OSC8);
                    continue;
                }
                match row.grapheme(cell) {
                    Some(g) => self.text.push_str(g),
                    None if cell.ch == '\0' => self.text.push(' '),
                    None => self.text.push(cell.ch),
                }
            }
            if hard {
                self.chars.push((self.text.len(), u16::MAX, 0, 0));
                self.text.push(JOIN);
            }
        }
    }

    /// 字节范围 `start..end` 落在哪几行的哪几列：每行一段。
    fn pieces(&self, start: usize, end: usize, mut piece: impl FnMut(u16, u16, u16)) {
        let a = self.chars.partition_point(|&(b, ..)| b < start);
        let b = self.chars.partition_point(|&(b, ..)| b < end);
        let mut cur: Option<(u16, u16, u16)> = None;
        for &(_, row, first, last) in &self.chars[a..b] {
            if row == u16::MAX {
                continue;
            }
            match &mut cur {
                Some((r, _, l)) if *r == row => *l = last,
                _ => {
                    if let Some((r, f, l)) = cur.take() {
                        piece(r, f, l);
                    }
                    cur = Some((row, first, last));
                }
            }
        }
        if let Some((r, f, l)) = cur {
            piece(r, f, l);
        }
    }
}

/// 视口里认出来的链接，每行一份，按快照的 damage 增量更新。是从快照算出来的派生状态：交接、恢复
/// 时不导出，导入以后第一次画时整份重算（§2.4）。
#[derive(Default)]
pub struct LinkCache {
    rows: Vec<Vec<LinkSpan>>,
    /// 上一次算的时候第 y 行和第 y + 1 行在同一组里。它们之后不再接着了，旧的那组也要整组重算。
    joined: Vec<bool>,
    paths: bool,
    next_id: u32,
    unit: Unit,
    found: Vec<Found>,
    scanned: usize,
}

impl LinkCache {
    /// 吸收快照的 damage（在渲染端清掉它之前调）。`paths` 为 false 时不认路径（远端会话），它变了
    /// 整份重算。返回认出来的链接有没有变。
    pub fn update(&mut self, snap: &RenderSnapshot, paths: bool) -> bool {
        let n = snap.rows.len();
        self.scanned = 0;
        let d = &snap.damage;
        let mut dirty = vec![false; n];
        if d.full || self.rows.len() != n || paths != self.paths {
            self.paths = paths;
            // 回看历史时 kelp-vt 每次都报 full：旧的留着给 `reuse_id` 比，悬停的 id 才不会每帧都换。
            // 行数变了的旧结果对不上，扔掉。
            let mut had = false;
            if self.rows.len() != n {
                had = self.rows.iter().any(|r| !r.is_empty());
                self.rows.clear();
                self.rows.resize_with(n, Vec::new);
                self.joined.clear();
                self.joined.resize(n, false);
            }
            dirty.fill(true);
            return self.rescan_dirty(snap, &dirty) || had;
        }
        let mut changed = false;
        if d.scroll_up != 0 && n > 0 {
            // 和移出视口的行接着的那一行：它那一组少了一截，要重算（上面接过来的那截没有开头，
            // 不再算链接）。
            let up = d.scroll_up;
            let m = up.unsigned_abs() as usize;
            if up > 0 && m < n && self.joined[m - 1] {
                dirty[0] = true;
            } else if up < 0 && m < n && self.joined[n - 1 - m] {
                dirty[n - 1] = true;
            }
            let k = up.rem_euclid(n as i32) as usize;
            self.rows.rotate_left(k);
            self.joined.rotate_left(k);
            for (y, r) in self.rows.iter_mut().enumerate() {
                for s in r.iter_mut() {
                    s.row = y as u16;
                }
            }
            // 转过来的行内容是新的，都在 damage 里；挪了位置的链接也算变了。
            changed = self.rows.iter().any(|r| !r.is_empty());
        }
        for y in d.rows.iter().filter(|&y| y < n) {
            dirty[y] = true;
        }
        self.rescan_dirty(snap, &dirty) || changed
    }

    fn rescan_dirty(&mut self, snap: &RenderSnapshot, dirty: &[bool]) -> bool {
        let n = dirty.len();
        let mut changed = false;
        let mut y = 0;
        while y < n {
            if !dirty[y] {
                y += 1;
                continue;
            }
            // 往上下扩到整组：按现在的内容接着的，加上上一次算的时候接着的。
            let mut a = y;
            while a > 0 && (self.joined[a - 1] || joins_next(snap, a - 1)) {
                a -= 1;
            }
            let mut b = y;
            while b + 1 < n && (self.joined[b] || joins_next(snap, b) || dirty[b + 1]) {
                b += 1;
            }
            changed |= self.rescan_range(snap, a, b);
            y = b + 1;
        }
        changed
    }

    /// 重算第 `a..=b` 行：按现在的内容切成组，每组单独认。
    fn rescan_range(&mut self, snap: &RenderSnapshot, a: usize, b: usize) -> bool {
        let old: Vec<Vec<LinkSpan>> = self.rows[a..=b].iter_mut().map(std::mem::take).collect();
        let mut start = a;
        for y in a..=b {
            let joined = y < b && joins_next(snap, y);
            self.joined[y] = joined;
            if joined {
                continue;
            }
            self.scan_unit(snap, start, y, &old, a);
            start = y + 1;
        }
        self.scanned += b - a + 1;
        old.iter().zip(&self.rows[a..=b]).any(|(o, n)| o != n)
    }

    fn scan_unit(
        &mut self,
        snap: &RenderSnapshot,
        a: usize,
        b: usize,
        old: &[Vec<LinkSpan>],
        old_base: usize,
    ) {
        let mut unit = std::mem::take(&mut self.unit);
        let mut found = std::mem::take(&mut self.found);
        unit.build(snap, a..=b);
        scan(&unit.text, self.paths, &mut found);
        let mut pieces = Vec::new();
        for f in &found {
            pieces.clear();
            unit.pieces(f.start, f.end, |row, s, e| pieces.push((row, s, e)));
            let hash = text_hash(&unit.text[f.start..f.end]);
            // 位置、种类、文字都没变的链接留着原来的 id：悬停记的是 id，同一组里别的行变了、整屏重写了
            // 都不该让它闪掉。
            let id = self
                .reuse_id(old, old_base, f.kind, hash, &pieces)
                .unwrap_or_else(|| {
                    let id = self.next_id.max(1);
                    self.next_id = id.wrapping_add(1);
                    id
                });
            for &(row, start_col, end_col) in &pieces {
                self.rows[row as usize].push(LinkSpan {
                    row,
                    start_col,
                    end_col,
                    id,
                    kind: f.kind,
                    hash,
                });
            }
        }
        self.unit = unit;
        self.found = found;
    }

    fn reuse_id(
        &self,
        old: &[Vec<LinkSpan>],
        base: usize,
        kind: LinkKind,
        hash: u64,
        pieces: &[(u16, u16, u16)],
    ) -> Option<u32> {
        let &(row, s, _) = pieces.first()?;
        let first = old
            .get(row as usize - base)?
            .iter()
            .find(|o| o.start_col == s && o.kind == kind && o.hash == hash)?;
        let same = old
            .iter()
            .flatten()
            .filter(|o| o.id == first.id)
            .map(|o| (o.row, o.start_col, o.end_col))
            .eq(pieces.iter().copied());
        same.then_some(first.id)
    }

    /// 这一格上认出来的链接。
    pub fn at(&self, point: ViewPoint) -> Option<LinkSpan> {
        self.rows
            .get(point.row as usize)?
            .iter()
            .find(|s| (s.start_col..=s.end_col).contains(&point.col))
            .copied()
    }

    /// 这一格上认出来的链接，带上它的文字。
    pub fn link_at(&self, snap: &RenderSnapshot, point: ViewPoint) -> Option<DetectedLink> {
        let span = self.at(point)?;
        Some(DetectedLink {
            id: span.id,
            kind: span.kind,
            target: self.text(snap, span.id)?.into(),
        })
    }

    /// 全部的段，按行排好。
    pub fn spans(&self) -> impl Iterator<Item = &LinkSpan> {
        self.rows.iter().flatten()
    }

    /// `id` 那个链接在视口里的文字（几段按行接起来）。
    pub fn text(&self, snap: &RenderSnapshot, id: u32) -> Option<String> {
        let mut out = String::new();
        for s in self.spans().filter(|s| s.id == id) {
            let row = snap.rows.get(s.row as usize)?;
            for cell in row.cells.get(s.start_col as usize..=s.end_col as usize)? {
                if skipped(cell) {
                    continue;
                }
                match row.grapheme(cell) {
                    Some(g) => out.push_str(g),
                    None => out.push(cell.ch),
                }
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// 上一次 [`LinkCache::update`] 重算了几行，测试用。
    pub fn rows_scanned(&self) -> usize {
        self.scanned
    }
}

#[cfg(test)]
mod tests;
