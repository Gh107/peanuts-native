# SPDX-License-Identifier: GPL-3.0-only
"""Unreal Engine's allocator (rt-horizon ue_malloc) against the C of engine/host/hle_uemalloc.c and ue_malloc_row.h it was ported from (crates/rt-horizon/tests/old_c)."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib, run_native
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib, run_native


@unittest.skipIf(sys.platform == "win32" or not HOST_CC, "requires a Unix C compiler")
class TestUeMallocOldC(unittest.TestCase):
    def test_same_rows_and_vtables_as_the_old_c(self) -> None:
        # compare_ue_malloc.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_ue_malloc.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")

    def test_the_heap_its_gate_and_its_log_as_the_old_c(self) -> None:
        """compare_ue_heap.c also finds the take-over of SetMemoryAllocatorForThreadLocal in the swforce table, as loader.c does. DM_UE_FREE_CHECK is read once: a run without and one with it"""
        lib = host_hal_lib()
        with tempfile.TemporaryDirectory() as tmp:
            exe = Path(tmp) / "compare_ue_heap"
            subprocess.run([HOST_CC, "-O1", "-g", "-Wall", f"-I{ROOT / 'engine/include'}", str(ROOT / "crates/rt-horizon/tests/old_c/compare_ue_heap.c"), str(lib),
                            "-lpthread", "-ldl", "-lm", "-o", str(exe)], check=True)
            for check in "0", "1":
                with self.subTest(free_check=check):
                    run = subprocess.run([str(exe), tmp, check], capture_output=True, text=True, errors="replace", timeout=300)
                    self.assertEqual(run.returncode, 0, run.stdout + run.stderr[-2000:])


if __name__ == "__main__":
    unittest.main()
