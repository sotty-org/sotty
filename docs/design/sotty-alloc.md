# sotty-alloc：大块直接向系统要页

> 作者：sotty-7e（开发人员 1）· 2026-10-22
> 标注约定：【实测】= 本机测出来的；【事实】= 有一手来源（源码）；【推断】= 没验证的判断

## 做了什么

`crates/sotty-alloc` 是全局分配器。2 MiB 及以上、对齐不超过一页的块用 `mmap` 要页，释放时 `munmap`；其余交给 std 的 `System`（系统 malloc）。sotty-app 的 `main.rs` 和 sotty-ffi 的 `lib.rs` 各声明一次 `#[global_allocator]`，Swift 外壳链接的静态库里也是它。

- `realloc` 在 2 MiB 线两边都走同一套判断（`is_big(layout)`）：两边都是小块交给 `System.realloc`；都是大块时，页数不变就原地返回，缩小就原地还掉尾部的页，变大先把原映射的末尾当提示地址再 `mmap` 一段（不带 `MAP_FIXED`，拿到的不是那个地址就还回去），接不上才搬；跨过分界线的一律分配、拷贝、释放。
- 对齐超过一页的块 `mmap` 保证不了，交给 `System`。非 Unix 平台全部交给 `System`。
- **后台释放**（见下面"代价"里持锁释放那一条）：
  - sotty-app 的 `main` 和 sotty-ffi 的 `sotty_app_new` 各调一次 `start_reclaimer()`，起一个后台线程 `sotty-reclaim`。之后 16 MiB（`RECLAIM_AT`）以上的块释放时，只把（地址, 长度）放进一个 64 格的静态环，由后台线程 `munmap`。环满了、或者没调 `start_reclaimer`（单元测试、别的进程）就当场 `munmap`。`realloc` 缩小时还掉的尾部也走这条路。
  - 线程要显式启动，不在分配器里懒启动。分配器在进程退出、TLS 析构、`fork` 之后也会被调，那时起线程不好推。
  - 环用 pthread 的互斥锁和条件变量：
    - 能静态初始化，不分配内存（这段代码就在分配器里面）；
    - Unix 上都有，以后上 Linux 不用换；
    - dispatch semaphore 只有 Apple 平台有，而且要调 `dispatch_semaphore_create` 才能拿到；futex 和 ulock 不可移植。
    - 持锁只放进、取出几个数，`munmap` 在锁外做。
  - `fork` 出来的子进程里没有后台线程，环的锁也可能停在被父进程别的线程拿着的状态。所以 `start_reclaimer` 用 `pthread_atfork` 登记了一个回调，在子进程里把"后台线程在跑"清掉，子进程当场 `munmap`（测试 `a_forked_child_unmaps_on_the_spot`）。
  - 16 MiB 这个门槛：4 MiB 写过的页当场 `munmap` 只要约 20–70 µs，交出去省不了多少。
- sotty.h 的注释补了一句：大块是 `mmap` 的，交给 `free()` 会崩，Rust 给出的字符串一律用 `sotty_string_free` 释放。ABI 没变。

## 为什么

现象【实测】：连传 6 张 48 MiB 的 PNG（f=100，大小事先不知道，缓冲按倍数增长），footprint（活动监视器里的"内存"）从第 1 张的 228 MiB 涨到第 6 张的 469 MiB，malloc 实际在用的是 320 MiB。把 63 MiB 的 `Vec` 从空开始长大 8 次，每次换掉上一个，footprint 到 507–509 MiB，`drop` 以后不降。

原因【事实】，依据 libmalloc-812.100.31 和 xnu：

- 系统 malloc（xzone）把大于 2 MiB 的块当作 huge chunk。释放的 huge chunk 进一个 64 条的缓存，并登记到内核的 deferred reclaim 环里；在被内核收回之前，这些页一直算在进程的 footprint 里（`xzone_malloc.h`、`xzone_segment.c`）。
- 缓存里的一条只分给大小在它 1/2 到 1 倍之间的请求。按倍数长大的 `Vec` 每一档留下一块，后面更大的请求一块都用不上。
- 内核大约每 10 s 采样一次。可回收的字节要长期不少于历史最高 footprint 的 10%（内存紧张时降到 5%、1%）才收回，到了要 jetsam 的时候才全部收回（xnu `vm_reclaim.c`）。
- `malloc_zone_pressure_relief` 对 xzone 是空操作，程序自己没法要求马上收回。

另一个办法是在 Info.plist 的 `LSEnvironment` 里设 `MallocSpaceEfficient`。orchestrator 选了现在这个方案（A），另一个（B）不做。

## 数字

本机 macOS 27.0.1，Apple Silicon，release。每项改前（`System`）、改后（`BigAlloc`）各 3 次，同一时段交替跑，负载 6–21（机器上同时在跑别的会话）。bench 程序在 scratchpad 里，不进仓库。

| 项目 | 改前 | 改后 |
|---|---|---|
| 63 MiB `Vec` 从空长大 8 次，footprint | 507–509 MiB，`drop` 后不变 | 65–66 MiB，`drop` 后 2–3 MiB |
| 同上，耗时 | 56–99 ms | 35–129 ms |
| 63 MiB `Vec::with_capacity` 8 次，footprint | 127 MiB，`drop` 后不变 | 64 MiB，`drop` 后 1 MiB |
| 同上，耗时 | 15–28 ms | 29–120 ms |
| 6 张 48 MiB PNG（ac7 探针），第 1 张、第 6 张后 footprint | 228–229、469 MiB | 179、227–228 MiB |
| 同上，每张耗时 | 196–468 ms | 186–340 ms |
| image_bench（4 种传法）每块 p50 | 204–469 µs | 183–443 µs |
| image_bench 最后一块 | 72–298 µs | 66–435 µs |
| image_bench 最慢的中间块 | 1.4–62 ms | 1.6–138 ms |
| scroll_bench，短行 / 80 字符的行 | 17–24 / 92–120 ns/行 | 18–26 / 98–169 ns/行 |
| sotty-render steady full，fps | 201–438 | 267–363 |
| sotty-render steady scroll，fps | 423–805 | 382–780 |

- 【实测】sotty-render 的 bench 从头到尾只有 1 次 ≥2 MiB 的分配（插桩计数），所以 render 两边的差别都是负载造成的噪声。scroll_bench 同理，它不分配大块。
- 【实测】最慢的中间块两边都会出现几十毫秒，改后最大的 138 ms 出现在负载 21 的那一次。
- 【推断】"8 次"那两行改后耗时更长、抖动更大，是因为每次都要新页（缺页清零），还要 `munmap`。系统 malloc 命中缓存时，这两步都省了。

## 代价

- **缺页清零**：大块每次都是新页，第一次写要缺页清零。系统 malloc 命中缓存时，复用的是已经在内存里的页。
- **释放变慢**【实测】：先写满再释放，单独测（负载约 10，3 次）：

  | 大小 | `System` 的 free | `munmap` |
  |---|---|---|
  | 4 MiB | ≤3 µs | 18–73 µs |
  | 16 MiB | ≤3 µs | 83–460 µs |
  | 64 MiB | ≤7 µs | 0.47–0.92 ms |
  | 256 MiB | ≤3 µs | 2.3–6.8 ms |

  image_bench 插桩（负载约 15）：释放 256–342 MiB 的块用了 1.9–11 ms。
- **图片的大块是在持终端锁时释放的**：
  - 【事实】IO 线程拿着终端锁调 `advance`（sotty-term `io.rs` 的 `handler.advance`）。`refresh_snapshot` 也在锁里调内核的 `snapshot`（sotty-appcore `pane.rs`）。
  - 【事实】图片数据是 `Arc<Vec<u8>>`，两处拿着它：内核的图片表，和快照里的 `ImagePlacement`。渲染端的解码任务排队、解码期间也拿着一份。哪一处最后放手，就在哪里 `munmap`：
    - 没显示过的图被替换、删除或挤掉时，最后放手的是内核，在 `advance` 里释放；
    - 显示着的图，最后放手的是快照：`snapshot` 整份重写 `snap.images` 时释放；
    - 解码线程最后放手时，在锁外释放。
  - 【实测】`free_lock` 探针（8192² 的图，传、同 id 替换、删除，各 3 次，负载 13–18）：替换和删除各释放一次 256 MiB，都在持锁时，不显示的在 `advance` 里，显示的在 `snapshot` 里。BigAlloc 每次 4–54 ms，同样的负载下 System 0.5–31 µs。
  - 【实测】不压缩的 PNG 按倍数增长时，原地接不上就搬家，也是在 `advance` 里持锁做的。
  - 【推断】持锁期间渲染线程拿不到快照，换一张大图、删一张大图会卡一到几帧。这一项比原来差，System 命中缓存时是 µs 级。
  - 加了后台释放以后重跑（3 次，负载 10–15）：持锁时的释放 BigAlloc 加后台线程是 42 ns–11 µs，不起后台线程是 2.1–41 ms，System 是 0.3–40 µs。
- **footprint 回落晚一点**【实测】：起了后台线程以后，小程序 `drop` 完马上读 footprint，还是 84–128 MiB；过 24–32 ms 后台线程还完，回到 2 MiB（grow）和 1 MiB（cap），和当场还的结果一样。紧凑的循环里，上一轮释放的块还没还掉，所以 8 轮中途的峰值是 127–128 MiB，当场还是 64–65 MiB。ac7 探针第 1 张、第 6 张后的 footprint 是 179、227 MiB，和当场还一样。
- **变大有时要搬**：后面的地址空着时原地接上（单独测从 64 KiB 倍增到 256 MiB，3 次合计 86–241 µs，搬 1–2 次，都在 2 MiB 以下）。后面被占了才搬，image_bench 插桩里搬一次 128–256 MiB 要 11–23 ms（负载约 15）。加原地接上之前，同样倍增到 256 MiB 要 41–56 ms、搬 8 次。单独测时，系统 malloc 合计 88–167 µs、搬 2 次，和现在差不多。
- 对齐超过一页的大块仍然走系统 malloc，原来的问题在这类块上还在。代码和依赖里有没有这样的分配，没有核对。

## PageBuf：终端页的格子数组（2026-10-26）

sotty-vt 的页（格子数组约 469 KiB，大屏幕上按行数算时更大）不走全局分配器，用 `sotty_alloc::PageBuf`。

- **为什么**【实测】：这个大小走系统 malloc，释放以后要过几秒才从 footprint 里扣掉。50 MiB 的 scrollback 改两次列数，1 s 以后 footprint 比内核账目多 27–45 MB（`crates/sotty-vt-difftest/examples/page_return.rs`）。scrollback 压缩以后省下的格子数组也一样不降。
- **做法**：
  - 新建时 `mmap`（全 0，`ZeroBits` 类型才收），缩小时尾部整页、释放时整块标 `MADV_FREE_REUSABLE`，当场不算 footprint。
  - 标过的映射放进进程级的池子，最多 `POOL_LIMIT`（64 MiB）地址空间（不是 footprint），超了 `munmap` 最早放进去的。比上限还大的一块直接 `munmap`。
  - 新建时从池子里拿容量够的最小一块：前面要用的一段标 `MADV_FREE_REUSE`，再清零；后面用不到的照样留着标记。系统收走了的页，再用时是 0，照样清零。
  - resize 期间（`sotty_alloc::recycling`，sotty-vt 的 `PageList::resize` 用）释放的先留在当前线程、不标，给同一次 resize 里后面新建的页。一样大时只清零；要的比它在用的部分大，多出来的一段标 `MADV_FREE_REUSE`；要的小，用不到的尾部标 `MADV_FREE_REUSABLE`。resize 结束时剩下的再标好放进池子。只用池子时每页一来一回两次 `madvise`，重排比直接复用慢。留着的最多 `SPARE_LIMIT`（4 MiB）：后面要的页可能比留着的都大、一块也用不上（400×120 的历史页拷成了大小正好的页，reflow 写的是整页），全留着的话改列数时 footprint 是 scrollback 的 2 倍（sotty-vt-compress.md §9.1）。多了的，比这次 resize 要过的最大一块小就当场 `munmap`（这次用不上，标进池子要一次 `madvise`，还会挤掉池子里早先的大块）；够大的标好放进池子。`page_buf_stats()` 的 `spare` 是留着的字节，`resident_peak` 是在用的加留着的峰值；`mapped`、`pool_hits`、`unmapped` 是累计新映射、从池子拿、当场还给系统的块数。这三个数对不上总账：`mapped` 在映射之前就加（映射失败时也算，随后 `handle_alloc_error`）；`unmapped` 只算 resize 里放不下、当场还掉的，挤出池子的和比池子上限还大、直接还掉的都不算。要对账得再加一个挤出去的计数，现在不加。
  - 别的 Unix 直接 `mmap`/`munmap`，不留池子；Unix 以外退回 `alloc_zeroed`。
- `page_buf_stats()` 给出在用的字节数、峰值、池子里的地址空间，以及直接复用 resize 里释放的数组的次数。格子数组不经过全局分配器，`sotty-vt/tests/resize_peak.rs` 把这部分加进峰值；`sotty-vt/tests/resize_faults.rs` 用复用次数检查重排走的是直接复用，不是池子。
- **测量**【实测】：SOTTY_LOCK_ALL，3 轮，每轮里三种构建轮流跑，loadavg 2.1–5.1。
  - 对照：main 9c394efa；nopool（PageBuf 释放就 `munmap`，不留池子）；现在的做法。门槛都是量之前写的。
  - 连续 resize：`resize_bench`，50 MiB，15 个来回，拖动（列数差 1）和列数减半。比值是每轮"现在 / main"的中位数，再取 3 轮的中位数。
    - 24 格里 21 格 ≤ 1.15（算上下面的复查重量）。80×24 是 1.00–1.09，400×120 的拖动是 0.90–1.11。
    - 第一次测量没过 1.15 门槛的两格都是 400×120 从 200 列变宽：common 1.28（main 1.65–1.90 ms，现在 2.10–2.24 ms），mixed 1.18。mixed 400→200 当时是 1.15，算过；复查重量以后改成没过，见下面。
    - 【推断】这两格慢的原因：400×120 的页按行数算是 793 KB，200 列的页是 480 KB。变宽时拿到的旧映射只有前 480 KB 在用，后面那段要先 `MADV_FREE_REUSE` 再写。
    - 这两格接受：绝对值多 0.3–0.4 ms，拖动一帧的预算是 16 ms；换来的是 footprint 从 25–57 MB 降到约 5 MB。以后要优化，方向是变宽时尽量拿刚好够大的映射。
    - nopool 是 main 的 1.41–2.90 倍。
    - 复查重量（2026-10-26，SOTTY_LOCK_ALL，两个锁槽开跑前都空着，loadavg 6.5–7.6，3 轮，只跑 400×120）：复查员在负载 6–7 下测到 mixed 400→200 是 1.16、1.18、1.28。这次对的是复查改完的 head（格子数组按页计数）。
      - mixed 400→200：3 轮 1.23、1.14、1.10，中位数 1.14，按量之前写的门槛（≤ 1.15）算过。但 head 按页计数以后 50 MiB 里少留 3.2% 的行（15820 行，main 16336 行），按每行折算是 1.17。所以这一格算没过：在门槛边上，换负载、换计数方式结果就翻。main 2.89–2.91 ms，head 3.20–3.58 ms。
      - 同一次跑出来的其他格只报，不改上面的结论。common 200→400 是 1.23，mixed 200→400 是 1.19，和上面没过的两格一致。common 拖动 400→399 是 1.15（3 轮 1.19、1.01、1.15，原来是 0.90），只有这一格和原来差得多，【待验证】是不是负载造成的。
      - 所以没过 1.15 的是 400×120 上半宽、全宽来回的三格。接受的理由和上面一样：多 0.3–0.7 ms，拖动一帧的预算是 16 ms。
  - 冷启动后第一次 resize：120×40 写满 50 MiB 改到 200 列再改回来。每轮起 5 个新进程，取中位数。
    - 改到 200 列：main 7.66–8.44 ms，现在 7.82–8.04 ms，比值 0.97。
    - 改回 120 列：main 6.43–6.61 ms，现在 6.59–6.71 ms，比值 1.02。
    - nopool 是 1.36 / 1.43。
  - footprint：最后一次 resize 以后 1 s，"footprint − 内核账目"。
    - main 25.4–57.5 MB；现在 5.4–5.6 MB（写满时 3.5 MB）；nopool 4.9 MB。
    - 池子里留着的是 21.1 MB 地址空间，不是 footprint：页都标成了 REUSABLE，内存紧张时系统可以直接收走。
    - 再拖一次（120 → 160 → 120，每步一列）以后 1 s：main 16.1–62.1 MB，现在 6.6–6.7 MB，池子 21.1 MB。
  - 写入吞吐：`page_alloc_bench`，6 份数据 × 6 种尺寸，没有一格 3 轮都低于 0.95。有单轮低于 0.95 的是 400×120 的 a_ascii（0.94）和 c_cjk（0.93）。a_ascii 另外单独跑了 5 轮，400×120 那一格是 0.98–1.12，30 个单轮比值里只有 120×40 的一轮是 0.94。
  - 只用池子、resize 里也每页 `madvise` 的版本（同样的条件另跑一次）：连续 resize 24 格里 23 格超标（1.15–1.69），冷启动 1.12 / 1.14。所以 resize 期间改成直接复用。
  - 【待验证】内存紧张、系统收走池子里的页以后，再拿出来用的情况没有造出来过。按代码，拿出来一律清零。

## 以后可以改的

- 搬家时不拷贝：macOS 上用 `mach_vm_remap` 把页表搬到新地址，Linux 上用 `mremap`。
- 想直接用 Mach 接口时，原地扩展可以换成 `mach_vm_allocate` 加 `VM_FLAGS_FIXED`，xzone 自己的 huge chunk 就是这么做的。【推断】效果和现在的提示地址 `mmap` 一样，只是失败时不用多映射一次、再还回去。
