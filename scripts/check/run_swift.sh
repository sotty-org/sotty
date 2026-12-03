#!/bin/sh
# 在导出的目录里跑 Swift 单元测试（scripts/macos-test.sh，带 xctest 的超时），用临时 HOME。
# 用法：scripts/check/run_swift.sh <目录> <日志>；日志最后一行是 "exit <退出码>"。
# 拿锁后先 touch 导出目录的全部源文件：git archive 导出的 mtime 是提交时间，共享 target 里更新的旧产物会被 cargo 当成新的。
# RUSTUP_HOME、CARGO_HOME 用真实目录：HOME 换成临时目录以后，cargo 找不到工具链。
here=$(cd "$(dirname "$0")" && pwd)
dir=${1:?usage: run_swift.sh <dir> <log>}
log=${2:?usage: run_swift.sh <dir> <log>}
case $log in /*) ;; *) log=$PWD/$log ;; esac
SOTTY_LOCK_ANY=1 . "$here/take_lock.sh"
free=$(df -g "$_sotty_root" | awk 'NR == 2 { print $4 }')
[ "${free:-0}" -ge 10 ] || { echo "only ${free:-?}G free; prune the review targets first" >&2; exit 2; }
find "$dir" -type f -not -path "*/target/*" -exec touch {} +
H=$(mktemp -d "${TMPDIR:-/tmp}/sotty-swifthome.XXXX")
cd "$dir" && env RUSTUP_HOME="$HOME/.rustup" CARGO_HOME="$HOME/.cargo" HOME="$H" XDG_CONFIG_HOME="$H/.config" XDG_STATE_HOME="$H/.state" \
  CARGO_TARGET_DIR="$SOTTY_TARGET" CARGO_BUILD_JOBS=4 sh scripts/macos-test.sh > "$log" 2>&1
rc=$?; echo "exit $rc" >> "$log"
rm -rf "$H"; exit $rc
