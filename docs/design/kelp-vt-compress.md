# kelp-vt：scrollback 压缩

> 2026-10-26 · R3（kelp-vt 部分）、R4（kelp-core 接口和 kelp-term 的调度，§8）。appcore 发 `PtyMsg::Activity` 的部分另做，测量和把默认上限改成 50 MiB 在 R5。
> 标注：【事实】读过代码或测过；【推断】没验证；【待验证】要等测量。

## 1. 做什么

用户定的方案（2026-10-26）：
- 冷的历史页用紧凑行编码压起来；
- resize 时全部解开，再整体 reflow；
- scrollback 上限按没压的大小算，每个 pane 50 MiB；
- 不做冷热分区，也不做增量 resize。

页内存是 kelp-alloc 的 `PageBuf`（R2，`docs/design/kelp-alloc.md`）。压一页时格子数组当场还给系统，footprint 跟着降。

## 2. 页的两种状态

`PageList` 的页是 `Slot`（`storage/pagelist.rs`）：

- `Live(Page)`：常驻的页，和以前一样。
- `Packed(Packed)`：压着的页（`storage/page/packed.rs`）。

`Packed` 留着常驻的部分：
- 行元数据 `rows: Vec<Row>`。标志位照旧；`off` 改成第 `i` 行就是 `i × cols`；`len` 收紧到最后一个不是 0 的格子。`len` 的意思本来就是"可能非空的上界"，收紧以后仍然成立。
- 每行的 `text_end`：`Page::text_end` 的结果，reflow 算"会被修剪掉的行"时用，不用解码。
- 用到的超链接 id（排好序、去重）和带超链接的格子数，超链接表回收时用，不用解码。
- `serial`、`style_epoch`、`cols`。

其余的编码成一段字节（`data`），整数都用 LEB128：
1. 样式表：样式个数，然后每个样式的前景、背景、下划线颜色和标志位。颜色写成种类标签（默认、调色板、RGB）加值。
2. 每行：按"格子的高 40 位"分段，每段写段长和高 40 位，再写段里每个格子的低 24 位。格子的位原样保存，所以码点不合法的值也原样回来，是无损的。
3. grapheme：（行、列、字节数、UTF-8）。
4. 超链接：（行、列、id）。

解码出来的页和原来的逐格相同，旁表、样式表也相同（`round_trip_keeps_every_cell`，400 个随机页）。

## 3. 哪些页能压

`PageList::compress_step(keep)` 从最老的一页往后找第一个能压的常驻页，压了返回 true。不能压的页：
- 最后一页（活动区所在的页）；
- 最后一页前面那一页：`row_above_active_mut` 会改它的最后一行；
- 空页；
- 和 `keep` 里任何一段行相交的页。`Terminal::compress_step` 传的是视口里的行，以及主屏选区两端所在的行；
- 没有 scrollback 的屏（alt screen）上的页。

`compress_step` 不改活动计数。改了的话，空闲计时会被压缩自己一直往后推。

## 4. 怎么读

读格子有三种方式。直接拿 `&Page` 的旧接口（`rows_from`、`row`、`rows_back_from`）从 `PageList` 上去掉了。

| 方式 | 用在哪 | 压着的页 |
|---|---|---|
| `resident()` 拿到 `Resident`，再用 `rows_from` / `row` / `rows_back_from` | 已经解开了要读的行：写快照时的视口、选词 | 碰到时 `debug_assert`，release 里停在那里 |
| `scan_rows(start, f)` | `&self` 的读：复制选区、查找、hit test、提示符重画前的检查、`snapshot_from`、图片 placeholder、差分测试的导出 | 解进一个临时页读，页本身不变，也不算活动 |
| `rows_meta_from` / `rows_meta_back_from` | 只看行标志：查找范围、选区标记、软换行连着几行 | 不用解码 |

要改格子的地方先把页解开（`unpack_at` / `unpack(range)`），活动计数加一：
- `row_above_active_mut`；
- `for_rows_mut`（提示符重画）；
- 写快照时，视口里的行；
- 选词时，两端所在的逻辑行。范围最多 `max(rows, WORD_MAX_CELLS / cols)` 行，再加下一行。

和设计草稿不一样的地方：
- 草稿里 `unpack` 返回一个借着 `&self` 的守卫，"读到压着的页"在编译期就排除。实际做成了 `resident()` 加运行时检查：守卫要借着 `&mut self` 解开的那一段，而快照、选区要读的范围和解开的范围不完全一样，写不下去。漏了解开的地方，debug 构建（测试）里会 panic，release 里读到那一页就停。
- 临时页的格子数组用 `PageBuf::zeroed_heap`（普通堆内存）。这部分不算 `page_buf_stats`，用完就还。
- 视口移动时不立刻解开新视口里的页，留到写快照时再解开：快照本来就要写视口里的行，没写快照的视口移动（比如连续滚动只画最后一帧）就不用解。视口移动照样算活动。

## 5. 改结构的路径

- **修剪**：压着的页直接丢掉，不解码，也不放回池子（池子要的是常驻页）。
- **ED 3**：同上。
- **超链接表回收**：压着的页里有链接时，先解开，去掉链接，再压回去。这条路很少走：链接表至少 4096 项才回收一次。
- **resize 改列数（reflow）**：逐页取出旧页的循环里，碰到压着的页就解进一个共用的临时页，再照旧写进新页。所以峰值大约是"压着的数据加一份上限大小的输出"，不是两份上限。写出来的新页都是常驻的，空闲以后再压。
- **只改行数的重建**：从要重建的那一页起，压着的页先解开。
- **记账**：scrollback 上限按页压之前记的字节数算，压了不变（`accounted`）。`memory_stats` 另记 `packed_pages` 和 `packed`（压着的页实际占的字节），`total()` 算的是 `packed`。

## 6. 活动计数

`Terminal::compression_activity()` 是下面两项的和：
- 主屏页列表的计数：换页、修剪、清 scrollback、resize、解开页；
- 视口移动的次数。

只改活动区格子的输出不算。不然 agent 的 TUI 一直在原地重画，永远等不到空闲。宿主（§8）看到计数变了，就把空闲计时重新开始。

## 7. 测试

- 编解码（`storage/page/packed.rs`）：
  - `round_trip_keeps_every_cell`：400 个随机页逐格比，覆盖宽字符和 spacer、grapheme、超链接、各种颜色、受保护格、三种语义区、不合法的码点值；
  - `len_shrinks_to_the_last_nonzero_cell`；
  - `scratch_reuse_leaves_nothing_behind`；
  - `ascii_pages_pack_small`。
- 等价（`terminal/compress_tests.rs`）：同样的输出喂给两个终端，一个每次 advance 以后把能压的都压掉，然后比较：
  - 整个屏幕每隔几行起一屏的快照、几种查询的查找结果、超链接表；
  - 时机：写满以后、改三次尺寸以后、修剪和超链接回收以后、ED 3 以后；
  - 回看历史时的快照和 hit test；跨过压着的页按字选、按行选、全选的复制结果。全选复制不解开页；没写快照、视口还压着时按字选，也一样；
  - 超链接表被历史里的链接占满时，压着的页里的旧链接也放弃，新链接照样能点（`full_link_table_drops_links_in_packed_pages`）。
- 不解页：一直在底部输出、每次都画，一页也不解开（`drawing_at_the_bottom_never_unpacks`）。
- 活动计数：`compress_step` 不改它；换页、视口移动、解开页都改它。压完以后，除了最后两页都压着。
- 视口里的页、选区两端所在的页不压。
- 现有测试的压缩模式：设了环境变量 `KELP_VT_COMPRESS_ALL`，每次 advance 以后都全压（`Terminal::set_compress_all`，只在 `cfg(test)` 和 `invariants` feature 里读环境变量）。【事实】只有历史超过三页的测试才真的会压：默认的 1 MiB、20 列下最多两三页，减去最后两页，就没有能压的了。专门的测试都用 8 MiB。
- 变异（判定看断言失败，编译不过不算）：13 个都抓到了。
  - 写快照不解开视口；压了视口里的页；压了最后一页前面那一页；视口移动不算活动；
  - `link_ids` 漏一个；`text_end` 不收紧；上限按压过的字节数算；临时页复用时不清空；
  - `compress_step` 算活动；选区两端的页不保留；选词前不解开；解开页不计数；压着的页里的链接不放弃。
- 没做成变异：修剪时把压着的页解开再放回池子。结果一样，只是慢，测不出来。

## 8. 调度（R4）

接口在 kelp-core 的 `TerminalCore` 上，两个都有默认实现，不压 scrollback 的内核（联调用的 alacritty 后端、测试里的假内核）不用改：
- `compression_activity() -> u64`：§6 的活动计数，默认一直是 0；
- `compress_step() -> CompressStep`：压一页。`Pending` 是压了一页、可能还有，`Complete` 是没有能压的了，`Unsupported` 是默认实现。

kelp-term 的 PTY 线程（`io.rs` 的 `Compress`）调用它们：
- **什么时候开始**：活动计数停住 250 ms（`COMPRESS_IDLE`）以后。计数在两个地方看到：
  - 本线程解析完输出、持着锁取应答和事件时顺便读一次，变了就重新计时；
  - 主线程那边的变化（resize、滚动、选区、写快照时解开了页）由 `PtyMsg::Resize` 和新加的 `PtyMsg::Activity` 告诉本线程，收到就重新计时。到期压的时候记下当时的计数，所以主线程的变化只等一轮，不会因为本线程后来才读到又多等一轮。
- **怎么压**：到期以后一次持锁压一页。压了还有（`Pending`）就隔 1 ms 压下一页，中间让读 PTY 和主线程的消息先走；`Complete` 或 `Unsupported` 以后不再醒，等计数再变。
- **不等锁**：用 `FairMutex::try_lock`（新加的）。主线程拿着锁或者在排队就不压，过 250 ms 再试，本线程照样读写 PTY。
- **先读**：这一轮有 PTY 可读时不压。读的时候计数变了就重新计时；没变（全屏程序在原地重画）就下一轮再压，所以持续重画的 TUI 也能压。这一条没有测试：测试分不出"这一轮可读"。
- poll 的超时取 DEC 2026 这类定时器和压缩到期时间里早的那个。

appcore 的部分（另做）：`refresh_snapshot` 写完快照、放锁以后读 `compression_activity()`，和上次发过的不一样就发 `PtyMsg::Activity`。

测试：
- kelp-term `io.rs` 的单元测试：计数没变不往后推、没拿到锁 250 ms 后再试、`Pending` 隔 1 ms、`Complete`/`Unsupported` 以后不醒、压的时候记下计数；
- kelp-term `tests/pty_compress.rs`，真的子进程，假内核装进 `Box<dyn TerminalCore>`：
  - 输出每 50 ms 一行时不压；停了以后压到 `Complete`，之后不再醒；每次压的时候离上一次解析至少 250 ms；
  - 测试拿着锁过了到期时间：PTY 线程照样把输入写给子进程，放锁以后再压；
  - 计数不变时不压；`Activity`、`Resize` 以后过 250 ms 压；
- `FairMutex::try_lock` 碰到有人占着 lease 时拿不到；
- kelp-vt 经过 `TerminalCore` 报 `Pending` 直到 `Complete`，最后剩两页常驻。

## 9. 还没做

- appcore：`refresh_snapshot` 里发 `PtyMsg::Activity`（§8）。
- R5：压缩前后的 footprint（50 MiB 写满、resize、再压回去，±3 MiB），每页压缩和解开的耗时，把默认上限改成 50 MiB。
