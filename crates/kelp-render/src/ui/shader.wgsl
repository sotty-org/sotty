// UI 图层：圆角矩形、描边、图标用 SDF 画（边缘抗锯齿），文字从网格共用的图集取字形。
// 坐标都是物理像素；clip 在 fragment 里按像素裁剪。

struct Globals {
    screen_size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var mask_atlas: texture_2d_array<f32>;
@group(0) @binding(2) var color_atlas: texture_2d_array<f32>;

struct InstanceIn {
    @location(0) rect: vec4<f32>,       // x, y, w, h
    @location(1) clip: vec4<f32>,       // x0, y0, x1, y1
    @location(2) color: vec4<f32>,      // 填充色 / 文字色 / 图标色，直通 alpha
    @location(3) color2: vec4<f32>,     // 描边色
    @location(4) params: vec4<f32>,     // 圆角半径、描边宽度、spinner 相位
    @location(5) uv: vec2<u32>,
    @location(6) kind_page: vec2<u32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) size: vec2<f32>,
    @location(2) @interpolate(flat) clip: vec4<f32>,
    @location(3) color: vec4<f32>,
    @location(4) color2: vec4<f32>,
    @location(5) @interpolate(flat) params: vec4<f32>,
    @location(6) @interpolate(flat) uv: vec2<u32>,
    @location(7) @interpolate(flat) kind_page: vec2<u32>,
};

const RECT: u32 = 0u;
const MASK: u32 = 1u;
const COLOR: u32 = 2u;
const DOT: u32 = 3u;
const SPINNER: u32 = 4u;
const WARNING: u32 = 5u;
const UNLOCKED: u32 = 6u;
const CLOSE: u32 = 7u;
const PLUS: u32 = 8u;
const CHEVRON: u32 = 9u;
const CHECK: u32 = 10u;
const TAU: f32 = 6.2831853;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: InstanceIn) -> VsOut {
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let px = inst.rect.xy + corner * inst.rect.zw;
    let ndc = vec2<f32>(px.x / globals.screen_size.x * 2.0 - 1.0, 1.0 - px.y / globals.screen_size.y * 2.0);
    var out: VsOut;
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.local = corner * inst.rect.zw;
    out.size = inst.rect.zw;
    out.clip = inst.clip;
    out.color = inst.color;
    out.color2 = inst.color2;
    out.params = inst.params;
    out.uv = inst.uv;
    out.kind_page = inst.kind_page;
    return out;
}

fn cov(d: f32) -> f32 {
    return clamp(0.5 - d, 0.0, 1.0);
}

fn premul(c: vec4<f32>, a: f32) -> vec4<f32> {
    let alpha = c.a * a;
    return vec4<f32>(c.rgb * alpha, alpha);
}

fn sd_round_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - b + vec2<f32>(r);
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
    return length(pa - ba * h);
}

// 凸三角形（顶点按屏幕坐标顺时针排列）：三条边外法线方向的有向距离取最大值。
// 边附近和内部是精确距离，顶点外侧略小于真实距离，对 1–2 像素的抗锯齿没有影响。
fn sd_triangle(p: vec2<f32>, p0: vec2<f32>, p1: vec2<f32>, p2: vec2<f32>) -> f32 {
    let n0 = normalize(vec2<f32>(p1.y - p0.y, p0.x - p1.x));
    let n1 = normalize(vec2<f32>(p2.y - p1.y, p1.x - p2.x));
    let n2 = normalize(vec2<f32>(p0.y - p2.y, p2.x - p0.x));
    return max(max(dot(p - p0, n0), dot(p - p1, n1)), dot(p - p2, n2));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let p = in.pos.xy;
    if (p.x < in.clip.x || p.y < in.clip.y || p.x >= in.clip.z || p.y >= in.clip.w) {
        discard;
    }
    let kind = in.kind_page.x;
    if (kind == MASK) {
        let texel = vec2<i32>(in.uv) + vec2<i32>(floor(in.local));
        return premul(in.color, textureLoad(mask_atlas, texel, i32(in.kind_page.y), 0).r);
    }
    if (kind == COLOR) {
        let texel = vec2<i32>(in.uv) + vec2<i32>(floor(in.local));
        return textureLoad(color_atlas, texel, i32(in.kind_page.y), 0) * in.color.a;
    }
    let half = in.size * 0.5;
    let q = in.local - half;
    let m = min(half.x, half.y);
    let sw = in.params.y;
    if (kind == RECT) {
        let d = sd_round_box(q, half, min(in.params.x, m));
        let outer = cov(d);
        let inner = cov(d + sw);
        return premul(in.color, inner) + premul(in.color2, outer - inner);
    }
    if (kind == DOT) {
        return premul(in.color, cov(length(q) - m));
    }
    if (kind == SPINNER) {
        let r = m - sw * 0.5;
        let start = in.params.z * TAU;
        let a = atan2(q.y, q.x);
        let t = fract((a - start) / TAU);
        var d: f32;
        if (t <= 0.75) {
            d = abs(length(q) - r) - sw * 0.5;
        } else {
            let e1 = r * vec2<f32>(cos(start), sin(start));
            let e2 = r * vec2<f32>(cos(start + 0.75 * TAU), sin(start + 0.75 * TAU));
            d = min(length(q - e1), length(q - e2)) - sw * 0.5;
        }
        return premul(in.color, cov(d));
    }
    if (kind == WARNING) {
        // 实心三角（尖朝上，y 向下），叹号挖空
        let tri = cov(sd_triangle(q, vec2<f32>(0.0, -m), vec2<f32>(m, m * 0.85), vec2<f32>(-m, m * 0.85)));
        let bar = cov(sd_segment(q, vec2<f32>(0.0, -m * 0.35), vec2<f32>(0.0, m * 0.2)) - sw * 0.6);
        let dot = cov(length(q - vec2<f32>(0.0, m * 0.52)) - sw * 0.7);
        return premul(in.color, tri * (1.0 - max(bar, dot)));
    }
    if (kind == UNLOCKED) {
        // 打开的挂锁：实心锁体 + 锁扣（左腿插进锁体，弧，右腿短、和锁体之间留缝）。
        // 竖线中心对齐像素中心、锁体边缘对齐像素边界（rect 已取整，q 的整数就是像素边界），1x 和 2x 都清晰
        let top = round(m * 0.15);
        let body = cov(sd_round_box(q - vec2<f32>(0.0, (top + m) * 0.5), vec2<f32>(round(m * 0.85), (m - top) * 0.5), m * 0.2));
        let lx = floor(m * 0.42) + 0.5;
        let cy = -m + sw * 0.5 + lx;
        let gap = round(m * 0.33);
        let ry = max(top - gap - sw * 0.5, cy);
        var arc: f32;
        if (q.y <= cy) {
            arc = abs(length(q - vec2<f32>(0.0, cy)) - lx);
        } else {
            arc = 1e6;
        }
        let left = sd_segment(q, vec2<f32>(-lx, cy), vec2<f32>(-lx, top + 1.0));
        let right = sd_segment(q, vec2<f32>(lx, cy), vec2<f32>(lx, ry));
        let shackle = cov(min(arc, min(left, right)) - sw * 0.5);
        return premul(in.color, max(body, shackle));
    }
    let k = m * 0.7;
    var d: f32 = 1e6;
    if (kind == CLOSE) {
        d = min(sd_segment(q, vec2<f32>(-k, -k), vec2<f32>(k, k)), sd_segment(q, vec2<f32>(-k, k), vec2<f32>(k, -k)));
    } else if (kind == PLUS) {
        d = min(sd_segment(q, vec2<f32>(-k, 0.0), vec2<f32>(k, 0.0)), sd_segment(q, vec2<f32>(0.0, -k), vec2<f32>(0.0, k)));
    } else if (kind == CHEVRON) {
        let a = vec2<f32>(-k, -k * 0.4);
        let b = vec2<f32>(0.0, k * 0.4);
        let c = vec2<f32>(k, -k * 0.4);
        d = min(sd_segment(q, a, b), sd_segment(q, b, c));
    } else if (kind == CHECK) {
        // 短边从左边往下到偏左的底点，长边从底点往右上
        let a = vec2<f32>(-k, 0.0);
        let b = vec2<f32>(-k * 0.3, k * 0.7);
        let c = vec2<f32>(k, -k * 0.65);
        d = min(sd_segment(q, a, b), sd_segment(q, b, c));
    }
    return premul(in.color, cov(d - sw * 0.5));
}
