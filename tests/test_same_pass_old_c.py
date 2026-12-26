# SPDX-License-Identifier: GPL-3.0-only
"""The same-pass rules in rt-vk-backend against the C they were in vka_draw.c (crates/rt-vk-backend/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"


class TestSamePassOldC(unittest.TestCase):
    def test_same_targets_and_areas_as_the_old_c(self) -> None:
        # compare_same_pass.c by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_same_pass.c"), "-O2", "-I", ROOT / "engine/include", "-I", ROOT / "engine/gfx/nvn/include", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
