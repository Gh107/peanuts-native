# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the Android AVC decoder with the host MediaCodec stand-in."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


@unittest.skipIf(sys.platform == "win32", "The MediaCodec stand-in uses fork and exec")
class AndroidAvc(unittest.TestCase):
    def test_mediacodec_reordering(self) -> None:
        host_tests = Path(__file__).resolve().parents[1] / "engine/host/tests"
        env = os.environ.copy()
        env.pop("DM_AVC_REORDER_AUTO", None)
        with tempfile.TemporaryDirectory() as build:
            subprocess.run(["make", "-C", host_tests, f"B={build}", "android-mavc"], env=env, check=True)


if __name__ == "__main__":
    unittest.main()
