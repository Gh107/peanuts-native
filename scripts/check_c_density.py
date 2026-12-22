#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The C line ratchet (check_no_new_c_subsystems.py) is never met by packing code into lines that are already there. Against a base, every changed
C/C++ line under the ratchet's roots is paired with its most alike removed line of the same hunk (the line it was: one whose code it holds whole or
nearly so, else the most alike by difflib), and it fails when it does more than that line did (statements(): calls, assignments, conditions and
jumps; a field added to a declaration or an initializer is not more), or when it grew by more than GROW_CHARS characters of code without being the
same line with other names or numbers (a call swapped for another, a constant changed). A line with no
removed line like it is a new line: the ratchet counts it. New logic in C means: the decision in Rust, C calls it.
BASELINE lists the packed lines that reached the integration branch before this check (path, the line's code hash, its commit): each must still be in its file as it
was, until its owner splits the decision out; then its row goes (the list only shrinks).
  check_c_density.py [--base REF]           the working tree against its merge base with REF (else PN_BASE_REF, else the branch's upstream;
                                            with none of them nothing is compared); exit 1 listing each line
  check_c_density.py --baseline-from REV    write BASELINE from each commit of REV..HEAD against its parent (the lines still in the tree)
Only engine/include/pn_*.h headers carrying the cbindgen marker are exempt, matching check_no_new_c_subsystems.py."""
from __future__ import annotations

import argparse
import difflib
import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

try:
    from check_no_new_c_subsystems import is_generated_abi_header
except ImportError:
    from scripts.check_no_new_c_subsystems import is_generated_abi_header

ROOT = Path(__file__).resolve().parents[1]
EXTS = {".c", ".cc", ".cxx", ".cpp", ".h", ".hh", ".hpp", ".hxx", ".inc"}   # as check_no_new_c_subsystems.py SOURCE_EXTS
GROW_CHARS = 60   # longer by more than this many characters of code: grown, unless only names and numbers changed
CONTROL = re.compile(r"\b(if|else|for|while|do|switch|case|return|goto|break|continue)\b")
PAIR_RATIO = 0.6   # a removed line at least this alike is the added line's old self
KEPT = 0.85   # or one that keeps this much of the removed line's code (a line that grew)
WINDOW = 30   # removed lines compared with an added one: those this near its place in the hunk
BASELINE = ROOT / "scripts" / "c_density_baseline.json"
HUNK = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@")


def code(line: str) -> str:
    """The line without comments, string and character literals, and the header of a for loop (its two ';' are not statements)"""
    t = line.strip()
    if t == "*" or t.startswith(("* ", "*/")): return ""   # a line inside a block comment
    out, i, n = [], 0, len(line)
    while i < n:
        c = line[i]
        if line.startswith("//", i): break
        if line.startswith("/*", i):
            j = line.find("*/", i + 2)
            if j < 0: break
            i = j + 2; continue
        if c in "\"'":
            j = i + 1
            while j < n and line[j] != c: j += 2 if line[j] == "\\" else 1
            out.append(c + c); i = j + 1; continue
        out.append(c); i += 1
    s = "".join(out)
    while True:   # for ( ... ) with balanced parentheses
        m = re.search(r"\bfor\s*\(", s)
        if not m: break
        depth, j = 1, m.end()
        while j < len(s) and depth: depth += {"(": 1, ")": -1}.get(s[j], 0); j += 1
        s = s[:m.start()] + "for_()" + s[j:]   # a placeholder the pattern does not find again
    return s


def statements(line: str) -> int:
    """What the line does: each piece between ';', '{' and '}' that calls, assigns or steps a value, and each condition or jump. A declaration (a field
    added to a struct line, `int a, b;`) and an initializer or compound literal ({0, X}, .x = 1) do nothing by themselves and count none"""
    c = code(line)
    while True:   # an initializer or compound literal: braces with no ';' inside
        d = re.sub(r"\{[^{};]*\}", "0", c)
        if d == c: break
        c = d
    pieces = [x for x in re.split(r"[;{}]", c) if x.strip()]
    acts = sum(1 for x in pieces if "(" in x or re.search(r"(?<![=!<>])=(?!=)", x) or "++" in x or "--" in x)
    return acts + len(CONTROL.findall(c))


def skeleton(line: str) -> str:
    """The line with every name 'i' and every number '0', no blanks: equal for a call swapped for another"""
    c = re.sub(r"\b0[xX][0-9a-fA-F]+[uUlL]*\b|\b\d+(\.\d+)?[uUlLfF]*\b", "0", code(line))
    return re.sub(r"\s+", "", re.sub(r"\b[A-Za-z_]\w*\b", "i", c))


def judge(old: str, new: str) -> str | None:
    so, sn = statements(old), statements(new)
    if sn > so:
        return f"{sn - so} more statement(s) or condition(s) than the line it was ({so} -> {sn})"
    lo, ln = len(code(old).strip()), len(code(new).strip())
    if ln > lo + GROW_CHARS and skeleton(old) != skeleton(new):
        return f"grew from {lo} to {ln} characters of code"
    return None


def hunks(diff: str):
    """(path, [(old lines)], [(new line number, text)]) per hunk of a unified diff with no context"""
    path, old, new, at, header = None, [], [], 0, False
    for ln in diff.split("\n"):
        ln = ln[:-1] if ln.endswith("\r") else ln
        if ln.startswith("diff --git "):
            if path and (old or new): yield path, old, new
            path, old, new, header = None, [], [], True
        elif header and ln.startswith("+++ "):
            path = ln[6:] if ln.startswith("+++ b/") else None   # /dev/null: a deleted file
        elif ln.startswith("@@"):
            if path and (old or new): yield path, old, new
            old, new, at, header = [], [], int(HUNK.match(ln).group(1)), False
        elif header: continue   # index, ---, mode and rename lines
        elif ln.startswith("-"): old.append(ln[1:])
        elif ln.startswith("+"): new.append((at, ln[1:])); at += 1
    if path and (old or new): yield path, old, new


def alike(a: str, b: str) -> float:
    """How alike a removed and an added line are: 1 when the old line's code is all in the new one (code appended to a line), else difflib's ratio"""
    ca, cb = code(a).strip(), code(b).strip()
    if len(ca) >= 6 and ca in cb: return 1.0
    if 6 <= len(ca) < len(cb):   # the old line kept almost whole in a longer one: it grew
        kept = sum(k.size for k in difflib.SequenceMatcher(None, ca, cb, autojunk=False).get_matching_blocks() if k.size >= 3) / len(ca)   # runs, not scattered letters
        if kept >= KEPT: return kept
    m = difflib.SequenceMatcher(None, a, b, autojunk=False)
    return m.ratio() if m.real_quick_ratio() >= PAIR_RATIO and m.quick_ratio() >= PAIR_RATIO else 0.0


def code_hash(line: str) -> str:
    return hashlib.sha1(code(line).strip().encode("utf-8")).hexdigest()[:16]


def problems(diff: str) -> list[str]:
    return [f"{path}:{no}: {why}" for path, no, why, _ in findings(diff)]


def is_generated_header(path: str) -> bool:
    p = ROOT / path
    return p.is_file() and is_generated_abi_header(path, p)


def findings(diff: str) -> list[tuple[str, int, str, str]]:
    """(path, line number, why, the line) for each packed line of the diff"""
    out = []
    for path, old, new in hunks(diff):
        if is_generated_header(path): continue
        so, sn = sum(map(statements, old)), sum(statements(t) for _, t in new)
        if so and sn * 2 <= so: continue   # code folded into fewer statements (a C body into one call): what the rule asks for
        free = set(range(len(old)))
        for i, (no, text) in enumerate(new):
            at = i * len(old) // max(1, len(new))   # the old line near the same place of the hunk: a long hunk is not compared line by line with all of it
            near = [k for k in range(max(0, at - WINDOW), min(len(old), at + WINDOW + 1)) if k in free]
            score, best = max(((alike(old[k], text), k) for k in near), default=(0.0, None))
            if best is None or score < PAIR_RATIO: continue   # a new line
            free.discard(best)
            why = judge(old[best], text)
            if why: out.append((path, no, why, text))
    return out


def baseline_problems(rows: list[dict], read) -> list[str]:
    """A baseline row whose line is no longer in its file (read(path) -> text, None when the file is gone) has been fixed or changed: its row goes"""
    out, texts = [], {}
    for r in rows:
        if r["path"] not in texts: texts[r["path"]] = read(r["path"])
        t = texts[r["path"]]
        if t is None or r["code"] not in {code_hash(l) for l in t.splitlines()}:
            out.append(f"{r['path']}: the packed line of {r['commit']} is gone or changed; take its row out of {BASELINE.name} (the list only shrinks)")
    return out


def code_hash_in(row: dict, read) -> bool:
    t = read(row["path"])
    return t is not None and row["code"] in {code_hash(l) for l in t.splitlines()}


def roots() -> list[str]:
    return json.loads((ROOT / "scripts" / "c_subsystem_baseline.json").read_text(encoding="utf-8")).get("roots", ["engine", "app/host"])


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--base", help="the ref to compare with (default: PN_BASE_REF, else the merge base of HEAD and its upstream)")
    ap.add_argument("--baseline-from", metavar="REV", help=f"write {BASELINE.name} from the commits of REV..HEAD")
    a = ap.parse_args(argv)
    git = lambda *c: subprocess.run(["git", *c], cwd=ROOT, capture_output=True, text=True, encoding="utf-8", errors="replace")
    specs = [f"{d}/*{e}" for d in roots() for e in sorted(EXTS)]   # a pathspec's * spans folders too (no :(glob))
    if a.baseline_from:
        rows = []
        for sha in git("rev-list", "--no-merges", "--reverse", f"{a.baseline_from}..HEAD").stdout.split():
            for path, no, why, text in findings(git("-c", "core.quotePath=false", "diff", "-U0", "--no-color", "--no-ext-diff", f"{sha}~1", sha, "--", *specs).stdout):
                rows.append({"path": path, "code": code_hash(text), "commit": sha[:10], "why": why})
        here = lambda p: (ROOT / p).read_text(encoding="utf-8", errors="replace") if (ROOT / p).is_file() else None
        rows = [r for r in rows if code_hash_in(r, here)]   # only the lines still in the tree
        BASELINE.write_text(json.dumps({"lines": rows}, indent=1) + "\n", encoding="utf-8", newline="\n")
        print(f"check_c_density: {len(rows)} packed line(s) from {a.baseline_from}..HEAD written to {BASELINE.name}")
        return 0
    ref = a.base or os.environ.get("PN_BASE_REF") or "@{upstream}"
    r = git("merge-base", "HEAD", ref)   # where this branch left the ref: what the branch itself changed, not what the ref gained since
    if r.returncode:
        print(f"check_c_density: no base ({ref!r} not found; give --base, PN_BASE_REF or an upstream of this branch): nothing compared"); return 0
    base = r.stdout.strip()
    r = git("-c", "core.quotePath=false", "diff", "-U0", "--no-color", "--no-ext-diff", base, "--", *specs)
    if r.returncode:
        print("check_c_density: git diff failed: " + r.stderr.strip()[-500:], file=sys.stderr); return 1
    rows = json.loads(BASELINE.read_text(encoding="utf-8"))["lines"] if BASELINE.is_file() else []
    known = {(x["path"], x["code"]) for x in rows}
    bad = [f"{path}:{no}: {why}" for path, no, why, text in findings(r.stdout) if (path, code_hash(text)) not in known]
    bad += baseline_problems(rows, lambda p: (ROOT / p).read_text(encoding="utf-8", errors="replace") if (ROOT / p).is_file() else None)
    for b in bad: print("check_c_density: " + b, file=sys.stderr)
    if bad:
        print("check_c_density: FAILED - C code packed into existing lines to stay under the line ratchet; new logic goes to Rust, C calls it"
              " (peanuts-docs/development/core/ci-and-governance.md)", file=sys.stderr)
        return 1
    print(f"check_c_density: ok (C lines changed since {base[:10]} hold no more statements than before)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
