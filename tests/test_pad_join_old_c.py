# SPDX-License-Identifier: GPL-3.0-only
"""Which controller is which player, and the controller applet's join screen, in rt-horizon (pad_slots, pad_join) against the C of engine/host/pad_slots.h and
engine/host/pad_join.h they were ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestPadJoinOldC(unittest.TestCase):
    def test_same_players_as_the_old_c(self) -> None:
        # compare_pad_join.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_pad_join.c"), "-O2", "-Wall", "-Werror", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
