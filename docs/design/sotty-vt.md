# sotty-vt 设计草案

> 作者：开发人员 1（sotty-52）· 日期：2026-10-20 · 状态：**草案，待 orchestrator（sotty-f1）审阅**
>
> 依据：`docs/handoff.md`、`docs/research/vt-bench.md`、`docs/research/terminal-landscape.md`、`docs/research/agent-cli-integration.md` §6–7，以及本机源码：vte 0.15.0（`~/.cargo/registry`）、Ghostty @ `765ea37`（`experiments/.tools/ghostty`）。
>
> 标注约定沿用调研文档：**【事实】**指已在源码或实测数据中核实；**【推断】**指设计判断，没有直接证据；**【待验证】**指需要原型或测试来确认。
>
> 前提（用户已拍板）：sotty-vt 是产品内核，走主线。libghostty-vt 和 alacritty_terminal **只作差分测试参照，不进产品构建**。
>
> 本文写到的接口只是提案，最终由 orchestrator 合进接口 crate。

---

## 0. 结论速览

1. **解析层：fork vte 0.15，不自己写。** 把 vte vendor 进 `sotty-vt/src/parser/`，只打三个小补丁：批量 print、APC 分发、OSC 长度上限。理由见 §2。
2. **存储：参照 Ghostty 的分页模型，用 safe Rust 重写。** 每个 cell 8 字节，样式、grapheme、超链接都按页去重存放；page 走池化复用；scrollback **按字节上限**整页修剪。目标是 1 万行 × 200 列时净内存 ≤ 25 MiB（参照值：libghostty 约 20 MiB，alacritty 约 51 MiB）。
3. **并发：内核本身是单线程、无锁的普通 `struct`。** 锁由宿主（sotty-term）来加。渲染侧持锁时只做一件事：把脏行拷进 `RenderSnapshot`。"整屏上滚 N 行"作为 damage 里的独立字段上报。
4. **事件和回写不在持锁时回调。** 内核把它们攒进队列，宿主解锁后再取走处理。
5. **验收**：与 libghostty-vt 做差分回放，有意的差异进差异清单；吞吐五项都不低于 alacritty；内存 ≤ 25 MiB；fuzz 不 panic；esctest 通过率不低于 alacritty（§6、§8）。

---

## 1. 定位与 crate 边界

```
sotty-app ──► sotty-term ──► sotty-vt          （产品构建）
                │              ▲
                └─ PTY、线程、锁 │
sotty-render ◄── RenderSnapshot ┘（类型来自接口 crate）

sotty-vt-difftest（测试 crate，不进产品）
  ├─ sotty-vt
  ├─ alacritty_terminal（dev 依赖）
  └─ libghostty-vt FFI（cargo feature `ghostty`，需要 Zig 0.16）
```

- **sotty-vt 是纯内核**：输入字节，维护状态，输出快照、事件和回写字节。它**不碰** PTY、线程、时钟源、剪贴板和字体。时间由调用方传入（`Instant`），这样测试可以确定性回放。
- **sotty-term** 负责 PTY 读写线程、锁和事件分发。是否保留 alacritty 后端供 sotty-render、sotty-app 在内核就绪前联调，由 orchestrator 决定。按用户的拍板，alacritty 最终不进产品构建。
- **sotty-vt-difftest** 是独立的测试 crate。它复用 `experiments/vt-bench` 里已有的 FFI、`build.rs`（静态库要单独放一个目录，还要额外链接 `-lc++`）和 `build-ghostty.sh`。不打开 `ghostty` feature 时，日常 `cargo test` 不需要 Zig，这一点符合 AGENTS.md。
- 安全约束：除 `parser/`（vte 原有的少量 `unsafe`）外，crate 一律 `#![deny(unsafe_code)]`。【推断】自研内核用 safe Rust，能从结构上避免 Ghostty 10-13 修的那类 scrollback 修剪 use-after-free；剩下的是逻辑错误（例如 pin 指向已经修剪掉的页），要靠完整性检查和 fuzz 来抓（§6.4）。

---

## 2. 解析层：复用 vte（fork）

### 2.1 事实

- 【事实】vte 0.15.0 一共约 4.1k 行：`lib.rs` 1542 行、`params.rs` 144 行、`ansi.rs` 2458 行。许可是 Apache-2.0 OR MIT，可以 fork。
- 【事实】底层 API 是 `Parser::advance(&mut Perform, &[u8])`，回调包括 `print(char)`、`execute(u8)`、`csi_dispatch(params, intermediates, ignore, char)`、`esc_dispatch`、`osc_dispatch(&[&[u8]], bell_terminated)`、`hook/put/unhook`（DCS）。`ansi.rs` 里的 `Processor`/`Handler` 是在它之上封装的 alacritty 语义层，**sotty-vt 不用这一层**：它把 DEC 2026 做成字节缓冲，OSC 的覆盖面也是 alacritty 的取舍。
- 【事实】Ground 状态有快路径：先用 `memchr` 找 ESC，再整段 `str::from_utf8`。但 `ground_dispatch` 随后还是**逐个 char 回调 `print`**（`lib.rs:722`），没有批量接口。
- 【事实】APC、PM、SOS 都进入 `SosPmApcString` 状态后被**丢弃**（`lib.rs:182`）。kitty graphics 走的是 APC（`ESC _ G … ST`），原版 vte 做不了。
- 【事实】开启 `std` feature 时，`osc_raw` 是一个**不限长**的 `Vec<u8>`，上限检查只在 no_std 下生效（`lib.rs:425–551`）。也就是说，一段永远不结束的 OSC 会让内存无限增长。
- 【事实】限制：OSC 最多 16 个 `;` 参数（`MAX_OSC_PARAMS`），CSI 最多 32 个参数，支持冒号子参数（SGR `4:3`、`58:2::r:g:b` 都要用到）。
- 【事实】vt-bench 里吞吐最高的是 libghostty（ASCII 1399 MB/s），它用 SIMD 做 UTF-8 解码。alacritty（vte + `Term`）是 264 MB/s。这 264 里 vte 本身占多少，**没有测过**。【待验证】M0 先测"vte + 空 Perform"在五个负载上的吞吐。

### 2.2 决定和理由

**fork vte，不自己写解析器。** 理由：

1. 【事实】解析器是最稳定的部分：Ghostty 的 Parser、csi、sgr、dcs 半年里每个只有 2–3 个提交。重写一个 Paul Williams 状态机拿不到差异化收益。真正的工作量在 dispatch 和状态上。
2. 【事实】vte 经过 alacritty、Warp、Zed（后两者经由 alacritty）多年生产验证，自带测试。C1、CAN/SUB、跨块的半个 UTF-8、ESC 打断 OSC 这些边界情况都已经处理过。
3. 【推断】要打的补丁很小，fork 维护成本低。上游 vte 发版很少，可以每季度 diff 一次上游。

补丁清单（每个都是独立 commit，便于以后向上游提 PR）：

| 补丁 | 内容 | 原因 |
|---|---|---|
| P-1 批量打印 | `Perform::print_str(&str)`，默认实现逐 char 调 `print`。Ground 快路径把一整段不含控制字符的文本交给 sotty-vt | 让内核可以对 ASCII 段做"整段写入当前行"的快路径（§3.4） |
| P-2 APC | 新增 `apc_start/apc_put/apc_end` 回调，替代直接丢弃 | 为 kitty graphics（P2）预留；P2 之前收到的 APC 直接丢弃 |
| P-3 OSC 上限 | std 下 `osc_raw` 也加上可配置上限（`Parser::set_osc_limit`，默认 1 MiB；内核按 `ClipboardPolicy::max_bytes` 换算 OSC 52 需要的长度后设置，不再给 OSC 52 单独开口子），超限后丢弃整条 OSC。实现时顺带修了上游丢掉第 16 个 `;` 之后内容的问题 | 防止内存 DoS；与 OSC 7501 规范"长度超限整条丢弃"的语义一致 |
| P-7 DCS 高字节 | DCS 正文里的 0x80–0xFF 全部交给 `put`，0x9C 也不再当 ST；DCS 只在 ESC、CAN、SUB 处结束，和 APC 一样。上游把 0x9C 当 ST、把其余高字节丢掉 | 正文里的 UTF-8 不被截断（"Ü" 是 0xC3 0x9C），和 libghostty 的 `parse_table.zig` 一致。代价：用 8 位 ST 结束的 DCS 不再结束，后面的正文一直被吞到下一个 ESC，libghostty 也这样（`parse_table.zig` 259 行） |
| P-8 状态导出 | `Parser::export`、`Parser::import`（`parser/handoff.rs`），`Params::raw`、`from_raw` | 升级交接时 PTY 里已经读走的字节没法重喂，解析到一半的序列要原样交给新进程（`docs/design/upgrade-handoff.md`）。解析逻辑不变 |

P-4 到 P-6 见 `crates/sotty-vt/src/parser/README.md`。

OSC 8 的 URI 里可能含 `;`：dispatch 时把第 3 个及之后的参数用 `;` 拼回去（alacritty 也是这么做的）。OSC 7501 的字段用 `:` 分隔，不受 16 参数上限影响。

**不选"自己写"的情况**：如果 M0 的微基准显示 vte 本身就占了 ASCII 预算的大头，使得"ASCII ≥ alacritty"做不到，再考虑在 fork 里换成 SIMD 版 ground 扫描。仍然是在 fork 上改，不是重写。【推断】这种可能性很低：alacritty 用的就是 vte，而 ≥ alacritty 是底线目标。

---

## 3. 存储

### 3.1 参照：Ghostty 的做法（【事实】，摘自 `src/terminal/page.zig`、`PageList.zig`）

- `Cell` 是 `packed struct(u64)`，8 字节：2 位内容标签（单码点 / grapheme 首码点 / 仅背景调色板色 / 仅背景 RGB）、21 位码点、`style_id: u16`、`wide`（narrow / wide / spacer_tail / spacer_head）、`protected`、`hyperlink`、`semantic_content`（OSC 133）。
- `Row` 也是 `packed struct(u64)`：cell 偏移、`wrap`/`wrap_continuation`，以及 `grapheme`/`styled`/`hyperlink` 三个"可以误报、不会漏报"的提示位。注释写明 `styled` 让清除类操作快了约 4 倍。另外还有 `semantic_prompt`、`dirty`。
- 一个 Page 是**一整块内存**，页内全部用偏移引用：样式集合（引用计数加去重）、grapheme 分配器、超链接集合、字符串区。标准容量是 215×215 个 cell、128 种样式、8 KiB grapheme 空间；超出时换一个更大容量的页。
- PageList 是页的链表加内存池（预热 4 页）。scrollback 可以按字节（`max_size`）或按行（`max_lines`）限制。vt-bench 实测按行限制的那条路径很慢（滚动负载 96 MB/s，按字节限制时 240 MB/s）。
- 冷页可以做 LZ4 压缩（`compress/`）。

### 3.2 sotty-vt 的存储模型

【推断，均为设计决定】

```rust
// 8 字节，按位打包（手写 bit 操作，不依赖 unsafe）
struct Cell(u64);
//  bits  0..21  codepoint（0 = 空）
//  bits 21..23  content tag: Codepoint | Grapheme | BgPalette | BgRgb
//  bits 23..25  wide: Narrow | Wide | SpacerTail | SpacerHead
//  bit  25      hyperlink（真值存在页内 hyperlink 映射里，key 是 cell 序号）
//  bit  26      protected（DECSCA）
//  bits 27..29  semantic: Output | Input | Prompt（OSC 133）
//  bits 32..48  style_id（0 = 默认样式，不用查表）
//  bits 48..64  保留

struct Row { cells_off: u32, flags: RowFlags /* wrap, wrap_cont, has_grapheme, styled, has_link, prompt_mark, dirty */ }

struct Page {
    cols: u16, rows_cap: u16, rows_len: u16,
    rows: Box<[Row]>,
    cells: Box<[Cell]>,          // rows_cap * cols
    styles: StyleSet,            // 引用计数 + 哈希去重，id 是 u16
    graphemes: GraphemeArena,    // 额外码点：(cell_idx -> (off, len))，带空闲链
    links: LinkMap,              // cell_idx -> HyperlinkId（全局表，见 §5.2）
}

struct PageList {
    pages: VecDeque<Page>, pool: Vec<Page>,  // 修剪下来的页回到 pool 复用
    total_rows: usize, history_bytes: usize, max_history_bytes: usize,
    pruned: u64,                 // 从最老一端丢掉过的行数，行的稳定编号从它算起（见下面的"位置"）
}
```

- **和 Ghostty 的取舍**：一个 Page 由几个 `Box<[T]>` 组成，不是单块内存加偏移。这样可以全程 safe，代价是不能整页 memcpy 或零拷贝序列化。因为 page 是池化复用的，稳态下不会分配内存。【推断】需要做 LZ4 压缩或快照时，再写显式的序列化，属于 P2。
- **页大小**【事实，按现在的实现】：按格子数确定，每页约 6 万格（`PAGE_CELLS = 60_000`，cell 数据约 469 KiB），不超过 u16 样式 id 的范围。活动区必须放得进一页，所以每页的行数是 `max(60000 / cols, rows × 2 + 8)`（`page_cap`）。200 列时每页 300 行；400×120 时按行数下限取 248 行。修剪粒度就是一页。
- **内存估算**【推断】：200 列下每行 1600 B 的 cell 加 8 B 的 Row，1 万行约 15.4 MiB；再加样式、grapheme、元数据和当前未满的页，预计 17–20 MiB，低于 25 MiB 的目标。M1 做完必须用 vt-bench 的同一套方法实测。
- **scrollback 只按字节限制**，默认 50 MiB（Ghostty 应用的默认值也是这个）。行数上限只作为可选的 UI 换算，**内部不实现按行修剪**，避免 libghostty 那条慢路径。
- **位置**【事实，按现在的实现】：没有 Ghostty 那样的 pin 表，也没有 `PinId`。行用稳定编号：丢掉过的行数加上从最老一行起的下标，最老一行的编号是 `PageList::first_stable()`。写入和修剪都不改已有的编号。
  - 视口 pin 存在 `Screen::viewport_pin`；选区两端存在 `State.selection`（anchor、head），按屏区分；kitty 图片的锚点按（行编号, 列）记在图片表里。
  - OSC 133 的提示符标记是行标志（`RowFlags::PROMPT`、`PROMPT_CONT`）加格子上的语义区，跟着行和格子走，不是跟踪的位置。
  - 修剪时不通知任何人：编号小于 `first_stable()` 就是已经修剪掉的。视口 pin 和选区用的时候夹到最老一行的行首；锚点在那之前的图片摆放不再画。不会悬空。
  - resize 时把光标、保存的光标、图片锚点、视口 pin、选区两端作为 `Tracked { row, col }` 一起交给 `PageList::resize`，它返回新布局里的位置。
  - 搜索还没做，没有要跟踪的搜索结果。

### 3.3 样式

```rust
struct Style { fg: Color, bg: Color, ul_color: Color, flags: StyleFlags /* bold faint italic blink inverse invisible strike overline, underline: None|Single|Double|Curly|Dotted|Dashed */ }
enum Color { Default, Palette(u8), Rgb(u8,u8,u8) }
```

- 【事实】vt-bench 中 libghostty 在 SGR 密集负载上比 alacritty 慢 26%（184 vs 249 MB/s）。样式种类很少的 f_sgr16 负载也没有变快，说明瓶颈在 SGR 的解析和应用，而不在去重表本身。
- 对策【推断】：
  1. SGR 只修改光标上的"当前 Style"，**延迟到第一次 print 时**才去当前页登记样式、拿到 id。连续多个 SGR 之间不登记，相同样式也不重复登记。
  2. 每页配一个 4 路直接映射的小缓存（`Style → id`）。
  3. 只有背景色、没有文字的擦除，直接用 `BgPalette`/`BgRgb` 内容标签，不占样式表（这是 Ghostty 的做法）。
- 页内样式超过容量时，把该页换成更大容量的页（Ghostty 的做法）。【待验证】一屏样式超过约 64 种时，Ghostty 会"thrash"（terminal-landscape §1.4）。我们要单独测 b_sgr 这种高样式密度的负载。

### 3.4 写入快路径

`print_str(&str)`：当前段全是可打印 ASCII，且满足"非插入模式、字符集是 ASCII、不在 pending wrap 状态"时，用模板 cell（style_id 已经登记好）直接批量写入当前行；遇到行尾按 DECAWM 处理折行。其他情况走逐字符路径：查宽度、做 grapheme 合并、处理宽字符跨行。

### 3.5 滚动

- 主屏、全屏滚动区、光标在底部时，换行**不搬移任何内存**：在 PageList 尾部追加一行（当前页满了就从 pool 取一页），活动区窗口下移一行，`total_rows += 1`。超出字节上限时修剪最老的页。
- 有部分滚动区时，只在活动区内搬，而且不进 scrollback：只有 DECSTBM 时整行转动（换行元数据），有左右边距（DECSLRM）时只搬边距之间的格子，行本身不动。【事实】和 libghostty 一致（DECSTBM 由 M1 起的差分覆盖，左右边距见附：DECSLRM 结果）。
- alt screen 没有 scrollback，固定只有一页。

### 3.6 Reflow 和 resize

改列数的 reflow 方案单独写在 [`sotty-vt-reflow.md`](sotty-vt-reflow.md)：libghostty 的规则（带源码位置）、数据结构改动、光标和选区的重新定位、差分用例清单、性能目标和待定事项。下面只留结论。

- 只对主屏、并且 DECAWM 开着时 reflow；alt screen 和 DECAWM 关时只截断（【事实】libghostty 相同，T:4142、4157）。
- 行数变化的规则已经实现，和 libghostty 一致（divergences.toml 的 `shrink-rows-text-below-cursor`、`grow-rows-pull-history`）。
- 改列数的 reflow 已经实现（方案文档第 1–6 步）：整个 PageList 按逻辑行重排，光标、保存的光标、图片锚点、视口 pin、选区两端作为跟踪点一起换算。规则照 libghostty，差分测试比较屏幕、光标、每行的提示符和续行标记、scrollback 的每一格、视口顶行和选区两端。
- resize 顺带改的状态，和 libghostty 一样：
  - 结束同步输出；
  - 列数变了时 tab stop 重置成每 8 列一个；
  - 滚动区重置为全屏；
  - 光标在提示符或输入区里时，清掉提示符交给 shell 重画（OSC 133;A 的 `redraw=`）。
- 用户看得到的变化：
  - 拖窗口时选区不再消失；
  - 回看历史时拖窗口，看的位置不跳回底部；
  - 切屏时清掉切进去的那个屏的选区。
- 和 libghostty 有意不同的地方（都在 divergences.toml）：
  - `block-selection-cleared-on-cols`：矩形选区在列数变了时清掉；
  - `reflow-prune-bytes-immediately`：reflow 之后马上按字节上限修剪；
  - `resize-noreflow-grow-clears-wrap`：不 reflow 的屏变宽时去掉软换行标记；
  - `no-scrollback-ed2-prompt-rows`：没有 scrollback 时 ED 2 推出去的行不留到下一次 resize；
  - `prompt-redraw-default-on`：缺省清提示符，和 Ghostty app 一样，C API 缺省不清。
- 性能：5K、10 MiB scrollback 写满时单个 tab 一次 resize 的实测数字和 2 ms 目标的对比，见方案文档 §6.2.1。
- 已知差异和没覆盖到的，见 §9 第 11 项。
- §6.3 的现状：
  - 【事实】专项语料里列的情形，由 `RESIZE_CASES` 里的 R 用例（R-26 没写）和 `reflow.rs` 的随机差分覆盖；
  - 性质测试不写，不为它加 proptest 依赖（orchestrator 定）：随机差分逐格对照 libghostty，性质 1、3、4 想查的东西都比到了，只是检查方式不一样。完整性检查也没有写；
  - Ghostty 10-04 和 10-13 两个回归用例照行为写成了 difftest 的固定用例，没有照抄代码：
    - 10-04 是 Ghostty e6db5b63（10-04 提交）。不 reflow 时变窄，切开的宽字符的首格要清掉，之后 ICH、EL 1、IL 不能越界。用例是 `RESIZE_CASES` 的 `ghostty_10_04_cut_wide_head`、`_print`；
    - 10-13 是 Ghostty 65ff54c6。1 行的屏，光标所在的页被修剪以后，新写的字仍然是粗体、带同一个超链接。用例是 `tests/sotty.rs` 的 `ghostty_10_13_pruned_cursor_page_keeps_pen`。Ghostty 自己的测试用行数上限 0，sotty 只有字节上限，所以这里用字节上限 0 和 64 KiB 两档。
- 尺寸夹在 2×1 到 2048×1024 之间（`clamp_size`）。最少 2 列是有意的：宽字符要占两格，1 列放不下。【事实】libghostty 允许 1 列，在 1 列里写宽字符时只写一个空的窄格并折行，宽字符本身丢掉（2026-10-21 用 difftest 试过 `a中b`）。实际的窗口不会窄到 1 列，所以不跟。

### 3.7 宽字符和 grapheme

- 宽度表在构建期从 UCD 生成，覆盖 EastAsianWidth、Emoji_Presentation、Extended_Pictographic 和 grapheme break 属性。**不在运行时调用 `unicode-segmentation` 的通用游标**，原因是它对逐字符的增量合并来说太重了（【推断】，M0 用微基准确认）。Ghostty 的做法相同，用 uucode 生成表。
- **mode 2027（grapheme cluster）**：已实现，默认开（orchestrator 定）。下面是 M3 的调查结论（2026-10-21；libghostty 源码 @765ea37a，uucode @9d555245）和实现。

**libghostty 的行为**【事实，读源码并用 difftest 实测】

- 默认值：libghostty-vt 默认关（`modes.zig` 里的 `grapheme_cluster` 没有设默认值）。Ghostty 这个 app 的配置 `grapheme-width-method` 默认是 `unicode`，启动时把 2027 打开（`Config.zig`、`Termio.zig`）。所以 Ghostty 用户默认看到的是 clustering。程序发 `?2027l` 之后退回逐码点的算法。
- 关闭时：逐码点查宽度表；零宽码点挂到前一格（pending wrap 时挂到当前格）；VS15/VS16 只挂在 Extended_Pictographic 后面，不改宽度。sotty-vt 在 2027 关时走这条路径，有两处有意不同，见下面的实现。
- 打开时（`Terminal.zig` 的 `print`）：
  - 只有码点 > 0xFF、而且光标不在第 0 列时才做 clustering。用 UAX #29 判断能否并进前一个簇：前一格是宽字符尾格时取再左一格；pending wrap 时取当前格；前一格已有多个码点时，先把这些码点重放进断字状态机。
  - 并进去时宽度怎么变（`graphemeWidthEffect`）：VS16 让簇变宽、VS15 让簇变窄，前提是基字在 emoji-variation-sequences 里，否则 VS 直接丢掉；簇里只要有一个不算"簇内零宽"的码点，整簇就变宽 2。"簇内零宽"是 uucode 的 `wcwidth_zero_in_grapheme`，包括宽度 0、肤色修饰符、Mn、Me、谚文 V/T、Prepend。
  - 字符在最后一列变宽时，本行留一个 spacer head，整个簇折到下一行。
  - 并不进前一个簇的零宽码点（ZWSP、U+2028 等）直接丢掉。

**对照**（单位是格数）。sotty 和 libghostty 是 difftest 实测，sotty 一列是 2027 关时的值（2027 开时 sotty 和"libghostty 开"一列相同）；unicode-width 0.2.1 用 `str::width()`、string-width 7.2.0 用 node，都是在本机实测：

| 输入 | sotty（2027 关） | libghostty 关 | libghostty 开 | unicode-width 0.2.1（Codex） | string-width 7.2.0（Claude Code 的近似） |
|---|---|---|---|---|---|
| ❤️ ⚠️ ✔️（带 VS16） | 1 | 1 | 2 | 2 | 2 |
| ⌚︎（带 VS15） | 2 | 2 | 1 | 1 | 2 |
| 👨‍👩‍👧（ZWJ） | 6 | 6 | 2 | 2 | 2 |
| 👍🏽（肤色） | 4 | 4 | 2 | 2 | 2 |
| 🇺🇸（国旗） | 4 | 4 | 2 | 2 | 2 |
| 单个 RI | 2 | 2 | 2 | 1 | 1 |
| 1️⃣（keycap） | 1 | 1 | 2 | 2 | 2 |
| कि、क्ष、U+0600+数字 | 2（两格） | 2（两格） | 2（一个簇） | 2 | 1 |
| ✳ ⏺ ✔（单码点） | 1 | 1 | 1 | 1 | 2 |
| ✳️（✳ 带 VS16） | 1 | 1 | 2 | 2 | 2 |
| ⸺ U+2E3A | 2 | 2 | 2 | 1 | 1 |

**CLI 和录像**

- 【事实】Codex 0.163.0 的二进制里编进了 unicode-width 0.2.1、0.1.14 和 unicode-segmentation 1.12.0（从二进制里的 crate 路径看出来的）。【推断】渲染时由 ratatui 按 grapheme 调 0.2.1 的 `str::width()`。
- 【事实】Claude Code 2.1.304 调的是 `Bun.stringWidth(s, {ambiguousIsNarrow: true})`。【待验证】它和 npm 的 string-width 7.2.0 结果是否相同：本机没有 bun，表里最后一列只是近似。如果 Bun 的结果也是这样，Claude Code 就把 ✳ ⏺ ✔ 算成 2，和所有终端都对不上，开不开 2027 都一样。
- 【事实】三份录像（codex-1、claude-2、codex-2）里，两个 CLI 都没有设置或查询 2027，输出里也没有 VS15、VS16、ZWJ、肤色修饰符、RI 或 keycap，非 ASCII 字符全是单码点（CJK、Braille spinner、框线、✳ ⏺ ❯ ✔、Nerd Font 私用区）。这些字符开不开 2027 宽度都一样。

**决定**（1、3、4、5 已实现；2 定为不做）

1. 默认打开 2027（orchestrator 定），和 Ghostty app 的默认一致。理由：两个 CLI 对 emoji 簇（VS16、ZWJ、肤色、国旗、keycap）都按 2 格算，只有打开才对得上；模型回复里 ⚠️ ✔️ 这类字符很常见；CLI 自己界面上用的单码点字符不受影响。代价（Ghostty 文档写明的同一个取舍）：zsh 的 zle、readline 按 wcwidth 逐码点算宽度，用户在提示符里输入带 VS16 或 ZWJ 的 emoji 时，光标会错位。
2. 是否让宿主可配置（类似 Ghostty 的 `grapheme-width-method`）：orchestrator 2026-10-22 定为不加，`TermConfig` 里没有这个字段，程序要关可以发 `?2027l`。
3. DECRQM 按实际状态报 1 或 2（以前报 0，表示不认识）；`?2027l` 回到逐码点的算法；RIS 回到默认值（开）。DECSTR 不复位 2027，和 libghostty 一样（`Terminal.zig` 的 `softReset` 只复位 `reset_modes` 里列出的模式，没有 2027）；单元测试 `decrqm_grapheme_cluster` 守着。
4. 单码点宽度已经改成跟 libghostty（orchestrator 定，`gen_unicode.py` 移植 uucode 和 Ghostty 的宽度公式）。改之前 difftest 逐码点比出 50 个不一致：RI（sotty 1，libghostty 2）、U+2E3A/2E3B（1 对 2）、U+2028/2029（sotty 自己占一格，libghostty 挂到前一格）、U+115F（2 对 0，它是 default ignorable）、不是 Prepend 也不是 default ignorable 的 Cf，例如 U+FFF9（sotty 挂到前一格，libghostty 占 1 格）。现在由 `tests/widths.rs` 逐码点守着。取舍：
   - RI、U+2E3A/2E3B、U+115F、U+2028/2029 这 31 个码点跟 libghostty，不跟 unicode-width。【事实】Codex 编进的 0.2.1 和 sotty-render 用的 0.2.2 在这 31 个码点上宽度相同（本机逐码点比过：RI、U+2E3A/2E3B、U+2028/2029 都是 1，U+115F 是 2）。string-width 只测过 RI 和 U+2E3A，也和 unicode-width 相同（见上表）。单个 RI、长破折号、填充符和行分隔符在 CLI 输出里都很少见，跟主参照更简单。
   - 2027 关闭时国旗是两个宽字符，占 4 列，和 libghostty 一样；2027 打开时两个 RI 合成一个簇，占 2 列。所以宽度表和 2027 一起合入，中间不出现默认 4 列的国旗。
   - 【事实】已知差异：sotty-render 的预编辑（IME）宽度用 unicode-width 0.2.2，和网格的宽度不一致。本机逐码点比（U+00A0 起）共 1144 个码点不同（换成 0.2.1 是 1341 个，它的 Unicode 版本更老），其中上面 31 个是这次改宽度表新增的，其余在改之前就有。【推断】其余的主要来自 UCD 版本不同和未分配码点的默认宽度，没有逐一分类。2027 合入后由 orchestrator 安排 sotty-render 评估要不要改用 sotty-vt 的宽度。
5. difftest：libghostty-vt 默认关，difftest 创建 libghostty 终端时把 2027 的默认值设成开（`GHOSTTY_TERMINAL_OPT_MODE_DEFAULT`），这样 RIS、DECSTR 之后两边也一致。CASES 开、关两套都跑，覆盖 ZWJ、肤色、VS15/VS16、国旗（成对、单个 RI）、keycap、行尾变宽。

**实现**（2026-10-21）

- 照 libghostty 的 `print` 写（`ops.rs` 的 `extend_cluster`）：码点 > 0xFF、光标不在第 0 列时，判断能不能并进前一个簇；能并进时按 `graphemeWidthEffect` 改宽度，最后一列放不下时留 spacer head，整个簇折到下一行。并不进前一个簇的零宽码点丢掉。断字用已有的 `unicode::is_break`。
- `gen_unicode.py` 加了三位：簇内零宽（uucode 的 `wcwidth_zero_in_grapheme`）、Emoji_Modifier_Base、Emoji_Modifier。表的大小不变（56576 字节）。VS 的基字用已有的 `has_vs` 位（来自 emoji-variation-sequences.txt，和 libghostty 的 `emoji_vs_base` 同源）。
- 断字跟 uucode 的裁剪：肤色修饰符只在 Emoji_Modifier_Base 之后合并（UTS #51 ED-13），Prepend 之后照 GB9b 合并。`tests/grapheme_break.rs` 把官方用例里对应的几条改成按断开算，理由写在测试里。
- 和 libghostty 有意不同的两处，都只在 2027 关时出现，登记在 `divergences.toml`：`zero-width-at-edge-nowrap`（DECAWM 关、写满最后一列后的组合字符，sotty 挂到最后一格）和 `vs-after-modifier-base`（👍 后面的 VS15/VS16，sotty 挂上去）。两处 sotty 的行为都和 libghostty 自己在 2027 开时的一样。
- 测试：`tests/clusters.rs` 从一组容易出错的码点和控制序列里随机拼序列，2027 开、关各 3000 个，和 libghostty 比；2027 关时不生成上面两种已知差异。`tests/widths.rs` 逐码点比宽度，开、关各跑一遍。
- 代价：zsh 的 zle、readline 按 wcwidth 逐码点算宽度，用户在提示符里输入带 VS16、ZWJ 或肤色的 emoji 时，光标会错位（见决定 1）。

**性能**【事实，vt-bench 实测，2026-10-21，load average 4–9，5 轮交替，每轮 5 次取中位数，下面是 5 轮的中位数】

| 负载 | sotty 2027 开 | sotty 2027 关 | alacritty | libghostty 开 / 关（3 轮） |
|---|---:|---:|---:|---:|
| c_cjk | 188 | 222 | 213 | 302 / 360 |
| c_cjk 去掉 emoji 簇 | 224 | 244 | | |
| d_tui（3 轮） | 439 | 445 | | |
| e_scroll（3 轮） | 242 | 238 | | |

- ASCII 走 `print_ascii`，不做 clustering。非 ASCII 的批量写入里，每个字符都要判断能不能接上前一个字符：`unicode::single_breaks_before` 不进断字状态机，就能判断 CJK、假名、韩文音节和大多数符号一定断开（单元测试按属性值两两比对过断字状态机）。
- c_cjk 里 3% 是 emoji 簇（ZWJ 序列、肤色、VS16），差距有一半来自这些簇：每接一个码点，都要查一次 grapheme 表、重放一遍断字状态、再追加一次。libghostty 开 2027 也慢约 16%，比例和 sotty 差不多。
- 【已定】c_cjk 在 2027 开时低于 §8 e 条的目标（≥ alacritty）：orchestrator 2026-10-22 定为先接受，以后有用户反馈再优化（例如缓存上一个簇的断字状态，省掉重放）。

### 3.8 Modes

用一个 `ModeSet`（位图）同时保存当前值和默认值（DECSTR、RIS 时恢复），覆盖 ANSI 和 DEC 两套模式；DECRQM 直接查这个位图。DECSTR 复位的模式和 libghostty 的 `softReset` 一致：DECTCEM、IRM、DECOM、DECAWM、反向折行 ?45/?1045、DECCKM、DECNKM、DECLRMM，外加 ?12（xterm、libghostty 在 DECSTR 之后都报重置）；KAM sotty 不支持。DECKPAM、DECKPNM（`ESC =`、`ESC >`）和 DECNKM（?66）是同一个状态，和 xterm、libghostty 一样。`sotty-vt-difftest/tests/decrqm.rs` 对每个模式比设置、重置、DECSTR、RIS 之后的 DECRQM 应答。DECSC/DECRC 和 1049 保存的光标状态包括：位置、样式、字符集、DECOM、DECAWM、pending wrap；OSC 133 的语义区和 OSC 8 的超链接不保存，DECRC 后保持当前的值（和 libghostty 一致）。kitty 键盘的 flags 栈**主屏和 alt screen 各一份**。

---

## 4. 协议清单与优先级

优先级的含义：
- **P0**：第一版必须有，否则 shell、Claude Code、Codex、vim、less、htop、tmux、git log 不能正确运行。
- **P1**：第一版之后很快要补。
- **P2**：有需求时再做。

### 4.1 基础 VT（P0，除非另行标注）

| 类别 | 内容 |
|---|---|
| C0 | BEL、BS、HT、LF/VT/FF、CR、SO/SI（G0/G1，DEC 特殊图形字符集） |
| ESC | DECSC/DECRC、IND、NEL、RI、HTS、RIS、DECKPAM/DECKPNM、字符集指定、DECALN |
| CSI 光标 | CUU/CUD/CUF/CUB/CNL/CPL/CHA/CUP/HVP/VPA/VPR/HPA/HPR、CHT/CBT、TBC |
| CSI 编辑 | ED/EL、ICH/DCH/ECH/IL/DL、SU/SD、REP、DECSTBM；DECSLRM 加 DECLRMM（69，见附：DECSLRM 结果）；字符保护和选择性擦除：DECSCA（`CSI Ps " q`）、SPA/EPA（`ESC V`、`ESC W`）、DECSED/DECSEL（`CSI ? J`、`CSI ? K`），照 libghostty：DECSED、DECSEL 总是跳过受保护的格子，ED、EL、ECH 只在最近一次打开保护用的是 SPA 时跳过；DECSTR 关掉保护并忘掉用的是哪种，RIS 清掉；DECSC 保存保护开关；alt screen 有自己的"最近一次"。跳过受保护格子时行的属性（软换行等）留着（libghostty 的 clearRows）。和 libghostty 逐格比受保护标记（`sotty-vt-difftest` 的 common 用例、reflow 和 margins 的随机用例）。**矩形区操作 DECFRA、DECERA、DECCRA、DECSERA 不做**：参照实现 libghostty 也没有（esctest 里这几组有 24 个失败），不是漏做；P2：DECCOLM |
| SGR | 0–9、21–29、30–37/90–97、40–47/100–107、38/48（`;` 和 `:` 两种写法）、4:0–5（下划线样式）、58/59（下划线颜色）、53/55 |
| 状态 | DECSTR、DECSCUSR（光标形状）、DSR 5/6、DECXCPR |
| 模式 | IRM（4）、LNM（20）、DECCKM（1）、DECOM（6）、DECAWM（7）、DECTCEM（25）、1047/1048/1049 alt screen、66 DECNKM、45/1045 反向折行（照 libghostty 的 cursorLeft；DECAWM 开着才起作用，DECSTR 复位）；P1：DECSCNM（5）、12（光标闪烁）、1007（alt scroll，默认开，和 libghostty 一样）；1036、1039 没实现，DECRQM 报 0。XTSAVE/XTRESTORE（`CSI ? Pm s`、`CSI ? Pm r`）照 libghostty：每个 DEC 模式存一份，再存就覆盖；不认识的模式和 ANSI 模式（没有对应写法）忽略；恢复时当成一次 DECSET/DECRST 执行，副作用照常发生，值没变也一样（1049 照样存光标、清屏，恢复 1048 的关就是恢复光标，恢复 DECOM 回原点）；没存过的恢复成默认值，RIS 清掉存的值，DECSTR 不清。47、1047、1049 存的是在不在 alt screen（和 DECRQM 一样，照 xterm：三个号共用 DP_X_ALTBUF 一个槽，charproc.c savemodes）；恢复时的副作用仍照 libghostty 走 set_dec_mode（xterm 调 ToAlternate/FromAlternate(xw, False)，不存光标、不清屏）。恢复 ?2026 时 libghostty 值没变就不动（stream_terminal.zig 的 restore_mode 和 setMode），sotty 每次都重设 sync_since，同步输出的超时从头算；sotty 重复收到 ?2026h 时本来也是这样，DECRQM 看不出来。和 libghostty 的两处不同见 divergences.toml 的 xtrestore-unsaved-default、decrqm-alt-screen-numbers |

### 4.2 交互协议

| 协议 | 优先级 | 要点 |
|---|---|---|
| DEC 2026 同步输出 | P0 | 用模式加 render-hold 实现，**不缓冲字节**（Ghostty 的做法；alacritty 的 `Processor` 是缓冲字节）。持有期间快照报告 `held`，不更新内容。超时后强制放行：【事实】Ghostty 是 1000 ms（`termio/Thread.zig` 的 `sync_reset_ms`），alacritty 是 150 ms。超时由宿主配置（`TermConfig.sync_timeout`）。【事实】Sotty app 用 150 ms，和 alacritty 一样（`sotty-appcore/src/setup.rs`）。【未核对】没找到用录制会话确认不闪烁的记录 |
| bracketed paste（2004） | P0 | `encode_paste` 负责包裹，同时**删掉粘贴文本里的 `ESC[201~`**，防止注入。是否是"不安全粘贴"（含换行）只给出判断，由 app 决定要不要弹确认 |
| focus（1004） | P0 | `encode_focus`。Claude Code 和 Codex 的"失焦才通知"依赖它 |
| 鼠标 | P0 | 1000/1002/1003 跟踪模式，1006 SGR 编码，9（X10）；P1：1005（UTF-8）、1015（urxvt）；P2：1016（SGR 像素） |
| kitty 键盘 | P0 | `CSI ? u` 查询、`CSI > f u` push、`CSI < n u` pop、`CSI = f ; m u` 设置；栈深 16（主屏和 alt 屏各一个栈）；**OSC 133;D 或子进程退出时兜底重置**。编码 P0 实现 flags 1、2、4、8，flag 16（associated text）放 P1。Claude Code 的 Shift+Enter 依赖它 |
| xterm modifyOtherKeys（`CSI > 4 ; 2 m`） | P1 | 走 tmux 时需要 |
| 传统按键编码 | P0 | DECCKM/DECKPAM、F1–F12、修饰键（xterm `CSI 1;mod X`）、Alt 前缀 ESC（可配置） |

### 4.3 OSC

| OSC | 优先级 | 要点 |
|---|---|---|
| **7501**（含 `;?` 应答） | P0 | 按规范 rev 0.4 实现，细节见 agent-cli-integration §6.1：最多 256 条记录，LRU 淘汰；收到 OSC 133;A 或进程退出时丢弃 working/blocked，保留 done/error；RIS 清空，DECSTR 不清；超长或 base64 非法时整条丢弃；msg/title 解码后含控制字符则拒收，并去掉 bidi 字符。**应答 `OSC 7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth`，终止符与查询一致**；紧跟在后面的 DA1 照常应答。状态存在内核里的 `ProgramStatusStore`，变化时产生事件 |
| 0/1/2 标题 | P0 | 区分 icon title 和 window title。XTWINOPS 22/23（标题入栈、出栈）已实现，照 xterm：第二个参数支持 0 和 2，出栈恢复哪些看出栈自己的参数；1（只有 icon 标题）不支持，Vim 用 22;1、23;1 存取 icon 标题，所以 Vim 退出时 icon 标题不恢复，sotty-appcore 不显示 icon 标题，用户看不出来。libghostty 没实现（差异清单 title-stack） |
| 7（cwd） | P0 | 解析 `file://host/path`，做百分号解码，产生事件 |
| 8 超链接 | P0 | `id=` 参数加 URI；全局 `HyperlinkTable` 带引用计数；cell 只存一个位，真值放在页内映射里；URI 长度上限 8 KiB |

**超链接表的上限和取舍**【事实，M2 修复，实现在 `terminal/links.rs`】：
- 表是终端级的，不计入 scrollback 的字节上限，所以单独限 16 MiB；id 参数超过 256 字节的链接整条忽略。
- 回收（扫一遍各页的链接旁表）都是摊还的：表长到存活数的 2 倍才按项数回收。表满、回收又腾不出地方时进入退避，新链接直接不登记，直到下面任一条件满足：
  - 带链接的格子比上次回收时少了八分之一；
  - 被拒的新链接攒够 max(4096, 存活数)。
- **取舍【决定，orchestrator】：屏幕上的链接优先。** 表满而且链接都还在用时，scrollback 里最老的那一半带链接格子去掉链接（文字保留，只是不能点了），再回收一次。这样持续输出 `ls --hyperlink` 一类内容时，屏幕上的新链接一直能点；代价是翻得很远的旧链接会失效。用户往回翻着看的时候，视口第一行所在的页及之后的页不动，正在看的链接不会失效；视口太靠前、前面带链接的格子不够一半时，这次少去一些，表仍然放不下的新链接按原来的退避处理。每做一次都让 scrollback 里带链接的格子减半，所以仍然是摊还的。
| 133 A/B/C/D/I/L/N/P | P0 | 在 cell 和 row 上标记 prompt/input/output；D 带退出码时产生 `CommandFinished` 事件；A 触发 OSC 7501 的生命周期规则，D 触发 kitty 键盘栈的兜底重置。照 libghostty：L 只做 fresh-line，N 当成 A，P 开始提示符；A、N、P 的 `k=c`、`k=s` 把行标成续行，不标成提示符。`aid=` 和 `cmdline_url=` 还不认（P1） |
| 52 剪贴板 | 写 P0，读 P1 | 写入产生 `ClipboardStore` 事件，是否授权由 app 决定；读取默认关闭，打开后产生 `ClipboardLoad` 事件，app 调用 `reply_clipboard` 回写 |
| 10/11/12 查询和设置 | P0 | 查询直接由内核用当前主题应答（实现成本极低）。【推断，待录制验证】CLI 启动时会查背景色来识别主题，不应答可能导致超时或猜错。104/110/111/112 重置 P0 |
| 4 调色板查询和设置 | P1 | |
| 9 / 9;4 / 777 | P0（只解析成事件） | 先判断是不是 `9;4;st;pr`（进度），否则当成通知；按规范，收到 7501 后忽略 9;4 对根记录的影响 |
| 99（kitty 通知） | P1 | |
| 21337（iTerm2 状态） | P2 | |
| 1337（iTerm2 图片）、kitty graphics（APC）、sixel | P2 | 依赖补丁 P-2，以及 sotty-render 的图层支持 |

### 4.4 能力查询应答

| 查询 | 优先级 | 应答 |
|---|---|---|
| DA1 `CSI c` | P0 | `CSI ? 62 ; 22 ; 52 c`（VT220、ANSI 颜色、剪贴板）。DECID（`ESC Z`）是它的旧写法，答法一样，和 xterm、libghostty 相同。【事实】这和 Ghostty 的 `Primary` 编码格式相同，Ghostty 默认只报 `62;22` |
| DA2 `CSI > c` | P0 | `CSI > 1 ; <版本号> ; 0 c` |
| XTVERSION `CSI > q` | P0 | `DCS > \| Sotty <版本> ST` |
| DECRQM `CSI ? n $ p` / `CSI n $ p` | P0 | 查 `ModeSet`：1 设置、2 重置、0 不认识；2026 和 2027 必须正确。ECMA-48 里永远不实现的 12 个模式（GATM、SRTM、VEM、HEM、PUM、FEAM、FETM、MATM、TTM、SATM、TSM、EBM）和 DECECM（`?117`）报 4（永久重置），和 libghostty 一样。和 libghostty 不同的模式见 `sotty-vt-difftest/tests/decrqm.rs` 的 `KNOWN` |
| kitty `CSI ? u` | P0 | `CSI ? <flags> u` |
| OSC 7501;? | P0 | 见 §4.3 |
| OSC 10/11/12 | P0 | `rgb:rrrr/gggg/bbbb`，终止符与查询一致 |
| DSR、DECXCPR | P0 | |
| XTWINOPS 14/16/18（像素和格子尺寸） | P1 | 需要 app 提供 cell 的像素尺寸（`resize` 会带上） |
| XTGETTCAP（`DCS + q`）、DECRQSS（`DCS $ q`：`m`、`r`、` q`、`s`） | P1 | 已实现（`terminal/dcs.rs`、`tcap.rs`）。XTGETTCAP 的名单和理由见 `docs/research/terminfo.md` §2.3，不认识的名字不回。DECRQSS 和 libghostty 逐字一致（`sotty-vt-difftest/tests/dcs.rs`，其中随机 SGR 500 例）；不认识的设置回 `DCS 0 $ r ST`，超过两个字节的不回 |
| DECRQCRA（矩形校验和）、XTCHECKSUM（`CSI Ps # y`） | P1，测试用 | 已实现（`terminal/checksum.rs`，移植自 Ghostty 的 `xt_checksum.zig`，MIT）。**esctest 靠它读回屏幕内容**。默认不应答，`Terminal::set_checksum_reports(true)` 打开：程序能一格一格地算校验和，把屏幕上别的程序的输出读回去。关着时 XTCHECKSUM 也忽略；RIS、DECSTR 把算法恢复成 `Terminal::set_checksum_default` 设的值（相当于 xterm 的 `checksumExtension` 资源，默认 0，即 DEC 的算法；esctest 运行器设成 23）。和 libghostty 逐字一致（`sotty-vt-difftest/tests/checksum.rs`：手写用例、common 的屏幕各试 32 种算法、随机屏幕 2000 例）。受保护的格子（DECSCA、SPA）加 0x04 |

所有应答都放在 `reply/` 模块里，每条都有单元测试（agent-cli-integration §6.11 的要求）。

---

## 5. 对外接口（提案，最终以接口 crate 为准）

### 5.1 线程模型和锁的粒度

```
PTY 读线程（sotty-term）                     渲染线程（sotty-render）
loop {                                      on frame {
  n = read(pty, buf[..64 KiB])                lock
  lock                                          term.snapshot(&mut snap)   // 只拷脏行
    term.advance(&buf[..n], now)              unlock
    term.take_replies(&mut out)               根据 snap 构建实例
    term.drain_events(&mut evs)             }
  unlock
  write(pty, out); dispatch(evs)
  if term 有新 damage → 合并 request_redraw（原子标志位）
}
```

- sotty-vt 的 `Terminal` 是 `Send`，内部**不带锁**。锁由 sotty-term 提供，建议用 `parking_lot::Mutex` 加 `unlock_fair`，避免读线程刷屏时渲染线程饿死。【事实】alacritty 用 FairMutex 解决的也是这个问题。
- **持锁时间约束**：
  - PTY 侧：每次持锁最多处理 64 KiB（vt-bench 的数据表明在最慢的负载上也只要约 0.4 ms）。主线程卡顿后攒下的积压也按这个上限分几次（sotty-render.md §9.2）。
  - 渲染侧：持锁时**只拷贝脏行**，以及光标、选区、颜色这几个小结构，不做字体或实例构建。目标是 1 行脏 ≤ 10 µs，400×120 整屏脏 ≤ 200 µs（每行约 9.6 KB，整屏约 1.15 MB 的 memcpy），在 M1 实测。
- **事件和回写都不在持锁时回调**：内核先放进内部队列，宿主解锁后再取走。回写字节按产生的顺序排列，保证 DA 紧跟在 OSC 7501;? 之后应答的顺序语义。

### 5.2 给 sotty-render：`RenderSnapshot`

```rust
pub struct RenderSnapshot {
    pub cols: u16, pub rows: u16,
    pub seq: u64,                         // 每次 snapshot 加 1
    pub damage: Damage,
    pub rows_data: Vec<RowSnap>,          // len == rows，视口顺序；只有脏行会被覆盖写入
    pub cursor: CursorSnap,
    pub selection: Option<SelectionSnap>,
    pub colors: ColorSnap,                // 256 色调色板、默认前景/背景/光标色；dirty 位
    pub screen: ScreenKind,               // Primary | Alternate
    pub viewport: ViewportSnap,           // 距底部的偏移、总行数（滚动条用）
    pub reverse_video: bool,              // DECSCNM
    pub sync_held: bool,                  // DEC 2026 持有中；本次没有任何更新
    pub new_links: Vec<(HyperlinkId, Arc<str>)>, // 本次新出现在视口里的超链接
}

pub enum Damage {
    None,
    Full,                                 // resize、切屏、调色板变化、累计滚动 ≥ rows 等
    Partial { scroll_up: i16, rows: RowBits },
}

pub struct RowSnap {
    pub cells: Vec<RenderCell>,           // len == cols
    pub extra: Vec<char>,                 // 本行 grapheme 的额外码点
    pub wrapped: bool,
    pub prompt_mark: Option<PromptMark>,  // OSC 133，给 block UI 画边栏用
}

#[repr(C)]                                // 24 B，可以直接 bytemuck 上传
pub struct RenderCell {
    pub content: u32,       // bit31=0: 单个码点（0 表示空）；bit31=1: 指向 extra 的 (偏移 u16, 长度 u8)，见注
    pub fg: PackedColor,    // u32：2 位标签（Default/Palette/Rgb）+ 24 位数值
    pub bg: PackedColor,
    pub ul_color: PackedColor,
    pub flags: CellFlags,   // u16：bold faint italic blink inverse invisible strike overline、下划线样式 3 位、WIDE、WIDE_SPACER
    pub _pad: u16,
    pub link: HyperlinkId,  // u32，0 表示没有链接；跨快照稳定
}
```

注：grapheme cell 的首码点也放进 `extra`，`content` 只存位置，这样渲染侧对 grapheme 一律"取一段 `&[char]`"来处理。具体编码在接口 crate 里确定。

**"整屏上滚 N 行"的语义**（这是 render 和内核之间最容易理解错的约定，写死如下）：

1. `scroll_up = N > 0` 表示：渲染侧先把上一次快照的内容整体上移 N 行（新的第 i 行 = 旧的第 i+N 行），再应用 `rows` 里的脏行。`N < 0` 表示下移，用于用户把视口往回滚。
2. 被移进视口的新行一定在 `rows` 里。
3. `rows` 位图**已经换算成本次快照的坐标**：滚动之前标脏的行，在内核里随滚动一起平移。
4. 只有满足以下全部条件时才报告 scroll：
   - 滚动区是整屏（没有 DECSTBM 或 DECSLRM 的局部区域）；
   - 两次快照之间没有切屏、resize 或调色板变化；
   - 累计 |N| < rows。

   否则报 `Full`。
5. 视口固定在 scrollback 中间（用户正在回看）时，新输出**不会**让视口内容移动，因此不会产生 damage。

【事实】render-proto 的实测：整屏重建只要 0.07–0.32 ms，damage 主要省的是带宽和功耗。scroll 标记让 `cat` 大文件时每帧只需要上传新进入视口的几行。

**光标**：`CursorSnap { x, y, visible, shape: Block|Underline|Bar, blinking, wide_under_cursor }`。光标在视口外时 `visible = false`。

**选区**：内核用 pin 保存选区，所以选区能跟着滚动和修剪移动。快照里给出视口坐标下每行的列区间，并带 `rectangular` 标志。

### 5.3 给 sotty-app / sotty-term：`Terminal` API

```rust
impl Terminal {
    pub fn new(cfg: Config) -> Self;  // cols、rows、cell 像素尺寸、scrollback_bytes、主题、身份（名字/版本）、OSC 52 策略、宽度模式默认值
    // 输入
    pub fn advance(&mut self, bytes: &[u8], now: Instant);
    pub fn take_replies(&mut self, out: &mut Vec<u8>);          // 要写回 PTY 的字节
    pub fn drain_events(&mut self, out: &mut Vec<TermEvent>);
    pub fn tick(&mut self, now: Instant) -> Option<Instant>;     // DEC 2026 超时等；返回下次需要 tick 的时间
    pub fn on_child_exit(&mut self);                             // 触发 7501 和 kitty 键盘的兜底清理
    // 尺寸
    pub fn resize(&mut self, size: GridSize /* cols, rows, cell_w_px, cell_h_px */);
    // 渲染
    pub fn snapshot(&mut self, snap: &mut RenderSnapshot);
    // 编码（只读，根据当前模式）
    pub fn encode_key(&self, ev: &KeyEvent, out: &mut Vec<u8>) -> bool;
    pub fn encode_mouse(&self, ev: &MouseEvent, out: &mut Vec<u8>) -> bool; // 当前模式下不该上报时返回 false
    pub fn encode_focus(&self, focused: bool, out: &mut Vec<u8>) -> bool;
    pub fn encode_paste(&self, text: &str, out: &mut Vec<u8>) -> PasteSafety;
    // 视口和选区
    pub fn scroll_viewport(&mut self, s: ViewportScroll /* Lines(i32) | Page(i32) | Top | Bottom | PrevPrompt | NextPrompt */);
    pub fn select(&mut self, op: SelectOp /* Start{point, kind: Char|Word|Line|Block} | Update{point} | Clear */);
    pub fn selection_text(&self) -> Option<String>;
    pub fn hit_test(&self, point: ViewPoint) -> HitInfo;         // 超链接、所在的语义区（prompt/output）
    // 外部回应
    pub fn reply_clipboard(&mut self, kind: ClipboardKind, data: &[u8]);
    pub fn set_theme(&mut self, theme: &Theme);                  // 同时也是 OSC 10/11/4 查询应答的数据来源
    // 查询
    pub fn modes(&self) -> ModeView;                             // 鼠标模式、bracketed paste、kitty flags……
    pub fn program_status(&self) -> &ProgramStatusStore;         // OSC 7501 记录树
    pub fn cwd(&self) -> Option<&str>;
    pub fn title(&self) -> &str;
}

pub enum TermEvent {
    Damage,                                   // 有新内容需要重画（宿主自行合并）
    Title(String), IconTitle(String),
    Bell,
    Cwd(String),
    ProgramStatus(StatusChange),              // OSC 7501：哪条记录变了，变成什么
    Progress(ProgressState),                  // OSC 9;4
    Notify { title: Option<String>, body: String, source: NotifySource /* Osc9|Osc777|Osc99 */ },
    ClipboardStore { kind: ClipboardKind, data: Vec<u8> },
    ClipboardLoad { kind: ClipboardKind },    // app 授权后调用 reply_clipboard
    CommandStart, CommandFinished { exit_code: Option<i32> }, // OSC 133
    CursorShape, MouseModeChanged,            // 让 app 切换光标图标、决定鼠标事件交给谁
}
```

- 键盘输入用的 `KeyEvent` 需要包括：逻辑键、物理键、按下/重复/释放、修饰键、输入法提交的文本、是否来自 IME 预编辑结束。kitty flags 2、8 要用到释放事件和物理键。这个类型要和 sotty-app（winit 0.30）一起在接口 crate 里定。
- IME 预编辑的文本**不进内核**，由 app 自己画在光标处。内核只提供光标位置。

---

## 6. 测试和验证

### 6.1 差分测试框架（`sotty-vt-difftest`）

- **参照系**：libghostty-vt 是主参照（通过 cargo feature `ghostty` 打开，复用 vt-bench 的 FFI）；alacritty_terminal 是辅助参照，覆盖不需要 Zig 的日常 CI。
- **比对内容**，按块进行（每个 ESU、每 4 KiB 或每个录制帧比一次，也比最终状态）：
  - 视口和 scrollback 每行的文本（按 grapheme）；
  - 宽字符标志和 wrap 标志；
  - 归一化之后的 SGR 属性；
  - 光标位置、可见性和形状；
  - 模式集合（通过 DECRQM 读回）；
  - 回写字节；
  - scrollback 行数（按页近似时允许误差）。
- **判定**：
  - sotty ≠ ghostty，且该差异不在差异清单里，判失败；
  - ghostty ≠ alacritty 时，按功能指定以谁为准：grapheme 和 reflow 以 ghostty 为准；alacritty 本身就不支持的功能，跳过 alacritty。
- **差异清单** `crates/sotty-vt-difftest/divergences.toml`：每条写明序列、两边的行为、我们选哪一边、理由（规范条款、xterm 行为或兼容性考虑），以及链接到哪个测试用例。
- **块切分不变性**：同一份输入按随机位置切块喂进去，最终状态必须完全相同。这一项专抓跨块的 UTF-8、半截转义序列等问题。

### 6.2 语料

| 来源 | 内容 |
|---|---|
| vt-bench | 6 个合成负载（`gen.rs`，固定种子） |
| 录制会话 | PTY 录制器由 orchestrator 负责（handoff §6），要能应答 `OSC 7501;?`。至少录 Claude Code、Codex、vim、less、htop、tmux、git log、`cargo build`、`ls --color`，各录 2 段以上，覆盖 resize |
| esctest2（GPL-2.0，只当外部程序运行） | `experiments/esctest-runner`：在 PTY 里跑 esctest，输出喂给 sotty-vt 或 alacritty_terminal，应答写回；每个测试单独一个 esctest 和一个新内核，免得前一个测试没读走的应答把后面的带坏。用法和设置见它的 README。【事实】2026-10-23，esctest2 2798f12、567 个测试、main 268516c8：sotty 通过 330，alacritty 通过 117。alacritty 没有 DECRQCRA，靠校验和读屏幕的测试它都超时失败，所以 117 是偏弱的基线；只看两边都没发 DECRQCRA 的 327 个测试，sotty 通过 155，alacritty 117。alacritty 通过而 sotty 没通过的只有 DECSCL level 3 那一个（sotty 和 libghostty 都不实现 DECSCL）。sotty 另有 2 个 should-have-failed（esctest 记着 xterm 会失败、sotty 却通过）。对比用 `esctest-runner --compare` |
| vttest | 用脚本模拟按键走完各个菜单，每一屏导出截图（文本加属性的 HTML），人工检查后存为 golden |
| fuzz 找到的最小化用例 | 全部转成回归测试 |

### 6.3 resize / reflow 专项

- 专项语料：宽字符位于行尾、宽字符恰好在折行点、grapheme（ZWJ 家庭、国旗、肤色修饰、VS16）位于行尾、**pending wrap 状态下 resize**、带超链接和样式的长行、光标在 scrollback 边界附近、alt screen 中 resize、列数缩到 1–2 再放大。
- 性质测试（proptest），每条都要成立：
  1. 先缩窄再放大回原宽度，所有逻辑行的文本保持不变；
  2. 任意 resize 序列之后，都能通过完整性检查；
  3. 光标对应的逻辑位置保持不变；
  4. 选区 pin 仍然有效，或者明确标记为失效。
- 回归用例：Ghostty 10-04（e6db5b63，缩窄时宽字符被切开）、10-13（65ff54c6，scrollback 修剪掉光标所在的页）。已写成 difftest 的固定用例，见 §3.6。
- 性质测试：不加 proptest，由随机差分代替（§3.6）。

### 6.4 Fuzz

cargo-fuzz（libFuzzer）的目标：

1. **parser**：任意字节输入，不能 panic，内存有上限（补丁 P-3）。
2. **terminal**：任意字节和随机穿插的 resize、选区、视口操作。每一步之后跑完整性检查，类似 Ghostty 的 "PageList integrity violation" 断言：
   - 宽字符后面一定跟着 spacer；
   - row 上的提示位不漏报；
   - 样式引用计数和实际使用一致；
   - `total_rows` 和缓存一致；
   - pin 有效；
   - 字节计数和上限一致。
3. **差分 fuzz**：同一输入同时喂给 sotty 和 ghostty，比较最终屏幕。出现的分歧必须能在差异清单里找到，否则判失败。

### 6.5 性能回归

- 把 sotty-vt 作为新引擎加进 vt-bench 的同一套框架。这个改动在 experiments/ 里，开工前和 orchestrator 确认。要在同一台机器、同一轮里和 alacritty、ghostty 交错运行，取 15 个样本的中位数。【事实】这台机器的噪声在 ±10–15%，所以只比较同一轮里的比值。
- 补充三类基准：reflow（1 万行 × 200 列）、snapshot 持锁时间（1 行脏 / 整屏脏）、10 万行时的内存。
- 用 criterion 写微基准，CI 里设回退阈值（【推断】5%）。

---

## 7. 里程碑

| 里程碑 | 内容 | 退出条件 |
|---|---|---|
| **M0 地基** | 建 crate 骨架；vendor vte 并打补丁 P-1/P-2/P-3；vte 加空 Perform 的微基准；difftest crate 先接通 alacritty 和 ghostty（两者在 vt-bench 负载上本来就是 0 行差异）；生成宽度表 | 框架能跑出 ghostty 和 alacritty 的对比报告；拿到 vte 自身的吞吐数据 |
| **M1 存储和基础 VT** | Page/PageList/样式/grapheme 存储、字节上限修剪、写入快路径、§4.1 的 P0、alt screen、`snapshot` 和 damage（含 scroll） | vt-bench 6 个负载与 ghostty 0 差异；吞吐五项都 ≥ alacritty；1 万行 × 200 列 ≤ 25 MiB；snapshot 持锁时间达标。**达到这一步，sotty-render 和 sotty-app 就可以从 alacritty 切到 sotty-vt 联调** |
| **M2 交互和 agent 协议** | 按键、鼠标、focus、粘贴编码（kitty 键盘）、§4.2–4.4 的全部 P0、选区、视口、OSC 7501 记录树 | 录制会话回放与 ghostty 一致；Claude Code ≥ 2.1.295 在 Sotty 里实际发出 OSC 7501（用录制器确认）；Shift+Enter 可用 |
| **M3 reflow 和 Unicode** | reflow、行数 resize、mode 2027、根据 CLI 的宽度计算方式定默认值 | §6.3 专项全部通过；fuzz（含 resize）连续跑 24 h 无 panic |
| **M4 一致性加固** | esctest 运行器、vttest 截图、P1 中 esctest 需要的部分（DECSLRM、DECRQCRA、DECRQSS 等）、性能调优 | 达到 §8 全部验收标准，**切成默认内核** |
| 之后（P2） | kitty graphics、sixel、scrollback 压缩、快照序列化、搜索、formatter（导出文本或 HTML 给 agent 会话管理用） | 按产品需求排期 |

---

## 8. 第一版验收标准

在 hjdm-labs-ae 提出的草案（经 sotty-f1 转达）基础上补全。

| # | 项 | 标准 |
|---|---|---|
| a | 差分回放 | 语料：Claude Code、Codex 会话，vim、less、htop、tmux、git log（§6.2）。按块比对屏幕、光标、模式和 scrollback，与 libghostty-vt **一致**；有意的差异全部写进差异清单，并写明理由。块切分不变性测试通过 |
| b | resize / reflow 专项 | 覆盖宽字符、grapheme、pending wrap（§6.3），性质测试和回归用例全部通过 |
| c | fuzz | parser、terminal、差分三个目标都不 panic，完整性检查不失败；分歧都能在差异清单里找到 |
| d | 一致性 | esctest 通过率 ≥ alacritty（同一个运行器、同一份用例集）；vttest 截图人工检查通过 |
| e | 性能 | vt-bench 的五个负载（a_ascii、b_sgr、c_cjk、d_tui、e_scroll）在同一轮中位数下都 ≥ alacritty（参考值：264 / 249 / 196 / 229 / 167 MB/s）；1 万行 × 200 列的净内存 ≤ 约 25 MiB（参照：libghostty 18–21，alacritty 51）。另外测 snapshot 持锁时间：1 行脏 ≤ 10 µs，400×120 整屏脏 ≤ 200 µs |
| f | 功能清单 | OSC 7501（含 `;?` 应答）、133、7、8、52、10/11，kitty 键盘，DEC 2026，DECRQM/DA，bracketed paste，1004，alt screen，SGR 鼠标，每项都有单元测试和差分用例 |

补充两条（我加的，请 orchestrator 决定是否采纳）：

- g. 除 `parser/` 外没有 `unsafe`。
- h. Claude Code 和 Codex 实际运行时，用录制器确认没有出现宽度错位或闪烁（§3.7、§4.2 的待验证项）。

---

## 9. 风险和待决问题

| # | 问题 | 当前判断 | 何时决定 |
|---|---|---|---|
| 1 | 宽度计算要和 Claude Code（Bun.stringWidth）、Codex（unicode-width 0.2）一致，默认开不开 2027 | 已定，见 §3.7：2027 已实现，默认开。单码点宽度跟 libghostty：RI、U+2E3A/2E3B、U+115F、U+2028/2029 跟 libghostty 不跟 unicode-width；2027 关闭时国旗占 4 列，和 libghostty 一致（§3.7 决定 4）。宿主不能配置 2027（§3.7 决定 2）；c_cjk 开 2027 时低于 alacritty，先接受（§3.7 性能）。Bun.stringWidth 的实测【待验证】，不排期 | 已定 |
| 2 | DEC 2026 超时取 1000 ms（Ghostty）还是 150 ms（alacritty） | 【事实】已实现，宿主通过 `TermConfig.sync_timeout` 配置；Sotty app 用 150 ms（`sotty-appcore/src/setup.rs`）。【未核对】没找到用录制会话确认不闪烁的记录 | 已完成 |
| 3 | safe 的多块 Page 能否达到内存目标；SGR 密集负载能否 ≥ alacritty（Ghostty 在这一项是输的） | 【推断】可以，§3.2、§3.3 有估算和对策 | M1 实测；不达标就先优化样式路径，再考虑单块页 |
| 4 | vte fork 的维护：上游有改动时要合并 | 每季度 diff 一次；补丁尽量向上游提 PR | 持续 |
| 5 | 差分参照本身有 bug（libghostty 近期还在修存储边界问题） | 差异清单允许"我们是对的"，但要有规范或 xterm 行为作依据 | 持续 |
| 6 | `RenderCell` 的 24 B 布局和 grapheme 编码 | 【事实】接口 crate 已定：`sotty-core` 的 `Cell` 是 16 字节（`grid.rs` 里有编译期断言），多码点 grapheme、下划线颜色、超链接放在行内的 `extras` 表里。§5.2 的草案不再更新 | 已完成 |
| 7 | `KeyEvent` 的字段（物理键、释放事件、IME） | 【事实】接口 crate 已定：`sotty-core/src/input.rs` 的 `KeyEvent` | 已完成 |
| 8 | 往 experiments/vt-bench 里加 sotty-vt 引擎 | 【事实】已加：`experiments/vt-bench/Cargo.toml` 依赖 sotty-vt 和 sotty-core | 已完成 |
| 9 | 大屏幕上 scrollback 只用了大约一半的字节预算 | 【已做】方案 (a)：换页时如果拷的行数不超过原来搬的 1.2 倍，就把最后一页留着，历史行拷进一个大小正好的页；resize 留下的稀疏页原地缩。【事实】400×120、10 MiB 下（单元测试，短行）留下的行从 1682 到 3230，要求是至少 2700。【事实】写入：走新路径的尺寸（400×120、250×111）e_scroll、a_ascii、b_sgr 都变快；其余尺寸相对 fa7d9a43 在 −1.1% 到 +4.2% 之间，变慢的几项【推断】是噪声；b598f298 把原路径也改成整段拷，相对 835455ca 在 −0.6% 到 +13.8% 之间。数字和试过没用的做法见 `sotty-vt-reflow.md` §6.5。【事实】200×50 这类宽而矮的屏幕不走新路径（拷的行数是原来的 5 倍），有效率仍然约 84%，彻底解决靠第 12 项 | 已完成 |
| 10 | 【已知问题】kitty 图片在局部滚动区（DECSTBM、左右边距）里不跟着内容调整 | 【事实】libghostty 在有边距的 index、SU/SD 前后调用 `scrollMarginsBegin` 调整摆放（Terminal.zig kittyScrollMarginsBegin）；sotty 的摆放按行的稳定编号记，局部滚动区原地转动时不动，从第 1 行开始、推进 scrollback 时，锚在滚动区下面的图片会显示到上面一行。【事实】复查员在 1ff0ed5d 上实测：滚动区下面状态栏那一行上的 kitty 摆放，LF 一次以后显示到了上面一行。左右边距同样如此：【未核对，读 ghostty 代码】libghostty 的 scrollMarginsBegin（graphics_storage.zig:459 起）会看列，整个落在左右边距之内的摆放在 SU、IND、SD 时跟着内容移动；sotty 不动（ops.rs `shift_cols`） | 和 reflow 的 R-26（kitty placeholder 跟着折行）一起排 |
| 11 | reflow 的已知差异和没覆盖到的（方案文档 §4.4、§4.5、§5） | 【事实】已知差异：libghostty 修剪掉视口 pin 所在的页时，可能把视口改成 `.top`，sotty 保持 `Pin`。【推断】只在很极端的 resize 序列里才看得出来。【已核对】sotty 的 LF 区域滚动挪视口 pin 时有一处和 libghostty 不同：滚动区的顶行正好是 libghostty 某一页的第一行、视口 pin 在这一行上时，libghostty 不挪 pin，只把列改成 0（Scr:1403，`p.y == 0`）；sotty 不知道 libghostty 的页怎么分，只在整个屏幕的第一行上这样做，别处照样往上挪一行。【推断】要 resize 之后视口停在回看位置、程序又在 DECSTBM 区域里滚动，并且碰上页边界才看得出来。【已做，2026-10-22】按词选的选区原先只在本行内扩展，被 reflow 折到两行时比 libghostty 短；现在和 libghostty 一样沿软换行扩展、选的时候定下两端，difftest `tests/words.rs` 比较扩展以后的两端（有意不同的见差异清单 `word-select-*`）。【事实】R-26（kitty placeholder 跟着折行）没写，差分框架里没有 kitty 图片的比较 | M3 收尾时一起看 |
| 12 | 【长期】scrollback 有效率接近 100%（第 9 项没解决的部分） | 两个方向，都改动大：(e) 像 libghostty 那样让活动区可以跨两页，换页时一行都不用搬，但所有"活动区在最后一页"的假设都要改（`row_index`、`active_base`、`tail_mut` 的调用方）；(f) 历史页按每行的实际长度（`Row.len`）紧凑存，普通输出的行比屏幕窄得多，能多装好几倍，但 scrollback 里的行有时会被原地改写（例如清提示符），复杂度高 | 长期，未排期 |
| 13 | 【已知问题】`measure_text` 碰到 C0 控制字符时不清 `tail` | 【已核对，读 `terminal/measure.rs`】控制字符只并进最后一个簇，`tail` 还是控制字符前那个码点的断字上下文。所以 `"a\n\u{301}"` 里的 U+0301 会越过 `\n` 接到 `a` 的簇上（GB9 不断开，宽度按 `Join::Keep` 不变），三个码点算成一个宽 1 的簇。【推断】只影响预编辑里簇的边界，总宽度不变；预编辑里出现换行加组合字符的情况很少 | 和预编辑的下一次改动一起修 |

---

## 附：M0 结果（2026-10-20，分支 `dev/sotty-vt`）

| 项 | 结果 |
|---|---|
| crate | `crates/sotty-vt`（解析器、Unicode 表）、`crates/sotty-vt-difftest`（差分框架），都是 `publish = false` |
| vte fork | 导入一个 commit，P-1/P-2/P-3 各一个 commit，按 MIT 使用，改动处标 `Sotty:`。上游 31 个测试加新增 9 个，全部通过 |
| 解析器微基准 | 见下表。【事实】实测，但机器 load average 8–17（其他会话在编译），误差约 ±15% |
| Unicode | `tools/gen_unicode.py` 从 UCD 18.0 生成 56 KB 两级表（宽度、GCB、ExtPict、InCB、emoji 变体）。单个码点的宽度按 uucode 的公式算，和 libghostty（2027 关）逐码点一致，difftest `tests/widths.rs` 比较 U+00A0 以上的全部码点。grapheme 断字器和 libghostty 一样把 Control、CR、LF 当 Other（uucode 的 grapheme_break_no_control，不用 GB3–GB5）：C0、C1 不进打印路径，剩下的是 U+00AD、U+200B 这类格式字符，组合字符要接在上面。官方 GraphemeBreakTest 853 条里跳过含这三类的 223 条，其余 630 条全过。【事实】UCD 18 的 GB9c 不再要求 Linker 前面有 Consonant |
| 差分框架 | alacritty 和 libghostty 两个参照，归一化 dump 逐格比较（文本、宽字符、样式、软换行、光标含 pending wrap、alt screen、scrollback 行数）；支持按块回放 `.sottyrec` |
| 参照互比 | vt-bench 6 个负载：alacritty 和 libghostty **逐格完全一致**（比 vt-bench 原来只比文本更严格）。手写 19 个用例里 17 个一致，两处分歧和一处合成录制里的 reflow 分歧写进了 `divergences.toml` |

解析器吞吐（MB/s，Perform 只计数，`examples/parser_bench.rs`）：

| 负载 | 上游 vte | fork，逐字符 | fork，批量 `print_str` | alacritty 全内核（vt-bench） |
|---|---:|---:|---:|---:|
| a_ascii | 1197–1261 | 1051–1057 | **1655–1758** | 264 |
| b_sgr | 412–486 | 450–459 | 425–495 | 249 |
| c_cjk | 495–520 | 434–436 | 645–649 | 196 |
| d_tui | 738 | 671 | 832 | 229 |
| e_scroll | 946 | 914 | 1173 | 167 |

解读：

- 【推断】b_sgr 最紧：解析就要约 2 ns/字节，而 alacritty 全内核是 4 ns/字节，留给 SGR 应用和写格子的预算只有约 2 ns/字节。M1 优先盯住这一项（§3.3 的延迟登记样式）。
- 【事实】只实现 `print` 的 performer 走 fork 比上游慢 10–17%，因为多了一遍按字节扫描控制字符。sotty-vt 实现了 `print_str`，不受影响。
- 【推断】其他负载解析只占 alacritty 预算的 20–30%，余量充足。


## 附：M1 结果（2026-10-20，分支 `dev/sotty-vt`）

M1 的退出条件（§7）：vt-bench 6 个负载与 libghostty 0 差异；吞吐五项都 ≥ alacritty；1 万行 × 200 列 ≤ 25 MiB；snapshot 持锁时间达标。四项都达到了。

**正确性**【事实，`sotty-vt-difftest` 实测】：
- 手写用例 19 个、vt-bench 6 个负载（64 MiB，逐格比较文本、宽字符、样式、软换行、光标含 pending wrap）：sotty-vt 和 libghostty 完全一致。
- 3 段真实录制（codex-1、claude-2、codex-2，共 3157 个检查点，39 次 resize）：每个检查点都和 libghostty 一致。录制文件只在本地，用 `SOTTY_REC_FILE` 跑。
- 每个检查点同时校验增量快照：增量维护的 `RenderSnapshot` 必须和只读的整份快照（`Terminal::snapshot_full`）逐行相同，damage 漏报会直接判失败。
- 改列数的 resize 还不一致，因为 M1 只截断、不 reflow，这部分留给 M3。

**吞吐**（MB/s，`experiments/vt-bench/run.sh`，3 轮交错 × 5 次，15 个样本的中位数，机器 load average 7–9）：

| 负载 | sotty-vt | alacritty | libghostty（20 MB 字节上限） | sotty / alacritty |
|---|---:|---:|---:|---:|
| a_ascii | 686 | 264 | 1412 | 2.60× |
| b_sgr | 263 | 215 | 177 | 1.22× |
| c_cjk | 230 | 211 | 418 | 1.09× |
| d_tui | 473 | 240 | 396 | 1.97× |
| e_scroll | 263 | 178 | 258 | 1.48× |
| f_sgr16（补充） | 265 | 199 | 206 | 1.33× |

c_cjk 的余量最小：sotty 15 个样本里最低的 217 也高于 alacritty 最高的 213。

**内存**（净增量 = max RSS 减去 noop 的 65.9 MiB 输入缓冲）：

| 方法 | sotty-vt | alacritty | 说明 |
|---|---:|---:|---|
| 单次运行（`--iters 1`） | 21.3 MiB / 10.3k 行，约 20.7 MiB 每万行 | 51.1 MiB / 1 万行 | 一个终端实例的真实占用 |
| vt-bench 原方法（5 次迭代取最大） | 23.5–26.3 MiB / 10.3–10.5k 行 | 51 MiB | 前几次迭代释放的内存没有被马上复用，峰值偏高 |

【推断】按每万行计算都在 25 MiB 以内，但 a_ascii 在原方法下约 25.5 MiB 每万行，正好卡在线上。主要的浪费在页的切换：活动区搬到新页后，旧页留下 `rows − 1` 个空槽位（200×50 时约 16%）。试过在页离开末尾时缩到正好的大小，内存能降，但会丢掉页池，e_scroll 从 263 掉到 176 MB/s，所以没有采用。之后可以试 24 位样式 id 加更大的页，摊薄这部分浪费。

**持锁时间**（`examples/snapshot_bench.rs`，300 次）：

| 场景 | 200×50 p50 / p99 | 400×120 p50 / p99 | 目标 |
|---|---|---|---|
| 1 行脏（打字） | 0.5 / 0.7 µs | 0.8 / 1.1 µs | ≤ 10 µs |
| 滚一行（报 scroll，只重写新露出的一行） | 0.5 / 0.9 µs | 1.0 / 2.2 µs | — |
| 整屏重写（新快照） | 31 / 39 µs | 106 / 127 µs | ≤ 200 µs |
| 整屏都脏（复用快照） | 18 / 25 µs | 91 / 244 µs | ≤ 200 µs |

最后一项的 p99 超了一次，是在机器负载很高的时候测的，p50 只有目标的一半。

**和设计不一样的地方**：
- 样式表压缩：原设计是表满就压缩。实测在 b_sgr（每个词一种真彩色）下会反复扫整页，所以改成样式数接近本页写过的格子数时才压缩，否则扩容。这一改，b_sgr 从 199 提到 263 MB/s。
- 非 ASCII 文本也走批量写入：中日韩、emoji 按行连续写，c_cjk 从 189 提到 230 MB/s。
- 行数变化时按 libghostty 的规则处理：变少时，先去掉光标下方的空行，再把顶上的行推进 scrollback；变多时，只有光标在最后一行才从 scrollback 拉回行。两条规则都是用真实 Codex 录制对出来的，见差异清单。

**还没做的（按计划在后面的里程碑）**：OSC 7501/133/7/8/52/10/11，kitty 键盘协议和完整的按键/鼠标编码，选区，视口回看的增量快照（M2）；reflow 和 mode 2027（M3）；fuzz（M3）。

## 附：M2 结果（2026-10-20，分支 `dev/sotty-vt`）

M2 的退出条件（§7）：录制会话回放和 libghostty 一致；Claude Code ≥ 2.1.295 在 Sotty 里实际发出 OSC 7501；Shift+Enter 可用。三项都达到了。

**功能**：
- OSC 7501/133/7/8/52/10/11/12/4/104/110–112/9/9;4/777。
- kitty 键盘协议：模式栈每个屏幕一份，pop 空栈安全，OSC 133;D 和子进程退出时兜底重置；按键编码覆盖全部 5 个 flags。
- 传统按键编码：DECCKM、DECKPAM、modifyOtherKeys 2。
- 鼠标上报：X10、normal、button、any 四种跟踪，X10、UTF-8、SGR、URXVT、SGR-Pixels 五种格式。
- 粘贴编码：危险的控制字节换成空格，另外有 `Terminal::paste_is_safe`。
- 选区：字符、词、行、块四种，端点按稳定行号记录。
- 视口：回看时锚定内容、提示符跳转；ED 2 的提示符启发式。

**和 libghostty 比对**【事实，`sotty-vt-difftest`】：

| 项 | 规模 | 结果 |
|---|---|---|
| 按键编码 | 35 个键（含俄语、希腊语、德语、法语、Dvorak 布局的键）× 9 组修饰键 × 按下/重复/松开（带文字、不带文字两轮）× 10 种模式，共 12456 个组合（2026-10-22 扩充） | kitty 各模式全部一致；有意不同的 252 个（传统模式下的 Ctrl 表，含 Ctrl+I、Ctrl+M；非字母键在非 US 布局下的 Ctrl；Ctrl+Super；modifyOtherKeys 的 Shift+标点；Alt+Shift 加非 ASCII 字符）写进差异清单，测试里列为允许。文本不止一个字符的键（死键）只比 kitty 模式，传统模式下的 42 个不同写进差异清单 `legacy-multi-char-text` |
| 鼠标编码 | 4 种跟踪 × 5 种格式 × 13 种事件 × 5 组修饰键 × 3 个位置，共 3900 个组合 | 全部一致 |
| 粘贴 | 12 个样例 × 两种模式，外加 `paste_is_safe` | 全部一致 |
| 屏幕状态 | 手写 28 个用例、resize 15 个用例、vt-bench 6 个负载、3 段真实录制共 3157 个检查点 | 除了 3 个改列数的 resize 用例（M3 做 reflow），全部一致 |

**kitty flag 4 下松开不报 shifted key**：sotty 只在 `KeyEvent.text` 有值时报 shifted key，松开事件宿主不传文字，所以不报。【事实】winit 0.30.13 在 macOS 上松开事件的 text 是 None（`platform_impl/macos/event.rs:154`）；Ghostty app 的 keyUp 也不传文字（`macos/Sources/Ghostty/Surface View/SurfaceView_AppKit.swift:1272`）；kitty 规范只要求按着 Shift 时报 shifted key，没有提松开事件。【未核对】kitty 本身松开时报不报。按 Ghostty app 的做法定为不报。base layout key 的规则现在和 libghostty 一致：有文本时，文本只有一个字符、并且不等于 base 时才报；没有文本时，base 不等于键码就报（2026-10-22 起，之前只在有修饰键、没有文本时才报）。

**非拉丁布局的 Ctrl 组合**（2026-10-22）：传统模式下，字母键产生的字符不是 ASCII、并且只按着 Ctrl（可以加 Alt）时，按物理键在 US 布局下的字母算控制字节，所以俄语布局的 Ctrl+С 发 ^C，字母键上和 libghostty 一致（非字母键的不同见差异清单 legacy-ctrl-layout-nonletter）。之前发的是 `CSI 1089;5u`，shell 不认。【事实，读 winit 0.30.13 源码，未运行】macOS 上 `key_without_modifiers` 用当前键盘布局、不带修饰键查字符（`platform_impl/macos/event.rs:29`、`:47`），按着 Ctrl 时 `logical_key` 取 `charactersIgnoringModifiers`（`:135`–`:142`），所以俄语布局下两者都是 'с'；sotty-app 的 `base_layout` 由物理键换算（`crates/sotty-app/src/keymap.rs` 的 `us_layout_char`），是 'c'。【待验证，手动】系统设置里加上俄语输入法，切到俄语，在 Sotty 的 bash 里运行 `sleep 100`，按 Ctrl+С，应当马上中断，回到提示符。

**OSC 7501 实测**（`tests/program_status_file.rs`，用本地录制）：Claude Code 15 条报文（其中 3 条 state=clear）、两段 Codex 录制各 8 条（各 1 条 clear），逐条进入 `program_status()`，顺序一致，msg 全部解码成功，退出时清空。

**M1 审查问题的处理**：
- 两个阻塞问题（grapheme cluster 长度、样式 id 用尽）另开分支修，已经合入 main。修样式 id 时还发现了一个持锁 DoS（页满后每个新样式都扫整页），一并修了。
- 3–13 号问题全部修完，每条都和 libghostty 比对过。和参照不一致、有意保留的，写进了差异清单：c1-controls、rep-cap。
- 渲染端模型测试（来自审查方的 probe）收进了 sotty-vt，默认的 `cargo test` 就跑 200 组种子，release 下跑 5000 组也通过。
- 另修了 sotty-render 审查发现的一个问题：同步更新期间的整份快照也要挡住；resize 时结束同步，和 libghostty 一样。

**复测**（负载约 4.3，比之前低）：400×120 整屏重写 p50 111 µs、p99 125 µs；复用快照整屏都脏 p50 94 µs。三次结果一致，比审查方测到的约 200 µs 低一半。

**内存的同口径对比**（单次运行，`--iters 1`，净增量按每万行折算，MiB）：

| 负载 | sotty-vt | libghostty（20 MB 字节上限） | alacritty |
|---|---:|---:|---:|
| a_ascii | 20.6 | 17.0 | 51.0 |
| b_sgr | 24.4 | 19.1 | 51.0 |
| c_cjk | 21.5 | 17.2 | 52.0 |
| e_scroll | 20.4 | 17.0 | 51.0 |

sotty-vt 比 libghostty 多约 20%，在 25 MiB 以内。差距主要来自两处：页切换时留下的空槽位，以及 b_sgr 的样式表。M4 之前把样式 id 扩到 24 位、加大页面，争取进一步缩小差距。

**c_cjk 吞吐复测**（M2 审查问题 2，vt-bench 原方法，64 MiB，5 轮 × 5 次，各引擎在每轮内交替跑）【事实】：
- 修之前（负载约 8.6）：sotty 207、alacritty 210 MB/s（25 个样本合在一起的中位数），sotty 略低。
- 原因：采样显示约 22% 的时间在解析器的 UTF-8 校验（上游 vte 本来就这样，alacritty 也一样付这笔开销）；约 20% 花在每格的旁表清理（`Side::remove` 没有内联）和宽字符边界检查（`clear_wide_at` 每个字调用两次）。审查时怀疑的超链接分支不是瓶颈。
- 修法：`write_char` 加快路径。行里没有旁表数据、要覆盖的格子两边不是宽字符的另一半时，直接写格子；`RowMut::set` 先判断旧格子有没有 grapheme 或链接，有才调用 `Side::remove`。
- 修之后（负载约 3.1）：sotty 239.5、alacritty 222.5 MB/s，5 轮里每一轮 sotty 都更快；a_ascii 是 757.7 对 272.6。最后一屏和 alacritty 逐行比对一致。
- 【推断】解析器的 UTF-8 校验和 `print_unicode` 各解码一遍，合并起来还能再快一些，等以后需要时再做。

**颜色查询和配色方案**（OSC 4/10/11/12/104/110/111/112、DSR 996、mode 2031）【事实】：和 libghostty 逐字节比较应答，用例在 `sotty-vt-difftest/tests/colors.rs`，包括颜色应答和 DA1 的先后顺序。
- 查询的应答格式是 `rgb:rrrr/gggg/bbbb`，终止符和请求一样（BEL 或 ST）。一条 OSC 4 里有几项查询就回几条。
- 字段规则跟 libghostty：空字段跳过；序号或颜色解析失败时，这条序列后面的部分都不处理；序号 256–260（xterm 的特殊颜色）跳过；OSC 104 一个有效序号都没有时全部恢复；OSC 110/111/112 带参数时忽略。
- `#RGB` 一类写法按位数等比放大（`#fff` 是白色），跟 libghostty，不跟 X11 取高位。X11 颜色名和 `rgbi:` 不支持（divergences.toml 的 color-spec-formats）。
- DECSTR 恢复 256 色调色板，RIS 恢复全部颜色（divergences.toml 的 ris-dynamic-colors）。
- `CSI ? 996 n` 总是应答，报 `Palette.appearance`，也就是当前生效主题的明暗，不看系统外观和程序用 OSC 11 改的背景（dsr-996-appearance）。
- `set_palette` 清掉程序用 OSC 设的颜色。开着 2031 时，生效的颜色或明暗有变化就写一条 `CSI ? 997 ; 1|2 n`，明暗没变也写，一模一样的调色板不写（theme-switch-2031）。这条应答在 app 线程上产生，app 要发 `PtyMsg::FlushReplies`。这部分 libghostty 没有可比的行为，只有单元测试 `color_scheme_reports`；DECRQM 2031 和 996 的格式、顺序和 libghostty 比较。

**kitty graphics 的占锁**（M2 复查）【事实】：图片最多 4096 张、摆放最多 8192 个（差异清单 image-count-caps）。在上限附近反复发命令，原先每条都扫全部摆放和图片，一块 64 KiB 要 0.2–5 s。现在：
- 摆放按屏幕建两个有序索引：按锚点行、按结束行（锚点加覆盖的行数，几何按格子像素尺寸缓存，尺寸变了才重算）。ED 2 只看结束行在屏幕顶之后的，ED 3 和修剪只看锚点在 scrollback 里的，`d=a` 只看当前屏幕的直接摆放。
- 按图片（有序，`d=r` 按范围）、按（图片, 摆放 id, 屏幕）、按虚拟摆放各有索引；没有摆放的图片单独记一个集合，ED 2 和 `d=A`、`d=R` 只看它。
- 按位置删（`d=c/p/q/x/y/z`）是二维查询，扫当前屏幕的紧凑数组：字段分开存，判断是向量化的比较循环。按行、按格删（`c/p/q/y`）先用两个有序索引判断：所有摆放都在这一行之上结束、或者都在这一行之下开始，就不扫（常见的"在别处删"）。【限制】摆放分布在这一行两边、只是没有覆盖它时，仍然要扫，代价和摆放数成正比，上限下每块 64 KiB 约 3–10 ms。
- 实测（release，机器负载约 20）：上限下每种情形每块 64 KiB 的占锁，ED 2 ≤ 3.4 ms，ED 3 ≤ 1.2 ms，按 id / 范围删 ≤ 1.7 ms，同一张图带不同 `p=` 反复摆放约 1 ms，按位置删 3–9.4 ms（`d=c` 最慢）。回归测试是 `graphics_commands_at_the_caps_stay_fast`：同一块输入和没有图片的终端比耗时之比（上限 30 倍，实测 debug ≤ 5.6、release ≤ 3.5；原先是几百到上千倍），不用绝对阈值，机器负载高时不误报；没有索引的 `d=x/z` 只设秒级上限。

**还没做的（P1，按计划之后补）**：OSC 99。DECSLRM 已做，见附：DECSLRM 结果。

**大图边收边解**（M3）：原先最后一块到了才把整段 base64 一起解码、zlib 解压，持锁时一次处理几百 MiB。现在：
- 每收到一段 base64 就解码（`base64::Decoder`，没凑满一组的位留到下一段），`o=z` 时接着用 miniz_oxide 的流式 `inflate` 解压（`graphics/payload.rs`），最后一块到了只剩收尾。
- 一条 APC 发完的长 payload 也一样：控制数据收全以后，每攒够 64 KiB 就交给图片仓库（`dispatch.rs` 的 `Apc`），不再把整条攒起来。
- 结果和错误跟原来一次解完相同。`incremental_image_decoding_matches_one_shot` 拿原来的做法当参照，随机生成格式、尺寸、zlib（正常、截断、改坏、超过声明的大小）、带空白和 `=` 的 base64，一条 APC 或随机分块，再随机切开喂，比应答和存下的数据。其中 400 例把总上限调到几 KB 到 150 KB，走到 APC 上限和 EFBIG。
- 一条 APC 超过 `max_apc_bytes` 时照旧整条静默丢掉。分块传输的中间一块超长时，前面收到的那部分已经解进去了、退不回来，所以整个传输作废（原来是这一块丢掉、传输还在），测试见 `oversized_streamed_apc_is_dropped`。
- 和 libghostty 对照（2026-10-22，源码 @765ea37a，`sotty-vt-difftest/tests/apc_limit.rs`）：
  - 【事实】libghostty 也是整条静默丢掉，不回错误，`q=` 不影响。超过上限时，`apc.zig` 的 `feed` 把状态改成 `.ignore`，`end` 返回 null，命令不执行。两边都超的时候，应答和仓库都一致。
  - 【事实】上限的算法不同。libghostty 每条 APC 的上限是固定的 65 MiB（`Protocol.defaultMaxBytes(.kitty)`），只数 `;` 之后的正文，等于上限的照收。嵌入方能改这个值，但 C API 没有这个选项。sotty 按图片总上限换算，默认约 427 MiB。所以 65 MiB 到 427 MiB 之间的单条 APC，libghostty 丢掉，sotty 照常处理（差异清单 apc-limit-size）。
  - 【事实】分块传输中间一块超长时，libghostty 只丢这一块，传输接着收。剩下的数据刚好够的话，它存下一张缺了一块的图、回 OK；不够或多了，回 `EINVAL: invalid data`。sotty 整个传输作废，后面的块当成新的传输，回 `EINVAL: dimensions required`（差异清单 apc-oversized-chunk）。
  - 【推断】这两处都不影响常见程序。kitty 的 icat 和各种图片库都按 4096 字节分块发，碰不到任何一边的上限。
- 解出来的数据占着内存，总上限按它算（A3 复查）：进行中的传输占的（`Payload::held`，解出来的字节）合起来不超过 `max_total_bytes`，正在收的新传输也算在内，峰值是一倍上限，加上最多一个 64 KiB 的解压缓冲。原先只算 base64 文本，`o=z` 时几 KB 的压缩数据就能让每个没收完的传输各占一份上限（ac7 实测 RSS 从 66 MiB 涨到 386 MiB）。
  - 新传输放不下时挤掉进行中的传输，挤到放得下为止：先挤同一张图的旧传输（分块传输的第一块收完时本来就要替换掉它），再从最老的挤起。挤完还放不下就作废，收完报 EFBIG。新传输自己解出来的就已经超过总上限时不挤，直接作废（A3 复审）。这里只看解出来的字节：`o=z` 解压停在中途时，加上还留着的压缩输入会超过上限，但挤掉别的以后照样解得完（A3 跟进复审，ac7 的探针在上限 1 MiB 时 165 组里有 24 组误报 EFBIG）。后续块放不下时这个传输当场报 EFBIG 并作废，不挤别的（先开始的先收完）。
  - 已知限制：一条 APC 边收边解时，挤掉别的传输以后，这条 APC 仍可能因为超过 `max_apc_bytes` 被整条丢掉，结果两个都没了（ac7 的探针：上限 100K，一条 120K 的 PNG）。挤的时候还不知道这条 APC 有多长，挡不住。同一张图重新开始分块传输时也一样：先挤掉了它的旧传输，这条 APC 再被丢掉，旧的那半截也没了（原来要等新的第一块收完、`start_pending` 时才删旧的）。
  - 测试：`in_flight_zlib_transfers_share_the_byte_limit`（中途多占也不超过 64 KiB，靠测试专用的 `OVERSHOOT` 计数，不看墙钟）、`in_flight_limit_drops_the_growing_transfer_and_new_ones_evict`、`chunked_transfer_limits_are_inclusive`（两种上限都是"等于时收下"）、`invalid_base64_after_the_limit_is_still_reported`；挤的顺序和次数见 `new_transfers_evict_the_oldest_until_they_fit`、`restarting_a_transfer_evicts_its_old_one_first`、`a_transfer_over_the_limit_by_itself_evicts_nothing`、`a_zlib_transfer_stopped_midway_evicts_and_fits`、`a_new_transfer_without_an_id_evicts_the_oldest`、`a_whole_transfer_does_not_evict_its_chunked_namesake_first`，`Payload` 的 `held` 和 `exceed` 见 `payload.rs` 的单元测试。
- 实测【事实】（`examples/image_bench.rs`：8192² RGBA，按 64 KiB 一块交给终端；release，机器负载约 7，改前改后各跑两次）：

  | 传法 | 最坏一块，改前 | 最坏一块，改后 | 总计，改前 | 总计，改后 |
  |---|---:|---:|---:|---:|
  | 一条 APC | 1.81–1.98 s | 22–29 ms | 2.43–2.61 s | 1.13–1.21 s |
  | 分块（每块 4096 字节 base64） | 1.55–1.95 s | 5.2–7.6 ms | 2.29–2.67 s | 1.18–1.23 s |
  | 分块 + zlib | 2.17 s | 16–46 ms | 2.84–2.85 s | 1.70–1.84 s |

  - 每块的 p50 从约 115–130 µs 升到约 200–325 µs：解码的工作分摊到了每一块上。
  - M2 复查记的最坏一块是 460–490 ms，比这里改前的数字小。当时的探针源码已经不在了，差在哪里没有核对。
  - 上表"改后"的最后一块剩下的主要是一次拷贝：解出来的 `Vec<u8>`（256 MiB）拷进 `ImageData.data: Arc<[u8]>`，插桩实测 6.7–110 ms，抖动大。sotty-vt 里不用 unsafe，这次拷贝省不掉，所以把 sotty-core 的 `ImageData.data` 改成了 `Arc<Vec<u8>>`，解出来的 `Vec` 直接包进去。改完重跑三次（负载 6–9）：最后一块一条 APC 0.11–1.2 ms、分块 0.08–1.2 ms、分块加 zlib 0.19–0.31 ms、不压缩的 PNG 0.09–0.11 ms；这时最慢的块都在中间，是负载造成的抖动（最多约 18 ms）。
  - 【推断】不压缩的 PNG 按倍数增长，`Vec` 的容量最多是长度的两倍，多出来的部分没写过，只占虚拟内存，不占物理页。没有做 `shrink_to_fit`：缩小时分配器可能再拷一遍。
  - 修完内存上限以后重跑（负载 7–13，三到五次）：最后一块一条 APC 26–40 ms、分块 7.6–17 ms、分块加 zlib 5.6–17 ms，和上表同一量级。【已查明，2026-10-22】原因是 `base64::Decoder::feed` 每段多 `reserve` 几个字节：按宽高精确预留的缓冲在最后一段被撑破，`Vec` 翻倍到 512 MiB，持锁时搬家拷贝。去掉以后（b6e70d08，负载 7–8，三次）最后一块是 66–286 µs（分块加 zlib 有一次 4.2 ms）。
  - 不压缩的 PNG（f=100）事先不知道大小，缓冲按倍数增长，长到几十、上百 MiB 时有一次大的拷贝。8192² 大小的 PNG 一条 APC 跑五次，中间块最慢 0.4–37 ms；同样负载下预先分配、不会重新分配的 f=32 中间块也出现过 79 ms。看不出和负载的抖动有区别，先不处理。

## 附：DECSLRM 结果（2026-10-22，分支 `dev/sotty-vt-decslrm`）

**功能**【事实】：DECLRMM（?69）和 DECSLRM（`CSI Pl ; Pr s`）照 libghostty 实现。受边距影响的有：打印和自动折行（折到左边距；在右边距上折行的行不标软换行）、CR、IND、RI、NEL、LF、HT、CBT、CUF、CUB 和 BS（照 xterm 停在左边距，libghostty 不停，差异清单 cub-left-margin；后来补的）、CUP、HPA、HPR、VPA、VPR、DECOM、CPR、IL、DL、ICH、DCH、SU、SD、DECRQSS `s`。DECSTR、RIS、DECALN、`?69l` 和 resize 把边距复位成整行。边距不是整行时，滚动只搬边距之间的格子（`Page::move_cells`，grapheme 和超链接跟着格子走），不进 scrollback；快照不整份重建、不报 scroll（`damage.full` 为 false，`scroll_up` 为 0），只把滚动区里的行标脏（单元测试 `margin_scroll_marks_region_rows`）。

**宣告**：DECRQM ?69 照开关报 1 或 2（和 libghostty 一样），XTGETTCAP 答 Enmg、Dsmg、Clmg、Cmg。【已核对，读源码】neovim 启动时发 DECRQM ?69，应答是 1 或 2 时，竖直分屏里的滚动改用 DECSTBM 加 DECSLRM（TERM 为 xterm 族时用内置的 smglr）；vim 不查 ?69，竖直滚动区 t_CV 默认不设，不受影响。

**和 libghostty 比对**【事实，`sotty-vt-difftest/tests/margins.rs`，12×6 的屏幕】：
- 约 80 个手写用例，每个在 2027 开、关下各跑一遍，sotty 整块喂一遍、按 3 字节分块再喂一遍。比的是屏幕、光标、scrollback、每一格的超链接和应答，全部一致。
- 随机用例：从片段里拼输入，片段包括设边距、打印（ASCII、宽字符、grapheme、超链接）、光标移动、滚动、插入删除、DECOM、DECSTR 等。种子固定，默认 3000 例，用 `SOTTY_MARGINS_N` 调数量。交审前 release 跑了 1,000,000 例，全部一致（33 s）。
- 有意不同或者随机用例里避开的，记在差异清单：csi-0-s、origin-relative-moves、wide-wrap-past-right-margin、cbt-pending-wrap、decslrm-selection。其中 origin-relative-moves 照的是 xterm（cursor.c 的 CursorSet、CursorCol），单元测试是 `origin_relative_moves_follow_xterm`。
- 变异检查：23 处改动全部被测试抓到。

**性能**（改动前后交替跑，release，M5）：
- 指令数【事实】：`/usr/bin/time -l` 的 instructions retired，每个负载各跑 5 次取中位数，相对改动前：
  - e_scroll +2.3%（短行加 CR LF，每行多约 17 条指令）；
  - c_cjk +1.6%；
  - f_sgr16 +1.2%；
  - a_ascii +0.5%；
  - b_sgr +0.4%；
  - d_tui +0.3%。
  - 改动前的二进制，5 次之间相差不到 0.5%。
- 热路径的处理：没有左右边距时，CR 不看光标和 DECOM；打印用已经取到的光标列算边界；LF 和滚动只看一个缓存的 `lr_margins` 标记。这三处让 e_scroll 从 +3.4% 降到 +2.3%。剩下的部分没有定位到某一处。把 `shift_cols` 标成 cold 没有效果，已经去掉。
- 吞吐和延迟：vt-bench、snapshot_bench、frame_bench 自检都看不出超出噪声的差别。这些是在第一版上量的，最终版只量了指令数：重跑那次机器负载太高，结果作废。
- orchestrator 定了接受（2026-10-22）：边距是整行时，多出来的只有一个缓存的标记。以后优化 e_scroll，从指令数 +2.3% 这个数开始。
