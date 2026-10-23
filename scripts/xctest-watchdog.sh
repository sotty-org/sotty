#!/bin/bash
# 看着一次 xcodebuild test：它起的 xctest 跑过 limit 秒，就 sample 主线程（全文写进 out，主线程最深的
# 一段打印到 stderr），再停掉这个 xctest，免得测试卡住（比如等真的鼠标松开）几个小时没人知道。
# 只看 xcodebuild 自己的子进程，不碰别人的。xcodebuild 退出时自己也退出。
# 用法：xctest-watchdog.sh <xcodebuild 的 pid> <limit 秒> <sample 文件>
set -u
parent=$1
limit=$2
out=$3
seen=
since=0
while kill -0 "$parent" 2>/dev/null; do
    pid=$(ps -axo pid=,ppid=,comm= | awk -v p="$parent" '$2 == p && $3 ~ /\/xctest$/ { print $1; exit }')
    if [ -n "$pid" ]; then
        if [ "$pid" != "$seen" ]; then
            seen=$pid
            since=$SECONDS
        elif [ $((SECONDS - since)) -ge "$limit" ]; then
            echo "xctest $pid ran for more than $limit s: sampling it into $out, then stopping it" >&2
            sample "$pid" 3 -file "$out" >/dev/null 2>&1 || true
            # 主线程那一段的最后 40 行：调用树最深的地方，卡在哪里一般就在这里。
            awk '/com\.apple\.main-thread/ { on = 1; print; next }
                on && (/^ +[0-9]+ Thread_/ || /^ *$/ || /^Total number in stack/) { exit }
                on { print }' "$out" |
                sed -E 's/^[ +!:|]*//; s/ +\(in [^)]*\)//; s/ +\+ [0-9]+ +\[0x[0-9a-f,]+\].*$//' | tail -40 >&2
            kill "$pid" 2>/dev/null || true
            seen=
        fi
    fi
    # 不占着 stdout、stderr：被 kill 时这次 sleep 还会多活最多 5 秒，`macos-test.sh | cat` 会等它。
    sleep 5 </dev/null >/dev/null 2>&1
done
