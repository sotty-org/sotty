# frame-bench

真窗口的帧测量（docs/design/macos-shell.md §1.2.1）：Swift 外壳跑一份时间表，比空闲、提示符上打字、持续输出时打字三段的帧和按键延迟。分 display link 和"下一轮 run loop"两种画法，各配 `desired_maximum_frame_latency` 1 和 2。以前还有一遍 winit（sotty-app）作参照，winit 版退休（2026-10-23 用户定）以后删了；对照组改成同一台机器上的 Ghostty，还没加（docs/design/direction.md §4）。

- `run.sh`：构建、无窗口自检、开窗口量。用法见文件开头。开窗口要事先得到用户授权。只能在 worktree 里用自己的 target 跑：主仓库 target 里的 `xcode/Release/Sotty.app` 是用户日常用的，`run.sh` 发现 target 是它（含经符号链接指过去的）就报错退出。
- `summarize.py`：把每遍的 jsonl（sotty-appcore 的 `frame-stats`）汇总成表。
- `wakeups.py`：读一个进程的中断唤醒、空闲唤醒（`proc_pid_rusage`），手动检查空闲时用。

## 读数之前

- **每种配置至少跑 3 遍，交错着跑。** 【实测】2026-10-23 同一配置跑了四遍（都是 display link，见下一条），cat 段差得很多：
  - tick/秒：19391、21063、37383、38017；
  - 按键到上屏 p90：8.09、16.60、25.29、41.90 ms；
  - 画一帧 p50：4.96、0.59、0.18、0.24 ms。

  中间两遍系统性地差，原因没查到；这两遍开始时 loadavg 反而最低。只跑两遍时，这样的差别会被当成两种配置的差别。
- **核对开关真的生效了。** 那一次 `-SottyDisplayLink NO` 没关掉 display link：启动参数在 UserDefaults 里是字符串，当时的代码用 `as? Bool` 读，读不出来就落到默认的开。标成 runloop 的两遍其实也在跟 vsync，比较作废。现在两种画法都显式传开关（`-SottyDisplayLink YES`、`NO`），默认值变了也不影响；`run.sh` 每遍 Swift 跑完都会核对：display link 的帧带 `slack`，run loop 的不带；日志里有这一遍的 `frame-bench: frame latency N`（`SOTTY_BENCH_FRAME_LATENCY`，只有 frame-stats 构建读）。对不上就停，不再开下一个窗口。
- 线程优先级：runs.txt 里每遍有两次 `ps -M`。【实测】这些窗口不在前台，但主线程是 46，接近前台 app。cat 段最忙的线程（约 87% CPU，【推断】是 PTY 线程）：2026-10-23 第一次（204b4897）记成 37，第二次（3817aab1）13 遍都是 31，winit 也是，差别的原因没查。看到 4 就是被节流了，报告里要写明。
- 锁：`run.sh` 拿全机共用的 review-target 锁的两个槽（测量期间谁都不编译），写 pid 文件。第二次测量时还是只建目录、不写 pid，跑到一半锁被别的会话当成自己的删了，最后两遍开跑时负载升到 7.5 和 8.7。
- **scrollback 的默认上限从 06fcfbe4 起是 50 MiB**（原来 10 MiB）；冷的历史页从 d23950c2 起在后台压缩。cat 段的数字跨这个提交不能直接比：两边都写满、都在修剪（【实测】2026-10-27，这份约 35 MB、92 万行的文件直接喂进 sotty-vt，80、160、400 列下 50 MiB 在前 0–2 MB 就满了），但常驻的页数和内存不一样。
- 开始时 1 分钟 loadavg ≥ 4 的那一遍记作待定（sotty-f6 定）。前一遍 cat 段要占 1 个多核，后一遍开始时的 loadavg 里有一部分是测量自己留下的。
