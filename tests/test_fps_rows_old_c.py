# SPDX-License-Identifier: GPL-3.0-only
"""The frame rate rows of a game's profile (rt-horizon fps_rows) against the C of engine/host/fpslocker_rows.h they were ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestFpsRowsOldC(unittest.TestCase):
    def test_same_rows_as_the_old_c(self) -> None:
        # compare_fps_rows.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_fps_rows.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
