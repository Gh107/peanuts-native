# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""A game's thread that finalizes a memory pool waits neither for the GPU nor for the copy of its bytes (engine/gfx/vk_android/vka_mem.c gpb_pool_del, crates/rt-memory
seg_linger.rs), and what it, the GPU or a new pool at that address reads there meanwhile is what the game wrote. tests/native/t_pool_churn.c is the game."""
import os
import re
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import HOST_CC, ROOT, c_host_lib  # noqa: E402

PARTS = ('crates/rt-vk-backend/tests/c_memory/stubs.c', 'engine/gfx/vk_android/vka_mem.c', 'tests/native/t_pool_churn.c')
ON_ITS_THREAD, ON_THE_GAMES, WITHOUT_LINGERING = '1', '0', '2'
NOT_MEASURED = ('6', '7')   # AHardwareBuffers (Arm's driver) and placed maps (PanVK), DM_VK_GIVEBACK_ASYNC not set
SMALL = '8'
OTHER_DRIVERS = ('3', '4', '5')   # vkFreeMemory takes the range down; exported memory; AHardwareBuffers


@unittest.skipUnless(sys.platform == 'linux' and HOST_CC, 'vka_mem.c runs on Linux, against a driver of the test\'s own')
class PoolChurn(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.dir = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.dir.cleanup)
        cls.memory = memory = runpy.run_path(str(ROOT / 'crates/rt-vk-backend/tests/c_memory/generate.py'))
        cls.tmp, cls.lib = tmp, lib = Path(cls.dir.name), str(c_host_lib('rt-host', 'rt-memory/c-dirty'))
        (tmp / 'game_profile.h').write_bytes((ROOT / 'engine/peanuts/profile/game_profile_generic.h').read_bytes())
        (tmp / 'churn.c').write_text('#define NEW 1\n' + ''.join(f'#include "{ROOT / p}"\n' for p in PARTS), encoding='utf-8')
        cls.exe = tmp / 'churn'
        subprocess.run([HOST_CC, '-w', '-O1', '-g', '-std=gnu11', '-ffunction-sections', '-Wl,--gc-sections,--wrap=vka_hal_defaults', '-include', 'stdbool.h',
                        '-include', ROOT / 'crates/desktop-host/include/desktop_compat.h', f'-I{tmp}', *(f'-D{d}' for d in memory['DEFINES']),
                        *(f'-I{ROOT / i}' for i in memory['INCLUDES']), tmp / 'churn.c', lib, '-o', cls.exe, '-lm', '-lpthread', '-ldl'], check=True)

    def churn(self, *args: str) -> tuple[float, int, str]:
        """Milliseconds the game's thread spent ending pools, and how often it waited for the GPU there"""
        r = subprocess.run([self.exe, *args], capture_output=True, text=True, errors='replace', timeout=120)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-2000:])
        found = re.search(r': ([\d.]+) ms in them on the game\'s thread, .*?, (\d+) waits for the GPU', r.stdout)
        return float(found[1]), int(found[2]), r.stdout

    def test_the_games_thread_does_not_give_back(self):
        before, waited, old = self.churn('150', WITHOUT_LINGERING)
        self.assertGreater(waited, 20)
        now, waits, said = self.churn('150', ON_ITS_THREAD)
        self.assertIn('with the thread', said)
        self.assertLessEqual(waits, 4, said)   # (the first four show what the driver leaves of a range)
        self.assertLess(now * 5, before, said)
        allocations = [int(re.search(r'(\d+) allocations', text)[1]) for text in (old, said)]
        self.assertLess(allocations[1] * 3, allocations[0] * 2)   # (a segment's memory serves the next of its size)

    def test_only_a_measured_driver_has_the_thread_by_itself(self):
        for how in NOT_MEASURED:
            with self.subTest(how=how):
                self.assertIn('without the thread', self.churn('60', how)[2])

    def test_spares_reduce_allocations_on_frees_late_drivers_without_thread(self):
        _, _, no_spares = self.churn('120', ON_THE_GAMES)
        no_spares_allocs = int(re.search(r'(\d+) allocations', no_spares)[1])
        for how in NOT_MEASURED:
            with self.subTest(how=how):
                _, _, said = self.churn('120', how)
                self.assertIn('without the thread', said)
                allocs = int(re.search(r'(\d+) allocations', said)[1])
                self.assertLess(allocs, no_spares_allocs, said)

    def test_small_pools_share_blocks_and_keep_their_bytes(self):
        for failing in ('0', '3'):   # (the program looks at every other pool whenever one ends)
            with self.subTest(failing=failing):
                said = self.churn('200', SMALL, failing)[2]
                ends, allocations = int(re.match(r'(\d+) ends', said)[1]), int(re.search(r'(\d+) allocations', said)[1])
                self.assertGreater(ends, 200, said)
                self.assertLess(allocations, 25, said)

    def test_the_bytes_are_right_in_the_worlds_of_c_memory(self):
        os.environ['BESIDE'] = '1'   # (inputs.c: with the give-back thread)
        self.addCleanup(os.environ.pop, 'BESIDE')
        said = self.memory['run'](ROOT, self.lib, self.tmp, None).splitlines()
        self.assertEqual([w for w in said if not w.endswith(' holds')], [])
        self.assertEqual(len(said), self.memory['WORLDS'])

    def test_the_bytes_are_right_when_allocations_fail(self):
        for how in (ON_ITS_THREAD, ON_THE_GAMES, *OTHER_DRIVERS):
            with self.subTest(how=how):
                said = self.churn('100', how, '3')[2]
                if how == ON_THE_GAMES:   # (elsewhere kept memory may serve every pool that found none)
                    self.assertNotIn(' 0 without memory', said)


if __name__ == '__main__':
    unittest.main()
