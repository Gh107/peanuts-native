# Peanuts Native Core — Software-BCn copy and block-linear write-back tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Buffer <-> texture copies of software-decoded BCn textures, and the per-level
block-linear write-back: source wiring plus a host C test of the span formula and
the pitch-aware C decode fallback."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VKA_DIR = ROOT / "engine" / "gfx" / "vk_android"

TOUCHED = (
    "engine/gfx/vk_android/vka_exec.c",
    "engine/gfx/vk_android/vka_tex.c",
    "engine/gfx/vk_android/vka_hal.h",
    "engine/gfx/vk_android/vka.h",
    "engine/gfx/nvn/hle_nvn.c",
    "engine/gfx/nvn/nvn_obj.h",
    "tests/conformance/scenarios.toml",
    "tests/conformance/baselines/malistock.json",
    "engine/gfx/vk_android/vka_conformance.c",
    "crates/rt-gpu-hal/tests/hal_tests.rs",
    "tests/test_malistock_bcn_copy.py",
)


def _host_cc() -> str | None:
    for cand in ("cc", "clang", "gcc"):
        found = shutil.which(cand)
        if found:
            return found
    return None


HOST_CC = _host_cc()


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
        self.assertLess(sw.index("vka_rp_end(); vka_ub_flush();"), sw.index("vka_rp_flush_wait()"))
        self.assertIn("vka_bcn_fallback_decode(", sw)
        # every exit after a successful malloc frees it
        self.assertEqual(sw.count("malloc("), 1)
        after = sw[sw.index("if (!raw) {"):]
        after = after[after.index("\n"):]
        self.assertNotRegex(after, r"\breturn\b")
        self.assertIn("out:\n    free(raw);", sw)

    def test_write_region_and_write_back_exclude_swbcn(self) -> None:
        wr = _func(self.tex_c, "void mtl_tex_write_region(")
        self.assertLess(wr.index("vka_bcn_is_nvn(im->d.format) && !compressed(f)"), wr.index("uint32_t bx = (r->width + f->bw - 1) / f->bw;"))
        self.assertIn("!vka_bcn_is_nvn(im->d.format)", _func(self.tex_c, "static int tiled_wb_kind(const vka_img *im) {"))
        img_wb = next(l for l in self.tex_c.splitlines() if l.startswith("static int img_wb_kind("))
        self.assertIn("!vka_bcn_is_nvn(im->d.format)", img_wb)
        self.assertIn("software-decoded BCn", _func(self.tex_c, "int vka_tex_b2t_mirror("))
        t2t = _func(self.exec_c, "static void copy_t2t(const p_copy_t2t *c) {")
        self.assertLess(t2t.index("ssw != dsw"), t2t.index("vkCmdCopyImage(g_cb"))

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

    @unittest.skipUnless(HOST_CC is not None, "No host C compiler installed")
    def test_host_span_formula_and_padded_decode(self) -> None:
        c_test = r"""
#include <assert.h>
#include <stdint.h>
#include <string.h>
#include "vka_hal.h"

int main(void) {
    uint64_t r = 0, i = 0;
    /* 256x256: the bytes a BC3 / BC1 copy reads (not the 4 bytes a texel of the decoded image) */
    assert(vka_bcn_copy_span(16, 256, 256, 1, 0, 0, &r, &i) == 65536 && r == 1024 && i == 65536);
    assert(vka_bcn_copy_span(8, 256, 256, 1, 0, 0, &r, &i) == 32768 && r == 512);
    /* a 6x6 mip: 2x2 blocks */
    assert(vka_bcn_copy_span(8, 6, 6, 1, 0, 0, &r, &i) == 32);
    assert(vka_bcn_copy_span(16, 6, 6, 1, 0, 0, &r, &i) == 64);
    /* an 8x8 region */
    assert(vka_bcn_copy_span(16, 8, 8, 1, 0, 0, &r, &i) == 64);
    /* row stride set: the last row reads only its blocks */
    assert(vka_bcn_copy_span(16, 256, 256, 1, 4096, 0, &r, &i) == 4096ull * 63 + 1024 && r == 4096 && i == 4096ull * 64);
    /* image stride set, 3 slices */
    assert(vka_bcn_copy_span(8, 16, 16, 3, 0, 1000, &r, &i) == 2000 + 32 * 3 + 32 && i == 1000);
    assert(vka_bcn_copy_span(8, 16, 16, 3, 0, 0, &r, &i) == 128 * 2 + 128);
    /* invalid: a row shorter than its blocks, empty regions */
    assert(vka_bcn_copy_span(16, 256, 256, 1, 512, 0, &r, &i) == 0);
    assert(vka_bcn_copy_span(8, 0, 4, 1, 0, 0, &r, &i) == 0);
    assert(vka_bcn_copy_span(8, 4, 4, 0, 0, 0, &r, &i) == 0);

    /* decode classes: sRGB = its UNORM twin, BC1 RGB = BC1 RGBA, every other format its own */
    for (int f = 0x41; f <= 0x44; f++) assert(vka_bcn_decode_class(f + 4) == vka_bcn_decode_class(f));
    assert(vka_bcn_decode_class(0x4E) == vka_bcn_decode_class(0x4D));
    assert(vka_bcn_decode_class(0x41) == vka_bcn_decode_class(0x42) && vka_bcn_decode_class(0x45) == vka_bcn_decode_class(0x46));
    { const int own[] = {0x42, 0x43, 0x44, 0x49, 0x4A, 0x4B, 0x4C, 0x4D, 0x4F, 0x50};
      for (int a = 0; a < 10; a++) for (int b = 0; b < 10; b++) assert((vka_bcn_decode_class(own[a]) == vka_bcn_decode_class(own[b])) == (a == b)); }

    /* BC1, two blocks (red, blue) and 16 bytes of padding per row; two slices 48 bytes apart */
    uint8_t src[96]; memset(src, 0xEE, sizeof src);
    const uint8_t red[8] = {0x00, 0xF8, 0x1F, 0x00, 0, 0, 0, 0}, blue[8] = {0x00, 0xF8, 0x1F, 0x00, 0x55, 0x55, 0x55, 0x55};
    memcpy(src, red, 8); memcpy(src + 8, blue, 8);
    memcpy(src + 48, blue, 8); memcpy(src + 56, red, 8);
    /* a 6x3 level (the copy clamped to it): 7 texels a row so the spare one must stay */
    uint8_t dst[2][3 * 28]; memset(dst, 0xAA, sizeof dst);
    for (int z = 0; z < 2; z++) assert(vka_bcn_fallback_decode(0x42, 6, 3, 1, src + z * 48, 32, dst[z], 28) == 1);
    for (int y = 0; y < 3; y++) {
        const uint8_t *a = dst[0] + y * 28, *b = dst[1] + y * 28;
        assert(a[0] == 255 && a[1] == 0 && a[2] == 0 && a[3] == 255);
        assert(a[20] == 0 && a[21] == 0 && a[22] == 255 && a[23] == 255);
        assert(a[24] == 0xAA && a[27] == 0xAA);
        assert(b[0] == 0 && b[2] == 255 && b[16] == 255 && b[18] == 0);
    }
    return 0;
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            test_c = tmp_dir / "bcn_copy_test.c"
            exe = tmp_dir / ("bcn_copy_test.exe" if os.name == "nt" else "bcn_copy_test")
            test_c.write_text(c_test, encoding="utf-8")
            cmd = [HOST_CC, "-O2", "-Wall", "-Wextra", "-Werror", "-DVKA_BCN_HOST_TEST", f"-I{VKA_DIR}",
                   str(VKA_DIR / "vka_bcn_fallback.c"), str(test_c), "-o", str(exe)]
            comp = subprocess.run(cmd, capture_output=True, text=True, check=False)
            self.assertEqual(comp.returncode, 0, f"host C test compile failed:\n{comp.stdout}\n{comp.stderr}")
            run = subprocess.run([str(exe)], capture_output=True, text=True, check=False)
            self.assertEqual(run.returncode, 0, f"host C test failed:\n{run.stdout}\n{run.stderr}")

    @unittest.skipUnless(HOST_CC is not None, "No host C compiler installed")
    def test_host_tiled_wb_level_geometry_for_field_shapes(self) -> None:
        # tiled_wb_record's per-level arithmetic (vka_tex.c) on the shapes of a field log: RGBA16F (0x29) 256x256 with its mip 1,
        # R16 (0x6) 192x192 and 96x96. Each level must be accepted, lie inside the texture and not overlap the next one
        c_test = r"""
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "nvn_deswizzle.h"
#include "nvn_tex.h"

static void check(int fmt, uint32_t w, uint32_t h, uint32_t levels, uint32_t bpb_img) {
    nvn_texdesc d = {1 /* 2D */, fmt, 0, 0, w, h, 1, levels, 0};
    nvn_texlayout L; nvn_tex_layout(&d, &L);
    uint64_t end_prev = 0;
    for (uint32_t lv = 0; lv < levels; lv++) {
        uint32_t row, rows, slices, bpb; uint64_t base; unsigned th, td;
        int rc = nvn_deswizzle_geom(&d, lv, 0, &row, &rows, &slices, &base, &th, &td, &bpb);
        printf("fmt %#x %ux%u level %u\n", fmt, w, h, lv); fflush(stdout);   /* (a failing assert below follows this line) */
        assert(!rc && !td && slices == 1 && bpb == bpb_img && base % 4 == 0);
        uint32_t gobs = nvn_tex_level_gobs(&d, lv);
        uint64_t bytes = (uint64_t)gobs * ((rows + (8u << th) - 1) >> (3 + th)) * (512u << th);
        assert(gobs && bytes && base + bytes <= L.size);
        assert(base >= end_prev);   /* levels in order, no overlap */
        assert(row == ((w >> lv ? w >> lv : 1) * bpb_img) && rows == (h >> lv ? h >> lv : 1));
        end_prev = base + bytes;
    }
}
int main(void) {
    check(0x29, 256, 256, 9, 8);   /* RGBA16F, the full chain (mip 1 = 128x128) */
    check(0x6, 192, 192, 8, 2);    /* R16 */
    check(0x6, 96, 96, 7, 2);
    return 0;
}
"""
        gfx = ROOT / "engine" / "gfx"
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            test_c = tmp_dir / "wb_geom_test.c"
            exe = tmp_dir / ("wb_geom_test.exe" if os.name == "nt" else "wb_geom_test")
            test_c.write_text(c_test, encoding="utf-8")
            cmd = [HOST_CC, "-O1", "-Wall", f"-I{gfx / 'tex'}", f"-I{gfx / 'nvn'}", str(gfx / "tex" / "nvn_deswizzle.c"),
                   str(gfx / "nvn" / "nvn_tex.c"), str(test_c), "-o", str(exe), "-lm"]
            comp = subprocess.run(cmd, capture_output=True, text=True, check=False)
            self.assertEqual(comp.returncode, 0, f"host C test compile failed:\n{comp.stdout}\n{comp.stderr}")
            run = subprocess.run([str(exe)], capture_output=True, text=True, check=False)
            self.assertEqual(run.returncode, 0, f"host C test failed:\n{run.stdout}\n{run.stderr}")


if __name__ == "__main__":
    unittest.main()
