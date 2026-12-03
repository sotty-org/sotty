#!/usr/bin/env bash
# sotty-render 与 render-proto 交错压测（只用离屏，不开窗口）。机器噪声在 ±10–15%，
# 所以每一轮里两边同一场景挨着跑，共 REPS 轮，由 summarize.py 取中位数并算比值（§8）。
# 用法: REPS=3 SECS=4 ./run.sh   结果: results/*.jsonl、results/load.tsv、results/summary.md
set -euo pipefail
cd "$(dirname "$0")"
REPS="${REPS:-3}"
SECS="${SECS:-4}"
ROOT="$(cd ../../.. && pwd)"
NEW="$ROOT/target/release/examples/render-bench"
# 原型用主仓库里已经构建好的二进制；在临时目录里运行，它写的 results/bench.jsonl 不会碰到仓库里的文件
PROTO="${PROTO:-$ROOT/experiments/render-proto/target/release/render-proto}"
[ -x "$PROTO" ] || PROTO="$(cd "$ROOT/../../sotty" 2>/dev/null && pwd)/experiments/render-proto/target/release/render-proto"
(cd "$ROOT" && cargo build -p sotty-render --release --example render-bench --offline 2>&1 | tail -1)
[ -x "$PROTO" ] || { echo "找不到 render-proto 二进制: $PROTO"; exit 1; }

mkdir -p results
rm -f results/new.jsonl results/proto.jsonl
printf 'round\ttime\tloadavg\tpower\n' > results/load.tsv
PROTO_DIR="$(mktemp -d)"
mkdir -p "$PROTO_DIR/results"

# 场景：名字、尺寸参数、内容模式
SCENARIOS=(
  "5k-full|--cols 400 --rows 120 --font-size 10 --offscreen 4800x2880|full"
  "200x50-full|--cols 200 --rows 50 --font-size 12 --offscreen 2800x1400|full"
  "200x50-line|--cols 200 --rows 50 --font-size 12 --offscreen 2800x1400|line"
  "5k-line|--cols 400 --rows 120 --font-size 10 --offscreen 4800x2880|line"
)

rss() { awk '/maximum resident set size/ {print $1}' "$1"; }

for r in $(seq 1 "$REPS"); do
  printf '%s\t%s\t%s\t%s\n' "$r" "$(date +%T)" "$(sysctl -n vm.loadavg | tr -d '{}')" "$(pmset -g batt | head -1 | sed "s/.*'\(.*\)'.*/\1/")" >> results/load.tsv
  for s in "${SCENARIOS[@]}"; do
    IFS='|' read -r name size mode <<< "$s"
    # 原型
    (cd "$PROTO_DIR" && /usr/bin/time -l "$PROTO" bench $size --mode "$mode" --secs "$SECS" --tag "$name" > log.txt 2>&1) || true
    tail -1 "$PROTO_DIR/results/bench.jsonl" | python3 -c "import json,sys; d=json.loads(sys.stdin.read()); d.update(round=$r, scenario='$name', rss=int('$(rss "$PROTO_DIR/log.txt")' or 0)); print(json.dumps(d))" >> results/proto.jsonl
    # 新渲染器
    /usr/bin/time -l "$NEW" steady $size --mode "$mode" --secs "$SECS" > "$PROTO_DIR/new.txt" 2>&1
    grep '^JSON ' "$PROTO_DIR/new.txt" | sed 's/^JSON //' | python3 -c "import json,sys; d=json.loads(sys.stdin.read()); d.update(round=$r, scenario='$name', rss=int('$(rss "$PROTO_DIR/new.txt")' or 0)); print(json.dumps(d))" >> results/new.jsonl
    echo "round $r $name done"
  done
  # 冷字形和启动只测新渲染器（原型的离屏模式会丢掉前 30 帧预热，测不到冷帧；也没有 emoji、符号场景）
  for kind in cjk emoji sym; do
    "$NEW" cold --kind "$kind" | grep '^JSON ' | sed 's/^JSON //' | python3 -c "import json,sys; d=json.loads(sys.stdin.read()); d.update(round=$r, scenario='cold-$kind'); print(json.dumps(d))" >> results/new.jsonl
  done
  "$NEW" cold --kind cjk --cols 400 --rows 120 --font-size 6 --offscreen 2800x1680 | grep '^JSON ' | sed 's/^JSON //' | python3 -c "import json,sys; d=json.loads(sys.stdin.read()); d.update(round=$r, scenario='cold-cjk-400x120'); print(json.dumps(d))" >> results/new.jsonl
  "$NEW" startup --cols 200 --rows 50 | grep '^JSON ' | sed 's/^JSON //' | python3 -c "import json,sys; d=json.loads(sys.stdin.read()); d.update(round=$r, scenario='startup'); print(json.dumps(d))" >> results/new.jsonl
done
rm -rf "$PROTO_DIR"
python3 summarize.py > results/summary.md
cat results/summary.md
