# 长时间 agent 会话的内存回归测试（S4）

状态：L1 和生成器已做。L2 跑了 A、B、C 三轮，判定的规则和数字见 §4，三轮都通过。重排时的峰值内存单独记在 §4.2，不算进 S4 的判定。L3 是手动步骤。依据 `docs/design/direction.md` 的 S4：Claude Code 那类输出（emoji、宽字符、频繁重绘）加大 scrollback 跑一小时，phys_footprint 不能一直涨；§4 要求发布前有"一小时 agent 会话后的 phys_footprint"和 Ghostty 并排的数字。

标注：【事实】查过代码；【实测】跑过；【推断】没验证；【待定】还没定。

## 0. 已定（orchestrator，2026-10-23）

1. 分三层，见 §1。L3 写成手动步骤，放进 G11 真窗口测量时段，由 orchestrator 和用户约，Ghostty 里也照样跑一遍。appcore 那部分的账由 kelp-d9 看，渲染（PaneView、图集）由 kelp-b1 看，等 L2 有了第一次结果再派。
2. 速率做成参数。默认值按 3 份 2026-10-20 的录制的计数定：用户同意以后，orchestrator 写了只打计数的程序读了录制，把计数转给我（§2）。录制的内容我没有读。
3. L2 不拿共享锁，用低优先级跑，条件：每 10 秒采样时同时记 loadavg 和内存压力，压力到 warn 以上的那几段作废；记实际喂进去的字节和 tick 数，落后于节奏的那几段标出来；用自己 worktree 的 target，`CARGO_BUILD_JOBS` 不超过 4，开跑前看 df，跑完按 PID 停。判定用的数字跑完第一次再定。

## 1. 分三层，归属不同

phys_footprint 是整个进程的：内核、appcore、渲染、Swift 外壳、分配器都算在里面。按文件归属拆成三层：

| 层 | 测什么 | 怎么跑 | 归属 |
|---|---|---|---|
| L1 内核账目 | kelp-vt 自己记的字节数（页、旁表、各种表）在 scrollback 满了以后不再涨 | `cargo test`，debug 约 4 秒，确定性，每次合并都跑 | kelp-7e |
| L2 进程 soak | 只有 kelp-vt 加 kelp-alloc 的进程，按真实节奏喂一小时，采 phys_footprint | 手动跑的 example，不进 `cargo test` | kelp-7e |
| L3 整个 app | 真窗口里的 Kelp，跑同样的输出一小时，和 Ghostty 并排 | 手动步骤，在 G11 时段由用户跑 | orchestrator 约；appcore 归 kelp-d9，渲染归 kelp-b1 |

L1 抓"内核里有个表忘了回收"这类确定的泄漏，便宜，能挡回归。L2 抓 L1 看不见的：分配器的碎片、系统 malloc 延迟归还（kelp-alloc.md 写过，xzone 释放的大块要等内核约 10 秒一次的采样才收回）。L3 才是 direction.md 要的那个数。

**L3 的数字是整个进程的。涨了先拿 L1、L2 排除内核，再去找 appcore 或渲染。**

## 2. 负载：合成的 agent 会话输出

`crates/kelp-vt-difftest/src/agent_load.rs`，按种子生成（xorshift），结果确定，不碰用户的会话内容。照 Claude Code 那类界面：底部 6 行状态区（spinner 行、空行、`╭─╮ │ > │ ╰─╯` 输入框、提示行），每帧包在 DEC 2026 同步更新里。

- 只改 spinner 的帧：`CUU 5` 上到 spinner 行，`EL` 以后重写这一行，再 `CUD 5` 回到提示行。spinner 行上有一段 8 个字符宽的高光，高光里逐字改 24 位色。
- 带静态内容的帧：`CR`、`EL`、`CUU 1` 擦掉整个状态区，写静态内容，再在下面画整个状态区。静态内容的段落按比例选：
  - 正文 50：中英文、CJK、emoji（VS16、肤色、ZWJ 家庭、彩虹旗、国旗）、组合符、粗体、斜体；大多数行比列数短，五分之一是长段落，靠终端软换行；
  - 代码 25：每个 token 改一次 24 位前景色，九成用主题色，一成随机（样式表满了要压缩）；
  - diff 17：增删行的背景色用空格补满整行；
  - OSC 133 提示符周期 2、OSC 9;4 进度 1；
  - 另外按 `link_percent` 插超链接段落（OSC 8，每个 URI 都不同）。
- 每帧还有 15% 的概率改标题（OSC 0），5% 的概率发 OSC 7501（id 有 300 种，超过内核 256 条的上限，淘汰路径也走到）。
- 突发：每次 tick 有千分之 `burst_permille` 的概率进入 1 秒的突发，每 100 ms 3 帧，一半带静态内容。

每次 `tick()` 代表 100 ms，帧数按 `frames_per_sec` 累加。resize（`set_cols`）、⌘K（之后调 `forget_status`）、ED 3 由驱动方决定什么时候做。

**校准**。录制的计数【实测，orchestrator 统计，3 份 2026-10-20 的录制，按计数统计，各 1–7 分钟】：

| 录制 | 时长 | 整段平均 | 有输出的秒里 p50 / p90 / max | 同步更新 平均 / 单秒最多 | OSC |
|---|---|---|---|---|---|
| Claude Code | 56 s | 2.0 KB/s | 0.9 / 3.9 / 39.6 KB | 4.3/s / 16 | 0：3，7501：16 |
| Codex 1 | 423 s | 0.3 KB/s | 1.7 / 6.6 / 12.0 KB | 1.7/s / 34 | 0：223，7501：8 |
| Codex 2 | 272 s | 0.4 KB/s | 1.8 / 4.2 / 25.2 KB | 1.9/s / 33 | 0：192，7501：8 |

【推断】这几份很短，只有 3 份，CLI 也是那天的版本，代表不了一小时的会话。默认值（`Rates::default()`）：每秒 3 帧，15% 的帧带静态内容、平均 400 B，突发千分之一，超链接 3%。【实测】测试 `default_rates_match_the_recordings` 跑一小时的量：平均 1.76 KB/s，每秒 3.25 次同步更新、0.50 次改标题，单秒最多 34 KB、30 次同步更新，都在录制的范围里，测试按这个范围卡住。

**压测用、不是照真实比例的**：录制里没有 OSC 8、ED 3、OSC 133、OSC 9;4，生成器里这些是为了让负载走到超链接表、清 scrollback、提示符标记、进度的路径。

测试：同一个种子出同样的字节；跑 600 次 tick，每 30 次查一次屏幕：只有一个 spinner 行、一个输入框，提示行在 spinner 行下面 5 行。变异检查：擦状态区少擦一行、只改 spinner 时少上一行，都失败（只在最后查一次时，后一个抓不到）。

## 3. L1：内核账目测试

- `Terminal::memory_stats()`（`#[doc(hidden)]`，只是 kelp-vt 自己的方法，不动 kelp-core）返回 `MemoryStats`，都按容量算（清空了没还给分配器的也算）：两个屏在用的页（格子和行、grapheme 和超链接旁表、样式表）、page pool、超链接表、kitty graphics 仓库、其他（页列表本身、状态记录、标题栈、还没取走的应答和事件、标题和 cwd）。哈希表（旁表、样式表的索引、超链接表）按实际分配的桶数算（`storage/fxhash.rs` 的 `table_bytes`）：从 `capacity()` 换回桶数（乘 8/7 再取 2 的幂），每个桶算一项加 1 字节控制位，另加一组控制字节（x86 有 SSE2 时 16 字节，其他平台 8 字节，arm64 是复查员 ac7 实测的）。不能直接用 `capacity()`：它只有桶数的 7/8，删过项以后还会变小，桶却不还（复查员 ac7 的探针抓到超链接表的账只剩实际的六成）。超链接表回收时按新门槛重建索引，不在原表上删；一项都没删时不动它，免得重建和扫页挤在同一次 advance 里（ac7：16.6 万项全部存活时，最坏的一次 advance 从 8 ms 涨到 16–20 ms）。
- `crates/kelp-vt-difftest/tests/memsoak.rs` 用比默认重得多的负载（每次 tick 一帧、每帧都带平均 1500 B 的静态内容、超链接 25%），好在几秒里灌满 scrollback、让超链接表回收几轮。照宿主的用法驱动内核：每块 advance 以后取走应答和事件，每次 tick 取一次快照，每 1000 次 tick 查一次 `check_invariants`；每 2000 次 tick 改一次列数（80–200），每 7001 次 ⌘K，每 11003 次 ED 3；每 100 次 tick 记一次账。120×40。
- 判定：
  - 前三分之一当预热，剩下的分成前后两半，后半的峰值不比前半的峰值大出十六分之一。比峰值不比均值：超链接表是锯齿形，两半里都有锯齿的顶。
  - 每个样本都在上限以内（total、超链接表、其他三项），上限是实测峰值加 20–35% 的余量，锯齿的顶算在里面，写死在测试里，超了就是回归。
  - 每次 ED 3 之后马上记的账：格子加 pool 不超过 2 MiB（历史页要还掉）。

【实测】（2026-10-24，代码见本分支）

| scrollback | 输出量 | total 峰值 | 超链接表峰值 | 其他 | ED 3 之后格子加 pool | 上限 total / 超链接 |
|---|---|---|---|---|---|---|
| 1 MiB（`cargo test`，debug 约 5 s） | 35 MiB | 3.32 MB | 0.77 MB | 5 KB | 1.48 MB | 4 MiB / 1 MiB |
| 10 MiB（`--ignored`，release 约 4 s） | 300 MiB | 13.0 MB | 0.79 MB | 12 KB | 1.48 MB | 15 MiB / 1 MiB |

- 超链接表：至少长到 4096 项才回收，之后长到存活数的 2 倍才回收（`links.rs` 的 `GC_MIN`、`gc_at`）。所以是锯齿形，峰值 1 MiB 时 0.77 MB、10 MiB 时 0.79 MB。
- 变异检查：超链接表永远不回收（`needs_gc` 返回 false）→ 第 43 个样本超了上限；页重新启用时 grapheme 旁表不清 → `check_invariants` 报孤儿项。page pool 不设上限（去掉 `POOL_MAX`）抓不到：【事实】`recycle` 只在修剪时调用，每次放进一页，下一次分配新页就取走，ED 3 不进 pool，所以这种负载下 pool 最多 1 页，这个变异和原代码等价。
- 粒度：L1 抓得到某一项超出上限（余量 20–35%），或者后半的峰值比前半大过十六分之一。比这慢的涨要靠 L2 跑几个小时。
- 账目本身对不对，由 `tests/memsoak_accounting.rs` 查：全局分配器换成数字节的，照上面的负载灌 35 MiB、停在超链接表刚回收完的时候（这时表里删掉的项最多），drop 终端，释放的字节就是终端占的，和账目差不到 1%。【实测】差 −0.03%。变异检查（都抓到了）：超链接表的账换回旧算法 −1.31%；回收时在原表上删、不重建 −5.59%；`table_bytes` 不乘 8/7 −1.82%。

## 4. L2：进程 soak

`crates/kelp-vt-difftest/examples/memsoak.rs`。全局分配器用 kelp-alloc，并且像 app 一样起 reclaimer。一个线程按节奏喂生成器的输出（照 PTY 读线程：持锁 advance，取走应答和事件），另一个线程每 16 ms 持锁取一次快照（照渲染端）。进程自己降到 nice 10。参数：时长、scrollback、`Rates` 的各项、每隔几分钟改一次列数（默认 1，列数在 80–200 之间变）、⌘K、ED 3（默认不做）。

每 10 秒写一行 CSV：时间、phys_footprint（`proc_pid_rusage` 的 `ri_phys_footprint`，和活动监视器的"内存"同一个数）、内核账目、页数、pool 页数、超链接表、1 分钟 loadavg、内存压力（只读 sysctl `kern.memorystatus_vm_pressure_level`，1 正常、2 warn、4 critical）、已经喂的字节数、已经喂的 tick 数、按节奏应该喂到的 tick 数。

- 作废和标记：压力不是 1 的那几段作废；`ticks_done` 比 `ticks_due` 落后的那几段标出来。
- 要按真实时间跑：系统 malloc 延迟归还是按时间采样的，`--speed` 快进会把"过一会儿就还"的内存也算成增长，只用来看内核账目的形状。
- 看两个数：phys_footprint 本身，以及 phys_footprint 减内核账目（内核以外的部分：分配器留着的、快照、栈）。scrollback 没满时前者跟着涨是正常的，后者不该一直涨。

判定在 `src/soak_verdict.rs`，`memsoak --analyze <csv> --scrollback-mib <和跑的时候一样>` 打出各项并给结论（退出码 0 通过、1 不通过、2 作废）。只在 macOS 上能跑 soak（footprint 和内存压力用的是 macOS 的接口），别的平台只能 `--analyze`；`tests/reflow_peak.rs` 也只在 macOS 上编。

- 只用压力是 1 的样本，一个都没有时作废，原因写"no samples at normal memory pressure"（以前写成了"never filled"，复查员 ac7）。落后于节奏超过 1 秒的样本多于 5%，或者灌满以后不到 10 分钟，作废。
- 灌满：内核账目第一次到 scrollback 上限的 95%。不用账目自己的最大值：账目一直涨时，灌满的时刻会跟着往后挪，涨的那段反而成了前半段（用假数据试过，后半段加 5% 时判成了通过）。
- 灌满以后按时间分成前后两半，比峰值：
  - 内核账目扣掉超链接表，后半不超过前半的 1.02 倍。超链接表是锯齿形，一轮回收可能比半段还长（A 里只在第 46 分钟到过一次顶），由 L1 按上限判；L2 只打出它的峰值。
  - phys_footprint 后半不超过前半的 1.10 倍：里面有系统 malloc 没还的内存，实测 A 后半比前半高 5.6%。
- 两半比峰值只抓得到突然涨上去的：均匀上涨时两半的峰值只差一半的涨幅（ac7 的伪造数据：footprint 线性涨 15% 判成通过，要涨到 22% 才不通过；内核账目 3% 通过，4% 才不通过）。所以另加两条：
  - 内核账目扣掉超链接表，比灌满后头一段和最后一段的峰值（每段是灌满以后时长的 1/10，至少 1 分钟），后者不超过前者的 1.01 倍。均匀涨 g 时这个比值约为 1 + 0.9g。A、B、C 三轮最多 +0.2%（⌘K、ED 3 以后账目掉下去再灌满，峰值不变）；线性涨 3% 时是 +2.8%。
  - footprint 跳过灌满后的 10 分钟，剩下的样本做最小二乘，斜率乘时长、除以均值，不超过 +5%。均匀涨 g 时这个值约为 0.75g。footprint 被重排和 malloc 留着的内存搅得上下几十 MB，两段比峰值分不开：A、C 头尾两段的峰值正常也差 +23%、+14%。跳过 10 分钟，是因为刚灌满时 malloc 留着的内存还在攒，A 从灌满起算的斜率是 +12%，跳过以后是 −7%；B、C 是 −29%、−26%。线性涨 15% 时是 +11.6%。跳过以后不到 10 分钟就不判这一项。
  - 【注意】这两个门槛是按 4 组数据定的：A、B、C 三轮，加上 ac7 的 14 份伪造 CSV（review70，测试 `soak_verdict::tests` 照着生成）。以后有新的真实跑数，要拿来复核：正常的跑数离门槛不到一半时，要重新定。
- footprint 减内核账目只打出中位数，不判：现在它主要是重排留下的（§4.2）。
- 假数据检查：拿 C 的 CSV 改，后半段 footprint 加 15% → 不通过（+12.0%）；后半段内核账目加 5% → 不通过（+5.1%）；一半样本落后于节奏 → 作废。ac7 的 14 份：平的、超链接表大锯齿 → 通过；footprint 线性涨 15/22/25%、内核账目线性涨 3/4/5%、后半段跳涨 5%、一直涨 → 不通过；全是压力、落后于节奏、没灌满、灌满后太短 → 作废。

### 4.1 第一次的结果（2026-10-24）

三轮同时跑，都是 nice 10，不拿锁；同一时段机器上还有别的会话在编译，loadavg 1–20。开跑后约 20 分钟里系统内存压力时常是 2（warn），每轮作废 53–55 个样本，都在前 21 分钟。没有落后于节奏的样本。

```text
cargo build --release -p kelp-vt-difftest --example memsoak
S="--frames-per-sec 10 --content-percent 100 --content-bytes 1500 --burst-permille 0"
memsoak $S --minutes 60 --clear-every-min 20 --ed3-every-min 30 --out A.csv   # A：10 MiB，⌘K、ED 3 以后再灌
memsoak $S --minutes 90 --scrollback-mib 100 --out B.csv                       # B：100 MiB
memsoak --minutes 120 --out C.csv                                              # C：默认负载，10 MiB
```

【实测】`--analyze` 的输出：

| 轮 | 速率 | 灌满 | 内核账目扣掉超链接表的峰值 | 超链接表峰值 | footprint 峰值 | footprint 减内核账目的中位数 | 结论 |
|---|---|---|---|---|---|---|---|
| A | 29.5 KB/s | 1.7 分钟 | 12.03 → 12.04 MB | 0.58 → 0.88 MB | 32.0 → 33.8 MB | 13.8 → 14.9 MB | 通过 |
| B | 29.5 KB/s | 12.3 分钟 | 106.90 → 106.90 MB | 0.88 → 0.88 MB | 231.7 → 200.0 MB | 82.5 → 70.1 MB | 通过 |
| C | 1.77 KB/s | 35.2 分钟 | 11.98 → 11.99 MB | 0.04 → 0.06 MB | 28.8 → 29.2 MB | 9.7 → 8.3 MB | 通过 |

- 这三轮用的是 L1 修正哈希表算法（`table_bytes`）之前的账：超链接表少算了，最多少到实际的六成，其余各项不变。判定扣掉了超链接表，结论不受影响；表里超链接表那一列偏低。
- 内核账目三轮都是平的。footprint 也没有一直涨：B 的峰值在第 20–40 分钟，之后降回 96–200 MB 之间来回。
- 按录制的速率（C），10 MiB 约 35 分钟灌满，一小时的会话后半段是平台期。（之前按快进推的约 70 分钟不对：那次有每 20 分钟一次的 ⌘K。）
- footprint 是内核账目的 2–2.6 倍（A 峰值 34 MB 对 13 MB，B 232 MB 对 107 MB，C 29 MB 对 12 MB）。【推断】大部分是每分钟改列数时重排留下的，见 §4.2。L3 和 Ghostty 并排时，Kelp 的 footprint 里有这一块，不全是 scrollback。

### 4.2 重排的峰值内存（单列，不算进 S4 的判定）

探针 `crates/kelp-vt-difftest/tests/reflow_peak.rs`（`#[ignore]`，release，全局分配器是 kelp-alloc）：100 MiB scrollback、120×40，灌满以后依次改成 200、80、160、120 列，每次改完隔 5 秒记一次内核账目、phys_footprint 和进程历史最大的 phys_footprint（`rusage_info_v4` 的 `ri_lifetime_max_phys_footprint`）。

【实测】跑了两次，和 A、B、C 同时跑；第二次全程压力 2：

| 步骤 | 内核账目 | footprint | 之后 |
|---|---|---|---|
| 灌满（120 列） | 107.1 MB | 114.1 MB | |
| 改成 200 列（37–39 ms） | 107.2 MB | 152.6 / 153.5 MB | 30 秒内降到 116 MB |
| 改成 80 列 | 60.0 MB | 124–140 MB | 一次 5 秒降到 68.8 MB；另一次 30 秒都是 109.8 MB |
| 改成 160 列 | 87.4 MB | 107–116 MB | 10 秒降到 97.7 MB；另一次 30 秒都是 115.8 MB |
| 改回 120 列 | 69.8 MB | 115.7 / 118.5 MB | 第二次：75 秒都是 118.5 MB，90 秒时 82.6 MB，之后 5 分钟不变 |

- 跳涨发生在改列数那一刻，内核账目不变。【事实】重排逐页取出旧页、写完就释放，输出边写边按上限修剪（`storage/pagelist/reflow.rs` 的 `reflow_cols`），内核里不会同时有两份 scrollback。【推断】多出来的是释放的旧页被系统 malloc 留着：页约 500 KB，低于 kelp-alloc 直接 `mmap` 的 2 MiB，还回去要 5–90 秒。改列数比这快（L2 每分钟一次），就叠起来，B 里 footprint 减内核账目最多到 158 MB。
- scrollback 按字节限制：改宽以后每行占得多、留的行少，再改窄时历史只剩 60 MB。这是预期的，不是丢数据的 bug。
- 可选的做法【都没验证】：重排时把释放的源页直接拿来当输出页，不经过 malloc（要先看不同列数的页能不能复用，改的是 kelp-vt）；或者页走 `mmap`（页做到 2 MiB 以上，或者降低 kelp-alloc 的门槛，后者是 kelp-alloc 的文件）。做不做由 orchestrator 定。

## 5. L3：整个 app（手动步骤，G11 时段）

1. 构建：`cargo build --release -p kelp-vt-difftest --example memsoak`。
2. 在 Kelp 里新开一个窗口，窗口大小随意，记下大小。运行 `target/release/examples/memsoak --emit --minutes 60`（默认负载，和录制的速率相当）。它把输出按节奏写到 stdout；拖窗口、⌘K 由人做，可以不做。
3. 另开一个终端（不要用被测的这个 Kelp 进程），每分钟记一次 footprint。PID 从活动监视器里看：

   ```text
   PID=<被测进程的 PID>
   while true; do echo "$(date +%T) $(footprint --pid $PID --noCategories -f bytes | awk '/phys_footprint:/{print $2}')"; sleep 60; done | tee footprint.log
   ```

   `footprint` 是 macOS 自带的命令行工具，只读。【实测】这组参数输出 `phys_footprint: <字节数> B` 一行，单位是字节。
4. 在 Ghostty 里用同样的窗口大小、同样的命令照样跑一遍。两边的 scrollback 设置记下来（Kelp 默认 10 MiB）。
5. 交回两份 log。涨了先对照同一时段的 L1、L2：内核没涨，再交给 kelp-d9（appcore）和 kelp-b1（渲染）。按录制的速率，10 MiB 的 scrollback 约 35 分钟灌满（§4.1），之前 footprint 跟着涨是正常的；拖窗口以后 footprint 会多出一块、过一会儿才降（§4.2）。

## 6. 文件

- `crates/kelp-vt/src/terminal/memory.rs`：`MemoryStats` 和 `Terminal::memory_stats`；各个结构按容量算的字节数在 `storage/page.rs`、`storage/pagelist.rs`、`storage/style.rs`、`storage/fxhash.rs`（哈希表）、`terminal/links.rs`、`terminal/status.rs`、`terminal/dispatch.rs`（标题栈）、`graphics/mod.rs`。
- `crates/kelp-vt-difftest/src/agent_load.rs`：生成器。
- `crates/kelp-vt-difftest/tests/memsoak.rs`：L1；`tests/memsoak_accounting.rs`：账目和真实分配对账。
- `crates/kelp-vt-difftest/examples/memsoak.rs`：L2，`--analyze` 判定，`--emit` 给 L3。判定的代码和测试在 `src/soak_verdict.rs`。
- `crates/kelp-vt-difftest/tests/reflow_peak.rs`：重排的峰值内存（§4.2）。
- kelp-vt-difftest 的 dev 依赖加了 kelp-alloc（workspace 里的）和 libc（已经在依赖树里）。
