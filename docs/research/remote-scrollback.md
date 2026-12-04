# 远程终端怎么给手机滚动历史：调研

> 查证日期：2026-12-03。方案定稿在 `docs/design/remote-scrollback.md`。用户当天选了 C。
>
> 标注：【读源码】看过代码；【说明页】只读了对方的文档或商店页；【推断】没验证。

## 1. 各家怎么做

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

## 2. 三种做法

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
