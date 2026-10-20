"""Aggregate raw vt-bench runs (results/raw.tsv) into a markdown-friendly summary.

For each (engine, workload) it pools all per-iteration samples from all rounds and
reports the median MB/s (MB = 10^6 bytes), the min/max, sample count, and the max of
peak RSS across rounds. Run with: python3 -I aggregate.py results
"""
import statistics
import sys
from collections import defaultdict

out = sys.argv[1]
samples = defaultdict(list)
state = {}
nbytes = {}
for line in open(f"{out}/raw.tsv"):
    if line.startswith("#") or line.startswith("engine\t"):
        continue
    f = line.rstrip("\n").split("\t")
    eng, wl = f[0], f[1]
    rates = [float(x) for x in f[8].strip("[]").split(",")]
    samples[(eng, wl)].extend(rates)
    state[(eng, wl)] = f[9]
    nbytes[wl] = int(f[2])
rss = defaultdict(float)
for line in open(f"{out}/mem.tsv"):
    f = line.rstrip("\n").split("\t")
    if f[0] == "engine":
        continue
    rss[(f[0], f[1])] = max(rss[(f[0], f[1])], float(f[2]))

with open(f"{out}/summary.tsv", "w") as fh:
    fh.write("engine\tworkload\tMiB\tn\tmedian_MBps\tmin_MBps\tmax_MBps\tmax_rss_MiB\tfinal_state\n")
    for (eng, wl), xs in sorted(samples.items(), key=lambda kv: (kv[0][1], kv[0][0])):
        # median of throughput == throughput at median time for odd n; fine for even n too
        fh.write(
            f"{eng}\t{wl}\t{nbytes[wl]/1048576:.1f}\t{len(xs)}\t{statistics.median(xs):.1f}\t"
            f"{min(xs):.1f}\t{max(xs):.1f}\t{rss[(eng, wl)]:.1f}\t{state[(eng, wl)]}\n"
        )
print(open(f"{out}/summary.tsv").read())
