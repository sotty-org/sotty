#!/usr/bin/env bash
# Reproducible VT-core throughput benchmark (parse + grid/state update, no rendering).
#
#   ./build-ghostty.sh       # optional, once: builds libghostty-vt with a local Zig
#   ./run.sh                 # full run: ROUNDS=3 x ITERS=5, 64 MiB workloads
#   ROUNDS=1 ITERS=3 MB=16 ./run.sh                     # quick
#   ENGINES="alacritty vt100" WORKLOADS="a_ascii" ./run.sh
#
# Engines: noop | alacritty | vt100 | sotty | ghostty | ghostty@<VT_BENCH_GHOSTTY_SB value>
#   sotty                  -> sotty-vt, 20 MB scrollback byte limit (VT_BENCH_SOTTY_SB_BYTES)
#   ghostty               -> 10k-line scrollback limit, byte limit removed (spec-literal)
#   ghostty@bytes:20000000 -> 20 MB byte limit, no line limit (retains ~11k rows @200 cols)
#   ghostty@default       -> libghostty-vt defaults (10 KB byte limit, ~1 page of history)
# Rounds interleave all engines/workloads so background noise is spread evenly.
set -euo pipefail
cd "$(dirname "$0")"
ROUNDS="${ROUNDS:-3}"
ITERS="${ITERS:-5}"
MB="${MB:-64}"
GHOSTTY_LIB="${GHOSTTY_VT_LIB_DIR:-../.tools/ghostty-vt-out/lib}"
WORKLOADS="${WORKLOADS:-a_ascii b_sgr c_cjk d_tui e_scroll f_sgr16}"  # f_sgr16 = supplementary

FEATURES=""
DEFAULT_ENGINES="noop alacritty vt100 sotty"
if [ -f "$GHOSTTY_LIB/libghostty-vt.a" ]; then
  FEATURES="--features ghostty"
  DEFAULT_ENGINES="noop alacritty ghostty ghostty@bytes:20000000 ghostty@default vt100 sotty"
else
  echo "!! libghostty-vt.a not found in $GHOSTTY_LIB; skipping ghostty (run ./build-ghostty.sh)" >&2
fi
ENGINES="${ENGINES:-$DEFAULT_ENGINES}"

cargo build --release $FEATURES
BIN=./target/release/vt-bench

if [ ! -f data/f_sgr16.vt ] || [ "$(cat data/.mb 2>/dev/null)" != "$MB" ]; then
  ./target/release/gen data "$MB"
  echo "$MB" > data/.mb
fi

OUT=results
rm -rf "$OUT"; mkdir -p "$OUT/dump" "$OUT/time"
RAW="$OUT/raw.tsv"; MEM="$OUT/mem.tsv"
{
  echo "# $(date -u +%FT%TZ) $(sysctl -n machdep.cpu.brand_string) $(sw_vers -productName) $(sw_vers -productVersion) $(rustc --version) rounds=$ROUNDS iters=$ITERS"
  echo -e "engine\tworkload\tbytes\titers\tmedian_s\tmedian_MBps\tmin_MBps\tmax_MBps\tper_iter_MBps\tfinal_state"
} > "$RAW"
echo -e "engine\tworkload\tmax_rss_MiB\tpeak_footprint_MiB\tround" > "$MEM"

for r in $(seq 1 "$ROUNDS"); do
  echo "== round $r/$ROUNDS =="
  for w in $WORKLOADS; do
    for e in $ENGINES; do
      base="${e%%@*}"; sb=""; [[ "$e" == *@* ]] && sb="${e#*@}"
      tag="${e//[:@]/_}"
      tf="$OUT/time/$tag-$w-r$r.txt"
      VT_BENCH_GHOSTTY_SB="${sb:-lines}" /usr/bin/time -l "$BIN" "$base" "data/$w.vt" --iters "$ITERS" \
          --dump "$OUT/dump/$tag-$w.txt" 2> "$tf" | sed "s/^${base}"$'\t'"/${e}"$'\t'"/" | tee -a "$RAW"
      rss=$(awk '/maximum resident set size/ {printf "%.1f", $1/1048576}' "$tf")
      pf=$(awk '/peak memory footprint/ {printf "%.1f", $1/1048576}' "$tf")
      echo -e "$e\t$w\t$rss\t$pf\t$r" >> "$MEM"
    done
  done
done

echo; echo "== final-screen cross-check vs alacritty (differing lines, bottom 45 rows) =="
# libghostty's formatter drops trailing blank rows: strip trailing blank lines, align at bottom.
norm() { awk '{a[NR]=$0} END{n=NR; while(n>0 && a[n]=="") n--; for(i=1;i<=n;i++) print a[i]}' "$1" | tail -n 45; }
for w in $WORKLOADS; do
  for e in $ENGINES; do
    tag="${e//[:@]/_}"
    { [ "$e" = noop ] || [ "$e" = alacritty ]; } && continue
    n=$(diff <(norm "$OUT/dump/alacritty-$w.txt") <(norm "$OUT/dump/$tag-$w.txt") | grep -c '^[<>]' || true)
    echo "$w $e $n"
  done
done | tee "$OUT/crosscheck.txt"

echo; echo "== summary (pooled samples; RSS includes the ${MB} MiB input buffer, see noop) =="
python3 -I aggregate.py "$OUT"
