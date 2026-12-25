#!/usr/bin/env python3
"""The tool tests: every tests/test_*.py that is not a guard test or a Rust core test of scripts/rust_core_gate.py, each as its own
process (as written: python tests/test_x.py), several at a time.

A module that fails must have its row in tests/known_failures.tsv: the area that owns it, why it fails and what it needs. The list
only shrinks: a listed module that passes, or a row for a module that is gone, fails the run until the row is taken out. The goal is
an empty list, not a green check."""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
KNOWN = REPO / "tests" / "known_failures.tsv"
# why a module fails: a Windows path or os.fork (not on this platform), a tool the runner lacks, or a real failure to fix
KINDS = {"windows-path", "os-fork", "missing-tool", "real"}
TIMEOUT_S = 15 * 60

sys.path.insert(0, str(REPO / "scripts"))
from rust_core_gate import GUARD_TEST_MODULES, PARITY_MODULES, UNITTEST_MODULES  # noqa: E402


def tool_modules() -> list[str]:
    elsewhere = set(GUARD_TEST_MODULES) | set(UNITTEST_MODULES) | set(PARITY_MODULES)
    return [m for m in (f"tests/{p.name}" for p in sorted((REPO / "tests").glob("test_*.py"))) if m not in elsewhere]


def read_known(text: str) -> tuple[dict[str, tuple[str, str, str]], list[str]]:
    """module -> (owner, kind, why), and the problems of the file itself"""
    known: dict[str, tuple[str, str, str]] = {}
    problems: list[str] = []
    for n, line in enumerate(text.splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        cells = line.split("\t")
        if len(cells) != 4 or not all(c.strip() for c in cells):
            problems.append(f"known_failures.tsv:{n}: want module, owner, kind, why (tab-separated, none empty)")
            continue
        module, owner, kind, why = (c.strip() for c in cells)
        if kind not in KINDS:
            problems.append(f"known_failures.tsv:{n}: kind {kind!r} is none of {sorted(KINDS)}")
        if module in known:
            problems.append(f"known_failures.tsv:{n}: {module} twice")
        known[module] = (owner, kind, why)
    return known, problems


def verdict(results: dict[str, int], known: dict[str, tuple[str, str, str]], present: list[str]) -> list[str]:
    """what fails the run: a failure without a row, a row whose module passes or is gone"""
    out = []
    for m, rc in sorted(results.items()):
        if rc != 0 and m not in known:
            out.append(f"{m} fails and has no row in tests/known_failures.tsv: fix it (a new row needs the maintainers, CODEOWNERS)")
        elif rc == 0 and m in known:
            out.append(f"{m} passes now: take its row out of tests/known_failures.tsv")
    out += [f"{m} is in tests/known_failures.tsv but is no tool test (gone, or a gate test now): take its row out"
            for m in sorted(set(known) - set(present))]
    return out


def run(module: str) -> tuple[str, int, str, float]:
    t = time.monotonic()
    env = dict(os.environ, PYTHONUTF8="1")
    try:
        p = subprocess.run([sys.executable, module], cwd=REPO, env=env, capture_output=True, text=True, errors="replace",
                           timeout=TIMEOUT_S)
        return module, p.returncode, p.stdout + p.stderr, time.monotonic() - t
    except subprocess.TimeoutExpired as e:
        out = b"".join(x for x in (e.stdout, e.stderr) if x).decode("utf-8", "replace")   # bytes even with text=True
        return module, 124, f"{out}\ntimed out after {TIMEOUT_S} s", time.monotonic() - t


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 2)
    ap.add_argument("modules", nargs="*", help="only these (default: every tool test)")
    args = ap.parse_args()
    gh = os.environ.get("GITHUB_ACTIONS") == "true"

    present = tool_modules()
    known, problems = read_known(KNOWN.read_text(encoding="utf-8") if KNOWN.exists() else "")
    todo = args.modules or present
    results: dict[str, int] = {}
    with ThreadPoolExecutor(max_workers=max(1, args.jobs)) as pool:
        for fut in as_completed([pool.submit(run, m) for m in todo]):
            m, rc, out, secs = fut.result()
            results[m] = rc
            state = "ok" if rc == 0 else ("known failure" if m in known else "FAILED")
            head = f"{m}: {state} ({secs:.0f} s)"
            if rc == 0:
                print(head, flush=True)
            else:
                print(f"::group::{head}" if gh else f"=== {head} ===", flush=True)
                print(out.rstrip(), flush=True)
                if gh:
                    print("::endgroup::", flush=True)

    bad = problems + verdict(results, known, present if not args.modules else list(known))
    failing = sorted(m for m, rc in results.items() if rc != 0)
    lines = [f"Tool tests: {len(results) - len(failing)} of {len(results)} pass, {len(failing)} known failures"
             if not bad else f"Tool tests: {len(bad)} problem(s)"]
    lines += [f"- {b}" for b in bad]
    lines += [f"- known: {m} ({known[m][0]}, {known[m][1]}): {known[m][2]}" for m in failing if m in known]
    print("\n".join(lines))
    if gh and os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write("\n".join(lines) + "\n")
    for b in bad:
        print(f"::error title=Tool tests::{b}" if gh else f"FAILED: {b}", file=sys.stderr)
    return 1 if bad else 0


if __name__ == "__main__":
    raise SystemExit(main())
