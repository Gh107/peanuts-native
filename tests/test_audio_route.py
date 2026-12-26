# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Headphones out or a Bluetooth headset on: the sound is back at once on the new route, and only once (tests/native/t_audio_route.c, with engine/host/hle_audio.c)."""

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


@unittest.skipUnless(sys.platform == "linux" and HOST_CC, "the host's files build as if for Android on Linux")
class AudioRoute(unittest.TestCase):
    def test_the_sound_comes_back_at_once(self) -> None:
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", tmp / "game_profile.h")
            subprocess.run([HOST_CC, "-std=gnu11", "-w", "-O1", "-g", "-D__ANDROID__=1", "-D__aarch64__=1", "-D_GNU_SOURCE", f"-I{ROOT / 'engine/host/tests/stub_aaudio'}",
                            f"-I{tmp}", f"-I{ROOT}", f"-I{ROOT / 'engine/host'}", f"-I{ROOT / 'engine/peanuts/profile'}", f"-I{ROOT / 'engine/include'}",
                            "-include", ROOT / "crates/desktop-host/include/desktop_compat.h", f"-I{ROOT / 'crates/desktop-host/include'}", ROOT / "tests/native/t_audio_route.c", "-o", tmp / "route", host_hal_lib(), "-lpthread", "-ldl", "-lm"], check=True)
            r = subprocess.run([tmp / "route"], capture_output=True, text=True, errors="replace", timeout=60)
        self.assertEqual(r.returncode, 0, r.stdout[-2000:] + r.stderr[-3000:])


if __name__ == "__main__":
    unittest.main()
