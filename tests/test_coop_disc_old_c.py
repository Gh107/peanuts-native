# SPDX-License-Identifier: GPL-3.0-only
"""DNS-SD LAN discovery rules (rt-multiplayer local/disc) against the C of engine/peanuts/coop/coop_disc.c they were ported from
(crates/rt-multiplayer/tests/old_c): identical TXT parsing and encoding, host LAN address ranking, subnet picking, candidate assembly,
instance name validation and IPv4 list formatting."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-multiplayer/tests/old_c"
SANITIZE = ("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")
LIBS = ("-lpthread", "-ldl", "-lm")


class TestCoopDiscOldC(unittest.TestCase):
    def compare(self, *flags: str) -> None:
        # by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_coop_disc.c"), *flags, "-Wall", "-Werror", f"-I{ROOT / 'engine/include'}", host_hal_lib(), *LIBS)

    def test_same_results_as_the_old_c(self) -> None:
        self.compare("-O2")

    def test_same_results_under_the_sanitizers(self) -> None:
        self.compare(*SANITIZE)


if __name__ == "__main__":
    unittest.main()
