#!/usr/bin/env python3
"""Progressive lint enforcing the Core v2 single-config-boundary rule.

Runtime Rust crates (``crates/rt-*`` except ``crates/rt-config``) and migrated C/C++
files listed in ``MIGRATED_C_FILES`` must read configuration from ``PnEngineConfig`` /
``PnLiveControls`` rather than calling ``getenv()``, ``std::env::var*``, or ``VKA_ENV*``.

Usage:
  check_no_hotpath_env.py                  Check all migrated C files and runtime crates
  check_no_hotpath_env.py --paths A B ...  Check specific files (exempts crates/rt-config/)
  check_no_hotpath_env.py --list-migrated  Print the configured migrated file list
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]

# Progressive list of C/C++/header files migrated onto PnEngineConfig / PnLiveControls / rt-gpu-hal.
# Append files here as each monolith moves off raw getenv() / VKA_ENV().
MIGRATED_C_FILES: tuple[str, ...] = (
    "engine/gfx/vk_android/vka_hal.h",
    "engine/gfx/vk_android/vka_rt_config.c",
    "engine/gfx/vk_android/vka_shadow.c",
    "engine/gfx/vk_android/vka_bcn_fallback.c",
    "engine/gfx/vk_android/lsfg/lsfg_dll.c",
    "engine/gfx/vk_android/lsfg/lsfg_pacer.c",
    "engine/gfx/vk_android/vka_bind.c",
    "engine/gfx/vk_android/vka_fps.c",
    "engine/gfx/vk_android/vka_gl.c",
    "engine/gfx/vk_android/vka_rcgpu.c",
    "engine/gfx/vk_android/vka_spvpatch.c",
    "engine/gfx/vk_android/vka_dev.c",
    "engine/gfx/vk_android/vka_present.c",
    "engine/gfx/vk_android/vka_pso.c",
    "engine/gfx/vk_android/vka_draw.c",
    "engine/gfx/vk_android/vka_tex.c",
    "engine/gfx/vk_android/vka_exec.c",
    "engine/gfx/vk_android/vka_enc.c",
    "engine/gfx/vk_android/vka_gbar.c",
    "engine/gfx/vk_android/vka_gprof.c",
    "engine/gfx/vk_android/vka_memu.c",
    "engine/gfx/vk_android/vka_mem.c",
    "engine/gfx/vk_android/vka_imgmem.c",
    "engine/gfx/vk_android/vka_sparse.c",
    "engine/gfx/vk_android/vka_tbuf.c",
    "engine/gfx/vk_android/vka_fd_alias.h",
    "engine/gfx/vk_android/vka_shader.c",
    "engine/gfx/vk_android/vka_shlib.c",
    "engine/gfx/vk_android/vka_selftest.c",
    "engine/gfx/vk_android/vka_capture.c",
    "engine/gfx/vk_android/vka_nanscan.c",
    "engine/gfx/vk_android/vka_framegen.c",
    "engine/gfx/vk_android/lsfg/lsfg_chain.c",
    "engine/gfx/vk_android/vka_hal.c",
    "engine/gfx/vk_android/vka_perf.c",
    "engine/gfx/vk_android/vka_worker.c",
    "engine/gfx/vk_android/vka_fsr3.c",
    "engine/gfx/vk_android/vka_dlss.c",
    "engine/gfx/vk_android/vka_guest.c",
)

ALLOWED_PREFIXES: tuple[str, ...] = ("crates/rt-config/",)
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


class CodeStripper:
    """Strips C/C++/Rust comments and string literals while preserving line numbers."""

    def __init__(self, is_rust: bool = False) -> None:
        self.is_rust = is_rust
        self.block_depth = 0

    def strip_line(self, line: str) -> str:
        out: list[str] = []
        i = 0
        n = len(line)
        in_str = False
        while i < n:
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
    items = list(MIGRATED_C_FILES)
    if manifest is not None and manifest.is_file():
        for raw in manifest.read_text(encoding="utf-8").splitlines():
            line = raw.split("#", 1)[0].strip().replace("\\", "/")
            if line:
                items.append(line)
    # Deduplicate preserving order.
    seen: set[str] = set()
    ordered: list[str] = []
    for item in items:
        norm = item.lstrip("./")
        if norm not in seen and (root / norm).is_file():
            seen.add(norm)
            ordered.append(norm)
    return ordered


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

    targets = load_migrated_manifest(root, manifest)
    targets.extend(discover_runtime_rust_files(root))
    return targets


def run_check(
    root: Path,
    explicit_paths: list[str] | None = None,
    manifest: Path | None = None,
) -> tuple[list[str], list[Violation]]:
    targets = collect_targets(root, explicit_paths, manifest)
    all_violations: list[Violation] = []
    for rel in targets:
        all_violations.extend(scan_file(root, rel))
    return targets, all_violations


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Check migrated C files and Rust rt-* crates for forbidden env reads."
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
        help="Specific file paths to check instead of default migrated + crates/rt-* scope.",
    )
    parser.add_argument(
        "--manifest",
        type=Path,
        default=None,
        help="Optional newline-delimited list of additional migrated C/C++ files.",
    )
    parser.add_argument(
        "--list-migrated",
        action="store_true",
        help="Print configured migrated files and exit 0.",
    )
    args = parser.parse_args(argv)

    root = args.root.resolve()
    if args.list_migrated:
        for rel in load_migrated_manifest(root, args.manifest):
            print(rel)
        return 0

    targets, violations = run_check(root, args.paths, args.manifest)
    if violations:
        for v in violations:
            print(f"{v.path}:{v.line}: forbidden {v.kind}: {v.snippet}", file=sys.stderr)
        print(
            f"check_no_hotpath_env: {len(violations)} violation(s) across {len(targets)} file(s)",
            file=sys.stderr,
        )
        return 1

    print(f"check_no_hotpath_env: ok ({len(targets)} file(s) checked)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
