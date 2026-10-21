#!/usr/bin/env python3
"""画 Kelp 的 app 图标：白色连续圆角方块上一个绿色的像素 K，底下一层投影。

用户在白底和深底两个版本里选了白底。设计来自 orchestrator 的 logo 原型（SVG，用 rsvg-convert
渲染），原型目录已经不在了，这里按同样的参数用标准库重画：

- 画布 1024，方块是 n=5 的超椭圆（中心 512，半径 412，即 824 宽），描一圈 4 宽的浅灰边；
- 投影：方块形状下移 12、高斯模糊 σ=16、黑色、不透明度 0.22；
- K 在 9 列 × 13 行的格子上，每格 40，居中，颜色 #53C981。

每个尺寸直接按目标分辨率画，不从 1024 缩：

- K 的格线对齐到最近的整像素，正好在两个像素中间时取小的（和原型 crispEdges 的渲染结果一致）。
  像素字在 16、32 也保持锐利；按面积算覆盖率的话，小尺寸会糊成一片。
- 方块边缘用到边的近似距离算覆盖率。
- 投影用"到边的距离过正态分布函数"近似高斯模糊，方块的圆角半径远大于 σ，误差看不出来。

和原型的 rsvg 渲染逐像素比较（预乘 alpha 后）：各通道差最大 27/255，每个尺寸的平均差都不到 1。

输出 kelp-icon-<尺寸>.png（16 到 1024）和 Kelp.icns（用 macOS 的 iconutil 合成），提交在
assets/icon/ 里，打包脚本直接拷 Kelp.icns。改了这里要重新生成并一起提交：

用法：python3 scripts/make-icon.py assets/icon
"""

import math
import os
import struct
import subprocess
import sys
import tempfile
import zlib

SIZES = [16, 32, 64, 128, 256, 512, 1024]

CENTER, RADIUS, EXPONENT = 512.0, 412.0, 5.0  # 超椭圆，单位是 1024 画布的像素
TILE = (0xFF, 0xFF, 0xFF)
EDGE = (0xE3, 0xE7, 0xE4)
EDGE_WIDTH = 4.0
SHADOW_OFFSET, SHADOW_SIGMA, SHADOW_OPACITY = 12.0, 16.0, 0.22
INK = (0x53, 0xC9, 0x81)

# K 的轮廓，单位是格，(列, 行)，顺时针。
OUTLINE = [
    (0, 0), (3, 0), (3, 2), (4, 2), (4, 4), (5, 4), (5, 3), (6, 3), (6, 2), (9, 2),
    (9, 5), (8, 5), (8, 6), (7, 6), (7, 7), (5, 7), (5, 8), (7, 8), (7, 9), (8, 9),
    (8, 10), (9, 10), (9, 13), (6, 13), (6, 12), (5, 12), (5, 11), (4, 11), (4, 10),
    (3, 10), (3, 13), (0, 13),
]
COLS, ROWS, UNIT = 9, 13, 40.0


def inside_outline(x, y):
    """射线法：点在不在 K 的轮廓里。"""
    inside = False
    for (x1, y1), (x2, y2) in zip(OUTLINE, OUTLINE[1:] + OUTLINE[:1]):
        if (y1 > y) != (y2 > y) and x < x1 + (y - y1) * (x2 - x1) / (y2 - y1):
            inside = not inside
    return inside


CELLS = [(c, r) for r in range(ROWS) for c in range(COLS) if inside_outline(c + 0.5, r + 0.5)]


def grid_lines(size):
    """K 的格线在目标尺寸里的坐标（列线、行线），对齐到整像素。"""
    scale = size / 1024
    unit = UNIT * scale
    left = (1024 - COLS * UNIT) / 2 * scale
    top = (1024 - ROWS * UNIT) / 2 * scale
    xs = [math.ceil(left + i * unit - 0.5) for i in range(COLS + 1)]
    ys = [math.ceil(top + i * unit - 0.5) for i in range(ROWS + 1)]
    return xs, ys


def ink_pixels(size):
    """被 K 盖住的像素 (x, y)。格线都在整像素上，每个像素要么全盖住，要么没盖住。"""
    xs, ys = grid_lines(size)
    return {
        (px, py)
        for c, r in CELLS
        for py in range(ys[r], ys[r + 1])
        for px in range(xs[c], xs[c + 1])
    }


def tile_distance(x, y):
    """到超椭圆边的近似有符号距离（函数值除以梯度长度），里面为负。单位同输入。"""
    ax, ay = abs(x - CENTER), abs(y - CENTER)
    n = EXPONENT
    s = ax**n + ay**n
    if s < 1e-9:
        return -RADIUS
    f = s ** (1 / n) - RADIUS
    grad = s ** (1 / n - 1) * math.hypot(ax ** (n - 1), ay ** (n - 1))
    return f / grad


def overlap(d, lo, hi):
    """一个像素宽的区间 [d-0.5, d+0.5] 和 [lo, hi] 重叠的长度。"""
    return max(0.0, min(d + 0.5, hi) - max(d - 0.5, lo))


def pixel(x, y, scale, ink):
    """预乘 alpha 的 (r, g, b, a)，0..1。x、y 是目标尺寸里的像素中心。"""
    gx, gy = x / scale, y / scale
    d = tile_distance(gx, gy) * scale
    shadow_d = tile_distance(gx, gy - SHADOW_OFFSET) / SHADOW_SIGMA
    a = SHADOW_OPACITY * 0.5 * math.erfc(shadow_d / math.sqrt(2))
    color = [0.0, 0.0, 0.0, a]

    def over(rgb, alpha):
        for i in range(3):
            color[i] = rgb[i] / 255 * alpha + color[i] * (1 - alpha)
        color[3] = alpha + color[3] * (1 - alpha)

    tile = overlap(d, -math.inf, 0.0)
    if tile > 0:
        over(TILE, tile)
    half = EDGE_WIDTH * scale / 2
    edge = overlap(d, -half, half)
    if edge > 0:
        over(EDGE, edge)
    if ink:
        over(INK, 1.0)
    return color


def render(size):
    scale = size / 1024
    ink = ink_pixels(size)
    rows = []
    for py in range(size):
        row = bytearray()
        for px in range(size):
            r, g, b, a = pixel(px + 0.5, py + 0.5, scale, (px, py) in ink)
            if a <= 0:
                row.extend((0, 0, 0, 0))
            else:
                row.extend(round(min(v / a, 1.0) * 255) for v in (r, g, b))
                row.append(round(a * 255))
        rows.append(bytes(row))
    return png(size, size, rows)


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
        sys.exit("usage: make-icon.py <output-dir>")
    out = sys.argv[1]
    os.makedirs(out, exist_ok=True)
    images = {size: render(size) for size in SIZES}
    for size, data in images.items():
        with open(os.path.join(out, f"kelp-icon-{size}.png"), "wb") as f:
            f.write(data)
    # iconset 要的文件名：每个点尺寸一份 1x、一份 2x。
    with tempfile.TemporaryDirectory() as tmp:
        iconset = os.path.join(tmp, "Kelp.iconset")
        os.mkdir(iconset)
        for size in (16, 32, 128, 256, 512):
            for name, pixels in ((f"icon_{size}x{size}.png", size), (f"icon_{size}x{size}@2x.png", size * 2)):
                with open(os.path.join(iconset, name), "wb") as f:
                    f.write(images[pixels])
        subprocess.run(
            ["iconutil", "-c", "icns", "-o", os.path.join(out, "Kelp.icns"), iconset], check=True
        )


if __name__ == "__main__":
    main()
