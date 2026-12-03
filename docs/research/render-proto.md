# Sotty 渲染原型：Rust + wgpu 自研 GPU 终端网格渲染实测

> 日期：2026-10-19 · 代码：`experiments/render-proto/`（独立 cargo 项目，未改动 `sotty/crates`）
> 运行：`experiments/render-proto/run.sh`（`./run.sh show` 只截图，`./run.sh bench` 只压测，`REPS`/`SECS` 环境变量控制重复次数和时长）
> 原始数据：`experiments/render-proto/results/bench.jsonl`、`results/mem.tsv`、`results/*.log`；汇总表由 `summarize.py` 生成（`results/summary.md`）

## 结论先行

- **这条路线可行，性能余量很大。** 最坏情况（每帧整屏随机字符 + 随机 truecolor 前景/背景 + 随机粗斜体）下，CPU 侧"网格 → 实例数据"构建：200x50 为 **0.07 ms**，400x120 为 **0.1–0.3 ms**（p99 < 1 ms）；4800x2880（约 5K）离屏渲染 400x120 时 CPU+GPU 串行一帧 **1.8 ms（p50）/ 2.8 ms（p99）**，约 525 帧/秒。对 120 Hz 屏来说预算 8.3 ms，只用掉约 20%。
- **窗口模式的瓶颈不在我们这边，在 macOS 合成器。** `PresentMode::Immediate` 在 Metal 上支持（`displaySyncEnabled=false`），但窗口模式的帧率由 WindowServer 释放 drawable 的节奏决定：最终一轮 Immediate 帧率 156–204 FPS、p99 帧时间 16–19 ms（时间几乎全耗在 `get_current_texture` 等 drawable 上）；同日早一轮在 260–505 FPS、p99 约 8.5 ms 之间波动。Fifo 稳定在 120 FPS。正式实现应该用 Fifo/CVDisplayLink 按需渲染，不必追求"无 vsync 帧率"。
- **只有一行变化（打字）时，行级 damage tracking 把构建降到 6–7 µs、上传降到 13–26 KB/帧**（对比全量重建 0.07–0.32 ms、0.64–3 MB/帧）。因为全量重建本身就很便宜，damage 带来的主要收益是省掉内存带宽和功耗，不是帧率。
- **真正贵的是冷字形**：首次遇到新汉字时每个字形约 **15–17 µs**（shaping 约 1–3 µs + swash 光栅化约 10 µs + 逐个 `write_texture` 约 4–5 µs）。一屏 5000 个新汉字一帧要 86 ms，15000 个要 221 ms。要做异步光栅化或分帧摊销，同时批量上传图集。
- **字体回退是最大的坑**（见"遇到的坑"）：macOS 27 的 PingFang 用的是 `hvgl` 新轮廓格式，swash 渲染不出来；cosmic-text 的脚本回退又要求字重完全一致，结果汉字在 Hiragino Sans（日文字形）和宋体之间混排。原型改用自定义回退（汉字固定用 Hiragino Sans GB W3/W6）才得到正确结果。**正式版应在 macOS 上用 CoreText 做字体发现和回退。**
- **结论**：渲染管线部分（实例化 + 图集 + 单 draw call + 固定槽位行级 damage）可以作为 `sotty-render` 的起点；字体子系统（发现、回退、光栅化）建议换掉或补强，不要直接依赖 cosmic-text 的默认回退。

## 环境

| 项 | 值 |
|---|---|
| 机器 | Apple M5（10 核：4P + 6E），24 GB 内存，内置 Liquid Retina XDR 3024x1964，scale factor 2，ProMotion 120 Hz |
| 系统 | macOS 27.0.1（26A434） |
| 电源 | 电池供电，低功耗模式关闭；桌面有常规负载（微信、OrbStack、浏览器等，WindowServer 约 19% CPU） |
| 工具链 | rustc 1.98.1，release（`opt-level=3`，thin LTO，`codegen-units=1`），`--offline` 构建 |
| 依赖 | wgpu 30.0.1（Metal 后端，adapter "Apple M5"），winit 0.30.13，cosmic-text 0.19.0，swash 0.2.10，etagere 0.3.0，alacritty_terminal 0.26.0，bytemuck，png 0.18 |
| 主字体 | Menlo，14pt 截图 / 12pt 压测（200x50）/ 6pt（400x120 窗口，为塞进内置屏）/ 10pt（5K 离屏） |
| 回退 | 汉字：Hiragino Sans GB（W3/W6）；假名：Hiragino Sans；韩文：Apple SD Gothic Neo；emoji：Apple Color Emoji |

## 架构

参照 Alacritty / Ghostty 的做法：

```
alacritty_terminal::Term（截图模式，用真实 VT 解析驱动）或 合成网格（压测模式）
        │  Grid { cells: [Cell{ch, fg rgba, bg rgba, flags: BOLD|ITALIC|WIDE|SPACER}], dirty: [bool; rows] }
        ▼
Renderer::prepare()  ── 只遍历脏行 ──►  GlyphCache::get(ch, style)
        │                                ├─ ASCII：数组 [style][128] 直接命中
        │                                ├─ 其他：FxHash (char, style) 表
        │                                └─ 未命中：cosmic-text Advanced shaping 单字符（拿到回退字体 + glyph id）
        │                                         → swash 光栅化（Mask / Color）
        │                                         → etagere 分配 → queue.write_texture 写入图集
        ▼
实例缓冲（固定槽位，每个实例 32 B）：[背景槽 × rows*cols][前景槽 × rows*cols]
        │  脏行合并成连续区间 → 背景段、前景段各一次 queue.write_buffer
        ▼
一个 render pass、一个 pipeline、**一次 draw(0..4, 0..2N)**（triangle strip 实例化 quad）
   - 实例顺序 = 光栅化顺序，所以背景槽一定先画、前景字形后画，效果等于"背景 pass + 前景 pass"
   - kind=0 纯色背景 / kind=1 R8 mask 字形 × 前景色 / kind=2 RGBA 彩色 emoji；预乘 alpha 混合
   - 空格、默认背景的格子写零尺寸实例（被光栅化器直接丢弃）
```

要点：

- **两张图集**：R8Unorm 4096²（单色 mask，16 MB）+ RGBA8 2048²（彩色 emoji，16 MB），1px padding 防止线性采样串色。图集满了就整体清空，并把本帧标记为全部脏行重建（Alacritty 是新开一页图集，原型简化了）。
- **cell 度量**：用主字体 `M` 的 advance 取整得到 cell 宽，`ascent+descent+leading` 向上取整得到 cell 高，**基线统一取主字体 ascent**。回退字体共用这条基线，不用 cosmic-text 按行算出来的 `line_y`，否则各字体的基线会对不齐。所有 quad 都落在整数像素上，mask 采样与像素一一对应。
- **宽字符**：用 `unicode-width` 判宽；宽字符写在首格（WIDE），第二格是 SPACER，只画背景。字形在 2 格内按 advance 水平居中。emoji 等比缩放后在 2 格 × 1 行内居中，如果按原字号光栅化明显偏小，就放大字号重新光栅化（swash 对 sbix 位图按 BestFit 取档）。
- **HiDPI**：字号（物理像素）= pt × `scale_factor`，所有计算都在物理像素下进行。窗口按 `cols*cell_w × rows*cell_h` 物理像素请求尺寸，已核对得到的 surface 尺寸与期望一致（例如 1700x1122）。处理了 `ScaleFactorChanged`：重算度量并清空图集，但**这台机器只有一块屏，没实测跨屏拖动**。
- **颜色**：surface 用非 sRGB 的 `Bgra8Unorm`，在 sRGB 空间做混合（与 macOS 原生终端观感更接近，深底浅字不会发细）。
- **展示内容由 alacritty_terminal 驱动**：一段 ANSI 文本（16/256/truecolor、粗斜体、Dim、反显、中日韩、emoji、制表符）送进 `Term` + `vte::ansi::Processor`，再转成 Grid。解析约 0.13–0.24 ms，`Term → Grid` 转换（100x34）约 0.008 ms。
- **帧循环**：`ControlFlow::Poll`，在 `about_to_wait` 里直接渲染。没有用 `request_redraw`，因为 macOS 上 `RedrawRequested` 跟 display cycle 绑定，会把帧率锁在刷新率。

代码规模约 1840 行（`glyph.rs` 350、`renderer.rs` 383、`main.rs` 约 700（主要是测量和 CLI）、`term.rs` 204、`grid.rs` 142、`shader.wgsl` 63）。

## 截图（渲染质量检查）

- `experiments/render-proto/screenshot.png`：wgpu 离屏渲染后读回，1700x1122 物理像素，100x34 网格，Menlo 14pt @2x，cell 17x33。
- `experiments/render-proto/screenshot-window.png`：同一帧 present 到屏幕后，用系统 `screencapture -R` 抓的真实窗口。两张图颜色和像素一致，说明 present 链路（色彩空间、缩放）没有问题。
- `experiments/render-proto/results/offscreen-5k.png`：4800x2880，400x120 随机内容（压测画面）。

已逐项看图确认：

- ASCII、符号、16 色、256 色立方体 + 灰阶、truecolor 渐变（`▀` 上下半块前景/背景各一种颜色）都正确。
- 粗体、斜体、粗斜体（Menlo 各字重的真实字体）、Dim（前景按 2/3 变暗）、反显都正确。中文粗体用 Hiragino Sans GB W6；中文斜体是倾斜合成的（CJK 字体本身没有斜体）。
- `|中|文|宽|…|` 和 `|ab|cd|ef|…|` 两行的竖线逐列对齐，emoji 行与 ASCII 行也对齐，宽字符正好占两格。
- 中文统一用 Hiragino Sans GB，不再和宋体、日文字形混排。全角标点在两格内居中。日文假名用 Hiragino Sans，韩文用 Apple SD Gothic Neo。
- emoji 彩色、边缘没有暗边（说明按直通 alpha 预乘处理是对的），大小接近行高。
- 制表符：Menlo 的框线字形在上下行之间连得上，`┌─┬─┐ │ └─┴─┘` 和圆角框都完整；`█▓▒░▀▄▌▐`、盲文点阵、箭头、数学符号都正常。

## 结果

测量口径：

- 每次运行先丢掉前 30 帧（预热），再统计帧间隔，以及每个阶段的 p50/p99。
- "构建实例" = 遍历脏行 + 查字形缓存 + 写实例（包含冷字形光栅化）。"上传" = `queue.write_buffer`。"acquire" = `get_current_texture`。"提交+present" = 编码 + submit + `queue.present`。
- 内容生成（模拟终端状态变化）单独计时，不算进渲染开销：200x50 约 0.09 ms，400x120 约 0.38 ms。
- 窗口在 `get_current_texture` 返回 `Occluded` 的时间段不计入统计，表中"被遮挡跳过"列给出了次数。被大面积遮挡的 4 次运行已经重跑。
- 内置屏放不下 5K 窗口，所以 400x120 的窗口模式用 6pt（cell 7x14，surface 2800x1680），另外用 4800x2880 离屏渲染模拟 5K。

### 窗口模式（present 到屏幕，最终一轮，REPS=3，每次 4 s）

| 场景 | 网格 | surface | damage | present | 次数 | FPS 中位(范围) | 帧时间 p50 / p99 ms | 构建实例 p50 / p99 ms | 上传 p50 ms | acquire p50 / p99 ms | 提交+present p50 / p99 ms | GPU 等待 p50 ms | 每帧上传 MB | 被遮挡跳过 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 整屏随机 full-200x50 | 200x50 | 2800x1400 | 行级 | Immediate | 3 | 182 (161–182) | 4.34 / 15.98 | 0.069 / 0.175 | 0.308 | 3.57 / 15.03 | 0.245 / 0.468 | – | 0.640 | 0 |
| 整屏随机 full-400x120 | 400x120 | 2800x1680 | 行级 | Immediate | 3 | 163 (156–164) | 4.63 / 17.71 | 0.312 / 0.705 | 0.877 | 2.82 / 15.70 | 0.247 / 0.466 | – | 3.072 | 1 |
| 混合(汉字+emoji) mixed-200x50 | 200x50 | 2800x1400 | 行级 | Immediate | 3 | 187 (179–197) | 4.23 / 17.16 | 0.113 / 0.208 | 0.311 | 3.52 / 16.17 | 0.255 / 0.516 | – | 0.640 | 2 |
| 混合 mixed-400x120 | 400x120 | 2800x1680 | 行级 | Immediate | 3 | 164 (156–167) | 4.92 / 17.77 | 0.417 / 0.911 | 0.881 | 2.86 / 15.83 | 0.254 / 0.477 | – | 3.072 | 6 |
| 单行变化 line-200x50 | 200x50 | 2800x1400 | **行级** | Immediate | 3 | 186 (178–188) | 4.15 / 17.43 | **0.006 / 0.013** | 0.095 | 3.72 / 16.85 | 0.231 / 0.419 | – | **0.013** | 6 |
| 单行变化 line-200x50 | 200x50 | 2800x1400 | 全量 | Immediate | 3 | 183 (168–186) | 4.16 / 17.11 | 0.071 / 0.165 | 0.303 | 3.52 / 16.22 | 0.248 / 0.486 | – | 0.640 | 2 |
| 单行变化 line-400x120 | 400x120 | 2800x1680 | **行级** | Immediate | 3 | 176 (172–181) | 4.29 / 17.66 | **0.007 / 0.017** | 0.099 | 3.85 / 17.04 | 0.242 / 0.427 | – | **0.026** | 0 |
| 单行变化 line-400x120 | 400x120 | 2800x1680 | 全量 | Immediate | 3 | 168 (162–204) | 4.59 / 18.64 | 0.321 / 0.802 | 0.905 | 3.03 / 16.72 | 0.252 / 0.483 | – | 3.072 | 295 |
| 每帧等 GPU full-200x50-gpusync | 200x50 | 2800x1400 | 行级 | Immediate | 1 | 172 | 3.44 / 21.63 | 0.065 / 0.187 | 0.269 | 0.08 / 7.30 | 0.203 / 0.413 | 1.921 | 0.640 | 0 |
| 每帧等 GPU full-400x120-gpusync | 400x120 | 2800x1680 | 行级 | Immediate | 1 | 138 | 7.30 / 17.32 | 0.298 / 0.867 | 0.799 | 0.05 / 3.54 | 0.209 / 0.443 | 4.358 | 3.072 | 0 |
| vsync 对照 full-200x50-fifo | 200x50 | 2800x1400 | 行级 | Fifo | 1 | 120 | 8.32 / 10.96 | 0.080 / 0.195 | 0.255 | 7.48 / 8.18 | 0.177 / 0.496 | – | 0.640 | 0 |

**对帧率波动的说明（真实观测，不是噪声可以平均掉的）**：

- 同日早一轮（REPS=2，同样的配置）Immediate 窗口帧率在 260–505 FPS 之间，p99 约 8.5 ms。例如 full-400x120 两次是 361 / 473 FPS，line-200x50-nodmg 是 279 / 505 FPS。
- 单独比较时，`desired_maximum_frame_latency` 取 1 / 2 / 3 分别得到 331 / 433 / 431 FPS；`AutoNoVsync` 得到 197 FPS。
- 最终一轮整体落在 156–204 FPS、p99 约 16–18 ms。两轮之间 CPU 构建时间和提交时间都没有变化，差别全部在 `acquire`（等 WindowServer 归还 drawable）。

这说明窗口模式的"无 vsync 帧率"取决于系统合成器状态（电池供电、桌面负载、窗口层级等），不能代表渲染器能力。渲染器能力看下面的离屏数据。

### 离屏（无 present，每帧 submit 后 `device.poll(Wait)`，CPU+GPU 串行）

| 场景 | 网格 | 渲染目标 | 实例数 | 串行帧率 | 帧时间 p50 / p99 ms | 构建 p50 ms | 上传 p50 ms | submit p50 ms | GPU 等待 p50 / p99 ms |
|---|---|---|---|---|---|---|---|---|---|
| 5K 整屏随机 | 400x120（cell 12x24） | 4800x2880 | 96000 | 525 | 1.81 / 2.76 | 0.097 | 0.260 | 0.012 | 1.212 / 2.047 |
| 5K 混合（汉字+emoji） | 400x120 | 4800x2880 | 96000 | 497 | 1.80 / 4.20 | 0.118 | 0.269 | 0.013 | 1.197 / 3.393 |
| 200x50 整屏随机 | 200x50（cell 14x28） | 2800x1400 | 20000 | 1402 | 0.54 / 2.76 | 0.021 | 0.069 | 0.013 | 0.384 / 2.529 |

"GPU 等待"包含 submit → GPU 完成 → 回调的往返时间，所以是 GPU 耗时的上界。5K 下画满屏背景 quad 加 48000 个字形，GPU 约 1.2 ms。

### 冷字形：首次遇到大量新汉字

每帧写入不重复的汉字（共 15000 个不同字，每个占 2 格）。前几帧全部是冷字形，之后循环复用。

| 场景 | 帧 | 新字形 | 构建总 ms | shaping ms | 光栅化 ms | 图集上传 ms | 上传 KB | 每字形 µs |
|---|---|---|---|---|---|---|---|---|
| cjk-200x50（12pt@2x，24px） | 0 | 5000 | 86.1 | 13.8 | 50.7 | 21.3 | 2608 | 17.2 |
| cjk-200x50 | 1 | 5000 | 85.7 | 5.2 | 57.8 | 22.3 | 2667 | 17.1 |
| cjk-200x50 | 2 | 5000 | 135.5 | 7.6 | 91.7 | 35.7 | 2648 | 27.1 |
| cjk-200x50 | 3+（已缓存） | 0 | 0.2 | – | – | – | 0 | – |
| cjk-400x120（6pt@2x，12px） | 0 | 15000 | 220.7 | 23.4 | 142.0 | 54.2 | 2144 | 14.7 |
| cjk-400x120 | 1+（已缓存） | 0 | 0.2–0.4 | – | – | – | 0 | – |

补充观测：

- 字形缓存热了之后，5000–24000 个汉字一屏构建只要约 0.2 ms，与 ASCII 同量级。
- 冷字形里，swash 光栅化约 10 µs/字，逐个 `write_texture` 上传约 4–5 µs/字（每次调用都有暂存区开销，应该攒批上传），shaping 约 1–3 µs/字。
- **进程内第一次使用某个字体有额外开销**：每次启动后第一帧光栅化 252–376 个字形，其中 shaping 就要 20–55 ms（约 60–200 µs/字），这是首次解析字体 / 建回退表的成本。
- 测试中途 `CJK_UNIQUE` 还没限制时，曾因 2 万多个字形填满 4096² R8 图集触发过整体清空（约 2.1 万个 24px 汉字）。

### 首帧与内存（`/usr/bin/time -l`，中位数）

| 场景 | 首帧 ms | 新字形 | 彩色字形 | max RSS MB | peak footprint MB |
|---|---|---|---|---|---|
| 截图模式 100x34 | 53–61 | 252 | 15 | – | – |
| full-200x50 | 25.0 | 376 | 0 | 99 | 202 |
| full-400x120 | 30.1 | 376 | 0 | 110 | 257 |
| mixed-200x50 | 80.0 | 1496 | 78 | 108 | 204 |
| mixed-400x120 | 73.4 | 1496 | 78 | 122 | 250 |
| line-400x120（行级） | 27.1 | 376 | 0 | 101 | 248 |
| cjk-200x50 | 89.4 | 15000 | 0 | 128 | 216 |
| cjk-400x120 | 222.5 | 15000 | 0 | 157 | 274 |
| 离屏 200x50（无窗口） | – | – | – | 26 | 148 |
| 离屏 5K 400x120 | – | – | – | 44–141 | 213–326 |

- 启动到首帧约 220–350 ms，包括建窗口、wgpu 初始化、fontdb 扫描 863 个系统字体（热缓存 10–20 ms，冷启动第一次 136 ms）、shader 编译、首帧光栅化。
- 内存里大头是：drawable（2800x1680x4 B ≈ 18.8 MB × 3）、两张图集 32 MB、实例缓冲 3 MB 加暂存区、Metal 驱动、fontdb mmap 的字体页。footprint 比 RSS 高约 100 MB，主要是 GPU / IOSurface 内存。

## 遇到的坑

### wgpu 30 API 变化（与 0.2x 教程对比）

- `surface.get_current_texture()` 返回 `CurrentSurfaceTexture` 枚举，present 改成 **`queue.present(surface_texture)`**，`SurfaceTexture` 上已经没有 `present()` 方法。
- `VertexState::buffers` 的类型是 `&[Option<VertexBufferLayout>]`；`PipelineLayoutDescriptor` 是 `bind_group_layouts: &[Option<&BindGroupLayout>]`、`immediate_size`（原 push constants）；`RenderPipelineDescriptor` 和 `RenderPassDescriptor` 都有 `multiview_mask`；`RenderPassColorAttachment::depth_slice`。
- `SurfaceConfiguration` 新增 `color_space`（`Auto` 即 sRGB）；`RequestAdapterOptions` 多了 `apply_limit_buckets`；`request_adapter` / `request_device` 都返回 `Result`。
- `Buffer::get_mapped_range()` 也返回 `Result`；轮询写法是 `device.poll(PollType::Wait { submission_index: None, timeout: None })`。
- **Occluded 忙等**：wgpu-hal 的 Metal 后端为绕开 issue #8309，会先检查 `NSWindow.occlusionState`，窗口不可见就立刻返回 `Occluded`，不阻塞。如果帧循环不处理，会空转上百万次（实测一次跑了 917 万次）。窗口刚显示的前几帧、被别的窗口完全盖住、切换 Space 时都会出现。正式版收到 Occluded 应该停止渲染，等 occlusion 事件再恢复。原型改成"跳过 + sleep 2 ms + 不计统计"，并把窗口设为置顶、不抢焦点。即便如此，个别运行仍被遮挡，已重跑。
- `PresentMode::Immediate` 在 Metal 上支持（`setDisplaySyncEnabled(false)`），`maximumDrawableCount = desired_maximum_frame_latency + 1`。但窗口模式仍受合成器节奏限制，见上文。

### winit 0.30

- macOS 上 `request_redraw` → `RedrawRequested` 跟随 display cycle，压测只能在 `about_to_wait` 里直接画，并配 `ControlFlow::Poll`。正式版反而应该按需渲染：有 damage 才 `request_redraw`，用 Fifo。
- 窗口要先创建、拿到 `scale_factor` 才能算出 cell 尺寸，所以流程是：先隐藏窗口创建 → 用 `request_inner_size(PhysicalSize)` 设好尺寸 → 再 `set_visible(true)`。启动时会收到一次 1600x1200 的 Resized（默认尺寸），随后才是目标尺寸，需要重配 surface。

### 字体回退（最大的坑）

1. **PingFang 渲染不了**。macOS 27 的 PingFang（`PingFangUI.ttc`）只在 `/System/Library/PrivateFrameworks/FontServices.framework/.../Reserved/` 下，fontdb 扫不到。即便手动 `load_font_file`，它的轮廓表是 Apple 新的 **`hvgl`**（没有 glyf/CFF），swash 光栅化出来是空白：截图里正常字重的汉字全部消失，只剩粗体、斜体那些走了别的回退的字。cosmic-text 默认的 macOS 回退表里汉字写死了 "PingFang SC"，所以默认会落到 Arial Unicode MS。
2. **cosmic-text 脚本回退要求字重完全一致**（`font_weight_diff == 0`）。Hiragino Sans GB 只有 W3(300) / W6(600)，按 400 请求永远匹配不上。结果汉字在 Hiragino Sans（日文字形，缺简体字）和 Songti SC（宋体）之间混排：截图里"宽、该、渐、变、实"等字变成了宋体。
3. 解决办法：自定义 `Fallback`（把 PingFang 列入禁用；汉字 → Hiragino Sans GB），并且对 Han / Bopomofo 文字直接用 `Family::Name("Hiragino Sans GB")` 加 `Weight(300/600)` 去 shaping。环境变量 `PROTO_DEFAULT_FALLBACK=1` / `PROTO_LOAD_PINGFANG=1` 可以复现上面两个问题。
4. 基线：fallback 字体的 ascent 各不相同，必须统一用主字体基线（见架构）。

### emoji

Apple Color Emoji 是 sbix 位图，swash 按 BestFit 取档后比 cell 小一圈。原型检测到彩色字形后按比例放大字号重新光栅化。swash 输出的 RGBA 是直通 alpha，shader 里要先预乘。ZWJ 序列、VS16、肤色修饰目前不支持（每格只存一个 `char`）。

### HiDPI

用物理像素 + 整数 cell 尺寸之后，2x 下字形清晰、quad 对齐像素。`ScaleFactorChanged` 的处理写了（重算度量 + 清空图集），但没在多显示器上实测。

### 其他

- cosmic-text 的 `SwashCache::get_image` 会在 CPU 侧永久缓存位图（大字符集下浪费内存），改用 `get_image_uncached`，位图只保留在 GPU 图集。
- swash 默认开 hinting（macOS 原生不 hint），字形与 CoreText 略有差异。

## 渲染质量问题（当前原型）

- **没有 CoreText 那样的字形渲染**：只有灰度抗锯齿，开了 hinting，没有 macOS 的 font smoothing / stem darkening，观感比 Terminal.app / Ghostty 略细。
- **中文字体只能用 Hiragino Sans GB**，系统默认的 PingFang 用不了，与用户在其他 macOS 应用里看到的中文字形不一致。
- **中文斜体是倾斜合成的**；粗体依赖 W6 字重，没有的字体就没有粗体（没做合成加粗）。
- **emoji** 只支持单码点；放大重光栅化会额外占用彩色图集。
- **框线和块元素**直接用字体字形，Menlo 下效果不错，但换字体或行高大于字体高度时会断线。Alacritty / Ghostty 都是程序化绘制 box drawing、powerline 等字符，Sotty 也应该这样做。
- 图集满了就整体清空，会导致一帧全量重光栅化（实测约 86 ms 以上的卡顿）。
- 宽字符跨到最后一列、行尾截断、组合字符（如 e + ◌́）都没处理。

## 能否直接作为 Sotty 正式渲染层的基础

**渲染管线可以直接用，字体部分要重做。**

可以沿用的：

- 实例化 quad、双图集、单 pipeline、单 draw call 的结构，以及**固定槽位 + 行级 damage** 的实例缓冲布局（CPU 构建在最坏情况下也 < 1 ms，打字场景 < 0.02 ms）。
- 主字体基线 + 宽字符居中 + emoji 缩放的定位规则。
- `alacritty_terminal::Term → Grid` 的适配方式（转换 0.008 ms / 100x34），可以直接迁到 `sotty-term` 与 `sotty-render` 之间。

需要换掉或补强的：

- **字体发现与回退**：macOS 上建议用 CoreText（`CTFontCreateForString` / cascade list）来选字体和回退，光栅化也可考虑走 CoreText（能直接拿到 PingFang 和原生观感，Ghostty 就是这么做的）。cosmic-text 可以留着做跨平台路径或 ligature shaping。
- 帧调度：Fifo 加按需渲染、处理 Occluded 和后台暂停，不要用 Poll 循环。

## 还缺什么

| 类别 | 缺项 |
|---|---|
| 正确性 | 光标（块 / 竖线 / 下划线、闪烁、IME 预编辑区）、选区高亮、下划线 / 双下划线 / 波浪线 / 点线 / 删除线（alacritty 的 Flags 已有，只差画 quad）、超链接下划线、反显选区配色、Dim / Bold-is-bright 策略、Hidden、宽字符在行尾的 leading spacer、组合字符和 ZWJ emoji（需要存 grapheme cluster）、RTL |
| 字体 | CoreText 回退、ligature（需要按行 run shaping，而不是按单字符；会和"一格一字形"的缓存模型冲突，要设计 run 级缓存）、程序化 box drawing / powerline / 盲文、合成粗体、字体大小热切换、用户配置的回退链 |
| 性能 | 冷字形异步光栅化 / 分帧摊销、图集批量上传（攒到一个暂存 buffer 再一次拷贝）、图集多页 + LRU 淘汰（替代整体清空）、实例压缩（32 B → 约 12–16 B：用 cell 坐标替代 f32 位置，前景/背景分开）、滚动时整块平移（scroll region 复用实例，不用重建所有行）、更细的 damage（列区间） |
| 平台 | 多显示器 / scale factor 切换实测、窗口 resize 时网格重排、透明背景与毛玻璃、HDR / P3 色彩空间、ProMotion 下按内容变化调整刷新率 |
| AI native 相关 | 非网格内容（内嵌块、图片 / Kitty graphics、富文本卡片）需要第二套 pipeline 或图层系统，并与网格共享 damage / 合成 |

## 复现

```bash
cd experiments/render-proto
./run.sh              # 构建 + 截图 + 全部压测（每次几秒，窗口自动退出）
./run.sh show         # 只截图 -> screenshot.png / screenshot-window.png
REPS=3 SECS=4 ./run.sh bench
python3 summarize.py  # 汇总表
# 单项示例
./target/release/render-proto bench --cols 400 --rows 120 --font-size 10 --mode full --offscreen 4800x2880
./target/release/render-proto bench --cols 200 --rows 50 --mode line --no-damage --present fifo
```
