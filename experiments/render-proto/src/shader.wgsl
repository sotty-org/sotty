// 单一 pipeline，一次 instanced draw：
//   实例缓冲前半段是每格背景 quad（kind=0），后半段是字形 quad（kind=1 单色 mask / kind=2 彩色 emoji）。
//   按实例顺序光栅化，所以背景一定先于前景绘制，等价于"背景 pass + 前景 pass"，但只有一次 draw call。

struct Globals {
    screen_size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var mask_atlas: texture_2d<f32>;
@group(0) @binding(2) var color_atlas: texture_2d<f32>;
@group(0) @binding(3) var atlas_sampler: sampler;

struct InstanceIn {
    @location(0) pos: vec2<f32>,      // 物理像素，左上角
    @location(1) size: vec2<f32>,     // 物理像素；0 表示空槽
    @location(2) uv: vec4<u32>,       // 图集内像素矩形 x,y,w,h
    @location(3) color: vec4<f32>,    // sRGB unorm
    @location(4) kind: u32,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) kind: u32,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: InstanceIn) -> VsOut {
    // triangle strip: (0,0) (1,0) (0,1) (1,1)
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let px = inst.pos + corner * inst.size;
    let ndc = vec2<f32>(px.x / globals.screen_size.x * 2.0 - 1.0, 1.0 - px.y / globals.screen_size.y * 2.0);
    var out: VsOut;
    out.clip = vec4<f32>(ndc, 0.0, 1.0);
    let uv_px = vec2<f32>(inst.uv.xy) + corner * vec2<f32>(inst.uv.zw);
    var dims = vec2<f32>(textureDimensions(mask_atlas));
    if (inst.kind == 2u) {
        dims = vec2<f32>(textureDimensions(color_atlas));
    }
    out.uv = uv_px / dims;
    out.color = inst.color;
    out.kind = inst.kind;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // 输出预乘 alpha
    if (in.kind == 0u) {
        return vec4<f32>(in.color.rgb, 1.0);
    }
    if (in.kind == 1u) {
        let m = textureSampleLevel(mask_atlas, atlas_sampler, in.uv, 0.0).r;
        let a = m * in.color.a;
        return vec4<f32>(in.color.rgb * a, a);
    }
    // 彩色字形：图集里存的是 swash 输出的 RGBA（非预乘），这里预乘
    let c = textureSampleLevel(color_atlas, atlas_sampler, in.uv, 0.0);
    return vec4<f32>(c.rgb * c.a, c.a);
}
