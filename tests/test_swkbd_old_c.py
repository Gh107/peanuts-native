# SPDX-License-Identifier: GPL-3.0-only
"""The software keyboard rules of rt-horizon (swkbd) against the C of engine/host/hle_swkbd.c they were ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestSwkbdOldC(unittest.TestCase):
    def test_same_layouts_and_texts_as_the_old_c(self) -> None:
        # compare_swkbd.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_swkbd.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
