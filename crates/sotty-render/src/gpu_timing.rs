//! 只给 render-bench 用的 GPU 计时和空槽对照（feature `gpu-timing`，默认不编译）。见 sotty-render.md §8。
//!
//! - 整帧的 render pass 前后写 GPU 时间戳，[`Renderer::last_pass_gpu_ms`](crate::Renderer::last_pass_gpu_ms)
//!   读出这个 pass 在 GPU 上用的时间，不再用 CPU 等 GPU 的墙钟去估。
//! - [`Probe::segments`] 只画网格的背景段或文字段（光标浮层照画）。Apple 的 GPU 不能在 pass 里面按
//!   draw 打时间戳，各段的时间靠相减得到。
//! - [`Probe::compact`] 把背景段和文字段里 size 为 0 的空槽挤掉，另建一块缓冲来画：空槽一个都不画时
//!   GPU 能省多少的上限。每帧在 CPU 上重排、上传，只看 GPU 时间时才有意义。

use crate::grid::CellInstance;

/// 网格画哪几段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Segments {
    #[default]
    All,
    /// 只画背景段。
    Bg,
    /// 只画文字段（下划线、字形、删除线）。
    Text,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Probe {
    pub segments: Segments,
    pub compact: bool,
}

/// 一个 pane 网格要画的实例数和其中的空槽数：背景段，以及文字段里要画的那几段（整段为空的
/// 下划线、删除线段不画，不算）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotCounts {
    pub bg: usize,
    pub bg_empty: usize,
    pub text: usize,
    pub text_empty: usize,
}

pub(crate) fn is_empty(i: &CellInstance) -> bool {
    i.size[0] == 0 || i.size[1] == 0
}

/// 时间戳查询：pass 开头、结尾各一个，读的时候解析到 `resolve`，再拷到能映射的 `readback`。
pub(crate) struct Timing {
    query: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    /// 这一帧的 pass 写了时间戳，还没读
    pending: bool,
}

impl Timing {
    /// 设备没开 `TIMESTAMP_QUERY` 时是 `None`。
    pub(crate) fn new(device: &wgpu::Device) -> Option<Timing> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let query = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("frame pass timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: 2,
        });
        let buffer = |label, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        Some(Timing {
            query,
            resolve: buffer(
                "timestamp resolve",
                wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            ),
            readback: buffer(
                "timestamp readback",
                wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            ),
            pending: false,
        })
    }

    /// 上一次的还没读走时不写：Metal 不按时间戳缓冲给 pass 排序，下一帧的 pass 可能在这一帧的解析
    /// 之前就写进同一个槽，读出来开始比结束还晚（实测）。所以一次只录一帧，读走了再录下一帧。
    pub(crate) fn writes(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        (!self.pending).then_some(wgpu::RenderPassTimestampWrites {
            query_set: &self.query,
            beginning_of_pass_write_index: Some(0),
            end_of_pass_write_index: Some(1),
        })
    }

    /// 这一帧的 pass 录了时间戳，和 [`writes`](Self::writes) 成对。解析放到 [`read`](Self::read) 里
    /// 等这一帧做完再单独提交：和 pass 录在同一个 command buffer 里解析时，结束（有时连开始）的
    /// 样本还没落进 Metal 的 counter sample buffer，读出 0（实测，4 次里 3 次）。
    pub(crate) fn recorded(&mut self) {
        self.pending = true;
    }

    /// 等 GPU 做完，读出 pass 用的毫秒数。
    pub(crate) fn read(&mut self, ctx: &crate::GpuContext) -> Option<f64> {
        let (device, queue) = (&ctx.device, &ctx.queue);
        if !std::mem::take(&mut self.pending) {
            return None;
        }
        let wait = || {
            device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(60)),
            })
        };
        wait().ok()?;
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.resolve_query_set(&self.query, 0..2, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.readback, 0, 16);
        ctx.submit([encoder.finish()]);
        let slice = self.readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        wait().ok()?;
        let ticks: Option<[u64; 2]> = slice
            .get_mapped_range()
            .ok()
            .map(|data| bytemuck::pod_read_unaligned(&data[..16]));
        let ticks = ticks?;
        self.readback.unmap();
        let ns = ticks[1].checked_sub(ticks[0])? as f64 * queue.get_timestamp_period() as f64;
        Some(ns / 1e6)
    }
}
