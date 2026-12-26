# SPDX-License-Identifier: GPL-3.0-only
"""What an engine's own frame rate limit holds at a cap (rt-horizon fps_lock) against the C of engine/host/hle_fpslock.c it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestFpsLockOldC(unittest.TestCase):
    def test_same_values_as_the_old_c(self) -> None:
        # compare_fps_lock.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_fps_lock.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
