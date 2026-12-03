# 合并前的检查

orchestrator 和复查员在导出的合并树上跑这些脚本。几个会话共用一台机器，所以编译要拿锁。

## 共享编译锁

- 锁和两个 review target 放在 `${SOTTY_REVIEW_ROOT:-$HOME/Library/Caches/sotty-review}` 下，不存在会自动建。放在 Caches 是因为 Time Machine 默认不备份它，两个 target 加起来有几十 G：
  - 1 号槽：`review-target.lock`，用 `review-target`；
  - 2 号槽：`review-target-2.lock`，用 `review-target-2`。
- 自己写的脚本用 source 拿锁，退出时自动释放：
  - `SOTTY_LOCK_ANY=1 . scripts/check/take_lock.sh`：只看对错的检查用这种，拿任意一个空槽。拿到以后 `CARGO_TARGET_DIR` 必须设成 `$SOTTY_TARGET`。
  - `SOTTY_LOCK_ALL=1 . scripts/check/take_lock.sh`：计时测量用这种，两个槽都拿，并且要等 1 分钟 loadavg 低于 8 再开始。
  - 什么都不设：只拿 1 号槽，是老写法。
- 锁目录里没有 pid 文件的，可能是别人用裸 `mkdir` 拿的锁（`experiments/frame-bench/run.sh`）。不要删，报告给 orchestrator。
- 只看对错的检查，1 分钟 loadavg（`sysctl -n vm.loadavg` 的第一个数）低于 16 就可以开跑。
- 停自己的任务要按 PID 停，不要 `pkill -f cargo`，别的会话也在跑 cargo。

## 跑检查

- 全量：`scripts/check/run_checks.sh <导出目录> <日志>`。依次跑 fmt、`--locked`、workspace `--all-features` 的 clippy `-D warnings`、全部测试、`cargo deny check licenses` 和 snapshot_bench。
- quick：在最后加一个参数 `quick`，测试会跳过 sotty-vt-difftest（约 34 s）。合并没有碰 sotty-core、sotty-vt、sotty-rec、`Cargo.*`、`experiments/vt-bench/data` 时才能用。
- 两种都要 ghostty-vt 的产物，quick 也要（`--all-features` 的 clippy 照样编 difftest）：
  - 先看 `GHOSTTY_VT_DIR`；
  - 没设就从脚本所在的仓库推出主仓库的 `experiments/.tools/ghostty-vt-out`；
  - 两样都没有就退出，不跑。
- Swift：`scripts/check/run_swift.sh <导出目录> <日志>`。
  - 跑的是 `scripts/macos-test.sh`，xctest 超过 10 分钟就由 `scripts/xctest-watchdog.sh` 停掉。
  - HOME 和 XDG_* 用临时目录，RUSTUP_HOME 和 CARGO_HOME 用真实目录。
- 导出：
  1. `git merge-tree --write-tree main <分支>` 算出合并树；
  2. `git archive <树> | tar -x -C <空目录>` 导出。
- 两个脚本拿锁后都会 touch 全部源文件：git archive 导出的 mtime 是提交时间，target 里更新的旧产物会被 cargo 当成新的。在同一个目录里换内容时，设 `SKIP_TOUCH=1`。

## 怎么判断通过

- 看日志最后一行，`VERDICT ok` 才算过。脚本的退出码和它一致。
- 只看 `passed N failed 0` 不够。`harness = false` 的目标（ffi、frame_bench）不进 passed 计数，失败时只留下 `panicked` 或 `^error` 的行。所以 `grep -E 'panicked|^error'` 也要是空的。
- 每一步 cargo 的退出码单独记一行 `rc`：cargo 被别人 kill 掉时不会输出 error 行。
- 报告要写 passed 和 failed 的数字，以及跑的是哪棵树。

## 地址和线程相关的测试

- 涉及 mmap、地址或线程时序的测试，偶尔失败一次说明不了问题。
- 报告前对照 main 循环跑 15 次。
- 变异测试多出来的失败如果在 main 上也会出现，就是偶发，不算变异被抓到。

## 磁盘

- 剩余空间不到 10G 时两个脚本都会退出，不跑，先清理。
- 每个导出目录的路径都不一样，target 里的旧产物会一直堆着（2026-10-22 堆到过 29G）。
- 清理：`scripts/check/prune_review_target.sh`，会在锁里删掉一个槽的 debug、xcode 和 release 的中间产物。两个槽都要清，就加 `SOTTY_LOCK_ALL=1`。
- 全量检查前先看一眼 `df -h /`。
