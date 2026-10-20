//! 内嵌图片（kitty graphics）：按 `ImageId` 缓存纹理，PNG 在解码线程里解，绘制时和网格按层叠放。
//! 接口见 `kelp_core::image`，分工见 `docs/design/kelp-core.md`「内嵌图片」。
//!
//! - 纹理还没就绪的帧先不画这张图；解码完成时调用 waker，app 再出一帧。
//! - 不再出现的图片过 `ttl_frames` 帧释放；所有纹理（含 mipmap）加起来不超过 `max_gpu_bytes`，
//!   超出时先淘汰最久没画过的。
//! - 缩小时三线性采样（线性 + mipmap），截图类图片缩小时不发糊、不出摩尔纹。
//! - 纹理尺寸不信任上游的上限：解码时按 GPU 的纹理单边上限、显示尺寸的 2 倍和单张图的显存预算
//!   缩小（审查 #1、#2）。

mod decode;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use bytemuck::{Pod, Zeroable};
use kelp_core::{ImageData, ImageId, ImagePlacement};

use crate::font::CellMetrics;
use crate::glyph::Waker;
use decode::{Decoded, Fit};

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
        let (w, h) = size;
        let sx = p.src.x.min(w);
        let sy = p.src.y.min(h);
        // 宽或高为 0 表示取到图片边缘（kitty 的 w=0、h=0）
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
        if sw == 0 || sh == 0 {
            return None;
        }
        if p.size_px.0 == 0 || p.size_px.1 == 0 {
            return None;
        }
        let (cw, ch) = (m.cell_w as f32, m.cell_h as f32);
        let (dw, dh) = (p.size_px.0 as f32, p.size_px.1 as f32);
        let x = origin[0] + p.col as f32 * cw + p.offset_px.0 as f32;
        let y = origin[1] + p.row as f32 * ch + p.offset_px.1 as f32;
        let (w, h) = (w as f32, h as f32);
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
        /// 交给解码线程的任务号。同一张图可能被提交两次（第一次还没解完就被 TTL 淘汰、
        /// 又重新出现），只认最后一次：它带着最新的显示尺寸
        job: u64,
        /// 原图尺寸，摆放的 `src` 按它换算成 UV（纹理可能被缩小过）
        size: (u32, u32),
    },
    Ready {
        bind: wgpu::BindGroup,
        size: (u32, u32),
        bytes: usize,
        last_used: u64,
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
}

type Job = (Arc<ImageData>, u64, Fit);
type Done = (ImageId, u64, Result<Decoded, String>);
/// 解码函数。测试里换成会 panic 或会卡住的版本
type DecodeFn = Arc<dyn Fn(&ImageData, u32, Fit) -> Result<Decoded, String> + Send + Sync>;

pub(crate) struct Images {
    cfg: ImageConfig,
    entries: HashMap<ImageId, Entry>,
    gpu_bytes: usize,
    frame: u64,
    jobs: Option<Sender<Job>>,
    next_job: u64,
    done: Receiver<Done>,
    /// GPU 的 2D 纹理单边上限（默认 limits 是 8192）
    max_texture: u32,
    cancelled: Arc<AtomicBool>,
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
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (done_tx, done) = mpsc::channel::<Done>();
        let cancelled = Arc::new(AtomicBool::new(false));
        let max_dimension = cfg.max_dimension;
        let job_rx = Mutex::new(job_rx);
        let c = cancelled.clone();
        // 一个解码线程就够：图片很少，而且不能和字形 worker 抢 CPU
        let thread = std::thread::Builder::new()
            .name("kelp-image-decode".into())
            .spawn(move || {
                while let Ok((img, job, fit)) = job_rx.lock().unwrap().recv() {
                    if c.load(Ordering::Acquire) {
                        continue;
                    }
                    // 解码器的 bug（例如复查 #1 的溢出）只让这一张图失败，不能让线程退出：
                    // 线程没了，之后所有图片都会一直停在 Pending
                    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        decode(&img, max_dimension, fit)
                    }))
                    .unwrap_or_else(|_| Err("解码时 panic".into()));
                    if done_tx.send((img.id, job, out)).is_err() {
                        break;
                    }
                    waker();
                }
            })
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
            ..Default::default()
        });
        Images {
            cfg,
            entries: HashMap::new(),
            gpu_bytes: 0,
            frame: 0,
            jobs: Some(jobs),
            next_job: 0,
            done,
            max_texture: device.limits().max_texture_dimension_2d,
            cancelled,
            thread: Some(thread),
            layout,
            sampler,
        }
    }

    /// 每帧开始时调用：把解码好的图片建成纹理
    pub fn begin_frame(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.frame += 1;
        while let Ok((id, job, out)) = self.done.try_recv() {
            // 只接收条目还在等的那一次解码。期间被淘汰了（不再出现）、已经就绪、或者已经被更新的一次提交
            // 取代，就丢掉这个结果；否则同一张图的两个结果都会建纹理，显存记两遍（审查 #3）
            let Some(&Entry::Pending {
                last_used,
                job: want,
                size,
            }) = self.entries.get(&id)
            else {
                continue;
            };
            if job != want {
                continue;
            }
            let entry = match out {
                Ok(d) => {
                    let bytes = d.gpu_bytes();
                    let bind = self.upload(device, queue, &d);
                    self.gpu_bytes += bytes;
                    Entry::Ready {
                        bind,
                        size,
                        bytes,
                        last_used,
                    }
                }
                Err(e) => {
                    log::warn!("图片 {id:?} 解码失败: {e}");
                    Entry::Failed { last_used }
                }
            };
            self.entries.insert(id, entry);
        }
    }

    /// 解码时底图最多多大：GPU 纹理上限、显示尺寸的 2 倍（给之后更大的摆放留余量）、
    /// 单张图的显存预算（底图加 mip 链约为底图的 4/3）
    fn fit(&self, size_px: (u32, u32)) -> Fit {
        let side = |display: u32| {
            if display == 0 {
                self.max_texture
            } else {
                display.saturating_mul(2).min(self.max_texture)
            }
        };
        Fit {
            max_w: side(size_px.0),
            max_h: side(size_px.1),
            max_pixels: (self.cfg.max_image_bytes as u64 * 3 / 16).max(1),
        }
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

    /// 这一帧要画这张图：返回纹理和原图尺寸；还没就绪（或者解码失败）时返回 None，
    /// 第一次见到时交给解码线程。`size_px` 是这次摆放的显示尺寸，决定解码时缩到多大
    pub fn lookup(
        &mut self,
        img: &Arc<ImageData>,
        size_px: (u32, u32),
    ) -> Option<(wgpu::BindGroup, (u32, u32))> {
        let frame = self.frame;
        match self.entries.get_mut(&img.id) {
            Some(e) => {
                e.touch(frame);
                match e {
                    Entry::Ready { bind, size, .. } => Some((bind.clone(), *size)),
                    _ => None,
                }
            }
            None => {
                self.next_job += 1;
                let job = self.next_job;
                if let Some(jobs) = &self.jobs {
                    let _ = jobs.send((img.clone(), job, self.fit(size_px)));
                }
                self.entries.insert(
                    img.id,
                    Entry::Pending {
                        last_used: frame,
                        job,
                        size: (img.width, img.height),
                    },
                );
                None
            }
        }
    }

    /// 帧末：释放太久没画过的图片，再把显存压到上限以内（本帧在用的不淘汰）
    pub fn end_frame(&mut self) {
        let (frame, ttl) = (self.frame, self.cfg.ttl_frames);
        let mut freed = 0;
        self.entries.retain(|_, e| {
            let keep = frame.saturating_sub(e.last_used()) <= ttl;
            if !keep && let Entry::Ready { bytes, .. } = e {
                freed += *bytes;
            }
            keep
        });
        self.gpu_bytes -= freed;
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
            if let Some(Entry::Ready { bytes, .. }) = self.entries.remove(&id) {
                self.gpu_bytes -= bytes;
            }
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
        self.cancelled.store(true, Ordering::Release);
        self.jobs = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    use kelp_core::ImageFormat;

    use super::*;
    use crate::gpu::GpuContext;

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
            data: Arc::from([255u8; 64].as_slice()),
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
        assert!(images.lookup(&bad, (4, 4)).is_none());
        assert!(images.lookup(&good, (4, 4)).is_none());
        wait_for(&done, 2);
        images.begin_frame(&ctx.device, &ctx.queue);
        assert!(matches!(images.entries[&ImageId(1)], Entry::Failed { .. }));
        assert!(images.lookup(&good, (4, 4)).is_some());
    }

    /// 审查 #3：一张图还在解码时就过了 TTL，再次出现时又提交了一次。两次结果先后回来，
    /// 只能建一个纹理，显存只记一次
    #[test]
    fn superseded_decode_results_are_dropped() {
        let ctx = GpuContext::new().unwrap();
        let done = Arc::new(AtomicUsize::new(0));
        let counter = done.clone();
        let mut images = Images::new(
            &ctx.device,
            ImageConfig {
                ttl_frames: 1,
                ..Default::default()
            },
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let img = Arc::new(ImageData {
            id: ImageId(7),
            format: ImageFormat::Rgba,
            width: 4,
            height: 4,
            data: Arc::from([255u8; 64].as_slice()),
        });
        // 第一次提交。这里不调 begin_frame，模拟结果还没来得及排空
        images.frame += 1;
        assert!(images.lookup(&img, (4, 4)).is_none());
        images.end_frame();
        // 不再出现，过了 TTL：条目被删
        images.frame += 5;
        images.end_frame();
        assert_eq!(images.stats().cached, 0);
        // 又出现：第二次提交
        assert!(images.lookup(&img, (4, 4)).is_none());
        let deadline = Instant::now() + Duration::from_secs(5);
        while done.load(Ordering::SeqCst) < 2 {
            assert!(Instant::now() < deadline, "解码线程 5 秒内没完成");
            std::thread::sleep(Duration::from_millis(1));
        }
        // 两个结果一起排空
        images.begin_frame(&ctx.device, &ctx.queue);
        let st = images.stats();
        assert_eq!(st.ready, 1, "{st:?}");
        assert_eq!(st.gpu_bytes, (16 + 4 + 1) * 4, "{st:?}");
    }
}
