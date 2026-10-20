# parser：vendor 自 vte 0.15.0

来源：<https://github.com/alacritty/vte>，crates.io `vte` 0.15.0，版权 Copyright (c) 2016 Joe Wilm。上游是 Apache-2.0 OR MIT 双许可，按 AGENTS.md 的规则 **Kelp 选 MIT 使用**，许可全文见同目录的 `LICENSE-MIT`。上游没有 NOTICE 文件。

- `mod.rs` 是上游的 `src/lib.rs`，`params.rs` 原样拷贝。
- 导入时只做了机械调整：去掉 no_std 分支（包括 `arrayvec` 和三个只在 no_std 下跑的测试）、去掉 `ansi` 模块（kelp-vt 自己做 dispatch）、去掉只在 no_std 下有意义的 const 泛型 `Parser<OSC_RAW_BUF_SIZE>`。
- 每个文件头写明了来源和版权；和上游不同的地方都标了 `Kelp:` 注释。
- 之后的改动每个是一个独立提交，便于跟上游对比、以后向上游提 PR。补丁清单和理由见 `docs/design/kelp-vt.md` §2.2。

| 补丁 | 内容 |
|---|---|
| P-1 | `Perform::print_str`：ground 状态把一整段不含控制字符的文本一次交出去 |
| P-2 | APC：`apc_start` / `apc_put` / `apc_end`，不再直接丢弃 |
| P-3 | OSC 长度上限：超过 `Parser::set_osc_limit` 设定的字节数，整条 OSC 丢弃。顺带修了上游丢掉第 16 个 `;` 之后内容的问题：最后一个参数保留后面的分号 |
| P-4 | UTF-8 环境里落单的 8 位 C1 字节（0x80–0x9F）和其他非法字节一样打印 U+FFFD，不再当 C1 控制字符执行（libghostty 的做法） |
| P-5 | 修两个跨块 UTF-8 的 bug（**上游 vte 0.15.0 也有**，fuzz 发现）：① 被切开的字符补全时，缓冲区里如果还拼进了后面的完整字符，只打印了第一个，却把后面的字节也算作已处理，于是丢字（`я,мир` 在 я 中间切开，逗号丢了）；② 跨块拼出来的 UTF-8 编码 C1 控制字符（`c2 \| 9f`）被当字符打印，改成和整段到达时一样走 `execute` |

同步上游：对比 `vte` 新版本的 `src/lib.rs` 和这里的导入提交（`git log -- crates/kelp-vt/src/parser`），把上游的改动重新应用到当前文件。

已知代价【事实，`examples/parser_bench.rs` 实测，机器负载很高，±15%】：只实现 `print`、不实现 `print_str` 的 performer，比上游慢约 10–17%（多了一遍按字节扫描控制字符）。kelp-vt 的内核实现了 `print_str`，不受影响。
