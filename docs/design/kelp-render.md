# kelp-render 模块设计草案

> 作者：kelp-31（开发人员 2）· 2026-10-20 · 状态：草案，待 orchestrator 审
> 依据：`docs/research/render-proto.md`（以下简称"原型报告"）、`experiments/render-proto/src/`、`docs/research/agent-cli-integration.md` §6、Ghostty 源码（`experiments/.tools/ghostty`，MIT）
> 标注约定：【实测】= 原型实测数据；【事实】= 有一手来源（源码、官方文档）；【推断】= 设计判断，没验证；【待验证】= 动手前要先做小实验确认

## 0. 范围与前提

- kelp-render 负责：从内核快照到屏幕像素。包括字体发现、回退、光栅化、图集、网格实例构建、光标、选区、下划线、IME 预编辑的绘制、surface 和帧调度。
- 不负责：VT 解析、选区的语义（选词、选行）、键鼠输入、窗口和 tab 管理。
- 已定：内核走自研 kelp-vt，联调初期接 alacritty_terminal。kelp-render **只依赖接口 crate 里的快照类型**，不直接依赖任何内核。
- 未定：UI 统一自绘还是平台原生。kelp-render **不依赖 winit**，只接受 `raw-window-handle` 句柄（见 §7），两种方案都能接。

## 1. 模块划分

```
crates/kelp-render/src/
├── lib.rs              对外 API：GpuContext、Renderer、PaneView、RenderConfig、FrameOutcome
├── gpu/
│   ├── context.rs      Instance / Adapter / Device / Queue，多窗口共享（Arc）
│   ├── surface.rs      surface 配置、resize、acquire（处理 Occluded / Outdated / Lost / Timeout）
│   └── offscreen.rs    离屏渲染 + 读回 PNG（测试、截图和压测用，feature = "offscreen"）
├── font/
│   ├── mod.rs          FontBackend trait、FaceId、Style、RasterRequest / RasterOutput
│   ├── metrics.rs      CellMetrics（cell 尺寸、基线、下划线和删除线位置、框线粗细）
│   ├── coretext.rs     macOS 后端：字体发现、回退、光栅化（cfg(target_os = "macos")）
│   └── cosmic.rs       cosmic-text + swash 后端（非 macOS 默认；macOS 上作为 feature 做对照）
├── sprite/
│   ├── mod.rs          程序化字形的入口：码点 → 是否走 sprite
│   ├── box_drawing.rs  U+2500–257F 框线
│   ├── block.rs        U+2580–259F 块元素
│   ├── braille.rs      U+2800–28FF 盲文
│   ├── powerline.rs    U+E0B0–E0BF
│   └── decor.rs        下划线五种样式、删除线、光标形状、占位块
├── atlas/
│   ├── atlas.rs        多页图集（texture array），etagere 分配，按页 LRU 淘汰
│   └── upload.rs       字形上传攒批（staging buffer → copy_buffer_to_texture）
├── glyph/
│   ├── cache.rs        GlyphKey → Slot{Ready | Pending | Empty}，ASCII 快速路径
│   └── worker.rs       异步光栅化线程池
├── grid/
│   ├── instance.rs     CellInstance（24 B）与分段布局
│   ├── builder.rs      脏行 → 实例；颜色解析、反显、Dim、选区、光标着色
│   ├── damage.rs       合并内核 damage 和渲染端自己的 damage（光标、选区、预编辑、字形就绪）
│   ├── row_map.rs      行槽环形映射（滚动时只建新露出的行）
│   ├── pipeline.rs     pipeline、bind group、encode
│   └── shader.wgsl
├── theme.rs            Palette → RGBA；bold-as-bright、Dim、反显策略
├── preedit.rs          IME 预编辑排版
└── stats.rs            每帧分阶段计时（沿用原型口径）
examples/render-bench.rs  压测与截图（移植原型 main.rs 的 bench / show 模式）
```

### 1.1 从 render-proto 移植什么

| 原型文件 | 去向 | 改动 |
|---|---|---|
| `renderer.rs` 中的 `Gpu` | `gpu/context.rs` | 基本照搬；`expect` 改成 `Result` |
| `renderer.rs` 中的 `Renderer`（pipeline、encode） | `grid/pipeline.rs` | 实例从 32 B 压到 24 B；图集改成 texture array；实例缓冲从两段扩成四段（§5.1） |
| `renderer.rs` 中的 `prepare` / `build_row` | `grid/builder.rs`、`grid/damage.rs` | 加行槽环形映射；颜色解析从适配层挪到渲染端 |
| `renderer.rs` 中的 `Offscreen` | `gpu/offscreen.rs` | 照搬 |
| `shader.wgsl` | `grid/shader.wgsl` | 采样 texture array；彩色字形改为图集里已经预乘（§3.4）；加行槽映射 |
| `glyph.rs` 中的 cosmic-text / swash 部分 | `font/cosmic.rs` | 拆成 FontBackend 实现；PingFang 相关的绕法只在非 CoreText 路径保留 |
| `glyph.rs` 中的图集和缓存 | `atlas/`、`glyph/cache.rs` | 整体清空改为按页淘汰；逐个 `write_texture` 改成攒批 |
| `glyph.rs` 中的 `compute_metrics` | `font/metrics.rs` | 补下划线、删除线、框线粗细的度量 |
| `grid.rs` | 不移植 | 被接口 crate 的快照类型取代；随机内容生成器移到 `examples/render-bench.rs` |
| `term.rs` 的 `resolve` / `indexed` | `theme.rs` | 颜色解析归渲染端 |
| `term.rs` 的 `term_to_grid` | alacritty 适配层（归属见 §6.6） | 输出改成接口 crate 的快照，不再解析颜色 |
| `term.rs` 的 `showcase_ansi` | 测试夹具 | 加上下划线样式、ZWJ emoji、组合字符 |
| `main.rs` 的 bench / show | `examples/render-bench.rs` 和 `run.sh` | 测量口径不变，保证新旧数字可比 |

确定沿用的设计【实测支撑】：实例化 quad、单 pipeline、按实例顺序保证背景先于前景、固定槽位 + 行级 damage、主字体基线、宽字符在两格内居中、物理像素整数 cell、非 sRGB surface 在 sRGB 空间混合。

## 2. 字体后端抽象

```rust
/// 字体后端。resolve 在渲染线程调用；rasterize 会在 worker 线程调用，所以要求 Send + Sync。
pub trait FontBackend: Send + Sync {
    /// 按 pt 和 scale factor 计算 cell 度量。scale 或字号变化时重新调用。
    fn metrics(&self, size: FontSize) -> CellMetrics;
    /// 为一个 grapheme cluster 选字体（含回退）。结果按 (cluster, style) 缓存，所以可以慢一点。
    fn resolve(&self, text: &str, style: Style) -> Resolved;
    /// 把一个 cluster 光栅化成位图。只读，不碰 GPU。
    fn rasterize(&self, req: &RasterRequest) -> RasterOutput;
}

pub struct Resolved { pub face: FaceId, pub synthetic: Synthetic /* bold / italic 合成 */, pub is_color: bool }

pub struct RasterRequest {
    pub key: GlyphKey,
    pub text: Box<str>,          // 整个 cluster，ASCII 时是单字符
    pub face: FaceId,
    pub synthetic: Synthetic,
    pub span: u8,                // 占 1 格还是 2 格
    pub metrics: CellMetrics,    // 用于定位：基线、cell 宽高
}

pub struct RasterOutput {
    pub key: GlyphKey,
    pub kind: GlyphKind,         // Mask(R8) | Color(RGBA8，已预乘)
    pub width: u16, pub height: u16,
    pub offset: [i16; 2],        // 相对 cell 左上角，已经包含居中和缩放
    pub pixels: Vec<u8>,
}

pub struct CellMetrics {
    pub cell_w: u16, pub cell_h: u16,
    pub baseline: u16,           // 距 cell 顶部
    pub underline_pos: u16, pub underline_thickness: u16,
    pub strike_pos: u16, pub strike_thickness: u16,
    pub box_thickness: u16,      // 框线细线粗细，粗线 = 2 倍
    pub font_px: f32,
}
```

关键约定：**一个 cluster 光栅化成一张位图**。组合字符（e + ◌́）、ZWJ emoji（👨‍👩‍👧）、VS16 都在后端里一次排版画完，渲染端只看到"一个 cell（或两格）一个字形"。这样 GlyphKey 和"一格一字形"的缓存模型不用变。连字（ligature）要按行做 run 级 shaping，和这个模型冲突，第一版不做，§9 列为后续。

## 3. macOS：CoreText 接入

### 3.1 依赖

- 用 `objc2-core-text` / `objc2-core-graphics` / `objc2-core-foundation`，均为 0.3.2（objc2 系列）。【实测】§3.6 用到的 API 都有绑定：`CTFontCreateForStringWithLanguage`、`CopyWithSymbolicTraits`、`DrawGlyphs`、`CTLine`、`CGBitmapContextCreate`、smoothing 开关等。
- 只在 `cfg(target_os = "macos")` 下依赖。`cosmic-text` 改成非 macOS 平台的依赖，macOS 上通过 `font-cosmic` feature 可选开启，用来做两个后端的对照截图。

### 3.2 字体发现与主字体

- 主字体：配置的 family 名，用 `CTFontCreateWithName`。默认 Menlo（原型已验证）。【待验证】是否可以用 `kCTFontUIFontUserFixedPitch` 或系统等宽字体（SF Mono）作为默认值。
- 粗体、斜体：`CTFontCreateCopyWithSymbolicTraits`。返回空时合成：
  - 粗体：`kCGTextFillStroke`，描边宽度约为字号的 1/24（Ghostty 的做法，具体系数【待验证】）。
  - 斜体：文本矩阵加约 12° 的错切。
- 度量：`CTFontGetAscent` / `GetDescent` / `GetLeading` 和 `CTFontGetUnderlinePosition` / `GetUnderlineThickness`；cell 宽用 `M` 的 advance 取整，口径与原型一致。

### 3.3 回退

- 用 `CTFontCreateForStringWithLanguage(primary, cluster, range, language)`。language 取用户首选语言（例如 `zh-Hans`）。
  - 汉字统一码会按语言选对字形，解决原型里"汉字混进日文字形和宋体"的问题。
  - 【事实】CoreText 能读 `hvgl` 轮廓，PingFang 可以正常使用（系统里其他 app 都在用）；回退结果和用户在 macOS 其他应用里看到的一致。
- 用户自定义回退链：在主字体的 descriptor 上设 `kCTFontCascadeListAttribute`。
- 缓存两级：
  1. `(cluster 首码点的 script, style) → FaceId`：粗粒度命中，避免每个汉字都调一次 CoreText。
  2. `(GlyphKey) → Resolved`：精确结果。首码点命中 1 级缓存后，要用 `CTFontGetGlyphsForCharacters` 确认这个字体真有这个字，没有再走完整回退。
- 回退字体字号：先和主字体同字号。CJK 字体在 Menlo 旁边偏大或偏小时，按 cap height / 汉字 ic 宽度做归一，作为 P1（Ghostty 已有这个做法，可参考）。
- 字形水平方向在 span 内居中，竖直方向共用主字体基线，沿用原型规则。

### 3.4 光栅化

- 单色：`CGBitmapContextCreate`，不传色彩空间，用 `kCGImageAlphaOnly`，8 bit。得到 R8 coverage，直接进 mask 图集。
- 彩色（字体带 `kCTFontTraitColorGlyphs`，例如 Apple Color Emoji）：用 DeviceRGB 预乘 alpha 的上下文。**直接按目标尺寸光栅化**（字号按 2 格 × 1 行反算），不像原型那样先画再放大重画。CoreText 输出已经预乘，所以 shader 不再预乘。cosmic 后端在上传前在 CPU 侧预乘，两条路径在图集里的格式统一。
- 绘制：
  - ASCII 和单码点：`CTFontGetGlyphsForCharacters` + `CTFontDrawGlyphs`。
  - 多码点 cluster：建 `CTLine` 再用 `CTLineDraw`，由 CoreText 负责 shaping。
- 位图尺寸：`CTFontGetBoundingRectsForGlyphs`（或 `CTLineGetImageBounds`）四周各加 1 px 余量，避免抗锯齿边缘被截掉。
- font smoothing（stem darkening）：在 alpha-only 上下文里**生效**（实验 B）。做成配置项 `font_thicken`，默认关，与原型观感可比；打开后笔画明显变粗，接近 Terminal.app 开启"平滑字体"时的效果。
- 线程：CTFont 在 worker 之间**共享同一个对象**，用一个 `unsafe impl Send + Sync` 的 newtype 包起来，依据见实验 C。`CTLine` 是 layout 对象，只在单个线程内创建和使用。CGContext 每个线程各一个，重复使用。

### 3.6 小实验结论（2026-10-20，M5，macOS 27，release 构建）

代码在 scratchpad，没有进仓库；要复现的话，我可以把它整理成 `crates/kelp-render/examples/coretext_probe.rs`。

**A. 回退选字和 PingFang**
- 【实测】用 `CTFontCreateForStringWithLanguage` 给 Menlo 选回退字体，结果如下：

  | 字符 | 语言 | 选中的字体 |
  |---|---|---|
  | 中、宽 | zh-Hans | PingFangSC-Regular |
  | 中 | 不传语言 | PingFangSC-Regular |
  | 中 | ja | HiraginoSans-W3 |
  | 該 | zh-Hant | PingFangTC-Regular |
  | あ | — | HiraginoSans-W3 |
  | 한 | — | AppleSDGothicNeo-Regular |
  | ⣿ | — | AppleBraille |
  | 😀 | — | AppleColorEmoji，带 `TraitColorGlyphs` |
  | `┌` | — | Menlo 自带 |

  说明 language 参数确实决定了汉字统一码的字形，必须传用户的首选语言。
- 【实测】PingFang 在 alpha-only 上下文里光栅化**正常**：28 px 下「中」27x31，非零像素 272，没有原型里 swash 的空白问题。
- 【实测】样式：
  - PingFang 粗体 → `PingFangSC-Semibold`；PingFang **没有斜体**，所以中文斜体要合成（§3.2）。
  - Menlo 粗体 → `Menlo-Bold`。
- 【实测】powerline 码点 U+E0B0 回退到 `LastResort`，也就是系统没有字体能画。这证实了 §5.4 必须程序化绘制。
- 【实测】ZWJ 家庭 emoji 用 `CTFontGetGlyphsForCharacters` 会得到 8 个独立字形，所以多码点 cluster 必须走 `CTLine`（§3.4 已按此设计）。
- 【实测】回退调用的开销：每种文字第一次 6–11 ms（建 cascade），之后 7 µs–1 ms。所以 §3.3 的"按 script 缓存"是必要的。启动时可以在后台线程先对常用的几种文字各调一次，把这部分预热掉。

**B. font smoothing**
- 【实测】`CGContextSetAllowsFontSmoothing` + `SetShouldSmoothFonts` 在 alpha-only 上下文里有效：coverage 总和增加 Menlo「M」+28.6%、「a」+31.2%、PingFang「中」+27.5%。
- 【实测】alpha-only 上下文和"灰度上下文白字黑底"的结果逐字节相同，所以直接用 alpha-only，不需要绕。

**C. 多线程**
- 【事实】Apple 文档：Core Text 的各个函数都是线程安全的；字体对象（CTFont、CTFontDescriptor 及相关对象）可以被多个操作、队列或线程同时使用；layout 对象（CTTypesetter、CTFramesetter、CTRun、CTLine、CTFrame）应该限制在单个线程里。来源见 [Core Text Overview](https://developer.apple.com/library/mac/documentation/StringsTextFonts/Conceptual/CoreText_Programming/Overview/Overview.html)。
- 【事实】objc2-core-text 0.3.2 **没有**给 CTFont 实现 Send/Sync。源码 `thread_safety.rs` 里有一个测试专门断言这一点：toll-free bridged 类型一律保守处理。所以要自己包一层 newtype，并在注释里引用 Apple 的说法。
- 【实测】多个线程共享同一个 CTFont 并发光栅化，每组 3000 个冷汉字（PingFang 28 px）：

  | 线程数 | 墙钟时间 | 摊到每字 |
  |---|---|---|
  | 1 | 105 ms / 120 ms（两轮） | 35–40 µs |
  | 2 | 61 ms | 20.4 µs |
  | 4 | 53 ms | 17.5 µs |
  | 6 | 55 ms | 18.4 µs |

  - 与单线程结果逐字节核对，0 个不一致，也没有崩溃。
  - 同一批字再画一遍（CoreText 内部已经缓存了轮廓）每字约 8 µs。
- 【推断】2 线程之后基本不再加速，可能是 CoreText 内部的锁或者轮廓解码的共享缓存在争用。**worker 默认 2 个**，超过 4 个没有意义。
- 【实测】**冷字形比原型贵**：CoreText 冷光栅化一个 PingFang 汉字 35–40 µs，原型 swash 画 Hiragino 是约 10 µs，加上 shaping 也只有 15–17 µs。这是换来正确字体和原生观感的代价。对设计的影响：
  - 同步预算 1 ms 大约能画 25 个冷汉字。打字、零星新字仍然在当帧画出。
  - 一屏 5000 个新汉字，2 个 worker 约 100 ms 画完，期间显示占位。§8 第 6、7 项的目标已按这个数字调整。

### 3.5 非 macOS

- `font/cosmic.rs` 继承原型的 cosmic-text + swash 路径。Linux 走 fontdb / fontconfig；保留原型的自定义 `Fallback` 钩子，但不写死 macOS 字体名。
- Windows 将来考虑 DirectWrite 后端（实现同一个 trait），第一版不做。
- 两个后端都要通过同一套截图测试（§8）。

## 4. 字形缓存与异步光栅化

### 4.1 缓存

```rust
pub struct GlyphKey { pub text: TextId /* char 或 intern 后的 cluster id */, pub style: StyleBits /* bold | italic */, pub span: u8 }

enum Slot {
    Ready(AtlasEntry),     // page, uv, size, offset, kind
    Pending,               // 已投递给 worker
    Empty,                 // 没有可见像素（空格等）
}
```

- ASCII × 4 种样式用数组直接命中（原型做法）。其余用 FxHashMap。
- 启动和 scale 变化时，**同步预热** ASCII × 4 种样式。【实测】原型首帧 376 个字形，加上首次建回退表约 25 ms；CoreText 下的数字要重测。

### 4.2 流程：同步预算 + 异步溢出

每帧构建脏行时遇到未命中：

1. **同步预算**：本帧累计光栅化时间在 1 ms 以内，就在渲染线程里直接光栅化并上传。【实测】CoreText 冷光栅化一个汉字 35–40 µs（§3.6 C），1 ms 约 25 个，所以打字、零星新字都在同一帧画出，不闪占位。
2. **超出预算**：把 `RasterRequest` 投递给 worker 池，Slot 标为 `Pending`，这一格先画**占位**：在字形所占的 span 里画一个前景色 20% 透明度的块（sprite，高度取 x-height），可配置为留空。行号记进 `rows_pending`。
3. worker 光栅化完，把 `RasterOutput` 发回，并调用 app 提供的 `waker` 唤醒事件循环（§7.3）。
4. 下一帧开始时**排空结果**，每帧最多处理 2 ms 或 4 MB：分配图集、写 staging、把 Slot 改成 `Ready`，再把 `rows_pending` 里的行标脏重建。

- worker 数：默认 2。【实测】超过 2 个之后基本不再加速（§3.6 C）。用 `std::sync::mpsc` 或 `crossbeam-channel`，后者【待定】，看是否要多消费者。
- 【推断，按实测单字成本估算】一屏 5000 个新汉字：2 个 worker 摊到每字约 20 µs，约 100 ms 画完，期间大约 12 帧显示占位（120 Hz），主线程每帧不超过 vsync 预算。原型同步方案是一帧 86 ms 的卡顿。
- 占位用 sprite 实现，和字形走同一个 draw call，没有额外管线。

### 4.3 图集

- 两种格式各一个 `texture_2d_array`：mask 用 R8Unorm，每页 4096²（16 MB）；color 用 Rgba8Unorm，每页 2048²（16 MB）。
- 初始各 1 页，满了就扩一页（新建更大的数组纹理，用 `copy_texture_to_texture` 搬旧页）。mask 上限 4 页，color 上限 2 页。
- 到了上限，**按页 LRU 淘汰**：每页记录最后一次被实例引用的帧号，清空最旧的一页；那一页上的 Slot 失效（页带代际号）；全屏标脏重建，失效的字形走 §4.2 的流程（同步预算 + 异步）。目标是淘汰时不出现单帧卡顿（原型整体清空约 86 ms）。
- 上传：一帧内的新字形先写进一个 staging buffer（`wgpu::util::StagingBelt` 或自己管的环形 buffer），再在同一个 encoder 里逐个 `copy_buffer_to_texture`。【实测】原型逐个 `write_texture` 约 4–5 µs/字，主要是每次调用的暂存开销。
- 1 px padding 防串色，沿用原型。

## 5. 网格绘制

### 5.1 实例布局

```rust
#[repr(C)] #[derive(Pod, Zeroable, Clone, Copy, Default)]
pub struct CellInstance {      // 24 B（原型 32 B）
    pub col: u16, pub slot: u16,          // 列号、行槽号；y 由行槽映射表查出
    pub offset: [i16; 2],                 // 相对 cell 左上角（物理像素）
    pub size: [u16; 2],                   // quad 尺寸；0 表示空槽
    pub uv: [u16; 2],                     // 图集内左上角；采样尺寸 = size（CoreText 按目标尺寸光栅化，不再缩放）
    pub color: [u8; 4],                   // sRGB unorm
    pub page: u8, pub kind: u8, pub _pad: u16,   // kind: 0 纯色 / 1 mask / 2 color
}
```

实例缓冲分四段，每段都是 `slots × cols` 个固定槽位，按段的顺序绘制：

| 段 | 内容 | 说明 |
|---|---|---|
| bg | 每格背景 | 默认背景色写空槽 |
| under | 下划线（五种样式）、超链接下划线 | 画在字形下面，字形的下伸部分会压在线上（与 macOS、Ghostty 观感一致） |
| fg | 字形、程序化字形、占位块 | |
| over | 删除线、非 block 形状的光标 | |

- 仍然是一个 pipeline、一次 `draw(0..4, 0..4N)`。
- 段优先（先全部背景、再全部前景），而不是行优先，这样字形向上下溢出时不会被相邻行的背景盖住（原型同样的理由）。
- 上传：对每个脏行，只有本行在这一段"原来有内容或现在有内容"时才上传这一段。打字时通常只传 bg + fg：200 列约 9.6 KB/行（原型 12.8 KB）。
- 还有一个小的**动态段**（容量 1024），放 IME 预编辑之外的浮层，例如以后的搜索高亮。第一版可以不启用。

### 5.2 行槽环形映射（滚动优化，P1）

- 实例里只存 `slot`，shader 通过一个 storage buffer `row_y[slot]` 查出屏幕 y。
- 快照报告"整屏区域上滚 N 行"（§6.2 `ScrollDelta`）时，旋转映射表，只建新露出的 N 行。上传量 = 映射表（rows × 4 B）+ N 行实例。
- 滚动区域不是整屏（例如 vim 有状态栏）时，退化成"区域内所有行标脏"。【实测】全量重建 400x120 也只要 0.3 ms，所以退化不影响帧率，只影响带宽和功耗。
- 用户回看 scrollback（display_offset 变化）同样转成 ScrollDelta。

### 5.3 颜色解析（归渲染端）

- 快照给的是 `Color`（Default / Indexed / Rgb，§6.2），渲染端结合快照里的 `Palette` 解析成 RGBA。
- 解析顺序：bold-as-bright（可配置）→ 反显（INVERSE 交换前景和背景；DECSCNM 整屏反显）→ 选区着色 → block 光标着色 → Dim（前景向背景混合 1/3，原型是乘以 2/3）→ Hidden（不画字形）。
- 换主题时，app 改内核的基础调色板，内核在快照里带上新的 Palette，渲染端全屏重建。由于 OSC 4/10/11 的查询要内核应答，调色板数据归内核持有；**怎么解析成颜色归渲染端**。

### 5.4 程序化字形（sprite）

- 范围：
  - 第一版：U+2500–257F 框线、U+2580–259F 块元素、U+2800–28FF 盲文、U+E0B0–E0BF powerline。
  - P2：U+1FB00–1FBFF 旧式计算机符号、几何图形里的部分字符。
- 这些码点在 resolve 之前截走，不查字体。CPU 画进 mask 位图，进 mask 图集，和普通字形完全同路径（单 draw call、同一个缓存）。Ghostty 也是这样做的【事实】：`src/font/sprite/draw/{box,block,braille,powerline}.zig`，MIT 许可，可以照着移植成 Rust。
- 尺寸：位图正好是 `cell_w × cell_h`（宽字符 2 格），没有偏移。线条位置按 `floor` 对齐到像素中心线，保证上下左右相邻 cell 能接上。在行高 1.0 / 1.2 / 1.5 时都要连续（§8 有截图测试）。
- 粗细：细线 = `box_thickness`（取下划线粗细，至少 1 px），粗线 = 2 倍，双线间隙 = 细线粗细。
- 圆角（╭╮╯╰）和斜线（╱╲╳）需要抗锯齿：用 `tiny-skia`（本机 registry 已有 0.11.4）画，或手写 SDF。【待定】倾向 tiny-skia，少写代码，只有这几十个字符用到。
- 配置项 `procedural_glyphs = true`（默认开），关掉后退回字体字形。

### 5.5 光标

- 形状来自快照：block / underline / bar，以及是否闪烁。窗口失焦时画空心 block（渲染端根据焦点决定）。
- block 光标：在颜色解析阶段把那一格的背景改成光标色、前景改成光标文字色（Alacritty 的做法），所在行标脏。闪烁时每次切换只重建 1 行（【实测】约 7 µs）。
- underline / bar / 空心 block：用 sprite 画在 over 段。宽字符上的光标是 2 格宽。
- 闪烁计时归渲染端：`Renderer::next_wakeup()` 告诉 app 下一次需要重绘的时间（§7.3）；有输入时重置为常亮。

### 5.6 选区

- 快照给视口坐标下的选区（§6.2）。渲染端在颜色解析阶段给落在选区内的格子换背景（可选换前景）。
- 选区变化时，新旧两个范围覆盖的行都标脏。选区的存储和 reflow 跟随归内核或接口 crate，渲染端只负责画。

### 5.7 下划线

- 样式：single / double / curly / dotted / dashed，来自 SGR 4:x。颜色来自 SGR 58，没有就用前景色。
- 每种样式是一个 `cell_w` 宽的 sprite。curly 的波形周期取 `cell_w`，保证相邻 cell 接上。dotted 和 dashed 按 cell 对齐。
- OSC 8 超链接：鼠标悬停时（app 告诉渲染端当前悬停的 link id），给同一 id 的所有格子画 single 下划线。没有悬停时不画，避免满屏下划线。

### 5.8 IME 预编辑

- app 把 winit `Ime::Preedit(text, cursor_range)` 原样交给渲染端：`renderer.set_preedit(Option<Preedit>)`。
- 绘制：在光标位置用预编辑文本覆盖网格（只在渲染端的构建阶段替换，不写回内核）。宽度按 `unicode-width` 计算。整段画细下划线，选中的子句画粗下划线，预编辑里的插入点画 bar 光标。
- 超出行尾时整体左移，保证插入点可见；第一版不折行。
- 渲染端返回插入点的像素矩形：`renderer.ime_cursor_area() -> PxRect`，app 再调用 `Window::set_ime_cursor_area`，候选窗就会跟着走。

## 6. 对内核 / 渲染快照接口的需求

以下是建议的 Rust 类型，由 orchestrator 合进接口 crate（下文用 `kelp_core` 代称）。设计原则：

- 内核持锁时只拷出脏行，拷完就放锁。【实测】原型 Term → Grid 转换在 100x34 时 0.008 ms。
- 快照对象由渲染端持有并重复使用。所有变长数据都放在快照级的扁平 Vec / String 里，每帧只 `clear()` 不释放，**稳态零分配**。
- 颜色不解析，留到渲染端（§5.3）。

### 6.1 内核侧方法

```rust
pub trait TerminalCore {
    /// 把自上次调用以来的变化填进 out，并清掉内核侧的 damage。
    /// 处于 DEC 2026 同步更新中（BSU 还没等到 ESU，也没超时）时，只设置 out.sync_pending = true，不清 damage。
    fn snapshot_into(&mut self, out: &mut FrameSnapshot);
}
```

### 6.2 快照类型

```rust
pub struct FrameSnapshot {
    pub cols: u16,
    pub rows: u16,
    /// 尺寸变化、主屏和 alt screen 切换、RIS 时加 1。渲染端看到变化就全量重建。
    pub generation: u64,
    pub damage: Damage,
    /// 只包含脏行，按行号升序；行号是视口坐标（已经计入 display_offset）。
    pub rows: Vec<RowMeta>,
    /// 所有脏行的格子首尾相接：第 i 个脏行是 cells[i * cols .. (i + 1) * cols]。
    pub cells: Vec<Cell>,
    /// 所有脏行的 CellExtra；每行用 RowMeta::extras 指出自己那一段。
    pub extras: Vec<CellExtra>,
    /// grapheme 文本 arena，CellExtra::grapheme 指向这里。
    pub text: String,
    pub cursor: CursorSnapshot,
    /// 视口坐标下的选区，不在视口内时为 None。
    pub selection: Option<SelectionSpan>,
    /// 只有调色板变化时才是 Some；渲染端缓存上一份。
    pub palette: Option<Arc<Palette>>,
    pub modes: ScreenModes,
    pub sync_pending: bool,
}

pub enum Damage {
    None,
    Full,
    /// 先应用 scroll，再重建 dirty_rows 里的行。
    Partial { scroll: Option<ScrollDelta> },
}

/// 区域 [top, bottom) 的内容整体上移 lines 行（负数表示下移）。
/// 一帧内多次滚动且区域相同，就累加；区域不同时，内核直接把区域内所有行标脏，不给 ScrollDelta。
pub struct ScrollDelta { pub top: u16, pub bottom: u16, pub lines: i16 }

pub struct RowMeta {
    pub row: u16,
    pub flags: RowFlags,            // WRAPPED（软换行）、PROMPT（OSC 133;A 所在行，给以后的命令块 UI 用）
    pub extras: SpanU32,            // 本行在 FrameSnapshot::extras 里的那一段，大多数行为空
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Cell {                   // 16 B
    pub ch: char,                   // cluster 的第一个码点；宽字符的占位格为 ' '
    pub fg: Color,
    pub bg: Color,
    pub flags: CellFlags,           // u16
    pub extra: u16,                 // 0 = 无；n = 本行 extras 段里的第 n - 1 项
}

#[derive(Clone, Copy)]
pub struct CellExtra {
    pub grapheme: SpanU32,              // 完整 cluster（含组合字符、ZWJ、VS16）在 FrameSnapshot::text 里的字节区间；空表示只有 ch
    pub underline_color: Option<Rgb>,   // SGR 58
    pub hyperlink: Option<HyperlinkId>, // OSC 8
}

/// [start, start + len)，Copy，不分配。
#[derive(Clone, Copy, Default)]
pub struct SpanU32 { pub start: u32, pub len: u32 }

/// 打包成 4 B：高 8 位是标签（0 = 默认，1 = 调色板索引，2 = RGB），低 24 位是数据。
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Color(u32);

bitflags! {
    pub struct CellFlags: u16 {
        const BOLD = 1 << 0;
        const ITALIC = 1 << 1;
        const DIM = 1 << 2;
        const INVERSE = 1 << 3;
        const HIDDEN = 1 << 4;
        const STRIKE = 1 << 5;
        const BLINK = 1 << 6;
        const WIDE = 1 << 7;                  // 宽字符首格
        const WIDE_SPACER = 1 << 8;           // 宽字符第二格
        const LEADING_WIDE_SPACER = 1 << 9;   // 宽字符放不下行尾时，在行尾留的空格
        const OVERLINE = 1 << 10;
        const UNDERLINE_MASK = 0b111 << 11;   // 0 无 / 1 single / 2 double / 3 curly / 4 dotted / 5 dashed
    }
}

pub struct CursorSnapshot {
    pub row: u16, pub col: u16,     // 视口坐标
    pub shape: CursorShape,         // Block | Underline | Bar（DECSCUSR）
    pub blinking: bool,
    pub visible: bool,              // DECTCEM 打开，并且在视口内
    // 光标颜色只放在 Palette::cursor（OSC 12 和 OSC 10/11 同属动态颜色）
}

pub struct SelectionSpan {
    pub start: (u16, u16),          // (row, col)，包含
    pub end: (u16, u16),            // 包含
    pub block: bool,                // 矩形选区
}

pub struct Palette {
    pub indexed: [Rgb; 256],
    pub fg: Rgb, pub bg: Rgb,
    pub cursor: Option<Rgb>,        // OSC 12；None 时用前景色
    pub selection_bg: Option<Rgb>, pub selection_fg: Option<Rgb>,
}

pub struct ScreenModes { pub reverse_video: bool /* DECSCNM */, pub alt_screen: bool }
```

### 6.3 几点说明

- `Cell` 16 B：400x120 全屏拷贝约 768 KB。【推断】memcpy 在 0.1 ms 以内，需要在内核侧实测。
- 零分配：`rows` / `cells` / `extras` / `text` 每帧 `clear()` 后复用容量；只有屏幕变大或出现更多 grapheme 时才扩容。
- 消费约定：`snapshot_into` 会清掉内核的 damage，所以**每份快照的 damage 必须被 PaneView 完整吸收**，与这一帧是否 present 无关（§7.3）。
- 宽度由内核决定（WIDE / WIDE_SPACER），渲染端不重新计算宽度，避免两边算得不一致导致错位。
- DEC 2026 的超时由内核决定。渲染端看到 `sync_pending` 就跳过这一帧，不清 damage。
- DECDWL / DECDHL（双宽、双高行）第一版不画，`RowFlags` 预留了位置。
- kitty graphics 和内嵌块（AI native 内容）以后作为单独的图层，不进 `Cell`。

### 6.4 alacritty 后端怎么映射

- 【事实】alacritty_terminal 0.26 有 `Term::damage()`，返回 `TermDamage::Full` 或 `Partial`（逐行的列区间 `LineDamageBounds`），还有 `reset_damage()`。没有滚动信息。
- 映射：Full → `Damage::Full`；Partial → 每个受损行拷出整行，`scroll` 为 None（滚动时会表现为大量行受损，【实测】全量重建 0.3 ms，可以接受）。
- `Flags` → `CellFlags` 一一对应；`cell.extra`（zerowidth 字符、underline_color、hyperlink）→ `CellExtra`；`term.colors()` 和主题合成 `Palette`。

### 6.5 选区归属（已拍板）

- 锚点归内核：接口 crate 定义 `Selection` 类型，kelp-vt 持有它，reflow 和 scrollback 滚动时选区跟着走；快照只给视口坐标。alacritty 后端直接用它自带的 Selection。
- 渲染端不做命中测试的语义。命中测试要用的 cell 度量通过 `Renderer::cell_metrics()` 提供给 app。

### 6.6 alacritty 适配层归属（已拍板）

- 放在 kelp-term 的 alacritty 后端，第一版由开发人员 2 写，在接口 crate（暂定 `crates/kelp-core`）合进 main 之后开始。

## 7. 对 kelp-app 的接口

### 7.1 类型

```rust
/// 进程内共享：wgpu 实例、设备、字体后端、光栅化 worker 池。
pub struct GpuContext { /* Arc 内部 */ }
impl GpuContext {
    pub fn new(cfg: &RenderConfig) -> anyhow::Result<Arc<Self>>;
}

/// 每个窗口一个：surface、pipeline、图集、字形缓存。
pub struct Renderer { /* ... */ }

/// 每个 pane 一个：实例缓冲、行槽映射、damage 状态。切 tab 时换 PaneView，以后的分屏也一样。
pub struct PaneView { /* ... */ }

pub struct RenderConfig {
    pub font: FontConfig,           // family、size_pt、fallback 列表、procedural_glyphs、thicken
    pub cursor_blink: bool,
    pub padding: Insets,            // 逻辑像素
    pub placeholder: Placeholder,   // Block | Blank
    pub present: PresentPolicy,     // Fifo（默认）| Mailbox | Immediate（只给压测用）
    pub frame_latency: u32,         // desired_maximum_frame_latency，默认 2
    pub waker: Arc<dyn Fn() + Send + Sync>,  // worker 有结果时调用；app 在里面 post 一个用户事件
}

impl Renderer {
    /// target 可以是 Arc<winit::Window>，也可以是原生 NSView 的句柄。
    pub fn new(ctx: Arc<GpuContext>, target: wgpu::SurfaceTarget<'static>,
               size: PhysicalSize, scale_factor: f64) -> anyhow::Result<Self>;
    pub fn cell_metrics(&self) -> CellMetrics;
    pub fn grid_size(&self) -> (u16, u16);          // 当前 surface 能放下的 cols, rows
    pub fn resize(&mut self, size: PhysicalSize) -> (u16, u16);
    pub fn set_scale_factor(&mut self, scale: f64) -> (u16, u16);
    pub fn set_font_size(&mut self, pt: f32) -> (u16, u16);
    pub fn set_focused(&mut self, focused: bool);
    pub fn set_preedit(&mut self, preedit: Option<Preedit>);
    pub fn set_hovered_link(&mut self, link: Option<HyperlinkId>);
    pub fn ime_cursor_area(&self) -> PxRect;
    pub fn next_wakeup(&self) -> Option<Instant>;   // 光标闪烁
    pub fn render(&mut self, pane: &mut PaneView, snap: &FrameSnapshot) -> FrameOutcome;
}

pub enum FrameOutcome {
    Presented(FrameStats),
    Skipped(SkipReason),            // Occluded | SyncPending | Timeout
    NeedsRedraw,                    // 还有 pending 字形或没排空的结果，请再请求一帧
}
```

`kelp-render` 只依赖 `wgpu`（它重新导出了 `raw-window-handle`），**不依赖 winit**。UI 无论是统一自绘还是平台原生，都能传 surface 句柄进来。如果最终定为统一自绘，tab 栏等界面需要画文字，可以在 Renderer 上加一个 UI 图层 API（quad + 文字 run，复用同一个图集）。这部分等 UI 方案定了再设计。

### 7.2 surface、resize、scale factor

- 创建：app 建窗口，先隐藏，拿到 `scale_factor` → `Renderer::new` → 用 `cell_metrics` 算出窗口尺寸 → `request_inner_size` → `set_visible(true)`。顺序沿用原型。
- surface 格式选非 sRGB 的 `Bgra8Unorm`，`alpha_mode` 选 Opaque。透明背景以后再加。
- Resized：`renderer.resize(px)` 返回新的 (cols, rows)；有变化时 app 通知内核 resize 和 PTY `TIOCSWINSZ`。内核在下一份快照里把 generation 加 1，渲染端全量重建。网格贴左上角，剩下的像素用默认背景色（clear color）填。
- 【待验证】macOS 拖动改尺寸时 wgpu surface 可能抖动或拉伸（CAMetalLayer 的 `presentsWithTransaction` 问题）。这项要真实窗口加人工拖动才能观察：程序里调用 `request_inner_size` 不会进入 live resize 的 run loop 模式，复现不了。计划在 `gpu/surface.rs` 写好后做，结论补在这里。
- ScaleFactorChanged：重算度量（字号像素 = pt × scale）→ 清空图集和缓存 → 同步预热 ASCII → 返回新的 (cols, rows)。原型写了这段，但只有一块屏，没实测过跨屏拖动。

### 7.3 帧调度：Fifo 按需渲染

- `PresentMode::Fifo`，`desired_maximum_frame_latency = 2`。改成 1 能降低输入延迟，但可能掉帧，需要实测后再定。
- app 用 `ControlFlow::Wait`，只在以下情况调用 `window.request_redraw()`：
  - PTY 有输出（PTY 线程用 AtomicBool 去重，再通过 `EventLoopProxy` 发唤醒）；
  - 键鼠输入、焦点、选区、预编辑、悬停变化；
  - `waker` 被调用（字形光栅化完成）；
  - 到了 `next_wakeup()`（光标闪烁，用 `ControlFlow::WaitUntil`）；
  - `render` 返回了 `NeedsRedraw`。
- 在 `RedrawRequested` 里：先锁内核，`snapshot_into`，放锁，再 `render`。【事实，原型观测】macOS 上 `RedrawRequested` 跟着 display cycle 走，所以 PTY 刷屏时最多每次 vsync 渲染一帧，damage 在内核里累积，不会空转。
- `render` 内部的顺序：
  1. 排空光栅化结果；
  2. 应用快照 damage 和渲染端自己的 damage；
  3. 构建脏行；
  4. 上传；
  5. **最后才 acquire** drawable，然后 encode、submit、present。
  
  acquire 放在最后，是为了让 CPU 工作和等 drawable 重叠（【实测】原型里 acquire 是窗口模式的主要耗时）。
- **快照总是被完整消费**：`snapshot_into` 已经清掉了内核的 damage，所以第 1–4 步（排空结果、应用 damage、构建、上传到 GPU 缓冲）每次 `render` 都照常执行，只有第 5 步会被跳过。否则从遮挡或 Lost 恢复之后，会留下没更新的旧行。
- Occluded：只是不 acquire、不 present，也不忙等，返回 `Skipped(Occluded)`；PaneView 的 CPU 和 GPU 数据都已经是最新。收到 `WindowEvent::Occluded(false)` 后 app 再请求一帧，直接 present 现有实例，不需要重建。
- Outdated / Lost：重新 configure，再试一次；还是失败就返回 `NeedsRedraw`（数据同样已经更新）。
- Timeout：返回 `Skipped(Timeout)`，规则同上。
- `sync_pending`（DEC 2026 同步更新中）是唯一不消费的情况：内核这时没有清 damage，渲染端跳过整帧。
- 空闲时（没有输出、光标不闪）：0 帧，0 次唤醒。

## 8. 第一版验收指标

测量方法沿用原型：`examples/render-bench.rs` 加 `run.sh`，丢掉前 30 帧，统计 p50/p99，release 构建（thin LTO，codegen-units=1），记录 `/usr/bin/time -l`。原型基线是 M5 电池供电下的数据；验收要在同一台机器上，新旧两个程序轮流跑。

| # | 项 | 场景 | 指标 | 原型基线 |
|---|---|---|---|---|
| 1 | GPU 能力 | 离屏 4800x2880，400x120，整屏随机 | 串行帧时间 p50 ≤ 2.0 ms，p99 ≤ 3.5 ms | 1.81 / 2.76 ms |
| 2 | CPU 构建 | 400x120 整屏随机 | 构建 p50 ≤ 0.35 ms | 0.31 ms |
| 3 | 打字 | 200x50 单行变化 | 构建 p50 ≤ 0.02 ms，上传 ≤ 10 KB/帧 | 0.006 ms，13 KB |
| 4 | 窗口帧率 | Fifo，整屏持续变化 | 稳定 120 FPS，帧间隔 p99 ≤ 12 ms | 120 FPS，p99 10.96 ms |
| 5 | 空闲 | 无输出、光标不闪，10 s | 渲染 0 帧，CPU 占用约 0 | 原型是 Poll 循环，没测 |
| 6 | 冷字形 | 一帧出现 5000 个新汉字 | 主线程每帧 ≤ 16 ms；全部画好 ≤ 150 ms（CoreText 单字成本更高，见 §3.6 C） | 一帧 86 ms（swash） |
| 7 | 冷字形 | 一屏 15000 个新汉字（400x120，12 px） | 主线程每帧 ≤ 16 ms；全部画好 ≤ 400 ms | 一帧 221 ms（swash） |
| 8 | 零星新字 | 逐字输入新汉字 | 当帧就画出，不出现占位 | — |
| 9 | 图集淘汰 | 让 mask 图集到达上限 | 淘汰时没有单帧 > 16 ms | 整体清空 86 ms+ |
| 10 | 启动 | 进程启动到首帧 | ≤ 200 ms【目标，CoreText 下要重测】 | 220–350 ms |
| 11 | 内存 | 200x50 窗口 | max RSS ≤ 120 MB | 99 MB |
| 12 | 滚动（P1） | 400x120 `cat` 大文件 | 每帧上传 ≤ 100 KB | 全量 3 MB |

正确性用离屏截图做 golden 测试（`gpu/offscreen.rs` 读回 PNG，带容差比较），首轮由用户看图确认：

- 中文默认用 PingFang 并且不空白；简体字不混进日文字形。
- 框线和块元素在行高 1.0 / 1.2 / 1.5 下上下左右都连续；圆角平滑。
- 五种下划线和删除线；SGR 58 下划线颜色。
- 光标三种形状 + 空心 block；宽字符上的光标是 2 格宽。
- 组合字符 e + ◌́、ZWJ emoji 👨‍👩‍👧、VS16 都各画成一个字形，并且对齐。
- IME 预编辑的下划线和插入点；超长预编辑左移。
- 选区、反显、Dim、Hidden。
- CoreText 和 cosmic 两个后端都过同一套测试（cosmic 允许字形外观不同，但几何对齐要一致）。

单元测试（纯 CPU，不需要 GPU）：sprite 位图逐像素断言、实例构建、damage 合并、行槽映射、颜色解析。

## 9. 风险与后续

| 项 | 说明 | 处理 |
|---|---|---|
| CoreText 线程安全和 objc2 绑定覆盖 | §3.4 | 已验证（§3.6 C）：可以共享，绑定没标 Send/Sync，用 newtype 包一层。objc2-core-text 0.3.2 已覆盖需要的 API |
| alpha-only 上下文里的 font smoothing | 影响和原生终端观感是否一致 | 已验证（§3.6 B）：生效。`font_thicken` 默认关 |
| CoreText 冷字形成本 | 每字 35–40 µs，是 swash 的 2–4 倍 | 异步 worker + 同步预算；验收目标已调整 |
| macOS 拖动改尺寸抖动 | §7.2 | 还没验证，需要一个真实窗口加人工拖动，放在 `gpu/surface.rs` 写好之后做；必要时参考 Ghostty `renderer/Metal.zig` 的处理 |
| 连字 | 和"一格一字形"冲突 | 第一版不做；以后做行级 run shaping 加 run 级缓存 |
| kitty graphics 和内嵌块 | AI native 内容 | 以后单独做图层和 pipeline，与网格共享 damage |
| 输入延迟 | 按键到上屏 | 对比基准已经装好：Ghostty 在 `/Applications/Ghostty.app`（brew），Alacritty 在 `~/.cargo/bin/alacritty`（源码编译，brew 包被禁用）。第一版做完后用同一方法测三者 |
| 渲染线程 | 第一版在主线程渲染 | 实测主线程被阻塞再考虑独立渲染线程（Ghostty 是独立线程） |
| 内核锁争用 | 主线程渲染时，PTY 线程解析大段输出会一直持有内核锁，`RedrawRequested` 里的 `snapshot_into` 会被卡住 | 内核按块解析，每块最多 64 KB，块与块之间放一次锁（orchestrator 写进接口文档，并通知 kelp-52、kelp-aa）。渲染端在 bench 里记录拿锁等待时间，作为验收项观察 |

## 10. 不依赖接口、可以先动手的部分

按 orchestrator 的安排，接口 crate 定下来之前，先在 `dev/kelp-render` worktree 里做：

1. `font/`：FontBackend trait、CoreText 后端（发现、回退、光栅化），附带 §3.4 的两个实验。
2. `atlas/`、`glyph/`：多页图集、按页淘汰、攒批上传、异步 worker。
3. `sprite/`：框线、块元素、盲文、powerline、下划线、光标，配逐像素单元测试。
4. `gpu/`：context、surface、offscreen。
5. `examples/render-bench.rs`：先用一个**内部临时网格类型**驱动，等接口 crate 定下来后换成 `FrameSnapshot`。

依赖快照接口的 `grid/builder.rs`、`grid/damage.rs` 和颜色解析，等接口定下来再写。
