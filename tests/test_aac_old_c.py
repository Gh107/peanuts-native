# SPDX-License-Identifier: GPL-3.0-only
"""A movie's AAC sound on the phone's decoder (rt-horizon movie_aac) against the C it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestAacOldC(unittest.TestCase):
    def test_same_samples_codec_calls_and_log_as_the_old_c(self) -> None:
        # compare_aac.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_aac.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   f"-I{ROOT / 'engine/host/tests/stub_media'}", host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
