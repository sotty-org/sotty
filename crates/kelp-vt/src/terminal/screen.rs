//! 一个屏幕（主屏或 alt screen）：存储、光标、字符集、保存的光标。

use crate::charset::Charsets;
use crate::storage::{PageList, RowFlags, RowMut, Style};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cursor {
    pub(crate) x: u16,
    pub(crate) y: u16,
    /// 已经写到最后一列，下一个字符先折行。
    pub(crate) pending_wrap: bool,
    /// 当前的 SGR 样式。
    pub(crate) pen: Style,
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

    /// 活动区第 `y` 行，顺带标脏。
    #[inline]
    pub(crate) fn row_mut(&mut self, y: u16) -> RowMut<'_> {
        let base = self.pages.active_base();
        let r = self.pages.tail_mut().row_mut(base + y as usize);
        r.row.flags.insert(RowFlags::DIRTY);
        r
    }

    /// 活动区第 `y` 行在最后一页里的下标。
    #[inline]
    pub(crate) fn row_index(&self, y: u16) -> usize {
        self.pages.active_base() + y as usize
    }
}
