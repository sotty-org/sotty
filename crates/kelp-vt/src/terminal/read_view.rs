//! 独立视图读取：不消费桌面的 damage，不移动桌面的视口或选区。

use std::ops::ControlFlow;

use kelp_core::RenderSnapshot;

use super::{Terminal, snapshot::write_row};

/// 在当前屏幕中定位视图。稳定行号只在同一屏幕、未发生 reflow/清屏重置时适用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewStart {
    /// 视图底部跟随最新一行，不跟随桌面的滚动位置。
    Live,
    /// 顶行的稳定编号。被裁剪的行向下夹取，超过可读范围的行向上夹取。
    Row(u64),
}

/// 只读视图的范围，不改变 PTY 的行列数。列宽始终使用当前终端列宽。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewRequest {
    pub start: ViewStart,
    /// 夹取到 1..=终端行数；大段历史应分批读，避免一次持锁复制任意多行。
    pub rows: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ViewRead {
    /// 输出是一份完整视图；实际范围见输出的 viewport.top 和 rows_count。
    Ready,
    /// 同步更新尚未提交。除 sync_held 外，输出保持原样（可能还是其他范围/终端的旧内容）。
    /// 调用方必须等待后重读，不能把旧内容当成这次请求的结果。
    Held,
}

impl Terminal {
    /// 读取独立视图。调用方复用自己的输出缓冲；本方法不记住消费者或上一帧。
    ///
    /// 每次 Ready 都完整复制请求范围并报 full，增量比较由消费者在释放终端锁后做。
    /// 选区属于各自视图，输出 selection 始终为 None；桌面选区保持不变。
    /// 图片数据使用共享引用，历史压缩页只解到临时缓冲，不改变压缩状态。
    /// viewport.history 是本视图的最大滚动偏移：当请求高度小于终端高度时，
    /// 也包含活动区中位于此视图上方的行，不等于终端的 scrollback 行数。
    ///
    /// 这份缓冲不要与桌面 snapshot 共用。source 置零，避免后来误传给 snapshot 时
    /// 把独立视图当成桌面的增量基线。同步更新的超时仍由宿主正常调用 advance/tick 推进。
    pub fn read_view(&self, request: ViewRequest, out: &mut RenderSnapshot) -> ViewRead {
        if self.st.sync_active() {
            out.sync_held = true;
            return ViewRead::Held;
        }

        let pages = &self.st.screen().pages;
        let rows = request.rows.clamp(1, self.st.rows);
        let last_start = pages.history() + (self.st.rows - rows) as usize;
        let first = pages.first_stable();
        let start = match request.start {
            ViewStart::Live => last_start,
            ViewStart::Row(top) => top.saturating_sub(first).min(last_start as u64) as usize,
        };
        out.reset(self.st.cols, rows);
        let mut y = 0;
        pages.scan_rows(start, |page, row| {
            write_row(page, row, &mut out.rows[y]);
            y += 1;
            if y == rows as usize {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        self.write_view_meta(out, start, rows);
        out.images = self.images_for(start, rows);
        out.source = (0, 0);
        out.sync_held = false;
        ViewRead::Ready
    }
}

#[cfg(test)]
mod tests;
