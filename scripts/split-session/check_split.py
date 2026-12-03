#!/usr/bin/env python3
"""核对 session/ 的拆分只搬了代码。在仓库根目录跑：

    scripts/split-session/check_split.py prod  <拆分前的提交>
    scripts/split-session/check_split.py tests <测试拆分前的提交>

prod 拿 <提交>:crates/sotty-appcore/src/session.rs 和表 prod.txt，核对 crates/sotty-appcore/src/session/；
tests 拿 <提交>:crates/sotty-appcore/src/session/tests.rs 和表 tests.txt，核对 .../session/tests/。

两层：
1. 用 split.py 和表重新生成，rustfmt（格式化到不再变化）以后必须和工作区里的文件逐字节相同；
2. 在没格式化的生成结果上（不依赖 split.py 的实现，只按它声明的改动来认）：
   - 行的多重集合：生成的所有行和原文件的行相比，多出来的只能是声明过的添加（`use super::*;`、
     `impl Session {` 和它的 `}`、`mod x;`、`use self::x::*;`（可以带一行 `#[cfg(test)]`）、`// R2: Drawn only`、空行），
     `pub(super) ` 只能加在原有的行上，少掉的只能是 `mod tests {` 和它的 `}`；
   - 顺序：每个生成的文件去掉这些添加以后，是原文件的子序列（空行不算）。
输出 OK，或者列出不符的地方，退出码非 0。
"""
import os
import shutil
import subprocess
import sys
import tempfile
from collections import Counter

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
sys.dont_write_bytecode = True  # 不在 scripts/ 里留 __pycache__
import split  # noqa: E402

SESSION = "crates/sotty-appcore/src/session"
DRAWN = split.DRAWN
PUB = split.PUB


def unpub(line):
    """去掉行首缩进后面的 `pub(super) `；没有就原样返回。"""
    body = line.lstrip(" ")
    indent = line[: len(line) - len(body)]
    return indent + body[len(PUB):] if body.startswith(PUB) else line


def core(name, lines, generated):
    """去掉声明过的添加，返回 (剩下的行, 去掉的 impl 包装个数)。"""
    out = []
    impls = 0
    in_impl = False
    for k, line in enumerate(lines):
        if line.strip() == DRAWN:
            continue
        if name != "mod.rs" and k == 0 and line == "use super::*;":
            continue
        if line == "impl Session {" and name != "mod.rs":
            in_impl = True
            impls += 1
            continue
        if in_impl and line == "}":
            in_impl = False
            continue
        if name == "mod.rs":
            if line.startswith("mod ") and line.endswith(";") and line[4:-1] + ".rs" in generated:
                if line == "mod tests;":
                    out.append("mod tests {")
                continue
            if line.startswith("use self::") and line.endswith("::*;"):
                continue
            nxt = lines[k + 1] if k + 1 < len(lines) else ""
            if line == "#[cfg(test)]" and nxt.startswith("use self::") and nxt.endswith("::*;"):
                continue
        out.append(line)
    return out, impls


def is_subsequence(lines, orig):
    p = 0
    for line in lines:
        if not line.strip():
            continue
        while p < len(orig) and orig[p] != line and orig[p] != unpub(line):
            p += 1
        if p == len(orig):
            return line
        p += 1
    return None


def check_lines(orig, gen, tests_moved):
    problems = []
    every = []
    impls = 0
    for name, lines in gen.items():
        kept, n = core(name, lines, gen)
        impls += n
        bad = is_subsequence(kept, orig)
        if bad is not None:
            problems.append(f"{name}: out of order or not in the original: {bad!r}")
        every += kept
    # mod tests { 已经在 core 里换回来了；它的结束行 `}` 是唯一允许少掉的行
    g, o = Counter(every), Counter(orig)
    for line in list(g):
        if line.lstrip(" ").startswith(PUB):
            plain = unpub(line)
            take = min(g[line], max(o[plain] - g[plain], 0))
            g[line] -= take
            g[plain] += take
    extra = {k: v for k, v in (g - o).items() if k.strip()}
    missing = {k: v for k, v in (o - g).items() if k.strip()}
    if tests_moved:
        if missing.get("}") == 1:
            del missing["}"]
        else:
            problems.append("the closing `}` of `mod tests {` is not the only `}` removed")
    if extra:
        problems.append(f"lines added beyond the declared changes: {list(extra.items())[:10]}")
    if missing:
        problems.append(f"lines lost: {list(missing.items())[:10]}")
    return problems, impls


def main():
    mode, base = sys.argv[1], sys.argv[2]
    if mode == "prod":
        src, target, run = "crates/sotty-appcore/src/session.rs", SESSION, split.run_prod
    else:
        src, target, run = SESSION + "/tests.rs", SESSION + "/tests", split.run_tests
    table = os.path.join(HERE, mode + ".txt")
    orig_text = subprocess.run(["git", "show", f"{base}:{src}"], capture_output=True, text=True, check=True).stdout

    tmp = tempfile.mkdtemp(prefix="check-split-")
    try:
        with open(os.path.join(tmp, "orig.rs"), "w") as f:
            f.write(orig_text)
        raw = os.path.join(tmp, "raw")
        run(os.path.join(tmp, "orig.rs"), table, raw)
        gen = {}
        for name in sorted(os.listdir(raw)):
            with open(os.path.join(raw, name)) as f:
                gen[name] = f.read().split("\n")

        # 第 2 层
        problems, _ = check_lines(orig_text.split("\n"), gen, mode == "prod")

        # 第 1 层：工作区里的目录拷一份（带上没生成的文件，比如 tests/frame_wake.rs），盖上生成的，rustfmt
        fmt = os.path.join(tmp, "fmt")
        shutil.copytree(target, fmt)
        for name in gen:
            shutil.copy(os.path.join(raw, name), os.path.join(fmt, name))
        # rustfmt 不一定一遍就收敛（缩进的模块体搬成单独的文件时，第一遍在开头留一个空行），
        # 和提交前一样格式化到不再变化为止
        for _ in range(3):
            before = {n: open(os.path.join(fmt, n)).read() for n in gen}
            r = subprocess.run(["rustfmt", "--edition", "2024", os.path.join(fmt, "mod.rs")], capture_output=True, text=True)
            if r.returncode != 0 or before == {n: open(os.path.join(fmt, n)).read() for n in gen}:
                break
        if r.returncode != 0:
            problems.append("rustfmt failed on the regenerated files:\n" + r.stderr[:2000])
        for name in gen if r.returncode == 0 else []:
            with open(os.path.join(fmt, name), "rb") as a, open(os.path.join(target, name), "rb") as b:
                if a.read() != b.read():
                    problems.append(f"{target}/{name} differs from the regenerated, formatted file")
        stray = [n for n in os.listdir(target) if n.endswith(".rs") and n not in gen and not os.path.isdir(os.path.join(target, n))]
        if os.path.exists(src):
            problems.append(f"{src} still exists")
        for n in stray:
            if mode == "prod":
                problems.append(f"{target}/{n} is not generated by the split")

        if problems:
            print("\n".join(problems))
            sys.exit(1)
        print(f"OK: {len(gen)} files, {sum(len(v) for v in gen.values())} generated lines from {len(orig_text.splitlines())}")
    finally:
        shutil.rmtree(tmp)


if __name__ == "__main__":
    main()
