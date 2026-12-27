# SPDX-License-Identifier: GPL-3.0-only
"""The clocks, the suspended application, the entropy, the game's environment and the object table (rt-horizon host_os) against the C they were ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, c_host_lib, run_native
else:
    from native_tools import ROOT, c_host_lib, run_native


class TestHostOsOldC(unittest.TestCase):
    def test_same_as_the_old_c(self) -> None:
        # compare_host_os.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_host_os.c"), "-O2", "-Wall", "-Werror", "-D_GNU_SOURCE", f"-I{ROOT / 'engine/include'}", f"-I{ROOT / 'tests/native'}",
                   c_host_lib("rt-horizon"), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
