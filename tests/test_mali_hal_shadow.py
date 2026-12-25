from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, NDK_CLANG, NDK_NM, host_hal_lib
else:
    from native_tools import HOST_CC, NDK_CLANG, NDK_NM, host_hal_lib

ROOT = Path(__file__).resolve().parents[1]
VKA_DIR = ROOT / "engine" / "gfx" / "vk_android"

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
    "tests/native/t_hal_bcn.c",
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
        self.assertIn("pn_hal_memory_sample(false).total", dev_src)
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
        # a joined slab is filled from the guest's memory: what the GPU wrote is copied back first, once the queue is idle
        due = mem_src[mem_src.index("void vka_mem_join_due(void) {"):]
        steps = [due.index(s) for s in ("if (!idle) return;", "vka_shadow_sync_post(UINT64_MAX);", "join_shadow(k0, b)")]
        self.assertEqual(steps, sorted(steps))

        exec_src = (VKA_DIR / "vka_exec.c").read_text(encoding="utf-8")
        for sym in (
            "vka_shadow_begin_sub()",
            "vka_shadow_sync_pre()",
            "vka_shadow_mark_pending(",
            "vka_shadow_commit(",
            "vka_shadow_discard()",
            ".shadow_done = vka_shadow_sync_post",
            ".shadow_reads = vka_shadow_note_read",  # the copies are crates/rt-vk-backend's, which calls both
            ".shadow_writes = vka_shadow_note_write",
        ):
            self.assertIn(sym, exec_src)

        hal_h = (VKA_DIR / "vka_hal.h").read_text(encoding="utf-8")
        for sym in (
            "vka_shadow_begin_sub(void);",
            "vka_shadow_cap_prepare(void);",
            "vka_shadow_cap_page(",
            "vka_shadow_replay_reset(void);",
            "vka_shadow_stats(",
        ):
            self.assertIn(sym, hal_h)
        draw_src = (VKA_DIR / "vka_draw.c").read_text(encoding="utf-8")
        self.assertIn("vka_shadow_note_write(dst, sz);", draw_src)

        shadow_src = (VKA_DIR / "vka_shadow.c").read_text(encoding="utf-8")
        for sym in (
            "vka_hal_shadow_cached()",
            "SH_LIVE(shadow_cached)",
            ".guest_write = dm_guest_write_prepare",
            "vk.vkFlushMappedMemoryRanges",
            "vk.vkInvalidateMappedMemoryRanges",
            "nonCoherentAtomSize",
        ):
            self.assertIn(sym, shadow_src)
        # the rules are the crate's, with its own tests (memory/shadow/tests.rs) and the C they were (test_shadow_old_c.py)
        shadow_rs = (ROOT / "crates/rt-vk-backend/src/memory/shadow.rs").read_text(encoding="utf-8")
        for sym in ("span", "now", "protect", "since_span", "bounds_since"):
            self.assertIn(f"dirty::pn_mem_dirty_{sym}(", shadow_rs)

        # A storage buffer the shader writes (DMSH_VK_BF_RW): its stores are copied back to guest memory on ShadowBufferPool, when it is bound with a size (test_sb_gw.py has the ranges)
        draw_src = (VKA_DIR / "vka_draw.c").read_text(encoding="utf-8")
        self.assertIn("if (r[i].size) vka_shadow_note_write(r[i].addr, gw_bytes);", draw_src)

        tex_src = (VKA_DIR / "vka_tex.c").read_text(encoding="utf-8")
        for sym in (
            "vka_bcn_is_nvn(",
            "vka_hal_bcn_needs_fallback(",
            ".storage_written = vka_shadow_note_write,",
        ):
            self.assertIn(sym, tex_src)
        back = (ROOT / "crates/rt-vk-backend/src/texture/write_back.rs").read_text(encoding="utf-8")
        self.assertEqual(back.count("(self.host.storage_written)("), 2)

    @unittest.skipUnless(NDK_CLANG is not None, "Android NDK clang not found")
    def test_ndk_compile_all_touched_c_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            inc_dir = tmp_dir / "inc"
            obj_dir = tmp_dir / "obj"
            inc_dir.mkdir()
            obj_dir.mkdir()
            shutil.copyfile(ROOT / "engine" / "peanuts" / "profile" / "game_profile_generic.h", inc_dir / "game_profile.h")

            base_flags = [
                str(NDK_CLANG),
                "-c",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Wno-missing-field-initializers",
                "-Werror=implicit-function-declaration",
                "-std=gnu11",
                "-D__ANDROID__",
                "-D_GNU_SOURCE",
                "-DPN_HAS_RT_GPU_HAL=1",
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

            if NDK_NM and NDK_NM.is_file():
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
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            test_c = ROOT / "tests/native/t_hal_bcn.c"
            exe = tmp_dir / ("host_test.exe" if os.name == "nt" else "host_test")
            # vka_hal.c has no C classification and vka_bcn_fallback.c no decoder of their own: link the host build of the Rust core (rt-gpu-hal and rt-texture in rt-host)
            hal_lib = host_hal_lib()
            cmd = [
                HOST_CC,
                "-O2",
                "-Wall",
                "-Wextra",
                "-DVKA_HAL_HOST_TEST",
                "-DVKA_BCN_HOST_TEST",
                "-DPN_HAS_RT_GPU_HAL=1",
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


if __name__ == "__main__":
    unittest.main()
