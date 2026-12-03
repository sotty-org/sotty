# sotty-shell 设计草案：窗口外壳、标题栏、主题、tab 位置

> **winit 前端已退休**（2026-10-23）：sotty-app、sotty-platform、sotty-settings-ui 已经删掉，macOS 上只有 Swift 外壳（`docs/design/macos-shell.md`）。下文提到 sotty-app、`cargo run -p sotty-app` 的地方是历史记录，手动验证改用 `scripts/macos-dev.sh` 构建的 Sotty.app。

> 作者：sotty-22 · 2026-10-20 · 分支 `dev/sotty-shell` · 状态：第 1–7、10 节 orchestrator 已审（方案 A 通过，2026-10-20）；第 8、9 节定稿待审
>
> 标注：【事实】有源码、实测或一手资料支撑；【实测】本机实验结果（Apple M5，macOS 27.0.1 26A434）；【推断】没有直接证据；【待验证】需要原型或用户手动确认。
>
> 范围：sotty-platform 的窗口外观部分、主题系统、tab 位置（上、左、右）。第 1–7 节是标题栏预研；第 8、9 节是主题系统、配置扩展和热重载，依据 `docs/research/theming.md` §10 和用户的决定。
> 输入：`docs/research/ui-approaches.md` §5.2、`docs/design/sotty-render.md` §7.4–7.5，以及 sotty-aa 交来的标题栏笔记（2026-10-20）。

## 0. 结论速览

1. **标题栏用 winit 现成的三个参数**：`with_titlebar_transparent(true)`、`with_fullsize_content_view(true)`、`with_title_hidden(true)`。不需要自己写 ObjC，也不 fork winit。标题栏区域显示的就是我们自己画的内容，所以颜色自然跟着主题走。用户说的"白色标题栏配深色 tab 栏"的问题，靠这一步就能解决。
2. **默认不挂 NSToolbar，红绿灯留在系统给的位置，tab 栏高度等于系统标题栏的高度**（本机实测 32 pt，运行时读取，不写死）。这样不用挪按钮，resize、全屏、切换 key window 时都不会被 AppKit 放回原位。如果用户嫌 32 pt 太矮，退路是挂一个空的 `unifiedCompact` toolbar，高度变成 40 pt，按钮仍由系统居中（§2.3）。
3. **标题栏区域的鼠标事件全部进 winit 的视图**（实测，透明标题栏加铺满时）。所以拖动窗口和双击标题栏都由 Sotty 自己处理：sotty-platform 新增 `titlebar_mouse_down`，先看 clickCount，是双击就按系统设置执行缩放、最小化或者什么也不做，不是双击才开始拖动窗口（§2.4）。
4. **窗口区域的划分抽成 sotty-app 里的纯函数模块 `chrome.rs`**，按 tab 位置（上、左、右）算出 tab 栏、标题条、网格、拖动区和红绿灯让位。app.rs 只调用它，和 sotty-aa 的改动不重叠。
5. **外观**：主题的 `appearance` 通过 winit 的 `set_theme` 交给 NSWindow，这样红绿灯和原生控件的明暗跟主题一致。窗口背景色设成主题的终端背景色，live resize 时露出来的边缘不会闪白。

## 1. 开工前的现状（历史记录，不再更新）

- 【事实】`crates/sotty-app/src/app.rs` 的 `create_window` 只设了标题、尺寸和 `visible(false)`，用的是标准标题栏。tab 栏画在内容区顶部，高 34 pt（`tabbar.rs` 的 `BAR_HEIGHT`），从 x = 0 开始。
- 【事实】`main.rs` 关掉了 winit 的默认菜单；`resumed` 里先 `disable_automatic_window_tabbing`，再装 sotty-platform 的菜单栏。
- 【事实】sotty-render 的 `grid_rect` 允许从 y = 0 开始（`sotty-render.md` §7.4），当初就是为了透明标题栏预留的，所以渲染端的接口不用改。
- 【事实】`Theme` 已经有 `appearance: Appearance { Dark, Light }`，app.rs 里有 `set_theme`，目前标着 `dead_code`。

## 2. 标题栏：AppKit 机制和实测

### 2.1 用到的机制

| 机制 | 作用 | 怎么设 |
|---|---|---|
| `NSWindowStyleMask::FullSizeContentView` | content view 铺满整个窗口，延伸到标题栏下面 | winit `with_fullsize_content_view(true)` |
| `titlebarAppearsTransparent` | 标题栏不画背景，露出下面的 content view | winit `with_titlebar_transparent(true)` |
| `titleVisibility = .hidden` | 不显示窗口标题文字。标题仍然要设，Window 菜单、Mission Control 和 Dock 都会用到 | winit `with_title_hidden(true)` |
| `NSWindow.appearance` | 决定红绿灯、原生控件和 sheet 的明暗 | winit `Window::set_theme(Some(..))`；传 `None` 表示跟随系统 |
| `NSWindow.backgroundColor` | 内容还没画出来时露出的颜色，比如 live resize 的边缘 | winit 没有对应 API，由 sotty-platform 新增（§6） |
| `contentLayoutRect` | 不被标题栏挡住的那部分区域，用来反推标题栏高度 | sotty-platform 读取 |
| `standardWindowButton(.close/.miniaturize/.zoom)` | 红绿灯三个按钮，读它们的 frame 就知道要让出多少位置 | sotty-platform 读取 |
| `performWindowDragWithEvent:` | 从一次 mouseDown 开始拖动窗口 | winit `drag_window()` 内部就用它（`window_delegate.rs:1170`） |

【事实】winit 0.30.13 的 `WindowAttributesExtMacOS` 里有上面这三个创建参数，还有 `with_titlebar_hidden`、`with_titlebar_buttons_hidden`、`with_movable_by_window_background`；没有 toolbar 相关的 API（sotty-aa 已核实，我复查过 `src/platform/macos.rs` L282–L306）。

### 2.2 实测数据

原型：`crates/sotty-platform/examples/titlebar_probe.rs`。窗口只创建、不显示（activationPolicy 设成 Prohibited 后重量了一遍，数字不变），在 1000×640 的 content rect 上量了五种配置。坐标单位是 pt，原点在 content view 左上角，y 向下。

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
| resize、全屏、key window 变化 | 不用管 | 不用管 | 【事实】AppKit 会重新布局，把按钮放回原位，要监听通知后再挪一次（sotty-aa 笔记；Tauri 插件就是这么做的） |
| tab 栏高度 | 32 pt（现在是 34，要减 2） | 40 pt | 随意 |
| 风险 | 32 pt 偏矮：tab 胶囊上下各留 4 pt 后只剩 24 pt | 【推断】macOS 26 起 toolbar 可能有 glass 背景或分隔线，空 toolbar 会不会画出东西要人眼看；全屏时 toolbar 会进顶部的 reveal 区 | 代码最多，跟随系统版本修 bug 的负担最大 |

推荐 (A)，理由：

1. 没有任何要跟 AppKit 对着干的地方；
2. 标题栏高度在运行时读取，系统版本改了尺寸（macOS 26 改过）也能自动跟上；
3. 2 pt 的差别肉眼几乎看不出来。

(B) 留作配置项（比如 `window.titlebar = "compact"`），等用户看过 `--show` 的效果再决定要不要做。(C) 不做。

### 2.4 拖动和双击

- 【实测】透明加铺满后，标题栏空白处的点击落在 content view，也就是 winit 视图上。双击归 Sotty 自己处理。
- 【更正】原来写的"系统不会再替我们拖窗口"不对。用户在 main 8dcd20f 上发现，按住 tab 拖动时整个窗口跟着走，tab 没有重排；app 照样收到了 mouseDown，tab 能切换。
  - 【事实】NSView 的 `mouseDownCanMoveWindow` 在视图不透明时默认是 NO，否则是 YES。winit 的视图没有覆盖 `isOpaque`，也没有覆盖 `mouseDownCanMoveWindow`（winit 0.30.13 的 `view.rs`），所以这个值是 YES。进程内测试 `macos_titlebar` 用一个同样不覆盖这两个方法的视图确认过默认值。
  - 【推断】标题栏区域里，按下的视图如果允许拖动，系统就直接拖动窗口，不经过 app。没有直接证据，只是现象和这个解释一致。
  - 做法：`sotty_platform::keep_window_still_on_drag` 给 winit 的视图类加一个返回 NO 的 `mouseDownCanMoveWindow`，在窗口创建时调用。这样标题栏空白处的拖动全部由下面的 `titlebar_mouse_down` 发起。不改用 `setMovable(false)`，因为还没确认它会不会连 `performWindowDragWithEvent:` 一起禁掉。手动验证见 §7 第 10 项。
  - **升级 winit 时要检查**：如果新版 winit 的视图类自己实现了 `mouseDownCanMoveWindow` 并返回 YES，`keep_window_still_on_drag` 不会覆盖它，而是返回 Err，拖 tab 又会拖走窗口。这时 app 记一条 warn；debug 构建还会把它放进启动时的问题提示（"tabs may move the window when dragged: …"），发布版不提示。升级后跑一次 debug 构建看有没有这条提示，再按 §7 第 10 项手动验证。`macos_titlebar` 测试覆盖了这条返回 Err 的路径。
- **拖动区**：tab 栏和标题条（§4）里，不落在 tab、关闭按钮、加号上的位置。命中测试由 `chrome.rs` 和 `tabbar::hit` 给出（纯函数）。
- **按下时的处理（方案 1，先实现）**：app 收到左键按下，如果落在拖动区，就调 `sotty_platform::titlebar_mouse_down(ns_view)`。这个函数读当前的 NSEvent，**先判断双击，再决定拖不拖**：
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
  - 全屏时 tab 栏一律用 `FALLBACK_STRIP`（32 pt）的高度。`titlebar_metrics` 多返回一个 `fullscreen`；
  - 【推断】（复查意见）开了"全屏时始终显示菜单栏"时，系统的标题栏是另一个窗口，一直盖在内容顶部，下面的 tab 点不到。所以全屏时 `titlebar_metrics` 读到的高度不当作 tab 栏的高度，而是**偏移**：整个布局往下让开这一段，tab 栏从它下面开始（`chrome::layout` 里 `fullscreen && titlebar_height > 0` 的分支）；
  - 【推断】菜单栏没设成始终显示时，鼠标移到屏幕顶部，菜单栏和标题栏滑出来，`contentLayoutRect` 跟着变。照单全收的话，每次滑出、收回都会重排网格、给子进程发 SIGWINCH。所以每轮事件之后重读时，全屏下**只有标题栏高度变了**、又离上次 `Resized` 超过 1 秒（`FULLSCREEN_SETTLE`）的，沿用旧值（`chrome::settled_input`）。刚进全屏那一阵、窗口尺寸也变了的，照常重排。滑出的菜单栏会盖住 tab 栏，这是系统行为，不让位；
  - 以上都是推断，系统的实际表现交给用户验证（§7 第 5 项）。
  - 【限制】（复查意见）1 秒规则是按时间猜的，下面三种情况可能猜错，都放进了 §7 第 5 项：进全屏时菜单栏正好是滑出状态（滑出的高度被当成一直盖着的偏移）；全屏时改"自动隐藏和显示菜单栏"的设置（变化发生在 1 秒之后，被当成滑出忽略）；全屏窗口在分辨率相同的两块显示器之间移动（没有 `Resized`）。【待验证】可能的确定信号有两个：`NSApp.currentSystemPresentationOptions` 里有没有 `AutoHideMenuBar`；系统标题栏窗口（按钮所在的窗口）的 frame 是否和屏幕顶边重合。都要先在真机上确认它们在三种情况下的取值，确认之前不换。
- 每次 `Resized` 和 `ScaleFactorChanged` 都重新调一次 `titlebar_metrics`，读几个 frame 的开销可以忽略。【推断】进出全屏的动画结束时、窗口刚显示出来时，标题栏几何可能在最后一次 `Resized` 之后才变，所以 app 在每轮事件之后（`about_to_wait`）再读一次，结果变了才重排；创建窗口时也是先 `set_visible(true)` 再读。

### 2.6 外观和窗口背景

- 【事实】winit 的 `set_theme(Some(Dark|Light))` 设置 `NSWindow.appearance`；`set_theme(None)` 跟随系统，系统切换时发 `WindowEvent::ThemeChanged`。
- 【事实】有一个坑：窗口设过显式 appearance 之后，winit 会**忽略** `effectiveAppearance` 的变化，不再发 `ThemeChanged`（`window_delegate.rs` L462–L466）。所以：
  - 主题固定时：`set_theme(Some(theme.appearance))`，红绿灯明暗跟主题走，不需要监听系统；
  - 跟随系统时：`set_theme(None)`，收到 `ThemeChanged` 再切换浅色/深色那一套主题。
  - 从固定切到跟随时，先 `set_theme(None)`，再用 `window.theme()` 读一次当前值。
- 窗口背景色设成主题的 `terminal.bg`。live resize 时 wgpu 还没画出新的一帧，露出来的边缘就是这个颜色。【推断】winit 默认是 `windowBackgroundColor`，浅色模式下是白色，深色主题时会闪一下白边。
- 【推断】窗口失去焦点时，原生标题栏会变淡。我们的 tab 栏也要有对应的"非活动"颜色，app 已经能收到 `Focused` 事件。新增的 token 已和 sotty-31 一次对齐，见 §8.5、§8.6。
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

- 创建后：`set_theme(..)`（§2.6），然后调 `sotty_platform::set_window_background(ns_view, bg)`，再读 `titlebar_metrics(ns_view)`，交给 `chrome.rs`。
- 事件：
  - `Resized`、`ScaleFactorChanged`：重读 metrics，重算 chrome；
  - `ThemeChanged`：只在跟随系统时处理；
  - `Focused`：切换 tab 栏的活动/非活动颜色；
  - `MouseInput` 落在拖动区：调 `titlebar_mouse_down`。
- `inner_size` 在铺满模式下包含标题栏区域，`window_rect` 从 y = 0 开始。网格区域由 `chrome.rs` 扣掉 tab 栏或标题条。
- 不需要 fork winit。【推断】用到的只有现成的创建参数、`set_theme`，以及 sotty-platform 里拿 ns_view 调 AppKit 的几个小函数，和 Services、无障碍补丁的做法一样。

## 4. tab 位置和窗口区域划分（`chrome.rs`）

三种位置下，**窗口顶部都留一条和系统标题栏一样高的横条**：

- 红绿灯放在这一条的左端；
- 这一条也是拖动区；
- 上方和右侧布局时网格从它下面开始；左侧布局时这一条只有侧栏的头部，网格从窗口顶边开始。

| 位置 | 顶部横条 | 侧栏 | 红绿灯在哪 | 网格 |
|---|---|---|---|---|
| 上（默认） | tab 栏，全宽；tab 从红绿灯右缘加间距处开始 | 无 | 横条左端 | 横条以下，全宽 |
| 左 | 只有侧栏的头部（宽 = 侧栏宽），放红绿灯和 "+"；网格上方没有标题条 | 左侧，从头部往下排 tab | 侧栏头部左端 | 从窗口顶边开始，侧栏右侧 |
| 右 | 标题条，从窗口左边到侧栏，不显示标题、和终端同色 | 右侧，顶部是放 "+" 的头部 | 标题条左端 | 标题条以下、侧栏左侧 |

- 第一版左侧布局也在网格上方留了一条标题条，显示当前 pane 的标题，好让三种布局的网格顶边一致。2026-10-21 用户看了实际效果，觉得左侧的标题条没有必要（只显示一个 "~"），改成现在这样：红绿灯在侧栏头部，网格从窗口顶边开始（Arc 这类产品的做法），多出一行左右。代价是网格顶边随 tab 位置变化，在左侧和其他位置之间切换时行数会跳。原来留的 `title_strip: bool` 开关一起删掉。
- 右侧布局还留着标题条：红绿灯在窗口左上角，不留就压在网格上。用户也觉得右侧不需要标题，比较了几种避开红绿灯的做法（`docs/research/right-sidebar-titlebar.md`），2026-10-21 用户选了 A2：这一条照旧留着、照旧是拖动区，行数不变，但不显示标题，`tabbar::build` 不给它画底色和分隔线，露出来的是帧的清屏色，也就是终端的默认背景色（和网格四周的留白同一种颜色，换主题、OSC 11 改背景、反显时一起变）。看上去就是终端的上边距，红绿灯浮在终端背景上。
- 侧栏默认宽 228 pt（2026-11-13 起，原来是 220），限制在 160–400 pt 之间；可以拖分隔条改宽度、折叠（§4.2）。
- 窗口窄的时候先缩侧栏（sotty-f1 2026-10-20）：网格至少留 20 列加两边留白（`ChromeInput::min_grid_width`，app 按当前格子宽度算，换字体后跟着变）。侧栏加网格放不下时，侧栏从配置的宽度往下缩，最多缩到 96 pt（`SQUEEZED_SIDEBAR`，还放得下几个字和右边那一格（状态图标和关闭按钮共用）），再窄才挤网格。
  - 窗口有最小尺寸（`chrome::min_size`）：宽是网格的最小宽度，竖排时再加 96 pt；高是顶部横条加 4 行（`MIN_GRID_ROWS`）和留白，左侧布局的网格顶到窗口顶边，不加顶部横条。字号和 tab 位置变了，最小尺寸跟着重算，在 `relayout_if_changed` 里只在变了时才调 `set_min_inner_size`。所以"再窄才挤网格"只是兜底，正常拖不到那一步：网格不会只剩一两列，右侧布局时红绿灯也不会压到侧栏上（红绿灯在网格上方的标题条里）。【推断】当前窗口比新的最小尺寸还小时（比如调大了字号），由 winit 和 AppKit 决定是否把窗口撑大，没有实测。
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
  }

  pub struct Chrome {
      pub tab_strip: Rect,             // tab 栏（上）或整条侧栏（左、右，含头部）
      pub strip_height: f32,           // 顶部横条的高度
      pub reserve_x: f32,              // 横条里内容可以开始的 x：红绿灯右缘加间距，没有时为 0
      pub title_strip: Option<Rect>,   // 右侧布局时网格上方的标题条
      pub grid: Rect,
      pub drag: Vec<Rect>,             // 再扣掉 tab、按钮的命中区，由 tabbar::hit 判定
  }

  pub fn layout(input: &ChromeInput) -> Chrome;
  ```

  输入里的 NaN 和无穷大换成默认值（侧栏宽用 220、标题栏高用 `FALLBACK_STRIP`、按钮当作没有），`reserve_x` 限制在 0 到窗口宽之间。

- `tabbar.rs` 按 `Chrome` 排 tab（已实现）：`layout_for(&Chrome, count, active)` 按 `placement` 分支，横排沿 x 均分；竖排由 `layout_vertical` 沿 y 排 30 pt 高的行，侧栏头部右端放 "+"，侧栏窄到红绿灯右边放不下时 "+" 宽度为 0。tab 太多时整排平移：布局函数接收平移量 `scroll`，滚轮在 tab 栏或侧栏上滚动时改它（`tabbar::scrolled`，竖直、水平滚动都算，取大的那个，横排竖排一样），可以把活动 tab 滚出去；活动 tab、tab 数或布局（`Chrome`，窗口尺寸、tab 位置）变了以后，用 `tabbar::reveal` 平移到刚好露出活动 tab，已经露出来就不动，同时把平移量夹到新的上限（窗口变宽后不会留着多余的平移）。拖动 tab 时，被拖的 tab 每次都按 TabId 重新找下标（`App::current_tab_drag`），拖动期间前面的 tab 被关掉也不会画错。平移量存在 `WindowState::tab_scroll`，画和点击用的是同一个值（`app::tab_scroll`）。右侧布局的标题条 `tabbar` 不画（见上面的 A2）。`hit`、`build` 都走同一个 `Layout`，不再按方向各写一份。
- 外壳的命中区域是 `Chrome::in_chrome`：tab 栏（或整条侧栏）加上标题条（右侧布局）。点击、悬停、滚轮、网格上的按下都先问它，所以在标题条上按下只会拖动窗口，不会开始选区。左侧布局时网格顶上那一条就是网格，按下是选区，不拖窗口。悬停链接的状态条按 `chrome.grid` 定位，左侧布局时不压在侧栏上。
- 配置里的 `tab_position`、`sidebar_width` 改了之后，热重载走 `relayout_if_changed`，不用重启。

### 4.1 拖动 tab 调整顺序

用户 2026-10-20 提的需求（sotty-f1 转达）。横排、竖排都能拖。

- **状态机**是纯函数，在 `tabdrag.rs`（参照 sotty-aa 的 `mouse::Pointer`）：`TabDrag::press` → `moved` → `release`，坐标是逻辑 pt，布局由 app 交进来。
- 在 tab 上按下时照旧马上切换，同时记下 `TabDrag` 和那个 tab 的 `TabId`。移动不到 4 pt（`THRESHOLD`）不算拖动，所以单击切换不受影响；按在空白处仍然是拖动窗口、双击缩放，不经过这里。
- 拖动时，被拖的 tab 两个方向都跟着指针，沿排列方向夹在露出来的区域里；其他 tab 滑开让位（见下面的"让位和收起的动画"）。被拖的 tab 的中点越过哪个位置，就落在哪个位置。被拖的 tab 最后画，盖在别的 tab 上面；横排的分隔线拖动时不画。
- 松开：落在 tab 栏（竖排时是整条侧栏）里别的位置，就调 `TabList::move_tab(from, to)`。拖到栏外面、还没到拖出的距离时，其他 tab 回到原位，被拖的 tab 跟着指针变形（见下面的"拖出 tab 栏"），这时松开什么也不做，它从画着的样子滑回原位；再远就拖出 tab 栏（见下面的"拖出 tab 栏"）。松开时会核对那个位置上还是按下时的 tab，期间有 tab 关掉了就不挪。
- 拖动中窗口失焦，拖动取消。拖动中不更新悬停，也不查链接。
- **落脚点**（用户 2026-10-20 的需求，sotty-f1 定的方案）：拖动时，松手会落到的那一格画一个圆角虚线框，大小和圆角跟 tab 的底色一样。线宽 1 pt，由渲染器取整到物理像素；虚线长 4 pt、间隔 3 pt，四角各留一小段弧。颜色用 `text_dim`，单元测试检查它在每个自带主题的聚焦和失焦底色上对比度都不低于 3:1。不填底色。框画在 tab 下面，被拖的 tab 盖住一部分，露出来的部分就是落脚点。拖回原位也画，让用户知道松手不会动；拖出栏外（松手就是取消）不画。只有过了拖动阈值才画，单击不会闪。竖排侧栏同样处理。
  - sotty-render 没有虚线图元，这里用现有的矩形和裁剪拼出来（`tabbar::dashed_outline`），没有改 sotty-render 的接口。
- **Esc 取消**：拖动中按 Esc，tab 回到原位，虚线框消失，这次按键不交给终端。之后直到松开鼠标，移动都归这次手势管（不更新悬停）；松开时什么也不做，也不会当成单击。
- `TabList::move_tab` 加在 sotty-aa 的 `tabs.rs` 里，接口已和他对齐：活动 tab 跟着 TabId 走。
- **拖出 tab 栏和跨窗口拖放**（2026-10-25 第 2 步，ABI 19，规则写在 sotty.h 的"tab 和 pane 的拖放"；代码在 `tabdrag.rs` 和 `session/dragdrop.rs`）：
  - 拖出（`TabDrag::torn`）：过了拖动阈值以后，指针沿垂直于 tab 栏的方向离开栏超过 48 pt（`TEAR`，ABI 25 起；之前是 24 pt），或者沿排列方向越过 view 的边超过 48 pt。横排看 y，竖排看 x，刚好 48 pt 不算。
  - 边拉边变成小窗（ABI 25，用户 2026-10-26 定的方案 D）：离开 tab 栏的这 48 pt 里，被拖的 tab 一点点变成拖动图像（`TabDrag::drawn`）。进度 t 按离开的距离算（`TabDrag::out`、`progress`），到 48 pt 是 1，ease-out（三次方）。大小从 tab 插值到拖动图像的大小：没有缩略图时是标题图（宽是 tab 的宽夹到 80–240 pt，高 28 pt），缩略图画好以后在 200 ms 里长到缩略图的大小（`GROW`）。指针在图像里的比例位置和按下时在 tab 里的一样，所以拖出那一刻 Rust 画的最后一帧正好和系统的拖动图像重合。沿排列方向的夹紧按 t 松开，离开 tab 栏的那一下不横跳。变形的 tab 画在露出区外面、所有 tab 上面（`tabbar::draw_morph`），底色从 tab 的底色变成铺满整块。松手、Esc 时它和别的 tab 一起滑回原位，进度跟着退到 0（`tab_slide`）；拖出去的那个不滑，原位直接收起。缩略图画好以后传到 GPU（`View::morph_image`），变形时淡入：底色混到终端的背景色，圆角从 6 pt 变到 8 pt，标题在前一半里淡出（`tabbar::morph_style`）；没有缩略图时圆角、底色不变，标题一直在。阴影按进度变深（淡出宽 12 pt、往下 4 pt、黑色 alpha 80，数值【待验证】）。一过拖动阈值 chrome 层就盖住整个 view（`Reserve::View`），变形退完才放开。变形退完、按下下一个 tab 时丢掉缩略图。
  - 拖出时结束栏里的排序，发一次 BEGIN_TAB_DRAG（tab、这一刻画着的矩形 `TabDrag::drawn`，也就是拖动图像的 frame、标题），前端开系统的拖动会话。前端开不了会话时，可以在这个效果的回调里直接调 drag_end。
  - 源 tab 原位收起（用户 2026-10-25 定，选项一）：拖出去的 tab 不占格子，缺口合上；源窗口切到相邻的 tab（右边一个，没有就左边一个，和关掉它时一样），drag_end 时 tab 还在源窗口里（取消了，或者放回了自己的 tab 栏）就切回它；松在所有窗口外面开新窗口时不切回，tab 等新窗口第一次定下网格才挪走，这期间照样收起（`Session::leaving_tab`），免得先展开、挪走时再收起；新窗口没来（建不了、定下网格之前就关了、10 s 的 `SEED_TTL` 到了，到点定时醒来）时重新露出来。排法变了、每个 tab 画的位置却没变时不滑，也不要帧。窗口里只有这一个 tab 时不收起，留在原位画淡。排法在 `tabdrag::Opening` 和 `open_up`。
  - 经过的窗口调 `sotty_window_drop_hover` 问松手会落在哪（ABI 20 起，B1）：
    - tab 栏上：按"看得见的 tab 加一个空位"排格子，指针在哪一格就让出哪一格（`tabdrag::gap_at`），空位画和排序时一样的虚线框，不再画插入线。格子数不随空位的位置变，指针不动时空位不会来回跳。插在第几格按挪动之前的完整列表算，收起的源 tab 也算（`Opening::index`）。tab 和 pane 都收，返回 `SOTTY_DROP_HIDE_IMAGE`：前端藏起拖动图像，Rust 把被拖的东西画成跟着指针的 tab（pane 画成带它标题的 tab），和空位一样大，中心在指针上（`TabBarModel::floating`）。
    - 别的地方落在活动 tab 的 pane 上（`drop_zone.rs`）；分隔线、留白、标题栏、折叠了的侧栏上取最近的 pane。tab 按最近的边分，没有中间区；源窗口只有这一个 tab 时显示的就是它自己，不收。pane 只收同一个 tab 里别的 pane：离边不到 1/3 分到那一边，中间区换位置；别的窗口的 pane 留给 B2。远近按离边的距离和那个方向尺寸的比值比。分完放不下（最小尺寸、32 层）的边不算：有中间区时退回中间区，没有时取下一条近的边，都不行就不收。活动 tab 放大着时 pane 上不收。
    - pane 上的预览：松手后要占的那一半（换位置时是整个 pane）铺一层强调色（不透明度 0.2），四周画 2 pt 的圆角实线框（圆角 8 pt，往里缩 4 pt）；换位置时被拖的 pane 也铺一层、不画框。画在网格、分隔线和抓手上面，tab 栏下面，落点变了才重建。数值照用户的截图估的，【待验证】真窗口里再调。
    - 挂着 sheet 的窗口、正在关的窗口、种类对不上时不收，返回 0 并清掉提示。
  - **pane 顶边的控件**（阶段 B1c，用户 2026-10-25 定，`pane_handle.rs`）：指针离 pane 的顶边不到 24 pt（在分隔线上往上多算 3 pt）时出现，盖在第一行字上面；看得到两个以上 pane、或者 tab 放大着时才有，只有一个 pane 时都不显示，拖着的时候也不显示。
    - 顶边中间是抓手：30×12 pt 的胶囊，离顶边 6 pt，里面三个点；命中区以它为中心 44×24 pt，指针在上面是张开的手。只管拖，没有单击和双击。放大着时没有抓手，pane 窄得和按钮挤在一起（宽不到 136 pt）时也不画。
    - 右上角是放大、关闭两个按钮，在一个和抓手同高、同底色的胶囊里，每格 20 pt，离右边 6 pt，图标 8 pt（`Icon::Expand`，放大着时 `Icon::Collapse`；`Icon::Close`）。命中区竖直方向和抓手的一样高。tooltip 是 "Zoom Pane"（放大着时 "Exit Zoom"）和 "Close Pane"，指针是箭头。在按钮上按下、在同一个按钮上松开才算点：放大切到被点的 pane 再开关 ZoomPane；关闭作用在被点的 pane 上，照 ⌘W 的规则（有任务在跑时先问）。
    - 放大着时还原那一格一直显示（用户 2026-10-26 定）：指针不靠近顶边也在，一看就知道这个 pane 是放大的、tab 里不止一个 pane。它是一格宽的胶囊，就在两格胶囊左边那格的位置；指针靠近时往右展开出关闭，离开后缩回这一格。拖选区、拖滚动条、开着系统拖动会话时不画；只是按着鼠标照画，不然点一下终端它就闪一下。它是静止的，跟着别的原因画的帧一起画，不另要帧。
    - 底色是 tab 栏的底色、不透明度 0.9；点和图标平时用 text_dim，指针下的那一样用 text。数值【待验证】，真窗口里再调（macos-shell.md §5.2）。
    - 在控件上按下（左键，Ctrl+点击是右键）：不开始选区、不报给程序、不切焦点，打断连击计数。
  - 拖 pane 从抓手开始（ABI 21，B1c）：按住拖过 4 pt（`tabdrag::THRESHOLD`）就在那次 `sotty_window_mouse_move` 里发 BEGIN_PANE_DRAG，前端开系统的拖动会话，窗口里没有自己处理的阶段。同一个 tab 里重排、拖到自己的 tab 条上、拖到别的窗口，都是这一个会话，落点走上面的 `sotty_window_drop_hover`、`sotty_window_drop_perform`（源窗口自己也是目标窗口）。pane 留在原位，直到落下。Esc 归会话管。到发出为止鼠标事件不报给程序。
  - **拖动图像的缩略图**（`thumbnail.rs`）：BEGIN_TAB_DRAG、BEGIN_PANE_DRAG 带上被拖内容的缩略图（拖 pane 是这个 pane，拖 tab 是 tab 里所有 pane 按布局摆的整个网格区域），长边 200 pt 乘窗口的 scale，RGBA，alpha 恒为 255，不加阴影、圆角（Swift 加）。拖 tab 是过了阈值、拖 pane 是在抓手上按下就在后台线程画：新建一个小的离屏渲染器（和窗口共用 GpuContext，小图集 mask 1024²、color 512²，同步栅格化 25 ms，只给它用），用新的 PaneView 画快照的副本（damage 留给窗口），读回就丢。画到字形齐最多等 200 ms，读回最多等 1 s（`sotty_render::Renderer::read_offscreen_within`），超时就不要这张图，线程照样空出来。同一时间最多画一张。拖出那一刻已经画好就跟着 BEGIN_*_DRAG 发；没好不等，给 NULL，Swift 先用标题图，画好以后经主线程队列（一次 wakeup、一次 tick，不轮询）给源窗口补发一次 DRAG_IMAGE（kind、id、缩略图），Swift 换图。拖动已经结束（drag_end）、拖的不是它了、源窗口已经释放时不发。Esc、没拖出（pane 是没拖过 4 pt）就松手、失焦、弹菜单时丢掉结果。各阶段的耗时和拖出后多久发出记在 debug 日志里。kitty 图片在缩略图里缺。
  - 松手调 `sotty_window_drop_perform`，Rust 按同样的落点做：tab 条上 tab 挪到那一格、pane 拆成那一格的新 tab；tab 落在 pane 上整棵分屏树分进那一边（`PaneTree::graft`，分完各占一半，放不下的先往回夹），焦点给它原来的焦点 pane，原来的 tab 消失，源窗口空了就关掉、不问；pane 落在边缘区从原位拿下来再分到那一边（`PaneTree::move_to`），落在中间区两个换位置、大小不变（`PaneTree::swap`）。都退出放大，焦点给被拖的东西，PTY 不重启。
  - **让位和收起的动画**（用户 2026-10-25 定，`tab_slide.rs`）：排法变了（栏里排序的落点、收起、空位）时，每个 tab 从上一帧画的位置滑到新位置，150 ms（`tab_slide::DURATION`），三次 ease-out，宽度一起滑；加号和露出区跟着滑，最后一个 tab 不会先被裁掉。滚动、resize、侧栏滑动、开关 tab 不改排法，直接跟上。跟着指针的 tab 不滑，松手以后从指针的位置滑进格子。滑的时候每个 tab 裁到自己的格子里。点击照旧按终点的布局算。滑完画一次终点就不再要帧，空闲时不醒；系统设置了"减弱动态效果"时不滑（`sotty_app_set_reduce_motion`）。
  - 自动滚动：指针在 tab 栏露出区的一端 24 pt（`EDGE`）以内时滚动，越近越快，最快 600 pt/s（`EDGE_SPEED`）。每帧按距上一步的时间走一步，一步最多算 50 ms（`EDGE_MAX_STEP`），指针不动也接着滚。栏里排序时同样滚。
  - 收尾：源窗口的 drag_end 撤掉收起和淡显，清掉所有窗口的提示和自动滚动。漏调了 drag_end 的话，源窗口下一次按下或者被释放时收尾。
  - 【未验证】拖出的手感、宽度跳动和滑动的观感、系统拖动图像和虚线空位同时出现的样子、框的圆角，要人眼看，手动验证交给用户。

### 4.2 侧栏折叠和拖宽度

用户 2026-10-21 确认了原型（`docs/research/sidebar-collapse.html`，原话"侧栏折叠我觉得可以"）。分两批做：第 1 批是 appcore 里的模型、布局、命中、绘制和状态文件，不碰 app.rs（sotty-99 正在把 App 拆进 session.rs）；第 2 批等 7.3、7.4 合进 main 以后接线。

- **四种状态**（左右 × 展开、折叠），上方布局不受影响：
  - 展开："+" 和开关并排在侧栏头部靠终端那一端（从左往右是 "+"、开关，2026-11-13 起；原来开关在前），按钮 28×24 pt，离侧栏边 6 pt。
  - 折叠：侧栏宽度为 0，网格上方留出 A2 那一条（不画底色、标题和分隔线，和终端同色，兼做拖动区），开关和 "+" 挪到这一条里：左侧布局紧跟红绿灯，右侧布局在最右端（离窗口右边 8 pt）。
  - 开关图标是圆角方框加一道竖条，竖条在侧栏那一边，右侧布局镜像（和 SF Symbols 的 sidebar.left、sidebar.right 一样）。sotty-render 没有这个图标，用描边矩形和细矩形拼，没改 sotty-render。悬停时按钮有圆角底色（`tab_hover_bg`），图标从 `text_dim` 变成 `text`。tooltip 是 "Hide Sidebar (⌃⌘S)" 或 "Show Sidebar (⌃⌘S)"。
- **行数变化**：左侧布局展开时网格从窗口顶边开始，折叠后上面多了那一条，网格矮一条的高度（约 2 行）；右侧布局展开时本来就有这一条，折叠只是变宽。
- **窄窗口**：放不下两个按钮时先藏 "+"（还有 ⌘T），再窄连开关一起藏（还有 ⌃⌘S 和菜单）。左侧布局展开时，侧栏 ≥ 141 pt 两个都在，111–140 只有开关，再窄都没有；侧栏最窄 96 pt 时两个都藏。藏起来的按钮宽度为 0，不画、点不到。
- **拖宽度**（`chrome::SidebarDrag`）：
  - 分隔条能按住的区域是那条 1 pt 的线加上侧栏那一边的 8 pt（`GRIP_WIDTH` = 9），和侧栏一样高，不伸进网格：右侧布局时网格靠侧栏的那一边是滚动条的热区（复查发现两者重叠，sotty-f6 2026-10-21 定改成只往侧栏那边伸）。它和靠它那个头部按钮的边上 3 pt 重叠，那里点到的是按钮。它归外壳：按下拖宽度，不开始选区（`Chrome::in_grip`、`in_chrome`）。
  - 按下时记住指针离线多远，拖动时边缘跟着指针走，不跳。宽度夹在 160 和"这个窗口里侧栏最宽能画多宽"（`chrome::sidebar_limit`）之间，窗口窄时不存比画得出来更宽的值。
  - 拖到 120 pt（`COLLAPSE_BELOW`）以下是"待收起"，松手才折叠（2026-10-21 用户要的，原话"到一定窄的阈值的时候，可以给个收起的提示，这样用户就知道松手就会收起了，而不是现在直接过去就收起"；交互是 sotty-f6 定的）。以前是过界当场折叠、拖回来又展开，像 NSSplitView。折叠后宽度保留按下时的值，展开时回到它（原型里回到的是 160，这里改成更有用的"拖之前的宽度"）。
  - 待收起时（`SidebarDrag::overshoot`、`Session::sidebar_collapsing`）：
    - 真实的宽度停在 160 pt（`MIN_SIDEBAR`），网格不再 resize，PTY 一次都不多收；
    - 画面上侧栏的边缘继续跟手，但只走指针过界那段距离的 0.3（`COLLAPSE_DAMPING`），用动画那套只平移的布局（`chrome::sliding`，§4.3）。所以左侧布局时网格的上边、开关和 "+" 也按同一个比例走一点，松手后的收起动画从这里接着走，不跳；
    - 整条侧栏的内容（tab、开关、"+"、分隔线）变淡：颜色的不透明度乘 0.4，底色不变（`tabbar::faded`）。tab 列表正中画一个放大两倍的侧栏开关图标，用不变淡的 text 色（`tabbar::collapse_hint`）。不加文字，用户觉得不够明显再说。
    - 不盖一层底色来压暗：当时是为了玻璃侧栏（底色透明，盖一层就成了一块色块），玻璃 2026-10-25 删了。实底时两种看起来一样，都是内容和底色按 0.4 混合（2026-10-22 和 sotty-b1 对过）。
  - 待收起时松手：从松手时画的位置用 200 ms ease-out 收起（`SidebarAnim::starting_at`），开了减弱动态效果就直接到位。没松手拖回界线以内：提示消失，照常拖。
  - 待收起时按 ⌃⌘S：等于松手，收起，宽度回到按下时的值（afb 复查发现以前存成了最小宽度）。
  - 拖到一半配置热重载把 tab 换到上方：和失焦一样按取消处理（`Session::sidebar_went_away`）。
  - 拖到一半失焦（手势被取消）：按没收起处理，停在最小宽度。状态文件里的宽度一直是真实的宽度，待收起时画出来的位置不写进去。
  - 拖动时网格列数跟着变。发给程序的 resize 合并发送：每次移动只重排、记下新网格（`GridState`），画下一帧之前统一 resize 一次（`apply_pending_grid`），和拖窗口大小一样。【限制】reflow（`docs/design/sotty-vt-reflow.md`）还没做，改列数时超出的部分直接截断。
- **⌃⌘S 和 View 菜单**：命令 `toggle_sidebar`，在 View 菜单里紧跟全屏那一项。菜单标题随状态变：展开时是 "Hide Sidebar"，收起时是 "Show Sidebar"（像 Finder；全屏那一项同样是 "Enter Full Screen" / "Exit Full Screen"，§10.2）。和开关按钮一样只翻转折叠、宽度不动。tab 在上方时菜单项变灰（`When::TabsOnSide`），⌃⌘S 照样被吃掉，不交给终端（sotty-f6 2026-10-21 定：和其他命令一致，变灰的菜单项本来也会吃掉 key equivalent，§10.3）。
- **接线**（第 2 批，`session.rs`）：
  - 折叠状态并进 `ChromeInput::sidebar_collapsed`，只剩一个 `chrome::layout`；开关和分隔条并进 `tabbar::Hit`（`SidebarToggle`、`Grip`），分隔条拖动中的高亮并进 `TabBarModel::resizing_sidebar`，开关的 tooltip 并进 `tooltip_at`。
  - 光标：指针在分隔条上、或者正在拖时是左右箭头（`CursorShape::ColResize`，sotty-f6 让一起加上 `RowResize` 给以后分屏的横线用），离开后回到链接的手形或默认箭头。
  - 拖动中只管拖：不更新悬停，不查链接，指针离开分隔条也继续拖。松开、或者拖到一半失焦，就停在当时的宽度。
  - 状态文件的路径在 `Session::new` 里定（单元测试里是 None，要用的测试自己给临时目录，不碰真实的 HOME），窗口建好时（`attach_window`）读一次。
  - 开关点了就换位置，双击开关时第二下落在拖动区上。点过开关以后一个双击间隔里，拖动区上的按下什么也不做，不发 `TitlebarPress`，免得平台层按 clickCount 2 缩放窗口（复查 2026-10-21 时发现）。前端报了连击次数而且是单击时照常交给标题栏（点完开关马上拖窗口）。原先 winit 前端不报连击次数，这个间隔里拖动区上的单击也被吞掉（不只是开关原来的位置）。【已做】macOS 上 winit 前端在 `MouseInput` 时读 `NSApp.currentEvent` 的 `clickCount`（`sotty_platform::current_click_count`），和 Swift 外壳一样交给 Session；当前事件不是这个窗口的鼠标按下时读不到，回退 None，Session 按格子自己数。别的平台仍是 None。【实测】（`sotty-platform/tests/macos_click_count.rs`，进程内合成 NSEvent，不显示窗口）winit 0.30.13 在 `mouseDown:` 里同步分发 `MouseInput`，这时 `currentEvent` 就是从 NSApp 队列取出的这次按下；不从队列取、直接交给视图时读到 None。不显示的窗口经 `NSApp sendEvent:` 或窗口的 `sendEvent:` 都收不到合成的鼠标事件，所以测试跳过路由、把取出的事件直接交给视图的 `mouseDown:`，路由这一步【未验证】。【事实，读 winit 源码】winit 正在处理别的事件时（处理器里进了嵌套事件循环）会把这次推迟到处理器返回以后再分发（`CFRunLoopPerformBlock`），这时当前事件已经换成嵌套期间最后取出的那个。【实测】（同一个测试，在 winit 处理器里嵌套投递）嵌套以松开结尾时读到 None；以按下结尾时，推迟的几下都读到最后那下的次数。【已做，2026-10-22】所以读之前核对当前事件就是 winit 报的这次按下：`buttonNumber` 要等于 winit 报的键（winit 按它分键），位置要等于 winit 在这次 `MouseInput` 之前发的 `CursorMoved`（sotty-app 记下最近一次），对不上回退 None。剩下的局限：推迟的按下读到同一处、同一个键的另一次按下时仍然对得上，【推断】那两下本来就在连击，选词的结果和真双击一样。【推断】Sotty 的处理器里没有嵌套事件循环（右键菜单延后弹出，确认框是不阻塞的 sheet），只有 `titlebar_mouse_down` 的拖窗口和双击缩放【未验证】会不会在处理器里派发鼠标按下。这同时修了另外两处：在没有焦点的 pane 上双击选词（第一下只切焦点，原先 winit 版的第二下被当成单击），以及两下之间跨过格子边界的双击。手动验证见 §7 第 25 项。
- **状态文件**（sotty-f6 2026-10-21 定的方案，`state_file.rs`）：
  - 路径是 `$XDG_STATE_HOME/sotty/state.toml`，没设时是 `~/.local/state/sotty/state.toml`；`XDG_STATE_HOME` 不是绝对路径时按规范忽略。macOS 也一样，和配置走 XDG 一致。
  - 内容是第一行说明，加上 `[sidebar]` 下的 `width`（整数 pt）和 `collapsed`。
  - 优先级：配置里的 `sidebar_width` 只是默认值，它确实改了才以配置为准。运行中改的，热重载时比较新旧配置，改了就覆盖状态文件。关着 Sotty 时改的，靠文件里的 `config_width`（写入时配置的宽度，按原值写）判断：启动时配置和它不同，用配置的宽度（sotty-f6 2026-10-21 定）。折叠只存在状态文件里。
  - 拖动松手、切换折叠时各写一次，值没变就不写。目录不存在就建（0700），先写同目录的临时文件（`.state.toml.<pid>.tmp`，0600）再 rename，不 fsync（断电丢了只是回到配置的宽度）。【实测】本机 release 构建、负载 7–8 时写 2000 次：中位数约 0.11 ms，p99 约 0.23 ms，最慢约 0.7 ms，在主线程同步写可以。
  - 读不了、解析不了、值不对，都回退到配置的值，只记 debug 日志，不报配置问题。写失败只记 warn。
  - 符号链接：临时文件的位置上已经有东西（上次崩溃留下的，或者指向别处的链接）就先删掉，再用 `create_new` 加 O_NOFOLLOW 新建，不顺着链接写到别的文件里（`create_new` 挡住删和建之间新放的硬链接和符号链接；O_NOFOLLOW 在有 `create_new` 时是多余的，留着作双保险。这两处只在那段竞争窗口里起作用，测试造不出来，变异检查也就抓不到：去掉 O_NOFOLLOW 是等价变异，去掉 `create_new` 不是）；状态文件本身是链接时，rename 换掉的是链接。读用 O_NONBLOCK 打开、看句柄的类型：FIFO 不会挂住启动，也不读。
  - 权限和属主（sotty-f6 2026-10-22 定，`check_dir`）：读和写之前，从 `/` 沿着给出的路径逐级 lstat。上级的属主要是自己或 root，组和其他人不能写，带 sticky 位的公共目录（`/tmp`）例外；状态目录本身只能是自己的，组和其他人不能写，sticky 也不行。途中的软链接本身的属主要是自己或 root，再对它指向的那一串同样逐级查（相对路径按链接所在的目录算），最多跟 40 次。不先 canonicalize：链接放在别人能写的目录里时，canonicalize 以后查的是链接指向的真实路径，全能过，对方却随时能换掉链接。读到的文件再对句柄查一次：是自己的，组和其他人不能写。
    - 写的顺序：先查已经存在的那一段（走到第一个不存在的路径段就停），过了才建缺的目录（0700），建完再把整条路径查一遍。不过时什么也不建：不在别人能改的目录里建，也不顺着别人放的链接到别处去建（ac9 复查时的探针，`symlinks_are_checked_where_they_live_and_where_they_point`）。
    - 不过就不读（用配置的值）也不写，每个进程只记一次 warn（写明哪个路径、什么原因），不弹提示框：ssh 对 `~/.ssh/config` 严格（"must have strict permissions"）是因为它能执行命令，状态文件丢了只是回到配置的宽度。组可写的家目录也算不安全，和 sshd 的 StrictModes 一样。
    - 已经存在的目录不改权限，照 XDG Base Directory 0.8："If the destination directory exists already the permissions should not be changed"。粘贴图片的临时目录（`paste.rs`）在 `$TMPDIR` 里、整棵是 Sotty 自己的，所以会收紧，两处不同。
    - 【限制】测试拿不到 root，造不出属主是别人的目录、链接和文件：这几条判断在纯函数（`ancestor_problem`、`leaf_problem`、`link_problem`、`file_problem`）上测，调用链接属主那一处的变异抓不到；查 `/` 本身那一步在真实系统上总能过，也抓不到。建完目录以后的那次复查也是等价变异：已经存在的那段（整条路径都在时包括状态目录本身）建之前查过了，新建的目录是 0700、上级都可信，复查不会不过，留着作双保险。
    - 【限制】只看属主和 mode 位，不看 ACL：ACL 给了别人写权限的目录照样算可信。
    - 【推断，未验证】exFAT、FAT 这类没有属主的卷，以及勾了"忽略此宗卷上的所有权"的外置盘，目录一般显示成 0777 或者属主对不上，`XDG_STATE_HOME` 放在上面会被拒，侧栏状态不保存。
- **过渡用的接口**（第 2 批并掉，免得现在改 app.rs）：
  - `chrome::layout_sidebar(input, collapsed)`：第 2 批把折叠状态并进 `ChromeInput`，这个函数并进 `layout`。现在 app 用的 `layout` 给出的 `Chrome::sidebar` 是 None，画法和命中都和以前一样，只是侧栏头部的 "+" 换成了 28×24 的按钮。
  - `tabbar::SidebarHit`、`sidebar_hit`：app.rs 对 `Hit` 是穷举 match，第 2 批并进 `Hit`。
  - `tabbar::SidebarView`、`build_sidebar`：第 2 批把悬停和拖动状态并进 `TabBarModel`，函数并进 `build`。
- 手动验证的步骤随第 2 批写进 §7。


### 4.3 侧栏展开、收起的动画

用户 2026-10-21 提的需求（原话"展开收起sider不够丝滑呀，能不能做个动画"），方案是 sotty-f6 定的。

- **范围**：只有开关按钮、⌃⌘S、View 菜单这三种切换有动画（`Session::toggle_sidebar`）。拖分隔条照旧跟手；拖到 120 pt 以下是待收起，松手时从画出来的位置收起，也是这套动画（§4.2）。按住分隔条时如果侧栏还在滑，直接停在终点，从那里开始拖。
- **节奏**（`sidebar_anim.rs`）：200 ms，三次 ease-out。动画只记"侧栏露出来多少"（0–1）。还在滑时再按一次，就从当前位置往回滑，不跳回端点；时长按剩下的距离折算，速度和完整的一次一样。
- **只平移，不逐帧 resize**：
  - 切换时 `sidebar` 马上变成终点的状态，网格当场 resize 到最终尺寸，PTY 只收到一次 SIGWINCH，动画中途不 reflow。
  - 画帧时用 `chrome::sliding` 算这一帧的布局，暂时换进 `w.chrome`，画完再换回来；点击、悬停照旧按终点的布局算。
  - 侧栏用展开时的布局，按露出的比例平移，平移量取整到物理像素。左侧布局时网格贴着侧栏的右边一起移，超出窗口的部分被裁掉。右侧布局时网格不动（它的原点本来就是 0），侧栏盖在网格上滑。
  - 所以 tab 栏和侧栏改成每帧最后画；平时它们和网格不重叠，顺序没有影响。
  - 网格的 y 也跟着同一条曲线走（sotty-f6 复查时定）：左侧布局折叠后网格上方多一条，收起时网格从顶边慢慢下移到那一条下面，展开时反过来；网格的大小仍是终点的，所以还是只平移。右侧布局两端的 y 一样，不动。
  - 开关和 "+" 跟着侧栏平移，走到折叠时在网格上方那一条里的位置就停住（`SidebarChrome::parked`，`tabbar::layout_for`）：收起时被侧栏带到红绿灯右边（右侧布局是带到最右端）停下，展开时在那里等侧栏过来再一起走。所以它们不会当场出现或消失。选平移不选淡入淡出：只动位置，不用给 tab 栏加透明度。
  - 换成上方布局、换窗口、退出时，`sidebar_anim` 当场清掉，不等下一帧画的时候才清。
- **收起时点击按终点算**：收起的 200 ms 里，点击、悬停按终点（已收起）的布局算，点在还看得见的侧栏 tab 上会落进终端。这是有意的：动画很短，按画面算点击要让命中测试也跟着动画走，不值得。
- **跟着显示器刷新走**：动画中途每画完一帧就再要一帧，不自己定时。surface 用 Fifo，present 按刷新率放行。窗口被遮挡时不画，回来时动画已经过点，直接画终点。
- **减弱动态效果**：系统开了"减弱动态效果"时直接到位。前端每轮事件把缓存的值（`DisplayOptionsObserver::reduce_motion`）推给 `Session::set_reduce_motion`。缓存和"减少透明度"共用一个观察者（sotty-render.md §7.6）：建观察者时读一次 `NSWorkspace.accessibilityDisplayShouldReduceMotion`，之后只在 `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification` 里更新，SDK 的 NSAccessibility.h 写明这个选项变了也发这个通知（sotty-f6 2026-10-22 定）。以前是每轮现查，【实测】release 下第一次约 2 ms，之后每次约 8 ns；改成缓存是为了和"减少透明度"一致，不是为了性能。
- **性能**【实测】：
  - 条件：4K 离屏（3840×2160，2x），网格 211×68，每个 pane 都是真实的 sotty-vt 内核，铺满一屏带颜色的字。量的是 `render()` 这一帧在主线程上的 CPU 时间（`CLOCK_THREAD_CPUTIME_ID`），包括侧栏重建和网格实例整份重建，不含等 drawable 的时间。
  - 离屏时墙钟每帧约 8.2 ms，被 drawable 的节奏卡住，静止帧也一样，所以改量 CPU 时间。
  - 负载 8–14 下跑了三轮，取值范围：

    | | 静止重画 p50 | 滑动中 p50 | 滑动中 p99 | 滑动中最慢 | 切换后第一帧（含 resize）p50 |
    |---|---|---|---|---|---|
    | 1 个 pane | 0.23–0.38 ms | 0.41–0.86 ms | 0.92–1.92 ms | 1.18–2.15 ms | 0.60–1.20 ms |
    | 4 个 pane | 0.24–0.42 ms | 0.43–0.80 ms | 0.96–1.85 ms | 1.19–1.98 ms | 0.79–1.43 ms |

  - p99 都在 2 ms 以内，只有第一轮单 pane 的最慢一帧是 2.15 ms。1 个和 4 个 pane 差不多，【推断】开销跟着格子总数走，不随 pane 数线性增加。
  - 测量代码是临时加在 session.rs 测试里的，没有提交。
## 5. 配置项（定稿见 §9.1）

接在 sotty-aa 的 `config.rs` 上，需要改 `KNOWN`、`RawConfig`、`Config` 三处：

```toml
[window]
tab_position = "top"        # top | left | right
titlebar = "native"         # native（§2.3 的 A）| compact（B，40 pt）—— B 做不做待定

[theme]
# 见第 8 节
```

键名风格：【事实】sotty-aa 现有的键（`[font]` 下的 `family`、`size`、`fallback`）都是单个单词，还没有多词键的先例；`RawConfig` 直接用 serde 按字段名反序列化，没有 `rename_all`。所以多词键用 **snake_case**（`tab_position`），和 Rust 字段名一致，不用加 rename。暂定全文件统一用这一种。枚举值用小写单词。

【待定】键名风格还没最终确定。【事实】Otty 的 config.toml 用的是 Ghostty 那套扁平的 kebab-case 键名（`font-family`、`palette-0`），用户问过能不能从 Otty、Ghostty 导入配置。最终风格等调研的"配置导入和互通"一节出来，由 orchestrator 和用户确认；在那之前，新键照现有的 snake_case 写。

## 6. sotty-platform 新增的 API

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
/// 右键菜单：推到这一轮事件处理之后再弹，`at` 是 view 里的逻辑 pt（左上角原点）
pub unsafe fn pop_up_menu(ns_view, items: &[MenuItemSpec], at: (f64, f64),
    on_command: impl Fn(CommandId), is_enabled: impl Fn(CommandId) -> bool);
/// 就地编辑（Rename Tab）：在 view 上按 rect 叠一个原生 NSTextField，结束时回调一次
pub unsafe fn inline_text_field(ns_view, rect: Rect, font: InlineFieldFont, initial: &str,
    on_end: impl FnOnce(InlineEdit)) -> Option<InlineField>;
```

- 不新增外观 API：winit 的 `set_theme` 够用。
- 【待对齐】`Rect` 是否复用 sotty-render 的 `Rect`？sotty-platform 现在不依赖 sotty-render，我倾向在 platform 里自己定义一个最小结构，由 app 负责转换，不给 platform 增加依赖。

**规则：持有内核锁时不能进嵌套的 run loop**（复查意见）。`runModal`、`NSAlert.runModal`、同步的 `beginSheet` 等待之类会在当前调用里转一个新的 run loop，期间 winit 照常分发事件，我们的回调（按键、重画、PTY 唤醒）会在同一个主线程上、同一个调用栈里再去拿内核锁。内核锁是 `FairMutex`，不可重入，主线程等的是自己已经拿着的锁，就自锁了；跟 PTY 线程无关，单线程就能死锁。所以：

- 拿着 `core.lock()` 的作用域里只做内核操作，不调任何可能弹窗、等用户的平台函数；
- 要用户确认的事（关 tab、退出、打开链接、粘贴）都用不阻塞的 sheet 加完成回调。回调只往主线程队列投递结果，回到 `main_message` 以后再执行、再拿锁。一个窗口一次只挂一个 sheet，排队、替换和合并由 appcore 的 `dialog` 管（macos-shell.md §3.3）；
- 只是告知的提示（配置问题、缺字体、GPU 丢失等）也是不阻塞的 sheet，同一种还在排队时只留最新的。

## 7. 测试和手动验证

**自动测试（不开窗口）**

| 测试 | 位置 | 内容 |
|---|---|---|
| 区域划分 | `sotty-appcore/src/chrome.rs` 单元测试 | 三种位置下各区域互不重叠、拼起来覆盖整个窗口；拖动区和网格不相交；红绿灯不和任何 tab 重叠；全屏时让位收回，标题栏一直盖着时整个布局往下让开，菜单栏滑出时不重排；窗口比侧栏还窄时不出现负宽度；NaN、无穷大的输入换成默认值 |
| tab 布局 | `tabbar.rs` 单元测试 | 竖排的命中测试、滚动、活动 tab 完整露出 |
| 双击设置解析 | `sotty-platform` 单元测试 | `Maximize` / `Minimize` / `None` / 缺失 / 旧键 / 未知值 |
| 标题栏几何 | `sotty-platform/tests/macos_titlebar.rs`（harness = false，主线程） | 用**不显示**的 NSWindow 跑 `titlebar_metrics`：高度等于 `contentLayoutRect` 推出来的值，按钮在标题栏内并且垂直居中；内容视图换成翻转的视图（winit 的视图就是翻转的）时结果不变；标题栏空白处的 hitTest 落在 content view 上（系统行为变了会第一时间发现） |
| 系统发起的退出 | `sotty-platform/tests/macos_terminate.rs`（harness = false，子进程） | 子进程里跑不显示窗口的 winit 事件循环，在事件处理之外调 `terminate:`（和 Dock 的 Quit 同一个入口）：app 在等答复时照常收到事件；答复取消后进程继续，再来一次还会问；答复退出时先收到 `exiting` 再结束进程；delegate 的类自己实现了 `applicationShouldTerminate:` 时不覆盖、返回 Err |
| 渲染 | sotty-render 离屏 golden | 三种位置的 tab 栏截图，浅色和深色各一张 |

**用"不显示的 NSWindow"做自动测试时的约束**（orchestrator 2026-10-20 定，以后改这类测试都要遵守）：

1. 拿到 `NSApplication` 之后、创建任何窗口之前，立刻设 `activationPolicy = Prohibited`。这样不出 Dock 图标，app 也不会被激活。
2. 绝不调用 `orderFront`、`makeKey`、`makeKeyAndOrderFront`、`activate`。测试里断言每个窗口的 `isVisible()` 始终是 false。
3. 用 harness = false 的独立测试，在主线程上跑，只在 macOS 下编译。
4. 弹出真实窗口的代码（比如 `titlebar_probe --show`）只能放在 example 里由人手动运行，不能进 `cargo test`。

`titlebar_probe` 不带参数时也遵守 1、2 两条。

**手动验证（交给用户）**

1. `cargo run -p sotty-platform --example titlebar_probe -- --show --seconds 30`：会弹出 6 个窗口（现状、方案 A、方案 B 三种，浅色一列、深色一列，背景是对应主题的 tab 栏颜色），30 秒后自动退出。请看：
   - 方案 A（transparent+fullsize）和方案 B（unifiedCompact）的窗口顶部，有没有多余的线或毛玻璃；
   - 喜欢 32 pt 还是 40 pt；
   - 浅色一列里，红绿灯和背景的对比是否正常。

   终端里 `# after display` 之后的数字，和 §2.2 的表对比是否一致。
2. 接入后在 Sotty 里看：
   - 标题栏和 tab 栏是不是同一种颜色；
   - 系统在浅色和深色之间切换时，红绿灯、tab 栏、终端是否一起变化；
   - 窗口失焦时 tab 栏是否变淡。
3. 拖动和双击：
   - 在 tab 栏空白处、竖排时的侧栏头部、右侧布局的标题条上按住拖，窗口应该跟着走；
   - 在 tab 上按住拖，不应该拖动窗口（这是拖 tab 排序，见第 10 项）；
   - 在 tab 栏空白处双击，窗口应该缩放，和在 Finder 标题栏上双击的效果一样。**如果双击只是拖了一下、窗口没有缩放**，说明方案 1 拿不到 clickCount 2，要换成 §2.4 的方案 2；
   - 按住 Ctrl 在 tab 栏空白处点击，窗口不应该被拖动，也不应该缩放（Ctrl+点击等于右键）；
   - 拖动窗口松开之后（松开的事件可能被拖动吃掉），马上点一个 tab、点 tab 的 ×、在网格上 Cmd+点击链接，都应该一次就生效，不需要先多点一下。
4. 双击设置（可选）：在 系统设置 → 桌面与程序坞 →「连按窗口标题栏以」里改成"最小化"和"无操作"，再在 tab 栏空白处双击，效果应该和 Finder 一致。Fill 待查，不用测。
5. 全屏：
   - 进入原生全屏，tab 栏应该从最左边开始（不再给红绿灯让位）；
   - 鼠标移到屏幕顶部时，滑出的菜单栏会不会盖住 tab，被盖住时还能不能点到 tab；
   - 退出全屏后，红绿灯和 tab 栏的位置要恢复原样，不用动鼠标或者改窗口大小就该是对的（进出全屏后、窗口刚打开时，tab 栏都不应该先停在旧位置）；
   - 在 系统设置 → 控制中心 →「自动隐藏和显示菜单栏」里选"永不"（全屏时也一直显示菜单栏），再进全屏：tab 栏不应该被标题栏或菜单栏盖住，tab 能点到；
   - 改回默认设置再进全屏，在终端里跑 `trap 'echo WINCH' WINCH; while :; do sleep 1; done`，然后把鼠标反复移到屏幕顶部让菜单栏滑出、收回：不应该打印 WINCH，网格不跳动；
   - 已知可能出错的三种情况（§2.5），各看一遍 tab 栏是否被盖住、或者和顶边之间留了一段空：进全屏的那一刻菜单栏正好是滑出的（比如 Sotty 已经在别的全屏空间旁边，鼠标停在屏幕顶部时用快捷键进全屏）；全屏时去系统设置改"自动隐藏和显示菜单栏"；有两块分辨率相同的显示器时，把全屏窗口移到另一块上。
6. 竖排 tab：在 `~/.config/sotty/config.toml` 里依次写 `[window] tab_position = "left"`、`"right"`、`"top"` 并保存，每次窗口马上换布局，不用重启。左、右两种各看一遍：
   - 红绿灯不压在 tab 上；左侧布局时 "+" 在侧栏头部右端；
   - 开十几个 tab，侧栏放不下时，切到最后一个 tab（Cmd+9），它完整露出来；在侧栏上用滚轮或触控板往上滚，能滚到第一个 tab，滚的时候悬停高亮跟着指针下面的 tab 走；再按 Cmd+1，列表滚回顶部；
   - 横排时也一样：tab 多到放不下时，在 tab 栏上竖着或横着滚都能左右平移；
   - 右侧布局（2026-10-21 起标题条不显示标题，A2）：
     - 网格上方那一条没有文字、没有底边的分隔线，颜色和终端背景完全一样，看不出它和网格之间有分界；红绿灯在它左端，不压在网格的字上；侧栏和网格之间的竖线照旧；
     - 浅色、深色主题各看一次；系统在浅色和深色之间切换、改配置文件里的主题保存（热重载）后，那一条和终端背景一起变，不会留下一条旧颜色的带子；
     - 在终端里执行 `printf '\e]11;#336699\a'`（OSC 11 改背景）：那一条跟着变成同一种蓝色；执行 `printf '\e]111\a'` 恢复。再试一次反显：`printf '\e[?5h'`，那一条跟着网格一起反色，`printf '\e[?5l'` 恢复；
     - 把配置里 `[text]` 的 `minimum_contrast` 改成 4.5 保存：那一条的颜色不变，和网格背景仍然一样（这个设置只调文字颜色）；
     - 在那一条上按住拖，窗口跟着走；双击按系统设置缩放；单击，网格里不会出现选区；
     - 进原生全屏：鼠标移到屏幕顶部，系统的标题栏滑出来盖在那一条和网格上面，收回后恢复原样，不打印 WINCH；
     - 切到别的应用让窗口失焦：侧栏换成失焦的颜色（`chrome_inactive_bg`），网格上方那一条仍是终端背景，不跟着变；
   - 左侧布局（2026-10-21 去掉了标题条）：
     - 网格从窗口顶边开始，侧栏右边、网格上方没有标题条和分隔线；第一行文字的上边和侧栏头部里的红绿灯大致对齐，不被任何东西盖住；
     - 在网格最上面一行按住拖：选中文字，窗口不动；双击：选中一个单词，窗口不缩放、不最小化（【待验证】AppKit 会不会在透明标题栏的区域里自己处理双击，要看这一步）；
     - 在侧栏头部空白处（红绿灯和 "+" 之间）按住拖，窗口跟着走；双击按系统设置缩放；
     - 从 `top` 或 `right` 切到 `left`：网格多出一行左右（`tput lines` 变大），切回去行数恢复；
     - 进原生全屏：网格仍从顶边开始；鼠标移到屏幕顶部滑出的菜单栏盖住网格前一两行是预期的，收回后恢复，不打印 WINCH（第 5 项的 trap）；"全屏时始终显示菜单栏"时网格从菜单栏下面开始，不被盖住；
     - 把窗口拖到很窄，侧栏缩到大约 96 pt：红绿灯仍在侧栏头部里，不压到网格上；
   - 鼠标悬停在网格里的超链接上，左下角的状态条在网格里，不压在侧栏上；
   - 把 `sidebar_width` 改成 160 和 400 保存，侧栏宽度跟着变，网格列数随之改变。
   - 把窗口拖到很窄：侧栏先变窄，网格保持 20 列左右；侧栏缩到大约 96 pt 时窗口就拖不动了（最小尺寸），网格不会只剩一两列；右侧布局时红绿灯在网格上方，不压到侧栏上；Cmd+= 调大字号后，最小宽度跟着变大；
   - tab 多到放不下时，滚到最后几个，再把窗口拉宽：tab 栏不会留着一段空白，活动 tab 仍然露出来。

   然后三种位置各跑一遍 1–3 项。
7. 组字时的快捷键（命令表接入后）：用简体拼音输入 `ni` 但不上屏，再分别按 Cmd+T、Cmd+1、Cmd+V。每次命令都应该执行，组字被丢掉、候选窗消失，新 tab 里没有落进"你"或 "ni"（§10.3）。
8. 热重载：
   - 改 `~/.config/sotty/config.toml` 里的 `[font] size` 并保存，字号马上变，不用重启；先用 Cmd+= 放大再改别的键（比如加一个不认识的键），放大后的字号不被重置；
   - 故意写一个语法错误保存：弹出提示，说保留了之前的设置，窗口里的东西都不变；改回去保存后正常；
   - 同一个问题连续保存几次，只提示一次；配置里有一项写错（比如 `size = "big"`）时启动，提示一次，之后保存一次不改的配置，不再提示；
   - 在应用菜单点 Reload Configuration、或者按 ⌘⇧,，都会重读；有问题时每次手动重载都提示。
   - 改 `[font] family`（比如改成 "Monaco"）保存，字体马上换，tab 标题的字号和位置正常；改成一个没装的字体，提示 "Font not found: …, using Menlo"。再试两种写错的名字，提示后面接一句猜测：`"Menlo 13"` 接 `Font names don't include a size; try "Menlo"`；只写族名前一段（装了 Maple Mono NF CN 的话写 `"Maple Mono"`）接 `Installed families starting with "Maple Mono": …`，最多列 3 个；`"No Such Font 13"` 这类去掉数字也没装的，不提示。本地化的族名（`"苹方-简"`）只有前一句。
   - 写 `[font] cell_height = 1.3` 保存：行距马上变大，行数变少，`tput lines` 跟着变；删掉这一行保存，回到原样。都不出现 "not used yet"；
   - 写 `[text] bold_is_bright = true` 保存，跑 `printf '\e[1;31mbold red\e[0m\n'`：粗体变成亮红（9 号色）；写 `minimum_contrast = 7` 保存，暗色的命名色变得更亮，真彩色（`printf '\e[38;2;40;40;40mx\e[0m'`）不变；
   - 没装任何 Nerd Font、`font.fallback` 里也没有时，在终端里 `printf '\ue0b0\uf113\n'`：提示一次 "Some icons need a Nerd Font. Install one, or add one to font.fallback."；再打印一次、或者 Cmd+= 改字号，都不再提示；把 `[font] fallback` 改成一个装了的 Nerd Font 保存，图标正常显示，不再提示。（渲染器在画到私用区码点时才知道缺字体，没有回调，app 每轮事件之后查 `Renderer::nerd_font_missing()`。）
9. 主题和外观：
   - 不写 `theme`（默认跟随系统）：系统设成浅色时启动，第一帧就是 Sotty Light，不先闪一下深色（隐藏窗口的 `theme()` 一定有值，见 §8.4，这一条验的是画出来的颜色）；在系统设置里切换浅色、深色，终端、tab 栏、红绿灯一起变；
   - 写 `theme = "Sotty Light"` 保存：马上变成浅色，红绿灯也是浅色样式；这时切换系统外观，Sotty 不跟着变；删掉这一行保存，又跟随系统；
   - 写 `theme = "No Such Theme"`：提示 "theme `No Such Theme` was not found; using …"，其他设置照常生效；
   - 在 `~/.config/sotty/themes/` 里放一个 `mine.toml`，配置写 `theme = "mine"`，再改 `mine.toml` 的 `background` 保存：不用动 config.toml，颜色马上变；
   - 写 `[colors.terminal] background = "#000000"` 保存：背景变黑，tab 栏的颜色跟着推导；
   - （等内核实现了 mode 2031 和 997 再验；【事实】现在的 alacritty 后端还没有）在终端里跑 `printf '\e[?2031h'; cat -v`，然后切换系统外观（跟随系统时）：马上打印出 `^[[?997;1n` 或 `^[[?997;2n`，不用先按键。最后按 Ctrl+C 退出。
10. 拖动 tab 排序（§4.1）：开 4 个 tab，横排、左侧、右侧各试一遍：
   - 单击 tab 只是切换，不会挪动；手抖一下（几个像素以内）也不会挪；
   - 把第 1 个拖到第 3 个的位置：拖的过程中其他 tab 让开，松开后顺序变了，活动 tab 是被拖的那个；
   - 拖到网格上（或者竖排时拖出侧栏）：预览回到原位，松开后顺序不变；
   - 拖到一半按 Cmd+Tab 切走：回来后顺序不变，没有残留的拖动；
   - 落脚点（§4.1）：拖起来以后，松手会落到的那一格出现圆角虚线框，跟着目标位置走；拖回原位也有框；拖到网格上（竖排时拖出侧栏）框消失，拖回栏里再出现。单击切换 tab 时不闪框。浅色、深色主题各看一次，框都看得清；
   - 拖到一半按 Esc：tab 回到原位，框消失，终端里没有收到 Esc（比如在 vim 的插入模式里拖，按 Esc 不会退出插入模式）。继续按着鼠标移动，tab 不再跟着走；松开后顺序不变；
   - 拖 tab 时窗口不动（§2.4 的更正）。横排时拖 tab 和加号、竖排时拖侧栏里的 tab，窗口都不能跟着走；
   - 在 tab 栏空白处、竖排时侧栏顶部、右侧布局的标题条上拖动窗口，都能拖；双击按系统设置缩放，和以前一样。
11. 系统发起的退出：先开两个 tab，一个跑 `sleep 600`，另一个空闲；再切到别的 app，让 Sotty 不在前台。
   - 在 Dock 的 Sotty 图标上右键选 Quit：Sotty 应该来到前台，弹出 "Quit Sotty?"，正文是 "1 tab has a running process."。【待验证】app 不在前台时确认框能不能自己到最前面，已经加了激活，要实机看。
   - 点 Cancel：Sotty 照常运行，两个 tab 都在。再从 Dock 退出一次，还会再问。
   - 点 Quit：Sotty 退出，`sleep` 被结束（`pgrep -f "sleep 600"` 查不到）。`~/Library/Application Support/Sotty/run/` 下没有残留这次进程的 `sotty-<pid>.sock`。
   - 把 `sleep` 停掉，再从 Dock 退出：不问，直接退出。
   - 可选：开着 `sleep 600` 注销或关机，Sotty 先问。点 Cancel，系统提示 Sotty 中断了注销；点 Quit，注销接着进行。
12. `sotty import otty`（§9.3）：自动测试只用自己编的 fixture，用户真实的 Otty 配置要手动试一次。
   - `cargo run -q -p sotty-cli -- import otty`：读 `~/.config/otty/config.toml`，什么也不写。看 stdout 的配置片段和 stderr 的报告：主题、字体（全名原样保留，例如 `Maple Mono NF CN Medium`）、字号、`cell_height = 1.15`、`thicken`、颜色都在；`sidebar-width`、`open-with-app` 等列在 Not Imported 里；最后一行说没有写任何文件。
   - 写到临时目录试一次，不碰真实的 `~/.config/sotty`：`XDG_CONFIG_HOME=$(mktemp -d) cargo run -q -p sotty-cli -- import otty --write`，看写出的 `sotty/config.toml` 和 `sotty/themes/*.toml`。再跑一次，应该都是 "Already there"。
   - 想用的话，再把 `XDG_CONFIG_HOME` 指到那个临时目录启动 Sotty，看主题、字体、行高是否符合预期：字体应该是 Medium 字重，不是 Menlo，也没有字体问题提示。
13. `sotty import ghostty`（§9.3）：装了 Ghostty 的话手动试一次，自动测试只用 fixture。
   - `cargo run -q -p sotty-cli -- import ghostty`：stderr 开头的 `Read …` 列出读了哪些文件，应该和 Ghostty 实际读的一致（XDG 的 `config`、`config.ghostty`，Application Support 下的，再是 `config-file` 引用的）；什么也不写。
   - 写文件时注意：Ghostty 的配置目录也看 `XDG_CONFIG_HOME`，直接把它指到空的临时目录会读不到 XDG 下的 Ghostty 配置。先拷一份：`T=$(mktemp -d); cp -R ~/.config/ghostty "$T/ghostty"; XDG_CONFIG_HOME=$T cargo run -q -p sotty-cli -- import ghostty --write`，看 `$T/sotty/` 下写出的文件。
   - 主题用的是 Ghostty 自带的主题时，报告里应该是 Approximate（Sotty 有同名主题）或 Not Imported，不会读 Ghostty.app 里的主题库。
14. `sotty import itermcolors`（§9.3）：自动测试只用 fixture，下面两步需要人眼看。
   - 找一个 `Color Space` 是 P3 的预设（iTerm2-Color-Schemes 里有几百个），`XDG_CONFIG_HOME=$(mktemp -d) cargo run -q -p sotty-cli -- import itermcolors <文件> --write`，用写出的主题启动 Sotty，和 iTerm2 里同一个预设并排比较，颜色应该看不出差别（超出 sRGB 的几种颜色在广色域屏幕上 iTerm2 会更艳）。
   - 装了 iTerm2 的话：把一个没写 `Color Space` 的预设导入 iTerm2，和 Sotty 导入的并排比较，颜色应该看不出差别（两边都按 Calibrated 读）。
15. Dock 角标和跳动（规则见 `crates/sotty-appcore/src/attention.rs`；自动测试只覆盖纯逻辑和角标读回，跳动没法自动查）。用打包好的 Sotty 或 `cargo run`，开 3 个 tab，第 2、3 个各跑一个 Claude Code：
   - 停在第 1 个 tab，让第 2 个 tab 的 Claude Code 弹出权限确认（Blocked）：Dock 图标出现角标 1，图标不跳（Sotty 在前台）。
   - 切到别的 app：不跳（第 2 个 tab 是在前台时 Blocked 的）。再让第 3 个 tab 进入 Blocked：角标变 2，Dock 图标跳一次就停。第 3 个 tab 回答完、又进入 Blocked：不再跳。
   - 回到 Sotty、切到第 3 个 tab 看一眼，再切回第 1 个、切到别的 app，让它再进入 Blocked：跳一次。
   - 在一个 tab 里让 Claude Code 答完一轮（Done），切到别的 app 等 60 秒以上：idle_prompt 把它变成 Blocked，角标照常算它，Dock 不跳。"Done 之后变成的 Blocked 不跳"对所有 agent 都生效，Codex 这类也一样；这是 sotty-f6 定的，用户觉得该跳可以推翻。
   - 某个 tab 任务结束（Done）：角标加 1，不跳；切到这个 tab 后角标减 1。关掉一个 Blocked 的 tab，角标减 1。全部看过之后角标消失。
16. 全屏菜单和 Settings…（§10.2）：
   - View 菜单里有 "Enter Full Screen"，按 ⌃⌘F 进入原生全屏，再按一次退出；全屏时这一项是 "Exit Full Screen"。用绿色按钮进的全屏，菜单也是 "Exit Full Screen"，⌃⌘F 也能退出。看 View 菜单里有没有系统自己加的另一个 "Enter Full Screen"，有的话两项重复，告诉我。【待验证】
   - 用空的配置目录启动，不碰真实配置：`XDG_CONFIG_HOME=$(mktemp -d) cargo run -p sotty-app`。按 ⌘,：默认文本编辑器打开一份新文件，每项都注释掉；去掉 `[font]` 和 `size = 13` 前面的 `# `，改成 16 保存，字号马上变大。
   - 文件已经存在时按 ⌘,：打开的是原来的文件，内容不变。
   - 打不开时要看得到：`d=$(mktemp -d); mkdir -p $d/sotty; ln -s $d/gone.toml $d/sotty/config.toml; XDG_CONFIG_HOME=$d cargo run -p sotty-app`，按 ⌘,：弹出 "Sotty couldn't open the settings file."，说明里写着是指向不存在文件的符号链接，`$d` 里没有多出 `gone.toml`。把链接换成目录（`rm $d/sotty/config.toml; mkdir $d/sotty/config.toml`）再按 ⌘,：提示 "it is not a regular file"。
17. 双击间隔：系统设置 → 鼠标（或触控板）里把"连按速度"调到最慢，重启 Sotty，在一个单词上慢慢点两下，应该选中整个单词；调回默认后，同样慢的两下只是单击。
18. 打包好的 app（§11）：跑 `scripts/package-macos.sh`，在 Finder 里双击 `target/release/bundle/Sotty.app`。
   - 从 Finder 双击能启动；Dock 上显示的名字是 Sotty，图标是浅色方块上一个深色圆、圆里白色的 `>_`；"About Sotty" 里是 Sotty、版本 0.1.0 和同一个图标；
   - 可执行文件剥过符号表、改过源码路径（§11）：能启动，开几个 tab、⌘, 打开设置窗口都正常；`target/release/bundle` 里 Sotty.app 旁边有 `Sotty.dSYM` 和 `sotty-cli.dSYM`；
   - `ls Sotty.app/Contents/MacOS` 里有 `Sotty` 和 `sotty-cli` 两个文件，`Sotty.app/Contents/MacOS/sotty-cli --help` 打印用法；活动监视器里进程名是 Sotty；
   - 在 Sotty 里跑 `locale`，`LC_CTYPE` 是 UTF-8；`echo $TERM_PROGRAM` 是 Sotty；
   - 在 Sotty 的 zsh 里跑 `whence -p sotty`：是 `$SOTTY_BIN_DIR/sotty`，`echo $path[1]` 就是 `$SOTTY_BIN_DIR`（要等 sotty-aa 建软链接的改动合进来）；`sotty session list` 能列出这个 Sotty 的 pane；`"/path/to/Sotty.app/Contents/MacOS/sotty-cli" session list` 结果一样；
   - 按 ⌘Q 正常退出；再次双击能启动。
19. 右键菜单（§10.6），开三个以上 tab：
   - 在第二个 tab 上右键：菜单是 New Tab、Duplicate Tab、Rename Tab、分隔线、Close Tab、Close Other Tabs、Close Tabs to the Right；活动 tab 没有切过去；Ctrl+点击 tab 弹同一个菜单；
   - 在最后一个 tab 上右键：Close Tabs to the Right 是灰的；只剩一个 tab 时 Close Other Tabs 也是灰的；
   - 在一个 tab 里跑 `cd /tmp && printf '\e]7;file://%s%s\a' "$(hostname)" "$PWD"`（手动报告目录），右键它选 Duplicate Tab：新 tab 出现在它右边，`pwd` 是 `/private/tmp` 或 `/tmp`；在一个没有报告过目录的 tab 里 `cd /usr` 后 Duplicate，新 tab 在 `/usr`；再在活动 tab 以外的一个 tab 上右键选 New Tab，新 tab 的目录是被点那个 tab 的，不是活动 tab 的；
   - Rename Tab：标题上出现输入框（见第 24 项），预填当前标题，全选后输入 `build` 回车，tab 和窗口标题都变成 build；在这个 tab 里跑 `printf '\e]2;other\a'`，标题仍是 build；再 Rename、清空后回车，标题变回 other；按 Esc 取消时什么也不变；
   - Rename 时在名字两头多敲几个空格：tab 上的名字没有空格；原样确认预填的标题（两头加了空格也算）时，标题不变成自定义名字，之后程序改标题照样跟着变；
   - 在一个 tab 里跑 `sleep 2; printf '\e]2;after\a'`，马上开始 Rename，等标题变成 after 之后直接按回车：标题是 after，再跑 `printf '\e]2;again\a'` 时变成 again（没有被固定成名字）；
   - 双击一个 tab：标题上出现同一个输入框；点 tab A、点一下终端、马上再点 A：不出现输入框；点 A、右键终端（关掉菜单）、再点 A：也不出现；
   - 先在终端里复制一段文字，再开始 Rename：在输入框里按 ⌘A 全选、⌘C、⌘X、⌘V 都作用在输入框上，终端里没有粘贴进任何东西；终端里没有选区（菜单栏的 Copy 是灰的）时，输入框里的 ⌘C 照样能用；
   - 在一个 tab 里跑 `sleep 100`，在另一个 tab 上选 Close Other Tabs：只问一次（"Close other tabs?"，"1 tab has a running process."），选 Close 后只剩被点的 tab；
   - 改成竖排（`tab_position = "left"`），右键 tab：Close 那组的最后一项叫 Close Tabs Below，确认框的标题是 "Close tabs below?"；
   - 挪 tab 栏（先备份自己的 `~/.config/sotty/config.toml`）：
     - tab 在顶部时右键一个 tab：Close 那组下面是分隔线和 Move Tabs to the Left、Move Tabs to the Right；在 tab 栏空白处（最后一个 tab 和 + 之间、或者 + 上）右键：只有这两项；
     - 行为变化：顶栏空白处 Ctrl+点击现在弹这个菜单（Ctrl+点击等于右键），按住 Ctrl 拖不动窗口；不按 Ctrl 时拖空白处照常移动窗口；
     - 选 Move Tabs to the Left：tab 马上挪到左边的侧栏，宽度是 `sidebar_width`；配置文件里 `tab_position = "left"`，别的行、注释都没变（`git diff --no-index` 对比备份）；再右键：两项变成 Move Tabs to the Top、Move Tabs to the Right；
     - 选 Move Tabs to the Right、再选 Move Tabs to the Top：每次都马上挪过去，配置文件里只有那一个值在变；
     - 删掉（挪走）配置文件后选一项：文件按模板建出来，只有 `[window]` 和 `tab_position` 两行没被注释掉；
     - 在配置文件里故意写错一行（比如 `[window` 少个括号）后选一项：tab 不动，弹出配置问题的提示（说有语法错误），文件没被改；
     - 配置文件是指向别处（比如 dotfiles 目录）的符号链接时选一项：`ls -l` 看链接还在，改的是链接指向的文件；
     - 在编辑器里开着配置文件、改一行但不存：挪 tab 栏照常；存了以后编辑器里的内容和磁盘一致（编辑器会提示文件在外面变了，这是预期的）；
   - 在网格上选中一段文字后右键：选区还在，菜单是 Copy、Paste、Select All，Copy 复制的是这段文字；没有选区时 Copy 是灰的；Select All 选中全部 scrollback；
   - `printf '\e]8;;https://example.com\e\\link\e]8;;\e\\\n'` 后在 link 上右键：最前面多出 Open Link、Copy Link；Copy Link 后粘贴出来是 `https://example.com`；
   - 跑 `vim`（开着鼠标上报，`:set mouse=a`）时右键：交给 vim，不弹菜单；按住 Shift 右键才弹；
   - 拖着选区不松手时右键：菜单弹出，关掉菜单后再移动鼠标，选区不再跟着变。
20. zsh shell integration（`docs/design/shell-integration.md`；自动测试用临时 HOME 跑真实 zsh，下面这些要在用户自己的配置下看）。登录 shell 是 zsh，用 `cargo run -p sotty-app` 或打包好的 app：
   - 新 tab 的标题是 `~`；`cd /tmp` 后变成 `/tmp`；跑 `sleep 3` 时是 `sleep 3`，结束后回到目录；
   - `echo ${ZDOTDIR-unset}` 和在 Terminal.app 里一样；`env | grep -e SOTTY_INJECTION -e ZDOTDIR` 和 Terminal.app 里一样（只有你自己导出的 ZDOTDIR）；`history` 里有以前的记录，新敲的命令在 Terminal.app 里也能看到；
   - 用 compinit 的话，开过几个 tab 之后：`ls -A Sotty.app/Contents/Resources/shell-integration/zsh`（`cargo run` 时是 `crates/sotty-appcore/shell-integration/zsh`）里只有四个启动文件和 LICENSE-vscode.txt，没有 `.zcompdump`；打包的 app 上 `codesign --verify --strict Sotty.app` 仍然通过；
   - `cd /tmp` 后按 ⌘T：新 tab 的 `pwd` 是 `/tmp`（不是 `/private/tmp`）；
   - 跑 `seq 100`，再按 Ctrl+L：往上翻还能看到 1–100；
   - 用 oh-my-zsh 的话：标题是 oh-my-zsh 设的那种（`user@host: ~`），不是 Sotty 的 `~`；
   - 用 powerlevel10k 的话：启动时没有 instant prompt 的警告；开 transient prompt 时回车几次，再 Ctrl+L，看上一个提示符有没有错位；
   - `sotty` 命令在 PATH 里：`which sotty` 指向 `$SOTTY_BIN_DIR/sotty`，`echo $PATH | tr : '\n' | grep -c sotty` 是 1；用 oh-my-zsh、powerlevel10k（开着 instant prompt）时各看一遍；
   - 用 direnv 的话：`cd` 进一个有 `.envrc` 的目录再 `cd` 出来，`which sotty` 仍然找得到；
   - 配置里写 `[shell]` / `integration = false` 保存，新开的 tab 标题回到 Shell，已经开着的 tab 不变。
21. 侧栏折叠和拖宽度（§4.2）。先备份 `~/.local/state/sotty/state.toml`（设了 `XDG_STATE_HOME` 的话是 `$XDG_STATE_HOME/sotty/state.toml`），没有就算了。左侧、右侧布局各试一遍：
   - 侧栏头部有开关和 "+" 两个按钮。悬停开关：按钮有底色，过一会儿出现 tooltip "Hide Sidebar (⌃⌘S)"。点它：侧栏收起，网格变宽；开关和 "+" 挪到网格上方那一条里（左侧布局紧跟红绿灯，右侧布局在最右端），tooltip 变成 "Show Sidebar (⌃⌘S)"。再点一下展开，宽度和收起前一样；
   - 按 ⌃⌘S、点 View 菜单里的那一项，效果同上。侧栏展开时那一项是 "Hide Sidebar"，收起后是 "Show Sidebar"（用开关按钮、拖到收起，菜单标题都跟着变）。按住 ⌃⌘S 不放，只切换一次；
   - 左侧布局收起、展开时 `tput lines` 差 1–2 行（网格上方多了、少了那一条）；右侧布局只变 `tput cols`；
   - 指针移到侧栏和网格之间那条竖线上，或者侧栏里紧挨着它的 8 pt：光标变成左右箭头，竖线变深。移到网格那一边就回到普通箭头；从这里直接移到网格里的超链接上，是手形；
   - 右侧布局，终端里有 scrollback 时：指针移到网格右边缘（挨着侧栏）滚动条变粗，那里按住拖的是滚动条，不是侧栏宽度；再往右进了侧栏那 9 pt 才是拖宽度；
   - 快速双击侧栏开关（收起、展开两种状态各试一次）：侧栏只切换一次，窗口不缩放、不最小化（系统设置里双击标题栏设成缩放时最容易看出来）；
   - 按住竖线拖：侧栏边缘跟着指针走，按下时不跳；拖的过程中指针离开竖线、甚至拖到窗口外，照样跟着。宽度最窄 160 pt、最宽 400 pt；
   - 在终端里先跑 `trap 'echo WINCH $(tput cols)' WINCH; while :; do sleep 1; done` 再拖：打印出的列数跟着变，拖得快时也不会每个像素都打印一次（一帧最多一次）。【限制】reflow 还没做，变窄时右边超出的字会被截掉；
   - 往外拖到侧栏不到 120 pt：侧栏不收起，停在最窄，边缘只跟着指针走一小段；整条侧栏的内容变淡（浅色主题下是变浅），中间出现侧栏开关的图标。看提示够不够明显，一眼能不能看出"松手就收起"；
   - 这时在终端里跑着上面的 WINCH 打印：过界以后再怎么拖都不打印；
   - 不松手拖回来：提示消失，照常调宽度。再拖过去松手：侧栏从画出来的位置滑走收起。再点开关展开：回到按下之前的宽度；
   - 拖到待收起时按 ⌘Tab 切走：侧栏不收起，停在最窄；
   - 拖到待收起时按 ⌃⌘S：侧栏收起。再按一次展开：回到按下之前的宽度，不是最窄；
   - 在竖线上只按一下不拖：什么也不变，网格里不出现选区；
   - 拖到一半按 Cmd+Tab 切走：侧栏停在当时的宽度，回来以后移动指针侧栏不再跟着走；
   - 拖到某个宽度、收起，然后退出 Sotty 再启动：侧栏是收起的；展开后是刚才的宽度。`cat` 状态文件：第一行是说明，`[sidebar]` 下有 `width`、`collapsed` 和 `config_width`。退出 Sotty，把 config.toml 的 `sidebar_width` 改成别的值再启动：侧栏是新配置的宽度，折叠状态照旧；
   - 在 config.toml 里改 `[window] sidebar_width = 300` 保存：侧栏变成 300。再拖成别的宽度，然后只改一个无关的设置保存：侧栏保持拖出来的宽度，不会回到 300（只有 sidebar_width 本身改了才以配置为准）；
   - 改成 `tab_position = "top"`：没有开关和竖线；View 菜单里 Hide Sidebar 是灰的，按 ⌃⌘S 什么也不变，终端里也收不到（比如 `cat -v` 不打印东西）。改回 `"left"`：侧栏是之前的状态；
   - 把窗口拖到很窄，侧栏被挤窄以后拖竖线：从画出来的位置开始拖，不跳；
   - 进原生全屏：开关和竖线照常能用；竖线跟着整个布局让开顶部的标题栏，从上到下都能按住拖；
   - 最后把备份的状态文件放回去（没有备份就删掉 `state.toml`）。
22. 菜单快捷键的修饰键严格匹配（§10.3"修饰键严格匹配"）。自动测试用的是合成事件，真实键盘开着 Caps Lock 时事件的字符是什么样，只能在这里看。Caps Lock 开着、关着各做一遍：
   - ⌘T 新开 tab，⌘W 关掉当前 tab；⌘⇧] 和 ⌘⇧[ 切换 tab；
   - ⌘, 打开 Settings，⌘⇧, 重载配置（会提示），两个不串；
   - 分屏（命令表里有了以后）：⌘D 和 ⌘⇧D 各做各的，Caps Lock 开着时按 ⌘D 也不会变成 ⌘⇧D 的那个；
   - Window 菜单里 Zoom Pane 显示 ⌘⇧↩；按 ⌘⇧↩ 放大 pane；只按 ⌘↩ 不放大，菜单栏标题不闪。
23. 侧栏展开、收起的动画（§4.3）。左侧、右侧布局各试一遍：
   - 点开关、按 ⌃⌘S、点 View 菜单里的那一项：侧栏滑进滑出，大约 0.2 秒，开头快、收尾慢，不闪、不跳；
   - 左侧布局：网格贴着侧栏的右边一起移，中间不露缝；网格的上边也是慢慢移的（收起时下移、展开时上移一条），第一帧不跳；开关和 "+" 跟着侧栏走，停在红绿灯右边，不会突然出现或消失；
   - 右侧布局：网格不动，侧栏盖在网格上滑，滑过的地方露出底下的字；开关和 "+" 跟着侧栏走，停在最右端；
   - 右侧布局下，在终端里滚动让滚动条出现，马上切换：滚动条被侧栏盖住，不会画在侧栏上面；
   - 分屏以后在右侧布局切换：pane 之间的分隔线和失焦 pane 变暗的那层都在侧栏下面，不会盖到侧栏上；
   - 在终端里先跑 `trap 'echo WINCH $(tput cols)x$(tput lines)' WINCH; while :; do sleep 1; done`，再切换：每切换一次只打印一行；
   - 快速连按两次 ⌃⌘S（第二次在侧栏还在滑的时候）：侧栏从半路折回去，不跳到一端再出发；
   - 分屏成 2–4 个 pane 再切换：分隔线、失焦变暗跟着网格一起移；
   - 拖分隔条：侧栏照旧跟着指针走，没有动画。拖到 120 pt 以下松手，侧栏从松手时的位置滑走，不跳；开着减弱动态效果时直接收起；
   - 系统设置 → 辅助功能 → 显示 → 打开"减弱动态效果"，回到 Sotty 再切换：侧栏直接到位。关掉以后，又有动画了；
   - 120 Hz 的屏幕（ProMotion）上看：动画和系统的动画一样顺；
   - 上方布局（`tab_position = "top"`）：⌃⌘S 什么也不变。
24. 就地改名（§10.6"就地改名"），开三个以上 tab，顶部和左侧布局各做一遍：
   - 双击一个 tab：标题原地变成输入框，文字全选，字的位置、字号、粗细和原来的标题对得上，没有跳；tab 栏别的部分（图标、×、其他 tab）不动；
   - 输入 `build` 后点终端：提交，标题变成 build，键盘焦点回到终端（敲字进终端）；
   - 再双击，输入一些字后按 Esc：输入框消失，标题不变；按 Tab：提交；
   - 清空后按回车：恢复程序设的标题；
   - 正在改名时按 ⌘Tab 切到别的 app：提交，回来时输入框已经不在了；
   - 正在改名时拖窗口边缘 resize、切 tab（⌘⇧]）、在左侧布局拖侧栏的竖线、按 ⌃⌘S 收起侧栏、⌘T 新开 tab：都先提交，输入框不会停在错的位置；
   - 正在改 A 时双击 B：A 提交，B 开始改；
   - 左侧布局下按 ⌃⌘S 收起再展开，侧栏还在滑的时候双击一个 tab：不开始改名；滑完再双击，能改；
   - 先在另一个 tab 里跑 `sleep 5; exit`，马上回来双击当前 tab 开始改名：5 秒后那个 tab 的 shell 退出（显示 Process Exited），不影响正在改的；关掉正在改的 tab 本身（右键 Close Tab）：输入框消失，没有改名；
   - 改名时按 ⌘↑、⌘↓：光标移到开头、结尾，不提交，终端不滚动；按 ⌥⌘ 方向键、⌃⌘ 方向键、⌃Tab：输入框里没有这些键的用处，照常执行命令（切 pane、调 pane 大小、切 tab），改名先提交；
   - 用拼音输入法在输入框里打字，按回车选词：只是把字上屏，不提交；再按一次回车才提交；
   - 在输入框里打几个字后按 ⌘Z：撤销；⇧⌘Z：重做；Edit 菜单里 Undo、Redo 这时可用。改完 A 按回车、马上双击 B 开始改：Undo 是灰的，⌘Z 撤销不回 A 里打的字（进程内测试已覆盖，这里在真实窗口上再看一次）。不在改名时 Edit 菜单里两项是灰的，在终端里按 ⌘Z 不被菜单吃掉，和加这两项之前一样交给终端；
   - 【推断】未验证：设置窗口（SwiftUI）里的输入框按 ⌘Z、⇧⌘Z 能撤销、重做（Undo、Redo 只看 key 窗口的 first responder 是不是 NSText）。
25. winit 前端的连击次数（§4.2 侧栏开关那一条）。用 `cargo run -p sotty-app`：
   - 左侧布局下点侧栏开关，马上按住标题栏空白处拖：窗口跟着走（原先这一下被吞掉）；双击开关：只开关一次，窗口不缩放；
   - ⌘D 分屏，焦点在右边，在左边 pane 的一个词上双击：焦点切到左边，这个词被选中；
   - 在一个词上双击，两下之间手往旁边挪一点（不超过半个字宽，但跨过格子边界）：仍然选中词；
   - 双击标题栏空白处：按系统设置缩放（或最小化、不动作），和改之前一样；
   - 点侧栏开关或 tab，马上在网格上点一下；点分屏的分隔条，马上在紧挨着它的网格上点一下：都不当成双击选词。【未验证】AppKit 的 clickCount 跨区域会不会接着数；Session 拿到前端给的次数就照用，不看上一下点在哪里，所以接着数的话这里会选词（Swift 外壳也一样）。

## 8. 主题系统

用户 2026-10-20 的决定见 `docs/research/theming.md` §10.10（"全部按建议"）。这一节只写 Sotty 怎么落地，调研和取舍不重复，引用 theming.md 的章节。

### 8.1 分工和数据流

| 环节 | 谁做 | 内容 |
|---|---|---|
| 主题文件 → `Theme` | sotty-31（`sotty_render::theme`） | 解析、推导缺省的 `[ui]`、对比度兜底、合并覆盖项（theming §10.2） |
| 自带主题的数据 | 文件和列表条目由我加，代码归 sotty-31 | `crates/sotty-render/themes/*.toml`，由 `builtin_themes()` 导出 |
| 选哪个主题、跟随系统、热重载 | 我（sotty-app） | 解析配置里的 `theme`、找文件、在外观变化或重载时切换 |
| 调色板、997 推送、清动态颜色 | sotty-52（内核），接口由 sotty-f1 对齐 | `set_palette` 之后由内核处理（theming §10.8） |
| 字体度量、`minimum_contrast`、`cell_height` | sotty-31 | 启动时放进 `RenderConfig`（`app::render_config`），重载时 `cell_height` 走 `set_font`，`[text]` 走 `set_minimum_contrast`、`set_bold_is_bright`（已接上） |

和 sotty-31 已对齐的接口（2026-10-20，sotty-31 正在实现）：

```rust
// sotty_render::theme
pub fn builtin_themes() -> &'static [(&'static str, &'static str)];   // (名字, TOML 源文本)
impl ThemeOverrides {
    /// 宽松解析 config.toml 的 [colors]：坏的项跳过并记问题，其余照用。
    pub fn from_table(t: &toml::Table) -> (ThemeOverrides, Vec<ThemeProblem>);
}
impl Theme {
    /// Err 只在两种情况：TOML 语法错，或者 [terminal] 的必填颜色缺失、写错。
    /// 其他问题（缺 [meta]、可选颜色写错、不认识的键、显式写的颜色达不到对比度）进 Vec，主题照常可用。
    pub fn from_toml(src: &str, ov: &ThemeOverrides) -> Result<(Theme, Vec<ThemeProblem>), ThemeError>;
    pub fn appearance(&self) -> Appearance;   // [meta] appearance，没写或写错时按背景亮度算
}
pub struct ThemeProblem { pub path: String, pub message: String }   // ThemeError 是它的别名
```

- `ThemeOverrides` 实现 `Clone + PartialEq + Default`，作为 `Config` 的一个字段，热重载时参与新旧比较。
- `ThemeProblem.path` 是相对路径（`terminal.palette[3]`、`ui.accent`）。前缀由 app 加：主题文件的问题前面加文件名，覆盖项的问题前面加 `colors.`。
- 缺 `[meta] name` 时 `Theme.name` 为空，由 app 用文件名补上。

### 8.2 选主题

```toml
theme = { light = "Sotty Light", dark = "Sotty Dark" }   # 默认：跟随系统
theme = "Catppuccin Mocha"                              # 固定一个
theme = "/Users/me/themes/mine.toml"                    # 绝对路径
```

- **按名字找**：先找用户目录 `~/.config/sotty/themes/`，再找自带主题，用户的优先（theming §10.1）。
  - 名字先规范化：转小写，空格换成 `-`，常见的带重音的拉丁字母换成不带的，所以 `"Catppuccin Mocha"` 对应 `catppuccin-mocha.toml`，`"Rosé Pine"` 对应 `rose-pine.toml`。自带主题的名字也按这条规则比较。
  - 名字里有 `/`、`\` 或 `..` 的不当名字处理；相对路径不接受，提示 "use a theme name or an absolute path"。
  - 用户目录里的主题是指向不存在的文件的符号链接时，报 "the link points to a missing file"，退回默认主题，不悄悄改用同名的自带主题。判断"不存在"看链接本身（`symlink_metadata`），因为 `exists()` 会跟随链接。
  - 【待办】上 Windows 时，名字里的 `:` 也要拒绝（`C:x` 这类名字 join 之后会跳出 themes 目录），或者改成检查 `file.parent() == dir`。macOS 上 `:` 只是普通字符，现在不处理。
- **Ghostty 等别家的主题文件**不能直接引用，要先用 `sotty import` 转换（用户决定 4）。
- **找不到、或者 `from_toml` 返回 Err**：这一边退回默认的 Sotty Light 或 Sotty Dark，报一条配置问题，其他配置照常生效。
- 表写法里只写了一边（比如只写 `dark`）：另一边用默认值，不报问题。

### 8.3 覆盖项

`[colors.terminal]` 和 `[colors.ui]` 的键和主题文件相同（theming §10.3）。同一份覆盖同时作用于浅色和深色两套主题，先合并覆盖项再推导，所以覆盖了 `background` 之后，推导出来的 chrome 颜色会跟着变。`palette = { 4 = "#5c8aff" }` 的下标接受 0–255，16 以上的并入 indexed。

### 8.4 外观切换

沿用 §2.6 的结论（winit 设了显式 appearance 之后不再发 `ThemeChanged`）：

| `theme` 的写法 | 窗口 | 什么时候换主题 |
|---|---|---|
| 字符串（固定） | `set_theme(Some(theme.appearance()))`：红绿灯和原生控件跟主题走 | 只在配置重载时 |
| 表（跟随系统） | `set_theme(None)` | 收到 `WindowEvent::ThemeChanged`，按新的明暗选 `light` 或 `dark` 那一套 |

- **启动**：窗口先隐藏创建（现在就是这样），用 `window.theme()` 读系统当前的明暗，选好主题再交给渲染器，然后显示。这样第一帧就是对的颜色。实现是 `App::select_theme`，启动、重载、`ThemeChanged` 共用。
  - 【事实】macOS 上 `window.theme()` 总是返回 `Some`，和窗口是否显示无关：先读窗口自己的 `appearance`（`set_theme(None)` 之后为 nil），读不到就用 `NSApp.effectiveAppearance`，连这个方法都没有时是 `Light`（winit 0.30.13 `src/platform_impl/macos/window_delegate.rs` 的 `theme()`）。所以不需要"读不到时按深色处理"的分支。第一帧颜色对不对，仍由 §7 第 9 项第一条手动确认。
- **从固定改成跟随**（热重载时）：先 `set_theme(None)`，再用 `window.theme()` 读一次当前值（§2.6）。
- **切换时做的事**：窗口的 `set_theme` 在 `App::select_theme` 里按上表设好，其余集中在 `App::apply_theme`：
  1. `set_window_background`，用终端背景色（用户决定 7）；
  2. `renderer.set_theme(theme)`，作废 tab 栏和状态条的缓存；
  3. 对每个 pane 调 `Pane::set_palette`，后台 tab 也调。`Palette` 带 `appearance`，颜色和明暗在同一次调用里交给内核，内核不会看到换了一半的主题。内核在这一步清掉程序用 OSC 4/10/11/12 设过的颜色；开了 mode 2031 并且颜色或明暗变了，就排一条 997；之后 DSR 996 按新的明暗应答（theming §10.8，用户决定 9）。`set_palette` 放锁之后给 PTY 线程发 `PtyMsg::FlushReplies`：997 是在 app 线程上产生的应答，不发的话要等子进程下一次输出时才写出去；
  4. 重画。
- 新旧主题完全相同（`Theme: PartialEq`）时什么也不做，不推送 997。

### 8.5 标题栏和非活动窗口

- 标题栏区域就是 tab 栏，画 `chrome_background`（Rust 字段 `tab_bar_bg`）。窗口失焦（`WindowEvent::Focused(false)`）时改画 `chrome_background_inactive`（新字段 `chrome_inactive_bg`，缺省时由 chrome 和终端背景各混一半推导，并保证失焦时活动 tab 还认得出来，规则见 sotty-render.md 的推导表）。
- 实现：app 交给 `tabbar::build` 的颜色在失焦时把 `tab_bar_bg` 换成 `chrome_inactive_bg`（`chrome_colors`），`tabbar::build` 的签名不变。颜色本来就在 `TabBarKey` 里，焦点变了 key 跟着变，tab 栏就会重建。tab 的文字颜色不变，只换背景。【推断】原生标题栏失焦时文字也会变淡，先看效果再决定要不要跟。

### 8.6 [ui] token 和 UiColors 的对应

和 sotty-31 已对齐。Rust 字段名保留现有的，只新增两个：

| TOML `[ui]` | `UiColors` 字段 | 缺省时的推导 |
|---|---|---|
| `chrome_background` | `tab_bar_bg` | 深色主题：背景往前景方向混 4%；浅色主题：往黑色方向混 4% |
| `chrome_background_inactive` | **新增** `chrome_inactive_bg` | chrome 和终端背景各一半；和活动 tab 的对比度不到 1.1 时再拉开（sotty-render.md） |
| `tab_active_background` | `tab_active_bg` | chrome 往 text 方向混 8% |
| `tab_hover_background` | `tab_hover_bg` | chrome 往 text 方向混 6% |
| 不开放配置 | `close_hover_bg` | tab_active 往 text 方向混 10% |
| `text` | `text` | 前景色 |
| `text_dim` | `text_dim` | 前景和背景混 40% |
| `border` | `separator` | chrome 往 text 方向混 18% |
| `accent` | **新增** `accent` | palette[4] |
| `status_blocked` / `status_done` / `status_error` | 同名 | palette[3] / [4] / [1] |
| `overlay_background` / `overlay_border` / `overlay_text` | `overlay_bg` / `overlay_border` / `overlay_text` | chrome（alpha 240）/ border / text |

对比度兜底：text 对 chrome 和对 tab_active 都要 ≥ 4.5；text_dim、accent 和三个状态色对 chrome 要 ≥ 3。推导出来的颜色达不到时调亮度直到达标；用户明确写的颜色不动，只记一条问题。

### 8.7 可读性

- `[text] minimum_contrast`：默认 1.1（用户决定 6），只作用于命名色，不动真彩色（theming §10.3）。实现在 sotty-31，已接上（见上表）。
- `[text] bold_is_bright`：默认 false。【事实】在渲染端解析网格颜色时做（sotty-render main 908ba22），内核不管。app 只负责把值传过去，已接上。

### 8.8 自带主题

- 现在的名单（19 个）：Sotty Dark、Sotty Light，加上 Catppuccin Latte、Frappé、Macchiato、Mocha，Dracula，Everforest Dark、Light，Gruvbox Dark、Light，Kanagawa Wave，Nord，One Dark，Rosé Pine、Moon、Dawn，Solarized Dark、Light。
  - 和 theming §10.4 的名单不同（sotty-f1 2026-10-20 定）：不带 GitHub（Sotty Light 本来就是从 Primer 改的，再带一套重复，还有商标风险）；不带 Tokyo Night（Apache-2.0，按 AGENTS.md 上游的名字不能出现在产品里，而主题名会显示出来；用户可以等 `sotty import` 做好后从 Ghostty 导入）；Everforest 带了浅色和深色两套（上游默认的 medium 背景）；Kanagawa 只带默认的 Wave。
  - 主题名沿用上游项目自己的名字，属于描述性使用。不用上游的 logo，不写"官方"之类的字样。
- 来源（都核实过许可，都是 MIT，整棵树里都没有 NOTICE）：

  | 主题 | 仓库和提交 | 取值的文件 | 许可全文 |
  |---|---|---|---|
  | Catppuccin ×4 | catppuccin/ghostty b0b03cc | `themes/catppuccin-*.conf` | `LICENSE-catppuccin` |
  | Dracula | dracula/ghostty b0e6459 | `dracula` | `LICENSE-dracula` |
  | Everforest ×2 | sainnhe/everforest 85a86eb | `autoload/everforest.vim` 的调色板，`colors/everforest.vim` 的终端色映射 | `LICENSE-everforest` |
  | Gruvbox ×2 | gruvbox-community/gruvbox 180ad85 | `colors/gruvbox.vim` 的 `g:terminal_color_*` | `LICENSE-gruvbox` |
  | Kanagawa Wave | rebelot/kanagawa.nvim bb85e4b | `extras/ghostty/kanagawa-wave` | `LICENSE-kanagawa` |
  | Nord | nordtheme/alacritty 9949642 | `src/nord.yaml` | `LICENSE-nord` |
  | One Dark | joshdick/onedark.vim 47bec7a | `term/One Dark.Xresources`（atom/one-dark-syntax 只有语法配色，没有终端 16 色） | `LICENSE-one-dark` |
  | Rosé Pine ×3 | rose-pine/ghostty d8b4ec0 | `dist/rose-pine*` | `LICENSE-rose-pine` |
  | Solarized ×2 | altercation/solarized 62f656a | `xresources/solarized`（浅色按文件里注释掉的 Light 一段换 base 色） | `LICENSE-solarized` |

  - Gruvbox：原作者的仓库 morhetz/gruvbox 没有 LICENSE 文件，只在 README 里写了 "License: MIT/X11"；gruvbox-community 的 LICENSE.md 是社区维护者 2018 年加的，版权人写的是原作者。这一点写在主题文件头里。
  - Gruvbox 的选区背景取 `Visual` 的 bg3，是近似值：上游默认 `g:gruvbox_invert_selection` 开着，选区是反色显示的，bg3 只在关掉它时才是选区的颜色。Sotty 的选区是固定的背景色，没有反色这种画法。
- 一个主题一个文件，文件名就是规范化后的名字。文件头写上游仓库、提交、取值的文件和版权行，`Sotty:` 开头的行说明做了哪些转换。许可全文放在同目录的 `LICENSE-*`（一个上游一份），并在 `scripts/third-party-licenses.sh` 的 `vendored` 列表里登记，登记和加文件在同一个提交里。
- 只取终端颜色（前景、背景、光标、选区、16 色），`[ui]` 一律留空让它推导。上游没有给光标或选区颜色时不写，用推导值。
- 规范化时常见的带重音的拉丁字母换成不带的（`themes::normalize`），所以写 `"Rose Pine"` 或 `"catppuccin-frappe"` 也能找到。
- 生成方式：一次性脚本读下载下来的上游文件，转成 TOML，不进仓库。以后更新上游版本时，重新取值并改文件头里的提交号。
- Sotty Light 和 Sotty Dark 是现在 `Theme::light()` 和 `dark()` 的值，sotty-31 把它们改成 TOML 文件。

### 8.9 测试

| 测试 | 位置 | 内容 |
|---|---|---|
| 选主题 | sotty-app 单元测试（纯函数 `resolve_theme(spec, appearance, user_dir, builtins)`） | 名字规范化；用户目录优先；路径分隔符和相对路径被拒；找不到或 Err 时退回默认并报问题；表写法只写一边 |
| 外观切换的决策 | sotty-app 单元测试（纯函数） | 固定和跟随两种写法下，`ThemeChanged`、重载各自产生的动作（换不换主题、`set_theme` 传什么） |
| 997 送达 | sotty-app 测试，用 fake core 和 PTY 消息通道 | `apply_theme` 之后每个 pane 都收到一条 `FlushReplies`，后台 tab 也一样；主题没变时不发 |
| 自带主题 | sotty-render 单元测试 | 每个自带主题 `from_toml` 都是 Ok 且没有问题，推导出的 UI 色满足 §8.6 的对比度，名字规范化后不重名 |
| 许可登记 | 脚本检查 | `themes/` 下每个文件都在 `vendored` 列表里 |

手动验证：系统在浅色和深色之间切换时，红绿灯、tab 栏、终端一起变（§7 第 2 项）；窗口失焦时 tab 栏换成 inactive 颜色；固定主题时切系统外观，Sotty 不变。

## 9. 配置文件扩展和热重载

### 9.1 新增的键

键名用 TOML 分节加 snake_case（用户决定，theming §10.10）。§5 的"暂定"到此定稿。

| 键 | 类型和取值 | 默认 | 不合理时 |
|---|---|---|---|
| `theme` | 字符串（名字或绝对路径），或 `{ light, dark }` | `{ light = "Sotty Light", dark = "Sotty Dark" }` | 见 §8.2 |
| `[colors.terminal]`、`[colors.ui]` | 和主题文件相同 | 空 | 由 `ThemeOverrides::from_table` 逐项报问题 |
| `[text] minimum_contrast` | 浮点数，1–21 | 1.1 | 换成默认值 |
| `[text] bold_is_bright` | 布尔 | false | 换成默认值 |
| `[cursor] blink` | 布尔 | true | 换成默认值（重载时保留旧值） |
| `[cursor] style` | `"block"` / `"bar"` / `"underline"`；程序用 DECSCUSR 1–6 设过的优先，DECSCUSR 0、DECSTR、RIS 回到这个值（见下） | `"block"` | 换成默认值（重载时保留旧值） |
| `[selection] copy_on_select` | 布尔，松开鼠标时把选区复制进系统剪贴板（和 ⌘C 一样）；拖的途中不复制；拖到一半窗口失焦时手势结束（`focus_changed`），这次不复制，选区留在屏幕上 | false | 换成默认值 |
| `[keyboard] macos_text_editing` | 布尔，macOS 的 ⌘← ⌘→ ⌘⌫ ⌥← ⌥→ 发 ^A ^E ^U ESC-b ESC-f（§10.7）；false 时按键盘协议编码 | true | 换成默认值（重载时保留旧值） |
| `[window] tab_position` | `"top"` / `"left"` / `"right"` | `"top"` | 换成默认值 |
| `[window] sidebar_width` | 数字，160–400（pt） | 228 | 超出范围时夹到范围内，并报问题 |
| `[font] cell_height` | 浮点倍数，0.8–2.0，乘在字体的自然行高上 | 1.0 | 换成默认值 |
| `[font] thicken` | 布尔，笔画加粗（CoreText 的 font smoothing，同 Ghostty 的 `font-thicken`）；设置窗口里没有开关 | false | 换成默认值 |

- **光标形状谁说了算**（sotty-f6 2026-10-22 定，以后可以改）：程序发了 `\e[1 q` 或 `\e[2 q`（方块）以后，这个 pane 就以程序为准，`[cursor] style` 改了也不跟着变，直到程序发 `\e[0 q`、DECSTR 或 RIS。这和 xterm 一致：1 和 2 是程序明确要的方块，不当成复位。【事实】xterm-256color 的 terminfo 里 `Se=\E[2 q`，按 Se 复位光标的程序退出时会把 pane 留在"程序设过方块"的状态；本机没有 nvim、tmux，它们退出时发什么【待验证】。用户在 vimrc 或 zsh 里用 `\e[2 q` 恢复方块也会这样，建议改成 `\e[0 q`。用 Sotty 自己的 terminfo（Se 写成 `\E[0 q`）要解决 ssh 到远程时没有这份 terminfo 的问题，记进 backlog。
- `cell_height` 用倍数，和 WezTerm 的 `line_height` 一样。导入 Otty 的 `adjust-cell-height = "15%"` 时换成 1.15；Ghostty 的整数（px）写法没法无损换算，列进"未映射"。度量由 sotty-31 实现，单位已告知他。
- 字符串值都照 `MAX_NAME_CHARS` 限长（a63d413）。
- 玻璃侧栏 2026-10-25 删了：`[window] sidebar_glass` 按未知键处理（problems 里有一条 `unknown key`，config.rs 的 `the_removed_sidebar_glass_is_an_unknown_key` 钉着），设置窗口不另外提示。没有发布过，所以不迁移。
- **类型错误只影响所在的那一节**。现在 `RawConfig` 整体反序列化，任何一处类型错都会让整份配置回到默认值。键多了以后，`tab_position = 1` 这样的错就会把字体也重置掉。所以改成按节反序列化：哪一节类型错，就只有那一节用默认值，其他节照常生效，并报一条问题。这一处改动在 sotty-aa 的 `config.rs` 上，动手前先告诉他。
- `KNOWN` 要能表示顶层的单值键（`theme`）。`[colors]` 只检查到节这一层，下面的键由 `ThemeOverrides::from_table` 检查。

### 9.2 热重载

- **文件监视用 `notify` 8.2**，不在 sotty-platform 里自己封装 FSEvents：
  - 【事实】notify 8.2.0 的许可是 CC0-1.0，在 `deny.toml` 的白名单里。它在 macOS 上默认的后端依赖 fsevent-sys 4.1.0（MIT），notify-types 2.1.0（Cargo.lock 里的版本）是 MIT OR Apache-2.0。完整的依赖树在接入时用 `cargo deny check licenses` 查。
  - 理由：以后上 Windows、Linux 时，notify 已经有 ReadDirectoryChangesW 和 inotify 的后端，我们不用自己写三套 unsafe 代码。WezTerm 也用它（theming §8）。
  - **建 watcher 时主线程要等一下**（2026-10-24 查 Swift 测试里的 QoS 警告时发现）：
    - 【实测】Xcode 的 Thread Performance Checker 报 "Thread running at User-interactive quality-of-service class waiting on a lower QoS thread running at Default quality-of-service class"。回溯是 `Session::start` → `Session::watch_config` → `reload::watch` → notify 的 `FsEventWatcher::watch` → `run` → mpsc `recv`。测试输出里只有一行的 "[Internal] Thread running at User-interactive…" 是同一条；它落在哪个测试里，取决于 test host 启动 Runtime 时正在跑哪个测试，跟那个测试本身无关。
    - 【读源码】notify 8.2.0 的 `src/fsevent.rs`：每次 `watch` 都先停掉旧的 FSEvents 线程（join），再新起一个 "notify-rs fsevents loop" 线程（Default QoS），然后阻塞在 `rl_rx.recv()`，一直等到那个线程做完 `FSEventStreamScheduleWithRunLoop` 和 `FSEventStreamStart`。`reload::watch` 每个目录调一次 `watch`。
    - 【读源码】只在两处发生：启动时；重载以后，要盯的路径（`reload::Targets`）变了的时候。路径没变时 `watch_config` 直接返回。
    - 【实测】单独的小程序（notify =8.2.0，调用线程设成 user-interactive，盯 2 个目录，30 次）：一次建好 p50 0.38–0.40 ms，p90 0.4–0.5 ms，max 1.1 ms；第一次冷启动那一轮的 max 是 15 ms。是从终端启动的（QoS 被压到 31），当时负载约 7，**不代表 app 里的实际耗时**。
    - 【读源码】`FsEventWatcher` drop 时也会 `stop()`，同样 join 那个线程（`src/fsevent.rs` 的 `stop`、`impl Drop`）。所以换监视（旧的 watcher 被替换）和 Session 释放时，主线程也要等。
    - **改成在单独的线程上做**（sotty-d9，sotty-f6 2026-10-24 同意）：`reload::WatchThread` 起一条线程 `sotty-config-watch`，notify 的 watcher 只在它上面建、换、放。`Session::watch_config` 在主线程上只算要盯的路径、发一条消息，不等。线程那边路径没变就不重建；变了先建新的再放旧的，中间不漏事件，两个都开着时多报的一次由去抖合并。Session 释放时发送端随之 drop，线程放掉 watcher 后自己退出，主线程不 join。
    - 【实测】改前（main ba2f0204）和改后同一段临时测试（不提交），在 `cargo test` 的测试线程上量（debug 构建，从终端起，负载 25–30），每边 3 次、每次 30 轮，单位 ms，给的是 3 次的 p50 范围：第一次 `watch_config` 4.4–4.9 → 0.08；换主题文件后重新监视 8.8–9.1 → 0.11（改后剩下的是在主线程算路径和发消息）；释放 Session 0.25–0.33 → 0.025。改前的 max 分别到 17、99、12 ms。
    - 【限制】启动后到线程建好监视之前改的配置收不到事件（单独的小程序里一次建好 p50 约 0.4 ms，冷启动最多 15 ms）。以前读完配置到建好 watcher 之间本来也有这段空当，这次只是挪到了后台；漏了用菜单重载一次。
- **监视哪些路径**（都不递归）：
  - 配置文件所在的目录：编辑器保存时常是"写临时文件再改名"，只盯文件本身会丢事件；
  - `themes/` 目录；
  - `theme` 写成绝对路径时，那个文件所在的目录；
  - 上面的路径是符号链接时（dotfiles 常这样放），还要盯 `canonicalize` 之后真实所在的目录。【推断】FSEvents 按真实路径报事件，改 dotfiles 仓库里的文件时，`~/.config` 那边收不到。
  - 每次重载之后重新算一遍要盯的路径（主题可能换了）。比较新旧路径时，把实际存在的目录也算进去：启动时 `themes/` 还没建，之后才建的，路径一样但存在与否变了，要重新监视。建 `themes/` 目录这个事件本身也会触发重载，所以不用手动重载就能盯上。
- **去抖 100 ms，在主线程上做**：notify 的回调线程只过滤路径，然后 `proxy.send_event(UserEvent::ConfigChanged)`。app 收到后把 `reload_at` 设成"现在 + 100 ms"，后面再来的事件会把它往后推。到点后在 `about_to_wait` 里重载，用的是和 `agent_wake_at` 一样的 `WaitUntil` 机制，不另开定时线程，也不引入 debouncer crate。
- **重载的流程**：
  1. 调 `config::load`，再解析主题；
  2. 和旧的 `Config`、旧的 `Theme` 比较，只重建变了的部分：

  | 变了什么 | 做什么 |
  |---|---|
  | `font` 的 family、fallback | `renderer.set_font(FontConfig)`（已接上），成功后重建 `tab_ui`、`status_ui` 两个 UiList（按建的时候的字体度量排版，不重建的话下一帧还会按旧字体的尺寸画一次），用 `grid_size_for(chrome.grid)` 重算网格。失败时渲染器保持原样，报 "font: …; keeping the previous font"，并把配置里这两项改回渲染器在用的，下次重载会再试。新字体装不上时照启动时的规则报问题 |
  | `font.size` | 和 Cmd+=/- 一样走 `set_font_size`，每轮事件最多生效一次 |
  | `cell_height`、`thicken` | 和字体族一起走 `renderer.set_font`（只改这两项时也是），重算网格；换不上时改回渲染器在用的值 |
  | 主题（选择、覆盖项、主题文件的内容） | **每次重载都重新选**，和当前的 `Theme` 不同时调 `apply_theme`（§8.4），相同时什么也不做 |
  | `minimum_contrast`、`bold_is_bright` | `renderer.set_minimum_contrast`、`set_bold_is_bright`，重画一帧 |
  | `[cursor] blink`、`style` | `Changes::cursor` 为真（整个 `[cursor]` 节比较）。`blink`：`Blink::set_enabled`。`style`：对每个 tab 的每个 pane 调 `set_default_cursor_shape`，程序用 DECSCUSR 设过形状的由内核保留；新 pane 在内核建好、子进程起来之前就设（`Session::new_core`） |
  | `tab_position`、`sidebar_width` | `relayout` |
  | 都没变 | 什么也不做 |

  - 比较的是"主题解析的结果"而不是配置里的名字，这样只改了主题文件内容时也能生效。
- **字号和 Cmd+=/-/0 的关系**：Cmd+=/- 改的是运行时的字号，不写回配置文件。重载时，配置里的 `font.size` 没变就保留用户临时调过的字号；变了就以新配置为准。Reset Font Size（Cmd+0）回到配置里的值。按住 Cmd+= 自动重复时，命令只记下要的字号，每轮事件结束时（`about_to_wait`）才交给渲染器，所以一轮里的几次合成一次重建字体、reflow 和 SIGWINCH。
- **出错时**：
  - 重载时文件有语法错、或者读不出来：**整份保留旧配置**，不退回默认值（WezTerm、Alacritty 的做法，theming §8）。启动时没有旧配置，才用默认值。`config::reload` 返回 `Reloaded::{Loaded, Empty, Unusable}`；
  - 文件是 0 字节：当作不可用，保留旧配置。有些编辑器保存时先截断再写，重载正好读在中间就是空文件。自动重载时不提示，等写完的那个事件再读；手动重载时提示 "the file is empty"。真想回到默认值就删掉文件；
  - 单项有问题：照常应用其余部分，报问题。写了但不能用的项，启动时换成默认值，**重载时保留正在用的值**，问题的结尾分别是 "using the default" 和 "keeping the previous value"。没写的项一律用默认值，删掉一个键就是要默认值；
  - 提示的正文分两段：先是问题（整份没用上时后面跟一句 "Sotty kept the previous settings."），再是读进来了但还不能马上生效的项（比如 "apply after Sotty restarts"），两段之间空一行，结语不跟在后者后面；
  - 报问题沿用 sotty-aa 现有的窗口提示（`report_config_problems`）。问题列表和上次一样时不再提示，免得每保存一次就弹一次。比较的口径（`config::problem_keys`、`App::reported_problems`）：
    - 只比配置和主题的问题，并且去掉结尾"这一项怎么处理"的说明。同一个问题启动时以 "using the default" 结尾，重载时以 "keeping the previous value" 结尾，按整句比的话，启动后第一次保存会把它再弹一次（复查员用探针测试证实过）；
    - 字体缺失的问题不参与比较。它只在字体设置变了时才出现，出现了就提示；
    - 系统切换明暗时只换掉主题那部分问题（`theme_problems`、`reload::replace_theme_problems`），配置本身的问题保留，下次重载照样能对上。顶部的浮层和 "Open config file" 按钮（theming §10.1）以后再做。
- **菜单**：在应用菜单里加 "Reload Configuration"（⌘⇧,，和 Ghostty 一样）。【实测】（进程内合成 NSEvent）key equivalent 要写成 Shift 之后的字符 `<` 加 Cmd+Shift；写 `,` 加 Shift 匹配不上，和 Cmd+Shift+[ 要写 `{` 是同一回事。真实键盘上的表现放进手动验证。它是命令表的一条：`id = "reload_configuration"`，`When::Always`，自动重复时不执行。手动重载不等去抖，马上执行，并且问题列表和上次一样时也要提示一次，让用户知道重载已经做了。
- 只看关心的文件：目录里别的文件（Sotty 自己写的会话记录、编辑器的交换文件）变了不触发。【限制】启动时配置目录还不存在、之后才建的，盯不到，要用菜单重载一次或者重启。
- 配置文件里的所有项改了都马上生效，没有"重启后生效"或"not used yet"的提示了。
- 【待验证】Sotty 自己会不会触发重载：Sotty 从不写配置文件，只有 `sotty import --write` 会写，那时触发一次重载正好。

### 9.3 配置导入（`sotty import`）

定稿：sotty-f1 2026-10-20 批准，sotty-aa 审 CLI 分支。

**代码在哪里**
- 【事实】sotty-app 是二进制 crate，sotty-cli 不能依赖它；sotty-cli 为了 hook 的冷启动只带最少的依赖。所以转换逻辑放在单独的 lib crate `sotty-import`，只依赖 `toml` 和 `libc`，**不依赖 sotty-render**（否则 `sotty` 会带上 wgpu，用 `cargo tree -p sotty-cli` 确认）。
- sotty-cli 的 `main.rs` 只加一个 `import` 分支、一行 usage、一个依赖，参数解析和流程都在 `sotty_import::cli`。
- `themes::normalize`（主题名规范化）挪进 sotty-import，sotty-app 改用它。自带主题的名单在 sotty-import 里是常量，sotty-app 有测试断言它和 `sotty_render::theme::builtin_themes()` 一致；配置目录的取法同样有一致性测试。
- 转换是纯函数（输入文本，输出配置片段、主题文件和报告），读写文件在单独的模块。测试一律用自己编的 fixture 和临时目录，路径由参数注入，不读用户真实的 `~/.config/otty`，不写 `~/.config/sotty`，不依赖 `HOME`。

**子命令**
```
sotty import otty [PATH] [--write]
sotty import ghostty [PATH] [--write]
sotty import ghostty --themes [DIR] [--write]
sotty import itermcolors PATH [--write]
```
- 格式必须写明，不做探测：Otty 和 Ghostty 的主配置写法相同，看内容分不清；Otty 的主配置也叫 `config.toml`，看扩展名也分不清。
- 省略 PATH 时，Otty 读 `~/.config/otty/config.toml`（theming §9.4 观察到的位置；Otty 是否认 `XDG_CONFIG_HOME` 没查到，不猜）。PATH 是 `.ottytheme` 文件时只导入这一个主题。
- 省略 PATH 时，Ghostty 读它自己会读的默认文件（见下面"Ghostty 的映射"），一个都没有时退出码 1。PATH 是一个配置文件时只读它和它引用的文件。Ghostty 的主题文件没有扩展名，按内容认：只有颜色、而且 `background`、`foreground`、`palette` 都有的文件当主题，只导入成主题文件（2026-11-12：原来当配置读，颜色写进 `[colors.terminal]` 覆盖在原主题上，侧栏还是原主题的颜色，和终端对不上）。
- `--themes`：把 Ghostty 能用的全部主题（用户的 `themes/` 和 Ghostty.app 自带的，同名时用户的优先）各转成一个 Sotty 主题文件，不写配置，之后在设置里或 `theme = …` 里直接选；给了 DIR 时转 DIR 里的。主题有几百个，预览和写入只打印总数、改过名的和转不成的。
- 退出码：0 成功（有没导入的项也算成功）；1 读不到、解析失败或写文件失败；2 用法错误。

**Otty 的映射**
- 主配置不是合法的 TOML（同一个键写了两次），按行宽松解析，规则和 Ghostty 一样（theming §9.4 第 1、2 条），Otty 和 Ghostty 共用这个解析器。`.ottytheme` 是合法的 TOML，用 `toml` crate 解析。
- `theme`、`theme-dark`、`auto-theme-dark-mode`：auto 为 true 时写成 `theme = { light, dark }`，为 false 时写成 `theme = "…"`（只用 `theme`）。没写 auto 时同 false。【事实】Otty 1.5.4 自带的设置页（`Otty.app/Contents/Resources/settings-ui.html`）里，`auto-theme-dark-mode` 的默认值是 `false`，说明是 "Use `theme` for light and `theme-dark` for dark, switching automatically with the OS appearance."；`theme-dark` 的说明是 "Color theme used when `auto-theme-dark-mode` is enabled and the OS reports a dark appearance."。所以 auto 关着时 `theme-dark` 不起作用，报告里列为不导入。
- 主题名按这个顺序找：
  1. Otty 配置目录下 `themes/*.ottytheme` 里，`[meta] name` 或文件名对得上的（用户自己的主题优先）：转成 Sotty 主题文件。和 Sotty 自带主题重名时文件名加 `-otty`（比如 `catppuccin-mocha-otty.toml`），因为 `themes::find` 先找用户目录，原名会盖住自带主题；
  2. Sotty 有同名的自带主题：直接引用，报告里算"近似"（Otty 自带主题的颜色不一定和 Sotty 的一样）；
  3. 都没有：不导入。
- `.ottytheme` → Sotty 主题：`[meta] name`、`mode` → `[meta] name`、`appearance`；`[terminal]` 的颜色项照搬（键名换成 snake_case）。UI 只取这几项，其他（`[token]`、`[panel]`、`[window]`、radius、shadow、material、padding……）进报告：
  - `chrome_background`：`[tab-bar]`、`[titlebar]`、`[sidebar]` 的 background，按这个顺序取第一个能用的。半透明时叠在终端背景上算出不透明色（Sotty 的窗口不透明），算"近似"；
  - `tab_active_background`、`text`：`[tab.active]`（或 `[tab-bar.tab.active]`）的 background、foreground；没有 foreground 时用 `[titlebar]` 的；
  - `tab_hover_background`：`[tab.hover]`（或 `[tab-bar.tab.hover]`）的 background；
  - `text_dim`：`[tab]` 的 foreground；`border`：`[divider]` 的 color；
  - 颜色写法：`#rgb`、`#rrggbb`、`#rrggbbaa`、`rgb()`、`rgba()` 都认（`[ui]` 接受带 alpha 的颜色）；`none`、`transparent` 当作没写。
- `font-family`：第一个原样写进 `family`，包括带字重的全名，后面的进 `fallback`。【观察】本机配置写的是 `Maple Mono NF CN Medium`。【实测】CoreText 按这样的全名找到的就是那个字重，Bold 也一样（f4a23cee，记录在 sotty-render.md），所以不再拆字重。
- `font-size` → `[font] size`；`adjust-cell-height = "15%"` → `cell_height = 1.15`，px 写法和超出 0.8–2.0 的不导入。`font-thicken` → `thicken`（Ghostty 同样）。
- `foreground`、`background`、`cursor`、`cursor-text`、`selection-background`、`selection-foreground`、`palette-N` → `[colors.terminal]`（对浅色、深色主题都生效，报告里写明）。
- 其他键（`sidebar-width`：Otty 的侧栏是会话列表，和竖排 tab 的宽度不是一回事；`details-panel-width`、`open-with-app`、快捷键……）都不导入，列进报告。

**Ghostty 的映射**（sotty-f1 2026-10-20：只导入用户自己的配置和主题文件，Ghostty 自带的主题库不打包、不抄；两个默认路径都支持。2026-11-12 用户决定：自带主题库从用户本机装的 Ghostty.app 里读、转进用户自己的 `themes/`，Sotty 仍然不打包，见 theming §10.4）
- 【事实】读法照 Ghostty 源码（MIT，`experiments/.tools/ghostty`，2026-10-18 的 765ea37）的行为，只参照行为，没有拷贝代码：
  - 默认文件按这个顺序读，后读的覆盖先读的：`$XDG_CONFIG_HOME/ghostty/config`、`…/config.ghostty`，再是 `~/Library/Application Support/com.mitchellh.ghostty/` 下的 `config`、`config.ghostty`（`Config.zig` 的 `loadDefaultFiles`）。官网文档写的是 `config.ghostty` 在前，和源码相反，以源码为准。`XDG_CONFIG_HOME` 非空就用（`os/xdg.zig`，不要求是绝对路径），否则 `~/.config`；
  - `config-file`：默认文件全部读完以后才读引用的文件，按出现的顺序，嵌套的引用排在队尾（`loadRecursiveFiles`）。同一个路径只按 config-file 读一次，再遇到就跳过；默认文件不算在内，config-file 指回默认文件时会再读一遍。相对路径相对于写这一行的文件，取 realpath 后再比较，文件不存在时按字面处理 `.` 和 `..`；`~/` 展开成家目录、绝对路径原样用，这两种不取 realpath（`path.zig` 的 `expand`）。`?` 开头表示文件可以不存在，空值清空还没读的引用。导入最多读 32 个文件；
  - 主题：`theme = 名字` 或 `light:A,dark:B`（两个都要写）。名字先在 `$XDG_CONFIG_HOME/ghostty/themes/` 里找，再找资源目录的 `themes/`（`theme.zig`）；资源目录是 `GHOSTTY_RESOURCES_DIR`（在 Ghostty 里运行时有），否则 `/Applications` 或 `~/Applications` 下的 `Ghostty.app/Contents/Resources/ghostty`。也可以是绝对路径或 `~/` 开头；名字里有 `/` 而又不是绝对路径时 Ghostty 报错，这里也不导入。主题文件就是一份 Ghostty 配置，先生效，主配置再覆盖上去；
  - 颜色：`#rrggbb`、`rrggbb`、`#rgb`、`rgb`（`terminal/color.zig` 的 `RGB.parse`）。
- 主题按这个顺序找：
  1. 用户的主题文件，再是 Ghostty.app 自带的：转成 Sotty 主题文件，文件名就是主题名。和 Sotty 自带主题重名时加 `Ghostty`（比如 `nord-ghostty.toml`），理由和 Otty 一样。Ghostty 自带的同名主题也转（颜色照 Ghostty 显示的，用户要的是和 Ghostty 一样）；
  2. 没装 Ghostty 时，Sotty 有同名自带主题：直接引用，算"近似"（Ghostty 自带的同名主题颜色不一定一样）；
  3. 都没有：不导入。
- Ghostty 主题文件 → Sotty 主题：`background`、`foreground`、`palette = 0–15` 是必填项，缺了就转不成；`cursor-color`、`cursor-text`、`selection-background`、`selection-foreground` 照搬；16 号以后的调色板、颜色以外的键（字体之类）不导入，列进报告。Ghostty 主题不写明暗，按背景亮度猜，算"近似"。
- 主配置：
  - `font-family`（可重复，空值清空）：第一个 → `family`，其余 → `fallback`，和 Otty 一样原样写；
  - `font-size`、`adjust-cell-height`、`palette = N=颜色`、终端颜色：和 Otty 一样；
  - `minimum-contrast`（1–21）→ `[text] minimum_contrast`，算"近似"：Sotty 只调命名色，不动真彩色；
  - `bold-is-bright = true/false` 和 `bold-color = bright`（1.2 起的写法）→ `[text] bold_is_bright`；`bold-color` 是颜色时不导入；
  - `cursor-style-blink = true/false` → `[cursor] blink`；
  - `cursor-style` 的 `block`、`bar`、`underline` → `[cursor] style`；`block_hollow` 不导入（Sotty 没有空心光标）。取值以 Ghostty 1.3.1 的 man 页为准。【事实】同一页还写着：Ghostty 的 shell integration 在提示符处总是把光标设成 bar，不管 `cursor-style` 配的是什么（可以用 `shell-integration-features = no-cursor` 关掉）。所以 Ghostty 用户导入以后，提示符处的光标可能从竖线变成方块，这不是导入出了问题；
  - `copy-on-select` → `[selection] copy_on_select`：`clipboard`、`both` → true，`none`、`false`、`primary` → false；`true` 不导入。【事实】Ghostty 1.3.1（本机 Ghostty.app 的 man 页）的取值是 false/true/clipboard，原话："`true` will prefer to copy to the selection clipboard, otherwise it will copy to the system clipboard"，"`clipboard` will always copy text to the selection clipboard as well as the system clipboard"，"The default value is true on Linux and macOS"。dfccdb2d（2026-05-07）之后的 main（765ea37a 标 1.3.2-dev）改成 none/primary/clipboard/both，`true`、`false` 兼容成 clipboard、none，macOS 上 primary 不起作用、both 只写系统剪贴板。macOS 上的 selection clipboard 是一块私有的 pasteboard `com.mitchellh.ghostty.selection`，出处是 765ea37a 的 `NSPasteboard+Extension.swift:32`；本地没有 v1.3.1 的 tag，没核对 1.3.1 的源码。【推断】1.3.1 在 macOS 上也有 selection clipboard，所以 `true` 写的是那块私有 pasteboard，不写系统剪贴板，和新版的意思相反，不猜；其余取值在两个版本里对系统剪贴板的效果一致；
  - `cursor-color`、`cursor-text`、`selection-*` 写成 `cell-foreground`、`cell-background` 时不导入；X11 颜色名、`rgb:` 写法不导入（要带 X11 颜色表，需要时再说）；
  - 值为空表示 Ghostty 的默认值，不导入；其他键（`keybind`、`background-opacity`、`window-padding-*`、`font-style*`……）列进报告。
- stderr 先列出读了哪些文件（`Read ~/.config/ghostty/config`……），再是报告。

**`.itermcolors` 的映射**（sotty-f1 2026-10-20：引入 plist 之前先看依赖；色彩空间的转换矩阵写明出处，转不了的标 Approximate）
- **不用 plist crate，自己写最小的 XML plist 解析**（`sotty_import::plist`）。【实测】`cargo add plist`（1.10.2）以后 `cargo tree -p sotty-cli -e normal` 多出 12 个 crate：plist、quick-xml、time、time-core、deranged、powerfmt、num-conv、base64、indexmap、hashbrown、equivalent，以及 normal 依赖里的 serde。`.itermcolors` 只用到 dict、key、real、integer、string，自己写三百来行（不含测试），`sotty` 的冷启动和体积都不受影响。输入当不可信数据：
  - 不处理 DTD：`<!DOCTYPE>` 整个跳过，带内部子集的直接拒绝；
  - 只认 5 个预定义实体和数字字符引用，不做任何展开；
  - 嵌套最多 16 层，元素最多 2 万个，文件最大 1 MiB。
  - 二进制 plist（`bplist` 开头）不读，提示先用 `plutil -convert xml1` 转换。
- 只导入主题，不写配置；主题名取文件名。
- 键：`Background Color`、`Foreground Color`、`Ansi 0–15 Color` 必填；`Cursor Color`、`Cursor Text Color`、`Selection Color`、`Selected Text Color` → `cursor`、`cursor_text`、`selection_background`、`selection_foreground`。其他（`Bold Color`、`Link Color`、`Cursor Guide Color`、`Badge Color`、`Tab Color`……）合成一行列进报告。半透明的颜色去掉透明度，算"近似"。
- 【事实】GitHub 上的 `.itermcolors` 里，`Color Space` 的写法有 `sRGB`（约 1.2 万个文件）、`Calibrated`（约 2400 个）、`P3`（约 480 个），没有 `Device`；iTerm2 Python API 的文档也只列了 `sRGB` 和 `Calibrated`。
- 【实测】macOS 27.0.1 上 `NSColor(displayP3Red:…)`、`NSColor(calibratedRed:…)` 转 `.sRGB` 的结果：
  - P3 在 sRGB 范围内的颜色会换算，超出的按通道截断；
  - Calibrated 就是 Generic RGB，γ ≈ 1.8，和 sRGB 明显不同（0.5 灰 → 0.5723）。
  - Device 原样不变。
- 转换的做法：先解码成线性值（P3 用 sRGB 曲线，Generic RGB 用 γ = 1.80078125），乘矩阵，按通道截断，再编码成 sRGB。超出 sRGB 的颜色算"近似"。
  - 矩阵的出处：用 macOS 自带的 `/System/Library/ColorSync/Profiles/` 里 `Display P3.icc`、`Generic RGB Profile.icc`、`sRGB Profile.icc` 的 rXYZ、gXYZ、bXYZ 标签算出 `inv(sRGB) × 源`，γ 取 Generic RGB 的 `rTRC`。
  - 和 AppKit 的实测结果相差不到 2e-4，换成 8 位全部一致（单元测试 `conversions_match_appkit`）。P3 的矩阵和 iTerm2-Color-Schemes `tools/gen.py`（MIT，86a776d）里的相差不到 3e-4，那边的 Calibrated 不做换算。
- 没写 `Color Space`、或者写法不认识时，和 iTerm2 一样按 Calibrated（Generic RGB）读，再换算成 sRGB。
  - 【事实】iTerm2 读颜色字典时，`sRGB` 按 sRGB、`P3` 按 Display P3，其余（包括没写）一律用 `colorWithCalibratedRed:`；头文件里这个键的注释是 "Optional, defaults to calibrated"（iTerm2 master beb7cfb，`sources/Categories/NSDictionary+iTerm.m` 的 `colorValueForKey:`、`NSColor+iTerm.h`）。iTerm2 是 GPL，只读了代码弄清格式的语义（sotty-f1 同意），没有照着翻译。
  - iTerm2-Color-Schemes 的 `gen.py` 把没写的当 sRGB，和 iTerm2 的显示不一致。Sotty 跟 iTerm2：用户在 iTerm2 里看到的就是这个颜色。
  - 没写时报告里算"已映射"（"read as Calibrated like iTerm2"）；写法不认识时算"近似"，因为不知道写文件的程序本来想要什么。
  - 差别不小：0.8 灰按 sRGB 是 `#cccccc`，按 Calibrated 是 `#d6d6d6`。
- 【事实】iTerm2 "浅色、深色模式分开设置"的预设里，每个键有三份：不带后缀、`(Light)`、`(Dark)`（iTerm2-Color-Schemes 的 Heeler 就是这样，不带后缀的和 `(Dark)` 相同）。`(Light)`、`(Dark)` 两套不同时导入成两个主题 `<名字> Light`、`<名字> Dark`，提示 `theme = { light, dark }`；两套相同时只导入一个。
- 主题文件不写明暗，按背景亮度猜，算"近似"。和 Sotty 自带主题重名时加 ` iTerm2`。

**输出**
- 不加 `--write` 时**一个文件都不写**：stdout 打印生成的 `config.toml` 片段，stderr 打印报告和要写的主题文件清单。
- 加 `--write`：主题写进 `<配置目录>/themes/`；配置文件不存在时写 `config.toml`，存在时写 `config.imported.toml`，让用户自己合并（theming §9.5 第 1 条）。配置目录和 `config::default_path` 的取法一样。
- 报告分三栏：Mapped、Approximate、Not Imported，每个源键一行（主题里不导入的按节合成一行）。文案英文，大小写按 AGENTS.md。输入文件里的值打印前转义控制字符、截短。

**冲突：不覆盖任何已有文件，检查和写入之间不留空档**（复查意见）
- `config.imported.toml` 和主题文件用 `OpenOptions::create_new`（`O_CREAT | O_EXCL`）打开。返回 `AlreadyExists` 时，已有文件和这次生成的逐字节相同就直接引用它；不同就换名（`-2`、`-3`……，最多到 `-99`）再试。不先用 `exists()` 判断。
- 直接写 `config.toml`（文件不存在时）：先在同一目录写临时文件（`create_new`，写完 `F_BARRIERFSYNC`，fcntl 出错时退回 `sync_all`），再 `renamex_np(tmp, config, RENAME_EXCL)`，目标已存在时失败、不覆盖。【事实】`man 2 renamex_np`：`RENAME_EXCL` 要文件系统支持，不支持时返回错误，这时退回 `link(tmp, config)` 再删临时文件，`link` 在目标已存在时同样失败。这样热重载也不会读到写了一半的文件。
- 主题文件换了名字时，生成的配置按新名字引用，报告里写明。预览时按同样的规则只读地算出名字。
- 写到一半失败：已经写好的文件不删，报告列出哪些写成了、哪些失败了，退出码 1。

### 9.4 实现顺序

sotty-f1 定的顺序，命令表扩展插在 2 之前：

1. 命令表扩展：字号加减、`When` 和菜单项变灰、`dispatch`；
2. 配置键（§9.1）和热重载（§9.2）。"Reload Configuration" 这条命令跟热重载一起加，在那之前它没有可执行的内容；
3. 外观切换链路（§8.4、§8.5）。依赖 sotty-31 的 `from_toml`，以及内核 `set_palette` 带 appearance 的接口；
4. 自带主题（§8.8）；
5. `sotty import`（§9.3）。

## 10. 命令表（orchestrator 已审）

依据：用户已定"菜单栏、右键菜单、命令面板、快捷键共用一份命令表"（`sotty-core.md` 末尾）。本节只写设计，代码等 sotty-aa 那批合入 main、我 rebase 之后再动。现状以 sotty-aa 的 `13e4c74` 为准。

### 10.1 现状盘点

【事实】命令表在 `crates/sotty-app/src/commands.rs`：

- `Action` 枚举，加上静态表 `COMMANDS: &[Command]`。每条命令有稳定的 `id`（snake_case）、标题（title-style，见 AGENTS.md）、所在菜单 `MenuSlot`、`separator_before`、启用条件 `When`、是否跟着自动重复，以及 mac 和其他平台各一组快捷键。每组的第一个显示在菜单上，其余是别名。
- `lookup(platform, key, mods)` 要求修饰键完全相等才算命中（多按一个 Option 就不算，留给内核）。`menu_bar()` 从表生成 `MenuBarSpec`，`CommandId` 就是命令在表里的下标。
- 测试：快捷键查找、平台差异、没有两条命令共用一个快捷键、菜单 id 能映射回命令、自动重复规则、启用条件、分发规则、标题是 title-style。

| 命令 | macOS | 其他平台 | 菜单 | 自动重复 |
|---|---|---|---|---|
| Settings… | Cmd+, | 无 | 应用菜单 | 否 |
| Reload Configuration | Cmd+Shift+, | Ctrl+Shift+, | 应用菜单 | 否 |
| New Tab | Cmd+T | Ctrl+Shift+T | Shell | 否 |
| Close Tab | Cmd+W | Ctrl+Shift+W | Shell | 否 |
| Copy | Cmd+C | Ctrl+Shift+C | Edit | 否 |
| Paste | Cmd+V | Ctrl+Shift+V | Edit | 否 |
| Select All | Cmd+A | Ctrl+Shift+A | Edit | 否 |
| Clear to Start | Cmd+K | Ctrl+Shift+K | Edit（前面有分隔线） | 是（重复清屏结果不变；不重复的话 alt 屏上按住时重复的键到不了程序） |
| Scroll up / down one page | Shift+PageUp / PageDown | 同左 | View | 是 |
| Scroll to Top / bottom | Cmd+↑ / Cmd+↓ | 无 | View | 否 |
| Increase / decrease / reset font size | Cmd+= / Cmd+- / Cmd+0 | 无 | View | 加减是，重置否 |
| Enter Full Screen / Exit Full Screen | Ctrl+Cmd+F | 无 | View | 否 |
| Show previous / next tab | Cmd+Shift+[ / ]（`{` `}` 是别名） | Ctrl+Shift+Tab / Ctrl+Tab | Window | 是 |
| Select Tab 1–8、Select Last Tab | Cmd+1–8、Cmd+9 | Alt+1–8、Alt+9 | Window | 否 |
| Quit | Cmd+Q | 无 | 应用菜单（平台放） | 否 |

各条路径在哪里：

- **菜单栏**：`sotty-platform/src/macos/menu.rs`。
  - 应用菜单的 About、Services、Hide、Hide Others、Show All、Quit 由平台生成，Window 菜单的 Minimize、Zoom、Bring All to Front 由平台补上。
  - **只有带 Cmd 的快捷键会装成 key equivalent**。【事实】给 Shift+PageUp 装了 key equivalent 之后，不带 Shift 的 PageUp 也会被菜单吃掉（`tests/macos_menu.rs`）。【限制】这条测试的事件没带 Function 位，真实键盘的 PageUp 带；下一条说明带 Function 位时 AppKit 会比 Shift，所以真实 PageUp 还会不会被吃没验证。规则先不变。
  - **修饰键严格匹配**（sotty-99 报的：装了 ⌘⇧↩，按 ⌘↩ 也触发）。【实测】（进程内合成 NSEvent，2026-10-21）AppKit 匹配 key equivalent 时字符串要相等，Command、Option、Control 要相同，**Shift 不看**；事件带 Function 位时（方向键、PageUp）会比 Shift。字母和符号靠字符区分（⌘⇧T 的字符是 "T"），出问题的是 Return、空格这类键；而且排在前面的 ⌘⇧↩ 会抢在后面的 ⌘↩ 前面。另外小写 `d` 加 Shift 的项会被 ⌘D 触发，真实的 ⌘⇧D 反而匹配不上，所以 ⌘⇧D 的 key equivalent 要写大写 `D`。做法：主菜单是 `SottyMainMenu`（NSMenu 子类），`performKeyEquivalent:` 先把和事件只差 Shift 的项的 key equivalent 暂时清空，交给 super 匹配，再装回去。装回由 guard 的 Drop 做，super 里抛了 ObjC 异常也会装回（方法是 `extern "C-unwind"`）；因此菜单回调里不能同步开模态，否则模态期间这些项一直藏着。验证、闪烁、变灰的项吃掉按键这些照旧由 AppKit 做。【实测】（进程内，`tests/macos_menu.rs`）经 `NSApp sendEvent:` 派发的 ⌘↩ 也走到了 `SottyMainMenu`；回调抛异常后 key 照样装回；所有用例跑完，每一项的 key 和修饰键都和 spec 一致。Caps Lock 开着时，⌘D（不管事件字符是 "d" 还是 "D"）触发 ⌘d 的项，⌘⇧D 触发 "D" 加 Shift 的项。【待验证】真实键盘开着 Caps Lock 时事件的字符是哪一种，写进手动验证。appcore 的 `mac_shifted_letters_are_uppercase_with_shift` 检查 Mac 上带 Shift 的字母都写成大写并带 SHIFT 位。【实测】（debug，负载 5–8）没命中时每次 0.57–0.87 ms，要清空的和不用清空的差别在噪声以内；命中时每次约 57 ms，要清空的（⌘↩）和不用清空的（⌘T、⌘⇧↩）一样，【推断】是菜单栏标题的闪烁，和这个改动无关。不带 Cmd 的按键直接交给 super，不遍历菜单。
  - 启用状态由 target 的 `validateMenuItem:` 按 `When` 问 app；输入框正在编辑时，Cmd+C/V/X/A 交给输入框（§10.6）。
  - **Undo、Redo**（sotty-f6 2026-10-21 定，给就地改名用）：spec 里是 `MenuItemSpec::TextEdit`，不进命令表、不占 `CommandId`。正在编辑文字（按键所在窗口的 first responder 是 NSText）并且 undo manager 能撤销（重做）时可用，菜单项从输入框开始沿响应链发 `undo:`、`redo:`。【实测】直接发给输入框会抛 `-[NSTextView undo:]: unrecognized selector`，实现在响应链上面的窗口。没在编辑时变灰，并且 `SottyMainMenu` 匹配前把它们的 key equivalent 藏起来（和只差 Shift 的项同一套），⌘Z 不被菜单吃掉，落到终端。进程内测试：`tests/macos_inline_field.rs` 的 `undo_and_redo_through_the_menu`。
  - 菜单项点击后回调 `(CommandId, is_repeat)`，app 发 `UserEvent::Command`，经 `dispatch_menu` 进 `App::perform`。
- **键盘**：`app.rs` 的 `handle_key`，按 §10.3 的顺序走 `commands::dispatch`：命中且可用就执行，命中但不可用（或者是不该重复的自动重复）就吃掉，不命中再交给内核编码。子进程已退出时，按普通键会关掉这个 pane，是最后一个 pane 时连 tab 一起关（`closes_exited_pane`），这条不走命令表。
- **右键菜单**：`context_menu.rs`，见 §10.6。作用在被点的 tab 或链接上，所以不进命令表。
- **执行**：`App::perform(action)` 一个 match 处理全部命令，菜单和键盘两条路径都汇到这里。
- **Clear to Start**：`App::clear_to_start` 对活动 pane 调 `Pane::clear_to_start`，后者调 sotty-core 的 `clear_to_start`。
  - 返回 ClearedAtPrompt 时往 PTY 写一个 FF（0x0C），让 shell 重画提示符；Cleared 不写；不是 Ignored 就请求重画。
  - alt 屏上内核返回 Ignored。Ghostty 这时把按键交还给程序，**Sotty 在 macOS 上不交还**：Cmd 快捷键走菜单的 key equivalent，按键已经被菜单吃掉，不经过 `handle_key`，和 ⌘C、⌘V 一样不发给程序。所以 macOS 上 alt 屏按 ⌘K 什么也不做。
  - 其他平台的 Ctrl+Shift+K 走 `handle_key`，返回 Ignored 时按普通按键交给内核编码（`clear_consumes_key`）。
  - 从菜单点击触发、返回 Ignored 时，一律什么也不做。
- **还没有的**：命令面板、Find。

### 10.2 命令表的结构

在现有 `Command` 上扩展，不推倒重来。执行仍然集中在 `App::perform`，表里只放数据。

```rust
pub struct Command {
    pub action: Action,
    /// 稳定的字符串 id，给配置文件改快捷键、命令面板搜索和日志用。表里的下标会随增删变化，
    /// 不能给用户用。命名照现行规则写成 snake_case（如 "new_tab"、"select_tab_1"），
    /// 最终风格等调研的导入一节（§5 待定）。
    pub id: &'static str,
    pub title: &'static str,                 // 英文 title-style（见 AGENTS.md），不带感叹号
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
    HasTab,            // Close Tab
    MultipleTabs,      // 上一个 / 下一个 tab
    TabExists(usize),  // Select tab N
                       // Select Last Tab 用 HasTab：有 tab 就能选到最后一个
    HasLinkUnderPointer, // 右键菜单里的 Open Link / Copy Link
}

pub enum Place {
    MenuBar { menu: MenuSlot, separator_before: bool },
    TerminalContextMenu,   // 终端区右键
    TabContextMenu,        // tab 上右键
    Palette,               // 命令面板（还没做，先占位）
}
```

- **启用条件是纯函数** `when.holds(&CommandContext)`。`CommandContext` 是 app 每次状态变化时更新的一份小快照：有没有选区、tab 数量、活动 tab 序号、指针下有没有链接、是否在组字。菜单、命令面板、键盘三条路径都读这一份。
- **菜单项变灰**：sotty-platform 的 `SottyMenuTarget` 加上 `validateMenuItem:`，回调 app 给的 `Fn(CommandId) -> bool`，由 app 用上面那份快照回答。AppKit 在打开菜单和匹配 key equivalent 时都会调它。
- **随状态变的菜单标题**（sotty-f6 2026-10-21 定）：开关类的命令写出按下去会怎样，不写 "Toggle …"。`commands::menu_item_title(id, state)` 给出当前标题，`None` 就用表里的 `title`：侧栏是 "Hide Sidebar" / "Show Sidebar"（`CommandState::sidebar_shown`），全屏是 "Enter Full Screen" / "Exit Full Screen"（`CommandState::is_full_screen`，按前端推来的标题栏几何）。`validateMenuItem:` 问完启用状态顺便问标题，变了就 `setTitle:`，不重建菜单。这些标题和表里的 `title` 一样是 title-style，`titles_are_title_style` 一起检查。
- **右键菜单**：sotty-platform 新增 `popup_context_menu(ns_view, &[MenuItemSpec], at)`，复用 `MenuItemSpec` 和 `MenuTarget`，内容由 `places` 生成。Services 子菜单由系统补上（`ui-approaches.md` §3 第 2 点）。
- **命令面板**：只读这张表（标题、id、当前快捷键、`when`），第一版不做 UI。
- **哪些命令不进表**：
  - 退出后按任意键关 pane（最后一个 pane 时连 tab 一起关，`closes_exited_pane`），它是 pane 的状态，不是命令；
  - 鼠标操作，比如点 tab、拖窗口。
- 第一批要补进表的：字号加减（Cmd+=、Cmd+-、Cmd+0，需要 sotty-31 的 `set_font_size` 或同类接口）、Select All、全屏、Open config。其他项等功能本身做出来再加。
  - 已做：字号加减；全屏（View 菜单的 Enter/Exit Full Screen，⌃⌘F，走 winit 的 `set_fullscreen(Borderless)`，在 macOS 上就是 `toggleFullScreen:`）；Open config 做成应用菜单的 Settings…（⌘,）：用 `open -t` 在默认文本编辑器里打开配置文件，文件不存在时先用 `create_new` 写一份全部注释掉的模板（`config::template()`，由键表和 `Config::default()` 生成，测试保证两边对得上）。Select All 等 sotty-aa 的接口。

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
  - **以后**某条命令要"不可用时放给终端"（比如程序用 kitty 协议绑定了 Cmd+C）：这条命令不装 key equivalent，由 `handle_key` 在第 3 步判断。代价是菜单上看不到它的快捷键标注。到时候再决定要不要像 Ghostty 那样在 `SottyWinitView` 里加 `performKeyEquivalent:`。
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
| 右键菜单内容 | 单元测试 | 给定 `CommandContext`，生成的 `MenuItemSpec` 列表（有链接时多出 Open Link） |
| 变灰项吃掉按键 | `sotty-platform/tests/macos_menu.rs` 扩展（已有的进程内测试：合成 NSEvent 交给自己的 app，不碰系统事件、不开窗口） | 把 §10.3 的实测变成回归测试：validate 返回 NO 的 Cmd+C 项，`performKeyEquivalent` 返回 YES 并且不触发回调；validate 返回 YES 时触发。系统行为一旦变化，§10.3 的结论要重看 |
| 组字时的 Cmd 快捷键 | 手动验证（加到 §7） | 拼音组字时按 Cmd+T、Cmd+1、Cmd+V：命令执行，组字被丢掉，候选窗消失，没有字落进新 tab |

### 10.6 右键菜单（`context_menu.rs`）

菜单内容是用户定的，Rename 的规则由 sotty-f1 替用户定（用户可以推翻）。【事实】下面是现在的实现。

- **tab 菜单**：在 tab 或它的 × 上右键（或 Ctrl+点击）弹出，不切换到被点的 tab。
  - New Tab、Duplicate Tab：都在被点的 tab 右边开新 tab，工作目录从被点的 tab 取（不是活动 tab），规则见下面"新 tab 的目录"。【事实】两项现在做的事完全一样；以后 Duplicate 要不要多带点东西（比如自定义标题），待定；
  - Rename Tab：在 tab 标题上就地改名（见下面"就地改名"），预填现在显示的标题。不带省略号：省略号表示接下来会弹出窗口、让用户补充信息，就地编辑不弹任何东西，和 Finder 的 Rename 一样（sotty-f6 2026-10-22 定）。留空确认就恢复程序设的标题；起了名字以后，程序再用 OSC 0/2 改标题也不覆盖。原样确认程序设的标题不算起名字。双击 tab 也是重命名；
  - 分隔线；
  - Close Tab；
  - Close Other Tabs：只有一个 tab 时变灰；
  - Close Tabs to the Right（竖排时叫 Close Tabs Below）：右边（下面）没有 tab 时变灰。
  - 关闭类的操作碰到有任务在跑的 tab，合成一次确认（`closing::close_many_prompt`），不逐个问。
  - 分隔线，然后是挪 tab 栏的两项（见下面"tab 栏菜单"）。
- **tab 栏菜单**（2026-10-21，用户要的，方案 sotty-f6 定）：在 tab 栏的空白处（包括 +）右键或 Ctrl+点击，只有挪 tab 栏的两项。
  - 只列另外两个位置，平铺，不做子菜单、不打勾：在顶部时是 Move Tabs to the Left、Move Tabs to the Right；在左边时是 Move Tabs to the Top、Move Tabs to the Right；在右边时是 Move Tabs to the Top、Move Tabs to the Left。
  - 选了以后写进用户的配置文件（`tab_position.rs`），把 `[window] tab_position` 设成 `"top"`、`"left"` 或 `"right"`，然后马上重载，不等文件监视；新位置由重载用上，侧栏宽度照 `sidebar_width`。
  - 只改这一个键（sotty-import 的 `edit::merge`）：键已经有了就只换值，保留注释和行尾注释；模板里注释掉的 `# tab_position = …` 就填那一行，`# [window]` 一起解开；都没有就加进 `[window]`，没有这一节就新建。
  - 写用 `write::replace`（临时文件、barrier、rename）。配置文件是符号链接时写到它指向的真实文件，链接不动。配置文件不存在时先写出模板（`create_template`）再填。值已经是这个时不写。
  - 配置文件有语法错误时不写，照手动重载报一次配置的问题。
  - 从读文件到写之间用户在编辑器里存了文件（写之前再读一次，字节变了）：不写，弹 "Sotty couldn't move the tabs."，"config.toml changed while saving; try again."。【事实】这不是原子的，只是把空档缩到一次读文件那么短。别的写不了的情况弹同一个标题，说明是 sotty-import 给的那句话。
- **终端菜单**：在网格上右键（或 Ctrl+点击）。程序开着鼠标上报时右键交给程序，按住 Shift 才弹菜单（`mouse::context_click`）。
  - 指针下有链接时，最前面是 Open Link、Copy Link 和一条分隔线；
  - Copy（没有选区时变灰）、Paste、Select All；
  - 分隔线，Split Right、Split Down、Move Pane to New Tab（B1c，用户 2026-10-25 定）。右键按下时焦点先切到被点的 pane，这几项都作用在它上面（`menus::grid_menu_action`）。Split 两项不禁用，放不下时什么也不做，和快捷键一样。
  - 右键不进 `mouse::Pointer`，所以不清选区，Copy 能复制刚选的内容。
- **快捷键的显示**：和菜单栏做同一件事的项（New Tab、Copy、Paste、Select All）显示菜单栏的快捷键。Close Tab 不显示 ⌘W：它关的是被点的 tab，⌘W 关的是活动 tab。
- **和 run loop 的关系**：弹菜单会转一个嵌套的 run loop，所以 `sotty_platform::pop_up_menu` 把弹出推到这一轮事件处理之后（`performSelector:withObject:afterDelay:0`），菜单项选中时只发一个 `UserEvent::ContextCommand` 给自己，不在菜单回调里改状态，也不持有内核锁（§6 的规则）。弹菜单之前结束正在进行的鼠标手势（选区拖动、tab 拖动、按住 ×），因为菜单接管了鼠标，它们收不到松开。
- **就地改名**（sotty-f6 定，2026-10-21，替换原来的 Rename sheet）：
  - 做法：Session 发 `WindowEffect::BeginInlineEdit`（编号、标题的矩形、字号和粗细、预填文字），sotty-app 用 `sotty_platform::inline_text_field` 在 winit 的 view 上叠一个原生 NSTextField，输入法、选区、复制粘贴都是系统的。改名期间 tab 栏不画这个 tab 的标题（`TabBarModel::renaming`），其余照常画。
  - 结束和 Finder 一样：Return、Tab 提交，Esc 取消，点了别处（输入框失去焦点）提交。AppKit 不会结束编辑的情况由 Session 发 `EndInlineEdit { keep: true }` 提交：执行任何命令、在窗口里按下鼠标、窗口失焦、切 tab、标题的矩形变了（resize、侧栏、tab 增减）。tab 被关掉时发 `keep: false`，输入框移走、不回报。
  - 结果经主线程队列回来（`MainMsg::InlineEditEnded`），按编号认领；认领不到的（已经丢掉的那次）不算。正在改一个时开始另一个，先提交前一个；Session 用列表记，前一个的结果晚到也认得。
  - 标题只露出一部分（侧栏或横排滚走了一截）时，先把 tab 滚到完整露出来再开始，和切换 tab 时露出活动 tab 是同一个算法（`tabbar::reveal`，sotty-f6 2026-10-22 定）。侧栏收起、或者矮得放不下一行时不开始。侧栏还在滑（§4.3）、或者拖分隔条到了待收起时也不开始：tab 这时画在半路，输入框只能按最终的位置摆，下一帧又会因为标题挪了位置被提交（合并侧栏动画时发现，`renaming_waits_for_the_sidebar_to_stop_sliding`）。主菜单里没有 Rename Tab 命令，只有双击和右键菜单，这两处 tab 都至少露出一部分，所以不用"先展开侧栏"。
  - 【限制】右键改名一个只露出一部分的后台 tab 时要先滚动：输入框立刻出现在滚动后的位置，tab 栏要等下一帧才画成滚动后的样子，所以输入框可能比标题早一帧到位（ac9 复查时读代码推断，未实测）。要对齐得等新布局画完那一帧再发 `BeginInlineEdit`，那样就多一种"登记了还没发出去"的状态，提交、关 tab、GPU 丢失、窗口被遮挡几条路都要各自处理，否则记录挂着、标题一直不画。只差一帧，先不做。双击总在看得见的标题上，不经过这里。
  - sotty-app 开始新的输入框时，如果上一个还在（正常情况下 Session 先提交了，不会发生），丢掉它并给它的编号补发一次取消（`InlineEditEnded { text: None }`），免得 Session 一直等、那个 tab 的标题一直不画。
  - 别的平台还没有原生输入框：sotty-app 当场回报取消。
- **输入框里的编辑快捷键**：菜单栏的 Copy、Paste、Select All 发的是 Sotty 自己的命令（作用在终端上），AppKit 又是先拿菜单匹配快捷键。所以输入框正在编辑时（key 窗口的 first responder 是 NSText），菜单项上的 ⌘C/⌘V/⌘X/⌘A 改发标准的 `copy:`、`paste:`、`cut:`、`selectAll:` 给输入框，并且这时总是可用（`sotty-platform` 的 `menu.rs`）。Command 加方向键（可以带 Shift）是输入框自己的移动和选中（⌘↑ 移到开头），这时 `SottyMainMenu` 匹配前把菜单里这样的项（Scroll to Top、Scroll to Bottom）藏起来，按键落到输入框（`text_navigation_key`，ac9 复查时提出）。带 Option、Control 的方向键和 ⌃Tab 输入框不用，照常执行命令，改名先提交。进程内测试：`tests/macos_inline_field.rs` 的 `command_arrows_stay_in_the_field`。【推断】不这样做的话，改名时按 ⌘V 会把剪贴板粘进终端；还没手动验证过（§7 第 19 项）。Edit 菜单开头的 Undo、Redo 见 §10.1。
- **被点的对象**：弹菜单时记下被点的 tab（终端菜单还记下链接）。菜单项发回来时，那个 tab 已经关掉（比如程序在菜单开着时退出）就什么也不做。
- **新 tab 的目录**（sotty-f1 定，sotty-aa 实现，`app.rs` 的 `place_new_tab`、`tab_menu_action`、`new_tab_cwd`）：来源 tab 是 tab 右键菜单里被点的那个，⌘T 是活动 tab；目录依次取来源 tab 用 OSC 7 报告的目录、它的 shell 进程此刻的 cwd（`proc_pidinfo`）、主目录，取第一个还存在的；第一个 tab 用主目录。【事实】macOS 自带的 zsh 只在 `TERM_PROGRAM=Apple_Terminal` 时发 OSC 7（`/etc/zshrc` 按 `/etc/zshrc_$TERM_PROGRAM` 加载），所以在有 shell integration 之前，大多靠第二级。
- 【待验证】别的平台还没有右键菜单：`pop_up_context_menu` 返回 false，按下照常处理。

### 10.7 macOS 的文字编辑键（2026-10-25）

用户报的问题：在 zsh 里按 ⌘← ⌘→ ⌥← ⌥→，命令行里出现 ";9D" ";3D"。【事实】sotty-vt 按 xterm 编码，⌘← 是 `CSI 1;9D`（Super 当 Meta），⌥← 是 `CSI 1;3D`，zsh 默认不认。Sotty 以前就没有这组映射，不是最近改出来的。

- 命令表里加 5 条，都不进菜单，只在 macOS 上绑，按住时重复：

  | id | 键 | 发的字节 |
  |---|---|---|
  | `move_to_line_start` | ⌘← | `\x01`（^A） |
  | `move_to_line_end` | ⌘→ | `\x05`（^E） |
  | `delete_to_line_start` | ⌘⌫ | `\x15`（^U） |
  | `move_word_backward` | ⌥← | `ESC b` |
  | `move_word_forward` | ⌥→ | `ESC f` |

  键和字节取自 Ghostty 765ea37a `src/config/Config.zig` 的 macOS 默认绑定（"natural text editing"）。动作是 `Action::TextEdit(TextEdit)`，字节固定，用户不能自定义。
- 不经过内核的键盘编码，直接写进 PTY。所以程序开着 kitty 键盘协议时也发这些，和 Ghostty 一样。
- 只绑单个修饰键。⌘⌥←（Select Pane on the Left）、⌘⌃←（挪分隔线）不受影响。⇧⌘←、⌥⌫ 这些没绑的照旧交给内核编码。
- `[keyboard] macos_text_editing = false` 整组关掉。关掉以后这 5 个键不算快捷键，按 xterm 编码，开着 kitty 协议时按协议编码。通用的改键（§10.4）以后单独做。
- 输入法在组字时，按下不交给 Session（sotty-ffi 的 `keys::reaches_session`），这些键留给输入法，不发字节。
  - 例外：输入法用这个键先提交了预编辑（韩文输入法按方向键就是这样），Swift 的 `replaysAfterCommit`（TextInput.swift）会把 →、↑、↓ 和带修饰键的 ← 重放一次。重放时已经不在组字，所以组字中按 ⌥← ⌥→ ⌘← ⌘→ 是先提交、再发 ESC b、ESC f、^A、^E。这样合理，不改（2026-10-26 sotty-10 定）。⌘⌫ 不在重放的范围里，提交以后不发 ^U。
- 子进程已经退出的 pane 不发，也不关 pane，和别的带修饰键的按键一样。
- 【事实】Swift 的 `doCommand(by:)` 是空的，`interpretKeyEvents` 不会截走 ⌘⌫（`deleteToBeginningOfLine:`）这类键，它们照常交给 `sotty_window_key`。这 5 个键都没有菜单项，菜单不会先拿走。
- 已知行为，和 Ghostty 一样：
  - vim、tmux 这类全屏程序里也发这些字节。⌘← 在 vim 的普通模式里是 ^A，会把光标处的数字加一；tmux 的前缀设成 ^A 时，⌘← 会触发前缀。
  - ⌘⌫ 发的 ^U 在 zsh 里删整行（emacs 键位的 `kill-whole-line`），在 bash 里只删光标左边（`unix-line-discard`）。【事实】本机 zsh 5.9 的 `bindkey "^U"`、bash 3.2.57 的 `bind -p` 是这样。
  - 想要原来的编码，就把开关关掉。
- 测试：
  - `commands` 的 `text_editing_keys_on_mac`、`text_editing_keys_can_be_turned_off`；
  - Session 的 `text_editing_keys_type_shell_bytes`、`command_option_left_still_selects_the_left_pane`、`text_editing_keys_do_nothing_in_an_exited_pane`；
  - 真内核的 `text_editing_keys_skip_the_kitty_protocol`：程序开着 kitty 协议，在 raw 模式下记下收到的字节；
  - sotty-ffi 的 `text_editing_keys_reach_their_commands`（keyCode 查得到命令）、`keys_while_composing_stay_with_the_input_method`。
- 手动验证，要在真窗口里做：
  1. 在 zsh 里输入 `echo hello world`，不按回车：
     - ⌘← 光标到行首，⌘→ 到行尾；
     - ⌥← ⌥→ 按词移动；
     - ⌘⌫ 删掉光标前面的整段；
     - 命令行里不出现 ";9D" 这类字。
  2. 运行 `vim -u NONE -N`，进插入模式输入几个词：
     - ⌥← ⌥→ 移动、⌘← ⌘→ 不插入乱字符。【推断】vim 插入模式把 ^A 当"插入上次输入的文字"、^E 当"插入下一行同列的字符"、^U 删掉本行已输入的部分、ESC b 是退出插入再往回跳一个词，这些是 vim 自己的行为，和 Ghostty 一致；
     - 只确认不出现 ";9D" 之类的字，结果记下来交给 orchestrator。
  3. 用拼音输入法打字，候选窗开着时按 ⌥←：候选窗照常处理，命令行里不多出字符。
  4. 分屏后按 ⌘⌥←：焦点切到左边的 pane，命令行里不多出字符。
  5. 在 zsh 和 bash 里各输入 `echo hello world`，把光标挪到 `hello` 和 `world` 之间，按一次 ⌘⌫：zsh 删掉整行，bash 只删光标左边、留下 ` world`。
  6. 关掉开关，用临时配置，不动自己的配置：先退出 Sotty，再运行 `d=$(mktemp -d); mkdir -p $d/sotty; printf '[keyboard]\nmacos_text_editing = false\n' > $d/sotty/config.toml; XDG_CONFIG_HOME=$d target/xcode/Debug/Sotty.app/Contents/MacOS/Sotty`。在里面的 zsh 按 ⌘←：又出现 ";9D"，说明开关生效。

## 11. 打包（`scripts/package-macos.sh`）

`scripts/package-macos.sh [输出目录]` 生成 `target/release/bundle/Sotty.app`。只打本机架构，只做 ad-hoc 签名，不公证。

- 内容：
  - `Contents/MacOS/Sotty`（`CFBundleExecutable`）和 `Contents/MacOS/sotty-cli`，打包时从 cargo 的 `sotty-app`、`sotty` 改名，cargo 的 bin 名不动。命名用 Otty 的 `-cli` 做法（用户选的）。v1 不做 hook 安装器，也不做 "Install command line tool"（往 `/usr/local/bin` 放链接）：app 启动时建 `$TMPDIR/sotty-<pid>/bin/sotty` 指向 `sotty-cli`，把目录放进 pane 的 `SOTTY_BIN_DIR`，退出时删掉（sotty-aa）；zsh 集成在第一个提示符时把它加到 PATH 最前面（shell-integration.md §4）。`Sotty` 和 `sotty-cli` 在大小写不敏感的文件系统上也不撞；
  - `Contents/Info.plist`：脚本里生成，版本号取 sotty-app 的 Cargo 版本，`plutil -lint` 检查；
  - `Contents/Resources/Sotty.icns`：浅色连续圆角方块上一个深色圆，圆里一个白色的 `>_`（2026-11-12 用户选定，替换原来的像素 K）。打包时直接拷 `assets/icon/Sotty.icns`。`assets/icon/` 里提交了各尺寸的 PNG 和 icns，由 `cargo run -p sotty-render --example make_icon -- assets/icon` 生成（tiny-skia 每个尺寸单独画，icns 用 `iconutil` 合成），改了它要重新生成并一起提交；
  - `Contents/Resources/THIRD_PARTY_LICENSES.html`：`scripts/third-party-licenses.sh` 生成，包括 cargo-about 收集的依赖和登记过的 vendor、移植代码。
- 符号表：
  - 打包时先用 `dsymutil` 给 `Sotty` 和 `sotty-cli` 各生成一个 dSYM，再 `strip` 掉两个可执行文件的符号表，然后才签名（strip 会让链接器的签名失效）。dSYM 放在输出目录里 Sotty.app 的旁边（`Sotty.dSYM`、`sotty-cli.dSYM`），不进 .app。每次打包都换成新的，和这次的 Sotty.app 配套。
  - release 没开调试信息（`[profile.release]` 没设 `debug`），所以 dSYM 里只有符号表：能还原函数名，没有文件名和行号。`dsymutil` 会警告 "no debug symbols in executable"，这是预期的，脚本只在它失败时打印输出。
  - 崩溃时还原函数名：
    1. 先确认 dSYM 和崩溃的是同一次构建：`dwarfdump --uuid Sotty.dSYM` 的 UUID 要和崩溃报告（`~/Library/Logs/DiagnosticReports/Sotty-*.ips`）里 `usedImages` 中 Sotty 那一项的 `uuid` 相同。不同就还原不了。【实测】同一个提交连打两次包，Sotty 的 UUID 不同（脚本每次都让两个 crate 重新链接），重新打包也拿不回旧的 dSYM。所以发给别人的每一版，都要把它的 dSYM 一起留下来。
    2. 报告里的每一帧给的是 `imageIndex`（指向 `usedImages` 里的哪一项）和 `imageOffset`（十进制，相对这个映像开头的偏移）。挑出属于 Sotty 的帧，把偏移加上 `0x100000000`（arm64 可执行文件 `__TEXT` 的默认起点）换成十六进制，再跑 `atos -o Sotty.dSYM/Contents/Resources/DWARF/Sotty -arch arm64 -l 0x100000000 <地址…>`。【实测】`-l` 只认十六进制，传十进制的 `base` 时原样返回地址，不报错。sotty-cli 同理，用 `sotty-cli.dSYM`。
    3. 还原出来的是 Rust 的 v0 改编名（`_RINv…`）。能看出 crate、模块和函数名，比如 `…8sotty_app3appNtB2H_3App13open_settings…`；要完整还原可以用 `rustfilt`。【待验证】本机没装 rustfilt，没试过。
  - 【推断】剥过之后，进程自己打的 panic backtrace（`RUST_BACKTRACE`）里没有函数名，要按上面的步骤用 dSYM 还原。
  - 【实测】打包（174859de 之上，arm64，macOS 27）：
    - `Sotty` 从 10,054,976 字节降到 8,063,216 字节（少 1,991,760，约 20%）；`sotty-cli` 从 1,053,008 降到 861,088；
    - 整个 Sotty.app（`du -k`）从 11,232 KB 降到 9,164 KB；dSYM 分别是 2,512 KB 和 268 KB；
    - 剥过的 `Sotty` 用 `nm` 看只剩 758 个外部符号，dSYM 里有 17,437 个；dSYM 和可执行文件的 UUID 相同；
    - `codesign --verify --strict` 通过；`minos` 仍是 14.0；剥过的 `sotty-cli --help` 照常运行；`atos` 能用 dSYM 还原出函数名；
    - 再打一次包，旧的 dSYM 被换成新的，和新的 Sotty UUID 相同，输出目录里没有留下别的东西。
  - 【待验证】剥过的 Sotty.app 启动、开 tab、开设置窗口：要弹窗口，留给手动验证（§7 第 18 条）。【限制】本机的 `atos` 对剥过、旁边没有 dSYM 的二进制也还原出了函数名，即使先把 dSYM 挪走、改到别的目录也一样。【推断】CoreSymbolication 按 UUID 缓存了之前读过的符号，所以这个现象不能说明二进制里还剩符号，以 `nm` 为准。
- 源码路径：
  - 依赖 panic 时报的位置是源码的绝对路径，会编进二进制，strip 去不掉。【实测】remap 之前 strip 过的 `Sotty` 里，`strings -a` 能找到约 433 行 `$HOME/.cargo/registry/src/rsproxy.cn-…/<crate>/…`（naga 55、wgpu-core 44、regex-automata 39、winit 33……），带着用户名和用的镜像；`sotty-cli` 里 18 行。另外 1 行是 shell_integration 里 `env!("CARGO_MANIFEST_DIR")` 的字面量，是工作区的绝对路径。`/rustc/<哈希>/library/…` 是标准库自带的，已经被 rustc 重写过，不含本机信息。工作区自己的 crate 本来就是相对路径（`crates/…`）。
  - 脚本用 `--remap-path-prefix` 改写，参数经 `CARGO_ENCODED_RUSTFLAGS` 传。几条规则都匹配时 rustc 用最后一条（【实测】），所以按从宽到窄排：
    1. 工作区根目录换成空（变成相对路径）。放在最前面，CARGO_HOME 在工作区里、或者工作区就是 `$HOME` 时，后面更具体的规则照样生效；
    2. `$CARGO_HOME/registry/src/` 换成 `/cargo/registry/src/`，兜底用：全新安装或换了镜像以后，第一次打包时索引目录还没建出来，没有这条的话依赖路径不会改写，strings 检查会失败。兜底的结果里留着 `<镜像>-<哈希>` 这一段，下次打包时换成 `index`（rustflags 变了，依赖会再全部重编一次）；
    3. `$CARGO_HOME/registry/src/` 下每个已有的索引目录换成 `/cargo/registry/src/index/`；
    4. `$CARGO_HOME/git/checkouts/` 换成 `/cargo/git/checkouts/`。
    - CARGO_HOME 是相对路径时，脚本 cd 到仓库根目录以后按根目录转成绝对路径，和 cargo 的算法一致。
  - 【实测】cargo 1.98.1 上 `[profile.release] trim-paths` 还要 nightly 的 feature，不能用。
  - `CARGO_ENCODED_RUSTFLAGS` 会盖掉 `RUSTFLAGS`、`CARGO_BUILD_RUSTFLAGS`、`CARGO_TARGET_<triple>_RUSTFLAGS` 和 config 里的 `rustflags`，所以这些设了任何一个，脚本就列出来并退出（退出码 2），不悄悄丢掉。【事实】现在仓库和本机的 cargo 配置都没设 rustflags。
  - 【实测】remap 只改源码路径（panic 位置），改不了 `env!` 这类字面量。所以 strip 之后用 `strings -a` 扫两个可执行文件，有 `$HOME`、工作区或 CARGO_HOME 的绝对路径就打包失败（CARGO_HOME 不一定在 `$HOME` 下）。放行一处：`<工作区>/crates/sotty-appcore`，就是 shell_integration 的那个字面量；后面接着的字符一直到下一个 `/` 之前都是名字里能有的字符（字母、数字、`_`、`.`、`-`）时不放行，所以 `crates/sotty-appcore/src/…`、`sotty-appcore-extra/…`、`sotty-appcore.bak/…` 照样算。第 1 阶段把那条回退改成只在 debug 构建里编译以后，删掉这条放行。
  - 代价：
    - 【推断】rustflags 和平常的 release 构建不同，打包后再跑不带这些参数的 `cargo build --release`（或者反过来），依赖要全部重编一次。release 构建平常基本只有打包在用。
    - 【推断】dSYM 里依赖的源码路径也变成 `/cargo/registry/src/index/…`，以后开了调试信息、用 lldb 单步进依赖时找不到源码，要用 `settings set target.source-map` 映射回去。用 dSYM 还原函数名不受影响。
- 签名：
  - 【实测】链接器只给可执行文件签了 ad-hoc 名，不包括 Info.plist 和资源，`codesign -v Sotty.app` 报 "code has no resources but signature indicates they must be present"，标识是每次构建都变的 `sotty_app-<hash>`；
  - 所以脚本最后用 `codesign --sign -` 重签整个包，标识变成 bundle id，`codesign --verify --strict` 通过。不用证书，不是 Developer ID 签名。
- `CFBundleIdentifier` 是 `com.hjdmlabs.sotty`。最低支持 macOS 14.0（用户定的）：脚本编译时设 `MACOSX_DEPLOYMENT_TARGET=14.0`，Info.plist 的 `LSMinimumSystemVersion` 用同一个值。日常构建不设，用 rustc 的默认值。【实测】cargo 不把这个环境变量算进是否重编的判断，所以脚本先 `cargo clean --release -p sotty-app -p sotty-cli`，让这两个 crate 重新链接（依赖不重编，约 14 秒），`vtool -show-build` 看两个二进制都是 `minos 14.0`。【限制】只在 macOS 27 上实测过，14 到 26 没有跑过。
- 换包：在 `mktemp -d` 建的临时目录里组装、签名、校验，全部通过后用 `ditto` 拷到输出目录里的 `.Sotty.app.XXXXXX`，再校验一次，删掉旧的 Sotty.app 后改名。中途失败时旧包还在；正常失败或 Ctrl-C 时 trap 会删掉临时目录。【实测】这个临时目录在用户的临时目录 `/var/folders/…/T` 下，本机（macOS 27）的 `mktemp -d` 不看 TMPDIR，加 `-t` 也一样，和 man page 说的不一致；只有 `-p` 生效。【限制】SIGKILL 时 trap 不运行：组装到一半的包留在那个临时目录里（【推断】系统会定期清理 /var/folders 下的旧文件，没核实周期）；只有恰好在最后拷贝的几秒内被杀，输出目录里才会留下 `.Sotty.app.XXXXXX`，可以直接删掉。
- LANG：从 Finder 启动时没有 LANG，pane.rs 给子进程设 `en_US.UTF-8`（只要编码是 UTF-8，中文显示就没问题）。按系统语言拼 locale 的事 v1 不做（和 sotty-aa 对过）。
- 没做的：universal 二进制、Developer ID 签名和公证、dmg、Sparkle 之类的更新。

## 12. Known limitations

用户用得到、但 v1 不修的限制，按功能分。细节和原因在各自的设计文档里，这里只写用户会看到什么。

### 12.1 zsh shell integration（`docs/design/shell-integration.md` §5、§9）

- **只支持 zsh**：bash、fish 没有集成。这时 tab 标题没有目录和命令行，⌘T 的目录用 shell 进程的 cwd（物理路径，比如 `/private/tmp` 而不是 `/tmp`），`sotty` 命令不在 PATH 里，要用 `$SOTTY_BIN_DIR/sotty`。`[shell] integration = false` 时也一样。
- **`exec zsh` 之后这个 tab 没有集成**：新的 zsh 读的是用户自己的配置，不会再发目录和提示符标记。在 tab 里再敲 `zsh`、`sudo -s`、tmux 里的 shell、ssh 到远端的 shell 也都没有集成。
  - 在嵌套 shell 里期间，外层 shell 认为命令还在跑：在提示符下按 ^L 不会把之前的输出推进 scrollback，按没有集成处理；
  - 如果用户的 `.zshrc` 重设了 PATH，这些 shell 里找不到 `sotty` 命令。
- **zkbd 的键盘定义找不到**：`/etc/zshrc` 在注入期间到 Sotty 的目录里找 zkbd 文件。用 zkbd 的用户可以关掉集成（`[shell] integration = false`）。
- **oh-my-zsh 或 `DISABLE_AUTO_TITLE=true`**：标题由 oh-my-zsh 或用户自己设，Sotty 不设；目录和提示符标记照常。
- **powerlevel10k**：Sotty 打开 p10k 自己的提示符标记（`docs/design/shell-integration.md` §5），有这几点限制：
  - 显式写了 `POWERLEVEL9K_TERM_SHELL_INTEGRATION=false` 也会被打开，和 p10k 在 kitty、Warp、VS Code 里一样。要关掉用 `[shell] integration = false`；
  - 开了 `setopt allexport` 时，打开 p10k 标记的开关（`__p9k_force_term_shell_integration`）会被导出（加 `+x` 也没用），tab 里嵌套的 zsh、tmux 里的 p10k 会继承它，也发标记；
  - 用户在 `.zshrc` 里自己设了这个开关，又 unset 了 `SOTTY_SHELL_INTEGRATION` 时，Sotty 会把用户设的值一起 unset 掉；
  - 依赖 p10k 的两个内部变量名（`__p9k_force_term_shell_integration`、`_POWERLEVEL9K_TERM_SHELL_INTEGRATION`，按 p10k d05a1b00 / 1.20.18）。p10k 改名以后，要么退回到只有第一个提示符有标记，要么 Sotty 和 p10k 两边都发。
- **用户的 `.zlogin` 往 `precmd_functions` 最前面插 hook**（比如把 direnv 的 hook 写在 `.zlogin` 里）：那个 hook 会把 Sotty 加的 PATH 还原掉，`sotty` 命令要用 `$SOTTY_BIN_DIR/sotty`。
- **Sotty 退出后**：还活着的 shell 里，`SOTTY_BIN_DIR`、`SOTTY_SOCKET` 指向的东西已经删了，`sotty` 命令失效。
- **用户的 `.zprofile` 里 `setopt NO_RCS`**：zsh 读完 `.zprofile` 就停，`$ZDOTDIR` 留在 Sotty 的目录（不导出，子进程拿不到），没有集成。
- **用户手动 `zsh -f`**：不读任何启动文件，当然也没有集成。
