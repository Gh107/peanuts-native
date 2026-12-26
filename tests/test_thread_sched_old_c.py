# SPDX-License-Identifier: GPL-3.0-only
"""The class of a guest thread and the recording thread's priority in rt-scheduler (thread_sched) against the C of engine/host/hle_thread.c and
engine/gfx/vk_android/vka_exec.c they were ported from (crates/rt-scheduler/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestThreadSchedOldC(unittest.TestCase):
    def test_same_classes_and_priorities_as_the_old_c(self) -> None:
        # compare_thread_sched.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-scheduler/tests/old_c/compare_thread_sched.c"), "-O2", "-Wall", "-Werror", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
