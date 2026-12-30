# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Today's state, key and dynamic state code of vka_draw.c, linked with the Rust it calls, makes what the C made before that part moved to Rust
(crates/rt-vk-backend/tests/c_state). cargo test holds the Rust to the records and the draws; this also covers what stayed in C: programs, pools,
handles read from guest memory and a mod library's viewport. What vka_tex.c, vka_tbuf.c and vka_bcn_fallback.c made of textures is held
to the same in tests/c_texture, tests/c_registry, tests/c_lifetime and tests/c_writes, the windows over virtual pools of vka_mem.c in tests/c_windows and all else in that
file in tests/c_memory, the clears and copies of vka_exec.c in tests/c_replay, and what vka_present.c drew into the swapchain images in tests/c_present.
to the same in tests/c_texture, tests/c_lifetime and tests/c_writes, the windows over virtual pools of vka_mem.c in tests/c_windows and all else in that
file in tests/c_memory, the clears and copies of vka_exec.c in tests/c_replay, what vka_present.c drew into the swapchain images in tests/c_present, and
what it did with the window in tests/c_swapchain.
to the same in tests/c_texture, tests/c_lifetime and tests/c_writes, the windows over virtual pools of vka_mem.c in tests/c_windows and all else in that
file in tests/c_memory, the clears, copies and DrawTexture of vka_exec.c in tests/c_replay, and what vka_present.c drew into the swapchain images in tests/c_present.
tests/c_exec has nothing left in C to link: its sums are made again from the C before the move."""
import re
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import ROOT, c_host_lib, host_hal_lib  # noqa: E402


@unittest.skipUnless(sys.platform == 'linux', 'the harness is built with gcc or clang on Linux')
class CState(unittest.TestCase):
    def makes_the_old_sums(self, part: str, how: str = '--new', lib=host_hal_lib):
        generate = ROOT / 'crates/rt-vk-backend/tests' / part / 'generate.py'
        r = subprocess.run([sys.executable, str(generate), how, str(lib())], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])

    def test_state_key_and_dynamic_state(self):
        self.makes_the_old_sums('c_state')

    def test_textures(self):
        self.makes_the_old_sums('c_texture')

    def test_what_a_texture_id_stands_for(self):
        self.makes_the_old_sums('c_registry')

    def test_image_lifetimes(self):
        self.makes_the_old_sums('c_lifetime')

    def test_windows_over_virtual_pools(self):
        self.makes_the_old_sums('c_windows')

    def test_writes_into_textures(self):
        self.makes_the_old_sums('c_writes')

    def test_guest_memory(self):
        self.makes_the_old_sums('c_memory', lib=lambda: c_host_lib('rt-host', 'rt-memory/c-dirty'))

    def test_present_drawing(self):
        self.makes_the_old_sums('c_present')

    def test_swapchain(self):
        self.makes_the_old_sums('c_swapchain')

    def test_no_pool_slot_names_a_view_that_is_gone(self):
        self.makes_the_old_sums('c_lifetime', '--slots')

    def test_images_without_their_texture_object(self):
        self.makes_the_old_sums('c_lifetime', '--orphans')

    def test_clears_and_copies(self):
        self.makes_the_old_sums('c_replay')

    def test_queries_times_and_effects_after_a_fence(self):
        generate = ROOT / 'crates/rt-vk-backend/tests/c_exec/generate.py'
        base = re.search("^BASE = '(.+)'", generate.read_text(encoding='utf-8'), re.M)[1]
        if subprocess.run(['git', 'cat-file', '-e', base], cwd=ROOT, capture_output=True).returncode:
            self.skipTest(f'{base} is not in this clone')   # (a shallow one; cargo test holds the Rust to sums.txt all the same)
        r = subprocess.run([sys.executable, str(generate), '--check'], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])


if __name__ == '__main__':
    unittest.main()
