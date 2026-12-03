#!/usr/bin/env python3
"""从 UCD 生成 sotty-vt 的 Unicode 属性表：src/unicode/tables.rs。

用法：
    python3 tools/gen_unicode.py <ucd 目录> > src/unicode/tables.rs

<ucd 目录> 的布局和 unicode.org 的 UCD.zip 相同。本机现成的一份在 Ghostty 依赖的
uucode 包里：experiments/.tools/ghostty/zig-pkg/uucode-*/ucd（UCD 18.0）。

每个码点打包成 u16：
    bits 0..2   宽度：0 / 1 / 2（规则见 cell_width）
    bits 2..6   Grapheme_Cluster_Break
    bit  6      Extended_Pictographic
    bits 7..9   Indic_Conjunct_Break（InCB）
    bit  9      有 emoji 变体序列（emoji-variation-sequences.txt 里出现过），VS15/VS16 可以改它的宽度
    bit  10     在 grapheme cluster 里不占宽度（uucode 的 wcwidth_zero_in_grapheme）：mode 2027 下接到
                cluster 上时不把它变宽（规则见 zero_in_grapheme）
    bit  11     Emoji_Modifier_Base
    bit  12     Emoji_Modifier（肤色修饰符）。断字时只有紧跟在 Emoji_Modifier_Base 后面才接上，
                和 uucode、libghostty 一样（UAX #29 允许的 tailoring，依据是 UTS #51 ED-13）
查表是两级：STAGE1[cp >> SHIFT] 给出块号，STAGE2[块号 << SHIFT | 低位] 是属性。

宽度规则（cell_width、zero_in_grapheme）移植自两处，都是 MIT：
  - uucode（https://github.com/jacobsandlund/uucode）0.2.0，commit 9d55524，
    src/components.zig 的 Wcwidth（wcwidth_standalone、wcwidth_zero_in_grapheme）。
    Copyright (c) 2026 Jacob Sandlund。许可全文见 crate 根目录的 LICENSE-uucode。
  - Ghostty（https://github.com/ghostty-org/ghostty）commit 765ea37，
    src/build/uucode_config.zig:85-126 的 WidthComponent（把上面两项合成一个宽度）。
    Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors。许可全文见 crate 根目录的 LICENSE-GHOSTTY。
改动标了 Sotty:。
"""

import os
import re
import sys

MAX_CP = 0x110000

GCB = ["Other", "CR", "LF", "Control", "Extend", "ZWJ", "Regional_Indicator", "Prepend",
       "SpacingMark", "L", "V", "T", "LV", "LVT"]
INCB = ["None", "Linker", "Consonant", "Extend"]


def parse(path, want_field=None):
    """逐行产出 (lo, hi, fields)。`@missing` 行先于普通行产出，调用方据此设默认值。"""
    missing, rows = [], []
    with open(path, encoding="utf-8") as f:
        for line in f:
            m = re.match(r"#\s*@missing:\s*(.*)", line)
            if m:
                target = missing
                line = m.group(1)
            else:
                line = line.split("#", 1)[0]
                target = rows
            line = line.strip()
            if not line:
                continue
            fields = [x.strip() for x in line.split(";")]
            if want_field is not None and len(fields) > 1 and fields[1] != want_field:
                continue
            rng = fields[0]
            if ".." in rng:
                lo, hi = (int(x, 16) for x in rng.split(".."))
            elif " " in rng:  # 序列，例如 "0023 FE0F"
                lo = hi = int(rng.split()[0], 16)
            else:
                lo = hi = int(rng, 16)
            target.append((lo, hi, fields[1:]))
    return missing + rows


def fill(table, entries, value_of):
    for lo, hi, fields in entries:
        v = value_of(fields)
        if v is None:
            continue
        for cp in range(lo, hi + 1):
            table[cp] = v


def main(ucd):
    p = lambda *a: os.path.join(ucd, *a)

    gc = ["Cn"] * MAX_CP
    fill(gc, parse(p("extracted", "DerivedGeneralCategory.txt")), lambda f: f[0])

    eaw = ["N"] * MAX_CP
    fill(eaw, parse(p("extracted", "DerivedEastAsianWidth.txt")),
         lambda f: {"Neutral": "N", "Wide": "W"}.get(f[0], f[0]))

    gcb = [0] * MAX_CP
    fill(gcb, parse(p("auxiliary", "GraphemeBreakProperty.txt")), lambda f: GCB.index(f[0]))

    ext_pict = [False] * MAX_CP
    fill(ext_pict, parse(p("emoji", "emoji-data.txt"), "Extended_Pictographic"), lambda f: True)

    incb = [0] * MAX_CP
    di = [False] * MAX_CP
    for lo, hi, fields in parse(p("DerivedCoreProperties.txt")):
        if fields[0] == "InCB" and len(fields) > 1:
            v = INCB.index(fields[1])
            for cp in range(lo, hi + 1):
                incb[cp] = v
        elif fields[0] == "Default_Ignorable_Code_Point":
            for cp in range(lo, hi + 1):
                di[cp] = True

    has_vs = [False] * MAX_CP
    fill(has_vs, parse(p("emoji", "emoji-variation-sequences.txt")), lambda f: True)

    def cell_width(cp):
        """单个码点占几格（不考虑 grapheme 合并，合并后的宽度由运行时决定）。和 libghostty 逐码点一致。

        Sotty: uucode 的两项和 Ghostty 的合成写成一个函数，直接给出 Ghostty 的宽度：
          - uucode 先算 standalone 宽度，Ghostty 再对 zero_in_grapheme（Mn、Me、V、T、Prepend、
            emoji modifier、standalone 为 0）且不是 Prepend、不是 emoji modifier 的码点取 0。
            这里把 Prepend 提到 Mn/Me/V/T 前面返回 standalone；emoji modifier 是 Sk，不会落进取 0
            的那一支，所以不用单独判断；
          - U+2E3B 在 uucode 里是 3，Ghostty 封顶成 2，这里直接给 2；
          - uucode 把 U+20E3 的 standalone 设成 2，但它是 Me，Ghostty 合成后是 0，这里不留这个特例；
          - Prepend 用 GraphemeBreakProperty 的值（Ghostty 用 grapheme_break_no_control，对 Prepend 相同）。
        """
        g = gc[cp]
        if g in ("Cc", "Cs", "Zl", "Zp"):
            return 0
        if cp == 0x00AD:  # 软连字符：沿用 wcwidth 的惯例，占 1 格
            return 1
        if di[cp]:  # 含 U+115F 韩文初声填充符
            return 0
        if gcb[cp] == GCB.index("Prepend"):  # Sotty: 提前判断。前置字符，例如 U+0600：可见
            return 1
        if g in ("Mn", "Me") or gcb[cp] in (GCB.index("V"), GCB.index("T")):  # 含韩文中声、终声
            return 0
        if eaw[cp] in ("W", "F") or gcb[cp] == GCB.index("Regional_Indicator"):
            return 2
        if cp in (0x2E3A, 0x2E3B):  # 双连、三连长破折号。Sotty: 三连的直接给封顶后的 2
            return 2
        return 1

    emoji_modifier = [False] * MAX_CP
    fill(emoji_modifier, parse(p("emoji", "emoji-data.txt"), "Emoji_Modifier"), lambda f: True)
    emoji_modifier_base = [False] * MAX_CP
    fill(emoji_modifier_base, parse(p("emoji", "emoji-data.txt"), "Emoji_Modifier_Base"),
         lambda f: True)

    def zero_in_grapheme(cp):
        """接在 cluster 里时不占宽度：uucode 的 wcwidth_zero_in_grapheme。

        Sotty: uucode 的条件里有"standalone 宽度为 0"，这里展开成 Cc、Cs、Zl、Zp 和
        Default_Ignorable（U+00AD 除外，它的 standalone 是 1），和 cell_width 的前几支一样。
        """
        g = gc[cp]
        standalone_zero = g in ("Cc", "Cs", "Zl", "Zp") or (cp != 0x00AD and di[cp])
        return (standalone_zero or emoji_modifier[cp] or g in ("Mn", "Me")
                or gcb[cp] in (GCB.index("V"), GCB.index("T"), GCB.index("Prepend")))

    props = [
        cell_width(cp)
        | gcb[cp] << 2
        | int(ext_pict[cp]) << 6
        | incb[cp] << 7
        | int(has_vs[cp]) << 9
        | int(zero_in_grapheme(cp)) << 10
        | int(emoji_modifier_base[cp]) << 11
        | int(emoji_modifier[cp]) << 12
        for cp in range(MAX_CP)
    ]

    best = None
    for shift in range(5, 10):
        size = 1 << shift
        blocks, index, stage1 = {}, [], []
        for start in range(0, MAX_CP, size):
            blk = tuple(props[start:start + size])
            if blk not in blocks:
                blocks[blk] = len(index)
                index.append(blk)
            stage1.append(blocks[blk])
        s1_bytes = len(stage1) * (1 if len(index) <= 256 else 2)
        total = s1_bytes + len(index) * size * 2
        if best is None or total < best[0]:
            best = (total, shift, stage1, index)
    total, shift, stage1, index = best
    s1_ty = "u8" if len(index) <= 256 else "u16"

    version = "unknown"
    with open(p("auxiliary", "GraphemeBreakProperty.txt"), encoding="utf-8") as f:
        m = re.search(r"-(\d+\.\d+\.\d+)\.txt", f.readline())
        if m:
            version = m.group(1)

    out = sys.stdout
    out.write("// 由 tools/gen_unicode.py 从 UCD %s 生成，不要手改。\n" % version)
    out.write("// 数据来自 Unicode Character Database，按 Unicode License v3 使用，许可全文见 crate 根目录的 LICENSE-UNICODE。\n")
    out.write("// 宽度规则移植自 uucode 0.2.0（commit 9d55524，src/components.zig 的 Wcwidth，Copyright (c) 2026\n")
    out.write("// Jacob Sandlund，MIT，见 LICENSE-uucode）和 Ghostty（commit 765ea37，src/build/uucode_config.zig 的\n")
    out.write("// WidthComponent，Copyright (c) 2024 Mitchell Hashimoto, Ghostty contributors，MIT，见 LICENSE-GHOSTTY）。\n")
    out.write("// 表大小 %d 字节（STAGE1 %d 项，STAGE2 %d 块 × %d）。\n\n" % (total, len(stage1), len(index), 1 << shift))
    out.write("pub(super) const UNICODE_VERSION: &str = \"%s\";\n" % version)
    out.write("pub(super) const SHIFT: u32 = %d;\n\n" % shift)

    def emit(name, ty, values, per_line):
        out.write("#[rustfmt::skip]\npub(super) static %s: [%s; %d] = [\n" % (name, ty, len(values)))
        for i in range(0, len(values), per_line):
            out.write("    " + ", ".join(str(v) for v in values[i:i + per_line]) + ",\n")
        out.write("];\n")

    emit("STAGE1", s1_ty, stage1, 24)
    out.write("\n")
    emit("STAGE2", "u16", [v for blk in index for v in blk], 16)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
