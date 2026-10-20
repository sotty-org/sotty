//! wgpu 渲染器：实例缓冲按"固定槽位"布局——前 N 个是背景槽（每格一个），后 N 个是前景槽。
//! 槽位固定使得行级 damage tracking 很自然：只重建并上传脏行对应的两段。

use std::time::{Duration, Instant};

use bytemuck::{Pod, Zeroable};

use crate::glyph::GlyphCache;
use crate::grid::{self, Grid};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
pub struct Instance {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub uv: [u16; 4],
    pub color: [u8; 4],
    pub kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    screen: [f32; 2],
    _pad: [f32; 2],
}

pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl Gpu {
    pub fn new(compatible: Option<&wgpu::Surface<'_>>) -> (Gpu, String) {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        Self::with_instance(instance, compatible)
    }
    pub fn with_instance(instance: wgpu::Instance, compatible: Option<&wgpu::Surface<'_>>) -> (Gpu, String) {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: compatible,
            ..Default::default()
        }))
        .expect("没有可用的 GPU adapter");
        let info = adapter.get_info();
        let desc = format!("{} ({:?}, driver {:?} {})", info.name, info.backend, info.driver, info.driver_info);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("render-proto"),
            ..Default::default()
        }))
        .expect("request_device 失败");
        (Gpu { instance, adapter, device, queue }, desc)
    }
}

#[derive(Default, Clone, Copy)]
pub struct BuildTimes {
    pub build: Duration,
    pub upload: Duration,
    pub rows_rebuilt: usize,
    pub upload_bytes: usize,
}

pub struct Renderer {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    globals_buf: wgpu::Buffer,
    inst_buf: wgpu::Buffer,
    pub instances: Vec<Instance>,
    cols: usize,
    rows: usize,
    pub format: wgpu::TextureFormat,
    pub clear: wgpu::Color,
    pub screen: (u32, u32),
}

impl Renderer {
    pub fn new(gpu: &Gpu, glyphs: &GlyphCache, format: wgpu::TextureFormat, cols: usize, rows: usize, screen: (u32, u32)) -> Self {
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("grid shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("grid bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("atlas sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mask_view = glyphs.mask_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let color_view = glyphs.color_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("grid bg"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&mask_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&color_view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grid layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Uint16x4, 3 => Unorm8x4, 4 => Uint32];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grid pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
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
        });
        let n = cols * rows * 2;
        let inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances"),
            size: (n * std::mem::size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bg = grid::DEFAULT_BG;
        let r = Renderer {
            pipeline,
            bind_group,
            globals_buf,
            inst_buf,
            instances: vec![Instance::default(); n],
            cols,
            rows,
            format,
            clear: wgpu::Color { r: bg[0] as f64 / 255.0, g: bg[1] as f64 / 255.0, b: bg[2] as f64 / 255.0, a: 1.0 },
            screen,
        };
        r.set_screen(&gpu.queue, screen);
        r
    }

    pub fn set_screen(&self, queue: &wgpu::Queue, screen: (u32, u32)) {
        let g = Globals { screen: [screen.0 as f32, screen.1 as f32], _pad: [0.0; 2] };
        queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&g));
    }

    /// 把脏行转换为实例数据并上传。damage=false 时强制全屏重建（Alacritty 式每帧全量）。
    pub fn prepare(&mut self, grid: &mut Grid, glyphs: &mut GlyphCache, queue: &wgpu::Queue, damage: bool) -> BuildTimes {
        let t0 = Instant::now();
        if !damage {
            grid.mark_all_dirty();
        }
        let mut rows_rebuilt = 0;
        loop {
            glyphs.reset_happened = false;
            for r in 0..self.rows {
                if grid.dirty[r] {
                    self.build_row(grid, r, glyphs, queue);
                    rows_rebuilt += 1;
                }
            }
            if !glyphs.reset_happened {
                break;
            }
            // 图集在本帧中途被清空，之前写入的实例可能引用了失效的 uv：全部重建
            grid.mark_all_dirty();
        }
        let t1 = Instant::now();
        // 上传：连续脏行合并为一段（背景段 + 前景段各一次 write_buffer）
        let n = self.cols * self.rows;
        let stride = std::mem::size_of::<Instance>();
        let mut bytes = 0;
        let mut r = 0;
        while r < self.rows {
            if !grid.dirty[r] {
                r += 1;
                continue;
            }
            let start = r;
            while r < self.rows && grid.dirty[r] {
                grid.dirty[r] = false;
                r += 1;
            }
            let (a, b) = (start * self.cols, r * self.cols);
            for base in [0, n] {
                let slice = &self.instances[base + a..base + b];
                queue.write_buffer(&self.inst_buf, ((base + a) * stride) as u64, bytemuck::cast_slice(slice));
                bytes += slice.len() * stride;
            }
        }
        BuildTimes { build: t1 - t0, upload: t1.elapsed(), rows_rebuilt, upload_bytes: bytes }
    }

    #[inline]
    fn build_row(&mut self, grid: &Grid, r: usize, glyphs: &mut GlyphCache, queue: &wgpu::Queue) {
        let cols = self.cols;
        let n = cols * self.rows;
        let cw = glyphs.metrics.cell_w;
        let chh = glyphs.metrics.cell_h;
        let y = (r as u32 * chh) as f32;
        let row = &grid.cells[r * cols..(r + 1) * cols];
        for (c, cell) in row.iter().enumerate() {
            let x = (c as u32 * cw) as f32;
            let i = r * cols + c;
            // 背景
            self.instances[i] = if cell.bg == grid::DEFAULT_BG {
                Instance::default()
            } else {
                Instance { pos: [x, y], size: [cw as f32, chh as f32], uv: [0; 4], color: cell.bg, kind: 0 }
            };
            // 前景
            self.instances[n + i] = if cell.flags & grid::SPACER != 0 || cell.ch == ' ' {
                Instance::default()
            } else {
                let cells = if cell.flags & grid::WIDE != 0 { 2 } else { 1 };
                let g = glyphs.get(cell.ch, cell.flags, cells, queue);
                if g.kind == 0 {
                    Instance::default()
                } else {
                    Instance {
                        pos: [x + g.off[0] as f32, y + g.off[1] as f32],
                        size: [g.size[0] as f32, g.size[1] as f32],
                        uv: g.uv,
                        color: cell.fg,
                        kind: g.kind as u32,
                    }
                }
            };
        }
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("grid pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(self.clear), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.inst_buf.slice(..));
        // 一次 draw call：所有背景实例 + 所有前景实例
        pass.draw(0..4, 0..self.instances.len() as u32);
    }
}

fn tex_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// 离屏渲染目标 + 读回（截图 / 离屏 5K 压测用）
pub struct Offscreen {
    pub tex: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: (u32, u32),
}

impl Offscreen {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, size: (u32, u32)) -> Self {
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen"),
            size: wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        Offscreen { tex, view, size }
    }

    /// 读回为 RGBA8 并写 PNG
    pub fn save_png(&self, gpu: &Gpu, path: &str) {
        let (w, h) = self.size;
        let bpr = (w * 4).div_ceil(256) * 256;
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (bpr * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("readback") });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &self.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bpr), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([enc.finish()]);
        buf.map_async(wgpu::MapMode::Read, .., |r| r.expect("map 失败"));
        gpu.device.poll(wgpu::PollType::Wait { submission_index: None, timeout: None }).expect("poll");
        let data = buf.get_mapped_range(..).expect("mapped range");
        let bgra = matches!(self.tex.format(), wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let row = &data[(y * bpr) as usize..(y * bpr + w * 4) as usize];
            for p in row.chunks(4) {
                if bgra {
                    rgba.extend_from_slice(&[p[2], p[1], p[0], 255]);
                } else {
                    rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
                }
            }
        }
        let file = std::fs::File::create(path).expect("创建 png 失败");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().expect("png header");
        wr.write_image_data(&rgba).expect("png data");
    }
}
