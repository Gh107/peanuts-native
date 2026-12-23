# SPDX-License-Identifier: GPL-3.0-only
"""The texel buffer and storage alias rules of rt-texture against the C they were ported from (crates/rt-texture/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestTexelBuffersOldC(unittest.TestCase):
    def test_same_answers_and_tables_as_the_old_c(self) -> None:
        # compare.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-texture/tests/old_c/compare.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
