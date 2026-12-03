# 右侧布局怎么避开红绿灯

2026-10-21，sotty-e2。对照的版本：main @fb4de727（左侧布局去掉标题条的改动在 8316b556，还没合）。只调研、列选项，不改代码。示意图见同目录的 `right-sidebar-titlebar.html`，用浏览器直接打开。

用户原话："在右边的时候感觉也不需要标题，但是你可以调研一下在右边的时候主内容区域怎么避免和关闭按钮冲突"。

**推荐**【推断】：选 A2。保留和标题栏一样高的一条，但不显示标题、不画分隔线，颜色和终端背景一样，看上去就是终端的上边距；它仍是拖动区，双击缩放窗口。和现在比，少的只是"标题"这件事，行数不变；和左侧比少 2 行左右。它不碰红绿灯，全屏、窗口很窄、第 4 阶段换成原生标题栏都不用特殊处理，macOS 上把侧栏放在右边的 app 也都是这么做的。想多要这 2 行的人，以后可以加一个"隐藏红绿灯"的配置（E），默认不开。

## 现状

- 【事实】右侧布局（`crates/sotty-appcore/src/chrome.rs` 的 `TabPlacement::Right`）：网格上方是标题条，宽 = 窗口宽 − 侧栏宽，高 = 标题栏高；标题条和侧栏头部都是拖动区。标题条和 tab 栏同色，显示当前 tab 的标题，文字让开红绿灯（`tabbar.rs`）。
- 【实测】macOS 27.0.1，只建窗口不上屏，量 1000×640 的窗口（`fullSizeContentView`、标题栏透明、不显示标题）：

  | 窗口样式 | 标题栏高 | 红绿灯（x 范围，顶边，大小） |
  |---|---|---|
  | 没有 toolbar（Sotty 现在的样式） | 32 | x 9–69，顶边 9，每个 14×14 |
  | toolbar，`unifiedCompact` | 40 | x 12–72，顶边 13 |
  | toolbar，`unified` | 52 | x 19–79，顶边 19 |

  单位是 pt。测量程序在 sotty-e2 的 scratchpad 里（`tl/m.swift`），没有进仓库。
- 【推断】按默认配置（Menlo 13pt，格子 8×15.5 pt）折算：32 pt 的标题条约等于 2 行；红绿灯连同右边 8 pt 的间距约占左上角 10 列 × 2 行。

## 选项

| | 用户看到什么 | 拖动区 | 全屏 | 和左侧比的行数 |
|---|---|---|---|---|
| A1 留空白条（tab 栏颜色） | 网格上方一条和侧栏同色的空条，左端是红绿灯，没有文字 | 整条 + 侧栏头部 | 和现在一样（系统滑出的标题栏盖在上面，§2.5 的逻辑不变） | −2 |
| **A2 留空白条（终端背景色）** | 红绿灯像浮在终端上面；那条看上去是终端的上边距，没有分隔线 | 同 A1 | 同 A1 | −2 |
| B 只在红绿灯那块让位 | 左上角约 10 列 × 2 行被红绿灯盖住，其他地方从顶边开始 | 只剩侧栏头部 | 全屏时红绿灯不在，可以不让 | 0 |
| C 红绿灯挪到侧栏头部 | 红绿灯在窗口右上角、侧栏顶上，网格从顶边开始 | 侧栏头部 | 系统的全屏标题栏里红绿灯仍在左边，进出全屏时位置会跳 | 0 |
| E 右侧布局时隐藏红绿灯 | 没有红绿灯，网格从顶边开始；关、缩小、缩放只能用快捷键和 Window 菜单 | 侧栏头部 | 和 C 一样不用让 | 0 |
| F 悬停才显示 | 平时同 E；鼠标移到左上角时红绿灯浮出来，盖住那 10 列 × 2 行 | 侧栏头部 | 同 E | 0 |

### A：留一条空白，不显示标题

- 改动最小：`tabbar.rs` 不再在标题条上画标题（A1），或者连底色也换成终端背景（A2）。`chrome.rs` 不用动，所以全屏、窗口很窄时侧栏先缩、最小尺寸这些逻辑都不受影响。
- A2 比 A1 更像"没有标题条"：终端背景一直铺到窗口顶边，只是最上面 32 pt 不放字。【事实】上方布局的 tab 栏也是标题栏高（`chrome.rs`：上方和右侧布局的网格都从标题栏高处开始），所以从上方切到右侧时行数不变；【推断】从左侧切过来少 2 行左右。
- 风险：A2 那一条和网格同色，用户可能以为能在那里选中文字。按下去是拖窗口，不会出错，只是"按了没反应"。【待验证】要用户实际用一下，看会不会别扭。

### B：只在红绿灯那块让位

- 网格是矩形：终端里的程序（shell、vim、tmux）都假设每一行一样宽，没法让前两行少几列。所以 B 只能做成"网格照样从顶边开始，红绿灯盖住左上角"。
- 代价：左上角 10 列 × 2 行看不见。`clear` 之后提示符正好在第 1 行第 1 列，vim 的第一行、tmux 的状态栏（放在顶部时）、`top` 的表头都会被盖住一截。这不是"冲突少一点"，而是把冲突换成了遮挡。
- 【推断】不推荐。

### C：用 standardWindowButton 把红绿灯挪到侧栏顶上

两种做法：

1. 挪系统的按钮：取 `standardWindowButton(.closeButton)` 等三个按钮，`setFrameOrigin` 改位置。【事实】Electron 的 `trafficLightPosition` 就是这么做的（只用于左上角附近微调）。【推断】AppKit 在窗口缩放、进出全屏、改标题栏样式时会重新排这几个按钮，要在这些时机反复改回来，容易闪。
2. 藏掉系统的按钮，用 `NSWindow.standardWindowButton(_:for:)` 另建三个，放进侧栏头部。【事实】Cocoa-dev 2010 年的讨论里说，这样建的按钮鼠标悬停时不会显示 ×、−、+，要在父视图里覆盖私有方法 `_mouseInGroup:` 才行；Electron 的 `customButtonsOnHover` 也用 `standardWindowButton:forStyleMask:` 自己建按钮。【待验证】绿色按钮悬停时弹出的窗口平铺菜单，自建的按钮还有没有。
- HIG：【事实】Apple HIG 的 Windows 一节说 "Avoid creating custom window UI … Avoid making custom window frames or controls, and don't try to replicate the system-provided appearance."。HIG 没有专门讲能不能把红绿灯挪到右边。
- 【事实】系统语言是从右到左（阿拉伯语、希伯来语）时，macOS 自己会把红绿灯放到窗口右上角（WWDC 2022 session 10107；Apple 开发者论坛 769174），所以"红绿灯在右上角"本身用户见过。但在从左到右的系统里，【推断】我们没找到哪个常见 app 这么做。
- 全屏：系统另建一个标题栏窗口，红绿灯在里面的左端（`titlebar_metrics` 的注释里写过），我们挪不了。进出全屏时红绿灯从右边跳到左边再跳回来。
- 【推断】不推荐：用私有方法、和系统行为对着干，每次 macOS 改标题栏都可能要跟着修（上面的表里，有没有 toolbar 红绿灯的位置就差了 10 pt）。

### D：其他 app 怎么做

| app | 右侧面板 | 主内容上方 | 来源 |
|---|---|---|---|
| Xcode | inspector 在右 | 整条 toolbar 横跨窗口，编辑区在 toolbar 下面 | 【推断】凭印象，待用户对照 |
| Finder | 预览面板在右 | 同上，toolbar 横跨窗口 | 【推断】凭印象，待用户对照 |
| Safari | 没有右侧边栏，侧边栏只在左边 | — | 【推断】凭印象 |
| Arc | 侧边栏只能在左边 | — | 【事实】Auslogics 2025 年的评测（说的是 Windows 版），macOS 版【待验证】 |
| VS Code | 次级侧栏总在主侧栏对面，可以在右 | 自绘的标题栏横跨窗口，红绿灯在左端 | 【事实】VS Code 文档 Custom Layout |
| Warp | 竖排 tab 面板在左边，没看到放右边的选项 | — | 【事实】Warp 文档 Vertical Tabs |
| Ghostty | 没有侧栏 | 有 `macos-window-buttons = hidden` 和 `macos-titlebar-style = hidden`，可以藏掉红绿灯或整条标题栏 | 【事实】Ghostty 配置文档 |

- 【推断】结论：侧栏能放右边的 app，主内容上方都留了一整条标题栏或 toolbar，红绿灯在左端，没有人让主内容顶到窗口顶边。只有终端（Ghostty）提供"把红绿灯藏起来"的选项，那是 E。
- 【事实】AppKit 的 `NSSplitViewItem(inspectorWithViewController:)` 是系统给右侧面板（inspector）的标准做法，有 `allowsFullHeightLayout`（全高侧栏），主内容那一栏照样在标题栏下面。

### E、F：藏起来

- E：`standardWindowButton(...).isHidden = true`。Ghostty 的 `macos-window-buttons = hidden` 就是这个效果。关窗口还有 Cmd+W、Cmd+M 和 Window 菜单。缺点是鼠标用户找不到关闭按钮，红绿灯是 macOS 最基本的控件。
- F：平时藏着，鼠标进左上角时显示。Electron 的 `customButtonsOnHover` 是这种。【推断】显示时照样盖住网格，而且要自己维护按钮（同 C 的第 2 种做法），不推荐。

## 第 4 阶段（Swift 原生标题栏）下怎么实现

| 选项 | 做法 |
|---|---|
| A1/A2 | 窗口保留 `fullSizeContentView`、`titlebarAppearsTransparent`、`titleVisibility = .hidden`，网格的顶边约束到 `contentLayoutGuide`（或用 `safeAreaInsets.top`），侧栏顶到窗口顶边。标题栏那条的拖动和双击交给系统，`titlebar_mouse_down` 那套可以删掉。也可以用 `NSSplitViewController`：网格一栏 + inspector 一栏（`allowsFullHeightLayout`），系统自己算标题栏让位。A1 和 A2 只差那条的底色。 |
| B | 没有原生支持，只能让网格铺满、红绿灯盖在上面。 |
| C | `NSTitlebarAccessoryViewController` 只能在标题栏左右两边加视图，不能挪红绿灯。只能用上面说的两种手工做法。 |
| E | 一行 `isHidden = true`；窗口样式不变。 |

- 【待验证】换成原生标题栏后，全屏时 `contentLayoutGuide` 的顶边会不会变成 0，网格会不会长高、发一次 SIGWINCH。现在的 Rust 实现在 `chrome.rs` 里处理了（`settled_input`），Swift 里要重新确认。

## 要用户定的

1. 选哪个：推荐 A2；其次 A1。B、C、F 不推荐。
2. E 要不要做成可选配置（默认关）。

## 决定

2026-10-21 用户选 A2（"按A2吧，没事"）。E 不做。

- 实现：`chrome.rs` 的布局不动，行数不变；`tabbar::build` 不再画那一条（没有标题、底色和分隔线），露出帧的清屏色，也就是终端的默认背景色。手动验证步骤见 `docs/design/sotty-shell.md` §7 第 6 项。

## 来源

- Apple HIG, Windows：https://developer.apple.com/design/human-interface-guidelines/windows
- Apple, NSSplitViewItem：https://developer.apple.com/documentation/appkit/nssplitviewitem
- WWDC 2022 session 10107（从右到左的界面）：https://developer.apple.com/videos/play/wwdc2022/10107/
- Apple 开发者论坛 769174（从右到左时按钮位置）：https://developer.apple.com/forums/thread/769174
- Cocoa-dev 2010-01，自定义位置的窗口按钮和 `_mouseInGroup:`：https://lists.apple.com/archives/Cocoa-dev/2010/Jan/msg01230.html
- Electron `customButtonsOnHover` 和 `trafficLightPosition` 的提交记录：https://ayakael.net/mirrors/electron/commit/e01b1831d96d5d68f54af879b00c617358df5372
- VS Code Custom Layout：https://code.visualstudio.com/docs/configure/custom-layout
- Warp Vertical Tabs：https://docs.warp.dev/terminal/windows/vertical-tabs
- Ghostty 配置参考：https://ghostty.org/docs/config/reference
- Arc 侧栏位置（Auslogics 评测）：https://www.auslogics.com/en/articles/is-it-time-to-switch-to-the-arc-browser-on-windows-lets-find-out/
