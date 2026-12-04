# sotty-agents 设计：agent 识别和状态融合

> 作者：开发人员 3（sotty-aa）· 2026-10-20 · 代码：`crates/sotty-agents`，接入在 `crates/sotty-app/src/{pane,probe,ipc}.rs`
>
> 依据：`docs/research/agent-cli-integration.md`（下称"调研"）§2–§6，`docs/research/recordings-2026-10-20.md`（下称"录制"）。
> 标注沿用调研的约定：【事实】有来源，【观察】是本机看到的，【推断】是设计判断，需要实测。

## 1. 要回答的问题

每个 pane（v1 一个 tab 一个 pane）：
- 前台跑的是不是 agent，是哪一个（Claude Code、Codex、别的）；
- 它现在处在哪个状态：空闲、工作中、等用户处理、做完了、出错了；
- 一些附带信息：session id、名字、是否带着绕过权限确认的参数、给人看的提示（比如 "approve Bash: …"）。

tab 上的图标和以后的通知、会话面板都从这里派生，所以 agent 状态只在这里建模一次。

## 2. 三路信号

> **第一版只用 OSC 7501 和进程探测（用户决定，2026-10-20）。** 不做 hook 安装器，也不引导用户装 hook。hook 的解析（`hooks.rs`）、融合规则里和 hook 有关的部分、`sotty agent event` 都保留，用户自己配了 hook 时照常生效，但不在第一版的验收范围里。下文写 hook 的部分是为以后留的设计。

| 来源 | 怎么拿到 | 能说明什么 | 缺点 |
|---|---|---|---|
| hook 上报 | agent 的 hook 调用 `sotty agent event`，经 sotty-ipc 送到 app | 信息最全：每个事件、session id、权限请求、错误原因 | 要用户装 hook，Codex 还要 `/hooks` 信任【事实，调研 §3.4】；会漏掉一些转换，比如 Claude 被 Esc 中断没有对应的 hook【事实，调研 §4 引 Herdr】 |
| OSC 7501 | 内核解析，作为 `TermEvent::ProgramStatus` 送到 app | 两个 CLI 自己发，不用装任何东西，SSH 里也能用【事实，调研 §0】 | 只有状态和简短 msg；Codex 0.162.0 还不发，录制用的 0.163.0 已经发【观察，调研 §0、录制】；目前要等 sotty-vt M2 |
| 进程表和 Claude 会话文件 | 后台线程按 PTY 的前台进程组列进程；读 `~/.claude/sessions/<pid>.json` | 有没有 agent、是哪一个、pid、版本、是否 bypass；会话文件还有 session id、名字、busy/idle | 状态只有粗略的 busy/idle；会话文件是未文档化的内部格式【事实，调研 §2.4】 |

三路都先翻译成同一个模型（`AgentState`：Idle / Working / Blocked(原因) / Done / Error(原因)），再由每个 pane 一个的 `PaneAgent` 融合。翻译和融合都不碰时钟，时间由调用方传入，所以测试是确定性的。

## 3. 各路信号的翻译

### 3.1 hook（`hooks.rs`）

| 事件 | 状态 | 理由 |
|---|---|---|
| SessionStart | Idle，并且换绑 session id、丢掉旧会话的状态 | startup、resume、clear 都会发；之后是一个新会话【事实，调研 §2.1】 |
| UserPromptSubmit、Pre/PostToolUse、PostToolUseFailure、PostToolBatch、SubagentStart、Pre/PostCompact | Working | 都发生在一轮工作中间 |
| PermissionRequest | Blocked(Permission) | |
| Notification | 按 `notification_type`：permission_prompt → Blocked(Permission)；idle_prompt、elicitation_*、agent_needs_input → Blocked(Question)；auth 开头（auth_success 除外）→ Blocked(Auth)；agent_completed → Done；其他不改 | 取值来自调研 §2.1 |
| Elicitation | Blocked(Question) | MCP 在等用户输入 |
| Stop | Done；**但 `background_tasks` 里还有没结束的 subagent 时保持 Working** | Otty 踩过的坑：否则每个 subagent 都会触发一次假的"完成"【事实，调研 §4】。只算 subagent：后台的 Bash 任务（dev server）可以一直跑，算上它这一轮永远到不了 Done。字段格式没有文档：类型看 `type`/`kind`/`task_type` 里有没有 "agent"，认不出类型的不算；subagent 没标明 completed/done/failed/stopped/cancelled（包括没有 status）算还在跑【推断，待录制核实】。即使这里判错，随后的 OSC done 过了窗口也会生效（规则 1） |
| StopFailure | Error(`error` 字段) | 带原因，比如 rate_limit |
| SessionEnd | 清掉状态 | |
| Codex Interrupt | Idle | 用户中断后回到空闲；Claude 没有这个事件【事实，调研 §3.4】 |

不认识的 agent 名（兼容 Claude hook 格式的其他 CLI）按 Claude 的事件名解释。

### 3.2 OSC 7501（`osc.rs`）

- 只看根记录（`id` 为空）。子记录是 subagent、子任务，留给以后的任务树；混进来会让 tab 状态随子任务来回跳。
- `app=claude-code` 是 Claude（不是 `claude`），`app=codex` 是 Codex【事实，录制】。
- Codex 的 blocked 不带 kind，原因记成 None，tab 上按"需要处理"显示【事实，录制】。
- 不带 id 的 `state=clear`、RIS、子进程退出，内核（sotty-vt M2）发 `Cleared`，表示这一路不再有状态【事实，录制：两个 CLI 退出时都发 clear】。带 id 的 clear 删掉那条记录和它的整棵子树，每条一个 `Removed`；根记录的 id 是空串，删子记录不影响 tab 上的状态。
- msg 作为 detail；title 是会话名，不顶上去（sotty-10 10-26 定）。Claude 在 working 状态下也可能带 msg【事实，录制】。
- Claude 一轮结束、只剩后台 shell 在跑时，根记录不报 done，一直报 working，msg 是 "1 shell still running" / "N shells still running"，shell 跑完才报 done【事实，录制 2.1.328，2026-11-19】。Sotty 把 Claude 的 working 加上这整句 msg 当成 done：这一轮已经结束、用户可以输入（用户 2026-11-19 定：后台任务没回来不算一个状态）。只认整句，措辞变了就照旧显示 working。后台 **agent** 没回来时 Claude 还在这一轮里（"Waiting for 1 background agent to finish"，可以 Esc），不带这句 msg，照旧是 working。同一路 done 之后又是 done 算同一轮，since 不变，看过的不会变回未读。

### 3.3 进程和会话文件（`process.rs`、`sessions_file.rs`）

- **按可执行文件路径识别，不看用户敲的命令**。理由：用户常给 claude、codex 配带权限绕过参数的 alias【观察，调研 §5】；反过来，`vim claude.md` 也不能算 Claude。
  - Claude：路径在 `…/claude/versions/<ver>` 下（版本号取自路径），或者文件名就是 `claude`。
  - Codex：原生二进制文件名是 `codex`，或者可执行文件是 `node`、argv 里有 `@openai/codex`（只看 argv 会把 `less …/@openai/codex/README.md` 也认成 Codex）。
- 前台进程组里按 pid 从小到大找第一个认得出的。【推断】真正的 agent 一般比它自己起的子进程 pid 小。
- bypass：argv 里有 `--dangerously-skip-permissions`、`--dangerously-bypass-approvals-and-sandbox`、`--yolo`，或者 `--permission-mode bypassPermissions`。
- 会话文件：**路径只由 pid 拼成 `<pid>.json`**，不会拼出同目录里存凭据的 `<pid>.<hash>.key`【事实，调研 §2.4 要求不得读取】。只打开一次，带 `O_NOFOLLOW`（`<pid>.json` 是指向 `.key` 的符号链接时打不开）和 `O_NONBLOCK`（是 FIFO 时不卡住探测线程），对 fd 做 fstat 确认是普通文件，最多读 64 KiB 加 1 字节，超限不认；文件里的 pid 和请求的不一致时不认。busy 当作 Working、idle 当作 Idle，其他值不给状态。
- 探测在后台线程上做。触发时机：pane 有输出时，同一个 pane 最多每秒一次，被限频推迟的那一次在间隔到时补上（否则最后一段输出落在窗口里时，会话文件的状态变化就收不到）；OSC 133;C（命令开始）时不受这个间隔限制，马上探测。理由：agent 工作时一定在输出；完全空闲的 pane 不花这份开销【推断，调研 §6.5 建议的事件驱动加约 1 Hz】。

## 4. 融合规则（`tracker.rs`）

每个来源只保留最近的一条信号（状态、时间、detail）。

### 规则 1：hook 和 OSC 都有状态时，取更新的；OSC 紧跟在 hook 后面时，到 hook 之后 1 秒才生效

- **为什么取更新的**：hook 会漏掉转换。最典型的是 Claude 被 Esc 中断，这时没有任何 hook，只有 OSC 7501 发出的 idle。如果总是信 hook，tab 会一直停在"工作中"。
- **为什么先等 1 秒**：同一次状态变化，两路几乎同时到达（hook 经进程、socket、主线程，OSC 经 PTY），先后顺序是随机的；窗口内先显示 hook 的，避免两路的细微差别让图标抖动。
- **窗口过了一定要让 OSC 生效**：第一版是"OSC 比 hook 晚超过 1 秒才用 OSC"，审查复现了它的 bug：hook 之后 1 秒内按 Esc，唯一的 OSC idle 落在窗口里，之后再没有信号，tab 永远停在 working（PermissionRequest 之后按 Esc 则停在 blocked）。现在 `status(now)` 按当前时间判断，`next_change(now)` 给出窗口结束的时刻，app 到点重画。
- **一轮结束时不互相覆盖**：hook 已经说 Done 或 Error，随后 OSC 的 idle/done/error 说的是同一件事，保留 hook 的结果。否则 Done 的开始时间会变（已读判断失效），或者被 idle 盖掉、未读提醒丢失；Error 的原因也会丢。
- 窗口取 1 秒【推断】：hook 这一路是毫秒级（release 下 `sotty agent event` 一次调用约 1.9 ms），1 秒足够覆盖两路的先后抖动，又短于人能察觉的状态变化。

### 规则 2：进程和会话文件只在没有任何 hook 或 OSC 信号时才用

- 理由：它们只能说 busy/idle，而且有延迟（会话文件由 Claude 自己定时写，我们约每秒才读一次）。如果让它参与"取更新的"，一次迟到的 idle 就会覆盖刚收到的 blocked。
- 它的价值在于没装 hook、内核又还不支持 7501 的时候，至少能显示"有个 Claude 在忙"。

### 规则 3：pid 或 session id 对不上的 hook 当作嵌套调用，忽略

- 理由：agent 在 pane 里调用 `claude -p` 这类子会话时，子会话的 hook 也会在同一个 pane 的环境里触发（继承了 `SOTTY_PANE_ID`），它很快就 Stop 了，会把真正那个会话误报成"完成"【事实，调研 §4 Otty 的经验、§6.8】。
- 判断：已经绑定了 pid（来自进程探测或第一条 hook），而这条 hook 的 `agent_pid` 不同；或者已经绑定了 session id，而这条 hook 的不同，并且不是 SessionStart。
- `agent_pid` 由 `sotty` 从父进程往上跳过 shell（sh、bash、zsh、dash、ksh、fish，最多 4 层）得到。hook 命令不是简单命令（`sotty agent event … || true`）时，父进程是 agent 每次新起的 sh；只取父进程的话，这类 hook 全会被当成嵌套调用丢掉（审查发现）。
- SessionStart 例外：`/clear`、resume 会让同一个 agent 换 session id，这时要换绑，而不是忽略。

### 规则 4：agent 退出、shell 重新显示提示符时，丢掉 Working / Blocked / Idle，保留 Done / Error

- 理由：OSC 7501 规范就是这样要求的【事实，调研 §6.1】。"工作中""等待"在 agent 不在之后不再成立；"做完了""出错了"是用户还没看的结果，留着。
- 触发：进程探测发现前台没有 agent 了、OSC 133;A（新提示符）、pane 的子进程退出。
- session id 一律清掉，即使 Done/Error 留着：下一个 agent 是新会话，它没配 SessionStart hook 时，旧 id 会让它的 hook 全被规则 3 丢掉（审查发现）。

### 规则 5：换了一个 agent 进程，旧状态全部作废

- 理由：上一个 agent 退出、又启动了一个（pid 变了），旧会话的状态、session id、名字都不属于新进程，留着会把旧的"完成"挂到新会话上，并让新会话的 hook 被规则 3 误判成嵌套调用。

## 5. 显示（在 sotty-app）

- **tab 图标**（用户 2026-10-22 定，图标、tooltip 和布局的全表见 sotty-app.md §6.4）：图标和关闭按钮共用 tab 右边的一格，平时显示状态，指针在 tab 上时换成 ×（用户 2026-10-26 改），标题从左边内边距直接开始。Working → spinner；Blocked（不管原因）→ 圆点；没看过的 Done → 圆点（另一种颜色）；看过的 Done → 不显示（用户 2026-11-12 定，原来是淡色的勾）；Error → 三角叹号；Idle 不显示，那一格空着。
- **bypass**：前台的 agent 带着绕过权限确认的参数启动时，不再单独画图标（原来的挂锁去掉了，用户觉得用处不大），只在有状态时写进状态的 tooltip（悬停在 tab 上、右边那一格以外的地方），另起一行 "Permissions bypassed"。Idle 时没有图标，bypass 也看不出来。只看进程探测到的 argv，不读任何配置文件；agent 退出后不再说。tooltip 每轮事件之后按指针位置和当前布局重算，tab 关闭、切换后不残留。
- **说明（msg）**：agent 给的说明（OSC 7501 的 msg，不用 title；hook 的 detail）清理过以后，写在状态 tooltip 的第二行，Working 时不写（sotty-10 10-26 定，见 sotty-app.md §6.4）。TABS_CHANGED 另给一个 `detail` 字段，不进 `tooltip`，VoiceOver 的 label 和播报不带它（sotty-ac 定）。【观察，sotty-10 读 Claude 2.1.308 程序里的文字】一轮失败时 Claude 报 `state=error`，msg 是失败的原因；没登录这类认证失败报 `blocked`、`kind=auth`，msg 也带原因。
- **done 的已读**：按这次 done 开始的时间记录"看过了"。tab 在用户眼前（活动 tab 且窗口有焦点）时自动标记；看过以后圆点消失（2026-11-12 起不再换成淡色的勾，状态照旧记着，tooltip 和 VoiceOver 还说 Done），状态留到下一轮开始（Working）、状态被清掉或者 agent 结束才消失；下一轮的 done 时间不同，会重新用圆点提醒。"状态被清掉"指 agent 报 Idle，或者 OSC 7501 不带 id 的 clear（`StatusChange::Cleared`，RIS 和子进程退出也发）；⌘K 清屏只清屏幕，不碰状态，勾照样留着。agent 结束（shell 重新显示提示符、子进程退出）时，已经看过的勾去掉，因为不会再有下一轮把它换掉，普通 shell 的 tab 上一直挂着勾会让人误会（sotty-f6 2026-10-22 定）；没看过的 Done 照规则 4 保留，提醒不会丢，之后看过了就什么都不显示（`Pane::agent_ended`）。不用"看过就清状态"，因为状态本身还要给会话面板、`session list` 用。
- **`sotty session list`**（2026-12-04 加）：每个 pane 带一个 `agent`：`kind`（认出的 agent）、`state`（tab 图标依据的状态）、`source`（取自 `hook` / `osc` / `process` 哪一路）；文字输出是目录后面的 `agy working (osc)`。认出了 agent 却没有 `state`（文字是 `agy no status`）说明 Sotty 没收到它的任何状态，tab 上那一格空着，看上去和 idle 一样。这一段是为了把"agent 没报"和"收到了没画出来"分开：agy 的 tab 在工作却不转圈时，原来没办法从外面看出是哪一种。不看 token：这些就是 tab 上画出来的东西，别的 CLI 报的 app 名清理过。
- detail（比如 Claude 的 "approve Bash: python3 x.py"）、name、session_id 都来自终端里的程序或它写的文件，显示前必须清理：去掉控制字符和 bidi 等看不见的字符、把换行压成空格、截断（`sanitize::detail_for_display`）。app 里读状态一律经过 `Pane::agent_status(now)`，它返回清理过的副本。tooltip 以后再接。

## 6. 没做的

| 项 | 原因或等什么 |
|---|---|
| hook 安装器（写 `~/.claude`、`~/.codex` 的配置） | 用户决定第一版不用 hook，不做 |
| 系统通知、同一轮 2 s 内的去重 | 要签名的 .app 和权限申请，排在后面 |
| 子任务树（OSC 7501 子记录、SubagentStart/Stop） | 等会话面板 |
| Linux 进程探测（`/proc`） | v1 只做 macOS |
| OSC 7501 这一路实际生效 | 等 sotty-vt M2 发出 `ProgramStatus`；alacritty 后端不解析 7501 |

**已知局限**：
- bypass 只认启动参数。Claude 运行中用 Shift+Tab 切到 bypassPermissions 模式、或者 settings.json 里把 `permissions.defaultMode` 设成它【推断，未核实】，argv 里都看不到，标记不会出现；反过来，启动后切回别的模式，标记也还在。要知道运行中的模式，可以考虑 hook 输入里的 `permission_mode` 字段【推断，未核实】，或者等 7501 带上这个信息。
- 效果等同 bypass、但标记识别不出来的情况：Codex 用 `-a never -s danger-full-access` 组合（只认 `--dangerously-bypass-approvals-and-sandbox` 和 `--yolo`）；Claude 在 settings 里把 `permissions.defaultMode` 设成 `bypassPermissions`【推断，未核实】（argv 里没有参数）。
- 参数扫描遇到 `--` 就停：`claude -- --yolo` 里 `--` 之后是提示文字，不是参数。

## 7. 待验证

| # | 问题 | 怎么验证 |
|---|---|---|
| 1 | `background_tasks` 的真实格式（字段名、status 取值） | 装 hook 后录一次带 subagent 的会话 |
| 2 | 1 秒的冲突窗口在真实使用中够不够、会不会太长 | 同时开 hook 和 7501，看日志里两路的到达时间差 |
| 3 | 会话文件的 status 除了 busy、idle 还有哪些值、多久更新一次 | 运行时 watch 这个文件（只看字段名和 status，不看内容） |
| 4 | Codex 的 node 包装和原生二进制是否在同一个进程组里 | 在 Sotty 里跑 codex，打印 `process_group` 的结果 |
