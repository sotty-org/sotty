#!/bin/bash
# 交接原型的全部测量（docs/research/handoff-proto.md）。结果在 results/<时间>/：每组一个 .tsv，
# 汇总在 summary.txt。只开 PTY、起本地进程，不开窗口。
#   ./run.sh                      全部
#   SETS="conserve xfer" ./run.sh
#   GIB_ROUNDS=3 ./run.sh         字节守恒每组少跑几轮
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release --quiet
bin=${CARGO_TARGET_DIR:-target}/release/handoff-proto
out=results/$(date +%Y%m%d-%H%M%S)
mkdir -p "$out"
rounds=${GIB_ROUNDS:-20}
sets=${SETS:-"conserve gap fallback panes xfer bufsize"}
gib=16M   # 行数：16 Mi 行 × 64 字节 = 1 GiB
header="round	mode	raw	login	scenario	at	outcome	ok	bytes_ok	lines_ok	skipped	bad	extra_cr	hup	exit	stop_to_ready_ms	commit_to_first_byte_ms	lost	leftover"

one() {   # 名字 参数…
    local name=$1; shift
    echo "== $name: $*" | tee -a "$out/summary.txt"
    { echo "$header"; "$bin" run --dir "$out/runs/$name" "$@" | grep -v '^VERDICT'; } >"$out/$name.tsv"
    awk -F'\t' 'NR > 1 { n++; if ($8 == "OK") ok++ } END { printf "   %d/%d OK\n", ok, n }' \
        "$out/$name.tsv" | tee -a "$out/summary.txt"
}

for g in $sets; do
    case $g in
        conserve)
            one B-raw     --rounds "$rounds" --lines $gib --mode B --raw 1 --seed 11
            one B-onlcr   --rounds "$rounds" --lines $gib --mode B --raw 0 --seed 12
            one A-raw     --rounds "$rounds" --lines $gib --mode A --raw 1 --seed 13
            one A-onlcr   --rounds "$rounds" --lines $gib --mode A --raw 0 --seed 14
            one B-login   --rounds 5 --lines $gib --mode B --raw 1 --login 1 --seed 15
            ;;
        gap)
            one B-gap2s   --rounds 5 --lines $gib --mode B --raw 1 --scenario delay-ready=2000 --seed 21
            ;;
        fallback)
            for sc in crash-before-ready silent nak crash-after-commit crash-before-started; do
                one "B-$sc" --rounds 5 --lines $gib --mode B --raw 1 --scenario $sc --seed 31
            done
            one A-crash-after-commit --rounds 5 --lines $gib --mode A --raw 1 \
                --scenario crash-after-commit --seed 32
            ;;
        panes)
            one B-50panes --rounds 3 --lines 100000 --panes 50 --mode B --raw 1 --seed 41
            ;;
        xfer)
            for r in 1 2 3; do for via in socket pipe; do
                "$bin" xfer --panes 50 --mib 50 --via $via | tee -a "$out/xfer.txt"
            done; done
            ;;
        bufsize)
            "$bin" bufsize | tee -a "$out/bufsize.txt"
            ;;
    esac
done
echo "results in $out"
