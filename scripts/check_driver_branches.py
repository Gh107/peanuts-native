#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Ratchet: driver decisions live in the HAL only.

Code that tests which driver or GPU vendor it runs on (a VK_DRIVER_ID_* constant, the
`qcom_old` flag, a `driver_id` / `driverID` / `vendorID` comparison, a PCI vendor ID
literal, or a device-name match) belongs in device probing (`vka_dev.c`) or in the HAL
(`vka_hal.c`, `vka_hal.h`, `crates/rt-gpu-hal`). Everything else reads a HAL field
(`vka_hal_defaults()`, `vka_hal_quirks()`).

Files that still hold such code are listed in scripts/driver_branch_baseline.json with a
ceiling (number of matching code lines, comments excluded). A file may go below its
ceiling, never above it, and a file that is not listed may hold none. Run with
--update-baseline only to lower ceilings (it refuses to raise one or add a file).
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASELINE_PATH = ROOT / "scripts" / "driver_branch_baseline.json"
SCAN_ROOTS = ("engine", "app/host")
SOURCE_EXTS = {".c", ".h", ".cc", ".cpp", ".inc"}
# Device probing and the HAL itself may test drivers.
ALLOWED = {
    "engine/gfx/vk_android/vka_dev.c",
    "engine/gfx/vk_android/vka_hal.c",
    "engine/gfx/vk_android/vka_hal.h",
}
ALLOWED_PREFIXES = ("engine/include/pn_gpu_hal.h",)

PATTERN = re.compile(
    r"\bVK_DRIVER_ID_[A-Z_]+\b"
    r"|\bqcom_old\b"
    r"|\bdriver_?[iI][dD]\b\s*(?:==|!=|<=|>=|<(?!<)|>(?!>))"
    r"|[=!]=\s*(?:\w+(?:\.|->))*driver_?[iI][dD]\b"
    r"|\bswitch\s*\(\s*(?:\w+(?:\.|->))*(?:driver|vendor)_?[iI][dD]\b"
    # a vendor ID against a vendor constant (a pipeline cache header checked against the device is not a branch)
    r"|\bvendor_?[iI][dD]\b\s*[=!]=\s*(?:0x|VK_VENDOR_)"
    r"|(?:0x[0-9a-fA-F]+[uU]?|VK_VENDOR_\w+)\s*[=!]=\s*(?:\w+(?:\.|->))*vendor_?[iI][dD]\b"
    r"|\b0x(?:5143|13[bB]5|144[dD])[uU]?\b"
    r"|\bdriverVersion\b\s*(?:>>|==|!=|<=|>=|<(?!<)|>(?!>))"
    r"|\bstrstr\s*\([^;]*(?:deviceName|driverName|driverInfo)"
    r"|\bstr(?:n?cmp|str)\s*\([^;]*\"(?:TurnipAdreno|QualcommStock|MaliStock|MaliPanVk|XclipseRadv|PowerVr)\""
)


def strip_comments(text: str) -> str:
    """Removes // and /* */ comments, keeping string literals and line numbers."""
    out = []
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if c == '"' or c == "'":
            q = c
            j = i + 1
            while j < n and text[j] != q:
                j += 2 if text[j] == "\\" else 1
            out.append(text[i : j + 1])
            i = j + 1
        elif text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j < 0 else j
        elif text.startswith("/*", i):
            j = text.find("*/", i + 2)
            j = n if j < 0 else j + 2
            out.append("\n" * text.count("\n", i, j))
            i = j
        else:
            out.append(c)
            i += 1
    return "".join(out)


def matching_lines(text: str) -> list[tuple[int, str]]:
    code = strip_comments(text)
    return [
        (no, line.strip())
        for no, line in enumerate(code.splitlines(), 1)
        if PATTERN.search(line)
    ]


def scan(repo_root: Path) -> dict[str, list[tuple[int, str]]]:
    found: dict[str, list[tuple[int, str]]] = {}
    for rel_root in SCAN_ROOTS:
        base = repo_root / rel_root
        if not base.exists():
            continue
        for p in sorted(base.rglob("*")):
            if not p.is_file() or p.suffix.lower() not in SOURCE_EXTS:
                continue
            rel = p.relative_to(repo_root).as_posix()
            if rel in ALLOWED or rel.startswith(ALLOWED_PREFIXES) or "/tests/" in rel:
                continue
            hits = matching_lines(p.read_text(encoding="utf-8", errors="replace"))
            if hits:
                found[rel] = hits
    return found


def load_baseline(path: Path) -> dict[str, int]:
    if not path.exists():
        return {}
    data = json.loads(path.read_text(encoding="utf-8"))
    return {str(k): int(v) for k, v in data.get("ceilings", {}).items()}


def check(found: dict[str, list[tuple[int, str]]], ceilings: dict[str, int]) -> list[str]:
    errors = []
    for rel, hits in sorted(found.items()):
        cap = ceilings.get(rel, 0)
        if len(hits) > cap:
            where = "; ".join(f"{rel}:{no}: {line[:120]}" for no, line in hits)
            errors.append(
                f"{rel}: {len(hits)} driver-branch line(s), ceiling {cap}. "
                f"Read a HAL field (vka_hal_defaults(), vka_hal_quirks()) instead. Lines: {where}"
            )
    return errors


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--root", type=Path, default=ROOT)
    ap.add_argument("--baseline", type=Path, default=None)
    ap.add_argument("--update-baseline", action="store_true", help="lower ceilings to the current counts")
    args = ap.parse_args(argv)
    root = args.root.resolve()
    baseline = args.baseline or root / "scripts" / "driver_branch_baseline.json"
    found = scan(root)
    ceilings = load_baseline(baseline)
    if args.update_baseline:
        new = {}
        for rel, hits in sorted(found.items()):
            if len(hits) > ceilings.get(rel, 0):
                print(f"check_driver_branches: refusing to raise {rel} ({ceilings.get(rel, 0)} -> {len(hits)})", file=sys.stderr)
                return 1
            new[rel] = len(hits)
        data = {"_comment": "Per-file ceilings of driver-branch code lines outside the HAL (scripts/check_driver_branches.py). Lower only; a file not listed may hold none.", "ceilings": new}
        baseline.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8", newline="\n")
        print(f"check_driver_branches: baseline lowered ({len(new)} file(s))")
        return 0
    errors = check(found, ceilings)
    stale = sorted(k for k in ceilings if ceilings[k] > len(found.get(k, [])))
    for e in errors:
        print(f"check_driver_branches: {e}", file=sys.stderr)
    if errors:
        return 1
    total = sum(len(h) for h in found.values())
    msg = f"check_driver_branches: ok ({total} line(s) in {len(found)} baseline file(s))"
    if stale:
        msg += f"; ceilings can be lowered for {len(stale)} file(s) (--update-baseline)"
    print(msg)
    return 0


if __name__ == "__main__":
    sys.exit(main())
