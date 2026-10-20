#!/usr/bin/env python3
"""把 results/bench.jsonl + results/mem.tsv 汇总成 Markdown 表格（多次重复取中位数，并给出范围）。"""
import json
import re
import statistics
import sys
from collections import defaultdict
from pathlib import Path

root = Path(__file__).resolve().parent / "results"
runs, cold = [], defaultdict(list)
for line in (root / "bench.jsonl").read_text().splitlines():
    d = json.loads(line)
    if "cold" in d:
        cold[d["tag"]].append(d["cold"])
    else:
        runs.append(d)

mem = {}
if (root / "mem.tsv").exists():
    for line in (root / "mem.tsv").read_text().splitlines()[1:]:
        tag, rss, peak = line.split("\t")
        mem[tag] = (int(rss or 0), int(peak or 0))

groups = defaultdict(list)
for d in runs:
    groups[re.sub(r"-r\d+$", "", d["tag"])].append(d)


def med(vals):
    return statistics.median(vals) if vals else 0.0


def rng(vals, fmt="{:.0f}"):
    if len(vals) <= 1:
        return fmt.format(vals[0]) if vals else "-"
    return f"{fmt.format(med(vals))} ({fmt.format(min(vals))}–{fmt.format(max(vals))})"


def g(d, k, p):
    return d.get(k, {}).get(p, 0.0)


print("### 窗口模式（present 到屏幕）\n")
print("| 场景 | 网格 | surface | damage | present | 次数 | FPS 中位(范围) | 帧时间 p50 / p99 ms | 构建实例 p50 / p99 ms | 上传 p50 ms | acquire p50 / p99 ms | 提交+present p50 / p99 ms | GPU 等待 p50 ms | 每帧上传 MB | 被遮挡跳过 |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
for tag, ds in groups.items():
    if ds[0]["cmd"] != "bench":
        continue
    d0 = ds[0]
    f = lambda k, p: med([g(d, k, p) for d in ds])
    gw = f("gpu_wait_ms", "p50")
    print(
        f"| {tag} | {d0['cols']}x{d0['rows']} | {d0['surface'][0]}x{d0['surface'][1]} | {'行级' if d0['damage'] else '全量'} | {d0['present']} | {len(ds)} | "
        f"{rng([d['fps'] for d in ds])} | {f('frame_ms','p50'):.2f} / {f('frame_ms','p99'):.2f} | {f('build_ms','p50'):.3f} / {f('build_ms','p99'):.3f} | "
        f"{f('upload_ms','p50'):.3f} | {f('acquire_ms','p50'):.2f} / {f('acquire_ms','p99'):.2f} | {f('submit_present_ms','p50'):.3f} / {f('submit_present_ms','p99'):.3f} | "
        f"{gw:.3f} | {med([d['upload_mb_per_frame'] for d in ds]):.3f} | {sum(d['skipped'] for d in ds)} |"
    )

print("\n### 离屏模式（无 present，每帧 submit 后 poll(Wait) 等 GPU 完成 = CPU+GPU 串行）\n")
print("| 场景 | 网格 | 渲染目标 | 实例数 | 串行帧率 | 帧时间 p50 / p99 ms | 构建 p50 ms | 上传 p50 ms | submit p50 ms | GPU 等待 p50 / p99 ms |")
print("|---|---|---|---|---|---|---|---|---|---|")
for tag, ds in groups.items():
    if ds[0]["cmd"] != "offscreen":
        continue
    d = ds[0]
    print(
        f"| {tag} | {d['cols']}x{d['rows']} | {d['surface'][0]}x{d['surface'][1]} | {d['instances']} | {d['fps']:.0f} | {g(d,'frame_ms','p50'):.2f} / {g(d,'frame_ms','p99'):.2f} | "
        f"{g(d,'build_ms','p50'):.3f} | {g(d,'upload_ms','p50'):.3f} | {g(d,'submit_ms','p50'):.3f} | {g(d,'gpu_wait_ms','p50'):.3f} / {g(d,'gpu_wait_ms','p99'):.3f} |"
    )

print("\n### 冷字形（首次遇到大量新汉字）\n")
print("| 场景 | 帧 | 新字形 | 构建总 ms | shaping ms | 光栅化 ms | 图集上传 ms | 上传 KB | 每字形 µs |")
print("|---|---|---|---|---|---|---|---|---|")
for tag, cs in cold.items():
    for c in cs:
        if c["new_glyphs"] == 0 and c["frame"] > 4:
            continue
        per = c["build_ms"] * 1000 / c["new_glyphs"] if c["new_glyphs"] else 0
        print(f"| {tag} | {c['frame']} | {c['new_glyphs']} | {c['build_ms']:.1f} | {c['shape_ms']:.1f} | {c['raster_ms']:.1f} | {c['atlas_upload_ms']:.1f} | {c['upload_kb']:.0f} | {per:.1f} |")

print("\n### 首帧（含冷启动字体加载）与内存（/usr/bin/time -l）\n")
print("| 场景 | 首帧 ms 中位 | 新字形 | 缓存字形 | 彩色字形 | max RSS MB 中位 | peak footprint MB 中位 |")
print("|---|---|---|---|---|---|---|")
for tag, ds in groups.items():
    tags = [d["tag"] for d in ds]
    rs = [mem[t][0] / 2**20 for t in tags if t in mem]
    pk = [mem[t][1] / 2**20 for t in tags if t in mem]
    ff = [d.get("first_frame_ms", 0) for d in ds]
    print(
        f"| {tag} | {med(ff):.1f} | {ds[0].get('glyph_misses','-')} | {ds[0].get('cached_glyphs','-')} | {ds[0].get('color_glyphs','-')} | "
        f"{rng(rs, '{:.0f}')} | {rng(pk, '{:.0f}')} |"
    )
if len(sys.argv) > 1:
    print("\nfallback:")
    for d in runs:
        if d.get("fallback"):
            print(d["tag"], d["fallback"])
