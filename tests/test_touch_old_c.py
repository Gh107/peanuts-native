# SPDX-License-Identifier: GPL-3.0-only
"""rt-horizon's touch screen against the C of engine/host/hle_touch.c it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestTouchOldC(unittest.TestCase):
    def test_same_touches_history_and_gestures_as_the_old_c(self) -> None:
        # compare_touch.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_touch.c"), "-O2", "-ffp-contract=off", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
