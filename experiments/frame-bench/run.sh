#!/bin/bash
# 1b 的一次性帧测量（docs/design/macos-shell.md §1.2）：跑 sotty-appcore frame_bench 的时间表（约 51 秒：
# 空闲 25 秒、提示符上打 60 个键、cat 大文件 12 秒期间每 100 ms 一个键），frame_stats 记下数据，最后
# summarize.py 汇总。Swift 的 display link 和第 1 阶段的"下一轮 run loop"，各配
# desired_maximum_frame_latency 1 和 2（SOTTY_BENCH_FRAME_LATENCY，只有 frame-stats 构建读），四种配置
# 各跑三遍，三轮里顺序轮换，抵消机器状态随时间的漂移：同一配置的 cat 段遍与遍之间差得很多（README.md）。
# 每遍开始时把电源和屏幕刷新率记进 runs.txt：没接电源或者开了 Low Power Mode 的那一遍不进判据。每遍
# Swift 跑完核对两个开关真的生效了（display link 的帧带 slack，run loop 的不带；日志里有这一遍的 frame
# latency），对不上就停，不再开下一个窗口。
#
#   experiments/frame-bench/run.sh build   只构建 release（不开窗口）
#   experiments/frame-bench/run.sh check   无窗口自检（sotty-ffi tests/frame_bench.rs）。跑起来约 10 秒，
#                                          第一次还要先编译带 frame-stats 的 sotty-ffi 测试（debug）
#   experiments/frame-bench/run.sh run     先自检，过了才开窗口量。窗口会出现在屏幕上，要事先得到用户授权
#   experiments/frame-bench/run.sh links   同 run，但比的是 cat 的内容（docs/design/url-detect.md §4）：
#                                          项目源码（几乎没有网址和路径）和满屏网址、图片路径的文字，
#                                          都用 app 默认的画法，交错着各跑三遍，一共 6 个窗口
#
# 窗口显示但不抢焦点：activation policy 是 accessory、不激活、orderFrontRegardless、不 makeKey。按键
# 在 Session 里合成，不经过系统事件队列。shell 用临时的 HOME、ZDOTDIR（.zshrc 里 unset HISTFILE），
# 配置、状态、TMPDIR 也都在临时目录。FRAME_BENCH_OUT 是放结果的空目录。
#
# 窗口不在前台、进程又不是 LaunchServices 起的，线程的调度优先级和用户前台用的 Sotty 不一样（前台 app
# 的 user-interactive 是 47，终端起的进程被压在 31，后台还可能被节流到 4）。每遍在空闲段和 cat 段各记
# 一次 `ps -M` 的 PRI 到 runs.txt（只读），报告据此写明测的是哪种情形。
set -euo pipefail
cd "$(dirname "$0")/../.."
here=experiments/frame-bench
# 和 scripts/check/take_lock.sh 同一套锁（不设 SOTTY_REVIEW_ROOT 时的默认位置）。
lock=$HOME/Library/Caches/sotty-review/review-target.lock
target=$(cargo metadata --format-version 1 --no-deps |
    sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
swift=$target/xcode/Release/Sotty.app/Contents/MacOS/Sotty
# 主仓库的 target 里的 xcode/Release/Sotty.app 是用户日常用的那个：build 会覆盖它，run 会拿它来量。
# 只能在 worktree 里、用自己的 target 跑。
main_target=$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")/target
if [ -d "$target" ] && [ -d "$main_target" ] && [ "$(cd "$target" && pwd -P)" = "$(cd "$main_target" && pwd -P)" ]; then
    echo "$target is the main repository's target, where the everyday Sotty.app lives; run this from a worktree with its own target" >&2
    exit 2
fi

# 每个前端最多跑多久（秒）。时间表在 shell 一直不响应时最长约 101 秒（sotty-appcore frame_bench.rs，
# 单元测试读这一行，确认留够了余量）。
limit=120

# 临时目录（run 才建）。提前退出时和锁一起清掉。
tmp=
# 共享锁（两个槽）：测量两个都拿，和 scripts/check/take_lock.sh 的 SOTTY_LOCK_ALL 同一种写法：先占 1 号
# 并标 all（新来的人不再进 2 号），再等 2 号空出来。目录里写持有者的 pid：只 mkdir、不写 pid 的话，
# 别人分不清这是谁的锁，2026-10-23 一遍测量跑到一半，锁被别的会话当成自己留下的删了。查残留、建
# 目录、写 pid 在 "<锁>.acq" 的 flock 里做；只清 pid 已经不在的锁；放锁时只删 pid 是自己的。
lock2=${lock%.lock}-2.lock
take_one() {
    (
        python3 -I -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX)' || exit 1
        p=$(cat "$1/pid" 2>/dev/null || true)
        if [ -n "$p" ] && ! kill -0 "$p" 2>/dev/null; then rm -f "$1/pid" "$1/all"; rmdir "$1" 2>/dev/null || true; fi
        mkdir "$1" 2>/dev/null || exit 1
        echo $$ >"$1/pid"
        [ -z "${2-}" ] || : >"$1/all"
    ) 9>"$1.acq"
}
release_one() {
    if [ "$(cat "$1/pid" 2>/dev/null)" = "$$" ]; then
        rm -f "$1/pid" "$1/all"
        rmdir "$1" || true
    fi
}
take_lock() {
    mkdir -p "$(dirname "$lock")"
    trap 'release_one "$lock"; release_one "$lock2"; [ -z "$tmp" ] || rm -rf "$tmp"' EXIT
    trap 'exit 1' INT TERM
    until take_one "$lock" all; do sleep 5; done
    until take_one "$lock2"; do sleep 5; done
}

# 直接用二进制路径启动的 Sotty.app 可能往真实的 ~/Library 写自己 bundle 域的东西：跑完列出新出现的
# Sotty 相关条目（只列文件名）。
library_sotty() {
    ls ~/Library/Preferences ~/Library/"Saved Application State" 2>/dev/null | grep -i sotty || true
}

# 这一遍的机器状态：电源、Low Power Mode、各个屏幕的分辨率和刷新率（有的屏幕不报刷新率）。
machine_state() {
    pmset -g batt | head -1
    pmset -g | grep -i lowpowermode || echo "lowpowermode: not reported"
    system_profiler SPDisplaysDataType 2>/dev/null |
        grep -E "Display Type|Resolution|UI Looks like|Main Display" || echo "displays: not reported"
}

# pid 的子孙进程（不含它自己），每行一个。按进程树找，不按环境变量：这台机器上 ps 的 -e 等于 -A，
# -E 也看不到别的进程的环境（实测），以前按 SOTTY_FRAME_BENCH 找残留的检查从来没匹配上过。
descendants() {
    ps -A -o pid=,ppid= | awk -v root="$1" '
        { kids[$2] = kids[$2] " " $1 }
        END {
            n = split(kids[root], q, " ")
            for (i = 1; i <= n; i++) {
                print q[i]
                m = split(kids[q[i]], more, " ")
                for (j = 1; j <= m; j++) q[++n] = more[j]
            }
        }'
}

# pid 底下有没有 cat 在跑。不用 grep -q：提前退出会让前面的 ps 收到 SIGPIPE，pipefail 下整条算失败。
cat_running() {
    local kids
    kids=$(descendants "$1" | paste -sd, -)
    [ -n "$kids" ] && [ -n "$(ps -o comm= -p "$kids" | grep -E '(^|/)cat$' || true)" ]
}

# Sotty 各线程的调度优先级（ps -M 的 PRI 列），记进 runs.txt。参数：pid、段名、起动后的秒数。
pri_sample() {
    local running=no
    if cat_running "$1"; then running=yes; fi
    echo "    pri $2 at ${3}s (cat running: $running):" >>"$out/runs.txt"
    ps -M -p "$1" | sed 's/^/        /' >>"$out/runs.txt" || true
}

# 这一遍的帧有没有 display link 的目标时刻（slack）：sotty_window_frame 只在 display link 给了时刻时记。
# 参数：jsonl、want（link 要有，runloop 不能有）。2026-10-23 那次启动参数没关掉 display link，
# runloop 的两遍其实也在跟 vsync，结果作废。
expect_slack() {
    python3 -I -c '
import json, sys
frames = [r for r in map(json.loads, open(sys.argv[1])) if r.get("ev") == "frame"]
with_slack = sum("slack" in r for r in frames)
want = sys.argv[2] == "link"
ok = frames and (with_slack == len(frames) if want else with_slack == 0)
print(f"{sys.argv[1]}: {with_slack} of {len(frames)} frames carry slack")
sys.exit(0 if ok else 1)
' "$1" "$2"
}

# 无窗口自检：经 C ABI 跑几秒的短时间表，检查按键到了 shell、cat 真有输出。只覆盖 Swift 外壳走的
# sotty-ffi 这条路。调用前先 take_lock：编译也算在锁里。
check() {
    cargo test -p sotty-ffi --features frame-stats --test frame_bench
}

case ${1-} in
check)
    take_lock
    check
    ;;
build)
    take_lock
    SOTTY_FFI_FEATURES=frame-stats scripts/macos-dev.sh release
    ls -l "$swift"
    ;;
run | links)
    mode=$1
    out=${FRAME_BENCH_OUT:?set FRAME_BENCH_OUT to an empty directory}
    mkdir -p "$out"
    [ -z "$(ls -A "$out")" ] || { echo "$out is not empty" >&2; exit 2; }
    [ -x "$swift" ] || { echo "run '$0 build' first" >&2; exit 2; }
    take_lock
    check || { echo "the windowless check failed, not opening any window" >&2; exit 1; }
    library_sotty >"$out/library-before.txt"
    tmp=$(mktemp -d)
    mkdir -p "$tmp"/{home,zdot,config,tmp}
    printf 'unset HISTFILE\nPS1="%%# "\n' >"$tmp/zdot/.zshrc"
    # cat 的文件：仓库里的 Rust 源码拼起来，重复到 32 MB 左右（只是项目代码）。
    src=$tmp/src.txt
    find crates -name '*.rs' -print0 | xargs -0 cat >"$src"
    file=$tmp/cat.txt
    while [ "$(stat -f %z "$file" 2>/dev/null || echo 0)" -lt 33554432 ]; do cat "$src" >>"$file"; done
    rm "$src"
    # links 用的另一份：一样大，每行一两个网址或者图片路径，有的长到折行（只是文字，不碰文件系统）。
    if [ "$mode" = links ]; then
        urls=$tmp/urls.txt
        python3 -I -c '
import sys
out, i, size = [], 0, int(sys.argv[1])
total = 0
while total < size:
    i += 1
    n = i * 2654435761 % 100000
    if i % 3 == 0:
        line = f"- PNG: /private/tmp/claude-501/run/{n}/shot.png and ~/Desktop/{n}.jpg"
    elif i % 7 == 0:
        line = "  saved " + "/private/tmp/claude-501/long-directory-name" * 5 + f"/shot-{n}.png"
    else:
        line = f"GET https://api.example.com/v1/items/{n}?page={n % 7} 200 (see https://docs.example.com/errors#E{n % 50})."
    out.append(line)
    total += len(line) + 1
sys.stdout.write("\n".join(out) + "\n")
' 33554432 >"$urls"
    fi

    run_one() {
        local name=$1
        shift
        mkdir -p "$tmp/state-$name"
        # 每一遍开跑前都等：前一遍 cat 段留下的负载要先降下来（README.md 的待定规则）。
        until awk '{ exit !($2 < 4) }' <<<"$(sysctl -n vm.loadavg)"; do
            echo "waiting for loadavg < 4: $(sysctl -n vm.loadavg)"
            sleep 10
        done
        echo "$(date +%T) $name: loadavg $(sysctl -n vm.loadavg)" | tee -a "$out/runs.txt"
        machine_state | sed 's/^ */    /' | tee -a "$out/runs.txt"
        env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin USER="$USER" LOGNAME="$LOGNAME" LANG=en_US.UTF-8 \
            HOME="$tmp/home" ZDOTDIR="$tmp/zdot" SHELL=/bin/zsh TMPDIR="$tmp/tmp/" \
            XDG_CONFIG_HOME="$tmp/config" XDG_STATE_HOME="$tmp/state-$name" \
            SOTTY_FRAME_BENCH="$file" SOTTY_BENCH_FRAME_LATENCY="${latency-}" RUST_LOG=info \
            "$@" >"$out/$name.log" 2>&1 &
        # 时间按 $SECONDS（墙钟）算：循环里每次不止 0.1 秒
        local pid=$! start=$SECONDS t i idle_done= cat_seen= cat_done= seen= scanned=-1
        for i in $(seq $((limit * 10))); do
            kill -0 "$pid" 2>/dev/null || break
            t=$((SECONDS - start))
            [ "$t" -lt "$limit" ] || break
            # 每秒一次：记下子孙进程（shell、cat），跑完用它们找残留（最后一秒才起的看不到）；
            # 第 20 秒在空闲段里（shell 就绪约 3–6 秒，之后空闲 25 秒），记一次 PRI；之后看到 cat
            # 起来 3 秒以后记 cat 段
            if [ "$t" -ne "$scanned" ]; then
                scanned=$t
                seen="$seen $(descendants "$pid" | paste -sd' ' -)"
                if [ -z "$idle_done" ] && [ "$t" -ge 20 ]; then
                    pri_sample "$pid" idle "$t"
                    idle_done=1
                elif [ -n "$idle_done" ] && [ -z "$cat_seen" ] && cat_running "$pid"; then
                    cat_seen=$t
                elif [ -n "$cat_seen" ] && [ -z "$cat_done" ] && [ "$t" -ge $((cat_seen + 3)) ]; then
                    pri_sample "$pid" cat "$t"
                    cat_done=1
                fi
            fi
            sleep 0.1
        done
        [ -n "$idle_done" ] || echo "    pri idle: not sampled" >>"$out/runs.txt"
        [ -n "$cat_done" ] || echo "    pri cat: not sampled" >>"$out/runs.txt"
        if kill -0 "$pid" 2>/dev/null; then
            echo "$name: still running after $limit s, killing it" | tee -a "$out/runs.txt"
            kill "$pid"
            sleep 2
            kill -9 "$pid" 2>/dev/null || true
        fi
        wait "$pid" || echo "$name: exit status $?" | tee -a "$out/runs.txt"
        cp "$tmp/state-$name"/sotty/frame-stats/*.jsonl "$out/$name.jsonl"
        local want
        case $name in
        swift-link-*) want=link ;;
        swift-runloop-*) want=runloop ;;
        *) want= ;;
        esac
        if [ -n "$want" ] && ! expect_slack "$out/$name.jsonl" "$want" | tee -a "$out/runs.txt"; then
            echo "$name: the display link switch did not take effect, stopping" | tee -a "$out/runs.txt"
            exit 1
        fi
        if [ -n "${latency-}" ] && ! grep -q "frame-bench: frame latency $latency\$" "$out/$name.log"; then
            echo "$name: frame latency $latency did not take effect, stopping" | tee -a "$out/runs.txt"
            exit 1
        fi
        # 跑的时候见过的子孙进程，还有活着的就是残留。用 ps 查，不用 kill -0：login 是 root 的，
        # kill -0 对它返回 EPERM，会被当成已经退出。
        sleep 1
        local left= p
        for p in $(printf '%s\n' $seen | sort -un); do
            if ps -p "$p" >/dev/null; then left="$left $p"; fi
        done
        if [ -n "$left" ]; then
            echo "$name: processes left behind:$left" | tee -a "$out/runs.txt"
            ps -o pid=,command= -p "$(echo $left | tr ' ' ,)" || true
            exit 1
        fi
    }
    # 一遍 Swift：画法（runloop、link）、frame latency、第几轮。
    swift_one() {
        latency=$2
        if [ "$1" = runloop ]; then
            run_one "swift-runloop-fl$2-$3" "$swift" -SottyDisplayLink NO
        else
            run_one "swift-link-fl$2-$3" "$swift" -SottyDisplayLink YES
        fi
    }
    # 一遍 links：cat 哪一份（plain、urls）、第几轮。不传画法和 frame latency，用 app 的默认值。
    links_one() {
        latency=
        if [ "$1" = urls ]; then file=$urls; else file=$plain; fi
        run_one "links-$1-$2" "$swift"
    }
    if [ "$mode" = links ]; then
        plain=$file
        links_one plain 1; links_one urls 1
        links_one urls 2; links_one plain 2
        links_one plain 3; links_one urls 3
    else
        # runloop 放在第一个：开关没生效的话，第一个 Swift 窗口就停下
        swift_one runloop 2 1; swift_one link 2 1; swift_one link 1 1; swift_one runloop 1 1
        swift_one link 1 2; swift_one runloop 1 2; swift_one runloop 2 2; swift_one link 2 2
        swift_one runloop 1 3; swift_one link 2 3; swift_one link 1 3; swift_one runloop 2 3
    fi
    rm -rf "$tmp"
    tmp=
    library_sotty >"$out/library-after.txt"
    echo "new Sotty entries under ~/Library:"
    comm -13 "$out/library-before.txt" "$out/library-after.txt"
    python3 -I "$here/summarize.py" "$out"/*.jsonl | tee "$out/summary.md"
    ;;
*)
    echo "usage: $0 build | check | run | links" >&2
    exit 2
    ;;
esac
