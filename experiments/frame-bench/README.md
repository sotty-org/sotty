# frame-bench

真窗口的帧测量（docs/design/macos-shell.md §1.2.1）：winit 和 Swift 两个前端跑同一份时间表，比空闲、提示符上打字、持续输出时打字三段的帧和按键延迟。Swift 又分 display link 和"下一轮 run loop"两种画法，各配 `desired_maximum_frame_latency` 1 和 2。

- `run.sh`：构建、无窗口自检、开窗口量。用法见文件开头。开窗口要事先得到用户授权。
- `summarize.py`：把每遍的 jsonl（kelp-appcore 的 `frame-stats`）汇总成表。
- `wakeups.py`：读一个进程的中断唤醒、空闲唤醒（`proc_pid_rusage`），手动检查空闲时用。

## 读数之前

- **每种配置至少跑 3 遍，交错着跑。** 【实测】2026-10-23 同一配置跑了四遍（都是 display link，见下一条），cat 段差得很多：
  - tick/秒：19391、21063、37383、38017；
  - 按键到上屏 p90：8.09、16.60、25.29、41.90 ms；
  - 画一帧 p50：4.96、0.59、0.18、0.24 ms。

  中间两遍系统性地差，原因没查到；这两遍开始时 loadavg 反而最低。只跑两遍时，这样的差别会被当成两种配置的差别。
- **核对开关真的生效了。** 那一次 `-KelpDisplayLink NO` 没关掉 display link：启动参数在 UserDefaults 里是字符串，当时的代码用 `as? Bool` 读，读不出来就落到默认的开。标成 runloop 的两遍其实也在跟 vsync，比较作废。现在 `run.sh` 每遍 Swift 跑完都会核对：display link 的帧带 `slack`，run loop 的不带；日志里有这一遍的 `frame-bench: frame latency N`（`KELP_BENCH_FRAME_LATENCY`，只有 frame-stats 构建读）。对不上就停，不再开下一个窗口。
- 线程优先级：runs.txt 里每遍有两次 `ps -M`。【实测】这些窗口不在前台，但主线程是 46、PTY 线程是 37，接近前台 app。如果看到 31 或 4，测的就是另一种情形，报告里要写明。
- 开始时 1 分钟 loadavg ≥ 4 的那一遍记作待定（kelp-f6 定）。前一遍 cat 段要占 1 个多核，后一遍开始时的 loadavg 里有一部分是测量自己留下的。
