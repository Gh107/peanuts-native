#!/usr/bin/env python3
"""Unified Rust core quality gate for local runs and CI.

Locally every step runs. CI splits them by --ci: `rust` (rustfmt, cargo test and clippy, the vendor check, the Python and JVM unit tests
of UNITTEST_MODULES) runs in the Rust workflow, `guards` (every guard script, the switch tables, the guard tests, LF) in the Guards
workflow (.github/workflows/policy.yml); tests/test_ci_layout.py checks that each group has that one home."""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
SELECT: set[str] = set()   # --ci: the step groups to run (empty: all)
# Crates not yet in rustfmt's form (cargo fmt --check fails); a crate that is leaves the list, which only shrinks. The others must stay formatted
FMT_PENDING = ["android-pack-jni", "archives", "golden", "peanuts-pack", "rewriter", "rt-companion", "rt-config",
               "rt-framegen", "rt-gpu-hal", "rt-pso", "shader-split"]

# The guard scripts' own tests: plain Python, the Guards workflow runs them
GUARD_TEST_MODULES = [
    "tests/test_check_no_hotpath_env.py",
    "tests/test_no_new_c_subsystems.py",
    "tests/test_check_c_density.py",
    "tests/test_check_driver_branches.py",
    "tests/test_no_working_name.py",
    "tests/test_check_core_release.py",
    "tests/test_check_shader_keys.py",
    "tests/test_check_crate_layers.py",
    "tests/test_check_compat.py",
    "tests/test_no_internal_reflection.py",
    "tests/test_knowledge_ledger.py",
    "tests/test_function_ledger.py",
    "tests/test_copyright_headers.py",
    "tests/test_core_purity.py",
    "tests/test_protected_files.py",
    "tests/test_ci_layout.py",
    "tests/test_run_tool_tests.py",
]

# Tests of the Rust core that build with cargo, a JDK or the C toolchain: the Rust workflow runs them after cargo test.
# Every other tests/test_*.py is a tool test (scripts/run_tool_tests.py)
UNITTEST_MODULES = [
    "tests/test_check_rust_vendor.py",
    "tests/test_conformance_hal.py",
    "tests/test_pnk_importer.py",
    "tests/test_rust_pack_bridge.py",
    "tests/test_packservice_rust_cutover.py",
    "tests/test_core_rt_fixes.py",
    "tests/test_mali_hal_shadow.py",
    "tests/test_shadow_old_c.py",
    "tests/test_malistock_bcn_copy.py",
    "tests/test_watchdog.py",
    "tests/test_audren_boost.py",
    "tests/test_audren_old_c.py",
    "tests/test_cheat_vm_old_c.py",
    "tests/test_cheat_file_old_c.py",
    "tests/test_eventfd_old_c.py",
    "tests/test_fps_memory_old_c.py",
    "tests/test_fps_rows_old_c.py",
    "tests/test_mii_old_c.py",
    "tests/test_swkbd_old_c.py",
    "tests/test_ue_malloc_old_c.py",
    "tests/test_hle_count_old_c.py",
    "tests/test_ue_cvar_old_c.py",
    "tests/test_host_os_old_c.py",
    "tests/test_services_old_c.py",
    "tests/test_sa_hook_old_c.py",
    "tests/test_oodle_old_c.py",
    "tests/test_guest_thread_old_c.py",
    "tests/test_rcgpu_old_c.py",
    "tests/test_gpu_marks_old_c.py",
    "tests/test_save_sync_old_c.py",
    "tests/test_fs_paths_old_c.py",
    "tests/test_fs_sd_overlay.py",
    "tests/test_fs_host.py",
    "tests/test_mount_root.py",
    "tests/test_nsp_mount.py",
    "tests/test_importer_old_c.py",
    "tests/test_import_resume.py",
    "tests/test_extract_exefs.py",
    "tests/test_save_steps.py",
    "tests/test_net_waits.py",
    "tests/test_stack_region.py",
    "tests/test_conformance_pools.py",
    "tests/test_pool_churn.py",
    "tests/test_pads_old_c.py",
    "tests/test_two_pads.py",
    "tests/test_placed_memory_probe.py",
    "tests/test_hal_rt_migration.py",
    "tests/test_rust_libs_mandatory.py",
    "tests/test_pso_c_shader.py",
    "tests/test_skipwarn_old_c.py",
    "tests/test_nanscan_old_c.py",
    "tests/test_capture_old_c.py",
    "tests/test_code_plans_old_c.py",
    "tests/test_dlss_old_c.py",
    "tests/test_tf_host_old_c.py",
    "tests/test_memu_host_old_c.py",
    "tests/test_rg_facts_old_c.py",
    "tests/test_dirty_fault_path.py",
    "tests/test_framegen_ui.py",
    "tests/test_conformance_apk.py",
    "tests/test_ctl.py",
    "tests/test_wp20_companion_and_rewrite.py",
    "tests/test_companion_abi.py",
    "tests/test_companion_host_old_c.py",
    "tests/test_pack_jni_host.py",
    "tests/test_battle3_env_boundary.py",
    "tests/test_pnk_phase3.py",
    "tests/test_pnk_trust.py",
    "tests/test_track_e_split.py",
    "tests/test_testlab_corpus.py",
    "packer/tests/test_android_kit_controls.py",
    "packer/tests/test_android_official_turnip.py",
    "packer/tests/test_android_readiness.py",
    "packer/tests/test_android_recommend.py",
    "packer/tests/test_android_stop_paths.py",
    "packer/tests/test_env_switches.py",
    "packer/tests/test_vk_present_deadline.py",
]
# The comparisons with the old C that take minutes each: a job of their own in CI (--ci parity)
PARITY_MODULES = [
    "tests/test_vk_backend_c_state.py",
    "tests/test_vk_backend_c_pipeline.py",
    "tests/test_nvn_old_c.py",
]

LF_CHECK_ROOTS = [
    "crates",
    "engine/gfx/nvn/ir",
    "scripts/testlab/corpus.py",
    "engine/include/pn_engine_config.h",
    "engine/include/pn_gpu_hal.h",
    "engine/include/pn_framegen.h",
    "engine/include/pn_scheduler.h",
    "engine/include/pn_pso.h",
    "engine/include/pn_memory.h",
    "engine/include/pn_texture.h",
    "engine/include/pn_vk_backend.h",
    "engine/include/pn_nvn.h",
    "engine/include/pn_horizon.h",
    "engine/include/pn_multiplayer.h",
    "engine/include/pn_nvn_objects.h",
    "engine/include/pn_rendergraph.h",
    "engine/include/pn_core_host_api.h",
    "engine/include/pn_rt_env.h",
    "engine/gfx/vk_android/vka_framegen.c",
    "engine/gfx/vk_android/vk_android.h",
    "engine/gfx/vk_android/vka_tex.c",
    "engine/gfx/vk_android/lsfg/lsfg.h",
    "engine/gfx/vk_android/lsfg/lsfg_chain.c",
    "engine/gfx/vk_android/vka_hal.h",
    "engine/gfx/vk_android/vka_hal.c",
    "engine/gfx/vk_android/vka_draw.c",
    "app/host/CMakeLists.txt",
    "app/build.gradle",
    "app/host/nxconformance.c",
    "app/src/conformance/AndroidManifest.xml",
    "app/src/main/cpp/nxlaunch.c",
    "app/src/main/java/dev/peanuts/app/ConformanceActivity.java",
    "app/src/main/java/dev/peanuts/app/LogProvider.java",
    "app/src/main/java/dev/peanuts/app/Native.java",
    "app/src/main/java/dev/peanuts/app/Lsfg.java",
    "app/src/main/java/dev/peanuts/app/MainActivity.java",
    "app/src/main/java/dev/peanuts/app/GameLaunchPolicy.java",
    "app/src/ondevice/java/dev/peanuts/app/PackJobPlanner.java",
    "app/src/main/java/dev/peanuts/build/PnkNative.java",
    "app/src/main/java/dev/peanuts/build/PnkImporter.java",
    "app/src/main/java/dev/peanuts/build/PnkFeed.java",
    "app/src/main/java/dev/peanuts/build/RustPackBridge.java",
    "app/src/main/java/dev/peanuts/build/RustPackCutover.java",
    "app/src/ondevice/java/dev/peanuts/app/PackService.java",
    "app/src/main/java/dev/peanuts/ui/FrameGenSheet.java",
    "scripts/check_no_hotpath_env.py",
    "scripts/check_no_new_c_subsystems.py",
    "scripts/check_c_density.py",
    "scripts/check_function_ledger.py",
    "scripts/run_tool_tests.py",
    "peanuts-docs/development/core/functions",
    "tests/known_failures.tsv",
    "scripts/check_driver_branches.py",
    "scripts/check_no_working_name.py",
    "scripts/check_core_release.py",
    "scripts/check_shader_keys.py",
    "scripts/check_crate_layers.py",
    "scripts/check_rust_vendor.py",
    "tests/jni_host/JniHost.java",
    "scripts/shader_key_baseline.json",
    "scripts/check_no_internal_reflection.py",
    "scripts/check_copyright_headers.py",
    "scripts/check_core_purity.py",
    "scripts/check_game_ids.py",
    "scripts/c_subsystem_baseline.json",
    "scripts/c_density_baseline.json",
    "scripts/driver_branch_baseline.json",
    "scripts/rust_core_gate.py",
    "packer/env_switches.py",
    "packer/advanced_switches.py",
    "peanuts-docs/reference/env_switches.tsv",
    "peanuts-docs/reference/advanced_settings.tsv",
    "tests/test_check_no_hotpath_env.py",
    "tests/test_no_new_c_subsystems.py",
    "tests/test_check_c_density.py",
    "tests/test_function_ledger.py",
    "tests/test_ci_layout.py",
    "tests/test_run_tool_tests.py",
    "tests/test_check_driver_branches.py",
    "tests/test_no_working_name.py",
    "tests/test_check_core_release.py",
    "tests/test_check_shader_keys.py",
    "tests/test_check_crate_layers.py",
    "tests/test_check_rust_vendor.py",
    "tests/test_no_internal_reflection.py",
    "tests/test_copyright_headers.py",
    "tests/test_core_purity.py",
    "tests/test_conformance_hal.py",
    "tests/test_pnk_importer.py",
    "tests/test_rust_pack_bridge.py",
    "tests/test_packservice_rust_cutover.py",
    "tests/test_core_rt_fixes.py",
    "tests/test_mali_hal_shadow.py",
    "tests/test_shadow_old_c.py",
    "tests/test_malistock_bcn_copy.py",
    "tests/test_watchdog.py",
    "tests/test_audren_boost.py",
    "tests/test_audren_old_c.py",
    "tests/test_cheat_vm_old_c.py",
    "tests/test_cheat_file_old_c.py",
    "tests/test_eventfd_old_c.py",
    "tests/test_fps_memory_old_c.py",
    "tests/test_fps_rows_old_c.py",
    "tests/test_mii_old_c.py",
    "tests/test_swkbd_old_c.py",
    "tests/test_ue_malloc_old_c.py",
    "tests/test_hle_count_old_c.py",
    "tests/test_ue_cvar_old_c.py",
    "tests/test_host_os_old_c.py",
    "tests/test_services_old_c.py",
    "tests/test_sa_hook_old_c.py",
    "tests/test_oodle_old_c.py",
    "tests/test_guest_thread_old_c.py",
    "tests/test_rcgpu_old_c.py",
    "tests/test_gpu_marks_old_c.py",
    "tests/test_save_sync_old_c.py",
    "tests/test_fs_paths_old_c.py",
    "tests/test_fs_sd_overlay.py",
    "tests/test_fs_host.py",
    "tests/test_mount_root.py",
    "tests/test_nsp_mount.py",
    "tests/test_importer_old_c.py",
    "tests/test_import_resume.py",
    "tests/test_extract_exefs.py",
    "tests/test_save_steps.py",
    "tests/test_net_waits.py",
    "tests/test_stack_region.py",
    "tests/test_conformance_pools.py",
    "tests/test_pool_churn.py",
    "tests/test_pads_old_c.py",
    "tests/test_two_pads.py",
    "tests/test_placed_memory_probe.py",
    "tests/test_hal_rt_migration.py",
    "tests/test_rust_libs_mandatory.py",
    "tests/test_pso_c_shader.py",
    "tests/test_vk_backend_c_pipeline.py",
    "tests/test_vk_backend_c_state.py",
    "tests/test_nvn_old_c.py",
    "tests/test_skipwarn_old_c.py",
    "tests/test_nanscan_old_c.py",
    "tests/test_capture_old_c.py",
    "tests/test_code_plans_old_c.py",
    "tests/test_dlss_old_c.py",
    "tests/test_tf_host_old_c.py",
    "tests/test_memu_host_old_c.py",
    "tests/test_rg_facts_old_c.py",
    "tests/test_dirty_fault_path.py",
    "tests/test_framegen_ui.py",
    "tests/test_conformance_apk.py",
    "tests/test_ctl.py",
    "tests/test_wp20_companion_and_rewrite.py",
    "tests/test_pack_jni_host.py",
    "tests/test_battle3_env_boundary.py",
    "tests/test_pnk_phase3.py",
    "tests/test_pnk_trust.py",
    "tests/test_track_e_split.py",
    "tests/test_testlab_corpus.py",
    ".github/workflows/rust-core.yml",
    ".github/workflows/conformance-apk.yml",
    ".github/workflows/policy.yml",
    ".github/workflows/docs.yml",
    ".github/workflows/release-preview.yml",
    ".github/CODEOWNERS",
    ".github/pull_request_template.md",
]


def resolve_python() -> str:
    env_py = os.environ.get("PYTHON")
    if env_py and Path(env_py).exists():
        return env_py
    if sys.executable and Path(sys.executable).exists():
        return sys.executable
    for candidate in ("python3", "python"):
        found = shutil.which(candidate)
        if found:
            return found
    raise FileNotFoundError("Python executable not found")


def resolve_sh() -> str:
    for candidate in (
        shutil.which("sh"),
        r"C:\Program Files\Git\bin\sh.exe",
        r"C:\Program Files\Git\usr\bin\sh.exe",
    ):
        if candidate and Path(candidate).exists():
            return str(candidate)
    raise FileNotFoundError("POSIX 'sh' executable not found on PATH")


def run_step(name: str, cmd: list[str], env: dict[str, str], group: str = "guards") -> int:
    if SELECT and group not in SELECT:
        return 0
    gh = os.environ.get("GITHUB_ACTIONS") == "true"   # one foldable section per step in the job's log
    print(f"::group::{name}" if gh else f"=== {name} ===", flush=True)
    res = subprocess.run(cmd, cwd=REPO, env=env)
    if gh:
        print("::endgroup::", flush=True)
    if res.returncode != 0:
        print(f"FAILED: {name} (exit {res.returncode})", file=sys.stderr)
    return res.returncode


def members() -> list[str]:
    toml = (REPO / "crates" / "Cargo.toml").read_text(encoding="utf-8")
    block = toml.split("members = [", 1)[1].split("]", 1)[0]
    return [m.strip().strip('"') for m in block.split(",") if m.strip()]


def check_fmt(env: dict[str, str]) -> int:
    """rustfmt: every crate but FMT_PENDING is formatted; a pending crate that is formatted now must leave FMT_PENDING. Crate by crate,
    not file by file: rustfmt follows a file's mod declarations, and a generated module is skipped on its mod line"""
    if SELECT and "rust" not in SELECT:
        return 0
    print("=== rustfmt (crates in rustfmt's form) ===", flush=True)
    pending = set(FMT_PENDING)
    unknown = pending - set(members())
    if unknown:
        print(f"FMT_PENDING names no crate of the workspace: {sorted(unknown)}", file=sys.stderr)
        return 1
    bad = []
    for crate in members():
        ok = subprocess.run(["cargo", "fmt", "--manifest-path", "crates/Cargo.toml", "-p", crate, "--", "--check"], cwd=REPO, env=env,
                            capture_output=True).returncode == 0
        if crate in pending and ok:
            bad.append(f"{crate} is formatted now: take it out of FMT_PENDING in scripts/rust_core_gate.py")
        elif crate not in pending and not ok:
            bad.append(f"{crate} is not in rustfmt's form: cargo fmt --manifest-path crates/Cargo.toml -p {crate}")
    for b in bad:
        print(b, file=sys.stderr)
    if bad:
        print("FAILED: rustfmt", file=sys.stderr)
        return 1
    print(f"rustfmt: ok ({len(members()) - len(pending)} crates formatted, {len(pending)} pending)")
    return 0


def check_lf_only() -> int:
    print("=== CRLF Check (Rust core files) ===", flush=True)
    bad: list[str] = []
    for rel in LF_CHECK_ROOTS:
        p = REPO / rel
        if not p.exists():
            continue
        files = [p] if p.is_file() else [
            f for f in p.rglob("*")
            if f.is_file() and "target" not in f.parts
        ]
        for f in files:
            data = f.read_bytes()
            if b"\r" in data and b"\0" not in data[:8192]:   # (a binary, such as SPIR-V, has bytes, not lines)
                bad.append(str(f.relative_to(REPO)))
    if bad:
        print("Found CR bytes (CRLF) in:", file=sys.stderr)
        for item in bad:
            print(f"  {item}", file=sys.stderr)
        return 1
    print("CRLF check: ok (0 files with CR)")
    return 0


def commit_or_none(rev: str | None) -> str | None:
    """rev if it names a commit here (a push's `before` is all zeros for a new branch, a shallow clone may not have it)"""
    if not rev or set(rev) == {"0"}:
        return None
    ok = subprocess.run(["git", "cat-file", "-e", f"{rev}^{{commit}}"], cwd=REPO, capture_output=True).returncode == 0
    return rev if ok else None


def steps(py: str, cargo_flags: list[str], args: argparse.Namespace) -> list[tuple[str, str, list[str]]]:
    """(group, name, command) of every step, in order: the quick guards first. A pull request's base and author (--base, --pr-author, --labels) turn
    the checks that compare with a base into their pull-request form; without them they check the tree"""
    base = commit_or_none(args.base or args.check_publish)
    on_base = ["--base", base] if base else []
    pr = ["--base", base, "--pr-author", args.pr_author] if base and args.pr_author else []
    summary = ["--summary-file", os.environ["GITHUB_STEP_SUMMARY"]] if os.environ.get("GITHUB_STEP_SUMMARY") else []
    purity = [*pr, "--labels", args.labels or "", *summary] if pr else ["--check-tree"]
    guards = sorted(str(p.relative_to(REPO)) for p in (REPO / "scripts").glob("check_*.py"))
    out = [
        ("guards", "Maintainer copyright headers", [py, "scripts/check_copyright_headers.py", *pr]),
        ("guards", "No game IDs in shared code", [py, "scripts/check_game_ids.py", "--new"]),
        ("guards", "Core purity", [py, "scripts/check_core_purity.py", *purity]),
        ("guards", "No getenv or VKA_ENV on hot paths", [py, "scripts/check_no_hotpath_env.py"]),
        ("guards", "No new C subsystems, C line ratchet", [py, "scripts/check_no_new_c_subsystems.py", *on_base]),
        ("guards", "C lines changed hold no more statements (no packing)", [py, "scripts/check_c_density.py", *on_base]),
        ("guards", "Driver checks only in the HAL", [py, "scripts/check_driver_branches.py"]),
        ("guards", "No shader keys in engine code", [py, "scripts/check_shader_keys.py"]),
        ("guards", "Fix tables (compat.tsv) follow the reader's rules", [py, "scripts/check_compat.py"]),
        ("guards", "Crate layers and C header parity tests", [py, "scripts/check_crate_layers.py"]),
        ("guards", "No version in the runtime's name", [py, "scripts/check_no_working_name.py"]),
        ("guards", "No internal reflection", [py, "scripts/check_no_internal_reflection.py"]),
        ("guards", "Knowledge ledger rows stay with their C code", [py, "scripts/check_knowledge_ledger.py", *on_base]),
        ("guards", "Function ledger: removed C functions and driver or switch branches have their row",
         [py, "scripts/check_function_ledger.py", *on_base]),
        # the switch tables follow the code: a switch rt-config or the C reads has its row, meaning and Advanced tier
        ("guards", "Switch table current (env_switches.tsv)", [py, "packer/env_switches.py", "--check"]),
        ("guards", "Advanced settings table current (advanced_settings.tsv)", [py, "packer/advanced_switches.py", "--check"]),
        ("guards", "Guard scripts compile", [py, "-m", "py_compile", *guards, "scripts/rust_core_gate.py", "scripts/run_tool_tests.py"]),
        ("guards", "Guard unit tests", [py, "-m", "unittest", "-v", *GUARD_TEST_MODULES]),
        ("rust", "Rust workspace tests (--locked)", ["cargo", "test", *cargo_flags, "--locked"]),
        # rt-horizon's host_os is for Android; the feature builds it here, with its own tests
        ("rust", "Tests of the host's services (rt-horizon host_os)",
         ["cargo", "test", *(f for f in cargo_flags if f != "--workspace"), "--locked", "-p", "rt-horizon", "--features", "c-services", "host_os::"]),
        ("rust", "Tests of the host's sound and movies (rt-horizon host_os)",
         ["cargo", "test", *(f for f in cargo_flags if f != "--workspace"), "--locked", "-p", "rt-horizon", "--features", "c-media", "--", "host_os::", "movie_", "av1_decoder::"]),
        ("rust", "Tests of the companion's side of the host (rt-companion host)",
         ["cargo", "test", *(f for f in cargo_flags if f != "--workspace"), "--locked", "-p", "rt-companion", "--features", "c-host", "--lib", "host::"]),
        ("rust", "Rust workspace clippy (-D warnings)", ["cargo", "clippy", *cargo_flags, "--all-targets", "--", "-D", "warnings"]),
        ("rust", "Rust dependencies vendorable (no binaries, licences, size)", [py, "scripts/check_rust_vendor.py"]),
        ("rust", "Rust core Python & JVM unit tests", [py, "-m", "unittest", "-v", *UNITTEST_MODULES]),
        ("parity", "Rust against the C it replaced", [py, "-m", "unittest", "-v", *PARITY_MODULES]),
    ]
    if args.check_publish:
        out.append(("guards", f"Publish hygiene ({args.check_publish}..HEAD)", [resolve_sh(), "scripts/check-publish.sh", args.check_publish]))
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description="Run Peanuts Native Rust core quality gates.")
    parser.add_argument("--offline", action="store_true", help="Pass --offline to cargo commands")
    parser.add_argument("--ci", choices=["rust", "parity", "guards"], action="append",
                        help="run only these step groups, every step even after a failure (CI's split; default: all, stop at the first failure)")
    parser.add_argument("--check-publish", metavar="BASE_REF", help="Also run scripts/check-publish.sh against BASE_REF")
    parser.add_argument("--base", help="the commit to compare with (a pull request's base, a push's before)")
    parser.add_argument("--pr-author", help="a pull request's author: the copyright and purity checks take their pull-request form")
    parser.add_argument("--labels", help="a pull request's labels, comma-separated (check_core_purity.py)")
    args = parser.parse_args()
    SELECT.update(args.ci or [])

    py = resolve_python()
    env = os.environ.copy()
    env["PYTHON"] = py
    env["PYTHONUTF8"] = "1"

    cargo_flags = ["--manifest-path", "crates/Cargo.toml", "--workspace"]
    if args.offline:
        cargo_flags.append("--offline")
        env["CARGO_NET_OFFLINE"] = "true"   # the cargo builds inside the unit tests (test_mali_hal_shadow) stay offline too

    runs = [("rustfmt", lambda: check_fmt(env))]
    runs += [(name, lambda name=name, cmd=cmd, group=group: run_step(name, cmd, env, group))
             for group, name, cmd in steps(py, cargo_flags, args) if not SELECT or group in SELECT]
    if not SELECT or "guards" in SELECT:
        runs.append(("LF only in the Rust core files", check_lf_only))
    failed: list[str] = []
    for name, run in runs:
        rc = run()
        if rc != 0:
            failed.append(name)
            if not SELECT:
                return rc
    if failed:
        for name in failed:
            print(f"::error title=Failed::{name}" if os.environ.get("GITHUB_ACTIONS") == "true" else f"FAILED: {name}", file=sys.stderr)
        return 1
    print("ALL RUST CORE GATES PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
