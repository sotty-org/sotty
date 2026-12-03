# sotty-app 设计草案

> **已退休**（2026-10-23）：winit 前端 sotty-app 和 sotty-platform、sotty-settings-ui 已经删掉，macOS 上只有 Swift 外壳（`docs/design/macos-shell.md`）。下文留作历史，其中 app 层的设计大多已搬进 sotty-appcore。

> 作者：开发人员 3（sotty-aa）· 2026-10-20 · 状态：草案，待 orchestrator 审
>
> 范围：`sotty-app`（窗口、PTY、输入、tab、agent 集成的 app 层）以及独立的 `sotty` CLI。内核（sotty-vt）和渲染（sotty-render）只写 app 对它们的要求。
>
> 标注约定沿用调研文档：**【事实】** 已在源码或文档核实，后附出处；**【推断】** 是设计判断，需要原型验证；**【决策】** 是本草案的提议，等 orchestrator 确认。
>
> 源码出处里的 `$REG` 指本机 `~/.cargo/registry/src/rsproxy.cn-e3de039b2554c837/`。

---

## 0. 结论速览

1. **线程**：主线程跑 winit 事件循环，负责输入、tab 模型和渲染（v1 渲染放主线程）。每个 tab 一个 PTY I/O 线程，读到字节后在锁内喂给内核。内核放在 `Arc<FairMutex<…>>` 里，主线程每帧在锁内拷一份渲染快照就放锁。另有两个后台线程：IPC（socket 服务端）和 agent 探测。跨线程唤醒统一走 `EventLoopProxy`，用一个原子标志合并重复唤醒。
2. **帧调度**：按需渲染。有 damage 才 `request_redraw()`，Fifo present，窗口被遮挡或 tab 不可见时不画。DEC 2026 同步输出由内核缓冲，app 只看"现在能不能取快照"。
3. **PTY**：**v1 用 `alacritty_terminal::tty`，去掉 `portable-pty`**。理由：非阻塞 fd 配合 `polling`，一个线程同时管读、写和子进程退出；macOS 上用 `/usr/bin/login` 起登录 shell，和 Terminal.app 一致。代价是它会注入 `ALACRITTY_WINDOW_ID` 等变量，而且 ConPTY 没开 win32-input-mode。等需要改这些时，把这个约 600 行的模块（Apache-2.0）拷进 `sotty-pty` 自己维护。
4. **输入**：app 只做两件事：处理 app 快捷键；把 winit 的键盘、IME、鼠标事件翻译成内核无关的输入结构交给内核编码。legacy 和 kitty 两种键盘协议、鼠标上报、bracketed paste 都由内核编码。IME 预编辑由 app 持有，叠加到渲染快照上；候选窗位置用 `set_ime_cursor_area`，传光标格子的物理像素矩形。
5. **选区和 scrollback 视口放在内核**，因为锚点要跟着内容滚动和 reflow 走。app 负责把鼠标手势翻译成选区操作，以及剪贴板（arboard）和 OSC 52 的授权策略。
6. **tab 栏**：app 只产出 `TabBarModel`，接收 `TabAction`。两种实现都能接：自绘方案是"一个窗口、一个 surface、多个 tab"；macOS 原生方案是"每个 tab 一个 NSWindow"。所以 tab 和窗口的对应关系由 `TabHost` 决定，不在数据结构里写死。
7. **agent 集成**：
   - IPC 线程跑 unix socket（NDJSON 上的 JSON-RPC 2.0）。
   - `sotty` CLI 是独立的 bin crate，依赖尽量少，目标冷启动 < 5 ms，hook 调用时只发不等回复。
   - 进程树探测放后台线程，每个 tab 最多 1 Hz。
   - OSC 7501 和 hook 的状态在 `sotty-agents` 里融合，app 只负责显示在 tab 上。

---

## 1. 线程模型

### 1.1 线程一览

| 线程 | 个数 | 负责 | 持有 |
|---|---|---|---|
| main | 1 | winit 事件循环；键鼠和 IME；tab 模型；tab 栏；渲染（v1）；剪贴板 | `App`、各窗口的 `Renderer`、`arboard::Clipboard` |
| pty-io | 每个 tab 1 个 | 用 poll 等 PTY 可读、可写和子进程退出；读到字节后在锁内喂给内核；处理输入队列和 resize | `tty::Pty`、`Poller`、内核的 `Arc` |
| ipc | 1 | socket accept 和读取；解析 NDJSON；把请求转给 main | listener |
| agents | 1 | 进程树探测（tcgetpgrp、proc_pidpath、KERN_PROCARGS2）；读 `~/.claude/sessions/<pid>.json`；按需调用 `claude agents --json` | 无共享状态，只收发消息 |
| glyph raster | 由 sotty-render 决定 | 冷字形异步光栅化（render-proto 实测每个新汉字 15–17 µs） | sotty-render 内部 |

【事实】macOS 上 winit 的事件循环必须在主线程。
【决策】v1 渲染放主线程。依据是 render-proto 实测 5K 整屏最坏情况一帧 1.8 ms（p99 2.8 ms）、单行变化构建实例只要 6–7 µs，主线程完全扛得住。渲染器只吃一份自有数据的 `RenderSnapshot`，不直接碰内核，所以以后要挪到独立渲染线程，只需改投递方式。

### 1.2 内核共享：锁，不用 actor

有两种方案：

- **A. 锁**：内核放在 `Arc<FairMutex<Box<dyn TerminalCore>>>` 里。PTY 线程解析时加锁；主线程取快照、编码按键、查询选区文本、做鼠标命中测试时短暂加锁。
- **B. actor**：内核只归 PTY 线程所有，主线程通过消息请求，PTY 线程用三缓冲发布快照。

【决策】**选 A**。原因：主线程有很多需要同步拿到结果的读取，比如复制选区文本、IME 候选窗要的光标位置、hover 时的 OSC 8 链接命中、"按键编码要看当前模式"。走消息往返会把这些都变成异步，复杂度高。alacritty 用的就是方案 A。【事实】`$REG/alacritty_terminal-0.26.0/src/event_loop.rs`：`terminal: Arc<FairMutex<Term<U>>>`。

锁持有时间的约束（照抄 alacritty 的做法）：

- PTY 线程每次加锁最多解析 64 KiB（alacritty 用 `MAX_LOCKED_READ = u16::MAX`），然后放锁，让主线程有机会插进来。主线程拿着锁时攒下的积压（最多 1 MiB）也按 64 KiB 分几次，用 `unlock_fair` 放锁；alacritty 是一次解析完（sotty-render.md §9.2）。
- 公平性：PTY 线程开始读之前先占一个 lease，主线程加锁时走公平路径。只有积压超过 1 MiB（`READ_BUFFER_SIZE = 0x10_0000`）时，PTY 线程才走不公平加锁，以免被主线程饿死。【事实】同上文件 L24–L27、L142–L160。
- 主线程在锁内只做"拷贝脏行到可复用 buffer"，不在锁内做 shaping 或光栅化。

【推断】libghostty-vt 和 sotty-vt 都不保证线程安全，方案 A 正好用一把锁把它们串行化，所以对 FFI 内核同样适用。

### 1.3 唤醒和帧调度

```
pty-io: read → lock → core.feed(bytes) → unlock
        → if !tab.wakeup_pending.swap(true) { proxy.send_event(Wakeup(tab_id)) }

main:   user_event(Wakeup(tab)) → tab.wakeup_pending = false
        → 如果 tab 可见且窗口没被遮挡：window.request_redraw()
        → RedrawRequested：lock → core.snapshot_into(&mut snap) → unlock
                           → 叠加预编辑和 tab 栏 → renderer.render(&snap)（Fifo）
```

- **合并唤醒**：每个 pane 一个原子状态（`WakeupGate`）。PTY 线程连续读很多次也只发一个 `Wakeup`。窗口要画这个 pane 时，主线程拿着它，等这个窗口下一帧开画（取快照之前）才清掉，期间的输出由那一帧一起画；不画的（后台 tab、窗口被遮挡）处理完马上清掉。遮挡、关窗口时清掉，要了帧 100 ms 还没画也清掉、再要一帧（display link 停了没有通知时的兜底）。拿着期间 pane 被挪到别的窗口时，清的时候如果又有输出，给现在显示它的窗口要一帧。只在处理 `Wakeup` 时就清的话，display link 那条路上持续输出时每秒唤醒上万次（macos-shell.md §1.2.1）。
- 【事实】macOS 上 `RedrawRequested` 跟 display cycle 对齐（render-proto.md §窗口模式），所以 `request_redraw` 天然把帧率合并到刷新率。按需渲染不需要自己做节流。
- **不可见不画**：非活动 tab 照常解析，但不取快照。窗口收到 `WindowEvent::Occluded(true)` 后停止 `request_redraw`；收到 `Occluded(false)` 时补画一帧。
- **定时器**：光标闪烁、tab 栏 spinner、同步输出超时，都用 `ControlFlow::WaitUntil(最近的 deadline)`，不用 `Poll`。
- **DEC 2026 同步输出**：缓冲和超时由内核负责。【事实】alacritty 把超时放在 parser 里，PTY 线程的 poll 超时取 `sync_timeout()`，到期后强制 `stop_sync` 并唤醒（`event_loop.rs` L229–L244）。所以内核接口需要提供 `sync_deadline() -> Option<Instant>`，供 PTY 线程设 poll 超时。快照接口在同步期间返回上一帧内容，或者返回"没有变化"。

### 1.4 PTY 线程的消息

```rust
enum PtyMsg {
    Input(Cow<'static, [u8]>), // 已编码的字节：按键、粘贴、IME 提交、内核应答以外的写入
    Resize(PtySize),           // 行列数加像素尺寸，见 §4
    Shutdown,
}
```

- 内核产生的应答（DA、DECRQM、`OSC 7501;?`、颜色查询等）在 PTY 线程的锁内产生，**由 PTY 线程直接写回 PTY**，不经过主线程。这样能力探测的往返延迟最小。Claude Code 启动时会先探测再决定是否发 OSC 7501，所以这条路径要快。
- 待写的应答有上限（sotty-term `io.rs` 的 `MAX_PENDING_REPLIES` 和 `MAX_REPLY_BATCH`）。子进程不读输入时，cat 一个塞满查询的文件能让应答比输入大好几倍：ac7 实测 XTGETTCAP 8.1 倍、DA1 4.7 倍，最坏是 DECRQSS `m`，13.2 倍。
  - 积压不是 0 时，加上新来的一批超过 1 MiB，就整批丢掉。
  - 积压是 0 时一批最多收 4 MiB。这是留给 OSC 52 读剪贴板这种一次性的大应答的：默认剪贴板上限 1 MiB，base64 以后约 1.33 MiB。
  - 所以每个 pane 的积压最多 4 MiB。
  - 按键、粘贴这些输入不算在里面，也不会被丢。
  - 丢弃的代价：丢掉的应答程序收不到，DA1、CPR、XTGETTCAP 这类查询要等程序自己超时。被丢的还包括 997 主题通知和 kitty 图形的应答。
  - 只有子进程长时间不读输入时才会走到这一步。【推断】正常程序的应答只有几 KiB。
- 主线程发的 `Input` 要先唤醒 poller。alacritty 的 `EventLoopSender` 就是 `channel.send` 加 `poller.notify()`。【事实】`event_loop.rs` L384–L400。

### 1.5 内核发给 app 的事件

内核在 PTY 线程的锁内产生事件（标题变化、BEL、OSC 52、OSC 7501、OSC 7、OSC 133、子进程退出等）。

【决策】PTY 线程放锁后把这批事件**一次性**通过 `proxy.send_event(CoreEvents(tab, Vec<CoreEvent>))` 发出去。这类事件很少，不合并。和渲染有关的变化不走事件，只走 `Wakeup` 加快照。

---

## 2. PTY

### 2.1 选型：alacritty_terminal::tty，还是 portable-pty

| 维度 | `alacritty_terminal::tty` 0.26 | `portable-pty` 0.9 |
|---|---|---|
| I/O 模型 | master fd 设为 `O_NONBLOCK`，实现 `EventedReadWrite`，注册进 `polling::Poller`。一个线程同时管读、写和子进程事件【事实 `tty/unix.rs` L296、L323–L380】 | `try_clone_reader()` 返回阻塞的 `Read`，写端另外 `take_writer()`【事实 `lib.rs` L97–L102】。至少要一个读线程，另加写和 wait 的处理 |
| 子进程退出 | 自带 SIGCHLD 信号管道，作为 poll 事件源，`next_child_event()` 不会漏【事实 L278–L296、L384–L403】 | `Child::wait()` 阻塞，或者轮询 `try_wait()` |
| 前台进程组 | 没封装，但 `pty.file()` 能拿到 master fd，自己调 `tcgetpgrp` | 有 `MasterPty::process_group_leader()`【事实 L107、`unix.rs` L374】 |
| macOS 登录 shell | 默认用 `/usr/bin/login -flp $USER /bin/zsh -fc "exec -a -zsh $SHELL"`，shell 成为登录会话，和 Terminal.app 行为一致【事实 L164–L192】 | 直接 spawn 命令 |
| IUTF8 | macOS 和 Linux 上会设置【事实 L207–L212】 | 没看到 |
| fd 泄漏防护 | 依赖 Rust 默认的 CLOEXEC | `close_random_fds()` 会关掉多余的 fd【事实 `unix.rs` L152、L276】 |
| 环境变量 | `Options.env` 可以加，但**固定注入** `ALACRITTY_WINDOW_ID` 和 `WINDOWID`【事实 L223–L229】；`tty::setup_env()` 会把 `TERM` 设为 `alacritty`（如果找得到这个 terminfo），不调用就不会设 | `CommandBuilder` 完全可控 |
| Windows | ConPTY：先找旁加载的 `conpty.dll`，找不到就用系统 API；`CreatePseudoConsole` 的 flags 传 `0`【事实 `tty/windows/conpty.rs` L31–L80、L122–L130】 | ConPTY：优先用旁加载的 `conpty.dll`；flags 是 `RESIZE_QUIRK \| WIN32_INPUT_MODE`【事实 `win/psuedocon.rs` L28–L31、L52–L89】 |
| 依赖 | 已经在依赖里（联调期临时后端和差分测试都要用） | 多一个依赖（会带进 nix、serial 等） |

【决策】**v1 用 `alacritty_terminal::tty`，从 `sotty-term` 的依赖里去掉 `portable-pty`。** 外面包一层 `sotty-pty`（或者 `sotty-app` 里的 `pty` 模块），对 app 只暴露这些：

```rust
pub struct PtyOptions { shell: Option<(PathBuf, Vec<String>)>, cwd: Option<PathBuf>, env: Vec<(String, String)>, size: PtySize }
pub struct PtySize { cols: u16, rows: u16, cell_w_px: u16, cell_h_px: u16 }
pub fn spawn(opts) -> Result<PtyHandle>;  // 返回后由 pty-io 线程接管
impl PtyHandle { fn foreground_pgid(&self) -> Option<i32>; fn child_pid(&self) -> u32; }
```

满足以下任一条件时，把 tty 模块拷进 `sotty-pty` 自己维护（许可允许，约 600 行），不再依赖 alacritty_terminal：

- 需要去掉 `ALACRITTY_WINDOW_ID` 和 `WINDOWID`。【推断】有些工具可能靠它们认出 alacritty，进而走错兼容分支。Codex 识别终端时 `TERM_PROGRAM` 优先，影响应该不大。
- 需要改 ConPTY 的 flags（见 §2.3）。
- sotty-vt 成为默认内核之后，想让 app 彻底摆脱 alacritty_terminal。

### 2.2 子进程环境

| 变量 | 值 | 说明 |
|---|---|---|
| `TERM` | `xterm-256color` | 【决策】不调用 alacritty 的 `setup_env()`。以后自带 `xterm-sotty` terminfo 再说 |
| `COLORTERM` | `truecolor` | |
| `TERM_PROGRAM` / `TERM_PROGRAM_VERSION` | `Sotty` / crate 版本 | agent-cli-integration.md §6.3 推荐选项 1 |
| `SOTTY_PANE_ID` | UUID，每个 pane 一个，跨重启保持 | hook 继承后用它定位 pane（agent-cli-integration.md §7 待验证项 #4） |
| `SOTTY_SOCKET` | socket 的绝对路径 | 见 §6.1 |
| `SOTTY_BIN_DIR` | `$TMPDIR/sotty-<app pid>/bin` 的绝对路径，里面只有软链接 `sotty`，指向命令行工具 | zsh 集成在第一次 precmd 时把它加到 PATH 前面；app 不改 PATH（path_helper 和用户的 rc 会重设）。找不到命令行工具时不设。见 §6.2 |
| `SOTTY_TOKEN` | 每个 pane 随机 128 bit，hex 编码 | 防止伪造上报 |

【推断】`LANG` 和 `LC_*`：从 Finder 或 Dock 启动的 app 通常拿不到这些变量，而 shell 里的中文显示依赖 UTF-8 locale。如果 `LANG` 没设，就补一个 `en_US.UTF-8`（Terminal.app 和 Ghostty 都这么做，需要核实）。

**继承的 fd**：子进程只继承 0、1、2。
- 【事实】2026-10-21 在测试进程里模拟 app 的状态：IPC 起来、离屏 GPU 画一帧（字体随之加载）、配置监视开着。之后让 shell 用 `lsof -p $$` 列自己的 fd，修之前多了 fd 6–9：
  - 四个都是 Metal 的 shader 缓存文件：`/var/folders/…/C/com.apple.metal/32024/libraries1.{data,list}` 和 `…/com.apple.metal/16777235_339/functions1.{data,list}`（目录名的含义没查）；
  - 都是读写打开的（lsof 显示 `u`），shell 和它启动的任何程序都能改写这些缓存；
  - IPC 的 socket、锁文件、ptmx、kqueue 没漏，Rust std 开的 fd 默认带 CLOEXEC；
  - 字体是 mmap，不占 fd。
- 【事实】真正的 .app 里（AppKit、窗口）还会不会多出别的 fd，没有在真窗口里看过。修法不挑来源，3 以上的全部关掉。
- 修法：`sotty-term/src/pty/unix.rs` 的 pre_exec 里，用 fcntl 给 3 及以上的 fd 设 FD_CLOEXEC，exec 时一起关掉。
  - 不用 posix_spawn 的 `POSIX_SPAWN_CLOEXEC_DEFAULT`：拿控制终端要在子进程里 `ioctl(TIOCSCTTY)`，posix_spawn 做不到。【实测】（macOS 27.0.1，C 小程序，子进程是程序自己，开 `POSIX_SPAWN_SETSID`）：不管是 dup2 继承的 slave，还是在 file action 里按路径重新打开 slave，子进程都没有控制终端，打不开 `/dev/tty`，`tcgetpgrp` 返回 -1。子进程换成 `/bin/sh`（bash 3.2）时 `ps` 能看到控制终端。【推断】是 bash 自己拿的，不是 posix_spawn 给的（没查 bash 源码），不能依赖。
  - 只设 CLOEXEC，不 close：std 用一个 CLOEXEC 管道把 exec 的错误报回父进程，这个管道的 fd 也在扫的范围里，关了它，exec 失败会被当成成功。测试 `a_shell_that_cannot_start_is_an_error` 要求程序不存在时 `pty::new` 返回 NotFound。【实测】把范围里的 fd 全部改成 close（报错管道一起关掉）时这个测试失败。【推断】只 close 别的 fd、留下这个管道的改法，它抓不到（报错照样能回到父进程）。
  - 扫的范围：父进程 spawn 前读一次 `/dev/fd` 取最大号，子进程扫到最大号再往上 64 个。新 fd 总是取最小的空闲号，读完到 fork 之间别的线程新开的 fd 不超过 64 个，就都在范围里。读不了 `/dev/fd` 时扫到 `getdtablesize()`。
  - 不一直扫到 `getdtablesize()`：【事实】从调高过上限的 shell 启动时（`ulimit -n` 是 1048576），getdtablesize 是 92160，spawn 的中位数从约 1 ms 涨到 10.3 ms（debug 构建，50 次）；launchd 给 GUI app 的默认 soft 上限是 256。
  - 按现在的做法，spawn 耗时和修之前看不出差别：中位数 0.88 ms 对 1.32 ms，差别在噪声里。
- shell integration 和 `SOTTY_SOCKET`、`SOTTY_BIN_DIR` 传的都是路径，不是 fd，不受影响。【事实】sotty-app 和 sotty-term 里没有有意传 fd 给子进程的代码。
- 测试：
  - sotty-term 的 `the_child_inherits_only_stdio`：父进程开一个低号、一个 900 号的 fd，都不带 CLOEXEC，子进程里都看不到，父进程自己的 fd 不受影响；
  - sotty-app 的 `the_shell_gets_no_fds_from_the_app`：上面那个场景下，lsof 列出的数字 fd 只有 0、1、2。

### 2.3 Windows（ConPTY）要考虑的事

以下全部是【推断】，v1 不做 Windows，只保证接口不挡路：

- **键盘编码会被 ConPTY 改写**：输入先经过 conhost 翻译成 `INPUT_RECORD`，再交给控制台程序。kitty 键盘协议这类 conhost 不认识的序列可能被吞掉，或者被改写。需要实测旁加载的新版 `conpty.dll` 加 `PSEUDOCONSOLE_WIN32_INPUT_MODE`，以及 portable-pty 里定义的 `PSEUDOCONSOLE_PASSTHROUGH_MODE (0x8)` 的效果。alacritty 传的 flags 是 0，所以这是可能需要自己维护 tty 模块的首要原因。
- **ConPTY 会自己重画屏幕**：resize 之后 conhost 会按它维护的缓冲区重新输出整屏内容，可能和内核自己的 reflow 冲突，导致内容重复或错位。`RESIZE_QUIRK` 就是为此加的。
- **没有前台进程组**：没有 `tcgetpgrp`，只能用 `CreateToolhelp32Snapshot` 遍历子进程树，按启发式规则找 agent 进程。`PtyHandle::foreground_pgid` 在 Windows 上要换成 `agent_candidates()` 之类的接口。
- **子进程退出**：用 `WaitForSingleObject` 的 watcher 线程（alacritty 有 `ChildExitWatcher`），接口上和 SIGCHLD 等价。
- **IPC**：Windows 上用 named pipe（`\\.\pipe\sotty-<user>-<pid>`），或者 AF_UNIX（Win10 1803 以后支持）。IPC 层要抽象成 `Listener`/`Stream`，不要直接用 `std::os::unix`。
- **分发**：要把 `conpty.dll` 和 `OpenConsole.exe` 跟应用一起打包（Windows Terminal 项目提供），行为才不受系统版本影响。

### 2.4 shell integration

agent-cli-integration.md §6.4 要求的 OSC 133 A/B/C/D、OSC 7、preexec 上报命令行，由 app 随包分发 zsh、bash、fish 脚本，通过环境变量自动注入：zsh 用 `ZDOTDIR` 包装，bash 用 `--rcfile`，fish 用 `XDG_DATA_DIRS`。Ghostty 也是这个做法。v1 先做 zsh（macOS 默认 shell）。

---

## 3. 输入

### 3.1 键盘

处理顺序：

1. **app 快捷键**先处理，命中就不再交给内核。

   | 动作 | macOS | Windows / Linux |
   |---|---|---|
   | 新建 tab | Cmd+T | Ctrl+Shift+T |
   | 关闭 tab | Cmd+W | Ctrl+Shift+W |
   | 切到第 N 个 tab | Cmd+1…9 | Alt+1…9 |
   | 上一个 / 下一个 tab | Cmd+Shift+[ / ] | Ctrl+Shift+Tab / Ctrl+Tab |
   | 复制 / 粘贴 | Cmd+C / V | Ctrl+Shift+C / V |
   | 回到底部 / 翻页 | Cmd+↑↓、Shift+PageUp/PageDown | Shift+PageUp/PageDown |
   | 退出 | Cmd+Q | — |

   v1 写死，不做配置界面。

2. 其他按键翻译成内核无关的 `KeyInput`，交给内核编码：

   ```rust
   pub struct KeyInput {
       pub action: KeyAction,          // Press | Repeat | Release
       pub key: LogicalKey,            // 从 winit::keyboard::Key 映射过来，命名键加字符
       pub physical: PhysicalKey,      // KeyCode，kitty 的 base layout key 要用
       pub text: Option<SmolStr>,      // winit KeyEvent.text
       pub unshifted: Option<char>,    // kitty 的 alternate keys 要用；macOS 用 key_without_modifiers()
       pub mods: Mods,                 // shift/ctrl/alt/super，左右分开
       pub location: KeyLocation,      // 小键盘 numpad 要用
   }
   // TerminalCore::encode_key(&KeyInput) -> Option<SmallVec<[u8; 16]>>
   ```

   **所有编码逻辑**都在内核里：legacy、kitty flags 1/2/4/8/16、modifyOtherKeys、DECCKM 应用光标键、DECKPAM 小键盘。app 不判断模式。Release 事件也要交给内核，只有在 kitty flag 2 打开时才会产生输出。

3. 结果非空就发 `PtyMsg::Input`，同时"回到底部"并清除选区（照 alacritty 的默认行为）。

- **Option 键**：【决策】v1 默认左 Option 当 Alt（`OptionAsAlt::OnlyLeft`），右 Option 保留 macOS 的特殊字符输入。【事实】winit 用 `WindowExtMacOS::set_option_as_alt` 设置（`$REG/winit-0.30.13/src/platform/macos.rs` L155–L164）。
- 【事实】winit 在 macOS 上有个行为：IME 处于预编辑状态时，被 IME 消费的按键**不会**再发 `KeyboardInput`；只有 `doCommandBySelector` 判定不归 IME 管的按键才会转发（`$REG/winit-0.30.13/src/platform_impl/macos/view.rs` L442–L498 中的 `had_ime_input` 和 `forward_key_to_app`）。所以 app 不需要自己判断"这个键是否被 IME 吃掉了"，也不能在收到 `Ime::Commit` 时再按 `KeyEvent.text` 发一遍。

### 3.2 IME 预编辑（macOS 重点）

【事实】winit 0.30 的 `Ime` 事件有四种：`Enabled`、`Preedit(String, Option<(usize, usize)>)`（光标位置按**字节**索引；`None` 表示隐藏光标；空串表示清除预编辑）、`Commit(String)`（之前一定先来一个空的 `Preedit`）、`Disabled`（`$REG/winit-0.30.13/src/event.rs` L774–L803）。

做法：

- 创建窗口时调用 `set_ime_allowed(true)`，一直开着。【事实】macOS 上只有打开 IME 才能输入 dead key 组合字符（`window.rs` L1274–L1275）。
- 预编辑状态**归 app**，每个 tab 一份：`preedit: Option<Preedit { text, cursor: Option<(usize, usize)> }>`。**不进内核**，因为它不是终端内容，不该被应用程序看见，也不该进 scrollback。
- 渲染：构建快照时，从光标格子开始覆盖预编辑文本。宽度按 Unicode 宽度算（汉字占 2 格），加下划线，预编辑里的光标按字节索引换算成格子位置。如果超出右边界，整体左移，保证预编辑光标可见（Ghostty 也是这么做的，需要核实）。预编辑期间隐藏终端光标。这需要 `RenderSnapshot` 支持一个 overlay 字段，要和开发人员 2 对齐（见 §8）。
- `Commit(text)`：清除预编辑，把 `text` 交给 `core.encode_text(&text)` 再写进 PTY。【推断】kitty flag 8（report all keys as escape codes）打开时，IME 提交的文本仍按 UTF-8 文本发送，Ghostty 是这么处理的，需要和开发人员 1 确认。
- `Disabled`：清除预编辑，重画。

**候选窗位置**：

- 【事实】`Window::set_ime_cursor_area(position, size)` 接收窗口内容区坐标，macOS 实现会换算成逻辑坐标，在 `firstRectForCharacterRange` 里转成屏幕坐标返回给输入法（`window_delegate.rs` L1553–L1562、`view.rs` L377–L390）。
- 计算方法：

  ```
  origin_px = content_origin（tab 栏高度加上内边距）
            + (cursor_col + preedit_cursor_cells) * cell_w,
              cursor_row * cell_h
  size_px   = (cell_w, cell_h)
  ```

  全部用物理像素，传 `PhysicalPosition` 和 `PhysicalSize`，winit 自己除以 scale factor。【推断】macOS 中文输入法会把候选窗放在这个矩形下方；如果下方空间不够，会放到上方。
- 更新时机：光标所在格子变化（每次取快照后比较）、预编辑变化、resize、scale factor 变化、切换 tab、视口滚动。**只在值变化时调用**，并且只在 `Enabled` 和 `Disabled` 之间调用（winit 文档的要求）。
- 【推断】Claude Code 这类 TUI 自己画输入框，真实光标可能停在输入框里，也可能被隐藏（DECTCEM）并移到别处。候选窗跟随的是"终端光标"，所以要实测 Claude Code 里的位置对不对。不对的话，再考虑用"最后一次光标可见时的位置"。这一条列入 §9 待验证。

### 3.3 鼠标

- **像素换算成格子**：`col = (x - origin_x) / cell_w`，`row = (y - origin_y) / cell_h`，夹在网格范围内。还要保留格子内的像素偏移，SGR-Pixels（1016）要用，选区判断左右半格也要用。
- **上报 vs 选区**：内核报告当前鼠标模式（1000/1002/1003，编码方式 SGR 1006 或 1016）。开了上报时，按键、移动、滚轮都交给 `core.encode_mouse(MouseInput)`。**按住 Shift 时绕过上报**，改做本地选区（各家终端的惯例）。
- **滚轮**：
  1. 开了鼠标上报：编码成滚轮按键（64/65）。
  2. 在 alt screen、没开上报、开了 alternate scroll（1007）：转成 ↑/↓ 方向键。
  3. 其他情况：滚动 scrollback 视口。
- **触控板**：macOS 触控板发 `MouseScrollDelta::PixelDelta`，按 `cell_h` 累积，不足一行的余量留到下次。【推断】Claude Code 的 fullscreen 模式用 alt screen 加鼠标捕获（agent-cli-integration.md §2.2），这时滚动走第 1 条，由 Claude Code 自己滚。
- **焦点上报（1004）**：`WindowEvent::Focused` 和切换 tab 都要触发 `core.encode_focus(bool)`。【事实】两个 CLI 都靠焦点判断"用户是否离开"，再决定发不发通知（agent-cli-integration.md §2.2、§3.3）。注意不要在 bracketed paste 中途插入焦点事件（§2.7）：粘贴是一次性写入的，只要焦点事件和粘贴走同一个 `PtyMsg` 队列，就不会插进中间。

### 3.4 选区

【决策】**选区状态放在内核**：锚点要跟着内容走（新输出把内容推进 scrollback、resize 时 reflow），只有存储层知道行的身份。Ghostty 用 `Pin`，alacritty 的 `Selection` 也在 `Term` 里。

app 负责的手势：

| 手势 | 选区操作 |
|---|---|
| 单击拖动 | `start(Simple)` → `update` |
| 双击 | 选词（分词规则由内核定，比如 URL 和路径的字符集） |
| 三击 | 选行 |
| Shift+单击 | 扩展已有选区 |
| Option+拖动 | 块选择（矩形） |
| 拖到窗口上下边缘外 | 自动滚动（定时器，速度和越界距离成正比） |

需要的内核接口：`selection_start(point, kind)`、`selection_update(point)`、`selection_clear()`、`selection_text() -> Option<String>`。快照里带上选区范围，供渲染高亮。

### 3.5 复制、粘贴和 OSC 52

- **剪贴板**：主线程创建一个 `arboard::Clipboard`，长期持有，用 `get_text()` / `set_text()`（【事实】`$REG/arboard-3.7.0/src/lib.rs` L90–L99）。Linux 上的 primary selection 以后用 `LinuxClipboardKind::Primary` 加"选中即复制"，v1 不做。
- **复制**：Cmd+C → `core.selection_text()` → `set_text`。没有选区时，Cmd+C **不发** `^C`（macOS 惯例）。
- **粘贴**：Cmd+V → `get_text()` → `core.encode_paste(&text)`。由内核根据 2004 模式决定：开了 bracketed paste，就包上 `ESC[200~ … ESC[201~`，并去掉文本里的 `ESC[201~`，防止提前结束粘贴；没开，就把 `\n` 换成 `\r`。【推断】没开 bracketed paste 时粘贴多行文本有安全风险（每一行都会立刻执行）。v1 先不弹确认框，等配置系统做好后加上。
- **OSC 52**：内核解析后发 `CoreEvent::ClipboardStore { selection, data }` 或 `ClipboardLoad`。app 的策略：
  - 【决策】**写入**：v1 默认允许，单次最大 1 MiB，写入后在 tab 栏或状态区显示一条提示，文案用 "Copied to clipboard"。依据：Claude Code 复制选区时会回退到 OSC 52（agent-cli-integration.md §2.2），默认禁用会让它在 fullscreen 模式下复制不了。
  - **读取**：默认拒绝，不应答。调研文档要求"读取默认关闭"。
    - 应答长度现在不受 `max_bytes` 限制（2026-10-23 查，【读源码】）：sotty-vt 的 `clipboard_reply`（`terminal/osc.rs`）把 app 给的内容整个 base64 后写进应答，不看 `ClipboardPolicy::max_bytes`；alacritty 后端的 `reply_clipboard` 也一样。写入那条路是查上限的。
    - 现在走不到，三处挡着：`ClipboardPolicy::default()` 的 `allow_read` 是 false；Session 一直用默认策略，没有配置能打开；`allow_read` 为 false 时 sotty-vt 不排读取请求、不发 `ClipboardLoad`，appcore 收到了也只记 debug，产品代码里没有地方调 `reply_clipboard`。
    - 【待做】打开读取时一起补：
      - sotty-vt：`clipboard_reply` 的内容超过 `max_bytes` 时回一个空应答（`ESC ] 52 ; c ; ST`），程序不用等到超时，挂着的请求照常出队。【待验证】xterm 是不是这样约定的，做之前查 xterm 的源码。这一条交给 sotty-7e。
      - appcore：应答之前先看剪贴板内容的长度，超过上限就不读全文。
    - 【推断】不补的话：PTY 线程一批应答超过 `MAX_REPLY_BATCH`（4 MiB）就整批丢掉，剪贴板大于约 3 MiB 时程序收不到应答、要等超时，但主线程已经读了一份完整的剪贴板，sotty-vt 里又分配了约 1.33 倍的 base64。
    - sotty-term `io.rs` 里"4 MiB 放得下一整条应答"这个不变式，只按默认的 1 MiB 核过（测试 `a_full_clipboard_reply_fits_in_a_batch`）。`max_bytes` 改成可配置以后，它要靠 `clipboard_reply` 自己限长来保证。

### 3.6 实验：给 winit 视图补 Services 和无障碍，会不会破坏输入法（2026-10-20）

这是 ui-approaches.md §6 的第 1 项待验证。

**做法**（`crates/sotty-platform/src/macos/view.rs`）：
- 不改 winit 的类。运行时以 `WinitView` 为父类注册一个子类 `SottyWinitView`，然后用 `object_setClass` 把这一个视图实例换成子类，KVO 用的也是这个办法。
- 子类只**新增或覆盖**这几个方法：`validRequestorForSendType:returnType:`、`writeSelectionToPasteboard:types:`、`isAccessibilityElement`、`accessibilityRole`（`AXTextArea`）、`accessibilityValue`（可见文本）、`accessibilitySelectedText`。
- `NSTextInputClient` 的方法一个都不碰（后来 §3.7 覆盖了 `keyDown:` 和 `insertText:replacementRange:`）。不加实例变量，实例的内存布局不变。
- 实验程序是 `crates/sotty-platform/examples/view_extensions.rs`，可以带 `--no-patch` 跑对照组。

**结果**（本机 macOS 27，winit 0.30.13）：

下表中标 † 的三行是 2026-10-20 当天用 System Events 往窗口敲键、读菜单测出来的。这种做法后来被 AGENTS.md「协作」一节禁止了（不许向系统注入合成键鼠事件），**复测一律改用 `examples/view_extensions.rs` 文件头里的手动步骤**。

| 检查项 | 补丁版 | 对照组 | 怎么测的 |
|---|---|---|---|
| 实例的类 | `SottyWinitView` | `WinitView` | 程序内自检 |
| 遵守 `NSTextInputClient`、11 个输入法方法和 `keyDown:` 都还在 | 是 | 是 | `conformsToProtocol:`、`respondsToSelector:` |
| `inputContext` 非空、视图是第一响应者 | 是 | 是 | 程序内自检 |
| 模拟输入法调用：`setMarkedText` → `insertText` → `unmarkText` | `Enabled`、`Preedit("zhong")`、`Preedit("")`、`Commit("中")` | 完全相同 | 收到的 winit `Ime` 事件 |
| `set_ime_cursor_area` 之后 `firstRectForCharacterRange` 返回的屏幕坐标 | 位置和尺寸都对 | 相同 | 程序内自检 |
| ABC 输入源下敲 "ni" † | 收到 `n`、`i` 两个 `KeyboardInput` | 相同 | 收到的 winit 事件 |
| Services：有选区时视图自己当纯文本的发送方 | `validRequestor` 返回视图；`writeSelectionToPasteboard` 写入 "sotty" | 返回 nil | 程序内自检 |
| Services 菜单 † | 列出文本类服务，并且可用（"在词典中查询"、"Eudic • 翻译选中内容"等） | — | 从外部读取菜单 |
| 无障碍 † | 外部 AX 客户端读到 `AXTextArea`，值是可见文本 | 视图不在 AX 树里，`accessibilityRole` 是 `AXUnknown` | 从外部读取 UI 元素 |

**结论**：
- 【事实】用子类加方法的办法补 Services 和最低限度的无障碍，没有改变 winit 的输入法路径。输入法方法、输入上下文、模拟的组字和提交序列、候选窗定位、普通按键，补丁版和对照组完全一致。
- 【决策】v1 就用这个办法，不 fork winit。

**还没验证的**：
- 真实拼音组字没测到。这个进程里的输入源是 ABC，没有切到拼音；而切换输入源会改变用户的系统状态，所以没有自动去做。
- 自动敲键的实验会抢焦点，当天出现过按键发到别的应用、用户的按键被实验窗口截走的情况，所以这类验证**只能手动做**，步骤见 `crates/sotty-platform/examples/view_extensions.rs` 文件头（拼音组字、Services 菜单、Accessibility Inspector、`--no-patch` 对照）。
- 注意：模拟输入法提交之后，要像 `NSTextInputContext` 那样调用 `unmarkText`。不调的话，winit 会残留 marked text，下一次真实按键也会被当成提交（实验里第一次漏掉了这一步，出现过 `Commit("n")`）。

**接进 sotty-app**（2026-10-21）：
- `create_window` 在开始收键盘事件之前调 `extend_view`，失败时记 warn（debug 构建还会弹启动提示）；`exiting` 里调 `forget_view`。窗口只在进程退出时销毁，所以没有别的地方要调。
- 文字来源是 `view_text.rs` 的 `ViewText`，`paint` 每帧把它指向活动 pane：
  - 可见文本读 pane 自己那份快照（`Pane::shared_snapshot`），也就是最近一次画出来的内容。不另外向内核取快照：内核按快照的 `source` 做增量，换一份快照去取，渲染端那份下一帧就得整份重写。
  - 每行去掉行尾空白，宽字符的占位格和 kitty 图片占位格不出字，多码点 cluster 整个输出，行之间用 `\n` 连接。
  - 选区从内核取（`selection_text`），只选中空白时不报。
- `handle_ime` 的规则抽成了 `ime_step`。输入法修补之后，不经组字的提交会多出 Preedit 事件（§3.7），测试 `a_commit_without_composing_is_committed_once` 确认文字只提交一次，最后没有残留的预编辑。
- 要手动验证的：
  - Services 菜单在有选区时可用；
  - Accessibility Inspector 能读到可见文本；
  - 拼音组字和 Option 组合键照常；
  - 步骤见 `crates/sotty-platform/examples/view_extensions.rs` 文件头，这次换成在 Sotty 本身里做。

### 3.7 输入法提交的修补（2026-10-21）

背景和原因见 `docs/research/app-shell-architecture.md` §1.4：winit 0.30.13 的 `insertText:` 只在有 marked text 时才提交。

**修补前**【实测】（`tests/macos_ime.rs` 在修补前的结果，和 §1.4 的实验一致）：
- 不经组字的 `insertText:`，一个事件都没有。字符检视器、听写插入的字会丢。
- 【推断】拼音的中文标点在 keyDown 里把 "." 换成 "。"，按同样的路径会丢掉 "。"，收到的是按键本身的 "."。

**做法**（`crates/sotty-platform/src/macos/view.rs` 的 `key_down`、`insert_text`）：
- `keyDown:` 记下事件的 `characters` 和 `charactersIgnoringModifiers`，再调 winit 的实现。
- `insertText:` 满足下面三个条件时，先把文字设成 marked text，再调 winit 的实现，winit 就会发 `Commit`：
  - 没有 marked text；
  - 文字不是按键本身的字符；
  - 文字不是控制字符。
- 在 keyDown 外面提交之后，再设一次空的 marked text，把 winit 的状态从 Committed 拉回 Ground，下一个键就不会被吞（例如组字中用鼠标点候选词之后）。不用 `unmarkText`，因为它会让输入法丢弃组字。
- 【实测】左 Option 当 Alt 时，winit 交给输入法的是 `charactersIgnoringModifiers`（"a"，不是 "å"），所以两种字符都要比较。只比 `characters` 的话，左 Option+A 会变成 `Commit("a")`。

**app 侧收到的事件**：
- 在 keyDown 外面、不经组字的提交（字符检视器、听写）：依次收到 `Preedit("。")`、`Preedit("")`、`Commit("。")`、`Preedit("")`，最后那个来自复位。
- 在 keyDown 里、不经组字的提交（拼音的中文标点）：`Preedit("。")`、`Preedit("")`、`Commit("。")`，没有最后的 `Preedit("")`。keyDown 里不复位：winit 在 `interpretKeyEvents` 之后自己把 Committed 拉回 Ground（【事实】winit 0.30.13 `src/platform_impl/macos/view.rs` 的 `keyDown:`）。【推断】这个事件顺序是按源码推出来的，自动测试造不出这种情况（见下面"测不到的"）。
- 之前是 `Disabled` 状态时，最前面还会多一个 `Enabled`。
- `handle_ime` 不用改。
- **生效条件**：sotty-app 要对每个窗口的视图调用 `sotty_platform::extend_view`，在视图销毁前调用 `forget_view`。sotty-app 在 `create_window` 和 `exiting` 里接上了（§3.6「接进 sotty-app」）。

**测试**：`crates/sotty-platform/tests/macos_ime.rs`，用不显示的窗口，把合成调用直接交给视图。
- 覆盖的场景：
  - 普通键；
  - 不经组字的插入（NSString 和 NSAttributedString）；
  - 组字后在 keyDown 外面提交，再按一个键；
  - 控制字符；
  - 左 Option、右 Option。
- `view.rs` 的单元测试：嵌套的 `keyDown:` 返回、或者里面 panic 之后，恢复的是外层按键的字符，不是 `None`。
- 变异检查 8 处，都能抓到：
  - 去掉"先设 marked text"；
  - 去掉复位；
  - 只比 `characters`；
  - 不判断按键字符；
  - 不判断控制字符；
  - `keyDown:` 不记 `charactersIgnoringModifiers`；
  - 不恢复上一次的 `keyDown:` 状态；
  - 恢复成 `None` 而不是外层按键的字符（只有上面的单元测试抓得到）。
- **测不到的**：keyDown 里输入法改写了字符（"." → "。"）。【实测】合成按键时，ABC 输入源插入的总是事件自己的 `characters`，造不出这种情况。"只在 keyDown 外面复位"这个条件有测试：改成 keyDown 里也复位时，普通键的 `KeyboardInput` 就没了，"plain key" 那一步会失败。
- 复位用空的 marked text 而不用 `unmarkText`（`unmarkText` 会让输入法丢弃组字），只能手动验证：第 7 步。

**手动验证**：步骤见 `crates/sotty-platform/examples/view_extensions.rs` 文件头的第 6–9 步。

---

## 4. resize、scale factor、scrollback 和多 tab

### 4.1 网格尺寸

```
cell_w, cell_h  由 sotty-render 根据字体和 scale factor 给出（物理像素）
content = inner_size - tab 栏高度（自绘方案才有） - 2 * padding
cols = max(content.w / cell_w, 2)，rows = max(content.h / cell_h, 1)
```

除不尽的余数放在右侧和底部。【决策】v1 不调用 `set_resize_increments` 把窗口尺寸吸附到格子整数倍：吸附在 macOS 上会让窗口拖动不跟手，体验差。

### 4.2 resize 流程

1. `WindowEvent::Resized(physical)` 时：先重配 surface（每次都要），重算 `cols × rows`。如果变化了，只把"待处理的网格尺寸"记下来。
2. 在 `about_to_wait` 里**合并**本轮所有 resize（macOS 拖动窗口时会连续收到很多 `Resized`），然后对**活动 tab** 的每个 pane 依次（后台 tab 见下面的决策）：
   1. 加锁，`core.resize(cols, rows)`（内核 reflow），放锁；
   2. 发 `PtyMsg::Resize(PtySize { cols, rows, cell_w, cell_h })`，PTY 线程调用 `TIOCSWINSZ`，子进程收到 SIGWINCH。
3. 顺序是"先 reflow 内核，再通知子进程"。这样子进程收到 SIGWINCH 后重画时，内核已经是新尺寸。

【决策，2026-10-26 改】**只当场 resize 活动 tab**（`Session::apply_pending_grid`）。后台 tab 记成落后：切过去时在画它、交给它按键之前补上；没切过去的，在停下 300 ms 没有新的 resize 以后，由 tick 每次补一个 pane，两次之间隔 16 ms，被遮挡、不在前台的窗口也补。原因：每个 pane 的 reflow 要在主线程持锁做，耗时和 scrollback 成正比（scrollback 上限要升到每个 pane 50 MiB），tab 多了拖动窗口的每一下都要把 N 个 tab 全 reflow 一遍（`sotty-vt-reflow.md` §7 第 5 条）。
- 原来的决策是后台 tab 也立即 resize。理由是后台 tab 里的 Claude Code 这类 TUI 按自己认为的尺寸画界面，晚一点 resize，切过去时会先看到一帧错乱的画面，OSC 7501 状态的上下文也会对不上。那条决策本身留了退路："如果太慢，后台 tab 改成防抖"，现在的做法就是这条退路。
- 为什么改：切过去时在第一帧之前已经补好了内核的网格，所以原来担心的情况只剩一种，就是下一条说的。
- 还剩的风险：改完尺寸 300 ms 内（加上补前面几个 pane 的时间）就切过去。这时里面的全屏程序（vim、agent）在切过去那一刻才收到 SIGWINCH，第一帧是内核 reflow 过的旧画面，等它自己重画以后才对。没切过去的程序晚 300 ms 左右收到新尺寸，拖动过程中只收一次 SIGWINCH，不是每一下都收。
- 测量（2026-10-26，release，进程内离屏，`session/tests/resize_bench.rs`；frame-bench 要开真窗口，没用）：
  - 条件：每个 pane 的 scrollback 写满 10 MiB（48 列时约 2.45 万行，149 列时约 8500 行）；窗口在两个宽度之间来回改 40 步；改前、改后各用自己的 target，在计时锁里各跑 3 轮。下面是每一步的 p50，`apply_pending_grid`（内核 reflow）和整个 `resized`（reflow 加画帧）分开写，单位 ms。
  - 8 个 tab，790×500 px（48×13）：reflow 改前 7.7–9.1，改后 1.0–1.1；`resized` 改前 8.6–10.3，改后 7.9–8.1。
  - 8 个 tab，2400×1500 px（149×45）：reflow 改前 5.3–5.5，改后 0.7–1.0；`resized` 改前 8.0–8.4，改后 8.2–8.4。
  - 16 个 tab，790×500 px：reflow 改前约 15.5，改后 1.0–1.2；`resized` 改前约 16.3，改后约 8.0。改前每一步要两帧，掉到 60 Hz；改后还是一帧。
  - 单个 pane resize 一次：48 列约 0.96，149 列约 0.67。
  - 【推断】8 个 tab 时 `resized` 合计看不出差别，是因为改尺寸期间画帧要等上一帧的 GPU 做完，一步的总耗时被卡在约 8 ms，改前多出来的 reflow 落在这段等待里。改前的 reflow 这时已经用掉一帧的九成，后台 pane 再多就超过一帧。
  - 50 MiB 等 scrollback 压缩合进来再量。
- **手动验证**：后台 tab 里跑着 vim 或 agent，拖窗口边缘改尺寸，松手后立刻切到那个 tab，看第一眼有没有错乱；再等 1 s 以上切回去，应该直接是新尺寸的画面。

### 4.3 scale factor 变化

1. `ScaleFactorChanged`（拖到另一块屏幕时）：winit 0.30 默认保持逻辑尺寸，随后会来一次 `Resized`。
2. app 通知 sotty-render 按新的 scale factor 重新计算字体像素大小（pt × scale）和格子尺寸，并重置字形图集（render-proto 已经实现）。
3. 拿到新的 `cell_w` 和 `cell_h` 后，走 §4.2 的 resize 流程。像素尺寸变了但行列数可能不变，这时仍要发 `PtyMsg::Resize`，因为 `TIOCSWINSZ` 里有像素尺寸字段，kitty 图片协议等功能要用。
4. 【事实】render-proto 只有一块屏幕，**没测过跨屏拖动**（render-proto.md L57）。列入验证项。

### 4.4 scrollback 视口

- 视口偏移（`display_offset`）放在内核，原因同选区。app 调用 `core.scroll_viewport(Scroll::Lines(n) | PageUp | PageDown | Top | Bottom)`。
- 回到底部的时机：用户按键（交给内核编码的那类）、粘贴、IME 提交。滚动到上面时**有新输出不跳回底部**（alacritty 的默认行为）。
- scrollback 上限由内核配置。【事实】libghostty 只有按字节限制才快（handoff.md §4）。sotty-vt 也按字节计，app 默认每个 pane 50 MiB，按没压的大小算（`setup::term_config`，依据见 sotty-vt-compress.md §9）。
- 滚动条：浮层式，和 macOS 默认的一样（`crates/sotty-appcore/src/scrollbar.rs`）。
  - 平时隐藏；视口偏移变化（滚轮、触控板、翻页、拖动）后在 pane 右边缘显示一条细滑块，停下 1 秒后直接消失，不做淡出动画，所以空闲时只多一次定时唤醒。
  - 指针移到右边缘 14 pt 以内时显示并变粗（6 pt → 10 pt），可以拖动滑块；点滑块以外的轨道翻一页，对应 macOS"点按滚动条时：跳到下一页"这个系统默认选项。
  - 画在网格上面，不占列宽。数据来自快照的 `viewport.display_offset` 和 `history`，history 为 0（alt screen、还没有 scrollback）时不显示。
  - 在滚动条上按下不开始选区，也不上报给程序：命中判断放在 `mouse::Pointer` 前面。
  - 颜色从主题的 `text_dim` 加透明度推导，没有新增主题键。
  - 【推断】往上翻看时如果还有新输出，内核为了保持画面不动会增加偏移，滚动条也会因此显示。
- v1 没有搜索，内核接口给搜索留好位置就行。

### 4.4.1 关闭前确认

- 关 tab（Cmd+W、×）、关窗口、Cmd+Q 之前，如果 tab 里还有任务在跑就先问（`crates/sotty-appcore/src/closing.rs`）。"在跑"的判断：PTY 的前台进程组不是 shell 自己。macOS 的默认 shell 由 `/usr/bin/login` 启动，pane 的子进程是 login，这时"前台组长的父进程是 login"也算 shell 空闲。
- 取舍：后台作业（`&`、Ctrl+Z 挂起的）不在前台，判为空闲，关 tab 时会收到 SIGHUP；shell 里 `exec` 成别的程序后，那个程序会被当成 shell，漏判。
- 从 Dock 退出、关机、注销走 `applicationShouldTerminate`，由 sotty-platform 接管后再加确认。

### 4.4.2 图片的限制

- app 目前没有调用 `TerminalCore::set_image_policy`，sotty-vt 用的是 `sotty_core::ImagePolicy::default()`：
  - 开启图片；
  - 不读本地文件（`allow_file` 关着，`t=f` 和 `t=t` 临时文件都挡住），也不读共享内存（`t=s`）；
  - 每个终端的图片数据总共最多 320 MiB。数值取自 kitty，但 kitty 文档写的是"320MB per buffer"（按 buffer 算），口径不完全一样；
  - 单张图片的宽、高最多 8192 像素。
- alacritty 后端不支持图片（`set_image_policy` 是默认的空实现），只作对照用。
- 以后加配置项时，在创建 pane 时和配置重载时调用 `set_image_policy` 接上。

### 4.5 数据结构

```rust
struct App {
    windows: HashMap<WindowId, WindowState>,
    tabs: SlotMap<TabId, Tab>,        // tab 不属于某个窗口，由 TabHost 决定放在哪里（§5）
    host: Box<dyn TabHost>,
    proxy: EventLoopProxy<UserEvent>,
    clipboard: arboard::Clipboard,
    ipc: IpcHandle,                   // ipc 线程的 sender
    agents: AgentsHandle,             // agents 线程的 sender
    config: Config,                   // v1 只有写死的默认值
}

struct WindowState {
    window: Arc<Window>,
    renderer: sotty_render::Renderer,  // 一个 surface
    metrics: CellMetrics,             // cell_w/h、baseline、scale factor
    grid: GridSize,                   // 当前的行列数
    pending_grid: Option<GridSize>,   // §4.2 合并 resize 用
    focused: bool,
    occluded: bool,
    ime_enabled: bool,
    last_ime_area: Option<(PhysicalPosition<u32>, PhysicalSize<u32>)>,
}

struct Tab {
    id: TabId,
    pane: Pane,                       // v1 一个 tab 一个 pane；以后做分屏时改成 pane 树
    // 标题现在放在 Pane 里（title、auto_title、custom_title、fallback_title），规则见下面「tab 标题」
    agent: AgentView,                 // 从 sotty-agents 的融合结果复制一份：状态、未读、来源、名字
    attention: Attention,             // BEL、未读的 done
}

struct Pane {
    pane_id: Uuid,                    // SOTTY_PANE_ID
    token: [u8; 16],                  // SOTTY_TOKEN
    core: Arc<FairMutex<Box<dyn TerminalCore>>>,
    io: PtyIoHandle,                  // tx: Sender<PtyMsg>、poller 唤醒、JoinHandle
    child_pid: u32,
    wakeup_pending: Arc<AtomicBool>,
    preedit: Option<Preedit>,
    exited: Option<ExitStatus>,       // 子进程退出后 tab 保留，显示 "Process Exited"，按任意键关闭
    snapshot: RenderSnapshot,         // 每个 pane 一个可复用 buffer，减少分配
}
```

- `TabId` 用 slotmap，这样 tab 在 UI 层面换窗口（原生方案里把 tab 拖出去）时 ID 不变。
- `Pane` 单独作为一层，现在多一层间接，换来以后分屏时不用改 agent 集成和 IPC：它们都按 `pane_id` 寻址。
- tab 标题（2026-10-21，`Pane::shown_title`）。显示的标题按优先级从高到低取第一个非空的：
  1. 用户起的名字（Rename Tab，`custom_title`）；
  2. OSC 7501 根记录的 title（`status_title`，2026-10-26 加，term-notify.md §2）：每条记录整条替换，没带 title 就清掉；记录被删、OSC 133;A、子进程退出时也清掉；
  3. 程序用 OSC 0/2 设的标题（`auto_title`）；
  4. 前台不是 shell 时，前台进程组组长的名字（vim、cargo、ssh）。按路径和 argv 取，认得出的 agent 用它的名字（Claude 的可执行文件名是版本号），别的用户的进程（`sudo`）用可执行文件名。组长先退出、组还在时（`true | sleep 30` 里的 true），用组里剩下的第一个进程；
  5. 前台是 shell 时，工作目录的最后一段，家目录显示 `~`，根目录显示 `/`。判断家目录只比路径、不碰文件系统（标题在主线程上算，目录可能在卡住的网络盘上）：目录等于 `$HOME` 原样，或者等于 `$HOME` 解析过符号链接的真实路径就算。真实路径缓存起来，`$HOME` 变了才重算。shell 进程的目录（`proc_pidinfo`）已经是真实路径，OSC 7 的 `$PWD` 通常和 `$HOME` 写法一样；经过别的符号链接报上来的家目录认不出，显示目录名。结尾的斜杠不影响 `Path` 的比较。【实测】debug 构建 2000 次，目录不是家目录时一次 `dir_label`（含取 `$HOME`）从中位数约 10 µs、p99 41–146 µs 降到中位数 292 ns、p99 约 400 ns；release 中位数 125 ns。【推断】`working_dir()` 里判断目录还在不在的 `is_dir` 仍是一次 stat，网络盘卡住时同样会卡主线程，新 tab 取目录也走它，这次没改。目录按 `working_dir()` 的顺序从本机的 OSC 7 开始取，ssh 里远端报的 OSC 7 不用；
  6. `Shell`（`pane::DEFAULT_TITLE`，代码里只有这一处）。
  - 4、5 是同一个 `fallback_title`，也经过 `display_title` 清理（进程名、目录名可能带控制字符或 bidi 字符）。
  - 只有 1～3 都为空、子进程还没退出的 pane 才去查进程和目录。触发：有 PTY 输出（`UserEvent::Wakeup`）、OSC 133 的 A 和 C（前台可能换了）、程序清空了标题、用户清掉了名字。每个 pane 每 500 ms 最多查一次（`TITLE_INTERVAL`）。被挡掉的、以及每次查完之后的一次确认，由 `agent_wake` 排定时补上：输出常常比前台切换早，只查前沿会停在旧结果上。空闲时不轮询。
  - 【实测】release 构建，2000 次取中位数：前台是 shell 时一次 5.5 µs，前台是程序时一次 11.9 µs。其中 `tcgetpgrp` 3.5 µs，读路径和 argv 7.3 µs，shell 的 cwd 0.7 µs。
  - 显示结果真的变了，`title_generation` 才加 1，窗口标题（活动 tab）和 tab 栏跟着变。
  - 行为变化（orchestrator 已接受）：以前没有标题时窗口标题显示 "Sotty"，现在是第 4～6 级的结果（程序名、目录名或 `Shell`）；session list 里的名字也跟着变。
- 关闭 tab：发 `PtyMsg::Shutdown` → PTY 线程退出 → drop 掉 `Pty` → 从 slotmap 移除。【事实】alacritty 的 `Pty::drop` 会给子进程发 `SIGHUP`，然后**阻塞调用** `child.wait()`（`tty/unix.rs` L309–L320）。所以 **drop 必须发生在 PTY 线程里，不能在主线程**，否则一个忽略 SIGHUP 的子进程会卡住 UI。主线程不 join PTY 线程，让它自己退出。如果前台进程不是 shell（说明有程序在跑），弹确认框。v1 先只在 Claude Code 或 Codex 运行时确认。
- 挂断（2026-10-21，§9 #5）：
  - `Pty::drop` 的顺序是：发 SIGHUP，**关掉 master**，等子进程退出。上游 alacritty 是等完才关 master。关掉以后内核挂断终端：前台进程组收到 SIGHUP，读 tty 的进程拿到 EOF。
  - 不发 SIGKILL。子进程忽略 SIGHUP、又不读写 tty 时（比如 `sh -c "trap '' HUP; sleep 600"`），PTY 线程会一直等到它自己退出。线程等待之前先放掉内核（连同 scrollback）和 listener，所以每个这样的 tab 只留下一个阻塞的线程。挂断 1 s 后子进程还没退出，记一条 warn（带 pid），之后也不发 SIGKILL（用户确认过；测试 `a_child_that_outlives_the_hangup_does_not_hold_the_core` 在 1.5 s 时检查子进程还活着）。Ghostty（MIT，`src/termio/Exec.zig` 的 `killPid`）也是一直等，不强杀。
  - app 退出时不等这些线程：没有任何地方 join PTY 线程，`main` 返回后进程直接结束。测试是 `pane.rs` 的 `quitting_does_not_wait_for_a_child_that_ignores_the_hangup`。
  - `Pane` 持有的 `ForegroundProbe` 是 master 的一份 dup，只要它还开着，挂断就会推迟。所以 probe 不能比 `Pane` 活得久。`Pane` 在主线程上 drop 时 probe 也一起关掉。

---

## 5. tab 栏：两种 UI 方案都能接

orchestrator 还在调研 UI 方案（`docs/research/ui-approaches.md`）。app 这边让 tab 栏只通过下面的接口和 app 交互：

```rust
/// app → tab 栏：每次 tab 列表、标题、状态变化时推送一份完整模型（tab 数量很少，直接全量）
struct TabBarModel { tabs: Vec<TabItem>, active: TabId }
struct TabItem {
    id: TabId,
    title: String,                    // 显示标题（已去掉 agent 标题里的 spinner 字形）
    agent: Option<AgentBadge>,        // §6.4
    unread: bool,
    progress: Option<Progress>,       // OSC 9;4
    exited: bool,
}

/// tab 栏 → app
enum TabAction { Select(TabId), Close(TabId), New, Move { id: TabId, to: usize }, Rename(TabId, String) }

/// 决定 tab 和窗口的对应关系，以及 tab 栏画在哪里
trait TabHost {
    fn open_tab(&mut self, app: &mut AppCtx, tab: TabId);   // 自绘方案：加进当前窗口；原生方案：新建一个 NSWindow
    fn close_tab(&mut self, app: &mut AppCtx, tab: TabId);
    fn activate(&mut self, app: &mut AppCtx, tab: TabId);
    fn update_model(&mut self, model: &TabBarModel);
    fn content_rect(&self, window: WindowId) -> PhysicalRect; // 终端内容区（扣掉 tab 栏）
    fn window_event(&mut self, ev: &WindowEvent) -> Option<TabAction>; // 自绘方案用来做 tab 栏的鼠标命中测试
}
```

| | 方案 A：统一自绘 | 方案 B：macOS 原生 tab |
|---|---|---|
| 窗口和 tab 的关系 | 一个窗口、一个 surface，承载多个 tab，只画活动的那个 | **每个 tab 一个 NSWindow**，由系统组成 tab 组。【事实】winit 提供了 `set_tabbing_identifier`、`select_next_tab`、`select_tab_at_index`、`num_tabs`（`$REG/winit-0.30.13/src/platform/macos.rs` L117–L134） |
| tab 栏怎么画 | sotty-render 在内容区顶部画一条（复用文字渲染），`content_rect` 扣掉这一条的高度 | 系统画。`content_rect` 就是整个内容区 |
| agent 状态显示 | 想怎么画都行（spinner、圆点、进度条） | 【推断】原生 tab 只能显示标题，可能还能加图标（需要通过 objc2 调用 `NSWindowTab.accessoryView`），能力有限，需要调研 |
| 跨平台 | 三个平台一致 | 只有 macOS；Windows 和 Linux 仍要自绘 |
| 对数据结构的影响 | `WindowState` 1 : N `Tab` | `WindowState` 1 : 1 `Tab`，每个 tab 有自己的 surface 和 renderer |

因为 `Tab` 不挂在 `WindowState` 下面，而是由 `TabHost` 决定映射关系，**两种方案都不用改 `Tab`、`Pane`、PTY 和 agent 集成**。

v1 先实现 `SelfDrawnHost`：它最简单，三个平台都能用，也最能展示 agent 状态。等 UI 方案定下来，再决定要不要加 `MacNativeHost`。

---

## 6. agent 集成：app 层

总体设计以 agent-cli-integration.md §6.6–§6.8 为准，这里只写 app 层怎么落地。【决策】crate 划分沿用调研 §6.11 的建议：`sotty-ipc`（协议类型、socket 服务端和客户端）、`sotty-cli`（bin，名字叫 `sotty`）、`sotty-agents`（进程探测、hook JSON 解析、状态融合）。新增 crate 需要 orchestrator 同意。

### 6.1 unix socket 服务端

- **路径**：
  - 【决策】每个 Sotty 实例一个 socket：`~/Library/Application Support/Sotty/run/sotty-<pid>.sock`。通过 `SOTTY_SOCKET` 告诉子进程，hook 继承这个变量，就能找到正确的实例。
  - 另外维护一个 `sotty.sock` 符号链接，指向最近启动的实例，供在 Sotty 外部运行的 `sotty` 命令使用。
- **路径长度**：【事实】macOS 的 `sun_path` 最长 104 字节。如果超长，退回到 `$TMPDIR/sotty-<uid>/`。
- **权限**：目录 0700，socket 0600。每条消息带 `pane_id` 和 `token`，服务端核对 token 是否属于这个 pane；不匹配就丢弃，并记一条日志。
- **启动**：清理 `run/` 下已经没有对应进程的旧 socket（尝试 connect，连不上就删掉）。
- **协议**：NDJSON 上的 JSON-RPC 2.0。每行一个对象，带 `"v": 1` 版本字段。hook 上报用 notification（没有 `id`，不需要回复）；`session list` 之类的查询用 request。
- **线程**：ipc 线程用阻塞 accept。每个连接读到 EOF 或者读满 1 MiB 为止，读超时 1 s。hook 连接都是短连接，一个线程足够。解析后的消息通过 `proxy.send_event(UserEvent::Ipc(msg, reply: Option<oneshot::Sender>))` 交给主线程。
- **hook 原始 JSON 的解析**放在 `sotty-agents`，在 agents 线程里做，不占主线程。

### 6.2 `sotty` CLI

- **独立的 bin crate**（`crates/sotty-cli`，cargo 产出的二进制叫 `sotty`）。依赖只有 `sotty-ipc` 的协议类型和 `serde_json`：不用 clap（自己写参数解析，或者用 lexopt），不用 tokio，不用 log。release 构建开 `panic = "abort"`。
- **打包和找到它**：`.app` 里是 `Contents/MacOS/Sotty`（主程序）和 `Contents/MacOS/sotty-cli`。命令行工具不能也叫 `sotty`：APFS 默认不分大小写，会和 `Sotty` 撞名。app 启动时（`bin_dir.rs`）：
  - 在 current_exe 同目录下先找 `sotty-cli`，没有再找 `sotty`（`cargo run` 时的 target 目录），是主程序自己的不算；都没有就不设 `SOTTY_BIN_DIR`，记一条日志。
  - 建 `$TMPDIR/sotty-<pid>/bin/sotty` 软链接（目录权限 0700），退出时删掉。
  - 启动时顺便删掉进程已经不在的 `sotty-<pid>`。只删像我们建的：名字的写法一致，属于当前用户，里面只有 `bin/sotty` 一个软链接；不递归删除。
  - 系统的清理：【事实】`com.apple.bsd.dirhelper` 每天 03:35 运行，`CLEAN_FILES_OLDER_THAN_DAYS=3`，二进制里引用了 `/var/folders/`（`$TMPDIR` 所在的位置）；`com.apple.tmp_cleaner` 只清 `/tmp`（macOS 27.0.1 上读的 plist 和 strings）。【推断，没验证】运行超过三天的实例，软链接可能被 dirhelper 删掉，删掉以后 `$SOTTY_BIN_DIR/sotty` 就找不到了。【决策】每次开新 tab、spawn 之前 lstat 一次 `bin/sotty`，不在就在原来的位置补建（`BinDir::ensure`）；补建失败只记日志，这个 tab 不设 `SOTTY_BIN_DIR`。不刷新时间戳：不知道 dirhelper 比较的是哪个，刷新不一定管用。被清掉一半的目录（root 是空的、或者 bin 是空的）也算我们的，退出和下次启动照样删。已经开着的 tab 在下一次开新 tab 之前，`sotty` 是找不到的。
- **启动时间目标是冷启动 < 5 ms**（调研 §6.6）。用 `hyperfine` 测 `sotty agent event … < sample.json`，测量方法写进 CI。
- **`sotty agent event --agent claude --event Stop`** 的流程：
  1. 从 stdin 读 hook 的 JSON，最多 1 MiB，读超时 200 ms；
  2. 读环境变量 `SOTTY_SOCKET`、`SOTTY_PANE_ID`、`SOTTY_TOKEN`，读 `getppid()`（就是 agent 进程的 pid）；
  3. 组装成 `{"jsonrpc":"2.0","method":"agent.event","params":{v, pane_id, token, agent, event, agent_pid, payload}}`；
  4. connect，写一行，关闭，**不等回复**。
- **出错一律静默，退出码 0**：缺环境变量、连不上 socket、超时都一样。终端没在运行时，不能影响 agent。
- 其他子命令（`report`、`notify`、`session list --json`、`statusline`、`codex-notify`）按调研 §6.6 的清单分批实现。v1 只做 `agent event`、`agent report`、`session list`。

### 6.3 按进程树识别会话

- **触发条件**：某个 pane 有 PTY 输出，并且距离上次探测超过 1 s；或者收到 OSC 133;C（命令开始）、133;D（命令结束）；或者收到 hook 上报。也就是事件驱动，每个 pane 最多 1 Hz。完全空闲的 pane 不探测。
- **流程**：主线程从 `PtyHandle::foreground_pgid()` 拿到 pgid（`tcgetpgrp` 本身很便宜），然后连同 pane_id 一起发给 agents 线程。agents 线程依次：
  1. `proc_listpids(PROC_PGRP_ONLY, pgid)`；
  2. 对每个 pid 调 `proc_pidpath` 和 `sysctl KERN_PROCARGS2`；
  3. 按调研 §6.5 的规则识别是不是 Claude 或 Codex。注意要看 exe 路径，不能看命令字符串，因为用户用了 alias。
  4. 认出 Claude 后，读 `~/.claude/sessions/<pid>.json`，**绝不读 `.key` 文件**；
  5. 通过 `proxy` 把 `AgentDetected { pane_id, agent, pid, session_id, name, ... }` 发回主线程。
- 【推断】`proc_pidpath` 和 `KERN_PROCARGS2` 只能查同一用户的进程，正好满足需要。性能需要实测，预计每个 pid 在 100 µs 以内。

### 6.4 在 tab 上显示 OSC 7501 状态

- **数据流**：
  1. 内核解析 OSC 7501，放进自己的程序状态记录树（规范 rev 0.4：LRU、遇到 133;A 时丢弃等规则都在内核里实现）；
  2. 内核发 `CoreEvent::ProgramStatus(changed)`；
  3. app 转给 `sotty-agents` 的融合器，和 hook、进程探测的结果一起，按调研 §6.8 的优先级合成 `AgentState`；
  4. 结果写进 `Tab.agent`，刷新 `TabBarModel`。
- 内核必须应答 `OSC 7501;?`，这条路径在 PTY 线程内完成（§1.4），app 不用管。
- **显示**（遵守 AGENTS.md：No sparkles，朴素图标，英文，大小写按 AGENTS.md；用户 2026-10-22 定）：
  - 位置（用户 2026-10-26 改，示意页 sotty-board/spinner.html 的"甲"）：状态图标和关闭按钮合成 tab 右边的一格（`TabRects::slot`，16 pt，状态图标 12 pt 画在正中）。平时这一格显示状态，没有状态（Idle）就空着；指针在这个 tab 上（`Hit::Tab` 或 `Hit::Close`）时换成 ×，活动 tab 也一样，活动 tab 平时不再显示 ×。标题从左边内边距开始，一直排到这一格左边 6 pt，不随有没有状态变宽变窄；原来状态和 × 分开放时中间那 20 pt 给了标题。横排和竖排（侧栏）一样（`tabbar.rs` 的 `tab_rects`）。
  - 拖 tab、tab 正在滑（`tab_slide`）的时候，这一格照旧显示状态，不换成 ×，也不出 tooltip（sotty-10 定）。松手后指针还停在某个 tab 上，就按悬停处理。
  - 指针在 tab 上时 Blocked 的蓝点被 × 盖住，看不见；用户 2026-10-26 选这个方案时接受了这一点，状态的说明从 tooltip 看。
  - tooltip：这一格上只有 × 的 "Close Tab"（title-style，不带快捷键：Close Tab 命令没有绑键，⌘W 先关 pane，× 关的也可能不是活动 tab）。tab 的其余部分有状态时出状态的说明，文案是 sentence-style 的短语，不加句号；没有状态就没有 tooltip。agent 给了说明（OSC 7501 的 msg 等）时，状态那一行后面另起一行照写原文：清理过（换行压成空格，去掉控制字符和 bidi 字符，最多 120 个字符，`detail_for_display`），不翻译、不改大小写；Blocked、Done（看没看过都算）、Error 显示，Working 不显示（sotty-10 10-26 定）。agent 带着绕过权限确认的参数时，再另起一行 "Permissions bypassed"（说明和 bypass 都只看显示出来的那个状态所属的 pane，splits.md）；不再单独画 bypass 的图标，Idle 时 bypass 看不出来。指针从标题移进这一格，tooltip 从状态换成 "Close Tab"，移出来再换回去，每次只发一条 `SET_TOOLTIP`。
  - 点这一格是关 tab（按下和松开都在同一个 tab 的这一格上才关）。
  - 无障碍不读悬停的 tooltip：TABS_CHANGED 里每个 tab 的 `status`、`tooltip` 字段照旧是状态和状态的说明，VoiceOver 的 label 和播报不变（sotty-ac 核过）。agent 的说明放在另一个字段 `detail` 里，不进 `tooltip`：label 是标题接上 tooltip，VoiceOver 每次落到 tab 上都读，带上最长 120 个字符的说明太吵；Swift 把 detail 设成 tab 元素的 AX help（A2b 做），播报不读（sotty-ac 10-26 定）。
  - 就地改名的输入框和标题区一样宽，状态变了输入框也不挪，改名不会被提交。

  | 状态 | tab 上的标记 | tooltip 文案 |
  |---|---|---|
  | working | 一圈淡色的环（不透明度 0.3）上一段约 100° 的亮弧，每秒顺时针转一圈（用户 2026-11-12 定，替换 10-26 选的 8 根辐条）。弧要连续地转：按 120 fps 请求重画，display link 卡在屏幕刷新率（10-26 的 3/4 圆弧按 8 fps 跳着转显得卡）；用 `WaitUntil` 驱动，只重画 tab 栏那一条 | "Working" |
  | blocked(permission) | 实心圆点，用强调色 | "Waiting for permission" |
  | blocked(question) | 实心圆点，用强调色 | "Waiting for input" |
  | blocked(auth) | 实心圆点，用强调色 | "Waiting for sign-in" |
  | blocked（没有原因，比如 Codex） | 实心圆点，用强调色 | "Waiting for you" |
  | done 且未读 | 实心圆点，用中性色 | "Done" |
  | done 已读 | 不画（用户 2026-11-12 定："那个勾有什么意义吗"，原来是淡色的勾），状态留到下一轮开始、状态被清掉（Idle、OSC 7501 的 Cleared）或者 agent 结束为止；⌘K 清屏不影响（sotty-agents.md §5） | "Done" |
  | error | 叹号三角 | "Error"，下一行是 agent 给的原因（见下面的 tooltip） |
  | idle | 不显示 | — |
  | 带进度（没做） | tab 底部一条进度线 | — |

- **未读规则**：状态变成 done 时，如果这个 tab 不是活动 tab，或者窗口没有焦点，就标为未读。用户切到这个 tab 并且窗口有焦点时，清除未读，圆点消失。
- 【推断】**系统通知**（macOS 通知中心）只在 blocked 或 done，并且 tab 不可见或窗口失焦时发送；同一个 pane 的同一轮，在 2 秒内合并成一条（调研 §6.8）。v1 可以先只做 tab 角标和 Dock 图标角标，不做系统通知，因为系统通知需要申请权限、做签名，和打包流程绑在一起。
- **标题**：如果 OSC 0/2 标题以 Braille spinner（U+2800–U+28FF）、`✳` 或者 `◐`/`◑` 开头，显示时去掉这个字形，因为 tab 上已经有状态标记了。【推断】Claude Code 2.1.304 起工作时标题前缀是 ◐/◑（每 960 ms 换一次），空闲时是 ✳；依据是调查员静态读 2.1.308 打包的 JS，没有运行验证。
- **手动验证**（dev/sotty-tab-status，2026-10-26 按 dev/sotty-tab-status-slot 改过；画出来的样子和原生 tooltip 只能人眼看，用户平时用的时候看）：
  1. 开一个 tab 跑 `claude`，发一条消息让它干活：spinner 在 tab 最右边那一格，是一圈淡色的环上一段亮弧，顺时针连续地转，不跳。指针移到这个 tab 上（标题上就行）：spinner 换成 ×；移开换回 spinner。活动 tab 不悬停时没有 ×。
  1a. 指针停在标题上，等 tooltip 出来："Working"。再移进右边那一格：tooltip 换成 "Close Tab"；移回标题：又是 "Working"。记下换的时候 tooltip 是直接换字，还是先消失、要再等一下才出来，有没有闪，结果交给 orchestrator。点右边那一格是关 tab；`claude` 还在跑（tab 里有进程）时先弹确认 "Close tab?"，点 Cancel 后 tab 还在。
  1b. 开三四个 tab，拖着一个 tab 排序，拖的时候经过别的 tab：它们的那一格照旧显示状态，不出 ×，也没有 tooltip。松手时指针停在某个 tab 上：那个 tab 的那一格换成 ×。
  1c. 两个窗口，各开两三个 tab，其中一个 tab 跑 `claude` 让它干活。把一个 tab 拖出窗口：拖的时候本窗口别的 tab 滑过去，它们的那一格照旧显示状态，不出 ×。再从另一个窗口拖一个 tab 进来、经过 tab 条（先别松手）：tab 条让出空位时，别的 tab 的那一格也照旧显示状态，不出 ×、没有 tooltip。
  2. 让它干活时切到别的 tab，等它做完：那个 tab 上是醒目的圆点，Dock 角标加 1。切回去（窗口有焦点）：圆点消失，角标减 1。再发一条消息：出现 spinner。等它做完、看过以后退出 `claude`：tab 上一直什么都不显示。再开一次，让它做完时切走，然后退出：回来时还是醒目的圆点，看过以后什么都不显示。按 ⌘K 清屏不影响图标。
  3. 用 `claude --dangerously-skip-permissions` 启动并让它干活：指针停在标题上，tooltip 有两行，第二行是 "Permissions bypassed"。它空闲（Idle）时 tab 上没有图标，悬停在标题上也没有 tooltip。
  4. 让它请求权限：tab 上是蓝点；指针移到这个 tab 上，蓝点换成 ×（已知，用户接受），标题上的 tooltip 是 "Waiting for permission"。
  5. 两个 tab，一个跑 `claude` 有状态，一个是普通 shell，标题都改得很长：两个 tab 的省略号排到同一个位置，都停在右边那一格左边。
  6. 把 tab 放到左边（侧栏），重复 1–3；再把侧栏拖到最窄：右边那一格和标题不重叠，标题用省略号截断。
  7. 双击一个 agent tab 改名，输入时让 agent 开始干活或者停下来：输入框不挪，改名不会被提交。输入框的右端到右边那一格左边为止，不盖住那一格。有 1x 的外接屏时，把窗口拖过去看一眼 spinner：环和亮弧都清楚，没有糊成一团。
  8. Claude Code 2.1.304 以后的版本工作时，tab 标题前面没有 ◐/◑。
  9. agent 的说明（dev/sotty-status-msg）：在一个 tab 的 shell 里手动发 7501 报文（msg 是 base64）：
     `printf '\e]7501;state=error:msg=%s\a' "$(printf 'API request failed: connection refused' | base64)"`。
     tab 上是出错的三角；指针停在标题上，tooltip 有两行："Error" 和 "API request failed: connection refused"。
     再发 `printf '\e]7501;state=blocked:kind=auth:msg=%s\a' "$(printf 'Run /login to authenticate' | base64)"; sleep 20`
     （blocked 在下一个提示符出来时会被清掉，所以后面跟一个 sleep）：tooltip 是 "Waiting for sign-in" 和 "Run /login to authenticate"。
     发 `printf '\e]7501;state=working:msg=%s\a' "$(printf 'Reading files' | base64)"; sleep 20`：tooltip 只有 "Working"。
     最后 `printf '\e]7501;state=clear\a'` 清掉。

---

## 7. 第一版范围对照

| 第一版要求 | 本草案对应 | 依赖 |
|---|---|---|
| 一个窗口、多个 tab | §4.5、§5 的 `SelfDrawnHost` | sotty-render 画 tab 栏（或者先用一条简单的色块，加上文字） |
| 能跑 shell | §2 | 联调期用 alacritty_terminal 当内核 |
| 能跑 Claude Code | §1.4 能力应答、§3 kitty 键盘和焦点、§3.5 bracketed paste 和 OSC 52 | 内核的应答和编码 |
| 中文输入法正常 | §3.2 | 快照要支持 overlay（开发人员 2） |
| tab 上显示 OSC 7501 状态 | §6.4 | 内核解析 OSC 7501。【事实】alacritty_terminal 0.26 和 vte 0.15 的源码里都没有 7501，所以联调期这一项要等 sotty-vt，或者先只靠 hook 和进程探测 |
| 不做 | 分屏、配置界面、主题 | 数据结构留了 `Pane` 这一层 |

---

## 8. 需要接口 crate 提供的东西（和 orchestrator 对齐）

下面是 app 对 `TerminalCore` 和 `RenderSnapshot` 的最低需求，只列语义，签名由 orchestrator 定：

**TerminalCore**
- `feed(&mut self, bytes: &[u8], replies: &mut Vec<u8>)`：解析字节，应答写进 `replies`，由 PTY 线程写回 PTY。
- `sync_deadline() -> Option<Instant>`：DEC 2026 同步输出的超时，到期后 PTY 线程调用 `sync_timeout()`。
- `resize(cols, rows, cell_px)`。
- `encode_key(&KeyInput)`、`encode_text(&str)`、`encode_paste(&str)`、`encode_mouse(&MouseInput)`、`encode_focus(bool)`：返回字节；不需要输出时返回 `None`。
- `mouse_mode() -> MouseMode`（app 要据此判断 Shift 绕过和滚轮的去向）、`alt_screen()`、`alternate_scroll()`。
- 选区：`selection_start(point, kind)`、`selection_update(point)`、`selection_clear()`、`selection_text()`。
- 视口：`scroll_viewport(Scroll)`、`display_offset()`。
- 快照：`snapshot_into(&mut RenderSnapshot)`，只拷脏行，返回"有没有变化"；同步输出期间返回"没有变化"。
- 命中测试：`hyperlink_at(point) -> Option<&str>`（OSC 8）、`cursor() -> CursorState`（位置、是否可见、形状，IME 定位要用）。
- 事件：`drain_events(&mut Vec<CoreEvent>)`。事件类型包括 Title、Bell、Cwd（OSC 7）、Prompt（OSC 133 A/B/C/D 和退出码）、ClipboardStore、ClipboardLoad、ProgramStatus（OSC 7501）、Progress（OSC 9;4）、Notify（OSC 9/777/99）、ChildExit。
- `Send` 即可，不要求 `Sync`（外面有锁）。

**RenderSnapshot（和开发人员 2 对齐）**
- 格子数据、脏行掩码、光标、选区范围、OSC 8 hover 高亮。
- **overlay 层**：IME 预编辑文本（加下划线、带预编辑光标），以后还可以放搜索高亮。
- 自绘方案的 tab 栏：要么 sotty-render 提供"在指定矩形里画一行文字和几个图元"的接口，要么 tab 栏自己生成一份迷你快照交给渲染器。倾向后者，复用同一条文字管线。

---

## 9. 待验证问题

| # | 问题 | 怎么验证 |
|---|---|---|
| 1 | 在 Claude Code 里，IME 候选窗跟随终端光标的位置对不对（它可能把光标隐藏起来，挪到别处） | 骨架做好后，在 Claude Code 输入框里用拼音输入 |
| 2 | 10 个 tab、每个 1 万行 scrollback 时，resize 一次 reflow 的总耗时 | 用 alacritty 后端实测，sotty-vt 好了再测一次 |
| 3 | 跨屏拖动窗口（scale 2 和 1 之间）时，surface 和图集重建是否正常 | 需要外接显示器 |
| 4 | 从 Finder 启动时 `LANG` 是否为空，以及 login shell 会不会补上 | 打包成 .app 后检查 |
| 5 | 关闭 tab 时（drop 会发 SIGHUP，见 §4.5），shell 里用 `nohup` 或 `disown` 挂起的后台作业会怎样；子进程忽略 SIGHUP 时，PTY 线程会不会一直挂着 | **已修**（2026-10-21），见下面的说明和 §4.5「挂断」 |
| 6 | `sotty` CLI 的冷启动时间（目标 < 5 ms） | hyperfine |
| 7 | 进程探测每个 pid 的耗时 | 微基准 |
| 8 | 子进程会不会继承 Sotty 里非 CLOEXEC 的 fd（比如 Metal 或 CoreText 打开的） | 已验证、已修（2026-10-21）：会，漏的是 Metal 的 shader 缓存文件。见 §2.2「继承的 fd」 |
| 9 | ConPTY 加旁加载 `conpty.dll` 后，kitty 键盘协议能不能透传（Windows 阶段再做） | Windows 实测 |

**#5 实测**（2026-10-21，`sotty-term/tests/pty_io.rs` 的 `hangup_ends_zsh_*`；zsh 用 `-f -i` 启动，不读 rc，`HISTFILE` 指向临时文件）。"修之后"的耗时是在实验版上测的（先关 master，然后直接 wait）；最终版本多了一个 10 ms 的 `try_wait` 轮询，测试只要求 1 s 内结束：

| 场景 | 修之前 | 修之后 |
|---|---|---|
| zsh 普通后台作业 `sleep 30 &` | 0.6 s 结束，作业被 HUP 杀掉 | 0.1 s，结果相同 |
| zsh `&!`（disown） | 0.05 s，作业活着 | 0.1 s，结果相同 |
| zsh `nohup sleep 30 &` | **卡住**：zsh 停在 `?Es`（正在退出） | 0.06 s，nohup 的作业活着 |
| zsh 提示符下执行过 `trap '' HUP` | **卡住**：zsh 一直读 tty | 0.07 s，zsh 读到 EOF 后退出 |
| zsh 前台跑着一个忽略 HUP 的程序 | **卡住**：zsh 停在 `?E`，SIGKILL 也解不开 | 0.08 s，zsh 退出，那个程序活着 |
| 子进程本身忽略 HUP，又不碰 tty | 卡到它自己退出 | 不变，但内核已经放掉（`a_child_that_outlives_the_hangup_does_not_hold_the_core`） |

- 【推断】卡在 `?E` 的原因：会话首进程退出时，XNU 先给前台进程组发 SIGHUP，再调 `ttywait` 等 tty 的输出排空，条件是 tty 还处于 `TS_CONNECTED` 状态（xnu f6217f891a 的 `bsd/kern/kern_exit.c` 里 `proc_exit` 的 "Controlling process" 段，以及 `bsd/kern/tty.c` 的 `ttywait`）。PTY 线程是 master 唯一的读者，那时它正阻塞在 `wait()` 上，没人读输出，退出就停在那里。关掉 master 之后 tty 不再是 connected，等待随之结束。这和实测相符，但没有在内核里加探针确认。
- 集成测试必须在发 `Shutdown` 的同时关掉 `ForegroundProbe`。第一次写测试时 probe 没关，四个用例都卡住，原因就是这份 dup。

---

## 10. 实现顺序（在我的 worktree 里，不依赖接口的部分先做）

1. **窗口骨架**：winit `ApplicationHandler`、隐藏创建后设置尺寸再显示（render-proto 的经验）、Occluded 和 Focused 处理、`UserEvent` 枚举和 proxy、app 快捷键表。
2. **PTY 层**：`pty` 模块包装 alacritty tty、PTY I/O 线程（poll、消息队列、SIGCHLD）、环境变量注入、前台 pgid。先用一个 `RawSink` 把 PTY 输出打到日志里，验证 shell 能起来、resize 能生效。
3. **IPC 雏形**：`sotty-ipc` 的协议类型和服务端线程，`sotty-cli` 的 `agent event`，加上启动时间基准。
4. 接口 crate 定下来以后：接内核、快照、输入编码、IME、选区、tab 栏。
