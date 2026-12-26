# SPDX-License-Identifier: GPL-3.0-only
"""The guest block's alias region (rt-memory guest_layout) against the C it was ported from (crates/rt-memory/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestGuestLayoutOldC(unittest.TestCase):
    def test_same_sizes_and_bounds_as_the_old_c(self) -> None:
        # compare_guest_layout.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-memory/tests/old_c/compare_guest_layout.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")

    def test_sizes_of_real_profiles(self) -> None:
        run_native(str(ROOT / "engine/host/tests/t_guest_layout.c"), "-O1", "-Wall", "-Wextra", "-Werror", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
