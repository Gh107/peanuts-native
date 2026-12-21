# Peanuts Native Core — Software-BCn copy and block-linear write-back tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Buffer <-> texture copies of software-decoded BCn textures, and the per-level
block-linear write-back: source wiring plus a host C test of the span formula and
the pitch-aware C decode fallback."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

if __package__:
    from .native_tools import host_hal_lib, run_native
else:
    from native_tools import host_hal_lib, run_native

ROOT = Path(__file__).resolve().parents[1]
VKA_DIR = ROOT / "engine" / "gfx" / "vk_android"

TOUCHED = (
    "engine/gfx/vk_android/vka_exec.c",
    "engine/gfx/vk_android/vka_tex.c",
    "engine/gfx/vk_android/vka_hal.h",
    "engine/gfx/vk_android/vka.h",
    "engine/gfx/nvn/nvn_texture.c",
    "engine/gfx/nvn/nvn_obj.h",
    "tests/conformance/scenarios.toml",
    "tests/conformance/baselines/malistock.json",
    "engine/gfx/vk_android/vka_conformance.c",
    "crates/rt-gpu-hal/tests/hal_tests.rs",
    "tests/test_malistock_bcn_copy.py",
)


def _func(src: str, header: str) -> str:
    """The body of the C function that starts with header (up to the next line that is a lone '}')."""
    start = src.index(header)
    end = src.index("\n}\n", start)
    return src[start:end]


class TestMaliStockBcnCopy(unittest.TestCase):
    exec_c = (VKA_DIR / "vka_exec.c").read_text(encoding="utf-8")
    tex_c = (VKA_DIR / "vka_tex.c").read_text(encoding="utf-8")

    def test_zero_crlf_in_touched_files(self) -> None:
        for rel in TOUCHED:
            self.assertNotIn(b"\r", (ROOT / rel).read_bytes(), rel)

    def test_copy_bt_takes_the_swbcn_branch_before_any_geometry(self) -> None:
        body = _func(self.exec_c, "static void copy_bt(const p_copy_b2t *c, int to_tex) {")
        branch = body.index("vka_bcn_is_nvn(im->d.format) && f->bw == 1 && f->bh == 1")
        self.assertIn("copy_bt_swbcn(c, to_tex, im, asp, lv, lv_game, l0)", body)
        self.assertLess(branch, body.index("size_t row = S.copy_stride"))
        self.assertLess(branch, body.index("vka_gpu_addr(c->src, span"))
        sw = _func(self.exec_c, "static void copy_bt_swbcn(")
        # texture -> buffer is refused before anything touches the guest buffer
        self.assertLess(sw.index("if (!to_tex)"), sw.index("vka_tex_gw_read"))
        self.assertNotIn("vkCmdCopyImageToBuffer", sw)
        self.assertIn("vka_bcn_copy_span(", sw)
        self.assertIn("vka_rp_flush_wait()", sw)
        # the slow path's mid-submission flush runs with no pass open and the uniform updates flushed
        self.assertLess(sw.index("vka_rp_end_why(PN_RG_END_WORK); vka_ub_flush();"), sw.index("vka_rp_flush_wait()"))
        self.assertIn("vka_bcn_fallback_decode(", sw)
        # every exit after a successful malloc frees it
        self.assertEqual(sw.count("malloc("), 1)
        after = sw[sw.index("if (!raw) {"):]
        after = after[after.index("\n"):]
        self.assertNotRegex(after, r"\breturn\b")
        self.assertIn("out:\n    free(raw);", sw)

    def test_write_region_and_write_back_exclude_swbcn(self) -> None:
        wr = _func(self.tex_c, "void gpb_tex_write_region(")
        self.assertLess(wr.index("vka_bcn_is_nvn(im->d.format) && !compressed(f)"), wr.index("uint32_t bx = (r->width + f->bw - 1) / f->bw;"))
        self.assertIn("!vka_bcn_is_nvn(im->d.format)", _func(self.tex_c, "static int tiled_wb_kind(const vka_img *im) {"))
        img_wb = next(l for l in self.tex_c.splitlines() if l.startswith("static int img_wb_kind("))
        self.assertIn("!vka_bcn_is_nvn(im->d.format)", img_wb)
        self.assertIn("software-decoded BCn", _func(self.tex_c, "int vka_tex_b2t_mirror("))
        t2t = _func(self.exec_c, "static void copy_t2t(const p_copy_t2t *c) {")
        self.assertLess(t2t.index("ssw != dsw"), t2t.index("vkCmdCopyImage(g_cb"))

    def test_partial_uploads_exclude_astc_transcoded_bcn(self) -> None:
        # a transcoded image's own format is compressed, so "BCn and not compressed" alone lets raw BCn blocks into the ASTC image
        for header, copy in (
            ("static int upload_rows_tracked(", "vkCmdCopyBufferToImage"),
            ("static int upload_bands_tracked(", "vkCmdCopyBufferToImage"),
            ("void gpb_tex_write_region(", "g_reg_writes[g_nreg_writes"),
        ):
            with self.subTest(header):
                body = _func(self.tex_c, header)
                self.assertLess(body.index("im->astc_transcode ||"), body.index(copy))

    def test_tiled_write_back_looks_up_each_level(self) -> None:
        rec = _func(self.tex_c, "static uint32_t tiled_wb_record(")
        self.assertNotIn("im->L.size, &dst", rec)
        self.assertIn("vka_addr(addr, bytes, &dst, &dst_off, NULL)", rec)
        self.assertIn("vka_mem_describe(addr", rec)
        self.assertIn("vka_aux_desc_alloc", rec)
        self.assertIn("vka_shadow_note_write((uint64_t)(uintptr_t)im->mem + L[k].base, L[k].bytes)", rec)
        wb = _func(self.tex_c, "void vka_tex_writeback(VkCommandBuffer cb) {")
        # texture storage is never joined (vka_mem.c pool_need): a missing level is logged, not asked for
        self.assertNotIn("mtl_pool_need", rec)
        self.assertNotIn("mtl_pool_need", wb)
        self.assertIn("im->tiled_wb_levels & ~done", wb)
        self.assertIn("vka_swbcn_n[VKA_WB_LEVELS_LOST]", wb)
        self.assertNotIn("VRED_ONCE", wb[wb.index("uint32_t lost"):wb.index("unref_locked(im);")])

    def test_tiled_write_back_shares_one_set_per_buffer(self) -> None:
        rec = _func(self.tex_c, "static uint32_t tiled_wb_record(")
        group = rec[rec.index("for (uint32_t i = 0, j; i < count; i = j)"):]
        # one descriptor set per run of levels in the same buffer, allocated before its dispatches, not per level
        self.assertIn("L[j].dst == L[i].dst", group)
        self.assertEqual(group.count("vka_aux_desc_alloc(g_tiled_wb_dsl)"), 1)
        self.assertLess(group.index("vka_aux_desc_alloc"), group.index("for (uint32_t k = i; k < j; k++)"))
        self.assertIn("L[k].g[1] = (uint32_t)((L[k].dst_off - gb) / 4);", group)
        self.assertNotIn("vka_aux_desc_alloc", rec[:rec.index("for (uint32_t i = 0, j; i < count; i = j)")])

    def test_swbcn_copy_mirrors_storage_and_counts_refusals(self) -> None:
        sw = _func(self.exec_c, "static void copy_bt_swbcn(")
        self.assertIn("vka_tex_b2t_mirror(g_cb, im, c->tex, lv_game,", sw)
        self.assertIn("vka_img_slices(im, lv)", sw)
        self.assertIn("vka_swbcn_n[VKA_SWBCN_T2B_REFUSED]", sw)
        mirror = _func(self.tex_c, "int vka_tex_b2t_mirror(")
        self.assertIn("ibpb = (uint32_t)nvn_fmt_bpb(t->d.format, &bw, &bh)", mirror)
        self.assertNotIn('B2T_SKIP("software-decoded BCn', mirror)
        t2t = _func(self.exec_c, "static void copy_t2t(const p_copy_t2t *c) {")
        self.assertIn("vka_swbcn_n[VKA_SWBCN_T2T_REFUSED]", t2t)
        self.assertIn("refusal_count(", t2t)
        # BC1 RGB / RGBA and the sRGB twins copy as decoded texels, other BCn pairs are refused (the mapping itself: host C test)
        self.assertIn("vka_bcn_decode_class(sf) != vka_bcn_decode_class(df)", t2t)
        # a decoded copy whose source is not in placed guest RAM is counted when its storage is not mirrored
        self.assertIn("int placed = !is3d && vka_gpu_addr(c->src, span, &mb, &mo);", sw)
        self.assertIn("vka_swbcn_n[VKA_SWBCN_MIRROR_SKIPPED]", sw[sw.index("if (!is3d && !placed)"):])
        # pairs past the table are still logged; the window line takes a lock
        self.assertIn("if (!n) n = ++more;", _func(self.exec_c, "static uint64_t refusal_count(uint32_t key) {"))
        self.assertIn("pthread_mutex_lock(&mu);", _func(self.exec_c, "void vka_swbcn_line(unsigned long long frame) {"))

    def test_conformance_scenario_is_registered(self) -> None:
        conf = (VKA_DIR / "vka_conformance.c").read_text(encoding="utf-8")
        self.assertIn('"tex.bcn_copy"', conf)
        self.assertTrue(re.search(r"run_tex_bcn_copy\(", conf))

    def test_host_span_formula_and_padded_decode(self) -> None:
        run_native("t_bcn_copy.c", "-O2", "-Wall", "-Wextra", "-Werror", "-DVKA_BCN_HOST_TEST",
                   "-DPN_HAS_RT_GPU_HAL=1", f"-I{VKA_DIR}", VKA_DIR / "vka_bcn_fallback.c",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")

    def test_host_tiled_wb_level_geometry_for_field_shapes(self) -> None:
        gfx = ROOT / "engine/gfx"
        run_native("t_tiled_wb.c", "-O1", "-Wall", f"-I{gfx / 'tex'}", f"-I{gfx / 'nvn'}",
                   gfx / "tex/nvn_deswizzle.c", gfx / "nvn/nvn_tex.c", "-lm")


if __name__ == "__main__":
    unittest.main()
