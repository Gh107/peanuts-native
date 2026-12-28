# SPDX-License-Identifier: GPL-3.0-only
"""DM_HLECOUNT's counting stubs and files of rt-horizon against the C they were ported from (crates/rt-horizon/tests/old_c)."""

import sys
import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


@unittest.skipIf(sys.platform == "win32", "The old C counter uses Unix memory mappings")
class TestHleCountOldC(unittest.TestCase):
    def compare(self, *flags: str) -> None:
        # by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_hle_count.c"), "-Wall", "-D_GNU_SOURCE", *flags, f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")

    def test_same_stubs_files_and_log_as_the_old_c(self) -> None:
        self.compare("-O2")

    def test_under_the_sanitizers(self) -> None:
        self.compare("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")


if __name__ == "__main__":
    unittest.main()
