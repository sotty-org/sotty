#!/bin/bash
# 交接时进程由 launchd 起的情况：把这个程序包成一个只在后台跑的 .app（LSBackgroundOnly：没有窗口，
# 不进 Dock，不抢焦点），经 `open -g -n` 起旧进程，看它退出以后 PTY 上的写端和新进程是不是还在、
# 字节守恒。不带 tcc 时不碰会弹权限框的东西。
#   ./app-test.sh <放测试包的目录> [轮数]
#   ./app-test.sh <放测试包的目录> tcc   权限归属，要人在场：会弹权限框，步骤见
#                                        docs/research/handoff-proto.md「第 2 条」
# 测试包 bundle id 是 com.hjdmlabs.sotty.handoff-test；结束时（包括中途失败）注销并删掉。
# 本轮起的进程由驱动按 pid 结束。测试包和它读写的一切（cwd、结果）都放在给的目录下：这个目录
# 不能在 ~/Documents、~/Desktop、~/Downloads 里，否则测试包一碰就弹权限框。
set -euo pipefail
dir=${1:?usage: app-test.sh <dir for the test bundle> [rounds]}
rounds=${2:-5}
# 先看路径、后建目录：父目录要已经存在。
dir=$(cd "$(dirname "$dir")" && pwd -P)/$(basename "$dir")
for protected in Documents Desktop Downloads; do
    case $dir/ in
        "$(cd "$HOME/$protected" 2>/dev/null && pwd -P)"/*)
            echo "$0: $dir is inside ~/$protected; the test bundle would trigger a permission prompt" >&2
            exit 2
            ;;
    esac
done
mkdir -p "$dir"
tcc=0
if [ "$rounds" = tcc ]; then tcc=1; rounds=1; fi
cd "$(dirname "$0")"
cargo build --release --quiet
bin=${CARGO_TARGET_DIR:-target}/release/handoff-proto
lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
app=$dir/HandoffTest.app
out=$dir/results-$(date +%Y%m%d-%H%M%S)
mkdir -p "$out"
cleanup() {
    "$lsregister" -u "$app" 2>/dev/null || true
    rm -rf "$app"
}
trap cleanup EXIT
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$bin" "$app/Contents/MacOS/handoff-proto"
cat >"$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>com.hjdmlabs.sotty.handoff-test</string>
    <key>CFBundleName</key><string>HandoffTest</string>
    <key>CFBundleExecutable</key><string>handoff-proto</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>LSBackgroundOnly</key><true/>
</dict>
</plist>
PLIST
codesign --force --sign - "$app"
header="round	mode	raw	login	scenario	at	outcome	ok	bytes_ok	lines_ok	skipped	bad	extra_cr	hup	exit	stop_to_ready_ms	commit_to_first_byte_ms	lost	leftover"
one() {
    local name=$1; shift
    echo "== $name: $*" | tee -a "$out/summary.txt"
    { echo "$header"; "$bin" run --dir "$out/runs/$name" --app "$app" "$@" | grep -v '^VERDICT'; } >"$out/$name.tsv"
    awk -F'\t' 'NR > 1 { n++; if ($8 == "OK") ok++ } END { printf "   %d/%d OK\n", ok, n }' \
        "$out/$name.tsv" | tee -a "$out/summary.txt"
}
if [ "$tcc" = 1 ]; then
    # pane 里的进程交接前读一次 ~/Documents，旧进程退出以后再读一次。
    one tcc-probe --rounds 1 --lines 1000 --mode B --raw 1 --new-open 1 --scenario probe --seed 61 --wait-s 900
    echo "probe results (errno 1 = EPERM: denied):"
    cat "$out"/runs/tcc-probe/r0/probe.log
    # 只清这个测试包的记录，要在包删掉之前（EXIT 时的 cleanup 才删包）。tccutil 可能认不出放在
    # /private/tmp 下的包，失败了不重试，说清楚留给人处理。
    if ! tccutil reset SystemPolicyDocumentsFolder com.hjdmlabs.sotty.handoff-test; then
        echo "$0: tccutil could not reset the record for com.hjdmlabs.sotty.handoff-test;" \
            "it stays in Privacy & Security > Files and Folders until someone resets it" >&2
        echo "results in $out"
        exit 1
    fi
    echo "results in $out"
    exit 0
fi
# 只有旧进程由 launchd 起；新进程是它的子进程（新会话）。
one app-old-B --rounds "$rounds" --lines 16M --mode B --raw 1 --seed 51
# 旧、新进程都由 launchd 起，和真的升级一样。
one app-both-B --rounds "$rounds" --lines 16M --mode B --raw 1 --new-open 1 --seed 52
one app-both-A --rounds "$rounds" --lines 16M --mode A --raw 1 --new-open 1 --seed 53
one app-both-login --rounds "$rounds" --lines 16M --mode B --raw 1 --new-open 1 --login 1 --seed 54
# 新进程的父进程：经 open 起的应该是 1（launchd）。
grep -h new_ppid "$out"/runs/*/r*/new.result | sort | uniq -c | tee -a "$out/summary.txt"
echo "results in $out"
