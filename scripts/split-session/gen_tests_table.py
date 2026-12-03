#!/usr/bin/env python3
"""按引用给 tests.rs 的顶层项定主题，生成 tests.txt。在仓库根目录跑：

    scripts/split-session/gen_tests_table.py crates/sotty-appcore/src/session/tests.rs > scripts/split-session/tests.txt

测试（#[test]）：数它引用了哪个生产模块的函数（prod.txt 里的名字），取最多的；没有引用或并列时，前后最近的已定测试主题相同就跟它们，否则留在 mod.rs。
辅助项（非测试）：只被一个主题的测试用到时跟着那个主题，否则留在 mod.rs。"""
import os
import re
import sys
from collections import Counter

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
sys.dont_write_bytecode = True  # 不在 scripts/ 里留 __pycache__
import split  # noqa: E402

tests_rs, prod_table = sys.argv[1], os.path.join(HERE, "prod.txt")
moves, _, _ = split.read_table(prod_table)
lines = open(tests_rs).read().split("\n")
items = split.scan_top(lines)
word = re.compile(r"\b(\w+)\s*(?:::<[^>]*>)?\(")
ident = re.compile(r"\b(\w+)\b")
info = []
for name, kind, a, b in items:
    body = "\n".join(lines[a:b + 1])
    is_test = any(l.strip() == "#[test]" for l in lines[a:b + 1] if l.lstrip().startswith("#["))
    calls = Counter(m for m in word.findall(body) if m in moves and m != name)
    info.append((name, is_test, body, calls))
theme = {}
for name, is_test, body, calls in info:
    if not is_test or not calls:
        continue
    per = Counter()
    for fn, n in calls.items():
        per[moves[fn]] += n
    top = per.most_common(2)
    if len(top) == 1 or top[0][1] > top[1][1]:
        theme[name] = top[0][0]
# 没定下的测试：文件里前后最近的两个已定测试主题相同，就跟它们（测试按主题排在一起）
order = [n for n, t, _, _ in info if t]
for i, n in enumerate(order):
    if n in theme:
        continue
    before = next((theme[m] for m in reversed(order[:i]) if m in theme), None)
    after = next((theme[m] for m in order[i + 1:] if m in theme), None)
    if before is not None and before == after:
        theme[n] = before
# 辅助项：被哪些项用（反复传播两轮：辅助项调辅助项）
helpers = {name for name, t, _, _ in info if not t}
idents = {name: set(ident.findall(body)) for name, _, body, _ in info}
for _ in range(3):
    for h in helpers:
        users = {theme.get(n, "mod") for n, ids in idents.items() if n != h and h in ids}
        users.discard(None)
        if len(users) == 1 and "mod" not in users:
            theme[h] = users.pop()
        else:
            theme.pop(h, None)
print("# 由 gen_tests_table.py 生成；没列出的项留在 tests/mod.rs（共用的夹具，和定不下主题的测试）")
for name, t, _, _ in info:
    if name in theme:
        print(f"{theme[name]} {name}")
dist = Counter(theme.values())
print("# 分布", dict(dist), "留在 mod.rs", sum(1 for n, *_ in info if n not in theme), file=sys.stderr)
