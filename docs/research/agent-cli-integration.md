# Sotty × Agent CLI 集成调研：Claude Code 与 Codex CLI 能给终端什么信号

> 调研日期：2026-10-19
> 本机版本：Claude Code `2.1.303`，Codex CLI `0.162.0`（`codex --version` / `claude --version`）
> 目的：确定 Sotty 终端内核需要支持哪些 OSC 序列、shell integration 和本地控制接口，以支持以下能力：识别 tab 里跑的是哪个 agent、看 agent 当前状态、发通知、列出会话、恢复会话、给会话命名、跨重启保持。
>
> 标注约定：
> - **【事实】** 已用官方文档、官方源码或本机只读观察核实，后面附来源编号（见文末「来源」）。
> - **【观察】** 来自本机目录和文件的只读观察，只记录结构和字段名，不含会话内容。属于未文档化的内部格式，随时可能变化。
> - **【推断】** 根据事实推出的设计判断，需要原型验证。

---

## 0. 结论速览（TL;DR）

1. **OSC 7501（Program Status Protocol）是首选的状态通道。** 这是 Mitchell Hashimoto 于 2026-10 提出的协议，状态取值为 `idle/working/blocked/done/error`，`blocked` 还带 `kind=permission|question|auth`。Claude Code 从 v2.1.295 起原生发送【事实 S3,S4】。Codex 的 main 分支源码只要 stdout 是 TTY 就无条件发送，附带 `app=codex`【事实 S20】。本机 0.162.0 二进制里找不到该字符串，说明还没进入已安装的版本【观察】。两个 CLI 都是自己发，不需要装 hook，SSH 下也能用。**Sotty 内核必须实现 OSC 7501，并能应答它的特性查询 `OSC 7501;?`**：Claude Code 会先探测终端是否支持再发送【事实 S3】。
2. **Hooks 是信息最全的通道，但需要安装，Codex 还需要用户手动信任。** Hooks 能拿到 `session_id`、`transcript_path`、`cwd`、权限请求、Stop、错误类型等。Hook 进程**没有 controlling terminal**，无法往 `/dev/tty` 写转义序列【事实 S1】，所以 **Sotty 必须提供本地 Unix socket 和一个 CLI，供 hook 回调**。cmux、Herdr、Otty 都是这么做的。
3. **两个 CLI 都按终端名单决定发什么。** 它们读 `TERM_PROGRAM` 等环境变量，桌面通知（OSC 9/99/777）和进度条（OSC 9;4）只对名单里的终端发：Claude 是 iTerm2/Ghostty/Kitty，Codex 是 Ghostty/iTerm2/Kitty/Warp/WezTerm。其他终端只收到 BEL，或者什么都收不到【事实 S5,S6,S21】。Sotty 是新终端，默认不在名单里，所以**不能依赖 OSC 9/777 通知**，要靠 OSC 7501 加 hooks。
4. **会话身份要靠多路信号拼起来。** 推荐的主键链路是：pty 前台进程组 → agent 进程 pid → session id。session id 有几个来源：
   - Claude：hook 的 `session_id`；未文档化的 `~/.claude/sessions/<pid>.json`【观察】；官方稳定接口 `claude agents --json`【事实 S9】。
   - Codex：hook 的 `session_id`；rollout 文件名里的 UUID；`session_index.jsonl` 里的 `thread_name`【事实 S22】。
5. **恢复与命名**：
   - 恢复：`claude --resume <uuid|name>`，`codex resume <uuid|name>`【事实 S7, 本机 help】。
   - 启动时命名：Claude 用 `claude -n <name>`；Codex 用 `/rename`，名字以 append-only 方式写入 `session_index.jsonl`【事实 S22】。
   - 运行中改名：Claude 可由 SessionStart hook 返回 `sessionTitle`【事实 S1】。外部对正在运行的会话改名，目前没有官方 API【推断】。
6. **渲染层的硬要求**：DEC 2026 同步输出（需应答 DECRQM 探测）、kitty keyboard protocol（Shift+Enter 依赖它）、bracketed paste、focus reporting（DECSET 1004，两个 CLI 都靠它判断"用户是否离开"）、OSC 8 超链接、OSC 52、alt screen 加 SGR mouse（Claude fullscreen 模式）、OSC 10/11 背景色查询（主题自动识别）。

---

## 1. 信号矩阵（Claude Code vs Codex）

| 信号 | Claude Code | Codex CLI | Sotty 需要做什么 |
|---|---|---|---|
| OSC 0/1/2 标题 | 会发，内容是会话标题或名称，可用 `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1` 关闭【S5,S6】。工作中带 spinner 字形，空闲时带 `✳` 标记（第三方观察【S31】） | 发 OSC 0，以 BEL 结尾；默认内容为 `["spinner","project"]`，可配置【S21,S23】 | 解析并展示；只用作启发式信号，不当状态源 |
| OSC 7501 程序状态 | v2.1.295+ 原生支持；先探测终端支持；tmux 内改为探测 tmux【S3,S4】 | 源码中 stdout 是 TTY 就发 `state=…:app=codex[:kind=…]`，结束时发 `state=clear`【S20】 | **必须实现**，包括应答 `OSC 7501;?` |
| OSC 21337（iTerm2 Session Status） | iTerm2 文档称其 Claude Code 集成用了它【S27】，具体实现方式未核实 | 仅在直连 iTerm2（无 multiplexer、无 screen）时发，带 detail【S20】 | 可选：解析为状态的补充信息（detail 文本） |
| OSC 9;4 进度 | 只对 ConEmu、Ghostty ≥1.2.0、iTerm2 ≥3.6.6 发；可用 `terminalProgressBarEnabled` 关闭【S6】 | 未在源码中检到【S20 检索】 | 实现（需要先被 Claude 识别，见 §6.3） |
| 桌面通知 OSC 9 / 99 / 777 | `preferredNotifChannel=auto` 时只在 iTerm2/Ghostty/Kitty 发；Terminal.app 在特定条件下发 BEL；其他终端什么都不发【S6】 | `tui.notification_method=auto` 时对 Ghostty/iTerm2/Kitty/Warp/WezTerm 发 OSC 9，其他终端发 BEL；tmux 内用 DCS passthrough 包装【S21】 | 实现 9/99/777 和 BEL；不能指望它们自动发给 Sotty |
| BEL | `preferredNotifChannel=terminal_bell` 时发【S6】 | 不在名单里的终端默认就发 BEL【S21】 | BEL 作为 attention 信号（tab 角标） |
| Hooks | 33 种事件，支持 command/http/mcp_tool/prompt/agent 类型【S1】 | 12 种事件，支持 command/mcp_tool；需要 `/hooks` 信任【S18】 | 提供 socket 和 CLI 供回调 |
| 外部 notify 程序 | 无（用 Notification hook 代替） | `notify = [argv…]`，JSON 作为最后一个 argv 参数传入，只有 `agent-turn-complete` 一种类型【S19】 | 可作为 Codex 不装 hook 时的兜底 |
| statusline | 命令从 stdin 读 JSON，含 `session_id`、`session_name`、`transcript_path`、cost、context 等【S8】 | `tui.status_line` 只能选内置条目【S21】 | 可选：Sotty 提供 statusline 脚本，顺带上报元数据 |
| 会话列表 API | `claude agents --json`（官方稳定接口）【S9】 | app-server JSON-RPC 的 `thread/list`【S24】；`codex agents` 可浏览共享 daemon 上的会话 | 会话面板的数据源 |
| IDE 协议 | `~/.claude/ide/<port>.lock` 加 ws MCP，鉴权头为 `X-Claude-Code-Ide-Authorization`【S10,S11】 | ACP（Zed 生态）/ app-server【S24,S30】 | 远期：Sotty 可扮演"IDE" |
| 键盘 | 支持 kitty keyboard protocol 查询；Shift+Enter 依赖它【S5,S12】 | 推 kitty 增强标志；tmux 下用 modifyOtherKeys【S20】 | 必须实现 kitty keyboard protocol |
| 同步输出 DEC 2026 | 启动时探测；`CLAUDE_CODE_FORCE_SYNC_OUTPUT=1` 可强制开启【S12,S13】 | 使用 crossterm SynchronizedUpdate【S20 检索】 | 必须实现，并应答 DECRQM |

---

## 2. Claude Code

### 2.1 Hooks 机制【事实 S1】

**事件（共 33 个）**，与终端集成相关的有：

| 事件 | 触发时机 | 对 Sotty 的意义 |
|---|---|---|
| `SessionStart` | 会话开始或恢复；`source` 取值：`startup`/`resume`/`clear`/`compact`/`fork` | 建立 pane → session_id 映射；可返回 `sessionTitle`（等同 `/rename`） |
| `UserPromptSubmit` | 用户提交 prompt | 进入 working |
| `PreToolUse` / `PostToolUse` / `PostToolUseFailure` / `PostToolBatch` | 工具调用前后 | 维持 working；可显示当前工具 |
| `PermissionRequest` | 需要权限决策 | 进入 blocked(permission)；hook 也能直接返回 allow/deny |
| `PermissionDenied` | auto mode 拒绝了某次调用 | 日志 |
| `Notification` | 发通知；`notification_type` 取值：`permission_prompt`、`idle_prompt`、`auth_success`、`elicitation_dialog`、`elicitation_url_dialog`、`elicitation_complete`、`elicitation_response`、`agent_needs_input`、`agent_completed`、`quota_auto_resume_*` | 通知和 blocked 判定 |
| `Stop` | 本轮结束；带 `last_assistant_message`、`background_tasks`、`stop_hook_active`、`session_crons` | done 或 idle。注意 `background_tasks` 里如果还有运行中的 subagent，说明没有真正结束（见 §4 Otty 的做法） |
| `StopFailure` | 因 API 错误结束；`error` 取值：`rate_limit`、`overloaded`、`authentication_failed`、`billing_error`、`server_error`、`max_output_tokens` 等 | error 状态及原因 |
| `SubagentStart` / `SubagentStop` | 子 agent 开始或结束 | 子任务树（对应 OSC 7501 的 id 层级） |
| `PreCompact` / `PostCompact` | 上下文压缩前后 | 可显示 "compacting" |
| `CwdChanged` / `DirectoryAdded` | 工作目录变化 | 更新 pane 的 cwd |
| `PostModelSwitch` | 模型切换 | 元数据 |
| `Elicitation` / `ElicitationResult` | MCP 请求用户输入 | blocked(question) |
| `SessionEnd` | 会话结束；`reason` 取值：`clear`/`resume`/`logout`/`prompt_input_exit`/`other`；默认预算很短（`CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS`） | 解除绑定 |
| 其他 | `Setup`、`UserPromptExpansion`、`MessageDisplay`、`TaskCreated`/`TaskCompleted`、`TeammateIdle`、`InstructionsLoaded`、`ConfigChange`、`FileChanged`、`WorktreeCreate`/`WorktreeRemove`、`PreModelSwitch` | 基本不需要 |

**所有 hook 的公共 stdin 字段**：`session_id`、`prompt_id`、`transcript_path`、`cwd`、`scratchpad_dir`（v2.1.257+）、`permission_mode`（取值 `default`/`plan`/`acceptEdits`/`auto`/`dontAsk`/`bypassPermissions`）、`effort`、`hook_event_name`、`agent_id`、`agent_type`。工具类事件另带 `tool_name`、`tool_input`、`tool_use_id`。

**Hook 进程的环境变量**【事实 S1,S13】：
- `CLAUDE_CODE_SESSION_ID`：与 hook JSON 的 `session_id` 一致，`/clear` 后会更新。用 `--continue` 恢复时，这个值可能还是启动时的初始 ID。
- `CLAUDECODE=1`、`CLAUDE_CODE_CHILD_SESSION=1`、`CLAUDE_PROJECT_DIR`、`CLAUDE_ENV_FILE`（仅 SessionStart/Setup/CwdChanged/FileChanged 有）、`CLAUDE_EFFORT`、`CLAUDE_CODE_BRIDGE_SESSION_ID`。
- 【推断】hook 进程会继承 Claude 进程的环境，因此 Sotty 注入到 shell 的 `SOTTY_*` 变量能传到 hook。Otty 的 hook 依赖 `$PPID`（即 Claude 的 pid）定位 pane，cmux 也用环境变量，这两个做法都与此推断一致。

**Hook 类型**：`command`（可设 `async: true` 不阻塞）、`http`（POST JSON）、`mcp_tool`、`prompt`、`agent`。默认超时 600s，UserPromptSubmit 为 30s。**Sotty 的 hook 应该用 `async: true`，或者在脚本里立刻后台化**，以免拖慢 Claude。

**关键限制：hook 没有 controlling terminal**【事实 S1，原文："Hooks run without a controlling terminal, so writing escape sequences directly to `/dev/tty` fails."】
- 替代办法：hook 在 JSON 输出里返回 `terminalSequence`，由 Claude 代为写到终端。
- `terminalSequence` 白名单只有：OSC `0`/`1`/`2`、OSC `9`（含 `9;4`）、OSC `99`、OSC `777`、裸 BEL。CSI、OSC 8、OSC 52、OSC 1337 都会被拒。
- 只在交互式会话、并且 Claude 界面在屏幕上时才写出；`-p` 模式和 SDK 下不生效。
- 【推断】这意味着 hook **无法通过 pty 发 OSC 7501 或 Sotty 自定义 OSC**，只能走 socket。

**配置来源**【事实 S1,S7】：user/project/local/managed 四级 settings 文件、`--settings <file|json>` 参数、插件（plugin 的 hooks）、skill/agent frontmatter。`--settings '{"disableAllHooks": true}'` 可以禁用全部 hook。**`--resume` 不会恢复 `--settings`**，需要重新传【S7】。

### 2.2 Claude Code 发出的终端序列与对终端的要求

| 项目 | 事实 | 来源 |
|---|---|---|
| 标题 OSC 0/2 | 默认用生成的会话标题；`/rename` 或 `--name` 之后显示名字（`terminalTitleFromRename` 默认 true）；`CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1` 会同时关闭标题、AI 标题生成和 OSC 7501 状态上报 | S6,S13 |
| 标题中的状态字形 | 第三方（Herdr）记录：工作中带 Braille spinner，空闲时带 `✳`（U+2733）；2026-06 曾因版本变更导致 idle 标记消失。Mitchell 文中提到 Herdr 的规则 3 个月内为 Claude 改了 10 次 | S29,S31（二手）；S4 |
| OSC 7501 | v2.1.295（2026-10-08）："Added Program Status Protocol (OSC 7501) support"。没有开关可开启，`CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1` 可关闭。tmux 内检测的是 tmux 是否支持（`allow-passthrough` 无效）。background session 不上报 | S3,S4 |
| OSC 9;4 进度条 | 工作中报告 in-progress；后台 subagent 或 workflow 运行期间保持；空闲后清除。**只对 ConEmu、Ghostty ≥1.2.0、iTerm2 ≥3.6.6 发送** | S6 |
| 桌面通知 | `preferredNotifChannel`：`auto`、`terminal_bell`、`iterm2`、`iterm2_with_bell`、`kitty`、`ghostty`、`notifications_disabled`。`auto` 只在 iTerm2/Ghostty/Kitty 发；用户"看起来离开终端"时才发（依赖 focus 事件） | S5,S6 |
| 同步输出 DEC 2026 | 启动时 probe 终端；`CLAUDE_CODE_FORCE_SYNC_OUTPUT=1` 用于"支持 BSU/ESU 但不回应探测"的终端（如 Emacs eat）；changelog 修过"凭终端名假设支持"的 bug | S12,S13,S5 |
| kitty keyboard protocol | 应答 kitty keyboard query 的终端会自动获得 Shift+Enter 和 Ctrl+Shift 快捷键（v2.1.269+）；changelog 中有大量 kitty 协议相关修复（退出时恢复键盘模式、Shift+非 ASCII、numpad、Ctrl+Z 等） | S5,S12 |
| bracketed paste | 依赖它防止多行粘贴被逐行提交；有在 bracketed paste 内混入 kitty 序列或 focus 事件的修复记录 | S12 |
| focus reporting | changelog 提到 "rapid terminal focus reports"；"appear to be away from the terminal" 才通知 | S12,S5 |
| OSC 8 超链接 | 文件路径和 URL 可点击；不支持时降级为 `label (url)` | S12 |
| OSC 52 剪贴板 | 选区复制会回退到 OSC 52；iTerm2 需开启 clipboard 权限 | S5,S12 |
| fullscreen 模式 | `/tui fullscreen` 或 `CLAUDE_CODE_NO_FLICKER=1`：alt screen 加鼠标捕获，在内部滚动 | S5,S14 |
| kitty graphics | mods 的 Image 元素在支持 kitty graphics（Unicode placeholder）的终端里显示为图片；`CLAUDE_CODE_FORCE_TERMINAL_IMAGES` | S13 |
| 主题 auto | "detects your terminal's light or dark background"。【推断】通过 OSC 11 查询背景色 | S5 |
| Shift+Enter 名单 | Ghostty、Kitty、iTerm2、WezTerm、Warp、Apple Terminal、Windows Terminal 无需配置；VS Code、Zed 等需要 `/terminal-setup` 写键位 | S5 |
| tmux | 需要 `allow-passthrough on`（通知和进度）以及 `extended-keys on`（Shift+Enter） | S5 |

### 2.3 会话相关 CLI 参数【事实 本机 `claude --help`，S7,S15】

- `-c, --continue`：继续当前目录最近的会话。
- `-r, --resume [id|name|transcript-path]`：不带参数时打开 picker。名字解析范围是当前仓库及其 worktree；UUID 可跨项目解析。
- `--session-id <uuid>`：**由调用方指定新会话的 UUID**。对 Sotty 很关键：Sotty 启动 agent 时可以预先生成 UUID，从而在第一时间知道 session_id，不用等 hook。
- `--fork-session`：配合 resume 使用，生成新的 ID。
- `-n, --name <name>`：显示名，用于 prompt 框、`/resume` picker 和终端标题，可作为 resume 句柄。
- `--bg/--background`、`claude agents [--json --all --cwd]`、`claude attach|logs|stop|rm|respawn <id|name>`：后台会话由 supervisor 托管。
- `--ide`：启动时自动连接 IDE。
- `--settings`：注入 hook（resume 时需要重新传）。
- `--remote-control [name]`、`--tmux`（配合 `--worktree`）。

命名规则【S7】：
- 未命名的交互式会话有默认显示名，形如 `my-app-3f`，**不能用作 resume 句柄**。
- 还有一个由 Haiku 生成的 AI 标题，可以用作 resume 句柄。
- `/rename` 会改名；`/clear` 后保留 `--name` 设的名字，但不保留 AI 标题。

### 2.4 会话存储

**官方说明**【事实 S7,S16】：
- 转录文件位于 `~/.claude/projects/<project>/<session-id>.jsonl`。`<project>` 是 cwd 中所有非字母数字字符替换成 `-` 后的结果；超过 200 字符时截断并加 hash。
- 官方明确说 entry 格式是**内部格式，会随版本变化**，推荐用 `/export`、hook 的 `transcript_path` 或 `claude -p --resume … --output-format json` 访问。
- `CLAUDE_CONFIG_DIR` 可以迁移整个目录；`CLAUDE_CODE_PROJECT_DIR_NAME` 可以指定 project 目录名（必须同时设 `CLAUDE_CONFIG_DIR`）。
- 默认保留 30 天（`cleanupPeriodDays`）。
- `~/.claude/sessions/`："one small file per running session, used to detect concurrent sessions and crashes"，进程退出时删除。
- 后台会话：状态在 `~/.claude/jobs/<id>/state.json`（不稳定，官方要求读 `claude agents --json`）；`~/.claude/daemon/roster.json`；`~/.claude/daemon.log`。
- `~/.claude/ide/<port>.lock`：IDE 锁文件，权限 0600，所在目录 0700。

**本机观察（只看字段名）**【观察】：
- `~/.claude/projects/<slug>/<uuid>.jsonl` 每行是一个 JSON 对象，顶层 `type` 取值包括：`user`、`assistant`、`system`（subtype 有 `turn_duration`、`stop_hook_summary`、`compact_boundary`、`local_command`、`informational`、`away_summary`）、`attachment`、`queue-operation`、`file-history-snapshot`、`file-history-delta`、`cost-state`、`permission-mode`、`mode`、`last-prompt`。**与命名有关的有 `custom-title`（字段 `customTitle`）、`ai-title`（`aiTitle`）、`agent-name`（`agentName`）**。消息行的公共字段有 `sessionId`、`uuid`、`parentUuid`、`timestamp`、`cwd`、`gitBranch`、`version`、`entrypoint`、`isSidechain`、`slug`、`permissionMode`。`assistant` 行带 `message.model`、`message.stop_reason`、`message.usage`。
  - 【推断】Sotty 的会话列表要显示标题时，倒序扫描找最后一条 `custom-title` 或 `ai-title` 即可，但应优先用 `claude agents --json` 或 statusline 的 `session_name`。
- `~/.claude/sessions/<pid>.json` 的字段：`pid`、`sessionId`、`cwd`、`startedAt`、`procStart`、`version`、`kind`（本机全是 `interactive`）、`entrypoint`（`cli`）、`name`、`nameSource`（`derived`/`user`）、`nameSince`、`status`（本机见到 `idle`/`busy`）、`statusUpdatedAt`、`updatedAt`、`messagingSocketPath`（位于 `/tmp/cc-socks/`）、`peerProtocol`、`peerFeatures`、`pidDomain`。
  - 同目录有 `<pid>.<hash>.key` 文件，内含 `peerToken`，**属于凭据，Sotty 不得读取**。
  - 【推断】这是最便宜的"pid → sessionId/name/busy 状态"映射：Sotty 拿到 pane 前台进程 pid 后直接读 `~/.claude/sessions/<pid>.json`，不装 hook 也能识别会话和名字。但它未文档化，只能作为 fallback，并且要做版本容错。
- `~/.claude/session-env/<uuid>/`：官方描述为 "Per-session environment metadata"，本机多数为空目录。
- `claude agents --json` 实测返回字段：`cwd`、`id`、`kind`、`name`、`pid`、`sessionId`、`startedAt`、`state`、`status`，与文档一致【S9】。
  - 文档定义：`state` 取值 `working`/`blocked`/`done`/`failed`/`stopped`（后台会话）；`status` 取值 `busy`/`waiting`/`idle`（进程存活时）；`waitingFor` 取值 `permission prompt`/`input needed`/`sandbox request`/`worker request`/`dialog open`。
  - **这是官方唯一推荐的外部读取会话状态的接口**，交互式会话也会列出。
- 本机 `~/.claude/ide/` 不存在，因为本机没有运行 IDE 扩展。

### 2.5 Statusline【事实 S8】

- 配置为 `statusLine: {type: "command", command, padding, refreshInterval}`，stdin 收到 JSON。
- 字段有：`session_id`、`session_name`、`prompt_id`、`transcript_path`、`cwd`、`model{id,display_name}`、`workspace{current_dir,project_dir,added_dirs,git_worktree,repo}`、`version`、`cost{…}`、`context_window{…used_percentage…}`、`prompt_cache`、`effort`、`thinking`、`rate_limits`、`fast_mode`、`output_style`。
- 更新是事件驱动的，带 300ms 防抖；新一次触发会取消正在执行的脚本；`refreshInterval` 最小 1s。
- 输出支持 ANSI 和 OSC 8。
- 【推断】Sotty 可以提供 `sotty statusline` 包装器：一边输出用户原来的 statusline，一边把 `session_name`、context 百分比、cost 推送到 Sotty socket。这是 hook 之外获取"上下文占用"和"会话名"的低成本途径。但 statusline 只能有一个，需要支持链式调用用户已有的脚本。本机用户就已经配置了自己的 statusline 脚本【观察】。

### 2.6 IDE 集成协议【事实 S10,S11】

- VS Code 扩展或 JetBrains 插件启动时，在 `127.0.0.1` 的随机端口（VS Code 用 10000–65535）起一个 **WebSocket MCP server**（名为 `ide`）。随机 token 写入 `~/.claude/ide/<port>.lock`（0600 权限）。CLI 连接时带 `X-Claude-Code-Ide-Authorization` 头。
- CLI 通过它在 IDE 中打开 diff、读取当前选区或活动文件、调用 `mcp__ide__getDiagnostics`。
- 在 IDE 内置终端里跑 `claude` 会自动连接；外部终端用 `/ide` 或 `--ide` 连接。
- 本次调研没有拿到锁文件的字段 schema。社区资料显示有 `pid`、`workspaceFolders`、`ideName`、`transport`、`authToken`，但**未核实**。
- 【推断】Sotty 远期可以"冒充 IDE"：写锁文件、实现 ws MCP，从而获得"在 Sotty 内打开 diff"和"把 Sotty 选区发给 Claude"的能力。这属于私有协议，变更风险高，**不应进入内核 MVP**。

### 2.7 已知问题和对终端的隐性要求（摘自 changelog）【事实 S12】

- 曾凭终端名错误假设 GNOME Terminal/Konsole 支持同步输出。教训：**Sotty 必须正确应答能力探测（DECRQM 2026、kitty keyboard query），不要让 CLI 去猜**。
- 在 Kitty 等把 OSC 9 当通知的终端，退出时出现过 "4;0;" 的 stray 通知。说明 OSC 9 和 OSC 9;4 的解析冲突真实存在：**Sotty 解析 OSC 9 时必须先识别 `9;4;` 前缀**（ConEmu 风格），其余才当通知（iTerm2 风格）。
- OSC 9;4 曾在两次工具调用之间闪烁消失（已修复）。终端侧最好也做去抖。
- kitty keyboard 退出后没有恢复，导致 Ctrl+C 失效（已修复）。**Sotty 在子进程退出或收到 OSC 133;D 时应重置键盘模式栈**（Codex 源码中也有同样的防御【S20】）。
- 粘贴时混入 focus 事件或鼠标报告会导致解析错误。Sotty 不要在 bracketed paste 内注入 focus 事件。

---

## 3. Codex CLI

### 3.1 会话存储

**事实**【S22,S21, 本机 help】：
- 会话（官方称 thread）的 rollout 文件：`~/.codex/sessions/YYYY/MM/DD/rollout-<timestamp>-<thread-uuid>.jsonl`。reverted thread 的文件名形如 `rollout-<ts>-<thread_id>_<rollout_id>.jsonl`（见 `rollout_file_name.rs`）。
- 归档后移到 `~/.codex/archived_sessions/`。
- 命名：`~/.codex/session_index.jsonl` 是 **append-only** 的 thread 名称索引，"most recent entry wins"，消费者从文件末尾倒序扫描（见 `session_index.rs`）。
- `sqlite_home` 存放 SQLite 状态库（agent jobs 等可恢复的运行时状态）；`history.persistence`、`history.max_bytes` 控制 `history.jsonl`；`log_dir` 默认 `$CODEX_HOME/log`。

**本机观察**【观察】：
- rollout 行结构为 `{timestamp, type, payload, ordinal}`。`type` 取值：`session_meta`、`turn_context`、`response_item`、`event_msg`、`world_state`、`token_usage_record`、`compacted`、`inter_agent_communication_metadata`。
  - `session_meta.payload` 带 `id`、`session_id`、`cwd`、`cli_version`、`originator`、`source`、`model_provider`、`thread_source`、`timestamp`。
  - `event_msg.payload.type` 中与状态有关的有 **`task_started`**（`turn_id`、`started_at`）、**`task_complete`**（`turn_id`、`completed_at`、`duration_ms`、`last_agent_message`、`error`）、**`turn_aborted`**（`reason`）、`token_count`、`item_completed`、`thread_settings_applied`。
  - `turn_context.payload` 带 `cwd`、`model`、`approval_policy`、`sandbox_policy`、`effort` 等。
- `session_index.jsonl` 每行字段为 `id`、`thread_name`、`updated_at`。
- 其他文件：`~/.codex/ipc/ipc.sock`、`~/.codex/app-server-control/app-server-control.sock`、`~/.codex/app-server-daemon/`（daemon.pid、日志等）、`logs_2.sqlite`、`state`/`goals`/`memories`/`queue` 等 `*_1.sqlite`、`hooks.json`、`config.toml`。
- `auth.json` 是凭据，Sotty 不得读取。
- 【推断】Codex 没有找到类似 Claude `sessions/<pid>.json` 的"pid → thread"注册表。不装 hook 时，可以用 `lsof -p <codex_pid>` 找它打开的 rollout 文件来反查 thread id（待验证）。源码检索还显示，Codex 会给 shell 工具子进程设置 `CODEX_THREAD_ID` 环境变量（`core/src/exec_env.rs` 命中）【检索命中，细节未读】。

### 3.2 恢复与会话管理【事实 本机 `codex --help`】

- `codex resume [SESSION_ID|name] [PROMPT]`：UUID 优先解析；`--last` 继续最近的会话；`--all` 关闭 cwd 过滤；`--include-non-interactive` 包含非交互会话。
- `codex fork [--last]`。
- `codex archive|unarchive|delete <id|name>`。
- `codex queue`：向已有会话排队一条消息。
- `codex agents`：浏览共享本地 app-server daemon 上的全部 agent 会话。
- `--remote ws://…|unix://PATH`：TUI 连接远端 app-server。
- `codex exec`：非交互运行。
- 命名用 TUI 内的 `/rename`（源码中有 `SlashCommand::Rename`）。app-server 提供 `thread/name/set` 并发出 `thread/name/updated` 通知【S24】。

### 3.3 通知机制【事实 S19,S21,S23】

- **TUI 内置通知**：`tui.notifications`（bool 或类型白名单）、`tui.notification_method`（`auto|osc9|bel`）、`tui.notification_condition`（`unfocused|always`，默认 `unfocused`，因此依赖 focus 事件）。
  - 源码 `notifications/mod.rs`：`auto` 只对 Ghostty/Iterm2/Kitty/WarpTerminal/WezTerm 用 OSC 9（`ESC ] 9 ; msg BEL`，tmux 下包成 `ESC P tmux; …`），其他终端用 BEL。
  - 通知类型（`chatwidget/notifications.rs`）：`agent-turn-complete`、`approval-requested`（覆盖 exec 审批、edit 审批、MCP elicitation）、`plan-mode-prompt`、`async-question`。
- **外部 `notify` 程序**（legacy，源码标注 TODO remove）：`notify = ["prog", "arg"…]`。JSON 作为**最后一个 argv 参数**传入；stdin/stdout/stderr 都是 null；fire-and-forget。
  - 只有一种类型：`{"type":"agent-turn-complete","thread-id","turn-id","cwd","client"?,"input-messages":[…],"last-assistant-message"}`（kebab-case）。
  - 本机 `notify` 已被 Codex Computer Use 占用【观察】。**`notify` 只有一个槽位**，Sotty 若使用必须做链式转发。

### 3.4 Hooks【事实 S18】

- 事件：`SessionStart`（source 取值：startup/resume/clear/compact/fork）、`SubagentStart`、`UserPromptSubmit`、`PreToolUse`、`PermissionRequest`、`PostToolUse`、`PreCompact`、`PostCompact`、`SubagentStop`、`Stop`、**`Interrupt`**（用户中断，Claude 没有对应事件）、`SessionEnd`（reason 目前总是 `other`）。
- 公共字段：`session_id`、`transcript_path`、`cwd`、`hook_event_name`、`model`；轮次相关事件还带 `turn_id`；多数事件带 `permission_mode`。
- 配置位置：`~/.codex/hooks.json` 或 `config.toml` 的 `[hooks]`，以及项目 `.codex/`、插件、managed `requirements.toml`。`features.hooks` 现在默认开启（`codex features list` 显示 `hooks stable true`）。
- **信任机制**：非 managed 的 hook 必须由用户在 TUI 内通过 `/hooks` 审核并信任，信任绑定到 hook 的 hash，**hook 内容一改就需要重新信任**。这对 Sotty 的安装流程影响很大：hook 命令应保持稳定不变，把可变逻辑放在被调用的 `sotty` 二进制里。
- hook 类型：`command`、`mcp_tool`；`async: true` 可用，每个会话最多 8 个并发；`SessionEnd`/`Interrupt` 默认超时 1s，最长 3s。
- 本机 `~/.codex/hooks.json` 结构为 `{hooks: {PermissionRequest|SessionStart|Stop|UserPromptSubmit: [{_otty: bool, hooks:[{type, command}]}]}}`，这是 Otty 写入的，带有自定义标记字段 `_otty`【观察】。

### 3.5 Codex 发出的终端序列（源码，openai/codex main）【事实 S20,S21】

- **OSC 7501**（`tui/src/terminal_program_status.rs`）：只要 `stdout().is_terminal()` 就发，**不探测、不看终端名单**。
  - 格式：`ESC ] 7501 ; state=<idle|working|blocked|done|error> : app=codex [: kind=permission|question|auth] ESC \`。
  - 清除：`ESC ] 7501 ; state=clear ESC \`。
  - 不带 `msg`/`title`/`id`。有去重缓存；终端被其他进程占用后会 invalidate 并重发。
- **OSC 21337**：仅在 iTerm2、无 multiplexer、无 GNU screen 时发，格式 `ESC ] 21337 ; status=<Idle|Working|Waiting> ; indicator=#rrggbb ; status-color= ; detail=<转义后文本> BEL`。
- **标题**：OSC 0，以 BEL 结尾；最多 240 字符；会清理控制字符和 bidi 字符；GNU screen 下只用 ASCII。`tui.terminal_title` 默认 `["spinner","project"]`，设为 `null` 关闭。
- **键盘**（`tui/keyboard_modes.rs`）：kitty 增强标志 `DISAMBIGUATE_ESCAPE_CODES | REPORT_ALTERNATE_KEYS`，非 iTerm2/Ghostty 时再加 `REPORT_EVENT_TYPES`；tmux 下根据 `extended-keys-format` 决定是否用 modifyOtherKeys；退出时强制重置键盘报告；有禁用用的环境变量。
- **终端识别**（`terminal-detection/src/lib.rs`）：优先 `TERM_PROGRAM`（加 `TERM_PROGRAM_VERSION`），其次 `WEZTERM_VERSION`、`ITERM_SESSION_ID`、`GNOME_TERMINAL_SCREEN`、`TERM` 等。已知终端枚举：AppleTerminal、Ghostty、Iterm2、WarpTerminal、VsCode、WezTerm、Kitty、Alacritty、Konsole、GnomeTerminal、Vte、WindowsTerminal、Dumb、Unknown。
- 其他：使用 SynchronizedUpdate、bracketed paste、focus change（`tui.rs` 检索命中）；`tui.alternate_screen` 取值 `auto|always|never`，auto 在 Zellij 下不进 alt screen；`tui.raw_output_mode`。
- 【观察】本机 0.162.0 的二进制里检索不到 `7501;state` 字符串，推断 OSC 7501 还在 main 或更新版本中。**Sotty 不能假设所有用户的 Codex 都发 OSC 7501**，hook 仍是必要的兜底。

### 3.6 app-server（深度集成的远期选项）【事实 S24, 本机 help】

- JSON-RPC 协议，传输方式有 stdio、ws（实验性）、`unix://`（默认控制 socket）。
- 方法：`thread/start|resume|list|name/set`、`turn/start|steer|interrupt`。
- 通知：`turn/started`、`turn/completed`、`item/*`、`thread/status/changed`、`thread/name/updated`。
- 服务端发给客户端的审批请求：`item/permissions/requestApproval`、`mcpServer/elicitation/request`。
- 有共享的本地 daemon（`codex agents`、`codex remote-control`、`~/.codex/app-server-control/*.sock`）。
- 文档**没有确认**第三方客户端能否旁观 TUI 正在跑的会话。
- 【推断】Sotty 远期可以做"Codex 原生面板"：直接当 app-server 客户端，自己渲染。或者用 `codex --remote unix://…` 让 TUI 和 Sotty 共用同一个 daemon，从而订阅事件。这条路比 hook 信息更全（有审批请求和 item 流），但属于 experimental 协议。

---

## 4. 已有终端和工具的做法

| 工具 | 检测 agent 的方式 | 状态来源 | 通知 | 会话恢复 | 来源 |
|---|---|---|---|---|---|
| **Otty**（本机已安装，代码可读） | hook 带 `agent-pid=$PPID`，Otty 沿该 pid 的祖先链匹配 pane；hook 先上报 `cwd`，可在映射建立前就定位 pane | Claude 和 Codex 的 hooks → `otty-cli state:claude session-id=… state=processing\|idle\|awaiting\|error cwd=… bypass=… agent-pid=… error-kind=…`，经 Unix socket 上报 | 自己发 | 提供 Resume/Fork，用 hook 得到的 session_id 调 `claude --resume` | 【观察】`/Applications/Otty.app/Contents/Resources/agent-integration/{claude,codex}/otty-hook.sh` |
| **cmux** | pane 内环境变量；hook 调 `cmux notify` | hooks（Stop/SubagentStop）；`cmux set-status/clear-status` | 解析 **OSC 9/99/777**，pane 出现蓝色提示环，Cmd+Shift+U 跳到未读 | — | S25 |
| **Herdr** | **前台进程识别**，加上读取 pane 底部屏幕快照，用 TOML manifest 规则判定 idle/working/blocked；OSC 标题和进度作为证据；`HERDR_AGENT` 包装 | 装了集成（`herdr integration install claude\|codex`）时优先用其上报；`herdr pane report-agent <pane> --state` | done 作为"未查看"的注意力状态 | — | S29,S4 |
| **Warp** | 自动识别受支持的 CLI agent（具体机制未公开） | Claude 和 OpenCode 用 Warp 插件，Codex 用"原生配置改动"（推断是 notify 或 tui 通知） | tab 上的状态和通知 | 第三方 agent 不进 Warp 的会话面板 | S26 |
| **iTerm2** | — | OSC 21337 Session Status，`it2` 工具；文档称 Claude Code 集成用它显示 thinking/waiting/done | 已有 OSC 9 | — | S27 |
| **Ghostty / Rex（Superlogical）** | — | **OSC 7501**：libghostty 有实现（PR），Rex 有完整实现（session picker 标记、tab spinner、Lua 事件 `terminal.program_status_changed`） | 规范建议由终端决定 | — | S2,S4 |
| **Claude Squad** | 每个会话一个 tmux session 加 git worktree | 定期 `tmux capture-pane -p -e -J`，对内容做 SHA-256 判断是否有变化；用字符串 `"No, and tell Claude what to do differently"` 判断是否在等确认（auto-yes 也靠它） | — | tmux 会话本身即持久化 | S28 |
| **Zed / Intelligent Terminal（ACP）** | 编辑器把 agent 作为子进程启动，通过 stdio JSON-RPC（Agent Client Protocol）通信；Claude Code 和 Codex 走 adapter | 结构化事件 | — | 由 adapter 实现 | S30（二手为主） |
| **Conductor** | 本次未核实（印象中是 GUI 加 worktree，用 SDK 直接驱动 agent） | — | — | — | 未核实 |

**从这些工具得到的经验**：
1. **屏幕解析很脆弱**：Herdr 3 个月内为 Claude 改了 10 次规则【S4】；Claude Squad 依赖一句 UI 文案。只能作为最后的兜底。
2. **只靠 hooks 不完整**：Herdr 指出 Claude hooks 会漏掉"权限被批准"、Esc 中断等转换【S29】。Claude 没有 Interrupt 事件，Codex 有。OSC 7501 规范要求程序在中断时报告 `idle`，正好补上这个缺口。
3. **Otty 记录的坑都很有用**，Sotty 应该直接吸收：
   - Stop 事件触发时 `background_tasks` 里可能还有运行中的 subagent，这时不能判为 done，否则每个 subagent 都会触发一次假的"完成"通知。
   - 子 agent 调用 `claude -p` 时，它的 hook 会在同一个 pane 的进程树里触发，需要用 agent-pid 区分，避免短命的 session_id 覆盖真正的那个。
   - Grok 等其他 CLI 会读取 `~/.claude/settings.json` 并执行其中的 hook，需要识别并排除（Otty 用 `GROK_HOOK_NAME` 判断）。
   - hook 必须后台化执行、吞掉所有错误，终端没有运行时不能影响 agent。
   - 可以从 agent 进程的 argv 读取 `--dangerously-skip-permissions`，标记 bypass 模式。
4. **socket 加 CLI 是通用做法**：cmux、Herdr、Otty 都用这种模式。Mitchell 指出它的缺点是 SSH 和容器内无效，这也是 OSC 7501 出现的原因【S4】。两者应该互补。

---

## 5. 本机只读观察小结

- `~/.claude/`：`projects/`（每个 cwd 一个目录，内有 `<uuid>.jsonl` 和 `memory/`）、`sessions/`（每个运行中进程一对 `<pid>.json` 和 `<pid>.<hash>.key`）、`session-env/<uuid>/`、`jobs/`、`daemon/`、`daemon.log`、`shell-snapshots/`、`file-history/`、`paste-cache/`、`history.jsonl`、`settings.json`、`statusline*.sh`、`plugins/`、`skills/`、`telemetry/`。本机没有 `ide/` 目录。
- `~/.claude/settings.json` 的顶层键：`env`、`model`、`hooks`、`statusLine`、`enabledPlugins`、`extraKnownMarketplaces`、`modelSettings`、`pluginConfigs`、`theme`、`autoCompactEnabled`、`remoteControlAtStartup`、`inputNeededNotifEnabled`、`agentPushNotifEnabled` 等。
  - `hooks` 的结构是 `{<Event>: [{matcher?, hooks: [{type:"command", command}]}]}`。本机为 PermissionRequest、PreToolUse、PostToolUse、SessionStart、Stop、StopFailure、UserPromptSubmit 配置了 hook，**全部是 Otty 写入的**（每个事件有 claude 和 grok 两条）。
- `~/.codex/`：`sessions/YYYY/MM/DD/rollout-*.jsonl`、`archived_sessions/`、`session_index.jsonl`、`config.toml`（含 `notify`、`[features] hooks=true`、`[tui] status_line=[…]`、`[hooks.state]`、`[projects.*]`、`[mcp_servers.*]` 等）、`hooks.json`、多个 `*.sqlite`、`ipc/ipc.sock`、`app-server-control/`、`app-server-daemon/`、`auth.json`（凭据，未读）。
- 用户给 `claude` 和 `codex` 都配置了 shell alias，带权限绕过参数。【推断】**Sotty 不能假设命令行是裸的 `claude`**。识别 agent 应该看进程的 exe 路径，Claude 是 `~/.local/share/claude/versions/<ver>`，Codex 是 node wrapper 加 vendor 下的原生 `codex` 二进制。不能只看用户输入的命令字符串。

---

## 6. 对 Sotty 终端内核的设计要求清单

### 6.1 VT 解析：必须支持的 OSC 和 DCS

| 序列 | 要求 | 优先级 | 依据 |
|---|---|---|---|
| **OSC 7501**（report 和 `?` 查询） | 完整实现规范 rev 0.4：key=value 用 `:` 分隔；ST 或 BEL 结尾；`state`/`id`（路径，最多 8 层）/`kind`/`progress`/`app`/`title`/`msg`（后两者为 base64）；每个终端最多 256 条记录（至少支持 64），按 LRU 淘汰；遇到 OSC 133;A 或进程退出时丢弃 working/blocked（可同时丢 idle），保留 done/error；RIS 清空，DECSTR 不清；长度超限或 base64 非法时整条丢弃；**应答查询**：`OSC 7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth ST`，结尾与查询所用的终止符一致；查询后紧跟的 DA1 必须照常应答。安全要求：msg 和 title 解码后若含控制字符则拒收，并清除 bidi 字符 | P0 | S2,S3,S20 |
| OSC 0/1/2 标题 | 解析，区分 icon title 和 window title；只作展示和启发式信号；提供"agent 标题 spinner 去除"的展示选项 | P0 | S6,S21 |
| OSC 9 | 先判断是否 `9;4;st;pr`（ConEmu 进度），否则当 iTerm2 风格通知 `9;msg` | P0 | S1,S12 |
| OSC 9;4 | 状态取值 0 清除、1 设定、2 错误、3 不定、4 暂停，进度 0–100；映射为 tab 进度；收到 OSC 7501 后，按规范 SHOULD 忽略 9;4 对根记录的影响，直到 RIS | P0 | S2,S6 |
| OSC 777;notify;title;body | 通知 | P0 | S1,S25 |
| OSC 99（kitty 通知） | 至少实现基础字段 `i`、`d`、`p`、`e`，以及分片 | P1 | S1,S25 |
| BEL | 作为 attention 信号：tab 角标或可选声音，需要节流 | P0 | S6,S21 |
| OSC 21337 | 解析 `status`/`indicator`/`detail` 作为状态补充；Codex 只在 iTerm2 下发，但 Sotty 若将来被识别为 iTerm2 兼容终端就会收到 | P2 | S20,S27 |
| OSC 133 A/B/C/D（FinalTerm） | **必须**：命令边界、退出码，同时是 OSC 7501 生命周期的触发器 | P0 | S2 |
| OSC 7（cwd） | 必须：pane cwd、会话恢复、匹配 hook 的 cwd | P0 | — |
| OSC 8 超链接 | 必须 | P0 | S8,S12 |
| OSC 52 剪贴板 | 写入需要用户授权策略，读取默认关闭 | P1 | S5,S12 |
| OSC 10/11/12、OSC 4 查询 | 应答前景、背景、光标颜色和调色板（主题自动识别）【推断】 | P1 | S5 |
| DCS tmux passthrough | 不需要（那是 tmux 的职责），但要保证 tmux 内层发出的透传内容能正确解析 | — | S5,S21 |

### 6.2 模式和能力探测（必须正确应答，否则 CLI 会降级或猜错）

- **DEC 2026 同步输出**：BSU/ESU（`CSI ? 2026 h/l`），并通过 DECRQM `CSI ? 2026 $ p` 正确应答，返回 `CSI ? 2026 ; 1|2 $ y`。【S12,S13】
- **kitty keyboard protocol**：`CSI ? u` 查询、`CSI > flags u` push、`CSI < u` pop、`CSI = flags ; mode u`。至少支持 flags 1（disambiguate）、2（event types）、4（alternate keys）。push/pop 栈要随主屏和 alt screen 切换分别维护；**进程退出或 OSC 133;D 时兜底重置**。另外支持 xterm modifyOtherKeys（`CSI > 4 ; 2 m`），以兼容 tmux 路径。【S5,S12,S20】
- **bracketed paste**（2004）、**focus reporting**（1004）、**SGR mouse**（1006，以及 1000/1002/1003）、**alt screen**（1049）、DECSCUSR 光标形状。
- **DA1/DA2/XTVERSION**（`CSI > q`）：应答时报告 Sotty 的名字和版本。【推断】未来 CLI 可能改用 XTVERSION 识别终端（对 SSH 场景更友好）。
- **kitty graphics protocol**（含 Unicode placeholder）：P2，Claude 的 mods 图片会用到【S13】。
- Unicode 宽度：Braille spinner（U+2800 段）、`✳`、emoji 的宽度计算要与 CLI 一致，否则 TUI 画面会错位。

### 6.3 终端身份（TERM_PROGRAM）策略

- 【事实】两个 CLI 的通知、进度条、OSC 21337、键盘标志等都按 `TERM_PROGRAM` 白名单开关【S6,S20,S21】。
- 【推断，需要决策】有三个选项：
  1. 设 `TERM_PROGRAM=Sotty`（诚实），只依赖 OSC 7501 和 hooks。缺点是拿不到 Claude 的 OSC 9;4 和 OSC 777 通知。
  2. 伪装成 `ghostty`。能拿到全部信号，但会继承 Ghostty 的特定 workaround（比如 Codex 对 Ghostty 不开 REPORT_EVENT_TYPES），而且有伦理和兼容风险。
  3. **推荐**：默认选项 1，同时设置 `TERM=xterm-256color`（或自带 terminfo 的 `xterm-sotty`）和 `COLORTERM=truecolor`。另外提供"兼容身份"实验开关（按 profile 生效）。中期向 Anthropic 和 OpenAI 提交，把 Sotty 加入白名单。
- 由于 Claude 对 OSC 7501 先探测后发送，只要 Sotty 正确应答 `OSC 7501;?`，**即使身份是未知终端也能拿到状态**。这是选项 1 可行的关键依据。

### 6.4 Shell integration（Sotty 自带，zsh/bash/fish）

- 发 OSC 133 A/B/C/D（D 带退出码）和 OSC 7。
- **在 preexec 阶段上报完整命令行**。可用 kitty 风格的 `OSC 133;C;cmdline_url=…`，或 Sotty 私有序列，内容 base64 编码。这样 Sotty 能知道用户是不是运行了 `claude --resume X` 或 `codex resume Y`。注意 alias 展开的问题：zsh 的 preexec 第 3 个参数是展开后的命令。
- 向每个 pane 注入环境变量：`SOTTY_PANE_ID`（稳定 UUID，跨重启保持）、`SOTTY_SOCKET`（socket 路径）、`SOTTY_TOKEN`（每个 pane 的随机 token，用于鉴权和防伪造）、`TERM_PROGRAM=Sotty`、`TERM_PROGRAM_VERSION`。
  - 【推断】hook 继承 agent 进程的环境，因此在 hook 里就能直接拿到 `SOTTY_PANE_ID`。这比 Otty 沿 pid 祖先链匹配更直接，但 pid 匹配仍要保留作兜底，比如 agent 由 tmux 或 nohup 启动、或者环境被清理时。
- 可选：`sotty` 函数或 alias 包装器 `sotty run claude …`。由 Sotty 启动时可以加 `--session-id <预生成 UUID>` 和 `-n <name>`，从源头确定身份【S15】。

### 6.5 进程识别（内核层，不需要任何安装）

- 对每个 pty master 调用 `tcgetpgrp()` 获取前台进程组；macOS 上用 `proc_pidinfo` 或 `sysctl KERN_PROC` 获取 exe 路径、argv 和父子关系。按事件驱动（pty 有输出时）或低频轮询（约 1Hz）更新。
- 识别规则：
  - Claude：exe 位于 `…/claude/versions/<ver>`，或进程名为 `claude`。
  - Codex：node wrapper，或 `@openai/codex-*/vendor/*/bin/codex`。要深入到子进程找原生二进制。
  - 版本号可以从路径中解析。
- 拿到 Claude 的 pid 后读 `~/.claude/sessions/<pid>.json`（字段见 §2.4，【观察】未文档化）。必须容错，**禁止读取 `.key` 文件**。
- 可周期性调用 `claude agents --json` 来交叉校验和获取 `waitingFor`。这是官方稳定接口，但每次要启动一个进程，开销较大。建议只在会话面板打开时，或每 5–10s 调用一次。
- 读取 argv 中的 `--dangerously-skip-permissions`、`--permission-mode` 等，标记风险模式（参考 Otty）。

### 6.6 本地控制接口（Unix socket 加 `sotty` CLI）

**Socket**
- macOS 路径：`~/Library/Application Support/Sotty/sotty.sock`；Linux：`$XDG_RUNTIME_DIR/sotty/sotty.sock`。
- 权限 0600，所在目录 0700。另外校验每个 pane 的 token（参考 Claude IDE 锁文件的 0600 + token 模式【S10】）。
- 协议：NDJSON 上的 JSON-RPC 2.0，带版本号字段。

**`sotty` CLI**：一个小而快的原生二进制，启动时间应小于 5ms。hook 每个事件都会调用它，必须非阻塞、失败时静默。

```
sotty agent event --agent claude|codex --event <hook_event_name> [--stdin-json]   # 直接把 hook 的 stdin JSON 转发给 Sotty，由 Sotty 解析（hook 脚本保持极薄，便于 Codex 的 hash 信任）
sotty agent report --state idle|working|blocked|done|error [--kind permission|question|auth] [--session-id …] [--agent-pid …] [--msg …]
sotty notify --title … --body … [--pane …]
sotty pane set-title|set-badge|set-progress …
sotty session list --json          # 列出 Sotty 视角下所有 pane 的 agent 会话（供脚本和其他工具使用）
sotty session rename <pane|session> <name>
sotty statusline -- <用户原有 statusline 命令>    # 包装器：转发 stdin JSON 给 Sotty 后执行原命令
sotty codex-notify -- <原 notify argv>            # Codex notify 的链式转发器
```

- 关键设计：**hook 脚本只做转发，把原始 JSON 交给 Sotty 解析**。好处有三点：Codex 的 hash 信任不会因 Sotty 升级而失效；字段变化只需改 Sotty 本体；一个入口覆盖所有事件。
- 反向通道（Sotty 到 agent）：目前没有官方 API。【推断】可行手段有三种：
  - 向 pty 写入按键，比如 `/rename x\r`。脆弱，需要用户确认。
  - Claude 的 `claude --resume <id> "prompt"` 只对后台会话发送 prompt【S7】。
  - Codex 的 `codex queue` 或 app-server `turn/start`。
  - MVP 阶段只读即可。

### 6.7 Hook 安装器

- **Claude Code**，三种方式：
  - 首选：打包成 **Claude Code 插件**（plugin 自带 hooks，可用 `CLAUDE_PLUGIN_ROOT`，Warp 也是用插件做 Claude 通知的【S26】），可以一键安装和卸载。
  - 次选：合并到 `~/.claude/settings.json`，每条带可识别的标记，便于幂等更新和卸载。本机 Otty 的做法是在 command 中带 app 路径；它在 Codex 的 hooks.json 里用了自定义字段 `_otty`，Claude 的 settings.json 中是否能加自定义字段需要验证。
  - 第三种：Sotty 启动时用 `--settings <sotty-hooks.json>` 临时注入。不改用户文件，但 resume 时也必须再传一次【S7】。
- 订阅的事件：SessionStart、UserPromptSubmit、PreToolUse、PostToolUse、PostToolUseFailure、PermissionRequest、Notification、Stop、StopFailure、SubagentStart、SubagentStop、PreCompact、PostCompact、CwdChanged、SessionEnd，全部设为 `async: true`。
- **Codex**：写入 `~/.codex/hooks.json`。事件包括 SessionStart、UserPromptSubmit、PreToolUse、PermissionRequest、PostToolUse、Stop、Interrupt、SubagentStart、SubagentStop、SessionEnd。确保 `[features] hooks = true`。**引导用户在 Codex 里运行 `/hooks` 完成信任**。兜底方案是在 `notify` 上链式挂 `sotty codex-notify`。
- 安装器必须展示 diff，并支持一键卸载，不能破坏用户已有的 hook（本机同时存在 Otty 的 hook）。

### 6.8 状态机与多源融合

每个 pane 有一个 `AgentState`，信号源按可信度从高到低排列：

1. hook 事件（Sotty socket，带 session_id 和 agent pid）
2. OSC 7501（带 app，Claude 还可能带 msg 和 id 子树）
3. `claude agents --json`，以及 `~/.claude/sessions/<pid>.json` 的 status 字段
4. OSC 9;4 进度、OSC 21337
5. OSC 0/2 标题中的 spinner 或 `✳`（启发式）
6. 屏幕或输出活跃度（最后兜底，默认关闭）

| 事件 / 信号 | → Sotty 状态 |
|---|---|
| SessionStart / OSC 7501 idle | `idle`（就绪） |
| UserPromptSubmit / PreToolUse / OSC 7501 working / 9;4 st=1或3 | `working`（思考或工具执行中，可附 tool_name） |
| PermissionRequest / Notification(permission_prompt) / OSC 7501 blocked kind=permission | `blocked(permission)` |
| Notification(idle_prompt、elicitation_*) / Codex approval / OSC 7501 blocked kind=question | `blocked(question)` |
| OSC 7501 blocked kind=auth / Notification(auth_*) | `blocked(auth)` |
| Stop（且 `background_tasks` 中**没有**运行中的 subagent）/ OSC 7501 done / Codex task_complete | `done`，tab 未被查看时变为 unread；用户查看后回到 `idle` |
| Stop（仍有运行中的 subagent） | 保持 `working` |
| StopFailure(error=…) / OSC 7501 error / 9;4 st=2 | `error(kind)` |
| Codex Interrupt / OSC 7501 idle（中断后） | `idle` |
| SessionEnd / agent 进程退出 / OSC 133;A | 解除绑定；按规范丢弃 working 和 blocked，保留 done 和 error |

- 冲突处理：同一个 pane 内以"最近且可信度最高"的信号为准。hook 有 session_id 时，用它校验 OSC 来源，排除嵌套的 `claude -p`（用 agent-pid 判断）。
- 通知去重：同一次"完成"可能同时收到 Stop hook、OSC 7501 done、OSC 9/777 和 BEL。按 `(pane, turn)` 在约 2s 窗口内合并。**只在 pane 不可见或窗口失焦时提醒**，这与两个 CLI 的 `unfocused` 语义一致，前提是 Sotty 正确上报 focus 事件。

### 6.9 会话元数据模型草案

```rust
/// 一个 pane 当前（或最近）绑定的 agent 会话
struct AgentSession {
    // 身份
    sotty_session_id: Uuid,          // Sotty 内部稳定 ID
    pane_id: Uuid,                  // SOTTY_PANE_ID，跨重启保持
    agent: AgentKind,               // Claude | Codex | Other(app 字符串，来自 OSC 7501 的 app)
    agent_version: Option<String>,  // 来自 exe 路径、hook 或 statusline
    native_session_id: Option<String>, // Claude: session UUID；Codex: thread UUID
    transcript_path: Option<PathBuf>,  // hook 的 transcript_path，或 rollout 路径
    agent_pid: Option<u32>,
    launch_argv: Vec<String>,       // 来自进程表或 preexec 的 cmdline（脱敏）
    cwd: PathBuf,
    project_root: Option<PathBuf>,  // CLAUDE_PROJECT_DIR / git 根目录
    git_branch: Option<String>,

    // 命名
    name: Option<String>,           // 用户在 Sotty 中设定的名字（若同步成功，与 agent 的 custom title 一致）
    name_source: NameSource,        // SottyUser | AgentUser(/rename,-n) | AgentGenerated(ai-title) | Derived(my-app-3f)
    agent_display_name: Option<String>,

    // 状态
    state: AgentState,              // Idle | Working{tool:Option<String>, progress:Option<u8>} | Blocked{kind} | Done{unread:bool} | Error{kind:Option<String>}
    state_source: SignalSource,     // Hook | Osc7501 | AgentsJson | SessionsFile | Osc94 | Title | Heuristic
    state_since: Timestamp,
    status_tree: Vec<StatusRecord>, // OSC 7501 的 id 子记录（subagent / 子任务）
    permission_mode: Option<String>,// default/plan/acceptEdits/auto/bypassPermissions…
    bypass: bool,
    last_message_preview: Option<String>, // last_assistant_message 截断（可选，涉及隐私，默认不持久化）
    context_used_pct: Option<f32>,  // 来自 statusline
    cost_usd: Option<f64>,

    // 生命周期
    started_at: Timestamp,
    last_activity_at: Timestamp,
    ended_at: Option<Timestamp>,
    resume_command: Option<Vec<String>>, // 例如 ["claude","--resume",id] / ["codex","resume",id]
}
```

- **持久化**：Sotty 自己的会话库存放在 `~/Library/Application Support/Sotty/sessions.sqlite`，保存 pane 布局与 `AgentSession` 的绑定。**不复制转录内容**，只存指针（`native_session_id`、`transcript_path`）。
- **跨重启恢复**：
  1. 恢复窗口和 tab 布局，cwd 用 OSC 7 记录的值。
  2. 对上次绑定了 agent 会话的 pane，显示"恢复 <name>"按钮，或自动执行 `claude --resume <uuid>` / `codex resume <uuid>`。
  3. resume 时，要把原来启动时用到的 `--settings`、`--add-dir` 等参数一并带上。官方说明这些参数不会自动恢复【S7】。
- **命名同步**：
  - Sotty 启动 agent 时：Claude 传 `-n`；Codex 可以在首个 SessionStart 后提示用户执行 `/rename`，或者在用户确认后由 Sotty 代为输入。
  - 用户在 agent 内改名时：Claude 的变化可以从 statusline 的 `session_name`、`sessions/<pid>.json` 的 `name`、jsonl 中的 `custom-title` 获知；Codex 的从 `session_index.jsonl` 获知（可 watch 文件尾部）。
  - Claude 的 SessionStart hook 可以返回 `sessionTitle`，从而**把 Sotty 中预设的名字写进 Claude**【S1】。这是目前唯一官方支持的"外部给 Claude 会话命名"途径，但只在 startup、resume、fork 时生效。

### 6.10 tmux、SSH 和远程

- 【事实】在 tmux 内，Claude 判断 OSC 7501 支持时检测的是 tmux 本身，`allow-passthrough` 对此无效【S3】；OSC 9 和 9;4 则需要 passthrough【S5】。
- 【推断】Sotty 若想在 tmux 内也拿到状态，要么等 tmux 支持 OSC 7501，要么依赖 hooks（socket 只在本机可达）。
- SSH 场景下 socket 无法到达。OSC 7501 是唯一能跨 SSH 传递状态的通道，这正是它的设计目标【S4】。远程 hook 的问题可以留到后期，例如通过 OSC 7501 子记录，或提供一个经 pty 回传的 Sotty 私有 OSC。注意 Claude 的 `terminalSequence` 白名单不允许 hook 发自定义 OSC【S1】。

### 6.11 架构影响小结（给内核设计的直接输入）

1. `sotty-term`（VT 解析层）：在 OSC 分发表里加入 7501、9（含 9;4）、99、777、21337、133、7、8、52、10/11，以及 BEL 事件。能力查询的应答（DECRQM、kitty keyboard、DA、XTVERSION、OSC 7501;?、颜色查询）要放在独立模块，并有单元测试。kitty keyboard 栈要和屏幕状态绑定。
2. **新增"程序状态存储"子系统**：每个 terminal 一份 OSC 7501 记录树。它与 hook 事件、进程识别结果合并成每个 pane 的 `AgentState`，通过事件总线发给 UI（tab 角标、侧栏、通知中心）。
3. **新增 `sotty-ipc` crate**：Unix socket 服务端加 `sotty` CLI，后者与 GUI 分离，要求极快启动。
4. **新增 `sotty-agents` crate**：负责进程树探测、Claude/Codex 适配器（解析 hook JSON、读取 sessions、调用 `claude agents --json`、监听 `session_index.jsonl`）、hook 安装器和会话库。
5. **PTY 层**：要能快速拿到前台进程组；向 pane 注入环境变量；shell integration 脚本随 app 分发。

---

## 7. 事实与推断对照：待原型验证的问题

> 2026-10-20 更新：第 1、2、3 项已经用真实录制验证过，结果见 `recordings-2026-10-20.md`。

| # | 待验证问题 | 当前依据 | 验证方法 |
|---|---|---|---|
| 1 | Claude 实际发出的 OSC 7501 字段（是否带 `app=claude`、`msg`、`id` 子记录、`kind`） | 只有 changelog 和文档描述【S3】，没看到实际报文 | 写一个最小 pty 录制器：应答 `OSC 7501;?`，运行 `claude` 并记录输出 |
| 2 | Claude 的探测序列具体是什么（OSC 7501;? 加 DA1？） | 文档说 "checks for support"【S3】 | 同上 |
| 3 | Codex 哪个正式版本开始带 OSC 7501 | main 源码有，本机 0.162.0 无【S20, 观察】 | 跟踪 release notes |
| 4 | hook 进程是否继承 `SOTTY_*` 环境变量 | Otty 和 cmux 的实践间接支持 | 用原型 hook 打印 env |
| 5 | `~/.claude/sessions/<pid>.json` 中 `status` 的完整取值，以及更新时机 | 本机只见到 idle 和 busy【观察】 | 运行时 watch 该文件 |
| 6 | Claude IDE 锁文件的 schema | 文档只给出路径和鉴权头【S10,S11】 | 安装 VS Code 扩展后观察 |
| 7 | `terminalSequence` 中 OSC 777 和 OSC 9 能否携带任意 payload（用于 hook 经 pty 回传给 Sotty） | 文档只列出白名单前缀【S1】 | 原型测试 |
| 8 | 不在白名单中的终端是否完全收不到 Claude 的 OSC 9;4 | 文档列了 3 个终端【S6】 | 原型测试；考虑提交 issue 争取加入名单 |
| 9 | Codex app-server 能否旁观 TUI 正在跑的会话 | 文档未确认【S24】 | 试验 `codex --remote unix://` |
| 10 | Conductor 和 Warp 的具体检测机制 | 未公开或未核实 | 低优先级 |

---

## 来源

- S1 Claude Code Hooks reference：https://code.claude.com/docs/en/hooks （含 "Emit terminal notifications" 和 `terminalSequence` 白名单章节）
- S2 Program Status Protocol (OSC 7501) spec rev 0.4（2026-10-10）：https://www.superlogical.com/rex/docs/build/program-status ；Go 实现：https://pkg.go.dev/tuios.dev/progstatus
- S3 Claude Code terminal config，"See session status in your terminal"：https://code.claude.com/docs/en/terminal-config
- S4 Mitchell Hashimoto, "Program Status Protocol (OSC 7501)"（2026-10-06）：https://mitchellh.com/writing/program-status-osc7501 ；HN：https://news.ycombinator.com/item?id=49984159
- S5 Claude Code terminal config（Shift+Enter、通知、tmux、fullscreen）：https://code.claude.com/docs/en/terminal-config
- S6 Claude Code settings reference（`preferredNotifChannel`、`terminalProgressBarEnabled`、`terminalTitleFromRename`）：https://code.claude.com/docs/en/settings-reference
- S7 Claude Code sessions：https://code.claude.com/docs/en/sessions
- S8 Claude Code statusline：https://code.claude.com/docs/en/statusline
- S9 Claude Code agent view（`claude agents --json`、jobs、daemon）：https://code.claude.com/docs/en/agent-view
- S10 Claude Code VS Code（IDE MCP server、锁文件、鉴权头）：https://code.claude.com/docs/en/vs-code
- S11 Claude Code JetBrains：https://code.claude.com/docs/en/jetbrains
- S12 Claude Code changelog（2.1.295 加入 OSC 7501；kitty、sync、OSC 9;4 等修复）：https://code.claude.com/docs/en/changelog
- S13 Claude Code env vars（`CLAUDE_CODE_SESSION_ID`、`CLAUDECODE`、`CLAUDE_CODE_DISABLE_TERMINAL_TITLE`、`CLAUDE_CODE_FORCE_SYNC_OUTPUT`）：https://code.claude.com/docs/en/env-vars
- S14 Claude Code fullscreen：https://code.claude.com/docs/en/fullscreen
- S15 Claude Code CLI reference：https://code.claude.com/docs/en/cli-reference ，以及本机 `claude --help`（2.1.303）
- S16 Claude Code `.claude` directory：https://code.claude.com/docs/en/claude-directory
- S18 Codex Hooks：https://learn.chatgpt.com/docs/hooks （原 developers.openai.com/codex/hooks，308 跳转）
- S19 Codex 源码 `codex-rs/hooks/src/legacy_notify.rs`、`codex-rs/tui/src/chatwidget/notifications.rs`：https://github.com/openai/codex
- S20 Codex 源码 `codex-rs/tui/src/terminal_program_status.rs`、`tui/src/tui/keyboard_modes.rs`、`tui/src/terminal_title.rs`、`terminal-detection/src/lib.rs`：https://github.com/openai/codex （2026-10-19 main）
- S21 Codex 源码 `codex-rs/tui/src/notifications/{mod,osc9}.rs`，以及 Codex config reference：https://learn.chatgpt.com/docs/config-file/config-reference
- S22 Codex 源码 `codex-rs/rollout/src/session_index.rs`、`rollout_file_name.rs`；本机 `codex resume --help`（0.162.0）
- S23 Codex config reference（`tui.terminal_title`、`tui.notification_method`、`tui.notification_condition`、`tui.alternate_screen`）：同 S21
- S24 Codex app-server：https://learn.chatgpt.com/docs/app-server
- S25 cmux notifications：https://cmux.com/docs/notifications
- S26 Warp third-party CLI agents：https://docs.warp.dev/agent-platform/cli-agents/overview/
- S27 iTerm2 Session Status（OSC 21337）：https://iterm2.com/documentation-session-status.html （本次 WebFetch 遇到 429，内容来自搜索摘要）
- S28 Claude Squad：https://github.com/smtg-ai/claude-squad ，源码 `session/tmux/tmux.go`
- S29 Herdr agents：https://herdr.dev/docs/agents/
- S30 Zed ACP registry：https://zed.dev/blog/acp-registry （以及若干二手资料）
- S31 Herdr 相关 issue（二手镜像）：https://claudeissues.com/issue/68643-osc-title-not-emitting-idle-marker-after-turn-ends-breaks-herdr-status-detection
- 本机观察：`~/.claude/`、`~/.codex/` 目录结构与字段名；`/Applications/Otty.app/Contents/Resources/agent-integration/{claude,codex}/otty-hook.sh`（第三方终端 Otty 的 hook 脚本）
