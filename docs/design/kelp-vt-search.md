# 滚动缓冲搜索：内核部分（S1）

状态：方案，没写代码。依据 `docs/design/direction.md` 的 S1：kelp-vt 在 grid 加 scrollback 里找文本（锁内调，返回匹配位置）；appcore 管高亮和跳转；Swift 用原生查找栏。

标注：【事实】查过代码；【推断】没验证；【待定】需要 orchestrator 拍板。

## 1. 参照：Ghostty 怎么做

【事实，子 agent 报，抽查了 3 处】`src/terminal/search/`（@765ea37a）：

- 只有字面量，按 UTF-8 字节匹配，大小写不敏感只管 ASCII（`std.ascii.indexOfIgnoreCase`，sliding_window.zig:196），没有开关，没有正则。
- 抽文本时软换行不加 `\n`，所以能跨行匹配；跳过宽字符的 spacer；行尾空白去掉。grapheme 的多个码点映射到同一格，可能只匹配到簇的一部分。
- 单独一个搜索线程，持锁只拷数据，每次大约一页，24 ms 刷新一次（Thread.zig:43）。
- 尺寸一变，整个搜索重来（screen.zig:212 `resetIfDimensionsChanged`）。修剪掉的页惰性删掉。历史行当作不可变，有新输出只重搜活动区。

Kelp 取的：软换行可以跨行匹配、历史行不重搜、尺寸变了就重来。不取的：单独拷数据（我们的公平锁可以分块持锁，不用拷）、匹配到簇的一部分。

## 2. 接口：kelp-core trait 方法，带默认实现

【事实】appcore 拿到的是 `Arc<FairMutex<Box<dyn TerminalCore>>>`（pane.rs:20），所以搜索必须是 trait 方法。alacritty 后端和 FakeCore 用默认实现（"不支持搜索"），查找栏这时灰掉。

内核**不存搜索状态**，每次调用都是无状态的分块扫描。结果、当前项、增量重搜都归 appcore。

```rust
/// 网格里的位置：稳定行号 + 列。行号在两次布局变化之间不变，见 §5。
pub struct GridPos { pub row: u64, pub col: u16 }

/// 一处匹配，两端都包含。宽字符的匹配包含它的右半格。
pub struct SearchMatch { pub start: GridPos, pub end: GridPos }

#[non_exhaustive]
pub struct SearchQuery<'a> { pub text: &'a str, pub case_sensitive: bool }

/// 当前屏幕可以搜的范围。
pub struct SearchSpace {
    pub layout: u64,      // 布局代号，变了以后旧的行号全部作废
    pub first: u64,       // 最老一行
    pub active_top: u64,  // 活动区第一行；比它小的是历史，内容不再变
    pub end: u64,         // 最新一行 + 1
}

pub enum FindOutcome {
    /// 扫完了请求的范围；或者匹配数到了上限，`next` 是下次从哪一行接着扫。
    Done { next: Option<u64> },
    /// `layout` 和当前的不一样，调用方要从 `search_space` 重新开始。
    Stale,
}

trait TerminalCore {
    fn search_space(&self) -> Option<SearchSpace> { None }
    /// 找出起点落在 `rows` 里的匹配，追加到 `out`，最多追加 `max_matches` 个。
    fn find(&self, q: &SearchQuery, layout: u64, rows: Range<u64>,
            max_matches: usize, out: &mut Vec<SearchMatch>) -> FindOutcome { FindOutcome::Stale }
}
```

- **按起点所在的行划分**：内核为了跨软换行匹配，会往前、往后读完 `rows` 两端所在的逻辑行，但只报告起点在 `rows` 里的匹配。所以相邻的分块不会重复报，也不会漏报。顺序（从新往旧、还是从视口往外）由 appcore 定。
- 一条逻辑行最多往外读 `LINE_MAX_ROWS`（64K 行，和选行用同一个上限）。比这还长的折行，跨过这个边界的匹配会漏掉，文档里写明。
- 正则以后加进 `SearchQuery`（所以标 `non_exhaustive`），不用改方法签名。

## 3. 入参和匹配规则

- **字面量**，加一个大小写开关。不区分大小写时，ASCII 走快路径；其他字符逐个用 `char::to_lowercase` 比较（ß、İ 这类长度会变的字符照 Rust 的规则）。不做 Unicode 归一化（NFC 和 NFD 当成不同的串），也不做全角半角合一。
- **只在簇的边界开始和结束**：一格是一个簇（grapheme cluster），匹配不会切开 emoji ZWJ 序列，也不会切开带组合符的字符。这一条和 Ghostty 不同。
- **宽字符**算一个簇，位置记在左半格。spacer（右半格、行尾的 spacer head）不参与匹配。
- **软换行**：前后两行接起来匹配，中间不加任何东西。**硬换行**：不跨，查询里的 `\n` 不会匹配到任何东西。
- **空白**：没写过的格子当空格；逻辑行行尾的空白不参与匹配（不然搜空格会匹配到满屏的空白）。
- 空查询返回 `Done { next: None }`，不报匹配。

**正则的代价**（建议 v1 不做，等有人要再加）：

- 依赖：【事实】`regex` 1.13 已经在 app 的依赖树里（经 env_logger → env_filter），许可是 MIT/Apache，加给 kelp-vt 不会多出新的第三方代码，但会多一条依赖边，kelp-vt 的编译时间要加上 regex 的编译。
- 实现：要把每条逻辑行拼成 `String`，再加一张"字节偏移 → 列"的表。字面量也需要这张表，所以这部分是共用的，加正则时不用返工。
- 风险：【推断，据 regex crate 的文档，这次没查】regex crate 保证线性时间，但 `.*` 这类模式会让一条长逻辑行整行匹配，高亮也就整片铺满。另外，对用户输入的每个字符都要重新编译一次。

## 4. 锁和每次调用的上限

- 在锁内调用，内核不拷数据，也不起线程。每次调用的工作量由 `rows` 的长度和 `max_matches` 共同限定，不按时间限定，这样结果是确定的，测试也能复现。
- 目标：每次持锁不超过 5 ms。【推断】选词时扫一格大约几 ns；默认 10 MiB 的 scrollback 大约 130 万格，整个扫一遍是毫秒级。所以每块的行数先定在 **2000 行**附近，写好以后用 `examples/search_bench.rs` 实测（最坏情况：300 列、每格都是多码点的簇、不区分大小写、匹配很密）再定，最后定的值写进 trait 的文档。
- 调用方（appcore）在两块之间放锁，不在主线程上搜。具体放在哪个线程，由 kelp-d9 定。

## 5. 位置什么时候失效

【事实】稳定行号 = `pruned` + 下标（pagelist.rs:42）。修剪和 ED 3 只增加 `pruned`，留下来的行编号不变。reflow 会重建 pagelist，新的 `pruned` 从旧的 `first_stable` 接着算（pagelist.rs:637），但后面的行重新编号。

| 事件 | 内核做什么 | appcore 做什么 |
|---|---|---|
| resize（行数或列数变了） | `layout` 加一 | 收到 `Stale` 以后整个重搜（Ghostty 也是这么做的） |
| 切换主屏和 alt screen、RIS | `layout` 加一（两个屏的编号各算各的） | 同上 |
| 修剪、ED 3、⌘K | 不动 | 扔掉 `row < first` 的匹配 |
| 新输出 | 不动 | 重搜 `[上次的 active_top, end)`；已经进了历史的行不再重搜 |

【待验证】"历史行的文字在两次布局变化之间不会变"：写实现时要把所有会改格子的路径过一遍（带上下边距的滚动、DECSTBM、图片、超链接 GC），做成 `check_invariants` 或者测试。如果有反例，再给那条路径加 `layout` 加一。

【推断】只改行数、不改列数的 resize 不会重新编号，以后可以不让 `layout` 加一。v1 先保守处理，每次 resize 都加一。

## 6. 交给 appcore（kelp-d9）和 Swift 的

内核再补两处，都是 kelp-core 的接口改动：

1. `Viewport` 加一个字段 `top: u64`，表示视口第一行的稳定行号。appcore 用它把匹配换成视口坐标（`ViewPoint`），交给渲染器画高亮。高亮怎么画（kelp-render.md:360 里留着、还没实现的动态浮层段），由 appcore 和渲染的负责人定，内核不管。
2. `ViewportScroll` 加一个 `Reveal(u64)`：如果那一行已经在视口里，什么都不做，否则把它滚到视口中间（Ghostty 也是不在视口里才滚，滚到哪个位置没核对）。【事实】`ViewportScroll` 没有标 `non_exhaustive`，穷举匹配它的有两处：kelp-vt（terminal/mod.rs:295）和 kelp-term 的 alacritty 后端（alacritty/mod.rs:478），加 variant 时一起改。alacritty 那边可以先什么都不做。

appcore 存的东西：`layout`、匹配列表（按位置排序）、当前项的下标、扫到哪里了。它给 Swift 查找栏的只有几样：匹配总数（还在扫时显示"至少 N"，到上限时显示 "1,000+"）、当前是第几个、是否还在搜。Swift 发给 appcore 的：查询串、大小写开关、上一个、下一个、关闭。上一个、下一个到头时循环。

【待定】关掉查找栏时，要不要把当前匹配设成选区（【推断】Terminal.app 是这么做的，没核对）。如果要，`SelectOp` 得加一个按稳定坐标设选区的操作。

## 7. 测试和工作量

- kelp-vt 单元测试：宽字符、ZWJ 序列、组合符、软换行跨行、硬换行不跨、行尾空白、大小写（含 ß）、匹配数上限、`Stale`。
- **分块等价**（性质测试）：随机内容、随机切块，拼起来的结果和一次扫完的结果完全一样。
- 失效测试：resize、切屏、修剪各一个。
- bench：`examples/search_bench.rs`，用来定每块的行数。
- 和 libghostty 做差分：【推断】它的 C API 没有暴露搜索，不做。
- 工作量【推断】：内核大约 400 行，测试大约 300 行。

## 8. 要 orchestrator 定的

1. §2 的 trait 形状，以及 §6 的 `Viewport.top`、`ViewportScroll::Reveal`（三处 kelp-core 接口改动）。
2. v1 不做正则。
3. 匹配只在簇的边界开始和结束，和 Ghostty 不同。
4. 每次调用的匹配数上限，appcore 那边总数的上限（建议 1000）。
