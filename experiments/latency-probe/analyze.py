#!/usr/bin/env python3
"""把 probe 的切换（T0）和 capture 的帧（T1，WindowServer 显示的时刻）配对，算输出延迟。

    analyze.py probe.tsv capture.tsv [--label kelp-idle]

- 亮暗的阈值由开头的校准切换定：每次校准切换到下一次之间最后一帧的亮度，按状态分两组，取两组
  中位数的中点。两组差不到 30 时报错（多半是 capture 抓的地方不在格子上）。
- 每次正式切换：T0 之后第一帧亮度落在新状态那一边的，就是 T1。下一次切换之前都没看到的，记作
  missed（这次切换没画出来就被下一次盖掉了，或者 capture 丢了帧）。
- missed 也算进分位数：它的延迟至少是到下一次切换的间隔（50–150 ms），具体多少不知道，当作比
  所有看到的都长，排在最后。分位数落在 missed 里时给 null（只知道不小于 `missed_gap_min`）。
  capture 丢帧也会记成 missed，这样算只会把延迟算长，不会算短。
- missed 占比（`missed_ratio`）超过 1% 时这次测量无效：`valid` 为 false，退出码 3。这时 p99 已经
  靠不住了（落在 missed 里，或者紧挨着它们）。
- 只统计从 T0 到下一次切换整段都在 capture 的时间范围（第一帧到最后一帧）里的正式切换，其余的
  记作 `outside_capture`，看到没看到都不算：capture 比 probe 晚开或者先停时，两头的切换不会被
  当成 missed，也不会只把其中看到的那些算进去。最后一次切换后面没有下一次，总是算在这里面。
- `max`、`min` 只算看到的，不含 missed。
- 输出一行 JSON（前缀 `JSON `），时间是毫秒。
"""

import json
import re
import sys


def read_probe(path):
    timebase, toggles = None, []
    for line in open(path):
        if line.startswith("#"):
            m = re.search(r"timebase=(\d+)/(\d+)", line)
            if m:
                timebase = int(m.group(1)) / int(m.group(2))
            continue
        _, state, t0 = line.split("\t")
        toggles.append((state.startswith("c"), state[-1] == "1", int(t0)))
    if timebase is None:
        sys.exit(f"{path}: no timebase in the header")
    return timebase, toggles


def read_capture(path):
    frames = []
    for line in open(path):
        if not line.startswith("#"):
            shown, luma = line.split("\t")
            frames.append((int(shown), int(luma)))
    frames.sort()
    return frames


# 测量有效时 missed 占比的上限。
MAX_MISSED_RATIO = 0.01


def pct(v, p):
    v = sorted(v)
    return v[int((len(v) - 1) * p)] if v else float("nan")


def pct_censored(latency, missed, p):
    """latency 加上 missed 个"比所有看到的都长"的值，取分位数；落在 missed 里时是 None。"""
    n = len(latency) + missed
    if n == 0:
        return None
    k = int((n - 1) * p)
    return round(sorted(latency)[k], 3) if k < len(latency) else None


def analyze(timebase, toggles, frames):
    ms = lambda ticks: ticks * timebase / 1e6
    ends = [t for _, _, t in toggles[1:]] + [float("inf")]
    # 校准：每次校准切换之后、下一次切换之前最后一帧的亮度。
    levels = {True: [], False: []}
    for (cal, on, t0), end in zip(toggles, ends):
        if cal:
            seen = [luma for shown, luma in frames if t0 < shown < end]
            if seen:
                levels[on].append(seen[-1])
    if not levels[True] or not levels[False]:
        raise ValueError("calibration saw no frames for one of the states")
    on_level, off_level = pct(levels[True], 0.5), pct(levels[False], 0.5)
    if abs(on_level - off_level) < 30:
        raise ValueError(f"on {on_level} and off {off_level} are too close")
    threshold = (on_level + off_level) / 2
    is_on = (lambda luma: luma > threshold) if on_level > off_level else (lambda luma: luma < threshold)

    latency, missed, missed_gaps, outside = [], 0, [], 0
    first, last = frames[0][0], frames[-1][0]
    i = 0
    for (cal, on, t0), end in zip(toggles, ends):
        if cal:
            continue
        if t0 < first or end > last:
            outside += 1
            continue
        while i < len(frames) and frames[i][0] <= t0:
            i += 1
        j = i
        while j < len(frames) and frames[j][0] < end and is_on(frames[j][1]) != on:
            j += 1
        if j < len(frames) and frames[j][0] < end:
            latency.append(ms(frames[j][0] - t0))
        else:
            missed += 1
            missed_gaps.append(ms(end - t0))
    total = len(latency) + missed
    missed_ratio = missed / total if total else 1.0
    return {
        "valid": missed_ratio <= MAX_MISSED_RATIO,
        "n": len(latency),
        "missed": missed,
        "missed_ratio": round(missed_ratio, 4),
        "missed_gap_min": round(min(missed_gaps), 3) if missed_gaps else None,
        "outside_capture": outside,
        "on_luma": on_level,
        "off_luma": off_level,
        "p50": pct_censored(latency, missed, 0.5),
        "p90": pct_censored(latency, missed, 0.9),
        "p99": pct_censored(latency, missed, 0.99),
        "max": round(max(latency), 3) if latency else None,
        "min": round(min(latency), 3) if latency else None,
    }


def main():
    args = sys.argv[1:]
    label = None
    if "--label" in args:
        k = args.index("--label")
        label = args[k + 1]
        del args[k : k + 2]
    if len(args) != 2:
        sys.exit(__doc__)
    timebase, toggles = read_probe(args[0])
    result = analyze(timebase, toggles, read_capture(args[1]))
    if label:
        result = {"label": label, **result}
    # allow_nan=False：输出必须是合法的 JSON（Infinity、NaN 不是）。
    print("JSON " + json.dumps(result, allow_nan=False))
    if not result["valid"]:
        print(
            f"invalid: {result['missed']} of {result['n'] + result['missed']} toggles were never seen "
            f"(more than {MAX_MISSED_RATIO:.0%})",
            file=sys.stderr,
        )
        sys.exit(3)


if __name__ == "__main__":
    main()
