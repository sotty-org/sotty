# 手机上翻看滚动历史：方案

状态：方案，等用户定（2026-12-03）。协议是 `remote-direct-wire.md` 的 v2，只加可选字段和一个新请求，`version` 不变。

标注：【读源码】看过代码；【推断】没验证；【待定】要用户定。

## 1. 要解决什么

手机上的终端拖不动。v2 只传当前这一屏（`remote-direct-wire.md` 第 43 行："不传滚动历史……或鼠标事件"），iOS 端终端视图也没有竖向手势，只有点按和三指左右滑切 pane（`TerminalCanvas.swift`）【读源码】。

Claude Code 的输出直接写在主屏幕上，前面的回复全在 scrollback 里。所以手机上只能看到 Claude Code 最后一屏，看不了它之前说了什么，也看不了刚跑完的命令输出。

要做到：

- 在某个 pane 里往上拖，能一直看到 Mac 上 scrollback 的最早一行，手感和系统里其他能滚动的列表一样（有惯性、能回弹）。
- 翻看历史时 agent 继续输出，正在看的内容不跳；回到底部就接着看实时画面。
- 手机怎么翻，都不动 Mac 上的滚动位置。

## 2. 别家怎么做（2026-12-03 调研）

远程看终端只有两类做法：一类是 Mac 把画好的屏幕同步给手机，一类是两边各跑一份终端模拟器，Mac 只转发原始字节。能在手机上流畅翻滚动历史的，都属于第二类。

| 产品 | 做法 | 滚动历史 | 依据 |
|---|---|---|---|
| mosh（Moshi 也用它） | 同步屏幕状态，只同步看得见的那一屏 | 协议里没有。Moshi 的办法是让主机跑 tmux，把手指拖动当成滚轮事件转给 tmux | mosh 论文和邮件列表；getmoshi.app/docs/scrolling |
| Sotty v2（现在） | 同步屏幕状态，每次发整屏的字形 JSON | 没有 | `remote-direct-wire.md` 第 43 行 |
| Paseo | 守护进程里跑一份无界面的 xterm（保留 1 万行），手机连上时先收一份含滚动历史的 ANSI 回放，之后只收原始输出字节；手机上跑自己的 xterm，用原生 CoreText 画 | 在手机本地，默认 1000 行，可设 | `getpaseo/paseo` 的 `docs/terminal-worker.md`、`docs/terminal-rendering.md`、`packages/server/src/terminal/terminal-serializer.ts`（读源码，f86c58b） |
| Orca（`stablyai/orca`） | 电脑端留一份无界面的终端模型；手机订阅时先收一份快照（最多 1000 行历史、512 KiB，超了按 1000/500/250/100/25/0 行逐级降），之后只收原始字节；手机用 WebView 里的 xterm.js 画 | 在手机本地 | `src/main/runtime/rpc/methods/terminal/`、`mobile/src/terminal/`（读源码，25b645b1） |
| iTerm2 的 tmux 模式 | tmux 发原始输出，iTerm2 在本地模拟；连上时用 `capture-pane` 取历史 | 在本地；历史大时同步会卡 | iterm2.com tmux 集成文档、tmux wiki Control Mode |
| 基于 libghostty 的 iOS SSH 客户端（Glassdeck、gterm、Remux） | 手机上跑 libghostty，喂 SSH 的字节流 | 在本地（Glassdeck 默认 1 万行） | 各自的说明页，未读源码 |

Ghostty 本身没有远程或手机端。Paseo 的文档花了一半篇幅讲一个坑：两边的模拟器字宽表必须完全一致，不然回放之后光标和格子会错位。

## 3. 三种做法

| | A：让 Mac 换一屏发来 | B：手机按页取历史、本地滚 | C：手机上跑同一份终端内核，Mac 发快照加原始字节 |
|---|---|---|---|
| 怎么做 | 手机每拖一下，发一次"顶部挪到第 N 行" | v2 照旧推实时屏幕，另加一个 `history` 请求按页取历史行 | 连上时 Mac 发一份终端状态（复用升级交接的 `export_state`，限最近 N 行历史），之后只转发 PTY 的原始输出；手机上的 `sotty-vt` 解析，手机自己画 |
| 滚动手感 | 每帧等网络，做不出惯性 | 本地滚；没取到的页先空着 | 本地滚，历史已经在手机上 |
| 顺带得到 | 无 | 无 | 选中复制、搜索、链接都能在手机本地做；带宽从"每次发整屏 JSON"降到"原始字节"，蜂窝网络下差别最大 |
| 两边会不会不一致 | 不会 | 不会 | Paseo 那个坑在这里不存在：两边是同一份 `sotty-vt` 代码。剩下的风险是版本不同、字节漏了或乱序，要靠版本号和定期校验来防 |
| 代价 | 最小 | 中：一个新请求、一个 epoch 计数、手机端缓存 | 大：协议 v3；iOS 要链接 Rust（`sotty-vt` 加 `sotty-core`）；手机端绘制改成读本地内核；Mac 端要在 PTY 输出进入内核的同一个位置分出一路，并让快照和字节流在同一个切点衔接 |

**最优雅的是 C**：一份模型，两地复制，滚动历史、复制、搜索都不用再单独设计；这也是 Orca、Paseo、iTerm2 和所有 libghostty SSH 客户端走的路。B 是在"只同步屏幕"这条路上打补丁，mosh 这条路在滚动历史上的毛病，正是 v2 现在遇到的。

**C 的底子已经有一半**：`sotty-vt` 只依赖 `memchr`、`miniz_oxide`、`simdutf8` 和自家的 `sotty-alloc`，`sotty-alloc` 里只在 macOS 上用的代码有 `cfg` 分支，非 macOS 的 unix 走另一条路【读源码，没编过 iOS】。终端状态的导出和导入已经有了（`handoff.rs`，版本化、逐字节可复现）。

**从 Orca 学到的，C 要照做的四处**（都读了源码）：

- **快照和字节流靠序号衔接**：每段输出带序号，快照记下它包含到第几号；之后只发序号更大的段（`terminal-stream-replay.ts` 的 `getOutputAfterSnapshotSeq`）。这就是"同一个切点"的做法，不靠加锁对时间。
- **快照有字节预算**：历史太大就逐级少带几行，最差只带当前一屏，保证手机先看到东西（`terminal-snapshot-publication.ts`）。
- **流量控制和补救**：手机按收到的字节回 ack，每个流初始窗口 512 KiB；网络慢到要丢输出时，不硬塞，而是发一份新快照把手机的历史整个换掉（`terminal-multiplex-flow-control.ts`）。
- **断线续上**：重连时带上次确认到的位置，能续就只补差的那段，续不上再发快照（`terminal-subscribe-binary-resume.ts`）。

**C 的工作量要按真的算**：Orca 这条路电脑端约 7,800 行（60 个文件），手机终端约 2.4 万行。其中很大一块是 Electron、WebView、xterm 的胶水，以及两边模拟器不一致的补丁。Sotty 两边是同一份内核，这些用不上；序号、预算、ack、续传这四处躲不掉。

**C 先验证的三件事**，做之前用一两天试，任何一件不成立就退回 B：

1. `sotty-vt` 能编进 iOS，包体积增加多少。
2. 只导出最近 N 行历史的快照，几千行时多大、要多久。
3. 在 Mac 上把同一段 PTY 字节同时喂给两份 `sotty-vt`（一份从快照导入），跑一段 Claude Code 的真实输出，两边屏幕逐格相同。

下面第 4 节起写的是 B 的细节。选了 C 就重写这一节之后的内容。

## 4. B：数据怎么走

```mermaid
sequenceDiagram
    participant P as iPhone
    participant H as Mac（Sotty）
    P->>H: watch(terminal, rows)
    H-->>P: state(..., top=5000, history=4800, epoch=7)
    Note over P: 用户往上拖
    P->>H: history(view, epoch=7, before=5000, rows=100)
    H-->>P: history_chunk(view, epoch=7, start=4900, lines[100])
    P->>H: history(view, epoch=7, before=4900, rows=100)
    H-->>P: history_chunk(..., start=4800, ...)
    Note over H: agent 继续输出
    H-->>P: state(..., top=5003, history=4803, epoch=7)
    Note over P: 停在原处，提示"↓ 3 行新输出"
    Note over H: 终端改了列宽，重排
    H-->>P: state(..., epoch=8)
    Note over P: 丢掉 epoch 7 的缓存，按新编号重取
```

### 4.1 稳定行号

终端内核给每一行一个稳定编号，新行越来越大，被修剪掉的旧行不会让后面的行改号。`RenderSnapshot.viewport.top` 就是视口第一行的稳定编号，`viewport.history` 是它上面还有多少行（`sotty-core/src/snapshot.rs`）【读源码】。读一段历史也已经有接口：`ViewRequest { start: ViewStart::Row(稳定编号), rows }`，注释写着"大段历史应分批读"（`sotty-core/src/terminal.rs`）【读源码】。远程发布现在只用了 `ViewStart::Live`（`remote_publish.rs`）。

缺的是一个信号，告诉手机"编号作废了"。`ViewStart` 的注释说："稳定行号只在同一屏幕、未发生 reflow/清屏重置时适用"【读源码】。所以内核要加一个 **epoch**：下面几种情况各加 1，其他时候不变：

- 列宽变化引起重排（包括手机接管时 resize）
- 清掉 scrollback（`CSI 3 J`）、整个重置（`RIS`）
- 主屏幕和备用屏幕之间切换

### 4.2 协议改动

`state` 加三个可选字段：

- `top`：这一屏第一行的稳定编号
- `history`：它上面还有多少行；在备用屏幕（vim、less）里是 0，手机就不让滚
- `epoch`：见 3.1

新请求 `history`，只读，不需要控制权：

`{"type":"history","id":N,"view":V,"epoch":E,"before":R,"rows":K}`

- 取稳定编号小于 `R` 的最后 `K` 行，`K` 最多 200。Mac 一次最多读终端行数那么多（`ViewRequest.rows` 会夹取），超出就分几次读，再拼起来。
- 回复 `{"type":"history_chunk","id":N,"view":V,"epoch":E,"start":S,"lines":[...]}`：`lines` 从旧到新，每行的格式和 `state.lines` 完全一样，用同一段编码代码。`start` 是第一行的实际编号：请求超出最早一行时，从最早那行开始给，行数会少于 `K`。
- `epoch` 对不上时回 `error`，code `stale_epoch`，手机丢掉缓存重新来。
- 限额照 `font`：每个连接同时最多 2 个没回完的 `history`，第三个回 `busy`。编码在终端锁外做，帧大小上限照旧是 4 MiB，超了就少给几行。
- 旧版 Mac 不认识 `history`，会直接断开连接（`remote-direct-wire.md` 第 123 行）。所以手机只在 `state` 里带着 `epoch` 时才开放滚动。

### 4.3 手机端

- **缓存**：每个 view 一份，按稳定编号存行，带着取它时的 epoch。离已取到的边界不到一屏时，提前取下一页。切走这个 pane 就丢掉它的缓存。
- **滚动**：终端视图改成可滚动的，内容高度按 `(history + rows) × 行高` 算，系统负责惯性和回弹；只画看得见的那些行。还没取到的行先画成暗色的空行。
- **手势**：竖向拖动是滚动；三指左右滑照旧切 pane；从标题栏下拉打开 pane 选择器的手势在标题栏上，不受影响。
- **实时输出**：在底部时跟着走，和现在一样。离开底部后，屏幕顶部那一行的稳定编号固定不动，新输出不会让内容跳；底部出现"↓ N 行新输出"，点一下回到底部。
- **控制时**：打字、粘贴、按工具条上的键，都先跳回底部，和 Mac 上的行为一样。
- **辅助功能**：VoiceOver 的三指上下滑翻一页历史。左右滑切 pane 的现有用法不变。

## 5. B：改哪些地方

| 层 | 改动 | 备注 |
|---|---|---|
| `sotty-vt` | 加 epoch 计数，在重排、清 scrollback、RIS、换屏时加 1 | 跨 crate 的接口改动，要先和 orchestrator 对齐（`AGENTS.md`） |
| `sotty-core` | `Viewport` 加 `epoch` | 同上 |
| `sotty-remote` | `wire.rs` 加 `history` / `history_chunk`、`State` 的三个可选字段、限额 | |
| `sotty-appcore` | `remote_publish.rs` 填 `top`、`history`、`epoch`；处理 `history` 请求，复用 `state()` 里格子转字形的那段 | |
| `sotty-ios` | `Wire.swift` 加类型；新的历史缓存；`TerminalGridView` 改成可滚动、按行画 | |

先做 Mac 端，用 `sotty-ios` 里的命令行客户端 `SottyProbe` 发 `history`、核对返回的行，不依赖手机；再做手机端。

## 6. 带宽

`state` 的每个字形是一个 JSON 对象。一行 Claude Code 的文字约 40 个字形，每个约 60 字节，100 行大约 240 KB【推断】。在家里 Wi-Fi 下不是问题；蜂窝网络下，第一页可能要等不到一秒。先按 100 行一页做，真机上量出来以后，再决定要不要给 `history_chunk` 换更紧凑的编码（比如同一样式的一串字合成一段）。这和 v2 对 `state` 的态度一样："带宽开销需要后续真实网络测量"。

## 7. 真机验收

1. Claude Code 的 tab，历史有上千行：从底部一直拖到最早一行，手感流畅；随便抽几处，和 Mac 上同一位置的内容逐字对得上。
2. 翻到历史中间时让 agent 继续输出：看着的内容不动，底部提示的新行数在涨，点一下回到实时画面。
3. 翻到历史中间时在手机上接管控制（会 resize）：缓存换掉，重取以后没有错行、没有重复行。
4. 打开 vim 或 less（备用屏幕）：不能滚，不报错；退出以后又能滚。
5. 走 Ponte 用蜂窝网络：记下第一页历史出来要多久、快速往上扫时空行停留多久。

## 8. 等用户定

1. 做 C 还是 B。【待定，推荐 C：先花一两天验证上面三件事，成立就做 C，不成立再做 B】
2. 手机上滚动不带动 Mac 的滚动位置。【待定，推荐不带动；C 天然就是这样】
