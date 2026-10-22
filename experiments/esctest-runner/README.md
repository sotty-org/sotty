# esctest-runner

在 PTY 里运行 [esctest2](https://github.com/ThomasDickey/esctest2)，被测的是内核本身：esctest 的输出喂给 kelp-vt（或 alacritty_terminal），内核的应答（DECRQCRA、CPR、DECRQM……）写回 PTY。不开窗口，也不需要 Kelp app。kelp-vt.md §8 d 的验收项"esctest 通过率 ≥ alacritty"用它来测。

**许可**：esctest2 是 GPL-2.0。我们只把它当外部程序运行：这里没有它的代码，没有翻译过来的代码，也不列它的测试名。它 clone 在 `experiments/.tools/` 下，不提交，不链接。分诊时可以读它的测试源码，弄清它期望什么；要修的行为和补的用例照 xterm 的 ctlseqs 和 xterm 源码（MIT-X11）写。

## 准备

```sh
git clone https://github.com/ThomasDickey/esctest2 experiments/.tools/esctest2
```

需要 `python3`（PATH 里的）。用过的版本：esctest2 2798f12、Python 3.13.15。

## 运行

```sh
cd experiments/esctest-runner
cargo run --release -- --engine kelp
cargo run --release -- --engine alacritty
```

每个引擎的结果写在 `results/<engine>/`：

- `esctest.log`：esctest 的日志，失败的测试带 traceback；
- `summary.tsv`：每个测试一行，`测试名<TAB>结果`，结果是 passed、failed、known-bug、skipped 或 unfinished。

`results/` 不提交。比较两个引擎：

```sh
join -t $'\t' results/kelp/summary.tsv results/alacritty/summary.tsv | awk -F'\t' '$2 != $3'
```

`--` 后面的参数原样交给 esctest，例如只跑一组：`cargo run --release -- -- --include=DECSET`。

## 怎么跑的

- **每个测试单独一个 esctest**：先在一个 esctest 里把全部测试跑一遍，从它的日志里拿到测试名，再给每个测试单独起一个 esctest（`--include=^名字$`），每次都配一个新的内核和新的 PTY。原因是一个测试中途失败时，没读走的应答还留在 PTY 里，同一个 esctest 里后面的测试一读应答就错位，接连失败（alacritty 在一个 esctest 里跑时 567 个只过 42 个，大部分是这样连锁失败的）。`--one-process` 只跑第一轮，快，但会有连锁失败。
- **屏幕**：80×25。esctest 每个测试开头都用 XTWINOPS 8 设成这个尺寸，两个内核都不支持改尺寸，一开始就用 80×25。
- **esctest 参数**：默认加 `--expected-terminal=xterm`、`--timeout=0.2`、`--xterm-checksum=334`。
  - `--expected-terminal=xterm`：xterm 的已知问题按 esctest 的标注算 known-bug。标了 xterm 已知问题、但被测内核却通过的测试，esctest 记成失败（"Should have failed"），分诊时要单独看。
  - `--timeout=0.2`：内核当场应答，不需要等 esctest 默认的 1 s。不认识的查询会等满超时。
  - `--xterm-checksum=334`：esctest 默认按 xterm #279 以前的方式解读 DECRQCRA，空格子会被读成 0x10000。esctest 的 README 给 xterm 的设置是 `checksumExtension: 23` 配合这个参数，kelp 引擎照样设：`Terminal::set_checksum_default(23)`（不取负、不加属性、不省略空格、用完整码点，空格子按空格算）。
- **alacritty 引擎**：用 alacritty_terminal 0.26（Apache-2.0，普通依赖）。宿主该答的照 Alacritty app 的做法答：PtyWrite 写回，窗口尺寸按 80×25、格子 10×20 像素答，颜色查询用和 kelp 一样的 xterm 调色板答；剪贴板读取两边都不答。alacritty 没有 DECRQCRA，靠校验和读屏幕的测试都会超时失败。
- 没开的 esctest 选项：`--options`（xtermWinopsEnabled、disableWideChars、allowC2Controls）都没给；`--max-vt-level` 用默认的 5。
