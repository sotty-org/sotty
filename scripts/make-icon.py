#!/usr/bin/env python3
"""画 Kelp 的占位图标：深色圆角方块上一个绿色的 `>_`，输出 1024×1024 的 RGBA PNG。

只用标准库，打包脚本（package-macos.sh）每次现画，仓库里不放图片。边缘用距离场算覆盖率做抗锯齿。
尺寸按 macOS 图标网格：1024 的画布里放 824 的圆角方块，四周留透明边。

用法：python3 scripts/make-icon.py <输出.png>
"""

import math
import struct
import sys
import zlib

SIZE = 1024
BOX = (100.0, 100.0, 924.0, 924.0)  # 圆角方块：左、上、右、下
RADIUS = 185.0
TOP = (0x1D, 0x2A, 0x33)  # 方块上沿的颜色，往下渐变到 BOTTOM
BOTTOM = (0x0F, 0x17, 0x1D)
INK = (0x6F, 0xCF, 0x97)  # `>_` 的颜色
STROKE = 28.0  # 笔画半宽
STROKES = [  # 线段两端，笔画是两端为半圆的胶囊形
    ((310.0, 365.0), (470.0, 512.0)),
    ((470.0, 512.0), (310.0, 659.0)),
    ((540.0, 659.0), (715.0, 659.0)),
]


def box_distance(x, y):
    """到圆角方块边的有符号距离，里面为负。"""
    left, top, right, bottom = BOX
    cx, cy = (left + right) / 2, (top + bottom) / 2
    hx, hy = (right - left) / 2 - RADIUS, (bottom - top) / 2 - RADIUS
    dx, dy = abs(x - cx) - hx, abs(y - cy) - hy
    outside = math.hypot(max(dx, 0.0), max(dy, 0.0))
    inside = min(max(dx, dy), 0.0)
    return outside + inside - RADIUS


def stroke_distance(x, y):
    best = math.inf
    for (ax, ay), (bx, by) in STROKES:
        vx, vy = bx - ax, by - ay
        t = ((x - ax) * vx + (y - ay) * vy) / (vx * vx + vy * vy)
        t = min(max(t, 0.0), 1.0)
        best = min(best, math.hypot(x - ax - t * vx, y - ay - t * vy))
    return best - STROKE


def coverage(distance):
    return min(max(0.5 - distance, 0.0), 1.0)


def pixel(x, y):
    px, py = x + 0.5, y + 0.5
    alpha = coverage(box_distance(px, py))
    if alpha == 0.0:
        return (0, 0, 0, 0)
    t = (py - BOX[1]) / (BOX[3] - BOX[1])
    ink = coverage(stroke_distance(px, py))
    rgb = []
    for top, bottom, fg in zip(TOP, BOTTOM, INK):
        bg = top + (bottom - top) * t
        rgb.append(round(bg + (fg - bg) * ink))
    return (*rgb, round(alpha * 255))


def png(width, height, rows):
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    raw = b"".join(b"\x00" + row for row in rows)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: make-icon.py <output.png>")
    rows = []
    for y in range(SIZE):
        row = bytearray()
        for x in range(SIZE):
            row.extend(pixel(x, y))
        rows.append(bytes(row))
    with open(sys.argv[1], "wb") as f:
        f.write(png(SIZE, SIZE, rows))


if __name__ == "__main__":
    main()
