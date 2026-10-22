"""一个进程的唤醒次数：每隔 interval 秒读一次 proc_pid_rusage（rusage_info_v2），打印增量。

    python3 -I experiments/frame-bench/wakeups.py <pid> <interval 秒> <次数>

两个计数都是累计的，这里打印的是每个间隔里涨了多少：
- 中断唤醒（ri_interrupt_wkups）：和定时器一一对应，判据看它；
- 空闲唤醒（ri_pkg_idle_wkups，也就是 top 的 IDLEW）：只在 CPU 本来闲着时才算，随系统负载变动，
  只当旁证。

【实测】每 100 ms 睡醒一次的进程每 2 秒中断唤醒 19–20 次、空闲唤醒 0；每 1 ms 一次的中断唤醒
1579–1604 次、空闲唤醒 9–196 次（系统负载 5–10）。同一个进程的空闲唤醒能差 20 倍。
"""

import ctypes
import sys
import time

FIELDS = (
    "user_time", "system_time", "pkg_idle_wkups", "interrupt_wkups", "pageins",
    "wired_size", "resident_size", "phys_footprint", "proc_start_abstime",
    "proc_exit_abstime", "child_user_time", "child_system_time", "child_pkg_idle_wkups",
    "child_interrupt_wkups", "child_pageins", "child_elapsed_abstime", "diskio_bytesread",
    "diskio_byteswritten",
)
RUSAGE_INFO_V2 = 2


class RusageInfoV2(ctypes.Structure):
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [(n, ctypes.c_uint64) for n in FIELDS]


libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)


def read(pid):
    """(空闲唤醒, 中断唤醒)，累计值。"""
    info = RusageInfoV2()
    if libproc.proc_pid_rusage(pid, RUSAGE_INFO_V2, ctypes.byref(info)) != 0:
        raise OSError(ctypes.get_errno(), f"proc_pid_rusage({pid})")
    return info.pkg_idle_wkups, info.interrupt_wkups


def main(pid, interval, samples):
    prev = read(pid)
    total = [0, 0]
    for _ in range(samples):
        time.sleep(interval)
        cur = read(pid)
        idle, interrupt = cur[0] - prev[0], cur[1] - prev[1]
        total[0] += idle
        total[1] += interrupt
        print(f"{interval:g} s: interrupt {interrupt}, idle {idle}")
        prev = cur
    secs = interval * samples
    print(f"per second: interrupt {total[1] / secs:.1f}, idle {total[0] / secs:.1f}")


if __name__ == "__main__":
    main(int(sys.argv[1]), float(sys.argv[2]), int(sys.argv[3]))
