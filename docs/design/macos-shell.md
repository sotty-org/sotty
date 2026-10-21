# macOS 外壳迁移设计：Swift 托管 Rust 核心

> 2026-10-21 起草，基于 main 9a450ce4。用户已选方案 B（见 `docs/research/app-shell-architecture.md`）。
> 本文只是设计，没有改代码。§3 的接口是提案，由 orchestrator 定。
> 标注：【事实】来自读代码或文档；【实测】是本机跑出来的数；【推断】是判断，没验证；【待验证】写明了怎么验证。
> 文件位置：不带目录的 `app.rs:123` 指 `crates/kelp-app/src/`；Ghostty 的路径对应 commit 765ea37。

## 0. 摘要

- **分层**（§2）。
  - macOS 上 Swift 拥有：NSApplication、窗口、承载 layer 的 NSView、NSTextInputClient、菜单、提示框、Dock、退出流程、Settings、display link。
  - Rust 拥有：会话、tab 模型、PTY、kelp-vt、渲染、IPC、agents、配置和 import。
  - kelp-app 拆成三块：
    - `kelp-appcore`：winit 无关的应用核心；
    - `kelp-app`：winit 前端，保留原名，`cargo run -p kelp-app` 照常能用；
    - `kelp-ffi`：给 Swift 的 C ABI，编成 staticlib。
- **C ABI**（§3）。
  - 句柄以"窗口"为粒度（一个窗口对应一个 NSView 和一个 wgpu surface），pane 和 tab 由 Rust 管。
  - 所有 `kelp_*` 调用都在主线程，唯一例外是 `wakeup` 回调，可以从任意线程发出。
  - Rust 发给 Swift 的效果先排队，借用释放之后再统一派发，避免重入。
  - 提示框全部改成异步，不再用 `runModal`。
  - 头文件手写，配上布局断言测试，不用 cbindgen。
- **构建**（§4）。
  - 照 Ghostty 的做法：先 `cargo build` 出 staticlib 和 kelp-cli，再用 `xcodebuild` 编 Swift 工程并链接。
  - workspace 根目录的 `cargo build`、`cargo test`、`cargo clippy` 不碰 Swift，照常能跑。
- **迁移分 7 个阶段**（§5）。每个阶段结束时 main 都能日常使用；默认入口在第 6 阶段才切到 Swift。
  - 【推断】合计约 12–16 人周（§5）。多人并行时，日历时间约 6–8 周。
- **原生还是跨平台**（§1）。
  - 改用原生：帧调度、tab 栏和标题栏、剪贴板、拖放、通知、输入法。
  - 渲染**暂时保留 wgpu**。
  - 【实测】wgpu 本身每帧在 CPU 上约 45–90 µs，相对一帧是 1% 以下。Metal 驱动约 95–115 µs，换成直接用 Metal 也省不掉。
  - 直接用 Metal 的触发条件写在 §1.1 末尾。

## 1. 原生还是跨平台

用户的原则是："在性能上如果原生有优势的，就尽可能做原生，native first"。本节里"原生"指平台 API，不一定用 Swift 写。热路径放在不需要跨 FFI 来回调用的那一侧。

| 项 | 结论 | 一句话依据 |
|---|---|---|
| 渲染后端 | **保留 wgpu**，同时把 present 路径改成原生可控；直接用 Metal 待量 | wgpu 每帧占 CPU 不到 1%；直接用 Metal 要维护两套后端（§1.1） |
| 帧调度 | **原生**：`NSView.displayLink` | 现在没有 vsync 源；按需启停时功耗不变（§1.2） |
| 终端文字 | **已经是原生**（CoreText） | — |
| tab 栏、标题栏、侧栏 | macOS 上**改成原生** | spinner 这类动画不再触发整窗重画；外观和无障碍都是系统自带的；Win/Linux 继续用自绘（§1.4） |
| 剪贴板、拖放、通知 | **原生**（Swift） | 原本就只有平台 API 能做（§1.5） |
| 滚动 | 惯性用系统给的事件相位；**滚动模型保留自己的** | NSScrollView 要求文档视图，套不上 GPU 画的 scrollback（§1.5） |
| 选区高亮 | **保留 GPU 绘制** | 它是网格的一部分（§1.5） |

### 1.1 渲染：wgpu 还是直接用 Metal

**实测数据**（`experiments/wgpu-cpu-cost`）：

- 方法：
  - 用 Instruments 的 Time Profiler（`xctrace`）给离屏 render-bench 的 steady 场景采样，按 1 ms 间隔采样，只计主线程处于 Running 的样本；
  - 场景是 400×120 格、4800×2880 像素；
  - 把每个样本按调用栈归到 kelp-render、wgpu、wgpu-core、wgpu-hal、Metal 驱动之一；
  - 不开窗口。
- 条件：负载约 10，接交流电，有噪声，要在安静窗口复测。

【实测】每帧的 CPU 时间（µs/帧）：

| 场景 | kelp-render 自己的 CPU | wgpu（前端、core、hal 合计） | Metal 驱动（AGX/Metal/IOGPU） | GPU 等待（bench 里的 poll） |
|---|---|---|---|---|
| `line`（每帧改一行，接近打字） | 约 20 | 约 60（不算 poll 约 45） | 约 95 | 1338 µs（gpu_wait_p50） |
| `full`（每帧整屏重建） | 约 750（几乎全在 `PaneView::build_row`，即建实例） | 约 90（不算 poll 约 65） | 约 115 | 1440 µs |

- **wgpu 每帧花在哪**【实测】：`present`（编码加提交）约 40–55 µs，其余在 `pane` 和 `begin_frame` 里，各几 µs。
- **build+upload 的口径**【事实】：此前报的"5K 场景 build+upload 0.34 ms"属于上表 kelp-render 那一列（`full` 场景），wgpu 只占其中几 µs。
- **frame p50 的构成**【推断】：此前报的 frame p50 1.8 ms，主要是 GPU 时间（gpu_wait 1.2–1.4 ms），不是 wgpu 在 CPU 上的开销。
- **直接用 Metal 能省多少**【推断】：大约就是 wgpu 那一列，也就是每帧 45–90 µs。Metal 驱动那一列换成直接用 Metal 也还在，命令少了可能略降。
  - 在 120 Hz 一帧 8.3 ms 里，这部分不到 1%。
  - 在打字回显延迟里约 0.05–0.09 ms。端到端约 2 ms，外加一次 vsync 和一次合成，这点差别用户感觉不到。
- **GPU 侧**【待验证】：
  - 着色器同样的工作量，wgpu 和直接用 Metal 的 GPU 时间应该一样。
  - 但 naga 把 WGSL 翻成 MSL 时，默认会给 storage buffer 的访问加越界检查（`grid/shader.wgsl:14` 的 `row_y`）。
  - wgpu 30 有 `Device::create_shader_module_trusted`，可以关掉这些检查（【事实】`wgpu-30.0.1/src/api/device.rs:181`）。
  - 改动小，GPU 时间用离屏 render-bench 就能 A/B，排进安静窗口。

**present 路径在 wgpu 下能控制到什么程度**：

| 控制项 | wgpu 下怎么做 |
|---|---|
| `maximumDrawableCount` | 【事实】由 `desired_maximum_frame_latency` 决定，配置时设到 layer 上（wgpu-hal `metal/surface.rs:248-337`） |
| `displaySyncEnabled` | 【事实】由 present mode 决定，Fifo 时打开 |
| `presentsWithTransaction` | 【事实】kelp-render 已经通过 `surface.as_hal::<Metal>()` 在改尺寸期间切换（`gpu/layer.rs`）。打开后 wgpu 先 `waitUntilScheduled`，再调 `drawable.present()`（wgpu-hal `metal/mod.rs:802-826`） |
| layer 属性（`contentsGravity`、colorspace、`framebufferOnly`） | 【事实】`as_hal` 拿到 layer 后可以直接改，现在已经这么做 |
| `nextDrawable` 的时机 | 【事实】由 `get_current_texture` 调，kelp-render 已经把它放在一帧的最后（`renderer.rs` 的 present，§7.3） |
| `presentDrawable:atTime:` / `afterMinimumDuration:`、`addPresentedHandler`（拿到真正上屏的时刻） | 【推断】wgpu 的公开 API 没有，要在 hal 层拿 drawable。【待验证】`SurfaceTexture` 能不能经 `as_hal` 拿到 `CAMetalDrawable` |
| CAMetalDisplayLink | 【事实】它的 update 自带 drawable（`CAMetalDisplayLink.h:19-22`，macOS 14+），wgpu 的 Surface 又每帧自己调 `nextDrawable`。【推断】两者会争用同一个 drawable 池；要用的话得绕开 `wgpu::Surface`，用 `create_texture_from_hal` 包住 drawable 的 texture，再自己 present |

**直接用 Metal 还能多拿到什么**【推断】：

- 精确的 present 时刻控制和上屏反馈（presentedTime），可以用来量端到端延迟。
- CAMetalDisplayLink：按 deadline 取 drawable、在截止前才画。
- IOSurface：可以和其他进程或 layer 共享画面（Ghostty 用 IOSurface 作为 `layer.contents`，是为了在渲染线程上画；Kelp 在主线程画，用不上）。
- Metal 4（macOS 26+）的命令分配器和残留集：Kelp 每帧只有几个 draw，收益小。
- MTLIOCommandQueue：面向大资源流式加载，终端用不上。

**代价**【推断】：

- 要重写的是 kelp-render 里碰 wgpu 的部分：`renderer.rs` 1443 行里的大部分、`gpu/mod.rs` 320 行，以及 atlas 上传、image、ui draw、grid 上传几处，合计约 2–3k 行。
- 着色器从 WGSL 改成 MSL，共 300 行（grid 66 行、ui 178 行、image 56 行）。
- golden 测试要补一套后端；现在离屏回读走的是 wgpu。
- Windows/Linux 以后有两条路：
  - (a) 保留 wgpu 给它们用，于是两套后端长期并存，每个渲染特性都要做两遍、测两遍；
  - (b) 每个平台各写原生后端（D3D12、Vulkan），工作量再乘以平台数。
- 估计：macOS 直接用 Metal，加上抽一层后端接口，约 3–5 周，以后长期维护两套。

**结论**：v1 保留 wgpu，同时做三件原生化的小事：

1. display link（§1.2）；
2. 用 `as_hal` 拿到 drawable，记录上屏时刻，用于延迟测量；
3. 关掉着色器越界检查，待量。

满足下面任一条件时，再评估把 macOS 后端换成直接用 Metal：

- 安静窗口的端到端测量显示 wgpu 在关键路径上占比大于 5%；
- 需要 CAMetalDisplayLink 或 `presentDrawable:atTime:`，而在 hal 层做不了。

### 1.2 帧调度

- 【事实】现在的做法：
  - winit 的 `request_redraw` 加上 run loop 的 BeforeWaiting；
  - Fifo，`desired_maximum_frame_latency=2`；
  - 按需渲染，空闲时一帧不画；
  - 没有 vsync 源。
- 【推断】持续输出时打字，每个 PTY 唤醒都会画一帧，Fifo 排队可能让回显晚两帧（`app-shell-architecture.md` §1.2）。
- **方案**（原生）：
  - Swift 的 NSView 用 `NSView.displayLink(target:selector:)`（macOS 14+）。回调在主 run loop 上，调 `kelp_window_frame(win, target_timestamp)`。
  - Rust 返回"还要不要下一帧"：有动画、或者帧没画完，就返回要。Swift 据此暂停或恢复 display link。
  - Rust 内容变脏时发 `REQUEST_FRAME` 效果，Swift 恢复 display link。
  - 这样每个 vsync 最多画一帧，空闲时 display link 暂停，功耗和现在一样。
- **阶段安排**：
  - 第 1 阶段先不用 display link。`REQUEST_FRAME` 时 Swift 在下一轮 run loop 调 `kelp_window_frame`，行为和现在一样。
  - display link 作为第 1 阶段之后的独立任务（归 kelp-render，也就是我），在安静窗口量过再默认开启。
- **ProMotion**【待验证】：120 Hz 屏上可以用 `preferredFrameRateRange` 明确请求刷新率，要实机看。

### 1.3 文字

- 【事实】终端文字已经是 CoreText，用 kelp-render 的字体后端，是原生的。
- 【推断】tab 栏的 UI 文字现在由 kelp-render 自己画（`ui/`）。tab 栏改成原生控件后（§1.4），这部分文字由 AppKit 画，kelp-render 的 UI 文字路径只留给 Win/Linux。

### 1.4 tab 栏、标题栏、侧栏

- **现状**【事实】：
  - tab 栏和侧栏是 wgpu 自绘（`tabbar.rs` 1469 行、`chrome.rs` 641 行）。
  - 状态图标有 spinner、blocked 点、done 点、error 警告、bypass 挂锁；支持拖动排序、双击改名、溢出时平移。
  - spinner 以 8 fps 动画（`ui/draw.rs:37` 的 `SPINNER_FPS`），有 agent 在跑时窗口每秒重画 8 次。
  - 标题栏是透明的，内容铺满，红绿灯位置靠 `titlebar_metrics` 读出来再让位。
- **改成原生的好处**【推断】：
  - **性能**：原生控件是独立的 layer，由 WindowServer 合成。spinner 用 Core Animation（或 `NSProgressIndicator`）动起来，Metal 那边不用再画帧，有 agent 在跑时的功耗会降。打字时 tab 栏不参与 Metal 帧。
  - **外观**：标题栏、tab、侧栏的 vibrancy（`NSVisualEffectView`）、系统字体、深浅色和强调色、Reduce Motion、Increase Contrast 都是系统自带的。
  - **无障碍**：VoiceOver 能读出 tab 名和状态，现在的自绘 tab 栏对无障碍不可见。
  - **原生交互**：拖动排序的动画、右键菜单、tooltip、拖动窗口的区域都由系统处理，可以删掉 `keep_window_still_on_drag` 和 `titlebar_mouse_down` 这类补丁。
- **代价**【推断】：
  - Swift 要写一份 tab 栏（SwiftUI 或 AppKit），约 1–1.5k 行，包括顶部和左右侧栏两种布局。
  - Rust 侧的 `tabbar.rs` 和 `tabdrag.rs` 只给 Win/Linux 用。
  - Rust 要把 tab 模型（标题、状态、顺序、活动 tab）作为效果推给 Swift（§3.6 `TABS_CHANGED`）。
  - 风险：原生控件和 Metal 内容在 resize 时要同步。现在内容是在 CA 事务里同步 present 的，原生控件也在同一个事务里布局，【推断】能对齐，【待验证】。
- **不建议用 NSWindow 原生 tab**（一个 tab 一个 NSWindow）：
  - Kelp 的 tab 是同一个窗口里的多个 pane，状态图标和侧栏布局 NSWindow tabbing 也给不了。
  - 推荐方案是：自己的 SwiftUI/AppKit tab 条加上原生标题栏（`NSTitlebarAccessoryViewController` 或 toolbar）。
- **结论**：在第 4 阶段改成原生。之前的阶段沿用 Rust 自绘，Swift 只把标题栏几何推给 Rust。

### 1.5 其他

| 项 | 结论 | 依据 |
|---|---|---|
| 剪贴板 | 原生（Swift 的 `NSPasteboard`） | 【事实】现在用 arboard，它在 macOS 上底层也是 NSPasteboard。放到 Swift 是为了和 Services、拖放共用一套类型处理（文件 URL、富文本）。OSC 52 的读写策略仍由 Rust 定（`clipboard_policy`）；winit 前端继续用 arboard |
| 拖放 | 原生（`NSDraggingDestination`） | 【事实】winit 只给文件路径，Kelp 现在没处理拖放。Swift 收到后把文字或路径交给 Rust 的粘贴路径，按不可信粘贴处理（Ghostty 也是这样） |
| 系统通知 | 原生（`UNUserNotificationCenter`） | 【事实】现在没有。以后用于 agent 完成、bell 等，Rust 发 `NOTIFY` 效果 |
| 滚动 | 惯性和相位用原生事件；滚动模型保留 Rust 的 | 【事实】NSEvent 本身带 `phase` 和 `momentumPhase`，系统已经算好了惯性，Swift 原样传给 Rust（§3.4）。【推断】NSScrollView 的弹性回弹要求一个和内容一样高的文档视图，套不上 GPU 画的 scrollback；要做回弹，可以由 Rust 按相位自己算 |
| 滚动条 | 先保留自绘；之后可以评估 `NSScroller` overlay | 【推断】原生 overlay 滚动条的外观和隐藏规则跟系统一致，但要和网格像素对齐，优先级低 |
| 选区高亮 | 保留 GPU 绘制 | 选区是网格的一部分，必须和文字同一帧画出来 |
| 输入法 | 原生（自己的 NSTextInputClient） | 见 §3.4 和第 2 阶段 |
| 光标闪烁 | 保留 Rust 的逻辑 | 【推断】可以读 `NSTextInsertionPointBlinkPeriodOn/Off` 让周期跟随系统，小事 |

## 2. 分层和 crate 切分

### 2.1 macOS 上谁拥有什么

| Swift（macOS 外壳） | Rust（`kelp-appcore` 及以下） |
|---|---|
| `NSApplication` 和 AppDelegate（启动、退出、reopen、打开 URL 或文件、Dock 菜单） | 会话：窗口列表、tab 和 pane 模型、tab 顺序、活动 tab |
| `NSWindow` 和 window controller：标题栏、全屏、最小尺寸、外观、背景色、遮挡和焦点通知 | PTY（kelp-term）、kelp-vt、agents（hook、OSC、进程探测）、IPC、bin_dir、shell integration |
| 终端 NSView：承载 CAMetalLayer、键盘、鼠标、滚动、NSTextInputClient、Services、无障碍、拖放、tooltip、光标形状 | 渲染（kelp-render：wgpu、CoreText、atlas、网格、选区、预编辑） |
| display link | 帧调度的决策：脏不脏、动画截止时间、闪烁、GPU 丢失闸门 |
| 菜单栏（按 Rust 给的 spec 建）、右键菜单、`validateMenuItem` | 命令表、快捷键、命令的启用条件、命令执行（`commands.rs`、`context_menu.rs`） |
| 提示框（NSAlert sheet、输入框 sheet） | 什么时候要确认、确认文案（`closing.rs`、粘贴保护、链接确认） |
| Dock 角标和跳动、系统通知 | 角标规则（`attention.rs`） |
| Settings 窗口（SwiftUI），经 Rust 读写配置 | 配置的读写、校验、热重载、主题、import |
| 剪贴板读写、打开 URL、在 Finder 中显示、用文本编辑器打开 | 剪贴板策略（OSC 52）、链接识别和安全判断（`app.rs:3935-4133`） |
| 第 4 阶段起：tab 栏和侧栏控件 | tab 模型和状态推送 |

### 2.2 crate 切分（提案）

```
kelp-core  kelp-render  kelp-term  kelp-vt  kelp-agents  kelp-ipc  kelp-import
     ▲
kelp-appcore（新，lib，不依赖 winit 和 kelp-platform 的 AppKit 部分）
  ├ 从 kelp-app 搬过来的纯模块
  ├ Session：从 app.rs 拆出来，接收中立的输入事件，经 trait Host 发出效果
  ├ 主线程消息队列加 Waker（代替 EventLoopProxy），tick(now) -> Option<Instant>
  └ 菜单和 UI 的 spec 类型（从 kelp-platform 的 menu.rs、window.rs 挪进来）
     ▲                                   ▲
kelp-app（bin，winit 前端，保留原名）    kelp-ffi（staticlib + rlib，C ABI，手写的 include/kelp.h）
  main.rs、ApplicationHandler 适配、         ▲
  keymap::from_winit、Host 的 winit 实现、  macos/（Swift 工程：AppDelegate、TerminalView、
  过渡期在 macOS 上继续用 kelp-platform    NSTextInputClient、菜单、提示框、Dock、Settings）
```

- **为什么 winit 前端保留 `kelp-app` 这个名字**：用户每天在用 `cargo run -p kelp-app --release`，第 0–5 阶段它就是日常入口。
- **`kelp-appcore` 这个名字**：`kelp-shell` 已经被 `docs/design/kelp-shell.md`（窗口外壳）用掉了，所以起名 `kelp-appcore`。由 orchestrator 定。
- **kelp-platform**：
  - 第 6 阶段之后，macOS 部分（AppKit 补丁）随 winit 的 macOS 路径一起删掉；
  - spec 类型提前挪进 `kelp-appcore`；
  - `open_in_text_editor` 是纯 Rust，也挪过去。
- **kelp-settings-ui**（spike）：第 5 阶段把它的 Swift 代码并进 macOS 工程，这个 crate 随后删掉。在 B 下由 Swift 拥有窗口，不再需要 Rust 去开 Swift 窗口。

### 2.3 kelp-app 现有文件的归属

【事实】只有 5 个文件 import winit：`app.rs`、`main.rs`、`keymap.rs`、`commands.rs`、`mouse.rs`。其中 commands.rs 和 mouse.rs 只把 winit 类型当数据用。

| 文件（行数） | 归属 | 要做的改动 |
|---|---|---|
| pane（2576）、tabbar（1469）、config（1418）、shell_integration（897）、chrome（641）、bin_dir（558）、themes（467）、reload（438）、tabdrag（364）、scrollbar（329）、sanitize（305）、ipc（281）、attention（280）、tabs（251）、blink（244）、closing（241）、context_menu（228）、gpu_loss（162）、status（149）、probe（97）、fake_core（135，测试）、test_util（65，测试） | appcore | 原样搬过去。`shell_integration` 的开发回退路径用了 `CARGO_MANIFEST_DIR`（`shell_integration.rs:46`），`shell-integration/zsh/` 目录要一起搬 |
| commands（1088） | appcore | `Chord` 里的 winit `Key` 和 `ModifiersState` 换成中立类型（`kelp_core` 的 Key 和 Mods） |
| mouse（912） | appcore | `MouseScrollDelta` 和 `PhysicalPosition` 换成自己定义的 `ScrollDelta{lines\|pixels, phase, momentum}` |
| keymap（409） | kelp-app（winit 前端） | `from_winit` 留在前端。左右 Option 和 US 布局字符这类规则，在 kelp-ffi 的 keycode 翻译里另外实现一份（§3.4） |
| main（91） | kelp-app | `core_factory` 挪进 appcore，kelp-ffi 也要用 |
| app.rs（5021） | 拆开，见下表 | |

**app.rs 逐块归属**：

| 行（9a450ce4） | 内容 | 去向 |
|---|---|---|
| 57–150 | `CoreFactory`、`render_config`、`UserEvent`、`PendingPaste` | appcore。`UserEvent` 改成 appcore 内部的 `MainMsg` |
| 152–208 | `ProxySink`、`ProxyListener`（靠 `EventLoopProxy` 回主线程） | appcore，换成 `MainQueue` 加 `Waker`。`SessionList` 的同步回复（`recv_timeout(1s)`）保留 |
| 210–334 | `WindowState`、`App` 字段 | 拆开。窗口句柄、proxy、menu_bar、dock_badge 缓存、tooltip 和 ime_area 缓存归前端；输入状态（modifiers、pointer、focused、occluded、scale、held_keys）由前端推送、由 core 保存；渲染、布局、会话字段归 appcore |
| 336–359 | `MenuState` 快照（validateMenuItem 时 App 正被借用） | appcore 提供 `command_enabled(id)`。【推断】效果改成借用释放后再派发（§3.3）以后，就不需要快照了 |
| 431–552 | `create_window` | 前端负责建窗口和 IME 选项；`Renderer` 的创建和 chrome 初始值进 appcore 的 `Session::attach_window(surface_target, size, scale)` |
| 555–1095 | grid、tab、关闭、主题、标题、命令派发、Settings | appcore。`event_loop.exit()` 改成 `Host::quit()`；`window.set_title`、`set_fullscreen` 改成 Host 效果；`confirm_modal` 改成异步请求 |
| 955–975 | `cancel_composition`（`discard_marked_text` 加开关 IME，规避 winit 的问题） | 前端。appcore 发 `IME_CANCEL` 效果 |
| 1098–1386 | 热重载、字体、字号、菜单快照、Dock | appcore；`sync_attention` 的推送改成效果 |
| 1388–1560 | 滚动、剪贴板、粘贴确认、OSC 52 | appcore；剪贴板读写和 sheet 走 Host |
| 1562–1665 | `handle_key`、`handle_ime` | appcore 接收中立的 `KeyInput` 和 `ImeInput`。winit 专用的 `ime_suppressed` 留在前端 |
| 1667–1794 | `render`、`paint`（包括 `set_ime_cursor_area`） | appcore 的 `Session::frame(win)`；IME 矩形改成效果 |
| 1796–2544 | tab 栏模型、悬停、链接、点击、网格鼠标、滚动条、自动滚动、拖 tab | appcore（坐标统一用物理像素，由前端换算） |
| 1946–1981 | `update_tooltip` | 内容在 appcore 算，用 `SET_TOOLTIP` 效果交给前端 |
| 1984–2062 | `chrome_input`、`relayout`、`titlebar_press` | 几何改成由前端推送（`set_titlebar`）；`titlebar_press` 归前端（Swift 第 4 阶段改原生后就不再需要） |
| 2547–2742 | 右键菜单、改名 sheet、关闭和退出确认 | 内容和执行在 appcore；弹出、sheet 走异步效果 |
| 2745–2793 | `redraw`、GPU 丢失提示 | appcore 加效果 |
| 2796–3148 | `impl ApplicationHandler` | 前端。`about_to_wait` 里的逻辑整体挪进 `Session::tick(now)`，返回下次唤醒时间；`window_event` 的每个分支翻译成 `Session` 的方法 |
| 3150–4133 | 自由函数 | 大多进 appcore。`show_notice`、`show_alert`、`core_button`、`wait_until`、`chrome_input`、`titlebar`、`to_winit`、`set_window_background` 留在前端 |
| 4135–5021 | 37 个测试 | 进 appcore。3 个用到 winit 类型的测试（`:4697`、`:4805`、`:4883`）改用中立类型 |

### 2.4 最难解耦的几处（【推断】，排进第 0 阶段先做）

1. **回到主线程的投递**：七类后台线程都靠 `EventLoopProxy` 回主线程，包括 PTY、IPC、notify、prober、渲染 waker、字体提示，以及 sheet、菜单、terminate 的回调。要换成 appcore 自己的队列，由宿主提供 `wake()`。
2. **嵌套 run loop 带来的重入**：
   - `confirm()` 用 `runModal`，在 App 被借用时跑嵌套 run loop。用到它的有关 tab、关多个 tab、退出、打开链接（`app.rs:3524`、`:4109`）。
   - `validateMenuItem` 随时会回调。
   - 第 0 阶段先把 `confirm` 全部改成异步请求加结果回调。`confirm_sheet` 和 terminate 已经是这种形态。
3. **按键模型**：`HeldKeys` 以 winit 的 `PhysicalKey` 为键，`commands::Chord` 和 `closes_exited_tab` 写在 winit 的类型上。要先定中立的 `KeyInput`（§3.4）。
4. **帧调度**：`about_to_wait`、`new_events`、`ControlFlow::WaitUntil` 要换成 `tick() -> Option<Instant>` 加 `frame()`。Resized 时要在同一个 CA 事务里同步画一帧（`app.rs:3106-3121`）。
5. **几何从拉取改成推送**：`chrome_input` 现在每轮都从 ns_view 拉标题栏几何（`app.rs:3756-3797`），要改成前端在窗口和全屏通知里推送。

## 3. C ABI 提案

参照 Ghostty 的 `include/ghostty.h` 和 `src/apprt/embedded.zig`（MIT，只借鉴设计，不拷代码）。Ghostty 的头文件是手写的，1287 行、92 个函数、70 种 action。下面是 Kelp 版本的骨架，函数名都带 `kelp_` 前缀。

### 3.1 句柄和生命周期

```c
typedef struct kelp_app_s    *kelp_app_t;     // 一个进程一个
typedef struct kelp_window_s *kelp_window_t;  // 一个 NSWindow / NSView / wgpu surface 一个

uint32_t       kelp_abi_version(void);               // Swift 启动时比对头文件里的 KELP_ABI_VERSION
kelp_app_t     kelp_app_new(const kelp_host_s *host, void *app_ud, const char *argv_json);
void           kelp_app_free(kelp_app_t);            // 先释放全部 window，否则 abort
kelp_window_t  kelp_window_new(kelp_app_t, const kelp_window_config_s *cfg, void *win_ud);
void           kelp_window_free(kelp_window_t);      // 同步释放；返回后不会再有带这个 win_ud 的回调
void          *kelp_window_userdata(kelp_window_t);
```

- **粒度是窗口，不是 pane**【推断】：
  - Ghostty 一个 surface 对应一个 NSView，tab 和 split 交给 Swift 管。Kelp 的 tab 和 pane 模型在 Rust 里，并且自绘网格。
  - 所以一个窗口只对应一个 view 和一个 surface，pane 不暴露给 Swift。
  - 例外：IME 的 `firstRect` 和无障碍要按活动 pane 换算，由 Rust 回答。
- **`kelp_window_config_s`**：
  - `surface_kind` 加指针：`NSVIEW`（第 1 阶段用，wgpu 自己挂一个 CAMetalLayer 子 layer，和现在一样）或 `CA_METAL_LAYER`（view 的 backing layer）；
  - 初始尺寸（点）和 scale；
  - 要恢复的 tab 列表（预留）。
- **释放顺序**：
  - Swift 的 window controller 在 `windowWillClose` 里同步调 `kelp_window_free`；
  - 进程退出时，先释放全部 window，再调 `kelp_app_free`。
  - 不照搬 Ghostty 的 `Task.detached` 延后释放：那样 userdata 会悬空一段时间。
- **关窗**：
  - Rust 判定要关（最后一个 tab 退出）时，发 `CLOSE_WINDOW` 效果；
  - Swift 收到后关窗，再调 `kelp_window_free`。

### 3.2 线程规则

- **主线程上的调用**：除了 `kelp_abi_version`，所有 `kelp_*` 都必须在主线程调。Rust 侧用 `pthread_main_np` 断言，debug 构建 panic，release 构建打日志后直接返回。spike 已经这么做。
- **回调的线程**：
  - `host.wakeup(app_ud)` 可以从**任意线程**调，其余回调都在主线程、在某个 `kelp_*` 调用的末尾触发。
  - 后台线程（PTY、IPC、notify、prober、字体提示）只往 appcore 的 MainQueue 推消息，然后调 `wakeup`。
  - Rust 用一个原子标志合并 wakeup：上一次还没被 tick 消费时不再调。这一点不照搬 Ghostty，它每次都投一个 `main.async`。
- **Swift 收到 wakeup 之后**：用 `CFRunLoopSource` 加 `CFRunLoopWakeUp`（或 `DispatchQueue.main.async`），在主线程调 `kelp_app_tick(app, &next_deadline)`。
  - tick 依次处理 MainQueue、计时器（闪烁、agent、去抖、自动滚动）、待生效的网格变化；
  - 返回下次要醒来的时间，Swift 用一个 `CFRunLoopTimer` 定时。
  - 这一步替代 winit 的 `about_to_wait` 加 `WaitUntil`。
- **run loop mode**【推断】：
  - tick 和帧回调要注册在 common modes 里，这样菜单打开时、live resize 时、sheet 弹出时仍然能跑；
  - winit 的 observer 也注册在 common modes。

### 3.3 效果派发和重入

- **规则**：
  - Rust 在 `&mut Session` 借用期间产生的所有效果，先放进队列；
  - 每个 `kelp_*` 调用在释放借用之后，依次调 `host.effect(app_ud, win_ud, const kelp_effect_s*)`；
  - Swift 在效果回调里可以同步调回 `kelp_*`。这时 Rust 没有被借用，不会冲突。
- **兜底**【推断】：如果 Swift 在 Rust 正借用时又调进来（比如 AppKit 在 Rust 调用栈里同步回调），Rust 检测到会话正忙，就把这次调用排队，等外层返回后再执行；查询类调用（`command_enabled`）读快照。这是兜底，正常路径用不到。
- **不再用 `runModal`**：所有确认都改成"请求 id + 结果回调"。
  - Rust 发 `SHOW_DIALOG{id, kind, ...}`；
  - Swift 用 sheet 显示，用户选完后调 `kelp_dialog_result(win, id, button, text)`。
  - 退出确认也走这条路：`applicationShouldTerminate` 返回 `.terminateLater`，Rust 用 `REPLY_TERMINATE{ok}` 效果回复。

### 3.4 输入

```c
typedef struct {
    uint8_t     action;              // KELP_PRESS / KELP_RELEASE / KELP_REPEAT
    uint32_t    mods;                // shift ctrl alt cmd caps + 左右位（KELP_MOD_*_RIGHT）
    uint32_t    consumed_mods;       // 参与产生 text 的修饰键
    uint16_t    keycode;             // macOS 原生 keyCode（NSEvent.keyCode）
    const char *text;                // UTF-8，调用期间有效，可为 NULL
    uint32_t    unshifted_codepoint; // characters(byApplyingModifiers: []) 的第一个标量
    bool        composing;           // 处于组字中或刚结束组字
} kelp_key_s;

bool kelp_window_key(kelp_window_t, const kelp_key_s *);           // 返回是否被消费
bool kelp_window_key_is_binding(kelp_window_t, const kelp_key_s *); // performKeyEquivalent 用
void kelp_window_ime_preedit(kelp_window_t, const char *text, uint32_t cur_start, uint32_t cur_end); // text 为空表示清空
void kelp_window_ime_commit(kelp_window_t, const char *text);
bool kelp_window_ime_rect(kelp_window_t, double *x, double *y, double *w, double *h); // 点，左上原点
void kelp_window_mouse_button(kelp_window_t, uint8_t state, uint8_t button, uint32_t mods,
                              double x, double y, uint8_t click_count);              // 点，左上原点
void kelp_window_mouse_move(kelp_window_t, double x, double y, uint32_t mods);
void kelp_window_mouse_exit(kelp_window_t);
void kelp_window_scroll(kelp_window_t, double dx, double dy, uint8_t flags /* precise */,
                        uint8_t phase, uint8_t momentum_phase, uint32_t mods);
void kelp_window_resize(kelp_window_t, double w_pt, double h_pt, double scale);
void kelp_window_set_focus(kelp_window_t, bool);
void kelp_window_set_occluded(kelp_window_t, bool);
void kelp_window_set_titlebar(kelp_window_t, const kelp_titlebar_s *); // 高度、红绿灯矩形、是否全屏
void kelp_window_set_appearance(kelp_window_t, bool dark);
void kelp_window_drop(kelp_window_t, const char *text, bool is_paths);
```

- **按键**：
  - 照 Ghostty 传原生 keycode，由 Rust 用一张表映射到中立的物理键。macOS 的 keyCode 约 110 个，用 HIToolbox `Events.h` 里的常量手写，不拷 Chromium 的表。
  - `HeldKeys` 改为以 keycode 为键。
  - 左 Option 当 Alt、右 Option 出字符的规则，由 Swift 算出 `consumed_mods`，Rust 再按配置判断。
- **输入法**：commit 单独一个函数，不像 Ghostty 那样当作 keycode=0 的按键。Kelp 现在本来就把 `Ime::Commit` 和按键分开处理（`app.rs:1626-1665`）。
- **Swift 的 keyDown 流程**：照 Ghostty `SurfaceView_AppKit.swift:1101-1270` 的结构，并照它注释里的坑处理：
  - mods 不变时复用原 NSEvent（否则韩文输入会坏）；
  - 用 `performKeyEquivalent` 配合 `key_is_binding` 区分菜单快捷键和终端输入；
  - Cmd 组合键的 keyUp 用本地监视器补；
  - 关掉 `ApplePressAndHoldEnabled`；
  - 组字期间吞掉 C0 控制字符。
- **坐标**：鼠标坐标用点，原点在左上，由 Rust 乘 scale；丢掉不到 1 像素的移动。这两点照 Ghostty。
- **滚动**：
  - `phase` 和 `momentum_phase` 直接取自 NSEvent；
  - `precise` 对应 `hasPreciseScrollingDeltas`；
  - Rust 的 `mouse.rs` 按像素累计的逻辑不变。

### 3.5 渲染触发和 layer

```c
// 返回 true 表示还要下一帧（有动画或者帧没画完）；target_ts 是 display link 给的目标显示时间（秒）
bool kelp_window_frame(kelp_window_t, double target_ts);
```

- **触发**：
  - Rust 内容变脏时发 `REQUEST_FRAME`；
  - Swift 恢复 display link（第 1 阶段则是下一轮 run loop），在回调里调 `kelp_window_frame`；
  - 返回 false 时 Swift 暂停 display link。
  - 也就是说，是否需要画帧由 Rust 决定，什么时候画由 Swift 的 display link 决定。
- **resize**：
  - Swift 在 `setFrameSize:` 或 `layout` 里调 `kelp_window_resize`，再在同一个调用栈里调 `kelp_window_frame`；
  - 这样新帧和窗口尺寸变化落在同一个 CA 事务里，和现在 `Resized` 的处理一样；
  - `presentsWithTransaction` 的切换逻辑留在 kelp-render 里不变。
- **wgpu 怎么拿到 layer**：
  - 【事实】wgpu 30 有两个入口：
    - `SurfaceTargetUnsafe::CoreAnimationLayer(ptr)` 直接用调用方给的 CAMetalLayer（wgpu-hal `metal/surface.rs:46-49`）；
    - `RawHandle(AppKitWindowHandle{ns_view})`：如果 view 的根 layer 是 CAMetalLayer 就直接用它，否则插一个子 layer，并用 KVO 跟踪父 layer 的 bounds 和 `contentsScale`（raw-window-metal `lib.rs:344-427`）。
  - 第 1 阶段传 NSView。这和现在 winit 下的路径相同（子 layer 加 KVO），`gpu/layer.rs` 不用改。
  - 第 1 阶段之后，Swift 的 view 在 `makeBackingLayer` 里返回 CAMetalLayer，改传 layer 指针。届时 `contentsScale` 由 Swift 在 `viewDidChangeBackingProperties` 里设置；这一步和 display link 一起做（§6 验证 1）。
  - `Renderer` 要新增一个构造函数，接受 `SurfaceTargetUnsafe`。现在只接受 `impl Into<SurfaceTarget<'static>>`（`renderer.rs:204-215`）。
- **不照搬 Ghostty 的渲染线程模型**：每个 surface 一个渲染线程、IOSurface 跨线程交换、`draw_mutex`，这些都是为渲染离开主线程服务的。Kelp 在主线程渲染，用不上。

### 3.6 Rust 到 Swift：host 回调和效果

```c
typedef struct {
    void (*wakeup)(void *app_ud);                                              // 任意线程
    bool (*effect)(void *app_ud, void *win_ud, const kelp_effect_s *effect);  // 主线程，返回是否处理
} kelp_host_s;
```

- 只有两个函数指针。其余都是 `kelp_effect_s{tag, union}`，和 Ghostty 的 `action_cb` 一样。
- 枚举值只追加、不重排，用测试比对 Rust 和 C 两边的定义。
- 效果里的指针只在这次回调里有效。

| 类别 | 效果（tag） | 数据 | Swift 不处理时的兜底 |
|---|---|---|---|
| 帧 | `REQUEST_FRAME` | — | 无（必须处理） |
| 窗口 | `SET_TITLE`、`SET_MIN_SIZE`、`TOGGLE_FULLSCREEN`、`SET_BACKGROUND`、`CLOSE_WINDOW`、`NEW_WINDOW`（预留） | 字符串、尺寸、颜色 | — |
| tab（第 4 阶段） | `TABS_CHANGED` | tab 列表快照：id、标题、状态、活动 tab、顺序（JSON） | Rust 继续自绘 tab 栏 |
| 输入和指针 | `SET_CURSOR_SHAPE`、`SET_IME_RECT`、`IME_CANCEL`、`SET_TOOLTIP` | | |
| 提示框 | `SHOW_DIALOG` | id、类型（confirm、notice、text_input）、文案、按钮（JSON） | 当作取消 |
| 菜单 | `POPUP_MENU`（id、位置、项）、`MENU_STATE_CHANGED`（Swift 下次 validate 时重新查询） | JSON | — |
| 剪贴板 | `CLIPBOARD_WRITE`（文字）、`CLIPBOARD_READ`（请求 id，Swift 用 `kelp_clipboard_result` 回复） | | 读失败当空 |
| 外部 | `OPEN_URL`、`REVEAL_FILE`、`OPEN_TEXT_EDITOR` | 路径或 URL | Rust 自己 spawn `open` |
| Dock 和通知 | `DOCK_BADGE`、`REQUEST_ATTENTION`、`BELL`、`NOTIFY`（预留） | | |
| 退出 | `QUIT`（Rust 要求退出）、`REPLY_TERMINATE{ok}`（回复 `applicationShouldTerminate`） | | |

Swift 调进 Rust 的其他入口：

- `kelp_command(app, win, id)`：菜单项和右键菜单项被选中时调。
- `kelp_command_enabled(app, win, id)`：`validateMenuItem` 时调。
- `kelp_app_menu_spec(app) -> kelp_string_s`：菜单的 JSON，第 3 阶段用。
- `kelp_dialog_result`、`kelp_clipboard_result`。
- `kelp_app_should_terminate(app) -> NOW | CANCEL | LATER`。
- `kelp_config_*`：给 Settings 用，沿用 kelp-f6 已定的接口（Swift 经 Rust 回调读写配置，走现有的 reload 路径）。

### 3.7 字符串、内存、错误

- **传入参数**：一律只在调用期间有效，Rust 需要时自己拷贝。
- **Rust 分配、返回给 Swift 的字符串**：用 `kelp_string_s{ptr,len}`，Swift 用完调 `kelp_string_free`。
- **效果里的数据**：只在回调期间有效；Swift 要留着就先拷成 `String` 或 `Data`。
- **冷路径的结构化数据用 JSON**：菜单 spec、提示框、tab 快照、Settings 都属于这类，spike 已经是这种做法。热路径（按键、鼠标、帧）用 C 结构体。
- **错误**：构造函数失败返回 NULL，并经日志说明原因；其他函数失败返回 false 或打日志。不设计错误码，和 Ghostty 一样。

### 3.8 头文件：手写还是生成

| 方式 | 许可 | 结论 |
|---|---|---|
| 手写 `include/kelp.h`，加测试 | 无第三方 | **推荐** |
| cbindgen 0.29 | MPL-2.0 | 按规则要先问 orchestrator；不在 `deny.toml` 和 `about.toml` 的白名单里，做成 build-dependency 时 cargo-about 会失败 |
| uniffi | MPL-2.0 | 运行时 crate 会链进二进制，接口走序列化，偏重 |
| swift-bridge | MIT/Apache | 0.1.x，要接受它的类型模型和生成流程 |
| safer-ffi | MIT | 0.1.x，是运行时依赖，会改变 FFI 类型的写法 |
| diplomat | MIT/Apache | 没有 Swift 后端 |

推荐手写的理由：

- 第 1 阶段大约 30 个函数，全部做完约 50–60 个；Ghostty 92 个函数也是手写的。
- spike 也是手写，不增加依赖，不用审许可。

防止头文件和 Rust 签名不同步的办法：

- Rust 测试里给每个 `#[repr(C)]` 结构体加 `size_of`、`align_of`、`offset_of` 断言，数值写在头文件的注释里；
- 枚举值用测试和头文件里的常量比对（Ghostty 用 translate-c 做同样的事）；
- Swift 侧的单元测试用 `MemoryLayout` 再断言一次；
- `kelp_abi_version` 在启动时校验。

## 4. 构建

### 4.1 谁是顶层

| 方案 | 事实依据 | 结论 |
|---|---|---|
| (a) cargo 的 build.rs 调 swiftc，Rust 二进制是主程序 | spike 9c37bebb 已经跑通 | 不适合 B：入口和 AppDelegate 仍归 Rust/winit；没有资源编译、App Intents 元数据提取和 Swift 增量编译 |
| (b) Xcode 工程做顶层，Build Phase 调 cargo | Ghostty 的工程**不**在 Build Phase 里调 zig（`project.pbxproj` 唯一的脚本阶段是 swiftlint） | 不推荐在 Build Phase 里调 cargo：Xcode 的环境里找 PATH 和 rustup 容易出问题，也会把 cargo 的输出混进 Xcode 日志 |
| (b') SwiftPM（`swift build`） | 【实测】能链接 Rust staticlib，`swift test` 能跑 XCTest 和 swift-testing；**出不了 .app**，**不跑** App Intents 元数据提取 | 只适合跑 Swift 单元测试，不适合做出 app |
| (c) **脚本串起来：先 cargo，再 xcodebuild**（Ghostty 的做法：先 `zig build` 出库，再 `xcodebuild`） | `macos/AGENTS.md:4-11`，`build.nu` | **推荐** |

推荐流程：

```
scripts/macos-dev.sh [debug|release] [--run]
  1. MACOSX_DEPLOYMENT_TARGET=14.0 cargo build [--release] -p kelp-ffi -p kelp-cli
     → target/{debug,release}/libkelp_ffi.a、kelp
  2. xcodebuild -project macos/Kelp.xcodeproj -scheme Kelp -configuration {Debug,Release}
       KELP_RUST_LIB_DIR=$PWD/target/{debug,release} SYMROOT=$PWD/target/xcode
  3. --run：执行 target/xcode/{Debug,Release}/Kelp.app/Contents/MacOS/Kelp
```

- **Xcode 工程不调 cargo**：只按 `KELP_RUST_LIB_DIR` 链接 `libkelp_ffi.a`。
- **资源由 Copy Files 阶段放进 bundle**：`kelp-cli` 放到 `Contents/MacOS/kelp-cli`，`shell-integration/` 放到 `Contents/Resources/`。
  - 这样现有 `bin_dir.rs` 和 `shell_integration.rs` 按 `Contents/MacOS` 判断路径的逻辑不用改（【事实】`bin_dir.rs:163-178`、`shell_integration.rs:55-67`）。
- **工程文件格式**【推断】：pbxproj 不好 review、容易冲突。可选做法是用 XcodeGen（MIT）从 yaml 生成工程。它是构建期工具，要按规则问 orchestrator。v1 先手写一个最小工程，改动集中在 kelp-e2 一人手里。
- **workspace 根目录照常能跑**：`cargo build`、`cargo test`、`cargo clippy` 不涉及 Swift。
  - `kelp-ffi` 的 `crate-type = ["staticlib", "rlib"]`，rlib 供 Rust 测试用；
  - 第 5 阶段删掉 `kelp-settings-ui` 后，cargo 构建不再需要 swiftc。

### 4.2 Swift 侧的测试

- **单元测试**：放在 Xcode 工程的单元测试 target 里，用 `xcodebuild test` 跑，脚本是 `scripts/macos-test.sh`。
- **不开窗口的约束**：
  - 窗口只建不显示，activationPolicy 设成 Prohibited；
  - 用合成的 NSEvent 直接调自己的 view，不注入系统事件。这和 spike、keylat 的做法一样，符合 AGENTS.md。
- **测试链接什么**：链接真的 `libkelp_ffi.a`，用离屏 renderer，或者一个假的 surface。
- **按不到的 SwiftUI 控件**【事实】：SwiftUI 按钮在进程内按不到。spike 导出的测试入口会进 release 包，这是已知问题；按 `#if DEBUG` 收进测试构建。
- **不跑 Xcode UI 测试**：它要真实窗口和辅助功能权限，相关验证写成手动步骤交给用户。

### 4.3 spike（9c37bebb）的经验

- 【事实】**debug 构建 minos 11.0 时，`libswift_Concurrency` 被记成 `@rpath`**：
  - rustc 默认最低系统 11.0，链接器按 SDK 里的 `$ld$previous` 把它记成 `@rpath/libswift_Concurrency.dylib`，可执行文件没有 rpath 就启动不了。
  - spike 的办法是给 kelp-app 加 build.rs，加上 `-rpath /usr/lib/swift`。
  - 【实测，本次调研的小实验】设 `MACOSX_DEPLOYMENT_TARGET=14.0` 后变成绝对路径 `/usr/lib/swift/...`。
  - 方案 (c) 的链接由 Xcode 做，最低系统统一为 14.0，这个坑就不存在了。cargo 一侧也统一设 14.0，让 Rust 目标文件的版本一致。
- 【事实】**`cargo:rustc-link-arg` 不会传给下游 crate**：spike 里每个链接 Swift 代码的二进制都要自己写 build.rs 加 rpath。方案 (c) 下没有这个问题。
- 【事实】**不能把工具链的 `lib/swift/macosx` 加进搜索路径**：那里有给旧系统回退部署用的 dylib，install name 是 `@rpath`。
- 【事实】**cargo 不把 `MACOSX_DEPLOYMENT_TARGET` 算进重编判断**：打包脚本因此先 `cargo clean -p`（`package-macos.sh:26-28`）。用 staticlib 时 cargo 没有链接这一步，影响变小，但脚本里仍然统一设置。
- 【推断】**Rust 部分只能出一个 staticlib**：两个 staticlib 各带一份 std，同时链接会冲突。所以 Swift 只链接 `kelp-ffi`，其余 crate 都作为它的依赖进来。
- 【推断】**build.rs 里的 rerun-if-changed 列表要写全**：声明以后，漏写的 `.swift` 文件不会重编。方案 (c) 下 Swift 由 Xcode 编，这个问题也随之消失。
- 【事实】**模块缓存**：要指向构建目录，不要写到 `~/Library/Caches`。xcodebuild 的 `SYMROOT`、`OBJROOT` 也放进 `target/xcode`。

### 4.4 打包和签名

| 现在（`scripts/package-macos.sh`） | 改成 Swift 顶层后 |
|---|---|
| `MACOSX_DEPLOYMENT_TARGET=14.0 cargo build --release -p kelp-app -p kelp-cli` | `cargo build --release -p kelp-ffi -p kelp-cli`，然后 `xcodebuild -configuration Release` |
| `kelp-app` 改名为 `Contents/MacOS/Kelp` | 由 Xcode 产出 `Kelp`（`PRODUCT_NAME=Kelp`） |
| 手写 Info.plist（bundle id `com.hjdmlabs.kelp`、版本号取自 `cargo pkgid`） | 交给 Xcode 的 Info.plist 和 build settings；版本号由脚本作为参数传给 xcodebuild（`MARKETING_VERSION`） |
| 图标用 `make-icon.py`、`sips`、`iconutil` 生成 | 保留脚本，产物放进工程；或者以后换成 `Assets.xcassets` |
| `cp -R shell-integration`、`kelp-cli` | Copy Files 阶段 |
| 第三方许可 HTML | 不变；cargo-about 对准 kelp-ffi 和 kelp-cli 的依赖图。Swift 代码是我们自己写的，不新增条目 |
| ad-hoc `codesign --sign -`，先签 kelp-cli 再签整个包，然后 `--verify --strict` | Xcode 设 `CODE_SIGN_IDENTITY=-`，kelp-cli 在 Copy Files 阶段勾选 "Code Sign On Copy"；脚本最后仍然跑 `codesign --verify --strict` |
| 用 mktemp、ditto、mv 原子替换 | 不变 |

以后上 Developer ID 和公证时，用 `xcodebuild archive` 加 `-exportArchive` 再加 `notarytool`。这是方案 (c) 选 Xcode 的一个理由。

### 4.5 开发者日常

- 【事实】现在是 `cargo run -p kelp-app --release`。
- 第 0–5 阶段：这个命令不变，仍然是 winit 前端，保证每天能用。Swift 外壳用 `scripts/macos-dev.sh release --run` 跑。
- 第 6 阶段切换默认入口后：
  - 日常改用 `scripts/macos-dev.sh release --run`；
  - `cargo run -p kelp-app` 仍然能编能跑，但在 macOS 上只是"通用 winit 前端"，不带 AppKit 补丁，用来给 Win/Linux 前端防腐。
- 【推断】Xcode 里调试：Xcode 能直接打开工程，在 Swift 和 Rust 两边打断点，前提是 Rust 带 DWARF 调试信息。【待验证】

## 5. 分阶段迁移

每个阶段结束时，main 上 `cargo run -p kelp-app --release` 都能日常使用。负责人是建议，由 orchestrator 定。工作量是一人周（【推断】）。

| 阶段 | 内容 | 验收 | 负责人建议 | 工作量 |
|---|---|---|---|---|
| **0 把核心从 winit 拆出来** | 新建 `kelp-appcore`，搬纯模块；从 app.rs 拆出 `Session`、`trait Host`、`MainQueue` 加 `Waker`、`tick()`、`frame()`；中立的 Key、Ime、Pointer、Scroll 类型；`confirm` 全部改成异步请求；kelp-app 变成 winit 前端，并实现 `Host` | 行为不变（用户手动走一遍 §6 的清单）；全部测试通过；`cargo tree -p kelp-appcore` 不含 winit（写成测试）；clippy 干净 | kelp-99（app），kelp-e2 配合 kelp-platform 调用点 | 2–3 周 |
| **1 Swift 外壳最小可用** | `kelp-ffi`（句柄、tick、wakeup、frame、resize、scale、focus、occlusion、ASCII 按键、鼠标、滚动、效果派发）；`include/kelp.h`；`macos/` 工程（AppDelegate、一个窗口、TerminalView 传 NSView 给 wgpu）；`scripts/macos-dev.sh`；选择入口靠脚本，cargo 默认仍是 winit | 一个窗口一个 tab 能打字、滚动、选区复制、改尺寸、切换 Retina 和外接屏、退出；`kelp_abi_version` 校验；Swift 单元测试在进程内合成 NSEvent 走通按键和 resize | kelp-e2（Swift 和工程），kelp-99（kelp-ffi），我（Renderer 接 `SurfaceTargetUnsafe`、resize 时同步画帧） | 2 周 |
| 1b display link（可以和 2、3 并行） | `NSView.displayLink` 驱动 `kelp_window_frame`；按需启停；view 改成 CAMetalLayer backing layer | 安静窗口测量：持续输出时打字的 handler 到 present 的时间、帧节拍、空闲时 0 帧；用户手动看 ProMotion | 我 | 1 周 |
| **2 输入法** | 完整的 NSTextInputClient（preedit、commit、`firstRect`、`selectedRange`、`attributedSubstring`）；keyDown 流程和 Ghostty 记下的坑；`performKeyEquivalent` 配合 `key_is_binding`；左右 Option；dead key | 进程内测试：没有组字的提交、组字后提交、普通键、控制字符；用户手动：拼音（含标点和鼠标点候选词）、日文、韩文、字符检视器、听写、dead key（`app-shell-architecture.md` §1.4 的清单） | kelp-e2，kelp-99 配合 | 1–1.5 周 |
| **3 菜单、提示框、Dock、退出** | 按 `kelp_app_menu_spec` 建 NSMenu，加 validate；右键菜单；sheet 形式的确认、提示、改名；Dock 角标和跳动；`applicationShouldTerminate`；tooltip、光标形状；Services 和最低限度的无障碍；剪贴板改用 NSPasteboard；拖放 | §5.1 清单里第 3 阶段的各项全部可用；进程内测试覆盖菜单快捷键匹配（照 `tests/macos_menu.rs`） | kelp-e2 | 1.5–2 周 |
| **4 tab 栏、标题栏、多窗口** | 原生 tab 栏和侧栏（§1.4），`TABS_CHANGED`；原生标题栏（删掉标题栏几何推送和拖动补丁）；全屏；Rust 侧支持多个窗口（现在只有一个窗口，`app.rs:2804`） | tab 状态图标、拖动排序、改名、溢出、左右侧栏都和现在一致；新建、关闭多个窗口；VoiceOver 能读 tab | kelp-e2（Swift），kelp-99（多窗口模型） | 3–4 周 |
| **5 Settings** | 把 kelp-settings-ui 的 Swift 代码并进工程，接 `kelp_config_*`；删掉 kelp-settings-ui crate | ⌘, 打开 Settings；修改后走 reload 路径生效；cargo 构建不再需要 swiftc | kelp-e2 | 0.5–1 周（不含 Settings 页面本身的功能） |
| **6 切换默认入口** | §5.1 清单全部通过；`package-macos.sh` 改成 Swift 顶层；删掉 kelp-platform 的 AppKit 部分和 kelp-app 的 macOS 补丁；文档和 AGENTS.md 的日常命令改掉 | 打包产物签名校验通过；用户用 Swift 版日常使用一周没有回退；Win/Linux 前端在 macOS 上仍能编译、能跑 | orchestrator 统筹，kelp-e2 负责打包 | 1 周 |

【推断】合计约 12–16 人周，其中第 4 阶段占的比例最大；如果 tab 栏先不做原生，第 4 阶段减到 1–2 周。kelp-7e（vt）基本不受影响。只有第 2 阶段要和 kelp-7e 确认一件事：IME 预编辑的渲染仍然走 kelp-render，确认不需要内核配合。

### 5.1 现有功能对照清单（迁完不能丢）

依据 main 9a450ce4 的 kelp-app 和 kelp-platform 逐项列出。"阶段"指它在 Swift 外壳里最晚哪个阶段可用。

| 功能 | 现状代码位置 | Swift 外壳下由谁做 | 阶段 |
|---|---|---|---|
| 按键编码，包括 kitty 协议的按下和松开配对 | `app.rs:1562-1624`，`HeldKeys` `:3667` | Rust（keycode 映射表）+ Swift keyDown/keyUp | 1 |
| 左 Option 当 Alt、右 Option 出字符 | `app.rs:454`，`keymap.rs:69-85` | Swift 算 `consumed_mods`，Rust 判断 | 2 |
| 子进程退出后按普通键关 tab | `app.rs:3729` | Rust | 1 |
| 快捷键分发、自动重复过滤、Esc 取消拖 tab | `commands.rs:531-568`，`app.rs:1585` | Rust + `performKeyEquivalent` | 1（Cmd 组合键在 3） |
| 输入法：预编辑、候选框位置、切 tab 或粘贴时取消组字 | `app.rs:955-975`、`:1626-1665`、`:1786-1793` | Swift NSTextInputClient + Rust | 2 |
| 选区：单击拖、双击、三击、Alt 块选、Shift 扩展、自动滚动 | `mouse.rs:257-269`，`app.rs:2447` | Rust | 1 |
| 鼠标上报，Shift 绕过 | `app.rs:2485` | Rust | 1 |
| 滚轮和触控板按像素累计、1007 模式转方向键、tab 栏滚动 | `mouse.rs:44`、`:87`，`app.rs:2113` | Rust + Swift 传相位 | 1 |
| 链接悬停、状态条显示 URI、⌘+点击打开（http、`file:` 在 Finder 显示、可疑链接先确认） | `app.rs:2151`、`:3947`、`:4090`，`status.rs` | Rust 判断，Swift 打开 | 1（确认框在 3） |
| 右键菜单：tab 上的 New、Duplicate、Rename、Close、Close others、Close to the right；网格上的 Open link、Copy link、Copy、Paste、Select all；Ctrl+点击 | `context_menu.rs:91-121`，`mouse.rs:138` | Rust 给内容，Swift 弹出 | 3 |
| tab 栏：位置 top/left/right、`sidebar_width`、状态图标、bypass 挂锁加 tooltip、× 在松开时才关、+、双击改名、溢出平移、失焦变色 | `tabbar.rs`、`chrome.rs`，`app.rs:1946`、`:2195`、`:2500` | 第 1–3 阶段 Rust 自绘；第 4 阶段改原生 | 1/4 |
| 拖动 tab 排序 | `tabdrag.rs` | 同上 | 1/4 |
| 透明标题栏、内容铺满、红绿灯让位、拖动区单击拖窗口、双击按系统设置缩放或最小化、拖 tab 时窗口不动 | `app.rs:441-460`、`:2047`，`macos/window.rs` | Swift（窗口样式在第 1 阶段；拖动和双击在第 4 阶段改原生之前由 Swift 照现在的逻辑实现） | 1/4 |
| 窗口背景色跟主题、最小尺寸跟字号、窗口标题跟活动 pane | `app.rs:3826`、`:2025`、`:981` | Rust 发效果 | 1 |
| 模态确认：关 tab、关多个、退出、打开链接 | `app.rs:3524`、`:4109` | 改成异步 sheet | 0（Rust 侧）/3 |
| sheet：粘贴确认、改名、配置问题提示、Nerd Font 提示、GPU 丢失、Settings 打不开 | `app.rs:1459`、`:2682`、`:3375-3390` | Swift sheet | 3 |
| Dock 角标、后台时跳一次 | `attention.rs`，`app.rs:1355-1386` | Rust 规则 + Swift | 3 |
| ⌘Q 和关窗时确认、关掉最后一个 tab 就退出、系统发起的退出（Dock、关机、注销）、退出时清理 socket、bin_dir、pane | `app.rs:1019`、`:3002`、`:720`、`:473`、`:2918` | Swift AppDelegate + Rust | 1（基本退出）/3（确认） |
| 原生全屏，全屏时菜单栏滑出不触发重排 | `app.rs:1055`，`chrome.rs:212` | Swift | 4（第 1 阶段先用 `toggleFullScreen:`） |
| 配置和主题热重载、问题提示去重、字体提示在后台算、系统明暗切换 | `app.rs:1098-1342`、`:926`，`reload.rs` | Rust；明暗由 Swift 推送 | 1 |
| 字号 ⌘=/-/0，多次调整合并成一次 | `app.rs:1324-1342` | Rust | 1 |
| GPU 丢失：闸门、只提示一次、终端照常运行 | `gpu_loss.rs`，`app.rs:2745-2793` | Rust + Swift notice | 1（提示在 3） |
| IPC、`KELP_SOCKET`、session.list 要 token | `ipc.rs`，`app.rs:617-623` | Rust | 1 |
| bin_dir：软链 kelp-cli、清理残留目录 | `bin_dir.rs` | Rust；工程要把 kelp-cli 放进 `Contents/MacOS` | 1 |
| shell integration（zsh 的 ZDOTDIR） | `shell_integration.rs` | Rust；工程要把资源放进 Resources | 1 |
| agent 状态：hook、OSC 7501、进程探测 | `app.rs:779-870`，`probe.rs` | Rust | 1 |
| 浮层滚动条 | `scrollbar.rs`，`app.rs:2305-2389` | Rust | 1 |
| 光标闪烁、SGR 5 文字闪烁 | `blink.rs` | Rust（计时器经 tick） | 1 |
| 剪贴板、OSC 52 允许写拒绝读、有风险的粘贴先确认 | `app.rs:1395-1547` | Rust 策略 + Swift NSPasteboard | 1（写和读）/3（确认 sheet） |
| 菜单栏：Kelp、Shell、Edit、View、Window 各项及快捷键（`commands.rs:188-480`），系统项（About、Services、Hide、Show all、Minimize、Zoom、Bring all to front、窗口列表） | `commands.rs`，`macos/menu.rs` | Rust spec + Swift NSMenu | 3（第 1 阶段先建一个只有 Quit 和 Edit 的最小菜单） |
| ⌘,：写模板后用文本编辑器打开 | `app.rs:1070-1095` | 第 1–4 阶段照旧；第 5 阶段换成 Settings 窗口 | 3/5 |
| Services 和无障碍 | 【事实】现在没有接上（`extend_view` 没有调用点） | Swift view | 3（新增） |
| 非 macOS 平台降级（confirm 直接放行、没有右键菜单等） | `app.rs:3529`、`:1487` | winit 前端保持不变 | — |

## 6. 风险和要先做的小验证

| # | 验证 | 方法 | 什么时候做 |
|---|---|---|---|
| 1 | wgpu 在 Swift 给的 view 或 layer 上建 surface | Swift 测试 target 里建隐藏窗口加自己的 NSView，分别传 NSView 和 CAMetalLayer 给 `kelp_window_new`，configure 后取 texture。**注意**：wgpu 取 drawable 前会检查窗口是否被遮挡，被遮挡时返回 `Occluded`（【事实】wgpu-hal `metal/surface.rs:347-381`），隐藏窗口很可能拿不到 drawable。所以自动测试只验证到 configure，present 交给用户手动跑一次 | 第 1 阶段开工前，0.5 天 |
| 2 | display link 驱动 wgpu present 的帧时序 | 用 `NSView.displayLink` 驱动；记录 `target_ts`、handler 到 present 返回的时间；用 `as_hal` 在 drawable 上挂 `addPresentedHandler`（【待验证】能不能拿到）。需要可见窗口，交给用户手动跑，或者放进安静窗口 | 1b |
| 3 | 嵌套 run loop 里的重入 | 进程内测试：在效果回调里同步调回 `kelp_*`；在 `validateMenuItem` 里查询；sheet 和菜单跟踪期间来 wakeup | 第 1 阶段，随 ffi 一起写 |
| 4 | 头文件和 Rust 签名不同步 | §3.8 的布局断言和枚举比对 | 第 1 阶段 |
| 5 | 只能有一个 staticlib | 链接时检查 `libkelp_ffi.a` 外没有别的 Rust staticlib。删掉 kelp-settings-ui 之前，两者不能同时链进 Swift app | 第 1 阶段 |
| 6 | 启动时间和内存 | 最小的 Swift 外壳对比现在的 winit 外壳：冷启动到第一帧、phys_footprint（`app-shell-architecture.md` §4 第 4、5 项） | 安静窗口 |
| 7 | 第 0 阶段拆分有没有带来行为回归 | appcore 的单元测试加用户手动走 §5.1 清单（只看 winit 前端） | 第 0 阶段结束时 |
| 8 | Win/Linux 前端烂掉 | 第 6 阶段之后，kelp-app 在 macOS 上仍要能编能跑，并且有测试 | 持续 |
| 9 | 原生 tab 栏和 Metal 内容在 resize 时对不齐 | 用户手动拖窗口观察 | 第 4 阶段 |
| 10 | App Intents 元数据 | 【事实】xcodebuild 会自动跑提取，方案 (c) 用的就是 xcodebuild，所以没问题。真的要做快捷指令时，再用实机验证一次 | 以后 |
| 11 | Xcode 版本差异 | 【事实】本机是 Xcode 27.1、Swift 6.4、SDK MacOSX27.0。Swift 语言模式先用 5，切到 6 时，严格并发检查会要求改一些代码（子代理实验里 `static var` 报错） | 第 1 阶段定下来 |
| 12 | 输入法回归 | 第 2 阶段的进程内测试，加用户手动清单 | 第 2 阶段 |

【推断】最大的风险不在技术上，而在第 0 阶段：app.rs 有 5021 行，要在不影响日常使用的前提下拆开，同时 kelp-99 手上还有功能开发。建议第 0 阶段期间冻结 app.rs 上的大功能，或者按 §2.3 的顺序一块一块拆，每块单独合进 main。

## 7. 已定

2026-10-21 由 orchestrator（kelp-f6）定，用户可以推翻。

1. **crate 名**：`kelp-appcore`、`kelp-ffi`，照 §2.2 的提案。
2. **头文件**：手写 `include/kelp.h`，加布局断言和枚举比对测试（§3.8）。不用 cbindgen 和 uniffi。
3. **Xcode 工程**：先不用 XcodeGen，手写一个最小的 pbxproj，只由 kelp-e2 改。合并冲突真成问题时再评估。
4. **负责人**：
   - 第 0 阶段：kelp-99 主导，kelp-e2 配合；
   - 第 1 阶段：kelp-e2 负责 Swift 和工程，kelp-99 负责 kelp-ffi，kelp-b1 负责 Renderer 接受 `SurfaceTargetUnsafe` 和 resize 时同步画帧；
   - 1b：kelp-b1；
   - 第 2 阶段：kelp-e2、kelp-99；
   - 第 3 阶段：kelp-e2；
   - 第 4 阶段：kelp-e2、kelp-99；
   - 第 5 阶段：kelp-e2；
   - 第 6 阶段：orchestrator 统筹，kelp-e2 负责打包。
5. **第 4 阶段的 tab 栏和侧栏做原生**（§1.4）。
6. **中立输入类型**（Key、Mods、ScrollDelta 等）：
   - 如果放进 kelp-core，由 kelp-99 起草，orchestrator 批准后再合；
   - 如果放进 kelp-appcore，由 kelp-99 自己定。
7. **第 0 阶段开工前**，先把手上碰 app.rs 的分支都合掉：ime-fix 加 view-ext、problem-notices、pty-fds、pty-hangup、swift-spike。第 0 阶段期间，其他人改 app.rs 都要先经过 kelp-99。
8. **Swift 语言模式**：先用 5。
9. **渲染**：
   - v1 保留 wgpu，做 §1.1 列的三件原生化小事：display link、上屏时刻、着色器越界检查；
   - 改用直接 Metal 的触发条件照 §1.1；
   - 第 6 阶段的验收保留"用户用 Swift 版日常使用一周没有回退"这一条。
