#!/usr/bin/env python3
"""不开窗口的自检：analyze.py 对造出来的数据给出已知的结果；probe 在一个 PTY 里跑，切换的次数、
间隔和写出去的字节对。capture 要真窗口和录屏权限，这里测不到，见 README 的手动步骤。

    selfcheck.py <probe 可执行文件>
"""

import fcntl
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


def synthetic():
    # timebase 1：tick 就是纳秒。5 次校准、10 次正式切换，延迟 10..19 ms，第 7 次画不出来。
    ms = 1_000_000
    toggles, frames, t, on = [], [], 0, False
    for k in range(15):
        on = not on
        t += 100 * ms
        cal = k < 5
        toggles.append((cal, on, t))
        if k == 11:
            continue
        lat = 5 * ms if cal else (10 + k - 5) * ms
        frames.append((t + lat - 2 * ms, 200 if not on else 20))  # 变之前还是旧状态
        frames.append((t + lat, 200 if on else 20))
    r = analyze.analyze(1, toggles, frames)
    check(r["n"] == 9 and r["missed"] == 1, f"synthetic pairs 9 and misses 1: {r}")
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
    with tempfile.TemporaryDirectory() as d:
        probe_log, capture_log = os.path.join(d, "p.tsv"), os.path.join(d, "c.tsv")
        with open(probe_log, "w") as f:
            f.write("# probe timebase=1/1\n")
            for i, (cal, on, t0) in enumerate(toggles):
                f.write(f"{i}\t{'c' if cal else ''}{int(on)}\t{t0}\n")
        with open(capture_log, "w") as f:
            f.writelines(f"{shown}\t{luma}\n" for shown, luma in frames)
        cli = subprocess.run(
            [sys.executable, "-I", analyze.__file__, probe_log, capture_log],
            capture_output=True, text=True)
        check(cli.returncode == 3 and cli.stdout.startswith("JSON "), f"invalid run exits 3: {cli.returncode}")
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
            check(out.count(b"kelp latency probe scroll") > 50, f"{scene}: scroll output between toggles")


synthetic()
if len(sys.argv) > 1:
    probe_checks(os.path.abspath(sys.argv[1]))
else:
    print("skip probe checks: no probe binary given")
print("selfcheck: " + ("PASS" if not failures else f"{len(failures)} failed"))
sys.exit(1 if failures else 0)
