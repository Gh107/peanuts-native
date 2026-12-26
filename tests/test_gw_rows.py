# SPDX-License-Identifier: GPL-3.0-only
"""DM_VK_GW_ROWS: the rows of a buffer texture that a done GPU write uploads again (rt-texture upload_rows.rs, asked by vka_tex.c upload_gw_rows) against the C they were
ported from (crates/rt-texture/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestGwRows(unittest.TestCase):
    def test_same_rows_as_the_old_c(self) -> None:
        # compare_gw_rows.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-texture/tests/old_c/compare_gw_rows.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
