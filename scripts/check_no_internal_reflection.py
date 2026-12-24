#!/usr/bin/env python3
# Peanuts Native — Internal Reflection CI Guardrail
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Enforce the rule: no internal Class.forName(...) reflection in Java sources.

Scans app/src/main/java and app/src/ondevice/java for Class.forName(...) calls
targeting internal dev.peanuts.* or dev.nxnative.* classes (including multiline
formatting, concatenated literals, and indirect String constants/variables),
while ignoring Java comments/javadoc and allowing external Android/Java framework
reflection (android.*, dalvik.*, java.*, javax.*, androidx.*).
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_ROOTS = ("app/src/main/java", "app/src/ondevice/java")
INTERNAL_PREFIXES = ("dev.peanuts.", "dev.nxnative.")
EXTERNAL_PREFIXES = ("android.", "androidx.", "dalvik.", "java.", "javax.")

_FORNAME_RE = re.compile(r"\bClass\s*\.\s*forName\s*\(")
_STRING_LIT_RE = re.compile(r'"((?:\\.|[^"\\])*)"')
_CONCAT_LITS_RE = re.compile(r'"((?:\\.|[^"\\])*)"\s*\+\s*"((?:\\.|[^"\\])*)"')
_CONST_DECL_RE = re.compile(
    r'\bString\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*((?:"(?:\\.|[^"\\])*"\s*\+\s*)*"(?:\\.|[^"\\])*")\s*[;,]'
)


def strip_comments_keep_lines(src: str) -> str:
    """Replace // and /* */ comments with spaces while keeping newlines and string/char literals."""
    out: list[str] = []
    i = 0
    n = len(src)
    while i < n:
        ch = src[i]
        nxt = src[i + 1] if i + 1 < n else ""
        if ch == '"' or ch == "'":
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                c = src[i]
                out.append(c)
                i += 1
                if c == "\\" and i < n:
                    out.append(src[i])
                    i += 1
                elif c == quote:
                    break
        elif ch == "/" and nxt == "/":
            out.append("  ")
            i += 2
            while i < n and src[i] != "\n":
                out.append(" ")
                i += 1
        elif ch == "/" and nxt == "*":
            out.append("  ")
            i += 2
            while i < n:
                if src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    out.append("  ")
                    i += 2
                    break
                out.append("\n" if src[i] == "\n" else " ")
                i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def strip_strings_and_comments(src: str) -> str:
    """Replace comments and string/char literal bodies so regexes only see code tokens."""
    stripped = strip_comments_keep_lines(src)
    out: list[str] = []
    i = 0
    n = len(stripped)
    while i < n:
        ch = stripped[i]
        if ch == '"' or ch == "'":
            quote = ch
            out.append(ch)
            i += 1
            while i < n:
                c = stripped[i]
                if c == "\\" and i + 1 < n:
                    out.append("  ")
                    i += 2
                elif c == quote:
                    out.append(quote)
                    i += 1
                    break
                else:
                    out.append("\n" if c == "\n" else " ")
                    i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def _fold_string_concats(text: str) -> str:
    prev = None
    cur = text
    while cur != prev:
        prev = cur
        cur = _CONCAT_LITS_RE.sub(lambda m: f'"{m.group(1)}{m.group(2)}"', cur)
    return cur


def _extract_string_constants(code: str) -> dict[str, str]:
    folded = _fold_string_concats(code)
    consts: dict[str, str] = {}
    for m in _CONST_DECL_RE.finditer(folded):
        lits = _STRING_LIT_RE.findall(m.group(2))
        if lits:
            consts[m.group(1)] = "".join(lits)
    return consts


def _first_arg_expr(code: str, open_paren_idx: int) -> str:
    depth = 1
    i = open_paren_idx + 1
    n = len(code)
    start = i
    while i < n and depth > 0:
        c = code[i]
        if c == '"' or c == "'":
            quote = c
            i += 1
            while i < n:
                ch = code[i]
                i += 1
                if ch == "\\" and i < n:
                    i += 1
                elif ch == quote:
                    break
        elif c == "(":
            depth += 1
            i += 1
        elif c == ")":
            depth -= 1
            if depth == 0:
                return code[start:i]
            i += 1
        elif c == "," and depth == 1:
            return code[start:i]
        else:
            i += 1
    return code[start:]


def _resolve_arg(expr: str, consts: dict[str, str]) -> str:
    folded = _fold_string_concats(expr.strip())
    # Substitute simple String constants in additive expressions (e.g. PKG + "Pack")
    def repl_ident(m: re.Match[str]) -> str:
        name = m.group(0)
        if name in consts:
            return f'"{consts[name]}"'
        return name

    # Replace identifiers only outside quotes
    out: list[str] = []
    i = 0
    n = len(folded)
    while i < n:
        c = folded[i]
        if c == '"':
            j = i + 1
            while j < n:
                if folded[j] == "\\" and j + 1 < n:
                    j += 2
                elif folded[j] == '"':
                    j += 1
                    break
                else:
                    j += 1
            out.append(folded[i:j])
            i = j
        elif c.isalpha() or c == "_":
            j = i + 1
            while j < n and (folded[j].isalnum() or folded[j] == "_"):
                j += 1
            ident = folded[i:j]
            out.append(f'"{consts[ident]}"' if ident in consts else ident)
            i = j
        else:
            out.append(c)
            i += 1
    return _fold_string_concats("".join(out))


def find_violations(repo_root: Path, roots: tuple[str, ...] = DEFAULT_ROOTS) -> tuple[list[tuple[str, int, str]], int]:
    violations: list[tuple[str, int, str]] = []
    files_scanned = 0
    for rel_root in roots:
        base = repo_root / rel_root
        if not base.exists():
            continue
        for path in sorted(base.rglob("*.java")):
            if not path.is_file():
                continue
            files_scanned += 1
            raw = path.read_text(encoding="utf-8")
            if "forName" not in raw:   # stripping only blanks characters, so the call cannot appear later
                continue
            stripped = strip_comments_keep_lines(raw)
            code_only = strip_strings_and_comments(raw)
            folded_file = _fold_string_concats(stripped)
            file_has_internal = any(p in folded_file for p in INTERNAL_PREFIXES)
            consts = _extract_string_constants(stripped)

            for m in _FORNAME_RE.finditer(code_only):
                line_no = code_only.count("\n", 0, m.start()) + 1
                arg_expr = _first_arg_expr(stripped, m.end() - 1)
                resolved = _resolve_arg(arg_expr, consts)
                lits = _STRING_LIT_RE.findall(resolved)
                joined = "".join(lits)

                is_internal = any(p in joined for p in INTERNAL_PREFIXES)
                is_pure_external = (
                    re.fullmatch(r'\s*"(?:\\.|[^"\\])*"\s*', resolved) is not None
                    and any(joined.startswith(p) for p in EXTERNAL_PREFIXES)
                )
                if is_internal or (not is_pure_external and file_has_internal):
                    snippet = " ".join(arg_expr.strip().split())
                    if len(snippet) > 80:
                        snippet = snippet[:77] + "..."
                    rel = path.relative_to(repo_root).as_posix()
                    violations.append((rel, line_no, f"Class.forName({snippet})"))
    return violations, files_scanned


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Verify no internal Class.forName(...) reflection remains in Java sources."
    )
    parser.add_argument("--root", type=Path, default=ROOT, help="Repository root to scan")
    args = parser.parse_args()

    violations, files_scanned = find_violations(args.root, DEFAULT_ROOTS)
    if violations:
        print(
            "check_no_internal_reflection: FAILED — internal Class.forName(...) reflection is forbidden.\n"
            "Call public classes/methods directly (or use an explicit callback interface) instead of reflecting on dev.peanuts.* / dev.nxnative.*:",
            file=sys.stderr,
        )
        for rel, line_no, snippet in violations:
            print(f"  {rel}:{line_no}: {snippet}", file=sys.stderr)
        return 1

    print(f"check_no_internal_reflection: ok ({files_scanned} Java file(s) scanned, 0 internal Class.forName calls)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
