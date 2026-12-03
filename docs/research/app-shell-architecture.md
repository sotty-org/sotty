# App 外壳架构：winit 托管 vs Swift 托管

> 2026-10-21，基于 main e190ea55。这份文档是只读调研加小型离线实验，没有改产品代码，也没有跑长基准。
> 标注：【事实】来自读代码或文档；【实测】是本机跑出来的数；【推断】是判断，没有验证；【待验证】写明了怎么验证。
> 相关文档：`swift-rewrite.md` §4.3 留下的问题就是本文要回答的。

两个方案：

- **A**：winit 拥有 NSApplication、run loop、NSWindow 和 NSView，Rust 是 `ApplicationHandler`。这是现状。
- **B**：Swift 的 AppDelegate、NSWindowController 和 NSView 托管 Rust 核心，Rust 通过 C ABI 被调用。Ghostty 和 cmux 是这种结构。

## 0. 结论

1. **v1 用 A，加两项补强（下文称 "A+"）**：
   - 修 winit 输入法丢字（§1.4）；
   - 给 render 加 display link 帧调度（§1.2）。
2. **性能上 A 和 B 没有实质差别**：
   - 【实测】按键分发，A 比 B 每键多 1–3 µs（p50），而一帧是 8–16 ms；
   - 【推断】帧调度、live resize、display link 都不依赖谁托管 run loop，在 A 里用 Rust 一样能做。
3. **B 真正的优势**有两项：
   - **App Intents（快捷指令）只有 Swift 能写**；
   - **原生窗口恢复**和 NSWindowRestoration 的窗口创建流程合得上。

   其余功能（Services、无障碍、拖放、Quick Look、Dock 菜单、URL scheme、退出确认等）在 A 下都能做。做法是现有的模式：给 winit 的类运行时加方法（`terminate.rs`、`view.rs`、`window.rs` 已经这么做）。
4. **B 的代价**：
   - 重写事件循环接入、窗口和 view 层，等于把 winit 在 macOS 上做的事重做一遍；
   - 以后 Windows/Linux 外壳不能共用（§2 最后一行）。
5. **A 的已知风险**：
   - 补丁打在 winit 的私有类上，升级 winit 时可能失效（类名、方法实现变了）；
   - winit 输入法实现的缺口不少（§1.4）。

   缓解办法：每个补丁都有进程内测试（现在 `terminate.rs` 有，`view.rs` 还没有），升级 winit 时跑一遍。

**马上要做的一件事**：§1.4 的输入法丢字是用户能直接碰到的 bug，与 A/B 的选择无关，建议现在就修。

## 1. 性能

### 1.1 按键到 PTY

**A 现在的路径**【事实】：

1. winit 的 `WinitView keyDown:`（winit-0.30.13 `platform_impl/macos/view.rs:441-498`）：
   - 每个键都读一次 `selectedKeyboardInputSource`；
   - option-as-alt 时复制一份 NSEvent（`replace_event`）；
   - 开了输入法时调 `interpretKeyEvents`；
   - `create_key_event` 对字符键调 TIS + `UCKeyTranslate`；
   - 不在 winit 回调里时**同步**分发 `KeyboardInput`；在回调里重入时用 `CFRunLoopPerformBlock` 推迟。
2. sotty-app `handle_key`（`app.rs:1471`）→ `commands::dispatch` → `keymap::from_winit` → `pane.key()`（写 PTY）→ 滚到底 → `redraw()`。

handle_key 之后的部分是 Rust 代码，在 B 里也一样，所以 A/B 的差别只在 keyDown 到 handler 这一段。

**实验**（`experiments/app-shell-keylat`）：

- 窗口不显示，激活策略为 Prohibited，不调 activateIgnoringOtherApps；
- 合成的 NSEvent 直接调本进程 view 的 `keyDown:`，不进系统事件队列；
- 计时从调用 keyDown 开始，到 Rust 处理函数收到按键为止。

【实测】6 轮 × 2000 键，跑两次，单位 µs。负载约 14（其他会话在编译），接交流电，数字偏噪：

| 变体 | 说明 | p50 | p99 |
|---|---|---|---|
| A ime=on | winit 现状（Sotty 开了输入法） | 3.6–3.9 | 17.8–18.7 |
| A ime=off | winit 不调 interpretKeyEvents | 0.54 | 1.25–1.38 |
| B2 | 自己的 NSView，实现 NSTextInputClient，keyDown → interpretKeyEvents → insertText | 1.5–3.0 | 8.7–9.5 |
| B1 | interpretKeyEvents，但不实现 NSTextInputClient | 0.6–1.0 | 4.0–4.5 |
| B0 | keyDown 直接调 Rust（下限，不支持输入法） | 0.04–0.12 | 0.08–0.17 |

- 【实测】五个变体都是 12000/12000 个键在 keyDown 里同步送达。
- 【推断】B 要支持输入法，就得走 B2。所以 A 和 B 的真实差距约 1–2 µs（p50），p99 约 9 µs。按 120 Hz 一帧 8.3 ms 算，不到 0.2%。
- 【推断】winit 多出来的主要是每键读一次输入源（TIS），以及 `UCKeyTranslate`。
- **结论**：按键延迟由帧调度和 present 决定（§1.2），不由外壳决定。

### 1.2 帧调度

**现状**【事实】：

- `redraw()`（`app.rs:2684`）在窗口没被遮挡、GPU 没丢时调 `window.request_redraw()`。
- winit 收到后记一个 pending redraw，再 `CFRunLoopWakeUp`。到 run loop 的 BeforeWaiting 时，先分发 user event，再分发 `RedrawRequested`，最后是 `AboutToWait`。
  - 在 `about_to_wait` 里请求的重画要等下一轮迭代（winit #2640），但因为已经 wakeup，只差一轮迭代。
- PTY 输出经 `EventLoopProxy` 发 `UserEvent::Wakeup` 到主线程，再走 `redraw()`。
- `render()`（`app.rs:1575`）在主线程上编码并 present。
  - 用 `PresentMode::Fifo`，`desired_maximum_frame_latency = 2`（`renderer.rs:230`，sotty-render.md §7.3）；
  - 按需渲染，空闲时一帧都不画。
- winit **没有 vsync 源**：CVDisplayLink 只用来查刷新率（winit #2412）。

**按键回显的延迟构成**【推断】：

| 段 | 量级 | 依据 |
|---|---|---|
| keyDown → handle_key | µs | §1.1 |
| handle_key → RedrawRequested | 同一轮 run loop | 上面的事实 |
| 编码 + 上传 | 约 0.3–0.4 ms | 5K 场景的 build+upload，a9805314 的 A/B |
| GPU | 约 1.2 ms | 用电池时 gpu_wait |
| 等 vsync + 合成 | 0–1 帧 + 合成器约 1 帧 | — |

- 空闲时按一个键，主要成本在最后一段。display link 在这里**不会**让延迟变短。
- 真正的问题在**持续输出时打字**（比如编译日志滚动时）：
  - 每个 Wakeup 都会画一帧，Fifo 加 2 帧排队，按键回显可能排在两帧后面；
  - 如果 `get_current_texture` 等不到 drawable，主线程会阻塞，键盘事件也跟着等。
- display link 的作用是让每个 vsync 只画一帧，并且在 deadline 前才画，这样不会排队，也不阻塞主线程。

**display link 的选项**（都和 A/B 无关）：

- 【事实】Ghostty 用 CVDisplayLink，写在 Zig core 里，不在 Swift 外壳里（`src/renderer/DisplayLink.zig`，commit 765ea37）：
  - 只在窗口可见、并且有变化或动画时运行；
  - 回调只唤醒渲染线程；
  - 文件头写明 `CVDisplayLinkStart/Stop` 必须在主线程调，否则显示器重配时可能和 CoreVideo 死锁（ghostty discussion #14150）。
  
  这说明 display link 不需要 Swift 外壳。
- 【推断】在 A 下用 Rust（objc2）有两条路：
  - 在 winit 的 view 上取 `NSView.displayLink(target:selector:)`（macOS 14+，回调在主 run loop 上）；
  - 或者用 CVDisplayLink 在它自己的线程上回调，再经 `EventLoopProxy` 唤醒主线程。
- 【推断】CAMetalDisplayLink（macOS 14+）会自己从 layer 取 drawable，交到回调里。wgpu 的 `get_current_texture` 也会自己调 `nextDrawable`，两者冲突。要用它，得在 wgpu-hal 层自己管 drawable。
  - 【待验证】读 wgpu-hal metal 的 surface 代码确认。
  - 第一步先用 `NSView.displayLink` 或 CVDisplayLink 只当节拍器，drawable 仍由 wgpu 取。
- 功耗【推断】：按需启停（Ghostty 的做法）时，空闲功耗和现在一样，都是 0 帧。持续输出时每个 vsync 最多画一帧，比现在每个 Wakeup 画一帧还省。
- ProMotion【待验证】：不用 display link、只靠 Fifo present 时，120 Hz 屏上实际跑多少帧率不清楚。display link 可以通过 `preferredFrameRateRange` 明确请求。

**归属**：帧调度归 sotty-render（我），app 侧的 Wakeup 改成"标脏 + 启动 display link"，要和 sotty-99 对齐。不涉及外壳选型。

### 1.3 Resize、启动、内存

**live resize**：

- 【事实】现状：
  - 收到 `Resized` 时，renderer resize 并重新排版，然后在事件里**同步**画一帧；
  - 改尺寸后 300 ms 内打开 `presentsWithTransaction`（`gpu/layer.rs`，`RESIZE_SYNC`），`contentsGravity = topLeft`。
  - winit 的 `Resized` 来自 `frameDidChange`，是同步的；它的 observer 注册在 common modes，所以拖动窗口期间也能重画。
- 【事实】Ghostty 的做法相同，都是"主线程同步画一帧 + topLeft"（`src/renderer/Metal.zig` 的 `needsDisplayOnBoundsChange` + `display`）。它多做了一步：丢弃尺寸和 layer 不符的异步帧。原因是它在渲染线程上画，Sotty 在主线程上画，没有这个问题。
- 【推断】B 在 resize 上没有额外手段。`app.rs` 里那条 TODO（tab 多、scrollback 大时拖动卡）是重排版的成本，和外壳无关。
- 【待验证】winit 的 resize 相关 issue（#4517、#3644、#1737）对 Sotty 有没有影响，要用户手动拖窗口观察（§4 第 6 项）。

**启动**：

- 【事实】winit 的 `run_app` 启动成本可以忽略：`finishLaunching` + 建窗口。
- 【推断】B 的 Swift 运行时在系统的 dyld shared cache 里，额外加载成本小；用了 SwiftUI 会多加载一个框架。
- 【待验证】§4 第 4 项。

**内存**：

- 【推断】winit 本身占用小。Swift 外壳加 SwiftUI 可能多出几 MB 的 phys_footprint。
- 【待验证】§4 第 5 项。

### 1.4 输入法

**winit 0.30.13 的缺口**【事实，读源码，`view.rs:243-438`】：

| 方法 | 行为 |
|---|---|
| `selectedRange` | 恒为 NSNotFound |
| `replacementRange` | 忽略 |
| `attributedSubstring` | 返回 nil |
| `characterIndexForPoint` | 返回 0 |
| `firstRect` | 返回 `set_ime_cursor_area` 给的矩形 |
| `insertText` | **只在有 marked text 时才提交**（`view.rs:410-415`） |

相关 issue（子代理 2026-10-21 查到的，当时都未关闭）：

- #3814：中文标点顺序反了；
- #4526：提交后多出一个 key release；
- #2040：dead key；
- #4524、#3095：韩文；
- #3342：字符检视器插入不了字；
- #4666：听写；
- 另有 #3617、#4537、#4218、#4093。
- #3925 上游在 2026-09-02 关闭，晚于 0.30.13。【待验证】是不是修了这里的问题、会进哪个版本（0.31？）、0.31 何时发布。

**实测**（`experiments/app-shell-keylat`，`CHECK_INSERT=1`；结果在 `results/2026-10-21-insert-text-*.txt`）：

- 【实测】在 keyDown 之外调 winit view 的 `insertText:"。"`（之前没有组字），**一个事件都没有**。字符检视器、听写都是这样提交文字的，所以它们插入的字在 Sotty 里会丢。
- 【推断，读 winit `keyDown` 得出】在 keyDown 之内，同样没有组字的 insertText 也被丢掉，然后 winit 照常发 `KeyboardInput`，带的是按键本身的字符。所以中文输入法标点模式下按 "." 会得到 "." 而不是 "。"。
  - 【待验证】合成事件走不到真的输入法，要用户手动验证。
- 【实测】先 `setMarkedText "zhong"`、再在 keyDown 之外 `insertText "中"`，能收到 `Commit("中")`。但之后**下一个普通键被吞掉**，只收到 `Preedit("")`，没有 `KeyboardInput`。
  - 原因【事实】：winit 把状态留在 Committed，也不清 marked text，要等下一次 keyDown 才复位。
  - 【推断】真实场景是**用鼠标点选候选词**：组字中点候选词，提交发生在 keyDown 之外。
  - 【待验证】要用户手动验证。
- 【事实】Sotty 现在对这些都没有绕过的办法（grep 过 sotty-app 和 sotty-platform）。

**A 下的修法**【实测，部分】：

在 sotty-platform 已有的运行时子类（`view.rs` 的 `SottyWinitView`）上覆盖两个方法：

1. **`keyDown:`**：记下"正在 keyDown 里"和这个事件的字符，然后调 super。
2. **`insertText:replacementRange:`**：
   - 如果没有 marked text，并且（不在 keyDown 里，或者文字和按键字符不同），先 `setMarkedText:` 这段文字，再调 super。这样 winit 走自己的 Commit 路径，并把状态记成 Committed（keyDown 里就不会再发 `KeyboardInput`）。
   - 不在 keyDown 里时，提交之后再 `setMarkedText:""`，把 winit 拉回 Ground。不用 `unmarkText`，因为它会调 `discardMarkedText`，让输入法丢弃组字。

实验结果：

- 【实测】keyDown 之外的三种提交都变成了 `Commit` 并且之后普通键都正常：
  - 无组字的 "。"；
  - 组字后的 "中"；
  - emoji。
- 【实测】普通键 `a` 仍然是 `KeyboardInput`。

  这一点要注意：第一版修法只判断"有没有 marked text"，结果 ABC 布局下每个字符键都被改成了 `Commit`，因为普通键也走无组字的 insertText。所以"文字和按键字符相同"这个条件必须有。
- 【待验证】keyDown 之内、输入法改写了字符的情况（"." → "。"），要用户切到拼音手动验证。
- 【推断】这个改动要 sotty-e2（sotty-platform）和 sotty-99（sotty-app 的 handle_ime）一起做。
  - 有一个问题要先查：现在 `extend_view` 还没接进 sotty-app，所以子类还没生效。
  - 工作量约 1–2 天，包括进程内回归测试（照 `CHECK_INSERT` 的做法）和变异检查。
- 升级到修过这些问题的 winit 是另一条路，但 0.31 的 API 改动大，【待验证】。

**B 下怎么做**【事实，Ghostty】：

- 自己实现 NSTextInputClient：
  - `selectedRange`、`attributedSubstring` 返回选区；
  - `firstRect` 用光标位置，并对听写、Quick Look 做特判；
  - 所有提交都当按键文字发送，不当粘贴。
- Ghostty 在这一层踩过并写进注释的坑：
  - 修饰键翻译后，如果 mods 没变，必须复用原 NSEvent，否则韩文输入会坏；
  - Cmd 组合键的 keyUp 不进响应链，要用本地监视器补；
  - Cmd 组合键要先让系统处理，再按时间戳识别后重投；
  - 要关掉 `ApplePressAndHoldEnabled`，否则长按不重复；
  - 组字期间要吞掉 C0 控制字符；
  - 方向键在韩文输入法下要特殊处理。
- 规模：`SurfaceView_AppKit.swift` 里键盘和输入法部分约 620 行，`NSEvent+Extension.swift` 75 行，`Ghostty.Input.swift` 1392 行（主要是键码表）。

【推断】这些坑大多来自 AppKit 本身，与语言无关。所以 B 不是"换成 Swift 输入法就好了"，而是"自己实现 NSTextInputClient 就好了"，这件事在 A 下用 Rust 也能做（§3 的 A+ 第 2 级）。

## 2. 功能对照

**评级的含义**：从现状（A）换到 B 后，这项功能会怎样。

- **不变**：两边都能做，工作量相近；
- **变好**：B 明显更容易，或者 A 做不到；
- **要重写**：A 下已有的实现在 B 下要重写；
- **会失去**：B 下没有了。

| 功能 | Sotty 现状（A） | A 下怎么做 | B 下怎么做 | 评级 |
|---|---|---|---|---|
| 多窗口 | 【事实】只建一个窗口（`app.rs:2734`） | winit 支持多窗口，app 层自己管 | NSWindowController，一窗一个 | 不变 |
| 原生 tab | 【事实】关了自动 tabbing（`app.rs:2733`），tab 栏自己画 | winit 有 tabbing identifier API；原生 tab 是一个 tab 一个 NSWindow，和现在的 tab 模型冲突 | NSWindow tabbing（Ghostty 要用 ObjC 异常保护 `addTabbedWindow`） | 不变（这是产品决定，不是外壳决定） |
| 窗口恢复 | 没有 | 自己存会话文件，启动时重建。NSWindowRestoration 要求在 AppKit 回调里同步造窗口，但 winit 只能在 `ActiveEventLoop` 上建窗口，【推断】接不上 | `NSWindowRestoration` + Codable 状态（Ghostty） | 变好 |
| 全屏 | 【事实】`Fullscreen::Borderless`，winit 走原生 `toggleFullScreen:` | 原生全屏；非原生全屏用 winit 的 simple fullscreen，或者自己改 presentationOptions。winit 的全屏 issue 不少 | `FullscreenStyle`，原生和非原生多种变体（Ghostty） | 不变（B 边角更可控） |
| 分屏（pane） | Sotty 自己排版、自己画 | 不涉及外壳 | Ghostty 用 SwiftUI 的 SplitTree，每个 pane 一个 NSView | 不变 |
| macOS Split View（窗口平铺） | 原生全屏自带 | 同左 | 同左 | 不变 |
| Services | 【事实】`view.rs` 的子类已实现发送选区，但还没接进 app | 子类加方法；提供方用 `NSApp.servicesProvider` | 同样的 AppKit API | 不变 |
| 无障碍 | 【事实】`view.rs` 有最低限度的 role、value、selected text | 子类加方法 | 同样的 NSAccessibility 方法（Ghostty 的屏幕内容缓存 500 ms） | 不变 |
| 拖放 | winit 只给文件路径（`DroppedFile`），Sotty 没处理 | 子类加 `registerForDraggedTypes` 和 NSDraggingDestination 方法，就能接收文字 | 同样的 API | 不变 |
| Secure Keyboard Entry | 没有 | `EnableSecureEventInput` 是 C 函数，Rust 直接调；失活和激活时成对开关 | 同样的 C 函数 | 不变 |
| Quick Look / 查词 | 没有 | `showDefinitionForAttributedString:atPoint:` 可以在 winit 的 view 上调；`quickLookWithEvent:` 和 force touch 在子类里加 | 同样的 API | 不变 |
| ⌘, 设置 | 没有 | sotty-f6 已定：Swift 写设置窗口，用 sotty-platform 的 Rust 函数打开，经 Rust 回调读写配置 | 同上 | 不变 |
| 菜单 | 【事实】`menu.rs`，Rust 构建 NSMenu | 保持；或者按 `swift-rewrite.md` 把内部实现换成 Swift | xib 或 Swift | 不变（换到 B 时 `menu.rs` 要重写） |
| Dock | 【事实】角标、跳动（`dock.rs`） | Dock 菜单和 reopen 用 `class_addMethod` 加到 winit 的 delegate（和 `terminate.rs` 一样） | AppDelegate 方法 | 不变 |
| 退出确认 | 【事实】`terminate.rs` 往 winit 的 delegate 加 `applicationShouldTerminate:` | 已完成 | AppDelegate 方法；关机或注销时直接退出（Ghostty 读 Apple Event 的 `why?`） | 要重写（量小） |
| 通知 | 没有 | `UNUserNotificationCenter` 有 ObjC API，objc2 能调；要求是 bundle 里的 app | 同样的 API | 不变 |
| AppleScript | 没有 | sdef + `NSScriptCommand` 子类，objc2 的 `define_class!` 能写，但很繁琐 | Ghostty 约 1.6k 行 Swift | 变好 |
| 快捷指令（App Intents） | 没有 | 【推断】App Intents 只有 Swift API，元数据在编译期由 Xcode 工具链提取。A 下要另外链接一个 Swift 模块。【待验证】在非 Xcode 的构建里能不能提取元数据 | 直接写（Ghostty 约 1.2k 行） | 变好 |
| URL scheme / 打开文件 | 没有 | winit 0.30 没有 open-URL / openFiles 事件，替换它的 delegate 会 panic（#4458、#4260）。【推断】用 `class_addMethod` 往 winit 的 delegate 加 `application:openURLs:`，而且要在 `finishLaunching` 之前加，才能接住启动时打开的文件 | AppDelegate 方法 | 不变 |
| 输入法 | 【实测】有丢字（§1.4） | 子类修 insertText（1–2 天），或 A+ 第 2 级自己实现 NSTextInputClient | 自己实现 NSTextInputClient | 变好（但 A+ 也能做到同样效果） |
| 帧调度（display link） | 没有 | Rust 用 `NSView.displayLink` 或 CVDisplayLink | 同样的 API | 不变 |
| 以后 Windows/Linux 外壳 | winit 三个平台通用，app 层代码共用 | 不变 | macOS 外壳是 Swift，Windows 和 Linux 要各写一个（Ghostty 在 Linux 上用 GTK，还没有 Windows） | 会失去（共用外壳） |

## 3. 建议

### 3.1 v1 用 A+

**理由**：

- 性能没有差别（§1）；
- 功能表里只有窗口恢复、AppleScript、App Intents 三项是 B 明显更好，都不是 v1 必需的；
- B 需要重写外壳，并且失去跨平台共用。

**A+ 分两级**：

1. **第 1 级（现在）**：
   - 修 §1.4 的 insertText（子类覆盖两个方法），顺带把 `extend_view` 接进 sotty-app，这样 Services 和无障碍也生效；
   - 补上 `view.rs` 的进程内测试。
2. **第 2 级（需要时再做）**：在 winit 的窗口里放 Sotty 自己的 NSView，作为 first responder，自己实现 NSTextInputClient 和键盘翻译，winit 只负责 run loop 和窗口。
   - 触发条件：第 1 级修不住输入法问题（比如 #3814 标点顺序、韩文），或者 winit 升级把子类补丁弄坏。
   - 这样做相当于 B 的 view 层，但用 Rust 写，也不碰 AppDelegate。

### 3.2 B 的哪些好处在 A 下能拿到

| B 的好处 | A 下能否拿到 | 做法 |
|---|---|---|
| 正确的输入法 | 能 | 第 1 级子类修补，或第 2 级自己的 NSTextInputClient |
| display link 帧调度 | 能 | Rust 调 `NSView.displayLink` 或 CVDisplayLink（Ghostty 本身也是在 core 里做的） |
| live resize 同步 | 已经有 | 现状和 Ghostty 是同一套做法 |
| Services、无障碍、拖放、Quick Look | 能 | 子类加方法 |
| Dock 菜单、reopen、openURLs、退出确认 | 能 | 往 winit 的 delegate `class_addMethod` |
| 通知、Secure Input | 能 | C 或 ObjC API |
| Settings 等 AppKit/SwiftUI 窗口 | 能 | Swift 静态库加 C ABI（`swift-rewrite.md` 的方案，等 sotty-e2 的 FFI 数据） |
| App Intents | 部分 | 要链接 Swift 模块，元数据提取【待验证】 |
| 原生窗口恢复 | 难 | 改用自存会话 |

### 3.3 工作量（【推断】，按一个熟悉代码的人算）

| 项目 | 估计 | 依据 |
|---|---|---|
| 第 1 级输入法修补 + 接上 `extend_view` + 测试 | 1–2 天 | 实验里修法本身约 60 行 |
| display link 帧调度（render + app 的 Wakeup） | 3–5 天，包括安静窗口的测量 | — |
| A+ 第 2 级：自己的 NSView + NSTextInputClient + 键盘翻译（Rust） | 1.5–3 周 | Ghostty 对应部分约 2k 行 Swift，其中一半是键码表 |
| B 达到现在的功能水平 | 4–8 周 | 见下 |
| 以后 Windows/Linux 外壳（B 的额外成本） | 每个平台数周 | winit 外壳可以直接共用 |

B 达到现在功能水平所需的工作：

- 把 Rust 核心从 `ApplicationHandler` 改成供 Swift 调用的 tick/事件 C API；
- AppDelegate、窗口和 view；
- 重做 winit 现在替我们做的事：鼠标、光标、缩放因子、遮挡、焦点、修饰键；
- 把 `menu`、`dialog`、`terminate`、`window`、`view` 改到 Swift；
- 构建和签名流程。

参照：Ghostty 的 `macos/Sources` 有 33.8k 行，但功能比 Sotty 现在多得多。

## 4. 安静窗口要测的（计划）

前提：sotty-f6 宣布安静窗口，其他会话都停下，接交流电和用电池各测一遍。

1. **按键分发复测**：
   - 命令：`cargo run --release --offline` 于 `experiments/app-shell-keylat`，`ROUNDS=10`；
   - 目的：确认 §1.1 的差距，现在的数是在负载约 14 时测的。
2. **帧调度 A/B**，在 render-bench 里离屏测：
   - 对比 `desired_maximum_frame_latency` 取 1 和 2；
   - 对比 Fifo 直接 present 和 display link 节拍；
   - 场景是"持续输出 + 每 50 ms 一个按键"，测 handler → present 返回的 p50/p99，以及主线程在 `get_current_texture` 里阻塞的时间。
3. **端到端**：
   - 在 sotty-app 里打点：handle_key 时刻，以及 drawable 的 `presentedTime`（经 `addPresentedHandler`；wgpu 暴露不暴露这个，【待验证】）。
   - 不用合成的系统按键，由用户手动打字采样。
4. **启动**：
   - 写一个最小 winit 外壳和一个最小 Swift AppDelegate 外壳，都用隐藏窗口；
   - 测进程启动到 `applicationDidFinishLaunching` 和到第一帧，各冷启动 10 次。
5. **内存**：同样两个外壳，测稳定后的 `phys_footprint`；Swift 外壳加测一个带 SwiftUI 视图的版本。
6. **手动（交给用户，要显示窗口）**：
   - 拖动改窗口大小，看是否卡顿、拉伸；
   - 拼音输入法下打 "。"、用鼠标点候选词后接着打字、字符检视器插入 emoji、听写。用来确认 §1.4 的推断，以及修补后的效果。
