# SPDX-License-Identifier: GPL-3.0-only
"""Raw global memory's table as rt-memory writes it against the C it was (crates/rt-memory/tests/old_c/compare_gmem_table.c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestGmemTableOldC(unittest.TestCase):
    def test_same_bytes_as_the_old_c(self) -> None:
        # by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-memory/tests/old_c/compare_gmem_table.c"), "-O2", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
