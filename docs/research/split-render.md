# 分屏渲染

2026-10-21，sotty-b1。对照的版本：main @1accbfb0。需求：⌘D 左右分屏，⌘⇧D 上下分屏。现在一个 tab 只有一个 pane。

## 结论

- 【事实】sotty-render 现在就能在一帧里画多个 pane。每个 pane 各有一份实例缓冲、行槽表、脏行和 scissor；图集、字形缓存和 pipeline 是整个窗口共用的。分屏不需要改渲染的架构。
- 【实测】5K 下 4 个 pane 同时整屏刷新，build+upload 的 p50 是 0.34–0.35 ms，和 1 个 pane 一样；GPU 等待也一样。原因是窗口大小不变时，格子的总数基本不变。帧 p99 和 pane 的个数无关。数据见下面的"测量"。
- sotty-render 只需要三处小改动，【推断】约 1 天：
  - 每个 pane 单独的焦点；
  - pane 矩形的底色；
  - `Frame` 的统计改成合计。
- 分隔线、失焦变暗和焦点框都画在 UI 层（`UiList`），由 appcore 生成，渲染端不用改。
- 主要的工作量在 appcore 和 app：
  - pane 树和布局；
  - 焦点和输入的路由；
  - 每个 pane 自己的滚动条、悬停链接、选区和 IME；
  - 关闭 pane、调整大小。
  - 【推断】约 6–8 人天。
- 第 4 阶段的 Swift 外壳维持一个 NSView 加一个 surface，画所有 pane（macos-shell.md §3.1 已经定了粒度是窗口）。不学 Ghostty 每个 split 一个 view。代价是只有一个 pane 在变时，GPU 也要重画整个窗口；【推断】5K 下每帧约 1.2 ms 的 GPU 时间，影响的是功耗，不影响延迟。要不要因此改方案，等功耗实测以后再说。

## 测量

- 【实测】方法：给 `render-bench steady` 加了 `--panes 1|2|4`（随本文一起提交）。
  - 2 是左右各一半，4 是 2x2；
  - 每个 pane 的网格按它的矩形算（`grid_size_for`），没有 padding 和分隔线；
  - `full`：每帧所有 pane 整屏刷新，即几个 pane 同时 `cat`；
  - `line`：只改第一个 pane 的一行，即在一个 pane 里打字。
- 条件：
  - 离屏 4800x2880，Menlo 10 pt，2x，接电源；
  - 1、2、4 个 pane 交错跑两轮，每次 2 s；
  - 当时负载 5–12，**不是**安静窗口。
- 下表是两轮的范围，单位 ms：

| 模式 | pane | 每个 pane 的网格 | build+upload p50 | GPU 等待 p50 | 帧 p50 | 帧 p99 | 上传 KB/帧 |
|---|---:|---|---:|---:|---:|---:|---:|
| full | 1 | 400x120 | 0.350–0.353 | 1.22 | 1.83 | 5.75–5.77 | 1875 |
| full | 2 | 200x120 | 0.353–0.362 | 1.18 | 1.79–1.80 | 5.70–5.72 | 1875 |
| full | 4 | 200x60 | 0.342–0.353 | 1.18 | 1.79–1.80 | 5.66–5.70 | 1875 |
| line | 1 | 400x120 | 0.009–0.013 | 1.19 | 1.24 | 5.10–5.11 | 15.7 |
| line | 2 | 200x120 | 0.006–0.007 | 1.15 | 1.19 | 5.09–5.23 | 8.0 |
| line | 4 | 200x60 | 0.006–0.010 | 1.15–1.16 | 1.20 | 5.08–5.10 | 8.1 |

- 解读：
  - 4 个 pane 同时整屏刷新，和 1 个 pane 整屏刷新的代价相同，不是 4 倍。每个 pane 只有 1/4 的格子。
  - line 模式下，分屏后改一行的上传量减半，因为一行只有 200 格。
  - 每个 pane 多出的固定开销（几次 draw call、一次 scissor、一个 bind group）在这张表里看不出来。
  - 帧 p99 是 5.1–5.8 ms，比安静窗口的 3.82 ms 高，【推断】是负载造成的；1、2、4 个 pane 之间没有差别。
  - 【待验证】安静窗口里再跑一遍，确认 4 个 pane 的 p99 也在 3.8 ms 左右。命令：`render-bench steady --cols 400 --rows 120 --font-size 10 --offscreen 4800x2880 --mode full --panes 4`。
- 没有测的：
  - 失焦变暗的半透明层：5K 下要多混合约 3/4 个窗口的像素。【推断】在 0.1 ms 以内，要在 bench 里加一个 UiList 才能测。
  - pane 数量更多（例如 9 个以上）时，固定开销是否开始显现。

## 现状

- **渲染端已经按多 pane 设计**（`renderer.rs` 模块文档：`begin_frame` → 每个 pane 调一次 `pane` → `ui` → `present`）：
  - `Frame::pane(view, snap, rect)`（`renderer.rs:889`）：`rect` 是逻辑像素，网格画在它里面并加上 padding。scissor 按 `rect` 设，图片另有一个只包住格子区域的 scissor。
  - `PaneView` 各自保存：实例缓冲、行槽表（`row_y`，单独的 bind group）、脏行、光标、选区、预编辑、闪烁相位、悬停链接，以及上次的 origin。
  - 共用的部分：`Glyphs`（图集和字形缓存）、三条 pipeline、全局 bind group、StagingBelt、UI 缓存和图片纹理。
  - 只在一个 pane 里打字时，其余 pane 的 `update` 没有脏行，只上传浮层那一小段（光标）。所以没变的 pane 不重建、也几乎不上传。不过 GPU 每帧仍然画全部 pane（见第 4 阶段一节）。
- **渲染端按"一个 pane"写死的地方**（都是小改动）：
  1. 焦点是整个渲染器的：`Renderer::set_focused`（`renderer.rs:750`）经 `BuildCtx.focused`（`renderer.rs:932`）交给所有 pane。分屏后，没有焦点的 pane 要画空心框，有焦点的画实心光标。
  2. 清屏色取第一个 pane 的默认背景（`renderer.rs:950`）。padding 和"矩形宽度除不尽格宽"剩下的边缘都露出清屏色。两个 pane 的背景不同时（程序用 OSC 11 改过），第二个 pane 的边缘颜色就错了。
  3. `Frame` 的统计每次被覆盖（`renderer.rs:985`），`FrameOutcome` 里只剩最后一个 pane 的。
- **app 这一侧按"一个 tab 一个 pane"写**：
  - `panes: HashMap<TabId, Pane>`（`app.rs:265`）；
  - 网格区域只有一个 `chrome.grid`；
  - 光标闪烁 `Blink`、滚动条 `Scrollbar` 和 `scroll_seen`、悬停链接的状态栏、IME 区域都是整个窗口一份（`app.rs:1790-1880`）。

## 一帧里画多个 pane

**实例缓冲：保持每个 pane 一个，不合并成一个分段的大缓冲**

- 合并的好处只有 draw call 和 `set_vertex_buffer` 少一些。现在每个 pane 是 3–5 次 draw，4 个 pane 是 12–20 次。上表里看不出差别。
- 合并的坏处：
  - 一个 pane 改尺寸，后面的 pane 都要挪位置；
  - 行槽表本来就是按 pane 分的；
  - 切 tab 时现在是整个换掉 `PaneView`，合并以后就要在大缓冲里腾挪。

**裁剪：保持 scissor，不改成每个 pane 一个 viewport**

- 现在实例里存的是窗口坐标（origin 加上格子位置），用 scissor 裁剪。
- 改成 viewport 的话，实例存相对 pane 的坐标，pane 平移时不用重建。但分屏里 pane 很少只平移不改尺寸：拖分隔线、关掉旁边的 pane，尺寸都会变，照样要整屏重建。
- origin 变了时，现在会整屏重建这个 pane（`is_stale`）。代价最多就是整窗一次 full 重建，【实测】0.35 ms（5K）。

**只重建变了的 pane：现在已经是这样**

- 几个 pane 同时刷新时，总代价按格子总数算，见上表。
- 内核锁：每个可见的 pane 画之前都要拿一次它自己内核的锁取快照（`pane.rs:409`）。4 个 pane 就是每帧拿 4 把不同的锁，互相之间没有争用。【待验证】没有新输出的内核，`snapshot` 的代价有多少。如果不可忽略，app 可以只给收到过 wakeup 的 pane 取快照（可选的优化，不是前提）。

## chrome

**分隔线、失焦变暗、焦点框：画在 UI 层，由 appcore 生成**

- `UiList` 已经能画带 alpha 的填充矩形和边框（`ui/mod.rs` 的 `Rect`、`RectStyle`），`Frame::ui` 按调用顺序叠在 pane 之上。
- 分隔线：1 pt 的矩形，画在布局算出的分隔线位置上。
- 失焦变暗：没有焦点的 pane 上盖一层半透明的背景色。
  - Ghostty 也是这么做的：`unfocused-split-opacity` 默认 0.7，在 SwiftUI 里给 view 盖一层 fill（Ghostty 765ea37，`macos/Sources/Ghostty/Surface View/SurfaceView.swift:155`、`src/config/Config.zig:1068`）。
  - 这层也会盖住图片和选区，和 Ghostty 一样。
- 焦点框：可选，`RectStyle.border`。只有分屏时才画。
- 另一种做法：在 shader 里按 pane 乘一个变暗系数，用 pane 的 bind group 传进去，可以省掉半透明层的混合。只有实测发现混合的代价明显时才值得做。

**pane 的底色：sotty-render 来画**

- 每个 pane 先用自己的默认背景色填满 `rect`，再画网格。这样 padding 和边缘的颜色就跟 pane 走，解决上面的第 2 点。
- 这要在 `Frame::pane` 里多画一个矩形，app 不用管。
- 清屏色只在分隔线的缝隙里露出来，由分隔线盖住。

**图集：已经共用**

- 一个窗口一个 `Glyphs`，所有 pane 共用：mask 图集最多 4 页 4096²，彩色图集 2 页 2048²（`GlyphConfig` 默认值）。
- 每帧画到的 pane 都 touch 它们用到的页，LRU 不会淘汰正在显示的页。
- 风险：淘汰一页以后 `atlas_epoch` 加 1，**所有** pane 都会整屏重建一次，因为这个代际是全窗口的。【推断】很少发生：一页 4096² 能放 2 万个以上 5K（10 pt）下的汉字字形。即使发生，也就是一次 full 重建，0.35 ms。
- Ghostty 的做法相同：字体配置相同的 surface 共用一份 `SharedGrid`，图集就在里面（`src/font/SharedGridSet.zig`、`SharedGrid.zig:49`）。
- 限制：字号是整个渲染器的。所以 v1 不支持每个 pane 单独缩放（Ghostty 支持）。要支持的话，每个字号要一份 `Glyphs`，内存和预热的代价都要翻倍。建议 v1 里 ⌘+ / ⌘- 对整个窗口生效。

## 每个 pane 的状态

| 状态 | 现在 | 分屏后 | 谁改 |
|---|---|---|---|
| 光标形状和焦点 | 整个渲染器一个 `focused` | 加 `PaneView::set_focused`；实际是否有焦点 = 窗口有焦点 且 是活动 pane | render |
| 光标闪烁 | 窗口一个 `Blink` 定时器 | 不变：只有活动 pane 的光标闪；别的 pane 是空心框，不闪 | app（照旧） |
| 文字闪烁（SGR 5） | 只看活动 pane 有没有闪烁的字（`app.rs:1819`） | 所有可见 pane 共用一个相位；任何一个可见 pane 有闪烁的字，就要定时唤醒 | app |
| 预编辑和 IME 区域 | `PaneView` 各一份；`ime_cursor_area(&pane)` 已经计入 pane 的偏移 | 只有活动 pane 有预编辑。组字时切换焦点，要先结束组字（AppKit 的 `unmarkText`），清掉旧 pane 的预编辑 | app |
| 滚动条 | 窗口一份状态，几何按 `chrome.grid` 算 | 状态按 pane 存（谁滚动了就显示谁的），几何和点击测试按 pane 的矩形算 | appcore |
| 选区 | 在各自的内核里 | 拖选限制在按下时的那个 pane 里；自动滚动按这个 pane 的矩形算；没有焦点的 pane 保留选区 | app |
| 鼠标 | `grid_origin_px(chrome.grid)` 换算格子 | 先按布局找到鼠标下的 pane，再按它的矩形换算。点击别的 pane 时切换焦点 | app |
| 悬停链接的状态栏 | 按 `chrome.grid` 摆放 | 按悬停的那个 pane 的矩形摆放 | app |
| 图片 | 已经按 pane 裁剪 | 不变 | — |
| 无障碍文本 | 活动 pane | 不变 | — |

## 第 4 阶段的 Swift 外壳：一个 view，还是每个 pane 一个 view

| | 一个 NSView + 一个 surface（推荐） | 每个 pane 一个 view（Ghostty） |
|---|---|---|
| 一帧的一致性 | 一次 present 更新所有 pane。拖分隔线时各个 pane 和分隔线同一帧到位 | N 个 layer 各自 present。拖动时 pane 之间可能差一帧【推断】 |
| 只有一个 pane 在变 | GPU 重画整个窗口：【实测】line 模式 5K 每帧 GPU 等待约 1.15 ms，和 pane 的个数无关 | 只重画那一个 pane，【推断】约为面积的比例（4 分屏时约 0.3 ms） |
| CPU | 每帧一次 acquire、一次提交、一次 present | 几个 pane 同时变时，每帧 N 次 acquire 和 present |
| drawable 内存 | 3 张整窗大小（frame_latency 2 + 1）：4800x2880 是 3 × 55 MB | 面积加起来差不多，个数 ×N |
| 改窗口尺寸 | 一次 configure，已有的同步 present 逻辑（`gpu/layer.rs`）照用 | N 次 configure，同步 present 要跨 N 个 layer 协调 |
| 和 Rust 的边界 | pane 树在 Rust，Swift 不知道 pane（macos-shell.md §3.1 已经这么定了） | pane 要暴露给 Swift，每个 view 一个 surface，焦点和 firstResponder 由 AppKit 管 |
| 原生能力 | IME 的 `firstRect`、无障碍按活动 pane 由 Rust 回答 | 每个 view 天然有自己的无障碍、拖放和 firstResponder |

- Ghostty 的结构【事实】（765ea37）：
  - 每个 surface 有自己的渲染线程（`src/Surface.zig:99`）和自己的 IOSurfaceLayer（`src/renderer/Metal.zig:94`）；
  - split 树在 Swift 里（`macos/Sources/Features/Splits/SplitTree.swift`）。
- 一个 view 的真正代价是功耗：比如一个 pane 在 `cat` 大文件、别的 pane 不动时，120 Hz 下 GPU 每秒要多画约 3/4 个窗口。
  - 【推断】5K 下 GPU 忙的比例大约从 3.5% 变成 14%。
  - 【待验证】这对电池影响有多大，可以放进电池那一轮一起测。
- 一个 view 里没有便宜的局部重画：CAMetalLayer 的 drawable 是轮换的，内容不保证保留。要局部重画，就得画到一张常驻的离屏纹理，再整张拷到 drawable 上，这一次拷贝本身就接近整窗的代价。
- 建议：维持一个 view。如果功耗实测发现整窗重画明显耗电，再考虑每个 pane 一个 layer（仍然在同一个 view 里，作为子 layer，pane 树仍然留在 Rust）。

## 计划

**改动量**【推断】

| 部分 | 内容 | 估计 |
|---|---|---|
| sotty-render | `PaneView::set_focused`；`Frame::pane` 先填 pane 底色；统计合计；golden 加一张 2x2 分屏图（焦点、空心光标、不同背景色）；bench 的 `--panes`（本文已经带上） | 1 天 |
| sotty-appcore | `PaneTree` 纯数据结构和测试（分、关、焦点移动、比例、布局、最小尺寸）；chrome 的分隔线、变暗和焦点框生成 `UiList`；滚动条状态按 pane 存 | 3 天 |
| sotty-app | `panes` 改成按 `PaneId` 存，tab 持有 `PaneTree`；画帧的循环；键盘、鼠标、IME 和焦点的路由；拖分隔线；关闭最后一个 pane 时关 tab；⌘D、⌘⇧D 的快捷键 | 3–4 天 |
| Swift 外壳 | 一个 view 的方案不用改 | 0 |

**appcore 接口草案**（只是提案，由 orchestrator 定）

```rust
pub struct PaneId(u64);

/// 分隔线的方向。⌘D 是 Row（左右排，竖分隔线），⌘⇧D 是 Column（上下排，横分隔线）
pub enum Axis { Row, Column }

pub enum Node {
    Leaf(PaneId),
    /// ratio 是 a 占的比例
    Split { axis: Axis, ratio: f32, a: Box<Node>, b: Box<Node> },
}

/// 一个 tab 的 pane 树。只管结构和焦点，不持有 PTY、内核和 PaneView
pub struct PaneTree { root: Node, focused: PaneId }

impl PaneTree {
    pub fn new(first: PaneId) -> PaneTree;
    /// 新 pane 放在 target 的右边或下面，焦点移过去
    pub fn split(&mut self, target: PaneId, axis: Axis, new: PaneId);
    /// 关掉一个 pane，兄弟节点占满它的位置；返回新的焦点，None 表示树空了（关 tab）
    pub fn close(&mut self, id: PaneId) -> Option<PaneId>;
    pub fn focus(&mut self, id: PaneId);
    /// ⌘⌥方向键：按布局找相邻的 pane
    pub fn focus_dir(&mut self, layout: &Layout, dir: Direction) -> bool;
    pub fn set_ratio(&mut self, divider: DividerId, ratio: f32);
    /// 按物理像素取整（scale 由调用方给），保证网格 origin 和 1 px 分隔线都落在整像素上
    pub fn layout(&self, area: Rect, scale: f32, divider: f32, out: &mut Layout);
}

pub struct Layout {
    pub panes: Vec<(PaneId, Rect)>,
    pub dividers: Vec<Divider>,
}

pub struct Divider { pub id: DividerId, pub axis: Axis, pub rect: Rect }
```

- 布局怎么交给渲染器：不需要新的渲染端接口。app 每帧照下面这样画：
  1. `begin_frame`；
  2. `ui(tab 栏)`；
  3. 对 `layout.panes` 里的每一项：`view.set_focused(id == focused)`，然后 `pane.draw(&mut frame, rect, ..)`；
  4. `ui(分隔线、变暗、焦点框)`；
  5. `ui(滚动条)`、`ui(状态栏)`；
  6. `present`。
- 布局变了（分屏、关闭、拖分隔线、改窗口尺寸）时，按新的矩形对每个 pane 调 `grid_size_for(rect)`，再调 `core.resize`。
- `TabList` 不用改，pane 树挂在 tab 上：`HashMap<TabId, PaneTree>` 加上 `HashMap<PaneId, Pane>`。
- 要 orchestrator 定的：
  1. `Axis` 的命名和 ⌘D、⌘⇧D 的对应关系；
  2. 失焦变暗的默认值（Ghostty 是 0.7）以及要不要做成设置；
  3. v1 不支持每个 pane 单独缩放字号；
  4. 新 pane 的工作目录是否继承活动 pane 的（不在渲染范围，只提一下）；
  5. pane 放大（zoom，暂时让一个 pane 占满 tab）是否放进 v1。
