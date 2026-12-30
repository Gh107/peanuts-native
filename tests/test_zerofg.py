# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the replay's backend table without a Vulkan driver or a game."""
import unittest

if __package__:
    from .native_tools import host_hal_lib, run_native
else:
    from native_tools import host_hal_lib, run_native


class ZeroFG(unittest.TestCase):
    def test_backend(self):
        run_native("zerofg.c", "-Iengine/include", "-Iengine/gfx/vk_android",
                   "-Ithird_party/vulkan-headers/include", host_hal_lib(), "-ldl", "-lm", "-lpthread")


if __name__ == "__main__":
    unittest.main()
