"""汇总 glass-bench 的结果：每组 (配置, 状态) 的中位数和极差。用法：python3 summarize.py results/<时间>"""
import json
import re
import statistics
import sys
from collections import defaultdict
from pathlib import Path

out = Path(sys.argv[1])
runs = [json.loads(line) for line in (out / "runs.jsonl").read_text().splitlines() if line]


def power(tag):
    """powermetrics 每秒一组；取 GPU Power 和 Combined Power（mW）的平均"""
    p = out / f"{tag}.power.txt"
    if not p.exists():
        return {}
    text = p.read_text()
    got = {}
    for key, name in [("GPU Power", "gpu_mw"), ("Combined Power (CPU + GPU + ANE)", "combined_mw")]:
        vals = [float(v) for v in re.findall(re.escape(key) + r": (\d+) mW", text)]
        if vals:
            got[name] = statistics.mean(vals)
    return got


groups = defaultdict(list)
for r in runs:
    r.update(power(f"{r['config']}-{r['state']}-{r['rep']}"))
    groups[(r["config"], r["state"])].append(r)

cols = ["windowserver_cpu_pct", "self_cpu_pct", "interval_p99_ms", "frames", "gpu_mw", "combined_mw"]
print("电源:", ", ".join(sorted({r["power_source"] for r in runs})))
print("config state   " + "  ".join(f"{c:>26}" for c in cols))
for state in ["idle", "spinner", "full"]:
    for config in "ABCDET":
        rs = groups.get((config, state))
        if not rs:
            continue
        cells = []
        for c in cols:
            vals = [r[c] for r in rs if r.get(c) is not None and r[c] == r[c]]
            if not vals:
                cells.append(f"{'-':>26}")
                continue
            med = statistics.median(vals)
            cells.append(f"{med:>12.2f} [{min(vals):.2f}–{max(vals):.2f}]".rjust(26))
        print(f"{config:<6} {state:<7} " + "  ".join(cells))
