# 长时间 agent 会话的内存回归测试（S4）：方案

状态：方案，没写代码。依据 `docs/design/direction.md` 的 S4：Claude Code 那类输出（emoji、宽字符、频繁重绘）加大 scrollback 跑一小时，phys_footprint 不能一直涨；§4 要求发布前有"一小时 agent 会话后的 phys_footprint"和 Ghostty 并排的数字。

标注：【事实】查过代码；【推断】没验证；【待定】要 orchestrator 定。

## 1. 分三层，归属不同

phys_footprint 是整个进程的：内核、appcore、渲染、Swift 外壳、分配器都算在里面。按文件归属拆成三层：

| 层 | 测什么 | 怎么跑 | 归属 |
|---|---|---|---|
| L1 内核账目 | kelp-vt 自己记的字节数（页、旁表、各种表）在 scrollback 满了以后不再涨 | `cargo test`，几秒，确定性，每次合并都跑 | kelp-7e |
| L2 进程 soak | 只有 kelp-vt 加 kelp-alloc 的进程，按真实节奏喂一小时，采 phys_footprint | 手动或每晚跑的 example，不进 `cargo test` | kelp-7e |
| L3 整个 app | 真窗口里的 Kelp，跑同样的输出一小时，和 Ghostty 并排 | 手动步骤，交给用户（自动测试不开真窗口） | 【待定】谁做 |

L1 抓"内核里有个表忘了回收"这类确定的泄漏，便宜，能挡回归。L2 抓 L1 看不见的：分配器的碎片、系统 malloc 延迟归还（kelp-alloc.md 写过，xzone 释放的大块要等内核约 10 s 一次的采样才收回）。L3 才是 direction.md 要的那个数，但牵涉 appcore、渲染和 Swift，不是我的文件。

## 2. 负载：合成的 agent 会话输出

自己写生成器，不用录制文件：结果确定、能进仓库、不碰用户的会话内容（`.kelprec` 是用户的对话，读之前要问）。按种子生成，内容照 Claude Code 那类界面：

- 流式的 markdown 正文：中英混排、CJK、emoji（单码点、VS16、肤色修饰、ZWJ 家庭序列、国旗），组合符；
- 代码块和 diff：SGR 改色频繁，包括 24 位真彩色（每页的样式表要能压缩回收）；
- 底部状态区的重绘：spinner 每帧 `CR`、`CUU n`、`EL`、重写几行，包在 DEC 2026 同步更新里（"频繁重绘"）；
- OSC 8 超链接，URI 各不相同（超链接表要回收）；OSC 133 提示符标记；OSC 0/2 改标题；OSC 9;4 进度、OSC 7501 状态；
- 偶尔 resize（拖窗口），偶尔 ⌘K、ED 3。

【待定】输出速率。真实 Claude Code 会话每分钟出多少字节、重绘占多少，我没有数。如果允许，我只读本机一个 `.kelprec` 的汇总统计（字节数、事件数、同步更新和 OSC 的个数，`kelp-rec info` 打出来的那种），不看内容，用来校准；不允许就先按【推断】的每秒几 KB、重绘 10 Hz 跑，把速率做成参数。

生成器放在 kelp-vt-difftest（只给测试用的 crate，归我），L1 和 L2 共用。

## 3. L1：内核账目测试

- kelp-vt 加一个 `#[doc(hidden)] pub fn memory_stats(&self) -> MemoryStats`（只是 kelp-vt 自己的方法，不动 kelp-core）：两个屏的页（按容量，不是按用了多少）、page pool、grapheme 旁表、超链接旁表和超链接表、每页的样式表、kitty graphics 的仓库、状态记录、标题栈、还没取走的应答和事件。
- 测试按宿主的样子用内核：每块 advance 以后取走应答和事件，隔一段调一次 `snapshot`。用"一小时的输出量"加速灌进去，默认 10 MiB 和 100 MiB 两种 scrollback 各一次，开着 `invariants`。
- 判定：scrollback 满了以后，账目不超过 scrollback 上限加一个固定的余量（余量写死在测试里，超了就是回归），而且后半程的最大值不比前半程的最大值大（不能一直涨）。
- 【事实】已知有上限的：page pool（`POOL_MAX`）、每页样式表满了会压缩（`compact_styles`）、标题栈 10 层、超链接表按 GC 回收。测试的意义是让负载真的打到这些路径，以后谁改坏了能抓到。

## 4. L2：进程 soak

- 一个 example（`memsoak`）：全局分配器用 kelp-alloc（和 app 一样），一个线程按真实节奏喂生成器的输出，另一个线程每 16 ms 持锁调一次 `snapshot`（和渲染一样），每 10 s 用 `task_info(TASK_VM_INFO)` 采一次 phys_footprint，写 CSV。默认跑一小时，也能加速跑。
- 判定【待定，第一次跑完再定数】：scrollback 满了以后，后 30 分钟 phys_footprint 的线性斜率小于某个值，最大值不超过平台值加某个余量。数字写进这份文档。
- 要按真实时间跑：系统 malloc 延迟归还是按时间采样的，加速跑会把"过一会儿就还"的内存也算成增长。
- 锁：这是量内存、不是量时间，别的会话编译不影响结果【推断】，所以不拿共享锁（一小时拿着 `KELP_LOCK_ALL` 会挡住所有人）。跑的时候用低优先级。

## 5. L3：整个 app（交给用户的手动步骤）

- `memsoak --emit` 把同样的输出按真实节奏写到 stdout。在 Kelp 的窗口里跑它，另开一个终端每分钟记一次 `footprint <pid>`（Apple 自带的命令行工具，只读）。在 Ghostty 里照样跑一遍，并排。
- 步骤写进这份文档，交给用户手动跑。需要 appcore 或渲染配合的地方（比如 appcore 也有 scrollback 以外的缓存），由那边的负责人看。

## 6. 工作量和顺序

1. 生成器加 L1（含 `memory_stats`）：【推断】生成器约 300 行，L1 约 200 行。
2. L2 的 example，第一次跑一小时，定判定的数。
3. L3 的手动步骤。

## 7. 要 orchestrator 定的

1. 三层的拆法；L3 由谁跑、谁看 appcore 和渲染那部分。
2. 能不能读本机一个 `.kelprec` 的汇总统计来校准速率（只看计数，不看内容）。
3. L2 不拿共享锁、低优先级跑一小时，可以吗。
