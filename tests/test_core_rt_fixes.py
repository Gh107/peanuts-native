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
    "engine/gfx/nvn/nvn_pool.c",
    "engine/gfx/nvn/nvn_texture.c",
    "engine/gfx/nvn/nvn_program.c",
    "engine/gfx/nvn/nvn_record.c",
    "engine/gfx/nvn/nvn_cmdmem.c",
    "engine/gfx/vk_android/vka_present.c",
    "engine/gfx/vk_android/vka_conformance.c",
    "engine/host/hle_coop.c",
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
        tex_src = (ROOT / "engine/gfx/nvn/nvn_texture.c").read_text(encoding="utf-8")
        pool_src = (ROOT / "engine/gfx/nvn/nvn_pool.c").read_text(encoding="utf-8")

        m_fn = re.search(
            r"(?:static )?void ft_del_range\(const void \*base, size_t size\)\s*\{.*?\n\}",
            tex_src,
            re.DOTALL,
        )
        self.assertIsNotNone(m_fn, "ft_del_range() definition missing")
        fn_body = m_fn.group(0)
        self.assertIn("if (!base || !size) return;", fn_body)
        self.assertIn("uintptr_t", fn_body)
        self.assertIn("pthread_mutex_lock(&g_ft_mu);", fn_body)
        self.assertIn("pthread_mutex_unlock(&g_ft_mu);", fn_body)
        self.assertIn("ft_remove(i);", fn_body)
        self.assertIn("m0 < b1 && b0 < m1", fn_body)

        m_fin = re.search(
            r"NVN_SHARED\(nvnMemoryPoolFinalize, void, NVNmemoryPool \*p\)\s*\{.*?\n\}",
            pool_src,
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

    def test_option_a_mali_ts_soak_and_sw_bcn_rt(self) -> None:
        vka_h = (ROOT / "engine/gfx/vk_android/vka.h").read_text(encoding="utf-8")
        exec_c = (ROOT / "engine/gfx/vk_android/vka_exec.c").read_text(encoding="utf-8")
        conf_c = (ROOT / "engine/gfx/vk_android/vka_conformance.c").read_text(encoding="utf-8")
        draw_c = (ROOT / "engine/gfx/vk_android/vka_draw.c").read_text(encoding="utf-8")
        tf_c = (ROOT / "engine/gfx/vk_android/vka_tf.c").read_text(encoding="utf-8")

        # 1. Missing queue timestamps logged as optional feature via VLOG (query pool creation still VRED).
        m_ts = re.search(r"static int ts_init\(void\) \{.*?\n\}", exec_c, re.DOTALL)
        self.assertIsNotNone(m_ts, "ts_init() missing in vka_exec.c")
        ts_body = m_ts.group(0)
        self.assertIn(
            'VLOG("GPU time: the queue has no timestamps (optional hardware feature unavailable; GPU timing disabled)")',
            ts_body,
        )
        self.assertNotIn('VRED("GPU time: the queue has no timestamps")', ts_body)
        self.assertIn('VRED("GPU time: no timestamp query pool")', ts_body)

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
            "vk.vkWaitForFences(V.dev, 1, &g_sync_fence, VK_TRUE, vka_hang_ns())",
            'VRED_ONCE("mid-submission sync wait failed: %d", r);',
            "g_sync_fence = VK_NULL_HANDLE;",
            "g_cb = VK_NULL_HANDLE;\n        vka_draw_cb_switch(VK_NULL_HANDLE);",
            "vka_enc_start(g_cb);",
            "vka_gbar_cb(g_cb);",
            "vka_draw_cb_switch(g_cb);",
            "vka_dyn_invalidate();",
        ):
            self.assertIn(needle, fw_body)

        # 3. perf.soak warmup wall-time + frame floor.
        m_soak = re.search(r"static conf_status_t run_perf_soak\(.*?\n\}", conf_c, re.DOTALL)
        self.assertIsNotNone(m_soak, "run_perf_soak() missing in vka_conformance.c")
        soak_body = m_soak.group(0)
        for needle in (
            "enum { WARMUP_FRAMES = 32 };",
            "const uint64_t WARMUP_MIN_NS = 1500000000ull;",
            "uint64_t t_warmup0 = conf_mono_ns();",
            "warmup_frames = 0",
            "frames >= WARMUP_FRAMES && (now - t_warmup0) >= WARMUP_MIN_NS",
            "if ((frames - warmup_frames) >= min_frames && el >= target_sec) break;",
            "int measured_frames = t_start ? (frames - warmup_frames) : frames;",
            "int measured_phase = t_start != 0 && measured_frames > 0;",
        ):
            self.assertIn(needle, soak_body)

        # 4. Universal SW-BCn render target shadow attach + batched flush + 2D/3D upload.
        self.assertIn("uint32_t lv, l0, nl, bw, bh, mw, mh;", draw_c)
        self.assertIn("uint8_t sw_bcn, nbpb;", draw_c)
        m_att = re.search(r"static VkImageView bcrt_attach\(.*?\n\}", draw_c, re.DOTALL)
        self.assertIsNotNone(m_att, "bcrt_attach() missing in vka_draw.c")
        att_body = m_att.group(0)
        for needle in (
            "int sw_bcn = !bc_fmt(&im->f) && vka_bcn_is_nvn(im->d.format);",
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
            "vka_bcn_fallback_decode(R.bc[k].im->d.format, R.bc[k].mw, R.bc[k].mh, R.bc[k].nl,",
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
            "engine/gfx/vk_android/vka_conformance.c",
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
                "engine/gfx/vk_android/vka_conformance.c",
                "engine/gfx/vk_android/vka_exec.c",
                "engine/gfx/vk_android/vka_draw.c",
                "engine/gfx/vk_android/vka_tf.c",
            ):
                obj = obj_dir / (Path(rel).name + ".o")
                res = subprocess.run(flags + [str(ROOT / rel), "-o", str(obj)], capture_output=True, text=True)
                self.assertEqual(res.returncode, 0, f"NDK compile failed for {rel}:\n{res.stdout}\n{res.stderr}")
                self.assertTrue(obj.is_file())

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
        shader_c = (ROOT / "engine/gfx/vk_android/vka_shader.c").read_text(encoding="utf-8")
        draw_c = (ROOT / "engine/gfx/vk_android/vka_draw.c").read_text(encoding="utf-8")

        self.assertIn("PN_QUIRK_NO_MIDPASS_SPLIT", hal_h)
        self.assertIn("vka_hal_no_midpass_split", hal_h)
        # the quirk is set by rt-gpu-hal alone (vka_hal.c has no C quirk table)
        self.assertIn("PN_QUIRK_NO_MIDPASS_SPLIT", (ROOT / "crates/rt-gpu-hal/src/hal.rs").read_text(encoding="utf-8"))
        self.assertIn("pn_hal_evaluate(", hal_c)
        self.assertIn("vka_hal_no_midpass_split()", exec_c)
        self.assertIn("pn_pso_dual_src_alloc", shader_c)
        self.assertIn("vka_shader_has_dual", shader_c)
        self.assertIn("vka_shader_has_dual((vka_shader *)fs)", draw_c)

        compile_db = ROOT / "app/.cxx/RelWithDebInfo/1b411p47/arm64-v8a/compile_commands.json"
        if not compile_db.exists():
            self.skipTest("compile_commands.json not present")
        entries = json.loads(compile_db.read_text(encoding="utf-8"))
        for target in ("vka_hal.c", "vka_exec.c", "vka_shader.c", "vka_draw.c"):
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
        self.assertIn("!dt_on && DRAW_LIVE_I32(depth_off_op, -1) != 0 ? (uint32_t)VK_COMPARE_OP_ALWAYS", block)   # DM_VK_DEPTH_OFF_OP=0: the game's op
        self.assertIn("DY_SET1(dt, dt_on,", block)
        self.assertIn("DY_SET1(dw, (uint32_t)(dt_on && d->ds.dw),", block)

    def test_nvn_bind_program_host_arena_and_cb_enabled(self) -> None:
        rec_c = (ROOT / "engine/gfx/nvn/nvn_record.c").read_text(encoding="utf-8")
        cmd_c = (ROOT / "engine/gfx/nvn/nvn_cmdmem.c").read_text(encoding="utf-8")
        progsnap_h = (ROOT / "engine/gfx/nvn/nvn_progsnap.h").read_text(encoding="utf-8")
        obj_h = (ROOT / "engine/gfx/nvn/nvn_obj.h").read_text(encoding="utf-8")

        self.assertIn("nvn_snap_arena_t", progsnap_h)
        self.assertIn("nvn_prog_snap_cached", progsnap_h)
        self.assertIn("uint8_t cb_disabled;", obj_h)

        bind_block = re.search(
            r"NVN\(nvnCommandBufferBindProgram,.*?\n\}",
            rec_c,
            re.DOTALL,
        )
        self.assertIsNotNone(bind_block, "nvnCommandBufferBindProgram missing in nvn_record.c")
        self.assertIn("pk_bind_snap(g, key, &ok)", bind_block.group(0))
        self.assertIn("REC(c, OP_BIND_PROGRAM, p_bind_program)", bind_block.group(0))
        self.assertIn("o->cb_disabled", cmd_c)
        self.assertIn(
            "NVN_NOPROTO(nvnCommandBufferSetCommandMemoryCallbackEnabled, void, NVNcommandBuffer *c, uint32_t on) { CB(c)->cb_disabled = !B(on); }",
            cmd_c,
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

    def test_rg406v_mali_powervr_aux_desc_and_fallbacks(self) -> None:
        vka_h = (ROOT / "engine/gfx/vk_android/vka.h").read_text(encoding="utf-8")
        exec_c = (ROOT / "engine/gfx/vk_android/vka_exec.c").read_text(encoding="utf-8")
        tex_c = (ROOT / "engine/gfx/vk_android/vka_tex.c").read_text(encoding="utf-8")
        memu_h = (ROOT / "engine/gfx/vk_android/vka_memu.h").read_text(encoding="utf-8")
        memu_c = (ROOT / "engine/gfx/vk_android/vka_memu.c").read_text(encoding="utf-8")
        memu_inc = (ROOT / "engine/gfx/vk_android/vka_memu_draw.inc").read_text(encoding="utf-8")
        draw_c = (ROOT / "engine/gfx/vk_android/vka_draw.c").read_text(encoding="utf-8")

        self.assertIn("VkDescriptorSet vka_aux_desc_alloc(VkDescriptorSetLayout dsl);", vka_h)

        m_aux = re.search(
            r"enum \{ AUX_MAXPOOLS = 10 \};.*?VkDescriptorSet vka_aux_desc_alloc\(VkDescriptorSetLayout dsl\) \{.*?\n\}",
            exec_c,
            re.DOTALL,
        )
        self.assertIsNotNone(m_aux, "vka_aux_desc_alloc helper missing in vka_exec.c")
        aux_body = m_aux.group(0)
        for needle in (
            "g_aux_pool[NSLOT][AUX_MAXPOOLS]",
            "if (g_cb == VK_NULL_HANDLE || g_pool == VK_NULL_HANDLE || !dsl) return VK_NULL_HANDLE;",
            "{VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1024}",
            "{VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, 512}",
            "{VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, 512}",
            ".maxSets = 512",
        ):
            self.assertIn(needle, aux_body)

        m_sub = re.search(r"void vka_rp_sub_begin\(uint64_t reserved\) \{.*?\n\}", exec_c, re.DOTALL)
        self.assertIsNotNone(m_sub)
        self.assertIn("aux_sub_reset(k);", m_sub.group(0))
        self.assertIn("vka_aux_desc_alloc(g_dcp_dsl)", exec_c)

        # vka_tex.c: tiled_wb_pipeline, wb_bind_descs, tiled_wb_record, vka_tex_b2t_mirror, img_written_core
        m_twp = re.search(r"static int tiled_wb_pipeline\(void\) \{.*?\n\}", tex_c, re.DOTALL)
        self.assertIsNotNone(m_twp)
        self.assertIn("V.push_desc ? VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR : 0", m_twp.group(0))

        m_wbd = re.search(r"static int wb_bind_descs\(.*?\n\}", tex_c, re.DOTALL)
        self.assertIsNotNone(m_wbd)
        wbd = m_wbd.group(0)
        self.assertIn("vka_aux_desc_alloc(g_tiled_wb_dsl)", wbd)
        self.assertIn("vk.vkUpdateDescriptorSets(V.dev, 2, w, 0, NULL);", wbd)
        self.assertIn("vk.vkCmdBindDescriptorSets(cb, VK_PIPELINE_BIND_POINT_COMPUTE, g_tiled_wb_layout, 0, 1, &dset, 0, NULL);", wbd)

        m_twr = re.search(r"static uint32_t tiled_wb_record\(VkCommandBuffer cb,.*?\n\}", tex_c, re.DOTALL)
        self.assertIsNotNone(m_twr)
        twr = m_twr.group(0)
        m_wb = re.search(r"static int wb_bind_descs\(.*?\n\}", tex_c, re.DOTALL)
        self.assertIsNotNone(m_wb)
        wb = m_wb.group(0)
        self.assertIn("if (!V.push_desc && !(dset = vka_aux_desc_alloc(g_tiled_wb_dsl))) return 0;", wb)
        self.assertIn("vk.vkUpdateDescriptorSets(V.dev, 2, w, 0, NULL);", wb)
        self.assertIn("vk.vkCmdBindDescriptorSets(cb, VK_PIPELINE_BIND_POINT_COMPUTE, g_tiled_wb_layout, 0, 1, &dset, 0, NULL);", wb)
        self.assertIn("wb_bind_descs(cb, staging.buf, staging.off, out.staging_size, (VkBuffer)(uintptr_t)gp_p[gi].dst_buf, gp_p[gi].bind_base, gp_p[gi].bind_size)", twr)
        self.assertIn("vka_dyn_invalidate();", twr)

        m_b2t = re.search(r"int vka_tex_b2t_mirror\(.*?\n\}", tex_c, re.DOTALL)
        self.assertIsNotNone(m_b2t)
        b2t = m_b2t.group(0)
        self.assertNotIn('B2T_SKIP("no push descriptors")', b2t)
        self.assertIn("wb_bind_descs(cb, sbuf, plan.src_base, plan.src_bytes, g.dst, plan.dst_base, plan.dst_bytes)", b2t)
        self.assertIn("vka_dyn_invalidate();", b2t)

        m_iwc = re.search(r"static void img_written_core\(.*?\n\}", tex_c, re.DOTALL)
        self.assertIsNotNone(m_iwc)
        self.assertNotIn("V.push_desc", m_iwc.group(0))

        # vka_memu.*: vka_memu_helpers + memu_helper
        self.assertIn("int vka_memu_helpers(VkPipeline *setup, VkPipeline *dist, VkPipelineLayout *layout, VkDescriptorSetLayout *dsl);", memu_h)
        m_mh = re.search(r"int vka_memu_helpers\(.*?\n\}", memu_c, re.DOTALL)
        self.assertIsNotNone(m_mh)
        mh = m_mh.group(0)
        self.assertIn("V.push_desc ? VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR : 0", mh)
        self.assertNotIn("if (!V.push_desc", mh)
        self.assertIn("if (dsl) *dsl = sl;", mh)

        m_mi = re.search(r"static void memu_helper\(int dist\) \{.*?\n\}", memu_inc, re.DOTALL)
        self.assertIsNotNone(m_mi)
        mi = m_mi.group(0)
        self.assertIn("vka_aux_desc_alloc(sl)", mi)
        self.assertIn("vk.vkUpdateDescriptorSets(V.dev, 3, w, 0, NULL);", mi)
        self.assertIn("vk.vkCmdBindDescriptorSets(g_cb, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &set, 0, NULL);", mi)
        self.assertIn("g_pd[1].n = 0;", mi)

        # vka_draw.c: nf_ready + nf_pass + ndsr_fsr + ndsr_sgsr
        m_nfr = re.search(r"static int nf_ready\(void\) \{.*?\n\}", draw_c, re.DOTALL)
        self.assertIsNotNone(m_nfr)
        nfr = m_nfr.group(0)
        self.assertNotIn("if (!V.push_desc)", nfr)
        self.assertIn("V.push_desc ? VK_DESCRIPTOR_SET_LAYOUT_CREATE_PUSH_DESCRIPTOR_BIT_KHR : 0", nfr)

        m_nfp = re.search(r"static int nf_pass\(.*?\n\}", draw_c, re.DOTALL)
        self.assertIsNotNone(m_nfp)
        nfp = m_nfp.group(0)
        self.assertIn("if (!V.push_desc && !(set = vka_aux_desc_alloc(g_nf.dsl))) return 0;", nfp)
        self.assertIn("vk.vkUpdateDescriptorSets(V.dev, 2, wr, 0, NULL);", nfp)
        self.assertIn("vk.vkCmdBindDescriptorSets(g_cb, VK_PIPELINE_BIND_POINT_COMPUTE, g_nf.lay, 0, 1, &set, 0, NULL);", nfp)
        self.assertIn("g_pd[1].n = 0;", nfp)

        m_fsr = re.search(r"static int ndsr_fsr\(.*?\n\}", draw_c, re.DOTALL)
        self.assertIsNotNone(m_fsr)
        self.assertIn("if (!nf_pass(", m_fsr.group(0))

        m_sg = re.search(r"static int ndsr_sgsr\(.*?\n\}", draw_c, re.DOTALL)
        self.assertIsNotNone(m_sg)
        self.assertIn("if (!nf_pass(", m_sg.group(0))

    def test_rg406v_dead_img_budget_and_hid_disconnect_throttle(self) -> None:
        hal_h = (ROOT / "engine/gfx/vk_android/vka_hal.h").read_text(encoding="utf-8")
        hal_c = (ROOT / "engine/gfx/vk_android/vka_hal.c").read_text(encoding="utf-8")
        tex_c = (ROOT / "engine/gfx/vk_android/vka_tex.c").read_text(encoding="utf-8")
        hid_c = (ROOT / "engine/host/hle_hid.c").read_text(encoding="utf-8")

        self.assertIn("uint32_t vka_hal_tex_cache_budget_mb(void);", hal_h)
        m_b = re.search(r"uint32_t vka_hal_tex_cache_budget_mb\(void\) \{.*?\n\}", hal_c, re.DOTALL)
        self.assertIsNotNone(m_b)
        self.assertIn("return g_hal_info.tex_cache_budget_mb;", m_b.group(0))

        m_sweep = re.search(r"static void img_dead_sweep_locked\(uint64_t cur_frame, int urgent\) \{.*?\n\}", tex_c, re.DOTALL)
        self.assertIsNotNone(m_sweep)
        sweep = m_sweep.group(0)
        self.assertIn("uint64_t budget_b = (uint64_t)vka_hal_tex_cache_budget_mb() << 20;", sweep)
        self.assertIn("if (budget_b > 0u && (cap_b == 0u || budget_b < cap_b)) cap_b = budget_b;", sweep)
        self.assertIn("DM_VK_IMG_DEAD=%d", sweep)

        m_disc = re.search(r'HLE_FORCE\("_ZN2nn3hid14DisconnectNpadERKj".*?\n\}', hid_c, re.DOTALL)
        self.assertIsNotNone(m_disc)
        disc = m_disc.group(0)
        for needle in (
            "disc_log[DM_PLAYERS + 1]",
            "atomic_fetch_add_explicit(&disc_log[b], 1u, memory_order_relaxed)",
            "if (dc < 8u)",
            "else if (dc == 8u)",
            "fn(DM_PAD_DISCONNECT, p, 0); style_changed(id ? *id : 0);",
        ):
            self.assertIn(needle, disc)

    def test_rg406v_crlf_and_ndk_compile_all_modified_files(self) -> None:
        modified_rel = (
            "engine/gfx/vk_android/vka.h",
            "engine/gfx/vk_android/vka_exec.c",
            "engine/gfx/vk_android/vka_tex.c",
            "engine/gfx/vk_android/vka_memu.h",
            "engine/gfx/vk_android/vka_memu.c",
            "engine/gfx/vk_android/vka_memu_draw.inc",
            "engine/gfx/vk_android/vka_draw.c",
            "engine/gfx/vk_android/vka_hal.h",
            "engine/gfx/vk_android/vka_hal.c",
            "engine/host/hle_hid.c",
            "tests/test_core_rt_fixes.py",
        )
        for rel in modified_rel:
            data = (ROOT / rel).read_bytes()
            self.assertEqual(data.count(b"\r"), 0, f"CR bytes found in {rel}")

        if NDK_CLANG is None:
            self.skipTest("Android NDK clang required")

        with tempfile.TemporaryDirectory(prefix="rg406v-ndk-") as td:
            td_path = Path(td)
            gen_inc = td_path / "inc"
            obj_dir = td_path / "obj"
            gen_inc.mkdir()
            obj_dir.mkdir()
            shutil.copyfile(ROOT / "engine/peanuts/profile/game_profile_generic.h", gen_inc / "game_profile.h")
            shutil.copyfile(ROOT / "engine/peanuts/profile/vk_prewarm_seed_generic.h", gen_inc / "vk_prewarm_seed.h")

            common_flags = [
                str(NDK_CLANG),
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
                "engine/gfx/vk_android/vka_tex.c",
                "engine/gfx/vk_android/vka_memu.c",
                "engine/gfx/vk_android/vka_draw.c",
                "engine/gfx/vk_android/vka_hal.c",
            ):
                obj = obj_dir / (Path(rel).name + ".o")
                res = subprocess.run(common_flags + ["-c", str(ROOT / rel), "-o", str(obj)], capture_output=True, text=True)
                self.assertEqual(res.returncode, 0, f"NDK compile failed for {rel}:\n{res.stdout}\n{res.stderr}")
                self.assertTrue(obj.is_file())

            hid_res = subprocess.run(
                common_flags + ["-fsyntax-only", str(ROOT / "engine/host/hle_hid.c")],
                capture_output=True,
                text=True,
            )
            self.assertEqual(hid_res.returncode, 0, f"NDK syntax check failed for hle_hid.c:\n{hid_res.stdout}\n{hid_res.stderr}")


if __name__ == "__main__":
    unittest.main()
