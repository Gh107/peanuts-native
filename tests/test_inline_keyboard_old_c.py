# SPDX-License-Identifier: GPL-3.0-only
"""The inline keyboard of rt-horizon (inline_keyboard) against the C of engine/host/hle_swkbd.c they were ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestInlineKeyboardOldC(unittest.TestCase):
    def test_same_calls_and_states_as_the_old_c(self) -> None:
        # compare_inline_keyboard.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_inline_keyboard.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
