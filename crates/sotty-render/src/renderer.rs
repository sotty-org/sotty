//! 对 app 的入口：surface、pipeline、帧流程。设计见 §7。
//!
//! 一帧由 `Frame` 组装：`begin_frame` → 每个 pane 调一次 `pane` → `ui` → `present`。
//! `pane` 调用时就完整吸收快照（建实例、上传 GPU、`snap.damage.clear()`），之后 present 失败
//! （遮挡、Lost、Timeout）或者 Frame 直接 drop，都不会丢更新。唯一的例外是 `sync_held`：内核这时没写快照。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use bytemuck::{Pod, Zeroable};
use sotty_core::{GridSize, RenderSnapshot, Rgb};

use crate::font::ui_text::UiTextSystem;
use crate::font::{CellMetrics, FontBackend, FontConfig};
use crate::glyph::{GlyphConfig, Glyphs, Waker};
use crate::gpu::GpuContext;
use crate::grid::{BuildCtx, CellColors, CellInstance, GridDraw, PaneStats, PaneView};
use crate::image::{self, ImageConfig, ImageInstance, ImageStats, Images};
use crate::opacity::quantize_opacity;
use crate::theme::Theme;
use crate::ui::draw::{self as ui_draw, SPINNER_FPS, UiBuffer, UiCache, UiInstance};
use crate::ui::{Rect, TextLayout, TextMeasurer, TextMetrics, TextStyle, UiImage, UiList};

#[cfg(target_vendor = "apple")]
pub type PlatformFonts = crate::font::coretext::CoreTextFonts;

/// 一帧画在哪一层（[`Renderer::begin_frame_on`]）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// 整窗的那一层：网格、分隔线、滚动条这些
    Grid,
    /// tab 条和侧栏单独的一层（[`Renderer::add_chrome_layer`]），盖在网格层上面
    Chrome,
}

/// chrome 层在摆放的矩形以外还要留多大（[`Renderer::set_chrome_rect_reserving`]）。预留期间
/// drawable 只变大不变小，预留结束以后再留 [`CHROME_HOLD`] 才缩
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Reserve {
    /// 不预留，drawable 跟着矩形走
    #[default]
    None,
    /// drawable 至少这么宽（逻辑 pt）：拖侧栏、侧栏滑动期间按这段时间里 chrome 层最宽的时候预留，
    /// 中途只挪位置、不 configure。不是正数时和 `None` 一样
    Width(f32),
    /// chrome 层盖住整个 view，左上角在 (0, 0)，忽略矩形：拖 tab 时 tab 离开 tab 条、长成小窗的
    /// 那一段要画在 view 的任何地方。drawable 换成 view 的大小以后，头两帧要多花几毫秒（新尺寸的
    /// drawable 要分配，2x 全屏实测 p50 约 3.6 ms、最大约 8 ms），所以开始拖（排序一开始）就要换成
    /// `View`，不要等 tab 离开 tab 条：那时画面还和原来一样，慢一帧看不出来
    View,
}

impl Reserve {
    /// 在预留：drawable 只变大不变小
    fn active(self) -> bool {
        match self {
            Reserve::None => false,
            Reserve::Width(w) => w > 0.0,
            Reserve::View => true,
        }
    }
}

/// chrome 层 drawable 的边长按这个台阶（物理像素）取整（[`chrome_side`]）
const CHROME_STEP: u32 = 64;

/// 预留结束以后 chrome 层的 drawable 再留这么久才缩（[`Renderer::set_chrome_rect_reserving`]）：
/// 动画放完、拖动松手那一帧两层要对齐，不带 configure；连着收起再展开、松手又拖也不再扩缩
const CHROME_HOLD: Duration = Duration::from_secs(1);

/// chrome 层 drawable 的一边：`need`（矩形的边长）向上取整到 [`CHROME_STEP`] 的倍数。变窄时要比
/// 现在窄过一整个台阶才缩，缩完留一个台阶的余量，在台阶边上来回拖时不反复 configure。`cur` 是现在的
/// 边长，还没分配时是 0
fn chrome_side(need: u32, cur: u32) -> u32 {
    let want = need.max(1).div_ceil(CHROME_STEP) * CHROME_STEP;
    if want > cur {
        want
    } else if want + 2 * CHROME_STEP <= cur {
        want + CHROME_STEP
    } else {
        cur
    }
}

/// 所有 `surface.configure` 都走这里：wgpu 每次 configure 都会把 layer 的 colorspace 改回 nil，
/// 之后要重设（gpu/layer.rs）
fn configure_surface(
    surface: &wgpu::Surface<'_>,
    ctx: &GpuContext,
    config: &wgpu::SurfaceConfiguration,
) {
    ctx.configure(surface, config);
    #[cfg(target_vendor = "apple")]
    crate::gpu::layer::with_layer(surface, crate::gpu::layer::after_configure);
}

/// `read_offscreen` 等 GPU 交回结果的上限
const READBACK_TIMEOUT: Duration = Duration::from_secs(60);

/// 读回时 GPU 在给的时间里没有交回结果（[`Renderer::read_offscreen_within`]）。
#[derive(Debug)]
struct ReadbackTimeout;

#[cfg(test)]
thread_local! {
    /// 测试用：这个线程上的读回永远等不到 GPU 交回结果，模拟 GPU 卡住。只让完成标志不置位，
    /// 别的照正式路径走。
    static READBACK_STALLS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 网格四周的默认留白（逻辑像素），[`RenderConfig::default`] 用的就是它。app 算最小尺寸这类不问
/// 渲染器的地方用这个常量。第一个格子的实际位置还要加上居中的余量，见 [`Renderer::grid_origin_for`]。
pub const DEFAULT_PADDING: f32 = 6.0;

#[derive(Clone, Debug)]
pub struct RenderConfig {
    pub font: FontConfig,
    /// 第一版默认深色；网格的颜色还要通过 `theme.palette()` 交给内核
    pub theme: Theme,
    /// 网格四周的留白，逻辑像素
    pub padding: f32,
    pub glyphs: GlyphConfig,
    /// desired_maximum_frame_latency；改成 1 能降低输入延迟，但可能掉帧，待实测（§7.3）
    pub frame_latency: u32,
    /// 内嵌图片的纹理缓存
    pub images: ImageConfig,
    /// 主题命名色（默认前景、背景和 0–15 号色）的文字对背景至少要有的 WCAG 对比度，不够时调亮度。
    /// 程序指定的真彩色、emoji、图片和程序化字形不受影响。1 表示关闭，默认 1.1（只防止完全看不见）
    pub minimum_contrast: f32,
    /// 粗体的 0–7 号前景色换成 8–15 号（`[text] bold_is_bright`），默认关
    pub bold_is_bright: bool,
    /// 默认背景的不透明度（`window.background_opacity`），0–1，默认 1。只作用于默认背景（清屏色和
    /// OSC 11 改过的 pane 底色）；程序用 SGR 设了背景的格子、文字、光标、选区和 UI 都不透明。
    /// 等于 1 时 surface 是 Opaque；小于 1 时换成非 Opaque 的 alpha mode，见 [`Renderer::set_background_opacity`]
    pub background_opacity: f32,
    /// 不透明度是 1 时 surface 也不用 Opaque。appcore 从透明回到不透明时用它撑一帧：先按不透明画，
    /// 下一帧才切 Opaque（sotty-render.md §7.6）。要露出 layer 下面的地方用 [`Frame::clear_rect`]
    /// 挖成全透明。默认关，见 [`Renderer::set_see_through`]
    pub see_through: bool,
}

impl Default for RenderConfig {
    fn default() -> Self {
        RenderConfig {
            font: FontConfig::default(),
            theme: Theme::default(),
            padding: DEFAULT_PADDING,
            glyphs: GlyphConfig::default(),
            frame_latency: 2,
            images: ImageConfig::default(),
            minimum_contrast: 1.1,
            bold_is_bright: false,
            background_opacity: 1.0,
            see_through: false,
        }
    }
}

/// 背景透明时 surface 用的 alpha mode，按 wgpu 报告的能力选。帧缓冲里存的是预乘 alpha（所有管线都是
/// `PREMULTIPLIED_ALPHA_BLENDING`，清屏色也预乘），所以优先 PreMultiplied。
///
/// 【事实】wgpu-hal 30 的 Metal 后端只报告 Opaque 和 PostMultiplied（`metal/adapter.rs`），选
/// PostMultiplied 时它做的只是 `CAMetalLayer.opaque = false`（`metal/surface.rs`）；Core Animation 按预乘
/// alpha 合成 layer 的内容，所以在 macOS 上它和我们的预乘输出是对得上的。别的平台的 PostMultiplied
/// 可能真是直通 alpha，不用。都没有时退回 Opaque，背景不透明。
fn transparent_alpha_mode(supported: &[wgpu::CompositeAlphaMode]) -> wgpu::CompositeAlphaMode {
    use wgpu::CompositeAlphaMode as M;
    let mut prefer = vec![M::PreMultiplied];
    if cfg!(target_vendor = "apple") {
        prefer.push(M::PostMultiplied);
    }
    prefer
        .into_iter()
        .find(|m| supported.contains(m))
        .unwrap_or(M::Opaque)
}

/// 不透明度为 `opacity` 时 surface 的 alpha mode：1 且不 `see_through` 时一定是 Opaque，合成器不用
/// 为这个 layer 做混合。
fn alpha_mode_for(
    opacity: f32,
    see_through: bool,
    supported: &[wgpu::CompositeAlphaMode],
) -> wgpu::CompositeAlphaMode {
    if opacity >= 1.0 && !see_through {
        wgpu::CompositeAlphaMode::Opaque
    } else {
        transparent_alpha_mode(supported)
    }
}

/// 默认背景实际画出来的 alpha：surface 是 Opaque 时是 1，离屏（`None`）和非 Opaque 时是配置的值
/// （已经由 [`quantize_opacity`] 量化过）
fn effective_alpha(mode: Option<wgpu::CompositeAlphaMode>, opacity: f32) -> f32 {
    if mode == Some(wgpu::CompositeAlphaMode::Opaque) {
        1.0
    } else {
        opacity
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    Occluded,
    /// 已不再返回：同步输出中也照常出帧（画快照里现有的内容）
    SyncHeld,
    /// present 超时。第一次超时返回 `NeedsRedraw`；连续超时、开始退避的那一次返回这个
    Timeout,
    /// surface 失效、重新 configure 后仍然失败。第一次返回 `NeedsRedraw`；连续失败时返回这个
    Reconfigured,
    /// present 连续超时后的退避期内，这一帧没有去 acquire。不是新的失败，
    /// 等 `next_wakeup` 给出的时间再请求一帧即可
    Backoff,
    /// GPU 设备丢了（`Renderer::gpu_device_lost`），整帧没画，以后也画不了。不要再请求重绘
    DeviceLost,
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
    /// 这张画布的左上角在窗口里的位置（物理像素）。UI 命令按窗口坐标记，shader 减掉它；网格层是 0
    origin: [f32; 2],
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

/// tab 条和侧栏单独画的那一层（[`Renderer::add_chrome_layer`]）。和网格层共用 device、管线、
/// 字形图集和 UI 缓存，只有目标、全局参数和按目标走的状态（动画、退避、同步 present）是自己的
struct ChromeCanvas {
    target: Target,
    /// app 最近一次给的位置（逻辑 pt，窗口坐标），scale 变了按它重算 `px`
    rect: Rect,
    /// app 最近一次给的预留（[`Renderer::set_chrome_rect_reserving`]）
    reserve: Reserve,
    /// 预留期间和结束后 [`CHROME_HOLD`] 之内 drawable 只变大不变小，到这个时候为止。预留结束以后
    /// 它也是 chrome 层的唤醒时间，到点那一帧缩回台阶
    hold_until: Option<Instant>,
    /// 对齐到物理像素的 [x, y, 宽, 高]。侧栏滑出窗口时 x 是负的，宽高不小于 0
    px: [i32; 4],
    /// drawable（离屏时是纹理）的宽高，按 [`chrome_side`] 取整，不小于 `px` 的宽高。比 `px` 多出来的
    /// 右边和底边每帧清成全透明，什么都不画
    drawable: (u32, u32),
    /// 建好以后 drawable 改过几次大小（测试用，见 `chrome_resize_count`）
    resizes: u32,
    globals: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    anim_deadline: Option<Instant>,
    backoff: Backoff,
    present_sync: bool,
    /// 窗口 surface 时挂在网格层上的 sublayer，drop 时摘掉
    #[cfg(target_vendor = "apple")]
    layer: Option<objc2::rc::Retained<objc2_quartz_core::CAMetalLayer>>,
}

#[cfg(target_vendor = "apple")]
impl Drop for ChromeCanvas {
    fn drop(&mut self) {
        if let Some(layer) = &self.layer {
            crate::gpu::layer::remove_sublayer(layer);
        }
    }
}

/// 发渲染器 id 用（见 `Renderer::id`）。从 1 开始，0 留给还没画过的 PaneView。
static NEXT_RENDERER_ID: AtomicU64 = AtomicU64::new(1);

pub struct Renderer {
    /// 进程里唯一，不重用（不用地址：渲染器 drop 以后地址可能给下一个）。PaneView 记着上次是哪个
    /// 渲染器画的它，换了就丢掉 GPU 数据（`PaneView::adopt`）。
    id: u64,
    ctx: Arc<GpuContext>,
    target: Target,
    size: (u32, u32),
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    /// 每个 pane 的行槽表用的 bind group 布局
    row_layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    globals: wgpu::Buffer,
    glyphs: Glyphs<PlatformFonts>,
    cfg: RenderConfig,
    waker: Waker,
    scale: f64,
    focused: bool,
    /// 度量代际：字号或 scale 变化时加 1，PaneView 据此整屏重建
    generation: u64,
    /// 帧序号，UI 缓存按它回收
    frame_no: u64,
    ui_pipeline: wgpu::RenderPipeline,
    /// pane 底色用的替换（不混合）管线，不透明度小于 1 时建好（建渲染器时，或者
    /// `set_background_opacity` 切过去时），不在画帧时现场编译。底色是透明的默认背景，混合的话会叠在
    /// 同样透明的清屏色上，alpha 变成 1 − (1 − a)²；不透明时混合和替换一样，用 `ui_pipeline`
    fill_pipeline: Option<wgpu::RenderPipeline>,
    ui_text: Arc<UiTextSystem>,
    /// 交给 TextMeasurer 的 scale（f32 的位），scale 变化时更新
    ui_scale: Arc<AtomicU32>,
    ui_caches: HashMap<u64, UiCache>,
    /// drop 掉的 UiList（[`TextMeasurer`] 记的），下一帧开始时清掉它们的缓存
    dropped_lists: Arc<Mutex<Vec<u64>>>,
    /// spinner 的时钟零点
    epoch: Instant,
    /// 下一次动画帧的时间；动画区为空时为 None
    anim_deadline: Option<Instant>,
    /// 上一次 acquire 返回了 Occluded
    occluded: bool,
    /// present 连续超时或失败时的退避
    backoff: Backoff,
    /// 改尺寸后在这个时刻之前同步 present（gpu/layer.rs），之后切回异步
    resize_sync_until: Option<Instant>,
    /// 宿主要求同步 present（[`Renderer::set_present_with_transaction`]）
    transaction_present: bool,
    /// 建好以后 surface 又 configure 了几次（测试用，见 `surface_configure_count`）
    configures: u32,
    /// layer 上现在的 `presentsWithTransaction`（`begin_frame` 和 `resize` 设），变了才再设
    present_sync: bool,
    /// 按方向（x、y）停住网格（[`Renderer::set_grid_hold`]）
    grid_hold: [bool; 2],
    /// app 用 `set_occluded` 告知的遮挡状态
    hidden: bool,
    last_clear: Rgb,
    images: Images,
    image_pipeline: wgpu::RenderPipeline,
    /// 1×1 的空图：UI 管线的 group 1 没有图可绑时绑它
    blank_image: wgpu::BindGroup,
    /// pane 实例上传用的暂存缓冲，帧与帧之间复用（`PaneView::upload`）
    belt: wgpu::util::StagingBelt,
    /// 本帧 pane 底色矩形的 GPU 缓冲（`Frame::pane`），帧与帧之间复用
    fills: UiBuffer,
    /// tab 条和侧栏单独的一层，没加时 app 把它们画在网格层里
    chrome: Option<ChromeCanvas>,
    /// render-bench 的 GPU 计时和空槽对照（gpu_timing.rs）
    #[cfg(feature = "gpu-timing")]
    probe: crate::gpu_timing::Probe,
    #[cfg(feature = "gpu-timing")]
    timing: Option<crate::gpu_timing::Timing>,
}

/// StagingBelt 每块的大小：打字时一帧的上传只占一小块；整屏重建时一次拷贝更大，belt 按需分配更大的块，
/// 用完回到池里复用
const BELT_CHUNK: u64 = 256 * 1024;

/// 多少帧没画过的 UiList 释放缓存（约 5 秒 @120 Hz）
const UI_CACHE_TTL: u64 = 600;

enum Draw {
    Grid {
        grid: GridDraw,
        scissor: [u32; 4],
        /// 按 `ImageLayer` 分三层：(纹理, 在本帧图片实例缓冲里的下标)
        images: [Vec<(wgpu::BindGroup, u32)>; 3],
        /// 图片只画在网格的格子区域里，不进 padding（审查 #4）
        image_scissor: [u32; 4],
    },
    Ui {
        buffer: wgpu::Buffer,
        count: u32,
        images: ui_draw::UiImages,
    },
    /// pane 的底色，本帧底色矩形里的下标
    Fill(u32),
}

/// 一帧。见模块文档。
pub struct Frame<'r> {
    r: &'r mut Renderer,
    layer: Layer,
    encoder: Option<wgpu::CommandEncoder>,
    draws: Vec<Draw>,
    /// 第一个 pane 的默认背景；只有一个 pane 时用作清屏色
    first_bg: Option<Rgb>,
    /// 本帧画了几个 pane
    panes: u32,
    stats: PaneStats,
    now: Instant,
    /// 本帧有 UI 字形放不进图集，需要再画一帧
    incomplete: bool,
    animating: bool,
    /// 本帧所有 pane 的图片实例，present 时一次上传
    image_instances: Vec<ImageInstance>,
    /// 本帧背景和主题背景不同的 pane 的底色矩形和颜色。和清屏色相同的不画；都相同时也不上传。
    /// 背景是主题背景的 pane 不记：清屏色只会是主题背景或唯一那个 pane 的背景，它都用不着底色。
    /// 颜色是 None 的是 [`Frame::clear_rect`] 挖的洞，总要画
    fills: Vec<(UiInstance, Option<Rgb>)>,
    /// GPU 设备丢了：这一帧什么都不做，不碰 GPU
    lost: bool,
}

impl Renderer {
    /// `target` 通常是 `Arc<winit::Window>`；宿主只有原生指针时用 [`Renderer::new_unsafe`]。`size` 是物理像素。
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
        Self::with_surface(ctx, surface, size, scale_factor, cfg, waker)
    }

    /// 宿主直接给原生指针时用：Swift 外壳把 NSView 或它的 CAMetalLayer 交过来（macos-shell.md §3.5）。
    /// 其余同 [`Renderer::new`]。
    ///
    /// - `CoreAnimationLayer(ptr)`：直接用这个 layer。
    /// - AppKit 句柄（`RawHandle` 里的 NSView）：wgpu 经 raw-window-metal 调 `setWantsLayer:YES`；
    ///   view 的根 layer 不是 CAMetalLayer 时，再插一个 CAMetalLayer 子 layer，用 KVO 跟着根 layer 的
    ///   bounds 和 contentsScale。
    ///
    /// 这个 layer 的下列属性归 Renderer 管，宿主不要设：
    /// - wgpu 每次 configure 时设：`device`、`pixelFormat`、`framebufferOnly`、`maximumDrawableCount`、
    ///   `drawableSize`、`allowsNextDrawableTimeout`、`wantsExtendedDynamicRangeContent`（非 HDR 的配置
    ///   会把它关掉）；`opaque` 只在 Opaque 或 PostMultiplied 模式下设；`displaySyncEnabled` 只在系统
    ///   支持时设；
    /// - `gpu::layer` 设：`contentsGravity`、`colorspace`（wgpu configure 后改回 sRGB）、
    ///   `presentsWithTransaction`。
    ///
    /// # Safety
    ///
    /// - **指针**：调用这一刻必须指向活着的对象。wgpu-hal 会 retain 拿到的 CAMetalLayer，所以调用之后
    ///   不需要宿主再保活。`CoreAnimationLayer` 给的是别的 ObjC 类时会 panic（wgpu-hal `from_layer`
    ///   断言了类型）；给的不是 ObjC 对象是 UB。AppKit 句柄给的不是 NSView 时，只有 debug 构建的
    ///   raw-window-metal 会断言，release 下是 UB。
    /// - **线程**：创建、`resize`、渲染都要在主线程，至少要和拥有这个 layer 的 NSView 在同一个线程。
    ///   Renderer 是 `Send`，类型上允许挪到别的线程，但这样不对：传 NSView 时 raw-window-metal 在
    ///   非主线程会 panic；每次取 drawable 时 wgpu 会经 layer 的 delegate 给 NSView 发 `window` 消息，
    ///   这是只能在主线程调的 AppKit API。
    pub unsafe fn new_unsafe(
        ctx: Arc<GpuContext>,
        target: wgpu::SurfaceTargetUnsafe,
        size: (u32, u32),
        scale_factor: f64,
        cfg: RenderConfig,
        waker: Waker,
    ) -> anyhow::Result<Renderer> {
        // SAFETY: 调用方保证 target 有效、活得比 Renderer 久
        let surface =
            unsafe { ctx.instance.create_surface_unsafe(target) }.context("create_surface 失败")?;
        Self::with_surface(ctx, surface, size, scale_factor, cfg, waker)
    }

    fn with_surface(
        ctx: Arc<GpuContext>,
        surface: wgpu::Surface<'static>,
        size: (u32, u32),
        scale_factor: f64,
        mut cfg: RenderConfig,
        waker: Waker,
    ) -> anyhow::Result<Renderer> {
        cfg.background_opacity = quantize_opacity(cfg.background_opacity);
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
            alpha_mode: alpha_mode_for(cfg.background_opacity, cfg.see_through, &caps.alpha_modes),
            view_formats: vec![],
            color_space: Default::default(),
        };
        configure_surface(&surface, &ctx, &config);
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
        mut cfg: RenderConfig,
        waker: Waker,
    ) -> anyhow::Result<Renderer> {
        cfg.background_opacity = quantize_opacity(cfg.background_opacity);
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
        ctx.health.wake_on_loss(&waker);
        let device = &ctx.device;
        let fonts = Arc::new(PlatformFonts::new(&cfg.font, scale)?);
        let mut glyphs = Glyphs::new(device, fonts, cfg.glyphs.clone(), waker.clone());
        warm_ascii(&mut glyphs);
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
        let globals = globals_buffer(device);
        // group 1：每个 pane 自己的行槽表（§5.2）
        let row_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pane rows bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("grid layout"),
            bind_group_layouts: &[Some(&layout), Some(&row_layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Sint16x2, 1 => Uint16x2, 2 => Uint16x2, 3 => Unorm8x4, 4 => Uint16x2];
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
        let ui_text = UiTextSystem::new(&cfg.font.family, &cfg.font.fallback);
        let images = Images::new(device, cfg.images.clone(), waker.clone());
        let ui_pipeline = ui_draw::pipeline(
            device,
            &layout,
            &images.layout,
            format,
            Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );
        let blank_image = images.ui_image(device, &ctx.queue, 1, 1, vec![0; 4]);
        let image_pipeline = image::pipeline(device, &layout, &images.layout, format);
        // 还没画过 pane 时用主题背景色清屏
        let theme_bg = cfg.theme.terminal.bg;
        let belt = wgpu::util::StagingBelt::new(device.clone(), BELT_CHUNK);
        let mut r = Renderer {
            id: NEXT_RENDERER_ID.fetch_add(1, Ordering::Relaxed),
            ctx,
            target,
            size,
            format,
            pipeline,
            layout,
            row_layout,
            bind_group,
            globals,
            glyphs,
            cfg,
            waker,
            scale,
            focused: true,
            generation: 0,
            frame_no: 0,
            ui_pipeline,
            fill_pipeline: None,
            ui_text,
            ui_scale: Arc::new(AtomicU32::new((scale as f32).to_bits())),
            ui_caches: HashMap::new(),
            dropped_lists: Arc::default(),
            epoch: Instant::now(),
            anim_deadline: None,
            occluded: false,
            backoff: Backoff::default(),
            resize_sync_until: None,
            transaction_present: false,
            configures: 0,
            present_sync: false,
            grid_hold: [false; 2],
            hidden: false,
            last_clear: theme_bg,
            images,
            image_pipeline,
            blank_image,
            belt,
            fills: UiBuffer::default(),
            chrome: None,
            #[cfg(feature = "gpu-timing")]
            probe: Default::default(),
            #[cfg(feature = "gpu-timing")]
            timing: None,
        };
        r.ensure_fill_pipeline();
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
            origin: [0.0; 2],
        };
        self.ctx
            .queue
            .write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
    }

    /// 加一层 chrome 画布，tab 条和侧栏画在它上面（sotty-render.md §7.8）。窗口 surface 时是挂在网格
    /// layer 上的 CAMetalLayer sublayer（sotty.h 的 SOTTY_SURFACE_CA_METAL_LAYER 一节是和宿主的约定），
    /// 离屏时是第二张纹理（[`Renderer::read_offscreen_of`]）。先用 [`Renderer::set_chrome_rect`] 摆好再画。
    ///
    /// 失败时（不是 Metal 的 layer、layer 不支持透明、已经加过）渲染器保持原样，app 照旧把 tab 条和
    /// 侧栏画在网格层里。窗口 surface 时要在主线程调。
    pub fn add_chrome_layer(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(self.chrome.is_none(), "chrome 层已经加过了");
        let device = &self.ctx.device;
        #[cfg(target_vendor = "apple")]
        let mut layer = None;
        let target = match &self.target {
            Target::Offscreen { .. } => Target::Offscreen {
                texture: Self::offscreen_texture(device, self.format, (1, 1)),
            },
            #[cfg(target_vendor = "apple")]
            Target::Surface { surface, config } => {
                let mut sub = None;
                crate::gpu::layer::with_layer(surface, |l| {
                    sub = Some(crate::gpu::layer::add_sublayer(l))
                });
                let sub = sub.context("surface 背后不是 CAMetalLayer")?;
                let made = self.chrome_surface(&sub, config.desired_maximum_frame_latency);
                if made.is_err() {
                    crate::gpu::layer::remove_sublayer(&sub);
                }
                layer = Some(sub);
                made?
            }
            #[cfg(not(target_vendor = "apple"))]
            Target::Surface { .. } => anyhow::bail!("只有 macOS 有 chrome 层"),
        };
        let globals = globals_buffer(device);
        let bind_group = Self::make_bind_group(device, &self.layout, &globals, &self.glyphs);
        self.chrome = Some(ChromeCanvas {
            target,
            rect: Rect::default(),
            reserve: Reserve::None,
            hold_until: None,
            px: [0; 4],
            drawable: (0, 0),
            resizes: 0,
            globals,
            bind_group,
            anim_deadline: None,
            backoff: Backoff::default(),
            present_sync: false,
            #[cfg(target_vendor = "apple")]
            layer,
        });
        Ok(())
    }

    /// chrome 层的 wgpu surface：格式和网格层一样，总是非 Opaque（透明的地方露出网格层）
    #[cfg(target_vendor = "apple")]
    fn chrome_surface(
        &self,
        layer: &objc2_quartz_core::CAMetalLayer,
        latency: u32,
    ) -> anyhow::Result<Target> {
        let ptr = layer as *const objc2_quartz_core::CAMetalLayer as *mut std::ffi::c_void;
        // SAFETY: layer 是刚建的 CAMetalLayer，wgpu-hal 会 retain 它，ChromeCanvas 也拿着
        let surface = unsafe {
            self.ctx
                .instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(ptr))
        }
        .context("chrome 层 create_surface 失败")?;
        let caps = surface.get_capabilities(&self.ctx.adapter);
        let alpha_mode = transparent_alpha_mode(&caps.alpha_modes);
        anyhow::ensure!(
            alpha_mode != wgpu::CompositeAlphaMode::Opaque,
            "chrome 层的 surface 不支持透明"
        );
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: self.format,
            width: 1,
            height: 1,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: latency,
            alpha_mode,
            view_formats: vec![],
            color_space: Default::default(),
        };
        configure_surface(&surface, &self.ctx, &config);
        Ok(Target::Surface { surface, config })
    }

    /// 加了 chrome 层（[`Renderer::add_chrome_layer`]）
    pub fn has_chrome_layer(&self) -> bool {
        self.chrome.is_some()
    }

    /// chrome 层在窗口里的位置和大小（逻辑 pt），对齐到物理像素。位置或大小变了时（拖侧栏、侧栏
    /// 动画、换 tab 位置、改窗口尺寸），接下来 [`crate::RESIZE_SYNC`] 里两层都在 Core Animation 事务
    /// 里 present：同一次主线程调用里画的两层，和 sublayer 的新位置一起上屏，不会错开一帧。
    /// 返回变没变（变了的话 chrome 层要重画）。没加 chrome 层时什么都不做
    pub fn set_chrome_rect(&mut self, rect: Rect) -> bool {
        self.set_chrome_rect_reserving(rect, Reserve::None, Instant::now())
    }

    /// 同 [`Renderer::set_chrome_rect`]，另外按 `reserve` 预留（sotty-render.md §7.8）。预留期间
    /// drawable 只变大不变小。回到 [`Reserve::None`] 以后再留 [`CHROME_HOLD`]，其间又有预留就接着
    /// 留；到点时 `next_wakeup_of(Layer::Chrome)` 到期，那一帧摆放时缩回台阶。`View` 盖住的是现在
    /// 的 view，改了窗口尺寸要再调一次
    pub fn set_chrome_rect_reserving(
        &mut self,
        rect: Rect,
        reserve: Reserve,
        now: Instant,
    ) -> bool {
        let Some(c) = &mut self.chrome else {
            return false;
        };
        c.rect = rect;
        c.reserve = match reserve {
            Reserve::Width(w) if !w.is_finite() => Reserve::None,
            r => r,
        };
        self.place_chrome(false, now)
    }

    /// chrome 层现在的 [x, y, 宽, 高]（物理像素，窗口坐标），没加时为 None（测试用）
    #[doc(hidden)]
    pub fn chrome_rect_px(&self) -> Option<[i32; 4]> {
        self.chrome.as_ref().map(|c| c.px)
    }

    /// chrome 层 drawable 的宽高（物理像素，按台阶取整，[`chrome_side`]），没加时为 None（测试用）
    #[doc(hidden)]
    pub fn chrome_drawable_px(&self) -> Option<(u32, u32)> {
        self.chrome.as_ref().map(|c| c.drawable)
    }

    /// 加了 chrome 层以后它的 drawable 改过几次大小（surface 时就是 configure 的次数），没加时为
    /// None（测试用）
    #[doc(hidden)]
    pub fn chrome_resize_count(&self) -> Option<u32> {
        self.chrome.as_ref().map(|c| c.resizes)
    }

    /// 按 `rect`、预留宽度和现在的 scale 摆 chrome 层；像素位置和 drawable 都没变、又不 `force` 时
    /// 什么都不做。返回摆没摆（摆了的话两层都要重画）。
    /// drawable 按台阶取整，跨过台阶（或 `force`）才改大小：拖侧栏、侧栏动画时矩形每帧都变，每次
    /// configure 都要等 GPU 做完（§7.8）。sublayer 的 bounds 跟 drawable 一样大、左上角对齐矩形，
    /// Core Animation 不缩放；多出来的部分是透明的。矩形整个在窗口外面时藏起来
    fn place_chrome(&mut self, force: bool, now: Instant) -> bool {
        let s = self.scale as f32;
        let Some(c) = &mut self.chrome else {
            return false;
        };
        let r = c.rect;
        let edge = |v: f32| (v * s).round() as i32;
        let (x0, y0) = (edge(r.x), edge(r.y));
        let px = match c.reserve {
            Reserve::View => [0, 0, self.size.0 as i32, self.size.1 as i32],
            _ => [
                x0,
                y0,
                (edge(r.x + r.w) - x0).max(0),
                (edge(r.y + r.h) - y0).max(0),
            ],
        };
        if c.reserve.active() {
            c.hold_until = Some(now + CHROME_HOLD);
        } else if c.hold_until.is_some_and(|t| t <= now) {
            c.hold_until = None;
        }
        // 换了 scale（`force`）时从头取整：像素尺寸整个变了，旧的余量没意义
        let cur = if force { (0, 0) } else { c.drawable };
        let width = match c.reserve {
            Reserve::Width(w) => edge(w),
            _ => 0,
        };
        let need = (px[2].max(width) as u32, px[3] as u32);
        let mut size = (chrome_side(need.0, cur.0), chrome_side(need.1, cur.1));
        if c.hold_until.is_some() {
            size = (size.0.max(cur.0), size.1.max(cur.1));
        }
        if px == c.px && size == c.drawable && !force {
            return false;
        }
        c.px = px;
        if size != c.drawable || force {
            c.drawable = size;
            c.resizes += 1;
            match &mut c.target {
                Target::Surface { surface, config } => {
                    config.width = size.0;
                    config.height = size.1;
                    configure_surface(surface, &self.ctx, config);
                }
                Target::Offscreen { texture } => {
                    *texture = Self::offscreen_texture(&self.ctx.device, self.format, size);
                }
            }
        }
        #[cfg(target_vendor = "apple")]
        if let Some(layer) = &c.layer {
            let (win_w, win_h) = (self.size.0 as i32, self.size.1 as i32);
            let inside = px[0] < win_w && px[0] + px[2] > 0 && px[1] < win_h && px[1] + px[3] > 0;
            let shown = px[2] > 0 && px[3] > 0 && inside;
            crate::gpu::layer::place_sublayer(
                layer,
                [px[0], px[1], size.0 as i32, size.1 as i32],
                shown,
                self.scale,
            );
        }
        let g = Globals {
            screen: [size.0 as f32, size.1 as f32],
            origin: [px[0] as f32, px[1] as f32],
        };
        self.ctx
            .queue
            .write_buffer(&c.globals, 0, bytemuck::bytes_of(&g));
        self.resize_sync_until = Some(Instant::now() + crate::RESIZE_SYNC);
        true
    }

    pub fn cell_metrics(&self) -> CellMetrics {
        self.glyphs.fonts().metrics()
    }

    fn padding_px(&self) -> f32 {
        (self.cfg.padding as f64 * self.scale).round() as f32
    }

    /// 整个 surface 放得下的网格，直接交给 `TerminalCore::resize`
    pub fn grid_size(&self) -> GridSize {
        self.grid_size_for(self.window_rect())
    }

    /// `rect`（逻辑像素）里放得下的网格。app 按自己的布局给每个 pane 算。
    pub fn grid_size_for(&self, rect: Rect) -> GridSize {
        let m = self.cell_metrics();
        let s = self.scale as f32;
        let pad = 2.0 * self.padding_px();
        let fit = |px: f32, cell: u16| (((px - pad).max(0.0) / cell as f32).floor() as u16).max(1);
        GridSize {
            cols: fit((rect.w * s).round(), m.cell_w),
            rows: fit((rect.h * s).round(), m.cell_h),
            cell_width_px: m.cell_w,
            cell_height_px: m.cell_h,
        }
    }

    /// 按方向（`[x, y]`）停住网格，默认都不停、居中。用户拖动改 pane 尺寸期间（窗口边缘、分屏的
    /// 分隔线、侧栏的分隔条）app 停住尺寸在变的方向，松手再放开：居中时内容会跟着拖动锯齿状地挪
    /// （sotty-render.md §5）。停住的方向上网格离留白的距离沿用这个 pane 开始停时（上一帧）的，所以
    /// 开始拖时不跳；尺寸变了，多出或少掉的空白都落在右边（底边），放不下时夹到剩下的空白以内，
    /// 空出来了再回到原处。下一帧生效，原点
    /// 变了 pane 会整屏重建
    pub fn set_grid_hold(&mut self, hold: [bool; 2]) {
        self.grid_hold = hold;
    }

    /// `pane` 在 `rect`（逻辑像素）里第一个格子的左上角，物理像素。居中时放下整行整列以后剩下的
    /// 空白上下、左右平分，奇数的那 1 px 给底边和右边；停住的方向见 [`Renderer::set_grid_hold`]。
    /// app 把指针换算成格子时用它，和 [`Frame::pane`] 画的位置一致
    pub fn grid_origin_for(&self, rect: Rect, pane: &PaneView) -> (u32, u32) {
        let [x, y] = self.grid_origin_px(rect, self.grid_spare(rect, pane.spare()));
        (x.max(0.0) as u32, y.max(0.0) as u32)
    }

    /// 网格离 `rect` 的留白还多出多少（物理像素）：居中，或者停住的方向沿用 `held`（开始停时的）、
    /// 夹到剩下的空白以内。
    fn grid_spare(&self, rect: Rect, held: Option<[f32; 2]>) -> [f32; 2] {
        let m = self.cell_metrics();
        let s = self.scale as f32;
        let pad = self.padding_px();
        let g = self.grid_size_for(rect);
        // 和 `grid_size_for` 一样按四舍五入过的宽高算
        let spare = |axis: usize, len: f32, n: u16, cell: u16| {
            let room = ((len * s).round() - 2.0 * pad - f32::from(n) * f32::from(cell)).max(0.0);
            match held {
                Some(held) if self.grid_hold[axis] => held[axis].min(room),
                _ => (room / 2.0).floor(),
            }
        };
        [
            spare(0, rect.w, g.cols, m.cell_w),
            spare(1, rect.h, g.rows, m.cell_h),
        ]
    }

    fn grid_origin_px(&self, rect: Rect, spare: [f32; 2]) -> [f32; 2] {
        let s = self.scale as f32;
        let pad = self.padding_px();
        [
            (rect.x * s).round() + pad + spare[0],
            (rect.y * s).round() + pad + spare[1],
        ]
    }

    /// 整个 surface，逻辑像素
    pub fn window_rect(&self) -> Rect {
        let s = self.scale as f32;
        Rect::new(0.0, 0.0, self.size.0 as f32 / s, self.size.1 as f32 / s)
    }

    pub fn theme(&self) -> &Theme {
        &self.cfg.theme
    }

    /// 见 `RenderConfig::minimum_contrast`。变了就整屏重建
    pub fn set_minimum_contrast(&mut self, ratio: f32) {
        if ratio != self.cfg.minimum_contrast {
            self.cfg.minimum_contrast = ratio;
            self.generation += 1;
        }
    }

    /// 见 `RenderConfig::bold_is_bright`。变了就整屏重建
    pub fn set_bold_is_bright(&mut self, on: bool) {
        if on != self.cfg.bold_is_bright {
            self.cfg.bold_is_bright = on;
            self.generation += 1;
        }
    }

    /// 换主题。网格的颜色来自内核的调色板，app 还要对每个终端调用
    /// `set_palette(&theme.palette())`；UI 颜色由 app 画 UiList 时从 `renderer.theme().ui` 取。
    pub fn set_theme(&mut self, theme: Theme) {
        self.last_clear = theme.terminal.bg;
        self.cfg.theme = theme;
    }

    /// 见 `RenderConfig::background_opacity`。下一帧生效，app 要请求重画。
    ///
    /// 窗口的 surface 在 1 和小于 1 之间切换时重新 configure：1 用 Opaque，小于 1 用
    /// `transparent_alpha_mode` 选的模式。宿主窗口那边也要跟着切换（macOS 上是 `NSWindow.opaque` 和
    /// 背景色），否则看不出透明。
    pub fn set_background_opacity(&mut self, opacity: f32) {
        let opacity = quantize_opacity(opacity);
        if opacity == self.cfg.background_opacity {
            return;
        }
        self.cfg.background_opacity = opacity;
        self.sync_alpha_mode();
    }

    /// 宿主要求 present 走 Core Animation 事务，和同一轮里改的 view frame 一起上屏：给宿主在 Metal
    /// 层旁边摆跟着画面动的 view 时用。以前的调用方是玻璃侧栏，删掉以后 app 里没有调用方了。和改
    /// 尺寸、chrome 层挪位置时的同步 present 共用 `presentsWithTransaction`，都不要了才切回异步。
    /// 下一帧生效
    pub fn set_present_with_transaction(&mut self, on: bool) {
        self.transaction_present = on;
    }

    /// 见 `RenderConfig::see_through`。下一帧生效，app 要请求重画。surface 的 alpha mode 变了时
    /// 重新 configure。
    pub fn set_see_through(&mut self, on: bool) {
        if on != self.cfg.see_through {
            self.cfg.see_through = on;
            self.sync_alpha_mode();
        }
    }

    /// 按不透明度和 `see_through` 建替换管线、切 surface 的 alpha mode
    fn sync_alpha_mode(&mut self) {
        self.ensure_fill_pipeline();
        if let Target::Surface { surface, config } = &mut self.target {
            let caps = surface.get_capabilities(&self.ctx.adapter);
            let mode = alpha_mode_for(
                self.cfg.background_opacity,
                self.cfg.see_through,
                &caps.alpha_modes,
            );
            if mode != config.alpha_mode {
                config.alpha_mode = mode;
                configure_surface(surface, &self.ctx, config);
                self.configures += 1;
            }
        }
    }

    /// 不透明度小于 1 或 `see_through` 时建好替换管线（见 `fill_pipeline`）。建好以后不再释放：来回
    /// 切换时不用重编
    fn ensure_fill_pipeline(&mut self) {
        let needed = self.cfg.background_opacity < 1.0 || self.cfg.see_through;
        if needed && self.fill_pipeline.is_none() {
            self.fill_pipeline = Some(ui_draw::pipeline(
                &self.ctx.device,
                &self.layout,
                &self.images.layout,
                self.format,
                None,
            ));
        }
    }

    /// 配置的不透明度（夹过的），见 `RenderConfig::background_opacity`
    pub fn background_opacity(&self) -> f32 {
        self.cfg.background_opacity
    }

    /// 默认背景实际画出来的 alpha，宿主按它决定窗口是否 opaque。surface 是 Opaque 时（包括平台
    /// 不支持透明、退回 Opaque）是 1：合成器不看 alpha，预乘过的颜色会显得发暗。
    pub fn background_alpha(&self) -> f32 {
        let mode = match &self.target {
            Target::Surface { config, .. } => Some(config.alpha_mode),
            Target::Offscreen { .. } => None,
        };
        effective_alpha(mode, self.cfg.background_opacity)
    }

    /// `see_through` 打开了，surface 也真的不是 Opaque（平台不支持透明时退回 Opaque，挖洞只会挖出
    /// 黑色）。宿主按它决定挖不挖洞。离屏渲染器只看配置
    pub fn see_through(&self) -> bool {
        self.cfg.see_through && self.shows_alpha()
    }

    /// 帧缓冲里的 alpha 会被合成器用上：窗口 surface 不是 Opaque。离屏渲染器按配置算
    fn shows_alpha(&self) -> bool {
        match &self.target {
            Target::Surface { config, .. } => config.alpha_mode != wgpu::CompositeAlphaMode::Opaque,
            Target::Offscreen { .. } => self.cfg.background_opacity < 1.0 || self.cfg.see_through,
        }
    }

    /// 窗口 surface 当前的 alpha mode，离屏渲染器是 None（测试用）
    #[doc(hidden)]
    pub fn surface_alpha_mode(&self) -> Option<wgpu::CompositeAlphaMode> {
        match &self.target {
            Target::Surface { config, .. } => Some(config.alpha_mode),
            Target::Offscreen { .. } => None,
        }
    }

    /// 建好以后窗口 surface 又 configure 了几次（测试用）
    #[doc(hidden)]
    pub fn surface_configure_count(&self) -> u32 {
        self.configures
    }

    /// 发布构建里记下的 wgpu 错误总数（debug 构建遇到错误直接 panic）。见 `gpu::GpuErrorPolicy`
    pub fn gpu_error_count(&self) -> u64 {
        self.ctx.health.error_count()
    }

    /// GPU 设备丢了：wgpu 给的原因（只供日志用）。丢了以后渲染不会恢复，app 应当提示用户重启。
    /// 设备丢失时会调一次渲染器的 waker，app 被唤醒后查这里
    pub fn gpu_device_lost(&self) -> Option<String> {
        self.ctx.health.device_lost()
    }

    /// 字体配置里装不上的字体名（主字体和回退列表）。主字体装不上时已经改用 Menlo。
    pub fn missing_fonts(&self) -> &[String] {
        self.glyphs.fonts().missing()
    }

    /// 遇到过 Nerd Font 图标（私用区码点），而主字体、回退列表和已安装的字体里都没有 Nerd Font。
    /// app 读到 true 时提示一次 "Install a Nerd Font or set font.fallback"
    pub fn nerd_font_missing(&self) -> bool {
        self.glyphs.fonts().nerd_font_missing()
    }

    /// 把一张预乘 alpha 的 RGBA8 图（`width * height * 4` 字节，sRGB 编码，和 UI 颜色一样）传到 GPU，
    /// 之后用 [`crate::ui::UiCmds::image`] 画。只有底图一级，没有 mip。GPU 设备丢了以后不会重建，
    /// app 留着像素，换了渲染器再传一次。
    ///
    /// 宽或高是 0、超过设备的最大纹理边长，或者字节数和宽高对不上时，记一条警告，换成一张 1×1 的
    /// 透明图（`size()` 是 (1, 1)）：画出来什么都没有，同一帧别的东西照画
    pub fn create_ui_image(&self, width: u32, height: u32, rgba: Vec<u8>) -> UiImage {
        let max = self.ctx.device.limits().max_texture_dimension_2d;
        let bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4));
        let (width, height, rgba) = if (1..=max).contains(&width)
            && (1..=max).contains(&height)
            && bytes == Some(rgba.len())
        {
            (width, height, rgba)
        } else {
            log::warn!(
                "UI 图 {width}×{height}（{} 字节）不能用（最大边长 {max}），换成空图",
                rgba.len()
            );
            (1, 1, vec![0; 4])
        };
        let bind = self
            .images
            .ui_image(&self.ctx.device, &self.ctx.queue, width, height, rgba);
        UiImage::new(bind, (width, height))
    }

    /// 文字测量器，可以交给 `UiList::new`，也可以随时直接测量
    pub fn text_measurer(&self) -> TextMeasurer {
        TextMeasurer {
            system: self.ui_text.clone(),
            scale: self.ui_scale.clone(),
            dropped: self.dropped_lists.clone(),
        }
    }

    pub fn measure_text(&self, text: &str, style: &TextStyle, layout: TextLayout) -> TextMetrics {
        self.text_measurer().measure(text, style, layout)
    }

    /// 输入法候选窗要对齐的矩形（逻辑像素）：有预编辑时是插入点所在的格子，否则是光标格子。
    /// 已经计入 pane 的 grid_rect 偏移，app 直接交给 `Window::set_ime_cursor_area`。
    pub fn ime_cursor_area(&self, pane: &PaneView) -> Rect {
        let (origin, (row, col, width)) = pane.ime_cell();
        let m = self.cell_metrics();
        let s = self.scale as f32;
        let (cw, ch) = (m.cell_w as f32, m.cell_h as f32);
        Rect::new(
            (origin[0] + col as f32 * cw) / s,
            (origin[1] + row as f32 * ch) / s,
            width as f32 * cw / s,
            ch / s,
        )
    }

    /// 当前缓存着 GPU 数据的 UiList 个数（测试用）
    #[doc(hidden)]
    /// 图片纹理缓存的状态（测试和调试用）
    pub fn image_stats(&self) -> ImageStats {
        self.images.stats()
    }

    pub fn ui_cache_len(&self) -> usize {
        self.ui_caches.len()
    }

    /// UI 缓存里还拿着几张图的纹理（测试用）
    #[doc(hidden)]
    pub fn ui_cache_images(&self) -> usize {
        self.ui_caches.values().map(|c| c.base_images.len()).sum()
    }

    /// 清掉已经 drop 的 UiList 的缓存。上一帧的 draw 已经提交，GPU 用完纹理 wgpu 才真的释放
    fn forget_dropped_lists(&mut self) {
        let ids =
            std::mem::take(&mut *self.dropped_lists.lock().unwrap_or_else(|e| e.into_inner()));
        for id in ids {
            self.ui_caches.remove(&id);
        }
    }

    /// 下一次需要重画的时间：UI 动画的下一帧，或者 acquire 退避结束。没有动画时为 None。
    ///
    /// 已经过去的时间照常返回：deadline 按帧开始的时间算，app 读到时往往已经过去，
    /// 这时应当立刻重画；如果返回 None，app 会换成 `Wait`，spinner 就停住了。
    /// 只有 app 用 `set_occluded(true)` 告知窗口被遮挡期间返回 None，防止空转。GPU 设备丢了以后
    /// 也返回 None：帧都被跳过，spinner 的 deadline 不再前进，返回它会让 app 一直立刻重画、空转。
    pub fn next_wakeup(&self) -> Option<Instant> {
        [Layer::Grid, Layer::Chrome]
            .into_iter()
            .filter_map(|layer| self.next_wakeup_of(layer))
            .min()
    }

    /// 同 [`Renderer::next_wakeup`]，只看一层：spinner 只在 chrome 层转时，到点了只画 chrome 层。
    /// 没加 chrome 层时 `Layer::Chrome` 是 None
    pub fn next_wakeup_of(&self, layer: Layer) -> Option<Instant> {
        if self.hidden || self.ctx.health.is_lost() {
            return None;
        }
        let (anim, backoff) = match layer {
            Layer::Grid => (self.anim_deadline, self.backoff.until),
            Layer::Chrome => {
                let c = self.chrome.as_ref()?;
                // 预留结束以后到点缩 drawable 的那一帧；预留期间 app 本来就在画
                let shrink = c.hold_until.filter(|_| !c.reserve.active());
                return [c.anim_deadline, c.backoff.until, shrink]
                    .into_iter()
                    .flatten()
                    .min();
            }
        };
        [anim, backoff].into_iter().flatten().min()
    }

    /// 测试用：光栅化 worker 手上的字形都画完了（结果可能还没被取走，下一帧才上传）。
    /// 测试要"结果已经到了"的那条路径时，用它代替固定的 sleep
    #[doc(hidden)]
    pub fn raster_workers_idle(&self) -> bool {
        self.glyphs.workers_idle()
    }

    /// app 收到 `WindowEvent::Occluded` 时告诉渲染器。被遮挡期间 `next_wakeup` 返回 None，
    /// 动画不再唤醒事件循环；恢复后 app 请求一帧即可。
    pub fn set_occluded(&mut self, occluded: bool) {
        self.hidden = occluded;
    }

    pub fn resize(&mut self, size: (u32, u32)) -> GridSize {
        if size != self.size {
            self.size = size;
            match &mut self.target {
                Target::Surface { surface, config } => {
                    config.width = size.0.max(1);
                    config.height = size.1.max(1);
                    configure_surface(surface, &self.ctx, config);
                    self.configures += 1;
                    #[cfg(target_vendor = "apple")]
                    {
                        crate::gpu::layer::with_layer(surface, |l| {
                            crate::gpu::layer::set_resizing(l, true)
                        });
                        // 同步期里一帧都没画时（窗口被遮挡），过期后 begin_frame 也要把它关掉
                        self.present_sync = true;
                        self.resize_sync_until = Some(Instant::now() + crate::RESIZE_SYNC);
                    }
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
            let font = self.cfg.font.clone();
            self.reload_fonts(font, scale)?;
            // sotty.h 的约定：sublayer 的 contentsScale 在宿主告诉我们 scale 的这次调用里改
            self.place_chrome(true, Instant::now());
        }
        Ok(self.grid_size())
    }

    /// 字号热切换（Cmd +/-）
    pub fn set_font_size(&mut self, size_pt: f32) -> anyhow::Result<GridSize> {
        if size_pt != self.cfg.font.size_pt {
            let font = FontConfig {
                size_pt,
                ..self.cfg.font.clone()
            };
            self.reload_fonts(font, self.scale)?;
        }
        Ok(self.grid_size())
    }

    /// 当前的字体配置
    pub fn font_config(&self) -> &FontConfig {
        &self.cfg.font
    }

    /// 换字体配置（family、字号、回退列表等任意一项），配置文件热重载用。和当前配置相同时什么都不做；
    /// 失败时 Renderer 保持原样。网格尺寸变了，app 要按自己的布局用 `grid_size_for` 重新算、
    /// resize 各个内核。`missing_fonts` 随之更新。
    pub fn set_font(&mut self, font: FontConfig) -> anyhow::Result<()> {
        if font != self.cfg.font {
            self.reload_fonts(font, self.scale)?;
        }
        Ok(())
    }

    /// 先用新的字体配置和 scale 建字体，成功了才提交；失败时 Renderer 保持原样（审查 #10）。
    /// UI 文字跟着换字体（tab 标题的等宽字体和回退列表）
    fn reload_fonts(&mut self, font: FontConfig, scale: f64) -> anyhow::Result<()> {
        let fonts = Arc::new(PlatformFonts::new(&font, scale)?);
        self.ui_text.set_fonts(&font.family, &font.fallback);
        self.cfg.font = font;
        self.scale = scale;
        self.ui_scale
            .store((scale as f32).to_bits(), Ordering::Relaxed);
        self.glyphs = Glyphs::new(
            &self.ctx.device,
            fonts,
            self.cfg.glyphs.clone(),
            self.waker.clone(),
        );
        warm_ascii(&mut self.glyphs);
        self.bind_group =
            Self::make_bind_group(&self.ctx.device, &self.layout, &self.globals, &self.glyphs);
        if let Some(c) = &mut self.chrome {
            c.bind_group =
                Self::make_bind_group(&self.ctx.device, &self.layout, &c.globals, &self.glyphs);
        }
        self.generation += 1;
        Ok(())
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    /// 整窗一个 pane、没有 UI 时的简写
    ///
    /// 同步输出中（sync_held）也照常出帧，画的是快照里现有的内容：如果这时跳过不画，切 tab 后
    /// 屏幕上会留着上一个 tab 的画面。
    pub fn render(&mut self, pane: &mut PaneView, snap: &mut RenderSnapshot) -> FrameOutcome {
        let rect = self.window_rect();
        let mut frame = self.begin_frame();
        frame.pane(pane, snap, rect);
        frame.present()
    }

    pub fn begin_frame(&mut self) -> Frame<'_> {
        self.begin_frame_at(Instant::now())
    }

    /// 时钟由调用方传入，golden 测试用它固定 spinner 的相位
    pub fn begin_frame_at(&mut self, now: Instant) -> Frame<'_> {
        self.begin_frame_on_at(Layer::Grid, now)
    }

    /// 在 `layer` 上画一帧。chrome 层只画 UI（[`Frame::ui`]），清成全透明再画，透明的地方露出
    /// 网格层。没加 chrome 层时不能画 `Layer::Chrome`（panic）
    pub fn begin_frame_on(&mut self, layer: Layer) -> Frame<'_> {
        self.begin_frame_on_at(layer, Instant::now())
    }

    pub fn begin_frame_on_at(&mut self, layer: Layer, now: Instant) -> Frame<'_> {
        assert!(
            layer == Layer::Grid || self.chrome.is_some(),
            "没加 chrome 层（add_chrome_layer）"
        );
        self.forget_dropped_lists();
        if self.ctx.health.is_lost() {
            return Frame {
                r: self,
                layer,
                encoder: None,
                draws: Vec::new(),
                first_bg: None,
                panes: 0,
                stats: PaneStats::default(),
                now,
                animating: false,
                incomplete: false,
                image_instances: Vec::new(),
                fills: Vec::new(),
                lost: true,
            };
        }
        // 改尺寸停下来一会儿、宿主也不要同步时切回异步 present
        if let Some(t) = self.resize_sync_until
            && now >= t
        {
            self.resize_sync_until = None;
        }
        // 两层一起开关：同步期里同一次主线程调用画的两层在同一个事务里上屏
        let sync = self.resize_sync_until.is_some() || self.transaction_present;
        #[cfg(target_vendor = "apple")]
        {
            let chrome = self
                .chrome
                .as_mut()
                .map(|c| (&c.target, &mut c.present_sync));
            for (target, on) in [(&self.target, &mut self.present_sync)]
                .into_iter()
                .chain(chrome)
            {
                if sync != *on
                    && let Target::Surface { surface, .. } = target
                {
                    crate::gpu::layer::with_layer(surface, |l| {
                        crate::gpu::layer::set_resizing(l, sync)
                    });
                }
                *on = sync;
            }
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            self.present_sync = sync;
        }
        self.glyphs.begin_frame();
        // chrome 层不画图片：它的帧不算进图片缓存的帧数，不然 spinner 转着时网格层的图片会被当成
        // 很久没用而淘汰
        if layer == Layer::Grid {
            self.images.begin_frame(&self.ctx.device, &self.ctx.queue);
        }
        self.frame_no += 1;
        let encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        Frame {
            r: self,
            layer,
            encoder: Some(encoder),
            draws: Vec::new(),
            first_bg: None,
            panes: 0,
            stats: PaneStats::default(),
            now,
            animating: false,
            incomplete: false,
            image_instances: Vec::new(),
            fills: Vec::new(),
            lost: false,
        }
    }

    fn target_size(&self) -> (u32, u32) {
        (self.size.0.max(1), self.size.1.max(1))
    }

    /// 离屏模式下读回最近一帧，返回 RGBA8（测试和截图用）。GPU 60 s 内没交回结果时 panic，
    /// 免得测试 CPU 为 0 地一直挂着。
    pub fn read_offscreen(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.read_offscreen_of(Layer::Grid)
    }

    /// 同 [`Renderer::read_offscreen`]，读 `layer` 那一层。chrome 层读它的矩形
    /// （[`Renderer::chrome_rect_px`]）那么大，从纹理左上角起，没加时为 None
    pub fn read_offscreen_of(&self, layer: Layer) -> Option<(u32, u32, Vec<u8>)> {
        let read = match layer {
            Layer::Grid => self.read_texture(&self.target, None, READBACK_TIMEOUT),
            Layer::Chrome => {
                let c = self.chrome.as_ref()?;
                let size = (c.px[2].max(1) as u32, c.px[3].max(1) as u32);
                self.read_texture(&c.target, Some(size), READBACK_TIMEOUT)
            }
        };
        read.unwrap_or_else(|ReadbackTimeout| {
            panic!("读回离屏画面 {READBACK_TIMEOUT:?} 内没有完成")
        })
    }

    /// 同 [`Renderer::read_offscreen`]，最多等 `limit`：到时还没读回来（GPU 卡住）返回 None，不
    /// panic。拖动缩略图在后台线程上用。
    pub fn read_offscreen_within(&self, limit: Duration) -> Option<(u32, u32, Vec<u8>)> {
        match self.read_texture(&self.target, None, limit) {
            Ok(None) => {
                log::debug!("offscreen readback: no frame (device lost or not offscreen)");
                None
            }
            Ok(read) => read,
            Err(ReadbackTimeout) => {
                log::debug!("offscreen readback: GPU did not finish within {limit:?}");
                None
            }
        }
    }

    /// 读 chrome 层整张纹理（[`Renderer::chrome_drawable_px`] 那么大，包括矩形外面透明的部分），
    /// 没加时为 None（测试用）
    #[doc(hidden)]
    pub fn read_chrome_drawable(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.read_texture(&self.chrome.as_ref()?.target, None, READBACK_TIMEOUT)
            .unwrap_or_else(|ReadbackTimeout| {
                panic!("读回离屏画面 {READBACK_TIMEOUT:?} 内没有完成")
            })
    }

    /// 读回离屏纹理左上角 `size` 那么大（None 是整张），最多等 `limit`。等法是轮询：map_async 的
    /// 回调置位，这边 `poll(Poll)` 查一次、没好就睡 1 ms。不用 `poll(Wait)`：【读源码，wgpu-core
    /// 30.0.1，sotty-b1】`Device::poll` 等待期间一直拿着 snatchable 的读锁（device/resource.rs:797），
    /// present 要写锁（present.rs:340、399），缩略图线程和窗口共用一个 device 时，主线程的 present
    /// 会被挡住整个等待。轮询每次只拿一下。
    fn read_texture(
        &self,
        target: &Target,
        size: Option<(u32, u32)>,
        limit: Duration,
    ) -> Result<Option<(u32, u32, Vec<u8>)>, ReadbackTimeout> {
        let Target::Offscreen { texture } = target else {
            return Ok(None);
        };
        if self.ctx.health.is_lost() {
            return Ok(None);
        }
        let (w, h) = size.unwrap_or((texture.width(), texture.height()));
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
        self.ctx.submit([enc.finish()]);
        // 映射失败（设备丢了）时回调照样来，下面的 get_mapped_range 返回 Err，这里不用管。
        let mapped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = mapped.clone();
        buf.map_async(wgpu::MapMode::Read, .., move |_| {
            #[cfg(test)]
            if READBACK_STALLS.get() {
                return;
            }
            done.store(true, Ordering::Release);
        });
        // 带超时：GPU 迟迟不交回结果时不能让调用方（测试、压测）无限期等下去、CPU 为 0 地挂着。
        // sotty-app 的测试有一次 CPU 为 0 地卡了 27 分钟，原因没查清，【推断】两种都可能：GPU 不交回
        // 结果（这里的超时管这种），或者进程卡在 dyld（sotty-shell 有一次卡在 `_dyld_start`，超时管不到）
        let deadline = Instant::now() + limit;
        loop {
            let _ = device.poll(wgpu::PollType::Poll);
            if mapped.load(Ordering::Acquire) {
                break;
            }
            if self.ctx.health.is_lost() {
                return Ok(None);
            }
            if Instant::now() >= deadline {
                return Err(ReadbackTimeout);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let Ok(data) = buf.get_mapped_range(..) else {
            return Ok(None);
        };
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for p in data[(y * bpr) as usize..(y * bpr + w * 4) as usize]
                .as_chunks::<4>()
                .0
            {
                rgba.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            }
        }
        Ok(Some((w, h, rgba)))
    }
}

impl Frame<'_> {
    /// 吸收快照、建实例、上传 GPU，并清掉 `snap.damage`。`rect` 是逻辑像素，网格画在它里面（加 padding）。
    ///
    /// 背景和清屏色不同的 pane 会先用自己的背景色填满 `rect`，所以在它之前画的 UI 不能和 `rect` 重叠，
    /// 否则会被盖掉。
    pub fn pane(
        &mut self,
        pane: &mut PaneView,
        snap: &mut RenderSnapshot,
        rect: Rect,
    ) -> PaneStats {
        debug_assert_eq!(self.layer, Layer::Grid, "pane 只画在网格层");
        if self.lost {
            return PaneStats::default();
        }
        let r = &mut *self.r;
        // pane 挪到了别的窗口（每个窗口一个渲染器）：缓冲是别的 device 建的，实例指着别的图集。
        pane.adopt(r.id);
        let s = r.scale as f32;
        let (x0, y0) = ((rect.x * s).round(), (rect.y * s).round());
        let (x1, y1) = (
            ((rect.x + rect.w) * s).round(),
            ((rect.y + rect.h) * s).round(),
        );
        let (tw, th) = r.target_size();
        let clamp = |v: f32, max: u32| (v.max(0.0) as u32).min(max);
        let scissor = [
            clamp(x0, tw),
            clamp(y0, th),
            clamp(x1, tw).saturating_sub(clamp(x0, tw)),
            clamp(y1, th).saturating_sub(clamp(y0, th)),
        ];
        let mut stats = PaneStats::default();
        let held = pane.spare();
        let spare = r.grid_spare(rect, held);
        // 停住的方向记着开始停时的：放不下时只是这一帧夹住，空出来了回到原处。
        pane.set_spare(std::array::from_fn(|axis| match held {
            Some(held) if r.grid_hold[axis] => held[axis],
            _ => spare[axis],
        }));
        let origin = r.grid_origin_px(rect, spare);
        // 同步输出中内核没写快照，平时不用动；但如果图集页被淘汰过（别的 pane 干的）、或者度量和位置变了，
        // 已有的实例会画错字（复查 #3）；还没有实例时（刚建、刚换了渲染器）不建就是一片空白。这时用快照里现有的行整屏重建。快照里残留的 damage（同步开始前
        // 没吸收的滚动）也在这次吸收掉，要清掉，否则同步结束后同一次滚动会再用一次，行就错位了。
        // 内核在同步期间不碰快照，所以这里清掉的不会有同步期间的变化。
        let stale = pane.is_stale(
            r.glyphs.atlas_epoch(),
            r.generation,
            origin,
            r.glyphs.ready_seq(),
            snap.rows_count > 0,
        );
        if !snap.sync_held || stale {
            let metrics = r.cell_metrics();
            let mut build = BuildCtx {
                glyphs: &mut r.glyphs,
                metrics,
                origin,
                focused: r.focused,
                generation: r.generation,
                min_contrast: r.cfg.minimum_contrast,
                bold_is_bright: r.cfg.bold_is_bright,
                link: r.cfg.theme.terminal.link,
            };
            stats = pane.update(snap, &mut build);
            snap.damage.clear();
            let encoder = self.encoder.as_mut().expect("设备没丢时一定有 encoder");
            stats.upload_bytes = pane.upload(
                &r.ctx.device,
                &mut r.belt,
                encoder,
                &r.ctx.health,
                &r.row_layout,
            );
        }
        // 查找高亮按现在画着的选区、光标建，同步输出期间也跟着 app 变
        let find_colors = [r.cfg.theme.ui.find_match, r.cfg.theme.ui.find_current];
        let metrics = r.cell_metrics();
        let encoder = self.encoder.as_mut().expect("设备没丢时一定有 encoder");
        stats.upload_bytes += pane.upload_find(
            find_colors,
            metrics,
            &r.ctx.device,
            &mut r.belt,
            encoder,
            &r.ctx.health,
        );
        // 这个 pane 本帧要画，它引用的页本帧不能被后面的 pane 或 UI 淘汰（审查 #1）
        r.glyphs.touch_pages(pane.page_mask());
        // 默认背景的格子不画实例，露出来的是清屏色。清屏色要到 present 才定（只有一个 pane 时是它的
        // 背景，多个时是主题背景），所以背景不是主题背景的 pane（程序用 OSC 11 改过）记一个底色矩形，
        // present 时只画和清屏色不同的。常见的单 pane、主题背景不记，这一帧不为底色分配
        let bg = CellColors::new(&snap.palette, snap.reverse_video, 1.0, false).default_bg();
        self.first_bg.get_or_insert(bg);
        self.panes += 1;
        if bg != r.cfg.theme.terminal.bg && scissor[2] > 0 && scissor[3] > 0 {
            self.draws.push(Draw::Fill(self.fills.len() as u32));
            // 底色也是默认背景，跟着 background_opacity 透明（颜色直通，shader 里预乘）
            let a = (r.background_alpha() * 255.0).round() as u8;
            let rect = ui_draw::solid_px(scissor.map(|v| v as f32), [bg.r, bg.g, bg.b, a]);
            self.fills.push((rect, Some(bg)));
        }
        // 图片实例每帧按快照重算（摆放很少）；纹理还没就绪的这一帧先不画，解码线程完成时会叫醒 app
        let mut images: [Vec<(wgpu::BindGroup, u32)>; 3] = Default::default();
        let metrics = r.cell_metrics();
        for p in &snap.images {
            let Some((bind, size)) = r.images.lookup(p) else {
                continue;
            };
            if let Some(inst) = ImageInstance::place(p, size, origin, metrics) {
                images[p.layer as usize].push((bind, self.image_instances.len() as u32));
                self.image_instances.push(inst);
            }
        }
        let image_scissor = {
            let gx1 = origin[0] + snap.cols as f32 * metrics.cell_w as f32;
            let gy1 = origin[1] + snap.rows_count as f32 * metrics.cell_h as f32;
            let (ix0, iy0) = (
                clamp(origin[0], tw).max(scissor[0]),
                clamp(origin[1], th).max(scissor[1]),
            );
            let ix1 = clamp(gx1, tw).min(scissor[0] + scissor[2]);
            let iy1 = clamp(gy1, th).min(scissor[1] + scissor[3]);
            [ix0, iy0, ix1.saturating_sub(ix0), iy1.saturating_sub(iy0)]
        };
        #[cfg(feature = "gpu-timing")]
        let grid = pane.draw_info().map(|grid| self.r.probe_grid(pane, grid));
        #[cfg(not(feature = "gpu-timing"))]
        let grid = pane.draw_info();
        if let Some(grid) = grid {
            self.draws.push(Draw::Grid {
                grid,
                scissor,
                images,
                image_scissor,
            });
        }
        self.stats.add(stats);
        stats
    }

    /// 把 `rect`（逻辑 pt）这块挖成全透明（0, 0, 0, 0），不混合，露出 Metal 层下面的东西。
    /// 按调用顺序和 pane、UI 排在一起，之后画的 UI 照常叠在上面。只在 `see_through` 或不透明度小于 1
    /// 时有用；surface 是 Opaque 时（包括平台不支持透明、退回 Opaque）什么也不做
    pub fn clear_rect(&mut self, rect: crate::ui::Rect) {
        debug_assert_eq!(self.layer, Layer::Grid, "chrome 层本来就清成透明");
        if self.lost || !self.r.shows_alpha() {
            return;
        }
        let s = self.r.scale as f32;
        let px = [rect.x * s, rect.y * s, rect.w * s, rect.h * s];
        self.draws.push(Draw::Fill(self.fills.len() as u32));
        self.fills.push((ui_draw::solid_px(px, [0, 0, 0, 0]), None));
    }

    /// 画 UI 图层（在之前的 pane 之上）。主体没变就复用上次的 GPU 数据，动画区每帧按时钟重建。
    pub fn ui(&mut self, list: &mut UiList) {
        if self.lost {
            return;
        }
        let r = &mut *self.r;
        let mut cache = r.ui_caches.remove(&list.id).unwrap_or_default();
        // 图集代际也是键的一部分：页被淘汰过，缓存的实例可能还指着旧页
        let key = (
            list.id,
            list.sync_generation(),
            r.generation,
            r.glyphs.atlas_epoch(),
        );
        let base = list.base_cmds();
        let scale = r.scale as f32;
        cache.last_frame = r.frame_no;
        if cache.key != Some(key) {
            cache.scratch.clear();
            cache.base_glyphs.clear();
            cache.base_images.clear();
            let mut ctx = ui_draw::BuildCtx {
                glyphs: &mut r.glyphs,
                text: &r.ui_text,
                scale,
                phase: 0.0,
            };
            let complete = ui_draw::build(
                base,
                &mut ctx,
                &mut cache.scratch,
                &mut cache.base_glyphs,
                &mut cache.base_images,
            );
            cache
                .base
                .upload(&r.ctx.device, &r.ctx.queue, &cache.scratch);
            // 有字形这一帧放不进图集：不记键，下一帧重建，不会永久缺字（审查 #7）
            cache.key = complete.then_some(key);
            if !complete {
                self.incomplete = true;
            }
        } else {
            // 复用缓存的实例：它们引用的字形所在的页本帧不能被淘汰
            for g in &cache.base_glyphs {
                r.glyphs.touch(g);
            }
        }
        let animated = list.animated_cmds();
        if animated.is_empty() {
            cache.animated.len = 0;
        } else {
            let step = (self.now.saturating_duration_since(r.epoch).as_secs_f64()
                * SPINNER_FPS as f64)
                .floor() as u64;
            // 每秒一圈
            let phase = (step % SPINNER_FPS as u64) as f32 / SPINNER_FPS as f32;
            cache.scratch.clear();
            let mut used = Vec::new();
            let mut ctx = ui_draw::BuildCtx {
                glyphs: &mut r.glyphs,
                text: &r.ui_text,
                scale,
                phase,
            };
            // 动画区没有图（`Animated` 不能加图）
            let mut images = Vec::new();
            if !ui_draw::build(
                animated,
                &mut ctx,
                &mut cache.scratch,
                &mut used,
                &mut images,
            ) {
                self.incomplete = true;
            }
            cache
                .animated
                .upload(&r.ctx.device, &r.ctx.queue, &cache.scratch);
            self.animating = true;
        }
        for (draw, images) in [
            (cache.base.draw(), cache.base_images.clone()),
            (cache.animated.draw(), Vec::new()),
        ] {
            if let Some((buffer, count)) = draw {
                self.draws.push(Draw::Ui {
                    buffer,
                    count,
                    images,
                });
            }
        }
        r.ui_caches.insert(list.id, cache);
    }

    /// 上传本帧的新字形，acquire 并 present。
    pub fn present(mut self) -> FrameOutcome {
        if self.lost {
            // 正常 present 才更新这两个时间，跳过的帧不清的话会一直停在过去
            match (self.layer, self.r.chrome.as_mut()) {
                (Layer::Chrome, Some(c)) => {
                    c.anim_deadline = None;
                    c.backoff.until = None;
                }
                _ => {
                    self.r.anim_deadline = None;
                    self.r.backoff.until = None;
                }
            }
            return FrameOutcome::Skipped(SkipReason::DeviceLost);
        }
        let encoder = self.encoder.take().expect("present 只调用一次");
        let r = &mut *self.r;
        let mut encoder = encoder;
        r.finish_glyphs(&mut encoder);
        let anim_deadline = self.animating.then(|| {
            let step = Duration::from_secs_f64(1.0 / SPINNER_FPS as f64);
            let elapsed = self.now.saturating_duration_since(r.epoch);
            let n = (elapsed.as_secs_f64() / step.as_secs_f64()).floor() as u32 + 1;
            r.epoch + step * n
        });
        // 帧缓冲存预乘 alpha：默认背景透明时颜色也乘上 alpha（见 `transparent_alpha_mode`）
        let alpha = r.background_alpha() as f64;
        let grid_size = r.target_size();
        let fill_bg;
        let clear;
        let (target, backoff, bind_group, (tw, th)) = match self.layer {
            Layer::Grid => {
                r.anim_deadline = anim_deadline;
                // 只有一个 pane 时用它的背景（和以前一样）；多个 pane 时用主题背景，不随绘制顺序变，
                // 分隔线下面和窗口边缘露出的也是主题色（orchestrator 定）。没有 pane 时沿用上一帧的
                let bg = match (self.panes, self.first_bg) {
                    (1, Some(bg)) => bg,
                    (0, _) | (_, None) => r.last_clear,
                    _ => r.cfg.theme.terminal.bg,
                };
                r.last_clear = bg;
                fill_bg = bg;
                clear = wgpu::Color {
                    r: bg.r as f64 / 255.0 * alpha,
                    g: bg.g as f64 / 255.0 * alpha,
                    b: bg.b as f64 / 255.0 * alpha,
                    a: alpha,
                };
                (&mut r.target, &mut r.backoff, &r.bind_group, grid_size)
            }
            Layer::Chrome => {
                let c = r.chrome.as_mut().expect("begin_frame_on 查过");
                c.anim_deadline = anim_deadline;
                // 清成全透明：Core Animation 把这一层叠在网格层上，预乘 alpha 的叠加满足结合律，
                // 和在网格层里接着画结果一样
                fill_bg = r.last_clear;
                clear = wgpu::Color::TRANSPARENT;
                let size = (c.px[2].max(1) as u32, c.px[3].max(1) as u32);
                (&mut c.target, &mut c.backoff, &c.bind_group, size)
            }
        };
        let device = &r.ctx.device;

        // acquire 放在最后，CPU 的工作和等 drawable 重叠（§7.3）
        let (frame, view) = match target {
            Target::Surface { .. } if !backoff.allow(self.now) => {
                // 退避期内不去 acquire：每次超时会阻塞约 1 s（复查 #5）。用单独的原因，
                // app 不要把它再算成一次失败，否则两层退避叠在一起
                r.ctx.submit([encoder.finish()]);
                return FrameOutcome::Skipped(SkipReason::Backoff);
            }
            Target::Surface { surface, config } => {
                let configures = &mut r.configures;
                let grid = self.layer == Layer::Grid;
                let got = acquire_with_retry(
                    || match surface.get_current_texture() {
                        wgpu::CurrentSurfaceTexture::Success(t)
                        | wgpu::CurrentSurfaceTexture::Suboptimal(t) => Acquired::Texture(t),
                        wgpu::CurrentSurfaceTexture::Occluded => Acquired::Occluded,
                        wgpu::CurrentSurfaceTexture::Timeout => Acquired::Timeout,
                        _ => Acquired::Invalid,
                    },
                    || {
                        configure_surface(surface, &r.ctx, config);
                        if grid {
                            *configures += 1;
                        }
                    },
                );
                match got {
                    Ok(t) => {
                        let view = t.texture.create_view(&Default::default());
                        (Some(t), view)
                    }
                    Err(reason) => {
                        // 字形上传已经录进 encoder，照样提交；快照在 pane() 里已经吸收了
                        r.ctx.submit([encoder.finish()]);
                        r.occluded = reason == SkipReason::Occluded;
                        // 遮挡时等 Occluded(false) 再画；超时或重新 configure 后仍失败：第一次请 app 再要一帧，
                        // 连续失败就退避，等 next_wakeup 给出的时间再试（审查 #6、复查 #5）
                        return match reason {
                            SkipReason::Occluded => FrameOutcome::Skipped(reason),
                            _ if backoff.on_failure(self.now) => {
                                FrameOutcome::NeedsRedraw(self.stats)
                            }
                            _ => FrameOutcome::Skipped(reason),
                        };
                    }
                }
            }
            Target::Offscreen { texture } => (None, texture.create_view(&Default::default())),
        };
        r.occluded = false;
        backoff.on_success();
        let image_buffer = (!self.image_instances.is_empty()).then(|| {
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("image instances"),
                size: std::mem::size_of_val(self.image_instances.as_slice()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            r.ctx
                .queue
                .write_buffer(&buf, 0, bytemuck::cast_slice(&self.image_instances));
            buf
        });
        let fill_buffer = self
            .fills
            .iter()
            .any(|(_, bg)| *bg != Some(fill_bg))
            .then(|| {
                let rects: Vec<UiInstance> = self.fills.iter().map(|(rect, _)| *rect).collect();
                r.fills.upload(device, &r.ctx.queue, &rects);
                r.fills.draw().expect("刚上传过").0
            });
        let fill_pipeline = match &r.fill_pipeline {
            Some(p) if alpha < 1.0 => p,
            _ => &r.ui_pipeline,
        };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("frame pass"),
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
                #[cfg(feature = "gpu-timing")]
                timestamp_writes: r.timing.as_ref().and_then(|t| t.writes()),
                #[cfg(not(feature = "gpu-timing"))]
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_bind_group(0, bind_group, &[]);
            #[cfg(feature = "gpu-timing")]
            let segments = r.probe.segments;
            for draw in &self.draws {
                match draw {
                    Draw::Grid {
                        grid,
                        scissor,
                        images,
                        image_scissor: is,
                    } => {
                        if scissor[2] == 0 || scissor[3] == 0 {
                            continue;
                        }
                        // 图片 → 背景 → 图片 → 文字 → 图片 → 浮层（光标），按 ImageLayer 插在网格各段之间
                        let draw_images =
                            |pass: &mut wgpu::RenderPass<'_>, layer: &[(wgpu::BindGroup, u32)]| {
                                let Some(buf) = image_buffer.as_ref().filter(|_| !layer.is_empty())
                                else {
                                    return;
                                };
                                if is[2] == 0 || is[3] == 0 {
                                    return;
                                }
                                pass.set_scissor_rect(is[0], is[1], is[2], is[3]);
                                pass.set_pipeline(&r.image_pipeline);
                                pass.set_vertex_buffer(0, buf.slice(..));
                                for (bind, i) in layer {
                                    pass.set_bind_group(1, bind, &[]);
                                    pass.draw(0..4, *i..*i + 1);
                                }
                            };
                        let draw_grid =
                            |pass: &mut wgpu::RenderPass<'_>, ranges: &[std::ops::Range<u32>]| {
                                pass.set_scissor_rect(
                                    scissor[0], scissor[1], scissor[2], scissor[3],
                                );
                                pass.set_pipeline(&r.pipeline);
                                pass.set_bind_group(1, &grid.rows, &[]);
                                pass.set_vertex_buffer(0, grid.buffer.slice(..));
                                for range in ranges {
                                    pass.draw(0..4, range.clone());
                                }
                            };
                        #[cfg(feature = "gpu-timing")]
                        let (bg, text): (&[_], &[_]) = match segments {
                            crate::gpu_timing::Segments::All => {
                                (std::slice::from_ref(&grid.bg), &grid.text)
                            }
                            crate::gpu_timing::Segments::Bg => {
                                (std::slice::from_ref(&grid.bg), &[])
                            }
                            crate::gpu_timing::Segments::Text => (&[], &grid.text),
                        };
                        #[cfg(not(feature = "gpu-timing"))]
                        let (bg, text) = (std::slice::from_ref(&grid.bg), &grid.text);
                        draw_images(&mut pass, &images[0]);
                        draw_grid(&mut pass, bg);
                        // 查找高亮：背景之后、字形之前，管线和行槽还是 draw_grid 设的
                        if let Some((buf, range)) = grid.find.as_ref().filter(|_| !bg.is_empty()) {
                            pass.set_vertex_buffer(0, buf.slice(..));
                            pass.draw(0..4, range.clone());
                        }
                        draw_images(&mut pass, &images[1]);
                        draw_grid(&mut pass, text);
                        draw_images(&mut pass, &images[2]);
                        draw_grid(&mut pass, std::slice::from_ref(&grid.overlay));
                    }
                    Draw::Fill(i) => {
                        let pipeline = match self.fills[*i as usize].1 {
                            Some(bg) if bg == fill_bg => continue,
                            Some(_) => fill_pipeline,
                            None => r.fill_pipeline.as_ref().expect("clear_rect 只在建好时记"),
                        };
                        let buffer = fill_buffer.as_ref().expect("有和清屏色不同的底色就上传过");
                        pass.set_pipeline(pipeline);
                        pass.set_scissor_rect(0, 0, tw, th);
                        pass.set_bind_group(1, &r.blank_image, &[]);
                        pass.set_vertex_buffer(0, buffer.slice(..));
                        pass.draw(0..4, *i..*i + 1);
                    }
                    Draw::Ui {
                        buffer,
                        count,
                        images,
                    } => {
                        pass.set_pipeline(&r.ui_pipeline);
                        pass.set_scissor_rect(0, 0, tw, th);
                        pass.set_vertex_buffer(0, buffer.slice(..));
                        // 每张图和它前面的实例一段，段前绑上这张图；最后一段没有图
                        let mut start = 0;
                        for (i, bind) in images {
                            pass.set_bind_group(1, bind, &[]);
                            pass.draw(0..4, start..*i + 1);
                            start = *i + 1;
                        }
                        if start < *count {
                            pass.set_bind_group(1, &r.blank_image, &[]);
                            pass.draw(0..4, start..*count);
                        }
                    }
                }
            }
        }
        #[cfg(feature = "gpu-timing")]
        if let Some(t) = r.timing.as_mut() {
            t.recorded();
        }
        r.ctx.submit([encoder.finish()]);
        if let Some(frame) = frame {
            r.ctx.queue.present(frame);
        }
        // 很久没画过的 UiList 释放它的 GPU 缓冲（审查 #8）
        let frame_no = r.frame_no;
        r.ui_caches
            .retain(|_, c| frame_no.saturating_sub(c.last_frame) < UI_CACHE_TTL);
        if self.layer == Layer::Grid {
            r.images.end_frame();
        }
        if r.glyphs.has_backlog() || self.incomplete {
            FrameOutcome::NeedsRedraw(self.stats)
        } else {
            FrameOutcome::Presented(self.stats)
        }
    }
}

fn globals_buffer(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("globals"),
        size: std::mem::size_of::<Globals>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// acquire 连续失败（超时、surface 失效）时的退避：第一次失败请 app 立刻重画，
/// 之后从 250 ms 起每次翻倍、最多 2 s，退避期内不去 acquire
#[derive(Default, Debug)]
struct Backoff {
    streak: u32,
    until: Option<Instant>,
}

impl Backoff {
    const FIRST: Duration = Duration::from_millis(250);
    const MAX: Duration = Duration::from_secs(2);

    fn allow(&self, now: Instant) -> bool {
        self.until.is_none_or(|t| now >= t)
    }

    /// 记一次失败；返回 true 表示马上重试（请 app 再要一帧）
    fn on_failure(&mut self, now: Instant) -> bool {
        self.streak += 1;
        if self.streak == 1 {
            return true;
        }
        let wait = (Self::FIRST * 2u32.saturating_pow(self.streak - 2)).min(Self::MAX);
        self.until = Some(now + wait);
        false
    }

    fn on_success(&mut self) {
        self.streak = 0;
        self.until = None;
    }
}

enum Acquired<T> {
    Texture(T),
    Occluded,
    Timeout,
    /// Outdated 或 Lost：surface 要重新 configure
    Invalid,
}

/// 取 drawable；surface 失效时重新 configure 再试一次（§7.3）
/// 新的字形缓存先同步画好 ASCII（`Glyphs::warm_ascii`），记一下耗时
fn warm_ascii(glyphs: &mut Glyphs<PlatformFonts>) {
    let t = Instant::now();
    glyphs.warm_ascii();
    log::debug!("预热 ASCII 字形用了 {:?}", t.elapsed());
}

fn acquire_with_retry<T>(
    mut get: impl FnMut() -> Acquired<T>,
    mut reconfigure: impl FnMut(),
) -> Result<T, SkipReason> {
    for attempt in 0..2 {
        match get() {
            Acquired::Texture(t) => return Ok(t),
            Acquired::Occluded => return Err(SkipReason::Occluded),
            Acquired::Timeout => return Err(SkipReason::Timeout),
            Acquired::Invalid => {
                reconfigure();
                if attempt == 1 {
                    break;
                }
            }
        }
    }
    Err(SkipReason::Reconfigured)
}

impl Drop for Frame<'_> {
    /// 没调用 present 就丢弃：快照已经在 `pane` 里吸收了，这里把录好的字形上传提交掉，下一帧照常画
    fn drop(&mut self) {
        if let Some(mut encoder) = self.encoder.take() {
            self.r.finish_glyphs(&mut encoder);
            self.r.ctx.submit([encoder.finish()]);
        }
    }
}

/// render-bench 的 GPU 计时和空槽对照，见 gpu_timing.rs
#[cfg(feature = "gpu-timing")]
impl Renderer {
    /// 设定画哪几段、要不要挤掉空槽，并打开整帧 pass 的时间戳。设备不支持时间戳时返回 false（这时
    /// 段和空槽的设定照样生效，只是读不到时间）。
    pub fn set_gpu_probe(&mut self, probe: crate::gpu_timing::Probe) -> bool {
        self.probe = probe;
        if self.timing.is_none() {
            self.timing = crate::gpu_timing::Timing::new(&self.ctx.device);
        }
        self.timing.is_some()
    }

    /// 上一次 `present` 的整帧 pass 在 GPU 上用的毫秒数（会等 GPU 做完）。
    pub fn last_pass_gpu_ms(&mut self) -> Option<f64> {
        let ctx = self.ctx.clone();
        self.timing.as_mut()?.read(&ctx)
    }

    /// `compact` 时把网格换成挤掉空槽的一份（每帧新建缓冲，只看 GPU 时间时用）
    fn probe_grid(&self, pane: &PaneView, grid: crate::grid::GridDraw) -> crate::grid::GridDraw {
        use wgpu::util::DeviceExt;
        if !self.probe.compact {
            return grid;
        }
        let (instances, bg, text) = pane.compacted();
        let c = pane.slot_counts();
        debug_assert_eq!(
            (bg as usize, text as usize),
            (c.bg - c.bg_empty, c.text - c.text_empty),
            "空槽要挤干净，非空的一个不少"
        );
        let buffer = self
            .ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("compacted pane instances"),
                contents: bytemuck::cast_slice(&instances),
                usage: wgpu::BufferUsages::VERTEX,
            });
        crate::grid::GridDraw {
            buffer,
            rows: grid.rows,
            bg: 0..bg,
            find: grid.find,
            text: std::iter::once(bg..bg + text).collect(),
            overlay: bg + text..instances.len() as u32,
        }
    }
}

impl Renderer {
    /// 把本帧的新字形录进 encoder；图集扩层要重建 bind group，页被淘汰要在下一帧整屏重建
    fn finish_glyphs(&mut self, encoder: &mut wgpu::CommandEncoder) {
        // pane 的上传都在 present 之前录完了；这个 encoder 提交以后暂存块自动回收
        self.belt.finish_and_recall_on_submit(encoder);
        let glyph_frame = self.glyphs.end_frame(&self.ctx.device, encoder);
        if glyph_frame.textures_changed {
            self.bind_group =
                Self::make_bind_group(&self.ctx.device, &self.layout, &self.globals, &self.glyphs);
        }
        if glyph_frame.upload_failed {
            self.ctx.health.record_map_failure("字形的 staging buffer");
        }
        let _ = glyph_frame.evicted;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 一定是 Opaque；小于 1 时按能力选，优先 PreMultiplied，macOS 上接受 PostMultiplied
    /// （Core Animation 按预乘合成），都没有时退回 Opaque
    #[test]
    fn alpha_mode_follows_opacity_and_capabilities() {
        use wgpu::CompositeAlphaMode as M;
        let metal = [M::Opaque, M::PostMultiplied];
        assert_eq!(alpha_mode_for(1.0, false, &metal), M::Opaque);
        let want = if cfg!(target_vendor = "apple") {
            M::PostMultiplied
        } else {
            M::Opaque
        };
        assert_eq!(alpha_mode_for(0.9, false, &metal), want);
        assert_eq!(alpha_mode_for(0.0, false, &metal), want);
        // see_through（§7.6 回到不透明的那一帧）：不透明度是 1 也不能 Opaque
        assert_eq!(alpha_mode_for(1.0, true, &metal), want);
        assert_eq!(alpha_mode_for(0.5, true, &metal), want);
        let both = [M::Opaque, M::PostMultiplied, M::PreMultiplied];
        assert_eq!(alpha_mode_for(0.5, false, &both), M::PreMultiplied);
        assert_eq!(
            alpha_mode_for(0.5, false, &[M::Opaque, M::Inherit]),
            M::Opaque
        );
        // 退回 Opaque 时按 1 画，窗口也保持 opaque
        assert_eq!(effective_alpha(Some(M::Opaque), 0.5), 1.0);
        assert_eq!(effective_alpha(Some(M::PostMultiplied), 0.5), 0.5);
        assert_eq!(effective_alpha(None, 0.3), 0.3);
        // 比 254.5/255 大的都量化成 1，surface 也就是 Opaque
        assert_eq!(
            alpha_mode_for(quantize_opacity(0.999), false, &metal),
            M::Opaque
        );
    }

    /// 画一帧、能读回的小离屏渲染器。
    fn drawn_offscreen() -> Renderer {
        let mut r = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            (64, 64),
            1.0,
            RenderConfig::default(),
            Arc::new(|| {}),
        )
        .unwrap();
        let mut view = PaneView::default();
        let mut snap = RenderSnapshot::default();
        snap.reset(4, 2);
        let mut f = r.begin_frame();
        f.pane(&mut view, &mut snap, Rect::new(0.0, 0.0, 64.0, 64.0));
        f.present();
        r
    }

    /// 有上限的读回：GPU 交回了就照常读到画面；一直不交回（测试开关）时到上限返回 None，不 panic、
    /// 不多等。
    #[test]
    fn a_readback_with_a_limit_gives_up_without_panicking() {
        let r = drawn_offscreen();
        let (w, h, rgba) = r.read_offscreen_within(Duration::from_secs(10)).unwrap();
        assert_eq!((w, h, rgba.len()), (64, 64, 64 * 64 * 4));
        READBACK_STALLS.set(true);
        let t = Instant::now();
        let read = r.read_offscreen_within(Duration::from_millis(50));
        let waited = t.elapsed();
        READBACK_STALLS.set(false);
        assert!(read.is_none());
        assert!(waited >= Duration::from_millis(50), "{waited:?}");
        assert!(waited < Duration::from_secs(2), "{waited:?}");
        // 开关关了照常读到。
        assert!(r.read_offscreen().is_some());
    }

    /// 底色的替换管线在不透明度小于 1 时就建好（构造时或切换时），画帧时不现场编译；1 时不建
    #[test]
    fn fill_pipeline_is_built_before_the_first_translucent_frame() {
        let new = |opacity| {
            Renderer::new_offscreen(
                GpuContext::new().unwrap(),
                (64, 64),
                1.0,
                RenderConfig {
                    background_opacity: opacity,
                    ..Default::default()
                },
                Arc::new(|| {}),
            )
            .unwrap()
        };
        let mut r = new(1.0);
        assert!(r.fill_pipeline.is_none());
        r.set_background_opacity(0.5);
        assert!(r.fill_pipeline.is_some());
        assert!(new(0.8).fill_pipeline.is_some());
        let mut r = new(1.0);
        r.set_see_through(true);
        assert!(r.fill_pipeline.is_some());
    }

    /// 设备丢了以后跳过的帧要清掉 spinner 的 deadline 和退避时间：只有正常 present 才更新它们，
    /// 不清就一直停在过去（`next_wakeup` 另外也直接返回 None，这里单独看字段）
    #[cfg(target_vendor = "apple")]
    #[test]
    fn skipped_frames_after_device_loss_clear_the_deadlines() {
        use crate::gpu::GpuErrorPolicy;
        use crate::ui::{Icon, Rect, Rgba, UiList};
        let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
        let mut r = Renderer::new_offscreen(
            ctx.clone(),
            (64, 64),
            2.0,
            RenderConfig::default(),
            Arc::new(|| {}),
        )
        .unwrap();
        let mut ui = UiList::new(r.text_measurer());
        ui.animated().icon(
            Rect::new(0.0, 0.0, 12.0, 12.0),
            Icon::Spinner,
            Rgba::rgb(80, 160, 255),
        );
        let mut f = r.begin_frame();
        f.ui(&mut ui);
        f.present();
        assert!(r.anim_deadline.is_some());
        r.backoff.until = Some(Instant::now());
        ctx.device.destroy();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ctx.health.is_lost() {
            assert!(Instant::now() < deadline, "10 秒内没有收到设备丢失");
            let _ = ctx.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_millis(100)),
            });
        }
        let mut f = r.begin_frame();
        f.ui(&mut ui);
        assert!(matches!(
            f.present(),
            FrameOutcome::Skipped(SkipReason::DeviceLost)
        ));
        assert_eq!((r.anim_deadline, r.backoff.until), (None, None));
    }

    /// 有 chrome 层时，跳过的帧只清自己那一层的 deadline 和退避时间，另一层的留着。两种先后都试
    #[cfg(target_vendor = "apple")]
    #[test]
    fn skipped_frames_after_device_loss_clear_only_their_layer() {
        use crate::gpu::GpuErrorPolicy;
        use crate::ui::{Icon, Rect, Rgba, UiList};
        // [(网格层 spinner, 网格层退避), (chrome 层 spinner, chrome 层退避)] 有没有设
        let times = |r: &Renderer| {
            let c = r.chrome.as_ref().unwrap();
            [
                (r.anim_deadline.is_some(), r.backoff.until.is_some()),
                (c.anim_deadline.is_some(), c.backoff.until.is_some()),
            ]
        };
        for first in [Layer::Chrome, Layer::Grid] {
            let ctx = GpuContext::with_policy(GpuErrorPolicy::Log).unwrap();
            let mut r = Renderer::new_offscreen(
                ctx.clone(),
                (64, 64),
                2.0,
                RenderConfig::default(),
                Arc::new(|| {}),
            )
            .unwrap();
            r.add_chrome_layer().unwrap();
            r.set_chrome_rect(Rect::new(0.0, 0.0, 20.0, 32.0));
            let mut ui = UiList::new(r.text_measurer());
            ui.animated().icon(
                Rect::new(0.0, 0.0, 12.0, 12.0),
                Icon::Spinner,
                Rgba::rgb(80, 160, 255),
            );
            for layer in [Layer::Grid, Layer::Chrome] {
                let mut f = r.begin_frame_on(layer);
                f.ui(&mut ui);
                assert!(matches!(f.present(), FrameOutcome::Presented(_)));
            }
            let t = Some(Instant::now());
            r.backoff.until = t;
            r.chrome.as_mut().unwrap().backoff.until = t;
            assert_eq!(times(&r), [(true, true); 2]);
            ctx.device.destroy();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !ctx.health.is_lost() {
                assert!(Instant::now() < deadline, "10 秒内没有收到设备丢失");
                let _ = ctx.device.poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: Some(Duration::from_millis(100)),
                });
            }
            let second = match first {
                Layer::Chrome => Layer::Grid,
                Layer::Grid => Layer::Chrome,
            };
            for (layer, want) in [(first, 1), (second, 2)] {
                let mut f = r.begin_frame_on(layer);
                f.ui(&mut ui);
                assert!(matches!(
                    f.present(),
                    FrameOutcome::Skipped(SkipReason::DeviceLost)
                ));
                let cleared = times(&r).iter().filter(|t| **t == (false, false)).count();
                let mine = times(&r)[(layer == Layer::Chrome) as usize];
                assert_eq!(
                    (mine, cleared),
                    ((false, false), want),
                    "先跳过 {first:?}，再 {layer:?}"
                );
            }
        }
    }

    /// 背景是主题背景的 pane 不记底色矩形（单 pane 的常见情况不为底色分配），程序改过背景的才记
    #[cfg(target_vendor = "apple")]
    #[test]
    fn only_panes_off_the_theme_background_record_a_fill() {
        let mut r = Renderer::new_offscreen(
            GpuContext::new().unwrap(),
            (64, 64),
            1.0,
            RenderConfig::default(),
            Arc::new(|| {}),
        )
        .unwrap();
        let theme_bg = r.cfg.theme.terminal.bg;
        let mut snap = RenderSnapshot::default();
        snap.reset(4, 2);
        snap.palette.bg = theme_bg;
        let mut other = snap.clone();
        other.palette.bg = Rgb::new(48, 48, 96);
        let (mut a, mut b) = (PaneView::default(), PaneView::default());
        let half = |x| crate::ui::Rect::new(x, 0.0, 32.0, 64.0);
        let mut f = r.begin_frame();
        f.pane(&mut a, &mut snap, half(0.0));
        assert!(f.fills.is_empty());
        assert!(!f.draws.iter().any(|d| matches!(d, Draw::Fill(_))));
        f.pane(&mut b, &mut other, half(32.0));
        assert_eq!(f.fills.len(), 1);
        assert_eq!(f.fills[0].1, Some(other.palette.bg));
        assert!(matches!(f.present(), FrameOutcome::Presented(_)));
    }

    /// pane 上传用的暂存块要在 GPU 用完以后回到池里复用。整屏每帧重建：
    /// - 先连续 20 帧没调 present 就丢掉（Drop 也要回收，后面没有 present 替它补）；
    /// - 再 20 帧正常 present，中间夹着丢掉的帧。
    ///
    /// 块数既不随帧数增长（忘了回收），稳态时池里也一直有空闲块（每帧换一个新 belt 的话是 0）
    #[cfg(target_vendor = "apple")]
    #[test]
    fn staging_chunks_are_reused_across_frames() {
        let ctx = GpuContext::new().unwrap();
        let mut r = Renderer::new_offscreen(
            ctx.clone(),
            (640, 320),
            1.0,
            RenderConfig::default(),
            Arc::new(|| {}),
        )
        .unwrap();
        // (active, closed, free)，取自 StagingBelt 的 Debug 输出
        let chunks = |r: &Renderer| -> [usize; 3] {
            let s = format!("{:?}", r.belt);
            ["active_chunks: ", "closed_chunks: ", "free_chunks: "].map(|k| {
                let at = s.find(k).unwrap() + k.len();
                let n: String = s[at..].chars().take_while(char::is_ascii_digit).collect();
                n.parse().unwrap()
            })
        };
        let mut pane = PaneView::default();
        let mut snap = RenderSnapshot::default();
        snap.reset(40, 10);
        for i in 0..40u32 {
            for row in &mut snap.rows {
                for (c, cell) in row.cells.iter_mut().enumerate() {
                    cell.ch = char::from(b'a' + ((i as usize + c) % 26) as u8);
                    cell.bg = sotty_core::Color::rgb(Rgb::new(i as u8, c as u8, 7));
                }
            }
            snap.damage.full = true;
            let rect = r.window_rect();
            let mut f = r.begin_frame();
            f.pane(&mut pane, &mut snap, rect);
            if i < 20 || i % 3 == 0 {
                drop(f);
            } else {
                f.present();
            }
            let _ = ctx.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(5)),
            });
            if i >= 5 {
                let [a, c, free] = chunks(&r);
                assert!(a + c + free <= 3, "第 {i} 帧暂存块没有回收: {:?}", r.belt);
                // GPU 用完交回来的块先停在 belt 内部的 channel 里，下次分配才挪进空闲列表；
                // recall 会先把它们挪过去（本帧的块已经在 submit 时挂上回收，这里没有别的副作用）
                r.belt.recall();
                let [_, _, free] = chunks(&r);
                assert!(free >= 1, "第 {i} 帧池里没有空闲块: {:?}", r.belt);
            }
        }
    }

    #[test]
    fn repeated_timeouts_back_off() {
        let t0 = Instant::now();
        let mut b = Backoff::default();
        assert!(b.allow(t0));
        assert!(b.on_failure(t0), "第一次超时马上重试");
        assert!(b.allow(t0));
        assert!(!b.on_failure(t0), "连续超时开始退避");
        assert!(!b.allow(t0 + Duration::from_millis(100)));
        assert!(b.allow(t0 + Duration::from_millis(250)));
        b.on_failure(t0);
        assert_eq!(b.until, Some(t0 + Duration::from_millis(500)));
        for _ in 0..10 {
            b.on_failure(t0);
        }
        assert_eq!(b.until, Some(t0 + Duration::from_secs(2)), "最多退避 2 s");
        b.on_success();
        assert!(b.allow(t0) && b.until.is_none());
    }

    /// 向上取整到 64 的倍数；变宽马上跟，变窄要窄过一整个台阶才缩，缩完留一个台阶
    #[test]
    fn chrome_drawables_grow_by_steps_and_shrink_late() {
        assert_eq!(chrome_side(0, 0), 64);
        assert_eq!(chrome_side(1, 0), 64);
        assert_eq!(chrome_side(64, 0), 64);
        assert_eq!(chrome_side(65, 0), 128);
        assert_eq!(chrome_side(440, 0), 448);
        // 变宽：跨过台阶才变，变成刚好够的台阶
        assert_eq!(chrome_side(448, 448), 448);
        assert_eq!(chrome_side(449, 448), 512);
        assert_eq!(chrome_side(600, 448), 640);
        // 变窄：在一个台阶以内不缩
        assert_eq!(chrome_side(449, 512), 512);
        assert_eq!(chrome_side(385, 512), 512);
        // 窄过一整个台阶（512 的下一个台阶是 448，再窄过 448 的那一整段）：缩到刚好够的台阶再加一个
        assert_eq!(chrome_side(384, 512), 448);
        assert_eq!(chrome_side(383, 512), 448);
        assert_eq!(chrome_side(100, 512), 192);
        // 缩完以后在台阶边上来回（383、385）都不再变
        for need in [383, 385, 383, 384, 321, 448] {
            assert_eq!(chrome_side(need, 448), 448, "{need}");
        }
        assert_eq!(chrome_side(449, 448), 512);
        assert_eq!(chrome_side(320, 448), 384);
    }

    #[test]
    fn acquire_retries_once_after_reconfigure() {
        let mut calls = vec![Acquired::Invalid, Acquired::Texture(7)].into_iter();
        let mut reconfigured = 0;
        assert_eq!(
            acquire_with_retry(|| calls.next().unwrap(), || reconfigured += 1),
            Ok(7)
        );
        assert_eq!(reconfigured, 1);

        let mut reconfigured = 0;
        assert_eq!(
            acquire_with_retry::<u8>(|| Acquired::Invalid, || reconfigured += 1),
            Err(SkipReason::Reconfigured)
        );
        assert_eq!(reconfigured, 2, "两次都失效：每次都要重新 configure");

        assert_eq!(
            acquire_with_retry::<u8>(|| Acquired::Occluded, || panic!("遮挡不用 configure")),
            Err(SkipReason::Occluded)
        );
        assert_eq!(
            acquire_with_retry::<u8>(|| Acquired::Timeout, || panic!("超时不用 configure")),
            Err(SkipReason::Timeout)
        );
    }
}
