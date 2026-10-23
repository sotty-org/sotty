#!/usr/bin/env python3
"""把 session.rs 按表拆成 session/ 目录下的模块，只搬代码，不改行为。

两步，各是一个提交：
    split.py prod  <session.rs> <table> <输出目录>   生产代码拆成模块，测试模块原样搬到 tests.rs
    split.py tests <tests.rs>   <table> <输出目录>   tests.rs（已经 rustfmt 过）按主题拆到 tests/
    split.py --list <文件> [--top]                    列出能放进表的项（--top：顶层项，tests 那一步用）

表每行一项，`#` 后面是注释：
    <模块> <名字>      这一项搬到 <模块>.rs（同名的几项一起搬，比如 cfg 的两个版本）
    drawn <名字>       prod：在这个函数前面加一行 `// R2: Drawn only`（R2 删 Drawn 时好找）
    glob <模块>        mod.rs 里加 `use self::<模块>::*;`（这个模块的自由函数别的模块要用）
    testglob <模块>    同上，只有测试用：前面加一行 `#[cfg(test)]`

prod 的项有两种：`impl Session` 里的方法（4 格缩进）和顶层的自由函数。tests 的项是 tests.rs 的顶层项
（fn、struct、enum、impl、const、static、type）。一项的范围是它上面紧挨着的文档注释、属性、普通注释，
到它的结束行。表里没提到的都留在 mod.rs（prod 的 struct、enum、const 和它们的 impl 一律留下）。

对搬走的代码只做这些改动，check_split.py 逐条核对：
1. 私有的项前面加 `pub(super) `（兄弟模块之间要互相调）；带 `#[test]` 的函数不加；
2. 子模块开头加 `use super::*;`，prod 的方法外面包 `impl Session {` 和 `}`；
3. mod.rs 末尾加 `mod <模块>;`，表里 glob 的加 `use self::<模块>::*;`（testglob 的前面再加 `#[cfg(test)]`）；
4. prod 的 drawn 函数前面加 `// R2: Drawn only`；
5. prod 的 `mod tests {` 换成 `mod tests;`，删掉它的结束行 `}`，模块里的行原样写进 tests.rs。
不改缩进、不改别的字符，之后交给 rustfmt（`cargo fmt` 跑到不再变化：搬成单独文件的测试模块第一遍会在开头留一个空行）。
"""
import os
import re
import sys
from collections import OrderedDict

DRAWN = "// R2: Drawn only"
PUB = "pub(super) "
FN = r"(pub(\([a-z]+\))? )?(const )?(unsafe )?fn (\w+)"
METHOD = re.compile(r"^    " + FN)
FREE = re.compile(r"^" + FN)
TOP = re.compile(
    r"^(pub(\([a-z]+\))? )?(const |unsafe )*(fn|struct|enum|impl(<[^>]*>)?|const|static|type)\s+(\w+)"
)
# 私有项的开头，加 pub(super) 用
PRIVATE = ("fn ", "unsafe fn ", "const fn ", "struct ", "enum ", "type ", "const ", "static ")


def lead_start(lines, i, indent):
    """第 i 行是项的第一行代码，往上把紧挨着的文档注释、属性、普通注释算进来。"""
    j = i
    while j > 0:
        prev = lines[j - 1]
        s = prev[len(indent):] if prev.startswith(indent) else None
        if s is not None and s[:1] not in (" ", "\t", "") and (
            s.startswith("///") or s.startswith("#[") or s.startswith("//")
        ) and not s.startswith("//!"):
            j -= 1
        else:
            break
    return j


def item_end(lines, i, indent):
    """项从第 i 行开始，返回结束行（含）。一行写完的（括号配平、以 `}` 或 `;` 结尾）就是它自己。"""
    first = lines[i].rstrip()
    if first.endswith("}") and first.count("{") == first.count("}"):
        return i
    if first.endswith(";") and "{" not in first:
        return i
    close = indent + "}"
    for j in range(i + 1, len(lines)):
        if lines[j] == close or lines[j] == close + ";" or lines[j].startswith(close + " "):
            return j
    raise SystemExit(f"no end for item at line {i + 1}")


def scan_prod(lines):
    """返回 (项, 测试模块范围)。项是 (名字, 种类, 起, 止)，种类是 method、free；行号从 0 起。"""
    items = []
    in_impl = False
    test_mod = None
    i = 0
    while i < len(lines):
        line = lines[i]
        if line == "impl Session {":
            in_impl = True
        elif in_impl and line == "}":
            in_impl = False
        elif line == "mod tests {":
            test_mod = (i, item_end(lines, i, ""))
            i = test_mod[1]
        else:
            m = METHOD.match(line) if in_impl else FREE.match(line)
            if m:
                indent = "    " if in_impl else ""
                stop = item_end(lines, i, indent)
                items.append((m.group(5), "method" if in_impl else "free", lead_start(lines, i, indent), stop))
                i = stop
        i += 1
    return items, test_mod


def scan_top(lines):
    """tests.rs 的顶层项：(名字, "top", 起, 止)。"""
    items = []
    i = 0
    while i < len(lines):
        m = TOP.match(lines[i])
        if m:
            stop = item_end(lines, i, "")
            name = m.group(6)
            if m.group(4).startswith("impl"):
                # `impl Trait for Type`：用类型名，和 struct 一起搬
                tail = re.search(r"\bfor\s+(\w+)", lines[i])
                name = tail.group(1) if tail else name
            items.append((name, "top", lead_start(lines, i, ""), stop))
            i = stop
        i += 1
    return items


def read_table(path):
    moves, drawn, globs = {}, set(), []
    for raw in open(path):
        line = raw.split("#", 1)[0].split()
        if not line:
            continue
        if line[0] == "drawn":
            drawn.add(line[1])
        elif line[0] in ("glob", "testglob"):
            globs.append((line[1], line[0] == "testglob"))
        else:
            moves[line[1]] = line[0]
    return moves, drawn, globs


def publish(chunk, indent):
    """第一行代码是私有项的，加 pub(super)。带 #[test] 的不加。"""
    out = list(chunk)
    for k, line in enumerate(out):
        body = line[len(indent):] if line.startswith(indent) else line
        if body.startswith(("///", "//", "#[")):
            if body.startswith("#[test]"):
                return out
            continue
        if body.startswith(PRIVATE):
            out[k] = indent + PUB + body
        return out
    return out


def write(out, name, lines):
    path = os.path.join(out, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w") as f:
        f.write("\n".join(lines))


def split(lines, items, table, out, prod):
    moves, drawn, globs = read_table(table)
    known = {name for name, *_ in items}
    for name in list(moves) + list(drawn):
        if name not in known:
            raise SystemExit(f"table names an unknown item: {name}")

    moved = set()
    files = OrderedDict()
    for name, kind, start, stop in items:
        mod = moves.get(name)
        if mod is None:
            continue
        indent = "    " if kind == "method" else ""
        chunk = publish(lines[start:stop + 1], indent)
        if name in drawn:
            chunk.insert(0, indent + DRAWN)
        files.setdefault(mod, []).append((kind, chunk))
        moved.update(range(start, stop + 1))

    # 留在 mod.rs 的 drawn 函数也加注释
    staying_drawn = {start for name, _, start, _ in items if name in drawn and name not in moves}
    return files, moved, staying_drawn, globs


def module_body(chunks):
    body = ["use super::*;", ""]
    in_impl = False
    for kind, chunk in chunks:
        if kind == "method" and not in_impl:
            body.append("impl Session {")
            in_impl = True
        elif kind != "method" and in_impl:
            body += ["}", ""]
            in_impl = False
        body += chunk + [""]
    if in_impl:
        body.append("}")
    return body + [""]


def keep_lines(lines, moved, staying_drawn, skip=()):
    keep = []
    for k, line in enumerate(lines):
        if k in moved or k in skip:
            continue
        if k in staying_drawn:
            keep.append(line[: len(line) - len(line.lstrip(" "))] + DRAWN)
        keep.append(line)
    return keep


def declarations(files, globs, keep):
    """mod.rs 末尾加 mod 声明和 glob（放末尾：宏按文本顺序可见，子模块要在宏定义之后声明）。"""
    while keep and keep[-1] == "":
        keep.pop()
    uses = []
    for m, test_only in globs:
        uses += ["#[cfg(test)]"] * test_only + [f"use self::{m}::*;"]
    return keep + [""] + [f"mod {m};" for m in files] + uses + [""]


def run_prod(src, table, out):
    lines = open(src).read().split("\n")
    items, test_mod = scan_prod(lines)
    files, moved, staying_drawn, globs = split(lines, items, table, out, True)
    skip = set()
    tests = None
    if test_mod is not None:
        a, b = test_mod
        tests = lines[a + 1:b] + [""]
        moved.update(range(a + 1, b))
        skip.add(b)
    keep = keep_lines(lines, moved, staying_drawn, skip)
    if tests is not None:
        keep[keep.index("mod tests {")] = "mod tests;"
    for mod, chunks in files.items():
        write(out, mod + ".rs", module_body(chunks))
    write(out, "mod.rs", declarations(files, globs, keep))
    if tests is not None:
        write(out, "tests.rs", tests)


def run_tests(src, table, out):
    lines = open(src).read().split("\n")
    items = scan_top(lines)
    files, moved, staying_drawn, globs = split(lines, items, table, out, False)
    keep = keep_lines(lines, moved, staying_drawn)
    for mod, chunks in files.items():
        write(out, mod + ".rs", module_body(chunks))
    write(out, "mod.rs", declarations(files, globs, keep))


def main():
    if sys.argv[1] == "--list":
        lines = open(sys.argv[2]).read().split("\n")
        if "--top" in sys.argv:
            items, test_mod = scan_top(lines), None
        else:
            items, test_mod = scan_prod(lines)
        for name, kind, start, stop in items:
            print(f"{kind:6} {start + 1:6} {stop + 1:6} {stop - start + 1:5} {name}")
        if test_mod:
            print("tests mod", test_mod[0] + 1, test_mod[1] + 1)
        return
    mode, src, table, out = sys.argv[1:5]
    {"prod": run_prod, "tests": run_tests}[mode](src, table, out)


if __name__ == "__main__":
    main()
