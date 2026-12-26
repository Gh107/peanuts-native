# SPDX-License-Identifier: GPL-3.0-only
"""What a game that draws with Vulkan itself sees of the loader (rt-vk-backend present/guest_ext) against the C it was ported from (crates/rt-vk-backend/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestGuestExtOldC(unittest.TestCase):
    def test_same_answers_as_the_old_c(self) -> None:
        # compare_guest_ext.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-vk-backend/tests/old_c/compare_guest_ext.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   f"-I{ROOT / 'third_party/vulkan-headers/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
