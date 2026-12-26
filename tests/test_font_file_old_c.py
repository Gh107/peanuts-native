# SPDX-License-Identifier: GPL-3.0-only
"""The font file checks of rt-horizon (font_file) against the C of engine/host/hle_sdk16.c they were ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestFontFileOldC(unittest.TestCase):
    def test_same_answers_as_the_old_c(self) -> None:
        # compare_font_file.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_font_file.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
