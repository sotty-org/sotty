#!/bin/bash
# 1b 的一次性帧测量（docs/design/macos-shell.md §1.2）：跑 kelp-appcore frame_bench 的时间表（约 51 秒：
# 空闲 25 秒、提示符上打 60 个键、cat 大文件 12 秒期间每 100 ms 一个键），frame_stats 记下数据，最后
# summarize.py 汇总。winit 跑一遍作参照；Swift 的 display link 和第 1 阶段的"下一轮 run loop"各跑两遍，
# 顺序交错（link、runloop、runloop、link），抵消机器状态随时间的漂移。每遍开始时把电源和屏幕刷新率
# 记进 runs.txt：没接电源或者开了 Low Power Mode 的那一遍不进判据。
#
#   experiments/frame-bench/run.sh build   只构建 release（不开窗口）
#   experiments/frame-bench/run.sh check   无窗口自检（kelp-ffi tests/frame_bench.rs）。跑起来约 10 秒，
#                                          第一次还要先编译带 frame-stats 的 kelp-ffi 测试（debug）
#   experiments/frame-bench/run.sh run     先自检，过了才开窗口量。窗口会出现在屏幕上，要事先得到用户授权
#
# 窗口显示但不抢焦点：activation policy 是 accessory、不激活、orderFrontRegardless、不 makeKey。按键
# 在 Session 里合成，不经过系统事件队列。shell 用临时的 HOME、ZDOTDIR（.zshrc 里 unset HISTFILE），
# 配置、状态、TMPDIR 也都在临时目录。FRAME_BENCH_OUT 是放结果的空目录。
set -euo pipefail
cd "$(dirname "$0")/../.."
here=experiments/frame-bench
lock=/private/tmp/claude-501/-Users-henrylo-Documents-myproject-hjdm-labs-kelp/bf5b946f-a595-44da-b2de-feb6f7356505/scratchpad/review-target.lock
target=$(cargo metadata --format-version 1 --no-deps |
    sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
winit=$target/release/kelp-app
swift=$target/xcode/Release/Kelp.app/Contents/MacOS/Kelp

# 每个前端最多跑多久（秒）。时间表在 shell 一直不响应时最长约 101 秒（kelp-appcore frame_bench.rs，
# 单元测试读这一行，确认留够了余量）。
limit=120

# 临时目录（run 才建）。提前退出时和锁一起清掉。
tmp=
take_lock() {
    until mkdir "$lock" 2>/dev/null; do sleep 5; done
    trap 'rmdir "$lock"; [ -z "$tmp" ] || rm -rf "$tmp"' EXIT
    trap 'exit 1' INT TERM
}

# 直接用二进制路径启动的 Kelp.app 可能往真实的 ~/Library 写自己 bundle 域的东西：跑完列出新出现的
# Kelp 相关条目（只列文件名）。
library_kelp() {
    ls ~/Library/Preferences ~/Library/"Saved Application State" 2>/dev/null | grep -i kelp || true
}

# 这一遍的机器状态：电源、Low Power Mode、各个屏幕的分辨率和刷新率（有的屏幕不报刷新率）。
machine_state() {
    pmset -g batt | head -1
    pmset -g | grep -i lowpowermode || echo "lowpowermode: not reported"
    system_profiler SPDisplaysDataType 2>/dev/null |
        grep -E "Display Type|Resolution|UI Looks like|Main Display" || echo "displays: not reported"
}

# 无窗口自检：经 C ABI 跑几秒的短时间表，检查按键到了 shell、cat 真有输出。只覆盖 Swift 外壳走的
# kelp-ffi 这条路，winit 的 kelp-app 不在内。调用前先 take_lock：编译也算在锁里。
check() {
    cargo test -p kelp-ffi --features frame-stats --test frame_bench
}

case ${1-} in
check)
    take_lock
    check
    ;;
build)
    take_lock
    cargo build -p kelp-app --release --features frame-stats
    KELP_FFI_FEATURES=frame-stats scripts/macos-dev.sh release
    ls -l "$winit" "$swift"
    ;;
run)
    out=${FRAME_BENCH_OUT:?set FRAME_BENCH_OUT to an empty directory}
    mkdir -p "$out"
    [ -z "$(ls -A "$out")" ] || { echo "$out is not empty" >&2; exit 2; }
    [ -x "$winit" ] && [ -x "$swift" ] || { echo "run '$0 build' first" >&2; exit 2; }
    take_lock
    check || { echo "the windowless check failed, not opening any window" >&2; exit 1; }
    until awk '{ exit !($2 < 4) }' <<<"$(sysctl -n vm.loadavg)"; do
        echo "waiting for loadavg < 4: $(sysctl -n vm.loadavg)"
        sleep 10
    done
    library_kelp >"$out/library-before.txt"
    tmp=$(mktemp -d)
    mkdir -p "$tmp"/{home,zdot,config,tmp}
    printf 'unset HISTFILE\nPS1="%%# "\n' >"$tmp/zdot/.zshrc"
    # cat 的文件：仓库里的 Rust 源码拼起来，重复到 32 MB 左右（只是项目代码）。
    src=$tmp/src.txt
    find crates -name '*.rs' -print0 | xargs -0 cat >"$src"
    file=$tmp/cat.txt
    while [ "$(stat -f %z "$file" 2>/dev/null || echo 0)" -lt 33554432 ]; do cat "$src" >>"$file"; done
    rm "$src"

    run_one() {
        local name=$1
        shift
        mkdir -p "$tmp/state-$name"
        echo "$(date +%T) $name: loadavg $(sysctl -n vm.loadavg)" | tee -a "$out/runs.txt"
        machine_state | sed 's/^ */    /' | tee -a "$out/runs.txt"
        env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin USER="$USER" LOGNAME="$LOGNAME" LANG=en_US.UTF-8 \
            HOME="$tmp/home" ZDOTDIR="$tmp/zdot" SHELL=/bin/zsh TMPDIR="$tmp/tmp/" \
            XDG_CONFIG_HOME="$tmp/config" XDG_STATE_HOME="$tmp/state-$name" \
            KELP_FRAME_BENCH="$file" RUST_LOG=info "$@" >"$out/$name.log" 2>&1 &
        local pid=$! i
        for i in $(seq $((limit * 10))); do
            kill -0 "$pid" 2>/dev/null || break
            sleep 0.1
        done
        if kill -0 "$pid" 2>/dev/null; then
            echo "$name: still running after $limit s, killing it" | tee -a "$out/runs.txt"
            kill "$pid"
            sleep 2
            kill -9 "$pid" 2>/dev/null || true
        fi
        wait "$pid" || echo "$name: exit status $?" | tee -a "$out/runs.txt"
        cp "$tmp/state-$name"/kelp/frame-stats/*.jsonl "$out/$name.jsonl"
        # 子进程（shell、cat）的环境里有 KELP_FRAME_BENCH，用它找残留。
        sleep 1
        if ps -axeww -o pid=,command= | grep -F "KELP_FRAME_BENCH=$file" | grep -v grep; then
            echo "$name: processes left behind" | tee -a "$out/runs.txt"
            exit 1
        fi
    }
    run_one winit "$winit"
    run_one swift-link-1 "$swift"
    run_one swift-runloop-1 "$swift" -KelpDisplayLink NO
    run_one swift-runloop-2 "$swift" -KelpDisplayLink NO
    run_one swift-link-2 "$swift"
    rm -rf "$tmp"
    tmp=
    library_kelp >"$out/library-after.txt"
    echo "new Kelp entries under ~/Library:"
    comm -13 "$out/library-before.txt" "$out/library-after.txt"
    python3 -I "$here/summarize.py" "$out"/*.jsonl | tee "$out/summary.md"
    ;;
*)
    echo "usage: $0 build | check | run" >&2
    exit 2
    ;;
esac
