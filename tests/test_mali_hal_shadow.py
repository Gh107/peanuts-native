from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VKA_DIR = ROOT / "engine" / "gfx" / "vk_android"

NDK_CC = Path(
    r"D:\David\Development\OpenSource\devenv\android-sdk\ndk\28.2.13676358"
    r"\toolchains\llvm\prebuilt\windows-x86_64\bin\aarch64-linux-android33-clang.cmd"
)
NDK_NM = NDK_CC.with_name("llvm-nm.exe")


def _find_host_cc() -> str | None:
    for cand in ("cc", "clang", "gcc"):
        found = shutil.which(cand)
        if found:
            return found
    return None


HOST_CC = _find_host_cc()

OWNED_C_FILES = (
    "vka_hal.c",
    "vka_shadow.c",
    "vka_bcn_fallback.c",
    "vka_dev.c",
    "vka_mem.c",
    "vka_exec.c",
    "vka_tex.c",
)

ALL_OWNED_FILES = (
    "engine/gfx/vk_android/vka_hal.h",
    "engine/gfx/vk_android/vka_hal.c",
    "engine/gfx/vk_android/vka_shadow.c",
    "engine/gfx/vk_android/vka_bcn_fallback.c",
    "engine/gfx/vk_android/vka_dev.c",
    "engine/gfx/vk_android/vka_mem.c",
    "engine/gfx/vk_android/vka_exec.c",
    "engine/gfx/vk_android/vka_tex.c",
    "tests/test_mali_hal_shadow.py",
)


class TestMaliHalShadow(unittest.TestCase):
    def test_zero_crlf_in_owned_files(self) -> None:
        for rel in ALL_OWNED_FILES:
            path = ROOT / rel
            self.assertTrue(path.is_file(), f"missing owned file: {rel}")
            data = path.read_bytes()
            self.assertEqual(data.count(b"\r"), 0, f"CR bytes found in {rel}")

    def test_no_hotpath_env_calls(self) -> None:
        for name in ("vka_shadow.c", "vka_bcn_fallback.c"):
            src = (VKA_DIR / name).read_text(encoding="utf-8")
            self.assertNotIn("getenv(", src, f"{name} must never call getenv()")
            self.assertNotIn("VKA_ENV", src, f"{name} must never call VKA_ENV*()")

        hal_src = (VKA_DIR / "vka_hal.c").read_text(encoding="utf-8")
        self.assertEqual(hal_src.count("getenv("), 0, "vka_hal.c must never call getenv()")
        self.assertNotIn("VKA_ENV", hal_src, "vka_hal.c must never call VKA_ENV*()")
        self.assertIn("vka_rt_hal_force_flags", hal_src)

    def test_hal_names_and_enums_match_readiness(self) -> None:
        hal_h = (VKA_DIR / "vka_hal.h").read_text(encoding="utf-8")
        hal_c = (VKA_DIR / "vka_hal.c").read_text(encoding="utf-8")
        for sym in (
            "VKA_BACKEND_TURNIP",
            "VKA_BACKEND_QUALCOMM_STOCK",
            "VKA_BACKEND_MALI_STOCK",
            "VKA_BACKEND_MALI_PANVK",
            "VKA_BACKEND_XCLIPSE",
            "VKA_BACKEND_GENERIC_FALLBACK",
            "VKA_MEM_PLACED",
            "VKA_MEM_FD_ALIAS",
            "VKA_MEM_SHADOW",
            "vka_hal_init",
            "vka_hal_init_caps",
            "vka_hal_backend",
            "vka_hal_mem_strategy",
            "vka_hal_bcn_fallback",
            "vka_hal_bcn_mask",
            "vka_hal_bcn_needs_fallback",
            "vka_hal_device_tier",
            "vka_hal_adapt_init",
            "vka_hal_adapt_step",
            "vka_hal_backend_name",
            "vka_hal_mem_name",
        ):
            self.assertIn(sym, hal_h)
        for label in (
            '"TurnipAdreno"',
            '"QualcommStock"',
            '"MaliStock"',
            '"MaliPanVk"',
            '"XclipseRadv"',
            '"GenericFallback"',
            '"PlacedMap"',
            '"ExportedAlias"',
            '"ShadowBufferPool"',
        ):
            self.assertIn(label, hal_c)

    def test_vulkan_12_and_shadow_wiring_in_sources(self) -> None:
        dev_src = (VKA_DIR / "vka_dev.c").read_text(encoding="utf-8")
        self.assertIn("VK_API_VERSION_1_2", dev_src)
        self.assertIn("VK_KHR_DYNAMIC_RENDERING_EXTENSION_NAME", dev_src)
        self.assertIn("vkCmdBeginRenderingKHR", dev_src)
        self.assertIn("vkWaitSemaphoresKHR", dev_src)
        self.assertIn("vka_hal_init_caps(", dev_src)
        self.assertIn("VK_FORMAT_D24_UNORM_S8_UINT", dev_src)
        self.assertIn("/proc/meminfo", dev_src)
        self.assertIn("vka_shadow_init(", dev_src)
        self.assertIn("vka_hal_mem_strategy() != VKA_MEM_SHADOW", dev_src)

        mem_src = (VKA_DIR / "vka_mem.c").read_text(encoding="utf-8")
        for sym in (
            "vka_shadow_on()",
            "vka_shadow_alloc(",
            "vka_shadow_free_seg(",
            "join_shadow(",
            "vka_shadow_note_read(",
            "vka_shadow_note_read_all()",
            "vka_shadow_sync_post(",
        ):
            self.assertIn(sym, mem_src)

        exec_src = (VKA_DIR / "vka_exec.c").read_text(encoding="utf-8")
        for sym in (
            "vka_shadow_sync_pre()",
            "vka_shadow_mark_pending(",
            "vka_shadow_commit(",
            "vka_shadow_discard()",
            "vka_shadow_sync_post(",
            "vka_shadow_note_read(",
            "vka_shadow_note_write(",
        ):
            self.assertIn(sym, exec_src)

        tex_src = (VKA_DIR / "vka_tex.c").read_text(encoding="utf-8")
        for sym in (
            "vka_bcn_is_nvn(",
            "vka_bcn_fallback_vkfmt(",
            "vka_bcn_fallback_decode(",
            "vka_hal_bcn_needs_fallback(",
            "vka_shadow_note_write(",
            "nvn_tex_linear_stride(d, &t->L, spitch)",
            "if (stride < spitch)",
        ):
            self.assertIn(sym, tex_src)

    @unittest.skipUnless(NDK_CC.is_file(), "Android NDK clang not found")
    def test_ndk_compile_all_touched_c_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            inc_dir = tmp_dir / "inc"
            obj_dir = tmp_dir / "obj"
            inc_dir.mkdir()
            obj_dir.mkdir()
            shutil.copyfile(ROOT / "engine" / "peanuts" / "profile" / "game_profile_generic.h", inc_dir / "game_profile.h")

            base_flags = [
                str(NDK_CC),
                "-c",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Wno-missing-field-initializers",
                "-Werror=implicit-function-declaration",
                "-std=gnu11",
                "-D__ANDROID__",
                "-D_GNU_SOURCE",
                f"-I{inc_dir}",
                f"-I{ROOT / 'engine' / 'peanuts' / 'profile'}",
                f"-I{ROOT / 'engine' / 'include'}",
                f"-I{ROOT / 'engine' / 'gfx' / 'nvn' / 'include'}",
                f"-I{ROOT / 'third_party' / 'vulkan-headers' / 'include'}",
                f"-I{VKA_DIR}",
                f"-I{ROOT / 'engine' / 'gfx'}",
                f"-I{ROOT / 'engine' / 'gfx' / 'nvn'}",
                f"-I{ROOT / 'engine' / 'peanuts'}",
            ]

            for name in OWNED_C_FILES:
                obj = obj_dir / f"{name}.o"
                res = subprocess.run(
                    base_flags + [str(VKA_DIR / name), "-o", str(obj)],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(res.returncode, 0, f"NDK compile failed for {name}:\n{res.stdout}\n{res.stderr}")
                self.assertTrue(obj.is_file(), f"missing object for {name}")

            if NDK_NM.is_file():
                for no_env_obj in ("vka_shadow.c.o", "vka_bcn_fallback.c.o"):
                    nm = subprocess.run(
                        [str(NDK_NM), "-u", str(obj_dir / no_env_obj)],
                        capture_output=True,
                        text=True,
                        check=True,
                    )
                    self.assertNotIn("getenv", nm.stdout, f"{no_env_obj} imports getenv")

    @unittest.skipUnless(HOST_CC is not None, "No host C compiler installed")
    def test_host_hal_and_bcn_unit_behavior(self) -> None:
        c_test = r"""
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "vka_hal.h"

static uint16_t f32_to_f16_ref(float f) {
    uint32_t u;
    memcpy(&u, &f, 4);
    return (uint16_t)(((u >> 16) & 0x8000u) | ((((u >> 23) & 0xFFu) - 127 + 15) << 10) | ((u & 0x7FFFFFu) >> 13));
}

int main(void) {
    /* 1. HAL classification + overrides */
    vka_hal_init(18, 0x5143, (1u << 22) | (3u << 12), 1, 0, 1);
    assert(vka_hal_backend() == VKA_BACKEND_TURNIP);
    assert(vka_hal_mem_strategy() == VKA_MEM_PLACED);
    assert(vka_hal_bcn_fallback() == 0);
    assert(strcmp(vka_hal_backend_name(), "TurnipAdreno") == 0);
    assert(strcmp(vka_hal_mem_name(), "PlacedMap") == 0);

    vka_hal_init(9, 0x13b5, (1u << 22) | (2u << 12), 0, 0, 0);
    assert(vka_hal_backend() == VKA_BACKEND_MALI_STOCK);
    assert(vka_hal_mem_strategy() == VKA_MEM_SHADOW);
    assert(vka_hal_bcn_fallback() == 1);
    assert(strcmp(vka_hal_mem_name(), "ShadowBufferPool") == 0);

    vka_hal_init(18, 0x5143, (1u << 22) | (3u << 12), 1, 1, 1);
    assert(vka_hal_mem_strategy() == VKA_MEM_PLACED);
    assert(vka_hal_bcn_fallback() == 0);
    vka_hal_reapply_overrides(1, 1);
    assert(vka_hal_mem_strategy() == VKA_MEM_SHADOW);
    assert(vka_hal_bcn_fallback() == 1);
    vka_hal_reapply_overrides(0, 0);
    assert(vka_hal_mem_strategy() == VKA_MEM_PLACED);
    assert(vka_hal_bcn_fallback() == 0);

    /* 1b. Per-format BCn mask, capability quirks, and device tiers */
    vka_hal_caps_in_t caps = {
        .driver_id = 21,
        .vendor_id = 0x144du,
        .api_version = (1u << 22) | (3u << 12),
        .placed = 1,
        .bcn_native = 1,
        .bcn_native_mask = 0x07u,
        .bcn_mask_probed = 1,
        .scaled_vertex_missing = 0u,
        .scaled_vertex_probed = 1,
        .has_d24_s8 = 0,
        .has_sampler_minmax = 1,
        .has_sparse_binding = 0,
        .max_push_constants_size = 128u,
        .subgroup_size = 64u,
        .ram_total_mb = 4096u,
    };
    vka_hal_init_caps(&caps);
    assert(vka_hal_backend() == VKA_BACKEND_XCLIPSE);
    assert(vka_hal_bcn_native() == 1);
    assert(vka_hal_bcn_fallback() == 1);
    assert(vka_hal_bcn_mask() == 0x07u);
    assert(vka_hal_bcn_needs_fallback(0x42) == 0);
    assert(vka_hal_bcn_needs_fallback(0x48) == 0);
    assert(vka_hal_bcn_needs_fallback(0x49) == 1);
    assert(vka_hal_bcn_needs_fallback(0x4D) == 1);
    assert(vka_hal_bcn_needs_fallback(0x50) == 1);
    assert(vka_hal_bcn_needs_fallback(0x25) == 0);
    assert((vka_hal_quirks() & PN_QUIRK_NO_D24_S8) != 0);
    assert((vka_hal_quirks() & PN_QUIRK_SMALL_PUSH_CONSTANTS) != 0);
    assert((vka_hal_quirks() & PN_QUIRK_NO_SPARSE_BINDING) != 0);
    assert((vka_hal_quirks() & PN_QUIRK_SCALED_VERTEX_CVT) == 0);
    assert(vka_hal_device_tier() == VKA_TIER_LOW_MEM);
    assert(vka_hal_get()->tex_cache_budget_mb == 256u);
    assert(vka_hal_get()->staging_budget_mb == 32u);
    assert(vka_hal_get()->packer_recommended_workers == 1u);
    assert(vka_hal_get()->packer_mem_budget_mb == 768u);

    vka_hal_reapply_overrides(1, 1);
    assert(vka_hal_bcn_mask() == 0u);
    assert(vka_hal_bcn_needs_fallback(0x42) == 1);
    vka_hal_reapply_overrides(0, 0);
    assert(vka_hal_bcn_mask() == 0x07u);
    assert(vka_hal_bcn_needs_fallback(0x42) == 0);
    assert(vka_hal_bcn_needs_fallback(0x4D) == 1);

    /* 1c. Adaptive thermal & memory-pressure controller */
    vka_adapt_state_t ast;
    vka_adapt_advice_t adv;
    vka_hal_adapt_init(&ast, 80u);
    vka_adapt_sample_t cool = {500, 0u, 3000u, 8192u, 166u, 166u};
    assert(vka_hal_adapt_step(&ast, &cool, &adv) == 1);
    assert(adv.thermal_level == VKA_THERMAL_COOL && adv.lsfg_flow_pct == 80u && adv.pause_lsfg == 0);

    vka_adapt_sample_t crit = {860, 4u, 350u, 8192u, 250u, 166u};
    assert(vka_hal_adapt_step(&ast, &crit, &adv) == 1);
    assert(adv.thermal_level == VKA_THERMAL_CRITICAL && adv.mem_pressure == VKA_MEM_PRESSURE_CRITICAL);
    assert(adv.pause_lsfg == 1 && adv.lsfg_flow_pct == 0u && adv.staging_burst_pct == 25u);
    assert(adv.cache_trim_level == 2u && adv.gpu_floor_cap_pct == 0u);

    for (int i = 0; i < 2; i++) {
        assert(vka_hal_adapt_step(&ast, &cool, &adv) == 1);
        assert(adv.thermal_level == VKA_THERMAL_CRITICAL && adv.mem_pressure == VKA_MEM_PRESSURE_CRITICAL);
    }
    assert(vka_hal_adapt_step(&ast, &cool, &adv) == 1);
    assert(adv.thermal_level == VKA_THERMAL_HOT && adv.mem_pressure == VKA_MEM_PRESSURE_TIGHT);
    assert(adv.lsfg_flow_pct == (80u * 65u) / 100u && adv.gpu_floor_cap_pct == 40u);

    /* 2. BC1 solid white exactness (conformance tex.rgba_bcn pattern) */
    uint8_t bc1_white[8] = {0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00};
    uint8_t rgba[4 * 4 * 4];
    assert(vka_bcn_fallback_decode(0x42, 4, 4, 1, bc1_white, 8, rgba, 16) == 1);
    for (int i = 0; i < 64; i++) assert(rgba[i] == 255);

    /* 3. BC1 punchthrough alpha */
    uint8_t bc1_alpha[8] = {0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF};
    assert(vka_bcn_fallback_decode(0x42, 4, 4, 1, bc1_alpha, 8, rgba, 16) == 1);
    assert(rgba[3] == 0);

    /* 4. BC4 UNORM endpoints */
    uint8_t bc4[8] = {200, 60, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00}; /* texel0=0 -> 200, texel1=1 -> 60 */
    uint8_t r8[16];
    assert(vka_bcn_fallback_decode(0x49, 4, 4, 1, bc4, 8, r8, 4) == 1);
    assert(r8[0] == 200 && r8[1] == 60);

    /* 5. BC5 UNORM R+G endpoints */
    uint8_t bc5[16] = {180, 180, 0,0,0,0,0,0, 90, 90, 0,0,0,0,0,0};
    uint8_t rg8[16 * 2];
    assert(vka_bcn_fallback_decode(0x4B, 4, 4, 1, bc5, 16, rg8, 8) == 1);
    assert(rg8[0] == 180 && rg8[1] == 90);

    /* 6. BC7 mode 6 solid white */
    uint8_t bc7_solid[16] = {0};
    /* mode 6 bit pattern: bits0..5=0, bit6=1 -> 0x40, fill 7-bit endpoints high -> alpha=255 */
    bc7_solid[0] = 0x40;
    for (int i = 1; i < 10; i++) bc7_solid[i] = 0xFF;
    assert(vka_bcn_fallback_decode(0x4D, 4, 4, 1, bc7_solid, 16, rgba, 16) == 1);
    assert(rgba[0] >= 254 && rgba[3] >= 254);

    /* 7. BC6H valid output */
    uint8_t bc6[16] = {0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0};
    uint16_t rgba16[16 * 4];
    assert(vka_bcn_fallback_decode(0x50, 4, 4, 1, bc6, 16, (uint8_t *)rgba16, 32) == 1);
    assert(rgba16[3] == f32_to_f16_ref(1.0f));
    return 0;
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            test_c = tmp_dir / "host_test.c"
            exe = tmp_dir / ("host_test.exe" if os.name == "nt" else "host_test")
            test_c.write_text(c_test, encoding="utf-8")
            cmd = [
                HOST_CC,
                "-O2",
                "-Wall",
                "-Wextra",
                "-DVKA_HAL_HOST_TEST",
                "-DVKA_BCN_HOST_TEST",
                f"-I{VKA_DIR}",
                str(VKA_DIR / "vka_hal.c"),
                str(VKA_DIR / "vka_bcn_fallback.c"),
                str(test_c),
                "-o",
                str(exe),
            ]
            comp = subprocess.run(cmd, capture_output=True, text=True, check=False)
            self.assertEqual(comp.returncode, 0, f"host C test compile failed:\n{comp.stdout}\n{comp.stderr}")
            run = subprocess.run([str(exe)], capture_output=True, text=True, check=False)
            self.assertEqual(run.returncode, 0, f"host C test failed:\n{run.stdout}\n{run.stderr}")


if __name__ == "__main__":
    unittest.main()
