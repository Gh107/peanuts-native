# SPDX-License-Identifier: GPL-3.0-only
"""The big host stack a take-over runs on (crates/rt-scheduler/src/big_stack.rs) against the C it was (crates/rt-scheduler/tests/old_c)."""

import platform
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib


@unittest.skipUnless(HOST_CC and sys.platform != "win32" and platform.machine() in ("arm64", "aarch64"), "the entry is arm64 assembly")
class TestBigStackOldC(unittest.TestCase):
    def test_same_calls_as_the_old_c(self) -> None:
        source = ROOT / "crates/rt-scheduler/tests/old_c/compare_big_stack.c"
        lib = host_hal_lib()
        with tempfile.TemporaryDirectory() as tmp:
            said = []
            for name, args in (("old", ["-DOLD_C"]), ("new", [lib])):
                exe = Path(tmp, name)
                subprocess.run([HOST_CC, "-std=gnu11", "-D_GNU_SOURCE", "-O1", "-Wall", "-Werror", source, *args, "-o", exe, "-lpthread", "-ldl", "-lm"], check=True)
                said.append(subprocess.run([exe], check=True, capture_output=True, text=True, timeout=60).stdout)
        self.assertEqual(said[0], said[1])
        self.assertIn("8 of 8 stacks given back", said[1])


if __name__ == "__main__":
    unittest.main()
