# SPDX-License-Identifier: GPL-3.0-only
"""The descriptor pool ranges and command memory rooms of rt-memory against the C code they were ported from."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestNvnAllocCompare(unittest.TestCase):
    def test_same_results_and_tables_as_the_old_c(self) -> None:
        run_native("t_nvn_alloc_compare.c", "-O2", "-Wall", "-Wextra", "-Werror", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
