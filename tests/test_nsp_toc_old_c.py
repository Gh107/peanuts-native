# SPDX-License-Identifier: GPL-3.0-only
"""The table of contents of a plaintext NSP (rt-horizon nsp_toc) against the C of engine/host/nsp_toc.h it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestNspTocOldC(unittest.TestCase):
    def test_same_tables_and_reasons_as_the_old_c(self) -> None:
        # compare_nsp_toc.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_nsp_toc.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
