# SPDX-License-Identifier: GPL-3.0-only
"""Where Unreal Engine's allocator is in a main (rt-horizon ue_malloc) against the C of engine/host/hle_uemalloc.c and ue_malloc_row.h it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestUeMallocOldC(unittest.TestCase):
    def test_same_rows_and_vtables_as_the_old_c(self) -> None:
        # compare_ue_malloc.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_ue_malloc.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
