# SPDX-License-Identifier: GPL-3.0-only
"""The game's own decoder run for the shader tools (rt-horizon decoder_run) against the C of engine/host/hle_oodle.c it was ported from (crates/rt-horizon/tests/old_c)."""

import os
import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


@unittest.skipIf(os.name == "nt", "each job and each session has a process of its own (fork)")
class TestOodleOldC(unittest.TestCase):
    def test_same_output_answers_log_and_end_as_the_old_c(self) -> None:
        # compare_oodle.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_oodle.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
