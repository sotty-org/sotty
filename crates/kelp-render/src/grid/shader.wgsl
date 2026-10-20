// 网格：一个 pipeline、一次实例化 draw。实例按"背景 → 下划线 → 字形 → 删除线 → 光标"分段排列，
// 按实例顺序光栅化，所以等价于多个 pass，但只有一次 draw call。
// 字形按目标尺寸光栅化，quad 和图集像素一一对应，所以用 textureLoad 取整数坐标，不需要采样器。

struct Globals {
    screen_size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var mask_atlas: texture_2d_array<f32>;
@group(0) @binding(2) var color_atlas: texture_2d_array<f32>;
// 每个 pane 自己的行槽表：槽号 → 屏幕 y（§5.2）
@group(1) @binding(0) var<storage, read> row_y: array<f32>;

const ABS_SLOT: u32 = 65535u;

struct InstanceIn {
    @location(0) pos: vec2<i32>,        // 物理像素，左上角；行内实例的 y 相对行顶
    @location(1) size: vec2<u32>,       // 物理像素；0 表示空槽
    @location(2) uv: vec2<u32>,         // 图集内左上角
    @location(3) color: vec4<f32>,      // sRGB unorm，直通 alpha
    @location(4) packed: vec2<u32>,     // x: kind（低 8 位：0 纯色 / 1 mask / 2 彩色，已预乘）| 图集层（高 8 位）；y: 行槽
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) kind_page: vec2<u32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: InstanceIn) -> VsOut {
    // triangle strip: (0,0) (1,0) (0,1) (1,1)
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    var origin = vec2<f32>(inst.pos);
    let size = vec2<f32>(inst.size);
    if (inst.packed.y != ABS_SLOT) {
        origin.y = origin.y + row_y[inst.packed.y];
    }
    let px = origin + corner * size;
    let ndc = vec2<f32>(px.x / globals.screen_size.x * 2.0 - 1.0, 1.0 - px.y / globals.screen_size.y * 2.0);
    var out: VsOut;
    out.clip = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = vec2<f32>(inst.uv) + corner * size;
    out.color = inst.color;
    out.kind_page = vec2<u32>(inst.packed.x & 0xffu, inst.packed.x >> 8u);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // 输出预乘 alpha
    let kind = in.kind_page.x;
    if (kind == 0u) {
        return vec4<f32>(in.color.rgb * in.color.a, in.color.a);
    }
    let texel = vec2<i32>(floor(in.uv));
    let page = i32(in.kind_page.y);
    if (kind == 1u) {
        let a = textureLoad(mask_atlas, texel, page, 0).r * in.color.a;
        return vec4<f32>(in.color.rgb * a, a);
    }
    return textureLoad(color_atlas, texel, page, 0);
}
