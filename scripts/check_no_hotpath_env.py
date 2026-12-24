#!/usr/bin/env python3
"""Lint enforcing the single-config-boundary rule.

Runtime Rust crates (``crates/rt-*`` except ``crates/rt-config``), every C/C++ file under
``DENY_ROOTS`` (deny-by-default) and the files listed in ``MIGRATED_C_FILES`` must read
configuration from ``PnEngineConfig`` / ``PnLiveControls`` / ``pn_env_get`` rather than calling
``getenv()``, ``std::env::var*``, or ``VKA_ENV*``. Exceptions live in ``ALLOWLIST_FILE``
(``<path or glob>`` TAB ``<reason>``, at most ``ALLOWLIST_MAX`` entries); an entry that matches no
file or no remaining hit fails the check.

Usage:
  check_no_hotpath_env.py                  Check the deny roots, listed C files and runtime crates
  check_no_hotpath_env.py --paths A B ...  Check specific files (exempts crates/rt-config/)
  check_no_hotpath_env.py --list-migrated  Print every C/C++ file the rule checks
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]

# Every C/C++ source and header under these roots is checked (deny-by-default). An exception needs an entry
# with a reason in ALLOWLIST_FILE; entries that no longer match a hit fail the check, so the list only shrinks.
DENY_ROOTS: tuple[str, ...] = ("engine/gfx/", "engine/host/")
ALLOWLIST_FILE = "scripts/hotpath_env_allowlist.tsv"
ALLOWLIST_MAX = 20

# Files outside DENY_ROOTS that are checked by name (Peanuts host services, coop, net, profile, mod libraries).
MIGRATED_C_FILES: tuple[str, ...] = (
    "engine/peanuts/coop/coop.h",
    "engine/peanuts/coop/coop_auth.c",
    "engine/peanuts/coop/coop_disc.c",
    "engine/peanuts/coop/coop_int.h",
    "engine/peanuts/coop/coop_ldn.c",
    "engine/peanuts/coop/coop_mpnet.c",
    "engine/peanuts/coop/coop_plat.c",
    "engine/peanuts/coop/coop_vnet.c",
    "engine/peanuts/net/pn_account.c",
    "engine/peanuts/net/pn_friends.c",
    "engine/peanuts/net/pn_mbedtls_config.h",
    "engine/peanuts/net/pn_net.c",
    "engine/peanuts/net/pn_net.h",
    "engine/peanuts/net/pn_nextendo_ca.h",
    "engine/peanuts/net/pn_npns.c",
    "engine/peanuts/net/pn_ssl.c",
    "engine/peanuts/net/pn_trust.c",
    "engine/peanuts/net/pn_trust.h",
    "engine/peanuts/peanuts.c",
    "engine/peanuts/peanuts.h",
    "engine/peanuts/peanuts_amiibo.c",
    "engine/peanuts/peanuts_audiosync.c",
    "engine/peanuts/peanuts_audiosync.h",
    "engine/peanuts/peanuts_audiovoice.c",
    "engine/peanuts/peanuts_cheats.h",
    "engine/peanuts/peanuts_cheats.inc",
    "engine/peanuts/peanuts_frametime.h",
    "engine/peanuts/peanuts_graph.c",
    "engine/peanuts/peanuts_graph.h",
    "engine/peanuts/peanuts_jni.c",
    "engine/peanuts/peanuts_local.c",
    "engine/peanuts/peanuts_local.h",
    "engine/peanuts/peanuts_memory_probe.h",
    "engine/peanuts/peanuts_nsp.c",
    "engine/peanuts/peanuts_nsp.h",
    "engine/peanuts/peanuts_nup.c",
    "engine/peanuts/peanuts_nup.h",
    "engine/peanuts/peanuts_services.c",
    "engine/peanuts/peanuts_services.h",
    "engine/peanuts/peanuts_shaderwatch.c",
    "engine/peanuts/profile/game_profile_generic.h",
    "engine/peanuts/profile/profile_rt.c",
    "engine/peanuts/profile/profile_rt.h",
    "engine/peanuts/profile/vk_prewarm_seed_generic.h",
    "engine/mods/ctgp/ctgp.h",
    "engine/mods/ctgp/mk8_cups.c",
    "engine/mods/ctgp/mk8_hud.c",
    "engine/mods/ctgp/mod_ctgp.c",
    "engine/mods/dbfz/dbfz.h",
    "engine/mods/dbfz/dbfz_aspect.c",
    "engine/mods/dbfz/mod_dbfz.c",
)

ALLOWED_PREFIXES: tuple[str, ...] = ("crates/rt-config/",)
# The VKA_ENV boundary itself: vka.h declares the cached readers and their macros, vka_ctl.c implements them on pn_env_get.
# Only the VKA_ENV kind is exempt there; getenv() stays forbidden.
VKA_ENV_PROVIDER_FILES: frozenset[str] = frozenset({"engine/gfx/vk_android/vka.h", "engine/gfx/vk_android/vka_ctl.c"})
RUST_RUNTIME_DIR_PREFIX = "crates/rt-"
C_SUFFIXES: tuple[str, ...] = (".c", ".cc", ".cpp", ".h", ".hpp", ".inc")
RUST_SUFFIX = ".rs"

FORBIDDEN_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("getenv()", re.compile(r"\b(?:secure_)?getenv\s*\(")),
    (
        "std::env::var",
        re.compile(r"\b(?:std::)?env::(?:var|var_os|vars|vars_os)\b"),
    ),
    (
        "VKA_ENV",
        re.compile(r"\b(?:VKA_ENV(?:F|_OPT|_STR)?|vka_env_(?:slow|opt_slow|str))\s*\("),
    ),
)


@dataclass(frozen=True)
class Violation:
    path: str
    line: int
    kind: str
    snippet: str


# Known limits: backslash-continued string literals, C++ raw strings, and a call split from its "(" across lines are not handled;
# reads that walk environ directly (vka_capture.c's capture metadata, for one) are not detected.
class CodeStripper:
    """Strips C/C++/Rust comments, char literals, and string/raw-string literals while preserving line numbers."""

    def __init__(self, is_rust: bool = False) -> None:
        self.is_rust = is_rust
        self.block_depth = 0
        self.raw_hashes: int | None = None

    def strip_line(self, line: str) -> str:
        if self.raw_hashes is None and self.block_depth == 0 and not ('"' in line or "'" in line or "/" in line):
            return line   # nothing opens here: most lines
        out: list[str] = []
        i = 0
        n = len(line)
        in_str = False
        while i < n:
            if self.raw_hashes is not None:
                if line[i] == '"':
                    end = i + 1 + self.raw_hashes
                    if end <= n and all(line[j] == "#" for j in range(i + 1, end)):
                        self.raw_hashes = None
                        i = end
                        continue
                i += 1
                continue

            if self.block_depth > 0:
                if self.is_rust and line.startswith("/*", i):
                    self.block_depth += 1
                    i += 2
                    continue
                if line.startswith("*/", i):
                    self.block_depth -= 1
                    i += 2
                    continue
                i += 1
                continue

            ch = line[i]
            if in_str:
                if ch == "\\" and i + 1 < n:
                    i += 2
                    continue
                if ch == '"':
                    in_str = False
                i += 1
                continue

            if line.startswith("//", i):
                break
            if line.startswith("/*", i):
                self.block_depth += 1
                i += 2
                continue
            if self.is_rust and ch == "r" and (i == 0 or not (line[i - 1].isalnum() or line[i - 1] == "_")):
                h = 0
                while i + 1 + h < n and line[i + 1 + h] == "#":
                    h += 1
                if i + 1 + h < n and line[i + 1 + h] == '"':
                    self.raw_hashes = h
                    out.append('""')
                    i += 2 + h
                    continue
            if ch == "'":
                if i + 2 < n and line[i + 1] != "\\" and line[i + 2] == "'":
                    out.append("''")
                    i += 3
                    continue
                if i + 1 < n and line[i + 1] == "\\":
                    j = i + 3
                    limit = min(n, i + 16)
                    while j < limit and line[j] != "'":
                        j += 1
                    if j < limit and line[j] == "'":
                        out.append("''")
                        i = j + 1
                        continue
            if ch == '"':
                in_str = True
                out.append('""')
                i += 1
                continue
            out.append(ch)
            i += 1
        return "".join(out)


def to_posix_rel(root: Path, path: Path) -> str:
    try:
        rel = path.resolve().relative_to(root.resolve())
    except ValueError:
        rel = path
    return rel.as_posix()


def is_allowed_path(rel_posix: str) -> bool:
    return any(rel_posix.startswith(prefix) for prefix in ALLOWED_PREFIXES)


def is_checkable_suffix(rel_posix: str) -> bool:
    return rel_posix.endswith(RUST_SUFFIX) or rel_posix.endswith(C_SUFFIXES)


def scan_file(root: Path, rel_posix: str) -> list[Violation]:
    if is_allowed_path(rel_posix) or not is_checkable_suffix(rel_posix):
        return []
    full_path = root / rel_posix
    if not full_path.is_file():
        return []

    stripper = CodeStripper(is_rust=rel_posix.endswith(RUST_SUFFIX))
    violations: list[Violation] = []
    text = full_path.read_text(encoding="utf-8", errors="replace")
    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        code = stripper.strip_line(raw_line)
        if not code:
            continue
        for kind, pattern in FORBIDDEN_PATTERNS:
            if kind == "VKA_ENV" and rel_posix in VKA_ENV_PROVIDER_FILES:
                continue
            if pattern.search(code):
                violations.append(
                    Violation(
                        path=rel_posix,
                        line=line_no,
                        kind=kind,
                        snippet=raw_line.strip(),
                    )
                )
    return violations


def load_migrated_manifest(root: Path, manifest: Path | None) -> list[str]:
    strict_builtin = root.resolve() == ROOT.resolve() and manifest is None
    items: list[tuple[str, bool]] = [(p, strict_builtin) for p in MIGRATED_C_FILES]
    if manifest is not None and manifest.is_file():
        for raw in manifest.read_text(encoding="utf-8").splitlines():
            line = raw.split("#", 1)[0].strip().replace("\\", "/")
            if line:
                items.append((line, True))
    # Deduplicate preserving order.
    seen: set[str] = set()
    ordered: list[str] = []
    for item, must_exist in items:
        norm = item.lstrip("./")
        if norm in seen:
            continue
        if (root / norm).is_file():
            seen.add(norm)
            ordered.append(norm)
        elif must_exist:
            raise FileNotFoundError(f"migrated manifest entry missing on disk: {norm}")
    return ordered


@dataclass(frozen=True)
class AllowEntry:
    pattern: str
    reason: str
    line: int


def glob_to_regex(pattern: str) -> re.Pattern[str]:
    """``*`` and ``?`` stay inside one path segment, ``**`` spans segments (``a/**/b`` also matches ``a/b``)."""
    out: list[str] = []
    i = 0
    while i < len(pattern):
        if pattern.startswith("**/", i):
            out.append("(?:.*/)?")
            i += 3
        elif pattern.startswith("**", i):
            out.append(".*")
            i += 2
        elif pattern[i] == "*":
            out.append("[^/]*")
            i += 1
        elif pattern[i] == "?":
            out.append("[^/]")
            i += 1
        else:
            out.append(re.escape(pattern[i]))
            i += 1
    return re.compile("".join(out) + r"\Z")


def load_allowlist(root: Path) -> tuple[list[AllowEntry], list[str]]:
    """Entries of ALLOWLIST_FILE (missing file = none) and format errors."""
    path = root / ALLOWLIST_FILE
    entries: list[AllowEntry] = []
    errors: list[str] = []
    if not path.is_file():
        return entries, errors
    for line_no, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        parts = raw.split("\t")
        if len(parts) != 2 or not parts[0].strip() or not parts[1].strip():
            errors.append(f"{ALLOWLIST_FILE}:{line_no}: expected '<path or glob>\\t<reason>'")
            continue
        entries.append(AllowEntry(parts[0].strip(), parts[1].strip(), line_no))
    if len(entries) > ALLOWLIST_MAX:
        errors.append(f"{ALLOWLIST_FILE}: {len(entries)} entries, at most {ALLOWLIST_MAX}")
    return entries, errors


def discover_deny_root_files(root: Path) -> list[str]:
    found: list[str] = []
    for base in DENY_ROOTS:
        base_dir = root / base
        if not base_dir.is_dir():
            continue
        for p in sorted(base_dir.rglob("*")):
            if p.is_file() and p.name.endswith(C_SUFFIXES):
                found.append(to_posix_rel(root, p))
    return found


def discover_runtime_rust_files(root: Path) -> list[str]:
    crates_dir = root / "crates"
    if not crates_dir.is_dir():
        return []
    found: list[str] = []
    for crate_dir in sorted(crates_dir.iterdir()):
        if not crate_dir.is_dir() or not crate_dir.name.startswith("rt-"):
            continue
        rel_crate = f"crates/{crate_dir.name}/"
        if is_allowed_path(rel_crate):
            continue
        src_dir = crate_dir / "src"
        if not src_dir.is_dir():
            continue
        for rs_file in sorted(src_dir.rglob("*.rs")):
            found.append(to_posix_rel(root, rs_file))
    return found


def collect_targets(
    root: Path,
    explicit_paths: list[str] | None,
    manifest: Path | None,
) -> list[str]:
    if explicit_paths is not None:
        targets: list[str] = []
        for raw in explicit_paths:
            p = Path(raw)
            rel = to_posix_rel(root, p if p.is_absolute() else (root / p))
            if not is_allowed_path(rel) and is_checkable_suffix(rel):
                targets.append(rel)
        return targets

    targets = discover_deny_root_files(root)
    seen = set(targets)
    for rel in load_migrated_manifest(root, manifest) + discover_runtime_rust_files(root):
        if rel not in seen:
            seen.add(rel)
            targets.append(rel)
    return targets


def apply_allowlist(
    root: Path,
    targets: list[str],
    violations: list[Violation],
    check_stale: bool,
) -> tuple[list[Violation], list[AllowEntry], list[str]]:
    """Drops allowlisted violations; returns the rest, the entries, and allowlist errors (format, size, stale)."""
    entries, errors = load_allowlist(root)
    compiled = [(e, glob_to_regex(e.pattern)) for e in entries]
    hits = {e.line: 0 for e in entries}
    kept: list[Violation] = []
    for v in violations:
        match = next((e for e, rx in compiled if rx.match(v.path)), None)
        if match is None:
            kept.append(v)
        else:
            hits[match.line] += 1
    if check_stale:
        for e, rx in compiled:
            if not any(rx.match(t) for t in targets):
                errors.append(f"{ALLOWLIST_FILE}:{e.line}: stale entry {e.pattern!r}: matches no checked file")
            elif hits[e.line] == 0:
                errors.append(f"{ALLOWLIST_FILE}:{e.line}: stale entry {e.pattern!r}: no env read left there, remove it")
    return kept, entries, errors


def run_check(
    root: Path,
    explicit_paths: list[str] | None = None,
    manifest: Path | None = None,
) -> tuple[list[str], list[Violation]]:
    targets, violations, _, errors = run_check_full(root, explicit_paths, manifest)
    if errors:
        raise ValueError("; ".join(errors))
    return targets, violations


def run_check_full(
    root: Path,
    explicit_paths: list[str] | None = None,
    manifest: Path | None = None,
) -> tuple[list[str], list[Violation], list[AllowEntry], list[str]]:
    targets = collect_targets(root, explicit_paths, manifest)
    raw: list[Violation] = []
    for rel in targets:
        raw.extend(scan_file(root, rel))
    violations, entries, errors = apply_allowlist(root, targets, raw, check_stale=explicit_paths is None)
    return targets, violations, entries, errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Check engine C/C++ files and Rust rt-* crates for forbidden env reads."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="Repository root directory (defaults to repo containing this script).",
    )
    parser.add_argument(
        "--paths",
        nargs="+",
        default=None,
        help="Specific file paths to check instead of the default scope (the allowlist still applies).",
    )
    parser.add_argument(
        "--manifest",
        type=Path,
        default=None,
        help="Optional newline-delimited list of additional C/C++ files to check.",
    )
    parser.add_argument(
        "--list-migrated",
        action="store_true",
        help="Print every C/C++ file the rule checks (allowlisted files excluded) and exit 0.",
    )
    args = parser.parse_args(argv)

    root = args.root.resolve()
    if args.list_migrated:
        entries, _ = load_allowlist(root)
        allowed = [glob_to_regex(e.pattern) for e in entries]
        for rel in collect_targets(root, None, args.manifest):
            if rel.endswith(C_SUFFIXES) and not any(rx.match(rel) for rx in allowed):
                print(rel)
        return 0

    targets, violations, entries, errors = run_check_full(root, args.paths, args.manifest)
    for err in errors:
        print(err, file=sys.stderr)
    for v in violations:
        print(f"{v.path}:{v.line}: forbidden {v.kind}: {v.snippet}", file=sys.stderr)
    if violations or errors:
        print(
            f"check_no_hotpath_env: {len(violations)} violation(s) across {len(targets)} file(s), "
            f"{len(errors)} allowlist error(s)",
            file=sys.stderr,
        )
        return 1

    print(f"check_no_hotpath_env: ok ({len(targets)} file(s) checked) allowlist {len(entries)}/{ALLOWLIST_MAX} entries")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
