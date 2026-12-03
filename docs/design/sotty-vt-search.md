# 滚动缓冲搜索：内核部分（S1）

状态：内核部分已实现（`crates/sotty-vt/src/terminal/search.rs`，接口在 `crates/sotty-core/src/search.rs`）。appcore 的高亮和跳转、Swift 查找栏还没做。依据 `docs/design/direction.md` 的 S1：sotty-vt 在 grid 加 scrollback 里找文本（锁内调，返回匹配位置）；appcore 管高亮和跳转；Swift 用原生查找栏。

标注：【事实】查过代码或测过；【推断】没验证。

## 0. 已定（orchestrator，2026-10-23）

1. trait 形状照 §2；sotty-core 另加 `Viewport.top`、`ViewportScroll::Reveal(u64)`、`SelectOp::Span`。
2. v1 不做正则，只做字面量加大小写开关。
3. 匹配只在簇的边界开始和结束。
4. 每次调用最多 256 个匹配，appcore 总数上限 1000。每次持锁 ≤5 ms，照 §4 的实测定。
5. 关掉查找栏时，把当前匹配设成选区（macOS 的习惯，关了能直接 ⌘C）。
6. winit 版退休（sotty-app、sotty-platform、sotty-settings-ui 删掉），查找栏只做 Swift 原生的一套，appcore 不为 Drawn 画查找 UI。alacritty 后端还在，用默认实现（不支持搜索）。

写代码时相对方案改了三处，orchestrator 都同意了：

- `search_space` 多一个 `&SearchQuery` 参数，`active_top` 改名 `live_from`。"哪些匹配还可能被新输出改到"和查询串的长度有关：活动区一变，起点在历史里、跨进活动区的匹配也会变，要往回退几行取决于查询串够得着几行（§5）。
- 匹配可以重叠（"aaa" 里有两处 "aa"），和 Ghostty 一样。不重叠的话，一处匹配算不算要看它前面整条逻辑行上的匹配怎么排，分块扫就得从逻辑行的开头扫起，压缩过的 JSON 这种几万行的长行每块都要从头扫。
- 每次调用的工作量由内核按预算限住，不再由调用方按"每块 2000 行"切。实测每块 2000 行时，ASCII 最多 2.3 ms，每格都是多码点的簇时最多 77 ms（§4）：同样的行数，内容不同，耗时差 30 多倍（77 / 2.3），调用方估不准。预算到了就扫完当前行、返回 `next`，和匹配数上限走同一个出口，接口不用改。查询串超过 4096 个码点（Unicode scalar，折过大小写以后数）时什么都不匹配，因为往后多读的行数和 KMP 表都正比于它；先按字节数和边折边数拒绝，粘贴进来几 MB 的文字也不会在持锁时整个折一遍。

## 1. 参照：Ghostty 怎么做

【事实，子 agent 报，抽查了 3 处】`src/terminal/search/`（@765ea37a）：

- 只有字面量，按 UTF-8 字节匹配，大小写不敏感只管 ASCII（`std.ascii.indexOfIgnoreCase`，sliding_window.zig:196），没有开关，没有正则。
- 抽文本时软换行不加 `\n`，所以能跨行匹配；跳过宽字符的 spacer；行尾空白去掉。grapheme 的多个码点映射到同一格，可能只匹配到簇的一部分。
- 单独一个搜索线程，持锁只拷数据，每次大约一页，24 ms 刷新一次（Thread.zig:43）。
- 尺寸一变，整个搜索重来（screen.zig:212 `resetIfDimensionsChanged`）。修剪掉的页惰性删掉。历史行当作不可变，有新输出只重搜活动区。

Sotty 取的：软换行可以跨行匹配、历史行不重搜、尺寸变了就重来、匹配可以重叠。不取的：单独拷数据（我们的公平锁可以分块持锁，不用拷）、匹配到簇的一部分。

## 2. 接口

appcore 拿到的是 `Arc<FairMutex<Box<dyn TerminalCore>>>`（pane.rs:20），所以搜索是 trait 方法，带默认实现：alacritty 后端和 FakeCore 返回"不支持"，查找栏这时不显示。

内核**不存搜索状态**，每次调用都是无状态的分块扫描。结果、当前项、增量重搜都归 appcore。

```rust
pub struct GridPos { pub row: u64, pub col: u16 }          // 稳定行号 + 列
pub struct SearchMatch { pub start: GridPos, pub end: GridPos } // 两端都包含
#[non_exhaustive]
pub struct SearchQuery<'a> { pub text: &'a str, pub case_sensitive: bool }
pub struct SearchSpace { pub layout: u64, pub first: u64, pub live_from: u64, pub end: u64 }
pub enum FindOutcome { Done { next: Option<u64> }, Stale }

trait TerminalCore {
    fn search_space(&self, query: &SearchQuery) -> Option<SearchSpace> { None }
    fn find(&self, query: &SearchQuery, layout: u64, rows: Range<u64>,
            max_matches: usize, out: &mut Vec<SearchMatch>) -> FindOutcome { FindOutcome::Done { next: None } }
}
```

- **按起点所在的行划分**：只报告起点在 `rows` 里的匹配，为了读完跨软换行的匹配会往后多读几行。相邻的块不会重复报，也不会漏报；怎么分块结果都一样（性质测试 `chunked_find_equals_one_pass`）。从新往旧还是从视口往外扫，由 appcore 定。
- 往后多读的行数有上限：软换行的行每行至少出 `cols / 2` 个字符，`m` 个字符的查询最多跨 `m / (cols / 2) + 1` 行（`span_rows`）。所以几万行的长折行不会让一块的工作量失控，也不需要"逻辑行最多读多少行"的上限。
- **每次调用的上限**：报满 `max_matches` 个匹配，或者工作量到了预算（§4），扫完当前这一行就停，返回 `next = 下一行`。所以调用方可以直接把整个范围传进来，跟着 `next` 接着调，最多多报一行里的匹配（一行最多 `cols` 个）。
- `layout` 和当前的不一样时返回 `Stale`，什么都不做。
- 正则以后加进 `SearchQuery`（所以标 `non_exhaustive`），不用改方法签名。

## 3. 匹配规则

- **字面量**，加一个大小写开关。不区分大小写时，两边逐个字符用 `char::to_lowercase`（ASCII 走快路径），不是完整的 case folding：`ß` 不等于 `ss`。不做 Unicode 归一化（NFC 和 NFD 当成不同的串），也不做全角半角合一。
- **只在簇的边界开始和结束**：一格是一个簇（首码点加 grapheme 表里的其余码点），匹配不会切开 emoji ZWJ 序列，也不会切开带组合符的字符。这一条和 Ghostty 不同。
- **宽字符**算一个簇，起点记在左半格，落在宽字符上的终点记在右半格。spacer（右半格、行尾的 spacer head）不出字符。
- **软换行**：前后两行接起来，中间不加任何东西。**硬换行**：不跨，查询里的 `\n` 不会匹配到任何东西。
- **空白**：没写过的格子和写过的空格都算空格；硬换行的行尾空白不出字符（不然搜空格会匹配到满屏的空白），软换行的行尾空白照出。
- 空查询不报匹配。
- 算法是 KMP，查询串多长都是线性的。

**正则的代价**（v1 不做）：

- 依赖：【事实】`regex` 1.13 已经在 app 的依赖树里（经 env_logger → env_filter），许可 MIT/Apache，加给 sotty-vt 不多出新的第三方代码，但 sotty-vt 的编译时间要加上 regex。
- 实现：现在是逐格出字符的流式 KMP，加正则要改成按块拼 `String` 加"字节偏移 → 格"的表，`span_rows` 那样的跨行上限也没有了（`.*` 能吃掉整条逻辑行）。
- 风险：【推断，据 regex crate 的文档，没查】regex crate 保证线性时间，但 `.*` 这类模式会让整条长逻辑行都是匹配，高亮整片铺满；用户每输入一个字符都要重新编译。

## 4. 锁和每次调用的上限

- 在锁内调用，内核不拷数据，也不起线程，每次调用只分配查询串大小的 KMP 表和环形缓冲，加上往 `out` 里追加。每次调用的工作量由 `rows` 的长度和 `max_matches` 限定，不按时间限定，结果确定，测试能复现。
- 目标：每次持锁不超过 5 ms。内核按工作量预算停（`FIND_BUDGET` = 100 万单位：普通格子算 1，非 ASCII 码点加 6，多码点的簇再加 30），权重来自下面第一轮的实测：ASCII 格子约 1.4 ns，宽字符（非 ASCII，要查大小写表）约 12 ns 一个，多码点的簇约 60 ns 一格。【推断】簇慢在 grapheme 旁表的哈希查找，表项多了以后每次都是 cache miss。
- 【实测】`examples/search_bench.rs`，release，95bab8a7 的代码（二进制 shasum 99a243dd），Mac17,2（Apple M5，10 核，其中 4 个性能核），从 bash 直接起，没有设 QoS。300x50，scrollback 20000 行，每个负载把整个屏幕扫完。持旧锁（scratchpad 里的 `take_lock.sh`）`SOTTY_LOCK_ALL`，1、2 号槽都占；等 1 分钟 loadavg 低于 8 才开始，开始时 loadavg 5.13 / 6.61 / 8.90；跑 3 遍。每次调用的耗时（三遍里的最小到最大）：

| 负载 | p50 | p99 | max |
|---|---|---|---|
| ASCII 日志（行尾补空格），"error" 不分大小写 | 1.30–1.60 ms | 1.41–2.21 ms | 1.45–2.48 ms |
| ASCII 日志，"items/1" 分大小写，每次最多 256 个匹配 | 103–107 µs | 1.36–1.38 ms | 1.40–1.50 ms |
| 每格多码点簇，每格都匹配，不限匹配数 | 1.54–1.62 ms | 1.88–2.00 ms | 1.98–2.21 ms |
| 每格多码点簇，没有匹配 | 1.33–1.38 ms | 1.56–4.33 ms | 1.63–4.73 ms |
| 每格宽字符，每格都匹配，不限匹配数 | 1.18–1.41 ms | 1.59–1.78 ms | 1.61–1.81 ms |
| 每格多码点簇，每次最多 256 个匹配（实际用法） | 18 µs | 28–29 µs | 0.16–0.20 ms |
| 一条折成 20000 行的长行 | 31–33 µs | 36–39 µs | 0.17–0.20 ms |

  "error" 那组每遍只调 30 次，它的 p99 就是 max。

  门槛"每次调用 ≤5 ms"按 p99 判断：最大 4.33 ms，通过；max 最大 4.73 ms。复查员 ac7 在 loadavg 5.42 下另外跑了 3 遍：p99 最大 2.53 ms，max 最大 4.57 ms（复查员报）。同一个负载只有一遍出现 4 ms 级的值，【推断】是调度造成的。之前在 loadavg 9.5–11 时跑的三遍（不合测量条件），p50 在 1.4–2.3 ms，但 p99 到过 15 ms、max 到过 35 ms：机器忙的时候，持锁的线程被抢占，锁也就一直拿着。appcore 让搜索线程跑在哪个 QoS 上，会直接影响持锁的时间：【推断】utility 级的线程会落到能效核上，持锁时间变长。
- 对照，第一轮（调用方每块 2000 行，没有预算，loadavg 7–13）：ASCII max 2.3 ms，宽字符 max 4.5 ms，每格多码点簇 max 77 ms。同样的行数，耗时能差 30 多倍，所以改成内核按工作量限。

- appcore 在两块之间放锁，不在主线程上搜。放在哪个线程，由 sotty-d9 定。

## 5. 位置什么时候失效

【事实】稳定行号 = `pruned` + 下标（pagelist.rs:42）。修剪和 ED 3 只增加 `pruned`，留下来的行编号不变。reflow 会重建 pagelist，新的 `pruned` 从旧的 `first_stable` 接着算（pagelist.rs:637），但后面的行重新编号。

| 事件 | 内核做什么 | appcore 做什么 |
|---|---|---|
| resize（行数或列数变了） | `layout` 加一 | 收到 `Stale` 以后整个重搜（Ghostty 也这样） |
| 切换主屏和 alt screen、RIS | `layout` 加一（两个屏的编号各算各的，RIS 从 0 重新编号） | 同上 |
| 修剪、ED 3、⌘K | 不动 | 扔掉起点 `< first` 的匹配 |
| 新输出 | 不动 | 扔掉起点 `>=` 上次 `live_from` 的匹配，从上次的 `live_from` 重搜到 `end` |

`live_from` 是活动区第一行，再往回退到"能跨进活动区的匹配"最早的起点：上面连着的软换行行，最多退 `span_rows` 行。

【事实，查过代码】历史行里会被新输出改到的只有最后一行：它软换行到活动区时，行尾的 spacer head 会被清成空格（`clear_spacer_head_above`、`split_wrapped_wide`，经 `row_above_mut(0)`）。改到那一格的匹配要么伸进了活动区，要么整行都在匹配里、起点比伸进活动区的还晚，都落在 `live_from` 之后，不用另外处理。其余改格子的路径都只动活动区；resize 里清提示符（`clear_prompt_for_redraw`）会动历史行，但 resize 本来就让 `layout` 加一。

【事实，测过】性质测试 `incremental_rescan_from_live_from_equals_full_rescan`：随机输出（含 ED、EL、ECH、DCH、ICH、IL、DL、DECSTBM、SU、SD、RI、ED 3、DECAWM、IRM、宽字符、组合符），每步按上面的规则增量重搜，结果和整个重搜的一样。随机测试碰不到的两种边界（短查询串在宽行上跨进活动区、长查询串跨几行进活动区），由 `live_from_covers_matches_reaching_into_the_screen` 覆盖。变异检查：去掉往回退、少退一行、`span_rows` 少算一行、`span_rows` 按 `cols` 而不是 `cols / 2` 算（复查员 ac7 发现原来的测试抓不到，补了宽字符的查询串和探针 `wide_rows_bound_the_span`），都有测试失败。

【推断】只改行数、不改列数的 resize 不会重新编号，以后可以不让 `layout` 加一。v1 先保守处理，每次 resize 都加一。

## 6. 交给 appcore（sotty-d9）和 Swift 的

sotty-core 另外的三处改动：

1. `Viewport.top: u64`：视口第一行的稳定行号。appcore 用它把匹配换成视口坐标（`ViewPoint`），交给渲染器画高亮。高亮怎么画（sotty-render.md:360 里留着、还没实现的动态浮层段），由 appcore 和渲染的负责人定。不支持搜索的内核填 0。
2. `ViewportScroll::Reveal(u64)`：那一行已经在视口里就不动。否则，历史里的行滚到视口中间（到顶就停在顶上）；活动区里的行（不管在上半截还是下半截）回到底部，跟着新输出走。alt screen 上不动（alt screen 没有 scrollback）。
3. `SelectOp::Span { start, end, layout }`：按稳定坐标设一个按字选的选区，关掉查找栏时把当前匹配设成选区用。`layout` 不是当前的、或者行已经修剪掉时什么都不做。

appcore 存的东西：`layout`、上次的 `live_from`、匹配列表（按位置排序）、当前项、扫到哪里了。给 Swift 查找栏的：匹配总数（还在扫时显示"至少 N"，到上限时显示 "1,000+"）、当前是第几个、是否还在搜。Swift 发给 appcore 的：查询串、大小写开关、上一个、下一个、关闭。上一个、下一个到头时循环。查询串超过 4096 个码点（Unicode scalar）时内核什么都不匹配，查找栏要提示查询串太长，不能只显示没有匹配。码点数按折过大小写以后算（不区分大小写时 `'İ'` 算 2 个）。Swift 的 `String.count` 数的是字素簇，不能拿来数；Swift 不自己数，由 sotty-core 或 appcore 提供一个"查询串是否太长"的函数，接 S1 的 appcore 部分时再做。

【待处理，留给 appcore 和 Swift】只含空白的查询串（比如两个空格）能匹配到行中间的空白，但用 `SelectOp::Span` 把它设成选区以后，`selection_text` 返回空串：`selection_text` 会去掉选区最后一行末尾的空白（`trim_end`），只有空白的一段就整个没了。关查找栏时要不要把这种匹配设成选区、复制出来是什么，由那一步定。

## 7. 测试

- `crates/sotty-vt/src/terminal/search.rs` 的 18 个单元测试：软换行跨行、硬换行不跨、大小写（含非 ASCII）、宽字符（含折行的 spacer head）、宽字符行决定的跨行上限、组合符和 ZWJ 序列的簇边界、空白、重叠、空查询、查询串上限（按折过大小写以后的码点数，含 4096 个 4 字节码点正好 16384 字节的边界）、匹配数上限、工作量预算、`Stale`（resize、切屏、RIS）、修剪过的行、`Reveal`（含活动区上半截和历史最后一行）、`Span`。
- 性质测试：分块等价、增量重搜等价（§5）。
- 和 libghostty 做差分：它的 C API 没有暴露搜索【推断】，不做。
