#!/usr/bin/env bash
# Sotty render-proto 运行脚本：构建 -> 可视模式截图 -> 一组压测（每次几秒自动退出）。
# 用法:
#   ./run.sh            全部（截图 + 压测）
#   ./run.sh show       只跑可视模式并截图
#   ./run.sh bench      只跑压测
#   REPS=3 SECS=5 ./run.sh bench
# 结果: results/bench.jsonl（每次运行一行 JSON）、results/mem.tsv（/usr/bin/time -l 内存）、results/*.log
set -euo pipefail
cd "$(dirname "$0")"

REPS="${REPS:-2}"
SECS="${SECS:-4}"
BIN=./target/release/render-proto
WHAT="${1:-all}"

cargo build --release --offline 2>&1 | tail -1
mkdir -p results

# 用 /usr/bin/time -l 包一层，记录内存（max RSS / peak memory footprint）
run() {
  local tag="$1"; shift
  local log="results/${tag}.log"
  /usr/bin/time -l "$BIN" "$@" --tag "$tag" >"$log" 2>&1 || { echo "!! $tag 失败，见 $log"; return 0; }
  local rss peak
  rss=$(awk '/maximum resident set size/ {print $1}' "$log")
  peak=$(awk '/peak memory footprint/ {print $1}' "$log")
  printf '%s\t%s\t%s\n' "$tag" "$rss" "$peak" >>results/mem.tsv
  grep -E '^==|^首帧' "$log" | sed "s/^/[$tag] /" | cut -c1-260
}

if [[ "$WHAT" == all || "$WHAT" == show ]]; then
  echo "== 可视模式（约 3 秒）=="
  run show show --secs 3 --out screenshot.png
fi

if [[ "$WHAT" == all || "$WHAT" == bench ]]; then
  rm -f results/bench.jsonl
  printf 'tag\tmax_rss_bytes\tpeak_footprint_bytes\n' >results/mem.tsv
  for r in $(seq 1 "$REPS"); do
    # 1. 最坏情况：每帧整屏随机字符 + truecolor 前景/背景 + 随机粗斜体
    run "full-200x50-r$r"      bench --cols 200 --rows 50  --font-size 12 --mode full  --secs "$SECS"
    run "full-400x120-r$r"     bench --cols 400 --rows 120 --font-size 6  --mode full  --secs "$SECS"
    # 2. 混合内容（ASCII + 常用汉字 + emoji，宽字符）
    run "mixed-200x50-r$r"     bench --cols 200 --rows 50  --font-size 12 --mode mixed --secs "$SECS"
    run "mixed-400x120-r$r"    bench --cols 400 --rows 120 --font-size 6  --mode mixed --secs "$SECS"
    # 3. 只有一行变化（模拟打字）：有/无行级 damage tracking
    run "line-200x50-dmg-r$r"   bench --cols 200 --rows 50  --font-size 12 --mode line --secs "$SECS"
    run "line-200x50-nodmg-r$r" bench --cols 200 --rows 50  --font-size 12 --mode line --secs "$SECS" --no-damage
    run "line-400x120-dmg-r$r"  bench --cols 400 --rows 120 --font-size 6  --mode line --secs "$SECS"
    run "line-400x120-nodmg-r$r" bench --cols 400 --rows 120 --font-size 6 --mode line --secs "$SECS" --no-damage
  done
  # 4. 每帧都 device.poll(Wait)：测提交到 GPU 完成的耗时
  run "full-200x50-gpusync"  bench --cols 200 --rows 50  --font-size 12 --mode full --secs "$SECS" --gpu-sync
  run "full-400x120-gpusync" bench --cols 400 --rows 120 --font-size 6  --mode full --secs "$SECS" --gpu-sync
  # 5. vsync 对照（Fifo）
  run "full-200x50-fifo"     bench --cols 200 --rows 50  --font-size 12 --mode full --secs "$SECS" --present fifo
  # 6. 离屏 5K（4800x2880，无 present，每帧等 GPU 完成）：内置屏放不下 400x120 的真实 5K 窗口
  run "offscreen-400x120-5k" bench --cols 400 --rows 120 --font-size 10 --mode full  --secs "$SECS" --offscreen 4800x2880 --out results/offscreen-5k.png
  run "offscreen-400x120-5k-mixed" bench --cols 400 --rows 120 --font-size 10 --mode mixed --secs "$SECS" --offscreen 4800x2880
  run "offscreen-200x50"     bench --cols 200 --rows 50  --font-size 12 --mode full  --secs "$SECS" --offscreen 2800x1400
  # 7. 首次遇到大量新字形：每帧 5000 / 24000 个不同汉字（前几帧全是冷字形）
  run "cjk-200x50"           bench --cols 200 --rows 50  --font-size 12 --mode cjk --secs 3
  run "cjk-400x120"          bench --cols 400 --rows 120 --font-size 6  --mode cjk --secs 3
  echo "完成: results/bench.jsonl results/mem.tsv"
fi
