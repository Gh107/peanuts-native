# SPDX-License-Identifier: GPL-3.0-only
"""The report of DM_VK_GPUPROF in rt-vk-backend against the C it was (crates/rt-vk-backend/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"


class TestGpuProfileOldC(unittest.TestCase):
    def test_same_lines_as_the_old_c(self) -> None:
        # compare_gpu_profile.c by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_gpu_profile.c"), "-O2", "-ffp-contract=off", "-I", ROOT / "engine/include", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
