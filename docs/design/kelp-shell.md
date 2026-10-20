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
- 【推断】用户在系统设置里开了"全屏时始终显示菜单栏"时，标题栏可能一直压在内容上，不是只在鼠标移上去时才滑出来。
- 处理方式：
  - `titlebar_metrics` 全屏时也照常读 `contentLayoutRect`，不直接返回 0：标题栏没压在内容上时，读出来就是 0；一直压着时，tab 栏照样让出这一段高度；
  - 红绿灯只算还在我们窗口里的按钮。【推断】全屏时系统把按钮挪到另建的标题栏窗口里，这时 `buttons` 为 None，`chrome.rs` 就把红绿灯的让位收回，tab 栏从 x = 0 开始；
  - 标题栏高度为 0 时，tab 栏用 `FALLBACK_STRIP`（32 pt）的高度，贴着屏幕顶边；
  - 第一版**不让出菜单栏高度**。滑出的菜单栏会不会盖住 tab、盖住后能不能点到，交给用户验证（§7 第 5 项），有问题再改。
- 每次 `Resized` 和 `ScaleFactorChanged` 都重新调一次 `titlebar_metrics`，读几个 frame 的开销可以忽略。【推断】进出全屏的动画结束时、窗口刚显示出来时，标题栏几何可能在最后一次 `Resized` 之后才变，所以 app 在每轮事件之后（`about_to_wait`）再读一次，结果变了才重排；创建窗口时也是先 `set_visible(true)` 再读。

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
      pub width: f32,                  // 窗口内容区，逻辑 pt
      pub height: f32,
      pub placement: TabPlacement,
      pub titlebar_height: f32,        // 来自 titlebar_metrics；为 0 时用 FALLBACK_STRIP
      pub buttons: Option<Rect>,       // 红绿灯区域；全屏或没有时为 None
      pub sidebar_width: f32,          // 限制在 160–400
      pub title_strip: bool,           // 左侧布局是否留标题条（上面的备选）；右侧忽略
  }

  pub struct Chrome {
      pub tab_strip: Rect,             // tab 栏（上）或整条侧栏（左、右，含头部）
      pub strip_height: f32,           // 顶部横条的高度
      pub reserve_x: f32,              // 横条里内容可以开始的 x：红绿灯右缘加间距，没有时为 0
      pub title_strip: Option<Rect>,   // 左、右布局时网格上方的标题条
      pub grid: Rect,
      pub drag: Vec<Rect>,             // 再扣掉 tab、按钮的命中区，由 tabbar::hit 判定
  }

  pub fn layout(input: &ChromeInput) -> Chrome;
  ```

  输入里的 NaN 和无穷大换成默认值（侧栏宽用 220、标题栏高用 `FALLBACK_STRIP`、按钮当作没有），`reserve_x` 限制在 0 到窗口宽之间。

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

键名风格：【事实】kelp-aa 现有的键（`[font]` 下的 `family`、`size`、`fallback`）都是单个单词，还没有多词键的先例；`RawConfig` 直接用 serde 按字段名反序列化，没有 `rename_all`。所以多词键用 **snake_case**（`tab_position`），和 Rust 字段名一致，不用加 rename。暂定全文件统一用这一种。枚举值用小写单词。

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
| 区域划分 | `kelp-app/src/chrome.rs` 单元测试 | 三种位置下各区域互不重叠、拼起来覆盖整个窗口；拖动区和网格不相交；红绿灯不和任何 tab 重叠；全屏时让位收回；窗口比侧栏还窄时不出现负宽度；NaN、无穷大的输入换成默认值 |
| tab 布局 | `tabbar.rs` 单元测试 | 竖排的命中测试、滚动、活动 tab 完整露出 |
| 双击设置解析 | `kelp-platform` 单元测试 | `Maximize` / `Minimize` / `None` / 缺失 / 旧键 / 未知值 |
| 标题栏几何 | `kelp-platform/tests/macos_titlebar.rs`（harness = false，主线程） | 用**不显示**的 NSWindow 跑 `titlebar_metrics`：高度等于 `contentLayoutRect` 推出来的值，按钮在标题栏内并且垂直居中；内容视图换成翻转的视图（winit 的视图就是翻转的）时结果不变；标题栏空白处的 hitTest 落在 content view 上（系统行为变了会第一时间发现） |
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
   - 在 tab 栏空白处双击，窗口应该缩放，和在 Finder 标题栏上双击的效果一样。**如果双击只是拖了一下、窗口没有缩放**，说明方案 1 拿不到 clickCount 2，要换成 §2.4 的方案 2；
   - 按住 Ctrl 在 tab 栏空白处点击，窗口不应该被拖动，也不应该缩放（Ctrl+点击等于右键）；
   - 拖动窗口松开之后（松开的事件可能被拖动吃掉），马上点一个 tab、点 tab 的 ×、在网格上 Cmd+点击链接，都应该一次就生效，不需要先多点一下。
4. 双击设置（可选）：在 系统设置 → 桌面与程序坞 →「连按窗口标题栏以」里改成"最小化"和"无操作"，再在 tab 栏空白处双击，效果应该和 Finder 一致。Fill 待查，不用测。
5. 全屏：
   - 进入原生全屏，tab 栏应该从最左边开始（不再给红绿灯让位）；
   - 鼠标移到屏幕顶部时，滑出的菜单栏会不会盖住 tab，被盖住时还能不能点到 tab；
   - 退出全屏后，红绿灯和 tab 栏的位置要恢复原样，不用动鼠标或者改窗口大小就该是对的（进出全屏后、窗口刚打开时，tab 栏都不应该先停在旧位置）；
   - 在 系统设置 → 控制中心 →「自动隐藏和显示菜单栏」里选"永不"（全屏时也一直显示菜单栏），再进全屏：tab 栏不应该被标题栏或菜单栏盖住，tab 能点到。
6. 三种 tab 位置各跑一遍 1–3 项。
7. 组字时的快捷键（命令表接入后）：用简体拼音输入 `ni` 但不上屏，再分别按 Cmd+T、Cmd+1、Cmd+V。每次命令都应该执行，组字被丢掉、候选窗消失，新 tab 里没有落进"你"或 "ni"（§10.3）。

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

## 10. 命令表（草案，待 orchestrator 审）

依据：用户已定"菜单栏、右键菜单、命令面板、快捷键共用一份命令表"（`kelp-core.md` 末尾）。本节只写设计，代码等 kelp-aa 那批合入 main、我 rebase 之后再动。现状以 kelp-aa 的 `13e4c74` 为准。

### 10.1 现状盘点

【事实】命令表已经有了，在 `crates/kelp-app/src/commands.rs`：

- `Action` 枚举，加上静态表 `COMMANDS: &[Command]`。每条命令有标题（sentence case，有测试检查）、所在菜单 `MenuSlot`、`separator_before`，以及 mac 和其他平台各一组快捷键。每组的第一个显示在菜单上，其余是别名。
- `lookup(platform, key, mods)` 要求修饰键完全相等才算命中（多按一个 Option 就不算，留给内核）。`runs_on(action, repeat)` 规定只有切 tab 和翻页会跟着按键自动重复。`menu_bar()` 从表生成 `MenuBarSpec`，`CommandId` 就是命令在表里的下标。
- 测试：快捷键查找、平台差异、没有两条命令共用一个快捷键、菜单 id 能映射回命令、自动重复规则、标题是 sentence case。

| 命令 | macOS | 其他平台 | 菜单 | 自动重复 |
|---|---|---|---|---|
| New tab | Cmd+T | Ctrl+Shift+T | Shell | 否 |
| Close tab | Cmd+W | Ctrl+Shift+W | Shell | 否 |
| Copy | Cmd+C | Ctrl+Shift+C | Edit | 否 |
| Paste | Cmd+V | Ctrl+Shift+V | Edit | 否 |
| Scroll up / down one page | Shift+PageUp / PageDown | 同左 | View | 是 |
| Scroll to top / bottom | Cmd+↑ / Cmd+↓ | 无 | View | 否 |
| Show previous / next tab | Cmd+Shift+[ / ]（`{` `}` 是别名） | Ctrl+Shift+Tab / Ctrl+Tab | Window | 是 |
| Select tab 1–8、Select last tab | Cmd+1–8、Cmd+9 | Alt+1–8、Alt+9 | Window | 否 |
| Quit | Cmd+Q | 无 | 应用菜单（平台放） | 否 |

各条路径在哪里：

- **菜单栏**：`kelp-platform/src/macos/menu.rs`。
  - 应用菜单（About、Services、Hide、Hide others、Show all、Quit）由平台生成，Window 菜单的 Minimize、Zoom、Bring all to front 由平台补上。
  - **只有带 Cmd 的快捷键会装成 key equivalent**。【事实】给 Shift+PageUp 装了 key equivalent 之后，不带 Shift 的 PageUp 也会被菜单吃掉（`tests/macos_menu.rs`）。
  - 菜单项点击后回调 `(CommandId, is_repeat)`，app 发 `UserEvent::Command`，最后进 `App::perform`。
- **键盘**：`app.rs` 的 `handle_key`。
  - 松开：按 `held_keys` 只把"按下时交给过内核"的键交给内核。
  - 按下：先 `commands::lookup`，命中就按 `runs_on` 判断后执行 `perform`，不命中再交给内核编码（`keymap::from_winit`，kitty 协议也在这里）。
  - 子进程已退出时，按普通键会关掉 tab（`closes_exited_tab`），这条不走命令表。
- **执行**：`App::perform(action)` 一个 match 处理全部命令，菜单和键盘两条路径都汇到这里。
- **还没有的**：
  - 右键菜单：没有处理右键；
  - 命令面板；
  - 字号加减（Cmd+= / Cmd+- / Cmd+0）：不在表里，代码里也没有字号命令；
  - Select all、Find、Clear、Rename tab、Open config、Reload config、Toggle full screen；
  - 菜单项的启用状态：没有 `validateMenuItem`，所有项永远可点。

### 10.2 命令表的结构

在现有 `Command` 上扩展，不推倒重来。执行仍然集中在 `App::perform`，表里只放数据。

```rust
pub struct Command {
    pub action: Action,
    /// 稳定的字符串 id，给配置文件改快捷键、命令面板搜索和日志用。表里的下标会随增删变化，
    /// 不能给用户用。命名照现行规则写成 snake_case（如 "new_tab"、"select_tab_1"），
    /// 最终风格等调研的导入一节（§5 待定）。
    pub id: &'static str,
    pub title: &'static str,                 // 英文 sentence case，不带感叹号
    pub mac: &'static [Chord],
    pub other: &'static [Chord],
    /// 什么时候可用。决定菜单项是否变灰、命令面板里是否列出、快捷键是否消费按键（§10.3）
    pub when: When,
    /// 不可用时按键怎么处理：true 表示放给终端，就像没绑定过（Ghostty 的 `performable`），
    /// 这样的命令不能装 key equivalent（§10.3 实测）；false 表示吃掉按键。第一版全是 false
    pub pass_through_when_unavailable: bool,
    pub repeat: bool,                        // 取代 runs_on 里的 match
    pub places: &'static [Place],            // 出现在哪些菜单
}

pub enum When {
    Always,
    HasSelection,      // Copy
    HasTab,            // Close tab
    MultipleTabs,      // 上一个 / 下一个 tab
    TabExists(usize),  // Select tab N
                       // Select last tab 用 HasTab：有 tab 就能选到最后一个
    HasLinkUnderPointer, // 右键菜单里的 Open link / Copy link
}

pub enum Place {
    MenuBar { menu: MenuSlot, separator_before: bool },
    TerminalContextMenu,   // 终端区右键
    TabContextMenu,        // tab 上右键
    Palette,               // 命令面板（还没做，先占位）
}
```

- **启用条件是纯函数** `when.holds(&CommandContext)`。`CommandContext` 是 app 每次状态变化时更新的一份小快照：有没有选区、tab 数量、活动 tab 序号、指针下有没有链接、是否在组字。菜单、命令面板、键盘三条路径都读这一份。
- **菜单项变灰**：kelp-platform 的 `KelpMenuTarget` 加上 `validateMenuItem:`，回调 app 给的 `Fn(CommandId) -> bool`，由 app 用上面那份快照回答。AppKit 在打开菜单和匹配 key equivalent 时都会调它。
- **右键菜单**：kelp-platform 新增 `popup_context_menu(ns_view, &[MenuItemSpec], at)`，复用 `MenuItemSpec` 和 `MenuTarget`，内容由 `places` 生成。Services 子菜单由系统补上（`ui-approaches.md` §3 第 2 点）。
- **命令面板**：只读这张表（标题、id、当前快捷键、`when`），第一版不做 UI。
- **哪些命令不进表**：
  - 退出后按任意键关 tab（`closes_exited_tab`），它是 pane 的状态，不是命令；
  - 鼠标操作，比如点 tab、拖窗口。
- 第一批要补进表的：字号加减（Cmd+=、Cmd+-、Cmd+0，需要 kelp-31 的 `set_font_size` 或同类接口）、Select all、Toggle full screen、Open config。其他项等功能本身做出来再加。

### 10.3 快捷键分发顺序

**macOS 上一次按键的路径**（【事实】来自 winit 源码和现有测试；【推断】的地方单独标出）：

1. `NSApplication sendEvent:` 先把带 Cmd 的按键当作 key equivalent 处理：先问 key window 的视图树（`performKeyEquivalent:`），再问主菜单。【事实】winit 的视图没有覆盖 `performKeyEquivalent:`（`view.rs` 里没有），所以视图树返回 NO，**主菜单先于 winit 拿到 Cmd 组合键**。菜单命中并且项可用时，命令执行，这次按键**不会再到 keyDown**，app 收不到 `KeyboardInput`。现有代码的 `held_keys` 注释也写了这一点。
2. 菜单没有命中：进 winit 视图的 `keyDown:`，先调 `interpretKeyEvents`，也就是交给输入法。【事实】输入法消费了这次按键（产生 preedit 或 commit）时，winit **不发** `KeyboardInput`（`view.rs` L479–L497）。
3. 输入法没消费：winit 发 `KeyboardInput`，app 的 `handle_key` 查命令表，命中就执行，否则交给内核编码。

**规则**：

| 情况 | 处理 | 依据 |
|---|---|---|
| 带 Cmd 的快捷键 | 由菜单 key equivalent 处理（第 1 步） | 菜单上显示的快捷键和实际行为一定一致；系统的按键重映射、菜单栏搜索也能找到它 |
| 不带 Cmd 的快捷键（Shift+PageUp） | 不装 key equivalent，在第 3 步由 `handle_key` 匹配 | 装了会吃掉不带修饰的 PageUp（现有测试） |
| **正在组字**，按带 Cmd 的快捷键 | 【推断】菜单仍然先拿到，命令照常执行。会改变当前 pane 的命令（切 tab、关 tab、Paste）先调现有的 `cancel_composition`，丢掉组字再执行 | 第 1 步排在输入法之前。Paste 时组字残留在光标处、粘贴的内容插到它前面，这种情况要避免 |
| **正在组字**，按不带 Cmd 的快捷键 | 交给输入法（第 2 步），不执行命令 | 输入法常用 PageUp/PageDown 给候选翻页，应该让它拿到 |
| **程序开了 kitty 键盘协议** | 命令表优先，命中的键不交给程序；没命中的才按 kitty 协议编码 | 用户必须随时能关 tab、切 tab。【推断】Ghostty 和 kitty 也是终端快捷键优先，没有专门查证 |
| 命令**不可用**（第一版的全部命令） | 菜单项变灰，按键被菜单吃掉，什么也不做 | 【实测】见下文。和 Terminal.app、iTerm2 的习惯一致：Cmd+C 永远是复制，不交给程序 |
| 命令不可用，并且 `pass_through_when_unavailable = true`（以后才有） | 这条命令**不装 key equivalent**，按键走第 2、3 步，由 `handle_key` 判断：可用就执行，不可用就交给内核 | Ghostty 的 `performable`（`Config.zig` 的 keybind 文档，MIT） |
| 自动重复 | 按 `repeat` 字段，菜单和键盘两条路径都用它 | 现有 `runs_on` 的规则 |

- 【实测】（2026-10-20，macOS 27.0.1，进程内实验：合成 NSEvent 直接交给自己的 NSMenu，不碰系统事件，不开窗口）**变灰的菜单项照样吃掉 key equivalent**。无论是 `validateMenuItem:` 返回 NO（autoenablesItems 打开），还是手动 `setEnabled(false)`，`performKeyEquivalent:` 都返回 YES，action 不执行，按键也不会再到 keyDown。所以"菜单项变灰后放行给终端"这条路走不通。
- 这和 Ghostty 的做法吻合：它让 `performable` 的快捷键**不出现在菜单上**，原因写的是 "menu shortcuts force the action to be performed regardless of the state of the terminal"，并在自己视图的 `performKeyEquivalent:` 里先判断能不能执行（`SurfaceView_AppKit.swift`）。
- 结论：
  - **第一版**：所有带 Cmd 的命令都装 key equivalent，不可用时变灰、吃掉按键。菜单上的快捷键标注完整。`pass_through_when_unavailable` 字段先留着，默认 false。
  - **以后**某条命令要"不可用时放给终端"（比如程序用 kitty 协议绑定了 Cmd+C）：这条命令不装 key equivalent，由 `handle_key` 在第 3 步判断。代价是菜单上看不到它的快捷键标注。到时候再决定要不要像 Ghostty 那样在 `KelpWinitView` 里加 `performKeyEquivalent:`。
  - 【推断】走第 3 步的 Cmd 组合键，`interpretKeyEvents` 可能把它映射成 `doCommandBySelector:`（比如 Cmd+. → `cancel:`），winit 这时仍然会转发 `KeyboardInput`（`forward_key_to_app`）。真要做时先实测。
- 键盘布局：【推断】非美式布局下，`Cmd+Shift+[` 这类依赖符号键的组合可能对不上，Warp #341 就是这类问题。现有表已经把 `{`、`}` 列成别名，接入配置时再整体看一遍。

### 10.4 用户改快捷键（只定位置）

- 位置：配置文件里单独一节，键是命令的字符串 `id`，值是快捷键列表。设为空表示解绑。语法（键名风格、修饰键写法、怎么解绑）等调研的导入一节出来再定。
- 加载顺序：表里的默认值 → 配置覆盖 → 冲突检查。同一个按键绑了多个命令就报错，作为配置问题列出来。【事实】TOML 里同一张表写两次相同的键会直接解析失败，所以"后写的生效"不成立，不能靠写的先后来消解冲突。
- 菜单栏要用覆盖后的结果重新生成：热重载时调 `MenuBar::install` 重装。重装时旧的 `MenuBar` 要先保留，等新菜单装上再 drop，避免中间有一段时间菜单失效。
- 只有带 Cmd 的组合装成 key equivalent，这条规则不变，用户绑定的组合也一样。

### 10.5 测试

| 测试 | 位置 | 内容 |
|---|---|---|
| 分发规则 | `commands.rs` 单元测试，纯函数 `dispatch(&Command 表, chord, &CommandContext, source) -> Dispatch { Run(Action), PassToTerminal, Swallow }` | 上表每一行：组字时、kitty 协议开着时、命令不可用时的两种取值、自动重复、修饰键多一个时不命中 |
| 启用条件 | 单元测试 | 每个 `When` 在边界上的结果：0 个、1 个、9 个以上 tab，有没有选区，有没有链接 |
| 菜单和表一一对应 | 单元测试，扩展现有的 `menu_ids_map_back_to_actions` | 每条带 `MenuBar` 的命令在 `menu_bar()` 里恰好出现一次；菜单上显示的快捷键就是表里的第一个；不带 Cmd 的快捷键不生成 key equivalent；`id` 不重复，并且都是 snake_case |
| 右键菜单内容 | 单元测试 | 给定 `CommandContext`，生成的 `MenuItemSpec` 列表（有链接时多出 Open link） |
| 变灰项吃掉按键 | `kelp-platform/tests/macos_menu.rs` 扩展（已有的进程内测试：合成 NSEvent 交给自己的 app，不碰系统事件、不开窗口） | 把 §10.3 的实测变成回归测试：validate 返回 NO 的 Cmd+C 项，`performKeyEquivalent` 返回 YES 并且不触发回调；validate 返回 YES 时触发。系统行为一旦变化，§10.3 的结论要重看 |
| 组字时的 Cmd 快捷键 | 手动验证（加到 §7） | 拼音组字时按 Cmd+T、Cmd+1、Cmd+V：命令执行，组字被丢掉，候选窗消失，没有字落进新 tab |
