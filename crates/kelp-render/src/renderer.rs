//! 对 app 的入口：surface、pipeline、帧流程。设计见 §7。
//!
//! 每次 `render` 都完整吸收快照（建实例、上传 GPU、`snap.damage.clear()`），
//! 遮挡、Lost、Timeout 时只是不 present。唯一的例外是 `sync_held`：内核这时没写快照。

use std::sync::Arc;

use anyhow::Context;
use bytemuck::{Pod, Zeroable};
use kelp_core::{GridSize, RenderSnapshot};

use crate::font::{CellMetrics, FontBackend, FontConfig};
use crate::glyph::{GlyphConfig, Glyphs, Waker};
use crate::gpu::GpuContext;
use crate::grid::{BuildCtx, CellInstance, PaneStats, PaneView, Theme};

#[cfg(target_os = "macos")]
pub type PlatformFonts = crate::font::coretext::CoreTextFonts;

#[derive(Clone, Debug)]
pub struct RenderConfig {
    pub font: FontConfig,
    /// 网格四周的留白，逻辑像素
    pub padding: f32,
    pub glyphs: GlyphConfig,
    /// desired_maximum_frame_latency；改成 1 能降低输入延迟，但可能掉帧，待实测（§7.3）
    pub frame_latency: u32,
}

impl Default for RenderConfig {
    fn default() -> Self {
        RenderConfig {
            font: FontConfig::default(),
            padding: 6.0,
            glyphs: GlyphConfig::default(),
            frame_latency: 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    Occluded,
    /// DEC 2026 同步输出中，内核没写快照
    SyncHeld,
    Timeout,
    /// surface 丢失或过期，已经重新 configure
    Reconfigured,
}

#[derive(Clone, Copy, Debug)]
pub enum FrameOutcome {
    Presented(PaneStats),
    Skipped(SkipReason),
    /// 画出来了，但还有字形在 worker 里，或者结果没排空，请再请求一帧
    NeedsRedraw(PaneStats),
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    screen: [f32; 2],
    _pad: [f32; 2],
}

enum Target {
    Surface {
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
    },
    Offscreen {
        texture: wgpu::Texture,
    },
}

pub struct Renderer {
    ctx: Arc<GpuContext>,
    target: Target,
    size: (u32, u32),
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    globals: wgpu::Buffer,
    glyphs: Glyphs<PlatformFonts>,
    cfg: RenderConfig,
    waker: Waker,
    scale: f64,
    focused: bool,
    /// 度量代际：字号或 scale 变化时加 1，PaneView 据此整屏重建
    generation: u64,
    /// 上一帧有图集页被淘汰，下一帧整屏重建
    force_full: bool,
}

impl Renderer {
    /// `target` 通常是 `Arc<winit::Window>`；平台原生 UI 时也可以是 NSView 的句柄。`size` 是物理像素。
    pub fn new(
        ctx: Arc<GpuContext>,
        target: impl Into<wgpu::SurfaceTarget<'static>>,
        size: (u32, u32),
        scale_factor: f64,
        cfg: RenderConfig,
        waker: Waker,
    ) -> anyhow::Result<Renderer> {
        let surface = ctx
            .instance
            .create_surface(target)
            .context("create_surface 失败")?;
        let caps = surface.get_capabilities(&ctx.adapter);
        // 非 sRGB 格式：在 sRGB 空间混合，观感接近 macOS 原生终端（render-proto 的结论）
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| *f == wgpu::TextureFormat::Bgra8Unorm)
            .or_else(|| caps.formats.iter().copied().find(|f| !f.is_srgb()))
            .unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.0.max(1),
            height: size.1.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: cfg.frame_latency,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            color_space: Default::default(),
        };
        surface.configure(&ctx.device, &config);
        Self::build(
            ctx,
            Target::Surface { surface, config },
            format,
            size,
            scale_factor,
            cfg,
            waker,
        )
    }

    /// 不带窗口，画到一张纹理上（测试、截图、压测用）
    pub fn new_offscreen(
        ctx: Arc<GpuContext>,
        size: (u32, u32),
        scale_factor: f64,
        cfg: RenderConfig,
        waker: Waker,
    ) -> anyhow::Result<Renderer> {
        let format = wgpu::TextureFormat::Bgra8Unorm;
        let texture = Self::offscreen_texture(&ctx.device, format, size);
        Self::build(
            ctx,
            Target::Offscreen { texture },
            format,
            size,
            scale_factor,
            cfg,
            waker,
        )
    }

    fn offscreen_texture(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        size: (u32, u32),
    ) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen"),
            size: wgpu::Extent3d {
                width: size.0.max(1),
                height: size.1.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    fn build(
        ctx: Arc<GpuContext>,
        target: Target,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        scale: f64,
        cfg: RenderConfig,
        waker: Waker,
    ) -> anyhow::Result<Renderer> {
        let device = &ctx.device;
        let fonts = Arc::new(PlatformFonts::new(&cfg.font, scale)?);
        let glyphs = Glyphs::new(device, fonts, cfg.glyphs.clone(), waker.clone());
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("grid shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("grid/shader.wgsl").into()),
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
            ],
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grid layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Uint16x2, 3 => Unorm8x4, 4 => Uint16x2];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("grid pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<CellInstance>() as u64,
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
        });
        let bind_group = Self::make_bind_group(device, &layout, &globals, &glyphs);
        let r = Renderer {
            ctx,
            target,
            size,
            format,
            pipeline,
            layout,
            bind_group,
            globals,
            glyphs,
            cfg,
            waker,
            scale,
            focused: true,
            generation: 0,
            force_full: false,
        };
        r.write_globals();
        Ok(r)
    }

    fn make_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
        glyphs: &Glyphs<PlatformFonts>,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("grid bg"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(glyphs.mask_view()),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(glyphs.color_view()),
                },
            ],
        })
    }

    fn write_globals(&self) {
        let g = Globals {
            screen: [self.size.0.max(1) as f32, self.size.1.max(1) as f32],
            _pad: [0.0; 2],
        };
        self.ctx
            .queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
    }

    pub fn cell_metrics(&self) -> CellMetrics {
        self.glyphs.fonts().metrics()
    }

    fn padding_px(&self) -> f32 {
        (self.cfg.padding as f64 * self.scale).round() as f32
    }

    /// 当前 surface 放得下的网格，直接交给 `TerminalCore::resize`
    pub fn grid_size(&self) -> GridSize {
        let m = self.cell_metrics();
        let pad = 2.0 * self.padding_px();
        let fit =
            |px: u32, cell: u16| (((px as f32 - pad).max(0.0) / cell as f32).floor() as u16).max(1);
        GridSize {
            cols: fit(self.size.0, m.cell_w),
            rows: fit(self.size.1, m.cell_h),
            cell_width_px: m.cell_w,
            cell_height_px: m.cell_h,
        }
    }

    pub fn resize(&mut self, size: (u32, u32)) -> GridSize {
        if size != self.size {
            self.size = size;
            match &mut self.target {
                Target::Surface { surface, config } => {
                    config.width = size.0.max(1);
                    config.height = size.1.max(1);
                    surface.configure(&self.ctx.device, config);
                }
                Target::Offscreen { texture } => {
                    *texture = Self::offscreen_texture(&self.ctx.device, self.format, size)
                }
            }
            self.write_globals();
        }
        self.grid_size()
    }

    /// 窗口移到另一块屏：重算度量、清空字形缓存
    pub fn set_scale_factor(&mut self, scale: f64) -> anyhow::Result<GridSize> {
        if scale != self.scale {
            self.scale = scale;
            self.reload_fonts()?;
        }
        Ok(self.grid_size())
    }

    /// 字号热切换（Cmd +/-）
    pub fn set_font_size(&mut self, size_pt: f32) -> anyhow::Result<GridSize> {
        if size_pt != self.cfg.font.size_pt {
            self.cfg.font.size_pt = size_pt;
            self.reload_fonts()?;
        }
        Ok(self.grid_size())
    }

    fn reload_fonts(&mut self) -> anyhow::Result<()> {
        let fonts = Arc::new(PlatformFonts::new(&self.cfg.font, self.scale)?);
        self.glyphs = Glyphs::new(
            &self.ctx.device,
            fonts,
            self.cfg.glyphs.clone(),
            self.waker.clone(),
        );
        self.bind_group =
            Self::make_bind_group(&self.ctx.device, &self.layout, &self.globals, &self.glyphs);
        self.generation += 1;
        Ok(())
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    pub fn render(&mut self, pane: &mut PaneView, snap: &mut RenderSnapshot) -> FrameOutcome {
        if snap.sync_held {
            return FrameOutcome::Skipped(SkipReason::SyncHeld);
        }
        let device = &self.ctx.device;
        let newly_ready = self.glyphs.begin_frame();
        let pad = self.padding_px();
        let metrics = self.cell_metrics();
        let mut build = BuildCtx {
            glyphs: &mut self.glyphs,
            metrics,
            origin: [pad, pad],
            focused: self.focused,
            generation: self.generation,
            glyphs_ready: newly_ready > 0,
            force_full: std::mem::take(&mut self.force_full),
        };
        let stats = pane.update(snap, &mut build);
        snap.damage.clear();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("frame"),
        });
        let glyph_frame = self.glyphs.end_frame(device, &mut encoder);
        if glyph_frame.textures_changed {
            self.bind_group =
                Self::make_bind_group(device, &self.layout, &self.globals, &self.glyphs);
        }
        if glyph_frame.evicted {
            self.force_full = true;
        }
        pane.upload(device, &self.ctx.queue);

        let theme = Theme {
            palette: &snap.palette,
            reverse: snap.reverse_video,
        };
        let bg = theme.default_bg();
        let clear = wgpu::Color {
            r: bg.r as f64 / 255.0,
            g: bg.g as f64 / 255.0,
            b: bg.b as f64 / 255.0,
            a: 1.0,
        };

        // acquire 放在最后，CPU 的工作和等 drawable 重叠（§7.3）
        let (frame, view) = match &self.target {
            Target::Surface { surface, config } => match surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t)
                | wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                    let view = t.texture.create_view(&Default::default());
                    (Some(t), view)
                }
                other => {
                    // 字形上传已经录进 encoder，照样提交
                    self.ctx.queue.submit([encoder.finish()]);
                    let reason = match other {
                        wgpu::CurrentSurfaceTexture::Occluded => SkipReason::Occluded,
                        wgpu::CurrentSurfaceTexture::Timeout => SkipReason::Timeout,
                        _ => {
                            surface.configure(device, config);
                            SkipReason::Reconfigured
                        }
                    };
                    return FrameOutcome::Skipped(reason);
                }
            },
            Target::Offscreen { texture } => (None, texture.create_view(&Default::default())),
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("grid pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pane.draw(&mut pass);
        }
        self.ctx.queue.submit([encoder.finish()]);
        if let Some(frame) = frame {
            self.ctx.queue.present(frame);
        }
        if self.glyphs.has_backlog() || self.force_full {
            FrameOutcome::NeedsRedraw(stats)
        } else {
            FrameOutcome::Presented(stats)
        }
    }

    /// 离屏模式下读回最近一帧，返回 RGBA8（测试和截图用）
    pub fn read_offscreen(&self) -> Option<(u32, u32, Vec<u8>)> {
        let Target::Offscreen { texture } = &self.target else {
            return None;
        };
        let (w, h) = (texture.width(), texture.height());
        let bpr = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let device = &self.ctx.device;
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (bpr * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.submit([enc.finish()]);
        buf.map_async(wgpu::MapMode::Read, .., |r| r.expect("map 失败"));
        device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .ok()?;
        let data = buf.get_mapped_range(..).ok()?;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for p in data[(y * bpr) as usize..(y * bpr + w * 4) as usize].as_chunks::<4>().0 {
                rgba.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            }
        }
        Some((w, h, rgba))
    }
}
