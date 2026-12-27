# SPDX-License-Identifier: GPL-3.0-only
"""The takeover of StandardAllocator::Allocate (rt-memory sa_align/hook.rs) against the C it was ported from (crates/rt-memory/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, c_host_lib, run_native
else:
    from native_tools import ROOT, c_host_lib, run_native


class TestSaHookOldC(unittest.TestCase):
    def test_same_as_the_old_c(self) -> None:
        # compare_sa_hook.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-memory/tests/old_c/compare_sa_hook.c"), "-O2", "-Wall", "-Werror", "-D_GNU_SOURCE", f"-I{ROOT / 'engine/include'}", f"-I{ROOT / 'tests/native'}",
                   c_host_lib("rt-memory"), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
