# Sotty 的方向：取三家之长，结构从简

2026-10-23 用户定："尽可能取其优点"，为之后的手机端互联做好准备，"不要搞得那么复杂，尽可能结构简单"，"该有的功能还是要有的，该有的性能还是要有的"。依据是同日对 Ghostty、kitty、Otty 的用户口碑调研和 Otty 的静态逆向（样本以 HN、博客、V2EX 为主，Reddit 没抓到）。

## 1. 原则

- **快和安静是门槛，不是卖点。** 用户换走 Otty 的直接原因是空闲 CPU、输入延迟、切 tab 卡，而且都拿 Ghostty 比。Sotty 空闲时不画帧、不定时唤醒；能事件驱动的不轮询。
- **原生感是 Mac 用户换终端的第一理由**（Ghostty 赢、kitty 输都在这里）。系统 tab、全屏、滚动条、菜单、无障碍走 AppKit。
- **当好 agent 的宿主，不再加一个 AI 面板。** 用户夸 Otty 的是状态、通知、会话恢复、竖排 tab。
- **结构简单优先于功能多。** 一个状态源（Rust 的 Session），一条对外协议（sotty-ipc），一套渲染（wgpu）。新功能先找能不能落在已有的结构里。

## 2. 取三家之长：现状和缺口

| 来自 | 用户看重的 | Sotty 现状 | 缺口 |
|---|---|---|---|
| Ghostty | 快、跟手；空闲 0 CPU | 按需画帧，display link 默认值待定 | 发布前要有和 Ghostty 并排的数字（§4） |
| Ghostty | macOS 原生 tab、全屏、窗口 | 4a/4b 已做，Native 缺排序、改名、右键（§5.3 G1–G3，在做） | 4a-5 默认改 Native |
| Ghostty | 默认值好、装上就能用 | 有设置窗口和文本配置 | — |
| Ghostty | 滚动缓冲搜索 ⌘F（它 1.3 前最大的弃用原因） | 没有 | **S1** |
| Ghostty/kitty | ssh 不出错 | `TERM=xterm-256color`（`docs/research/terminfo.md`），不会有 xterm-ghostty/xterm-kitty 那类问题 | — |
| kitty | 图形协议、键盘协议、OSC 52 | 都在 sotty-vt | — |
| kitty | 远程控制、脚本 | sotty-ipc 只有 agent 上报和 `session.list` | 留位，见 §3 |
| kitty/Otty | sessions、会话恢复（Otty 最伤口碑的是"一关闭全没了"） | 没有 | **S2** |
| Otty | agent 状态、竖排 tab | OSC 7501 + 进程探测，侧栏 | — |
| Otty | agent 等人或完成时通知 | Dock 角标和跳动 | **S3** 系统通知 |
| Ghostty（反面） | 长时间 agent 会话内存线性增长 | 有大块分配器，没有长时间回归测试 | **S4** |

缺口 S1–S4 都按"落在已有结构里"做：

- **S1 搜索**：sotty-vt 给一个在 grid 加 scrollback 里找文本的方法（锁内调，返回匹配的位置）；appcore 管高亮和跳转；Swift 用原生的查找栏。不做正则以外的花样。
- **S2 会话恢复**：只恢复布局、目录、标题和 tab/pane 的 id，不恢复进程。Session 在 Rust 里，一个文件、原子写、有版本号。
- **S3 系统通知**：agent 新变成 blocked 或 done、Sotty 在后台时发一条（UNUserNotification，Swift 侧）。在现有 attention 规则上加一个对称的 done 分支（appcore `attention.rs`）：blocked 的通知和 Dock 跳一下同时发、共用"看过才再发"；done 只发通知，"看过才再发"单独记。Rust 发 `AGENT_NOTIFY`（ABI 14），Swift 不再判断。
- **S4 内存**：Claude Code 那类输出（emoji、宽字符、频繁重绘）加大 scrollback 跑一小时，phys_footprint 不能一直涨。

## 3. 为手机互联做的准备（只定结构，现在不写手机代码）

backlog 里的方案不变（2026-10-23）：电脑主动连出去，云端只转发密文，扫码配对交换密钥；第一阶段只做看 agent 状态、收 blocked/done 推送、看当前屏幕、发短输入。为此现在只守下面几条，都不需要新模块：

1. **状态只在 Session 里。** Swift 外壳和以后的手机都是前端：读快照、发输入。不在 Swift 里存终端或 agent 状态。
2. **对外只有 sotty-ipc 一条路**（NDJSON 上的 JSON-RPC，带协议版本 `v`）。CLI、agent、以后手机的中继进程都走它，不另开第二条通道。以后要加的只有：订阅事件（agent 状态变化、pane 标题变化）、读一个 pane 的屏幕文本、向 pane 发输入。
3. **权限从一开始分两级**：只读（列会话、看状态、读屏幕）和可输入。可输入要显式授权，手机配对时才开。现在的 pane token 保留。
4. **id 稳定。** tab、pane 的 id 跨重启不变（S2 顺带做），手机上的引用不会因为重启失效。
5. **屏幕能用文本和样式描述。** 远端只要行文本、颜色、光标，不传 GPU 的东西；现有的快照（脏行、scroll）就是这个形状，保持它和渲染无关。
6. **中继是单独的进程**（以后的 sotty-relay），接 sotty-ipc，核心和外壳不为它改。云端、配对、APNs 都在它那边。

## 4. 发布前要有的数字

在安静窗口、真窗口里和 Ghostty 并排量，结果写进 `docs/research/`：

- 空闲 30 s 的 CPU 和唤醒次数（只比显示器状态相同的组）；
- 打字回显 p50、p99（持续输出时也量）；
- 切 tab、开新 tab 的耗时；
- 持续输出时每秒 present 次数和 GPU 时间；不透明背景和半透明背景各一组；
- 一小时 agent 会话后的 phys_footprint（S4）。

## 5. 不做的

- 不给每家 agent 写一个 hook 脚本（Otty 做了 11 个）；第一版只靠 OSC 7501 和进程探测。
- 不轮询、不加重复触发的定时器去刷状态（Otty 空闲 CPU 约 8% 的可能原因，【推断】）。
- 不用私有 API（Otty 用 CoreGraphics 私有接口复刻字体平滑）。
- 不每帧切色彩空间和像素格式；固定 sRGB。
- 不做画中画、tab 缩略图这类和终端本身无关的功能。
- v1 不换掉 wgpu：逆向没看到 Otty 用了 wgpu 做不到的关键能力（§1.1 的条件不变，`macos-shell.md`）。
