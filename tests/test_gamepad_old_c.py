# SPDX-License-Identifier: GPL-3.0-only
"""The gamepad mapping of rt-horizon (gamepad) against the C of engine/host/android/input_map.c it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestGamepadOldC(unittest.TestCase):
    def test_same_maps_and_reads_as_the_old_c(self) -> None:
        # compare_gamepad.c by its full path: run_native looks in tests/native. No fused multiply-adds, which Rust does not make: they round some stick values the other way
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_gamepad.c"), "-O2", "-ffp-contract=off", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
