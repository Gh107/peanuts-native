# SPDX-License-Identifier: GPL-3.0-only
"""The crop of a decoded picture (rt-horizon movie_picture) against the C it was ported from (crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestMoviePictureOldC(unittest.TestCase):
    def test_same_pictures_as_the_old_c(self) -> None:
        # compare_movie_picture.c by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c/compare_movie_picture.c"), "-O2", f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
