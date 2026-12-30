"""Core Runtime hardening verification: rt-config expansion, g_ft range cleanup,
idle co-op panel pacing fix, and conformance soak plateau/slope check."""

from pathlib import Path
import json
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest

if __package__:
    from .native_tools import NDK_CLANG
else:
    from native_tools import NDK_CLANG

ROOT = Path(__file__).resolve().parents[1]
OWNED_C_FILES = (
    "engine/gfx/vk_android/vka_rt_config.c",
    "engine/gfx/vk_android/vka_present.c",
)


class CoreRtSyntaxCompileTests(unittest.TestCase):
    @unittest.skipUnless(NDK_CLANG is not None, "Android NDK clang required")
    def test_ndk_syntax_compile_with_and_without_rt_config(self) -> None:
        with tempfile.TemporaryDirectory(prefix="core-rt-inc-") as td:
            gen_inc = Path(td)
            shutil.copyfile(
                ROOT / "engine/peanuts/profile/game_profile_generic.h",
                gen_inc / "game_profile.h",
            )
            shutil.copyfile(
                ROOT / "engine/peanuts/profile/vk_prewarm_seed_generic.h",
                gen_inc / "vk_prewarm_seed.h",
            )

            base_includes = [
                f"-I{gen_inc}",
                f"-I{ROOT / 'engine/peanuts/profile'}",
                f"-I{ROOT / 'engine/gfx/nvn/include'}",
                f"-I{ROOT / 'third_party/vulkan-headers/include'}",
                f"-I{ROOT / 'engine/host'}",
            ]
            c_paths = [str(ROOT / rel) for rel in OWNED_C_FILES]

            variants = [
                ("without_rt_config_coop_on", ["-DNX_COOP_VENDOR=1"]),
                ("without_rt_config_coop_off", ["-DNX_COOP_VENDOR=0"]),
                (
                    "with_rt_config_coop_on",
                    ["-DPN_HAS_RT_CONFIG=1", f"-I{ROOT / 'engine/include'}", "-DNX_COOP_VENDOR=1"],
                ),
            ]
            for label, extra_flags in variants:
                with self.subTest(variant=label):
                    cmd = [
                        str(NDK_CLANG),
                        "-fsyntax-only",
                        "-Wall",
                        "-Wno-unused-function",
                        "-Wno-format",
                        "-D_GNU_SOURCE",
                        *extra_flags,
                        *base_includes,
                        *c_paths,
                    ]
                    res = subprocess.run(cmd, capture_output=True, text=True)
                    self.assertEqual(
                        res.returncode,
                        0,
                        f"{label} failed:\nSTDOUT:\n{res.stdout}\nSTDERR:\n{res.stderr}",
                    )


class CoreRtStructuralTests(unittest.TestCase):
    def test_ub_hazard_checks_texel_buffers_under_every_rule_mask(self) -> None:
        draw_c = (ROOT / "engine/gfx/vk_android/vka_draw.c").read_text(encoding="utf-8")
        m = re.search(r"static int ub_hazard\(.*?\n\}", draw_c, re.DOTALL)
        self.assertIsNotNone(m)
        self.assertIn("if (texel && r[i].tid && tbuf_overlaps(&r[i]))", m.group(0))
        self.assertNotIn("keep", m.group(0))

    def test_vka_rt_config_expansion_and_no_env(self) -> None:
        vka_h = (ROOT / "engine/gfx/vk_android/vka.h").read_text(encoding="utf-8")
        rt_c = (ROOT / "engine/gfx/vk_android/vka_rt_config.c").read_text(encoding="utf-8")

        self.assertIn("struct PnEngineConfig;", vka_h)
        self.assertIn("struct PnLiveControls;", vka_h)
        self.assertNotIn('#include "pn_engine_config.h"', vka_h)
        for decl in (
            "void vka_rt_config_init(uint32_t baseline, uint64_t holds_mask);",
            "int vka_rt_config_gpu_floor_beat_default(void);",
            "const struct PnEngineConfig *vka_rt_cfg(void);",
            "struct PnLiveControls *vka_rt_live(void);",
            "int vka_rt_epoch_active(uint32_t gate_id);",
        ):
            self.assertIn(decl, vka_h)

        for needle in (
            "static struct PnEngineConfig g_pn_cfg;",
            "static struct PnLiveControls g_pn_live;",
            "pn_live_controls_init(&g_pn_live);",
            "const struct PnEngineConfig *vka_rt_cfg(void)",
            "struct PnLiveControls *vka_rt_live(void)",
        ):
            self.assertIn(needle, rt_c)

        reads = (ROOT / "crates/rt-vk-backend/src/runtime_config.rs").read_text(encoding="utf-8")
        for needle in ("fn vka_rt_epoch_active(", "pn_epoch_active(", "fn vka_rt_config_gpu_floor_beat_default("):
            self.assertIn(needle, reads)

        lint_res = subprocess.run(
            [
                sys.executable,
                str(ROOT / "scripts/check_no_hotpath_env.py"),
                "--paths",
                "engine/gfx/vk_android/vka_rt_config.c",
            ],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
        )
        self.assertEqual(lint_res.returncode, 0, lint_res.stdout + lint_res.stderr)

    def test_a_finalized_pools_textures_leave_the_flush_table(self) -> None:
        # what leaves: crates/rt-nvn/src/flushed_textures.rs a_pool_that_goes_takes_its_own_textures
        pools = (ROOT / "crates/rt-nvn/src/host/pools.rs").read_text(encoding="utf-8")
        end = pools[pools.index("fn finalize("):]
        end = end[: end.index("\n}\n")]
        self.assertLess(
            end.index("drop(using);"),
            end.index("pn_nvn_ft_forget_pool("),
            "the textures must leave after the readers' lock is free again",
        )

    def test_idle_coop_local_play_fix(self) -> None:
        coop = (ROOT / "crates/rt-horizon/src/host_os/coop.rs").read_text(encoding="utf-8")
        present_c = (ROOT / "engine/gfx/vk_android/vka_present.c").read_text(encoding="utf-8")

        body = coop[coop.index("fn dm_coop_active_play()"):]
        body = body[:body.index("\n}\n")]
        self.assertIn("dm_coop_node_made()", body)
        self.assertNotIn("dm_coop_node()", body)
        for state in ("AP_CREATED", "STATION_CONNECTED", "ROLE_HOST", "ROLE_JOIN"):
            self.assertIn(state, body)

        self.assertIn("int dm_coop_active_play(void) __attribute__((weak));", present_c)
        m_lp = re.search(r"static int local_play\(void\)\s*\{.*?\n\}", present_c, re.DOTALL)
        self.assertIsNotNone(m_lp, "local_play() missing in vka_present.c")
        lp_body = m_lp.group(0)
        self.assertIn("if (&dm_coop_active_play) return dm_coop_active_play();", lp_body)
        self.assertIn("dm_coop_node_made", lp_body)

    def test_option_a_mali_ts_soak_and_sw_bcn_rt(self) -> None:
        vka_h = (ROOT / "engine/gfx/vk_android/vka.h").read_text(encoding="utf-8")
        exec_c = (ROOT / "engine/gfx/vk_android/vka_exec.c").read_text(encoding="utf-8")
        draw_c = (ROOT / "engine/gfx/vk_android/vka_draw.c").read_text(encoding="utf-8")
        tf_c = (ROOT / "engine/gfx/vk_android/vka_tf.c").read_text(encoding="utf-8")

        # 1. Missing queue timestamps logged as optional feature via VLOG (query pool creation still a [RED] line).
        times = (ROOT / "crates/rt-vk-backend/src/exec/times.rs").read_text(encoding="utf-8")
        self.assertIn(
            'h.log("GPU time: the queue has no timestamps (optional hardware feature unavailable; GPU timing disabled)"',
            times,
        )
        self.assertNotIn('h.red("GPU time: the queue has no timestamps', times)
        self.assertIn('h.red("GPU time: no timestamp query pool"', times)

        # 2. vka_rp_flush_wait declaration + safe mid-submission host-read flush/wait/reopen.
        self.assertIn("int vka_rp_flush_wait(void);", vka_h)
        m_fw = re.search(r"int vka_rp_flush_wait\(void\) \{.*?\n\}", exec_c, re.DOTALL)
        self.assertIsNotNone(m_fw, "vka_rp_flush_wait() missing in vka_exec.c")
        fw_body = m_fw.group(0)
        for needle in (
            "if (!g_cb || vka_hung()) return 0;",
            "VK_ACCESS_TRANSFER_WRITE_BIT",
            "VK_ACCESS_HOST_READ_BIT",
            "VK_PIPELINE_STAGE_TRANSFER_BIT",
            "VK_PIPELINE_STAGE_HOST_BIT",
            "vka_gbar_settle(g_cb);",
            "vka_enc_stop();",
            "vka_up_flush();",
            "vka_up_throttle();",
            "vka_tex_gw_part();",
            "vka_shadow_sync_pre();",
            "vka_submit_fence(g_cb, 0, g_sync_fence, gate_take())",
            "pn_vkb_part_wait(r, sync_fence_step, vka_done, vka_hung, vka_queue_idle, vka_gpu_stuck)",
            'VRED_ONCE("mid-submission sync wait failed: %d", r);',
            "g_sync_fence = VK_NULL_HANDLE;",
            # after a failed wait the caller goes on in another command buffer, or in none
            "if (vk.vkAllocateCommandBuffers(V.dev, &ai, &g_cb)) {\n            g_cb = VK_NULL_HANDLE;\n            vka_draw_cb_switch(VK_NULL_HANDLE);",
            "vka_enc_start(g_cb);",
            "vka_gbar_cb(g_cb);",
            "vka_draw_cb_switch(g_cb);",
            "vka_dyn_invalidate();",
        ):
            self.assertIn(needle, fw_body)

        # 3. perf.soak warmup wall-time + frame floor.
        soak_body = self.soak()
        for needle in (
            "const WARMUP_FRAMES: u32 = 32;",
            "const WARMUP: u64 = 1_500_000_000;",
            "let mut warming = monotonic();",
            "frames >= WARMUP_FRAMES && now - warming >= WARMUP",
            "if frames - m.frames < least || elapsed < seconds { continue; }",
            "Some(m) => ((monotonic() - m.at) as f64 / 1e6, frames - m.frames),",
            "if measured.is_some() && count > 0 {",
        ):
            self.assertIn(needle, soak_body)

        # 4. Universal SW-BCn render target shadow attach + batched flush + 2D/3D upload.
        self.assertIn("uint32_t lv, l0, nl, bw, bh, mw, mh;", draw_c)
        self.assertIn("uint8_t sw_bcn, nbpb;", draw_c)
        m_att = re.search(r"static VkImageView bcrt_attach\(.*?\n\}", draw_c, re.DOTALL)
        self.assertIsNotNone(m_att, "bcrt_attach() missing in vka_draw.c")
        att_body = m_att.group(0)
        for needle in (
            "int sw_bcn = !bc_fmt(&im->f) && pn_bcn_is_nvn_format(im->d.format);",
            "nbpb = nvn_fmt_bpb(im->d.format, &nbw, &nbh);",
            "!(im->usage & VK_IMAGE_USAGE_TRANSFER_DST_BIT)",
            "!(sh->usage & VK_IMAGE_USAGE_TRANSFER_SRC_BIT)",
            "if (!sw_bcn) {",
            "block-compressed render target (sw-bcn)",
        ):
            self.assertIn(needle, att_body)

        m_fl = re.search(r"static void bcrt_flush\(void\) \{.*?\n\}", draw_c, re.DOTALL)
        self.assertIsNotNone(m_fl, "bcrt_flush() missing in vka_draw.c")
        fl_body = m_fl.group(0)
        for needle in (
            "if (R.bc[k].sw_bcn)",
            "vk.vkCmdCopyImageToBuffer(g_cb, R.bc[k].sh->img, VK_IMAGE_LAYOUT_GENERAL, rb_span[k].buf, 1, &rb_copy);",
            "if (n_sw > 0 && vka_rp_flush_wait())",
            "pn_bcn_decode_pitched(R.bc[k].im->d.format, R.bc[k].mw, R.bc[k].mh, R.bc[k].nl,",
            "int is3d = R.bc[k].im->d.target == NVN_TEXTURE_TARGET_3D;",
            "vk.vkCmdCopyBufferToImage(g_cb, up_span.buf, R.bc[k].im->img, VK_IMAGE_LAYOUT_GENERAL, 1, &up_copy);",
            "if (g_cb) vka_barrier(g_cb);",
        ):
            self.assertIn(needle, fl_body)
        self.assertIn("if (!vka_rp_cb()) return;", tf_c)

        # 5. CR=0 check + NDK clang -c compile check on modified C files.
        for rel in (
            "engine/gfx/vk_android/vka.h",
            "engine/gfx/vk_android/vka_exec.c",
            "engine/gfx/vk_android/vka_draw.c",
            "engine/gfx/vk_android/vka_tf.c",
            "tests/test_core_rt_fixes.py",
        ):
            self.assertEqual((ROOT / rel).read_bytes().count(b"\r"), 0, f"CR bytes found in {rel}")

        if NDK_CLANG is None:
            self.skipTest("Android NDK clang required")

        with tempfile.TemporaryDirectory(prefix="opt-a-ndk-") as td:
            td_path = Path(td)
            gen_inc = td_path / "inc"
            obj_dir = td_path / "obj"
            gen_inc.mkdir()
            obj_dir.mkdir()
            shutil.copyfile(ROOT / "engine/peanuts/profile/game_profile_generic.h", gen_inc / "game_profile.h")
            shutil.copyfile(ROOT / "engine/peanuts/profile/vk_prewarm_seed_generic.h", gen_inc / "vk_prewarm_seed.h")
            flags = [
                str(NDK_CLANG),
                "-c",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Wno-missing-field-initializers",
                "-Wno-unused-function",
                "-Wno-format",
                "-Werror=implicit-function-declaration",
                "-std=gnu11",
                "-D__ANDROID__",
                "-D_GNU_SOURCE",
                "-DPN_HAS_RT_GPU_HAL=1",
                "-DPN_HAS_RT_CONFIG=1",
                f"-I{gen_inc}",
                f"-I{ROOT / 'engine/peanuts/profile'}",
                f"-I{ROOT / 'engine/include'}",
                f"-I{ROOT / 'engine/gfx/nvn/include'}",
                f"-I{ROOT / 'third_party/vulkan-headers/include'}",
                f"-I{ROOT / 'engine/gfx/vk_android'}",
                f"-I{ROOT / 'engine/gfx'}",
                f"-I{ROOT / 'engine/gfx/nvn'}",
                f"-I{ROOT / 'engine/peanuts'}",
                f"-I{ROOT / 'engine/host'}",
            ]
            for rel in (
                "engine/gfx/vk_android/vka_exec.c",
                "engine/gfx/vk_android/vka_draw.c",
                "engine/gfx/vk_android/vka_tf.c",
            ):
                obj = obj_dir / (Path(rel).name + ".o")
                res = subprocess.run(flags + [str(ROOT / rel), "-o", str(obj)], capture_output=True, text=True)
                self.assertEqual(res.returncode, 0, f"NDK compile failed for {rel}:\n{res.stdout}\n{res.stderr}")
                self.assertTrue(obj.is_file())

    def soak(self) -> str:
        """perf.soak's source, on one line"""
        src = (ROOT / "crates/rt-vk-backend/src/diag/host/conformance/passes.rs").read_text(encoding="utf-8")
        return " ".join(src[src.index("const DRAWS: u32 = 1000;"):].split())

    def test_conformance_soak_plateau_and_slope(self) -> None:
        body = self.soak()
        for needle in (
            "elapsed >= seconds * 0.5",
            "m.middle = Some(resident())",
            "let warmup = ",
            "let (plateau, slope, delta) = (middle - base, at_end - middle, at_end - base);",
            "timed_out || slope > 2.0 || delta > 12.0",
            "warmup_rss={warmup:.2} MiB plateau_rss={plateau:.2} MiB slope_rss={slope:.2} MiB",
            # it measures again while the memory still settles, at most eight times
            "if resident() - m.middle.unwrap_or(0.0) <= 2.0 || rounds > 8 { break; } measured = None; warming = now;",
        ):
            self.assertIn(needle, body)
        self.assertNotIn("delta > 4.0", body)


if __name__ == "__main__":
    unittest.main()
