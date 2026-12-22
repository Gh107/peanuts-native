# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Today's state, key and dynamic state code of vka_draw.c, linked with the Rust it calls, makes what the C made before that part moved to Rust
(crates/rt-vk-backend/tests/c_state). cargo test holds the Rust to the records and the draws; this also covers what stayed in C: programs, pools,
handles read from guest memory and a mod library's viewport."""
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import ROOT, host_hal_lib  # noqa: E402


@unittest.skipUnless(sys.platform == 'linux', 'the harness is built with gcc or clang on Linux')
class CState(unittest.TestCase):
    def test_todays_c_makes_the_old_sums(self):
        generate = ROOT / 'crates/rt-vk-backend/tests/c_state/generate.py'
        r = subprocess.run([sys.executable, str(generate), '--new', str(host_hal_lib())], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])


if __name__ == '__main__':
    unittest.main()
