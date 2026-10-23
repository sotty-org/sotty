# Working on Kelp

Kelp 是 AI native 终端，内核是自研的 kelp-vt，渲染用自研 wgpu。先做 macOS，之后上 Windows/Linux。选型依据见 `docs/research/decision.html`，交接背景见 `docs/handoff.md`。

- macOS 上是 Swift 外壳加 Rust 核心（`docs/design/macos-shell.md`）：Swift（`macos/`，AppKit）管窗口、输入和输入法、菜单、toolbar 和侧栏、display link；Rust 管终端、PTY、tab 和 pane 的状态、配置和渲染，经 kelp-ffi 的 C ABI 连起来。
- 切到 Swift 版之前，winit 前端（`kelp-app`）仍是用户日常用的入口，必须能编译、能跑；它在 macOS 上只修 bug。

## 协作

- 回复和文档都用中文。事实和推断分开标注，没验证过的不写成结论。
- orchestrator 负责分工、接口 crate 和合并。每位开发人员在自己的 worktree 和分支上开发，不要直接改 `main`。
- 跨 crate 的接口改动，要先和 orchestrator 对齐。
- **禁止往系统里注入合成的键鼠事件**：不准用 System Events、osascript keystroke、CGEvent 之类的手段，自动点菜单也不行。用户随时可能在用这台机器，合成事件会发到别的应用、截走用户正在敲的键。要验证 UI，用进程内的测试（例如合成 NSEvent 交给自己的 view），或者把手动验证步骤写下来交给用户。自动测试也不要弹出真实窗口（窗口出现时会抢焦点），渲染用离屏，窗口相关的验证交给用户手动运行。

## UI conventions（沿用 Keel）

- **No sparkles.** 任何地方都不用 Sparkles 这类"AI 魔法"图标。AI 功能用朴素、能说明用途的图标。
- UI copy is English, no exclamation marks. Capitalization follows Apple HIG（2026-10-21 用户定，替换原来的全部 sentence case）：
  - **Title-style**：菜单项、按钮、窗口和页面标题、节标题、设置项的标签、tab 栏和侧栏上的短标签。规则（HIG Menus）：每个词首字母大写，冠词、并列连词、短介词除外；最后一个词总是大写。例："Hide Sidebar"、"Open Settings File"、"Close Confirmation"。
  - **Sentence-style**：完整的句子，包括设置项下面的说明、提示和错误信息、tooltip 里的解释。例："Drag the edge of the sidebar to resize it."
  - 同一类元素全 app 用同一种写法（HIG Writing："Choose a style for each UI element type and use it consistently"）。
  - 提示框（alert）的标题：完整的句子用 sentence-style，带句末标点，例如 "Kelp couldn't paste the image."；短语用 title-style，不加标点。依据是 HIG Alerts。
  - 命令行输出（`kelp` CLI、脚本打印的信息）不套 HIG 的大写规则，按普通句子写。

## Workflow

- `cargo build` 和 `cargo test` 在 workspace 根目录跑。`experiments/` 已经从 workspace 排除，日常构建不需要 Zig。
- macOS 上构建需要 Xcode 或 Command Line Tools 里的 `swiftc`（`xcrun --find swiftc` 能找到即可）：winit 前端的设置窗口用 SwiftUI 写，`kelp-settings-ui` 的 build.rs 用它把 Swift 源码编成静态库。不引入第三方 Swift 包。
- Swift 外壳要完整的 Xcode：`scripts/macos-dev.sh` 构建（先编 `libkelp_ffi.a`，再 xcodebuild），`scripts/macos-test.sh` 跑 Swift 单元测试。pbxproj 不手改：加、删、改名 Swift 文件以后跑 `scripts/gen-xcodeproj.py`，把生成的 pbxproj 一起提交；合并冲突了，合完再跑一次。
- Commit messages: imperative summary line, body explains the why.

## 许可（第三方代码）

Kelp 是闭源项目（`UNLICENSED`）。引入别人的代码时：

- **只能拷贝或移植**宽松许可的代码：MIT、Apache-2.0、BSD、ISC、Zlib。**GPL、AGPL、LGPL 的代码一律不碰**，只能借鉴设计，不能看着代码翻译，这一条包括 Warp、Zed、kitty。MPL-2.0 要先问 orchestrator。
- **拷贝或移植**（包括把 Zig 翻译成 Rust）时，必须做到下面三点：
  - 文件头写明上游项目、路径和版本，并保留原版权声明；
  - 许可全文放在同一目录或 crate 根目录；
  - 改过的地方标上 `Kelp:`。
- **Apache-2.0** 的额外要求：
  - 上游如果有 NOTICE 文件，要原样保留；
  - 不能用上游的名字或商标做宣传，比如不能在产品里出现 "Alacritty"。
- **双许可**的上游（例如 vte 是 Apache-2.0 OR MIT）选 MIT。
- 新 crate 要写 `publish = false`。**新增依赖**的许可要在 `deny.toml` 的白名单里，用 `cargo deny check licenses` 检查。发布的 app 要附带全部第三方许可的全文（由 cargo-about 生成）。
- 发布包里的第三方许可用 `scripts/third-party-licenses.sh` 生成：crate 依赖由 cargo-about 收集，**vendor 或移植进来的代码**要在脚本开头的 `vendored` 列表里登记组件名、使用方和许可文件路径。新增这类代码的提交必须同时登记。
