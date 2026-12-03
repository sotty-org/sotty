# crates/sotty-vt：终端内核

根目录 AGENTS.md 的规则都适用。下面是只在这里用得上、以前出过事的规则。

## difftest

- sotty-vt-difftest 拿 Sotty 和 ghostty-vt 的结果对比，需要 ghostty-vt 的产物。
- 在 worktree 或导出目录里跑之前，设 `GHOSTTY_VT_DIR`，指向**主仓库**的 `experiments/.tools/ghostty-vt-out`。
  - 没设时，build.rs 会去找 crate 旁边的 `../../experiments/.tools/ghostty-vt-out`。这个目录被 gitignore 了，worktree 和导出目录里都没有，于是整个 workspace 的测试都编不过。
  - 重新生成这个目录要跑 `experiments/vt-bench/build-ghostty.sh`，需要 Zig。不要为了跑测试去重新生成。
- 交差前跑 workspace `--all-features` 的 clippy 和测试，看 passed 的数字，不要只看退出码。

## esctest2

- esctest2 是 GPL-2.0。只能当黑盒运行，可以读它的测试源码来理解它在测什么，但不能拷贝代码，也不能对着它的代码翻译成 Rust。
- 说"esctest 没有某组测试"之前，先在 summary.tsv 和 esccmd 的名字里 grep。名字常常和直觉不一样，比如 XTSAVE 在那里叫 XTERM_SAVE。

## 提方案之前

- 先读 `docs/design/sotty-vt.md` 的附录。那里记着 M0–M2 试过的做法和测出来的数字，有几种思路已经试过、被否掉了。
- 性能方面的结论要有数字，并写明在什么条件下测的。
