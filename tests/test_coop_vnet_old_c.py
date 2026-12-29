# SPDX-License-Identifier: GPL-3.0-only
"""Peanuts Co-op virtual UDP socket table (rt-multiplayer local/vnet) against the C of
engine/peanuts/coop/coop_vnet.c it was ported from (crates/rt-multiplayer/tests/old_c)."""

import sys
import unittest

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib, run_native
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-multiplayer/tests/old_c"
SANITIZE = ("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")
LIBS = ("-lpthread", "-ldl", "-lm")


@unittest.skipIf(sys.platform == "win32" or not HOST_CC, "needs a POSIX host C compiler for -ldl")
class TestCoopVnetOldC(unittest.TestCase):
    def compare(self, *flags: str) -> None:
        # by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_coop_vnet.c"), *flags, "-Wall", "-Werror", f"-I{ROOT / 'engine/include'}", host_hal_lib(), *LIBS)

    def test_same_results_as_the_old_c(self) -> None:
        self.compare("-O2")

    def test_same_results_under_the_sanitizers(self) -> None:
        self.compare(*SANITIZE)


if __name__ == "__main__":
    unittest.main()
