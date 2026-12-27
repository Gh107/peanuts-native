# SPDX-License-Identifier: GPL-3.0-only
"""The sound that follows the game's pace (rt-scheduler audio_follow) against the C it was ported from (crates/rt-scheduler/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestAudioFollowOldC(unittest.TestCase):
    def compare(self, *flags: str) -> None:
        # compare_audio_follow.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-scheduler/tests/old_c/compare_audio_follow.c"), *flags, f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")

    def test_same_samples_and_log_as_the_old_c(self) -> None:
        self.compare("-O2")

    def test_the_same_under_the_sanitizers(self) -> None:
        self.compare("-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")


if __name__ == "__main__":
    unittest.main()
