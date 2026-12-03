# glass-bench

量 Liquid Glass 侧栏和透明背景放在 Metal 层旁边或上面时的代价，方案和判据见 `docs/research/liquid-glass.md` §5。

**会开真窗口、抢焦点**：只在安静窗口里由用户手动运行，运行期间不要用这台机器。自动测试只跑 `--check`（不开窗口，离屏画两帧检查着色器）。B、C、E 要 macOS 26 以上。

## 配置和状态

| 配置 | 侧栏 | Metal 层 |
|---|---|---|
| A | 纯色（现状） | 不透明 |
| B | `NSGlassEffectView` regular，放在 Metal 层旁边 | 不透明 |
| C | `NSGlassEffectView` regular，盖在铺满窗口的 Metal 层上 | 不透明 |
| D | 纯色 | 不透明度 0.9，下面是 `NSVisualEffectView`（behind-window，`.underWindowBackground`） |
| E | 纯色 | 不透明度 0.9，下面是 `NSGlassEffectView`，tint 是背景色 × 0.9（近似 Ghostty 的 `macos-glass-regular`） |
| T | 纯色 | 不透明度 0.9，下面什么也没有，直接透出桌面（Sotty 的 `window.background_opacity`，不模糊）；和 A 比就是透明背景本身的代价 |

- T 和 D、E 一样，窗口背景用的是 `.clear`；Sotty 用的是 alpha 0.001 的白色（sotty-platform `set_window_background`）。下次测量前改成和 Sotty 一样（2026-10-21 第一轮按 `.clear` 测）。

- 窗口 1600 × 1000 点，侧栏 260 点。
- 状态有三种：
  - `idle`：只画第一帧；
  - `spinner`：8 fps，只有左上角 4 格在变，但和 Sotty 一样整屏 present；
  - `full`：每个 vsync 整屏重画。
- Metal 层画的是像终端文字的格子（9 × 18 px 一格），帧号变了"字"就变。

## 运行

```sh
cd experiments/glass-bench
REPS=1 SECS=20 ./run.sh          # 先快速试一遍，约 8 分钟
./run.sh                         # 正式：5 × 3 × 3 次，每次 60 秒，约 55 分钟
POWER=1 ./run.sh                 # 加上 powermetrics 的 GPU 和整机功耗（要 sudo）
CONFIGS="A T" ./run.sh           # 只比透明背景（T）和不透明（A），默认不跑 T
```

- 接电源跑一轮，拔掉电源再跑一轮；屏幕亮度固定。
- 结果在 `results/<时间>/`：
  - `runs.jsonl`：每次运行一行；
  - 每次运行的 log；
  - `POWER=1` 时还有 powermetrics 的原始输出。
- 跑完会打印汇总，也可以单独运行 `python3 summarize.py results/<时间>`。

## 量什么

- **WindowServer 的 CPU**：量的区间里 `ps -o cputime` 的差除以秒数，不需要 sudo。
- **本进程的 CPU**：`getrusage`。
- **present 间隔**：`addPresentedHandler` 拿到的 `presentedTime` 相邻两帧之差，记 p50、p99、最大值。
- **GPU 功耗、整机功耗**：`powermetrics --samplers cpu_power,gpu_power`，取 `GPU Power`、`Combined Power (CPU + GPU + ANE)` 的平均。【待验证】这两行的格式是按 Apple 芯片上 powermetrics 的常见输出写的，第一次跑完要看一眼原始文件对不对得上。
