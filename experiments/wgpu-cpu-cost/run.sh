#!/bin/sh
# 用 Time Profiler（xctrace，需要完整 Xcode）给离屏 render-bench 采样，把主线程每帧的 CPU 时间
# 按阶段（begin_frame / pane / present / poll）和归属（sotty-render / wgpu / wgpu-hal / Metal 驱动）汇总。
# 不开窗口。用法：在仓库根目录跑 sh experiments/wgpu-cpu-cost/run.sh [line|full]
set -eu
mode=${1:-line}
out=${OUT:-$(mktemp -d)}
CARGO_PROFILE_RELEASE_DEBUG=line-tables-only CARGO_TARGET_DIR="$out/target" \
    cargo build --release --offline -p sotty-render --example render-bench
xcrun xctrace record --template 'Time Profiler' --output "$out/$mode.trace" --no-prompt \
    --time-limit 10s --target-stdout "$out/$mode.json" --launch -- \
    "$out/target/release/examples/render-bench" steady --cols 400 --rows 120 --font-size 10 \
    --offscreen 4800x2880 --mode "$mode" --secs 4 >/dev/null
xcrun xctrace export --input "$out/$mode.trace" \
    --xpath '/trace-toc/run[@number="1"]/data/table[@schema="time-profile"]' > "$out/$mode.xml"
grep JSON "$out/$mode.json"
python3 -I "$(dirname "$0")/attr.py" "$out/$mode.xml" "$(grep -o '"frames":[0-9]*' "$out/$mode.json" | cut -d: -f2)"
