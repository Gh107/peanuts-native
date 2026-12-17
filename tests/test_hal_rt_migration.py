# Peanuts Native — HAL & Runtime Migration Verification Tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Verification tests for Track B: HAL/BCn Rust FFI wiring, ctl->PnLiveControls sync,
vka_framegen HAL flow scale, vka_tex/vka_draw routing, and expanded hot-path env lint."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VKA_DIR = ROOT / "engine" / "gfx" / "vk_android"
NDK_CLANG = Path(
    r"D:\David\Development\OpenSource\devenv\android-sdk\ndk\28.2.13676358"
    r"\toolchains\llvm\prebuilt\windows-x86_64\bin\aarch64-linux-android33-clang.cmd"
)

TRACK_B_C_FILES = (
    "vka_hal.c",
    "vka_bcn_fallback.c",
    "vka_shadow.c",
    "vka_rt_config.c",
    "vka_ctl.c",
    "vka_framegen.c",
    "lsfg/lsfg_chain.c",
    "vka_dev.c",
    "vka_present.c",
    "vka_pso.c",
    "vka_tex.c",
    "vka_draw.c",
    "vka_exec.c",
    "vka_enc.c",
    "vka_gbar.c",
    "vka_gprof.c",
    "vka_memu.c",
    "vka_mem.c",
    "vka_imgmem.c",
    "vka_sparse.c",
    "vka_tbuf.c",
    "vka_shader.c",
    "vka_shlib.c",
    "vka_selftest.c",
    "vka_capture.c",
    "vka_nanscan.c",
    "vka_perf.c",
    "vka_worker.c",
    "vka_fsr3.c",
    "vka_dlss.c",
    "vka_guest.c",
)


class HalRtMigrationTests(unittest.TestCase):
    def test_vka_hal_and_bcn_delegate_to_rust_ffi_under_guard(self) -> None:
        hal_h = (VKA_DIR / "vka_hal.h").read_text(encoding="utf-8")
        hal_c = (VKA_DIR / "vka_hal.c").read_text(encoding="utf-8")
        bcn_c = (VKA_DIR / "vka_bcn_fallback.c").read_text(encoding="utf-8")

        for sym in (
            "vka_hal_info_t",
            "vka_hal_get(void)",
            "vka_hal_quirks(void)",
            "vka_hal_recommended_flow_pct(void)",
            "PN_QUIRK_NO_NATIVE_BCN",
            "PN_QUIRK_NO_PLACED_MEMORY",
        ):
            self.assertIn(sym, hal_h)

        # one path: vka_hal.c always forwards to rt-gpu-hal, with no C classification beside it
        self.assertNotIn("PN_HAS_RT_GPU_HAL", hal_c)
        self.assertIn('#include "../../include/pn_gpu_hal.h"', hal_c)
        for c_only in ("classify_backend(int", "compute_quirks(", "recommended_flow_for_backend(",
                       "bcn_nvn_bit_c(", "thermal_from_sample_c(", "can_step_down_thermal_c("):
            self.assertNotIn(c_only, hal_c)
        for fn in (
            "pn_hal_evaluate(&in, &prof);",
            "pn_hal_classify_backend(",
            "pn_hal_backend_name(",
            "pn_hal_mem_strategy_name(",
        ):
            self.assertIn(fn, hal_c)

        self.assertIn("#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL", bcn_c)
        self.assertIn("pn_gpu_hal.h", bcn_c)
        for fn in (
            "pn_bcn_is_nvn_format(",
            "pn_bcn_format_info(",
            "pn_bcn_decode_surface(",
        ):
            self.assertIn(fn, bcn_c)
        self.assertNotIn("getenv(", bcn_c)
        self.assertNotIn("VKA_ENV", bcn_c)

    def test_vka_ctl_syncs_pn_live_controls_and_framegen_queries_hal(self) -> None:
        ctl_c = (VKA_DIR / "vka_ctl.c").read_text(encoding="utf-8")
        fg_c = (VKA_DIR / "vka_framegen.c").read_text(encoding="utf-8")

        self.assertIn("pn_engine_config.h", ctl_c)
        self.assertIn("struct PnLiveControls *live = vka_rt_live();", ctl_c)
        self.assertIn("atomic_store_explicit(&live->", ctl_c)
        self.assertIn("atomic_fetch_add_explicit(&live->generation, 1u, memory_order_acq_rel);", ctl_c)
        for field in (
            "live->fps_limit",
            "live->lsfg_enabled",
            "live->lsfg_flow_pct",
            "live->fsr_enabled",
            "live->crt_mode",
            "live->picture_size_pct",
            "live->pretransform",
        ):
            self.assertIn(field, ctl_c)

        self.assertIn('#include "vka_hal.h"', fg_c)
        self.assertIn("vka_hal_recommended_flow_pct()", fg_c)
        self.assertNotIn("flow ? flow / 100.0f : 1.0f", fg_c)

    def test_vka_tex_and_draw_route_through_hal_and_rt_config(self) -> None:
        tex_c = (VKA_DIR / "vka_tex.c").read_text(encoding="utf-8")
        draw_c = (VKA_DIR / "vka_draw.c").read_text(encoding="utf-8")

        self.assertIn("vka_hal_bcn_needs_fallback(", tex_c)
        self.assertIn("vka_hal_quirks()", tex_c)
        self.assertIn("PN_QUIRK_NO_NATIVE_BCN", tex_c)
        self.assertIn("vka_rt_cfg()", tex_c)
        self.assertIn("vka_rt_epoch_active(", tex_c)

        self.assertIn('#include "vka_hal.h"', draw_c)
        self.assertIn("vka_hal_get()", draw_c)
        self.assertIn("PN_QUIRK_NO_PLACED_MEMORY", draw_c)
        self.assertIn("PN_QUIRK_NO_NULL_DESCRIPTOR", draw_c)
        self.assertIn("vka_rt_cfg()", draw_c)

    def test_check_no_hotpath_env_reports_expanded_migrated_count(self) -> None:
        env = dict(os.environ, PYTHONUTF8="1")
        list_res = subprocess.run(
            [sys.executable, str(ROOT / "scripts" / "check_no_hotpath_env.py"), "--list-migrated"],
            cwd=str(ROOT),
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertEqual(list_res.returncode, 0, list_res.stdout + list_res.stderr)
        migrated = [line.strip() for line in list_res.stdout.splitlines() if line.strip()]
        for required in (
            "engine/gfx/vk_android/vka_rt_config.c",
            "engine/gfx/vk_android/vka_shadow.c",
            "engine/gfx/vk_android/vka_bcn_fallback.c",
            "engine/gfx/vk_android/vka_dev.c",
            "engine/gfx/vk_android/vka_present.c",
            "engine/gfx/vk_android/vka_pso.c",
            "engine/gfx/vk_android/vka_draw.c",
            "engine/gfx/vk_android/vka_tex.c",
            "engine/gfx/vk_android/vka_exec.c",
            "engine/gfx/vk_android/vka_mem.c",
            "engine/gfx/vk_android/vka_shader.c",
            "engine/gfx/vk_android/vka_hal.c",
            "engine/gfx/vk_android/vka_framegen.c",
            "engine/gfx/vk_android/vka_worker.c",
        ):
            self.assertIn(required, migrated)
        self.assertGreaterEqual(len(migrated), 39)

        res = subprocess.run(
            [sys.executable, str(ROOT / "scripts" / "check_no_hotpath_env.py")],
            cwd=str(ROOT),
            env=env,
            capture_output=True,
            text=True,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        m = re.search(r"ok \((\d+) file\(s\) checked\)", res.stdout)
        self.assertIsNotNone(m, f"unexpected lint output: {res.stdout!r}")
        self.assertGreaterEqual(int(m.group(1)), 39)

    @unittest.skipUnless(NDK_CLANG.is_file(), "Android NDK clang required")
    def test_ndk_syntax_only_rust_on_and_off(self) -> None:
        with tempfile.TemporaryDirectory(prefix="hal-rt-inc-") as td:
            gen_inc = Path(td)
            shutil.copyfile(
                ROOT / "engine/peanuts/profile/game_profile_generic.h",
                gen_inc / "game_profile.h",
            )
            shutil.copyfile(
                ROOT / "engine/peanuts/profile/vk_prewarm_seed_generic.h",
                gen_inc / "vk_prewarm_seed.h",
            )

            includes = [
                f"-I{gen_inc}",
                f"-I{ROOT / 'engine/peanuts/profile'}",
                f"-I{ROOT / 'engine/include'}",
                f"-I{ROOT / 'engine/gfx/nvn/include'}",
                f"-I{ROOT / 'third_party/vulkan-headers/include'}",
                f"-I{VKA_DIR}",
                f"-I{ROOT / 'engine/gfx'}",
                f"-I{ROOT / 'engine/gfx/nvn'}",
                f"-I{ROOT / 'engine/peanuts'}",
                f"-I{ROOT / 'engine/host'}",
                f"-I{ROOT / 'engine/peanuts/coop'}",
            ]
            c_files = [str(VKA_DIR / name) for name in TRACK_B_C_FILES]
            variants = (
                (
                    "rust_ffi_on",
                    ["-DPN_HAS_RT_GPU_HAL=1", "-DPN_HAS_RT_CONFIG=1", "-DPN_HAS_RT_FRAMEGEN=1"],
                ),
                (
                    "rust_ffi_off",
                    ["-DPN_HAS_RT_GPU_HAL=0", "-DPN_HAS_RT_CONFIG=0", "-DPN_HAS_RT_FRAMEGEN=0"],
                ),
            )
            for label, rt_flags in variants:
                with self.subTest(variant=label):
                    cmd = [
                        str(NDK_CLANG),
                        "-fsyntax-only",
                        "-Wall",
                        "-Wextra",
                        "-Wno-missing-field-initializers",
                        "-Wno-unused-function",
                        "-Wno-format",
                        "-Werror=implicit-function-declaration",
                        "-std=gnu11",
                        "-D__ANDROID__",
                        "-D_GNU_SOURCE",
                        "-DNX_LSFG",
                        "-DNX_COOP_VENDOR=1",
                        *rt_flags,
                        *includes,
                        *c_files,
                    ]
                    res = subprocess.run(cmd, capture_output=True, text=True)
                    self.assertEqual(
                        res.returncode,
                        0,
                        f"{label} failed:\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}",
                    )

    def test_live_adapt_shadow_telemetry_and_radv_timeline_skip(self) -> None:
        vka_hal_h = (VKA_DIR / "vka_hal.h").read_text(encoding="utf-8")
        vka_hal_c = (VKA_DIR / "vka_hal.c").read_text(encoding="utf-8")
        vka_perf_c = (VKA_DIR / "vka_perf.c").read_text(encoding="utf-8")
        vka_fg_c = (VKA_DIR / "vka_framegen.c").read_text(encoding="utf-8")
        vka_dev_c = (VKA_DIR / "vka_dev.c").read_text(encoding="utf-8")

        for sym in ("vka_hal_live_adapt_tick", "vka_hal_live_lsfg_flow_pct", "vka_hal_live_lsfg_paused"):
            self.assertIn(sym, vka_hal_h)
            self.assertIn(sym, vka_hal_c)

        self.assertIn("vka_hal_live_adapt_tick(", vka_perf_c)
        self.assertIn("vka_shadow_stats(", vka_perf_c)
        self.assertIn("vka_hal_live_lsfg_flow_pct()", vka_fg_c)
        self.assertIn("vka_hal_live_lsfg_paused()", vka_fg_c)
        self.assertIn("vka_hal_defaults()->skip_timeline_probe", vka_dev_c)   # the RADV rule is the HAL's (crates/rt-gpu-hal defaults.rs)
        self.assertIn("skip_timeline_probe: input.driver_id == VK_DRIVER_ID_MESA_RADV",
                      (Path(__file__).resolve().parents[1] / "crates/rt-gpu-hal/src/defaults.rs").read_text(encoding="utf-8"))
        self.assertIn("skipped host-event probe on Mesa RADV", vka_dev_c)


if __name__ == "__main__":
    unittest.main()
