//! UI 图层：tab 栏、侧栏、会话面板用的图元。app 持有 `UiList`，只在 UI 状态变化时重建；
//! 渲染器看到 generation 没变就复用上次的 GPU 数据。设计见 §7.4。
//!
//! 坐标一律是逻辑像素，渲染器负责乘 scale 并对齐到物理像素。

#[cfg(target_os = "macos")]
pub(crate) mod draw;

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(target_os = "macos")]
use crate::font::ui_text::UiTextSystem;
#[cfg(target_os = "macos")]
pub use crate::font::ui_text::{UiFont, Weight};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
}

/// sRGB，直通 alpha
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Rgba {
        Rgba { r, g, b, a }
    }
    pub const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r, g, b, a: 255 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    pub width: f32,
    pub color: Rgba,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectStyle {
    pub fill: Option<Rgba>,
    pub border: Option<Border>,
    pub radius: f32,
}

/// 柔边阴影（[`UiCmds::shadow`]）。从形状的边往外淡出，`radius` 是淡出的宽度
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    /// 淡出的宽度（逻辑 pt），边上是 `color` 的一半
    pub radius: f32,
    /// 往下挪多少（逻辑 pt）
    pub offset_y: f32,
    pub color: Rgba,
}

static NEXT_IMAGE: AtomicU64 = AtomicU64::new(1);

/// 传到 GPU 的一张图（`Renderer::create_ui_image`），之后每次重建列表都用 [`UiCmds::image`] 按任意
/// 矩形画，不再上传。拖 tab 时的缩略图用它。复制只是多一个引用，最后一个引用（包括还留着它的
/// `UiList`）没了纹理就释放。只能交给建它的渲染器，或者共用同一个 `GpuContext` 的渲染器
#[derive(Clone)]
pub struct UiImage {
    /// 比较和调试输出用：同一次上传的复制品相等
    id: u64,
    pub(crate) bind: wgpu::BindGroup,
    size: (u32, u32),
}

impl UiImage {
    pub(crate) fn new(bind: wgpu::BindGroup, size: (u32, u32)) -> UiImage {
        UiImage {
            id: NEXT_IMAGE.fetch_add(1, Ordering::Relaxed),
            bind,
            size,
        }
    }

    /// 像素宽高
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
}

impl PartialEq for UiImage {
    fn eq(&self, other: &UiImage) -> bool {
        self.id == other.id
    }
}

impl std::fmt::Debug for UiImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiImage")
            .field("id", &self.id)
            .field("size", &self.size)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub font: UiFont,
    pub size_pt: f32,
    pub weight: Weight,
    pub color: Rgba,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overflow {
    #[default]
    Ellipsis,
    /// 超出部分直接裁掉
    Clip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextLayout {
    pub max_width: Option<f32>,
    pub overflow: Overflow,
}

/// 逻辑像素。`width` 是实际画出的宽度（截断后的）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub truncated: bool,
}

/// 图标。No sparkles：只放朴素、能说明用途的形状。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Close,
    Plus,
    /// 向下的箭头：展开的组
    Chevron,
    /// 向右的箭头（`Chevron` 转 -90°）：收起的组
    ChevronRight,
    Dot,
    /// 三角加叹号，error 状态用，不只靠颜色区分
    Warning,
    /// 勾：已经看过的 done
    Check,
    /// 一圈淡色的环上一段亮弧顺时针转，相位由渲染器按时钟推进，应当放在 `UiList::animated()` 里
    Spinner,
    /// 右上、左下两个朝外的斜箭头：放大 pane
    Expand,
    /// 两个朝里（指向中心）的斜箭头：放大后还原
    Collapse,
    /// 举起的手，线条画：有 tab 在等用户（Needs Attention 组标题）。和出错的三角不撞形
    Hand,
    /// 文件夹轮廓，左上角一个小标签，不填色：侧栏按文件夹分组时的组标题
    Folder,
    /// 实心的喇叭，口朝右，外面一道声波线：后台的 pane 响过铃（tab 上的状态图标）
    Speaker,
    /// 顺时针的圆箭头，缺口在右上，箭头在顶端朝右：重启用新装的版本
    Restart,
    /// 手机的轮廓：竖着的圆角矩形，靠下一道短横线，不填色：共享给 iPhone
    Phone,
    /// 齿轮：圆环加八根短齿
    Gear,
    /// 调色板：圆环里三个色点
    Palette,
    /// 鼠标轮廓：圆角胶囊加中间一道短竖线
    Mouse,
    /// 键盘：圆角矩形轮廓加键位点
    Keyboard,
    /// 向下的箭头落进托盘：导入
    Import,
    /// 放大镜
    Search,
    /// 向上的箭头：和 `Chevron` 成对用在弹出按钮上
    ChevronUp,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Cmd {
    Rect {
        rect: Rect,
        style: RectStyle,
    },
    Hairline {
        rect: Rect,
        color: Rgba,
    },
    Text {
        origin: [f32; 2],
        text: String,
        style: TextStyle,
        layout: TextLayout,
    },
    Icon {
        rect: Rect,
        icon: Icon,
        color: Rgba,
    },
    Image {
        rect: Rect,
        image: UiImage,
        radius: f32,
        alpha: f32,
    },
    Shadow {
        rect: Rect,
        radius: f32,
        shadow: Shadow,
    },
    PushClip(Rect),
    PopClip,
}

/// 测量文字，不需要 Frame，可以随时调用。和渲染器用同一套排版，结果一致。
///
/// 按物理字号排版再除以 scale：SF 的光学尺寸和字距随字号变化，用逻辑字号测出来的宽度和 2x 下实际
/// 画出来的不一样（审查 #3 实测 "Claude Code" 截断后差 6 个逻辑像素，会压到关闭按钮）。
#[derive(Clone)]
pub struct TextMeasurer {
    #[cfg(target_os = "macos")]
    pub(crate) system: Arc<UiTextSystem>,
    /// 当前 scale factor（f32 的位），由 Renderer 在 scale 变化时更新，所有测量器共享
    pub(crate) scale: Arc<AtomicU32>,
    /// 用这个测量器建的 UiList drop 时把 id 记在这里，渲染器下一帧开始时清掉它们的 GPU 缓存
    pub(crate) dropped: Arc<Mutex<Vec<u64>>>,
}

impl TextMeasurer {
    pub(crate) fn scale(&self) -> f32 {
        f32::from_bits(self.scale.load(Ordering::Relaxed))
    }

    #[cfg(target_os = "macos")]
    pub fn measure(&self, text: &str, style: &TextStyle, layout: TextLayout) -> TextMetrics {
        let s = self.scale();
        let l = self.system.layout(
            text,
            style.font,
            style.weight,
            style.size_pt * s,
            style.size_pt,
            layout.max_width.map(|w| w * s),
            layout.overflow == Overflow::Ellipsis,
            false,
        );
        TextMetrics {
            width: l.width / s,
            ascent: l.ascent / s,
            descent: l.descent / s,
            truncated: l.truncated,
        }
    }
}

/// 一组绘制命令。`UiList` 的主体和动画区都是它。
pub struct UiCmds {
    measurer: TextMeasurer,
    pub(crate) cmds: Vec<Cmd>,
    dirty: bool,
    /// 当前打开的裁剪区域，动画区要继承它们
    clips: Vec<Rect>,
}

impl UiCmds {
    fn new(measurer: TextMeasurer) -> UiCmds {
        UiCmds {
            measurer,
            cmds: Vec::new(),
            dirty: true,
            clips: Vec::new(),
        }
    }

    fn push(&mut self, cmd: Cmd) {
        self.cmds.push(cmd);
        self.dirty = true;
    }

    pub fn clear(&mut self) {
        self.cmds.clear();
        self.clips.clear();
        self.dirty = true;
    }

    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    pub fn rect(&mut self, rect: Rect, style: RectStyle) {
        self.push(Cmd::Rect { rect, style });
    }

    /// 恰好 1 物理像素的线：横线取 rect 的上边，竖线（w < h）取左边
    pub fn hairline(&mut self, rect: Rect, color: Rgba) {
        self.push(Cmd::Hairline { rect, color });
    }

    /// `origin` 是基线左端。返回实际画出的尺寸，app 据此放后面的元素、算点击区域。
    #[cfg(target_os = "macos")]
    pub fn text(
        &mut self,
        origin: [f32; 2],
        text: &str,
        style: &TextStyle,
        layout: TextLayout,
    ) -> TextMetrics {
        let m = self.measurer.measure(text, style, layout);
        self.push(Cmd::Text {
            origin,
            text: text.to_owned(),
            style: *style,
            layout,
        });
        m
    }

    pub fn icon(&mut self, rect: Rect, icon: Icon, color: Rgba) {
        self.push(Cmd::Icon { rect, icon, color });
    }

    /// 把 `image` 整张缩放到 `rect`，四角按 `radius` 切圆，乘上 `alpha`（0..1）。和别的命令按调用
    /// 顺序叠，受裁剪区域限制。缩放用线性过滤，没有 mip：缩到一半以下会有锯齿
    pub fn image(&mut self, rect: Rect, image: &UiImage, radius: f32, alpha: f32) {
        self.push(Cmd::Image {
            rect,
            image: image.clone(),
            radius,
            alpha,
        });
    }

    /// 圆角矩形 `rect`（角半径 `radius`）投下的柔边阴影，画在后面命令的下面。只画阴影，形状本身
    /// 要另外画；形状是半透明的话，透过它能看到阴影
    pub fn shadow(&mut self, rect: Rect, radius: f32, shadow: Shadow) {
        self.push(Cmd::Shadow {
            rect,
            radius,
            shadow,
        });
    }

    /// 只量不画：和 [`UiCmds::text`] 同一套排版，返回它会返回的尺寸。靠右对齐之类要先知道宽度时用
    #[cfg(target_os = "macos")]
    pub fn measure(&self, text: &str, style: &TextStyle, layout: TextLayout) -> TextMetrics {
        self.measurer.measure(text, style, layout)
    }

    pub fn push_clip(&mut self, rect: Rect) {
        self.clips.push(rect);
        self.push(Cmd::PushClip(rect));
    }

    pub fn pop_clip(&mut self) {
        self.clips.pop();
        self.push(Cmd::PopClip);
    }
}

/// `UiList::animated()` 返回的动画区句柄
pub struct Animated<'a> {
    clips: &'a [Rect],
    cmds: &'a mut UiCmds,
}

impl Animated<'_> {
    fn wrap(&mut self, cmd: Cmd) {
        for &c in self.clips {
            self.cmds.push(Cmd::PushClip(c));
        }
        self.cmds.push(cmd);
        for _ in self.clips {
            self.cmds.push(Cmd::PopClip);
        }
    }

    pub fn clear(&mut self) {
        self.cmds.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    pub fn rect(&mut self, rect: Rect, style: RectStyle) {
        self.wrap(Cmd::Rect { rect, style });
    }

    pub fn hairline(&mut self, rect: Rect, color: Rgba) {
        self.wrap(Cmd::Hairline { rect, color });
    }

    pub fn icon(&mut self, rect: Rect, icon: Icon, color: Rgba) {
        self.wrap(Cmd::Icon { rect, icon, color });
    }

    #[cfg(target_os = "macos")]
    pub fn text(
        &mut self,
        origin: [f32; 2],
        text: &str,
        style: &TextStyle,
        layout: TextLayout,
    ) -> TextMetrics {
        let m = self.cmds.measurer.measure(text, style, layout);
        self.wrap(Cmd::Text {
            origin,
            text: text.to_owned(),
            style: *style,
            layout,
        });
        m
    }
}

static NEXT_LIST: AtomicU64 = AtomicU64::new(1);

/// app 持有的 UI 列表。主体只在内容变化时重新上传；`animated()` 是每帧都会按时钟重建的子列表。
pub struct UiList {
    pub(crate) id: u64,
    pub(crate) generation: u64,
    base: UiCmds,
    animated: UiCmds,
}

impl UiList {
    pub fn new(measurer: TextMeasurer) -> UiList {
        UiList {
            id: NEXT_LIST.fetch_add(1, Ordering::Relaxed),
            generation: 0,
            base: UiCmds::new(measurer.clone()),
            animated: UiCmds::new(measurer),
        }
    }

    /// 清空主体和动画区，准备重建
    pub fn clear(&mut self) {
        self.base.clear();
        self.animated.clear();
    }

    /// 动画区：放 spinner 这类随时间变化的元素。只有它会每帧重建。
    /// 加进来的元素会套上主体此刻打开的裁剪区域（比如 tab 栏的 clip），和画在主体里一样（审查 #9）。
    pub fn animated(&mut self) -> Animated<'_> {
        Animated {
            clips: &self.base.clips,
            cmds: &mut self.animated,
        }
    }

    /// (列表, 主体的代际)：换了一张列表或者主体改过就变。app 用它判断单独画在 chrome 层上的列表
    /// 要不要重画（动画区不算，它按 `Renderer::next_wakeup_of` 定时）
    pub fn revision(&mut self) -> (u64, u64) {
        (self.id, self.sync_generation())
    }

    /// 主体改过就递增 generation，返回当前值
    pub(crate) fn sync_generation(&mut self) -> u64 {
        if std::mem::take(&mut self.base.dirty) {
            self.generation += 1;
        }
        self.generation
    }

    pub(crate) fn base_cmds(&self) -> &[Cmd] {
        &self.base.cmds
    }

    pub(crate) fn animated_cmds(&self) -> &[Cmd] {
        &self.animated.cmds
    }
}

/// 告诉建测量器的渲染器：这张列表的 GPU 缓存（实例缓冲、图的纹理）下一帧就可以清掉，不用等它老化。
/// 列表画在别的渲染器上的缓存照旧老化
impl Drop for UiList {
    fn drop(&mut self) {
        let mut dropped = self
            .base
            .measurer
            .dropped
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        dropped.push(self.id);
    }
}

impl std::ops::Deref for UiList {
    type Target = UiCmds;
    fn deref(&self) -> &UiCmds {
        &self.base
    }
}

impl std::ops::DerefMut for UiList {
    fn deref_mut(&mut self) -> &mut UiCmds {
        &mut self.base
    }
}
