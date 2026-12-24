# SPDX-License-Identifier: GPL-3.0-only
"""rt-horizon's reader of cheat files against the C it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestCheatFileOldC(unittest.TestCase):
    def test_same_entries_pairs_and_log_as_the_old_c(self) -> None:
        # compare_cheat_file.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_cheat_file.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
