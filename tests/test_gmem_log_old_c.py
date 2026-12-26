# SPDX-License-Identifier: GPL-3.0-only
"""The raw global memory write log's reader (rt-memory gmem_log) against the C it was ported from (crates/rt-memory/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestGmemLogOldC(unittest.TestCase):
    def test_same_entries_and_pages_as_the_old_c(self) -> None:
        # compare_gmem_log.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-memory/tests/old_c/compare_gmem_log.c"), "-O2", f"-I{ROOT / 'engine/include'}", f"-I{ROOT / 'engine/gfx/vk_android'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
