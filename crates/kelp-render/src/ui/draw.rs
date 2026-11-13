//! UiList → 实例。主体按 (列表 id, generation, 度量代际) 缓存，动画区每帧按时钟重建。

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

use super::{Cmd, Icon, Overflow, Rect, Rgba};
use crate::font::FontBackend;
use crate::font::ui_text::UiTextSystem;
use crate::glyph::{AtlasGlyph, Glyphs, UiGlyphKey};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default, Debug)]
pub(crate) struct UiInstance {
    rect: [f32; 4],
    clip: [f32; 4],
    color: [u8; 4],
    color2: [u8; 4],
    params: [f32; 4],
    uv: [u16; 2],
    kind: u16,
    page: u16,
}

const RECT: u16 = 0;
const MASK: u16 = 1;
const COLOR: u16 = 2;
const DOT: u16 = 3;
const SPINNER: u16 = 4;
const WARNING: u16 = 5;
const CLOSE: u16 = 7;
const PLUS: u16 = 8;
const CHEVRON: u16 = 9;
const CHECK: u16 = 10;
const EXPAND: u16 = 11;
const COLLAPSE: u16 = 12;
const HAND: u16 = 13;
const CHEVRON_RIGHT: u16 = 14;
const IMAGE: u16 = 15;
const SHADOW: u16 = 16;
const FOLDER: u16 = 17;
const SPEAKER: u16 = 18;
const RESTART: u16 = 19;
const PHONE: u16 = 20;
const GEAR: u16 = 21;
const PALETTE: u16 = 22;
const MOUSE: u16 = 23;
const KEYBOARD: u16 = 24;
const IMPORT: u16 = 25;
const SEARCH: u16 = 26;
const CHEVRON_UP: u16 = 27;

/// spinner 每秒一圈，按这个频率请求重画（kelp-app.md §6.4）：一段弧跳着转显得卡，所以要连续。
/// 实际帧率不超过屏幕的刷新率，display link 每个 vsync 最多出一帧。
pub(crate) const SPINNER_FPS: u32 = 120;

const NO_CLIP: [f32; 4] = [-1e9, -1e9, 1e9, 1e9];

fn rgba(c: Rgba) -> [u8; 4] {
    [c.r, c.g, c.b, c.a]
}

/// `blend` 为 None 时直接写入（替换），给透明背景下的 pane 底色用（见 `Renderer::fill_pipeline`）。
/// group 1 是 [`super::UiImage`] 的纹理：没有图的 draw 也要绑一张（`Renderer::blank_image`）
pub(crate) fn pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    image_layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ui shader"),
        source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ui layout"),
        bind_group_layouts: &[Some(layout), Some(image_layout)],
        immediate_size: 0,
    });
    let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Unorm8x4, 3 => Unorm8x4, 4 => Float32x4, 5 => Uint16x2, 6 => Uint16x2];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if blend.is_some() {
            "ui pipeline"
        } else {
            "fill pipeline"
        }),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<UiInstance>() as u64,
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
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) struct BuildCtx<'a, B: FontBackend> {
    pub glyphs: &'a mut Glyphs<B>,
    pub text: &'a Arc<UiTextSystem>,
    pub scale: f32,
    /// spinner 相位 0..1
    pub phase: f32,
}

/// 实心矩形，物理像素 `[x, y, w, h]`（`Frame::pane` 给 pane 填底色用）
pub(crate) fn solid_px(rect: [f32; 4], color: [u8; 4]) -> UiInstance {
    UiInstance {
        rect,
        clip: NO_CLIP,
        color,
        kind: RECT,
        ..Default::default()
    }
}

/// 逻辑像素矩形 → 物理像素，四条边各自四舍五入，相邻矩形之间不会有缝
fn snap(r: Rect, s: f32) -> [f32; 4] {
    let (x0, y0) = ((r.x * s).round(), (r.y * s).round());
    let (x1, y1) = (((r.x + r.w) * s).round(), ((r.y + r.h) * s).round());
    [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

/// 把命令转成实例。`used` 收集用到的字形，调用方复用缓存时要 touch 它们，避免所在的图集页被淘汰。
/// `images` 收集图的实例在 `out` 里的下标和它的纹理，按顺序（见 [`UiImages`]）。
/// 有字形这一帧放不进图集时返回 false。
pub(crate) fn build<B: FontBackend>(
    cmds: &[Cmd],
    ctx: &mut BuildCtx<'_, B>,
    out: &mut Vec<UiInstance>,
    used: &mut Vec<AtlasGlyph>,
    images: &mut UiImages,
) -> bool {
    let mut complete = true;
    let s = ctx.scale;
    let mut clips = vec![NO_CLIP];
    let stroke = (1.5 * s).max(1.0);
    for cmd in cmds {
        let clip = *clips.last().unwrap();
        match cmd {
            Cmd::Rect { rect, style } => {
                let (bw, bc) = style
                    .border
                    .map(|b| ((b.width * s).round().max(1.0), b.color))
                    .unwrap_or((0.0, Rgba::default()));
                out.push(UiInstance {
                    rect: snap(*rect, s),
                    clip,
                    color: rgba(style.fill.unwrap_or_default()),
                    color2: rgba(bc),
                    params: [style.radius * s, bw, 0.0, 0.0],
                    kind: RECT,
                    ..Default::default()
                });
            }
            Cmd::Hairline { rect, color } => {
                let r = snap(*rect, s);
                let r = if rect.w >= rect.h {
                    [r[0], r[1], r[2], 1.0]
                } else {
                    [r[0], r[1], 1.0, r[3]]
                };
                out.push(UiInstance {
                    rect: r,
                    clip,
                    color: rgba(*color),
                    kind: RECT,
                    ..Default::default()
                });
            }
            Cmd::Icon { rect, icon, color } => {
                let kind = match icon {
                    Icon::Close => CLOSE,
                    Icon::Plus => PLUS,
                    Icon::Chevron => CHEVRON,
                    Icon::Dot => DOT,
                    Icon::Warning => WARNING,
                    Icon::Check => CHECK,
                    Icon::Spinner => SPINNER,
                    Icon::Expand => EXPAND,
                    Icon::Collapse => COLLAPSE,
                    Icon::Hand => HAND,
                    Icon::ChevronRight => CHEVRON_RIGHT,
                    Icon::Folder => FOLDER,
                    Icon::Speaker => SPEAKER,
                    Icon::Restart => RESTART,
                    Icon::Phone => PHONE,
                    Icon::Gear => GEAR,
                    Icon::Palette => PALETTE,
                    Icon::Mouse => MOUSE,
                    Icon::Keyboard => KEYBOARD,
                    Icon::Import => IMPORT,
                    Icon::Search => SEARCH,
                    Icon::ChevronUp => CHEVRON_UP,
                };
                out.push(UiInstance {
                    rect: snap(*rect, s),
                    clip,
                    color: rgba(*color),
                    params: [0.0, stroke, ctx.phase, 0.0],
                    kind,
                    ..Default::default()
                });
            }
            Cmd::Image {
                rect,
                image,
                radius,
                alpha,
            } => {
                let alpha = alpha.clamp(0.0, 1.0);
                if alpha == 0.0 {
                    continue;
                }
                images.push((out.len() as u32, image.bind.clone()));
                out.push(UiInstance {
                    rect: snap(*rect, s),
                    clip,
                    params: [radius * s, 0.0, alpha, 0.0],
                    kind: IMAGE,
                    ..Default::default()
                });
            }
            Cmd::Shadow {
                rect,
                radius,
                shadow,
            } => {
                // 四周各放出 blur 那么宽给淡出，shader 按 rect 减掉这一圈算形状
                let blur = (shadow.radius * s).max(1.0);
                let r = snap(
                    Rect::new(rect.x, rect.y + shadow.offset_y, rect.w, rect.h),
                    s,
                );
                out.push(UiInstance {
                    rect: [
                        r[0] - blur,
                        r[1] - blur,
                        r[2] + 2.0 * blur,
                        r[3] + 2.0 * blur,
                    ],
                    clip,
                    color: rgba(shadow.color),
                    params: [radius * s, blur, 0.0, 0.0],
                    kind: SHADOW,
                    ..Default::default()
                });
            }
            Cmd::PushClip(r) => {
                let r = snap(*r, s);
                clips.push(intersect(clip, [r[0], r[1], r[0] + r[2], r[1] + r[3]]));
            }
            Cmd::PopClip => {
                if clips.len() > 1 {
                    clips.pop();
                }
            }
            Cmd::Text {
                origin,
                text,
                style,
                layout,
            } => {
                let size = style.size_pt * s;
                let max = layout.max_width.map(|w| w * s);
                let line = ctx.text.layout(
                    text,
                    style.font,
                    style.weight,
                    size,
                    style.size_pt,
                    max,
                    layout.overflow == Overflow::Ellipsis,
                    true,
                );
                let (ox, oy) = (origin[0] * s, (origin[1] * s).round());
                let clip = match (layout.overflow, max) {
                    (Overflow::Clip, Some(max)) => {
                        intersect(clip, [ox.floor(), -1e9, (ox + max).ceil(), 1e9])
                    }
                    _ => clip,
                };
                for g in &line.glyphs {
                    let pen = ox + g.x;
                    let mut ix = pen.floor();
                    let mut sub = ((pen - ix) * 4.0).round() as u8;
                    if sub == 4 {
                        ix += 1.0;
                        sub = 0;
                    }
                    let key = UiGlyphKey {
                        face: g.face,
                        glyph: g.glyph,
                        sub,
                    };
                    let text = ctx.text.clone();
                    let a = match ctx.glyphs.ui_glyph(key, || {
                        text.rasterize(key.face, key.glyph, sub as f32 / 4.0)
                    }) {
                        Ok(Some(a)) => a,
                        Ok(None) => continue,
                        Err(_) => {
                            complete = false;
                            continue;
                        }
                    };
                    used.push(a);
                    let color = if a.kind == crate::font::GlyphKind::Color {
                        Rgba::new(255, 255, 255, style.color.a)
                    } else {
                        style.color
                    };
                    out.push(UiInstance {
                        rect: [
                            ix + a.offset[0] as f32,
                            oy - g.y.round() + a.offset[1] as f32,
                            a.width as f32,
                            a.height as f32,
                        ],
                        clip,
                        color: rgba(color),
                        uv: [a.placement.x, a.placement.y],
                        page: a.placement.page,
                        kind: if a.kind == crate::font::GlyphKind::Color {
                            COLOR
                        } else {
                            MASK
                        },
                        ..Default::default()
                    });
                }
            }
        }
    }
    complete
}

/// 一组实例里的图：(图的实例在这组里的下标, 它的纹理)，下标从小到大。画的时候按图切成几段，
/// 每段在图之前绑上它的纹理，别的实例不读纹理
pub(crate) type UiImages = Vec<(u32, wgpu::BindGroup)>;

/// 一组实例的 GPU 缓冲，容量不够时重建
#[derive(Default)]
pub(crate) struct UiBuffer {
    buffer: Option<wgpu::Buffer>,
    capacity: usize,
    pub len: usize,
}

impl UiBuffer {
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, data: &[UiInstance]) {
        self.len = data.len();
        if data.is_empty() {
            return;
        }
        if self.buffer.is_none() || self.capacity < data.len() {
            self.capacity = data.len().next_power_of_two();
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui instances"),
                size: (self.capacity * std::mem::size_of::<UiInstance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        queue.write_buffer(self.buffer.as_ref().unwrap(), 0, bytemuck::cast_slice(data));
    }

    pub fn draw(&self) -> Option<(wgpu::Buffer, u32)> {
        (self.len > 0).then(|| (self.buffer.clone().unwrap(), self.len as u32))
    }
}

/// 一个 UiList 的缓存
#[derive(Default)]
pub(crate) struct UiCache {
    pub key: Option<(u64, u64, u64, u64)>,
    /// 最近一次被画到的帧序号，太久没画就回收
    pub last_frame: u64,
    pub base: UiBuffer,
    pub base_glyphs: Vec<AtlasGlyph>,
    pub base_images: UiImages,
    pub animated: UiBuffer,
    pub scratch: Vec<UiInstance>,
}
