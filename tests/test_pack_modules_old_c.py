# SPDX-License-Identifier: GPL-3.0-only
"""The module list of an Android pack (rt-horizon pack_modules) against the C it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestPackModulesOldC(unittest.TestCase):
    def test_same_modules_as_the_old_c(self) -> None:
        # compare_pack_modules.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_pack_modules.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
