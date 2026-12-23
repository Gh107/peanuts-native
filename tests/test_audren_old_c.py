# SPDX-License-Identifier: GPL-3.0-only
"""The audio renderer's work buffer and command list rules of rt-horizon against the C they were ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestAudrenOldC(unittest.TestCase):
    def test_same_answers_state_and_log_as_the_old_c(self) -> None:
        # compare_audren.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_audren.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
