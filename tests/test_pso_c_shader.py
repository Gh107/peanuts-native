# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Today's vka_shader.c, linked with the Rust it calls, does with the harness' shader libraries what the C did before the modules' words moved to
Rust (crates/rt-pso/tests/c_shader): the words of every module, every answer and every log line, in order."""
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import ROOT, host_hal_lib  # noqa: E402


@unittest.skipUnless(sys.platform == 'linux', 'the harness is built with gcc or clang on Linux')
class CShader(unittest.TestCase):
    def test_todays_c_makes_the_old_sums(self):
        generate = ROOT / 'crates/rt-pso/tests/c_shader/generate.py'
        r = subprocess.run([sys.executable, str(generate), '--new', str(host_hal_lib())], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-4000:])


if __name__ == '__main__':
    unittest.main()
