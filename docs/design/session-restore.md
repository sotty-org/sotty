# S2 会话恢复：方案

> 开发人员 3（sotty-d9）· 2026-10-24 · 状态：用户 2026-10-26 已定（见 §6）。Rust 部分已实现（§7），接口是 sotty.h 的"会话恢复"一节（ABI 24）。
> 约束：`direction.md` §2 的 S2（只恢复布局、目录、标题和 id，不恢复进程；一个状态源在 Rust），以及用户 2026-10-24 说的"尽量不往用户的机器上写文件"。

## 1. 恢复什么，不恢复什么

| 恢复 | 不恢复 |
|---|---|
| 窗口、tab、pane 的结构：顺序、活动 tab、分屏方向和比例、焦点 pane | 进程（shell、agent、ssh 都重新开） |
| 每个 pane 的工作目录（OSC 7 报的，只要本机的，`Pane::cwd` 已经这样过滤） | scrollback 和屏幕内容：可能有密码、token |
| 用户自己改的标题（`custom_title`） | 程序设的标题：常带命令行和主机名，下一个 shell 会重新设 |
| tab、pane 的 id（`direction.md` §3 第 4 条：跨重启不变） | sotty-ipc 的 pane token：只经环境变量给子进程（AGENTS 约束），不落盘 |
| 窗口的位置和大小（见 §3，由系统存） | 侧栏宽度和折叠：已经在 state.toml，见 §5 |

【推断】大小：每个 pane 一个 id、一个路径、可能有的标题，按 JSON 算约 100–300 字节。3 个窗口 × 10 个 tab × 2 个 pane，大约 6–18 KB。

## 2. 只放内存行不行

- 【事实】进程退出，内存就没了。用户正常退出再打开、崩溃、强制退出、重启机器，这四种情况只放内存都恢复不了。
- 只放内存能做到的只有一种：Sotty 自己重启自己。旧进程把状态经管道交给新进程，不经过磁盘。
  - 【事实】现在没有自动更新，也没有"重启 Sotty"的入口（`sotty-shell.md` §11："没做的：…Sparkle 之类的更新"）。
  - 所以现在做了没有用处，等有了更新机制再做。
- 结论：要在退出或崩溃以后还能恢复，就得有东西落盘。可以选的只有一件事：谁来写。

## 3. 三个方案

**A. 交给 macOS 的窗口状态恢复（推荐）**

- Rust 把会话编成一段带版本号的字节（JSON）。Swift 在 `encodeRestorableState(with:)` 里原样存进去，恢复时原样交回 Rust。
- Sotty 自己不建文件，存哪里、什么时候删都归系统管。
  - 【未验证】存在哪里。原来推断是 `~/Library/Saved Application State/com.hjdmlabs.sotty.savedState`（Debug 构建是 `com.hjdmlabs.sotty.debug`；Sotty 没开沙盒），窗口的位置和大小也由系统一起存。2026-10-26 在开发机（Darwin 27.0.0）上只看名字和数量，没读内容：
    - 【实测】`~/Library/Saved Application State` 目录不存在；
    - 【实测】~/Library 下（Containers 外深度 5、Containers 和 Group Containers 里深度 6）没有一个 `*.savedState`；723 个沙盒容器里有 `Data/Library/Saved Application State` 目录，都是空的；
    - 【推断，未核】可能是 macOS 27 换了位置、用户的设置在退出时清掉，或者开发会话的 shell 看不到。要等 Sotty 真的写了恢复数据以后再找，见 §3 末尾的手动核对。
- 默认跟系统设置走：
  - 系统设置里勾了"退出应用时关闭窗口"（默认勾上），正常退出后不恢复；
  - 崩溃、强制退出，或者重启机器时勾了"重新登录时重新打开窗口"，就恢复。
  - 【事实】Ghostty 的 `window-save-state = default` 就是这个行为，另外有 `never` 和 `always`（ghostty.org/docs/config/reference）。
- 写的时机：Rust 在结构变了时发一个效果，Swift 调 `invalidateRestorableState()`，由系统挑时间写。
  - 不加定时器，空闲时不会唤醒（`direction.md` §1）。
  - 【未验证】系统会合并多次 invalidate，具体多久写一次要实测。
  - 手动核对（要真窗口，攒进一批交给用户）：S2 分支给每次 invalidate 打时间戳，另起一个只 stat 恢复数据文件、不读内容的采样进程；用户开窗口、分屏、改 tab，对两边的时间。同时分开记三种情况：系统设置里"退出应用时关闭窗口"勾没勾；正常退出后文件删没删；崩溃以后文件在不在。
- 好处：
  - 不加文件；
  - 用户熟悉的系统开关就能管；
  - 格式还是 Rust 一份，以后 Win/Linux 只换存放的地方。
- 代价：
  - 在 macOS 上要靠 AppKit 的恢复流程（`NSWindowRestoration`、secure coding），测试要在 Swift 进程内做；
  - 系统什么时候写不受 Sotty 控制，崩溃前最后几秒的改动可能丢。

**B. Sotty 自己写一个文件，默认关**

- `$XDG_STATE_HOME/sotty/session.json`，和 state.toml 用同一套保护：
  - 目录 0700、文件 0600；
  - 别人能改的目录不读也不写；
  - 先写临时文件再改名，原子替换；
  - 超过 64 KB 不读。
- 写的时机：退出时写一次；结构变了以后等 2 秒再写一次，用来防崩溃。这个 2 秒的计时器只在有改动时才起。
- 恢复成功以后，或者用户关掉这个功能时，把文件删掉。
- 好处：各平台一样，测试全在 Rust 里。
- 代价：
  - Sotty 自己落盘，和"尽量不写"相冲突，所以默认关，只能在设置里打开；
  - 默认关的话，没打开这个开关的用户就没有会话恢复。

**C. 不做落盘的恢复**

- 只在有更新机制以后做 §2 那种经内存的交接。
- 这样 `direction.md` 里 S2 要补的那一项（Otty 的"一关闭全没了"）就补不上。

## 4. 建议

- 选 A，默认跟系统。再给一个配置项 `[window] restore = "system" | "never" | "always"`：system 照系统设置决定正常退出后恢复不恢复，崩溃、强制退出后都恢复；never 从不恢复；always 正常退出后也恢复。
- 窗口的位置和大小交给系统存，Rust 不存屏幕坐标。
- 恢复时：
  - tab 和 pane 沿用存下的对外编号（UUID，pane 的就是 `SOTTY_PANE_ID`），内部的 `TabId`、`PaneId` 重新分配，不存；
  - 每个 pane 在存下的目录里开新的 shell。目录已经不在了，就退回 home，并写一条 debug 日志，路径不打原文。
- Rust 一侧的格式要有版本号。版本对不上、解析失败，或者超过上限，就当作没有，照常开一个新窗口，只写 debug 日志。

## 5. 和 state.toml 的关系

- 【事实】state.toml（`crates/sotty-appcore/src/state_file.rs`）只存侧栏宽度、是否折叠，以及写入时配置里的宽度，不到 100 字节。拖完侧栏、折叠或展开、配置里的宽度改了时写。它是界面上的偏好，长期有效，各平台都用。
- 【事实】S2 存的是这一次运行的内容：路径、标题、结构。只在下一次启动时有用，里面还有路径这类私人信息。
- 两者分开：
  - 寿命和隐私都不一样；
  - `macos-shell.md` 第 4a 阶段一节已经定了侧栏不用系统的状态恢复，免得有两个来源（关掉了 §1.4 的待定）。
- 具体做法：
  - S2 的数据不放侧栏状态；
  - state.toml 不放会话内容，也不为 S2 改格式；
  - 选 B 时两者共用 `state_file.rs` 里检查目录、原子写、大小上限的那些函数，但仍是两个文件。

## 6. 用户定的（2026-10-26，orchestrator 转达）

1. 选 A：交给 macOS 的窗口状态恢复，Sotty 不建文件。
2. 默认跟系统，配置 `[window] restore = "system" | "never" | "always"`：system 照系统设置决定正常退出后恢复不恢复，崩溃、强制退出后都恢复；never 从不恢复；always 正常退出后也恢复。
3. 程序设的标题不存，用户自己改的标题存。
4. agent 续接（`claude --resume` 这类）不做，以后另开。存的格式里每个 pane 留一个可选的 `agent` 字段（app 加 session id），先不写入，免得以后为它升格式版本。**2026-11-11 用户改了**：做，"原来怎么启动就怎么恢复"，见 §7 的 agent 续接。
5. 顺序：先做分组和查找，S2 往后放。开工时先把 sotty.h 的改动（新效果、恢复入口、恢复数据什么时候交给 Swift）发 orchestrator 核，再和 Swift 分头写。

## 7. 实现（Rust）

- 格式和校验：`crates/sotty-appcore/src/restore.rs`。每个窗口一份 JSON（`"sotty_session": 1`），pane 树按前序平铺成数组（`{"split":"right","ratio":0.5}` 后面跟两半，叶子是 `{"pane":{uid, cwd, title}}`），读的时候用显式栈还原，不递归。每个 tab 可以带 `root`：按文件夹分组时这个 tab 当时的项目根（2026-10-26 加，可选，旧数据没有照样读）。整份不用、只丢一项的规则写在 sotty.h 的 `sotty_window_restore`。
- 接线：`crates/sotty-appcore/src/session/restore.rs`。
  - `restorable_state` 每个 pane 查一次工作目录（`Pane::working_dir`），不拿内核的锁。
  - 恢复的 tab 在 start 时开（start 之前交的），或者在第一次定下网格时开（之后交的）。一个也没开出来时照常开一个 home 的 tab。
  - 编号被活着的 tab、pane 占了，或者同一份数据里重复，后来的换新的。
- RESTORABLE_CHANGED：前端每次派发前调一次 `sync_restorable`，按窗口算一个摘要去比（tab 顺序和活动 tab、分屏结构和比例、焦点、放大、用户改的标题、pane 报的 OSC 7 目录、按文件夹分组时 tab 的项目根、收起的组）。拖分隔线的过程中不比；never 时不发。
- 项目根（`root`）：
  - 只在按文件夹分组时存，取 `Roots` 里这个 tab 当时用的那个；按状态分组时没人更新它，不存，免得存下过时的值。代价是恢复以后再切到按文件夹分组，tab 要等后台找完才进组，和以前一样。
  - 读的时候只认焦点 pane 存下的目录本身或者它的上级（`Path::starts_with`，按整段目录名比），别的丢掉，手改过、坏掉的数据不会把 tab 放进不相干的组。恢复时不查它在不在磁盘上；焦点 pane 的工作目录已经没了、换成了 home 时，也不用存下的项目根（不算进丢掉的项数）。
  - 恢复的 tab 先用它分组（`Roots::seed`），第一帧就在这个组里；后台找到这个目录现在的项目根以后照常替换（不是仓库了就进目录本身的组，报了别的主机的目录就回 Other）。摘要里也算项目根，换了会再发一次 RESTORABLE_CHANGED。
  - 符号链接、大小写不同的路径不做规范化，以后另做。
- agent 续接（2026-11-11；2026-11-21 加入 agy）：
  - 存什么：pane 的 `agent` 字段 `{"app":"claude"|"codex"|"agy","session":<会话 id>,"args":[…],"cwd":<从哪个目录接回>}`，只在退出时前台跑着交互式的 Claude、Codex 或 agy 时写。`args` 是它原来的启动参数过一遍以后留下的（`sotty_agents::resume::launch_args`）：带值的选项连值留下，提示词和开新会话、接别的会话的参数去掉（`--continue`、`--resume`、`--conversation`、`--worktree`、`-n`、`-i`、`codex resume` 的会话 id 这类），`-p`、`codex exec`、`agy` 子命令这类不是交互会话的不存。不认识的选项当作不带值的开关留下；它后面跟着位置参数时分不清是它的值还是提示词，不存。
  - 目录：agent 进程自己的目录。进程的目录继承自启动它的地方，agent 自己不换目录时就是启动它的目录，原样重放启动命令时参数里的相对路径才对；子 shell、脚本里起的也对，父进程（shell）的目录就不一定。会自己换目录的是 `claude -w`（进 worktree），会话也在那里，从那里接回。实测（2026-11-11）机器上 20 个在跑的 Claude，进程的目录、Claude 自己登记的目录、shell 的目录都一样。带 `-w` 时留下的相对路径参数按 worktree 解释，和原来不同；Codex 的 `-C` 会不会换进程的目录没有实测。
  - 会话 id 按 agent 自己现在报的来，中途 `/clear`、`/resume` 换了也跟得上：Claude 读 `~/.claude/sessions/<pid>.json`；Codex 没有这种登记，读它开着的 `…/sessions/…/rollout-*.jsonl` 第一行的 `session_id`（不取文件名里的 id：它给会话开的子线程也开着自己的 rollout 文件；没有 `session_id` 的旧版本不接：认不出它的子线程，接错线程比接不回更糟），开着好几个时取最近写过的；agy 看进程开着的 `…/presence/<uuid>.lock` 锁文件路径（不打开文件，开着好几个时用 `lstat` 取最近改过的）。Codex 启动约 3 秒后才打开这个文件，所以探测到能接回的 agent、还不知道会话时，每秒补探测一次，最多 30 次。
  - 恢复：在 pane 原来的目录起 shell，第一次收到提示符（OSC 133;A）时替用户敲 `claude --resume <id> <args>`（Codex 是 `codex resume <id> <args>`，agy 是 `agy --conversation <id> <args>`）；记下的目录和恢复出来的 shell 的不同时前面加 `cd <目录> &&`，那个目录没了就不敲。程序用名字不用路径：Claude 和 agy 装在带版本号的目录里，更新以后旧的可能删了。没开 shell integration（收不到 133;A）时不敲；手机正控制着时留到下一次提示符。用户已经在这个 pane 里敲过字的不敲，也不再记着：分不清是还在输入行里的半行（会拼进这一行），还是已经回车、正要跑的命令（`vim f⏎`，接着敲的会落进 vim）。敲进去以前 pane 里跑了别的命令（133;C，比如手机控制着时用户自己接回了）的也扔掉。记录一直存着，直到敲进去的那条命令跑过（133;C）以后再收到提示符（133;A），也就是它结束了（退出、起不来、被取消），这时才扔；在那之前探测到的会话优先。只在 133;C 之后的提示符才算结束：标记在 PS1 里，改窗口大小、reset-prompt 重画时也会再来一次 133;A。（2026-11-29 改，之前敲进去就只看探测：11-28 恢复时一起接回 16 个 agent，12 秒后 ⌘Q，只探测到 2 个，其余 14 个从恢复数据里丢了。）参数里一模一样的选项（连值）只留一份：alias 带的参数在接回的命令里又展开一遍，不去重每恢复一次多一份。只带一个值的选项（`--model`、`--effort` 这类）给了几次的只留最后一个，CLI 也是按它生效的：改了 alias 以后，旧值排在新值后面，不这样两个值都存着，敲出来的一行里两个都有（2026-12-02）。所以会话一直用它启动时的值，改 alias 只对新开的会话生效。探测结果回来时探测的那个进程组已经不在前台的，结果过时，不认（agent 刚退出，不能再记上）。只接回拿回了原来 uid 的 pane（uid 没了或者已经有人用了，可能是同一份数据恢复了第二次），一个会话不接回两次。
  - 校验（`Resume::valid`，存之前、读回来以后都查）：三个 CLI、合法的会话 id、绝对路径、最多 64 个参数共 4096 字节，参数和目录不能带控制字符和反斜杠（反斜杠在 fish 的单引号里另有意思）。读回来不认的这一项算丢掉，pane 照样恢复。整个窗口编出来超过 `MAX_BYTES` 时，从编出来最长的 agent 起一个个不带，直到放得下：超了读回来整个窗口都不认。参数里开头的 `=` 要加引号（zsh 的 EQUALS）。
  - 崩溃、强制退出后能不能接回，取决于 AppKit 在那之前有没有把最新的状态写盘（RESTORABLE_CHANGED 以后由它挑时间）；实测后台启动、从没激活过的 Sotty 有一次没写。正常退出时 Swift 当场取一份，不受影响。
  - 摘要里也算 agent 会话：启动、换会话、退出都会再发一次 RESTORABLE_CHANGED。
- `window.restore` 只认启动时读到的值。
- 测试：`sotty_agents::resume::tests`（两个 CLI 的参数过滤、引号），`restore::tests`（格式，每一类坏数据，256 个 pane），`session::tests::restore`（存了再恢复、`$SOTTY_PANE_ID`、编号和目录的替换、整份不用时开默认 tab、所有窗口共用的 pane 总数上限、什么时候发 RESTORABLE_CHANGED、嵌套到上限的分屏）。

## 8. 实现（Swift）

`macos/SottyShell/SessionRestore.swift`，接线在 `AppDelegate`、`Runtime`、`TerminalWindowController`。

- 终端窗口设 identifier（`sotty.terminal`）和 restorationClass（`TerminalWindowRestoration`），isRestorable 在 never 时为 false。`applicationSupportsSecureRestorableState` 返回 true，恢复数据按 NSData 解。
- 存：收到 `RESTORABLE_CHANGED` 调 `invalidateRestorableState()`，系统挑时间调 `window(_:willEncodeRestorableState:)`，这时向 Rust 要一份（`sotty_window_restorable_state`），原样存在 `sotty.session` 键下；Rust 没给时不存。
- 退出：`applicationWillTerminate` 只释放 Rust 的窗口，NSWindow 不关、留到进程结束。关窗口在 AppKit 看来是用户关的，会丢掉这个窗口的恢复数据。释放前每个窗口再取一份，之后 AppKit 再编码就交这份，不再找 Rust 要。用户关窗口（`CLOSE_WINDOW`）照常关。
  - 关掉最后一个窗口（红按钮、最后一个 tab 上 ⌘W、最后一个 pane 的 shell 退出）也是退出，这个窗口下次不恢复（2026-10-26 用户定）；⌘Q、Dock 的 Quit、注销关机照常恢复。【读源码】这时 Rust 的 `close_window` 先关掉它所有的 tab 再发 `QUIT`，释放前取到的是 {NULL, 0}；⌘Q 那条路不先关 tab。所以 Swift 取到空就把这个窗口设成 `isRestorable = false`，不用分辨退出是怎么来的，也不改 sotty.h。恢复中的窗口还没开出 tab 时，Rust 交回交进来的那份（不是空），这时退出，上次存的不丢；正在关的窗口照样给空。
- 恢复：AppKit 调 `restoreWindow` 时，第一次先推系统状态，建窗口，把存下的字节交给 `sotty_window_restore`，再交回窗口；frame、顺序、最小化由 AppKit 恢复。never、启动失败、测帧时不恢复。`applicationDidFinishLaunching` 里已经有恢复的窗口就不开默认窗口，给它们推标题栏几何，然后 `sotty_app_start`。`restoreWindow` 在 didFinishLaunching 之后才来也接得住（Rust 在第一次 set_titlebar 时开 tab）；先后在 Debug 版的日志里（`Sotty restore: …`，只记事件名）。
- always：`applicationWillFinishLaunching` 一开始把 `NSQuitAlwaysKeepsWindows = true` 放进参数域（`setVolatileDomain`，只在内存里，不写偏好文件，原有的键留着）。
  - 【实测】AppKit 经 UserDefaults 读这个键，第一次读到的值会缓存：先读一次再放就不生效，所以要放在最前面。
  - 不放注册域：用户在系统设置里改过"退出应用时关闭窗口"，全局域里就有这个键，会盖掉注册域。参数域的优先级在全局域之上。【推断】依据是 UserDefaults 的查找顺序，进程内没有复现（要写全局偏好）。
- 测试：
  - `SessionRestoreTests`：模式的取值；只有 always 放这个键，原有的键留着，不写文件。
  - `RuntimeTests`（在 `SessionRestoreTests.swift` 里）：窗口可恢复、处理 `RESTORABLE_CHANGED`；编码存的是 Rust 给的，没有就不存；退出时 Rust 的窗口都释放、NSWindow 不关、交的是释放前取的那份；用户关窗口照常关；恢复时字节原样交给 Rust，没有字节不交。
  - `testAWindowComesBackWithItsTabs`：接真库，tab 里是真的 zsh。两个 tab 的窗口编码，换一个 app 恢复，start 以后还是两个 tab，同时开着的普通窗口照常一个。
  - `testClosingTheLastWindowIsNotRestored`、`testQuittingKeepsTheWindowRestorable`、`testNeverMakesWindowsUnrestorable`：接真库，关最后一个窗口引起的退出以后窗口不可恢复、编码不存东西；Quit 命令以后照常可恢复、存的是 Rust 给的；配置成 never 时窗口不可恢复。
  - 变异 10 个都抓到。没测的：`AppDelegate` 里的顺序（放参数域、恢复的窗口不再开默认窗口、推几何），以及 `invalidateRestorableState` 真的调了（AppKit 没有公开的查法），留给手动核对。

### 8.1 普通重启（菜单的 Restart Sotty、角落的按钮）

Rust 问过以后发 `QUIT_RELAUNCH`，退出以后再打开磁盘上的包（sotty.h，upgrade-handoff.md §12.1）。这条路不用 AppKit 的恢复：系统设置里"退出应用时关闭窗口"勾着时（默认）正常退出以后 AppKit 不恢复，重启以后就只剩一个空窗口；新进程起来的时候旧进程还没退完，AppKit 的恢复数据也可能还没写完。`macos/SottyShell/Relaunch.swift`：

- 旧进程：`applicationWillTerminate` 里在释放 Rust 之前，从前到后取每个窗口的 `sotty_window_restorable_state` 和几何（`HandoffGeometry`），Rust 没给数据的窗口跳过；释放以后写进这个用户的临时目录（`/var/folders/…/T`）里一个新文件（`O_EXCL`、0600），写完才用 `openApplication` 起包，参数 `--sotty-relaunch <路径>`，最多等 5 s；等的时候旧窗口先设成全透明（不 orderOut，那会改 AppKit 存的窗口状态）。起不来就删文件，弹一句 "Sotty couldn't open again."；等不到就留着、不提示，新进程可能只是起得慢。没有窗口要恢复时不写文件。
- 起之前不先验新包能不能起：Rust 发 `QUIT_RELAUNCH` 时已经记下在退出，sotty.h 没有撤回的办法，这时不退的话，之后 Dock 的 Quit 就不再问有任务在跑。用户已经确认过结束会话，所以照常退，只在起不来时说一句。
- 新进程：`applicationWillFinishLaunching` 一开始读，读完就删（读失败也删）。只认临时目录下、名字对的；不是普通文件、不是这个用户的、权限不是 0600、超过 4 MiB、格式不对的都不用。这次不接 AppKit 的 `restoreWindow`，自己建窗口，把字节交给 `sotty_window_restore`（Rust 不收的窗口在 set_titlebar 之前关掉，不留一排只有 home tab 的窗口；全都不收时，比如新包改了恢复数据的版本，留下第一个，它在原来的位置开 home 的 tab；文件里没有窗口就照常开默认窗口），摆到原来的位置（全屏、zoom 的先摆到之前的 frame，摆不到屏幕上的挪回来），从后到前显示，原来的 key 窗口 makeKey，再恢复全屏、zoom、最小化。每次启动顺手清掉超过 10 分钟的旧文件。
- 文件里有工作目录和 tab 标题，路径和内容都不写日志。正常退出不经过这里，行为不变。
- 没有窗口要恢复时也带 `--sotty-relaunch`（不跟路径）：新进程凭它知道旧进程正在退出（见下面的只起一个）。
- 测试：`RelaunchTests`（文件的读写、只认私有文件、FIFO 不卡、清旧文件、起包的参数、失败和超时报出去）和 `RuntimeTests` 里的六个（`QUIT_RELAUNCH` 在下一轮退出、取数据跳过没数据的窗口、从前到后的顺序、建回窗口和摆放（全屏、zoom 摆回之前的 frame）、全都不收时留第一个、文件里没窗口）。变异 16 个都抓到。没测的：`AppDelegate` 的接线（这次拒掉 AppKit 的恢复、退出时取数据和起包的先后）和真窗口的显示、全屏，留给手动核对。

### 8.2 只起一个（2026-12-04）

同一个 bundle id 只跑一个 Sotty：两个进程共用 AppKit 存的窗口状态，后起的那个让先起的之后存的都落不了盘。2026-12-04 一个 agent 在 shell 里跑 `Contents/MacOS/sotty`（想跑命令行，文件名不分大小写，起的是主程序），起了第二个 Sotty 又 kill 掉；之后十几个小时里开的 14 个 tab，升级时都没恢复，恢复出来的正是第二个起来那一刻的 7 个。`SottyMain.anotherInstanceRunning`：NSApplication 起来之前查，同一个 bundle id 已有别的进程在跑就在 stderr 说一句、退出码 1。Finder、Dock 打开时 LaunchServices 只激活在跑的那个，到不了这里；带 `--sotty-relaunch`、`--sotty-handoff` 的是新旧进程本来就要并存的两条路，放行；刚退出又马上打开时等旧的退完，最多 2 秒。实测（debug 构建）：一个在跑时直接执行主程序，2.1 s 后退出码 1，在跑的那个不受影响。

同一次还改了：shell 的环境里去掉 Claude Code 的会话标记（`CLAUDECODE`、`CLAUDE_CODE_*`、`CLAUDE_PID`、`CLAUDE_EFFORT`、`AI_AGENT`，`sotty-term` 的 `pty/unix.rs`）。从 agent 的 shell 里 `open -a Sotty` 时它们一路传进每个 tab，tab 里接回的 Claude Code 当自己是子会话，不存对话（2026-12-03、12-04 各一次）。实测：从带着 13 个这类变量的 shell 里打开 debug 构建，tab 的 shell 一个都没有。

## 9. 要用户手动核对的

下面都不用改系统设置。

1. 写盘时机：开窗口、分屏、改 tab 以后，系统什么时候把恢复数据写下去，存在哪里（§3 说 `~/Library/Saved Application State` 下没有）。
2. system 模式：先在系统设置的"桌面与程序坞"里看一眼"退出应用时关闭窗口"勾没勾（只看，不改）。
   - ⌘Q 以后重开：勾着时不恢复，没勾时恢复；
   - `kill -9` Sotty 以后重开：都恢复。
3. never：⌘Q、`kill -9` 以后重开都不恢复。
4. always：⌘Q 以后重开恢复，不管那一项勾没勾；Sotty 的偏好 plist 不因此变化。
5. always：开着两个 tab，点红按钮关掉最后一个窗口（Sotty 随之退出），重开：这个窗口不恢复，开的是一个新窗口、一个 tab。再试一次，这回在最后一个 tab 上按 ⌘W 关掉窗口，一样。
6. 恢复的内容：两个窗口、分屏、比例、放大、活动 tab、焦点 pane；每个 pane 在原来的目录；用户改过的标题在，程序设的标题没有；收起的组还是收起的。
7. 编号：恢复前后在同一个 pane 里 `echo $SOTTY_PANE_ID`，两次一样；`sotty` CLI 列出来的 id 也一样。
8. 目录被删了：退回 home，不报错。
9. 把一个 tab 拖到另一个窗口，马上 `kill -9`，重开：最多多出一个重复的 tab，不崩溃。
10. 恢复了窗口时不多开一个空窗口；恢复的窗口位置、大小和上次一样，tab 条和红绿灯的位置对。
11. 先用 `scripts/macos-dev.sh` 编 Debug，在终端里直接运行 app，恢复时 stderr 里 `Sotty restore: restoreWindow` 出现在 `Sotty restore: applicationDidFinishLaunching` 之前；如果在之后，记下来。

### 可选：要改系统设置的

这一步会改系统设置，验完要改回原样。不验也行，第 2、4 条已经覆盖了你现在的那一种。

- 把"退出应用时关闭窗口"改成另一种状态：system 模式下 ⌘Q 以后重开，结果和第 2 条反过来；always 模式下照样恢复。验完改回去。
