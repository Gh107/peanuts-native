# SPDX-License-Identifier: GPL-3.0-only
"""The rest offset of a controller's gyroscope (rt-horizon pad_gyro) against the C it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestPadGyroOldC(unittest.TestCase):
    def test_same_rates_and_offsets_as_the_old_c(self) -> None:
        # compare_pad_gyro.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_pad_gyro.c"), "-O2", "-ffp-contract=off", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
