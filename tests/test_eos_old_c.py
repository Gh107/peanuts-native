# SPDX-License-Identifier: GPL-3.0-only
"""The offline Epic Online Services stand-in (rt-horizon eos) against the C it was ported from, engine/host/hle_eos.c and eos_standin.h (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestEosOldC(unittest.TestCase):
    def test_same_answers_as_the_old_c(self) -> None:
        # compare_eos.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_eos.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
