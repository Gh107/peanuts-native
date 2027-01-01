# Peanuts Native Core — Software-BCn copy and block-linear write-back tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Buffer <-> texture copies of software-decoded BCn textures, and the per-level
block-linear write-back: source wiring plus a host C test of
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
    "crates/rt-nvn/src/host/textures.rs",
    "engine/gfx/nvn/nvn_obj.h",
    "tests/conformance/scenarios.toml",
    "tests/conformance/baselines/malistock.json",
    "crates/rt-vk-backend/src/diag/host/conformance/textures.rs",
    "crates/rt-gpu-hal/tests/hal_tests.rs",
    "tests/test_malistock_bcn_copy.py",
)


def _func(src: str, header: str) -> str:
    """The body of the C function that starts with header (up to the next line that is a lone '}' or '};')."""
    start = src.index(header)
    end = min(src.index(e, start) for e in ("\n}\n", "\n};\n") if e in src[start:])
    return src[start:end]


def _method(name: str) -> str:
    """A method of the textures' way back into their storage"""
    src = (ROOT / "crates/rt-vk-backend/src/texture/write_back.rs").read_text(encoding="utf-8")
    start = src.index("fn " + name)
    return src[start:src.index("\n    }\n", start)]


class TestMaliStockBcnCopy(unittest.TestCase):
    exec_c = (VKA_DIR / "vka_exec.c").read_text(encoding="utf-8")
    tex_c = (VKA_DIR / "vka_tex.c").read_text(encoding="utf-8")

    def test_zero_crlf_in_touched_files(self) -> None:
        for rel in TOUCHED:
            self.assertNotIn(b"\r", (ROOT / rel).read_bytes(), rel)

    def test_copies_with_buffers_get_the_decoder_and_the_mirror(self) -> None:
        # what a copy of software-decoded BCn does, call by call, is held to the C it was by
        # crates/rt-vk-backend/tests/c_replay (tests/test_vk_backend_c_state.py)
        host = _func(self.exec_c, "static const PnVkbCopyHost copy_host = {")
        for field, function in {"decode": "cpy_decode", "mirror": "cpy_mirror", "read_as_gpu": "vka_tex_gw_read", "flush_updates": "vka_ub_flush",
                                "submit_and_wait": "vka_rp_flush_wait", "decoded": "vka_swbcn_n"}.items():
            self.assertIn(f".{field} = {function}", host)
        self.assertIn("pn_bcn_decode_pitched(", self.exec_c)
        self.assertIn("vka_tex_b2t_mirror(", self.exec_c)

    def test_write_region_and_write_back_exclude_swbcn(self) -> None:
        back = _method("is_tiled_back(")
        self.assertIn("is_bcn_nvn: is_bcn_nvn_format(im.d.format),", back)
        img_wb = _func(self.tex_c, "static inline int img_wb_kind(")
        self.assertIn("pn_bcn_is_nvn_format(im->d.format)", img_wb)
        # the exclusion itself lives in the Rust validators
        rw_rs = (ROOT / "crates/rt-texture/src/region_writes.rs").read_text(encoding="utf-8")
        self.assertIn("is_bcn_decoded: is_decoded(&im.d, &im.f),", rw_rs)
        self.assertIn("|| input.is_bcn_decoded", rw_rs)
        wb_rs = (ROOT / "crates/rt-texture/src/writeback.rs").read_text(encoding="utf-8")
        self.assertIn("&& !is_bcn_nvn", wb_rs)
        self.assertIn("&& !input.is_bcn_nvn", wb_rs)
        # software-decoded BCn copies still mirror, using the NVN format's block geometry
        self.assertIn("if is_decoded(&t.d, &f) {", _method("mirror_copy("))

    def test_partial_uploads_exclude_astc_transcoded_bcn(self) -> None:
        # a transcoded image's own format is compressed, so "BCn and not compressed" alone lets raw BCn blocks into the ASTC image
        # (rows and bands: crates/rt-texture/src/upload.rs blocks_of_another_kind_are_uploaded_whole)
        rw_rs = (ROOT / "crates/rt-texture/src/region_writes.rs").read_text(encoding="utf-8")
        self.assertIn("astc_transcode: im.astc_transcode != 0,", rw_rs)
        self.assertIn("|| input.astc_transcode", rw_rs)

    def test_tiled_write_back_looks_up_each_level(self) -> None:
        level, rec, wb = _method("level_back("), _method("levels_back_layer("), _method("tiled_back(")
        self.assertIn("let (start, len) = (mem + at.base, at.bytes);", level)
        self.assertIn("(self.host.images.placed)(start, len, buffer, offset, null_mut())", level)
        self.assertLess(rec.index("self.level_back("), rec.index("plan_tiled_wb("))
        self.assertIn("self.placement(mem)", rec)
        self.assertIn("super::tiled_wb::tiled_wb_record_layer(cmd, &w, layer)", rec)
        tiled = (ROOT / "crates/rt-vk-backend/src/texture/tiled_wb.rs").read_text(encoding="utf-8")
        self.assertIn("(t.host.storage_written)(w.storage + l.base, l.bytes)", tiled)
        self.assertIn(".storage_written = vka_shadow_note_write,", self.tex_c)
        # storage without an address is asked for without the lock and tried again; what another thread is giving back the CPU writes, without the lock (the
        # wait takes it), and never for a later submission; then the missing levels are logged and counted
        self.assertIn(".place = gpb_pool_need,", self.tex_c)
        order = ["self.levels_back_layer(cmd, &*im, levels, 0, idle_ok, false)",
                 "(*im).holds += 1;", "(host.lock)(0);", "(host.place)(", "(host.lock)(1);", "self.unhold(", "self.is_still(", ".levels_back_layer(cmd, &*im, levels & !done, 0, idle_ok, true)",
                 "l.tiled_wb.load(Relaxed) > 1", "(host.may_wait)()", "pn_mem_late_over(at, at + len)", "(*im).holds += 1;", "(host.lock)(0);", "pn_vkb_tiled_wb_by_cpu(", "cmd = (host.recording)();", "(host.lock)(1);", "self.unhold(",
                 "if levels & !done != 0 {", "tiled_wb_lost(im, levels & !done, host.lost)"]
        at = 0
        for step in order:
            at = wb.index(step, at) + 1
        by_cpu = tiled[tiled.index("unsafe fn write_back_by_cpu("):]
        self.assertLess(by_cpu.index("host.storage_written"), by_cpu.index("host.flush_wait"))
        store = ["host.flush_wait)()", "host.pool_use)(1)", "host.images.pool_live)", "store_rows(to, rows,", "host.pool_use)(0)"]
        self.assertEqual([by_cpu.index(o) for o in store], sorted(by_cpu.index(o) for o in store))
        # a slow GPU is waited for, and one that makes no progress is a hang before any fence is published (crates/rt-vk-backend/src/part_wait.rs slow_is_not_hung)
        self.assertIn("return !vka_shadow_on() && !vka_gate_pending();", _func(self.tex_c, "static int tex_may_wait(void) {"))
        wait = _func(self.exec_c, "int vka_rp_flush_wait(void) {")
        resume = wait.index("g_cb = pn_vkb_replay_resume(g_cb, r ? (uint64_t)g_pool : 0, vka_device_lost);")
        self.assertLess(wait.index("pn_vkb_part_wait(r, sync_fence_step, vka_done, vka_hung, vka_queue_idle, vka_gpu_stuck)"), resume)
        guard = wait.index("if (!g_cb) {", resume)
        self.assertLess(guard, wait.index("vka_enc_start(g_cb);"))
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
        self.assertNotIn("red_once", wb)

    def test_tiled_write_back_shares_one_set_per_buffer(self) -> None:
        tiled = (ROOT / "crates/rt-vk-backend/src/texture/tiled_wb.rs").read_text(encoding="utf-8")
        group = tiled[tiled.index("    for g in groups {"):tiled.index("pub(super) unsafe fn tiled_wb_copy(")]
        # the planner groups levels by destination buffer; one descriptor set per group is bound before its dispatches, not per level
        self.assertEqual(group.count("t.bind_buffers("), 1)
        self.assertLess(group.index("t.bind_buffers("), group.index("for l in levels.iter()"))
        wb_rs = (ROOT / "crates/rt-texture/src/writeback.rs").read_text(encoding="utf-8")
        self.assertIn("out_levels[j].dst_buf == out_levels[i].dst_buf", wb_rs)

    def test_swbcn_copy_mirrors_storage_and_counts_refusals(self) -> None:
        mirror = _method("mirror_copy(")
        self.assertLess(mirror.index("(bytes, bw, bh) = nvn_block(t.d.format);"), mirror.index("PnB2tMirrorIn {"))
        for field in ("ibpb: bytes.into(),", "bw: bw.into(),", "bh: bh.into(),"):
            self.assertIn(field, mirror)
        # pairs past the table are still logged; the window line takes a lock
        self.assertIn("pn_rg_format_swbcn_line(frame, c, buf, sizeof buf)", _func(self.exec_c, "void vka_swbcn_line(unsigned long long frame) {"))
        stats_rs = (ROOT / "crates/rt-rendergraph/src/stats.rs").read_text(encoding="utf-8")
        self.assertIn("self.overflow += 1;", stats_rs)
        self.assertIn("SWBCN_PREV.lock()", stats_rs)

    def test_conformance_scenario_is_registered(self) -> None:
        conf = (ROOT / "crates/rt-vk-backend/src/diag/host/conformance.rs").read_text(encoding="utf-8")
        self.assertIn('scenario("tex.bcn_copy", "textures", textures::bcn_copies)', conf)

    def test_host_padded_decode(self) -> None:
        run_native("t_bcn_copy.c", "-O2", "-Wall", "-Wextra", "-Werror", f"-I{ROOT / 'engine/include'}", host_hal_lib(), "-lpthread", "-ldl", "-lm")

    def test_host_tiled_wb_level_geometry_for_field_shapes(self) -> None:
        gfx = ROOT / "engine/gfx"
        run_native("t_tiled_wb.c", "-O1", "-Wall", f"-I{gfx / 'tex'}", f"-I{gfx / 'nvn'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
