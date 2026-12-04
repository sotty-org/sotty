//! 内核本体：`Terminal` 实现 `sotty_core::TerminalCore`。
//!
//! 解析器和状态分开放：`Parser::advance(&mut State, bytes)`，`State` 实现 `Perform`。

mod checksum;
#[cfg(test)]
mod compress_tests;
mod dcs;
mod dispatch;
mod handoff;
mod keys;
mod links;
mod measure;
mod memory;
mod mirror;
mod mouse;
mod notify;
mod ops;
mod osc;
mod read_view;
mod screen;
mod search;
mod selection;
mod snapshot;
mod status;
mod tcap;
#[cfg(test)]
mod tests;

use std::ops::{ControlFlow, Range};
use std::time::{Duration, Instant};

use sotty_core::{
    ClearOutcome, ClipboardKind, CompressStep, CursorShape, FindOutcome, GridSize, HitInfo,
    Identity, KeyEvent, MirrorFrame, Modes, MouseEvent, MouseTracking, Palette, ProgramStatus,
    RenderSnapshot, SearchMatch, SearchQuery, SearchSpace, SelectOp, SelectionKind, TermConfig,
    TermEvent, TerminalCore, TextCluster, ViewPoint, ViewportScroll,
};

use crate::modes::{Mode, ModeSet};
use crate::parser::Parser;
use crate::storage::{Cell, FxHashMap, PageList, Semantic, Tracked};
pub use memory::MemoryStats;
pub use read_view::{ViewRead, ViewRequest, ViewStart};
use screen::{Cursor, Screen};

/// 解析器之外的全部状态。
pub(crate) struct State {
    cols: u16,
    rows: u16,
    /// cell 的物理像素尺寸，应答 XTWINOPS 用。
    cell_px: (u16, u16),
    primary: Screen,
    alt: Screen,
    alt_active: bool,
    modes: ModeSet,
    /// XTSAVE（`CSI ? Pm s`）存下的 DEC 模式。初值是各模式的默认值，RIS 清回去，DECSTR 不动
    /// （libghostty 的 ModeState.saved）。
    saved_modes: ModeSet,
    /// 滚动区，两端都包含。
    top: u16,
    bottom: u16,
    /// 左右边距（DECSLRM），两端都包含。没设时是整行。只经 `set_lr` 改。
    left: u16,
    right: u16,
    /// 左右边距不是整行。LF、CR、打印这些热路径只看它，不比 `left`、`right`、`cols`（e_scroll
    /// 每行少几条指令）。
    lr_margins: bool,
    tabs: Vec<bool>,
    replies: Vec<u8>,
    events: Vec<TermEvent>,
    /// 这次 feed 开始时 `events` 的长度：BEL 只和这之后的 Bell 合并（[`State::bell`]）。
    feed_start: usize,
    palette: Palette,
    default_palette: Palette,
    title: String,
    icon_title: String,
    /// XTWINOPS 22/23 的标题栈，见 `title_stack_op`。
    title_stack: Vec<dispatch::SavedTitle>,
    cwd: Option<String>,
    /// 和 `cwd` 同一条 OSC 7 里的主机名，见 `TerminalCore::cwd_host`。
    cwd_host: Option<String>,
    identity: Identity,
    /// 程序用 DECSCUSR 1–6 设的光标形状；None 表示没设过（或 DECSCUSR 0、DECSTR、RIS 复位过），用
    /// `default_cursor_shape`。
    cursor_shape: Option<CursorShape>,
    /// 用户配置的光标形状，见 `TerminalCore::set_default_cursor_shape`。
    default_cursor_shape: CursorShape,
    cursor_blink: bool,
    /// 下一次快照整份重写（切屏、RIS、调色板变化、清 scrollback……）。
    full_damage: bool,
    /// DEC 2026：同步更新从什么时候开始。
    sync_since: Option<Instant>,
    sync_timeout: Duration,
    now: Instant,
    prompt_redraw: PromptRedraw,
    /// 主屏的视口停在哪。alt screen 没有 scrollback，视口总在底部；在 alt screen 上滚动、切屏都不动它，
    /// 回到主屏时视口还在原处（libghostty 每个屏各有自己的视口，switchScreen 不动它）。
    viewport: Viewport,
    scrollback_bytes: usize,
    /// REP 重复的字符，字符集转换之前的。
    preceding: Option<char>,
    /// 主屏收到 ED 3 之后还没写过字。这时的 ED 2 不走提示符启发式（差异清单 ed2-after-ed3）。
    scrollback_erased: bool,
    /// 差分测试用：照 libghostty，ED 3 之后的 ED 2 照样走提示符启发式。
    ed2_after_ed3_pushes: bool,
    /// 差分测试用：ED 2 因为紧跟着 ED 3 而改变了结果（不推或者照 libghostty 推）的次数。
    ed2_after_ed3_hits: u32,
    /// 差分测试用：按光标补行时照 libghostty 从活动区顶行数续行。
    reflow_from_active_top: bool,
    links: links::Links,
    status: status::StatusStore,
    /// 主屏视口挪过几次，算进 `Terminal::compression_activity`：回看历史时别急着压。
    viewport_moves: u64,
    /// 测试用：每次 advance 以后把能压的历史页全压掉，见 `compress_all_from_env`。
    compress_all: bool,
    /// 收到过 OSC 7501：之后忽略 OSC 9;4 进度（规范要求 7501 优先）。
    status_seen: bool,
    /// 发出过还没清掉的 OSC 9;4 进度：RIS 时补一个 `Progress(Clear)`。
    progress_shown: bool,
    /// OSC 99 还没收完的分段。
    notifications: notify::Notifications,
    clipboard: sotty_core::ClipboardPolicy,
    /// 还没应答的 OSC 52 读取请求（剪贴板种类、请求用的终止符），按到达顺序。
    /// app 的 `reply_clipboard` 只应答其中最早的同种请求；没有请求时不应答，
    /// 免得把剪贴板内容塞给没问过的程序。
    clipboard_reads: Vec<(ClipboardKind, &'static [u8])>,
    /// xterm modifyOtherKeys 的级别（0、1、2）。
    modify_other_keys: u8,
    /// 鼠标上报的坐标格式：最后打开的那个生效。
    mouse_format: mouse::Format,
    /// 收到过 OSC 133，hit_test 才报告语义区。
    semantic_seen: bool,
    selection: Option<selection::Selection>,
    /// kitty graphics：图片仓库和摆放（两个屏幕共用一个仓库，摆放各自标明屏幕）。
    graphics: crate::graphics::Graphics,
    /// 正在收的 APC（kitty graphics 的 `G...`）；超过上限后不再收，结束时整条丢弃。
    apc: Option<dispatch::Apc>,
    apc_overflow: bool,
    /// 正在收的 DCS（XTGETTCAP、DECRQSS）。
    dcs: Option<dcs::Dcs>,
    /// 应答 DECRQCRA，见 [`Terminal::set_checksum_reports`]。
    checksum_reports: bool,
    /// XTCHECKSUM 选的算法。
    checksum: checksum::Flags,
    /// RIS、DECSTR 恢复成的算法，见 [`Terminal::set_checksum_default`]。
    checksum_default: checksum::Flags,
    /// 搜索用的布局代号（`SearchSpace::layout`）：行的稳定编号重新排过、或者换了一套（resize、切屏、
    /// RIS）时加一。
    layout: u64,
}

/// OSC 133;A 的 `redraw=`：resize 之后 shell 会不会重画提示符（libghostty 的 `shell_redraws_prompt`，
/// 缺省是会）。会的话 resize 时清掉提示符和输入行，见 `State::clear_prompt_for_redraw`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PromptRedraw {
    /// 整个提示符都重画（`redraw=1`，缺省）。
    All,
    /// 只重画最后一行（`redraw=last`，bash）。
    Last,
    /// 不重画（`redraw=0`）。
    Off,
}

/// 视口的三种状态，照 libghostty 的 `PageList.viewport`（PL:690）。视口位置由状态算出来，不单独存：
/// `Pin` 时视口顶行是主屏的视口 pin，新输出、修剪都不用改它。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Viewport {
    /// 跟随输出。
    Active,
    /// 停在最顶上，scrollback 变长、被修剪也一直在顶上。
    Top,
    /// 视口顶行是视口 pin 所在的行。
    Pin,
}

impl State {
    /// 见 [`Terminal::check_invariants`]。
    #[cfg(any(test, feature = "invariants"))]
    fn check(&self, free_slots: bool) {
        for (name, s) in [("主屏", &self.primary), ("alt screen", &self.alt)] {
            s.pages.check_with(free_slots);
            assert_eq!(s.pages.cols(), self.cols, "{name}：页的列数不对");
            let c = s.cursor;
            assert!(c.x < self.cols && c.y < self.rows, "{name}：光标出界 {c:?}");
            // 超链接表回收时只留两个屏幕的页和光标里出现过的 id（retain_used_links），反过来这些 id
            // 必须都还在表里。
            s.pages.for_each_link_id(|id| {
                assert!(
                    self.links.uri(id).is_some(),
                    "{name}：页里的超链接 {id} 不在表里"
                );
            });
            if let Some(id) = c.link {
                assert!(
                    self.links.uri(id).is_some(),
                    "{name}：光标的超链接 {id} 不在表里"
                );
            }
        }
        assert!(
            self.top <= self.bottom && self.bottom < self.rows,
            "滚动区不对"
        );
        assert!(
            self.left <= self.right && self.right < self.cols,
            "左右边距不对"
        );
        assert_eq!(self.tabs.len(), self.cols as usize, "tab 位个数不对");
    }

    /// 见 `Terminal::compress_step`。
    fn compress_step(&mut self) -> bool {
        let pages = &self.primary.pages;
        let rows = self.rows as usize;
        let top = pages.history() - self.viewport_offset();
        let first = pages.first_stable();
        let mut keep = Vec::with_capacity(3);
        keep.push(top..top + rows);
        if let Some(sel) = self.selection.filter(|s| !s.alt) {
            for p in [sel.anchor, sel.head] {
                if let Some(i) = p.0.checked_sub(first) {
                    keep.push(i as usize..i as usize + 1);
                }
            }
        }
        self.primary.pages.compress_step(&keep)
    }

    /// 视口底部离最新一行有多少行；0 表示跟随输出。
    fn viewport_offset(&self) -> usize {
        if self.alt_active {
            return 0;
        }
        let pages = &self.primary.pages;
        let history = pages.history();
        match self.viewport {
            Viewport::Active => 0,
            Viewport::Top => history,
            Viewport::Pin => {
                let top = (self.primary.viewport_pin().row - pages.first_stable()) as usize;
                history.saturating_sub(top)
            }
        }
    }

    /// resize 之后，主屏的光标在提示符或输入区里（不在命令输出里）、shell 会重画时，清掉提示符：
    /// `All` 从提示符的开头清到最后一行，`Last` 只清光标那一行。只清格子，行的标记（提示符、软换行）
    /// 不动，也不删行，shell 重画时要用这些位置（libghostty 的 `clearPromptForRedraw`，Screen.zig:2287）。
    /// 往上找不到提示符的开头就不清；提示符下面压着命令输出时也不清，见 `prompt_rows_hold_output`。
    fn clear_prompt_for_redraw(&mut self) {
        let Some(rows) = self.prompt_rows() else {
            return;
        };
        if self.prompt_rows_hold_output(rows.clone()) {
            return;
        }
        self.clear_rows(rows);
    }

    fn clear_rows(&mut self, rows: Range<usize>) {
        let pages = &mut self.primary.pages;
        let cols = pages.cols() as usize;
        pages.for_rows_mut(rows, |mut r| r.fill(0, cols, Cell::BLANK));
    }

    /// `clear_prompt_for_redraw` 要清的行（主屏整个屏幕的行号），不清时是 `None`。
    fn prompt_rows(&self) -> Option<Range<usize>> {
        let screen = &self.primary;
        if self.prompt_redraw == PromptRedraw::Off || screen.cursor.semantic == Semantic::Output {
            return None;
        }
        let pages = &screen.pages;
        let row = pages.history() + screen.cursor.y as usize;
        match self.prompt_redraw {
            PromptRedraw::Last => Some(row..row + 1),
            _ => {
                let start = selection::prompt_start(pages, row)?;
                Some(start..pages.history() + self.rows as usize)
            }
        }
    }

    /// 要清的行里压着命令输出。标记只丢了一半时会这样，往上找到的提示符开头不是这次的，从那里清会把
    /// 输出清掉。这时不清：libghostty 照清，这里有意不同（差异清单 prompt-redraw-keeps-output），丢输出比
    /// 提示符没重画干净严重。算压着输出的有：
    /// - 开头那一行下面的行里有输出文字：133;D 之后只发了 B、没发 A，或者提示符那一行被 DL 删掉了，中间
    ///   夹着上一条命令的输出；
    /// - 开头那一行里，第一个提示符或输入格之前有输出文字：输出末尾没换行就发了 B（`Last` 时光标那一行）
    ///   或 133;P（P 不先 fresh-line）；
    /// - 开头那一行里，输入文字之后有输出文字：133;C 没换行，命令的输出接在同一行上，之后只发了 B。
    ///
    /// 开头那一行的其余位置不查：133;A 可能写在一行原有的输出上，提示符后面残留着输出文字，还没输入时
    /// 这些照清。用户输入了以后，残留的文字在输入后面，按第三条不清（libghostty 清）；这样不丢东西，只是
    /// 提示符没重画干净。提示符之后没输入就开始输出（133;C 不换行）、之后只发 B 的，格子上和残留的文字
    /// 分不出来，照清，和 libghostty 一样。
    ///
    /// 压着的页解进临时页读，不改页的状态。
    fn prompt_rows_hold_output(&self, rows: Range<usize>) -> bool {
        let (mut i, mut hold) = (rows.start, false);
        self.primary.pages.scan_rows(rows.start, |page, r| {
            let mut text = page.cells(r).iter().filter(|c| c.has_text());
            hold = if i == rows.start {
                let (mut prompt, mut input) = (false, false);
                text.any(|c| {
                    match c.semantic() {
                        Semantic::Output => return !prompt || input,
                        Semantic::Prompt => prompt = true,
                        Semantic::Input => (prompt, input) = (true, true),
                    }
                    false
                })
            } else {
                text.any(|c| c.semantic() == Semantic::Output)
            };
            i += 1;
            if hold || i >= rows.end {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        hold
    }

    /// 滚动视口，规则照 libghostty 的 `PageList.scroll`（PL:3296-3505）：只有进入或停在 `Pin` 时才挪
    /// 视口 pin；滚到顶、回到底部只改状态，pin 留在原处。
    fn scroll_viewport(&mut self, scroll: ViewportScroll) {
        if self.alt_active {
            return;
        }
        // 没有 scrollback 时视口总在底部（PL:3300）。
        if !self.primary.pages.keeps_history() {
            self.viewport = Viewport::Active;
            return;
        }
        let pages = &self.primary.pages;
        let (history, first) = (pages.history() as i64, pages.first_stable());
        let last = history + self.rows as i64 - 1;
        // 正数往上（往回看历史）。
        let up = match scroll {
            ViewportScroll::Lines(n) => n as i64,
            ViewportScroll::Pages(n) => n as i64 * self.rows as i64,
            ViewportScroll::Top => {
                self.viewport = Viewport::Top;
                return;
            }
            ViewportScroll::Bottom => {
                self.viewport = Viewport::Active;
                return;
            }
            ViewportScroll::Reveal(row) => {
                self.reveal(row);
                return;
            }
            ViewportScroll::PrevPrompt | ViewportScroll::NextPrompt => {
                let dir = if scroll == ViewportScroll::PrevPrompt {
                    -1
                } else {
                    1
                };
                // 提示符在活动区里就回到底部，否则 pin 到提示符那一行；找不到就不动（PL:3554-3561）。
                match self.prompt_row(dir) {
                    Some(row) if row as i64 >= history => self.viewport = Viewport::Active,
                    Some(row) => {
                        self.primary.viewport_pin = Tracked {
                            row: first + row as u64,
                            col: 0,
                        };
                        self.viewport = Viewport::Pin;
                    }
                    None => {}
                }
                return;
            }
        };
        match self.viewport {
            // 在顶上往上、在底部往下：不动。
            Viewport::Top if up >= 0 => {}
            Viewport::Active if up <= 0 => {}
            // 已经 pin 住：只挪 pin 的行，列不变（upOverflow、downOverflow）。越过顶就到顶，进了活动区就
            // 回到底部，这两种情况 pin 都不动。
            Viewport::Pin => {
                let pin = self.primary.viewport_pin();
                let row = (pin.row - first) as i64 - up;
                if row < 0 {
                    self.viewport = Viewport::Top;
                } else if row >= history {
                    self.viewport = Viewport::Active;
                } else if up != 0 {
                    self.primary.viewport_pin = Tracked {
                        row: first + row as u64,
                        col: pin.col,
                    };
                }
            }
            // 从顶上或底部出发：从视口顶行的第 0 列挪，到头就停在头上。进了活动区算底部，停在第一行算
            // 顶上，其余 pin 住（PL:3470-3503）。
            Viewport::Top | Viewport::Active => {
                let from = if self.viewport == Viewport::Top {
                    0
                } else {
                    history
                };
                let row = (from - up).clamp(0, last);
                if row >= history {
                    self.viewport = Viewport::Active;
                } else if row == 0 {
                    self.viewport = Viewport::Top;
                } else {
                    self.primary.viewport_pin = Tracked {
                        row: first + row as u64,
                        col: 0,
                    };
                    self.viewport = Viewport::Pin;
                }
            }
        }
    }

    /// `ViewportScroll::Reveal`：第 `row` 行（稳定编号）不在视口里时，历史里的行滚到视口中间（到顶就停在
    /// 顶上），活动区里的行回到底部（跟随输出，不把视口 pin 在活动区附近）。已经修剪掉、或者还没有的行
    /// 不动。只在主屏上调（alt screen 的视口不动）。
    fn reveal(&mut self, row: u64) {
        let pages = &self.primary.pages;
        let (first, history) = (pages.first_stable(), pages.history());
        let rows = self.rows as usize;
        let Some(i) = row.checked_sub(first).map(|i| i as usize) else {
            return;
        };
        let top = history - self.viewport_offset();
        if i >= history + rows || (top..top + rows).contains(&i) {
            return;
        }
        if i >= history {
            self.viewport = Viewport::Active;
            return;
        }
        let t = i.saturating_sub(rows / 2);
        if t == 0 {
            self.viewport = Viewport::Top;
        } else {
            self.primary.viewport_pin = Tracked {
                row: first + t as u64,
                col: 0,
            };
            self.viewport = Viewport::Pin;
        }
    }

    #[inline]
    fn screen(&self) -> &Screen {
        if self.alt_active {
            &self.alt
        } else {
            &self.primary
        }
    }

    #[inline]
    fn screen_mut(&mut self) -> &mut Screen {
        if self.alt_active {
            &mut self.alt
        } else {
            &mut self.primary
        }
    }

    fn reply(&mut self, bytes: &[u8]) {
        self.replies.extend_from_slice(bytes);
    }

    fn sync_active(&self) -> bool {
        self.sync_since
            .is_some_and(|t| self.now < t + self.sync_timeout)
    }
}

/// 网格尺寸的上限。8K 屏、很小的字号大约是 1900 列；再大没有意义，只会让一页的分配失控
/// （65535×65535 要约 34 GB）。
pub const MAX_COLS: u16 = 2048;
pub const MAX_ROWS: u16 = 1024;

fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(2, MAX_COLS), rows.clamp(1, MAX_ROWS))
}

fn default_tabs(cols: u16) -> Vec<bool> {
    (0..cols).map(|i| i > 0 && i % 8 == 0).collect()
}

/// 测试用：设了环境变量 `SOTTY_VT_COMPRESS_ALL`，每次 advance 以后把能压的历史页全压掉
/// （`Terminal::set_compress_all`），现有的测试和差分测试就能在压缩下再跑一遍。产品构建里总是 false。
fn compress_all_from_env() -> bool {
    #[cfg(any(test, feature = "invariants"))]
    return std::env::var_os("SOTTY_VT_COMPRESS_ALL").is_some();
    #[cfg(not(any(test, feature = "invariants")))]
    false
}

/// Sotty 的终端内核。
pub struct Terminal {
    id: u64,
    /// 上次写快照时的序号（和 `RenderSnapshot::source` 对照）。
    seq: u64,
    /// 远程副本流的末尾位置（[`MirrorFrame`]）：一直在数，开始记流时快照才有位置。
    pos: u64,
    mirror: Option<mirror::Log>,
    parser: Parser,
    st: State,
}

impl Terminal {
    /// Mac 这边直接改状态的唯一入口（⌘K、换调色板、子进程退出、同步更新超时……）：不来自程序输出、
    /// 也不是改尺寸，副本重放不出来（用的是 Mac 的设置和时钟）。`change` 改了状态就返回 Some，流在这里
    /// 断开，位置也前进一格：之后哪个读者先重取快照、在新位置建了日志，停在旧位置的读者照样读不到
    /// （`mirror_read` 返回 None），各自重取快照。程序输出和改尺寸由 `advance`、
    /// `resize` 记进流；别的改法都走这里，漏了的由副本的校验值（[`Terminal::mirror_digest`]）发现。
    fn host<R>(&mut self, change: impl FnOnce(&mut State) -> Option<R>) -> Option<R> {
        let changed = change(&mut self.st);
        if changed.is_some() {
            self.mirror = None;
            self.pos += 1;
        }
        changed
    }

    pub fn new(config: TermConfig) -> Terminal {
        let GridSize { cols, rows, .. } = config.size;
        let (cols, rows) = clamp_size(cols, rows);
        let mut parser = Parser::new();
        // OSC 52 的 base64 比原文大 4/3，再留一点给前缀。
        parser.set_osc_limit(
            (config.clipboard.max_bytes / 3 * 4 + 64).max(crate::parser::DEFAULT_OSC_LIMIT),
        );
        Terminal {
            id: sotty_core::new_terminal_id(),
            seq: 0,
            pos: 0,
            mirror: None,
            parser,
            st: State {
                cols,
                rows,
                cell_px: (config.size.cell_width_px, config.size.cell_height_px),
                primary: Screen::new(cols, rows, config.scrollback_bytes),
                alt: Screen::new(cols, rows, 0),
                alt_active: false,
                modes: ModeSet::default(),
                saved_modes: ModeSet::default(),
                top: 0,
                bottom: rows - 1,
                left: 0,
                right: cols - 1,
                lr_margins: false,
                tabs: default_tabs(cols),
                replies: Vec::new(),
                events: Vec::new(),
                feed_start: 0,
                palette: config.palette.clone(),
                default_palette: config.palette,
                title: String::new(),
                icon_title: String::new(),
                title_stack: Vec::new(),
                cwd: None,
                cwd_host: None,
                identity: config.identity,
                cursor_shape: None,
                default_cursor_shape: CursorShape::Block,
                cursor_blink: false,
                full_damage: true,
                sync_since: None,
                sync_timeout: config.sync_timeout,
                now: Instant::now(),
                prompt_redraw: PromptRedraw::All,
                viewport: Viewport::Active,
                scrollback_bytes: config.scrollback_bytes,
                preceding: None,
                scrollback_erased: false,
                ed2_after_ed3_pushes: false,
                ed2_after_ed3_hits: 0,
                reflow_from_active_top: false,
                links: Default::default(),
                status: Default::default(),
                viewport_moves: 0,
                compress_all: compress_all_from_env(),
                status_seen: false,
                progress_shown: false,
                notifications: Default::default(),
                clipboard: config.clipboard,
                clipboard_reads: Vec::new(),
                modify_other_keys: 0,
                mouse_format: mouse::Format::X10,
                semantic_seen: false,
                selection: None,
                graphics: Default::default(),
                apc: None,
                apc_overflow: false,
                dcs: None,
                checksum_reports: false,
                checksum: Default::default(),
                checksum_default: Default::default(),
                layout: 0,
            },
        }
    }

    /// 粘贴的内容会不会被当成命令执行（含换行、回车，或者 bracketed paste 的结束标记）。
    /// 不安全时 app 应该先请用户确认。和终端当前模式无关，偏保守（libghostty 的规则）。
    pub fn paste_is_safe(text: &str) -> bool {
        !text.contains(['\n', '\r']) && !text.contains("\x1b[201~")
    }

    /// 光标的完整状态，差分测试用（快照里没有 pending wrap）。
    pub fn cursor_state(&self) -> (u16, u16, bool) {
        let c = &self.st.screen().cursor;
        (c.x, c.y, c.pending_wrap)
    }

    /// 光标在不在提示符上，⌘K 据此决定要不要让 shell 重画提示符（`clear_to_start`）。差分测试用。
    pub fn cursor_at_prompt(&self) -> bool {
        self.st.cursor_at_prompt()
    }

    /// 检查内部约定，不对就 panic：两个屏幕的页（槽位、旁表和格子的标记一一对应、宽字符成对、样式表）
    /// 和 scrollback 的账，页里和光标上的超链接 id 都还在超链接表里，光标、滚动区、左右边距在屏内，
    /// tab 位和列数一样多。看不见的错（旁表里的孤儿项、丢了行标志）只有这样才查得出来。
    ///
    /// `free_slots` 为 true 时还扫每页的空闲槽位是不是空白：这一项要扫几乎整页，差分测试默认不开
    /// （sotty-vt-difftest 的 README）。
    ///
    /// 故意不查的（允许的松弛，以后要收紧先看这里）：
    /// - GRAPHEME、LINK 行标志可以多置（本行已经没有项）：`RowMut::set`、`move_cells` 的源行、
    ///   `drop_side` 都不清标志。标志只决定走不走慢路径，多置只会慢。
    /// - `len` 以内可以有空白格子：`len` 是"可能非空"的上界（`Row` 的文档）。
    /// - 超链接表里可以有没人用的 id：回收是摊还的，表长到存活数的 2 倍才回收。
    /// - DECSC 存的光标可以在屏外：resize 不收缩它，`restore_cursor` 恢复时按当前尺寸夹。
    /// - WRAP_CONT 不一定和上一行的 WRAPPED 成对：清屏、IL、DL 只清本行的标记（`RowFlags::WRAP_CONT`
    ///   的文档，libghostty 相同）。
    /// - PLACEHOLDER 行标志是"写过"，不是"现在有"，可以多置。
    /// - `pending_wrap` 为 true 时不要求光标在右边距或最后一列：没核实过 resize 之后是不是总成立。
    #[cfg(any(test, feature = "invariants"))]
    #[doc(hidden)]
    pub fn check_invariants(&self, free_slots: bool) {
        self.st.check(free_slots);
    }

    /// 整个屏幕（scrollback 加活动区）第 `i` 行哪些格子受保护（DECSCA、SPA），行号同
    /// [`Terminal::snapshot_from`]。快照里没有这一项。差分测试用。
    #[doc(hidden)]
    pub fn row_protected(&self, i: usize) -> Vec<bool> {
        let mut out = Vec::new();
        self.st.screen().pages.scan_rows(i, |page, row| {
            out = page.cells(row).iter().map(|c| c.is_protected()).collect();
            ControlFlow::Break(())
        });
        out
    }

    /// 活动区第 `y` 行的 OSC 133 标记：(133;A 的行, 提示符的续行)。差分测试用。
    pub fn row_prompt_marks(&self, y: u16) -> (bool, bool) {
        use crate::storage::RowFlags;
        let s = self.st.screen();
        let flags = s.pages.tail().rows[s.row_index(y)].flags;
        (
            flags.contains(RowFlags::PROMPT),
            flags.contains(RowFlags::PROMPT_CONT),
        )
    }

    /// 活动区第 `y` 行是不是从上一行软换行接下来的续行（libghostty 的 `wrap_continuation`）。差分测试用。
    #[doc(hidden)]
    pub fn row_wrap_continuation(&self, y: u16) -> bool {
        let s = self.st.screen();
        let flags = s.pages.tail().rows[s.row_index(y)].flags;
        flags.contains(crate::storage::RowFlags::WRAP_CONT)
    }

    /// 现在 resize 的话，提示符会因为下面压着命令输出而不清（差异清单 prompt-redraw-keeps-output）。
    /// resize 之后调用，说的就是刚才那次 resize 有没有因此不清：清了的话那些行已经空了。差分测试用。
    #[doc(hidden)]
    pub fn prompt_redraw_keeps_output(&self) -> bool {
        self.st
            .prompt_rows()
            .is_some_and(|rows| self.st.prompt_rows_hold_output(rows))
    }

    /// 照 libghostty 清掉提示符，不管下面压没压着输出。随机差分在 [`Terminal::prompt_redraw_keeps_output`]
    /// 之后调用，两边就一样了，可以接着比其余的部分。
    #[doc(hidden)]
    pub fn clear_prompt_ignoring_output(&mut self) {
        if let Some(rows) = self.st.prompt_rows() {
            self.st.clear_rows(rows);
            self.st.full_damage = true;
        }
    }

    /// 程序还没用 OSC 133;A 的 `redraw=` 声明过时，resize 要不要清掉提示符交给 shell 重画。缺省是要，
    /// 和 Ghostty 一样；libghostty-vt 的 C API 缺省不要（c/terminal.zig:1044），差分测试用它对齐。
    /// RIS 之后两边都回到"要"。
    #[doc(hidden)]
    pub fn set_prompt_redraw(&mut self, on: bool) {
        self.st.prompt_redraw = if on {
            PromptRedraw::All
        } else {
            PromptRedraw::Off
        };
    }

    /// 应答 DECRQCRA（矩形区域的校验和），默认不应答：程序可以一格一格地算校验和，把屏幕上的内容
    /// （包括别的程序的输出）读回去。不应答时 XTCHECKSUM 也忽略。RIS 不改这一项。
    ///
    /// 只给一致性测试（esctest、差分测试）打开。一条请求只有几个字节，算的量却和矩形一样大：复查员实测
    /// 200×50 的屏幕上 1 MiB 的请求要算 4.62 s，攒下 2.9 MB 应答。
    pub fn set_checksum_reports(&mut self, on: bool) {
        self.st.checksum_reports = on;
    }

    /// DECRQCRA 默认的算法，取值和 XTCHECKSUM（`CSI Ps # y`）一样，默认 0（DEC 的算法）。相当于 xterm 的
    /// `checksumExtension` 资源：马上生效，RIS 和 DECSTR 也恢复成它。
    ///
    /// 和 [`Terminal::set_checksum_reports`] 一样只给一致性测试用，产品里不调。esctest 要求设成 23。
    pub fn set_checksum_default(&mut self, bits: u16) {
        self.st.checksum_default = checksum::Flags::from_bits(bits);
        self.st.checksum = self.st.checksum_default;
    }

    /// ED 3 之后紧跟着的 ED 2 照 libghostty 走提示符启发式（差异清单 ed2-after-ed3）。随机差分打开它，
    /// 其余部分照常比；[`Terminal::ed2_after_ed3_hits`] 记这条规则起作用的次数。
    #[doc(hidden)]
    pub fn set_ed2_after_ed3_pushes(&mut self, on: bool) {
        self.st.ed2_after_ed3_pushes = on;
    }

    /// ED 2 因为紧跟着 ED 3 而和缺省规则走法不同的次数（不论 [`Terminal::set_ed2_after_ed3_pushes`]）。
    #[doc(hidden)]
    pub fn ed2_after_ed3_hits(&self) -> u32 {
        self.st.ed2_after_ed3_hits
    }

    /// 上一次 resize 时主屏按光标补行比 libghostty 多补了几行（差异清单 reflow-keeps-history-out）。
    /// 多补的行把活动区往下挪：libghostty 活动区最上面这么多行，在 sotty 里留在 scrollback 末尾，
    /// 活动区底部多出同样多的空行。差分测试用。打开
    /// [`Terminal::set_reflow_counts_from_active_top`] 时不多补，这里是不打开时会多补的行数。
    #[doc(hidden)]
    pub fn reflow_kept_out(&self) -> usize {
        self.st.primary.pages.kept_out
    }

    /// 按光标补行时照 libghostty 从活动区顶行数续行（差异清单 reflow-keeps-history-out）。随机差分
    /// 打开它，多补行之后也能接着比；[`Terminal::reflow_kept_out`] 照样记 sotty 的数法会多补几行。
    #[doc(hidden)]
    pub fn set_reflow_counts_from_active_top(&mut self, on: bool) {
        self.st.reflow_from_active_top = on;
    }

    /// 压一页主屏的历史（`docs/design/sotty-vt-compress.md`）。压了返回 true，可能还有；没有能压的页了
    /// 返回 false。视口里的行、主屏选区两端所在的页不压。不改 [`Terminal::compression_activity`]。
    pub fn compress_step(&mut self) -> bool {
        self.st.compress_step()
    }

    /// 主屏页结构和视口的变化计数：换页、修剪、resize、清 scrollback、页解开、视口移动。只改活动区格子
    /// 的输出不算。宿主看到它变了，就把空闲计时重新开始，空闲了再调 [`Terminal::compress_step`]。
    pub fn compression_activity(&self) -> u64 {
        self.st.primary.pages.activity() + self.st.viewport_moves
    }

    /// 主屏累计解开过的页数。测试用：正常在底部输出时不该解开任何页。
    #[doc(hidden)]
    pub fn unpacked_pages(&self) -> u64 {
        self.st.primary.pages.unpacked()
    }

    /// 每次 advance 以后把能压的历史页全压掉。测试用：压着的页和常驻的页读出来必须一样。
    #[doc(hidden)]
    pub fn set_compress_all(&mut self, on: bool) {
        self.st.compress_all = on;
    }

    /// 视口顶行在整个屏幕（scrollback 加活动区）里的行号，和 libghostty 滚动条的 offset 一样。
    #[doc(hidden)]
    pub fn viewport_top(&self) -> usize {
        self.history() - self.st.viewport_offset()
    }

    /// 选区的两端（anchor, head），不排序、不扩展，行号是整个屏幕里的行号。端点所在的行被修剪掉时
    /// 夹到 (0, 0)，选区作废时返回 None。`Arm` 记下、还没生效的起点也返回（两端相同）。差分测试用。
    #[doc(hidden)]
    pub fn selection_ends(&self) -> Option<((usize, u16), (usize, u16))> {
        self.st.selection_ends()
    }

    /// 选区排好序、按选词 / 选行扩展以后的两端 (start, end)，行号是整个屏幕里的行号；选区作废或还没
    /// 生效时返回 None。差分测试用。
    #[doc(hidden)]
    pub fn selection_bounds(&self) -> Option<((usize, u16), (usize, u16))> {
        self.st.selection_bounds_screen()
    }

    /// scrollback 行数（当前屏幕）。
    pub fn history(&self) -> usize {
        if self.st.alt_active {
            0
        } else {
            self.st.primary.pages.history()
        }
    }

    pub fn is_alt_screen(&self) -> bool {
        self.st.alt_active
    }

    pub fn cursor_visible(&self) -> bool {
        self.st.modes.get(Mode::CursorVisible)
    }

    /// kitty graphics 的图片仓库，差分测试用。
    #[doc(hidden)]
    pub fn kitty_images(&self) -> Vec<crate::KittyImageInfo> {
        self.st.graphics.image_infos()
    }

    /// 当前屏幕上的 kitty 摆放（不含 Unicode placeholder 换算出的），差分测试用。视口按没有滚动算。
    #[doc(hidden)]
    pub fn kitty_placements(&self) -> Vec<crate::KittyPlacementInfo> {
        let pages = &self.st.screen().pages;
        let top = pages.first_stable() + pages.history() as u64;
        self.st.graphics.placement_infos(
            self.st.alt_active,
            top,
            pages.first_kept(),
            self.st.cell_px,
        )
    }
}

impl Terminal {
    fn key_modes(&self) -> keys::KeyModes {
        let m = self.st.modes;
        keys::KeyModes {
            kitty: self.st.screen().kitty.flags,
            cursor_app: m.get(Mode::CursorKeys),
            keypad_app: m.get(Mode::KeypadNumeric),
            newline: m.get(Mode::Newline),
            modify_other_keys: self.st.modify_other_keys,
        }
    }
}

impl TerminalCore for Terminal {
    fn advance(&mut self, bytes: &[u8], now: Instant) {
        self.st.now = now;
        if bytes.is_empty() {
            return;
        }
        if let Some(m) = &mut self.mirror {
            m.output(self.pos, bytes);
        }
        self.pos += bytes.len() as u64;
        let was_held = self.st.sync_active();
        self.st.feed_start = self.st.events.len();
        self.parser.advance(&mut self.st, bytes);
        if !self.st.sync_active() || !was_held {
            self.st.events.push(TermEvent::Damage);
        }
        if self.st.compress_all {
            while self.st.compress_step() {}
        }
    }

    fn take_replies(&mut self, out: &mut Vec<u8>) {
        out.append(&mut self.st.replies);
    }

    fn drain_events(&mut self, out: &mut Vec<TermEvent>) {
        out.append(&mut self.st.events);
    }

    fn tick(&mut self, now: Instant) -> Option<Instant> {
        self.st.now = now;
        let deadline = self.st.sync_since? + self.st.sync_timeout;
        if now < deadline {
            return Some(deadline);
        }
        self.host(|st| {
            st.sync_since = None;
            st.modes.set(Mode::SyncOutput, false);
            st.events.push(TermEvent::Damage);
            Some(())
        });
        None
    }

    fn on_child_exit(&mut self) {
        self.host(|st| {
            for change in st.status.end_of_program() {
                st.events.push(TermEvent::ProgramStatus(change));
            }
            st.reset_keyboard_modes();
            Some(())
        });
    }

    fn resize(&mut self, size: GridSize) {
        if let Some(m) = &mut self.mirror {
            m.resize(self.pos, size);
        }
        self.pos += 1;
        let (cols, rows) = clamp_size(size.cols, size.rows);
        self.st.cell_px = (size.cell_width_px, size.cell_height_px);
        self.st.graphics.set_cell_px(self.st.cell_px);
        // resize 结束同步更新（libghostty 的 ghostty_terminal_resize 也这样做）：程序收到
        // SIGWINCH 后会整屏重画，旧的同步块没有意义了，而渲染端需要新尺寸的内容。格子数没变、只改了
        // 像素尺寸时也结束（Terminal.zig:4116，在尺寸没变提前返回之前）。
        self.st.sync_since = None;
        self.st.modes.set(Mode::SyncOutput, false);
        if (cols, rows) == (self.st.cols, self.st.rows) {
            return;
        }
        let st = &mut self.st;
        st.layout += 1;
        // 只有主屏、并且 DECAWM 开着才 reflow（libghostty 相同）。
        let reflow = st.modes.get(Mode::Autowrap);
        for (alt, screen) in [(false, &mut st.primary), (true, &mut st.alt)] {
            // 跟着内容走的位置用行的稳定编号记，交给 PageList 换算：光标、保存的光标、图片锚点。
            let active_top = |pages: &PageList| pages.first_stable() + pages.history() as u64;
            let top = active_top(&screen.pages);
            let at = |c: &Cursor| Tracked {
                row: top + c.y as u64,
                col: c.x,
            };
            let mut cursor = at(&screen.cursor);
            let mut tracked = Vec::new();
            if let Some(saved) = &screen.saved {
                tracked.push(at(&saved.cursor));
            }
            let anchors = st.graphics.anchors(alt);
            let first_anchor = tracked.len();
            tracked.extend(anchors.iter().map(|&(row, col)| Tracked { row, col }));
            // 主屏的视口 pin 也是跟踪点：reflow 时它所在的行至少写一格，变矮时它所在的空行不去掉
            // （PL:3222-3230）。从没滚动过时它在第一行第 0 列。
            let pin_at = tracked.len();
            if !alt {
                tracked.push(screen.viewport_pin());
            }
            // 选区两端也跟着内容走（libghostty 的选区就是两个跟踪点）。已修剪的端点先夹到最早一行的行首，
            // 和画选区时一样。
            let sel_at = tracked.len();
            let sel = st.selection.filter(|s| s.alt == alt);
            if let Some(s) = sel {
                let first = screen.pages.first_stable();
                let clamp = |p: (u64, u16)| if p.0 < first { (first, 0) } else { p };
                // 选行的两端 resize 以后重算（`relocate_line_ends`），不跟踪。
                let word = s.ends.filter(|_| s.kind == SelectionKind::Word);
                for (row, col) in [s.anchor, s.head]
                    .into_iter()
                    .chain(word.map(|(a, b)| [a, b]).into_iter().flatten())
                {
                    let (row, col) = clamp((row, col));
                    tracked.push(Tracked { row, col });
                }
            }
            let pin = (!alt).then_some(pin_at);
            screen.pages.count_from_active_top = st.reflow_from_active_top;
            let (_, pin_active) =
                screen
                    .pages
                    .resize(cols, rows, reflow && !alt, &mut cursor, &mut tracked, pin);
            let top = active_top(&screen.pages);
            if !alt {
                // 不 reflow 时跟踪点的列不变，夹到最后一列（PL:2837-2839）。
                let pin = tracked[pin_at];
                screen.viewport_pin = Tracked {
                    row: pin.row,
                    col: pin.col.min(cols - 1),
                };
                // pin 落进了活动区（resize 中途或结束时）：回到底部（PL:1329-1334）。
                if st.viewport == Viewport::Pin && (pin_active || pin.row >= top) {
                    st.viewport = Viewport::Active;
                }
            }
            if let (Some(sel), Some(s)) = (&mut st.selection, sel) {
                // 不 reflow 时列不变，夹到最后一列。
                let end = |t: Tracked| (t.row, t.col.min(cols - 1));
                sel.anchor = end(tracked[sel_at]);
                sel.head = end(tracked[sel_at + 1]);
                if s.kind == SelectionKind::Word && sel.ends.is_some() {
                    sel.ends = Some((end(tracked[sel_at + 2]), end(tracked[sel_at + 3])));
                }
                // Block 选区在列数变了时清掉：reflow 之后矩形框住的是另一块内容
                // （差异清单 block-selection-cleared-on-cols）。
                if s.kind == SelectionKind::Block && cols != st.cols {
                    st.selection = None;
                }
            }
            // 落到活动区以外（推进了 scrollback）的放到 (0,0)。之后如果有 pending wrap、而光标已经不在
            // 最后一列，取消 pending wrap 并右移一格；正好在最后一列（比如正好填满新的一行）时保留。
            // 这几条都跟 libghostty 的 `Screen.resize`。
            let place = |c: &mut Cursor, t: Tracked| {
                if t.row < top || t.row >= top + rows as u64 {
                    c.x = 0;
                    c.y = 0;
                } else {
                    c.y = (t.row - top) as u16;
                    c.x = t.col.min(cols - 1);
                }
                if c.pending_wrap && c.x != cols - 1 {
                    c.pending_wrap = false;
                    c.x += 1;
                }
            };
            place(&mut screen.cursor, cursor);
            if let Some(saved) = &mut screen.saved {
                let t = tracked[0];
                // 保存的光标推进了 scrollback 时连 pending wrap 一起清掉。没有 scrollback 的屏上，
                // libghostty 删掉历史时把被删行上的点挪到第 0 行开头，这时 pending wrap 照常处理。
                if screen.pages.keeps_history() && (t.row < top || t.row >= top + rows as u64) {
                    saved.cursor.pending_wrap = false;
                }
                place(&mut saved.cursor, t);
            }
            let moved: FxHashMap<(u64, u16), (u64, u16)> = anchors
                .iter()
                .zip(&tracked[first_anchor..pin_at])
                .map(|(&old, t)| (old, (t.row, t.col)))
                .filter(|(old, new)| old != new)
                .collect();
            if !moved.is_empty() {
                st.graphics.remap_anchors(alt, &moved);
            }
            screen.scrolled = 0;
            screen.pen_changed();
        }
        st.cols = cols;
        st.rows = rows;
        st.top = 0;
        st.bottom = rows - 1;
        st.set_lr(0, cols - 1);
        st.clear_prompt_for_redraw();
        st.relocate_line_ends();
        // 列数变了，tab stop 重置成每 8 列一个，程序设过的都丢掉；只改行数时不动（libghostty 的
        // Terminal.resize 相同，§7 决定 3）。
        if st.tabs.len() != cols as usize {
            st.tabs = default_tabs(cols);
        }
        st.full_damage = true;
        st.events.push(TermEvent::Damage);
    }

    fn grid_size(&self) -> Option<GridSize> {
        Some(GridSize {
            cols: self.st.cols,
            rows: self.st.rows,
            cell_width_px: self.st.cell_px.0,
            cell_height_px: self.st.cell_px.1,
        })
    }

    fn read_view(&self, request: ViewRequest, out: &mut RenderSnapshot) -> Option<ViewRead> {
        Some(Terminal::read_view(self, request, out))
    }

    fn snapshot(&mut self, snap: &mut RenderSnapshot) {
        self.write_snapshot(snap);
    }

    fn rows_below_viewport(&self, max: usize, out: &mut Vec<sotty_core::Row>) {
        self.write_rows_below_viewport(max, out);
    }

    fn encode_key(&self, event: &KeyEvent, out: &mut Vec<u8>) -> bool {
        keys::encode(event, &self.key_modes(), out)
    }

    fn encode_text(&self, text: &str, out: &mut Vec<u8>) -> bool {
        out.extend_from_slice(text.as_bytes());
        !text.is_empty()
    }

    fn measure_text(&self, text: &str, out: &mut Vec<TextCluster>) {
        measure::measure(text, self.st.modes.get(Mode::GraphemeCluster), out);
    }

    fn encode_mouse(&self, event: &MouseEvent, out: &mut Vec<u8>) -> bool {
        let m = self.st.modes;
        let tracking = if m.get(Mode::MouseMotion) {
            mouse::Tracking::Any
        } else if m.get(Mode::MouseDrag) {
            mouse::Tracking::Button
        } else if m.get(Mode::MouseClick) {
            mouse::Tracking::Normal
        } else if m.get(Mode::MouseX10) {
            mouse::Tracking::X10
        } else {
            mouse::Tracking::Off
        };
        mouse::encode(event, tracking, self.st.mouse_format, out)
    }

    fn encode_focus(&self, focused: bool, out: &mut Vec<u8>) -> bool {
        if !self.st.modes.get(Mode::FocusEvents) {
            return false;
        }
        out.extend_from_slice(if focused { b"\x1b[I" } else { b"\x1b[O" });
        true
    }

    fn encode_paste(&self, text: &str, out: &mut Vec<u8>) {
        // 和 libghostty 一致：能用来注入或触发信号的控制字节换成空格（ESC 换掉之后，文本里的
        // ESC[201~ 也就无法提前结束 bracketed paste）；不在 bracketed paste 里时换行改成回车。
        const STRIP: &[u8] = &[
            0x00, 0x03, 0x04, 0x05, 0x08, 0x0f, 0x11, 0x12, 0x13, 0x15, 0x16, 0x17, 0x1a, 0x1b,
            0x1c, 0x7f,
        ];
        let bracketed = self.st.modes.get(Mode::BracketedPaste);
        if bracketed {
            out.extend_from_slice(b"\x1b[200~");
        }
        out.extend(text.bytes().map(|b| match b {
            b if STRIP.contains(&b) => b' ',
            b'\n' if !bracketed => b'\r',
            b => b,
        }));
        if bracketed {
            out.extend_from_slice(b"\x1b[201~");
        }
    }

    fn scroll_viewport(&mut self, scroll: ViewportScroll) {
        let before = self.st.viewport_offset();
        self.st.scroll_viewport(scroll);
        if self.st.viewport_offset() != before {
            // 新视口里压着的页在写快照时解开（`write_snapshot`）。
            self.st.viewport_moves += 1;
            self.st.full_damage = true;
            self.st.events.push(TermEvent::Damage);
        }
    }

    fn select(&mut self, op: SelectOp) {
        self.st.select(op);
        self.st.events.push(TermEvent::Damage);
    }

    fn selection_text(&self) -> Option<String> {
        self.st.selection_text()
    }

    fn search_space(&self, query: &SearchQuery<'_>) -> Option<SearchSpace> {
        Some(self.st.search_space(query))
    }

    fn find(
        &self,
        query: &SearchQuery<'_>,
        layout: u64,
        rows: Range<u64>,
        max_matches: usize,
        out: &mut Vec<SearchMatch>,
    ) -> FindOutcome {
        self.st.find(query, layout, rows, max_matches, out)
    }

    fn has_selection(&self) -> bool {
        self.st.has_selection()
    }

    fn hit_test(&self, point: ViewPoint) -> HitInfo {
        self.hit(point)
    }

    fn reply_clipboard(&mut self, kind: ClipboardKind, data: &[u8]) {
        self.st.clipboard_reply(kind, data);
    }

    fn set_image_policy(&mut self, policy: sotty_core::ImagePolicy) {
        self.host(|st| {
            st.graphics.set_policy(policy);
            st.events.push(TermEvent::Damage);
            Some(())
        });
    }

    fn clear_to_start(&mut self) -> ClearOutcome {
        self.host(|st| {
            let outcome = st.clear_to_start();
            (outcome != ClearOutcome::Ignored).then(|| {
                st.events.push(TermEvent::Damage);
                outcome
            })
        })
        .unwrap_or(ClearOutcome::Ignored)
    }

    fn set_palette(&mut self, palette: &Palette) {
        self.host(|st| {
            // 程序用 OSC 设过的颜色一起清掉。mode 2031：生效的颜色或明暗变了就通知，明暗没变也通知，
            // 程序收到后会重新查询颜色；一模一样的调色板不通知。
            let changed = st.palette != *palette;
            st.default_palette = palette.clone();
            st.palette = palette.clone();
            if changed && st.modes.get(Mode::ColorSchemeReport) {
                let report = st.color_scheme_report();
                st.reply(report);
            }
            st.full_damage = true;
            st.events.push(TermEvent::Damage);
            Some(())
        });
    }

    fn set_default_cursor_shape(&mut self, shape: CursorShape) {
        self.host(|st| {
            if shape == st.default_cursor_shape {
                return None;
            }
            st.default_cursor_shape = shape;
            // 和 `set_palette` 一样再推一个 Damage，让宿主重画。
            if st.cursor_shape.is_none() {
                st.events.push(TermEvent::CursorShapeChanged);
                st.events.push(TermEvent::Damage);
            }
            Some(())
        });
    }

    fn modes(&self) -> Modes {
        let m = self.st.modes;
        Modes {
            mouse: if m.get(Mode::MouseMotion) {
                MouseTracking::Motion
            } else if m.get(Mode::MouseDrag) {
                MouseTracking::Drag
            } else if m.get(Mode::MouseClick) || m.get(Mode::MouseX10) {
                MouseTracking::Click
            } else {
                MouseTracking::Off
            },
            bracketed_paste: m.get(Mode::BracketedPaste),
            focus_reporting: m.get(Mode::FocusEvents),
            alt_screen: self.st.alt_active,
            alternate_scroll: m.get(Mode::AltScroll),
            kitty_keyboard: self.st.screen().kitty.flags,
        }
    }

    fn program_status(&self) -> &[ProgramStatus] {
        self.st.status.records()
    }

    fn cwd(&self) -> Option<&str> {
        self.st.cwd.as_deref()
    }

    fn cwd_host(&self) -> Option<&str> {
        self.st.cwd_host.as_deref()
    }

    fn title(&self) -> &str {
        &self.st.title
    }

    fn compression_activity(&self) -> u64 {
        Terminal::compression_activity(self)
    }

    fn mirror_snapshot(
        &mut self,
        snapshot: &mut Vec<u8>,
        history_rows: usize,
        keep: usize,
    ) -> Option<u64> {
        self.export_recent(snapshot, history_rows).ok()?;
        self.mirror
            .get_or_insert_with(|| mirror::Log::new(self.pos, keep));
        Some(self.pos)
    }

    fn mirror_read(&self, from: u64, out: &mut Vec<MirrorFrame>, max_bytes: usize) -> Option<u64> {
        self.mirror.as_ref()?.read(from, self.pos, out, max_bytes)
    }

    fn mirror_stop(&mut self) {
        self.mirror = None;
    }

    fn replica_version(&self) -> Option<&'static str> {
        Some(crate::REPLICA_VERSION)
    }

    fn mirror_digest(&self) -> Option<(u64, u64)> {
        self.mirror.as_ref()?;
        Some((self.pos, self.replica_digest()?))
    }

    fn compress_step(&mut self) -> CompressStep {
        if Terminal::compress_step(self) {
            CompressStep::Pending
        } else {
            CompressStep::Complete
        }
    }
}
