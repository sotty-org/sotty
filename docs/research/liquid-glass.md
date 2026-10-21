# 主窗口用 Liquid Glass 的评估

> 2026-10-21，kelp-b1，基于 main 2790d09e。只读调研，没有写产品代码，也没有做测量。用户原话："现在apple 喜欢liquid glass，尽量用上呗"。设置窗口由 kelp-ac 另做，本文只管主窗口。

## 结论

- **用玻璃**：tab 栏（顶部）、左右侧栏（竖排 tab）、标题栏，以及右键菜单、tooltip、sheet。
  - 前三样在第 4 阶段改成原生控件时，用系统组件，就自动是玻璃，不用自己画。
  - 后三样在第 3 阶段由 Swift 用系统控件做，在 macOS 26+ 上自动就是玻璃，不需要额外工作。
- **不用玻璃**：终端内容区、分屏分隔线、滚动条。
  - 它们属于内容层。Apple HIG 明确说不要在内容层用 Liquid Glass，原文见 §3。
- **玻璃控件不盖在 Metal 层上**。侧栏、tab 栏放在终端旁边，不叠在终端上面。
  - 【推断】叠上去的话，终端每出一帧，系统都要重新取样、模糊玻璃下面那块；放在旁边，玻璃下面是静止的窗口背景。
  - 两种做法的代价差多少，放进下一个安静窗口量（§5）。
- **kelp-render 不模拟玻璃**。第 4 阶段之前 tab 栏仍由 Rust 自绘，保持现在的纯色。用 wgpu 仿一个玻璃效果，第 4 阶段换成原生时就全部作废了。
- **现在就能做、和玻璃有关的事**（§4.2）：
  - 第 1 阶段：Swift 窗口的背景色设成主题背景色；
  - 第 3 阶段：菜单和 sheet 照原计划用系统控件；
  - 第 4 阶段：tab 栏和侧栏的设计按玻璃来定；
  - 准备测量原型。
- **要 orchestrator 或用户定的**（§8）：
  - 玻璃要不要用主题色染色；
  - 要不要做透明背景（`background-opacity`）；
  - 第 4 阶段要不要拆成先做 tab 栏和侧栏、后做多窗口。

## 1. 前提

- 【事实】`NSGlassEffectView`、`NSGlassEffectContainerView`、`NSBackgroundExtensionView` 都是 macOS 26.0 起才有（本机 SDK 27.0 的 `NSGlassEffectView.h`、`NSBackgroundExtensionView.h`）。
  - `NSGlassEffectView` 可以设 `style`（regular 或 clear）、`cornerRadius`、`tintColor`。`effectIsInteractive` 是 macOS 27 起才有。
  - 头文件说，只保证 `contentView` 放在玻璃里面，别的子视图的层级不保证。
- 【事实】打包时 `MACOSX_DEPLOYMENT_TARGET=14.0`（`docs/design/macos-shell.md` §4），所以 macOS 14、15 要有退路（§6）。本机是 macOS 27.0.1。
- 【事实】tab 栏和侧栏现在是 wgpu 自绘（`crates/kelp-appcore/src/tabbar.rs`、`chrome.rs`）。标题栏是透明的，内容铺满。窗口是不透明的：kelp-render 的 surface `alpha_mode` 是 Opaque（`kelp-render.md` §7），导入 Ghostty 配置时 `background-opacity` 报告为 "Kelp's window is opaque"（`kelp-import/src/ghostty.rs:55`）。
- 【事实】方案 B 的安排（`macos-shell.md` §1.4、§5）：
  - 第 1 阶段 Swift 拥有窗口；
  - 第 3 阶段做原生菜单、右键菜单、sheet、tooltip；
  - 第 4 阶段把 tab 栏、侧栏和标题栏改成原生控件。

## 2. 各部位

| 部位 | 建议 | 依据 | 什么时候 |
|---|---|---|---|
| tab 栏（顶部） | 用玻璃：原生 toolbar 或 titlebar accessory，里面放自己的 tab 条 | HIG（Materials）：Liquid Glass 是给"controls and navigation elements — like tab bars and sidebars"用的；HIG（Toolbars）：少用自定义的 toolbar 背景和染色 | 第 4 阶段 |
| 左右侧栏（竖排 tab） | 用玻璃：`NSSplitViewController` 的 sidebar 项，放在终端旁边，不盖在终端上 | HIG（Sidebars）：在 macOS 上，sidebar 可以浮在 Liquid Glass 层上。【事实】`NSSplitViewItem.automaticallyAdjustsSafeAreaInsets`（macOS 26）默认是 NO，也就是说默认不让侧栏叠在内容上面 | 第 4 阶段 |
| 标题栏 | 跟系统走。右侧栏时用 `right-sidebar-titlebar.md` 推荐的 A2 那一条，不变 | 系统组件自动得到新外观（HIG Materials："Standard components from system frameworks pick up the appearance and behavior of this material automatically"） | 第 4 阶段 |
| 右键菜单、tooltip、sheet | 系统控件，自动是玻璃 | 同上 | 第 3 阶段，不需要额外工作 |
| 分屏分隔线 | 不用玻璃 | 1 pt 的线，在内容层里，和 pane 同一帧画出来。改成原生 view 的话，每次布局变化都要和 Metal 帧同步，没有好处 | — |
| 终端内容区、滚动条 | 不用玻璃 | §3 | — |

关于侧栏下面放什么：

- HIG 建议在侧栏下面"延伸"内容，有两种做法：内容横向滚到侧栏下面，或者用 background extension effect 把相邻内容镜像过去。
- 【推断】终端都不适合：
  - 网格不能被侧栏挡住；
  - 镜像网格边上的字没有意义；
  - 最多把终端的背景色延伸到侧栏下面，而这和侧栏放在旁边、窗口背景用主题色，看起来是一样的。

## 3. 终端内容区为什么不用玻璃

**HIG 原文**（Materials 页，2026-10-21 取自 `developer.apple.com/tutorials/data/design/human-interface-guidelines/materials.json`）：

> Don't use Liquid Glass in the content layer. Liquid Glass works best when it provides a clear distinction between interactive elements and content, and including it in the content layer can result in unnecessary complexity and a confusing visual hierarchy. Instead, use standard materials for elements in the content layer, such as app backgrounds.

> Use Liquid Glass effects sparingly. … Liquid Glass seeks to bring attention to the underlying content, and overusing this material in multiple custom controls can provide a subpar user experience by distracting from that content.

> The regular variant blurs and adjusts the luminosity of background content to maintain legibility of text … Use the regular variant when … components have a significant amount of text, such as alerts, sidebars, or popovers.

由此得出：

- 【事实，HIG】终端网格是内容，不该做成玻璃。连"app 背景"这种内容层元素，HIG 推荐的也是标准材质（macOS 上就是 `NSVisualEffectView`），不是 Liquid Glass。
- 【事实】Ghostty 在 macOS 26 上提供了 `background-blur = macos-glass-regular | macos-glass-clear`（`src/config/Config.zig:1040-1043`，commit 765ea37）。做法是在终端视图**下面**放一层 SwiftUI `.glassEffect`，颜色是背景色乘以 `background-opacity`（`macos/Sources/Features/Terminal/TerminalViewContainer.swift`，`addSubview(effectView, positioned: .below, …)`）。
  - 也就是说，它的玻璃不盖在字上，而是透明终端背后的窗口背景。
  - 这和 HIG 推荐的"app 背景用标准材质"不一致，是 Ghostty 的选择。
- **性能**【推断，待测】：
  - 玻璃叠在 Metal 层上面时，玻璃的内容取样自它下面的 layer。终端每出一帧，下面就变了，系统就要重新取样、模糊、合成被盖住的那块，代价随盖住的面积和帧率增长。
  - 玻璃放在 Metal 层旁边时，下面是静止的窗口背景，【推断】只有在窗口背景、大小或外观变化时才重算。
  - 窗口一旦不透明度小于 1（透明背景），WindowServer 每出一帧都要把这个窗口和背后的桌面混合。【待验证】不透明的全屏窗口可能走更省的合成路径，透明以后就走不了了。

## 4. 和方案 B 的衔接

### 4.1 第 4 阶段怎么做

- tab 栏：自己写的 SwiftUI 或 AppKit tab 条，放进原生 toolbar 或 titlebar accessory。【推断】在 macOS 26+ 上，toolbar 区域自动带玻璃和 scroll edge effect，不用自己包 `NSGlassEffectView`。
- 侧栏：放进 `NSSplitViewController` 的 sidebar 项（`NSSplitViewItemBehaviorSidebar`），`automaticallyAdjustsSafeAreaInsets` 保持 NO，侧栏不盖住终端。
- 自己做的浮动控件（以后如果有，例如搜索框）才直接用 `NSGlassEffectView`。几个靠在一起的，放进 `NSGlassEffectContainerView`：头文件说它会把相近的玻璃合并处理，减少渲染遍数。
- 状态图标里的 spinner 改由 Core Animation 驱动（§1.4 原计划）。spinner 在玻璃上转时，【推断】玻璃下面的内容没变，不会触发重新模糊。
- `macos-shell.md` §6 第 9 项"原生 tab 栏和 Metal 内容在 resize 时对不齐"，玻璃和不玻璃一样要验，不增加新的风险项。

### 4.2 现在能先做的

1. **第 1 阶段**（kelp-e2）：Swift 窗口的 `backgroundColor` 设成主题的 `terminal.bg`，切换主题、自动切换明暗时跟着更新。以后侧栏和 tab 栏的玻璃取样的就是这个颜色，和终端连成一片。成本很小。
2. **第 3 阶段**（kelp-e2）：右键菜单、sheet、tooltip 照原计划用系统控件，在 macOS 26+ 上自动是玻璃。**不要**为了统一外观，在 Rust 里自绘这些。
3. **第 4 阶段的设计稿**按玻璃来画：tab 条不画自己的底色，激活的 tab 用系统的选中样式；侧栏用系统 sidebar 的列表样式。可以先用本地 HTML 原型给用户看。
4. **测量原型**（kelp-b1）：在 `experiments/` 里写一个小的 Swift app（不进 workspace，不碰产品代码），只在安静窗口里由用户运行，见 §5。
5. **不做**：在 kelp-render 里模拟玻璃；在第 4 阶段之前给自绘 tab 栏加模糊效果。

## 5. 测法（放进下一个安静窗口，现在不测）

- **原型**：一个窗口，1600×1000 pt，在 5K 屏上。
  - 中间是 CAMetalLayer，由 display link 驱动，画法和 `render-bench steady --mode full` 相同：每帧整屏重画。
  - 左边一条 260 pt 的侧栏。
  - 原型不合成任何键鼠事件，开窗口的步骤由用户执行。
- **配置**：

| 编号 | 侧栏 | Metal 层 |
|---|---|---|
| A | 纯色 NSView（现状） | 不透明 |
| B | `NSGlassEffectView` regular，放在 Metal 层旁边 | 不透明 |
| C | `NSGlassEffectView` regular，盖在 Metal 层上（Metal 层铺满整个窗口） | 不透明 |
| D | 纯色 | 透明（不透明度 0.9），下面是 `NSVisualEffectView`（behind-window，`.underWindowBackground`） |
| E | 纯色 | 透明（不透明度 0.9），下面是 `NSGlassEffectView` regular（Ghostty 的做法） |

- **状态**：每种配置各量三种状态：
  - 静止：0 帧；
  - spinner：8 fps，只重画一个小区域；
  - 持续输出：60 fps 整屏重画。
- **指标**：
  - WindowServer 的 CPU：`top -l 0 -stats pid,command,cpu -pid <WindowServer>`，不需要 sudo；
  - GPU 功耗和整机功耗：`sudo powermetrics --samplers cpu_power,gpu_power,tasks -i 1000 -n 60`，要用户自己跑；
  - 原型进程自己的 CPU；
  - 帧间隔的 p99（display link 的时间戳）。
- **流程**：
  - 每组 60 秒，重复 3 次，配置的顺序打乱；
  - 屏幕亮度固定，接电源量一轮，电池量一轮；
  - 报告每组的中位数和极差。
- **判据**（建议）：B 相对 A，静止时 WindowServer CPU 和 GPU 功耗的增加在噪声以内，就采用 B。C 和 E 的数字只用来说明为什么不这么做；如果用户坚持要透明背景，再用 D 和 E 来选。

## 6. macOS 14 和 15 的退路

- 写成 `if #available(macOS 26, *)` 用系统的新外观，否则用 `NSVisualEffectView`：
  - 侧栏用 `.sidebar`；
  - tab 栏或 toolbar 用 `.titlebar` 或 `.headerView`；
  - blending mode 用 `.withinWindow`：只混同一窗口里它下面的东西，现在下面是窗口背景色。
- 【推断】用系统组件（toolbar、sidebar）时，同一份代码在 14、15 上自动是旧外观，在 26+ 上自动是玻璃，很多地方不需要自己写 `#available` 分支。只有直接用 `NSGlassEffectView` 的地方才需要。
- 最简单的退路是保持现在的纯色（主题的 chrome 颜色）。这也是第 4 阶段之前的样子。
- 无障碍：HIG 说，用户打开"减少透明度"或"增加对比度"时，玻璃的外观会跟着变。【待验证】`NSVisualEffectView` 是否也自动跟随；kelp-render 自己的透明背景（§7）肯定要自己读 `accessibilityDisplayShouldReduceTransparency`（`NSAccessibility.h`），打开时退回不透明。

## 7. 透明背景（`background-opacity`）和玻璃的关系

- 两件事是分开的：
  - 玻璃 tab 栏和侧栏，不需要终端透明。
  - 透明背景是让桌面透过终端显示出来，要改 kelp-render：
    - surface 的 `alpha_mode` 从 Opaque 改成 premultiplied；
    - 默认背景的格子带 alpha 输出；
    - CAMetalLayer 和窗口都要设成不透明 = NO。
- 只有当透明背景下面再放一层材质时，两者才发生关系：这就是 §5 的 D 和 E。按 HIG，这一层属于"app 背景"，应该用标准材质（D），不是 Liquid Glass（E）。Ghostty 两种都提供。
- 透明以后的代价：
  - 文字对比度下降；
  - 每帧都要和桌面混合（§3）；
  - 程序用显式背景色画的格子（Neovim、tmux）不透明，Ghostty 为此另有 `background-opacity-cells`。
- 建议：
  - 现在不做透明背景，等用户明确要了再做。
  - 要做的话，作为一个独立任务归 kelp-render（kelp-b1），配合 §5 的 D 和 E 两组数字，以及"减少透明度"时退回不透明。
  - 设置项名字沿用 Ghostty 的 `background-opacity`，导入时就能直接对上。

## 8. 已定和待定

orchestrator（kelp-f6）2026-10-21 定，用户可以推翻：

1. **玻璃不染主题色**，跟 HIG（Toolbars："Reduce the use of toolbar backgrounds and tinted controls"）。tab 栏和侧栏的主题键在 macOS 26+ 的原生 chrome 上不起作用，只管 14/15 的退路和第 4a 阶段之前的自绘 tab 栏，已经作为已知差异写进 `docs/design/kelp-render.md` §7.5。
2. **第 4 阶段拆成 4a 和 4b**：4a 是 tab 栏、侧栏、标题栏原生化，也就是玻璃，先做；4b 是多窗口。见 `docs/design/macos-shell.md` §5。
3. **测量原型**：等分屏的 equalize 修完后由 kelp-b1 写，放在 `experiments/`，用户在下一个安静窗口里运行（会弹窗口，自动测试里不跑）。

还没定的：

1. 透明背景做不做（§7），由 orchestrator 去问用户。
2. 窗口背景色用什么：§4.2 第 1 条建议用终端背景色（`terminal.bg`），这样玻璃侧栏取样出来和终端连成一片；但 `docs/research/theming.md` §5 建议用 chrome 背景色，因为改尺寸时露出来的边缘挨着 tab 栏。两者冲突，要 orchestrator 定。【推断】第 4a 阶段以后 chrome 背景色在 26+ 上不起作用（第 1 条），所以 26+ 上用终端背景色更合适。
