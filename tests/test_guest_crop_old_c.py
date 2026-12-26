# SPDX-License-Identifier: GPL-3.0-only
"""The crop of a direct Vulkan guest's buffers (rt-vk-backend present/guest_crop) against the C it was ported from (crates/rt-vk-backend/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestGuestCropOldC(unittest.TestCase):
    def test_same_crops_and_calls_as_the_old_c(self) -> None:
        # compare_guest_crop.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-vk-backend/tests/old_c/compare_guest_crop.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
