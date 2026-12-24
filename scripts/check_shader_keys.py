#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Ratchet: no shader keys in the engine.

A 64-bit hex literal compared with a key or hash (`sh->key == 0x...ull`, `0x...ull != hash`) or used as a `case` label picks out one game's shader by
its key. Which shaders need what belongs in a game's kit or profile (a kit key the engine reads), never in engine code, as title IDs do not belong
there either (scripts/check_game_ids.py). Tests are not scanned (they name the keys of their fixtures), nor is a game's own mod code (engine/mods).

Files that still hold such lines are listed in scripts/shader_key_baseline.json with a ceiling (matching code lines, comments excluded). A file may go
below its ceiling, never above it; a file not listed may hold none. --update-baseline only lowers ceilings and drops files that reached 0.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASELINE_PATH = ROOT / "scripts" / "shader_key_baseline.json"
SCAN_ROOTS = ("engine", "app/host")
GAME_CODE = ("engine/mods/",)   # a game's own mod code may name its shaders (check_core_purity.py treats engine/mods as game code)
SOURCE_EXTS = {".c", ".h", ".cc", ".cpp", ".inc"}
HEX64 = r"(?:UINT64_C\(\s*|\(\s*(?:const\s+)?u?int64_t\s*\)\s*|\(\s*unsigned\s+long\s+long\s*\)\s*)?0x[0-9a-fA-F]{16}(?:[uU]?[lL]{0,2}|[lL]{1,2}[uU])\b"   # bare, UINT64_C(...) or a cast
PATTERN = re.compile(
    r"(?i)(?:key|hash)\w*(?:\[[^\]]*\])?\s*[=!]=\s*" + HEX64           # key == 0x...
    + r"|" + HEX64 + r"\)?\s*[=!]=\s*[\w\[\].>()-]*(?:key|hash)"          # 0x... == key
    + r"|\bcase\s+" + HEX64                                            # case 0x...: in a switch over a key
)
COMMENT = re.compile(r"//.*?$|/\*.*?\*/", re.S | re.M)


def is_test(rel: str) -> bool:
    return any(part in ("tests", "test") for part in rel.split("/"))


def count(text: str) -> int:
    code = COMMENT.sub(lambda m: "\n" * m.group(0).count("\n"), text)   # keep line numbers
    if not PATTERN.search(code):   # a match in a line is one in the text
        return 0
    return sum(1 for line in code.split("\n") if PATTERN.search(line))


def scan(root: Path) -> dict[str, int]:
    out = {}
    for base in SCAN_ROOTS:
        for p in sorted((root / base).rglob("*")):
            rel = p.relative_to(root).as_posix()
            if p.suffix in SOURCE_EXTS and p.is_file() and not is_test(rel) and not rel.startswith(GAME_CODE):
                n = count(p.read_text(encoding="utf-8", errors="replace"))
                if n:
                    out[rel] = n
    return out


def problems(found: dict[str, int], ceilings: dict[str, int]) -> list[str]:
    out = []
    for rel, n in sorted(found.items()):
        if rel not in ceilings:
            out.append(f"{rel}: {n} shader key comparison(s); give the shaders a kit key instead of naming them in the engine")
        elif n > ceilings[rel]:
            out.append(f"{rel}: {n} shader key comparison(s), above its ceiling {ceilings[rel]}")
    return out


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Shader-key ratchet for engine code")
    ap.add_argument("--update-baseline", action="store_true", help="lower ceilings to the current counts (never raises one)")
    a = ap.parse_args(argv)
    base = json.loads(BASELINE_PATH.read_text(encoding="utf-8"))
    ceilings = base["ceilings"]
    found = scan(ROOT)
    bad = problems(found, ceilings)
    if a.update_baseline:
        if bad:
            print("\n".join(bad), file=sys.stderr)
            return 1
        base["ceilings"] = {rel: found[rel] for rel in sorted(ceilings) if found.get(rel)}
        BASELINE_PATH.write_text(json.dumps(base, indent=2) + "\n", encoding="utf-8", newline="\n")
        print(f"check_shader_keys: baseline lowered ({sum(base['ceilings'].values())} line(s) in {len(base['ceilings'])} file(s))")
        return 0
    for b in bad:
        print("check_shader_keys: " + b, file=sys.stderr)
    for rel, c in sorted(ceilings.items()):
        if found.get(rel, 0) < c:
            print(f"check_shader_keys: {rel} is below its ceiling ({found.get(rel, 0)} < {c}): run with --update-baseline")
    if bad:
        return 1
    print(f"check_shader_keys: ok ({sum(found.values())} line(s) in {len(found)} baseline file(s))")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
