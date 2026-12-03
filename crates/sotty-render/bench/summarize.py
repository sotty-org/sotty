"""把 run.sh 的结果汇总成 Markdown 表：每项取 REPS 轮的中位数，列出新渲染器、原型和比值。"""
import json
import statistics
from collections import defaultdict
from pathlib import Path

res = Path(__file__).parent / "results"


def load(name):
    out = defaultdict(list)
    for line in (res / name).read_text().splitlines():
        d = json.loads(line)
        out[d["scenario"]].append(d)
    return out


new, proto = load("new.jsonl"), load("proto.jsonl")


def med(rows, key):
    vals = [r[key] for r in rows if key in r]
    return statistics.median(vals) if vals else None


def proto_val(rows, key):
    # 原型的字段是 {"p50":..,"p99":..} 形式
    vals = []
    for r in rows:
        v = r.get(key)
        if isinstance(v, dict):
            vals.append(v)
    return vals


def fmt(v, d=3):
    return "—" if v is None else f"{v:.{d}f}"


def ratio(a, b):
    return "—" if a is None or b in (None, 0) else f"{a / b:.2f}"


print("| 场景 | 指标 | sotty-render | render-proto | 比值（新/原型） |")
print("|---|---|---|---|---|")
for sc in ["5k-full", "200x50-full", "200x50-line", "5k-line"]:
    n, p = new.get(sc, []), proto.get(sc, [])
    frame_p50 = statistics.median([x["p50"] for x in proto_val(p, "frame_ms")]) if p else None
    frame_p99 = statistics.median([x["p99"] for x in proto_val(p, "frame_ms")]) if p else None
    build = statistics.median([b["p50"] + u["p50"] for b, u in zip(proto_val(p, "build_ms"), proto_val(p, "upload_ms"))]) if p else None
    gpu = statistics.median([x["p50"] for x in proto_val(p, "gpu_wait_ms")]) if p else None
    up = med(p, "upload_mb_per_frame")
    up = up * 1024 if up is not None else None
    rows = [
        ("帧时间 p50 ms（CPU+GPU 串行）", med(n, "frame_p50"), frame_p50, 3),
        ("帧时间 p99 ms", med(n, "frame_p99"), frame_p99, 3),
        ("构建+上传 p50 ms", med(n, "build_upload_p50"), build, 4),
        ("GPU 等待 p50 ms", med(n, "gpu_wait_p50"), gpu, 3),
        ("每帧上传 KB", med(n, "upload_kb_per_frame"), up, 1),
        ("max RSS MB", (med(n, "rss") or 0) / 2**20, (med(p, "rss") or 0) / 2**20, 0),
    ]
    for label, a, b, d in rows:
        print(f"| {sc} | {label} | {fmt(a, d)} | {fmt(b, d)} | {ratio(a, b)} |")

print()
print("| 冷字形场景 | 新字形数 | 首帧主线程 ms | 最长一帧 ms | 帧数 | 全部画好 ms |")
print("|---|---|---|---|---|---|")
for sc in ["cold-cjk", "cold-emoji", "cold-sym", "cold-cjk-400x120"]:
    n = new.get(sc, [])
    if n:
        print(f"| {sc} | {n[0]['distinct']} | {fmt(med(n, 'first_frame_ms'), 2)} | {fmt(med(n, 'max_frame_ms'), 2)} | {fmt(med(n, 'frames'), 0)} | {fmt(med(n, 'all_ready_ms'), 1)} |")

print()
s = new.get("startup", [])
if s:
    print(f"启动到首帧（离屏，200x50）：中位数 {med(s, 'first_frame_ms'):.1f} ms（{', '.join(str(x['first_frame_ms']) for x in s)}）")
print()
print("机器负载（每轮开始时）：")
print()
print("```")
print((res / "load.tsv").read_text().rstrip())
print("```")
