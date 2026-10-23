#!/usr/bin/env python3
"""把 probe 的切换（T0）和 capture 的帧（T1，WindowServer 显示的时刻）配对，算输出延迟。

    analyze.py probe.tsv capture.tsv [--label kelp-idle]

- 亮暗的阈值由开头的校准切换定：每次校准切换到下一次之间最后一帧的亮度，按状态分两组，取两组
  中位数的中点。两组差不到 30 时报错（多半是 capture 抓的地方不在格子上）。
- 每次正式切换：T0 之后第一帧亮度落在新状态那一边的，就是 T1。下一次切换之前都没看到的，记作
  missed（这次切换没画出来就被下一次盖掉了，或者 capture 丢了帧），不算进分位数。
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


def pct(v, p):
    v = sorted(v)
    return v[int((len(v) - 1) * p)] if v else float("nan")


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

    latency, missed = [], 0
    i = 0
    for (cal, on, t0), end in zip(toggles, ends):
        if cal:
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
    return {
        "n": len(latency),
        "missed": missed,
        "on_luma": on_level,
        "off_luma": off_level,
        "p50": round(pct(latency, 0.5), 3),
        "p90": round(pct(latency, 0.9), 3),
        "p99": round(pct(latency, 0.99), 3),
        "max": round(max(latency), 3) if latency else float("nan"),
        "min": round(min(latency), 3) if latency else float("nan"),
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
    print("JSON " + json.dumps(result))


if __name__ == "__main__":
    main()
