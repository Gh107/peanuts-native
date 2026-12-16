#!/usr/bin/env python3
"""Unified Rust core quality gate for local runs and CI."""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent

UNITTEST_MODULES = [
    "tests/test_check_no_hotpath_env.py",
    "tests/test_no_new_c_subsystems.py",
    "tests/test_no_internal_reflection.py",
    "tests/test_copyright_headers.py",
    "tests/test_core_purity.py",
    "tests/test_conformance_hal.py",
    "tests/test_pnk_importer.py",
    "tests/test_rust_pack_bridge.py",
    "tests/test_packservice_rust_cutover.py",
    "tests/test_core_rt_fixes.py",
    "tests/test_mali_hal_shadow.py",
    "tests/test_malistock_bcn_copy.py",
    "tests/test_watchdog.py",
    "tests/test_hal_rt_migration.py",
    "tests/test_framegen_ui.py",
    "tests/test_conformance_apk.py",
    "tests/test_ctl.py",
    "tests/test_wp20_companion_and_rewrite.py",
    "tests/test_battle3_env_boundary.py",
    "tests/test_pnk_phase3.py",
    "tests/test_track_e_split.py",
    "packer/tests/test_android_readiness.py",
    "packer/tests/test_android_recommend.py",
]

LF_CHECK_ROOTS = [
    "crates",
    "engine/include/pn_engine_config.h",
    "engine/include/pn_gpu_hal.h",
    "engine/include/pn_framegen.h",
    "engine/include/pn_core_host_api.h",
    "engine/include/pn_rt_env.h",
    "engine/peanuts/peanuts.c",
    "engine/peanuts/peanuts_services.c",
    "engine/gfx/vk_android/vka_conformance.c",
    "engine/gfx/vk_android/vka_framegen.c",
    "engine/gfx/vk_android/vk_android.h",
    "engine/gfx/vk_android/vka_tex.c",
    "engine/gfx/vk_android/lsfg/lsfg.h",
    "engine/gfx/vk_android/lsfg/lsfg_dll.c",
    "engine/gfx/vk_android/lsfg/lsfg_chain.c",
    "engine/gfx/vk_android/vka_readiness.c",
    "engine/gfx/vk_android/vka_hal.h",
    "engine/gfx/vk_android/vka_hal.c",
    "engine/gfx/vk_android/vka_shadow.c",
    "engine/gfx/vk_android/vka_bcn_fallback.c",
    "engine/gfx/vk_android/vka_ctl.c",
    "engine/gfx/vk_android/vka_draw.c",
    "engine/gfx/vk_android/vka_rt_config.c",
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
    "scripts/check_no_internal_reflection.py",
    "scripts/check_copyright_headers.py",
    "scripts/check_core_purity.py",
    "scripts/check_game_ids.py",
    "scripts/c_subsystem_baseline.json",
    "scripts/rust_core_gate.py",
    "tests/test_check_no_hotpath_env.py",
    "tests/test_no_new_c_subsystems.py",
    "tests/test_no_internal_reflection.py",
    "tests/test_copyright_headers.py",
    "tests/test_core_purity.py",
    "tests/test_conformance_hal.py",
    "tests/test_pnk_importer.py",
    "tests/test_rust_pack_bridge.py",
    "tests/test_packservice_rust_cutover.py",
    "tests/test_core_rt_fixes.py",
    "tests/test_mali_hal_shadow.py",
    "tests/test_malistock_bcn_copy.py",
    "tests/test_watchdog.py",
    "tests/test_hal_rt_migration.py",
    "tests/test_framegen_ui.py",
    "tests/test_conformance_apk.py",
    "tests/test_ctl.py",
    "tests/test_wp20_companion_and_rewrite.py",
    "tests/test_battle3_env_boundary.py",
    "tests/test_pnk_phase3.py",
    "tests/test_track_e_split.py",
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


def run_step(name: str, cmd: list[str], env: dict[str, str]) -> int:
    print(f"=== {name} ===", flush=True)
    res = subprocess.run(cmd, cwd=REPO, env=env)
    if res.returncode != 0:
        print(f"FAILED: {name} (exit {res.returncode})", file=sys.stderr)
    return res.returncode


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
            if b"\r" in data:
                bad.append(str(f.relative_to(REPO)))
    if bad:
        print("Found CR bytes (CRLF) in:", file=sys.stderr)
        for item in bad:
            print(f"  {item}", file=sys.stderr)
        return 1
    print("CRLF check: ok (0 files with CR)")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Run Peanuts Native Rust core quality gates.")
    parser.add_argument("--offline", action="store_true", help="Pass --offline to cargo commands")
    parser.add_argument(
        "--check-publish",
        metavar="BASE_REF",
        help="Also run scripts/check-publish.sh against BASE_REF",
    )
    args = parser.parse_args()

    py = resolve_python()
    env = os.environ.copy()
    env["PYTHON"] = py
    env["PYTHONUTF8"] = "1"

    cargo_flags = ["--manifest-path", "crates/Cargo.toml", "--workspace"]
    if args.offline:
        cargo_flags.append("--offline")

    rc = run_step(
        "1. Rust workspace tests (--locked)",
        ["cargo", "test", *cargo_flags, "--locked"],
        env,
    )
    if rc != 0:
        return rc

    rc = run_step(
        "2. Rust workspace clippy (-D warnings)",
        ["cargo", "clippy", *cargo_flags, "--all-targets", "--", "-D", "warnings"],
        env,
    )
    if rc != 0:
        return rc

    rc = run_step(
        "3. Hot-path getenv/VKA_ENV lint",
        [py, "scripts/check_no_hotpath_env.py"],
        env,
    )
    if rc != 0:
        return rc

    rc = run_step(
        "3b. No-new-C-subsystems guardrail",
        [py, "scripts/check_no_new_c_subsystems.py"],
        env,
    )
    if rc != 0:
        return rc

    rc = run_step(
        "3c. No-internal-reflection guardrail",
        [py, "scripts/check_no_internal_reflection.py"],
        env,
    )
    if rc != 0:
        return rc

    rc = run_step(
        "3d. Maintainer copyright header guardrail",
        [py, "scripts/check_copyright_headers.py"],
        env,
    )
    if rc != 0:
        return rc

    rc = run_step(
        "3e. Shared code game-ID & core purity guardrails",
        [py, "scripts/check_game_ids.py", "--new"],
        env,
    )
    if rc != 0:
        return rc

    rc = run_step(
        "3f. Core tree purity & LF guardrail",
        [py, "scripts/check_core_purity.py", "--check-tree"],
        env,
    )
    if rc != 0:
        return rc

    rc = run_step(
        "4. Rust core Python & JVM unit tests",
        [py, "-m", "unittest", "-v", *UNITTEST_MODULES],
        env,
    )
    if rc != 0:
        return rc

    rc = check_lf_only()
    if rc != 0:
        return rc

    if args.check_publish:
        sh = resolve_sh()
        rc = run_step(
            f"6. Publish hygiene ({args.check_publish}..HEAD)",
            [sh, "scripts/check-publish.sh", args.check_publish],
            env,
        )
        if rc != 0:
            return rc

    print("ALL RUST CORE GATES PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
