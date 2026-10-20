# kelp-shell 设计草案：窗口外壳、标题栏、主题、tab 位置

> 作者：kelp-22 · 2026-10-20 · 分支 `dev/kelp-shell` · 状态：第 1–7 节 orchestrator 已审（方案 A 通过，2026-10-20）；第 8、9 节待补
>
> 标注：【事实】有源码、实测或一手资料支撑；【实测】本机实验结果（Apple M5，macOS 27.0.1 26A434）；【推断】没有直接证据；【待验证】需要原型或用户手动确认。
>
> 范围：kelp-platform 的窗口外观部分、主题系统、tab 位置（上、左、右）。第 1–7 节是标题栏预研；第 8、9 节等 `docs/research/theming.md` 出来后补。
> 输入：`docs/research/ui-approaches.md` §5.2、`docs/design/kelp-render.md` §7.4–7.5，以及 kelp-aa 交来的标题栏笔记（2026-10-20）。

## 0. 结论速览

1. **标题栏用 winit 现成的三个参数**：`with_titlebar_transparent(true)`、`with_fullsize_content_view(true)`、`with_title_hidden(true)`。不需要自己写 ObjC，也不 fork winit。标题栏区域显示的就是我们自己画的内容，所以颜色自然跟着主题走。用户说的"白色标题栏配深色 tab 栏"的问题，靠这一步就能解决。
2. **默认不挂 NSToolbar，红绿灯留在系统给的位置，tab 栏高度等于系统标题栏的高度**（本机实测 32 pt，运行时读取，不写死）。这样不用挪按钮，resize、全屏、切换 key window 时都不会被 AppKit 放回原位。如果用户嫌 32 pt 太矮，退路是挂一个空的 `unifiedCompact` toolbar，高度变成 40 pt，按钮仍由系统居中（§2.3）。
3. **标题栏区域的鼠标事件全部进 winit 的视图**（实测，透明标题栏加铺满时）。所以拖动窗口和双击标题栏都由 Kelp 自己处理：kelp-platform 新增 `titlebar_mouse_down`，先看 clickCount，是双击就按系统设置执行缩放、最小化或者什么也不做，不是双击才开始拖动窗口（§2.4）。
4. **窗口区域的划分抽成 kelp-app 里的纯函数模块 `chrome.rs`**，按 tab 位置（上、左、右）算出 tab 栏、标题条、网格、拖动区和红绿灯让位。app.rs 只调用它，和 kelp-aa 的改动不重叠。
5. **外观**：主题的 `appearance` 通过 winit 的 `set_theme` 交给 NSWindow，这样红绿灯和原生控件的明暗跟主题一致。窗口背景色设成主题的终端背景色，live resize 时露出来的边缘不会闪白。

## 1. 现状

- 【事实】`crates/kelp-app/src/app.rs` 的 `create_window` 只设了标题、尺寸和 `visible(false)`，用的是标准标题栏。tab 栏画在内容区顶部，高 34 pt（`tabbar.rs` 的 `BAR_HEIGHT`），从 x = 0 开始。
- 【事实】`main.rs` 关掉了 winit 的默认菜单；`resumed` 里先 `disable_automatic_window_tabbing`，再装 kelp-platform 的菜单栏。
- 【事实】kelp-render 的 `grid_rect` 允许从 y = 0 开始（`kelp-render.md` §7.4），当初就是为了透明标题栏预留的，所以渲染端的接口不用改。
- 【事实】`Theme` 已经有 `appearance: Appearance { Dark, Light }`，app.rs 里有 `set_theme`，目前标着 `dead_code`。

## 2. 标题栏：AppKit 机制和实测

### 2.1 用到的机制

| 机制 | 作用 | 怎么设 |
|---|---|---|
| `NSWindowStyleMask::FullSizeContentView` | content view 铺满整个窗口，延伸到标题栏下面 | winit `with_fullsize_content_view(true)` |
| `titlebarAppearsTransparent` | 标题栏不画背景，露出下面的 content view | winit `with_titlebar_transparent(true)` |
| `titleVisibility = .hidden` | 不显示窗口标题文字。标题仍然要设，Window 菜单、Mission Control 和 Dock 都会用到 | winit `with_title_hidden(true)` |
| `NSWindow.appearance` | 决定红绿灯、原生控件和 sheet 的明暗 | winit `Window::set_theme(Some(..))`；传 `None` 表示跟随系统 |
| `NSWindow.backgroundColor` | 内容还没画出来时露出的颜色，比如 live resize 的边缘 | winit 没有对应 API，由 kelp-platform 新增（§6） |
| `contentLayoutRect` | 不被标题栏挡住的那部分区域，用来反推标题栏高度 | kelp-platform 读取 |
| `standardWindowButton(.close/.miniaturize/.zoom)` | 红绿灯三个按钮，读它们的 frame 就知道要让出多少位置 | kelp-platform 读取 |
| `performWindowDragWithEvent:` | 从一次 mouseDown 开始拖动窗口 | winit `drag_window()` 内部就用它（`window_delegate.rs:1170`） |

【事实】winit 0.30.13 的 `WindowAttributesExtMacOS` 里有上面这三个创建参数，还有 `with_titlebar_hidden`、`with_titlebar_buttons_hidden`、`with_movable_by_window_background`；没有 toolbar 相关的 API（kelp-aa 已核实，我复查过 `src/platform/macos.rs` L282–L306）。

### 2.2 实测数据

原型：`crates/kelp-platform/examples/titlebar_probe.rs`。窗口只创建、不显示（activationPolicy 设成 Prohibited 后重量了一遍，数字不变），在 1000×640 的 content rect 上量了五种配置。坐标单位是 pt，原点在 content view 左上角，y 向下。

| 配置 | 标题栏高度 | 红绿灯（close / mini / zoom 的 x，宽 14） | 按钮垂直中心 | 按钮右缘 | 标题栏空白处的点击落在 |
|---|---|---|---|---|---|
| 标准标题栏（现状） | 32 | 9 / 32 / 55 | 标题栏内 | 69 | `NSTitlebarView`（系统处理） |
| 透明 + 铺满 | 32 | 9 / 32 / 55 | y = 16 | 69 | **content view** |
| 透明 + 铺满 + toolbar `unifiedCompact` | 40 | 12 / 35 / 58 | y = 20 | 72 | content view |
| 透明 + 铺满 + toolbar `unified` | 52 | 19 / 42 / 65 | y = 26 | 79 | content view |
| 透明 + 铺满 + toolbar `expanded` | 48 | 9 / 32 / 55 | y = 16 | 69 | content view |

【实测】结论：

- 透明加铺满之后，按钮正好垂直居中在一条 32 pt 高的条里。如果 tab 栏也是 32 pt，按钮就天然居中，不用挪。
- 挂空 toolbar 时，按钮也由系统居中在更高的条里（compact 40，unified 52），点击同样落在 content view 上，空 toolbar 不会抢 tab 的点击。
- 点在红绿灯上时，命中的是系统的 `_NSThemeCloseWidget`，不会进 winit 视图，按钮功能不受影响。

【待验证】这些数据都是在窗口**显示之前**量的。`--show` 模式会把窗口弹出来再量一遍，但它会抢焦点，只能由用户手动运行（§7 第 1 项）。

### 2.3 方案比较：tab 栏和红绿灯放在同一行

| | (A) 透明 + 铺满，tab 栏 32 pt（**推荐默认**） | (B) 再挂空 toolbar（`unifiedCompact`，40 pt） | (C) 手动挪按钮 |
|---|---|---|---|
| 按钮位置 | 系统默认（y 中心 16），正好在 32 pt 条的中线上 | 系统居中到 40 pt 条的中线 | 自己改 frame |
| resize、全屏、key window 变化 | 不用管 | 不用管 | 【事实】AppKit 会重新布局，把按钮放回原位，要监听通知后再挪一次（kelp-aa 笔记；Tauri 插件就是这么做的） |
| tab 栏高度 | 32 pt（现在是 34，要减 2） | 40 pt | 随意 |
| 风险 | 32 pt 偏矮：tab 胶囊上下各留 4 pt 后只剩 24 pt | 【推断】macOS 26 起 toolbar 可能有 glass 背景或分隔线，空 toolbar 会不会画出东西要人眼看；全屏时 toolbar 会进顶部的 reveal 区 | 代码最多，跟随系统版本修 bug 的负担最大 |

推荐 (A)，理由：

1. 没有任何要跟 AppKit 对着干的地方；
2. 标题栏高度在运行时读取，系统版本改了尺寸（macOS 26 改过）也能自动跟上；
3. 2 pt 的差别肉眼几乎看不出来。

(B) 留作配置项（比如 `window.titlebar = "compact"`），等用户看过 `--show` 的效果再决定要不要做。(C) 不做。

### 2.4 拖动和双击

- 【实测】透明加铺满后，标题栏空白处的点击落在 content view，也就是 winit 视图上。系统不会再替我们拖窗口、处理双击，这件事归 Kelp 自己。
- **拖动区**：tab 栏和标题条（§4）里，不落在 tab、关闭按钮、加号上的位置。命中测试由 `chrome.rs` 和 `tabbar::hit` 给出（纯函数）。
- **按下时的处理（方案 1，先实现）**：app 收到左键按下，如果落在拖动区，就调 `kelp_platform::titlebar_mouse_down(ns_view)`。这个函数读当前的 NSEvent，**先判断双击，再决定拖不拖**：
  - `clickCount == 2`：按系统设置执行双击动作，不拖；
  - `clickCount` 为 1，或者 ≥ 3：调 `performWindowDragWithEvent:`。
  - 用 clickCount 判断双击，而不是 app 自己计时，这样双击间隔跟随系统设置。
- **方案 2（方案 1 拿不到 clickCount == 2 时改用）**：如果实测发现第一次按下时的 `performWindowDrag` 吃掉了第二次点击，clickCount 永远到不了 2，就改成"移动超过阈值才开始拖"：
  - 按下时不拖，只记下按下的位置，同时照常检查 clickCount，是 2 就执行双击动作；
  - 鼠标按住移动，并且离按下点超过阈值（3 pt，和系统拖动阈值同一量级）时，再用这一次 mouseDragged 事件调 `performWindowDragWithEvent:`；
  - 松开之前没有超过阈值，就什么也不做。
  
  对应的 API 拆成 `titlebar_mouse_down` 和 `titlebar_mouse_dragged`，按下和拖动的状态由 app 记在 `chrome` 的拖动状态里。代价是拖动的头 3 pt 窗口不跟手。哪个方案生效，以 §7 手动验证第 3 项的结果为准，结果写回本节。
- **双击动作的系统设置**：
  - 【事实】键是全局域的 `AppleActionOnDoubleClick`。El Capitan 起取值有 `Maximize`（缩放）、`Minimize`、`None`。Chromium（BSD）的做法是：`Minimize`、`Maximize` 各自映射，其他值一律当作不动作（[appkit_utils.mm](https://chromium.googlesource.com/chromium/src/+/7a66b24/ui/base/cocoa/appkit_utils.mm)）。
  - 【事实】macOS 15 起系统设置里多了 **Fill**（选项有填充、缩放、最小化、无操作）。Zed 的提交说明里写着 Apple 没有公开 Fill 的 API（[commit](https://git.secluded.site/zed/commit/0ee900e8fbdb9643552e0504cb6c3e9daa2df5bf)）。Zed 是 GPL，只看了提交说明，没看代码。
  - 【实测】本机没有设置这个键（`defaults read -g AppleActionOnDoubleClick` 报 not found），旧键 `AppleMiniaturizeOnDoubleClick` 是 0。orchestrator 也读了一遍，结果相同。
  - **Fill 待查**：它存成什么字符串，以及键不存在时系统默认是 Zoom 还是 Fill，都还不知道。第一版不追。
  - 处理规则（orchestrator 2026-10-20 定）：
    - `Minimize` → `miniaturize:`；
    - `None`、`Do Nothing` → 不动作；旧键 `AppleMiniaturizeOnDoubleClick` 为真、新键不存在 → `miniaturize:`；
    - **键不存在，或值认不出来 → `zoom:`**（和 winit 的 `set_maximized` 一样）。和 Chromium 有一处不同：Chromium 把认不出来的值当作不动作。这里按 zoom 处理，因为 Fill 很可能就是"认不出来的值"，zoom 比不动作更接近 Fill 的效果。
    - 查到 Fill 的取值后再加一条。【推断】那时可以调用系统插进 Window 菜单的 "Fill" 菜单项的 action，不依赖私有 selector。
  - `DoubleClickAction` 先只有 `Zoom`、`Minimize`、`None` 三个值。
  - 解析写成纯函数 `parse_double_click_action(Option<&str>, legacy_minimize: bool)`，可以做单元测试。
- 【待验证】winit 在 `mouseDown:` 里同步分发 `MouseInput`，所以 app 处理事件时 `NSApp.currentEvent` 就是这次按下（winit 自己的 `drag_window` 也依赖这一点）。`titlebar_mouse_down` 会先检查当前事件是不是左键按下，不是就什么也不做。

### 2.5 全屏

- 【事实】winit 的原生全屏走 `toggleFullScreen:`，进出全屏时会发 `Resized`。
- 【推断】原生全屏时红绿灯和标题栏都隐藏，鼠标移到屏幕顶部时，系统从上面滑出菜单栏和标题栏，盖在内容上。Warp #5800 就是全屏时菜单栏盖住了 tab。
- 处理方式：
  - `titlebar_metrics` 在 styleMask 含 `FullScreen` 时返回 `buttons: None`，`chrome.rs` 就把红绿灯的让位收回，tab 栏从 x = 0 开始；
  - 标题栏高度这时按 0 处理，tab 栏贴着屏幕顶边；
  - 第一版**不让出菜单栏高度**。滑出的菜单栏会不会盖住 tab、盖住后能不能点到，交给用户验证（§7 第 5 项），有问题再改。
- 每次 `Resized` 和 `ScaleFactorChanged` 都重新调一次 `titlebar_metrics`，读几个 frame 的开销可以忽略。

### 2.6 外观和窗口背景

- 【事实】winit 的 `set_theme(Some(Dark|Light))` 设置 `NSWindow.appearance`；`set_theme(None)` 跟随系统，系统切换时发 `WindowEvent::ThemeChanged`。
- 【事实】有一个坑：窗口设过显式 appearance 之后，winit 会**忽略** `effectiveAppearance` 的变化，不再发 `ThemeChanged`（`window_delegate.rs` L462–L466）。所以：
  - 主题固定时：`set_theme(Some(theme.appearance))`，红绿灯明暗跟主题走，不需要监听系统；
  - 跟随系统时：`set_theme(None)`，收到 `ThemeChanged` 再切换浅色/深色那一套主题。
  - 从固定切到跟随时，先 `set_theme(None)`，再用 `window.theme()` 读一次当前值。
- 窗口背景色设成主题的 `terminal.bg`。live resize 时 wgpu 还没画出新的一帧，露出来的边缘就是这个颜色。【推断】winit 默认是 `windowBackgroundColor`，浅色模式下是白色，深色主题时会闪一下白边。
- 【推断】窗口失去焦点时，原生标题栏会变淡。我们的 tab 栏也要有对应的"非活动"颜色，app 已经能收到 `Focused` 事件。要在 `UiColors` 里加 token，等第 8 节写完后，把所有要加的 token 一次性和 kelp-31 对齐，不零散地加。
- 【推断】macOS 26 起窗口圆角变大。竖排侧栏的左下角和顶部 tab 栏的左上角会被裁掉一部分；左上角本来就是红绿灯，问题不大，但侧栏底部的内容要留边距。

## 3. 和 winit 的配合

- 窗口属性（app.rs `create_window`）：

  ```rust
  #[cfg(target_os = "macos")]
  let attrs = attrs
      .with_titlebar_transparent(true)
      .with_fullsize_content_view(true)
      .with_title_hidden(true);
  ```

- 创建后：`set_theme(..)`（§2.6），然后调 `kelp_platform::set_window_background(ns_view, bg)`，再读 `titlebar_metrics(ns_view)`，交给 `chrome.rs`。
- 事件：
  - `Resized`、`ScaleFactorChanged`：重读 metrics，重算 chrome；
  - `ThemeChanged`：只在跟随系统时处理；
  - `Focused`：切换 tab 栏的活动/非活动颜色；
  - `MouseInput` 落在拖动区：调 `titlebar_mouse_down`。
- `inner_size` 在铺满模式下包含标题栏区域，`window_rect` 从 y = 0 开始。网格区域由 `chrome.rs` 扣掉 tab 栏或标题条。
- 不需要 fork winit。【推断】用到的只有现成的创建参数、`set_theme`，以及 kelp-platform 里拿 ns_view 调 AppKit 的几个小函数，和 Services、无障碍补丁的做法一样。

## 4. tab 位置和窗口区域划分（`chrome.rs`）

三种位置下，**窗口顶部都留一条和系统标题栏一样高的横条**：

- 红绿灯放在这一条的左端；
- 这一条也是拖动区；
- 网格一律从它下面开始。

| 位置 | 顶部横条 | 侧栏 | 红绿灯在哪 | 网格 |
|---|---|---|---|---|
| 上（默认） | tab 栏，全宽；tab 从红绿灯右缘加间距处开始 | 无 | 横条左端 | 横条以下，全宽 |
| 左 | 侧栏的头部（宽 = 侧栏宽），放红绿灯和 "+"；右边接一条**标题条**，显示当前 pane 的标题 | 左侧，从头部往下排 tab | 侧栏头部左端 | 标题条以下、侧栏右侧 |
| 右 | 标题条，从窗口左边到侧栏，左端让出红绿灯 | 右侧，顶部是放 "+" 的头部 | 标题条左端 | 标题条以下、侧栏左侧 |

- 和 kelp-aa 的建议相比，我把"左边时右侧留约 28 pt 拖动条"统一成了"和标题栏一样高的标题条"。这样三种布局的网格顶边一致，切换位置时网格行数不会跳。标题条还兼做"当前 pane 标题"的显示位置，竖排 tab 很窄，标题本来就容易被截断。
- **备选：竖排时不留标题条**。Arc 这类产品的做法是红绿灯放在侧栏顶部，网格从窗口顶边开始，竖排时更省空间（多出一行左右）。代价有两个：
  - 网格顶边随 tab 位置变化，切换位置时行数会跳；
  - 右侧布局时红绿灯会压在网格上，所以这个备选只适用于左侧布局。
  
  第一版按上面的方案做，`chrome.rs` 留一个 `title_strip: bool` 开关，这样备选的成本只是一条分支和对应的测试。等用户看到实际效果再选。
- 侧栏默认宽 220 pt，可以拖动边缘调整（后续），限制在 160–400 pt 之间。
- `chrome.rs` 的接口（纯函数，单元测试覆盖三种布局、全屏、窗口很窄的情况）：

  ```rust
  pub enum TabPlacement { Top, Left, Right }

  pub struct ChromeInput {
      pub window: Size,                // 逻辑 pt
      pub placement: TabPlacement,
      pub titlebar_height: f32,        // 来自 titlebar_metrics；全屏为 0
      pub buttons: Option<Rect>,       // 红绿灯区域；全屏为 None
      pub sidebar_width: f32,
  }

  pub struct Chrome {
      pub tab_strip: Rect,             // tab 栏（上）或侧栏（左、右）
      pub tab_origin: f32,             // 第一个 tab 开始的位置：上为 x，左右为 y
      pub title_strip: Option<Rect>,   // 只在左、右时有
      pub grid: Rect,
      pub drag: Vec<Rect>,             // 再扣掉 tab、按钮的命中区，由 tabbar::hit 判定
  }

  pub fn layout(input: &ChromeInput) -> Chrome;
  ```

- `tabbar.rs` 的 `layout(count, width, active)` 改成接收 `Chrome` 给出的区域和方向：横排沿 x 均分，竖排沿 y 排固定高度的行。`hit`、`build` 按方向分支。动 tabbar.rs 和 app.rs 之前，先把函数清单发给 kelp-aa（他那边只剩一行 `BYPASS_ICON` 的改动）。

## 5. 配置项（草案，等第 8 节一起定）

接在 kelp-aa 的 `config.rs` 上，需要改 `KNOWN`、`RawConfig`、`Config` 三处：

```toml
[window]
tab_position = "top"        # top | left | right
titlebar = "native"         # native（§2.3 的 A）| compact（B，40 pt）—— B 做不做待定

[theme]
# 见第 8 节
```

键名风格：【事实】kelp-aa 现有的键（`[font]` 下的 `family`、`size`、`fallback`）都是单个单词，还没有多词键的先例；`RawConfig` 直接用 serde 按字段名反序列化，没有 `rename_all`。所以多词键用 **snake_case**（`tab_position`），和 Rust 字段名一致，不用加 rename。全文件统一用这一种。枚举值用小写单词。

【待定】键名风格还没最终确定。【事实】Otty 的 config.toml 用的是 Ghostty 那套扁平的 kebab-case 键名（`font-family`、`palette-0`），用户问过能不能从 Otty、Ghostty 导入配置。最终风格等调研的"配置导入和互通"一节出来，由 orchestrator 和用户确认；在那之前，新键照现有的 snake_case 写。

## 6. kelp-platform 新增的 API

都放在新文件 `src/macos/window.rs` 里，入参和现有函数一样，是 winit 给的 `ns_view`，内部用 `view.window()` 取 NSWindow。平台无关的类型放在 `src/window.rs`，以后 Windows/Linux 实现同一组函数。

```rust
/// 逻辑 pt，原点在 content view 左上角，y 向下
pub struct Rect { pub x: f64, pub y: f64, pub w: f64, pub h: f64 }

pub struct TitlebarMetrics {
    /// 标题栏高度；全屏时为 0
    pub height: f64,
    /// 红绿灯三个按钮的并集；全屏或按钮隐藏时为 None
    pub buttons: Option<Rect>,
}

pub enum DoubleClickAction { Zoom, Minimize, None }   // Fill 待查（§2.4）

pub unsafe fn titlebar_metrics(ns_view) -> Option<TitlebarMetrics>;
/// 在拖动区按下左键时调用：先看 clickCount，双击执行系统设置的动作，否则开始拖动窗口
pub unsafe fn titlebar_mouse_down(ns_view);
// 只有换成 §2.4 方案 2 时才加：pub unsafe fn titlebar_mouse_dragged(ns_view);
pub fn double_click_action() -> DoubleClickAction;           // 读 NSUserDefaults
pub fn parse_double_click_action(value: Option<&str>, legacy_minimize: bool) -> DoubleClickAction; // 纯函数
pub unsafe fn set_window_background(ns_view, rgb: [u8; 3]);
```

- 不新增外观 API：winit 的 `set_theme` 够用。
- 【待对齐】`Rect` 是否复用 kelp-render 的 `Rect`？kelp-platform 现在不依赖 kelp-render，我倾向在 platform 里自己定义一个最小结构，由 app 负责转换，不给 platform 增加依赖。

## 7. 测试和手动验证

**自动测试（不开窗口）**

| 测试 | 位置 | 内容 |
|---|---|---|
| 区域划分 | `kelp-app/src/chrome.rs` 单元测试 | 三种位置下各区域互不重叠、拼起来覆盖整个窗口；红绿灯不和任何 tab 重叠；全屏时让位收回；窗口比侧栏还窄时不出现负宽度 |
| tab 布局 | `tabbar.rs` 单元测试 | 竖排的命中测试、滚动、活动 tab 完整露出 |
| 双击设置解析 | `kelp-platform` 单元测试 | `Maximize` / `Minimize` / `None` / 缺失 / 旧键 / 未知值 |
| 标题栏几何 | `kelp-platform/tests/macos_titlebar.rs`（harness = false，主线程） | 用**不显示**的 NSWindow 跑 `titlebar_metrics`：高度等于 `contentLayoutRect` 推出来的值，按钮在标题栏内并且垂直居中；标题栏空白处的 hitTest 落在 content view 上（系统行为变了会第一时间发现） |
| 渲染 | kelp-render 离屏 golden | 三种位置的 tab 栏截图，浅色和深色各一张 |

**用"不显示的 NSWindow"做自动测试时的约束**（orchestrator 2026-10-20 定，以后改这类测试都要遵守）：

1. 拿到 `NSApplication` 之后、创建任何窗口之前，立刻设 `activationPolicy = Prohibited`。这样不出 Dock 图标，app 也不会被激活。
2. 绝不调用 `orderFront`、`makeKey`、`makeKeyAndOrderFront`、`activate`。测试里断言每个窗口的 `isVisible()` 始终是 false。
3. 用 harness = false 的独立测试，在主线程上跑，只在 macOS 下编译。
4. 弹出真实窗口的代码（比如 `titlebar_probe --show`）只能放在 example 里由人手动运行，不能进 `cargo test`。

`titlebar_probe` 不带参数时也遵守 1、2 两条。

**手动验证（交给用户）**

1. `cargo run -p kelp-platform --example titlebar_probe -- --show --seconds 30`：会弹出 6 个窗口（现状、方案 A、方案 B 三种，浅色一列、深色一列，背景是对应主题的 tab 栏颜色），30 秒后自动退出。请看：
   - 方案 A（transparent+fullsize）和方案 B（unifiedCompact）的窗口顶部，有没有多余的线或毛玻璃；
   - 喜欢 32 pt 还是 40 pt；
   - 浅色一列里，红绿灯和背景的对比是否正常。

   终端里 `# after display` 之后的数字，和 §2.2 的表对比是否一致。
2. 接入后在 Kelp 里看：
   - 标题栏和 tab 栏是不是同一种颜色；
   - 系统在浅色和深色之间切换时，红绿灯、tab 栏、终端是否一起变化；
   - 窗口失焦时 tab 栏是否变淡。
3. 拖动和双击：
   - 在 tab 栏空白处、竖排时的标题条上按住拖，窗口应该跟着走；
   - 在 tab 上按住拖，不应该拖动窗口（以后这是拖 tab 排序）；
   - 在 tab 栏空白处双击，窗口应该缩放，和在 Finder 标题栏上双击的效果一样。**如果双击只是拖了一下、窗口没有缩放**，说明方案 1 拿不到 clickCount 2，要换成 §2.4 的方案 2。
4. 双击设置（可选）：在 系统设置 → 桌面与程序坞 →「连按窗口标题栏以」里改成"最小化"和"无操作"，再在 tab 栏空白处双击，效果应该和 Finder 一致。Fill 待查，不用测。
5. 全屏：
   - 进入原生全屏，tab 栏应该从最左边开始（不再给红绿灯让位）；
   - 鼠标移到屏幕顶部时，滑出的菜单栏会不会盖住 tab，被盖住时还能不能点到 tab；
   - 退出全屏后，红绿灯和 tab 栏的位置要恢复原样。
6. 三种 tab 位置各跑一遍 1–3 项。

## 8. 主题系统（待补）

等 `docs/research/theming.md`。已知的约束：

- 要覆盖终端配色、自绘 UI 和标题栏，跟随系统浅色/深色；
- 用户的电脑用浅色模式；
- 调色板数据归内核，解析归渲染端（kelp-core 取舍 7）；
- UI 颜色 token 的增减要先找 kelp-31。

## 9. 配置文件扩展和热重载（待补）

已知要写进来的事：

- 【事实】字体现在只在创建 Renderer、改字号或改 scale 时重建。热重载要换 family 或 fallback，需要 kelp-31 加 `set_font` 接口（kelp-aa 交接）。字体回退已在 main 9fe19ac。
- 【事实】`reload_fonts` 不重建 `UiTextSystem`，所以热重载后 UI 文字不会更新。kelp-31 会在对齐 `set_font` 时一起解决（orchestrator 2026-10-20）。
- `Config` 实现了 `PartialEq`。热重载的流程是：文件变化 → 重新 `load` → 发 `UserEvent` → 比较新旧配置，按差异重建字体、换调色板或者重算 chrome。
- 配置导入和互通（Otty、Ghostty）：等调研出来。
