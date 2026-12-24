#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The runtime carries no version in its name: the current code is the code. No tracked file (code, identifiers, file names, docs, tests, workflows) uses
the runtime's earlier working name, in any spelling (NAME). The one exception is a workflow `branches: [...]` list, which names a real git branch, and a
test that pins such a list.
  check_no_working_name.py   exit 1 listing every file:line (and file name) that names it"""
from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
# the two spellings of the working name; this file and its test name them to look for them
NAME = re.compile(r"(?i)core[ _.\-\u00a0\u2010-\u2015]*v2|render[ _\-\u00a0\u2010-\u2015]*core")   # not render.core: a game's Engine.Render.Core2
SELF = ("scripts/check_no_working_name.py", "tests/test_no_working_name.py")
BRANCH_LIST = re.compile(r"(branches: \[[^\]]*)\bcore-v2\b")   # a workflow's branch filter names the git branch itself
BRANCH_FILES = (".github/workflows/", "tests/test_packservice_rust_cutover.py")   # the workflows and the test that pins their branch lists


def tracked(repo: Path) -> list[str]:
    # tracked files and new ones not yet added (a new file is checked before its first commit too), not ignored ones
    out = subprocess.run(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=repo, capture_output=True, check=True).stdout.decode("utf-8")
    return [p for p in out.split("\0") if p and "third_party" not in p.split("/")]


def hits(repo: Path, files: list[str]) -> list[str]:
    out = []
    for rel in files:
        if rel in SELF:
            continue
        if NAME.search(rel):
            out.append(f"{rel}: file name")
        p = repo / rel
        if not p.is_file():
            continue
        data = p.read_bytes()
        if b"\0" in data[:8192]:   # binary
            continue
        text = data.decode("utf-8", errors="replace")
        if not rel.startswith(BRANCH_FILES) and not NAME.search(text):   # NAME never crosses a line, so no line has it either
            continue
        for n, line in enumerate(text.split("\n"), 1):
            if NAME.search(BRANCH_LIST.sub(r"\1", line) if rel.startswith(BRANCH_FILES) else line):
                out.append(f"{rel}:{n}: {line.strip()[:160]}")
    return out


def main(argv: list[str] | None = None) -> int:
    found = hits(REPO, tracked(REPO))
    if found:
        print("check_no_working_name: the runtime has no version in its name; say what the code does instead:", file=sys.stderr)
        for h in found:
            print("  " + h, file=sys.stderr)
        return 1
    print("check_no_working_name: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
