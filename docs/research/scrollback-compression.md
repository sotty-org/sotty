# scrollback 压缩：Ghostty 的做法和 Sotty 的选择

> 2026-10-26 · 调研稿。Ghostty @765ea37a（MIT），Sotty main c3c021c8。测量程序是一次性的，没有进仓库。
>
> **10-26 定**：按 §6 的简单方案做（冷页紧凑行编码压缩，resize 时全部解开再整体重排），每个 pane 上限 50 MiB（按未压缩大小算）。§7 的冷热分区、增量 resize 不做，收益不高；§7、§8 留作记录。§9 是简单方案和 Ghostty 在 50 MiB 下 resize 的实测对比。
>
> 标注：【事实】读过代码（文件:行号）；【实测】跑过，命令和条件在 §5；【推断】没验证；【待验证】只跑了一部分。

**结论**：Ghostty 的做法是：终端空闲 250 ms 后，在渲染线程上把看不见的历史页逐页做 LZ4 压缩，原来的内存用 `madvise` 还给系统，但保留虚拟地址；访问时透明恢复；上限仍然按未压缩的大小算。Sotty 可以照这个框架做（调度、恢复、上限的语义都可以照搬），但**页的编码建议换成 Sotty 自己的"紧凑行编码"**。这种编码利用 Sotty 已有的 `Row.len`，文字存成 UTF-8，样式按游程编码，不引入任何依赖。在 6 种语料、80 列下实测，它是原页大小的 5.7–15%，和 Ghostty 整页 LZ4 的 4.9–13.2% 差不多；解码只要 18–41 µs/页，比整页 LZ4 快 2–4 倍，重排和查找都要解码，这一点最要紧。想再省可以在它后面串 lz4_flex（MIT，纯 Rust），能到 1.1–6.1%。不建议交给 macOS 的内存压缩器：实测被它压缩的页仍然全额算在 phys_footprint 里。另外，Sotty 的 footprint 现在是内核账目的 2–2.6 倍，多出来的主要是 malloc 留着的重排旧页，光压缩去不掉这部分，页的内存要改成 mmap 或者 `MADV_FREE_REUSABLE`（§4.3）。

## 1. Ghostty 怎么压

### 1.1 单位、时机、线程【事实】

- **单位是整页**。一页是 `Page.memory` 这一整块（标准容量 215×215 格、8 KiB grapheme 空间，ReleaseFast 下约 400 KiB：`page.zig:1890`，`benchmark/PageCompression.zig` 的头注释），连同 `Page` 结构本身一起保存（`compress/Page.zig:1-33`、`:47-57`）。
- **哪些页能压**：在活动区边界以前、不和视口相交的完整历史页（`PageList.zig:4800-4851` 的 `CompressionIterator`，`:4867-4884`）。活动区所在的页、视口里的页不压。只压主屏（`Terminal.zig:2846`、`:2888`）。
- **什么时候压**：由渲染线程调度（`renderer/Thread.zig:749-860`）。
  - 每次渲染线程被唤醒（`Thread.zig:495-497`）都比较一下 `compressionActivity()` 这个计数（`Terminal.zig:2845`）。计数变了，就把 250 ms 的一次性定时器重新计时（`idle_interval = 250`，`Thread.zig:756`）。
  - 计数只在 PageList 的结构变了时加一：长出一行（`grow`，`PageList.zig:4002-4006`）、修剪、resize（`:1263-1268`）、滚动视口（`:3309-3310`）、擦行和拆页等（共 12 处 `markActivity`）。spinner 原地重画这类只改活动区格子的输出不加一【推断，按调用点推的，没跑】，所以 agent TUI 一直在刷新时也能压。
  - 定时器到点以后，用 `tryLock` 拿终端锁，拿不到就等 250 ms 再试（`Thread.zig:837-860`），所以永远不会和 IO 线程抢锁。每一步最多看 8 个候选页、只压 1 页（`incremental_compression_max_inspected = 8`，`PageList.zig:4854`、`:4916-4987`）。还有活就 1 ms 后再走一步（`step_interval = 1`）。
  - 一遍走完以后再走一遍"验证"，验证这一遍一页都没压到才算完。中途因为查找、滚动被恢复的页，就是靠这一遍再压回去（`PageList.zig:4741-4777`）。
  - 可以用 `scrollback-compression` 关掉，默认开（`Config.zig:1414-1436`）。

### 1.2 算法和格式【事实】

- **raw LZ4 block**，是自己写的，不分配内存，没有第三方库（`compress/lz4.zig:1-37`；`compress/AGENTS.md` 说要能编到 wasm32-freestanding，不依赖 libc）。哈希表固定 16 KiB，每个哈希项存两个候选位置。许可跟整个 Ghostty，是 MIT（`LICENSE`）。按 AGENTS.md 的规矩，Sotty 可以移植。
- 压缩结果只在比原来小的时候才留（`compress/Page.zig:71-82`、`:118-141`）。暂存区借页池里的一页（`PageList.zig:4678-4728`）。
- 压缩以后，编码好的字节用普通分配器另外存一份（`alloc.dupe`）。原页的内存用 `decommit(.strict)` 还给系统：macOS 上是 `MADV_FREE_REUSABLE`，Linux 上是 `MADV_DONTNEED`，Windows 上是 `DiscardVirtualMemory`（`mem.zig:93-185`）。**虚拟地址保留着**，所以恢复时不用分配，一定成功（`compress/Page.zig:11-15`）。

### 1.3 访问时怎么解压、什么时候再压【事实】

| 访问 | 做法 | 出处 |
|---|---|---|
| 一般访问（渲染、选区、滚动进视口、格式化导出） | `node.page()` 当场恢复：`FREE_REUSE` 重新记账，解码回原地址，丢掉编码。页从此常驻，等下一次活动之后的那一遍再压 | `PageList.zig:103-108`、`:262-298`、`mem.zig:194-209` |
| 查找、快照、inspector | `pagePreservingState`：解码到一块临时内存，用完就扔，页还是压着的 | `PageList.zig:168-205`，`search/sliding_window.zig:552-581`，提交 0d015b2f |
| 修剪 | 最老的页被重用时用 `restore(.discard)`，不解码，直接清零重用；销毁时也一样 | `PageList.zig:4106`、`:5104` |
| 重排（resize） | 全部页都解压，然后重新排定压缩（注释写着 TODO：以后对视口以外的页延迟重排） | `PageList.zig:1263-1268` |
| 只读元数据（行数、列数、容量） | 读 `Page` 结构里的字段，不解压 | `PageList.zig:223-249` |

- 恢复本身**不加**活动计数（`restore` 拿不到 PageList）。所以被选区读过、恢复了的页，要等到下一次 PageList 有活动以后才会再压【事实，按代码推的】。

### 1.4 上限按未压缩大小算：确认【事实】

- 修剪的判断是 `self.page_size + PagePool.item_size > self.limits.max(.bytes)`（`PageList.zig:4044-4046`）。`page_size` 只在建页、毁页时改（`:5110-5113`），`compressPage` 不碰它（`:5007-5090`）。文档也是这么写的（`Config.zig:1380-1383`）。
- 同一批提交里（0fb89f4f），默认上限从 10 MB 提到了 50 MB（`Config.zig:1394`）。

### 1.5 Ghostty 自己给的数字（原样引用）

- `Config.zig:1424-1427`："Text-heavy terminal history generally compresses to approximately 10% to 30% of its uncompressed page memory, corresponding to a 70% to 90% reduction in physical memory for pages which are compressed."
- PR #13264（合并提交 7e02af87 的提交信息），语料是 7.3 MB 的重复 `gh --help` 输出，120x80，上限 50 MB："pages compressed 121 / raw page backing 49.56 MB / encoded storage 3.03 MB (6.11% of raw) / full compression 30.3 ms total, 12.2 ms over the 18.1 ms no-op baseline (~101 µs/page) / incremental drain … ~96 µs/page / compress and restore … ~26 µs/page to restore"。同一处还写了："its 6.11% encoded ratio is better than the 10% to 30% expected for text-heavy terminal history in general. Steady-state throughput is unchanged within noise"。
- 提交 9a4bd212 写的是："Page corpora restore 13% to 19% faster and text around twice as fast"。

## 2. Sotty 现在怎么存【事实】

- **格子 8 B**（`storage/cell.rs:29-40`）：低 24 位是内容（码点、调色板号或 RGB），24–31 位是 tag、wide、link、protected、semantic，32–47 位是样式 id，48–63 位保留。全 0 就是空格子。
- **行 8 B**：`Row { off: u32, len: u16, flags: u8 }`（`storage/page.rs:63-67`）。`len` 是"可能非空"的上界，`len` 以后的格子一定是空白（`:58-62`）。
- **页**由几个分开的分配组成，不是一整块（`page.rs:121-134`）：`cells: Box<[Cell]>`（cols × cap 格），`rows: Vec<Row>`，`free: Vec<u32>`，样式表，以及两张哈希旁表（grapheme 和超链接，键是格子在页里的偏移）。每页大约 6 万格（`PAGE_CELLS`，`pagelist.rs:11`），也就是 469 KiB；80 列时每页 750 行（`page_cap`，`:77-81`）。469 KiB 低于 sotty-alloc 的 2 MiB 门槛，所以页的内存来自系统 malloc（`docs/design/sotty-alloc.md`）。
- **记账和修剪**：页离开最后一页时，把它的 `bytes()` 记进 `history_bytes`（`split_tail`，`pagelist.rs:235-257`）。超过上限就从最老的一页开始整页丢（`prune`，`:259-271`），丢下来的页放回最多 2 页的池子（`recycle`，`:180`）。活动区始终在最后一页里（`storage/mod.rs`）。
- **重排**：`reflow_cols` 从最老的一页起逐页取出旧页（`pagelist/reflow.rs:259`、`:495`），写进新的 PageList，写完旧页就释放。
- **锁**：sotty-vt 里面不带锁，锁是 sotty-term 的 `FairMutex`。PTY 读线程每次持锁解析不超过 64 KiB（`sotty-term/src/io.rs:626`、`:656`，`sotty-vt.md` §5.1）。渲染侧持锁调 `snapshot(&mut self)`；回看历史时，视口每帧都整份重写（`terminal/snapshot.rs:59-70`）。查找是 appcore 的后台线程，每块 2000 行、每块持一次锁，`find(&self)`（`sotty-vt-search.md` §4；分支 dev/sotty-find-swift 的 `find.md` §2、§3：80×24、100,001 行扫一遍 22.6–23.9 ms，每次持锁最多 0.627 ms）。
- **会改历史行的路径**（压缩以后都要处理）：
  - `row_above_active_mut`：只改历史的最后一行（`screen.rs:199`）；
  - resize 时清提示符（`terminal/mod.rs:228-232`）；
  - 超链接回收 `drop_oldest_links`，会改最老几页的旁表（`pagelist.rs:322`，`page.rs:340`）；
  - 回收时 `for_each_page` 要读每页的 link id（`osc.rs:181`）。
- **以前的想法**：`sotty-vt.md` §9 第 12 项 (f)：历史页按 `Row.len` 紧凑存，标的是长期、未排期，难点是历史行会被原地改写。M1 试过页离开末尾就缩，e_scroll 慢了三分之一，没采用（附：M1 结果）。scrollback 压缩以前列在 P2（§7），没有试过。

## 3. 各种做法的比较（实测，80×24，上限 10 MiB，写满）

压缩率以 Sotty 页的账目 `page.bytes()` 为分母（格子、行、空闲表、样式表、旁表都算在内）。所有编码都把 grapheme、超链接旁表和样式表一起序列化进去了，样式表按每个样式 14 B 不可压的字节保守地算。B/row 是压缩后的字节数除以留下的历史行数。Ghostty 一列是 libghostty-vt 对同一份字节流的结果，它留下的行数（13.8k–14.7k）比 Sotty 少 7–11%。

| 语料 | 留下的行 | 原页 B/row | Ghostty LZ4（占它的原页） | Sotty 整页 lz4 | 紧凑行编码 | 紧凑 + lz4 | 紧凑 + zstd-1 | 只去行尾 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `ls -laG` | 15,948 | 644 | 43.4（6.3%） | 41.7（6.5%） | 65.4（10.2%） | 15.8（2.5%） | 11.7（1.8%） | 74% |
| `git log --stat` | 15,409 | 667 | 64.5（9.7%） | 67.2（10.1%） | 71.2（10.7%） | 21.7（3.3%） | 13.5（2.0%） | 75% |
| `git log -p`（带色 diff） | 15,363 | 669 | 50.7（7.4%） | 50.6（7.6%） | 38.3（5.7%） | 14.9（2.2%） | 10.8（1.6%） | 41% |
| Zig 源码（纯文本） | 15,745 | 652 | 60.6（9.1%） | 60.0（9.2%） | 37.1（5.7%） | 15.4（2.4%） | 11.3（1.7%） | 42% |
| rustc 警告（带色、带代码片段） | 15,076 | 649 | 33.6（4.9%） | 32.6（5.0%） | 43.5（6.7%） | 7.3（1.1%） | 4.8（0.7%） | 45% |
| agent 负载（memsoak 生成器，CJK、emoji、24 位色） | 14,774 | 698 | 93.6（13.2%） | 87.5（12.5%） | 104.4（15.0%） | 42.3（6.1%） | 33.7（4.8%） | 61% |
| `git log --stat`，200×50 | 5,395 | 1,883 | 66.2（4.0%） | 69.3（3.7%） | 80.9（4.3%） | 23.0（1.2%） | 13.1（0.7%） | 30% |
| agent，200×50 | 5,408 | 1,925 | 121.3（6.9%） | 112.4（5.8%） | 155.6（8.1%） | 51.6（2.7%） | 41.8（2.2%） | 37% |

每页的耗时（µs/页，80×24，3 轮的最小到最大）：

| 语料 | Ghostty 压 / 恢复 | 整页 lz4 压 / 解 | 紧凑 压 / 解 | 紧凑 + lz4 压 / 解 | 紧凑 + zstd-1 压 / 解 |
|---|---|---|---|---|---|
| ls | 96–99 / 22–40 | 83–84 / 54–55 | 79–80 / 28–29 | 101 / 35 | 113 / 44 |
| git log --stat | 132–140 / 51–53 | 116–120 / 71–75 | 78–80 / 28–29 | 104–107 / 37–38 | 120–124 / 48–50 |
| git log -p | 116–122 / 49–54 | 93–96 / 103–106 | 44–48 / 18–20 | 61–66 / 23–24 | 73–74 / 31–32 |
| 纯文本 | 129–137 / 44–51 | 111–112 / 134–137 | 44–45 / 18–19 | 61–62 / 24 | 72–74 / 32 |
| rustc | 78–82 / 30–40 | 65 / 82–89 | 52–53 / 20–21 | 62–63 / 24–25 | 74–75 / 29–30 |
| agent | 238–273 / 60–99 | 154–161 / 158–161 | 124–127 / 40–41 | 170–172 / 54 | 203–207 / 72–73 |

- 口径不同：
  - Ghostty 的"压"是 `compress(FULL)` 的总时间除以页数，包括 `madvise`；"恢复"是格式化整个屏幕时，压缩后和压缩前的时间差，包括 `FREE_REUSE` 和缺页。
  - Sotty 一侧都是纯编解码，解到一块已经在内存里的缓冲里，包括把整页 469 KiB 清零，不含缺页。
  - 两边的页大小也不同（400 KiB 对 469 KiB）。所以只能比数量级。
- 只去行尾空格子（"只去行尾"那一列）也留下 41–75%：80 列下行写得很满（`Row.len` 平均占 40–75% 的列），省得不多。宽屏下好一些（30–37%）。

下面逐个说：

**A. 整页通用压缩（Ghostty 的做法，lz4 或 zstd）**

- 压缩率【实测】：lz4 在 80 列下是 5.0–12.5%，和 Ghostty 自己的 4.9–13.2% 一致（两边的格子都是 8 B，空格子都是 0）。zstd-1 和 zstd-3 是 3.3–8.1%。
- CPU【实测】：lz4 压 65–161 µs/页，解 54–161 µs/页。zstd 压大约是 lz4 的两倍，解和 lz4 差不多。
- 对其他功能的影响：页要整页解开才能用。查找、选区用临时解码（§4.2）就不改常驻状态；重排要全部解开。
- 难度：编解码本身最省事。Sotty 的页不是一整块内存，要先把格子、行、旁表序列化，恢复时重建哈希表。
- 许可：lz4_flex 是 MIT；移植 Ghostty 的 `lz4.zig` 也行（MIT，按 AGENTS.md 要保留版权头、附许可全文、标 `Sotty:`、登记 vendored 列表）；zstd crate 是 MIT 或 Apache，里面捆的 libzstd 是 BSD 和 GPLv2 双许可，选 BSD，另外要编 C 代码。

**B. 紧凑行编码（推荐的第一步）**

- 编码：每行存长度和标志；格子的高 40 位（tag、wide、link、样式 id 这些）按游程编码；低 24 位里是码点的写 UTF-8，背景色写 3 字节；旁表另外序列化。无损，测量程序逐格校验过。
- 压缩率【实测】：5.7–15%，宽屏 4.3–8.1%。和整页 lz4 同一档：有色 diff 和纯文本上更好，`ls` 和 agent 上差 1.5 倍以内。
- CPU【实测】：压 44–127 µs/页，**解 18–41 µs/页，是整页 lz4 的 1/2 到 1/4**。
- 对其他功能的影响：
  - 文字流本身就是 UTF-8，以后查找可以不还原成格子、直接扫编码【推断】；
  - 重排读的就是"逻辑行的文字加样式游程"，以后可以直接从编码重排【推断】；
  - 第一版照样先解码再用，见 §4。
- 难度：中等，要写的是编解码器和完备的往返测试。没有依赖，也不涉及第三方代码的许可。
- 这就是 §9 第 12 项 (f) 想要的那种紧凑存法，只是只对冷页做。冷页基本不会被改写（§2 列的几处都能处理），所以绕开了当初"历史行会被原地改写"那个难点。

**C. 紧凑行编码再串一个通用压缩**

- 压缩率【实测】：加 lz4 后 1.1–6.1%（宽屏 1.2–2.7%），加 zstd-1 后 0.7–4.8%。比 Ghostty 现在的做法再小 2–5 倍。
- CPU【实测】：比 B 多压 10–45 µs/页、多解 5–30 µs/页，解码仍然不比整页 lz4 慢。
- 许可：lz4_flex 是 MIT，纯 Rust。zstd 多省 20–30%，但要编 C、更慢，不值得。
- 建议在 B 合进去、测过真实会话以后，作为一个开关再加。

**D. 交给 macOS 的内存压缩器**

- 【实测】一个 C 小程序：
  - 用 mmap 分配 64 MiB，写成类似终端页的内容。系统在内存压力 warn 时把它压缩了（`task_vm_info.compressed` 到了 45.8–64.8 MiB，resident 只剩 0.8–1.4 MiB），**phys_footprint 一直是 65.2 MiB**。7 次里有 5 次被压缩，5 次都是这样。
  - `MADV_PAGEOUT` 在用户态返回 `ENOTSUP`（errno 45），程序没法主动让系统压缩。
  - 对照：`MADV_FREE_REUSABLE` 让 footprint 当场降到 1.2 MiB，`FREE_REUSE` 以后回到 65.2 MiB。
- 结论：系统压缩器只在有内存压力时才动，省的是整机的物理内存，不降 Sotty 的 footprint，也就是活动监视器里的"内存"和 memsoak 判定用的那个数。用 lz4 每 16 KiB 一块压，可以粗略代替系统按 VM 页压的效果：10–21%【推断，系统实际用的是 WKdm 和 LZ4 的混合，没测】。
- "把冷页 `madvise` 掉"本身就是丢内容，必须先在别处留一份，所以它不是独立的方案，而是 A、B、C 都要配的"还内存"那一步（§4.3）。

**E. 只去掉行尾空格子，或者只存文字和样式的游程**

- "只去行尾"在上表里只省到 41–75%，不值得单做。"文字加样式游程"就是 B。

## 4. 放到 Sotty 上要碰哪些地方

### 4.1 调度（sotty-core、sotty-term）

- `TerminalCore` 加两个带默认实现的方法：`compression_activity(&self) -> u64` 和 `compress_step(&mut self) -> Pending | Complete | Unsupported`。alacritty 后端和 FakeCore 返回 Unsupported。不经过 sotty.h，不动 ABI。
- 谁来调【推断】：PTY 读线程最合适。它每个 tab 一个，本来就在 poll 里按 `tick` 管定时器（`io.rs` 头注释）。规则照 Ghostty：
  - 活动计数变了，就把 250 ms 重新计时；
  - 到点以后 `try_lock_unfair`，拿到锁才走一步，一步一页；
  - 还有活就 1 ms 后再走，PTY 一有输入就让路。
- 一步持锁 44–207 µs（§3），离 5 ms 的预算很远。
- "活动"只算 PageList 的结构变化：换页、修剪、resize、视口移动。活动区原地重画不算，不然 agent TUI 永远不空闲。

### 4.2 sotty-vt 里面

- `Page` 拆成常驻和压缩两种状态：
  - 常驻：`cells`、旁表和样式表；
  - 压缩：一段 `Vec<u8>`；
  - 两种状态都留着 `rows: Vec<Row>`（8 B/行），所以提示符跳转、`search_space`、`len` 和标志这些只读元数据都不用解码。代价是每行多 8 B，相当于 B 的 8–20%，以后可以再挤。
  - 格子只能从常驻状态拿到，读格子的地方漏了处理，编译就过不去。
- 压哪些页：最后一页（活动区）不压；它前面那一页也不压，因为 `row_above_active_mut` 会改它；视口碰到的页不压。游标用页的序号记，不存指针，每一步都能接着走（照 Ghostty `PageList.zig:4741-4777` 的思路）。
- 访问：
  - `snapshot(&mut)`、`scroll_viewport(&mut)`、`select(&mut)`：先把要用的页恢复成常驻，再照旧读；
  - `find(&self)`、`selection_text(&self)`：解到临时缓冲（相当于 Ghostty 的 `pagePreservingState`），签名不用改，扫完页还是压着的。按 find.md 的数字，每块 2000 行跨 3 页左右，多出 0.05–0.12 ms【推断】，每次持锁仍然在 1 ms 以内。
- 修剪：压着的页直接丢，不解码，也不进池子（池子要的是常驻页）。
- 超链接回收：`drop_oldest_links` 碰到压着的页，先恢复再改再压（回收本来就稀少，至少 4096 项才回收一次）。`for_each_page` 读 link id 时用临时解码，或者每页另存一份常驻的 id 集合。
- 重排：`reflow_cols` 本来就是逐页取出旧页，取出时先解码就行。按 10 MiB、80 列 21 页算，紧凑编码多 0.4–0.9 ms，整页 lz4 多 1.1–3.4 ms【推断，用 §3 的每页耗时乘页数】。sotty-vt-reflow.md §6.2.1 里 400×120 一次重排是 0.14–0.96 ms、目标 ≤2 ms，所以**解码速度直接决定 resize 能不能保住目标**，这是推荐 B 而不推荐 A 的主要原因。重排完新页都是常驻的，等空闲以后再压回去。峰值内存等于未压缩的大小，和现在一样。
- 账目：`history_bytes` 照旧按未压缩的大小算，也就是逻辑上限，和 Ghostty 一致。理由是重排时会全部解开，按逻辑大小限住，才能限住 resize 时的峰值。`MemoryStats` 加压缩页数和编码字节数，L1 的测试照样能判。

### 4.3 内存还给系统（sotty-alloc，或者 sotty-vt 页内存的来源）

- Sotty 的页是 469 KiB 的 malloc 块。压缩以后直接 `free`，按 memsoak §4.2 的观察，xzone 会把它留在 footprint 里 5–90 秒【事实是那份文档的实测，用在这里是推断】，压缩省下的那部分 footprint 就要晚一会儿才看得到。两种做法：
  1. **sotty-alloc 提供一个安全的 `PageBuf` 类型**，里面用 mmap，压缩时 `MADV_FREE_REUSABLE`，恢复时 `FREE_REUSE`。这就是 Ghostty 的做法；§3 D 里实测 footprint 当场就降。unsafe 都放在 sotty-alloc 里，sotty-vt 仍然不写 unsafe。
  2. **把 sotty-alloc 的 mmap 门槛降到 469 KiB 以下**，`free` 就当场 `munmap`。这样同时去掉了 memsoak §4.2 里重排留下的那一块，也就是 footprint 是内核账目 2–2.6 倍的主要来源。代价是每次新建页都要 mmap 和缺页，影响全 app 所有这个大小的分配【待验证：e_scroll 的吞吐、page_alloc_bench】。
- 不做这一步，压缩只能降内核账目，footprint 降得晚、降得不全【推断】。

### 4.4 测试

- 编解码的往返性质测试：随机内容，包括宽字符、grapheme、超链接、BgRgb、受保护的格子、语义区。
- 压缩以后的查找、选区、快照、重排结果，要和不压缩时逐格相同。差分测试里加一档"每次 advance 以后全部压缩"。
- memsoak 的 L1 加压缩后的账目，L2 再跑一轮 A、B、C 看 footprint。
- 变异检查，至少包括：漏掉恢复；压了视口里的页；修剪压着的页时去解码。

## 5. 测量方法和条件

- 测量程序（一次性的，没有进仓库）：
  - Sotty 一侧：sotty-vt 和 sotty-core 的拷贝，只加了一个导出历史页的 `dump_history`，外加测量程序（依赖 lz4_flex 0.11.6、zstd 0.13.3）；
  - Ghostty 一侧：一个 C 程序，链接 `experiments/.tools/ghostty-vt-out` 里的 libghostty-vt.a，调 `ghostty_terminal_compress(FULL)` 和 `GHOSTTY_TERMINAL_DATA_MEMORY_USAGE`；
  - §3 D 的实验是另一个 C 程序。
  - 编译和计时都拿 `scripts/check/take_lock.sh` 的锁，`CARGO_BUILD_JOBS=4`。
- 语料：
  - 用 ghostty 仓库生成：`git log --stat --color=always -n 6000`（5.8 MB）、`git log -p --color=always -n 600`（6.4 MB）、`cat src/terminal/*.zig src/renderer/*.zig`（4.0 MB）；
  - `CLICOLOR_FORCE=1 ls -laG` 扫了 9 个系统目录（0.4 MB，重复喂到写满）；
  - rustc 对一个生成出来、有 1500 个函数的文件报的带色警告（0.8 MB）；
  - memsoak 的 agent 生成器，种子 42，每秒 10 帧，每帧都带静态内容，平均 1500 B，喂 60 MB。
  - `\n` 一律换成 `\r\n`，相当于 tty 的 onlcr。
- 计时：每页取 5 次里的最小值，再对所有页求和、除以页数。跑 3 轮，拿的是 `SOTTY_LOCK_ALL`。三轮在 14:28:30–14:28:43 这一个 13 秒的窗口里连着跑完，loadavg 5.53 / 9.95 / 11.09，内存压力 2（warn），机器上还有别的会话。压缩率三轮完全一样（确定性的）；耗时三轮的差在上表的范围里。负载高、三轮又挤在一个窗口里，绝对耗时只能当数量级用，各方法之间的相对大小可以当结论。
- 没测的：
  - 真实的 Claude Code、Codex 录制（按规矩不读）；
  - 在 Sotty 里接上以后的 footprint；
  - 方案 §4.3-2 对吞吐的影响；
  - 直接在编码上查找和重排。

## 6. 定下来的顺序（10-26）

1. 只改行数时的 rebuild 只重建尾部几页（原型量到 50 MiB 下最多 6–14 ms，和压缩无关，先修）。
2. 页内存不经过 malloc：sotty-alloc 提供 mmap 的 `PageBuf`，压缩和释放时当场还给系统（§4.3 的 1；§9 实测这是压缩能不能降 footprint 的前提）。
3. sotty-vt 实现紧凑行编码和冷页压缩，上限按未压缩大小算；reflow 逐页取出时再解开。
4. sotty-core 加 `compression_activity` 和 `compress_step`，由 sotty-term 的 PTY 线程调度。
5. 窗口 resize 时只同步重排活动 tab，后台 tab 切过去时或空闲时再补（现在是所有 tab 同步重排）。
6. 量 50 MiB 写满后的 resize 耗时、峰值和 footprint，再把默认上限从 10 MiB 改成每个 pane 50 MiB。

## 7. 设计方向：冷热分区、增量压缩、增量 resize（10-26 定方向，待原型验证）

> **10-26 用户定：不做本节（冷热分区、增量 resize），收益不高。按 §6 的简单方案做，每个 pane 上限 50 MiB。本节和 §8 留作记录。**

目标：上限提到 50 MiB 以后，resize 和压缩的耗时都不跟着 scrollback 变大。本节全是设计，没有标【实测】的都是推断，§8 的原型负责验证。

### 7.1 结构

- **热区**：活动区加上最近 H 页（暂定 2–4 页，80 列下约 1,500–3,000 行），照现在的 Page 格式存。现有的 reflow 只对热区做。
- **冷区**：按块存逻辑行。一条逻辑行就是连续软换行的物理行拼起来的那一行，和列宽无关。每块约 256 条逻辑行，块体用 §3 B 的紧凑编码，以后可以再串 lz4（§3 C）。
- **块头**不压缩，内容是：
  - 每条逻辑行的格宽：u16，超出范围另记；
  - 行标志：提示符、语义区起点这些现在放在 `Row.flags` 里的；
  - 块内行偏移表：解一条逻辑行，不用解整块；
  - 一个"需要精算"位：块里有宽字符时置上，原因见 7.3。
- **行数索引**：每块缓存"在当前列宽下折成几行"，块与块之间做累加（树状数组）。物理行号和"第几块、第几条逻辑行、第几段折行"之间互查，都是 O(log 块数)。这一条借自变高度的虚拟列表：每一项的高度不同，靠累加高度定位。

### 7.2 增量压缩

- 一步只做一件事：热区最老的一页离开热区时，把它的行拼成逻辑行，编码以后追加到冷区的最后一块，再把这页释放（还内存的方法见 §4.3）。调度同 §4.1：空闲 250 ms 以后开始，一步一页，PTY 有输入就让路。
- 跨页的逻辑行：热区最老那页的第一行，可能是前一页最后一条逻辑行的续行。所以冷区的最后一条逻辑行要能"没封口"，后面接着往上追加。
- 解压只解要用的部分：视口、选区、查找都按块内偏移表，只解需要的那几条逻辑行，解进临时缓冲，按当前列宽现折。
- 解好的块放进一个小的 LRU 缓存，顺着滚动方向多预取一块，也就是虚拟列表的 overscan。

### 7.3 增量 resize

- resize 只重排热区。【推断】耗时和 scrollback 的大小无关，由 §8 验证。
- 冷区的块体不动，只把每块的行数作废：
  - 先按块头的格宽估计：每条逻辑行折成 ceil(格宽 / 列数) 行，最少 1 行，不用解码；
  - 置了"需要精算"位的块，在空闲时或者滚到附近时解码精算，再修正累加值。精算是因为宽字符落在行尾时要提前换行，行数会比估计的多。
- 视口锚点：【事实】sotty-vt 已经用 `viewport_pin` 记视口（`terminal/screen.rs:109`），resize 时跟着 reflow 一起换算（`terminal/mod.rs:834`）。冷区里，锚点改成"逻辑行 id 加第几段折行"。resize 以后视口停在哪，从锚点直接算出来，不需要上面的总行数是准的。这一条借自虚拟列表的 scroll anchoring。
- 代价：resize 以后，滚动条的位置可能短暂不准，修正时会小跳一下【要用户定能不能接受】。视口和热区里的内容始终逐格准确。

### 7.4 和其他功能的接口

- 冷区里的选区、查找结果、提示符跳转、超链接，都用"逻辑行 id 加格偏移"来记，列宽变了也不失效。
- 修剪：按块整块丢。上限按逻辑大小算，也就是按未压缩的格子数折算，逐块记账。
- 会改历史行的路径（§2）里，`row_above_active_mut` 和 resize 时清提示符都只碰热区。超链接回收碰到冷块时，先解码、改完再编码；这种情况本来就少。

### 7.5 坑

- 现折必须和现在的 reflow 逐格一致，要特别看这几处：
  - 宽字符落在行尾时，要换到下一行，原位置留 spacer；
  - grapheme；
  - 软换行标志；
  - 行尾的空白保留不保留；
  - 提示符清除。
  要拿原型和 difftest 对拍。
- 估计的行数和精算的行数不一样时，总行数和滚动条会跳。
- 块头的格宽要在编码时就算准：宽字符算 2 格，零宽的组合字符算 0 格。

### 7.6 原型要验的四件事（结果见 §8）

1. 50 MiB 下的 resize：现在整体 reflow 一次的耗时，对比"只重排热区，加上冷区按块头重算行数"的耗时。
2. 现折和 reflow 一致：同一份内容，让现在的 sotty-vt 在宽度 W1 下写满，再 resize 到 W2；另一边把冷区的逻辑行按 W2 现折。两边逐格比。
3. 滚动时每帧的开销：从冷区解出一屏（24 行、50 行），再现折。
4. 块头估计行数：算得多快，有多少块估错、错多少。

## 8. 原型结果（10-26）

三轮 release，拿 SOTTY_LOCK_ALL，轮间隔 2 分钟，loadavg 3.3–10.7，内存压力 warn。绝对数只当量级用。逐格校验的原始输出抽查过（不一致的行 0、编码不一致 0）。

| 要验的 | 结果【实测】 |
|---|---|
| 1. 50 MiB 下 resize | 现在整体 reflow 一次 2.0–12.8 ms（agent 80×24 最慢），10→50 MiB 线性，超出 ≤2 ms 的目标；只重排热区（H=2/4 页）加块头估计是 0.1–0.8 ms，和 scrollback 大小无关。另外发现：只改行数时 `rebuild` 那条路也是 O(scrollback)，50 MiB 下最大 6–14 ms |
| 2. 现折和 reflow 一致 | 7 种语料 × 8 个列宽对，52.9 万条逻辑行，0 不一致。前提是每条逻辑行多记一位"源行以 spacer head 结尾"。连续两次 resize 时，现在的 reflow 有路径依赖（edge 语料里有 11 条提示符标记不同、2 处两行合成一行），现折没有 |
| 3. 滚动每帧 | 50 行一屏：块已经解好时 ≤3 µs，只解需要的几条 ≤8.2 µs，解整块 ≤52 µs（中位数）；p99 最坏 0.8 ms |
| 4. 块头估计 | 50 MiB 算一遍 14–41 µs；没置"需要精算"位的块从来不错，估错的每行只少 1 行；置位的块：ls、rustc 0%，gitlog 14–23%，diff 36–74%，agent、CJK 98–100% |

结论：方向成立。剩下两个问题：
1. 精算的粒度：agent、CJK 内容每块都置位，全部精算一遍要 11–18 ms，和整体 reflow 一样贵。改进办法【推断，没测】：这一位改成按行记，或者在块头里记宽字符的位置，这样只看块头就能精算，不用解码。做不到的话，只能在空闲时增量精算，这期间滚动条的总行数会偏少（agent 每块最多 3 行）。
2. 冷区最后一条没封口的行：resize 时先拉回热区再重排，或者转冷区时只搬已经封口的行。还没做原型。

## 9. 简单方案和 Ghostty：50 MiB 写满后 resize 一次（10-26 第二轮，实测）

条件：release，3 轮，每轮每个配置 3 个进程取中位数，表里是三轮的最小到最大；loadavg 4.4–11.4，内存压力 warn，绝对数只当量级。内存是 phys_footprint 减去进程基线（MiB）。流程：写满 50 MiB → 全部压缩 → 改列数（80×24 → 100 列，200×50 → 120 列）→ 再全部压缩。Ghostty 用 libghostty-vt 的 `ghostty_terminal_compress(FULL)` 和 `ghostty_terminal_resize`；Sotty 是在 sotty-vt 拷贝里给 `Page` 加的压缩和解开，只编码格子数组，格子的内存用 `MADV_FREE_REUSABLE` 还（模拟 §4.3 的 1）。

| 语料 / 尺寸 | resize ms：Sotty / Ghostty | 压缩后 fp：Sotty / Ghostty | resize 峰值 fp：Sotty / Ghostty | 再压缩后 fp：Sotty / Ghostty |
|---|---|---|---|---|
| gitlog 80→100 | 7.6–8.4 / 11.6–13.2 | 14.9 / 7.2 | 64.4–64.5 / 67.8 | 16.9–17.1 / 9.6–10.4 |
| agent 80→100 | 20.1–21.6 / 28.0–29.3 | 17.6–17.8 / 8.1–8.2 | 65.8–70.3 / 66.0–66.1 | 19.3–23.9 / 8.5–8.9 |
| gitlog 200→120 | 4.6–7.0 / 7.0–7.8 | 11.6 / 3.5 | 61.4–63.3 / 33.9–34.0 | 37.6–39.5 / 5.1 |
| agent 200→120 | 10.3–10.9 / 24.3–30.6 | 11.5–11.6 / 4.5 | 60.5–60.6 / 43.5 | 29.3–29.4 / 8.3–8.4 |

- 【实测】Ghostty 在 resize 时内存会激增：压缩后 3.5–8.2 MiB，resize 一次峰值到 34–68 MiB（8–10 倍），之后一直保持到下一次压缩。往宽改时超过上限：resident 57.9–61.3 MiB，峰值最多 67.8 MiB。压着做 resize 比不压缩多花约 2–11 ms。
- 【推断】Ghostty 的 app 空闲 250 ms 后才开始逐页压，一步一页、1 ms 一步，所以 resize 后至少要 250 ms 加约 0.1 s 才降回去；拖窗口的整个过程里一直是解压状态。
- 【实测】简单方案一次 resize 4.6–21.6 ms，比 Ghostty 快 1.0–3.0 倍，其中解开 1.2–8.2 ms。峰值和 Ghostty 同一档（60–70 MiB）；往宽改时不超上限（resize 后账目 51.2–51.8 MiB）。
- 【实测】agent 80 列一次 resize 20–22 ms，不压缩也要 13–18 ms：50 MiB 写满的 pane 拖窗口时会掉帧，和压不压缩无关。§6 第 5 步只管后台 tab，看得见的 pane 要等第 6 步在真窗口里量。
- 【实测】还内存的方式决定压缩有没有用：格子数组直接 free，压缩后 footprint 一点不降（58.8–61.1 MiB，比写满时还高）；madvise 降到 11.5–17.8 MiB，但 reflow 释放的旧页仍被 malloc 留着，再压缩后还有 17–40 MiB（Ghostty 5–10）。【推断】页内存要不经过 malloc（§6 第 2 步）才能到 Ghostty 的水平。
- 【实测】无损：gitlog、agent、边界语料 × 80×24、200×50 共 6 组，压缩再解开、再 resize，和没压缩过的终端逐行比，0 行不同；故意在解开时去掉一个样式位，比较能查出来。
- 【推断，计算】N 个写满的 pane 一起 resize，峰值约是 N × 60–70 MiB（4 个约 240–280 MiB，9 个约 540–630 MiB）。削峰的办法：resize 完一个 pane 当场压回去再做下一个，每个 pane 多花 2.5–13 ms；后台 tab 不同步重排以后，拖窗口时只有看得见的 pane 会解开。
- 对照：已经不做的冷热分区原型，resize 前后 footprint 只变 0–0.06 MiB，耗时 0.11–0.71 ms【实测】。

没测：Sotty 页内存走 mmap 以后的 footprint；Ghostty 增量压缩在 resize 后多久降回去；多个 pane 实测；改行数的 resize 和 alt screen；真实的 agent 录制。
