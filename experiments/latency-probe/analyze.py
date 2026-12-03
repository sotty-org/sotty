#!/usr/bin/env python3
"""把 probe 的切换（T0）和 capture 的帧（T1，WindowServer 显示的时刻）配对，算输出延迟。

    analyze.py probe.tsv capture.tsv [--label sotty-idle]

- 亮暗的阈值由开头的校准切换定：每次校准切换到下一次之间最后一帧的亮度，按状态分两组，取两组
  中位数的中点。两组差不到 30 时报错（多半是 capture 抓的地方不在格子上）。
- 每次正式切换：T0 之后第一帧亮度落在新状态那一边的，就是 T1。下一次切换之前都没看到的，记作
  missed（这次切换没画出来就被下一次盖掉了，或者 capture 丢了帧）。
- missed 也算进分位数：它的延迟至少是到下一次切换的间隔（50–150 ms），具体多少不知道，当作比
  所有看到的都长，排在最后。分位数落在 missed 里时给 null（只知道不小于 `missed_gap_min`）。
  capture 丢帧也会记成 missed，这样算只会把延迟算长，不会算短。
- missed 占比（`missed_ratio`）超过 1% 时这次测量无效：`valid` 为 false，退出码 3。这时 p99 已经
  靠不住了（落在 missed 里，或者紧挨着它们）。
- 只统计从 T0 到下一次切换整段都在 capture 的时间范围里的正式切换，其余的
  记作 `outside_capture`，看到没看到都不算。最后一次切换后面没有下一次，总是算在这里面；除了它
  还有别的，就是 capture 比 probe 先停了，只录到一段，这次测量也无效（退出码 3）。capture 晚开时
  会错过校准，直接报错退出。capture 只记内容变了的帧，时间范围的结尾取它最后写的
  `stopped=`（停的时刻）；没有这一项的老记录取最后一帧，更严。
- probe 的记录要完整：timebase 大于 0，每行三列，校准在正式切换之前，T0 严格递增。不满足时报错
  退出。probe 被打断、最后一行的 T0 只写了一半时，它比上一行小，也在这里查出来。
- `max`、`min` 只算看到的，不含 missed。
- 输出一行 JSON（前缀 `JSON `），时间是毫秒。
"""

import json
import re
import sys


def read_probe(path):
    timebase, toggles = None, []
    for k, line in enumerate(open(path), 1):
        if line.startswith("#"):
            m = re.search(r"timebase=(\d+)/(\d+)", line)
            if m and int(m.group(1)) > 0 and int(m.group(2)) > 0:
                timebase = int(m.group(1)) / int(m.group(2))
            continue
        fields = line.rstrip("\n").split("\t")
        if len(fields) != 3 or fields[1] not in ("c0", "c1", "0", "1"):
            sys.exit(f"{path}:{k}: truncated or malformed line {line!r}")
        state, t0 = fields[1], int(fields[2])
        cal = state.startswith("c")
        if toggles and (t0 <= toggles[-1][2] or (cal and not toggles[-1][0])):
            sys.exit(f"{path}:{k}: toggles must increase in time, calibration first")
        toggles.append((cal, state[-1] == "1", t0))
    if timebase is None:
        sys.exit(f"{path}: no timebase greater than 0 in the header")
    return timebase, toggles


def read_capture(path):
    """返回帧（按显示时刻排好）和 capture 停的时刻（老记录没有，是 None）。"""
    frames, stopped = [], None
    for line in open(path):
        if line.startswith("#"):
            m = re.search(r"stopped=(\d+)", line)
            if m:
                stopped = int(m.group(1))
            continue
        shown, luma = line.split("\t")
        frames.append((int(shown), int(luma)))
    frames.sort()
    return frames, stopped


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


def analyze(timebase, toggles, frames, stopped=None):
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
    # 录到哪里：capture 停的时刻，没有就取最后一帧。
    last = max(frames[-1][0], stopped or 0)
    i = 0
    for (cal, on, t0), end in zip(toggles, ends):
        if cal:
            continue
        # 不用查 t0 < first：校准看到过帧，第一帧就在某次校准之后，而校准都在正式切换之前
        # （read_probe 查过）。
        if end > last:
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
        # 收尾那次总在外面；还有别的在外面，就是 capture 先停了，只录到一段。
        "valid": missed_ratio <= MAX_MISSED_RATIO and outside <= 1,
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
    result = analyze(timebase, toggles, *read_capture(args[1]))
    if label:
        result = {"label": label, **result}
    # allow_nan=False：输出必须是合法的 JSON（Infinity、NaN 不是）。
    print("JSON " + json.dumps(result, allow_nan=False))
    if not result["valid"]:
        if result["outside_capture"] > 1:
            why = f"{result['outside_capture'] - 1} toggles happened after capture stopped"
        else:
            why = (f"{result['missed']} of {result['n'] + result['missed']} toggles were never seen "
                   f"(more than {MAX_MISSED_RATIO:.0%})")
        print(f"invalid: {why}", file=sys.stderr)
        sys.exit(3)


if __name__ == "__main__":
    main()
