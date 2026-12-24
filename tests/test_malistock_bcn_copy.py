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
        flag = ".is_bcn_decoded = vka_bcn_is_nvn(im->d.format) && !compressed(f),"
        self.assertIn(flag, wr)
        self.assertLess(wr.index(flag), wr.index("pn_tex_rw_push(rw_get()"))
        self.assertIn("vka_bcn_is_nvn(im->d.format) != 0", _func(self.tex_c, "static int tiled_wb_kind(const vka_img *im) {"))
        img_wb = _func(self.tex_c, "static inline int img_wb_kind(")
        self.assertIn("vka_bcn_is_nvn(im->d.format) != 0", img_wb)
        # the exclusion itself lives in the Rust validators
        rw_rs = (ROOT / "crates/rt-texture/src/region_writes.rs").read_text(encoding="utf-8")
        self.assertIn("|| input.is_bcn_decoded", rw_rs)
        wb_rs = (ROOT / "crates/rt-texture/src/writeback.rs").read_text(encoding="utf-8")
        self.assertIn("&& !is_bcn_nvn", wb_rs)
        self.assertIn("&& !input.is_bcn_nvn", wb_rs)
        # software-decoded BCn copies still mirror, using the NVN format's block geometry
        self.assertIn("if (vka_bcn_is_nvn(t->d.format) && !compressed(&im->f)) {", _func(self.tex_c, "int vka_tex_b2t_mirror("))
        t2t = _func(self.exec_c, "static void copy_t2t(const p_copy_t2t *c) {")
        self.assertLess(t2t.index("ssw != dsw"), t2t.index("vkCmdCopyImage(g_cb"))

    def test_partial_uploads_exclude_astc_transcoded_bcn(self) -> None:
        # a transcoded image's own format is compressed, so "BCn and not compressed" alone lets raw BCn blocks into the ASTC image
        # (rows and bands: crates/rt-texture/src/upload.rs blocks_of_another_kind_are_uploaded_whole)
        with self.subTest("void gpb_tex_write_region("):
            body = _func(self.tex_c, "void gpb_tex_write_region(")
            self.assertLess(body.index(".astc_transcode = im->astc_transcode != 0,"), body.index("pn_tex_rw_push(rw_get()"))
            self.assertLess(body.index(".is_bcn_decoded = vka_bcn_is_nvn(im->d.format) && !compressed(f),"), body.index("pn_tex_rw_push(rw_get()"))
            rw_rs = (ROOT / "crates/rt-texture/src/region_writes.rs").read_text(encoding="utf-8")
            self.assertIn("|| input.astc_transcode", rw_rs)
            self.assertIn("|| input.is_bcn_decoded", rw_rs)

    def test_tiled_write_back_looks_up_each_level(self) -> None:
        rec = _func(self.tex_c, "static uint32_t tiled_wb_record(")
        geom = _func(self.tex_c, "static void wb_geom_fill(")
        self.assertNotIn("im->L.size, &dst", rec)
        self.assertNotIn("im->L.size, &dst", geom)
        self.assertIn("vka_addr((uint64_t)(uintptr_t)mem + g->base, g->bytes, &g->dst, &g->doff, NULL)", geom)
        self.assertLess(rec.index("wb_geom_fill(&g, &im->d, &im->L, im->mem, lv, 0, im->f.bpb);"), rec.index("lin[n_in++]"))
        self.assertIn("vka_mem_describe((uint64_t)(uintptr_t)im->mem, segs, sizeof segs)", rec)
        self.assertIn("uint32_t done = pn_vkb_tiled_wb_record(cb, &w);", rec)
        tiled = (ROOT / "crates/rt-vk-backend/src/texture/tiled_wb.rs").read_text(encoding="utf-8")
        self.assertIn("(t.host.storage_written)(w.storage + l.base, l.bytes)", tiled)
        self.assertIn(".storage_written = vka_shadow_note_write,", self.tex_c)
        wb = _func(self.tex_c, "void vka_tex_writeback(VkCommandBuffer cb) {")
        # unplaced storage is retried after gpb_pool_need, then the missing levels are logged and counted
        self.assertNotIn("mtl_pool_need", rec)
        self.assertIn('gpb_pool_need((const void *)(uintptr_t)mem, sz, "block-linear texture writeback");', wb)
        self.assertLess(wb.index("gpb_pool_need("), wb.index("tiled_wb_record(cb, found, lvls & ~done, NULL)"))
        lost = "if (lvls & ~done) pn_vkb_tiled_wb_lost(im, lvls & ~done, &vka_swbcn_n[VKA_WB_LEVELS_LOST]);"
        self.assertIn(lost, wb)
        # what another thread is giving back the CPU writes, without the lock (the wait takes it), and never for a later submission
        self.assertLess(wb.index("tiled_wb_record(cb, found, lvls & ~done, NULL)"), wb.index("pn_vkb_tiled_wb_by_cpu("))
        self.assertLess(wb.index("pn_vkb_tiled_wb_by_cpu("), wb.index(lost))
        cpu = wb[wb.index("TEX_LIVE_I32(tiled_wb, 1) > 1"):wb.index(lost)]
        order = ["im->holds++;", "pthread_mutex_unlock(&g_tmu);", "pn_vkb_tiled_wb_by_cpu(", "cb = vka_rp_cb();", "pthread_mutex_lock(&g_tmu);", "pn_vkb_tex_unhold(im);"]
        self.assertEqual([cpu.index(o) for o in order], sorted(cpu.index(o) for o in order))
        by_cpu = tiled[tiled.index("unsafe fn write_back_by_cpu("):]
        self.assertLess(by_cpu.index("host.storage_written"), by_cpu.index("host.flush_wait"))
        store = ["host.flush_wait)()", "host.pool_use)(1)", "host.images.pool_live)", "store_rows(to, rows,", "host.pool_use)(0)"]
        self.assertEqual([by_cpu.index(o) for o in store], sorted(by_cpu.index(o) for o in store))
        # a slow GPU is waited for, and one that makes no progress is a hang before any fence is published (crates/rt-vk-backend/src/part_wait.rs slow_is_not_hung)
        self.assertIn("!vka_gate_pending()", wb)
        wait = _func(self.exec_c, "int vka_rp_flush_wait(void) {")
        self.assertLess(wait.index("pn_vkb_part_wait(r, sync_fence_step, vka_done, vka_hung, vka_queue_idle, vka_gpu_stuck)"), wait.index("g_cb = VK_NULL_HANDLE;"))
        self.assertLess(wait.index("vkCreateFence("), wait.index("vkEndCommandBuffer("))
        # a fence the host signals waits for the effects of all before it
        dev_c = (ROOT / "engine/gfx/vk_android/vka_dev.c").read_text(encoding="utf-8")
        cpu_fence = _func(dev_c, "void vka_fence_cpu(uint64_t fence, void *ops, int n, void (*run)(void *, int)) {")
        self.assertLess(cpu_fence.index("vka_wait_done(vka_fence_queued(), UINT64_MAX);"), cpu_fence.index("run(ops, n)"))
        # it is over before the submission's fence can be signalled, also where the wait lost the command buffer
        commit = _func(self.exec_c, "static uint64_t sub_commit(uint64_t reserved, int has_sig, uint64_t signal) {")
        after = commit[commit.index("vka_tex_writeback(g_cb);"):]
        self.assertLess(after.index("if (!g_cb) {"), after.index("vka_tex_pfb_commit(g_cb, fence);"))
        self.assertLess(after.index("vka_tex_pfb_commit(g_cb, fence);"), after.index("vka_submit_fence(g_cb, signal,"))
        self.assertNotIn("VRED_ONCE", wb[wb.index(lost):wb.index("pn_vkb_tex_unref(im);")])

    def test_tiled_write_back_shares_one_set_per_buffer(self) -> None:
        tiled = (ROOT / "crates/rt-vk-backend/src/texture/tiled_wb.rs").read_text(encoding="utf-8")
        group = tiled[tiled.index("    for g in groups {"):tiled.index("pub unsafe extern \"C\" fn pn_vkb_tiled_wb_copy(")]
        # the planner groups levels by destination buffer; one descriptor set per group is bound before its dispatches, not per level
        self.assertEqual(group.count("t.bind_buffers("), 1)
        self.assertLess(group.index("t.bind_buffers("), group.index("for l in levels.iter()"))
        wb_rs = (ROOT / "crates/rt-texture/src/writeback.rs").read_text(encoding="utf-8")
        self.assertIn("out_levels[j].dst_buf == out_levels[i].dst_buf", wb_rs)

    def test_swbcn_copy_mirrors_storage_and_counts_refusals(self) -> None:
        sw = _func(self.exec_c, "static void copy_bt_swbcn(")
        self.assertIn("vka_tex_b2t_mirror(g_cb, im, c->tex, lv_game,", sw)
        self.assertIn("vka_img_slices(im, lv)", sw)
        self.assertIn("vka_swbcn_n[VKA_SWBCN_T2B_REFUSED]", sw)
        mirror = _func(self.tex_c, "int vka_tex_b2t_mirror(")
        self.assertIn("int nbw = (int)bw, nbh = (int)bh;", mirror)
        self.assertIn("ibpb = (uint32_t)nvn_fmt_bpb(t->d.format, &nbw, &nbh);", mirror)
        self.assertIn("bw = (uint32_t)nbw;", mirror)
        self.assertIn("bh = (uint32_t)nbh;", mirror)
        self.assertLess(mirror.index("ibpb = (uint32_t)nvn_fmt_bpb(t->d.format, &nbw, &nbh);"), mirror.index("PnB2tMirrorIn in = {"))
        self.assertIn("g.bpb, ibpb, bw, bh,", mirror)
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
        self.assertIn("return pn_rg_refusal_count(key);", _func(self.exec_c, "static uint64_t refusal_count(uint32_t key) {"))
        self.assertIn("pn_rg_format_swbcn_line(frame, c, buf, sizeof buf)", _func(self.exec_c, "void vka_swbcn_line(unsigned long long frame) {"))
        stats_rs = (ROOT / "crates/rt-rendergraph/src/stats.rs").read_text(encoding="utf-8")
        self.assertIn("self.overflow += 1;", stats_rs)
        self.assertIn("SWBCN_PREV.lock()", stats_rs)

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
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
