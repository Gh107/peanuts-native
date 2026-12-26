# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""An address the GPU was given in a live memory pool stays placed (engine/gfx/vk_android/vka_mem.c with crates/rt-memory pool_heir.rs and seg_linger.rs), whatever
the game's threads, the replay thread and the sweeps do meanwhile. crates/rt-memory/tests/placed_pools has the threads; a seed is one order of theirs."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import ROOT, host_hal_lib  # noqa: E402

sys.path.insert(0, str(ROOT / 'crates/rt-memory/tests/placed_pools'))
import build as placed_pools  # noqa: E402

# The replay thread asks between its submissions, or while it records one and nothing it waits for may wait for the GPU; there is no memory now and then
BETWEEN, RECORDING, NO_MEMORY = 0, 1, 8
# What keeps an address placed and the threads going, each taken out: some order of the threads has to show it
WITHOUT = {
    'an heir where the segment has a hole': ('        if (heir_takes(k, false)) continue;\n',
                                             '        if (!pn_mem_holes_over(g_hole, g_sg[k].lo, g_sg[k].hi) && heir_takes(k, false)) continue;\n', BETWEEN),
    'the note of what the replay thread was told': ('g_pool[i].told = 1;', ';', BETWEEN),
    'an heir of what lingered': ('return heir_takes(k, told) ? 2 : detach(k, v);', 'return detach(k, v);', BETWEEN),
    'the segments of a pool being placed': ('g_pool[i].held ? g_pool[i].held : &g_pool[i].segs', '&g_pool[i].segs', BETWEEN),
    'the replay thread passing a give-back by': ('if (!on_replay_thread()) return pend_wait_as(', 'return pend_wait_as(', RECORDING),
    'the replay thread passing a placement by': ('busy && on_replay_thread() && pn_mem_pend_busy(0, UINT64_MAX)', '0', RECORDING),
    'the news of a give-back to who waits for a placement': ('    pthread_cond_broadcast(&g_lzcv);   // (the replay thread does not', '    // (the replay thread does not', RECORDING),
    'the pages going back under the lock': ('        taken = mmap((void *)lo, hi - lo, PROT_NONE, PLAT_GUEST_MAP | MAP_FIXED, -1, 0) != MAP_FAILED;', '        taken = 0;', BETWEEN),   # (the host's own map, after the hook)
    'the asks put off': ('        if (!placed) pn_mem_late_push(', '        if (0) pn_mem_late_push(', RECORDING),
    'a pool that found no memory staying open': ('if (whole && placed) {', 'if (whole && (placed || !pe.part)) {', NO_MEMORY),
    'the rounds trying a pool that found none': ('waits && (!t_round || g_pool[i].waits == t_round))', 'waits)', NO_MEMORY),
}


@unittest.skipUnless(sys.platform == 'linux', 'the threads are built with gcc or clang on Linux')
class PlacedPools(unittest.TestCase):
    def failures(self, source, seeds, how):
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / 'placed_pools'
            placed_pools.build(str(host_hal_lib()), str(exe), source)
            for seed in seeds:
                run = subprocess.run([exe, str(seed), '200', str(how)], capture_output=True, text=True, timeout=120)
                if run.returncode:
                    yield run.stdout[-3000:] + run.stderr[-1000:]

    def test_what_a_live_pool_was_asked_for_stays_placed(self):
        source = (ROOT / placed_pools.SOURCE).read_text(encoding='utf-8')
        for how in (BETWEEN, RECORDING, NO_MEMORY, RECORDING | NO_MEMORY):
            with self.subTest(how=how):
                self.assertIsNone(next(self.failures(source, range(1, 151), how), None))

    def test_a_pool_whose_head_is_placed_is_not_given_up(self):
        source = (ROOT / placed_pools.SOURCE).read_text(encoding='utf-8')
        narrows = source
        for only in ('!t_round && (len == UINT64_MAX', '!t_round   // (a round is about what is not placed of a pool, and the scan below ends its wait)\n        && !lingers('):
            self.assertEqual(source.count(only), 1)
            narrows = narrows.replace(only, only.partition('&& ')[2])
        for text, ends in ((source, 0), (narrows, 1)):
            with self.subTest(ends=ends), tempfile.TemporaryDirectory() as tmp:
                exe = Path(tmp) / 'placed_pools'
                placed_pools.build(str(host_hal_lib()), str(exe), text)
                run = subprocess.run([exe, 'head'], capture_output=True, text=True, timeout=120)
                self.assertEqual(run.returncode, ends, run.stdout + run.stderr)

    def test_the_threads_find_what_is_missing(self):
        source = (ROOT / placed_pools.SOURCE).read_text(encoding='utf-8')
        for what, (there, gone, how) in WITHOUT.items():
            with self.subTest(what):
                self.assertEqual(source.count(there), 1)
                self.assertIsNotNone(next(self.failures(source.replace(there, gone), range(1, 301), how), None))


if __name__ == '__main__':
    unittest.main()
