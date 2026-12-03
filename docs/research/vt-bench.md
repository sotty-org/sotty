# VT 内核吞吐对比：alacritty_terminal vs libghostty-vt vs vt100

> 日期：2026-10-19 · 实验代码：`experiments/vt-bench/` · 原始数据：`experiments/vt-bench/results/`（`raw.tsv`、`summary.tsv`、`mem.tsv`、`crosscheck.txt`）

## TL;DR

- **三个内核都实测成功**：alacritty_terminal 0.26.0、libghostty-vt（Ghostty main @ `765ea37`，用本地 Zig 0.16.0 编译，Rust FFI 静态链接）、vt100 0.16.2（作为参照）。termwiz 没测，原因见下文。
- 按需求里的"10000 行 scrollback"配置（下文叫 **spec 配置**），libghostty-vt 在纯 ASCII 上大约是 alacritty 的 **3.9 倍**（1018 vs 264 MB/s），CJK/emoji 上约 1.8 倍，TUI 重绘上约 1.6 倍；但在**SGR 密集**的负载上反而**慢约 26%**（184 vs 249 MB/s），在**滚动密集**的负载上**慢约 42%**（96 vs 167 MB/s）。
- 滚动慢的原因找到了：libghostty-vt 的**按行数限制 scrollback**（`SCROLLBACK_MAX_LINES`）这条代码路径开销很大。换成**按字节限制**（20 MB，实际保留约 11.2k 行，比 10k 还多）之后，滚动负载升到 **240 MB/s**（比 alacritty 快 1.4 倍），ASCII 升到 **1399 MB/s**（5.3 倍）。
- **内存**（10k 行、200 列 scrollback 填满时，减去 64 MiB 输入缓冲之后的净增量）：libghostty-vt 约 **20 MiB**，alacritty 约 **51 MiB**，vt100 约 **71 MiB**。
- vt100 的滚动路径有严重的性能问题（**28 MB/s**），不适合生产使用。
- 四个内核（含 ghostty 的三种 scrollback 配置）在全部 6 个负载上，最终可见屏幕的文本**逐行一致**，CJK、emoji、ZWJ 序列也一致。所以这次比的是同一份工作量。
- 对选型的含义：吞吐上没有哪一个是瓶颈，200 MB/s 以上远超真实 PTY 的产出速率。真正的区别在于**内存效率、特性面和集成成本**。详见最后一节。

## 1. 方法

### 1.1 测什么

只测"VT 内核"：字节流 → 解析器 → 终端状态机 → 网格/scrollback 更新。**不含**渲染、字体塑形、PTY 读取、线程间加锁、输入处理。

每次迭代的步骤：

1. 新建一个 200 列 × 50 行、scrollback 10000 行的终端（不计时）；
2. 把整个负载文件（已提前读进内存）按 **64 KiB 一块**依次喂给内核，模拟 PTY 读取的粒度（**只计这一段的时间**）；
3. 记录最终状态（光标位置、scrollback 行数）以防编译器把工作优化掉，最后一次迭代还会导出可见屏幕文本，用来做交叉校验；
4. 销毁终端。

吞吐 = 文件字节数 / 喂数据耗时，单位 MB/s（1 MB = 10^6 字节）。

块大小的敏感性已经预先验证过：4 KiB、64 KiB、1 MiB 三档下，三个内核的吞吐差异都在 ±5% 以内，说明 FFI 调用开销和块边界的影响可以忽略。

### 1.2 各内核的接法（公平性）

| 内核 | 接法 | scrollback 配置 |
|---|---|---|
| alacritty_terminal 0.26.0（vte 0.15.0） | `Term<VoidListener>` + `vte::ansi::Processor::advance`，`default-features=false` | `Config.scrolling_history = 10000` |
| libghostty-vt（spec 配置，记作 `ghostty`） | Rust `extern "C"` 调用 `ghostty_terminal_new` / `ghostty_terminal_vt_write`，静态链接 `libghostty-vt.a`（ReleaseFast，默认开启 SIMD） | `SCROLLBACK_MAX_LINES=10000`，去掉字节上限 |
| libghostty-vt（补充配置 `ghostty@bytes:20000000`） | 同上 | 不限行数，`SCROLLBACK_MAX_BYTES=20MB`（实测保留 9.5k–11.3k 行） |
| libghostty-vt（补充配置 `ghostty@default`） | 同上 | libghostty 默认值：只有 **10 KB 字节上限**，相当于只保留约 1 页（220–350 行）的历史，**不能和其他配置直接比**，仅作参考 |
| vt100 0.16.2 | `vt100::Parser::new(50, 200, 10000).process()` | 10000 行 |
| noop | 只把字节逐个累加，作为内存基线 | – |

- 所有 Rust 代码都用 `--release` 构建，开启 `lto="fat"`、`codegen-units=1`、`panic="abort"`；libghostty-vt 用 `zig build -Demit-lib-vt -Doptimize=ReleaseFast` 构建。
- 负载里不含会触发回写的查询序列（DSR/DA 之类），所以回写回调不影响结果。
- DEC 2026 同步输出的处理方式不同：alacritty 的 vte `Processor` 会在 BSU/ESU 之间**缓冲字节**，到 ESU 时一次性处理（缓冲上限 2 MiB，超时 150 ms）；libghostty 只是设置一个 mode 并触发 render-hold 回调。两边都按各自的真实行为计入。

### 1.3 测试负载（`src/bin/gen.rs`）

用 SplitMix64 生成，每个负载有固定种子，每个文件 64 MiB（67.1 MB）。行尾统一是 `\r\n`，模拟经过 ONLCR 之后 PTY 实际输出的样子。

| 负载 | 内容 | 行数 | ESC 个数 |
|---|---|---:|---:|
| a_ascii | 类似 cat 日志：时间戳 + 级别 + 模块 + 随机单词，行长 20–140 列，5% 的行长到 260 列（会折行） | 513k | 0 |
| b_sgr | 类似 rustc 诊断、`ls --color`、语法高亮：随机 256 色、truecolor 前景和背景、粗体/下划线等，几乎每个词都换一次颜色 | 445k | 4.45M |
| c_cjk | 中文、平假名、片假名、韩文、emoji 混合，夹 15% 的 ASCII 单词；含 ZWJ 家庭序列、肤色修饰符、VS16 | 240k | 0 |
| d_tui | 两种重绘风格交替（各约 2000 帧轮换一次）：① **Ink 风格**（Claude Code/Codex）：在主屏用 `ESC[2K ESC[1A` 逐行擦掉上一帧的动态区，再重画 spinner、状态行和输入框，10% 的帧会把一行"固化"进滚动历史；② **全屏 alt-screen 应用**：用 `CSI r;c H` 随机定位、EL、ED、彩色文本、反显状态栏。每一帧都包在 `ESC[?2026h … ESC[?2026l` 里 | 293k | 2.86M |
| e_scroll | 极短行（0–30 字节）加 `\r\n`，几乎每 8 个字节就触发一次整屏滚动并把一行推进 scrollback | 7.98M | 0 |
| f_sgr16（补充） | 结构和 b 一样，但只用 16 色和粗体/下划线（样式种类很少），用来区分"SGR 解析开销"和"大量不同样式的存储开销" | 325k | 5.21M |

### 1.4 运行方式与统计

```bash
cd experiments/vt-bench
./build-ghostty.sh   # 可选，第一次需要：下载 Zig 0.16.0 并构建 libghostty-vt（只放在 experiments/.tools 下）
./run.sh             # ROUNDS=3 × ITERS=5，6 个负载 × 6 个引擎
```

`run.sh` 按轮次交错运行所有"引擎 × 负载"组合（共 3 轮，每个进程跑 5 次迭代），把背景噪声尽量均摊。每个格子汇总 **15 个样本，报告中位数**（`aggregate.py`）。峰值内存来自 `/usr/bin/time -l` 的 `maximum resident set size`，取 3 轮中的最大值。

## 2. 环境

- Apple M5（4 个性能核 + 6 个能效核），24 GB 内存，macOS 27.0.1（26A434）
- rustc / cargo 1.98.1；Apple clang 21.0.0；Zig 0.16.0（官方 tarball，sha256 已校验，放在 `experiments/.tools/`）
- Ghostty 源码：浅克隆 main @ `765ea37ad64f7e3a48f6ac27a70ad7fb6f31b9bb`（2026-10-18），`build.zig.zon` 要求 `minimum_zig_version = 0.16.0`（大版本和小版本都必须完全一致）
- **注意**：这是一台日常使用的桌面机（测试时 load average 约 4.3–4.9，后台跑着 WindowServer、浏览器等），所以单个样本有明显的离群低值（见表中 min 列）。中位数比较稳定，但各内核之间的比值请看作 **±10–15%** 的精度。

## 3. 结果

### 3.1 吞吐（MB/s，15 个样本的中位数，括号里是 min–max）

| 负载 | alacritty | ghostty（spec：10k 行上限） | vt100 | ghostty / alacritty |
|---|---:|---:|---:|---:|
| a_ascii | 263.7（214–281） | **1017.7**（710–1072） | 216.7（171–224） | **3.86×** |
| b_sgr | **248.7**（205–255） | 184.0（164–195） | 206.4（183–222） | 0.74× |
| c_cjk | 195.7（103–221） | **343.6**（213–408） | 177.5（78–204） | 1.76× |
| d_tui | 228.9（203–253） | **360.0**（347–410） | 197.5（144–219） | 1.57× |
| e_scroll | **167.1**（74–197） | 96.2（72–128） | 28.2（20–30） | 0.58× |
| f_sgr16（补充） | 183.3（122–210） | 179.3（156–198） | 196.6（191–226） | 0.98× |

libghostty-vt 换 scrollback 配置后的结果（补充）：

| 负载 | ghostty@bytes:20MB（保留约 9.5k–11.3k 行） | 相对 alacritty | ghostty@default（只保留约 300 行，仅作参考） |
|---|---:|---:|---:|
| a_ascii | **1399.1** | 5.3× | 1487.1 |
| b_sgr | 186.3 | 0.75× | 181.0 |
| c_cjk | 395.2 | 2.0× | 387.0 |
| d_tui | 389.3 | 1.7× | 356.6 |
| e_scroll | **239.9** | **1.44×** | 219.3 |
| f_sgr16 | 189.3 | 1.03× | 190.2 |

参照数据：同一机器上更早做过一次背景负载较低的单轮运行（每格 7 次迭代），中位数分别为：alacritty a/b/c/d/e = 281/235/218/253/192，ghostty spec = 950/191/398/413/122，vt100 e_scroll = 29。排序和比值都和上表一致，正式结果中 alacritty 的 c/e 稍低，属于噪声。

### 3.2 峰值内存（MiB，max RSS，包含 64 MiB 输入缓冲）

| 负载 | noop 基线 | alacritty | ghostty（spec） | ghostty@bytes:20MB | ghostty@default | vt100 |
|---|---:|---:|---:|---:|---:|---:|
| a_ascii | 65.9 | 117.1 | 85.8 | 88.3 | 67.4 | 137.2 |
| b_sgr | 65.9 | 117.1 | 85.3 | 84.8 | 68.0 | 136.9 |
| c_cjk | 65.9 | 118.1 | 87.3 | 91.0 | 67.6 | 137.4 |
| d_tui | 65.9 | 76.8 | 71.0 | 71.0 | 68.6 | 79.3 |
| e_scroll | 65.9 | 117.4 | 83.7 | 85.8 | 67.3 | 136.8 |

减去基线后，**10k 行 × 200 列的 scrollback 填满时**的净增量：

- alacritty 约 51 MiB，约 5.3 KB/行，约 27 B/cell；
- libghostty-vt 约 18–21 MiB，约 2 KB/行，约 10 B/cell；
- vt100 约 71 MiB，约 7.3 KB/行。

d_tui 只积累了 1765 行历史，所以三者差距小。

### 3.3 正确性交叉校验

最后一次迭代后导出可见屏幕文本，和 alacritty 对比（libghostty 的 formatter 会去掉末尾空行，所以先去掉末尾空行，再按底部对齐比较 45 行）。结果：**ghostty（三种配置）和 vt100 在 6 个负载上全部 0 行差异**（见 `results/crosscheck.txt`）。光标位置也全部一致：a/b/c/e/f 都是 (49,0)，d 是 (49,11)。d_tui 的 scrollback 行数 alacritty 和 ghostty 都是 1765，说明 Ink 式重绘和 alt-screen 切换的语义一致。

## 4. 解读

1. **纯文本、宽字符、TUI 重绘：libghostty-vt 明显领先。** ASCII 达到约 1 GB/s（字节限制配置下约 1.4 GB/s），这和 Ghostty 为可打印字符走 SIMD 快路径（simdutf 做 UTF-8 解码）、cell 只有 8–10 字节、按页（page）管理内存的设计吻合。CJK/emoji 负载每个字符都要查宽度、处理 grapheme，所以差距缩小到 1.8–2 倍。
2. **SGR 密集：alacritty 略快，三者都在 180–250 MB/s 的区间。** b（大量不同 truecolor）和 f（只有 16 色）上 ghostty 都是 180–190 MB/s，说明瓶颈在 **CSI/SGR 解析和应用本身**，而不在"样式去重表"的存储（f 的样式种类极少，速度也没变快）。这两个负载大约每 13–15 字节就有一个 ESC，相当于 ghostty 每秒处理约 1300–1400 万个 SGR，alacritty 约 1600–1800 万个。
3. **滚动：吞吐取决于 libghostty-vt 的 scrollback 限制方式。** 在 spec 配置（按行数限制）下，ghostty 只有 96 MB/s，是所有组合里除 vt100 外最慢的。换成按字节限制，并且保留的行数更多（约 11.2k 行），反而达到 240 MB/s；这时 ASCII 也从 1018 升到 1399 MB/s。可见**按行数修剪页面的路径代价较高**，这是 API 使用上的一个坑：Sotty 如果接 libghostty，应该用字节上限来控制 scrollback（Ghostty 应用本身在这个 commit 上的默认值是 `scrollback-limit-bytes = 50 MB`，`scrollback-limit-lines` 不限）。另外，libghostty-vt 的**默认**字节上限只有 10 KB，几乎等于没有 scrollback，嵌入方必须自己设置。
4. **vt100 不适合用在生产环境。** 它在一般负载上和 alacritty 差不多，但每次整屏滚动的代价很高，滚动负载只有 28 MB/s（是 alacritty 的 1/6，是 ghostty 字节配置的 1/8.5），内存也最大。
5. **绝对量级。** 即使最慢的组合（ghostty spec 配置的滚动负载 96 MB/s，vt100 除外），也远高于 Claude Code、Codex 一类 Ink 界面实际产生的字节率，以及一般日志刷屏的速率。所以在"刷屏卡顿"问题上，**VT 解析很可能不是 Sotty 的第一瓶颈**；更可能出问题的是渲染帧调度、PTY 读线程和渲染线程之间的锁竞争、每帧的 damage 计算等。这些本次都没有测。VT 内核吞吐的差异，主要影响 `cat` 超大文件时"多快能追平"，以及占用多少 CPU（也就是功耗）。
6. **内存才是更有区分度的指标。** AI 终端常常有长会话、多 tab、大 scrollback。按实测的每行成本推算，100k 行 × 200 列：alacritty 约 530 MB，libghostty-vt 约 200 MB（libghostty 还提供了 scrollback 压缩接口 `ghostty_terminal_compress`，本次没测）。

## 5. API 易用性记录

### alacritty_terminal 0.26（Rust）

- 接入成本最低：`Term::new(Config, &impl Dimensions, impl EventListener)` 配合 `vte::ansi::Processor::advance(&mut term, bytes)`，大约 30 行代码。
- 需要自己实现 `Dimensions` trait。库里虽然有 `term::test::TermSize`，但它放在 `test` 模块里，不适合在生产代码中依赖。
- DEC 2026 同步缓冲放在 `Processor` 里，超时（150 ms）需要嵌入方的事件循环主动检查 `processor.sync_timeout()`，否则同步块迟迟不结束时画面会一直不更新。
- 读网格时要自己处理 `WIDE_CHAR_SPACER` / `LEADING_WIDE_CHAR_SPACER` 标志位和 `zerowidth()` 组合字符；grapheme 簇不是一等公民。
- 默认 feature 会带上 serde，嵌入时可以关掉（`default-features=false`）。

### libghostty-vt（C ABI，Zig 实现）

- **构建**：主要卡点是网络，不是代码本身。Zig 0.16 的包下载器在本机的 HTTP 代理（`https_proxy=127.0.0.1:7897`）下，对所有依赖都报错：

  ```
  build.zig.zon:45:20: error: invalid HTTP response: HttpConnectionClosing
              .url = "https://github.com/jacobsandlund/uucode/archive/9d55….tar.gz",
  pkg/translate-c/build.zig.zon:15:20: error: invalid HTTP response: HttpConnectionClosing
  ```

  解决办法：用 curl 下载失败的 URL，再用 `zig fetch <本地文件>` 预填 Zig 的包缓存，一共需要 8 个依赖（translate-c、uucode、arocc、ghostty-themes、highway、pixels、wuffs、zlib）。这个流程已经写进 `build-ghostty.sh`，可以重复运行。之后 `zig build -Demit-lib-vt` 一次成功，同时产出 `.a`（约 11 MB）和 `.dylib`。从开始到拿到库，总共约 10 分钟，远低于 1 小时的预算。
- Zig 版本要求非常严格：主版本和次版本都必须是 0.16。所以 Sotty 的 CI 必须固定一个 Zig 版本的 tarball。
- **macOS 链接坑**：`libghostty-vt.a` 和 `.dylib` 放在同一个目录时，即使 rustc 指定 `static=ghostty-vt`，ld64 仍然会优先链接 `.dylib`，运行时报 `Library not loaded: @rpath/libghostty-vt.dylib`。需要把 `.a` 单独拷到一个目录里（见 `build.rs`）。另外静态库依赖 libc++（simdutf、highway），要额外链接 `-lc++`，但 pkg-config 的 `Libs.private` 里没有写这一项。
- API 风格：不透明句柄，加上 `ghostty_terminal_set/get(handle, enum, void*)`。每个选项的值类型（`size_t*`、`uint16_t*`、回调指针……）以及"传 NULL 表示什么"都只写在注释里，**没有类型安全**。在 Rust 里要手写 `#[repr(C)]` 结构体（例如 formatter options 是带 `size` 字段的嵌套结构体），稍不注意就会出错。正式接入时应该用 bindgen 生成绑定，再包一层 safe wrapper。
- 默认值反直觉：scrollback 默认只有 10 KB 字节上限。另外，按行数限制有明显的性能代价（见 4.3）。
- formatter 即使设 `trim=false`，也会去掉末尾的空行。
- 优点：功能面很全，有 formatter（plain/VT/HTML 输出）、render state、按键/鼠标/焦点编码、kitty graphics、搜索、选区、内存用量查询和 scrollback 压缩、snapshot，`example/` 下有 30 多个 C/Zig/Swift/WASM 示例，Doxygen 文档写得很细。官方 README 的原话是 "functionality is extremely stable … but the API signatures are still in flux"，而且**还没有打版本号**（`libghostty-vt.pc` 写的是 0.1.0-dev）。

### vt100 0.16（Rust）

- API 最简单：`Parser::new(rows, cols, scrollback)`、`process(bytes)`、`screen().contents()/rows()`。适合用在测试或快照场景，不适合当生产内核（滚动性能和内存都不行）。

### termwiz / wezterm（没测）

- `termwiz` 0.23.3 在 crates.io 上能找到，但它只提供转义序列解析器和面向 TUI 应用的 `Surface`，**没有完整的终端仿真状态机**。WezTerm 真正的终端状态机在 `wezterm-term` crate 里，这个 crate **没有发布到 crates.io**（只有第三方 fork `tattoy-wezterm-term`），要用就得以 git 依赖的方式引入整个 wezterm 仓库。我判断这没法"快速接上"，所以按要求跳过了。

## 6. 局限

- **没测渲染**：没测 GPU/字形缓存，没测 damage 追踪的开销是否被渲染器利用，也没测帧调度。
- **没测输入延迟**：没测按键到屏幕的延迟，也没测 PTY 往返。
- **没测 PTY 读取路径和线程模型**：例如 alacritty 的 `FairMutex` 读写竞争、libghostty 的 render-hold 在实际应用里的效果。
- 负载是**合成的**。虽然模仿了真实场景（Ink 式重绘、彩色编译输出），但不是录制的真实会话。下一步可以用 `script`/asciinema 录制真实的 Claude Code、`cargo build`、`ls --color` 输出来补测。
- 机器有背景负载，min 列里有离群低值；比值的精度约 ±10–15%。
- libghostty 的 scrollback 上限是页粒度的近似值。spec 配置实际保留 9.8k 行，bytes:20MB 配置保留 9.5k–11.3k 行，和 alacritty 的精确 10000 行不完全相同。
- 没测 resize/reflow、超长行、OSC 8 超链接、kitty graphics、搜索等功能路径的性能。
- 内存只看了 max RSS，没有区分可回收内存，也没测 libghostty 的 scrollback 压缩。
- 只测了单线程、单终端的情况。多 tab 场景下的总内存是按单个终端推算的。

## 7. 对选型的含义

1. **吞吐不能决定选型。** 两个候选在所有负载上都远高于实际需要。alacritty 的 SGR 和滚动更均衡（最低约 167 MB/s）；libghostty-vt 的峰值高得多，但必须正确配置 scrollback（用字节上限），配好之后滚动也是最快的（约 240 MB/s）。
2. **内存效率是 libghostty-vt 的实质优势。** 同样的 scrollback 只占 alacritty 约 40% 的内存，还有压缩接口。这对"AI 终端：长会话、多 agent、多 tab、大 scrollback"很有价值。
3. **集成成本和风险在 alacritty_terminal 这边更低。** 它是纯 Rust、在 crates.io 上有版本、不需要额外工具链；libghostty-vt 需要在构建链里固定 Zig 0.16、处理代理环境下的依赖下载、维护 unsafe FFI 绑定，C ABI 还没有版本承诺。好在功能面（formatter、render state、键鼠编码、kitty graphics）可以帮 Sotty 省掉不少自研工作。
4. **建议**：在 Sotty 里先定义一层窄的"VT core"抽象（喂字节 / 读网格快照 / damage / 模式查询）。原型阶段用 alacritty_terminal 起步（风险最低），同时让 libghostty-vt 也能通过这层抽象跑起来，作为平行后端。等 libghostty 发布带版本的 API，或者 Sotty 明确把"大 scrollback 和低内存"作为卖点时，再决定是否切换默认后端。决定之前，建议先补测两项：**真实会话录制的回放**，以及**端到端的渲染与输入延迟**。

## 附：文件清单

- `experiments/vt-bench/Cargo.toml`：独立 cargo 项目（含空的 `[workspace]`；`ghostty` 是可选 feature）
- `experiments/vt-bench/src/main.rs`：基准程序（noop / alacritty / vt100 / ghostty FFI）
- `experiments/vt-bench/src/bin/gen.rs`：负载生成器（固定种子）
- `experiments/vt-bench/build.rs`：libghostty-vt 静态链接
- `experiments/vt-bench/build-ghostty.sh`：下载 Zig 0.16.0、浅克隆 Ghostty、预填依赖缓存并构建 libghostty-vt
- `experiments/vt-bench/run.sh`、`aggregate.py`：可复现的运行与汇总脚本
- `experiments/vt-bench/results/`：本次运行的原始数据（被 .gitignore 忽略，可以用 run.sh 重新生成）
- `experiments/.gitignore`：忽略 `.tools/`（Zig、Ghostty 源码和缓存，约 900 MB）
