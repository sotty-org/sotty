// UI 图层：圆角矩形、描边、图标用 SDF 画（边缘抗锯齿），文字从网格共用的图集取字形。
// 坐标都是物理像素；clip 在 fragment 里按像素裁剪。

struct Globals {
    screen_size: vec2<f32>,
    // 画布左上角在窗口里的位置：命令按窗口坐标记，chrome 层要减掉它（网格层是 0）
    origin: vec2<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(0) @binding(1) var mask_atlas: texture_2d_array<f32>;
@group(0) @binding(2) var color_atlas: texture_2d_array<f32>;
// UiImage 的纹理（预乘 alpha）；没有图的 draw 绑的是一张 1×1 的空图
@group(1) @binding(0) var ui_image: texture_2d<f32>;
@group(1) @binding(1) var ui_sampler: sampler;

struct InstanceIn {
    @location(0) rect: vec4<f32>,       // x, y, w, h
    @location(1) clip: vec4<f32>,       // x0, y0, x1, y1
    @location(2) color: vec4<f32>,      // 填充色 / 文字色 / 图标色，直通 alpha
    @location(3) color2: vec4<f32>,     // 描边色
    @location(4) params: vec4<f32>,     // 圆角半径、描边宽度（阴影是淡出宽度）、spinner 相位（图是 alpha）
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
const CLOSE: u32 = 7u;
const PLUS: u32 = 8u;
const CHEVRON: u32 = 9u;
const CHECK: u32 = 10u;
const EXPAND: u32 = 11u;
const COLLAPSE: u32 = 12u;
const HAND: u32 = 13u;
const CHEVRON_RIGHT: u32 = 14u;
const IMAGE: u32 = 15u;
const SHADOW: u32 = 16u;
const FOLDER: u32 = 17u;
const SPEAKER: u32 = 18u;
const RESTART: u32 = 19u;
const PHONE: u32 = 20u;
const GEAR: u32 = 21u;
const PALETTE: u32 = 22u;
const MOUSE: u32 = 23u;
const KEYBOARD: u32 = 24u;
const IMPORT_ICON: u32 = 25u;
const SEARCH: u32 = 26u;
const CHEVRON_UP: u32 = 27u;
const TAU: f32 = 6.2831853;
// spinner 上亮弧的长度（弧度，约 100°）和底下那圈环的不透明度。
const SPINNER_ARC: f32 = 1.75;
const SPINNER_TRACK: f32 = 0.3;
// 文件夹里面那层填色的不透明度
const FOLDER_FILL: f32 = 0.16;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, inst: InstanceIn) -> VsOut {
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u));
    let px = inst.rect.xy - globals.origin + corner * inst.rect.zw;
    let ndc = vec2<f32>(px.x / globals.screen_size.x * 2.0 - 1.0, 1.0 - px.y / globals.screen_size.y * 2.0);
    var out: VsOut;
    out.pos = vec4<f32>(ndc, 0.0, 1.0);
    out.local = corner * inst.rect.zw;
    out.size = inst.rect.zw;
    out.clip = inst.clip - vec4<f32>(globals.origin, globals.origin);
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

// 从 tail 到 tip 的斜箭杆，加上 tip 处两条长 h 的箭头边：一条横、一条竖，都朝 tail 那边伸
// （箭杆是 45° 时就是斜 45° 的箭头）
fn sd_diag_arrow(p: vec2<f32>, tail: vec2<f32>, tip: vec2<f32>, h: f32) -> f32 {
    let back = sign(tail - tip) * h;
    let shaft = sd_segment(p, tail, tip);
    let arms = min(sd_segment(p, tip, tip + vec2<f32>(back.x, 0.0)), sd_segment(p, tip, tip + vec2<f32>(0.0, back.y)));
    return min(shaft, arms);
}

// 凸三角形（顶点按屏幕坐标顺时针排列）：三条边外法线方向的有向距离取最大值。
// 边附近和内部是精确距离，顶点外侧略小于真实距离，对 1–2 像素的抗锯齿没有影响。
fn sd_triangle(p: vec2<f32>, p0: vec2<f32>, p1: vec2<f32>, p2: vec2<f32>) -> f32 {
    let n0 = normalize(vec2<f32>(p1.y - p0.y, p0.x - p1.x));
    let n1 = normalize(vec2<f32>(p2.y - p1.y, p1.x - p2.x));
    let n2 = normalize(vec2<f32>(p0.y - p2.y, p2.x - p0.x));
    return max(max(dot(p - p0, n0), dot(p - p1, n1)), dot(p - p2, n2));
}

fn cross2(a: vec2<f32>, b: vec2<f32>) -> f32 {
    return a.x * b.y - a.y * b.x;
}

// 圆弧：圆心 c、半径 r，从单位方向 d0 按角度增大的方向（y 向下时是顺时针）转到 d1，最多半圈
fn sd_arc(p: vec2<f32>, c: vec2<f32>, r: f32, d0: vec2<f32>, d1: vec2<f32>) -> f32 {
    let v = p - c;
    if (cross2(d0, v) >= 0.0 && cross2(v, d1) >= 0.0) {
        return abs(length(v) - r);
    }
    return min(length(v - d0 * r), length(v - d1 * r));
}

// 三次贝塞尔曲线，切成 8 段折线：图标只有十几个像素，看不出折角
fn sd_cubic(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, c: vec2<f32>, e: vec2<f32>) -> f32 {
    var d = 1e6;
    var prev = a;
    for (var i = 1; i <= 8; i++) {
        let t = f32(i) / 8.0;
        let s = 1.0 - t;
        let next = s * s * s * a + 3.0 * s * s * t * b + 3.0 * s * t * t * c + t * t * t * e;
        d = min(d, sd_segment(p, prev, next));
        prev = next;
    }
    return d;
}

// 一根手指的轮廓：左边从 y0 竖直往上到 top，半圆指尖，右边从 top 往下到 y1。下端开口，连着手掌
fn sd_finger(p: vec2<f32>, x0: f32, x1: f32, top: f32, y0: f32, y1: f32) -> f32 {
    let r = (x1 - x0) * 0.5;
    let tip = sd_arc(p, vec2<f32>(x0 + r, top), r, vec2<f32>(-1.0, 0.0), vec2<f32>(1.0, 0.0));
    return min(tip, min(sd_segment(p, vec2<f32>(x0, y0), vec2<f32>(x0, top)), sd_segment(p, vec2<f32>(x1, top), vec2<f32>(x1, y1))));
}

// 举起的手（手心朝前，拇指在左），坐标是 12×12 的格子、y 向下：四根手指，小指的右边沿着
// 掌缘弯到手腕，拇指斜着伸出去，指尖是一段圆弧，再折回食指根部
fn sd_hand(u: vec2<f32>) -> f32 {
    var d = sd_finger(u, 3.6, 5.1, 2.9, 6.4, 5.6);
    d = min(d, sd_finger(u, 5.1, 6.6, 1.9, 5.4, 5.4));
    d = min(d, sd_finger(u, 6.6, 8.1, 2.5, 5.4, 5.9));
    d = min(d, sd_finger(u, 8.1, 9.6, 3.9, 5.9, 7.1));
    d = min(d, sd_cubic(u, vec2<f32>(9.6, 7.1), vec2<f32>(9.6, 9.3), vec2<f32>(8.2, 11.0), vec2<f32>(6.2, 11.0)));
    d = min(d, sd_cubic(u, vec2<f32>(6.2, 11.0), vec2<f32>(4.9, 11.0), vec2<f32>(4.2, 10.5), vec2<f32>(3.4, 9.5)));
    d = min(d, sd_segment(u, vec2<f32>(3.4, 9.5), vec2<f32>(1.9, 7.6)));
    let c = vec2<f32>(2.611, 7.233);
    d = min(d, sd_arc(u, c, 0.8, normalize(vec2<f32>(1.9, 7.6) - c), normalize(vec2<f32>(3.1, 6.6) - c)));
    return min(d, sd_segment(u, vec2<f32>(3.1, 6.6), vec2<f32>(3.6, 7.2)));
}

// 文件夹的轮廓，坐标是 12×12 的格子、y 向下：前面是一块圆角的盖板，上沿一道横线贯穿；后面一层
// 从盖板上沿往上，左上角的标签比右边高一截，斜着接下去
fn sd_folder(u: vec2<f32>) -> f32 {
    let front = abs(sd_round_box(u - vec2<f32>(6.0, 7.8), vec2<f32>(5.0, 3.0), 1.3));
    let p0 = vec2<f32>(1.0, 4.8);
    let p1 = vec2<f32>(1.0, 1.7);
    let p2 = vec2<f32>(1.5, 1.2);
    let p3 = vec2<f32>(5.6, 1.2);
    let p4 = vec2<f32>(7.0, 2.7);
    let p5 = vec2<f32>(10.5, 2.7);
    let p6 = vec2<f32>(11.0, 3.2);
    let p7 = vec2<f32>(11.0, 4.8);
    var d = min(front, min(sd_segment(u, p0, p1), sd_segment(u, p1, p2)));
    d = min(d, min(sd_segment(u, p2, p3), sd_segment(u, p3, p4)));
    d = min(d, min(sd_segment(u, p4, p5), sd_segment(u, p5, p6)));
    return min(d, sd_segment(u, p6, p7));
}

// 文件夹轮廓里面（[`sd_folder`] 的格子）：盖板，加上后面一层在盖板上沿以上、标签和斜边以下的部分
fn folder_inside(u: vec2<f32>) -> f32 {
    let front = sd_round_box(u - vec2<f32>(6.0, 7.8), vec2<f32>(5.0, 3.0), 1.3) < 0.0;
    let top = mix(1.2, 2.7, clamp((u.x - 5.6) / 1.4, 0.0, 1.0));
    let back = u.x > 1.0 && u.x < 11.0 && u.y > top && u.y < 4.8;
    return select(0.0, 1.0, front || back);
}

// 喇叭的实心部分，坐标是 12×12 的格子、y 向下：左边一个方块，右边接一个往右张开的梯形。
// 外面是到轮廓的距离，里面取负
fn sd_speaker_body(u: vec2<f32>) -> f32 {
    let p0 = vec2<f32>(1.2, 4.7);
    let p1 = vec2<f32>(3.0, 4.7);
    let p2 = vec2<f32>(5.4, 2.4);
    let p3 = vec2<f32>(5.4, 9.6);
    let p4 = vec2<f32>(3.0, 7.3);
    let p5 = vec2<f32>(1.2, 7.3);
    var d = min(sd_segment(u, p0, p1), sd_segment(u, p1, p2));
    d = min(d, min(sd_segment(u, p2, p3), sd_segment(u, p3, p4)));
    d = min(d, min(sd_segment(u, p4, p5), sd_segment(u, p5, p0)));
    let in_box = u.x >= p0.x && u.x <= p1.x && u.y >= p0.y && u.y <= p5.y;
    let in_cone = sd_triangle(u, p1, p2, p3) <= 0.0 || sd_triangle(u, p1, p3, p4) <= 0.0;
    return select(d, -d, in_box || in_cone);
}

// 手机，坐标是 12×12 的格子、y 向下：竖着的圆角矩形的轮廓
fn sd_phone(u: vec2<f32>) -> f32 {
    return abs(sd_round_box(u - vec2<f32>(6.0, 6.0), vec2<f32>(2.6, 4.7), 1.4));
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
    if (kind == IMAGE) {
        // 只有一级，不用导数：这里不是 uniform 控制流，textureSample 不能用
        let texel = textureSampleLevel(ui_image, ui_sampler, in.local / in.size, 0.0);
        return texel * (cov(sd_round_box(q, half, min(in.params.x, m))) * in.params.z);
    }
    if (kind == SHADOW) {
        // 实例四周各多出 sw（淡出宽度）：形状的边上是一半，往外 sw 淡到 0，往里 sw 到满
        let shape = max(half - vec2<f32>(sw), vec2<f32>(0.0));
        let d = sd_round_box(q, shape, min(in.params.x, min(shape.x, shape.y)));
        return premul(in.color, 1.0 - smoothstep(-sw, sw, d));
    }
    if (kind == DOT) {
        return premul(in.color, cov(length(q) - m));
    }
    if (kind == SPINNER) {
        // 贴着格子的一圈环，上面一段亮弧，两端圆头。角度从 12 点方向起顺时针（y 向下），弧头在
        // 相位对应的角度，弧往回（逆时针）伸 SPINNER_ARC。
        // 线比别的图标细一点（0.8 倍）：只有一圈线，粗了显得重
        let sw = sw * 0.8;
        let r = m - sw * 0.5;
        let ring = abs(length(q) - r) - sw * 0.5;
        let head = in.params.z * TAU;
        let back = fract((head - atan2(q.x, -q.y)) / TAU) * TAU;
        var arc = ring;
        if (back > SPINNER_ARC) {
            let tail = head - SPINNER_ARC;
            let ends = vec2<f32>(
                length(q - vec2<f32>(sin(head), -cos(head)) * r),
                length(q - vec2<f32>(sin(tail), -cos(tail)) * r),
            );
            arc = min(ends.x, ends.y) - sw * 0.5;
        }
        return premul(in.color, max(cov(arc), cov(ring) * SPINNER_TRACK));
    }
    if (kind == WARNING) {
        // 实心三角（尖朝上，y 向下），叹号挖空
        let tri = cov(sd_triangle(q, vec2<f32>(0.0, -m), vec2<f32>(m, m * 0.85), vec2<f32>(-m, m * 0.85)));
        let bar = cov(sd_segment(q, vec2<f32>(0.0, -m * 0.35), vec2<f32>(0.0, m * 0.2)) - sw * 0.6);
        let dot = cov(length(q - vec2<f32>(0.0, m * 0.52)) - sw * 0.7);
        return premul(in.color, tri * (1.0 - max(bar, dot)));
    }
    if (kind == HAND) {
        // 手画在格子里偏左下、比格子窄，横向拉宽 1.33 倍、纵向 1.09 倍铺满格子，手指才够粗；
        // 距离按两个方向的平均缩放换算。线比别的图标细一点（0.84 倍），指缝才留得出来
        let g = m / 6.0;
        let s = vec2<f32>(1.33, 1.09);
        let u = (q / g) / s + vec2<f32>(5.75, 6.45);
        return premul(in.color, cov(sd_hand(u) * g * 1.21 - sw * 0.42));
    }
    if (kind == FOLDER) {
        // 轮廓里面铺一层很淡的同色（FOLDER_FILL），看起来是个有面的文件夹，不只是线框
        let g = m / 6.0;
        let u = q / g + vec2<f32>(6.0);
        let edge = cov(sd_folder(u) * g - sw * 0.4);
        return premul(in.color, max(edge, folder_inside(u) * FOLDER_FILL));
    }
    if (kind == RESTART) {
        // 顺时针的圆箭头（y 向下）：从正右方经下方、左方绕到正上方，缺口在右上；箭头在顶端，
        // 朝右。圆弧超过半圈，拆成两段
        let g = m / 6.0;
        let u = q / g + vec2<f32>(6.0);
        let c = vec2<f32>(6.0, 6.0);
        let r = 4.3;
        let a1 = radians(135.0);
        let mid = vec2<f32>(cos(a1), sin(a1));
        var d = min(sd_arc(u, c, r, vec2<f32>(1.0, 0.0), mid), sd_arc(u, c, r, mid, vec2<f32>(0.0, -1.0)));
        let tip = vec2<f32>(7.3, 1.7);
        d = min(d, min(sd_segment(u, tip, tip + vec2<f32>(-1.6, -1.5)), sd_segment(u, tip, tip + vec2<f32>(-1.6, 1.5))));
        return premul(in.color, cov(d * g - sw * 0.5));
    }
    if (kind == PHONE) {
        // 轮廓和别的图标一样粗；靠下的短横线（home 指示条）细一些，和底边之间才留得出空
        let g = m / 6.0;
        let u = q / g + vec2<f32>(6.0);
        let body = cov(sd_phone(u) * g - sw * 0.5);
        let bar = cov(sd_segment(u, vec2<f32>(5.3, 8.7), vec2<f32>(6.7, 8.7)) * g - sw * 0.3);
        return premul(in.color, max(body, bar));
    }
    if (kind == SPEAKER) {
        // 实心的喇叭描半个线宽的边，和声波线一样粗；声波是喇叭口外面 ±46° 的一段圆弧
        let g = m / 6.0;
        let u = q / g + vec2<f32>(6.0);
        let mouth = vec2<f32>(5.4, 6.0);
        let a = radians(46.0);
        let wave = sd_arc(u, mouth, 3.3, vec2<f32>(cos(a), -sin(a)), vec2<f32>(cos(a), sin(a)));
        return premul(in.color, cov(min(sd_speaker_body(u), wave) * g - sw * 0.5));
    }
    if (kind == GEAR) {
        // 圆环加八根短齿
        var d = abs(length(q) - m * 0.5) - sw * 0.5;
        for (var i = 0; i < 8; i++) {
            let a = f32(i) * TAU / 8.0 + 0.2;
            let dir = vec2<f32>(cos(a), sin(a));
            d = min(d, sd_segment(q, dir * m * 0.56, dir * m * 0.86) - sw * 0.5);
        }
        return premul(in.color, cov(d));
    }
    if (kind == PALETTE) {
        // 圆环里三个色点
        var d = abs(length(q) - m * 0.64) - sw * 0.5;
        for (var i = 0; i < 3; i++) {
            let a = f32(i) * TAU / 3.0 - TAU * 0.25;
            let dot = vec2<f32>(cos(a), sin(a)) * m * 0.28;
            d = min(d, length(q - dot) - sw * 0.55);
        }
        return premul(in.color, cov(d));
    }
    if (kind == MOUSE) {
        let body = abs(sd_round_box(q, vec2<f32>(m * 0.55, m * 0.8), m * 0.52)) - sw * 0.5;
        let split = sd_segment(q, vec2<f32>(0.0, -m * 0.72), vec2<f32>(0.0, -m * 0.08)) - sw * 0.5;
        return premul(in.color, cov(min(body, split)));
    }
    if (kind == KEYBOARD) {
        let body = abs(sd_round_box(q, vec2<f32>(m * 0.84, m * 0.56), m * 0.22)) - sw * 0.5;
        var keys = 1e6;
        for (var row = 0; row < 2; row++) {
            for (var col = 0; col < 4; col++) {
                let key = vec2<f32>(-m * 0.51 + f32(col) * m * 0.34, -m * 0.22 + f32(row) * m * 0.36);
                keys = min(keys, length(q - key) - sw * 0.42);
            }
        }
        let space = sd_segment(q, vec2<f32>(-m * 0.3, m * 0.33), vec2<f32>(m * 0.3, m * 0.33)) - sw * 0.42;
        return premul(in.color, cov(min(body, min(keys, space))));
    }
    if (kind == IMPORT_ICON) {
        // 托盘（左、右、底三段）加一支向下的箭头
        var d = min(
            sd_segment(q, vec2<f32>(m * 0.78, 0.0), vec2<f32>(m * 0.78, m * 0.82)),
            sd_segment(q, vec2<f32>(-m * 0.78, m * 0.82), vec2<f32>(m * 0.78, m * 0.82)),
        );
        d = min(d, sd_segment(q, vec2<f32>(-m * 0.78, 0.0), vec2<f32>(-m * 0.78, m * 0.82)));
        d = min(d, sd_segment(q, vec2<f32>(0.0, -m * 0.9), vec2<f32>(0.0, m * 0.3)));
        d = min(d, min(
            sd_segment(q, vec2<f32>(-m * 0.34, -m * 0.02), vec2<f32>(0.0, m * 0.3)),
            sd_segment(q, vec2<f32>(m * 0.34, -m * 0.02), vec2<f32>(0.0, m * 0.3)),
        ));
        return premul(in.color, cov(d - sw * 0.5));
    }
    if (kind == SEARCH) {
        let ring = length(q - vec2<f32>(-m * 0.16, -m * 0.16)) - m * 0.52;
        let handle = sd_segment(q, vec2<f32>(m * 0.26, m * 0.26), vec2<f32>(m * 0.82, m * 0.82));
        return premul(in.color, cov(min(abs(ring), handle) - sw * 0.5));
    }
    if (kind == CHEVRON_UP) {
        let k = m * 0.7;
        let a = vec2<f32>(-k, k * 0.4);
        let b = vec2<f32>(0.0, -k * 0.4);
        let c = vec2<f32>(k, k * 0.4);
        return premul(in.color, cov(min(sd_segment(q, a, b), sd_segment(q, b, c)) - sw * 0.5));
    }
    let k = m * 0.7;
    var d: f32 = 1e6;
    if (kind == CLOSE) {
        d = min(sd_segment(q, vec2<f32>(-k, -k), vec2<f32>(k, k)), sd_segment(q, vec2<f32>(-k, k), vec2<f32>(k, -k)));
    } else if (kind == PLUS) {
        d = min(sd_segment(q, vec2<f32>(-k, 0.0), vec2<f32>(k, 0.0)), sd_segment(q, vec2<f32>(0.0, -k), vec2<f32>(0.0, k)));
    } else if (kind == CHEVRON) {
        // 线比别的图标细一点（0.75 倍）
        let a = vec2<f32>(-k, -k * 0.5);
        let b = vec2<f32>(0.0, k * 0.5);
        let c = vec2<f32>(k, -k * 0.5);
        return premul(in.color, cov(min(sd_segment(q, a, b), sd_segment(q, b, c)) - sw * 0.375));
    } else if (kind == CHEVRON_RIGHT) {
        // CHEVRON 转 -90°：尖朝右
        let a = vec2<f32>(-k * 0.5, -k);
        let b = vec2<f32>(k * 0.5, 0.0);
        let c = vec2<f32>(-k * 0.5, k);
        return premul(in.color, cov(min(sd_segment(q, a, b), sd_segment(q, b, c)) - sw * 0.375));
    } else if (kind == CHECK) {
        // 短边从左边往下到偏左的底点，长边从底点往右上
        let a = vec2<f32>(-k, 0.0);
        let b = vec2<f32>(-k * 0.3, k * 0.7);
        let c = vec2<f32>(k, -k * 0.65);
        d = min(sd_segment(q, a, b), sd_segment(q, b, c));
    } else if (kind == EXPAND) {
        // y 向下：右上是 (k, -k)。两个箭头关于中心对称，中间留一段空
        let g = k * 0.2;
        let h = k * 0.6;
        d = min(sd_diag_arrow(q, vec2<f32>(g, -g), vec2<f32>(k, -k), h), sd_diag_arrow(q, vec2<f32>(-g, g), vec2<f32>(-k, k), h));
    } else if (kind == COLLAPSE) {
        // 箭头尖在中心两侧，要比线宽离得远，两个箭头才不粘在一起
        let g = max(k * 0.25, sw);
        let h = k * 0.6;
        d = min(sd_diag_arrow(q, vec2<f32>(k, -k), vec2<f32>(g, -g), h), sd_diag_arrow(q, vec2<f32>(-k, k), vec2<f32>(-g, g), h));
    }
    return premul(in.color, cov(d - sw * 0.5));
}
