# Peanuts Native Core — Stall watchdog and GPU breadcrumb wiring tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Source tests for the stall watchdog (DM_VK_WATCHDOG): every blocking boundary is stamped, the
switch is live and off by default, and the breadcrumbs reach the hang report. The behaviour itself
is checked on a device by the conformance scenario hal.watchdog."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VKA = ROOT / "engine" / "gfx" / "vk_android"

TOUCHED = (
    "engine/gfx/vk_android/vka_dev.c",
    "engine/gfx/vk_android/vka.h",
    "crates/rt-vk-backend/src/diag/host/replay_worker.rs",
    "engine/gfx/vk_android/vka_present.c",
    "engine/gfx/vk_android/vka_draw.c",
    "scripts/testlab/paths.py",
    "crates/rt-vk-backend/src/diag/host/conformance/hal.rs",
    "engine/include/pn_engine_config.h",
    "crates/rt-config/src/live.rs",
    "tests/conformance/scenarios.toml",
    "tests/test_watchdog.py",
)


def _func(src: str, header: str) -> str:
    start = src.index(header)
    return src[start:src.index("\n}\n", start)]


class TestWatchdog(unittest.TestCase):
    dev = (VKA / "vka_dev.c").read_text(encoding="utf-8")

    def test_zero_crlf_in_touched_files(self) -> None:
        for rel in TOUCHED:
            self.assertNotIn(b"\r", (ROOT / rel).read_bytes(), rel)

    def test_driver_calls_are_wrapped_once_after_the_table_is_loaded(self) -> None:
        calls = re.findall(r"X\((VKA_WD_\w+), (vk\w+),", self.dev)
        self.assertEqual(
            {c for _, c in calls},
            {"vkQueueSubmit", "vkWaitForFences", "vkWaitSemaphores", "vkAcquireNextImageKHR", "vkQueuePresentKHR",
             "vkCreateGraphicsPipelines", "vkCreateComputePipelines"},
        )
        load = self.dev.index("VKA_DEVICE_FNS(D)")
        # after the KHR fallbacks (vkWaitSemaphoresKHR) and the FPCR wrappers, so the stamp sits on top of both
        self.assertLess(self.dev.index("vkWaitSemaphoresKHR"), self.dev.index("    wd_wrap();\n"))
        self.assertLess(self.dev.index("    fp_wrap_compiles();\n"), self.dev.index("    wd_wrap();\n"))
        self.assertLess(load, self.dev.index("    wd_wrap();\n"))
        self.assertLess(self.dev.index("vkWaitSemaphoresKHR"), self.dev.index("    pn_hal_timeline_wait_install("))
        self.assertLess(self.dev.index("    pn_hal_timeline_wait_install("), self.dev.index("    wd_wrap();\n"))
        self.assertEqual(self.dev.count("    wd_wrap();\n"), 1)

    def test_guest_and_queue_waits_are_stamped(self) -> None:
        wait = _func(self.dev, "static int wait_mark(const uint64_t *mark, uint64_t fence, uint64_t timeout_ns) {")   # of vka_wait_done and vka_wait_released
        self.assertLess(wait.index("vka_wd_enter(VKA_WD_GUEST_WAIT)"), wait.index("pthread_cond_timedwait"))
        self.assertGreater(wait.index("vka_wd_leave(wd)"), wait.index("pthread_cond_timedwait"))
        worker = (ROOT / "crates/rt-vk-backend/src/diag/host/replay_worker.rs").read_text(encoding="utf-8")
        self.assertIn("vka_wd_enter(WORKER_ROOM)", _func(worker, "fn push(job: Job) {"))
        present = (VKA / "vka_present.c").read_text(encoding="utf-8")
        self.assertIn("vka_wd_enter(VKA_WD_WORKER_ROOM)", _func(present, "uint64_t vka_present_reserve(void) {"))
        self.assertIn("vka_wd_presented();", present)

    def test_one_dump_per_stall_and_the_shared_hang_report(self) -> None:
        main = _func(self.dev, "static void *wd_main(void *arg) {")
        self.assertIn("PnWatchdog wd = {0};", main)
        self.assertIn("pn_sched_watchdog_slice_ms(", main)
        due = main.index("pn_sched_watchdog_due(wd.last_check_ms, now, period)")
        self.assertLess(main.index("pn_sched_qcall_check("), due)
        self.assertLess(due, main.index("atomic_load(&g_wd_n)"))
        self.assertIn("pn_sched_watchdog_look(&wd, &wi)", main)
        self.assertIn("if (act == PnWatchdogAction_Wait) continue;", main)
        self.assertIn("atomic_load(&g_wd_on) ? atomic_load(&g_wd_present_ms) : 0", main)
        self.assertIn("if (act == PnWatchdogAction_DumpCall) wd_dump(", main)   # one dump per stall episode
        self.assertIn("else if (act == PnWatchdogAction_DumpNoPresent) wd_dump(", main)
        self.assertNotIn("fast ? 50000000L", main)   # no inline slice duplicate in C
        self.assertNotIn("int stalled = 0;", main)   # no inline episode duplicate in C
        self.assertNotIn("if (!stalled) { stalled = 1; wd_dump(", main)
        self.assertIn("wd_install(1)", main)
        self.assertIn("wd_install(0)", main)
        self.assertIn("vka_hung()", main)   # no stall dumps once a GPU hang is declared
        dump = _func(self.dev, "static void wd_dump(")
        for needle in ("wd_rss_kb()", "vka_hal_live_thermal()", "vka_exec_hang_report(", "vka_exec_stall_parts()", "crumb_report()"):
            self.assertIn(needle, dump)
        hang = _func(self.dev, "static void hang_declare(uint64_t want, uint64_t at, double s, const char *what) {")
        self.assertIn("crumb_report();", hang)

    def test_off_means_the_drivers_own_pointers(self) -> None:
        wrap = _func(self.dev, "static void wd_wrap(void) {")
        self.assertIn("wd_real_##f = vk.f;", wrap)   # only kept at device creation
        self.assertNotIn("vk.f = wd_##f", wrap)
        inst = _func(self.dev, "static void wd_install(int on) {")
        self.assertIn("__atomic_store_n(&vk.f, on ? (PFN_##f)wd_##f : wd_real_##f, __ATOMIC_RELEASE)", inst)
        self.assertIn("if (atomic_load_explicit(&g_wd_on, memory_order_relaxed))", _func(self.dev, "void vka_wd_presented(void) {") + "\n}")

    def test_breadcrumbs_are_written_after_the_pass_on_the_gpu(self) -> None:
        draw = (VKA / "vka_draw.c").read_text(encoding="utf-8")
        end = _func(draw, "static void rp_end(void) {")   # the body of every pass end (vka_rp_end_why)
        self.assertEqual(end.count("vka_wd_pass_done(g_cb, vka_n_rp);"), 1)   # one call, no logic in vka_draw.c
        self.assertLess(end.index("vkCmdEndRendering(g_cb)"), end.index("vka_wd_pass_done"))
        crumb = _func(self.dev, "void vka_wd_pass_done(")
        self.assertLess(crumb.index("vkCmdPipelineBarrier"), crumb.index("vkCmdUpdateBuffer"))
        self.assertIn("g_wd_on", crumb)
        ready = _func(self.dev, "static int crumb_ready(void) {")
        self.assertIn("VK_MEMORY_PROPERTY_HOST_COHERENT_BIT", ready)
        self.assertIn("vkMapMemory", ready)

    def test_live_switch_is_off_by_default(self) -> None:
        live = (ROOT / "crates" / "rt-config" / "src" / "live.rs").read_text(encoding="utf-8")
        self.assertIn("watchdog_s_bits: AtomicU32::new(0.0f32.to_bits())", live)
        self.assertIn('"DM_VK_WATCHDOG" => {', live)
        self.assertIn('    "DM_VK_WATCHDOG",\n', live)
        header = (ROOT / "engine" / "include" / "pn_engine_config.h").read_text(encoding="utf-8")
        self.assertIn("PN_ATOMIC(uint32_t) watchdog_s_bits;", header)
        env = (ROOT / "peanuts-docs" / "reference" / "env_switches.tsv").read_text(encoding="utf-8")
        self.assertRegex(env, r"(?m)^DM_VK_WATCHDOG\t")
        self.assertIn("return s > 0 ? (uint64_t)(s * 1000.0) : 0;", _func(self.dev, "static uint64_t wd_setting_ms(void) {"))

    def test_conformance_scenario_is_registered(self) -> None:
        conf = (ROOT / "crates/rt-vk-backend/src/diag/host/conformance.rs").read_text(encoding="utf-8")
        self.assertIn('scenario("hal.watchdog", "hal", hal::watchdog)', conf)


if __name__ == "__main__":
    unittest.main()
