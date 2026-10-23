# esctest-runner

在 PTY 里运行 [esctest2](https://github.com/ThomasDickey/esctest2)，被测的是内核本身：esctest 的输出喂给 kelp-vt（或 alacritty_terminal），内核的应答（DECRQCRA、CPR、DECRQM……）写回 PTY。不开窗口，也不需要 Kelp app。kelp-vt.md §8 d 的验收项"esctest 通过率 ≥ alacritty"用它来测。

**许可**：esctest2 是 GPL-2.0。我们只把它当外部程序运行：这里没有它的代码，没有翻译过来的代码，也不列它的测试名。它 clone 在 `experiments/.tools/` 下，不提交，不链接。分诊时可以读它的测试源码，弄清它期望什么；要修的行为和补的用例照 xterm 的 ctlseqs 和 xterm 源码（MIT-X11）写。

## 准备

```sh
git clone https://github.com/ThomasDickey/esctest2 experiments/.tools/esctest2
```

需要 `python3`（PATH 里的）。用过的版本：esctest2 2798f12、Python 3.13.15。

运行器是独立的 Cargo 项目，不在根 workspace 里（根 workspace 排除了 `experiments/`），根目录的 `cargo deny check licenses` 管不到它。改依赖以后在这个目录里用根目录的配置检查一遍：

```sh
cd experiments/esctest-runner
cargo deny --manifest-path Cargo.toml --config ../../deny.toml check licenses
```

## 运行

```sh
cd experiments/esctest-runner
cargo run --release -- --engine kelp
cargo run --release -- --engine alacritty
```

每个引擎的结果写在 `results/<engine>/`：

- `esctest.log`：esctest 的日志，失败的测试带 traceback；
- `summary.tsv`：每个测试一行，`测试名<TAB>结果<TAB>发没发 DECRQCRA`。
  - 结果：passed、failed、should-have-failed、known-bug、skipped 或 unfinished；
  - 第三列是 yes、no 或 `-`（不知道）：`--one-process` 时分不清是哪个测试发的；被 kill 或者没跑的测试没看到它全部的输出。`-` 的测试不算进下面的子集。

`results/` 不提交。比较两个引擎：

```sh
cargo run --release -- --compare results/kelp results/alacritty
```

打印全部测试上、和两边都没发 DECRQCRA 的测试上各通过几个，再列出 alacritty 通过而 kelp 没通过的测试。alacritty 没有 DECRQCRA，esctest 靠校验和读屏幕的测试它都超时失败，所以全部测试上的 alacritty 基线（2026-10-22 是 117）偏弱，不发 DECRQCRA 的子集上比才公平。

`--` 后面的参数原样交给 esctest，例如只跑一组：`cargo run --release -- -- --include=DECSET`。

## 怎么跑的

- **每个测试单独一个 esctest**：先在一个 esctest 里把全部测试跑一遍，从它的日志里拿到测试名，再给每个测试单独起一个 esctest（`--include=^名字$`），每次都配一个新的内核和新的 PTY。原因是一个测试中途失败时，没读走的应答还留在 PTY 里，同一个 esctest 里后面的测试一读应答就错位，接连失败（alacritty 在一个 esctest 里跑时 567 个只过 42 个，大部分是这样连锁失败的）。`--one-process` 只跑第一轮，快，但会有连锁失败。
- **颜色**：两个内核都用 xterm 的 256 色和 xterm 的默认前景、背景（黑字白底）。esctest 每个测试开头把 OSC 10、11 设成黑、白，认为 OSC 110、111 恢复出来的就是这两个。
- **屏幕**：80×25。esctest 每个测试开头都用 XTWINOPS 8 设成这个尺寸，两个内核都不支持改尺寸，一开始就用 80×25。
- **esctest 参数**：默认加 `--expected-terminal=xterm`、`--timeout=0.2`、`--xterm-checksum=334`、`--xterm-reverse-wrap=383`。
  - `--expected-terminal=xterm`：xterm 的已知问题按 esctest 的标注算 known-bug。标了 xterm 已知问题、但被测内核却通过的测试，esctest 记成失败（"Should have failed"），分诊时要单独看。
  - `--timeout=0.2`：内核当场应答，不需要等 esctest 默认的 1 s。不认识的查询会等满超时。
  - `--xterm-checksum=334`：esctest 默认按 xterm #279 以前的方式解读 DECRQCRA，空格子会被读成 0x10000。esctest 的 README 给 xterm 的设置是 `checksumExtension: 23` 配合这个参数，kelp 引擎照样设：`Terminal::set_checksum_default(23)`（不取负、不加属性、不省略空格、用完整码点，空格子按空格算）。
  - `--xterm-reverse-wrap=383`：esctest 默认按 xterm 383 以前的反向折行测（?45 不管软换行、能绕到底行）。xterm 383 起 ?45 只退进软换行的行，原来的行为挪到 ?1045；kelp-vt 和 libghostty 都照新的做。要按 esctest 原来的默认测，在 `--` 后面写 `--xterm-reverse-wrap=0`（`--` 后面给了同名参数，运行器就不加自己的默认值）。
  - `--` 后面给 `--action=list-known-bugs` 这类不跑测试的动作时，两种模式都以失败退出：没有测试结果，也没有计数行。`--one-process` 时清单本身在 esctest.log 里。
- **alacritty 引擎**：用 alacritty_terminal 0.26（Apache-2.0，普通依赖）。宿主该答的照 Alacritty app 的做法答：PtyWrite 写回，窗口尺寸按 80×25、格子 10×20 像素答，颜色查询用和 kelp 一样的颜色答；剪贴板读取两边都不答。alacritty 没有 DECRQCRA，靠校验和读屏幕的测试都会超时失败。
- **结果怎么认**：从 esctest 的日志里读。
  - esctest 报失败、traceback 是 "Should have failed" 的记成 should-have-failed：esctest 的已知问题清单里记着 xterm 这里会失败，被测内核却通过了。不算内核的错，分诊时单独看。
  - 记成 unfinished 的：esctest 没写结果就退出了（`--one-process` 时，如果 esctest 一个测试都没跑到就退出，summary.tsv 是空的）；超过 `--test-timeout`（默认 60 s）被 kill；应答写不进 PTY（多半是 EIO，esctest 那一侧已经关了）；`--deadline`（默认 3600 s）到了还没轮到。原因写在 esctest.log 里以 `esctest-runner: ` 开头的行上。有测试没跑完（被 kill、没写结果就退出）、`--one-process` 时 esctest 没写最后的计数行就退出（后面的测试一行都没有），或者总时限到了，也先写出 summary.tsv，第三列写 `-`，再以失败退出；只有列测试名的第一轮没跑完时，没有结果可写，直接报错。
  - 第一轮认出来的测试名个数要和 esctest 最后一行的计数（passed + known bugs + failed，跳过的算在 known bugs 里）对上，对不上就报错退出，免得漏掉测试。
  - DECRQCRA：运行器在 esctest 的输出里找 `CSI … * y`，找到就在日志里记一行。
- 没开的 esctest 选项：`--options`（xtermWinopsEnabled、disableWideChars、allowC2Controls）都没给；`--max-vt-level` 用默认的 5。
