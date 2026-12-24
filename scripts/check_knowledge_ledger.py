#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Knowledge ledger: no driver fix is lost when a C file or function is deleted.

One TSV per C source in peanuts-docs/development/core/ledger/, one row per issue reference,
PEANUTS note or driver-naming comment.

  check_knowledge_ledger.py                    check every ledger against the tree
  check_knowledge_ledger.py --base REF         also: no row open at REF was removed
  check_knowledge_ledger.py --update [NAME...] write/refresh ledgers (default: all existing)
      --all: also every source with notes; --dry-run: write nothing
"""

from __future__ import annotations

import argparse
import bisect
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LEDGER_DIR = "peanuts-docs/development/core/ledger"
SOURCE_DIRS = ("engine/gfx/vk_android", "engine/gfx/nvn", "engine/gfx/tex")
SOURCE_EXTS = {".c", ".h", ".inc", ".S", ".comp", ".vert", ".frag", ".geom", ".glsl"}
COLUMNS = ("line", "ref", "note", "disposition", "proof", "phase", "function")
DISPOSITIONS = {"test", "corpus", "quirk", "obsolete", "open"}

TOKEN = re.compile(r"""//(?:\\\n|[^\n])*|/\*.*?(?:\*/|\Z)|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'""", re.S)
PREPROC = re.compile(r"^[ \t]*#(?:\\\n|[^\n])*", re.M)
REF = re.compile(r"https?://[^\s)]*?/(?:issues|pull)/\d+|(?:[\w.-]+/)?[\w.-]*#\d+\b|\b(?:[Ii]ssue|PR) \d+\b")
CONDITIONAL = re.compile(r"^[ \t]*#[ \t]*(if|ifdef|ifndef|elif|else|endif)\b", re.M)
MARKER = re.compile(r"PEANUTS(?!\s+end\b)")
DRIVER = re.compile(r"(?<![A-Za-z])(?:Turnip|Qualcomm|Adreno|Mali|PanVK|MoltenVK|Xclipse|PowerVR|Freedreno|qcom)(?![A-Za-z])", re.I)


def blank(text: str) -> str:
    return re.sub(r"[^\n]", " ", text)


def parse(text: str) -> tuple[list[tuple[int, int, str, bool]], str]:
    """Comments as (start, end, body, on its own line) and the text with comments and strings blanked."""
    text = text.replace("\r\n", "\n")
    comments: list[tuple[int, int, str, bool]] = []
    code, last, prev_line = [], 0, False
    for m in TOKEN.finditer(text):
        tok = m.group()
        code.append(text[last:m.start()])
        code.append(blank(tok))
        last = m.end()
        if tok[0] != "/":
            continue
        own = not text[text.rfind("\n", 0, m.start()) + 1:m.start()].strip()
        line_comment = tok[1] == "/"
        body = tok[2:] if line_comment else re.sub(r"\n\s*\*(?!/)", "\n", tok[2:].removesuffix("*/"))
        # consecutive own-line // comments are one explanation
        if own and line_comment and prev_line and text[comments[-1][1]:m.start()].strip(" \t") == "\n":
            start, _, before, _ = comments.pop()
            comments.append((start, m.end(), before + "\n" + body, True))
        else:
            comments.append((m.start(), m.end(), body, own))
        prev_line = own and line_comment
    code.append(text[last:])
    return comments, "".join(code)


def functions(bare: str, text: str) -> list[tuple[str, int, int]]:
    """(name, header start, closing brace) of every function body at file scope.

    Each branch of a preprocessor conditional starts from the braces open at its #if, and the
    first branch's braces count after #endif. A body made by an UPPER_CASE macro is named
    after the macro and its first argument.
    """
    code = PREPROC.sub(lambda m: blank(m.group()), bare)
    events = [(m.start(), m.end(), m.group()) for m in re.finditer(r"[{};]", code)]
    events += [(m.start(), m.end(), m.group(1)) for m in CONDITIONAL.finditer(bare)]
    found: list[tuple[str, int, int]] = []
    depth, head, name, start = 0, 0, "", 0
    stack: list[list] = []
    for pos, end, c in sorted(events):
        if c in ("if", "ifdef", "ifndef"):
            stack.append([(depth, head, name, start), None])
        elif c in ("elif", "else"):
            if stack:
                stack[-1][1] = stack[-1][1] or (depth, head, name, start)
                depth, head, name, start = stack[-1][0]
        elif c == "endif":
            first = stack.pop()[1] if stack else None
            if first:
                depth, head, name, start = first
        elif c == "{":
            if depth == 0:
                header = re.sub(r"__attribute__\s*\(\(.*?\)\)", lambda m: blank(m.group()), code[head:pos], flags=re.S)
                header = header.rstrip()
                if header.strip() == "extern":  # extern "C" { is not a body
                    head = end
                    continue
                name = ""
                if header.endswith(")"):
                    level = 0
                    for i in range(len(header) - 1, -1, -1):
                        level += {")": 1, "(": -1}.get(header[i], 0)
                        if level == 0:
                            w = re.search(r"([A-Za-z_]\w*)\s*$", header[:i])
                            name = w.group(1) if w else ""
                            # an #else stub must not span the whole #if branch before it
                            start = max([head] + [d.end() for d in CONDITIONAL.finditer(bare, head, head + i)])
                            if re.fullmatch(r"[A-Z][A-Z0-9_]+", name):
                                first_arg = re.split(r"[,)]", text[head + i + 1 : head + len(header)])[0]
                                name = f"{name}({first_arg.strip().strip(chr(34))})"
                            break
            depth += 1
        elif c == "}":
            depth = max(depth - 1, 0)
            if depth == 0:
                if name:
                    found.append((name, start, end))
                    name = ""
                head = end
        elif depth == 0:
            head = end
    return found


def listed_notes(rows: list[dict[str, str]]) -> set[str]:
    """Comments without a marker that the ledger lists by hand (ref `note`)."""
    return {r["note"] for r in rows if r["ref"] == "note"}


def extract(text: str, listed: set[str] = frozenset()) -> tuple[list[dict[str, str]], set[str]]:
    """Ledger rows of one source file, and the names of the functions it defines."""
    text = text.replace("\r\n", "\n")
    comments, bare = parse(text)
    funcs = functions(bare, text)
    code = PREPROC.sub(lambda m: blank(m.group()), bare)
    newlines = [i for i, c in enumerate(text) if c == "\n"]
    rows: list[dict[str, str]] = []
    for start, end, body, own in comments:
        note = " ".join(body.split())
        refs = list(dict.fromkeys(REF.findall(note)))
        if not refs:
            refs = ["PEANUTS"] if MARKER.search(note) else ["driver"] if DRIVER.search(note) else []
        if not refs and note in listed:
            refs = ["note"]
        if not refs:
            continue
        func = next((n for n, a, b in funcs if a <= start < b and code[a:start].strip()), "")
        if not func and own:  # a comment above a function belongs to it
            func = next((n for n, a, b in funcs if b > end and not code[end:max(a, end)].strip()), "")
        line = str(bisect.bisect_left(newlines, start) + 1)
        rows += [dict(zip(COLUMNS, (line, r, note, "open", "", "", func))) for r in refs]
    return rows, {n for n, _, _ in funcs}


def read_ledger(text: str) -> list[dict[str, str]]:
    lines = text.replace("\r\n", "\n").split("\n")
    return [dict(zip(COLUMNS, (ln.split("\t") + [""] * len(COLUMNS))[: len(COLUMNS)])) for ln in lines[1:] if ln]


def write_ledger(path: Path, rows: list[dict[str, str]]) -> None:
    lines = ["\t".join(COLUMNS)] + ["\t".join(r[c] for c in COLUMNS) for r in rows]
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")


def key(row: dict[str, str]) -> tuple[str, str]:
    return row["ref"], row["note"]


def place(row: dict[str, str]) -> tuple[str, str, str]:
    return (*key(row), row["function"])


def is_open(row: dict[str, str]) -> bool:
    """A row is closed only with a known disposition and a proof."""
    return row["disposition"] not in DISPOSITIONS - {"open"} or not row["proof"].strip()


def sources(root: Path) -> dict[str, Path]:
    out: dict[str, Path] = {}
    for d in SOURCE_DIRS:
        for p in sorted((root / d).rglob("*")):
            if p.is_file() and p.suffix in SOURCE_EXTS:
                if p.name in out:
                    raise SystemExit(f"two sources named {p.name}: {out[p.name]} and {p}")
                out[p.name] = p
    return out


def read(path: Path) -> str:
    return path.read_text(encoding="utf-8", errors="replace")


def update(root: Path, names: list[str], phase: str, every: bool = False, dry_run: bool = False) -> int:
    src = sources(root)
    ledgers = root / LEDGER_DIR
    names = [Path(n).name for n in names] or [p.stem for p in sorted(ledgers.glob("*.tsv"))]
    if every:  # every source with notes, and every ledger there already is
        names = sorted({*names, *(n for n, p in src.items() if extract(read(p))[0])})
    status = 0
    for name in names:
        path = ledgers / f"{name}.tsv"
        if name not in src:
            print(f"{name}: source not found, ledger left as it is", file=sys.stderr)
            status = 1
            continue
        old = read_ledger(read(path)) if path.exists() else []
        new, funcs = extract(read(src[name]), listed_notes(old))
        matched: dict[int, dict[str, str]] = {}
        old.sort(key=is_open)  # equal notes cannot be told apart: closed rows match first, an open one is reported gone
        for same_function in (True, False):
            for i, row in enumerate(new):
                if i in matched:
                    continue
                for o in old:
                    if key(o) == key(row) and (not same_function or o["function"] == row["function"]):
                        matched[i] = o
                        old.remove(o)
                        break
        for i, row in enumerate(new):
            if i in matched:
                row.update({c: matched[i][c] for c in ("disposition", "proof", "phase")})
                # an open row stays with its deleted function, not with the next one
                if is_open(matched[i]) and matched[i]["function"] not in funcs | {""}:
                    row["function"] = matched[i]["function"]
            else:
                row["phase"] = phase
        # rows are never dropped: a vanished comment stays on record
        for o in old:
            o["line"] = "-"
            print(f"{name}: comment gone ({o['disposition']}): {o['ref']} {o['note'][:100]}")
        if not dry_run:
            write_ledger(path, new + old)
        print(f"{name}: {len(new)} row(s) in the source, {len(old)} kept without a comment")
    return status


def git(root: Path, *args: str) -> str:
    return subprocess.run(
        ["git", *args], cwd=root, check=True, capture_output=True, encoding="utf-8", errors="replace"
    ).stdout


def texts_at(root: Path, rev: str, paths: list[str]) -> dict[str, str]:
    """The files at rev from one git: a process per file took most of the time of a check."""
    out = subprocess.run(["git", "cat-file", "--batch"], cwd=root, check=True, capture_output=True,
                         input="".join(f"{rev}:{p}\n" for p in paths).encode()).stdout
    texts, at = {}, 0
    for p in paths:
        end = out.index(b"\n", at)
        size = int(out[at:end].split()[-1])   # "<oid> blob <size>"; "<name> missing" raises, the callers name files that git listed
        texts[p] = out[end + 1 : end + 1 + size].decode("utf-8", "replace").replace("\r\n", "\n")
        at = end + size + 2
    return texts


def check(root: Path, base: str | None = None) -> list[str]:
    problems: list[str] = []
    src = sources(root)
    ledgers = {p.stem: read_ledger(read(p)) for p in sorted((root / LEDGER_DIR).glob("*.tsv"))}
    for name, rows in ledgers.items():
        bad = [r for r in rows if r["disposition"] not in DISPOSITIONS]
        problems += [f"{name}: unknown disposition {r['disposition']!r} (line {r['line']})" for r in bad]
        opened = [r for r in rows if is_open(r)]
        if name not in src:
            if opened:
                problems.append(f"{name}: file deleted or moved with {len(opened)} open row(s)")
            continue
        found, funcs = extract(read(src[name]), listed_notes(rows))
        # every listed comment of a place must still be there while one of them is open:
        # equal notes cannot be told apart, so a closed twin never stands in for an open one
        have = Counter(map(place, found))
        listed = Counter(place(r) for r in rows if r["line"] != "-")
        for k in dict.fromkeys(map(place, opened)):
            if have[k] < listed[k] or any(place(r) == k and r["line"] == "-" for r in opened):
                problems.append(f"{name}: comment of an open row is gone: {k[0]} {k[1][:100]}")
        for func in sorted({r["function"] for r in opened if r["function"]} - funcs):
            problems.append(f"{name}: function {func}() is gone but has open rows")
        unlisted = Counter(map(key, found)) - Counter(map(key, rows))
        if unlisted:
            problems.append(
                f"{name}: {sum(unlisted.values())} note(s) not in the ledger; "
                f"run scripts/check_knowledge_ledger.py --update {name}"
            )
    if base:
        problems += check_base(root, base, ledgers, src)
    return problems


def check_base(root: Path, base: str, ledgers: dict, src: dict[str, Path]) -> list[str]:
    problems: list[str] = []
    listed = [p for p in git(root, "ls-tree", "-r", "--name-only", base, "--", LEDGER_DIR).splitlines() if p.endswith(".tsv")]
    for rel, text in texts_at(root, base, listed).items():
        name = Path(rel).stem
        before = read_ledger(text)
        opened = [r for r in before if is_open(r)]
        now = ledgers.get(name, [])
        # all rows of a note that had an open one, so a closed twin cannot hide a removed row
        keys = set(map(key, opened))
        lost = Counter(k for k in map(key, before) if k in keys) - Counter(map(key, now))
        # a closed twin's note may be told apart afterwards while every open row of it stays
        still_open, was_open = Counter(key(r) for r in now if is_open(r)), Counter(map(key, opened))
        lost = Counter({k: n for k, n in lost.items() if still_open[k] < was_open[k]})
        if lost:
            problems.append(f"{name}: {sum(lost.values())} row(s) open at {base} were removed or rewritten")
        if name not in src:
            continue
        funcs = extract(read(src[name]))[1]
        gone = [r for r in opened if r["function"] not in funcs | {""}]
        closed = Counter(key(r) for r in now if not is_open(r)) - Counter(key(r) for r in before if not is_open(r))
        undisposed = Counter(map(key, gone)) - closed
        if undisposed:
            names = sorted({r["function"] for r in gone if key(r) in undisposed})
            problems.append(f"{name}: function(s) with rows open at {base} are gone: {', '.join(names)}")
    # a deleted source takes notes along only if the ledger lists every one of them
    for rel in git(root, "diff", "--no-renames", "--name-only", "--diff-filter=D", base, "--", *SOURCE_DIRS).splitlines():
        name = Path(rel).name
        if Path(rel).suffix in SOURCE_EXTS:
            found = extract(git(root, "show", f"{base}:{rel}"), listed_notes(ledgers.get(name, [])))[0]
            unlisted = Counter(map(key, found)) - Counter(map(key, ledgers.get(name, [])))
            if unlisted:
                problems.append(f"{rel}: deleted or moved with {sum(unlisted.values())} note(s) not in a ledger")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("names", nargs="*", help="source file names for --update")
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--update", action="store_true")
    parser.add_argument("--all", action="store_true", help="--update every source with notes")
    parser.add_argument("--dry-run", action="store_true", help="--update prints the counts and writes nothing")
    parser.add_argument("--phase", default="", help="phase column of new rows")
    parser.add_argument("--base", help="git ref to compare ledgers and deletions against")
    args = parser.parse_args()
    if args.update:
        return update(args.root, args.names, args.phase, args.all, args.dry_run)
    problems = check(args.root, args.base)
    if problems:
        print("check_knowledge_ledger: FAILED", file=sys.stderr)
        for p in problems:
            print(f"  {p}", file=sys.stderr)
        return 1
    print("check_knowledge_ledger: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
