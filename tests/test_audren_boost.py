# Peanuts Native Core - Audio renderer update boost tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Source tests for the update boost (DM_AUDREN_BOOST): an update runs at the render thread's
priority while it holds the locks the render thread waits for (the render lock through a catch-up
render, the SDK's update lock through the SDK's Update), the switch is off by default, and the
underrun line names the longest gap and the render lock wait. The effect on underruns is measured
on a device."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
AUDREN = ROOT / "engine" / "host" / "hle_audren.c"
AUDIO_OUT = ROOT / "crates" / "rt-horizon" / "src" / "host_os" / "audio_out.rs"


def _func(src: str, header: str, end: str = "\n}\n") -> str:
    start = src.index(header)
    return src[start:src.index(end, start)]


def _returns(code: str) -> int:
    """return statements in code, comments left out"""
    return len(re.findall(r"\breturn\b", re.sub(r"//[^\n]*", "", code)))


class TestAudrenBoost(unittest.TestCase):
    src = AUDREN.read_text(encoding="utf-8")

    def test_no_crlf(self) -> None:
        for p in (AUDREN, Path(__file__)):
            self.assertNotIn(b"\r", p.read_bytes(), p.name)

    def test_switch_read_once_and_off_by_default(self) -> None:
        upd = _func(self.src, "Result, h_ars_Update")
        self.assertIn('static int boost = -1; if (boost < 0) { const char *e = pn_env_get("DM_AUDREN_BOOST"); boost = e && atoi(e) != 0; }', upd)

    def test_boost_spans_catch_up_render_and_sdk_update(self) -> None:
        upd = _func(self.src, "Result, h_ars_Update")
        up = upd.index("if (up != -1000 && setpriority(PRIO_PROCESS, (id_t)gettid(), up))")
        catch_up = upd.index("render_once(a, sys, a->cq[t % CQ]")
        orig = upd.index("Result res = orig(sys, o, on, p, pn, in, inn);")
        down = upd.index("if (up != -1000) { errno = 0; int n = getpriority(PRIO_PROCESS, (id_t)gettid()); if (PN_SCHED(pn_sched_audio_update_unboost(!errno, n), ((void)n, false))) setpriority(PRIO_PROCESS, (id_t)gettid(), nice0); }")
        self.assertLess(up, catch_up)
        self.assertLess(catch_up, orig)
        self.assertLess(orig, down)
        self.assertLess(down, upd.index("return res;"))
        # a failed boost says so once
        self.assertIn('LOG("[RED] audren: the update boost failed (errno %d)", errno)', upd)
        # boost and unboost decisions live in rt-scheduler (no inline duplicate in C)
        self.assertIn("up = PN_SCHED(pn_sched_audio_update_boost(boost, !errno, nice0), -1000);", upd)
        self.assertNotIn("nice0 > -16", upd)
        self.assertNotIn("now == -16", upd)
        # the one early return happens before the boost, so every boosted path reaches the restore
        self.assertEqual(_returns(upd[:up]), 1)
        self.assertEqual(_returns(upd[up:down]), 0)

    def test_render_thread_stays_at_audio_priority(self) -> None:
        self.assertIn("setpriority(PRIO_PROCESS, (id_t)gettid(), -16);", _func(self.src, "static void render_main(void *arg)"))

    def test_underrun_line(self) -> None:
        main = _func(self.src, "static void render_main(void *arg)")
        self.assertIn("longest gap between blocks handed to the output %.1f ms; render lock wait mean %.2f ms / max %.1f ms (last %llu frames)", main)
        # gap and lock-wait tracking lives in rt-scheduler (no inline duplicate in C)
        self.assertIn("PnAudioGapStats st = {0};", main)
        self.assertIn("uint64_t tl = now_ns(); render_lock(); PN_SCHED(pn_sched_audio_gap_lock_wait(&st, now_ns() - tl), ((void)st, (void)tl));", main)
        self.assertIn("else PN_SCHED(pn_sched_audio_gap_appended(&st, now_ns()), (void)0);", main)
        self.assertIn("PN_SCHED(pn_sched_audio_gap_report(&st, 2000, &sr), ((void)sr, false))", main)
        self.assertNotIn("st_lock_sum", main)
        self.assertNotIn("st_gap_max", main)
        self.assertNotIn("st_n >=", main)


class TestUpdateRuleFromScheduler(unittest.TestCase):
    """The renderer update's rule is crates/rt-scheduler's: h_ars_Update asks it for each step and only waits and renders; the C copy of
    the rule is gone, and the unit test links the library (engine/host/tests/Makefile), so its cases run the Rust rule."""

    def test_steps_come_from_rust(self) -> None:
        src = AUDREN.read_text(encoding="utf-8")
        self.assertIn('#include "../include/pn_scheduler.h"', src)
        upd = _func(src, "Result, h_ars_Update")
        self.assertIn("(st = PN_SCHED(pn_sched_audio_update_step(&si), ((void)si, PnAudioUpdateStep_Pass))) != PnAudioUpdateStep_Pass", upd)
        for step in ("PnAudioUpdateStep_WaitForFrame", "PnAudioUpdateStep_WaitForRoom", "PnAudioUpdateStep_CatchUpQueued"):
            self.assertIn(step, upd)
        self.assertIn("si.waited_for_frame = true; si.nothing_rendered_since = r == a->last_r; continue;", upd)
        self.assertIn("si.waited_for_room = true; si.queue_len = t - atomic_load(&a->cq_head); continue;", upd)
        # no second copy of the rule in C
        self.assertNotIn("if (hold && a->updated && r == a->last_r)", upd)
        self.assertNotIn("g_sched_diff", src)

    def test_unit_test_links_the_rule(self) -> None:
        mk = (ROOT / "engine" / "host" / "tests" / "Makefile").read_text(encoding="utf-8")
        self.assertRegex(mk, r"\$\(B\)/t_audren_hold: .*\$\(RT_LIB\)")
        self.assertIn("-o $@ t_audren_hold.c $(call RT_LINK,scheduler horizon)", mk)
        # run builds what its recipe runs; t_audren_work and others of run link the Rust core as well
        self.assertIn("run: $(B)/t_audren_hold", mk)
        self.assertIn("\t$(B)/t_audren_hold\n", mk)
        self.assertNotIn("\t$(B)/t_audren_hold\n\t$(B)/t_swkbd", mk)

    def test_depth_rule_behind_switch(self) -> None:
        """DM_AUDIO_DEPTH=1: the render thread keeps as many blocks in flight as the depth rule says (decided in rt-scheduler); off, the fixed 8."""
        src = AUDIO_OUT.read_text(encoding="utf-8")
        report = _func(src, "fn take_report(", "\n    }\n")
        self.assertIn("let blocks = pn_sched_audio_depth_window(depth, stats.underruns as u32);", report)
        self.assertIn("self.depth.store(blocks, Relaxed);", report)
        self.assertIn("the depth rule (rt-scheduler; 0: not linked) says {} blocks (kept in flight by the in-process renderer with DM_AUDIO_DEPTH=1)", src)
        self.assertIn("pn_sched_audio_depth_in_effect(env_store::audio_depth(), rule)", src)
        ren = AUDREN.read_text(encoding="utf-8")
        self.assertIn("NBUF = PN_AUDIO_DEPTH_DEFAULT_MAX", ren)
        main = _func(ren, "static void render_main(void *arg)")
        self.assertIn("int depth = (int)dm_pcmout_depth(out);", main)
        self.assertIn("while (NBUF - nfree >= depth) {", main)
        self.assertIn("if (NBUF - nfree >= depth) break;", main)
        self.assertIn("next = pn_sched_audio_deadline(next, t, depth, held);", main)
        self.assertNotIn("while (!nfree)", main)

    def test_fallback_compiles_no_call(self) -> None:
        h = (ROOT / "engine" / "include" / "pn_scheduler.h").read_text(encoding="utf-8")
        self.assertIn("#define PN_SCHED(call, fallback) (fallback)", h)
        self.assertIn("#if defined(PN_HAS_RT_SCHEDULER) && PN_HAS_RT_SCHEDULER", h)


class TestConcealment(unittest.TestCase):
    """DM_AUDIO_CONCEAL: off by default, in both fill places (the callback's pull and the feeder ring's take). What it sounds like:
    concealment_and_the_depth_rule in host_os/audio_out/tests.rs."""

    def test_switch(self) -> None:
        store = (ROOT / "crates" / "rt-config" / "src" / "env_store.rs").read_text(encoding="utf-8")
        self.assertIn('*ON.get_or_init(|| switch("DM_AUDIO_CONCEAL") == Some(true))', store)

    def test_both_fill_places(self) -> None:
        pull = _func(AUDIO_OUT.read_text(encoding="utf-8"), "unsafe fn pull(", "\n    }\n")
        # before the volume, so the fade is scaled like the samples around it
        self.assertLess(pull.index("pn_sched_audio_conceal_fill"), pull.index("self.volume.load(Relaxed)"))
        take = _func((AUDIO_OUT.parent / "audio_out" / "device.rs").read_text(encoding="utf-8"), "unsafe fn take(", "\n    }\n")
        self.assertIn("pn_sched_audio_conceal_fill(", take)

    def test_no_callback_reads_the_switches_first(self) -> None:
        """A first look at a switch takes the store's lock: Device::open takes it, before any callback runs."""
        opened = _func((AUDIO_OUT.parent / "audio_out" / "device.rs").read_text(encoding="utf-8"), "pub(super) fn open(", "\n    }\n")
        self.assertLess(opened.index("env_store::audio_conceal(), env_store::audio_mute()"), opened.index("self.try_open(RATE)"))


if __name__ == "__main__":
    unittest.main()
