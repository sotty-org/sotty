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
  - Rust 调 Swift 只有两种：通知一律是效果，排进队列，在借用释放后由前端派发，派发时可以调回 `kelp_*`；带返回值的走同步查询（剪贴板读），查询里禁止调回 `kelp_*`（§3.3）。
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
- 两次测量：
  - 上午：负载约 10，接电源，每个场景 1 遍（`results/2026-10-21-{line,full}.*`）；
  - 安静窗口（15:32）：负载约 2，接电源，每个场景 3 遍取中位数（`results/2026-10-21-quiet-*`，每遍开跑前的 `ps` 也存了）。安静窗口里其他会话都停了，但用户在用机器：WindowServer 一直占 11–42%，浏览器约 30%。

【实测】每帧的 CPU 时间（µs/帧）。安静窗口一列是 3 遍的中位数，括号里是 3 遍各自的值：

| 场景 | 测量 | kelp-render 自己的 CPU | wgpu（前端、core、hal 合计） | Metal 驱动（AGX/Metal/IOGPU） | GPU 等待（gpu_wait_p50） |
|---|---|---|---|---|---|
| `line`（每帧改一行，接近打字） | 上午 | 约 20 | 约 60（不算 poll 约 45） | 约 95 | 1338 µs |
| | 安静窗口 | 11（8、11、13） | 18（18、18、23）；不算 poll 13（10、13、14） | 29（29、21、31） | 1183–1205 µs |
| `full`（每帧整屏重建） | 上午 | 约 750（几乎全在 `PaneView::build_row`，即建实例） | 约 90（不算 poll 约 65） | 约 115 | 1440 µs |
| | 安静窗口 | 357（343、357、360） | 26（12、26、31） | 22（20、22、38） | 1230–1257 µs |

- 安静窗口里 `full` 的第 3 遍明显受了干扰：开跑时 WindowServer 占 42%，这一遍只画了 1279 帧（另两遍 1762、1660），帧 p99 7.9 ms（另两遍约 5.8 ms），Metal 那一项 38 µs 也偏高。中位数不受它影响。
- 两次差得多：安静窗口里每一项都只有上午的 1/4 到 1/2。【推断】主要是负载造成的，负载高时同样的工作要花更多 CPU 时间（频率、缓存、抢核）。依据是两次的渲染代码基本相同：上午的二进制是在基于 main 9a450ce4 的 swift-eval worktree 里编的，它已经包含两个 build 优化（6f072cd0、a9805314）；这次是 04183a20，渲染路径和 9a450ce4 一样。
- 下面的推断都按上午的数字写，结论不变；按安静窗口的数字，wgpu 那部分更小。

- **wgpu 每帧花在哪**【实测】：`present`（编码加提交）约 40–55 µs，其余在 `pane` 和 `begin_frame` 里，各几 µs。
- **build+upload 的口径**【事实】：此前报的"5K 场景 build+upload 0.34 ms"属于上表 kelp-render 那一列（`full` 场景），wgpu 只占其中几 µs。
- **frame p50 的构成**【推断】：此前报的 frame p50 1.8 ms，主要是 GPU 时间（gpu_wait 1.2–1.4 ms），不是 wgpu 在 CPU 上的开销。
- **直接用 Metal 能省多少**【推断】：大约就是 wgpu 那一列，也就是每帧 45–90 µs（安静窗口里 13–26 µs）。Metal 驱动那一列换成直接用 Metal 也还在，命令少了可能略降。
  - 在 120 Hz 一帧 8.3 ms 里，这部分不到 1%。
  - 在打字回显延迟里约 0.05–0.09 ms。端到端约 2 ms，外加一次 vsync 和一次合成，这点差别用户感觉不到。
- **GPU 侧**：
  - 着色器同样的工作量，wgpu 和直接用 Metal 的 GPU 时间应该一样【推断】。
  - naga 把 WGSL 翻成 MSL 时会加越界检查，wgpu 30 有 `Device::create_shader_module_trusted` 可以关掉（【事实】`wgpu-30.0.1/src/api/device.rs:181`）。
  - 【事实】对比生成的 MSL：检查只出现在 grid 和 ui 着色器的纹理读（`atlas.read` 多了 `min` 和尺寸查询）和 `row_y` 的一次下标；image 着色器完全一样。
  - 【实测】安静窗口 A/B（14:53，接电源，负载 2.7–4.8）：grid 和 ui 改用 unchecked，和原版按 ABBA 交替 8 轮，400×120、4800×2880。同一轮配对差的中位数：`line` 的 gpu_wait p50 +0.004 ms（1.191 → 1.195），`full` 的 gpu_wait p50 +0.004 ms（1.223 → 1.227）、frame p50 +0.007 ms。关掉检查没有可测的收益，差值在 0.5% 以内。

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

**结论**：v1 保留 wgpu，同时做两件原生化的小事：

1. display link（§1.2）；
2. 用 `as_hal` 拿到 drawable，记录上屏时刻，用于延迟测量；

原来列的第三件"关掉着色器越界检查"不做：【实测】没有可测收益（见上面的 GPU 侧），orchestrator 已确认。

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
  - 1b（kelp-b1，dev/kelp-display-link）接上了 display link（`macos/KelpShell/FrameLink.swift`）。现在默认开，`defaults write <bundle id> KelpDisplayLink -bool NO` 或启动参数 `-KelpDisplayLink NO` 切回去。默认用哪条路**待定**，见 §1.2.1。
- **为什么用 `NSView.displayLink`，不用 CVDisplayLink**：
  - 【事实】SDK 的 `CVDisplayLink.h` 整段标了 `API_DEPRECATED(... macos(10.4, 15.0))`，替代品就是 `NSView`/`NSWindow`/`NSScreen` 的 `displayLink(target:selector:)`；
  - 【事实】CVDisplayLink 的回调在它自己的线程上，Kelp 在主线程画，还得再跳一次；`NSView.displayLink` 的回调直接在主 run loop 上；
  - 【事实】`NSView.h`：view 隐藏或者不在任何屏幕上时不回调，窗口被遮住、最小化时自然停；view 换屏时跟着换（"in-sync with the display the view is on"）；
  - 部署目标是 macOS 14.0，正好够用。
- **怎么启停**（`FrameLink`）：
  - 建好先暂停，加进主 run loop 的 common modes：live resize（eventTracking）、sheet 和退出确认（modalPanel）期间照样出帧（`FrameLinkTests` 用 `NSScreen.displayLink` 在这几个 mode 下实测，不开窗口）。
  - `REQUEST_FRAME` 时 resume；每个 vsync 调一次 `kelp_window_frame(win, targetTimestamp)`，返回 false 就暂停。
  - `kelp_window_frame` 里 Rust 可能派发效果，回调里又来 `REQUEST_FRAME`（resume）然后才返回 false：这次请求不能丢，所以只在"这一帧之后没人再要"时暂停（`testARequestDuringTheFrameIsKept`）。
  - CADisplayLink 强引用 target，target 是一个弱引用回来的小对象；关窗时先停掉 display link 再 `kelp_window_free`。
- **ProMotion**【待验证】：120 Hz 屏上可以用 `preferredFrameRateRange` 明确请求刷新率，要实机看。

#### 1.2.1 默认开不开：真窗口测量（2026-10-23）

结论：**待定**。kelp-f6 先定过"默认 run loop + `desired_maximum_frame_latency` 2"，后来撤回（2026-10-23）：当时只看了打字延迟一项。还缺下面几项，齐了以后几个方案放在一起比，交给用户定：
- ghostty 默认跟 vsync 的理由（kernel panic、DisplayLink 外接屏）和它对我们适不适用，见本节末尾"ghostty 的 window-vsync"；
- ghostty 式的"只在有变化时才跑 display link"，加上"空闲时回显马上画"的混合方案；
- 空闲 CPU（显示器亮着和睡着分开比，加一个对照组）；
- 内存：每遍的 phys_footprint，frame latency 1 和 2 差的那块 drawable；
- GPU：每种方案每秒 present（或 command buffer 提交）几次、GPU 时间多少，场景包括持续输出、突发输出，以及没焦点的窗口持续输出（ghostty #14068 的教训：每次唤醒画一帧比跟 vsync 费 GPU）；
- 和 Ghostty 并排比：同一台机器、同一份时间表，Ghostty 作对照组（docs/design/direction.md §4）。winit 版已经退休（2026-10-23 用户定），下面表里 winit 那一遍只是历史记录；
- link 模式 cat 段每秒 6 千到 2.9 万次 tick，修掉以后再量一次（下面的推断）；
- 这次只覆盖了一种情形：只在 120 Hz 的外接屏上、只在接电源时量过；窗口不是 key、不在前台（cat 段最忙的线程 PRI 31，前台 app 是 47）。60 Hz 内建屏、电池、前台窗口都没量。

【实测】`experiments/frame-bench/run.sh run`，main 3817aab1，release 带 `frame-stats`，17:40–17:51。
- 内容：winit 1 遍；Swift 两种画法（link、runloop）× frame latency 1、2，各 3 遍，三轮里轮换顺序，共 13 遍。
- 每遍约 51 秒：空闲 25 秒（只算后 15 秒）、提示符上打 60 个键、cat 12 秒期间每 100 ms 一个键。
- 条件：13 遍都接电源，Low Power Mode 关；窗口在 120 Hz 的外接屏上（1 个刷新间隔 8.33 ms）；Swift 窗口全程只是 visible（没成为 key，也没被遮住）。
- 线程优先级（`ps -M`）：主线程都是 46，cat 段最忙的线程（约 87% CPU）都是 31，winit 也一样。
- 开关核对（`run.sh` 每遍都做）：runloop 的 6 遍没有一帧带 slack，link 的 6 遍每帧都带；12 个日志都有和配置一致的 `frame latency N`。
- 每遍开跑时的 1 分钟 loadavg：只有 winit（3.75）和 runloop fl1 第 1 遍（3.91）低于 4，其余 11 遍在 4.02–8.67 之间（link fl2 第 3 遍 7.54，runloop fl2 第 3 遍 8.67）。按 README.md 的规则（≥ 4 记作待定），这 11 遍都是**待定**，下面表里标 \*。当时 `run.sh` 只在第一遍之前等 loadavg < 4，现在每遍之前都等。中途共享锁被别的会话误删（README.md），后几遍可能有别的重活。这组数字要在约好的测量时段里重量。

提示符上打字，按键到上屏 p50 / p90（ms），每格是三遍：

| 画法 | 第 1 遍 | 第 2 遍 | 第 3 遍 | 画一帧 p50（ms） |
|---|---|---|---|---|
| runloop，fl 2 | 0.62 / 1.16 \* | 0.49 / 0.90 \* | 0.49 / 0.88 \* | 0.22–0.25 |
| runloop，fl 1 | 6.94 / 9.83 | 6.00 / 9.38 \* | 7.19 / 10.56 \* | 0.77–1.75（p99 10.6–16.1） |
| link，fl 2 | 4.68 / 8.65 \* | 6.19 / 8.93 \* | 5.18 / 8.60 \* | 0.33–0.38 |
| link，fl 1 | 4.94 / 8.28 \* | 4.92 / 8.78 \* | 5.46 / 9.22 \* | 0.31–0.39 |
| winit（参照，1 遍） | 0.51 / 0.99 | | | 0.23 |

- 门槛（kelp-f6 定）：Swift 提示符打字的 p50 不比 winit 慢 1 ms 以上。只有 runloop + fl 2 过。
- link 慢的原因：画好的帧要等 vsync，slack p50 6.1–8.0 ms，和"平均等半个到一个刷新间隔"对得上；画一帧本身只要 0.3–0.4 ms。
- runloop + fl 1 慢的原因【推断】：`desired_maximum_frame_latency` 1 时，取下一块 drawable 要等上一帧显示出来，阻塞在主线程上。画一帧的 p99 到了 10–16 ms，和这个对得上。
- 空闲 15 秒：13 遍都是 0 帧，CPU 不超过 0.01%，中断唤醒每秒 0.4–0.5 次。

cat 期间打字，按键到上屏 p50 / p90（ms），以及 cat 段的 CPU 和 tick：

| 画法 | 第 1 遍 | 第 2 遍 | 第 3 遍 | CPU | tick/秒 |
|---|---|---|---|---|---|
| runloop，fl 2 | 11.36 / 17.57 \* | 7.84 / 18.23 \* | 12.47 / 16.70 \* | 93–95% | 114–119 |
| runloop，fl 1 | 14.01 / 18.36 | 13.54 / 16.73 \* | 12.05 / 17.01 \* | 88–91% | 112–116 |
| link，fl 2 | 8.93 / 8.98 \* | 14.00 / 14.06 \* | 11.96 / 31.98 \* | 109–116% | 23250–28768 |
| link，fl 1 | 7.54 / 16.65 \* | 11.47 / 13.26 \* | 16.61 / 42.59 \* | 97–103% | 6172–18092 |
| winit（参照，1 遍） | 5.75 / 8.75 | | | 93% | 116 |

- 四种 Swift 配置之间的差别，没有大过同一配置遍与遍之间的差别。Swift 都比 winit 那一遍慢，但 winit 只有 1 遍，【待验证】。winit 退休以后不再补，下次改成 3 遍 Ghostty 和 3 遍 runloop fl 2。
- link 的 tick 每秒 6 千到 2.9 万次【推断，读代码】：`ProxyListener::wakeup` 的 gate 在主线程处理 `Wakeup` 时就重置了。runloop 那条路主线程每帧阻塞在取 drawable 上，一帧里的唤醒合成一次；link 那条路两次 vsync 之间主线程是空的，PTY 线程每持一次锁就能再唤醒一次，多烧 10–20 个百分点的 CPU。已改（dev/kelp-wakeup-gate）：窗口要画的 pane，gate 拿到这一帧开画才放（kelp-app.md"合并唤醒"）。改后的 tick 和 CPU 还没在真窗口里量。

ghostty 的 window-vsync（kelp-b1 2026-10-23 查）：
- 【事实】`Config.zig` 的说明："out-of-sync rendering on macOS can cause kernel panics (macOS 14.4+) and performance issues for external displays over some hardware such as DisplayLink"。出处是 PR #1763（2024-05-14，"config: default window-vsync to true"），正文写 "Fixes #1409, Fixes macOS 14.4,14.5 kernel panics"。
- 【事实】#1409 是 DisplayLink 扩展坞（USB 虚拟显示）上的外接屏输入卡顿 100–200 ms。有用户 2024-05-08 回报打开 `window-vsync` 以后不卡了。2025-03 另一位用户在 macOS 15.3.2 上说，vsync 开、关都卡几十到上百毫秒，iTerm 和系统自带的 Terminal 也一样，他归因于 DisplayLink 本身（它靠录屏把像素经 USB 送出去）。kernel panic 那一半没有找到 issue、discussion 或者 panic 日志，只有 PR 正文这一句。【未核实】
- 【事实】当时（PR #1763 合并时的 `renderer/Metal.zig:484`）`window-vsync` 关掉的意思是 `CAMetalLayer.displaySyncEnabled = false`：present 不等显示器刷新（会撕裂），渲染线程每次唤醒就画。打开时由 CVDisplayLink 触发画帧。
- 【事实】我们没有关 display sync：kelp-render 用 `PresentMode::Fifo`（`renderer.rs:368`），wgpu-hal 30.0.1 对 Fifo 设 `displaySyncEnabled = true`（`metal/surface.rs:261`），`nextDrawable` 按刷新放行。runloop 那条路只是不等 display link 回调就开画，present 照样跟 vsync。
- 【推断】所以那条警告说的"不同步渲染"（关掉 display sync、立即 present）和我们的 runloop + Fifo 不是一回事。DisplayLink 扩展坞上的表现和 kernel panic 都没有在我们这边验证过，手头也没有这种扩展坞。
- 【事实】ghostty 现在（本地 765ea37a）已经不用 CAMetalLayer present 了，改成画进 IOSurface、再设 `CALayer.contents`（`renderer/metal/IOSurfaceLayer.zig`）。`window-vsync` 只决定有没有 CVDisplayLink。2026-08 起 display link 只在"可见、并且有 cell 变化或动画"时跑，空闲时停掉（#14035，`generic.zig` 的 `syncDisplayLink`）。#14068 又让没焦点的窗口有变化时也跟 vsync：原来没焦点的窗口每次 PTY 唤醒都画一帧，一阵输出就是一串 Metal 提交，比跟 vsync 的更费 GPU。

第一次测量（同一天，204b4897，各 2 遍）作废：`-KelpDisplayLink NO` 是字符串，当时的代码用 `as? Bool` 读不出来，落到默认的开，标成 runloop 的两遍其实也在跟 vsync。那次得出的"display link 在 cat 期间 p90 好 17–25 ms"不成立，4 遍其实是同一配置，差别全是遍与遍之间的波动（README.md）。

### 1.3 文字

- 【事实】终端文字已经是 CoreText，用 kelp-render 的字体后端，是原生的。
- 【推断】tab 栏的 UI 文字现在由 kelp-render 自己画（`ui/`）。tab 栏改成原生控件后（§1.4），这部分文字由 AppKit 画，kelp-render 的 UI 文字路径只留给 Win/Linux。

### 1.4 tab 栏、标题栏、侧栏

- **现状**【事实】：
  - tab 栏和侧栏是 wgpu 自绘（`tabbar.rs` 1469 行、`chrome.rs` 641 行）。
  - 状态图标有 spinner、blocked 点、done 点、看过的 done 的勾、error 警告，放在关闭按钮左边，bypass 写在图标的 tooltip 里（kelp-app.md §6.4，2026-10-22 起，原来的 bypass 挂锁去掉了）；支持拖动排序、双击改名、溢出时平移。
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
- **结论**：在第 4a 阶段改成原生（orchestrator 定：第 4 阶段拆成 4a 原生 chrome 和 4b 多窗口，4a 先做）。之前的阶段沿用 Rust 自绘，Swift 只把标题栏几何推给 Rust。
- **Liquid Glass**：4a 用系统组件（toolbar、`NSSplitViewController` 的 sidebar），macOS 26+ 上自动是玻璃；玻璃不染主题色（orchestrator 定，跟 HIG）；侧栏放在 Metal 层旁边，不盖在上面。终端内容区、分隔线、滚动条不用玻璃。全文见 `docs/research/liquid-glass.md`。
- 侧栏的宽度和折叠状态存在 Rust 侧的状态文件里（kelp-shell.md §4.2）。第 4a 阶段仍以它为唯一来源，Swift 不设 `autosaveName`，也不用系统的窗口恢复（kelp-f6 定，2026-10-22，§3.6 末尾）。

### 1.5 其他

| 项 | 结论 | 依据 |
|---|---|---|
| 剪贴板 | 原生（Swift 的 `NSPasteboard`） | 【事实】现在用 arboard，它在 macOS 上底层也是 NSPasteboard。放到 Swift 是为了和 Services、拖放共用一套类型处理（文件 URL、富文本）。OSC 52 的读写策略仍由 Rust 定（`clipboard_policy`）。winit 前端的写继续用 arboard；读（粘贴文件、文本、图片）改用 kelp-platform 的 NSPasteboard 实现，接口和 §3.6 的 Host 查询一一对应 |
| 拖放 | 原生（`NSDraggingDestination`） | 【事实】winit 只给文件路径：winit 前端把转义后的路径粘进焦点 pane（`Session::file_dropped`）。Swift 外壳交文件路径或文字（`kelp_window_drop_files`、`drop_text`，ABI 6，见 §3 开头和草案的差异列表里"【已做】拖放"那一条），Rust 按落点选 pane，走粘贴的路径，文字按不可信粘贴处理 |
| 系统通知 | 原生（`UNUserNotificationCenter`） | 【事实】agent 的通知已经接上：Rust 发 `AGENT_NOTIFY`（ABI 14），Swift 发通知、点通知切 tab（`AgentNotifications.swift`）。bell 等以后走 `NOTIFY` |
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
| 第 4a 阶段起：tab 栏和侧栏控件 | tab 模型和状态推送 |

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
- **kelp-settings-ui**（spike，41dbd28b、a8dc7cb4）：orchestrator 决定先合进 main，过渡期由 winit 前端用它开 Settings 和 Import。第 5 阶段把它的 Swift 代码并进 macOS 工程（已做：源码在 `macos/KelpShell/Settings*.swift`，这个 crate 的 build.rs 直接编那几个共用文件，过渡期只有一份源码），这个 crate 第 6 阶段随 winit 前端一起删掉（orchestrator 定）：在 B 下由 Swift 拥有窗口，不再需要 Rust 去开 Swift 窗口。过渡期它只链进 kelp-app，不能和 `libkelp_ffi.a` 一起链进 Swift app（§6 第 5 项）。
- **依赖检查**：`kelp-appcore` 和 `kelp-ffi` 的依赖图里不能出现 `winit` 和 `objc2-app-kit`。用 `cargo metadata` 写成测试或检查脚本，第 0 阶段第 1 步就加上。

### 2.3 kelp-app 现有文件的归属

【事实】只有 5 个文件 import winit：`app.rs`、`main.rs`、`keymap.rs`、`commands.rs`、`mouse.rs`。其中 commands.rs 和 mouse.rs 只把 winit 类型当数据用。

| 文件（行数） | 归属 | 要做的改动 |
|---|---|---|
| pane（2576）、tabbar（1469）、config（1418）、shell_integration（897）、chrome（641）、bin_dir（558）、themes（467）、reload（438）、tabdrag（364）、scrollbar（329）、sanitize（305）、ipc（281）、attention（280）、tabs（251）、blink（244）、closing（241）、context_menu（228）、gpu_loss（162）、status（149）、probe（97）、fake_core（135，测试）、test_util（65，测试） | appcore | 原样搬过去。`shell_integration` 的开发回退路径用了 `CARGO_MANIFEST_DIR`（`shell_integration.rs:46`），`shell-integration/zsh/` 目录要一起搬 |
| commands（1088） | appcore | `Chord` 里的 winit `Key` 和 `ModifiersState` 换成中立类型（`kelp_core` 的 Key 和 Mods） |
| mouse（912） | appcore | `MouseScrollDelta` 和 `PhysicalPosition` 换成 `ScrollInput`（§3.4）。现在 mouse.rs 调 `kelp_platform::double_click_interval()` 自己数点击（`mouse.rs:161`）；改成接收前端给的 `click_count`（Swift 直接用 `NSEvent.clickCount`）；winit 前端原先不给，Session 按格子自己数，双击间隔由前端推送（第 7.4 步）；现在 macOS 上 winit 前端也读 `NSApp.currentEvent.clickCount`（`kelp_platform::current_click_count`，kelp-shell.md §4.2），读不到和别的平台仍按格子自己数。前端给的次数折成 1、2、3 循环（`mouse::wrap_click_count`），和自己数时一样第四下回到单击。两边判断连击的依据不同：AppKit 的 clickCount 看时间和指针移动的距离、不看格子（kelp-f6 复查时指出，【未验证】），所以同一格里移动得远一点、或者跨格的小移动，两个前端的结果可能不一样 |
| view_text（view-ext 分支新增） | 拆开 | `ViewText`（给 Services 和无障碍的可见文本、选区）进 appcore；`impl kelp_platform::ViewContent` 留在 winit 前端。Swift 经 `kelp_window_visible_text` 等查询拿文本（§3.4） |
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
| 1562–1665 | `handle_key`、`handle_ime` | appcore 接收中立的 `KeyInput` 和 `ImeInput`。view-ext 分支把 IME 规则抽成了纯函数 `ime_step`，它进 appcore；winit 专用的 `ime_suppressed` 留在前端 |
| 1667–1794 | `render`、`paint`（包括 `set_ime_cursor_area`） | appcore 的 `Session::frame(win)`；IME 矩形改成效果 |
| 1796–2544 | tab 栏模型、悬停、链接、点击、网格鼠标、滚动条、自动滚动、拖 tab | appcore（坐标统一用物理像素，由前端换算） |
| 1946–1981 | `update_tooltip` | 内容在 appcore 算，用 `SET_TOOLTIP` 效果交给前端 |
| 1984–2062 | `chrome_input`、`relayout`、`titlebar_press` | 几何改成由前端推送（`set_titlebar`）；`titlebar_press` 归前端（Swift 第 4a 阶段改原生后就不再需要） |
| 2547–2742 | 右键菜单、改名 sheet、关闭和退出确认 | 内容和执行在 appcore；弹出、sheet 走异步效果 |
| 2745–2793 | `redraw`、GPU 丢失提示 | appcore 加效果 |
| 2796–3148 | `impl ApplicationHandler` | 前端。`about_to_wait` 里的逻辑整体挪进 `Session::tick(now)`，返回下次唤醒时间；`window_event` 的每个分支翻译成 `Session` 的方法 |
| 3150–4133 | 自由函数 | 大多进 appcore。`show_notice`、`show_alert`、`core_button`、`wait_until`、`chrome_input`、`titlebar`、`to_winit`、`set_window_background` 留在前端 |
| 4135–5021 | 37 个测试 | 进 appcore。3 个用到 winit 类型的测试（`:4697`、`:4805`、`:4883`）改用中立类型 |

**kelp-platform 调用的去向**（【事实】main 上 app.rs 用到 19 种函数，加上 mouse.rs 的 `double_click_interval` 和 view-ext 的 `extend_view`/`forget_view`）：

| 调用 | 在 appcore 里变成 | Swift 外壳里由谁做 |
|---|---|---|
| `confirm`（runModal）、`confirm_sheet`、`notice` | 排队效果 `SHOW_DIALOG` 加 `kelp_dialog_result`（§3.3） | NSAlert sheet |
| `inline_text_field`（就地改名，替换了原来改名用的 `text_sheet`） | 效果 `WindowEffect::BeginInlineEdit`、`EndInlineEdit`，结果经 `MainMsg::InlineEditEnded` 回来 | 叠在终端 view 上的 NSTextField |
| `pop_up_menu` | 排队效果 `POPUP_MENU` | NSMenu |
| `MenuBar::install` | `menu_spec()` 加 `command_enabled(id)` | 按 spec 建 NSMenu |
| `handle_terminate_requests`、`reply_to_terminate` | `should_terminate()` 加排队效果 `REPLY_TERMINATE` | `applicationShouldTerminate` |
| `set_dock_badge`、`request_attention` | 通知 `DOCK_BADGE`、`REQUEST_ATTENTION` | NSDockTile |
| `app_is_active`（每轮 `about_to_wait` 拉取） | 改成推送：`kelp_app_set_active` | `applicationDidBecomeActive`/`ResignActive` |
| `titlebar_metrics`（每轮拉取） | 改成推送：`kelp_window_set_titlebar` | 窗口和全屏通知 |
| `titlebar_mouse_down`、`keep_window_still_on_drag` | 不需要（前端自己处理） | 第 4a 阶段原生标题栏；之前由 Swift 照现在的逻辑实现 |
| `set_window_background` | 通知 `SET_BACKGROUND` | NSWindow.backgroundColor |
| `set_tooltip` | 通知 `SET_TOOLTIP` | `NSView.toolTip` |
| `discard_marked_text` | 通知 `IME_CANCEL` | `inputContext.discardMarkedText` |
| `disable_automatic_window_tabbing` | 不需要 | AppDelegate 启动时设 |
| `open_in_text_editor` | 挪进 appcore（纯 Rust 进程调用），或通知 `OPEN_TEXT_EDITOR` | — |
| `double_click_interval`（mouse.rs） | 不需要：前端给 `click_count` | `NSEvent.clickCount` |
| `extend_view`、`forget_view`（view-ext） | `ViewText` 查询 | TerminalView 实现 Services 和无障碍，调 `kelp_window_*_text` |
| 类型：`CommandId`、`MenuItemSpec`、`MenuBarSpec` 等 | 挪进 appcore | 经 JSON 拿到 |

### 2.4 最难解耦的几处（【推断】，排进第 0 阶段先做）

1. **回到主线程的投递**：七类后台线程都靠 `EventLoopProxy` 回主线程，包括 PTY、IPC、notify、prober、渲染 waker、字体提示，以及 sheet、菜单、terminate 的回调。要换成 appcore 自己的队列，由宿主提供 `wake()`。
2. **嵌套 run loop 带来的重入**：
   - `confirm()` 用 `runModal`，在 App 被借用时跑嵌套 run loop。用到它的有关 tab、关多个 tab、退出、打开链接（`app.rs:3524`、`:4109`）。
   - `validateMenuItem` 随时会回调。
   - 第 0 阶段先把 `confirm` 全部改成异步请求加结果回调。`confirm_sheet` 和 terminate 已经是这种形态。
3. **按键模型**：`HeldKeys` 以 winit 的 `PhysicalKey` 为键，`commands::Chord` 和 `closes_exited_pane` 写在 winit 的类型上。要先定中立的 `KeyInput`（§3.4），`HeldKeys` 改用 `PhysicalKeyId`。
4. **帧调度**：`about_to_wait`、`new_events`、`ControlFlow::WaitUntil` 要换成 `tick() -> Option<Instant>` 加 `frame()`。Resized 时要在同一个 CA 事务里同步画一帧（`app.rs:3106-3121`）。
5. **几何从拉取改成推送**：`chrome_input` 现在每轮都从 ns_view 拉标题栏几何（`app.rs:3756-3797`），要改成前端在窗口和全屏通知里推送。

## 3. C ABI 提案

【已做】第一组函数（建窗口、画帧、输入、tick）在 `crates/kelp-ffi/include/kelp.h`，以头文件为准；结构体布局和常量由 kelp-ffi 的测试核对（§3.8）。和下面草案的差异（kelp-f6 同意，2026-10-22）：

- 新增 `kelp_app_start(app)`，对应 `Session::start`。调用顺序：`kelp_app_new` → `kelp_app_set_system_appearance` → `kelp_window_new`（返回前派发外观和背景色）→ 显示窗口 → `kelp_window_set_titlebar` → `kelp_app_start`，顺序错了 debug 构建 panic。
- 系统明暗在 app 上：`kelp_app_set_system_appearance(app, dark)`，代替 §3.4 的 `kelp_window_set_appearance`；另有 `kelp_app_set_double_click_interval`、`kelp_app_set_reduce_motion`。
- `kelp_window_scroll` 带指针位置 `x, y`：winit 的 scrollWheel 也先更新指针，Session 按它决定滚哪个 pane。
- `kelp_app_tick(app, double *delay_s) -> bool`，给的是相对秒数。输入类的 `kelp_*` 自己请求一次 wakeup，tick 在这一轮事件处理完之后跑（相当于 winit 的 about_to_wait）。
- `kelp_window_resize` 里已经画好这一帧，之后不调 `kelp_window_frame`（§3.5）。
- 按键的 text 规则照 winit 0.30.13：没按 Ctrl、⌘ 时是 `characters`，按着时是 `charactersIgnoringModifiers`；右 Option 规则用 `consumed_mods` 的 ALT 表达。
- argv_json 另认 `config_dir`、`state_dir`（进程内测试用临时目录）。
- Swift 外壳和头文件的一处差异：kelp.h 说在 `windowWillClose` 里调 `kelp_window_free`，第 1 阶段 Swift 在 `applicationWillTerminate` 里统一释放（`Runtime.shutdown`）。这一阶段只有一个窗口，关窗就是退出，没有影响；多窗口时改到 `windowWillClose`。
- `kelp_app_free` 不能在效果回调里调；`QUIT` 收到后投到下一轮 run loop 再释放。
- 【已做】第二组（手动验收之前，ABI 版本 2；kelp-f6 同意，2026-10-22）：
  - `SHOW_DIALOG` 的数据是 `kelp_dialog_s{id, json}`。JSON 有两种：确认框 `{"kind":"confirm","title","body","confirm","cancel"}`，提示 `{"kind":"notice","title","body"}`。
  - sheet 收起时回报：确认框调 `kelp_dialog_result(app, id, answer)`，提示调 `kelp_sheet_ended(app, id)`（ABI 3 起传 app，见下一条）。这两个函数只往主线程队列发消息，任何回调里都能调，包括挂不上 sheet 时在 `SHOW_DIALOG` 的效果回调里当场回报。
  - `DISMISS_DIALOG` 的数据是 `data.id`。kelp-ffi 发出它以后，替 Swift 报一次取消，和 winit 前端的做法一样。
  - `kelp_app_should_terminate`：问过了（发过 `QUIT`）或者没有任务在跑时，返回 NOW；否则返回 LATER，确认框和 `REPLY_TERMINATE` 都在调用返回之后的 tick 里发。
    - 【事实】Apple 文档：返回 LATER 后，AppKit 在 `NSModalPanelRunLoopMode` 里跑 run loop（`NSApplication.TerminateReply.terminateLater` 页）。
    - 【事实】Cocoa 的 common modes 默认包含 default、modal、event tracking 三种（《Threading Programming Guide》Run Loops 一章）。
    - 所以 wakeup 的 source 和 tick 的定时器要注册在 common modes 上，头文件里写了。
  - `kelp_window_close_requested`：转给 `Session::close_requested`。
- 【已做】afb 复查第二轮的建议（ABI 版本 3；kelp-f6 同意，2026-10-22）：
  - 只往队列发消息的函数传 app 和 id，作用在某个窗口上的同步调用才传 window：`kelp_dialog_result(app, id, answer)`、`kelp_sheet_ended(app, id)`。窗口释放以后 sheet 的完成回调晚到时，不会用到已经释放的窗口句柄；id 对应的窗口已经不在时 Session 丢掉，记 debug：这是预期的路径（afb 复查 IME 那组时指出 warn 太吵）。
  - `kelp_window_free` 时窗口上挂着的确认按取消回答（`Session::detach_window`），等着答复的系统退出在返回前收到 `REPLY_TERMINATE(false)`。以前确认连同窗口一起丢掉，AppKit 会一直等 LATER 的答复。kelp-ffi 的 `App::detach_window` 先处理一次主线程队列：用户刚点了确认、`kelp_dialog_result` 还在队列里时按用户的回答，不当成取消（afb 复查 IME 那组时指出）。
  - 持锁断言下放到 appcore：Session 手里的 Host 包一层 `host::Unlocked`，每次调用前断言这个线程没拿着终端内核的锁，appcore 自己的测试也能查到。kelp-ffi 里的断言保留。
- 【已做】afb 复查 IME 那组的建议（ABI 版本 4；kelp-f6 同意，2026-10-22）：
  - kelp-ffi 派发 `IME_CANCEL` 之前关上这个窗口的 `kelp_window_ime_preedit` 和 `kelp_window_ime_commit`，之后来的都丢掉，到恢复点再开。恢复点：新增的 `kelp_window_key_began(win)`（Swift 在 keyDown 的 interpretKeyEvents 之前调；flagsChanged 只在 fn 按下时调，给听写用）、`kelp_window_set_focus(true)`、鼠标按下。恢复时丢过的话记一条 debug，只记次数。
  - 恢复点放在 keyDown 开头，不用"下一次 `kelp_window_key`"：Swift 先 interpretKeyEvents 再调 `kelp_window_key`，新组字的第一下 setMarkedText 会被丢；输入法在 keyDown 里直接插入标点时 Swift 只调 commit、不调 `kelp_window_key`，屏蔽就一直不解除。
  - flagsChanged 起初每次都算恢复点，afb 复查时指出：IME_CANCEL 多半来自 ⌘T、⌘{、⌘}，松开 ⌘ 就解除的话 Rust 这层只挡住一百毫秒左右，按 Shift 让输入法上屏的残留字母还会进新 tab。改成只有 fn 按下（keyCode 0x3F 且带 `.function`）才算，由 Swift 判断，ABI 不变（kelp-f6 定，kelp-e2 提的写法）。
  - 代价【推断，没测】：不经过恢复点的插入在取消后第一次会被丢：字符检视器；听写快捷键改成按两下 Control 或 Command 时的听写。漏调 `key_began` 的后果是输入法的输入一直被丢，直到拿到焦点或鼠标按下。都写在头文件 `IME_CANCEL` 的注释里。kelp-e2 在手动清单里加两步：第三方输入法组字到一半按 ⌘} 切 tab；切 tab 后直接用字符检视器。
  - Swift 侧（`TextInput.swift`、`TerminalView.swift`、`KeyTranslation.isFunctionKeyPress`）：`keyDownWithInputMethod` 在取到按键字段之后、`interpretKeyEvents` 之前调 `kelp_window_key_began`；`flagsChanged` 只在 fn 按下时调。
    - 【实测】`testEachKeyBeginsBeforeTheInputMethodSeesIt`：keyDown 里的顺序是 began、预编辑、按键；只有提交的标点也先 began；fn 按下记一次；松开 fn、按下和松开 ⌘、按下 ⌃、按着 fn 时按 ⌘ 都不记；keyDown 以外的提交不记。变异 bar57 共 6 处，各自都让这个测试失败：keyDown 不调、调在 `interpretKeyEvents` 之后、flagsChanged 不调、任何 flagsChanged 都调、松开 fn 也调、按着 fn 时别的修饰键也调。【限制】窗口控制器里转给 `kelp_window_key_began` 的那行没有测试覆盖，原因同第三组。
  - 头文件里 Ghostty kitty 编码的引用补上 `key_encode.zig:225-232`（文字里有控制字符或开着 report_all 时走的分支，同样原样写出）。
  - Swift 侧（`macos/KelpShell/Dialog.swift`、`Runtime.swift`）：
    - 挂不上就当场回报（确认框按取消）：窗口不在屏幕上也没有最小化、挂着别人的 sheet、JSON 不对。回报传 app 句柄，不传窗口：窗口释放以后收起的 sheet 照样回报，Rust 发现 id 对应的窗口已经没了就丢掉；app 释放以后不再回报。
    - 挂着的是自己刚收起的 sheet（DISMISS 之后、或者用户刚点了按钮，收起动画还没完）时，新来的先记下，等完成回调或 `didEndSheet` 通知时再挂（ac9 复查：否则挂着粘贴确认时按 ⌘Q，退出确认会被当场答成不退）。
    - `TITLEBAR_PRESS` 的拖动和双击缩放也放到下一轮：`performDrag` 可能要等拖完才返回，在派发里调的话拖动期间效果都排在后面，期间跑到的 `QUIT` 块会在派发途中释放 app。
    - `QUIT`、`REPLY_TERMINATE` 和帧请求都用 `CFRunLoopPerformBlock` 投到 common modes 的下一轮：不在派发途中释放 app，返回 LATER 以后 modalPanel mode 里也能跑。
    - 【实测】`DialogTests`、`TickDriverTests` 覆盖按钮和快捷键、结果映射、当场回报、modalPanel 下的下一轮；变异 4 处都被抓到。ac9 复查后补了：两处 `CFRunLoopWakeUp` 各有一个"长超时睡着、别的线程唤醒"的用例；`REPLY_TERMINATE` 的答复可注入，测 true 和 false 都在下一轮、modalPanel mode 里调；挂、等、拒的判断；变异 bar54 共 4 处，各自都有测试失败。`Runtime` 的 deinit 断言调过 `shutdown`。`RuntimeTests` 用真库测没有任务时关窗：`Runtime.terminate` 换成记录调用的闭包（真的 terminate 会退掉 xctest 进程），断言派发途中不调、下一轮调一次、之后不再调；改成派发途中直接调、或者忽略 QUIT，测试都失败。sheet 挂上以后的交互没法在不开窗口的测试里做，留给手动验收。
- 【已做】第三组：输入法（ABI 版本 3；kelp-f6 同意，2026-10-22）。
  - 只做 `kelp_window_ime_preedit(win, text, sel_location, sel_length)` 和 `kelp_window_ime_commit(win, text)`。`key_is_binding` 放到菜单那组。
  - 不加草案里的 `kelp_window_ime_rect` 查询：Swift 记下最近一次 `SET_IME_RECT`，在 firstRect 里用。这个矩形有预编辑时是插入点所在的格子，没有时是光标格子，每帧画完后才算。所以 setMarkedText 之后马上来的 firstRect 拿到的是上一帧的位置：第一次输入时是光标格子，也就是预编辑开始的地方。
  - selectedRange 原样传 UTF-16 的值，由 Rust 换成字节偏移：越界的截到末尾，NSNotFound 时插入点在末尾，落在代理对中间的往前取整。replacementRange 不传，因为终端里没有可以替换的已提交文本。
  - commit 的文字原样写给 pane：换行就是回车，不加 bracketed paste。【事实】Ghostty 也是这样：`insertText` 把提交的文字当作按键发出（SurfaceView_AppKit.swift:2120-2123，Ghostty 765ea37a），编码器在 legacy 和 kitty 模式下都直接写 UTF-8（key_encode.zig:549、197-200）。kelp-vt 的 `encode_text` 也是原样写，所以没有差异要登记。
  - IME_CANCEL：Rust 已经清掉了预编辑。约定 Swift 在 discardMarkedText 期间忽略输入法同步回调的 setMarkedText 和 insertText。这比 winit 前端的 `ime_suppressed` 窄（winit 一直挡到 Ime::Disabled），第三方输入法在 discard 之后异步调 insertText 就挡不住，所以 ABI 4 在 Rust 侧另加了一层（见下面 afb 复查第二轮那一条）。
  - Swift 侧（`macos/KelpShell/TextInput.swift`，流程的结构参照 Ghostty 765ea37a 的 SurfaceView_AppKit.swift，只借鉴做法）：
    - keyDown 先交给 `interpretKeyEvents`，期间输入法的 `insertText` 先攒起来，返回后按输入法做了什么决定交什么：
      - 按键前在组字、这次又攒到文字（拼音的空格、日文的回车提交）：攒到的文字逐个 `kelp_window_ime_commit`，键本身不交。提交以后还在组字（韩文在音节交界处先提交 한、再开始组 ㄱ）时，再报一次预编辑：Rust 的 commit 会先清掉预编辑（ac9 复查）。【事实】清掉再重设都在这次 keyDown 里，`ime_commit` 和 `ime_preedit` 只设 `frame_wanted`（session.rs 的 `redraw`），下一帧才画，不会闪。只有 ↓ → ↑ 和带修饰键的 ← 再交一次按键，韩文输入法按方向键时先提交再移动；不带修饰键的 ← 不交，Ghostty 记录 AppKit 已经处理了。
      - 没在组字、攒到文字：作为这个键的 `text` 交给 `kelp_window_key`，比如拼音下的全角逗号、dead key 的结果。攒到的是控制字符（⌃C）时，`text` 照按键的规则给。
      - 组字中、或者这次按键刚结束组字（退格删掉最后一个预编辑字符）：`composing` 设成 true。组字中按下的控制字符（⌃H 这类）属于输入法，不交。
    - keyDown 以外的 `insertText`（字符检视器、听写、鼠标点候选词）都当作提交，控制字符丢掉。提交先清掉预编辑。keyDown 里的 `insertText("")` 当作没插入。
    - 只按着左 Option 时它当 Alt，交给输入法的事件去掉 Option；修饰键不变时一定交原来的事件，Ghostty 记录说换成新建的事件韩文输入会坏。
    - `firstRect` 用最近一次 `SET_IME_RECT`：y 翻转、换成屏幕坐标；range 长度为 0（听写的指示器）时宽度给 0。
    - 按着 ⌘ 时 AppKit 不把 keyUp 交给 view：窗口控制器装一个本地 keyUp 监视器，本窗口的 view 是第一响应者时交给它并吞掉事件。
    - 长按字母照常连发，不弹重音字符的选择框：`ApplePressAndHoldEnabled` 用 `UserDefaults.register` 设成 false，只在进程内存里，用户自己设了的照用户的。
    - 【实测】输入上下文不活动时，`discardMarkedText` 不同步回调 `setMarkedText` 和 `insertText`，0.3 秒内也没有回调（进程内的探针）。【限制】真实输入法在活动时会不会回调，进程内测不到，放进 §5.2 的手动步骤。【事实】Ghostty 765ea37a 从不调 `discardMarkedText`。
    - 【实测】`TextInputTests` 把 `macos_ime` 的场景改写成 Swift，另加拼音组字和提交、退格结束组字、组字中的控制字符、标点、⌃C、方向键重放、取消组字、`firstRect`、长按的默认值。真的输入法进程内走不到（它只和活动 app 的 key window 打交道），所以 keyDown 里的输入法换成模拟的闭包，按真实输入法的方式回调。变异 bar55 共 15 处，各自都有测试失败：两处 `imeSuppressed` 的判断、↓→↑ 重放、带修饰键的 ← 重放、组字中的控制字符（按下的和输入法攒下的）、keyDown 外的控制字符、`composing` 不设、"刚结束组字"不算组字、取消后不清本地预编辑、`firstRect` 不翻转、宽度不归零、左 Option 不去掉、keyUp 监视器不看 ⌘、长按的默认值。【限制】窗口控制器里把这些转给 C 函数的几行（`imePreedit`、`imeCommit`、`kelp_key_s` 的 `composing`、`IME_CANCEL` 的分派）没有测试覆盖：不调 `kelp_app_start` 就没有 pane，Rust 那边看不到结果。
- 【已做】第四组：菜单、右键菜单、就地改名、文本查询（ABI 版本 5，排在 review2 的 4 之后；kelp-f6 同意，2026-10-22）。
  - `kelp_app_menu_spec(app)` 返回菜单栏的 JSON，Rust 分配，用完调新增的 `kelp_string_free`。只放带 ⌘ 的快捷键，Rust 先滤掉不带 ⌘ 的（Shift+PageUp 由 `kelp_window_key` 匹配）。
  - 菜单项选中调 `kelp_app_command(app, id, repeat, key_window_elsewhere)`，`validateMenuItem` 里调 `kelp_app_validate_command(app, id, key_window_elsewhere, &title)`，标题和能不能用一次问完。"在前面的是别的窗口"由 Swift 判断、作为参数传进来，Rust 按 `commands::elsewhere` 决定执行、关掉 key window 还是不执行（和 winit 前端一样）。`kelp_app_command` 只往队列发 `MainMsg::Command`，任何回调里都能调。
  - ⌘Q 改走 `kelp_app_command`，不再直接调 `NSApp.terminate`：和别的菜单项一条路，按住 ⌘Q 的自动重复由 Rust 滤掉，问过以后发 `QUIT`，这时 `kelp_app_should_terminate` 返回 NOW。Dock 的 Quit、注销照旧走 `kelp_app_should_terminate`。第二组的头文件注释一起改了。
  - 右键菜单：`POPUP_MENU` 的数据是 `kelp_popup_menu_s{x, y, json}`，每项带 `enabled`（弹出时按 `context_menu::enabled` 算好），Swift 不再回调。选中调 `kelp_app_context_command(app, id)`，只发消息，窗口释放以后也可以调：`Session::detach_window` 清掉弹菜单时记下的目标，之后才到的选择丢掉，记 debug（预期的路径，和 sheet 晚到的回报一样）。Swift 不能在效果回调里同步弹出：popUp 转嵌套 run loop，期间的效果要等它返回才派发，终端停止刷新。
  - 就地改名：`BEGIN_INLINE_EDIT` 的数据是指向 `kelp_inline_edit_s{id, rect, font_size, font_weight, text}` 的指针（64 字节，按值放进 union 会把 `kelp_effect_s` 从 48 撑到 72），`END_INLINE_EDIT` 是 `{id, keep}`。结束时 `kelp_inline_edit_ended(app, id, text 或 NULL)`，只发消息；窗口已经释放时 Session 丢掉，记 debug，text 不是 UTF-8 时按取消。这两个函数传 app，按第二组的通则：只发消息的传 app。
  - 文本查询：`kelp_window_has_selection`、`kelp_window_selection_text`、`kelp_window_visible_text`，对应 appcore 的 `ViewText`，给 Services 和无障碍用。草案里的 `selected_range`、`text_in_range` 不做：第三组的 NSTextInputClient 不需要它们（Swift 自己记 marked text）。
  - 不加 `key_is_binding`：
    - 【事实】macOS 命令表里带 ⌘ 的快捷键都在菜单上（Quit 经 `quit` 字段）；不带 ⌘ 的只有 Shift+PageUp、Shift+PageDown，到 keyDown 由 `Session::key` 匹配（`commands.rs`）。
    - 【事实】变灰的菜单项照样吃掉它的 key equivalent（kelp-platform `menu.rs` 的模块注释，回归测试在 `tests/macos_menu.rs`）。菜单没匹配上的 ⌘ 键落到 keyDown，由 `Session::key` 判断是交给终端还是吞掉。
    - 【推断】Ghostty 要 `key_is_binding`，是因为它的快捷键可以绑到任意组合（包括不在菜单上的 ⌃ 组合），要抢在输入法和 AppKit 的 doCommand 前面。Kelp 的快捷键现在不能配置，没有这个需求，等可以配置时再加。
  - Swift 建菜单照 kelp-platform 的 `macos/menu.rs`：
    - 应用菜单：About（`orderFrontStandardAboutPanel:`）、分隔线、`app_items` 加分隔线（空就不加）、Services（`NSApp.servicesMenu`）、分隔线、Hide（⌘H）、Hide Others（⌥⌘H）、Show All、分隔线、Quit。
    - `role` 为 window 的菜单：前面加 Minimize（⌘M）、Zoom、分隔线，后面加分隔线、Bring All to Front，设成 `NSApp.windowsMenu`。
    - 主菜单是 NSMenu 的子类，重写 `performKeyEquivalent:`，交给 super 之前先暂时清掉这几类项的 key equivalent，super 返回后装回：和按键只差 Shift 的项（AppKit 不比 Shift，⌘⇧↩ 会连 ⌘↩ 一起拿走）；没在编辑文字时的 Undo、Redo（否则变灰的 Undo 会吃掉终端的 ⌘Z）；正在编辑文字时只带 ⌘ 的方向键项（⌘↑ 等留给输入框）。
    - 正在编辑文字（first responder 是 NSText）时，只带 ⌘ 的 C、V、X、A 项改发 `copy:`、`paste:`、`cut:`、`selectAll:` 给响应链，不调 `kelp_app_command`，validate 也直接返回 true。
    - Swift 侧判断"正在编辑文字"时（`MenuKeys.editingResponder`），只有当前事件是 keyDown 才看它的窗口，其他情况看 key window。用鼠标点菜单时，当前事件是菜单跟踪的鼠标事件，它的窗口不是正在编辑的那个；按它找的话，Edit > Paste 会粘进终端（afb 复查）。
    - Undo、Redo 从输入框沿响应链找 `undo:`、`redo:`（输入框自己不实现，直接发会抛 unrecognized selector），能不能用看它的 undoManager。
- 【已做】afb 复查第四组的建议（ABI 不变；kelp-f6 定，2026-10-22）：
  - ⌘Q 走 `kelp_app_command` 的端到端测试（ffi.rs 的 `quit_from_the_menu_asks_once`）：自动重复不执行，按下时先问，确认以后发 `QUIT`、不发 `REPLY_TERMINATE`，之后 `kelp_app_should_terminate` 返回 NOW。
  - 释放函数拿错：host.rs 的"clipboard_read_* 交回了 Rust 的字符串"补了 debug 构建的单元测试。头文件写明 release 构建不查：两边底层现在都是 malloc/free，不会崩，但仍是未定义行为。
  - 头文件的文本查询：`has_selection` 也锁活动 pane 的内核；`selection_text` 在 Select All 加满回滚时拿锁几毫秒（afb 实测 2.4–3.6 ms，机器负载 7.5–8.7）；`visible_text` 的耗时改成两次测量的范围。
  - 窗口没了以后晚到的右键菜单选择、就地编辑结果记 debug，和 sheet 晚到的回报一样。
- 【已做】第四组的 Swift 侧（`macos/KelpShell/MenuBar.swift`、`ContextMenu.swift`、`InlineField.swift`，接线在 `AppDelegate`、`Runtime`、`TerminalWindowController`、`TerminalView`；2026-10-22）：
  - 启动：`applicationWillFinishLaunching` 里建 app，取 `kelp_app_menu_spec` 建主菜单，`registerServicesMenuSendTypes([.string], [])`。这一步失败的原因先记下，到 `applicationDidFinishLaunching` 再弹提示退出：启动完成前不弹模态。第 1 阶段只有 Quit 的 `MainMenu` 删掉了。
  - 菜单项：`Runtime` 实现 `MenuCommands`，分别调 `kelp_app_command` 和 `kelp_app_validate_command`。
    - `key_window_elsewhere`：有 key window，并且它（是 sheet 的话看它挂在哪个窗口上）不是终端窗口。
    - 返回 `CLOSE_KEY_WINDOW` 时对 key window 调 `performClose:`。
    - 随状态变的标题当场拷下来，和现在显示的不同时才 `setTitle`。
    - repeat 取 `NSApp.currentEvent` 的 `isARepeat`，只在它是 keyDown 时取：鼠标点菜单时当前事件不是按键，调 `isARepeat` 会抛异常。
  - 右键菜单：`POPUP_MENU` 的 JSON 先拷下来，用 `Runtime.nextTurn`（`CFRunLoopPerformBlock`，common modes）放到下一轮弹出。菜单关掉以后，按 `mouseLocationOutsideOfEventStream` 补一次 `kelp_window_mouse_move`。
  - 就地改名：
    - `BEGIN_INLINE_EDIT` 当场拷下结构和文字，用 `InlineField` 叠一个输入框。字体是系统 UI 字体，字号和字重用 Rust 给的。
    - 上一个输入框还在时先移走它，按取消回报一次（和 winit 前端一样）。
    - `END_INLINE_EDIT` 只认当前的 id：keep 为 true 时照常提交并回报，为 false 时移走、不回报。
    - `kelp_window_free` 时还在编辑的输入框直接移走，不回报。
  - Services：`TerminalView.validRequestor` 只在发送字符串、并且有选区时接；`writeSelection` 把文字写进服务给的 pasteboard（不是通用剪贴板）。服务返回的文字不收，因为终端里没有可以替换的已提交文本。无障碍（`visible_text`）这次没接，A1 接上了（`macos-accessibility.md` §5）。
  - 【实测】在 47a55d0b 上 macos-test 104 passed, 0 failed。
    - 覆盖面：
      - `MenuBarTests`：快捷键匹配，用例照 `tests/macos_menu.rs`。
      - `ContextMenuTests`：项、能不能用、选中的回报、位置换算。
      - `InlineFieldTests`：输入框本身；另有一个用例经窗口控制器按效果开始和结束编辑，覆盖 id 对不上、上一个还在、keep 为 false、Return、Esc、关窗。还有一个用例让鼠标事件成为当前事件，它的窗口里没有输入框，key window 换成正在编辑的窗口：Paste 分给输入框，不交给 Rust。
      - `RuntimeTests` 用真库测：spec 解得开、建得出菜单；validate 拷得出 "Enter Full Screen"；不认识的 id 不能用；Quit 走 `kelp_app_command`，自动重复不执行，下一次 tick 以后调 terminate。
      - `TerminalViewTests` 测 Services，用私有 pasteboard。
    - 变异 bar58 共 12 处，各自都有测试失败：`isElsewhere` 取反、没有 key window 时算 elsewhere、repeat 不传、标题不拷、上一个输入框不回报、END 不看 id、keep 为 false 也提交、关窗时不移走输入框、结束后不清槽、Services 不看 returnType、不看选区、`writeSelection` 不看 types。
  - 【实测】进程内探针（不显示的窗口，不是 key window）：⌘.、⌃↩、⌃/、⌘Esc、⌘K、⌃Tab 交给 `window.performKeyEquivalent` 都返回 false，`window.sendEvent` 以后 TerminalView 都收到了 keyDown，没有变成 `cancelOperation:` 吞掉。其中 ⌘K 能到 TerminalView，只是因为探针绕过了主菜单：真实 app 里它是菜单上的 Clear to Start（`commands.rs:365-371`），由菜单接住，不交给终端（afb 复查）。【限制】`NSApp.sendEvent` 在真的 key window 上会不会另做处理，进程内测不到，放进 §5.2。
  - 【限制】没有自动测试覆盖的：
    - 弹出右键菜单：`popUp` 会真的显示菜单。
    - sheet 是 key window 时的 `key_window_elsewhere`，以及 `CLOSE_KEY_WINDOW`：都要 key window。
    - 菜单在 `applicationWillFinishLaunching` 里建：要启动 app。
    - 这些都放进 §5.2。
  - 【待验证】`validRequestor` 被问得有多频繁。`has_selection` 已经改成不拿内核锁（下一条），问得再多也不卡主线程。
- 【已做】`kelp_window_has_selection` 不再拿内核锁（ABI 不变；kelp-f6 定，2026-10-22）：
  - 原因【实测，afb】：复查菜单的 Swift 侧时，大量输出下这个调用 p99 2.1 ms、最长 4.0 ms，在主线程上（Services 的 `validRequestor` 会调）。
  - 改成读活动 pane 上一帧画出来的快照里的 `selection`（`ViewText::has_selection`），和 `visible_text` 一样。和内核的 `has_selection` 不一致的地方：最多落后一帧，窗口没在画时停在最后一帧；选区整个滚出视口时是 false（快照里的选区截在视口里），Services 不亮（kelp-f6 接受，kelp-core 不加字段）。
  - 菜单校验 Copy 的 `Session::has_selection` 不改，仍然读内核：⌘C 要先过菜单校验，读快照的话选完再滚走，⌘C 会没反应。
  - 耗时【实测】：pane.rs 的 ignored 测试 `has_selection_latency_under_output`，release；子进程 `exec yes`，主线程每 8 ms 取一次快照，中间问 2 万次。2026-10-22，Apple M5，loadavg 9.5–14。改前 3 次：p99 94–117 µs，p999 0.19–0.33 ms，最长 0.76–1.6 ms（更早单独跑的一次 p99 257 µs、最长 50 ms）。改后 3 次：p99 84–125 ns，最长 9–12 µs。p50 是 0–41 ns，在计时器的分辨率附近。
  - 测试：`view_text_reads_the_drawn_snapshot_and_the_core_selection` 加了：取快照前后、清掉选区、再全选各落后一帧；另一个线程拿着内核锁 2 s 时 500 ms 内返回。ffi.rs 里 Select All 之后先画一帧再问。
- 【已做】拖放（ABI 版本 6；kelp-f6、kelp-e2 同意，2026-10-22）：
  - `kelp_window_drop_files(win, x, y, paths, count)` 和 `kelp_window_drop_text(win, x, y, text)`。有文件 URL 只交文件，没有时交第一项文字，由 Swift 判断。
  - 文件：和 winit 前端一样粘贴转义后的路径（`paste::escape_paths`）。文字：和粘贴一样，bracketed paste、有风险先确认。
  - 粘进落点下面的 pane（`Session::files_dropped_at`、`text_dropped_at`），落在分隔线、tab 栏、网格外时是焦点 pane；不改焦点，和 Terminal、iTerm 一样（kelp-f6 定）。当场粘贴，不像 winit 前端那样攒到 tick：winit 拿不到松开的位置，照旧粘进焦点 pane。
  - 上限（kelp-f6 定）：整批收或者整批不收。超过 1024 个文件，或者有一个路径是 NULL、空串、长度达到 PATH_MAX、不是绝对路径时一个都不粘，只记一条 debug（只记个数）。原来定的是跳过坏的、粘剩下的，ac9 复查时指出少粘一个参数、后面接 `rm`、`mv` 时看不出来，改了。
  - 两个函数返回 bool：粘了（有风险、挂上了确认也算）返回 true；被拒、确认开着、pane 已退出返回 false。Swift 的 `performDragOperation` 照它返回。
  - `$'…'` 的转义只保证 POSIX 类 shell（bash、zsh、ksh）。
  - 第一版不收只有图片数据的拖放和 file promise。【推断】file promise 以后可以由 Swift 先接到临时目录，再走 `drop_files`；纯图片数据可以复用 ⌘V 存图片那条路。
- 【已做】"减少透明度"（ABI 版本 8；kelp-f6、kelp-e2 同意，2026-10-22）：
  - `kelp_app_set_reduce_transparency(app, reduce)`，和 `kelp_app_set_reduce_motion` 一样在 app 上，可以每轮推，没变时什么也不做。Swift 在 `Runtime.pushSystemState`（建窗口之前）和 `accessibilityDisplayOptionsDidChange` 里推（4a-1b）。
  - 规则搬进 appcore 的 `Session::sync_opacity`，winit 和 Swift 用同一套：开了"减少透明度"或窗口在原生全屏里（`set_titlebar` 的 `fullscreen`）时透明背景退回不透明；系统有玻璃、没开"减少透明度"时能用玻璃侧栏。winit 前端只推两个事实（`set_reduce_transparency`、`set_glass_supported`），不再自己算。【事实】和 winit 原来的规则等价：它每轮推标题栏，`fullscreen` 读的也是 styleMask 的 FullScreen 位。
  - Native 下 `fullscreen` 由 Swift 在 `windowWillEnterFullScreen` 里填（kelp-e2），所以进全屏动画一开始就退回不透明。
  - 测试：appcore 的 `opacity_follows_reduce_transparency_and_fullscreen`（建窗口之前推的值也生效、两个条件都撤掉才恢复、别的窗口的标题栏不算）；ffi.rs 的 `reduce_transparency_turns_the_background_opaque`（配置 0.8，经 C ABI 开关，窗口背景的不透明度在 1 和 0.8 之间切，没变时不发）。
  - Swift 侧（`macos/KelpShell/Drop.swift`，2026-10-22）：
    - `TerminalView` 注册 `.fileURL`、`.URL` 和 `.string`。`draggingEntered`、`draggingUpdated` 只看类型，不读内容，也不问 Rust：有文件 URL，或者有文字或 URL 并且不是 file promise 时返回 `.copy`，否则返回 `[]`。窗口开着 sheet（确认、提示）时返回 `[]`，Rust 这时也不收（ac9 复查）。别的拒收（pane 已退出、路径不合要求）要等松开才知道，指针照样带 + 号，松开后弹回。
    - `performDragOperation` 才读内容：有文件 URL 就只交文件，否则交第一项文字，没有文字时交 URL 的 `absoluteString`（只带 URL 的拖动，ac9 复查）。空文字不交；只有图片数据的不交；file promise 连带它的文字也不交，因为那段文字多半是文件名，粘进去不是用户想要的。坐标换成原点在左上角，只有它返回 Rust 的结果。
    - 路径用 `withUnsafeFileSystemRepresentation` 取，各拷一份 C 字符串，调完释放。
    - 【实测】APFS 不允许不是 UTF-8 的文件名（`touch` 报 Illegal byte sequence）。用这样的字节构造 `URL` 时，`URL(fileURLWithFileSystemRepresentation:)` 当场把它换成 U+FFFD，交给 Rust 的就不是原来的路径了。【限制】【待验证】非 APFS 的卷（SMB、NFS）上如果真有这样的文件，拖进来粘的路径是错的；Finder 给的 URL 是不是也这样，没有验证。
    - 【实测】macos-test 110 passed, 0 failed（ac9 复查后的跟进，2026-10-22）。
      - `TerminalViewTests` 用私有 pasteboard 和一个只实现了 pasteboard、位置两样的 `NSDraggingInfo`，覆盖这些情况：文字、Finder 文件（同时带文字）、浏览器链接（URL 加文字）、只带 URL、只有图片、file promise 带文字、空文字、空 pasteboard、Rust 返回 false、开着 sheet（窗口子类指定 `attachedSheet`，不真的挂 sheet）。
      - `RuntimeTests` 把路径数组和文字交给真库：超过 1024 个、太长的都交得过去，没有 pane 时返回 false。这只能说明指针和 C 字符串的生命周期没问题，看不出交了什么，所以另有一个用例把 `kelp_window_drop_files` 换成读回数组的闭包（`TerminalWindowController.dropFilesC`），核对 handle、坐标、个数、顺序和每个路径的字节（含空格、换行、中文）。开着 tab 时 Rust 粘什么、超过上限时拒收，由 kelp-ffi 的 `drops_paste_escaped_paths_and_text` 验证：Swift 测试里开 tab 要起 login zsh，得在进程级改 HOME、SHELL、ZDOTDIR，不在 xctest 里做。
      - 变异 bar59 共 11 处，跟进时的 bar61 共 6 处（count 改成 0、少交最后一个路径、不看 sheet、不注册 `.URL`、`accepts` 不认 `.URL`、`read` 不读 URL），各自都有测试失败。
    - 【限制】真的拖动（系统的拖动会话、指针上的 + 号、拖到后台窗口）进程内做不了，放进 §5.2。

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
- **Session API 从第一天起按 `WindowId` 区分窗口**：现在只有一个窗口，但第 0 阶段拆出来的 `Session` 方法都带 `WindowId`，第 4b 阶段做多窗口时不用再改签名。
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
- **Swift 收到 wakeup 之后**：用 `CFRunLoopSource` 加 `CFRunLoopWakeUp`（或 `DispatchQueue.main.async`），在主线程调 `kelp_app_tick(app, &delay_s)`。
  - tick 依次处理 MainQueue、计时器（闪烁、agent、去抖、自动滚动）、待生效的网格变化；
  - 返回下次要醒来的时间，Swift 用一个 `CFRunLoopTimer` 定时。
  - 这一步替代 winit 的 `about_to_wait` 加 `WaitUntil`。
- **run loop mode**：
  - tick 和帧回调要注册在 common modes 里，这样菜单打开时、live resize 时（eventTracking）、sheet 弹出时和 `applicationShouldTerminate` 返回 later 之后（modalPanel）仍然能跑；只注册在 default mode 的话，退出确认会卡住。winit 的 observer 也注册在 common modes。
  - 【实测】`macos/KelpShell/TickDriver.swift` 的 source 和 timer 都在 common modes；`TickDriverTests` 在 eventTracking、modalPanel 下跑主 run loop，signal（包括从别的线程）和定时都能唤醒 tick。改成只注册 default mode 时 3 个测试失败。

### 3.3 Host 调用：效果队列和同步查询，以及重入

Rust 调 Swift（`trait Host`，C 侧是 `kelp_host_s` 里的函数指针，§3.6）只有两种形式：

- **效果**：所有通知都是效果，包括 `REQUEST_FRAME`、`SET_TITLE`、`SET_CURSOR_SHAPE`、`SET_IME_RECT`、`DOCK_BADGE` 这类不会转 run loop 的，以及 `SHOW_DIALOG`、`POPUP_MENU`、`REPLY_TERMINATE` 这类会转 run loop 或要等用户操作的。
  - 效果分整个 app 的和某个窗口上的，窗口上的带 `WindowId`（划分见 §3.6）；
  - Session 在借用期间只把它们推进队列（appcore 的 `host::EffectQueue`）；
  - 每个 `kelp_*` 调用释放借用之后，由前端派发，这时 Swift 可以同步调回 `kelp_*`。
- **同步调用**：只放两类。一是带返回值、必须当场回答的查询（剪贴板读）；二是 Session 之后还会读回来的外部状态的写入（剪贴板写，见 (e)）。
  - 在 Session 被借用期间调用，**前端在里面不能调回 `kelp_*`**，也不能转 run loop，写进头文件注释，kelp-ffi 在 debug 构建里检测到就 panic；
  - 剪贴板读是同步查询，没有 `CLIPBOARD_READ` 加 `kelp_clipboard_result` 的异步往返。

**效果队列的规则**（第 0 阶段第 7 步，winit 前端也走同一套）：

- (a) 派发一直取到队列为空。派发某个效果时前端调回 `kelp_*`，新产生的效果**追加到队尾**，由这一次派发接着取完，不嵌套派发。整体顺序就是产生的顺序。嵌套调用派发是前端的错：debug 构建断言（`nested effect dispatch`），release 构建直接返回，效果留给外层取。
- (b) 效果的缓冲区两块交换着用，稳态下不分配内存（和 `MainQueue` 一样）。
- (c) 同步调用见上：在借用期间调用，前端不能回调。
- (d) 按键写 PTY 不是效果，留在 Session 内部，按键的热路径不经过队列。
- (e) 为什么不需要同步通知：Session 要的窗口几何（尺寸、缩放、标题栏度量）和全屏状态由前端推送进来，不用在借用期间去问；输入法的 `firstRectForCharacterRange` 由 Swift 用最近一次 `SET_IME_RECT` 缓存的值回答，不回调 Rust。所以通知晚到"这次调用返回之后"没有可见的差别，统一排队即可。
  - 例外，原则是"**Session 自己之后还会读回来的外部状态，写入必须同步**"：现在只有剪贴板写（复制选区、OSC 52、右键 Copy Link），是 Host 的同步方法 `clipboard_write`，不是效果。排进队列的话，同一批消息里先 ⌘C（或程序发 OSC 52）再 ⌘V，粘贴读到的是复制之前的内容（afb 复查 7.2 时发现）。剪贴板写不转 run loop、不回调 Session，符合 (c)。
- 派发效果和执行同步调用时**不得持有内核锁**（终端内核的 mutex），debug 构建断言。【已做】kelp-term 的 `sync::FairMutex` 拿锁时给本线程计数（`sync::held_here`），两处断言它是 0：appcore 里 Session 手里的 Host 包了一层 `host::Unlocked`，每次调 Host 前断言；kelp-ffi 派发效果前、每个 `kelp_*` 的 `entry` 里（Swift 调进来时）都断言（`host::assert_no_kernel_lock`）。两边各有拿着锁调用时 panic 的测试；`entry` 那一处要在主线程上调，panic 又出不了 `extern "C"`，所以 ffi.rs 的 `entry_rejects_a_held_terminal_lock` 起一个子进程，断言它拿着锁调 `kelp_window_has_selection` 时 abort，stderr 里有断言的消息（只在 debug 构建跑）。
- 【已做】kelp-ffi：Session 放在 `RefCell` 里，同步回调期间调回 `kelp_*` 借不到，debug 构建 panic；派发中被调回时不嵌套派发；`tests/ffi.rs` 在主线程上经 C ABI 覆盖重入、在效果回调里释放窗口、wakeup 合并。

**异步 confirm**（第 0 阶段就改，winit 前端也走同一套）：

- 所有确认都改成"请求 id + 结果回调"：Rust 发 `SHOW_DIALOG{id, kind, ...}`，前端用 sheet 显示，用户选完后调 `kelp_dialog_result(win, id, button, text)`。
- 同一个窗口同时只有一个确认框（正在显示或者在排队）：
  - 新请求替换旧请求，旧请求按取消回复；旧的已经显示时发 `DISMISS_DIALOG{id}` 收起。发出以后 Rust 自己算它已经收起（winit 前端在收起后当场回报一次取消），不等前端的完成回调：回调万一不来，队列也不会卡住。前端的完成回调要是也来了，按重复处理，id 已经过期，没有副作用；
  - 如果新请求和当前的种类、目标都相同，忽略新请求。例外：系统发起的退出遇上 ⌘Q 弹出的退出确认时并进去，确认结果同时答复系统。
- 系统发起的退出一来就把 app 带到前面（效果 `ACTIVATE`），不管确认框是马上显示、排在提示后面，还是并进了已有的退出确认。
- 结果回来时重新校验前提（比如要关的 tab 还在不在），不成立就当取消。tab 关掉时，针对它的确认（关它、往里粘贴、给它改名）收起，按取消处理；切走 tab 时撤掉粘贴确认。
- 退出确认也走这条路：`applicationShouldTerminate` 返回 `.terminateLater`，Rust 用排队效果 `REPLY_TERMINATE{ok}` 回复。
- 只是告知的提示（配置问题、缺字体、GPU 丢失、Settings 打不开、移动 tab 失败）和确认框排同一个队：一个窗口一次只挂一个 sheet，前端收起时回报，Rust 再发下一个，不依赖 AppKit 怎么排 sheet。同一种提示还在排队时用新的内容换掉旧的；正在显示的不动。
- 回报的约定：确认框只经 `kelp_dialog_result(app, id, …)` 回报，提示只经 `kelp_sheet_ended(app, id)` 回报；用 `kelp_sheet_ended` 回报确认框是前端的错，debug 构建断言。sheet 的 id 在整个进程里递增，多窗口时 (窗口, id) 也不会撞号。
- 确认在问时（正在显示或者在排队）不接受新的粘贴，记一条 debug：sheet 是 key window，菜单不会拦 Paste，不拦的话有风险的粘贴会换掉正在问的确认（换掉系统的退出就等于答复不退），没风险的会直接写进 sheet 后面的程序。改名输入框里的 ⌘V 走输入框自己的 `paste:`，不受影响。
- 日志和 Debug 里不打粘贴原文、链接全文和改名的标题：粘贴、标题只给字节数，链接只给 scheme 和长度（`sanitize::uri_for_log`）。
- 状态机在 appcore 的 `dialog`（`Sheets`），winit 前端已经接上（第 0 阶段第 6 步）。
- **预期的行为变化**：winit 前端里关 tab、退出、打开链接的确认从模态对话框（runModal）变成 sheet。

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
                              double x, double y, uint8_t click_count);              // 点，左上原点；click_count 来自 NSEvent
void kelp_window_mouse_move(kelp_window_t, double x, double y, uint32_t mods);
void kelp_window_mouse_exit(kelp_window_t);
void kelp_window_scroll(kelp_window_t, double x, double y, double dx, double dy,
                        uint8_t flags /* precise */, uint8_t phase, uint8_t momentum_phase, uint32_t mods);
void kelp_window_resize(kelp_window_t, double w_pt, double h_pt, double scale);
void kelp_window_set_focus(kelp_window_t, bool);
void kelp_window_set_occluded(kelp_window_t, bool);
void kelp_window_set_titlebar(kelp_window_t, const kelp_titlebar_s *); // 高度、红绿灯矩形、是否全屏
void kelp_app_set_system_appearance(kelp_app_t, bool dark);         // 系统明暗是 app 级的
void kelp_window_drop(kelp_window_t, const char *text, bool is_paths);
void kelp_app_set_active(kelp_app_t, bool active);                  // 代替每轮拉取 app_is_active

// 文本查询（Services、无障碍、第 2 阶段 NSTextInputClient 的 selectedRange / attributedSubstring）
kelp_string_s kelp_window_visible_text(kelp_window_t);
kelp_string_s kelp_window_selection_text(kelp_window_t);
bool          kelp_window_selected_range(kelp_window_t, uint64_t *loc, uint64_t *len);   // 第 2 阶段定语义
kelp_string_s kelp_window_text_in_range(kelp_window_t, uint64_t loc, uint64_t len);       // 同上
```

- **按键**：
  - 照 Ghostty 传原生 keycode，由 Rust 用一张表映射到中立的物理键。macOS 的 keyCode 约 110 个，用 HIToolbox `Events.h` 里的常量手写，不拷 Chromium 的表。
  - appcore 的中立类型（kelp-99 定，放 appcore，不进 kelp-core）：`KeyInput{event: kelp_core::KeyEvent, physical: PhysicalKeyId(u32), repeat}`、`ImeInput`、`PointerInput`、`ScrollInput{Lines|Pixels, phase, momentum}`。
  - `HeldKeys` 改为以 `PhysicalKeyId` 为键。
  - 左 Option 当 Alt、右 Option 出字符的规则，由 Swift 算出 `consumed_mods`，Rust 再按配置判断。
- **输入法**：commit 单独一个函数，不像 Ghostty 那样当作 keycode=0 的按键。Kelp 现在本来就把 `Ime::Commit` 和按键分开处理（`app.rs:1626-1665`）。
- **Swift 的 keyDown 流程**：照 Ghostty `SurfaceView_AppKit.swift:1101-1270` 的结构，并照它注释里的坑处理：
  - mods 不变时复用原 NSEvent（否则韩文输入会坏）；
  - 用 `performKeyEquivalent` 配合 `key_is_binding` 区分菜单快捷键和终端输入；
  - 菜单的 key equivalent【实测，进程内合成 NSEvent 走 `NSMenu::performKeyEquivalent`，照 kelp-platform `tests/macos_menu.rs` 的做法，2026-10-21 kelp-99】：
    - AppKit 拿 `charactersIgnoringModifiers` 去比，它不忽略 Shift。所以带 Shift 的字母要写成大写（⇧⌘D 写 "D" 加 Shift。写成 "d" 加 Shift 的话，按 ⇧⌘D 匹配不上，按 ⌘D 反而会触发它，因为 AppKit 也不检查事件少了 Shift），带 Shift 的符号写 Shift 之后的字符（"<"、"{"）。appcore 的命令表已经这样写，菜单照表里的字符建，不要再转小写。
    - Option、Control 是严格比的：⌘⌥↑、⌘⌃↑ 不会和 ⌘↑ 互相抢，⌘⌃= 不会和 ⌘= 互相抢。
    - 事件少了 Shift 照样命中：带 Shift 的 "{" 项，不带 Shift 的 "{" 事件也触发。Shift 改变不了的键（回车）带 Shift 装进菜单的话，⌘⇧↩ 会连 ⌘↩ 一起拿走。【已做】kelp-platform 的 `KelpMainMenu` 在 `performKeyEquivalent:` 里严格比较 Shift（kelp-shell.md §10.3"修饰键严格匹配"），Zoom Pane 的菜单项因此显示 ⌘⇧↩。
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
  - **空闲时不要帧**（kelp-b1 2026-10-22）：定时醒来（`Session::timer_fired`、`tick`）只在画面真的变了时要帧。以前有三处不管变没变都要一帧，空闲的 tab 在 shell 出提示符约 1 秒后还会多画 1–2 帧：
    - `timer_fired` 一律重画：最早只有动画一种定时时留下的。现在动画和失败帧的重试由 `tick` 的 `Wake::Now` 要帧，闪烁、滚动条、agent 各自在 `tick` 里判断，`timer_fired` 只管到点的重试。拖窗口边缘按住不动时每 300 ms 醒一次（kelp-render.md §5），以前每次都多画一帧。
    - 进程探测的结果（`MainMsg::AgentProbe`）：有输出就探测，每秒最多一次，结果多半和上次一样。现在比较前后画出来的 agent 部分（`Pane::agent_view`：状态、tab 图标、bypass 标记，不比 `since`），没变就不重画。
    - `agent_timers`（补探测、补算后备标题、融合窗口到点）：比较醒来时刻之前一刻和现在画出来的 agent 部分，变了才重画。补算的标题变了由 `title_changed` 自己重画。
    - 测试：kelp-appcore `agent_wakeups_draw_only_when_the_tab_changes`（5 个变异都被抓到）；Swift `RuntimeTests.testAnIdleTabCostsNothingInEitherFramePath`（等屏幕上出现提示符以后空闲 3 秒 0 帧）和 `testTheEndOfALiveResizeAsksForAFrame`（拖动中按住 0.5 秒 0 帧）。【实测】把 `timer_fired` 的一律重画加回去，这两个 Swift 测试都失败。
    - 【推断】winit 前端里，动画的那一帧以前在 `new_events` 里就请求，现在要等同一轮的 `about_to_wait` 里 `tick` 返回 `Wake::Now` 才请求。都在同一轮事件循环里，应该看不出差别，没有实测。
  - **返回值**（1b 定，kelp-99、kelp-f6 同意）：true 表示"下一个 vsync 还要画"，只包括逐帧要画的事：侧栏滑动和拖到待收起时的跟随、失败帧的前 3 次立即重试（`FrameRetry`）、玻璃切换 opaque 时那一帧的 hold。
    - 自己有节拍的事不并进来，照旧走 `kelp_app_tick` 给的定时，到点发 `REQUEST_FRAME`：tab 上的 spinner（【事实】`SPINNER_FPS` 是 8，跟着 120 Hz 的 vsync 画就是白画 15 倍）、光标闪烁、自动滚动、滚动条隐藏、退避以后的重试（`retry.at`）。
    - 实现：`kelp_window_frame` 在 `call_window` 的闭包里先 `Session::frame`，再 `Session::take_frame_wanted(win)` 取走这个窗口的标志当返回值。必须在闭包里、`settle` 之前取：`settle` 的 flush 最后会把留着的标志合成 `REQUEST_FRAME`（`ffi::the_display_link_draws_on_while_the_sidebar_slides` 断言返回 true 的那一帧之后不再收到 `REQUEST_FRAME`）。
    - 派发效果时嵌套的调用又要了帧的话，照样会发 `REQUEST_FRAME`，Swift 当成"确保在跑"，不会在同一个 vsync 里多画一帧。
    - winit 前端不变：`Session::frame` 签名没改，它照旧用 `take_frames_wanted`。
    - `target_ts` 现在只给测量用（`frame-stats` 记 slack）。侧栏动画以后可以按它取相位，这次没做。
- **resize**（2026-10-22 kelp-b1 和 kelp-99 对齐）：
  - Swift 的 TerminalView 在 `setFrameSize:` 里先调 super，再调 `kelp_window_resize(win, bounds 宽, bounds 高, backingScaleFactor)`；也可以照 winit 用 frame-changed 通知（【事实】winit 0.30 在 `NSViewFrameDidChangeNotification` 的 `frameDidChange:` 里发 `Resized`），两种都在同一个调用栈里。scale 变了（`viewDidChangeBackingProperties`）也调它。
  - kelp-ffi 只转给 `Session::resize_view`：按 scale 把点换成像素，取整和 winit 一样四舍五入；scale 变了先换 scale；再走 `Session::resized`，**当场画好这一帧**。所以之后**不要再调** `kelp_window_frame`，否则每一步 live resize 画两帧，present 走事务时每帧都要等。换 scale 时也只画一帧（`session::tests::resize_view_draws_one_frame_at_the_rounded_size`）。
  - 这样新帧和窗口尺寸变化落在同一个 CA 事务里，和现在 winit 下 `Resized` 的处理一样；
  - `presentsWithTransaction` 的切换逻辑留在 kelp-render 里不变。
  - 【待验证，手动】Swift 窗口拖边缘时内容不落后、不抖：在第 1 阶段的手动验收里（§5 表格"改尺寸不拉伸不抖"）。
- **wgpu 怎么拿到 layer**：
  - 【事实】wgpu 30 有两个入口：
    - `SurfaceTargetUnsafe::CoreAnimationLayer(ptr)` 直接用调用方给的 CAMetalLayer（wgpu-hal `metal/surface.rs:46-49`）；
    - `RawHandle(AppKitWindowHandle{ns_view})`：如果 view 的根 layer 是 CAMetalLayer 就直接用它，否则插一个子 layer，并用 KVO 跟踪父 layer 的 bounds 和 `contentsScale`（raw-window-metal `lib.rs:344-427`）。
  - **要带 display handle**：`GpuContext` 的 instance 建的时候没有 display handle，wgpu 30 在两边都没有时拒绝建 surface（`MissingDisplayHandle`，wgpu-core 30.0.1 `instance.rs:219`），app 一启动就退出。winit 前端用 `kelp_appcore::window::surface_target`（`from_display_and_window`）；Swift 外壳自己拼 `RawHandle` 时给 `raw_display_handle: Some(RawDisplayHandle::AppKit(..))`，照 kelp-render `tests/surface_view.rs:129`。`Session::attach_window` 收到没有 display handle 的 `RawHandle` 时当场报错，说明该怎么改。【事实】d2127225 把前端改成 `from_window`（不带 display handle）以后出过这个问题，7745664b 修的；测试不开真实窗口，当时没有抓到，现在 `window::tests` 和 `session::tests` 各有一条测试。
  - 第 1 阶段传 NSView，并且 TerminalView 用默认的 layer-backed NSView：不重写 `makeBackingLayer`，也不自己设 `layer`。这和现在 winit 下的路径相同（子 layer 加 KVO），`gpu/layer.rs` 不用改。
  - 1b 起，Swift 的 view 在 `makeBackingLayer` 里返回 CAMetalLayer，传 layer 指针（`KELP_SURFACE_CA_METAL_LAYER`）：
    - `contentsScale` 由 Swift 设：建 view 时设一次，之后在 `viewDidChangeBackingProperties` 里、调 `kelp_window_resize` 之前设（`TerminalViewTests.testTheBackingLayerIsAMetalLayerAtTheWindowScale`）；
    - `drawableSize`、`contentsGravity`（topLeft）、改尺寸期间的 `presentsWithTransaction` 照旧由 Rust 在 configure 和 resize 里设（`gpu/layer.rs`），和 NSView 那条路一样；
    - view 设 `layerContentsRedrawPolicy = .never`（内容全由 Metal 画）、`layerContentsPlacement = .topLeft`（和 contentsGravity 一致）；
    - 【待验证，手动】拖边缘不拉伸、不抖、不落后，并进 §5.2 的验收。
  - 【事实】`Renderer` 已经有接受 `SurfaceTargetUnsafe` 的构造函数 `Renderer::new_unsafe`（kelp-render 04183a20），`crates/kelp-render/tests/it/surface_layer.rs` 覆盖了传 CAMetalLayer 这条路；传 NSView 那条路由 `tests/surface_view.rs` 覆盖（54d93a0b，复查中）。
- **不照搬 Ghostty 的渲染线程模型**：每个 surface 一个渲染线程、IOSurface 跨线程交换、`draw_mutex`，这些都是为渲染离开主线程服务的。Kelp 在主线程渲染，用不上。

### 3.6 Rust 到 Swift：host 回调和效果

```c
typedef struct {
    int64_t change_count;   // NSPasteboard.changeCount，剪贴板每换一次内容就变。Rust 读成 Some
    uint8_t kinds;          // 位标志：FILE_URLS=1、TEXT=2、PNG=4、TIFF=8
} kelp_clipboard_snapshot_s;

typedef struct {
    uint8_t reason;         // 0 没拒绝；1 PNG 太大（bytes 是 PNG 的字节数）；2 只有 TIFF、太大不转
    uint64_t bytes;
} kelp_png_refused_s;

typedef struct {
    void (*wakeup)(void *app_ud);                                              // 任意线程
    // 主线程。所有效果都走它，在借用释放后派发（§3.3），返回是否处理。可以调回 kelp_*。
    // 窗口上的效果带那个窗口的 win_ud，整个 app 的效果 win_ud 是 NULL（见下）
    bool (*effect)(void *app_ud, void *win_ud, const kelp_effect_s *effect);
    // 同步查询，回调里禁止调回 kelp_*。剪贴板先看类型、再只读选中的一种（见下）。
    // 前三个在主线程；clipboard_read_png 和 free_string 在任意线程（见下）
    kelp_clipboard_snapshot_s (*clipboard_snapshot)(void *app_ud);             // 只看类型，不读数据
    kelp_string_s (*clipboard_read_text)(void *app_ud);                         // UTF-8，不带结尾的 \0
    kelp_string_s (*clipboard_read_file_urls)(void *app_ud);                    // 本地文件路径的字节，每条后面跟一个 \0
    kelp_string_s (*clipboard_read_png)(void *app_ud, kelp_png_refused_s *refused); // 任意线程。PNG 字节；只有 TIFF 时 Swift 转好。太大见下
    void (*free_string)(void *app_ud, kelp_string_s);                           // 任意线程
} kelp_host_s;
```

- 效果用 `kelp_effect_s{tag, union}`，和 Ghostty 的 `action_cb` 一样；查询各自一个函数指针，带返回值。
- 枚举值只追加、不重排，用测试比对 Rust 和 C 两边的定义。
- 效果里的指针只在这次回调里有效。
- 剪贴板读（粘贴图片，`docs/research/paste-image.md`）：
  - Rust 侧是 `Host` 的 `clipboard_snapshot`、`clipboard_read_text`、`clipboard_read_file_urls`、`clipboard_png_reader`，和下面的 C 接口一一对应（`clipboard_png_reader` 返回一个调 `clipboard_read_png` 的任务）；winit 前端用 kelp-platform 的同名函数实现。接线在 `Session::paste`（⌘V）和 `Session::file_dropped`（拖放，攒到 `tick` 一次粘贴）。没有活动的 pane、它的子进程已经退出、或者有确认 sheet 在等回答时，剪贴板一样都不读；
  - `ClipboardSnapshot::change_count` 在 Rust 侧是 `Option<i64>`：None 表示平台没有版本号，这时同一份图片不复用、每次都存一份（`PasteStore::saved_for`）。macOS 总有 `changeCount`，C 接口不用表示 None；
  - `clipboard_read_text` 读第一个带文字的 item（和 arboard 3.7.0 `osx.rs:139-147` 一样），不拼接多个 item；
  - `kinds` 的位和 `kelp_appcore::paste::ClipboardKinds` 一致，Rust 用 `ClipboardKinds::from_bits` 读，不认识的位丢掉（以后 Swift 加了新类型，旧的 Rust 照样能用）；
  - Rust 先调 `clipboard_snapshot`，再用 `paste::choose_and_read` 选来源（文件 > 文本 > 图片），只读选中的那一种。剪贴板里有文本时不碰图片数据；
  - TIFF 只在平台层出现：只有 TIFF 时由 Swift（第 1 阶段之前是 kelp-platform 的 `clipboard_read_png`）用 `NSBitmapImageRep` 转成 PNG，appcore 不碰 TIFF，也不引入 image crate。大小上限：PNG 超过 64 MiB（`paste::MAX_IMAGE_BYTES`）时不拷贝；TIFF 的字节数，或者像素数×4，超过 4×64 MiB 时不转换；转换完的 PNG 再按 64 MiB 卡一次。超限时 Swift 返回 `{NULL, 0}`，并填 `*refused`：PNG 超限（拷贝前的，或者转换完的）填 `reason = 1` 和 PNG 的字节数；TIFF 的字节数或像素数超限、转换前就放弃时填 `reason = 2`，不填大小（TIFF 的字节数和估算的像素数据大小都不是用户会看到的文件大小）。其他情况不碰 `*refused`，Rust 调用前把它置零；非 0 但不认识的 `reason` 当作 2（宁可报一个不带数字的"太大"，也不要按了 ⌘V 没反应又没提示；版本对不上本来由 `kelp_abi_version` 挡住）。Rust 侧对应 `Host::clipboard_png_reader` 的任务返回 `Err(PngError::TooLarge { bytes })` 和 `Err(PngError::TooLargeToConvert)`，Session 都提示 "The image is too large to paste."（贴了没反应又没提示最让人摸不着头脑）：前者正文报十进制 MB 的大小和上限，后者不报数字，建议存成文件拖进窗口；
  - 三个 `clipboard_read_*` 返回的 `kelp_string_s` 在这里当字节串用，由 Swift 分配：
    - **没有内容一律返回 `{NULL, 0}`**，Rust 不调 `free_string`；
    - `ptr` 不是 NULL 时，Rust 用完必须调一次 `free_string`，`len` 为 0 也一样（比如剪贴板里是空字符串）。Rust 把 `len` 为 0 也当成没有内容；
    - 文本是 UTF-8。Rust 仍然校验，不合法时当成没有内容；
    - 文件路径：每条路径的字节后面跟一个 `\0`，最后一条也跟（路径里不会有 `\0`）。只要本地文件（`NSPasteboardURLReadingFileURLsOnlyKey`），路径用 `fileSystemRepresentation`，不做 Unicode 规范化；
  - 读出来没有内容（剪贴板在两次调用之间变了、文件 URL 不是本地文件、转换失败、太大）时，`choose_and_read` 去掉这个来源再选，最多读 3 次。
  - **读图片在后台线程上**（`paste-image.md` §12：只有 TIFF 时转 PNG 最慢要 4 s）。Rust 在主线程上看完类型、选中图片以后，起一个后台线程调 `clipboard_read_png`，读完、存好文件再回主线程粘贴路径。约定（kelp-e2 同意，2026-10-22）：
    - `clipboard_read_png` 和 `free_string` 可能在任意线程上调，可能和主线程上的剪贴板调用（`clipboard_snapshot`、⌘C 的写）同时进行，也可能几个 `clipboard_read_png` 同时进行（两份不同的剪贴板内容各按一次 ⌘V）。现在 Rust 只有一个读图线程，`clipboard_read_png` 之间不会同时进行，但 Swift 不要依赖这一点。`kelp_app_free` 之后不会再开始新的读，但可能还有一个 `clipboard_read_png` 在进行（或者刚开始），它返回的字符串照常用 `free_string` 释放：这两个回调不依赖 `app_ud`（见下），`kelp_app_free` 之后调到也安全；
    - 苹果文档没说 NSPasteboard 能多线程用。【实测】kelp-platform 的 `reading_while_another_thread_writes`：私有 pasteboard，读和写都在测试框架的工作线程上（没测主线程写，也没测别的进程写）。写的线程轮流写 1×1 的 PNG 和只有 2×2 TIFF 的内容，每次间隔 0.5 ms，一共 1000 次；读的线程一直读到写完。2026-10-22，Apple M5，debug 构建：我跑了 8 轮（开跑前不久 loadavg 约 10，每轮 0.84–0.88 s），每轮读 1.1–3.0 万次，其中 1×1 的 TIFF 36–187 次；afb 复跑 8 轮（kelp-f6 转述，loadavg 2.7–4，每轮 0.83–0.91 s），每轮读 2.1–3.2 万次，1×1 的 TIFF 10–222 次。16 轮都过，没有崩，也没有读到半截数据：读到的要么是没有，要么是完整的某一版。1×1 的 TIFF 就是只放了 PNG 时系统按需给出的 TIFF。不加间隔、一直写的时候，几乎每次读都返回没有。【推断】一直写时返回没有，是因为读的中途内容变了，NSPasteboard 就返回 nil。读到 1×1 TIFF，是读的一方看 PNG 时刚好被清空、看 TIFF 时内容又放好了。这两点苹果文档都没写，是从现象推的；
    - 回调里包 `autoreleasepool {}`：Rust 的后台线程上没有 pool，NSData、TIFF 这些 autorelease 对象会攒到线程退出才释放，转大图时峰值内存多出好几份图的大小；
    - 这两个回调不得依赖 `app_ud` 指向的对象：Swift 的 app 对象是 `@MainActor`，在后台线程上用它违反隔离。写成 nonisolated 的顶层函数，只碰 `NSPasteboard.general` 和 `NSBitmapImageRep`；
    - `free_string` 用 malloc/free 配对，不经过共享的表。四个读共用它，主线程的三个读返回的字符串也这样分配；
    - Kelp 写剪贴板一律立即写入，不用延迟提供数据（`NSPasteboardItemDataProvider`、`addTypes:owner:`）。否则后台读剪贴板时系统要回主线程向 Kelp 要数据，主线程如果在等这次读就死锁了【推断，未实测】；
    - 看类型和后台读之间剪贴板可能换了内容，读到的是新内容。Rust 照样粘贴，存好的文件按看类型时的 `changeCount` 记（`PasteStore::saved_for`）。`changeCount` 只增不减，旧的不会再出现，所以不会被错用。Swift 不用比对。

| 类别 | 效果（tag） | 数据 | Swift 不处理时的兜底 |
|---|---|---|---|
| 帧 | `REQUEST_FRAME` | — | 无（必须处理） |
| 窗口 | `SET_TITLE`、`SET_MIN_SIZE`、`TOGGLE_FULLSCREEN`、`SET_APPEARANCE`、`SET_BACKGROUND`、`TITLEBAR_PRESS`、`CLOSE_WINDOW`、`NEW_WINDOW`（预留） | 字符串、尺寸、明暗、颜色 | — |
| tab（第 4a 阶段，窗口效果） | `TABS_CHANGED`、`TAB_LAYOUT_CHANGED`、`BEGIN_TAB_RENAME` | tab 列表快照（JSON），每次派发前比一次、没变不发；tab 位置、侧栏宽度和折叠；`BEGIN_TAB_RENAME`。见本节末的第 4a 阶段 ABI | Rust 继续自绘 tab 栏 |
| 输入和指针 | `SET_CURSOR_SHAPE`、`SET_IME_RECT`、`IME_CANCEL`、`SET_TOOLTIP` | | |
| 提示框（排队） | `SHOW_DIALOG`、`DISMISS_DIALOG` | id、类型（confirm、notice、text_input）、文案、按钮（JSON） | 当作取消 |
| 菜单 | `POPUP_MENU`（排队；id、位置、项）、`MENU_STATE_CHANGED`（Swift 下次 validate 时重新查询） | JSON | — |
| 剪贴板 | 写走同步调用 `clipboard_write`（不是效果，§3.3 (e)）；读走同步查询 `clipboard_snapshot` 和三个 `clipboard_read_*` | | 读失败当空 |
| 外部 | `OPEN_URL`、`REVEAL_FILE`、`OPEN_TEXT_EDITOR`、`OPEN_SETTINGS_WINDOW` | 路径或 URL | Rust 自己 spawn `open` |
| Dock 和通知 | `DOCK_BADGE`、`REQUEST_ATTENTION`、`AGENT_NOTIFY`（窗口效果，ABI 14：tab、blocked 或 done、tab 标题，规则见 appcore `attention.rs`）、`BELL`、`NOTIFY`（预留） | | |
| 退出 | `QUIT`（Rust 要求退出）、`REPLY_TERMINATE{ok}`（排队，回复 `applicationShouldTerminate`）、`ACTIVATE`（系统发起的退出要确认时把 app 带到前面） | | |

所有效果都排队（§3.3）；表里标"排队"的几项是原来就排队的，第 7 步起其余的也一样。`REQUEST_FRAME` 例外，见下。

**app 的效果和窗口的效果**（第 0 阶段第 7.5 步）。Rust 侧是 `Effect::App(AppEffect)` 和 `Effect::Window(WindowId, WindowEffect)`：

- 整个 app 的（C 侧 `win_ud` 是 NULL）：`QUIT`、`REPLY_TERMINATE`、`ACTIVATE`、`DOCK_BADGE`、`REQUEST_ATTENTION`、`OPEN_TEXT_EDITOR`、`OPEN_SETTINGS_WINDOW`；
- 某个窗口上的（带这个窗口的 `win_ud`）：`SET_TITLE`、`TOGGLE_FULLSCREEN`、`SET_MIN_SIZE`、`SET_APPEARANCE`、`SET_BACKGROUND`、`SET_CURSOR_SHAPE`、`SET_IME_RECT`、`IME_CANCEL`、`SET_TOOLTIP`、`TITLEBAR_PRESS`、`POPUP_MENU`、`SHOW_DIALOG`、`DISMISS_DIALOG`、`AGENT_NOTIFY`（点通知时要切到这个窗口的 tab）。前端找不到这个窗口（已经关了）时丢掉，记 debug；
- 判断的原则：要落在某个窗口、视图上的（窗口属性、view 上的指针和输入法、挂在窗口上的 sheet 和菜单）是窗口的；作用于整个进程或别的窗口的（Dock、退出、前台、设置窗口、外部程序）是 app 的。表里预留的效果到实现时按这条归类；
- sheet 的状态机（appcore `dialog::Effect`）交出来的事按这条转换：挂上、收起是窗口的，`ACTIVATE` 是 app 的（`EffectQueue::push_sheets`）；
- `REQUEST_FRAME` 属于窗口，但不排进队列：Session 在每个窗口上记一个标志，一轮里请求多少次都只算一次。一次调用可能弄脏别的窗口（重载配置、换主题会让所有窗口都要重画），所以由 Session 给出"哪些窗口要画"：前端每次派发完调 `Session::take_frames_wanted(&mut Vec<WindowId>)`，取走所有窗口的标志（列表复用，稳态不分配）。winit 前端对列出的窗口 `request_redraw`；kelp-ffi 给每个列出的窗口合成一个 `REQUEST_FRAME`，带它的 `win_ud`。

Swift 调进 Rust 的其他入口：

- `kelp_command(app, win, id)`：菜单项和右键菜单项被选中时调。
- `kelp_command_enabled(app, win, id)`：`validateMenuItem` 时调。
- `kelp_command_title(app, win, id) -> kelp_string_s`：也在 `validateMenuItem` 里调，和 `kelp_command_enabled` 并列。返回随状态变的标题（Hide/Show Sidebar、Enter/Exit Full Screen），空串表示用 spec 里的标题；和现在的不同时 Swift 才 `setTitle:`。Rust 侧是 `commands::menu_item_title`（`kelp-shell.md` §10.2）。
- `kelp_app_menu_spec(app) -> kelp_string_s`：菜单的 JSON，第 3 阶段用。
- `kelp_dialog_result`。
- `kelp_app_should_terminate(app) -> NOW | CANCEL | LATER`。
- `kelp_config_open(app)`、`kelp_config_event(app, json)`、`kelp_config_close(app)`：第 5 阶段的 Settings（kelp-ac 起草，kelp-f6、kelp-99 已对齐，2026-10-22；ABI 版本 10，以 `kelp.h` 为准）。
  - 和 winit 前端用同一个 `SettingsWindow`（kelp-appcore 的 settings 模块）：open 返回整窗状态的 JSON，界面的操作编成 JSON 事件交给 event，要刷新时返回新的状态，否则 `{NULL, 0}`。
  - 改设置写进 `kelp_app_new` 给的配置文件，由现有的热重载生效。"Open Settings File" 由 Rust 处理，效果在 event 返回前派发。
  - 状态挂在 app 上：设置窗口一个进程一个，和 4b 的多窗口不冲突。
  - 窗口开着时配置被别处改了，Rust 不主动推，窗口回到前面时 Swift 发 `refresh` 重新取，和 winit 版一样（kelp-f6 定）。要实时同步时再加效果。

#### 第 4a 阶段：原生 tab 栏和侧栏的 ABI（kelp-99 起草，kelp-f6、kelp-e2 已对齐，2026-10-22；Rust 侧已做，ABI 版本 7，以 `kelp.h` 为准）

前提【事实】：§5 的 4a 接口约定（窗口效果、按 TabId、Rust 给右键菜单内容、chrome 模式在建窗口时定）；tab 状态的显示按 kelp-app.md §6.4（kelp-ac 的 dev/kelp-tab-status，加了 `DoneSeen`，tooltip 由 `TabStatus::tooltip(bypass)` 给出）。

**1. chrome 模式**

- `kelp_window_config_s` 末尾加 `uint32_t chrome`：`KELP_CHROME_DRAWN = 0`（第 4a 阶段之前的 Swift 版和测试用，行为不变）、`KELP_CHROME_NATIVE = 1`。结构体变成 48 字节，ABI 版本 7（拖放占了 6）。不认识的值 `kelp_window_new` 返回 NULL。
- Native 时 Rust：
  - 不生成 tab 栏、侧栏的 UiList，不做它们的命中测试和 hover、tooltip；
  - Metal view 只是终端区，铺满 view，不留 tab 栏和侧栏的位置；
  - 不画 spinner，也不为 spinner 的 8 fps 定时请求帧（spinner 由 Swift 用 `NSProgressIndicator` 或 Core Animation 转）；
  - 不发 `TITLEBAR_PRESS`。Metal view 放在原生标题栏、toolbar 下面，不被盖住（liquid-glass.md：玻璃不盖在 Metal 上），所以标题栏几何用不上。`kelp_window_set_titlebar` 仍要在显示窗口后和进出全屏时调：第一次调用还要定下网格、提示启动时的配置问题，调用顺序也有断言（写 Rust 侧时发现，kelp-e2 同意）；菜单的 Enter/Exit Full Screen 按 `fullscreen` 显示（变异核对时发现，原来写的"只调一次、传全 0"会让全屏时菜单仍显示 Enter Full Screen）。height 和红绿灯传 0，传了 Rust 也不用，记 debug。
  - `SET_MIN_SIZE` 只算终端区（这个 view），不含侧栏和 toolbar（`chrome::native_min_size`）。Swift 给终端区的 view 加最小宽高的约束，侧栏用 `NSSplitViewItem.minimumThickness`，由 AppKit 合出窗口的最小尺寸（kelp-e2 的做法，【推断】做的时候实测）。
  - `SET_BACKDROP` 的 `has_glass` 恒为 false（侧栏不在 Metal 里，不用挖洞），`blur` 照旧。
- Native 时配置项 `window.sidebar_glass`：true 用系统 sidebar（26+ 是玻璃，14/15 是 `NSVisualEffectView`），false 用主题背景色的纯色（kelp-f6 定）。这个值放进下面的 `TAB_LAYOUT_CHANGED`。

**2. Rust → Swift：三个新的窗口效果**

| tag | 数据 | 什么时候发 |
|---|---|---|
| `TABS_CHANGED = 26` | `string`：JSON，见下 | 快照和上次发出的不同（两种 chrome 都发；Drawn 用来建无障碍元素、点通知切 tab，2026-10-24） |
| `TAB_LAYOUT_CHANGED = 27` | `kelp_tab_layout_s`，见下 | `kelp_window_new` 返回前一次（和外观、背景色一起），之后配置重载或侧栏状态变了 |
| `BEGIN_TAB_RENAME = 28` | `id`：TabId | 菜单或右键菜单的 Rename Tab；Swift 在这个 tab 上进入就地编辑 |

`TABS_CHANGED` 的 JSON（UTF-8，只在这次回调期间有效；标题可能带路径、主机名，Swift 不写进日志）：

```json
{"active": 5,
 "tabs": [{"id": 5, "title": "zsh", "status": "working", "tooltip": "Working\nPermissions bypassed", "exited": false}]}
```

- `id`：TabId，u64。`active`：活动 tab 的 id，没有 tab 时是 null（关窗口途中）。
- `title`：已经去掉 agent 的状态字形（`display_title`），Swift 原样显示。
- `status`：null（Idle，不显示图标）、`"working"`、`"blocked"`、`"done"`（醒目的圆点）、`"done_seen"`（淡色的勾）、`"error"`。图标照 kelp-app.md §6.4 的表。以后加的值 Swift 不认识时当 null。
- `tooltip`：状态图标上的 tooltip，status 为 null 时也是 null。可能两行（第二行 "Permissions bypassed"）。文案在 Rust 里，Swift 不拼。VoiceOver：label 是 title 接上 tooltip 的每一行（"claude, Waiting for you"），不设 value（A1，`macos-accessibility.md` §3）。
- `exited`：所有 pane 的子进程都退出了，标题用淡色。
- 快照的规则：标题取焦点 pane 的，状态汇总所有 pane（现在的 `tab_bar_model`）。
- 什么时候算：kelp-ffi 每次派发效果前调 `Session::sync_native_chrome`（草案里叫 `sync_tabs(win)`），和上次发出去的逐项比，不同才发。比的时候不克隆标题，但 `tab_shown` 每个 tab 会收集一次 pane 的状态（一个小 Vec，和自绘 tab 栏每帧的 `TabBarKey` 一样）。所以每个 `kelp_*` 调用最多发一次。
  - 不按"每轮 tick 最多一次"：`kelp_tab_select` 之后要马上发出新的 active，等到下一次 tick 原生 tab 栏会慢一拍。频率的上限一样由"没变不发"挡住。
  - 每次调用比一遍的代价见第 4 节的【实测】：每个 tab 约 70 ns。
- Swift 收到后整份替换自己的模型；hover、拖动中、就地编辑中这些状态都在 Swift 那边，不在快照里。

`kelp_tab_layout_s`：

```c
/* kelp_tab_layout_s: size 16, align 4; position 0, collapsed 1, sidebar_glass 2, width 4, min_width 8, max_width 12 */
typedef struct {
    uint8_t position;    /* kelp_tab_position_e：TOP = 0、LEFT = 1、RIGHT = 2 */
    bool collapsed;      /* 侧栏折叠着；position 为 TOP 时无意义 */
    bool sidebar_glass;  /* 见第 1 节 */
    float width;         /* 侧栏宽度，pt */
    float min_width;     /* MIN_SIDEBAR，给 NSSplitViewItem.minimumThickness */
    float max_width;     /* MAX_SIDEBAR，给 maximumThickness */
} kelp_tab_layout_s;
```

- 宽度和折叠状态的来源仍是 Rust 的状态文件（kelp-shell.md §4.2），不用系统的 state restoration：Win/Linux 共用一份，也不会有两个来源打架。Swift 不给 split view 设 `autosaveName`。（kelp-f6 定，§1.4 的待定就此关掉。）
- Swift 按它设好以后不回报（不调下面的 `kelp_window_sidebar_changed`）；回报了 Rust 也会因为值没变什么都不做。

**3. Swift → Rust：新的调用**（都在主线程，`win` 是这个窗口；id 不在列表里（快照之后 tab 已经关了）时什么都不做，记 debug）

```c
void kelp_tab_select(kelp_window_t win, uint64_t id);
/* 点 ×、中键：照 ⌘W 的规则，里面有任务在跑时先确认（SHOW_DIALOG）。 */
void kelp_tab_close(kelp_window_t win, uint64_t id);
/* tab 栏上的 +，同菜单的 New Tab。 */
void kelp_tab_new(kelp_window_t win);
/* 拖动排序松手：把 id 挪到 to（挪完它就在 to，和 TabList::move_tab 一样）。to 是按 Swift 最后
 * 收到的那份 TABS_CHANGED 算的下标：tab 的增删都在主线程的 kelp_* 调用里，每次调用派发效果前
 * 快照已经发出，所以这份就是 Rust 现在的顺序。超出范围时夹到最后。被拖的 tab 已经从快照里消失时
 * Swift 取消拖动，不调。 */
void kelp_tab_move(kelp_window_t win, uint64_t id, size_t to);
/* 就地编辑提交。title 和 prefill 是 UTF-8、以 \0 结尾，只在调用期间有效。prefill 是进入编辑时
 * 预填的标题：原样提交、并且原来没起过名字时不算起名字（程序标题继续跟着变）。title 是空的或者
 * 只有空白时清掉起的名字。取消编辑不调。双击 tab 由 Swift 自己进入编辑，菜单的 Rename Tab 走
 * BEGIN_TAB_RENAME，两条路的 prefill 都是快照里的标题。编辑中那个 tab 从快照里消失时 Swift 取消
 * 编辑，不调。 */
void kelp_tab_rename(kelp_window_t win, uint64_t id, const char *title, const char *prefill);
/* 右键（或 Ctrl+点击）tab：Rust 发 anchor 为 KELP_MENU_ANCHOR_SAVED 的 POPUP_MENU（见下）。
 * 不带坐标：Swift 调用前记下右键时的 view 和点，在那里弹。 */
void kelp_tab_context_menu(kelp_window_t win, uint64_t id);
/* 右键 tab 栏的空白处（只有挪 tab 栏的两项，context_menu::bar_menu）。同上。 */
void kelp_tab_bar_context_menu(kelp_window_t win);
/* 用户拖完侧栏的分隔条（松手时调一次，拖动途中不调），拖到边上把它折叠、展开，或者点了 toolbar
 * 上系统的 toggleSidebar。Rust 夹到 min/max，存进状态文件。只报用户自己的改动：窗口变窄时
 * 系统自动折叠、压缩宽度，按 TAB_LAYOUT_CHANGED 设置，进出全屏，这些都不调。拖动途中终端区
 * 的 resize 走 kelp_window_resize，和窗口 live resize 一样。 */
void kelp_window_sidebar_changed(kelp_window_t win, float width, bool collapsed);
```

- 不另加改 tab 位置的调用：右键菜单里的 Move Tabs to Left/Right/Top 已经是 Rust 的命令（`move_tabs` 写配置、重载），重载后 Rust 发 `TAB_LAYOUT_CHANGED`。
- 菜单的 Hide/Show Sidebar 也是 Rust 的命令：Rust 改状态、存文件、发 `TAB_LAYOUT_CHANGED`，Swift 用 `animator().isCollapsed` 动画。Reduce Motion 由系统处理。toolbar 上的系统 toggleSidebar 按钮由 Swift 自己折叠，再调 `kelp_window_sidebar_changed`。
- TabId 从 0 开始，所以空白处单独一个函数，不用 0 表示。
- `POPUP_MENU` 加一个字段（kelp-e2 提议）：`kelp_popup_menu_s` 末尾加 `uint8_t anchor`，size 32 → 40（union 仍是 40，`kelp_effect_s` 仍是 48）。`KELP_MENU_ANCHOR_VIEW = 0`：照旧在 Metal view 的 (x, y) 弹（终端区的右键、Drawn 模式的 tab 栏）；`KELP_MENU_ANCHOR_SAVED = 1`：在 Swift 调 `kelp_tab_context_menu`／`kelp_tab_bar_context_menu` 前记下的位置弹，x、y 无意义。原因：tab 在顶部时 tab 栏在标题栏或 toolbar 里，全屏时 toolbar 挪进系统另建的窗口，点换不到 Metal view 的坐标上【推断，kelp-e2】。
- status 为 working 时 Swift 转 spinner；开了 Reduce Motion 时 Swift 换成静态图标，Rust 不管。

**4. Rust 侧**（【已做】kelp-99，dev/kelp-4a-tabs）

- appcore：
  - `chrome::ChromeMode`，`Session::attach_window` 带上它（winit 前端传 `Drawn`）。`Native` 时布局用 `chrome::native_layout`（网格铺满 view），不建 tab 栏的 UiList（`tab_ui` 一直是空的，渲染器也就不为 spinner 定时要帧），不做 tab 栏的命中测试和平移，菜单的 Hide Sidebar 不做 Rust 这边的动画；
  - `Session::sync_native_chrome`：kelp-ffi 每次派发前调。先比一个便宜的 key（`Session::tab_key`：tab 编号、焦点 pane、标题版本、状态，和自绘 tab 栏的 `TabBarKey` 共用），不克隆标题、不拿 pane 的锁，变了才构建 `TabsChanged`；布局和上次发的比，变了发 `TabLayoutChanged`；
  - Swift 的调用对应 `tab_select`、`tab_close`（`close_tab_asking`）、`tab_new`、`tab_move`（`TabList::move_tab`）、`tab_renamed`（`renamed` 的 prefill 规则）、`tab_context_menu_native`、`tab_bar_context_menu_native`（`PopupMenu.at` 为 None）、`sidebar_changed`（夹范围、存状态文件，把上报的值记成已发，所以没夹过时不回声）；
  - 状态的 tooltip 用 `TabStatus::tooltip(bypass)`，和自绘 tab 栏一样。
- kelp-ffi：结构体、常量、三个效果、八个函数，头文件和布局、常量、签名的核对测试。
- 测试【实测】：appcore 的 `native_*` 6 个（网格铺满、不画 tab 栏、最小尺寸只算网格、标题栏几何不算数、全屏状态照记；建窗口时发布局和空列表、没变不发、改名和选中和挪动各发一次、选中在同一次调用里发出、不在列表里的 id 和别的窗口什么都不做、Drawn 不发；agent 状态变了发、带上状态和 tooltip，没变不再发；prefill 规则；菜单的 Rename Tab 走 `BeginTabRename`、右键菜单不带位置；侧栏回报夹范围、存盘、不回声、Hide Sidebar 不做动画）；kelp-ffi 的 `native_tab_effects_have_c_forms`（JSON、布局、改名、anchor）和端到端的 `native_tabs_through_the_c_abi`（不认识的 chrome 值返回 NULL，八个调用都走一遍）。
- 【已做】afb 复查 4a 的两条建议（2026-10-22，dev/kelp-4a-drawn-guard，ABI 不变）：
  - Drawn 的窗口调 `kelp_tab_*`、`kelp_window_sidebar_changed` 时什么也不做，记 debug（`Session::native_call`）。之前 Drawn 下误调 `sidebar_changed` 会改侧栏并写进状态文件。测试 `drawn_chrome_ignores_native_tab_calls`。
  - 原生 × 关在跑任务的 tab 要先问：`native_close_asks_about_a_busy_tab`。之前把 `tab_close` 改成直接关，appcore 和 ffi 的测试都抓不到。
- 【实测】`sync_native_chrome` 没变时（打字时的情况）的耗时：临时的 ignored 单元测试，release 构建，每个 tab 一个 pane、都在 Working，连调 2 万次取平均，跑 5 轮。2026-10-22，Apple M5，loadavg 约 7.8：1 个 tab 中位数 166 ns（最小 71），10 个 676 ns，50 个 3.8 µs。大约每个 tab 70 ns，和 tab 数成正比。【推断】打一个键 Swift 调几次 `kelp_*`，50 个 tab 时每键十几 µs，相对 8.3 ms 的帧预算可以不管；以后要省，先去掉 `tab_shown` 里的 Vec。测试没提交。量的是 fake core；【事实，读代码】`tab_status`、`bypass` 只读 pane 里记的 agent 状态，不拿内核锁，【推断】所以换成真实内核耗时也一样。

**5. 对齐时定下的**（2026-10-22）：

- kelp-f6：`TABS_CHANGED` 每次派发前比一次、没变不发（原来写的是每轮 tick 一次）；侧栏宽度和折叠以 Rust 的状态文件为准（关掉 §1.4 的待定）；Native 下 `sidebar_glass` 的解释照第 1 节。
- kelp-e2：整份替换够用，Swift 按 id 对比，拖动中被拖的 tab 留在 Swift 的位置、其余照快照；右键菜单用 anchor 标志，不换算坐标；侧栏只在松手时回报，系统自动折叠不回报。

**6. Swift 侧**（kelp-e2，dev/kelp-4a-swift。kelp-f6 定，2026-10-22：AppKit，不用 SwiftUI；顶部 tab 条先放 toolbar，26 上如果系统给它套了胶囊背景又关不掉，退到 titlebar accessory，实测结果写回这里；分 5 批合进 main）

- 开关：已删（G6，2026-10-24；用户定 winit 版退休，Swift 只留 Native）。Swift 建窗口一律传 `KELP_CHROME_NATIVE`，`WindowChrome` 和 `KelpNativeChrome` 都删了。Drawn 才有的效果（`TITLEBAR_PRESS`、`SET_TOOLTIP`、`BEGIN_INLINE_EDIT`、`END_INLINE_EDIT`）Swift 不再处理，走 `handle(effect:)` 的 default（返回 false）；Native 下 Rust 不发这几个（kelp-d9 确认，【未核对】）。`InlineField` 留给 `TabRename` 用。Rust 侧的 Drawn 由 kelp-d9 的 R2 删；`kelp_window_set_titlebar` 和 `pushNativeTitlebar` 不拆、不改名（kelp-f6 定）。
- 分批：
  - 4a-1 窗口结构（【已做】）；
  - 4a-1b 处理 `SET_BACKDROP`，以及"减少透明度"（`kelp_app_set_reduce_transparency`，kelp-99）（【已做】）；
  - 4a-2 侧栏的 tab 列表；
  - 4a-3 顶部 tab 条；
  - 4a-4 拖动排序、改名、右键菜单；
  - 4a-5 改成默认 Native、手动清单；
  - 4a-6 把 pane 拖进侧栏或顶部 tab 条，变成独立的 tab（用户定，2026-10-22，排在 4a-4 之后；见本节末尾。Rust 侧【已做】，ABI 12；Swift 侧顶部 tab 条和侧栏都【已做】）。
- Mac first（用户定，2026-10-22）：新的 tab 管理 UI 只做原生；winit 前端和 Drawn 只修 bug，不加功能，也不为跨平台留抽象。原来为 Windows、Linux 写的步骤暂缓，不再维护。
- 4a-1（`macos/KelpShell/NativeChrome.swift`）：
  - Native 时窗口的 `contentViewController` 是 `ChromeController`（`NSSplitViewController`），TerminalView 在终端那一栏里，顶边约束到 safe area（标题栏下面）。左侧栏是 `NSSplitViewItem(sidebarWithViewController:)`，插在终端前面；右侧栏是 `inspectorWithViewController:`（macOS 14 起有），铺满窗口高度，终端上面那条是终端背景色（right-sidebar-titlebar.md 的 A2）；顶部没有侧栏那一项。
  - `TAB_LAYOUT_CHANGED`：位置变了时重建侧栏那一项；min、max 设成 `minimumThickness`、`maximumThickness`；宽度先夹到范围里，再用 `setPosition` 定；折叠用 `isCollapsed`，窗口显示以后、并且位置没换时用 animator。`sidebar_glass` 为 false 时，侧栏的内容 view 用窗口背景色画满，盖住系统材质。按它设好以后不回报。
  - 回报（`kelp_window_sidebar_changed`）只有三种情况：
    - 拖分隔条：`NSSplitView.mouseDown` 跟踪到松手才返回，返回后和按下时比，侧栏的宽度或折叠变了才报一次，拖动途中不报。点在分隔条以外（侧栏里没人接的点击沿响应链也会交到 split view）、只点不拖都不报（ac9 复查发现原来一律报）；
    - `toggleSidebar:`（左）；
    - `toggleInspector:`（右）。
    - 报的宽度是展开时的实际宽度（被 min、max 夹过的），折叠着时也一样。这个宽度只在按布局设好、用户拖完分隔条时记；折叠动画途中、窗口变窄挤小侧栏、程序挪分隔条都不记（ac9 复查发现原来每次 resize 都记）。拖到折叠时报的是拖之前展开的宽度。
    - 拖分隔条途中终端区跟着变宽变窄，网格要像拖窗口边缘时一样贴着左上角、松手再居中（`kelp_window_live_resize`）。【实测】这不用另外接：进程内合成的拖动里，AppKit 给终端那一栏的 TerminalView 发了 `viewWillStartLiveResize` 和 `viewDidEndLiveResize`，view 照常转给 Rust（true、false 各一次），两次 resize 时 `inLiveResize` 都是 true（`NativeChromeTests.testDraggingTheDividerIsReportedOnRelease`）。所以原定在 ChromeController 上加的 `liveResize` 没加：加了 Rust 会收到两遍 true 和两遍 false，虽然重复的调用什么也不做。【限制】真的鼠标拖动是不是也这样，进程内测不到，放进 §5.2。
    - 【推断】toggle 的折叠有动画。动画还没结束时又收到要求展开的 `TAB_LAYOUT_CHANGED`，`setPosition` 不生效，宽度停在原来的值。只有回报的宽度被 Rust 夹过、Rust 回发布局时才会碰上，第一版不处理。
  - `SET_MIN_SIZE` 变成终端 view 的最小宽高约束，窗口的 `contentMinSize` 不设。约束的优先级是 999，不用 required：【推断】全屏时窗口尺寸固定，字号很大时满足不了，required 会报 unsatisfiable（ac9 提出）。999 仍高于拖窗口边缘的 510，照样挡住用户把窗口拖小。【实测】AppKit 按约束把窗口夹到侧栏的 `minimumThickness` 加终端的最小宽度，高度加上标题栏；thin 的分隔条不占宽度（`dividerThickness` 却报 1）。
  - `kelp_window_new` 按 view 的尺寸定网格。ac9 提出布局之前 view 可能还包括标题栏的高度。【实测】`ChromeController` 建好、窗口 `setContentSize` 以后终端已经布局好、顶在标题栏下面，不用另调 `layoutIfNeeded`（加了这一调用的变异没有测试失败；去掉以后两条断言照样通过）。`testTheTerminalSitsBelowTheTitlebar` 守着这一点。
  - 标题栏：第一次 resize 之前推一次 `set_titlebar`（几何为 0，只填 fullscreen），之后只在显示后（`pushGeometry`）和进出全屏时推。
  - `TABS_CHANGED`、`BEGIN_TAB_RENAME` 先接住、不处理，等 4a-2 和 4a-4。
  - 【实测】macos-test 118 passed（基于 main 77998e26）。
    - `NativeChromeTests` 7 个用例：终端顶到标题栏下面；三种位置；宽度夹到范围；折叠和玻璃；toggle 回报；拖分隔条松手时回报；最小尺寸；Drawn 不变（G6 删了这一条）。拖分隔条用进程内的事件：先把拖动和松开投递给 NSApp，再把按下交给 split view。setUp 先清空 NSApp 的事件队列，免得别的测试漏下的事件混进来。
    - ac9 复查后加了 2 个：侧栏没变的按下不报（侧栏中间、沿响应链、只点分隔条）；程序挪过分隔条以后 toggle 报的是按布局设的宽度。拖分隔条的用例加了拖到折叠。
    - 【实测】ac9 复查后 120 个用例（116 passed，4 个 FrameLink 用例因为屏幕锁着跳过）。变异 bar64 共 5 处，各自都有测试失败：每次按下都报、按下时不记状态、拖完不记宽度、拖到折叠记成 0、每次 resize 都记宽度。
    - `RuntimeTests` 用真库建一个 Native 窗口：`kelp_window_new` 返回前已经收到布局。
    - 变异 bar62 共 14 处，各自都有测试失败：左侧栏加在最后、apply 也回报、拖动不报、两种 toggle 不报、报当前宽度（折叠后是 0）、报想设的宽度（没夹过的）、不折叠、不管玻璃、终端顶到窗口顶边、右侧栏多减分隔条、最小尺寸设在窗口上、不处理布局、不设宽度。

- 4a-1b（`macos/KelpShell/Backdrop.swift`）：
  - `SET_BACKDROP` 的模糊：TerminalView 的 backing layer 就是 `CAMetalLayer`，子 view 只能盖在 Metal 上面，所以模糊放在它的父 view `TerminalContainer` 里、排在最下面。`TerminalContainer` 是终端那一栏，模糊铺满这一栏，包括终端上面那一条。模糊的参数和 kelp-platform 的 `Backdrop` 一样（under-window 材质、behind-window），第一次要用时才建，不接点击，`mouseDownCanMoveWindow` 返回 NO。
  - 玻璃侧栏（`has_glass`）不做。【事实】Swift 外壳不推 `set_glass_supported`，Rust 发的 `has_glass` 恒为 false；Native 下侧栏是系统的 sidebar。
  - Native 下终端上面那一条（`TitlebarStrip`）和 `sidebar_glass = false` 时的纯色侧栏不在 Metal 里，按 `SET_BACKGROUND` 画主题背景色，alpha 是终端的不透明度。原来用的是窗口背景色，透明时它几乎全透明（`setBackground`），那一条会露出没有颜色的桌面。纯色侧栏不透明度小于 1 时，下面系统 sidebar 的材质会透出来一些。那一条的 `mouseDownCanMoveWindow` 返回 YES，拖动和双击照旧交给系统。
  - "减少透明度"：见上面的"减少透明度（ABI 版本 8）"一条。
  - 全屏：在 `windowWillEnterFullScreen` 里推 `set_titlebar`，`fullscreen` 填 true，进全屏的动画一开始就退回不透明；退出照旧在 `DidExit` 之后推，所以退出时要等动画结束才恢复透明。和进入不对称是有意的：【推断】退出动画期间窗口还在全屏 Space 里，后面没有桌面，提前变透明只会让画面变暗。进出全屏失败时（`windowDidFailToEnterFullScreen`、`windowDidFailToExitFullScreen`）按 styleMask 重推一次，否则 WillEnter 报的全屏会一直留着（ac9 复查发现）。【待验证】动画期间看不看得出两者的差别，等用户实际用的时候再看（§5.2 的"减少透明度（ABI 8）"一条）。
  - kelp-platform 的 `in_native_fullscreen` 删掉了：规则搬进 appcore 以后没有调用方。
  - 【实测】合进 ac9 复查后的 4a-1 以后 123 passed。
    - `NativeChromeTests` 加了 2 个：模糊在终端下面、铺满终端那一栏、改尺寸后跟着变、不接点击、不能拖窗口、只建一次（原来 Drawn 也测一遍，G6 删了）；终端上面那一条和纯色侧栏的颜色带终端的不透明度，新建的侧栏也是，那一条正好在终端上面、能拖窗口。
    - `RuntimeTests` 加了 1 个，用真库和临时配置（不透明度 0.8、模糊开）：在 `windowWillEnterFullScreen` 之后退回不透明、撤掉模糊（原来 Drawn 也测一遍，G6 删了）。
    - 变异 bar63 共 19 处，各自都有测试失败：不处理 `SET_BACKDROP`、模糊盖在终端上、模糊关不掉、每次重建、模糊接点击、模糊或父 view 能拖窗口、模糊不跟着改尺寸、within-window、那一条不能拖、那一条或侧栏不上色、新侧栏不上色、那一条铺满整栏、半透明的侧栏报 opaque、颜色不带不透明度、不处理 WillEnter、Drawn 也在 WillEnter 报、Drawn 的终端不铺满。
    - 推"减少透明度"的两处读的是系统的真实设置，自动测试测不到，留给 §5.2 的手动步骤。
- 4a-3 之前的实验：toolbar 里的 tab 条会不会被套上胶囊（2026-10-22，macOS 27.0.1，SDK 是 Xcode 自带的 MacOSX.sdk）。
  - 做法：一个不显示的窗口（activationPolicy 设成 prohibited，不 orderFront），挂上 toolbar，里面一个 400×28 的自定义 view 做 item，再加一个只有图标的 +。布局以后打印 theme frame 下面的 view 层级。
  - 【实测】默认（`unified` 和 `unifiedCompact` 都一样）：自定义 view 的祖先依次是 `ContentHolderView`、`NSGlassEffectView`、`NSToolbarPlatterView`（400×36），也就是系统套上了一个玻璃胶囊。设 `isNavigational` 也一样。
  - 【实测】`item.isBordered = false`：没有 `NSToolbarPlatterView` 和 `NSGlassEffectView`，自定义 view 直接放在 toolbar 的 `NSGlassContainerView` 里。头文件说 `bordered` 只管没有自定义 view 的 item，这里对自定义 view 也起作用。【待验证】macOS 26.x 上是不是也这样；画出来是什么样子要用户看（只看了 view 层级，没看像素）。
  - 【实测】titlebar accessory（`layoutAttribute = .bottom`）：放在 `NSTitlebarAccessoryContainerView` 里，没有玻璃。
  - SDK 里 macOS 26 新加的 toolbar 接口只有 `style`（plain、prominent）、`backgroundTintColor`、`badge`，没有关掉共用玻璃背景的开关。
  - 结论（kelp-f6 定，2026-10-22，可以推翻）：tab 条留在 toolbar 里，item 设 `isBordered = false`，不退到 titlebar accessory。因为靠的是没写进文档的行为，`testTheTabStripIsNotInAGlassCapsule` 守着：tab 条往上找的祖先里有 `NSToolbarView`，没有 `NSGlassEffectView`、`NSToolbarPlatterView`。
- 4a-3 第一部分：toolbar 的骨架（`macos/KelpShell/Toolbar.swift`）。tab 条里的 tab 等 kelp-ac 的 `TabsModel.swift`、`TabStatusIcon.swift` 进 main 后再放。
  - 窗口有 toolbar，样式默认 `unifiedCompact`（kelp-f6 定：标题栏高 40，`unified` 是 52，给终端多留 12 pt）。启动参数 `-KelpToolbarUnified YES` 换成 `unified`，给用户对比用。
  - item 跟着 `TAB_LAYOUT_CHANGED` 的位置换（`ChromeController.apply` 里，侧栏那一项放进 split view 以后）：
    - 顶部：tab 条、New Tab；
    - 左：系统的 toggleSidebar、`sidebarTrackingSeparator`、弹性空白、New Tab；
    - 右：弹性空白、New Tab、`inspectorTrackingSeparator`、系统的 toggleInspector。
  - New Tab 在每个位置都有（侧栏里不放，和 kelp-ac 定的），点了走 `TabActions.new`（`kelp_tab_new`）。
  - tab 条只给宽度的下限（≥ 120）。【实测】这样 toolbar 把它当成能伸缩的 item，填满红绿灯和 New Tab 之间（800 pt 的窗口里是 x 96–728）；给了想要的宽度（低优先级的 `== 10000`）时，整个被挤进溢出菜单。
  - 每个窗口的 toolbar 用不同的 identifier。【实测】identifier 一样时 AppKit 会互相同步，另一个窗口插 item 时这里也跟着插，再插就抛 `NSInternalInconsistencyException`（从 Rust 的效果回调里抛出时进程 abort）。不让用户自定义、不存配置，所以 identifier 不用固定。
- 4a-3 第二部分：tab 条里的 tab（`macos/KelpShell/TabStrip.swift`，用 kelp-ac 的 `TabsModel.swift`、`TabStatusIcon.swift`）。
  - 接线：`TABS_CHANGED` 在 TWC 里解成 `TabSnapshot`，交给 `ChromeController.showTabs`，再转给 tab 条（侧栏那一行归 kelp-ac）。TWC 的 `tabActions` 和 `ChromeController.tabActions` 的写法和 kelp-ac 的分支逐字一样，两边合并时不冲突；New Tab 也改走 `TabActions.new`。
  - 整份替换，按 id 复用格子：悬停、spinner 跨快照不断；没复用的旧格子按引用移走（快照里 id 重复时也不留孤儿）。格子等宽铺满；每格不到 100 pt 时按 100 pt 排，横向滚动。活动 tab 换了、或者它的位置变了（前面的 tab 关了）时滚进视野，tab 条变窄时也是；只改了标题、状态时不动，手动滚开的视野留着。滚轮（不是触控板）的上下滚换成横向滚。
  - 一格：× 在左边（悬停和活动时显示，照 kelp-ac 侧栏的规则），状态图标加标题居中，左右留的一样宽。Idle 时没有图标，标题用那块地方。标题颜色：活动 tab 最显眼，退出了的最淡。
  - 鼠标：按下就选 tab（窗口不在前面时也是）；中键在这一格里松开才关；× 关 tab，有任务在跑时 Rust 先确认。
  - 拖窗口（复查 ac9 指出，kelp-f6 定）：只有一个 tab 时格子占满整条 tab 条，多个 tab 时等分取整剩下的空白不到 tab 数个点，标题栏上几乎没有能拖窗口的地方。所以在格子上按下、移动超过 4 pt（【推断】AppKit 没有公开的拖动阈值）就调 `window.performDrag(with:)`，交出按下时的事件，一次按下只拖一次。格子的 `mouseDownCanMoveWindow` 还是 false：不然按下就被窗口拖动接走，选不了 tab。双击格子不缩放窗口（留给以后的改名）；格子以外的空白（New Tab 旁边等）双击照系统设置缩放。4a-4 做拖动排序时改成：多个 tab 时拖动是排序，只有一个 tab 时仍然拖窗口。【待验证】用按下时的事件、在 `mouseDragged` 里调 `performDrag`，窗口是不是从按下的那一点平滑地跟着指针走，见 §5.2。
  - 不当第一响应者：格子和 × 都不拿键盘，点了以后键盘还在终端里（和 kelp-ac 的侧栏一样）。
  - VoiceOver：tab 条是 tab group，每格是 tab button（`AXRadioButton` 加 `AXTabButton`），label 是标题，选中的是活动 tab；按一下选 tab，"Close Tab" 是自定义动作（× 只在悬停时显示，VoiceOver 走这里）。状态原来放在 value 里，A1 改成接在 label 后面（`macos-accessibility.md` §3）。
  - 右键菜单和改名（4a-4，kelp-9c）：右键或 Ctrl+点击格子、侧栏的行调 `kelp_tab_context_menu`，空白处调 `kelp_tab_bar_context_menu`，不切 tab（照 Safari）；菜单弹在按下的地方（POPUP_MENU 的 anchor 为 SAVED）。双击或 `BEGIN_TAB_RENAME` 开始就地改名（`TabRename.swift`）：tab 关了取消；切了 tab、tab 换了位置、侧栏收起时提交；窗口关了移走不提交；侧栏收起时不开始。窗口失去焦点时**不**提交，切回来接着改，和 Finder 改文件名一样（Drawn 模式由 Rust 在失焦时提交，这里有意不同）。
  - 拖动排序在 4a-4。连续点 × 时剩下的格子重新等分、下一个 × 不在指针下，也放到 4a-4（Safari 的做法是关 tab 期间冻结宽度）。
  - 不在这次做的（复查 ac9 的建议，kelp-f6 定）：AXValue 放 tooltip 不合协议，照 `macos-accessibility.md` §6 放进 A1，由 kelp-ac 改；全屏时 toolbar 和 tab 条跟着菜单栏一起自动藏起来，先照系统默认，不实现 `willUseFullScreenPresentationOptions`，用户觉得不好用再改。
  - 复查以后补的（ac9）：拖格子拖窗口；活动 tab 位置变了也滚进视野；重复 id 不留孤儿格子；`TabStripTests` 加了 4 个用例（拖格子拖窗口、只改标题时手动滚开的视野不动、前面的 tab 关了活动 tab 还在视野里、重复 id），只改标题那一个保护 `layout` 里"宽度变了才滚"的判断（ac9 的 M13 去掉这个判断时它失败）。
  - 【实测】macos-test 150 passed（基于 main b0e1242f；跳过 5 个，显示器休眠：FrameLink 4 个、idle 1 个）。
    - `TabStripTests` 9 个用例：格子跟着快照（顺序、复用、移走、等宽、标题颜色）；Idle 没有图标、标题居中；按下选、× 和中键关；中键在别处松开不关；× 悬停和活动时显示；放不下时滚动、活动 tab 滚进视野（换 tab、变窄）；滚轮横滚、到头停住；不抢键盘、不能拖窗口；VoiceOver。
    - `NativeChromeTests` 加了 1 个：经 TWC 派发的 `TABS_CHANGED` 到 tab 条，坏 JSON 留着旧的，点击走窗口控制器的 `tabActions`，键盘还在终端。`RuntimeTests` 加了 1 个，用真库和真 zsh：第一个 tab、New Tab、点 tab、点 × 都经 `TABS_CHANGED` 回到 tab 条，同一个 tab 的格子一直是同一个。
    - 变异 bar68 共 28 处，各自都有测试失败：不复用格子、没了的不移走、Idle 显示图标、Idle 不让出图标的地方、标题不居中、按下不选、任何键都关、在别处松开也关、× 一直显示、× 不管悬停、没有最小宽度、换 tab 不滚、变窄不滚、没有滚轮横滚、滚过头、格子拿键盘、× 拿键盘、格子能拖窗口、没有 VoiceOver 的 value、没有选中、没有 Close Tab 动作、退出了不变淡、快照不给 tab 条、actions 不给 tab 条、actions 不给 toolbar、New Tab 不调、TWC 不转快照、不处理 TABS_CHANGED。
- 4a-6：把 pane 拆出来变成 tab。Rust 侧【已做】（kelp-d9，ABI 12，dev/kelp-4a6-pane：6f47cbb3、6230cee4、8a950d06、ba4b1880，afb 复查）；Swift 侧归 kelp-e2，在 ④ 做。kelp-f6 同意了下面的步骤（2026-10-22）。
  - 只在 Native 下做，Drawn 不做（Mac first）：Drawn 窗口不画抓手，`kelp_pane_move_to_tab` 什么也不做（记 debug）；菜单命令两种都能用。
  - 第一步，不拖【已做】：菜单命令 Move Pane to New Tab（Shell 菜单，放在分屏命令后面，没有快捷键），终端区的右键菜单里也有一项（放在最后，前面隔一条菜单分隔线）。都是 Rust 的菜单 spec 和 `POPUP_MENU`，Swift 不用改。tab 有两个以上 pane 时才可用（`When::MultiplePanes`，放大时也算）。作用于焦点 pane，新 tab 插在当前 tab 后面。
  - 第二步，拖动的起点。在终端区按下拖动本来是选文字，所以要另一个起点。别人的做法（只读了文档和发布说明，没看代码）：
    - Ghostty 1.3（macOS）：鼠标移到 split 顶部附近时出现抓手，拖它能把 split 挪到别的位置、拖进新 tab 或拖出窗口。1.3.1 改成鼠标靠近时才出现，在原生全屏、没有 split 时不出现。PR 讨论里有用户要求能把抓手藏起来，维护者说目前做不到。【事实】PR #10090 的说明读了原文（那个 PR 只做了挪到别的 split 位置，拖进 tab、拖出窗口说是之后做）；1.3.0、1.3.1 发布说明的内容来自搜索结果的摘要，原页面没打开（ghostty.org 被拦）。
    - iTerm2：官方文档只写了拖 tab（拖到别的窗口，或拖出 tab 栏开新窗口），没写拖 pane。第三方博客（2011）说按住 ⌘⌥⇧ 拖 pane 能拖到 tab 栏或拖出窗口，评论里说不一定好用。【事实，来源见下；iTerm2 现在的行为没核对】
    - Terminal.app：Apple 的文档只有分屏（⌘D）和关分屏（⇧⌘D），没找到拖动 pane 的说明。
  - 建议（【推断】）：抓手，只在 tab 有两个以上 pane 时出现，在 pane 顶边的中间，鼠标靠近那条边时才显示（照 Ghostty 1.3.1 的教训），光标换成张开的手。不用修饰键拖：看不出来，而且 ⌥ 拖在 Kelp 里已经是矩形选择（【事实】kelp-appcore `mouse.rs` 的 `shift_click_extends_and_option_drag_selects_a_block`）。
    - 抓手由 Rust 画在 Metal 里、由 Rust 做命中测试：pane 的位置只有 Rust 知道，Swift 不用另外维护一份布局。在抓手上按下时，Rust 在这次 `kelp_mouse_*` 调用里发一个新效果 `BEGIN_PANE_DRAG`（带 pane id 和 pane 的矩形），Swift 当场用这次 mouseDown 的事件调 `beginDraggingSession`。
  - 第三步，接收（Swift，【已做】）：侧栏的列表（NSTableView 的拖放，只插在两行之间，没有"落在某一行上合进那个 tab"；按落点算插在哪两行之间）和顶部 tab 条接 `com.kelp.pane`，松手时调 `kelp_pane_move_to_tab`。拖到窗口外面松手就取消，pane 滑回原处。Rust 侧已经支持 pane 在别的窗口里；收别的窗口的 pane、drop 以后把目标窗口设成 key，在 kelp-e2 的 ④ 里做（kelp-f6 定，2026-10-23）。拖出窗口开新窗口、`kelp_tab_move_to_window` 以后做。
  - ABI 12（kelp-e2 和 kelp-d9 对齐，原文以 kelp.h 为准）：
    - `KELP_EFFECT_BEGIN_PANE_DRAG = 30`（29 已经给了 NEW_WINDOW）。`data.pane_drag` 是指针，指向 `kelp_pane_drag_s`（size 56，align 8；pane 0、rect 8、title 40）：pane id、整个 pane 的矩形（含 padding，pt，view 左上角为原点）、pane 的标题（拖动图像用）。结构和 title 只在这次回调期间有效。只在 `kelp_window_mouse_button` 的按下里同步发出，Swift 当场用这次 mouseDown 调 `beginDraggingSession`。
    - `KELP_CURSOR_OPEN_HAND = 4`：指针在抓手的命中区里。
    - `void kelp_pane_move_to_tab(kelp_window_t win, uint64_t pane, size_t index)`：
      - 把 pane 拆出来，成为 `win` 里的新 tab：新 tab 成为活动 tab，焦点在这个 pane 上；原来的 tab 的焦点照关 pane 的规则交给相邻的 pane。PTY 不重启（`Panes::close` 把 pane 交回来，再 `add_tab`）。
      - pane 可以在别的窗口里（PaneId 全局唯一）。源窗口被拆空时发 `CLOSE_WINDOW`，可能在这次调用里、带的是源窗口的 win_ud。
      - index 是插到哪一格：按 Swift 最后收到的 `TABS_CHANGED` 快照算，0..=n，插在第 index 个 tab 前面，超出时放到最后。同一个窗口里也按挪之前的快照算，落在自己前面或后面那一格就是不动。
      - pane 是它的 tab 里唯一的 pane 时，整个 tab 挪过去（`Session::move_tab`），Swift 不分情况。
      - pane 编号是 0、不存在，或者 `win` 正在关（发了 `CLOSE_WINDOW`、还没 free）时什么也不做。
  - Rust 侧的实现（kelp-appcore `session.rs` 的 `move_pane_to_tab`、`pane_handle.rs`）：
    - 原来的 tab 照关 pane 的规矩清理：取消这个 pane 的组字；结束手势；撤掉针对它的确认（`sheets.pane_closed`）；它所在的 tab 正在拖分隔线时结束拖动；源窗口按剩下的 pane 重排。
    - 焦点：同一个窗口里从活动 tab 拆出焦点 pane 时，原来的 tab 马上退到后面，接过焦点的 pane 不报获得焦点、再报失去焦点。挪到别的窗口时，拆走的 pane 在没有焦点的目标窗口里报一次失去焦点，留下的 pane 报一次获得焦点；前端把目标窗口设成 key 以后，两边再各报一次。
    - tab 起的名字存在 tab 的每个 pane 上。拆出来的 pane 清掉这个名字，新 tab 用自动标题（两个 tab 同名容易认错）；整个 tab 挪过去时还是同一个 tab，名字留着（kelp-f6 定，2026-10-23）。
    - 正在关的窗口（发了 `CLOSE_WINDOW`、前端还没 free）不再接命令：`perform`、开 tab、拖进来的 pane 都丢掉，菜单按没有窗口算（afb 复查后加的；Swift 在效果回调里当场 free，现在碰不到这个空档）。
  - 抓手（尺寸由 kelp-d9 按源码提出，kelp-e2 同意；kelp-f6 的要求：不挡终端内容，只在鼠标靠近时显示，盖在 pane 的边距上）：
    - 【事实】pane 的 padding 是 6 pt（kelp-render `DEFAULT_PADDING`）；网格居中多出来的上边空隙在拖窗口改尺寸时没有（网格贴左上角），不能指望。分隔线的命中范围是线两边各 3 pt（`pane_tree.rs` 的 `DIVIDER_HIT`）。
    - 画出来：横向的小胶囊 36×4 pt，pane 顶边往下 1 pt，水平居中，整个在 6 pt 的边距里，不压文字。
    - 命中区：40 pt 宽，竖直方向从 pane 顶边往上 3 pt 到往下 6 pt。在这一小段里抓手比分隔线优先，40 pt 以外分隔线照常能拖。只在显示时能命中。
    - 显示：Native 下、看得到两个以上 pane（放大时只看得到一个，不显示）、指针在这个 pane 里、离顶边 24 pt 以内时显示，指针在命中区里时光标换成张开的手。按着鼠标（拖选区、拖分隔线、拖滚动条）时不显示。
    - 按下时、以及每帧画之前，都按指针现在的位置重算：指针没动而布局变了（放大、关掉旁边的 pane、用键盘调分隔线、窗口变大小）时，不画、也按不到过期的抓手（afb 复查发现的）。
    - 按下：发 `BEGIN_PANE_DRAG`，别的什么也不做（不开始选区、不报给程序、不切焦点），打断连击计数；不记要等松开才清的状态，mouseUp 被拖动会话吃掉没关系，照常交过来也没关系。Ctrl+点击是右键，不算。
    - 【实测，kelp-d9】Native 下 `in_chrome` 不会先拦走按下：ffi 测试在 800×500 pt 的 view 里 y = 2 处按下，收到了 `BEGIN_PANE_DRAG`（`panes_move_into_tabs_through_the_c_abi`）。
  - Swift 侧（【已做】，kelp-e2，dev/kelp-4a6-swift；`macos/KelpShell/PaneDrag.swift`）：
    - `BEGIN_PANE_DRAG`：TWC 当场拷下 pane、矩形和标题（`PaneDrag`），用 `NSApp.currentEvent`（这次 mouseDown，`kelp_window_mouse_button` 的派发里）调 `beginDraggingSession`，来源是 TWC（`NSDraggingSource`）。会话开了就返回，拖动在之后的事件里进行，所以在派发里调，不推到下一轮。拖动图像是 tab 那么大的一块（宽 80–240 pt、高 28 pt），写着 pane 的标题，中间在指针下面；拖到不能放的地方松手时滑回原处（`animatesToStartingPositionsOnCancelOrFail`）。
    - 只在 app 里能放（`sourceOperationMaskFor`：app 里 `.move`，app 外不能放）。接收方只收本进程开的拖动：`draggingSource` 是终端窗口的控制器，别的进程的拖动来源是 nil。
    - 顶部 tab 条（`TabStrip`）注册 `com.kelp.pane`：落点插在中线在它左边的格子后面（0...n，按最后一份快照），插入的位置画一条 2 pt 的竖线（强调色），离开、松手时藏起来。松手调 `TabActions.movePane(pane, index, 来源窗口)`，TWC 调 `kelp_pane_move_to_tab`；来源是别的窗口时把这个窗口设成 key（`Runtime.present`，`makeKeyAndOrderFront`），焦点跟着 pane 走（kelp-f6 定，Rust 不改 key window）。同一个窗口里不用再设。
    - `KELP_CURSOR_OPEN_HAND` 换成 `NSCursor.openHand`。
    - 侧栏（`SidebarTabsController`，dataSource 的两个方法写在 `PaneDrag.swift` 里）注册 `com.kelp.pane`，同样只收本进程开的拖动。只插在两行之间（`.above`，行号 0...n，和 tab 条的格子号一样），行号和 tab 条一样按落点算：中线在落点上面的行有几个（`dropIndex(at:)`）。NSTableView 提议的行和 `.on`、`.above` 都不用（对整张表提议 `.on` 时 row 是 -1，ac9 指出），validate 时按落点改成 `setDropRow(_:dropOperation: .above)`，插入线由 NSTableView 画在那里。松手时按落点再算一次，不用 acceptDrop 的 row：最后一次 validate 之后可能来了新快照（ac9 指出）。【实测】假拖动里 validate 之后列表重载，交给 acceptDrop 的 row 变成 0，用它会插到最前面。最后一行下面的空白、空列表都插在最后。松手调同一个 `TabActions.movePane`，后面和 tab 条一样。
    - 拖动期间 `Runtime.dragSource` 留着来源窗口的控制器，拖动结束时放掉：SDK 头文件没写拖动会话会不会留着来源（ac9 查的），而拖动途中窗口可能关掉。走得到的路径：拖动途中同一个 tab 里别的 pane 退出了，被拖的 pane 成了唯一的一个，松手时整个 tab 挪走，源窗口空了收到 `CLOSE_WINDOW`。窗口关了以后 handle 是 nil，拖动结束时不再报移动和离开。
    - 拖动结束时按落点上最上面的窗口补报（`NSWindow.windowNumber(at:belowWindowWithWindowNumber:)`）：是自己，在 view 里报移动、在外面报离开；是别的终端窗口，自己报离开，再让那个窗口按落点报一次（它的分隔线、抓手、链接上的光标当场就对，不用等用户动鼠标）；都不是，只报离开。两个窗口叠着、松在盖住它的窗口上时，自己报移动会让 Rust 按被盖住的抓手、分隔线改全局光标（ac9 指出的）。
    - 拖到 tab 条两端时自动滚动【已做，G1】：`TabStrip.draggingUpdated` 里，指针离滚动区左右边不到 `autoscrollEdge`（24 pt）就往那边滚 `autoscrollStep`（8 pt），先滚再算落点，竖线和马上松手时的落点一致（复查 ac9：原来先算再滚，滚一步以后马上松手，tab 落在竖线右边一格）。指针停着不动时 AppKit 也定时调 draggingUpdated（`wantsPeriodicDraggingUpdates` 默认是 true），所以停在边上会一直滚到头。两个值是随手取的，手感待用户验证。侧栏用的是 NSTableView 自己的放置（`validateDrop`、`acceptDrop`），【推断】AppKit 自带拖到上下沿时滚动，没有另做，待用户验证（§5.2）。
    - pasteboard 只放 `com.kelp.pane`（内容是 pane id），不顺带放 `.string`：【事实，kelp-d9】终端 view 注册了 `.fileURL` 和 `.string` 的拖放，带了 `.string` 落在终端上会把 pane id 当文字粘进去。
    - 拖动结束（`draggingSession(_:endedAt:operation:)`）时，指针在 view 里补一次 `kelp_window_mouse_move`，在 view 外补 `kelp_window_mouse_exit`：拖动期间 view 收不到移动，抓手、光标、链接下划线靠这一下更新（和 `POPUP_MENU` 关掉以后补 mouse_move 一样）。不补 mouseUp。
    - 拖动期间 Rust 照常画这个 pane，第一版不变暗。
    - 测试：
      - `TabStripTests`：只收本进程、带 pane 编号的拖动（别的进程的、只有文字的不收）；落点算格子号、竖线的位置，松手交出 pane、格子号和来源窗口，竖线藏起来；tab 条滚开以后落点按格子的坐标算。
      - `NativeChromeTests`：tab 条上松手经 ChromeController 转到窗口控制器的 `tabActions.movePane`。
      - `SidebarPaneDropTests`：侧栏只收本进程、带 pane 编号的拖动；每一行的上沿、上半、下半、下沿和最后一行下面的空白各自算出的行号，松手交出 pane、行号和来源窗口，侧栏自己不改列表；空列表插在 0；validate 之后列表变长、变短，松手时按新列表算；整张表的 `.on`（row 是 -1）按落点算；侧栏的 `movePane` 经窗口控制器的 `tabActions` 出去。拖动经 NSTableView 自己的 `draggingEntered`、`draggingUpdated`、`performDragOperation` 走到 dataSource。validate 里的 `setDropRow` 只决定插入线画在哪，NSTableView 不给读，测不到（变异 bar135 不失败），靠 §5.2 的手动步骤。
      - `RuntimeTests.testAPaneDraggedOntoATabStripBecomesATab`（真库、真 zsh、Native）：分屏以后指针移到 pane 顶边，光标是张开的手；按下时开拖动会话（换掉了 `beginDraggingSession` 和 `currentEvent`，不真的拖），pasteboard 里是 pane 编号，来源是这个窗口，图像在指针下面，拖动期间 Runtime 留着这个窗口、结束时放掉；当前事件不是这个窗口里的左键按下（别的窗口的、右键的）时不开；只在 app 里能放；拖动结束时在 view 里报移动（落在分隔线上，光标变成左右拖的），在 view 外报离开（光标回到箭头），在顶边上面 2 pt 也算外面（抓手的命中区伸出顶边 3 pt，报移动的话光标会停在张开的手上），被别的窗口盖住的地方也报离开，盖着的是另一个终端窗口时由那个窗口报移动（落在它的分隔线上，光标当场是左右拖的）；放到同一个窗口的 tab 条上变成第二个 tab，窗口不用再设成 key；放到另一个窗口，那个窗口设成 key；两个 pane 都挪走以后原来的窗口收到 `CLOSE_WINDOW` 关掉，之后拖动才结束也不出事。
    - 拖动图像先用 title 画一个圆角矩形，不截 Metal 的画面：【事实】Kelp 给 surface 配的 usage 只有 `RENDER_ATTACHMENT`（kelp-render `renderer.rs`），【推断】wgpu 这时把 `framebufferOnly` 设成 true，drawable 读不回来。要 pane 的画面，得让 Rust 另画一份离屏的，第一版不做。
  - 来源：[Ghostty 1.3.0 发布说明](https://ghostty.org/docs/install/release-notes/1-3-0)、[1.3.1 发布说明](https://ghostty.org/docs/install/release-notes/1-3-1)、[Ghostty PR #10090](https://github.com/ghostty-org/ghostty/pull/10090)、[iTerm2 General Usage](https://iterm2.com/documentation-general-usage.html)、[iTerm2 issue #4714](https://gitlab.com/gnachman/iterm2/-/issues/4714)、[2011 年的博客](https://marc-abramowitz.com/archives/2011/12/19/iterm2-how-to-unsplit-a-pane-back-to-a-tab-or-window/)、[Apple Terminal 快捷键](https://support.apple.com/guide/terminal/trmlshtcts)。
- 4a-6 续：tab 挪到别的窗口、拖出窗口开新窗口（计划和 ABI 13，kelp-d9 起草，kelp-e2 对齐过，kelp-f6 定了（2026-10-23）。Rust 侧【已做】，cbab29d7；Swift 侧【已做】，kelp-e2，dev/kelp-abi13-swift）。
  - 已经有的（【读源码】4b 第 2 步，`session.rs`）：`Session::move_tab(tab, dst, index)` 跨窗口挪 tab，清掉源窗口里跟它有关的状态，源窗口空了走 `close_window`；`Seed::Tab(tab)` 和 `Session::move_tab_to_new_window(tab)` 登记 seed、发 `NEW_WINDOW`，新窗口第一次定下网格时（`fill_new_window`）把 tab 挪过去。缺的是 ABI、Native 和正在关的窗口的检查，以及下面两个漏洞。
  - ABI 13：
    ```c
    /* tab 拖到 tab 栏或侧栏上松手：把它挪到 win 的第 index 格。tab 可以在别的窗口里（tab 的编号
     * 全局唯一）。index 和 kelp_pane_move_to_tab 一样：按 win 最后一份 TABS_CHANGED 算，0..=n，
     * 插在第 index 个 tab 前面，超出时放到最后；tab 本来就在 win 里时也按挪之前的快照算（落在
     * 自己前后那一格就是不动），Swift 不用分"排序"和"跨窗口"两种情况。从别的窗口挪过来的 tab
     * 成为 win 的活动 tab；同一个窗口里排序时活动 tab 不变（要选中它，Swift 自己再调
     * kelp_tab_select）。PTY 不重启。源窗口被挪空时发 CLOSE_WINDOW（可能在这次调用里派发，带
     * 源窗口的 win_ud），不问：什么也没关。win 不是原生 tab 栏、正在关（发了 CLOSE_WINDOW、还没
     * free），或者 tab 不认识时什么也不做，记 debug。 */
    void kelp_tab_move_to_window(kelp_window_t win, uint64_t tab, size_t index);
    /* tab 拖出窗口、松在所有窗口外面：开一个新窗口放它。win 是 tab 现在所在的窗口。在这次调用里
     * 发 NEW_WINDOW（data.id 是 seed），Swift 照常排到下一轮 run loop 建窗口、把 seed 传回。
     * tab 在新窗口第一次定下网格之前一直留在 win 里（照常显示、照常能用），那时挪过去，成为新窗口
     * 唯一的 tab；win 空了发 CLOSE_WINDOW。这期间 tab 被关掉或者被挪出了 win，新窗口就开一个
     * 工作目录在主目录的 tab。什么也不做（不发 NEW_WINDOW，记 debug）：tab 不在 win 里；win 不是
     * 原生 tab 栏或者正在关；tab 是 win 唯一的 tab；这个 tab 已经有一个还没建出来的新窗口在等。 */
    void kelp_tab_move_to_new_window(kelp_window_t win, uint64_t tab);
    ```
    - 没有新效果、新结构；`KELP_ABI_VERSION` 改成 13（只加函数，旧的 Swift 照样能用，按规矩还是加版本号）。
    - 和定稿时比，头文件（上面已同步）多写了两句：同一个窗口里排序时活动 tab 不变，Swift 要选中被拖的 tab 就自己再调 `kelp_tab_select`（kelp-e2 同意，2026-10-23）；tab 在新窗口出来之前被关掉或挪出 win，新窗口开主目录的 tab。
  - kelp-f6 问的四个问题：
    1. 用 seed 开新窗口时，tab 从哪个时刻属于新窗口（kelp-f6 接受）：新窗口第一次定下网格的那一刻（第一次 `kelp_window_set_titlebar` 之后布局定下来，`laid_out` 从 false 变成 true，`fill_new_window` 里 `move_tab(tab, new, 0)`）。在那之前 tab 一直在原来的窗口里，没有"不属于任何窗口"的中间状态：退出确认照样数它，原窗口照样能切到它、往里打字。【推断】从松手到新窗口出来是下一轮 run loop 加建窗口的时间，几十毫秒，期间 tab 还显示在原窗口的 tab 栏里；要不要在这段时间里把它藏起来由 Swift 定（Rust 不藏，kelp-f6 定）。
    2. 新窗口建失败时 tab 回到哪里：哪儿也不用回，它一直没离开原来的窗口。`kelp_window_new` 返回 NULL 时 Rust 丢掉 seed（已有的 `drop_seed`）；Swift 一直没建、seed 10 s 过期，也是丢掉 seed，tab 不动。新窗口建出来了但 tab 在这期间关了、或者已经被挪到别的窗口：开一个工作目录在 home 的 tab，不关这个新窗口（kelp-f6 定，2026-10-23：关掉要多一条"窗口刚建就关"的路，这种情况要在几十毫秒里发生，很少见）。
    3. 源窗口被拆空时：复用 `CLOSE_WINDOW`。`move_tab` 发现源窗口空了走 `window_emptied` → `close_window`：tab 都挪走了，不问，不算退出（还有目标窗口）。效果在目标窗口的调用里派发（`kelp_tab_move_to_window` 的这次调用，或者新窗口的 `kelp_window_set_titlebar`），带的是源窗口的 win_ud，ABI 12 已经写了这种情况 Swift 照样在回调里 free 再 close。
    4. Drawn 下：两个调用都什么也不做，记 debug（和 `kelp_pane_move_to_tab` 一样，拖放只在原生 tab 栏和侧栏上有）。`Session::move_tab`、`move_tab_to_new_window` 本身不看模式，以后 winit 前端要做时再开放。
  - 补两个漏洞（【读源码】现在的 `move_tab_to_new_window`）：
    - 同一个 tab 在新窗口出来之前又被拖出去一次：会登记两个 seed，第二个新窗口把 tab 从第一个新窗口里抢走，第一个窗口空了又关掉。改成登记前看一下表里有没有还没过期的 `Seed::Tab(同一个 tab)`，有就什么也不做。
      - 还有一段空档没挡（afb 复查，2026-10-23，这次不改）：`kelp_window_new` 取走 seed 以后、新窗口第一次定下网格之前，表里已经没有这个 seed，同一个 tab 再拖一次会登记第二个。不会抢 tab：第一个新窗口先定下网格就把 tab 挪走，第二个新窗口按下一条的 `from` 检查发现 tab 不在登记时的窗口里，开一个工作目录在 home 的 tab。
    - 新窗口还没出来，tab 又被 `kelp_tab_move_to_window` 拖进了别的窗口（kelp-f6 提的）：现在的 `fill_new_window` 只看 tab 还在不在，会把它从那个窗口抢走。改成 `Seed::Tab` 同时记下登记时 tab 所在的窗口，新窗口出来时 tab 不在那个窗口里了，就当作找不到，开一个工作目录在 home 的 tab（和 tab 已经关了一样）。
    - 窗口里只有这一个 tab 时拖出去：结果是开一个新窗口、关掉旧窗口，等于换了个窗口。Swift 侧这时拖 tab 本来就是拖窗口（4a-3），不会发起；Rust 再挡一道，什么也不做。挪到已有的窗口（`kelp_tab_move_to_window`）不受这条限制：把唯一的 tab 拖进别的窗口就是合并窗口，源窗口关掉。
  - 焦点（【读源码】`move_tab` 走 `tab_switched`）：挪进目标窗口的 tab，它的焦点 pane 按目标窗口有没有焦点报；源窗口切到别的 tab 时照常报。新窗口建出来时 view 默认算有焦点（Swift 随后把它设成 key）。
  - Swift 侧（kelp-e2 回的，2026-10-23）：
    - pasteboard 用 `com.kelp.tab`（内容是 tab id），和 pane 分开，不带 `.string`；接收方只收本进程发起的拖动（draggingSource 是我们自己的 view 或控制器）。
    - 侧栏列表和顶部 tab 条的 drop 一律调 `kelp_tab_move_to_window`，同一个窗口里的排序也走它：落点只有"插在第 index 个前面"一种换算。`kelp_tab_move`（"挪完在 to"）留给 winit 和 Drawn；【事实，kelp-e2 grep 过】Swift 现在没有调它。
    - 判断拖出窗口：`draggingSession(_:endedAt:operation:)` 里 operation 是 none，`NSApp.currentEvent` 是 leftMouseUp（是 keyDown 就是按 Esc 取消：【事实，kelp-e2】Esc 取消时 operation 也是 none，落点是指针当时的位置），而且落点不算落在 Kelp 上（`dropsOnKelp`）：落点上最上面的窗口（`windowNumber(at:)`；别的进程的、层级不低于拖动层 `kCGDraggingWindowLevel`（500）的窗口，和查不到主人、层级的窗口（当它已经没了，比如拖动图像正在收起）都跳过，往下找，见 `ownerOfTopWindow`，复查建议）是别的 app 的、或者没有窗口，就不算；是本进程的（终端窗口、拖动图像或别的），按 frame 看落点在不在某个显示着的终端窗口里（含标题栏）。找不出来（看满 8 层、窗口号兜圈，或者跳过查不到的窗口以后到了底：参考窗口已经没了时 `windowNumber(at:belowWindowWithWindowNumber:)` 返回什么，头文件没写，ac9 复查）时也按 frame 判断：判不出来时宁可取消这次拖动（重拖一次就行），不误开新窗口（还得把 tab 拖回去）。Kelp 窗口被别的 app 盖住时，松在那个 app 上算拖出；不论拖动图像松手时还在不在落点上，松在自己的终端区都不开新窗口。进程号用 `CGWindowListCopyWindowInfo` 只取那一个窗口的 `kCGWindowOwnerPID`（CGWindow.h 列在必有的键里，`kCGWindowName` 才是可选的），层级取同一次查询里的 `kCGWindowLayer`。找窗口、查主人和层级各是一个测试缝（`windowBelow`、`windowInfo`），合起来的 `topWindowOwner` 也能整个换掉。落在 Kelp 窗口里、又不在放置目标上：算取消，滑回原处。落在别的 app 上：算拖出（source mask 在 app 外是 []，那边收不了），和 Safari、Chrome 一样开新窗口。currentEvent 这一条【待验证】，写进手动步骤实测。
    - 新窗口的位置：调 `kelp_tab_move_to_new_window` 之前先存下落点，`NEW_WINDOW`（在这次调用里同步派发）按 seed 取走，下一轮建窗口时用：不错开，摆到 tab 条正好在指针下面，再收进屏幕里；大小照 ⌘N 用源窗口的。不改 ABI。
    - 松手到新窗口出来之间 Swift 也不藏 tab：几十毫秒；藏了的话，建窗口失败或 seed 过期时还要再显示回来，多一条路。
    - 新窗口由 `Runtime.openNewWindow` 照常 present（设成 key），焦点跟着 tab 走，和 ⌘N 一样。
    - 源窗口在拖动中途关掉：tab 拖进别的窗口、源窗口拆空时，`CLOSE_WINDOW` 在 drop 的那次调用里派发，之后 AppKit 才把 endedAt 交给来源（源窗口的 tab 条）。Swift 那边 handle 是 nil 就跳过，pane 已经这样做了。Rust 不用改。
    - 唯一的 tab：Swift 这时拖 tab 格子就是拖窗口（4a-3），侧栏只有一行时也不发起拖动；Rust 再挡一道。
    - 拖动结束照 pane 那样补一次 `kelp_window_mouse_move` 或 `kelp_window_mouse_exit`。
  - Swift 侧的做法（【已做】，`macos/KelpShell/TabDrag.swift`）：
    - 顶部 tab 条：在格子上按下再拖过阈值，有多个 tab 时开拖动会话（`TabStrip.drag(_:from:)`，来源是 tab 条），只有一个时照旧拖窗口。图像和 pane 的一样，是写着标题的圆角块，宽度是格子的宽（夹到 80–240 pt），中间在指针下面。按下仍然选中 tab，所以拖的总是活动 tab；同一个窗口里排序时活动 tab 不变，松手后还是它。
    - 侧栏：NSTableView 自己开会话。`pasteboardWriterForRow` 只在有多个 tab 时给，只有一行时拖不动；图像是那一行。能放的操作在 loadView 里设：app 里 `.move`，app 外 `[]`。
    - 接收：顶部 tab 条和侧栏共用 `TabBarDrop`（本进程的 pane 或 tab），落点的算法和 pane 一样。tab 走 `TabActions.moveTab` → `kelp_tab_move_to_window`。只认本进程开的拖动（draggingSource 不是 nil），不看来源是什么类型：NSTableView 拖动时来源是不是表格本身，SDK 头文件里没写。是不是从别的窗口拖来的，挪之前按 Swift 这边的快照判断：tab 不在这个窗口的快照里，就是别的窗口拖来的，挪完把这个窗口设成 key（`Runtime.present`）。
    - 开始拖（`TabActions.tabDragBegan`）：`Runtime.dragSource`（原来的 `paneDragSource`）留着源窗口的控制器，到拖动结束为止；同时记下按下的点离窗口左上角多远。侧栏不用 `willBeginAt` 给的点（SDK 没写它是按下的点还是过了拖动阈值的点），用 `SidebarTable.mouseDown` 记下的按下位置，和顶部 tab 条一样（复查建议）。
    - 拖动结束（`TabActions.tabDragEnded` → `TerminalWindowController.tabDragEnded`）：三个条件都满足才开新窗口：没放下（operation 是 none）；当前事件是 leftMouseUp；落点不算落在 Kelp 上（`dropsOnKelp`，见上面"判断拖出窗口"）。新窗口的 frame：大小照源窗口，摆成按下的那一点正好落在松手的地方，再收进落点所在那块屏幕的 visibleFrame（`fit`），在 `kelp_tab_move_to_new_window` 这次调用期间放在 `Runtime.newWindowFrame` 里。`NEW_WINDOW` 在调用里同步派发，取走这个 frame 带到下一轮；`openNewWindow(seed:frame:)` 照它摆，不错开，再照常 present。最后照 pane 那样按落点补报指针（`dragEnded(at:)`，原来的 `paneDragEnded`）。源窗口已经关了时 handle 是 nil，什么也不开。
    - 限制：
      - 拖到 tab 条两端会自动滚动（G1），和 pane 一样。
      - 松手到新窗口出来之间（几十毫秒）tab 还显示在原窗口里，按定稿不藏。
      - 只剩一个 tab 的窗口，从 tab 栏上拖不出它，所以没法靠拖 tab 把两个窗口合并。Rust 支持这样做，`RuntimeTests` 直接调 `moveTab` 测过。
    - 测试：
      - `TabDragTests`：
        - 多个 tab 时拖格子开会话：来源、按下的事件、pasteboard 里只有 `com.kelp.tab`、图像在指针下面、告诉窗口控制器按下的屏幕坐标、一次按下只开一次；会话没开时不报开始拖。
        - 拖动结束交给窗口控制器：带上 tab、松手的点、放下了没有；pasteboard 里没有 tab 时不交。
        - 侧栏：多行时能拖，只有一行、行号不对时不拖。
        - tab 条和侧栏收本进程的 tab，插在落点，别的进程的不收，pane 照旧。
        - `fit` 的几种情况。
      - `TabStripTests.testDraggingTheOnlyCellMovesTheWindow`：只有一个 tab 时拖格子拖窗口。
      - `RuntimeTests.testATabMovesBetweenWindowsAndOutToANewOne`（真库、真 zsh、Native），依次是：
        - 同一个窗口里排序：活动 tab 不变，不设 key；
        - 拖进另一个窗口：成为那里的活动 tab，那个窗口设成 key；
        - 不开新窗口的四种情况：Esc（currentEvent 是合成的 keyDown）、放下了、最上面是本进程的终端窗口、最上面是本进程的别的窗口（当作拖动图像）而落点在 a 的 frame 里；落点在 a 的 frame 里、最上面是别的 app 的窗口时开（`topWindowOwner`、`isOnScreen` 都换掉）；
        - 拖出所有窗口：开新窗口，frame 按落点、大小照源窗口，设成 key，tab 挪进去；
        - 源窗口被拖空收到 `CLOSE_WINDOW`，之后拖动才结束：不出事，不开窗口。
  - 测试计划：
    - appcore：tab 在两个窗口之间挪，index 的各种落点；同一个窗口里等于排序；目标窗口正在关、Drawn、tab 不认识时不动；拖出窗口发 `NEW_WINDOW`，新窗口 attach 后 tab 过去、原窗口空了发 `CLOSE_WINDOW`；`drop_seed` 和过期后 tab 不动；同一个 tab 拖两次只开一个窗口；新窗口出来之前 tab 被拖进第三个窗口，新窗口开 home 的 tab、不抢；唯一的 tab 不开窗口；挪过去以后焦点上报各一次。
    - kelp-ffi：经 C ABI 走一遍跨窗口挪 tab 和拖出开新窗口（窗口在 `NEW_WINDOW` 之后由测试自己 `kelp_window_new`，带回 seed），在 `CLOSE_WINDOW` 的回调里 free 源窗口，之后不再有带它的 ud 的效果。
    - Swift（kelp-e2）：RuntimeTests 接真库走一遍（换掉 present，不弹窗口）：tab 拖进另一个窗口；拖出窗口按 seed 定位；Esc 取消不开窗口（currentEvent 换成合成的 keyDown）。
    - 变异核对：Native 和正在关的检查、重复 seed 的检查、唯一 tab 的检查、index 换算。

### 3.7 字符串、内存、错误

- **传入参数**：一律只在调用期间有效，Rust 需要时自己拷贝。
- **Rust 分配、返回给 Swift 的字符串**：用 `kelp_string_s{ptr,len}`，Swift 用完调 `kelp_string_free`。
- **效果里的数据**：只在回调期间有效；Swift 要留着就先拷成 `String` 或 `Data`。
- **冷路径的结构化数据用 JSON**：菜单 spec、提示框、tab 快照、Settings 都属于这类，spike 已经是这种做法。热路径（按键、鼠标、帧）用 C 结构体。
- **错误**：构造函数失败返回 NULL，并经日志说明原因；其他函数失败返回 false 或打日志。不设计错误码，和 Ghostty 一样。
- **panic**：每个 `extern "C"` 函数都用 `catch_unwind` 包住。release 构建打日志后返回失败值（NULL、false、空字符串）；debug 构建保留 abort，让问题当场暴露。
- **日志**：kelp-ffi 自己初始化 logger（现在由 kelp-app 的 `main.rs` 用 env_logger 初始化），在 `kelp_app_new` 里做一次。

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

### 3.9 资源路径：宿主显式传入（第 1 阶段做）

2026-10-21 由 orchestrator（kelp-f6）定，方案是 kelp-e2 写的。

- **现状**【事实】：
  - `shell_integration::zsh_dir()` 和 `bin_dir::setup()` 都按 `current_exe` 推断位置：
    - 在 `*.app/Contents/MacOS/` 里时，zsh 脚本只读 `Contents/Resources/shell-integration/zsh`；不在 .app 里时，用编译时的 `env!("CARGO_MANIFEST_DIR")/shell-integration/zsh`；
    - 命令行工具在 exe 同目录下找 `kelp-cli`，找不到再找 `kelp`，用 dev 和 ino 排除 exe 自己。
  - 找不到时只写一条 warn，新 tab 不注入、不设 `KELP_BIN_DIR`。
  - `zsh_dir()` 用 `OnceLock` 缓存，第一次调用就定死了。
  - 【实测】`env!("CARGO_MANIFEST_DIR")` 的字面量是编译机器上的绝对路径，release 二进制里也有，strip 去不掉，`--remap-path-prefix` 也改不了。`package-macos.sh` 的 strings 检查（dev/kelp-package-remap）为它单独放行了一处。
- **做法**：
  1. **显式传值，不用全局的 `set_dir`**。kelp-appcore 加：
     ```rust
     pub struct Paths { pub zsh_dir: Option<PathBuf>, pub cli: Option<PathBuf> }
     impl Paths {
         pub fn from_host(resources_dir: Option<&Path>, cli: Option<&Path>) -> Paths; // Swift 外壳
         pub fn infer() -> Paths; // winit 前端，规则同现在（除了下面第 4 条）
     }
     ```
     - Session 持有一份 `Paths`：开 tab 时把 `paths.zsh_dir.as_deref()` 交给 `shell_integration::env`；`bin_dir::setup` 改成接收 `cli: Option<&Path>`，清理残留目录照旧。
     - 不用 `set_dir` 的原因：`OnceLock` 要求它赶在第一次调用之前，顺序错了不报错，只会悄悄用推断的结果；显式传值没有顺序问题，测试也能直接注入临时目录。
  2. **经 `kelp_app_new` 的 `argv_json` 传**，不新加 C 结构体：
     - 键是 `"paths": {"resources_dir": "…", "cli_path": "…"}`，两项都可以省略或写 null；
     - 理由：少一个 FFI 类型，只有一个配置通道，以后加字段不动 ABI；
     - 路径不是合法 UTF-8 时 warn，当作没给。
     - Swift 端：`resources_dir` 取 `Bundle.main.resourceURL`，`cli_path` 取 `Bundle.main.url(forAuxiliaryExecutable: "kelp-cli")`。
  3. **宿主给的路径不合格时 warn，不回退**：
     - `resources_dir/shell-integration/zsh/.zshrc` 要存在；
     - `cli_path` 要是普通文件，而且不是 `current_exe` 自己；
     - 不合格就写一条 warn，warn 里带上宿主给的路径，值记成 None，不再按 `current_exe` 推断，和现在"在 .app 里不回退"的规则一致。
  4. **`CARGO_MANIFEST_DIR` 回退不进打包构建**（2026-10-22 kelp-f6 改定，原来是"只在 `debug_assertions` 下编译"）：
     - 原来的做法会让用户日常用的 `cargo run -p kelp-app --release`（不在 .app 里）没有 shell integration，所以改看是不是打包构建：`package-macos.sh` 构建时设 `KELP_PACKAGED=1`，`option_env!("KELP_PACKAGED")` 为 None 时才编进 crate 目录；
     - 打包构建不在 .app 里运行时没有 shell integration，warn 写明原因是"打包构建只在 app bundle 里找脚本"；
     - 做完以后删掉 `package-macos.sh` 里 strings 检查对这一处的放行。
  5. 第 6 阶段换成 xcodebuild 以后，`cargo build -p kelp-ffi -p kelp-cli` 照样带上 `package-macos.sh` 的 `--remap-path-prefix` 参数。
- **分工**：
  - kelp-e2：kelp-appcore 的 `Paths`、`bin_dir::setup` 的签名和两边的单元测试；Swift 端取 Bundle 路径；Xcode 的拷贝阶段（§4.1）；
    - 【已做】`Paths`（`kelp-appcore/src/paths.rs`）、`bin_dir::setup(cli)`、`find_zsh_dir` 的回退做成参数（打包构建传 None，见第 4 条的改动），`package-macos.sh` 的放行已删。过渡：Session 在 `new` 里先用 `Paths::infer()` 填，由 kelp-99 改成从参数传；
  - kelp-99：kelp-ffi 解析 `argv_json` 里的 `paths`，Session 持有 `Paths`；
  - 先定下 `Paths` 的签名，两边并行做。
- **测试**（都不开窗口，只用临时目录，不碰 HOME）：
  - appcore：
    - `from_host`：目录里有 `.zshrc`、没有 `.zshrc`；cli 存在、不存在、就是 exe 自己；两个参数都没给时得到 None；
    - `infer` 的现有测试照旧。回退目录做成 `find_zsh_dir` 的参数（`Option<&Path>`，release 构建传 None），另加一条测 None：不在 .app 里时得到 None。这样平常的 debug `cargo test` 就能测到 release 的行为；
  - kelp-ffi：Rust 测试调 `kelp_app_new`，`paths` 指向临时目录，检查新 tab 的环境里 `ZDOTDIR` 指向那里、`KELP_BIN_DIR` 已设；只开 PTY；`argv_json` 里的路径不是 UTF-8 或者不合格时，得到 None；
  - Swift 进程内测试：Bundle 里有 `Resources/shell-integration/zsh/.zshrc` 和 `MacOS/kelp-cli`，漏了拷贝阶段时这里会失败；交给 `kelp_app_new` 的两个路径都不是 nil；
  - 手动（交给用户）：Xcode 跑 Debug 版开一个 tab，`print -r -- $KELP_SHELL_INTEGRATION $KELP_BIN_DIR` 两个都有值，`kelp --help` 能跑。
- **第 1 阶段建工程时实测**【待验证】：
  - Copy Files 阶段能不能在拷贝时把 `kelp` 改名成 `kelp-cli`；不能就改用 Run Script 跑 `ditto` 再签名；
  - 文件夹引用会不会拷 `.zshrc` 这类点文件（现在打算用 Run Script 跑 `ditto`，不依赖它）。

## 4. 构建

### 4.1 谁是顶层

| 方案 | 事实依据 | 结论 |
|---|---|---|
| (a) cargo 的 build.rs 调 swiftc，Rust 二进制是主程序 | spike（41dbd28b）已经跑通 | 不适合 B：入口和 AppDelegate 仍归 Rust/winit；没有资源编译、App Intents 元数据提取和 Swift 增量编译 |
| (b) Xcode 工程做顶层，Build Phase 调 cargo | Ghostty 的工程**不**在 Build Phase 里调 zig（`project.pbxproj` 唯一的脚本阶段是 swiftlint） | 不推荐在 Build Phase 里调 cargo：Xcode 的环境里找 PATH 和 rustup 容易出问题，也会把 cargo 的输出混进 Xcode 日志 |
| (b') SwiftPM（`swift build`） | 【实测】能链接 Rust staticlib，`swift test` 能跑 XCTest 和 swift-testing；**出不了 .app**，**不跑** App Intents 元数据提取 | 只适合跑 Swift 单元测试，不适合做出 app |
| (c) **脚本串起来：先 cargo，再 xcodebuild**（Ghostty 的做法：先 `zig build` 出库，再 `xcodebuild`） | `macos/AGENTS.md:4-11`，`build.nu` | **推荐** |

推荐流程：

```
scripts/macos-dev.sh [debug|release] [--run | --test] [--update-libs]
  0. export MACOSX_DEPLOYMENT_TARGET=14.0；target 目录取自 cargo metadata（认 CARGO_TARGET_DIR）
  1. cargo rustc [--release] -p kelp-ffi --lib -- --print native-static-libs   # 出 libkelp_ffi.a，顺带打印系统库
     cargo build [--release] -p kelp-cli        # 分两次，避免 feature 统一把 toml_edit 等带进 kelp-cli
     → $target/{debug,release}/libkelp_ffi.a、kelp
  2. 系统库清单与 macos/Config/RustLibs.xcconfig 的 KELP_RUST_NATIVE_LIBS 比对，不一致就报错退出；
     --update-libs 时改写 xcconfig
  3. xcodebuild -project macos/Kelp.xcodeproj -scheme Kelp -configuration {Debug,Release}
       -derivedDataPath $target/xcode/DerivedData -destination platform=macOS
       SYMROOT=$target/xcode OBJROOT=$target/xcode/DerivedData/Build/Intermediates.noindex
       KELP_RUST_LIB_DIR=$target/{debug,release} MARKETING_VERSION=<kelp-app 的版本>
       build | test
  4. --run：执行 $target/xcode/{Debug,Release}/Kelp.app/Contents/MacOS/Kelp
```

- 【实测】kelp-ffi 没重编时，cargo 回放缓存的输出，`--print native-static-libs` 的结果照样有；脚本另存一份在 `$target/xcode/native-static-libs-<profile>.txt` 兜底。debug 和 release 的清单一样。
- 【实测】`OBJROOT` 要显式给：xcodebuild 把 `-derivedDataPath` 里的 `/private/tmp/...` 规整成 `/tmp/...`，Run Script 的沙盒按 `/tmp/...` 放行，内核看到的是 `/private/tmp/...`，脚本连自己的脚本文件都读不了（"Operation not permitted"）。作为 build setting 传的路径保持原样。target 在仓库里时不受影响。
- 【实测】本机的 destination 报成 `arch:arm64e`，`-destination platform=macOS,arch=arm64` 匹配不上，所以只写 `platform=macOS`。
- 【实测】路径带空格：xcconfig 里 `OTHER_LDFLAGS` 的 `libkelp_ffi.a` 路径要加引号，否则在空格处被拆成两个参数，链接失败（ac9 复查发现）。加了以后，仓库路径（ac9）、Rust 产物和 Xcode 产物的目录（kelp-e2）带空格时都能构建，测试全过。往 build setting 里加路径时照这样加引号。

- **Xcode 工程不调 cargo**：只按 `KELP_RUST_LIB_DIR` 链接 `libkelp_ffi.a`。
- **系统库**：staticlib 不带它依赖的系统库，Xcode 链接时要补上。清单用 `cargo rustc -p kelp-ffi --lib -- --print native-static-libs` 生成，写进 xcconfig 的 `OTHER_LDFLAGS`；`macos-dev.sh` 每次比对，变了就报错，提醒更新 xcconfig。
- **build settings 放进 xcconfig**：`macos/Config/{Shared,Debug,Release}.xcconfig`（加上 `RustLibs.xcconfig`）。pbxproj 只放 target、文件和构建阶段，减少手改 pbxproj 的次数和冲突。
- **资源放进 bundle**：一个 Run Script 阶段（"Copy Command Line Tool and Shell Integration"）把 `kelp` 拷成 `Contents/MacOS/kelp-cli`、把 zsh 脚本拷到 `Contents/Resources/shell-integration/zsh/`。
  - 【实测】Copy Files 阶段不能改名，所以 kelp-cli 也走 Run Script。
  - 【实测】脚本沙盒（`ENABLE_USER_SCRIPT_SANDBOXING=YES`）只让读写声明过的输入输出和 `TEMP_DIR`：`ditto` 覆盖已有文件报 "Operation not permitted"，所以先 `rm` 再 `cp`；`codesign` 要在文件旁边写临时文件，所以先在 `TEMP_DIR` 里签好再拷进包。
  - zsh 脚本逐个文件声明、逐个拷，点文件不会漏。列表由生成器扫描 `shell-integration/zsh` 得到（见下一条）；kelp-appcore 的 `the_xcode_project_copies_every_script` 检查 pbxproj 的拷贝列表和输入输出声明跟这个目录一致。
  - 路径由宿主经 `kelp_app_new` 显式交给 appcore（§3.9），不再靠 `bin_dir.rs` 和 `shell_integration.rs` 按 `Contents/MacOS` 推断；winit 前端照旧推断。
  - Debug 构建也要拷：Xcode 编出来的程序在 `Kelp.app/Contents/MacOS` 里，`shell_integration` 只认 Resources 下的脚本，不回退到 crate 目录；漏拷不报错，只写一条 warn，新 tab 没有 shell integration。
  - 宿主给的路径不合格时只 warn、不回退（§3.9），所以 Xcode 的拷贝阶段漏了，Swift 进程内测试会先发现。
- **工程文件由脚本生成**（kelp-f6 定，2026-10-22）：`macos/Kelp.xcodeproj/project.pbxproj` 不手改，由 `scripts/gen-xcodeproj.py` 生成（只用 Python 标准库，不用 XcodeGen）。
  - 加、删、改名 Swift 文件以后跑 `scripts/gen-xcodeproj.py`，把生成的 pbxproj 一起提交。合并时 pbxproj 冲突了，先随便取一边，合完再跑一次。
  - 文件列表都是扫描目录、按名字排序得到的：`macos/KelpShell/*.swift` 进 KelpShell.framework，`macos/KelpShellTests/*.swift` 进测试 target，`macos/Config/*.xcconfig`，`shell-integration/zsh/*`。目录下只放平的文件，生成器不扫子目录（`KelpShell/CKelp` 是固定写进去的）。加 target、加构建阶段要改生成器本身。
  - 对象 ID 由名字的 md5 算出，同一个文件在哪个分支生成 ID 都一样，两个分支各加一个文件，合并后重新生成就行。
  - `macos-dev.sh`（`macos-test.sh` 也经过它）构建前先跑 `scripts/gen-xcodeproj.py --check`：pbxproj 和生成结果不一致就失败，并提示重新生成。原因是加了 Swift 文件、没重新生成时，xcodebuild 不报错，只是不编那个文件。
- **workspace 根目录照常能跑**：`cargo build`、`cargo test`、`cargo clippy` 不涉及 Swift。
  - `kelp-ffi` 的 `crate-type = ["staticlib", "rlib"]`，rlib 供 Rust 测试用；
  - 第 5 阶段删掉 `kelp-settings-ui` 后，cargo 构建不再需要 swiftc。

### 4.2 Swift 侧的测试

- **硬性规则：测试不能启动 app**。
  - Xcode 默认的单元测试 bundle 带 `TEST_HOST=Kelp.app`，`xcodebuild test` 会启动整个 app、开窗口、抢焦点，违反 AGENTS.md。
  - 所以 Swift 代码放进一个 framework 或静态库 target（例如 `KelpShell`），app target 只留 `@main` 入口；
  - 测试 bundle 链接这个 framework，**不设** `TEST_HOST` 和 `BUNDLE_LOADER`，用 `@testable import KelpShell`。测试进程因此不是 .app，系统通知的默认实现（`AgentNotifications.inApp`）靠的就是这一层。
- **怎么跑**：`scripts/macos-test.sh`，即 `scripts/macos-dev.sh debug --test`，最后打印通过、失败、跳过的个数（取自 `$target/xcode/TestResults.xcresult`）。【实测】链接真的 `libkelp_ffi.a`，40 个测试全部通过、0 跳过（2026-10-22）。
- **不开窗口的约束**：
  - 窗口只建不显示，activationPolicy 设成 Prohibited；
  - 用合成的 NSEvent 直接调自己的 view，不注入系统事件。这和 spike、keylat 的做法一样，符合 AGENTS.md。
  - 会显示东西、抢焦点、开别的 app、等真的鼠标的调用，默认实现要么在窗口不显示时什么也不做，要么在测试建 Runtime 的地方统一换掉（`KelpShellTests/TestSafety.swift` 的 `Runtime.silenceForTests`，`RuntimeTests.open` 和 `SettingsTests.runtime` 都调）。起因：2026-10-23 一个用例走到了真的 `beginDraggingSession`，xctest 停在 `NSCoreDragManager _dragUntilMouseUp` 里等真的鼠标松开，停了 3 个小时（kelp-e2）。清单（2026-10-23）：
    | 调用 | 在哪 | 测试里怎么挡 |
    |---|---|---|
    | `beginDraggingSession`（拖 pane；顶部 tab 条拖 tab） | `TerminalWindowController.beginDraggingSession`（PaneDrag.swift；TabDrag.swift 的 `TabStrip.drag`） | view 不在显示着的窗口里时返回 false，不调真的 `openDraggingSession`（`TestSafetyTests`，变异过）；用到的用例另外换成记录的 |
    | NSTableView 自己开的拖动会话（侧栏拖 tab） | `SidebarTabsController` 的 `pasteboardWriterForRow` | NSTableView 拿到 writer 才开会话：窗口不显示时 `pasteboardWriterForRow` 返回 nil（`TabDragTests` 先断言这一条，再换掉 `isOnScreen` 测正常情况）；不做变异，去掉就会真的开。测试也不对侧栏的 table 发 mouseDown（会进 table 自己的跟踪循环）。`willBeginAt`、`endedAt` 只转给 `TabActions`，没有测试 |
    | `performDrag`（拖窗口，tab 条） | `TabStrip.dragWindow` | 窗口不显示时不拖；`TabStripTests` 换成记录的 |
    | 右键菜单 `popUp` | `TerminalWindowController.popUp` | 窗口不显示时不弹（`TestSafetyTests.testAHiddenWindowNeverPopsUpAMenu`）；用到的测试换成记录的 |
    | sheet（`beginSheetModal`） | `DialogPresenter` | 已有：窗口不显示时不挂，当场回报（`DialogTests`） |
    | `makeKeyAndOrderFront`（新窗口、pane 或 tab 拖进来） | `Runtime.present` | `silenceForTests` 换掉；要断言的用例换成记录的 |
    | `NSApp.activate`（ACTIVATE） | `Runtime.activate` | `silenceForTests` 换掉 |
    | `requestUserAttention`（REQUEST_ATTENTION） | `Runtime.requestAttention` | `silenceForTests` 换掉 |
    | 用文本编辑器打开文件（OPEN_TEXT_EDITOR） | `Runtime.openTextEditor` | `silenceForTests` 换掉 |
    | 设置窗口 `makeKeyAndOrderFront` | `SettingsWindowController.showsWindow` | `silenceForTests` 设成 false |
    | `UNUserNotificationCenter`（问权限、发和清 agent 通知、设 delegate） | `AgentNotifications` 的 `authorization`、`requestAuthorization`、`add`、`removeDelivered`、`install` | 默认实现先看 `inApp`：不是 .app 的进程（xctest）、或者加载了 XCTest（挂在 app 里跑的测试）时什么也不做（`TestSafetyTests.testTheTestProcessIsNotAnApp`）；`silenceForTests` 再换掉一次；要断言的用例换成记录的 |
    | `NSApp.terminate`（QUIT） | `Runtime.terminate` | 不换：退出的是 xctest 自己，不碰用户；用到的用例换成记录的 |
    | 切全屏 `toggleFullScreen`（TOGGLE_FULLSCREEN） | `TerminalWindowController.handle(effect:)` | 窗口不显示时不切（会把窗口显示出来、进全屏 Space）；不做变异，去掉就会真的切 |
    | 用户的剪贴板（`NSPasteboard.general`，host 的剪贴板回调） | `Clipboard.host` | `silenceForTests` 换成整个测试 bundle 共用的一块唯一名字的剪贴板，bundle 跑完 `releaseGlobally`（`RuntimeTests.testCopyingInATestLeavesTheUsersClipboardAlone` 经真库复制，断言 general 的 changeCount 不变） |
    | `NSOpenPanel`（导入配色） | `SettingsImportPage.chooseFile` | SwiftUI 按钮，测试按不到；没有测试走到 |
    | 在 Finder 里显示（`activateFileViewerSelecting`，导入配色以后的 Reveal） | `SettingsModel.reveal` | SwiftUI 按钮，测试按不到；没有测试走到 |
    | `runModal`、`makeKeyAndOrderFront`、`activate`（启动、ABI 不符） | `AppDelegate` | 测试 bundle 不建 AppDelegate（不设 TEST_HOST） |
    | 拖 split view 的分隔条（`NSSplitView.mouseDown` 的跟踪循环） | `NativeChromeTests` | 先把拖动和松开投递进本进程的事件队列，跟踪循环取到松开就返回 |
  - xctest 跑过 10 分钟（`KELP_XCTEST_LIMIT` 秒）就由 `scripts/xctest-watchdog.sh` sample 主线程（全文在 `$target/xcode/xctest-sample.txt`，主线程最深的 40 行打印出来）再停掉。只看这次 xcodebuild 自己起的 xctest。
  - DerivedData 和 xcresult 都在 `$target/xcode` 下（`-derivedDataPath`、`-resultBundlePath`），不写 `~/Library/Developer/Xcode/DerivedData`。自己写的脚本用 `test-without-building -xctestrun` 时也要带上这两个参数：不带的话每跑一次都在 `~/Library` 里留一个约 74M 的 xcresult（【实测】2026-10-23，删掉的 211 个 `Kelp-*` 里有这样来的）。
- **测试链接什么**：链接真的 `libkelp_ffi.a`。渲染可以用一个不挂在窗口上的 CAMetalLayer：wgpu 只在 layer 挂在窗口上时做遮挡检查，单独的 layer 能真的取 drawable 和 present（【实测】kelp-render 04183a20 的 `crates/kelp-render/tests/it/surface_layer.rs`）。
- **按不到的 SwiftUI 控件**【事实】：SwiftUI 按钮在进程内按不到，spike 为此导出了测试入口。"测试入口会进 release 包"的问题已经修了（a8dc7cb4，`#if KELP_TEST_HOOKS`）。
- **不跑 Xcode UI 测试**：它要真实窗口和辅助功能权限，相关验证写成手动步骤交给用户。

### 4.3 spike（41dbd28b、a8dc7cb4）的经验

- 【事实】**debug 构建 minos 11.0 时，`libswift_Concurrency` 被记成 `@rpath`**：
  - rustc 默认最低系统 11.0，链接器按 SDK 里的 `$ld$previous` 把它记成 `@rpath/libswift_Concurrency.dylib`，可执行文件没有 rpath 就启动不了。
  - spike 的办法是给 kelp-app 加 build.rs，加上 `-rpath /usr/lib/swift`。
  - 【实测，本次调研的小实验】设 `MACOSX_DEPLOYMENT_TARGET=14.0` 后变成绝对路径 `/usr/lib/swift/...`。
  - 方案 (c) 的链接由 Xcode 做，最低系统统一为 14.0，这个坑就不存在了。cargo 一侧也统一设 14.0，让 Rust 目标文件的版本一致。
- 【事实】**`cargo:rustc-link-arg` 不会传给下游 crate**：spike 里每个链接 Swift 代码的二进制都要自己写 build.rs 加 rpath。方案 (c) 下没有这个问题。
- 【事实】**不能把工具链里给旧系统回退部署的目录加进库搜索路径**：回退用的 dylib（install name 是 `@rpath`）在工具链的 `usr/lib/swift-5.5/macosx`（还有 `swift-5.0`、`swift-6.2`）；链进去以后同样变成 `@rpath`。工具链的 `usr/lib/swift/macosx` 里是 `libswiftCompatibility*.a` 这类静态兼容库，链接时要用（`docs/design/settings-window.md` 的坑 1）。
- 【事实】**cargo 不把 `MACOSX_DEPLOYMENT_TARGET` 算进重编判断**：打包脚本因此先 `cargo clean -p`（`package-macos.sh:26-28`）。用 staticlib 时 cargo 没有链接这一步，影响变小，但脚本里仍然统一设置。
- 【实测，ac9】**`.cargo/config.toml` 的 `[env] MACOSX_DEPLOYMENT_TARGET` 不可靠**：shell 里设的值会盖掉它，用 `--manifest-path` 从别的目录构建时也读不到。所以由脚本 `export`。
- 【推断】**Rust 部分只能出一个 staticlib**：两个 staticlib 各带一份 std，同时链接会冲突。所以 Swift 只链接 `kelp-ffi`，其余 crate 都作为它的依赖进来。
- 【推断】**build.rs 里的 rerun-if-changed 列表要写全**：声明以后，漏写的 `.swift` 文件不会重编。方案 (c) 下 Swift 由 Xcode 编，这个问题也随之消失。
- 【事实】**模块缓存**：要指向构建目录，不要写到 `~/Library/Caches`。xcodebuild 的 `SYMROOT`、`OBJROOT` 放进 `target/xcode`，但它们管不到模块缓存，要另加 `-derivedDataPath target/xcode/DerivedData`，否则写到 `~/Library/Developer/Xcode/DerivedData`。【实测】加了以后都落在这里，`~/Library/Developer/Xcode/DerivedData/Kelp-*` 没有出现。Swift 运行库链的是 `/usr/lib/swift` 下的绝对路径。【实测，ac9】xcodebuild 会在 `$XDG_CONFIG_HOME`（没设时是 `~/.config`）下建 `swiftpm/` 目录，这是 Xcode 自己的行为，和 Kelp 无关。

### 4.4 打包和签名

| 现在（`scripts/package-macos.sh`） | 改成 Swift 顶层后 |
|---|---|
| `MACOSX_DEPLOYMENT_TARGET=14.0 cargo build --release -p kelp-app -p kelp-cli` | `cargo build --release -p kelp-ffi -p kelp-cli`，然后 `xcodebuild -configuration Release` |
| `kelp-app` 改名为 `Contents/MacOS/Kelp` | 由 Xcode 产出 `Kelp`（`PRODUCT_NAME=Kelp`） |
| 手写 Info.plist（bundle id `com.hjdmlabs.kelp`、版本号取自 `cargo pkgid`） | 交给 Xcode 的 Info.plist 和 build settings；版本号由脚本作为参数传给 xcodebuild（`MARKETING_VERSION`） |
| 拷 `assets/icon/Kelp.icns`（`make-icon.py` 生成、提交在仓库里） | 工程直接引用 `assets/icon/` 里的文件；或者以后换成 `Assets.xcassets` |
| `cp -R shell-integration`、`kelp-cli` | 一个 Run Script 阶段拷两样（§4.1、§3.9） |
| 第三方许可 HTML | 不变；cargo-about 对准 kelp-ffi 和 kelp-cli 的依赖图。Swift 代码是我们自己写的，不新增条目 |
| ad-hoc `codesign --sign -`，先签 kelp-cli 再签整个包，然后 `--verify --strict` | Xcode 设 `CODE_SIGN_IDENTITY=-`，kelp-cli 由 Run Script 用 `EXPANDED_CODE_SIGN_IDENTITY` 签；【实测】Release 包 `codesign --verify --strict --deep` 通过 |
| 用 mktemp、ditto、mv 原子替换 | 不变 |

以后上 Developer ID 和公证时，用 `xcodebuild archive` 加 `-exportArchive` 再加 `notarytool`。这是方案 (c) 选 Xcode 的一个理由。

### 4.5 开发者日常

- 【事实】现在是 `cargo run -p kelp-app --release`。
- 第 0–5 阶段：这个命令不变，仍然是 winit 前端，保证每天能用。Swift 外壳用 `scripts/macos-dev.sh release --run` 跑。
- 第 6 阶段切换默认入口后：
  - 日常改用 `scripts/macos-dev.sh release --run`；
  - 原计划 `cargo run -p kelp-app` 留作"通用 winit 前端"给 Win/Linux 防腐；2026-10-23 改成整个删掉（R1，见 §5 第 6 阶段）。
- 【推断】Xcode 里调试：Xcode 能直接打开工程，在 Swift 和 Rust 两边打断点，前提是 Rust 带 DWARF 调试信息。【待验证】

## 5. 分阶段迁移

每个阶段结束时，main 上 `cargo run -p kelp-app --release` 都能日常使用（第 6 阶段以前；winit 前端 2026-10-23 已删，见第 6 阶段）。负责人是建议，由 orchestrator 定。工作量是一人周（【推断】）。

| 阶段 | 内容 | 验收 | 负责人建议 | 工作量 |
|---|---|---|---|---|
| **0 把核心从 winit 拆出来** | 按下面的 7 步顺序做 | 行为不变，只有 confirm 从模态框变成 sheet 是预期变化（用户手动走一遍 §5.1 的清单）；全部测试通过；依赖检查：`kelp-appcore` 的依赖图里没有 winit 和 objc2-app-kit（写成测试）；clippy 干净 | kelp-99（app），kelp-e2 配合 kelp-platform 调用点 | 2–3 周 |
| **1 Swift 外壳最小可用** | `kelp-ffi`（句柄、tick、wakeup、frame、resize、scale、focus、occlusion、ASCII 按键、鼠标、滚动、效果派发）；`include/kelp.h`；`macos/` 工程（AppDelegate、一个窗口、TerminalView 用默认的 layer-backed NSView，传 NSView 给 wgpu，§3.5）；`scripts/macos-dev.sh`；选择入口靠脚本，cargo 默认仍是 winit | 一个窗口一个 tab 能打字、滚动、选区复制、改尺寸、切换 Retina 和外接屏、退出；`kelp_abi_version` 校验；Swift 单元测试在进程内合成 NSEvent 走通按键和 resize；§6 第 1 项剩下的手动部分并进这里：用户运行 Swift 版，窗口正常显示、改尺寸不拉伸不抖、在 Retina 和外接屏之间拖动后字不糊 | kelp-e2（Swift 和工程），kelp-99（kelp-ffi），kelp-b1（Renderer 接 `SurfaceTargetUnsafe` 已完成；resize 时同步画帧：`Session::resize_view`，§3.5） | 2 周 |
| 1b display link（可以和 2、3 并行） | `NSView.displayLink` 驱动 `kelp_window_frame`；按需启停；view 改成 CAMetalLayer backing layer | 安静窗口测量：持续输出时打字的 handler 到 present 的时间、帧节拍、空闲时 0 帧；用户手动看 ProMotion | 我 | 1 周 |
| **2 输入法** | 完整的 NSTextInputClient（preedit、commit、`firstRect`、`selectedRange`、`attributedSubstring`）；keyDown 流程和 Ghostty 记下的坑；`performKeyEquivalent` 配合 `key_is_binding`；左右 Option；dead key；带上 ime-fix 的经验（见下）；预编辑的宽度改由内核给出（见下） | 进程内测试：kelp-platform `macos_ime` 的 7 个场景改写成 Swift 进程内测试，另加控制字符；kelp-vt 的随机测试断言 `measure_text` 和喂进 Terminal 读光标列的结果一致，2027 开、关各一套；下面不一致清单里的每一项，预编辑的宽度和插入点都和上屏后相同；用户手动：拼音（含标点和鼠标点候选词）、日文、韩文、字符检视器、听写、dead key（`app-shell-architecture.md` §1.4 的清单）；【待验证】macOS 输入法组字时会不会给出带肤色的 emoji 或单个 RI（例如日文输入法的 emoji 候选） | kelp-e2，kelp-99、kelp-7e、kelp-b1 配合 | 1–1.5 周 |
| **3 菜单、提示框、Dock、退出** | 按 `kelp_app_menu_spec` 建 NSMenu，加 validate；右键菜单；sheet 形式的确认、提示、改名；Dock 角标和跳动；`applicationShouldTerminate`；tooltip、光标形状；Services 和最低限度的无障碍；剪贴板改用 NSPasteboard；拖放 | §5.1 清单里第 3 阶段的各项全部可用；进程内测试覆盖菜单快捷键匹配（照 `tests/macos_menu.rs`） | kelp-e2 | 1.5–2 周 |
| **4a tab 栏、侧栏、标题栏原生化（玻璃）** | 原生 tab 栏和侧栏（§1.4），`TABS_CHANGED` 和 tab 操作的 ABI（选中、新建、关闭、改名、拖动排序、右键菜单）；tab 位置和 `sidebar_width` 随配置推给 Swift；原生标题栏（删掉标题栏几何推送和拖动补丁）；全屏；macOS 26+ 用系统组件得到 Liquid Glass，14/15 退回 `NSVisualEffectView` 或纯色（`docs/research/liquid-glass.md`）；Session 在 Swift 前端不再生成 tab 栏的 UiList | tab 状态图标（图标、位置、tooltip 和已读的勾照 kelp-app.md §6.4）、拖动排序、改名、溢出、左右侧栏都和现在一致；VoiceOver 能读 tab；改尺寸时原生 tab 栏和 Metal 内容对齐（§6 第 9 项）；安静窗口测量玻璃侧栏放在 Metal 层旁边相对纯色的代价（liquid-glass.md §5 的 B 对 A） | kelp-e2（Swift），kelp-99（`TABS_CHANGED` 和 tab 的 ABI） | 2–2.5 周 |
| **4b 多窗口** | Rust 侧支持多个窗口（现在只有一个窗口，`app.rs:2804`；Session API 已经按 `WindowId`，§3.1）；`NEW_WINDOW` 效果；每个窗口一套 4a 的 tab 栏和侧栏 | 新建、关闭多个窗口；每个窗口的 tab、焦点、菜单状态各自正确；退出时按窗口确认 | kelp-99（多窗口模型），kelp-e2（Swift） | 1–1.5 周 |
| **5 Settings** | 把 kelp-settings-ui 的 Swift 代码并进工程，接 `kelp_config_*`（§3.6）；kelp-settings-ui crate 留给 winit 前端，第 6 阶段再删 | ⌘, 打开 Settings；修改后走 reload 路径生效；第 6 阶段删掉 crate 后 cargo 构建不再需要 swiftc | kelp-e2 | 0.5–1 周（不含 Settings 页面本身的功能） |
| **6 切换默认入口**（2026-10-23 用户定提前做，winit 前端直接退休，R1） | 原计划：§5.1 清单全部通过；`package-macos.sh` 改成 Swift 顶层；删掉 kelp-platform 的 AppKit 部分和 kelp-app 的 macOS 补丁；文档和 AGENTS.md 的日常命令改掉。实际做的：整个删掉 kelp-app、kelp-platform、kelp-settings-ui 三个 crate（不留"通用 winit 前端"）；设置窗口的 fixture 挪到 `crates/kelp-appcore/tests/fixtures`；`package-macos.sh` 改成 cargo 编 `libkelp_ffi.a` 和 `kelp` 以后跑 xcodebuild Release；AGENTS.md 去掉 winit 前端和 swiftc 两条；`scripts/check/run_checks.sh` 去掉 kelp-app 一段，改为 release 编 kelp-ffi 和 kelp-cli | 打包产物签名校验通过；用户用 Swift 版日常使用一周没有回退（Win/Linux 暂不考虑，用户 2026-10-23 定） | orchestrator 统筹，kelp-e2 负责打包 | 1 周 |

**4a 和第 1–3 阶段的依赖**（kelp-b1 整理，kelp-99 已确认并补充）：

- 硬依赖：
  - 第 1 阶段：Swift 窗口、kelp-ffi 和效果派发；
  - 第 3 阶段：tab 的右键菜单走 `POPUP_MENU`，状态图标的 tooltip 走 `SET_TOOLTIP`。
- 不依赖：
  - 第 2 阶段（输入法）、1b（display link）、第 5 阶段（Settings）；
  - 分屏（`docs/design/splits.md` 的第 3 阶段）：【事实】main 上一个 tab 现在只有一个 pane，appcore 里还没有"焦点 pane"。快照规则现在就按 splits.md §1 定，只有一个 pane 时取它；分屏先做完的话，"焦点 pane 变了也要发"自然就有。
- 改名（orchestrator 定）：4a 在原生 tab 里就地编辑（双击 tab 或菜单里的 Rename Tab 都进入就地编辑），Rust 只要 `kelp_tab_rename(id, title)`。理由是就地编辑更顺手，也是 macOS 原生 tab 的做法。所以第 3 阶段的改名 sheet 不是 4a 的硬依赖；它照样给第 4a 阶段之前的 Swift 版用。
- 接口（kelp-99 定）：
  - `TABS_CHANGED`：一开始就做成窗口效果（带 `win_ud`），4b 不用改 ABI。每次派发效果前算快照，和上次发出去的比，没变就不发（【推断】有的程序用 OSC 在标题里转圈，一秒十来次）。原来定的是每轮 tick 一次，ABI 对齐时改了（§3.6 末尾）。tab 标题取焦点 pane 的，状态汇总所有 pane。
  - tab 位置（top/left/right）和侧栏宽度、折叠状态单独一个窗口效果 `TAB_LAYOUT_CHANGED`，建窗口时、配置重载和侧栏状态变了时发，不并进 `TABS_CHANGED`，让后者尽量小。
  - tab 操作全按 `TabId`（u64），不按下标：快照和用户操作之间 tab 可能已经变了。拖动排序传 `(id, 新下标)`，Rust 按当前顺序夹到合法范围。
  - Swift → Rust 的反方向：用户拖完侧栏宽度、折叠或展开时 Swift 回调 Rust（`kelp_window_sidebar_changed`），Rust 存进状态文件；改 tab 位置走右键菜单里现有的 Move Tabs 命令（`tab_position::save` 写配置、重载），不另加调用。拖宽度时终端区每一帧都跟着 resize，和现在的自绘侧栏一样；【待验证】列数一变就要 reflow，代价等 kelp-vt 的 reflow 做完后，在验收的"改尺寸时对齐"那一项一起量。
  - 右键菜单：Swift 上报 tab id（不带坐标），Rust 照现在的 `context_menu` 给出内容，经 `POPUP_MENU` 弹出（anchor 为 SAVED，Swift 在自己记下的位置弹），选中的项走现有的回调。
  - chrome 模式：`Session::attach_window` 时传 `Drawn` 或 `Native`。winit 前端传 `Drawn`，行为不变；`Native` 时 Session 不生成 tab 栏的 UiList，不做 tab 栏的命中测试，也不推标题栏几何（`set_titlebar`、`TitlebarMetrics`）。属于 appcore 内部，算在 4a 里 kelp-99 那份。
- 分工和顺序：kelp-99 那份（快照和去重、两个效果、tab 操作和反方向回调的 ABI、chrome 模式、appcore 测试）【推断】约 1 周，包含在 4a 的 2–2.5 周里，ABI 先定好就可以和 kelp-e2 的 Swift 部分并行。4a 开工前由 kelp-99 先把 ABI 草案写进 §3.6，排在分屏第 3 阶段之后（orchestrator 定）。
- 4b 依赖 4a：每个窗口都用 4a 的 tab 栏。

#### 第 4b 阶段：多窗口的模型（kelp-99 起草，kelp-f6 定，2026-10-22；第 1 步在 dev/kelp-4b-vec）

现状【事实，main d256f808】：
- Session 只有一个窗口：`window: Option<WindowState>`。非测试代码里 `self.window` 出现约 110 次，分在约 85 个函数里。
- 前端两边都写死了一个窗口：
  - kelp-ffi `App::attach_window` 遇到第二个窗口返回 NULL（"only one window is supported for now"）；
  - winit 前端的 `App.window` 是 `Option`，WindowId 写死成 1。
- kelp-ffi 的 `App.windows` 已经是列表，Swift 的 `Runtime.windows` 也是数组。
- Session 的入口方法已经带 `WindowId`（§3.1），4b 不改它们的签名。

**1. Session 按 WindowId 拆状态的范围**

`window: Option<WindowState>` 改成 `windows: Vec<WindowState>`，按 id 线性找。【推断】窗口数一般是个位数，不用 HashMap。

搬进 WindowState 的（现在在 Session 上，其实属于一个窗口）：
- tab 列表 `tabs`：每个窗口一条 `TabList`，各自有活动 tab。
- 侧栏：`sidebar`、`sidebar_drag`、`sidebar_collapsing`、`sidebar_anim`、`sidebar_toggled_at`。
- 指针和手势：
  - `pointer`、`pressed_close`、`tab_presses`、`tab_drag`；
  - `grip_cursor`、`split_drag`、`divider_presses`、`focus_click`；
  - `pixel_scroll`、`mouse`、`clicks`、`autoscroll_at`、`scrollbar`、`scroll_seen`。
- 闪烁：`blink`、`blink_wake_at`、`text_blinking`。它们跟着窗口焦点走。
- `view_text`：一个窗口的 view 一份。

留在 Session（全局）的：
- 队列、效果、Host；
- 配置和重载、主题、内核工厂；
- 修饰键、系统外观、`app_active`、Reduce Motion、双击间隔；
- 路径、状态文件路径、IPC、bin_dir、token、prober；
- 粘贴图片、统计；
- Dock（`attention`、`dock_badge`）：计算时改成看所有窗口，而不只是"窗口焦点 + 活动 tab"。
- `panes`：PaneId 已经是全局计数器，树按 TabId 存。

要改的规则：
- **TabId 改成全局唯一**。现在每个 `TabList` 有自己的 `next_id`，第二个窗口会从 0 开始撞号。改成由 Session 分配，`TabList` 只管顺序和活动 tab。这样 `panes` 按 TabId 存的树可以留在全局，以后把 tab 拖到别的窗口也不用换号（不在 4b 里做）。
- 反查：
  - pane → tab 用现有的 `Panes::tab_of`；
  - tab → 窗口扫一遍各窗口的 `TabList`（【推断】个位数窗口、几十个 tab，比一遍很便宜）；
  - 不另存索引，免得两份数据不一致。
- `held_keys` 仍按 PaneId 存在全局。窗口失焦时，只给这个窗口里的 pane 补发松开。
- `context_target` 留在全局（一次只有一个右键菜单），里面记上 WindowId。菜单结果回来时（`MainMsg::ContextCommand` 不带窗口）照它找窗口。
- `inline_edit_id` 留在全局计数，结束时按 id 找窗口；sheet 的 id 本来就是进程级的（dialog.rs 的 `NEXT_ID`）。
- 按窗口算的地方：
  - `apply_pending_grid` 现在用唯一窗口的 grid 去 resize 所有 tab，改成每个窗口只 resize 自己的 tab；
  - 新 tab 的配色（`new_core` 读窗口渲染器的配色）用它所在窗口的。
- 遍历所有窗口的地方：
  - 主题、字体、配置重载（`apply_theme`、`apply_config`、`apply_font_*`、`sync_background_opacity`）；
  - `take_frames_wanted`（已经输出 `Vec<WindowId>`）。
- PTY 的 Wakeup：pane 是它所在窗口的活动 tab 里的才重画那个窗口。现在只看唯一的活动 tab。
- ⌘= 和 ⌘-（`font_size`）照旧改整个 app（kelp-f6 定）。

做法：先做一步行为不变的重构，`Option` → `Vec`，`self.window` 的用处改成按 id 取，入口方法用自己的 `win`；单窗口的测试全部照过。之后再放开第二个窗口。

【已做，第 1 步】分两层：
- `WindowState` 是窗口自己的模型，就是上面列的 tab、侧栏、指针和手势、闪烁、`view_text`；
- 里面的 `view: Option<View>` 是接上的视图，即原来的 `WindowState`：渲染器、布局、sheet、画帧用的缓存。
- 生产代码里 `view` 总是 Some（`attach_window` 建）。没有视图的窗口只能用 cfg(test) 的 `headless_window` 建，不开窗口也能测 tab 和 pane。生产代码取视图只走 `Windows::view`、`view_mut`，None 时按"没有这个窗口"返回，不 unwrap。
- 还不带窗口的入口先落在第一个窗口上：菜单命令、菜单校验、`active_core`、退出确认、提示、`start` 开第一个 tab、帧测量。窗口失焦时 `held_keys` 仍然全部松开。【第 2 步已改】菜单命令和校验带窗口；退出确认挂 key window；提示挂 key window 或第一个不在关的窗口；`held_keys` 按窗口记。仍取第一个窗口的：`start`、winit 的 `active_core`、帧测量；没有 key window 时的退出确认挂在第一个不在关的窗口上。
- `detach_window` 把窗口连同它的 tab 列表一起去掉，pane 留到 `shutdown`（现在接着就是退出）。
- 没有测试（第 1 步的变异核对漏掉，kelp-f6 定第 2 步碰到时再补）。【第 2 步已补】下面四项都有了测试：
  - PTY 的 Wakeup 落在窗口的活动 tab 时重启光标闪烁（`w.blink.activity`），去掉它测试照过；
  - `tick` 里拖选区自动滚动的到点判断（`autoscroll_at` 和 `now` 比），改成反向比较测试照过。
  - 窗口失焦时清掉拖到一半的 tab（`tab_drag`），去掉测试照过（a5b 复查）；
  - `timers()` 算进各窗口的 `blink_wake_at`，漏掉测试照过（a5b 复查）。
- 第 2 步允许单独关一个窗口以后，`busy_tab_count` 要重新看：现在只数还在窗口里的 tab，窗口 detach 以后它的 tab 不算进退出确认（a5b 复查）。现在没有影响：Swift 只在 applicationWillTerminate 里释放窗口。【第 2 步已改】`detach_window` 兜底关掉窗口剩下的 tab 和 pane，脱离窗口的 tab 不会漏数。

**2. 新建窗口：`NEW_WINDOW`**

- 加 `Action::NewWindow`，菜单 File 里的 New Window，⌘N。【事实】现在 ⌘N 没绑定，会交给焦点 pane 编码。
- Rust 执行时发 app 效果 `NEW_WINDOW = 29`，ABI 版本加 1。
  - Swift 收到后建 NSWindow 和 view，调 `kelp_window_new`（chrome 按配置填），显示，`set_titlebar`。
  - Rust 在这个窗口第一次 `set_titlebar`（定下网格时）发现它没有 tab，就开一个 tab。第一个窗口仍由 `kelp_app_start` 开 tab，两条路不重复。
- 新窗口第一个 tab 的工作目录：和 New Tab 用同一套规则，从发出 New Window 的那个窗口的焦点 pane 取；没有窗口时用 home。经 seed 传给新窗口，见第 9 节（原来写的是从 key window 取，第 9 节改了）。
- `kelp_window_new` 不再拒绝第二个窗口。窗口大小沿用 Swift 的默认值；状态文件里没有窗口尺寸，4b 不加。
- `CLOSE_WINDOW = 25` 已经预留，4b 开始用：Rust 判定一个窗口要关时发它。Swift 在效果回调里先调 `kelp_window_free`，再 `close()`（surface 要活到 free 返回；`close()` 不再走 windowShouldClose），然后把 controller 拿掉（kelp-e2 提，kelp-f6 同意）。

**3. 每个窗口的 tab 和焦点**

- 每个窗口有自己的 tab 列表、活动 tab、侧栏状态。4a 的 `TABS_CHANGED`、`TAB_LAYOUT_CHANGED` 本来就是窗口效果，ABI 不变，`sync_native_chrome` 改成对每个窗口各比各的。
- 焦点 pane 按 tab 存（`Panes` 的树），不用改。
- **key window**：Session 记 `key_window: Option<WindowId>`，由现有的 `kelp_window_focus_changed(win, true)` 设；失焦时如果是它就清掉。只用在 Rust 自己要找"当前窗口"的地方（IPC、New Window 的工作目录），菜单和命令不用它（第 4 节）。
- 侧栏的宽度和折叠状态：运行时每个窗口各自独立。状态文件仍是一份，记最后一次改动；新窗口按状态文件里的值开（kelp-f6 同意）。【推断】按窗口分开存要给窗口编号、还要处理窗口关掉以后的残留，4b 不值得。
- 关最后一个 tab：现在发 `Quit`。改成"关这个窗口"（发 `CLOSE_WINDOW`）；如果它是最后一个窗口，见第 5 节。

**4. 菜单命令带上窗口**（kelp-f6 定）

- 【事实】现在的 `kelp_app_command` 和 `kelp_app_validate_command` 只带 app，`MainMsg::Command` 也不带窗口。
- 加两个函数，ABI 版本加 1：

```c
uint8_t kelp_window_command(kelp_window_t win, uint32_t id, bool repeat);
bool kelp_window_validate_command(kelp_window_t win, uint32_t id, kelp_string_s *title);
```

  - 规则和 app 版一样（只发消息、下一次 tick 执行、`*title` 是借用的），只是不带 `key_window_elsewhere`：调用方就是那个窗口。
  - Swift 的终端窗口在 responder chain 上接住菜单命令，调 `kelp_window_*`。
  - responder chain 上没有终端窗口时（Settings 或 About 是 key、没有窗口、Dock 菜单），由 app delegate 调 `kelp_app_*`。
- 命令表给每个命令标上范围：
  - app 的：New Window、Settings…、Reload Configuration、Quit，以及字号的三项（字号整个 app 一个，4b-vec 起）。代码里只有 `commands::is_app` 这一份名单；
  - 其余都是窗口的。
- `kelp_app_*` 遇到窗口的命令照现在 `key_window_elsewhere` 的规则：不执行，校验返回 false，Close 返回 `CLOSE_KEY_WINDOW`。
- `kelp_window_*` 遇到 app 的命令照常执行。这样 Swift 的窗口可以把所有命令都转过来，不用自己分。
- `MainMsg::Command` 带上 `Option<WindowId>`。`CommandState` 改成对一个窗口求值：tab 数、活动 pane 的选区、侧栏、全屏都读那个窗口的。
- 理由（kelp-f6）：
  - responder chain 本来就知道命令是哪个窗口的；
  - 从 Dock 菜单、Window 菜单发来的命令，以及 Settings 或 sheet 是 key 的时候，key window 都可能对不上；
  - 切窗口瞬间 key window 为空是时序问题，测试很难稳定复现。
- 右键菜单的命令不变：`context_target` 里记着窗口。

**5. 退出和关窗口时按窗口确认**

- 关窗口（点红灯，`kelp_window_close_requested`）：`close_requested(win)` 不再走退出。要不要加 Close Window 菜单项（⌘⇧W）由 kelp-e2 和菜单表一起定。
  - 这个窗口里有任务在跑的 tab 时，在这个窗口上挂 sheet，标题 "Close window?"，正文说几个 tab 在跑。新加 `Pending::CloseWindow`，文案照 `closing.rs` 的写法。
  - 没有任务在跑，或者确认了，就关掉这个窗口的所有 tab，发 `CLOSE_WINDOW`。
- ⌘Q 和系统发起的退出：`busy_tab_count` 改成数所有窗口，一个确认挂在 key window 上。没有 key window 时挂在第一个窗口上（系统发起的退出本来就先发 Activate）。`kelp_app_should_terminate` 的规则不变。
- `Pending` 不用加窗口：它存在挂着它的那个窗口的 `Sheets` 里，回报带的 sheet id 是进程级唯一的，按 id 找得到窗口。`CloseTab(TabId)` 在 TabId 全局唯一以后也不会认错。
- 释放：一个窗口 `kelp_window_free`（`detach_window`）时，关掉这个窗口的 tab 和 pane（挂断子进程），挂着的确认按取消回答。现在的注释写的是"tab 和 pane 不动：第 1 阶段只有一个窗口"，要改。
- 关掉最后一个窗口：4b 保持现在的行为，退出（kelp-f6 定）。也就不用处理"没有窗口时的 Dock 点击"（`applicationShouldHandleReopen`）。
  - 【待定，以后】要不要改成关完不退出，或者做成配置项。【推断，没核实】Terminal.app、iTerm2、Ghostty 在 macOS 上默认都是关完不退出。

**6. winit 前端要不要跟着支持多窗口**

- 4b 不做（kelp-f6 同意）。winit 前端仍是一个窗口（WindowId 1），Session 支持多个窗口，它只用一个。
- New Window 在 winit 前端禁用：Session 建的时候前端说明能不能开新窗口，菜单校验时用。效果到了也不处理，记 debug。
- 理由：
  - 第 6 阶段以后 macOS 不再用 winit 前端；
  - 【推断】Win/Linux 的前端用什么还没定；
  - winit 的多窗口要改它自己的事件分发和菜单，约 2–3 天【推断】，等 Win/Linux 前端定了再做。

**7. 其他要跟着改的**

- IPC 的 `session.list`：每个 tab 加上窗口编号；`active` 改成"是它所在窗口的活动 tab，并且那个窗口是 key window"。【推断】agent 的上报按 `KELP_PANE_ID` 找 pane，本身和窗口无关，不用改；已读、重画的判断改成看 pane 所在窗口。
- Dock 角标和跳动：看所有窗口的 tab。
- `kelp_window_new` 的 config 预留了"要恢复的 tab 列表"，4b 不做。

**8. 分步和测试**

1. 重构，行为不变（交审合进 main 以后再做第 2 步；等 4a 的 Swift 侧合进去再动 session.rs，免得冲突，kelp-f6 定）：`Option<WindowState>` → `Vec`；第 1 节的字段搬进 WindowState；TabId 全局分配。全部现有测试照过。【推断】约 3 天，改动大部分是机械的，`self.window` 的约 110 处一处处改。
2. 放开第二个窗口：
   - `kelp_window_new` 不再拒绝；`NEW_WINDOW` 效果和 `Action::NewWindow`；`kelp_window_command`、`kelp_window_validate_command` 和命令的范围；`key_window`；
   - 关窗口和关最后一个 tab 发 `CLOSE_WINDOW`；退出数所有窗口。
   - ABI 版本加 1。【推断】约 2 天。
3. 测试：
   - appcore 开两个离屏窗口：
     - 各自的 tab 和活动 tab 互不影响；TabId 不撞号；
     - 菜单校验和命令跟着调用的窗口走；`kelp_app_*` 不执行窗口的命令；
     - 关有任务的窗口只问这个窗口的 tab，退出时数所有窗口；
     - 一个窗口改侧栏不影响另一个；
     - 配置重载和主题改到两个窗口；
     - Wakeup 只重画 pane 所在的窗口。
   - kelp-ffi：ffi.rs 端到端开两个窗口、关一个。
   - Swift：kelp-e2 写进程内测试。
4. kelp-e2 的 Swift 部分：处理 `NEW_WINDOW` 和 `CLOSE_WINDOW`，管多个 window controller，Window 菜单。ABI 定了就能并行。

**9. 第 2 步的细化**（kelp-d9 起草，kelp-f6 定，2026-10-22；代码等第 1 步合进 main 再动）

- **seed：新窗口一开始放什么**
  - Session 记 `window_seeds: HashMap<u64, (Seed, Instant)>`。`Seed` 有两种：
    - `Cwd(Option<PathBuf>)`：开一个 tab，工作目录是这个，None 时用 home；
    - `Tab(TabId)`：把这个 tab 挪过来，不另开 tab（4a-6 拖出窗口开新窗口时用，见下面"窗口之间移动 tab"）。
  - 发 `NEW_WINDOW` 时分配一个 seed id，从 1 开始递增，0 表示没有。效果数据用 `data.id`。
  - `kelp_window_config_s` 末尾加 `uint64_t seed`：size 56，seed 在 48。Swift 建窗口时把收到的 id 原样传回来；Swift 自己开的窗口传 0，开一个工作目录在 home 的 tab。
  - attach 成功时按 id 取走 seed，id 不在表里时按 0 处理。attach 失败时 Rust 按 id 丢掉那个 seed，Swift 关掉那个 NSWindow。不依赖"收到效果就当场建窗口"这个顺序（kelp-f6 定）。
  - 上限：同时最多 8 个；超过 10 s 没取走的，在下次分配时丢掉，记 warn。建窗口一直失败时，表不会一直涨。
  - `Seed::Tab` 的 tab 在被取走之前一直留在原来的窗口里，不会悬空。
    - seed 过期：tab 不动。
    - 原来的窗口先关了：tab 跟着它一起关。新窗口 attach 时找不到这个 tab，就开一个工作目录在 home 的 tab。
  - seed 在新窗口第一次定下网格时生效（`laid_out` 从 false 变成 true，这时还没有 tab）。第一个窗口仍由 `Session::start` 开 tab，两条路不重复。
- **`Action::NewWindow`**
  - 范围是 app，Shell 菜单里 New Tab 前面的 "New Window"，⌘N（Kelp 没有 File 菜单，Shell 菜单的位置相当于它）。
  - 用 `perform_app` 执行：
    - 从窗口来的命令：`Seed::Cwd(那个窗口焦点 pane 的工作目录)`，取法照 `new_tab_cwd`；
    - 没有窗口时：`Seed::Cwd(None)`。
  - 前端说明能不能开新窗口，菜单校验用：Swift 能，winit 不能，在 winit 下这一项灰掉。
  - 效果号 29（`KELP_EFFECT_NEW_WINDOW`）：4a-6 的 `BEGIN_PANE_DRAG` 当时还没合，29 给了 NEW_WINDOW，`BEGIN_PANE_DRAG` 用下一个空号（kelp-f6 定；后来是 30，ABI 12）。和 `kelp_window_command`、`kelp_window_validate_command`、`kelp_window_config_s.seed` 放在同一个 ABI 版本里。
- **关单个窗口**
  - `close_requested(win)` 只数这个窗口里忙着的 tab（`busy_tab_count_in(win)`）：
    - 是 0 就直接 `close_window(win)`；
    - 不是 0 就在这个窗口上挂 `Pending::CloseWindow(win)`：标题 "Close window?"，正文 `running_tabs(这个窗口里在跑的 tab 数)`，按钮 "Close"，和 `closing.rs` 的 "Close tab?"、"Quit Kelp?" 一致（kelp-e2 提，kelp-f6 定）。
  - `close_window(win)`：
    - 关掉这个窗口的所有 tab 和 pane（drop 时 PTY 线程挂断子进程，主线程不等）；
    - 撤掉这个窗口上挂着的其他确认，按取消回答。例外是退出确认（`Pending::Quit`）：它是整个 app 的，按取消回答会让系统发起的退出被答复不退（Kelp 拦下注销、关机）。还有别的窗口时在那里重新问（这个窗口的 tab 已经关了，不算进去）；没有别的窗口时按确认回答（afb 复查提出）；
    - 不是最后一个窗口：发 `CLOSE_WINDOW`；
    - 是最后一个窗口：直接按"已确认退出"处理，不再问一次。
  - 关掉一个窗口的最后一个 tab：还有别的窗口时 `close_window(win)`，不用确认；只剩它时照旧退出。【事实】现在发 Quit 的有两处：开 tab 失败、关 tab。
  - ⌘Q 和系统发起的退出：数所有窗口（`busy_tab_count` 已经是这样）。确认挂在 key window 上，没有 key window 时挂在第一个窗口上（`quit_asking` 现在用的是 `first_id()`）。
  - `detach_window` 兜底：关掉这个窗口还剩的 tab 和 pane。这样已经脱离窗口的 tab 就不会被 `busy_tab_count` 漏掉。
  - `held_keys` 按窗口记，失焦时只松开那个窗口的键。
- **窗口之间移动 tab**（为 4a-6 跨窗口拖放做准备，第 2 步只做 Session 这一层）
  - `Session::move_tab(tab, dst, index)`：
    - index 是插在哪一格（0..=n），和 `kelp_pane_move_to_tab` 的含义一样；
    - pane 和树按全局的 TabId、PaneId 存，只是换一个 TabList，PTY 不重启。
  - 源窗口里跟这个 tab 有关的状态要清掉：
    - `pressed_close`、`tab_presses`、`tab_drag`；
    - 这个 tab 的就地改名：结束编辑；
    - 属于它的 `Pending::CloseTab`、`ClosePane`：撤掉，按取消回答；
    - `split_drag`、选区拖动、`autoscroll_at`、`scroll_seen`；
    - 被移走的是活动 tab、而且有预编辑时，取消预编辑；
    - 指着它的 `context_target` 清掉。
  - 源窗口空了：`close_window(src)`。这时什么都没关，不用确认。
  - 目标窗口：relayout，pane 按目标窗口的网格 resize；新来的 tab 成为活动 tab；两个窗口各自发 `TABS_CHANGED`。
  - 内嵌图片：【读源码】每帧的 `ImagePlacement` 都带着 `Arc<ImageData>`，目标窗口的 renderer 第一次画时自己解码，不用迁移纹理。【推断】移过去的第一帧图片可能空一下。
  - ABI：`kelp_pane_move_to_tab` 在 ABI 12 里就支持 pane 在别的窗口里（按全局的 PaneId 找）。`kelp_tab_move_to_window`、拖出窗口开新窗口以后再做（kelp-f6 定，2026-10-23）。
- **第 2 步新增的测试**（第 8 节的照做）：
  - seed：
    - 取到对的工作目录；
    - id 为 0 和未知 id 都开 home；
    - attach 失败时丢掉 seed；
    - 上限和过期；
    - `Seed::Tab` 把 tab 挪过来；tab 已经关了时开 home。
  - 关窗口：
    - 只数这个窗口的 tab；
    - 取消以后什么都不关；
    - 关最后一个 tab 时只关这个窗口，或者退出；
    - detach 兜底。
  - 退出：确认挂在 key window 上。
  - `move_tab`：
    - PaneId 和进程不变；
    - 源窗口的状态被清掉，空了就关掉；
    - index 的换算；
    - 两个窗口都发 `TABS_CHANGED`。
  - kelp-ffi 的 ffi.rs 端到端开两个窗口、关一个，跑完用 ps 对比 login 的数量。
  - 每一项都做变异核对。【推断】Rust 部分 2.5–3 天。

**第 0 阶段的 7 步**（kelp-99 定，每步单独合进 main）：

1. 建空的 `kelp-appcore` crate，同时加上依赖检查（不含 winit、objc2-app-kit）。
2. 分批搬纯模块（§2.3 第一行那些），kelp-app 改成 `use kelp_appcore::...`。
3. spec 类型（从 kelp-platform 挪过来）和 `commands`，`Chord` 换成中立类型。
4. `mouse`：`ScrollInput`、`click_count`。
5. `MainQueue` 加 `Waker`，代替 `EventLoopProxy`。
6. `confirm` 全部改成异步（§3.3），winit 前端随之从 runModal 改成 sheet。
7. 拆出 `Session` 和 `Host`。winit 前端也走同一套效果队列，这样 Swift 外壳接上时行为一致。

**第 0 阶段的过渡安排**（第 0 阶段结束前都要收掉）：

- kelp-app 的 `main.rs` 用 `use kelp_appcore::{…}` 把搬走的模块引回来，其余文件里的 `crate::closing` 这类路径照用。第 7.4 步已经收掉：kelp-app 里直接写 `kelp_appcore::`。
- 搬模块的顺序：pane 用到 `mouse`，所以 pane 和 view_text 等第 4 步（mouse 换成中立类型）之后再搬；shell_integration 等资源路径和打包脚本对好后单独搬。都已搬完：shell_integration 的脚本目录是 `crates/kelp-appcore/shell-integration`；pane 和 view_text 在第 4 步之后搬，`impl kelp_platform::ViewContent` 留在 kelp-app（`view_content::Content` 套一层，孤儿规则不允许直接给 appcore 的类型实现 kelp-platform 的 trait）。
- 要用户手动验证的（开窗口，自动测试不做）：
  - **每次合进 main 之后**：真实启动一次 `cargo run -p kelp-app --release`，窗口出来、能打字。自动测试不建真实窗口，建 surface、显示窗口这一段只有这样才走得到（d2127225 一启动就退出，测试全过）。
  - shell_integration 搬家：登录 shell 是 zsh，`cargo run -p kelp-app` 开一个 tab，跑 `print -r -- ${KELP_SHELL_INTEGRATION-unset} ${ZDOTDIR-unset}`：前一个不是 `unset`，后一个和 Terminal.app 里一样；`cd /tmp` 后按 ⌘T，新 tab 的 `pwd` 是 `/tmp`。
  - 再用 `scripts/package-macos.sh` 打的包重复上一步（要验的是去掉符号表之后的包，脚本现在就会 strip），然后走一遍 `docs/design/kelp-shell.md` §7 第 20 条。
  - 第 5 步（回主线程改走 `MainQueue`）：`cargo run -p kelp-app`，依次走一遍下面各项，每项对应一类改走队列的消息：
    - 打字、看输出（PTY 唤醒、内核事件），`exit` 后按一个键关掉 tab（子进程退出）；
    - ⌘T、⌘W 和菜单里的命令（菜单命令），tab 上的右键菜单（右键菜单命令）；
    - Rename Tab 的 sheet（改名结果），粘贴多行文字时的确认 sheet（粘贴确认）；
    - 改配置文件（比如字号）后自动生效（配置监视、字体提示）；
    - Settings 里点 Open settings file（Settings 事件）；
    - 跑 `claude` 之类的 agent，tab 上的状态图标会变（IPC、进程探测）；
    - 有任务在跑时从 Dock 退出，先弹确认（terminate 请求）。
  - 第 6 步（确认全部改成 sheet）：`cargo run -p kelp-app`，开两个 tab，第 1 个跑 `sleep 600`：
    - ⌘W、点 tab 上的 ×、tab 右键 Close、Close Other Tabs、⌘Q、点窗口的红色关闭按钮：确认都挂在窗口上（sheet），不再是屏幕中间的独立对话框。Esc 取消，回车不确认，点 Close/Quit 才执行；
    - 第 1 个 tab 的 ⌘W sheet 开着时按 ⌘Q：关 tab 的 sheet 收起，换成 "Quit Kelp?"；点 Cancel 后两个 tab 都在；
    - ⌘W sheet 开着时，在第 1 个 tab 里让 `sleep` 自己结束（另开终端 `pkill -f "sleep 600"`）：tab 关掉时 sheet 跟着收起；
    - 有任务在跑时切到别的 app，从 Dock 退出：Kelp 先来到前台，再弹 "Quit Kelp?"。【未验证】切回去之前先按过 ⌘Q、sheet 已经开着的情况：Dock 退出不再弹第二个，Kelp 来到前台，点 Quit 退出、点 Cancel 照常运行（系统的退出也被拒）；
    - 网格里 ⌘点击一个 `ssh://` 之类要先问的链接：弹 "Open this link?" sheet，Cancel 不打开；
    - 粘贴多行文字的 sheet 开着时，用菜单 Window 切到第 2 个 tab（或 ⌘2）：sheet 收起，没粘到任何 tab 里；
    - 任何确认 sheet 开着时（比如 ⌘W 的），按 ⌘V、点菜单 Edit → Paste：都不起作用，sheet 不变，终端里没有粘进东西；改名 sheet 的输入框里按 ⌘V 照样粘进输入框；
    - 窗口最小化到 Dock 时触发确认替换（比如 `sleep` 在跑时按 ⌘W，sheet 出来前马上 ⌘M 最小化，再在 Dock 上右键 Quit；或者最小化后经 Window 菜单发 ⌘W 再 ⌘Q），然后还原窗口：只应该看到新的确认。【推断】（afb）旧 alert 还没挂上时，Rust 自己投的取消会让新确认先挂上，旧的随后才出现；点旧的不会执行，只是看着奇怪。实机真这样再改；
    - 配置文件里写一个不认识的键，保存三次（每次换个不同的错误）：最多先显示一个提示，收起后只再显示一个最新的，不会排出一串。【未验证】`Sheet::dismiss` 用 `endSheet:returnCode:` 收起 NSAlert 的 sheet 时完成回调照常调用（上面几条会看出来：收起后下一个 sheet 能出来）。
- 一并处理：取工作目录（`working_dir_of` 里的 `is_dir`）不在主线程碰文件系统，挪到后台线程或者只用缓存、后台刷新；Session 层的测试"有输出 → 后备标题 → 窗口标题"（`title_activity`）第 7.6 步已补，同时补了 ⌘C→⌘V、Copy Link→⌘V 和帧请求按窗口分。要窗口的 Session 测试把一个不挂在窗口上的 CAMetalLayer 交给 `attach_window`，不开窗口、不抢焦点，但要有 Metal 设备（和 kelp-render 的 GPU 测试一样）。
- kelp-platform 依赖 kelp-appcore（第 3 步）：菜单 spec 类型（`kelp_appcore::spec`）挪进 appcore 以后，kelp-platform 经这条依赖拿到，并照旧从自己的根导出。代价是单独编 kelp-platform 时要带上 appcore 的整棵依赖树（wgpu 等）。第 6 阶段 kelp-platform 的 AppKit 部分删掉时，这条依赖一起去掉。`tests/deps.rs` 把 kelp-platform 列为禁用包，appcore 不能反过来依赖它。
- 日志 target：搬走的模块打日志时 target 从 `kelp_app::…` 变成 `kelp_appcore::…`（例如 `kelp_app::reload` 变成 `kelp_appcore::reload`）。`RUST_LOG=kelp_app::reload=debug` 这种指名到模块的写法要跟着改。`RUST_LOG=kelp_app=debug` 不受影响：env_filter 按字符串前缀匹配 target（env_filter 2.0.0 的 `directive.rs:17`），`kelp_appcore::…` 也以 `kelp_app` 开头。
- alacritty 对照：pane 的端到端测试搬进了 kelp-appcore，在 alacritty 内核上跑对照要用 `cargo test -p kelp-appcore --features kelp-appcore/alacritty`（clippy 同样加一遍）。kelp-app 原来的 `alacritty` feature（换 winit 前端的内核）已删掉：`--all-features` 会让检查编 alacritty 那条分支，产品实际用的 kelp-vt 分支反而没人编。
- 行为变化（第 4 步，orchestrator 已接受）：winit 前端自己数连击（第 7.4 步起是 Session 里的 `mouse::Clicks`，winit 不给 `click_count` 时用），网格上每一下左键都计数，和 `NSEvent.clickCount` 一样；以前只数走到选区的那些，发给程序（开着鼠标上报）的点击不计。看得出差别的情况：(1) 同一格上一次发给程序的点击之后，在双击间隔内紧跟一次 Shift+点击（或程序在中间关掉了上报），后一下现在算双击、选中一个词；(2) 两次同格的点击之间夹着一次落在别的格子、发给程序的点击，以前跳过它、仍可能算连击，现在它打断连击。
- 回主线程的队列（第 5 步）：winit 前端也走 appcore 的 `MainQueue`，事件循环的用户事件只是一个叫醒信号（`EventLoop<()>`），`user_event` 里一次取走一批。行为变化（orchestrator 已接受）：以前每条消息各是一个 winit 事件，中间可能夹着窗口事件；现在同一批消息连着处理，处理时新发来的消息留到下一批。`UserEvent` 第 7.4 步随 Session 换成了 appcore 的 `session::MainMsg`。
- 确认和提示（第 6 步）：winit 前端的确认和提示都走 appcore 的 `dialog::Sheets`，kelp-platform 的 runModal 版 `confirm` 已删。`UserEvent::DialogResult`、`SheetEnded` 第 7 步换成 `Session::dialog_result`、`sheet_ended`，Swift 外壳经 `kelp_dialog_result`、`kelp_sheet_ended` 调进来。别的平台没有原生 sheet：关 tab、退出直接放行，打开链接、粘贴、改名当取消（和以前一样），提示只写日志。
- Session 和 winit 前端（第 7.3、7.4 步）：逻辑在 appcore 的 `session`（`Session`），kelp-app 的 `app.rs` 只剩 winit 前端：建窗口、把事件翻译成 `Session` 的调用、派发效果、菜单栏、sheet 的句柄。窗口的情况（标题栏几何、系统明暗、app 是否在前台、修饰键）由前端推送，Session 不再读 winit。7.3 先在 kelp-app 里拆开，7.4 整个搬进 appcore：渲染器由 `Session::attach_window(SurfaceTargetUnsafe…)` 建（appcore 的 `window` 模块重新导出 wgpu 的这个类型，前端不用直接依赖 wgpu）；双击间隔由前端推送；keylat 的计时点挪到前端，量到 `Session::key` 返回（以前量到 `Pane::key` 返回，多了写 PTY 之后的滚回底部、闪烁复位和请求重画，没进 pane 的键也记）。输出的标签从 "keyDown → PTY send" 改成 "keyDown → Session::key return"，和这之前的数字不能直接比。行为变化：菜单命令在"另一个窗口在前面"时怎么处理，改在菜单回调里当场判断（以前是消息处理时判断）；系统明暗每轮推一次（以前只在 ThemeChanged 时读），配置从固定主题改回跟随系统时用的是最新的明暗；菜单状态的快照（`sync_menu_state`）改在 `Session::tick` 之后抄（以前在 tick 中间、应用待处理网格之前），tick 后半段不改 tab 数和活动 tab，【推断】看不出差别。第 7.5 步把效果分成 app 的和窗口的（§3.6），窗口的带 `WindowId`；要画帧的标志挪到窗口上。
- 版本号：`setup::term_config` 里的 `env!("CARGO_PKG_VERSION")` 搬进 appcore 以后读的是 kelp-appcore 的版本，所以 kelp-app 和 kelp-appcore 都用 `version.workspace = true`，保证一致。第 7.4 步起由调用方（前端）传入：`Session::new` 的 `version`，kelp-app 给自己的 `CARGO_PKG_VERSION`。

**第 2 阶段要带上的 ime-fix 经验**（kelp-e2 在 winit 上修输入法时得到的）：

- 不经组字的 `insertText` 也要当作提交（字符检视器、听写、中文标点）。
- 在 keyDown 之外提交以后要复位组字状态；不能用 `unmarkText` 或 `discardMarkedText`，它们会让输入法丢弃组字。
- 左 Option 当 Alt 时，交给 `interpretKeyEvents` 的事件先去掉 Option；判断"插入的文字是不是按键本身的字符"时，去掉前和去掉后的两种字符都要比较。

**第 2 阶段：预编辑的宽度改由内核给出**（评估全文见 `docs/research/preedit-width.md`；签名 2026-10-22 定下，见 §7 第 13 项）

- 现状【事实】，预编辑和网格的宽度规则有三处不同：
  - 切簇：kelp-render 的 `clusters()` 自己切，不是 UAX #29，也不看 Emoji_Modifier；
  - 宽度表：预编辑用 unicode-width 0.2.2（Unicode 17），网格用 kelp-vt 自己的表（Unicode 18，跟 libghostty）；
  - 模式：预编辑不知道 2027 的状态。
- 实测的不一致（网格的真值是喂进 kelp-vt Terminal 后读光标列）：
  - 肤色：👍🏽 预编辑 4 格，网格 2 格；
  - 单个 RI：预编辑 1，网格 2；
  - 汉字之间的 ZWJ：中‍文 预编辑 2，网格 4；
  - 单码点：1018 个预编辑 1、网格 2，主要是 U+18CD6–U+191D2 一带 972 个（【推断】Unicode 18 新增）、RI 26 个、U+2E3A/2E3B、十几个 emoji 区码点；另有 3 个反过来；
  - 2027 关时：所有 emoji 簇都对不上（VS16、VS15、ZWJ、国旗、keycap）。
  - 常见的输入法文字（拼音、汉字、假名、谚文、组合附加符、VS16 emoji、ZWJ 家庭、国旗、keycap）在 2027 开时已经一致。
- 改法（评估里的方案 A）：
  - kelp-core 的 `TerminalCore` 加 `measure_text`，按当前 2027 状态返回每簇的结束字节和宽度；
  - kelp-vt 把 `extend_cluster` 里算宽度的部分抽成纯函数，`print` 和 `measure_text` 共用；alacritty 后端按它自己的逐字符宽度实现；
  - appcore 收到预编辑时调一次，结果随预编辑交给 kelp-render；kelp-render 的 `compose()` 用给定的簇，去掉 unicode-width 依赖。
  - 【已做】2026-10-22，dev/kelp-preedit-clusters：kelp-render 那段 kelp-b1 做（`Preedit::clusters`，没量过时 debug 下断言）；appcore 在 `Session::ime_preedit` 里持内核锁量一次，组字途中 2027 变了不重算。测试 `preedit_clusters_come_from_the_core` 用真的 kelp-vt，量出的簇进了 view，画一帧走到 compose。
- 【推断】约 2.5 人天：kelp-vt 1 天（kelp-7e），kelp-core 0.5 小时，appcore 0.5 天（kelp-99），kelp-render 0.5 天（kelp-b1）。

【推断】合计约 12–16 人周，其中第 4 阶段（4a 加 4b）占的比例最大；4a 是原生 tab 栏和侧栏，约 2–2.5 周，4b 多窗口约 1–1.5 周。kelp-7e（vt）基本不受影响，只有第 2 阶段要配合：预编辑的宽度改由内核给出（`measure_text`，见上），约 1 天。

**10. 第 2 步的 Swift 侧，最小的一批**（kelp-e2，dev/kelp-4b-swift，和 dev/kelp-4b-windows 一起合；kelp-f6 定）

- `kelp_window_config_s.seed` 先一律传 0：`NEW_WINDOW` 还没接。
- 菜单命令分流：key window（终端窗口上挂的 sheet 算它的，看 `sheetParent`）是终端窗口时调 `kelp_window_command`、`kelp_window_validate_command`；别的窗口是 key（Settings、About），或者没有 key window 时调 `kelp_app_*`。没有 key window 时不退回第一个窗口，照第 4 节走 app：【推断】app 不在前台时点菜单栏会先激活，key window 跟着回来，实际碰不到。窗口已经 detach（关窗途中）时不发命令。
- `NEW_WINDOW`、`CLOSE_WINDOW` 先不处理：回调返回 false，Rust 记 debug（"the host did not handle"）。所以 New Window（⌘N）现在选了没反应。
- 测试：`RuntimeTests` 两条路各覆盖一次（没有 key window 时 New Tab 灰掉、Quit 能用；终端窗口是 key 时 New Tab 能用、标题随状态变，New Tab 开出第二个 tab 以后 Show Previous Tab 才能用）；`SettingsTests` 改成 ABI 11 的规则（设置窗口在前面时字号是 app 的命令，没有终端窗口时 New Tab 开新窗口）。
- 【实测】变异 bar69 共 5 处，各自都有测试失败：选中的命令总走 app、校验总走 app、没有 key window 时退回第一个窗口、别的窗口当成终端窗口、不看 `sheetParent`。最后这一处是复查（ac9）指出的：sheet 不真的挂上，用改了 `sheetParent` 的 NSWindow 子类当 key window。
- New Window（⌘N）在 `NEW_WINDOW` 接上之前能点、点了没反应。没灰掉：Swift 只拿得到命令的 id 和标题，要灰掉得按标题认，或者改 Rust（kelp-ffi 建 app 时 `set_can_open_windows(true)`，改成 false 还会让"没有窗口时 New Tab 开新窗口"一起灰掉）。等接上 `NEW_WINDOW` 那一步一起解决。
- 留到接 `NEW_WINDOW`、`CLOSE_WINDOW` 那一步（复查 ac9，【推断】）：窗口 detach 以后如果还是 key window，校验在 `handle` 为 nil 时返回 false，Quit、Settings… 也跟着灰掉，多窗口关窗途中会碰到。改法是 `handle` 为 nil 时退回 app 那条路，关窗以后把控制器从 `windows` 里拿掉。

**11. 第 3 步的 Swift 侧：`NEW_WINDOW` 和 `CLOSE_WINDOW`**（kelp-e2，dev/kelp-4b-window-effects；调用顺序照 kelp-d9 按 main f529f30d 的 kelp.h、kelp-ffi 的 `app.rs` 和 ffi 测试 `a_second_window_through_the_c_abi` 写的）

- `NEW_WINDOW`（app 效果，`data.id` 是 seed）：回调里只拷下 seed，`Runtime.nextTurn` 推到下一轮 run loop 再建，回调返回 true。不在回调里调 `kelp_window_new`：派发中被调回时外观效果要等它返回以后才发。
- 下一轮 `Runtime.openNewWindow(seed:)`：照第一个窗口的顺序（AppDelegate）建，先不显示，`kelp_window_config_s.seed` 填这个 seed，内容区尺寸和第一个窗口一样（`Runtime.defaultContentSize`）；错开摆在 key 终端窗口（没有时是最后一个窗口）的右下方：`cascadeTopLeft(from:)` 先放到它的左上角，再错开一格，第二次也把窗口挪回可见的屏幕里；没有别的窗口时居中。然后显示（`makeKeyAndOrderFront`），推标题栏几何和尺寸，Rust 在第一次 `set_titlebar` 时按 seed 开 tab。不再调 `kelp_app_start`。
- `kelp_window_new` 返回 NULL：从 `windows` 里拿掉，`detach()` 关掉那个还没显示的 NSWindow，记一行日志，不重试。Rust 已经丢掉了 seed，也不会再有带这个 win_ud 的回调。以后 Swift 侧要是在调 `kelp_window_new` 之前就失败（建 NSWindow 失败、app 已经 shutdown），seed 要等 10 秒才在 Rust 里过期（复查 ac9）。
- `CLOSE_WINDOW`（已经问过了）：`Runtime.closeWindow` 先 `detach()`（`kelp_window_free`，再 `close()`；`detach` 先把 delegate 清掉，`windowWillClose` 不会再来，不会 free 两次），再从 `windows` 里拿掉。可能在别的窗口的调用里派发（4a-6 以后 pane 被挪走、窗口拆空了），照样当场关。
- 红灯走 `windowShouldClose`：调 `kelp_window_close_requested`，返回 NO。Rust 有任务在跑时先在这个窗口上问（"Close window?"），确认后发 `CLOSE_WINDOW`；没有任务时在这次派发里直接发；最后一个窗口发 `QUIT`。
- 第 10 节留下的两件一起解决：New Window（⌘N）现在开新窗口；菜单命令分流时，key window 是已经 detach 的终端窗口（关窗途中），或者关掉以后已经不在 `windows` 里，命令和校验都走 app，Quit、Settings… 不会灰掉。
- 测试（`RuntimeTests`，接真的 Rust）：
  - New Window：tick 里收到 `NEW_WINDOW` 时窗口数还是 1，下一轮才变成 2；新窗口带着句柄，经 `present` 显示（测试换成记录调用，不真的显示），尺寸是默认的，在第一个窗口的右下方；新窗口是 key 时 Split Right 能用，也就是 seed 开出了 tab。
  - `kelp_window_new` 返回 NULL（换掉 `Runtime.windowNew`）：seed 原样传进去，那个窗口 detach 了，不在列表里，没有显示。
  - 两个窗口关一个：只关它，句柄清掉，从列表里拿掉；它还是 key window 时 Quit 能用；再关最后一个窗口发 `QUIT`。
  - 复查 ac9 的三个探针改成的正式测试：关掉的窗口连同 NSWindow 都放掉了（weak 引用变 nil）；`NEW_WINDOW` 排到下一轮以后 app 先 shutdown，下一轮不建窗口；发出 New Window 的窗口在下一轮之前关了，照样建出新窗口，从剩下的那个窗口错开（从哪个窗口错开在下一轮才定）。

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
| 右键菜单：tab 上的 New、Duplicate、Rename、Close、Close others、Close to the right；网格上的 Open Link、Copy Link、Copy、Paste、Select All；Ctrl+点击 | `context_menu.rs:91-121`，`mouse.rs:138` | Rust 给内容，Swift 弹出 | 3 |
| tab 栏：位置 top/left/right、`sidebar_width`、状态图标加 tooltip（含 bypass）、× 在松开时才关、+、双击改名、溢出平移、失焦变色 | `tabbar.rs`、`chrome.rs`，`app.rs:1946`、`:2195`、`:2500` | 第 1–3 阶段 Rust 自绘；第 4a 阶段改原生 | 1/4 |
| 拖动 tab 排序 | `tabdrag.rs` | 同上 | 1/4 |
| 透明标题栏、内容铺满、红绿灯让位、拖动区单击拖窗口、双击按系统设置缩放或最小化、拖 tab 时窗口不动 | `app.rs:441-460`、`:2047`，`macos/window.rs` | Swift（窗口样式在第 1 阶段；拖动和双击在第 4a 阶段改原生之前由 Swift 照现在的逻辑实现） | 1/4 |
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
| 菜单栏：Kelp、Shell、Edit、View、Window 各项及快捷键（`commands.rs:188-480`），系统项（About、Services、Hide、Hide Others、Show All、Minimize、Zoom、Bring All to Front、窗口列表） | `commands.rs`，`macos/menu.rs` | Rust spec + Swift NSMenu | 3（第 1 阶段先建一个只有 Quit 和 Edit 的最小菜单） |
| ⌘,：写模板后用文本编辑器打开 | `app.rs:1070-1095` | 第 1–4 阶段照旧；第 5 阶段换成 Settings 窗口 | 3/5 |
| Services 和无障碍 | 【事实】现在没有接上（`extend_view` 没有调用点） | Swift view | 3（新增） |
| 非 macOS 平台降级（confirm 直接放行、没有右键菜单等） | `app.rs:3529`、`:1487` | winit 前端保持不变 | — |

### 5.2 第 1 阶段的手动验收（Swift 外壳，交给用户）

自动测试不开窗口，下面这些只能手动看。用 `scripts/macos-dev.sh release --run` 启动（debug 也行，慢一些）；登录 shell 是 zsh。

- 启动：窗口在屏幕中间，tab 栏在透明标题栏这一条里，红绿灯不压住 tab。
- 打字和输出：`ls`、`seq 1000`；`sleep 10` 时 ⌃C 能中断；方向键翻历史。（输入法见下面"输入法（第三组）"。）
- 滚动：触控板滚动和惯性；`seq 1000` 之后往回翻。
- 选区复制：拖选一段，⌘C，在别的 app 里粘贴，内容一致。
- 拖放（第 3 阶段）：从 Finder 拖一个名字带空格的文件到分屏的另一个 pane 上，路径转义后粘进那个 pane，焦点不变；拖到别的 tab 的标签上，粘进的还是当前 tab 的焦点 pane（不切 tab）；从别的 app 拖一段多行文字进来：在 zsh 提示符下（开着 bracketed paste）贴进命令行、不执行；先跑 `cat`（没开 bracketed paste）再拖，先问再粘。
- 改尺寸：拖窗口边缘和角，内容不拉伸、不抖、不落后；绿灯进出全屏后 tab 栏位置对。有外接屏时在 Retina 和外接屏之间拖动，字不糊。
- 标题栏：拖 tab 栏空白处能移动窗口；双击空白处按系统设置缩放（或最小化）。
- shell integration：`print -r -- $KELP_SHELL_INTEGRATION $KELP_BIN_DIR` 两个都有值；`kelp --help` 能跑。
- 外观：主题跟随系统时，切换系统的浅色和深色，Kelp 跟着变。
- 减少透明度（ABI 8）：配置里写 `[window]` `background_opacity = 0.8`。系统设置 → 辅助功能 → 显示 → 打开"减少透明度"：背景马上变成不透明，关掉后恢复半透明。绿灯进全屏：全屏里不透明，退出后恢复。全屏动画期间看背景是透明还是不透明，记下看不看得出差别（【推断】进全屏动画一开始就切成不透明）。
- 拖放（ABI 6）：
  - 从 Finder 拖一个文件到提示符上松开：粘进完整路径，不自动回车。再拖几个文件，其中一个文件名带空格：路径之间用空格分开，文件名里的空格前有反斜杠。
  - 分屏以后拖到不是焦点的那个 pane 上：粘进松手处的 pane，焦点留在原来的 pane。
  - 从浏览器的地址栏或页面上拖一个链接进来：指针带 + 号，粘进去的是文字。记下各个浏览器粘进来的是地址还是链接的标题：带文字时交的是文字，只带 URL 时交 URL 的 `absoluteString`（ac9 复查）。
  - 拖一个中文路径或中文域名的链接（只带 URL 的那种）：`absoluteString` 是编码过的，粘进来的是 `%E4…` 或 punycode（`xn--…`）的形式，不是原来的中文。【限制】第一版不解码。
  - 从别的 app（备忘录、浏览器）拖一段文字进来：文字粘进去。拖多行文字、并且没开 bracketed paste 时（比如在 `cat` 里），先挂确认 sheet。
  - 拖到 Kelp 上方时指针带 + 号；从 Mail 拖附件、从照片拖照片时不带，松开后什么也不粘。从浏览器拖一张图片：记下粘进了什么（【推断】浏览器通常同时带图片地址的文字，会粘进地址）。
  - 落在 tab 栏上，或者另一个 tab 的标签上：粘进当前 tab 的焦点 pane，不切 tab。
  - 文件名带换行的文件（在终端里用 `touch $'/tmp/a\nb'` 建）：粘进来的是 `$'…'` 形式，前面加 `ls ` 回车能找到这个文件。
  - 有确认 sheet 开着时（比如先拖一段多行文字进 `cat`，不回答）再拖文件进来：指针不带 + 号，松开后弹回，什么都不粘。
  - Kelp 在后台时从 Finder 拖文件进去：照样粘进去。记下 Kelp 有没有跳到前台（【推断】不会：Swift 和 Rust 都不激活 app）。
  - 就地改 tab 名字时拖一段文字到输入框上：文字进输入框，不进终端。
- 退出和关窗（第二组）：
  - 空闲时 ⌘Q：直接退出，不问。
  - 跑 `while :; do date; sleep 1; done`，按 ⌘Q：窗口上挂出确认 sheet（不是屏幕中间的对话框）；sheet 开着时 `date` 的输出照常刷新（modalPanel mode 下 tick 在跑）；Esc 取消、回车不确认；点 Cancel 后照常运行，再 ⌘Q 点 Quit 后退出。
  - 同样有任务在跑时点红色关闭按钮：先问；Cancel 后窗口还在。
  - 有任务在跑时切到别的 app，从 Dock 右键 Quit：Kelp 来到前台再问；Quit 退出，Cancel 照常运行。
  - 最后一个 tab 里 `exit`：app 退出。
  - 一边跑 `while :; do date; sleep 0.2; done`，一边做下面的事，输出都照常刷新：拖 tab 栏空白处移动窗口；打开菜单停在那里；拖窗口边缘改大小。
  - 快速单击 tab 条的格子和空白处几次：窗口不会粘在鼠标上跟着走。
  - 挂着粘贴确认（粘贴多行文字）时按 ⌘Q：粘贴确认收起，换成退出确认，不会被直接答成不退。
  - 挂着关 tab 的确认时，让这个 tab 自己结束（另开终端 `pkill -f "sleep 600"`）：sheet 跟着收起，app 照常可用。
  - 挂着确认时点红色关闭按钮：不会再叠一个确认，也不会卡住。
  - 窗口最小化到 Dock 时来一个提示（比如在配置文件里写一个不认识的键并保存），还原窗口后能看到提示，点 OK 收起。
- 提示：配置文件里写一个不认识的键并保存，窗口上挂出提示 sheet，只有 OK。
- 输入法（第三组）。没装的输入法跳过，并注明跳过了哪些：
  - 候选窗位置：启动后第一次切到拼音，打 `ni`，候选窗贴在光标格子下面，不在屏幕左下角或者窗口外。`seq 30` 让光标移到别处后再打一次，候选窗跟着光标走。
  - 拼音：打 `nihao`，按空格选第一个候选，提示符后出现"你好"，空格本身没有多打进去。打 `n` 再按退格：预编辑消失，提示符前面的字没有被删。
  - 拼音标点：拼音状态下按 `,` 和 `.`，打出来的是"，"和"。"。
  - 鼠标点候选词：打 `zhong`，用鼠标点第三个候选，打出来的是那个词；接着按 `a`，`a` 正常出现，没有被吞掉。
  - 日文（罗马字输入）：打 `nihon`，空格变换，回车确定：出现"日本"，命令没有被执行（回车只用来确定）；再按一次回车才执行。
  - 韩文（2-Set）：打 `gks`（한），按一次 ←：한 被提交，光标只左移一格。再打 `gks`，按 ↑：한 被提交，历史只往上翻一条。
  - 韩文连打：打 `gksrmf`（한글），每到音节交界（按 `r` 时 한 被提交、开始组 ㄱ）新字母马上显示在预编辑里，不用等下一个键。再打 `gksr`，在 ㄱ 还在组的时候切 tab：ㄱ 没有带进新 tab，原来的 tab 里只有 한。
  - 字符检视器：⌃⌘空格，双击一个 emoji，插入到提示符后。
  - 听写（系统设置里打开了的话）：说一句话，文字出现在提示符后。
  - dead key：用 U.S. International – PC 键盘，按 `'` 再按 `e`，出现 é。只装了 U.S. 的话改用右 Option：右⌥E 再按 E。配置把右 Option 也当 Alt 时跳过这一步。
  - 组字时切 tab（IME_CANCEL）：开两个 tab，在一个里用拼音打 `nihao`，不选候选，按切 tab 的快捷键。候选窗消失，两个 tab 里都没有出现"你好"或 `nihao`；回到原来的 tab 打字一切正常。粘贴也做一次：组字中按 ⌘V，组字被取消，只粘贴剪贴板的内容。这一步用来确认真实输入法在 `discardMarkedText` 期间有没有回调：有回调但被忽略时，结果和上面一样；如果某个 tab 里出现了被取消的文字，记下是哪个输入法。
  - 第三方输入法（搜狗、微信输入法，装了哪个用哪个）组字到一半时按 ⌘} 切 tab：被取消的文字不会落进新 tab，也不会留在原来的 tab。第三方输入法可能在 `discardMarkedText` 之后异步提交，这一步看的就是这种情况。
  - 组字时切 tab 以后先不打字，直接用字符检视器插入一个 emoji：记下 emoji 有没有出现。【推断】Rust 要等到下一次按键（`kelp_window_key_began`）、窗口重新拿到焦点或者鼠标按下，才停止丢弃输入法的提交，所以这一次插入可能被丢掉。这是已知的代价，比被取消的字落进别的 tab 轻。
  - 听写（系统设置里打开了的话）：组字时切 tab 以后先不打字，直接按 fn 听写，说的话出现在新 tab 里。再把听写快捷键改成"按两下 Control"做一次：【推断】第一次听写的文字会被丢，记下实际结果。
  - 长按字母：在提示符后按住 `a` 两秒，连续打出一串 `a`，不弹重音字符的选择框。
  - ⌘ 组合键松开：`printf '\e[>3u'; cat -v` 打开 kitty 键盘协议（报告按下和松开），按一下 ⌘J，应该看到两段序列，第二段带 `:3`（松开）；⌃C 结束后跑 `printf '\e[<u'` 恢复。⌘J 没有被 Kelp 占用（【事实】`commands.rs` 的命令表里没有 ⌘J）。
- 菜单（第四组）：
  - 菜单栏有 Kelp、Shell、Edit、View、Window，快捷键显示在项的右边。About Kelp 弹出关于面板；Hide Kelp（⌘H）、Hide Others（⌥⌘H）、Show All 正常；Window 菜单末尾有窗口列表。
  - View 菜单里只有一个 Enter Full Screen：AppKit 没有再自动加一个（kelp.h 里记的待验证项）。进入全屏以后，这一项的标题变成 Exit Full Screen。侧栏那一项的标题同样在 Hide Sidebar 和 Show Sidebar 之间跟着变。
  - 菜单上标了快捷键的项各按一次，执行的都是那一项。找一对只差 Shift 的（菜单里看），两个各按一次，不互相抢。
  - 没有选区时 Edit 菜单的 Copy 是灰的。
  - 有任务在跑时按住 ⌘Q 不放：只挂出一个确认 sheet。
  - 打开 About Kelp，让它在前面，按 ⌘W：关掉的是关于面板，终端窗口还在。关于面板在前面时按 ⌘T：不开新 tab。
  - 打开 Kelp → Services：没有选区时，接受文字的服务不出现或者是灰的。选中一段文字以后再打开，用一个接受文字的服务（比如 New Note With Selection 之类，装了哪个用哪个），收到的文字和选区一致。
  - ⌘.、⌃↩、⌃/ 交给终端，不被吞掉：`printf '\e[>3u'; cat -v` 打开 kitty 键盘协议，三个键各按一次，每个都能看到序列；⌃C 结束后跑 `printf '\e[<u'` 恢复。
- 右键菜单（第四组）：
  - 在 tab 上右键、在网格上右键（有选区和没有选区各一次）、Ctrl+点击：都弹出菜单，左上角在指针处，能不能用的状态对。选 Copy 以后可以粘贴。
  - 一边跑 `while :; do date; sleep 0.2; done`，一边打开右键菜单停在那里：输出照常刷新。
  - 指针放在链接上打开右键菜单，再按 Esc 关掉：链接的下划线和指针形状马上恢复，不用先动一下鼠标。
- 原生侧栏的窗口结构（第 4a 阶段 4a-1 起）。G6 以后 Swift 外壳只有这一种，不用加启动参数：
  - tab 在顶部（默认）：终端顶到标题栏下面，标题栏那一条是 tab 条（4a-3）。拖窗口和双击见下面 tab 条那几条。
  - 在配置里把 tab 放到左边，或者用 tab 条的右键菜单 Move Tabs to Left：侧栏出现在左边，铺满窗口高度，红绿灯在侧栏上；宽度是配置里的 `sidebar_width`。
  - 一边跑 `while :; do date; sleep 0.2; done`，一边慢慢拖侧栏的分隔条：拖动中网格贴着终端区的左上角，不左右晃；松手以后回到居中。
  - 拖侧栏的分隔条，松手后退出再打开 Kelp：宽度保持。拖到最窄以下：侧栏折叠；退出再打开：还是折叠的。
  - 菜单的 Hide Sidebar 和 Show Sidebar：侧栏有动画地收起和展开。打开系统设置里的"减弱动态效果"再试一次：记下有没有动画。
  - 把侧栏拖到某个宽度，Hide Sidebar 再 Show Sidebar，然后退出再打开 Kelp：宽度还是拖的那个。把窗口缩窄到侧栏被挤小，再放大、Hide 再 Show、退出再打开：宽度是挤小之前的。
  - 全屏以后把字号放到最大（⌘+ 按到底）：Console 里 Kelp 没有 unsatisfiable constraints 的日志。
  - toolbar（4a-3）：tab 在顶部时，标题栏这一条是 tab 条，右端是 New Tab 的 +。tab 条不在玻璃胶囊里。侧栏在左时，左上角是系统的侧栏按钮，跟着侧栏的右边缘走；在右时，侧栏按钮在右上角。点 + 开新 tab。
  - tab 条（4a-3）：开 3 个 tab，三格等宽铺满；点一格切过去，键盘还在终端里（直接能打字）；悬停时左边出现 ×，点 × 关掉；中键点一格关掉。在一个 tab 里跑 `claude`，格子里出现状态图标，悬停图标看到 tooltip；Idle 时标题居中、没有空出来的图标位置。开 15 个以上 tab：格子不再变窄、能横着滚，用鼠标滚轮上下滚也是横着走；切到最后一个 tab 时它滚进视野。窗口不在前面时点一格：窗口到前面，同时切到那个 tab。
  - 拖窗口（4a-3）：只开一个 tab，在格子上按下拖动：窗口跟着走，从按下的那一点开始、不跳；点一下不拖不动窗口。开 3 个 tab 再试一次：在哪一格上拖都是拖窗口（4a-4 以后改成排序），按下的那一格同时被选中。双击格子：窗口不缩放；双击 New Tab 旁边的空白：按系统设置缩放。
    - 在 × 上按下再拖开：窗口不动；在 × 外面松开：不关 tab。
    - 中键在格子上按下拖动：窗口不动。
    - 窗口不在前面时，直接在格子上按下拖动：窗口到前面、跟着指针走，同时切到这个 tab。
  - tab 条的细节（4a-3，复查 ac9 列的）：
    - 中键在一格上按下，移到别的格子再松开：不关 tab。
    - 触控板在 tab 条上横向轻扫：横着滚，有惯性。
    - 开 20 个 tab，手动滚开，让活动 tab 不在视野里，然后在活动 tab 里跑 `cd /tmp`（标题从 `~` 变成 `tmp`）：视野不跳。不用 `printf '\e]0;…\a'`：shell integration 每次出提示符都用 OSC 2 把标题设回目录（`shell-integration/zsh/.zshrc` 的 `__kelp_precmd`），printf 设的标题马上被盖掉。
    - 滚开以后，关掉活动 tab 前面的几个 tab（在那几格上点 ×）：活动 tab 滚回视野。
    - 把窗口缩到最窄：tab 条不进 toolbar 的 » 溢出菜单。
    - 深色、浅色外观下各看一次：活动格的底色和 × 都看得清。
  - 全屏（4a-3）：进全屏以后 toolbar 和 tab 条跟着菜单栏一起藏起来，指针移到屏幕顶上时一起出来。这是系统默认的做法；觉得不好用就告诉 kelp-f6。
  - VoiceOver（⌘F5）：移到 tab 条上，读出 "Tabs"、每格的标题和状态（"claude, Waiting for you"）；活动 tab 读出已选中。动作菜单（VO-⌘-空格）里有 "Close Tab"。
  - 再用 `open Kelp.app --args -KelpToolbarUnified YES` 打开，看 `unified` 的样子（标题栏高 52，默认是 40）。觉得默认的挤，就告诉 kelp-f6 换成 `unified`。
  - 新开窗口后在第一个 tab 里跑 `stty size`，再把窗口拖大一点又拖回原样，再跑一次：两次的行数一样。
  - 放到右边：侧栏在右边、铺满窗口高度，终端上面那条是终端背景色。
  - 把窗口缩到最小：终端区不小于 Rust 给的最小尺寸（`SET_MIN_SIZE`），侧栏不小于最窄的宽度。
  - 配置里 `window.sidebar_glass = false`：侧栏是主题背景色的纯色。默认（true）时，macOS 26 上是玻璃，14、15 上是系统侧栏的半透明材质。
  - 全屏、退出全屏：菜单里 Enter Full Screen 和 Exit Full Screen 的标题跟着变。
  - 配置里 `window.background_opacity = 0.8`、`window.background_blur = true`：终端区和终端上面那一条一样透明、一样模糊，看不出接缝；拖那一条能移动窗口，双击按系统设置缩放。
  - 同样的配置下做一遍上面"减少透明度（ABI 8）"那一条。
- 原生侧栏的 tab 列表（第 4a 阶段 4a-2）。tab 放到左边：
  - 侧栏里一行一个 tab，标题和顶部 tab 条的一样，活动 tab 是选中行。⌘T、⌘W、⌃Tab 以后侧栏跟着变。
  - 点另一行：切到那个 tab；接着直接打字，字进终端（侧栏不抢键盘）。先切到别的 app，再点 Kelp 侧栏里的另一行：第一下就切 tab，和点顶部 tab 条一样。
  - × 只在指针悬停的那一行和活动 tab 上显示，点了关掉那个 tab；指针停在 × 上显示 "Close Tab"。在一行上按中键、在同一行松开也关掉它，不切 tab；按下以后移到别的行再松开，不关。
  - ⌘ 点已经选中的那一行：选中行还在活动 tab 上，不会变成没有选中。
  - 开 30 个以上的 tab，让侧栏放不下：在其中一个 tab 里跑起 Claude Code，切到第一个 tab，再手动把列表滚到底：Claude Code 的状态变化时，列表不跳回第一个 tab。再切到列表下半部分的一个 tab，用 × 关掉它前面的几个 tab：列表跟着滚，它一直看得见。
  - 在一个 tab 里跑 Claude Code：干活时那一行是转圈的 spinner，停下等你时是强调色的圆点，做完是灰色的圆点，切过去看过以后是淡色的勾，出错是红色三角。指针停在图标上显示 tooltip，停在标题上不显示。
  - 打开系统设置里的"减弱动态效果"：spinner 换成静态的虚线圆，关掉后又转起来。
  - 标题很长时截断：有图标的那一行截到图标左边，没有图标的那一行一直到 × 左边；图标和 × 的位置不跟着动。
  - 某个 tab 的 shell 退出后（没关 tab 的话）标题变淡。
  - VoiceOver：读一行时读的是标题接上状态（"claude, Waiting for you"）；× 读作 "Close Tab"；动作菜单（VO-⌘-空格）里有 "Close Tab"。【待验证】VO 光标停在行上还是格子上：动作挂在格子上，停在行上时动作菜单里可能没有。
  - 侧栏放到右边：上面这些照样成立。放回顶部再回到左边：列表还在，选中的还是活动 tab。
  - 一个 tab 在干活（spinner 在转）时，把侧栏收起，或者把窗口最小化、用别的窗口挡住：在活动监视器里看 Kelp 的 CPU，和收起前比。【待验证】AppKit 会不会在看不见时自己停掉 spinner；自动测试只量过不显示的窗口，那里转不转都一样（2 秒约 0.04 ms）。
- 把 pane 拖成 tab（4a-6，Native）：
  - 一个 tab 里分两屏，指针移到右边 pane 顶边的中间：出现一个小胶囊，指针在上面时是张开的手；离顶边远了、或者放大（zoom）以后不出现。
  - 按住胶囊拖到顶部 tab 条上：指针下面跟着一块写着 pane 标题的图像，tab 条上插入的位置有一条竖线跟着走；在两个 tab 之间松手：pane 变成那里的新 tab，成为活动 tab，键盘在它里面；原来的 tab 剩下的 pane 铺满。
  - 拖到终端区、拖到桌面或别的 app 上松手：图像滑回原处，什么都不变；之后不动鼠标，光标不停在张开的手上。
  - 开两个窗口，把一个窗口里的 pane 拖到另一个窗口的 tab 条上：pane 变成那个窗口的新 tab，那个窗口到前面、成为 key，直接能打字；原来窗口的 tab 剩下的 pane 铺满。拖空一个窗口手动做不到（只剩一个 pane 时没有抓手），由 `RuntimeTests` 直接调 `movePane` 测。
  - 拖动中按 Esc：取消，图像滑回原处。
  - 在抓手上只点一下不拖：什么都不变，不开始选区，不切焦点；之后移开鼠标，光标照常变回来。
  - 落在第一格前面、最后一格后面：竖线分别在最左边和最右边，pane 变成第一个、最后一个 tab。落在自己所在的 tab 两边的空隙：照样拆出来，新 tab 在那个位置。
  - 拖一个 pane，在它自己窗口的分隔线上松手（那里不收 pane，图像滑回去）：松手以后不动鼠标，光标是左右箭头。用来查落点上最上面的窗口算得对：要是拖动图像的窗口松手时还盖在落点上，这里会一直报离开，光标是箭头。
  - 两个窗口叠着，从下面窗口拖 pane 到上面窗口的 tab 条上；再试几次松在上面窗口里（不放）：松在终端区，光标是箭头；上面窗口分了屏、松在它的分隔线上，不动鼠标就是左右箭头；松在它的抓手旁边（顶边中间）是张开的手。都不停在下面窗口那一点的光标上。
  - 窗口在后台（别的窗口是 key）时，直接在它的胶囊上按住拖：照样能拖，不用先点一下窗口。
  - 拖到 toolbar 上 tab 条以外的地方松手：滑回原处，什么都不变。
  - 在配置里把 tab 放到左边，再拖 pane 到侧栏的列表上：两行之间出现一条插入线，指针在一行的上半时线在它上面、下半时在它下面，不会把整行高亮成"放进这一行"；松手后 pane 变成那里的新 tab，成为活动 tab，键盘在它里面。拖到最后一行下面的空白处：变成最后一个 tab。侧栏放到右边、拖到另一个窗口的侧栏上也一样（那个窗口成为 key）。
  - 开到侧栏放不下、要滚动，拖着 pane 停在列表的上沿、下沿：记下列表会不会自己滚。不会的话，写进上面 4a-6 Swift 侧的"限制"（和 tab 条两端一样）。
  - 另开一个 tab 跑 `sleep 3; exit`，在它退出之前开始拖 pane，停在侧栏的两行之间不动；它退出、列表少一行以后再松手：pane 落在按新列表算的位置（指针下面那两行之间），不是按旧列表差一格的地方。记下插入线在列表变了以后、动鼠标之前画在哪。
  - 拖到侧栏第一行上面那段空白（红绿灯下面、列表上面）：记下收不收、有没有插入线；收的话 pane 变成第一个 tab。
  - Shell 菜单的 Move Pane to New Tab：pane 变成新 tab。
- 拖 tab（4a-6 续，ABI 13，Native）：
  - 一个窗口开三个 tab（顶部 tab 条）。把第一个 tab 拖到最后一个后面再松手：拖动时竖线跟着走，松手后顺序变了。被拖的 tab 按下时已经选中，松手后还是活动 tab，键盘在它里面。
  - 只剩一个 tab 时按住格子拖：拖的是窗口，和以前一样。
  - 开到顶部 tab 条放不下（十几个 tab），拖一个 tab 停在 tab 条最右边：tab 条往右滚，竖线跟着走，停着不动也一直滚到头；再拖回最左边，往左滚。记下快慢合不合适（离边 24 pt 开始滚，每次 8 pt）。步长按每次更新算，所以滚动速度随 AppKit 调 draggingUpdated 的频率走：指针在边上来回动时更新得勤、滚得快，停着不动时按系统定时更新的频率滚；两种都看一下。滚的途中松手：tab 落在竖线那里。侧栏放不下时拖着 tab 停在列表上沿、下沿：记下列表会不会自己滚。
  - 开两个窗口，在 A 的一个 tab 里跑 `top`，把这个 tab 拖到 B 的 tab 条上：tab 插到 B 的那个位置，成为活动 tab；B 到前面、成为 key，直接能打字；`top` 一直在跑，没有重启；A 剩下的 tab 照常。
  - 把一个 tab 拖到所有窗口外面（桌面上）再松手：开出一个新窗口，按下的那一点（tab 上抓住的地方）落在松手的位置附近，大小和原窗口一样。新窗口成为 key，tab 在里面，程序没中断；原窗口少了这个 tab。
  - 拖到屏幕边上、一半在屏幕外的地方松手：新窗口整个在屏幕里。两块屏时拖到另一块屏上：新窗口开在那块屏上。
  - 拖到别的 app 的窗口上松手：也开新窗口，和 Safari 一样。
  - 让别的 app 的窗口盖住 Kelp 窗口的一部分，把 tab 松在盖住的那块上（下面是 Kelp 窗口）：也开新窗口。
  - 把 tab 拖到自己窗口终端区的中间，松手前不要停顿，直接松开（不在 tab 条、侧栏上）：不开新窗口，图像滑回去。
  - 把 tab 拖到桌面上松手、开出新窗口时：记下拖动图像是先滑回原处再消失，还是在松手的地方直接消失。滑回去的话（`animatesToStartingPositionsOnCancelOrFail` 是 true），再决定拖出窗口时要不要关掉这个动画。
  - 拖到窗口外面时按 Esc：取消，图像滑回去，不开窗口。【待验证】Esc 取消时 NSApp.currentEvent 是不是 keyDown：要是开出了新窗口，说明不是，记下来。
  - 拖到 Kelp 窗口的终端区上松手：滑回原处，不开窗口，tab 不动。
  - 在配置里把 tab 放到左边，把上面的排序、拖进别的窗口（侧栏或顶部 tab 条都试）、拖出去开新窗口在侧栏上再做一遍；侧栏只有一行时拖不动。拖出去开的新窗口，抓住的那一行落在松手的位置附近（起点是 `SidebarTable.mouseDown` 记下的按下位置，偏了的话记下偏了多少）。
  - 拖完不动鼠标：光标和所在位置相符，不停在张开的手或左右箭头上。
- 多窗口（第 4b 阶段第 3 步）：
  - ⌘N：开出第二个窗口，错开在原来窗口的右下方，大小和第一个窗口一样，成为 key window。原来窗口的活动 pane 在 home 时，新窗口的 tab 也在 home。
  - 在第一个窗口里 `cd /tmp` 以后按 ⌘N：新窗口的 tab 在 /tmp（`pwd` 可能显示 `/private/tmp`，记下实际显示的）。工作目录从发出命令的那个窗口的活动 pane 取（第 2 节；【复查 ac9 读源码】`session.rs:1998-2006`，取不到时用 HOME）。
  - 设置窗口在前面时选菜单的 New Window：命令走 app，没有发出命令的窗口，新窗口开在 home。
  - 全屏下按 ⌘N：记下新窗口出在哪个 Space（同一个全屏 Space、别的桌面还是新开一个全屏 Space），系统会不会切换 Space。
  - 原来的窗口贴着屏幕右下角时 ⌘N：新窗口还在屏幕里，没有跑出去。
  - 两个窗口都在时点其中一个的红灯：只关它，另一个照常；Window 菜单的窗口列表里只剩一个。
  - 在第二个窗口里跑 `sleep 600` 再点它的红灯：先问 "Close window?"，Close 以后只关这个窗口；Cancel 以后什么也不变。
  - 第二个窗口只有一个 tab 时在里面 ⌘W：关掉这个窗口，不问。只剩一个窗口时再 ⌘W：退出。
  - 关掉一个窗口以后马上看菜单栏：Quit、Settings… 能用，没有灰掉。
  - Rust 侧的行为（kelp-d9 补，按 `session.rs` 写的预期）：
    - 两个窗口里各跑一个 `sleep 600`，按 ⌘Q：问 "Quit Kelp?"，正文是 "2 tabs have running processes."，挂在 key window 上（数的是所有窗口）。Cancel 以后什么也不变。
    - 退出确认挂着时它所在的窗口自己关了：第一个窗口只有一个 tab，在里面跑 `sleep 5; exit`；第二个窗口跑 `sleep 600`。回到第一个窗口按 ⌘Q，问的是 2 个 tab；不回答，等 5 秒第一个窗口关掉以后，确认重新出现在第二个窗口上，正文变成 "1 tab has a running process."。
    - 焦点上报：在第一个窗口里跑 `printf '\e[?1004h'; cat -v`，点第二个窗口：第一个窗口里出现一次 `^[[O`；点回第一个窗口：出现一次 `^[[I`。Ctrl+C 退出 `cat`。
    - 光标：切到第二个窗口以后，第一个窗口的光标不闪、一直亮着；切回来时先亮再接着闪。
    - 菜单按 key window 算：第一个窗口 ⌘D 分屏，第二个窗口只有一个 pane。第二个窗口在前面时 Shell 菜单的 Move Pane to New Tab 是灰的；切到第一个窗口时能用。
    - 字号是整个 app 的：在一个窗口里按 ⌘+，两个窗口的字一起变大；⌘0 一起恢复。
    - 改 config.toml 的主题并保存，或者菜单的 Reload Configuration：两个窗口一起换。
- VoiceOver 第一批（A1，`macos-accessibility.md` §4.2 里这一批能验的几步）。开 VoiceOver（⌘F5），打开 Kelp：
  - 终端区：VO 移进去读出 "Terminal" 和 text area（第 1 步），VO-A 从头读出屏幕上的文字（A1 实现了按范围取文字，没有按行的查询；读不出来就记下，A2 做）；有选区时 VO 读得到选中的文字。打字、新输出不会自动播（A3 做），回滚读不到（只暴露视口）。
  - 在一个后台 tab 跑 Claude Code，让它停下来等你：VoiceOver 读出 "claude, Waiting for you"；做完时读出标题加 "Done"。同一个 tab 很快地来回变，2 秒内只读一次，最后的状态到 2 秒时补读（第 8 步）。
  - 同一步，但 Kelp 不在前台（切到浏览器）：后台 tab 的 agent 停下来等你时，VoiceOver 播不播。这是最主要的用法，记下原话。
  - 顶部 tab 条、侧栏（第 9、10 步）：见上面 4a-3 和 4a-2 两节的 VoiceOver 那一条。状态变了的时候 VO 光标正停在那一格上：记下 VoiceOver 有没有重读（【待验证】`.titleChanged` 的效果），以及会不会既重读 label 又播一次状态，同一件事听到两遍。活动 tab 那一格读出 "selected"。
  - 双击 tab 改名：输入框读 "Tab Name"（第 11 步）。
  - 每一步记下实际读出的原话，和预期不一样的告诉 kelp-ac。
- 就地改名（第四组）：
  - 双击 tab 标题：出现输入框，文字全选，位置和 tab 标题对齐。
  - 结束方式：Return 提交，Tab 提交，Esc 取消，点终端区域提交，用快捷键切 tab 也提交。
  - 编辑时 ⌘A、⌘C、⌘V、⌘Z 作用在输入框里，⌘← 和 ⌘→ 在输入框里移动光标，不执行 Kelp 的命令。
  - 编辑时用鼠标点 Edit > Paste：粘进输入框，不粘进终端。打几个字以后用鼠标点 Edit > Undo：撤销的是输入框里的输入。
  - 用拼音在输入框里打中文：候选窗贴在输入框旁边，选词以后文字进输入框，不进终端。
  - 编辑时让这个 tab 自己结束（另开终端 `pkill -f "sleep 600"`）：输入框消失，app 照常可用。
- 设置窗口（第 5 阶段）：
  - ⌘,：Settings 窗口打开，在最前面，是 key window。
  - 改 Font 一节的 Size：终端里的字跟着变。
  - 窗口开着时在编辑器里改 config.toml 并保存，再点回设置窗口：显示的是文件里的新值。
  - ⌘W 关掉设置窗口，再按 ⌘,：重新打开，显示的是文件里当前的值。
  - 在 Size 里输入一个新值，不按回车直接 ⌘W，再按 ⌘,：新值保存了。【推断】关窗前先 `makeFirstResponder(nil)`，SwiftUI 的输入框失去焦点时提交；SettingsTests 用的是模拟的响应者，不是真的 SwiftUI 输入框。
  - Open Settings File：用文本编辑器打开 config.toml。
  - Open Settings File 打不开编辑器时（G9）：
    - 退出 Kelp，用 `KELP_FAKE_EDITOR_FAILURE=1 scripts/macos-dev.sh --run` 启动 Debug 构建。这个变量只在 Debug 构建里认：设了以后不打开编辑器，直接报一个假的错误。机器上的设置都不用改。
    - 在 Settings 里点 Open Settings File：Settings 窗口上挂出提示 sheet，标题 "Kelp couldn't open the settings file."，正文是 config.toml 的路径加 "KELP_FAKE_EDITOR_FAILURE is set."，只有 OK；终端窗口上没有提示。点 OK，sheet 收起，Settings 照常能用。
    - Import 页点 Open Settings File：同上。
    - 看完退出，正常启动（不带这个变量），点 Open Settings File：照常用文本编辑器打开。
  - Import 页的 Choose File：选文件的面板以 sheet 的形式挂在设置窗口上，不是单独的窗口。
  - Import 页底部的按钮条（Open Settings File、Import）：⌘, 打开 Settings，侧栏点 Import。按钮和其他页的按钮一样；按钮条贴着窗口底边，没有圆角玻璃底，也没有边距。
  - 设置窗口在前面时（开着一个终端 tab）：⌘W 关掉的是设置窗口，终端的 tab 还在；菜单里 New Tab、Clear to Start、Increase Font Size 是灰的，按 ⌘T、⌘K、⌘+ 没反应；⌘, 和 ⌘Q 照常。SettingsTests 里换掉 key window 测过 validate 和 ⌘W，这里看真的 key window 和真的按键。
  - 位置和大小：把设置窗口拖到别处、改大小，退出 Kelp 再打开，按 ⌘,：回到上次的位置和大小。有外接屏的话，把窗口放在外接屏上，退出 Kelp，拔掉外接屏，再打开：窗口出现在现有的屏上（【实测】存下的位置在已经不在的屏上时，AppKit 读回时会拉回屏幕上，用的是不显示的窗口）。

- agent 通知的隐私：通知标题是 tab 的标题，可能带路径和主机名，锁屏上看得到。要不要做成设置（例如锁屏上不显示标题）以后再说。

### 5.3 第 6 阶段的差距清单（kelp-9c，2026-10-23，main 60ad23d5）

**怎么查的。** 对 §5.1 的每一行，读 Swift 外壳（`macos/`）、`kelp-ffi` 和 `kelp-appcore`，找 Swift 这一段的实现和测试。§5.1 没列的行为，对照 `kelp-app` 和 `kelp-platform` 的 macOS 部分逐条找（一个只读 subagent 先列出 winit 侧的行为，Swift 侧由我逐条核对）。

- 标注：【事实】是读到了代码（给出 file:line）或测试名；【推断】是从代码推出来、没有运行验证的。
- 这次**没有跑任何测试**，测试名只说明"有这条测试"，不说明它在 main 上通过：
  - Swift：main 上还没合入 d3184ce5（dev/kelp-swift-test-safety，让测试不碰真实的拖动、窗口和焦点），10-23 有过 xctest 卡在真实拖动会话里 3 小时。
  - Rust：当时 loadavg 是 26，可能有人在测量。
- 文件只写文件名：`*.swift` 在 `macos/KelpShell/`，测试在 `macos/KelpShellTests/`；`lib.rs` 指 `crates/kelp-ffi/src/lib.rs`，`ffi.rs` 指 `crates/kelp-ffi/tests/ffi.rs`；`session.rs` 在 kelp-appcore；`app.rs` 指 `crates/kelp-app/src/app.rs`。
- 分档：
  - **A**：已实现，有测试覆盖 Swift 这一段（Swift 单测，或者 `ffi.rs` 里经 C ABI 的测试）。
  - **B**：已实现，但 Swift 这一段没有测试。逻辑本身在 appcore、两个前端共用的，appcore 的测试列在括号里，不算进档。
  - **C**：没实现，或者只做了一部分。

**两种 chrome 模式要分开看。** 【事实】默认还是 Drawn（Rust 自绘 tab 栏），Native 要 `-KelpNativeChrome YES` 才开（`NativeChrome.swift:25-26`）。按 §3.6 的分批计划，4a-4（Native 的拖动排序、改名、右键菜单）和 4a-5（默认改成 Native）都还没做。

**结论**

1. 【事实】Drawn 模式下，§5.1 的各行在 Swift 里都接上了，没有 C 档。和 winit 版比只差 3 处小地方：双击间隔、打不开编辑器时的提示、Drawn 的玻璃侧栏，见 5.3.2。
2. 【事实】Native 模式下 tab 栏缺 4a-4 那一批：Swift 从来没有调用 `kelp_tab_move`、`kelp_tab_rename`、`kelp_tab_context_menu`、`kelp_tab_bar_context_menu`、`kelp_tab_move_to_window`、`kelp_tab_move_to_new_window`（grep `macos/KelpShell` 为 0 处）；`BEGIN_TAB_RENAME` 收到后什么也不做（`TerminalWindowController.swift:464-466`）。Rust 侧都已做好并有测试（`ffi.rs` 的 `native_tabs_through_the_c_abi`、`tabs_move_between_windows_through_the_c_abi`）。
   - 后果：Native 下改不了 tab 名；拖不了 tab 排序；Duplicate、Close Others、Close to the Right、Move Tabs to … 都只在 tab 右键菜单里，菜单栏没有这几项（`commands.rs` 的菜单项列表），所以这些操作都做不了。
3. 【推断】要切到 Native，关键路径是 4a-4 加 4a-5，都在 Swift。别的缺口都是 S 档。
4. 测试有缺口。Swift 里有约 10 个效果的处理没有测试，见 5.3.3 的 G10。其中 Dock 角标和标题栏几何在 winit 侧有测试（`kelp-platform/tests/macos_dock.rs`、`macos_titlebar.rs`），第 6 阶段删 kelp-platform 的时候会一起删掉。

#### 5.3.1 §5.1 逐项

| §5.1 的功能 | 档 | Swift 现状（证据） | 测试 | 缺什么、备注 |
|---|---|---|---|---|
| 按键编码、kitty 按下松开配对 | A | `KeyTranslation.swift:39-72`；按着 ⌘ 时的 keyUp 由本地监视器补给 view（`TerminalWindowController.swift:124-127`、`:330-336`）；`lib.rs:639-675` 交给 `Session::key` | `KeyTranslationTests.testPlainKeysPressRepeatAndRelease`、`testModifierKeysPressAndRelease`，`RuntimeTests.testCommandKeyUpsAreHandedToTheView`，kelp-ffi `keys.rs` 的 `releases_carry_no_text` 等 12 个（appcore `input.rs` 的 `key_releases_pair_with_forwarded_presses`） | — |
| 左 Option 当 Alt，右 Option 出字符 | A | `KeyTranslation.swift:77-98`、`:121-131` | `KeyTranslationTests.testRightOptionTypesTheComposedCharacter`、`testLeftOptionIsAlt`，`TextInputTests.testLeftOptionIsAltForTheInputMethodToo`，`keys.rs` 的 `right_option_characters_drop_alt_for_the_encoder_only` | — |
| 子进程退出后按普通键关 tab | B | 走 `Session::key`（`session.rs:3240-3245`） | 无（appcore 的 `a_key_in_an_exited_pane_closes_only_that_pane`） | 【推断】dead key 在 Swift 里先变成预编辑，按下不交给 Rust（`lib.rs:665`），所以在已退出的 pane 里按 dead key 关不掉。winit 有测试要求它能关（`keymap.rs:469`）。小差别，见 G12 |
| 快捷键分发、自动重复过滤、Esc 取消拖 tab | A / B | ⌘ 组合键走 `KelpMainMenu.performKeyEquivalent`（`MenuBar.swift:130-136`）；自动重复取自当前事件（`MenuBar.swift:157`）；不带 ⌘ 的走 `Session::key` 里的 `commands::dispatch`。Esc 取消拖 tab 在 `session.rs:3209-3215`，只有 Drawn 有 | 快捷键：`MenuBarTests.testNSAppSendsCommandKeysToTheMainMenu`、`testRepeatComesFromTheCurrentEvent`。Esc：无（appcore `tabdrag.rs` 的 `escape_cancels_until_the_button_is_released`） | Native 还没有拖动排序，所以也没有 Esc 取消（G1） |
| 输入法：预编辑、候选框位置、切 tab 或粘贴时取消组字 | A | `TextInput.swift:11-59`、`:76-82`（IME_CANCEL）、`:152-160`（firstRect） | `TextInputTests` 18 个，`ffi.rs` 的 `ime_text_reaches_the_shell` | 【事实】`attributedSubstring` 返回 nil（`TextInput.swift:140-144`），winit 也一样，所以不算回退。拼音、日文、韩文、听写等实机清单在 §5 第 2 阶段，待用户验证 |
| 选区：单击拖、双击、三击、Alt 块选、Shift 扩展、自动滚动 | A | 连击次数直接取 `NSEvent.clickCount`（`TerminalView.swift:189-198`），双击间隔启动时推一次（`Runtime.swift:67`） | `TerminalViewTests.testMousePositionsAreTopLeftPoints`（断言了位置和连击次数）；经 C ABI 用鼠标选中没有测试：`ffi.rs` 里按下松开只在 `a_new_tab_gets_the_paths_from_the_host` 里验证不出错，`menus_and_text_queries` 用的是 Select All（appcore `mouse.rs` 的 `double_and_triple_clicks_select_words_and_lines`、`shift_click_extends_and_option_drag_selects_a_block`，`autoscroll_runs_only_when_due`） | 双击间隔不随系统设置更新（G8） |
| 鼠标上报，Shift 绕过 | B | 修饰键随按键传过去（`TerminalView.swift:195`） | 无（appcore `mouse_reporting_takes_clicks_unless_shift_is_held`） | — |
| 滚轮和触控板按像素累计、1007 转方向键、tab 栏滚动 | A | `TerminalView.swift:165-174`；精确滚动按 scale 换成像素（`lib.rs:1078-1088`）。Native 的顶部 tab 条用鼠标滚轮横着滚（`TabStrip.swift:184-200`），侧栏是 NSTableView 自己滚 | `TabStripTests.testAWheelScrollsSideways`，`ffi.rs` 的 `a_new_tab_gets_the_paths_from_the_host`（appcore `wheel_notches_scroll_three_lines`、`alternate_scroll_arrows`） | 【事实】相位传过去了，但 Rust 不用（`lib.rs:1062-1063` 是 `_phase`）；winit 也不传相位（`mouse_input.rs:10-15`），两边一样 |
| 链接悬停、状态条、⌘+点击打开 | B | 指针形状走 `SET_CURSOR`（`TerminalWindowController.swift:431-432`、`:577-585`）；状态条由 Rust 画；打开链接是 appcore 自己 spawn `open`（`session.rs:8195-8199`），两个前端共用。§5.1 写的"Swift 打开"不对 | 无 Swift 测试（appcore `links_open_only_web_urls_directly`、`web_links_with_userinfo_need_confirmation`、`displayed_uri_drops_bidi_and_control_characters`） | — |
| 右键菜单：tab 上的、网格上的、Ctrl+点击 | Drawn A；Native C | `POPUP_MENU` 推到下一轮再弹（`TerminalWindowController.swift:482-498`），菜单由 `ContextMenu.swift` 建。网格的菜单两种模式都有 | `ContextMenuTests` 4 个，`ffi.rs` 的 `menus_and_text_queries`（右键网格）（appcore `the_tab_menu_acts_on_the_clicked_tab`） | Native 的 tab 条和侧栏都没有接 `rightMouseDown`，也不调 `kelp_tab_context_menu`（G3） |
| tab 栏：位置、`sidebar_width`、状态图标和 tooltip、× 松开才关、+、双击改名、溢出、失焦变色 | Drawn A；Native C | Drawn：全由 Rust 画，Swift 负责推标题栏几何（`TerminalWindowController.swift:628-651`）和设 tooltip（`:433-434`）。Native：位置和宽度用 `TAB_LAYOUT_CHANGED`（`NativeChrome.swift:157`）；状态图标和 tooltip 在 `TabStatusIcon.swift`；× 是 NSButton；+ 在 toolbar 里（`Toolbar.swift:77`）；溢出时滚动 | Native：`NativeChromeTests.testLayoutsPlaceTheSidebar`、`testOnlyTheUsersWidthIsRemembered`，`TabStatusIconTests.testTooltipAndAccessibility`，`SidebarTabsTests.testCloseButtonAndMiddleClick`，`TabStripTests.testTabsThatDoNotFitScrollTheActiveOneIntoView`、`testNewTabIsInEveryPosition`。Drawn：双击改名有 `InlineFieldTests.testTheControllerRunsInlineEditsFromEffects`；标题栏几何无测试 | Native：双击不改名（`TabStrip.swift:338` 的注释写着留给改名），`BEGIN_TAB_RENAME` 没处理（G2）；【推断】窗口失焦时 tab 格子不变色，因为没有任何地方看 key 状态（G5） |
| 拖动 tab 排序 | Drawn B；Native C | Drawn：Rust 按鼠标事件做（`tabdrag.rs`）。Native：在格子上拖是拖窗口（`TabStrip.swift:345-353`），`kelp_tab_move` 没有调用 | Drawn 无 Swift 测试（appcore `tabdrag.rs` 8 个）；Rust 侧 `ffi.rs:837` 调过 `kelp_tab_move` | G1 |
| 透明标题栏、红绿灯让位、拖动区拖窗口、双击按系统设置、拖 tab 时窗口不动 | B | 样式在 `TerminalWindowController.swift:84-96`；Drawn 的 `TITLEBAR_PRESS` 在 `:593-622`（双击读 `AppleActionOnDoubleClick`）；view 的 `mouseDownCanMoveWindow` 是 false（`TerminalView.swift:98`）。Native 用系统标题栏，空白处由系统处理 | Native：`NativeChromeTests.testTheTerminalSitsBelowTheTitlebar`，`TabStripTests.testDraggingACellMovesTheWindow`。Drawn：标题栏几何、双击设置都没有测试（winit 有 `macos_titlebar.rs`、`window.rs` 的 `double_click_setting`） | G10 |
| 窗口背景色跟主题、最小尺寸跟字号、窗口标题跟活动 pane | A / B | `SET_BACKGROUND`（`TerminalWindowController.swift:556-575`）、`SET_MIN_SIZE`（`:412-419`）、`SET_TITLE`（`:408-409`） | `NativeChromeTests.testMinSizeIsTheTerminals`、`testTheBackgroundPaintsTheStripAndASolidSidebar`，`ffi.rs` 的 `reduce_transparency_turns_the_background_opaque`。`SET_TITLE` 无测试 | G10 |
| 模态确认：关 tab、关多个、退出、打开链接 | A | 全部是 sheet（`Dialog.swift`）；红绿灯关窗问 Rust（`TerminalWindowController.swift:395-399`） | `DialogTests` 8 个，`RuntimeTests.testClosingAnIdleWindowQuitsOnTheNextTurnOnce`，`ffi.rs` 的 `quitting_asks_only_while_something_runs`、`quit_from_the_menu_asks_once` | — |
| sheet：粘贴确认、改名、配置问题、Nerd Font、GPU 丢失、Settings 打不开 | A | 都走 `SHOW_DIALOG`。改名在 Drawn 下是就地编辑（`InlineField.swift`）。"Settings 打不开"不再适用：第 5 阶段以后是 Swift 自己的设置窗口 | `DialogTests`；`ffi.rs` 的 `quitting_asks_only_while_something_runs` 收到了配置问题的提示 | Native 的改名见 G2 |
| Dock 角标、后台时跳一次 | B | `Runtime.swift:211-216` | 无（appcore `attention.rs` 5 个；winit 有 `macos_dock.rs`） | G10 |
| ⌘Q 和关窗确认、关最后一个 tab 退出、系统发起的退出、退出时清理 | A | `applicationShouldTerminate` 问 Rust（`AppDelegate.swift:64-66`、`Runtime.swift:243-250`）；`QUIT`、`REPLY_TERMINATE` 推到下一轮（`Runtime.swift:199-208`）；清理在 `kelp_app_free` 放掉 Session 时做 | `RuntimeTests.testTheTerminateReplyComesOnTheNextTurn`、`testClosingOneOfTwoWindowsClosesOnlyIt`，`ffi.rs` 的 `quitting_asks_only_while_something_runs`（appcore `bin_dir.rs` 的 `the_link_points_at_the_tool_and_goes_away_on_drop`） | 真实的注销、关机待用户验证 |
| 原生全屏，菜单栏滑出不重排 | B | `TOGGLE_FULLSCREEN` 调 `toggleFullScreen:`（`TerminalWindowController.swift:410-411`），进出全屏时重推几何（`:377-392`） | `RuntimeTests.testANativeWindowTurnsOpaqueAsFullScreenBegins`；菜单栏滑出那一项没有测试 | 【推断】`fullSizeContentView` 下菜单栏滑出不改 view 的尺寸，Swift 只在 resize 和进出全屏时推几何，所以不会重排。待用户验证（两种模式各看一次） |
| 配置和主题热重载、问题去重、字体提示在后台算、系统明暗 | A | 明暗：启动时推一次（`Runtime.swift:66`），之后观察 `NSApp.effectiveAppearance`（`AppDelegate.swift:88-94`）；`SET_APPEARANCE` 在 `TerminalWindowController.swift:420-425` | `ffi.rs` 里多处调 `kelp_app_set_system_appearance`（appcore `reload.rs` 10 个，`session.rs` 的 `a_superseded_report_is_dropped` 等）。Swift 的 KVO 那一段无测试 | G10 |
| 字号 ⌘=/-/0，多次调整合并 | A | 菜单命令 | `MenuBarTests.testKeyEquivalents`（appcore `grid_changes_coalesce_and_apply_once`） | — |
| GPU 丢失 | B | Rust 在 `kelp_window_frame` 里处理，提示走 `SHOW_DIALOG` | 无 Swift/ffi 测试（appcore `gpu_loss.rs` 3 个） | — |
| IPC、`KELP_SOCKET`、session.list 要 token | B | Rust（`session.rs:1144-1148`） | `ffi.rs` 没有断言 `KELP_SOCKET`（appcore `ipc.rs` 3 个） | — |
| bin_dir 软链 kelp-cli、清理残留 | A | `cli_path` 取自 bundle（`AppDelegate.swift:129`） | `BundleTests.testTheAppCarriesTheScriptsAndTheTool`、`testTheHostPassesBothPaths`，`ffi.rs` 的 `a_new_tab_gets_the_paths_from_the_host`（断言了 `KELP_BIN_DIR`） | — |
| shell integration（ZDOTDIR） | A | `resources_dir` 取自 bundle（`AppDelegate.swift:128`） | 同上（断言了 `ZDOTDIR`） | — |
| agent 状态：hook、OSC 7501、进程探测 | A | Rust；Native 用 `TABS_CHANGED` 里的 status 显示 | `TabsModelTests.testStatuses`，`TabStatusIconTests`，`TabAccessibilityTests`（appcore `ipc.rs`、`probe.rs`） | — |
| 浮层滚动条 | A | Rust 画，Swift 不用做什么 | （appcore `scrollbar.rs` 6 个） | — |
| 光标闪烁、SGR 5 | A | 计时靠 `kelp_app_tick` 的 delay（`Runtime.swift:143-149`） | `TickDriverTests` 8 个，`RuntimeTests.testAnIdleTabCostsNothingInEitherFramePath`（appcore `blink.rs` 8 个） | — |
| 剪贴板、OSC 52、有风险的粘贴先确认 | A | `Clipboard.swift`（规则照 kelp-platform 的 `clipboard.rs`）；OSC 52 的策略在 Rust | `ClipboardTests` 8 个（appcore `paste.rs` 24 个） | — |
| 菜单栏各项和系统项、窗口列表 | A | `MenuBar.swift:200-256`；窗口列表 `NSApp.windowsMenu`（`:220`） | `MenuBarTests` 11 个，`RuntimeTests.testTheMenuBarComesFromTheLibrary` | 【事实】匹配途中抛 ObjC 异常时快捷键装不回去，Swift 没法像 Rust 那样恢复（`MenuBar.swift:127-129` 的注释），是已知的限制 |
| ⌘, | A | 第 5 阶段的设置窗口；Open Settings File 走 `OPEN_TEXT_EDITOR`，Rust 写不了模板时走 `SETTINGS_FAILED`（`Runtime.swift` 的 `settingsFailed`） | `SettingsTests.testCommandCommaOpensSettingsAndWritesTheConfig`；打不开编辑器：`testAFailedEditorAlertsOnTheSettingsWindowWhenItShows`、`testAFailedEditorShowsANotice`、`testTheOpenCompletionReportsOnlyErrors`；写不了模板：`testATemplateFailureAlertsOnTheSettingsWindowWhenItShows` | 打不开编辑器、写不了模板（没有配置路径、config.toml 是目录或坏掉的符号链接、目录写不进去）时，Settings 窗口显示着就弹在它上面，不然弹在终端窗口上（G9） |
| Services 和无障碍 | A | Services：`TerminalView.swift:208-236`。无障碍 A1：`TerminalAccessibility.swift`，tab 的在 `TabAccessibility.swift` | `TerminalViewTests.testServicesGetTheSelection`、`testVoiceOverReadsTheScreen`，`TabAccessibilityTests` 10 个 | 比 winit 做得多。A2、A3 按 `macos-accessibility.md` 的排期，不算第 6 阶段的缺口 |
| 非 macOS 平台降级 | — | 不适用 | — | — |

#### 5.3.2 §5.1 没列的 winit 行为

【事实】下表左边几列来自 `kelp-app` 和 `kelp-platform`（subagent 列出，我抽查过 `app.rs:632-642`、`:690-700`、`:1074-1077`），右边是 Swift 的对应情况。只差 Shift 的菜单匹配、透明背景、live resize、sheet 的按钮规则、就地编辑的结束方式这些 §5.1 已经覆盖的，不再重复。

| winit 的行为 | winit 位置 | Swift 现状 | 档 |
|---|---|---|---|
| 关窗、退出的各条路径：红绿灯、⌘W、⌘Q、Dock 的 Quit、关机、注销、别的程序发来的 quit 事件 | `app.rs:924`、`:879-895`，`kelp-platform terminate.rs:29-125` | 红绿灯是 `windowShouldClose`，⌘W、⌘Q 是菜单命令，系统发起的都走 `applicationShouldTerminate`。设置窗口在前时 ⌘W 关设置窗口（`Runtime.swift:304-308`） | A（`SettingsTests.testMenuCommandsWhileSettingsIsKey`，其余测试见 5.3.1 的退出那一行） |
| Esc 取消拖 tab | appcore `session.rs:3209-3215`（共用） | Drawn 一样；Native 等 G1 | Drawn B |
| tooltip：设 `NSView.toolTip`，延迟和位置交给 AppKit | `app.rs:749-757` | 一样（`TerminalWindowController.swift:433-434`）；Native 的 tooltip 挂在状态图标上 | Drawn B；Native A（`TabStatusIconTests.testTooltipAndAccessibility`） |
| 指针形状映射（Pointer、ColResize、RowResize、OpenHand） | `app.rs:725-731` | 一样（`TerminalWindowController.swift:577-585`） | B |
| 双击间隔每轮推一次（用户改了系统设置会跟上） | `app.rs:1075-1076` | 只在启动时推（`Runtime.swift:67`） | C（G8） |
| 用编辑器打开文件失败时提示原因（`open -t` 的 stderr） | `app.rs:632-642`，`kelp-platform open.rs` | `NSWorkspace.open` 不看结果，失败时什么也不显示（`Runtime.swift:253-266`）；ffi 也没有报告失败的入口 | C（G9） |
| Drawn 的玻璃侧栏（`NSGlassEffectView`） | `app.rs:690-724`，`kelp-platform backdrop.rs:157-180` | Drawn 下不做，`has_glass` 恒为 false（`Backdrop.swift:5`）；Native 用系统的侧栏 | 只在 Drawn 下算缺口（G7） |
| 只有一个窗口；`NEW_WINDOW`、`CLOSE_WINDOW`、原生 tab 的效果都忽略 | `app.rs:397`、`:654`、`:843-848` | Swift 支持多窗口（第 4b 阶段） | 比 winit 多 |
| 拖放：只收文件，没有拖入时的高亮 | `app.rs:986-988` | 文件和文字都收，开着 sheet 时不收（`Drop.swift`） | 比 winit 多（`TerminalViewTests.testDropsFilesOrText`、`testNoDropWhileASheetIsOpen`，`ffi.rs` 的 `drops_paste_escaped_paths_and_text`） |
| 长按字母连发，不弹重音选择框 | 【不确定】winit 侧没找到 | `KelpMain.swift:27-28` 只在本进程注册默认值 | A（`TextInputTests.testPressAndHoldIsOffForKelpOnly`） |
| 全局分配器 `BigAlloc`、env_logger 默认 info | `main.rs:16-20` | 一样（`lib.rs:34-35`、`:132-135`） | 一样 |
| 窗口初始 1000×640、居中，不记位置和大小 | `app.rs:345-348` | 一样（`Runtime.swift:37`、`AppDelegate.swift:51`） | 一样（两边都没有记忆，不算回退） |
| 复制只写纯文本（没有 RTF、HTML） | `app.rs:993-1037` | 一样（`Clipboard.swift:95-99`） | 一样 |
| keylat 测量（直接调 view 的 `keyDown:`，量按键到写 PTY） | `keylat.rs`，`main.rs:33-36` | 没有。Swift 有 `KELP_FRAME_BENCH`（`AppDelegate.swift:19`） | 测量工具。【推断】删掉 kelp-app 的 macOS 部分以前，"Swift 版打字 p50 不比 winit 慢超过 1 ms"这道门槛要换一个量法，请 kelp-b1 确认（G11） |
| 补丁失败时在 debug 构建里提示（防拖窗口、退出挂钩、视图扩展） | `app.rs:378-380`、`:391-393`、`:427-429` | 不适用：Swift 是自己的类，不用运行时打补丁 | — |

#### 5.3.3 缺口和建议的负责方

大小：S 半天以内，M 半天到 2 天，L 2 天以上，都是【推断】。

| # | 缺口 | 负责 | 大小 | 说明 |
|---|---|---|---|---|
| G1 | Native 拖动 tab 排序（`kelp_tab_move`），包括 Esc 取消、拖到两端时自动滚动（§3.6 4a-6 那一节记的限制） | Swift（kelp-e2） | M–L | 4a-4。顶部 tab 条和侧栏各做一份。只有一个 tab 时拖动仍然拖窗口（§3.6 4a-3 那一节已定）。【已做】排序和 Esc 取消随 G4（ABI 13）一起有了：同一个窗口里松手也走 `kelp_tab_move_to_window`，不另调 `kelp_tab_move`；Esc 由 AppKit 的拖动会话取消、滑回。自动滚动在 dev/kelp-g1-tab-autoscroll |
| G2 | Native 改名：处理 `BEGIN_TAB_RENAME`，双击 tab 进入就地编辑，结果交给 `kelp_tab_rename` | Swift（kelp-9c） | M | 4a-4。可以复用 `InlineField.swift`；VoiceOver 读 "Tab Name"（§5.2 已经写了）。已在 `dev/kelp-native-tab-menus` 做完（`TabRename.swift`），待复查 |
| G3 | Native 的 tab 右键菜单（`kelp_tab_context_menu`），以及空白处的菜单（`kelp_tab_bar_context_menu`） | Swift（kelp-9c） | S–M | 4a-4。Rust 给内容，Swift 只要接 `rightMouseDown`、Ctrl+点击，交 tab id。没有它的话 Duplicate、Close Others 等在 Native 下都用不了。已在 `dev/kelp-native-tab-menus` 做完，待复查 |
| G4 | Native 把 tab 拖到别的窗口、拖成新窗口（ABI 13 的 Swift 侧） | Swift | M | 比 winit 多的功能，不算回退。【事实】`dev/kelp-abi13-swift` 上没有 main 以外的提交 |
| G5 | Native 窗口失焦时 tab 变色 | Swift | S | 【推断】现在不变。先请用户看一眼再定做不做 |
| G6 | 4a-5：默认改成 Native，手动清单 | Swift + 用户 | S | 在 G1–G3 之后 |
| G7 | Drawn 的玻璃侧栏 | — | — | 只在决定用 Drawn 切换时才要做；建议不做 |
| G8 | 双击间隔跟随系统设置 | Swift（kelp-9c） | S | 在 `applicationDidBecomeActive` 时重推。已在 `dev/kelp-native-tab-menus` 做完，待复查 |
| G9 | 用编辑器打开文件失败时提示 | Swift，或 Rust（ffi）+ Swift | S | Swift 自己弹提示不用改 ABI；要走 Rust 的 `settings_failed` 就得加一个 ffi 入口，先问 orchestrator |
| G10 | 补测试：`SET_TITLE`、`SET_CURSOR`、view 上的 `SET_TOOLTIP`、`SET_APPEARANCE` 和明暗的 KVO、`DOCK_BADGE`、`REQUEST_ATTENTION`、`TITLEBAR_PRESS` 和 `doubleClickAction`、`titlebarMetrics`、`OPEN_TEXT_EDITOR`、焦点和遮挡的 delegate | Swift | M | 删 kelp-platform 之前补上，至少把 `macos_dock.rs`、`macos_titlebar.rs`、`double_click_setting` 覆盖的那几项挪过来。会碰到真实系统 UI 的（`performDrag`、Dock、`NSWorkspace.open`）用可替换的闭包，不在测试里调真的 |
| G11 | 打字延迟的量法（替代 keylat） | kelp-b1 | M | 见 5.3.2 最后一行 |
| G12 | 已退出的 pane 里按 dead key 关不掉 | Swift 或 ffi | S | 【推断】，先请用户在实机上确认 |
| G13 | 拖 pane 结束时补报指针按 `windowNumberAt` 找最上面的窗口（`TerminalWindowController.dragEnded`）：要是松手时拖动图像的窗口还在落点上，会报离开，光标停在箭头上，动一下鼠标就好 | Swift（kelp-e2） | S | 【待验证】先按 §5.2 拖 pane 那条（在自己的分隔线上松手）看。真有问题再照拖 tab 的 `dropsOnKelp` 改：最上面是本进程的非终端窗口时，按 frame 找终端窗口。要从前到后排的话，还要再加一个缝，所以这次没改 |

#### 5.3.4 待用户验证（不催，做完功能以后一起走）

- 全屏时菜单栏滑出：Drawn 和 Native 各一次，终端不重排、不闪。
- 系统发起的退出：有任务在跑时注销，Kelp 弹确认；点 Cancel 以后注销取消，Kelp 还在。
- Native：窗口失焦时 tab 条和侧栏的样子（G5）。
- 已退出的 pane（`exit` 以后）里按 dead key，例如 US International 的 `'`：看 tab 关不关（G12）。
- Native 的 tab 右键菜单（G3）：在顶部 tab 条的格子上、空白处，以及侧栏的行上右键和 Ctrl+点击，菜单弹在指针处；全屏时（toolbar 在系统另建的窗口里）再试一次顶部 tab 条。
- Native 的就地改名（G2）：双击顶部 tab 条的格子、选菜单的 Rename Tab，输入框里的文字和原来的标题对齐，不跳动；侧栏也试一次。
- 侧栏双击改名：测试里合成的点击不跑表格的跟踪循环，只确认了 `doubleAction` 接上了，要在实机上双击一行看能不能进入编辑。
- Native 的 tab 条：Ctrl+点击 × 是弹菜单还是直接关掉 tab（× 是 NSButton，不经格子的 mouseDown）。
- agent 通知（S3）的权限询问：第一次有 agent 在 Kelp 后台时变成 blocked 或 done，系统弹一次询问；选 Don't Allow 以后不再问、不再发；到系统设置里打开以后，下一次照常发。
- agent 通知的样子：标题是 tab 标题，说明是 "The agent is waiting for you." 或 "The agent finished."；同一个 tab 的新通知替换旧的；Kelp 在前台时不显示。
- 点 agent 通知：Kelp 到前台，切到那个 tab，窗口带到前面；tab 挪到别的窗口以后点，切到它现在的窗口；tab 已经关了时只到前台。点过的那条从通知中心消失；关掉 tab 以后，它的通知也消失；把 tab 拖出来开新窗口、或者拖进别的窗口，它的通知留着。【限制】多 pane 的 tab 拆出一个 pane 到新 tab 以后，那个 pane 的通知还指着旧 tab，点了切到旧 tab。
- 手拖出新窗口以后点 agent 通知：把一个 tab 用手拖出来开新窗口，切到别的 app，让那个 tab 里的 agent 发通知（blocked 或 done），点通知：Kelp 到前台，切到新窗口里的那个 tab。（自动测试走的是 tabDragEnded，不经过真的拖动会话。）
- 【待验证】ad hoc 签名的 Kelp.app 通知中心认不认（能不能弹询问、能不能显示）。
- Open Settings File 打不开编辑器（G9）：照 §5.2 用 `KELP_FAKE_EDITOR_FAILURE=1 scripts/macos-dev.sh --run` 启动，在 Settings 的 General 页和 Import 页各点一次 Open Settings File，提示 sheet 挂在 Settings 窗口上，不在终端窗口上。自动测试换掉了挂 sheet 的缝和"窗口是不是显示着"的判断，真的 sheet 只能在实机上看。【限制】Rust 写模板失败（配置目录写不进去）时，提示仍弹在终端窗口上。

## 6. 风险和要先做的小验证

| # | 验证 | 方法 | 什么时候做 |
|---|---|---|---|
| 1 | wgpu 在 Swift 给的 view 或 layer 上建 surface | 【实测，已完成一半】kelp-render 04183a20 加了 `Renderer::new_unsafe`；`crates/kelp-render/tests/it/surface_layer.rs` 用一个不挂在窗口上的 CAMetalLayer 验证了 configure（尺寸、device、gravity、sRGB、drawable 数）、resize 后保持、并且真的 present 出帧。原因：wgpu 只在 layer 挂在窗口上时检查遮挡（wgpu-hal `metal/surface.rs:347-381`），被遮挡的隐藏窗口会返回 `Occluded`，单独的 layer 不会。传 NSView（子 layer 加 KVO）那条路：`tests/surface_view.rs`（54d93a0b，复查中）用不在任何窗口里的 NSView 验证了子 layer 跟上 view 的尺寸和 scale，并且真的 present。【事实】现在的 winit 版走的也是这条路（winit 的 NSView 交给 raw-window-metal 的 `from_ns_view`），用户每天都在用。剩下的"Swift 窗口里上屏"不单独找用户跑，并进第 1 阶段的验收（§5） | 第 1 阶段开工前 |
| 2 | display link 驱动 wgpu present 的帧时序 | 用 `NSView.displayLink` 驱动；记录 `target_ts`、handler 到 present 返回的时间；用 `as_hal` 在 drawable 上挂 `addPresentedHandler`（【待验证】能不能拿到）。需要可见窗口，交给用户手动跑，或者放进安静窗口 | 1b |
| 3 | 嵌套 run loop 里的重入 | 进程内测试：在效果回调里同步调回 `kelp_*`；在 `validateMenuItem` 里查询；sheet 和菜单跟踪期间来 wakeup | 第 1 阶段，随 ffi 一起写 |
| 4 | 头文件和 Rust 签名不同步 | §3.8 的布局断言和枚举比对 | 第 1 阶段 |
| 5 | 只能有一个 staticlib | 链接时检查 `libkelp_ffi.a` 外没有别的 Rust staticlib。删掉 kelp-settings-ui 之前，两者不能同时链进 Swift app | 第 1 阶段 |
| 6 | 启动时间和内存 | 最小的 Swift 外壳对比现在的 winit 外壳：冷启动到第一帧、phys_footprint（`app-shell-architecture.md` §4 第 4、5 项） | 安静窗口 |
| 7 | 第 0 阶段拆分有没有带来行为回归 | appcore 的单元测试加用户手动走 §5.1 清单（只看 winit 前端） | 第 0 阶段结束时 |
| 8 | Win/Linux 前端烂掉 | 暂不考虑，等做 Win/Linux 时再定 | 推后 |
| 9 | 原生 tab 栏和 Metal 内容在 resize 时对不齐 | 用户手动拖窗口观察 | 第 4a 阶段 |
| 10 | App Intents 元数据 | 【事实】xcodebuild 会自动跑提取，方案 (c) 用的就是 xcodebuild，所以没问题。真的要做快捷指令时，再用实机验证一次 | 以后 |
| 11 | Xcode 版本差异 | 【事实】本机是 Xcode 27.1、Swift 6.4、SDK MacOSX27.0。Swift 语言模式先用 5，切到 6 时，严格并发检查会要求改一些代码（子代理实验里 `static var` 报错） | 第 1 阶段定下来 |
| 12 | 输入法回归 | 第 2 阶段的进程内测试，加用户手动清单 | 第 2 阶段 |

【推断】最大的风险不在技术上，而在第 0 阶段：app.rs 有 5021 行，要在不影响日常使用的前提下拆开，同时 kelp-99 手上还有功能开发。建议第 0 阶段期间冻结 app.rs 上的大功能，或者按 §2.3 的顺序一块一块拆，每块单独合进 main。

## 7. 已定

2026-10-21 由 orchestrator（kelp-f6）定，用户可以推翻。

1. **crate 名**：`kelp-appcore`、`kelp-ffi`，照 §2.2 的提案。
2. **头文件**：手写 `include/kelp.h`，加布局断言和枚举比对测试（§3.8）。不用 cbindgen 和 uniffi。
3. **Xcode 工程**：先不用 XcodeGen，手写一个最小的 pbxproj，只由 kelp-e2 改。合并冲突真成问题时再评估。2026-10-22 改为由 `scripts/gen-xcodeproj.py` 生成，谁加文件谁生成（§4.1）。
4. **负责人**：
   - 第 0 阶段：kelp-99 主导，kelp-e2 配合；
   - 第 1 阶段：kelp-e2 负责 Swift 和工程，kelp-99 负责 kelp-ffi，kelp-b1 负责 Renderer 接受 `SurfaceTargetUnsafe` 和 resize 时同步画帧；
   - 1b：kelp-b1；
   - 第 2 阶段：kelp-e2、kelp-99；
   - 第 3 阶段：kelp-e2；
   - 第 4a、4b 阶段：kelp-e2、kelp-99；
   - 第 5 阶段：kelp-e2；
   - 第 6 阶段：orchestrator 统筹，kelp-e2 负责打包。
5. **第 4 阶段的 tab 栏和侧栏做原生**（§1.4）。第 4 阶段拆成 4a（tab 栏、侧栏、标题栏原生化，也就是 Liquid Glass）和 4b（多窗口），4a 先做；玻璃不染主题色（`docs/research/liquid-glass.md`）。
6. **中立输入类型**（`KeyInput`、`ImeInput`、`PointerInput`、`ScrollInput`）：放进 kelp-appcore，不进 kelp-core，由 kelp-99 定（§3.4，见第 11 项）。
7. **第 0 阶段开工前**，先把手上碰 app.rs 的分支都合掉：ime-fix 加 view-ext、problem-notices、pty-fds、pty-hangup、swift-spike。第 0 阶段期间，其他人改 app.rs 都要先经过 kelp-99。
8. **Swift 语言模式**：先用 5。
9. **渲染**：
   - v1 保留 wgpu，做 §1.1 列的两件原生化小事：display link、上屏时刻。第三件"关掉着色器越界检查"实测没有收益，不做（§1.1）；
   - 改用直接 Metal 的触发条件照 §1.1；
   - 第 6 阶段的验收保留"用户用 Swift 版日常使用一周没有回退"这一条。
10. **kelp-e2 的意见**（orchestrator 都同意）：
    - 回退 dylib 的位置改正（`usr/lib/swift-5.5/macosx` 等），`usr/lib/swift/macosx` 的静态兼容库链接时要用（§4.3）；
    - xcodebuild 加 `-derivedDataPath target/xcode/DerivedData`（§4.1、§4.3）；
    - 测试不能启动 app：Swift 代码放进 framework，测试 bundle 不设 `TEST_HOST`/`BUNDLE_LOADER`，这是硬性规则（§4.2）；
    - 测试入口进 release 包的问题已修（a8dc7cb4）；
    - Rust 依赖的系统库由 `--print native-static-libs` 生成、写进 xcconfig，脚本每次比对（§4.1）；
    - build settings 放进 `macos/Config/*.xcconfig`，pbxproj 只放 target、文件和阶段（§4.1）；
    - kelp-ffi 和 kelp-cli 分两次 `cargo build`（§4.1）；
    - `MACOSX_DEPLOYMENT_TARGET` 由脚本 export，不用 `.cargo/config.toml` 的 `[env]`（§4.3）；
    - 第 2 阶段带上 ime-fix 的经验，`macos_ime` 的 7 个场景改写成 Swift 进程内测试（§5）。
11. **kelp-99 的意见**（orchestrator 都同意）：
    - mouse.rs 不再调 `double_click_interval`，appcore 接收 `click_count`（§2.3）；
    - kelp-platform 调用逐个列出去向，"拉取"改成推送或同步查询，ABI 补 `kelp_app_set_active`（§2.3、§3.4）；
    - `ViewText` 进 appcore，ABI 补可见文本、选区和第 2 阶段要的文本查询（§2.3、§3.4）；
    - `ime_step` 进 appcore 的 `ImeInput`，`ime_suppressed` 留在 winit 前端（§2.3）；
    - Host 分同步调用和排队效果两类，去掉剪贴板读的异步往返（§3.3、§3.6；第 7 步起通知全部排队，只留同步查询）；
    - 效果队列的重入顺序和"不持内核锁"的规则（§3.3）；
    - 异步 confirm 的替换、去重和重新校验规则，winit 前端改用 sheet 是预期变化（§3.3）；
    - 中立输入类型放 appcore，不进 kelp-core（§3.4）；
    - Session API 从第一天起按 `WindowId`（§3.1）；
    - kelp-ffi 每个 extern 函数 `catch_unwind`，自己初始化 logger（§3.7）；
    - 依赖检查同时排除 winit 和 objc2-app-kit（§2.2）；
    - 第 0 阶段按 7 步做（§5）。
12. **spike 先合进 main**，过渡期由 winit 前端用它开 Settings 和 Import，第 5 阶段并进 Swift 工程后删掉（§2.2）。
13. **预编辑宽度**：第 2 阶段由内核给出（`TerminalCore::measure_text`，按当前 2027 状态返回每簇的结束字节和宽度），不单独修 kelp-render 的 `clusters()`。签名（2026-10-22 定）：`fn measure_text(&self, text: &str, out: &mut Vec<TextCluster>)`，`TextCluster { end: usize, width: u8 }` 是簇的结束字节偏移和列数；要在内核锁里调，app 在预编辑变化时调一次；插入点落在簇中间时 kelp-render 按簇的终点画（§5、`docs/research/preedit-width.md`）。
14. **资源路径由宿主显式传入**（§3.9）：appcore 的 `Paths`，经 `argv_json` 传，不加 C 结构体，不用全局 `set_dir`；宿主给的路径不合格时 warn、不回退；`CARGO_MANIFEST_DIR` 回退不进打包构建（`KELP_PACKAGED`）。分工：kelp-e2 做 appcore、Swift 和 Xcode 部分，kelp-99 做 kelp-ffi 和 Session 部分。
