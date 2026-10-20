//! 内嵌图片（kitty graphics）：按 `ImageId` 缓存纹理，PNG 在解码线程里解，绘制时和网格按层叠放。
//! 接口见 `kelp_core::image`，分工见 `docs/design/kelp-core.md`「内嵌图片」。
//!
//! - 纹理还没就绪的帧先不画这张图；解码完成时调用 waker，app 再出一帧。
//! - 不再出现的图片过 `ttl_frames` 帧释放；所有纹理（含 mipmap）加起来不超过 `max_gpu_bytes`，
//!   超出时先淘汰最久没画过的。
//! - 缩小时三线性采样（线性 + mipmap），截图类图片缩小时不发糊、不出摩尔纹。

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
use decode::Decoded;

#[derive(Clone, Debug)]
pub struct ImageConfig {
    /// 所有图片纹理（含 mipmap）的显存上限
    pub max_gpu_bytes: usize,
    /// 多少帧没被画过的图片释放纹理（约 2.5 秒 @120 Hz）
    pub ttl_frames: u64,
    /// 解码时再校验一遍的单边上限，和 `ImagePolicy::max_dimension` 一致
    pub max_dimension: u32,
}

impl Default for ImageConfig {
    fn default() -> Self {
        ImageConfig {
            max_gpu_bytes: 256 << 20,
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
            Entry::Pending { last_used }
            | Entry::Ready { last_used, .. }
            | Entry::Failed { last_used } => *last_used,
        }
    }

    fn touch(&mut self, frame: u64) {
        match self {
            Entry::Pending { last_used }
            | Entry::Ready { last_used, .. }
            | Entry::Failed { last_used } => *last_used = frame,
        }
    }
}

type Done = (ImageId, Result<Decoded, String>);

pub(crate) struct Images {
    cfg: ImageConfig,
    entries: HashMap<ImageId, Entry>,
    gpu_bytes: usize,
    frame: u64,
    jobs: Option<Sender<Arc<ImageData>>>,
    done: Receiver<Done>,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl Images {
    pub fn new(device: &wgpu::Device, cfg: ImageConfig, waker: Waker) -> Images {
        let (jobs, job_rx) = mpsc::channel::<Arc<ImageData>>();
        let (done_tx, done) = mpsc::channel::<Done>();
        let cancelled = Arc::new(AtomicBool::new(false));
        let max_dimension = cfg.max_dimension;
        let job_rx = Mutex::new(job_rx);
        let c = cancelled.clone();
        // 一个解码线程就够：图片很少，而且不能和字形 worker 抢 CPU
        let thread = std::thread::Builder::new()
            .name("kelp-image-decode".into())
            .spawn(move || {
                while let Ok(img) = job_rx.lock().unwrap().recv() {
                    if c.load(Ordering::Acquire) {
                        continue;
                    }
                    let out = decode::decode(&img, max_dimension);
                    if done_tx.send((img.id, out)).is_err() {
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
            done,
            cancelled,
            thread: Some(thread),
            layout,
            sampler,
        }
    }

    /// 每帧开始时调用：把解码好的图片建成纹理
    pub fn begin_frame(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        self.frame += 1;
        while let Ok((id, out)) = self.done.try_recv() {
            // 期间被淘汰了（不再出现），就不要了
            let Some(last_used) = self.entries.get(&id).map(Entry::last_used) else {
                continue;
            };
            let entry = match out {
                Ok(d) => {
                    let bytes = d.gpu_bytes();
                    let bind = self.upload(device, queue, &d);
                    self.gpu_bytes += bytes;
                    Entry::Ready {
                        bind,
                        size: (d.width, d.height),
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
    /// 第一次见到时交给解码线程
    pub fn lookup(&mut self, img: &Arc<ImageData>) -> Option<(wgpu::BindGroup, (u32, u32))> {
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
                if let Some(jobs) = &self.jobs {
                    let _ = jobs.send(img.clone());
                }
                self.entries
                    .insert(img.id, Entry::Pending { last_used: frame });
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
