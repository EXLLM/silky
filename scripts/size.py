#!/usr/bin/env python3
# 文件规模检查：规矩见根目录 silky.md 的「规模上限」。
# 只量非测试代码：顶格的 `#[cfg(test)] mod x { ... }` 块算测试，其余（包括只带 #[cfg(test)] 的辅助函数）都算代码。
#
#   python3 scripts/size.py            硬上限超标或超出白名单上限时报错（退出码 1），软上限只提示
#   python3 scripts/size.py --soft     连软上限超标的条目也逐条列出
#   python3 scripts/size.py --top 20   列出非测试代码最长的 20 个文件
#   python3 scripts/size.py --tighten  把白名单里每项的上限收紧到当前值，删掉已经达标的项
#
# 白名单 scripts/size-allow.txt：每行「键 上限 原因」。键的写法：
#   app/src/x.rs            文件的非测试行数
#   app/src/x.rs#test       文件里测试的行数
#   app/src/x.rs::impl:Foo  这个文件里 Foo 最长的一个 impl 块
#   app/src/x.rs::fn:bar    这个文件里名叫 bar 的最长的一个函数
# 单独的测试文件（*_test.rs、tests.rs、tests/ 目录下）整个算测试文件，键就是路径。
# 上限只许往下调：拆完一部分就跑 --tighten。
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCAN = ["app", "crates", "mobile", "silky-ai-hd"]
ALLOW = ROOT / "scripts" / "size-allow.txt"

# (软上限, 硬上限)
LIMITS = {
    "file": (850, 1400),
    "test": (300, 360),
    "impl": (600, 1100),
    "fn": (120, 250),
    "testfile": (1200, 2000),
}
NAMES = {"file": "文件", "test": "测试", "impl": "impl 块", "fn": "函数", "testfile": "测试文件"}

FN = re.compile(r'^(\s*)(?:pub(?:\([^)]*\))?\s+)?(?:default\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?(?:extern\s+"[^"]*"\s+)?fn\s+(\w+)')


def test_blocks(lines):
    """顶格的 `#[cfg(test)] mod x { ... }` 块：返回每块的 (起, 止) 行号（含首尾）。
    只带 #[cfg(test)] 的辅助函数、impl、use 不算，它们照常算在代码里。"""
    out = []
    i = 0
    while i < len(lines):
        if re.match(r"#\[cfg\((all\()?test\b", lines[i]):
            j = i + 1
            while j < len(lines) and lines[j].startswith("#["):
                j += 1
            if j < len(lines) and re.match(r"(pub(\([^)]*\))? )?mod \w+ \{", lines[j]):
                end = block_end(lines, j + 1, "", len(lines))
                if end is not None:
                    out.append((i, end))
                    i = end + 1
                    continue
        i += 1
    return out


def is_test_file(path):
    rel = path.relative_to(ROOT)
    return path.name.endswith("_test.rs") or path.name == "tests.rs" or "tests" in rel.parts[:-1]


def impl_name(header):
    h = header[len("impl"):]
    if h.startswith("<"):
        depth = 0
        for k, c in enumerate(h):
            depth += c == "<"
            depth -= c == ">"
            if depth == 0:
                h = h[k + 1:]
                break
    h = h.split("{")[0]
    if " for " in h:
        h = h.split(" for ", 1)[1]
    m = re.search(r"[\w:]+", h)
    return m.group(0) if m else "?"


def block_end(lines, start, indent, stop):
    close = indent + "}"
    for k in range(start, stop):
        if lines[k].rstrip() == close:
            return k
    return None


def measure(path):
    lines = path.read_text(encoding="utf-8", errors="replace").split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    rel = path.relative_to(ROOT).as_posix()
    if is_test_file(path):
        return {rel: ("testfile", len(lines))}
    blocks = test_blocks(lines)
    in_test = [False] * len(lines)
    for a, b in blocks:
        for k in range(a, b + 1):
            in_test[k] = True
    tests = sum(b - a + 1 for a, b in blocks)
    t = len(lines)
    out = {rel: ("file", len(lines) - tests), rel + "#test": ("test", tests)}

    def put(key, kind, n):
        if key not in out or out[key][1] < n:
            out[key] = (kind, n)

    for i in range(t):
        if in_test[i]:
            continue
        line = lines[i]
        if line.startswith("impl") and (line[4:5] in ("<", " ")):
            end = block_end(lines, i + 1, "", t)
            if end is not None:
                put(f"{rel}::impl:{impl_name(line)}", "impl", end - i + 1)
            continue
        m = FN.match(line)
        if m:
            indent, name = m.group(1), m.group(2)
            # 签名可能跨行：找到 `{` 或 `;` 为止
            k = i
            while k < t and "{" not in lines[k] and not lines[k].rstrip().endswith(";"):
                k += 1
            if k >= t or "{" not in lines[k]:
                continue
            if lines[k].rstrip().endswith("}") and lines[k].count("{") == lines[k].count("}"):
                continue  # 一行写完的函数
            end = block_end(lines, k + 1, indent, t)
            if end is not None:
                put(f"{rel}::fn:{name}", "fn", end - i + 1)
    return out


def files():
    for d in SCAN:
        for p in sorted((ROOT / d).rglob("*.rs")):
            if "target" in p.relative_to(ROOT).parts:
                continue
            yield p


def load_allow():
    allow = {}
    if ALLOW.exists():
        for raw in ALLOW.read_text(encoding="utf-8").split("\n"):
            s = raw.strip()
            if not s or s.startswith("#"):
                continue
            parts = s.split(None, 2)
            allow[parts[0]] = (int(parts[1]), parts[2] if len(parts) > 2 else "")
    return allow


def write_allow(allow):
    head = []
    for raw in ALLOW.read_text(encoding="utf-8").split("\n") if ALLOW.exists() else []:
        if raw.startswith("#") or not raw.strip():
            head.append(raw)
        else:
            break
    while head and not head[-1].strip():
        head.pop()
    body = [f"{k} {cap} {why}".rstrip() for k, (cap, why) in sorted(allow.items())]
    ALLOW.write_text("\n".join(head + [""] + body) + "\n", encoding="utf-8")


def main(argv):
    soft = "--soft" in argv
    tighten = "--tighten" in argv
    top = int(argv[argv.index("--top") + 1]) if "--top" in argv else 0

    all_items = {}
    for p in files():
        all_items.update(measure(p))

    if top:
        rows = sorted(((n, k) for k, (kind, n) in all_items.items() if kind == "file"), reverse=True)[:top]
        for n, k in rows:
            print(f"{n:6} {k}")
        return 0

    allow = load_allow()
    errors, warns, notes = [], [], []
    for key, (kind, n) in sorted(all_items.items()):
        lo, hi = LIMITS[kind]
        if key in allow:
            cap = allow[key][0]
            if n > cap:
                errors.append(f"{key}: {NAMES[kind]} {n} 行，超过白名单上限 {cap}")
            elif n <= hi:
                notes.append(f"{key}: 已降到 {n} 行（硬上限 {hi}），可以从白名单删掉")
            elif n < cap:
                notes.append(f"{key}: 上限可收紧 {cap} → {n}")
        elif n > hi:
            errors.append(f"{key}: {NAMES[kind]} {n} 行，超过硬上限 {hi}")
        elif n > lo:
            warns.append(f"{key}: {NAMES[kind]} {n} 行，超过软上限 {lo}")
    stale = [k for k in allow if k not in all_items]
    notes += [f"{k}: 白名单里的项已经不存在，可以删掉" for k in stale]

    if tighten:
        for key in list(allow):
            if key not in all_items:
                del allow[key]
                continue
            kind, n = all_items[key]
            if n <= LIMITS[kind][1]:
                del allow[key]
            elif n < allow[key][0]:
                allow[key] = (n, allow[key][1])
        write_allow(allow)
        print(f"白名单已收紧，剩 {len(allow)} 项")
        return 0

    for e in errors:
        print("错误  " + e)
    if soft:
        for w in warns:
            print("提示  " + w)
    for n in notes:
        print("可收  " + n)
    print(f"\n{len(errors)} 项超标，{len(warns)} 项超软上限{'' if soft else '（--soft 查看）'}，白名单 {len(allow)} 项")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
