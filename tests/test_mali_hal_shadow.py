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


def _host_rt_gpu_hal_lib() -> Path:
    """Builds the Rust core's static library (rt-host, which holds rt-gpu-hal) for the host (cargo's default target) and returns its path."""
    cargo = shutil.which("cargo")
    if cargo is None:
        raise unittest.SkipTest("cargo not found: the host HAL test links rt-gpu-hal")
    res = subprocess.run(
        [cargo, "build", "--manifest-path", str(ROOT / "crates" / "Cargo.toml"), "-p", "rt-host", "--locked"],
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        raise AssertionError(f"cargo build -p rt-host failed:\n{res.stdout}\n{res.stderr}")
    lib = Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "crates" / "target") / "debug" / "librt_host.a"
    if not lib.is_file():
        raise AssertionError(f"missing {lib}")
    return lib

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
        hal_rs = (ROOT / "crates" / "rt-gpu-hal" / "src" / "hal.rs").read_text(encoding="utf-8")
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
            "vka_hal_tex_cache_budget_mb",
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
            self.assertIn(label, hal_rs)
        # the names come from rt-gpu-hal alone: vka_hal.c forwards to it
        self.assertIn("return pn_hal_backend_name((PnGpuBackend)vka_hal_backend());", hal_c)
        self.assertIn("return pn_hal_mem_strategy_name((PnMemStrategy)vka_hal_mem_strategy());", hal_c)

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
            "vka_shadow_begin_sub()",
            "vka_shadow_sync_pre()",
            "vka_shadow_mark_pending(",
            "vka_shadow_commit(",
            "vka_shadow_discard()",
            "vka_shadow_sync_post(",
            "vka_shadow_note_read(",
            "vka_shadow_note_write(",
        ):
            self.assertIn(sym, exec_src)

        hal_h = (VKA_DIR / "vka_hal.h").read_text(encoding="utf-8")
        for sym in (
            "vka_shadow_begin_sub(void);",
            "vka_shadow_stats(",
        ):
            self.assertIn(sym, hal_h)

        shadow_src = (VKA_DIR / "vka_shadow.c").read_text(encoding="utf-8")
        for sym in (
            "nvn_dirty.h",
            "nvn_dirty_span(",
            "nvn_dirty_now(",
            "nvn_dirty_protect(",
            "nvn_dirty_since_span(",
            "nvn_dirty_bounds_since(",
            "dm_guest_write_prepare(",
            "vka_shadow_begin_sub(",
            "vka_shadow_stats(",
        ):
            self.assertIn(sym, shadow_src)
        self.assertNotIn("memcmp(", shadow_src, "vka_shadow.c v2 must use write-only memcpy, not memcmp")
        for sym in (
            "vka_hal_shadow_cached()",
            "l->shadow_cached",
            "vk.vkFlushMappedMemoryRanges(",
            "vk.vkInvalidateMappedMemoryRanges(",
            "nonCoherentAtomSize",
        ):
            self.assertIn(sym, shadow_src)

        tex_src = (VKA_DIR / "vka_tex.c").read_text(encoding="utf-8")
        for sym in (
            "vka_bcn_is_nvn(",
            "pn_tex_format_plan(",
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
    /* Readiness runs before HAL initialization. Only Qualcomm Stock on Vulkan 1.3+ prefers fd aliasing. */
    const uint32_t vk13 = (1u << 22) | (3u << 12);
    assert(!strcmp(vka_hal_mem_strategy_name_of(8, 0x5143, vk13, 1, 1), "ExportedAlias"));
    assert(!strcmp(vka_hal_mem_strategy_name_of(8, 0x5143, vk13 - 1, 1, 1), "PlacedMap"));
    assert(!strcmp(vka_hal_mem_strategy_name_of(18, 0x5143, vk13, 1, 1), "PlacedMap"));
    assert(!strcmp(vka_hal_mem_strategy_name_of(8, 0x5143, vk13, 0, 0), "ShadowBufferPool"));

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
        .has_occlusion_precise = 1,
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
    assert(vka_hal_tex_cache_budget_mb() == 256u);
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
            # vka_hal.c has no C classification of its own: link the host build of the Rust core (rt-gpu-hal in rt-host)
            hal_lib = _host_rt_gpu_hal_lib()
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
                str(hal_lib),
                "-lpthread",
                "-ldl",
                "-lm",
                "-o",
                str(exe),
            ]
            comp = subprocess.run(cmd, capture_output=True, text=True, check=False)
            self.assertEqual(comp.returncode, 0, f"host C test compile failed:\n{comp.stdout}\n{comp.stderr}")
            run = subprocess.run([str(exe)], capture_output=True, text=True, check=False)
            self.assertEqual(run.returncode, 0, f"host C test failed:\n{run.stdout}\n{run.stderr}")

    def _shadow_v2_test_c(self) -> str:
        return r"""
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "vka_hal.h"
#include "../nvn/nvn_dirty.h"

typedef struct {
    PFN_vkCreateBuffer vkCreateBuffer;
    PFN_vkDestroyBuffer vkDestroyBuffer;
    PFN_vkGetBufferMemoryRequirements vkGetBufferMemoryRequirements;
    PFN_vkAllocateMemory vkAllocateMemory;
    PFN_vkFreeMemory vkFreeMemory;
    PFN_vkBindBufferMemory vkBindBufferMemory;
    PFN_vkMapMemory vkMapMemory;
    PFN_vkUnmapMemory vkUnmapMemory;
    PFN_vkGetBufferDeviceAddress vkGetBufferDeviceAddress;
    PFN_vkFlushMappedMemoryRanges vkFlushMappedMemoryRanges;
    PFN_vkInvalidateMappedMemoryRanges vkInvalidateMappedMemoryRanges;
} vka_shadow_test_vk_t;

typedef struct {
    VkDevice dev;
    uint32_t guest_type;
    int bda;
    VkPhysicalDeviceProperties props;
    VkPhysicalDeviceMemoryProperties memp;
} vka_shadow_test_V_t;

enum { TEST_PAGES = 128, TEST_BYTES = TEST_PAGES * 4096 };
static uint8_t g_guest[TEST_BYTES];
static uint8_t g_shadow_mem[TEST_BYTES * 2];
static size_t g_shadow_bump;
static uint64_t g_mock_done;
static int g_mock_tracked;
static uint64_t g_mock_clock = 1;
static uint64_t g_mock_mp_fails;
static uint64_t g_mock_protect_calls;
static uint64_t g_mock_write_prep_calls;
static uint64_t g_mock_gen[TEST_PAGES];
static uint8_t g_mock_prot[TEST_PAGES];
static int g_mock_span_token;

static VKAPI_ATTR VkResult VKAPI_CALL mock_create_buf(VkDevice d, const VkBufferCreateInfo *ci, const VkAllocationCallbacks *a, VkBuffer *b) {
    (void)d; (void)a;
    *b = (VkBuffer)(uintptr_t)(ci->size ? 0x1001 : 0);
    return VK_SUCCESS;
}
static VKAPI_ATTR void VKAPI_CALL mock_destroy_buf(VkDevice d, VkBuffer b, const VkAllocationCallbacks *a) { (void)d; (void)b; (void)a; }
static VKAPI_ATTR void VKAPI_CALL mock_get_reqs(VkDevice d, VkBuffer b, VkMemoryRequirements *mr) {
    (void)d; (void)b;
    mr->size = TEST_BYTES;
    mr->alignment = 4096;
    mr->memoryTypeBits = 3u;
}
static VKAPI_ATTR VkResult VKAPI_CALL mock_alloc_mem(VkDevice d, const VkMemoryAllocateInfo *ai, const VkAllocationCallbacks *a, VkDeviceMemory *m) {
    (void)d; (void)a;
    if (g_shadow_bump + ai->allocationSize > sizeof g_shadow_mem) g_shadow_bump = 0;
    uint8_t *ptr = &g_shadow_mem[g_shadow_bump];
    g_shadow_bump += (size_t)ai->allocationSize;
    *m = (VkDeviceMemory)(uintptr_t)ptr;
    return VK_SUCCESS;
}
static VKAPI_ATTR void VKAPI_CALL mock_free_mem(VkDevice d, VkDeviceMemory m, const VkAllocationCallbacks *a) { (void)d; (void)m; (void)a; }
static VKAPI_ATTR VkResult VKAPI_CALL mock_bind_mem(VkDevice d, VkBuffer b, VkDeviceMemory m, VkDeviceSize o) { (void)d; (void)b; (void)m; (void)o; return VK_SUCCESS; }
static VKAPI_ATTR VkResult VKAPI_CALL mock_map_mem(VkDevice d, VkDeviceMemory m, VkDeviceSize o, VkDeviceSize sz, VkMemoryMapFlags f, void **pp) {
    (void)d; (void)o; (void)sz; (void)f;
    *pp = (void *)(uintptr_t)m;
    return VK_SUCCESS;
}
static VKAPI_ATTR void VKAPI_CALL mock_unmap_mem(VkDevice d, VkDeviceMemory m) { (void)d; (void)m; }
static VKAPI_ATTR VkDeviceAddress VKAPI_CALL mock_bda(VkDevice d, const VkBufferDeviceAddressInfo *i) { (void)d; (void)i; return 0xdead0000ull; }
static int g_mock_flush_calls, g_mock_inval_calls;
static VkMappedMemoryRange g_mock_flushed[16], g_mock_invalidated[16];
static int g_mock_nflushed, g_mock_ninvalidated;
static VKAPI_ATTR VkResult VKAPI_CALL mock_flush(VkDevice d, uint32_t n, const VkMappedMemoryRange *r) {
    (void)d;
    g_mock_flush_calls++;
    for (uint32_t i = 0; i < n && g_mock_nflushed < 16; i++) g_mock_flushed[g_mock_nflushed++] = r[i];
    return VK_SUCCESS;
}
static VKAPI_ATTR VkResult VKAPI_CALL mock_inval(VkDevice d, uint32_t n, const VkMappedMemoryRange *r) {
    (void)d;
    g_mock_inval_calls++;
    for (uint32_t i = 0; i < n && g_mock_ninvalidated < 16; i++) g_mock_invalidated[g_mock_ninvalidated++] = r[i];
    return VK_SUCCESS;
}

vka_shadow_test_vk_t vk = {
    .vkCreateBuffer = mock_create_buf,
    .vkDestroyBuffer = mock_destroy_buf,
    .vkGetBufferMemoryRequirements = mock_get_reqs,
    .vkAllocateMemory = mock_alloc_mem,
    .vkFreeMemory = mock_free_mem,
    .vkBindBufferMemory = mock_bind_mem,
    .vkMapMemory = mock_map_mem,
    .vkUnmapMemory = mock_unmap_mem,
    .vkGetBufferDeviceAddress = mock_bda,
    .vkFlushMappedMemoryRanges = mock_flush,
    .vkInvalidateMappedMemoryRanges = mock_inval,
};
/* Like Mali stock: type 0 coherent and uncached (the guest type), type 1 cached and not coherent. */
vka_shadow_test_V_t V = {
    .dev = (VkDevice)(uintptr_t)1,
    .guest_type = 0,
    .bda = 1,
    .props = {.limits = {.nonCoherentAtomSize = 64}},
    .memp = {.memoryTypeCount = 2,
             .memoryTypes = {{.propertyFlags = 0x7}, {.propertyFlags = 0xb}}},
};
static int g_mock_cached;
int vka_hal_shadow_cached(void) { return g_mock_cached; }
int vka_hal_dirty_chunk(void) { return 0; }

static int g_mock_strategy = VKA_MEM_SHADOW;
vka_mem_strategy_t vka_hal_mem_strategy(void) { return (vka_mem_strategy_t)g_mock_strategy; }
uint32_t vka_mem_type(uint32_t bits, VkMemoryPropertyFlags want, VkMemoryPropertyFlags avoid) {
    for (uint32_t i = 0; i < V.memp.memoryTypeCount; i++)
        if ((bits >> i & 1) && (V.memp.memoryTypes[i].propertyFlags & want) == want && !(V.memp.memoryTypes[i].propertyFlags & avoid)) return i;
    return UINT32_MAX;
}
uint64_t vka_done(void) { return g_mock_done; }
uint64_t dm_guest_unmapped(uintptr_t addr, uint64_t len) { (void)addr; (void)len; return 0; }
uint64_t dm_guest_read_mapped(void *dst, uintptr_t a, size_t n) { memcpy(dst, (const void *)a, n); return 0; }

void dm_guest_write_prepare(void *addr, size_t len) {
    g_mock_write_prep_calls++;
    uintptr_t a = (uintptr_t)addr, lo = (uintptr_t)g_guest, hi = lo + sizeof g_guest;
    if (a + len <= lo || a >= hi) return;
    uintptr_t ov0 = a > lo ? a : lo, ov1 = a + len < hi ? a + len : hi;
    uint32_t p0 = (uint32_t)((ov0 - lo) >> 12), p1 = (uint32_t)((ov1 - 1 - lo) >> 12);
    for (uint32_t p = p0; p <= p1; p++) {
        if (g_mock_prot[p]) {
            g_mock_prot[p] = 0;
            g_mock_gen[p] = ++g_mock_clock;
            g_mock_clock++;
        }
    }
}

uint64_t nvn_dirty_now(void) { return g_mock_clock; }
const void *nvn_dirty_span(const void *addr, size_t len) {
    uintptr_t a = (uintptr_t)addr, lo = (uintptr_t)g_guest;
    if (!g_mock_tracked || a < lo || a + len > lo + sizeof g_guest) return NULL;
    return &g_mock_span_token;
}
void nvn_dirty_protect(const void *addr, size_t len) {
    g_mock_protect_calls++;
    uintptr_t a = (uintptr_t)addr, lo = (uintptr_t)g_guest;
    if (!g_mock_tracked || !len || a < lo || a + len > lo + sizeof g_guest) return;
    uint32_t p0 = (uint32_t)((a - lo) >> 12), p1 = (uint32_t)((a + len - 1 - lo) >> 12);
    for (uint32_t p = p0; p <= p1; p++) g_mock_prot[p] = 1;
}
int nvn_dirty_since_span(const void *span, const void *addr, size_t len, uint64_t stamp) {
    if (!span || !len) return 1;
    uintptr_t a = (uintptr_t)addr, lo = (uintptr_t)g_guest;
    if (a < lo || a + len > lo + sizeof g_guest) return 1;
    uint32_t p0 = (uint32_t)((a - lo) >> 12), p1 = (uint32_t)((a + len - 1 - lo) >> 12);
    for (uint32_t p = p0; p <= p1; p++) if (g_mock_gen[p] > stamp) return 1;
    return 0;
}
int nvn_dirty_bounds_since(const void *span, const void *addr, size_t len, uint64_t stamp, size_t *lo_out, size_t *hi_out) {
    *lo_out = 0; *hi_out = len;
    if (!span || !len) return 1;
    uintptr_t a = (uintptr_t)addr, lo = (uintptr_t)g_guest;
    if (a < lo || a + len > lo + sizeof g_guest) return 1;
    uint32_t p0 = (uint32_t)((a - lo) >> 12), p1 = (uint32_t)((a + len - 1 - lo) >> 12);
    uint32_t f = UINT32_MAX, l = 0;
    for (uint32_t p = p0; p <= p1; p++) if (g_mock_gen[p] > stamp) { if (f == UINT32_MAX) f = p; l = p; }
    if (f == UINT32_MAX) return 0;
    *lo_out = (size_t)(f - p0) << 12;
    *hi_out = ((size_t)(l - p0 + 1u) << 12);
    if (*hi_out > len) *hi_out = len;
    return 1;
}
void nvn_dirty_mp_fail(uint64_t *fails, int *err) { *fails = g_mock_mp_fails; *err = 0; }

static void guest_cpu_write(uint32_t page_idx, uint8_t val) {
    if (g_mock_prot[page_idx]) {
        g_mock_prot[page_idx] = 0;
        g_mock_gen[page_idx] = ++g_mock_clock;
        g_mock_clock++;
    }
    memset(g_guest + ((size_t)page_idx << 12), val, 4096);
}

int main(void) {
    vka_shadow_init();
    assert(vka_shadow_on() == 1);

    VkBuffer buf = VK_NULL_HANDLE;
    VkDeviceMemory mem = VK_NULL_HANDLE;
    VkDeviceAddress bda = 0;
    uint8_t *mapped = NULL;
    uint64_t slabs = 0, syncs = 0, skips = 0, pages = 0, hot = 0;

    /* 1. Untracked slab fallback (dirty_span == NULL): cross-sub sync + mid-sub chunk() skip */
    g_mock_tracked = 0;
    memset(g_guest, 0x11, sizeof g_guest);
    assert(vka_shadow_alloc((uintptr_t)g_guest, (uintptr_t)g_guest + sizeof g_guest, &buf, &mem, &bda, &mapped) == 1);
    vka_shadow_begin_sub();
    vka_shadow_note_read((uint64_t)(uintptr_t)g_guest, 8192);
    memset(g_guest, 0x22, 4096);
    vka_shadow_sync_pre();
    assert(mapped[0] == 0x22);
    vka_shadow_stats(&slabs, &syncs, &skips, &pages, &hot);
    assert(slabs == 1 && pages == 2 && hot == 0);
    /* Mid-submission chunk() split must NOT re-copy already-synced pages */
    vka_shadow_sync_pre();
    uint64_t pages_after_split = 0;
    vka_shadow_stats(NULL, NULL, NULL, &pages_after_split, NULL);
    assert(pages_after_split == pages);
    /* Next submission copies updated data */
    vka_shadow_begin_sub();
    memset(g_guest, 0x33, 4096);
    vka_shadow_sync_pre();
    assert(mapped[0] == 0x33);

    /* 2. Lazy dirty_span bind + global clock fast-path */
    g_mock_tracked = 1;
    vka_shadow_begin_sub();
    vka_shadow_sync_pre(); /* lazily binds dirty_span, protects chunk 0 */
    assert(g_mock_protect_calls >= 1);
    assert(g_mock_prot[0] == 1);

    vka_shadow_stats(NULL, NULL, &skips, &pages, NULL);
    uint64_t skips0 = skips, pages0 = pages;
    vka_shadow_begin_sub();
    vka_shadow_sync_pre();
    vka_shadow_stats(NULL, NULL, &skips, &pages, NULL);
    assert(skips == skips0 + 1);
    assert(pages == pages0);

    /* 3. Bounds-limited partial dirty copy + COLD -> HOT after 4 dirty submissions */
    uint64_t prot_before_hot = g_mock_protect_calls;
    for (int sub = 0; sub < 4; sub++) {
        vka_shadow_begin_sub();
        guest_cpu_write(0, (uint8_t)(0x40 + sub));
        uint64_t p_before = 0;
        vka_shadow_stats(NULL, NULL, NULL, &p_before, NULL);
        vka_shadow_sync_pre();
        uint64_t p_after = 0;
        vka_shadow_stats(NULL, NULL, NULL, &p_after, &hot);
        assert(mapped[0] == (uint8_t)(0x40 + sub));
        assert(p_after - p_before == 1); /* page 1 in same chunk skipped by bounds_since */
    }
    assert(hot == 1);
    assert(g_mock_protect_calls == prot_before_hot + 3); /* 4th dirty sub stops calling protect */

    /* 4. HOT chunk skips mid-submission chunk() splits, copies once per submission, cools after 60 */
    uint64_t p_hot0 = 0;
    vka_shadow_stats(NULL, NULL, NULL, &p_hot0, NULL);
    vka_shadow_sync_pre(); /* same submission -> skip */
    uint64_t p_hot1 = 0;
    vka_shadow_stats(NULL, NULL, NULL, &p_hot1, NULL);
    assert(p_hot1 == p_hot0);

    uint64_t prot_before_cool = g_mock_protect_calls;
    for (int sub = 0; sub < 60; sub++) {
        vka_shadow_begin_sub();
        vka_shadow_sync_pre();
    }
    vka_shadow_stats(NULL, NULL, NULL, NULL, &hot);
    assert(hot == 0);
    assert(g_mock_protect_calls == prot_before_cool + 1);
    assert(g_mock_prot[0] == 1);

    /* 5. sync_post calls dm_guest_write_prepare BEFORE copying shadow -> guest */
    uint64_t prep_before = g_mock_write_prep_calls;
    g_mock_prot[2] = 1;
    vka_shadow_begin_sub();
    vka_shadow_note_write((uint64_t)(uintptr_t)(g_guest + 2 * 4096), 4096);
    assert(vka_shadow_commit(10) == 1);
    memset(mapped + 2 * 4096, 0x7a, 4096);
    vka_shadow_sync_post(10);
    assert(g_mock_write_prep_calls > prep_before);
    assert(g_mock_prot[2] == 0);
    assert(g_guest[2 * 4096] == 0x7a);

    /* The coherent default never flushes or invalidates. */
    assert(g_mock_flush_calls == 0 && g_mock_inval_calls == 0);
    vka_shadow_free_seg((uintptr_t)g_guest, (uintptr_t)g_guest + sizeof g_guest, buf, mem, mapped, 1);
    vka_shadow_stats(&slabs, NULL, NULL, NULL, &hot);
    assert(slabs == 0 && hot == 0);

    /* 6. Cached, not coherent: the whole slab is flushed after its first fill, each sync_pre's copies once
       at its end (runs merged), and sync_post invalidates what it reads, in whole atoms. */
    g_mock_cached = 1;
    g_mock_tracked = 0;
    memset(g_guest, 0x55, sizeof g_guest);
    assert(vka_shadow_alloc((uintptr_t)g_guest, (uintptr_t)g_guest + sizeof g_guest, &buf, &mem, &bda, &mapped) == 1);
    assert(g_mock_flush_calls == 1 && g_mock_nflushed == 1);
    assert(g_mock_flushed[0].memory == mem && g_mock_flushed[0].offset == 0 && g_mock_flushed[0].size == VK_WHOLE_SIZE);
    assert(mapped[0] == 0x55);

    g_mock_nflushed = 0;
    vka_shadow_begin_sub();
    vka_shadow_note_read((uint64_t)(uintptr_t)(g_guest + 4096), 2 * 4096);
    memset(g_guest + 4096, 0x66, 2 * 4096);
    vka_shadow_sync_pre();
    assert(mapped[4096] == 0x66 && mapped[3 * 4096 - 1] == 0x66);
    assert(g_mock_flush_calls == 2 && g_mock_nflushed == 1);
    assert(g_mock_flushed[0].memory == mem && g_mock_flushed[0].offset == 4096 && g_mock_flushed[0].size == 2 * 4096);
    vka_shadow_sync_pre(); /* nothing new: no flush call */
    assert(g_mock_flush_calls == 2);

    /* A new submission copies the active pages again; the last page's range runs to the end of the
       allocation; both go out in one call. */
    g_mock_nflushed = 0;
    vka_shadow_begin_sub();
    vka_shadow_note_read((uint64_t)(uintptr_t)(g_guest + TEST_BYTES - 4096), 4096);
    vka_shadow_sync_pre();
    assert(g_mock_flush_calls == 3 && g_mock_nflushed == 2);
    assert(g_mock_flushed[0].offset == 4096 && g_mock_flushed[0].size == 2 * 4096);
    assert(g_mock_flushed[1].offset == TEST_BYTES - 4096 && g_mock_flushed[1].size == VK_WHOLE_SIZE);

    /* A GPU write of 10 bytes at offset 100 is read back through one invalidated atom [64, 128). */
    vka_shadow_begin_sub();
    vka_shadow_note_write((uint64_t)(uintptr_t)(g_guest + 100), 10);
    assert(vka_shadow_commit(20) == 1);
    memset(mapped + 100, 0x77, 10);
    vka_shadow_sync_post(20);
    assert(g_mock_inval_calls == 1 && g_mock_ninvalidated == 1);
    assert(g_mock_invalidated[0].memory == mem && g_mock_invalidated[0].offset == 64 && g_mock_invalidated[0].size == 64);
    assert(g_guest[100] == 0x77 && g_guest[109] == 0x77 && g_guest[110] == 0x55);

    vka_shadow_free_seg((uintptr_t)g_guest, (uintptr_t)g_guest + sizeof g_guest, buf, mem, mapped, 1);
    return 0;
}
"""

    @unittest.skipUnless(NDK_CC.is_file(), "Android NDK clang not found")
    def test_ndk_link_shadow_v2_symbols(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            test_c = tmp_dir / "shadow_ndk_link.c"
            out_elf = tmp_dir / "shadow_ndk_link"
            test_c.write_text(self._shadow_v2_test_c(), encoding="utf-8")
            cmd = [
                str(NDK_CC),
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror=implicit-function-declaration",
                "-std=gnu11",
                "-DVKA_SHADOW_HOST_TEST",
                "-DVK_NO_PROTOTYPES=1",
                f"-I{ROOT / 'third_party' / 'vulkan-headers' / 'include'}",
                f"-I{VKA_DIR}",
                f"-I{ROOT / 'engine' / 'gfx' / 'nvn'}",
                str(VKA_DIR / "vka_shadow.c"),
                str(test_c),
                "-o",
                str(out_elf),
            ]
            res = subprocess.run(cmd, capture_output=True, text=True, check=False)
            self.assertEqual(res.returncode, 0, f"NDK link failed:\n{res.stdout}\n{res.stderr}")
            self.assertTrue(out_elf.is_file())

    @unittest.skipUnless(HOST_CC is not None, "No host C compiler installed")
    def test_host_shadow_v2_behavior(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            test_c = tmp_dir / "shadow_host_test.c"
            exe = tmp_dir / ("shadow_host_test.exe" if os.name == "nt" else "shadow_host_test")
            test_c.write_text(self._shadow_v2_test_c(), encoding="utf-8")
            cmd = [
                HOST_CC,
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror=implicit-function-declaration",
                "-std=gnu11",
                "-DVKA_SHADOW_HOST_TEST",
                "-DVK_NO_PROTOTYPES=1",
                f"-I{ROOT / 'third_party' / 'vulkan-headers' / 'include'}",
                f"-I{VKA_DIR}",
                f"-I{ROOT / 'engine' / 'gfx' / 'nvn'}",
                str(VKA_DIR / "vka_shadow.c"),
                str(test_c),
                "-lpthread",
                "-o",
                str(exe),
            ]
            comp = subprocess.run(cmd, capture_output=True, text=True, check=False)
            self.assertEqual(comp.returncode, 0, f"host shadow v2 compile failed:\n{comp.stdout}\n{comp.stderr}")
            run = subprocess.run([str(exe)], capture_output=True, text=True, check=False)
            self.assertEqual(run.returncode, 0, f"host shadow v2 test failed:\n{run.stdout}\n{run.stderr}")


if __name__ == "__main__":
    unittest.main()
