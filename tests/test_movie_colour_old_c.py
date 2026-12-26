# SPDX-License-Identifier: GPL-3.0-only
"""The colour space of an H.264 stream (rt-horizon movie_colour) against the C it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestMovieColourOldC(unittest.TestCase):
    def test_same_colour_spaces_as_the_old_c(self) -> None:
        # compare_movie_colour.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_movie_colour.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
