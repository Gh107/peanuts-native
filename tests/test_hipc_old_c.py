# SPDX-License-Identifier: GPL-3.0-only
"""The service requests of a game's own clients (rt-horizon hipc) against the C of engine/host/hle_sf.c they were ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestHipcOldC(unittest.TestCase):
    def test_same_requests_and_answers_as_the_old_c(self) -> None:
        # compare_hipc.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_hipc.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
