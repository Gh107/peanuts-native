# SPDX-License-Identifier: GPL-3.0-only
"""A queue's program bindings (rt-nvn bindings) against the C of engine/gfx/nvn/nvn_progsnap.h they were ported from (crates/rt-nvn/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestBindingsOldC(unittest.TestCase):
    def test_same_bindings_as_the_old_c(self) -> None:
        # compare_bindings.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-nvn/tests/old_c/compare_bindings.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   f"-I{ROOT / 'engine/gfx/nvn'}", f"-I{ROOT / 'engine/gfx/nvn/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
