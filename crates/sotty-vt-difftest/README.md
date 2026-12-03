# sotty-vt-difftest

差分测试：把同一段字节流喂给 sotty-vt 和参照内核，归一化后逐项比较屏幕状态。设计见 `docs/design/sotty-vt.md` §6。

**只用于测试，不进产品构建。**

## 参照内核和许可

| 参照 | 怎么接入 | 许可 |
|---|---|---|
| libghostty-vt（Ghostty @ `765ea37`，主参照） | 静态链接 `libghostty-vt.a`；绑定由 bindgen 在构建时从 Ghostty 的 C 头文件 `include/ghostty/vt.h` 生成，不手写、不入库。只在打开 `ghostty` feature 时编译 | MIT，Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors，全文见 `LICENSE-GHOSTTY` |
| alacritty_terminal 0.26.0（辅助参照） | 普通 crates.io 依赖，没有拷贝任何代码 | Apache-2.0（crate 自带许可，没有 NOTICE 文件） |

`build.rs` 里"把 `.a` 单独拷到 `OUT_DIR` 再链接、额外链接 `-lc++`"的做法来自 `experiments/vt-bench/build.rs`（Sotty 自己写的）。

## 用法

```bash
cargo test -p sotty-vt-difftest                    # 只有 alacritty
cargo test -p sotty-vt-difftest --features ghostty # 加上 libghostty-vt
```

vt-bench 负载的对比测试需要 `experiments/vt-bench/data/`（用 `experiments/vt-bench` 的 `gen` 生成，或设环境变量 `SOTTY_VT_BENCH_DATA`）；找不到时测试会跳过并打印提示。

每次比较（dump）和每次 resize 之后，sotty 这一侧还会检查 sotty-vt 的内部约定（`Terminal::check_invariants`，sotty-vt 的 `invariants` feature）：旁表和格子的标记一一对应、行标志、超链接 id 还在表里、宽字符成对、光标和边距在屏内等。屏幕内容看不出来的错（旁表里的孤儿项、丢了行标志）靠它查。每页空闲槽位是不是空白这一项默认不扫，太慢（整个 difftest 慢一倍多）；要扫的时候设环境变量：

```bash
SOTTY_DIFFTEST_FREE_SLOTS=1 cargo test -p sotty-vt-difftest --features ghostty
```

一个测试卡住（变异检查里常见的死循环）时，看门狗（`src/watchdog.rs`）在 300 s 后打印测试名、卡住的随机用例的种子和编号，然后终止进程。随机用例从每一例开始计时，其余测试从第一次建终端开始计时。时限用 `SOTTY_DIFFTEST_CASE_TIMEOUT`（秒）改。

## 比较什么

`Dump` 是归一化后的屏幕：每个格子的文本（整个 grapheme cluster）、宽字符标记、样式（前景、背景、下划线颜色、属性），每行的软换行标记，光标位置、pending wrap、可见性，主屏还是 alt screen，scrollback 行数。

归一化规则：

- 空格子：从没写过的格子和写入了空格的格子都当成空文本。
- 空格子只比较背景色：擦除时只有背景色有意义（BCE），其他属性各家处理不同。
- 颜色：SGR 30–37、90–97 和 38;5;n 都归一成调色板索引；"默认色"单独一类。
- 各参照不支持的属性不参与比较（`Reference::style_mask`）：例如 alacritty 不记录 blink 和 overline。
