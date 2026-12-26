# SPDX-License-Identifier: GPL-3.0-only
"""The frame limiter's schedule (rt-scheduler frame_limit) against the C it was ported from (crates/rt-scheduler/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestFrameLimitOldC(unittest.TestCase):
    def test_same_waits_and_deadlines_as_the_old_c(self) -> None:
        # compare_frame_limit.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-scheduler/tests/old_c/compare_frame_limit.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
