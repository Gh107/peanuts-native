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
    "engine/gfx/vk_android/vka_ctl.c",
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
    # Battle 3: NVN bridge, Peanuts host services/coop/net/profile, mod libraries, Horizon host runtime
    "engine/gfx/nvn/dmsh_abi.h",
    "engine/gfx/nvn/dmsh_abi_vk.h",
    "engine/gfx/nvn/dmsh_chain.h",
    "engine/gfx/nvn/dmsh_chain_vk.h",
    "engine/gfx/nvn/hle_nvn.c",
    "engine/gfx/nvn/include/nvn.h",
    "engine/gfx/nvn/nvn_capture.c",
    "engine/gfx/nvn/nvn_capture.h",
    "engine/gfx/nvn/nvn_cmdarena.h",
    "engine/gfx/nvn/nvn_count.h",
    "engine/gfx/nvn/nvn_dirty.c",
    "engine/gfx/nvn/nvn_dirty.h",
    "engine/gfx/nvn/nvn_dpool.h",
    "engine/gfx/nvn/nvn_fstep.h",
    "engine/gfx/nvn/nvn_gpu_ts.h",
    "engine/gfx/nvn/nvn_hmap.h",
    "engine/gfx/nvn/nvn_mtl.h",
    "engine/gfx/nvn/nvn_obj.h",
    "engine/gfx/nvn/nvn_pace.h",
    "engine/gfx/nvn/nvn_progkeys.h",
    "engine/gfx/nvn/nvn_progsnap.h",
    "engine/gfx/nvn/nvn_protos.h",
    "engine/gfx/nvn/nvn_shpcache.h",
    "engine/gfx/nvn/nvn_tex.c",
    "engine/gfx/nvn/nvn_tex.h",
    "engine/gfx/nvn/nvn_timestamp.h",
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
    "engine/peanuts/peanuts_frametime.c",
    "engine/peanuts/peanuts_frametime.h",
    "engine/peanuts/peanuts_gpufloor.c",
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
    "engine/peanuts/peanuts_swhot.h",
    "engine/peanuts/peanuts_swtf.h",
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
    "engine/host/android/aac_android.c",
    "engine/host/android/aac_android.h",
    "engine/host/android/av_android.h",
    "engine/host/android/input_android.c",
    "engine/host/android/input_android.h",
    "engine/host/android/input_map.c",
    "engine/host/android/input_map.h",
    "engine/host/android/jni_android.c",
    "engine/host/android/pad_motion.h",
    "engine/host/android/wide_shape.h",
    "engine/host/aspect_plan.h",
    "engine/host/crash.c",
    "engine/host/dm.h",
    "engine/host/dm_input.h",
    "engine/host/dm_mod.h",
    "engine/host/eos_exports.h",
    "engine/host/eos_standin.h",
    "engine/host/fps_pace.h",
    "engine/host/fpslocker_plan.h",
    "engine/host/fpslocker_rows.h",
    "engine/host/front.h",
    "engine/host/game_args.h",
    "engine/host/guest_layout.h",
    "engine/host/hle.c",
    "engine/host/hle.h",
    "engine/host/hle_account.c",
    "engine/host/hle_audio.c",
    "engine/host/hle_audren.c",
    "engine/host/hle_audren_svc.c",
    "engine/host/hle_bigstack.c",
    "engine/host/hle_cheats.c",
    "engine/host/hle_codec.c",
    "engine/host/hle_codec_video.c",
    "engine/host/hle_coop.c",
    "engine/host/hle_coop.h",
    "engine/host/hle_count.c",
    "engine/host/hle_eos.c",
    "engine/host/hle_fdstat.c",
    "engine/host/hle_fontll.c",
    "engine/host/hle_fpslock.c",
    "engine/host/hle_friends.c",
    "engine/host/hle_fs.c",
    "engine/host/hle_glslc.c",
    "engine/host/hle_guestthread.c",
    "engine/host/hle_haptics.c",
    "engine/host/hle_haptics.h",
    "engine/host/hle_hid.c",
    "engine/host/hle_hooks.c",
    "engine/host/hle_lifecycle.c",
    "engine/host/hle_mii.c",
    "engine/host/hle_misc.c",
    "engine/host/hle_mod.c",
    "engine/host/hle_movie.c",
    "engine/host/hle_movie_av1.c",
    "engine/host/hle_movie_av1.h",
    "engine/host/hle_movie_avc.c",
    "engine/host/hle_movie_avc.h",
    "engine/host/hle_movie_yuv.h",
    "engine/host/hle_net.c",
    "engine/host/hle_nvdrv.c",
    "engine/host/hle_oe.c",
    "engine/host/hle_offline.c",
    "engine/host/hle_oodle.c",
    "engine/host/hle_os.c",
    "engine/host/hle_ro.c",
    "engine/host/hle_sdk16.c",
    "engine/host/hle_sdkinit.c",
    "engine/host/hle_sf.c",
    "engine/host/hle_svc.c",
    "engine/host/hle_swkbd.c",
    "engine/host/hle_table.c",
    "engine/host/hle_thread.c",
    "engine/host/hle_time.c",
    "engine/host/hle_touch.c",
    "engine/host/hle_uecvar.c",
    "engine/host/hle_uemalloc.c",
    "engine/host/loader.c",
    "engine/host/main.c",
    "engine/host/map_limit.h",
    "engine/host/motion_fusion.h",
    "engine/host/movie_vui.h",
    "engine/host/nsp_toc.h",
    "engine/host/nup_image.h",
    "engine/host/option_patch.h",
    "engine/host/pack_modules.h",
    "engine/host/pad_join.h",
    "engine/host/pad_slots.h",
    "engine/host/plat/front_android.c",
    "engine/host/plat/movie_avc_android.c",
    "engine/host/plat/plat.h",
    "engine/host/plat/plat_android.c",
    "engine/host/plat/plat_guestmap.h",
    "engine/host/plat/plat_thread_name.h",
    "engine/host/probe.c",
    "engine/host/romfs_identity.h",
    "engine/host/romfs_image.h",
    "engine/host/sa_align.h",
    "engine/host/save_sync.c",
    "engine/host/save_sync.h",
    "engine/host/thread.c",
    "engine/host/ue_malloc_row.h",
)

ALLOWED_PREFIXES: tuple[str, ...] = ("crates/rt-config/",)
VKA_ENV_PROVIDER_FILES: frozenset[str] = frozenset({"engine/gfx/vk_android/vka_ctl.c"})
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
    """Strips C/C++/Rust comments, char literals, and string/raw-string literals while preserving line numbers."""

    def __init__(self, is_rust: bool = False) -> None:
        self.is_rust = is_rust
        self.block_depth = 0
        self.raw_hashes: int | None = None

    def strip_line(self, line: str) -> str:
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
