//! sotty-vt 的差分测试框架：同一段字节流喂给多个内核，把屏幕归一化成 [`Dump`] 后逐项比较。
//!
//! 参照内核实现 [`Reference`]：alacritty_terminal 总是可用；libghostty-vt 要打开 `ghostty` feature。
//! 归一化规则见 README。

pub mod agent_load;
pub mod alacritty;
#[cfg(feature = "ghostty")]
pub mod ghostty;
pub mod png;
pub mod replay;
pub mod soak_verdict;
pub mod sotty;
pub mod watchdog;

use std::fmt;

/// 未解析的颜色。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// 样式里的开关属性。
pub mod attr {
    pub const BOLD: u16 = 1 << 0;
    pub const ITALIC: u16 = 1 << 1;
    pub const FAINT: u16 = 1 << 2;
    pub const BLINK: u16 = 1 << 3;
    pub const INVERSE: u16 = 1 << 4;
    pub const INVISIBLE: u16 = 1 << 5;
    pub const STRIKE: u16 = 1 << 6;
    pub const OVERLINE: u16 = 1 << 7;
    pub const ALL: u16 = (1 << 8) - 1;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    /// `Color::Default` 表示跟随前景色。
    pub underline_color: Color,
    /// `attr::*` 的组合。
    pub attrs: u16,
    pub underline: Underline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Wide {
    #[default]
    Narrow,
    /// 宽字符的首格。
    Wide,
    /// 宽字符的第二格。
    Spacer,
    /// 宽字符在行尾放不下、折到下一行时，在本行行尾留下的格子。
    SpacerHead,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    /// 完整的 grapheme cluster；空格子是空串。
    pub text: String,
    pub wide: Wide,
    pub style: Style,
    /// 受保护（DECSCA、SPA 之后写的），选择性擦除跳过它。
    pub protected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub cells: Vec<Cell>,
    /// 软换行：内容接到下一行。
    pub wrapped: bool,
}

impl Line {
    /// 这一行的文本（跳过宽字符占位格），去掉行尾空白。
    pub fn text(&self) -> String {
        let mut s = String::new();
        for cell in &self.cells {
            match cell.wide {
                Wide::Spacer | Wide::SpacerHead => {}
                _ if cell.text.is_empty() => s.push(' '),
                _ => s.push_str(&cell.text),
            }
        }
        s.truncate(s.trim_end().len());
        s
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    /// 光标停在最后一列之后，下一个字符会先折行。
    pub pending_wrap: bool,
    pub visible: bool,
}

/// 一个内核在某一时刻的屏幕状态（活动区，不含 scrollback 的内容）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dump {
    pub cols: u16,
    pub rows: u16,
    pub cursor: Cursor,
    pub alt_screen: bool,
    /// scrollback 里有多少行。各内核的修剪粒度不同，比较时可以忽略（见 [`Compare`]）。
    pub history: usize,
    pub lines: Vec<Line>,
}

impl Dump {
    /// 屏幕文本，一行一行，便于人看。
    pub fn text(&self) -> String {
        self.lines.iter().map(|l| l.text() + "\n").collect()
    }

    /// 把空格子归一化：只保留背景色。
    fn normalized(&self, style_mask: u16) -> Dump {
        let mut d = self.clone();
        normalize(&mut d.lines, style_mask);
        d
    }
}

/// 见 `Dump::normalized`。
fn normalize(lines: &mut [Line], style_mask: u16) {
    for cell in lines.iter_mut().flat_map(|l| l.cells.iter_mut()) {
        if cell.text.is_empty() || cell.text == " " {
            cell.text.clear();
            cell.style = Style {
                bg: cell.style.bg,
                ..Style::default()
            };
        } else {
            cell.style.attrs &= style_mask;
        }
    }
}

/// 一行的 OSC 133 提示符标记，取值照 libghostty 行上的 `semantic_prompt`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptRow {
    None,
    /// 133;A 所在的行。
    Prompt,
    /// 提示符或输入区里换行、折行到的行，或者 133;P;k=c/s 的行。
    Continuation,
}

/// 一个参照内核（或者被测的 sotty-vt）。
pub trait Reference {
    fn name(&self) -> &'static str;
    fn feed(&mut self, bytes: &[u8]);
    /// 处理完内核自己缓冲住的字节再比较。alacritty 在 DEC 2026 同步更新期间把字节攒在
    /// 解析器里，ESU 之前屏幕不变；libghostty 和 sotty-vt 是边解析边更新、只挡渲染。
    fn settle(&mut self) {}
    fn resize(&mut self, cols: u16, rows: u16);
    /// 当前屏幕。可变借用是因为 sotty-vt 要先写一次快照。
    fn dump(&mut self) -> Dump;
    /// 这个内核会记录的 `attr::*`。不记录的属性在比较时去掉。
    fn style_mask(&self) -> u16 {
        attr::ALL
    }
    /// scrollback 的每一行（从最老的一行起），格式同 `dump` 的 `lines`。读不出来的内核返回 None，
    /// [`diff_with_history`] 就只比行数。
    fn scrollback_lines(&mut self) -> Option<Vec<Line>> {
        None
    }
}

/// 比较哪些项。
#[derive(Clone, Copy, Debug)]
pub struct Compare {
    pub styles: bool,
    pub wrap: bool,
    pub history: bool,
}

impl Default for Compare {
    fn default() -> Self {
        Self {
            styles: true,
            wrap: true,
            history: true,
        }
    }
}

/// 一处差异。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Difference {
    Size {
        a: (u16, u16),
        b: (u16, u16),
    },
    Cursor {
        a: Cursor,
        b: Cursor,
    },
    AltScreen {
        a: bool,
        b: bool,
    },
    History {
        a: usize,
        b: usize,
    },
    Text {
        row: u16,
        a: String,
        b: String,
    },
    Wrap {
        row: u16,
        a: bool,
        b: bool,
    },
    Cell {
        row: u16,
        col: u16,
        a: Cell,
        b: Cell,
    },
    /// scrollback 里的差异，行号从最老的一行起。
    Scrollback(Box<Difference>),
    /// 视口顶行在整个屏幕里的行号。
    ViewportTop {
        a: usize,
        b: usize,
    },
    /// 视口里的差异，行号从视口顶行起。
    Viewport(Box<Difference>),
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Difference::Size { a, b } => write!(f, "尺寸 {a:?} ≠ {b:?}"),
            Difference::Cursor { a, b } => write!(f, "光标 {a:?} ≠ {b:?}"),
            Difference::AltScreen { a, b } => write!(f, "alt screen {a} ≠ {b}"),
            Difference::History { a, b } => write!(f, "scrollback 行数 {a} ≠ {b}"),
            Difference::Text { row, a, b } => write!(f, "第 {row} 行文本\n    {a:?}\n    {b:?}"),
            Difference::Wrap { row, a, b } => write!(f, "第 {row} 行软换行 {a} ≠ {b}"),
            Difference::Cell { row, col, a, b } => {
                write!(f, "({row}, {col}) 格子\n    {a:?}\n    {b:?}")
            }
            Difference::Scrollback(d) => write!(f, "scrollback {d}"),
            Difference::ViewportTop { a, b } => write!(f, "视口顶行 {a} ≠ {b}"),
            Difference::Viewport(d) => write!(f, "视口 {d}"),
        }
    }
}

/// 比较两个内核的屏幕。文本不同的行只报文本差异，不再逐格报样式。
pub fn diff(a: &mut dyn Reference, b: &mut dyn Reference, cmp: Compare) -> Vec<Difference> {
    a.settle();
    b.settle();
    let mask = a.style_mask() & b.style_mask();
    diff_dumps(&a.dump().normalized(mask), &b.dump().normalized(mask), cmp)
}

/// 同 [`diff`]，`cmp.history` 时再逐格比较两边的 scrollback（两边都读得出来时，见
/// [`Reference::scrollback_lines`]）。行数已经由 `diff` 比过，这里只比两边都有的行。
pub fn diff_with_history(
    a: &mut dyn Reference,
    b: &mut dyn Reference,
    cmp: Compare,
) -> Vec<Difference> {
    let mut out = diff(a, b, cmp);
    if cmp.history
        && let (Some(la), Some(lb)) = (a.scrollback_lines(), b.scrollback_lines())
    {
        out.extend(
            diff_lines_of(a, &la, b, &lb, cmp)
                .into_iter()
                .map(|d| Difference::Scrollback(Box::new(d))),
        );
    }
    out
}

/// sotty-vt 对 libghostty，视口滚动过也能比：视口顶行、视口里的行、活动区（sotty 的 `dump` 是视口，
/// libghostty 的是活动区，这里把 sotty 的换成活动区）、scrollback 逐格。
#[cfg(feature = "ghostty")]
pub fn diff_view(k: &mut sotty::Sotty, g: &mut ghostty::Ghostty, cmp: Compare) -> Vec<Difference> {
    let mut out = Vec::new();
    let (a, b) = (k.viewport_top(), g.viewport_top());
    if a != b {
        out.push(Difference::ViewportTop { a, b });
    }
    let mask = k.style_mask() & g.style_mask();
    let mut kd = k.dump();
    out.extend(
        diff_lines_of(k, &kd.lines, g, &g.viewport_lines(), cmp)
            .into_iter()
            .map(|d| Difference::Viewport(Box::new(d))),
    );
    kd.lines = k.active_lines();
    out.extend(diff_dumps(
        &kd.normalized(mask),
        &g.dump().normalized(mask),
        cmp,
    ));
    if cmp.history {
        let (la, lb) = (k.history_lines(), g.history_lines());
        out.extend(
            diff_lines_of(k, &la, g, &lb, cmp)
                .into_iter()
                .map(|d| Difference::Scrollback(Box::new(d))),
        );
    }
    out
}

/// sotty 按光标补行时比 libghostty 多补了 `n` 行（差异清单 reflow-keeps-history-out），主屏上除了多补的
/// 行两边应当一样，返回对不上的第一处。多补的行留在活动区底部时是 `d` 行空行（变宽时补行按旧的行数算，
/// 接着减少行数会先删掉底部的空行，所以 `d` 可以小于 `n`）：libghostty 活动区最上面 `d` 行在 sotty 里接在
/// scrollback 末尾，sotty 活动区是 libghostty 的往上挪 `d` 行，光标的行号小 `d`。`none`：没有
/// scrollback，那 `d` 行直接删掉。
///
/// 两边从头数起的行一样，只是 sotty 末尾多 `d` 行空行。所以 libghostty 的视口不在底部时两边顶行相同；
/// 在底部时 libghostty 的顶行是活动区第 0 行，这一行在 sotty 里可能是多出来的 scrollback：视口跟着内容
/// 走时 sotty 停在这一行或者它下面，跟着底部走时停在底部，sotty 的顶行要在这一行和 sotty 的底部之间。
#[cfg(feature = "ghostty")]
pub fn diff_kept_out(
    k: &mut sotty::Sotty,
    g: &mut ghostty::Ghostty,
    n: usize,
    none: bool,
) -> Option<String> {
    let (kd, gd) = (k.dump(), g.dump());
    let rows = gd.rows as usize;
    let (kc, gc) = (kd.cursor, gd.cursor);
    let d = gc.row as usize;
    let Some(d) = d.checked_sub(kc.row as usize).filter(|&d| d <= n) else {
        return Some(format!(
            "多补 {n} 行，光标：sotty {kc:?}，libghostty {gc:?}"
        ));
    };
    if (kc.col, kc.pending_wrap) != (gc.col, gc.pending_wrap) {
        return Some(format!(
            "多补 {n} 行，光标：sotty {kc:?}，libghostty {gc:?}"
        ));
    }
    // sotty 的 dump 是视口，活动区单独取。
    let (kh, ka) = (k.history_lines(), k.active_lines());
    let gh = if none { Vec::new() } else { g.history_lines() };
    let mut want = gh.clone();
    if !none {
        want.extend_from_slice(&gd.lines[..d]);
    }
    if kh.len() != want.len() {
        return Some(format!(
            "多补 {n} 行（屏上 {d} 行）：sotty scrollback {} 行，应当是 {} 行",
            kh.len(),
            want.len()
        ));
    }
    if let Some(e) = diff_lines_of(k, &kh, g, &want, Compare::default()).first() {
        return Some(format!("多补 {n} 行（屏上 {d} 行），scrollback：{e}"));
    }
    if let Some(e) =
        diff_lines_of(k, &ka[..rows - d], g, &gd.lines[d..], Compare::default()).first()
    {
        return Some(format!("多补 {n} 行（屏上 {d} 行），活动区：{e}"));
    }
    if let Some(y) = (rows - d..rows).find(|&y| !ka[y].text().is_empty()) {
        return Some(format!("多补 {n} 行（屏上 {d} 行），第 {y} 行应当是空行"));
    }
    for y in 0..(rows - d) as u16 {
        let gy = y + d as u16;
        if (k.prompt_row(y), k.wrap_continuation(y)) != (g.prompt_row(gy), g.wrap_continuation(gy))
        {
            return Some(format!(
                "多补 {n} 行（屏上 {d} 行），第 {y} 行的提示符或续行标记不同"
            ));
        }
    }
    // 没有 scrollback 时 libghostty 的滚动条 offset 和 history 行数不总是对得上（看不见的行），sotty
    // 这边 scrollback 是空的，视口只能在底部。
    let (kt, gt) = (k.viewport_top(), g.viewport_top());
    let want = if none {
        0..=0
    } else if gt >= gh.len() {
        gh.len()..=kh.len()
    } else {
        gt..=gt
    };
    if !want.contains(&kt) {
        return Some(format!(
            "多补 {n} 行（屏上 {d} 行）：视口顶行 sotty {kt}，应当在 {want:?} 里（libghostty {gt}）"
        ));
    }
    None
}

/// 比较两份已经取好的 `dump`（`a`、`b` 各自的），样式只比两边都支持的属性。已经有 dump 时用它，省得
/// [`diff`] 再取一遍。
pub fn diff_dumps_of(
    a: &dyn Reference,
    da: &Dump,
    b: &dyn Reference,
    db: &Dump,
    cmp: Compare,
) -> Vec<Difference> {
    let mask = a.style_mask() & b.style_mask();
    diff_dumps(&da.normalized(mask), &db.normalized(mask), cmp)
}

pub fn diff_dumps(a: &Dump, b: &Dump, cmp: Compare) -> Vec<Difference> {
    let mut out = Vec::new();
    if (a.cols, a.rows) != (b.cols, b.rows) {
        out.push(Difference::Size {
            a: (a.cols, a.rows),
            b: (b.cols, b.rows),
        });
        return out;
    }
    if a.cursor != b.cursor {
        out.push(Difference::Cursor {
            a: a.cursor,
            b: b.cursor,
        });
    }
    if a.alt_screen != b.alt_screen {
        out.push(Difference::AltScreen {
            a: a.alt_screen,
            b: b.alt_screen,
        });
    }
    if cmp.history && a.history != b.history {
        out.push(Difference::History {
            a: a.history,
            b: b.history,
        });
    }
    out.extend(diff_lines(&a.lines, &b.lines, cmp));
    out
}

/// 逐行比较两组已经归一化的行（见 `diff_lines_of`），只比两边都有的行。文本不同的行只报文本差异。
fn diff_lines(a: &[Line], b: &[Line], cmp: Compare) -> Vec<Difference> {
    let mut out = Vec::new();
    for (row, (la, lb)) in a.iter().zip(b).enumerate() {
        let row = row as u16;
        let (ta, tb) = (la.text(), lb.text());
        if ta != tb {
            out.push(Difference::Text { row, a: ta, b: tb });
            continue;
        }
        if cmp.wrap && la.wrapped != lb.wrapped {
            out.push(Difference::Wrap {
                row,
                a: la.wrapped,
                b: lb.wrapped,
            });
        }
        for (col, (ca, cb)) in la.cells.iter().zip(&lb.cells).enumerate() {
            let same = if cmp.styles {
                ca == cb
            } else {
                ca.text == cb.text && ca.wide == cb.wide
            };
            if !same {
                out.push(Difference::Cell {
                    row,
                    col: col as u16,
                    a: ca.clone(),
                    b: cb.clone(),
                });
            }
        }
    }
    out
}

/// 比较两组行（例如两边的 scrollback），空格子按 `diff` 的规则归一化，样式只比两边都支持的属性。
/// 行号从 0 起，是 `a`、`b` 里的下标。
pub fn diff_lines_of(
    a: &dyn Reference,
    la: &[Line],
    b: &dyn Reference,
    lb: &[Line],
    cmp: Compare,
) -> Vec<Difference> {
    let mask = a.style_mask() & b.style_mask();
    let (mut la, mut lb) = (la.to_vec(), lb.to_vec());
    normalize(&mut la, mask);
    normalize(&mut lb, mask);
    diff_lines(&la, &lb, cmp)
}

/// 把 `data` 按 `chunk` 字节一块喂进去，模拟 PTY 读取的粒度。
pub fn feed_chunked(r: &mut dyn Reference, data: &[u8], chunk: usize) {
    for c in data.chunks(chunk) {
        r.feed(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Line {
        Line {
            cells: text
                .chars()
                .map(|c| Cell {
                    text: c.to_string(),
                    ..Cell::default()
                })
                .collect(),
            wrapped: false,
        }
    }

    #[test]
    fn line_text_skips_spacers_and_trims() {
        let mut l = line("a中  ");
        l.cells.insert(
            2,
            Cell {
                wide: Wide::Spacer,
                ..Cell::default()
            },
        );
        l.cells[1].wide = Wide::Wide;
        assert_eq!(l.text(), "a中");
    }

    #[test]
    fn blank_cells_compare_background_only() {
        let mk = |text: &str, attrs| Dump {
            cols: 1,
            rows: 1,
            lines: vec![Line {
                cells: vec![Cell {
                    text: text.into(),
                    style: Style {
                        bg: Color::Indexed(1),
                        attrs,
                        ..Style::default()
                    },
                    ..Cell::default()
                }],
                wrapped: false,
            }],
            ..Dump::default()
        };
        let (a, b) = (
            mk("", attr::BOLD).normalized(attr::ALL),
            mk(" ", 0).normalized(attr::ALL),
        );
        assert!(diff_dumps(&a, &b, Compare::default()).is_empty());
    }
}
