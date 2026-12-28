#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Function ledger: no behaviour leaves the C silently.

When a change removes from a C source under the line ratchet a function that no other C source takes over, or a conditional
branch that names a GPU driver or reads a switch, it adds a row to peanuts-docs/development/core/functions/<source path>.tsv:
where the behaviour went (the Rust function and the test that keeps it) or why it is gone (dead by call analysis, replaced by X).

  check_function_ledger.py                     check every row (moved: its Rust function and test exist; gone: a reason)
  check_function_ledger.py --base REV          also: everything removed since REV has its row, no row went, none was reopened
  check_function_ledger.py --update --base REV write the rows that are missing, open, with the commit that removed each
"""

from __future__ import annotations

import argparse
import atexit
import functools
import json
import os
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path
from typing import Callable

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from check_knowledge_ledger import DRIVER, blank, functions, parse  # noqa: E402
from check_no_new_c_subsystems import ABI_HEADER_RE, GENERATED_MARKER  # noqa: E402

LEDGER_DIR = "peanuts-docs/development/core/functions"
COLUMNS = ("kind", "name", "function", "commit", "fate", "where", "test", "why")
EXTS = {".c", ".cc", ".cxx", ".cpp", ".h", ".hh", ".hpp", ".hxx", ".inc"}
# `<first> <last>`: rows for removals in first..last were written afterwards and may stay open until their owners fill them.
# A change that adds an open row must also change this file (CODEOWNERS: the maintainers)
BACKFILL = "BACKFILL"

# a driver test, or a switch read: these branches are decisions that must not get lost
SWITCH = re.compile(r"\bgetenv\b|\bpn_env_get\w*|\b\w+_CFG_GET\b|\b\w*LIVE_\w+|\bDM_[A-Z0-9_]+|\bhal->|\bvka_hal_\w+|\bdriver_id\b|\bvendor_id\b")
OPENER = re.compile(r"\b(?:else\s+)?if\s*\(|\bcase\b[^:;]*:(?!:)|^[ \t]*#[ \t]*(?:if|ifdef|ifndef|elif)\b(?:\\\n|[^\n])*", re.M)
NAMESPACE = re.compile(r"\bnamespace\b[\w:\s]*\{")   # extern "C" { functions() already sees through


def roots() -> list[str]:
    return json.loads((ROOT / "scripts" / "c_subsystem_baseline.json").read_text(encoding="utf-8"))["roots"]


def git(*args: str) -> str:
    return subprocess.run(["git", "-c", "core.quotePath=false", *args], cwd=ROOT, capture_output=True, text=True, encoding="utf-8",
                          errors="replace", check=True).stdout


def is_c(path: str) -> bool:
    return Path(path).suffix.lower() in EXTS and any(path.startswith(r + "/") for r in roots())


@functools.cache
def objects(root: Path) -> subprocess.Popen:
    """one git for all files at a revision: about a thousand are asked for"""
    g = subprocess.Popen(["git", "cat-file", "--batch"], cwd=root, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    atexit.register(g.communicate)
    return g


def text_at(rev: str | None, path: str) -> str | None:
    """the file at rev, or in the working tree for None; None if it is not there"""
    if rev is None:
        p = ROOT / path
        return p.read_text(encoding="utf-8", errors="replace") if p.is_file() else None
    g = objects(ROOT)
    g.stdin.write(f"{rev}:{path}\n".encode())
    g.stdin.flush()
    head = g.stdout.readline().split()
    if head[-1] == b"missing":
        return None
    return g.stdout.read(int(head[-1]) + 1)[:-1].decode("utf-8", "replace")


def c_text(rev: str | None, path: str) -> str | None:
    """a C source's text, None for a header cbindgen generates from Rust (outside the ratchet, as in check_no_new_c_subsystems)"""
    text = text_at(rev, path)
    if text is not None and ABI_HEADER_RE.fullmatch(path) and any(GENERATED_MARKER in line for line in text.splitlines()[:10]):
        return None
    return text


def key(cond: str) -> str:
    """what makes two conditions the same: no whitespace, no leading else"""
    return re.sub(r"\s+", "", re.sub(r"^\s*else\s+", "", cond))


def condition(code: str, bare: str, m: re.Match) -> str:
    """the opener with its condition; the parentheses are counted on bare, where strings cannot hold one"""
    tok = m.group()
    if tok.lstrip().startswith("#") or tok.startswith("case"):
        return re.sub(r"\s+", " ", tok.replace("\\\n", " ")).strip()
    depth, i = 1, m.end()
    while i < len(bare) and depth:
        depth += {"(": 1, ")": -1}.get(bare[i], 0)
        i += 1
    return re.sub(r"\s+", " ", code[m.start():i]).strip()


def flat(bare: str) -> str:
    """namespace and extern "C" braces blanked, so the functions inside them are at file scope for functions()"""
    out = list(bare)
    for m in NAMESPACE.finditer(bare):
        out[m.end() - 1] = " "
        depth = 1
        for i in range(m.end(), len(bare)):
            depth += {"{": 1, "}": -1}.get(bare[i], 0)
            if depth == 0:
                out[i] = " "
                break
    return "".join(out)


def items(text: str) -> tuple[set[str], Counter, dict[tuple[str, str], str]]:
    """a source's functions; its driver or switch branches counted by (key(), function); and per such pair the condition"""
    text = text.replace("\r\n", "\n")
    comments, bare = parse(text)
    code = list(text)   # comments gone, strings kept: a switch name or driver name in a string literal counts
    for a, b, _, _ in comments:
        code[a:b] = blank(text[a:b])
    code = "".join(code)
    fns = functions(flat(bare), text)
    count: Counter = Counter()
    shown: dict[tuple[str, str], str] = {}
    for m in OPENER.finditer(code):
        if bare[m.start()] != code[m.start()]:   # the opener itself sits in a string literal
            continue
        cond = condition(code, bare, m)
        if SWITCH.search(cond) or DRIVER.search(cond):
            at = (key(cond), next((n for n, a, b in fns if a <= m.start() < b), ""))
            count[at] += 1
            shown.setdefault(at, cond)
    return {n for n, _, _ in fns}, count, shown


def removals(old: dict[str, str | None], new: dict[str, str | None],
             definers: Callable[[str, bool], set[str]]) -> dict[str, list[tuple[str, str, str]]]:
    """per changed C source (old and new text, None if absent): its removed (kind, name, function).

    A function counts as moved, not removed, when a C source that did not define it before defines it now (definers(name, now)).
    A branch counts as removed, under the function it left, when its condition is in fewer places across the changed sources
    than before (moved to another function or another changed source is not removed)."""
    parsed = {p: (items(old[p] or ""), items(new[p] or "")) for p in old}
    total: Counter = Counter()
    for (_, c0, _), (_, c1, _) in parsed.values():
        for (k, _), n in c0.items():
            total[k] += n
        for (k, _), n in c1.items():
            total[k] -= n
    out: dict[str, list[tuple[str, str, str]]] = {}
    for path, ((f0, c0, s0), (f1, c1, _)) in sorted(parsed.items()):
        rows = [("function", n, "") for n in sorted(f0 - f1) if not (definers(n, True) - definers(n, False) - {path})]
        for k, fn in sorted(c0):
            if c0[(k, fn)] > c1[(k, fn)] and total[k] > 0:
                total[k] -= min(total[k], c0[(k, fn)] - c1[(k, fn)])
                rows.append(("branch", s0[(k, fn)], fn))
        if rows:
            out[path] = rows
    return out


def git_definers(rev: str | None) -> Callable[[str], set[str]]:
    cache: dict[str, set[str]] = {}
    defined: dict[str, set[str]] = {}   # per source: many names are found in the same few

    def defines(path: str) -> set[str]:
        if path not in defined:
            defined[path] = items(c_text(rev, path) or "")[0]
        return defined[path]

    def find(name: str) -> set[str]:
        if name not in cache:
            word = re.sub(r"\(.*", "", name)
            r = subprocess.run(["git", "-c", "core.quotePath=false", "grep", "-l", "-w", "-F", word, *([rev] if rev else []), "--",
                                *roots()], cwd=ROOT, capture_output=True, text=True, encoding="utf-8", errors="replace")
            paths = [h.split(":", 1)[1] if rev else h for h in r.stdout.splitlines()]
            cache[name] = {p for p in paths if is_c(p) and name in defines(p)}
        return cache[name]
    return find


def diff_removals(old_rev: str, new_rev: str | None) -> dict[str, list[tuple[str, str, str]]]:
    args = ["diff", "--name-only", "-z", "--no-renames", old_rev] + ([new_rev] if new_rev else []) + ["--"]
    changed = [p for p in git(*args).split("\0") if p and is_c(p)]
    old_defs, new_defs = git_definers(old_rev), git_definers(new_rev)
    return removals({p: c_text(old_rev, p) for p in changed}, {p: c_text(new_rev, p) for p in changed},
                    lambda n, now: new_defs(n) if now else old_defs(n))


def ledger_path(src: str) -> Path:
    return ROOT / LEDGER_DIR / f"{src}.tsv"


def rows_of(text: str | None) -> list[dict[str, str]]:
    return [dict(zip(COLUMNS, (line.split("\t") + [""] * len(COLUMNS))[: len(COLUMNS)])) for line in (text or "").splitlines()[1:]
            if line.strip()]


def write_rows(path: Path, rows: list[dict[str, str]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    body = "\n".join("\t".join(r[c] for c in COLUMNS) for r in rows)
    path.write_text("\t".join(COLUMNS) + "\n" + body + ("\n" if rows else ""), encoding="utf-8", newline="\n")


def ident(r: dict[str, str]) -> tuple[str, str, str]:
    return r["kind"], key(r["name"]) if r["kind"] == "branch" else r["name"], r["function"]


@functools.cache
def without_comments(src: str) -> str:   # many rows name the same few files
    return parse(src)[1]


@functools.cache
def native_main(text: str) -> bool:
    return any(fn == "main" for fn, _, _ in functions(flat(without_comments(text)), text))


def target_ok(ref: str, kind: str) -> str | None:
    """None if `path::name` names a Rust fn under crates/ (kind fn), or a test: a Rust test, Python method or native test executable"""
    if "::" not in ref:
        return f"{ref!r} is not <path>::<name>"
    path, name = ref.rsplit("::", 1)
    p = ROOT / path
    if not p.is_file():
        return f"{path} does not exist"
    if kind == "fn" and not (path.startswith("crates/") and p.suffix == ".rs"):
        return f"{path}: the behaviour goes to Rust under crates/"
    if kind == "test" and p.suffix in (".c", ".cpp"):
        if (name != "main" or not p.resolve().is_relative_to(ROOT)
                or not {"test", "tests"}.intersection(p.resolve().relative_to(ROOT).parts)
                or not (p.stem.startswith("t_") or p.stem.endswith("_test"))):
            return f"{ref}: expected the main function of a native test"
        text = p.read_text(encoding="utf-8", errors="replace")
        return None if native_main(text) else f"{path} has no main"
    if kind == "test" and p.suffix not in (".rs", ".py"):
        return f"{path}: expected a Rust, Python or native test"
    src = p.read_text(encoding="utf-8", errors="replace")
    leaf = name.split(".")[-1]
    if p.suffix == ".rs":
        src = without_comments(src)   # not a name in a comment
        pat = (r"#\[(?:\w+::)*test\][^{;]*?" if kind == "test" else "") + rf"\bfn\s+{re.escape(leaf)}\b"
    else:
        pat = rf"\bdef\s+{re.escape(leaf)}\b"
    return None if re.search(pat, src, re.S) else f"{path} has no {'test ' if kind == 'test' else ''}{leaf}"


def row_problems(src: str, r: dict[str, str], backfill: set[str]) -> list[str]:
    where = f"{LEDGER_DIR}/{src}.tsv: {r['kind']} {r['name'][:60]}"
    fate = r["fate"]
    if fate in ("", "open"):
        ok = len(r["commit"]) >= 7 and any(c.startswith(r["commit"]) for c in backfill)
        return [] if ok else [f"{where}: open (fill fate, where and test, or why)"]
    if fate == "moved":
        return [f"{where}: {p}" for p in (target_ok(r["where"], "fn"), target_ok(r["test"], "test")) if p]
    if fate == "gone":
        return [] if re.match(r"(dead|replaced by)\b", r["why"]) else [f"{where}: gone needs why `dead: ...` or `replaced by ...`"]
    return [f"{where}: fate {fate!r} is none of moved, gone, open"]


def base_problems(base_ledgers: dict[str, list[dict[str, str]]], head_ledgers: dict[str, list[dict[str, str]]],
                  backfill_changed: bool) -> list[str]:
    """against the base: no row went, a filled row stays filled, and a new open row comes only with a change of BACKFILL"""
    out = []
    for src, was in base_ledgers.items():
        now = {ident(r): r for r in head_ledgers.get(src, [])}
        for r in was:
            n = now.get(ident(r))
            if n is None:
                out.append(f"{LEDGER_DIR}/{src}.tsv: {r['kind']} {r['name'][:60]} went; rows change, they do not go")
            elif r["fate"] not in ("", "open") and n["fate"] in ("", "open"):
                out.append(f"{LEDGER_DIR}/{src}.tsv: {r['kind']} {r['name'][:60]} was filled at the base and is open again")
    if not backfill_changed:
        for src, rows in head_ledgers.items():
            had = {ident(r) for r in base_ledgers.get(src, [])}
            out += [f"{LEDGER_DIR}/{src}.tsv: {r['kind']} {r['name'][:60]} is new and open: fill it in this change"
                    for r in rows if r["fate"] in ("", "open") and ident(r) not in had]
    return out


def backfill_commits() -> tuple[set[str], list[str]]:
    cut = ROOT / LEDGER_DIR / BACKFILL
    if not cut.exists():
        return set(), []
    first, last = cut.read_text(encoding="utf-8").split()[:2]
    r = subprocess.run(["git", "rev-list", f"{first}..{last}"], cwd=ROOT, capture_output=True, text=True)
    if r.returncode != 0:
        return set(), [f"{LEDGER_DIR}/{BACKFILL}: {first}..{last} is not in this clone's history"]
    return set(r.stdout.split()), []


def ledgers_at(rev: str | None) -> dict[str, list[dict[str, str]]]:
    if rev is None:
        return {str(p.relative_to(ROOT / LEDGER_DIR)).replace("\\", "/").removesuffix(".tsv"): rows_of(p.read_text(encoding="utf-8"))
                for p in (ROOT / LEDGER_DIR).rglob("*.tsv")}
    names = git("ls-tree", "-r", "-z", "--name-only", rev, "--", LEDGER_DIR).split("\0")
    return {n[len(LEDGER_DIR) + 1:].removesuffix(".tsv"): rows_of(text_at(rev, n)) for n in names if n.endswith(".tsv")}


def check(base: str | None) -> list[str]:
    backfill, problems = backfill_commits()
    head = ledgers_at(None)
    for src, rows in sorted(head.items()):
        for r in rows:
            problems += row_problems(src, r, backfill)
    if base:
        changed = text_at(base, f"{LEDGER_DIR}/{BACKFILL}") != text_at(None, f"{LEDGER_DIR}/{BACKFILL}")
        problems += base_problems(ledgers_at(base), head, changed)
        for src, found in diff_removals(base, None).items():
            have = {ident(r) for r in head.get(src, [])}
            problems += [f"{src}: {k} {n[:70]} was removed without a row in {LEDGER_DIR}/{src}.tsv (--update --base writes it)"
                         for k, n, f in found if ident(dict(kind=k, name=n, function=f)) not in have]
    return problems


def update(base: str) -> int:
    """write a row for every removal since base that has none, with the commit (base..HEAD, one by one) that removed it"""
    net = diff_removals(base, None)
    by: dict[tuple[str, tuple[str, str, str]], str] = {}
    for c in git("rev-list", "--reverse", f"{base}..HEAD").split():
        for src, rows in diff_removals(f"{c}^", c).items():
            for k, n, f in rows:
                by.setdefault((src, ident(dict(kind=k, name=n, function=f))), c[:10])
    added = 0
    for src, rows in net.items():
        have = rows_of(ledger_path(src).read_text(encoding="utf-8")) if ledger_path(src).exists() else []
        keys = {ident(r) for r in have}
        for k, n, f in rows:
            i = ident(dict(kind=k, name=n, function=f))
            if i not in keys:
                have.append(dict(zip(COLUMNS, (k, n, f, by.get((src, i), ""), "open", "", "", ""))))
                added += 1
        write_rows(ledger_path(src), have)
    print(f"check_function_ledger: {added} row(s) written for {len(net)} source(s)")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--base", help="the commit to compare with (default: PN_BASE_REF, else only the rows are checked)")
    ap.add_argument("--update", action="store_true", help="write the missing rows (needs --base)")
    args = ap.parse_args()
    base = args.base or os.environ.get("PN_BASE_REF")
    if base:
        base = git("merge-base", base, "HEAD").strip()
    if args.update:
        if not base:
            ap.error("--update needs --base")
        return update(base)
    problems = check(base)
    for p in problems:
        print(p, file=sys.stderr)
    if problems:
        print(f"check_function_ledger: FAILED ({len(problems)})", file=sys.stderr)
        return 1
    print("check_function_ledger: ok" + ("" if base else " (rows only: no base given)"))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
