# Working on Sotty

Sotty 是 AI native 终端，内核是自研的 sotty-vt，渲染用自研 wgpu。先做 macOS，之后上 Windows/Linux。选型依据见 `docs/research/decision.html`，交接背景见 `docs/handoff.md`。

- 手机端在 `ios/`（见 `ios/README.md`）。手机和 Mac 一起发版，协议版本对不上时双方拒绝连接，所以改协议要在同一个提交里改两边。
- macOS 上是 Swift 外壳加 Rust 核心（`docs/design/macos-shell.md`）：Swift（`macos/`，AppKit）是平台层：管窗口、输入和输入法、菜单、提示框、通知、display link，把 Rust 要的系统动作（拖窗口、tooltip、右键菜单、改名输入框、系统拖放、无障碍）执行出来；Rust 管终端、PTY、tab 和 pane 的状态、配置和渲染，窗口里画的东西（包括 tab 条和侧栏）都归 Rust 自绘，经 sotty-ffi 的 C ABI 连起来。

## 协作

- 回复和文档都用中文。事实和推断分开标注，没验证过的不写成结论。
- 分工、接口 crate 和合并由用户定（2026-12-03 用户：没有 orchestrator）。每位开发人员在自己的 worktree 和分支上开发，不要直接改 `main`。
- 跨 crate 的接口改动，要先和用户对齐。
- **禁止往系统里注入合成的键鼠事件**：不准用 System Events、osascript keystroke、CGEvent 之类的手段，自动点菜单也不行。用户随时可能在用这台机器，合成事件会发到别的应用、截走用户正在敲的键。要验证 UI，用进程内的测试（例如合成 NSEvent 交给自己的 view），或者把手动验证步骤写下来交给用户。自动测试也不要弹出真实窗口（窗口出现时会抢焦点），渲染用离屏，窗口相关的验证交给用户手动运行。

## 并行开发（2026-10-25 复盘后定）

- 同时在做的开发线最多 2–3 条。适合并行的是边界清楚、能自动验证的活（sotty-vt 兼容性、离屏测量、带变异的复查）。Swift 和 Rust 要一起改的接口改动按顺序做：先定 sotty.h，再分头实现。产品方向没定的活先请用户定，不先做。
- 每做完一个阶段就停下来，和用户对一次方向和顺序，再开下一批。方向变了，并行越多返工越大（原生 tab 条做完又删了约 4,000 行）。
- 写代码和复查分开，全套检查只由复查员在合并树上跑一次。复查员上下文过了约 30 万就换新的。
- 报给用户的数字只用跑完的测量。只跑了一轮或一部分的，标【待验证】，不写进结论（chrome 单独一层的 CPU 收益先报成"降一半"，跑完 3 轮是 27–30%）。
- 用户的时间只用在拍板和真窗口验证上：手动验证攒成一批交给用户，不催；没有新进展的通知不单独回用户。

## UI conventions（沿用 Keel）

- **No sparkles.** 任何地方都不用 Sparkles 这类"AI 魔法"图标。AI 功能用朴素、能说明用途的图标。
- UI copy is English, no exclamation marks. Capitalization follows Apple HIG（2026-10-21 用户定，替换原来的全部 sentence case）：
  - **Title-style**：菜单项、按钮、窗口和页面标题、节标题、设置项的标签、tab 栏和侧栏上的短标签。规则（HIG Menus）：每个词首字母大写，冠词、并列连词、短介词除外；最后一个词总是大写。例："Hide Sidebar"、"Open Settings File"、"Close Confirmation"。
  - **Sentence-style**：完整的句子，包括设置项下面的说明、提示和错误信息、tooltip 里的解释。例："Drag the edge of the sidebar to resize it."
  - 同一类元素全 app 用同一种写法（HIG Writing："Choose a style for each UI element type and use it consistently"）。
  - 提示框（alert）的标题：完整的句子用 sentence-style，带句末标点，例如 "Sotty couldn't paste the image."；短语用 title-style，不加标点。依据是 HIG Alerts。
  - 命令行输出（`sotty` CLI、脚本打印的信息）不套 HIG 的大写规则，按普通句子写。

## Workflow

- `cargo build` 和 `cargo test` 在 workspace 根目录跑。`experiments/` 已经从 workspace 排除，日常构建不需要 Zig。
- Swift 外壳要完整的 Xcode：`scripts/macos-dev.sh` 构建（先编 `libsotty_ffi.a`，再 xcodebuild），`scripts/macos-test.sh` 跑 Swift 单元测试。不引入第三方 Swift 包。`macos/App`、`macos/SottyShell`、`macos/SottyShellTests` 是同步文件夹：里面加、删、改名 Swift 文件不用改工程（详见 `macos/AGENTS.md`）。
- Commit messages: imperative summary line, body explains the why.

## 许可（第三方代码）

Sotty 是闭源项目（`UNLICENSED`）。引入别人的代码时：

- **只能拷贝或移植**宽松许可的代码：MIT、Apache-2.0、BSD、ISC、Zlib。**GPL、AGPL、LGPL 的代码一律不碰**，只能借鉴设计，不能看着代码翻译，这一条包括 Warp、Zed、kitty。MPL-2.0 要先问用户。
- **拷贝或移植**（包括把 Zig 翻译成 Rust）时，必须做到下面三点：
  - 文件头写明上游项目、路径和版本，并保留原版权声明；
  - 许可全文放在同一目录或 crate 根目录；
  - 改过的地方标上 `Sotty:`。
- **Apache-2.0** 的额外要求：
  - 上游如果有 NOTICE 文件，要原样保留；
  - 不能用上游的名字或商标做宣传，比如不能在产品里出现 "Alacritty"。
- **双许可**的上游（例如 vte 是 Apache-2.0 OR MIT）选 MIT。
- 新 crate 要写 `publish = false`。**新增依赖**的许可要在 `deny.toml` 的白名单里，用 `cargo deny check licenses` 检查。发布的 app 要附带全部第三方许可的全文（由 cargo-about 生成）。
- **不写参考来源**（2026-10-26 用户定，为以后开源做准备）：新写的代码注释、设计文档和提交信息，不写"照 Ghostty""参考 X""和 X 一样"这类说明参考来源的话，只写行为本身和理由。下面三种例外：
  - 移植代码按上面的规定保留的版权声明；
  - sotty-vt-difftest 里拿 libghostty 当对照的代码；
  - sotty-import 里导入别的终端配置的功能。
  docs/research 里比较各家终端时可以写名字。已有的文字开源前统一清理，现在不改。
- 发布包里的第三方许可用 `scripts/third-party-licenses.sh` 生成：crate 依赖由 cargo-about 收集，**vendor 或移植进来的代码**要在脚本开头的 `vendored` 列表里登记组件名、使用方和许可文件路径。新增这类代码的提交必须同时登记。
