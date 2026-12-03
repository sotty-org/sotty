# parser：vendor 自 vte 0.15.0

来源：<https://github.com/alacritty/vte>，crates.io `vte` 0.15.0，版权 Copyright (c) 2016 Joe Wilm。上游是 Apache-2.0 OR MIT 双许可，按 AGENTS.md 的规则 **Sotty 选 MIT 使用**，许可全文见同目录的 `LICENSE-MIT`。上游没有 NOTICE 文件。

- `mod.rs` 是上游的 `src/lib.rs`，`params.rs` 是上游的 `src/params.rs`（P-8 加了两个函数）。`handoff.rs` 是 Sotty 自己写的。
- 导入时只做了机械调整：去掉 no_std 分支（包括 `arrayvec` 和三个只在 no_std 下跑的测试）、去掉 `ansi` 模块（sotty-vt 自己做 dispatch）、去掉只在 no_std 下有意义的 const 泛型 `Parser<OSC_RAW_BUF_SIZE>`。
- 每个文件头写明了来源和版权；和上游不同的地方都标了 `Sotty:` 注释。
- 之后的改动每个是一个独立提交，便于跟上游对比、以后向上游提 PR。补丁清单和理由见 `docs/design/sotty-vt.md` §2.2。

| 补丁 | 内容 |
|---|---|
| P-1 | `Perform::print_str`：ground 状态把一整段不含控制字符的文本一次交出去 |
| P-2 | APC：`apc_start` / `apc_put` / `apc_end`，不再直接丢弃 |
| P-3 | OSC 长度上限：超过 `Parser::set_osc_limit` 设定的字节数，整条 OSC 丢弃。顺带修了上游丢掉第 16 个 `;` 之后内容的问题：最后一个参数保留后面的分号 |
| P-4 | UTF-8 环境里落单的 8 位 C1 字节（0x80–0x9F）和其他非法字节一样打印 U+FFFD，不再当 C1 控制字符执行（libghostty 的做法） |
| P-5 | 修两个跨块 UTF-8 的 bug（**上游 vte 0.15.0 也有**，fuzz 发现）：① 被切开的字符补全时，缓冲区里如果还拼进了后面的完整字符，只打印了第一个，却把后面的字节也算作已处理，于是丢字（`я,мир` 在 я 中间切开，逗号丢了）；② 跨块拼出来的 UTF-8 编码 C1 控制字符（`c2 \| 9f`）被当字符打印，改成和整段到达时一样走 `execute` |
| P-6 | ground 状态整段文本的 UTF-8 校验从 `str::from_utf8` 换成 `simdutf8::compat::from_utf8`（MIT OR Apache-2.0，按 MIT），错误给出的 `valid_up_to`、`error_len` 和 std 一样，后面的处理不变。跨块拼字符（`advance_partial_utf8`）最多 4 字节，仍用 std |
| P-7 | DCS 正文（passthrough 状态）里的 0x80–0xFF 全部交给 `put`，0x9C 不再当 ST，DCS 只在 ESC、CAN、SUB 处结束（和 APC 一样，也和 libghostty 一样）。上游把 0x9C 当 ST、其余高字节丢掉，正文里的 UTF-8 会被截断（"Ü" 是 0xC3 0x9C）。上游的 `parse_dcs`、`dcs_reset` 两个测试原来用 0x9C 结尾，改成 `ESC \`。代价：用 8 位 ST 结束的 DCS 不再结束，后面的正文一直被当成 DCS 吞掉，直到下一个 ESC（libghostty 一样，`parse_table.zig` 259 行的注释） |
| P-8 | 升级交接要导出、导入解析器的状态（`crate::handoff`）：新加 `handoff.rs`（Sotty 自己的代码），`Params` 加 `raw`、`from_raw`。只写用到的部分（参数、intermediates、半个 UTF-8 字符），导入时检查长度和 OSC 参数的边界，超过新上限的 OSC 截断并标为溢出。解析逻辑不变 |

同步上游：对比 `vte` 新版本的 `src/lib.rs` 和这里的导入提交（`git log -- crates/sotty-vt/src/parser`），把上游的改动重新应用到当前文件。

已知代价【事实，`examples/parser_bench.rs` 实测，机器负载很高，±15%】：只实现 `print`、不实现 `print_str` 的 performer，比上游慢约 10–17%（多了一遍按字节扫描控制字符）。sotty-vt 的内核实现了 `print_str`，不受影响。

P-6 的依据【事实】：
- xctrace 采样 c_cjk（2027 开），`core::str::from_utf8` 占 self 时间的 17.4%，全部来自 `advance_ground` 这一处；格子旁表的堆操作只占 3.5–5%。
- 微基准（按 `advance_ground` 的切法：每块到下一个 ESC 为止整段校验，7 轮中位数，GB/s）：

  | 数据 | std | simdutf8 compat | simdutf8 basic，失败再用 std |
  |---|---:|---:|---:|
  | c_cjk，64 KiB 块 | 2.04 | 30.06 | 3.15 |
  | c_cjk，4 KiB 块 | 1.95 | 25.91 | 3.16 |
  | c_cjk 去掉 emoji 簇，64 KiB 块 | 1.90 | 27.46 | 3.25 |
  | a_ascii，64 KiB 块 | 62.4 | 77.2 | 79.1 |
  | a_ascii，4 KiB 块 | 52.7 | 77.8 | 77.9 |
  | d_tui（每段平均 22 字节） | 2.78 | 2.81 | 2.82 |

  basic 本身更快，但 c_cjk 里 77% 的段在块尾切断了多字节字符，校验失败，要用 std 整段重来一遍，所以只快 1.5 倍。短于 64 字节的段 simdutf8 用标量实现，d_tui 几乎不变。
- 一致性：`tests/utf8_validate.rs` 拿 std 当参照比较 Ok/Err、`valid_up_to`、`error_len`：2 字节以内穷举，3、4 字节按分界字节穷举，非法和截断序列放在 1–300 字节和 2048、4096、65536 附近长度的合法前缀之后（跨 64 字节分块边界），64 KiB 块尾切断多字节字符，加随机字节和改坏的合法文本。c_cjk、d_tui、a_ascii 按 1、7、4096、65536 字节切块后逐段比较也全部一致（`segments_of_a_file`，要用 `SOTTY_UTF8_FILE` 指定文件）。
- 【限制】以上都只在这台机器（aarch64，NEON）上跑过。x86 的 AVX2、SSE 4.2 路径（运行时检测）这里测不到，等 Windows/Linux CI 覆盖。
- 【推断，没做】校验和 `print_unicode` 的解码各走一遍，合成一遍可以不加依赖，但要改 `Perform` 的接口或在内核里重写校验，先不做。
- 测量噪声：跑 vt-bench 时进程会在 S 核和 E 核之间迁移，macOS 上又不能把进程绑在某个核上，所以吞吐数字只比较同一轮里交错跑的结果。用 `taskpolicy` 或 QoS user-interactive 让它尽量留在性能核上，能不能减小噪声【待验证，下一个测量窗口里和不加时对比】。P-6 在 vt-bench 上的数字也等那个窗口。

