# sotty-render 模块设计草案

> **winit 前端已退休**（2026-10-23）：sotty-app、sotty-platform、sotty-settings-ui 已经删掉，macOS 上只有 Swift 外壳（`docs/design/macos-shell.md`）。下文提到 sotty-app、`cargo run -p sotty-app` 的地方是历史记录，手动验证改用 `scripts/macos-dev.sh` 构建的 Sotty.app。

> 作者：sotty-31（开发人员 2）· 2026-10-20 · 状态：草案，待 orchestrator 审
> 依据：`docs/research/render-proto.md`（以下简称"原型报告"）、`experiments/render-proto/src/`、`docs/research/agent-cli-integration.md` §6、Ghostty 源码（`experiments/.tools/ghostty`，MIT）
> 标注约定：【实测】= 原型实测数据；【事实】= 有一手来源（源码、官方文档）；【推断】= 设计判断，没验证；【待验证】= 动手前要先做小实验确认

## 0. 范围与前提

- sotty-render 负责：从内核快照到屏幕像素。包括字体发现、回退、光栅化、图集、网格实例构建、光标、选区、下划线、IME 预编辑的绘制、surface 和帧调度。
- 不负责：VT 解析、选区的语义（选词、选行）、键鼠输入、窗口和 tab 管理。
- 已定：内核走自研 sotty-vt，联调初期接 alacritty_terminal。sotty-render **只依赖接口 crate 里的快照类型**，不直接依赖任何内核。
- 未定：UI 统一自绘还是平台原生。sotty-render **不依赖 winit**，只接受 `raw-window-handle` 句柄（见 §7），两种方案都能接。

## 1. 模块划分

```
crates/sotty-render/src/
├── lib.rs              对外 API 的重新导出
├── renderer.rs         对 app 的入口：Renderer、Frame、surface（configure、acquire 重试、Occluded / Timeout）、
│                       离屏渲染和读回、next_wakeup、设备丢失时跳帧（§7）
├── gpu/
│   ├── mod.rs          GpuContext（实例、设备、队列，多窗口共享）、错误策略和 GpuHealth（§7.2）
│   └── layer.rs        CAMetalLayer：contentsGravity、colorspace、改尺寸时同步上屏（§7.2）
├── font/
│   ├── mod.rs          FontBackend trait、Style、RasterOutput
│   ├── metrics.rs      CellMetrics（cell 尺寸、基线、下划线和删除线位置）
│   ├── coretext.rs     macOS 后端：字体发现、回退、光栅化。目前唯一的后端，见 §3.5
│   ├── constraint.rs   Nerd Font 图标缩放、对齐到 1 格或 2 格（移植自 Ghostty）
│   └── ui_text.rs      UI 文字（比例字体，CTLine 排版，§7.4）
├── sprite/             程序化字形（§5.4、§5.7），框线、块元素、盲文、powerline、下划线移植自 Ghostty
│   ├── mod.rs          码点 → 是否走 sprite
│   ├── canvas.rs       带余量的 coverage 画布，曲线和斜线用 tiny-skia 抗锯齿
│   ├── box_drawing.rs  U+2500–257F
│   ├── block.rs        U+2580–259F
│   ├── braille.rs      U+2800–28FF
│   ├── powerline.rs    U+E0B0–E0BF
│   └── underline.rs    下划线五种样式
├── atlas/
│   ├── mod.rs          多页图集（texture array），按页 LRU 淘汰（§4.3）
│   └── upload.rs       字形上传攒批（共用暂存图 → staging buffer → copy_buffer_to_texture）
├── glyph/
│   ├── mod.rs          GlyphKey → 图集位置，同步预算、ASCII 预热（§4）
│   └── worker.rs       异步光栅化线程池
├── grid/
│   ├── mod.rs          PaneView：快照 → 实例、脏行、行槽环形映射、颜色解析、光标、选区、闪烁（§5）
│   ├── preedit.rs      IME 预编辑覆盖（§5.8）
│   └── shader.wgsl
├── image/              内嵌图片（kitty graphics，§5.9）：解码线程、纹理缓存、shader
├── theme/              主题：颜色、对比度，主题文件（TOML）解析（§7.5）
└── ui/                 UI 图层：UiList → 实例、shader（§7.4）
examples/render-bench.rs  离屏压测，口径和原型一致（§8）；bench/run.sh 交错跑，结果在 bench/results/
examples/window.rs        真实窗口的冒烟测试（手动跑）
```

### 1.1 从 render-proto 移植什么

| 原型文件 | 去向 | 改动 |
|---|---|---|
| `renderer.rs` 中的 `Gpu` | `gpu/mod.rs` | 基本照搬；`expect` 改成 `Result` |
| `renderer.rs` 中的 `Renderer`（pipeline、encode） | `renderer.rs` | 实例从 32 B 压到 20 B；图集改成 texture array；实例缓冲从两段扩成四段（§5.1） |
| `renderer.rs` 中的 `prepare` / `build_row` | `grid/mod.rs` | 加行槽环形映射；颜色解析从适配层挪到渲染端 |
| `renderer.rs` 中的 `Offscreen` | `renderer.rs`（`new_offscreen`、`read_offscreen`） | 照搬 |
| `shader.wgsl` | `grid/shader.wgsl` | 采样 texture array；彩色字形改为图集里已经预乘（§3.4）；加行槽映射 |
| `glyph.rs` 中的 cosmic-text / swash 部分 | 不移植 | macOS 用 CoreText（§3）；非 macOS 后端以后再定（§3.5） |
| `glyph.rs` 中的图集和缓存 | `atlas/`、`glyph/mod.rs` | 整体清空改为按页淘汰；逐个 `write_texture` 改成攒批 |
| `glyph.rs` 中的 `compute_metrics` | `font/metrics.rs` | 补下划线、删除线、框线粗细的度量 |
| `grid.rs` | 不移植 | 被接口 crate 的快照类型取代；随机内容生成器移到 `examples/render-bench.rs` |
| `term.rs` 的 `resolve` / `indexed` | `theme/mod.rs` | 颜色解析归渲染端 |
| `term.rs` 的 `term_to_grid` | alacritty 适配层（归属见 §6.6） | 输出改成接口 crate 的快照，不再解析颜色 |
| `term.rs` 的 `showcase_ansi` | 测试夹具 | 加上下划线样式、ZWJ emoji、组合字符 |
| `main.rs` 的 bench / show | `examples/render-bench.rs` 和 `run.sh` | 测量口径不变，保证新旧数字可比 |

确定沿用的设计【实测支撑】：实例化 quad、单 pipeline、按实例顺序保证背景先于前景、固定槽位 + 行级 damage、主字体基线、宽字符在两格内居中、物理像素整数 cell、非 sRGB surface 在 sRGB 空间混合。

## 2. 字体后端抽象

```rust
/// 字体后端。resolve 在渲染线程调用；rasterize 会在 worker 线程调用，所以要求 Send + Sync。
pub trait FontBackend: Send + Sync {
    /// 按 pt 和 scale factor 计算 cell 度量。scale 或字号变化时重新调用。
    fn metrics(&self, size: FontSize) -> CellMetrics;
    /// 为一个 grapheme cluster 选字体（含回退）。结果按 (cluster, style) 缓存，所以可以慢一点。
    fn resolve(&self, text: &str, style: Style) -> Resolved;
    /// 把一个 cluster 光栅化成位图。只读，不碰 GPU。
    fn rasterize(&self, req: &RasterRequest) -> RasterOutput;
}

pub struct Resolved { pub face: FaceId, pub synthetic: Synthetic /* bold / italic 合成 */, pub is_color: bool }

pub struct RasterRequest {
    pub key: GlyphKey,
    pub text: Box<str>,          // 整个 cluster，ASCII 时是单字符
    pub face: FaceId,
    pub synthetic: Synthetic,
    pub span: u8,                // 占 1 格还是 2 格
    pub metrics: CellMetrics,    // 用于定位：基线、cell 宽高
}

pub struct RasterOutput {
    pub key: GlyphKey,
    pub kind: GlyphKind,         // Mask(R8) | Color(RGBA8，已预乘)
    pub width: u16, pub height: u16,
    pub offset: [i16; 2],        // 相对 cell 左上角，已经包含居中和缩放
    pub pixels: Vec<u8>,
}

pub struct CellMetrics {
    pub cell_w: u16, pub cell_h: u16,
    pub baseline: u16,           // 距 cell 顶部
    pub underline_pos: u16, pub underline_thickness: u16,
    pub strike_pos: u16, pub strike_thickness: u16,
    pub box_thickness: u16,      // 框线细线粗细，粗线 = 2 倍
    pub font_px: f32,
}
```

关键约定：**一个 cluster 光栅化成一张位图**。组合字符（e + ◌́）、ZWJ emoji（👨‍👩‍👧）、VS16 都在后端里一次排版画完，渲染端只看到"一个 cell（或两格）一个字形"。这样 GlyphKey 和"一格一字形"的缓存模型不用变。连字（ligature）要按行做 run 级 shaping，和这个模型冲突，第一版不做，§9 列为后续。

## 3. macOS：CoreText 接入

### 3.1 依赖

- 用 `objc2-core-text` / `objc2-core-graphics` / `objc2-core-foundation`，均为 0.3.2（objc2 系列）。【实测】§3.6 用到的 API 都有绑定：`CTFontCreateForStringWithLanguage`、`CopyWithSymbolicTraits`、`DrawGlyphs`、`CTLine`、`CGBitmapContextCreate`、smoothing 开关等。
- 只在 `cfg(target_os = "macos")` 下依赖。原来列着的 `cosmic-text` 依赖代码里一直没用，2026-10-20 删掉了（连带 swash、fontdb、harfrust 等 22 个包），也没有 `font-cosmic` feature。

### 3.2 字体发现与主字体

- 主字体：配置的 family 名，用 `CTFontCreateWithName`。默认 Menlo（原型已验证）。【待验证】是否可以用 `kCTFontUIFontUserFixedPitch` 或系统等宽字体（SF Mono）作为默认值。
- `font.family` 写的不是族名时（探针 `font::coretext::tests::probe_font_names`，`cargo test -p sotty-render --lib probe_font_names -- --ignored --nocapture`）。【实测】2026-10-20，macOS 27.0，本机装了 Maple Mono NF CN 全部字重：
  - `CTFontCreateWithName` 认族名、全名、PostScript 名，不分大小写：`Menlo`、`menlo`、`Menlo Regular`、`Menlo-Regular`、`Maple Mono NF CN`、`MapleMono-NF-CN-Regular` 都找到对应的字体。
  - 带字重的全名、PostScript 名找到的就是那个字重：`Maple Mono NF CN Medium`、`MapleMono-NF-CN-Medium` → Medium；`Maple Mono NF CN Bold`、`Menlo-Bold` → Bold。
  - 找不到时 CoreText **静默返回 Helvetica**：带字号（iTerm2 的写法 `Maple Mono NF CN Medium 13`）、族名的前缀（`Maple Mono`）、本地化的族名（`苹方-简`）、只装在 Terminal.app 里的 `SF Mono`、不存在的名字都是这样。`load_font` 比对返回字体的族名、PostScript 名、全名、显示名，都对不上就当成没找到：主字体改用 Menlo，名字进 `missing_fonts`，由 app 提示（sotty-22 做的字体问题提示），不会静默换成 Helvetica。
  - 描述符匹配：`kCTFontFamilyNameAttribute` 只认族名（Menlo 4 个、Maple 16 个），全名和 PostScript 名都是 0 个；但 Maple 的 Medium 这类非常规/粗体/斜体的字重自带一个旧式族名，所以 `Maple Mono NF CN Medium` 按族名能匹配到 2 个（Medium、MediumItalic）。`kCTFontNameAttribute` 族名、全名、PostScript 名都认（族名时返回整个族）。渲染器只用 `CTFontCreateWithName` 加上面的比对。
  - 四种样式按主字体取（下一条）：主字体是 Medium 时，常规 Medium、粗体 Bold、斜体 MediumItalic、粗斜 BoldItalic，正好是"把 Medium 当常规字重、更粗的当粗体"；主字体本身就是 Bold 时，向族里要粗体拿回来的还是 Bold，粗体字和普通字看不出区别，所以这种情况合成加粗（下一条）。
- 粗体、斜体：`CTFontCreateCopyWithSymbolicTraits`。返回空时合成：
  - 粗体：`kCGTextFillStroke`，描边宽度 `max(字号像素 / 24, 1)` 像素（`raster_mask`）。13pt@2x 约 1.08 px，24pt@2x 2 px。【事实，读源码】Ghostty 765ea37 `font/face/coretext.zig` 的 `syntheticBold` 用 `max(字号点数 / 14, 1)`；【推断】它的绘制坐标是像素，13pt@2x 约 0.93 → 1 px，24pt@2x 约 1.71 px，和我们差不多。系数沿用原来的 1/24，没有为这次改动重新调。
  - 主字体本身已经带粗体位（font.family 写成 "… Bold"、"… SemiBold" 等）时，粗体、粗斜体在主字体（粗斜体是它的斜体字重）上合成加粗，常规、斜体不合成（`Face::styled`）。判断用 `CTFontGetSymbolicTraits` 的粗体位，不用 weight ≥ Bold：【实测】Maple Mono NF CN 的 SemiBold（weight 0.3）、PingFangSC-Semibold 也带粗体位，向族里要粗体拿回的还是它自己，按 weight 判断会漏掉；Medium（0.2）不带粗体位，要粗体能拿到真 Bold。这条规则也用在回退字体上（回退字体同样经过 `Face::styled`）：【复查员实测】主字体是 HelveticaNeue-Medium 时，泰文、阿拉伯文和 → 的回退字体本身就是 Bold，这些字的粗体会在 Bold 上再合成，在预期内。测试：`bold_primary_still_gets_a_heavier_bold`（Menlo-Bold 的粗体墨迹比常规多，PingFangSC-Semibold 的粗体合成）、`regular_and_medium_primaries_use_the_real_bold`（Menlo、HelveticaNeue-Medium 四种样式取真字重、不合成）。
  - 斜体：文本矩阵加约 12° 的错切。
- 度量：`CTFontGetAscent` / `GetDescent` / `GetLeading` 和 `CTFontGetUnderlinePosition` / `GetUnderlineThickness`；cell 宽用 `M` 的 advance 取整，口径与原型一致。
- 行高：`FontConfig::cell_height`（`[font] cell_height`），浮点倍数，乘在上面算出的自然行高上，0.8–2.0，默认 1.0。导入 Otty 的 `adjust-cell-height = "15%"` 时换成 1.15。格子按倍数加高或压低，基线、下划线、删除线一起挪半个差值，字形在格子里垂直居中；框线、块元素、powerline 本来就按 `cell_h` 画，跟着新高度走，上下行接得上（`tests/it/cell_height.rs`）。设成小于 1（最低 0.8）时，重音符号和降部会伸进相邻的行，这是预期行为：字形按自然大小画，不裁剪也不缩小。

### 3.3 回退

- 用 `CTFontCreateForStringWithLanguage(primary, cluster, range, language)`。language 取用户首选语言（例如 `zh-Hans`）。
  - 汉字统一码会按语言选对字形，解决原型里"汉字混进日文字形和宋体"的问题。
  - 【事实】CoreText 能读 `hvgl` 轮廓，PingFang 可以正常使用（系统里其他 app 都在用）；回退结果和用户在 macOS 其他应用里看到的一致。
- 用户自定义回退链：`FontConfig::fallback`（配置文件 `[font] fallback`）。
  - 网格：选字顺序是主字体 → 回退列表（按顺序，用 `CTFontGetGlyphsForCharacters` 判断，【实测】每个字体每次约 0.2 µs，release）→ 系统 cascade。下面的按段缓存只放 cascade 的结果，否则会盖过列表顺序。
  - UI 文字（CTLine）：把列表的 descriptor 放在系统默认 cascade（`CTFontCopyDefaultCascadeListForLanguages`）前面，设为基础字体的 `kCTFontCascadeListAttribute`。
  - 【实测】系统 cascade 不会去找用户装的字体：Menlo 缺 Nerd Font 图标时，即使装了 Maple Mono NF CN，U+F07C 也落到 LastResort（带问号的方块），U+E0A0 落到 STIX Two Math（画出错字）。所以私用区码点（U+E000–F8FF、U+F0000 以上）在网格里只在主字体和回退列表里找，找不到就画 LastResort 的缺字方框，不交给 cascade。UI 文字的 CTLine 对私用区本来就给 LastResort（实测），不用另做处理。
  - 字体名可以写族名、PostScript 名或全名。写带字重的全名（例如 "Maple Mono NF CN Medium"，从 Otty 迁移过来的配置就是这样）时用那个字重，【实测】CoreText 按全名建字体时返回的就是那个字重。
  - 主字体或列表里的字体装不上时：主字体改用 Menlo，列表里的跳过；都记 warn，名字由 `Renderer::missing_fonts()` 交给 app 显示。CoreText 找不到字体时会静默换成 Helvetica，所以要核对返回字体的族名、PostScript 名、全名和显示名。
  - 列表最多用前 16 项，超出记 warn。
  - 粗体、斜体：先取字体族里的字重变体；变体没有这个字（例如 Heiti SC 的粗体比常规少一些字）时，在常规字体上合成，不能画 .notdef。主字体、回退列表、cascade 三条路都这样。【实测】修之前，不配回退列表时 U+2000–9FFF 里有 696 个（字, 样式）组合选到的字体没有这个字。
  - 换字体配置用 `Renderer::set_font(FontConfig)`（配置热重载），网格和 UI 文字一起换；网格尺寸由 app 按自己的布局用 `grid_size_for` 重新算。
  - Nerd Font 自动探测（用户选的方案 a，不打包；theming.md §10.7、§10.10）：私用区码点在主字体和回退列表里都没有时，从已安装的字体里找名字像 Nerd Font 的字体族（含 "Nerd Font"，或者有 NF / NFM / NFP 这个词，例如 Maple Mono NF CN），按 Symbols Nerd Font Mono → Symbols Nerd Font → 等宽版 → 其余排序，最多加载 4 个，结果缓存。顺序是主字体 → 回退列表 → 探测到的 Nerd Font → 缺字方框，私用区仍然不交给系统 cascade。
    - 系统里没有 Nerd Font 时画缺字方框，`Renderer::nerd_font_missing()` 变成 true，由 app 提示一次 "Install a Nerd Font or set font.fallback"。装了 Nerd Font、只是它也没有这个字时不提示。变成 true 之后不会复位，要等下一次重建字体（`set_font`、改字号、换 scale）；所以 app 用户装上 Nerd Font 后，要换一次字体配置或重启才会消失。
    - 【实测，release】枚举已安装的字体族（本机 207 个）再加载字体要 10–15 ms，放在渲染线程上会卡一帧。所以建字体时就在后台线程（sotty-font-scan）探测并加载好，渲染线程第一次遇到私用区码点时只取结果，约 80 µs。
    - 如果第一次遇到私用区码点时后台还没扫完（建字体后十几毫秒以内），渲染线程会持着字体状态锁等它扫完，最多约 15 ms，只发生一次。【决定，sotty-31】没有改成"先画缺字方框、扫完再重画"：字形缓存会记住方框，扫完还得专门让这些字失效重画；而扫描在建字体时就开始了，实际遇到第一个图标时通常早已扫完。
    - 族名有进程级缓存（2026-10-25，`font/coretext.rs` 的 `nerd_families`）：每建一次字体后端（新窗口、拖 tab 的缩略图、`set_font`）都要经 fontd 枚举一遍已安装的字体族，不值。命中缓存时后台线程只加载字体。【实测，release，SOTTY_LOCK_ALL，3 轮，每轮 30 次，下面是各轮 p50】建好字体马上查 U+F07C（拖出来的新窗口第一帧、缩略图里就有图标时是这样）：等待 7.6–7.8 ms → 0.55–0.57 ms，进程 CPU 1.6–1.7 → 0.34–0.36 ms。进程里第一次没有缓存，照旧约 11 ms。fontd 那边省了多少没量。
    - 缓存什么时候作废：CoreText 发了字体变更通知（`kCTFontManagerRegisteredFontsChangedNotification`），或者 `~/Library/Fonts`、`/Library/Fonts` 的修改时间变了，下次就重扫。所以运行中装上的 Nerd Font，新开的窗口照样找得到；已经开着的窗口不变，和以前一样。【实测】别的进程注册、注销字体时会收到通知，通知送在主线程的 run loop 上，在哪个线程登记都一样。拷进 `~/Library/Fonts` 这种装法会不会发通知【未查】，靠目录的修改时间兜住。目录改过不到 10 s 时扫到的结果不缓存（fontd 可能还没收录新字体，【推断】，sotty-10 复查提出）：不这样的话，拷字体进去、fontd 收录之前又开了一个窗口，就会带着新的修改时间存下不含新字体的结果，之后新开的窗口都找不到它。fontd 收录要多久【未查】，10 s 是留的余量。
    - 手动验证（交给用户）：
      1. Sotty 开着，配置里的主字体和回退列表都不是 Nerd Font（默认的 Menlo 就行）。先开一个窗口，跑 `printf '\uf07c\n'`，看到的应该是缺字方框；
      2. 用 Font Book 装一个没装过的 Nerd Font（例如 Symbols Nerd Font Mono），装好后 ⌘N 新开一个窗口，再跑一次：显示文件夹图标。之前开着的那个窗口照旧是方框，这是预期行为；
      3. 在 Font Book 里删掉它，再拿同一个字体文件换一种装法：在 Finder 里直接拷进 `~/Library/Fonts`。拷完马上 ⌘N 新开一个窗口跑一次，等 15 秒再开一个窗口跑一次。记下两次各显示了什么；15 秒后那次应该显示图标；
      4. 验证完删掉这个字体。
  - Nerd Font 图标宽度约束（`font/constraint.rs`，移植 Ghostty `Glyph.zig` 的 `RenderOptions.Constraint`，MIT）：非 Mono 版的图标比一格宽【实测：Maple Mono NF CN 抽 10 个图标全部超出，格宽 16 px 时最宽 31 px】。私用区码点（不含程序化的 powerline）的单格字符，后一格空着（空格、U+2002、空格子）、而且前一格不是图标时按 2 格请求字形，否则 1 格（规则移植 Ghostty `renderer/cell.zig` 的 `constraintWidth`；前一格是 powerline、框线这类图形元素不算图标）。前一格的规则让连着的几个图标宽度一致：复查员实测没有这条时 "II " 第一个图标占 0..14、第二个占 14..34；光栅化时按统一的图标约束（放不下就缩小、不满一格就放大到一格，水平按第一格居中、竖直居中）缩放、对齐。
    - 只移植了算法，没有移植 Ghostty 按码点生成的约束表：那张表是构建时从 Nerd Fonts 的 font-patcher 脚本（要下载后 eval）和 Symbols Nerd Font（OFL）量出来的。所有图标统一用一条约束，和 font-patcher 对大多数图标集的设置一致；个别本该拉伸贴边的图标（例如 powerline extra 的火焰）会按普通图标处理。
- 缓存两级：
  1. `(cluster 首码点的 script, style) → FaceId`：粗粒度命中，避免每个汉字都调一次 CoreText。
  2. `(GlyphKey) → Resolved`：精确结果。首码点命中 1 级缓存后，要用 `CTFontGetGlyphsForCharacters` 确认这个字体真有这个字，没有再走完整回退。
- 回退字体字号：和主字体同字号，不做归一。测量和几种归一方法的对比见 `docs/research/cjk-fallback-size.md`；2026-10-21 用户定了不改，以后有人反馈再加 `[font] fallback_scale` 配置项。
- 字形水平方向在 span 内居中，竖直方向共用主字体基线，沿用原型规则。

### 3.4 光栅化

- 单色：`CGBitmapContextCreate`，不传色彩空间，用 `kCGImageAlphaOnly`，8 bit。得到 R8 coverage，直接进 mask 图集。
- 彩色（字体带 `kCTFontTraitColorGlyphs`，例如 Apple Color Emoji）：用 DeviceRGB 预乘 alpha 的上下文。**直接按目标尺寸光栅化**（字号按 2 格 × 1 行反算），不像原型那样先画再放大重画。CoreText 输出已经预乘，所以 shader 不再预乘。以后加别的后端，要在上传前把彩色字形预乘好，图集里的格式保持统一。
- 绘制：
  - ASCII 和单码点：`CTFontGetGlyphsForCharacters` + `CTFontDrawGlyphs`。
  - 多码点 cluster：建 `CTLine` 再用 `CTLineDraw`，由 CoreText 负责 shaping。
- 位图尺寸：`CTFontGetBoundingRectsForGlyphs`（或 `CTLineGetImageBounds`）四周各加 1 px 余量，避免抗锯齿边缘被截掉。
- font smoothing（stem darkening）：在 alpha-only 上下文里**生效**（实验 B）。做成配置项 `[font] thicken`，默认关，与原型观感可比；打开后笔画明显变粗，接近 Terminal.app 开启"平滑字体"时的效果。
- 线程：CTFont 在 worker 之间**共享同一个对象**，用一个 `unsafe impl Send + Sync` 的 newtype 包起来，依据见实验 C。`CTLine` 是 layout 对象，只在单个线程内创建和使用。CGContext 每个线程各一个，重复使用。

### 3.6 小实验结论（2026-10-20，M5，macOS 27，release 构建）

代码在 scratchpad，没有进仓库；要复现的话，我可以把它整理成 `crates/sotty-render/examples/coretext_probe.rs`。

**A. 回退选字和 PingFang**
- 【实测】用 `CTFontCreateForStringWithLanguage` 给 Menlo 选回退字体，结果如下：

  | 字符 | 语言 | 选中的字体 |
  |---|---|---|
  | 中、宽 | zh-Hans | PingFangSC-Regular |
  | 中 | 不传语言 | PingFangSC-Regular |
  | 中 | ja | HiraginoSans-W3 |
  | 該 | zh-Hant | PingFangTC-Regular |
  | あ | — | HiraginoSans-W3 |
  | 한 | — | AppleSDGothicNeo-Regular |
  | ⣿ | — | AppleBraille |
  | 😀 | — | AppleColorEmoji，带 `TraitColorGlyphs` |
  | `┌` | — | Menlo 自带 |

  说明 language 参数确实决定了汉字统一码的字形，必须传用户的首选语言。
- 【实测】PingFang 在 alpha-only 上下文里光栅化**正常**：28 px 下「中」27x31，非零像素 272，没有原型里 swash 的空白问题。
- 【实测】样式：
  - PingFang 粗体 → `PingFangSC-Semibold`；PingFang **没有斜体**，所以中文斜体要合成（§3.2）。
  - Menlo 粗体 → `Menlo-Bold`。
- 【实测】powerline 码点 U+E0B0 回退到 `LastResort`，也就是系统没有字体能画。这证实了 §5.4 必须程序化绘制。
- 【实测】ZWJ 家庭 emoji 用 `CTFontGetGlyphsForCharacters` 会得到 8 个独立字形，所以多码点 cluster 必须走 `CTLine`（§3.4 已按此设计）。
- 【实测】回退调用的开销：每种文字第一次 6–11 ms（建 cascade），之后 7 µs–1 ms。所以 §3.3 的"按 script 缓存"是必要的。启动时可以在后台线程先对常用的几种文字各调一次，把这部分预热掉。

**B. font smoothing**
- 【实测】`CGContextSetAllowsFontSmoothing` + `SetShouldSmoothFonts` 在 alpha-only 上下文里有效：coverage 总和增加 Menlo「M」+28.6%、「a」+31.2%、PingFang「中」+27.5%。
- 【实测】alpha-only 上下文和"灰度上下文白字黑底"的结果逐字节相同，所以直接用 alpha-only，不需要绕。

**C. 多线程**
- 【事实】Apple 文档：Core Text 的各个函数都是线程安全的；字体对象（CTFont、CTFontDescriptor 及相关对象）可以被多个操作、队列或线程同时使用；layout 对象（CTTypesetter、CTFramesetter、CTRun、CTLine、CTFrame）应该限制在单个线程里。来源见 [Core Text Overview](https://developer.apple.com/library/mac/documentation/StringsTextFonts/Conceptual/CoreText_Programming/Overview/Overview.html)。
- 【事实】objc2-core-text 0.3.2 **没有**给 CTFont 实现 Send/Sync。源码 `thread_safety.rs` 里有一个测试专门断言这一点：toll-free bridged 类型一律保守处理。所以要自己包一层 newtype，并在注释里引用 Apple 的说法。
- 【实测】多个线程共享同一个 CTFont 并发光栅化，每组 3000 个冷汉字（PingFang 28 px）：

  | 线程数 | 墙钟时间 | 摊到每字 |
  |---|---|---|
  | 1 | 105 ms / 120 ms（两轮） | 35–40 µs |
  | 2 | 61 ms | 20.4 µs |
  | 4 | 53 ms | 17.5 µs |
  | 6 | 55 ms | 18.4 µs |

  - 与单线程结果逐字节核对，0 个不一致，也没有崩溃。
  - 同一批字再画一遍（CoreText 内部已经缓存了轮廓）每字约 8 µs。
- 【推断】2 线程之后基本不再加速，可能是 CoreText 内部的锁或者轮廓解码的共享缓存在争用。**worker 默认 2 个**，超过 4 个没有意义。
- 【实测】**冷字形比原型贵**：CoreText 冷光栅化一个 PingFang 汉字 35–40 µs，原型 swash 画 Hiragino 是约 10 µs，加上 shaping 也只有 15–17 µs。这是换来正确字体和原生观感的代价。对设计的影响：
  - 同步预算 1 ms 大约能画 25 个冷汉字。打字、零星新字仍然在当帧画出。
  - 一屏 5000 个新汉字，2 个 worker 约 100 ms 画完，期间显示占位。§8 第 6、7 项的目标已按这个数字调整。

### 3.5 非 macOS

- 现状：只有 CoreText 后端，非 macOS 平台还没有字体后端。
- 以后做时实现同一个 `FontBackend` trait 再选型：Linux 可以考虑原型用过的 cosmic-text + swash（fontdb / fontconfig 回退，不写死 macOS 字体名），Windows 考虑 DirectWrite。
- 新后端要通过和 CoreText 同一套截图测试（§8）。

## 4. 字形缓存与异步光栅化

### 4.1 缓存

```rust
pub struct GlyphKey { pub text: TextId /* char 或 intern 后的 cluster id */, pub style: StyleBits /* bold | italic */, pub span: u8 }

enum Slot {
    Ready(AtlasEntry),     // page, uv, size, offset, kind
    Pending,               // 已投递给 worker
    Empty,                 // 没有可见像素（空格等）
}
```

- ASCII × 4 种样式用数组直接命中（原型做法）。其余用 FxHashMap。
- 启动和换字体、换 scale 时（`Renderer::new`、`reload_fonts`），**同步预热**可打印 ASCII（`!`–`~`，94 个）× 4 种样式（`Glyphs::warm_ascii`），不占帧预算，结果在下一帧上传。不预热的话 1 ms 的同步预算对 ASCII 也生效，第一帧可能整屏的字都没画上（复查员实测）。非 ASCII 不预热，仍走预算和 worker：【推断】按 §3.6 C 实测的单字 35–40 µs 算，一屏 5000 个汉字同步画要 175–200 ms。
  - 【实测】2026-10-20，release，负载 12，Menlo 12pt，3 次：启动时（2x，含字体第一次使用）6.9–9.2 ms，换到 1x 时 2.9–4.3 ms。另测过只选字加光栅化（不进图集）：Menlo 13pt 一种样式 0.75–1.2 ms。
  - 测试 `tests/it/scale.rs` 的 `ascii_is_ready_on_the_first_frame_after_startup_and_scale_change`：同步预算设成 0，启动和换 scale 以后的第一帧 4 种样式的 ASCII 都没有 Pending。去掉任一处预热或只预热一种样式，测试都失败。【实测】原型首帧 376 个字形，加上首次建回退表约 25 ms；CoreText 下的数字要重测。

### 4.2 流程：同步预算 + 异步溢出

每帧构建脏行时遇到未命中：

1. **同步预算**：本帧累计光栅化时间在 1 ms 以内，就在渲染线程里直接光栅化并上传。【实测】CoreText 冷光栅化一个汉字 35–40 µs（§3.6 C），1 ms 约 25 个，所以打字、零星新字都在同一帧画出，不闪占位。
2. **超出预算**：把 `RasterRequest` 投递给 worker 池，Slot 标为 `Pending`，这一格先画**占位**：在字形所占的 span 里画一个前景色 20% 透明度的块（sprite，高度取 x-height），可配置为留空。行号记进 `rows_pending`。
3. worker 光栅化完，把 `RasterOutput` 发回，并调用 app 提供的 `waker` 唤醒事件循环（§7.3）。
4. 下一帧开始时**排空结果**，每帧最多处理 2 ms 或 4 MB：分配图集、写 staging、把 Slot 改成 `Ready`，再把 `rows_pending` 里的行标脏重建。

- worker 数：默认 2。【实测】超过 2 个之后基本不再加速（§3.6 C）。任务队列用 `std::sync::mpsc`，多个 worker 共用一个接收端，只在取任务时持锁、光栅化时放开；没有引入 crossbeam。
- 【推断，按实测单字成本估算】一屏 5000 个新汉字：2 个 worker 摊到每字约 20 µs，约 100 ms 画完，期间大约 12 帧显示占位（120 Hz），主线程每帧不超过 vsync 预算。原型同步方案是一帧 86 ms 的卡顿。
- 占位用 sprite 实现，和字形走同一个 draw call，没有额外管线。

### 4.3 图集

- 两种格式各一个 `texture_2d_array`：mask 用 R8Unorm，每页 4096²（16 MB）；color 用 Rgba8Unorm，每页 2048²（16 MB）。
- 初始各 1 页，满了就扩一页（新建更大的数组纹理，用 `copy_texture_to_texture` 搬旧页）。mask 上限 4 页，color 上限 2 页。
- 到了上限，**按页 LRU 淘汰**：每页记录最后一次被实例引用的帧号，清空最旧的一页；那一页上的 Slot 失效（页带代际号）；全屏标脏重建，失效的字形走 §4.2 的流程（同步预算 + 异步）。目标是淘汰时不出现单帧卡顿（原型整体清空约 86 ms）。
- 上传：一帧内的新字形先写进一个 staging buffer（`wgpu::util::StagingBelt` 或自己管的环形 buffer），再在同一个 encoder 里逐个 `copy_buffer_to_texture`。【实测】原型逐个 `write_texture` 约 4–5 µs/字，主要是每次调用的暂存开销。
- 1 px padding 防串色，沿用原型。

## 5. 网格绘制

**网格在矩形里的位置**（2026-10-22，用户报"下面的空间留太大了"）：

- 每个 pane 的矩形先扣掉四周的留白（`DEFAULT_PADDING` 6 pt），能放下几行几列由 `grid_size_for` 定。放下整行整列以后剩下的空白（不到一格）上下、左右平分，奇数的那 1 px 给底边和右边。
  - 以前网格贴左上角，余量全在底边和右边。底边空白最多是 6 pt 加上将近一行，一眼看得出不对称。
- 第一个格子的左上角只在一处算：`Renderer::grid_origin_for(rect, pane)`。`Frame::pane` 画网格、光标、选区、图片、IME 候选窗的位置都从这里来；session 把指针换算成格子（选区、上报鼠标、自动滚动的上下边、URL 悬停）用的 `PaneGeom` 也调它，不另算。滚动条按 pane 的矩形算，不受影响。
- 默认就这样，没有设置项。别的终端里 ghostty 的 `window-padding-balance`、alacritty 的 `window.dynamic_padding` 是同一个做法，它们默认都是关的：
  - ghostty：【事实，读源码 `experiments/.tools/ghostty` 765ea37a，`src/config/Config.zig:2048`】`window-padding-balance` 的默认值是 `.false`。
  - alacritty：【事实，读 crates.io 上 alacritty 0.17.0 的源码 `src/config/window.rs`】`dynamic_padding` 是 `bool`，`Default` 里取 `Default::default()`，也就是 false。
- 1.5 倍、矩形的边落在半个像素上时，`grid_origin_for` 和画出来的第一个格子也对得上（`tests/it/splits.rs` 的 `the_grid_origin_matches_the_drawing_at_one_and_a_half`）。这时左右的余量可能差 −1 到 +2 px，是取整造成的【推断，a5b 复查时的估算，没量过】，不处理。
- 分屏时每个 pane 在自己的矩形里各自居中，分隔线两边的留白可能差几个像素。
- 代价：拖动改窗口大小时，窗口每变 2 px 内容挪 1 px，多放下一行或一列时再往回跳半格。以前只有底边和右边在变。现在拖动期间网格停在开始拖时的位置、松手再居中，见下面“拖动改尺寸期间停住网格”。
- **拖动改尺寸时内容锯齿挪动**（backlog，2026-10-22 调查，只读代码加离屏计算，没开窗口）：
  - 【实测】离屏渲染器，2x，按 1 pt 一步扫窗口的宽和高，看 `grid_origin_for`。默认字体的格子是 16×31 px：
    - 宽 604→611 pt 时原点 12→19 px，每 1 pt 右移 1 px；到 612 pt 多出一列，跳回 12 px。
    - 高 415→430 pt 时原点 12→27 px，每 1 pt 下移 1 px；到 431 pt 多出一行，跳回 12 px。
    - 也就是内容以拖动速度的一半跟着走，每多一列往回跳约 3.5 pt，每多一行往回跳约 7.5 pt。纵向更明显。Menlo 12 pt（14×28 px）也一样，幅度分别是 3 pt 和 6.5 pt。
  - 【事实】两条路径都在改尺寸的事件里当场画新尺寸的一帧，不等 tick，也不等 vsync：
    - winit：`WindowEvent::Resized` → `Session::resized` → `render()`（sotty-app `app.rs`）。
    - Swift：`TerminalView.setFrameSize` → `sotty_window_resize` → `Session::resize_view` → `resized` → `render()`。
    - `Renderer::resize` 打开 `presentsWithTransaction`，保持 300 ms（`RESIZE_SYNC`），所以这一帧和窗口尺寸的变化在同一个 CA 事务里提交。
  - 【事实】display link 不管改尺寸那一帧，`resize_view` 直接画。之后 zsh 收到 SIGWINCH 重画提示符，这类输出才经 REQUEST_FRAME 等下一个 vsync。这些帧只改内容，不改位置。
  - 【事实】只移动窗口（拖标题栏）时两条路径都不改尺寸、也不重画：winit 的 `Moved` 落在 `_ => {}`，Swift 没有接 `windowDidMove`。所以锯齿只会出现在改尺寸时。
  - 【推断】原因是居中公式本身：`spare = floor((宽 − 2·留白 − 列数·格宽) / 2)`。就算每一帧都按时、按新尺寸画对，原点也是一条锯齿线，和 present 同不同步无关。
  - 【推断】`contentsGravity = topLeft` 只在旧帧露出来时起作用：旧帧贴左上角，带着旧的居中偏移；新帧居中，两者差一段挪动量。同步 present 起作用的话旧帧不会露出来，在真实窗口里是否如此还没确认（§8.2 C 没做）。所以手动看时要分清两种现象：连续的锯齿是公式造成的；单独闪一下的错位，说明同步没起作用。
  - 当时的两个选项：a. 拖动期间贴左上角、松手再居中；b. 默认不居中，做成设置项（等于退回用户报过的“下面的空间留太大了”）。`contentResizeIncrements` 不行，理由见下一条。orchestrator 选了 a。
- **拖动改尺寸期间停住网格**（2026-10-22 定拖动期间不居中；2026-10-26 改成停在开始拖时的位置、只停在变的方向）：最终的布局还是居中，只是拖动期间不按居中公式挪。
  - 停住的方向上，网格离留白的距离沿用这个 pane 开始停时（上一帧）的：按下还没动时不跳，开始拖时也不跳。尺寸变了，多出或少掉的空白都落在右边或底边。放不下时（剩下的空白比那段距离小）夹到剩下的空白以内，网格不超出 pane 的留白；空出来了再回到原处。
  - 只停尺寸在变的方向：拖侧栏分隔条、左右分屏的竖线时只有宽度在变，只停水平方向，垂直方向照常居中（这期间窗口变高也居中）；拖上下分屏的横线反过来；拖窗口边缘两个方向都停。
    - 原因：以前一按下就两个方向都贴左上角，拖侧栏时鼠标还没动，内容就往上挪约 6 pt、往左挪约 1.5 pt，高度根本没变也挪。
  - 代价：松手跳回居中，最多半格。拖动中连续的锯齿没有了。
  - 渲染器：`Renderer::set_grid_hold([x, y])` 按方向停住。每个 `PaneView` 记着网格离留白多出的距离（没停的方向每帧更新，停住的方向保持开始停时的），`Frame::pane` 和 `grid_origin_for(rect, pane)` 都按它算，两边一致；pane 挪到别的窗口时也留着。原点变了，`PaneView` 本来就会整屏重建。
  - session：`Session::sync_grid_hold` 合起 `live_resize`、`split_drag`（按分隔线的方向）、`sidebar_drag` 算出停哪个方向。有方向放开时要一帧。指针换算格子的 `PaneGeom` 拿同一个 pane 的 `PaneView` 调 `grid_origin_for`，跟着一起变。
  - 拖窗口边缘的开始和结束：`Session::set_live_resize(win, bool)`。
  - Swift：`TerminalView` 在 `viewWillStartLiveResize` 和 `viewDidEndLiveResize` 里调 `sotty_window_live_resize`（sotty.h）。
  - winit：没有拖动开始和结束的事件，sotty-app 在 Resized 里和每轮 `about_to_wait` 读 `NSView.inLiveResize`（sotty-platform `in_live_resize`），推给 `set_live_resize`。
    - 拖动期间每次改尺寸，session 都定一个 `RESIZE_SYNC`（300 ms）之后的唤醒；到点还在拖就接着定。所以松手以后就算没有别的事件，最迟 300 ms 也会醒来，读到拖动结束，重新居中。
    - 【推断】松手以后 winit 多半马上就有一轮 `about_to_wait`，那时就会居中，300 ms 只是保底。没在真实窗口里看过。
    - 读 `inLiveResize` 的另一个好处：进出全屏、缩放按钮这些不是拖动的改尺寸照旧直接居中。【待验证】按代码是这样（这些改尺寸不经过 live resize），真实窗口里没看过，见 §8.2 C。
    - 拖动开始时（`set_live_resize(true)`）也定一个唤醒：按住边缘一直没动就松手时，之后一次改尺寸都没有，靠它读到拖动结束。
    - 这些唤醒本身不画。起初每次醒来都多画一帧（【实测】Swift 测试里按住不动约 300 ms 后出一帧），原因是 `timer_fired` 不管变没变一律重画，已经去掉，见 macos-shell.md §3.5"空闲时不要帧"。
  - Swift 保底：`TerminalWindowController.windowDidEndLiveResize` 也调 `sotty_window_live_resize(false)`，view 的结束事件没到（比如拖动中 view 换了位置）时网格照样回到居中。拖动的开始和结束只靠这两个回调，Swift 不在 tick 之前读 `view.inLiveResize`。
  - 拖分隔线、分隔条的开始和结束散在好几处（按下、松手、关 tab、失焦……），不在每处切换：`render()` 每帧先同步一次，`tick` 里也同步，发现有方向放开就要一帧。
  - 测试：
    - sotty-render `splits::a_held_axis_keeps_its_place_and_is_clamped`：停住水平方向时 x 留在原处、y 照常居中；放不下时夹住，宽回来回到原处；放开回到居中；`grid_origin_for` 和画出来的第一个格子一致。
    - sotty-appcore `the_grid_holds_still_while_the_window_edge_is_dragged`：按住边缘不跳；拖动中两个方向都停在原处，`PaneGeom` 和渲染器一致；定时和续定；松手居中并要一帧；状态没变时不要帧；不是拖动的改尺寸居中、不定时。
    - sotty-appcore `a_held_grid_is_clamped_when_it_no_longer_fits`：拖窄到放不下时余量等于剩下的空白，放回原宽度回到原处。
    - sotty-appcore `the_grid_holds_the_dragged_axis_while_a_divider_is_dragged`：左右分屏的竖线、侧栏分隔条按下不跳，拖动中只停水平方向（拖侧栏时窗口变高，垂直方向照常居中）；上下分屏的横线只停垂直方向；松手、失焦以后 tick 重新居中并要一帧。
    - sotty-platform `macos_live_resize`：读的是 `inLiveResize`；不在主线程时返回 false。
    - sotty-ffi `live_resize_holds_the_grid_until_the_drag_ends`：开始时不要帧，结束时要一帧，状态没变时什么也不发，NULL 窗口不崩。
    - Swift：`TerminalViewTests.testLiveResizeStartAndEndReachRust`、`RuntimeTests.testTheEndOfALiveResizeAsksForAFrame`、`RuntimeTests.testTheWindowsEndOfALiveResizeReachesRust`（窗口的 `windowDidEndLiveResize` 保底）。
    - 【实测】7 个变异都被抓到：渲染器总是居中、松手不要帧、到点不续定、改尺寸不定时、定时不进 `timers()`、平台层读错属性、Swift controller 不调 C 函数。后来加的两处也各有一个变异被抓到：拖动开始时不定唤醒、Swift 的 `windowDidEndLiveResize` 不调 C 函数。sotty-app 里推 `inLiveResize` 那两处没有自动测试（要真的 winit 窗口），交给手动验收。
- 没用 `contentResizeIncrements`（Terminal.app 那样按格子改窗口大小）：全屏、窗口平铺时窗口大小由系统定，分屏时只能对齐一个 pane，拖侧栏宽度也会让横向对不齐。【推断】它只能补充居中，代替不了。
- 【实测】测试 `splits::the_grid_is_centered_where_grid_origin_for_says`：余量左右 7 px、上下 5 px 时，实心块光标正好从 `grid_origin_for` 报的位置开始画（左 3 px、上 2 px）。session 的 `split_hit_tests_at_scale_two_beside_a_sidebar` 断言 `PaneGeom` 的原点和渲染器给的一样，而且这个尺寸下确实有余量。4 个变异都被抓到：画的时候仍贴左上角、余量不平分、奇数的 1 px 给顶边、session 自己按左上角算。
- 手动验收见 §8.2 C。

### 5.1 实例布局

```rust
#[repr(C)] #[derive(Pod, Zeroable, Clone, Copy, Default)]
pub struct CellInstance {      // 20 B（原型 32 B）
    pub pos: [i16; 2],                    // 物理像素；行内实例的 y 相对行顶，屏幕 y 由行槽映射表查出
    pub size: [u16; 2],                   // quad 尺寸；0 表示空槽
    pub uv: [u16; 2],                     // 图集内左上角；采样尺寸 = size（CoreText 按目标尺寸光栅化，不再缩放）
    pub color: [u8; 4],                   // sRGB unorm
    pub kind_page: u16,                   // 低 8 位 kind（0 纯色 / 1 mask / 2 color），高 8 位图集页
    pub slot: u16,                        // 行槽号；u16::MAX 表示 pos 已是屏幕坐标（光标浮层）
}
```

实例缓冲分四段，每段都是 `slots × cols` 个固定槽位，按段的顺序绘制：

| 段 | 内容 | 说明 |
|---|---|---|
| bg | 每格背景 | 默认背景色写空槽 |
| under | 下划线（五种样式）、超链接下划线 | 画在字形下面，字形的下伸部分会压在线上（与 macOS、Ghostty 观感一致） |
| fg | 字形、程序化字形、占位块 | |
| over | 删除线、非 block 形状的光标 | |

- 仍然是一个 pipeline、一次 `draw(0..4, 0..4N)`。
- 段优先（先全部背景、再全部前景），而不是行优先，这样字形向上下溢出时不会被相邻行的背景盖住（原型同样的理由）。
- 上传：对每个脏行，只有本行在这一段"原来有内容或现在有内容"时才上传这一段。打字时通常只传 bg + fg：200 列约 8 KB/行（原型 12.8 KB）。
- 上传走渲染器的 `wgpu::util::StagingBelt`（每块 256 KiB，一次拷贝更大时按需分配更大的块），拷贝录进本帧的 encoder，submit 时挂上回收，GPU 用完回到池里复用。原来的 `queue.write_buffer` 每次调用都新建暂存缓冲，整屏 1.9 MB 要拷进全新的内存页，【实测】占整屏构建加上传的约三成。池只增不减：块用完回到池里，不释放。【推断】稳态只留下峰值时同时在飞的那几块，5K 整屏重建时大约 2 块各约 1 MB，不会无界增长。
- 坐标和尺寸都是整数像素（origin、cell 尺寸、字形偏移都已取整），所以用 16 位整数存，画面和 f32 时逐像素一致；x 上限 32767 物理像素。
- 网格四段之后是 4 个**浮层槽**（`OVERLAY`）：非 block 光标、失焦时的空心框（4 条边）、IME 预编辑的插入点。原计划的动态段（容量 1024，放搜索高亮这类浮层）没有做：查找高亮用每个 pane 自己的一块小缓冲，见 §5.10。

### 5.2 行槽环形映射（滚动优化，P1）

- 实例里只存 `slot`，shader 通过一个 storage buffer `row_y[slot]` 查出屏幕 y。
- 快照报告"整屏区域上滚 N 行"（§6.2 `ScrollDelta`）时，旋转映射表，只建新露出的 N 行。上传量 = 映射表（rows × 4 B）+ N 行实例。
- 滚动区域不是整屏（例如 vim 有状态栏）时，退化成"区域内所有行标脏"。【实测】全量重建 400x120 也只要 0.3 ms，所以退化不影响帧率，只影响带宽和功耗。
- 用户回看 scrollback（display_offset 变化）同样转成 ScrollDelta。

### 5.3 颜色解析（归渲染端）

- 快照给的是 `Color`（Default / Indexed / Rgb，§6.2），渲染端结合快照里的 `Palette` 解析成 RGBA。
- 解析顺序：bold-as-bright（可配置）→ 反显（INVERSE 交换前景和背景；DECSCNM 整屏反显）→ 选区着色 → block 光标着色 → Dim（前景向背景混合 1/3，原型是乘以 2/3）→ Hidden（不画字形）。
- bold-as-bright：`RenderConfig::bold_is_bright`（`set_bold_is_bright`），默认关。粗体的 0–7 号前景色换成 8–15 号，内核和快照不变。
- minimum_contrast：`RenderConfig::minimum_contrast`（`set_minimum_contrast`），默认 1.1（WCAG 比值，1 表示关闭）。只作用于前景是主题命名色（默认前景、背景、0–15 号色，以及选区、光标色）的文字字形；程序指定的真彩色和 16–255 号色、emoji、图片、程序化字形（框线、块元素）、下划线不动。不够时调亮度：往离背景更远的方向（前景比背景亮就往白，否则往黑），取刚好达标的最小调整，不直接换成黑白。
  - 开销【实测，release，30 次或 20 次取最小】：48000 格每帧，关掉时约 11 µs；颜色成片时多约 50 µs；八分之一的格子不达标时约 240 µs；每格背景都不同（真彩色）、全部不达标时约 670 µs（查表之前约 4.2 ms，复查员测过 4.5 ms）。
  - 做法：查表算亮度；"上一格的组合"缓存；不达标的 (前景, 背景) 组合进直接映射缓存；缓存没命中时按前景色查 `theme::ContrastRamp`——对固定的前景色，调整结果只取决于背景亮度，往白、往黑混合各预先采样 128 步，达标的采样点是一段后缀，二分即可。结果按步长向上取整，每个通道最多比最小调整多 2 级，但一定达标（和逐次计算的 `readable` 做 2 万组随机对照）。每帧最多 64 张表，超出（例如 Dim 产生很多前景色）就逐次计算。程序用真彩色前景的格子（render-bench 的整屏随机场景）不走这条路。
- 换主题时，app 改内核的基础调色板，内核在快照里带上新的 Palette，渲染端全屏重建。由于 OSC 4/10/11 的查询要内核应答，调色板数据归内核持有；**怎么解析成颜色归渲染端**。

### 5.4 程序化字形（sprite）

- 范围：
  - 第一版：U+2500–257F 框线、U+2580–259F 块元素、U+2800–28FF 盲文、U+E0B0–E0BF powerline。
  - P2：U+1FB00–1FBFF 旧式计算机符号、几何图形里的部分字符。
- 这些码点在 resolve 之前截走，不查字体。CPU 画进 mask 位图，进 mask 图集，和普通字形完全同路径（单 draw call、同一个缓存）。Ghostty 也是这样做的【事实】：`src/font/sprite/draw/{box,block,braille,powerline}.zig`，MIT 许可，可以照着移植成 Rust。
- 尺寸：位图正好是 `cell_w × cell_h`（宽字符 2 格），没有偏移。线条位置按 `floor` 对齐到像素中心线，保证上下左右相邻 cell 能接上。在行高 1.0 / 1.2 / 1.5 时都要连续（§8 有截图测试）。
- 粗细：细线 = `box_thickness`（取下划线粗细，至少 1 px），粗线 = 2 倍，双线间隙 = 细线粗细。
- 圆角（╭╮╯╰）和斜线（╱╲╳）需要抗锯齿：用 `tiny-skia` 画（`sprite/canvas.rs`），powerline 的曲线和 curly 下划线也一样。
- 配置项 `procedural_glyphs = true`（默认开），关掉后退回字体字形。

### 5.5 光标

- 形状来自快照：block / underline / bar，以及是否闪烁。窗口失焦时画空心 block（渲染端根据焦点决定）。
- block 光标：在颜色解析阶段把那一格的背景改成光标色、前景改成光标文字色（Alacritty 的做法），所在行标脏。闪烁时每次切换只重建光标所在的 1 行。
- underline / bar / 空心 block：画在网格之后的浮层槽位里（纯色矩形）。宽字符上的光标是 2 格宽。
- 闪烁【用户已定：跟随程序（DECSCUSR 1/3/5、mode 12），窗口失焦或 10 秒没有输入时停在常亮，配置里可以关】：计时、停闪的规则归 sotty-app，渲染端只提供相位 `PaneView::set_cursor_blink_on(bool)`（和 sotty-aa 对好的接口）。
  - false 时不画终端光标（实心块、竖线、下划线）；失焦时的空心框（失焦本来不闪）和输入法预编辑的插入点不受影响。
  - 只有值变了才重画：实心块重建光标所在的那一行，竖线、下划线只改浮层，都不会整屏重建（`tests/it/cursor_blink.rs` 检查重建的行数）。
- 文字闪烁（SGR 5）：和光标闪烁同一个周期，渲染端提供 `PaneView::set_text_blink_on(bool)` 和 `PaneView::has_blinking_text()`。
  - false 时带 BLINK 属性的字连同它的下划线、删除线都不画，背景照画。
  - 建行时记下每一行有没有看得见的闪烁文字（`blink_rows`，跟着滚动轮转）。相位变了只重建这些行，没有就什么都不重建。带闪烁属性的空格不算闪烁文字，带下划线、删除线或组合字符的算；只带超链接或下划线颜色的不算【orchestrator 已定，用户可推翻】。
  - `has_blinking_text()` 反映上一次 `update` 画出来的内容。app 据此决定要不要为文字闪烁安排唤醒：没有闪烁文字就没有定时器，有的话把它的翻转时刻并进同一个醒来时间，不另开定时器。计时规则归 sotty-app。
  - 规则【orchestrator 已定，用户可推翻】：
    - 相位按固定时钟走，不随键盘输入、PTY 输出归零（光标的 `activity()` 会归零）。否则程序一直输出时闪烁字一直亮，等于不闪。xterm 的文字闪烁也和输入无关（orchestrator 的说法，未核实）。
    - 和 `[cursor] blink` 无关：那是光标的偏好，SGR 5 是内容的属性。
    - 窗口失焦、被遮挡、GPU 丢失时停在"亮"，不唤醒（省电）。光标的 10 秒空闲停闪不用在文字上：屏上有闪烁字、窗口聚焦又可见时一直闪。
    - 【推断】光标相位归零以后，两者的翻转时刻会错开，光标和文字都在闪的时候，每个周期最多醒两次。
  - `tests/it/text_blink.rs` 检查"灭"相位的画面、重建的行数、空格不算、滚动后行标记跟着走。

### 5.6 选区

- 快照给视口坐标下的选区（§6.2）。渲染端在颜色解析阶段给落在选区内的格子换背景（可选换前景）。
- 选区变化时，新旧两个范围覆盖的行都标脏。选区的存储和 reflow 跟随归内核或接口 crate，渲染端只负责画。

### 5.7 下划线

- 样式：single / double / curly / dotted / dashed，来自 SGR 4:x。颜色来自 SGR 58，没有就用前景色。
- 每种样式是一个 `cell_w` 宽的 sprite。curly 的波形周期取 `cell_w`，保证相邻 cell 接上。dotted 和 dashed 按 cell 对齐。
- OSC 8 超链接：鼠标悬停时（app 告诉渲染端当前悬停的 link id），给同一 id 的所有格子画 single 下划线。没有悬停时不画，避免满屏下划线。

### 5.8 IME 预编辑

- app 把 winit `Ime::Preedit(text, cursor_range)` 原样交给渲染端：`renderer.set_preedit(Option<Preedit>)`。
- 绘制：在光标位置用预编辑文本覆盖网格（只在渲染端的构建阶段替换，不写回内核）。簇和每簇的宽度由内核给（`TerminalCore::measure_text`，appcore 在预编辑变化时量一次，放进 `Preedit::clusters`），和上屏以后网格的写法一致，`docs/research/preedit-width.md` 里的差异不再有。开头宽 0 的簇（组合符打头）按 1 格排；插入点落在簇中间时算到簇的终点。组字途中模式变了（例如程序开关 mode 2027），等下一次预编辑变化时才按新模式重量。`clusters` 对不上文字是调用方没量：debug 下断言失败，release 退回粗略的切法（继承文字体系的码点并进前一簇，其余每字一格）。整段画细下划线，选中的子句画粗下划线，预编辑里的插入点画 bar 光标。
- 超出行尾时整体左移，保证插入点可见；第一版不折行。
- 渲染端返回插入点的像素矩形：`renderer.ime_cursor_area() -> PxRect`，app 再调用 `Window::set_ime_cursor_area`，候选窗就会跟着走。

### 5.9 内嵌图片（kitty graphics）

接口见 `sotty_core::image` 和 sotty-core.md「内嵌图片」。代码在 `src/image/`。

- **解码**：单独一个解码线程（不和字形 worker 抢 CPU）。PNG、RGB、RGBA 统一转成预乘 alpha 的 RGBA8，再用 2×2 盒式滤波生成整条 mip 链。不信任内核声明的尺寸，解码时再校验一遍；PNG 解码器的内存上限按声明尺寸给。解码失败（包括解码器 panic，用 `catch_unwind` 兜住）的图记为 Failed，不画，也不影响其余内容，解码线程继续处理后面的图。
  - 任务队列最多 32 个，满了丢掉最早的任务并删掉它的条目（下次出现时重新提交）。图片被淘汰、或者被更大尺寸的重解取代时，还在排队的任务直接取消。
  - 结果队列最多 4 个：一直不出帧（窗口被遮挡）时解码线程停下来等，解码结果不会堆在内存里。
- **缩小**：纹理尺寸不信任上游的上限。解码时按以下三条中最严的一条，等比缩小底图（只缩不放）：
  - GPU 的纹理单边上限（`max_texture_dimension_2d`，默认 limits 是 8192）；
  - 这次摆放需要的分辨率：显示尺寸 × 原图 / `src`，两个方向取要求更高的那个比例（只显示一小块时要按那一块的显示尺寸算，否则会糊）；
  - 单张图的显存预算 `max_image_bytes`（默认 64 MB，含 mip 链）。

  缩小用盒式滤波，逐行解码、逐行累加（累加器 u64：10000² 缩到 1×1 时一个目标像素收 1 亿个像素），不会同时存在整张原图、RGBA 副本和 mip 链。只有交错（Adam7）PNG 要先解出整帧，这类图超过像素预算时直接拒绝。
  - 实测（release，M5）：74 KB 的 8000×8000 纯色 PNG，解码约 0.26 s，纹理 64.0 MB。进程峰值 RSS 159 MB，空载基线 25 MB。多出的约 134 MB 推断是解码结果和 GPU 纹理（含上传暂存）各 64 MB，没有逐项验证。
  - 之后以更大的尺寸摆放时（例如先画一格缩略图、再显示大图），按新尺寸重新解码，结果回来之前照常画旧纹理。需要的尺寸超过现有的 1.25 倍才重解，显示尺寸逐帧变大时不会每帧都提交。摆小了不重解，靠 mip。
- **纹理缓存**：按 `ImageId` 缓存，每张图一个 `Rgba8Unorm` 纹理（和网格一样在 sRGB 空间混合）。
  - 第一次见到某张图时交给解码线程，这一帧不画；解码完调用 waker，下一帧开始时上传。
  - 结果回来时，只接收条目仍在等待、且任务号是最近一次提交的那个。这样同一张图被提交两次时，不会建两个纹理、把显存记两遍。
  - 连续 `ttl_frames`（默认 300）帧没画过就释放。
  - 所有纹理（含 mip）总量不超过 `max_gpu_bytes`（默认 256 MB）。新纹理放不下时先淘汰上一帧没画过的（最久没画的先走）；还放不下（同时可见的图太多）就丢掉它最大的几级 mip，用更小的纹理，图仍然画出来。缩到 1×1 还放不下时照常上传，总量最多超出几个字节。因预算缩小的图之后不会自动换回大纹理。
  - 用 `Renderer::image_stats()` 可以查看缓存状态。
- **几何**：从锚点格左上角加 `offset_px` 处开始画，尺寸直接用内核算好的 `size_px`，取样区域是 `src`（按原图尺寸换算成 UV，所以纹理缩小过也不受影响）。裁剪区是网格的格子区域（和 pane 区域取交集），不包括 padding，所以部分滚出视口（`row` 为负数）的图不会画进留白。
  - 片元着色器把 UV 夹在 `src` 往里缩半个像素的范围内，线性过滤不会混进 `src` 之外的像素。半个像素按实际采样的那一级 mip 算（由导数估计，上取整偏保守）。
  - 采样器是三线性 + 各向异性（16 倍）的：缩小时自动选 mip 级，截图缩小时不会出现摩尔纹；两个方向缩放差很多时（横向缩小 32 倍、纵向 1:1）按小的那个方向选级，另一个方向不跟着糊，也不会混进 `src` 外的行（修之前最多混进 128/255）。限制：比例超过 16:1，或者 `src` 的边不在那一级 mip 的像素边界上时，那一级 mip 本身已经把两边的颜色平均了，仍会有少量混色。
- **叠放**：每个 pane 按这个顺序画：BelowBackground 图片 → 背景 → 查找高亮（§5.10）→ BelowText 图片 → 下划线 / 字形 / 删除线 → AboveText 图片 → 光标浮层。默认背景色的格子没有背景实例，所以 BelowBackground 图片在这些格子里可见。同一层按快照的顺序画（内核已按 z 排好）。
- **每帧重算**：图片实例每帧根据 `snap.images` 重新计算，一张图一次 draw。摆放很少，不需要做增量。
- **placeholder**：带 `CellFlags::IMAGE_PLACEHOLDER` 的格子不画字形，背景照常画。内核没设标志时，字符是 U+10EEEE 的格子也不画字形（兜底，否则画成缺字方框）。
- **测试**：离屏 golden 测试在 `tests/it/image.rs`。
  - 覆盖：三种格式、三层遮挡、同层顺序、`src` / 偏移 / 像素尺寸、滚动和部分滚出视口、placeholder、TTL 淘汰后重新出现、显存上限、mip 过滤、坏 PNG。
  - 审查 #1–#4 的回归测试：超过纹理上限、显示尺寸和预算、重复解码结果、留白裁剪。
  - 复查的回归测试：累加器溢出、解码器 panic、只显示一小块、摆大后重解、可见图片的总预算、任务队列上限和取消、结果队列上限。
  - 8000×8000 的大图测试默认 ignore，用 release 跑。

### 5.10 查找高亮

sotty-d9 的查找（S1）要在网格上标出匹配，接口和 sotty-d9 对好（2026-10-26）。代码在 `src/grid/find.rs`。

- **接口**：`PaneView::set_find_highlights(&[FindSpan])`，每次设整份，空切片就是清掉。
  - `FindSpan { row, start_col, end_col（含）, current }`，视口坐标，和选区一样。宽字符的两半格都算进去，跨行的匹配由 appcore 按行切开。
  - 和上次一样时返回 false，什么都不做；变了返回 true，appcore 要一帧网格层。超出网格的部分裁掉。
  - 颜色取渲染器主题的 `ui.find_match`、`ui.find_current`（§7.5），换主题以后下一帧自动跟着变，appcore 不用另设。
- **画法**：
  - 实例放在 PaneView 自己的一块缓冲里，不占网格的固定槽位，网格四段的布局不变。缓冲按 2 的幂分配，至少 64 个，不够时换一块更大的，没有上限。
  - 网格本来就分背景、文字两次 draw，高亮在两者之间单独一次 draw：叠在格子背景上，字形照常画在上面。实例是屏幕坐标的纯色矩形（和光标浮层一样不走行槽），按预乘 alpha 混合。
  - 匹配是一个半透明的底色矩形。当前项的底色更浓，外面再加 4 条同色、不透明的边（粗细同光标空心框）。
  - 选区和实心块光标显示在高亮上面：建实例时把落在选区里、实心块光标所在的格子扣掉，剩下的连续几格各一个矩形。预编辑期间不画实心块，那一格不扣。
- **开销**：
  - 每帧按现在画着的选区、光标和位置把高亮实例建一遍（几百个矩形），和 GPU 上的一样就不传。变了只重写这块缓冲，不标脏行、不重建行。
  - 没有高亮时不分配、不上传、不录那次 draw。清掉以后缓冲也释放。
  - 同步输出期间网格不重建，高亮照样跟着 appcore 变。
- **对比度**：字形的 minimum_contrast 还是按格子原来的背景算，不按叠了高亮以后的颜色算。【推断】默认的不透明度（匹配约 35%、当前项约 65%）下字仍看得清；当前项颜色很浓的主题可能要调，交给手动验收。
- **测试**（`tests/it/find_highlight.rs`，不透明的颜色，逐像素比）：
  - 高亮在背景和字形之间：有字的格子底色是高亮色，字形的像素还在；高亮变了不重建行。
  - 当前项：四条边是不透明的颜色，里面是混出来的颜色，一段只有一个框。
  - 选区和实心块光标那一格只显示选区色、光标色；选区清掉、光标挪走后那两格重新画上高亮，不用重设。
  - 一样的高亮不算变；没变的一帧不多传；清掉以后实例数和上传都回到 0。
  - 换主题以后颜色跟着变；同步输出期间也更新；pane 挪到别的渲染器以后高亮还在。
  - 越界的段裁掉：画面比网格宽两格时，越过最后一列的部分不画进右边的留白。
  - 预编辑期间不画实心块光标，光标那一格照常画高亮。
  - 主题：`find_colors_derive_from_yellow_and_accept_alpha`。
- **变异**：17 个，16 个被抓到：变没变总当成变了、不扣选区、不扣光标、预编辑时也扣光标、当前项没有边框、边框不是不透明的、当前项用匹配的颜色、末列不裁、网格下面的行也画、每帧都重传、换渲染器时丢掉高亮、不画那次 draw、颜色不取主题、推导的不透明度、不认主题文件的键、推导用 accent。没抓到的：清掉以后缓冲不释放，只多占内存（至少 64 个实例，1.3 KB），公开接口看不到。
- **手动验收**（真窗口）：深色、浅色主题各看一次匹配和当前项的颜色，字看得清；和选区一起出现时选区在上面；查找打开、关上时没有闪烁。

## 6. 对内核 / 渲染快照接口的需求

> 已定稿：接口以 `crates/sotty-core`（`snapshot.rs`、`grid.rs`、`color.rs`）为准，取舍记录见 `docs/design/sotty-core.md`。本节原先的扁平存储方案没有采用，已删去。

要点（渲染端依赖的约定）：

- 快照是视口的完整镜像，按行存储（`RenderSnapshot::rows`），`Cell` 16 B，多码点 grapheme、下划线颜色、超链接放在行内 `extras`。
- damage 由内核追加、渲染端吸收后调用 `snap.damage.clear()`。没吸收的变化会累加到下一次，不会丢。
- 颜色不解析，渲染端用快照里的 `Palette` 解析（§5.3）。光标颜色只在 `Palette` 里。
- `sync_held` 时内核什么都不写，渲染端跳过整帧。
- 宽度由内核决定（WIDE / WIDE_SPACER），渲染端不重新计算宽度。
- DECDWL / DECDHL 第一版不画。kitty graphics 不进 `Cell`，走快照里的 `images`，单独成层（§5.9）；内嵌块以后也这样做。

### 6.4 alacritty 后端怎么映射

- 【事实】alacritty_terminal 0.26 有 `Term::damage()`，返回 `TermDamage::Full` 或 `Partial`（逐行的列区间 `LineDamageBounds`），还有 `reset_damage()`。没有滚动信息。
- 映射：Full → `Damage::Full`；Partial → 每个受损行拷出整行，`scroll` 为 None（滚动时会表现为大量行受损，【实测】全量重建 0.3 ms，可以接受）。
- `Flags` → `CellFlags` 一一对应；`cell.extra`（zerowidth 字符、underline_color、hyperlink）→ `CellExtra`；`term.colors()` 和主题合成 `Palette`。

### 6.5 选区归属（已拍板）

- 锚点归内核：接口 crate 定义 `Selection` 类型，sotty-vt 持有它，reflow 和 scrollback 滚动时选区跟着走；快照只给视口坐标。alacritty 后端直接用它自带的 Selection。
- 渲染端不做命中测试的语义。命中测试要用的 cell 度量通过 `Renderer::cell_metrics()` 提供给 app。

### 6.6 alacritty 适配层归属（已拍板）

- 放在 sotty-term 的 alacritty 后端，第一版由开发人员 2 写，在接口 crate（暂定 `crates/sotty-core`）合进 main 之后开始。

## 7. 对 sotty-app 的接口

### 7.1 类型（已实现的部分以代码为准）

```rust
/// 进程内共享：wgpu 实例、adapter、设备、队列。
pub struct GpuContext { pub instance, pub adapter, pub device, pub queue }
impl GpuContext { pub fn new() -> anyhow::Result<Arc<GpuContext>>; }

pub struct RenderConfig {
    pub font: FontConfig,           // family、size_pt、language、thicken
    pub padding: f32,               // 逻辑像素
    pub glyphs: GlyphConfig,        // 图集页大小和页数、worker 数、同步预算
    pub frame_latency: u32,         // desired_maximum_frame_latency，默认 2
}

/// 每个窗口一个：surface、pipeline、图集、字形缓存、worker 池。
impl Renderer {
    /// target 通常是 Arc<winit::Window>，也可以是原生 NSView 的句柄。size 是物理像素。
    /// waker：worker 有结果时调用，app 在里面给事件循环 post 一个用户事件（会被合并）。
    pub fn new(ctx: Arc<GpuContext>, target: impl Into<wgpu::SurfaceTarget<'static>>, size: (u32, u32),
               scale_factor: f64, cfg: RenderConfig, waker: Waker) -> anyhow::Result<Renderer>;
    /// 不带窗口，画到纹理上；测试、golden 截图、压测用。
    pub fn new_offscreen(ctx, size, scale_factor, cfg, waker) -> anyhow::Result<Renderer>;
    pub fn read_offscreen(&self) -> Option<(u32, u32, Vec<u8>)>;   // RGBA8
    pub fn cell_metrics(&self) -> CellMetrics;
    pub fn grid_size(&self) -> sotty_core::GridSize;                // 直接交给 TerminalCore::resize
    pub fn resize(&mut self, size: (u32, u32)) -> GridSize;
    pub fn set_scale_factor(&mut self, scale: f64) -> anyhow::Result<GridSize>;
    pub fn set_font_size(&mut self, pt: f32) -> anyhow::Result<GridSize>;
    pub fn set_focused(&mut self, focused: bool);
    /// 整窗一个 pane、没有 UI 时的简写，等于 begin_frame + pane + present（§7.4）。
    pub fn render(&mut self, pane: &mut PaneView, snap: &mut RenderSnapshot) -> FrameOutcome;
}

/// 每个 pane 一个：实例缓冲、脏行、上次画的光标、选区和悬停链接。切 tab 时换一个，分屏时每个 pane 一个。
/// pane 挪到别的窗口（换了渲染器）时不用 app 管：PaneView 记着上次是哪个渲染器画的，换了就丢掉
/// GPU 数据、整个重建，app 设的悬停链接和预编辑留着（`PaneView::adopt`）。
impl PaneView {
    pub fn set_hovered_link(&mut self, link: Option<HyperlinkId>);  // id 来自 TerminalCore::hit_test
    /// 分屏时是不是活动 pane，默认是。实际有没有焦点 = Renderer::set_focused 且这里是 true（splits.md §3）
    pub fn set_focused(&mut self, focused: bool);
    pub fn set_cursor_blink_on(&mut self, on: bool);
    pub fn set_text_blink_on(&mut self, on: bool);              // SGR 5，和光标同周期
    pub fn has_blinking_text(&self) -> bool;                     // 没有就不安排文字闪烁的唤醒
}

pub enum FrameOutcome {
    Presented(PaneStats),
    Skipped(SkipReason),            // Occluded | SyncHeld | Timeout | Reconfigured
    NeedsRedraw(PaneStats),         // 画了，但还有字形在 worker 里，请再请求一帧
}
```

- 一帧画几个 pane（分屏，`docs/design/splits.md`）时：
  - `FrameOutcome` 里的统计是所有 pane 的合计；
  - 清屏色（orchestrator 定）：
    - 只有一个 pane 时，用这个 pane 的默认背景，和以前一样。
    - 有多个 pane 时，用主题的 `terminal.bg`，不取某一个 pane 的颜色，免得结果随绘制顺序变化。分隔线下面和窗口边缘露出的也是主题色。
  - 背景和清屏色不同的 pane（程序用 OSC 11 改过），先用自己的背景色填满 `rect`，再画网格。颜色相同时不填，不多画一遍。
  - 约定：在 pane 之前画的 UI（`Frame::ui`）不能和 pane 的 `rect` 重叠，因为 pane 的底色会把它盖掉。
  - 测试在 `tests/it/splits.rs`，golden 是 `splits.png`。

`sotty-render` 只依赖 `wgpu`（它重新导出了 `raw-window-handle`），**不依赖 winit**。UI 已定为混合模式（`docs/design/sotty-core.md` 末尾）：窗口、菜单、通知、无障碍用原生，tab 栏、侧栏、会话面板用 wgpu 自绘，所以 Renderer 提供 §7.4 的 UI 图层。

### 7.2 surface、resize、scale factor

- 创建：app 建窗口，先隐藏，拿到 `scale_factor` → `Renderer::new` → 用 `cell_metrics` 算出窗口尺寸 → `request_inner_size` → `set_visible(true)`。顺序沿用原型。
- 换 scale factor（窗口移到另一块屏）：`Renderer::set_scale_factor` 按新 scale 重建字体和字形缓存、更新 UI 的测量用的 scale，并让 pane 整屏重建；app 随后还会收到 Resized，调 `resize`。
  - 离屏测试（`tests/it/scale.rs`）：同一个渲染器 2x → 1x → 2x，每一步的画面都和直接按新 scale 新建的渲染器逐像素一样，换回 2x 和一开始的画面一样。画面里有网格文字（中文、emoji、框线）、图片、UI 文字和图标（UI 每次按当前的测量重建），另外各有一次带选区、带预编辑。不重建字体、不更新 UI 的 scale、不让 pane 重建，任何一项都会让测试失败。
  - 偶发失败（2026-10 出现过一次 `scale_change_with_selection` 失败）已结案：【实测】新旧两个版本、负载 7–38、多进程并发，三个 `scale_change` 测试一共跑了 3066 次，没有再失败，原因不明。代码和测试都不改；失败时的诊断保留（8d2c414d：写明是同一个渲染器第二次画得不一样，还是两个新建渲染器的第一帧就不一样，并把两帧存成 PNG）。
  - 手动验证（交给用户）：
    1. 内置屏和外接屏（DELL S2725QC）都接上，在"系统设置 → 显示器"里看两块屏各自的分辨率设置；
    2. 打开 Sotty，运行一点有中文、颜色、框线的内容（例如 `ls -la`、`git log --graph`），再用 `chafa -f kitty` 显示一张图；
    3. 把窗口从内置屏拖到外接屏，松手后看：文字清晰、不模糊，大小合适，tab 栏的字和图标没有错位，图片大小跟着格子走；
    4. 再拖回内置屏，同样看一遍；跨在两块屏中间时内容按其中一块屏的 scale 画，这是 macOS 的行为；
    5. 有输入法预编辑、有选区时各拖一次。
- surface 格式选非 sRGB 的 `Bgra8Unorm`，`alpha_mode` 默认选 Opaque；`window.background_opacity` 小于 1 时换成非 Opaque（§7.6）。
- 颜色空间【用户可以推翻：以后要做 P3 配置项时再考虑 Ghostty 的做法】：每次 `surface.configure` 之后把 CAMetalLayer 的 `colorspace` 设成 `kCGColorSpaceSRGB`（`gpu/layer.rs` 的 `after_configure`，和 contentsGravity 放在一起；渲染器里所有 configure 都走 `configure_surface`）。主题色、真彩色和图片纹理都是按 sRGB 写的，图片纹理画在同一个 layer 上，一起被修正。
  - 为什么要每次重设：SurfaceConfiguration 的 `color_space` 默认是 `Auto`，wgpu-types 30.0.1 的文档说对非 fp16 格式解析成 `Srgb`；wgpu-hal 30.0.1 `metal/surface.rs` 在 `Srgb` 时调用 `setColorspace(None)`，每次 configure（包括 resize）都会。
  - 两处原文说法不一致，这里不下结论：
    - wgpu-hal 的注释："Reset to the layer's default, which treats contents as sRGB"；
    - macOS 27.0 SDK 的 CAMetalLayer.h："The colorspace of the rendered frames. If nil, no colormatching occurs. If non-nil, the rendered content will be colormatched to the colorspace of the context containing this layer (typically the display's colorspace)."
  - 按头文件理解，nil 时 sRGB 数值会原样当成显示器色彩空间的值，在 P3 的内置屏上饱和色偏艳；【推断，没有在屏幕上实测】按"sRGB 数值被当成 Display P3"算，#cd0000 的 ΔE76 约 22.6，#00cd00 约 32.3，#4466ff 约 4.6，灰阶 0。
  - 别的终端【事实，读源码】：Ghostty 765ea37 把渲染目标（IOSurface）标成 Display P3、shader 里把 sRGB 转成 P3（`window-colorspace` 默认 srgb）；Alacritty 0.17.0 把 NSWindow 的 colorSpace 设成 sRGB（OpenGL）。Terminal.app 闭源，没查。
  - 测试：不开窗口，直接建一个 CAMetalLayer，检查 configure 之后是 sRGB、模拟 wgpu 再次 configure 把它改回 nil 之后重设仍然是 sRGB。屏幕上的效果要人工看：
    1. 内置屏上，Sotty、Terminal.app、Ghostty 并排运行 `printf '\e[41m  \e[42m  \e[44m  \e[0m\n'` 和真彩色 `printf '\e[48;2;205;0;0m    \e[0m\n'`；
    2. 用系统的"数码测色计"取同一块颜色，选"以 sRGB 显示"，修改前、修改后各记一次读数；
    3. 预期修改后 #cd0000 那一块读数接近 205, 0, 0；
    4. 外接屏上再看一遍。
- Resized：`renderer.resize(px)` 返回新的 (cols, rows)；有变化时 app 通知内核 resize 和 PTY `TIOCSWINSZ`。内核在下一份快照里把 generation 加 1，渲染端全量重建。网格在 pane 里居中（拖动改尺寸期间停住的方向除外，见 §5），四周剩下的像素用默认背景色（clear color）填。
- 拖动改尺寸的拉伸和抖动（用户在真实窗口里确认过"有些许拉伸、忽大忽小的抖动"）。原因【事实，读 wgpu-hal 30.0.1、raw-window-metal 1.1.0 源码】：
  - surface 背后的 CAMetalLayer 是 raw-window-metal 建的子 layer，`contentsGravity` 是默认的 `kCAGravityResize`。app 在 `Resized` 里立刻调 `renderer.resize`，但要等到 about_to_wait 或 RedrawRequested 才画帧，这段时间里旧尺寸的帧被拉伸到新的 bounds 上（拉伸）。
  - wgpu 默认在命令缓冲里异步 present，新帧和窗口尺寸变化不在同一个 Core Animation 事务里，内容跟窗口一前一后地跳（抖动）。
  - Ghostty（765ea37）的做法：自己的 IOSurfaceLayer 把 `contentsGravity` 设成 topLeft（注释原话：新帧画出来之前不拉伸），`needsDisplayOnBoundsChange` 打开、尺寸变化时在 display 回调里同步画一帧，尺寸对不上的帧丢掉。
- 修法（`gpu/layer.rs`）：
  - 建 surface 后把 layer 的 `contentsGravity` 设成 `kCAGravityTopLeft`：新帧出来之前旧帧贴左上角显示，不拉伸；窗口变大时右边、下边可能短暂露出一条窗口底色。
  - `Renderer::resize` 之后 300 ms 内打开 `presentsWithTransaction`：wgpu 每次取 drawable 都会读这个标志，打开时等命令缓冲被调度后在当前线程同步 present，新帧和窗口尺寸变化落在同一个事务里。停止改尺寸 300 ms 后的下一帧切回异步，平时不在主线程上等。
  - 同步 present 只有在 app 收到 `Resized` 时当场画一帧才完全生效（Ghostty 的 display 回调就是这样）。【事实】`Session::resized` 现在就在 `Resized` 事件里当场画一帧（`render`），不等 about_to_wait；窗口被遮挡时只让内核 reflow，不画。
  - 自动测试只能检查 layer 的设置（不开窗口，直接建一个 CAMetalLayer）；效果要用户在真实窗口里拖动确认，步骤见 §8.2 C。
- ScaleFactorChanged：重算度量（字号像素 = pt × scale）→ 清空图集和缓存 → 同步预热 ASCII（见 §4）→ 返回新的 (cols, rows)。
- GPU 错误和设备丢失（`gpu/mod.rs`）：
  - wgpu 30.0.1 在没有装错误处理器时，遇到未捕获的错误直接 `panic!("wgpu error: …")`【事实，读源码】：渲染端一个会触发校验错误的 bug 就会让整个终端崩溃，所有 tab 的会话一起丢。
  - `GpuContext::new` 装上自己的处理器，行为由 `GpuErrorPolicy` 决定，默认跟构建走：
    - debug 构建和测试：`Panic`，和 wgpu 默认一样，问题不会被藏起来；
    - 发布构建：`Log`，记一条 error 日志（内存不足、校验、内部、映射失败四类各自限频，每秒最多一条）、计数，继续运行。出错的那条命令被 wgpu 丢掉，这一帧可能画坏，之后的帧照常画。
    - 环境变量 `SOTTY_GPU_ERRORS=panic|log` 覆盖默认值，不认识的值记一条警告、按构建类型处理。`cargo test --release` 默认走 `Log`，校验错误只计数、测试照样通过，所以跑发布构建的测试要加 `SOTTY_GPU_ERRORS=panic`。也可以在发布版里临时设成 `panic` 来定位问题。
  - 设备丢失（`set_device_lost_callback`）：记日志，记下 wgpu 给的原因，再调每个渲染器的 waker（和字形、图片就绪用的是同一个，app 收到 `RenderWake`）。app 被唤醒后用 `Renderer::gpu_device_lost()` 查询（`Some(原因)` 表示丢了，渲染不会恢复；原因只写日志），提示用户重启；文案和展示归 sotty-app。用 waker 是因为 app 空闲时不画帧，只在画帧后查询的话，空闲时丢了设备要等用户下一次操作才发现（sotty-aa 的要求）。
    - `GpuContext` 是所有窗口共享的，每个渲染器建好时把自己的 waker 登记上去（只存 Weak，窗口关了自然失效）；设备已经丢了以后才登记的立刻唤醒。
    - lost 回调可能在 wgpu 的内部线程上触发，waker 在锁外调；app 的 waker 只往 EventLoopProxy 发一条事件。`Renderer::gpu_error_count()` 返回发布构建里累计的错误数。不重建设备【用户可以推翻】：Apple Silicon 上 GPU 不会被拔掉，wgpu-hal Metal 只在命令缓冲耗尽之类的少数情况报设备丢失。
  - 设备丢了以后（复查员实测过：之前画一帧要上传新字形时，会在 `atlas/upload.rs` 映射 staging buffer 的 `expect` 处 panic；debug 构建会先在错误处理器里 panic，展开时再报错、再 panic，进程 abort）：
    - `begin_frame_at` 开头查到设备丢了，这一帧什么都不做，不碰 GPU，`present` 返回 `Skipped(SkipReason::DeviceLost)`。sotty-app 的 `needs_another_frame` 对它返回 false，不会再请求重绘；
    - 字形上传的 staging buffer 映射失败时，这批字形丢掉，计一次错误（`atlas/upload.rs` 的 `flush` 返回 false）。只在"设备已经无效、丢失回调还没来"的空档里会走到；
    - pane 实例的暂存块映射失败时同样处理：这次上传丢掉、计一次错误，下次整块重传，行槽表也重传（`PaneView::upload`）；
    - `read_offscreen` 返回 None，映射回调不再 `expect`；
    - 丢失以后再报的错误（改尺寸、换字体时建资源等）是丢失的后果，debug 构建也只计数、不 panic。
    - 【事实，读 wgpu-core 30.0.1 源码】真的丢失时 wgpu 当场调丢失回调；`device.destroy()` 只把设备标成无效，要等队列里的工作做完、下一次 poll 时才调。所以测试里 destroy 之后要 poll 到回调来了再往下走；destroy 之后马上画帧，debug 构建仍会 panic（错误先于丢失回调到达），这个空档只有 destroy 才有，Sotty 自己不调 destroy。
  - wgpu 自己会 panic、我们的处理器拦不住的地方【事实，读 wgpu 30.0.1 源码】：
    - `Device::poll` 返回的错误除了超时和提交序号不对，其他（例如设备丢失）都走 `handle_error_fatal` 直接 panic（`wgpu/src/backend/wgpu_core.rs:1924`）。渲染路径不调 `poll(Wait)`，只有 `read_offscreen`（测试、截图、压测）调；它在开头查了设备丢失，但读回过程中才丢的话仍会 panic。
    - 队列的 PendingWrites 开始录制时 `begin_encoding(..).unwrap()`（`wgpu-core/src/device/queue.rs:499`）。【推断】`write_buffer` / `write_texture` 时 Metal 建不出命令缓冲（wgpu-hal 报设备丢失的三种情况之一）就会在这里 panic，发生在丢失回调之前。
    - 这两处要改只能改 wgpu，先记下来。
  - 测试：
    - `gpu` 模块的单元测试：`Log` 下故意写出界触发校验错误，不 panic、计数加 1，连续 6 次只记 1 条日志；`Panic` 下 `should_panic`；`device.destroy()` 之后能查到设备丢失、原因是 `Destroyed`；
    - 单元测试：设备丢失时登记的两个 waker 各被调一次，已经释放的不调，丢失之后才登记的立刻调；
    - `tests/it/gpu_errors.rs`：`Log` 下离屏渲染器出错之后，计数加 1，下一帧和出错之前逐像素一样；离屏渲染器的设备被 destroy 后它的 waker 被调；
    - 设备丢失以后（两种策略各一次）：带新字形、新图片的帧都返回 `Skipped(DeviceLost)`，不再增加错误数；直接丢弃 `Frame`、读回、改尺寸、换 scale 都不 panic；
    - destroy 之后马上画一帧要上传新字形的（`Log`）：不 panic，错误数增加；`atlas/upload.rs` 的单元测试：设备无效时 `flush` 返回 false，这批清空；`gpu` 的单元测试：`Panic` 策略下丢失以后的校验错误只计数。
    - 变异检查：去掉限频、计数、记下设备丢失、调 waker、渲染器登记 waker、丢失后登记立刻唤醒中的任何一项，把 Weak 换成强引用，把两种策略对调；去掉帧开头的跳过、把映射改回 `expect`、映射失败时不清空、不计数、丢失以后的错误照样 panic、读回去掉判断并改回 `expect`，都会让测试失败。

### 7.3 帧调度：Fifo 按需渲染

- `PresentMode::Fifo`，`desired_maximum_frame_latency = 2`。改成 1 能降低输入延迟，但可能掉帧，需要实测后再定。
- app 用 `ControlFlow::Wait`，只在以下情况调用 `window.request_redraw()`：
  - PTY 有输出（PTY 线程用 AtomicBool 去重，再通过 `EventLoopProxy` 发唤醒）；
  - 键鼠输入、焦点、选区、预编辑、悬停变化；
  - `waker` 被调用（字形光栅化完成）；
  - 到了 `next_wakeup()`（光标闪烁、有闪烁文字时的文字闪烁，用 `ControlFlow::WaitUntil`）；
  - `render` 返回了 `NeedsRedraw`。
- 在 `RedrawRequested` 里：先锁内核，`snapshot`，放锁，再 `render`。【事实，原型观测】macOS 上 `RedrawRequested` 跟着 display cycle 走，所以 PTY 刷屏时最多每次 vsync 渲染一帧，damage 在内核里累积，不会空转。
- `render` 内部的顺序：
  1. 排空光栅化结果；
  2. 应用快照 damage 和渲染端自己的 damage；
  3. 构建脏行；
  4. 上传；
  5. **最后才 acquire** drawable，然后 encode、submit、present。
  
  acquire 放在最后，是为了让 CPU 工作和等 drawable 重叠（【实测】原型里 acquire 是窗口模式的主要耗时）。
- **快照总是被完整吸收**：第 1–4 步（排空结果、应用 damage、构建、上传到 GPU 缓冲）每次都照常执行，吸收完立刻 `snap.damage.clear()`，只有第 5 步会被跳过。所以从遮挡或 Lost 恢复之后不会留下旧行。按 sotty-core 的约定，即使渲染端没吸收，变化也会累加到下一次快照，不会丢。
- Occluded：只是不 acquire、不 present，也不忙等，返回 `Skipped(Occluded)`；PaneView 的 CPU 和 GPU 数据都已经是最新。收到 `WindowEvent::Occluded(false)` 后 app 再请求一帧，直接 present 现有实例，不需要重建。
- Outdated / Lost：重新 configure，再试一次；还是失败就返回 `NeedsRedraw`（数据同样已经更新）。
- Timeout：返回 `Skipped(Timeout)`，规则同上。
- `sync_held`（DEC 2026 同步更新中）是唯一不吸收的情况：内核这时什么都没写，渲染端跳过整帧。
- 【实测，examples/window.rs】窗口第一帧 `get_current_texture` 返回 Occluded，快照照样被吸收；收到 `WindowEvent::Occluded(false)` 后第二帧正常 present，之后空闲不出帧。
- 空闲时（没有输出、光标不闪）：0 帧，0 次唤醒。

### 7.4 UI 图层（tab 栏、侧栏、会话面板）

orchestrator 和 sotty-aa 已确认（2026-10-20），下面是要实现的接口。tab 栏的视觉和状态以 `sotty-app.md` §6.4 为准。第一版 tab 栏画在内容区顶部（保留标准标题栏），grid_rect 是 tab 栏以下的区域；坐标仍允许从 y = 0 开始，以后放进标题栏不用改接口。

**帧组装：构建器。**

```rust
let mut frame = renderer.begin_frame();            // 排空字形结果，不 acquire
frame.pane(&mut pane, &mut snap, grid_rect);       // grid_rect：逻辑像素，允许从 y = 0 开始（透明标题栏）
frame.ui(&ui_list);                                // 画在网格之上
let outcome = frame.present();                     // 到这里才 acquire 和 present
renderer.grid_size_for(rect) -> GridSize;          // app 按布局算每个 pane 的网格
```

- **`frame.pane()` 调用时就吸收快照并清 damage**，实例和上传都在这时完成。之后 `present` 失败、或者 `Frame` 被直接 drop 没有调用 `present`，都不丢更新：下一帧会 present 已经建好的实例。字形上传录在 Frame 的 encoder 里，drop 时也要提交。这一点要有测试。
- 旧的 `render(pane, snap)` 保留为简写。

**UiList：保留式。** app 持有，只在 UI 状态变化时重建（generation 加 1）；渲染器看到 generation 没变就复用上次的 GPU 数据。

```rust
let mut ui = UiList::new();
ui.rect(rect, RectStyle { fill: Some(rgba), border: Some(Border { width: 1.0, color }), radius: 6.0 });
ui.text(origin /* 基线左端 */, "zsh — ~/项目", &TextStyle { font: UiFont::System, size_pt: 12.0, weight: Weight::Medium, color },
        TextLayout { max_width: Some(160.0), overflow: Overflow::Ellipsis });
ui.push_clip(rect); /* ... */ ui.pop_clip();
ui.hairline(rect, color);                          // 恰好 1 物理像素宽的分隔线
ui.icon(rect, Icon::Close, color);                 // Close、Plus、Chevron、Dot、Warning（三角加叹号）、Check（勾，看过的 done）、
                                                   // Expand / Collapse（右上左下两个朝外 / 朝里的斜箭头，pane 放大和还原）、
                                                   // ChevronRight（Chevron 转 -90°，收起的组）、Hand（举起的手，Needs Attention 组标题）、
                                                   // Folder（文件夹轮廓，按文件夹分组时的组标题）
ui.image(rect, &thumb, radius, alpha);             // UiImage 整张缩放到 rect，切圆角、乘 alpha
ui.shadow(rect, radius, Shadow { radius: 12.0, offset_y: 4.0, color }); // 圆角矩形投下的柔边阴影
let anim = ui.animated();                          // 动画区：单独的子列表
anim.icon(rect, Icon::Spinner, color);             // 相位由渲染器按时钟推进，见下
```

- 坐标一律用逻辑像素，渲染器负责乘 scale。**rect 的四条边都对齐到物理像素**（四舍五入），所以相邻的 rect 不会出现缝或重叠；要精确 1 物理像素的线用 `hairline`（sotty-aa 的要求：2x 屏上 0.5 逻辑像素靠对齐规则不可靠）。
- **动画区**：转圈这类随时间变化的元素放进 `ui.animated()`。app 只放一次，不用每帧重建；渲染器按时钟算相位，只重建这个子列表，tab 栏其余部分复用 GPU 数据。spinner 按 120 fps 请求重画（与 sotty-app.md §6.4 一致，实际不超过屏幕刷新率），`renderer.next_wakeup()` 返回下一次需要重画的时间，app 用 `ControlFlow::WaitUntil` 等它。动画区为空时返回 None。**契约**：已经过去的时间也照常返回（deadline 按帧开始时间算，app 读到时往往已经过去，这时应当立刻重画）；只有窗口被遮挡、app 调用了 `renderer.set_occluded(true)` 期间返回 None，防止空转。为了让 golden 测试结果确定，时钟可以由调用方传入：`renderer.begin_frame_at(now)`。
- **文字测量**：`renderer.measure_text(text, &style, layout) -> TextMetrics { width, ascent, descent, truncated }`，不需要 Frame，可以随时调用。带 `max_width` 和 `Ellipsis` 时返回截断后实际画出的宽度，app 据此放关闭按钮、算点击区域（命中测试归 app）。`ui.text(...)` 也返回同样的 `TextMetrics`。只拿到 `&mut UiList` 的画图函数用 `ui.measure(text, &style, layout)`：只量不画，结果和接着调 `ui.text` 一样，靠右对齐时先量宽度再定 x。
- **举起的手**（`Icon::Hand`，2026-10-26，侧栏分组 §3）：线条画，形状照示意页 groups.html 第 2 节用户选的那只，在 12×12 的格子里由四根手指（竖线加半圆指尖）、两段三次曲线（小指外缘弯到手腕）和拇指（斜线、圆弧指尖、折回食指根部）组成，shader 里按 SDF 画。线宽是别的图标的 0.7 倍（12 pt 下 1.05 pt，和示意页一样），手指 1.5 格宽，线再粗指缝就没了。2x 下四根手指分得开；1x 下一根手指 1.5 px，指缝不到半个像素，手指糊成一块带条纹的，轮廓和拇指还看得出。测试：`tests/it/ui.rs` 的 golden（`group_icons_1x.png`、`group_icons_2x.png`），另外断言指尖在上、拇指在左下、手掌中间是空的、2x 下手指分开、左右不对称（出错的三角是对称的，不撞形）；`ChevronRight` 逐像素等于 `Chevron` 转 90°。
- **文件夹**（`Icon::Folder`，2026-10-26，按文件夹分组的组标题，放在折叠箭头后面）：12×12 的格子里一条闭合折线，左上角的标签比主体上沿高 1.5 格，右边斜着接下去；不填色，线宽和 Chevron 一样（1.5 pt）。测试：`tests/it/ui.rs` 的 golden（`folder_icon_1x.png`、`folder_icon_2x.png`，和 Chevron 并排），另外断言是轮廓（中间空）、最上面一行的墨迹只在左半边、右边比标签低、底边横跨大半、不太扁。变异 6 个全被抓到：画成 Chevron、没有标签、实心、标签在右边、线变细、压扁。
- **字体**：第一版只有 `UiFont::System`（系统 UI 字体）和 `UiFont::Mono`（网格字体）。用 CoreText `CTLine` 排版，回退由 CoreText 处理。硬性要求：tab 标题里的中文目录名、Claude 设进标题的 `✳` 和盲文 spinner（U+2800 段）都要正确显示，要有离屏 golden 测试。
- **agent 状态的标记**由 app 用图元组合（对应关系在 sotty-app.md §6.4），渲染器只提供图元。最终视觉由用户定。No sparkles。

  | 状态 | 图元 |
  |---|---|
  | working | `Icon::Spinner`（8 根辐条，每秒 8 步，最亮的一根每步顺时针挪一格，往回第 k 根的不透明度乘 1 − 0.8k/8；shader 按角度只算离像素最近的那一根，2026-10-26），放在动画区 |
  | blocked | `Icon::Dot`，强调色 |
  | done 且未读 | `Icon::Dot`，中性色 |
  | done 已读 | `Icon::Check`，text_dim |
  | error | `Icon::Warning`（三角加叹号）：不只靠颜色区分，照顾色弱用户 |
  | 带进度 | tab 底部用 `rect` 画进度线 |
  | idle | 不画 |

- **图和阴影**（2026-10-26，拖 tab 长成小窗用，见 §7.8）：
  - `Renderer::create_ui_image(w, h, rgba)` 把预乘 alpha 的 RGBA8 传成纹理，返回 `UiImage` 句柄。复制只是多一个引用，最后一个引用（包括还留着它的 UiList）没了纹理就释放。只有一级，没有 mip。GPU 设备丢了不重建，app 留着像素，换了渲染器再传。
  - 宽或高是 0、超过设备的最大纹理边长、字节数和宽高对不上时，记一条警告，换成 1×1 的透明图（`size()` 是 (1, 1)）。不夹到最大边长：那样要重新采样像素，缩略图本来就远小于上限。原来这几种情况 debug 下 panic，发布构建报 wgpu 错误、画这张列表的那一帧整帧作废。
  - 释放（2026-10-26 复查）：渲染器按列表 id 缓存实例缓冲和图的纹理，原来列表丢掉以后要再画 600 帧（`UI_CACHE_TTL`）才老化掉，30 张临时列表各挂一张 16 MiB 的图，丢掉以后还占着 484 MiB。现在 `UiList` drop 时把 id 记在测量器共享的列表里，渲染器下一帧开始时清掉这些缓存；不 drop、只是不画的列表照旧按 600 帧老化。列表画在别的渲染器（不是建测量器的那个）上时，那边的缓存也照旧老化。
  - 【实测】渲染器放掉纹理以后，phys_footprint 过约 0.25 s 才降下来，一次降一大截。`tests/ui_image_memory.rs`：20 张 8 MiB 的临时列表丢掉以后，两帧之内渲染器不再拿着图，3 s 内 footprint 降回去（连跑 15 次都过）；一直留着的列表连换 20 次图，footprint 不涨。
  - `ui.image(rect, &img, radius, alpha)`：和别的命令按调用顺序叠，受裁剪区域限制，线性过滤。
  - `ui.shadow(rect, radius, Shadow)`：只画阴影，形状另外画。边上是阴影色的一半，往里 `Shadow::radius` 到满，往外到 0（smoothstep），整个往下挪 `offset_y`。用来让 tab 交给系统拖动图像（自带阴影）时不跳。
  - 实现：UI 管线加了 group 1（图的纹理和采样器），没有图的 draw 绑一张 1×1 的空图。一张列表的实例按图切段，每段在图之前绑上这张图，段里别的实例不读纹理；n 张图是 n + 1 次 draw。阴影和图都是 UI 管线里的一种实例。
- 渐变第一版不做。
- **IME 预编辑按 pane**：`pane.set_preedit(Option<Preedit>)`；`renderer.ime_cursor_area(&pane) -> Rect`（逻辑像素，已经计入 grid_rect 的偏移和预编辑的宽度），app 直接交给 `Window::set_ime_cursor_area`。

**实现（内部）**：单独一条 UI pipeline，和网格共用 bind group 里的图集。圆角矩形、描边、圆点、spinner 的辐条在 fragment shader 里用 SDF 画，边缘抗锯齿。UI 文字按字形缓存，键是字体 id、glyph id 和 1/4 像素的亚像素位置，放进同一张 mask 图集，和网格的 cluster 键互不冲突。绘制顺序：网格 → UI，同一个 render pass，两次 draw。

### 7.5 主题

渲染端用到的颜色全部收在 `sotty_render::theme::Theme` 里，切主题不用改代码：

- `terminal`：默认前景、背景、光标、光标下文字、选区、16 个 ANSI 色。通过 `theme.palette()` 交给内核（`TerminalCore::set_palette`），因为 OSC 4/10/11/12 的查询由内核应答；256 色里 16–255 仍是 xterm 的色立方和灰阶。
- `ui`：tab 栏、分隔线、文字、agent 状态色（blocked、done、error）、浮层状态条。app 画 UiList 时从 `renderer.theme().ui` 取。查找高亮的两个颜色由渲染器画网格时自己取（§5.10）。
- `RenderConfig::theme` 设初始主题，`renderer.set_theme(theme)` 运行中切换；切换时 app 还要对每个终端调用 `set_palette(&theme.palette())`，并重建 UiList。
- `Theme::dark()` 是第一版默认值，除 4 号蓝和 12 号亮蓝外和 xterm 默认调色板逐个相同（有测试保证）。`Theme::light()` 前景对背景的对比度 ≥ 7，ANSI 色（7、15 除外）≥ 3，等用户决定第一版是否跟随系统外观。
- 主题文件（TOML，schema 见 docs/research/theming.md §10.2）由 `Theme::from_toml(src, &ThemeOverrides)` 解析。自带主题放在 `crates/sotty-render/themes/`，用同一个解析器加载，列表是 `theme::builtin_themes()`；按名字找主题归 app。
  - 宽松解析：只有 TOML 语法错、`[terminal]` 的必填项（前景、背景、16 色）缺失或写错才整份失败；其余问题（可选项写错、不认识的键、明确写的颜色对比度不够）记成 `ThemeProblem`，主题照常生效。
  - `config.toml` 的 `[colors]` 由 `ThemeOverrides::from_table` 解析，先合并再推导，覆盖了背景，推导色也跟着变。
  - `[ui]` 缺的颜色从 `[terminal]` 推导。前三条来自 theming.md §10.2，其余是实现定的值【决定，sotty-31】：

    | 键 | 推导 |
    |---|---|
    | chrome_background | 深色：background 往 text 混 4%；浅色：往黑混 4%（§10.2） |
    | text_dim | foreground 往 background 混 40%（§10.2） |
    | accent、status_blocked / done / error | palette[4]、[3] / [4] / [1]（§10.2） |
    | chrome_background_inactive | chrome 和 background 各一半（直接等于背景时，浅色主题失焦的 tab 栏和活动 tab 一样白） |
    | tab_active_background | chrome 往 text 混 8% |
    | tab_hover_background | chrome 往 text 混 6% |
    | border | chrome 往 text 混 18% |
    | close_hover_background（不对用户开放） | tab_active 往 text 混 10% |
    | overlay_background | chrome，alpha 240 |
    | overlay_border、overlay_text | = border、= text |
    | find_match_background、find_current_background | palette[3]，alpha 90 和 166（不用 accent：选区色常常也偏蓝） |
    | text | = foreground |

    "往 text 混"的 text 是明确写的 `ui.text`，没写就是 foreground。
  - 失焦时活动 tab 要认得出来：tab_active 和 chrome_background_inactive 的对比度至少 1.1。不够时调推导出来的那一方：优先调失焦底色（活动 tab 是主题的重点，而且常常已经是纯白、纯黑），先往远离活动 tab 的方向，到头不够再往另一边；失焦底色是主题写明的（或者怎么调都不够）才用同样的办法调活动 tab；两者都写明、调不开就记一条问题。失焦底色是推导色时一定能拉开：推到纯黑或纯白，和任何颜色的对比度都超过 4.5。Sotty Light 的中点 #f6f6f8 对白色活动 tab 只有约 1.08，会被拉到 1.1。
  - 对比度下限（WCAG）：text 对 chrome、tab_active 和失焦的 chrome ≥ 4.5，text_dim、accent、状态色对 chrome 和失焦的 chrome ≥ 3。推导出的颜色不够时调亮度，取刚好达标的最小调整：先往主题的方向（深色往白、浅色往黑），到头也不够（中灰背景，例如 #808080 上白字最多 3.9:1）再往另一边；两边都不够（text 要同时压在一深一浅两种背景上）就记一条 ThemeProblem。明确写的颜色不动，不够也只记问题。
  - ThemeProblem 的 message 会原样显示给用户，用英文（小写开头的短句，不加句号），路径前缀由 app 加。
  - 明暗用 `sotty_core::Appearance`：`[meta] appearance`，没写时按背景亮度判断（`Appearance::from_background`），通过 `palette()` 交给内核应答 DSR 996。
- 深色主题的蓝（用户已定，先救急）：xterm 的 4 号蓝 `#0000EE` 在黑底上对比度只有 2.2:1，换成 `#4466FF`（黑底上 4.6:1，白字 `#FFFFFF` 压在它上面 4.6:1）。12 号亮蓝原来的 `#5C5CFF` 比新 4 号暗，跟着换成 `#7F95FF`。以后做主题系统时整体重新设计。

### 7.6 透明背景

设置项 `window.background_opacity`，0–1，默认 1（orchestrator 定）。超出范围时夹到边上，并提示一条问题；不是数时用默认值，重载时保留旧值。改了马上生效，不用重启。

- **透明的范围**：只有默认背景透明，包括清屏色、pane 之外露出来的主题背景，以及分屏时 OSC 11 改过背景的 pane 的底色。
  - 程序用 SGR 设了背景色的格子、文字、光标、选区、图片都不透明，TUI 才看得清。
  - tab 栏、侧栏这些 chrome 保持原来的材质。
  - 已知的边界情况：程序显式设的背景色如果正好等于默认背景，也会透明。原因是格子背景和默认背景相同时不画实例。
  - 以后有需要再加类似 Ghostty `background-opacity-cells` 的开关。
- **等于 1 时和以前完全一样**：surface 用 Opaque，窗口 opaque、背景色是终端背景色，合成器不用为窗口做混合。
- **小于 1 时**：
  - surface 改用非 Opaque 的 alpha mode，从 wgpu 报告的能力里选（`transparent_alpha_mode`）。【事实】wgpu-hal 30 的 Metal 后端只报告 Opaque 和 PostMultiplied。选 PostMultiplied 时，它做的只是设 `CAMetalLayer.opaque = false`。
  - 窗口设成非 opaque，背景色换成 alpha 0.001 的白色（sotty-platform `set_window_background`）。Ghostty 也是这么做的。不用 `clear` 的原因：【推断】完全透明的像素上点击会穿透到下面的窗口。
  - 在 1 和小于 1 之间切换时，渲染器重新 configure surface（`Renderer::set_background_opacity`），session 再发一次 `WindowEffect::SetBackground { rgb, opacity }` 切换窗口。
  - 渲染器退回 Opaque 时（平台不支持透明），`background_alpha()` 返回 1，窗口也保持 opaque。
- **暂时退回不透明**（orchestrator 定）：两种情况下按 1 画，surface 和窗口都切回 Opaque。
  - 窗口在原生全屏里。全屏 Space 里窗口后面没有桌面，透明只会让画面变暗，还要多一份合成开销。Ghostty 也这样做。
  - 系统开了"减少透明度"（辅助功能 → 显示）。
  - 实现：规则在 appcore 的 `Session::sync_opacity`，winit 和 Swift 外壳共用（macos-shell.md §3.6 第 4a 阶段）。sotty-app 每轮 `about_to_wait` 推两样东西，没变时什么也不做：
    - 窗口在不在全屏：`set_titlebar` 的 `fullscreen`，读 styleMask 的 FullScreen 位；
    - "减少透明度"的缓存（`DisplayOptionsObserver::reduce_transparency`）。同一个观察者也缓存"减弱动态效果"，给侧栏动画用（sotty-shell.md §4.3）。
  - 每轮不问系统。"减少透明度"在建观察者时读一次 `NSWorkspace.accessibilityDisplayShouldReduceTransparency`，之后只在 `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification`（main queue）里更新。改这个设置时 Sotty 多半不在前台，通知同时负责叫醒事件循环。进出全屏时都有 Resized，事件循环会醒。
  - 退回期间改配置不切换；恢复以后用最新的配置。
- **从透明回到不透明晚一帧切**（a5b 复查提出，2026-10-22）：
  - 【推断】屏上那一帧的默认背景是预乘过的半透明色。layer 的 opaque 随 CA 事务生效，可能比新的一帧先到，这时那一帧被当成不透明合成，暗一帧。窗口的 opaque 也一样。配置改回 1、进原生全屏、打开"减少透明度"都会这样。
  - 隔一帧（以前玻璃侧栏的开关也这样做）：
    - 改的当下：渲染器的不透明度改成 1，但用 `see_through` 撑住 surface 的非 Opaque 模式；不发窗口背景，模糊留着；要一帧。
    - 第一帧按不透明画（alpha 是 1），layer 和窗口还是非 opaque，再要一帧。
    - 第二帧开头切：surface 回到 Opaque，发窗口背景（opacity 1），撤掉模糊。
  - 反过来变透明时，屏上那一帧本来就不透明，被当成非 opaque 合成也一样，所以当场切。
  - 【实测】离屏测试 `going_opaque_draws_one_opaque_frame_before_the_layer_turns_opaque`（真的 CAMetalLayer）：改动前，改回 1 的当下 layer 就是 opaque、窗口背景已经发出，测试失败。会不会真的暗一帧，取决于合成器，离屏看不到，交给手动看。
  - 【实测】6 个变异都被抓到：当场切、不要下一帧、切的那一帧不发窗口背景、模糊不留、`see_through` 不看这个状态、第一帧就切。
  - a5b 复查补的两处（2026-10-22）：
    - 改的当下 surface 一次也不 configure（每次 configure 都要重设 layer）。不透明度改成 1 之前先打开 `see_through`，否则会先切到 Opaque、再切回来，多两次 configure，画面结果不变。测试用渲染器的 configure 计数（`surface_configure_count`）守住。
    - 窗口背景和上次发的一样时不重发（`send_background`）。例如 0.5 → 1 → 0.5：1 还在等下一帧、没有发出去，回到 0.5 时窗口本来就是 0.5。
  - 【实测】这两处的 4 个变异都被抓到：去掉先开 `see_through`、总是发、发了不记、alpha mode 切换时不计数。
  - 手动验收：`background_opacity` 在 0.5 和 1 之间来回改（存配置文件），以及进出原生全屏、开关"减少透明度"，看切回不透明的那一下有没有一帧变暗。
- **混合：帧缓冲存预乘 alpha**。
  - 所有管线都用 `PREMULTIPLIED_ALPHA_BLENDING`，清屏色写成 (bg × a, a)。文字按覆盖率 c 画上去以后，像素是 (fg·c + bg·a·(1−c), c + a·(1−c))。合成器按预乘公式叠到桌面 D 上，得到 fg·c + (1−c)·(bg·a + D·(1−a))，正好是"文字画在半透明背景上"，边缘不发黑也不发白。
  - 【推断，依据是 Core Animation 按预乘 alpha 合成 layer 内容】wgpu 的 "PostMultiplied" 在 Metal 上实际按预乘合成，和我们写进去的数据对得上。别的平台的 PostMultiplied 可能真是直通 alpha，所以只在 macOS 上接受它。
  - OSC 11 的底色用不混合的替换管线画（`fill_pipeline`）。用混合管线的话，它会叠在同样透明的清屏色上，alpha 变成 1 − (1 − a)²。这条管线在不透明度小于 1 时就建好（建渲染器时，或者 `set_background_opacity` 切过去时），不在画帧时现场编译；建好以后不释放。
  - 不透明度一进渲染器就量化到 1/255（`quantize_opacity`，在不分平台的 `opacity.rs` 里，sotty-render 导出，设置窗口也用它），之后 surface 用不用 Opaque、清屏色、底色矩形都按这个值判断。
    - 底色矩形的颜色是 8 位顶点颜色，清屏色也用同一个量化后的值，两处才一样。【实测】GPU 把清屏色的浮点 alpha 转成 8 位时，k + 0.5（k ≥ 128）取 k，CPU 的 `round` 取 k + 1，不量化的话两处差 1（`osc11_pane_fill_is_translucent_too` 用 128.5/255 守住）。
    - 比 254.5/255 大的值（例如 0.999）算 1：surface 是 Opaque，窗口也 opaque。以前 surface 按原值判断成透明、背景却按 1 画，两边不一致（复查 a5b 提出）。
  - 带 alpha 的 `[ui]` 颜色叠在透明的清屏色上会透出一点桌面。例如 overlay_background 的 alpha 是 240，在 a = 0 时会透出约 6%。现在先只记下，不处理。
- **分屏变暗**：失焦变暗那层黑色半透明矩形画在透明背景上时，pane 会更暗、也更不透明（alpha 从 a 变成 a + (1−a)·d，d 是变暗的浓度）。这就是物理上"黑纱盖在玻璃上"的结果，暂时不另做处理。`unfocused_split_fill = "background"` 时，盖的是主题背景色本身（不乘 background_opacity），失焦的 pane 同样变得更不透明，看起来像盖了一层浓度为 d 的主题色。
- **测试**（离屏，不开窗口）：
  - `tests/it/transparent.rs`：
    - 透明帧按预乘公式叠到白、黑、橙三种纯色桌面上，和"背景先和桌面混好、再不透明渲染"逐像素比，差 ≤ 2。文字边缘、emoji、SGR 背景、选区都在比较范围内。两种错误的合成方式（预乘数据当直通 alpha 读、直通 alpha 当预乘读）都对不上。
    - 只有默认背景透明。
    - OSC 11 的底色不叠两层。
    - 实心光标不透明。
    - 热切换以后和新建的渲染器逐像素一样。
    - 对比图写到 `$CARGO_TARGET_TMPDIR/transparent/`。
  - `tests/it/surface_layer.rs`：真的 CAMetalLayer 上，0.9 时 layer 非 opaque，能 present；切到 1 回到 opaque，配置和默认路径一样。
  - sotty-appcore `background_opacity_reloads_without_restart`：
    - 在 1 和小于 1 之间来回重载，layer、渲染器和窗口背景效果一起切换；
    - `set_force_opaque` 退回不透明，期间改配置不切换，恢复以后用新值。
  - 全屏和"减少透明度"的检测要真实窗口和系统设置，手动验收。
- **开销**：
  - 离屏渲染的开销：`render-bench steady --opacity 0.9`，和 1 对比。【实测，2026-10-21，M5，机器不安静（loadavg 5–6，WindowServer 20–41%、WeChat 约 20%），4800×2880、400×120、full】两个值交替各跑 3 遍，取中位数：
    - opacity 1：p50 1.822 ms，p99 2.754 ms；
    - opacity 0.9：p50 1.816 ms，p99 2.319 ms；
    - 没有差别，p99 的波动是噪声。透明只改了清屏色；这个 bench 每个格子都设了背景色，也走不到底色的替换管线。
  - 建替换管线的耗时：【实测，2026-10-22，M5，debug 构建，离屏】从 1 第一次切到 0.9 时 `set_background_opacity` 用 6.3–8.5 ms（5 个新进程各量一次），之后再切 0。这一下发生在启动或配置重载时，不在画帧里。Metal 的着色器缓存在进程之间可能是热的，冷启动可能更慢。
    - 【实测，2026-10-22，release 构建，同样口径，2560×1600 像素】5 个新进程：第一次从 1 切到 0.9 用 0.89–1.62 ms，切回 1 用 0.38–0.76 ms，再切到 0.9 用 0.39–0.78 ms。量的时候机器负载 13–36（别的会话在编译）。release 下建管线加一次 configure 不到 2 ms，所以替换管线不预建。
  - 不透明时和改动前完全一样：【实测】opacity 1 时，一个 pane、一个 pane 加 OSC 11、两个 pane 加 OSC 11 三个画面离屏渲染的 RGBA，和 d58b476d 逐字节相同。
  - 窗口合成多出来的开销：`experiments/glass-bench`（配置见它的 README），用户 2026-10-21 用电池跑了一轮（`results/20261021-222931`，没测功耗，也没测接电源）。full 状态（每个 vsync 整屏重画），每个配置 3 次，每次 60–61 s：

    | 配置 | WindowServer CPU 中位数 | 每 1000 帧折算（WindowServer CPU% ÷ (帧数 / 1000)） |
    |---|---|---|
    | A 纯色侧栏，不透明 | 35.0%（不可信，见下） | 6.4（只有 rep0 可信） |
    | B 玻璃侧栏在 Metal 层旁边 | 44.5% | 6.1–6.4 |
    | C 玻璃侧栏盖在 Metal 层上 | 44.0% | 5.9–6.1 |
    | D 透明 0.9 + `NSVisualEffectView` | 36.0% | 4.3–5.2 |
    | E 透明 0.9 + `NSGlassEffectView` | 32.3% | 4.4–4.6 |
    | T 透明 0.9，不模糊 | 39.2% | 5.0–5.4 |

    - T 是按窗口背景 `.clear` 测的（glass-bench `main.swift:279`），Sotty 用的是 alpha 0.001 的白色，见 glass-bench README。
    - A 的 rep1、rep2 只上屏了 5004 和 3083 帧（别的 full 都是 7069–7317 帧），最大帧间隔 8.3 和 16.7 ms。【推断】中途有帧没有上屏，原因不明，所以这两次不算。
    - E 的 spinner rep1 只有 366 帧，别的 spinner 都是 479–488 帧，【推断】是同一类异常。
    - 和直觉相反：按帧折算，D、E、T 比 A 低 17–32%（【实测】按 `runs.jsonl` 算：D 4.33–5.19、E 4.37–4.60、T 4.97–5.35，A rep0 6.41）。原因不明，而且基线 A 只有 1 次可信。
    - idle 和 spinner 两种状态，各配置的差别都在噪声里。
    - 【推断】玻璃侧栏和透明背景都没看到额外的合成开销。只有一轮、只用电池、机器上还有别的程序，不能当成结论。
- **还没做**：
  - 模糊已经做了（`window.background_blur`，见 §7.7）。
  - Swift 外壳（macos-shell.md）的窗口要做同样的切换。
  - Import 映射 Ghostty 的 `background-opacity`。
  - Settings 里的滑杆。

手动验收（真实窗口，由用户亲手操作，不用脚本发事件）：

1. `~/.config/sotty/config.toml` 的 `[window]` 下写 `background_opacity = 0.85`，启动 `cargo run -p sotty-app --release`。窗口后面放一张颜色鲜艳的图。终端背景应当透出桌面，tab 栏不透明。
2. 运行 `printf '\e[41m red \e[0m plain\n'`，红底的格子不透明，plain 后面的空白透明。
3. 在白色和黑色桌面前分别放大看文字边缘（辅助功能的缩放，或者截图后放大），应当没有黑边或白边。
4. 选中一段文字，选区不透明；光标设成实心块，光标格子不透明。
5. 窗口开着时把配置改成 1，保存：窗口立刻变成不透明，和以前一样。再改回 0.85，立刻变回透明。
6. 分屏，在其中一个 pane 里运行 `printf '\e]11;#402040\a'`：这个 pane 的底色同样透明，透明度和别的 pane 一样，没有比别的 pane 更不透明的色块。
7. 进入全屏（Ctrl+Cmd+F）：背景变成不透明；退出全屏后恢复透明。用绿色按钮进出全屏，结果也一样。
8. Sotty 开着、放在系统设置旁边，在系统设置 → 辅助功能 → 显示里打开"减少透明度"：Sotty 不用点它，背景立刻变成不透明；关掉后立刻恢复透明。
9. 拖动窗口、改窗口大小，透明的地方点击不应穿透到下面的应用；窗口阴影正常。

【用户手动，2026-10-22】这一组和上面"从透明回到不透明晚一帧切"的检查都还没做，用户说之后实际使用时再测。

### 7.7 背景模糊

玻璃侧栏（`[window] sidebar_glass`）2026-10-25 用户定删，背景模糊保留。玻璃的方案、测试和手动验收记录见 git 历史（这一节在 0bbc9c44 时的版本）。

- **设置**：`[window] background_blur`，默认 false，热重载。背景透明时，在终端下面垫一层 `NSVisualEffectView`（behind-window、`.underWindowBackground`、active，glass-bench 的配置 D）。只在实际的不透明度小于 1 时开：不透明度是 1、原生全屏、"减少透明度"时都不开。
  - 不用 Liquid Glass。依据是 HIG：Liquid Glass 用在控件和导航层，内容层（包括 app 背景）用标准材质（`docs/research/liquid-glass.md` §3）。
- **实现**：session 只在变化时发 `WindowEffect::SetBackdrop`（sotty.h 的 `SOTTY_EFFECT_SET_BACKDROP`）。Swift 的 `TerminalContainer`（`macos/SottyShell/Backdrop.swift`）把模糊 view 放在终端 view 下面：终端 view 的 backing layer 就是 CAMetalLayer，子 view 只能盖在 Metal 上面。模糊第一次要用时才建，不要时只是藏起来。
- **测试**：sotty-appcore `background_blur_follows_the_effective_opacity`（默认设置一次也不发；跟着实际的不透明度和暂时退回不透明走；只在变化时发），配置 `blur_setting`。
- **手动验收**：`background_opacity = 0.8`，在浅色桌面上分别看 `background_blur` 开和关；拖侧栏边缘、收起侧栏时边上不露出没模糊的桌面（§7.8 的第 5 条）。

### 7.8 tab 条和侧栏单独一层（chrome 层）

sotty-10 派（2026-10-25，用户同意）。目的：tab 上的 spinner 转、状态变时不重画网格；PTY 输出时不重画 tab 条和侧栏。开销的数字见本节最后。

- **做法**（sotty-render）：
  - 网格画在终端 view 的 backing layer（宿主给的 CAMetalLayer）上。`Renderer::add_chrome_layer` 在它上面挂一个 CAMetalLayer sublayer，tab 条和侧栏（appcore 的 `tab_ui`）画在 sublayer 上。约定写在 sotty.h 的 `SOTTY_SURFACE_CA_METAL_LAYER` 一节，ABI 不变，Swift 不用改。
  - sublayer 非 opaque，和 backing layer 一样 sRGB、Fifo，每帧清成全透明 (0, 0, 0, 0)。Core Animation 按预乘 alpha 把它叠在网格层上，网格层不挖洞。预乘的 over 满足结合律，所以结果和以前在一层里接着画一样，只差 8 位取整。
  - 大小是 appcore 的 `tabbar::canvas`：没折叠时是整条 tab 栏或侧栏，再加上开关和加号。右侧布局网格上方那一条什么都不画，不算进来，不然 chrome 层就盖住了整个窗口。
  - 摆放 `set_chrome_rect(rect)`：
    - 按物理像素取整，两条边各自四舍五入；像素位置没变时什么都不做。
    - 父层的 `geometryFlipped` 每次现读，没翻转时按父层的高度换算 y。
    - 宽或高是 0 时藏起来。x 可以是负的（侧栏滑出窗口的左边），整个落在窗口外面时也藏起来。
    - `set_scale_factor` 在同一次调用里改 sublayer 的 contentsScale、重摆。
  - drawable 按台阶取整（sotty-10 2026-10-26 定，`chrome_side`）：拖侧栏、侧栏动画时矩形每帧都变，每次 configure 都要等 GPU 做完，见本节最后的"开销"。
    - 宽和高各自向上取整到 64 px 的倍数，跨过台阶才 configure。
    - 变窄时要比现在窄过一整个台阶才缩，缩完留一个台阶的余量：在台阶边上来回拖不反复 configure。drawable 最多比矩形大 127 px。
    - 换 scale 时从头取整。
  - 拖侧栏、侧栏动画期间预留 drawable（sotty-10 2026-10-26 定，`set_chrome_rect_reserving`）：光靠台阶，拖动 900 帧里还有 56 次 configure，动画 299 次，p99 没降。
    - appcore 的 `chrome_reserve` 给出这段时间里 canvas 最宽的时候：拖动时取按下时的宽度和侧栏最宽能拖到的宽度里大的那个（拖到待收起再松手、滑走也算在这次拖动里）；动画时取侧栏全开的宽度。不拖、不滑时是 0。
    - 预留期间 drawable 只变大不变小，侧栏滑动时 chrome 层只挪位置。所以一次拖动或一次收起、展开只在开始时 configure 一次，中途窗口变窄也不缩。
    - 最后一次预留之后再留 1 s（`CHROME_HOLD`），其间又开始拖或滑就接着留。到点时 `next_wakeup_of(Layer::Chrome)` 到期，tick 排上一帧，这一帧两层都画，摆放时缩回台阶。一次手势一共 2 次 configure。
    - 接口是 `set_chrome_rect_reserving(rect, Reserve, now)`：`Reserve::None`、`Reserve::Width(pt)`（不是正数时同 None）、`Reserve::View`（见下一条）。
    - sublayer 的 bounds 和 drawable 一样大，左上角对齐矩形的左上角。drawable 正好是 bounds 乘 contentsScale，Core Animation 不缩放，不靠 contentsGravity，也不用管父层翻不翻转。
    - 多出来的右边和底边每帧清成全透明，UI 的裁剪框是矩形，越界的东西画不进去。离屏时 `read_offscreen_of(Layer::Chrome)` 照旧读矩形那么大。
    - 【实测】Core Animation 合成以后的像素离屏拿不到：CARenderer 画到 MTLTexture、`renderInContext` 都画不出 CAMetalLayer 的 drawable（CARenderer 连普通 layer 都没画出来）。所以测试证明的是 drawable 和 bounds 1:1、纹理里的内容 1:1、多出来的部分透明，屏上的样子交给手动验收第 1 条。
  - 拖 tab 时盖住整个 view（`Reserve::View`，用户 2026-10-26 选了 D：tab 拖出 tab 条时边拉边长成小窗，sotty-10 看过开销后定做）：
    - chrome 层的矩形换成整个 view，原点 (0, 0)，忽略 app 给的矩形；窗口改了大小，下一次摆放跟着改。它也算预留：期间 drawable 只变大不变小，回到 None 以后矩形回原处，drawable 再留 `CHROME_HOLD` 才缩。
    - 换成 view 大小以后头两帧要多花几毫秒（下面的开销），所以 appcore 在排序一开始（过 4 pt）就给 `View`，不等 tab 离开 tab 条：那时画面和原来一样，慢一帧看不出来。
    - 开销【实测】2026-10-26，`render-bench drag`（不挂窗口的 CAMetalLayer，120 Hz，SOTTY_LOCK_ALL 下 3 轮，数字是 3 轮的中位数）。bar 是只有 tab 条的画布，full 是整个 view：
      - 主线程 CPU 每帧 p50 在 0.33–0.44 ms，bar 和 full 没有可测的差别（轮间波动比组间差大）。
      - chrome 层 pass 的 GPU 每帧 p50：1440×900 1x 0.08 → 0.13 ms，2x 0.14 → 0.43 ms；1920×1080 1x 0.09 → 0.18 ms，2x 0.16 → 0.63 ms。
      - phys_footprint 峰值多出：1x 13–23 MiB；2x 64 MiB（1440×900）、92–106 MiB（1920×1080），和 3 张 drawable 的大小对得上【推断】，缩回后基本归还。
      - 改大小一次 0.2–0.3 ms（最大 0.9）。之后头两帧的墙钟（每帧前空 50 ms）：2x 1440×900 p50 约 2 ms（对照 0.5），2x 1920×1080 p50 约 3.6 ms、最大约 8 ms；60 次里 1 次到 30 ms。第 3 帧恢复。【推断】新尺寸的 drawable 头两次要分配。
      - 缩略图（2x 400×250）`create_ui_image` 0.08–0.30 ms，之后第一帧和没有缩略图的帧差 ≤ 0.17 ms（噪声以内）；缩放、跟着指针走每帧 GPU 多 ≤ 0.013 ms。
      - 合成【推断，代理】：离屏把两张 view 大小的图叠一遍比两张 tab 条大小的，2x 下每帧多 0.2–0.4 ms GPU。WindowServer 的实际开销【待验证】，交给手动验收（拖动时顺不顺）。
    - 最终代码复测【实测】2026-10-26 15:42–15:47，同样的 bench，SOTTY_LOCK_ALL 下 3 轮，2x（上面那组用的是草稿：缩略图走 pane 图片的管线，画布用 `set_chrome_rect` 设成整个 view）：
      - chrome 层 pass 的 GPU 每帧 p50：1440×900 bar 0.146 ms、full 加缩略图和阴影 0.467 ms；1920×1080 0.165、0.657 ms。和草稿的量级一样。
      - 换成 `View` 以后头两帧墙钟 p50：1440×900 1.5–2.6 ms，1920×1080 2.2–4.4 ms（对照 0.4–0.9），最大 11.6 ms；第 3 帧恢复。到点缩回一次 p50 0.04–0.06 ms。
      - footprint 峰值 `View` 比 bar 多 37 MiB（1440×900）、59 MiB（1920×1080），比上一组少。【推断】不挂窗口的 layer 上实际分配几张 drawable 随节拍变，真窗口里按 3 张算，上限是上一组的数。
    - drawable 只留 2 张（`frame_latency` 1）省不省、掉不掉帧，离线测不出来。【实测】同一次复测里 2 张和 3 张的墙钟（p50 约 8.0 ms，每帧都等一个 vsync）、CPU、footprint（197、236 MiB）都一样：不挂窗口的 layer 每帧都要等 drawable，3 张时也只用到 2 张。真窗口里网格层用 2 张时，取下一张 drawable 要等上一帧显示出来，阻塞主线程（macos-shell.md §1.2.1，画一帧 p99 10–16 ms）。【推断】chrome 层拖动时每帧都会这样卡主线程，换来的是一张 drawable（2x 1440×900 约 20 MiB，1920×1080 约 32 MiB，拖完就还）。所以不改，拖动期间保持 3 张。
    - 手动验收（appcore 的 D 做完以后，交给用户；Retina 屏全屏和 1440×900 的窗口各做一遍）：
      1. 窗口里开 3 个以上的 tab，其中一个跑满屏输出（`yes`）。
      2. 按住一个 tab 慢慢往下拖出 tab 条，再拖回来，来回 5 次；然后快速往外甩一次。
      3. 看：刚开始拖的那一下有没有顿；tab 长成小窗的过程顺不顺、有没有一帧跳动；小窗跟着指针走时有没有拖影或卡顿；松手时 tab 条上的画面有没有闪；交给系统拖动图像的那一刻，阴影和大小有没有跳。
      4. 有问题的话记下是哪一步、全屏还是窗口；可以用 Cmd+Shift+5 录屏。
  - 隐式动画：独立的 sublayer 改属性默认带 0.25 s 的动画（backing layer 没有）。sublayer 的 actions 给 position、bounds、contentsScale、hidden、contents、anchorPoint 都设 NSNull。【实测】不挂在窗口上的 layer 本来就不做隐式动画（actionForKey 是 nil），所以测试只能查设置，真窗口里有没有慢半拍交给手动验收。
  - 渲染器 drop 时摘掉 sublayer（`sotty_window_free` 返回前）。
  - 离屏渲染器的 chrome 层是第二张纹理，`read_offscreen_of(Layer::Chrome)` 读回。
  - UI shader 的 globals 加了 `origin`：chrome 层上的位置和裁剪框都减去层的原点，tab_ui 照旧用窗口坐标。
  - 两层各有自己的动画时间和退避。`next_wakeup` 取两层里早的那个，`next_wakeup_of(layer)` 只看一层。
  - 图片只画在网格层，图片缓存只按网格层的帧数老化。不然 spinner 转着时，网格上还在显示的图片会被当成很久没用而淘汰。
- **configure 和别的线程的提交互斥**：
  - 【读源码】wgpu-core 30 的 `configure_surface` 先等 GPU 做完，再要求队列是空的，不空就报 "Failed to wait for GPU to come idle"，这次 configure 作废（debug 构建和测试里 panic）。
  - 拖动缩略图在后台线程画（appcore `thumbnail.rs`），和窗口共用 `GpuContext`。它正好在中间提交，就会碰上这个错误。
  - 【实测】main 上改窗口大小也会碰上（只改网格层大小的测试 3/3 失败），只是改大小的时候正好在画缩略图的情况少。chrome 层在侧栏滑动、拖宽时每帧都改大小，这才常常碰上：appcore 的 `windows_send_the_tab_list` 先拖 tab、再收起侧栏，全量跑时 2/2 失败。
  - main 上碰上以后的样子（【实测】2026-10-26，main 0bbc9c44，发布构建的 `GpuErrorPolicy::Log`，不挂窗口的 CAMetalLayer，另一个线程一直在同一个 context 上画）：
    - 改小时撞上：drawable 停在原来的大尺寸，之后的帧照常 present，没有新的错误。只多一行日志。
    - 改大时撞上：drawable 停在原来的小尺寸。之后每帧报 2 个校验错误（`set_scissor_rect` 超出 render target），整帧的命令作废，但照样 present。这个状态一直持续到下一次 configure 成功（再改一次大小就好了）。【推断】这段时间窗口内容不更新，屏上是没画过的 drawable，真窗口里是旧画面还是空白没看过。
    - 新窗口建渲染器时撞上：surface 一次都没配好，之后每次取 drawable 都在 wgpu 里 panic（"Surface is not configured for presentation"，不受 Log 策略管）。10 帧里 10 帧 panic，改一次大小以后恢复。【读源码】发布构建里 sotty-ffi 的入口 `catch_unwind`，记一条 "panicked" 日志，进程不崩；debug 构建不拦，panic 穿过 extern "C" 会 abort。
    - 【推断】main 上的 surface 只在改窗口大小、换 scale、不透明度跨过 1、建新窗口、取 drawable 失败重配时 configure，缩略图线程只在拖 tab、拖 pane 过了门槛后画最多 200 ms。正常操作里两者很难赶到一起，用户基本碰不上。
  - 修法：`GpuContext::submit` 和 `GpuContext::configure` 用同一把锁，渲染器的提交和 configure 都走它们。configure 本来就要等 GPU 做完，锁只多等别的线程一次提交。
  - 测试 `surface_layer.rs` 的 `resizing_while_another_thread_draws_on_the_same_gpu`：另一个线程在同一个 context 上一直画、每帧读回（拖动缩略图就是这样），主线程改 300 次 chrome 层和网格层的大小。改之前 3/3 失败，改之后 15/15 通过；去掉 configure 或 submit 任一边的锁都失败，读回的提交不走锁时 5/5 失败。
  - 离屏读回（`read_texture`）带等待上限：测试、截图等 60 s 后 panic，`read_offscreen_within` 到时返回 None（拖动缩略图用）。两层都走这一个函数，提交也走 `GpuContext::submit`。
- **每帧画哪几层**（appcore `paint_frame`，请求记在 `View::layers_wanted`）：
  - 只要网格层：PTY 输出（`Wakeup`）、光标和字的闪烁、滚动条消失。
  - 只要 chrome 层：tick 时 chrome 层的 spinner 到点。
  - 别的请求（`redraw`）和失败帧的重试，两层都画。
  - 只要网格层的一帧，遇到下面三种情况也画 chrome 层：tab_ui 换了内容（`UiList::revision` 和上次画到 chrome 层的不同，例如输出改了 tab 标题）；chrome 层挪了位置；chrome 层的 spinner 已经到点。
  - chrome 层挪了位置时网格层也画。
- **两层同步**：拖侧栏边缘、侧栏动画、换 tab 位置、改窗口大小，两层要同一帧上屏。
  - 这些变化都会改 chrome 层的矩形。`set_chrome_rect` 返回 true，这一帧两层都画。
  - 摆放的同时打开 `RESIZE_SYNC`（300 ms）的同步 present。两层的 `presentsWithTransaction` 一起开关（和改尺寸、`set_present_with_transaction` 共用一个开关），同一次主线程调用里画的两层和 sublayer 的新 frame 在同一个 CA 事务里提交。
  - 【推断】同步期以外，两层各自 present，可能差一帧。但那时几何没变，只有内容在变（输出、spinner），差一帧看不出来。
- **加不上 chrome 层时**（建不出 sublayer）：记一条 warn，照旧一层。每帧都画网格层，tab 条画在网格层上。
- **测试**：
  - sotty-render `tests/it/chrome_layer.rs`：
    - 两层按预乘 alpha 叠起来，和一层里接着画的帧逐像素比，差 ≤ 2。1x 和 2x、不透明度 1 和 0.75、左侧栏和右侧栏（原点不是 0）都比。chrome 层上有半透明底色、带描边的圆角块、被裁剪的文字、图标和贴边的分隔线。
    - 只画一层时另一层不动。
    - spinner 只叫醒 chrome 层。
    - 矩形按物理像素取整，换 scale 时重算。
    - `the_rounded_up_drawable_is_clear_outside_the_rect`：drawable 取整到 320×384（矩形 301×360），矩形外面全透明，越过矩形画的色块被裁在矩形里。上面的两层叠加测试里矩形也不是台阶的倍数，所以内容没被缩放也由它证明。
    - `dragging_the_sidebar_resizes_the_drawable_only_across_steps`：每次拖 2 pt，220 到 260 pt 再拖回来，只改 4 次大小；在台阶边上来回 20 次不改。
    - `a_reserved_drawable_shrinks_a_second_after_the_reserve_ends`（自己给时间）：预留时扩到 832 px，预留期间矩形变窄不缩；预留结束后不缩，唤醒时间是最后一次预留之后 1 s；1 s 内又预留就从那一次起再算；没到点不缩，到点那一次摆放缩回 512 px（440 px 的矩形取整到 448，缩完留一个台阶）。
    - `a_chrome_layer_partly_left_of_the_window_composites_in_place`：矩形 x 是负的（[-121, 0, 301, 360] px），两层叠出来和一层里画的逐像素比。
    - 没加 chrome 层时不能在 chrome 层上画。
    - 图和阴影（2026-10-26），1x 和 2x：`ui_images_scale_into_the_rect_in_command_order_on_both_layers`（2×1 的红蓝图缩放到矩形里；先画的矩形在下、后画的在上；app 丢了句柄照样能画；chrome 层原点不是 0、alpha 0.5 时是预乘的颜色）；`several_images_in_one_list_each_use_their_own_texture`（一张列表里三张图夹着矩形，每张取自己的纹理，最后一张图后面的矩形照画，裁剪区域管图）；`ui_image_corners_follow_the_radius`；`shadows_fade_out_from_the_shape_edge`（里面是阴影色、边上约一半、往外 radius 以后没有、往下挪 offset_y、后画的形状在上）。
    - 复查后补的（2026-10-26）：三张图那条连画两帧，第二帧走缓存也查像素；`rebuilding_a_list_drops_its_old_images`（一直留着的列表红蓝红换三次，每次画的是新图，缓存里只有 1 张）；`dropped_lists_free_their_cache_on_the_next_frame`（30 张列表丢掉 29 张，下一帧缓存只剩 1 张、图 1 张）；`unusable_image_sizes_become_a_blank_image`（0×0、0×4、4×0、超过最大边长的宽和高、字节数不对，都是 1×1，同一张列表里的矩形照画、没有 GPU 错误；正好是最大边长的照常建）。原来的 `review.rs` `unused_ui_caches_are_released` 改成列表留着不 drop，测的仍是 600 帧老化。另有 `tests/ui_image_memory.rs`（见 §7.4）。
    - `reserve_view_covers_the_view_until_a_second_after_it_ends`：`View` 时矩形是整个 view、矩形外面画的图读回在窗口坐标的位置、窗口变大跟着变；回到 None 矩形回 tab 条、drawable 留 1 s，到点缩回。`a_reserved_drawable_shrinks_a_second_after_the_reserve_ends` 里也查了 `Width(0)` 同 None、`Width(∞)` 同 None。
  - sotty-render `renderer.rs` 的 `chrome_drawables_grow_by_steps_and_shrink_late`：取整和回差的边界值。
  - sotty-render `surface_layer.rs` 的 `chrome_sublayer_follows_the_contract`（真的 CAMetalLayer）：没翻转和翻转的 frame（取整后的大小，顶边对齐矩形）、drawable 和 bounds 乘 contentsScale 一样大、contentsScale、NSNull 的 actions、非 opaque、configure 的大小、两层一起进出同步 present、换 scale、宽或高为 0 时藏起来（不在窗口边上也藏）、x 是负的时照样摆、整个在窗口左边或右边外面时藏起来、drop 后摘掉。
  - sotty-render `image.rs` 的 `chrome_frames_do_not_age_grid_images`。
  - sotty-appcore `session/tests/layers.rs`：只画一层的每条路径都有一个测试，另一层该画的时候也有测试（标题变了、挪了位置、spinner 到点、别的请求）。还有两条用离屏渲染器读像素：有 chrome 层时网格层上没有 tab 条；加不上 chrome 层时 tab 条画在网格层上，每帧都画网格层。
  - sotty-appcore `the_canvas_covers_everything_the_tab_bar_draws`：各种布局下单独画 tab_ui，canvas 外面的像素都是清屏色。
  - sotty-appcore `session/tests/chrome_reserve.rs`（真的 Session、离屏渲染器，左侧栏 1600×1000 px、2x）：
    - 收起侧栏：动画第一帧改一次大小，之后每帧只挪位置、两层都画，x 一路变小到负的；放完不当场缩，没到点时 tick 不要帧，到点要一帧、两层都画、缩一次。
    - 滑到一半反向、展开放完马上收起：都不再改大小。
    - 拖分隔条：按下后的第一帧扩到 832 px，拖宽拖窄、拖动中窗口变窄、拖到待收起松手滑走都不改大小，滑完 1 s 后缩回。
    - 拖到一半失焦（手势取消）：取消那一帧不缩，1 s 后缩回。
- **变异**：
  - sotty-render 16 个，15 个被抓到：位置和裁剪框不减原点、globals 的原点写 0、清屏色不透明、离屏纹理和 surface 不跟着改大小、`next_wakeup` 不看 chrome 层、chrome 层的帧也推进图片缓存、不读 `geometryFlipped`、不设 actions、drop 不摘 sublayer、换 scale 不重摆、chrome 层不进同步 present、摆放不开同步期、宽为 0 不藏、spinner 的时间记到网格层。
  - 没抓到的 1 个：chrome 层的帧也调图片缓存的 `end_frame`。老化只看 `begin_frame` 推进的帧号，单独改 `end_frame` 结果不变，是等价变异。
  - `add_sublayer` 原来还设了 `setOpaque(false)`，变异成 true 也没差别：`chrome_surface` 要求非 Opaque 的 alpha mode，configure 时 wgpu 自己会设 opaque = false。这一行删了，测试照样查 `isOpaque`。
  - sotty-appcore 15 个全被抓到：输出和闪烁走两层都画的 `redraw`、tick 时网格层总当成到点、不看 tab_ui 的版本、不记 `chrome_drawn`、挪了位置不画网格层、到点的 spinner 不补画、canvas 不算开关和加号、不加 chrome 层、不设 chrome 层的矩形、两层时 tab_ui 也画在网格层、单层时 tab_ui 不画、没说哪层时什么都不画、tick 不管重试、单层时不画网格层、请求互相覆盖。
  - 按台阶取整（2026-10-26）11 个全被抓到：不取整、变窄没有回差、缩完不留余量、从不缩（这 4 个单元测试和集成测试各自都抓到）、每次摆放都改大小、globals 的 screen 用矩形的大小（内容被压扁）、裁剪框用 drawable 的大小、sublayer 的 bounds 用矩形的大小、换 scale 不从头取整、读回不裁成矩形、高度不取整。原来的离屏纹理不改大小、surface 不重配、不读 `geometryFlipped`、宽为 0 不藏 4 个按新代码重做，也都被抓到。
  - 预留 drawable（2026-10-26）18 个全被抓到：结束后不留、留的时候又预留不续、到点晚一刻才算到、留的时候也缩、不设缩的唤醒、预留期间也报唤醒、不看预留的宽度、x 不许是负的、在窗口外面也显示、提前返回时不看 drawable 的大小、裁剪框用 drawable 的大小、sublayer 的 bounds 用矩形的大小、读回不裁成矩形；appcore 不给预留、拖动不算侧栏最宽能拖到的宽度、拖动按现在的宽度算、动画不预留、动画按收起后的宽度算。
  - 合 main 132ab18b 以后（2026-10-26）把上面还适用的 64 个按合并后的代码重做：61 个直接被抓到；"宽或高是 0 不藏"和"读回的提交不走锁"两个原来没被抓到，补了测试以后都被抓到（见上面的 surface_layer 两条）；剩下 1 个是上面说的等价变异。缩略图读回的上限改成 0 时，6 个缩略图测试失败，读回超时的测试也还在。
  - 图、阴影和 `Reserve`（2026-10-26）18 个全被抓到：图不乘 alpha、不切圆角、uv 写死；阴影的边不在中点、形状不减淡出宽度、不往下挪、实例不往外放；图不受裁剪；按图切段时漏掉图本身、段的起点重叠、丢掉最后一段、图的段绑空图；底色（Fill）不绑空图（wgpu 校验报错，5 个测试失败）；`View` 用 app 的矩形、`View` 不算预留、`Width(0)` 算预留、`Width(∞)` 不当 None、`Width(0)` 时不设缩的唤醒。
  - 复查后的增量（2026-10-26）10 个全被抓到：缓存命中时清掉图（复查员的变异 A）、重建时不清旧图（变异 C）、下一帧不清丢掉的列表、drop 时不记 id、清的时候不删缓存；不查尺寸、不查高、不查字节数、最大边长不含、0 当成能用。
  - 没有测试的：`chrome_surface` 拿不到非 Opaque alpha mode 时报错那条路（Metal 上总有 PostMultiplied，造不出来）；lifecycle 里 `add_chrome_layer` 失败只记 warn 那一句（单层的行为用离屏渲染器测了，见上面）。
- **开销**：【实测，2026-10-25，M5，release】真的 Session（测试的 fake tab，不挂窗口的 CAMetalLayer），窗口 1440×900 pt、2x，按 60 Hz 的 vsync 走 tick 和 render。网格上方布局是 178×55，左侧栏是 151×57，屏幕写满随机字符。
  - 和 main 0bbc9c44 交错跑，顺序随机，每组 3 轮，每次 15 s。拿两个锁槽，开跑时外部负载小于 4 核，任何一秒超过 6 核就作废，48 次一次都没作废。
  - GPU 是每个 render pass 的时间戳加起来（`gpu-timing`），读的时候要等 GPU，所以单独跑，不和 CPU 同一次。
  - 下面是中位数（3 轮的范围）：

    | | main | chrome 层 | 变化 |
    |---|---|---|---|
    | 只有 spinner（8 fps），GPU，上方 | 5.37 ms/s（5.25–5.38） | 0.74（0.74–1.01） | −86% |
    | 只有 spinner，GPU，左侧栏 | 6.23（6.21–6.24） | 2.13（2.11–2.32） | −66% |
    | 只有 spinner，主线程 CPU，上方 | 5.42（5.05–5.44） | 4.68（4.46–4.99） | −14% |
    | 只有 spinner，主线程 CPU，左侧栏 | 5.51（5.07–5.60） | 4.74（4.49–4.99） | −14% |
    | 持续输出（60 fps，每帧换一行），GPU，上方 | 39.5（39.4–40.1） | 36.9（36.6–37.4） | −7% |
    | 持续输出，GPU，左侧栏 | 47.0（46.9–47.5） | 34.9（34.6–35.5） | −26% |
    | 持续输出，主线程 CPU，上方 | 16.4（16.1–16.9） | 16.3（16.0–17.6） | 范围重叠，看不出差别 |
    | 持续输出，主线程 CPU，左侧栏 | 16.9（16.8–16.9） | 16.3（16.2–16.5） | −3% |

  - 持续输出时主线程 CPU 几乎没省，和以前离屏方案稿估的 −27–30% 不一样。【推断】tab_ui 是保留式的，内容没变时渲染器复用上次的 GPU 数据，以前每帧画一遍的代价本来就小；方案稿的 bench 每帧都重建 tab 栏。GPU 省得多的是左侧栏：侧栏面积大，以前每帧都要重画。
  - 每个窗口多用的内存（phys_footprint，同一组设置里两边的中位数相减）：上方 +1.6 MiB，左侧栏 +6.3 MiB。【推断】多出来的是 sublayer 的 3 个 drawable（frame_latency + 1）：2880×64×4 B×3 ≈ 2.1 MiB，侧栏约 300×1800×4 B×3 ≈ 6.2 MiB。
    - 未解决：main 的 output 组里有 2 次（cpu 模式，上方、左侧栏各 1 次）多了约 23 MiB（190–191 MiB），约等于一个整窗 drawable，原因没查（sotty-10 定，先不查）。这 2 次不拿来算内存。下面拖侧栏、侧栏动画的测量里，main 也有 2 次多了约 21 MiB（191.2、192.5 MiB，另外 4 次 168.5–170.9），chrome 层 6 次都在 177.4–181.2。
  - 拖侧栏宽度、侧栏收起展开（【实测】2026-10-26，同样的设置，左侧栏，每组 3 轮，每次 15 s，12 次一次都没作废）：chrome 层每帧都改大小，每帧都 configure 一次 sublayer 的 surface；main 只改 pane 的矩形，不 configure。
    - 拖动：按住分隔条，每帧拖 1–4 pt，在 200–360 pt 之间来回。动画：收起、展开一个接一个，15 s 里 76 次。两边每次都是 900 帧，60 fps。
    - 每帧主线程时间是输入、tick、render 加起来的墙钟时间。下面是 3 轮的中位数（最大值取 3 轮里最大的）：

    | | main | chrome 层 |
    |---|---|---|
    | 拖动，每帧 p50 | 0.58 ms | 1.85 |
    | 拖动，每帧 p99 | 1.28 | 3.57 |
    | 拖动，每帧最大 | 1.63 | 5.49 |
    | 动画，每帧 p50 | 0.54 | 1.33 |
    | 动画，每帧 p99 | 1.24 | 3.32 |
    | 动画，每帧最大 | 1.56 | 4.54 |
    | 超过 16.7 ms 的帧 | 0 | 0 |
    | 拖动，主线程 CPU | 38.3 ms/s | 76.2 |
    | 动画，主线程 CPU | 37.1 | 65.4 |

    - p99 是 main 的约 2.7–2.8 倍，绝对值多 2.1–2.3 ms，离 16.7 ms 还远。chrome 层每帧的 CPU 时间 p50 是 1.10 ms（拖动）、0.91 ms（动画），墙钟比 CPU 多出的 0.4–0.75 ms 是在等。【推断】等的是 configure 里的"等 GPU 做完"，CPU 多出来的是 configure 本身加上 chrome 层每帧重画。
    - 没量到的：真窗口里 configure 的代价（layer 在屏上，drawable 由 WindowServer 合成）；拖侧栏的同时 PTY 持续输出、GPU 忙的时候，等 GPU 做完要多久。
  - drawable 按 64 px 台阶取整以后复测（【实测】2026-10-26，chrome 层 661d62ae 对 main 0bbc9c44，同样的设置和场景，每组 3 轮；另加只有 spinner 的上方和左侧栏两组算内存。28 次里 4 次作废、已重跑）。和上一轮不是同一段时间跑的，main 这次也快了（拖动 p50 0.58 → 0.32 ms），所以只和同一轮的 main 比：

    | | main | chrome 层 |
    |---|---|---|
    | 拖动，每帧 p50 | 0.32 ms | 0.77 |
    | 拖动，每帧 p99 | 1.28 | 3.55 |
    | 拖动，每帧最大 | 1.81 | 4.52 |
    | 拖动，900 帧里 configure | 0 | 56 |
    | 拖动，主线程 CPU | 28.9 ms/s | 47.5 |
    | 动画，每帧 p50 | 0.32 | 0.91 |
    | 动画，每帧 p99 | 1.29 | 3.35 |
    | 动画，每帧最大 | 1.45 | 4.09 |
    | 动画，900 帧里 configure | 0 | 299 |
    | 动画，主线程 CPU | 28.3 | 48.0 |
    | 超过 16.7 ms 的帧 | 0 | 0 |

    - 拖动时 configure 从每帧一次降到 900 帧 56 次，p50 和主线程 CPU 跟着降了：和 main 的比值，p50 从 3.2 倍降到 2.4 倍，CPU 从 2.0 倍降到 1.6 倍。
    - p99 和最大值基本没变（p99 仍是 main 的 2.8 倍，最大 4.5 ms）。56 次 configure 占 6% 的帧，比 1% 多，p99 落在这些帧上；每次 configure 本身还是那么贵。
    - 动画几乎没变：一次收起或展开约 12 帧扫过整个侧栏宽度，每帧跨好几个台阶，900 帧里还有 299 次 configure。
    - 【推断】要把 p99 和最大值降下来，拖动和动画期间就不能 configure。sotty-10 定了预留 drawable，复测见下面。
  - 每个窗口多用的内存（只有 spinner、静止时，同一轮两边的中位数相减）：上方 +2.2 MiB，左侧栏 +6.4 MiB。上一轮是 +1.6、+6.3，差别在噪声以内。【推断】取整多出来的 drawable 约 0.5 MiB（左侧栏 448×1856 对 440×1800 px，3 个）。拖动时 chrome 层比 main 多约 13.8 MiB：侧栏拖到最宽 360 pt，drawable 也跟着变宽。
    - main 这一轮又有 2 次多了约 23 MiB（动画组 191.2、192.5 MiB，第三次 168.7）。
  - 拖动、动画期间预留 drawable 以后复测（【实测】2026-10-26，chrome 层 2db04802 对 main 0bbc9c44，同样的设置，左侧栏，每组 3 轮，每次 15 s，24 次一次都没作废）。每帧之后采一次 phys_footprint，报最大值。场景：
    - 拖动、动画：和上面一样连着来。动画连着收起展开，两次之间不到 1 s，预留一直没结束。
    - 一次一个手势：drag1 是按住拖 1 s 松手；slide1 是放一次收起或展开。每次之后停 1.5 s，过了缩的时间，每 15 s 里 7 次和 9–10 次。

    | | main | chrome 层 |
    |---|---|---|
    | 拖动，每帧 p50 | 0.36 ms | 0.68 |
    | 拖动，每帧 p99 | 1.38 | 2.11 |
    | 拖动，每帧最大 | 1.79 | 2.87 |
    | 拖动，900 帧里 configure | 0 | 0 |
    | 拖动，主线程 CPU | 27.9 ms/s | 36.6 |
    | 拖动，内存峰值 | 182.3 MiB（179.7–200.2） | 190.8（190.8–201.3） |
    | 动画，每帧 p50 | 0.39 | 0.62 |
    | 动画，每帧 p99 | 1.31 | 2.10 |
    | 动画，每帧最大 | 1.94 | 2.90 |
    | 动画，900 帧里 configure | 0 | 0 |
    | 动画，主线程 CPU | 30.7 | 33.7 |
    | 一次拖动，configure | 0 | 2（18 次里 15 次；3 次是 1） |
    | 一次收起或展开，configure | 0 | 2（25 次全是） |
    | 一次一个手势，每帧 p99（拖动 / 动画） | 1.29 / 0.70 | 2.49 / 3.31 |
    | 一次一个手势，每帧最大（拖动 / 动画） | 1.83 / 2.07 | 6.39 / 4.92 |
    | 超过 16.7 ms 的帧 | 0 | 0 |

    - 连着拖、连着滑时不再 configure。和同一轮的 main 比，p99 从 2.8 倍降到 1.5–1.6 倍，最大值从 4.1–4.5 ms 降到 2.9 ms，主线程 CPU 从 1.6 倍降到 1.1–1.3 倍。
    - 一次一个手势时，开始和结束各 configure 一次，那两帧还是贵。动画一次只有约 12 帧，2 帧 configure 占 1/6，p99 落在这些帧上，所以 p99 比连着滑时高。最大 6.4 ms，离 16.7 ms 还远。缩的那一帧本来不用画，所以 chrome 层每 15 s 多画 6–9 帧。
    - 一次拖动只 configure 1 次的 3 回：【推断】松手时侧栏在 352 pt 以上，台阶的回差不让 832 px 缩（矩形加两个台阶已经超过 832），预留结束后不用缩。每个手势的宽度没记，没核对。
    - 拖动、动画时还是比 main 慢，但已经不 configure 了：拖动时每帧 CPU 的 p99 是 1.68 对 1.38 ms，墙钟 2.11 ms 里还有约 0.4 ms 在等。【推断】CPU 多出来的是 chrome 层每帧多一次编码、提交和 present，等的可能是同步 present（矩形每帧都挪，同步期一直开着）。没查。
    - 内存：两边都有双峰，main 3 次里 1 次多约 20 MiB（200.2），chrome 层也 1 次（201.3），所以只比中位数：拖动时峰值比 main 多约 8.5 MiB（上一轮按台阶跟着拖是 +13.8）。预留的 drawable 是 832×1856 px，2 到 3 个是 11.8–17.7 MiB，量到的比这个少。【未查】两边的双峰让这个差值不太可靠，要更多轮才能定。预留结束 1 s 后缩回台阶。
  - 没量到的：WindowServer 多合成一层的开销（layer 不在屏上），要真窗口看。
- **手动验收**（真窗口，由用户操作）：
  1. 拖侧栏边缘、收起侧栏的动画里，分隔线和网格不错位，侧栏的内容没有被压扁或拉宽。左侧栏、右侧栏各一次，快拖和慢拖各一次。侧栏右边、tab 条下面那一条透明的余量（最多 127 px，拖动和动画期间和之后 1 s 内更宽）看不出来，不挡网格。侧栏滑进滑出时 tab 条和网格的边对齐，不出现一帧的错位。
  2. 改窗口大小（拖角、双击标题栏放大）：tab 条和网格一起动，不闪。
  3. 把窗口拖到另一块 scale 不同的屏：tab 条的文字清楚，位置对。
  4. 进出原生全屏：tab 条的位置对。
  5. `background_opacity = 0.8`，`background_blur` 开着：tab 条底下的颜色和 main 一样（半透明的底色没有叠两遍变深），拖侧栏边缘时不露出没模糊的桌面。
  6. 拖侧栏边缘、收起侧栏、在设置里换 tab 位置（上、左、右）时，tab 条不慢半拍"滑"过去（sublayer 的隐式动画关掉了）。
  7. tab 条的颜色和 main 一样（sRGB），可以和 main 的截图比。
  8. agent 在跑（spinner 在转）时终端里持续有输出：spinner 和输出都正常，tab 标题跟着程序改。

## 8. 第一版验收指标

测量方法沿用原型：`examples/render-bench.rs` 加 `run.sh`，丢掉前 30 帧，统计 p50/p99，release 构建（thin LTO，codegen-units=1），记录 `/usr/bin/time -l`。原型基线是 M5 电池供电下的数据；验收要在同一台机器上，新旧两个程序轮流跑。

| # | 项 | 场景 | 指标 | 原型基线 |
|---|---|---|---|---|
| 1 | GPU 能力 | 离屏 4800x2880，400x120，整屏随机 | 串行帧时间 p50 ≤ 2.0 ms，p99 ≤ 3.5 ms | 1.81 / 2.76 ms |
| 2 | CPU 构建 | 400x120 整屏随机 | 构建 p50 ≤ 0.35 ms | 0.31 ms |
| 3 | 打字 | 200x50 单行变化 | 构建 p50 ≤ 0.02 ms，上传 ≤ 10 KB/帧 | 0.006 ms，13 KB |
| 4 | 窗口帧率 | Fifo，整屏持续变化 | 稳定 120 FPS，帧间隔 p99 ≤ 12 ms | 120 FPS，p99 10.96 ms |
| 5 | 空闲 | 无输出、光标不闪，10 s | 渲染 0 帧，CPU 占用约 0 | 原型是 Poll 循环，没测 |
| 6 | 冷字形 | 一帧出现 5000 个新汉字 | 主线程每帧 ≤ 16 ms；全部画好 ≤ 150 ms（CoreText 单字成本更高，见 §3.6 C） | 一帧 86 ms（swash） |
| 7 | 冷字形 | 一屏 15000 个新汉字（400x120，12 px） | 主线程每帧 ≤ 16 ms；全部画好 ≤ 400 ms | 一帧 221 ms（swash） |
| 8 | 零星新字 | 逐字输入新汉字 | 当帧就画出，不出现占位 | — |
| 9 | 图集淘汰 | 让 mask 图集到达上限 | 淘汰时没有单帧 > 16 ms | 整体清空 86 ms+ |
| 10 | 启动 | 进程启动到首帧 | ≤ 200 ms【目标，CoreText 下要重测】 | 220–350 ms |
| 11 | 内存 | 200x50 窗口 | max RSS ≤ 120 MB | 99 MB |
| 12 | 滚动（P1） | 400x120 `cat` 大文件 | 每帧上传 ≤ 100 KB | 全量 3 MB |

正确性用离屏截图做 golden 测试（`Renderer::read_offscreen` 读回像素，带容差比较），首轮由用户看图确认。`tests/it/golden.rs` 每类一张图：光标、下划线和删除线、组合字符、选区和属性、三种行高下的框线、中文。参考图放 `tests/golden/`，经用户看过才提交（第一轮 2026-10-21 认可并提交）：新加的画面没有参考图时测试通过，结果写到 `$CARGO_TARGET_TMPDIR/golden-candidates/`；对不上时测试失败，结果也写到那里；`SOTTY_UPDATE_GOLDEN=1` 重写参考图。组合字符那张直接构造快照，这是因为写它时 sotty-vt 还没做 mode 2027。【事实】现在 sotty-vt 已经实现 2027，默认开，DECRQM 按实际状态报 1（开）或 2（关）；这张图之后改成经内核输入。下面是检查点：

- 中文默认用 PingFang 并且不空白；简体字不混进日文字形。
- 框线和块元素在行高 1.0 / 1.2 / 1.5 下上下左右都连续；圆角平滑。
- 五种下划线和删除线；SGR 58 下划线颜色。
- 光标三种形状 + 空心 block；宽字符上的光标是 2 格宽。
- 组合字符 e + ◌́、ZWJ emoji 👨‍👩‍👧、VS16 都各画成一个字形，并且对齐。
- IME 预编辑的下划线和插入点；超长预编辑左移。
- 选区、反显、Dim、Hidden。
- 以后加了非 macOS 后端，它也要过同一套测试（字形外观可以不同，几何对齐要一致）。

单元测试（纯 CPU，不需要 GPU）：sprite 位图逐像素断言、实例构建、damage 合并、行槽映射、颜色解析。

### 8.1 实测（2026-10-20，离屏）

【实测】`crates/sotty-render/bench/run.sh`：新渲染器和 render-proto 在同一轮里同一场景挨着跑，共 3 轮取中位数；原型数字是同一轮重测的，不是引用旧报告。只用离屏，不开窗口。机器：M5，接电源；三轮开始时 1 分钟负载 6.7 / 4.8 / 9.6（其他会话在编译），噪声大约 ±10–15%，p99 尤其不稳。原始数据和汇总在 `bench/results/`。

| # | 指标 | 目标 | sotty-render | 同轮原型 | 比值 | 结论 |
|---|---|---|---|---|---|---|
| 1 | 5K 400x120 整屏随机，串行帧时间 p50 / p99 | ≤ 2.0 / 3.5 ms | 2.10 / 3.28 ms | 1.83 / 2.25 ms | 1.14 / 1.46 | p50 略超 |
| 1 | 其中 GPU 等待 p50 | — | 1.30 ms | 1.22 ms | 1.06 | 持平 |
| 2 | 400x120 整屏随机，构建+上传 p50 | 构建 ≤ 0.35 ms | 0.56 ms | 0.37 ms | 1.52 | 未达标（见下） |
| 3 | 200x50 单行变化，构建+上传 p50 / 每帧上传 | ≤ 0.02 ms / ≤ 10 KB | 0.021 ms / 7.9 KB | 0.016 ms / 13.3 KB | 1.31 / 0.59 | 上传达标；构建+上传比目标多 5%，在噪声范围内 |
| 6 | 一帧 5000 个新汉字：首帧主线程 / 全部画好 | ≤ 16 ms / ≤ 150 ms | 2.0 ms / 100 ms | 一帧 86 ms（报告） | — | 达标 |
| 7 | 20901 个新汉字（400x120，12 px）：最长一帧 / 全部画好 | ≤ 16 ms / ≤ 400 ms（15000 个） | 3.1 ms / 341 ms | 一帧 221 ms（报告） | — | 达标 |
| — | 767 个新 emoji：首帧 / 全部画好 | — | 5.7 ms / 28 ms | 无此场景 | — | — |
| — | 623 个新符号（箭头、数学）：首帧 / 全部画好 | — | 1.5 ms / 13 ms | 无此场景 | — | — |
| 10 | 进程启动到首帧（离屏，不含建窗口） | ≤ 200 ms | 25 ms | 220–350 ms（报告，含建窗口） | — | 达标 |
| 11 | max RSS（200x50，离屏） | ≤ 120 MB | 26 MB | 26 MB | 1.03 | 达标 |
| 12 | 5K 400x120 每帧上滚一行（行槽，§5.2）：每帧上传 / 构建+上传 p50 / 帧时间 p50 | ≤ 100 KB | 44 KB / 0.044 ms / 1.31 ms | 改造前（整屏重建）2625 KB / 0.59 ms / 2.19 ms | 0.017 / 0.075 / 0.60 | 达标 |

**安静窗口复测（2026-10-21 14:55，接电源）**

【实测】其他会话都停下以后跑的，负载 2.3–3.0；用户在用机器，WindowServer 和浏览器各占 10–30%。用 `render-bench steady`，当前代码（04183a20，渲染路径和那时的 main 相同）和优化前的二进制交错跑 6 轮，下表是当前代码 6 轮的中位数，括号里是范围。用电池的一轮还没测，测完在这里加一列。原始数据在 scratchpad，没有进 `bench/results/`。

| # | 指标 | 目标 | 接电源 | 结论 |
|---|---|---|---|---|
| 1 | 5K 400x120 整屏随机，串行帧时间 p50 / p99 | ≤ 2.0 / 3.5 ms | 1.825 ms（1.802–1.835）/ 3.82 ms（3.60–5.00） | p50 达标；p99 超出 |
| 1 | 其中 GPU 等待 p50 | — | 1.222 ms（1.202–1.228） | — |
| 2 | 400x120 整屏随机，构建+上传 p50 | ≤ 0.35 ms | 0.353 ms（0.344–0.357） | 在目标线上，6 轮里有 1 轮在线下；同一窗口里另一组 8 轮的中位数是 0.345 ms |
| 3 | 200x50 单行变化，构建+上传 p50 / 每帧上传 | ≤ 0.02 ms / ≤ 10 KB | 0.0029 ms / 7.9 KB | 达标 |

- 和优化前的二进制比（同一轮交错），5K 整屏的构建+上传 p50 从 0.419 降到 0.353 ms（0.84 倍），帧时间 p50 从 1.903 降到 1.825 ms，GPU 等待不变。这次省下的来自每格少做的事（6f072cd0）和 ASCII 字形快表（a9805314）。
- 和上面 2026-10-20 那一轮（负载 6.7–9.6）比，第 1、2 项都低了不少。【推断】一部分是这两个优化，一部分是负载低；两部分没有分开测。

说明：

- 原型的离屏模式会丢掉前 30 帧预热，测不到冷帧，也没有 emoji、符号场景，所以第 6、7 项的原型数字取自原型报告（swash、窗口模式），只作参照。
- 第 2 项：原型的"构建"不含上传，这里两边都按构建+上传算。整屏随机是最坏情况（每格换字、换色、换粗斜体），5K 下一帧仍只占 120 Hz 预算的 1/4。和原型的差距主要在每格多做的事：颜色解析、选区和光标判断、页位掩码、下划线和删除线两段。【推断】还能再压，但收益只在整屏刷新时体现，排在滚动优化之后。
- 第 3 项：每格实例从 28 B 压到 20 B（原型 32 B）后，打字时每帧上传从 11.05 KB 降到 7.89 KB。这一行是改动前后两个二进制交错跑 3 轮的中位数，原型数字沿用上表同一轮。【实测】同一组对比里，5K 整屏每帧上传 2625 → 1875 KB，构建+上传 p50 是改动前的 0.83–0.93 倍；GPU 等待 p50 交替先后跑 6 轮，比值 1.01，没有变慢。负载 12–23，噪声比上表大。
- 这一轮做的三处优化（对比上一轮同样口径的数据）：
  - 字形上传改成"书架式"共用暂存图：5000 个汉字从 337 ms 降到 100 ms；
  - 下划线段、删除线段整段为空时不画：5K 整屏的 GPU 时间从原型的 1.8 倍降到 1.06 倍；
  - 单字符直接用 char 做字形键，没有装饰的行不再写空槽：构建从 1.94 倍降到 1.52 倍。
- 第 4 项（窗口 Fifo 帧率）、第 5 项（空闲 0 帧）需要真实窗口，按 AGENTS.md 交给用户手动测，步骤见 §8.2。第 9 项（淘汰时没有单帧卡顿）不计时（负载高时计时测试会误报），改成数光栅化次数（`glyph::tests::eviction_drops_one_page_and_redraws_lazily`）：每帧只画这一帧新出现的字，淘汰发生的那一帧也一样，被淘汰的字不在那一帧补画；只淘汰最久没用的一页，另一页上的字再取时不重画；被淘汰的字下次用到时各重画一次，并且仍受每帧同步预算约束（§4.2）。原型的卡顿来自整个图集清空后当场全部重画，把淘汰改成清空所有页、或者淘汰时清空字形表，测试都会失败。第 12 项（滚动）是行槽优化之后补测的（新渲染器自己前后对比，原型没有滚动场景；3 轮交错，负载约 7–8），需要内核报 `scroll_up`：sotty-vt 会报，alacritty 后端不报，仍然整屏标脏。

**每帧的堆分配（2026-10-22，debug 构建）**

【实测】用临时测试数（计数用的全局分配器，测完删了）：真的 CAMetalLayer，不挂窗口，1 个 pane，1600x1000 @2x，内容不变；预热 30 帧、等 400 ms 过了 resize 同步期，再数 100 帧，每帧都一样。

- 整帧 111 次，其中 `Frame::present()` 104 次。
- 打开 objc2 的 `disable-encoding-assertions` feature 后，整帧 90 次、present 83 次。差的 21 次是 objc2 每次 msg_send 检查方法签名编码时的分配。【事实】这个检查在 objc2 0.6.5 里是 `#[cfg(debug_assertions)]`，release 不做。wgpu-hal 30 用的就是 objc2 0.6.5。
- 用 backtrace 记一帧的全部分配，按调用的 wgpu API 归类（含上面 objc2 的 21 次）：

| wgpu 调用 | 次数 |
|---|---|
| `CommandEncoder::finish` | 44 |
| `Queue::submit` | 22 |
| `Queue::present` | 16 |
| `Surface::get_current_texture` | 6 |
| `Texture::create_view` | 4 |
| `begin_render_pass` | 3 |
| `map_async` / `map_buffer_on_submit`（StagingBelt 回收） | 3 / 2 |
| `set_bind_group`、`set_vertex_buffer`、`draw` | 3 |
| 其他 | 2 |

- 去掉 objc2 那部分后，大头在 wgpu_core 的资源追踪：`TextureStateSet`、`BufferTracker`、`ResourceMetadata` 的 `set_size` 和 `BitVec::grow` 约 20 次；另外 hal 的 `end_encoding` 6 次，`submit_pending_submission` 9 次。【推断】这是 wgpu_core 每个 encoder 和 usage scope 都按资源数量重新扩容追踪表造成的，我们这边绕不开，只能改上游。
- 算在我们头上的只有 StagingBelt 回收的 5 次。【实测】内容不变的帧没有重建任何行，但每帧仍上传 80 字节：`PaneView::upload` 末尾的 `write(SEGMENTS * n..len)` 无条件重传光标等绝对位置的实例，于是 belt 每帧都要关一块、挂一次 map 回调。

结论：不改。

- objc2 的 feature 不开：它只影响 debug，开了还会关掉一项安全检查。
- 末尾实例没变时也不跳过上传：真实场景里会重画的帧大多正好是光标在变（闪烁、打字），能省的很少，不值得多维护一个状态。
- 【推断】release 下每帧约 83 次，没实测。按 120 Hz 算每秒约 1 万次小分配，macOS malloc 每次几十 ns 的话，占一个核不到 0.1%；分配耗时也没实测。

**空槽的 GPU 开销（2026-10-23）**

问题：背景段每格都占一个实例，默认背景的格子写的是 size 为 0 的空槽；文字段（下划线、字形、删除线）里没有字形、没有装饰的格子也是空槽。顶点着色器照样要处理这些空槽，问值不值得把它们挤掉。判据（orchestrator 定）：200x50 下省的不到整帧 GPU 时间的 10%，或者不到 0.3 ms，就不压缩。

【实测】`render-bench steady --mode static`，release，带 `--features gpu-timing`：
- 用 GPU 时间戳量整帧 render pass，取 p50；
- `--probe bg|text` 只画一段，`--compact` 把空槽挤掉另建一块缓冲来画（上限）；
- 内容 sparse（提示符加十来行）、ascii、cjk（满屏）、random（对照，没有空槽）；
- 4 轮，每轮 48 组，顺序打乱。开跑前外部负载 < 4 核，跑的时候超过 6 核就作废（192 次有效，作废 2 次）。
- 多数组有 3 轮读数几乎一样，偶尔一轮高 2–5 倍。【推断】是 GPU 的频率或功耗状态，所以下表取 4 轮的中位数。

| 尺寸 | 内容 | 空槽 背景 / 文字 | 整帧 GPU | 挤掉空槽省 | 占整帧 |
|---|---|---|---|---|---|
| 200x50 | sparse | 10000/10000 · 9396/10000 | 0.104 ms | 0.034 ms | 33% |
| 200x50 | ascii | 10000/10000 · 0/10000 | 0.148 ms | 0.017 ms | 12% |
| 200x50 | cjk | 10000/10000 · 5000/10000 | 0.142 ms | 0.020 ms | 14% |
| 200x50 | random | 0 · 0 | 0.225 ms | −0.002 ms | — |
| 5K 400x120 | sparse | 48000/48000 · 47396/48000 | 0.400 ms | 0.177 ms | 44% |
| 5K 400x120 | ascii | 48000/48000 · 0/48000 | 0.608 ms | 0.096 ms | 16% |
| 5K 400x120 | cjk | 48000/48000 · 24000/48000 | 0.561 ms | −0.035 ms | — |
| 5K 400x120 | random | 0 · 0 | 0.999 ms | −0.011 ms | — |

- 只挤背景段：1 万个空槽约 0.018 ms，5K 的 4.8 万个约 0.09 ms。
- 结论：不压缩。200x50 下省的最多 0.034 ms，比 0.3 ms 小一个数量级；整帧本身也只有 0.1–0.2 ms。CPU 构建（§8.1 第 2 项，原型的 1.52 倍）不动。
- 工具留着：feature `gpu-timing`（默认不编译）、`render-bench` 的 `--content`、`--probe`、`--compact`。测试 `gpu_timing::compacting_empty_slots_draws_the_same_pixels` 保证挤掉空槽以后画面不变、空槽计数对得上。
- 【实测】时间戳要等这一帧在 GPU 上做完以后，再单独提交一次去解析。和 pass 录在同一个 command buffer 里解析时，结束的样本（有时连开始的也是）读出来是 0，4 次里 3 次。

### 8.2 手动验收（第 4、5 项和 §7.2，交给用户）

窗口相关的三项只能在真实窗口里由人来操作。下面所有操作都由用户亲手完成，不用任何脚本向窗口发送按键或鼠标事件。

已经自动化的部分（离屏，不开窗口）：
- A 帧率：渲染一帧的 CPU + GPU 时间由 `bench/run.sh` 测（§8.1 第 1–3 项）。Fifo 的节奏、实际的 120 FPS 和帧间隔尖峰要真实窗口，仍然手动。
- B 空闲：`tests/idle.rs` 检查内容画完以后渲染器不再要求定时唤醒，它的线程 1 秒内几乎不占 CPU（实测约 0.15 ms，阈值 3 ms：每 1 ms 醒一次的线程实测 4.4 ms，能抓到）。"没有输入时 app 不出帧"由 sotty-app 的 wake_plan 测试保证。真实窗口里整个进程的 CPU 和唤醒次数仍然手动用 top 看。
- C 改尺寸：`tests/it/resize.rs` 检查 surface 变大变小以后，已有的格子逐像素不变、锚定在左上角，新露出的区域是背景色，并且和按新尺寸新建的渲染器画出来的完全一样；还覆盖了真实拖动时的状态（surface 已经变大、快照还是旧尺寸）。背景色用非黑色，清屏漏掉时（新纹理零初始化是黑的）也能看出来。拖动时合成器层面的抖动、拉伸（CAMetalLayer）要真实窗口，仍然手动。

准备：
- 接上电源，关闭低电量模式（低电量模式会把刷新率限制在 60 Hz）。
- 窗口放在内置屏上（ProMotion，120 Hz）。
- 另开一个系统终端（Terminal.app 或 iTerm）放在旁边，测量命令在这个终端里运行，不要在 Sotty 里运行。

启动（在仓库根目录、系统终端里执行）：

```sh
MTL_HUD_ENABLED=1 cargo run -p sotty-app --release
```

`MTL_HUD_ENABLED=1` 会打开系统的 Metal 性能 HUD，窗口一角会显示 FPS 和帧间隔曲线。【推断，未在 Sotty 窗口里实测】HUD 只在程序提交新帧时刷新。如果 HUD 没有出现，帧率改用 Instruments 的 Metal System Trace 模板（attach 到 sotty-app）。

**A. 帧率（第 4 项：稳定 120 FPS，帧间隔 p99 ≤ 12 ms）**
1. 点一下 Sotty 窗口，在 tab 里输入：`yes "$(printf '%.0s中文abc' {1..40})"`
2. 持续约 10 秒，看 HUD 上的 FPS 和帧间隔曲线。
3. 记录：FPS 是否稳定在 120 左右；曲线上有没有超过约 12 ms 的尖峰，大概几次。
4. 按 Ctrl+C 停止。

**B. 空闲（第 5 项：渲染 0 帧，CPU 约 0）**
1. 停止输出后，确认 tab 栏上没有转圈图标（没有 agent 在运行）。
2. 把鼠标移出 Sotty 窗口，不再碰它，等 15 秒。【事实】光标默认闪烁（`[cursor] blink`），10 秒内没有键盘输入也没有 PTY 输出就停在常亮、不再定时唤醒（sotty-app `blink.rs` 的 `IDLE_STOP`），要等它停下再测。
3. 在系统终端里，在仓库根目录下同时运行这两条（都是每秒采一次，采 10 秒）：
   - `top -l 11 -s 1 -pid $(pgrep -x sotty-app) -stats pid,cpu,idlew`
   - `python3 -I experiments/frame-bench/wakeups.py $(pgrep -x sotty-app) 1 10`
4. 记录：
   - top 第 2–11 次采样的 %CPU；
   - wakeups.py 最后一行的中断唤醒/秒（interrupt）和空闲唤醒/秒（idle）；
   - top 的 IDLEW 从第 2 次到第 11 次增加了多少（累计值，增加量就是这 10 秒内的空闲唤醒次数）。
5. 同时看 HUD：如果 10 秒内帧间隔曲线和数字完全不动，说明没有提交新帧。
6. 通过标准：%CPU 基本是 0.0，HUD 不刷新，中断唤醒每秒不超过 1 次（【推断】空闲时只剩不定时的唤醒，还没有实测的基线，第一次的结果记下来作为基线）。
   - 空闲唤醒（IDLEW）只当旁证，不作判据：它只在 CPU 本来闲着、被这个进程叫醒时才算，随系统负载变动。【实测】同一个每 1 ms 睡醒一次的进程，系统负载 5–10 时每 2 秒的空闲唤醒在 9 到 196 次之间，差了 20 倍；中断唤醒稳定在 1579–1604 次。

**C. 拖动改尺寸（§7.2 待验证项）**

网格居中以后（§5 开头）加两项：

- 拖动改大小时网格停在开始拖时的位置（§5“拖动改尺寸期间停住网格”）：按住边缘、开始拖时内容都不跳，之后内容不动，松手再跳回居中，最多半格。看松手那一下能不能接受，松手后是不是马上居中（winit 版最迟 300 ms）。拖分屏的分隔线、拖侧栏的分隔条也一样，而且只有尺寸在变的方向停住：按住侧栏分隔条不动时内容不挪，拖侧栏、左右分屏的竖线时内容上下不动。
- 不是拖动的改尺寸，网格不先停住再跳回来，直接居中：用绿灯进出全屏、双击标题栏缩放、按住 Option 点绿灯、程序改窗口大小（比如拖到屏幕边缘平铺、用"窗口"菜单里的平铺和居中）。
- 上方布局：tab 栏和第一行之间多出最多半行的空隙，看着协不协调。侧栏在左时网格顶上的空隙也看一下。

【用户手动，2026-10-22】还没做，包括抖动的确认。用户说之后实际使用时再测。

1. 用鼠标拖住 Sotty 窗口右下角，先慢后快，来回缩放约 5 秒，然后松开。
2. 观察下面几点，有就记下来：
   - 文字被拉伸或压扁（字形变形）；
   - 闪烁：出现黑色或空白帧；
   - 内容跳动：拖动时内容先往反方向挪一下再回来；
   - tab 栏错位。
3. 松开以后，等 1 秒，确认文字按新的宽度重新排布，最后一行没有被截掉。
4. 可选：用 Cmd+Shift+5 录屏，方便事后看。
5. 换屏（窗口在 scale 不同的两块屏之间移动；复查员留下的检查项）。内容贴左上角（contentsGravity topLeft）以后，如果旧 scale 的帧在新 scale 下被显示出来，会错位：
   - 2x 屏 → 1x 屏：内容放大一倍，窗口里只看得到左上四分之一；
   - 1x 屏 → 2x 屏：内容缩在左上角四分之一，其余部分露出窗口底色。

   为什么可能出现【事实，读源码】：
   - raw-window-metal 1.1.0 用 KVO 把父 layer 的 contentsScale 当场同步到 CAMetalLayer；
   - wgpu-hal 30.0.1 要等 configure（app 调 `renderer.resize`）才改 drawableSize；
   - winit 0.30.13 收到 `windowDidChangeBackingProperties:` 后，用 `CFRunLoopPerformBlock`（只在默认模式）把 `ScaleFactorChanged` 和 `Resized` 排到主 run loop 上；
   - sotty-app 在 `Resized` 里当场画一帧，同步 present。

   【推断，没实测】排队的块和 Core Animation 提交隐式事务在同一轮 run loop 里，scale 变化和新帧应当一起提交，看不到错位。可能露出错位的情况：AppKit 改 backing 时用了显式事务；当时 run loop 不在默认模式；`Resized` 里那一帧没画成（acquire 超时、surface 失效、被判定为遮挡）。

   步骤：
   1. 可选，改完记得改回去：内置屏是 2x，外接屏如果用的是 HiDPI 缩放分辨率也是 2x，不会触发 scale 变化。在"系统设置 → 显示器"里给外接屏选一个不带 HiDPI 的分辨率（例如 2560×1440），让它变成 1x。
   2. 用 `RUST_LOG=info` 启动 Sotty。移屏时日志里要出现 `scale factor changed to …`，没有这一行说明 scale 没变，这次不算。
   3. 跑 `seq 1 2000 | column -c 200`，让左上角有字。
   4. 用 Cmd+Shift+5 录制目标屏（60 fps）。录屏只留在本机，不进 git。
   5. 拖标题栏把窗口移到另一块屏，中途停一下让它越过一半；松手后拖回来。来回各 3 次。
   6. 再各做一次：快速甩过去；另开终端跑 `cargo build` 让机器忙起来；开十几个 tab、scrollback 很大。
   7. 用 QuickTime 逐帧看日志时间点前后，有没有一帧内容放大一倍或缩在左上角四分之一，有的话记下方向和持续几帧。预期没有错位。【推断】第一帧里非 ASCII 的字可能还没画上，下一帧补齐；ASCII 在换 scale 时已经同步预热（§4）。预热之前复查员实测过（负载约 20）：2x 换到 1x，3 次里有 1 次第一帧 24 行的字形全部没画上，ASCII 也一样。

   如果确认会错位，备选修法（先不做）：
   - 自己 KVO 监听这个 layer 的 contentsScale，一变就先把 gravity 切回 resize，下次 configure 之后再恢复 topLeft；
   - 每次 present 前检查 drawableSize 和 bounds × contentsScale 是否对得上，对不上时用 resize gravity。

回报格式：A 的 FPS 和尖峰次数；B 的 %CPU、中断唤醒/秒和 IDLEW 增加量（直接贴 top 和 wakeups.py 的输出）；C 看到的现象（没有就写"无"），第 5 项写方向和帧数。另外附上机型和 macOS 版本。

## 9. 风险与后续

| 项 | 说明 | 处理 |
|---|---|---|
| CoreText 线程安全和 objc2 绑定覆盖 | §3.4 | 已验证（§3.6 C）：可以共享，绑定没标 Send/Sync，用 newtype 包一层。objc2-core-text 0.3.2 已覆盖需要的 API |
| alpha-only 上下文里的 font smoothing | 影响和原生终端观感是否一致 | 已验证（§3.6 B）：生效。`font_thicken` 默认关 |
| CoreText 冷字形成本 | 每字 35–40 µs，是 swash 的 2–4 倍 | 异步 worker + 同步预算；验收目标已调整 |
| macOS 拖动改尺寸抖动 | §7.2 | 已改：8ea7c9fb 把 contentsGravity 设成 topLeft、改尺寸后 300 ms 内同步上屏；132e9874 让 `Session::resized` 在 `Resized` 里当场画一帧。用户按 §8.2 C 的手动确认还没做 |
| 连字 | 和"一格一字形"冲突 | 第一版不做；以后做行级 run shaping 加 run 级缓存 |
| 内嵌块 | AI native 内容 | kitty graphics 已经单独成层（§5.9），每帧按快照重算；内嵌块以后照这个做，要不要和网格共享 damage 到时再定 |
| 输入延迟 | 按键到上屏 | 对比基准已经装好：Ghostty 在 `/Applications/Ghostty.app`（brew），Alacritty 在 `~/.cargo/bin/alacritty`（源码编译，brew 包被禁用）。第一版做完后用同一方法测三者 |
| 渲染线程 | 第一版在主线程渲染 | 实测主线程被阻塞再考虑独立渲染线程（Ghostty 是独立线程） |
| 内核锁争用 | 主线程渲染时，PTY 线程解析大段输出会一直持有内核锁，`RedrawRequested` 里的 `snapshot_into` 会被卡住 | 内核按块解析，每块最多 64 KB（sotty-term io.rs 的 `MAX_LOCKED_READ`），块与块之间放一次锁。渲染端的测量见下 |
| 深色背景上的深灰 emoji | 【实测】Apple Color Emoji 里 ⬛️ ◼️ ♠️ 🖤 ™️ 这类是灰色或彩色（不是纯黑），按彩色字形原样画，深色主题下对比度低。只有纯黑的字形（目前实测只有单独的区域指示符 🇨）才改成用文字颜色的蒙版（`font/coretext.rs` 的 `raster_color`） | 先不处理，和 macOS 其他应用的显示一致 |

### 9.1 内核锁等待时间（`render-bench lock`）

真实的 PTY 线程（sotty-term）加 sotty-vt 内核，子进程 `cat` 一个 256 MB 带颜色的日志文件；主线程按 120 Hz 用公平锁拿内核锁、取快照、离屏画一帧。同一次运行先跑一轮主线程不取快照的基线，比较吞吐量。

下面的数字都是 release 构建、`--mb 256` 跑的（命令行默认是 64 MB，要显式传）：

```
render-bench lock --mb 256                                    # 200x50，默认 12pt，离屏 2800x1400
render-bench lock --mb 256 --cols 400 --rows 120 --font-size 10 --offscreen 4800x2880
```

【实测】2026-10-20，M5，接电源，负载 22–40（别的会话在编译），3 轮：

| 网格 | 拿锁等待 p50 / p99 / 最大（ms） | 取快照 p50 / p99（ms） | 吞吐量 基线 / 出帧（MB/s） |
|---|---|---|---|
| 200x50 | 0.000 / 0.17–16.9 / 0.28–38.6 | 0.02–0.03 / 0.07–0.48 | 19–85 / 36–113 |
| 400x120 | 0.000–0.002 / 0.19–20.1 / 0.37–65.6 | 0.05–0.08 / 0.27–1.04 | 18–125 / 28–108 |

- 噪声太大，不能下结论：同一场景，负载低一些的那一轮 p99 只有 0.17–0.19 ms，最大 0.3–0.4 ms。
- 【推断】几十毫秒的等待更像是 PTY 线程持锁时被调度器挤下 CPU：按一次最多解析 64 KB 算，即使只有 32 MB/s 也只持锁约 2 ms。要在安静的机器上重跑确认，或者在 sotty-term 里记录每次持锁的时长（那是 sotty-term 的代码）。
- 出帧这一轮的吞吐量没有比基线低（两轮都在噪声里），主线程每秒取 120 次快照没有明显拖慢解析。
- 【实测】同一天 17:32 负载降到 8–9（10 核）时重跑 3 轮：拿锁等待 p99 0.05–0.09 ms，最大 0.07–0.85 ms；取快照 p99 0.04–0.10 ms；吞吐量 145–172 MB/s，出帧一轮和基线持平。负载 8 仍不算空闲，但和负载 20–40 时（p99 到 20 ms、最大 65 ms）比，几十毫秒的等待基本消失，【推断】主要是持锁时被挤下 CPU。sotty-aa 在 sotty-term 加了 `lock-stats` feature（每次持锁的墙钟时间和线程 CPU 时间），进 main 后接到这个 bench 里，可以直接区分。
- 已接上：`cargo run --release -p sotty-render --features lock-stats --example render-bench -- lock --mb 256`，JSON 里多出基线和出帧两轮各自的 `*_hold_*` 字段（持锁次数，墙钟 p50/p99/最大，CPU p99/最大，被挤下 CPU 的 p99/最大，每次解析字节数的 p50），stderr 各打一行汇总。`lock-stats` 是 sotty-render 的 feature，只给这个 bench 用：它把 sotty-term 作为可选依赖打开统计，默认构建和测试不带。
  - 复查员指出 sotty-term 原来在持锁期间写记录（记录本身也拿一把锁），会把持锁时间拉长一点。sotty-aa 改成放锁之后再记录（6fb5ed0，`HoldGuard` 在 Drop 时记录），下面是之后的结果。

【实测】2026-10-20 20:32，Mac17,2，macOS 27.0.1，接电源，负载 6.2–7.0（1 分钟平均，别的会话刚停下编译），release，`--mb 256`，两种网格各 3 轮，每轮约 150–175 帧（所以 p99 差不多是第二大的那一帧）、PTY 线程约 8–9 万次持锁（每次解析字节数中位数 2–3 KB，最多 64 KB）：

| | 200x50 | 400x120 |
|---|---|---|
| 主线程拿锁等待 p50 / p99 / 最大（ms） | 0.005–0.020 / 0.059–0.163 / 0.094–8.05 | 0.010–0.018 / 0.064–10.0 / 0.072–10.03 |
| PTY 持锁墙钟 p99 / 最大（ms，出帧那一轮） | 0.043–0.060 / 0.23–5.02 | 0.051–0.053 / 0.32–0.54 |
| PTY 持锁 CPU 时间最大（ms，出帧那一轮） | 0.23–0.42 | 0.32–0.47 |
| 持锁时被挤下 CPU 的时间 p99 / 最大（ms） | 0.000 / 0.012–5.00 | 0.000 / 0.017–0.47 |
| 吞吐量 基线 / 出帧（MB/s） | 169–175 / 159–178 | 154–157 / 147–159 |

- PTY 线程解析本身持锁很短：六轮里持锁的 CPU 时间最多 0.54 ms（64 KB 一块的上限起作用），p99 约 0.05 ms。
- 持锁墙钟偶尔变长全是被挤下 CPU：唯一一次 5.0 ms 的持锁，CPU 时间只有零点几毫秒，被挤下 CPU 5.0 ms；同一轮主线程拿锁最多等了 8.0 ms。这印证了之前【推断】的"持锁时被调度器挤下 CPU"。
- 另一类等待和 PTY 持锁无关：400x120 第 3 轮主线程有两三帧拿锁等了约 10 ms，而那一轮 PTY 持锁最长只有 0.36 ms。【推断】是主线程自己：锁是公平锁，放锁时把锁交给排队的主线程，主线程要被唤醒才能拿到，唤醒被调度延迟了约 10 ms；也可能是主线程在计时开始后、拿锁前被挤下 CPU。要区分需要在主线程上也记线程 CPU 时间，现在没做。
- 出帧时吞吐量和基线在噪声范围内，主线程每秒 120 次取快照没有拖慢解析。
- 结论：在 load 6–7 下，拿锁等待 p99 大多在 0.16 ms 以内，偶发的 5–10 ms 都来自调度（PTY 线程持锁时被挤下 CPU，或者主线程唤醒晚了），不是解析持锁太久。按 64 KB 分块的设计不需要改。

#### 9.1.1 CPU 满载时（2026-10-22/23）

问题：CPU 被占满时，主线程（user-interactive）会不会因为等 default QoS 的 PTY 线程而拿锁很久（优先级反转）。判定标准（orchestrator 定）：拿锁 p99 ≤ 1 ms、最长 ≤ 4 ms，吞吐不低于现状的 90%，主线程被挤下 CPU 不增加。

bench 的选项（`render-bench lock`，带 `--features lock-stats`）：
- `--load N` 另起 N 个 default QoS 的忙线程；
- `--pty-qos initiated|interactive` 用 override 抬 PTY 线程。合进 C 以后 PTY 线程自己就是 user-initiated，`--pty-qos default` 的意思是"不另外抬"，下表的 A 组（PTY 线程是 default QoS）用现在的 bench 已经复现不了；
- `--lease narrow` 打开 sotty-term 的实验开关，PTY 线程要拿数据锁时才占 lease；
- `--role app|cli` 设进程的 task role。

JSON 里有：
- 主线程拿锁拆开的两段：等 lease、等数据锁；
- 主线程晚醒和被挤下 CPU 的时长；
- PTY 线程占 lease 的时长（`*_lease_*`）；
- 三类线程实际的调度优先级（`main_pri`、`pty_pri`、`load_pri`）。

- 【实测】从终端或 agent 起的进程，task role 是 unspecified：user-initiated、user-interactive 都被压在 default 的优先级 31 上，设置的调用照样返回成功。进程自己设成 `TASK_FOREGROUND_APPLICATION` 以后，default、user-initiated、user-interactive 分别是 31、37、47。前两轮没设 role，三类线程的优先级全一样，作废。`--role app` 是默认值。
- 【实测】第 3 轮：load 5，512 MB，每组 5 次有效，每轮组的顺序随机。开跑前其他进程 < 4 核，跑的过程中超过 6 核就作废重跑。拿锁 p99 / 最长（ms），以及同一轮内的出帧吞吐比：

| 组 | 优先级 主 / PTY / 忙 | 拿锁 p99 | 拿锁最长 | 吞吐比（同一轮内） |
|---|---|---|---|---|
| A0 不加负载 | 47 / 31 / — | 0.10–5.54 | 0.12–42.85 | — |
| A 现状 | 47 / 31 / 31 | 0.38–10.12 | 0.45–12.44 | 1 |
| B PTY interactive | 47 / 47 / 31 | 0.08–30.02 | 0.09–67.52 | 0.63–1.28 |
| C PTY initiated | 47 / 37 / 31 | 0.09–1.09 | 0.16–30.02 | 0.89–1.18 |
| E narrow lease | 47 / 31 / 31 | 0.31–3.27 | 0.83–10.01 | 0.86–1.09 |
| A-cli 从终端起 | 31 / 31 / 31 | 0.48–60.05 | 0.52–70.07 | 1 |
| E-cli | 31 / 31 / 31 | 0.47–9.07 | 0.53–17.04 | 0.99–1.34 |

  - 没有一组 5 次都达标。不开忙线程的 A0 也有一次 42.85 ms。长等待几乎都在 10 ms 的整数倍附近。
  - 没有长尾的轮次里，拿锁 p99：A 0.38–0.45 ms，B、C 0.08–0.11 ms；PTY 占 lease 的 p99：A 0.46 ms，B、C 0.14–0.15 ms。
  - E 在 app role 下和 A 比没有稳定的差别（同一轮内 Δp99：−6.85 到 +1.93 ms）。在 cli 下，A-cli 坏的 3 轮里 E-cli 低 20–51 ms。
- 【推断】app role 下长尾来自机器上别的负载（A0 也有），不是优先级反转；拿锁最长 ≤ 4 ms 这一条在这台机器上分不出各组。cli 下主线程和其他线程同优先级，主线程自己就晚醒 40–60 ms。
- 【事实·源码】parking_lot 0.12.5 / parking_lot_core 0.9.12 在 macOS 上用每个线程自己的 `pthread_cond` 停车。内核不知道锁在谁手里，所以没有把等待者的优先级推给持锁线程。放锁默认不公平，离上次公平放锁 0–1 ms（随机）以后才直接交给被唤醒的线程。
- 决定（orchestrator，2026-10-23）：
  - 选 C：PTY 线程在 macOS 上起来就设 user-initiated（sotty-term `io.rs` 的 `set_pty_thread_qos`），比主线程低，不会和主线程抢。
  - E 留在 `lock-stats` 的开关后面。
  - 不换锁（os_unfair_lock）。
  - Sotty 要不要自己设前台 role，等用户量完真实 Sotty 的 role 再定：从终端 `cargo run` 起的 Sotty 如果也是 31，C 在那里不生效。
- 【实测】C 有没有让打字和 cat 变慢：release 的 sotty-ffi frame_bench 无窗口自检，A（不设）、C 各 5 次，顺序随机。
  - 打字回显 p50：从终端起 A 10.2–12.6 ms、C 10.3–10.5 ms；前台 app role A 9.3–9.6 ms、C 9.4–9.5 ms。
  - 固定时间窗里 cat 解析的量：从终端起 A 279–343 MB、C 306–350 MB；前台 app role A 240–352 MB、C 273–336 MB。cat 的噪声在 ±10% 上下，"没变慢"只能说到这个精度。
  - 测量条件：frame_bench 是开着 `lock-stats` 编的（sotty-ffi 的 dev-dependency 打开了它），A、C 两边都带着持锁记录的开销；外部负载低于 4 核才开跑，所以这组数只说明不忙的时候没有变慢。满载时的好处来自第 3 轮，第 3 轮是用 override 抬的 PTY 线程，不是 `set_pty_thread_qos` 这条路径。

### 9.2 主线程卡顿以后的积压（`render-bench lock --stall-ms`）

9.1 的 64 KB 一块只管"边读边解析"。主线程拿着锁的时候（改窗口大小时重排、长一点的主线程操作），PTY 线程读不进内核，读到的字节攒在缓冲里，最多 1 MiB（`READ_BUFFER_SIZE`）。上游（alacritty）拿到锁以后把积压一次解析完，所以一次持锁最多约 1.06 MiB，主线程卡顿结束后的那一帧要等这一次持锁。

现在积压也按 64 KB（`MAX_LOCKED_READ`）分几次持锁解析，每次之间用 `unlock_fair` 放锁，排队的主线程直接拿到（sotty-term io.rs 的 `pty_read`，测试 `tests/lock_split.rs`）。

【实测】2026-10-23，release 加 `lock-stats`，`--mb 256`，两个锁槽都拿着（测量期间别人不编译），外部负载峰值 > 6 核的那次作废。三种切法当时用一个实验开关切换，比完删了：off（上游）、bytes（现在的做法）、time:1000（持锁满 1 ms 放一次，每 16 KiB 看一次表）。共 7 轮 47 次：作废 7 次，另有 7 次和测量者自己没拿锁的编译重叠，记作待定，不算；有效 33 次。表里是中位数（最小–最大）。

`--stall-ms 30 --stall-every 12 --type-hz 20`（主线程每 12 帧多拿着锁 30 ms；每秒往 PTY 写 20 个 BEL，子进程原样写回）：

| | off（n=5） | bytes（n=5） | time:1000（n=6） |
|---|---|---|---|
| 主线程拿锁等待 p99（ms） | 2.89（2.79–3.22） | 0.09（0.06–0.48） | 0.87（0.85–0.90） |
| 卡顿之后那一帧的等待 最大（ms） | 3.16（2.90–4.19） | 0.18（0.05–0.42） | 0.90（0.87–0.97） |
| PTY 持锁 CPU 最大（ms） | 3.62（3.36–4.00） | 0.46（0.35–0.55） | 1.06（1.04–1.07） |
| 一次持锁解析的字节数 最大 | 1 MiB | 65535 | 384 KiB |
| 吞吐量 出帧（MB/s） | 140（133–150） | 143（103–145） | 140（115–149） |
| 回显 p99（ms） | 38.5（37.7–43.2） | 39.9（35.4–42.1） | 38.1（37.0–43.4） |

不卡顿时（只有 `--type-hz 20`）三种切法差不多：拿锁等待 p99 0.07 / 0.11 / 0.08 ms，吞吐量 186 / 178 / 174 MB/s（范围互相重叠），回显 p99 6.7 / 6.6 / 8.7 ms。

- 分开以后，卡顿结束那一帧不再多等约 3 ms（120 Hz 一帧的预算是 8.3 ms），吞吐量看不出损失。
- 【推断】卡顿时的回显 p99 约 38 ms，三种一样，是那 30 ms 卡顿本身，切法管不了。
- 这些都是离屏 bench 的数字，真窗口里没量。
- 测量在 9.1.1 的 C 合进来之前：PTY 线程是 default QoS，bench 没设前台 role（三类线程都在优先级 31），也没开 `--load`。
- 复查后的两处修改（sotty-d9、afb）：
  - 积压那几轮拿锁之前不读 PTY，直接阻塞等锁。原来先读再 `try_lock`，主线程持锁期间会空转。Linux 上子进程退出以后读到 EIO，还会把没解析的积压丢掉。
  - 读出错时手上还有字节的，先解析完再返回错误。
  - 【实测】2026-10-24 第一处修改的前后对照，条件同 9.1.1 合进来以后（PTY 线程 user-initiated，bench 默认前台 role），每组 5 次，没有作废的。stall30：拿锁等待 p99 0.080 → 0.098 ms，卡顿之后那一帧的等待最大 0.187 → 0.193 ms，出帧吞吐 110 → 110 MB/s。plain：吞吐 131 → 132 MB/s。看不出差别。
- 测试（sotty-term `tests/`）：
  - `lock_split`：每次持锁最多 64 KB。
  - `lock_order`：切开以后内容和顺序一个字节不错（`seq` 的输出逐字节比对）。
  - 两块之间公平地放 lease（`unlock_fair`）没有测试。公平放锁和普通放锁只在亚毫秒的尺度上有区别：parking_lot 离上一次公平放锁超过 0–1 ms（随机）时，普通放锁也直接交接。测试只能靠调度来区分，会偶发失败。
  - `lock_backlog`：积压那几轮不空转。
  - `lock_first_round`：第一轮读空了 PTY 也不空转（见下）。
- **第一轮读空以后直接等锁**（2026-10-24，orchestrator 排的队列第 12 条）：
  - 原来：非积压的那一轮里 `try_lock` 失败就回去再读。PTY 已经读空了，读不到又去 `try_lock`，在主线程持锁的整段时间里空转。
  - 现在：这次没读到新数据、手上又有字节时，用 `lock_unfair` 阻塞等锁。还有数据可读时照旧接着读、攒着。
  - 【实测】前后对照。release 加 `lock-stats`，加一个不提交的探针：从第一轮第一次 `try_lock` 失败到拿到锁，记这段的墙钟、CPU 和失败次数。基于 main ba2f0204，`--mb 256 --type-hz 20`，bench 默认前台 role。三个场景：plain、stall8、stall30（每 12 帧多拿 8 或 30 ms 锁，120 Hz 下约每秒 10 次）。5 轮，每轮 6 组顺序随机，两个锁槽都拿；开跑前外部负载低于 4 核，跑的时候超过 6 核作废。30 组都有效，外部负载峰值最高 5.86 核，loadavg 2.7–15.7。表里是中位数（最小–最大）：

    | | 改前 | 改后 |
    |---|---|---|
    | stall30 空转 CPU 合计（ms，一段约 2.5 s） | 51.2（48–52.5） | 1.01（0.97–1.58） |
    | stall30 单次空转 CPU 最大（ms） | 10.7（8.2–13.0） | 0.031（0.021–0.034） |
    | stall30 吞吐 出帧（MB/s） | 110（109–112） | 109（60.5–110） |
    | stall30 回显 p50 / p99（ms） | 2.77 / 31.3 | 0.095 / 31.3 |
    | stall8 空转 CPU 合计（ms） | 47.4（45.3–48.4） | 1.18（1.11–1.53） |
    | stall8 吞吐 出帧（MB/s） | 127（125–131） | 121（104–123） |
    | stall8 回显 p50 / p99（ms） | 9.24 / 12.2 | 8.14 / 9.26 |
    | plain 空转 CPU 合计（ms） | 2.09（1.95–2.15） | 0.98（0.96–1.08） |
    | plain 吞吐 出帧（MB/s） | 129（126–134） | 131（112–134） |

  - 【实测】空转的 CPU 降到了不卡时的量级。改前主线程卡 30 ms 时，PTY 线程单次空转墙钟 31 ms，其中 CPU 7.5–13 ms；第一次量（2026-10-24，同样条件，没有对照）时个别一次 31 ms 全在 CPU 上。
  - 【实测】代价：等锁期间不读，内核的 PTY 缓冲满了以后子进程卡在 write 上（背压）。stall8 吞吐降约 5%，改后 5 组每组都低于改前 5 组里最低的那组（124.6 MB/s）。stall30 基本不变，plain 不受影响。【推断，未验证】stall8 掉得比 stall30 多的原因不清楚。
  - 改后 stall30 第 2 轮是离群值：吞吐 60.5 MB/s，拿锁等待 p99 11.7 ms。那一组的外部负载是 30 组里最高的（均值 3.84 核，峰值 5.86），差一点就够作废的门槛。不算修法的效果，但也没法排除。
  - 回显没有变差。【推断，未验证】stall30 的回显 p50 变好，可能是不再空转、不和回显那条路抢 CPU。
  - 只量了离屏 bench，真窗口里没量。lock_order 在高负载下（10 份同时跑，loadavg 10.1）10/10。
  - 【实测】"没读到新数据"在 macOS 上是哪种返回（macOS 27.0.1，非阻塞读 master）：子进程活着、暂时没数据时是 WouldBlock；读到 0 只在 slave 全关了以后（子进程退出）。所以开着的 agent TUI 走的是 WouldBlock 那条，读到 0 那条只在这一轮先读到数据、紧接着子进程退出时才碰到。测试 lock_first_round.rs 的子进程写完不退出，守的是 WouldBlock 那条：去掉它 5/5 失败（CPU 316–479 ms）；只去掉读到 0 那条 5/5 照样通过，没有测试守着，因为子进程刚好在两次读之间退出这个时机做不出来。
  - 以后主线程持锁要是变长（比如搜索做全量扫描），先看这一条：持锁越久，子进程被背压卡住的时间越长；原来是空转，CPU 照烧但子进程不停。
- 回显用子进程里另一个 `cat` 写回，不用 tty 自己的回显：输出队列被 cat 灌满时，tty 的回显会丢（【实测】34 个只回来 8–11 个），进程写回的会排队等。
- 【实测】bench 原来在子进程结束时少数一个 BEL（64 段里 10 段各少 1 个，三种切法都有，主线程不碰锁的基线段也有）：最后一个 BEL 发出时，回显的 `cat` 已经被停掉了。现在子进程输出结束标记、等 0.5 秒再停回显，144 段、22096 个 BEL 一个不少（20 Hz 和 200 Hz）。

## 10. 不依赖接口、可以先动手的部分

【已完成，留作记录】文件实际的位置以 §1 为准。按 orchestrator 的安排，接口 crate 定下来之前，先在 `dev/sotty-render` worktree 里做：

1. `font/`：FontBackend trait、CoreText 后端（发现、回退、光栅化），附带 §3.4 的两个实验。
2. `atlas/`、`glyph/`：多页图集、按页淘汰、攒批上传、异步 worker。
3. `sprite/`：框线、块元素、盲文、powerline、下划线、光标，配逐像素单元测试。
4. `gpu/`：context、surface、offscreen。
5. `examples/render-bench.rs`：先用一个**内部临时网格类型**驱动，等接口 crate 定下来后换成 `FrameSnapshot`。

依赖快照接口的 `grid/builder.rs`、`grid/damage.rs` 和颜色解析，等接口定下来再写。
