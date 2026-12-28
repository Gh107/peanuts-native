# SPDX-License-Identifier: GPL-3.0-only
"""A RomFS image's index (rt-horizon romfs_image) against the C of engine/host/romfs_image.h it was ported from (crates/rt-horizon/tests/old_c)."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib


@unittest.skipIf(sys.platform == "win32" or not HOST_CC, "requires a Unix C compiler")
class TestRomfsImageOldC(unittest.TestCase):
    def test_same_images_and_errors_as_the_old_c(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "compare_romfs_image"
            subprocess.run([HOST_CC, "-O1", "-g", "-Wall", f"-I{ROOT / 'engine/host'}", str(ROOT / "crates/rt-horizon/tests/old_c/compare_romfs_image.c"),
                            str(host_hal_lib()), "-lpthread", "-ldl", "-lm", "-o", str(exe)], check=True)
            run = subprocess.run([str(exe), tmp], capture_output=True, text=True, errors="replace", timeout=300)
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr[-2000:])


if __name__ == "__main__":
    unittest.main()
