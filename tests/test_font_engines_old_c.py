# SPDX-License-Identifier: GPL-3.0-only
"""Which thread has a font engine (rt-scheduler font_engines) against the C of engine/host/hle_fontll.c it was ported from (crates/rt-scheduler/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestFontEnginesOldC(unittest.TestCase):
    def test_same_owners_and_waits_as_the_old_c(self) -> None:
        # compare_font_engines.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-scheduler/tests/old_c/compare_font_engines.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
