#!/bin/bash
# 在导出的合并树上跑全量检查（fmt、clippy -D warnings、全部测试、cargo deny），结论写在日志最后一行 VERDICT。
# 先拿共享锁再 touch，退出时释放。第一步查锁文件和 manifest 一致（--locked：不加时导出目录里 cargo 会悄悄补锁文件）。
# 用法：scripts/check/run_checks.sh <目录> <日志> [quick]
# quick：合并没碰 kelp-core、kelp-vt、kelp-rec、Cargo.*、experiments/vt-bench/data 时用，跳过 kelp-vt-difftest（约 34 s）。
# 不是 quick 时要有 ghostty-vt 的产物：GHOSTTY_VT_DIR，没设就用主仓库的 experiments/.tools/ghostty-vt-out。
here=$(cd "$(dirname "$0")" && pwd)
dir=${1:?usage: run_checks.sh <dir> <log> [quick]}
log=${2:?usage: run_checks.sh <dir> <log> [quick]}
mode=${3:-}
case $log in /*) ;; *) log=$PWD/$log ;; esac
if [ "$mode" != quick ]; then
  if [ -z "${GHOSTTY_VT_DIR:-}" ]; then
    common=$(git -C "$here" rev-parse --path-format=absolute --git-common-dir 2>/dev/null)
    [ -n "$common" ] && GHOSTTY_VT_DIR=$(dirname "$common")/experiments/.tools/ghostty-vt-out
  fi
  [ -d "${GHOSTTY_VT_DIR:-}" ] || { echo "GHOSTTY_VT_DIR (${GHOSTTY_VT_DIR:-unset}) is not a directory; set it or pass quick" >&2; exit 2; }
  export GHOSTTY_VT_DIR
fi
KELP_LOCK_ANY=1 . "$here/take_lock.sh"
# 剩余空间不到 10G 不跑：每个导出目录都会在 target 里堆一套新的产物（README.md 的清理）。
free=$(df -g "$_kelp_root" | awk 'NR == 2 { print $4 }')
[ "${free:-0}" -ge 10 ] || { echo "only ${free:-?}G free; prune the review targets first" >&2; exit 2; }
export CARGO_TARGET_DIR=$KELP_TARGET CARGO_INCREMENTAL=0
cd "$dir" || exit 1
EX=""; [ "$mode" = quick ] && EX="--exclude kelp-vt-difftest"
# SKIP_TOUCH=1：同一个目录里换内容（git checkout 只改变了的文件的 mtime），只重编改过的 crate。
# 否则全部 touch：git archive 导出的 mtime 是提交时间，target 里更新的旧产物会被 cargo 当成新的。
[ "${SKIP_TOUCH:-}" = 1 ] || find . -type f -not -path "./target/*" -exec touch {} +
SECONDS=0
{
  cargo metadata --locked --offline --format-version 1 >/dev/null 2>&1; echo "locked $? (${SECONDS}s)"
  cargo fmt --all --check >/dev/null 2>&1; echo "fmt $? (${SECONDS}s)"
  cargo clippy --workspace --all-targets --all-features -- -D warnings > "$log.clippy" 2>&1; echo "clippy rc $?"; grep -E "^(warning|error)" "$log.clippy" | sort | uniq -c | head; echo "clippy done (${SECONDS}s)"
  perl -e 'alarm shift; exec @ARGV' 3000 cargo test --workspace $EX --all-features --no-fail-fast > "$log.test" 2>&1; echo "test rc $?"; grep -E "^test result|FAILED|panicked|^error" "$log.test" | awk '/test result/{p+=$4; f+=$6; next} {print} END {print "passed",p,"failed",f}'; echo "(${SECONDS}s)"

  # --- kelp-app（winit）：R1 删掉 kelp-app 以后，这一段整段删掉，结论那里的 clippy-app、test-app、release kelp-app 也一起删。
  # --all-features 会让 kelp-app 改用 alacritty 内核，所以另外按默认 feature 检查，覆盖产品实际编译的分支。
  cargo clippy -p kelp-app --all-targets -- -D warnings > "$log.clippy" 2>&1; echo "clippy-app rc $?"; grep -E "^(warning|error)" "$log.clippy" | sort | uniq -c | head; echo "clippy kelp-app default done (${SECONDS}s)"
  cargo test -p kelp-app --no-fail-fast > "$log.test-app" 2>&1; echo "test-app rc $?"; grep -E "^test result|FAILED|panicked|^error" "$log.test-app" | awk '/test result/{p+=$4; f+=$6; next} {print} END {print "kelp-app default passed",p,"failed",f}'; echo "(${SECONDS}s)"
  # 只有 release 会走 thin LTO 的链接（263ea603 起 debug 能链、release 不能链）。
  cargo build -p kelp-app --release >/dev/null 2>&1; echo "release kelp-app $? (${SECONDS}s)"
  # --- kelp-app 段结束

  cargo deny check licenses 2>&1 | tail -1
  # examples 里的断言（snapshot_bench 守着脏行数，b416dada 的回退就是它抓到的），release 约 1 s。
  cargo run -q -p kelp-vt --release --example snapshot_bench >/dev/null 2>&1; echo "snapshot_bench $? (${SECONDS}s)"
} > "$log" 2>&1
# 每步 cargo 的退出码单独记（rc 行）：被别人 kill 掉的 cargo 没有 error 行，只看 grep 会当成通过。
# 结论：任何一步非 0、有失败的 target（frame_bench 这种 harness=false 的没有 test result 行，只能靠 panicked 和 ^error）、
# clippy 有输出，都算失败，脚本退出 1。
bad=$(grep -E "panicked|^error|FAILED|^ *[0-9]+ (warning|error)|failed [1-9]|^(locked|fmt|release kelp-app|snapshot_bench) [1-9]|^(clippy|clippy-app|test|test-app) rc [1-9]" "$log")
lic=$(grep -c "licenses ok" "$log")
if [ -z "$bad" ] && [ "$lic" = 1 ] && grep -q "^snapshot_bench 0" "$log"; then echo "VERDICT ok" >> "$log"; exit 0; fi
echo "VERDICT FAIL" >> "$log"; exit 1
