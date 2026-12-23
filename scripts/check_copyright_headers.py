#!/usr/bin/env python3
# Peanuts Native Core — Maintainer Copyright Header CI Guardrail
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Enforce maintainer-only copyright headers in repository sources and PR diffs.

Only project maintainers (davdxpx and igawa6) may hold or add Copyright headers
in project source files; any author may add the exact header line crates/README.md
asks for to a Rust file under crates/. Third-party attributions belong in third_party/,
LICENSE, NOTICE, THIRD_PARTY_NOTICES*, and app/NOTICE.md.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

ALLOWED_AUTHORS = frozenset({"davdxpx", "igawa6"})
COPYRIGHT_LINE_RE = re.compile(
    r"(?i)(?:\bSPDX-FileCopyrightText\b|\bcopyright\s*(?:\(c\)|©|\d{4}|:|\bby\b)|©\s*\d{4})"
)
STRICT_MAINTAINER_LINE_RE = re.compile(
    r"(?i)^\s*(?://|#|/\*|\*+|;|--)?\s*"
    r"(?:SPDX-FileCopyrightText:\s*)?"
    r"(?:Copyright\s*(?:\(C\)|©)|©)\s*"
    r"(?:\d{4}(?:\s*[-,–]\s*\d{4})*\s+)?"
    r"(?:davdxpx(?:\s+(?:(?:and|&|,)\s+)?igawa6)?|igawa6(?:\s+(?:(?:and|&|,)\s+)?davdxpx)?)\s*\.?\s*(?:\*/)?\s*$"
)
# The line crates/README.md asks for at the top of every Rust file: the one copyright line any author may add, and only there
CRATE_HEADER_RE = re.compile(r"// Copyright \(C\) \d{4} davdxpx")
COMBINED_THREE_WAY_RE = re.compile(
    r"(?i)igawa6\s*,\s*davdxpx\s+and\s+peanuts\s+native\s+contributors"
)

SKIP_EXACT = frozenset(
    {
        "LICENSE",
        "NOTICE",
        "app/NOTICE.md",
        "packer/runtime_shaders.py",
        "scripts/amiibo-db.py",
        "engine/host/fpslocker_rows.h",
        "engine/host/tests/t_android_fileback.c",
        "engine/gfx/nvn/include/nvn.h",
        "crates/rt-texture/src/layout.rs",
        "engine/gfx/vk_android/vka_present_sgsr.h",
        "engine/gfx/vk_android/vka_exec.c",
        "engine/gfx/vk_android/vka_fileback.h",
        "engine/gfx/vk_android/vka_memu.c",
        "engine/gfx/vk_android/vka_memu.h",
        "engine/gfx/vk_android/vka_memu_abi.h",
        "engine/gfx/vk_android/vka_memu_order.h",
        "engine/gfx/vk_android/vka_memu_spv.c",
        "engine/gfx/vk_android/vka_memu_spv.h",
        "scripts/check_copyright_headers.py",
        "tests/test_copyright_headers.py",
    }
)

SKIP_PREFIXES = (
    "third_party/",
    "packer/spirv_cross_bin/",
    "app/src/main/assets/licenses/",
    "engine/gfx/vk_android/gsr2/",
    "engine/gfx/vk_android/sgsr/",
    "engine/gfx/vk_android/lsfg/",
    "engine/gfx/vk_android/zerofg/",
    "engine/peanuts/rt/mods/",
    "engine/peanuts/rt/shim/",
)

TREE_SCAN_ROOTS = (
    "crates",
    "app/src/main/java",
    "app/src/ondevice/java",
    "app/src/jvmtest",
    "scripts",
    "tests",
    "packer",
    "engine/include",
    "engine/peanuts",
    "engine/host",
    "engine/gfx",
)

SOURCE_EXTS = frozenset(
    {".c", ".h", ".cc", ".cpp", ".hpp", ".rs", ".java", ".kt", ".py", ".sh", ".gradle"}
)


def is_skipped_for_tree(rel_posix: str) -> bool:
    name = Path(rel_posix).name
    if rel_posix in SKIP_EXACT or name.startswith("THIRD_PARTY_NOTICES"):
        return True
    if name in {"LICENSE", "LICENSE.txt", "COPYING", "NOTICE"}:
        return True
    return any(rel_posix.startswith(p) for p in SKIP_PREFIXES)


def is_skipped_for_pr(rel_posix: str, pr_author: str | None) -> bool:
    # Even LICENSE/NOTICE cannot receive new Copyright lines from non-maintainers.
    if pr_author is not None and pr_author.strip():
        if pr_author.strip().lower() not in ALLOWED_AUTHORS:
            return any(rel_posix.startswith(p) for p in ("third_party/", "packer/spirv_cross_bin/"))
    return is_skipped_for_tree(rel_posix)


def validate_copyright_line(
    rel_posix: str,
    lineno: int,
    line: str,
    pr_author: str | None = None,
    *,
    pr_mode: bool = False,
) -> str | None:
    skipped = (
        is_skipped_for_pr(rel_posix, pr_author)
        if pr_mode
        else is_skipped_for_tree(rel_posix)
    )
    if skipped or not COPYRIGHT_LINE_RE.search(line):
        return None

    if pr_author is not None and pr_author.strip():
        author_norm = pr_author.strip().lower()
        crate_header = (
            rel_posix.startswith("crates/")
            and rel_posix.endswith(".rs")
            and CRATE_HEADER_RE.fullmatch(line)
        )
        if author_norm not in ALLOWED_AUTHORS and not crate_header:
            return (
                f"{rel_posix}:{lineno}: PR author '{pr_author.strip()}' is not permitted "
                f"to add or modify Copyright headers (maintainers only: davdxpx, igawa6): "
                f"{line.strip()}"
            )

    if COMBINED_THREE_WAY_RE.search(line):
        return (
            f"{rel_posix}:{lineno}: use per-file 'Copyright (C) 2026 davdxpx' (keep "
            f"combined attribution in LICENSE/NOTICE only): {line.strip()}"
        )

    if not STRICT_MAINTAINER_LINE_RE.match(line):
        return (
            f"{rel_posix}:{lineno}: unauthorized Copyright holder (only davdxpx / "
            f"igawa6 are permitted): {line.strip()}"
        )
    return None


def scan_diff_text(diff_text: str, pr_author: str | None = None) -> list[str]:
    violations: list[str] = []
    cur_file: str | None = None
    cur_line = 0
    for raw in diff_text.splitlines():
        if raw.startswith("+++ "):
            path = raw[4:].strip()
            if path == "/dev/null":
                cur_file = None
            elif path.startswith("b/"):
                cur_file = path[2:]
            else:
                cur_file = path
            continue
        if raw.startswith("@@ "):
            m = re.search(r"\+(\d+)", raw)
            if m:
                cur_line = int(m.group(1))
            continue
        if raw.startswith("+") and not raw.startswith("+++"):
            if cur_file is not None:
                err = validate_copyright_line(
                    cur_file.replace("\\", "/"),
                    cur_line,
                    raw[1:],
                    pr_author=pr_author,
                    pr_mode=True,
                )
                if err:
                    violations.append(err)
            cur_line += 1
        elif not raw.startswith("-") and not raw.startswith("\\"):
            cur_line += 1
    return violations


def scan_tree(repo: Path = ROOT) -> list[str]:
    violations: list[str] = []
    for root_rel in TREE_SCAN_ROOTS:
        root_dir = repo / root_rel
        if not root_dir.exists():
            continue
        for f in sorted(root_dir.rglob("*")):
            if not f.is_file() or "target" in f.parts:
                continue
            if f.suffix.lower() not in SOURCE_EXTS:
                continue
            rel = f.relative_to(repo).as_posix()
            if is_skipped_for_tree(rel):
                continue
            try:
                text = f.read_text(encoding="utf-8", errors="replace")
            except OSError:
                continue
            for idx, line in enumerate(text.splitlines()[:25], start=1):
                err = validate_copyright_line(rel, idx, line, pr_author=None)
                if err:
                    violations.append(err)
    return violations


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Enforce maintainer-only copyright headers (davdxpx / igawa6)."
    )
    parser.add_argument(
        "--base",
        metavar="REF",
        help="Git base ref/SHA to inspect added diff lines (PR mode).",
    )
    parser.add_argument(
        "--pr-author",
        metavar="LOGIN",
        default=None,
        help="GitHub PR author login for PR diff checks.",
    )
    args = parser.parse_args(argv)

    violations: list[str] = []
    if args.base:
        diff = subprocess.check_output(
            ["git", "diff", "-U0", f"{args.base}...HEAD"],
            cwd=ROOT,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        violations.extend(scan_diff_text(diff, pr_author=args.pr_author))
        # Also run full-tree check so no pre-existing unauthorized header slips through.
    violations.extend(scan_tree(ROOT))

    if violations:
        print("COPYRIGHT HEADER GUARDRAIL FAILED:", file=sys.stderr)
        for v in dict.fromkeys(violations):
            print(f"  {v}", file=sys.stderr)
        return 1

    print("check_copyright_headers: ok (maintainer-only copyright headers verified)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
