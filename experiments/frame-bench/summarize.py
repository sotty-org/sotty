"""汇总 frame_stats 的记录（kelp-appcore src/frame_stats.rs）。

    python3 -I summarize.py a.jsonl b.jsonl ...

有 frame_bench 的 mark（idle、typing、cat、cat_end）时按它们切段，各段分别给数字；日常使用记下的
文件没有这些 mark，整个文件算一段（"all"）。输出 Markdown 表格。

窗口被点成 key（focused 到 unfocused，光标闪烁会带来帧）或者被遮挡（occluded 到 visible，不画帧）
的时段是干扰：测量时用户可能点到窗口。这些时段从每一段里去掉，"去掉的秒数"一列标出去掉了多少。
"""

import json
import sys


def pct(values, p):
    if not values:
        return None
    values = sorted(values)
    i = min(len(values) - 1, max(0, round(p / 100 * (len(values) - 1))))
    return values[i]


def ms(us):
    return "-" if us is None else f"{us / 1000:.2f}"


def load(path):
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]


def phases(records):
    """[(名字, 开始 t, 结束 t)]。"""
    marks = {r["name"]: r["t"] for r in records if r["ev"] == "mark"}
    end = max(r["t"] for r in records)
    if "idle" not in marks:
        return [("all", 0, end)]
    return [
        ("idle", marks["idle"], marks.get("typing", end)),
        ("typing", marks.get("typing", end), marks.get("cat", end)),
        ("cat", marks.get("cat", end), marks.get("cat_end", end)),
    ]


def disturbed(records, end):
    """[(开始 t, 结束 t)]：窗口 focused 或者 occluded 的时段。"""
    out = []
    since = {}
    for r in records:
        if r["ev"] != "mark":
            continue
        name = r["name"]
        if name in ("focused", "occluded"):
            since.setdefault(name, r["t"])
        elif name in ("unfocused", "visible"):
            start = since.pop("focused" if name == "unfocused" else "occluded", None)
            if start is not None:
                out.append((start, r["t"]))
    out.extend((start, end) for start in since.values())
    return out


def clean(start, end, bad):
    """[start, end) 去掉 bad 里的时段以后剩下的区间。"""
    pieces = [(start, end)]
    for b0, b1 in bad:
        nxt = []
        for a0, a1 in pieces:
            if b1 <= a0 or a1 <= b0:
                nxt.append((a0, a1))
                continue
            if a0 < b0:
                nxt.append((a0, b0))
            if b1 < a1:
                nxt.append((b1, a1))
        pieces = nxt
    return pieces


def cpu_at(records, t):
    """t 之前最后一条带 cpu 的记录的 cpu。"""
    best = None
    for r in records:
        if "cpu" in r and r["t"] <= t:
            best = r["cpu"]
    return best


def summarize(path):
    records = load(path)
    frontend = next((r.get("frontend") for r in records if r["ev"] == "start"), "?")
    rows = []
    bad = disturbed(records, max(r["t"] for r in records))
    for name, start, end in phases(records):
        pieces = clean(start, end, bad)
        inside = [r for r in records if any(a <= r["t"] < b for a, b in pieces)]
        frames = [r for r in inside if r["ev"] == "frame"]
        shown = [r for r in frames if r["ok"]]
        keys = [r["lat"] for r in inside if r["ev"] == "key"]
        slack = [r["slack"] for r in frames if "slack" in r]
        # 帧间隔只在同一个干净区间里算，不跨过去掉的时段。
        gaps = [
            b["t"] - a["t"]
            for a0, a1 in pieces
            for piece in [[r for r in shown if a0 <= r["t"] < a1]]
            for a, b in zip(piece, piece[1:])
        ]
        secs = sum(b - a for a, b in pieces) / 1e6
        used = []
        for a, b in pieces:
            c0, c1 = cpu_at(records, a), cpu_at(records, b)
            if c0 is not None and c1 is not None:
                used.append(c1 - c0)
        cpu = sum(used) / 1e4 / secs if used and secs > 0 else None
        # 一条记录的 ticks 是从上一条带 ticks 的记录（按写入的顺序，key 记录不带）起数的：上一条也在
        # 同一个干净区间里才算。
        ticks = 0
        counted = [r for r in records if "ticks" in r]
        for prev, r in zip(counted, counted[1:]):
            if any(a <= prev["t"] and r["t"] < b for a, b in pieces):
                ticks += r.get("ticks", 0)
        rows.append(
            {
                "phase": name,
                "secs": secs,
                "dropped": (end - start) / 1e6 - secs,
                "fps": len(shown) / secs if secs > 0 else 0,
                "failed": len(frames) - len(shown),
                "gap50": pct(gaps, 50),
                "gap99": pct(gaps, 99),
                "dur50": pct([r["dur"] for r in frames], 50),
                "dur99": pct([r["dur"] for r in frames], 99),
                "keys": len(keys),
                "key50": pct(keys, 50),
                "key90": pct(keys, 90),
                "key99": pct(keys, 99),
                "slack50": pct(slack, 50),
                "late": sum(1 for s in slack if s < 0),
                "cpu": cpu,
                "ticks_s": ticks / secs if secs > 0 else 0,
            }
        )
    marks = [r["name"] for r in records if r["ev"] == "mark"]
    return frontend, rows, marks


def main(paths):
    print(
        "| 文件 | 段 | 秒 | 去掉的秒数 | 上屏帧/秒 | 没上屏的帧 | 帧间隔 p50/p99 ms | 画一帧 p50/p99 ms "
        "| 键数 | 按键到上屏 p50/p90/p99 ms | slack p50 ms（晚了的帧） | CPU % | tick/秒 |"
    )
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    notes = []
    for path in paths:
        frontend, rows, marks = summarize(path)
        name = path.rsplit("/", 1)[-1]
        for r in rows:
            cpu = "-" if r["cpu"] is None else f"{r['cpu']:.2f}"
            slack = "-" if r["slack50"] is None else f"{ms(r['slack50'])}（{r['late']}）"
            print(
                f"| {name}（{frontend}） | {r['phase']} | {r['secs']:.1f} | {r['dropped']:.1f} "
                f"| {r['fps']:.1f} "
                f"| {r['failed']} | {ms(r['gap50'])} / {ms(r['gap99'])} "
                f"| {ms(r['dur50'])} / {ms(r['dur99'])} | {r['keys']} "
                f"| {ms(r['key50'])} / {ms(r['key90'])} / {ms(r['key99'])} "
                f"| {slack} | {cpu} | {r['ticks_s']:.1f} |"
            )
        state = [m for m in marks if m in ("occluded", "visible", "focused", "unfocused")]
        if state:
            notes.append(f"- {name}: {', '.join(state)}")
    if notes:
        print("\n窗口状态变化（focused、occluded 的时段已经从各段里去掉）：")
        print("\n".join(notes))


if __name__ == "__main__":
    main(sys.argv[1:])
