# SPDX-License-Identifier: GPL-3.0-only
"""Vulkan binding walker (rt-pso bind_walk) against the C of engine/gfx/vk_android/vka_bind.c
it was ported from (crates/rt-pso/tests/old_c): identical walk results, refusal messages,
tabpool rewrites/IDs, driver segments, and support buffers."""

import sys
import unittest

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib, run_native
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-pso/tests/old_c"
SANITIZE = ("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")
LIBS = ("-lpthread", "-ldl", "-lm")


@unittest.skipIf(sys.platform == "win32" or not HOST_CC, "requires a Unix C compiler and -ldl")
class TestVkaBindOldC(unittest.TestCase):
    def compare(self, *flags: str) -> None:
        # by its full path: run_native looks in tests/native
        run_native(
            str(OLD_C / "compare_vka_bind.c"),
            *flags,
            "-Wall",
            "-Werror",
            f"-I{ROOT / 'engine/include'}",
            f"-I{ROOT / 'engine/gfx/vk_android'}",
            f"-I{ROOT / 'engine/gfx/nvn'}",
            host_hal_lib(),
            *LIBS,
        )

    def test_same_results_as_the_old_c(self) -> None:
        self.compare("-O2")

    def test_same_results_under_the_sanitizers(self) -> None:
        self.compare(*SANITIZE)


if __name__ == "__main__":
    unittest.main()
