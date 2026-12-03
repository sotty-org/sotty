//! 一个屏幕（主屏或 alt screen）：存储、光标、字符集、保存的光标。

use crate::charset::{Charset, Charsets};
use crate::handoff::{self, In, Out};
use crate::storage::{Cell, ListImport, PageList, RowFlags, RowMut, Semantic, Style, Tracked};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cursor {
    pub(crate) x: u16,
    pub(crate) y: u16,
    /// 已经写到最后一列，下一个字符先折行。
    pub(crate) pending_wrap: bool,
    /// 当前的 SGR 样式。
    pub(crate) pen: Style,
    /// OSC 8 打开的超链接（`Links` 表里的 id）。
    pub(crate) link: Option<u32>,
    /// OSC 133 当前所在的语义区。
    pub(crate) semantic: Semantic,
    /// 133;I 开始的输入区：到行尾（下一次换行）就结束，回到输出。
    pub(crate) input_ends_at_eol: bool,
    /// 之后写的字符受保护（DECSCA 1 或 SPA 打开，DECSCA 0/2 或 EPA 关掉）。DECSC 跟着保存。
    pub(crate) protected: bool,
}

impl Cursor {
    /// 换语义区（libghostty 的 `cursorSetSemanticContent`）。133;I 的"到行尾结束"只对它自己开始的
    /// 输入区有效，换别的语义区就清掉。
    pub(crate) fn set_semantic(&mut self, semantic: Semantic) {
        self.semantic = semantic;
        self.input_ends_at_eol = false;
    }
}

/// kitty 键盘协议的模式：当前 flags 加一个栈（push 时保存当前值）。主屏和 alt screen 各一份。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct KittyKeyboard {
    pub(crate) flags: u8,
    stack: Vec<u8>,
}

/// 栈深上限，超过时丢掉最老的一项（kitty 的做法）。
const KITTY_STACK_MAX: usize = 16;

impl KittyKeyboard {
    pub(crate) fn push(&mut self, flags: u8) {
        if self.stack.len() >= KITTY_STACK_MAX {
            self.stack.remove(0);
        }
        self.stack.push(self.flags);
        self.flags = flags & 0b1_1111;
    }

    /// 弹出 `n` 项。弹空之后 flags 回到 0：实测 Codex 和 Claude 的 pop 次数比 push 多。
    pub(crate) fn pop(&mut self, n: usize) {
        for _ in 0..n {
            self.flags = self.stack.pop().unwrap_or(0);
        }
    }

    /// `CSI = flags ; mode u`：1 直接设，2 置位，3 清位。
    pub(crate) fn set(&mut self, flags: u8, mode: u16) {
        let flags = flags & 0b1_1111;
        match mode {
            2 => self.flags |= flags,
            3 => self.flags &= !flags,
            _ => self.flags = flags,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.flags = 0;
        self.stack.clear();
    }
}

/// 最近一次打开字符保护用的是哪种（libghostty 的 `ProtectedMode`）。关掉保护（DECSCA 0、EPA）不改它，
/// 只有 DECSTR、RIS 改回 `Off`：ED、EL、ECH 是否跳过受保护的格子看的是它。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Protection {
    #[default]
    Off,
    /// SPA（ESC V）：ED、EL、ECH 也跳过受保护的格子。
    Iso,
    /// DECSCA 1：只有 DECSED、DECSEL 跳过。
    Dec,
}

/// DECSC / 1048 保存的状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Saved {
    pub(crate) cursor: Cursor,
    pub(crate) charsets: Charsets,
    pub(crate) origin: bool,
}

pub(crate) struct Screen {
    pub(crate) pages: PageList,
    pub(crate) cursor: Cursor,
    pub(crate) charsets: Charsets,
    pub(crate) saved: Option<Saved>,
    /// 当前样式在最后一页里的 id：(页 serial, 样式表 epoch, id)。样式或页变了就失效。
    pen_cache: Option<(u64, u32, u16)>,
    /// 自上次快照以来整屏上滚的行数（快照据此报告 scroll）。
    pub(crate) scrolled: i32,
    pub(crate) kitty: KittyKeyboard,
    pub(crate) protection: Protection,
    /// 视口 pin（libghostty 的 `viewport_pin`）：视口停在中间时是视口顶行；滚到顶或回到底部时留在
    /// 原处。resize 时当作跟踪点，reflow 时它所在的行至少写一格。所在的行被修剪掉时按第一行第 0 列算
    /// （[`Screen::viewport_pin`]）。alt screen 没有 scrollback，它的一直是第一行。
    pub(crate) viewport_pin: Tracked,
}

impl Screen {
    pub(crate) fn new(cols: u16, rows: u16, history_bytes: usize) -> Screen {
        Screen {
            pages: PageList::new(cols, rows, history_bytes),
            cursor: Cursor::default(),
            charsets: Charsets::default(),
            saved: None,
            pen_cache: None,
            scrolled: 0,
            kitty: KittyKeyboard::default(),
            protection: Protection::Off,
            viewport_pin: Tracked { row: 0, col: 0 },
        }
    }

    /// 视口 pin，所在的行被修剪掉时挪到第一行第 0 列（libghostty 把被删的行上的 pin 挪到剩下的第一行
    /// 开头）。
    pub(crate) fn viewport_pin(&self) -> Tracked {
        let first = self.pages.first_stable();
        if self.viewport_pin.row < first {
            Tracked { row: first, col: 0 }
        } else {
            self.viewport_pin
        }
    }

    /// 改了 `cursor.pen` 之后调用。
    #[inline]
    pub(crate) fn pen_changed(&mut self) {
        self.pen_cache = None;
    }

    /// 当前样式在最后一页里的 id，必要时登记。
    #[inline]
    pub(crate) fn pen_id(&mut self) -> u16 {
        if self.cursor.pen.is_default() {
            return 0;
        }
        let tail = self.pages.tail();
        if let Some((serial, epoch, id)) = self.pen_cache
            && serial == tail.serial
            && epoch == tail.style_epoch
        {
            return id;
        }
        let pen = self.cursor.pen;
        let tail = self.pages.tail_mut();
        let id = tail.intern_style(&pen);
        self.pen_cache = Some((tail.serial, tail.style_epoch, id));
        id
    }

    /// 写字符用的模板：当前样式、语义区和受保护标记。
    #[inline]
    pub(crate) fn template(&mut self) -> Cell {
        let id = self.pen_id();
        let t = Cell::template(id, self.cursor.semantic);
        if self.cursor.protected {
            t.protected()
        } else {
            t
        }
    }

    /// ED、EL 要不要跳过受保护的格子：DECSED、DECSEL（`selective`）总是跳过；ED、EL 只在最近一次打开
    /// 保护用的是 SPA 时跳过（libghostty 的 eraseLine、eraseDisplay）。
    #[inline]
    pub(crate) fn erase_skips_protected(&self, selective: bool) -> bool {
        selective || self.protection == Protection::Iso
    }

    /// 活动区第 `y` 行，顺带标脏。
    #[inline]
    pub(crate) fn row_mut(&mut self, y: u16) -> RowMut<'_> {
        let base = self.pages.active_base();
        let r = self.pages.tail_mut().row_mut(base + y as usize);
        r.row.flags.insert(RowFlags::DIRTY);
        r
    }

    /// 活动区第 `y` 行的上一行，`y` 是 0 时取 scrollback 的最后一行。不标脏：调用方多半只是看一眼行尾，
    /// 真的改了才标（否则快照要白白重写这一行）。
    pub(crate) fn row_above_mut(&mut self, y: u16) -> Option<RowMut<'_>> {
        if y > 0 {
            let base = self.pages.active_base();
            return Some(self.pages.tail_mut().row_mut(base + y as usize - 1));
        }
        self.pages.row_above_active_mut()
    }

    /// 活动区第 `y` 行在最后一页里的下标。
    #[inline]
    pub(crate) fn row_index(&self, y: u16) -> usize {
        self.pages.active_base() + y as usize
    }
}

/// 导出、导入（`crate::handoff`）。
impl Screen {
    /// SCREEN 段：光标、字符集、保存的光标、kitty 键盘栈、保护模式、视口 pin、页链表的头。页另外一页
    /// 一段（[`PageList::export_page`]）。
    /// 写 SCREEN 段，页链表从第 `from` 页起（[`PageList::export_from`]）。
    pub(crate) fn export(&self, from: usize, out: &mut Out) {
        export_cursor(out, &self.cursor);
        export_charsets(out, &self.charsets);
        out.b(self.saved.is_some());
        if let Some(s) = &self.saved {
            export_cursor(out, &s.cursor);
            export_charsets(out, &s.charsets);
            out.b(s.origin);
        }
        out.u(self.kitty.flags.into());
        out.bytes(&self.kitty.stack);
        out.u(match self.protection {
            Protection::Off => 0,
            Protection::Iso => 1,
            Protection::Dec => 2,
        });
        out.u(self.viewport_pin.row);
        out.u(self.viewport_pin.col.into());
        self.pages.export_head(from, out);
    }

    /// 读 SCREEN 段。页链表要接着一页一页读（[`ListImport`]），读完用 [`Screen::with_pages`] 装上。
    pub(crate) fn import(r: &mut In) -> handoff::Result<(ScreenImport, ListImport)> {
        let cursor = import_cursor(r)?;
        let charsets = import_charsets(r)?;
        let saved = if r.b()? {
            Some(Saved {
                cursor: import_cursor(r)?,
                charsets: import_charsets(r)?,
                origin: r.b()?,
            })
        } else {
            None
        };
        let flags = r.u8()?;
        let stack = r.bytes()?;
        if flags > 0b1_1111 || stack.len() > KITTY_STACK_MAX || stack.iter().any(|&f| f > 0b1_1111)
        {
            return handoff::corrupt("bad kitty keyboard flags");
        }
        let kitty = KittyKeyboard {
            flags,
            stack: stack.to_vec(),
        };
        let protection = match r.u()? {
            0 => Protection::Off,
            1 => Protection::Iso,
            2 => Protection::Dec,
            _ => return handoff::corrupt("bad protection mode"),
        };
        let viewport_pin = Tracked {
            row: r.u()?,
            col: r.u16()?,
        };
        let list = PageList::import_head(r)?;
        Ok((
            ScreenImport {
                cursor,
                charsets,
                saved,
                kitty,
                protection,
                viewport_pin,
            },
            list,
        ))
    }
}

/// [`Screen::import`] 读到的、页以外的部分。
pub(crate) struct ScreenImport {
    cursor: Cursor,
    charsets: Charsets,
    saved: Option<Saved>,
    kitty: KittyKeyboard,
    protection: Protection,
    viewport_pin: Tracked,
}

impl ScreenImport {
    /// 装上页链表。光标不在屏幕里就是坏数据。
    pub(crate) fn with_pages(self, pages: PageList, rows: u16) -> handoff::Result<Screen> {
        // DECSC 存的光标可以在屏外（`Terminal::check_invariants` 的文档），只查当前的光标。
        if self.cursor.x >= pages.cols() || self.cursor.y >= rows {
            return handoff::corrupt("cursor outside the screen");
        }
        Ok(Screen {
            pages,
            cursor: self.cursor,
            charsets: self.charsets,
            saved: self.saved,
            pen_cache: None,
            scrolled: 0,
            kitty: self.kitty,
            protection: self.protection,
            viewport_pin: self.viewport_pin,
        })
    }

    /// 光标和保存的光标用到的超链接 id，导入以后要查它们在表里。
    pub(crate) fn link_ids(&self) -> impl Iterator<Item = u32> + '_ {
        std::iter::once(&self.cursor)
            .chain(self.saved.as_ref().map(|s| &s.cursor))
            .filter_map(|c| c.link)
    }
}

fn export_cursor(out: &mut Out, c: &Cursor) {
    let Cursor {
        x,
        y,
        pending_wrap,
        pen,
        link,
        semantic,
        input_ends_at_eol,
        protected,
    } = *c;
    out.u(x.into());
    out.u(y.into());
    out.b(pending_wrap);
    out.style(&pen);
    out.u(link.map_or(0, u64::from));
    out.u(semantic as u64);
    out.b(input_ends_at_eol);
    out.b(protected);
}

fn import_cursor(r: &mut In) -> handoff::Result<Cursor> {
    Ok(Cursor {
        x: r.u16()?,
        y: r.u16()?,
        pending_wrap: r.b()?,
        pen: r.style()?,
        link: Some(r.u32()?).filter(|&id| id != 0),
        semantic: match r.u()? {
            0 => Semantic::Output,
            1 => Semantic::Input,
            2 => Semantic::Prompt,
            _ => return handoff::corrupt("bad semantic zone"),
        },
        input_ends_at_eol: r.b()?,
        protected: r.b()?,
    })
}

fn export_charsets(out: &mut Out, c: &Charsets) {
    for g in c.g {
        out.u(match g {
            Charset::Ascii => 0,
            Charset::DecSpecial => 1,
        });
    }
    out.u(c.gl.into());
    out.u(c.single_shift.map_or(0, |s| u64::from(s) + 1));
}

fn import_charsets(r: &mut In) -> handoff::Result<Charsets> {
    let mut g = [Charset::Ascii; 4];
    for slot in &mut g {
        *slot = match r.u()? {
            0 => Charset::Ascii,
            1 => Charset::DecSpecial,
            _ => return handoff::corrupt("bad charset"),
        };
    }
    let gl = r.upto(3)? as u8;
    let single_shift = match r.upto(4)? {
        0 => None,
        n => Some(n as u8 - 1),
    };
    Ok(Charsets {
        g,
        gl,
        single_shift,
    })
}
