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

ROOT = Path(__file__).resolve().parents[1]
NDK_CLANG = Path(
    r"D:\David\Development\OpenSource\devenv\android-sdk\ndk\28.2.13676358"
    r"\toolchains\llvm\prebuilt\windows-x86_64\bin\aarch64-linux-android33-clang.cmd"
)

OWNED_C_FILES = (
    "engine/gfx/vk_android/vka_rt_config.c",
    "engine/gfx/nvn/hle_nvn.c",
    "engine/gfx/vk_android/vka_present.c",
    "engine/gfx/vk_android/vka_conformance.c",
    "engine/host/hle_coop.c",
)


class CoreRtSyntaxCompileTests(unittest.TestCase):
    @unittest.skipUnless(NDK_CLANG.is_file(), "Android NDK clang required")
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
                f"-I{ROOT / 'engine/peanuts/coop'}",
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
            "int vka_rt_epoch_active(uint32_t gate_id)",
            "pn_epoch_active(",
            "int vka_rt_config_gpu_floor_beat_default(void)",
        ):
            self.assertIn(needle, rt_c)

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

    def test_hle_nvn_ft_del_range_cleanup(self) -> None:
        src = (ROOT / "engine/gfx/nvn/hle_nvn.c").read_text(encoding="utf-8")

        m_fn = re.search(
            r"static void ft_del_range\(const void \*base, size_t size\)\s*\{.*?\n\}",
            src,
            re.DOTALL,
        )
        self.assertIsNotNone(m_fn, "ft_del_range() definition missing")
        fn_body = m_fn.group(0)
        self.assertIn("if (!base || !size) return;", fn_body)
        self.assertIn("uintptr_t", fn_body)
        self.assertIn("pthread_mutex_lock(&g_ft_mu);", fn_body)
        self.assertIn("pthread_mutex_unlock(&g_ft_mu);", fn_body)
        self.assertIn("g_ft[i] = g_ft[--g_nft];", fn_body)
        self.assertIn("m0 < b1 && b0 < m1", fn_body)

        m_fin = re.search(
            r"NVN\(nvnMemoryPoolFinalize, void, NVNmemoryPool \*p\)\s*\{.*?\n\}",
            src,
            re.DOTALL,
        )
        self.assertIsNotNone(m_fin, "nvnMemoryPoolFinalize() missing")
        fin_body = m_fin.group(0)
        self.assertIn("ft_del_range(", fin_body)
        self.assertLess(
            fin_body.index("pthread_rwlock_unlock(&g_pl_use);"),
            fin_body.index("ft_del_range("),
            "ft_del_range must run after releasing g_pl_use",
        )

    def test_idle_coop_local_play_fix(self) -> None:
        coop_c = (ROOT / "engine/host/hle_coop.c").read_text(encoding="utf-8")
        present_c = (ROOT / "engine/gfx/vk_android/vka_present.c").read_text(encoding="utf-8")

        m_coop = re.search(
            r"int dm_coop_active_play\(void\)\s*\{.*?\n\}",
            coop_c,
            re.DOTALL,
        )
        self.assertIsNotNone(m_coop, "dm_coop_active_play() missing in hle_coop.c")
        coop_body = m_coop.group(0)
        self.assertIn("dm_coop_node_made()", coop_body)
        self.assertNotIn("dm_coop_node()", coop_body)
        self.assertIn("COOP_LS_AP_CREATED", coop_body)
        self.assertIn("COOP_LS_STATION_CONNECTED", coop_body)
        self.assertIn("COOP_ROLE_HOST", coop_body)
        self.assertIn("COOP_ROLE_JOIN", coop_body)
        self.assertIn("#else\nint dm_coop_active_play(void) { return 0; }", coop_c)

        self.assertIn("int dm_coop_active_play(void) __attribute__((weak));", present_c)
        m_lp = re.search(r"static int local_play\(void\)\s*\{.*?\n\}", present_c, re.DOTALL)
        self.assertIsNotNone(m_lp, "local_play() missing in vka_present.c")
        lp_body = m_lp.group(0)
        self.assertIn("if (&dm_coop_active_play) return dm_coop_active_play();", lp_body)
        self.assertIn("dm_coop_node_made", lp_body)

    def test_conformance_soak_plateau_and_slope(self) -> None:
        src = (ROOT / "engine/gfx/vk_android/vka_conformance.c").read_text(encoding="utf-8")
        m_soak = re.search(
            r"static conf_status_t run_perf_soak\(.*?\n\}",
            src,
            re.DOTALL,
        )
        self.assertIsNotNone(m_soak, "run_perf_soak() missing")
        body = m_soak.group(0)

        for needle in (
            "WARMUP_FRAMES = 32",
            "el >= target_sec * 0.5",
            "rss_mid = conf_rss_mb()",
            "warmup_rss =",
            "plateau_rss =",
            "slope_rss =",
            "timed_out || slope_rss > 2.0 || out->rss_delta_mb > 12.0",
            "warmup_rss=%.2f MiB plateau_rss=%.2f MiB slope_rss=%.2f MiB",
        ):
            self.assertIn(needle, body)
        self.assertNotIn("out->rss_delta_mb > 4.0", body)

    def test_tbdr_no_midpass_split_and_runtime_dual_src(self) -> None:
        hal_h = (ROOT / "engine/gfx/vk_android/vka_hal.h").read_text(encoding="utf-8")
        hal_c = (ROOT / "engine/gfx/vk_android/vka_hal.c").read_text(encoding="utf-8")
        exec_c = (ROOT / "engine/gfx/vk_android/vka_exec.c").read_text(encoding="utf-8")
        spv_c = (ROOT / "engine/gfx/vk_android/vka_spvpatch.c").read_text(encoding="utf-8")
        shader_c = (ROOT / "engine/gfx/vk_android/vka_shader.c").read_text(encoding="utf-8")
        draw_c = (ROOT / "engine/gfx/vk_android/vka_draw.c").read_text(encoding="utf-8")

        self.assertIn("PN_QUIRK_NO_MIDPASS_SPLIT", hal_h)
        self.assertIn("vka_hal_no_midpass_split", hal_h)
        self.assertIn("PN_QUIRK_NO_MIDPASS_SPLIT", hal_c)
        self.assertIn("vka_hal_no_midpass_split()", exec_c)
        self.assertIn("vka_spv_dual_src", spv_c)
        self.assertIn("vka_shader_has_dual", shader_c)
        self.assertIn("vka_shader_has_dual((vka_shader *)fs)", draw_c)

        compile_db = ROOT / "app/.cxx/RelWithDebInfo/1b411p47/arm64-v8a/compile_commands.json"
        if not compile_db.exists():
            self.skipTest("compile_commands.json not present")
        entries = json.loads(compile_db.read_text(encoding="utf-8"))
        for target in ("vka_hal.c", "vka_exec.c", "vka_spvpatch.c", "vka_shader.c", "vka_draw.c"):
            ent = next(e for e in entries if e["file"].replace("\\", "/").endswith("/" + target))
            raw = [a.strip('"') for a in shlex.split(ent["command"], posix=False)]
            args = []
            skip = False
            for a in raw:
                if skip:
                    skip = False
                    continue
                if a == "-o":
                    skip = True
                    continue
                if a == "-c":
                    continue
                args.append(a)
            args.append("-fsyntax-only")
            res = subprocess.run(args, cwd=ent["directory"], capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, f"{target} failed:\n{res.stderr}")

    def test_depth_compare_op_always_when_depth_test_disabled(self) -> None:
        draw_c = (ROOT / "engine/gfx/vk_android/vka_draw.c").read_text(encoding="utf-8")
        m = re.search(
            r"uint32_t dt_on = \(uint32_t\)\(hd && d->ds\.dt\);.*?DY_SET1\(dc,\s*dc_op,",
            draw_c,
            re.DOTALL,
        )
        self.assertIsNotNone(m, "dt_on / dc_op guard missing in vka_draw.c")
        block = m.group(0)
        self.assertIn("!dt_on ? (uint32_t)VK_COMPARE_OP_ALWAYS", block)
        self.assertIn("DY_SET1(dt, dt_on,", block)
        self.assertIn("DY_SET1(dw, (uint32_t)(dt_on && d->ds.dw),", block)

    def test_nvn_bind_program_host_arena_and_cb_enabled(self) -> None:
        hle_c = (ROOT / "engine/gfx/nvn/hle_nvn.c").read_text(encoding="utf-8")
        progsnap_h = (ROOT / "engine/gfx/nvn/nvn_progsnap.h").read_text(encoding="utf-8")
        obj_h = (ROOT / "engine/gfx/nvn/nvn_obj.h").read_text(encoding="utf-8")

        self.assertIn("nvn_snap_arena_t", progsnap_h)
        self.assertIn("nvn_prog_snap_cached", progsnap_h)
        self.assertIn("uint8_t cb_disabled;", obj_h)

        bind_block = re.search(
            r"NVN\(nvnCommandBufferBindProgram,.*?\n\}",
            hle_c,
            re.DOTALL,
        )
        self.assertIsNotNone(bind_block, "nvnCommandBufferBindProgram missing in hle_nvn.c")
        self.assertIn("pk_bind_snap(g, key, &ok)", bind_block.group(0))
        self.assertIn("REC(c, OP_BIND_PROGRAM, p_bind_program)", bind_block.group(0))
        self.assertIn("o->cb_disabled", hle_c)
        self.assertIn(
            "NVN_NOPROTO(nvnCommandBufferSetCommandMemoryCallbackEnabled, void, NVNcommandBuffer *c, uint32_t on) { CB(c)->cb_disabled = !B(on); }",
            hle_c,
        )

    def test_android_execute_program_driver_fallback(self) -> None:
        gpu_driver = (ROOT / "app/src/main/java/dev/peanuts/app/GpuDriver.java").read_text(encoding="utf-8")
        game_act = (ROOT / "app/src/main/java/dev/peanuts/app/GameActivity.java").read_text(encoding="utf-8")
        prog_sw = (ROOT / "app/src/main/java/dev/peanuts/app/ProgramSwitchActivity.java").read_text(encoding="utf-8")
        main_act = (ROOT / "app/src/main/java/dev/peanuts/app/MainActivity.java").read_text(encoding="utf-8")

        self.assertIn("resolveChoice(", gpu_driver)
        self.assertIn("public static Info selected(Context c, String titleId, String fallbackTitleId)", gpu_driver)
        self.assertIn("driverFallbackId()", game_act)
        self.assertIn("peanuts_driver_fallback_id", game_act)
        self.assertIn("peanuts_driver_fallback_id", main_act)
        self.assertIn("switched.cardId", main_act)
        self.assertIn("final String token, paramFile, who, cardId;", prog_sw)


if __name__ == "__main__":
    unittest.main()
