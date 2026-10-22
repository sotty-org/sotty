//! 内嵌图片（kitty graphics protocol）。
//!
//! 分工：
//! - 内核负责协议、图片存储、摆放位置和查询应答。持锁时不能做重活，所以内核**不解码 PNG**，
//!   只校验文件头、取出宽高，原样保存数据；
//! - 渲染端负责解码（放在 worker 里）、上传纹理和绘制。
//!
//! Unicode placeholder（U+10EEEE）也由内核换算成 `ImagePlacement`，渲染端只需要处理摆放列表。
//! 被 placeholder 占住的格子带 `CellFlags::IMAGE_PLACEHOLDER`，渲染端不画它的字形。

use std::sync::Arc;

/// 内核分配的图片 id，进程内唯一。同一个 kitty 图片号被重新传输时换一个新 id，
/// 所以渲染端可以放心按 id 缓存纹理。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ImageId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    /// `data` 是完整的 PNG 文件。
    Png,
    /// `data` 是逐行紧密排列的 RGBA8 像素，长度是 width × height × 4。
    Rgba,
    /// 逐行紧密排列的 RGB8 像素，长度是 width × height × 3。
    Rgb,
}

/// 一张图片。内核保证 `width`、`height` 已经校验过，且不超过 `ImagePolicy` 的上限。
#[derive(Debug, PartialEq, Eq)]
pub struct ImageData {
    pub id: ImageId,
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    /// 用 `Vec` 而不是 `[u8]`：内核边收边解出来的就是 `Vec`，包进 `Arc` 不用再拷一遍（8192² 的图有
    /// 256 MiB，拷贝要几十毫秒，而且是在持锁时）。
    pub data: Arc<Vec<u8>>,
}

/// 图片和文字的上下关系，由 kitty 的 z 值换算而来。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ImageLayer {
    /// z < -1073741824：画在格子背景色下面。
    BelowBackground,
    /// z < 0：画在背景色上面、文字下面。
    BelowText,
    /// z ≥ 0：画在文字上面。
    #[default]
    AboveText,
}

/// 图片内的一块区域，单位是像素。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// 视口里的一次摆放。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImagePlacement {
    pub image: Arc<ImageData>,
    /// 左上角所在的格子，视口坐标。可以是负数（上半部分已经滚出视口）。
    pub row: i32,
    pub col: i32,
    /// 图片左上角相对 (`row`, `col`) 这一格左上角的偏移（kitty 的 X、Y），单位和 `size_px` 相同。
    /// 内核把它夹到格子尺寸减 1 以内。
    pub offset_px: (u16, u16),
    /// 实际画多大，单位是 `GridSize::cell_width_px` / `cell_height_px` 所用的物理像素。由内核按
    /// kitty 的规则算好（和 libghostty 差分对过）：
    /// - 给了 c 和 r：从偏移处开始画满 c×r 格，即 (c×格宽 − X, r×格高 − Y)；
    /// - 只给一个：给的那一边同上，另一边按 `src` 的宽高比推出，四舍五入；
    /// - 都没给：等于 `src` 的宽高。
    ///
    /// 格子像素尺寸变了内核会重算。渲染端把 `src` 缩放到这个尺寸，不再自己推算。
    pub size_px: (u32, u32),
    /// 覆盖了多少格，即 ceil((偏移 + `size_px`) / 格子尺寸)；给了 c/r 时正好是 c、r。
    /// 用于裁剪、命中测试和 placeholder 换算。
    pub cols: u16,
    pub rows: u16,
    /// 取图片的哪一块。
    pub src: PixelRect,
    pub layer: ImageLayer,
    /// 同一层里的先后，小的先画；相同时按列表顺序。
    pub z: i32,
}

/// 图片功能的限制。默认值偏安全：不允许程序让终端读本地文件或共享内存。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImagePolicy {
    pub enabled: bool,
    /// 允许 `t=f`（读本地文件）和 `t=t`（读临时文件）。程序输出能控制路径，默认关闭。
    pub allow_file: bool,
    /// 允许 `t=s`（POSIX 共享内存）。
    pub allow_shared_memory: bool,
    /// 单个终端里所有图片数据的总上限，超出时淘汰最久没被摆放的图片。
    pub max_total_bytes: usize,
    /// 单张图片宽或高的上限，单位是像素。默认和常见 GPU 的纹理单边上限（8192）一致；
    /// 渲染端仍要按自己设备的实际上限缩小，不能假设这里的值一定放得下。
    pub max_dimension: u32,
}

impl Default for ImagePolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_file: false,
            allow_shared_memory: false,
            max_total_bytes: 320 << 20,
            max_dimension: 8192,
        }
    }
}
