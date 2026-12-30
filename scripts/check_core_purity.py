#!/usr/bin/env python3
# Core Architecture Purity & PR Boundary Guard
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Guardrails that keep core engine subsystems free of per-game workarounds.

Checks pull requests (against --base) and full repository trees (--check-tree):
1. Layer boundary: forbid mixing games/ profile edits with core engine edits in one PR
   unless a maintainer applies the 'core-and-profile' label.
2. Per-game branch heuristic: detect title/build IDs and game-branching predicates
   added to crates/ or engine/ shared files.
3. Anti-ratchet baseline guard: ensure baseline/allowlist files never grow unless
   a maintainer applies 'baseline-update'.
4. LF hygiene: forbid CR bytes in modified non-Windows text files.
5. PR scope summary: emit a layer/LOC impact table to --summary-file when given.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from dataclasses import dataclass, field
from pathlib import Path

DEFAULT_ROOT = Path(__file__).resolve().parent.parent
MAINTAINERS = frozenset({"davdxpx", "igawa6"})

BASELINE_FILES = (
    "release/game-ids-allowlist.tsv",
    "scripts/c_subsystem_baseline.json",
    "tools/lint_python_baseline.tsv",
)

CORE_EXCLUDED_RE = re.compile(
    r"(^|/)(tests?|examples?|third_party|fuzz)/|(^|/)test_[^/]*$|_test\.rs$"
    r"|^crates/golden/|^engine/mods/"
)
CORE_CODE_RE = re.compile(r"^(crates|engine)/.*\.(rs|c|h|cc|cpp|hpp)$")

TITLE_ID_RE = re.compile(r"(?<![0-9A-Fa-f])0[14]00[0-9A-Fa-f]{12}(?![0-9A-Fa-f])")
SYSTEM_TITLE_RE = re.compile(r"(?i)^01000000000[0-9a-f]{5}$")
PER_GAME_LITERAL_PATTERNS = (
    re.compile(r"\bstrcmp\s*\([^;\n]*\btitle_id\b"),
    re.compile(r"\bstrncmp\s*\([^;\n]*\btitle_id\b"),
    re.compile(r'\b(?:title_id|game_id)\s*[!=]=\s*(?:"[^"]*"|\'[^\']*\'|0x0[14]00[0-9A-Fa-f]+)'),
)
PER_GAME_DIFF_PATTERNS = PER_GAME_LITERAL_PATTERNS + (
    re.compile(r"\bDM_GAME_[A-Za-z0-9_]+"),
)

# Existing profile inputs passed to the replacement ABI. Match the complete
# statement and destination only when the corresponding C implementation
# disappears in the same diff. A new use of the same setting still fails.
PROFILE_MOVES = {
    "engine/host/hle_os.c": (
        ("crates/rt-config/src/env_store.rs",
         'pn_env_get("DM_GAME_ENV")'),
        ("crates/rt-horizon/src/host_os/game_env.rs",
         'Some(_) => "DM_GAME_ENV",'),
        ("engine/host/main.c",
         'pn_hz_host_os_init(DM_GAME_ENV);'),
        ("engine/host/main.c",
         'pn_mem_sa_init(DM_GAME_ALLOC_BIG_ALIGN);'),
    ),
    "engine/host/hle_oe.c": (
        ("engine/host/main.c",
         'pn_hz_app_profile(&(PnAppProfile){.opmode = (int)DM_GAME_OPMODE, .perf_boost = DM_GAME_PERF_BOOST != 0, .fps_target = (int)DM_GAME_FPS_TARGET, .fps_limit = (int)DM_GAME_FPS_LIMIT, .present_display = DM_GAME_PRESENT_DISPLAY != 0, .ue_fps_cvar = DM_GAME_UE_FPS_CVAR, .fps_steps = steps, .nfps_steps = DM_GAME_NFPS_STEPS, .display_versions = versions, .ndisplay_versions = nversions});'),
        ("engine/host/main.c",
         'static const PnFpsStepsRow steps[] = DM_GAME_FPS_STEPS;'),
        ("engine/host/main.c",
         'static const PnDisplayVersion versions[] = {DM_GAME_DISPLAY_VERSIONS};'),
    ),
    "engine/host/hle_swkbd.c": (
        ("engine/host/main.c",
         'pn_hz_ikb_profile(DM_GAME_IKB_APPEAR_DELAY, DM_GAME_IKB_WORD_GUARD);'),
        ("engine/peanuts/profile/game_profile_generic.h",
         '#define DM_GAME_IKB_APPEAR_DELAY ((int)g_profile.ikb_appear_delay)'),
        ("engine/peanuts/profile/game_profile_generic.h",
         '#define DM_GAME_IKB_WORD_GUARD (g_profile.ikb_word_guard)'),
    ),
    "engine/host/hle_uecvar.c": (
        ("engine/host/main.c",
         'if (!n) n = pn_hz_pack_modules(argv[1], pm, sizeof pm, names, DM_GAME_NMOD);'),
        ("engine/host/main.c",
         'for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main")) pn_hz_ue_cvar_main(g_mod[i].base, g_mod[i].ue_cvar, (size_t)g_mod[i].n_ue_cvar, DM_GAME_UE_TEXTURE_POOL, pn_mem_ue_pool_target_mb(DM_GAME_UE_TEXTURE_POOL, false), plat_mem_read, dm_guest_write_prepare);'),
    ),
    "engine/gfx/nvn/nvn_present.c": (   # and the other files of the NVN front end, which went with it
        ("engine/host/main.c",
         'pn_nvn_profile(&(PnNvnProfile){.app_pool = DM_GAME_APP_POOL, .key_skip_offset = DM_GAME_SHADER_KEY_SKIP_OFF, .key_skip_length = DM_GAME_SHADER_KEY_SKIP_LEN, .flushed_textures = DM_GAME_TEX_FLUSH_UPLOAD, .render_condition = DM_GAME_RENDER_COND, .hold_frames = DM_GAME_FPS_HOLD, .every_tick = DM_GAME_PRESENT_DISPLAY});'),
    ),
    "engine/host/plat/movie_avc_android.c": (
        ("engine/host/main.c",
         'pn_hz_movie_profile(DM_GAME_AVC_LOW_LATENCY, DM_GAME_MOVIE_NV12_COLORSPACE);'),
    ),
    "engine/peanuts/peanuts.c": (
        ("engine/host/main.c",
         '{ void pn_companion_profile(uint64_t, int32_t); pn_companion_profile(DM_GAME_PROGRAM_ID, DM_GAME_AUDIO_CLOCK_OWN); }'),
    ),
    "engine/host/hle_cheats.c": (
        ("engine/host/main.c",
         'dm_cheats_init(DM_GAME_PROGRAM_ID);'),
    ),
    "engine/host/hle_fs.c": (
        ("engine/host/main.c",
         'pn_hz_host_os_init(DM_GAME_ENV, DM_GAME_PROGRAM_ID, DM_GAME_ID, DM_GAME_ROMFS_SUBST);'),
    ),
}

CRLF_ALLOWED_EXTS = frozenset({".bat", ".ps1", ".cmd"})
BINARY_EXTS = frozenset({
    ".png", ".jpg", ".jpeg", ".webp", ".gif", ".ico", ".bmp", ".svgz",
    ".pdf", ".bin", ".so", ".a", ".o", ".jar", ".apk", ".zip", ".gz", ".xz",
    ".ttf", ".otf", ".woff", ".woff2", ".wav", ".ogg", ".dll", ".exe",
})

LF_TREE_ROOTS = ("crates", "scripts", ".github", "peanuts-docs")


@dataclass
class DiffStat:
    path: str
    added: int = 0
    deleted: int = 0
    binary: bool = False


@dataclass
class AuditReport:
    errors: list[str] = field(default_factory=list)
    warnings: list[str] = field(default_factory=list)
    layer_stats: dict[str, tuple[int, int, int]] = field(default_factory=dict)
    total_added: int = 0
    total_deleted: int = 0


def _git(root: Path, *args: str, check: bool = True) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        ["git", "-c", "core.hooksPath=/dev/null", *args],
        cwd=root,
        capture_output=True,
        check=check,
    )


def classify_layer(path: str) -> str:
    if path.startswith(("crates/", "engine/")):
        return "core"
    if path.startswith("packer/"):
        return "packer"
    if path.startswith("app/"):
        return "app"
    if path.startswith("games/") and path.endswith("/README.md"):
        return "docs"
    if path.startswith(("games/", "kits/games/", "kits/mods/")):
        return "games"
    if path.startswith("peanuts-docs/") or path.endswith(".md"):
        return "docs"
    if path.startswith(".github/") or re.match(r"^scripts/(check_[^/]+\.py|rust_core_gate\.py)$", path):
        return "ci"
    return "other"


def is_core_branch_checked(path: str) -> bool:
    return bool(CORE_CODE_RE.match(path) and not CORE_EXCLUDED_RE.search(path))


def strip_c_rust_comment(line: str, in_block: bool) -> tuple[str, bool]:
    """Strip C/Rust // and /* */ comments while keeping string contents."""
    out: list[str] = []
    i = 0
    n = len(line)
    quote: str | None = None
    while i < n:
        if in_block:
            end = line.find("*/", i)
            if end < 0:
                return "".join(out), True
            i = end + 2
            in_block = False
            continue
        ch = line[i]
        if quote:
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(line[i + 1])
                i += 2
                continue
            if ch == quote:
                quote = None
            i += 1
            continue
        if line.startswith("//", i):
            break
        if line.startswith("/*", i):
            in_block = True
            i += 2
            continue
        if ch in ('"', "'"):
            quote = ch
        out.append(ch)
        i += 1
    return "".join(out), in_block


def scan_added_core_lines(diff_text: str) -> list[str]:
    """Return violations for added lines inside core C/Rust files."""
    findings: list[str] = []
    cur_path: str | None = None
    line_no = 0
    in_block = False
    hunk_re = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@")

    # Git may recognize the retired source as the old-C fixture in a test, or in the archive of retired C (archive/README.md).
    fixtures = set(re.findall(r"^rename from (.+)\nrename to (?:(?:crates|engine)/.*/tests?/old_c|archive/c-reference)/", diff_text, re.M))
    moves = {
        entry for source, entries in PROFILE_MOVES.items()
        if source in fixtures or f"\n--- a/{source}\n+++ /dev/null\n" in diff_text
        for entry in entries
    }
    for raw in diff_text.splitlines():
        if raw.startswith("diff --git "):
            cur_path = None
            in_block = False
            continue
        if raw.startswith("+++ "):
            cur_path = raw[6:] if raw.startswith("+++ b/") else None
            in_block = False
            continue
        m = hunk_re.match(raw)
        if m:
            line_no = int(m.group(1))
            in_block = False
            continue
        if not cur_path or not is_core_branch_checked(cur_path):
            continue
        if raw.startswith("+") and not raw.startswith("+++"):
            code, in_block = strip_c_rust_comment(raw[1:], in_block)
            if code.strip():
                entry = (cur_path, code.strip())
                hit = _detect_per_game_code(code, include_macro_names=entry not in moves)
                moves.discard(entry)
                if hit:
                    findings.append(
                        f"{cur_path}:{line_no}: {hit}. "
                        "Express this as a generic capability/flag in PnEngineConfig or games/<id>/game.tsv"
                    )
            line_no += 1
        elif raw.startswith("-") and not raw.startswith("---"):
            continue
        else:
            line_no += 1
    return findings


def _detect_per_game_code(code: str, *, include_macro_names: bool = False) -> str | None:
    for match in TITLE_ID_RE.findall(code):
        if not SYSTEM_TITLE_RE.match(match):
            return f"hardcoded game title ID '{match}' in core code"
    patterns = PER_GAME_DIFF_PATTERNS if include_macro_names else PER_GAME_LITERAL_PATTERNS
    for pat in patterns:
        m = pat.search(code)
        if m:
            hit = m.group(0).strip()
            hex_m = re.search(r"0x(0[14]00[0-9A-Fa-f]{12})", hit)
            if hex_m and SYSTEM_TITLE_RE.match(hex_m.group(1)):
                continue
            return f"per-game branching pattern '{hit}' in core code"
    return None


def baseline_entry_count(path: str, raw_bytes: bytes) -> int:
    text = raw_bytes.decode("utf-8", errors="replace")
    if path == "scripts/c_subsystem_baseline.json":
        data = json.loads(text)
        return len(data.get("files", []))
    if path == "tools/lint_python_baseline.tsv":
        total = 0
        for row in text.splitlines():
            s = row.strip()
            if not s or s.startswith("#"):
                continue
            parts = s.split("\t")
            total += int(parts[3]) if len(parts) >= 4 and parts[3].isdigit() else 1
        return total
    return sum(1 for row in text.splitlines() if row.strip() and not row.lstrip().startswith("#"))


def read_blob_at(root: Path, rev: str, rel_path: str) -> bytes | None:
    res = _git(root, "show", f"{rev}:{rel_path}", check=False)
    if res.returncode != 0:
        return None
    return res.stdout


def parse_numstat(root: Path, base: str, head: str) -> list[DiffStat]:
    raw = _git(root, "diff", "--numstat", f"{base}...{head}").stdout.decode("utf-8", errors="replace")
    stats: list[DiffStat] = []
    for line in raw.splitlines():
        if not line.strip():
            continue
        parts = line.split("\t", 2)
        if len(parts) != 3:
            continue
        a_str, d_str, path = parts
        if a_str == "-" or d_str == "-":
            stats.append(DiffStat(path=path, binary=True))
        else:
            stats.append(DiffStat(path=path, added=int(a_str), deleted=int(d_str)))
    return stats


def format_summary_markdown(report: AuditReport) -> str:
    lines = [
        "### Core Purity & PR Scope Summary",
        "",
        "| Layer | Files | +Lines | -Lines |",
        "| --- | ---: | ---: | ---: |",
    ]
    for layer in sorted(report.layer_stats):
        files, add_n, del_n = report.layer_stats[layer]
        lines.append(f"| `{layer}` | {files} | +{add_n} | -{del_n} |")
    lines.append(f"| **Total** | **{sum(v[0] for v in report.layer_stats.values())}** | **+{report.total_added}** | **-{report.total_deleted}** |")
    if len(report.layer_stats) > 3 or report.total_added > 1500:
        lines.append("")
        lines.append(
            "Note: large cross-layer change detected (>3 layers or >1500 added lines). "
            "Prefer splitting independent tracks into stacked PRs for faster review."
        )
    if report.warnings:
        lines.append("")
        for w in report.warnings:
            lines.append(f"- Warning: {w}")
    return "\n".join(lines) + "\n"


def check_pr_diff(
    root: Path,
    base: str,
    head: str,
    pr_author: str = "",
    labels_csv: str = "",
) -> AuditReport:
    report = AuditReport()
    author = pr_author.strip().lower()
    labels = {x.strip().lower() for x in labels_csv.split(",") if x.strip()}
    is_maintainer = author in MAINTAINERS

    stats = parse_numstat(root, base, head)
    changed_paths = [s.path for s in stats]

    layers: dict[str, list[int]] = {}
    for st in stats:
        layer = classify_layer(st.path)
        bucket = layers.setdefault(layer, [0, 0, 0])
        bucket[0] += 1
        bucket[1] += st.added
        bucket[2] += st.deleted
        report.total_added += st.added
        report.total_deleted += st.deleted
    report.layer_stats = {k: (v[0], v[1], v[2]) for k, v in layers.items()}

    if len(layers) > 3 or report.total_added > 1500:
        report.warnings.append(
            f"PR touches {len(layers)} layer(s) and adds {report.total_added} line(s)"
        )

    # 1. Layer boundary: forbid mixing games/ profiles with core engine edits in one PR
    if "games" in layers and "core" in layers:
        if not ("core-and-profile" in labels or is_maintainer):
            report.errors.append(
                "Layer boundary violation: PR modifies both game profiles (games/) and core code "
                "(crates/ or engine/). Keep core engine capabilities and per-game profile changes in "
                "separate PRs, or request the `core-and-profile` maintainer label."
            )

    # 2. Per-game branch heuristic in added core lines
    diff_bytes = _git(root, "diff", "--unified=0", "--no-color", "--no-ext-diff", f"{base}...{head}").stdout
    diff_text = diff_bytes.decode("utf-8", errors="replace")
    report.errors.extend(scan_added_core_lines(diff_text))

    # 3. Anti-ratchet baseline guard
    for bl_path in BASELINE_FILES:
        if bl_path not in changed_paths:
            continue
        old_raw = read_blob_at(root, base, bl_path)
        new_raw = read_blob_at(root, head, bl_path)
        if old_raw is None or new_raw is None:
            continue
        old_n = baseline_entry_count(bl_path, old_raw)
        new_n = baseline_entry_count(bl_path, new_raw)
        if new_n > old_n and not (is_maintainer and "baseline-update" in labels):
            report.errors.append(
                f"Anti-ratchet violation in {bl_path}: count grew from {old_n} to {new_n}. "
                "Baselines may only shrink unless a maintainer sets the `baseline-update` label."
            )

    # 4. Diff LF hygiene check on added/modified text files
    name_status = _git(
        root, "diff", "--name-status", "--diff-filter=AMR", f"{base}...{head}"
    ).stdout.decode("utf-8", errors="replace")
    for row in name_status.splitlines():
        if not row.strip():
            continue
        parts = row.split("\t")
        rel_path = parts[-1]
        p_obj = Path(rel_path)
        if p_obj.suffix.lower() in CRLF_ALLOWED_EXTS or p_obj.suffix.lower() in BINARY_EXTS:
            continue
        blob = read_blob_at(root, head, rel_path)
        if blob is None or b"\x00" in blob:
            continue
        if b"\r" in blob:
            report.errors.append(
                f"CRLF line ending (\\r) in {rel_path}; convert to LF line endings."
            )

    return report


def check_full_tree(root: Path) -> AuditReport:
    report = AuditReport()
    tracked = _git(root, "ls-files").stdout.decode("utf-8", errors="replace").splitlines()
    for rel_path in tracked:
        p = root / rel_path
        if not p.is_file():
            continue
        if is_core_branch_checked(rel_path):
            in_block = False
            lines = p.read_text(encoding="utf-8", errors="replace").splitlines()
            for idx, line in enumerate(lines, 1):
                code, in_block = strip_c_rust_comment(line, in_block)
                if not code.strip():
                    continue
                hit = _detect_per_game_code(code)
                if hit:
                    report.errors.append(f"{rel_path}:{idx}: {hit}")
        top = Path(rel_path).parts[0] if Path(rel_path).parts else ""
        if top in LF_TREE_ROOTS:
            ext = p.suffix.lower()
            if ext not in CRLF_ALLOWED_EXTS and ext not in BINARY_EXTS:
                data = p.read_bytes()
                if b"\x00" not in data and b"\r" in data:
                    report.errors.append(f"CRLF line ending (\\r) in {rel_path}")
    return report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Core purity and PR boundary guardrail")
    parser.add_argument("--repo", type=Path, default=DEFAULT_ROOT, help="Repository root path")
    parser.add_argument("--base", help="Base git revision/SHA for PR diff checks")
    parser.add_argument("--head", default="HEAD", help="Head git revision/SHA (default: HEAD)")
    parser.add_argument("--pr-author", default="", help="GitHub PR author login")
    parser.add_argument("--labels", default="", help="Comma-separated PR label names")
    parser.add_argument("--summary-file", type=Path, help="Optional Markdown summary output file")
    parser.add_argument("--check-tree", action="store_true", help="Scan tracked core tree instead of PR diff")
    args = parser.parse_args(argv)

    root = args.repo.resolve()
    if args.check_tree or not args.base:
        report = check_full_tree(root)
    else:
        report = check_pr_diff(
            root=root,
            base=args.base,
            head=args.head,
            pr_author=args.pr_author,
            labels_csv=args.labels,
        )
        if args.summary_file:
            summary = format_summary_markdown(report)
            with args.summary_file.open("a", encoding="utf-8", newline="\n") as fh:
                fh.write(summary)

    for w in report.warnings:
        print(f"WARNING: {w}", file=sys.stderr)
    for err in report.errors:
        print(f"ERROR: {err}", file=sys.stderr)

    if report.errors:
        print(f"check_core_purity: FAILED ({len(report.errors)} violation(s))", file=sys.stderr)
        return 1

    print("check_core_purity: ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
