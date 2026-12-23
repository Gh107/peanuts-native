# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Today's C of engine/gfx/nvn, linked with the Rust it calls, answers, calls and logs what the C did before a part of it moved to Rust
(crates/rt-nvn/tests/old_c)."""
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import ROOT, host_hal_lib  # noqa: E402


@unittest.skipUnless(sys.platform == 'linux', 'the harness is built with gcc or clang on Linux')
class NvnOldC(unittest.TestCase):
    def old_sums(self, part):
        generate = ROOT / 'crates/rt-nvn/tests/old_c/generate.py'
        r = subprocess.run([sys.executable, str(generate), '--new', str(host_hal_lib()), part], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])

    def test_programs(self):
        self.old_sums('programs')

    def test_desc_pools(self):
        self.old_sums('desc_pools')

    def test_memory_pools(self):
        self.old_sums('memory_pools')

    def test_virtual_pools(self):
        self.old_sums('virtual_pools')

    def test_cmd_memory(self):
        self.old_sums('cmd_memory')

    def test_record(self):
        self.old_sums('record')

    def test_tex_layout(self):
        self.old_sums('tex_layout')

    def test_write_texels(self):
        self.old_sums('write_texels')

    def test_textures(self):
        self.old_sums('textures')

    def test_sync(self):
        self.old_sums('sync')

    def test_flushed_textures(self):
        self.old_sums('flushed_textures')

    def test_present(self):
        self.old_sums('present')

    def test_dirty(self):
        self.old_sums('dirty')

    def test_capture(self):
        self.old_sums('capture')

    def test_device_info(self):
        self.old_sums('device_info')


if __name__ == '__main__':
    unittest.main()
