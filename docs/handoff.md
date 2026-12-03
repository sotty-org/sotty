# Sotty 交接文档（选型阶段 → orchestrator）

写于 2026-10-20，作者是选型阶段的协调会话 hjdm-labs-ae。之后由 orchestrator 负责组织。

## 1. 项目与用户

- **Sotty**：AI native 终端，位于 `/Users/henrylo/Documents/myproject/hjdm-labs/sotty`。名字由用户选定。
- 用户的目标：
  - **渲染性能最好，并且有跨平台潜力**（先做 macOS，之后上 Windows/Linux）。
  - 长期要**深度适配 Claude Code CLI 和 Codex CLI 的使用和会话管理**。用户说过"这个可以后面做，先搭一版可扩展的终端"。
- 用户偏好：
  - **所有回复用中文。**
  - 喜欢精简、聚焦的**本地 HTML** 文档。
  - 重视证据：问过"你做过技术调研和实验吗"，要求区分事实和推断。
- 用户最新的表态：**"现在都是 AI 写，不存在工时太长的问题"**，倾向于**自研 Rust 内核**作为主线。
- 机器环境：Apple M5，macOS 27，Rust 1.98，有 Homebrew。Zig 没有全局安装。本机走代理，crates 镜像是 rsproxy.cn。

## 2. 当前代码状态

- `git init` 已做，在 `main` 分支上，**还没有任何 commit**，所有文件都处于未跟踪状态。用户**还没批准**初始提交。
- workspace：根目录 `Cargo.toml`（edition 2024，`exclude = ["experiments"]`）。三个 crate 都还只是模板代码：
  - `crates/sotty-term`：依赖 alacritty_terminal 0.26、portable-pty 0.9、anyhow、log。注意：alacritty_terminal 自带跨平台的 `tty` 模块（Windows 上走 ConPTY）和 `EventLoop`，portable-pty 可能用不上，需要再定。
  - `crates/sotty-render`：依赖 wgpu 30.0.1、cosmic-text 0.19（已移除，见 172fdf8）、bytemuck、etagere 0.3、pollster。
  - `crates/sotty-app`：依赖 winit 0.30.13、env_logger、arboard、pollster。
- `.gitignore` 排除了 `target/`、`experiments/.tools/`（887 MB，里面有 Zig 0.16、Ghostty 源码和编译产物）、`experiments/*/target/`、`experiments/vt-bench/data/`（384 MB）。
- `experiments/.tools/ghostty` 的 git 历史已补拉到 2026-04-01（当前 commit `765ea37`），可以用来分析提交历史。

## 3. 文档与原型

| 路径 | 内容 |
|---|---|
| `docs/research/decision.html` | 选型汇总报告，带推荐方案和待定事项 |
| `docs/research/terminal-landscape.md` | libghostty / alacritty / Rio / WezTerm / Zed / Warp 的现状，所有结论都标注了【事实 / 推断】 |
| `docs/research/agent-cli-integration.md` | Claude Code / Codex 能给终端的信号；第 6 节是内核设计清单，第 7 节列了 10 个待验证问题 |
| `docs/research/vt-bench.md` | 内核吞吐和内存实测；脚本在 `experiments/vt-bench/run.sh` |
| `docs/research/render-proto.md` | wgpu 渲染原型实测；代码在 `experiments/render-proto/` |
| `docs/terminal-know-how.html` | 给用户的领域速查和提问建议 |

## 4. 关键结论（有实测或一手来源支撑）

- **渲染**：Rust + wgpu 实例化绘制可行。
  - 5K 屏、400×120 格的最坏情况下，一帧 1.8 ms（p99 2.8 ms）。
  - 只有一行变化时，构建实例数据只要 6–7 µs。
  - 窗口模式要用 Fifo 按需渲染；关掉 vsync 时，瓶颈在 macOS 的合成器。
  - 冷字形贵：每个新汉字 15–17 µs，需要异步光栅化。
- **字体（最大的坑）**：
  - macOS 27 的 PingFang 用的是 `hvgl` 字形格式，swash 渲染出来是空白。
  - cosmic-text 的字体回退要求字重完全一致，结果汉字混用了日文字形和宋体。
  - 结论：**macOS 上用 CoreText 做字体发现、回退和光栅化。**
- **VT 内核吞吐**（MB/s）：

  | 内核 | 纯 ASCII | SGR 密集 | 滚动 | 1 万行 scrollback 内存 |
  |---|---|---|---|---|
  | alacritty | 264 | 249 | 167 | 51 MiB |
  | libghostty-vt（按字节限制 scrollback） | 1399 | 184 | 240 | 20 MiB |

  吞吐都远超实际需要，真正有区分度的是内存。libghostty 的 scrollback 必须按字节限制：按行数限制的代码路径很慢，而默认上限只有 10 KB。
- **libghostty-vt**：MIT 许可，C API，不含渲染器。头文件明说 API "definitely going to change"。构建需要 Zig 0.16，本机代理下要先用 curl 预取依赖。
- **libghostty 的迭代情况**（2026-04 到 10 月，`src/terminal` 的提交数）：
  - C API：124 个提交，头文件 99 个。
  - 其余：kitty 80、snapshot 69、PageList 65、Terminal 93、osc 32。
  - 解析器（Parser / csi / sgr / dcs）每个只有 2–3 个。
  - 结论：不稳定的是接口在扩张，解析器已经稳定，核心存储还在修边界 bug。最近的例子：10-13 修了 scrollback 修剪时的 use-after-free，10-04 修了缩窄列数时宽字符被切开导致的崩溃。
- **代码规模参照**：
  - vte 约 4 千行。
  - alacritty_terminal 约 1.2 万行，135 个测试。
  - Ghostty 终端约 8 万行非测试代码，约 3300 个测试。
- **Agent 集成**：
  - **OSC 7501**（agent 状态协议）是首选通道，但协议本身还在变：10-06 加入，10-10 已经到 0.4 版。Claude Code 2.1.295+ 原生发送，但会先探测终端，**Sotty 必须应答 `OSC 7501;?`**。
  - hook 进程拿不到 tty，所以需要 **unix socket + `sotty` CLI**。
  - 两个 CLI 的通知和进度条只发给白名单里的终端，Sotty 收不到。
  - 会话识别链：PTY 前台进程 → pid → session id。
- **许可**：
  - 可以拷代码：Ghostty（MIT）、alacritty / vte（Apache-2.0 / MIT）、Rio（MIT）。
  - 只能借鉴设计：Warp（AGPL）、Zed（GPL）、kitty（GPL，协议规范可以照着实现）。

## 5. 等用户拍板的事（都还没确认）

1. 分工方案（见第 6 节）。
2. 能否在 `main` 上做初始提交，然后每个开发人员开一个 worktree。
3. 第一版范围。我的建议：一个窗口、多 tab，能跑 shell 和 Claude Code，中文输入法正常，tab 上显示 OSC 7501 状态；不做分屏、配置界面、主题。
4. UI 统一自绘（winit），还是每个平台写原生 UI。我推荐统一自绘。
5. 要不要用 brew 装 Ghostty 和 Alacritty，作为输入延迟的对比基准。

## 6. 我提给用户的分工草案（未确认）

| 角色 | 会话 | 负责 |
|---|---|---|
| 协调 / 接口 / 测试 | （原定是我，现交给 orchestrator 决定） | `TerminalCore` 和渲染快照的接口；差分测试框架（libghostty-vt、alacritty 和自研内核三方比对屏幕）；PTY 录制器（应答 `OSC 7501;?`，录真实 Claude Code 会话用于回放）；review 和合并 |
| 开发人员 1 | sotty-52 | 自研内核 `sotty-vt`：复用 vte 解析器，参照 Ghostty 的分页存储，实现 modes、reflow、宽字符和 grapheme、OSC 7501/133/8/52、kitty 键盘编码、能力查询应答 |
| 开发人员 2 | sotty-31 | `sotty-render`：移植原型管线，macOS 上用 CoreText，异步光栅化，光标、选区、下划线，程序化绘制框线字符 |
| 开发人员 3 | sotty-aa | `sotty-app`：窗口、PTY、键鼠、输入法预编辑、resize、scrollback、复制粘贴、tab |

建议的顺序：

1. 先定接口 crate。
2. 三条线并行。开发人员 2 和 3 在内核做好之前，先用 alacritty 当临时后端联调。
3. 自研内核通过差分测试后，切成默认。

提醒：写代码变快之后，瓶颈在**验证**，所以测试框架要有专人负责。

## 7. 三位开发人员的现状（2026-10-20 回报）

- 三人都只收到用户的一句"你是开发人员 N"，**都没改代码**，都在 `main` 上等分工。
- sotty-aa 建议每人一个 worktree，并且先定 `TerminalCore` 接口。
- sotty-31 的 Tandry 插件没连上，本会话也一样，所以**沟通请直接用消息，不要走 Tandry**。
- 我已经告诉他们"先别改代码，等分工"。交接之后，他们需要知道以后听 orchestrator 的安排。
