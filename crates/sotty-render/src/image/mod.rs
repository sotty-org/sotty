//! 内嵌图片（kitty graphics）：按 `ImageId` 缓存纹理，PNG 在解码线程里解，绘制时和网格按层叠放。
//! 接口见 `sotty_core::image`，分工见 `docs/design/sotty-core.md`「内嵌图片」。
//!
//! - 纹理还没就绪的帧先不画这张图；解码完成时调用 waker，app 再出一帧。
//! - 解码按显示需要的分辨率缩小：显示尺寸 × 原图 / src（只显示一小块时要更高的分辨率，复查 #2），
//!   再受 GPU 纹理单边上限和单张图的显存预算约束（审查 #1、#2）。以后摆得更大时用新尺寸重新解码，
//!   新纹理回来之前照常画旧的（复查 #3）。
//! - 不再出现的图片过 `ttl_frames` 帧释放。所有纹理（含 mipmap）加起来不超过 `max_gpu_bytes`：
//!   新纹理放不下时先淘汰最近没画过的，还放不下就丢掉它最大的几级 mip，用更小的纹理（复查 #3）。
//! - 解码任务队列和结果队列都有上限；不再需要的任务（图片被淘汰、被更大的尺寸取代）从队列里取消。
//! - 缩小时三线性采样（线性 + mipmap），截图类图片缩小时不发糊、不出摩尔纹。

mod decode;

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use bytemuck::{Pod, Zeroable};
use sotty_core::{ImageData, ImageId, ImagePlacement};

use crate::font::CellMetrics;
use crate::glyph::Waker;
use decode::{Decoded, Fit};

/// 排队等解码的任务上限。满了丢掉最早的（多半已经不在屏幕上），它下次出现时重新提交
const MAX_QUEUED: usize = 32;
/// 解码好、还没被 `begin_frame` 取走的结果上限。满了解码线程等着，不再往内存里堆解码结果
/// （窗口被遮挡、不出帧时）
const MAX_DONE: usize = 4;

#[derive(Clone, Debug)]
pub struct ImageConfig {
    /// 所有图片纹理（含 mipmap）的显存上限
    pub max_gpu_bytes: usize,
    /// 单张图片纹理（含 mipmap）的上限，原图超出时解码阶段就缩小
    pub max_image_bytes: usize,
    /// 多少帧没被画过的图片释放纹理（约 2.5 秒 @120 Hz）
    pub ttl_frames: u64,
    /// 原图的单边上限，超出直接拒绝（不去解码）。比 GPU 纹理上限大的图会缩小，不需要和它一致
    pub max_dimension: u32,
}

impl Default for ImageConfig {
    fn default() -> Self {
        ImageConfig {
            max_gpu_bytes: 256 << 20,
            max_image_bytes: 64 << 20,
            ttl_frames: 300,
            max_dimension: 10_000,
        }
    }
}

/// 摆放取原图的哪一块：(x, y, 宽, 高)。宽或高为 0 表示取到图片边缘（kitty 的 w=0、h=0）
fn src_rect(p: &ImagePlacement, (w, h): (u32, u32)) -> Option<(u32, u32, u32, u32)> {
    let sx = p.src.x.min(w);
    let sy = p.src.y.min(h);
    let sw = if p.src.width == 0 {
        w - sx
    } else {
        p.src.width.min(w - sx)
    };
    let sh = if p.src.height == 0 {
        h - sy
    } else {
        p.src.height.min(h - sy)
    };
    (sw > 0 && sh > 0).then_some((sx, sy, sw, sh))
}

/// 一次图片绘制：目标矩形（物理像素）和取样区域（0..1）
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug, Default, PartialEq)]
pub(crate) struct ImageInstance {
    pub dst: [f32; 4],
    pub uv: [f32; 4],
}

impl ImageInstance {
    /// 一次摆放画在哪里、取图片的哪一块。`origin` 是网格左上角（物理像素），`size` 是原图尺寸。
    /// 显示尺寸直接用内核算好的 `size_px`，从锚点格左上角加 `offset_px` 处开始画。
    pub fn place(
        p: &ImagePlacement,
        size: (u32, u32),
        origin: [f32; 2],
        m: CellMetrics,
    ) -> Option<ImageInstance> {
        let (sx, sy, sw, sh) = src_rect(p, size)?;
        if p.size_px.0 == 0 || p.size_px.1 == 0 {
            return None;
        }
        let (cw, ch) = (m.cell_w as f32, m.cell_h as f32);
        let (dw, dh) = (p.size_px.0 as f32, p.size_px.1 as f32);
        let x = origin[0] + p.col as f32 * cw + p.offset_px.0 as f32;
        let y = origin[1] + p.row as f32 * ch + p.offset_px.1 as f32;
        let (w, h) = (size.0 as f32, size.1 as f32);
        Some(ImageInstance {
            dst: [x, y, dw, dh],
            uv: [
                sx as f32 / w,
                sy as f32 / h,
                (sx + sw) as f32 / w,
                (sy + sh) as f32 / h,
            ],
        })
    }
}

/// 图片缓存的状态，给测试和调试用
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageStats {
    /// 缓存里的图片（含还在解码、解码失败的）
    pub cached: usize,
    /// 已经建好纹理的
    pub ready: usize,
    /// 还在解码线程里的
    pub pending: usize,
    /// 所有纹理（含 mipmap）占的显存
    pub gpu_bytes: usize,
}

enum Entry {
    Pending {
        last_used: u64,
        /// 交给解码线程的任务号。只认这一次的结果
        job: u64,
        /// 这次解码的底图尺寸
        target: (u32, u32),
    },
    Ready {
        bind: wgpu::BindGroup,
        bytes: usize,
        last_used: u64,
        /// 最近一次请求的底图尺寸（解码中的也算）。显示需要的比它大才重新解码；
        /// 因为显存预算缩小过的纹理不会因此反复重解
        target: (u32, u32),
        /// 更大尺寸的重新解码，结果回来之前照常画现在的纹理
        upgrade: Option<u64>,
    },
    Failed {
        last_used: u64,
    },
}

impl Entry {
    fn last_used(&self) -> u64 {
        match self {
            Entry::Pending { last_used, .. }
            | Entry::Ready { last_used, .. }
            | Entry::Failed { last_used } => *last_used,
        }
    }

    fn touch(&mut self, frame: u64) {
        match self {
            Entry::Pending { last_used, .. }
            | Entry::Ready { last_used, .. }
            | Entry::Failed { last_used } => *last_used = frame,
        }
    }

    /// 在解码线程里排着或正在解的任务
    fn job(&self) -> Option<u64> {
        match self {
            Entry::Pending { job, .. } => Some(*job),
            Entry::Ready { upgrade, .. } => *upgrade,
            Entry::Failed { .. } => None,
        }
    }
}

struct Job {
    img: Arc<ImageData>,
    job: u64,
    fit: Fit,
}

type Done = (ImageId, u64, Result<Decoded, String>);
/// 解码函数。测试里换成会 panic 或会卡住的版本
type DecodeFn = Arc<dyn Fn(&ImageData, u32, Fit) -> Result<Decoded, String> + Send + Sync>;

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

pub(crate) struct Images {
    cfg: ImageConfig,
    entries: HashMap<ImageId, Entry>,
    gpu_bytes: usize,
    frame: u64,
    shared: Arc<Shared>,
    next_job: u64,
    done: Receiver<Done>,
    /// GPU 的 2D 纹理单边上限（默认 limits 是 8192）
    max_texture: u32,
    thread: Option<JoinHandle<()>>,
    pub layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl Images {
    pub fn new(device: &wgpu::Device, cfg: ImageConfig, waker: Waker) -> Images {
        Self::with_decoder(device, cfg, waker, Arc::new(decode::decode))
    }

    fn with_decoder(
        device: &wgpu::Device,
        cfg: ImageConfig,
        waker: Waker,
        decode: DecodeFn,
    ) -> Images {
        let shared = Arc::new(Shared::default());
        let (done_tx, done) = mpsc::sync_channel::<Done>(MAX_DONE);
        let max_dimension = cfg.max_dimension;
        let s = shared.clone();
        // 一个解码线程就够：图片很少，而且不能和字形 worker 抢 CPU
        let thread = std::thread::Builder::new()
            .name("sotty-image-decode".into())
            .spawn(move || decode_loop(&s, &done_tx, &decode, max_dimension, &waker))
            .expect("启动图片解码线程");
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("image bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("image sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            // 和 shader.wgsl 的 MAX_ANISOTROPY 一致
            anisotropy_clamp: 16,
            ..Default::default()
        });
        Images {
            cfg,
            entries: HashMap::new(),
            gpu_bytes: 0,
            frame: 0,
            shared,
            next_job: 0,
            done,
            max_texture: device.limits().max_texture_dimension_2d,
            thread: Some(thread),
            layout,
            sampler,
        }
    }

    /// 每帧开始时调用：把解码好的图片建成纹理
    pub fn begin_frame(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.frame += 1;
        while let Ok((id, job, out)) = self.done.try_recv() {
            // 只接收条目还在等的那一次解码。期间被淘汰了、或者已经被更新的一次提交取代，就丢掉这个结果；
            // 否则同一张图的两个结果都会建纹理，显存记两遍（审查 #3）
            let Some(entry) = self.entries.get(&id) else {
                continue;
            };
            if entry.job() != Some(job) {
                continue;
            }
            let last_used = entry.last_used();
            let (old, target) = match entry {
                Entry::Ready { bytes, target, .. } => (Some(*bytes), *target),
                Entry::Pending { target, .. } => (None, *target),
                Entry::Failed { .. } => continue,
            };
            let mut d = match out {
                Ok(d) => d,
                Err(e) => {
                    log::warn!("图片 {id:?} 解码失败: {e}");
                    match self.entries.get_mut(&id) {
                        // 更大尺寸的重解失败：继续用现在的纹理，target 不变，不会反复重试
                        Some(Entry::Ready { upgrade, .. }) => *upgrade = None,
                        Some(e) => *e = Entry::Failed { last_used },
                        None => {}
                    }
                    continue;
                }
            };
            let old_bytes = old.unwrap_or(0);
            if !self.fit_in_budget(id, old_bytes, &mut d)
                && let Some(Entry::Ready { upgrade, .. }) = self.entries.get_mut(&id)
            {
                // 预算不够、缩下来还不如现在的纹理：放弃这次重解
                *upgrade = None;
                continue;
            }
            let bytes = d.gpu_bytes();
            let bind = self.upload(device, queue, &d);
            self.gpu_bytes = self.gpu_bytes - old_bytes + bytes;
            self.entries.insert(
                id,
                Entry::Ready {
                    bind,
                    bytes,
                    last_used,
                    target,
                    upgrade: None,
                },
            );
        }
    }

    /// 让新纹理放进总预算：先淘汰上一帧没画过的纹理（最久没画的先走），还放不下就丢掉最大的几级 mip。
    /// `old` 是这张图现在纹理的字节数（重解时会被替换）。返回 false 表示这是重解、而缩下来
    /// 不比现在的纹理大，不值得替换
    fn fit_in_budget(&mut self, id: ImageId, old: usize, d: &mut Decoded) -> bool {
        let max = self.cfg.max_gpu_bytes;
        let need = |s: &Self, d: &Decoded| s.gpu_bytes - old + d.gpu_bytes();
        let visible = self.frame.saturating_sub(1);
        while need(self, d) > max {
            let victim = self
                .entries
                .iter()
                .filter(|(k, e)| {
                    **k != id && matches!(e, Entry::Ready { .. }) && e.last_used() < visible
                })
                .min_by_key(|(_, e)| e.last_used())
                .map(|(k, _)| *k);
            let Some(k) = victim else { break };
            self.evict(k);
        }
        // 缩到只剩 1×1（4 字节）还放不下时照常上传：总量最多超出几个字节，图片不会消失
        let full = (d.width, d.height);
        while need(self, d) > max && d.drop_top_level() {}
        if (d.width, d.height) != full {
            log::warn!(
                "图片显存超过上限 {} MB，图片 {id:?} 从 {}x{} 缩到 {}x{}",
                max >> 20,
                full.0,
                full.1,
                d.width,
                d.height
            );
        }
        old == 0 || d.gpu_bytes() > old
    }

    /// 删掉一个条目：释放纹理的显存记账，取消它还在排队的解码
    fn evict(&mut self, id: ImageId) {
        if let Some(e) = self.entries.remove(&id) {
            if let Entry::Ready { bytes, .. } = e {
                self.gpu_bytes -= bytes;
            }
            if let Some(job) = e.job() {
                self.cancel(job);
            }
        }
    }

    fn cancel(&self, job: u64) {
        self.shared
            .queue
            .lock()
            .unwrap()
            .jobs
            .retain(|j| j.job != job);
    }

    /// 交给解码线程。队列满了丢掉最早的任务，它的条目删掉（下次出现时重新提交）
    fn submit(&mut self, img: &Arc<ImageData>, fit: Fit) -> u64 {
        self.next_job += 1;
        let job = self.next_job;
        let dropped = {
            let mut q = self.shared.queue.lock().unwrap();
            let dropped = if q.jobs.len() >= MAX_QUEUED {
                q.jobs.pop_front()
            } else {
                None
            };
            q.jobs.push_back(Job {
                img: img.clone(),
                job,
                fit,
            });
            dropped
        };
        self.shared.ready.notify_one();
        if let Some(d) = dropped {
            match self.entries.get_mut(&d.img.id) {
                Some(Entry::Ready {
                    upgrade, target, ..
                }) if *upgrade == Some(d.job) => {
                    *upgrade = None;
                    *target = (0, 0);
                }
                Some(e) if e.job() == Some(d.job) => {
                    self.entries.remove(&d.img.id);
                }
                _ => {}
            }
        }
        job
    }

    /// 解码时底图最多多大。显示这一块需要的整图分辨率是"显示尺寸 × 原图 / src"（复查 #2），
    /// 两个方向取要求更高的那个比例；再受 GPU 纹理上限和单张图的显存预算（底图加 mip 链约为底图的 4/3）约束
    fn fit(&self, size: (u32, u32), src: (u32, u32), size_px: (u32, u32)) -> Fit {
        let scale = (size_px.0 as f64 / src.0 as f64).max(size_px.1 as f64 / src.1 as f64);
        let side = |full: u32| ((full as f64 * scale).ceil() as u32).clamp(1, self.max_texture);
        Fit {
            max_w: side(size.0),
            max_h: side(size.1),
            max_pixels: (self.cfg.max_image_bytes as u64 * 3 / 16).max(1),
        }
    }

    /// UI 用的图（[`crate::ui::UiImage`]）：预乘 alpha 的 RGBA8，只有底图一级，不进缓存和显存预算
    pub fn ui_image(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> wgpu::BindGroup {
        let d = Decoded {
            width,
            height,
            levels: vec![rgba],
        };
        self.upload(device, queue, &d)
    }

    fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue, d: &Decoded) -> wgpu::BindGroup {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("image"),
            size: wgpu::Extent3d {
                width: d.width,
                height: d.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: d.levels.len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // 和网格一样在 sRGB 空间混合（非 sRGB 格式），图片颜色和文字颜色的观感一致
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let (mut w, mut h) = (d.width, d.height);
        for (level, pixels) in d.levels.iter().enumerate() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            (w, h) = ((w / 2).max(1), (h / 2).max(1));
        }
        let view = texture.create_view(&Default::default());
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("image bg"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    /// 这一帧要画这张图：返回纹理和原图尺寸；还没就绪（或者解码失败）时返回 None。
    /// 第一次见到时交给解码线程；已有的纹理比这次摆放需要的小时，按新尺寸重新解码，期间照常返回旧纹理
    pub fn lookup(&mut self, p: &ImagePlacement) -> Option<(wgpu::BindGroup, (u32, u32))> {
        let img = &p.image;
        let size = (img.width, img.height);
        let (_, _, sw, sh) = src_rect(p, size)?;
        if p.size_px.0 == 0 || p.size_px.1 == 0 {
            return None;
        }
        let fit = self.fit(size, (sw, sh), p.size_px);
        let want = fit.size(size.0, size.1);
        let frame = self.frame;
        let entry = self.entries.get_mut(&img.id);
        if let Some(e) = entry {
            e.touch(frame);
            let Entry::Ready {
                bind,
                target,
                upgrade,
                ..
            } = e
            else {
                return None;
            };
            let bind = bind.clone();
            // 比如先画一格缩略图、再显示大图（复查 #3）。超过 1.25 倍才重解：显示尺寸逐帧变大时
            // （拖动改字号、动画）不至于每帧都提交一次
            let grow = |want: u32, have: u32| want as u64 * 4 > have as u64 * 5;
            if grow(want.0, target.0) || grow(want.1, target.1) {
                let stale = upgrade.take();
                *target = want;
                if let Some(job) = stale {
                    self.cancel(job);
                }
                let job = self.submit(img, fit);
                if let Some(Entry::Ready { upgrade, .. }) = self.entries.get_mut(&img.id) {
                    *upgrade = Some(job);
                }
            }
            return Some((bind, size));
        }
        let job = self.submit(img, fit);
        self.entries.insert(
            img.id,
            Entry::Pending {
                last_used: frame,
                job,
                target: want,
            },
        );
        None
    }

    /// 帧末：释放太久没画过的图片，再把显存压到上限以内（本帧在用的不淘汰）
    pub fn end_frame(&mut self) {
        let (frame, ttl) = (self.frame, self.cfg.ttl_frames);
        let expired: Vec<ImageId> = self
            .entries
            .iter()
            .filter(|(_, e)| frame.saturating_sub(e.last_used()) > ttl)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.evict(id);
        }
        while self.gpu_bytes > self.cfg.max_gpu_bytes {
            let victim = self
                .entries
                .iter()
                .filter(|(_, e)| matches!(e, Entry::Ready { .. }) && e.last_used() < frame)
                .min_by_key(|(_, e)| e.last_used())
                .map(|(id, _)| *id);
            let Some(id) = victim else {
                log::warn!(
                    "本帧可见的图片就超过了显存上限 {} MB",
                    self.cfg.max_gpu_bytes >> 20
                );
                break;
            };
            self.evict(id);
        }
    }

    pub fn stats(&self) -> ImageStats {
        let count = |f: fn(&Entry) -> bool| self.entries.values().filter(|e| f(e)).count();
        ImageStats {
            cached: self.entries.len(),
            ready: count(|e| matches!(e, Entry::Ready { .. })),
            pending: count(|e| matches!(e, Entry::Pending { .. })),
            gpu_bytes: self.gpu_bytes,
        }
    }
}

/// 图片 pipeline：group 0 和网格共用，group 1 是每张图的纹理和采样器
pub(crate) fn pipeline(
    device: &wgpu::Device,
    globals_layout: &wgpu::BindGroupLayout,
    image_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("image shader"),
        source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("image layout"),
        bind_group_layouts: &[Some(globals_layout), Some(image_layout)],
        immediate_size: 0,
    });
    let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("image pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<ImageInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &attrs,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl Drop for Images {
    fn drop(&mut self) {
        self.shared.queue.lock().unwrap().closed = true;
        self.shared.ready.notify_all();
        // 解码线程可能正卡在结果队列满了的 send 上：先断开结果队列，它的 send 就会出错退出
        let (_, rx) = mpsc::sync_channel(0);
        drop(std::mem::replace(&mut self.done, rx));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn decode_loop(
    shared: &Shared,
    done: &SyncSender<Done>,
    decode: &DecodeFn,
    max_dimension: u32,
    waker: &Waker,
) {
    loop {
        let Job { img, job, fit } = {
            let mut q = shared.queue.lock().unwrap();
            loop {
                if q.closed {
                    return;
                }
                if let Some(j) = q.jobs.pop_front() {
                    break j;
                }
                q = shared.ready.wait(q).unwrap();
            }
        };
        // 解码器的 bug（例如复查 #1 的溢出）只让这一张图失败，不能让线程退出：
        // 线程没了，之后所有图片都会一直停在 Pending
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            decode(&img, max_dimension, fit)
        }))
        .unwrap_or_else(|_| Err("解码时 panic".into()));
        if done.send((img.id, job, out)).is_err() {
            return;
        }
        waker();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    use std::sync::atomic::{AtomicBool, Ordering};

    use sotty_core::{ImageFormat, ImageLayer, PixelRect};

    use super::*;
    use crate::gpu::GpuContext;

    /// 原尺寸显示整张图
    fn at(img: &Arc<ImageData>) -> ImagePlacement {
        ImagePlacement {
            image: img.clone(),
            row: 0,
            col: 0,
            offset_px: (0, 0),
            size_px: (img.width, img.height),
            cols: 1,
            rows: 1,
            src: PixelRect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
            layer: ImageLayer::AboveText,
            z: 0,
        }
    }

    fn wait_for(done: &AtomicUsize, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while done.load(Ordering::SeqCst) < n {
            assert!(Instant::now() < deadline, "解码线程 5 秒内没完成");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn rgba(id: u64) -> Arc<ImageData> {
        Arc::new(ImageData {
            id: ImageId(id),
            format: ImageFormat::Rgba,
            width: 4,
            height: 4,
            data: Arc::new(vec![255u8; 64]),
        })
    }

    /// 复查 #1：解码 panic 时这张图标成失败，解码线程继续处理后面的图
    #[test]
    fn a_panicking_decode_fails_one_image_and_keeps_the_worker() {
        let ctx = GpuContext::new().unwrap();
        let done = Arc::new(AtomicUsize::new(0));
        let counter = done.clone();
        let mut images = Images::with_decoder(
            &ctx.device,
            ImageConfig::default(),
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
            Arc::new(|img, max, fit| {
                if img.id == ImageId(1) {
                    panic!("测试：解码器 panic");
                }
                decode::decode(img, max, fit)
            }),
        );
        let (bad, good) = (rgba(1), rgba(2));
        images.frame += 1;
        assert!(images.lookup(&at(&bad)).is_none());
        assert!(images.lookup(&at(&good)).is_none());
        wait_for(&done, 2);
        images.begin_frame(&ctx.device, &ctx.queue);
        assert!(matches!(images.entries[&ImageId(1)], Entry::Failed { .. }));
        assert!(images.lookup(&at(&good)).is_some());
    }

    /// 审查 #3：一张图还在解码时就过了 TTL，再次出现时又提交了一次。两次结果先后回来，
    /// 只能建一个纹理，显存只记一次。（还在排队的任务会被取消，所以让第一次先进入解码再淘汰）
    #[test]
    fn superseded_decode_results_are_dropped() {
        let ctx = GpuContext::new().unwrap();
        let (decoder, gate, seen) = gated();
        let done = Arc::new(AtomicUsize::new(0));
        let counter = done.clone();
        let mut images = Images::with_decoder(
            &ctx.device,
            ImageConfig {
                ttl_frames: 1,
                ..Default::default()
            },
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
            decoder,
        );
        let img = rgba(7);
        // 第一次提交，等解码线程拿走
        images.frame += 1;
        assert!(images.lookup(&at(&img)).is_none());
        let deadline = Instant::now() + Duration::from_secs(5);
        while seen.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        images.end_frame();
        // 不再出现，过了 TTL：条目被删
        images.frame += 5;
        images.end_frame();
        assert_eq!(images.stats().cached, 0);
        // 又出现：第二次提交
        assert!(images.lookup(&at(&img)).is_none());
        gate.store(true, Ordering::SeqCst);
        wait_for(&done, 2);
        // 两个结果一起排空
        images.begin_frame(&ctx.device, &ctx.queue);
        let st = images.stats();
        assert_eq!(st.ready, 1, "{st:?}");
        assert_eq!(st.gpu_bytes, (16 + 4 + 1) * 4, "{st:?}");
    }

    /// 复查：显示尺寸一点点变大时不反复重解，超过 1.25 倍才重解
    #[test]
    fn small_growth_does_not_redecode() {
        let ctx = GpuContext::new().unwrap();
        let done = Arc::new(AtomicUsize::new(0));
        let d = done.clone();
        let mut images = Images::new(
            &ctx.device,
            ImageConfig::default(),
            Arc::new(move || {
                d.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let img = Arc::new(ImageData {
            id: ImageId(1),
            format: ImageFormat::Rgba,
            width: 400,
            height: 400,
            data: Arc::from(vec![255u8; 400 * 400 * 4]),
        });
        let sized = |n: u32| ImagePlacement {
            size_px: (n, n),
            ..at(&img)
        };
        images.frame += 1;
        assert!(images.lookup(&sized(100)).is_none());
        wait_for(&done, 1);
        images.begin_frame(&ctx.device, &ctx.queue);
        // 逐帧长到 125：不重解
        for n in 101..=125 {
            images.frame += 1;
            assert!(images.lookup(&sized(n)).is_some());
        }
        assert_eq!(images.next_job, 1, "显示尺寸一点点变大就重解了");
        // 超过 1.25 倍：重解
        assert!(images.lookup(&sized(126)).is_some());
        assert_eq!(images.next_job, 2);
    }

    /// 一个会卡住的解码器：`gate` 打开之前每个任务都停在里面（最多 10 秒：断言失败时没人开门，
    /// `Images` 析构要等解码线程退出，不能一直卡着）；记下解过哪些图
    fn gated() -> (DecodeFn, Arc<AtomicBool>, Arc<Mutex<Vec<ImageId>>>) {
        let gate = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (g, v) = (gate.clone(), seen.clone());
        let f: DecodeFn = Arc::new(move |img, max, fit| {
            v.lock().unwrap().push(img.id);
            let deadline = Instant::now() + Duration::from_secs(10);
            while !g.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            decode::decode(img, max, fit)
        });
        (f, gate, seen)
    }

    fn queued(images: &Images) -> usize {
        images.shared.queue.lock().unwrap().jobs.len()
    }

    /// 复查 #3：排队的任务有上限；图片过了 TTL 被淘汰时，它还在排队的任务取消，不再去解
    #[test]
    fn queue_is_bounded_and_evicted_images_are_not_decoded() {
        let ctx = GpuContext::new().unwrap();
        let (decoder, gate, seen) = gated();
        let mut images = Images::with_decoder(
            &ctx.device,
            ImageConfig {
                ttl_frames: 2,
                ..Default::default()
            },
            Arc::new(|| {}),
            decoder,
        );
        images.frame += 1;
        assert!(images.lookup(&at(&rgba(1))).is_none());
        // 等解码线程拿走第一张、卡在里面
        let deadline = Instant::now() + Duration::from_secs(5);
        while seen.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        for id in 2..=(MAX_QUEUED as u64 + 10) {
            images.lookup(&at(&rgba(id)));
        }
        assert_eq!(queued(&images), MAX_QUEUED);
        // 挤出队列的那几张，条目也删掉了（下次出现时重新提交），不会永远停在 Pending
        assert_eq!(images.stats().pending, MAX_QUEUED + 1);
        // 后面几帧只有第 1 张还在画，其余过了 TTL
        for _ in 0..4 {
            images.frame += 1;
            images.lookup(&at(&rgba(1)));
            images.end_frame();
        }
        assert_eq!(queued(&images), 0, "被淘汰的图片还在排队");
        gate.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(*seen.lock().unwrap(), [ImageId(1)]);
    }

    /// 复查 #3：一直不出帧（不调 begin_frame）时，解码结果不会无限堆在内存里
    #[test]
    fn decoded_results_are_bounded_while_frames_are_not_drawn() {
        let ctx = GpuContext::new().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let done = Arc::new(AtomicUsize::new(0));
        let d = done.clone();
        let mut images = Images::with_decoder(
            &ctx.device,
            ImageConfig::default(),
            Arc::new(move || {
                d.fetch_add(1, Ordering::SeqCst);
            }),
            Arc::new(move |img, max, fit| {
                c.fetch_add(1, Ordering::SeqCst);
                decode::decode(img, max, fit)
            }),
        );
        images.frame += 1;
        for id in 1..=20 {
            images.lookup(&at(&rgba(id)));
        }
        wait_for(&done, MAX_DONE);
        std::thread::sleep(Duration::from_millis(50));
        // 结果队列满了以后，解码线程最多再解一张，拿着它等
        assert!(calls.load(Ordering::SeqCst) <= MAX_DONE + 1);
        // 出帧以后陆续取走，全部就绪
        let deadline = Instant::now() + Duration::from_secs(5);
        while images.stats().ready < 20 {
            assert!(Instant::now() < deadline, "{:?}", images.stats());
            images.begin_frame(&ctx.device, &ctx.queue);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
