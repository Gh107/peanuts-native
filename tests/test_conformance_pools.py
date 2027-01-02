# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The conformance suite gives a check's memory back as a game does (rt-vk-backend diag/host/conformance/scene.rs Pool). Without that the next check got the same
address with fresh pages while the replay still had the last pool's memory placed there: with Turnip five checks read zeros."""
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import HOST_CC, ROOT, replay_host_lib  # noqa: E402


@unittest.skipUnless(sys.platform == 'linux' and HOST_CC, 'vka_mem.c runs on Linux, against a driver of the test\'s own')
class ConformancePools(unittest.TestCase):
    def checks(self, *how: str) -> subprocess.CompletedProcess:
        memory = runpy.run_path(str(ROOT / 'crates/rt-vk-backend/tests/c_memory/generate.py'))
        parts = ('crates/rt-vk-backend/tests/c_memory/stubs.c', 'engine/gfx/vk_android/vka_mem.c', 'tests/native/t_conformance_pools.c')
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            (tmp / 'game_profile.h').write_bytes((ROOT / 'engine/peanuts/profile/game_profile_generic.h').read_bytes())
            (tmp / 'checks.c').write_text('#define NEW 1\n' + ''.join(f'#include "{ROOT / p}"\n' for p in parts), encoding='utf-8')
            # what else the suite calls of the replay is not there, and is not called
            subprocess.run([HOST_CC, '-w', '-O1', '-g', '-std=gnu11', '-ffunction-sections', '-Wl,--gc-sections,--wrap=vka_hal_defaults', '-Wl,--unresolved-symbols=ignore-all',
                            '-include', 'stdbool.h', '-include', ROOT / 'crates/desktop-host/include/desktop_compat.h', f'-I{tmp}',
                            *(f'-D{d}' for d in memory['DEFINES']), *(f'-I{ROOT / i}' for i in memory['INCLUDES']), tmp / 'checks.c',
                            replay_host_lib('rt-memory/c-dirty'), '-o', tmp / 'checks', '-lm', '-lpthread', '-ldl', '-lz'], check=True)
            return subprocess.run([tmp / 'checks', *how], capture_output=True, text=True, errors='replace', timeout=60)

    def test_the_cpu_reads_what_the_gpu_wrote_in_every_check(self):
        r = self.checks()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-2000:])

    def test_it_notices_memory_that_goes_without_a_word(self):
        r = self.checks('--without-a-word')
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr[-2000:])


if __name__ == '__main__':
    unittest.main()
