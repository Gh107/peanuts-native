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


# every match of PATTERN has one of these (lower case): asked first, the search itself is slow
WORDS = ("driver", "vendor", "qcom_old", "0x5143", "0x13b5", "0x144d", "devicename", "turnipadreno", "qualcommstock", "malistock", "malipanvk", "xclipseradv", "powervr")

# a literal or comment that never ends runs to the end of the text
LITERAL_OR_COMMENT = re.compile(r""""(?:[^"\\]|\\.)*(?:"|\\?\Z)|'(?:[^'\\]|\\.)*(?:'|\\?\Z)|//[^\n]*|/\*.*?(?:\*/|\Z)""", re.S)


def strip_comments(text: str) -> str:
    """Removes // and /* */ comments, keeping string literals and line numbers."""
    return LITERAL_OR_COMMENT.sub(lambda m: m.group() if m.group()[0] != "/" else "\n" * m.group().count("\n"), text)


def matching_lines(text: str) -> list[tuple[int, str]]:
    code = strip_comments(text)
    return [
        (no, line.strip())
        for no, line in enumerate(code.splitlines(), 1)
        if any(w in line.lower() for w in WORDS) and PATTERN.search(line)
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



# --- Quirks have readers (driver decisions only in the HAL): every PN_QUIRK_* bit that evaluate_hal may set is read outside the HAL, either by name or through a
# vka_hal.h helper; a bit with no reader yet sits in PN_QUIRK_RESERVED_MASK (never set) or, for a probed capability that is only reported, in
# PN_QUIRK_FACT_MASK. A reserved bit that gains a reader must leave the mask. The LSFG profile flags follow the same rule with RESERVED_PROFILE_FLAGS.
HAL_RS = "crates/rt-gpu-hal/src/hal.rs"
HAL_H = "engine/gfx/vk_android/vka_hal.h"
LSFG_FLAGS = ("use_dummy_descriptor", "prefer_async_compute", "prefer_slab_aliasing", "prefer_afbc_readonly_layouts", "recommended_mult")
# flag -> where its reader is planned
RESERVED_PROFILE_FLAGS = {
    "use_dummy_descriptor": "frame generation decides its dummy view from V.null_desc and its switch today (lsfg_chain.c)",
    "prefer_async_compute": "frame generation queue choice (rt-scheduler)",
    "prefer_slab_aliasing": "frame generation image memory (rt-memory)",
    "prefer_afbc_readonly_layouts": "tile-friendly layouts (rt-texture)",
    "recommended_mult": "frame generation multiplier default (not wired)",
}


def mask_members(text: str, name: str) -> set[str]:
    m = re.search(rf"pub const {name}: u32 =([^;]*);", text)
    return set(re.findall(r"PN_QUIRK_\w+", m.group(1))) if m else set()


def quirk_problems(repo_root: Path) -> list[str]:
    hal = (repo_root / HAL_RS).read_text(encoding="utf-8")
    bits = re.findall(r"pub const (PN_QUIRK_\w+): u32 = 1 << \d+;", hal)
    reserved, facts = mask_members(hal, "PN_QUIRK_RESERVED_MASK"), mask_members(hal, "PN_QUIRK_FACT_MASK")
    helpers = {}   # vka_hal.h inline helper -> the quirk it tests
    hal_h = repo_root / HAL_H
    if hal_h.exists():
        for fn, q in re.findall(r"static inline int (\w+)\(void\)\s*\{\s*return\s*\(vka_hal_quirks\(\)\s*&\s*(PN_QUIRK_\w+)\)", hal_h.read_text(encoding="utf-8")):
            helpers[fn] = q
    code = []
    # readers in C (engine, app/host), in the Rust crates the planned readers go to (rt-pso, rt-texture, ...) and in the app's Java; the HAL crate and tests do not count
    for rel_root, exts in (*((r, SOURCE_EXTS) for r in SCAN_ROOTS), ("crates", {".rs"}), ("app/src/main", {".java", ".kt"})):
        base = repo_root / rel_root
        if not base.exists():
            continue
        for p in sorted(base.rglob("*")):
            if not p.is_file() or p.suffix.lower() not in exts:
                continue
            rel = p.relative_to(repo_root).as_posix()
            if rel in ALLOWED or rel.startswith(ALLOWED_PREFIXES) or rel.startswith("crates/rt-gpu-hal/") or "/tests/" in rel or "/target/" in rel:
                continue
            code.append(strip_comments(p.read_text(encoding="utf-8", errors="replace")))
    src = "\n".join(code)
    words = set(re.findall(r"\w+", src))   # one pass; a search per name goes over all the sources again
    read = {q for q in bits if q in words}
    read |= {q for fn, q in helpers.items() if fn in words and re.search(rf"\b{fn}\s*\(", src)}
    out = []
    for q in bits:
        if q in reserved and q in read:
            out.append(f"{q} has a reader now: remove it from PN_QUIRK_RESERVED_MASK ({HAL_RS})")
        elif q not in reserved and q not in facts and q not in read and q != "PN_QUIRK_NONE":
            out.append(f"{q} is set but nothing outside the HAL reads it: add its reader, or put it in PN_QUIRK_RESERVED_MASK ({HAL_RS})")
    for f in LSFG_FLAGS:
        has = f in words and re.search(rf"(?:->|\.)\s*{f}\b", src) is not None
        if f in RESERVED_PROFILE_FLAGS and has:
            out.append(f"profile flag {f} has a reader now: remove it from RESERVED_PROFILE_FLAGS")
        elif f not in RESERVED_PROFILE_FLAGS and not has:
            out.append(f"profile flag {f} has no reader outside the HAL: add one or reserve it")
    return out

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
    if (root / HAL_RS).exists():
        errors += quirk_problems(root)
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
