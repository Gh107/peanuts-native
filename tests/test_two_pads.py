# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Two controllers in one game, from the launcher's calls to what the game reads (tests/native/t_two_pads.c, with engine/host/hle_hid.c and
engine/host/android/input_android.c), a game for single Joy-Cons only,
and the checks of engine/host/tests/t_hid.c."""

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

HOST = ROOT / "engine/host"
INCLUDES = ("tests/native/stub_input", "crates/desktop-host/include", "engine/host/tests/stub_aaudio", ".", "engine/host", "engine/host/tests", "engine/peanuts/profile", "engine/include")
SOURCES = (ROOT / "tests/native/t_two_pads.c", HOST / "tests/t_hid_stubs.c", HOST / "android/input_android.c", HOST / "android/input_map.c")


@unittest.skipUnless(sys.platform == "linux" and HOST_CC, "the host's files build as if for Android on Linux")
class TwoPads(unittest.TestCase):
    def test_two_controllers_in_one_game(self) -> None:
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", tmp / "game_profile.h")
            # what of the host no test here reaches (graphics, the applets) is left out: ignore-all
            subprocess.run([HOST_CC, "-std=gnu11", "-w", "-O1", "-g", "-D__ANDROID__=1", "-D__aarch64__=1", "-D_GNU_SOURCE",
                            "-include", ROOT / "crates/desktop-host/include/desktop_compat.h", f"-I{tmp}", *(f"-I{ROOT / i}" for i in INCLUDES), *SOURCES, host_hal_lib(),
                            "-o", tmp / "pads", "-lpthread", "-ldl", "-lm", "-Wl,--unresolved-symbols=ignore-all"], check=True)
            r = subprocess.run([tmp / "pads"], capture_output=True, text=True, errors="replace", timeout=60)
        self.assertEqual(r.returncode, 0, r.stdout[-2000:] + "\n".join(x for x in r.stderr.splitlines() if "FAIL" in x))


if __name__ == "__main__":
    unittest.main()
