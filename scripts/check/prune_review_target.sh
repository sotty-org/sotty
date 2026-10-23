#!/bin/bash
# 拿到一个槽后清掉该槽 target 的 debug、xcode 和 release 的中间产物：每个导出目录路径不同，deps 里旧产物一直堆着
# （2026-10-22 到过 29G）。两个槽各清各的：跑两次，或者 KELP_LOCK_ALL=1 时两个都清。
here=$(cd "$(dirname "$0")" && pwd)
[ -n "${KELP_LOCK_ALL:-}" ] || export KELP_LOCK_ANY=1
. "$here/take_lock.sh"
T=$KELP_TARGET; [ -n "${KELP_LOCK_ALL:-}" ] && T="$_kelp_root/review-target $_kelp_root/review-target-2"
for t in $T; do date; echo "prune $t"; rm -rf "$t/debug" "$t/xcode" "$t/release/deps" "$t/release/build" "$t/release/incremental"; done
df -h /System/Volumes/Data | tail -1
