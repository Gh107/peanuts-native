# SPDX-License-Identifier: GPL-3.0-only
"""The automatic defaults by driver and their "[auto]" log line (rt-gpu-hal auto_defaults) against the C they were (archive/c-reference)."""

import sys
import unittest

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib, run_native
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-gpu-hal/tests/old_c"
VKA = "engine/gfx/vk_android"
SANITIZE = ("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")


@unittest.skipIf(sys.platform == "win32" or not HOST_CC, "requires a Unix C compiler and -ldl")
class TestAutoOldC(unittest.TestCase):
    def test_same_rules_and_lines_as_the_old_c(self) -> None:
        # by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_auto.c"), *SANITIZE, "-Wall", "-Werror", "-Wno-format-truncation", "-Wno-unknown-warning-option",
                   f"-I{ROOT / 'archive/c-reference' / VKA}", f"-I{ROOT / VKA}", f"-I{ROOT / 'engine/include'}", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
