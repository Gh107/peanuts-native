# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""A save is the old one or the new one, never a mix, wherever the game is killed and whichever write to the storage fails, and a player whose save was refused is told
(tests/native/t_save_steps.c, with engine/host/hle_fs.c and the Android host's copies and swaps on real folders)."""

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
    from .test_mount_root import FROM, TO
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib
    from test_mount_root import FROM, TO

STEPS = ("rename", "unlink", "unlinkat", "rmdir", "remove", "mkdir", "ftruncate", "write", "pwrite", "fsync", "open", "opendir")


@unittest.skipUnless(sys.platform == "linux" and HOST_CC, "the host's files build as if for Android on Linux")
class SaveSteps(unittest.TestCase):
    def test_a_save_is_the_old_or_the_new_one_at_every_step(self) -> None:
        plat = (ROOT / "engine/host/plat/plat_android.c").read_text(encoding="utf-8")
        at = plat.index("\n" + FROM) + 1
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            (tmp / "plat.inc").write_text(plat[at:plat.index("\n" + TO, at) + 1], encoding="utf-8")
            shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", tmp / "game_profile.h")
            subprocess.run([HOST_CC, "-std=gnu11", "-w", "-O1", "-g", "-D__ANDROID__=1", "-D_GNU_SOURCE", "-include", "stdbool.h",
                            "-include", ROOT / "crates/desktop-host/include/desktop_compat.h", f"-I{tmp}", f"-I{ROOT}", f"-I{ROOT / 'engine/host'}",
                            f"-I{ROOT / 'crates/desktop-host/include'}", f"-I{ROOT / 'engine/peanuts/profile'}", f"-I{ROOT / 'engine/include'}",
                            ROOT / "tests/native/t_save_steps.c", ROOT / "engine/host/tests/t_fs_stub.c", *(f"-Wl,--wrap={s}" for s in STEPS),
                            host_hal_lib(), "-o", tmp / "steps", "-lpthread", "-ldl", "-lm"], check=True)
            (tmp / "saves").mkdir()
            r = subprocess.run([tmp / "steps", tmp / "saves"], capture_output=True, text=True, errors="replace", timeout=300)
        self.assertEqual(r.returncode, 0, r.stdout[-4000:] + r.stderr[-1500:])


if __name__ == "__main__":
    unittest.main()
