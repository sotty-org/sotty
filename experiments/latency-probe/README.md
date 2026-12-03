# latency-probe：输出那一半的延迟（G11 A）

量"PTY 里写出一个字"到"WindowServer 把它显示出来"要多久，Sotty 和 Ghostty 用同一个方法。按键进 Sotty 的那一半（G11 B）在 Swift 测试里量：`RuntimeTests.testKeyLatencyFromSendEventToTheTerminal`，量法见 `macos/SottyShellTests/KeyLatency.swift`。

- `probe`：在被测终端里跑。先清屏，再隔 50–150 ms（随机）把屏幕正中 7×9 格在 █ 和空格之间切换一次。每次切换前一刻记下 `mach_absolute_time`（T0）。`--scene scroll` 时，上面四分之一是滚动区域（DECSTBM），切换的间隙里每 5 ms 往里输出一行。
- `LatencyCapture.app`：用 ScreenCaptureKit 只抓被测终端的一个窗口，而且只抓窗口正中 4×4 点（`sourceRect`）。网格不在窗口正中时，用 `--dx`、`--dy` 把这一块挪到格子上（点，正数向右、向下）。每来一帧新画面，记下 `SCStreamFrameInfoDisplayTime`（SDK 的 SCStream.h："when the frame was displayed by the window server"，单位是 mach_absolute_time 的 tick）和中心像素的亮度。
- `analyze.py probe.tsv capture.tsv`：先用开头 5 次校准切换定亮暗阈值，再把每次切换配上之后第一帧亮度变过去的画面，算 T1 − T0。下一次切换前都没看到变化的记作 missed：
  - missed 算进分位数。它的延迟至少是到下一次切换的间隔，当作比看到的都长、排在最后；分位数落在 missed 里时给 null。capture 丢帧也会记成 missed，这样只会把延迟算长。不算进去的话，最慢的那几次被截掉，p99 偏低。
  - missed 占比（`missed_ratio`）超过 1% 时这次测量无效：`valid` 为 false，退出码 3，要重测。这时 p99 落在 missed 里或者紧挨着它们，已经靠不住了。
  - 只统计从切换到下一次切换整段都在 capture 时间范围里的切换（capture 只记内容变了的帧，范围的结尾是它最后一行写的 `stopped=`，即停的时刻；老记录没有这一项时取最后一帧），其余的记作 `outside_capture`，看到没看到都不算。最后一次切换后面没有下一次，总是算在这里面；除了它还有别的，说明 capture 比 probe 先停了、只录到一段，测量无效（退出码 3）。capture 要在 probe 之前开：晚开到错过校准时，analyze 报 "calibration saw no frames" 退出。
  - probe 的记录不完整（最后一行写了一半、timebase 不大于 0、T0 不递增、校准不在最前面）时报错退出，不出结果。
  - `max`、`min` 只算看到的，不含 missed。
- `selfcheck.py out/probe`：不开窗口的自检。analyze 用造出来的数据；probe 在一个 PTY 里跑两种场景。

【待验证】DisplayTime 是 WindowServer 合成这一帧的时刻，还是真正扫描输出的时刻，头文件没写。所以这里量出的是"到 WindowServer 显示"为止，不含显示器本身的延迟。Sotty 和 Ghostty 用的是同一个口径。

## 隐私

- 只抓一个窗口：`SCContentFilter(desktopIndependentWindow:)`，按终端的 PID 找它最大的那个普通窗口。
- 找窗口时，`SCShareableContent` 会把屏幕上所有窗口的列表（所属的 app、标题、位置）读进内存。只用来挑出终端的窗口，不落盘，也不写进日志。
- 只抓窗口正中 4×4 点：probe 已经清过屏，那里只有 probe 自己画的格子。
- 帧不落盘。日志里每帧只有两个数：显示时刻和一个亮度值。probe 的日志只有切换的序号、状态和时刻。

## 构建

```sh
experiments/latency-probe/build.sh <输出目录>   # 默认 experiments/latency-probe/out（已在 .gitignore）
python3 -I experiments/latency-probe/selfcheck.py <输出目录>/probe
```

`LatencyCapture.app` 有自己的 bundle id（`dev.sotty.latency-capture`），ad-hoc 签名。每次重新构建都会重新签名，系统可能要求重新授权。

## 录屏权限

- 第一次运行 `LatencyCapture.app` 时，系统会请它要"录屏与系统录音"的权限。只给它，不给终端。
- 测完撤销授权：到"系统设置 › 隐私与安全性 › 录屏与系统录音"里，把 LatencyCapture 删掉（选中后点"−"）；或者运行 `tccutil reset ScreenCapture dev.sotty.latency-capture`。
- 【待验证】要用 `open` 启动，权限才算在 LatencyCapture.app 自己头上：由 LaunchServices 启动的 app 是它自己的"负责进程"（responsible process）；直接从终端执行里面的二进制，TCC 会把权限算到终端头上。第一次测量时看授权弹窗上写的是谁，把结果写回这里。

## 一次测量（窗口要显示，由 orchestrator 和用户一起安排）

两个终端的设置对齐成一样：字体 Menlo 13、背景不透明、网格一样大。其余都用默认设置。

1. 准备测试目录 `T`（例如 `/tmp/latency-$(date +%s)`），在里面放好配置：
   - `T/sotty-config/sotty/config.toml`：
     ```toml
     [font]
     family = "Menlo"
     size = 13
     [window]
     background_opacity = 1.0
     tab_position = "top"
     ```
     tab 放在顶部（默认值，这里写明）就没有侧栏，网格横向在窗口正中。开着侧栏测的话，capture 要加 `--dx <侧栏宽度的一半>`（默认侧栏 220 点，就是 110），否则可能抓到格子外面。
   - `T/ghostty.conf`：
     ```
     font-family = Menlo
     font-size = 13
     background-opacity = 1
     window-save-state = never
     window-width = <Sotty 的列数>
     window-height = <Sotty 的行数>
     ```
     列数和行数从 Sotty 那次 probe 日志的第一行（`rows=… cols=…`）抄过来。
2. Sotty：要测的是被测版本构建出来的 app（`scripts/macos-dev.sh release` 的产物），不是平时在用的那个。
   ```sh
   open -n --env XDG_CONFIG_HOME=$T/sotty-config --env XDG_STATE_HOME=$T/sotty-state <Sotty.app>
   ```
3. Ghostty：不读用户的配置，只读 `T/ghostty.conf`。
   - 先记下 `~/Library/Saved Application State/com.mitchellh.ghostty.savedState` 的修改时间和大小（只看这两样，不读内容）。
   - 启动：
     ```sh
     open -na Ghostty --args --config-default-files=false --config-file=$T/ghostty.conf
     ```
   - 【待验证】`open -na … --args` 有没有把参数交给 Ghostty：看 Ghostty 的日志里有没有 `config-default-files` 的记录。
   - 不碰 `~/.config/ghostty`。测完只关这次开的那个实例（按它的 PID），然后再看一遍 savedState 的修改时间和大小。
4. 在被测终端里跑：`<输出目录>/probe --count 600 --scene idle --out $T/<名字>-probe.tsv`（scroll 场景把 `idle` 换成 `scroll`）。
5. probe 开始清屏以后（它会先等 1 秒），在另一个终端里起 capture：
   ```sh
   open -n <输出目录>/LatencyCapture.app --args --pid <终端的 PID> --out $T/<名字>-capture.tsv --seconds 120
   ```
   - 抓的位置不在格子上时，analyze 的校准会报 "too close"（亮暗两组的亮度差不到 30）。这时加 `--dx`、`--dy` 重测。
   - 格子是 7 行 × 9 列，Menlo 13 大约 70 × 110 点，所以横向偏出约 35 点、纵向偏出约 55 点以内都还在格子上。顶部的 tab 栏和标题栏只让网格往下挪半个栏高，在这个范围里，Sotty 和 Ghostty 都不用设 `--dy`。【待验证】这几个数是按字号估的，第一次测量时看 analyze 校准出来的亮暗是否分得开。
   终端的 PID：`pgrep -n Sotty` 或 `pgrep -n ghostty`，只用来读，不拿它去结束别的进程。
6. 每种情况各测一次：窗口是 key window 的，和不是 key window 的（点一下别的窗口）。
7. 分析：`python3 -I analyze.py $T/<名字>-probe.tsv $T/<名字>-capture.tsv --label <名字>`。退出码 3（`valid` 为 false）的那一组作废，要重测，不要拿它的分位数。同一个终端换个时间重测还是判无效，这本身就是一个结果（这个终端常常有切换没画出来，或者慢到超过切换间隔），要记下来报告，不能只当工具不稳定一直重测。

测量时两个锁槽都要拿（`SOTTY_LOCK_ALL`），外部负载低于 8 核才开始。每组都要有对照，并且看第二个时间段，不要只看第一个。
