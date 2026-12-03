# 哪些代码值得用 Swift 重写

> 2026-10-21，基于 main e190ea55。只读调研，没有改代码，也没有跑基准。
> 标注：【事实】读代码或文档得到；【推断】判断，没验证；【待验证】要等 sotty-e2 的 Swift 桥（build.rs 编静态库，`@_cdecl` + C ABI）的实测结果。

## 0. 结论

- 【事实】整个 workspace 只有两个 crate 调 Apple 框架（Objective-C / CoreText 这一类）：
  - sotty-platform（AppKit，约 1260 行）；
  - sotty-render（CoreText、CoreGraphics、QuartzCore，约 2090 行，其中约四成是测试）。
  - 其余 crate 用到的都是 POSIX/libc，或者 libproc、sysctl 这类 Darwin 的 C 函数，Swift 帮不上忙。
- 建议改成 Swift 的：sotty-platform 里**弹窗（dialog）、右键菜单（popup）、菜单栏（menu）、Dock**，以及标题栏里**不依赖 winit 类的部分**。
  - 做法：sotty-platform 的 Rust 公开 API 保持不变，Swift 只作为它的内部实现，所以 sotty-app 不用改。
  - 收益在于 AppKit 的写法更顺：
    - 不用再拿 `define_class!` 和 block2 拼目标对象和回调；
    - 可以和 Settings 共用一套 Swift 代码和构建；
    - unsafe 块数能省的不多（§3.4）。
- 建议留在 Rust 的：
  - render 的 CoreText 字体后端、UI 文字、Metal layer；
  - PTY、进程探测、IPC、CLI、导入、录制器。
- 不确定的：给 winit 的类打补丁的那几处：
  - `terminate.rs` 往 winit 的 delegate 加方法；
  - `view.rs` 给 winit 的 view 做运行时子类；
  - `window.rs` 的 `keep_window_still_on_drag`。

  它们该不该改，取决于另一个问题：**NSApplication 和 run loop 继续归 winit，还是改成 Swift 的 AppDelegate 托管 Rust 核心**（Ghostty、Otty 的做法）。这是架构决定，归 orchestrator 和用户（§4.3）。

## 1. 方法

- 用 grep 找出所有引用 objc2、objc2-\*、core-foundation、CoreText/CoreGraphics/QuartzCore、`extern "C"`、`#[link]`、`libc::` 的文件，逐个读。
- unsafe 的计法：数 `unsafe {` 块和 `unsafe fn` / `unsafe impl`，不算注释；`define_class!` 里的 `#[unsafe(method…)]` 属性单独说明。
- "调用频率"指运行时走到这段代码有多频繁。依据是调用点：
  - 每格、每帧、每次按键算热路径；
  - 每次事件循环迭代（`about_to_wait`）算温；
  - 用户操作、启动时一次算冷。
- 负责人沿用现在的分工：
  - sotty-platform、sotty-import 归 sotty-e2；
  - sotty-app、sotty-term、sotty-agents、sotty-ipc、sotty-cli 归 sotty-99；
  - sotty-render 归 sotty-b1；
  - sotty-vt-difftest 归 sotty-7e；
  - sotty-rec 归 orchestrator。

## 2. 盘点

### 2.1 sotty-platform（AppKit，归 sotty-e2）

【事实】依赖（只在 macOS 下）：objc2 0.6.5、objc2-app-kit 0.3.2、objc2-foundation 0.3.2、block2 0.6.2。

winit 0.30 自己用的是 objc2 0.5 那一套，两边不共享 objc2 类型，唯一的连接是 raw-window-handle 给出的 `ns_view` 裸指针。所有接收 `ns_view` 的函数都是 `unsafe fn`，不在主线程时直接返回。

| 文件 | 行数 | unsafe 块 / unsafe fn | 做什么 | 调用频率（调用点） | 回调进 Rust | 测试 |
|---|---|---|---|---|---|---|
| `macos/menu.rs` | 335 | 4 / 0，另有 3 个 `#[unsafe]` 属性 | 按 `MenuBarSpec` 建主菜单；`define_class!` 定义 `SottyMenuTarget`（ivar 里放两个 Rust 闭包）；标准 selector；NSText 为第一响应者时转发复制/粘贴 | 启动时安装一次（`app.rs:2743`）。`validateMenuItem:` 在**每次按 Cmd 组合键和打开菜单时**被调用，回调里读 `MenuState` 快照（每次 `about_to_wait` 同步一次） | 有：target-action `on_command(id, repeat)`、`is_enabled(id)` | `tests/macos_menu.rs`：进程内合成 NSEvent，走 AppKit 的快捷键匹配，不开窗口 |
| `macos/popup.rs` | 101 | 3 / 1 | 右键菜单；用 `performSelector:afterDelay:0` 推迟到下一轮 run loop 再弹（嵌套 run loop 不能开在 winit 回调里） | 用户右键时 | 有：选中的命令 | 无 |
| `macos/dialog.rs` | 167 | 4 / 3 | NSAlert：阻塞的 `confirm`、sheet 形式的 `confirm_sheet` / `notice` / `text_sheet`（block2 写完成回调） | 用户操作：关 tab、退出、危险粘贴、改名；配置出错、GPU 丢失时提示 | 有：`FnOnce(bool)` / `FnOnce(Option<String>)` | 无 |
| `macos/dock.rs` | 34 | 0 / 0 | Dock 角标、`requestUserAttention`、`isActive` | `about_to_wait` **每次迭代**都调 `app_is_active`；角标只在变化时设 | 无 | `tests/macos_dock.rs`（进程内，不开窗口） |
| `macos/terminate.rs` | 125 | 2 / 0，2 个 `extern "C-unwind"` | 用 `class_addMethod` 往 **winit 的 delegate 类**加 `applicationShouldTerminate:`，返回 `NSTerminateLater` 再回复 | 启动时装一次（`app.rs:460`）；系统发起退出（Dock 退出、注销）时回调 | 有：`Fn()` | `tests/macos_terminate.rs`：子进程里跑隐藏的 winit 事件循环 |
| `macos/view.rs` | 220 | 10 / 3，12 个 `extern "C-unwind"` | 在运行时给 **winit 的 `WinitView`** 建子类：Services、无障碍；`discard_marked_text`；`set_tooltip` | `extend_view` **sotty-app 还没用**（只在 example 里）；`discard_marked_text` 在取消输入法组合时调；`set_tooltip` 每次 `about_to_wait` 都会进来，但只在 tooltip 变化时才调 AppKit | 有：`ViewContent` trait 对象 | 只有手动跑的 `examples/view_extensions.rs`（会开真窗口） |
| `macos/window.rs` | 246 | 6 / 5，2 个 `extern "C-unwind"` | 标题栏度量（`contentLayoutRect`、红绿灯按钮位置）；标题栏拖动和双击；用 `class_addMethod` 给 winit 的 view 加 `mouseDownCanMoveWindow`；窗口背景色；读取双击设置 | `titlebar_metrics` 在**每次 `about_to_wait`** 时调（`app.rs:1950`）；拖动在鼠标按下时；其余在启动或换主题时 | 无 | `tests/macos_titlebar.rs`：自己建隐藏的 NSWindow 模仿 winit 的样式 |
| `macos/mod.rs` | 31 | 0 | `setAllowsAutomaticWindowTabbing(false)` | 启动时一次 | 无 | 无 |
| `macos/open.rs` | 107 | 0 | `/usr/bin/open -t`，不走 FFI | 用户操作 | — | 单元测试 |

合计约 1260 行，其中 FFI 代码约 1100 行。unsafe 块 29 个，unsafe fn 12 个，`extern "C-unwind"` 16 行。

### 2.2 sotty-render（CoreText / CoreGraphics / QuartzCore，归 sotty-b1）

| 文件 | 行数 | unsafe 块 / unsafe fn·impl | 做什么 | 调用频率 | 测试 |
|---|---|---|---|---|---|
| `font/coretext.rs` | 1540（测试约 650） | 41 / 3 | 网格字体后端（实现 `FontBackend` trait）。三部分：<br>• 选字：主字体、样式变体、回退列表、按 script 缓存的 `CTFontCreateForStringWithLanguage`、Nerd Font 探测（后台线程里调 `installed_families`）；<br>• 光栅化：`CGBitmapContext` + `CTFontDrawGlyphs`，蒙版和彩色两条路，合成粗体和斜体，Nerd 图标约束，纯黑 emoji 转蒙版；<br>• 度量 | **只在字形缓存未命中时调用**：主线程上每帧有同步预算（默认 1 ms），其余交给 2 个 worker 线程并发。稳态（缓存热）每帧调用 0 次。【实测，§3.6】冷字形每个 35–40 µs | 28 个单元测试，加 glyph、golden、offscreen 测试；改动都做过变异检查 |
| `font/ui_text.rs` | 466 | 31 / 0 | tab 栏、侧栏的比例字体：`CTLine` 排版、截断加省略号、回退，按字形光栅化 | UI 内容变化时（`UiCache` 的 key 变了）才排版；新字形才光栅化 | 4 个单元测试和 UI 测试 |
| `gpu/layer.rs` | 83 | 5 / 0 | 拿到 wgpu surface 背后的 `CAMetalLayer`：`contentsGravity` 贴左上角、colorspace 设为 sRGB、改尺寸时开 `presentsWithTransaction` | 每次 `surface.configure`，改尺寸开始和结束时 | 2 个单元测试（不开窗口） |
| `tests/idle.rs` | 111 | 1 | 测试里用 `clock_gettime` 量 CPU | 只在测试里 | — |

constraint.rs（Nerd 图标的约束，移植自 Ghostty）和 sprite/（程序化字形）是纯 Rust，不调 Apple 框架。

### 2.3 sotty-app（归 sotty-99）

【事实】sotty-app 没有引入 objc2。11 个 `unsafe` 块全是调用 sotty-platform 的 `unsafe fn`（先拿 `ns_view` 再传进去）。

- 输入法完全用 winit 的 `NSTextInputClient` 实现（`WindowEvent::Ime`），Sotty 自己没有输入法代码。
- 每次按键都经过 winit；AppKit 只在菜单快捷键那条路上看得到按键。
- winit 拥有 NSApplication 和 run loop（`main.rs:36-57`，`run_app`），默认菜单关掉，由 sotty-platform 生成。
- 窗口样式（透明标题栏、全尺寸内容区、隐藏标题）走 winit 的 macOS 扩展，不走 sotty-platform。
- config.rs / pane.rs 里的 `fcntl`、`gethostname` 是通用 Unix。

### 2.4 其余 crate：没有 Apple 框架

| crate / 文件 | 行数 | unsafe | 用到的系统接口 | 平台 | 频率 |
|---|---|---|---|---|---|
| sotty-term `pty/unix.rs` | 480 | 15 / 2 | `ioctl(TIOCSCTTY/TIOCSWINSZ)`、`getpwuid_r`、`tcgetpgrp`、`setsid`、`fcntl`（移植自 alacritty） | 通用 Unix | 每个 pane 建一次；改尺寸时；探测前台进程时。**读 PTY 走的是安全的 `File::read`，每次读不经过 FFI** |
| sotty-term `io.rs`、`lock_stats.rs` | 541、248 | 1、1 | `polling`（内部用 kqueue）；`clock_gettime`（只在 feature 打开时） | 跨平台 / Unix | 线程启动时一次 |
| sotty-agents `process.rs` | 455 | 10 | `proc_listpgrppids`、`proc_pidinfo`、`proc_listchildpids`、`proc_pidpath`、`sysctl(KERN_PROCARGS2)` | 只有 macOS（Linux 读 `/proc`，部分还是 TODO） | 后台线程，每个 pane 最多 1 次/秒 |
| sotty-agents `sessions_file.rs` | 209 | 4 | `open(O_NOFOLLOW…)`、`fcntl` | 通用 Unix | 同上 |
| sotty-ipc `server.rs` | 652 | 2 | `geteuid`、`flock` | 通用 Unix | 启动时 |
| sotty-cli `main.rs` | 343 | 5 | `getppid`、`proc_pidinfo`、`poll` | macOS，有 Linux 后备 | 每次 hook 调用跑一次 |
| sotty-import | 675 | 2 | `renamex_np`（Darwin，有后备）、`O_NONBLOCK` | Unix | CLI 跑一次 |
| sotty-rec `record.rs` | 808 | 24 / 2 | openpty、termios、sigaction、`select` | 通用 Unix | 开发工具，不进产品 |
| sotty-vt-difftest `ghostty.rs` | 968 | 23 / 1 | libghostty-vt 的 C API（bindgen 生成） | 跨平台 | 只在测试里 |

## 3. 逐项判断

### 3.1 判断依据

1. **热路径**：每格、每帧、每次按键都要过 FFI 的代码不搬，因为每次调用都要付跨 FFI 的开销。【待验证】`@_cdecl` 一次调用的开销，等 sotty-e2 的数字。
2. **要传的数据**：字符串、闭包回调、像素缓冲。数据越多，C ABI 两边要写的样板和要管理的生命周期就越多。
3. **测试能不能覆盖**：Swift 代码要能被 Rust 的 `cargo test` 走到，才能沿用现在的变异检查。
   - 【事实】我们的变异检查是脚本做文本替换，再跑 `cargo test`，和语言无关。
   - 【推断】只要 build.rs 对 Swift 源文件写了 `rerun-if-changed`，改 Swift 也会触发重编，变异检查照样能用。前提是测试从 Rust 那边调得到被改的 Swift 代码。
4. **跨平台**：Windows 和 Linux 要不要另写这一层。另写的话，Swift 只是这一层的 macOS 实现，不影响别的平台。
5. **能省掉什么**：unsafe 块、objc2 的样板（`define_class!`、`msg_send!`、block2、CFString/CFDictionary 的转换）。

### 3.2 sotty-render：全部留在 Rust

**`font/coretext.rs`：留在 Rust。** 理由：

- **它在首帧的关键路径上**。缓存热时一次也不调，但启动、换字号、换 scale、首次出现中文或 emoji 时，主线程在 1 ms 的同步预算里当场选字和光栅化，其余交给 worker 线程并发跑。
  - 改成 Swift 以后，每个字形要过两次 FFI：选字 `resolve` 一次、光栅化 `rasterize` 一次。
  - 光栅化还要把位图交回 Rust。可以让 Swift 直接画进 Rust 分配的缓冲区，避免拷贝，但缓冲区的所有权和尺寸协商又多了一层约定。
  - 【推断】一次调用的开销相对 35–40 µs 的光栅化本身可以忽略，所以性能不是主要理由；主要理由是下面几条。
- **句柄要跨边界**。
  - 选字的结果 `Resolved<Face>` 里装着 `CTFont`，在 Rust 这边被缓存（按 script 缓存、Nerd 字体、回退列表），跨线程交给 worker 再拿来光栅化。
  - 改成 Swift 后，`Face` 就成了不透明指针，要在边界上手动 retain/release。现在由 `CFRetained` 和 newtype 包装（sotty-render.md §3.4）管理的生命周期，就不再由编译器检查了。
  - 【推断】省掉 41 个 unsafe 块，会换来十几个"句柄生命周期全靠约定"的地方，更难查。
- **测试和变异检查**。
  - 28 个单元测试直接读 CoreText 的对象来断言，例如 `face_of` 取字体名、比较 Nerd 候选的排序、`heiti_bold_gap` 构造缺字的样式变体。
  - 搬到 Swift 后，这些测试要么也搬到 Swift（XCTest，`cargo test` 跑不到，变异检查断了），要么得在 C ABI 上开一批只给测试用的接口。
  - 最近几次修复（纯黑 emoji 转蒙版、粗体字形、Nerd 图标约束）都靠这些测试做过变异检查。
- **跨平台没有影响**。`FontBackend` trait 已经把平台隔开，Linux 和 Windows 无论如何都要另写后端（sotty-render.md §3.5：cosmic-text+swash / DirectWrite），所以用 Swift 改写这一层不省事，也不添事。
- **能省的有限**。
  - 【推断】Swift 写 CoreText 会更顺：CFString 和 CFDictionary 自动桥接，不用写 `unsafe { kCT… }`。代码量大概能少三成左右。
  - 但光栅化里的像素逻辑（纯黑判断、constraint、合成粗体的描边量）和两边的 C ABI 层，大部分还得留着。

**`font/ui_text.rs`：留在 Rust。**

- 它复用 coretext.rs 的 `Face`、`load_font`、`PixelBox`，画出来的字形进同一个图集，搬出去就要把共享的那一部分也搬走。
- 调用频率低（UI 内容变化时才排版）。性能上没有问题，但也没有收益。
- 【推断】如果以后 tab 栏和侧栏改成原生 SwiftUI，这个文件是**删掉**，不是改写。现在定的是混合模式（tab 栏用 wgpu 自绘），所以保留。

**`gpu/layer.rs`：留在 Rust。**

- 只有 83 行，3 个属性。layer 是 wgpu 内部的对象，要经 `surface.as_hal` 拿到，和 wgpu 的 configure、present 时机绑在一起。
- 搬到 Swift 还得把 layer 指针传过去，边界比代码本身还多。

### 3.3 sotty-platform：大部分适合 Swift，winit 补丁先不动

| 文件 | 结论 | 理由 |
|---|---|---|
| `dialog.rs` | **改成 Swift** | 都是用户操作，频率极低。数据只有字符串加一个完成回调。<br>NSAlert、sheet、accessoryView 用 Swift 写最自然，block2 也用不着了。<br>Settings 已经是 SwiftUI，以后的确认框、错误提示和它放在一起，风格统一。<br>Windows/Linux 要另写。<br>现在没有自动测试。【推断】改写时可以补进程内测试（`NSAlert` 不 runModal、直接检查按钮和 keyEquivalent），比现在的覆盖更好 |
| `popup.rs` | **改成 Swift** | 用户操作；"推迟到下一轮 run loop 再弹"在 Swift 里用 `DispatchQueue.main.async` 一行就够。<br>它复用 menu.rs 的 target，所以要和 menu 一起搬 |
| `menu.rs` | **改成 Swift，排在弹窗之后** | 不在每帧的热路径上，但 `validateMenuItem:` 在**每次按 Cmd 组合键**时都会回调 Rust 的 `is_enabled`（读快照）。<br>【待验证】一次 Swift→Rust 回调的开销；【推断】只要不超过微秒级就不影响按键延迟。<br>`define_class!` 加 ivar 里放闭包，换成 Swift 类就简单多了。<br>`tests/macos_menu.rs` 是进程内合成 NSEvent、从 Rust 调的，不依赖实现语言，可以原样保留。这一项变异检查覆盖最好，改写风险也最可控 |
| `dock.rs` | **改成 Swift（顺手）** | 34 行，没有 unsafe。`app_is_active` 每次事件循环迭代都调，搬过去就是每次迭代多一次 FFI。【待验证】开销。<br>【推断】收益几乎为零，只是为了让 AppKit 代码集中在一处，可以排在最后，也可以不搬 |
| `window.rs` | **拆开**：标题栏度量、拖动、双击、背景色、双击设置改成 Swift；`keep_window_still_on_drag` **先不动** | `titlebar_metrics` 每次 `about_to_wait` 都调，返回几个矩形，数据量小。<br>`keep_window_still_on_drag` 是给 winit 的 view 类 `class_addMethod`，和 winit 的实现绑在一起 |
| `terminate.rs` | **不确定**，跟着 §4.3 的决定走 | 往 **winit 的 delegate 类**动态加方法。Swift 也只能用 ObjC runtime 做同样的事，换语言不省事。<br>只有 AppDelegate 归 Swift 时，这件事才变得自然（直接实现 `applicationShouldTerminate:`） |
| `view.rs` | **不确定**，跟着 §4.3 的决定走 | 同上：运行时给 `WinitView` 建子类，加 Services 和无障碍。<br>sotty-app 还没接 `extend_view`。如果以后 NSView 由 Swift 拥有，这些方法连同输入法都会搬过去。<br>那是"谁拥有 NSView 和 `NSTextInputClient`"的问题，比换语言大得多 |
| `mod.rs`、`open.rs` | 留着 | 一行 AppKit 调用、一个 `Command`，不值得 |

### 3.4 unsafe 和样板能省多少

【事实】sotty-platform 的 `src/macos/` 现在有 29 个 unsafe 块、12 个 unsafe fn，`define_class!` 里还有一批 `#[unsafe(method)]`。

【推断】按 §3.3 搬走 dialog、popup、menu、dock，再加 window 的大部分以后：

- sotty-platform 的 Rust 这边，留下的 terminate、view、`keep_window_still_on_drag` 还有约 18 个 unsafe（块和 fn 合计；现在是 41 个）；
- 再加一个 `unsafe extern "C"` 声明块，以及每个桥接调用点上的 `unsafe {}`，估计 15–20 个，合计大约 35 个，比现在只少一点。
- 回调方向（Swift 调 Rust）还要有 `extern "C" fn` 的跳板，加上 `*mut c_void` 上下文的装箱和释放，这部分的安全性全靠约定。

所以 **unsafe 的净减少有限**，真正省掉的是 objc2 的样板，以及"手写 ObjC 类、block、type encoding"这类最难写对的代码。sotty-platform 的公开 API 本来就全是 `unsafe fn`（接收 `ns_view` 裸指针），这一点不会变。

### 3.5 其余 crate：全部留在 Rust

- PTY、进程探测、IPC、CLI、导入、录制器用的都是 POSIX，或者 libproc、sysctl 这类 C 函数。
- Swift 调这些 C 函数并不比 Rust 简单，而 Linux 要的就是同一份代码（PTY、IPC 已经是通用 Unix）。
- 唯一 macOS 专用的是 sotty-agents 和 sotty-cli 里的 libproc 调用。它们每个 pane 最多每秒跑一次，代码也短，搬过去没有收益。

## 4. 建议顺序和工作量

工作量都是【推断】，按一个开发者熟悉代码、桥接已经搭好来估，含测试和变异检查。

| 顺序 | 项 | 估计 | 前提 | 跨 crate 接口 |
|---|---|---|---|---|
| 0 | Settings（SwiftUI），sotty-e2 正在做最小验证 | — | — | **要定**：打开设置窗口的入口；读写配置的方式（Swift 直接读写 TOML，还是通过 Rust 回调）；配置改了怎么通知 sotty-app。归 orchestrator 定 |
| 1 | 桥接约定：Swift 静态库放在 sotty-platform 里；C ABI 头文件；Rust 闭包作为 `*mut c_void` 上下文加上释放函数；字符串用 UTF-8 指针加长度；只能在主线程调用的断言 | 0.5 天 | sotty-e2 的验证结果 | 无（sotty-platform 内部） |
| 2 | `dialog.rs` → Swift，补进程内测试 | 1 天 | 1 | 无：Rust 公开 API 不变 |
| 3 | `menu.rs` + `popup.rs` → Swift，`tests/macos_menu.rs` 原样保留 | 1.5–2 天 | 1；【待验证】回调开销 | 无 |
| 4 | `window.rs` 里不依赖 winit 的部分 + `dock.rs` | 0.5–1 天 | 1；【待验证】每次事件循环迭代多一次调用的开销 | 无 |
| 5 | 决定 §4.3 以后，再处理 `terminate.rs`、`view.rs`、`keep_window_still_on_drag` | 视决定而定 | §4.3 | 可能要改：见 §4.3 |

第 2–4 项都只改 sotty-platform 的内部实现。【推断】sotty-app 一行都不用改，所以没有要对齐的跨 crate 接口。唯一要新定的接口是 Settings 那一项。

### 4.1 不建议做的

- 把 render 的 CoreText、UI 文字、Metal layer 搬到 Swift（§3.2）。
- 把 PTY、进程探测、IPC 搬到 Swift（§3.5）。
- 为了"统一"把 `dock.rs`、`mod.rs` 这类几十行的文件单独排期：等它所在的文件搬时顺手做。

### 4.2 风险

- **构建**：
  - 要有 Xcode 命令行工具里的 swiftc，CI 和每个开发者的机器都得装；
  - build.rs 的增量重编（`rerun-if-changed`）必须列全 Swift 源文件，否则会出现"改了没生效"；
  - 【待验证】Swift 运行时用的是系统的 `/usr/lib/swift`（macOS 12 起自带，我们的最低版本是 14），应该不用打包。
- **线程**：AppKit 只能在主线程调。现在 Rust 这边用 `MainThreadMarker` 检查；搬到 Swift 后要在边界上保留同样的检查，否则从 worker 线程误调时只会在运行时出错。
- **两套 objc2**：【事实】现在 winit 用 objc2 0.5，sotty-platform 用 0.6。搬到 Swift 后，sotty-platform 不再需要 objc2，依赖反而更少。
- **许可**：Swift 代码是我们自己写的，不涉及第三方许可。如果参考 Ghostty 的 Swift 代码（MIT），照 AGENTS.md 处理；kitty 那类 GPL 代码不碰。

### 4.3 要先定的架构问题（归 orchestrator 和用户）

**NSApplication 和 run loop 归谁？**

- **A. 继续归 winit**（现状）：
  - Swift 只做 sotty-platform 的内部实现和 Settings 窗口，在 winit 的 NSApp 里开 NSWindow 或 NSHostingController。
  - terminate、view 这几处补丁继续留在 Rust（换成 Swift 也一样是 runtime hack）。
  - 改动最小，第 0–4 项都在这个前提下成立。
- **B. 改成 Swift 的 AppDelegate 托管 Rust 核心**（Ghostty、Otty、cmux 的做法）：
  - Swift 拥有 NSApplication、窗口、NSView 和输入法，Rust 提供终端、渲染（wgpu 画到 Swift 给的 layer 上）和 IPC。
  - terminate、view 的补丁会自然消失，输入法也会改由我们自己实现（现在用的是 winit 的）。
  - 代价【推断】：
    - sotty-app 的事件循环、窗口和输入处理要大改，是**周**级的工作；
    - Windows/Linux 的外壳要另写一套（ui-approaches.md §2.2 对 Otty 的分析也是这个结论）；
    - 现在由 winit 统一的键盘、鼠标、输入法处理，在 macOS 上会和别的平台分叉。

【推断】第一版建议选 A：在 A 下把 Settings 和 sotty-platform 的弹窗、菜单做好，桥接和构建的问题也都能先暴露出来；B 等真的碰到 winit 的限制（例如输入法、Services、无障碍）再评估。

详细的 A/B 对比（按键延迟实测、帧调度、输入法、功能对照表、工作量）见 `app-shell-architecture.md`，结论同样是 v1 选 A。

## 5. 待补的数字

- 【待验证】`@_cdecl` 函数从 Rust 调一次的开销，和 Swift 回调 Rust 一次的开销（用于 menu 的 `validateMenuItem:` 和 `about_to_wait` 里每次迭代的调用）。
- 【待验证】加上 Swift 静态库以后，干净构建和增量构建各多花多少时间，release 二进制增大多少。
- 【待验证】Swift 运行时是否完全用系统自带的（`otool -L` 看链接）。
