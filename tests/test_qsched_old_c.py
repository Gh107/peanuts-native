# SPDX-License-Identifier: GPL-3.0-only
"""The replay's queue scheduler with rt-scheduler's fences and event words against the C it was (crates/rt-scheduler/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-scheduler/tests/old_c"


class TestQueueSchedulerOldC(unittest.TestCase):
    def test_same_order_signals_and_state_as_the_old_c(self) -> None:
        # compare_qsched.c by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_qsched.c"), OLD_C / "qsched_old.c", OLD_C / "qsched_new.c", "-O2", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
