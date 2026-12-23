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

# What keeps an address placed, each taken out: some order of the threads has to show it
WITHOUT = {
    'an heir where the segment has a hole': ('        if (heir_takes(k, false)) continue;\n',
                                             '        if (!pn_mem_holes_over(g_hole, g_sg[k].lo, g_sg[k].hi) && heir_takes(k, false)) continue;\n'),
    'the note of what the replay thread was told': ('g_pool[i].told = 1;', ';'),
    'an heir of what lingered': ('return heir_takes(k, true) ? 2 : detach(k, v);', 'return detach(k, v);'),
    'the segments of a pool being placed': ('g_pool[i].held ? g_pool[i].held : &g_pool[i].segs', '&g_pool[i].segs'),
}


@unittest.skipUnless(sys.platform == 'linux', 'the threads are built with gcc or clang on Linux')
class PlacedPools(unittest.TestCase):
    def failures(self, source, seeds):
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / 'placed_pools'
            placed_pools.build(str(host_hal_lib()), str(exe), source)
            for seed in seeds:
                run = subprocess.run([exe, str(seed), '200'], capture_output=True, text=True, timeout=120)
                if run.returncode:
                    yield run.stdout[-3000:] + run.stderr[-1000:]

    def test_what_a_live_pool_was_asked_for_stays_placed(self):
        source = (ROOT / placed_pools.SOURCE).read_text(encoding='utf-8')
        self.assertIsNone(next(self.failures(source, range(1, 301)), None))

    def test_the_threads_find_what_is_missing(self):
        source = (ROOT / placed_pools.SOURCE).read_text(encoding='utf-8')
        for what, (there, gone) in WITHOUT.items():
            with self.subTest(what):
                self.assertEqual(source.count(there), 1)
                self.assertIsNotNone(next(self.failures(source.replace(there, gone), range(1, 301)), None))


if __name__ == '__main__':
    unittest.main()
