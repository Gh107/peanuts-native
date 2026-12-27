# SPDX-License-Identifier: GPL-3.0-only
"""Unreal's texture streaming pool (rt-horizon ue_cvar) against the C of engine/host/hle_uecvar.c it was ported from (crates/rt-horizon/tests/old_c)."""

import os
import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


@unittest.skipIf(os.name == "nt", "each main has a process of its own (fork)")
class TestUeCvarOldC(unittest.TestCase):
    def test_same_values_writes_and_lines_as_the_old_c(self) -> None:
        # compare_ue_cvar.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_ue_cvar.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
