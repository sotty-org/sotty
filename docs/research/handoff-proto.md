# 升级时把 PTY 交给新进程：原型结果

> 2026-10-26 · 原型，代码在 `experiments/handoff-proto/`（不进 workspace）。base main 2cfc9e5f，macOS 27.0.1。
>
> 标注：【实测】跑过，命令在 §7；【读源码】看过代码（文件:行号）；【推断】没验证；【待验证】还没跑或只跑了一部分。

**结论**：可行。旧进程停读，把 PTY master 用 SCM_RIGHTS 交给新进程，shell 不知道换了人。实测 1 GiB 输出 ×80 轮（两种提交方式 × ONLCR 开关），交接点随机，一个字节都没丢，shell 没收到 SIGHUP。新进程在提交前崩溃、不回话、不认版本，旧进程都能接着读，也不丢。提交方式用 **B**：旧进程留着 fd，等新进程读起来并回 STARTED 再退出。B 唯一会丢的情况是新进程读了一段以后、回 STARTED 之前崩溃，丢的是它读走的那段（全速输出时 1 s 约 150 MB，shell 空闲时为 0）。A 在同样的位置崩溃，pane 直接没了。交接本身的停顿：新进程是旧进程的子进程时，单个 pane 中位数约 3–4 ms，50 个 pane 约 4.3 ms；新旧都经 open 由 launchd 起（真实升级的样子）时约 33 ms，多出来的是起 app 的时间。都不含终端状态。50 个 pane 各 50 MiB 的状态走管道约 0.2 s，走 Unix socket 约 1.3 s。launchd 起的旧进程退出不会带走 shell（§3.1）。权限归属（TCC）要人在场，还没做（§3.2）。

## 1. 协议

1. 旧进程停读。经 Unix socket 发 HELLO：版本号、每个 pane 的状态，加上所有 master fd（SCM_RIGHTS，一条消息带完）。
2. 新进程收齐以后只回 READY，**不读** master。版本不认就回 NAK。
3. 旧进程回 COMMIT。之后分两种：
   - **A**：旧进程关掉自己的 fd，退出。新进程收到 COMMIT 才开始读。
   - **B**：旧进程不读，但 fd 留着。新进程开始读，读满 `started-ms`（原型里 1 s，真实里应该是"画出第一帧、稳定一会儿"）以后回 STARTED，旧进程这才退出。
4. 新进程在 READY 之前崩溃、超时（原型 3 s）或回 NAK：旧进程按 pid 杀掉它（它手里有 fd 的副本，不能留着它读），然后接着读。新进程一个字节都没读，所以不丢。
5. B 方式下新进程在 STARTED 之前没了：旧进程同样杀掉它，接着读。丢的是新进程已经读走的那段。

写端的 shell 用 setsid 起，PTY 从端是控制终端，和 Sotty 开 tab 一样（【读源码】`crates/sotty-term/src/pty/unix.rs:325-340`）。只要还有进程开着 master，从端就不会挂断。

## 2. 第 1 条：字节守恒

写端每行 64 字节（12 位行号 + 51 个 `x` + `\n`），1 GiB = 16 Mi 行，最后一行 `END`。读端逐行核对行号，所以能看出是不是从交接的地方接着读、中间有没有丢或重复。交接点在 [1, 1 GiB) 里随机，pane 0 读到那个字节就停。写端 trap SIGHUP，收到就写标记文件。

【实测】`results/20261026-223332`：

| 组 | 轮数 | 字节/行号全对 | SIGHUP | 残留进程 |
|---|---|---|---|---|
| B，关 OPOST | 20 | 20 | 0 | 0 |
| B，开 ONLCR | 20 | 20 | 0 | 0 |
| A，关 OPOST | 20 | 20 | 0 | 0 |
| A，开 ONLCR | 20 | 20 | 0 | 0 |
| B，经 login（和 Sotty 开 tab 一样：login → zsh → exec 写端） | 5 | 5 | 0 | 0 |
| B，新进程 READY 前停 2 s（这 2 s 没人读） | 5 | 5 | 0 | 0 |

- **ONLCR**【实测】：打开时内核偶尔把 `\n` 变成 `\r\r\n`，每 GiB 约 4 万次（20 轮共 77.7 万次和 96.4 万次，约 0.2–0.3% 的行）。没交接的段里也有，所以和交接无关。出现的行号多在写端每次写 64 KiB 的边界附近，【推断】是写满输出队列、重试时把已经输出的 `\r` 又输出了一遍。所以 ONLCR 这一组按行对账：去掉行尾所有 `\r`，字节数 = 不含 `\r` 的总数 + `\r` 的个数，每行至少一个 `\r`。关掉 OPOST 的一组没有 `\r`，字节数精确相等。
- **没人读的时候**【实测】：PTY 的输出缓冲约 1 KiB（从端非阻塞地写，写到 1024 字节就 EAGAIN；OPOST 开关一样）。所以交接期间写端很快就阻塞，等新进程读起来。停 2 s 的那组说明阻塞的写端不会出错，也不会丢字节。

## 3. 第 2 条：进程由 launchd 起，以及权限归属

### 3.1 launchd 起的进程退出以后

把原型包成一个只在后台跑的 .app（`LSBackgroundOnly`：没有窗口，不进 Dock，不抢焦点；bundle id `com.hjdmlabs.sotty.handoff-test`；ad-hoc 签名），用 `open -g -n` 起旧进程。包和它碰到的所有路径（cwd、结果）都在 scratchpad 里，测完 `lsregister -u` 注销、删掉。

**路径不能在 ~/Documents、~/Desktop、~/Downloads 里**：经 open 起的包自己就是 responsible process，碰到这几个目录（包括 cwd）就弹权限框。仓库在 ~/Documents 下，第一次正式跑时结果目录放在了仓库里，弹了框，那一轮作废。`app-test.sh` 和驱动现在都先解析真实路径，在这几个目录里就拒绝。

【实测】1 GiB，关 OPOST，各 5 轮：

| 组 | 全对 | SIGHUP | 残留进程 | 停读 → READY（中位数 / 最大） | COMMIT → 第一个字节 |
|---|---|---|---|---|---|
| 旧进程由 launchd 起，新进程是它的子进程，B | 5/5 | 0 | 0 | 4.18 / 5.30 ms | 0.015 ms |
| 新旧都由 launchd 起（和真的升级一样），B | 5/5 | 0 | 0 | 33.3 / 69.4 ms | 0.056 ms |
| 同上，A | 5/5 | 0 | 0 | 42.1 / 45.9 ms | 0.048 ms |
| 同上，B，经 login | 5/5 | 0 | 0 | 33.0 / 38.1 ms | 0.027 ms |

- launchd 起的旧进程退出以后，setsid 起的 shell（包括经 login 的）不会被带走，接着往 PTY 写，新进程接着读，一个字节不少。经 open 起的新进程父进程是 1（15/15）。
- 经 open 起新进程比 fork 慢约 30 ms（LaunchServices 起一个 app 的时间），这段时间旧进程不读，输出阻塞在 1 KiB 的缓冲上（§2）。

### 3.2 权限归属（TCC）【待验证：要人在场】

问题：受保护目录（Documents、Desktop、Downloads 等）的访问，系统记在 shell 的 responsible process，也就是起它的 Sotty 头上。旧 Sotty 退出以后，旧 shell 里的命令再访问这些目录，系统算谁的？还能不能用之前给 Sotty 的授权？这会弹权限框，自动测试里不做。

手动步骤（在任何终端里跑，约 2 分钟）：

1. `cd experiments/handoff-proto && ./app-test.sh "$TMPDIR/sotty-handoff-tcc" tcc`。第一次要先编译，约 10 s。
2. 弹出 "“HandoffTest” would like to access files in your Documents folder."：记下框里写的 app 名字，点 **Allow**。这是旧进程起的 pane 里的进程在交接前读 ~/Documents。
3. 交接完、旧进程退出以后，同一个进程再读一次 ~/Documents。记下有没有弹第二个框；有的话框里写的是哪个 app，点 Don't Allow。
4. 脚本最后打印两行结果（`ok` 或 `errno=1`），再试着用 `tccutil reset SystemPolicyDocumentsFolder com.hjdmlabs.sotty.handoff-test` 清掉这个测试包的记录。【实测，sotty-10】包放在 /private/tmp 下或者已经删掉时 tccutil 找不到这个 bundle id（-10814）；失败时脚本会说明，记录留给 sotty-10 处理（在 ~/Applications 放一个同 id 的空壳、注册以后才清得掉）。
5. 第 3 步的框写的要不是 HandoffTest：在"系统设置 › 隐私与安全性 › 文件与文件夹"里看有没有多出那一项，把名字告诉我们。别的项不要动。

怎么读结果：第二次 `ok` 而且没弹框，说明授权跟着 bundle 走，旧进程退出也不影响。弹了框、或者 `errno=1`，说明旧 shell 在升级以后会失去授权，要换做法（比如让新 Sotty 重新起 shell，或者只在 shell 空闲时交接）。

## 4. 第 3 条：交接要多久

| 量 | 【实测】结果 |
|---|---|
| 停读 → 收到 READY（单个 pane，含起新进程、连接、发 HELLO） | B 关 OPOST 20 轮：中位数 4.11 ms，最大 7.21 ms；A 关 OPOST 20 轮：2.70 / 6.09 ms |
| 同上，50 个 pane（状态只有几十字节） | 3 轮：中位数 4.27 ms，最大 4.44 ms |
| COMMIT → 新进程读到第一个字节 | 单个 pane 约 0.02 ms；50 个 pane 约 0.16 ms |
| 50 个 fd 走 SCM_RIGHTS（一条消息） | 3 轮：0.034–0.038 ms |
| 50 × 50 MiB 状态，Unix socket（默认缓冲） | 3 轮：1321–1346 ms（约 1.8 GiB/s） |
| 50 × 50 MiB 状态，管道 | 3 轮：207–237 ms（约 10–12 GiB/s） |

- 状态用的是等量的字节，**没算序列化**。sotty-vt 现在没有导出、导入整个终端状态的接口（【读源码】`crates/sotty-vt/src/terminal/snapshot.rs` 只写渲染快照），所以真实终端写满 50 MiB scrollback 以后序列化要多久【待验证】。scrollback 压缩做完以后要交的字节会小得多。
- 走管道比 socket 快 5–6 倍。【推断】macOS 上大块写管道走的是页映射，socket 每次拷贝、默认缓冲小；把 socket 的 SO_SNDBUF 调大也许能追上，没试。fd 只能走 socket，状态可以另开一根管道。
- 经 `open` 起新进程的时间见 §3.1。

## 5. 第 4 条：回退

【实测】1 GiB，关 OPOST，交接点同一个种子：

| 场景 | 轮数 | 结果 | 丢失 |
|---|---|---|---|
| 新进程收到 fd 以后、READY 之前 abort | 5 | 旧进程接着读，5/5 全对 | 0 |
| 新进程不回话（旧进程 3 s 超时，杀掉它） | 5 | 同上 | 0 |
| 新进程不认版本，回 NAK | 5 | 同上 | 0 |
| B：新进程收到 COMMIT 以后、读之前 abort | 5 | 旧进程接着读，5/5 全对 | 0 |
| B：新进程读满 1 s、回 STARTED 之前 abort | 5 | 旧进程从下一个完整的行接着读，行号连续 | 中位数 150.3 MB，最大 162.3 MB |
| A：新进程收到 COMMIT 以后、读之前 abort | 5 | 旧进程已经退出，没人开着 master，写端收到 SIGHUP（5/5）：pane 丢了 | 整个 pane |

- B 丢的那段就是新进程在窗口里读走的字节，多少取决于这期间的输出速度。原型读端不解析，约 150 MB/s，是上限；真实的 Sotty 要解析，【推断】会少一些。shell 空闲时（升级多半在这种时候）为 0。
- 想让 B 一个字节都不丢，新进程得在回 STARTED 之前把读到的原样转给旧进程，或者先只读进缓冲、不消费。【推断】不值得：只有新版本一启动就崩溃时才用得上，那种情况下用户本来就会注意到。

## 6. 做进 Sotty 时要注意的

- **退出码**【实测】：Sotty 经 `/usr/bin/login -flp user /bin/zsh -fc exec …` 起 shell（【读源码】`crates/sotty-term/src/pty/unix.rs:236`）。login 自己的退出码是 0：写端退出码是 7，旧进程 waitpid login 拿到的是 0（1 轮，nak 场景）。所以 Sotty 现在本来就拿不到 shell 的退出码。Sotty 也只用"退没退出"（`pane.exited.is_some()`），退出码只写进日志（【读源码】`crates/sotty-appcore/src/session/events.rs:101-106`）。
- **新进程怎么知道 shell 退出了**【实测】：新进程不是 shell 的父进程，不能 waitpid。kqueue `EVFILT_PROC` + `NOTE_EXIT | NOTE_EXITSTATUS` 对不是自己子进程的进程也能注册（login 是 root 的进程也行，errno 0），退出时 `fflags = 0x84000000`，`data` 带 wait 状态（写端直接是会话首进程时 data = 1792 = 7<<8；经 login 时 data = 0，就是 login 的退出码）。另外 master 读到 EIO 也说明从端没人了。
- **旧进程退出时不能走现在的关 pane 路径**【读源码】：`Pty` 的 drop 会先对子进程的进程组发 SIGHUP、关 master，再一直补发 SIGHUP（`crates/sotty-term/src/pty/unix.rs:510-601`，`impl Drop for Pty` 在 :534）；`Session::shutdown` 会放掉所有 pane 并等 PTY 线程（`crates/sotty-appcore/src/session/lifecycle.rs:189-216`）。交接成功以后旧进程要直接退出，不 drop `Pty`，也不挂断。
- **新进程要接手的**：PTY master、子进程 pid（给 kqueue）、pane 和窗口布局（S2 已经有）、终端状态。终端状态包括：屏幕和 scrollback、各种模式、解析到一半的转义序列、标题和图标标题、调色板改动、超链接、光标和保存的光标、tab stop、字符集、sotty-ipc 的 token、pane 的环境变量。选区和查找状态可以丢。
- **版本**：HELLO 里带格式版本号，新进程不认就回 NAK，旧进程照常跑（§5 测过）。这时升级退回成"重启、会话丢失"，要不要先问用户，等定。
- **新进程由谁起**：真实升级里新 Sotty 由 LaunchServices 起，不是旧进程的子进程，socket 要用有名字的路径。原型里用相对路径 `h.sock`，因为 sockaddr_un 只有 104 字节，scratchpad 的绝对路径放不下；真实的 Sotty 要选一个短路径，或者在目录里 chdir 以后 bind。

## 7. 复现

```sh
cd experiments/handoff-proto
cargo test --release          # 校验器的单元测试
./run.sh                      # 全部（约 25 分钟）；SETS="conserve xfer" 只跑其中几组，GIB_ROUNDS=3 少跑几轮
./app-test.sh <放测试包的目录> [轮数]   # §3.1
./app-test.sh <放测试包的目录> tcc      # §3.2，要人在场
```

`run` 每轮一行，列：轮次、提交方式、是否关 OPOST、是否经 login、场景、交接点、结果、OK/FAIL、字节对、行号对、跳过的行、坏行、多出的 `\r`、SIGHUP、退出状态、停读→READY（ms）、COMMIT→第一个字节（ms）、丢失字节、残留进程。
