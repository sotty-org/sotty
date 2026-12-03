# 真实会话录制：Claude Code 与 Codex 实际发出的序列

> 2026-10-20 · 用 `sotty-rec`（应答 `OSC 7501;?`）在 Ghostty 1.3.1 里录制，子进程环境是 `TERM=xterm-256color`、`TERM_PROGRAM=Sotty`
> 录制文件只放在本地（`~/claude-2.sottyrec`、`~/codex-1.sottyrec`、`~/codex-2.sottyrec`），里面有用户会话内容，不进 git
> 下面全部是【事实，录制实测】，用 `sotty-rec info` 得出。回答了 `agent-cli-integration.md` §7 的第 1、2、3 项

## Claude Code 2.1.304

**探测序列**：启动 0.26 s 内一次发出 `CSI > 0 q`（XTVERSION）、`CSI ? u`（kitty 键盘）、`OSC 7501;? BEL`、`CSI c`（DA1），紧接着又发了：
- `CSI ? 2026 $ p`（DECRQM 同步输出）；
- kitty graphics 查询 `APC G i=31,s=1,v=1,a=q,t=d,f=24;AAAA ST`；
- `CSI 16 t`（cell 像素尺寸）；
- `CSI ? 1016 $ p`（SGR-Pixels 鼠标）；
- 末尾再跟一个 DA1。

所以 7501 查询之后确实紧跟着 DA1，Claude 是用 DA1 的应答作为"前面的查询都已应答完"的标记。**每次 resize 后都会重发 `CSI 16 t` 加 DA1**，这次录到 21 次 resize，相应的探测有 103 条。

**OSC 7501 报文**，终止符用 BEL：

| 字段 | 实测 |
|---|---|
| `app` | `claude-code`，不是 `claude` |
| `state` | idle、working、blocked、done，退出时连发 3 条 `state=clear` |
| `kind` | `permission`（写文件、运行 Bash 各触发一次）、`question` |
| `msg` | base64 编码的 UTF-8，例如 `approve Write: /Users/…/hello2.py`、`approve Bash: python3 …`、`answer: 你想做的小工具主要用来做什么？ (命令行脚本 · 文件处理 · …)`。**working 状态也可能带 msg** |
| `id`、`progress`、`title` | 这次没有出现 |

**模式**：
- kitty 键盘：`CSI > 5 u`（flags 1|4）推栈 6 次，`CSI < u` 出栈 10 次；
- 鼠标：1000、1002、1003、1006 反复开关；
- 其他：1004、2004、1049，以及 **2031**（颜色主题变化通知）；
- DEC 2026 成对出现 242 次。

**标题**：OSC 0 先是 `Claude Code`，之后改成会话主题，例如 `hello2.py 打印 1 到 5`，退出时清空。

## Codex 0.163.0

**不探测 7501**，启动后直接发送，终止符用 `ESC \`。启动时的探测只有：
- `CSI 6 n`；
- `OSC 10;?`、`OSC 11;?`；
- `CSI ? u`；
- DA1。

每次 resize 后会重发 `CSI 6 n`。

**OSC 7501 报文**：
- `app=codex`；
- `state` 录到了 idle、working、blocked，退出时发 `state=clear`；
- **blocked 不带 kind**：`-s read-only` 下批准写文件时也没有 kind；
- 没有出现 msg。

**审批**：只有在沙箱拦截时才会弹出。在受信任的目录里默认是 workspace-write 沙箱，所以写文件、跑命令都不需要审批。

**模式**：
- kitty 键盘：`CSI > 7 u`（flags 1|2|4），出栈用 `CSI < 1 u`、`CSI < u`；
- 1003、1006、1004、2004、1049，DEC 2026；
- OSC 0 标题里带盲文 spinner，例如 `⠹ sotty-rec-sandbox`。

## 对实现的影响

1. **内核**（sotty-vt）：
   - 解析 7501 时要接受 `state=clear`，它的含义是删掉这条记录，规范 rev 0.4 的状态列表里没有它；
   - `kind` 是可选的；`msg` 在任何状态下都可能出现；
   - BEL 和 `ESC \` 两种终止符都要支持，应答 `7501;?` 时用和查询相同的终止符；
   - 要应答 `CSI 16 t` 和 DECRQM 1016、2026；
   - 不支持 kitty graphics 时，对那条 APC 查询**保持沉默**，Claude 会以 DA1 为准；
   - 2031 先记录模式，主题切换时要发通知（P1）。
2. **agent 层**（sotty-agents）：
   - 按 `app` 识别：`claude-code` 和 `codex`；
   - Codex 的 blocked 没有 kind，tab 上按"需要处理"显示，不显示具体原因；
   - Claude 的 msg 可以直接作为 tab 的提示文字，比如"approve Bash: …"，显示前要按安全要求过滤控制字符和 bidi 字符。
3. **resize**：两个 CLI 在 resize 后都会立刻发探测请求、重画整屏，所以拖动改尺寸时应答必须及时，否则会卡在等 DA1 的应答上。
