#!/usr/bin/env python3
"""Build JIME-Bench JSONL files from the human-edited sources in data/jime-bench/src.

Source line format (fields separated by "::", surrounding spaces trimmed):
    left_context :: reading :: expected :: right_context :: group
Expected answers: "|" separates alternatives; "{a|b}" expands in place.
Learning lines:
    scenario :: kind :: left_context :: reading :: expected

Splits are assigned per category by a stable hash of the group key (group, or
reading when ungrouped), so minimal pairs never straddle dev and test and
adding a new item never moves an existing one.

Usage: python scripts/build_jime_bench.py [--check]
"""

from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "data" / "jime-bench" / "src"
OUT = ROOT / "data" / "jime-bench"

VERSION = "1.0"
DEV_SHARE = 40  # percent of units per category in the dev split

# File stem -> (id prefix, Japanese label). Order defines report order.
CATEGORIES = {
    "homophone_pair": ("hp", "文脈ミニマルペア"),
    "homophone_local": ("hl", "文内の同音異義語"),
    "short_ctx": ("sc", "短い入力＋文脈"),
    "right_ctx": ("rc", "文中挿入（左右文脈）"),
    "numeral": ("nu", "数詞・日付・金額"),
    "loanword_it": ("lw", "カタカナ語・IT"),
    "proper_noun": ("pn", "固有名詞"),
    "colloquial": ("co", "話し言葉・チャット"),
    "business": ("bu", "ビジネス・敬語"),
    "technical": ("te", "専門用語"),
    "idiom": ("id", "四字熟語・慣用句"),
    "notation": ("no", "表記（補助動詞など）"),
    "long": ("lg", "長文"),
}

HIRAGANA_OK = set(chr(c) for c in range(0x3041, 0x3097)) | set("ー、。？！・")


def split_top(s: str, sep: str = "|") -> list[str]:
    """Split on `sep` outside braces."""
    out, depth, cur = [], 0, []
    for ch in s:
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
        if ch == sep and depth == 0:
            out.append("".join(cur))
            cur = []
        else:
            cur.append(ch)
    out.append("".join(cur))
    return out


def expand(s: str) -> list[str]:
    start = s.find("{")
    if start < 0:
        return [s]
    depth = 0
    for i in range(start, len(s)):
        if s[i] == "{":
            depth += 1
        elif s[i] == "}":
            depth -= 1
            if depth == 0:
                end = i
                break
    else:
        raise ValueError(f"unbalanced braces: {s}")
    head, body, tail = s[:start], s[start + 1 : end], s[end + 1 :]
    results = []
    for opt in split_top(body):
        for rest in expand(tail):
            for mid in expand(opt):
                results.append(head + mid + rest)
    return results


def expected_list(field: str) -> list[str]:
    seen, out = set(), []
    for alt in split_top(field):
        for e in expand(alt.strip()):
            if e and e not in seen:
                seen.add(e)
                out.append(e)
    if len(out) > 96:
        raise ValueError(f"too many expansions ({len(out)}): {field}")
    return out


def to_katakana(s: str) -> str:
    return "".join(chr(ord(c) + 0x60) if 0x3041 <= ord(c) <= 0x3096 else c for c in s)


# Units whose individual results were inspected while v1 was being built (the first
# draft used a different split). Pinning them to dev keeps the test split unseen.
PINNED_DEV = {
    ("homophone_pair", "p13"),
    ("homophone_pair", "p40"),
    ("idiom", "さるもきからおちる"),
    ("idiom", "のれんにうでおし"),
    ("idiom", "ごりむちゅうのじょうたい"),
    ("long", "おうぼのしめきりはこんげつまつなので、きょうみのあるかたははやめにもうしこんでください"),
    ("learning", "L08"),
}


def split_of(category: str, key: str) -> str:
    """Fixed per-unit threshold: adding items never moves an existing one."""
    if (category, key.split("\x00")[0]) in PINNED_DEV:
        return "dev"
    h = int(hashlib.sha1(f"jime/{category}/{key}".encode()).hexdigest()[:8], 16)
    return "dev" if h % 100 < DEV_SHARE else "test"


def parse_fields(line: str, n: int) -> list[str]:
    parts = [p.strip() for p in line.split("::")]
    if len(parts) > n:
        raise ValueError(f"too many fields: {line}")
    return parts + [""] * (n - len(parts))


def build_items(errors: list[str]) -> list[dict]:
    items: list[dict] = []
    for stem, (prefix, _label) in CATEGORIES.items():
        path = SRC / f"{stem}.txt"
        rows = []
        for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if not raw.strip() or raw.lstrip().startswith("#"):
                continue
            ctx, reading, expected, right, group = parse_fields(raw, 5)
            where = f"{path.name}:{lineno}"
            if not reading:
                errors.append(f"{where}: empty reading")
                continue
            bad = sorted(set(c for c in reading if c not in HIRAGANA_OK))
            if bad:
                errors.append(f"{where}: non-hiragana reading chars {bad}")
            try:
                exp = expected_list(expected)
            except ValueError as e:
                errors.append(f"{where}: {e}")
                continue
            if not exp:
                errors.append(f"{where}: no expected output")
            rows.append(dict(ctx=ctx, reading=reading, expected=exp, right=right, group=group, where=where))

        # Group checks: one reading per group, >= 2 members, distinct answers.
        groups: dict[str, list[dict]] = {}
        for r in rows:
            if r["group"]:
                groups.setdefault(r["group"], []).append(r)
        for g, members in groups.items():
            if len({m["reading"] for m in members}) != 1:
                errors.append(f"{stem}: group {g} mixes readings")
            if len(members) < 2:
                errors.append(f"{stem}: group {g} has a single member")
            firsts = [m["expected"][0] for m in members]
            if len(set(firsts)) != len(firsts):
                errors.append(f"{stem}: group {g} repeats an answer")

        seen = set()
        for r in rows:
            key = (r["ctx"], r["reading"], r["right"])
            if key in seen:
                errors.append(f"{r['where']}: duplicate item")
            seen.add(key)

        for i, r in enumerate(rows, 1):
            unit = r["group"] or r["reading"] + "\x00" + r["ctx"]
            items.append({
                "id": f"{prefix}-{i:03d}",
                "split": split_of(stem, unit),
                "category": stem,
                "context_text": r["ctx"],
                "input": to_katakana(r["reading"]),
                "reading": r["reading"],
                "right_context": r["right"],
                "group": f"{prefix}-{r['group']}" if r["group"] else "",
                "expected_output": r["expected"],
            })
    return items


def build_learning(errors: list[str]) -> list[dict]:
    path = SRC / "learning.txt"
    steps = []
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        sid, kind, ctx, reading, expected = parse_fields(raw, 5)
        where = f"{path.name}:{lineno}"
        if kind not in ("teach", "adapt", "guard"):
            errors.append(f"{where}: unknown kind {kind}")
        bad = sorted(set(c for c in reading if c not in HIRAGANA_OK))
        if bad:
            errors.append(f"{where}: non-hiragana reading chars {bad}")
        exp = expected_list(expected)
        if kind == "teach" and len(exp) != 1:
            errors.append(f"{where}: teach needs exactly one surface")
        steps.append(dict(scenario=sid, kind=kind, context_text=ctx, reading=reading, expected_output=exp))

    scenarios = sorted({s["scenario"] for s in steps})
    dev = {sid for sid in scenarios if split_of("learning", sid) == "dev"}
    for sid in scenarios:
        kinds = [s["kind"] for s in steps if s["scenario"] == sid]
        if kinds.count("teach") != 1 or kinds[0] != "teach":
            errors.append(f"learning {sid}: must start with exactly one teach step")
    for s in steps:
        s["split"] = "dev" if s["scenario"] in dev else "test"
    return steps


def main() -> int:
    check_only = "--check" in sys.argv
    errors: list[str] = []
    items = build_items(errors)
    learning = build_learning(errors)
    if errors:
        for e in errors:
            print("ERROR", e, file=sys.stderr)
        return 1

    def dump(rows: list[dict]) -> str:
        return "".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows)

    targets = {OUT / "items.jsonl": dump(items), OUT / "learning.jsonl": dump(learning)}
    if check_only:
        stale = [p.name for p, text in targets.items()
                 if not p.exists() or p.read_text(encoding="utf-8") != text]
        if stale:
            print(f"stale: {', '.join(stale)} (run scripts/build_jime_bench.py)", file=sys.stderr)
            return 1
        print("JIME-Bench JSONL is up to date")
        return 0
    for p, text in targets.items():
        p.write_text(text, encoding="utf-8", newline="\n")

    print(f"JIME-Bench v{VERSION}: {len(items)} items, "
          f"{len({s['scenario'] for s in learning})} learning scenarios ({len(learning)} steps)")
    print(f"{'category':<16} {'dev':>4} {'test':>4} {'groups':>6}")
    for stem in CATEGORIES:
        rows = [i for i in items if i["category"] == stem]
        dev = sum(i["split"] == "dev" for i in rows)
        groups = len({i["group"] for i in rows if i["group"]})
        print(f"{stem:<16} {dev:>4} {len(rows) - dev:>4} {groups:>6}")
    dev = sum(i["split"] == "dev" for i in items)
    print(f"{'total':<16} {dev:>4} {len(items) - dev:>4}")
    ldev = len({s['scenario'] for s in learning if s['split'] == 'dev'})
    print(f"learning scenarios: dev {ldev}, test {len({s['scenario'] for s in learning}) - ldev}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
