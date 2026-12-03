# Sotty 窗口外壳与 chrome 方案调研：原生 UI 还是自绘

> 查证日期：**2026-10-20**。资料来自仓库源码（浅克隆到 scratchpad，或使用本机 `experiments/.tools/ghostty`，版本 `765ea37`）、官方文档和博客、GitHub/GitLab issue。issue 后面的 r 表示 reaction 总数，c 表示评论数。
>
> 标注约定：
> - **【事实】**：已经在一手资料中查证。
> - **【推断】**：根据事实得出的判断，没有直接证据。
>
> 要回答的问题：窗口外壳和 chrome（tab、菜单栏、设置页、右键菜单、弹窗、通知）是**统一自绘**，还是**每个平台写原生 UI**。
>
> Sotty 的约束：Rust 实现，自研 wgpu 渲染，当前用 winit 0.30。先做 macOS，再做 Windows 和 Linux。要深度集成 Claude Code 和 Codex：tab 上显示 agent 状态，以后还会有侧栏和会话面板。

---

## 0. TL;DR

1. **业界实际上只有三种做法。**
   - **全原生外壳 + 共享核心**：Ghostty、iTerm2、Windows Terminal，以及 cmux、Supacode 等 Swift + libghostty 项目。
   - **全自绘**：Warp、Zed、WezTerm、Kitty、Rio，以及 Electron 系的 Superset。
   - 【事实】自绘派**在 macOS 上全都保留了原生 NSWindow、traffic lights、NSMenu 菜单栏和 UNUserNotificationCenter**，大多数还用 NSAlert 做确认框。【推断】所以"纯自绘"并不存在，真正需要选的是"tab、侧栏、设置页、右键菜单这些 chrome 由谁来画"。
2. **原生 NSWindow tab 不适合 AI 终端。**
   - 【事实】除 Ghostty 本身外，基于 libghostty 的 AI 终端（cmux、Supacode、Calyx、agterm）都设置了 `tabbingMode = .disallowed`（cmux 是在设置窗口上设的），然后自绘 tab 或侧栏。iTerm2、WezTerm、Kitty 也都禁用了原生 tab。
   - 【事实】原生 tab 能扩展的地方只有 `NSWindowTab.accessoryView`。Ghostty 为了把 tab 放进标题栏，要按类名查找 `NSTabBar`、`NSTabButton`、`NSTitlebarView` 等**私有视图**。macOS 26 上这套实现连续出了多个 bug（#7563、#8612、#8595、#7624）。
   - 【推断】竖排 tab、侧栏、带丰富 agent 状态的 tab，用原生 tab 都做不出来。
3. **全原生外壳的代价在跨平台。**
   - 【事实】Ghostty 的 macOS 外壳约 3.4 万行 Swift，GTK 外壳约 2.6 万行 Zig + Blueprint，至今**没有官方 Windows 应用**。
   - 【事实】Windows Terminal 的维护者实测：XAML/WinUI 占启动开销约 75%；tab 拖出、管理员模式拖放等功能卡在 WinUI 3 迁移上，相关 issue 有 19 个。
   - 【推断】agent 相关的 UI（状态徽标、侧栏、会话面板）迭代很快，如果全原生，每次都要写三遍。
4. **全自绘的代价在无障碍、IME 和"不像原生"。**
   - 【事实】Warp 的无障碍只是"一个文本区加主动播报"；Zed 接入了 AccessKit，但默认关闭；WezTerm、Alacritty、Rio 完全没有无障碍。
   - 【事实】Warp 和 Zed 都有"改用原生右键菜单"的请求，都被关为 not_planned。
   - 【事实】Warp 和 Zed 都有中日韩候选框跑到屏幕左下角的 issue。
5. **winit 只能当起点。**
   - 【事实】winit 自带的 macOS 菜单只有一个应用菜单（6 项），视图实现了 `NSTextInputClient`，但没有无障碍、没有 Services 发送选区、没有查词。
   - 【事实】Rust 写的终端里，Warp 和 Rio 都 fork 了 winit，Zed 和 WezTerm 自己写了平台层。
6. **Otty 是和 Sotty 最接近的参照。**
   - 【事实】Otty 由 Typora 的发行方 appmakes 开发，是闭源免费的 macOS 终端，Windows 版在 beta。终端内核是 Rust 的 alacritty_terminal，界面用 Swift/AppKit/SwiftUI，自写 Metal 渲染。
   - 【事实】它的 chrome 是自绘的，按文档原话叫 "custom-drawn controls"，并给这些控件补了无障碍标签。菜单和通知用原生 API。
   - 【事实】作者说试过用 wgpu 画网格，后来改成了 Metal。
7. **推荐：混合模式**。系统集成点用原生，chrome 用 wgpu 自绘：
   - 原生：窗口、traffic lights、菜单栏、右键菜单、确认框和文件框、系统通知、IME、无障碍桥接、Secure Input。
   - 自绘：tab 栏、侧栏、会话面板、命令面板、终端内浮层。

   用一份命令表同时驱动菜单栏、右键菜单、命令面板和快捷键。v1 不做 GUI 设置页。平台差异收拢到 `sotty-platform` 这一层，winit 不够用时再 fork（详见 §5）。

---

## 1. 总览

### 1.1 外壳和 chrome 由谁绘制

| 项目 | 窗口/平台层 | tab 栏 | 菜单栏（macOS） | 设置页 | 右键菜单 | 确认框 / 通知 | 平台 |
|---|---|---|---|---|---|---|---|
| **Ghostty** | AppKit/SwiftUI；GTK4 + libadwaita | **原生**（NSWindow tabbing / `Adw.TabBar`） | 原生 xib | 无 GUI，显示"Coming Soon" | 原生 NSMenu / GTK PopoverMenu | NSAlert / UN；GNotification | mac、Linux |
| **iTerm2** | AppKit | **自绘**（PSMTabBarControl） | 原生，463 项 | 原生 xib，体量很大 | 原生 NSMenu | NSAlert / UN | mac |
| **Windows Terminal** | Win32 + XAML Islands + WinUI 2 | 框架控件 `mux:TabView` | — | XAML NavigationView | XAML Flyout | ContentDialog / Toast | Win |
| **Otty** | AppKit/SwiftUI + Rust 核心 | **自绘**（竖排或横排） | 原生 | 疑似 WebView（见 §2.2） | 未查到 | 原生通知 | mac；Win beta |
| **cmux / Supacode** | SwiftUI + AppKit + GhosttyKit | **自绘**（禁用原生 tab） | SwiftUI commands | SwiftUI | SwiftUI / NSMenu | UN | mac |
| **Warp** | warpui；mac 用 objc，其他平台用 fork 的 winit | 自绘 | 原生 NSMenu | 自绘 | 自绘 | mac 用 NSAlert，其他平台自绘；通知原生 | mac、Linux、Win |
| **Zed** | GPUI，平台层自写 | 自绘 | 原生 NSMenu；Win/Linux 自绘 | 自绘 | 自绘 | NSAlert、TaskDialog；通知原生 | mac、Linux、Win |
| **WezTerm** | 自研 `window` crate | 自绘 | 原生，94 项 | 无（Lua 配置） | 无 | 仅退出时用 NSAlert；通知原生 | mac、Linux、Win |
| **Alacritty** | 上游 winit | 无；仅在 mac 上借原生 tab | winit 默认菜单，6 项 | 无 | 无 | 无 | mac、Linux、Win |
| **Kitty** | fork 的 GLFW + 手写 Cocoa | 自绘（字符单元格） | 原生，约 32 项 | 无（用编辑器打开 conf） | 无 | 终端内 overlay；通知原生 | mac、Linux |
| **Rio** | fork 的 winit | 默认自绘，mac 上可选原生 | 原生，14 项 | 无 | 无 | NSAlert 和自绘两套；通知原生 | mac、Linux、Win |
| **Muxy 2 / con** | GPUI + libghostty-vt | 自绘 | GPUI `set_menus`（原生） | 自绘 | Muxy 用原生 NSMenu，con 用自绘 | UN | mac；Linux 实验 |
| **Superset** | Electron + xterm.js | DOM | Electron Menu（原生） | DOM | Radix（DOM） | Electron Notification | mac、Linux、Win |

### 1.2 macOS 原生能力

✓ 表示已实现，"部分"表示只做了一部分，✗ 表示没有。

| 项目 | 原生 tab | 原生全屏 | Services 发送选区 | IME | VoiceOver | 查词 / Quick Look | Secure Keyboard Entry |
|---|---|---|---|---|---|---|---|
| Ghostty | ✓ 默认 | ✓，可选非原生 | ✓ | ✓ | 部分：textArea 加屏幕文本 | ✓ 查词 | ✓ |
| iTerm2 | ✗ 禁用 | ✓ | ✓ | ✓ | ✓ 专门的 helper | ✓ / ✓ | ✓ |
| Kitty | ✗ 禁用 | ✓ 默认 | ✓ | ✓ | 部分：textArea，为听写服务 | ✗ | ✓ |
| Otty | ✗ 自绘 | ✓ | 提供服务；能否发送选区未查到 | ✓ | ✓ 可见区文本，控件有标签 | 未查到 | ✓ |
| Warp | ✗ | ✓ | ✗，只提供服务 | 部分，没有重新转换 | 单个文本区 + 播报 | ✗ | ✗ |
| Zed | 可选，默认关 | ✓ | ✗ | ✓ 完整 | AccessKit，默认关 | ✗ | ✗ |
| WezTerm | ✗，作者明确拒绝 | 默认非原生 | ✗ | ✓ | ✗ | ✗ | ✗ |
| Alacritty | ✓ 只有原生 tab | ✓ | ✗ | ✓（winit 提供） | ✗ | ✗ | ✗，维护者拒绝 |
| Rio | 可选 | ✓ | ✗ | ✓ | ✗ | ✗ | ✗ |

【推断】macOS 原生感最好的三家是 iTerm2、Ghostty、Kitty，它们的共同点是**终端视图是自己写的 NSView，可以随意补 AppKit 方法**。tab 是原生还是自绘，反而和原生感关系不大：iTerm2 的 tab 是自绘的，体验依然公认最"原生"。

---

## 2. 逐项目要点

### 2.1 Ghostty：全原生外壳 + 共享 Zig 核心

**架构**
- 【事实】官方定位："the terminal surface and core logic is cross-platform, the user interaction is all purpose-built for each operating system"。macOS 用 Swift + AppKit/SwiftUI，Linux 用 GTK 的真实控件。来源：[Mitchell 博客](https://mitchellh.com/writing/ghostty-and-useful-zig-patterns)、[About](https://ghostty.org/docs/about)。
- 【事实】Mitchell 定的原生标准是 "feels and acts like a purpose-built native app"。他举的反例是 Alacritty 每开一个窗口就起一个进程，以及 Kitty 的 tab 用的是非原生控件（同一篇博客）。

**macOS 外壳**
- 【事实】tab 用原生 NSWindow tabbing，见 [`TerminalController.swift`](https://github.com/ghostty-org/ghostty/blob/765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb/macos/Sources/Features/Terminal/TerminalController.swift) 里的 `addTabbedWindowSafely`。
- 【事实】tab 上的颜色点、快捷键标签和 zoom 按钮，都放在 `tab.accessoryView` 的一个 NSStackView 里。代码注释说用 SwiftUI 做时，按钮在 macOS 15 上点不动，见 [`TerminalWindow.swift`](https://github.com/ghostty-org/ghostty/blob/765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb/macos/Sources/Features/Terminal/Window%20Styles/TerminalWindow.swift)。
- 【事实】"titlebar tabs"样式针对 Ventura 和 Tahoe 各写了一个类，共约 1000 行。代码按类名查找私有视图 `NSTabBar`、`NSTabButton`、`NSTabBarNewTabButton`、`NSTitlebarView`、`NSTitlebarContainerView`、`NSSubduedGlassEffectView`，见 [`Window Styles/`](https://github.com/ghostty-org/ghostty/tree/765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb/macos/Sources/Features/Terminal/Window%20Styles)。
- 【事实】macOS 26 带来的回归：[#7563](https://github.com/ghostty-org/ghostty/issues/7563)（c=10）、[#8612](https://github.com/ghostty-org/ghostty/issues/8612)、[#8595](https://github.com/ghostty-org/ghostty/issues/8595)、[#7624](https://github.com/ghostty-org/ghostty/issues/7624)，汇总在 [#7557 Meta: macOS Tahoe](https://github.com/ghostty-org/ghostty/issues/7557)（c=32）。

**macOS 系统能力**（见 [`SurfaceView_AppKit.swift`](https://github.com/ghostty-org/ghostty/blob/765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb/macos/Sources/Ghostty/Surface%20View/SurfaceView_AppKit.swift)）
- 【事实】终端视图实现了 `NSTextInputClient`（IME）和 `NSServicesMenuRequestor`（Services 发送选区）。
- 【事实】支持 `quickLook(with:)` 和 `showDefinition` 查词。
- 【事实】右键菜单是 `menu(for:)` 返回的原生 NSMenu。
- 【事实】无障碍方面，视图报告为 `.textArea`，值是缓存的屏幕文本，并提供选区和按行查询。
- 【事实】通知用 `UNUserNotificationCenter`，另外 Services provider 和 Dock 菜单都是原生的，见 [`AppDelegate.swift`](https://github.com/ghostty-org/ghostty/blob/765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb/macos/Sources/App/AppDelegate.swift)。
- 【事实】全屏有原生和三种非原生实现，见 [`Fullscreen.swift`](https://github.com/ghostty-org/ghostty/blob/765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb/macos/Sources/Helpers/Fullscreen.swift)。
- 【事实】设置页到现在还只显示 "Coming Soon … edit the file"，见 [`SettingsView.swift`](https://github.com/ghostty-org/ghostty/blob/765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb/macos/Sources/Features/Settings/SettingsView.swift)。
- 【事实】VoiceOver 方面，tracking discussion [#2351](https://github.com/ghostty-org/ghostty/discussions/2351) 仍开着，里面写着 "accessibility support in Ghostty is basically nonexistent"。这是 2023 年的描述，之后才加了 textArea 的实现。

**GTK 外壳**
- 【事实】由 `Adw.ApplicationWindow`、`Adw.HeaderBar`、`Adw.TabBar`、`Adw.TabView`、`Adw.TabOverview` 组成，右键菜单用 `PopoverMenu`，通知走 `GApplication.sendNotification`。见 [`ui/1.4/window.blp`](https://github.com/ghostty-org/ghostty/blob/765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb/src/apprt/gtk/ui/1.4/window.blp)。

**代码规模**（本机 `765ea37` 实测）
- 【事实】macOS 外壳（`macos/Sources`）33,766 行 Swift，其中 57 个文件 import SwiftUI，95 个 import AppKit/Cocoa。
- 【事实】GTK 外壳 24,503 行 Zig 加 1,453 行 Blueprint。
- 【事实】核心（`src` 去掉 `apprt`）约 32.4 万行 Zig。macOS 通过 `embedded.zig` 和 `ghostty.h` 接入，共约 3,900 行。
- 【推断】每个平台的外壳约占总量的 7–9%。真正的代价不在行数，而在每个功能要写两遍，并且要跟着系统大版本修外观。
- 【事实】目前没有官方 Windows 前端，`src/apprt` 下只有 embedded、gtk、none 三种。

### 2.2 Otty：Swift 外壳 + Rust 核心 + 自绘 chrome（用户点名）

**项目身份**（查了 GitHub 搜索、otty.sh、docs.otty.sh、appmakes.io、HN、Product Hunt、本机 `/Applications/Otty.app`）
- 【事实】官网是 [otty.sh](https://otty.sh)，文档在 [docs.otty.sh](https://docs.otty.sh)，开发方是 [appmakes.io](https://appmakes.io)。appmakes 首页列出的产品有 Typora、Paletro、Otty。
- 【事实】1.0.1 于 2026-06-10 发布，最新 1.6.2 于 2026-10-19 发布，Windows beta 从 1.6.0 开始（见 [changelog](https://docs.otty.sh/changelog)、[installation](https://docs.otty.sh/getting-started/installation)）。
- 【事实】闭源，许可协议**禁止逆向**（见 [license](https://docs.otty.sh/license)）。所以本节只用公开文档，以及 bundle 里的 Info.plist 和资源文件清单，没有反编译二进制。
- 【事实】同名但无关的项目：[otty-shell/otty](https://github.com/otty-shell/otty)（Rust + iced，362★，otty.run）、[staterijndael/otty](https://github.com/staterijndael/otty)（Go 写的传输协议）。还有一个 [BeiZi6/otty-rs](https://github.com/BeiZi6/otty-rs)，自称是"Otty 的 Rust + Electron 重建"。

**技术栈**
- 【事实】[Credits](https://docs.otty.sh/reference/credits) 页列出的 Rust 依赖有 `alacritty_terminal`、`vte`、`portable-pty`、syntect、rusqlite；Swift 依赖有 CodeEditTextView、swift-markdown；JS 依赖有 Solid.js、Kobalte、Tailwind、Mermaid。
- 【事实】作者在 [Show HN](https://news.ycombinator.com/item?id=48565045) 的评论（2026-06-17）里说："Yes, AppKit/SwiftUI, but there is also rust… Swift / Metal. I vibe coded a wgpu version for the grid, but then switched to Metal."
- 【事实】macOS 用 Metal，"one GPU layer per pane"；Windows 计划用 DirectX 12（见 [performance](https://docs.otty.sh/reference/performance)）。

**chrome**
- 【事实】[Accessibility 文档](https://docs.otty.sh/reference/accessibility)原话：
  - "Otty is a custom-rendered terminal"
  - 会给 tab 行、关闭按钮、标题栏控件、pane 控件、工具栏按钮这些 "custom-drawn controls" 加标签
  - "Some custom-drawn panels may expose labels … without the same structure as fully native AppKit controls"
- 【事实】VoiceOver 能读到可见区的文本，并能按行、按字符移动。
- 【事实】默认是左侧竖排的 tab 侧栏，可以改成顶部或底部的横排（见 [window-tab-split](https://docs.otty.sh/user-interface/window-tab-split)）。
- 【事实】tab 徽标有三种 agent 状态：处理中、完成、等待输入，状态来源是写入 Claude 和 Codex 的 hooks（见 [agents/setup](https://docs.otty.sh/agents/setup)）。
- 【事实】OSC 9、99、777 映射为原生通知，同时会让 Dock 图标弹跳（见 [notifications](https://docs.otty.sh/terminal-features/notifications)）。
- 【事实】本机 bundle 里的 Info.plist 注册了 NSServices 服务"Open in Otty"，还带 AppleScript sdef；`Resources/` 下有一个 1.5 MB 的 `settings-ui.html`，标题是 "Otty Settings"。
- 【推断】结合 Credits 里的 Solid.js、Kobalte、Tailwind，设置页应该是 WebView 里的单页应用。

【推断】Otty 证明了一条路可行：Rust 终端核心 + 自写 GPU 网格 + 自绘 chrome（补无障碍标签）+ 原生系统集成点 + 用 Web 做设置页。它和 Sotty 的区别在于外壳是 Swift，所以 Windows 版的外壳要另写一套。

### 2.3 Warp：全自绘，只在系统集成点借原生

- 【事实】自研的 warpui（MIT）负责绘制全部窗口内容。macOS 上用 Metal 加 Objective-C，代码约 3.5k 行；Linux 和 Windows 用 fork 的 winit 加 wgpu。见 [`crates/warpui`](https://github.com/warpdotdev/warp/tree/7082729a16b9b7ac445e4deda2561b091e42455d/crates/warpui)。
- 【事实】macOS 上以下几项用原生：
  - `NSWindow` 子类，透明标题栏，原生 traffic lights 重新定位，见 [`window.m`](https://github.com/warpdotdev/warp/blob/7082729a16b9b7ac445e4deda2561b091e42455d/crates/warpui/src/platform/mac/objc/window.m)
  - NSMenu 和 Dock 菜单
  - NSAlert
  - UNUserNotificationCenter
- 【事实】Linux 和 Windows 上：
  - 没有菜单栏
  - `show_native_platform_modal` 还是 `// TODO`，退出确认是自绘的，见 [`winit/delegate.rs`](https://github.com/warpdotdev/warp/blob/7082729a16b9b7ac445e4deda2561b091e42455d/crates/warpui/src/windowing/winit/delegate.rs#L592)
  - 通知用 notify-rust 和 WinRT Toast
- 【事实】官方说 Linux 版 "Around 98% of the code is shared"（[blog](https://www.warp.dev/blog/warp-for-linux)），Windows 版 "only around 2% … Windows-specific"（[blog](https://www.warp.dev/blog/building-warp-on-windows)）。
- 【事实】无障碍：整个视图只报告为一个 textArea，靠主动推送播报来朗读。模块注释承认"还不能聚焦某个按钮并点击它"，见 [`accessibility.rs`](https://github.com/warpdotdev/warp/blob/7082729a16b9b7ac445e4deda2561b091e42455d/crates/warpui_core/src/accessibility.rs)。
- 【事实】用户抱怨：
  - 原生右键菜单的请求 [#2648](https://github.com/warpdotdev/warp/issues/2648) 被关为 not_planned
  - 非美式键盘或输入源下快捷键失效 [#341](https://github.com/warpdotdev/warp/issues/341)（r=144，c=75）
  - IME 候选框跑到左下角 [#783](https://github.com/warpdotdev/warp/issues/783)
  - "Linux should use native UI" [#6370](https://github.com/warpdotdev/warp/issues/6370)
  - Secure Keyboard Entry 请求 [#2891](https://github.com/warpdotdev/warp/issues/2891)（r=44）

### 2.4 Zed：GPUI 全自绘，平台层集成最深

- 【事实】GPUI 的平台层是 Zed 自己写的：
  - macOS 用 Metal，通过 objc 运行时动态声明 `GPUIWindow` 和 `GPUIView`，仓库里没有 .m 文件
  - Windows 用 DX11 + DirectWrite
  - Linux 直接接 wayland-client 和 x11rb，**不用 winit**
- 【事实】平台层代码量：gpui_macos 约 9.7k 行，gpui_windows 约 14.8k，gpui_linux 约 16.9k；gpui 核心约 10.1 万行。
- 【事实】标题栏和 tab 都是自绘的，见 [`title_bar`](https://github.com/zed-industries/zed/tree/e39fb7c2e0560d013df0e77bce1922bf5cce1ad9/crates/title_bar) 和 `platform_title_bar`。
- 【事实】macOS 用原生 NSMenu；Windows 和 Linux 用标题栏里自绘的 `ApplicationMenu`。
- 【事实】确认框：macOS 用 NSAlert（以 sheet 方式弹出），Windows 用 `TaskDialogIndirect`，Linux 用自绘弹窗。
- 【事实】GPUIView 完整实现了 NSTextInputClient。
- 【事实】支持原生 NSWindow tabbing，但 tab 条仍是自绘的 `SystemWindowTabs`，而且默认关闭（`use_system_window_tabs: false`）。
- 【事实】AccessKit 已接入，见 [PR #56065](https://github.com/zed-industries/zed/pull/56065)，但只有设置 `ZED_EXPERIMENTAL_A11Y=1` 才启用，见 [`main.rs`](https://github.com/zed-industries/zed/blob/e39fb7c2e0560d013df0e77bce1922bf5cce1ad9/crates/zed/src/main.rs#L87)。终端面板没有任何无障碍代码。
- 【事实】终端面板就是一个普通的 GPUI `Element`，用 alacritty_terminal 做仿真，见 [`terminal_element.rs`](https://github.com/zed-industries/zed/blob/e39fb7c2e0560d013df0e77bce1922bf5cce1ad9/crates/terminal_view/src/terminal_element.rs)。
- 【事实】用户抱怨：
  - 原生右键菜单请求 [#4945](https://github.com/zed-industries/zed/issues/4945) 被关为 not_planned
  - Linux 要求原生标题栏 [#14165](https://github.com/zed-industries/zed/issues/14165)（r=125）
  - 低 DPI 下字体渲染 [#7992](https://github.com/zed-industries/zed/issues/7992)（r=587）
  - 终端 IME 候选框位置错 [#46055](https://github.com/zed-industries/zed/issues/46055)、[#64850](https://github.com/zed-industries/zed/issues/64850)
  - Windows 屏幕阅读器 [#41138](https://github.com/zed-industries/zed/issues/41138)

### 2.5 WezTerm / Alacritty / Kitty / Rio

**WezTerm**
- 【事实】自研 `window` crate，约 2 万行，其中 macOS 部分 4.8k。
- 【事实】fancy tab bar 是自绘的；macOS 上保留原生 traffic lights，Windows 和 Linux 的窗口按钮也是自己画。
- 【事实】macOS 菜单由命令表生成，135 条命令里有 94 条进了菜单，见 [`commands.rs`](https://github.com/wezterm/wezterm/blob/e2a98e1b8a/wezterm-gui/src/commands.rs#L401)。
- 【事实】作者对原生 tab 的表态是 "does not and will not support macOS native tabs"（[#4381](https://github.com/wezterm/wezterm/issues/4381)）。
- 【事实】无障碍 [#913](https://github.com/wezterm/wezterm/issues/913) 至今未做。

**Alacritty**
- 【事实】用上游 winit，没有自己的 tab，在 macOS 上借 winit 的 `tabbing_id` 实现原生 tab。
- 【事实】维护者对加 tab 的回应是 "zero desire to reconsider"（[#3129](https://github.com/alacritty/alacritty/issues/3129)，r=92，c≥100）。
- 【事实】对屏幕阅读器的表态是 "it's just an OpenGL client"（[#5933](https://github.com/alacritty/alacritty/issues/5933)）。

**Kitty**
- 【事实】平台层是 fork 的 GLFW 加手写 Cocoa；tab 栏用字符单元格自绘。
- 【事实】macOS 集成在四家里最深：Services 能发送选区、有 Secure Keyboard Entry、全屏默认原生、终端视图报告为 textArea。
- 【事实】作者对原生 tab 的表态是 "no interest"（[#2946](https://github.com/kovidgoyal/kitty/issues/2946)），并且自己不用 macOS。
- 【事实】GNOME 上的 CSD 需求 [#3284](https://github.com/kovidgoyal/kitty/issues/3284)（r=61）作者拒绝自己做。

**Rio**
- 【事实】整个 winit fork 进了仓库，`rio-window` 约 5.8 万行，平台层占全仓 23–28%。
- 【事实】默认 GPU 自绘 tab，注释写的是 "Use Tab for full GPU rendering"；macOS 上可以选 `NativeTab`。
- 【事实】macOS 原生菜单只有 14 项；跟进了 macOS 26 的 `NSGlassEffectView`。
- 【事实】没有无障碍；CJK 和 IME 的边缘问题较多（[#1560](https://github.com/raphamorim/rio/issues/1560)、[#1971](https://github.com/raphamorim/rio/issues/1971)）。

### 2.6 iTerm2：原生 AppKit + 自绘 tab

- 【事实】tab 栏是 `PSMTabBarControl`，一个 `NSControl` 子类，在 `drawRect:` 里自己画，代码约 1.8 万行。窗口返回 `NSWindowTabbingModeDisallowed`，见 [`iTermWindowImpl.m`](https://github.com/gnachman/iTerm2/blob/beb7cfbffeb3ae482042b08a8dd2590cd2cf4ee5/sources/TerminalView/iTermWindowImpl.m#L563)。
- 【事实】为 macOS 26 新写了 `PSMTahoeTabStyle.swift`。
- 【事实】菜单 463 项；设置页是 11,471 行的 xib，背后还有 524 个高级选项。
- 【事实】右键菜单是原生 NSMenu，确认框是 NSAlert，通知用 UN。
- 【事实】VoiceOver 有专门的 [`iTermTextViewAccessibilityHelper`](https://github.com/gnachman/iTerm2/blob/beb7cfbffeb3ae482042b08a8dd2590cd2cf4ee5/sources/Accessibility/iTermTextViewAccessibilityHelper.m)，目标是对齐 Terminal.app。
- 【事实】Quick Look、查词、Secure Keyboard Entry、AppleScript 和 Python API 都有。
- 【事实】Metal 只负责终端网格。透明、连字、未聚焦等情况下会退回 CoreGraphics，两条渲染路径一直并存，见 [`iTermMetalUnavailableReason.h`](https://github.com/gnachman/iTerm2/blob/beb7cfbffeb3ae482042b08a8dd2590cd2cf4ee5/sources/MetalRenderer/Infrastructure/iTermMetalUnavailableReason.h)。
- 【事实】只支持 macOS，`sources/` 下约 74 万行 ObjC/Swift。
- 【事实】macOS 26 上自绘的 tab 和红绿灯出了一批问题（[#12474](https://gitlab.com/gnachman/iterm2/-/issues/12474)、[#12498](https://gitlab.com/gnachman/iterm2/-/issues/12498)、[#13149](https://gitlab.com/gnachman/iterm2/-/issues/13149)）。

### 2.7 Windows Terminal：Win32 + XAML Islands

- 【事实】整体结构是 `DesktopWindowXamlSource` 挂在 Win32 HWND 上。UI 用系统 XAML 加 WinUI 2，**没有用 WinUI 3**，见 [`IslandWindow.cpp`](https://github.com/microsoft/terminal/blob/9e6cf223ddb7d62eba85254ed88f8e2d663a172e/src/cascadia/WindowsTerminal/IslandWindow.cpp#L375) 和 [#6661 评论](https://github.com/microsoft/terminal/issues/6661#issuecomment-1800116731)。
- 【事实】各部分用的控件：
  - tab：`mux:TabView`
  - 设置页：`NavigationView`，26 个 xaml 文件
  - 右键菜单：`CommandBarFlyout` 和 `MenuFlyout`
  - 弹窗：`ContentDialog`
  - 通知：WinRT Toast（2026-04 新加）
- 【事实】渲染器 AtlasEngine（D3D11）的 swapchain 交给 XAML 的 `SwapChainPanel`，见 [`AtlasEngine.r.cpp`](https://github.com/microsoft/terminal/blob/9e6cf223ddb7d62eba85254ed88f8e2d663a172e/src/renderer/atlas/AtlasEngine.r.cpp#L365)。
- 【事实】标题栏是自绘的。为了支持 Win11 Snap Layout，盖了一个透明的子 HWND，手动返回 `HTMAXBUTTON`，代码注释写着 "BODGY"，见 [`NonClientIslandWindow.cpp`](https://github.com/microsoft/terminal/blob/9e6cf223ddb7d62eba85254ed88f8e2d663a172e/src/cascadia/WindowsTerminal/NonClientIslandWindow.cpp#L150-L170)。
- 【事实】代价：
  - 启动约 320ms 里，约 240ms 花在 WinUI/XAML 上（[#5907 评论](https://github.com/microsoft/terminal/issues/5907#issuecomment-1520631402)）
  - 打了 `External-Blocked-WinUI3` 标签的 issue 有 19 个，13 个未关；`Culprit-WinUI` 标签的崩溃有 7 个
  - 官方博客承认标题栏"fairly difficult"，无障碍"cost us more dev hours than we expected"（[blog](https://devblogs.microsoft.com/commandline/building-windows-terminal-with-winui/)）

### 2.8 近一年的 AI 终端

| 项目 | ★ / 创建 | 栈 | chrome 怎么做 | agent 状态 |
|---|---|---|---|---|
| [cmux](https://github.com/manaflow-ai/cmux) | 28.3k / 2026-01 | SwiftUI 与 AppKit 混用，加 fork 的 GhosttyKit | 侧栏是 `NSTableView` 里嵌 SwiftUI 行；pane 的 tab 用自研 [bonsplit](https://github.com/manaflow-ai/bonsplit) 自绘；菜单、设置、右键菜单、通知都是原生 | 蓝色提示环、tab 点亮、通知面板 |
| [Supacode](https://github.com/supabitapp/supacode) | 2.4k / 2026-01 | SwiftUI + TCA + 上游 GhosttyKit | 侧栏是原生 `NavigationSplitView`；pane 的 tab 条是自绘 SwiftUI；有 `WindowTabbingDisabler` | busy / awaiting / idle 徽标 |
| [agterm](https://github.com/umputun/agterm) | 680 / 2026-06 | SwiftUI + GhosttyKit | 侧栏从 SwiftUI List 换成了 `NSOutlineView`，原因是 "could not do reliable cross-section drag-and-drop" | Dock 徽标和通知 |
| [Muxy](https://github.com/muxy-app/muxy) 2.0 | 2.3k / 2026-03 | **2026-10 从 SwiftUI + GhosttyKit 整体重写为 Rust + GPUI + libghostty-vt** | tab、侧栏、设置页自绘；右键菜单用 objc2 调原生 NSMenu | — |
| [con](https://github.com/nowledge-co/con-terminal) | 633 / 2026-03 | GPUI；macOS 嵌完整 libghostty，Windows 用 libghostty-vt + D3D11 | 全自绘，右键菜单也是自绘 | — |
| [Superset](https://github.com/superset-sh/superset) | 15.4k / 2025-10 | Electron + xterm.js | DOM 自绘；菜单和通知原生 | 侧栏徽标；用户抱怨集中在 CJK 和 IME（[#4839](https://github.com/superset-sh/superset/issues/4839)） |
| [Herdr](https://github.com/herdrdev/herdr) | 44.8k / 2026-03 | ratatui TUI + libghostty-vt | 全部字符单元格；GUI 交给第三方（如 herdr-gpui） | working / blocked / idle |

【事实】Ghostty 系的 AI 终端（cmux、Supacode、Calyx、agterm）都禁用了原生窗口 tab：cmux 在设置窗口上设了 `tabbingMode = .disallowed`，Supacode 有 `WindowTabbingDisabler`。

【推断】新项目的趋势是 **macOS 上"原生系统集成 + 自绘 tab 或侧栏"**。要跨平台的项目从 Swift 转向 Rust + GPUI，Muxy 是一个典型例子。

---

## 3. 横向规律

1. **菜单栏：几乎所有项目在 macOS 上都用原生 NSMenu。**【事实】全自绘的 Warp、Zed、WezTerm、Rio 也是这样。Windows 和 Linux 上，大多数项目要么不做菜单栏，要么在标题栏里放自绘菜单（Zed）。
2. **右键菜单：原生和自绘大约各占一半。**
   - 【事实】iTerm2、Ghostty、Muxy 用原生；Warp、Zed、con 用自绘，Warp 和 Zed 的"改原生"请求都被拒。
   - 【推断】右键菜单是 chrome 里**最容易"露馅"的地方**：系统级的服务项、查词、"共享"子菜单，自绘菜单都没有。而改用原生的成本很低，[muda](https://github.com/tauri-apps/muda)（Apache-2.0）一个库就能覆盖 macOS、Windows、Linux（Linux 需要 GTK）。
3. **tab：AI 终端几乎都自绘。**
   - 【事实】原生 tab 只能通过 `accessoryView` 塞一个小视图进去，而且 Ghostty 要动私有视图层级。
   - 【推断】竖排 tab、侧栏，以及带 agent 状态、未读、进度的 tab 行，都只能自己画。
4. **无障碍：最低可行做法是"终端视图报告为 textArea，值为可见文本"。**
   - 【事实】Ghostty、Kitty、Otty、Warp 都是这么做的。
   - 【事实】自绘控件要补标签，可以用 [AccessKit](https://github.com/AccessKit/accesskit)，它有 macOS、Windows、Unix 的 adapter 和一个 winit adapter（`adapters/winit`）。
5. **IME：preedit 自绘本身问题不大，问题出在候选框定位、重新转换，以及快捷键和输入法抢键。**【事实】Warp #341、#783，Zed #46055，Rio #1560 都属于这一类。Warp 没做重新转换，是因为 `attributedSubstringForProposedRange` 返回 nil。
6. **winit 不够用时的出路：fork 或自写平台层。**
   - 【事实】Warp 和 Rio fork 了 winit，Zed 和 WezTerm 自写平台层。
   - 【事实】winit 0.30.13 在 macOS 上有 tabbing、默认菜单、`NSTextInputClient`，但视图里没有无障碍、`validRequestor`、`quickLook`。见 [`view.rs`](https://github.com/rust-windowing/winit/blob/v0.30.13/src/platform_impl/macos/view.rs)、[`menu.rs`](https://github.com/rust-windowing/winit/blob/v0.30.13/src/platform_impl/macos/menu.rs)。
7. **Linux 的窗口装饰是自绘派的长期痛点。**【事实】GNOME Wayland 不提供服务端装饰，Zed、Kitty、WezTerm、Alacritty、Rio 都有相关 issue，例如 Zed #14165（r=125）、Kitty #3284（r=61）。
8. **渲染性能和选哪种 chrome 方案关系不大。**【推断】Ghostty 和 iTerm2 用原生外壳加 Metal 网格，Warp 和 Zed 全自绘，都能做到很快。Windows Terminal 的问题出在 XAML 的启动开销，不在渲染帧率。对 Sotty 来说，自绘 chrome 有两个附带好处：chrome 和终端在同一帧里画，动画和终端状态能严格同步；不会多出一层合成。

---

## 4. 三种模式对比

| 维度 | A. 全原生外壳 + 共享核心（Ghostty） | B. 全自绘（Warp、Zed、Rio） | C. 混合：原生系统集成 + 自绘 chrome（Otty、cmux 的 tab、Muxy 2） |
|---|---|---|---|
| macOS 原生感 | 最好，tab、设置、右键菜单全部原生 | 最差，菜单栏以外都要自己做 | 接近 A。用户最敏感的菜单栏、右键菜单、全屏、IME、通知都是原生的 |
| agent UI 表达力（tab 状态、侧栏、会话面板） | 受原生控件限制，复杂的东西要写三遍 | 最强，三个平台一致 | 最强，跟 B 一样 |
| 跨平台成本 | 每个平台一套外壳（Swift / GTK / WinUI）。Ghostty 至今没有 Windows 版，WT 被 XAML 拖累 | 约 98% 共享（Warp） | 约 90–95% 共享。【推断】平台层只包菜单、对话框、通知、无障碍桥接和窗口装饰 |
| 无障碍 | 原生控件自带 | 要自己做，业界普遍做得差 | chrome 用 AccessKit，终端用 textArea。需要投入，但规模可控 |
| 系统大版本带来的风险 | 高。原生 tab 依赖私有视图，Tahoe 上回归多 | 中。traffic lights 和标题栏区域要适配 | 中，跟 B 一样 |
| 和 Sotty 现有栈的契合度 | 低。要引入 Swift/Xcode 或 GTK，Rust 主体反而变成库 | 高 | 高。winit + objc2 + wgpu 就能做 |
| 代表 | Ghostty、iTerm2（只有 tab 是自绘）、WT | Warp、Zed、WezTerm、Rio、Superset | Otty、cmux、Supacode、Muxy 2 |

【推断】A 适合"只做 macOS，或者把 macOS 当作唯一一等平台"的产品。Sotty 明确要跨平台，而且 agent UI 是核心卖点，选 A 等于把最常改的部分写三遍。

【推断】B 和 C 的区别只在**右键菜单、确认框、设置页、无障碍**这几处要不要原生化。C 在这几处多花一点平台代码，换来 macOS 用户最在意的原生感。

【推断】用户说过"AI 写代码不缺工时"，这会降低 A 的成本，但三套 UI 的**行为一致性、测试面和回归风险**仍然在。agent 协议本身也在快速变化（OSC 7501 在 4 天内就升到了 0.4 版，见 agent-cli-integration.md），每次变化都要同步三端。

---

## 5. 给 Sotty 的推荐

### 5.1 结论

**采用模式 C**：原生做系统集成，wgpu 自绘 chrome，一份命令表驱动所有入口。

### 5.2 第一版（macOS）的分工

| 部分 | 做法 | 依据 |
|---|---|---|
| 窗口 | winit 建 NSWindow，透明标题栏加 full-size content view，**保留原生 traffic lights**，禁用自动窗口 tabbing | Warp、Zed、WezTerm 都这样做 |
| tab 栏 | **wgpu 自绘**，画在标题栏区域。同时支持横排和竖排侧栏两种布局，显示 agent 状态徽标（处理中、等待输入、完成、错误）、未读点和进度 | 原生 tab 塞不下这些信息；AI 终端普遍这样做；Otty 默认就是竖排侧栏 |
| 侧栏、会话面板、命令面板、终端内浮层（搜索、粘贴确认等） | 自绘，复用 sotty-render 的矩形、字形、图片图元 | Warp 博客说 UI 只需要这三种图元 |
| 菜单栏 | **原生 NSMenu**，用 muda 或 objc2-app-kit 实现，内容由命令表生成 | 所有项目都这样做；WezTerm 的命令表模式 |
| 右键菜单（终端区和 tab） | **原生 NSMenu** | iTerm2、Ghostty、Muxy 这样做；Warp 和 Zed 因自绘收到抱怨 |
| 确认框、文件选择 | NSAlert（sheet 方式弹出），NSOpenPanel（可以用 rfd） | Zed、Warp 在 macOS 上这样做 |
| 系统通知、Dock 徽标 | UNUserNotificationCenter（要求是签名过的 .app bundle），`requestUserAttention` | 所有项目都这样做 |
| IME | 用 winit 的 `NSTextInputClient`，preedit 自绘在光标处，候选框跟随光标（`set_ime_cursor_area`）。**v1 就要拿中文和日文输入法回归测试** | Warp、Zed、Rio 在这上面出的问题最多 |
| Secure Keyboard Entry | 菜单项，加上检测到密码提示时自动开启 | Kitty、iTerm2、Ghostty、Otty 都有；Warp 的请求 r=44 |
| 无障碍（最低版） | 终端视图报告为 textArea，值为可见文本，提供选区查询。tab 和侧栏控件通过 AccessKit 提供标签 | Ghostty、Kitty、Otty 的最低可行做法 |
| 设置页 | **v1 不做 GUI**，只提供配置文件、"打开配置"菜单项和命令面板 | Ghostty、Kitty、WezTerm、Rio 都这样做 |

### 5.3 代码结构

- **`sotty-ui`（平台无关）**
  - chrome 的状态模型：tab 和 pane 树、每个 pane 的 agent 状态、侧栏的条目。
  - 命令表：id、标题、快捷键、菜单路径、出现在哪些右键菜单里、可用条件。
  - 布局和自绘，通过 sotty-render 输出。
  - **agent 状态只在这里建模一次**，tab 徽标、侧栏、Dock 徽标、通知都从这里派生。
- **`sotty-platform`（窄 trait）**：`MenuBar`、`ContextMenu`、`Dialog`、`Notifier`、`A11yBridge`、`SecureInput`、`WindowChrome`。
  - `WindowChrome` 负责报告 traffic lights 或系统按钮占用的区域，并处理 Windows 上的 hit-test。
  - macOS 实现用 objc2，Windows 用 Win32 和 WinRT，Linux 用 D-Bus 加 muda-gtk 或自绘。
- 【推断】winit 视图上缺的 AppKit 方法（`validRequestor`、`quickLook`、无障碍），可以用 objc2 在运行时给 `WinitView` 加方法，或者自己的子类来补。补不动时再按 Warp、Rio 的先例 fork winit，进入 `sotty-platform`。fork 是退路，不是起点。

### 5.4 之后的演进

1. **v1.x（macOS 打磨）**
   - Services 发送选区、查词（`showDefinition`）。
   - 完整的 AccessKit 树：tab、侧栏、按钮都可以聚焦和激活。
   - 适配 macOS 26 的 Liquid Glass：Rio 已经用了 `NSGlassEffectView`。
   - 把原生 tab 做成可选模式（像 Rio 的 `NativeTab`），给"只要原生 tab"的用户。这个模式下 agent 状态只能显示在 `accessoryView` 里。【推断】放在最低优先级。
2. **v2（设置页和会话面板）**
   - 有两条路，**先做原型再定**：
     - (a) 自绘表单：一致性最好，但要自己做带 IME 和无障碍的文本输入控件。
     - (b) 系统 WebView 窗口（wry、WKWebView）：表单、Markdown、diff 现成可用，IME 和无障碍也天然具备。先例是 Otty（设置页疑似用 WebView）和 iTerm2（原生 xib 表单）。
   - 【推断】会话记录这类富文本内容倾向用 (b)；高频交互的 chrome 坚持 (a)。
3. **v3（Windows）**
   - 同一套自绘 chrome。
   - 系统按钮自绘，并按 WT 的做法回应 `HTMAXBUTTON`，以支持 Snap Layout。
   - Mica 背景用 DWM 属性开启。
   - 右键菜单用 muda（Win32 `TrackPopupMenu`），通知用 WinRT Toast，无障碍用 AccessKit 的 UIA 后端，IME 走 TSF 或 IMM。
   - **不引入 XAML**，以免背上 WT 那样的启动开销。
4. **v4（Linux）**
   - Wayland 上用自绘 CSD（GNOME 必须这样），KDE 上优先用服务端装饰。
   - 通知走 D-Bus，右键菜单用自绘或 muda-gtk。
   - 在 GNOME、KDE、分数缩放、NVIDIA 这几种组合上都要实测，Zed 和 Warp 的 Linux issue 大多出在这里。

### 5.5 什么情况下需要重新评估

- 决定**只做 macOS**：可以考虑 Swift 外壳加 Rust 核心（Otty、cmux 的形态）。这时就要用 Swift 重写外壳，Rust 主体变成一个库。
- winit 的补丁越积越多，平台层超过约 1 万行：评估 fork winit，或者改用 GPUI。GPUI 的平台层是现成的，Muxy 2 和 con 都在用，但它会取代 sotty-render 和 winit，和"自研 wgpu"这个决定冲突。
- 无障碍成为硬性需求（比如企业客户）：提前把 AccessKit 的完整树排进计划。

---

## 6. 待验证

1. winit 0.30 下，能否在运行时给 `WinitView` 加 `validRequestor` 和无障碍方法，并且不破坏它自带的 `NSTextInputClient`。写一个 50 行的 objc2 原型验证。
2. 标题栏区域自绘 tab 的拖动行为：哪里拖窗口、哪里拖 tab，双击标题栏是否按系统设置缩放，全屏时菜单栏会不会遮住 tab（Warp #5800）。
3. muda 的 NSMenu 和 winit 的事件循环能否共存，以及快捷键分发的优先级：同一个快捷键在菜单和终端都有定义时，应该谁先响应。
4. AccessKit 的 macOS adapter 加上一个大 textArea，在 VoiceOver 下的性能：Ghostty 的做法是缓存屏幕文本。
5. UNUserNotificationCenter 在没签名的开发版 .app 里是否可用，这决定开发期的通知能不能调试。
