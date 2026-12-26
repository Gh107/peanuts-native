# SPDX-License-Identifier: GPL-3.0-only
"""What a hook module writes into main (rt-horizon hook_guard) against the C of engine/host/hle_hooks.c it was ported from (crates/rt-horizon/tests/old_c)."""

import os
import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


@unittest.skipIf(os.name == "nt", "each table has a process of its own (fork)")
class TestHookGuardOldC(unittest.TestCase):
    def test_same_refusals_views_and_lines_as_the_old_c(self) -> None:
        # compare_hook_guard.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_hook_guard.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
