# SPDX-License-Identifier: GPL-3.0-only
"""Transport framing, validation, rate-limiting and slot/backoff helpers (rt-multiplayer local/mpnet) against the C of
engine/peanuts/coop/coop_mpnet.c they were ported from (crates/rt-multiplayer/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-multiplayer/tests/old_c"
SANITIZE = ("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")
LIBS = ("-lpthread", "-ldl", "-lm")


class TestCoopMpnetOldC(unittest.TestCase):
    def compare(self, *flags: str) -> None:
        run_native(str(OLD_C / "compare_coop_mpnet.c"), *flags, "-Wall", "-Werror", f"-I{ROOT / 'engine/include'}", host_hal_lib(), *LIBS)

    def test_same_bytes_as_the_old_c(self) -> None:
        self.compare("-O2")

    def test_same_bytes_under_the_sanitizers(self) -> None:
        self.compare(*SANITIZE)


if __name__ == "__main__":
    unittest.main()
