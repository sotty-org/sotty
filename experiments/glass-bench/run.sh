#!/usr/bin/env bash
# glass-bench 运行脚本（docs/research/liquid-glass.md §5）。会一个接一个地开窗口、抢焦点，
# 只在安静窗口里由用户手动运行，运行期间不要用这台机器。
#
# 用法:
#   ./run.sh                     5 种配置 × 3 种状态 × REPS 次，顺序打乱
#   REPS=1 SECS=20 ./run.sh      先快速试一遍
#   POWER=1 ./run.sh             同时用 powermetrics 记 GPU 和整机功耗（要 sudo，开始时输一次密码）
#   CONFIGS="A B" STATES=full ./run.sh
# 结果: results/<时间>/runs.jsonl（每次运行一行）、*.log、*.power.txt；最后打印 summarize.py 的汇总
set -euo pipefail
cd "$(dirname "$0")"

REPS="${REPS:-3}"
SECS="${SECS:-60}"
WARMUP="${WARMUP:-5}"
CONFIGS="${CONFIGS:-A B C D E}"
STATES="${STATES:-idle spinner full}"
POWER="${POWER:-0}"
OUT="results/$(date +%Y%m%d-%H%M%S)"

mkdir -p target "$OUT"
xcrun swiftc -O -target arm64-apple-macos26.0 -o target/glass-bench main.swift
./target/glass-bench --check

power_src=$(pmset -g batt | head -1 | sed -E "s/.*'(.*)'.*/\1/")
echo "电源: ${power_src}；结果写到 $OUT"
if [ "$POWER" = 1 ]; then
  sudo -v
  # sudo 的凭据默认 5 分钟过期，整轮要跑很久：后台每分钟续一次，脚本退出时停掉
  while true; do sudo -n true; sleep 60; done &
  keepalive=$!
  trap 'kill "$keepalive" 2>/dev/null' EXIT
fi

WS=$(pgrep -x WindowServer)
# ps 的 cputime 是 [[h:]m]m:ss.xx，换成秒
cpu_secs() {
  ps -o cputime= -p "$1" | awk -F: '{s=0; for (i=1; i<=NF; i++) s = s*60 + $i; print s}'
}

# 打乱顺序：每行 "config state rep"
order=$(python3 -I -c '
import random, sys
cs, ss, reps = sys.argv[1].split(), sys.argv[2].split(), int(sys.argv[3])
runs = [(c, s, r) for r in range(reps) for c in cs for s in ss]
random.shuffle(runs)
for c, s, r in runs: print(c, s, r)
' "$CONFIGS" "$STATES" "$REPS")

total=$(echo "$order" | wc -l | tr -d ' ')
n=0
while read -r config state rep; do
  n=$((n + 1))
  tag="$config-$state-$rep"
  echo "[$n/$total] $tag"
  log="$OUT/$tag.log"
  ./target/glass-bench --config "$config" --state "$state" --seconds "$SECS" --warmup "$WARMUP" \
    --out "$OUT/$tag.json" >"$log" 2>&1 &
  app=$!
  until grep -q MEASURE_START "$log" 2>/dev/null; do
    kill -0 "$app" 2>/dev/null || { echo "!! $tag 提前退出，见 $log"; continue 2; }
    sleep 0.1
  done
  ws0=$(cpu_secs "$WS")
  pm=""
  if [ "$POWER" = 1 ]; then
    sudo powermetrics --samplers cpu_power,gpu_power -i 1000 -n "$SECS" >"$OUT/$tag.power.txt" 2>&1 &
    pm=$!
  fi
  sleep "$SECS"
  ws1=$(cpu_secs "$WS")
  wait "$app" || true
  [ -n "$pm" ] && wait "$pm" || true
  python3 -I -c '
import json, sys
r = json.load(open(sys.argv[1]))
r["rep"] = int(sys.argv[2])
r["windowserver_cpu_pct"] = (float(sys.argv[4]) - float(sys.argv[3])) / float(sys.argv[5]) * 100
r["power_source"] = sys.argv[6]
print(json.dumps(r, sort_keys=True))
' "$OUT/$tag.json" "$rep" "$ws0" "$ws1" "$SECS" "$power_src" >>"$OUT/runs.jsonl"
  sleep 5
done <<<"$order"

python3 -I summarize.py "$OUT"
