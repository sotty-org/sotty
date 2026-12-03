"""汇总 frame_stats 的记录（sotty-appcore src/frame_stats.rs）。

    python3 -I summarize.py a.jsonl b.jsonl ...

有 frame_bench 的 mark（idle、typing、cat、cat_end）时按它们切段，各段分别给数字；日常使用记下的
文件没有这些 mark，整个文件算一段（"all"）。有 idle_steady 时空闲段从它算起（前面光标可能还在闪），
旧文件没有它，照旧从 idle 算。输出 Markdown 表格。

窗口被点成 key（focused 到 unfocused，光标闪烁会带来帧）或者被遮挡（occluded 到 visible，不画帧）
的时段是干扰：测量时用户可能点到窗口。这些时段从每一段里去掉，"去掉的秒数"一列标出去掉了多少。

frame 记录带 `win`（窗口编号）时，帧的几列按窗口分行；按键、CPU、tick、唤醒是整个进程的，只写在
每段的第一行。唤醒取自 mark 上的累计计数（`wk` 中断唤醒，`idlew` 把 CPU 从空闲里叫醒的，top 的
IDLEW），所以只在段的两头都是 mark 时才有。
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
        ("idle", marks.get("idle_steady", marks["idle"]), marks.get("typing", end)),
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


def value_at(records, t, key):
    """t 之前最后一条带 key 的记录的值。"""
    best = None
    for r in records:
        if key in r and r["t"] <= t:
            best = r[key]
    return best


def rate(records, pieces, secs, key):
    """各个干净区间里 key 的累计值涨了多少，按秒平均。区间两头有一头读不到就是 None。"""
    used = []
    for a, b in pieces:
        v0, v1 = value_at(records, a, key), value_at(records, b, key)
        if v0 is None or v1 is None:
            return None
        used.append(v1 - v0)
    return sum(used) / secs if used and secs > 0 else None


def frame_columns(frames, pieces):
    """一个窗口（或者不分窗口时全部）的帧在这一段里的几列。"""
    shown = [r for r in frames if r["ok"]]
    slack = [r["slack"] for r in frames if "slack" in r]
    # 帧间隔只在同一个干净区间里算，不跨过去掉的时段。
    gaps = [
        b["t"] - a["t"]
        for a0, a1 in pieces
        for piece in [[r for r in shown if a0 <= r["t"] < a1]]
        for a, b in zip(piece, piece[1:])
    ]
    return {
        "frames": len(shown),
        "failed": len(frames) - len(shown),
        "gap50": pct(gaps, 50),
        "gap99": pct(gaps, 99),
        "dur50": pct([r["dur"] for r in frames], 50),
        "dur99": pct([r["dur"] for r in frames], 99),
        "slack50": pct(slack, 50),
        "late": sum(1 for s in slack if s < 0),
    }


def summarize(path):
    records = load(path)
    frontend = next((r.get("frontend") for r in records if r["ev"] == "start"), "?")
    rows = []
    bad = disturbed(records, max(r["t"] for r in records))
    # 记录里出现过的窗口；frame 不带 win 时只有 None 一个。
    wins = sorted({r.get("win") for r in records if r["ev"] == "frame"}, key=str) or [None]
    for name, start, end in phases(records):
        pieces = clean(start, end, bad)
        inside = [r for r in records if any(a <= r["t"] < b for a, b in pieces)]
        frames = [r for r in inside if r["ev"] == "frame"]
        keys = [r["lat"] for r in inside if r["ev"] == "key"]
        secs = sum(b - a for a, b in pieces) / 1e6
        cpu = rate(records, pieces, secs, "cpu")
        # 一条记录的 ticks 是从上一条带 ticks 的记录（按写入的顺序，key 记录不带）起数的：上一条也在
        # 同一个干净区间里才算。
        ticks = 0
        counted = [r for r in records if "ticks" in r]
        for prev, r in zip(counted, counted[1:]):
            if any(a <= prev["t"] and r["t"] < b for a, b in pieces):
                ticks += r.get("ticks", 0)
        process = {
            "keys": len(keys),
            "key50": pct(keys, 50),
            "key90": pct(keys, 90),
            "key99": pct(keys, 99),
            "cpu": None if cpu is None else cpu / 1e4,
            "ticks_s": ticks / secs if secs > 0 else 0,
            "wk_s": rate(records, pieces, secs, "wk"),
            "idlew_s": rate(records, pieces, secs, "idlew"),
        }
        for i, win in enumerate(wins):
            row = frame_columns([r for r in frames if r.get("win") == win], pieces)
            row.update(
                phase=name,
                win="-" if win is None else str(win),
                secs=secs,
                dropped=(end - start) / 1e6 - secs,
                fps=row["frames"] / secs if secs > 0 else 0,
                process=process if i == 0 else None,
            )
            rows.append(row)
    marks = [r["name"] for r in records if r["ev"] == "mark"]
    return frontend, rows, marks


def main(paths):
    print(
        "| 文件 | 段 | 窗口 | 秒 | 去掉的秒数 | 上屏帧/秒 | 没上屏的帧 | 帧间隔 p50/p99 ms "
        "| 画一帧 p50/p99 ms | slack p50 ms（晚了的帧） | 键数 | 按键到上屏 p50/p90/p99 ms | CPU % "
        "| tick/秒 | 唤醒/秒 中断（空闲） |"
    )
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    notes = []
    waits = []
    for path in paths:
        frontend, rows, marks = summarize(path)
        name = path.rsplit("/", 1)[-1]
        for r in rows:
            slack = "-" if r["slack50"] is None else f"{ms(r['slack50'])}（{r['late']}）"
            p = r["process"]
            if p is None:
                process = "〃 | 〃 | 〃 | 〃 | 〃"
            else:
                cpu = "-" if p["cpu"] is None else f"{p['cpu']:.2f}"
                wake = (
                    "-"
                    if p["wk_s"] is None
                    else f"{p['wk_s']:.1f}（{p['idlew_s']:.1f}）"
                )
                process = (
                    f"{p['keys']} | {ms(p['key50'])} / {ms(p['key90'])} / {ms(p['key99'])} "
                    f"| {cpu} | {p['ticks_s']:.1f} | {wake}"
                )
            print(
                f"| {name}（{frontend}） | {r['phase']} | {r['win']} | {r['secs']:.1f} "
                f"| {r['dropped']:.1f} | {r['fps']:.1f} "
                f"| {r['failed']} | {ms(r['gap50'])} / {ms(r['gap99'])} "
                f"| {ms(r['dur50'])} / {ms(r['dur99'])} | {slack} | {process} |"
            )
        state = [m for m in marks if m in ("occluded", "visible", "focused", "unfocused")]
        if state:
            notes.append(f"- {name}: {', '.join(state)}")
        stuck = [m for m in marks if m in ("unsettled", "unechoed")]
        if stuck:
            waits.append(f"- {name}: {', '.join(stuck)}")
    if notes:
        print("\n窗口状态变化（focused、occluded 的时段已经从各段里去掉）：")
        print("\n".join(notes))
    if waits:
        print(
            "\n脚本等 shell 等到了上限（unsettled：没等到提示符；unechoed：打的字没回显），"
            "这些文件的数字不可信："
        )
        print("\n".join(waits))


if __name__ == "__main__":
    main(sys.argv[1:])
