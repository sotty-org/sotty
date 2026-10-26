//! 查找高亮：app 给视口里的匹配（按行切好的段），画在背景之后、字形之前的一次 draw 里（§5.10）。
//! 实例放在 PaneView 自己的一块小缓冲，不占网格的固定槽位：高亮变了只重写这块，不标脏行、不重建行。
//! 没有高亮时不分配、不上传，也不多一次 draw。

use super::{ABS_SLOT, CellInstance, KIND_SOLID, PaneView, kind_page, px, selected, stage};
use crate::font::CellMetrics;
use crate::ui::Rgba;

/// 查找的匹配在视口里的一段：一行里从 `start_col` 到 `end_col`（含）。宽字符的两半格都算进去，
/// 跨行的匹配由 app 按行切开
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindSpan {
    pub row: u16,
    pub start_col: u16,
    pub end_col: u16,
    /// 当前项：底色更浓，外面加一圈边框
    pub current: bool,
}

impl PaneView {
    /// 设整份查找高亮，空切片就是清掉。和上次一样时什么都不做，返回 false；变了返回 true，这一帧要画
    /// 网格层。超出网格的部分裁掉。选区和实心块光标所在的格子不画高亮，它们显示在上面。
    /// 颜色取渲染器主题的 `ui.find_match`、`ui.find_current`，换主题以后自动跟着变
    pub fn set_find_highlights(&mut self, spans: &[FindSpan]) -> bool {
        if spans == self.find.as_slice() {
            return false;
        }
        self.find.clear();
        self.find.extend_from_slice(spans);
        true
    }

    /// GPU 上的查找高亮实例数（底色和边框），测试和诊断用
    pub fn find_instance_count(&self) -> usize {
        self.find_instances.len()
    }

    /// 按现在画着的选区、光标和位置建高亮实例，和 GPU 上的不同时才重传。返回写入的字节数。
    /// 暂存映射失败时这一帧不画高亮，下一帧重传
    pub(crate) fn upload_find(
        &mut self,
        colors: [Rgba; 2],
        metrics: CellMetrics,
        device: &wgpu::Device,
        belt: &mut wgpu::util::StagingBelt,
        encoder: &mut wgpu::CommandEncoder,
        health: &crate::gpu::GpuHealth,
    ) -> usize {
        if self.find.is_empty() && self.find_instances.is_empty() {
            return 0;
        }
        let mut built = std::mem::take(&mut self.find_scratch);
        self.build_find(colors, metrics, &mut built);
        if built == self.find_instances {
            self.find_scratch = built;
            return 0;
        }
        self.find_scratch = std::mem::replace(&mut self.find_instances, built);
        if self.find_instances.is_empty() {
            // 关掉查找：缓冲也还回去
            self.find_buffer = None;
            return 0;
        }
        let len = self.find_instances.len();
        let stride = std::mem::size_of::<CellInstance>();
        let buffer = match &self.find_buffer {
            Some(b) if b.size() as usize >= len * stride => b.clone(),
            _ => {
                let b = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("pane find highlights"),
                    size: (len.next_power_of_two().max(64) * stride) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.find_buffer = Some(b.clone());
                b
            }
        };
        let data: &[u8] = bytemuck::cast_slice(&self.find_instances);
        if !stage(belt, encoder, &buffer, 0, data) {
            health.record_map_failure("查找高亮暂存");
            self.find_instances.clear();
            return 0;
        }
        data.len()
    }

    fn build_find(&self, colors: [Rgba; 2], m: CellMetrics, out: &mut Vec<CellInstance>) {
        out.clear();
        let (cw, ch) = (m.cell_w as f32, m.cell_h as f32);
        let t = (m.box_thickness as f32).max(1.0);
        let block = self.cursor.filter(|c| c.block() && self.preedit.is_none());
        let covered = |row: u16, col: u16| {
            selected(self.selection.as_ref(), row, col) || block.is_some_and(|c| c.covers(row, col))
        };
        let rgba = |c: Rgba| [c.r, c.g, c.b, c.a];
        let q = |x: f32, y: f32, w: f32, h: f32, color: [u8; 4]| CellInstance {
            pos: [px(x), px(y)],
            size: [w as u16, h as u16],
            uv: [0; 2],
            color,
            kind_page: kind_page(KIND_SOLID, 0),
            slot: ABS_SLOT,
        };
        for s in &self.find {
            if s.row as usize >= self.rows || s.start_col as usize >= self.cols {
                continue;
            }
            let end = s.end_col.min(self.cols as u16 - 1);
            let fill = rgba(colors[s.current as usize]);
            let edge = [fill[0], fill[1], fill[2], 255];
            let y = self.origin[1] + s.row as f32 * ch;
            // 扣掉选区和光标以后剩下的连续几格，每段一个底色矩形
            let mut col = s.start_col;
            while col <= end {
                if covered(s.row, col) {
                    col += 1;
                    continue;
                }
                let start = col;
                while col <= end && !covered(s.row, col) {
                    col += 1;
                }
                let x = self.origin[0] + start as f32 * cw;
                let w = (col - start) as f32 * cw;
                out.push(q(x, y, w, ch, fill));
                if s.current {
                    out.push(q(x, y, w, t, edge));
                    out.push(q(x, y + ch - t, w, t, edge));
                    out.push(q(x, y, t, ch, edge));
                    out.push(q(x + w - t, y, t, ch, edge));
                }
            }
        }
    }
}
