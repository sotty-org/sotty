#!/usr/bin/env python3
"""不开窗口的自检：analyze.py 对造出来的数据给出已知的结果；probe 在一个 PTY 里跑，切换的次数、
间隔和写出去的字节对。capture 要真窗口和录屏权限，这里测不到，见 README 的手动步骤。

    selfcheck.py <probe 可执行文件>
"""

import fcntl
import json
import os
import struct
import subprocess
import sys
import tempfile
import termios
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import analyze  # noqa: E402

failures = []


def check(ok, what):
    print(("ok   " if ok else "FAIL ") + what)
    if not ok:
        failures.append(what)


MS = 1_000_000


def make(formal, skip=(), cut=None, gap=lambda k: 100):
    """造 probe 和 capture 的数据，timebase 1（tick 就是纳秒）。5 次校准、formal 次正式切换，再加一次
    只用来给前一次收尾的切换（最后一次后面没有下一次，analyze 不统计它）。第 k 次切换在上一次之后
    gap(k) ms，延迟 10 + (k - 5) % 10 ms（校准 5 ms）；skip 里的切换画不出来；cut 以后的帧丢掉
    （capture 先停了）。"""
    toggles, frames, t, on = [], [], 0, False
    for k in range(5 + formal + 1):
        on = not on
        t += gap(k) * MS
        cal = k < 5
        toggles.append((cal, on, t))
        if k in skip:
            continue
        lat = 5 * MS if cal else (10 + (k - 5) % 10) * MS
        frames.append((t + lat - 2 * MS, 200 if not on else 20))  # 变之前还是旧状态
        frames.append((t + lat, 200 if on else 20))
    if cut is not None:
        frames = [f for f in frames if f[0] < cut]
    return toggles, frames


def no_constant(name):
    raise ValueError(f"{name} is not JSON")


def probe_text(toggles, timebase="1/1"):
    return f"# probe timebase={timebase}\n" + "".join(
        f"{i}\t{'c' if cal else ''}{int(on)}\t{t0}\n" for i, (cal, on, t0) in enumerate(toggles))


def cli(toggles, frames, text=None, stopped=None):
    """跑 analyze.py 的命令行，返回退出码和按严格 JSON 解析出来的结果（Infinity、NaN 解析失败是 None）。
    `text` 给了就原样当 probe 的记录，不用 `toggles`；`stopped` 给了就像 capture 一样在最后写上停的时刻。"""
    with tempfile.TemporaryDirectory() as d:
        probe_log, capture_log = os.path.join(d, "p.tsv"), os.path.join(d, "c.tsv")
        with open(probe_log, "w") as f:
            f.write(probe_text(toggles) if text is None else text)
        with open(capture_log, "w") as f:
            f.writelines(f"{shown}\t{luma}\n" for shown, luma in frames)
            if stopped is not None:
                f.write(f"# frames={len(frames)} stopped={stopped}\n")
        r = subprocess.run(
            [sys.executable, "-I", analyze.__file__, probe_log, capture_log],
            capture_output=True, text=True)
    cli.stderr = r.stderr
    try:
        result = json.loads(r.stdout.split("JSON ", 1)[1], parse_constant=no_constant)
    except (IndexError, ValueError):
        result = None
    return r.returncode, result


def synthetic():
    # 10 次正式切换，延迟 10..19 ms，第 7 次（k = 11）画不出来。
    toggles, frames = make(10, skip={11})
    r = analyze.analyze(1, toggles, frames)
    check(r["n"] == 9 and r["missed"] == 1, f"synthetic pairs 9 and misses 1: {r}")
    check(r["outside_capture"] == 1, "the closing toggle is not counted")
    check(r["min"] == 10 and r["max"] == 19, "synthetic latencies are 10..19 ms")
    check(r["on_luma"] == 200 and r["off_luma"] == 20, "calibration levels")
    check(not r["valid"] and r["missed_ratio"] == 0.1, "10% missed is invalid")
    check(r["missed_gap_min"] == 100, "missed toggle waited the whole 100 ms gap")
    # 1 + 9 个值，missed 排在最后：p50 是看到的第 5 个（14），下标 9 那个是 missed。
    check(r["p50"] == 14, f"p50 counts the missed toggle: {r['p50']}")
    check(analyze.pct_censored([1, 2, 3], 1, 1.0) is None, "a percentile inside the missed is null")
    check(analyze.pct_censored([], 0, 0.5) is None, "no toggles: null")
    # 200 次里 1 次 missed（0.5%）：有效；p99 的下标 197 还在看到的那些里，是第二大的。
    lat = list(range(1, 200))
    check(analyze.pct_censored(lat, 1, 0.99) == 198, "0.5% missed: p99 still measured")
    # 200 次里 3 次 missed（1.5%）：下标 197 落进 missed，p99 是 null。
    check(analyze.pct_censored(list(range(1, 198)), 3, 0.99) is None, "1.5% missed: p99 is null")
    code, out = cli(toggles, frames)
    check(code == 3 and out is not None and not out["valid"], f"invalid run exits 3: {code}")

    # 恰好 1%：还算有效，退出码 0。
    code, out = cli(*make(100, skip={50}))
    check(code == 0 and out is not None and out["valid"] and out["missed_ratio"] == 0.01,
          f"exactly 1% missed is still valid: {code} {out and out['missed_ratio']}")

    # 两次 missed，等的间隔不同（100、110 ms）：missed_gap_min 取小的。
    r = analyze.analyze(1, *make(10, skip={7, 8}, gap=lambda k: 100 + 10 * (k % 2)))
    check(r["missed"] == 2 and r["missed_gap_min"] == 100, f"missed_gap_min is the smallest gap: {r['missed_gap_min']}")

    # 只有收尾那次画不出来：以前算成 missed、间隔是无穷大，输出 Infinity。capture 只记内容变了的帧，
    # 之后没有帧了，录到哪里看它写的 stopped=。
    toggles, frames = make(10, skip={15})
    code, out = cli(toggles, frames, stopped=toggles[-1][2] + 50 * MS)
    check(code == 0 and out is not None and out["missed"] == 0 and out["n"] == 10
          and out["outside_capture"] == 1, f"unseen closing toggle is not missed: {code} {out}")
    # 老记录没有 stopped=：录到最后一帧为止，倒数第二次的整段不在里面，判无效（更严）。
    code, out = cli(toggles, frames)
    check(code == 3 and out is not None and out["outside_capture"] == 2,
          f"without stopped= the range ends at the last frame: {code} {out}")

    # capture 比 probe 先停：k = 9 那次画出来以后就没有帧了。之后的切换不算 missed，算 outside_capture；
    # 除了收尾那次还有别的在外面，测量无效。
    toggles, frames = make(10)
    cut = toggles[9][2] + 20 * MS
    code, out = cli(toggles, frames=[f for f in frames if f[0] < cut])
    check(code == 3 and out is not None and not out["valid"] and out["missed"] == 0 and out["n"] == 4
          and out["outside_capture"] == 7, f"toggles after capture stopped are outside, invalid: {code} {out}")
    # 200 次正式切换只录到前 10 次（ac9 的例子）：不能当成有效的 n = 10。
    toggles, frames = make(200)
    cut = toggles[16][2]
    code, out = cli(toggles, frames=[f for f in frames if f[0] < cut])
    check(code == 3 and out is not None and out["n"] == 10 and out["outside_capture"] == 191,
          f"capturing only a short stretch exits 3: {code} {out}")
    # 最后一帧正好落在收尾那次切换的 T0 上：倒数第二次的整段都录到了，照常统计。
    toggles, frames = make(10)
    end = toggles[-1][2]
    frames = [f for f in frames if f[0] < end] + [(end, 200 if toggles[-2][1] else 20)]
    code, out = cli(toggles, frames)
    check(code == 0 and out is not None and out["n"] == 10 and out["outside_capture"] == 1,
          f"a toggle whose next one is the last frame is counted: {code} {out}")

    # probe 的记录不完整或者不对：报错退出（退出码 1），说明哪一行不对，不出结果，也不是崩溃。
    toggles, frames = make(10)
    good = probe_text(toggles)
    bad = {
        # 最后一行的 T0 只写了一半，比上一行小
        "the last T0 is cut short": good[:-4],
        "the last line stops after the state": good[: good.rstrip("\n").rindex("\t")],
        "timebase 0": probe_text(toggles, "0/1"),
        "timebase 1/0": probe_text(toggles, "1/0"),
        "an unknown state": good.replace("\t1\t", "\t2\t", 1),
        "a calibration toggle after a formal one": probe_text(
            toggles[:6] + [(True, toggles[6][1], toggles[6][2])] + toggles[7:]),
        "toggles out of order": probe_text(toggles[:7] + [toggles[8], toggles[7]] + toggles[9:]),
    }
    for what, text in bad.items():
        code, out = cli(toggles, frames, text)
        check(code == 1 and out is None and "Traceback" not in cli.stderr,
              f"{what} is rejected: {code} {cli.stderr.strip()[-80:]}")

    # 一次正式切换都没统计到：max、min 是 null（NaN 不是合法的 JSON），判无效。
    code, out = cli(*make(0))
    check(code == 3 and out is not None and out["max"] is None and out["n"] == 0,
          f"no counted toggles: null max, invalid: {code} {out}")

    try:
        analyze.analyze(1, toggles, [(f, 100) for f, _ in frames])
        check(False, "flat luma is rejected")
    except ValueError:
        check(True, "flat luma is rejected")


def run_probe(probe, scene, count):
    master, slave = os.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    with tempfile.TemporaryDirectory() as d:
        log = os.path.join(d, "probe.tsv")
        start = time.monotonic()
        p = subprocess.Popen(
            [probe, "--count", str(count), "--scene", scene, "--out", log, "--seed", "7"],
            stdin=slave, stdout=slave, stderr=slave, close_fds=True)
        os.close(slave)
        out = b""
        while True:
            try:
                chunk = os.read(master, 65536)
            except OSError:
                break
            if not chunk:
                break
            out += chunk
        p.wait()
        os.close(master)
        elapsed = time.monotonic() - start
        lines = open(log).read().splitlines()
    return p.returncode, out, lines, elapsed


def probe_checks(probe):
    for scene in ["idle", "scroll"]:
        code, out, lines, elapsed = run_probe(probe, scene, 20)
        check(code == 0, f"{scene}: probe exits 0")
        header, rows = lines[0], [l.split("\t") for l in lines[1:]]
        check("timebase=" in header and "block=7x9 at 17;56" in header, f"{scene}: header {header}")
        check(len(rows) == 25, f"{scene}: 5 calibration + 20 toggles logged")
        check([r[1] for r in rows[:5]] == ["c1", "c0", "c1", "c0", "c1"], f"{scene}: calibration states")
        t0 = [int(r[2]) for r in rows]
        numer, denom = map(int, header.split("timebase=")[1].split("/"))
        gaps = [(b - a) * numer / denom / 1e6 for a, b in zip(t0, t0[1:])]
        check(all(295 <= g <= 330 for g in gaps[:4]), f"{scene}: calibration gaps ~300 ms {gaps[:4]}")
        check(all(48 <= g <= 175 for g in gaps[5:]), f"{scene}: gaps in 50..150 ms (+slack)")
        check(out.count("█".encode() * 9) == 7 * 13, f"{scene}: 13 on-toggles of 7 rows")
        check(b"\x1b[?25l" in out and out.endswith(b"\x1b[?25h"), f"{scene}: cursor hidden, restored")
        has_region = b"\x1b[1;10r" in out
        check(has_region == (scene == "scroll"), f"{scene}: scroll region only in scroll")
        if scene == "scroll":
            check(out.count(b"sotty latency probe scroll") > 50, f"{scene}: scroll output between toggles")


synthetic()
if len(sys.argv) > 1:
    probe_checks(os.path.abspath(sys.argv[1]))
else:
    print("skip probe checks: no probe binary given")
print("selfcheck: " + ("PASS" if not failures else f"{len(failures)} failed"))
sys.exit(1 if failures else 0)
