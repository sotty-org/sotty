//! 整个终端的导出和导入（格式见 `crate::handoff`）。
//!
//! State 的字段分三类：程序设的导出；跟配置走的（identity、默认调色板、scrollback 上限、剪贴板策略、
//! 同步更新的时限、OSC 长度上限，以及宿主用 setter 设的默认光标形状、checksum 的开关和默认值、图片
//! 的上限、差分测试的开关）用新进程的，不导出；派生的、临时的（events、选区、搜索的 layout、还没应答的 OSC 52
//! 读请求、压缩的计数、页的 serial）导入时重建或者清空，整屏重画。
//!
//! kitty 图片和摆放照常交（`graphics::handoff`）。收到一半的 APC、DCS、OSC 99 分段和还没传完的分块
//! 图片不交：丢掉，记进 [`ExportReport`]，其余照常导出。

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use sotty_core::{CursorShape, Palette, Rgb, TermConfig};

use super::screen::Screen;
use super::{PromptRedraw, State, Terminal, Viewport, checksum, dispatch, mouse};
use crate::handoff::{self, ExportReport, ImportError, In, Out, Sink, Source, corrupt, tag};
use crate::modes::{Mode, ModeSet};
use crate::parser::Parser;

impl Terminal {
    /// 导出终端状态，写进 `w`。前提：这个 pane 的 PTY 已经停读，读到的字节都 advance 完了。只读，
    /// 不改终端：交接失败的话照常接着用。丢掉的东西（收到一半的序列……）在返回的报告里。
    pub fn export_state<W: Write>(&self, w: &mut W) -> io::Result<ExportReport> {
        self.export_recent(w, usize::MAX)
    }

    /// 同 [`Terminal::export_state`]，但主屏的 scrollback 只带最近的至少 `history_rows` 行（整页地丢，
    /// 见 `PageList::export_from`）。丢掉的行在导入的终端里按修剪掉算。给远程副本发快照用：几千行历史
    /// 就够看，几万行的全部历史太大。
    pub fn export_recent<W: Write>(
        &self,
        w: &mut W,
        history_rows: usize,
    ) -> io::Result<ExportReport> {
        let st = &self.st;
        let mut s = Sink::new(w)?;
        st.export_term(&mut s.out);
        s.section(tag::TERM)?;
        self.parser.export(&mut s.out);
        s.section(tag::PARSER)?;
        st.links.export(&mut s.out);
        s.section(tag::LINKS)?;
        st.status.export(&mut s.out);
        s.section(tag::STATUS)?;
        for screen in [&st.primary, &st.alt] {
            let from = screen.pages.export_from(history_rows);
            screen.export(from, &mut s.out);
            s.section(tag::SCREEN)?;
            for i in from..screen.pages.page_count() {
                screen.pages.export_page(i, &mut s.out);
                s.section(tag::PAGE)?;
            }
        }
        st.graphics.export(&mut s)?;
        s.end()?;
        Ok(ExportReport {
            apc: st.apc.is_some(),
            transfers: st.graphics.pending_transfers(),
            dcs: st.dcs.is_some(),
            notifications: st.notifications.pending_count(),
            bytes: s.bytes,
        })
    }

    /// 从 `r` 读 [`Terminal::export_state`] 写的状态，建一个新终端。配置相关的用 `config`，格子数用导出的
    /// （尺寸不一样的话宿主接着 resize）。版本不认、内容不对都返回 Err，不 panic。
    pub fn import_state<R: Read>(
        r: &mut R,
        mut config: TermConfig,
    ) -> Result<Terminal, ImportError> {
        let mut src = Source::new(r)?;
        let term = {
            let mut b = src.expect(tag::TERM)?;
            let t = TermPart::import(&mut b)?;
            b.done()?;
            t
        };
        config.size.cols = term.cols;
        config.size.rows = term.rows;
        let mut t = Terminal::new(config);
        if (t.st.cols, t.st.rows) != (term.cols, term.rows) {
            return corrupt("screen size out of range");
        }
        let osc_limit = t.parser.osc_limit();
        t.parser = {
            let mut b = src.expect(tag::PARSER)?;
            let p = Parser::import(&mut b, osc_limit)?;
            b.done()?;
            p
        };
        t.st.links = {
            let mut b = src.expect(tag::LINKS)?;
            let l = super::links::Links::import(&mut b)?;
            b.done()?;
            l
        };
        t.st.status = {
            let mut b = src.expect(tag::STATUS)?;
            let s = super::status::StatusStore::import(&mut b)?;
            b.done()?;
            s
        };
        let limits = [t.st.scrollback_bytes, 0];
        let mut screens = Vec::with_capacity(2);
        for limit in limits {
            let (part, mut list) = {
                let mut b = src.expect(tag::SCREEN)?;
                let x = Screen::import(&mut b)?;
                b.done()?;
                x
            };
            while list.remaining() > 0 {
                let mut b = src.expect(tag::PAGE)?;
                list.page(&mut b)?;
            }
            let pages = list.finish(limit)?;
            if (pages.cols(), pages.rows()) != (term.cols, term.rows) {
                return corrupt("screen size differs between sections");
            }
            for id in part.link_ids() {
                if t.st.links.uri_checked(id).is_none() {
                    return corrupt("cursor hyperlink not in the table");
                }
            }
            let mut bad_link = false;
            pages.for_each_link_id(|id| bad_link |= t.st.links.uri_checked(id).is_none());
            if bad_link {
                return corrupt("page hyperlink not in the table");
            }
            screens.push(part.with_pages(pages, term.rows)?);
        }
        let cell_px = t.st.cell_px;
        t.st.graphics.import(&mut src, cell_px)?;
        if src.tag()? != tag::END {
            return corrupt("missing end of state");
        }
        let alt = screens.pop().unwrap();
        let primary = screens.pop().unwrap();
        t.st.primary = primary;
        t.st.alt = alt;
        term.apply(&mut t.st)?;
        Ok(t)
    }
}

/// 调色板里能被程序改的项（OSC 4、10、11、12、17、19）的编号：0–255 是索引色，后面依次是前景、背景、
/// 光标、光标下的文字、选区背景、选区前景。
const PALETTE_FG: u64 = 256;

fn palette_entries(p: &Palette) -> impl Iterator<Item = (u64, Option<Rgb>)> + '_ {
    p.indexed
        .iter()
        .enumerate()
        .map(|(i, &c)| (i as u64, Some(c)))
        .chain([
            (PALETTE_FG, Some(p.fg)),
            (PALETTE_FG + 1, Some(p.bg)),
            (PALETTE_FG + 2, p.cursor),
            (PALETTE_FG + 3, p.cursor_text),
            (PALETTE_FG + 4, p.selection_bg),
            (PALETTE_FG + 5, p.selection_fg),
        ])
}

fn set_palette_entry(p: &mut Palette, slot: u64, c: Option<Rgb>) -> handoff::Result<()> {
    match (slot, c) {
        (0..=255, Some(c)) => p.indexed[slot as usize] = c,
        (PALETTE_FG, Some(c)) => p.fg = c,
        (257, Some(c)) => p.bg = c,
        (258, c) => p.cursor = c,
        (259, c) => p.cursor_text = c,
        (260, c) => p.selection_bg = c,
        (261, c) => p.selection_fg = c,
        _ => return corrupt("bad palette entry"),
    }
    Ok(())
}

fn export_modes(out: &mut Out, m: ModeSet) {
    let on: Vec<(bool, u16)> = Mode::numbered()
        .filter(|&(_, _, mode)| m.get(mode))
        .map(|(dec, n, _)| (dec, n))
        .collect();
    out.u(on.len() as u64);
    for (dec, n) in on {
        out.b(dec);
        out.u(n.into());
    }
}

fn import_modes(r: &mut In) -> handoff::Result<ModeSet> {
    let mut m = ModeSet::default();
    for (_, _, mode) in Mode::numbered() {
        m.set(mode, false);
    }
    for _ in 0..r.usize()? {
        let dec = r.b()?;
        let n = r.u16()?;
        let mode = if dec { Mode::dec(n) } else { Mode::ansi(n) };
        let Some(mode) = mode else {
            return corrupt("unknown mode");
        };
        m.set(mode, true);
    }
    Ok(m)
}

impl State {
    /// TERM 段。
    fn export_term(&self, out: &mut Out) {
        out.u(self.cols.into());
        out.u(self.rows.into());
        out.b(self.alt_active);
        export_modes(out, self.modes);
        export_modes(out, self.saved_modes);
        out.u(self.top.into());
        out.u(self.bottom.into());
        out.u(self.left.into());
        out.u(self.right.into());
        out.b(self.lr_margins);
        let stops: Vec<u64> = (0..self.tabs.len())
            .filter(|&i| self.tabs[i])
            .map(|i| i as u64)
            .collect();
        out.u(stops.len() as u64);
        for i in stops {
            out.u(i);
        }
        let changed: Vec<(u64, Option<Rgb>)> = palette_entries(&self.palette)
            .zip(palette_entries(&self.default_palette))
            .filter(|(a, b)| a != b)
            .map(|(a, _)| a)
            .collect();
        out.u(changed.len() as u64);
        for (slot, c) in changed {
            out.u(slot);
            out.b(c.is_some());
            if let Some(c) = c {
                out.rgb(c);
            }
        }
        out.str(&self.title);
        out.str(&self.icon_title);
        out.u(self.title_stack.len() as u64);
        for t in &self.title_stack {
            let (title, icon) = t.parts();
            out.opt_str(title);
            out.b(icon.is_some());
            if let Some(icon) = icon {
                out.opt_str(icon);
            }
        }
        out.opt_str(self.cwd.as_deref());
        out.opt_str(self.cwd_host.as_deref());
        out.u(match self.cursor_shape {
            None => 0,
            Some(CursorShape::Block) => 1,
            Some(CursorShape::Underline) => 2,
            Some(CursorShape::Bar) => 3,
        });
        out.b(self.cursor_blink);
        // 同步更新开了多久（到上一次 advance 为止）。导入时从新进程的现在往回推。
        out.b(self.sync_since.is_some());
        if let Some(since) = self.sync_since {
            out.u(self.now.saturating_duration_since(since).as_nanos() as u64);
        }
        out.u(match self.prompt_redraw {
            PromptRedraw::All => 0,
            PromptRedraw::Last => 1,
            PromptRedraw::Off => 2,
        });
        out.u(match self.viewport {
            Viewport::Active => 0,
            Viewport::Top => 1,
            Viewport::Pin => 2,
        });
        out.u(self.preceding.map_or(0, |c| u64::from(c) + 1));
        out.b(self.scrollback_erased);
        out.b(self.status_seen);
        out.b(self.progress_shown);
        out.u(self.modify_other_keys.into());
        out.u(match self.mouse_format {
            mouse::Format::X10 => 0,
            mouse::Format::Utf8 => 1,
            mouse::Format::Sgr => 2,
            mouse::Format::Urxvt => 3,
            mouse::Format::SgrPixels => 4,
        });
        out.b(self.semantic_seen);
        out.u(self.checksum.bits().into());
        out.bytes(&self.replies);
    }
}

/// TERM 段读出来的东西。屏幕读完以后再装进 State（[`TermPart::apply`]）：边距要和屏幕尺寸对照。
struct TermPart {
    cols: u16,
    rows: u16,
    alt_active: bool,
    modes: ModeSet,
    saved_modes: ModeSet,
    top: u16,
    bottom: u16,
    left: u16,
    right: u16,
    lr_margins: bool,
    tab_stops: Vec<usize>,
    palette: Vec<(u64, Option<Rgb>)>,
    title: String,
    icon_title: String,
    title_stack: Vec<dispatch::SavedTitle>,
    cwd: Option<String>,
    cwd_host: Option<String>,
    cursor_shape: Option<CursorShape>,
    cursor_blink: bool,
    sync_for: Option<Duration>,
    prompt_redraw: PromptRedraw,
    viewport: Viewport,
    preceding: Option<char>,
    scrollback_erased: bool,
    status_seen: bool,
    progress_shown: bool,
    modify_other_keys: u8,
    mouse_format: mouse::Format,
    semantic_seen: bool,
    checksum: u8,
    replies: Vec<u8>,
}

impl TermPart {
    fn import(r: &mut In) -> handoff::Result<TermPart> {
        let cols = r.u16()?;
        let rows = r.u16()?;
        let alt_active = r.b()?;
        let modes = import_modes(r)?;
        let saved_modes = import_modes(r)?;
        let (top, bottom, left, right) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?);
        let lr_margins = r.b()?;
        let mut tab_stops = Vec::new();
        for _ in 0..r.usize()? {
            tab_stops.push(r.usize()?);
        }
        let mut palette = Vec::new();
        for _ in 0..r.usize()? {
            let slot = r.u()?;
            let c = if r.b()? { Some(r.rgb()?) } else { None };
            palette.push((slot, c));
        }
        let title = r.str()?.to_owned();
        let icon_title = r.str()?.to_owned();
        let mut title_stack = Vec::new();
        for _ in 0..r.usize()? {
            let title = r.opt_str()?.map(str::to_owned);
            let icon = if r.b()? {
                Some(r.opt_str()?.map(str::to_owned))
            } else {
                None
            };
            title_stack.push(dispatch::SavedTitle::from_parts(title, icon));
        }
        let cwd = r.opt_str()?.map(str::to_owned);
        let cwd_host = r.opt_str()?.map(str::to_owned);
        let cursor_shape = match r.u()? {
            0 => None,
            1 => Some(CursorShape::Block),
            2 => Some(CursorShape::Underline),
            3 => Some(CursorShape::Bar),
            _ => return corrupt("bad cursor shape"),
        };
        let cursor_blink = r.b()?;
        let sync_for = if r.b()? {
            Some(Duration::from_nanos(r.u()?))
        } else {
            None
        };
        let prompt_redraw = match r.u()? {
            0 => PromptRedraw::All,
            1 => PromptRedraw::Last,
            2 => PromptRedraw::Off,
            _ => return corrupt("bad prompt redraw"),
        };
        let viewport = match r.u()? {
            0 => Viewport::Active,
            1 => Viewport::Top,
            2 => Viewport::Pin,
            _ => return corrupt("bad viewport"),
        };
        let preceding = match r.u32()? {
            0 => None,
            c => Some(char::from_u32(c - 1).ok_or(ImportError::Corrupt("bad character"))?),
        };
        let scrollback_erased = r.b()?;
        let status_seen = r.b()?;
        let progress_shown = r.b()?;
        let modify_other_keys = r.upto(2)? as u8;
        let mouse_format = match r.u()? {
            0 => mouse::Format::X10,
            1 => mouse::Format::Utf8,
            2 => mouse::Format::Sgr,
            3 => mouse::Format::Urxvt,
            4 => mouse::Format::SgrPixels,
            _ => return corrupt("bad mouse format"),
        };
        let semantic_seen = r.b()?;
        let checksum = r.u8()?;
        let replies = r.bytes()?.to_vec();
        Ok(TermPart {
            cols,
            rows,
            alt_active,
            modes,
            saved_modes,
            top,
            bottom,
            left,
            right,
            lr_margins,
            tab_stops,
            palette,
            title,
            icon_title,
            title_stack,
            cwd,
            cwd_host,
            cursor_shape,
            cursor_blink,
            sync_for,
            prompt_redraw,
            viewport,
            preceding,
            scrollback_erased,
            status_seen,
            progress_shown,
            modify_other_keys,
            mouse_format,
            semantic_seen,
            checksum,
            replies,
        })
    }

    /// 装进新建的 State（屏幕已经装好）。
    fn apply(self, st: &mut State) -> handoff::Result<()> {
        let TermPart {
            cols,
            rows,
            alt_active,
            modes,
            saved_modes,
            top,
            bottom,
            left,
            right,
            lr_margins,
            tab_stops,
            palette,
            title,
            icon_title,
            title_stack,
            cwd,
            cwd_host,
            cursor_shape,
            cursor_blink,
            sync_for,
            prompt_redraw,
            viewport,
            preceding,
            scrollback_erased,
            status_seen,
            progress_shown,
            modify_other_keys,
            mouse_format,
            semantic_seen,
            checksum,
            replies,
        } = self;
        if !(top <= bottom && bottom < rows && left <= right && right < cols) {
            return corrupt("margins outside the screen");
        }
        if lr_margins != (left != 0 || right != cols - 1) {
            return corrupt("left and right margins disagree");
        }
        st.alt_active = alt_active;
        st.modes = modes;
        st.saved_modes = saved_modes;
        (st.top, st.bottom, st.left, st.right, st.lr_margins) =
            (top, bottom, left, right, lr_margins);
        st.tabs = vec![false; cols as usize];
        for i in tab_stops {
            let Some(t) = st.tabs.get_mut(i) else {
                return corrupt("tab stop outside the screen");
            };
            *t = true;
        }
        for (slot, c) in palette {
            set_palette_entry(&mut st.palette, slot, c)?;
        }
        st.title = title;
        st.icon_title = icon_title;
        st.title_stack = title_stack;
        st.cwd = cwd;
        st.cwd_host = cwd_host;
        st.cursor_shape = cursor_shape;
        st.cursor_blink = cursor_blink;
        st.now = Instant::now();
        st.sync_since = sync_for.map(|d| st.now.checked_sub(d).unwrap_or(st.now));
        st.prompt_redraw = prompt_redraw;
        st.viewport = viewport;
        st.preceding = preceding;
        st.scrollback_erased = scrollback_erased;
        st.status_seen = status_seen;
        st.progress_shown = progress_shown;
        st.modify_other_keys = modify_other_keys;
        st.mouse_format = mouse_format;
        st.semantic_seen = semantic_seen;
        st.checksum = checksum::Flags::from_bits(checksum.into());
        st.replies = replies;
        st.full_damage = true;
        Ok(())
    }
}
