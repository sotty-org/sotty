// 内嵌图片：每张图一次实例化 draw（每张图一个纹理）。纹理已是预乘 alpha，
// 三线性 + 各向异性采样（最多 16 倍）：缩小时按导数自动选 mip 级，两个方向缩放差很多时按小的那个方向选，
// 不至于为了横向缩小把纵向也糊掉（复查）。

struct Globals {
    screen_size: vec2<f32>,
    _pad: vec2<f32>,
};

// group 0 和网格共用（只用到 globals）
@group(0) @binding(0) var<uniform> globals: Globals;
@group(1) @binding(0) var image: texture_2d<f32>;
@group(1) @binding(1) var image_sampler: sampler;

struct InstanceIn {
    @location(0) dst: vec4<f32>,   // 物理像素：x, y, w, h
    @location(1) uv: vec4<f32>,    // 取样区域：u0, v0, u1, v1
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) bounds: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: InstanceIn) -> VsOut {
    // triangle strip: (0,0) (1,0) (0,1) (1,1)
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let px = inst.dst.xy + corner * inst.dst.zw;
    let ndc = vec2<f32>(px.x / globals.screen_size.x * 2.0 - 1.0, 1.0 - px.y / globals.screen_size.y * 2.0);
    var out: VsOut;
    out.clip = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = mix(inst.uv.xy, inst.uv.zw, corner);
    out.bounds = inst.uv;
    return out;
}

// 和采样器的 anisotropy_clamp 一致
const MAX_ANISOTROPY: f32 = 16.0;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // 只取 src 的一块时，线性过滤不能混进这块之外的像素：坐标夹在内缩半个像素的范围里。
    // 半个像素按实际采样的那一级 mip 算（各向异性时 mip 级由缩放小的方向决定，按上取整偏保守）
    let dims = vec2<f32>(textureDimensions(image));
    let dx = length(dpdx(in.uv) * dims);
    let dy = length(dpdy(in.uv) * dims);
    let footprint = max(min(dx, dy), max(dx, dy) / MAX_ANISOTROPY);
    // 1:1 时导数会比 1 略大一点，减个小量，否则上取整成第 1 级、边上一圈被多夹半个像素
    let lod = clamp(ceil(log2(max(footprint, 1.0)) - 0.0625), 0.0, f32(textureNumLevels(image)) - 1.0);
    let half = 0.5 * exp2(lod) / dims;
    let lo = min(in.bounds.xy + half, in.bounds.zw - half);
    let hi = max(in.bounds.zw - half, lo);
    return textureSample(image, image_sampler, clamp(in.uv, lo, hi));
}
