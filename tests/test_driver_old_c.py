# SPDX-License-Identifier: GPL-3.0-only
"""The custom GPU driver's rules in rt-vk-backend and rt-gpu-hal against the C they were (crates/rt-vk-backend/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"


class TestDriverOldC(unittest.TestCase):
    def test_same_driver_name_and_hint_as_the_old_c(self) -> None:
        # compare_driver.c by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_driver.c"), "-O2", "-I", ROOT / "engine/include", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
