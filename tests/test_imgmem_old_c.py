# SPDX-License-Identifier: GPL-3.0-only
"""The replay's image memory in rt-vk-backend against the C it was (archive/c-reference/engine/gfx/vk_android/vka_imgmem.c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"


class TestImageMemoryOldC(unittest.TestCase):
    def test_same_memory_and_driver_calls_as_the_old_c(self) -> None:
        # compare_imgmem.c by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_imgmem.c"), "-O2", "-I", OLD_C / "imgmem", "-I", ROOT / "engine/include", "-I", ROOT / "engine/gfx/vk_android",
                   "-I", ROOT / "third_party/vulkan-headers/include", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
