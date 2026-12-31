# SPDX-License-Identifier: GPL-3.0-only
"""Use a counting Vulkan device to exercise the replay's image allocations."""
import unittest

if __package__:
    from .native_tools import host_hal_lib, run_native
else:
    from native_tools import host_hal_lib, run_native


class ImageMemory(unittest.TestCase):
    def test_bind_and_release(self):
        run_native("imgmem.c", "-Iengine/include", "-Ithird_party/vulkan-headers/include",
                   host_hal_lib(), "-ldl", "-lm", "-lpthread")


if __name__ == "__main__":
    unittest.main()
