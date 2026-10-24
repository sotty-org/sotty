# kelp-vt：改列数的 reflow

> 状态：第 1–7 步已完成（§8）。第 8 步的手动验证用户 2026-10-22 做完，10 条里 9 条符合，第 4 条（`clear` 之后缩窗口）不符合，见 §8.1。对应设计文档 §3.6、里程碑 M3。
> 标注沿用设计文档：【事实】已读源码或实测；【推断】设计判断；【待验证】要用测试或测量确认。
> §1 的 libghostty 规则由子 agent 读源码整理，第 7 步时已经逐条对照过源码，都标【已核对】。引用的测试编号只核对了 T:16472、T:16493 两个。
> libghostty 源码 @765ea37a（MIT），路径都相对 `experiments/.tools/ghostty/src/terminal/`：PL = `PageList.zig`，Scr = `Screen.zig`，T = `Terminal.zig`。只借鉴规则，不打算移植代码；如果实现时要逐段照搬，按 AGENTS.md 加文件头和 `Kelp:` 注释。

## 0. 结论

- 现在改列数只截断（`pagelist.rs` 的 `PageList::resize`），变窄时行尾内容直接丢掉，变宽也接不回来。侧栏拖动、分屏都会改列数，所以先做这个。
- 做法和 libghostty 一致：整个 PageList（含 scrollback）按逻辑行流式重排进新页。光标、保存的光标、选区端点、视口顶行、图片锚点先登记成"跟踪点"，重排时一起换算到新位置。
- 行为以 libghostty 为准，差分测试比较。和它有意不同的地方列在 §7，要 orchestrator 定。
- 性能：5K（400×120）、scrollback 写满 10 MiB 时，单个 tab 一次 resize 的目标 ≤ 2 ms【推断，可行，要测】。但 app 现在同步 resize 所有 tab，10 个满 tab 估计要 10–20 ms，一个 tab 达标不等于拖动流畅，见 §6.4。

## 1. libghostty 的规则（摘要）

### 1.1 入口和顺序

- 【已核对】只有主屏、并且 DECAWM 开着才 reflow（`.reflow = modes.get(.wraparound)`，T:4142；alt screen 一律不 reflow，T:4157）。DECAWM 关时主屏改列也只截断（测试 T:16472）。
- 【已核对】列数不变时只改行数，不可能 reflow。变宽：先改列（reflow）再改行；变窄：先按旧列数改行，再改列（PL:1304-1324）。注释的理由是"先 unwrap 再 grow"。
- 【已核对】resize 一开始就结束同步输出（T:4116），尺寸没变、只改像素尺寸时也结束，然后才在 4119 提前返回。kelp 原来在尺寸没变时先返回，不结束同步输出，第 7 步之后改成一样。
- 【已核对】0 尺寸在改任何状态前就拒绝（T:4087）。kelp 的 `clamp_size` 把列数夹到 ≥ 2，所以 1 列的情况不会出现（libghostty 在 1 列时把宽字符换成空格，PL:2189-2209）。

### 1.2 一行的有效长度

- 【已核对】硬换行的行（没有 wrap 标记）从右往左裁掉"空"格（PL:1667-1677）；软换行的行不裁，整行都算。
- 【已核对】"空"：码点为 0 且 `wide == narrow`。带背景色的格子（`bg_color_palette` / `bg_color_rgb`）不算空，打印出来的空格（0x20）也不算空；不看样式 id（page.zig:2351-2363；空格那一句依赖 `hasText`，`hasText` 本身未核对）。
- 【已核对】空行如果带 prompt 标记，长度按 1 算，这样它一定会被写出来（PL:1676）。
- 【已核对】行上有跟踪点时，长度至少延伸到跟踪点的列 + 1。光标也一样，所以光标前面的空白会跟着 reflow（PL:1711-1721）。
- 【已核对】视口 pin（PageList 初始化时就在跟踪，PL:669-704）没滚动过视口时停在整个屏幕第一行的第 0 列，被删的行上的 pin 挪到剩下的第一行开头（eraseRows、erasePage）。所以第一行长度至少是 1，即使它是空的续行也单独占一行。kelp 在 reflow 里照这个效果处理第一行。
- 【已核对】第 6 步之前 kelp 只模仿了视口从没滚动过的情形，现在照搬了视口 pin（§4.5）。滚动视口时 libghostty 把 pin 挪到视口顶行（PL:3325、3374、3392、3430-3454，列见 §4.5）；回到底部只把 `viewport` 改回 `.active`，pin 留在原处（PL:3314）。所以用户滚动过之后，pin 所在的那一行在 reflow 时长度至少是 1，是空行就不再延迟或丢掉。【事实】是空的续行时，这一格接在上一行后面写；上一行正好写满新的一行时，就多出一个只有空格的续行（`tests/viewport.rs` 的 `empty_continuation_pinned`：25 个 a、第二行擦空，滚到这一行再回到底部，变成 10 列后 libghostty 的 scrollback 比 kelp 多一行）。第 6 步之后同一用例一致。

### 1.3 接回、重折和空行

- 【已核对】目标位置在源行之间是连续的。源行带 wrap 时，下一行接着写在同一个目标位置后面，这就是"接回"。目标行写满时，把它标成 wrap，换到新行，新行标成续行，并复制行元数据（PL:1756-1761, 1851-1854）。
- 【已核对】硬换行的长行变窄时折成软换行，不截断（T:16493：`0123` 从 4 列变成 2 列，结果是 `01` / `23`）。
- 【已核对】空行延迟写出：长度为 0 的行只计数，等后面遇到非空行才补写（PL:1723-1731）。所以末尾的空行不会写出来，之后靠 `grow()` 补到屏幕行数。这是"变窄时光标下方的空行不把内容推高"的主要机制。
- 【已核对】空的续行直接丢掉，不计数（PL:1729）。"续行"看的是行自己的 `wrap_continuation` 标记，不是上一行的 wrap：
  - 折行时给新行标上（T:1828 printWrap）；ED 清行时整行元数据重置；IL、DL（SU、SD、RI 走它们）把挪动的行的 wrap 和续行都清掉，行尾的 spacer head 改成窄格（T:3075、3243，rowWillBeShifted T:2906）；
  - LF 到滚动区底部（cursorScrollRegionUp）只重置补出来的空行，其他行的标记不动；
  - DCH、ECH、EL 调 cursorResetWrap（Scr:1639）：去掉本行的 wrap 和下一行的续行，清掉行尾的 spacer head，本行自己的续行标记不动。
- 【事实】续行被擦空、上一行的 wrap 还在时（R-20），结果和 libghostty 一致。

### 1.4 宽字符

- 【已核对】宽字符落在目标行最后一列时，在这一格写 spacer head，宽字符折到下一行行首（PL:2166-2185）。
- 【已核对】源里的 spacer head 一律丢掉，需要的话按上一条重新生成（PL:2211-2216）。spacer tail 原样复制。

### 1.5 旁表数据和行标记

- 【已核对】grapheme、超链接、样式都按格子迁移到目标页（`reflowRow` 的逐格路径：grapheme PL:2261，超链接 PL:2317）。样式有"源页 + 源 id"的单项缓存（`style_cache`，PL:2063、2454）。kitty 的 Unicode placeholder 行标记跟着格子走（PL:2237-2242）。
- 【已核对】行的 prompt 标记（只有 semantic_prompt，copyRowMetadata）在每个目标行开头和每次折行后都会复制，所以折出来的续行也带同样的标记（PL:1752, 1759, 2787-2789）。格子上的语义区随格子一起复制。

### 1.6 光标和其他跟踪点

- 【已核对】光标是一个跟踪点，随内容逐格搬迁；resize 之后再从这个点反推 x、y（Scr:2182, 914-954）。如果它不在活动区里（被推进了 scrollback），光标放到活动区 (0,0)，然后照常处理下一条的 pending wrap。
- 【已核对】pending wrap（Scr:2186-2189）：resize 前有 pending wrap、而新位置不在最后一列时，取消 pending wrap 并右移一格；正好填满新的一行时保留。T:16657 测了 7 种情况。
- 【已核对】其他跟踪点在空白区时夹到当前目标行的最后一列：`min(x, cols-1-dst_x)`（PL:1700-1706），不延伸行的长度。保存的光标也是这样（T:13912：10 列时保存的光标在 x=9，变成 5 列后恢复再打字，结果是 `"    X"`）。
- 【已核对】"光标不在最后一行"时有一套补行逻辑 `preserved_cursor`（PL:1361-1414, 1547-1581）：
  - 先记下光标下方原来有几行，以及光标所在逻辑行前面有几个续行；
  - reflow 后按续行数的变化补空行，让光标在屏幕上的行号不变；
  - 典型场景：`clear` 之后光标在空屏幕顶上，这时缩列不该把 scrollback 拉下来（Scr:8783、PL:18370）。
- 【已核对】选区和视口顶行都是跟踪点，规则和上面相同（§4.4、§4.5）。视口顶行落进活动区时，切回"跟随底部"（PL:1329-1334, 1527-1532）。搜索高亮也是跟踪点，这一条没核对，kelp 没有搜索。

### 1.7 行数变化

- 【已核对】行数变少（PL:2873-2890）：
  - 从底部往上删"没有文字"的行，只有背景色的行也算没有文字；遇到有文字的行或有跟踪点的行（包括光标）就停；
  - 删不够的部分，顶上的行推进 scrollback。
- 【已核对】行数变多：光标在原来的最后一行时才从 scrollback 拉回行，否则在底部补空行（测试 PL:16057、Scr:7571）。
- kelp 已经实现这两条，差分一致（divergences.toml 里的 `shrink-rows-text-below-cursor`、`grow-rows-pull-history`）。
- 【已核对】libghostty 判断"有没有文字"用 `hasTextAny`，只有背景色的行算没有文字。kelp 原来看"有没有非空格子"，第 4 步改成 `has_text`，R-25 一致。
- 【已核对】不 reflow 时先改列再改行（resizeWithoutReflow），删底部空行看的是截断之后的内容。

### 1.8 resize 顺带改的状态

- 【已核对】DECSTBM、DECSLRM 重置为全屏（T:4234-4239）。kelp 已经重置上下边距；DECSLRM 还没实现。
- 【已核对】只要列数变了，tab stop 全部重建成每 8 列一个，自定义的丢掉；只改行数时保留（T:4123-4132）。kelp 以前保留原有的 tab stop、只给新增的列补默认值；第 6 步起照 libghostty 重置（§7 决定 3，用例 `cols_change_resets_tabs`、`narrow_widen_resets_tabs`）。
- 【已核对】resize 后，如果主屏光标所在的语义区不是 output（在提示符或输入区里），清掉提示符和输入行，交给 shell 收到 SIGWINCH 后重画（`clearPromptForRedraw`，Scr:2194、2287-2345）。`redraw=1`（缺省）从提示符开头（PromptIterator 往上找，含光标行）清到最后一行，找不到开头就不清；`redraw=last` 只清光标那一行；`redraw=0` 不清。只把格子清成空格，不删行，行标记不动。`redraw=` 由 133;A 和 133;N 设置，值认不出时不改（T:2145、2169-2186，semantic_prompt.zig:208-214）。Terminal 缺省 `.true`（T:110），C API 改成 `.false`（c/terminal.zig:1044）。kelp 第 6 步照做，缺省清，和 C API 的差别登记为 `prompt-redraw-default-on`（§7 决定 1）。【已核对】libghostty 清之前不看要清的行里有什么，标记只丢一半时会把上一条命令的输出清掉；kelp 这时不清，登记为 `prompt-redraw-keeps-output`（§7 决定 1）。
- 【已核对】scrollback 上限：resize 结束时只按行数上限修剪（PL:1287, 1339），字节上限要等以后 `grow()` 需要新页时才检查。所以 reflow 后字节数可能暂时超过上限。kelp 按字节上限，打算 reflow 完马上修剪（§3.5）。

### 1.9 性能做法

- 【已核对】没有"整页都没有软换行就直接拷贝"的快路径。每次改列都把整个 scrollback 逐行交给 `reflowRow` 重写一遍（PL:1478-1500），复杂度 O(总格子数)。
- 【已核对】行内有批量快路径：同样式、没有旁表数据的连续格子，按位掩码比较原始格子找出来（`BulkRunMask`），整段拷贝（`bulkRunLength` / `copyRun`，PL:1763-1782、1951、2045）。有跟踪点的行走慢路径（PL:1769-1771）。
- 【已核对】termio 把 resize 消息按 25 ms 合并（`src/termio/Thread.zig:30`）。
- 【已核对】TODO：可见页以外的 reflow 推迟做（PL:1266），目前还没做。

## 2. kelp 现状（第 7 步之后）

- 【事实】`Terminal::resize`（`terminal/mod.rs`）：主屏在 DECAWM 开时 reflow，alt screen 和 DECAWM 关时截断。光标、保存的光标、图片锚点作为跟踪点交给 `PageList::resize` 换算；光标落到活动区外放到 (0,0)，再按 pending wrap 的规则处理。第 6 步起视口和选区都跟着内容走（§4.5、§4.4），矩形选区在列数变了时清掉。
- 【事实】`PageList::resize`（`storage/pagelist.rs`）：只改行数时原地改最后一页（第 2 步）；改列数并 reflow 时走 `pagelist/reflow.rs` 的写入器（逐页取出源页，写完就释放）；截断时重建，列少了清掉被切开的宽字符，列多了把原来最后一列的 spacer head 改成窄格、去掉软换行和续行标记（`resize-noreflow-grow-clears-wrap`）。最后 `prune()`。
- 【事实】行标记新增 `WRAP_CONT`（续行），规则照 §1.3。写入、IL/DL/SU/SD/RI、ECH/DCH/EL 都按 libghostty 维护它。
- 【事实】第 4 步顺带修的老问题（和 reflow 无关，随机差分发现）：1049 在已经处于目标屏时也保存、恢复光标，进 alt 时先清屏再拷光标（T:4917-4963）；ED2 的提示符判断跟 libghostty（semantic_prompt 不是 none 的最后一行）；spacer head 和清掉的半个宽字符用当前背景色；ECH 和 DCH 处理折行宽字符的 spacer head（splitCellBoundary）；换行进提示符续行时整个替换提示符标记。
- 【事实】差分：`RESIZE_CASES`（含 R 用例）全部和 libghostty 一致；`reflow.rs` 的随机差分 9 个种子各 3000 例全部一致，比较屏幕、光标、每行的提示符和续行标记、scrollback 的每一格。
- 【事实】基准（`kelp-appcore` 的 `bench_resize_ten_full_tabs`，2026-10-21，负载约 11，只能当量级看）：
  - 10 个 tab，每个约 9700 行 × 120 列（10 MiB 上限写满），每次 resize 每个 tab 0.67–0.89 ms，10 个 tab 共 6.7–9.2 ms；
  - 这是"所有行拷一遍"的成本。测的时候只改行数也会重建整个 PageList，第 2 步之后不再重建，这组数字没有重测；
  - alacritty 后端同一个测试的数字不能直接比：它的 scrollback 只有 3640 行，拖动那几步也没有行需要折。

## 3. 数据结构和算法

### 3.1 拆分 `PageList::resize`

```
resize(cols, rows, cursor, tracked) -> ResizeOutcome
  if cols == self.cols           -> resize_rows(...)               // 现有逻辑
  else if !reflow                -> resize_rows + truncate_cols    // alt screen、DECAWM 关：现有的截断
  else if cols > self.cols       -> reflow_cols(...) 然后 resize_rows(...)
  else                           -> resize_rows(...) 然后 reflow_cols(...)
```

- `reflow` 由调用方传入：主屏且 DECAWM 开。
- 只改行数时不再重建整个 PageList：只动最后一页的活动区，加上推进 scrollback 或从 scrollback 拉回的行。这顺带把"只改行数"从 O(总行数) 降到 O(屏幕行数)【推断】。这一步可以单独提交。

### 3.2 reflow 写入器

新建一个 `Reflow` 结构，从最老的一行往后流式处理：

- **源**：按顺序遍历所有页的行。上限为 0 时那些还没删掉的 hidden 行跳过：它们是以前滚动推出去的，libghostty 在没有 scrollback 时滚动就删行（Screen.zig cursorDownScroll 的 eraseRow）。变窄同时变矮时例外：libghostty 先按旧列数改行数，推出顶部的行进 history，和活动区一起 reflow，resize 末尾才 eraseHistory（Screen.zig resize）。所以 kelp 在这条路径上先删掉以前留下的 hidden 行，改行数和 reflow 期间临时按有 scrollback 处理，写完再恢复上限并修剪【已核对，difftest `resize_without_scrollback_matches_ghostty` 和随机差分的上限 0 档】。
- **目标**：新的 PageList，页容量按新列数算。维护目标位置（当前目标行、列）和"欠着的空行数"。
- **每个源行**：
  1. 算有效长度 `len`。
     - 硬换行的行：从 `Row::len`（非空上界）往左裁掉"空"格。"空"的定义跟 libghostty：没有码点、不是宽字符的任何一半、不是背景色格子；样式和语义区不看。这和 `Cell::is_blank`（整个 u64 为 0）不同，要新加一个 `reflow_empty`。
     - 软换行的行：`len = cols`。
     - 行上有跟踪点时，`len` 至少到跟踪点的列 + 1，但只有光标会这样延伸（见 §4）。
     - 空行带 PROMPT 标记时，`len = 1`。
  2. `len == 0` 时：如果是续行（带 WRAP_CONT），直接丢掉；否则"欠着的空行数 + 1"，然后处理下一行。
  3. 否则先补写欠着的空行，再写这一行的格子：
     - **快路径**：这一行是新逻辑行的开头、`len ≤ 新列数`、行上没有跟踪点。直接 `copy_row_from`，复制行标记，按新列数清掉列外的格子。scrollback 里绝大多数是短行（shell 输出、日志），都走这条，成本和现在一样。
     - **慢路径**：逐格写。连续同样式、没有 grapheme 和超链接、不是宽字符的格子，按段拷贝；样式用和 `copy_row_from` 一样的单项缓存换算。宽字符落在最后一列时写 spacer head 并折行；源里的 spacer head 跳过。
     - **折行**：当前目标行标 WRAPPED，新开一行并标 WRAP_CONT。新行照 libghostty 原样复制源行的 PROMPT / PROMPT_CONT 标记（§1.5）。R-24 和 libghostty 一致。
  4. 源行带 WRAPPED 时，目标位置不换行，下一源行接着写；否则逻辑行结束，下一个源行写进新的目标行。
- **结束**：末尾欠着的空行不写；目标行数不够 `rows` 时在底部补空行（libghostty 的 `grow()`）；再执行 §4.3 的补行；最后 `prune()`。
- **旁表数据**：grapheme（`Extra` 直接 clone，内联的不分配）和超链接 id 随格子搬；PLACEHOLDER 标记跟着格子所在的目标行。超链接 id 是终端级 `Links` 表里的 id，不用换算。

### 3.3 跟踪点

```rust
struct Tracked { row: u64 /* 行的稳定编号 */, col: u16 }
```

- 光标单独传，其他跟踪点（保存的光标、图片锚点）放在一个切片里，没有 kind，调用方按自己放进去的顺序取回。图片锚点按 (行, 列) 去重后再交进去。
- 重排时按 (行, 编号) 排好序，扫到对应的源行，在写到那一格时记下目标位置。一个源行里通常 0–2 个跟踪点，代价可以忽略。
- 稳定编号 = 新的 `first_stable()` + 目标行下标。`pruned` 不变，所以最老一行的编号不变，后面的行整体重新编号。图片锚点换算后重建 `by_anchor` 等有序索引。

### 3.4 alt screen 和 DECAWM 关

- 照现在的做法截断，不 reflow（libghostty 相同）。
- 截断落在宽字符中间时清掉宽字符前半格；变宽时原来最后一列的 spacer head 改成窄格，并去掉软换行和续行标记（`fix_edge`，见 §2）。

### 3.5 scrollback 字节上限

- reflow 后行数变了，字节数也变了，照现在的做法马上 `prune()`。
- 这和 libghostty 不同：它在 resize 时只按行数上限修剪，按字节修剪要等到下次写入。差分测试用很大的上限，不受影响。
- 【推断】真实使用中，上限附近的最老几行在 kelp 里会早一点被删掉，看不出区别。已登记为 `reflow-prune-bytes-immediately`。

## 4. 光标、保存的光标、选区和视口的重新定位

### 4.1 光标

- 光标是跟踪点，它所在的行的长度要延伸到光标列 + 1，所以光标前面的空白也会 reflow（Scr:9033：10 列时光标在 x=9，变成 5 列后在 (4,1)）。
- 光标落进 scrollback 时，放到活动区 (0,0)（libghostty 相同）。
- pending wrap 按 §1.6 的规则处理，R-14 的 7 种情况都和 libghostty 一致，`reflow-cursor-at-exact-width` 已经关掉（跟 libghostty）。

### 4.2 保存的光标（DECSC）

- 也是跟踪点，但不延伸行的长度：在空白区时夹到行末（T:13912）。
- pending wrap 的处理和光标相同。落到活动区之外时放到 (0,0)。

### 4.3 光标不在最后一行时补行

- 照 libghostty 的 `preserved_cursor` 实现：光标下方原来有几行、光标所在逻辑行前面续行数的变化，这两个数决定在底部补几行空行，让光标在屏幕上的行号尽量不变。
- 典型场景是 `clear` 之后缩列（Scr:8783、PL:18370）。这条规则最容易和 libghostty 对不上，单独做用例 R-16、R-17。
- 【事实】2026-10-22 起和 libghostty 不同（差异清单 `reflow-keeps-history-out`，§8.1 第 4 条）：续行只从原来那一屏的第一行数起，不从活动区顶行数起。libghostty 数的时候活动区盖住了 scrollback 末尾的行，把它们的续行也算进去，少补了行，历史进了屏幕。
- 【事实】变宽也一样（同一条差异）：光标不在最后一行时，活动区顶行不高于原来那一屏的第一行，光标跟着内容上移，底部补空行。libghostty 补行时续行变少的差饱和成 0（PL:1572-1574），光标留在原来的行号，空出来的行从 scrollback 补，`clear` 之后缩窄再变宽会漏回历史。光标在最后一行时照 libghostty 从 scrollback 补，和只改行数的规则（§1.7）一致。

### 4.4 选区（第 6 步）

libghostty 的做法：
- 【已核对】resize 不清选区：Termio.resize 只调 Terminal.resize（Termio.zig:516-555），clearSelection 只在 ⌘K 那条路径上（Termio.zig:609）。
- 【已核对】Screen 的选区必须是 tracked selection（Screen.zig:58），两端是 PageList 的跟踪 pin，reflow 时和别的 pin 用同一套规则：在空白区夹到目标行行末，并把那一行的长度延伸到 pin 的列 + 1（§1.2、§1.6）。
- 【已核对】不 reflow 时（alt screen、DECAWM 关），列数变少就把 pin 的列夹到最后一列（PL:2837-2839）。
- 【已核对】pin 所在的行被修剪掉时，pin 挪到新的第一行开头（§1.2）。kelp 的 `selection_bounds` 已经这样夹。
- 【已核对】每个屏各有一个选区。`switchScreen` 清掉切进去的那个屏的选区（Terminal.zig:4870），已经在目标屏上时什么都不做（4828）。所以主屏的选区在 alt screen 期间还在，照样跟着主屏 resize，回到主屏时清掉。

kelp 的做法（已实现）：
- 选区的 `anchor`、`head` 作为跟踪点交给 `PageList::resize`，已修剪的端点先夹到最早一行的行首。只交给选区所在的屏（`sel.alt`）。reflow 后写回；不 reflow 时把列夹到 `cols - 1`。
- 矩形选区（`SelectionKind::Block`）在列数变了时清掉，只改行数时保留（§7 决定 4）。libghostty 保留矩形选区的两个 pin，所以登记差异 `block-selection-cleared-on-cols`。
- 切屏时清掉切进去的那个屏的选区，和 libghostty 一样（`switch_screen`）。kelp 只有一个选区，`sel.alt` 记它属于哪个屏；在另一个屏上时不画也不复制。以前回到原来的屏时选区原样出现，在 alt screen 上 resize 过还会挪了位置再出现（ac7 复查发现）。宿主不自己清选区，有没有选区都问内核。
- 选行的选区只记两个端点，扩展在读的时候做，选行时两边都是整个逻辑行。【推断】libghostty 的 `selectWord`、`selectLine` 在建选区时就把两端定在词或行的边上，之后跟着 reflow 走。选词（2026-10-22 起）：和 libghostty 一样，选的时候沿着软换行扩展、定下词的两端，之后两端和 anchor、head 一样跟着 reflow、滚动走（`Selection.word`）。原先每次读的时候在本行内扩展，一个词被 reflow 折到两行时比 libghostty 短。【事实】difftest `tests/words.rs` 比较扩展以后的两端：点在词上时两边相同，resize 之后也相同；点在分隔符、空白上时有意不同（差异清单 `word-select-*`）。
- 拖选到一半时 resize：下一次 `SelectOp::Update` 用新的视口坐标，`anchor` 已经换算过，不用特殊处理。
- 用户看得到的变化：拖窗口时选区不再消失，复制得到的是同样的文字（换行的位置按新的折行）。kelp-f6 通知 kelp-99。

- 【已核对】跟踪点还会影响改行数：变矮时从底部往上去掉没有文字的行，碰到任何跟踪点所在的行就停（PL:3222-3230，`trimTrailingBlankRows`），选区端点和视口 pin 都算。kelp 的 `keep_row` 已经看所有交进去的跟踪点，所以选区端点和视口 pin 都要交进去。Block 选区在改列数时也要先交进去参加 resize，之后再清掉，不然去掉的行数和 libghostty 不一样（【事实】alt screen 上写 `ab\r\ncd`、在第 8 行放一个跟踪点，19×9 变 19×3：没有跟踪点时剩下 `ab`、`cd`、空行；有跟踪点时三行全空，`ab`、`cd` 被推出去了。随机差分里的 Block 选区就是这样对不上的）。

### 4.5 视口（第 6 步）

libghostty 的做法：
- 【已核对】视口有三种状态：`.active`（跟随底部）、`.top`、`.pin`（PL:690）。视口 pin 从 PageList 建立起就一直在跟踪（PL:668-704）。
- 【已核对】只有进入或停在 `.pin` 时才挪动 pin（PL:3325、3374、3392、3432、3453）。滚到顶（`.top`）或者回到底部（`.active`）只改状态，pin 留在原处（PL:3314-3315、3331-3340、3440-3462）。
- 【已核对】resize 后 pin 落进活动区，就切回 `.active`（PL:1329-1334、1527-1532、2947-2949）。查三次：resize 结束时；reflow 写完、补行之前（1527）；改行数时从 scrollback 拉回行之后（2947）。中途切回的，之后补行、reflow 又把 pin 推回 scrollback，也不再 pin 回去。所以变宽同时变矮、变窄同时变高时，只查最后的位置会漏掉（随机差分 `random_reflow_scrolled` 发现的）。
- 【已核对】每个屏有自己的 PageList 和视口，`switchScreen` 不动视口（Terminal.zig:4826-4886）；`scrollViewport` 只滚当前屏（Terminal.zig:2821-2829），所以在 alt screen 上滚动、ED 3 只动 alt screen 的视口（ED 3 这条是推断，差分用例 `through_alt_screen` 和它一致）。回到主屏时视口还在原处。
- 【已核对】跳提示符（`scrollPrompt`，PL:3510-3560；`PromptIterator`，PL:6239-6386）：续行也算提示符。往上从视口顶行的上一行找，碰到续行就往上找提示符的开头，或者没有标记的行下面那一行；往下从视口顶行的下一行找，视口顶行在提示符上时先跳过它的续行。找到的行在活动区就回到底部，找不到就不动。
- 所以视口 pin 同时决定了两件事：回看时视口顶行跟着内容走；pin 所在的行在 reflow 时长度至少是 1（§1.2）。kelp 以前"第一行至少写一格"的特例，其实就是从没滚动过时的 pin。

kelp 的做法（已实现）：
- `Screen` 加 `viewport_pin: Tracked`（稳定编号 + 列），初始值是第一行第 0 列，RIS 重建屏幕时复位。只有主屏的 pin 会动；alt screen 没有 scrollback，视口总在底部。规则照 libghostty：
  - `scroll_viewport` 停在中间位置时（不在顶、也不在底），pin 的行设成视口顶行。【已核对】列：从 `.top`、`.active` 按行滚动时，从视口左上角（第 0 列）挪（PL:3470-3503）；已经在 `.pin` 时直接挪 pin，upOverflow、downOverflow 只改行、保留列，跨页时夹到最后一列（PL:7519-7590）；跳到提示符时用提示符的位置（PL:3554-3561）。所以列只在 resize 换算以后才可能不是 0；
  - `Top`、`Bottom`、滚回底部时 pin 不动；
  - pin 所在的行被修剪掉时，用的时候夹到第一行第 0 列（和选区端点一样）。
- resize 时主屏把 `viewport_pin` 当作普通跟踪点交进去，reflow 里 `first` 的特例去掉了。pin 所在的行按"其他跟踪点"的规则延伸长度，变矮时它所在的空行也不去掉（§4.4 末尾）；不 reflow 时列夹到最后一列。`.pin` 时 pin 落进活动区就回到底部：`PageList::resize` 在 libghostty 查的两个中间位置也查，结果和最后的位置一起返回。
- 跳提示符照上面 libghostty 的规则（`State::prompt_row`）。以前只看提示符行、不看续行，往下找不到时回到底部。
- 视口状态照搬三种（`Viewport::{Active, Top, Pin}`），`viewport_offset` 不再存，由状态算出来：`Active` 是 0，`Top` 是 history，`Pin` 是 history 减 pin 的行号。新输出、修剪、resize 都不用再改 offset：以前写入时把 offset 加上滚出去的行数，现在 pin 用的是稳定编号，自然停在原来的内容上。在顶时 scrollback 变长也一直在顶，和 libghostty 的 `.top` 一样（以前 offset 只在大于 0 时才跟着加，history 为 0 时按"到顶"就停不住）。
- 【已核对】LF 到滚动区底部、在原地转动滚动区时（整行宽、不进 scrollback 的那条路），libghostty 把区内的跟踪点跟着内容上移一行，顶行上的挪到滚动区上面那一行，是页里第一行的只把列归零（`cursorScrollRegionUp`，Scr:1397-1403；跨页的慢路径 PL:5404-5414 相同）。IL、DL、SU、SD 只交换行，跟踪点留在原位（T:3093-3101）。kelp 在 `rotate_rows` 里照做，只挪视口 pin；"页里第一行"按整个屏幕的第一行算（差别见 kelp-vt.md §9 第 11 项）。以前 pin 不动，回到底部后留在活动区里的 pin 和 libghostty 停在不同的行上，之后 reflow 时 scrollback 差一行（随机差分 `random_reflow_selection` 发现，用例 `pin_moves_with_region_scroll`）。选区不走这条，用 kelp 自己的 `rotate_selection`。
- 切屏不动主屏的视口；在 alt screen 上滚动、ED 3 也不动它。主屏上的 ED 3 和 RIS 回到底部（`Active`）。主屏的 pin 在切到 alt 期间照样跟着主屏 resize。
- 已知差异，暂不改（ac7 复查提出）：【已核对】libghostty 修剪掉 pin 所在的页时，如果视口行号的缓存还在，就把状态改成 `.top`；缓存失效时保持 `.pin`，pin 挪到新的第一页左上角（PL:4064-4090）。kelp 一直保持 `Pin`，用的时候把 pin 夹到第一行。【推断】两边看到的都是最顶上，只在后面的 resize 把所有行都拉进活动区时才分开：`.top` 之后来了新输出还停在顶上，kelp 的 pin 落进活动区，回到底部、跟随输出。要修剪掉 pin 所在的页，又要把 scrollback 全部拉回活动区，只有很极端的 resize 序列才会碰到。
- 用户看得到的变化：回看时拖窗口，看的位置不再跳回底部；回看时进入全屏程序（vim 之类）再退出，回到原来看的位置，不再回到底部。要不要在按键、输出时回到底部由宿主决定。

### 4.6 第 6 步的差分和提交

- difftest 的 ghostty 封装加三样，C API 都有，绑定由 bindgen 生成：
  - 滚动视口：`ghostty_terminal_scroll_viewport`；
  - 读视口位置：`GHOSTTY_TERMINAL_DATA_SCROLLBAR` 的 offset，等于视口顶行在整个屏幕里的行号；
  - 跟踪点：`ghostty_terminal_grid_ref_track` 和 `ghostty_tracked_grid_ref_point`（SCREEN 坐标），和选区 pin 是同一套机制，用来比较选区两端。
  - 选区：`GHOSTTY_TERMINAL_OPT_SELECTION` 设、`GHOSTTY_TERMINAL_DATA_SELECTION` 读，再用 `ghostty_terminal_point_from_grid_ref` 换成 SCREEN 坐标。`tests/viewport.rs` 用 libghostty 真正的选区，所以切屏清选区这一条也比到了；随机差分还用跟踪点。
- kelp 封装要给 difftest 加读选区端点、视口顶行的入口，和现在的 `prompt_row` 一样只给测试用，不改 kelp-core 的接口。
- 用例：
  - R-29：回看时变窄、变宽，视口顶行落进活动区回到底部，在顶时 resize；
  - 滚动过再回到底部之后 resize：验证 §1.2 那条推断；
  - 选区端点在内容里、在空白区、跨折行，Block 选区改列和只改行；
  - 随机差分加两种片段：滚动视口，以及在随机位置放两个跟踪点当选区。放了选区的那一轮连着 resize 1 到 3 次，每次都比两端；Block 选区改列时 kelp 清掉，libghostty 那边同时放掉跟踪点，否则后面的 resize 里两边的跟踪点不一样，去掉的空行数也不一样。选区不跨过后面的输入：kelp 在滚动区里滚动时会挪或清选区（`selection.rs` 的 `rotate_selection`），跟踪点没有这一套；
  - 固定用例（ac7 复查补的，`viewport.rs` 的 `selection_fixed_cases`）：切屏来回、alt screen 上 resize 再回来、alt screen 上的选区不影响主屏变矮、DECAWM 关时列夹到最后一列、Block 选区改列时先参加 resize。已修剪的端点先夹到最早一行再参加 resize，这一条画出来看不出区别，由 kelp-vt 单元测试 `pruned_selection_start_clamped_through_resize` 直接查。
- 提交顺序：
  1. difftest 封装和用例，先记下 kelp 现在的差别（不提交失败的测试，失败的先 ignore 并写明原因）；
  2. 视口 pin 和视口跟着内容走，去掉 `first` 特例；
  3. 选区跟着内容走，Block 选区改列时清掉，登记差异。
- 已定（kelp-f6，第 6 步按这两条做了）：
  - 要不要照搬"回到底部后 pin 留在原处"。我建议照搬：机制和视口跟着内容走是同一个，代价是每个屏多一个跟踪点。差分能逐格一致，随机差分也不用排除滚动过的情形。不照搬的话，要保留 `first` 特例，再登记一条差异。
  - Block 选区按决定 4 改列时清掉，登记成差异。如果改成跟 libghostty 保留两个 pin，代码更少，但 reflow 之后的矩形会选到乱的区域。

## 5. 差分用例清单

`kelp-vt-difftest/tests/common/mod.rs` 的 `RESIZE_CASES` 扩展成下面这些，全部要求和 libghostty 一致；做不到一致的要在 divergences.toml 登记。用例名带编号（`r04_…`），括号里是参照的 libghostty 测试。【事实】除 R-26、R-29 外都已加上并一致；R-27 是 `kelp.rs` 的 `resize_long_scrollback_matches_ghostty`，逐格比较 scrollback。

**基本**
- R-1 变窄，没有软换行的短行：内容不变（PL:17676）。
- R-2 变窄，硬换行的长行折成软换行（T:16493、PL:17714）。已有 `narrow_cols_long_line`。
- R-3 变宽，软换行接回成一行（PL:16162）。已有 `widen_cols_wrapped`。
- R-4 正好填满时接回（Scr:7649，#272）。
- R-5 连续多次接回：先变很窄再变很宽（Scr:7923）。
- R-6 变宽后从 scrollback 拉回行（Scr:7966）。
- R-7 DECAWM 关时改列：截断，不 reflow（T:16472）。
- R-8 alt screen 改列：截断，退出 alt 后主屏是 reflow 过的。

**宽字符**
- R-9 变窄，宽字符落在最后一列：生成 spacer head 并折行（PL:18555）。已有 `narrow_cols_wide_char`。
- R-10 变宽，接回时去掉 spacer head（PL:17323、17396）。
- R-11 变宽后宽字符仍在最后一列，要重建 spacer head（PL:17500）。
- R-12 奇数列和宽字符交替，模拟批量路径的边界（PL:18696）。
- R-13 宽字符和 spacer tail 样式不同（PL:18914）。

**光标**
- R-14 pending wrap 的 7 种情况，活动光标和保存的光标各一遍（T:16657）。
- R-15 光标在软换行行的中间，变宽、变窄各一遍（PL:16724、17869）。
- R-16 `clear` 之后光标在顶上，缩列（Scr:8783）。
- R-17 光标不在最后一行（PL:18370）。
- R-18 光标在空白格，以及光标前有空白时的 reflow（PL:18064、Scr:9033）。
- R-19 变窄后光标被挤进 scrollback（PL:17999）。
- R-20 续行被擦空（EL 2）后改列（§1.3 的边界情况）。
- R-21 保存的光标在空白区，resize 后恢复再打字（T:13912）。

**旁表和标记**
- R-22 多码点 grapheme 跟着折行；grapheme 加 spacer head（PL:17783、18987）。
- R-23 超链接跨折行，OSC 8 的 id 不变；带样式的行跨页（PL:18456）。
- R-24 OSC 133 标记：prompt 行折行后续行也带标记；带标记的空行不被丢掉（PL:17650、16891）。已有 `prompt_marks.rs` 的"续行时 resize 变窄 / 变宽"两条，扩展。
- R-25 只有背景色的行和格子：变窄时不裁掉；行数变少时算不算空行（§1.7 的区别）。
- R-26 kitty placeholder 跟着折行（PL:19190）；图片锚点在被折开的行上。**还没写**：差分框架里没有 kitty 图片的比较。

**scrollback 和视口**
- R-27 scrollback 跨页的软换行（PL:16328、16545）。
- R-28 变窄时尾部空行吸收折出来的行，中间的空行保留（PL:18218、18261）。
- R-29 回看时 resize，视口跟着内容（PL:19448、Scr:8012）。【事实】C API 有 `GHOSTTY_TERMINAL_DATA_SCROLLBAR`，用例在 `tests/viewport.rs`，随机差分在 `tests/reflow.rs`（滚动视口、放选区）。第 6 步之后都不再 ignore。
- R-30 同时改行数和列数，光标在底部 / 在顶部（PL:15873、15904）。

**随机差分**（像 `clusters.rs` 那样）
- 从一组片段里随机拼输入：短行、长行、宽字符、组合字符、ZWJ、背景色擦除、OSC 8、OSC 133、`clear`、光标移动、DECSC。
- 再随机做 1–5 次 resize（列 2–40，行 1–12），每次之后都和 libghostty 比屏幕、scrollback 和光标，然后再写一段输入再比。
- 每轮 3000 例，种子固定。【事实】实现在 `kelp-vt-difftest/tests/reflow.rs`；片段里还有 ECH、DCH、DECSTBM、IL、DL、SU、SD、ED3、DECAWM 开关、1049 开关。不 reflow 变宽、而新宽度不超过这一例出现过的最大宽度时，libghostty 的结果取决于页容量（`resize-noreflow-grow-clears-wrap`），这一例到此为止，约占 22%。

**不变量**（单元测试，加进 `check()`）
- 宽字符后面一定跟着 spacer tail；spacer head 只出现在软换行行的最后一列。
- grapheme 和超链接的标记与旁表一致，`total_rows` 和字节账一致（`Page::check`、`PageList::check` 已有的检查）。
- 变窄再变回原来的宽度，每个逻辑行的文字不变（硬换行裁掉的行尾空格除外）。

**录像**
- 3 份 `.kelprec` 里有 resize 事件，`replay_file` 一直在跑，reflow 后检查点一致的比例应该上升。
- 本地录像只在本机跑，不提交。

## 6. 性能

### 6.1 估算

- 5K 按 kelp-render 的基准尺寸算是 400 × 120。10 MiB 的 scrollback 每行约 3.2 KB，大约 3300 行，加屏幕共约 1.4M 格；§2 的基准是 1.17M 格。
- 【推断】
  - 快路径（短行、不折）的成本和现在的整表拷贝一样，0.7–0.8 ms；
  - 慢路径按格处理，按段拷贝之后每格 1–2 ns；
  - 最坏情况是全是要折的长行，约 1.5–3 ms。
  - 所以"每个 tab ≤ 2 ms"对常见内容可行；对全是长行的最坏情况，要靠按段拷贝才能达标。
- 只改行数改成增量以后（§3.1）：【事实】400×120、10 MiB 写满，中位数 0.17–0.21 µs，最大 0.75–9.5 µs（复查员的探针 review-probes/review29/）。

### 6.2 第 1 步实测：现状和 libghostty 比（2026-10-21）

【事实】`crates/kelp-vt-difftest/examples/resize_bench.rs`：400×120，scrollback 上限 10 MiB 写满，三档内容，每种尺寸变化来回 15 次，两个内核交替跑。跑了两遍，结果在 `resize-bench-step1.txt`（本机 scratchpad，没有提交）。负载 5–8，不是安静窗口，**只看比值**，绝对值等窗口再测。

kelp 的列变化现在只截断，不 reflow，所以下面 kelp 的列变化数字是"整表拷一遍"的成本，相当于 reflow 实现之后的下限。libghostty 做的是完整 reflow。

| 内容 | 变化 | kelp 中位数 ms | libghostty 中位数 ms | kelp / libghostty | 按每行 |
|---|---|---:|---:|---:|---:|
| common | 拖动 400→399 | 0.20 | 0.54–0.57 | 0.36–0.37 | 0.54–0.55 |
| common | 只改行数 120→119 | 0.12 | 0.000 | 300–1000 倍 | |
| mixed | 拖动 400→399 | 0.42 | 0.57–0.58 | 0.72–0.73 | 1.12–1.13 |
| mixed | 列数减半 400→200 | 0.27–0.29 | 0.48–0.49 | 0.54–0.60 | 0.83–0.92 |
| worst | 拖动 400→399 | 0.88 | 2.60–2.65 | 0.33–0.34 | 0.51–0.53 |
| worst | 列数减半 400→200 | 0.47–0.50 | 1.42–1.52 | 0.33 | 0.51–0.52 |
| worst | 只改行数 120→119 | 0.47–0.50 | 0.000 | 760–1300 倍 | |

- 两边按字节上限留下的行数不同：kelp 1738–1790 行，libghostty 2745–2791 行。"按每行"一列是除以各自的总行数（scrollback 加屏幕）以后再比。
- 【事实】libghostty 自己就满足目标：常见内容 0.54–0.57 ms，最坏内容 2.6 ms（行数是 kelp 的 1.55 倍，按 kelp 的行数折算约 1.7 ms）。
- 【事实】kelp 只改行数要 0.12–0.50 ms，libghostty 是 0（只动最后几行）。第 2 步改成原地改以后，同一个基准里三档内容的中位数在打印精度 0.001 ms 下显示 0.000；复查员的探针测到中位数 0.17–0.21 µs、最大 0.75–9.5 µs（§6.1），和 libghostty 同一量级。
- 【推断】reflow 写入器在 worst 上要做的事比整表拷贝多：逐格判断、折行、换算样式。只要每格的额外开销不超过拷贝本身的 3 倍，就还在 libghostty 的水平（按每行 0.51 → 约 1.5）。目标定为：按每行不慢于 libghostty，绝对值常见内容 ≤ 2 ms、最坏 ≤ 3 ms。

**顺带发现：kelp 在大屏幕上只用了一半左右的 scrollback 预算**【事实，读代码 + 上面的行数】
- `page_cap(400, 120)` 取 `max(60000 / 400, 120 × 2 + 8) = 248` 行一页，一页 794 KB。
- 活动区必须在最后一页里。最后一页写满后开新页，活动区的 120 行搬过去，旧页只剩 128 行 scrollback，却按整页 794 KB 计入上限。所以 10 MiB 只装下约 13 页 × 128 ≈ 1700 行，有效率约 52%。
- 120×40（app 的默认尺寸）是 500 行一页，有效率 92%，所以平时看不出来。
- 【已知问题，排在 reflow 之后】登记在设计文档 §9 第 9 项。orchestrator 定在第 7 步之后修，先出小方案比较再动手；要求 5K 下 10 MiB 至少装下约 2700 行，resize 和写入不退步。候选方向：
  - (a) 旧页离开末尾时把格子数组缩到实际行数；
  - (d) 页容量按 rows 的倍数取，例如 max(60000/cols, rows×6)，要算清每页内存和拷贝开销会变多少；
  - (b) 只改计费口径，内存还是浪费着（不倾向）；
  - 允许活动区跨页（改动大）。
  - 【已做】(a)，结果见 §6.5。

### 6.2.1 第 5 步之后的绝对值（2026-10-21，约定的安静窗口里测，但机器负载不低）

【事实】同一个基准、同样的参数（400×120、10 MiB 写满、每种变化来回 15 次），main 79f1e2bc（已含 reflow 第 1–5 步），release，单独的 worktree 和 target 目录。在 orchestrator 约的安静窗口里先后跑两遍，不是并行：每遍开始前先记下时间、loadavg、电源和 CPU 前几位的进程，再跑基准。一遍约 1 秒，所以两遍的开始时间只差 1 秒（20:55:30、20:55:31）；两次快照的 loadavg 一模一样（【推断】macOS 的 loadavg 约 5 秒才更新一次）。原始输出在本机 scratchpad 的 `resize-bench-quiet-{1,2}.txt`（没有提交）。
- 接着电源。窗口里其他开发会话的 build、test、bench 都停了，但机器并不安静，这组数字不算真正安静条件下的结果：开跑时 loadavg 9.07 / 13.68 / 12.14，CPU 前几位是 WindowServer（46–48%）、WeChat（20–25%），还有 Spotlight（第 1 遍 mdworker_shared 三个各 17%）。mixed 和 worst 两遍差不到 3%；common 第 1 遍有几项偏慢，最多是第 2 遍的 1.7 倍（列数减半 400→200：0.286 对 0.164）。
- 下表是两遍的中位数范围，两个方向合在一起；单位 ms。

| 内容 | 变化 | kelp | libghostty | kelp / libghostty | 按每行 |
|---|---|---:|---:|---:|---:|
| common | 拖动 400↔399 | 0.14–0.23 | 0.52–0.54 | 0.27–0.43 | 0.41–0.65 |
| common | 列数减半 400↔200 | 0.14–0.29 | 0.38–0.55 | 0.31–0.52 | 0.47–0.77 |
| common | 行列同时改 | 0.14–0.22 | 0.52–0.53 | 0.27–0.40 | 0.40–0.60 |
| mixed | 拖动 400↔399 | 0.37–0.41 | 0.55–0.63 | 0.59–0.74 | 0.91–1.15 |
| mixed | 列数减半 400↔200 | 0.37–0.40 | 0.43–0.46 | 0.86–0.88 | 1.33–1.36 |
| mixed | 行列同时改 | 0.37–0.41 | 0.55–0.64 | 0.59–0.74 | 0.91–1.15 |
| worst | 拖动 400↔399 | 0.87–0.91 | 2.18–2.31 | 0.39–0.40 | 0.61–0.62 |
| worst | 列数减半 400↔200 | 0.89–0.93 | 1.27–1.32 | 0.67–0.73 | 1.05–1.14 |
| worst | 行列同时改 | 0.86–0.96 | 2.19–2.31 | 0.39–0.42 | 0.61–0.66 |

- kelp 所有项的最大值不超过 0.993 ms（worst 的行列同时改）。只改行数两边都在 0.002 ms 以内。
- 【事实】目标（常见内容 ≤ 2 ms、最坏 ≤ 3 ms）达到了，余量很大。按每行算还比 libghostty 慢的：列数减半两个方向，mixed 1.33–1.36、worst 1.05–1.14；mixed 拖动变窄（400×120→399×120）1.14–1.15；mixed 行列同时改变窄（400×120→399×119）1.13–1.15。绝对值上 kelp 每项都比 libghostty 快，因为 kelp 的 scrollback 行数只有它的 63–65%（上面"顺带发现"那一条）。
- 【推断】scrollback 装满预算以后（§9 第 9 项修好），按每行的比值就是绝对值的比值。
- 【推断】mixed 的列数减半要不要复用源页缓冲区，按这组数字看不急：0.40 ms 离目标很远。等 §9 第 9 项修完、行数和 libghostty 一样多时再量一次，再定。

### 6.3 测量计划（先测再写代码）

1. 【已做，见 §6.2】在 kelp-vt-difftest 里加 `examples/resize_bench.rs`（difftest 才能链接 libghostty）：
   - 400×120，10 MiB 写满；
   - 内容照 libghostty 的 `src/benchmark/TerminalResize.zig` 混合：短行、软换行、空行、背景色、宽字符；
   - 量四种操作：拖动（每步一列）、大幅变窄、大幅变宽、只改行数；
   - 每种取中位数和 p99。
2. 【已做】同样的内容用 libghostty 跑一遍作参照，目标是按每行不慢于它。
3. 正式数字在安静窗口里测，平时只看相对变化。

### 6.4 对 ≤ 2 ms 目标的看法

- 单个 tab ≤ 2 ms（5K、10 MiB 写满、常见内容）作为目标合理。最坏内容（全是长行）把目标放宽到 ≤ 3 ms，两档都量。
- 问题在 app 层。kelp-app 的决策是后台 tab 也立即同步 resize（`docs/design/kelp-app.md` 第 403 行），10 个满 tab 估计每一步要 10–20 ms【推断】，超过一帧。有三种办法，按代价从低到高：
  - (a) app 侧合并 resize 消息（libghostty 是 25 ms），只有前台 tab 同步做；
  - (b) 后台 tab 推迟到切换过去时或空闲时做（kelp-app 文档里写过 100 ms 防抖的备选）；
  - (c) 内核里推迟不可见部分的 reflow（libghostty 的 TODO）：只先重排活动区和视口附近，scrollback 等回看时再排。这一条要改稳定编号的含义，复杂，第一版不做。
- 建议第一版只做内核，测出数字后和 kelp-app 一起定用 (a) 还是 (b)。

### 6.5 大屏幕的 scrollback 字节预算（kelp-vt.md §9 第 9 项，2026-10-22）

**做法**（方案 (a)，`PageList::split_tail`）：
- 最后一页写满、换页时，n = 每页行数 − (rows − 1)。n ≤ 1.2 × (rows − 1) 时，最后一页留着，把前 n 行拷进一个大小正好的页当历史（`Page::copy_rows_from`）；否则照旧把活动区搬去新页。
- 拷的时候格子整段拷，样式 id 查数组换算成新页的；某个样式第一次出现时才登记进新页，没用到的样式不带过去。
- resize 留下的历史页，空行超过 1/8 时原地缩（`retire`）：
  - 调用的地方：列数变了要重建时、reflow 时，以及只改行数、并且换到拷历史行的尺寸时（例如 250×110 → 250×111，原路径留下的半空页要缩，ac7 第 38 轮）。
  - 缩小用 realloc。【事实】page_alloc_bench 的微基准（200×50、400×120、600×200 各 2000 次）：指针都没变，2000/2000 都是原地完成；中位数 250 ns，p99 不超过 333 ns，最大 1.25–13.6 µs。
  - 【事实】只改行数时，10 MiB 写满的 250×110 改成 250×111：第一次要缩 21 页，耗时 4.2–19.3 µs（21 次的中位数 5.9 µs）；之后每次 resize 约 42 ns，和不缩时一样（release 下计时）。
- 修剪下来的页放进池里，按容量复用。

**试过、没用的**（都在 400×120 下测，"−" 是比原来慢）：

| 做法 | 结果 | 原因 |
|---|---|---|
| 页离开末尾时缩旧页 | e_scroll 186 → 131 MB/s | 新的最后一页每次都要新分配、清零，`__bzero` 占 44%。M1 附录早有记录，出方案时漏看了 |
| 无条件拷历史行 | 200×50 慢 15–26% | 200×50 每次换页要拷 251 行，原来只搬 49 行 |
| 条件取 n ≤ 2 × (rows − 1) | 250×81 慢 4.6–11.5%；400×120 的 b_sgr −3.4% | 250×81 拷 160 行，原来搬 80 行；b_sgr 是逐段重新登记样式变慢 |
| 拷历史行时整张样式表拷过去 | 写入最快；但 b_sgr 留下的行，400×120 只多 13%，250×111 比原来还少 11% | 历史页带着没用到的样式，占字节预算 |
| 先扫一遍、只拷用到的样式 | 行数对了；a_ascii −4% | 多扫的那一遍贵 |

**结果**【事实】
- 测法：
  - `examples/page_alloc_bench.rs`，vt-bench 的数据，scrollback 20 MB（和 vt-bench 一样）；
  - base 是 fa7d9a43 的存储代码；
  - 两个二进制交替跑 5 轮，每次运行前等负载降到 3 以下（实际 1.68–2.21），取中位数；
  - 单位 MB/s，括号里是相对 base 的变化。

| 尺寸 | 每页行数，n | 走新路径 | e_scroll | a_ascii | b_sgr | b_sgr 留下的行 |
|---|---|---|---|---|---|---|
| 400×120 | 248，129 | 是 | 188 → 217（+15.4%） | 496 → 674（+35.9%） | 236 → 243（+3.0%） | 3067 → 5776 |
| 250×111 | 240，130 | 是（边界：1.2 × 110 = 132） | 190 → 214（+12.6%） | 513 → 655（+27.7%） | 236 → 240（+1.7%） | 4722 → 8752 |
| 250×81 | 240，160 | 否 | +0.5% | +4.2% | 0.0% | 不变 |
| 200×50 | 300，251 | 否 | +0.4% | +2.0% | −1.1% | 不变 |
| 120×40 | 500，461 | 否 | 0.0% | +0.7% | −0.7% | 不变 |
| 80×24 | 750，727 | 否 | −0.7% | +0.4% | −0.4% | 不变 |

- 400×120 下 e_scroll 留下的行从 3248 到 6215，a_ascii 从 3277 到 6244。单元测试的设置（10 MiB 上限、短行）下是 1682 → 3230，要求的是至少 2700。
- 【推断】走新路径时 a_ascii 快得多：原来每次换页逐格拷 119 行活动区，现在整段拷 129 行历史，活动区不动。
- 【推断】没走新路径的尺寸，b_sgr 在 0 到 −2% 之间波动（别的几轮里 80×24 测到过 −2.1%）。这些尺寸只用到池子按容量复用的改动，判断是噪声，没有再追。
- 200×50 的有效率仍然是 84%。要彻底解决得靠 kelp-vt.md §9 第 12 项的 (e) 或 (f)。

**原路径也改成整段拷**【事实】
- 不走新路径时，换页照旧把活动区搬去新页，现在搬的时候也用 `copy_rows_from` 整段拷，不再逐格调 `copy_row_from`。resize 和 reflow 里的 `copy_row_from` 没改。
- 测法和上面一样，base 换成 835455ca，负载 1.9–2.66。
- 结果：
  - a_ascii：250×81 639 → 727（+13.8%），200×50 755 → 799（+5.8%），120×40 +2.1%；
  - 其余各项在 −0.6% 到 +2.4% 之间；
  - 留下的行数不变。

### 6.6 重排时复用源页（2026-10-24，试了，不建议合）

起因：`kelp-vt-memsoak.md` 的 L2 里 footprint 是内核账目的 2–2.6 倍，【推断】大部分是改列数时重排留下的。orchestrator 定先试"把读完的源页直接拿来当输出页"。

做法【事实】：`reflow_cols` 每读完一个源页就放进输出的池子，旧的池子也交过去；`alloc_page_of` 没有同尺寸的页时，把格子数组大小合适的页（够大，多出来的不超过 1/8，`Page::fits`）改成新列数（`Page::reshape`：清掉写过的格子，表都清空，行数组和空闲表按新容量重新分配）。页的容量按格子数定（`page_cap` = 60000 / 列数），所以各种列数的页大小差不到一行。

测法：
- footprint：100 MiB scrollback、120×40 灌满，依次改成 200、80、160、120 列，每次改完隔 5 秒记一次。全局分配器是 kelp-alloc，外面套一层数实时字节的。改前、改后交替各跑 3 次，拿着 `scripts/check/take_lock.sh` 的测量锁，loadavg 低于 6，压力都是 1。
- 时间：`resize_bench`，400×120、10 MiB，交替跑 10 对，同样拿锁。

【实测】
- 变宽（120 → 200 列）：实时字节的峰值改前 139.1 MB、改后 139.4 MB，footprint 148.3–148.6 MB 对 147.4 MB。峰值是程序真的同时占着：从最老的行往后写，输出写到上限时，还没读的源页约剩上限的 (1 − 120/200)，复用改变不了这一点。
- 之后几步：footprint 噪声很大。每轮的最大值改前 148/172/187 MB，改后 159/151/163 MB。压力是 1 时改完 30 秒 footprint 基本不降，两边都一样。
- 改后实时字节多 0.6–1.5 MB：池子里留着 1–2 个旧尺寸的页，等下次换页再改尺寸用。
- 时间：改后 resize 普遍慢 3–12%（`common` 的 half cols 慢 11–20%，`worst` 的变化在 −5% 到 +7%）。不 reflow 的"只改行数"也慢 4–7%，因为池里的页也走 `reshape`。【推断】复用的页要把写过的格子清零（每页最多约 800 KB 的 memset），新分配的 calloc 页是用到时才清零。

结论：变宽时的峰值压不下来，footprint 的改善在噪声里，时间却确定变慢了。不建议合。
- 要压变宽的峰值，得少写注定会被修剪掉的输出：先算出每个源行写出来有多少字节，再从最老的行起跳过超出上限的部分。【待验证】
- 要让释放的页马上还给系统，得让页走 `mmap`（kelp-alloc 的门槛，或者把页做到 2 MiB 以上）。【待验证】

### 6.7 跳过注定被修剪的输出（2026-10-25）

接 §6.6 的第一条待验证。

做法【事实】：`reflow_cols` 开始前先估出哪些最老的行写出来以后一定会被修剪（`PageList::doomed_rows`），这些行直接跳过、计入 `pruned`，和原来跳过上一轮已修剪的行一样。估法：
- 从最新的行往前，按逻辑行估新列数下的输出行数：带 WRAPPED 的行按整行格子数算，其余的去掉行尾空格；带提示符标记的空行算 1 行；每个逻辑行 ceil(长度 / 列数)，至少 1 行。
- 保留的行数 = 上限能放下的空页数 × 每页行数，再加 3 页余量。空页的字节数按 `Page::empty_bytes`（格子、行数组、空闲表）算，实际的页还有旁表和样式表，只会更大，所以估多不估少。乘法溢出时不跳过。
- 数到保留的行数就停，停在逻辑行的开头（不把一个逻辑行拆开），结果不超过历史行数。
- 跳过的部分不够时，写完以后照旧按上限修剪，所以结果只会比"全写完再修剪"多修剪不到一页（`page_cap` 行），不会超上限。

测试：`reflow_prunes_while_writing_like_after` 改成随机内容带折行。跳过 0 行时要求和原来完全一样；跳过了的，要求留下的行是完整输出的后缀、和写完再修剪的行数差不超过 `page_cap`、历史字节不超上限、光标还在、两边都留着的跟踪点离末尾一样远，跳过的行数在 4–16 之间（防止测试退化成不跳过）。变异：多跳过、`pruned` 不加跳过的行、去掉 3 页余量都被抓到；不停在逻辑行开头抓不到。【推断】3 页余量里的那一行总会被修剪掉，所以这一条只是防御性的。

测法和 §6.6 一样（同样的锁和 loadavg 门槛，footprint 交替各 3 次，`resize_bench` 交替 10 对）。这次 footprint 那 6 次跑的时候系统内存压力都是 2（warn）；实时字节每次都一模一样，不受影响。

【实测】
- 变宽（120 → 200 列）：实时字节的峰值从 139.1 MB 降到 110.6 MB，改前只有 107.8 MB，多出的不到 3 MB。footprint 刚改完 148.3–148.6 MB 降到 120.2–122.1 MB。这一步 33–36 ms 降到 19–20 ms。
- 变窄和后面几步：峰值本来就不高（108.3 / 88.5 / 88.4 MB 对 108.1 / 89.4 / 88.9 MB）。改完留下的内核账目差 0.2–0.5 MB，在上一条说的"多修剪不到一页"以内。footprint 和时间都在噪声里。
- `resize_bench`（10 对的中位数，ms）改后/改前 0.60–1.01，24 项的中位数 0.97，没有变慢。`worst` 内容的 both（399×119 → 400×120）从 3.06 降到 1.84 ms；"只改行数"不 reflow，也降了 18%（0.73 → 0.60 ms），【推断】这两项是测量的波动，不是这次改动的效果，待复核。

结论：变宽的峰值压下来了，时间不变或略快。

## 7. orchestrator 的决定（2026-10-21，用户可以推翻）

下面是 kelp-f6 的决定。原来的选项和理由见本文件 00059b4f 版的 §7。

1. **resize 后清掉提示符和输入行，交给 shell 重画**，跟 libghostty 一致，支持 OSC 133 的 `redraw=0`。
   - p10k 下 133 标记现在可能丢（kelp-e2 在修）。丢了的时候按"没有集成"处理，不清任何行，不能清错行。这一条要有测试。
   - 【事实】kelp 现在只集成了 zsh（`crates/kelp-appcore/shell-integration/zsh/.zshrc` 第 73 行），发的是不带参数的 `133;A`，按 libghostty 的规则就是"会重画"。zsh 的 zle 收到 SIGWINCH 会重画提示符：【事实】用户 2026-10-22 在 Kelp 里手动验证符合（§8.1 第 7 条）。
   - 【事实】第 6 步已实现（`State::clear_prompt_for_redraw`），缺省清，RIS 回到缺省。标记全丢了时光标的语义区是 output（或往上找不到提示符开头），不清：用例 `prompt_redraw_marks_lost`、`prompt_redraw_in_output`。其余用例 `prompt_redraw_all`、`_last`、`_off`、`_unmarked_input_rows`、`_unknown_keeps`、`_reset_by_ris`、`_into_scrollback`、`_while_on_alt`，随机差分的片段加了三种 `redraw=`。
   - 【事实】上一条只管标记全丢。只丢一半时（133;D 之后只发了 B 没发 A；提示符那一行被 DL 删掉，重写时没带 A），光标在输入区里，往上找到的是上一条命令的提示符，按 libghostty 的规则会把中间那条命令的输出一起清掉（ac7 第 35 轮复查发现）。kelp 改成：要清的行里压着命令输出就不清，代价是这时旧提示符可能没重画干净。压着输出指：开头那一行下面的行里有 output 语义的文字；或者开头那一行里，第一个提示符或输入格之前、或者输入文字之后有输出文字（ac7 第 36 轮：133;C 没换行就输出，之后只发 B；redraw=last 时输出没换行就发 B；输出没换行就发 133;P）。开头那一行的其余位置不查：133;A 写在原有输出上时，还没输入的话残留的文字照清（用例 `prompt_redraw_over_stale_output`）；输入了以后残留的文字在输入后面，kelp 不清、libghostty 清，不丢东西，只是提示符没重画干净（ac7 第 37 轮）。提示符之后没输入就开始输出（133;C 不换行）、之后只发 B 的，格子上和残留的文字分不出来，两边都清（用例 `prompt_redraw_output_after_empty_input`）。和 libghostty 不同，登记为 `prompt-redraw-keeps-output`。用例 `prompt_redraw_keeps_output_when_marks_half_lost`（difftest 的 tests/kelp.rs，6 种情况，同时断言 libghostty 把那些文字清掉了）；随机差分遇到这种情形，kelp 先照 libghostty 补清（`clear_prompt_ignoring_output`），再照常比较、接着跑这一例（三个随机测试各 4000 例里遇到 226–255 次；尺寸没变时两边都不清，不算），测试要求少于 300 次。
2. **scrollback 字节上限在 reflow 之后立刻修剪**，登记成和 libghostty 的差异，理由是内存有界。
3. **tab stop 在列数变化时重置成每 8 列一个**，跟 libghostty 一致。
4. **普通选区跟着内容走，矩形选区在改列时清掉；回看时视口也跟着内容走**（§4.4、§4.5），和选区用同一套跟踪点。这是用户看得到的变化，kelp-f6 通知 kelp-99 和用户。
5. **app 层**：
   - 活动 tab 同步做，并按帧合并：同一帧里多次 resize 只做最后一次；
   - 后台 tab 等拖动停下（约 100 ms 没有新的 resize）后统一做，不等到切过去，因为后台 tab 里的 TUI 也要尽早拿到 SIGWINCH；
   - (c) 第一版不做；
   - 看第 1 步基准的数字，有问题再调。
- 性能目标：单 tab 常见内容 ≤ 2 ms，最坏内容 ≤ 3 ms，两档都要测。
- 交审节奏：每 2–3 步交一次审，第 4 步（慢路径正确性）之前必须先交一次。

## 8. 实施步骤（每步一个提交，每步都跑全套检查）

1. resize 基准（`examples/resize_bench.rs`），加上 libghostty 的参照数字。先拿到现状的数字。
2. 只改行数时不重建 PageList（§3.1），行为不变，差分一致。
3. 跟踪点框架：光标、保存的光标、图片锚点统一换算。这一步还不 reflow，行为不变。
4. reflow 写入器的慢路径：先求正确，R-1 到 R-30 和随机差分全部一致（或登记差异）。`reflow-narrow-cursor-row`、`reflow-cursor-at-exact-width` 两条差异在这一步关掉。
5. 快路径和按段拷贝：差分结果不变，基准达标。
6. §7 定下来的几项（提示符重画、tab stop、选区和视口），每项一个提交。选区和视口用第 3 步的跟踪点。
7. 更新设计文档 §3.6、§9 和 divergences.toml。
8. 手动验证步骤交给用户：拖侧栏、分屏、回看时拖窗口、`clear` 之后缩窗口、Claude Code 和 Codex 运行时拖窗口；zsh 提示符下（输入框里敲一半命令）拖窄再拖宽，提示符不重复、不留下按旧宽度折行的残片，敲了一半的命令还在。不自动开窗口，不注入事件。

### 8.1 手动验证结果（2026-10-22，用户做，main 38921fa8，release 构建）

| # | 项目 | 结果 |
|---|---|---|
| 1 | 拖侧栏 | 符合 |
| 2 | 分屏，拖分隔条 | 符合 |
| 3 | 回看时拖窗口 | 符合 |
| 4 | `clear` 之后拖矮、拖窄再拖回 | 不符合，见下面的调查。用户原话："clear之后，缩窄窗口，能看到历史内容，会漏出来几行" |
| 5 | Claude Code 运行时拖窗口 | 符合 |
| 6 | Codex 运行时拖窗口 | 符合 |
| 7 | zsh 敲了半条命令时拖窄再拖宽 | 符合 |
| 8 | 拖窗口时的选区 | 符合 |
| 9 | 回看时进 vim 再退出 | 符合 |
| 10 | 切屏清选区 | 符合 |

第 4 条的调查（difftest 里照 Kelp 的 zsh 集成拼输入复现，kelp 和 libghostty 每一步结果都相同）：

- 【事实】macOS 自带的 `/usr/bin/clear` 在 `TERM=xterm-256color`（Kelp 设的值，`kelp-appcore/src/pane.rs`）下输出 `CSI 3J CSI H CSI 2J`。
- 【事实】Kelp 的 zsh 集成在命令前发 133;C。`clear` 那一行是提示符，所以 ED 2 的提示符启发式（差异清单 `ed2-scrollback`）把整屏推进 scrollback；而 ED 3 刚把 scrollback 清空，结果 scrollback 里只剩 `clear` 之前那一屏。不 resize 往上翻也能看到这一屏。没有 133 标记时 scrollback 是空的，缩窄不会漏。
- 【事实】缩窄时会把 scrollback 拉进屏幕，原因是光标下方补行（§4.3，PL:1548-1580）：reflow 不写末尾的空行，写完后光标在最后一行，活动区暂时是 scrollback 末尾的那些行；接着从光标往上数到活动区顶上的续行，减掉这个数再补空行。数到的续行属于折行后的历史行，不是光标所在的那一屏，所以补得少了，历史行留在屏幕上。80×24 一次缩到 40 列漏进 8 行；逐列拖到 40 列，每一步都会漏一些，最后整屏都是历史；再拖回 80 列，`clear` 之前的 23 行全部回到屏幕上。历史行短、缩窄后不折行时不漏；只改行数时也不漏。
- 【事实】只发 `CSI H CSI 2J`、不带 3J 时也一样会漏，漏进屏幕的是更早的历史。【事实】本机 terminfo 里 `xterm-256color` 的 `clear` 是 `\E[H\E[2J`，没有 `E3`（`infocmp -1 xterm-256color`，zsh 5.9）。【推断】zsh 的 ^L（zle 的 `clear-screen`）用的就是这个 capability，所以发的是这两个，没读 zsh 源码确认。
- 修复（2026-10-22，分支 `dev/kelp-vt-clear-narrow`）：两处都改，都和 libghostty 不同。ED 3 之后紧跟着的 ED 2 不推屏幕（差异清单 `ed2-after-ed3`）；补行只数原来那一屏的续行（`reflow-keeps-history-out`）。上面的几种操作在 difftest 里复现，屏幕上都只剩提示符。【待验证，手动】用户按第 4 条重做一遍。

### 8.2 待做的手动检查（不催，等用户实际使用时看）

1. `clear` 之后输出几行，其中一行比半个窗口宽；把窗口拖窄到一半，再拖回原来的宽度。拖的过程中和拖完，屏幕上都只有 `clear` 之后的内容，回到原样。
2. 普通输出把屏幕写满以后，让光标停在屏幕中间（例如 `printf 'x\n\n\n\n\033[4A'`），屏幕上方有折行的长行；把窗口拖宽。上方的长行接回成一行，光标跟着上移，底部多出空行，不从 scrollback 补行。光标在最后一行时（平常的提示符）拖宽，scrollback 的行照常补回屏幕顶上。
