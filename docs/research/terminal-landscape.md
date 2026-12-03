# Sotty 终端内核技术选型调研

> 查证日期：**2026-10-19**。下文所有版本号、日期和许可证都来自当天查到的一手资料：GitHub 仓库与源码（通过 `gh api`）、crates.io API、官方 release notes 和维护者博客。每条结论后附来源链接。
>
> 标注约定：
> - **【事实】**：已在一手资料里查证。
> - **【推断】**：我根据事实做的判断，没有直接证据。
> - **【存疑】**：来源是二手资料、作者自测或条件不明，只能作参考。
>
> 目标：渲染性能最好，同时有跨平台潜力（先 macOS，之后 Windows/Linux），并且便于扩展 AI/agent 功能（之后深度适配 Claude Code CLI 和 Codex CLI）。

---

## 0. TL;DR

1. **libghostty-vt 是目前最强的"可嵌入 VT 内核"**。【事实】它有 C API 和 Zig API，MIT 许可，支持 macOS/Linux/Windows/WASM。它自带带脏行跟踪的 Render State、Kitty 键盘和 Kitty 图形协议、快照/格式化/搜索，并已实现 OSC 7501（agent 状态协议）。不足是**还没打任何版本 tag，头文件写明 API "definitely going to change"**。它**不含 GPU 渲染器**，渲染要自己写。
2. **Ghostty 自带的 Metal 渲染器目前没法正规复用**。【事实】`ghostty.h` 是"libghostty-internal"，注释说"唯一消费者是 macOS app"，只支持 macOS/iOS。cmux 走的就是这条路，用的是 fork 版 Ghostty。
3. **alacritty_terminal 稳定、Apache-2.0、生态成熟**（Zed 和 Warp 都基于它或它的 fork）。【事实】它不支持任何图形协议（kitty/sixel），键盘编码要自己实现，演进很慢。
4. **Rio 在 2026 年 7–9 月把自己拆成了 `rio-vt`、`librio`、`sugarloaf`、`libsugarloaf`**，是唯一一套"纯 Rust、内核和渲染器都可嵌入"的栈（MIT）。【事实】sugarloaf 在 macOS 默认走原生 Metal，Linux 走原生 Vulkan，Windows/WASM 走 wgpu。代价是 API 变化非常快，项目基本靠一个人维护。
5. **WezTerm 实质上停了正式发版**。【事实】最后一个正式 release 是 2024-02-03，仓库仍有提交。不建议当基础。
6. **Warp 在 2026-04-28 开源了客户端**。【事实】客户端是 AGPL-3.0，UI 框架 warpui 是 MIT。它的 block 模型和 `cli_agent` 模块（检测 Claude Code、Codex 等）很值得借鉴，但 AGPL 代码不能直接拷进闭源产品。
7. **目前没有可信、独立、同机同版本的横向性能测试**。各家数据要么是作者自测，要么已经过时（见 §8）。Sotty 必须自建基准。
8. **推荐**：**路线 A = Rust 宿主（winit + 自研 wgpu 渲染器，即现有脚手架）+ libghostty-vt 内核，并保留 alacritty_terminal 作为可替换后备**。**路线 B（备选）= Rust 宿主 + rio-vt + sugarloaf**。详见 §10。

---

## 1. libghostty / libghostty-vt（Ghostty 嵌入式内核，Zig）

### 1.1 发布状态
- **【事实】** Ghostty App 最新正式版是 **1.3.1（2026-03-13）**，1.3.0 发布于 2026-03-09。1.3.0 的 release notes 计划 1.4 在 2026 年 9 月发布，但截至 2026-10-19，官方 release notes 页面和 GitHub tag 都还只有 1.3.1。
  - 来源：[Release notes 索引](https://ghostty.org/docs/install/release-notes)，GitHub tags（`v1.3.1` 提交日期 2026-03-13）
- **【事实】** 1.3.0 release notes 的原话：libghostty 已经抽成独立 Zig 模块；C API 是 "work-in-progress"；"We aren't ready to tag a versioned release… We aren't sure yet when we'll tag the first libghostty releases"；libghostty 以后会有独立于 App 的版本号和发布节奏。
  - 来源：[Ghostty 1.3.0 release notes](https://ghostty.org/docs/install/release-notes/1-3-0)
- **【事实】** README 的 Roadmap 第 5 项"Cross-platform libghostty for Embeddable Terminals"已标 ✅。README 原话："`libghostty-vt` is already available and usable today for Zig and C and is compatible for macOS, Linux, Windows, and WebAssembly… the API signatures are still in flux… We haven't tagged libghostty with a version yet"。
  - 来源：[ghostty README](https://github.com/ghostty-org/ghostty)（2026-10-19 读取）
- **【事实】** C 头文件 `include/ghostty/vt.h` 开头写着："WARNING: This is an incomplete, work-in-progress API. It is not yet stable and is definitely going to change."
  - 来源：[`include/ghostty/vt.h`](https://github.com/ghostty-org/ghostty/blob/main/include/ghostty/vt.h)；Doxygen 文档：[libghostty.tip.ghostty.org](https://libghostty.tip.ghostty.org/)
- **【事实】** 背景时间线：2025-09-22 Mitchell 发布《Libghostty Is Coming》，当时只有 Zig API，C API "very shortly"，首批平台是 macOS 和 Linux。2026-03 起，Windows 进入 CI：完整单测在 Windows CI 上运行，CMake 可以在 Windows 上构建静态库。
  - 来源：[Libghostty Is Coming](https://mitchellh.com/writing/libghostty-is-coming)；[Mitchell 的 X 帖（2026-03）](https://x.com/mitchellh/status/2036169542762897685)【存疑：X 无法直接抓取，内容来自搜索摘要】

### 1.2 C API 覆盖面（2026-10-19 main 分支）
**【事实】** `include/ghostty/vt/` 下有这些头文件：`terminal.h render.h screen.h grid_ref.h grid_ref_tracked.h formatter.h snapshot.h search.h selection.h osc.h sgr.h key.h mouse.h focus.h paste.h kitty_graphics.h modes.h color.h color_scheme.h device.h size_report.h unicode.h allocator.h io.h sys.h wasm.h build_info.h`。

`vt.h` 列出的 API 分组：
- **Terminal**：完整终端状态。
- **Render State**：给自定义渲染器用的增量渲染状态。
- **Formatter**：把终端内容导出为纯文本、VT 序列或 HTML。
- **Terminal Snapshot**：编码终端状态，并支持增量恢复。
- **Search**：可搜索 scrollback。
- **OSC/SGR Parser**、**Paste**（含不安全粘贴确认）、**Key/Mouse/Focus Encoding**（含 Kitty 键盘协议）、**Kitty Graphics**（需要宿主注入 PNG 解码回调）。

`render.h` 的设计要点（【事实】，摘自头文件注释）：
- 只在 `update` 调用期间需要访问 terminal，所以 IO 线程和渲染线程可以分开。
- 支持**两阶段更新**：`begin_update` 要持锁，`end_update` 只用 render state 自己的内存。这样可以缩短持锁时间。
- **两层脏标记**：全局层（clean / partial / full）和逐行层。
- 内建对 DEC 2026 同步输出（"Render Holds"）的处理。

**对 Sotty 的意义**【推断】：Formatter、Snapshot、Search 正好对应 agent 会话管理的需求，包括导出会话文本或 HTML、会话持久化与恢复、全文检索。用 alacritty_terminal 的话，这些都得自己写。

### 1.3 VT 解析和渲染能否分开嵌入
- **【事实】** libghostty-vt **只做**解析、状态和输入编码，**不含**绘制和窗口代码，渲染器由宿主提供（见 [Ghostling README](https://github.com/ghostty-org/ghostling)）。
- **【事实】** GPU 渲染库（"给一个 OpenGL/Metal surface，其余交给 libghostty"）在 2025-09 的博客里还属于"未来计划"。截至今天，Doxygen 首页和 README 都**没有**渲染库的任何发布信息。
- **【事实】** `include/ghostty.h` 的注释说："Ghostty's internal embedder API, a.k.a. 'libghostty-internal'. The only consumer of this API is the macOS app… not designed for external use… External embedders should instead use `libghostty-vt`." 头文件里的平台枚举只有 `GHOSTTY_PLATFORM_MACOS` 和 `GHOSTTY_PLATFORM_IOS`，表面传入的是 `nsview` 或 `uiview`。
  - 来源：[`include/ghostty.h`](https://github.com/ghostty-org/ghostty/blob/main/include/ghostty.h)
- **结论**：解析和渲染**可以分开**。现在能正规嵌入的只有 VT 部分。想用 Ghostty 的渲染器，只能走 macOS 专属的内部 API，没有稳定性承诺。

### 1.4 Ghostty 渲染架构（参考价值）
- **【事实】** `src/renderer/` 下有 `Metal.zig`、`OpenGL.zig`、`generic.zig`（两个后端共用的逻辑）、`Thread.zig`（独立渲染线程）、`DisplayLink.zig`、`cell.zig`、`image.zig`、`shadertoy.zig`。OpenGL 后端要求 **OpenGL 4.3**（`MIN_VERSION_MAJOR = 4`、`MIN_VERSION_MINOR = 3`）。`src/font/` 下有 `Atlas.zig`（字形图集）、`SharedGrid.zig`（多个 surface 共享字形网格）和 `shaper/`。
- **【事实】** 1.3.0 重构了渲染器：持有终端锁的时间降到原来的 1/2 到 1/5，"In most frames, the renderer doesn't hold the lock at all"（得益于脏跟踪），Metal 和 OpenGL 都受益。
- **【事实】** Mitchell 在讨论区说过，Ghostty 针对"少量不同样式、滚动纯文本"做了优化。屏幕上不同样式超过约 64 种时会"thrash"。它默认不开 vsync。
  - 来源：[Discussion #4837 "Let's talk about performance"](https://github.com/ghostty-org/ghostty/discussions/4837)

### 1.5 平台支持
- **【事实】** libghostty-vt 支持 macOS、Linux、Windows、WASM（README）。GitHub nightly 发布页提供 `ghostty-vt.wasm` 和 `ghostty-vt-small.wasm`。
- **【事实】** **Ghostty App 本身仍不支持 Windows**。1.3.0 release notes 的原话是 "Windows support… is still not planned"，但仍在长期路线图上，理由是先把 libghostty 做强。
- **【事实】** 已经有第三方在 Windows 上用 libghostty-vt：
  - [phantty](https://github.com/arya-s/phantty)：libghostty-vt 的 Windows 渲染器。
  - [Paneflow](https://paneflow.dev/blog/libghostty-windows)：Rust + GPUI，0.8.1（2026-07-21）在 Windows 上用 libghostty-vt 替换了 Alacritty 内核，静态链接 `ghostty-vt-static.lib`，用户机器上不需要 Zig。0.17.4 起所有平台都不再带 Alacritty。

### 1.6 谁在嵌入
- **【事实】** [awesome-libghostty](https://github.com/Uzaaft/awesome-libghostty) 收录了上百个项目，其中 AI/agent 方向特别多：cmux、Supacode、agterm、Calyx、Mux0（显示 Claude Code/OpenCode/Codex 状态）、PonyMux（管理和 fork Claude Code/Codex 会话）、moai-studio（**Rust + GPUI + libghostty-vt**）、taskers（Rust 外壳）等。
- **【事实】** **cmux**：GPL-3.0-or-later，Swift + AppKit，仅 macOS，2.8 万 star。它的 git submodule 指向 `manaflow-ai/ghostty`（**fork**），README 说"uses libghostty for terminal rendering"。
  - 【推断】结合 `ghostty.h` 的注释，cmux 用的是 macOS 专属的内部嵌入 API（GhosttyKit），并在 fork 里自己维护。
- **【事实】** Rust 绑定 [libghostty-rs](https://github.com/Uzaaft/libghostty-rs)（作者是 Ghostty 社区成员 Uzaaft）在 crates.io 上叫 `libghostty-vt`，最新 **0.2.2（2026-09-28）**，许可 MIT OR Apache-2.0，提供 `Terminal`、`RenderState`、`KeyEncoder`、`MouseEncoder` 等安全封装。**构建时 PATH 里要有 Zig 0.16.x**，默认按 `build.rs` 里钉住的 commit 拉取 Ghostty 源码。
- **【事实】** Mitchell 在 2026-07-29 宣布成立公司 **Superlogical**，首个产品是终端复用器，"plans to build on libghostty… same MIT-licensed components"。Ghostty 继续作为非营利项目运作。
  - 来源：[Superlogical](https://mitchellh.com/writing/superlogical)
  - 【推断】有商业公司依赖 libghostty，是它会持续投入的正面信号。但这家公司也可能成为 Sotty 的直接竞品。

### 1.7 与 AI agent 直接相关：OSC 7501
- **【事实】** 2026-10-06，Mitchell 发布了 **OSC 7501 Program Status Protocol**。程序通过 pty 上报 `idle / working / done / blocked(kind=permission|question|auth) / error / clear` 状态，支持分层任务 ID、进度和 base64 消息。**libghostty 已实现**。Claude Code、Codex、Terraform、Homebrew 都有 PoC，"每个不超过十几行"。
  - 来源：[A Terminal Protocol for Program Status (OSC 7501)](https://mitchellh.com/writing/program-status-osc7501)；规范：[superlogical.com/rex/docs/build/program-status](https://www.superlogical.com/rex/docs/build/program-status)
- **【事实】** Claude Code 官方文档写明：终端只要实现 OSC 7501，就能显示每个交互式会话是 working、等待用户还是 done，要求 **Claude Code v2.1.295+**。同一页还提到：Claude Code 默认只在 Ghostty、Kitty、iTerm2 里发桌面通知；Shift+Enter 依赖 Kitty 键盘协议；有同步输出检测（`CLAUDE_CODE_FORCE_SYNC_OUTPUT`）和 fullscreen 渲染模式。
  - 来源：[Claude Code: Configure your terminal](https://code.claude.com/docs/en/terminal-config)

### 1.8 授权
- **【事实】** Ghostty 是 MIT（GitHub API `license: MIT`），libghostty-rs 是 MIT OR Apache-2.0，Ghostling 是 MIT。

### 1.9 风险
- **【事实】** API 未冻结、没有版本 tag，头文件明确说会做破坏性修改。
- **【事实】** 2026-04-28 Mitchell 宣布 **Ghostty 将离开 GitHub**，新托管平台还没公布，GitHub 上会保留只读镜像。截至 2026-10-19，GitHub 仓库仍在接收提交。
  - 来源：[Ghostty Is Leaving GitHub](https://mitchellh.com/writing/ghostty-leaving-github)
  - 【推断】依赖路径和 CI 拉取地址将来可能要改，影响可控。
- **【事实】** 构建链路要引入 Zig 工具链，版本被钉住。
- **【推断】** Sotty 是 Rust 项目，要跨 FFI 边界。不过 Render State 的设计本来就是"一次加锁更新，之后只读快照"，FFI 开销集中在每帧一次 update 加行/格迭代上，可以接受。

---

## 2. alacritty_terminal（Rust crate，Zed 和 Warp 的根基）

- **版本和维护**【事实】：crates.io 最新 **0.26.0（2026-04-06）**，对应 Alacritty App **v0.17.0（2026-04-06）**，许可 Apache-2.0。仓库 2026-10-16 仍有提交，主干是 `0.26.1-dev`。发版节奏大约每年 1–2 次。
  - 来源：[crates.io alacritty_terminal](https://crates.io/crates/alacritty_terminal)，[alacritty_terminal CHANGELOG](https://github.com/alacritty/alacritty/blob/master/alacritty_terminal/CHANGELOG.md)
- **渲染架构**（Alacritty App 部分，不在 crate 里）【事实】：`alacritty/src/renderer/text/` 下有 `atlas.rs`、`glyph_cache.rs`、`glsl3.rs`、`gles2.rs`。也就是 OpenGL（GLSL3 或 GLES2 两套）加字形图集，上下文由 glutin（EGL/WGL/GLX）创建，字体用 crossfont。0.11.0 起向 Wayland/X 报告 surface damage。crate 内的 `term/mod.rs` 提供 `LineDamageBounds` 和 `TermDamageIterator`，宿主可以拿到行级 damage。
- **协议支持**【事实】：
  - Kitty 键盘协议：Alacritty 0.13.0 加入，0.15、0.16 持续修正。manpage 列出 `CSI ? u / = u / < u / > u`。注意：**alacritty_terminal 只负责跟踪键盘模式，按键编码在 App 的 `alacritty/src/input/keyboard.rs` 里**，嵌入方要自己实现编码。
  - 支持 DEC 2026 同步输出、OSC 8、OSC 52。
  - **不支持任何图形协议**：PR [#4763 "Support for graphics in the terminal"](https://github.com/alacritty/alacritty/pull/4763)（多年未合并）和 Issue [#910 "Add support for libsixel"](https://github.com/alacritty/alacritty/issues/910) 都还是 open。不支持连字。
  - Claude Code 文档说 Alacritty 0.16 及以后的 Shift+Enter 无需配置即可用。
- **跨平台**【事实】：crate 内置 Unix pty 和 Windows ConPTY（0.26.0 新增 Windows `escape_args`）。
- **性能**：见 §8。Kitty 官方基准里 alacritty 0.13.1 平均 54 MB/s，约为 kitty 0.33 的 40%，不过那是旧版本、kitty 自测。
- **可嵌入性**【事实】：纯 Rust，API 已用多年，Zed 和 Warp 都在生产中使用（Zed 用 fork `zed-industries/alacritty` 并钉住 rev）。Sotty 现在的 `sotty-term` 已经依赖 `alacritty_terminal = "0.26.0"`。
- **风险**【推断】：图形协议基本不会进上游，要自己在 fork 里加。格子模型不保存字素簇以外的富信息。和 libghostty-vt 相比，少了 Formatter、Snapshot 和输入编码，这些都要自己补。

---

## 3. Rio terminal（Rust，sugarloaf 渲染库）

- **维护和版本**【事实】：MIT，7.6k star。2026-07 到 09 月几乎每周发一个 0.5.x，最新 **v0.5.28（2026-09-17）**，仓库 2026-10-18 仍有提交。
  - 来源：[raphamorim/rio](https://github.com/raphamorim/rio)，[Rio changelog](https://rioterm.com/changelog)
- **2026 年的架构拆分**【事实】：
  - **`rio-vt`**（crates.io 0.5.28，MIT）：VT 状态机、解析器、带 scrollback 的 grid、选区、搜索，**不依赖任何渲染、GPU 或字体库**。0.5.0（2026-07-27）起包含 sixel、Kitty 和 iTerm2 图像协议，0.5.9 起暴露 kitty 键盘 flags。
  - **`librio`**：rio-vt 的 C ABI，带"host-pulled render-state API with per-row dirty tracking"，以 `RioKit.xcframework` 形式发布（**不发 crates.io**）。0.5.20 起可编译到 WASM（npm 包 `rioterm`）。
  - **`sugarloaf`**（crates.io 0.5.28，MIT）：GPU 渲染器。它的 `Cargo.toml` 注释写明：**macOS 默认原生 Metal，Linux 默认原生 Vulkan（ash）**，wgpu 和 librashader 滤镜默认关闭，"the native Metal / Vulkan backends are preferred and skip the wgpu translation layer"。**Windows 和 WASM 需要启用 wgpu**。字体用 swash、skrifa、ttf-parser，Linux 上用 fontconfig。
  - **`libsugarloaf`**：sugarloaf 的 C ABI。宿主传入 `NSView`，sugarloaf 负责挂 `CAMetalLayer`、管理字形图集纹理、做 GPU 合成；**不负责塑形和光栅化**，这部分由宿主完成（macOS 上用 CoreText）。每帧把脏行写成 `#[repr(C)]` 的 POD cell 数组传进来，不需要 marshalling。
  - **Canario**：基于 librio 的实验性 macOS 前端，0.5.11（2026-08-05）起随版本发布。
- **跨平台**【事实】：macOS、Linux、Windows（0.5.27 起 Windows 默认走 wgpu，不再静默退回 CPU 光栅化）、WASM。
- **性能口碑**：只有作者自报的数据。0.5.26 在 macOS 上全屏 truecolor PTY 吞吐从约 340 fps 提到约 1900 fps；0.5.3 的 rio-vt 纯文本解析快了约 2.7 倍。【存疑】没有找到可信的第三方 vtebench 数据。
- **可嵌入性**【事实】：内核和渲染器都能当库用，全 Rust，MIT。
- **风险**【推断】：
  1. 版本变化极快（一个月十几个版本），API 不稳定。
  2. 维护高度集中在作者 Raphael Amorim 一人。
  3. sugarloaf 要求宿主自己塑形和光栅化，这块工作量不小。
  4. 用户规模远小于 Ghostty 和 Alacritty，VT 兼容性没经过同等规模的验证。

---

## 4. WezTerm（Rust，termwiz）

- **维护状态**【事实】：最后一个正式 release 是 **20240203-110809-5046fc22（2024-02-03）**，之后只有 nightly。仓库仍在活跃：2026-08 有 58 次提交，最近一次是 2026-10-10，几乎全由 Wez Furlong 提交。open issue 1927 个。社区 issue 里有人抱怨稳定版已经两年多没更新。
  - 来源：[wezterm/wezterm releases](https://github.com/wezterm/wezterm/releases)，[changelog](https://wezterm.org/changelog.html)
- **渲染**【事实】：`front_end` 选项有 `OpenGL`（默认）、`WebGpu`（Metal/Vulkan/DX12）和 `Software`。20240127 版曾把默认改成 WebGpu，第二天就退回了 OpenGL。
  - 来源：[front_end 文档](https://wezterm.org/config/lua/config/front_end.html)
- **可复用 crate**【事实】：
  - `termwiz` 0.23.3（2025-03-20，MIT）。
  - `portable-pty` 0.9.0（2025-02-11，MIT），Sotty 已经在用。
  - 核心终端模型 `wezterm-term` **没有发布到 crates.io**，只能用 git 依赖。
- **性能**【存疑】：在 kitty 自测和 vizenc 的 Wayland 测试里，WezTerm 吞吐和延迟都排在后面，但两份数据都是旧版本。
- **结论**【推断】：可以继续用 `portable-pty`，也可以参考它的 mux 和 SSH 设计，**不建议拿它当渲染或内核基础**。

---

## 5. Zed 的终端实现（gpui + alacritty_terminal）

- **【事实】** 内核：workspace 依赖 `alacritty_terminal = { git = "https://github.com/zed-industries/alacritty", rev = "4c1296…" }`，是 fork 并钉住 rev。`crates/terminal` 在 alacritty 之上封装了自己的 `Modes`、`Cell`、`TerminalBackendEvent`。最近的提交高度围绕 agent，比如 "acp_thread: Add authoritative terminal display updates"（2026-09-30）、"agent_ui: Make provider-owned terminals read-only"、"Release completed terminal PTY resources"。**没有发现迁移到 libghostty 的迹象。**
- **【事实】** 渲染：`terminal_view/src/terminal_element.rs` 把相邻同样式的格子合并成 `BatchedTextRun`，把背景色块合并成 `BackgroundRegion`（`merge_background_regions`），再通过 gpui 的 `paint_quad` 和文本系统绘制。gpui 各平台的后端：
  - macOS：`gpui_apple/metal_renderer.rs` + `metal_atlas.rs`，原生 Metal。
  - Linux：`gpui_wgpu`。
  - Windows：`gpui_windows`，Direct3D11 + DirectWrite + DirectComposition。
- **【事实】** 许可：`terminal` 和 `terminal_view` 是 **GPL-3.0-or-later**，`gpui` 是 Apache-2.0。crates.io 上的 gpui 停在 0.2.2（2025-10-22），远落后于主干。
- **可借鉴点**【推断】：
  1. 终端只是通用 GPU UI 框架里的一个 element，所以 agent 面板、diff 视图、终端可以放在同一套渲染树里，这正是 AI 终端需要的。
  2. 合并 run 和背景区块能显著减少 draw 调用。
  3. 把终端后端事件抽象出来，方便以后换内核。
  - 不足：走通用文本布局路径，每帧要做 run 级布局。全屏高频刷新时，上限【推断】低于 Ghostty 和 Kitty 这类专用格子渲染器。GPL 代码不能复制，只能参考思路。
- **旁证**【事实】：Paneflow 和 moai-studio 都是"GPUI + libghostty-vt"，说明这个组合在 Rust 生态里已经有人验证过。

---

## 6. Warp

- **开源状态**【事实】：**2026-04-28 开源客户端**，仓库 `warpdotdev/warp`，6.5 万 star。README 说 `warpui_core` 和 `warpui` 是 **MIT**，其余代码是 **AGPL-3.0**。服务端和 AI 云部分没有开源。
  - 来源：[Warp is now open-source](https://www.warp.dev/blog/warp-is-now-open-source)，[warpdotdev/warp](https://github.com/warpdotdev/warp)
- **架构**【事实】：
  - Rust，自研 UI 框架 warpui，与 Nathan Sobo 合作，受 Flutter 启发。
  - 只有矩形、图片、字形三种图元，新平台只需重写这三种图元，不到 250 行 shader。
  - 字形用图集缓存。
  - **grid 是从 Alacritty fork 来的**，`warp_terminal` crate 依赖 `vte`。
  - 来源：[How Warp Works（2021-07-12）](https://www.warp.dev/blog/how-warp-works)
- **当前代码**【事实】：
  - `warpui` 在 macOS 上走原生 Metal（`objc2-metal`、`CAMetalLayer`），另有 `experimental-wgpu-renderer` feature 和 `rendering/wgpu` 目录。
  - 平台目录有 `mac`、`linux`、`windows`、`wasm`、`headless`。
  - 非 macOS 平台依赖 wgpu、winit 和 Warp 自己 fork 的 cosmic-text。【推断】具体的平台和后端对应关系是从 Cargo target 段推出来的。
- **Block 模型实现**【事实】：
  - shell 引导脚本在 `app/assets/bundled/bootstrap/`，覆盖 bash、zsh、fish、pwsh；bash 借助 bash-preexec。
  - 在 precmd/preexec 钩子里，用 **DCS `ESC P $ d <JSON> ESC \`** 向终端发送 JSON 元数据。WSL 下改走 OSC 9278。
  - 另有私有序列：OSC 9277;A/B 包裹"generator output"，内容做 hex 编码；OSC 9279 用于 reset grid。
  - **每个 block 一个独立 grid**（2021 博客）。
- **AI/agent 参考**【事实】：`app/src/terminal/cli_agent.rs` 的注释写着 "detecting and working with CLI-based AI agents like Claude Code, Gemini CLI, Codex, Amp, Droid, OpenCode…"，还有 `cli_agent_sessions/`（含 `plugin_manager`）和 `conversation_restoration.rs`。
- **性能**【事实，2021 年数据】：4K 下持续 >144 fps，一周平均重绘 1.9 ms。
- **对 Sotty**【推断】：block 和 agent 检测的**设计思路**非常值得研究，但 AGPL 代码不能拷进闭源产品，只能阅读后重新实现（clean-room）。用私有 DCS 承载 JSON 的做法，可以和标准 OSC 133（FinalTerm 语义提示）并存。Sotty 可以优先用 OSC 133 + OSC 7501 这类开放协议，降低对 shell 注入脚本的依赖。

---

## 7. 其他

| 项目 | 渲染架构（已查证） | 平台 | 许可 / 状态（2026-10-19） | 对 Sotty 的价值 |
|---|---|---|---|---|
| **Kitty** | OpenGL core 上下文，经 GLFW 创建。字形缓存在显存；IO 线程和渲染分离；SIMD 解析；"每次更新只向 GPU 发送少量字节"。可调 `input_delay`/`repaint_delay`/`sync_to_monitor` | Linux、macOS（无原生 Windows【推断：官方文档只列这两个平台】） | **GPL-3.0**；v0.49.2（2026-10-01） | Kitty 图形和键盘协议的事实标准；代码因 GPL 不可复用 |
| **foot** | **CPU 渲染**（pixman），按窗口开渲染线程，damage 跟踪；server/daemon 模式 | **只支持 Wayland** | MIT；1.28.0（2026-09-02，Codeberg） | 证明"CPU + 精细 damage"在延迟上能赢 GPU 方案；跨平台价值为零 |
| **Windows Terminal AtlasEngine** | `src/renderer/atlas/`：`BackendD3D`（D3D11 + HLSL，`QuadInstance` 实例化绘制）和 `BackendD2D` 后备；DirectWrite 光栅化；`stb_rect_pack` 图集；内置方块字形 `BuiltinGlyphs` | 只支持 Windows | MIT；v1.26（2026-10-02） | **以后做 Windows 版时最好的参考实现**（D3D 实例化 + DWrite + 图集回收） |
| **xterm.js + WebGL** | 6.0.0（2025-12-22）**移除了 canvas 渲染器**，只剩 DOM 和 WebGL 两种 | Web/Electron | MIT | 是 Electron 方案的上限参考。Mitchell 称 libghostty WASM 在 IO、reflow、渲染上都明显快于 xterm.js【存疑：X 帖只看到摘要】。Rio WASM 自称纯文本解析和渲染约 3 倍于 xterm.js（作者自测）。Coder 的 [ghostty-web](https://github.com/coder/ghostty-web) 兼容 xterm.js API |
| **SwiftTerm** | Swift，AppKit/UIKit，有 Metal 渲染路径（v1.20 "Metal recovery code"） | macOS、iOS | MIT；v1.99.0（2026-10-08），2.0 是"major performance upgrade"，带破坏性 API 变更 | 纯 Swift 原生方案的选项；性能和生态不如 libghostty |

来源：
- [kitty performance](https://sw.kovidgoyal.net/kitty/performance/)
- [foot README](https://codeberg.org/dnkl/foot)，[foot benchmark.md](https://codeberg.org/dnkl/foot/src/branch/master/doc/benchmark.md)
- [microsoft/terminal atlas 源码](https://github.com/microsoft/terminal/tree/main/src/renderer/atlas)
- [xterm.js 6.0.0](https://github.com/xtermjs/xterm.js/releases/tag/6.0.0)
- [SwiftTerm releases](https://github.com/migueldeicaza/SwiftTerm/releases)

---

## 8. 公开性能数据汇总与可信度

| 数据 | 测试条件 | 结果摘要 | 可信度 |
|---|---|---|---|
| Mitchell X 帖（2026-07-06） | `time cat 150MB_ascii.txt`，机器不详 | Ghostty nightly 575 ms；Ghostty 1.3.2 1.5 s；Alacritty 1.2 s；Kitty 1.7 s。原话："more than 2x faster… directly in libghostty" | 【存疑】作者自测，条件不全；"1.3.2"在官方 release notes 里查不到 |
| Ghostty 1.3.0 release notes | 回放约 4 GB 公开 asciinema 录像 | 从"数分钟"降到"数十秒"；渲染持锁时间降到 1/2–1/5 | 【事实】官方数据，但只和自己的旧版比 |
| [Kitty 官方基准](https://sw.kovidgoyal.net/kitty/performance/) | `kitten __benchmark__`，Ryzen 7 PRO 5850U，X11，**默认不渲染** | kitty 0.33 平均 134.6 MB/s；alacritty 0.13.1 54.1；wezterm 20230712 48.5 | 【存疑】自测、版本老、不含 Ghostty、只测解析 |
| [foot vtebench](https://codeberg.org/dnkl/foot/src/branch/master/doc/benchmark.md) | 2022-05-12，i9-9900 + RX 5500XT | foot 在 dense cells 等项明显快于 Alacritty 0.10.1 | 【存疑】2022 年的版本，已过时 |
| [vizenc/terminal-benchmark](https://github.com/vizenc/terminal-benchmark) | 2024-12，ThinkPad T430 核显，Hyprland；延迟用 is-it-snappy 高速摄像测量 | 输入延迟：foot 15.0 / alacritty 16.7 / kitty 18.3 / wezterm 30.8 / ghostty 38.3 ms；DOOM-fire：kitty 273 fps 最高 | 【存疑】方法可信（物理测量），但硬件很老，Ghostty 是 1.0 时代的版本 |
| [Ghostty Discussion #4837](https://github.com/ghostty-org/ghostty/discussions/4837) | 2026-01-21，typometer，Debian，Ghostty 1.2.3 | Ghostty 平均约 24 ms、最大约 41 ms；Zutty 约 7/11 ms。**Mitchell 承认从没可靠测量或优化过输入延迟** | 【事实】维护者表态；数据来自单个用户 |
| Rio changelog | 作者自测，macOS | 0.5.26 全屏 truecolor PTY 从约 340 fps 到约 1900 fps；Kitty APC 载荷 481 MiB/s 到 29 GiB/s | 【存疑】作者自测 |
| Warp 博客（2021） | 4K 屏 | 持续 >144 fps；平均重绘 1.9 ms | 【存疑】年代久远 |
| 各类"2026 最佳终端"评测站（dev.to、devtoolreviews 等） | 方法不明 | 数字互相矛盾 | **不采用** |

**解读**【推断】：
1. **吞吐方面**，Ghostty（libghostty-vt）在 2026 年下半年大概率是第一梯队，甚至是第一。这一点和 Sotty 的选择最相关，因为 VT 解析吞吐由内核决定，和渲染器无关。
2. **输入延迟**主要由渲染调度决定：vsync 策略、输入到下一帧的路径、合成器。这部分由**宿主渲染器**负责。Ghostty App 在这项上不突出，但 Sotty 只用它的 VT 内核，延迟由 Sotty 自己的渲染循环决定。
3. **AI agent 场景的主要负载**是 Claude Code、Codex 这类 TUI 在同步输出模式下做全屏或大块重绘，外加长 scrollback。这里要关注：同步输出处理、脏行粒度、每帧持锁时间、大 scrollback 的内存（Ghostty 有空闲时的 scrollback 压缩 API）。
4. **Sotty 必须自建基准**：vtebench、`kitten __benchmark__`、asciinema 回放（**录一批真实的 Claude Code/Codex 会话**）、Typometer 或 is-it-snappy 测输入延迟、DOOM-fire 测 fps。在同一台机器上对比 Ghostty、Alacritty、Kitty 和 Sotty。

---

## 9. 总对比表

| 维度 | libghostty-vt | alacritty_terminal | Rio（rio-vt + sugarloaf） | WezTerm crates | Zed（gpui + alacritty） | Warp | Ghostty 内部 API（cmux 路线） |
|---|---|---|---|---|---|---|---|
| 提供什么 | VT 内核、输入编码、渲染状态、快照/格式化/搜索 | VT 内核、pty | VT 内核、pty、**GPU 渲染器** | pty、termwiz（内核未发布） | 编辑器整体 | 产品整体 | 内核 + **Metal 渲染器** + 视图 |
| 语言 / 接入 | Zig → C ABI → Rust 绑定（需 Zig 0.16） | 纯 Rust | 纯 Rust（另有 C ABI） | 纯 Rust | Rust | Rust | Zig → C → Swift |
| GPU 渲染 | 无（自带） | 无（App 用 OpenGL） | Metal / Vulkan / wgpu（Windows、WASM） | — | Metal / wgpu / D3D11 | Metal / wgpu | Metal（macOS 专属） |
| Kitty 键盘 | ✅ 含编码器 | 仅跟踪模式，编码自己写 | ✅ 暴露 flags | — | 自己实现 | — | ✅ |
| Kitty 图形 | ✅ | ❌ | ✅（另有 sixel、iTerm2） | — | ❌ | — | ✅ |
| OSC 7501 | ✅ 已实现 | ❌ | 未见 | ❌ | ❌ | 未见 | ✅ |
| Windows | ✅ 已有第三方生产使用 | ✅ ConPTY | ✅（wgpu） | ✅ | ✅ | ✅ | ❌ |
| API 稳定性 | ❌ 未打 tag、明确会破坏 | ✅ 成熟 | ⚠️ 迭代极快 | ⚠️ 停发版 | — | — | ❌ 内部 API |
| 许可 | MIT | Apache-2.0 | MIT | MIT | GPL-3 / Apache-2（gpui） | AGPL-3 / MIT（warpui） | MIT（cmux 自身是 GPL-3） |
| 社区和维护 | 极强（非营利 + 商业公司依赖） | 稳定但慢 | 主要靠单人 | 主要靠单人，放缓 | 公司 | 公司 | 极强 |

---

## 10. 结论与推荐

### 路线 A（推荐）：Rust 宿主 + 自研 GPU 渲染器 + **libghostty-vt** 内核，alacritty_terminal 作为可替换后备

**做法**【推断】：
1. 保留现有脚手架：`sotty-app`（winit）、`sotty-render`（wgpu 30 + cosmic-text 0.19 + etagere 图集）、`sotty-term`（portable-pty 0.9）。
2. 在 `sotty-term` 里先定义 `TerminalCore` trait，包含 `write_bytes`、`resize`、`snapshot_render_state() -> 脏行 + cells`、`encode_key/mouse`、`on_osc` 等方法。先实现 libghostty-vt 后端（通过 `libghostty-vt` crate 0.2.x 或自维护的 `-sys`，钉住 Ghostty commit），alacritty_terminal 0.26 作为后备实现。
3. 渲染器按"格子网格专用管线"来写：背景实例化 quad、字形实例化 quad 配 R8 加 RGBA 双图集、按脏行更新实例缓冲、DisplayLink/vsync 驱动、输入后立即触发一帧。架构上参考 Ghostty `generic.zig` 和 Windows Terminal `BackendD3D`。
4. 渲染后端先用 wgpu，并在接口上预留"原生 Metal 后端"的位置。

**理由**：
- 【事实】libghostty-vt 在可嵌入 VT 内核里功能最全：Kitty 键盘和图形、OSC 7501、快照、格式化、搜索、两阶段 render state 加脏行跟踪。四个平台加 WASM 都支持，MIT 许可，有维护者团队、非营利基金会和商业公司（Superlogical）共同投入，生态里已经有几十个 agent 终端在用。
- 【事实】Rust 社区已经验证过把它和 Rust GPU UI 结合的路子：Paneflow 用它替换了 Alacritty 并上了 Windows，moai-studio 是 GPUI + libghostty-vt。
- 【推断】性能上限由两部分决定：内核吞吐（libghostty-vt 第一梯队）和自研渲染器（延迟和帧调度完全在 Sotty 手里）。这比"拿一个完整终端改"更有希望拿到"渲染性能最好"。
- 【推断】Formatter 和 Snapshot 正好对应"Claude Code/Codex 会话管理"：会话转文本或 HTML 给 LLM 看、会话持久化和恢复、跨会话搜索。OSC 7501 加 Claude Code ≥ v2.1.295 能直接拿到 agent 状态，不用靠屏幕刮取。

**主要风险与缓解**：
1. **API 破坏性变更**【事实：官方明说】。缓解：用 trait 隔离；钉住 commit；把 FFI 封装集中在一个 crate 里；跟着 libghostty 打第一个 tag 的节奏再定版本。
2. **Zig 工具链进入构建链路**【事实】。缓解：CI 预编译静态库，像 Paneflow 那样钉住源码、工具链和校验和；开发者机器上可以用预编译产物。
3. **Ghostty 迁出 GitHub**【事实】。影响主要是拉源码的地址会变，问题不大。
4. **wgpu 相比原生 Metal 的开销**【推断】：Rio、Warp、Zed 在 macOS 上都选了原生 Metal，Rio 明确说要"skip the wgpu translation layer"。缓解：先用 wgpu 跑通，再用自建基准量化。如果输入延迟或帧时间不达标，再加一个原生 Metal 后端。渲染器接口要从第一天就按这种可能来设计。
5. **字体塑形和光栅化**（cosmic-text 对比 CoreText/DirectWrite）的质量和速度【推断】：macOS 的字体回退和 emoji 是难点，可能需要按平台用原生光栅化，这也是 Ghostty、Rio、Zed 的做法。

### 路线 B（备选）：Rust 宿主 + **rio-vt + sugarloaf**

- **适用情况**【推断】：想要"全 Rust、不引入 Zig"，并且想直接复用一个已经做好 Metal/Vulkan/wgpu 三后端的终端渲染器。
- **优点**【事实】：MIT；rio-vt 支持 sixel、Kitty 和 iTerm2 图像；sugarloaf 原生 Metal 和 Vulkan，Windows 用 wgpu；librio 和 libsugarloaf 的分层与 libghostty 思路一致。
- **风险**【推断】：维护高度集中在一人；版本几乎每周变；sugarloaf 要求宿主自己做塑形和光栅化；VT 兼容性的验证规模远小于 Ghostty。建议把它当"渲染器参考实现或可替换后端"，不要绑死。

### 不推荐作为基础
- **cmux 式（Swift + Ghostty 内部 API + Metal）**：macOS 体验最快到手，但【事实】这是官方声明的非外部 API，而且只支持 macOS。以后上 Windows/Linux 基本要重写 UI 和渲染层，还要长期维护 fork。只有放弃跨平台时才考虑。
- **WezTerm**：停发正式版。**Zed 和 Warp**：GPL 和 AGPL，只能参考设计。**Kitty**：GPL。**foot**：只支持 Wayland。**xterm.js/Electron**：渲染上限低于原生方案，和"性能最好"的目标冲突。

### 下一步建议（【推断】）
1. 搭一个 spike：在 `experiments/` 里分别用 libghostty-vt（Rust 绑定）和 alacritty_terminal 驱动同一个 wgpu 网格渲染器。
2. 录 10 段真实的 Claude Code/Codex 会话（asciinema），加上 vtebench 和 DOOM-fire，在同一台机器上测吞吐、帧时间、持锁时间和内存。
3. 用 Typometer 测输入延迟，基线是 Ghostty App 和 Alacritty。
4. 根据数据决定 Metal 原生后端的优先级，以及 TerminalCore 的默认实现。
