//! alacritty_terminal 后端：联调期的临时内核。现在只给测试作对照（sotty-render 的测试、sotty-appcore 的
//! `alacritty` feature）。
//! 只在 feature `alacritty` 下编译，最终不进产品构建。映射规则见 `docs/design/sotty-render.md` §6.4。
//!
//! 和 sotty-vt 相比缺的东西：OSC 7 / 133 / 7501 / 9 / 777（alacritty 不解析，`program_status`、
//! `cwd` 恒为空）、kitty 键盘协议（关掉了，程序会退回 legacy 编码）、整屏滚动不报 scroll
//! （一律标脏行）、DEC 2026 超时固定为 vte 的 150 ms。

mod encode;
mod events;
mod snapshot;

use std::cell::RefCell;
use std::time::Instant;

use alacritty_terminal::event::{Event, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Osc52, Term, TermDamage, TermMode};
use alacritty_terminal::vte::ansi::{
    ClearMode, CursorShape as ACursorShape, Handler, NamedColor, Processor, Rgb as ARgb,
    StdSyncHandler,
};
use sotty_core::{
    ClearOutcome, ClipboardKind, CursorShape, CursorSnapshot, GridSize, HitInfo, Hyperlink,
    KeyEvent, Modes, MouseEvent, MouseTracking, Palette, ProgramStatus, RenderSnapshot, Rgb,
    Screen, SelectOp, SelectionKind, SelectionSpan, TermConfig, TermEvent, TerminalCore, ViewPoint,
    Viewport, ViewportScroll, new_terminal_id,
};

use events::{ClipboardFormatter, Listener};
use snapshot::LinkTable;

/// alacritty 按行数限制 scrollback，这里把字节上限粗略换算成行数（alacritty 每格约 24 字节）。
fn scrollback_lines(bytes: usize, cols: u16) -> usize {
    (bytes / (cols.max(1) as usize * 24)).clamp(1_000, 100_000)
}

struct Size {
    cols: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

impl From<GridSize> for Size {
    fn from(s: GridSize) -> Self {
        Size {
            cols: s.cols.max(1) as usize,
            lines: s.rows.max(1) as usize,
        }
    }
}

pub struct AlacrittyTerminal {
    id: u64,
    /// 最近一次写入快照的序号，和 `RenderSnapshot::source` 对照
    seq: u64,
    term: Term<Listener>,
    /// 交给 `term` 的配置，改默认光标形状时整份重新交进去（`Term::set_options`）。
    config: Config,
    parser: Processor<StdSyncHandler>,
    listener: Listener,
    size: GridSize,
    /// app 设置的主题；程序用 OSC 4/10/11/12 改的颜色在 `term.colors()` 里，叠在它上面
    base: Palette,
    replies: Vec<u8>,
    events: Vec<TermEvent>,
    pending: Vec<Event>,
    clipboard: [Option<ClipboardFormatter>; 2],
    title: String,
    links: RefCell<LinkTable>,
    damaged: Vec<usize>,
    /// `term.selection` 是 `SelectOp::Arm` 记下的、还没生效的起点：不画、不复制。起点放在
    /// alacritty 的选区里，滚动、resize 时由它跟着内容挪（挪不了时它自己清掉）。
    ///
    /// alacritty 的 `clear_line`（EL）会丢掉和光标行相交的选区，Arm 的起点也跟着丢：在提示符
    /// 那一行按下、shell 接着重画这一行时，再拖就选不上了。只影响这个对照后端。
    armed: bool,
}

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<AlacrittyTerminal>();
};

impl AlacrittyTerminal {
    pub fn new(config: &TermConfig) -> Self {
        let osc52 = match (config.clipboard.allow_write, config.clipboard.allow_read) {
            (true, true) => Osc52::CopyPaste,
            (true, false) => Osc52::OnlyCopy,
            (false, true) => Osc52::OnlyPaste,
            (false, false) => Osc52::Disabled,
        };
        let term_config = Config {
            scrolling_history: scrollback_lines(config.scrollback_bytes, config.size.cols),
            kitty_keyboard: false,
            osc52,
            ..Config::default()
        };
        let listener = Listener::default();
        let term = Term::new(
            term_config.clone(),
            &Size::from(config.size),
            listener.clone(),
        );
        AlacrittyTerminal {
            id: new_terminal_id(),
            seq: 0,
            term,
            config: term_config,
            parser: Processor::new(),
            listener,
            size: config.size,
            base: config.palette.clone(),
            replies: Vec::new(),
            events: Vec::new(),
            pending: Vec::new(),
            clipboard: [None, None],
            title: String::new(),
            links: RefCell::default(),
            damaged: Vec::new(),
            armed: false,
        }
    }

    fn sync_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// 某个动态颜色当前的值：程序改过的优先，否则用主题
    fn color(&self, index: usize) -> Rgb {
        if let Some(c) = self.term.colors()[index] {
            return Rgb::new(c.r, c.g, c.b);
        }
        let p = &self.base;
        match index {
            0..256 => p.indexed[index],
            i if i == NamedColor::Background as usize => p.bg,
            i if i == NamedColor::Cursor as usize => p.cursor.unwrap_or(p.fg),
            _ => p.fg,
        }
    }

    fn palette(&self) -> Palette {
        let mut p = self.base.clone();
        for (i, slot) in p.indexed.iter_mut().enumerate() {
            *slot = self.color(i);
        }
        p.fg = self.color(NamedColor::Foreground as usize);
        p.bg = self.color(NamedColor::Background as usize);
        if self.term.colors()[NamedColor::Cursor].is_some() {
            p.cursor = Some(self.color(NamedColor::Cursor as usize));
        }
        p
    }

    /// 处理解析期间排队的 alacritty 事件
    fn pump(&mut self) {
        let mut pending = std::mem::take(&mut self.pending);
        self.listener.take(&mut pending);
        for event in pending.drain(..) {
            match event {
                Event::PtyWrite(s) => self.replies.extend_from_slice(s.as_bytes()),
                Event::ColorRequest(index, format) => {
                    let c = self.color(index);
                    self.replies.extend_from_slice(
                        format(ARgb {
                            r: c.r,
                            g: c.g,
                            b: c.b,
                        })
                        .as_bytes(),
                    );
                }
                Event::TextAreaSizeRequest(format) => {
                    let s = self.size;
                    let ws = WindowSize {
                        num_lines: s.rows,
                        num_cols: s.cols,
                        cell_width: s.cell_width_px,
                        cell_height: s.cell_height_px,
                    };
                    self.replies.extend_from_slice(format(ws).as_bytes());
                }
                Event::Title(t) => {
                    self.title.clone_from(&t);
                    self.events.push(TermEvent::Title(t));
                }
                Event::ResetTitle => {
                    self.title.clear();
                    self.events.push(TermEvent::Title(String::new()));
                }
                Event::Bell => self.events.push(TermEvent::Bell),
                Event::ClipboardStore(ty, text) => self.events.push(TermEvent::ClipboardStore {
                    kind: events::clipboard_kind(ty),
                    data: text.into_bytes(),
                }),
                Event::ClipboardLoad(ty, format) => {
                    let kind = events::clipboard_kind(ty);
                    self.clipboard[events::clipboard_slot(kind)] = Some(format);
                    self.events.push(TermEvent::ClipboardLoad { kind });
                }
                Event::CursorBlinkingChange => self.events.push(TermEvent::CursorShapeChanged),
                Event::MouseCursorDirty | Event::Wakeup | Event::Exit | Event::ChildExit(_) => {}
            }
        }
        self.pending = pending;
    }

    fn mouse_mode(&self) -> TermMode {
        *self.term.mode() & (TermMode::MOUSE_MODE | TermMode::SGR_MOUSE)
    }

    /// 视口坐标 → alacritty 的网格坐标
    fn point(&self, p: ViewPoint) -> Point {
        let offset = self.term.grid().display_offset() as i32;
        let last_col = self.term.columns().saturating_sub(1);
        let last_row = self.term.screen_lines().saturating_sub(1) as i32;
        Point::new(
            Line((p.row as i32).min(last_row) - offset),
            Column((p.col as usize).min(last_col)),
        )
    }

    fn write_rows(&mut self, snap: &mut RenderSnapshot, rows: impl Iterator<Item = usize>) {
        let grid = self.term.grid();
        let offset = grid.display_offset() as i32;
        let cols = grid.columns();
        let links = self.links.get_mut();
        for r in rows {
            let line = &grid[Line(r as i32 - offset)];
            snapshot::write_row(
                &mut snap.rows[r],
                (0..cols).map(|c| &line[Column(c)]),
                links,
            );
        }
    }

    fn cursor(&self) -> CursorSnapshot {
        let grid = self.term.grid();
        let p = grid.cursor.point;
        let row = p.line.0 + grid.display_offset() as i32;
        let style = self.term.cursor_style();
        let in_view = (0..self.term.screen_lines() as i32).contains(&row);
        CursorSnapshot {
            point: ViewPoint {
                row: row.max(0) as u16,
                col: p.column.0 as u16,
            },
            shape: match style.shape {
                ACursorShape::Underline => CursorShape::Underline,
                ACursorShape::Beam => CursorShape::Bar,
                ACursorShape::Block | ACursorShape::HollowBlock | ACursorShape::Hidden => {
                    CursorShape::Block
                }
            },
            blinking: style.blinking,
            visible: in_view
                && style.shape != ACursorShape::Hidden
                && self.term.mode().contains(TermMode::SHOW_CURSOR),
            wide: in_view && grid[p].flags.contains(Flags::WIDE_CHAR),
        }
    }

    fn selection(&self) -> Option<SelectionSpan> {
        if self.armed {
            return None;
        }
        let range = self.term.selection.as_ref()?.to_range(&self.term)?;
        let offset = self.term.grid().display_offset() as i32;
        let rows = self.term.screen_lines() as i32;
        let last_col = self.term.columns().saturating_sub(1) as u16;
        let (start, end) = (range.start.line.0 + offset, range.end.line.0 + offset);
        if end < 0 || start >= rows {
            return None;
        }
        // 裁到视口内；矩形选区保持列范围
        let start = if start < 0 {
            ViewPoint {
                row: 0,
                col: if range.is_block {
                    range.start.column.0 as u16
                } else {
                    0
                },
            }
        } else {
            ViewPoint {
                row: start as u16,
                col: range.start.column.0 as u16,
            }
        };
        let end = if end >= rows {
            ViewPoint {
                row: rows as u16 - 1,
                col: if range.is_block {
                    range.end.column.0 as u16
                } else {
                    last_col
                },
            }
        } else {
            ViewPoint {
                row: end as u16,
                col: range.end.column.0 as u16,
            }
        };
        Some(SelectionSpan {
            start,
            end,
            rectangular: range.is_block,
        })
    }
}

impl TerminalCore for AlacrittyTerminal {
    fn advance(&mut self, bytes: &[u8], _now: Instant) {
        if bytes.is_empty() {
            return;
        }
        let mouse = self.mouse_mode();
        self.parser.advance(&mut self.term, bytes);
        self.pump();
        if self.mouse_mode() != mouse {
            self.events.push(TermEvent::MouseModeChanged);
        }
        // 同步输出期间内容还在 vte 的缓冲里，没到 Term，不需要重画
        if self.sync_deadline().is_none() {
            self.events.push(TermEvent::Damage);
        }
    }

    fn take_replies(&mut self, out: &mut Vec<u8>) {
        out.append(&mut self.replies);
    }

    fn drain_events(&mut self, out: &mut Vec<TermEvent>) {
        out.append(&mut self.events);
    }

    fn tick(&mut self, now: Instant) -> Option<Instant> {
        let deadline = self.sync_deadline()?;
        if now < deadline {
            return Some(deadline);
        }
        self.parser.stop_sync(&mut self.term);
        self.pump();
        self.events.push(TermEvent::Damage);
        self.sync_deadline()
    }

    fn on_child_exit(&mut self) {}

    fn resize(&mut self, size: GridSize) {
        self.size = size;
        self.term.resize(Size::from(size));
    }

    fn snapshot(&mut self, snap: &mut RenderSnapshot) {
        snap.sync_held = self.sync_deadline().is_some();
        if snap.sync_held {
            return;
        }
        let (cols, rows) = (self.term.columns(), self.term.screen_lines());
        let fresh = snap.source != (self.id, self.seq)
            || snap.cols as usize != cols
            || snap.rows_count as usize != rows;
        if fresh {
            snap.reset(cols as u16, rows as u16);
        }
        let mut damaged = std::mem::take(&mut self.damaged);
        damaged.clear();
        let full = match self.term.damage() {
            TermDamage::Full => true,
            TermDamage::Partial(lines) => {
                damaged.extend(
                    lines
                        .filter(|l| l.is_damaged())
                        .map(|l| l.line)
                        .filter(|&l| l < rows),
                );
                false
            }
        };
        self.term.reset_damage();
        if fresh || full {
            snap.damage.mark_full();
            self.write_rows(snap, 0..rows);
        } else {
            self.write_rows(snap, damaged.iter().copied());
            damaged.iter().for_each(|&r| snap.damage.mark_row(r));
        }
        self.damaged = damaged;

        let palette = self.palette();
        if snap.palette != palette {
            snap.palette = palette;
            snap.damage.mark_full();
        }
        let screen = if self.term.mode().contains(TermMode::ALT_SCREEN) {
            Screen::Alternate
        } else {
            Screen::Primary
        };
        if snap.screen != screen {
            snap.screen = screen;
            snap.damage.mark_full();
        }
        snap.cursor = self.cursor();
        snap.selection = self.selection();
        snap.reverse_video = false;
        let grid = self.term.grid();
        snap.viewport = Viewport {
            display_offset: grid.display_offset(),
            history: grid.history_size(),
            top: 0,
        };
        self.seq += 1;
        snap.source = (self.id, self.seq);
    }

    fn encode_key(&self, event: &KeyEvent, out: &mut Vec<u8>) -> bool {
        encode::key(*self.term.mode(), event, out)
    }

    fn encode_text(&self, text: &str, out: &mut Vec<u8>) -> bool {
        out.extend_from_slice(text.as_bytes());
        !text.is_empty()
    }

    /// alacritty 逐码点算宽度（`Term::input`）：没有宽度的控制字符丢掉，零宽的挂到前一格。
    fn measure_text(&self, text: &str, out: &mut Vec<sotty_core::TextCluster>) {
        use unicode_width::UnicodeWidthChar;
        out.clear();
        for (i, c) in text.char_indices() {
            let end = i + c.len_utf8();
            match (c.width().unwrap_or(0), out.last_mut()) {
                (0, Some(last)) => last.end = end,
                (w, _) => out.push(sotty_core::TextCluster {
                    end,
                    width: w as u8,
                }),
            }
        }
    }

    fn encode_mouse(&self, event: &MouseEvent, out: &mut Vec<u8>) -> bool {
        encode::mouse(*self.term.mode(), event, out)
    }

    fn encode_focus(&self, focused: bool, out: &mut Vec<u8>) -> bool {
        encode::focus(*self.term.mode(), focused, out)
    }

    fn encode_paste(&self, text: &str, out: &mut Vec<u8>) {
        encode::paste(*self.term.mode(), text, out);
    }

    fn scroll_viewport(&mut self, scroll: ViewportScroll) {
        // Sotty: alacritty 用 i32 加 display_offset（grid/mod.rs:166），n 极大时 debug 构建下
        // 加法溢出 panic；翻页是逐页循环。先把行数夹到 ±history、页数夹到滚满 history 为止。
        let history = self.term.grid().history_size();
        let max_lines = i32::try_from(history).unwrap_or(i32::MAX);
        let rows = self.term.screen_lines().max(1);
        let max_pages = i32::try_from(history / rows + 1).unwrap_or(i32::MAX);
        match scroll {
            ViewportScroll::Lines(n) => self
                .term
                .scroll_display(Scroll::Delta(n.clamp(-max_lines, max_lines))),
            ViewportScroll::Pages(n) => {
                let n = n.clamp(-max_pages, max_pages);
                for _ in 0..n.unsigned_abs() {
                    self.term.scroll_display(if n > 0 {
                        Scroll::PageUp
                    } else {
                        Scroll::PageDown
                    });
                }
            }
            ViewportScroll::Top => self.term.scroll_display(Scroll::Top),
            ViewportScroll::Bottom => self.term.scroll_display(Scroll::Bottom),
            // alacritty 不解析 OSC 133，没有提示符位置；这个后端不支持搜索，没有跳到匹配
            ViewportScroll::PrevPrompt | ViewportScroll::NextPrompt | ViewportScroll::Reveal(_) => {
            }
        }
    }

    fn select(&mut self, op: SelectOp) {
        match op {
            SelectOp::Start { point, kind } | SelectOp::Arm { point, kind } => {
                let ty = match kind {
                    SelectionKind::Char => SelectionType::Simple,
                    SelectionKind::Word => SelectionType::Semantic,
                    SelectionKind::Line => SelectionType::Lines,
                    SelectionKind::Block => SelectionType::Block,
                };
                self.term.selection = Some(Selection::new(ty, self.point(point), Side::Left));
                self.armed = matches!(op, SelectOp::Arm { .. });
            }
            SelectOp::Update { point } => {
                let p = self.point(point);
                if let Some(sel) = self.term.selection.as_mut() {
                    // 两头的格子都算进选区（和 sotty-vt 一样），不按指针在格子的左半还是右半：
                    // 往回拖时起点在后面，`include_all` 按方向换两头的 Side。
                    sel.update(p, Side::Right);
                    sel.include_all();
                    self.armed = false;
                }
            }
            SelectOp::Clear => {
                self.term.selection = None;
                self.armed = false;
            }
            // 这个后端不支持搜索
            SelectOp::Span { .. } => {}
        }
    }

    fn selection_text(&self) -> Option<String> {
        if self.armed {
            return None;
        }
        self.term.selection_to_string()
    }

    /// 和 `selection_to_string` 用同一个判断（选区存在、能换算成非空范围），但不拼字符串。
    fn has_selection(&self) -> bool {
        !self.armed
            && self
                .term
                .selection
                .as_ref()
                .and_then(|s| s.to_range(&self.term))
                .is_some()
    }

    fn hit_test(&self, point: ViewPoint) -> HitInfo {
        let p = self.point(point);
        let hyperlink = self.term.grid()[p].hyperlink().and_then(|h| {
            let mut links = self.links.borrow_mut();
            let id = links.intern(h.id(), h.uri());
            links.uri(id).map(|uri| Hyperlink { id, uri })
        });
        HitInfo {
            hyperlink,
            zone: None,
        }
    }

    fn reply_clipboard(&mut self, kind: ClipboardKind, data: &[u8]) {
        if let Some(format) = self.clipboard[events::clipboard_slot(kind)].take() {
            self.replies
                .extend_from_slice(format(&String::from_utf8_lossy(data)).as_bytes());
        }
    }

    fn set_palette(&mut self, palette: &Palette) {
        self.base = palette.clone();
    }

    /// 和 sotty-vt 有一处不同：alacritty 处理 `?12h`、`?12l`（闪烁）时，会把当时的默认样式记成程序设的
    /// 样式（`cursor_style.get_or_insert(default)`），之后改默认形状对这个 pane 不再生效，要等
    /// DECSCUSR 0 或 RIS。联调用的后端，不绕开。
    fn set_default_cursor_shape(&mut self, shape: CursorShape) {
        let shape = match shape {
            CursorShape::Block => ACursorShape::Block,
            CursorShape::Underline => ACursorShape::Underline,
            CursorShape::Bar => ACursorShape::Beam,
        };
        if self.config.default_cursor_style.shape == shape {
            return;
        }
        let before = self.cursor().shape;
        self.config.default_cursor_style.shape = shape;
        self.term.set_options(self.config.clone());
        // set_options 会排一个 Title 或 ResetTitle 事件（标题没变），丢掉；其他的留给下一次 pump。
        let mut queued = Vec::new();
        self.listener.take(&mut queued);
        queued.retain(|e| !matches!(e, Event::Title(_) | Event::ResetTitle));
        self.pending.extend(queued);
        if self.cursor().shape != before {
            self.events.push(TermEvent::CursorShapeChanged);
            self.events.push(TermEvent::Damage);
        }
    }

    /// 联调用的后端只清选区和 scrollback，不区分提示符、不删光标行以上的行。alt screen 上和
    /// sotty-vt 一样什么都不做。
    fn clear_to_start(&mut self) -> ClearOutcome {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return ClearOutcome::Ignored;
        }
        self.term.selection = None;
        self.armed = false;
        self.term.clear_screen(ClearMode::Saved);
        ClearOutcome::Cleared
    }

    fn modes(&self) -> Modes {
        let m = *self.term.mode();
        Modes {
            mouse: if m.contains(TermMode::MOUSE_MOTION) {
                MouseTracking::Motion
            } else if m.contains(TermMode::MOUSE_DRAG) {
                MouseTracking::Drag
            } else if m.contains(TermMode::MOUSE_REPORT_CLICK) {
                MouseTracking::Click
            } else {
                MouseTracking::Off
            },
            bracketed_paste: m.contains(TermMode::BRACKETED_PASTE),
            focus_reporting: m.contains(TermMode::FOCUS_IN_OUT),
            alt_screen: m.contains(TermMode::ALT_SCREEN),
            alternate_scroll: m.contains(TermMode::ALTERNATE_SCROLL),
            kitty_keyboard: 0,
        }
    }

    fn program_status(&self) -> &[ProgramStatus] {
        &[]
    }

    fn cwd(&self) -> Option<&str> {
        None
    }

    fn title(&self) -> &str {
        &self.title
    }
}

#[cfg(test)]
mod tests;
