# SPDX-License-Identifier: GPL-3.0-only
"""The draw call in rt-vk-backend against the C it was (crates/rt-vk-backend/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"
INCLUDES = ("engine/include", "third_party/vulkan-headers/include")


class TestDrawCallOldC(unittest.TestCase):
    def test_same_calls_indices_and_log_as_the_old_c(self) -> None:
        # compare_drawcall.c by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_drawcall.c"), "-w", "-O2", *(f"-I{ROOT / i}" for i in INCLUDES), host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
