"""把 xctrace time-profile 导出的样本按"帧阶段 × 归属层"汇总（只看主线程、Running 样本）。
用法：python3 -I attr.py <time-profile 导出的 xml> <帧数>（run.sh 会调用）
"""
import sys
import xml.etree.ElementTree as ET
from collections import Counter

path, frames = sys.argv[1], int(sys.argv[2])
root = ET.parse(path).getroot()
ids = {}


def resolve(e):
    r = e.get("ref")
    if r is not None:
        return ids[r]
    i = e.get("id")
    if i is not None:
        ids[i] = e
    for c in e:
        resolve(c)
    return e


PHASES = [
    ("device_poll", "poll(等 GPU)"),
    ("5Frame7present", "present(编码+提交)"),
    ("Frame4pane", "pane(建实例+上传)"),
    ("begin_frame_at", "begin_frame"),
]


def layer(frames_):
    # frames_ 叶子在前。先看叶子一侧有没有落在 Metal / 驱动里
    for name, binary in frames_:
        b = binary or ""
        if any(k in b for k in ("AGX", "Metal", "IOGPU", "IOAccelerator", "QuartzCore")):
            return "Metal/驱动"
        if b != "render-bench":
            continue  # libsystem_malloc、libobjc 等：归到最近的 Rust 调用方
        n = name or ""
        if "wgpu_hal" in n:
            return "wgpu-hal"
        if "wgpu_core" in n or "naga" in n:
            return "wgpu-core"
        if "4wgpu" in n or "wgpu..util" in n or "util10belt" in n or "StagingBelt" in n:
            return "wgpu(前端)"
        if "sotty_render" in n or "sotty_core" in n:
            return "sotty-render"
        if "render_bench" in n:
            return "bench 本身"
    return "其他"


total = Counter()
cell = Counter()
main = 0
for row in root.iter("row"):
    row = resolve(row)
    th = row.find("thread")
    th = ids.get(th.get("ref"), th) if th is not None else None
    if th is None or "Main Thread" not in (th.get("fmt") or ""):
        continue
    st = row.find("thread-state")
    st = ids.get(st.get("ref"), st) if st is not None else None
    if st is not None and (st.get("fmt") or "") != "Running":
        continue
    bt = row.find("tagged-backtrace")
    if bt is None:
        bt = row.find("backtrace")
    if bt is None:
        continue
    bt = ids.get(bt.get("ref"), bt) if bt.get("ref") else bt
    fs = []
    for f in bt.iter("frame"):
        f = ids.get(f.get("ref"), f) if f.get("ref") else f
        b = f.find("binary")
        b = (ids.get(b.get("ref"), b) if b is not None and b.get("ref") else b)
        fs.append((f.get("name"), b.get("name") if b is not None else None))
    names = " ".join(n or "" for n, _ in fs)
    if "steady" not in names and "render_bench4main" not in names:
        continue
    phase = next((p for k, p in PHASES if k in names), "其余(造内容等)")
    main += 1
    total[phase] += 1
    cell[(phase, layer(fs))] += 1

print(f"主线程 Running 样本 {main} 个（每个约 1 ms），帧数 {frames}")
for p, n in total.most_common():
    print(f"{p:18} {n:6}  {n * 1000 / frames:7.1f} µs/帧")
    for (pp, l), m in sorted(cell.items(), key=lambda x: -x[1]):
        if pp == p:
            print(f"    {l:12} {m:6}  {m * 1000 / frames:7.1f} µs/帧")
