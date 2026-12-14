#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
"""Enforce Core v2 rule: no new standalone C/C++ subsystems under engine/ or app/host/.

Existing baseline C/C++ files recorded in scripts/c_subsystem_baseline.json are allowed
to shrink or be removed as modules migrate to Rust under crates/ behind cbindgen C ABI
headers (engine/include/pn_*.h). Any newly added .c/.cc/.cxx/.cpp source file outside
that frozen baseline fails CI.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASELINE_PATH = ROOT / "scripts" / "c_subsystem_baseline.json"
SOURCE_EXTS = {".c", ".cc", ".cxx", ".cpp"}
DEFAULT_ROOTS = ("engine", "app/host")


def scan_c_sources(repo_root: Path, roots: tuple[str, ...] = DEFAULT_ROOTS) -> list[str]:
    found: list[str] = []
    for rel_root in roots:
        base = repo_root / rel_root
        if not base.exists():
            continue
        for p in base.rglob("*"):
            if p.is_file() and p.suffix.lower() in SOURCE_EXTS:
                found.append(p.relative_to(repo_root).as_posix())
    return sorted(set(found))


def load_baseline(baseline_path: Path) -> tuple[tuple[str, ...], set[str]]:
    data = json.loads(baseline_path.read_text(encoding="utf-8"))
    roots = tuple(data.get("roots") or DEFAULT_ROOTS)
    files = {str(x).replace("\\", "/") for x in data.get("files", [])}
    return roots, files


def check_repo(repo_root: Path, baseline_path: Path) -> tuple[list[str], int]:
    roots, allowed = load_baseline(baseline_path)
    present = scan_c_sources(repo_root, roots)
    unexpected = [p for p in present if p not in allowed]
    return unexpected, len(present)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Verify no new C/C++ source files were added outside the frozen baseline."
    )
    parser.add_argument("--root", type=Path, default=ROOT, help="Repository root to scan")
    parser.add_argument("--baseline", type=Path, default=BASELINE_PATH, help="Baseline JSON path")
    parser.add_argument(
        "--update-baseline",
        action="store_true",
        help="Maintainer-only: rewrite baseline JSON to match current tree",
    )
    args = parser.parse_args()

    if args.update_baseline:
        files = scan_c_sources(args.root, DEFAULT_ROOTS)
        payload = {"version": 1, "roots": list(DEFAULT_ROOTS), "files": files}
        args.baseline.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8", newline="\n")
        print(f"Updated {args.baseline} ({len(files)} file(s))")
        return 0

    unexpected, total = check_repo(args.root, args.baseline)
    if unexpected:
        print(
            "check_no_new_c_subsystems: FAILED — new C/C++ source files are forbidden in Core v2.\n"
            "Implement new runtime/packer subsystems in Rust under crates/ and expose a thin "
            "cbindgen header under engine/include/pn_*.h instead.\n"
            "Disallowed new file(s):",
            file=sys.stderr,
        )
        for path in unexpected:
            print(f"  + {path}", file=sys.stderr)
        return 1

    print(f"check_no_new_c_subsystems: ok ({total} baseline C/C++ source(s) checked, 0 new)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
