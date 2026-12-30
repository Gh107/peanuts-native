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
AUDREN = ROOT / "crates" / "rt-horizon" / "src" / "host_os" / "audio_renderer.rs"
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
        store = (ROOT / "crates" / "rt-config" / "src" / "env_store.rs").read_text(encoding="utf-8")
        self.assertIn('*ON.get_or_init(|| switch("DM_AUDREN_BOOST") == Some(true))', store)

    def test_boost_spans_catch_up_render_and_sdk_update(self) -> None:
        """What a game's update sees of it: boost_process in host_os/audio_renderer/tests.rs"""
        upd = _func(self.src, 'unsafe extern "C" fn update(')
        up = upd.index("if !set_nice(raised)")
        catch_up = upd.index("render_once(")
        orig = upd.index("let result = sdk();")
        down = upd.index("if raised && pn_sched_audio_update_unboost(true, nice()) {")
        self.assertLess(up, catch_up)
        self.assertLess(catch_up, orig)
        self.assertLess(orig, down)
        # a failed boost says so once
        self.assertIn("[RED] audren: the update boost failed (errno {})", upd)
        # boost and unboost decisions live in rt-scheduler
        self.assertIn("pn_sched_audio_update_boost(boost, true, nice_before)", upd)
        # the one early return happens before the boost, so every boosted path reaches the restore
        self.assertEqual(_returns(upd[:up]), 1)
        self.assertEqual(_returns(upd[up:]), 0)

    def test_render_thread_stays_at_audio_priority(self) -> None:
        self.assertIn("set_nice(AUDIO_NICE);", _func(self.src, 'unsafe extern "C" fn render_thread('))
        native = (AUDREN.parent / "native.rs").read_text(encoding="utf-8")
        self.assertIn("pub(super) const AUDIO_NICE: c_int = -16;", native)

    def test_underrun_line(self) -> None:
        main = _func(self.src, 'unsafe extern "C" fn render_thread(')
        self.assertIn("longest gap between blocks handed to the output {:.1} ms; render lock wait mean {:.2} ms / max {:.1} ms (last {} frames)", main)
        # gap and lock-wait tracking lives in rt-scheduler
        wait = main.index("let rendering = RENDER.lock();")
        self.assertLess(main.index("let before = now_ns();"), wait)
        self.assertLess(wait, main.index("pn_sched_audio_gap_lock_wait(&mut gaps, now_ns().wrapping_sub(before));"))
        self.assertIn("pn_sched_audio_gap_appended(&mut gaps, now_ns());", main)
        self.assertIn("pn_sched_audio_gap_report(&mut gaps, 2000, &mut report)", main)


class TestUpdateRuleFromScheduler(unittest.TestCase):
    """The renderer update's rule is crates/rt-scheduler's: update asks it for each step and only waits and renders."""

    def test_steps_come_from_the_rule(self) -> None:
        upd = _func(AUDREN.read_text(encoding="utf-8"), 'unsafe extern "C" fn update(')
        self.assertIn("match pn_sched_audio_update_step(&step) {", upd)
        for step in ("WaitForFrame", "WaitForRoom", "CatchUpQueued", "CatchUpDropped"):
            self.assertIn("UpdateStep::" + step, upd)

    def test_the_frame_is_copied_under_the_lock(self) -> None:
        """Copied after the unlock, the block played was a newer catch-up frame (Fire Emblem: Three Houses' crackle)."""
        main = _func(AUDREN.read_text(encoding="utf-8"), 'unsafe extern "C" fn render_thread(')
        self.assertLess(main.index("to.copy_from_nonoverlapping(source.cast(), n);"), main.index("drop(rendering);"))

    def test_depth_rule_behind_switch(self) -> None:
        """DM_AUDIO_DEPTH=1: the render thread keeps as many blocks in flight as the depth rule says (decided in rt-scheduler); off, the fixed 8."""
        src = AUDIO_OUT.read_text(encoding="utf-8")
        report = _func(src, "fn take_report(", "\n    }\n")
        self.assertIn("let blocks = pn_sched_audio_depth_window(depth, stats.underruns as u32);", report)
        self.assertIn("self.depth.store(blocks, Relaxed);", report)
        self.assertIn("the depth rule (rt-scheduler; 0: not linked) says {} blocks (kept in flight by the in-process renderer with DM_AUDIO_DEPTH=1)", src)
        self.assertIn("pn_sched_audio_depth_in_effect(env_store::audio_depth(), rule)", src)
        main = _func(AUDREN.read_text(encoding="utf-8"), 'unsafe extern "C" fn render_thread(')
        self.assertIn("let depth = depth(output);", main)
        self.assertIn("while in_flight(free_len) >= depth {", main)
        self.assertIn("next = pn_sched_audio_deadline(next, now, depth, held);", main)

    def test_fallback_compiles_no_call(self) -> None:
        """For the callers that are still C."""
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
