# SPDX-License-Identifier: GPL-3.0-only
"""rt-companion's overlay bars against the C of engine/peanuts/peanuts_graph.c they were ported from (crates/rt-companion/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestGraphOldC(unittest.TestCase):
    def test_same_pixels_and_corners_as_the_old_c(self) -> None:
        # compare_graph.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-companion/tests/old_c/compare_graph.c"), "-O2", "-ffp-contract=off", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
