# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""A save is the old one or the new one, never a mix, wherever the game is killed and whichever write to the storage fails, and a player whose save was refused is told
(tests/native/t_save_steps.c, with rt-horizon's file system and the Android host's copies and swaps on real folders)."""

import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .fs_host import CAN_RUN, build
else:
    from fs_host import CAN_RUN, build

STEPS = ("rename", "unlink", "unlinkat", "rmdir", "remove", "mkdir", "ftruncate", "write", "pwrite", "fsync", "open", "opendir")


@unittest.skipUnless(CAN_RUN, "the host's files build as if for Android on Linux")
class SaveSteps(unittest.TestCase):
    def test_a_save_is_the_old_or_the_new_one_at_every_step(self) -> None:
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            steps = build("t_save_steps", tmp, *(f"-Wl,--wrap={s}" for s in STEPS))
            (tmp / "saves").mkdir()
            r = subprocess.run([steps, tmp / "saves"], capture_output=True, text=True, errors="replace", timeout=300)
        self.assertEqual(r.returncode, 0, r.stdout[-4000:] + r.stderr[-1500:])


if __name__ == "__main__":
    unittest.main()
