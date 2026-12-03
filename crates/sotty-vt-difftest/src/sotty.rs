//! 被测的 sotty-vt。屏幕从 `RenderSnapshot` 读，顺带检查快照的增量写入：
//! 每次 dump 都另外写一份全新的快照，和增量维护的那份逐行对比。

use std::time::{Duration, Instant};

use sotty_core::{
    CellFlags, ColorKind, GridSize, Identity, Palette, RenderSnapshot, RowFlags, SelectOp,
    TermConfig, TerminalCore, UnderlineStyle, ViewPoint, ViewportScroll,
};
use sotty_vt::Terminal;

use crate::{Cell, Color, Cursor, Dump, Line, PromptRow, Reference, Style, Underline, Wide, attr};

pub struct Sotty {
    term: Terminal,
    /// 像渲染端那样长期持有、每次吸收完就清 damage 的快照。
    snap: RenderSnapshot,
    now: Instant,
    scrollback_bytes: usize,
}

fn config(cols: u16, rows: u16, scrollback_bytes: usize) -> TermConfig {
    TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    }
}

impl Sotty {
    pub fn new(cols: u16, rows: u16, scrollback_bytes: usize) -> Self {
        crate::watchdog::register();
        let mut term = Terminal::new(config(cols, rows, scrollback_bytes));
        // libghostty-vt 的 C API 缺省不在 resize 时清提示符，sotty 缺省清（差异清单
        // prompt-redraw-default-on）。比较时对齐成不清，要比清的规则就发 133;A;redraw=1 或 last。
        term.set_prompt_redraw(false);
        Self {
            term,
            snap: RenderSnapshot::default(),
            now: Instant::now(),
            scrollback_bytes,
        }
    }

    /// 像升级交接那样换一个终端：导出状态，用同样的配置导入成新终端，换掉原来的。返回导出的字节和报告。
    /// 快照也换成新的（新进程整屏重画）。
    pub fn handoff(&mut self) -> (Vec<u8>, sotty_vt::handoff::ExportReport) {
        let mut bytes = Vec::new();
        let report = self.term.export_state(&mut bytes).expect("export to a Vec");
        // 格子数用导出的，这里给的不算。
        let config = config(1, 1, self.scrollback_bytes);
        self.term =
            Terminal::import_state(&mut &bytes[..], config).expect("import what was exported");
        self.term.check_invariants(free_slots());
        self.snap = RenderSnapshot::default();
        (bytes, report)
    }

    /// 导出状态的字节（不换终端）。
    pub fn export(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        self.term.export_state(&mut bytes).expect("export to a Vec");
        bytes
    }

    pub fn terminal(&mut self) -> &mut Terminal {
        &mut self.term
    }

    /// 活动区第 `y` 行的提示符标记，换算成 libghostty 的取值：133;A 的行即使先被标成了续行，也算
    /// 提示符（libghostty 的 133;A 直接覆盖成提示符）。
    pub fn prompt_row(&self, y: u16) -> PromptRow {
        match self.term.row_prompt_marks(y) {
            (true, _) => PromptRow::Prompt,
            (false, true) => PromptRow::Continuation,
            (false, false) => PromptRow::None,
        }
    }

    /// scrollback 的每一行（从最老的一行起），格式同 `dump` 的 `lines`。按屏幕行号整份取快照，不滚动
    /// 视口。
    pub fn history_lines(&mut self) -> Vec<Line> {
        let history = self.term.history();
        let mut out = Vec::with_capacity(history);
        let mut snap = RenderSnapshot::default();
        while out.len() < history {
            self.term.snapshot_from(out.len(), &mut snap);
            let n = (history - out.len()).min(snap.rows.len());
            out.extend(snap.rows[..n].iter().map(line));
        }
        self.mark_protected(&mut out, 0);
        out
    }

    /// 从整个屏幕第 `first` 行起的 `lines` 填上受保护标记。
    fn mark_protected(&self, lines: &mut [Line], first: usize) {
        for (k, l) in lines.iter_mut().enumerate() {
            for (cell, p) in l.cells.iter_mut().zip(self.term.row_protected(first + k)) {
                cell.protected = p;
            }
        }
    }

    /// 活动区的每一行，不管视口在哪（`dump` 的 `lines` 是视口）。
    pub fn active_lines(&self) -> Vec<Line> {
        let mut snap = RenderSnapshot::default();
        self.term.snapshot_from(self.term.history(), &mut snap);
        let mut lines: Vec<Line> = snap.rows.iter().map(line).collect();
        self.mark_protected(&mut lines, self.term.history());
        lines
    }

    pub fn scroll_viewport(&mut self, scroll: ViewportScroll) {
        self.term.scroll_viewport(scroll);
    }

    /// 视口顶行在整个屏幕里的行号（libghostty 滚动条的 offset）。
    pub fn viewport_top(&self) -> usize {
        self.term.viewport_top()
    }

    /// 视口 (`x`, `y`) 那一格的超链接，没有时返回 None。
    pub fn hyperlink(&self, x: u16, y: u16) -> Option<String> {
        let hit = self.term.hit_test(ViewPoint { row: y, col: x });
        hit.hyperlink.map(|h| h.uri.to_string())
    }

    pub fn select(&mut self, op: SelectOp) {
        self.term.select(op);
    }

    /// 选区的两端 (anchor, head)，行号是整个屏幕里的行号。
    pub fn selection_ends(&self) -> Option<((usize, u16), (usize, u16))> {
        self.term.selection_ends()
    }

    /// 选区排好序、按选词 / 选行扩展以后的两端 (start, end)，行号是整个屏幕里的行号。
    pub fn selection_bounds(&self) -> Option<((usize, u16), (usize, u16))> {
        self.term.selection_bounds()
    }

    /// 活动区第 `y` 行是不是续行（从上一行软换行接下来）。
    pub fn wrap_continuation(&self, y: u16) -> bool {
        self.term.row_wrap_continuation(y)
    }
}

fn color(c: sotty_core::Color) -> Color {
    match c.kind() {
        ColorKind::Default => Color::Default,
        ColorKind::Indexed(i) => Color::Indexed(i),
        ColorKind::Rgb(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
    }
}

fn line(row: &sotty_core::Row) -> Line {
    let cells = row
        .cells
        .iter()
        .map(|c| {
            let f = c.flags;
            let wide = if f.contains(CellFlags::WIDE) {
                Wide::Wide
            } else if f.contains(CellFlags::WIDE_SPACER) {
                Wide::Spacer
            } else if f.contains(CellFlags::LEADING_WIDE_SPACER) {
                Wide::SpacerHead
            } else {
                Wide::Narrow
            };
            let text = match row.grapheme(c) {
                Some(g) => g.to_string(),
                None if c.ch == ' ' || wide == Wide::Spacer => String::new(),
                None => c.ch.to_string(),
            };
            let mut attrs = 0;
            for (flag, a) in [
                (CellFlags::BOLD, attr::BOLD),
                (CellFlags::ITALIC, attr::ITALIC),
                (CellFlags::DIM, attr::FAINT),
                (CellFlags::BLINK, attr::BLINK),
                (CellFlags::INVERSE, attr::INVERSE),
                (CellFlags::HIDDEN, attr::INVISIBLE),
                (CellFlags::STRIKE, attr::STRIKE),
                (CellFlags::OVERLINE, attr::OVERLINE),
            ] {
                if f.contains(flag) {
                    attrs |= a;
                }
            }
            let underline = match f.underline() {
                UnderlineStyle::None => Underline::None,
                UnderlineStyle::Single => Underline::Single,
                UnderlineStyle::Double => Underline::Double,
                UnderlineStyle::Curly => Underline::Curly,
                UnderlineStyle::Dotted => Underline::Dotted,
                UnderlineStyle::Dashed => Underline::Dashed,
            };
            let underline_color = row
                .extra(c)
                .map_or(Color::Default, |e| color(e.underline_color));
            Cell {
                // 快照里没有；`mark_protected` 再填。
                protected: false,
                text,
                wide,
                style: Style {
                    fg: color(c.fg),
                    bg: color(c.bg),
                    underline_color,
                    attrs,
                    underline,
                },
            }
        })
        .collect();
    Line {
        cells,
        wrapped: row.flags.contains(RowFlags::WRAPPED),
    }
}

/// 内部约定检查（[`Terminal::check_invariants`]）要不要扫空闲槽位：默认不扫，设了
/// `SOTTY_DIFFTEST_FREE_SLOTS`（任何值）就每次都扫。这一项要扫几乎整页（每页预分配约 6 万格），每次都扫
/// 时整个 difftest（debug）从约 60 s 涨到约 140 s；页的单元测试本来就查它。
fn free_slots() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SOTTY_DIFFTEST_FREE_SLOTS").is_some())
}

impl Reference for Sotty {
    fn name(&self) -> &'static str {
        "sotty"
    }

    fn scrollback_lines(&mut self) -> Option<Vec<Line>> {
        Some(self.history_lines())
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.term.advance(bytes, self.now);
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.term.resize(GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        });
        self.term.check_invariants(free_slots());
    }

    fn dump(&mut self) -> Dump {
        // 看不见的错（旁表的孤儿项、丢了行标志）比屏幕内容查不出来，每次比较之前查一遍内部约定。
        self.term.check_invariants(free_slots());
        // 屏幕状态从只读的整份快照取：DEC 2026 期间增量快照会停住，但终端状态照常前进。
        let mut fresh = RenderSnapshot::default();
        self.term.snapshot_full(&mut fresh);
        self.term.snapshot(&mut self.snap);
        // 增量快照（没被挡住时）必须和整份快照完全一样，否则就是 damage 漏报了。
        if !self.snap.sync_held {
            check_same(&self.snap, &fresh);
        }
        self.snap.damage.clear();

        let (x, y, pending_wrap) = self.term.cursor_state();
        let mut lines: Vec<Line> = fresh.rows.iter().map(line).collect();
        self.mark_protected(&mut lines, self.term.viewport_top());
        Dump {
            cols: fresh.cols,
            rows: fresh.rows_count,
            cursor: Cursor {
                row: y,
                col: x,
                pending_wrap,
                visible: self.term.cursor_visible(),
            },
            alt_screen: self.term.is_alt_screen(),
            history: self.term.history(),
            lines,
        }
    }
}

fn check_same(inc: &RenderSnapshot, full: &RenderSnapshot) {
    for (y, (a, b)) in inc.rows.iter().zip(&full.rows).enumerate() {
        if a != b {
            let text = |r: &sotty_core::Row| r.cells.iter().map(|c| c.ch).collect::<String>();
            let col = a.cells.iter().zip(&b.cells).position(|(x, y)| x != y);
            panic!(
                "增量快照第 {y} 行和整份快照不一致（第一处不同在第 {col:?} 列）\n  增量 |{}|\n  整份 |{}|\n  flags {:?} / {:?}",
                text(a).trim_end(),
                text(b).trim_end(),
                a.flags,
                b.flags
            );
        }
    }
    assert_eq!(inc.cursor, full.cursor, "增量快照的光标不一致");
    assert_eq!(inc.images, full.images, "增量快照的图片不一致");
}
